# gnomon-ai-eve

The [eve](https://www.npmjs.com/package/eve) adapter of gnomon memory
([ADR-0041](../../docs/adr/0041-adapters-live-in-this-repository-and-release-under-their-own-versions.md)).

It is not published and has no memory provider yet. What is here is the package
and its test harness.

## Versions

| What | Supported |
|---|---|
| eve | 1.29.0 or later, below 2 |
| gnomon | 0.0.x, the server on the same minor |
| Node | 24 or later |

`gnomon-ai-client` (the HTTP client) and `gnomon-ai` (the binding) are optional
peer dependencies. Install the one your application uses.

## Tests

    mise run test:adapter-eve

The task needs cargo, Node and Docker. It builds the package, gnomon's HTTP
client and the `gnomon` binary from this checkout, starts a migrated Postgres,
and runs `tests/*.test.mjs`. No model key is needed: eve's model is a script the
test holds, and gnomon's models are a fake chat endpoint.

A test uses `tests/harness.mjs`:

- `startGnomon()` runs `gnomon serve` and gives a `gnomon-ai-client` caller for
  a user, which reads what gnomon holds.
- `startModel(respond)` is eve's model. It records each request it gets in
  `requests`, and `respond` chooses the reply.
- `startAgent(name, { model })` builds the eve agent in `tests/agents/<name>`
  and serves it. `send(message)` opens a session and runs one turn.
