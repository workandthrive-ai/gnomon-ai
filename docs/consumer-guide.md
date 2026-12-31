# Using gnomon from an application

This guide helps you pick the way your application reaches gnomon and use it safely. It assumes the schema is installed (see "Installing the schema" in the [README](../README.md#installing-the-schema)) and uses the words of the [glossary](../GLOSSARY.md): Tenant, Scope, Episode, Version and so on. To set up logs, traces and metrics, see [Observing gnomon](#observing-gnomon).

## The interfaces

gnomon is one Rust library with five ways in.

| Interface | Runs | Who verifies the caller's token | What it exposes |
|---|---|---|---|
| Rust crate `gnomon` | in your process | your application | the whole Store API and the Pipeline API |
| Python package `gnomon-ai` | in your process | your application | the Pipeline calls, with the Store calls beside them |
| npm package `gnomon-ai` | in your process | your application | the same calls as the Python package |
| HTTP API (`gnomon serve`) | in its own process | the server | the same calls as the bindings, one `POST /v1/<operation>` route each |
| MCP (`gnomon serve` or `gnomon mcp`) | in its own process | the server | a subset of tools for a model: `context`, `search`, `get_as_of`, `traverse`, `citations`, `add_episode`, `retract_episode`, and `erase_episode` when `mcp.erasure` is on |

The bindings and the HTTP API share one list of operations, one set of request and response bodies, and one set of stable error codes, so a request that works on one works on the others.

- The Pipeline calls are the entry point: `add_episode`, `maintain`, `context`, and, for the queue, `run_queue` and `count_due`. The bindings add [`run_due`](#running-the-queue-with-no-server), which is no operation.
- The Store calls sit beside them: `get_as_of`, `traverse`, `search`, `citations`, `list_node_episodes`, `retract_episode`, the Erasure calls (`erase_episode`, `erase_node`, `erase_edge`, `erase_scope`), Kind registration (`register_kind`, `read_kind`), and `kind_schemas`, which gives one flattened JSON Schema per Kind for generating your own types.

Over MCP, `add_episode` records a Note: an Episode the agent chose to save. It is evidence, has Authority -1 and the Speaker `agent`, and is not a person's message. The tool takes none of `authority`, `speaker`, `evidence` and `from_person`, so a model cannot give its own words the rank of a person's. Record messages, documents and tool results over the bindings or HTTP, where your application sets them:

- `evidence: false` for an agent's reply. It is kept and read as background, and nothing is derived from it. With an embedder its one stage is `passage_embeddings`, which stores a vector for each of its Passages, by which `search` finds it. Without an embedder, the call returns `stages: []` with `complete: true`.
- `from_person: true` for a person's own message.
- `authority` to rank a document or a tool result you trust. What people say has 0 and a Note -1.

Neither the bindings nor the HTTP API expose the Store's direct writes, such as `create_node`, `write_edge` or `correct_node`, or `set_merge_rule`. Every Node and Edge they write comes from an Episode through the Pipeline. A deployment that needs the direct writes or merge rules uses the Rust crate.

Beyond the calls, the bindings and the server differ in what they trust and what they bound:

- A binding runs each call with the claims you give it and checks no token. The server verifies a bearer token against the issuers in its configuration before any call.
- A binding's worker caller (`as_worker` in Python, `asWorker` in Node) needs no token. The server's queue routes, `run_queue` and `count_due`, accept only a worker token from a worker issuer (`gnomon token mint-worker`), and refuse a user token. A worker issuer lists its public keys in `public_keys`, each under a `kid`. To rotate a key, list the new one beside the old, mint with `--kid <new>`, and remove the old one once the last token it signed has expired, at most an hour later.
- The server's MCP endpoint takes a token whose `aud` is its issuer's `mcp_audience`. MCP clients ask for a token for the URL in `mcp.resource`, so when it is set, the server refuses to start unless each user issuer's `mcp_audience` is that URL.
- The server bounds its own work. A binding has none of these bounds, so your application sets its own limits.
  - It can cap one Tenant's `add_episode` and `maintain` calls in flight, with `limits.tenant_calls`, which is unset by default. It refuses a call over the cap at once with 429, `rate_limited` and `Retry-After: 1`, as a tool error on MCP. The Python client raises `RateLimitedError`. Stages that an `add_episode` leaves for the worker are not counted, and a token with no Tenant counts in one bucket that all such tokens share.
  - It refuses a body over `server.max_body_bytes`.
  - It runs at most `server.max_model_calls` model calls at once, and shares them between Tenants. A free slot goes to the waiting Tenant that holds the fewest, and one Tenant holds at most `limits.tenant_model_calls`, by default half of the slots and at least one. A call waits for a slot and is never refused. The calls of a single-tenant deployment are one shared pool with no share of its own.
  - It runs at most `server.max_requests_in_flight` requests at once, 256 by default, and refuses one over the cap at once with 503, `unavailable` and `Retry-After: 1`.
  - It ends a call of an Operation with no bound of its own after `server.request_deadline_seconds`, 60 by default, with `unavailable`, and rolls back what the call had not committed.
- A server that takes traffic from outside its host sits behind a TLS-terminating proxy that you run. The proxy owns TLS and the limits per client (README, Running the server).

## The HTTP clients

Each client is generated from the server's OpenAPI document. Both release under gnomon's version number, so one version names one API.

Upgrade the server before the client. The server refuses a request field it does not know, with `invalid_request`, and a patch release can add one. Within one minor version, a newer server takes an older client's requests.

### TypeScript

`gnomon-ai-client` on npm, in [`clients/typescript`](../clients/typescript/README.md), calls the HTTP API from TypeScript or JavaScript. Its methods have the names of the npm package's: `addEpisode`, `search`, `context`, `runQueue` and the rest.

```ts
import { Client } from 'gnomon-ai-client'

const client = new Client({ baseUrl: 'https://gnomon.internal.example' })
const caller = client.asUser(accessToken)
const found = await caller.context({ query: 'billing', max_tokens: 500 }, { signal: AbortSignal.timeout(3000) })
```

### Python

`gnomon-ai-client` on PyPI, imported as `gnomon_client` and kept in [`clients/python`](../clients/python/README.md), calls the HTTP API from Python 3.12 or later. Its methods have the names and arguments of the `gnomon` package's, each with a `_sync` twin.

```python
import asyncio

from gnomon_client import Client

client = Client("https://gnomon.internal.example")  # once, at module scope


async def billing(access_token: str) -> str:
    async with asyncio.timeout(3):
        found = await client.as_user(access_token).context("billing", max_tokens=500)
    return found["text"]
```

## Where each interface runs

The bindings are native modules. They load where the host runs a normal Python or Node process on a platform the packages are built for:

- Linux on x86_64 and arm64, with glibc 2.28 or later (manylinux_2_28) or with musl (musllinux_1_2, such as Alpine)
- macOS 11 or later on Apple silicon (arm64), for local development. The server binary is Linux only

The Python package needs Python 3.12 or later. The npm package needs Node 24 or later.

| Host | Use |
|---|---|
| AWS Lambda (Python 3.12 or later, Node 24 or later) | a binding. The release smoke tests run the Linux packages inside Amazon Linux 2023, which these runtimes use |
| Google Cloud Run and Cloud Run functions | a binding, or the server as a container |
| Vercel Functions (Node, or Python 3.12 or later) | a binding is expected to work. Vercel does not document its function libc or say that native modules load, and no test has run there yet |
| A container, VM or long-running process | a binding, or the server |
| Cloudflare Workers | the server |
| Supabase Edge Functions | the server |
| A browser, or any language other than Rust, Python and Node | the server |
| An MCP client, such as an agent host | the server's MCP endpoint, or `gnomon mcp` over stdio |

Cloudflare Workers run in V8 isolates, and Supabase Edge Functions run TypeScript on Deno. Neither documents loading a native Node module, so both are expected to need the server. That claim is unconfirmed: no primary source we have read says either host refuses a native module, and nobody has tried gnomon's package on them. Treat it as a reason to plan for the server there, and test before you rely on either answer.

## Who the caller is

Every call runs as a caller under Postgres row-level security. The database reads the caller's claims from `request.jwt.claims`, which gnomon sets for each call. The Store does not verify those claims. It trusts whatever it is given.

- With a binding, your application verifies the user's token first, and then passes the verified claims to `as_user` (`asUser` in Node). Never pass claims you have not verified, such as claims decoded from a token without checking its signature, or claims a client sent in a request body.
- With the server, the server verifies each token itself and passes the claims it verified to the Store. Your application sends the token as `Authorization: Bearer <token>`.

Pass all the verified claims unchanged. Do not pick out fields or rename them. The database functions decide what a caller may reach, and the reference versions read three claims:

| Function | Reads |
|---|---|
| `gnomon.tenant_id()` | `app_metadata.tenant_id`, or the default Tenant in single-tenant mode |
| `gnomon.allowed_scopes()` and `gnomon.writable_scopes()` | `app_metadata.scopes` |
| `gnomon.user_id()` | `sub`, which gnomon records as who recorded an Episode |

A token without `app_metadata.scopes` reaches nothing. To read these values from somewhere else, such as a membership table, replace the functions as "Claims, Scopes and who recorded an Episode" in the [README](../README.md#claims-scopes-and-who-recorded-an-episode) describes.

### The Tenant goes in `app_metadata`, never in `user_metadata`

Put the Tenant and the Scopes in `app_metadata`. Never put them in `user_metadata`, and never replace the functions to read them from there. On Supabase Auth, any signed-in user can change their own `user_metadata` (`updateUser` with `data`), and Supabase does not check what they write, so a Tenant there lets a user move into another Tenant. Only a trusted server with the project's secret key can set `app_metadata`, for example with `auth.admin.updateUserById(id, { app_metadata: { tenant_id, scopes } })`. A Custom Access Token hook can add the same claims when Supabase issues each token. The same rule holds for any identity provider: the Tenant and Scopes come from a claim the user cannot edit.

The server reads the Tenant from each issuer's `tenant_claim` setting, which defaults to `app_metadata.tenant_id`. The server refuses to start with a `tenant_claim` that leads into `user_metadata`.

A standard Supabase token holds no gnomon Tenant or Scopes. Its `app_metadata` holds only the sign-in provider until you add them. So a user who signs in with no further setup reaches nothing.

### The Tenant argument

Every call takes an optional `tenant`. On every interface, a call that leaves it out runs in the caller's own Tenant: the HTTP API and the MCP tools read it from the token at the issuer's `tenant_claim`, and the bindings read it from the claims at `app_metadata.tenant_id`. When the claims carry no Tenant either, the call runs in the default Tenant in single-tenant mode and fails with `tenant_required` in multi-tenant mode. A Tenant the claims do not carry fails with `tenant_mismatch`.

### Supabase Auth in a Node function

`getClaims()` verifies the token's signature, against the project's public keys when it uses an asymmetric signing key, or by asking Supabase Auth otherwise. `getSession()` reads the session from storage and checks nothing, so never take claims from it.

```js
const { createClient } = require('@supabase/supabase-js')
const gnomon = require('gnomon-ai')

const supabase = createClient(process.env.SUPABASE_URL, process.env.SUPABASE_PUBLISHABLE_KEY)
const client = new gnomon.Client('gnomon.toml') // once, at module scope

async function handle(request) {
  const token = (request.headers.authorization ?? '').replace(/^Bearer /i, '')
  const { data, error } = await supabase.auth.getClaims(token)
  if (error || !data) {
    return { status: 401 }
  }
  const caller = client.asUser(data.claims) // all of them, unchanged
  const result = await caller.context({
    tenant: data.claims.app_metadata?.tenant_id,
    query: request.body.query,
  })
  return { status: 200, body: result.text }
}
```

### Any issuer in Python

Verify the token with a JWT library against the issuer's keys, then pass the claims on. With PyJWT and Supabase Auth's keys:

```python
import os

import gnomon
import jwt

ISSUER = os.environ["SUPABASE_URL"] + "/auth/v1"
keys = jwt.PyJWKClient(ISSUER + "/.well-known/jwks.json")
client = gnomon.Client("gnomon.toml")  # once, at module scope


async def handle(token: str, query: str) -> str:
    key = keys.get_signing_key_from_jwt(token)
    claims = jwt.decode(
        token, key.key, algorithms=["ES256", "RS256"], audience="authenticated", issuer=ISSUER
    )
    caller = client.as_user(claims)  # all of them, unchanged
    result = await caller.context(query, tenant=claims["app_metadata"].get("tenant_id"))
    return result["text"]
```

## Who recorded an Episode

gnomon records `recorded_by` on each Episode: the caller's `sub` when the Episode is stored. Each edit a person makes is a new Episode, recorded by them, so every Version, Summary and Community leads through its Citations to the people who stated it. gnomon keeps no other record of who made a write, so log what else you need in your application.

A background job that works for a person, such as an import of their upload, should record that person. It passes their user ID to the worker caller, and the Episodes it records name them: `as_worker(tenant, scope, user=user)` in Python, `asWorker(tenant, scope, user)` in Node, and `Store::as_worker(tenant, scope, Some(user))` with the Rust crate. Without a user, `recorded_by` is null. The README's section on [claims](../README.md#claims-scopes-and-who-recorded-an-episode) has the details.

## Grants for Erasure and Kind registration

The migration files grant Erasure (`erase_episode`, `erase_node`, `erase_edge`, `erase_scope`) and Kind registration (`register_kind` and the merge-rule setter) to no role, so these calls fail with `forbidden` until the deployment grants them.

The grant is made to a Postgres role, and every signed-in user's calls run as the role `authenticated`. So granting EXECUTE on these functions to `authenticated` lets every user erase what they can read and write, and register Kinds, through every interface. Grant them only if every user may do that. gnomon cannot yet limit them to some users by a claim, so the choice is every signed-in user or none. Left ungranted, the calls fail with `forbidden` for everyone.

MCP offers `erase_episode` only when `mcp.erasure` is on, and the grant applies there as well.

While `erase_scope` runs, every write to that Scope waits. A write that waited then goes ahead, unless it reaches its statement timeout first. What it adds lands in the Scope, and one that names something the Erasure removed is refused. So stop recording for a user before you erase their Scopes, or what arrives meanwhile is kept.

## Cancellation and deadlines

Python and Node differ in what happens to a call you stop waiting for.

- Python: cancelling the task that awaits a call, for example with `asyncio.timeout`, drops the Rust work. The `_sync` forms cannot be cancelled: they run to their end.
- Node: a Promise cannot be cancelled. Dropping it, or racing it against a timer, does not stop the Rust work, which runs to its end whatever holds the Promise. Use the deadlines below instead.

Each long call has a deadline of its own, and these hold whatever the language does:

- `run_queue` stops claiming stages at its `deadline_ms`. `deadline_ms` defaults to 25000 and may be at most 120000. See the next section for a stage still running then.
- `maintain` ends with `unavailable` at its `deadline_ms`, which has the same default and limit.
- In a binding, `context`, `search` and an `add_episode` that does not wait take a `deadline_ms` of their own ([below](#a-deadline-on-context-search-and-add_episode)).
- Each stage of `add_episode` fails at `[pipeline] stage_deadline` and is retried later after a backoff. `stage_deadline` defaults to 300 seconds and `lease_margin` to 60.
- Each attempt on a chat model, the embedder or the reranker gives up after `[models] request_timeout_seconds`, which defaults to 120. In a stage it gets no longer than the time the stage has left. The configuration is refused unless this is less than `[pipeline] stage_deadline`, so set it too when you set a `stage_deadline` of 120 or less. It does not apply to a callback, which has the binding's callback deadline ([below](#model-callbacks-and-their-cost)). A Rust consumer who builds an adapter with `embed::embedder` or `rerank::reranker` gets 120 seconds, and `Roles::from_config` applies the configured value.
- `max_output_tokens`, under `[models.main]` or `[models.small]`, is the most tokens one reply of that role can have. It is optional and at least 1. When it is unset, the `anthropic` adapter sends 16,000 as `max_tokens`, and the `openai` adapter sends no limit, so the vendor's applies. When it is set, the `openai` adapter sends it as `max_completion_tokens`, which an endpoint that knows only `max_tokens` may ignore or refuse. It does not apply to a callback. gnomon does not stream, so a reply must arrive whole within one attempt: with a much larger limit, raise `request_timeout_seconds` above its default of 120 too.
- A chat reply that the limit cut off is not sent again inside the call, because the same limit would likely cut it off again. The call fails. In a stage, the stage record's error code is `model.cut_off`, and the stage is retried later after its backoff until it reaches the retry limit ([Running the queue](#running-the-queue)). A later attempt succeeds only if its reply fits, which a higher `max_output_tokens` in the process that retries it makes possible. An OpenAI-compatible endpoint can report a reply as cut off when it filled the model's context window or reached a limit of the endpoint's own, and then a higher `max_output_tokens` does not help.
- A chat model call, or an embedder call of the `passage_embeddings` stage, the embeddings stage or `maintain`, that fails with a network error, a timeout, a 429 or a 5xx is sent again up to 3 times. Each wait is a random time of up to 1, 2 and then 4 seconds, so workers that failed together do not retry together. When the response has a `Retry-After`, in seconds or as an HTTP date, the wait is the longer of the two. In a stage, a wait that would not end before the stage does is not slept: the call fails at once with the last error. Outside a stage, such as in `maintain`, the same happens to a wait over 30 seconds. A reranker call, and the embedder call of a search or of Resolution, is not retried. A Rust consumer sets the chat budget with `Models::with_budget` and the embedder's with `Pipeline::with_embed_budget`.
- A 429 whose code reports a spend or quota cap is not retried: `insufficient_quota`, `credit_balance_exhausted`, `organization_spend_limit_exceeded`, `project_spend_limit_exceeded`, `api_key_spend_limit_exceeded` or `organization_usage_limit_exceeded` from OpenAI and the servers that copy it, or `enforced_spend_limit_reached` from Anthropic. The stage record's error code names it, such as `model.insufficient_quota` or `embedder.project_spend_limit_exceeded`, in place of `model.status` or `embedder.status`, and its status is 429. In a stage it fails for good on that attempt, and the stage does not run again when you raise the cap. A callback reports no code, so its 429 is always retried.
- A response from a model or a reranker is read up to 4 MiB. A response from an embedder is read up to 64 KiB, plus, for each of `max_batch` texts, 1 KiB and 32 bytes for each of `dimensions` numbers (16,000 when `dimensions` is unset). A larger success fails as a response that cannot be read, and is not retried. A larger error response is still the error its status says, so a 429 or a 5xx is retried.
- The `jina` and `vllm` reranker adapters ask the endpoint not to echo the documents (`return_documents: false`). vLLM 0.34.0 and older ignore that and echo each one, so there a large batch can pass the 4 MiB cap. Lower `max_documents` under `[models.reranker]` to avoid that.

The server ends every other call, the reads, `search`, `context`, Kind registration, `retract_episode` and `count_due` among them, after `server.request_deadline_seconds` (60 by default). The caller gets `unavailable` and can call again, and what the call had not committed is rolled back. A commit already in flight when the deadline falls may still land, so check before you repeat a write that is not safe to repeat. Each Operation's entry in `gnomon::api::REGISTRY` names its deadline class, and the list above is the one that holds today. The server applies no such deadline to `maintain`, `run_queue`, `add_episode` or the four Erasures.

A waiting `add_episode` has no deadline of its own beyond its stages. To bound it, pass `wait=False` (`wait: false` in Node) with a `deadline_ms`, and run the stages from the queue.

### A deadline on context, search and add_episode

In a binding, `context`, `search` and an `add_episode` that does not wait take an optional `deadline_ms`, so that a slow database cannot hold an agent's turn. It is at least 1 and is cut to 120000. Left out, the call has no deadline of its own. It is an option of the binding and no field of the request, so the HTTP API and MCP do not take it.

```python
async def recall(caller):
    return await caller.context("billing", deadline_ms=3000)
```

```js
const found = await caller.context({ query: 'billing' }, { deadline_ms: 3000 })
```

A call still running at its deadline is dropped and fails with `unavailable`. The deadline covers the whole call: the wait for a free connection, opening one, every statement, and the call to the embedder or the reranker. A callback of yours that is running then is not stopped.

The drop frees the call's place in the pool. A connection with an unfinished transaction is closed rather than returned, and the pool opens another when a later call needs one, so the call after a missed deadline can pay for a new connection. PostgreSQL may run the abandoned statement on until it sees the connection gone, which `connection_check_interval` sets on a direct connection, or until `statement_timeout`.

A deadline can pass during the COMMIT of an `add_episode`, so after `unavailable` the Episode may or may not have been stored. Pass `episode_id` and call again with it and the same values: it is stored once, whichever happened. Without one, the call makes an ID and the error's message names it.

A stage that stops part way, because its call was cancelled or its process froze, keeps its lease until `stage_deadline` plus `lease_margin` has passed, 360 seconds with the defaults. Until then no other call takes it: `add_episode` again with the same `episode_id` waits for it, and `run_queue` skips it. The work is not lost. It runs again once the lease ends, unless the stage has reached the retry limit ([below](#running-the-queue)).

## Running the queue

`add_episode` waits for its stages by default. With `wait: false` it returns once the Episode is stored, and the stages wait in the queue.

The queue runs Extraction for the Episodes of a Scope one at a time, in the order they were stored, however many workers run. An Extraction that waits for a retry holds back the later Episodes of its Scope and of no other. One that failed for good holds nothing back. An `add_episode` that waits is outside this order. When it names an Episode that is queued behind another, it still runs the `passage_embeddings` stage, and returns Extraction and the stages after it as `pending`.

A stage that fails in a way that can pass with time, such as a network error, a rate limit or a 5xx, is retried for 24 hours. The queue waits 5 seconds after the first failed attempt, twice as long after each one that follows, and at most an hour. A stage that cannot succeed fails for good on that attempt: a refusal, a 429 that reports a spend or quota cap, or another 4xx from a chat model or an embedder, except 408, 409 and 425. A failed stage does not run again.

The retry limit ends a stage once it has had 34 attempts and was queued 24 hours ago or longer. An `add_episode` that waits, repeated with the same `episode_id`, takes attempts without a wait between them, so it can use up the 34 early. The stage is then still retried until the 24 hours have passed, and a retry set before then runs even when it falls due later. A stage whose worker stops on every attempt, for example because the process runs out of memory, reaches the limit too. The claim after that marks it failed, with `stage.abandoned` as its error code, and goes on to the next one. No attempt ran, so the `failed` count of `run_queue` does not include it. The Episode's stage record shows it.

The bindings start no worker, timer or connection keepalive of their own. Everything happens inside a call you make, because a serverless host may freeze the process as soon as a response returns. So if you pass `wait: false`, run the queue yourself: call `run_due` on the client from a scheduled function or job ([below](#running-the-queue-with-no-server)), or run the server's worker. `count_due` says how many stages and Maintain runs a worker could take now. An Episode that the order holds back is not counted, so zero does not mean that every queued Episode is done.

The server's worker needs no list of Scopes. It finds the Tenant and Scope pairs with due work and runs each as a worker of that pair alone. It runs `server.worker.concurrent_stages` stages at once, 4 by default, and hands each free place to the Tenants in turn, and within a Tenant to its Scopes in turn, so a busy Tenant does not hold back another. It looks for new pairs at most once a second. `server.worker.tenant` and `server.worker.scopes` restrict it, each on its own:

| Set | The worker claims |
|---|---|
| neither | every Scope of every Tenant |
| `scopes` | those Scope keys in every Tenant, which in a single-tenant deployment is those Scopes of the default Tenant |
| `tenant` | every Scope of that Tenant |
| both | those Scopes of that Tenant |

An earlier release's worker claimed nothing without `scopes`. To keep a process from claiming work, start it with `--no-worker`. MCP's `add_episode` returns without waiting when the server's own worker claims the Episode's Scope, which with no list is every Scope.

### Running the queue with no server

An application with no server needs no list of its Scopes. `client.run_due()` in Python, or `client.runDue()` in Node, finds the Tenant and Scope pairs with due work and runs their stages and `maintain` requests one at a time, in the same turns as the server's worker. It acts on each pair as a worker of that pair alone. It is a call on the client, not on a caller, and neither the HTTP API nor MCP offers it. The database login it uses can find work in every Tenant, so call it from a job of your own and not on behalf of a user.

One call ends when no pair is left, after `max_stages` stages and `maintain` runs (100 by default, at most 1000), or once `deadline_ms` passes (25000 by default, at most 120000). `tenant` restricts it to one Tenant. It returns what it ran, and `stopped` says which of the three ended it. `work_left` is true when a pair still has due work, when the call gave up on a stage at its deadline, when `errors` is not 0, or when the call could not find out, as when its deadline passed. Call again then, or on your next schedule. A stage waiting for a retry is not due and does not count. The call reads the pairs once, when it starts. `errors` counts the pairs whose claim or stage ended in an error: each is logged, and the other pairs still run.

`queue_grace` applies to a stage still running at the deadline, as it does for [`run_queue`](#one-scope-at-a-time). It is 0 in a binding, so `run_due` returns by its deadline, also when the database does not answer.

The client remembers where the turn stopped, so the next call on it goes on from there. A call with `tenant` does not move the turn between Tenants. A new process starts the turn again.

With the Rust crate, `Pipeline::run_due` is the same call, and `Store::due_pairs` lists the pairs. A Scope key can name a person, so do not log one.

### One Scope at a time

`run_queue` claims due stages and runs them one after another until the queue is empty, `max_stages` have run, or `deadline_ms` passes. A stage still running at the deadline gets `[pipeline] queue_grace` seconds to finish. After that it is abandoned: its lease must end before another worker retries it, and the model calls it made are spent again.

- In a binding, `queue_grace` defaults to 0, so `run_queue` returns by its deadline. That suits a function with a time limit. The cost is that a stage cut off at the deadline waits out its lease, 360 seconds with the defaults, before it runs again.
- In the server, `queue_grace` defaults to 30 seconds, so a running stage usually finishes. A `run_queue` with a 25000 ms deadline can last up to about 55 seconds.

To call `run_queue` from a function with a time limit, set `deadline_ms` plus `queue_grace` below that limit, with room for the function's own work. A larger grace finishes more stages and spends fewer model calls twice, and a call lasts longer. A grace of 0 keeps each call inside its deadline and leaves a cut-off stage to its lease.

## Model endpoints

The `base_url` of each chat model, the embedder and the reranker uses `https`, or `http` to a loopback host (ADR-0053). To reach a model server over plain `http` at another address, such as one in another container, set `allow_plain_http = true` in its table:

```toml
[models.main]
adapter = "openai"
base_url = "http://ollama:11434/v1"
allow_plain_http = true
model = "your-main-model"
```

The key and the Episode text then travel unencrypted, so use it only on a network you trust. A proxy set with `HTTP_PROXY` or `ALL_PROXY` gets such a request unless `NO_PROXY` names the host. An `http` request to a loopback host never goes to a proxy. A callback makes its own connections, so none of this applies to it.

## Connections and the pool

A client opens no connection when you create it. Create one per process, at module scope, and reuse it for every request. The pool opens a connection when a call needs one and none is free, and runs nothing between calls. The `[pool]` section of the configuration sets it, in seconds:

- `max`: at most 2 connections in a binding and 10 in the server, unless set.
- `idle_timeout` defaults to 300 seconds. A connection idle for longer is closed when a call would take it next. 0 turns this off.
- `wait_timeout` defaults to 30 seconds. A call that waits that long for a free connection fails with `unavailable`.
- `connect_timeout` defaults to 10 seconds, from the DNS lookup to the login.
- `statement_timeout` defaults to 30 seconds. A statement that runs longer is cancelled.
- `idle_in_transaction_timeout` defaults to 60 seconds. A transaction that sits idle for longer between two statements has its session ended.
- `connection_check_interval` defaults to 5 seconds. While a statement runs, the database server checks this often that the client is still connected, so a statement that a cancelled call left behind ends, and releases its locks.
- `long_statement_timeout` defaults to 0, which is no limit. The four Erasure calls (`erase_episode`, `erase_node`, `erase_edge` and `erase_scope`) run under it in place of `statement_timeout`, because a large Erasure takes many seconds. Set it to bound them, to well over the time your largest Erasure takes. A statement that reaches it fails as one that reaches `statement_timeout` does. `maintain` runs under `statement_timeout`. On a Scope of 50,000 Nodes and 50,000 Edges its longest statement took 0.78 seconds, the read the Community detector starts from, and it grows with the Scope. For a Scope hundreds of times larger, raise `statement_timeout`, or set it to 0, in the process that runs `maintain`. The statement timeout does not bound a `maintain` run: that Scope took 674 seconds the first time and 277 the second, in thousands of statements, none over one second. Its `deadline_ms` bounds a call instead, as [above](#cancellation-and-deadlines), and `Pipeline::maintain` called from Rust has none, so run it under a timeout of your own. The README's database section gives the measurement.

The last four are limits the database enforces. The Store sets the first three in every transaction it opens, and the fourth in the calls that use it, so they hold behind a transaction-mode pooler, and they take precedence over the login role's `statement_timeout`, `idle_in_transaction_session_timeout` and `client_connection_check_interval`. To change one, change it here, not on the role. 0 sets nothing for the first three, so the role's own setting applies. For `long_statement_timeout`, 0 is no limit, and it also overrides a `statement_timeout` on the role. PostgreSQL counts a limit up to about 24.8 days, and a longer value is set as that. The statement timeout does not cover the work the database does at COMMIT, such as gnomon's deferred checks.

Only a PostgreSQL server on Linux, macOS, illumos or a BSD can run the connection check. A server on another system, such as Windows, refuses a non-zero value, so every call fails there unless `connection_check_interval` is 0.

A connection is checked when a call takes it. One that died while it sat idle, for example while a serverless process was frozen, is replaced once, and a second failure fails the call with `unavailable`.

On a serverless host, connect through a transaction-mode pooler, such as Supavisor, PgBouncer or RDS Proxy. gnomon needs no pooler setting for prepared statements. Each function instance has its own pool, so `max` times the number of instances that can run at once must fit within the pooler's client limit. Set `idle_timeout` below the time after which the pooler or a firewall drops an idle connection.

## Model callbacks and their cost

A binding may replace the chat model, the embedder and the reranker with an async function in your language (ADR-0016). The formatter and token counter stay in Rust. A callback's cost and failure rules:

- Each call crosses from Rust to your language and back, with its arguments and result passed as JSON. That cost is small beside the network round trip a model call makes, but it has not been measured.
- A callback runs on your language's event loop. A slow or blocking callback holds up the other work on that loop, and the stage that called it.
- Every callback call runs under a deadline. A callback that has not returned by then is cut off and counts as a timeout, which the Pipeline retries within its attempt budget. Neither binding can stop your function: it runs to its end, and its result is not read. So make the function stop its own work, for example with its HTTP client's timeout.
- What a callback raises becomes a typed error by the same rules as a built-in adapter's failure: an error with HTTP status 429 or 5xx is retried within the call, and other statuses and refusals are not. [Running the queue](#running-the-queue) says which of them a stage retries later.
- What a model says about why it refused can repeat the Episode, so gnomon stores it nowhere: the stage record holds the code `model.refused`. Printing a `ModelError`, with `Display` or `Debug`, leaves those words out, and so does the `Debug` output of a `CallbackError`. `ModelError::Refused` shows the vendor's category, such as `cyber`, when it is an identifier. A Rust caller that holds the error can read the words from its `words` field. A reason you give `ModelRefused` in a binding is dropped with the error.

## Finding what was said

`search` returns Episodes in `episodes`, a list apart from `results`, best first. Each hit holds the Episode's ID and Scope, its Speaker (`null` when it names none), its Reference time, whether it is evidence, and the Passage of it that matched best, with where that Passage starts. The words of an Episode and its Speaker are searchable as soon as `add_episode` returns, with `wait: false` too.

- `episode_limit` is the most Episodes to return, at most 200. Left out, it is 10, and 0 returns none.
- `conversation` keeps one Conversation's Episodes, `{"type": "only", "conversation": "thread-1"}`, or leaves them out, `{"type": "all_but", "conversation": "thread-1"}`. All but one includes the Episodes in no Conversation. It filters no other result.
- `known_at` leaves out an Episode recorded after it, or retracted by then. `valid_at` does not apply to an Episode.
- With an embedder, Episodes are found by vector too, so one worded differently from the query is found. The Passage shown is the one that matched, and a hit says where each way of matching ranked it, in `vector` and `full_text`. An Episode stored while the deployment had no embedder has no vectors, and only its words find it. A vector is stored some time after `add_episode` with `wait: false` returns.
- `context` shows no Episode yet.

### The query's embedding

With an embedder, `search` embeds the `text` when the request has no `embedding`, so Versions, Summaries, Communities and Episodes all match by vector. The response says `embedded: true`. When the embedder fails, or its reply is not one vector of the Store's embedding dimension, finite and not all zeros, the call searches by text alone and says `embedded: false`. It does not retry. It makes no embedder call for a text that is empty or only white space, or for a `weights.vector` of 0.

A call with no [deadline](#a-deadline-on-context-search-and-add_episode) waits for the embedder's one attempt, which a built-in embedder ends after `[models] request_timeout_seconds`, 120 by default. Over HTTP and MCP the server's `server.request_deadline_seconds`, 60 by default, ends the whole call before that, with `unavailable` and no search by text. A `deadline_ms` covers the embedder call too, and does not fall back to text when it passes: the call fails with `unavailable`. So set the embedder's own timeout below what a turn can wait if a slow embedder should not cost the whole `search`.

In the Rust crate, `Pipeline::search` does this. `Caller::search` searches with what it is given and makes no model call.

## Search on a Node with many Edges

Search's neighbourhood branch follows Edges from the seed Nodes. It counts the Episodes that cite every Edge joining a Node before it keeps the 50 most-mentioned, so its cost grows with the Edges a Node has, and the limit of 50 bounds the result and not the work. The performance suite's budgets for the fused Search (p95 under 100 ms at 50,000 visible rows and under 250 ms at 200,000) hold for graphs where no Node has more than 2 Edges. They have not been shown to hold for a Node with thousands of Edges.

In one measurement, over 50,000 Nodes with 5 hub Nodes of 5,000 Edges each, a hub seed took 110 to 126 ms in the neighbourhood branch alone, and five hub seeds took about 555 ms. Connectedness over hub candidates took about 210 ms. So a Search that names a hub as a seed, or reaches one at depth 2, can miss its budget. A hub seed cost the same at depth 1 and at depth 2. Depth 1 only avoids expanding a hub that a seed's neighbour leads to, which cost about 110 ms in the same measurement. If your graph has such a Node, keep it out of the seeds, use depth 1 when a seed sits next to it, and measure with your own data. ADR-0010 has the measurement and its limits, and issue #72 tracks the fix.

## Many workers writing to one Scope

An application can run many model-driven workers at once: one step finds sources, many workers read them in parallel, others check what the readers found, and a last step reads the result. gnomon can be the memory they share. In this section a worker is one of your application's model-driven steps, not gnomon's queue worker. The test [`concurrent_writers.rs`](../crates/gnomon/tests/concurrent_writers.rs) runs this pattern with ten workers and four Episode Retractions. It checks what Retract Episode ends and leaves current, the value ranked merge chooses, As-of reads from before each Episode Retraction, and Context.

- **One Scope per run or phase.** Every worker of the run writes to it and the last step reads it. It keeps one run's findings apart from another's, and `erase_scope` removes a run whole.
- **One Episode per worker output.** Pass each output to `add_episode`, with the Reference time of what the worker read.
- **Authority to choose between workers.** Give the Episode of a worker whose findings should win a higher `authority`. Every Kind ranks by default, so a value that several Episodes state for the same property over overlapping Valid times is chosen by Authority, then Reference time, then Recorded time (ADR-0007, ADR-0034). Where the latest statement should win whoever made it, such as for the status of a job, set the Kind to latest-wins (`set_merge_rule` with `MergeRule::LatestWins`, in the Rust crate). Do it before the workers write: each value records the rule in force when it was written, and a change of rule reaches a property at an instant only once something new is stated about it there (ADR-0055). Concurrent workers record their Episodes in no fixed order, so two Episodes with the same Authority and Reference time that state different values leave the choice to whichever was recorded last.
- **Retract Episode when a check disproves a finding.** Call `retract_episode` with the Episode's ID. It can land at any time, even while the Episode's graph stage is still running. A write that names a retracted Episode is refused when it commits: a retracted Episode takes no new Contribution, statement, bound statement or Citation (ADR-0028). So a `retract_episode` call that lands during the graph stage ends that stage: `add_episode` returns with the graph stage failed, code `store.invalid_write`, and the stage is not run again. That call retracted nothing, because the stage had written nothing yet. If you want the Versions written and then retracted, so that As-of reads show what the worker found, call `retract_episode` after `add_episode` has returned. A write and a `retract_episode` call that reach their commits at the same instant can still each miss the other (ADR-0028).
- **An As-of read to see what the system believed when a worker decided.** Keep the instant the worker read the graph, and pass it as the known-at instant of `get_as_of` or `context`. Retract Episode leaves that history readable. A later read at that instant returns the same rows only once every transaction that started at or before it has ended, because a write's rows take the start of its transaction as their Recorded time but other transactions see them only at commit. A write that started before the instant and commits after it shows up in a read at that instant made after the commit. If you need a later read to match, pick an instant older than your longest write transaction. An Erasure can still change what a read at any instant returns (ADR-0007).

What Retract Episode changes:

- It records an Episode Retraction. From then on none of the Episode's values count, whether or not they were winning, so the current Versions read as an Erasure of the Episode would leave them, and keep doing so at every later write: a Version only the Episode supported stops being current, one another Episode also supports is replaced by one with only that Episode's values, and a value of the Episode's that another Episode outranked does not come back when that Episode goes. As-of reads at a later known-at instant, Search and Context no longer return the Episode's values.
- The Episode's own Corrections, Ends of validity and Retractions stop counting.
- Summaries and Communities that cite the Episode stay until the Pipeline regenerates them. A Summary that cites it is regenerated at the next refresh whatever the minimum, and no Summary or Community written after the Episode Retraction cites it.
- It deletes nothing. The Episode, its Contributions and its Citations stay, and an As-of read at a known-at instant before the Episode Retraction still returns the retracted Versions.

What Retract Episode leaves current:

- A Version where another Episode states every value the retracted Episode did, over the same Valid time, stays current and is not reported as retracted.
- Retracting the highest-Authority Episode brings back the value it outranked, as Erasure would. Unlike Erasure, Retract Episode deletes nothing and rewrites no closed history.

## Errors

Every failed call carries one of the stable error codes, such as `forbidden`, `tenant_mismatch` or `unavailable`. The Python package raises a subclass of `gnomon.GnomonError` for each code (`gnomon.BY_CODE` maps a code to its class). The npm package throws a `GnomonError` whose `code` is the code. The HTTP API returns RFC 9457 problem details with the same `code`.

The message of an error is its public detail, which is safe to show to your own users. `database`, `invalid_connection`, `forbidden` and `conflict` get a fixed text, because the full text can name a host, a table or a value (ADR-0030). Every other code keeps its own text.

In Python and Node the full text is on the error's `private_detail`. Log it on purpose, and do not show it to your own users. [Observing gnomon](#observing-gnomon) covers what to log and count.

A call that reaches the statement timeout, the long statement timeout or the idle timeout ([Connections and the pool](#connections-and-the-pool)) fails with `database`, and the transaction that reached it saves nothing. `private_detail` says which limit it was, and a Rust caller gets `Error::Timeout`, which names it. With `idle_in_transaction_timeout` at 0, a session that the login role's own idle timeout ends usually fails with `unavailable` instead, as a lost connection does.

Only the server's Surfaces raise the codes `unauthenticated` and `rate_limited`, so an in-process client never sees them. The Python package keeps `UnauthenticatedError` and `RateLimitedError` so that every code has a class.

A call that conflicts with a concurrent transaction fails with `conflict` (HTTP 409). The Store runs a single call again, up to 8 times, before it returns `conflict`, so a call that returns it has lost each time. Run the call again. An Erasure and a write, or two writes, that share a stored text can deadlock on its full vector and cause this, and PostgreSQL rolls one back in full (ADR-0007, #131). Two Erasures do not, because one waits for the other at the erasure count of the text's Scope (ADR-0054). By reading, no erased value is left. A Rust caller that holds a Store transaction gets `conflict` from the transaction and must run the whole transaction again. A caller of raw SQL gets the deadlock error, SQLSTATE 40P01, and must do the same.

## Observing gnomon

Telemetry is what gnomon sends out of a call besides its response: logs, spans, metrics and events. This section says what it holds, how to collect it, and what it leaves to your application.

### The rule for Telemetry

Telemetry carries only fields on an allowlist ([ADR-0051](adr/0051-telemetry-carries-only-fields-on-an-allowlist-and-erasure-does-not-reach-it.md)). The list is [`FIELDS`](../crates/gnomon/tests/support/telemetry.rs), and a test fails on any field of an event or span that is not on it.

- It holds no Episode text or recalled text, no token or claim, no model API key, and no text of a database or model error. An error is named by its code and, from the database, its SQLSTATE.
- It holds no name you chose, such as a Scope, Speaker, Conversation or Kind name, and no `sub`. A Scope such as `user:<sub>` can identify a person.
- It does hold the Tenant ID and the IDs gnomon generates, such as an Episode's. You can join one to its row in Postgres, under row-level security. To trace by Scope, put the Scope in your application's own spans.

The rule covers what gnomon emits. It does not cover what your application logs.

### Logs and traces from the server

`gnomon serve` and `gnomon mcp` write the log to standard error, filtered by `RUST_LOG` (default `info`).

The server drops every event and span of a library it uses, and `RUST_LOG` cannot let one back in, because a library can log what a client or a database chose. So you will not see, for example, a warning from the MCP library that it refused a request's `Host` header.

These are the main lines, with the fields of each.

| Message | Level | Fields | Means |
|---|---|---|---|
| `stage usage` | info | `episode`, `stage`, `model`, `calls`, `input_tokens`, `output_tokens`, `cost_usd` | What one stage attempt used of one model |
| `a call failed` | warn or error | `operation`, `code`, `sqlstate` | A call on the HTTP API or MCP failed with `database`, `invalid_connection`, `forbidden` or `conflict`. Other codes are not logged |
| `a call was refused` | info | `reason`, `route`, `operation` | gnomon did not accept the caller's token, or could not check it |
| `a call ended at the request deadline` | warn | `operation`, `deadline` | `server.request_deadline_seconds` passed |
| `an Erasure committed` | info | `operation`, `tenant`, `erased_episodes`, `erased_nodes`, `erased_edges`, `recomputed_nodes`, `recomputed_edges`, `outcome`, `duration` | An [Erasure](#erasure-events) committed |
| `the queue call failed` | warn | `code`, `sqlstate` | The queue worker's call failed, and it runs again |
| `a Valid-time bound disagrees with its precision, so it is stored as unknown` | warn | `episode`, `bound`, `precision`, `value_length`, `reason` | A model's reply held a date that could not be used |
| `the traces could not be exported` | warn | none | A batch of spans did not reach the collector |
| `gnomon is starting` | info | `build_version` | Logged once, as `gnomon serve` or `gnomon mcp` starts |

To export traces, set `server.otlp`:

```toml
[server.otlp]
endpoint = "http://collector:4318"
```

`gnomon serve` then sends spans over OTLP/HTTP (protobuf) to `<endpoint>/v1/traces`, under the service name `gnomon`. The released container image is built with this. A build from source needs `--features otlp`. `gnomon mcp` exports nothing. An `http` endpoint sends the spans unencrypted, so use one only on a network you trust.

Every exported span says which build and which replica made it, in two attributes of its resource: `service.version`, the gnomon release, and `service.instance.id`, a random UUID made when the process starts. It changes on each restart.

Send a W3C `traceparent` header with a call over the HTTP API or MCP, and the Operation's span is a child of your span, in your trace.

- gnomon reads no other header for this. It does not record or pass on `tracestate` or `baggage`.
- A malformed `traceparent` is ignored, and the span starts a trace of its own.
- gnomon follows the sampling decision in the header. A `traceparent` whose sampled flag is off, such as one that ends `-00`, means the call's spans are not exported.

- Each Operation call over the HTTP API or MCP runs in one span named for the Operation, such as `search`. The events the call makes while it runs are exported with it, or with the span beneath it that they happen in. An exported event has its message as its name and its fields as its attributes, without its level or its target.
- The span holds `operation`; `surface`, `http` or `mcp`; `tenant`, the ID of the Tenant the call ran in; `outcome`, `ok`, the error code, or `cancelled` for a call dropped before it answered; and `duration`, in seconds.
- When a call ends before the database runs it, `tenant` is the one the token holds at the issuer's `tenant_claim`, and it is left out when the token holds none. It is never a Tenant that only the request names.
- A call refused before its Operation runs, such as one with a refused token, has no span. `a call was refused`, `a call ended at the request deadline` and `a call failed` are logged outside the span, so they are in the log only.
- The queue worker has no Operation span yet. The Store calls and model attempts of the stages it runs, and its `maintain` runs, have spans of their own, which have no parent, and an event it logs outside them is in the log only. The Store calls by which it looks for work and claims it have no span, whether or not they find any, so an idle worker exports none. A poll that fails logs `the queue call failed`. `run_queue` over the HTTP API polls the same way, so its Operation span has beneath it only the work it claimed. A binding's `run_due` is no Operation and has no span of its own.
- `RUST_LOG` filters the export as well as the log. At `warn` or `error`, the spans, the usage events and the [Erasure events](#erasure-events) are dropped from both. `RUST_LOG=info,gnomon::store=warn` drops only the Store spans.

[Spans beneath an Operation](#spans-beneath-an-operation) show where a slow call spent its time.

#### Spans beneath an Operation

Each has two attributes: `outcome`, `ok`, the error's code, or `cancelled` for one dropped before it answered; and `duration`, in seconds. At the server's request deadline, one still running says `unavailable`, as the Operation's span does. So does one still running when a `maintain` run reaches its own deadline or, in the queue, its lease.

| Span | Covers |
|---|---|
| `store.<method>`, such as `store.search` or `store.write_node` | A single Store call: the wait for a connection, its statements and COMMIT. A call that runs again after a conflict has one span for each run, so the reruns show |
| `store.transaction` | A Store transaction that its holder starts and ends, whether it makes one call or several, from the wait for a connection until it ends. The Pipeline reads and writes a stage's work in these. It is `ok` when it committed or was rolled back with no call failed, and `rolled_back` when a call in it failed or it was dropped between two statements, even at the request deadline. One dropped while a statement was unanswered is `cancelled`, or `unavailable` at the deadline. The calls in it have no span of their own, apart from Search |
| `store.search`, under `store.transaction` | A Search inside a transaction, as `context` runs it |
| `pipeline.context` | A request for Context |
| `pipeline.embed_query` | The embedding of the query of `context` or `search`, with the embedder's attempt beneath it |
| `pipeline.rerank` | The reranking, with the reranker's attempt beneath it |
| `pipeline.maintain` | A `maintain` run, with its Store calls and model attempts beneath it |

Context goes on without a model step that failed, so `pipeline.context` can be `ok` while `pipeline.embed_query` or `pipeline.rerank` has the error its attempt has, such as `embedder.status` or `timeout`, or `embedder.unexpected_response`.

A trace of one `context` call:

```text
context
└─ pipeline.context
   ├─ store.transaction          the Tenant check
   ├─ pipeline.embed_query
   │  └─ embeddings <model>
   ├─ store.transaction
   │  └─ store.search
   └─ pipeline.rerank
      └─ rerank <model>
```

A `search` that embeds its query has the same `pipeline.embed_query` directly under its own span, after the `store.transaction` that checks the Tenant.

A `maintain` run has one span for each transaction and each attempt it makes, so a large Scope makes many.

#### Model attempt spans

Each attempt on a chat model, the embedder or the reranker is a span too, a child of the Operation's span or of the step it is part of. A call that is retried has one for each attempt, so a tracing backend counts each as a call. It is exported as `chat`, `embeddings` or `rerank` followed by the model's name, such as `chat gpt-5`, of kind client.

| Attribute | Holds |
|---|---|
| `gen_ai.operation.name` | `chat`, `embeddings` or `rerank` |
| `gen_ai.provider.name` | The adapter's API format: `openai`, `anthropic`, `cohere`, `voyage`, `jina` (for `vllm` too) or `tei`. `_OTHER` for a callback or a client of your own |
| `gen_ai.request.model` | The model's configured name. A chat callback or client of your own is named for its role, `main` or `small`. An embedder or a reranker reports its own `model_name`, `embedder` or `reranker` unless it says otherwise |
| `gnomon.model.attempt` | The attempt's number, from 1. The repair of a reply that did not fit its schema counts from 1 again |
| `gnomon.outcome` | `ok`, `timeout`, the error's code, such as `model.status` or `reranker.network`, or `cancelled` for an attempt dropped before it answered and before its time ran out |
| `gnomon.duration` | Seconds. In the server it holds the wait for a slot under `server.max_model_calls` too |
| `error.type` | The outcome of a failed attempt, which also has the status `Error` |

One attempt can send more than one request, when the embedder or the reranker splits a long list into batches. The span holds no prompt, reply, query or document, and not yet the tokens or cost of the reply, which `stage usage` and the stage records hold.

### Erasure events

Each of the four Erasures emits one event, `an Erasure committed`, so that you can show it ran. The database keeps no receipt of one. The event has the target `gnomon::erasure`, and over OTLP it is exported with the Operation's span.

- `operation` is `erase_episode`, `erase_node`, `erase_edge` or `erase_scope`, and `tenant` the Tenant ID.
- `erased_episodes`, `erased_nodes`, `erased_edges`, `recomputed_nodes` and `recomputed_edges` count what the call's result names, so they leave out what the caller cannot read. `erase_episode` has 1 in `erased_episodes`. The other three recompute nothing.
- `outcome` is always `ok`, because only an Erasure that committed has an event.
- `duration` is in seconds, from the start of the Erasure's call until COMMIT was answered. In a Store transaction that you hold, it counts what the transaction did after the Erasure too.
- It names no actor. Your application logs who ran the Erasure.

The event is emitted after COMMIT is answered. A Rust caller that holds a Store transaction gets one for each Erasure in it when `commit` succeeds. An Erasure that fails, is rolled back or is dropped emits none. Nor does one whose COMMIT got no answer, because the connection was lost (`unavailable`) or the call was dropped while it waited, though that Erasure may have committed. Raw SQL that calls an Erasure emits nothing.

An Operation call that failed has its error code on its span. A Store call or a Store transaction in your own Rust code has no Operation span, only its [Store span](#spans-beneath-an-operation). A transaction in which the Erasure failed says `rolled_back` there, so log the error the call returns.

### Metrics and Prometheus

gnomon sends no metrics yet, and it has no scrape route: there is no `/metrics` for Prometheus to read. Prometheus can take metrics over OTLP, the protocol gnomon exports over, so your application can send it the timings [below](#in-your-own-process) in one of these two ways.

- **Its OTLP receiver.** Start Prometheus with `--web.enable-otlp-receiver`. It then takes OTLP/HTTP metrics at `/api/v1/otlp/v1/metrics`. The receiver is off by default because it accepts writes without authentication unless you add it, so keep it off public networks. It takes metrics only, so do not point `server.otlp.endpoint` at it: the server sends traces, and they would fail to export.
- **An OpenTelemetry Collector.** The Collector receives OTLP and sends each signal on. Point `server.otlp.endpoint` at it, and let it send metrics to Prometheus's receiver:

```yaml
receivers:
  otlp:
    protocols:
      http:
        endpoint: 0.0.0.0:4318
exporters:
  otlphttp/traces:
    endpoint: https://traces.example.com:4318 # your trace backend
  otlphttp/prometheus:
    endpoint: http://prometheus:9090/api/v1/otlp
service:
  pipelines:
    traces:
      receivers: [otlp]
      exporters: [otlphttp/traces]
    metrics:
      receivers: [otlp]
      exporters: [otlphttp/prometheus]
```

### In your own process

The Python and Node packages set up no tracing subscriber, so gnomon's events and spans go nowhere in them, the [Erasure events](#erasure-events) among them. Take what you need from each call's result, and time calls yourself. Log the result of each Erasure with who ran it.

- **Errors.** An exception carries its `code`, which is safe to count. Its full text is on `private_detail` ([Errors](#errors)). Log that on purpose, knowing that it can name a host, a table or a value and that your log is outside Erasure.
- **Usage.** `maintain` returns `usage`, by model, and lists the codes of what failed in `failures` and `failed_permanently`. `add_episode` returns each stage's `status` with no Usage or error code, and `context` returns no Usage.
- **Stage records.** They hold the Usage of each stage and the code of its latest failure. Python and Node have no call that reads them. Query `gnomon.read_stage_records(tenant, episode)` and `gnomon.read_stage_usage(tenant, episode)` in SQL, as the caller's role with its claims.
- **The queue.** `run_queue` returns how many stages succeeded, were retried and failed, and `count_due` how much work a worker could take now.

```python
import logging
import time

import gnomon

log = logging.getLogger("memory")


async def repair(caller: gnomon.Caller, scope: str):
    start = time.monotonic()
    outcome = "interrupted"  # what stays if the task is cancelled
    try:
        report = await caller.maintain(scope)
        outcome = "ok"
    except gnomon.GnomonError as error:
        outcome = error.code
        log.warning("maintain failed: %s: %s", error.code, error.private_detail)
        raise
    finally:
        log.info("maintain outcome=%s seconds=%.3f", outcome, time.monotonic() - start)
    for used in report["usage"]:
        log.info(
            "usage model=%s calls=%d input_tokens=%d output_tokens=%d cost_usd=%s",
            used["model"],
            used["calls"],
            used["input_tokens"],
            used["output_tokens"],
            used["cost_usd"],
        )
    return report
```

A Rust application installs its own subscriber, which receives gnomon's events and the span of each Operation call, with the target `gnomon::operation`, the fields [above](#logs-and-traces-from-the-server) and `surface` as `rust`. It receives the span of each model attempt too, with the target `gnomon::model_call`, the name `chat`, `embeddings` or `rerank`, and the fields above, and the [spans beneath an Operation](#spans-beneath-an-operation), with the targets `gnomon::store` and `gnomon::pipeline`. Its own calls of the Store and the Pipeline have those spans with no Operation span above them. `Caller::stage_records` reads the stage records with their Usage. The server's rule for libraries is not applied for you, so your filter decides what their events reach: `gnomon::telemetry::is_gnomons` tells gnomon's own apart.

### Erasure and retention

An Erasure removes rows from the database, the stage records and Usage counts of an erased Episode among them. So a total you take from those tables drops when you erase. Keep your own totals if you must report what was spent.

It does not reach Telemetry: a log or trace that already left gnomon keeps its Tenant ID and generated IDs, though afterwards they point at no row. It does not reach your application's own logs and traces either, nor WAL, backups and replicas (ADR-0024). gnomon has no call that purges any of these.

So keep logs and traces for the shortest time that still lets you find a fault, such as 30 days, and set that in your log and trace stores. gnomon records nothing about who ran an Erasure, so log that in your application.

### What stage rows cost

An Episode gets one stage record for each stage it reaches: `graph` and `sentences` when it is evidence, and with an embedder configured `passage_embeddings` and, when it is evidence, `embeddings`. Each stage also has one usage row for each model it called, and the `graph` stage can call more than one.

Nothing prunes these rows. They live as long as their Episode, and only an Erasure removes them.

Count about 200 bytes for a stage record with its index, and 350 bytes for a usage row with its two indexes. An Episode with four stages and one model each then holds about 2.2 kB of them, or 2.2 GB for a million Episodes. These figures are worked out from the column widths with a Scope name of about 40 characters. They are not measured, and leave out the dead rows that autovacuum has yet to reclaim.
