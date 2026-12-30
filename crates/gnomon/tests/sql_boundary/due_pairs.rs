//! Finding due work (ADR-0060): `gnomon.due_pairs()` gives the worker the
//! Tenant and Scope pairs with due work and nothing else, and its owner,
//! `gnomon_scheduler`, reaches no more than that takes.

use crate::helpers::{
    DUE_PAIRS, USER, WORKER, World, as_caller, as_writer, assert_refused, claims, world,
};
use tokio_postgres::types::Type;
use uuid::Uuid;

/// What `gnomon.due_pairs()` gives a worker that sets no claims, in order.
async fn due_pairs(w: &World) -> Vec<(Uuid, String)> {
    let mut client = w.db.login().await;
    let tx = client.transaction().await.unwrap();
    tx.batch_execute(&format!("set local role {WORKER}"))
        .await
        .unwrap();
    let mut pairs: Vec<(Uuid, String)> = tx
        .query("select * from gnomon.due_pairs()", &[])
        .await
        .unwrap()
        .iter()
        .map(|r| {
            assert_eq!(r.len(), 2, "a pair and nothing else");
            (r.get("tenant_id"), r.get("scope"))
        })
        .collect();
    pairs.sort();
    pairs
}

fn pairs(of: &[(Uuid, &str)]) -> Vec<(Uuid, String)> {
    let mut pairs: Vec<(Uuid, String)> = of.iter().map(|(t, s)| (*t, s.to_string())).collect();
    pairs.sort();
    pairs
}

#[tokio::test]
async fn a_worker_with_no_claims_finds_the_pairs_of_every_tenant_with_a_pending_stage_once_each() {
    let w = world().await;
    assert_eq!(due_pairs(&w).await, []);

    seed(&w, w.t1, &[("support", &[WAITING, WAITING])]).await;
    seed(&w, w.t2, &[("support", &[WAITING])]).await;

    assert_eq!(
        due_pairs(&w).await,
        pairs(&[(w.t1, "support"), (w.t2, "support")])
    );
}

/// A stage record in one state. `due_in` is when a retry falls due or a lease
/// ends, from now, and `queued_ago` how long ago the record was queued.
#[derive(Clone, Copy)]
struct Record {
    status: &'static str,
    attempts: i32,
    queued_ago: &'static str,
    due_in: &'static str,
    in_order: bool,
}

const fn of(status: &'static str, due_in: &'static str) -> Record {
    Record {
        status,
        attempts: 1,
        queued_ago: "1 minute",
        due_in,
        in_order: false,
    }
}

const WAITING: Record = of("pending", "0");
const RETRY_DUE: Record = of("retry", "-1 second");
const RETRY_LATER: Record = of("retry", "1 hour");
const RUNNING: Record = of("running", "1 hour");
const ABANDONED: Record = of("running", "-1 second");
const SUCCEEDED: Record = of("succeeded", "0");
const FAILED: Record = of("failed", "0");

const STATES: [Record; 7] = [
    WAITING,
    RETRY_DUE,
    RETRY_LATER,
    RUNNING,
    ABANDONED,
    SUCCEEDED,
    FAILED,
];

impl Record {
    const fn in_order(mut self) -> Record {
        self.in_order = true;
        self
    }
}

/// Writes each Scope's records past every check, each for an Episode of its
/// own, the first queued first.
async fn seed(w: &World, tenant: Uuid, scopes: &[(&str, &[Record])]) {
    let mut admin = w.db.admin().await;
    let tx = admin.transaction().await.unwrap();
    tx.batch_execute("set local session_replication_role = replica")
        .await
        .unwrap();
    for (scope, records) in scopes {
        for (place, r) in records.iter().enumerate() {
            tx.query_typed(
                "with e as (
                   insert into gnomon.episode (tenant_id, scope, id, content, reference_time)
                   values ($1, $2, gnomon.uuid_v7(), 'an Episode', now())
                   returning tenant_id, scope, id)
                 insert into gnomon.stage_record
                   (tenant_id, scope, episode_id, stage, status, in_order, attempts, created_at,
                    retry_at, lease_until, last_error_code)
                 select tenant_id, scope, id, 'graph', $3::gnomon.stage_status, $4, $5,
                        now() - $6::interval + $7 * interval '1 millisecond',
                        case when $3 = 'retry' then now() + $8::interval end,
                        case when $3 = 'running' then now() + $8::interval end,
                        case when $3 in ('retry', 'failed') then 'model.timeout' end
                 from e
                 returning 1",
                &[
                    (&tenant, Type::UUID),
                    (scope, Type::TEXT),
                    (&r.status, Type::TEXT),
                    (&r.in_order, Type::BOOL),
                    (&r.attempts, Type::INT4),
                    (&r.queued_ago, Type::TEXT),
                    (&(place as i32), Type::INT4),
                    (&r.due_in, Type::TEXT),
                ],
            )
            .await
            .unwrap();
        }
    }
    tx.commit().await.unwrap();
}

/// The Scopes of `tenant` among the due pairs.
async fn due_scopes(w: &World, tenant: Uuid) -> Vec<String> {
    let due = due_pairs(w).await;
    due.into_iter()
        .filter(|(t, _)| *t == tenant)
        .map(|(_, scope)| scope)
        .collect()
}

#[tokio::test]
async fn a_stage_counts_while_a_claim_would_take_it() {
    let w = world().await;
    let t = Uuid::new_v4();
    // A claim takes a pending record whatever its queue time says, as after
    // the database's clock was set back.
    let ahead = Record {
        queued_ago: "-1 hour",
        ..WAITING
    };
    seed(
        &w,
        t,
        &[
            ("pending", &[WAITING]),
            ("pending ahead of the clock", &[ahead]),
            ("retry due", &[RETRY_DUE]),
            ("retry later", &[RETRY_LATER]),
            ("running", &[RUNNING]),
            ("abandoned", &[ABANDONED]),
            ("succeeded", &[SUCCEEDED]),
            ("failed", &[FAILED]),
            ("ordered pending", &[WAITING.in_order()]),
            ("ordered retry due", &[RETRY_DUE.in_order()]),
            ("ordered retry later", &[RETRY_LATER.in_order()]),
            ("ordered running", &[RUNNING.in_order()]),
            ("ordered abandoned", &[ABANDONED.in_order()]),
            ("ordered succeeded", &[SUCCEEDED.in_order()]),
            ("ordered failed", &[FAILED.in_order()]),
        ],
    )
    .await;

    assert_eq!(
        due_scopes(&w, t).await,
        [
            "abandoned",
            "ordered abandoned",
            "ordered pending",
            "ordered retry due",
            "pending",
            "pending ahead of the clock",
            "retry due",
        ]
    );
}

#[tokio::test]
async fn of_a_scopes_order_only_the_first_unfinished_record_counts() {
    let w = world().await;
    let t = Uuid::new_v4();
    let ordered = |r: Record| r.in_order();
    seed(
        &w,
        t,
        &[
            // A record holds back every later one of its Scope's order until
            // it has finished.
            ("retry holds", &[ordered(RETRY_LATER), ordered(WAITING)]),
            ("running holds", &[ordered(RUNNING), ordered(WAITING)]),
            // A running record is first even when an earlier one has since
            // appeared.
            ("running later holds", &[ordered(WAITING), ordered(RUNNING)]),
            ("after a success", &[ordered(SUCCEEDED), ordered(WAITING)]),
            ("after a failure", &[ordered(FAILED), ordered(WAITING)]),
            // A record outside the order is held back by nothing.
            ("beside the order", &[ordered(RETRY_LATER), WAITING]),
        ],
    )
    .await;

    assert_eq!(
        due_scopes(&w, t).await,
        ["after a failure", "after a success", "beside the order"]
    );
}

/// Two Tenants may use one Scope key, and each has an order of its own there.
#[tokio::test]
async fn one_tenants_order_never_holds_back_anothers_of_the_same_scope_key() {
    let w = world().await;
    seed(
        &w,
        w.t1,
        &[
            ("support", &[RUNNING.in_order()]),
            ("billing", &[WAITING.in_order()]),
        ],
    )
    .await;
    seed(
        &w,
        w.t2,
        &[
            ("support", &[WAITING.in_order()]),
            ("billing", &[RUNNING.in_order()]),
        ],
    )
    .await;

    assert_eq!(
        due_pairs(&w).await,
        pairs(&[(w.t1, "billing"), (w.t2, "support")])
    );
}

/// A claim marks a record past the retry limit failed and goes on to the next
/// one (#417), so such a record is still work for a worker.
#[tokio::test]
async fn a_record_past_the_retry_limit_still_counts() {
    let w = world().await;
    let t = Uuid::new_v4();
    let spent = |mut r: Record| {
        r.attempts = 1000;
        r.queued_ago = "30 days";
        r.in_order()
    };
    seed(
        &w,
        t,
        &[
            ("spent retry", &[spent(RETRY_DUE)]),
            ("spent and abandoned", &[spent(ABANDONED)]),
        ],
    )
    .await;

    assert_eq!(
        due_scopes(&w, t).await,
        ["spent and abandoned", "spent retry"]
    );
}

#[tokio::test]
async fn a_maintain_request_counts_once_it_is_due_and_no_claim_holds_it() {
    let w = world().await;
    let t = Uuid::new_v4();
    let admin = w.db.admin().await;
    for (scope, due_in, leased_for) in [
        ("due", "-1 second", None),
        ("later", "1 hour", None),
        ("held", "-1 second", Some("1 hour")),
        ("lease ended", "-1 second", Some("-1 second")),
        ("both", "-1 second", None),
        ("never", "infinity", None),
    ] {
        admin
            .query_typed(
                "insert into gnomon.maintain_request (tenant_id, scope, due_at, lease_until)
                 values ($1, $2, now() + $3::interval, now() + $4::interval)
                 returning 1",
                &[
                    (&t, Type::UUID),
                    (&scope, Type::TEXT),
                    (&due_in, Type::TEXT),
                    (&leased_for, Type::TEXT),
                ],
            )
            .await
            .unwrap();
    }
    // A pair with a due stage and a due request appears once.
    seed(&w, t, &[("both", &[WAITING])]).await;

    assert_eq!(due_scopes(&w, t).await, ["both", "due", "lease ended"]);
}

/// The function states the claim's rule itself, so this holds it to
/// `gnomon.claimable_stages` over every two records a Scope can hold, in and
/// out of the order.
#[tokio::test]
async fn the_pairs_are_those_the_claims_rule_finds_a_record_in() {
    let w = world().await;
    let t = Uuid::new_v4();
    let states: Vec<Record> = STATES.iter().flat_map(|r| [*r, r.in_order()]).collect();
    let scopes: Vec<(String, [Record; 2])> = states
        .iter()
        .enumerate()
        .flat_map(|(i, first)| {
            states
                .iter()
                .enumerate()
                .map(move |(j, second)| (format!("{i} then {j}"), [*first, *second]))
        })
        .collect();
    let seeded: Vec<(&str, &[Record])> = scopes
        .iter()
        .map(|(scope, records)| (scope.as_str(), records.as_slice()))
        .collect();
    seed(&w, t, &seeded).await;

    let names: Vec<&str> = seeded.iter().map(|(scope, _)| *scope).collect();
    let mut claimable: Vec<String> =
        w.db.admin()
            .await
            .query_typed(
                "select distinct c.scope from gnomon.claimable_stages($1, $2, null) c",
                &[(&t, Type::UUID), (&names, Type::TEXT_ARRAY)],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect();
    claimable.sort();
    assert!(!claimable.is_empty() && claimable.len() < scopes.len());

    assert_eq!(due_scopes(&w, t).await, claimable);
}

#[tokio::test]
async fn only_the_worker_may_execute_it() {
    let w = world().await;
    let admin = w.db.admin().await;
    let grantees: Vec<String> = admin
        .query_typed(
            &format!(
                "select a.grantee::regrole::text from pg_proc p, aclexplode(p.proacl) a
                 where p.oid = '{DUE_PAIRS}'::regprocedure order by 1"
            ),
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert_eq!(grantees, ["gnomon_scheduler", WORKER]);

    let call = "select * from gnomon.due_pairs()";
    let mut client = w.db.login().await;
    assert_refused(client.query(call, &[]).await, "the login role");
    let both = claims(w.t1, &["support", "billing"]);
    let tx = as_caller(&mut client, USER, &both).await;
    assert_refused(tx.query(call, &[]).await, USER);
    tx.rollback().await.unwrap();
    let mut admin = w.db.admin().await;
    let tx = as_writer(&mut admin, &both).await;
    assert_refused(tx.query(call, &[]).await, "gnomon_writer");
    tx.rollback().await.unwrap();
    for role in ["gnomon_definer", "gnomon_eraser"] {
        let tx = as_caller(&mut admin, role, &both).await;
        assert_refused(tx.query(call, &[]).await, role);
        tx.rollback().await.unwrap();
    }
}

#[tokio::test]
async fn its_owner_reads_the_columns_it_needs_and_holds_no_other_right() {
    let w = world().await;
    let admin = w.db.admin().await;
    let lines = async |sql: &str| -> Vec<String> {
        admin
            .query(sql, &[])
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect()
    };

    let columns = lines(
        "select format('%s.%s %s', c.oid::regclass, a.attname, p)
         from pg_class c
         join pg_attribute a on a.attrelid = c.oid and a.attnum > 0 and not a.attisdropped,
              unnest(array['SELECT', 'INSERT', 'UPDATE', 'REFERENCES']) p
         where c.relkind in ('r', 'p', 'v', 'm', 'f')
           and c.relnamespace::regnamespace::text not in ('pg_catalog', 'information_schema')
           and has_column_privilege('gnomon_scheduler', c.oid, a.attnum, p)
           and has_schema_privilege('gnomon_scheduler', c.relnamespace, 'USAGE')
         order by 1",
    )
    .await;
    assert_eq!(
        columns,
        [
            "gnomon.maintain_request.due_at SELECT",
            "gnomon.maintain_request.lease_until SELECT",
            "gnomon.maintain_request.scope SELECT",
            "gnomon.maintain_request.tenant_id SELECT",
            "gnomon.stage_record.created_at SELECT",
            "gnomon.stage_record.episode_id SELECT",
            "gnomon.stage_record.in_order SELECT",
            "gnomon.stage_record.lease_until SELECT",
            "gnomon.stage_record.retry_at SELECT",
            "gnomon.stage_record.scope SELECT",
            "gnomon.stage_record.stage SELECT",
            "gnomon.stage_record.status SELECT",
            "gnomon.stage_record.tenant_id SELECT",
        ]
    );
    // Rights on a whole table, and on a sequence.
    let others = lines(
        "select format('%s %s', c.oid::regclass, p)
         from pg_class c, unnest(array['DELETE', 'TRUNCATE', 'TRIGGER']) p
         where c.relnamespace = 'gnomon'::regnamespace and c.relkind in ('r', 'p', 'v', 'm')
           and has_table_privilege('gnomon_scheduler', c.oid, p)
         union all
         select c.oid::regclass::text from pg_class c
         where c.relnamespace = 'gnomon'::regnamespace
           and case when c.relkind = 'S'
                    then has_sequence_privilege('gnomon_scheduler', c.oid, 'SELECT, UPDATE, USAGE')
                    else false end",
    )
    .await;
    assert_eq!(others, Vec::<String>::new());
    let functions = lines(
        "select p.oid::regprocedure::text from pg_proc p
         where p.pronamespace = 'gnomon'::regnamespace
           and has_function_privilege('gnomon_scheduler', p.oid, 'EXECUTE')",
    )
    .await;
    assert_eq!(functions, [DUE_PAIRS]);
    let owned = lines(
        "select pg_describe_object(classid, objid, objsubid) from pg_shdepend
         where refobjid = 'gnomon_scheduler'::regrole and deptype = 'o'
           and classid <> 'pg_default_acl'::regclass
           and dbid = (select oid from pg_database where datname = current_database())",
    )
    .await;
    assert_eq!(owned, ["function gnomon.due_pairs()"]);
    // Its two policies, and no other that names it.
    let policies = lines(
        "select format('%s %s %s %s %s', tablename, policyname, cmd, roles, qual)
         from pg_policies where 'gnomon_scheduler' = any (roles) order by 1",
    )
    .await;
    assert_eq!(
        policies,
        [
            "maintain_request maintain_request_scheduler SELECT {gnomon_scheduler} true",
            "stage_record stage_record_scheduler SELECT {gnomon_scheduler} true",
        ]
    );
}

/// The two policies name one role, so they show a row to no caller and to no
/// other definer function.
#[tokio::test]
async fn no_other_role_reads_a_record_or_request_it_could_not_read_before() {
    let w = world().await;
    seed(
        &w,
        w.t1,
        &[("support", &[WAITING]), ("billing", &[WAITING])],
    )
    .await;
    seed(&w, w.t2, &[("support", &[WAITING])]).await;
    let mut admin = w.db.admin().await;
    admin
        .batch_execute(
            "insert into gnomon.maintain_request (tenant_id, scope)
             select tenant_id, scope from gnomon.stage_record",
        )
        .await
        .unwrap();

    let seen = "select format('%s %s', r.tenant_id, r.scope) from gnomon.stage_record r
                union all
                select format('%s %s', m.tenant_id, m.scope) from gnomon.maintain_request m
                order by 1";
    let twice = |of: &[(Uuid, &str)]| {
        let mut rows: Vec<String> = of
            .iter()
            .flat_map(|(t, s)| std::iter::repeat_n(format!("{t} {s}"), 2))
            .collect();
        rows.sort();
        rows
    };
    // What each role read before the scheduler role existed: its Tenant's
    // rows of the Scopes its claims allow, and for Erasure all of its
    // Tenant's.
    let own = twice(&[(w.t1, "support")]);
    let tenant = twice(&[(w.t1, "support"), (w.t1, "billing")]);
    let narrow = claims(w.t1, &["support"]);
    for (role, expected) in [
        (USER, &own),
        (WORKER, &own),
        ("gnomon_writer", &own),
        ("gnomon_eraser", &tenant),
    ] {
        let tx = as_caller(&mut admin, role, &narrow).await;
        let rows: Vec<String> = tx
            .query(seen, &[])
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect();
        assert_eq!(&rows, expected, "{role}");
        tx.rollback().await.unwrap();
    }
    let tx = as_caller(&mut admin, "gnomon_definer", &narrow).await;
    assert_refused(tx.query(seen, &[]).await, "gnomon_definer");
    tx.rollback().await.unwrap();

    // And the scheduler reads nothing else of a row.
    for sql in [
        "select last_error_code from gnomon.stage_record",
        "select attempts from gnomon.stage_record",
        "select request_seq from gnomon.maintain_request",
        "select content from gnomon.episode",
        "select * from gnomon.stage_usage",
        "delete from gnomon.maintain_request",
    ] {
        let tx = as_caller(&mut admin, "gnomon_scheduler", &narrow).await;
        assert_refused(tx.query(sql, &[]).await, sql);
        tx.rollback().await.unwrap();
    }
}
