//! `search` above the Store (#420, ADR-0035): with an embedder, and no
//! embedding from the caller, it embeds the query text, and it searches by
//! text alone when that call fails. The Store makes no model call. The
//! embedder is scripted, so the suite needs no network and no key.

#![allow(clippy::unwrap_used)]

mod support;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use gnomon::api::{self, ErrorCode, SearchRequest, SearchResponse};
use gnomon::embed::{EmbedError, EmbedFuture, Embedded, Embedder, InputKind};
use gnomon::model::{ModelClient, ModelFuture, ModelReply, ModelRequest, Models};
use gnomon::pipeline::{Ontology, Pipeline};
use gnomon::{EpisodeId, NewEpisode, Scope};
use serde_json::{Value, json};
use support::erasure::{SCOPE, World, at};
use support::vectors::DIM;
use uuid::Uuid;

/// A chat model no Search calls.
struct NoChat;

impl ModelClient for NoChat {
    fn complete<'a>(&'a self, _: &'a ModelRequest) -> ModelFuture<'a> {
        Box::pin(async { Ok(ModelReply::new("{}".to_owned())) })
    }
}

/// An embedder that gives every text the vector `toward(0.0)`, keeps each
/// call, and fails while `down` is set. With `vector` set, it gives that one.
#[derive(Default)]
struct Script {
    calls: Mutex<Vec<(Vec<String>, InputKind)>>,
    down: AtomicBool,
    vector: Option<Vec<f32>>,
}

impl Script {
    fn calls(&self) -> Vec<(Vec<String>, InputKind)> {
        self.calls.lock().unwrap().clone()
    }
}

impl Embedder for Script {
    fn max_batch(&self) -> usize {
        100
    }

    fn model_name(&self) -> String {
        "scripted-embedder".to_owned()
    }

    fn embed<'a>(&'a self, texts: &'a [String], kind: InputKind) -> EmbedFuture<'a> {
        self.calls.lock().unwrap().push((texts.to_vec(), kind));
        Box::pin(async move {
            if self.down.load(Ordering::SeqCst) {
                let reason = "no answer".to_owned();
                return Err(EmbedError::Timeout { reason });
            }
            let vector = self.vector.clone().unwrap_or_else(|| toward(0.0));
            Ok(Embedded {
                vectors: vec![vector; texts.len()],
                usage: None,
            })
        })
    }
}

/// A vector `degrees` away from the first axis.
fn toward(degrees: f32) -> Vec<f32> {
    let mut v = vec![0.0; DIM];
    let (sin, cos) = degrees.to_radians().sin_cos();
    v[0] = cos;
    v[1] = sin;
    v
}

fn pipeline_without_embedder() -> Pipeline {
    Pipeline::new(
        Models::new(Arc::new(NoChat), Arc::new(NoChat)),
        Ontology {
            node_kinds: Vec::new(),
            edge_kinds: Vec::new(),
        },
    )
}

fn pipeline(embedder: &Arc<Script>) -> Pipeline {
    pipeline_without_embedder().with_embedder(embedder.clone())
}

/// Records `content` and stores `vector` for its Passage.
async fn said(w: &World, content: &str, vector: &[f32]) -> EpisodeId {
    let episode = NewEpisode {
        tenant: Some(w.tenant),
        ..NewEpisode::new(Scope::new(SCOPE), content, at(2026, 3, 1))
    };
    let id = w.caller().record_episode(&episode).await.unwrap();
    w.caller()
        .store_passage_embedding(w.tenant, id, 0, vector)
        .await
        .unwrap();
    id
}

/// The request `body` of a `search`, in the World's Tenant.
fn request(w: &World, body: Value) -> SearchRequest {
    let mut body = body;
    body["tenant"] = json!(w.tenant.0);
    serde_json::from_value(body).unwrap()
}

async fn search(w: &World, pipeline: &Pipeline, body: Value) -> SearchResponse {
    api::search(pipeline, &w.caller(), &request(w, body))
        .await
        .unwrap()
}

fn episodes(found: &SearchResponse) -> Vec<Uuid> {
    found.episodes.iter().map(|e| e.episode).collect()
}

#[tokio::test]
async fn search_embeds_the_query_and_finds_an_episode_worded_differently() {
    let w = World::new().await;
    let id = said(&w, "My car needs new tyres.", &toward(10.0)).await;
    let embedder = Arc::new(Script::default());

    let found = search(&w, &pipeline(&embedder), json!({ "text": "automobile" })).await;

    assert_eq!(episodes(&found), [id.0]);
    assert_eq!(found.episodes[0].vector.as_ref().unwrap().rank, 1);
    assert!(found.episodes[0].full_text.is_none());
    assert!(found.embedded);
    assert_eq!(
        embedder.calls(),
        [(vec!["automobile".to_owned()], InputKind::Query)]
    );
}

#[tokio::test]
async fn search_falls_back_to_text_alone_when_the_embedder_fails() {
    let w = World::new().await;
    said(&w, "My car needs new tyres.", &toward(10.0)).await;
    let by_words = said(&w, "The automobile is red.", &toward(80.0)).await;
    let embedder = Arc::new(Script::default());
    embedder.down.store(true, Ordering::SeqCst);

    let found = search(&w, &pipeline(&embedder), json!({ "text": "automobile" })).await;

    assert_eq!(episodes(&found), [by_words.0]);
    assert!(found.episodes[0].vector.is_none());
    assert!(!found.embedded);
    // One attempt: a Search does not retry.
    assert_eq!(embedder.calls().len(), 1);
}

/// Vectors the Store refuses: of another length than its embedding dimension,
/// holding a number that is not finite, and of length zero.
fn unusable_vectors() -> [Vec<f32>; 5] {
    let holding = |x: f32| {
        let mut v = toward(0.0);
        v[2] = x;
        v
    };
    [
        vec![1.0; 3],
        vec![1.0; DIM + 1],
        holding(f32::NAN),
        holding(f32::NEG_INFINITY),
        vec![0.0; DIM],
    ]
}

#[tokio::test]
async fn search_falls_back_to_text_alone_when_the_embedder_returns_an_unusable_vector() {
    let w = World::new().await;
    said(&w, "My car needs new tyres.", &toward(10.0)).await;
    let by_words = said(&w, "The automobile is red.", &toward(80.0)).await;

    for (case, vector) in unusable_vectors().into_iter().enumerate() {
        let embedder = Arc::new(Script {
            vector: Some(vector),
            ..Script::default()
        });

        let found = search(&w, &pipeline(&embedder), json!({ "text": "automobile" })).await;

        assert_eq!(episodes(&found), [by_words.0], "vector {case}");
        assert!(found.episodes[0].vector.is_none(), "vector {case}");
        assert!(!found.embedded, "vector {case}");
        assert_eq!(embedder.calls().len(), 1, "vector {case}");
    }
}

#[tokio::test]
async fn context_goes_on_without_an_unusable_vector_too() {
    let w = World::new().await;
    for (case, vector) in unusable_vectors().into_iter().enumerate() {
        let embedder = Arc::new(Script {
            vector: Some(vector),
            ..Script::default()
        });
        let request = serde_json::from_value(json!({
            "tenant": w.tenant.0, "query": "automobile"
        }))
        .unwrap();

        let context = api::context(&pipeline(&embedder), &w.caller(), &request)
            .await
            .unwrap();

        assert!(!context.embedded, "vector {case}");
    }
}

#[tokio::test]
async fn a_callers_own_embedding_of_another_length_is_still_refused() {
    let w = World::new().await;
    let embedder = Arc::new(Script::default());
    let request = request(&w, json!({ "text": "automobile", "embedding": [1.0, 0.0] }));

    let refused = api::search(&pipeline(&embedder), &w.caller(), &request)
        .await
        .unwrap_err();

    assert_eq!(refused.code(), ErrorCode::Database, "{refused}");
    assert_eq!(embedder.calls(), []);
}

#[tokio::test]
async fn search_without_an_embedder_is_by_text_alone() {
    let w = World::new().await;
    said(&w, "My car needs new tyres.", &toward(10.0)).await;

    let found = search(
        &w,
        &pipeline_without_embedder(),
        json!({ "text": "automobile" }),
    )
    .await;

    assert_eq!(episodes(&found), Vec::<Uuid>::new());
    assert!(!found.embedded);
}

#[tokio::test]
async fn search_calls_no_embedder_when_there_is_nothing_to_embed_for() {
    let w = World::new().await;
    let near = said(&w, "near", &toward(10.0)).await;
    let embedder = Arc::new(Script::default());
    let pipeline = pipeline(&embedder);

    // The caller's own embedding is used as it is.
    let found = search(
        &w,
        &pipeline,
        json!({ "text": "automobile", "embedding": toward(0.0) }),
    )
    .await;
    assert_eq!(episodes(&found), [near.0]);
    assert!(!found.embedded);

    for body in [
        json!({ "text": "" }),
        json!({ "text": " \n\t" }),
        json!({ "text": "automobile", "weights": { "vector": 0.0 } }),
    ] {
        let found = search(&w, &pipeline, body.clone()).await;
        assert!(!found.embedded, "{body}");
    }

    assert_eq!(embedder.calls(), []);
}

#[tokio::test]
async fn a_search_of_a_tenant_the_caller_may_not_read_calls_no_embedder() {
    let w = World::new().await;
    let embedder = Arc::new(Script::default());
    let request = SearchRequest {
        tenant: Some(Uuid::now_v7()),
        ..request(&w, json!({ "text": "automobile" }))
    };

    let refused = api::search(&pipeline(&embedder), &w.caller(), &request)
        .await
        .unwrap_err();

    assert_eq!(refused.code(), ErrorCode::TenantMismatch, "{refused}");
    assert_eq!(embedder.calls(), []);
}
