//! The span of an Operation call over HTTP and MCP (#495, ADR-0051): one
//! span, named for the Operation, with the Surface, the outcome, the duration
//! and the Tenant ID, and none for a call the gate refuses before it runs the
//! Operation. The Rust API's spans are tested in `gnomon`.

#![allow(clippy::unwrap_used)]

#[path = "../../gnomon/tests/issuer/mod.rs"]
mod issuer;
mod running;
#[path = "../../gnomon/tests/support/spans.rs"]
mod spans;
#[path = "../../gnomon/tests/support/mod.rs"]
mod support;

use std::sync::Arc;
use std::time::Duration;

use gnomon::auth::{IssuerConfig, Verifier};
use gnomon::embed::{EmbedFuture, Embedded, Embedder, InputKind};
use gnomon::model::Models;
use gnomon::pipeline::{Ontology, Pipeline};
use gnomon::{ConnectOptions, Store, Tls};
use gnomon_server::{App, Components, Identity, RateLimiter, Verdict};
use rmcp::model::{CallToolRequestParams, CallToolResult, ProtocolVersion};
use rmcp::service::{RoleClient, RunningService};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::{ClientLifecycleMode, ClientServiceExt};
use running::{Running, Scripted};
use serde_json::{Value, json};
use support::TestDb;

const NO_DATABASE: &str = "postgres://nobody@127.0.0.1:1/none";

type Client = RunningService<RoleClient, ()>;

async fn connect(server: &Running, tenant: &str) -> Client {
    connect_with(server, server.mcp_token(tenant, &["support"])).await
}

async fn connect_with(server: &Running, token: String) -> Client {
    let config = StreamableHttpClientTransportConfig::with_uri(server.mcp_url()).auth_header(token);
    ().serve_with_lifecycle(
        StreamableHttpClientTransport::from_config(config),
        ClientLifecycleMode::Discover {
            preferred_versions: vec![ProtocolVersion::V_2026_07_28],
        },
    )
    .await
    .unwrap()
}

async fn call(client: &Client, tool: &'static str, arguments: Value) -> CallToolResult {
    let Value::Object(arguments) = arguments else {
        panic!("arguments are an object");
    };
    client
        .call_tool(CallToolRequestParams::new(tool).with_arguments(arguments))
        .await
        .unwrap()
}

/// The one span of the call just made of `operation`, which `surface` served
/// in `tenant` with `outcome`.
#[track_caller]
fn assert_one(operation: &str, surface: &str, tenant: &str, outcome: &str) {
    let span = spans::one(operation);
    assert_eq!(span.value("surface"), Some(surface), "{span:?}");
    assert_eq!(span.value("tenant"), Some(tenant), "{span:?}");
    assert_eq!(span.value("outcome"), Some(outcome), "{span:?}");
    assert!(span.seconds() >= 0.0, "{span:?}");
}

#[tokio::test]
async fn a_call_over_http_emits_one_span_of_its_operation() {
    spans::take();
    let db = TestDb::migrated().await;
    let server = Running::start(&db.login_url(), Components::all()).await;
    let tenant = db.default_tenant().await.to_string();
    let user = server.token(&tenant, &["support"]);
    let worker = server.issuer.worker_token("worker", &tenant, "support");
    spans::take();

    // The body leaves the Tenant out, so the gate fills it from the token.
    let reply = server.post("kind_schemas", Some(&user), "{}").await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_one("kind_schemas", "http", &tenant, "ok");

    // A queue route, which runs as the worker.
    let reply = server.post("count_due", Some(&worker), "{}").await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_one("count_due", "http", &tenant, "ok");

    // A body the request type refuses reaches no function.
    let reply = server.post("search", Some(&user), r#"{"query":1}"#).await;
    assert_eq!(reply.status, 400, "{}", reply.body);
    assert_one("search", "http", &tenant, "invalid_request");
}

/// A limiter that admits no call.
struct Closed;

impl RateLimiter for Closed {
    fn check<'a>(
        &'a self,
        _: &'a Identity,
        _: &'a str,
    ) -> std::pin::Pin<Box<dyn Future<Output = Verdict> + Send + 'a>> {
        Box::pin(async {
            Verdict::Deny {
                retry_after: Duration::from_secs(1),
            }
        })
    }
}

/// A call the gate refuses never runs its Operation, so it has no span.
#[tokio::test]
async fn a_call_the_gate_refuses_emits_no_span() {
    spans::take();
    let server = Running::without_database().await;
    let limited = Running::start_with_limiter(NO_DATABASE, Arc::new(Closed)).await;
    let tenant = support::tenant().to_string();
    let other = "0192e5a0-0000-7000-8000-0000000000bb";
    let token = server.token(&tenant, &["support"]);
    let expired = server.issuer.token("expired", &tenant, &[]);
    let elsewhere = json!({ "tenant": other, "text": "Jo" }).to_string();

    for (operation, token, body, status) in [
        ("search", None, "{}", 401),
        ("search", Some(expired.as_str()), "{}", 401),
        ("search", Some(token.as_str()), "not JSON", 400),
        ("search", Some(token.as_str()), elsewhere.as_str(), 403),
    ] {
        let reply = server.post(operation, token, body).await;
        assert_eq!(reply.status, status, "{}", reply.body);
    }
    let token = limited.token(&tenant, &["support"]);
    let reply = limited.post("search", Some(&token), "{}").await;
    assert_eq!(reply.status, 429, "{}", reply.body);

    let client = connect(&server, &tenant).await;
    let refused = call(&client, "search", json!({ "tenant": other, "text": "Jo" })).await;
    assert_eq!(refused.is_error, Some(true), "{refused:?}");
    let problem = refused.structured_content.as_ref().expect("a problem");
    assert_eq!(problem["code"], "tenant_mismatch", "{refused:?}");

    let spans = spans::take();
    assert!(spans.is_empty(), "{spans:#?}");
}

#[tokio::test]
async fn a_tool_call_emits_one_span_of_its_operation() {
    spans::take();
    let db = TestDb::migrated().await;
    let server = Running::start(&db.login_url(), Components::all()).await;
    let tenant = db.default_tenant().await.to_string();
    let client = connect(&server, &tenant).await;
    spans::take();

    let episode = json!({
        "scope": "support", "content": "[Jo] left.", "reference_time": "2026-01-01T00:00:00Z"
    });
    let added = call(&client, "add_episode", episode.clone()).await;
    assert_eq!(added.is_error, Some(false), "{added:?}");
    assert_one("add_episode", "mcp", &tenant, "ok");

    // `context` returns its text alone over MCP.
    let context = call(&client, "context", json!({ "query": "Jo" })).await;
    assert_eq!(context.is_error, Some(false), "{context:?}");
    assert!(context.structured_content.is_none(), "{context:?}");
    assert_one("context", "mcp", &tenant, "ok");

    let found = call(&client, "search", json!({ "text": "Jo" })).await;
    assert_eq!(found.is_error, Some(false), "{found:?}");
    assert_one("search", "mcp", &tenant, "ok");

    // The tool's own refusal of `wait`, and arguments the request type
    // refuses: neither reaches the Operation's function.
    let mut waits = episode;
    waits["wait"] = json!(true);
    for (tool, arguments) in [
        ("add_episode", waits),
        ("add_episode", json!({ "scope": "support" })),
        ("context", json!({})),
    ] {
        let refused = call(&client, tool, arguments).await;
        assert_eq!(refused.is_error, Some(true), "{refused:?}");
        assert_one(tool, "mcp", &tenant, "invalid_request");
    }
}

/// The Tenant on the span of a call that ends before the database runs it is
/// the one the token holds at its issuer's `tenant_claim`, and no other claim's.
#[tokio::test]
async fn a_call_the_database_did_not_run_has_the_tenant_at_the_issuer_s_claim() {
    spans::take();
    let mut issuer = issuer::TestIssuer::start().await;
    issuer.entry["tenant_claim"] = "org.tenant".into();
    let mut entries = issuer.entries();
    entries[1]["tenant_claim"] = "org.tenant".into();
    let issuers: Vec<IssuerConfig> = serde_json::from_value(entries).unwrap();
    let verifier = Verifier::with_env(&issuers, |_| None).unwrap();
    let options = ConnectOptions::default().tls(Tls::plaintext());
    let store = Store::connect(NO_DATABASE, &options).await.unwrap();
    let model = Arc::new(Scripted);
    let pipeline = Pipeline::new(Models::new(model.clone(), model), Ontology::default());
    let app = App::new(store, pipeline, verifier);
    let server = Running::start_custom(
        NO_DATABASE,
        Components::all(),
        Arc::new(Scripted),
        move |_| app,
        std::future::pending(),
    )
    .await;

    let tenant = support::tenant().to_string();
    let elsewhere = "0192e5a0-0000-7000-8000-0000000000bb";

    // A queue route, whose worker token must hold a Tenant there.
    let mut claims = issuer::worker_claims(elsewhere, "support");
    claims["org"] = json!({ "tenant": tenant });
    let worker = issuer.worker.sign_with(&issuer.worker.header(), &claims);
    let reply = server.post("count_due", Some(&worker), "{}").await;
    assert_eq!(reply.body["code"], "unavailable", "{}", reply.body);
    assert_one("count_due", "http", &tenant, "unavailable");

    for bound in [Some(tenant.as_str()), None] {
        // `app_metadata.tenant_id` is only another claim to this issuer.
        let token = |audience: &str| {
            let mut claims = issuer::claims(&issuer.iss, audience, elsewhere, &["support"]);
            if let Some(tenant) = bound {
                claims["org"] = json!({ "tenant": tenant });
            }
            issuer.sign(&claims)
        };
        let user = token(&issuer.audience);
        let client = connect_with(&server, token(&issuer.mcp_audience)).await;
        spans::take();
        for (arguments, outcome) in [
            (json!({ "text": "Jo" }), "unavailable"),
            (json!({ "text": 1 }), "invalid_request"),
        ] {
            let body = arguments.to_string();
            let reply = server.post("search", Some(&user), &body).await;
            assert_eq!(reply.body["code"], outcome, "{}", reply.body);
            let span = spans::one("search");
            assert_eq!(span.value("surface"), Some("http"), "{span:?}");
            assert_eq!(span.value("outcome"), Some(outcome), "{span:?}");
            assert_eq!(span.value("tenant"), bound, "{span:?}");

            let refused = call(&client, "search", arguments).await;
            assert_eq!(refused.is_error, Some(true), "{refused:?}");
            let span = spans::one("search");
            assert_eq!(span.value("surface"), Some("mcp"), "{span:?}");
            assert_eq!(span.value("outcome"), Some(outcome), "{span:?}");
            assert_eq!(span.value("tenant"), bound, "{span:?}");
        }
    }
}

/// An embedder that never answers.
struct Hung;

impl Embedder for Hung {
    fn max_batch(&self) -> usize {
        8
    }

    fn embed<'a>(&'a self, _: &'a [String], _: InputKind) -> EmbedFuture<'a> {
        Box::pin(std::future::pending::<Result<Embedded, _>>())
    }
}

/// A call the request deadline ends answers `unavailable`, and its span says
/// so.
#[tokio::test]
async fn a_call_the_request_deadline_ends_is_unavailable_on_its_span() {
    spans::take();
    let db = TestDb::migrated().await;
    let deadline = Duration::from_secs(1);
    let server = Running::start_with_embedder(
        &db.login_url(),
        Components::all(),
        Arc::new(Scripted),
        Some(Arc::new(Hung)),
        move |app: App| app.with_request_deadline(deadline),
        std::future::pending(),
    )
    .await;
    let tenant = db.default_tenant().await.to_string();
    let token = server.token(&tenant, &["support"]);
    let client = connect(&server, &tenant).await;
    spans::take();

    let body = json!({ "query": "Jo" });
    let reply = server
        .post("context", Some(&token), &body.to_string())
        .await;
    assert_eq!(reply.status, 503, "{}", reply.body);
    let span = spans::one("context");
    assert_eq!(span.value("outcome"), Some("unavailable"), "{span:?}");
    assert!(span.seconds() > 0.5, "{span:?}");

    let ended = call(&client, "context", body).await;
    assert_eq!(ended.is_error, Some(true), "{ended:?}");
    assert_one("context", "mcp", &tenant, "unavailable");
}

/// A deadline too far ahead to name an instant bounds nothing.
#[tokio::test]
async fn a_request_deadline_past_the_clock_s_end_does_not_end_a_call() {
    spans::take();
    let db = TestDb::migrated().await;
    let server = Running::start_custom(
        &db.login_url(),
        Components::all(),
        Arc::new(Scripted),
        |app: App| app.with_request_deadline(Duration::MAX),
        std::future::pending(),
    )
    .await;
    let tenant = db.default_tenant().await.to_string();
    let token = server.token(&tenant, &["support"]);
    spans::take();

    let reply = server.post("kind_schemas", Some(&token), "{}").await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_one("kind_schemas", "http", &tenant, "ok");
}
