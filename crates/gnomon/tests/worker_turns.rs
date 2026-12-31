//! The worker that finds its own work (#421, ADR-0036, ADR-0060):
//! `Pipeline::work_due` slots on one `Turns`, against Postgres in
//! multi-tenant mode, with a scripted model.

#![allow(clippy::unwrap_used)]

mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::join_all;
use gnomon::config::WorkerConfig;
use gnomon::model::{ModelClient, ModelFuture, ModelReply, ModelRequest, Models};
use gnomon::pipeline::{
    AddEpisode, DueReport, Ontology, Pipeline, QueueSettings, QueueStop, Slot, Stop, Turns,
    WorkerReport, WorkerSettings,
};
use gnomon::{Scope, Store, TenantId};
use gnomon_conformance::script::scripted_reply;
use jiff::Timestamp;
use support::TestDb;
use uuid::Uuid;

/// Finds no Node, so each Episode has a graph stage and a Sentence stage with
/// nothing to write, and keeps the Episode
/// named in each call: the word after `#`.
#[derive(Default)]
struct Model {
    seen: Mutex<Vec<String>>,
}

impl ModelClient for Model {
    fn complete<'a>(&'a self, request: &'a ModelRequest) -> ModelFuture<'a> {
        let text = &request.messages[0].text;
        if let Some((_, after)) = text.split_once('#') {
            let name = after.split(|c: char| !c.is_ascii_alphanumeric()).next();
            self.seen.lock().unwrap().extend(name.map(str::to_owned));
        }
        let reply = scripted_reply(&request.schema, text);
        Box::pin(async move { Ok(ModelReply::new(reply.to_string())) })
    }
}

impl Model {
    /// The Episodes in the order the model first read each.
    fn order(&self) -> Vec<String> {
        let mut order = Vec::new();
        for name in self.seen.lock().unwrap().iter() {
            if !order.contains(name) {
                order.push(name.clone());
            }
        }
        order
    }
}

struct Queue {
    db: TestDb,
    store: Store,
    model: Arc<Model>,
    pipeline: Pipeline,
}

impl Queue {
    async fn new() -> Queue {
        let db = TestDb::migrated().await;
        db.switch_to_multi_tenant().await;
        db.note_claims().await;
        Queue::on(db).await
    }

    async fn on(db: TestDb) -> Queue {
        let store = db.store().await;
        let model = Arc::new(Model::default());
        let pipeline = Pipeline::new(
            Models::new(model.clone(), model.clone()),
            Ontology::default(),
        );
        Queue {
            db,
            store,
            model,
            pipeline,
        }
    }

    /// Stores an Episode of `scope` in `tenant` with a pending stage.
    async fn add(&self, tenant: TenantId, scope: &str, name: &str) {
        let caller = self.store.as_worker(tenant, Scope::new(scope), None);
        let at: Timestamp = "2026-03-01T09:00:00Z".parse().unwrap();
        let mut request = AddEpisode::new(Scope::new(scope), format!("{name} happened."), at);
        request.tenant = Some(tenant);
        request.wait = false;
        self.pipeline.add_episode(&caller, request).await.unwrap();
    }

    /// One entry for each succeeded stage, and one for each other stage.
    async fn stages(&self) -> (Vec<(TenantId, String)>, Vec<(TenantId, String)>) {
        let rows = self
            .db
            .admin()
            .await
            .query(
                "select tenant_id::text, scope, status = 'succeeded' from gnomon.stage_record
                 order by 1, 2",
                &[],
            )
            .await
            .unwrap();
        let mut done = Vec::new();
        let mut left = Vec::new();
        for row in rows {
            let tenant = TenantId(row.get::<_, String>(0).parse().unwrap());
            let pair = (tenant, row.get::<_, String>(1));
            if row.get(2) { &mut done } else { &mut left }.push(pair);
        }
        (done, left)
    }

    /// One bounded call over the due pairs.
    async fn run_due(
        &self,
        turns: &Turns,
        tenant: Option<TenantId>,
        deadline: Duration,
        max_stages: usize,
    ) -> DueReport {
        self.pipeline
            .run_due(&self.store, turns, tenant, deadline, max_stages)
            .await
            .unwrap()
    }

    /// Runs `slots` slots of a worker restricted by `only` until the stages
    /// of `episodes` Episodes have succeeded.
    async fn work(&self, only: WorkerConfig, slots: usize, episodes: usize) -> Vec<WorkerReport> {
        let expected = 2 * episodes;
        let turns = Turns::new(only);
        let stop = Stop::new();
        let settings = WorkerSettings {
            poll_interval: Duration::from_millis(50),
            ..WorkerSettings::default()
        };
        let held: Vec<Slot> = (0..slots).map(|_| Slot::default()).collect();
        let working = join_all(held.iter().map(|slot| {
            self.pipeline
                .work_due(&self.store, &turns, slot, &settings, &stop)
        }));
        let until = async {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
            while self.stages().await.0.len() < expected {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "the worker did not run {expected} stages: {:?}",
                    self.stages().await
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            // Long enough for another read of the pairs, so a stage the
            // worker should leave alone would have been claimed.
            tokio::time::sleep(Duration::from_millis(300)).await;
            stop.stop();
        };
        let (reports, ()) = tokio::join!(working, until);
        assert!(held.iter().all(|slot| slot.scope().is_none()));
        reports
    }
}

#[tokio::test]
async fn with_no_list_the_worker_runs_every_pairs_work_under_claims_for_that_pair_alone() {
    let q = Queue::new().await;
    let (a, b) = (support::tenant(), support::tenant());
    for (tenant, scope) in [(a, "support"), (a, "sales"), (b, "support")] {
        q.add(tenant, scope, "#e").await;
    }

    let reports = q.work(WorkerConfig::default(), 2, 3).await;

    let (done, left) = q.stages().await;
    assert_eq!(done.len(), 6, "{done:?}");
    assert_eq!(left, []);
    assert_eq!(reports.iter().map(|r| r.succeeded).sum::<usize>(), 6);
    assert_eq!(reports.iter().map(|r| r.errors).sum::<usize>(), 0);
    q.db.assert_each_write_was_for_its_pair_alone(6).await;
}

/// The configured Tenant and Scopes, and the pairs the worker then claims.
type Restriction = (
    Option<TenantId>,
    &'static [&'static str],
    Vec<(TenantId, &'static str)>,
);

#[tokio::test]
async fn a_configured_tenant_and_list_of_scopes_each_restrict_the_worker() {
    let (a, b) = (support::tenant(), support::tenant());
    let all = [(a, "support"), (a, "sales"), (b, "support"), (b, "sales")];
    let cases: [Restriction; 3] = [
        (Some(a), &[], vec![(a, "support"), (a, "sales")]),
        (None, &["support"], vec![(a, "support"), (b, "support")]),
        (Some(b), &["sales"], vec![(b, "sales")]),
    ];
    for (tenant, scopes, claimed) in cases {
        let q = Queue::new().await;
        for (tenant, scope) in all {
            q.add(tenant, scope, "#e").await;
        }
        let only = WorkerConfig {
            tenant: tenant.map(|t| t.0),
            scopes: scopes.iter().map(|s| (*s).to_owned()).collect(),
            ..WorkerConfig::default()
        };

        q.work(only, 2, claimed.len()).await;

        let mut expected: Vec<_> = claimed.iter().map(|(t, s)| (*t, (*s).to_owned())).collect();
        expected.sort_by_key(|(t, s)| (t.0, s.clone()));
        let (mut done, left) = q.stages().await;
        done.dedup();
        assert_eq!(done, expected);
        assert_eq!(left.len(), all.len() - claimed.len());
    }
}

/// One Tenant with work in many Scopes, queued first, does not keep another's
/// waiting until it is done.
#[tokio::test]
async fn a_busy_tenant_does_not_starve_another() {
    let q = Queue::new().await;
    // The busy Tenant sorts first, so it has the first turn.
    let (busy, quiet) = (
        TenantId(uuid::Uuid::from_u128(1)),
        TenantId(uuid::Uuid::from_u128(2)),
    );
    for i in 0..6 {
        q.add(busy, &format!("scope-{i}"), &format!("#busy{i}"))
            .await;
    }
    q.add(quiet, "scope", "#quiet").await;

    q.work(WorkerConfig::default(), 1, 7).await;

    let order = q.model.order();
    assert_eq!(order.len(), 7, "{order:?}");
    let turn = order.iter().position(|name| name == "quiet").unwrap();
    assert_eq!(turn, 1, "the quiet Tenant waited its turn out: {order:?}");
}

/// A Scope whose queue lock another claim holds gives a claim nothing. The
/// worker goes on to the other pairs, and takes it once the lock is free.
#[tokio::test]
async fn a_scope_another_claim_holds_is_passed_over_and_taken_later() {
    let q = Queue::new().await;
    let tenant = support::tenant();
    q.add(tenant, "held", "#held").await;
    q.add(tenant, "free", "#free").await;
    let holder = q.db.admin().await;
    holder
        .execute(
            "select pg_advisory_lock(gnomon.queue_lock_key($1::text::uuid, 'held'))",
            &[&tenant.0.to_string()],
        )
        .await
        .unwrap();

    let reports = q.work(WorkerConfig::default(), 1, 1).await;

    let free = (tenant, "free".to_owned());
    assert_eq!(q.stages().await.0, [free.clone(), free]);
    assert_eq!(reports[0].errors, 0);
    holder
        .execute("select pg_advisory_unlock_all()", &[])
        .await
        .unwrap();
    q.work(WorkerConfig::default(), 1, 2).await;
}

/// Holds every read of the stage records until the client rolls back or is
/// dropped.
async fn hold_the_read_of_the_pairs(q: &Queue) -> tokio_postgres::Client {
    let holder = q.db.admin().await;
    holder
        .batch_execute("begin; lock table gnomon.stage_record in access exclusive mode")
        .await
        .unwrap();
    holder
}

/// Returns once a statement of the worker's waits on a lock.
async fn until_the_read_waits(q: &Queue) {
    let admin = q.db.admin().await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        let waiting: i64 = admin
            .query_one(
                "select count(*) from pg_stat_activity
                 where datname = current_database() and wait_event_type = 'Lock'
                   and query like '%due_pairs%'",
                &[],
            )
            .await
            .unwrap()
            .get(0);
        if waiting > 0 {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the worker did not read the due pairs"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// A `Stop` set while a slot is still finding its next pair: the slot claims
/// nothing of the pair it then gets (ADR-0017).
#[tokio::test]
async fn a_slot_stopped_while_it_looks_for_a_pair_claims_nothing() {
    let q = Queue::new().await;
    q.add(support::tenant(), "support", "#late").await;
    let holder = hold_the_read_of_the_pairs(&q).await;
    let (turns, slot, stop) = (
        Turns::new(WorkerConfig::default()),
        Slot::default(),
        Stop::new(),
    );
    let settings = WorkerSettings::default();

    let working = q
        .pipeline
        .work_due(&q.store, &turns, &slot, &settings, &stop);
    let stopping = async {
        until_the_read_waits(&q).await;
        stop.stop();
        holder.batch_execute("rollback").await.unwrap();
    };
    let (report, ()) = tokio::join!(working, stopping);

    assert_eq!(report, WorkerReport::default());
    assert_eq!(q.model.order(), Vec::<String>::new());
    let attempts: i32 =
        q.db.admin()
            .await
            .query_one("select max(attempts) from gnomon.stage_record", &[])
            .await
            .unwrap()
            .get(0);
    assert_eq!(attempts, 0, "a stage was claimed after the stop");
}

/// A read of the due pairs that never answers, as on a connection whose peer
/// is gone, holds the turn that every slot waits for. It is given up on, so
/// the slots go on: here, to see that they were stopped.
#[tokio::test]
async fn a_read_of_the_pairs_that_never_answers_does_not_hold_the_slots_for_ever() {
    let q = Queue::new().await;
    let _holder = hold_the_read_of_the_pairs(&q).await;
    let (turns, stop) = (Turns::new(WorkerConfig::default()), Stop::new());
    let slots = [Slot::default(), Slot::default()];
    let settings = WorkerSettings::default();

    let working = join_all(slots.iter().map(|slot| {
        q.pipeline
            .work_due(&q.store, &turns, slot, &settings, &stop)
    }));
    let outlasting = async {
        until_the_read_waits(&q).await;
        stop.stop();
        // Past the limit of the read. The server's statement timeout counts
        // real time, so it does not end the read first.
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(61)).await;
        tokio::time::resume();
    };
    let both = async { tokio::join!(working, outlasting).0 };
    let reports = tokio::time::timeout(Duration::from_secs(61 + 15), both)
        .await
        .expect("the slots still wait for the read");

    assert_eq!(reports.iter().map(|r| r.errors).sum::<usize>(), 1);
    assert_eq!(reports.iter().map(|r| r.stages).sum::<usize>(), 0);
}

#[tokio::test]
async fn one_call_runs_every_pairs_work_under_claims_for_that_pair_alone() {
    let q = Queue::new().await;
    let (a, b) = (support::tenant(), support::tenant());
    for (tenant, scope) in [(a, "support"), (a, "sales"), (b, "support")] {
        q.add(tenant, scope, "#e").await;
    }
    let turns = Turns::new(WorkerConfig::default());

    let report = q.run_due(&turns, None, Duration::from_secs(60), 100).await;

    let (done, left) = q.stages().await;
    assert_eq!((done.len(), left), (6, vec![]));
    assert_eq!((report.stages, report.succeeded, report.errors), (6, 6, 0));
    assert_eq!(report.stopped, QueueStop::Empty);
    assert!(!report.work_left);
    q.db.assert_each_write_was_for_its_pair_alone(6).await;
}

#[tokio::test]
async fn a_call_stops_at_its_stage_limit_and_the_next_goes_on_with_the_turn() {
    let q = Queue::new().await;
    let (a, b) = (support::tenant(), support::tenant());
    q.add(a, "support", "#a").await;
    q.add(b, "support", "#b").await;
    let turns = Turns::new(WorkerConfig::default());
    let minute = Duration::from_secs(60);

    let first = q.run_due(&turns, None, minute, 1).await;
    let second = q.run_due(&turns, None, minute, 1).await;

    assert_eq!((first.stages, first.stopped), (1, QueueStop::StageLimit));
    assert!(first.work_left);
    assert_eq!(second.stages, 1);
    // One stage each: the second call did not start the turn over.
    let (done, _) = q.stages().await;
    let mut tenants: Vec<Uuid> = done.iter().map(|(t, _)| t.0).collect();
    tenants.sort();
    let mut expected = vec![a.0, b.0];
    expected.sort();
    assert_eq!(tenants, expected);
}

#[tokio::test]
async fn a_call_for_one_tenant_runs_and_counts_that_tenants_work_alone() {
    let q = Queue::new().await;
    let (a, b) = (support::tenant(), support::tenant());
    q.add(a, "support", "#a").await;
    q.add(b, "support", "#b").await;
    let turns = Turns::new(WorkerConfig::default());

    let report = q
        .run_due(&turns, Some(a), Duration::from_secs(60), 100)
        .await;

    assert_eq!((report.stages, report.work_left), (2, false));
    let (done, left) = q.stages().await;
    assert!(done.iter().all(|(t, _)| *t == a), "{done:?}");
    assert!(left.iter().all(|(t, _)| *t == b), "{left:?}");
}

/// A model that never answers.
struct Silent;

impl ModelClient for Silent {
    fn complete<'a>(&'a self, _: &'a ModelRequest) -> ModelFuture<'a> {
        Box::pin(std::future::pending())
    }
}

#[tokio::test]
async fn a_call_returns_at_its_deadline_and_says_the_abandoned_stage_remains() {
    let mut q = Queue::new().await;
    let silent = Arc::new(Silent);
    q.pipeline = Pipeline::new(Models::new(silent.clone(), silent), Ontology::default())
        .with_queue(QueueSettings {
            deadline_grace: Duration::ZERO,
            ..QueueSettings::default()
        });
    q.add(support::tenant(), "support", "#a").await;
    let turns = Turns::new(WorkerConfig::default());

    let report = tokio::time::timeout(
        Duration::from_secs(30),
        q.run_due(&turns, None, Duration::from_secs(2), 100),
    )
    .await
    .expect("the call returned by its deadline");

    assert_eq!(report.stopped, QueueStop::Deadline);
    assert_eq!((report.stages, report.abandoned), (0, 1));
    assert!(report.work_left);
}

/// A claim that waits on the database is given up on at the deadline too. The
/// lock lets the pairs be read and holds every write of a stage record.
#[tokio::test]
async fn a_claim_that_does_not_answer_does_not_hold_the_call_past_its_deadline() {
    let mut q = Queue::new().await;
    q.pipeline = q.pipeline.with_queue(QueueSettings {
        deadline_grace: Duration::ZERO,
        ..QueueSettings::default()
    });
    q.add(support::tenant(), "support", "#a").await;
    let holder = q.db.admin().await;
    holder
        .batch_execute("begin; lock table gnomon.stage_record in share mode")
        .await
        .unwrap();
    let turns = Turns::new(WorkerConfig::default());

    // Sooner than the statement timeout, which would end the claim.
    let report = tokio::time::timeout(
        Duration::from_secs(20),
        q.run_due(&turns, None, Duration::from_secs(2), 100),
    )
    .await
    .expect("the call returned by its deadline");

    assert_eq!(report.stopped, QueueStop::Deadline);
    assert_eq!((report.stages, report.abandoned), (0, 1));
    assert!(report.work_left);
}

/// Past its deadline the call does not read the pairs again, since that read
/// could hang.
#[tokio::test]
async fn a_call_past_its_deadline_does_not_wait_for_another_read() {
    let mut q = Queue::new().await;
    let silent = Arc::new(Silent);
    q.pipeline = Pipeline::new(Models::new(silent.clone(), silent), Ontology::default())
        .with_queue(QueueSettings {
            deadline_grace: Duration::ZERO,
            ..QueueSettings::default()
        });
    q.add(support::tenant(), "support", "#a").await;
    let turns = Turns::new(WorkerConfig::default());
    let admin = q.db.admin().await;

    let call = q.run_due(&turns, None, Duration::from_secs(5), 100);
    let watch = async {
        // Once the stage is claimed the call waits for the model.
        let claimed = "select count(*) from gnomon.stage_record where status = 'running'";
        while admin
            .query_one(claimed, &[])
            .await
            .unwrap()
            .get::<_, i64>(0)
            == 0
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let _holder = hold_the_read_of_the_pairs(&q).await;
        until_the_read_waits(&q).await;
    };
    let report = tokio::select! {
        report = call => report,
        () = watch => panic!("the call read the pairs again after its deadline"),
    };

    assert_eq!((report.stopped, report.abandoned), (QueueStop::Deadline, 1));
    assert!(report.work_left);
}

/// A call for one Tenant leaves the turn between the Tenants where it was.
#[tokio::test]
async fn a_call_for_one_tenant_does_not_move_the_turn_of_the_others() {
    let q = Queue::new().await;
    let [a, b, c] = [1, 2, 3].map(|n| TenantId(Uuid::from_u128(n)));
    for tenant in [a, b, c] {
        q.add(tenant, "support", "#e").await;
    }
    let turns = Turns::new(WorkerConfig::default());
    let minute = Duration::from_secs(60);

    q.run_due(&turns, None, minute, 1).await;
    q.run_due(&turns, Some(c), minute, 1).await;
    q.run_due(&turns, None, minute, 1).await;

    let (done, _) = q.stages().await;
    let tenants: Vec<TenantId> = done.iter().map(|(t, _)| *t).collect();
    assert_eq!(tenants, [a, b, c]);
}

/// A stage whose end could not be written keeps its lease, so no read names
/// it, and it is still work.
#[tokio::test]
async fn a_stage_whose_end_could_not_be_written_is_work_left() {
    let q = Queue::new().await;
    q.add(support::tenant(), "support", "#a").await;
    q.db.admin()
        .await
        .batch_execute(
            "create function public.refuse() returns trigger language plpgsql as $$
             begin raise exception 'refused'; end $$;
             create trigger refuse before update on gnomon.stage_record
               for each row when (new.status <> 'running') execute function public.refuse()",
        )
        .await
        .unwrap();
    let turns = Turns::new(WorkerConfig::default());

    let report = q.run_due(&turns, None, Duration::from_secs(60), 100).await;

    assert_eq!((report.stages, report.errors), (0, 1));
    assert_eq!(q.store.due_pairs().await.unwrap(), []);
    assert!(report.work_left);
}

#[tokio::test]
async fn a_pair_whose_claim_fails_does_not_stop_the_call() {
    let q = Queue::new().await;
    let tenant = support::tenant();
    q.add(tenant, "broken", "#a").await;
    q.add(tenant, "support", "#b").await;
    q.db.admin()
        .await
        .batch_execute(
            "create function public.refuse() returns trigger language plpgsql as $$
             begin raise exception 'refused'; end $$;
             create trigger refuse before update on gnomon.stage_record
               for each row when (new.scope = 'broken') execute function public.refuse()",
        )
        .await
        .unwrap();
    let turns = Turns::new(WorkerConfig::default());

    let report = q.run_due(&turns, None, Duration::from_secs(60), 100).await;

    assert_eq!((report.succeeded, report.errors), (2, 1));
    assert_eq!(report.stopped, QueueStop::Empty);
    assert!(report.work_left);
}

/// The Scopes with a finished `maintain` run, and their Tenant.
async fn maintained(q: &Queue) -> Vec<(TenantId, String)> {
    q.db.admin()
        .await
        .query(
            "select tenant_id::text, scope from gnomon.maintain_request
             where last_run_at is not null order by 1, 2",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| {
            let tenant = TenantId(row.get::<_, String>(0).parse().unwrap());
            (tenant, row.get(1))
        })
        .collect()
}

/// Runs one slot of a worker restricted by `only` for a few polls.
async fn poll(q: &Queue, only: WorkerConfig) -> WorkerReport {
    let (turns, slot, stop) = (Turns::new(only), Slot::default(), Stop::new());
    let settings = WorkerSettings {
        poll_interval: Duration::from_millis(50),
        ..WorkerSettings::default()
    };
    let stopping = async {
        tokio::time::sleep(Duration::from_secs(2)).await;
        stop.stop();
    };
    let working = q
        .pipeline
        .work_due(&q.store, &turns, &slot, &settings, &stop);
    tokio::join!(working, stopping).0
}

/// The Scopes a worker or a call is restricted to.
fn listed(tenant: Option<TenantId>, scopes: &[&str]) -> WorkerConfig {
    WorkerConfig {
        tenant: tenant.map(|t| t.0),
        scopes: scopes.iter().map(|s| (*s).to_owned()).collect(),
        ..WorkerConfig::default()
    }
}

const HOURLY: QueueSettings = QueueSettings {
    retry_backoff: Duration::from_secs(5),
    retry_backoff_max: Duration::from_secs(3600),
    deadline_grace: Duration::from_secs(30),
    maintain_lease: Duration::from_secs(3600),
    maintain_every: Some(Duration::from_secs(3600)),
};

/// A listed Scope is on the `maintain` schedule whether or not it has due
/// work, and each is run once in the interval.
#[tokio::test]
async fn the_worker_schedules_maintain_for_a_listed_scope_with_no_due_work() {
    let mut q = Queue::new().await;
    q.pipeline = q.pipeline.with_queue(HOURLY);
    let tenant = support::tenant();

    let report = poll(&q, listed(Some(tenant), &["support", "sales"])).await;

    assert_eq!((report.maintained, report.errors), (2, 0));
    let expected = ["sales", "support"].map(|s| (tenant, s.to_owned()));
    assert_eq!(maintained(&q).await, expected);
}

/// A list with no Tenant names the default Tenant of a single-tenant
/// deployment.
#[tokio::test]
async fn a_list_with_no_tenant_is_scheduled_in_the_default_tenant() {
    let db = TestDb::migrated().await;
    let mut q = Queue::on(db).await;
    q.pipeline = q.pipeline.with_queue(HOURLY);
    let caller = q.store.as_worker(None, Scope::new("support"), None);
    let default = caller.transaction(None).await.unwrap().tenant();

    let report = poll(&q, listed(None, &["support"])).await;

    assert_eq!((report.maintained, report.errors), (1, 0));
    assert_eq!(maintained(&q).await, [(default, "support".to_owned())]);
}

/// In a multi-tenant deployment a list with no Tenant names no pair, so the
/// worker schedules nothing and still runs what is due.
#[tokio::test]
async fn a_list_with_no_tenant_schedules_nothing_across_tenants() {
    let mut q = Queue::new().await;
    q.pipeline = q.pipeline.with_queue(HOURLY);

    let report = poll(&q, listed(None, &["support"])).await;

    assert_eq!(report, WorkerReport::default());
    assert_eq!(maintained(&q).await, []);
}

#[tokio::test]
async fn one_call_schedules_maintain_for_the_listed_scopes_and_says_when_some_are_left() {
    let mut q = Queue::new().await;
    q.pipeline = q.pipeline.with_queue(HOURLY);
    let tenant = support::tenant();
    let turns = Turns::new(listed(Some(tenant), &["support", "sales"]));
    let minute = Duration::from_secs(60);

    let first = q.run_due(&turns, None, minute, 1).await;
    assert_eq!(
        (first.maintained, first.stopped),
        (1, QueueStop::StageLimit)
    );
    assert!(first.work_left, "the other Scope was not scheduled");

    let second = q.run_due(&turns, None, minute, 100).await;
    assert_eq!((second.maintained, second.stopped), (1, QueueStop::Empty));
    assert!(!second.work_left);
    let expected = ["sales", "support"].map(|s| (tenant, s.to_owned()));
    assert_eq!(maintained(&q).await, expected);
}
