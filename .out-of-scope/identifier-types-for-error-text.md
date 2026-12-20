# Identifier types for the text fields of model errors

gnomon will not add a type to stop a consumer's own `ModelClient`, `Embedder` or `Reranker` from putting free text in the errors it returns. The public error types say in their doc comments that a client must not put request or response text in them.

The fields are a refusal's `category`, a status's `code`, a network error's `reason` and an invalid reply's `violation`, on `ModelError` and `HttpError`.

## Why this is out of scope

The built-in adapters keep a category or a code only when it is an identifier, the Python and Node callbacks set neither, and gnomon's Telemetry and stage records do not keep this text. It reaches only a Rust application that wrote its own client, and only in an error that the application itself prints. That application already holds the Episode text, and no one outside it can cause this.

A type would break the public API and still leave `reason` and `violation` open, because both hold sentences.

## When to reconsider

- gnomon itself starts to log, store or send the message of an error from a consumer's own client.
- A real client is found to put Episode text or a key in one of these fields.

## Prior requests

- #613: "A consumer's own model client can put any text in a refusal's category". Done as doc comments only.
- #614: "A consumer's own model client, embedder or reranker can put any text in an error's code"
