//! The span of each attempt at a chat model, an embedder or a reranker (#497,
//! ADR-0051): the model's configured name, the attempt's number, its outcome
//! and its duration, and no text.

#![allow(clippy::unwrap_used)]

#[path = "support/spans.rs"]
mod spans;
mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use gnomon::api;
use gnomon::config::Config;
use gnomon::embed::{EmbedError, EmbedFuture, Embedded, Embedder, InputKind};
use gnomon::model::{
    AttemptBudget, Call, ChatRequest, HttpError, ModelClient, ModelError, ModelFuture, ModelReply,
    ModelRequest, Models,
};
use gnomon::pipeline::{Ontology, Pipeline, Timing};
use gnomon::rerank::{RerankError, RerankFuture, Reranker};
use gnomon::{Caller, Store};
use gnomon_conformance::script::scripted_reply;
use serde_json::{Map, Value, json};
use spans::Span;
use support::TestDb;

/// The attempt spans of the calls since [`spans::take`].
fn attempts() -> Vec<Span> {
    let mut spans = spans::take();
    spans.retain(|span| span.target == "gnomon::model_call");
    spans
}

/// The value of each span's field `name`.
fn each<'a>(spans: &'a [Span], name: &str) -> Vec<Option<&'a str>> {
    spans.iter().map(|span| span.value(name)).collect()
}

/// Answers each call with the next of `replies`.
struct Script {
    replies: Vec<Result<&'static str, ModelError>>,
    next: AtomicU32,
}

impl Script {
    fn models(replies: Vec<Result<&'static str, ModelError>>) -> Models {
        let script = Arc::new(Script {
            replies,
            next: AtomicU32::new(0),
        });
        Models::new(script.clone(), script).with_budget(AttemptBudget {
            retries: 3,
            first_wait: Duration::ZERO,
            longest_wait: Duration::ZERO,
        })
    }
}

impl ModelClient for Script {
    fn complete<'a>(&'a self, _: &'a ModelRequest) -> ModelFuture<'a> {
        let next = self.next.fetch_add(1, Ordering::Relaxed) as usize;
        let reply = self.replies[next].clone().map(ModelReply::new);
        Box::pin(async move { reply })
    }
}

fn status(status: u16) -> ModelError {
    ModelError::Status {
        status,
        code: None,
        retry_after: None,
    }
}

async fn call(models: &Models) -> Result<Value, ModelError> {
    let schema = json!({
        "type": "object",
        "properties": { "answer": { "type": "string" } },
        "required": ["answer"],
        "additionalProperties": false
    });
    let request = ChatRequest::new("a secret instruction", "a secret Episode", schema);
    models.call(Call::MentionExtraction, request).await
}

#[tokio::test]
async fn a_model_that_fails_twice_and_then_answers_has_three_attempt_spans() {
    spans::take();
    let models = Script::models(vec![
        Err(status(503)),
        Err(status(429)),
        Ok(r#"{"answer": "a secret reply"}"#),
    ]);

    call(&models).await.unwrap();

    let spans = attempts();
    assert_eq!(spans.len(), 3, "{spans:#?}");
    for span in &spans {
        assert_eq!(span.name, "chat", "{span:?}");
        assert_eq!(span.value("otel.name"), Some("chat main"));
        assert_eq!(span.value("otel.kind"), Some("client"));
        assert_eq!(span.value("gen_ai.operation.name"), Some("chat"));
        assert_eq!(span.value("gen_ai.provider.name"), Some("_OTHER"));
        assert_eq!(span.value("gen_ai.request.model"), Some("main"));
        let seconds: f64 = span.value("gnomon.duration").unwrap().parse().unwrap();
        assert!(seconds >= 0.0, "{span:?}");
        assert!(!format!("{span:?}").contains("secret"), "{span:?}");
    }
    assert_eq!(
        each(&spans, "gnomon.model.attempt"),
        [Some("1"), Some("2"), Some("3")]
    );
    assert_eq!(
        each(&spans, "gnomon.outcome"),
        [Some("model.status"), Some("model.status"), Some("ok")]
    );
    assert_eq!(
        each(&spans, "error.type"),
        [Some("model.status"), Some("model.status"), None]
    );
    assert_eq!(
        each(&spans, "otel.status_code"),
        [Some("ERROR"), Some("ERROR"), None]
    );
}

/// The conformance suite's scripted chat model.
struct Scripted;

impl ModelClient for Scripted {
    fn complete<'a>(&'a self, request: &'a ModelRequest) -> ModelFuture<'a> {
        let reply = scripted_reply(&request.schema, &request.messages[0].text);
        let reply = ModelReply::new(reply.to_string());
        Box::pin(async move { Ok(reply) })
    }
}

/// An embedder of the application's own that fails its first call for
/// documents.
#[derive(Default)]
struct Flaky {
    documents: AtomicU32,
}

impl Embedder for Flaky {
    fn max_batch(&self) -> usize {
        100
    }
    fn model_name(&self) -> String {
        "embed-1".to_owned()
    }
    fn provider_name(&self) -> &'static str {
        "openai"
    }
    fn embed<'a>(&'a self, texts: &'a [String], kind: InputKind) -> EmbedFuture<'a> {
        let fail =
            kind == InputKind::Document && self.documents.fetch_add(1, Ordering::Relaxed) == 0;
        Box::pin(async move {
            if fail {
                return Err(EmbedError::Status {
                    status: 503,
                    code: None,
                    retry_after: None,
                });
            }
            let mut vector = vec![0.0; support::DEFAULT_DIMENSION as usize];
            vector[0] = 1.0;
            Ok(Embedded {
                vectors: vec![vector; texts.len()],
                usage: None,
            })
        })
    }
}

/// A reranker whose every call ends in `error`, or never ends.
struct Failing(Option<RerankError>);

impl Reranker for Failing {
    fn model_name(&self) -> String {
        "rank-1".to_owned()
    }
    fn provider_name(&self) -> &'static str {
        "cohere"
    }
    fn rerank<'a>(&'a self, _: &'a str, _: &'a [String]) -> RerankFuture<'a> {
        Box::pin(async move {
            match &self.0 {
                Some(error) => Err(error.clone()),
                None => std::future::pending().await,
            }
        })
    }
}

fn pipeline(chat: Arc<dyn ModelClient>) -> Pipeline {
    Pipeline::new(Models::new(chat.clone(), chat), Ontology::default())
}

const NO_WAIT: AttemptBudget = AttemptBudget {
    retries: 3,
    first_wait: Duration::ZERO,
    longest_wait: Duration::ZERO,
};

async fn store(db: &TestDb) -> Store {
    Store::connect(&db.login_url(), &support::connect_options())
        .await
        .unwrap()
}

/// A user of Scope `support`.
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

/// The attempt spans named `name`, each a child of the span `parent`: the
/// Operation's, or in Context that of its step.
fn of<'a>(spans: &'a [Span], name: &str, parent: &str) -> Vec<&'a Span> {
    let found: Vec<&Span> = spans.iter().filter(|span| span.name == name).collect();
    for span in &found {
        assert_eq!(span.parent, Some(parent), "{span:?}");
        assert!(!format!("{span:?}").contains("secret"), "{span:?}");
    }
    found
}

fn outcomes<'a>(spans: &[&'a Span]) -> Vec<(Option<&'a str>, Option<&'a str>)> {
    spans
        .iter()
        .map(|s| (s.value("gnomon.model.attempt"), s.value("gnomon.outcome")))
        .collect()
}

#[tokio::test]
async fn each_call_of_the_pipeline_has_its_attempt_spans_under_the_operation() {
    spans::take();
    let db = TestDb::migrated().await;
    let store = store(&db).await;
    let caller = user(&store, &db.default_tenant().await.to_string());
    let reranker = Failing(Some(RerankError::Http(HttpError::Status {
        status: 503,
        code: None,
        retry_after: None,
    })));
    let pipeline = pipeline(Arc::new(Scripted))
        .with_embedder(Arc::new(Flaky::default()))
        .with_reranker(Arc::new(reranker))
        .with_embed_budget(NO_WAIT);
    spans::take();

    api::call(&pipeline, &caller, api::ADD_EPISODE, episode())
        .await
        .unwrap();
    let added = spans::take();
    api::call(&pipeline, &caller, api::CONTEXT, json!({ "query": "Ada" }))
        .await
        .unwrap();
    let read = spans::take();

    assert!(!of(&added, "chat", "add_episode").is_empty(), "{added:#?}");
    let embeddings = of(&added, "embeddings", "add_episode");
    for span in &embeddings {
        assert_eq!(span.value("gen_ai.request.model"), Some("embed-1"));
        assert_eq!(span.value("gen_ai.provider.name"), Some("openai"));
    }
    // The Passage as a document, sent twice, then the names as queries, and
    // the other documents.
    assert_eq!(
        outcomes(&embeddings),
        [
            (Some("1"), Some("embedder.status")),
            (Some("2"), Some("ok")),
            (Some("1"), Some("ok")),
            (Some("1"), Some("ok")),
        ]
    );
    assert_eq!(
        outcomes(&of(&read, "embeddings", "pipeline.embed_query")),
        [(Some("1"), Some("ok"))]
    );
    let reranks = of(&read, "rerank", "pipeline.rerank");
    assert_eq!(
        outcomes(&reranks),
        [(Some("1"), Some("reranker.status"))],
        "{read:#?}"
    );
    assert_eq!(reranks[0].value("otel.name"), Some("rerank rank-1"));
    assert_eq!(reranks[0].value("gen_ai.operation.name"), Some("rerank"));
    assert_eq!(reranks[0].value("gen_ai.provider.name"), Some("cohere"));
}

/// Never answers.
struct Silent;

impl ModelClient for Silent {
    fn complete<'a>(&'a self, _: &'a ModelRequest) -> ModelFuture<'a> {
        Box::pin(std::future::pending())
    }
}

#[tokio::test]
async fn an_attempt_the_stage_deadline_cuts_off_has_timed_out() {
    spans::take();
    let db = TestDb::migrated().await;
    let store = store(&db).await;
    let caller = user(&store, &db.default_tenant().await.to_string());
    let pipeline = pipeline(Arc::new(Silent)).with_timing(Timing {
        stage_deadline: Duration::from_millis(300),
        ..Timing::default()
    });
    spans::take();

    api::call(&pipeline, &caller, api::ADD_EPISODE, episode())
        .await
        .unwrap();

    let spans = spans::take();
    let chats = of(&spans, "chat", "add_episode");
    assert_eq!(outcomes(&chats), [(Some("1"), Some("timeout"))]);
    assert_eq!(chats[0].value("error.type"), Some("timeout"));
}

/// The server drops a call at its request deadline, and the caller says when.
#[tokio::test]
async fn an_attempt_dropped_with_its_operation_has_timed_out_only_past_its_deadline() {
    spans::take();
    let db = TestDb::migrated().await;
    let store = store(&db).await;
    let tenant = db.default_tenant().await.to_string();
    let pipeline = pipeline(Arc::new(Scripted)).with_reranker(Arc::new(Failing(None)));
    api::call(
        &pipeline,
        &user(&store, &tenant),
        api::ADD_EPISODE,
        episode(),
    )
    .await
    .unwrap();

    for (deadline, outcome) in [
        (Some(2), "timeout"),
        (Some(3600), "cancelled"),
        (None, "cancelled"),
    ] {
        let mut caller = user(&store, &tenant);
        if let Some(seconds) = deadline {
            caller = caller.cut_off_at(std::time::Instant::now() + Duration::from_secs(seconds));
        }
        spans::take();

        let call = api::call(&pipeline, &caller, api::CONTEXT, json!({ "query": "Ada" }));
        let dropped = tokio::time::timeout(Duration::from_millis(2500), call).await;

        dropped.unwrap_err();
        let spans = spans::take();
        let reranks = of(&spans, "rerank", "pipeline.rerank");
        assert_eq!(
            outcomes(&reranks),
            [(Some("1"), Some(outcome))],
            "{deadline:?}"
        );
        let failed = (outcome == "timeout").then_some("timeout");
        assert_eq!(reranks[0].value("error.type"), failed);
    }
}

/// A reply that does not fit is a call of its own, so its repair's attempts
/// count from 1 again.
#[tokio::test]
async fn a_repair_counts_its_attempts_from_one() {
    spans::take();
    let models = Script::models(vec![
        Err(status(503)),
        Ok("not the schema"),
        Ok(r#"{"answer": "yes"}"#),
    ]);

    call(&models).await.unwrap();

    assert_eq!(
        each(&attempts(), "gnomon.model.attempt"),
        [Some("1"), Some("2"), Some("1")]
    );
}

/// A client that panics.
struct Panics;

impl ModelClient for Panics {
    fn complete<'a>(&'a self, _: &'a ModelRequest) -> ModelFuture<'a> {
        Box::pin(async { panic!("the client broke") })
    }
}

#[tokio::test]
async fn an_attempt_that_panics_says_what_its_operation_would() {
    spans::take();
    let client = Arc::new(Panics);
    let models = Models::new(client.clone(), client);

    let failed = tokio::spawn(async move { call(&models).await }).await;

    assert!(failed.unwrap_err().is_panic());
    let spans = attempts();
    assert_eq!(each(&spans, "gnomon.outcome"), [Some("database")]);
    assert_eq!(each(&spans, "error.type"), [Some("database")]);
}

/// The chat models of a configuration whose main model is at `url`.
fn configured(url: &str, adapter: &str) -> Models {
    let model = json!({
        "adapter": adapter,
        "base_url": url,
        "model": "vendor/model-1",
        "max_output_tokens": 100
    });
    let config = json!({"models": {
        "request_timeout_seconds": 1, "main": model, "small": model
    }});
    let config = Config::from_value(config, []).unwrap();
    Models::from_config(&config.models, |_| None)
        .unwrap()
        .with_budget(AttemptBudget {
            retries: 0,
            ..NO_WAIT
        })
}

#[tokio::test]
async fn a_configured_model_is_named_and_its_request_timeout_is_a_timeout() {
    // It accepts no connection, so no response ever comes.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let silent = format!("http://{}", listener.local_addr().unwrap());
    spans::take();

    for adapter in ["openai", "anthropic"] {
        let failed = call(&configured(&silent, adapter)).await;

        assert!(
            matches!(failed, Err(ModelError::Timeout { .. })),
            "{failed:?}"
        );
        let spans = attempts();
        assert_eq!(each(&spans, "gnomon.outcome"), [Some("timeout")]);
        assert_eq!(each(&spans, "error.type"), [Some("timeout")]);
        assert_eq!(each(&spans, "gen_ai.provider.name"), [Some(adapter)]);
        assert_eq!(
            each(&spans, "gen_ai.request.model"),
            [Some("vendor/model-1")]
        );
    }
}

/// An embedder that says nothing of itself.
struct PlainEmbedder;

impl Embedder for PlainEmbedder {
    fn max_batch(&self) -> usize {
        100
    }
    fn embed<'a>(&'a self, _: &'a [String], _: InputKind) -> EmbedFuture<'a> {
        Box::pin(async { Err(EmbedError::UnexpectedResponse("it is not the point here")) })
    }
}

/// A reranker that says nothing of itself.
struct PlainReranker;

impl Reranker for PlainReranker {
    fn rerank<'a>(&'a self, _: &'a str, _: &'a [String]) -> RerankFuture<'a> {
        Box::pin(async { Err(RerankError::QueryTooLong) })
    }
}

#[tokio::test]
async fn an_embedder_and_a_reranker_of_the_applications_own_are_named_for_their_role() {
    spans::take();
    let db = TestDb::migrated().await;
    let store = store(&db).await;
    let caller = user(&store, &db.default_tenant().await.to_string());
    api::call(
        &pipeline(Arc::new(Scripted)),
        &caller,
        api::ADD_EPISODE,
        episode(),
    )
    .await
    .unwrap();
    let pipeline = pipeline(Arc::new(Scripted))
        .with_embedder(Arc::new(PlainEmbedder))
        .with_reranker(Arc::new(PlainReranker));
    spans::take();

    api::call(&pipeline, &caller, api::CONTEXT, json!({ "query": "Ada" }))
        .await
        .unwrap();

    let spans = spans::take();
    for (name, step, model) in [
        ("embeddings", "pipeline.embed_query", "embedder"),
        ("rerank", "pipeline.rerank", "reranker"),
    ] {
        let found = of(&spans, name, step);
        assert_eq!(found.len(), 1, "{spans:#?}");
        assert_eq!(found[0].value("gen_ai.request.model"), Some(model));
        assert_eq!(found[0].value("gen_ai.provider.name"), Some("_OTHER"));
    }
}
