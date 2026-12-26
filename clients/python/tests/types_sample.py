"""What a type checker reads of the client. mypy checks this file; nothing
runs it."""

from typing import assert_type

from gnomon_client import Caller, api


async def sample(caller: Caller) -> None:
    assert_type(await caller.search(text="Jo"), api.SearchResponse)
    assert_type(caller.add_episode_sync("support", "text", "2026-03-01T09:00:00Z"), api.AddEpisodeResponse)
    target: api.AsOfTarget = {"type": "node", "id": "n"}
    assert_type(await caller.get_as_of(target), api.GetAsOfResponse)

    await caller.search(added_later=True)  # type: ignore[call-arg]
    await caller.add_episode("support", "text")  # type: ignore[call-arg]
