//! The span of an Operation call (ADR-0051). Every call of an Operation, on
//! every Surface, emits one span named for the Operation, with these fields:
//!
//! - `operation`, the same name;
//! - `surface`, the [`Surface`] that served the call;
//! - `tenant`, the ID of the Tenant the database ran the call in or, for a
//!   call that ended before that, the one its caller's claims bind
//!   ([`Caller::claimed_tenant`]), left unset when they bind none. It is
//!   never one the request names and nothing has checked;
//! - `outcome`, `ok` or the error's code, or `cancelled` for a call whose
//!   future was dropped before it answered;
//! - `duration`, in seconds.
//!
//! Its target is `gnomon::operation`. Every field is set once, and only
//! `operation` and `surface` are set when it opens.
//!
//! The function of each Operation in [`gnomon::api`](super) opens it, so
//! [`call`](super::call), [`Operation::run`](super::Operation::run) and a
//! direct call of the function each emit one. A request that does not read as
//! the Operation's request type never reaches the function, so
//! [`Operation::refused`](super::Operation::refused) emits the span of that
//! call. A call a server's gate refuses before it runs the Operation emits
//! none.

use std::future::Future;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use tracing::{Instrument, Span};

use super::{ApiError, ErrorCode};
use crate::{Caller, TenantId};

/// One way to reach the Operations, as the span of a call names it. A
/// [`Caller`] is on [`Surface::Rust`] until
/// [`Caller::on_surface`] says which Surface serves its calls.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Surface {
    /// The Rust API, in the caller's own process.
    #[default]
    Rust,
    /// The server's HTTP API.
    Http,
    /// The server's MCP tools, over HTTP or standard input and output.
    Mcp,
    /// The Python binding.
    Python,
    /// The Node binding.
    Node,
}

impl Surface {
    /// The value of a span's `surface` field.
    pub fn as_str(self) -> &'static str {
        match self {
            Surface::Rust => "rust",
            Surface::Http => "http",
            Surface::Mcp => "mcp",
            Surface::Python => "python",
            Surface::Node => "node",
        }
    }
}

/// The span of a call of the Operation named `$name` by `$caller`, with no
/// value yet for what the end of the call sets. A span's name is fixed where
/// it is written, so this is a macro, not a function.
macro_rules! operation_span {
    ($name:expr, $caller:expr) => {
        ::tracing::info_span!(
            target: "gnomon::operation",
            $name,
            operation = $name,
            surface = $caller.surface().as_str(),
            tenant = ::tracing::field::Empty,
            outcome = ::tracing::field::Empty,
            duration = ::tracing::field::Empty,
        )
    };
}
pub(super) use operation_span;

tokio::task_local! {
    /// The Tenant the running Operation's transactions are in. A task-local
    /// starts no task (ADR-0016), and a transaction begun in a task of its
    /// own names none here.
    static RAN_IN: Arc<OnceLock<TenantId>>;

    /// When whoever runs the Operation, or a run within it that has a limit
    /// of its own ([`at_most`]), will drop it.
    static CUT_OFF: Option<Instant>;
}

/// When the running Operation will be dropped ([`Caller::cut_off_at`]), or
/// the run within it that [`at_most`] limits, for what is dropped with it.
/// `None` outside both and for an Operation with no such time.
pub(crate) fn cut_off() -> Option<Instant> {
    CUT_OFF.try_with(|cut_off| *cut_off).ok().flatten()
}

/// Runs `run` for at most `limit` from now, or drops it and gives `None`.
/// The spans dropped with it then say that its time ran out, and not that it
/// was cancelled.
pub(crate) fn at_most<F: Future>(
    limit: Duration,
    run: F,
) -> impl Future<Output = Option<F::Output>> {
    // Boxed, since a `maintain` run is large and each future that holds it
    // would add its size to the stack.
    let run = Box::pin(run);
    let ends = tokio::time::Instant::now().checked_add(limit);
    let first = cut_off()
        .into_iter()
        .chain(ends.map(|at| at.into_std()))
        .min();
    let run = CUT_OFF.scope(first, run);
    async move {
        match ends {
            Some(ends) => tokio::time::timeout_at(ends, run).await.ok(),
            // A limit past the clock's end never falls.
            None => Some(run.await),
        }
    }
}

/// Tells the running Operation's span which Tenant a transaction of the call
/// is in, as `gnomon.call_tenant` answered it: the default Tenant of a
/// single-tenant deployment is known only then. Outside an Operation it does
/// nothing.
pub(crate) fn ran_in(tenant: TenantId) {
    let _ = RAN_IN.try_with(|ran_in| ran_in.set(tenant));
}

/// A call whose span is open. Dropping it before [`end`](Self::end) ends it
/// with the outcome of a call that never answered.
struct Open {
    span: Span,
    /// The Tenant the caller's claims bind.
    claimed: Option<TenantId>,
    ran_in: Arc<OnceLock<TenantId>>,
    started: Instant,
    /// When whoever runs the call will drop it ([`Caller::cut_off_at`]).
    cut_off: Option<Instant>,
    ended: bool,
}

impl Open {
    fn new(span: Span, caller: &Caller<'_>) -> Open {
        Open {
            span,
            claimed: caller.claimed_tenant(),
            ran_in: Arc::default(),
            started: Instant::now(),
            cut_off: caller.cut_off(),
            ended: false,
        }
    }

    fn end(&mut self, outcome: &str) {
        self.ended = true;
        if let Some(tenant) = self.ran_in.get().copied().or(self.claimed) {
            self.span.record("tenant", tracing::field::display(tenant));
        }
        self.span.record("outcome", outcome);
        self.span
            .record("duration", self.started.elapsed().as_secs_f64());
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        if self.ended {
            return;
        }
        self.end(unanswered(self.cut_off));
    }
}

/// The `outcome` of what is dropped before it answered, under an Operation
/// that is dropped at `cut_off`.
pub(crate) fn unanswered(cut_off: Option<Instant>) -> &'static str {
    // Tokio's clock, which the deadline that cuts a call off runs on.
    let passed = |at| tokio::time::Instant::now().into_std() >= at;
    if std::thread::panicking() {
        // What a server answers a panic with (ADR-0030).
        ErrorCode::Database.as_str()
    } else if cut_off.is_some_and(passed) {
        ErrorCode::Unavailable.as_str()
    } else {
        "cancelled"
    }
}

/// Runs `call`, the Operation `caller` makes, in `span`, and sets the call's
/// outcome, duration and Tenant on it.
pub(super) async fn traced<T>(
    span: Span,
    caller: &Caller<'_>,
    call: impl Future<Output = Result<T, ApiError>>,
) -> Result<T, ApiError> {
    let mut open = Open::new(span.clone(), caller);
    let call = CUT_OFF.scope(open.cut_off, call);
    let result = RAN_IN
        .scope(open.ran_in.clone(), call)
        .instrument(span)
        .await;
    open.end(outcome(&result));
    result
}

/// The span of a call that was refused with `error` before its Operation's
/// function ran. Returns the error.
pub(super) fn refused(span: Span, caller: &Caller<'_>, error: ApiError) -> ApiError {
    Open::new(span, caller).end(error.code().as_str());
    error
}

/// The `outcome` of a call that answered with `result`.
fn outcome<T>(result: &Result<T, ApiError>) -> &'static str {
    match result {
        Ok(_) => "ok",
        Err(error) => error.code().as_str(),
    }
}
