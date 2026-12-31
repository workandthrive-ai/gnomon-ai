//! The spans beneath an Operation's span (#496, ADR-0051), which show where a
//! slow call spent its time. Each has two fields:
//!
//! - `outcome`, `ok` or the error's code, or `cancelled` for one dropped
//!   before it answered, `unavailable` when what dropped it was the server's
//!   request deadline, or the deadline or the lease of a `maintain` run;
//! - `duration`, in seconds.
//!
//! A span opened inside another is its child. Outside an Operation, as in the
//! server's queue worker or a Rust application's own calls, the outermost has
//! the caller's span as its parent, or none.
//!
//! The Store calls by which the queue looks for work have no span
//! ([`untraced`]), since a worker repeats them each second with nothing due.
//!
//! With the target `gnomon::store`:
//!
//! - `store.<method>`, a single call on a [`Caller`](crate::Caller), such as
//!   `store.search` or `store.write_node`: the wait for a connection, the
//!   statements and COMMIT. There is one for each transaction, so a call run
//!   again after a conflict has one for each run.
//! - `store.due_pairs`, [`Store::due_pairs`](crate::Store::due_pairs), with
//!   one span for the call, a second connection included.
//! - `store.transaction`, a [`Transaction`](crate::Transaction) its holder
//!   started, from the wait for a connection until it ends. Its outcome is
//!   `ok` when it committed, or rolled back with every call in it answered.
//!   It is `rolled_back` when a call in it failed, or when it was dropped
//!   with no statement unanswered.
//! - `store.search` again, a child of `store.transaction`, for a Search in
//!   one.
//!
//! With the target `gnomon::pipeline`:
//!
//! - `pipeline.context`, a request for Context;
//! - `pipeline.embed_query` and `pipeline.rerank`, its two model steps, each
//!   the parent of the span of its attempt. A step that failed leaves Context
//!   to go on without it, and has the outcome its attempt has, or
//!   `embedder.unexpected_response` for a reply that is not one vector the
//!   Store can search by. A `search` that embeds its query has
//!   `pipeline.embed_query` too;
//! - `pipeline.maintain`, a `maintain` run.

use std::borrow::Cow;
use std::future::Future;
use std::time::Instant;

use tracing::Span;

use crate::api::span;

/// A span with no value yet for what its end sets, or none in what
/// [`untraced`] runs. Its name and target are fixed where it is written, so
/// this is a macro, not a function.
macro_rules! child_span {
    (target: $target:literal, $name:expr) => {
        $crate::child_span::child_span!(@ $target, $name)
    };
    (target: $target:literal, parent: $parent:expr, $name:expr) => {
        $crate::child_span::child_span!(@ $target, $name, parent: $parent)
    };
    (@ $target:literal, $name:expr $(, parent: $parent:expr)?) => {
        if $crate::child_span::is_untraced() {
            ::tracing::Span::none()
        } else {
            ::tracing::info_span!(
                target: $target,
                $(parent: $parent,)?
                $name,
                outcome = ::tracing::field::Empty,
                duration = ::tracing::field::Empty,
            )
        }
    };
}
pub(crate) use child_span;

tokio::task_local! {
    /// Set in what [`untraced`] runs. A task-local starts no task (ADR-0016).
    static UNTRACED: ();
}

/// Whether [`untraced`] runs the caller.
pub(crate) fn is_untraced() -> bool {
    UNTRACED.try_with(|()| ()).is_ok()
}

/// A span that is open. Dropping it before [`end`](Self::end) ends it with
/// the outcome of one that never answered.
pub(crate) struct Open {
    span: Span,
    started: Instant,
    /// When whoever runs the Operation will drop it.
    cut_off: Option<Instant>,
    ended: bool,
}

impl Open {
    pub(crate) fn new(span: Span) -> Open {
        Open {
            span,
            started: Instant::now(),
            cut_off: span::cut_off(),
            ended: false,
        }
    }

    pub(crate) fn span(&self) -> &Span {
        &self.span
    }

    /// Sets the outcome and the duration. Only the first call does.
    pub(crate) fn end(&mut self, outcome: &str) {
        if std::mem::replace(&mut self.ended, true) {
            return;
        }
        self.span.record("outcome", outcome);
        self.span
            .record("duration", self.started.elapsed().as_secs_f64());
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        if !self.ended {
            self.end(span::unanswered(self.cut_off));
        }
    }
}

/// Runs `call` in `span`, and ends the span with the outcome `outcome` reads
/// from the answer.
pub(crate) async fn within<T>(
    span: Span,
    call: impl Future<Output = T>,
    outcome: impl FnOnce(&T) -> Cow<'static, str>,
) -> T {
    use tracing::Instrument;

    let mut open = Open::new(span.clone());
    let answer = call.instrument(span).await;
    open.end(&outcome(&answer));
    answer
}

/// Runs `call`, whose [`child_span`]s are none.
///
/// It does not set a subscriber that takes nothing. In a process with one
/// subscriber, tracing asks the current one about a callsite the first time
/// it is reached and keeps the answer, so a span first reached in `call`
/// would be off everywhere until the process ends.
pub(crate) async fn untraced<T>(call: impl Future<Output = T>) -> T {
    UNTRACED.scope((), call).await
}

/// The outcome of a Store call or of a Pipeline operation that answered with
/// `result`.
pub(crate) fn of_store<T>(result: &Result<T, crate::Error>) -> Cow<'static, str> {
    match result {
        Ok(_) => "ok".into(),
        Err(error) => error.code().as_str().into(),
    }
}
