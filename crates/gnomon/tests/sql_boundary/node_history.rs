//! Nodes, Contributions, Versions and Citations (ADR-0007, ADR-0008,
//! ADR-0009). Callers write them as the invoker, so the grants, the guard
//! triggers and RLS are the barrier.

use crate::helpers::{
    USER, WORKER, as_caller, as_writer, assert_invalid_write, assert_refused, claims, edges, nodes,
    own_xid, restore_marks, version_rows, world, write_node,
};
use crate::support;
use crate::support::TestDb;
use gnomon::{EpisodeId, NewEpisode, Scope, Store, TenantId};
use serde_json::json;
use tokio_postgres::error::SqlState;
use tokio_postgres::types::Type;
use uuid::Uuid;

/// Every row of the tables a write may delete from or update, past RLS.
async fn history_rows(db: &TestDb) -> Vec<String> {
    let admin = db.admin().await;
    let mut rows = Vec::new();
    for table in [
        "version",
        "citation",
        "summary",
        "summary_citation",
        "community",
        "community_member",
        "community_citation",
    ] {
        rows.extend(
            admin
                .query_typed(
                    &format!("select t::text from gnomon.{table} t order by 1"),
                    &[],
                )
                .await
                .unwrap()
                .iter()
                .map(|r| format!("{table}: {}", r.get::<_, String>(0))),
        );
    }
    rows
}

/// The merge's compute step is granted to the roles the merge is granted to,
/// and to no other. It runs as the invoker, under the caller's row security,
/// so it grants no right of its own, and it is `stable`, so PostgreSQL
/// refuses any write it would make (ADR-0007, ADR-0009).
#[tokio::test]
async fn the_merge_candidates_are_granted_as_the_merge_is_and_run_as_the_invoker_writing_nothing() {
    let w = world().await;
    let admin = w.db.admin().await;
    let rows = admin
        .query_typed(
            "select p.proname::text, p.prosecdef, p.provolatile::text,
                    array(select coalesce(nullif(a.grantee, 0)::regrole::text, 'public')
                          from aclexplode(p.proacl) a
                          where a.grantee <> p.proowner and a.privilege_type = 'EXECUTE'
                          order by 1)
             from pg_proc p
             where p.pronamespace = 'gnomon'::regnamespace
               and p.proname in ('merge_versions', 'merge_candidates')
             order by 1",
            &[],
        )
        .await
        .unwrap();
    let found: Vec<(String, bool, String, Vec<String>)> = rows
        .iter()
        .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3)))
        .collect();
    let grantees = vec!["gnomon_eraser".to_owned(), "gnomon_writer".to_owned()];
    assert_eq!(
        found,
        [
            (
                "merge_candidates".into(),
                false,
                "s".into(),
                grantees.clone()
            ),
            ("merge_versions".into(), false, "v".into(), grantees),
        ]
    );
}

/// The merge and an Erasure's replay take no rule, no function reads a
/// Kind's rule at a past Recorded time, and a Version records no rule: each
/// row records its own rule, and the merge reads only the rows (ADR-0055).
#[tokio::test]
async fn the_merge_and_the_replay_take_no_rule_read_no_rule_history_and_record_none_on_a_version() {
    let n = nodes().await;
    let admin = n.w.db.admin().await;
    let names = |sql: &'static str| {
        let admin = &admin;
        async move {
            admin
                .query_typed(sql, &[])
                .await
                .unwrap()
                .iter()
                .map(|r| r.get::<_, String>(0))
                .collect::<Vec<_>>()
        }
    };
    // No argument of the merge, its compute step, the write path's recompute
    // or the replay is named like a rule or has the rule's type.
    let takes_a_rule = names(
        "select p.proname || ' ' || coalesce(a.name, '') from pg_proc p
         cross join lateral unnest(p.proargtypes::oid[], p.proargnames) a(type, name)
         where p.pronamespace = 'gnomon'::regnamespace
           and p.proname in ('merge_versions', 'merge_candidates', 'recompute_versions',
                             'replay_versions')
           and (a.name ~ 'rule' or a.type = 'gnomon.merge_rule'::regtype)",
    )
    .await;
    assert_eq!(takes_a_rule, Vec::<String>::new());
    let history = names(
        "select p.proname::text from pg_proc p
         where p.pronamespace = 'gnomon'::regnamespace and p.proname ~ 'merge_rule_at'",
    )
    .await;
    assert_eq!(history, Vec::<String>::new());
    // Only the rows a call stores, and the Kind's setting, hold a rule: no
    // Version, and no copy of one, records it.
    let holds_a_rule = names(
        "select c.table_name::text from information_schema.columns c
         where c.table_schema = 'gnomon'
           and (c.column_name ~ 'merge_rule' or c.udt_name = 'merge_rule')
         order by 1",
    )
    .await;
    assert_eq!(
        holds_a_rule,
        ["bound_statement", "contribution", "kind_merge"]
    );
}

#[tokio::test]
async fn as_the_writer_role_inserting_a_row_no_write_function_makes_is_refused() {
    // The write functions check each row before they insert it, and the
    // tables' insert checks hold the writer role itself to the same rules.
    let e = edges().await;
    let (t1, n1, e1) = (e.n.w.t1, e.n.n1, e.e1);
    let ep = e.n.w.t1_support;
    let claims = claims(t1, &["support"]);
    let episode = "(select reference_time from gnomon.episode where id = $2), \
                   (select recorded_at from gnomon.episode where id = $2)";

    // A Citation of a closed Version, beside current ones in its Scope.
    let mut client = e.n.w.db.admin().await;
    let tx = as_writer(&mut client, &claims).await;
    let r = tx
        .execute_typed(
            &format!(
                "insert into gnomon.citation (tenant_id, scope, version_id, episode_id, property,
                   episode_reference_time, episode_recorded_at)
                 values ($1, 'support', $3, $2, 'role', {episode})"
            ),
            &[
                (&t1, Type::UUID),
                (&ep, Type::UUID),
                (&e.n.closed, Type::UUID),
            ],
        )
        .await;
    match r {
        Err(err) => {
            assert_eq!(
                err.code(),
                Some(&SqlState::INSUFFICIENT_PRIVILEGE),
                "{err:?}"
            );
            assert_eq!(
                err.as_db_error().unwrap().message(),
                "a Citation may be added only to a current Version"
            );
        }
        Ok(n) => panic!("a Citation of a closed Version was added: {n}"),
    }
    drop(tx);

    // A Sentence of a Node's Version, beside an Edge Version in its Scope.
    let tx = as_writer(&mut client, &claims).await;
    assert_invalid_write(
        tx.execute_typed(
            "insert into gnomon.sentence (tenant_id, scope, version_id, sentence)
             values ($1, 'support', $2, 'a sentence')",
            &[(&t1, Type::UUID), (&e.n.open, Type::UUID)],
        )
        .await,
        &format!(
            "a Sentence states what an Edge Version says; {} is not one",
            e.n.open
        ),
    );
    drop(tx);

    // A statement's Contribution, in the statement's own transaction, that
    // differs from it in one way.
    let statement = |kind: &'static str, version: Option<Uuid>, stated: &str| {
        format!(
            "insert into gnomon.statement (tenant_id, scope, {stated}, episode_id, kind, version_id,
               valid_from, valid_from_precision, valid_to, valid_to_precision,
               episode_reference_time, episode_recorded_at)
             values ($1, 'support', $3, $2, '{kind}', {}, '2024-01-01', 'day', '2024-02-01', 'day',
               {episode})
             returning id",
            version.map_or("null".to_owned(), |v| format!("'{v}'"))
        )
    };
    for (kind, version, stated, value, valid_to, what) in [
        (
            "correction",
            None,
            e1,
            "\"x\"",
            "2024-02-01",
            "of another Node or Edge",
        ),
        (
            "correction",
            None,
            n1,
            "\"x\"",
            "2024-03-01",
            "over another Valid time",
        ),
        (
            "end_of_validity",
            Some(e.n.open),
            n1,
            "\"x\"",
            "2024-02-01",
            "stating a value for an End of validity",
        ),
    ] {
        let tx = as_writer(&mut client, &claims).await;
        let id: i64 = tx
            .query_typed(
                &statement(
                    kind,
                    version,
                    if stated == n1 { "node_id" } else { "edge_id" },
                ),
                &[(&t1, Type::UUID), (&ep, Type::UUID), (&stated, Type::UUID)],
            )
            .await
            .unwrap()[0]
            .get(0);
        let r = tx
            .execute_typed(
                &format!(
                    "insert into gnomon.contribution (tenant_id, scope, node_id, episode_id,
                       property, value, valid_from, valid_from_precision, valid_to,
                       valid_to_precision, episode_reference_time, episode_recorded_at,
                       statement_id, merge_rule)
                     values ($1, 'support', $3, $2, 'name', '{value}', '2024-01-01', 'day',
                       '{valid_to}', 'day', {episode}, $4, 'latest_wins')"
                ),
                &[
                    (&t1, Type::UUID),
                    (&ep, Type::UUID),
                    (&n1, Type::UUID),
                    (&id, Type::INT8),
                ],
            )
            .await;
        match r {
            Err(err) => assert_eq!(
                err.as_db_error().map(|d| d.message()),
                Some(
                    "a Contribution of a statement is of the statement's Node or Edge, Episode \
                     and Valid time, and an End of validity or a Retraction states only null"
                ),
                "{what}: {err:?}"
            ),
            Ok(n) => panic!("a statement's Contribution {what} was added: {n}"),
        }
    }

    // A bound statement that names another Edge than its Contribution's, or
    // gives an infinite bound.
    let contribution: i64 =
        e.n.w
            .db
            .admin()
            .await
            .query_typed(
                "select id from gnomon.contribution where node_id = $1 order by id limit 1",
                &[(&n1, Type::UUID)],
            )
            .await
            .unwrap()[0]
            .get(0);
    let bound = |versioned: &str, at: &str| {
        format!(
            "insert into gnomon.bound_statement (tenant_id, scope, {versioned}, episode_id,
               contribution_id, side, bound_at, bound_precision, episode_reference_time,
               episode_recorded_at, merge_rule)
             values ($1, 'support', $3, $2, $4, 'to', '{at}', 'day', {episode}, 'latest_wins')"
        )
    };
    let tx = as_writer(&mut client, &claims).await;
    assert_invalid_write(
        tx.execute_typed(
            &bound("edge_id", "2030-01-01"),
            &[
                (&t1, Type::UUID),
                (&ep, Type::UUID),
                (&e1, Type::UUID),
                (&contribution, Type::INT8),
            ],
        )
        .await,
        "a statement names the Edge of the Contribution it is about",
    );
    drop(tx);
    let tx = as_writer(&mut client, &claims).await;
    let err = tx
        .execute_typed(
            &bound("node_id", "infinity"),
            &[
                (&t1, Type::UUID),
                (&ep, Type::UUID),
                (&n1, Type::UUID),
                (&contribution, Type::INT8),
            ],
        )
        .await
        .unwrap_err();
    // The insert check leaves an infinite bound to the table's constraints,
    // so the row fails before a kind is classed for it.
    assert_eq!(err.code(), Some(&SqlState::NOT_NULL_VIOLATION), "{err:?}");
    drop(tx);

    // A statement waits for the Node's lock, which another statement about
    // it holds until its transaction ends.
    let holder = as_writer(&mut client, &claims).await;
    let insert = statement("correction", None, "node_id");
    let params: &[(&(dyn tokio_postgres::types::ToSql + Sync), Type)] =
        &[(&t1, Type::UUID), (&ep, Type::UUID), (&n1, Type::UUID)];
    holder.query_typed(&insert, params).await.unwrap();
    let mut other = e.n.w.db.admin().await;
    let tx = as_writer(&mut other, &claims).await;
    tx.batch_execute("set local lock_timeout = '200ms'")
        .await
        .unwrap();
    let err = tx.query_typed(&insert, params).await.unwrap_err();
    assert_eq!(err.code(), Some(&SqlState::LOCK_NOT_AVAILABLE), "{err:?}");
    drop(tx);
    drop(holder);

    // The checks a write calls, called naming another Tenant than the
    // claims', find none of the caller's own Kinds, Nodes, Edges or
    // Contributions.
    let store = Store::connect(&e.n.w.db.login_url(), &support::connect_options())
        .await
        .unwrap();
    e.n.w.db.grant_kind_registration(WORKER).await;
    let worker = store.as_worker(TenantId(t1), Scope::new("support"), None);
    for (name, of) in [
        ("person", gnomon::KindOf::Node),
        (
            "employs",
            gnomon::KindOf::Edge {
                source: vec![],
                target: vec![],
            },
        ),
    ] {
        worker
            .register_kind(&gnomon::NewKind {
                tenant: Some(TenantId(t1)),
                name: name.into(),
                of,
                parent: None,
                properties: json!({ "type": "object", "properties": { "role": { "type": "string" } } }),
                search: vec![],
            })
            .await
            .unwrap();
    }
    let t2 = e.n.w.t2;
    let tx = as_writer(&mut client, &claims).await;
    for check in ["check_node_value", "check_edge_value"] {
        let kind = if check == "check_node_value" {
            "person"
        } else {
            "employs"
        };
        tx.batch_execute("savepoint a_check").await.unwrap();
        assert_invalid_write(
            tx.query_typed(
                &format!("select gnomon.{check}($1, '{kind}', 'role', '\"lead\"')"),
                &[(&t2, Type::UUID)],
            )
            .await,
            &format!("Kind \"{kind}\" has no property \"role\""),
        );
        tx.batch_execute("rollback to savepoint a_check")
            .await
            .unwrap();
    }
    let bounds = tx
        .query_typed(
            "select bound_at from gnomon.contribution_bound($1, $2, 'to') where bound_at is not null",
            &[(&t2, Type::UUID), (&contribution, Type::INT8)],
        )
        .await
        .unwrap();
    assert!(
        bounds.is_empty(),
        "a bound of the caller's own Contribution"
    );
}

#[tokio::test]
async fn as_the_writer_role_deleting_or_rewriting_committed_history_changes_nothing() {
    // The write functions run as `gnomon_writer` (#81). Its policies let it
    // delete only the rows its own transaction wrote, and change a
    // committed row only by closing it at the start of the current
    // transaction. Its grants let it update only the Recorded-time end.
    let n = nodes().await;
    let store = Store::connect(&n.w.db.login_url(), &support::connect_options())
        .await
        .unwrap();
    let caller = store.as_worker(TenantId(n.w.t1), Scope::new("support"), None);
    let cites = vec![gnomon::DerivedCitation::of(EpisodeId(n.w.t1_support))];
    let gnomon::SummaryId(summary) = caller
        .write_summary(
            TenantId(n.w.t1),
            &gnomon::NewSummary {
                scope: Scope::new("support"),
                node: gnomon::NodeId(n.n1),
                content: "a Summary".into(),
                as_of_valid: "2024-06-01T00:00:00Z".parse().unwrap(),
                citations: cites.clone(),
            },
            0,
            0,
        )
        .await
        .unwrap();
    let gnomon::CommunityId(community) = caller
        .write_community(
            TenantId(n.w.t1),
            &gnomon::NewCommunity {
                scope: Scope::new("support"),
                replaces: vec![],
                inherits: None,
                members: vec![gnomon::NodeId(n.n1)],
                content: "a Community".into(),
                as_of_valid: "2024-06-01T00:00:00Z".parse().unwrap(),
                citations: cites,
            },
            0,
        )
        .await
        .unwrap();
    let before = history_rows(&n.w.db).await;
    let claims = claims(n.w.t1, &["support"]);

    // Statements that reach no row: deletes of committed rows, and updates
    // of a row that is already closed.
    let none = [
        ("delete from gnomon.version where node_id = $1", n.n1),
        ("delete from gnomon.citation where version_id = $1", n.open),
        (
            "delete from gnomon.citation where version_id = $1",
            n.closed,
        ),
        ("delete from gnomon.summary where id = $1", summary),
        (
            "delete from gnomon.summary_citation where summary_id = $1",
            summary,
        ),
        ("delete from gnomon.community where id = $1", community),
        (
            "delete from gnomon.community_member where community_id = $1",
            community,
        ),
        (
            "delete from gnomon.community_citation where community_id = $1",
            community,
        ),
        (
            "update gnomon.version set recorded_to = 'infinity' where id = $1",
            n.closed,
        ),
        (
            "update gnomon.version set recorded_to = transaction_timestamp() where id = $1",
            n.closed,
        ),
    ];
    // Statements the policy's check or the grants refuse.
    let refused = [
        (
            "update gnomon.version set recorded_to = now() - interval '1 second' where id = $1",
            n.open,
        ),
        (
            "update gnomon.version set recorded_to = now() + interval '1 day' where id = $1",
            n.open,
        ),
        (
            "update gnomon.version set props = '{\"name\": \"forged\"}' where id = $1",
            n.open,
        ),
        (
            "update gnomon.version set recorded_from = '2000-01-01' where id = $1",
            n.open,
        ),
        (
            "update gnomon.version set closed_in = null where id = $1",
            n.closed,
        ),
        (
            "update gnomon.summary set recorded_to = now() - interval '1 second' where id = $1",
            summary,
        ),
        (
            "update gnomon.summary set content = 'forged' where id = $1",
            summary,
        ),
        (
            "update gnomon.community set recorded_to = now() + interval '1 day' where id = $1",
            community,
        ),
        (
            "update gnomon.contribution set value = '\"forged\"' where node_id = $1",
            n.n1,
        ),
        ("delete from gnomon.contribution where node_id = $1", n.n1),
        (
            "update gnomon.citation set place = 'forged' where version_id = $1",
            n.open,
        ),
        ("delete from gnomon.node where id = $1", n.n1),
        ("delete from gnomon.episode where tenant_id = $1", n.w.t1),
        ("truncate gnomon.version cascade", n.n1),
    ];
    for (sql, target) in none {
        let mut client = n.w.db.admin().await;
        let tx = as_writer(&mut client, &claims).await;
        let params: &[(&(dyn tokio_postgres::types::ToSql + Sync), Type)] =
            &[(&target, Type::UUID)];
        let changed = tx.execute_typed(sql, params).await.unwrap();
        assert_eq!(changed, 0, "{sql} changed {changed} rows");
        tx.commit().await.unwrap();
    }
    for (sql, target) in refused {
        let mut client = n.w.db.admin().await;
        let tx = as_writer(&mut client, &claims).await;
        let r = if sql.starts_with("truncate") {
            tx.batch_execute(sql).await.map(|()| 0)
        } else {
            tx.execute_typed(sql, &[(&target, Type::UUID)]).await
        };
        match r {
            Err(e) => assert!(
                e.code() == Some(&SqlState::INSUFFICIENT_PRIVILEGE)
                    || e.code() == Some(&SqlState::CHECK_VIOLATION),
                "{sql}: {e:?}"
            ),
            Ok(changed) => panic!("{sql} was allowed and changed {changed} rows"),
        }
    }
    assert_eq!(history_rows(&n.w.db).await, before);

    // In its own transaction the writer closes the open Version, and deletes
    // the Version and Citations its own write made, as the write path does.
    let mut client = n.w.db.admin().await;
    let tx = as_writer(&mut client, &claims).await;
    let closed = tx
        .execute_typed(
            "update gnomon.version set recorded_to = transaction_timestamp() where id = $1",
            &[(&n.open, Type::UUID)],
        )
        .await
        .unwrap();
    assert_eq!(closed, 1);
    let closed_in: bool = tx
        .query_typed(
            "select closed_in = pg_current_xact_id() from gnomon.version where id = $1",
            &[(&n.open, Type::UUID)],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert!(closed_in, "the closing transaction is recorded");
    let reopened = tx
        .execute_typed(
            "update gnomon.version set recorded_to = 'infinity' where id = $1",
            &[(&n.open, Type::UUID)],
        )
        .await
        .unwrap();
    assert_eq!(reopened, 1, "a Version this transaction closed reopens");
    write_node(
        &tx,
        n.w.t1,
        n.n1,
        Some(n.w.t1_support),
        json!({ "name": "third" }),
    )
    .await
    .unwrap();
    let fresh: Uuid = tx
        .query_typed(
            "select id from gnomon.version where node_id = $1 and recorded_to = 'infinity'",
            &[(&n.n1, Type::UUID)],
        )
        .await
        .unwrap()[0]
        .get(0);
    let deleted = tx
        .execute_typed(
            "delete from gnomon.citation where version_id = $1",
            &[(&fresh, Type::UUID)],
        )
        .await
        .unwrap();
    assert_eq!(deleted, 1, "the transaction's own Citation");
    let deleted = tx
        .execute_typed(
            "delete from gnomon.version where id = $1",
            &[(&fresh, Type::UUID)],
        )
        .await
        .unwrap();
    assert_eq!(deleted, 1, "the transaction's own Version");
    let deleted = tx
        .execute_typed(
            "delete from gnomon.version where id = $1",
            &[(&n.open, Type::UUID)],
        )
        .await
        .unwrap();
    assert_eq!(deleted, 0, "a committed Version, after deleting its own");
    drop(tx);
    assert_eq!(history_rows(&n.w.db).await, before);
}

/// Whether a Version is closed, and how many Citations it has, past RLS.
/// `None` when the Version is gone.
async fn version_state(db: &TestDb, version: Uuid) -> (Option<bool>, i64) {
    let row = db
        .admin()
        .await
        .query_typed(
            "select (select recorded_to <> 'infinity' from gnomon.version where id = $1),
                    (select count(*) from gnomon.citation where version_id = $1)",
            &[(&version, Type::UUID)],
        )
        .await
        .unwrap();
    (row[0].get(0), row[0].get(1))
}

#[tokio::test]
async fn a_restored_mark_that_matches_the_writers_transaction_lets_it_delete_no_version_or_citation()
 {
    // After pg_dump and restore, a new cluster counts transaction ids from
    // the start again, so a later transaction can have the id an old row
    // carries. The writer's delete policies pair the mark with the start
    // time, so that row is committed history and stays (#487).
    let n = nodes().await;
    let c = claims(n.w.t1, &["support"]);
    let (_, cited) = version_state(&n.w.db, n.open).await;
    assert!(cited > 0, "the open Version has a Citation");

    let mut client = n.w.db.admin().await;
    let tx = as_writer(&mut client, &c).await;
    let me = own_xid(&tx).await;
    restore_marks(
        &n.w.db,
        &format!(
            "update gnomon.citation set written_in = '{me}'::xid8 where version_id = '{}';
             update gnomon.version set written_in = '{me}'::xid8 where id = '{}'",
            n.open, n.open
        ),
    )
    .await;
    let deleted = tx
        .execute_typed(
            "delete from gnomon.citation where version_id = $1",
            &[(&n.open, Type::UUID)],
        )
        .await
        .unwrap();
    assert_eq!(
        deleted, 0,
        "a restored Citation with this transaction's mark"
    );
    // A Version with Citations: a delete that the policy let through would
    // fail on the foreign key, and a test that needs the policy alone to
    // stop it must not pass for that reason.
    restore_marks(
        &n.w.db,
        &format!(
            "delete from gnomon.citation where version_id = '{}'",
            n.open
        ),
    )
    .await;
    let deleted = tx
        .execute_typed(
            "delete from gnomon.version where id = $1",
            &[(&n.open, Type::UUID)],
        )
        .await
        .unwrap();
    assert_eq!(
        deleted, 0,
        "a restored Version with this transaction's mark"
    );
    drop(tx);
    assert_eq!(version_state(&n.w.db, n.open).await, (Some(false), 0));
}

#[tokio::test]
async fn a_restored_mark_that_matches_the_writers_transaction_closes_and_keeps_the_old_version() {
    let n = nodes().await;
    let c = claims(n.w.t1, &["support"]);
    let (_, cited) = version_state(&n.w.db, n.open).await;
    let mut client = n.w.db.admin().await;
    let tx = as_writer(&mut client, &c).await;
    let me = own_xid(&tx).await;
    restore_marks(
        &n.w.db,
        &format!(
            "update gnomon.citation set written_in = '{me}'::xid8 where version_id = '{}';
             update gnomon.version set written_in = '{me}'::xid8 where id = '{}'",
            n.open, n.open
        ),
    )
    .await;
    write_node(
        &tx,
        n.w.t1,
        n.n1,
        Some(n.w.t1_support),
        json!({ "name": "third" }),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        version_state(&n.w.db, n.open).await,
        (Some(true), cited),
        "the old Version is closed and kept with its Citations"
    );
    let (versions, _) = version_rows(&n.w.db, n.n1).await;
    assert_eq!(versions, 3, "first, second and third");
}

#[tokio::test]
async fn a_restored_mark_that_matches_the_writers_transaction_reopens_no_closed_version() {
    // The test leaves the Node its closed Version alone, so that reopening
    // it would break no table rule: only the update policy stands in the way.
    let n = nodes().await;
    let c = claims(n.w.t1, &["support"]);
    let mut client = n.w.db.admin().await;
    let tx = as_writer(&mut client, &c).await;
    let me = own_xid(&tx).await;
    restore_marks(
        &n.w.db,
        &format!(
            "delete from gnomon.citation where version_id = '{open}';
             delete from gnomon.version where id = '{open}';
             update gnomon.version set closed_in = '{me}'::xid8 where id = '{closed}'",
            open = n.open,
            closed = n.closed
        ),
    )
    .await;
    let reopened = tx
        .execute_typed(
            "update gnomon.version set recorded_to = 'infinity' where id = $1",
            &[(&n.closed, Type::UUID)],
        )
        .await
        .unwrap();
    assert_eq!(reopened, 0, "a restored closed Version with this mark");
    // The merge writes the closed Version's values again. It records them as
    // a new Version and leaves the old one closed.
    write_node(
        &tx,
        n.w.t1,
        n.n1,
        Some(n.w.t1_support),
        json!({ "name": "first" }),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(version_state(&n.w.db, n.closed).await.0, Some(true));
    let (versions, _) = version_rows(&n.w.db, n.n1).await;
    assert_eq!(versions, 2, "the closed Version and a new one");
}

#[tokio::test]
async fn a_restored_mark_on_a_row_from_a_later_time_still_refuses_the_write() {
    // Another transaction's write shows as a Version recorded at or after
    // this transaction's start. A restored mark equal to this transaction's
    // id does not make that row this transaction's own.
    let n = nodes().await;
    let c = claims(n.w.t1, &["support"]);
    let mut client = n.w.db.admin().await;
    let tx = as_writer(&mut client, &c).await;
    let me = own_xid(&tx).await;
    restore_marks(
        &n.w.db,
        &format!(
            "update gnomon.version
               set written_in = '{me}'::xid8, recorded_from = now() + interval '1 day'
               where id = '{}'",
            n.open
        ),
    )
    .await;
    let err = write_node(
        &tx,
        n.w.t1,
        n.n1,
        Some(n.w.t1_support),
        json!({ "name": "third" }),
    )
    .await
    .expect_err("a Version recorded after this transaction started");
    assert_eq!(
        err.code(),
        Some(&SqlState::T_R_SERIALIZATION_FAILURE),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_restored_close_mark_on_a_row_closed_at_a_later_time_still_refuses_the_write() {
    // The same for a Version closed at or after this transaction's start.
    // The test leaves the Node one closed Version, so the table's no-overlap
    // rule lets its Recorded time end later.
    let n = nodes().await;
    let c = claims(n.w.t1, &["support"]);
    let mut client = n.w.db.admin().await;
    let tx = as_writer(&mut client, &c).await;
    let me = own_xid(&tx).await;
    restore_marks(
        &n.w.db,
        &format!(
            "delete from gnomon.citation where version_id = '{open}';
             delete from gnomon.version where id = '{open}';
             update gnomon.version
               set closed_in = '{me}'::xid8, recorded_to = now() + interval '1 day'
               where id = '{closed}'",
            open = n.open,
            closed = n.closed
        ),
    )
    .await;
    let err = write_node(
        &tx,
        n.w.t1,
        n.n1,
        Some(n.w.t1_support),
        json!({ "name": "third" }),
    )
    .await
    .expect_err("a Version closed after this transaction started");
    assert_eq!(
        err.code(),
        Some(&SqlState::T_R_SERIALIZATION_FAILURE),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_transaction_still_deletes_and_reopens_the_rows_it_wrote_and_closed_itself() {
    // The variant without a restored mark. One transaction writes a third
    // value, which is deleted with its Citation when the transaction writes
    // the second value again, and the second Version, which it closed, is
    // reopened rather than recorded anew.
    let n = nodes().await;
    let c = claims(n.w.t1, &["support"]);
    let mut client = n.w.db.admin().await;
    let tx = as_writer(&mut client, &c).await;
    for name in ["third", "second"] {
        write_node(
            &tx,
            n.w.t1,
            n.n1,
            Some(n.w.t1_support),
            json!({ "name": name }),
        )
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    assert_eq!(
        version_rows(&n.w.db, n.n1).await,
        (2, 2),
        "the third Version and its Citation are gone"
    );
    let open: Uuid =
        n.w.db
            .admin()
            .await
            .query_typed(
                "select id from gnomon.version where node_id = $1 and recorded_to = 'infinity'",
                &[(&n.n1, Type::UUID)],
            )
            .await
            .unwrap()[0]
            .get(0);
    assert_eq!(open, n.open, "the closed second Version was reopened");
}

#[tokio::test]
async fn a_write_with_no_episode_fails() {
    let n = nodes().await;
    let mut client = n.w.db.login().await;
    let tx = as_caller(&mut client, USER, &claims(n.w.t1, &["support"])).await;
    let err = write_node(&tx, n.w.t1, n.n1, None, json!({ "name": "anonymous" }))
        .await
        .expect_err("a write with no Episode was accepted");
    assert_eq!(err.code().map(|c| c.code()), Some(gnomon::INVALID_WRITE));
    assert_eq!(
        err.as_db_error().unwrap().message(),
        "every write cites an Episode"
    );
}

#[tokio::test]
async fn the_write_patch_retract_and_erasure_paths_commit_versions_that_episodes_cite() {
    // The check that refuses an uncited Version at commit lets every Store
    // path through: a write, a patch, two writes to one Node in one
    // transaction, Retract Episode and Erase Episode, which deletes
    // Citations as its replay requires.
    let n = nodes().await;
    n.w.db.grant_erasure(WORKER).await;
    let store = Store::connect(&n.w.db.login_url(), &support::connect_options())
        .await
        .unwrap();
    let t = TenantId(n.w.t1);
    let caller = store.as_worker(t, Scope::new("support"), None);
    let mut episodes = Vec::new();
    for i in 0..4 {
        episodes.push(
            caller
                .record_episode(&NewEpisode {
                    tenant: Some(t),
                    ..NewEpisode::new(
                        Scope::new("support"),
                        format!("Episode {i}"),
                        "2024-01-01T00:00:00Z".parse().unwrap(),
                    )
                })
                .await
                .unwrap(),
        );
    }
    let day = |m: i8| support::utc(2024, m, 1);
    let name = |e: EpisodeId, valid: gnomon::ValidTime, name: &str| {
        gnomon::Patch::new(e, valid, support::erasure::values(json!({ "name": name })))
    };
    let new_node = gnomon::NewNode {
        tenant: Some(t),
        scope: Scope::new("support"),
        kind: gnomon::ROOT_NODE_KIND.into(),
    };
    let (node, _) = caller
        .create_node(
            &new_node,
            &name(episodes[0], gnomon::ValidTime::UNKNOWN, "Ada"),
        )
        .await
        .expect("a write");
    caller
        .write_node(
            t,
            node,
            &name(
                episodes[1],
                gnomon::ValidTime::between(day(1), day(6)),
                "Ada L",
            ),
        )
        .await
        .expect("a patch");
    caller
        .write_nodes(
            t,
            &[
                (
                    node,
                    name(episodes[2], gnomon::ValidTime::between(day(2), day(3)), "B"),
                ),
                (
                    node,
                    name(episodes[2], gnomon::ValidTime::between(day(2), day(4)), "C"),
                ),
            ],
        )
        .await
        .expect("two writes to one Node in one transaction");
    let (alone, _) = caller
        .create_node(
            &new_node,
            &name(episodes[3], gnomon::ValidTime::UNKNOWN, "only one Episode"),
        )
        .await
        .unwrap();
    let retraction = caller
        .retract_episode(t, episodes[3])
        .await
        .expect("Retract Episode");
    assert_eq!(retraction.retracted.len(), 1);
    let erasure = caller
        .erase_episode(t, episodes[1])
        .await
        .expect("Erase Episode");
    assert_eq!(erasure.recomputed_nodes, vec![node]);
    caller
        .erase_node(t, alone)
        .await
        .expect("Erasure of a Node");
    let uncited: i64 = n
        .w
        .db
        .admin()
        .await
        .query_typed(
            "select count(*) from gnomon.version v
             where v.tenant_id = $1 and not exists (
               select from gnomon.citation c where c.tenant_id = v.tenant_id and c.version_id = v.id)",
            &[(&n.w.t1, Type::UUID)],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(uncited, 0);
}

#[tokio::test]
async fn a_caller_cannot_read_or_write_another_tenants_or_scopes_nodes() {
    let n = nodes().await;
    for role in [USER, WORKER] {
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(n.w.t1, &["support"])).await;
        for table in ["node", "contribution", "version", "citation"] {
            let n_other: i64 = tx
                .query_typed(
                    &format!("select count(*) from gnomon.{table} where tenant_id <> $1"),
                    &[(&n.w.t1, Type::UUID)],
                )
                .await
                .unwrap()[0]
                .get(0);
            assert_eq!(n_other, 0, "{role} saw another Tenant's {table} rows");
        }
        let read = tx
            .query_typed(
                "select id from gnomon.read_node($1, $2, now(), null)",
                &[(&n.w.t2, Type::UUID), (&n.n2, Type::UUID)],
            )
            .await
            .unwrap();
        assert!(read.is_empty(), "{role} read Tenant two's Node");
        let cites = tx
            .query_typed(
                "select episode_id from gnomon.list_citations($1, $2)",
                &[(&n.w.t2, Type::UUID), (&n.n2_open, Type::UUID)],
            )
            .await
            .unwrap();
        assert!(cites.is_empty(), "{role} listed Tenant two's Citations");
    }

    // Writes into another Tenant fail at the Tenant check, and writes that
    // name this Tenant but another's Node or Episode find nothing to write.
    let attempts = [
        (
            n.w.t2,
            n.n2,
            n.w.t2_support,
            "another Tenant's Node",
            Some(SqlState::INSUFFICIENT_PRIVILEGE),
        ),
        (
            n.w.t1,
            n.n2,
            n.w.t1_support,
            "another Tenant's Node named in this Tenant",
            None,
        ),
        (
            n.w.t1,
            n.n1,
            n.w.t2_support,
            "citing another Tenant's Episode",
            None,
        ),
        (
            n.w.t1,
            n.n1,
            n.w.t1_billing,
            "citing another Scope's Episode",
            None,
        ),
    ];
    for (tenant, node, episode, what, code) in attempts {
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, WORKER, &claims(n.w.t1, &["support"])).await;
        let err = write_node(
            &tx,
            tenant,
            node,
            Some(episode),
            json!({ "name": "forged" }),
        )
        .await
        .expect_err(what);
        match code {
            Some(c) => assert_eq!(err.code(), Some(&c), "{what}: {err:?}"),
            None => assert_eq!(
                err.code().map(|c| c.code()),
                Some(gnomon::INVALID_WRITE),
                "{what}: {err:?}"
            ),
        }
    }
    let mut client = n.w.db.login().await;
    let tx = as_caller(&mut client, USER, &claims(n.w.t1, &["support"])).await;
    let r = tx
        .query_typed(
            "select gnomon.create_node($1, 'billing', 'node')",
            &[(&n.w.t1, Type::UUID)],
        )
        .await;
    assert_refused(r, "creating a Node in another Scope");
    assert_eq!(
        version_rows(&n.w.db, n.n2).await.0,
        2,
        "Tenant two's Node is untouched"
    );
}

#[tokio::test]
async fn a_write_that_started_before_a_committed_write_to_the_node_fails_and_can_be_retried() {
    let n = nodes().await;
    let mut early = n.w.db.login().await;
    let tx = as_caller(&mut early, USER, &claims(n.w.t1, &["support"])).await;
    // The early transaction's time is fixed when it starts. A write to the
    // Node then commits.
    let store = Store::connect(&n.w.db.login_url(), &support::connect_options())
        .await
        .unwrap();
    store
        .as_worker(TenantId(n.w.t1), Scope::new("support"), None)
        .write_node(
            TenantId(n.w.t1),
            gnomon::NodeId(n.n1),
            &gnomon::Patch::new(
                EpisodeId(n.w.t1_support),
                gnomon::ValidTime::UNKNOWN,
                match json!({ "name": "later" }) {
                    serde_json::Value::Object(m) => m,
                    _ => unreachable!(),
                },
            ),
        )
        .await
        .unwrap();
    let err = write_node(
        &tx,
        n.w.t1,
        n.n1,
        Some(n.w.t1_support),
        json!({ "name": "earlier" }),
    )
    .await
    .expect_err("a write recorded before a committed one");
    assert_eq!(
        err.code(),
        Some(&SqlState::T_R_SERIALIZATION_FAILURE),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_caller_cannot_redirect_the_write_through_its_search_path() {
    let n = nodes().await;
    let mut client = n.w.db.login().await;
    let tx = as_caller(&mut client, USER, &claims(n.w.t1, &["support"])).await;
    tx.batch_execute(
        "create temporary table version (like gnomon.version);
         create temporary table contribution (like gnomon.contribution);
         create function pg_temp.jsonb_path_match(jsonb, jsonpath) returns boolean
           language sql as $$ select true $$;
         set local search_path = pg_temp, public;",
    )
    .await
    .unwrap();
    write_node(
        &tx,
        n.w.t1,
        n.n1,
        Some(n.w.t1_support),
        json!({ "name": "real" }),
    )
    .await
    .unwrap();
    let shadow: i64 = tx
        .query_typed("select (select count(*) from pg_temp.version) + (select count(*) from pg_temp.contribution)", &[])
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(shadow, 0, "the write wrote the caller's shadow tables");
    let err = write_node(
        &tx,
        n.w.t1,
        n.n1,
        Some(n.w.t1_support),
        json!({ "name": 7 }),
    )
    .await
    .expect_err("the write used the caller's shadow rule check");
    assert_eq!(err.code().map(|c| c.code()), Some(gnomon::INVALID_WRITE));
}

#[tokio::test]
async fn a_caller_cannot_recompute_another_tenants_node() {
    let n = nodes().await;
    let before = version_rows(&n.w.db, n.n2).await;
    for (tenant, what) in [
        (n.w.t2, "naming Tenant two"),
        (n.w.t1, "naming its own Tenant"),
    ] {
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, USER, &claims(n.w.t1, &["support"])).await;
        let err = tx
            .query_typed(
                "select * from gnomon.recompute_versions($1, $2, false, '-infinity', 'infinity')",
                &[(&tenant, Type::UUID), (&n.n2, Type::UUID)],
            )
            .await
            .expect_err(what);
        let code = err.code().map(|c| c.code().to_owned());
        assert!(
            code.as_deref() == Some("42501") || code.as_deref() == Some(gnomon::INVALID_WRITE),
            "{what}: {err:?}"
        );
    }
    assert_eq!(version_rows(&n.w.db, n.n2).await, before);
}
