//! The span of an Operation call through the Rust API (#495, ADR-0051): one
//! span, named for the Operation, with the Surface, the outcome, the duration
//! and the Tenant ID. The HTTP API's and MCP's spans are tested in
//! `gnomon-server`, and the bindings make these same calls.

#![allow(clippy::unwrap_used)]

#[path = "support/spans.rs"]
mod spans;
mod support;

use std::sync::Arc;
use std::time::Duration;

use gnomon::api::{self, ApiError, ErrorCode, Surface};
use gnomon::model::{ModelClient, ModelFuture, ModelReply, ModelRequest, Models};
use gnomon::pipeline::{Ontology, Pipeline};
use gnomon::{Caller, Store};
use gnomon_conformance::script::scripted_reply;
use serde_json::{Map, Value, json};
use support::TestDb;

/// The conformance suite's scripted model.
struct Scripted;

impl ModelClient for Scripted {
    fn complete<'a>(&'a self, request: &'a ModelRequest) -> ModelFuture<'a> {
        let reply = scripted_reply(&request.schema, &request.messages[0].text);
        let reply = ModelReply::new(reply.to_string());
        Box::pin(async move { Ok(reply) })
    }
}

fn pipeline() -> Pipeline {
    let model = Arc::new(Scripted);
    Pipeline::new(Models::new(model.clone(), model), Ontology::default())
}

async fn store(url: &str) -> Store {
    Store::connect(url, &support::connect_options())
        .await
        .unwrap()
}

/// The claims of a user of Scope `support`, in `tenant` when one is given.
fn claims(tenant: Option<&str>) -> Map<String, Value> {
    let mut metadata = json!({ "scopes": ["support"] });
    if let Some(tenant) = tenant {
        metadata["tenant_id"] = tenant.into();
    }
    let claims = json!({ "role": "authenticated", "sub": "jo", "app_metadata": metadata });
    claims.as_object().unwrap().clone()
}

#[tokio::test]
async fn a_call_emits_one_span_named_for_its_operation() {
    spans::take();
    let db = TestDb::migrated().await;
    let store = store(&db.login_url()).await;
    let tenant = db.default_tenant().await.to_string();
    let caller = store.as_user(claims(Some(&tenant)));
    spans::take();

    api::call(&pipeline(), &caller, api::KIND_SCHEMAS, json!({}))
        .await
        .unwrap();

    let span = spans::one("kind_schemas");
    assert_eq!(span.value("surface"), Some("rust"));
    assert_eq!(span.value("outcome"), Some("ok"));
    assert_eq!(span.value("tenant"), Some(tenant.as_str()));
    assert!(span.seconds() > 0.0, "{span:?}");
}

/// A Store that points at nothing: a call that reaches the database fails
/// with `unavailable`.
async fn no_database() -> Store {
    store("postgres://nobody@127.0.0.1:1/none").await
}

/// A request each Operation reads.
fn request(operation: &str) -> Value {
    let id = "0192e5a0-0000-7000-8000-000000000001";
    match operation {
        "add_episode" => json!({
            "scope": "support", "content": "[Jo] left.", "reference_time": "2026-01-01T00:00:00Z"
        }),
        "maintain" => json!({ "scope": "support" }),
        "context" => json!({ "query": "Jo" }),
        "run_queue" | "count_due" | "kind_schemas" => json!({}),
        "get_as_of" => json!({ "target": { "type": "episode", "id": id } }),
        "traverse" => json!({ "node_id": id }),
        "search" => json!({ "text": "Jo" }),
        "citations" => json!({ "version_id": id }),
        "list_node_episodes" => json!({ "node_id": id }),
        "retract_episode" | "erase_episode" => json!({ "episode_id": id }),
        "erase_node" => json!({ "node_id": id }),
        "erase_edge" => json!({ "edge_id": id }),
        "erase_scope" => json!({ "scope": "support" }),
        "register_kind" => json!({ "name": "account", "of": { "type": "node" } }),
        "read_kind" => json!({ "name": "account" }),
        other => panic!("no request for {other}: add one here"),
    }
}

/// Calls the Operation's own function, as a Rust caller does without the
/// registry, and returns its outcome as a span names it.
async fn call_the_function(
    pipeline: &Pipeline,
    caller: &Caller<'_>,
    operation: &str,
    request: &Value,
) -> String {
    fn read<T: serde::de::DeserializeOwned>(request: &Value) -> T {
        serde_json::from_value(request.clone()).unwrap()
    }
    fn outcome<T>(result: Result<T, ApiError>) -> String {
        match result {
            Ok(_) => "ok".to_owned(),
            Err(error) => error.code().as_str().to_owned(),
        }
    }
    let o = request;
    match operation {
        "add_episode" => outcome(api::add_episode(pipeline, caller, &read(o)).await),
        "maintain" => outcome(api::maintain(pipeline, caller, &read(o)).await),
        "context" => outcome(api::context(pipeline, caller, &read(o)).await),
        "run_queue" => outcome(api::run_queue(pipeline, caller, &read(o)).await),
        "count_due" => outcome(api::count_due(caller, &read(o)).await),
        "get_as_of" => outcome(api::get_as_of(caller, &read(o)).await),
        "traverse" => outcome(api::traverse(caller, &read(o)).await),
        "search" => outcome(api::search(pipeline, caller, &read(o)).await),
        "citations" => outcome(api::citations(caller, &read(o)).await),
        "list_node_episodes" => outcome(api::list_node_episodes(caller, &read(o)).await),
        "retract_episode" => outcome(api::retract_episode(caller, &read(o)).await),
        "erase_episode" => outcome(api::erase_episode(caller, &read(o)).await),
        "erase_node" => outcome(api::erase_node(caller, &read(o)).await),
        "erase_edge" => outcome(api::erase_edge(caller, &read(o)).await),
        "erase_scope" => outcome(api::erase_scope(caller, &read(o)).await),
        "register_kind" => outcome(api::register_kind(caller, &read(o)).await),
        "read_kind" => outcome(api::read_kind(caller, &read(o)).await),
        "kind_schemas" => outcome(api::kind_schemas(caller, &read(o)).await),
        other => panic!("no function for {other}: add one here"),
    }
}

/// Every Operation of the registry, by name and by its function, emits its
/// one span. No call here reaches a database.
#[tokio::test]
async fn every_operation_emits_one_span_by_name_and_by_its_function() {
    let store = no_database().await;
    let pipeline = pipeline();
    let tenant = support::tenant().to_string();
    let caller = store.as_user(claims(Some(&tenant)));
    spans::take();
    for operation in api::OPERATIONS {
        let answered = api::call(&pipeline, &caller, operation, request(operation)).await;
        let error = answered.expect_err("there is no database");
        assert_eq!(
            error.code(),
            ErrorCode::Unavailable,
            "{operation}: {error:?}"
        );
        let span = spans::one(operation);
        assert_eq!(span.value("surface"), Some("rust"), "{span:?}");
        assert_eq!(span.value("outcome"), Some("unavailable"), "{span:?}");
        assert_eq!(span.value("tenant"), Some(tenant.as_str()), "{span:?}");
        assert!(span.value("duration").is_some(), "{span:?}");
        assert_eq!(span.target, "gnomon::operation");

        let request = request(operation);
        let outcome = call_the_function(&pipeline, &caller, operation, &request).await;
        let span = spans::one(operation);
        assert_eq!(span.value("outcome"), Some(outcome.as_str()), "{span:?}");
        assert_eq!(span.value("tenant"), Some(tenant.as_str()), "{span:?}");
    }
}

/// A Tenant that no claims in these tests bind.
const ANOTHER: &str = "0192e5a0-0000-7000-8000-0000000000aa";

/// A call that ends before the database runs it has the Tenant its caller's
/// claims bind, whatever Tenant its request names, and none when they bind
/// none: nothing has checked the one it names.
#[tokio::test]
async fn a_call_the_database_did_not_run_has_the_tenant_of_its_claims() {
    let store = no_database().await;
    // A database that takes the connection and never answers.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let silent = self::store(&format!("postgres://nobody@{address}/none")).await;
    let pipeline = pipeline();
    let claimed = support::tenant().to_string();
    spans::take();
    for bound in [Some(claimed.as_str()), None] {
        for surface in [
            Surface::Rust,
            Surface::Http,
            Surface::Mcp,
            Surface::Python,
            Surface::Node,
        ] {
            let caller = store.as_user(claims(bound)).on_surface(surface);
            for operation in api::OPERATIONS {
                let mut request = request(operation);
                request["tenant"] = ANOTHER.into();
                let answered = api::call(&pipeline, &caller, operation, request.clone()).await;
                assert_eq!(answered.unwrap_err().code(), ErrorCode::Unavailable);
                let span = spans::one(operation);
                assert_eq!(span.value("tenant"), bound, "{span:?}");
                assert_eq!(span.value("surface"), Some(surface.as_str()), "{span:?}");

                let outcome = call_the_function(&pipeline, &caller, operation, &request).await;
                assert_eq!(outcome, "unavailable", "{operation}");
                let span = spans::one(operation);
                assert_eq!(span.value("tenant"), bound, "{span:?}");
            }
        }

        // One its caller drops while it connects.
        let caller = silent.as_user(claims(bound));
        let request = json!({ "tenant": ANOTHER });
        let call = api::call(&pipeline, &caller, api::KIND_SCHEMAS, request);
        let dropped = tokio::time::timeout(Duration::from_millis(50), call).await;
        assert!(dropped.is_err(), "{dropped:?}");
        let span = spans::one("kind_schemas");
        assert_eq!(span.value("outcome"), Some("cancelled"), "{span:?}");
        assert_eq!(span.value("tenant"), bound, "{span:?}");
    }
}

/// A Tenant the database refuses is not the one on the span either. One it
/// ran the call in is, though the claims bind none.
#[tokio::test]
async fn a_tenant_the_database_refuses_is_not_on_the_span() {
    spans::take();
    let db = TestDb::migrated().await;
    let store = store(&db.login_url()).await;
    let tenant = db.default_tenant().await.to_string();
    spans::take();
    for bound in [Some(tenant.as_str()), None] {
        let caller = store.as_user(claims(bound));
        let request = json!({ "tenant": ANOTHER });
        let answered = api::call(&pipeline(), &caller, api::KIND_SCHEMAS, request).await;
        assert_eq!(answered.unwrap_err().code(), ErrorCode::TenantMismatch);
        let span = spans::one("kind_schemas");
        assert_eq!(span.value("outcome"), Some("tenant_mismatch"), "{span:?}");
        assert_eq!(span.value("tenant"), bound, "{span:?}");

        let request = json!({ "tenant": tenant });
        api::call(&pipeline(), &caller, api::KIND_SCHEMAS, request)
            .await
            .unwrap();
        let span = spans::one("kind_schemas");
        assert_eq!(span.value("tenant"), Some(tenant.as_str()), "{span:?}");
    }
}

/// A request the Operation's request type refuses never reaches its
/// function, and still has its span.
#[tokio::test]
async fn a_request_that_does_not_read_still_has_its_span() {
    let store = no_database().await;
    let pipeline = pipeline();
    let claimed = support::tenant().to_string();
    let caller = store.as_user(claims(Some(&claimed)));
    spans::take();
    for operation in api::OPERATIONS {
        let request = json!({ "tenant": ANOTHER, "no_such_field": 1 });
        let answered = api::call(&pipeline, &caller, operation, request).await;
        assert_eq!(answered.unwrap_err().code(), ErrorCode::InvalidRequest);
        let span = spans::one(operation);
        assert_eq!(span.value("outcome"), Some("invalid_request"), "{span:?}");
        // The claims' Tenant, not the one the request names.
        assert_eq!(span.value("tenant"), Some(claimed.as_str()), "{span:?}");
    }
}

/// The Tenant of a call that neither names one nor claims one is the one the
/// database ran it in: the default Tenant of a single-tenant deployment.
#[tokio::test]
async fn a_call_that_names_no_tenant_has_the_one_it_ran_in() {
    spans::take();
    let db = TestDb::migrated().await;
    let store = store(&db.login_url()).await;
    let tenant = db.default_tenant().await.to_string();
    let caller = store.as_user(claims(None));
    spans::take();

    api::call(&pipeline(), &caller, api::KIND_SCHEMAS, json!({}))
        .await
        .unwrap();
    let span = spans::one("kind_schemas");
    assert_eq!(span.value("tenant"), Some(tenant.as_str()), "{span:?}");

    // A call that ends before it reaches the database names none.
    let request = json!({ "target": { "type": "episode", "id": tenant }, "known_at": "no time" });
    let answered = api::call(&pipeline(), &caller, api::GET_AS_OF, request).await;
    assert_eq!(answered.unwrap_err().code(), ErrorCode::InvalidRequest);
    let span = spans::one("get_as_of");
    assert_eq!(span.value("tenant"), None, "{span:?}");
}

/// A model that never answers, and one that panics.
struct Stuck {
    panics: bool,
}

impl ModelClient for Stuck {
    fn complete<'a>(&'a self, _: &'a ModelRequest) -> ModelFuture<'a> {
        assert!(!self.panics, "a test model");
        Box::pin(std::future::pending())
    }
}

/// An `add_episode` of a user of the default Tenant, whose model is `model`,
/// which its caller drops after `stop_after`. Returns its span and the
/// Tenant. The call runs in a task of its own, on this test's thread, so a
/// panic ends the call and not the test.
async fn add_episode_with(
    model: Stuck,
    cut_off: Option<std::time::Instant>,
    stop_after: Duration,
) -> (spans::Span, String) {
    spans::take();
    let db = TestDb::migrated().await;
    let tenant = db.default_tenant().await.to_string();
    let url = db.login_url();
    let model = Arc::new(model);
    let pipeline = Pipeline::new(Models::new(model.clone(), model), Ontology::default());
    let call = tokio::spawn(async move {
        let store = store(&url).await;
        let mut caller = store.as_user(claims(None));
        if let Some(at) = cut_off {
            caller = caller.cut_off_at(at);
        }
        let call = api::call(&pipeline, &caller, api::ADD_EPISODE, request("add_episode"));
        let _ = tokio::time::timeout(stop_after, call).await;
    });
    let _ = call.await;
    (spans::one("add_episode"), tenant)
}

/// A call whose future is dropped before it answers has its span all the
/// same, with the time it ran and the Tenant it reached.
#[tokio::test]
async fn a_call_dropped_before_it_answers_is_cancelled() {
    let waited = Duration::from_millis(500);
    let model = Stuck { panics: false };
    let (span, tenant) = add_episode_with(model, None, waited).await;
    assert_eq!(span.value("outcome"), Some("cancelled"), "{span:?}");
    assert_eq!(span.value("tenant"), Some(tenant.as_str()), "{span:?}");
    assert!(span.seconds() >= waited.as_secs_f64(), "{span:?}");
    assert!(span.seconds() < 60.0, "{span:?}");
}

/// A call dropped once its caller's cut-off has passed says what the server
/// answers then; one dropped before it is cancelled.
#[tokio::test]
async fn a_call_dropped_at_its_cut_off_is_unavailable() {
    let now = std::time::Instant::now();
    for (cut_off, outcome) in [
        (now, "unavailable"),
        (now + Duration::from_secs(3600), "cancelled"),
    ] {
        let model = Stuck { panics: false };
        let stop_after = Duration::from_millis(200);
        let (span, _) = add_episode_with(model, Some(cut_off), stop_after).await;
        assert_eq!(span.value("outcome"), Some(outcome), "{span:?}");
    }
}

/// A call that panics has the code a server answers a panic with.
#[tokio::test]
async fn a_call_that_panics_has_the_code_of_the_server_s_answer() {
    let model = Stuck { panics: true };
    let (span, _) = add_episode_with(model, None, Duration::from_secs(60)).await;
    assert_eq!(span.value("outcome"), Some("database"), "{span:?}");
}

/// The Surface is the one the caller says it is on.
#[tokio::test]
async fn the_span_names_the_surface_the_caller_is_on() {
    let store = no_database().await;
    let pipeline = pipeline();
    spans::take();
    for (surface, name) in [
        (Surface::Rust, "rust"),
        (Surface::Http, "http"),
        (Surface::Mcp, "mcp"),
        (Surface::Python, "python"),
        (Surface::Node, "node"),
    ] {
        let caller = store.as_user(claims(None)).on_surface(surface);
        let answered = api::call(&pipeline, &caller, api::KIND_SCHEMAS, json!({})).await;
        assert_eq!(answered.unwrap_err().code(), ErrorCode::Unavailable);
        let span = spans::one("kind_schemas");
        assert_eq!(span.value("surface"), Some(name), "{span:?}");
    }
}
