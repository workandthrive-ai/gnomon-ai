"""What the client sends and how it reads a reply, against a local HTTP stub,
for the replies a test cannot make a real server give. No database."""

from __future__ import annotations

import ast
import asyncio
import json
import re
import threading
import tomllib
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from dataclasses import dataclass, field
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import gnomon_client
import httpx
import pytest
from gnomon_client import Caller, Client

ROOT = Path(__file__).resolve().parents[3]
BINDING = ROOT / "crates" / "gnomon-python" / "python" / "gnomon"
PROBLEM = {"content-type": "application/problem+json"}


@dataclass
class Reply:
    status: int = 200
    headers: dict[str, str] = field(default_factory=dict)
    body: str = "{}"
    # The body never ends.
    open: bool = False


@dataclass
class Request:
    path: str
    headers: dict[str, str]
    body: object


@contextmanager
def stub(reply: Callable[[Request], Reply | None]) -> Iterator[tuple[str, list[Request]]]:
    """A server that records each request and answers with `reply(request)`.
    None never answers."""
    requests: list[Request] = []
    closing = threading.Event()

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args: object) -> None:
            pass

        def do_POST(self) -> None:
            data = self.rfile.read(int(self.headers["content-length"]))
            headers = {name.lower(): value for name, value in self.headers.items()}
            request = Request(self.path, headers, json.loads(data))
            requests.append(request)
            answer = reply(request)
            if answer is None:
                closing.wait()
                return
            body = answer.body.encode()
            self.send_response(answer.status)
            for name, value in answer.headers.items():
                self.send_header(name, value)
            self.send_header("content-length", str(len(body) + answer.open))
            self.end_headers()
            self.wfile.write(body)
            if answer.open:
                self.wfile.flush()
                closing.wait()

    class Server(ThreadingHTTPServer):
        request_queue_size = 128

    server = Server(("127.0.0.1", 0), Handler)
    server.daemon_threads = True
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        yield f"http://127.0.0.1:{server.server_address[1]}", requests
    finally:
        closing.set()
        server.shutdown()
        server.server_close()


def method_arguments(path: Path) -> dict[str, tuple[list[str], set[str]]]:
    """Each method of the class `Caller` in a file: the arguments it takes by
    position, in order, and those it takes by name alone."""
    caller = next(
        node
        for node in ast.parse(path.read_text()).body
        if isinstance(node, ast.ClassDef) and node.name in ("Caller", "Methods")
    )
    return {
        node.name: (
            [a.arg for a in [*node.args.posonlyargs, *node.args.args] if a.arg != "self"],
            {a.arg for a in node.args.kwonlyargs},
        )
        for node in caller.body
        if isinstance(node, ast.FunctionDef | ast.AsyncFunctionDef)
    }


def test_the_methods_and_their_arguments_are_the_python_bindings() -> None:
    binding = method_arguments(BINDING / "_gnomon.pyi")
    client = method_arguments(Path(gnomon_client.__file__).parent / "methods.py")
    del client["call"], client["call_sync"]
    # The bindings alone take a deadline on these calls (ADR-0040): it is no
    # field of a request, so the HTTP API has nothing to send it in.
    for operation in ("add_episode", "context", "search"):
        for name in (operation, f"{operation}_sync"):
            positional, named = binding[name]
            assert "deadline_ms" in named, name
            binding[name] = (positional, named - {"deadline_ms"})
    assert client == binding
    assert {*gnomon_client.OPERATIONS, *(f"{o}_sync" for o in gnomon_client.OPERATIONS)} == set(binding)
    for name in binding:
        assert callable(getattr(Caller, name)), name


def test_each_code_has_the_bindings_exception_name() -> None:
    source = (BINDING / "_gnomon.pyi").read_text()
    binding = set(re.findall(r"^class (\w+Error)\(GnomonError\)", source, re.MULTILINE))
    assert {error.__name__ for error in gnomon_client.BY_CODE.values()} == binding
    for code, error in gnomon_client.BY_CODE.items():
        assert error.code == code
        assert getattr(gnomon_client, error.__name__) is error


def test_the_package_states_its_release() -> None:
    project = tomllib.loads((ROOT / "clients" / "python" / "pyproject.toml").read_text())
    assert gnomon_client.__version__ == project["project"]["version"]


def test_a_method_posts_its_request_to_the_route_under_the_base_url() -> None:
    calls: list[None] = []

    def token() -> str:
        calls.append(None)
        return f"token-{len(calls)}"

    with stub(lambda _: Reply(body='{"results":[]}')) as (url, requests):
        caller = Client(f"{url}/memory/").as_user(token)
        assert dict(caller.search_sync(text="Jo")) == {"results": []}
        assert asyncio.run(caller.list_node_episodes("n", limit=2)) == {"results": []}

    first, second = requests
    assert first.path == "/memory/v1/search"
    assert first.headers["authorization"] == "Bearer token-1"
    assert first.headers["content-type"] == "application/json"
    # An argument left out is not sent.
    assert first.body == {"text": "Jo"}
    # A token function is asked on each call, so it can refresh.
    assert second.path == "/memory/v1/list_node_episodes"
    assert second.headers["authorization"] == "Bearer token-2"
    assert second.body == {"node_id": "n", "limit": 2}


def test_an_async_call_can_await_its_token() -> None:
    async def token() -> str:
        return "awaited"

    with stub(lambda _: Reply()) as (url, requests):
        caller = Client(url).as_user(token)
        asyncio.run(caller.search())
        with pytest.raises(TypeError, match="only an async call can await the token"):
            caller.search_sync()

    assert [request.headers["authorization"] for request in requests] == ["Bearer awaited"]


def test_one_client_serves_one_event_loop_after_another() -> None:
    with stub(lambda _: Reply()) as (url, requests):
        caller = Client(url).as_user("t")
        asyncio.run(caller.search())
        asyncio.run(caller.search())
    assert len(requests) == 2


# httpx would send the URL's credentials as the authorization header, in place
# of the token, and log them with the URL.
@pytest.mark.parametrize("credentials", ["user:pa55", "user", ":pa55"])
def test_a_base_url_with_credentials_is_refused_without_repeating_them(credentials: str) -> None:
    message = "base_url holds a user name or a password, which would replace the token"
    with pytest.raises(ValueError, match=message) as raised:
        Client(f"https://{credentials}@gnomon.test")
    assert str(raised.value) == message


# httpx would raise a TransportError on the first call for some of these, which
# an adapter retries as a network error. For others its error repeats a part of
# the URL, which can be a part of a password.
@pytest.mark.parametrize(
    "base_url",
    [
        "https://user:pa#55@gnomon.test",
        "user:pa55@gnomon.test",
        "localhost:8080",
        "127.0.0.1:8080",
        "ftp://gnomon.test",
        "http:/gnomon.test",
        "http://gnomon.test:99999",
        "",
    ],
)
def test_a_base_url_that_cannot_be_called_is_refused_without_repeating_it(base_url: str) -> None:
    message = "base_url is not an http or https URL"
    with pytest.raises(ValueError, match=message) as raised:
        Client(base_url)
    assert str(raised.value) == message
    # A log prints the context of an error too.
    assert raised.value.__context__ is None


# httpx opens 100 connections at most unless told otherwise. The calls over that
# would wait unseen behind slow ones, such as an `add_episode` that runs a model.
def test_a_call_does_not_wait_for_another_calls_connection() -> None:
    together = threading.Barrier(101)

    def reply(_: Request) -> Reply:
        together.wait(timeout=10)
        return Reply()

    async def run(url: str) -> None:
        client = Client(url)
        await asyncio.gather(*(client.as_user("t").search() for _ in range(101)))
        await client.aclose()

    with stub(reply) as (url, requests):
        asyncio.run(run(url))
    assert len(requests) == 101


# A proxy can set a session cookie. One Client serves every user, so a cookie
# kept from one user's reply would go with the next user's call.
def test_a_cookie_from_one_reply_is_not_sent_with_another_call() -> None:
    async def both(client: Client) -> None:
        await client.as_user("a").search()
        await client.as_user("b").search()

    with stub(lambda _: Reply(headers={"set-cookie": "session=a; Path=/"})) as (url, requests):
        client = Client(url)
        client.as_user("a").search_sync()
        client.as_user("b").search_sync()
        asyncio.run(both(client))

    assert len(requests) == 4
    assert not any("cookie" in request.headers for request in requests)


def proxy_from_the_environment(monkeypatch: pytest.MonkeyPatch, url: str) -> None:
    for name in ("NO_PROXY", "no_proxy", "ALL_PROXY", "all_proxy"):
        monkeypatch.delenv(name, raising=False)
    monkeypatch.setenv("HTTP_PROXY", url)
    monkeypatch.setenv("http_proxy", url)


# Over plain http a proxy reads the token, and a request for this host has no
# reason to leave it (ADR-0053).
def test_a_plain_http_call_to_loopback_goes_to_no_proxy(monkeypatch: pytest.MonkeyPatch) -> None:
    with stub(lambda _: Reply()) as (url, requests), stub(lambda _: Reply()) as (proxy, proxied):
        proxy_from_the_environment(monkeypatch, proxy)
        for base in (url, url.replace("127.0.0.1", "localhost")):
            caller = Client(base).as_user("t")
            caller.search_sync()
            asyncio.run(caller.search())
    assert (len(requests), proxied) == (4, [])


def test_a_call_to_another_host_uses_the_environments_proxy(monkeypatch: pytest.MonkeyPatch) -> None:
    with stub(lambda _: Reply()) as (proxy, proxied):
        proxy_from_the_environment(monkeypatch, proxy)
        caller = Client("http://gnomon.test").as_user("t")
        caller.search_sync()
        asyncio.run(caller.search())
    assert [request.path for request in proxied] == ["http://gnomon.test/v1/search"] * 2


# A library that refuses a header can repeat it in its error, and applications
# log errors.
@pytest.mark.parametrize("token", ["sec\nret", "secr\u20act", "sec ret", "", None])
def test_a_token_that_cannot_be_sent_is_refused_without_repeating_it(token: str) -> None:
    message = "the token is not a bearer token: it is empty or holds a character a token cannot have"
    with stub(lambda _: Reply()) as (url, requests):
        for given in (token, lambda: token):
            caller = Client(url).as_user(given)
            with pytest.raises(TypeError, match=message) as raised:
                caller.search_sync()
            assert str(raised.value) == message
            assert raised.value.__context__ is None
            with pytest.raises(TypeError, match=message):
                asyncio.run(caller.search())
    assert requests == []


def test_a_token_read_from_a_file_can_end_in_a_newline() -> None:
    with stub(lambda _: Reply()) as (url, requests):
        Client(url).as_user("token\n").search_sync()
    assert requests[0].headers["authorization"] == "Bearer token"


# The server redirects nothing. Following a proxy's redirect would send the
# request body to another host, or turn an Erasure into a GET whose reply
# reads as success.
@pytest.mark.parametrize("status", [301, 302, 307, 308])
def test_a_redirect_is_an_error_and_is_not_followed(status: int) -> None:
    message = f"gnomon answered HTTP {status} with no problem details"
    with stub(lambda _: Reply(status, {"location": "/elsewhere"})) as (url, requests):
        caller = Client(url).as_user("t")
        with pytest.raises(RuntimeError, match=message):
            caller.erase_scope_sync("support")
        with pytest.raises(RuntimeError, match=message):
            asyncio.run(caller.erase_scope("support"))
    assert [request.path for request in requests] == ["/v1/erase_scope"] * 2


def test_a_problem_raises_the_class_of_its_code() -> None:
    problem = json.dumps({"code": "rate_limited", "detail": "too many calls", "status": 429})
    with stub(lambda _: Reply(429, {**PROBLEM, "retry-after": "1"}, problem)) as (url, _):
        with pytest.raises(gnomon_client.RateLimitedError, match="too many calls") as raised:
            Client(url).as_user("t").search_sync()
    error = raised.value
    assert (error.code, error.message, error.private_detail) == ("rate_limited", "too many calls", "too many calls")
    assert (error.status, error.retry_after) == (429, 1)


def test_a_code_from_a_newer_server_passes_through() -> None:
    problem = json.dumps({"code": "added_later", "detail": "new", "status": 400})
    with stub(lambda _: Reply(400, PROBLEM, problem)) as (url, _):
        with pytest.raises(gnomon_client.GnomonError, match="new") as raised:
            Client(url).as_user("t").search_sync()
    assert type(raised.value) is gnomon_client.GnomonError
    assert raised.value.code == "added_later"


# A proxy in front of the server answers in its own words.
@pytest.mark.parametrize(
    ("status", "code"), [(502, "unavailable"), (503, "unavailable"), (504, "unavailable"), (429, "rate_limited")]
)
def test_a_gateway_error_with_no_problem_details(status: int, code: str) -> None:
    with stub(lambda _: Reply(status, body="<html>Bad gateway</html>")) as (url, _):
        with pytest.raises(gnomon_client.BY_CODE[code], match=f"HTTP {status} with no problem details"):
            Client(url).as_user("t").search_sync()


# The body is not the server's, so the client does not wait for it.
def test_a_gateway_error_does_not_depend_on_its_body() -> None:
    with stub(lambda _: Reply(502, body="<html>", open=True)) as (url, _):
        caller = Client(url, timeout=0.5).as_user("t")
        with pytest.raises(gnomon_client.UnavailableError, match="HTTP 502 with no problem details"):
            caller.search_sync()
        with pytest.raises(gnomon_client.UnavailableError, match="HTTP 502 with no problem details"):
            asyncio.run(caller.search())


def test_a_gateways_own_json_error_is_not_read_as_problem_details() -> None:
    reply = Reply(502, {"content-type": "application/json"}, '{"code":"ECONNREFUSED","detail":"no upstream"}')
    with stub(lambda _: reply) as (url, _):
        with pytest.raises(gnomon_client.UnavailableError, match="HTTP 502 with no problem details"):
            Client(url).as_user("t").search_sync()


def test_any_other_error_with_no_problem_details_states_its_status() -> None:
    with stub(lambda _: Reply(404, body="not found")) as (url, _):
        with pytest.raises(RuntimeError, match="gnomon answered HTTP 404 with no problem details"):
            Client(url).as_user("t").search_sync()


# The caller's own deadline ends the wait, and is not reported as
# `unavailable`, which a caller retries on.
@pytest.mark.parametrize("reply", [None, Reply(503, PROBLEM, "{", open=True)], ids=["no reply", "an error's body"])
def test_cancelling_a_call_raises_the_cancellation(reply: Reply | None) -> None:
    async def run(url: str) -> None:
        async with asyncio.timeout(0.2):
            await Client(url).as_user("t").context("Jo")

    with stub(lambda _: reply) as (url, _requests):
        with pytest.raises(TimeoutError):
            asyncio.run(run(url))


def test_a_timeout_ends_a_sync_call() -> None:
    with stub(lambda _: None) as (url, _):
        with pytest.raises(httpx.ReadTimeout, match="timed out"):
            Client(url, timeout=0.2).as_user("t").search_sync()
