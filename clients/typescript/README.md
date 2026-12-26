# gnomon-ai-client

The TypeScript HTTP client of [`gnomon serve`](https://github.com/workandthrive-ai/gnomon-ai). Its types and methods are generated from the server's OpenAPI document, and its methods have the names of the `gnomon-ai` npm package's. It needs `fetch` and has no dependencies. It is tested on Node 24 and later.

```ts
import { Client, GnomonError } from 'gnomon-ai-client'

const client = new Client({ baseUrl: 'http://127.0.0.1:8080' })

// The access token of the user the call is for, or a function that returns it.
const caller = client.asUser(accessToken)

await caller.addEpisode({
  scope: 'support',
  content: 'Jo reported a billing problem.',
  reference_time: '2026-03-01T09:00:00Z',
})
const found = await caller.search({ text: 'billing' })
const context = await caller.context({ query: 'billing', max_tokens: 500 })

// The queue routes take a worker token (`gnomon token mint-worker`).
await client.asWorker(workerToken).runQueue({ deadline_ms: 20000 })
```

`asUser` and `asWorker` differ only in which token the server expects. The server decides what a token may call.

## Errors

A refused call throws a `GnomonError`. Its `code` is the API's stable error code, `message` is the server's detail, `status` is the HTTP status and `retryAfter` is the reply's `Retry-After` in seconds, when it has one. `private_detail` is the message again, because the server does not send the full text of an error.

A gateway's 502, 503 or 504 with no problem details is `unavailable`, and its 429 is `rate_limited`. Any other refusal with no problem details throws a plain `Error` that names the status. The client follows no redirect, so a redirect is such an error.

A call that gets no reply, or whose reply is cut off, throws the `TypeError` of `fetch`, with the network's error as its `cause`. An aborted `signal` throws its own reason instead, such as a `TimeoutError`.

A token that is empty or that a header cannot carry throws a `TypeError` before anything is sent. So does `new Client` with a `baseUrl` that is not an `http` or `https` URL, or that holds a user name or a password. These errors have no `cause`, so a retry can tell them from a network error, and they do not repeat the token or the URL.

## Deadlines and retries

The client retries nothing and sets no deadline of its own, but Node does. Pass `{ signal }` as the second argument to stop waiting:

```ts
await caller.context({ query: 'billing' }, { signal: AbortSignal.timeout(3000) })
```

The server may still finish the call.

Node's `fetch` gives up on a server that has sent no reply for 300 seconds. The call then fails as a network error whose `cause.code` is `UND_ERR_HEADERS_TIMEOUT`, and a longer `signal` does not raise the limit. The server may still finish that call too. `addEpisode` and the four Erasures have no deadline on the server, so either can take longer than that. Pass `wait: false` to `addEpisode`, and it returns once the Episode is stored and leaves the stages to the queue.

## The connection

The client accepts plain `http` to any host, and the token then crosses the network unencrypted. Use `https` for any server that is not on this machine.

Node uses no proxy unless `NODE_USE_ENV_PROXY=1` or `--use-env-proxy` is set. Then it sends calls to the proxy that `HTTP_PROXY` and `HTTPS_PROXY` name, calls to a loopback host among them. Over plain `http` the proxy can read the token. To keep calls to this machine off the proxy, set `NO_PROXY=localhost,127.0.0.1`.

## Versions

The client releases under gnomon's version number, so one version names one API. Upgrade the server before the client. The server refuses a request field it does not know, with `invalid_request`, and a patch release can add one. Within one minor version, a newer server takes an older client's requests.
