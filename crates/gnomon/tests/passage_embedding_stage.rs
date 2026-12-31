//! The Pipeline's Passage embedding stage (#685, ADR-0061): with an embedder,
//! every Episode's Passages get a vector each, before any Extraction and
//! outside the arrival order. No Operation reads a Passage vector yet, so
//! these tests read the table as a caller role, under row-level security. The
//! chat model and the embedder are scripted, so the suite needs no network
//! and no key.

#![allow(clippy::unwrap_used)]

mod support;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gnomon::embed::{EmbedError, EmbedFuture, Embedded, Embedder, InputKind};
use gnomon::model::{
    AttemptBudget, ModelClient, ModelError, ModelFuture, ModelReply, ModelRequest, Models,
};
use gnomon::pipeline::{
    AddEpisode, AddEpisodeResult, Ontology, Pipeline, QueueSettings, StageReport, Timing,
};
use gnomon::{EpisodeId, NewEpisode, Scope, StageError, StageStatus};
use support::erasure::{SCOPE, World, at};
use tokio_postgres::types::Type;
use uuid::Uuid;

const DIM: usize = support::DEFAULT_DIMENSION as usize;

/// A chat model that finds nothing in any Episode.
struct Chat;

impl ModelClient for Chat {
    fn complete<'a>(&'a self, _: &'a ModelRequest) -> ModelFuture<'a> {
        let reply = ModelReply::new(r#"{ "mentions": [] }"#.to_owned());
        Box::pin(async move { Ok(reply) })
    }
}

type Handler = Box<dyn Fn(usize) -> Option<EmbedError> + Send + Sync>;

/// An embedder that gives each text a vector made from the text, keeps every
/// call for a document, and fails the calls its handler names.
struct Script {
    calls: Mutex<Vec<Vec<String>>>,
    max_batch: usize,
    fail: Handler,
}

impl Script {
    fn new() -> Arc<Script> {
        Script::failing(100, |_| None)
    }

    /// An embedder whose nth call for a document (from 0) fails with the
    /// error the handler returns for n.
    fn failing(
        max_batch: usize,
        fail: impl Fn(usize) -> Option<EmbedError> + Send + Sync + 'static,
    ) -> Arc<Script> {
        Arc::new(Script {
            calls: Mutex::default(),
            max_batch,
            fail: Box::new(fail),
        })
    }

    fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().unwrap().clone()
    }
}

fn vector_of(text: &str) -> Vec<f32> {
    let mut v = vec![0.0; DIM];
    v[0] = 1.0;
    v[1] = (text.len() % 17) as f32 / 17.0;
    v[2] = text.bytes().map(u32::from).sum::<u32>() as f32 / 10_000.0;
    v
}

impl Embedder for Script {
    fn max_batch(&self) -> usize {
        self.max_batch
    }

    fn model_name(&self) -> String {
        "scripted-embedder".to_owned()
    }

    fn embed<'a>(&'a self, texts: &'a [String], kind: InputKind) -> EmbedFuture<'a> {
        let n = (kind == InputKind::Document).then(|| {
            let mut calls = self.calls.lock().unwrap();
            calls.push(texts.to_vec());
            calls.len() - 1
        });
        Box::pin(async move {
            if let Some(error) = n.and_then(|n| (self.fail)(n)) {
                return Err(error);
            }
            Ok(Embedded {
                vectors: texts.iter().map(|t| vector_of(t)).collect(),
                usage: None,
            })
        })
    }
}

fn pipeline_without_embedder() -> Pipeline {
    Pipeline::new(
        Models::new(Arc::new(Chat), Arc::new(Chat)),
        Ontology {
            node_kinds: Vec::new(),
            edge_kinds: Vec::new(),
        },
    )
    .with_timing(Timing {
        stage_deadline: Duration::from_secs(20),
        lease_margin: Duration::from_secs(20),
        poll_interval: Duration::from_millis(20),
        max_attempts: 5,
        retry_for: Duration::ZERO,
        conflict_reruns: 3,
        conflict_backoff: Duration::from_millis(5),
    })
}

fn pipeline(embedder: &Arc<Script>) -> Pipeline {
    pipeline_without_embedder()
        .with_embedder(embedder.clone())
        .with_embed_budget(AttemptBudget {
            retries: 0,
            first_wait: Duration::ZERO,
            longest_wait: Duration::ZERO,
        })
}

/// A failure that a later attempt may get past.
fn unavailable() -> EmbedError {
    EmbedError::Status {
        status: 503,
        code: None,
        retry_after: None,
    }
}

fn saying(w: &World, content: &str) -> AddEpisode {
    let mut r = AddEpisode::new(Scope::new(SCOPE), content, at(2024, 3, 1));
    r.tenant = Some(w.tenant);
    r
}

/// The vectors of the Episode's Passages that a caller of its Scope reads, in
/// order of Passage.
async fn passage_vectors(w: &World, episode: EpisodeId) -> Vec<(i32, Vec<f32>)> {
    let mut client = w.db.login().await;
    let tx = w.raw(&mut client).await;
    tx.query(
        &format!(
            "select ordinal, embedding::real[] from gnomon.passage_embedding
             where episode_id = '{}' order by ordinal",
            episode.0
        ),
        &[],
    )
    .await
    .unwrap()
    .iter()
    .map(|r| (r.get(0), r.get(1)))
    .collect()
}

#[tokio::test]
async fn a_passage_is_embedded_with_its_speakers_name_before_any_extraction() {
    let w = World::new().await;
    let embedder = Script::new();
    let mut r = saying(&w, "I moved to Berlin.");
    r.speaker = Some("Priya Raman".into());

    let result = pipeline(&embedder)
        .add_episode(&w.caller(), r)
        .await
        .unwrap();

    assert!(result.is_complete(), "{result:?}");
    assert_eq!(result.stages[0].stage, "passage_embeddings");
    let StageReport::PassageEmbeddings(write) = &result.stages[0].report else {
        panic!("{result:?}")
    };
    assert_eq!(write.passages, [0]);
    let text = "Priya Raman: I moved to Berlin.";
    assert_eq!(embedder.calls(), [[text]]);
    assert_eq!(
        passage_vectors(&w, result.episode).await,
        [(0, vector_of(text))]
    );
}

/// An Episode that is not evidence, such as an assistant's reply.
fn reply(w: &World, content: &str) -> AddEpisode {
    let mut r = saying(w, content);
    r.evidence = false;
    r
}

fn stage_names(result: &AddEpisodeResult) -> Vec<&str> {
    result.stages.iter().map(|s| s.stage.as_str()).collect()
}

#[tokio::test]
async fn an_episode_that_is_not_evidence_has_only_this_stage() {
    let w = World::new().await;
    let embedder = Script::new();

    let result = pipeline(&embedder)
        .add_episode(&w.caller(), reply(&w, "Shall I book the flight?"))
        .await
        .unwrap();

    assert!(result.is_complete(), "{result:?}");
    assert_eq!(stage_names(&result), ["passage_embeddings"]);
    assert_eq!(embedder.calls(), [["Shall I book the flight?"]]);
    assert_eq!(passage_vectors(&w, result.episode).await.len(), 1);
}

#[tokio::test]
async fn a_pipeline_without_an_embedder_has_no_such_stage_and_one_that_gains_one_queues_it() {
    let w = World::new().await;
    let without = pipeline_without_embedder();

    let first = without
        .add_episode(&w.caller(), reply(&w, "Shall I book the flight?"))
        .await
        .unwrap();

    assert!(first.is_complete(), "{first:?}");
    assert!(first.stages.is_empty(), "{first:?}");
    assert!(w.stage_records_of(SCOPE, first.episode).await.is_empty());
    assert!(passage_vectors(&w, first.episode).await.is_empty());

    let embedder = Script::new();
    let mut again = reply(&w, "Shall I book the flight?");
    again.id = Some(first.episode);
    let second = pipeline(&embedder)
        .add_episode(&w.caller(), again)
        .await
        .unwrap();

    assert!(second.is_complete(), "{second:?}");
    assert_eq!(stage_names(&second), ["passage_embeddings"]);
    assert_eq!(passage_vectors(&w, first.episode).await.len(), 1);
}

#[tokio::test]
async fn a_retry_of_a_finished_stage_costs_no_call() {
    let w = World::new().await;
    let embedder = Script::new();
    let pipeline = pipeline(&embedder);
    let first = pipeline
        .add_episode(&w.caller(), reply(&w, "Shall I book the flight?"))
        .await
        .unwrap();

    let mut again = reply(&w, "Shall I book the flight?");
    again.id = Some(first.episode);
    let second = pipeline.add_episode(&w.caller(), again).await.unwrap();

    assert_eq!(second.stages[0].report, StageReport::Unchanged);
    assert_eq!(embedder.calls().len(), 1);
}

#[tokio::test]
async fn a_failed_passage_stage_does_not_hold_back_the_extraction_of_a_waiting_call() {
    let w = World::new().await;
    let embedder = Script::failing(100, |_| Some(unavailable()));

    let result = pipeline(&embedder)
        .add_episode(&w.caller(), saying(&w, "I moved to Berlin."))
        .await
        .unwrap();

    assert_eq!(
        result.stages[0].report,
        StageReport::Failed(StageError {
            code: "embedder.status".into(),
            status: Some(503),
        })
    );
    for later in &result.stages[1..] {
        assert!(
            !matches!(later.report, StageReport::Failed(_) | StageReport::Pending),
            "{result:?}"
        );
    }
    assert_eq!(embedder.calls().len(), 1, "one attempt for each call");
    let records = w.stage_records_of(SCOPE, result.episode).await;
    let passages = records
        .iter()
        .find(|r| r.stage == "passage_embeddings")
        .unwrap();
    assert_eq!(
        (passages.status, passages.attempts),
        (StageStatus::Retry, 1)
    );
}

/// A chat model whose every reply is cut off, which a later attempt may get
/// past.
struct CutOff;

impl ModelClient for CutOff {
    fn complete<'a>(&'a self, _: &'a ModelRequest) -> ModelFuture<'a> {
        Box::pin(async { Err(ModelError::CutOff) })
    }
}

/// Stores an Episode and leaves its stages to the queue.
async fn queued(w: &World, pipeline: &Pipeline, content: &str) -> EpisodeId {
    let mut r = saying(w, content);
    r.wait = false;
    pipeline.add_episode(&w.caller(), r).await.unwrap().episode
}

async fn statuses(w: &World, episode: EpisodeId) -> Vec<(String, StageStatus)> {
    let mut records: Vec<(String, StageStatus)> = w
        .stage_records_of(SCOPE, episode)
        .await
        .into_iter()
        .map(|r| (r.stage, r.status))
        .collect();
    records.sort_by(|a, b| a.0.cmp(&b.0));
    records
}

fn record(stage: &str, status: StageStatus) -> (String, StageStatus) {
    (stage.to_owned(), status)
}

#[tokio::test]
async fn the_queue_takes_every_passage_stage_before_an_older_extraction() {
    let w = World::new().await;
    let embedder = Script::new();
    let pipeline = pipeline(&embedder);
    let first = queued(&w, &pipeline, "I moved to Berlin.").await;
    let second = queued(&w, &pipeline, "I work at Acme.").await;

    let report = pipeline
        .run_queue(&w.caller(), w.tenant, Duration::from_secs(30), 2)
        .await
        .unwrap();

    assert_eq!(report.succeeded, 2, "{report:?}");
    for episode in [first, second] {
        assert_eq!(
            statuses(&w, episode).await,
            [
                record("graph", StageStatus::Pending),
                record("passage_embeddings", StageStatus::Succeeded),
            ]
        );
    }
    assert_eq!(
        embedder.calls(),
        [["I moved to Berlin."], ["I work at Acme."]]
    );
}

#[tokio::test]
async fn an_extraction_waiting_for_a_retry_holds_back_no_later_passage_stage() {
    let w = World::new().await;
    let embedder = Script::new();
    let failing = Pipeline::new(
        Models::new(Arc::new(CutOff), Arc::new(CutOff)).with_budget(AttemptBudget {
            retries: 0,
            first_wait: Duration::ZERO,
            longest_wait: Duration::ZERO,
        }),
        Ontology {
            node_kinds: Vec::new(),
            edge_kinds: Vec::new(),
        },
    )
    .with_embedder(embedder.clone());
    let first = queued(&w, &failing, "I moved to Berlin.").await;
    let report = failing
        .run_queue(&w.caller(), w.tenant, Duration::from_secs(30), 10)
        .await
        .unwrap();
    assert_eq!((report.succeeded, report.retried), (1, 1), "{report:?}");
    let second = queued(&w, &failing, "I work at Acme.").await;

    let report = failing
        .run_queue(&w.caller(), w.tenant, Duration::from_secs(30), 10)
        .await
        .unwrap();

    assert_eq!((report.stages, report.succeeded), (1, 1), "{report:?}");
    assert_eq!(
        statuses(&w, first).await,
        [
            record("graph", StageStatus::Retry),
            record("passage_embeddings", StageStatus::Succeeded),
        ]
    );
    assert_eq!(
        statuses(&w, second).await,
        [
            record("graph", StageStatus::Pending),
            record("passage_embeddings", StageStatus::Succeeded),
        ]
    );
}

#[tokio::test]
async fn a_passage_stage_that_failed_does_not_go_ahead_of_an_older_extraction_again() {
    let w = World::new().await;
    let embedder = Script::failing(100, |_| Some(unavailable()));
    // A failed stage is due again at once, as when the attempts of a Scope
    // take longer than the wait before a retry.
    let pipeline = pipeline(&embedder)
        .with_timing(Timing::default())
        .with_queue(QueueSettings {
            retry_backoff: Duration::ZERO,
            ..QueueSettings::default()
        });
    let first = queued(&w, &pipeline, "I moved to Berlin.").await;
    let second = queued(&w, &pipeline, "I work at Acme.").await;

    // One attempt of each Passage stage, and then the older Extraction.
    let report = pipeline
        .run_queue(&w.caller(), w.tenant, Duration::from_secs(30), 3)
        .await
        .unwrap();

    assert_eq!((report.retried, report.succeeded), (2, 1), "{report:?}");
    assert_eq!(
        statuses(&w, first).await,
        [
            record("graph", StageStatus::Succeeded),
            record("passage_embeddings", StageStatus::Retry),
            record("sentences", StageStatus::Pending),
        ]
    );
    assert_eq!(
        statuses(&w, second).await,
        [
            record("graph", StageStatus::Pending),
            record("passage_embeddings", StageStatus::Retry),
        ]
    );
}

#[tokio::test]
async fn a_worker_without_an_embedder_leaves_the_stage_to_a_retry() {
    let w = World::new().await;
    let embedder = Script::new();
    let mut r = reply(&w, "Shall I book the flight?");
    r.wait = false;
    let episode = pipeline(&embedder)
        .add_episode(&w.caller(), r)
        .await
        .unwrap()
        .episode;

    let report = pipeline_without_embedder()
        .run_queue(&w.caller(), w.tenant, Duration::from_secs(30), 10)
        .await
        .unwrap();

    assert_eq!((report.stages, report.retried), (1, 1), "{report:?}");
    let records = w.stage_records_of(SCOPE, episode).await;
    assert_eq!(
        records[0].last_error.as_ref().unwrap().code,
        "stage.no_embedder"
    );
    assert!(embedder.calls().is_empty());
}

#[tokio::test]
async fn a_retry_embeds_only_the_passages_without_a_vector() {
    let w = World::new().await;
    // Three Passages, one to a batch. The second call fails.
    let embedder = Script::failing(1, |n| (n == 1).then(unavailable));
    let pipeline = pipeline(&embedder);
    let [a, b, c] = ["a".repeat(1500), "b".repeat(1500), "c".repeat(500)];
    let content = format!("{a}{b}{c}");

    let failed = pipeline
        .add_episode(&w.caller(), reply(&w, &content))
        .await
        .unwrap();

    assert!(!failed.is_complete(), "{failed:?}");
    assert_eq!(
        passage_vectors(&w, failed.episode).await,
        [(0, vector_of(&a))]
    );

    let mut again = reply(&w, &content);
    again.id = Some(failed.episode);
    let result = pipeline.add_episode(&w.caller(), again).await.unwrap();

    let StageReport::PassageEmbeddings(write) = &result.stages[0].report else {
        panic!("{result:?}")
    };
    assert_eq!(write.passages, [1, 2]);
    assert_eq!(
        embedder.calls(),
        [[a.clone()], [b.clone()], [b.clone()], [c.clone()]]
    );
    assert_eq!(
        passage_vectors(&w, result.episode).await,
        [(0, vector_of(&a)), (1, vector_of(&b)), (2, vector_of(&c))]
    );
}

#[tokio::test]
async fn a_long_speakers_name_is_cut_and_a_blank_episode_costs_no_call() {
    let w = World::new().await;
    let embedder = Script::new();
    let pipeline = pipeline(&embedder);
    let mut named = reply(&w, "Yes.");
    named.speaker = Some("n".repeat(300));

    pipeline.add_episode(&w.caller(), named).await.unwrap();
    let blank = pipeline
        .add_episode(&w.caller(), reply(&w, " \n "))
        .await
        .unwrap();

    assert!(blank.is_complete(), "{blank:?}");
    assert_eq!(embedder.calls(), [[format!("{}: Yes.", "n".repeat(256))]]);
    assert!(passage_vectors(&w, blank.episode).await.is_empty());
}

/// How many Passage vectors the database holds, past row-level security.
async fn all_vectors(w: &World) -> i64 {
    w.db.admin()
        .await
        .query_one("select count(*) from gnomon.passage_embedding", &[])
        .await
        .unwrap()
        .get(0)
}

#[tokio::test]
async fn erasing_an_episode_or_its_scope_removes_its_vectors() {
    let w = World::new().await;
    let embedder = Script::new();
    let pipeline = pipeline(&embedder);
    let erased = pipeline
        .add_episode(&w.caller(), reply(&w, &"a".repeat(1600)))
        .await
        .unwrap()
        .episode;
    let kept = pipeline
        .add_episode(&w.caller(), reply(&w, "I work at Acme."))
        .await
        .unwrap()
        .episode;
    assert_eq!(all_vectors(&w).await, 3);

    w.erase(erased).await;

    assert_eq!(all_vectors(&w).await, 1);
    assert_eq!(passage_vectors(&w, kept).await.len(), 1);

    w.erase_scope(SCOPE).await;

    assert_eq!(all_vectors(&w).await, 0);
}

#[tokio::test]
async fn an_erasure_waits_for_an_open_write_of_a_vector_and_removes_it() {
    let w = World::new().await;
    let episode = recorded(&w, "I moved to Berlin.").await;
    let caller = w.caller();
    let mut writer = caller.transaction(w.tenant).await.unwrap();
    writer
        .store_passage_embedding(episode, 0, &vector_of("v"))
        .await
        .unwrap();

    tokio::join!(w.erase(episode), async {
        w.until_waiting(1).await;
        writer.commit().await.unwrap();
    });

    assert_eq!(all_vectors(&w).await, 0);
}

/// An embedder that, on its first call, erases the only Episode, as an
/// Erasure running at the same time would.
struct ErasesWhileEmbedding {
    world: Arc<World>,
    erased: AtomicBool,
    calls: AtomicUsize,
    max_batch: usize,
}

impl Embedder for ErasesWhileEmbedding {
    fn max_batch(&self) -> usize {
        self.max_batch
    }

    fn embed<'a>(&'a self, texts: &'a [String], _: InputKind) -> EmbedFuture<'a> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if !self.erased.swap(true, Ordering::SeqCst) {
                let id: uuid::Uuid = self
                    .world
                    .db
                    .admin()
                    .await
                    .query_one("select id from gnomon.episode", &[])
                    .await
                    .unwrap()
                    .get(0);
                self.world.erase(EpisodeId(id)).await;
            }
            Ok(Embedded {
                vectors: texts.iter().map(|t| vector_of(t)).collect(),
                usage: None,
            })
        })
    }
}

#[tokio::test]
async fn an_episode_erased_during_the_embedder_call_gets_no_vector() {
    // The one batch that finishes the stage, and the first of two, which
    // finishes nothing.
    for max_batch in [100, 1] {
        let w = Arc::new(World::new().await);
        let embedder = Arc::new(ErasesWhileEmbedding {
            world: w.clone(),
            erased: AtomicBool::new(false),
            calls: AtomicUsize::new(0),
            max_batch,
        });
        let pipeline = pipeline_without_embedder().with_embedder(embedder.clone());

        let result = pipeline
            .add_episode(&w.caller(), reply(&w, &"a".repeat(1600)))
            .await
            .unwrap();

        assert_eq!(result.stages[0].report, StageReport::Pending);
        assert_eq!(all_vectors(&w).await, 0, "max_batch {max_batch}");
        assert_eq!(embedder.calls.load(Ordering::SeqCst), 1);
    }
}

/// An embedder that, on its first call, erases the Episode the call is for and
/// records it again under the same ID with other content, as an adapter that
/// replays an edited message does.
struct ReplacesWhileEmbedding {
    world: Arc<World>,
    episode: Mutex<Option<EpisodeId>>,
    /// Whether another worker claims the new Episode's stage before the call
    /// returns, so that its record is at the attempt the first claim had.
    claimed: bool,
    max_batch: usize,
}

const EDITED: char = 'b';

impl Embedder for ReplacesWhileEmbedding {
    fn max_batch(&self) -> usize {
        self.max_batch
    }

    fn embed<'a>(&'a self, texts: &'a [String], _: InputKind) -> EmbedFuture<'a> {
        Box::pin(async move {
            let episode = self.episode.lock().unwrap().take();
            if let Some(episode) = episode {
                let w = &self.world;
                w.erase(episode).await;
                let mut again = reply(w, &EDITED.to_string().repeat(1600));
                again.id = Some(episode);
                again.wait = false;
                let embedding = pipeline(&Script::new());
                embedding.add_episode(&w.caller(), again).await.unwrap();
                if self.claimed {
                    let claim = w
                        .caller()
                        .claim_stage(w.tenant, Some(episode), Duration::from_secs(60))
                        .await
                        .unwrap();
                    assert_eq!(claim.unwrap().attempts, 1);
                }
            }
            Ok(Embedded {
                vectors: texts.iter().map(|t| vector_of(t)).collect(),
                usage: None,
            })
        })
    }
}

#[tokio::test]
async fn an_episode_recorded_again_during_the_embedder_call_gets_no_vector_of_the_erased_text() {
    // The first of two batches, which finishes nothing, and the one batch that
    // finishes the stage.
    for (max_batch, claimed) in [(1, false), (1, true), (100, false), (100, true)] {
        let w = Arc::new(World::new().await);
        let mut r = reply(&w, &"a".repeat(1600));
        r.wait = false;
        let episode = pipeline(&Script::new())
            .add_episode(&w.caller(), r)
            .await
            .unwrap()
            .episode;
        let embedder = Arc::new(ReplacesWhileEmbedding {
            world: w.clone(),
            episode: Mutex::new(Some(episode)),
            claimed,
            max_batch,
        });

        let report = pipeline_without_embedder()
            .with_embedder(embedder)
            .run_queue(&w.caller(), w.tenant, Duration::from_secs(30), 1)
            .await
            .unwrap();

        // Another worker's claim leaves nothing due. Without one the call
        // goes on to the new Episode's stage.
        let case = format!("max_batch {max_batch}, claimed {claimed}: {report:?}");
        assert_eq!(report.succeeded, usize::from(!claimed), "{case}");
        let edited: Vec<(i32, Vec<f32>)> = [1500, 100]
            .into_iter()
            .map(|n| vector_of(&EDITED.to_string().repeat(n)))
            .zip(0..)
            .map(|(vector, ordinal)| (ordinal, vector))
            .collect();
        let expected = if claimed { Vec::new() } else { edited };
        assert_eq!(passage_vectors(&w, episode).await, expected, "{case}");
    }
}

/// An embedder that, on its first call, ends the lease of the stage the call
/// is for and claims the stage again, as another worker would.
struct ReclaimsWhileEmbedding {
    world: Arc<World>,
    calls: AtomicUsize,
}

impl Embedder for ReclaimsWhileEmbedding {
    fn max_batch(&self) -> usize {
        1
    }

    fn embed<'a>(&'a self, texts: &'a [String], _: InputKind) -> EmbedFuture<'a> {
        Box::pin(async move {
            if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                let w = &self.world;
                w.db.admin()
                    .await
                    .batch_execute(
                        "update gnomon.stage_record set lease_until = now()
                         where status = 'running'",
                    )
                    .await
                    .unwrap();
                let claim = w
                    .caller()
                    .claim_stage(w.tenant, None, Duration::from_secs(60))
                    .await
                    .unwrap();
                assert_eq!(claim.unwrap().attempts, 2);
            }
            Ok(Embedded {
                vectors: texts.iter().map(|t| vector_of(t)).collect(),
                usage: None,
            })
        })
    }
}

#[tokio::test]
async fn a_worker_whose_stage_another_worker_claimed_stores_no_further_batch() {
    let w = Arc::new(World::new().await);
    let mut r = reply(&w, &"a".repeat(1600));
    r.wait = false;
    pipeline(&Script::new())
        .add_episode(&w.caller(), r)
        .await
        .unwrap();
    let embedder = Arc::new(ReclaimsWhileEmbedding {
        world: w.clone(),
        calls: AtomicUsize::new(0),
    });

    let report = pipeline_without_embedder()
        .with_embedder(embedder.clone())
        .run_queue(&w.caller(), w.tenant, Duration::from_secs(30), 1)
        .await
        .unwrap();

    // The first of two batches, which finishes nothing, is refused.
    assert_eq!(report.succeeded, 0, "{report:?}");
    assert_eq!(all_vectors(&w).await, 0);
    assert_eq!(embedder.calls.load(Ordering::SeqCst), 1);
}

/// Records an Episode of `content` with no stage, so no Passage of it has a
/// vector.
async fn recorded(w: &World, content: &str) -> EpisodeId {
    w.caller()
        .record_episode(&NewEpisode {
            tenant: Some(w.tenant),
            ..NewEpisode::new(Scope::new(SCOPE), content, at(2024, 3, 1))
        })
        .await
        .unwrap()
}

fn invalid<T: std::fmt::Debug>(written: Result<T, gnomon::Error>) {
    assert!(
        matches!(written, Err(gnomon::Error::InvalidWrite(_))),
        "{written:?}"
    );
}

#[tokio::test]
async fn a_passages_vector_is_stored_once_and_only_by_a_caller_that_sees_its_episode() {
    let w = World::new().await;
    let episode = recorded(&w, "I moved to Berlin.").await;
    let caller = w.caller();
    let elsewhere = w.seeing(&["billing"]);
    let first = vector_of("first");

    let listed = caller
        .passages_without_embedding(w.tenant, episode)
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(
        (listed[0].ordinal, listed[0].text.as_str()),
        (0, "I moved to Berlin.")
    );
    assert!(
        elsewhere
            .passages_without_embedding(w.tenant, episode)
            .await
            .unwrap()
            .is_empty()
    );
    invalid(
        elsewhere
            .store_passage_embedding(w.tenant, episode, 0, &first)
            .await,
    );
    invalid(
        caller
            .store_passage_embedding(w.tenant, episode, 1, &first)
            .await,
    );
    let short = caller
        .store_passage_embedding(w.tenant, episode, 0, &[1.0])
        .await;
    assert_eq!(short.unwrap_err().sqlstate(), Some("22023"));
    // The Store refuses a call that names another Tenant, so this one is SQL.
    let mut client = w.db.login().await;
    let tx = w.raw(&mut client).await;
    let elsewhere_tenant = tx
        .query_typed(
            "select gnomon.store_passage_embedding($1, $2, 0, $3)",
            &[
                (&Uuid::new_v4(), Type::UUID),
                (&episode.0, Type::UUID),
                (&first, Type::FLOAT4_ARRAY),
            ],
        )
        .await
        .unwrap_err();
    assert_eq!(elsewhere_tenant.code().map(|c| c.code()), Some("9GW01"));
    drop(tx);

    for vector in [&first, &vector_of("second")] {
        caller
            .store_passage_embedding(w.tenant, episode, 0, vector)
            .await
            .unwrap();
    }

    assert_eq!(passage_vectors(&w, episode).await, [(0, first)]);
    assert!(
        caller
            .passages_without_embedding(w.tenant, episode)
            .await
            .unwrap()
            .is_empty()
    );
    let mut client = w.db.login().await;
    let tx = client.transaction().await.unwrap();
    tx.batch_execute(&format!(
        "set local role gnomon_worker;
         select set_config('request.jwt.claims', '{}', true)",
        w.claims().replace(SCOPE, "billing")
    ))
    .await
    .unwrap();
    let seen: i64 = tx
        .query_one("select count(*) from gnomon.passage_embedding", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(seen, 0, "a caller of another Scope reads the vector");
}

#[tokio::test]
async fn a_passages_vector_is_stored_in_the_scope_of_its_own_episode() {
    let w = World::new().await;
    let here = recorded(&w, "here").await;
    let there = w.episode_in("billing", at(2024, 3, 1), "there").await;
    let caller = w.seeing(&[SCOPE, "billing"]);

    for episode in [here, there] {
        caller
            .store_passage_embedding(w.tenant, episode, 0, &vector_of("v"))
            .await
            .unwrap();
    }

    let stored: Vec<(Uuid, String)> =
        w.db.admin()
            .await
            .query(
                "select episode_id, scope from gnomon.passage_embedding order by scope",
                &[],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
    assert_eq!(
        stored,
        [(there.0, "billing".to_owned()), (here.0, SCOPE.to_owned())]
    );
}
