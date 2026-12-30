"""The deadline that `context`, `search` and a non-waiting `add_episode` take
(#428, ADR-0040), against a database that stops answering."""

from __future__ import annotations

import asyncio
import re
import time
import uuid

import pytest
from fake_model import FakeModel
from slow_database import SlowDatabase
from test_client import DATABASE_URL, EPISODE, claims, model, needs_database  # noqa: F401

import gnomon

# Each call that takes a deadline: its name, its positional arguments and its
# keyword arguments.
CALLS = {
    "context": (("billing",), {}),
    "search": ((), {"text": "billing"}),
    "add_episode": ((), {**EPISODE, "wait": False}),
}


@pytest.fixture
def database():
    assert DATABASE_URL is not None
    proxy = SlowDatabase(DATABASE_URL)
    yield proxy
    proxy.close()


def connect(model: FakeModel, database: SlowDatabase):
    """A caller of a Tenant of its own, on a client with one connection, and
    the Tenant."""
    config = model.config() | {"pool": {"max": 1}}
    client = gnomon.Client(config, database_url=database.url, tls="plaintext")
    tenant = str(uuid.uuid4())
    return client.as_user(claims(tenant)), tenant


def call(caller, form: str, name: str, **more):
    args, kwargs = CALLS[name]
    if form == "sync":
        return getattr(caller, f"{name}_sync")(*args, **kwargs, **more)

    async def scenario():
        return await getattr(caller, name)(*args, **kwargs, **more)

    return asyncio.run(scenario())


@needs_database
@pytest.mark.parametrize("form", ["async", "sync"])
@pytest.mark.parametrize("name", list(CALLS))
def test_a_call_ends_at_its_deadline_and_frees_its_connection(model, database, name, form):
    caller, tenant = connect(model, database)
    call(caller, form, name, tenant=tenant, deadline_ms=20000)

    database.stall()
    started = time.monotonic()
    with pytest.raises(gnomon.UnavailableError) as raised:
        call(caller, form, name, tenant=tenant, deadline_ms=500)
    assert 0.5 <= time.monotonic() - started < 5, "the call outlived its deadline"
    assert "did not end within its deadline of 500ms" in raised.value.message

    # The pool keeps one connection, so this call runs only if the slot of the
    # call that was dropped is free. That call's connection is closed, and
    # this one opens another.
    database.resume()
    call(caller, form, name, tenant=tenant)
    assert database.connections == 2


@needs_database
def test_a_deadline_passed_during_commit_names_the_episode_to_call_again_with(model, database):
    caller, tenant = connect(model, database)
    caller.search_sync(tenant=tenant, text="billing")

    database.stall_at_commit()
    with pytest.raises(gnomon.UnavailableError) as raised:
        caller.add_episode_sync(**EPISODE, tenant=tenant, wait=False, deadline_ms=1000)
    named = re.search(r"Episode ([0-9a-f-]{36}) may or may not have been stored", raised.value.message)
    assert named, raised.value.message
    episode_id = named[1]

    target = {"type": "episode", "id": episode_id}
    stored = caller.get_as_of_sync(target, tenant=tenant)["episode"]
    assert stored["content"] == EPISODE["content"], "the COMMIT had reached the server"
    again = caller.add_episode_sync(**EPISODE, tenant=tenant, wait=False, episode_id=episode_id)
    assert again["episode_id"] == episode_id
    assert caller.get_as_of_sync(target, tenant=tenant)["episode"] == stored


@needs_database
def test_a_waiting_add_episode_takes_no_deadline(model, database):
    caller, tenant = connect(model, database)
    with pytest.raises(gnomon.InvalidRequestError, match="wait false"):
        caller.add_episode_sync(**EPISODE, tenant=tenant, deadline_ms=500)
    with pytest.raises(gnomon.InvalidRequestError, match="at least 1"):
        caller.search_sync(tenant=tenant, text="billing", deadline_ms=0)
    assert database.connections == 0
