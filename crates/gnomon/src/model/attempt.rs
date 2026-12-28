//! The span of one attempt at a chat model, an embedder or a reranker
//! (#497, ADR-0051). gnomon opens one each time it calls a [`ModelClient`],
//! an [`Embedder`] or a [`Reranker`], a child of the span it is called in.
//! Its target is `gnomon::model_call` and its name is `chat`, `embeddings` or
//! `rerank`, with these fields, under the names of OpenTelemetry's GenAI
//! conventions where they have one (`docs/research/otel-genai.md`):
//!
//! - `gen_ai.operation.name`, the span's name;
//! - `gen_ai.provider.name`, the API format of the adapter, `openai`,
//!   `anthropic`, `cohere`, `voyage`, `jina` or `tei`, or `_OTHER` for a
//!   function of a binding or a client of the application's own;
//! - `gen_ai.request.model`, the model's configured name, or else the role's;
//! - `gnomon.model.attempt`, counting from 1. A repair counts from 1 again;
//! - `gnomon.outcome`, `ok`, `timeout` or the error's code, or `cancelled`
//!   for an attempt dropped before it answered and before its time ran out;
//! - `gnomon.duration`, in seconds;
//! - `error.type`, the outcome of a failed attempt, unset for `ok` and
//!   `cancelled`.
//!
//! `otel.name`, `otel.kind` and `otel.status_code` tell an exporter to name
//! the span `{operation} {model}`, as a client span that failed or did not.
//!
//! [`ModelClient`]: super::ModelClient
//! [`Embedder`]: crate::embed::Embedder
//! [`Reranker`]: crate::rerank::Reranker

use tokio::time::Instant;
use tracing::{Instrument, Span, field};

use super::{ModelError, deadline};
use crate::api::span;
use crate::embed::{EmbedError, Embedder};
use crate::model::http::{HttpError, spend_cap};
use crate::pipeline::model_stage_error;
use crate::rerank::{RerankError, Reranker};

/// What a model is asked to do.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Task {
    Chat,
    Embeddings,
    Rerank,
}

/// The model an attempt calls, as its span names it.
#[derive(Debug, Clone)]
pub(crate) struct Model {
    pub name: String,
    pub provider: &'static str,
}

impl Model {
    pub(crate) fn of_embedder(embedder: &dyn Embedder) -> Model {
        Model {
            name: embedder.model_name(),
            provider: embedder.provider_name(),
        }
    }

    pub(crate) fn of_reranker(reranker: &dyn Reranker) -> Model {
        Model {
            name: reranker.model_name(),
            provider: reranker.provider_name(),
        }
    }
}

/// The provider of a client that gnomon did not build.
pub(crate) const OTHER_PROVIDER: &str = "_OTHER";

/// Why an attempt failed, as its span says.
pub(crate) trait Failed {
    fn timed_out(&self) -> bool;
    fn code(&self) -> String;

    /// The outcome of what failed so.
    fn outcome(&self) -> String {
        if self.timed_out() {
            "timeout".to_owned()
        } else {
            self.code()
        }
    }
}

impl Failed for ModelError {
    fn timed_out(&self) -> bool {
        matches!(self, ModelError::Timeout { .. })
    }

    /// The code a stage records for the same error.
    fn code(&self) -> String {
        model_stage_error(self).code
    }
}

impl Failed for EmbedError {
    fn timed_out(&self) -> bool {
        matches!(self, EmbedError::Timeout { .. })
    }

    fn code(&self) -> String {
        http_code("embedder", self)
    }
}

impl Failed for RerankError {
    fn timed_out(&self) -> bool {
        matches!(self, RerankError::Http(HttpError::Timeout { .. }))
    }

    fn code(&self) -> String {
        match self {
            RerankError::Http(error) => http_code("reranker", error),
            RerankError::QueryTooLong => "reranker.query_too_long".to_owned(),
        }
    }
}

/// The code of `error` from the `role`'s endpoint, as a stage records an
/// embedder's.
fn http_code(role: &str, error: &HttpError) -> String {
    match error {
        HttpError::Network { .. } | HttpError::Timeout { .. } => format!("{role}.network"),
        HttpError::Status { status, code, .. } => match spend_cap(*status, code.as_deref()) {
            Some(cap) => format!("{role}.{cap}"),
            None => format!("{role}.status"),
        },
        HttpError::UnexpectedResponse(_) => format!("{role}.unexpected_response"),
    }
}

/// The span of an attempt, with no value yet for what its end sets. A span's
/// name is fixed where it is written, so this is a macro, not a function.
macro_rules! attempt_span {
    ($operation:literal, $model:expr, $number:expr) => {
        tracing::info_span!(
            target: "gnomon::model_call",
            $operation,
            otel.name = format!("{} {}", $operation, $model.name),
            otel.kind = "client",
            otel.status_code = field::Empty,
            gen_ai.operation.name = $operation,
            gen_ai.provider.name = $model.provider,
            gen_ai.request.model = $model.name.as_str(),
            gnomon.model.attempt = $number,
            gnomon.outcome = field::Empty,
            gnomon.duration = field::Empty,
            error.type = field::Empty,
        )
    };
}

/// Runs `call`, attempt `number` at `model`, in a span of its own.
pub(crate) async fn attempt<T, E: Failed>(
    task: Task,
    model: &Model,
    number: u32,
    call: impl Future<Output = Result<T, E>>,
) -> Result<T, E> {
    let span = match task {
        Task::Chat => attempt_span!("chat", model, number),
        Task::Embeddings => attempt_span!("embeddings", model, number),
        Task::Rerank => attempt_span!("rerank", model, number),
    };
    let mut open = Open::new(span.clone());
    let result = call.instrument(span).await;
    match &result {
        Ok(_) => open.end("ok"),
        Err(error) => open.end(&error.outcome()),
    }
    result
}

/// An attempt whose span is open. Dropping it before [`end`](Self::end) ends
/// it as an attempt that never answered.
struct Open {
    span: Span,
    started: Instant,
    /// When the stage or the request the attempt is part of runs out of time.
    ends: Option<Instant>,
    ended: bool,
}

impl Open {
    fn new(span: Span) -> Open {
        let started = Instant::now();
        let stage = deadline::time_left().and_then(|left| started.checked_add(left));
        let request = span::cut_off().map(Instant::from_std);
        Open {
            span,
            started,
            ends: stage.into_iter().chain(request).min(),
            ended: false,
        }
    }

    fn end(&mut self, outcome: &str) {
        self.ended = true;
        self.span.record("gnomon.outcome", outcome);
        self.span
            .record("gnomon.duration", self.started.elapsed().as_secs_f64());
        if !matches!(outcome, "ok" | "cancelled") {
            self.span.record("error.type", outcome);
            self.span.record("otel.status_code", "ERROR");
        }
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        if self.ended {
            return;
        }
        let outcome = if std::thread::panicking() {
            // As the Operation's span has it (ADR-0030).
            crate::api::ErrorCode::Database.as_str()
        } else if self.ends.is_some_and(|ends| Instant::now() >= ends) {
            "timeout"
        } else {
            "cancelled"
        };
        self.end(outcome);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(status: u16, code: Option<&str>) -> HttpError {
        HttpError::Status {
            status,
            code: code.map(str::to_owned),
            retry_after: None,
        }
    }

    #[test]
    fn a_failed_attempt_has_its_roles_code() {
        let network = HttpError::Network {
            reason: String::new(),
        };
        let unreadable = HttpError::UnexpectedResponse("no");
        for (error, code) in [
            (network, "network"),
            (status(503, None), "status"),
            (
                status(429, Some("insufficient_quota")),
                "insufficient_quota",
            ),
            (unreadable, "unexpected_response"),
        ] {
            assert_eq!(Failed::code(&error), format!("embedder.{code}"));
            assert!(!Failed::timed_out(&error), "{error}");
            let error = RerankError::Http(error);
            assert_eq!(error.code(), format!("reranker.{code}"));
            assert!(!error.timed_out(), "{error}");
        }
        let too_long = RerankError::QueryTooLong;
        assert_eq!(too_long.code(), "reranker.query_too_long");
        assert!(!too_long.timed_out());
    }

    #[test]
    fn a_timeout_of_any_role_is_one() {
        let timeout = HttpError::Timeout {
            reason: String::new(),
        };
        assert!(Failed::timed_out(&timeout));
        assert!(RerankError::Http(timeout).timed_out());
    }
}
