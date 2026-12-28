# Research: OpenTelemetry's GenAI conventions and gnomon's model-call telemetry

Checked on 2026-12-26 against:

- [semantic-conventions-genai](https://github.com/open-telemetry/semantic-conventions-genai) at commit `56cac97` (2026-12-24). Its only release is [v0.1.0](https://github.com/open-telemetry/semantic-conventions-genai/releases/tag/v0.1.0) (2026-11-21).
- [semantic-conventions](https://github.com/open-telemetry/semantic-conventions) v1.46.0, the core conventions that the GenAI ones depend on.
- `tracing-opentelemetry` 0.34.0, the version in `Cargo.lock`.

The note uses the glossary's vocabulary where it applies. It proposes names for the span and metric tickets (#497, #505). It does not change ADR-0051.

## The question

How stable are OpenTelemetry's conventions for model-call spans and metrics, and which of their names fit gnomon's model calls?

Constraints already fixed:

- Telemetry carries only fields on an allowlist, and a test fails on any other field or metric attribute (ADR-0051).
- A metric label is one of Operation, Surface, outcome, error code, stage, model name and Tenant ID (ADR-0051).
- Model-call telemetry uses GenAI names where they fit and a `gnomon` namespace elsewhere (#490).
- Each chat, embedder and reranker attempt is a span, a child of the calling span (#497).

Evidence rules for this note. Every claim about a convention cites the OpenTelemetry repositories. Claims about gnomon come from the code on this branch. Claims about `tracing-opentelemetry` come from the published crate's source. Anything I could not confirm is collected at the end.

## Short answer

- The GenAI conventions moved out of the core repository into their own. The old [core pages](https://github.com/open-telemetry/semantic-conventions/blob/v1.46.0/docs/gen-ai/README.md) say they are no longer maintained.
- Nothing GenAI-specific is stable. The [registry manifest](https://github.com/open-telemetry/semantic-conventions-genai/blob/56cac97c800e7b669d0328098cf036583083690d/model/manifest.yaml) says `stability: development`, and every model-call span, metric and `gen_ai.*` attribute carries the same level. The core attributes they borrow, `error.type` and `server.address`, are stable.
- The names still change. v0.1.0 replaced the `gen_ai.client.token.usage` histogram and moved inference and embeddings off `gen_ai.client.operation.duration` ([changelog](https://github.com/open-telemetry/semantic-conventions-genai/blob/56cac97c800e7b669d0328098cf036583083690d/CHANGELOG.md)). More breaking changes wait in [changelog.d](https://github.com/open-telemetry/semantic-conventions-genai/tree/56cac97c800e7b669d0328098cf036583083690d/changelog.d) for the next release.
- Chat and embedding calls fit the conventions. Reranking has no span type, operation name or metric. Cost, stage and prompt hash have no attribute.
- Two things need a decision before the names go into code. ADR-0051's list needs new names, and the GenAI metrics require two labels that the ADR does not allow. See "What ADR-0051 would have to add".

## 1. Status

### Spans

| Span | Status | Span name | Kind |
| --- | --- | --- | --- |
| [Inference](https://github.com/open-telemetry/semantic-conventions-genai/blob/56cac97c800e7b669d0328098cf036583083690d/docs/gen-ai/client-inference.md) (`gen_ai.client.inference`) | Development | `{gen_ai.operation.name} {gen_ai.request.model}` | client |
| [Embeddings](https://github.com/open-telemetry/semantic-conventions-genai/blob/56cac97c800e7b669d0328098cf036583083690d/docs/gen-ai/client-embeddings.md) (`gen_ai.client.embeddings`) | Development | the same | client |
| Reranking | none defined | | |

Both templates fall back to `{gen_ai.operation.name}` alone ([spans model](https://github.com/open-telemetry/semantic-conventions-genai/blob/56cac97c800e7b669d0328098cf036583083690d/model/gen-ai/spans.yaml)).

Both spans "SHOULD cover the logical operation as observed by the caller, including automatic retries". gnomon's tickets ask for a span per attempt instead. Section 3 deals with that.

A failed span sets its status to Error and sets `error.type` ([recording errors](https://github.com/open-telemetry/semantic-conventions/blob/v1.46.0/docs/general/recording-errors.md), itself Development).

### Metrics

| Metric | Instrument and unit | Status |
| --- | --- | --- |
| `gen_ai.client.inference.duration` | histogram, `s` | Development |
| `gen_ai.client.embeddings.duration` | histogram, `s` | Development |
| `gen_ai.client.inference.operation.input_tokens`, `.output_tokens` | histogram, `{token}`, once per operation | Development |
| `gen_ai.client.embeddings.operation.input_tokens` | histogram, `{token}` | Development |
| `gen_ai.client.inference.usage.input_tokens`, `.output_tokens` | counter, `{token}`, requires `gen_ai.token.modality` except on the reasoning count | Development |

Sources: [metrics model](https://github.com/open-telemetry/semantic-conventions-genai/blob/56cac97c800e7b669d0328098cf036583083690d/model/gen-ai/metrics.yaml) and [token metrics model](https://github.com/open-telemetry/semantic-conventions-genai/blob/56cac97c800e7b669d0328098cf036583083690d/model/gen-ai/token-metrics.yaml).

The chat and embedding metrics require `gen_ai.operation.name` and `gen_ai.provider.name`. They ask for `gen_ai.request.model` when it is available and `error.type` on a failure. They recommend `gen_ai.response.model`, `server.address` and `server.port`, which gnomon would leave out (section 4).

## 2. Field mapping

The names apply to model-call spans and metrics. gnomon's existing events keep their field names, and so does the Operation span (#495).

| gnomon field | On a model-call span | On a metric |
| --- | --- | --- |
| model name (as configured) | `gen_ai.request.model` | label `gen_ai.request.model` |
| stage | `gnomon.stage` (`graph`, `sentences`, `embeddings`), unset outside a stage | label `gnomon.stage`, if a ticket wants it |
| input tokens | `gen_ai.usage.input_tokens` | `gen_ai.client.inference.operation.input_tokens` and `gen_ai.client.embeddings.operation.input_tokens` |
| output tokens | `gen_ai.usage.output_tokens` (chat only) | `gen_ai.client.inference.operation.output_tokens` |
| cost | `gnomon.usage.cost_usd`, US dollars | `gnomon.usage.cost_usd`, if a ticket wants it |
| latency | the span's start and end times, and `gnomon.duration` if the test must see a field | `gen_ai.client.inference.duration`, `gen_ai.client.embeddings.duration`, `gnomon.rerank.duration`, all in seconds |
| outcome | `gnomon.outcome` (`ok`, `timeout`, the error code, or `cancelled` for a call dropped before it answered), and `error.type` on a failure | label `error.type`, left out on success |
| retries | `gnomon.model.attempt`, counting from 1 | none today. `gnomon.model.attempts` if a ticket wants a counter |
| prompt hash | `gnomon.prompt.hash` | none. A label would add a series for each prompt version, and the ADR does not list it |

Why some names are gnomon's:

- **Cost.** The GenAI registry has no cost attribute.
- **Retries.** The GenAI registry has no attempt number. The core conventions have [`http.request.resend_count`](https://github.com/open-telemetry/semantic-conventions/blob/v1.46.0/model/http/registry.yaml), which is stable, but it counts HTTP resends and is unset on the first send. One gnomon attempt can send several HTTP requests (section 3).
- **Prompt hash.** `gen_ai.prompt.version` is the version of the prompt template that one call used. #500 stores one hash for a whole stage, and a stage can make several different calls. A shared name would say something false on each span.
- **Outcome.** The conventions have no success value. `error.type` marks a failure and its absence marks success. #497 asks for `ok` and `timeout` as well, so the span carries both.

`error.type` takes gnomon's error code, such as `model.status` or `embedder.network`, and never the vendor's code, which is text the vendor wrote. The reranker has no stage codes today. #497 should name them in the same pattern, such as `reranker.status`.

## 3. Proposed span names and attributes for #497

| Call | Exported span name | `gen_ai.operation.name` |
| --- | --- | --- |
| chat model | `chat {model}` | `chat` |
| embedder | `embeddings {model}` | `embeddings` |
| reranker | `rerank {model}` | `rerank` |

`rerank` is a custom value. The conventions allow one where no well-known value applies ([inference span page](https://github.com/open-telemetry/semantic-conventions-genai/blob/56cac97c800e7b669d0328098cf036583083690d/docs/gen-ai/registry/spans/gen_ai.client.inference.md)). The reranker's metric is in the `gnomon` namespace, because no GenAI metric covers it.

A `tracing` span's name is fixed at compile time. Use `chat`, `embeddings` and `rerank` as the `tracing` names, and set the exported name with the `otel.name` field, the kind with `otel.kind` and a failure with `otel.status_code`. `tracing-opentelemetry` reads all three. A host process that reads `tracing` without OpenTelemetry, as with the bindings, sees the fixed names and the fields.

Each attempt span carries `gen_ai.operation.name`, `gen_ai.provider.name`, `gen_ai.request.model`, `gnomon.model.attempt` and `gnomon.outcome`. It adds `error.type` on a failure, the token counts and cost when the reply reports them, and `gnomon.stage` inside a stage.

### One span per attempt is a departure

The conventions describe one span for a call with its retries. #497 asks for one span for each attempt, as a child of the calling span. The recommendation is to keep #497's shape and put the GenAI names on the attempt spans. In gnomon the retry loop sits above `ModelClient`, `Embedder` and `Reranker`, so each attempt is one call of a client. The cost is that a backend counting inference spans counts attempts, not calls.

The conforming alternative is a GenAI span for the logical call with a `gnomon.model.attempt` span under it for each attempt. It counts correctly, adds a span that no ticket asks for, and changes what "child of the calling span" means in #497.

Metrics should follow the conventions: record the duration and token histograms once for each logical call, with its retries. A retried error that ends in success is not an error on the metric ([recording errors](https://github.com/open-telemetry/semantic-conventions/blob/v1.46.0/docs/general/recording-errors.md)).

The repair of a reply that did not fit its schema is a second logical call. Number its attempts from 1 again.

### `gen_ai.provider.name`

It names the API format more than the company behind it. The registry says to set it from "the instrumentation's best knowledge", which "may differ from the actual upstream provider". Set it from the adapter: `openai` (also for OpenRouter and local servers that use this format), `anthropic` or `cohere`, and the custom values `voyage`, `jina` and `tei` for the other reranker adapters.

## 4. Attributes the allowlist excludes

### Prompt and completion content

Every attribute below carries content, or a pointer to it. **All are excluded by the allowlist (ADR-0051)**, on spans, events and metrics, with no option to turn any on. The conventions themselves say not to record them by default but to offer an opt-in ([capturing content](https://github.com/open-telemetry/semantic-conventions-genai/blob/56cac97c800e7b669d0328098cf036583083690d/docs/README.md#capturing-instructions-inputs-and-outputs)). gnomon offers none.

| Attribute | Holds | Allowlist |
| --- | --- | --- |
| `gen_ai.system_instructions`, `gen_ai.system_instructions_ref` | the prompt | Excluded |
| `gen_ai.input.messages`, `gen_ai.input.messages_ref` | the input, with Episode text | Excluded |
| `gen_ai.output.messages`, `gen_ai.output.messages_ref` | the reply | Excluded |
| `gen_ai.prompt.variables`, `gen_ai.prompt.variables_ref` | values put into the prompt | Excluded |
| `gen_ai.request.stop_sequences` | strings from the request | Excluded |
| `gen_ai.tool.definitions`, `gen_ai.tool.definitions_ref`, `gen_ai.tool.description` | text sent to the model | Excluded |
| `gen_ai.tool.call.arguments`, `gen_ai.tool.call.arguments_ref` | the reply's tool arguments | Excluded |
| `gen_ai.tool.call.result`, `gen_ai.tool.call.result_ref` | a tool's result | Excluded |
| `gen_ai.retrieval.query.text`, `gen_ai.retrieval.query.text_ref` | the query | Excluded |
| `gen_ai.retrieval.documents`, `gen_ai.retrieval.documents_ref` | the retrieved documents | Excluded |
| `gen_ai.memory.query.text`, `gen_ai.memory.query.text_ref` | the query | Excluded |
| `gen_ai.memory.records`, `gen_ai.memory.records_ref` | stored memory | Excluded |
| `gen_ai.evaluation.explanation` | text about a reply | Excluded |
| `gen_ai.agent.description`, `gen_ai.main_agent.description`, `gen_ai.skill.description` | instructions or descriptions written for a model | Excluded |
| `exception.message`, `exception.stacktrace` | error text, which can repeat the request or the reply | Excluded |

Two events carry these: `gen_ai.client.inference.operation.details` (the content) and `gen_ai.client.inference.exception` (the error text), with its embeddings counterpart. gnomon emits neither.

### Other attributes gnomon leaves out

These are not content. The allowlist does not have them either.

- `server.address`, `server.port`: the consumer's configured endpoint.
- `gen_ai.conversation.id`, `gen_ai.agent.name`, `gen_ai.data_source.id`: names a consumer chose.
- `gen_ai.response.model`, `gen_ai.response.id`, `openai.response.system_fingerprint`: strings the vendor wrote. ADR-0051 allows the configured model name.
- `gen_ai.response.finish_reasons` and the request parameters such as `gen_ai.request.temperature`: nothing in the tickets needs them.

## 5. What it means for gnomon

### What ADR-0051 would have to add

The test compares field names, so every new name is a change to the ADR's list and to `FIELDS` and `METRIC_LABELS` in `crates/gnomon/tests/support/telemetry.rs`.

New names for values the ADR already allows:

- Spans: `gen_ai.request.model`, `gen_ai.usage.input_tokens`, `gen_ai.usage.output_tokens`, `gnomon.stage`, `gnomon.usage.cost_usd`, `gnomon.duration`, `gnomon.outcome`, `error.type`.
- Metric labels: `gen_ai.request.model`, `error.type`, and `gnomon.stage` if used.

New kinds of value, which gnomon sets itself and which hold no consumer's name or text:

- Spans and labels: `gen_ai.operation.name` and `gen_ai.provider.name`. The first is not gnomon's Operation.
- Spans: `gnomon.model.attempt`, and later `gnomon.prompt.hash` (#500 already plans it).
- Spans: `otel.name`, `otel.kind`, `otel.status_code`, which steer the exporter.

The label rule is the one to decide. Without `gen_ai.operation.name` and `gen_ai.provider.name` as labels, the metrics do not meet the conventions' required attributes. The recommendation is to add both: each has a handful of values.

### Gaps in the code that #497 and #505 will meet

- **Timeout.** `ModelError` and `HttpError` have no timeout variant. A timeout is a `Network` error with the cause in its text, so the outcome `timeout` needs the cause kept apart.
- **Model name.** `ModelClient` and `Reranker` report no model name. `Models` knows it only for clients built from configuration, and otherwise uses the role's name. `Embedder::model_name` defaults to `embedder`.
- **Where attempts happen.** Chat calls retry in `Retries::complete`, and the embeddings stage has its own loop. The query embedding and the reranker call in `context`, and the name embedding in Resolution, are sent once.
- **One attempt, several requests.** The built-in embedder splits a long list into batches, and a limited reranker does the same, inside one call. An attempt span covers the whole call.
- **Failed attempts report no tokens** (#531).
- **Anthropic's input tokens** already include cached tokens, as `gen_ai.usage.input_tokens` asks.

### What the exporter adds

With the settings gnomon uses, `tracing-opentelemetry` 0.34.0 adds `code.file.path`, `code.module.name`, `code.line.number`, `thread.id`, `thread.name`, `target`, `busy_ns` and `idle_ns` to exported spans. The allowlist test reads `tracing` callsites, so it does not see them, and ADR-0051 does not list them. They hold no consumer text. Either the exporter turns them off or the ADR names them.

## Not confirmed

- When any GenAI convention will be marked stable. I found no date.
- Which version of the names a given backend reads. A backend built on the older ones expects `gen_ai.client.token.usage` and may not chart the new metrics.
- What `gen_ai.provider.name` should be for a `ModelClient`, `Embedder` or `Reranker` that a consumer wrote. The attribute is required, gnomon does not know the provider, and the registry names no value for unknown. `_OTHER` is a fallback it defines for `error.type`, not for this.
- The exporter's added attributes come from reading the crate's source. I did not run an export and inspect the spans.
