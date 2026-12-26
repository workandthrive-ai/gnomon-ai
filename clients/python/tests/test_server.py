"""The client against a real `gnomon serve` and a migrated database. The models
are the Python binding's fake chat endpoint, so no model key is needed.
scripts/test-py-client.sh sets the two variables below."""

from __future__ import annotations

import asyncio
import base64
import hashlib
import hmac
import json
import os
import re
import secrets
import subprocess
import sys
import threading
import time
import uuid
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path

import gnomon_client
import pytest
from gnomon_client import Client

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "crates" / "gnomon-python" / "tests"))
from fake_model import FakeModel  # noqa: E402

REFERENCE_TIME = "2026-03-01T09:00:00Z"
TENANT = str(uuid.uuid4())
SECRET = secrets.token_hex(32)


def _part(value: bytes) -> str:
    return base64.urlsafe_b64encode(value).rstrip(b"=").decode()


def user_token() -> str:
    """A user's access token, as an issuer with a shared secret signs one."""
    now = int(time.time())
    claims = {
        "iss": "https://gnomon.test/user",
        "aud": "gnomon-api",
        "sub": str(uuid.uuid4()),
        "role": "authenticated",
        "iat": now,
        "exp": now + 600,
        "app_metadata": {"tenant_id": TENANT, "scopes": ["support"]},
    }
    body = f"{_part(json.dumps({'alg': 'HS256', 'typ': 'JWT'}).encode())}.{_part(json.dumps(claims).encode())}"
    return f"{body}.{_part(hmac.new(SECRET.encode(), body.encode(), hashlib.sha256).digest())}"


@dataclass
class Server:
    url: str
    binary: str
    config: Path
    signing_key: str

    def worker_token(self) -> str:
        return subprocess.run(
            [self.binary, "token", "mint-worker", "--config", str(self.config), "--tenant", TENANT,
             "--scope", "support"],
            env={**os.environ, "GNOMON_WORKER_SIGNING_KEY": self.signing_key, "GNOMON_TEST_USER_SECRET": SECRET},
            capture_output=True,
            text=True,
            check=True,
        ).stdout.strip()


def openssl(*args: str, data: str = "") -> str:
    return subprocess.run(["openssl", *args], input=data, capture_output=True, text=True, check=True).stdout


@pytest.fixture(scope="module")
def server(tmp_path_factory: pytest.TempPathFactory) -> Iterator[Server]:
    database_url = os.environ.get("GNOMON_TEST_CLIENT_DATABASE_URL")
    binary = os.environ.get("GNOMON_TEST_SERVER_BIN")
    assert database_url and binary, "run these tests through scripts/test-py-client.sh"

    signing_key = openssl("genpkey", "-algorithm", "ed25519")
    public_key = openssl("pkey", "-pubout", data=signing_key)
    model = FakeModel()
    chat = f'{{ adapter = "openai", base_url = "{model.base_url}", model = "fake" }}'
    config = tmp_path_factory.mktemp("gnomon") / "gnomon.toml"
    config.write_text(
        f'''[models]
main = {chat}
small = {chat}

[server]
listen = "127.0.0.1:0"
# The test database has no TLS.
database_tls = "plaintext"

[[issuers]]
iss = "https://gnomon.test/user"
audiences = ["gnomon-api"]
mcp_audience = "gnomon-mcp"
algorithms = ["HS256"]
hs256_secret_env = "GNOMON_TEST_USER_SECRET"

[[issuers]]
iss = "https://gnomon.test/worker"
worker = true
audiences = ["gnomon-queue"]
algorithms = ["EdDSA"]
typ = "gnomon-worker+jwt"

[[issuers.public_keys]]
kid = "test"
pem = """
{public_key}"""
'''
    )
    process = subprocess.Popen(
        [binary, "serve", "--config", str(config), "--no-mcp", "--no-worker"],
        env={**os.environ, "GNOMON_DATABASE_URL": database_url, "GNOMON_TEST_USER_SECRET": SECRET},
        stderr=subprocess.PIPE,
        text=True,
    )
    try:
        assert process.stderr is not None
        log = ""
        # The server logs the address it listens on. It ends the loop by
        # closing stderr if it exits first.
        for line in process.stderr:
            log += line
            if match := re.search(r'listening on (http://[^ "]+)', line):
                break
        else:
            raise AssertionError(f"the server exited:\n{log}")
        # The rest is read, so that a full pipe cannot stop the server.
        threading.Thread(target=process.stderr.read, daemon=True).start()
        yield Server(match[1], binary, config, signing_key)
    finally:
        process.kill()
        process.wait()
        model.close()


def test_an_episode_that_was_added_is_found_by_search_and_context(server: Server) -> None:
    async def run() -> None:
        client = Client(server.url)
        caller = client.as_user(user_token())

        added = await caller.add_episode("support", "[Jo] reported a billing problem.", REFERENCE_TIME)
        assert added["complete"] is True

        found = await caller.search(text="Jo")
        # The one Node the Episode mentions, read back to see that it is Jo.
        assert len(found["results"]) == 1, found
        hit = found["results"][0]["hit"]
        assert hit["type"] == "version" and hit["of"] == "node"
        node = await caller.get_as_of({"type": "node", "id": hit["id"]})
        assert '"Jo"' in json.dumps(node)

        context = await caller.context("Jo", max_tokens=500)
        assert "Jo" in context["text"]
        await client.aclose()

    asyncio.run(run())


def test_a_refused_call_raises_the_servers_stable_code_and_detail(server: Server) -> None:
    client = Client(server.url)
    caller = client.as_user(user_token())
    episode_id = str(uuid.uuid4())
    caller.add_episode_sync("support", "First.", REFERENCE_TIME, episode_id=episode_id)

    with pytest.raises(gnomon_client.EpisodeIdReusedError, match=episode_id) as raised:
        caller.add_episode_sync("support", "Second.", REFERENCE_TIME, episode_id=episode_id)
    assert (raised.value.code, raised.value.status) == ("episode_id_reused", 409)

    with pytest.raises(gnomon_client.UnauthenticatedError, match=".") as refused:
        client.as_user("not.a.token").search_sync(text="Jo")
    assert refused.value.status == 401
    client.close()


# Why the server is upgraded before the client (ADR-0041).
def test_the_server_refuses_a_request_field_it_does_not_know(server: Server) -> None:
    caller = Client(server.url).as_user(user_token())
    with pytest.raises(gnomon_client.InvalidRequestError, match="added_later"):
        caller.call_sync("search", {"text": "Jo", "added_later": True})


def test_the_queue_runs_with_a_worker_token(server: Server) -> None:
    client = Client(server.url)
    queued = client.as_user(user_token()).add_episode_sync("support", "Later.", REFERENCE_TIME, wait=False)
    assert queued["complete"] is False

    queue = client.as_worker(server.worker_token())
    assert queue.count_due_sync()["stages"] >= 1
    assert queue.run_queue_sync(deadline_ms=20000)["left_due"]["stages"] == 0
