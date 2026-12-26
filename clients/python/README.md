# gnomon-ai-client

The Python HTTP client of [`gnomon serve`](https://github.com/workandthrive-ai/gnomon-ai), imported as `gnomon_client`. Its types and methods are generated from the server's OpenAPI document, and its methods have the names and arguments of the `gnomon-ai` package's. It needs Python 3.12 or later and depends on `httpx`.

```python
from gnomon_client import Client

client = Client("http://127.0.0.1:8080")  # once per application

# The access token of the user the call is for, or a function that returns it.
caller = client.as_user(access_token)

await caller.add_episode("support", "Jo reported a billing problem.", "2026-03-01T09:00:00Z")
found = await caller.search(text="billing")
context = await caller.context("billing", max_tokens=500)

# The queue routes take a worker token (`gnomon token mint-worker`).
await client.as_worker(worker_token).run_queue(deadline_ms=20000)
```

Each method has a sync twin with the suffix `_sync`, such as `search_sync`. An argument left out, or `None`, is not sent. `gnomon_client.api` holds each request and response as a `TypedDict`, and `call(operation, request)` runs an operation with a request body of your own.

`as_user` and `as_worker` differ only in which token the server expects. The server decides what a token may call. An async call can await what a token function returns.

## Errors

A refused call raises the subclass of `GnomonError` for its code, such as `ForbiddenError`. `code` is the API's stable error code, `message` is the server's detail, `status` is the HTTP status and `retry_after` is the reply's `Retry-After` in seconds, when it has one. `private_detail` is the message again, because the server does not send the full text of an error. A code from a newer server than the client raises `GnomonError` itself, and `BY_CODE` maps each known code to its class. These are this package's classes, not the `gnomon` package's.

A gateway's 502, 503 or 504 with no problem details is `UnavailableError`, and its 429 is `RateLimitedError`. Any other refusal with no problem details raises a `RuntimeError` that names the status. The client follows no redirect, so a redirect is such an error. A call that gets no reply, or whose reply is cut off, raises what `httpx` raises, a subclass of `httpx.TransportError`.

A token that is empty or that a header cannot carry raises a `TypeError` before anything is sent. The error does not repeat the token. `Client` raises a `ValueError` for a base URL that is not an `http` or `https` URL, and for one with a user name or a password, because `httpx` would send those in place of the token. The error does not repeat the URL.

## Deadlines, retries and connections

The client retries nothing and by default waits without limit. To stop waiting for an async call, cancel it:

```python
async with asyncio.timeout(3):
    await caller.context("billing")
```

A sync call cannot be cancelled. `Client(url, timeout=30)` limits each wait on the network, in seconds, for both forms, and raises `httpx.TimeoutException`. The server may still finish a call you stopped waiting for.

`client.close()` closes the connections of the sync calls, and `await client.aclose()` those of the running event loop. The client sets no limit on how many calls run at once.

The client accepts plain `http` to any host, and the token then crosses the network unencrypted. Use `https` for any server that is not on this machine.

The client keeps no cookie, because one `Client` serves every user. `httpx` reads `HTTP_PROXY`, `HTTPS_PROXY` and `NO_PROXY` from the environment, except for a plain `http` URL on a loopback host, which goes to no proxy, so the token does not leave the machine unencrypted.

## Versions

The client releases under gnomon's version number, so one version names one API. Upgrade the server before the client. The server refuses a request field it does not know, with `invalid_request`, and a patch release can add one. Within one minor version, a newer server takes an older client's requests.

## Development

`scripts/test-py-client.sh` checks and tests the client, from the repository root. After a change to the OpenAPI document, run `scripts/test-py-client.sh update` and commit the result.
