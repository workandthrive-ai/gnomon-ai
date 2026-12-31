//! The queue worker (#43, ADR-0011): `run_queue` claims due stage records and
//! runs them, a failure backs off and a refusal is never retried, a crashed
//! worker's lease ends and another worker finishes the stage, and an Erasure
//! or a schedule queues `maintain`. The model is a scripted client, so the
//! suite needs no network and no key.

#![allow(clippy::unwrap_used)]

mod support;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gnomon::model::{
    AttemptBudget, ModelClient, ModelError, ModelFuture, ModelReply, ModelRequest, Models,
};
use gnomon::pipeline::{
    AddEpisode, KindBrief, Ontology, Pipeline, QueueSettings, QueueStop, StageReport, Stop, Timing,
    WorkerSettings,
};
use gnomon::{
    EpisodeId, Error, MaintainClaim, MaintainOutcome, Patch, Scope, StageStatus, StageWrite,
    TenantId, ValidTime,
};
use serde_json::json;
use support::erasure::{SCOPE, World, at, values};
use support::wrong_shape::replace_column;
use tokio::sync::{Notify, Semaphore};

type Handler = Box<dyn Fn(&ModelRequest) -> ModelFuture<'static> + Send + Sync>;

struct Script {
    requests: Mutex<Vec<ModelRequest>>,
    handler: Handler,
}

impl Script {
    fn new(
        handler: impl Fn(&ModelRequest) -> ModelFuture<'static> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Script {
            requests: Mutex::default(),
            handler: Box::new(handler),
        })
    }

    fn steady() -> Arc<Self> {
        Script::new(|r| {
            let reply = canned(r);
            Box::pin(async move { Ok(reply) })
        })
    }

    fn failing(error: fn() -> ModelError) -> Arc<Self> {
        Script::new(move |_| Box::pin(async move { Err(error()) }))
    }

    fn calls(&self) -> usize {
        self.requests.lock().unwrap().len()
    }

    fn models(self: &Arc<Self>) -> Models {
        Models::new(self.clone(), self.clone()).with_budget(AttemptBudget {
            retries: 0,
            first_wait: Duration::ZERO,
            longest_wait: Duration::ZERO,
        })
    }
}

impl ModelClient for Script {
    fn complete<'a>(&'a self, request: &'a ModelRequest) -> ModelFuture<'a> {
        self.requests.lock().unwrap().push(request.clone());
        (self.handler)(request)
    }
}

fn canned(request: &ModelRequest) -> ModelReply {
    let text = if request.schema["properties"].get("mentions").is_some() {
        json!({ "mentions": [
            { "name": "Acme Ltd", "kind": "company" },
            { "name": "Jo's account", "kind": "account" }
        ] })
    } else if request.schema["properties"].get("nodes").is_some() {
        json!({ "nodes": [] })
    } else if request.schema["properties"].get("sentences").is_some() {
        json!({ "sentences": [{ "index": 0, "sentence": "Jo's account owns Acme Ltd" }] })
    } else {
        json!({ "edges": [{
            "source": 1, "target": 0, "kind": "owns",
            "valid_from": { "value": "", "precision": "unknown" },
            "valid_to": { "value": "", "precision": "unknown" }
        }] })
    };
    ModelReply::new(text.to_string())
}

fn ontology() -> Ontology {
    Ontology {
        node_kinds: vec![
            KindBrief::new("account", "A customer's account"),
            KindBrief::new("company", "A registered company"),
        ],
        edge_kinds: vec![KindBrief::new("owns", "An account owns a company")],
    }
}

fn fast() -> Timing {
    Timing {
        stage_deadline: Duration::from_secs(20),
        lease_margin: Duration::from_secs(20),
        poll_interval: Duration::from_millis(20),
        max_attempts: 5,
        retry_for: Duration::ZERO,
        conflict_reruns: 3,
        conflict_backoff: Duration::from_millis(5),
    }
}

fn settings() -> QueueSettings {
    QueueSettings {
        retry_backoff: Duration::ZERO,
        retry_backoff_max: Duration::from_secs(3600),
        deadline_grace: Duration::from_secs(5),
        maintain_lease: Duration::from_secs(60),
        maintain_every: None,
    }
}

fn pipeline(model: &Arc<Script>, timing: Timing, queue: QueueSettings) -> Pipeline {
    Pipeline::new(model.models(), ontology())
        .with_timing(timing)
        .with_queue(queue)
}

/// Stores an Episode and a pending first stage without running either.
async fn queue_episode(w: &World, pipeline: &Pipeline, content: &str) -> EpisodeId {
    let mut r = AddEpisode::new(Scope::new(SCOPE), content, at(2024, 3, 1));
    r.tenant = Some(w.tenant);
    r.wait = false;
    pipeline.add_episode(&w.caller(), r).await.unwrap().episode
}

async fn count(w: &World, table: &str) -> i64 {
    w.db.admin()
        .await
        .query_one(&format!("select count(*) from gnomon.{table}"), &[])
        .await
        .unwrap()
        .get(0)
}

const LONG: Duration = Duration::from_secs(60);

/// Makes `time` pass for the queue without waiting for it: by the database's
/// clock every stage record was queued and last written that much earlier, and
/// every lease, retry and `maintain` request is due that much earlier.
async fn pass(w: &World, time: Duration) {
    w.db.admin()
        .await
        .batch_execute(&format!(
            "update gnomon.stage_record
               set created_at = created_at - interval '{0} milliseconds',
                   updated_at = updated_at - interval '{0} milliseconds',
                   retry_at = retry_at - interval '{0} milliseconds',
                   lease_until = lease_until - interval '{0} milliseconds';
             update gnomon.maintain_request
               set due_at = due_at - interval '{0} milliseconds',
                   lease_until = lease_until - interval '{0} milliseconds'",
            time.as_millis()
        ))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_queued_episode_is_run_stage_by_stage_and_the_report_counts_them() {
    let w = World::new().await;
    let model = Script::steady();
    let p = pipeline(&model, fast(), settings());
    let episode = queue_episode(&w, &p, "Jo's account owns Acme Ltd.").await;
    assert_eq!(model.calls(), 0, "wait: false runs no stage");

    let report = p.run_queue(&w.caller(), w.tenant, LONG, 10).await.unwrap();

    assert_eq!(report.stages, 2);
    assert_eq!(report.succeeded, 2);
    assert_eq!(report.stopped, QueueStop::Empty);
    assert_eq!(report.left_due.stages, 0);
    assert_eq!(count(&w, "node").await, 2);
    let records = w.stage_records_of(SCOPE, episode).await;
    assert!(records.iter().all(|r| r.status == StageStatus::Succeeded));
    let again = p.run_queue(&w.caller(), w.tenant, LONG, 10).await.unwrap();
    assert_eq!(again.stages, 0);
}

/// The one read across Tenants (ADR-0060). It binds no Tenant, so it works in
/// multi-tenant mode, where every other call names one.
#[tokio::test]
async fn the_store_finds_every_tenants_pairs_with_due_work_until_a_worker_runs_it() {
    let w = World::new().await;
    w.db.switch_to_multi_tenant().await;
    let model = Script::steady();
    let p = pipeline(&model, fast(), settings());
    let other = TenantId(uuid::Uuid::new_v4());
    let theirs = w.store.as_worker(other, Scope::new("billing"), None);
    let mut r = AddEpisode::new(Scope::new("billing"), "Jo pays.", at(2024, 3, 1));
    r.tenant = Some(other);
    r.wait = false;
    assert_eq!(w.store.due_pairs().await.unwrap(), []);

    queue_episode(&w, &p, "Jo's account owns Acme Ltd.").await;
    p.add_episode(&theirs, r).await.unwrap();

    let mut due: Vec<(TenantId, Scope)> = w
        .store
        .due_pairs()
        .await
        .unwrap()
        .into_iter()
        .map(|pair| (pair.tenant, pair.scope))
        .collect();
    due.sort_by_key(|(_, scope)| scope.as_str().to_owned());
    assert_eq!(
        due,
        [
            (other, Scope::new("billing")),
            (w.tenant, Scope::new(SCOPE))
        ]
    );

    p.run_queue(&w.caller(), w.tenant, LONG, 10).await.unwrap();
    let left = w.store.due_pairs().await.unwrap();
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(left[0].tenant, other);
}

/// A stage that reads a row the Store cannot read, here from a
/// `gnomon.read_episode` replaced by hand, fails like any other failed
/// stage, and the worker goes on to claim the next one (spec #278).
#[tokio::test]
async fn a_stage_that_meets_a_wrong_shaped_function_fails_and_the_worker_claims_the_next() {
    let w = World::new().await;
    let model = Script::steady();
    let timing = Timing {
        max_attempts: 1,
        retry_for: Duration::ZERO,
        ..fast()
    };
    let p = pipeline(&model, timing, settings());
    // The older Episode is claimed first.
    let unreadable = queue_episode(&w, &p, "An Episode that reads as no text.").await;
    let readable = queue_episode(&w, &p, "Jo's account owns Acme Ltd.").await;
    replace_column(
        &w.db,
        "read_episode",
        "uuid, uuid",
        "content",
        "text",
        "nullif(content, 'An Episode that reads as no text.')",
    )
    .await;

    let report = p.run_queue(&w.caller(), w.tenant, LONG, 10).await.unwrap();

    assert_eq!(report.failed, 1, "{report:?}");
    assert_eq!(report.succeeded, 2, "{report:?}");
    assert_eq!(report.stopped, QueueStop::Empty);
    let failed = w.stage_records_of(SCOPE, unreadable).await;
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].status, StageStatus::Failed);
    assert_eq!(failed[0].last_error.as_ref().unwrap().code, "store.error");
    // The record keeps `store.error` for `Error::Database` too, so the read
    // the stage made is made again here: it is a row the Store cannot read,
    // and not a statement Postgres refused.
    match w.caller().read_episode(w.tenant, unreadable).await {
        Err(Error::UnexpectedRow(message)) => assert_eq!(
            message,
            "gnomon.read_episode, column content: null, which the column cannot hold"
        ),
        other => panic!("expected an unexpected row, got {other:?}"),
    }
    let finished = w.stage_records_of(SCOPE, readable).await;
    assert!(finished.iter().all(|r| r.status == StageStatus::Succeeded));
}

/// Queues `stage` alone for a new Episode, as any caller of the public
/// `write_stages` may, and returns the Episode.
async fn queue_stage(w: &World, stage: &str) -> EpisodeId {
    let episode = w.episode(at(2024, 3, 1), None).await;
    w.caller()
        .write_stages(w.tenant, &[StageWrite::pending(episode, stage)])
        .await
        .unwrap();
    episode
}

/// A stage of a name this build runs no stage under is recorded as a failed
/// attempt to run again, as a replica of another build may know the name,
/// and the worker goes on to claim the next stage.
#[tokio::test]
async fn a_stage_of_a_name_no_stage_has_is_retried_and_the_worker_claims_the_next() {
    let w = World::new().await;
    let model = Script::steady();
    let timing = Timing {
        max_attempts: 2,
        retry_for: Duration::ZERO,
        ..fast()
    };
    let p = pipeline(&model, timing, settings());
    let unknown = queue_stage(&w, "summaries").await;
    let known = queue_episode(&w, &p, "Jo's account owns Acme Ltd.").await;

    let report = p.run_queue(&w.caller(), w.tenant, LONG, 10).await.unwrap();

    // The first attempt is retried, and the second is the last.
    assert_eq!(report.retried, 1, "{report:?}");
    assert_eq!(report.failed, 1, "{report:?}");
    assert_eq!(report.succeeded, 2, "{report:?}");
    assert_eq!(report.stopped, QueueStop::Empty);
    let failed = w.stage_records_of(SCOPE, unknown).await;
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].status, StageStatus::Failed);
    assert_eq!(failed[0].attempts, 2);
    assert_eq!(failed[0].last_error.as_ref().unwrap().code, "stage.unknown");
    let finished = w.stage_records_of(SCOPE, known).await;
    assert!(finished.iter().all(|r| r.status == StageStatus::Succeeded));
}

/// A Pipeline with no embedder that claims an embeddings stage, which one
/// with an embedder queued, records a failed attempt to run again, so a
/// replica with an embedder may take it, and claims the next stage.
#[tokio::test]
async fn an_embeddings_stage_claimed_with_no_embedder_is_retried_and_the_worker_claims_the_next() {
    let w = World::new().await;
    let model = Script::steady();
    // The retry is not due again within the call.
    let queue = QueueSettings {
        retry_backoff: Duration::from_secs(3600),
        ..settings()
    };
    let p = pipeline(&model, fast(), queue);
    let unembedded = queue_stage(&w, "embeddings").await;
    let known = queue_episode(&w, &p, "Jo's account owns Acme Ltd.").await;

    let report = p.run_queue(&w.caller(), w.tenant, LONG, 10).await.unwrap();

    assert_eq!(report.retried, 1, "{report:?}");
    assert_eq!(report.failed, 0, "{report:?}");
    assert_eq!(report.succeeded, 2, "{report:?}");
    assert_eq!(report.stopped, QueueStop::Empty);
    let retried = w.stage_records_of(SCOPE, unembedded).await;
    assert_eq!(retried.len(), 1);
    assert_eq!(retried[0].status, StageStatus::Retry);
    assert_eq!(
        retried[0].last_error.as_ref().unwrap().code,
        "stage.no_embedder"
    );
    let finished = w.stage_records_of(SCOPE, known).await;
    assert!(finished.iter().all(|r| r.status == StageStatus::Succeeded));
}

#[tokio::test]
async fn the_stage_limit_and_the_deadline_stop_the_call_and_report_what_is_left() {
    let w = World::new().await;
    let model = Script::steady();
    let p = pipeline(&model, fast(), settings());
    for i in 0..3 {
        queue_episode(&w, &p, &format!("Episode {i}")).await;
    }

    let limited = p.run_queue(&w.caller(), w.tenant, LONG, 2).await.unwrap();
    assert_eq!(limited.stages, 2);
    assert_eq!(limited.stopped, QueueStop::StageLimit);
    assert!(limited.left_due.stages >= 1, "{limited:?}");

    let late = p
        .run_queue(&w.caller(), w.tenant, Duration::ZERO, 10)
        .await
        .unwrap();
    assert_eq!(late.stages, 0);
    assert_eq!(late.stopped, QueueStop::Deadline);
    assert_eq!(late.left_due, limited.left_due);

    let rest = p.run_queue(&w.caller(), w.tenant, LONG, 100).await.unwrap();
    assert_eq!(rest.stopped, QueueStop::Empty);
    assert_eq!(limited.stages + rest.stages, 6);
}

#[tokio::test]
async fn a_stage_running_at_the_deadline_is_abandoned_and_the_next_worker_finishes_it_after_the_lease()
 {
    let w = World::new().await;
    let hung = Arc::new(AtomicUsize::new(0));
    let model = {
        let hung = hung.clone();
        Script::new(move |r| {
            let reply = canned(r);
            let first = r.schema["properties"].get("mentions").is_some()
                && hung.fetch_add(1, Ordering::SeqCst) == 0;
            Box::pin(async move {
                if first {
                    std::future::pending::<()>().await;
                }
                Ok(reply)
            })
        })
    };
    // The lease is 40 seconds, and the stage is given 100 ms and a grace of
    // 100 ms.
    let queue = QueueSettings {
        deadline_grace: Duration::from_millis(100),
        ..settings()
    };
    let p = pipeline(&model, fast(), queue);
    let episode = queue_episode(&w, &p, "Jo's account owns Acme Ltd.").await;

    let report = p
        .run_queue(&w.caller(), w.tenant, Duration::from_millis(100), 10)
        .await
        .unwrap();

    assert_eq!(report.abandoned, 1);
    assert_eq!(report.stopped, QueueStop::Deadline);
    assert_eq!(count(&w, "node").await, 0, "nothing was committed");
    let records = w.stage_records_of(SCOPE, episode).await;
    assert_eq!(records[0].status, StageStatus::Running);
    // The lease has not ended, so the stage is not due.
    assert_eq!(report.left_due.stages, 0);
    let early = p.run_queue(&w.caller(), w.tenant, LONG, 10).await.unwrap();
    assert_eq!(early.stages, 0);

    pass(&w, Duration::from_secs(40)).await;
    let next = p.run_queue(&w.caller(), w.tenant, LONG, 10).await.unwrap();
    assert_eq!(next.succeeded, 2, "{next:?}");
    assert_eq!(count(&w, "node").await, 2);
}

#[tokio::test]
async fn a_lease_that_a_crashed_worker_left_ends_and_another_worker_finishes_the_stage() {
    let w = World::new().await;
    let model = Script::steady();
    let p = pipeline(&model, fast(), settings());
    let episode = queue_episode(&w, &p, "Jo's account owns Acme Ltd.").await;
    // A worker claims the stage and dies: it never finishes the record.
    let dead = w
        .caller()
        .claim_stage(w.tenant, None, LONG)
        .await
        .unwrap()
        .expect("a stage is due");
    assert_eq!(dead.attempts, 1);

    let early = p.run_queue(&w.caller(), w.tenant, LONG, 10).await.unwrap();
    assert_eq!(early.stages, 0, "the lease has not ended");

    pass(&w, LONG).await;
    let late = p.run_queue(&w.caller(), w.tenant, LONG, 10).await.unwrap();
    assert_eq!(late.succeeded, 2);
    let records = w.stage_records_of(SCOPE, episode).await;
    assert_eq!(records[0].attempts, 2, "the second claim counted");
    assert!(records.iter().all(|r| r.status == StageStatus::Succeeded));
}

#[tokio::test]
async fn a_failure_waits_twice_as_long_each_time_and_the_last_attempt_stays_failed() {
    let w = World::new().await;
    let model = Script::failing(|| ModelError::Network {
        reason: "down".into(),
    });
    let timing = Timing {
        max_attempts: 3,
        retry_for: Duration::ZERO,
        ..fast()
    };
    let queue = QueueSettings {
        retry_backoff: Duration::from_secs(400),
        ..settings()
    };
    let p = pipeline(&model, timing, queue);
    let episode = queue_episode(&w, &p, "Jo's account owns Acme Ltd.").await;

    let first = p.run_queue(&w.caller(), w.tenant, LONG, 10).await.unwrap();
    assert_eq!((first.stages, first.retried), (1, 1));
    assert_eq!(first.left_due.stages, 0, "the retry is not due yet");
    let record = &w.stage_records_of(SCOPE, episode).await[0];
    assert_eq!(record.status, StageStatus::Retry);
    let wait = |r: &gnomon::StageRecord| {
        (r.retry_at.unwrap().as_millisecond() - r.updated_at.as_millisecond()) as f64 / 1000.0
    };
    assert!((wait(record) - 400.0).abs() < 0.01, "{}", wait(record));

    assert_eq!(
        p.run_queue(&w.caller(), w.tenant, LONG, 10)
            .await
            .unwrap()
            .stages,
        0
    );
    pass(&w, Duration::from_secs(400)).await;
    let second = p.run_queue(&w.caller(), w.tenant, LONG, 10).await.unwrap();
    assert_eq!((second.stages, second.retried), (1, 1));
    let record = &w.stage_records_of(SCOPE, episode).await[0];
    assert!((wait(record) - 800.0).abs() < 0.01, "{}", wait(record));

    pass(&w, Duration::from_secs(800)).await;
    let third = p.run_queue(&w.caller(), w.tenant, LONG, 10).await.unwrap();
    assert_eq!((third.stages, third.failed), (1, 1));
    let record = &w.stage_records_of(SCOPE, episode).await[0];
    assert_eq!(record.status, StageStatus::Failed);
    assert_eq!(record.attempts, 3);
    assert_eq!(record.last_error.as_ref().unwrap().code, "model.network");

    // It stays failed, and visible.
    pass(&w, Duration::from_secs(3600)).await;
    let after = p.run_queue(&w.caller(), w.tenant, LONG, 10).await.unwrap();
    assert_eq!(after.stages, 0);
    assert_eq!(after.left_due.stages, 0);
    assert_eq!(
        model.calls(),
        3,
        "the Mentions call of each attempt, and nothing after"
    );
}

/// An operator can raise `max_output_tokens` while attempts are left, so a
/// cut-off reply does not fail the stage for good before the last one.
#[tokio::test]
async fn a_cut_off_reply_leaves_the_stage_to_the_queue_until_its_last_attempt() {
    let w = World::new().await;
    let model = Script::failing(|| ModelError::CutOff);
    let timing = Timing {
        max_attempts: 2,
        retry_for: Duration::ZERO,
        ..fast()
    };
    let p = pipeline(&model, timing, settings());
    let episode = queue_episode(&w, &p, "Jo's account owns Acme Ltd.").await;

    let first = p.run_queue(&w.caller(), w.tenant, LONG, 1).await.unwrap();
    assert_eq!((first.stages, first.retried, first.failed), (1, 1, 0));
    let record = &w.stage_records_of(SCOPE, episode).await[0];
    assert_eq!(record.status, StageStatus::Retry);
    assert_eq!(record.last_error.as_ref().unwrap().code, "model.cut_off");

    let last = p.run_queue(&w.caller(), w.tenant, LONG, 1).await.unwrap();
    assert_eq!((last.stages, last.retried, last.failed), (1, 0, 1));
    let record = &w.stage_records_of(SCOPE, episode).await[0];
    assert_eq!(record.status, StageStatus::Failed);
    assert_eq!(model.calls(), 2);
}

#[tokio::test]
async fn a_refusal_is_never_retried() {
    let w = World::new().await;
    let model = Script::failing(|| ModelError::Refused {
        category: None,
        words: None,
    });
    let p = pipeline(&model, fast(), settings());
    let episode = queue_episode(&w, &p, "Jo's account owns Acme Ltd.").await;

    let report = p.run_queue(&w.caller(), w.tenant, LONG, 10).await.unwrap();

    assert_eq!((report.stages, report.failed, report.retried), (1, 1, 0));
    let record = &w.stage_records_of(SCOPE, episode).await[0];
    assert_eq!(record.status, StageStatus::Failed);
    assert_eq!(record.attempts, 1);
    assert_eq!(record.last_error.as_ref().unwrap().code, "model.refused");
    let calls = model.calls();
    assert_eq!(
        p.run_queue(&w.caller(), w.tenant, LONG, 10)
            .await
            .unwrap()
            .stages,
        0
    );
    assert_eq!(model.calls(), calls);
}

#[tokio::test]
async fn two_workers_never_run_a_stage_twice() {
    let w = World::new().await;
    let model = Script::steady();
    let p = pipeline(&model, fast(), settings());
    let mut episodes = Vec::new();
    for i in 0..4 {
        episodes.push(queue_episode(&w, &p, &format!("Episode {i}")).await);
    }
    let (a, b) = (w.caller(), w.caller());

    let (one, two) = tokio::join!(
        p.run_queue(&a, w.tenant, LONG, 100),
        p.run_queue(&b, w.tenant, LONG, 100),
    );

    let (one, two) = (one.unwrap(), two.unwrap());
    // Two graph writes in one Scope may conflict. That attempt is retried.
    let rest = p.run_queue(&a, w.tenant, LONG, 100).await.unwrap();
    assert_eq!(one.succeeded + two.succeeded + rest.succeeded, 8);
    assert_eq!(one.failed + two.failed + rest.failed, 0);
    // A stage claimed twice would have an attempt no retry accounts for.
    let mut extra = 0;
    for e in episodes {
        for r in w.stage_records_of(SCOPE, e).await {
            assert_eq!(r.status, StageStatus::Succeeded);
            extra += usize::try_from(r.attempts - 1).unwrap();
        }
    }
    assert_eq!(extra, one.retried + two.retried + rest.retried);
}

#[tokio::test]
async fn an_erasure_queues_maintain_once_and_a_run_clears_the_request() {
    let w = World::new().await;
    let model = Script::steady();
    let p = pipeline(&model, fast(), settings());
    let first = queue_episode(&w, &p, "Jo's account owns Acme Ltd.").await;
    let _second = queue_episode(&w, &p, "Jo's account owns Acme Ltd, again.").await;
    p.run_queue(&w.caller(), w.tenant, LONG, 100).await.unwrap();
    assert_eq!(w.caller().count_due(w.tenant).await.unwrap().maintains, 0);

    w.erase(first).await;

    assert_eq!(w.caller().count_due(w.tenant).await.unwrap().maintains, 1);
    let report = p.run_queue(&w.caller(), w.tenant, LONG, 100).await.unwrap();
    assert_eq!(report.maintained, 1);
    assert_eq!(report.stopped, QueueStop::Empty);
    assert_eq!(report.left_due.maintains, 0);
    let again = p.run_queue(&w.caller(), w.tenant, LONG, 100).await.unwrap();
    assert_eq!(again.maintained, 0);
}

#[tokio::test]
async fn an_erasure_that_leaves_episodes_and_no_node_queues_maintain() {
    let w = World::new().await;
    let e = w.episode(at(2024, 1, 1), None).await;
    // F stays and writes nothing.
    w.episode(at(2024, 1, 2), None).await;
    w.node("account", e, ValidTime::UNKNOWN, json!({ "plan": "basic" }))
        .await;

    let erased = w.erase(e).await;

    assert_eq!(erased.erased_nodes.len(), 1);
    assert_eq!(w.caller().count_due(w.tenant).await.unwrap().maintains, 1);
}

#[tokio::test]
async fn an_erasure_that_leaves_a_node_and_no_episode_queues_maintain() {
    let w = World::new().await;
    let e = w.episode(at(2024, 1, 1), None).await;
    w.node("account", e, ValidTime::UNKNOWN, json!({ "plan": "basic" }))
        .await;
    // A Node no Episode describes stays.
    w.bare_node_in(SCOPE, "account").await;

    w.erase(e).await;

    assert_eq!(w.caller().count_due(w.tenant).await.unwrap().maintains, 1);
}

#[tokio::test]
async fn an_erasure_of_a_scope_clears_its_maintain_request_and_no_other_scopes() {
    let w = World::new().await;
    // An Erasure in each Scope that leaves the Scope something queues
    // maintain for it.
    let s1 = w.episode(at(2024, 1, 1), None).await;
    w.episode(at(2024, 1, 2), None).await;
    w.node(
        "account",
        s1,
        ValidTime::UNKNOWN,
        json!({ "plan": "basic" }),
    )
    .await;
    let b1 = w
        .episode_in("billing", at(2024, 1, 3), "billing's Episode")
        .await;
    w.episode_in("billing", at(2024, 1, 4), "billing's other Episode")
        .await;
    w.node_in("billing", "company", b1, json!({ "name": "Acme" }))
        .await;
    w.erase(s1).await;
    w.worker_in("billing")
        .erase_episode(w.tenant, b1)
        .await
        .unwrap();
    // A user of both Scopes sees both requests.
    let both = w.seeing(&[SCOPE, "billing"]);
    assert_eq!(both.count_due(w.tenant).await.unwrap().maintains, 2);

    w.erase_scope("billing").await;

    // billing has nothing left to rebuild, and support's request stays.
    let claim = both
        .claim_maintain(w.tenant, Duration::from_secs(600))
        .await
        .unwrap()
        .expect("support is still due");
    assert_eq!(claim.scope, Scope::new(SCOPE));
    assert!(
        both.claim_maintain(w.tenant, Duration::from_secs(600))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn an_erasure_during_a_run_leaves_the_scope_due() {
    let w = World::new().await;
    let model = Script::steady();
    let p = pipeline(&model, fast(), settings());
    let episode = queue_episode(&w, &p, "Jo's account owns Acme Ltd.").await;
    queue_episode(&w, &p, "Another Episode keeps the Scope.").await;
    p.run_queue(&w.caller(), w.tenant, LONG, 100).await.unwrap();
    w.caller()
        .schedule_maintain(w.tenant, Duration::from_secs(3600))
        .await
        .unwrap();
    let claim = w
        .caller()
        .claim_maintain(w.tenant, LONG)
        .await
        .unwrap()
        .expect("a never-run Scope is due");
    assert_eq!(claim.scope, Scope::new(SCOPE));
    assert!(
        w.caller()
            .claim_maintain(w.tenant, LONG)
            .await
            .unwrap()
            .is_none()
    );

    w.erase(episode).await;
    w.caller()
        .finish_maintain(
            w.tenant,
            &claim,
            &MaintainOutcome::Succeeded {
                next: Some(Duration::from_secs(3600)),
            },
        )
        .await
        .unwrap();

    assert_eq!(w.caller().count_due(w.tenant).await.unwrap().maintains, 1);
    // A finish for a claim that another has replaced is refused.
    let err = w
        .caller()
        .finish_maintain(w.tenant, &claim, &MaintainOutcome::Succeeded { next: None })
        .await
        .unwrap_err();
    assert!(matches!(err, gnomon::Error::StageClaimLost(_)), "{err:?}");
}

#[tokio::test]
async fn a_stale_worker_cannot_finish_a_claim_made_after_a_success() {
    let w = World::new().await;
    let caller = w.caller();
    caller
        .schedule_maintain(w.tenant, Duration::from_secs(3600))
        .await
        .unwrap();
    let claim = async |lease| {
        caller
            .claim_maintain(w.tenant, lease)
            .await
            .unwrap()
            .expect("the Scope is due")
    };
    // Due again a microsecond after it succeeds.
    let succeeded = MaintainOutcome::Succeeded {
        next: Some(Duration::from_micros(1)),
    };

    // A's lease lapses at once. B takes the run over and succeeds, and C
    // claims the next one.
    let a = claim(Duration::ZERO).await;
    let b = claim(LONG).await;
    caller
        .finish_maintain(w.tenant, &b, &succeeded)
        .await
        .unwrap();
    let c = claim(LONG).await;

    let err = caller
        .finish_maintain(w.tenant, &a, &succeeded)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::StageClaimLost(_)), "{err:?}");
    caller
        .finish_maintain(w.tenant, &c, &succeeded)
        .await
        .expect("C still holds its claim");
}

#[tokio::test]
async fn a_maintain_request_accepts_and_refuses_a_finish_in_each_state() {
    let w = World::new().await;
    let caller = w.caller();
    let claim = async |lease| caller.claim_maintain(w.tenant, lease).await.unwrap();
    let finish = async |claim: &MaintainClaim, outcome: &MaintainOutcome| {
        caller.finish_maintain(w.tenant, claim, outcome).await
    };
    let lost = |result: Result<(), Error>| {
        assert!(
            matches!(result, Err(Error::StageClaimLost(_))),
            "{result:?}"
        );
    };
    let succeeded = MaintainOutcome::Succeeded { next: None };
    let failed = |retry_after| MaintainOutcome::Failed {
        error_code: "store_error".into(),
        retry_after,
    };
    // An Episode that stays, so that an Erasure leaves something to rebuild.
    w.episode(at(2024, 1, 1), None).await;
    let spare = [
        w.episode(at(2024, 1, 2), None).await,
        w.episode(at(2024, 1, 3), None).await,
    ];

    // No request.
    assert!(claim(LONG).await.is_none());

    // Due, then leased.
    caller
        .schedule_maintain(w.tenant, Duration::from_secs(3600))
        .await
        .unwrap();
    let first = claim(Duration::ZERO).await.expect("due");
    assert_eq!(first.attempt, 1);

    // The lease expired. A second claim takes the run over, and only it
    // finishes.
    let second = claim(LONG).await.expect("the lease expired");
    assert_eq!(second.attempt, 2);
    assert!(claim(LONG).await.is_none(), "leased");
    lost(finish(&first, &succeeded).await);
    lost(finish(&first, &failed(Duration::ZERO)).await);

    // Waiting after a failure: not due, and no longer claimed.
    finish(&second, &failed(Duration::from_secs(3600)))
        .await
        .unwrap();
    assert!(claim(LONG).await.is_none());
    lost(finish(&second, &succeeded).await);

    // Asked for again while waiting, so due at once. Then asked for again
    // while leased: still leased, and due at once after the success.
    w.erase(spare[0]).await;
    lost(finish(&second, &succeeded).await);
    let third = claim(LONG).await.expect("an Erasure asked");
    assert_eq!(third.attempt, 3);
    w.erase(spare[1]).await;
    assert!(claim(LONG).await.is_none(), "leased");
    finish(&third, &succeeded).await.unwrap();

    // A lease that expired, which no one replaced, still finishes.
    let fourth = claim(Duration::ZERO).await.expect("asked while leased");
    assert_eq!(fourth.attempt, 1);
    finish(&fourth, &succeeded).await.unwrap();

    // Idle.
    assert!(claim(LONG).await.is_none());
    lost(finish(&fourth, &succeeded).await);
}

#[tokio::test]
async fn a_claim_from_before_an_erasure_of_its_scope_cannot_finish_a_later_one() {
    let w = World::new().await;
    let caller = w.caller();
    let claim = async || {
        caller
            .schedule_maintain(w.tenant, Duration::from_secs(3600))
            .await
            .unwrap();
        caller
            .claim_maintain(w.tenant, LONG)
            .await
            .unwrap()
            .expect("a never-run Scope is due")
    };
    let succeeded = MaintainOutcome::Succeeded { next: None };
    w.episode(at(2024, 1, 1), None).await;
    let old = claim().await;

    // The Erasure deletes the request, so the next one counts from 1 again.
    w.erase_scope(SCOPE).await;
    let new = claim().await;
    assert_eq!(new.attempt, old.attempt);

    let err = caller
        .finish_maintain(w.tenant, &old, &succeeded)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::StageClaimLost(_)), "{err:?}");
    caller
        .finish_maintain(w.tenant, &new, &succeeded)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_schedule_runs_maintain_for_a_new_scope_and_again_after_the_interval() {
    let w = World::new().await;
    let model = Script::steady();
    let queue = QueueSettings {
        maintain_every: Some(Duration::from_secs(500)),
        ..settings()
    };
    let p = pipeline(&model, fast(), queue);

    let first = p.run_queue(&w.caller(), w.tenant, LONG, 10).await.unwrap();
    assert_eq!(first.maintained, 1);
    let second = p.run_queue(&w.caller(), w.tenant, LONG, 10).await.unwrap();
    assert_eq!(second.maintained, 0, "not due again yet");

    pass(&w, Duration::from_secs(500)).await;
    let third = p.run_queue(&w.caller(), w.tenant, LONG, 10).await.unwrap();
    assert_eq!(third.maintained, 1);
}

#[tokio::test]
async fn the_worker_loop_stops_claiming_when_it_is_told_to_and_leaves_no_stage_running() {
    let w = World::new().await;
    let held = Held::new(|r| about(r, "Episode 1"));
    let p = pipeline(&held.model, fast(), settings());
    let mut episodes = Vec::new();
    for i in 0..3 {
        episodes.push(queue_episode(&w, &p, &format!("Episode {i}")).await);
    }
    let stop = Stop::new();
    let worker = WorkerSettings {
        batch_deadline: LONG,
        batch_stages: 100,
        poll_interval: Duration::from_millis(20),
    };
    let caller = w.caller();

    let (report, ()) = tokio::join!(p.work(&caller, w.tenant, &worker, &stop), async {
        // It is told to stop while the second Episode's stage runs.
        held.entered.notified().await;
        stop.stop();
        held.open();
    });

    assert!(report.stages >= 1 && report.stages < 6, "{report:?}");
    assert_eq!(report.abandoned, 0);
    let mut unfinished = 0;
    for e in episodes {
        for r in w.stage_records_of(SCOPE, e).await {
            assert_ne!(r.status, StageStatus::Running, "{r:?}");
            unfinished += usize::from(r.status != StageStatus::Succeeded);
        }
    }
    assert!(unfinished > 0, "it stopped before the queue was empty");

    // A worker with a fresh flag finishes the rest.
    let fresh = Stop::new();
    let finish = async {
        loop {
            if w.caller().count_due(w.tenant).await.unwrap().stages == 0 {
                fresh.stop();
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let (rest, ()) = tokio::join!(p.work(&caller, w.tenant, &worker, &fresh), finish);
    assert_eq!(report.succeeded + rest.succeeded, 6);
}

/// A model that writes any Node Summary it is asked for.
fn summarizer() -> Arc<Script> {
    Script::new(|r| {
        assert!(r.schema["properties"].get("summary").is_some(), "{r:?}");
        Box::pin(async {
            Ok(ModelReply::new(
                json!({ "summary": "Jo's account." }).to_string(),
            ))
        })
    })
}

/// A Scope with one Node that has no Summary, due for `maintain`.
async fn due_for_maintain(w: &World) {
    let ep = w.episode(at(2024, 1, 1), None).await;
    w.node("account", ep, ValidTime::UNKNOWN, json!({ "name": "Jo" }))
        .await;
    w.caller()
        .schedule_maintain(w.tenant, Duration::from_secs(3600))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_maintain_run_the_store_fails_records_a_conflict_and_a_lost_connection_apart() {
    let w = World::new().await;
    due_for_maintain(&w).await;
    let model = summarizer();
    let p = pipeline(&model, fast(), settings());
    let admin = w.db.admin().await;
    // Each insert of a Summary fails, first with a serialization failure,
    // then by losing its connection.
    for (fail, code) in [
        (
            "raise exception using errcode = 'serialization_failure'",
            "store.conflict",
        ),
        (
            "perform pg_terminate_backend(pg_backend_pid())",
            "store.unavailable",
        ),
    ] {
        admin
            .batch_execute(&format!(
                "create or replace function public.fail_summary() returns trigger
                   language plpgsql security definer as $$ begin {fail}; return new; end $$;
                 create or replace trigger fail_summary before insert on gnomon.summary
                   for each row execute function public.fail_summary();"
            ))
            .await
            .unwrap();

        let report = p.run_queue(&w.caller(), w.tenant, LONG, 1).await.unwrap();

        assert_eq!(report.maintained, 1, "{report:?}");
        let recorded: Option<String> = admin
            .query_one("select last_error_code from gnomon.maintain_request", &[])
            .await
            .unwrap()
            .get(0);
        assert_eq!(recorded.as_deref(), Some(code));
    }
}

#[tokio::test]
async fn a_maintain_run_at_the_deadline_is_abandoned() {
    let w = World::new().await;
    due_for_maintain(&w).await;
    let hung = Script::new(|_| Box::pin(std::future::pending()));
    let p = pipeline(
        &hung,
        fast(),
        QueueSettings {
            deadline_grace: Duration::from_millis(100),
            ..settings()
        },
    );

    let report = p
        .run_queue(&w.caller(), w.tenant, Duration::from_millis(200), 10)
        .await
        .unwrap();

    assert_eq!((report.maintained, report.abandoned), (0, 1), "{report:?}");
    assert_eq!(report.stopped, QueueStop::Deadline);
}

#[tokio::test]
async fn the_worker_loop_adds_up_what_each_call_ran() {
    let w = World::new().await;
    // The model refuses the first Episode, which fails for good. Its first
    // call for the second fails in a way that may pass, so that stage runs
    // twice, and then both of its stages succeed. `maintain` runs once.
    let flaked = Arc::new(AtomicUsize::new(0));
    let flakes = flaked.clone();
    let model = Script::new(move |r| {
        let text = &r.messages[0].text;
        let refused = text.contains("REFUSE");
        let flaky = text.contains("FLAKY") && flakes.fetch_add(1, Ordering::SeqCst) == 0;
        let reply = if r.schema["properties"].get("summary").is_some() {
            ModelReply::new(json!({ "summary": "A summary." }).to_string())
        } else {
            canned(r)
        };
        Box::pin(async move {
            if refused {
                return Err(ModelError::Refused {
                    category: None,
                    words: None,
                });
            }
            if flaky {
                return Err(ModelError::Network {
                    reason: "dropped".into(),
                });
            }
            Ok(reply)
        })
    });
    let p = pipeline(&model, fast(), settings());
    let refused = queue_episode(&w, &p, "REFUSE this one.").await;
    let fine = queue_episode(&w, &p, "FLAKY: Jo's account owns Acme Ltd.").await;
    w.caller()
        .schedule_maintain(w.tenant, Duration::from_secs(3600))
        .await
        .unwrap();
    let stop = Stop::new();
    // The loop waits only after a call that found nothing due, so this wait
    // comes once, at the end, and the stop cuts it short.
    let worker = WorkerSettings {
        batch_deadline: LONG,
        batch_stages: 1,
        poll_interval: LONG,
    };
    let caller = w.caller();
    // Stop once every stage has ended and nothing is due.
    let until_done = async {
        loop {
            let ended = |records: Vec<gnomon::StageRecord>, n: usize| {
                records.len() == n
                    && records
                        .iter()
                        .all(|r| matches!(r.status, StageStatus::Succeeded | StageStatus::Failed))
            };
            let due = w.caller().count_due(w.tenant).await.unwrap();
            if ended(w.stage_records_of(SCOPE, refused).await, 1)
                && ended(w.stage_records_of(SCOPE, fine).await, 2)
                && (due.stages, due.maintains) == (0, 0)
            {
                stop.stop();
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };

    let (report, ()) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(p.work(&caller, w.tenant, &worker, &stop), until_done)
    })
    .await
    .expect("no wait between calls that ran something");

    assert_eq!(
        (
            report.stages,
            report.succeeded,
            report.retried,
            report.failed,
            report.maintained,
            report.abandoned,
            report.errors
        ),
        (4, 2, 1, 1, 1, 0, 0),
        "{report:?}"
    );
}

#[tokio::test]
async fn the_worker_loop_counts_the_stages_it_abandons_and_the_calls_that_fail() {
    let w = World::new().await;
    let hung = Script::new(|_| Box::pin(std::future::pending()));
    let p = pipeline(
        &hung,
        fast(),
        QueueSettings {
            deadline_grace: Duration::from_millis(50),
            ..settings()
        },
    );
    queue_episode(&w, &p, "Jo's account owns Acme Ltd.").await;
    let worker = WorkerSettings {
        batch_deadline: Duration::from_millis(100),
        batch_stages: 10,
        poll_interval: Duration::from_millis(20),
    };
    let caller = w.caller();
    let stop_after = |stop: &Stop, wait: u64| {
        let stop = stop.clone();
        async move {
            tokio::time::sleep(Duration::from_millis(wait)).await;
            stop.stop();
        }
    };

    // The stage is still running at the deadline, and its lease outlasts the
    // rest of the loop.
    let stop = Stop::new();
    let (report, ()) = tokio::join!(
        p.work(&caller, w.tenant, &worker, &stop),
        stop_after(&stop, 1000)
    );
    assert_eq!((report.stages, report.abandoned), (0, 1), "{report:?}");
    assert_eq!(report.errors, 0);

    // A call for a Tenant the worker is not for fails, each time.
    let stop = Stop::new();
    let other = gnomon::TenantId(uuid::Uuid::new_v4());
    let (report, ()) = tokio::join!(
        p.work(&caller, other, &worker, &stop),
        stop_after(&stop, 300)
    );
    assert!(report.errors >= 1, "{report:?}");
    assert_eq!(report.stages, 0);
    // Each of those calls failed as this one does.
    let err = p.run_queue(&caller, other, LONG, 10).await.unwrap_err();
    assert!(
        matches!(
            err,
            gnomon::pipeline::PipelineError::Store(gnomon::Error::TenantMismatch(_))
        ),
        "{err:?}"
    );
}

/// As in `add_episode.rs`, for the stage the queue runs.
#[tokio::test]
async fn a_queued_stage_does_not_sleep_past_its_deadline_for_a_retry_after() {
    let w = World::new().await;
    let model = Script::failing(|| ModelError::Status {
        status: 429,
        code: None,
        retry_after: Some(Duration::from_secs(20)),
    });
    let timing = Timing {
        stage_deadline: Duration::from_secs(10),
        ..fast()
    };
    // The default budget, whose longest wait is over the 20 seconds.
    let p = Pipeline::new(Models::new(model.clone(), model.clone()), ontology())
        .with_timing(timing)
        .with_queue(settings());
    let episode = queue_episode(&w, &p, "Jo's account owns Acme Ltd.").await;

    let report = p.run_queue(&w.caller(), w.tenant, LONG, 1).await.unwrap();

    assert_eq!(report.stages, 1);
    let record = &w.stage_records_of(SCOPE, episode).await[0];
    let error = record.last_error.as_ref().unwrap();
    assert_eq!(
        (error.code.as_str(), error.status),
        ("model.status", Some(429))
    );
    assert_eq!(model.calls(), 1);
}

/// An Erasure in another Scope that reaches this one and deletes nothing of
/// it asks for no run here. So a `maintain` run whose every reading such an
/// Erasure outdated is recorded as failed and is due again (ADR-0054).
#[tokio::test]
async fn a_maintain_run_that_erasures_kept_from_writing_a_summary_is_due_again() {
    const BILLING: &str = "billing";
    let w = Arc::new(World::new().await);
    due_for_maintain(&w).await;
    let ours = w.episode(at(2024, 1, 1), None).await;
    let acme = w
        .node(
            "company",
            ours,
            ValidTime::UNKNOWN,
            json!({ "name": "Acme" }),
        )
        .await;
    let named = w.episode_in(BILLING, at(2024, 1, 2), "a name").await;
    let theirs = w
        .node_in(BILLING, "account", named, json!({ "name": "Bo" }))
        .await;
    w.edge_in(SCOPE, theirs, acme, ours, json!({ "share": 1 }))
        .await;
    // Each states a plan of billing's Node, so its Erasure reaches the Edge's
    // Scope and takes no name. One for the first call for each of the two
    // Nodes, and one for each rerun.
    let mut plans = Vec::new();
    for day in 1..=8 {
        let plan = w.episode_in(BILLING, at(2024, 2, day), "a plan").await;
        w.worker_in(BILLING)
            .write_node(
                w.tenant,
                theirs,
                &Patch::new(plan, ValidTime::UNKNOWN, values(json!({ "plan": "pro" }))),
            )
            .await
            .unwrap();
        plans.push(plan);
    }
    let plans = Arc::new(Mutex::new(plans));
    let model = Script::new({
        let (w, plans) = (w.clone(), plans.clone());
        move |_| {
            let (w, plan) = (w.clone(), plans.lock().unwrap().pop());
            Box::pin(async move {
                if let Some(plan) = plan {
                    w.worker_in(BILLING)
                        .erase_episode(w.tenant, plan)
                        .await
                        .unwrap();
                }
                let reply = json!({ "summary": "An account." });
                Ok(ModelReply::new(reply.to_string()))
            })
        }
    });
    let p = pipeline(&model, fast(), settings());
    let admin = w.db.admin().await;
    let recorded = async || -> Option<String> {
        admin
            .query_one(
                "select last_error_code from gnomon.maintain_request where scope = 'support'",
                &[],
            )
            .await
            .unwrap()
            .get(0)
    };

    let report = p.run_queue(&w.caller(), w.tenant, LONG, 1).await.unwrap();

    assert_eq!(report.maintained, 1, "{report:?}");
    assert_eq!(model.calls(), 8, "four readings of each Node");
    assert!(plans.lock().unwrap().is_empty());
    assert_eq!(count(&w, "summary").await, 0);
    assert_eq!(
        recorded().await.as_deref(),
        Some("store.erasure_count_moved")
    );
    assert_eq!(report.left_due.maintains, 1, "{report:?}");

    let report = p.run_queue(&w.caller(), w.tenant, LONG, 1).await.unwrap();

    assert_eq!(report.maintained, 1, "{report:?}");
    assert_eq!(count(&w, "summary").await, 2);
    assert_eq!(recorded().await, None);
    assert_eq!(report.left_due.maintains, 0, "{report:?}");
}

/// The words of the Episodes the model was asked to mention, in the order of
/// the calls.
fn extracted(model: &Script, words: &[&'static str]) -> Vec<&'static str> {
    model
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter(|r| r.schema["properties"].get("mentions").is_some())
        .map(|r| {
            let prompt = format!("{r:?}");
            *words.iter().find(|w| prompt.contains(**w)).unwrap()
        })
        .collect()
}

/// A model call that waits: the steady model, except that the calls
/// `holds` names wait until the gate opens.
struct Held {
    model: Arc<Script>,
    entered: Arc<Notify>,
    gate: Arc<Semaphore>,
}

impl Held {
    fn new(holds: impl Fn(&ModelRequest) -> bool + Send + Sync + 'static) -> Held {
        let entered = Arc::new(Notify::new());
        let gate = Arc::new(Semaphore::new(0));
        let model = {
            let (entered, gate) = (entered.clone(), gate.clone());
            Script::new(move |r| {
                let reply = canned(r);
                let held = holds(r);
                let (entered, gate) = (entered.clone(), gate.clone());
                Box::pin(async move {
                    if held {
                        entered.notify_one();
                        let _open = gate.acquire().await.unwrap();
                    }
                    Ok(reply)
                })
            })
        };
        Held {
            model,
            entered,
            gate,
        }
    }

    fn open(&self) {
        self.gate.add_permits(1);
    }
}

fn asks_for(request: &ModelRequest, property: &str) -> bool {
    request.schema["properties"].get(property).is_some()
}

fn about(request: &ModelRequest, word: &str) -> bool {
    format!("{request:?}").contains(word)
}

const MORNING: &str = "In the morning, Jo's account owns Acme Ltd.";
const EVENING: &str = "In the evening, Jo's account owns Acme Ltd.";

/// The first Episode's Extraction is in a model call, so the second Episode is
/// ready first. A second worker leaves it alone (ADR-0036).
#[tokio::test]
async fn two_workers_apply_a_scopes_queued_episodes_in_arrival_order() {
    let w = World::new().await;
    let held = Held::new(|r| about(r, "morning"));
    let p = pipeline(&held.model, fast(), settings());
    queue_episode(&w, &p, MORNING).await;
    queue_episode(&w, &p, EVENING).await;

    let (caller, other) = (w.caller(), w.worker_in(SCOPE));
    let (first, second) = tokio::join!(p.run_queue(&caller, w.tenant, LONG, 10), async {
        held.entered.notified().await;
        let report = p.run_queue(&other, w.tenant, LONG, 10).await;
        held.open();
        report
    });

    let second = second.unwrap();
    assert_eq!(second.stages, 0, "{second:?}");
    assert_eq!(second.left_due.stages, 0, "{second:?}");
    assert_eq!(first.unwrap().succeeded, 4);
    assert_eq!(
        extracted(&held.model, &["morning", "evening"]),
        ["morning", "evening"]
    );
}

#[tokio::test]
async fn a_waiting_call_runs_beside_a_queued_extraction_of_its_scope() {
    let w = World::new().await;
    let held = Held::new(|r| about(r, "morning"));
    let p = pipeline(&held.model, fast(), settings());
    queue_episode(&w, &p, MORNING).await;

    let (caller, other) = (w.caller(), w.worker_in(SCOPE));
    let mut waiting = AddEpisode::new(Scope::new(SCOPE), EVENING, at(2024, 3, 2));
    waiting.tenant = Some(w.tenant);
    let (worker, result) = tokio::join!(p.run_queue(&caller, w.tenant, LONG, 10), async {
        held.entered.notified().await;
        let result = p.add_episode(&other, waiting).await;
        held.open();
        result
    });

    assert!(result.unwrap().is_complete());
    assert_eq!(worker.unwrap().succeeded, 2);
}

#[tokio::test]
async fn a_waiting_call_for_an_episode_the_order_holds_back_gets_it_as_pending() {
    let w = World::new().await;
    let held = Held::new(|r| about(r, "morning"));
    let p = pipeline(&held.model, fast(), settings());
    queue_episode(&w, &p, MORNING).await;
    let evening = queue_episode(&w, &p, EVENING).await;

    let mut again = AddEpisode::new(Scope::new(SCOPE), EVENING, at(2024, 3, 1));
    again.tenant = Some(w.tenant);
    again.id = Some(evening);
    let result = p.add_episode(&w.caller(), again).await.unwrap();
    assert!(!result.is_complete(), "{result:?}");
    assert!(
        result
            .stages
            .iter()
            .all(|s| matches!(s.report, StageReport::Pending)),
        "{result:?}"
    );
    assert_eq!(held.model.calls(), 0);

    // It is still in the order: a second worker leaves it alone while the
    // first Episode's Extraction runs.
    let (caller, other) = (w.caller(), w.worker_in(SCOPE));
    let (first, second) = tokio::join!(p.run_queue(&caller, w.tenant, LONG, 10), async {
        held.entered.notified().await;
        let report = p.run_queue(&other, w.tenant, LONG, 10).await;
        held.open();
        report
    });
    assert_eq!(second.unwrap().stages, 0);
    assert_eq!(first.unwrap().succeeded, 4);
}

/// Extraction of an Episode that says `morning` fails as a rate limit does.
#[tokio::test]
async fn a_queued_extraction_waiting_for_a_retry_holds_back_its_scope_alone() {
    let w = World::new().await;
    let model = Script::new(|r| {
        let reply = canned(r);
        let fails = about(r, "morning");
        Box::pin(async move {
            if fails {
                Err(ModelError::Status {
                    status: 429,
                    code: None,
                    retry_after: None,
                })
            } else {
                Ok(reply)
            }
        })
    });
    let queue = QueueSettings {
        retry_backoff: Duration::from_secs(3600),
        ..settings()
    };
    let p = pipeline(&model, fast(), queue);
    queue_episode(&w, &p, MORNING).await;
    let evening = queue_episode(&w, &p, EVENING).await;
    let mut billing = AddEpisode::new(
        Scope::new("billing"),
        "At noon, Jo's account owns Acme Ltd.",
        at(2024, 3, 1),
    );
    billing.tenant = Some(w.tenant);
    billing.wait = false;
    let both = w.seeing(&[SCOPE, "billing"]);
    let billing = p.add_episode(&both, billing).await.unwrap().episode;

    let report = p.run_queue(&both, w.tenant, LONG, 10).await.unwrap();

    assert_eq!(report.retried, 1, "{report:?}");
    assert_eq!(report.succeeded, 2, "{report:?}");
    assert_eq!(report.left_due.stages, 0, "{report:?}");
    assert_eq!(
        extracted(&model, &["morning", "evening", "noon"]),
        ["morning", "noon"]
    );
    let records = w.stage_records_of(SCOPE, evening).await;
    assert_eq!(records[0].status, StageStatus::Pending);
    let records = w.stage_records_of("billing", billing).await;
    assert!(records.iter().all(|r| r.status == StageStatus::Succeeded));
    // Another worker, of the held Scope alone, gets nothing either.
    let other = p.run_queue(&w.worker_in(SCOPE), w.tenant, LONG, 10).await;
    assert_eq!(other.unwrap().stages, 0);
}

/// A Sentence stage is outside the order, so one that is still running holds
/// back no Extraction, although its record is the older one.
#[tokio::test]
async fn a_running_sentence_stage_holds_back_no_queued_extraction() {
    let w = World::new().await;
    let held = Held::new(|r| asks_for(r, "sentences") && about(r, "Jo's account"));
    let p = pipeline(&held.model, fast(), settings());
    queue_episode(&w, &p, MORNING).await;
    p.run_queue(&w.caller(), w.tenant, LONG, 1).await.unwrap();
    queue_episode(&w, &p, EVENING).await;

    let (caller, other) = (w.caller(), w.worker_in(SCOPE));
    let (first, second) = tokio::join!(p.run_queue(&caller, w.tenant, LONG, 1), async {
        held.entered.notified().await;
        let report = p.run_queue(&other, w.tenant, LONG, 1).await;
        held.open();
        report
    });

    assert_eq!(second.unwrap().succeeded, 1);
    assert_eq!(first.unwrap().succeeded, 1);
    assert_eq!(
        extracted(&held.model, &["morning", "evening"]),
        ["morning", "evening"]
    );
}

const HOUR: Duration = Duration::from_secs(60 * 60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

fn rate_limited() -> ModelError {
    ModelError::Status {
        status: 429,
        code: None,
        retry_after: None,
    }
}

/// The settings a deployment gets when it sets nothing: the outage is one
/// that lasts, and the clock is moved past each wait.
#[tokio::test]
async fn a_temporary_failure_is_retried_for_24_hours_with_waits_of_at_most_an_hour() {
    let w = World::new().await;
    let model = Script::failing(rate_limited);
    let p = pipeline(&model, Timing::default(), QueueSettings::default());
    let episode = queue_episode(&w, &p, "Jo's account owns Acme Ltd.").await;

    let mut waits = Vec::new();
    let last = loop {
        let report = p.run_queue(&w.caller(), w.tenant, LONG, 1).await.unwrap();
        assert_eq!(report.stages, 1, "after {waits:?}");
        let record = w.stage_records_of(SCOPE, episode).await.remove(0);
        if record.status != StageStatus::Retry {
            break record;
        }
        let wait = Duration::from_millis(
            u64::try_from(
                record.retry_at.unwrap().as_millisecond() - record.updated_at.as_millisecond(),
            )
            .unwrap(),
        );
        assert!(wait <= HOUR, "{wait:?}");
        waits.push(wait);
        assert!(waits.len() < 100, "still retried after {waits:?}");
        pass(&w, wait).await;
    };

    assert_eq!(last.status, StageStatus::Failed);
    let waited: Duration = waits.iter().sum();
    assert!(waited >= DAY && waited < DAY + HOUR, "{waited:?}");
    assert_eq!(waits.last(), Some(&HOUR));
}

/// A waiting call leaves a failed attempt due at once, so calls repeated in an
/// outage use up the attempts in no time. The stage is still retried until it
/// has been queued for long enough.
#[tokio::test]
async fn attempts_used_up_by_waiting_calls_do_not_end_a_stage_queued_under_24_hours_ago() {
    let w = World::new().await;
    let model = Script::failing(rate_limited);
    let timing = Timing {
        max_attempts: 2,
        retry_for: DAY,
        ..fast()
    };
    let p = pipeline(&model, timing, settings());
    let mut request = AddEpisode::new(Scope::new(SCOPE), MORNING, at(2024, 3, 1));
    request.tenant = Some(w.tenant);
    request.id = Some(EpisodeId(uuid::Uuid::new_v4()));
    let episode = request.id.unwrap();
    for _ in 0..3 {
        p.add_episode(&w.caller(), request.clone()).await.unwrap();
    }
    let record = w.stage_records_of(SCOPE, episode).await.remove(0);
    assert_eq!((record.status, record.attempts), (StageStatus::Retry, 3));

    pass(&w, DAY).await;
    p.add_episode(&w.caller(), request).await.unwrap();

    let record = w.stage_records_of(SCOPE, episode).await.remove(0);
    assert_eq!(record.status, StageStatus::Failed);
}

/// A 429 that reports a spend or quota cap cannot succeed until someone
/// raises the cap, so the stage fails on that attempt and the next Episode of
/// its Scope is not held back.
#[tokio::test]
async fn a_spend_cap_fails_the_stage_at_once_and_holds_nothing_back() {
    let w = World::new().await;
    let model = Script::new(|r| {
        let reply = canned(r);
        let capped = about(r, "morning");
        Box::pin(async move {
            if capped {
                Err(ModelError::Status {
                    status: 429,
                    code: Some("insufficient_quota".into()),
                    retry_after: None,
                })
            } else {
                Ok(reply)
            }
        })
    });
    let p = pipeline(&model, Timing::default(), QueueSettings::default());
    let morning = queue_episode(&w, &p, MORNING).await;
    let evening = queue_episode(&w, &p, EVENING).await;

    let report = p.run_queue(&w.caller(), w.tenant, LONG, 10).await.unwrap();

    assert_eq!((report.failed, report.retried), (1, 0), "{report:?}");
    assert_eq!(report.succeeded, 2, "{report:?}");
    let record = w.stage_records_of(SCOPE, morning).await.remove(0);
    assert_eq!((record.status, record.attempts), (StageStatus::Failed, 1));
    assert_eq!(record.last_error.unwrap().code, "model.insufficient_quota");
    let records = w.stage_records_of(SCOPE, evening).await;
    assert!(records.iter().all(|r| r.status == StageStatus::Succeeded));
}

/// Claims the first stage of the queue `times`, and finishes none, as workers
/// that die on every attempt do.
async fn die_on(w: &World, times: usize) {
    for _ in 0..times {
        let claim = w.caller().claim_stage(w.tenant, None, Duration::ZERO).await;
        assert!(claim.unwrap().is_some());
    }
}

fn two_attempts() -> Timing {
    Timing {
        max_attempts: 2,
        retry_for: DAY,
        ..fast()
    }
}

#[tokio::test]
async fn a_stage_whose_workers_keep_dying_is_failed_by_the_claim_and_the_next_one_runs() {
    let w = World::new().await;
    let model = Script::steady();
    // The Episode's other stage runs once, and its retry is not due again.
    let queue = QueueSettings {
        retry_backoff: HOUR,
        ..settings()
    };
    let p = pipeline(&model, two_attempts(), queue);
    let morning = queue_episode(&w, &p, MORNING).await;
    let evening = queue_episode(&w, &p, EVENING).await;
    die_on(&w, 2).await;
    pass(&w, DAY).await;
    w.caller()
        .write_stages(w.tenant, &[StageWrite::pending(morning, "summaries")])
        .await
        .unwrap();

    let report = p.run_queue(&w.caller(), w.tenant, LONG, 10).await.unwrap();

    assert_eq!((report.succeeded, report.failed), (2, 0), "{report:?}");
    assert_eq!(report.retried, 1, "{report:?}");
    assert_eq!(extracted(&model, &["morning", "evening"]), ["evening"]);
    let records = w.stage_records_of(SCOPE, morning).await;
    let other = records.iter().find(|r| r.stage == "summaries").unwrap();
    assert_eq!(other.status, StageStatus::Retry);
    let record = records
        .into_iter()
        .find(|r| r.stage != "summaries")
        .unwrap();
    assert_eq!((record.status, record.attempts), (StageStatus::Failed, 2));
    assert_eq!(record.last_error.unwrap().code, "stage.abandoned");
    assert_eq!(record.lease_until, None);
    let records = w.stage_records_of(SCOPE, evening).await;
    assert!(records.iter().all(|r| r.status == StageStatus::Succeeded));
}

#[tokio::test]
async fn a_stage_short_of_its_attempts_or_of_its_time_is_claimed_again() {
    let w = World::new().await;
    let model = Script::steady();
    let p = pipeline(&model, two_attempts(), settings());
    // Out of time and one attempt short.
    let morning = queue_episode(&w, &p, MORNING).await;
    die_on(&w, 1).await;
    pass(&w, DAY).await;
    p.run_queue(&w.caller(), w.tenant, LONG, 1).await.unwrap();
    let record = w.stage_records_of(SCOPE, morning).await.remove(0);
    assert_eq!(
        (record.status, record.attempts),
        (StageStatus::Succeeded, 2)
    );
    // Out of attempts and short of time.
    p.run_queue(&w.caller(), w.tenant, LONG, 10).await.unwrap();
    let evening = queue_episode(&w, &p, EVENING).await;
    die_on(&w, 2).await;
    p.run_queue(&w.caller(), w.tenant, LONG, 1).await.unwrap();
    let record = w.stage_records_of(SCOPE, evening).await.remove(0);
    assert_eq!(
        (record.status, record.attempts),
        (StageStatus::Succeeded, 3)
    );
}

/// Waiting calls used up the attempts, so only the 24 hours still hold the
/// stage. Its last failure came before they passed and its retry falls due
/// after them. The retry runs, so an outage that ended in between loses
/// nothing.
#[tokio::test]
async fn a_retry_set_before_the_24_hours_passed_runs_when_it_falls_due_after_them() {
    let w = World::new().await;
    let down = Arc::new(AtomicBool::new(true));
    let model = Script::new({
        let down = Arc::clone(&down);
        move |r| {
            let reply = if down.load(Ordering::SeqCst) {
                Err(rate_limited())
            } else {
                Ok(canned(r))
            };
            Box::pin(async move { reply })
        }
    });
    let queue = QueueSettings {
        retry_backoff: HOUR,
        retry_backoff_max: HOUR,
        ..settings()
    };
    let p = pipeline(&model, two_attempts(), queue);
    let episode = queue_episode(&w, &p, MORNING).await;
    die_on(&w, 2).await;
    pass(&w, DAY - HOUR / 2).await;
    p.run_queue(&w.caller(), w.tenant, LONG, 1).await.unwrap();
    let record = w.stage_records_of(SCOPE, episode).await.remove(0);
    assert_eq!((record.status, record.attempts), (StageStatus::Retry, 3));

    down.store(false, Ordering::SeqCst);
    pass(&w, HOUR).await;
    p.run_queue(&w.caller(), w.tenant, LONG, 1).await.unwrap();

    let record = w.stage_records_of(SCOPE, episode).await.remove(0);
    assert_eq!(
        (record.status, record.attempts),
        (StageStatus::Succeeded, 4)
    );
}

/// The 24 hours are counted to the end of an attempt. A last attempt that
/// starts before they pass and fails after them has no other to wait for, so
/// it fails for good and holds back no later Episode of its Scope.
#[tokio::test]
async fn a_last_attempt_that_outlasts_the_24_hours_fails_for_good_at_its_end() {
    const LEFT: Duration = Duration::from_secs(5);
    let w = World::new().await;
    let model = Script::new(|r| {
        let reply = canned(r);
        let slow = about(r, "morning");
        Box::pin(async move {
            if slow {
                tokio::time::sleep(LEFT).await;
                return Err(rate_limited());
            }
            Ok(reply)
        })
    });
    let queue = QueueSettings {
        retry_backoff: HOUR,
        ..settings()
    };
    let p = pipeline(&model, two_attempts(), queue);
    let morning = queue_episode(&w, &p, MORNING).await;
    let evening = queue_episode(&w, &p, EVENING).await;
    die_on(&w, 2).await;
    pass(&w, DAY - LEFT).await;
    // However long the test took to get here, the morning has `LEFT` left.
    w.db.admin()
        .await
        .execute(
            "update gnomon.stage_record set created_at = now() - $2 * interval '1 second'
             where episode_id = $1::text::uuid",
            &[&morning.0.to_string(), &(DAY - LEFT).as_secs_f64()],
        )
        .await
        .unwrap();

    let report = p.run_queue(&w.caller(), w.tenant, LONG, 10).await.unwrap();

    let record = w.stage_records_of(SCOPE, morning).await.remove(0);
    assert_eq!((record.status, record.attempts), (StageStatus::Failed, 3));
    assert_eq!(record.last_error.unwrap().code, "model.status");
    assert_eq!((report.failed, report.retried), (1, 0), "{report:?}");
    let records = w.stage_records_of(SCOPE, evening).await;
    assert!(records.iter().all(|r| r.status == StageStatus::Succeeded));
}

/// A stage that is waiting for a retry and is past the limit, as when the
/// limit was lowered since, keeps the error of its last attempt. A waiting
/// call that claims it runs nothing.
#[tokio::test]
async fn a_waiting_call_gets_a_stage_past_the_limit_as_failed_and_runs_nothing() {
    let w = World::new().await;
    let model = Script::failing(rate_limited);
    let p = pipeline(&model, fast(), settings());
    let mut request = AddEpisode::new(Scope::new(SCOPE), MORNING, at(2024, 3, 1));
    request.tenant = Some(w.tenant);
    request.id = Some(EpisodeId(uuid::Uuid::new_v4()));
    p.add_episode(&w.caller(), request.clone()).await.unwrap();
    let calls = model.calls();
    let lowered = Timing {
        max_attempts: 1,
        ..fast()
    };

    let result = pipeline(&model, lowered, settings())
        .add_episode(&w.caller(), request.clone())
        .await
        .unwrap();

    assert_eq!(model.calls(), calls);
    let StageReport::Failed(error) = &result.stages[0].report else {
        panic!("{result:?}")
    };
    assert_eq!(
        (error.code.as_str(), error.status),
        ("model.status", Some(429))
    );
    let record = w
        .stage_records_of(SCOPE, request.id.unwrap())
        .await
        .remove(0);
    assert_eq!((record.status, record.attempts), (StageStatus::Failed, 1));
    assert_eq!(record.retry_at, None);
}
