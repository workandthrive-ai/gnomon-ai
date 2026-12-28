//! A subscriber that keeps gnomon's spans with their field values, for the
//! tests of the span each Operation call emits. The capture of
//! `telemetry.rs` reads names, and of the values only an Operation span's
//! `operation` and `surface`.
//!
//! It is installed for the process, because tracing caches whether a callsite
//! is enabled, and it files each span under the thread that opened it. A
//! `#[tokio::test]` runs its calls, and a server in the test process, on its
//! own thread, so a test reads its own spans and no other test's.
//!
//! A test binary declares this module with `#[path]`, and its crate then
//! needs `tracing`.

#![allow(dead_code)] // Each test binary uses a different part.
#![allow(clippy::unwrap_used)]

use std::cell::RefCell;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::ThreadId;

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

/// One span: its name, the span it opened in, and every value set on it,
/// when it opened and after.
#[derive(Debug, Clone)]
pub struct Span {
    pub name: &'static str,
    pub target: String,
    /// The name of the span it is a child of.
    pub parent: Option<&'static str>,
    thread: ThreadId,
    values: Vec<(&'static str, String)>,
}

impl Span {
    /// The value of the field `name`, if one was set. A field set twice
    /// would reach an exporter twice, so it fails.
    #[track_caller]
    pub fn value(&self, name: &str) -> Option<&str> {
        let mut found = self.values.iter().filter(|(n, _)| *n == name);
        let value = found.next().map(|(_, v)| v.as_str());
        assert!(found.next().is_none(), "`{name}` was set twice: {self:?}");
        value
    }

    /// The `duration` field, in seconds.
    #[track_caller]
    pub fn seconds(&self) -> f64 {
        let duration = self.value("duration").expect("a duration");
        duration.parse().expect("a number of seconds")
    }
}

impl Visit for Span {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.values.push((field.name(), value.to_owned()));
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.values.push((field.name(), format!("{value:?}")));
    }
}

#[derive(Clone, Default)]
struct Spans(Arc<Mutex<Vec<Span>>>);

impl Subscriber for Spans {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.is_span() && metadata.target().starts_with("gnomon")
    }
    fn new_span(&self, attributes: &Attributes<'_>) -> Id {
        let mut span = Span {
            name: attributes.metadata().name(),
            target: attributes.metadata().target().to_owned(),
            parent: None,
            thread: std::thread::current().id(),
            values: Vec::new(),
        };
        attributes.record(&mut span);
        let mut spans = self.0.lock().unwrap();
        let parent = match attributes.parent() {
            Some(id) => Some(id.clone()),
            None if attributes.is_contextual() => ENTERED.with_borrow(|e| e.last().cloned()),
            None => None,
        };
        span.parent = parent.map(|id| spans[index(&id)].name);
        spans.push(span);
        Id::from_u64(spans.len() as u64)
    }
    fn record(&self, id: &Id, values: &Record<'_>) {
        values.record(&mut self.0.lock().unwrap()[index(id)]);
    }
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, _: &Event<'_>) {}
    fn enter(&self, id: &Id) {
        ENTERED.with_borrow_mut(|entered| entered.push(id.clone()));
    }
    fn exit(&self, _: &Id) {
        ENTERED.with_borrow_mut(Vec::pop);
    }
}

thread_local! {
    /// The spans this thread is in, the innermost last.
    static ENTERED: RefCell<Vec<Id>> = const { RefCell::new(Vec::new()) };
}

/// Where the span `id` is kept.
fn index(id: &Id) -> usize {
    usize::try_from(id.into_u64()).unwrap() - 1
}

/// The spans opened on the calling thread since it last took them. The first
/// call installs the subscriber, so make it before anything emits.
pub fn take() -> Vec<Span> {
    static SPANS: OnceLock<Spans> = OnceLock::new();
    let spans = SPANS.get_or_init(|| {
        let spans = Spans::default();
        tracing::subscriber::set_global_default(spans.clone())
            .expect("no other subscriber is set for the process");
        spans
    });
    let thread = std::thread::current().id();
    let mut all = spans.0.lock().unwrap();
    let mine = all.iter().filter(|s| s.thread == thread).cloned().collect();
    // The entries stay, so an id still names its span.
    for span in all.iter_mut().filter(|s| s.thread == thread) {
        span.thread = retired();
    }
    mine
}

/// The thread of no test: one that has ended.
fn retired() -> ThreadId {
    static RETIRED: OnceLock<ThreadId> = OnceLock::new();
    *RETIRED.get_or_init(|| {
        std::thread::spawn(|| std::thread::current().id())
            .join()
            .unwrap()
    })
}

/// The one Operation span of the calls since [`take`], which must be named
/// `operation`.
#[track_caller]
pub fn one(operation: &str) -> Span {
    let mut spans = take();
    spans.retain(|span| span.target == "gnomon::operation");
    assert_eq!(spans.len(), 1, "one span for {operation}: {spans:#?}");
    let span = spans.remove(0);
    assert_eq!(span.name, operation, "{span:?}");
    assert_eq!(span.value("operation"), Some(operation), "{span:?}");
    span
}
