//! Logs and traces (#49, stories 48 and 49, ADR-0016, ADR-0017).
//!
//! Logs go to standard error, filtered by `RUST_LOG` (default `info`).
//! gnomon's own events hold no key, no Episode text and no token: an error
//! names its code, and a model error leaves out what the endpoint wrote. A
//! dependency's events and spans are dropped unless its target is on
//! [`gnomon::telemetry::DEPENDENCY_TARGETS`], whatever `RUST_LOG` asks for,
//! because what they carry is not gnomon's to promise: the MCP library logs
//! strings a client chose (ADR-0051).
//!
//! Each Operation call runs in a span named for the Operation, over HTTP and
//! MCP alike, so the events of a call, the model usage and cost among them,
//! go together. `gnomon::api` opens it and says what it holds (ADR-0051). A
//! call the gate refuses before it runs the Operation has none.
//!
//! [`init`] logs the build's version, once for the process.
//!
//! With the `otlp` feature, `server.otlp` sends the spans and their events
//! to a collector over OTLP/HTTP. The resource of each batch has the service
//! name `gnomon`, the build's version as `service.version` and, as
//! `service.instance.id`, a random UUID made when the process started, so
//! two replicas of one build differ. A request's `traceparent` header makes
//! the span of its call a child of the caller's span, with the sampling
//! decision it states ([`CallerTrace`]). A batch that cannot be sent is logged at
//! `warn`, by gnomon and with no text of the error, since the exporter's own
//! events are dropped like any dependency's. Without the feature, nothing
//! leaves the process, and a configuration that sets `server.otlp` is
//! refused.
//!
//! A panic is logged with its file and line and with no message
//! ([`log_panic_location`]), because a message can hold a stored value or a
//! value from a request.

use std::future::Future;

use axum::http::HeaderMap;
use gnomon::config::OtlpConfig;
use gnomon::telemetry::{DEPENDENCY_TARGETS, admits};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::filter::filter_fn;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// What [`init`] set up. [`Telemetry::shutdown`] sends the spans not yet
/// exported.
pub struct Telemetry {
    #[cfg(feature = "otlp")]
    provider: Option<opentelemetry_sdk::trace::SdkTracerProvider>,
}

impl Telemetry {
    /// Exports what is left, waiting for the collector.
    pub fn shutdown(self) {
        #[cfg(feature = "otlp")]
        if let Some(provider) = self.provider
            && let Err(e) = provider.shutdown()
        {
            eprintln!("gnomon: the last traces were not exported: {e}");
        }
    }
}

/// Replaces the default panic hook, which prints the panic's message to
/// standard error. A message can hold a stored value, such as an Episode's
/// text, and a log must hold none (SECURITY.md, ADR-0030). The new hook logs
/// the panic's file and line at `error` and nothing it carried, or, before
/// [`init`] has run, writes them to standard error. `main` installs it before
/// anything else, so it covers every command, `gnomon mcp` over stdio too.
pub fn log_panic_location() {
    std::panic::set_hook(Box::new(|info| {
        let (file, line) = info
            .location()
            .map_or(("unknown", 0), |at| (at.file(), at.line()));
        if tracing::dispatcher::has_been_set() {
            tracing::error!(file, line, "a thread panicked");
        } else {
            // Before the subscriber exists there is no log to write to.
            eprintln!("gnomon: a thread panicked at {file}:{line}");
        }
    }));
}

/// The place of a call in its caller's trace, as the request's `traceparent`
/// header states it. No other header is read, `tracestate` and `baggage`
/// among them, and a malformed one is ignored (ADR-0051). Without the `otlp`
/// feature nothing is exported, and it holds nothing.
#[derive(Default)]
pub(crate) struct CallerTrace {
    #[cfg(feature = "otlp")]
    context: opentelemetry::Context,
}

impl CallerTrace {
    pub(crate) fn of(headers: &HeaderMap) -> CallerTrace {
        #[cfg(feature = "otlp")]
        {
            use opentelemetry::propagation::TextMapPropagator as _;
            // The propagator sees this header alone, so it cannot carry
            // `tracestate` into the span.
            let header = headers
                .get("traceparent")
                .and_then(|value| value.to_str().ok())
                .map(|value| ("traceparent".to_owned(), value.to_owned()));
            let carrier: std::collections::HashMap<_, _> = header.into_iter().collect();
            CallerTrace {
                context: opentelemetry_sdk::propagation::TraceContextPropagator::new()
                    .extract_with_context(&opentelemetry::Context::new(), &carrier),
            }
        }
        #[cfg(not(feature = "otlp"))]
        {
            let _ = headers;
            CallerTrace::default()
        }
    }

    /// Runs `call`, so that a span it opens with no parent of its own is a
    /// child of the caller's span. The library opens the span of an
    /// Operation, and takes its parent from the context current as it does.
    pub(crate) async fn around<F: Future>(self, call: F) -> F::Output {
        #[cfg(feature = "otlp")]
        let call = opentelemetry::context::FutureExt::with_context(call, self.context);
        call.await
    }
}

/// Installs the process's subscriber: the log on standard error and, when
/// `otlp` is given, OTLP export. Then logs the build's version. Call it once,
/// outside the async runtime.
pub fn init(otlp: Option<&OtlpConfig>) -> Result<Telemetry, String> {
    let telemetry = install(otlp)?;
    tracing::info!(build_version = gnomon::VERSION, "gnomon is starting");
    Ok(telemetry)
}

fn install(otlp: Option<&OtlpConfig>) -> Result<Telemetry, String> {
    let requested = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let admitted = filter_fn(|metadata| {
        admits(
            DEPENDENCY_TARGETS,
            metadata.target(),
            metadata.module_path(),
            *metadata.level(),
        )
    });
    let log = tracing_subscriber::fmt::layer().with_writer(std::io::stderr);
    let registry = tracing_subscriber::registry()
        .with(requested)
        .with(admitted)
        .with(log);
    match otlp {
        None => {
            registry.init();
            Ok(Telemetry {
                #[cfg(feature = "otlp")]
                provider: None,
            })
        }
        #[cfg(feature = "otlp")]
        Some(config) => {
            use opentelemetry::trace::TracerProvider as _;
            let provider = exporter(config)?;
            // The layer adds `code.*`, `thread.*`, `target`, `busy_ns` and
            // `idle_ns` to each span unless it is told not to, and ADR-0051's
            // list names none of them. `Reported` drops what it adds to
            // events.
            let traces = tracing_opentelemetry::layer()
                .with_location(false)
                .with_threads(false)
                .with_target(false)
                .with_tracked_inactivity(false)
                .with_tracer(provider.tracer("gnomon"));
            registry.with(traces).init();
            Ok(Telemetry {
                provider: Some(provider),
            })
        }
        #[cfg(not(feature = "otlp"))]
        Some(_) => {
            registry.init();
            Err("server.otlp is set, but this binary was built without the otlp feature".into())
        }
    }
}

/// A tracer provider that batches spans and posts them to the collector.
#[cfg(feature = "otlp")]
fn exporter(config: &OtlpConfig) -> Result<opentelemetry_sdk::trace::SdkTracerProvider, String> {
    use opentelemetry_otlp::{Protocol, WithExportConfig};
    let exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .with_protocol(Protocol::HttpBinary)
        .with_endpoint(config.traces_url())
        .build()
        .map_err(|e| format!("the OTLP exporter cannot be built: {e}"))?;
    let resource = opentelemetry_sdk::Resource::builder()
        .with_service_name("gnomon")
        .with_attributes([
            opentelemetry::KeyValue::new("service.version", gnomon::VERSION),
            opentelemetry::KeyValue::new("service.instance.id", uuid::Uuid::new_v4().to_string()),
        ])
        .build();
    Ok(opentelemetry_sdk::trace::SdkTracerProvider::builder()
        .with_batch_exporter(Reported(exporter))
        .with_resource(resource)
        .build())
}

/// The exporter as ADR-0051 has it. It sends the attributes gnomon set and not
/// those the layer adds to each event, and gnomon logs its failures. The
/// error's text is the library's and is left out.
#[cfg(feature = "otlp")]
#[derive(Debug)]
struct Reported<E>(E);

#[cfg(feature = "otlp")]
impl<E: opentelemetry_sdk::trace::SpanExporter> opentelemetry_sdk::trace::SpanExporter
    for Reported<E>
{
    async fn export(
        &self,
        mut batch: Vec<opentelemetry_sdk::trace::SpanData>,
    ) -> opentelemetry_sdk::error::OTelSdkResult {
        // The layer gives every event a `level` and a `target` and has no
        // setting against it. ADR-0051's list names neither.
        for event in batch.iter_mut().flat_map(|span| &mut span.events.events) {
            event
                .attributes
                .retain(|a| !matches!(a.key.as_str(), "level" | "target"));
        }
        let result = self.0.export(batch).await;
        if result.is_err() {
            tracing::warn!("the traces could not be exported");
        }
        result
    }

    // The batch processor calls `shutdown`, which the HTTP exporter
    // implements and the trait's default would not reach.
    fn shutdown(&self) -> opentelemetry_sdk::error::OTelSdkResult {
        self.0.shutdown()
    }

    fn set_resource(&mut self, resource: &opentelemetry_sdk::Resource) {
        self.0.set_resource(resource);
    }
}
