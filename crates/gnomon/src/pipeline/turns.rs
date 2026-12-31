//! The worker that needs no list of Scopes (#421, ADR-0036, ADR-0060).
//!
//! [`Store::due_pairs`] says which Tenant and Scope pairs have due work, and
//! [`Turns`] hands them out: to the Tenants in turn, and within a Tenant to
//! its Scopes in turn. [`Pipeline::work_due`] is one slot. It takes a pair,
//! runs one stage or one `maintain` run of it as
//! [`Store::as_worker`] for that pair alone, and takes the next. Run as many
//! slots on one `Turns` as stages may run at once.
//!
//! The pairs are read again when a slot is free and the last read is older
//! than [`WorkerSettings::poll_interval`], so no more often than that,
//! however many slots there are. A pair that gives a claim nothing, because
//! another claim holds its Scope's queue lock or an Erasure holds the Scope,
//! or because its work is done, is not handed out again until the next read.
//!
//! With [`QueueSettings::maintain_every`](super::QueueSettings) set, each read
//! also gives a turn to every Scope that the [`WorkerConfig`] lists, due or
//! not, because working a pair is what puts its Scope on the schedule.
//!
//! [`Pipeline::run_due`] is the same turn as one bounded call (#429), for an
//! application with no server: it reads the pairs, runs them one stage at a
//! time until its deadline, its stage limit or the last of them, and returns.
//! The turn's position is kept in the `Turns` it is given, so the next call
//! goes on where this one stopped.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use tokio::time::Instant;
use uuid::Uuid;

use super::queue::log_queue_error;
use super::{Pipeline, PipelineError, QueueReport, QueueStop, Stop, WorkerReport, WorkerSettings};
use crate::api::span::at_most;
use crate::child_span::untraced;
use crate::config::WorkerConfig;
use crate::{DuePair, Error, Scope, Store, TenantId, UnavailableReason};

/// The longest a read of the due pairs may take. Every slot waits for the
/// read, and the statement timeout is the server's (ADR-0050), so it does not
/// end a read whose connection went silent.
const READ_LIMIT: Duration = Duration::from_secs(60);

/// The turns of one process's worker slots, or of the
/// [`run_due`](Pipeline::run_due) calls of one client, which share it. The
/// position in the turn is held here, in memory (ADR-0060).
#[derive(Debug)]
pub struct Turns {
    only: WorkerConfig,
    state: tokio::sync::Mutex<State>,
}

/// The pairs of the last read, and where the turn has got to.
#[derive(Debug, Default)]
struct State {
    due: Due,
    turn: Turn,
    /// When the pairs were last read.
    read: Option<Instant>,
}

/// Pairs with due work, by Tenant.
#[derive(Debug, Default)]
struct Due(BTreeMap<Uuid, BTreeSet<String>>);

/// Where the turn has got to.
#[derive(Debug, Default)]
struct Turn {
    last_tenant: Option<Uuid>,
    last_scope: BTreeMap<Uuid, String>,
}

/// What a free slot does next.
enum Next {
    Run(DuePair),
    /// No pair is left of the last read, and another is not due until then.
    Wait(Instant),
}

/// The Scope one slot is working, for whoever runs the slot: a server that
/// finds it panicked says which Scope it was.
#[derive(Debug, Default)]
pub struct Slot {
    scope: Mutex<Option<Scope>>,
}

impl Slot {
    /// A slot that is working `scope`, for a test of what a panic reports.
    #[doc(hidden)]
    pub fn holding(scope: Scope) -> Slot {
        Slot {
            scope: Mutex::new(Some(scope)),
        }
    }

    /// The Scope the slot is working now, or `None` between two pairs. A
    /// Scope key can name a person, so do not log it (ADR-0051).
    pub fn scope(&self) -> Option<Scope> {
        self.scope
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn set(&self, scope: Option<Scope>) {
        *self.scope.lock().unwrap_or_else(PoisonError::into_inner) = scope;
    }
}

impl Turns {
    /// Turns over the pairs that `only` allows ([`WorkerConfig::claims`]).
    /// The default configuration allows every pair.
    pub fn new(only: WorkerConfig) -> Turns {
        Turns {
            only,
            state: tokio::sync::Mutex::default(),
        }
    }

    /// The pairs with due work that `only` allows. A read that takes longer
    /// than `limit` fails.
    async fn read(&self, store: &Store, limit: Duration) -> Result<Vec<DuePair>, Error> {
        let mut pairs = at_most(limit, untraced(store.due_pairs()))
            .await
            .unwrap_or_else(|| {
                Err(Error::Unavailable {
                    reason: UnavailableReason::Lost,
                    source: "the read of the due pairs did not answer".into(),
                })
            })?;
        pairs.retain(|pair| self.only.claims(Some(pair.tenant.0), pair.scope.as_str()));
        Ok(pairs)
    }

    /// The pairs that `only` lists by name, due or not: its Scopes in its
    /// Tenant, or in the default Tenant of a single-tenant deployment. With no
    /// Tenant in a multi-tenant deployment the list names no pair. A read that
    /// takes longer than `limit` fails.
    async fn listed(&self, store: &Store, limit: Duration) -> Result<Vec<DuePair>, Error> {
        if self.only.scopes.is_empty() {
            return Ok(Vec::new());
        }
        let tenant = match self.only.tenant {
            Some(tenant) => Some(TenantId(tenant)),
            None => at_most(limit, store.default_tenant())
                .await
                .unwrap_or_else(|| {
                    Err(Error::Unavailable {
                        reason: UnavailableReason::Lost,
                        source: "the read of the default Tenant did not answer".into(),
                    })
                })?,
        };
        let pairs = tenant.into_iter().flat_map(|tenant| {
            self.only.scopes.iter().map(move |scope| DuePair {
                tenant,
                scope: Scope::new(scope),
            })
        });
        Ok(pairs.collect())
    }

    /// The next pair in turn of `due`, a list one bounded call holds. A call
    /// for one `tenant` leaves the turn between the Tenants where it is, so
    /// it takes no other Tenant's turn away.
    async fn turn_of(&self, due: &Due, tenant: Option<TenantId>) -> Option<DuePair> {
        let turn = &mut self.state.lock().await.turn;
        match tenant {
            Some(tenant) => turn.take_of(due, tenant.0),
            None => turn.take(due),
        }
    }

    /// The next pair in turn, reading the pairs again first when the last
    /// read is `every` old. A read that fails, or takes longer than
    /// [`READ_LIMIT`], counts as a read, so the slots do not retry it sooner.
    /// With `scheduled`, the listed Scopes get a turn after each read too.
    async fn next(&self, store: &Store, every: Duration, scheduled: bool) -> Result<Next, Error> {
        let mut state = self.state.lock().await;
        if state.read.is_none_or(|read| read.elapsed() >= every) {
            let pairs = self.read(store, READ_LIMIT).await;
            state.read = Some(Instant::now());
            state.replace(pairs?);
            if scheduled {
                let listed = self.listed(store, READ_LIMIT).await;
                state.read = Some(Instant::now());
                for pair in listed? {
                    state.insert(&pair);
                }
            }
        }
        Ok(match state.take() {
            Some(pair) => Next::Run(pair),
            None => Next::Wait(state.read.map_or_else(Instant::now, |read| read + every)),
        })
    }

    /// The pair's claim took something, so it may have more.
    async fn ran(&self, pair: &DuePair) {
        self.state.lock().await.insert(pair);
    }

    /// The pair's claim took nothing, or failed.
    async fn gave_nothing(&self, pair: &DuePair) {
        self.state.lock().await.remove(pair);
    }
}

impl State {
    fn replace(&mut self, pairs: impl IntoIterator<Item = DuePair>) {
        self.due = Due::of(pairs);
    }

    fn insert(&mut self, pair: &DuePair) {
        self.due.insert(pair);
    }

    fn remove(&mut self, pair: &DuePair) {
        self.due.remove(pair);
    }

    fn take(&mut self) -> Option<DuePair> {
        self.turn.take(&self.due)
    }
}

impl Due {
    fn of(pairs: impl IntoIterator<Item = DuePair>) -> Due {
        let mut due = Due::default();
        for pair in pairs {
            due.insert(&pair);
        }
        due
    }

    fn insert(&mut self, pair: &DuePair) {
        self.0
            .entry(pair.tenant.0)
            .or_default()
            .insert(pair.scope.as_str().to_owned());
    }

    fn remove(&mut self, pair: &DuePair) {
        if let Some(scopes) = self.0.get_mut(&pair.tenant.0) {
            scopes.remove(pair.scope.as_str());
            if scopes.is_empty() {
                self.0.remove(&pair.tenant.0);
            }
        }
    }
}

impl Turn {
    /// Takes the next turn: the Tenant after the last one, and of its Scopes
    /// the one [`take_of`](Self::take_of) takes. The pair stays in `due`.
    fn take(&mut self, due: &Due) -> Option<DuePair> {
        let tenant = match self.last_tenant {
            Some(last) => due
                .0
                .range((Bound::Excluded(last), Bound::Unbounded))
                .next()
                .or_else(|| due.0.iter().next()),
            None => due.0.iter().next(),
        };
        let (&tenant, _) = tenant?;
        self.last_tenant = Some(tenant);
        self.take_of(due, tenant)
    }

    /// Takes the next turn of one Tenant: of its Scopes, the one after the
    /// last.
    fn take_of(&mut self, due: &Due, tenant: Uuid) -> Option<DuePair> {
        let scopes = due.0.get(&tenant)?;
        let scope = match self.last_scope.get(&tenant) {
            Some(last) => scopes
                .range::<str, _>((Bound::Excluded(last.as_str()), Bound::Unbounded))
                .next()
                .or_else(|| scopes.first()),
            None => scopes.first(),
        }?
        .clone();
        self.last_scope.insert(tenant, scope.clone());
        Some(DuePair {
            tenant: TenantId(tenant),
            scope: Scope::new(scope),
        })
    }
}

/// What one call of [`Pipeline::run_due`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct DueReport {
    /// The stages run to the end of an attempt.
    pub stages: usize,
    /// Of those, how many committed.
    pub succeeded: usize,
    /// Of those, how many failed and are due again after a backoff.
    pub retried: usize,
    /// Of those, how many failed for the last time.
    pub failed: usize,
    /// The `maintain` runs made.
    pub maintained: usize,
    /// The stages and `maintain` runs given up on at the deadline, and a
    /// claim that had not answered by then.
    pub abandoned: usize,
    /// The pairs whose claim or stage ended in an error, which was logged.
    pub errors: usize,
    /// Whether work remains: a pair still had due work when the call
    /// returned, or the call abandoned a stage or could not write its end, so
    /// it is due again when its lease ends. It is true too when the call could
    /// not find out, as when its deadline passed, or when its stage limit left
    /// a listed Scope that it had yet to schedule `maintain` for. A stage
    /// waiting for a retry is not due, and is not counted.
    pub work_left: bool,
    /// Why the call returned.
    pub stopped: QueueStop,
}

impl DueReport {
    /// Adds what one pair ran, and returns whether it ran anything.
    fn add(&mut self, report: &QueueReport) -> bool {
        self.stages += report.stages;
        self.succeeded += report.succeeded;
        self.retried += report.retried;
        self.failed += report.failed;
        self.maintained += report.maintained;
        self.abandoned += report.abandoned;
        report.stages + report.maintained + report.abandoned > 0
    }
}

impl Pipeline {
    /// Finds the pairs with due work, as the worker of [`work_due`] does, and
    /// runs them one stage or one `maintain` run at a time, in turn, until
    /// `deadline` from now has passed, `max_stages` have run or no pair is
    /// left. It acts on a pair as [`Store::as_worker`] for that pair alone.
    /// `tenant` restricts the call to the pairs of one Tenant, beside what
    /// `turns` allows.
    ///
    /// The pairs are read once, when the call starts, so work that another
    /// call writes during it can be left for the next one:
    /// [`DueReport::work_left`] says so. A pair whose claim or stage ends in
    /// an error is logged, counted and left for the next call, and the others
    /// still run. A stage still running when the deadline passes gets
    /// [`QueueSettings::deadline_grace`](super::QueueSettings) and is then
    /// abandoned to its lease. The call returns by then, also when the
    /// database does not answer.
    ///
    /// With [`QueueSettings::maintain_every`](super::QueueSettings) set, a
    /// Scope is scheduled when the call works it. The Scopes that `turns`
    /// lists are worked whether or not they have due work, in the Tenant it
    /// names or the default Tenant of a single-tenant deployment. Any other
    /// Scope that never had due work is not scheduled.
    ///
    /// The call fails only when the pairs cannot be read at its start.
    ///
    /// [`work_due`]: Pipeline::work_due
    pub async fn run_due(
        &self,
        store: &Store,
        turns: &Turns,
        tenant: Option<TenantId>,
        deadline: Duration,
        max_stages: usize,
    ) -> Result<DueReport, PipelineError> {
        let ends = Instant::now() + deadline;
        let wanted = |pair: &DuePair| tenant.is_none_or(|tenant| pair.tenant == tenant);
        let mut due = Due::of(
            turns
                .read(store, deadline.min(READ_LIMIT))
                .await?
                .into_iter()
                .filter(wanted),
        );
        // The listed Scopes that this call has yet to put on the schedule.
        let mut unscheduled = Due::default();
        if self.queue.maintain_every.is_some() {
            let left = ends.saturating_duration_since(Instant::now());
            let listed = turns.listed(store, left.min(READ_LIMIT)).await?;
            for pair in listed.iter().filter(|pair| wanted(pair)) {
                due.insert(pair);
                unscheduled.insert(pair);
            }
        }
        let mut report = DueReport {
            stages: 0,
            succeeded: 0,
            retried: 0,
            failed: 0,
            maintained: 0,
            abandoned: 0,
            errors: 0,
            work_left: false,
            stopped: QueueStop::Empty,
        };
        let stop = Stop::new();
        loop {
            if report.stages + report.maintained >= max_stages {
                report.stopped = QueueStop::StageLimit;
                break;
            }
            if Instant::now() >= ends {
                report.stopped = QueueStop::Deadline;
                break;
            }
            let Some(pair) = turns.turn_of(&due, tenant).await else {
                break;
            };
            unscheduled.remove(&pair);
            let caller = store.as_worker(pair.tenant, pair.scope.clone(), None);
            // A stage has a limit of its own. This one also bounds the claim
            // before it and the write of its end.
            let limit = ends
                .saturating_duration_since(Instant::now())
                .saturating_add(self.queue.deadline_grace);
            let one = self.run_one(&caller, pair.tenant, Some(ends), &stop);
            let Some(ran) = at_most(limit, one).await else {
                report.abandoned += 1;
                report.stopped = QueueStop::Deadline;
                break;
            };
            match ran {
                Ok(ran) => {
                    if !report.add(&ran) {
                        due.remove(&pair);
                    }
                    if ran.abandoned > 0 {
                        report.stopped = QueueStop::Deadline;
                        break;
                    }
                }
                Err(e) => {
                    report.errors += 1;
                    log_queue_error(e);
                    due.remove(&pair);
                }
            }
        }
        let left = ends.saturating_duration_since(Instant::now());
        // An abandoned stage is leased, and so is one whose end could not be
        // written, so no read names it yet. Past the deadline there is no time
        // to read.
        report.work_left = report.abandoned > 0
            || report.errors > 0
            || !unscheduled.0.is_empty()
            || left.is_zero()
            || match turns.read(store, left.min(READ_LIMIT)).await {
                Ok(pairs) => pairs.iter().any(wanted),
                // The work is done whether or not this read answers, so a
                // failure does not lose the report.
                Err(e) => {
                    log_queue_error(e.into());
                    true
                }
            };
        Ok(report)
    }

    /// One slot of a worker that finds its own work: it takes pairs from
    /// `turns` and runs one stage or one `maintain` run of each, until `stop`
    /// is set. It acts on a pair as [`Store::as_worker`] for that pair alone.
    /// A call that fails is logged, counted and tried again later.
    ///
    /// Of `settings` it uses [`poll_interval`](WorkerSettings::poll_interval):
    /// a slot runs one stage at a time, so it has no batch. A stage runs for
    /// as long as its own deadline allows, and one still running when `stop`
    /// is set gets the grace period.
    ///
    /// With [`QueueSettings::maintain_every`](super::QueueSettings) set, a
    /// Scope is scheduled when a slot works it. The Scopes that `turns` lists
    /// are worked after every read of the pairs, whether or not they have due
    /// work, in the Tenant it names or the default Tenant of a single-tenant
    /// deployment. Any other Scope that never had due work is not scheduled.
    ///
    /// It starts no task. The caller runs each slot on one (ADR-0016).
    pub async fn work_due(
        &self,
        store: &Store,
        turns: &Turns,
        slot: &Slot,
        settings: &WorkerSettings,
        stop: &Stop,
    ) -> WorkerReport {
        let mut total = WorkerReport::default();
        let scheduled = self.queue.maintain_every.is_some();
        while !stop.is_stopped() {
            let next = turns.next(store, settings.poll_interval, scheduled);
            let wait = match next.await {
                Ok(Next::Run(pair)) => {
                    slot.set(Some(pair.scope.clone()));
                    let caller = store.as_worker(pair.tenant, pair.scope.clone(), None);
                    let ran = self.run_one(&caller, pair.tenant, None, stop).await;
                    slot.set(None);
                    match ran {
                        Ok(report) => {
                            if total.add(&report) {
                                turns.ran(&pair).await;
                            } else {
                                turns.gave_nothing(&pair).await;
                            }
                        }
                        Err(e) => {
                            total.errors += 1;
                            log_queue_error(e);
                            turns.gave_nothing(&pair).await;
                        }
                    }
                    continue;
                }
                Ok(Next::Wait(until)) => until,
                Err(e) => {
                    total.errors += 1;
                    log_queue_error(e.into());
                    Instant::now() + settings.poll_interval
                }
            };
            tokio::select! {
                () = tokio::time::sleep_until(wait) => {}
                () = stop.stopped() => {}
            }
        }
        total
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(tenant: u128, scope: &str) -> DuePair {
        DuePair {
            tenant: TenantId(Uuid::from_u128(tenant)),
            scope: Scope::new(scope),
        }
    }

    fn turns(state: &mut State, n: usize) -> Vec<(u128, String)> {
        std::iter::from_fn(|| state.take())
            .take(n)
            .map(|p| (p.tenant.0.as_u128(), p.scope.as_str().to_owned()))
            .collect()
    }

    fn named(expected: &[(u128, &str)]) -> Vec<(u128, String)> {
        expected
            .iter()
            .map(|(t, s)| (*t, (*s).to_owned()))
            .collect()
    }

    #[test]
    fn a_tenant_with_many_scopes_gets_no_more_turns_than_a_tenant_with_one() {
        let mut state = State::default();
        state.replace([pair(1, "a"), pair(1, "b"), pair(1, "c"), pair(2, "z")]);

        assert_eq!(
            turns(&mut state, 6),
            named(&[(1, "a"), (2, "z"), (1, "b"), (2, "z"), (1, "c"), (2, "z")])
        );
        assert_eq!(turns(&mut state, 1), named(&[(1, "a")]));
    }

    #[test]
    fn the_turn_goes_on_where_it_was_after_the_pairs_are_read_again() {
        let mut state = State::default();
        let all = [pair(1, "a"), pair(1, "b"), pair(2, "a")];
        state.replace(all.clone());
        assert_eq!(turns(&mut state, 1), named(&[(1, "a")]));

        state.replace(all);

        assert_eq!(turns(&mut state, 2), named(&[(2, "a"), (1, "b")]));
    }

    #[test]
    fn a_pair_that_gave_nothing_is_not_handed_out_until_it_is_read_again() {
        let mut state = State::default();
        state.replace([pair(1, "a"), pair(2, "a")]);

        state.remove(&pair(1, "a"));

        assert_eq!(turns(&mut state, 2), named(&[(2, "a"), (2, "a")]));
        state.remove(&pair(2, "a"));
        assert!(state.take().is_none());
    }
}
