//! The Telemetry allowlist of ADR-0051, defined here once, and a capture in
//! memory of the events, spans and metric attributes gnomon emits, which
//! fails on a name outside the list.
//!
//! [`Capture::install`] sets the process's subscriber and meter provider, so
//! a capture sees what every thread and spawned task emits, a server running
//! in the test process among them. It keeps everything from then on, so a
//! check covers every test that ran before it in the same binary.
//!
//! It keeps names only, never values, except for the event of an Erasure,
//! whose values [`Capture::erasures`] reads back, and the `operation` and
//! `surface` of an Operation span.
//!
//! A conformance runner wraps its Surface in [`OneSpanEach`], which also
//! fails a step whose Operation calls did not emit one span each.
//!
//! This module is not part of `support`: a test binary declares it with
//! `#[path]`, and its crate then needs `tracing`, `opentelemetry` with
//! `metrics`, `opentelemetry_sdk` with `metrics` and `testing`, and
//! `gnomon-conformance`.

#![allow(dead_code)] // Each test binary uses a different part.
#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::ThreadId;

use gnomon::telemetry::{DEPENDENCY_TARGETS, admits};
use gnomon_conformance::{Caller, Outcome, Reply, Surface};
use opentelemetry::KeyValue;
use opentelemetry_sdk::metrics::data::{AggregatedMetrics, MetricData};
use opentelemetry_sdk::metrics::{InMemoryMetricExporter, SdkMeterProvider};
use serde_json::Value;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata, Subscriber};

/// The names a field of an event or a span may have (ADR-0051). A name that
/// is not here fails the tests: adding one changes the ADR's list too.
pub const FIELDS: &[&str] = &[
    // What ran and how it ended.
    "operation",
    "surface",
    "route",
    "code",
    "sqlstate",
    "outcome",
    // Durations, counts, token counts and cost. A count of something new
    // takes a name here.
    "duration",
    "deadline",
    "calls",
    "value_length",
    "input_tokens",
    "output_tokens",
    "cost_usd",
    // What an Erasure removed, and what it worked out again.
    "erased_episodes",
    "erased_nodes",
    "erased_edges",
    "recomputed_nodes",
    "recomputed_edges",
    // The model and the build.
    "model",
    // A model attempt's span, under OpenTelemetry's GenAI names where there
    // is one, and the three that tell an exporter how to show it.
    "gen_ai.operation.name",
    "gen_ai.provider.name",
    "gen_ai.request.model",
    "gnomon.model.attempt",
    "gnomon.outcome",
    "gnomon.duration",
    "error.type",
    "otel.name",
    "otel.kind",
    "otel.status_code",
    "build_version",
    "instance_id",
    // The Tenant, and the IDs gnomon generates.
    "tenant",
    "episode",
    "node",
    "edge",
    "version",
    "stage_record",
    // The server's own events: the kind of a failed connection or accept,
    // where a panic was, and which components the startup line started.
    "error_kind",
    "file",
    "line",
    "api",
    "mcp",
    "worker",
    // The fields of gnomon's own events (#517).
    "stage",
    "bound",
    "precision",
    "reason",
    "message",
];

/// The names a metric attribute may have: no ID, since each one is a new
/// series.
pub const METRIC_LABELS: &[&str] = &[
    "operation",
    "surface",
    "outcome",
    "code",
    "stage",
    "model",
    "tenant",
    "gen_ai.operation.name",
    "gen_ai.provider.name",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Event,
    Span,
    Metric,
}

/// One thing gnomon emitted: the names of its fields or attributes, never
/// their values.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Emitted {
    pub kind: Kind,
    /// The target of an event or a span, or the name of a metric.
    pub target: String,
    pub names: Vec<String>,
}

impl Emitted {
    pub fn new<S: Into<String>>(
        kind: Kind,
        target: &str,
        names: impl IntoIterator<Item = S>,
    ) -> Emitted {
        Emitted {
            kind,
            target: target.to_owned(),
            names: names.into_iter().map(Into::into).collect(),
        }
    }
}

/// What a step is counted by: the `operation` and `surface` of an Operation
/// span (ADR-0051).
#[derive(Debug, Default, PartialEq, Eq)]
struct OperationSpan {
    operation: String,
    surface: String,
}

impl Visit for OperationSpan {
    fn record_str(&mut self, field: &Field, value: &str) {
        match field.name() {
            "operation" => value.clone_into(&mut self.operation),
            "surface" => value.clone_into(&mut self.surface),
            _ => {}
        }
    }

    fn record_debug(&mut self, _: &Field, _: &dyn std::fmt::Debug) {}
}

/// The target of the event of an Erasure.
pub const ERASURE_TARGET: &str = "gnomon::erasure";

/// The values of one event of an Erasure, by field name.
pub type Erasure = BTreeMap<&'static str, String>;

struct Values(Erasure);

impl Visit for Values {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.0.insert(field.name(), value.to_owned());
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.0.insert(field.name(), format!("{value:?}"));
    }
}

/// The events and spans, as the subscriber that collects them. A clone
/// collects into the same place.
#[derive(Clone)]
pub struct Traces {
    /// The dependency targets let in beside gnomon's own.
    dependencies: &'static [(&'static str, Level)],
    emitted: Arc<Mutex<BTreeSet<Emitted>>>,
    spans: Arc<AtomicU64>,
    erasures: Arc<Mutex<Vec<Erasure>>>,
    /// The Operation spans not yet taken, each with the thread that opened
    /// it. A `#[tokio::test]` runs its calls, and a server in the test
    /// process, on its own thread, so a test reads no other test's.
    operations: Arc<Mutex<Vec<(ThreadId, OperationSpan)>>>,
}

impl Traces {
    fn keep(&self, kind: Kind, metadata: &Metadata<'_>) {
        // Every name the callsite declares, those a span records later and
        // those with no value this time among them.
        let names = metadata.fields().iter().map(|f| f.name());
        let emitted = Emitted::new(kind, metadata.target(), names);
        self.emitted.lock().unwrap().insert(emitted);
    }
}

impl Subscriber for Traces {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        admits(
            self.dependencies,
            metadata.target(),
            metadata.module_path(),
            *metadata.level(),
        )
    }
    fn new_span(&self, span: &Attributes<'_>) -> Id {
        self.keep(Kind::Span, span.metadata());
        if span.metadata().target() == "gnomon::operation" {
            let mut operation = OperationSpan::default();
            span.record(&mut operation);
            let opened = (std::thread::current().id(), operation);
            self.operations.lock().unwrap().push(opened);
        }
        Id::from_u64(1 + self.spans.fetch_add(1, Ordering::Relaxed))
    }
    fn record(&self, _: &Id, _: &Record<'_>) {}
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, event: &Event<'_>) {
        self.keep(Kind::Event, event.metadata());
        if event.metadata().target() == ERASURE_TARGET {
            let mut values = Values(Erasure::new());
            event.record(&mut values);
            self.erasures.lock().unwrap().push(values.0);
        }
    }
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

/// Events, spans and metrics, held in memory.
pub struct Capture {
    traces: Traces,
    meters: SdkMeterProvider,
    metrics: InMemoryMetricExporter,
}

impl Capture {
    /// A capture that sees only what is sent to it: its
    /// [`subscriber`](Self::subscriber) and its [`meters`](Self::meters).
    pub fn new() -> Capture {
        Capture::admitting(DEPENDENCY_TARGETS)
    }

    /// As [`new`](Self::new), with `dependencies` as the dependency targets
    /// let in, in place of the server's list.
    pub fn admitting(dependencies: &'static [(&'static str, Level)]) -> Capture {
        let metrics = InMemoryMetricExporter::default();
        Capture {
            traces: Traces {
                dependencies,
                emitted: Arc::default(),
                spans: Arc::default(),
                erasures: Arc::default(),
                operations: Arc::default(),
            },
            meters: SdkMeterProvider::builder()
                .with_periodic_exporter(metrics.clone())
                .build(),
            metrics,
        }
    }

    /// The process's capture, installed on the first call. Call it before
    /// anything emits, and before anything creates a metric instrument.
    pub fn install() -> &'static Capture {
        static INSTALLED: OnceLock<Capture> = OnceLock::new();
        INSTALLED.get_or_init(|| {
            let capture = Capture::new();
            tracing::subscriber::set_global_default(capture.subscriber())
                .expect("no other subscriber is set for the process");
            opentelemetry::global::set_meter_provider(capture.meters.clone());
            capture
        })
    }

    pub fn subscriber(&self) -> Traces {
        self.traces.clone()
    }

    pub fn meters(&self) -> &SdkMeterProvider {
        &self.meters
    }

    /// The events of an Erasure captured so far that name `tenant`, in the
    /// order they were emitted. A test reads by a Tenant of its own, so that
    /// it sees none of the tests running beside it.
    pub fn erasures(&self, tenant: &str) -> Vec<Erasure> {
        let erasures = self.traces.erasures.lock().unwrap();
        erasures
            .iter()
            .filter(|e| e.get("tenant").is_some_and(|t| t == tenant))
            .cloned()
            .collect()
    }

    /// The Operation spans this thread opened since it last took them.
    fn take_operation_spans(&self) -> Vec<OperationSpan> {
        let thread = std::thread::current().id();
        let mut operations = self.traces.operations.lock().unwrap();
        operations
            .extract_if(.., |(opened_on, _)| *opened_on == thread)
            .map(|(_, span)| span)
            .collect()
    }

    /// Everything captured so far.
    pub fn emitted(&self) -> BTreeSet<Emitted> {
        self.meters.force_flush().unwrap();
        let mut emitted = self.traces.emitted.lock().unwrap().clone();
        for resource in self.metrics.get_finished_metrics().unwrap() {
            for scope in resource.scope_metrics() {
                for metric in scope.metrics() {
                    for point in attributes(metric.data()) {
                        // The meter's own attributes label its series too.
                        let names = scope.scope().attributes().chain(point);
                        let names = names.map(|a| a.key.as_str().to_owned());
                        emitted.insert(Emitted::new(Kind::Metric, metric.name(), names));
                    }
                }
            }
        }
        emitted
    }

    /// Fails when anything captured has a name outside the list. `context`
    /// says what ran before the check, such as a case's file. Under `cargo
    /// test` the installed capture also holds what the tests running beside
    /// it emitted, so the failure's target says where the name came from.
    pub fn assert_only_allowed(&self, context: &str) {
        let mut outside = Vec::new();
        for e in self.emitted() {
            let (what, of, allowed) = match e.kind {
                Kind::Event => ("event of", "field", FIELDS),
                Kind::Span => ("span of", "field", FIELDS),
                Kind::Metric => ("metric", "attribute", METRIC_LABELS),
            };
            for name in &e.names {
                if !allowed.contains(&name.as_str()) {
                    outside.push(format!("{what} {}: {of} `{name}`", e.target));
                }
            }
        }
        assert!(
            outside.is_empty(),
            "{context}: gnomon emitted what ADR-0051's list does not name: {outside:#?}"
        );
    }
}

/// The codes the cases expect of a call refused before any Operation runs:
/// the token's, and that of a Tenant the token does not carry (ADR-0018).
/// Such a call has no span. The database can answer `tenant_mismatch` too,
/// inside an Operation that has its span. No case does that, and one that did
/// would fail the count here.
const REFUSED_BEFORE_THE_OPERATION: [&str; 2] = ["unauthenticated", "tenant_mismatch"];

/// A conformance runner's Surface, failing a step unless each Surface that
/// ran it emitted one span of its Operation. A step the runner answered
/// itself, and a call refused before the Operation, emit none. Spans are
/// read after each step, so a late one fails the step after.
pub struct OneSpanEach<S>(pub S);

impl<S: Surface> Surface for OneSpanEach<S> {
    async fn call(&self, caller: &Caller, operation: &str, input: Value) -> Reply {
        let capture = Capture::install();
        let reply = self.0.call(caller, operation, input).await;
        let refused = matches!(&reply.outcome, Outcome::Error(code)
            if REFUSED_BEFORE_THE_OPERATION.contains(&code.as_str()));
        let surfaces = reply.ran.surfaces.iter().filter(|_| !refused);
        let expected: Vec<OperationSpan> = surfaces
            .map(|surface| OperationSpan {
                operation: operation.to_owned(),
                surface: surface.to_string().to_lowercase(),
            })
            .collect();
        assert_eq!(
            capture.take_operation_spans(),
            expected,
            "the Operation spans of a `{operation}` step {}, which gave {:?}",
            reply.ran,
            reply.outcome
        );
        reply
    }
}

/// The attributes of each data point of a metric.
fn attributes(data: &AggregatedMetrics) -> Vec<Vec<&KeyValue>> {
    fn of<T>(data: &MetricData<T>) -> Vec<Vec<&KeyValue>> {
        match data {
            MetricData::Gauge(g) => g.data_points().map(|p| p.attributes().collect()).collect(),
            MetricData::Sum(s) => s.data_points().map(|p| p.attributes().collect()).collect(),
            MetricData::Histogram(h) => h.data_points().map(|p| p.attributes().collect()).collect(),
            MetricData::ExponentialHistogram(h) => {
                h.data_points().map(|p| p.attributes().collect()).collect()
            }
        }
    }
    match data {
        AggregatedMetrics::F64(d) => of(d),
        AggregatedMetrics::U64(d) => of(d),
        AggregatedMetrics::I64(d) => of(d),
    }
}
