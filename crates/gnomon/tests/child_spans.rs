//! The spans beneath an Operation's span (#496, ADR-0051): one for each Store
//! transaction, for Search, for Context and its embedding and rerank steps,
//! and for `maintain`. Each has a name, an outcome and a duration, and no
//! text.

#![allow(clippy::unwrap_used)]

#[path = "support/spans.rs"]
mod spans;
mod support;

use std::sync::Arc;
use std::time::Duration;

use gnomon::api::{self, ErrorCode};
use gnomon::embed::{EmbedError, EmbedFuture, Embedded, Embedder, InputKind};
use gnomon::model::{HttpError, ModelClient, ModelFuture, ModelReply, ModelRequest, Models};
use gnomon::pipeline::{
    ContextRequest, Ontology, Pipeline, PipelineError, QueueSettings, Stop, WorkerSettings,
};
use gnomon::rerank::{Ranked, RerankError, RerankFuture, Reranker};
use gnomon::{Caller, Scope, Store, TenantId};
use gnomon_conformance::script::scripted_reply;
use serde_json::{Map, Value, json};
use spans::Span;
use support::TestDb;

/// The conformance suite's scripted chat model.
struct Scripted;

impl ModelClient for Scripted {
    fn complete<'a>(&'a self, request: &'a ModelRequest) -> ModelFuture<'a> {
        let reply = scripted_reply(&request.schema, &request.messages[0].text);
        let reply = ModelReply::new(reply.to_string());
        Box::pin(async move { Ok(reply) })
    }
}

/// An embedder that gives every text the same vector.
struct OneVector;

impl Embedder for OneVector {
    fn max_batch(&self) -> usize {
        100
    }
    fn embed<'a>(&'a self, texts: &'a [String], _: InputKind) -> EmbedFuture<'a> {
        let mut vector = vec![0.0; support::DEFAULT_DIMENSION as usize];
        vector[0] = 1.0;
        let embedded = Embedded {
            vectors: vec![vector; texts.len()],
            usage: None,
        };
        Box::pin(async move { Ok(embedded) })
    }
}

/// A reranker that keeps the order it was given.
struct Keep;

impl Reranker for Keep {
    fn rerank<'a>(&'a self, _: &'a str, documents: &'a [String]) -> RerankFuture<'a> {
        let results = (0..documents.len())
            .map(|index| Ranked { index, score: 0.0 })
            .collect();
        Box::pin(async move { Ok(results) })
    }
}

fn pipeline() -> Pipeline {
    let model = Arc::new(Scripted);
    Pipeline::new(Models::new(model.clone(), model), Ontology::default())
}

async fn store(db: &TestDb) -> Store {
    Store::connect(&db.login_url(), &support::connect_options())
        .await
        .unwrap()
}

/// A user of Scope `support` in `tenant`.
fn user<'a>(store: &'a Store, tenant: &str) -> Caller<'a> {
    let claims = json!({
        "role": "authenticated",
        "sub": "jo",
        "app_metadata": { "scopes": ["support"], "tenant_id": tenant }
    });
    let claims: Map<String, Value> = claims.as_object().unwrap().clone();
    store.as_user(claims)
}

fn episode() -> Value {
    json!({
        "scope": "support",
        "content": "[Ada] told [Babbage] a secret.",
        "reference_time": "2026-01-01T00:00:00Z"
    })
}

/// A database that holds what one Episode says, and the Store and Tenant to
/// read it with. The spans of what made it are taken.
async fn told() -> (TestDb, Store, String) {
    spans::take();
    let db = TestDb::migrated().await;
    let store = store(&db).await;
    let tenant = db.default_tenant().await.to_string();
    let caller = user(&store, &tenant);
    api::call(&pipeline(), &caller, api::ADD_EPISODE, episode())
        .await
        .unwrap();
    spans::take();
    (db, store, tenant)
}

/// Each span's name and the name of the span it is a child of, in the order
/// they opened.
fn tree(spans: &[Span]) -> Vec<(&str, Option<&str>)> {
    spans.iter().map(|s| (s.name, s.parent)).collect()
}

/// Every span below an Operation's has an outcome, a duration and no text.
#[track_caller]
fn assert_complete(spans: &[Span]) {
    for span in spans {
        assert!(
            span.value("outcome")
                .or(span.value("gnomon.outcome"))
                .is_some(),
            "{span:?}"
        );
        assert!(
            span.value("duration")
                .or(span.value("gnomon.duration"))
                .is_some(),
            "{span:?}"
        );
        assert!(!format!("{span:?}").contains("secret"), "{span:?}");
    }
}

#[tokio::test]
async fn context_shows_where_its_time_went() {
    let (_db, store, tenant) = told().await;
    let pipeline = pipeline()
        .with_embedder(Arc::new(OneVector))
        .with_reranker(Arc::new(Keep));

    let request = json!({ "query": "Ada Babbage" });
    api::call(&pipeline, &user(&store, &tenant), api::CONTEXT, request)
        .await
        .unwrap();

    let spans = spans::take();
    assert_eq!(
        tree(&spans),
        [
            ("context", None),
            ("pipeline.context", Some("context")),
            // The Tenant is checked before a model call is charged to it.
            ("store.transaction", Some("pipeline.context")),
            ("pipeline.embed_query", Some("pipeline.context")),
            ("embeddings", Some("pipeline.embed_query")),
            // The Search and the reads of what it found.
            ("store.transaction", Some("pipeline.context")),
            ("store.search", Some("store.transaction")),
            ("pipeline.rerank", Some("pipeline.context")),
            ("rerank", Some("pipeline.rerank")),
        ],
        "{spans:#?}"
    );
    assert_complete(&spans);
    for span in &spans {
        let outcome = span.value("outcome").or(span.value("gnomon.outcome"));
        assert_eq!(outcome, Some("ok"), "{span:?}");
    }
}

#[tokio::test]
async fn maintain_shows_where_its_time_went() {
    let (_db, store, tenant) = told().await;
    let pipeline = pipeline().with_embedder(Arc::new(OneVector));

    let request = json!({ "scope": "support" });
    api::call(&pipeline, &user(&store, &tenant), api::MAINTAIN, request)
        .await
        .unwrap();

    let spans = spans::take();
    assert_eq!(
        tree(&spans)[..3],
        [
            ("maintain", None),
            ("pipeline.maintain", Some("maintain")),
            // The caller must be able to write the Scope.
            ("store.transaction", Some("pipeline.maintain")),
        ],
        "{spans:#?}"
    );
    // Every Store call and model attempt of the run is under it.
    for span in &spans[2..] {
        assert_eq!(span.parent, Some("pipeline.maintain"), "{spans:#?}");
    }
    for name in [
        "store.read_scope_summaries",
        "store.list_gaps",
        "chat",
        "embeddings",
    ] {
        assert!(spans.iter().any(|s| s.name == name), "{name}: {spans:#?}");
    }
    assert_complete(&spans);
    for span in &spans {
        let outcome = span.value("outcome").or(span.value("gnomon.outcome"));
        assert_eq!(outcome, Some("ok"), "{span:?}");
    }
}

/// The outcome of each span named `name`, in the order they opened.
fn outcomes<'a>(spans: &'a [Span], name: &str) -> Vec<&'a str> {
    let named = spans.iter().filter(|s| s.name == name);
    named.map(|s| s.value("outcome").unwrap()).collect()
}

#[tokio::test]
async fn a_single_call_has_one_span_named_for_it_with_how_it_ended() {
    let (db, store, tenant) = told().await;
    let tenant = TenantId(tenant.parse().unwrap());
    let caller = user(&store, &tenant.0.to_string());
    let scope = Scope::new("support");

    caller.erasure_count(tenant, &scope).await.unwrap();
    // A Scope the caller cannot write.
    let billing = Scope::new("billing");
    let refused = caller.reset_gap_failures(tenant, &billing, None).await;
    assert_eq!(refused.unwrap_err().code(), ErrorCode::InvalidWrite);

    let spans = spans::take();
    assert_eq!(
        tree(&spans),
        [
            ("store.erasure_count", None),
            ("store.reset_gap_failures", None),
        ],
        "{spans:#?}"
    );
    assert_eq!(outcomes(&spans, "store.erasure_count"), ["ok"]);
    assert_eq!(
        outcomes(&spans, "store.reset_gap_failures"),
        ["invalid_write"]
    );
    for span in &spans {
        assert_eq!(span.target, "gnomon::store");
        assert!(span.seconds() > 0.0, "{span:?}");
    }
    drop(db);
}

/// A Store that points at nothing, which every call finds `unavailable`.
async fn no_database() -> Store {
    let url = "postgres://nobody@127.0.0.1:1/none";
    Store::connect(url, &support::connect_options())
        .await
        .unwrap()
}

#[tokio::test]
async fn a_call_that_never_reaches_a_transaction_still_has_its_span() {
    let store = no_database().await;
    let caller = user(&store, &support::tenant().to_string());
    spans::take();

    let error = caller.count_due(None).await.unwrap_err();
    assert_eq!(error.code(), ErrorCode::Unavailable);
    let error = caller.transaction(None).await.unwrap_err();
    assert_eq!(error.code(), ErrorCode::Unavailable);
    let request = ContextRequest::new("Ada", 100);
    let error = pipeline().context(&caller, request).await.unwrap_err();
    assert!(matches!(error, PipelineError::Store(_)), "{error:?}");

    let spans = spans::take();
    assert_eq!(outcomes(&spans, "store.count_due"), ["unavailable"]);
    assert_eq!(
        outcomes(&spans, "store.transaction"),
        ["unavailable", "unavailable"]
    );
    assert_eq!(outcomes(&spans, "pipeline.context"), ["unavailable"]);
}

#[tokio::test]
async fn a_transaction_says_whether_it_ended_well() {
    let (db, store, tenant) = told().await;
    let caller = user(&store, &tenant);
    let scope = Scope::new("support");
    let outcome = || {
        let spans = spans::take();
        let found = outcomes(&spans, "store.transaction");
        assert_eq!(found.len(), 1, "{spans:#?}");
        found[0].to_owned()
    };

    let mut tx = caller.transaction(None).await.unwrap();
    tx.erasure_count(&scope).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(outcome(), "ok");

    let mut tx = caller.transaction(None).await.unwrap();
    tx.erasure_count(&scope).await.unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(outcome(), "ok");

    // Dropped with nothing unanswered: it saved nothing.
    drop(caller.transaction(None).await.unwrap());
    assert_eq!(outcome(), "rolled_back");

    // A call in it failed, whichever way it then ends.
    let billing = Scope::new("billing");
    let mut tx = caller.transaction(None).await.unwrap();
    let refused = tx.reset_gap_failures(&billing, None).await;
    assert_eq!(refused.unwrap_err().code(), ErrorCode::InvalidWrite);
    let error = tx.commit().await.unwrap_err();
    assert_eq!(error.code(), ErrorCode::RolledBack);
    assert_eq!(outcome(), "rolled_back");

    let mut tx = caller.transaction(None).await.unwrap();
    let refused = tx.reset_gap_failures(&billing, None).await;
    assert_eq!(refused.unwrap_err().code(), ErrorCode::InvalidWrite);
    tx.rollback().await.unwrap();
    assert_eq!(outcome(), "rolled_back");
    drop(db);
}

/// Holds `gnomon.gap_failure`, which `read_gap_failures` reads, until it is
/// dropped, so that a call that reads it waits.
async fn hold_gap_failures(db: &TestDb) -> tokio_postgres::Client {
    let admin = db.admin().await;
    admin
        .batch_execute("begin; lock table gnomon.gap_failure")
        .await
        .unwrap();
    admin
}

#[tokio::test]
async fn what_is_dropped_while_the_database_has_not_answered_is_cancelled() {
    let (db, store, tenant) = told().await;
    let caller = user(&store, &tenant);
    let scope = Scope::new("support");
    let held = hold_gap_failures(&db).await;
    let waited = Duration::from_millis(500);
    spans::take();

    let call = caller.read_gap_failures(None, &scope);
    tokio::time::timeout(waited, call).await.unwrap_err();
    let mut tx = caller.transaction(None).await.unwrap();
    let call = tx.read_gap_failures(&scope);
    tokio::time::timeout(waited, call).await.unwrap_err();
    drop(tx);

    let spans = spans::take();
    assert_eq!(outcomes(&spans, "store.read_gap_failures"), ["cancelled"]);
    assert_eq!(outcomes(&spans, "store.transaction"), ["cancelled"]);
    for span in &spans {
        assert!(span.seconds() >= waited.as_secs_f64(), "{span:?}");
    }
    drop(held);
}

/// A reranker that answers `answer`, or never answers.
struct Answers(Option<RerankError>);

impl Reranker for Answers {
    fn rerank<'a>(&'a self, _: &'a str, _: &'a [String]) -> RerankFuture<'a> {
        Box::pin(async move {
            match &self.0 {
                Some(error) => Err(error.clone()),
                None => std::future::pending().await,
            }
        })
    }
}

/// An embedder whose every call ends so.
struct Embeds(Result<usize, EmbedError>);

impl Embedder for Embeds {
    fn max_batch(&self) -> usize {
        100
    }
    fn embed<'a>(&'a self, _: &'a [String], _: InputKind) -> EmbedFuture<'a> {
        let vector = vec![1.0; support::DEFAULT_DIMENSION as usize];
        let embedded = self.0.clone().map(|count| Embedded {
            vectors: vec![vector; count],
            usage: None,
        });
        Box::pin(async move { embedded })
    }
}

#[tokio::test]
async fn a_model_step_of_context_that_failed_says_so() {
    let (_db, store, tenant) = told().await;
    let timeout = HttpError::Timeout {
        reason: "a secret".to_owned(),
    };
    let status = EmbedError::Status {
        status: 503,
        code: None,
        retry_after: None,
    };
    for (embeds, embedded, rerank, reranked) in [
        (
            Err(status),
            "embedder.status",
            RerankError::QueryTooLong,
            "reranker.query_too_long",
        ),
        (
            Ok(2),
            "embedder.unexpected_response",
            RerankError::Http(timeout),
            "timeout",
        ),
    ] {
        let pipeline = pipeline()
            .with_embedder(Arc::new(Embeds(embeds)))
            .with_reranker(Arc::new(Answers(Some(rerank))));
        let request = json!({ "query": "Ada Babbage" });

        api::call(&pipeline, &user(&store, &tenant), api::CONTEXT, request)
            .await
            .unwrap();

        let spans = spans::take();
        assert_eq!(outcomes(&spans, "pipeline.embed_query"), [embedded]);
        assert_eq!(outcomes(&spans, "pipeline.rerank"), [reranked]);
        // Context went on without them.
        assert_eq!(outcomes(&spans, "pipeline.context"), ["ok"]);
        assert_complete(&spans);
    }
}

/// The server drops a call at its request deadline, and the caller says when.
#[tokio::test]
async fn a_step_dropped_with_its_operation_says_what_it_does() {
    let (_db, store, tenant) = told().await;
    let pipeline = pipeline().with_reranker(Arc::new(Answers(None)));
    let waited = Duration::from_millis(1500);
    for (deadline, outcome) in [
        (Some(Duration::from_secs(1)), "unavailable"),
        (Some(Duration::from_secs(3600)), "cancelled"),
    ] {
        let mut caller = user(&store, &tenant);
        if let Some(deadline) = deadline {
            caller = caller.cut_off_at(std::time::Instant::now() + deadline);
        }
        let request = json!({ "query": "Ada Babbage" });

        let call = api::call(&pipeline, &caller, api::CONTEXT, request);
        tokio::time::timeout(waited, call).await.unwrap_err();

        let spans = spans::take();
        for name in ["context", "pipeline.context", "pipeline.rerank"] {
            assert_eq!(outcomes(&spans, name), [outcome], "{name}: {spans:#?}");
        }
    }
}

/// A chat model that never answers.
struct Hangs;

impl ModelClient for Hangs {
    fn complete<'a>(&'a self, _: &'a ModelRequest) -> ModelFuture<'a> {
        Box::pin(std::future::pending())
    }
}

/// `maintain` ends at a deadline of its own, not at the server's: the
/// request's, or the lease of a run the queue claimed.
#[tokio::test]
async fn a_maintain_run_past_its_deadline_says_so_down_to_the_attempt() {
    let (_db, store, tenant) = told().await;
    let model = Arc::new(Hangs);
    let limit = Duration::from_secs(1);
    let pipeline = Pipeline::new(Models::new(model.clone(), model), Ontology::default())
        .with_queue(QueueSettings {
            maintain_every: Some(Duration::from_secs(3600)),
            maintain_lease: limit,
            ..QueueSettings::default()
        });
    let cut_off = |spans: &[Span]| {
        assert_eq!(outcomes(spans, "pipeline.maintain"), ["unavailable"]);
        let chats: Vec<_> = spans.iter().filter(|s| s.name == "chat").collect();
        assert_eq!(chats.len(), 1, "{spans:#?}");
        assert_eq!(chats[0].value("gnomon.outcome"), Some("timeout"));
        assert_eq!(chats[0].value("error.type"), Some("timeout"));
        assert_complete(spans);
    };

    let request = json!({ "scope": "support", "deadline_ms": 1000 });
    let run = api::call(&pipeline, &user(&store, &tenant), api::MAINTAIN, request).await;

    assert_eq!(run.unwrap_err().code(), ErrorCode::Unavailable);
    let spans = spans::take();
    assert_eq!(outcomes(&spans, "maintain"), ["unavailable"]);
    cut_off(&spans);

    let tenant = TenantId(tenant.parse().unwrap());
    let worker = store.as_worker(tenant, Scope::new("support"), None);
    let ran = api::call(&pipeline, &worker, api::RUN_QUEUE, json!({})).await;

    assert_eq!(ran.unwrap()["maintained"], 1);
    cut_off(&spans::take());
}

#[tokio::test]
async fn a_maintain_run_that_is_refused_has_the_code_of_the_refusal() {
    let (_db, store, tenant) = told().await;
    let request = json!({ "scope": "billing" });

    let answered = api::call(&pipeline(), &user(&store, &tenant), api::MAINTAIN, request).await;

    assert_eq!(answered.unwrap_err().code(), ErrorCode::InvalidWrite);
    let spans = spans::take();
    assert_eq!(outcomes(&spans, "pipeline.maintain"), ["invalid_write"]);
}

#[tokio::test]
async fn a_call_run_again_after_a_conflict_has_a_span_for_each_run() {
    let (db, store, tenant) = told().await;
    // The first delete from `gnomon.gap_failure` fails as a concurrent write
    // would. A sequence keeps its count when the transaction rolls back.
    db.admin()
        .await
        .batch_execute(
            "create sequence public.deletes;
             grant usage on sequence public.deletes to public;
             create function public.conflict_once() returns trigger language plpgsql as $$
             begin
               if nextval('public.deletes') = 1 then
                 raise exception using errcode = 'serialization_failure';
               end if;
               return null;
             end $$;
             create trigger conflict_once before delete on gnomon.gap_failure
               for each statement execute function public.conflict_once()",
        )
        .await
        .unwrap();
    let caller = user(&store, &tenant);
    spans::take();

    let scope = Scope::new("support");
    caller.reset_gap_failures(None, &scope, None).await.unwrap();

    let spans = spans::take();
    assert_eq!(
        outcomes(&spans, "store.reset_gap_failures"),
        ["conflict", "ok"]
    );
}

#[tokio::test]
async fn a_transaction_dropped_by_a_panic_says_what_its_operation_would() {
    let (_db, store, tenant) = told().await;
    // A task of this test's runtime runs on this test's thread, so its span
    // is this test's, and a panic ends the task and not the test.
    let task = tokio::spawn(async move {
        let caller = user(&store, &tenant);
        let _tx = caller.transaction(None).await.unwrap();
        panic!("the holder broke");
    });
    let panicked: Result<(), _> = task.await;

    assert!(panicked.unwrap_err().is_panic());
    let spans = spans::take();
    assert_eq!(outcomes(&spans, "store.transaction"), ["database"]);
}

/// A Pipeline whose queue also makes the Scope due for `maintain`, so that a
/// poll makes every Store call it can.
fn queue_pipeline() -> Pipeline {
    pipeline().with_queue(QueueSettings {
        maintain_every: Some(Duration::from_secs(3600)),
        ..QueueSettings::default()
    })
}

#[tokio::test]
async fn an_idle_poll_of_the_queue_opens_no_span() {
    let (_db, store, tenant) = told().await;
    let tenant = TenantId(tenant.parse().unwrap());
    let worker = store.as_worker(tenant, Scope::new("support"), None);
    let pipeline = queue_pipeline();
    let run_queue = || api::call(&pipeline, &worker, api::RUN_QUEUE, json!({}));
    let first = run_queue().await.unwrap();
    assert_eq!(first["maintained"], 1, "{first}");
    spans::take();

    let idle = run_queue().await.unwrap();

    let ran = (&idle["stages"], &idle["maintained"], &idle["stopped"]);
    assert_eq!(ran, (&json!(0), &json!(0), &json!("empty")), "{idle}");
    let spans = spans::take();
    assert_eq!(tree(&spans), [("run_queue", None)], "{spans:#?}");

    // The server's worker polls with no Operation around it.
    let settings = WorkerSettings {
        poll_interval: Duration::from_millis(10),
        ..WorkerSettings::default()
    };
    let stop = Stop::new();
    let (report, ()) = tokio::join!(pipeline.work(&worker, tenant, &settings, &stop), async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        stop.stop();
    });
    assert_eq!((report.stages, report.maintained, report.errors), (0, 0, 0));
    let spans = spans::take();
    assert_eq!(tree(&spans), [], "{spans:#?}");
}

/// A server's worker polls before any call comes in. tracing asks a callsite
/// once, the first time it is reached, whether anything takes its spans, so
/// this test makes the poll the first thing its process does.
#[tokio::test]
async fn a_poll_before_any_call_leaves_the_calls_after_it_their_spans() {
    spans::take();
    let db = TestDb::migrated().await;
    let store = store(&db).await;
    let tenant = db.default_tenant().await;
    let worker = store.as_worker(tenant, Scope::new("support"), None);
    let idle = api::call(&pipeline(), &worker, api::RUN_QUEUE, json!({})).await;
    assert_eq!(idle.unwrap()["stopped"], "empty");
    assert_eq!(tree(&spans::take()), [("run_queue", None)]);

    let caller = user(&store, &tenant.to_string());
    let request = json!({ "query": "Ada Babbage" });
    api::call(&pipeline(), &caller, api::CONTEXT, request)
        .await
        .unwrap();

    let spans = spans::take();
    assert_eq!(outcomes(&spans, "store.transaction"), ["ok"]);
    let due = api::call(&pipeline(), &worker, api::COUNT_DUE, json!({})).await;
    due.unwrap();
    assert_eq!(outcomes(&spans::take(), "store.count_due"), ["ok"]);
}

#[tokio::test]
async fn what_a_poll_of_the_queue_claims_has_its_spans() {
    let (_db, store, tenant) = told().await;
    let mut queued = episode();
    queued["wait"] = json!(false);
    let caller = user(&store, &tenant);
    api::call(&pipeline(), &caller, api::ADD_EPISODE, queued)
        .await
        .unwrap();
    let tenant = TenantId(tenant.parse().unwrap());
    let worker = store.as_worker(tenant, Scope::new("support"), None);
    spans::take();

    let ran = api::call(&queue_pipeline(), &worker, api::RUN_QUEUE, json!({})).await;

    let ran = ran.unwrap();
    assert!(ran["succeeded"].as_u64().unwrap() > 0, "{ran}");
    assert_eq!(ran["maintained"], 1, "{ran}");
    let spans = spans::take();
    let under = |parent, name| tree(&spans).contains(&(name, Some(parent)));
    // The stages' work, the `maintain` run and the record of how it ended.
    assert!(under("run_queue", "store.transaction"), "{spans:#?}");
    assert!(under("run_queue", "chat"), "{spans:#?}");
    assert!(under("run_queue", "pipeline.maintain"), "{spans:#?}");
    assert!(under("pipeline.maintain", "store.list_gaps"), "{spans:#?}");
    assert!(under("run_queue", "store.finish_maintain"), "{spans:#?}");
    // The poll's own calls have none, whatever they found.
    for name in [
        "store.schedule_maintain",
        "store.claim_stage",
        "store.claim_maintain",
        "store.count_due",
    ] {
        assert!(outcomes(&spans, name).is_empty(), "{name}: {spans:#?}");
    }
    assert_complete(&spans);
}
