---
status: accepted
---

# Adapters record each message as an Episode, and every Kind ranks by default

An agent's memory is fed by Conversations, and until now an Episode was free text with no speaker and no place in one. A model reading "I moved to Berlin" could not tell who "I" was, "Yes, book that one" meant nothing without the question before it, and an agent's echo of what a user said counted as a second source for it.

- One Episode holds one message. It gains an optional `speaker`, who said it, and an optional Conversation, an opaque key. It gains no message role and no free-form metadata.
- An Episode is evidence or it is not. An agent's reply is not. gnomon keeps it and reads it as background, and the Store refuses any Contribution, statement or Citation of it.
- Adapters capture no tool results by default. An application may add a result it trusts as an Episode of its own.
- A note the agent chooses to save is evidence, with the agent as its speaker. It has Authority -1. What people say has 0, and the application chooses the Authority of anything else it adds.
- Only the application or the adapter sets Authority, speaker and the evidence mark, never the model. The MCP `add_episode` tool takes none of the three, and the server records its Episodes as the agent's notes.
- The adapter takes a person's `speaker` from the verified caller: the display name, or the user ID when there is none. `recorded_by` keeps the ID.
- For an Episode with a Conversation, the Pipeline reads the Episodes just before it in the same Conversation and Scope as background, up to `max_background_episodes`. The caller passes no IDs: a call that passes both a Conversation and a `background` list is refused on every Surface.
- Every Kind ranks by default, root Kinds included. A Kind can be set to latest-wins, and a child Kind takes the nearest setting above it (amends ADR-0007).

## Considered options

- The reply as extra text on the user's next Episode. Every Episode would stay a source of Versions, but the last reply of a Conversation would be lost.
- Extracting from replies and ranking them low. An echo would still support a value after the user's Episode was erased.
- `Alice: ...` written into the text, with no new field. A message could hold a line that poses as another person.
- Notes that are not evidence. An agent connected only over MCP has no other way to write, so its memory would stay empty.
- Ranked merge turned on by each deployment. Forgetting it, in any new Tenant, would silently rank notes equal to people.
- Removing the per-Kind setting and always ranking. Some Kinds, such as the status of a job, want the latest statement to win whoever made it.
- Notes ranked equal to people. A stale or mistaken note could override what a person said.

## Consequences

Every Kind ranking by default, and a child Kind taking the nearest setting above it, are built. So are the speaker, the Conversation and the evidence mark, on the Store, the Rust API, HTTP and both bindings. The MCP `add_episode` tool takes no Authority, speaker or evidence mark, and no person mark (ADR-0043), and records each Episode as a Note: evidence, Authority -1, with `agent` as its speaker. It does take a Conversation. So is reading a Conversation's earlier Episodes as background, and telling Extraction who said each Episode that has a Speaker. The evidence mark is built on the Store and the Rust crate: the Store refuses any Contribution, statement, bound statement or Citation of an Episode that is not evidence, and the Pipeline runs no Extraction on it.

- A note cannot end or correct what a person said over the same Valid time on a Kind that ranks. The statement is held, and takes effect if the person's Episode is erased or retracted (ADR-0007). Ranking protects only the same Node or Edge, so a note can still add a second Edge beside the person's.
- Equal Authority chooses values as latest-wins does, so a consumer that never sets Authority sees no change in them. Statements of a bound, made with `state_bound` and `state_edge_bound`, can differ when Episodes are recorded out of Reference-time order. The Pipeline makes them too, when an Episode repeats an Edge with a different bound. Ranked merge takes the statement with the later Reference time first, where latest-wins takes the one recorded later. Ranked merge can also hold a group of statements whole because it lost one of its bounds, which latest-wins does not (ADR-0007). A consumer that set Authority on a Kind that did not rank will see it take effect. No release is tagged.
- Only the Rust crate and SQL can set a Kind to latest-wins. The Python and TypeScript adapters cannot make that exception until it is exposed to them.
- A queued or retried stage gets the same background as a waiting call for an Episode with a Conversation, because the Store holds what the stage record does not (ADR-0011). A `background` list is in neither, so a list beside a Conversation would make the two differ, and the call that passes both is refused with `invalid_request`. The list remains for an Episode with no Conversation, and only the waiting call reads it.
- An Episode is immutable, so reusing its ID with another speaker, Conversation or evidence mark is refused like any other difference.
- A reply may repeat what a user said. Erasing the user's Episode leaves those words in the reply, though nothing is derived from them, and `list_node_episodes` does not list a reply, because nothing cites it. Erasing the Scope removes both.
