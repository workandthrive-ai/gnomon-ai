---
status: accepted
---

# A model endpoint is reached over https unless the configuration allows plain http

A base URL could use `http://` to any host. The API key and the Episode text then crossed the network unencrypted, and ADR-0024 makes someone reading network traffic gnomon's concern (#148).

The base URL of a chat role, the embedder and the reranker uses `https`. `http` is accepted for a loopback host, and where that endpoint's configuration sets `allow_plain_http = true`. Any other `http` URL is refused when the configuration is loaded, and when a client is built from a configuration made in code.

We chose this because it matches the other connections. The Store verifies TLS unless the deployment turns it off (ADR-0021), and a JWKS URL is `https` or a loopback `http`. The setting is for a model server on a private network, such as `http://ollama:11434`, which is not a loopback host.

## Considered options

- Accepting `http` to any host and recording the choice. A mistyped scheme would send the key and every Episode in clear text with no sign of it.
- Refusing `http` except on a loopback host. A model server in another container or on a private network would then need a TLS proxy of its own.
- Covering the OTLP endpoint too. Telemetry carries no Episode text and no key (ADR-0051), and a collector is usually reached over plain `http` on a private network.

## Consequences

- A deployment whose base URL is `http` to a host that is not loopback stops starting until it sets `allow_plain_http`.
- A consumer's own model client, embedder or reranker, including a callback, makes its own connections and is not covered.
- An `http` request to a loopback host takes no proxy from the environment (#148). `HTTP_PROXY` and `ALL_PROXY` would otherwise send it, with the key and the text, to the proxy in clear text. Every other model request follows the environment as before, so an allowed `http` URL to another host goes through such a proxy unless `NO_PROXY` names the host.
