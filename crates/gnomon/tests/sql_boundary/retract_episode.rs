//! Retract Episode (ADR-0003, ADR-0007, ADR-0009). It runs as the invoker, so
//! a caller gets no UPDATE or DELETE right from it, deletes no committed
//! history, and cannot retract an Episode outside its Tenant and Scopes. The
//! marker that stops an Episode's Contributions counting is written only by
//! it.

use crate::helpers::{
    USER, WORKER, as_caller, assert_invalid_write, assert_refused, claims, nodes, own_xid,
    restore_marks,
};
use tokio_postgres::types::Type;
use uuid::Uuid;

const RETRACT_EPISODE: &str = "select versions from gnomon.retract_episode($1, $2)";

#[tokio::test]
async fn retract_episode_deletes_no_committed_row_and_closes_the_version_in_recorded_time_only() {
    let n = nodes().await;
    let t1 = n.w.t1;
    let admin = n.w.db.admin().await;
    let counts = || async {
        admin
            .query_typed(
                "select (select count(*) from gnomon.version),
                        (select count(*) from gnomon.citation),
                        (select count(*) from gnomon.contribution),
                        (select count(*) from gnomon.episode)",
                &[],
            )
            .await
            .unwrap()
            .iter()
            .flat_map(|r| (0..4).map(|i| r.get::<_, i64>(i)).collect::<Vec<_>>())
            .collect::<Vec<_>>()
    };
    let before = counts().await;
    for role in [USER, WORKER] {
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(t1, &["support"])).await;
        let rows = tx
            .query_typed(
                RETRACT_EPISODE,
                &[(&t1, Type::UUID), (&n.w.t1_support, Type::UUID)],
            )
            .await
            .unwrap();
        let retracted: Vec<Uuid> = rows[0].get(0);
        // The first role retracts the open Version, the second finds none.
        assert_eq!(retracted.len(), usize::from(role == USER), "{role}");
        tx.commit().await.unwrap();
    }
    let after = counts().await;
    assert_eq!(after[0], before[0], "no Version row deleted or added");
    assert_eq!(after[1], before[1], "no Citation deleted");
    assert_eq!(
        after[2], before[2],
        "no Contribution deleted or added (#258)"
    );
    assert_eq!(after[3], before[3], "the Episode stays");
    let open = admin
        .query_typed(
            "select recorded_to <> 'infinity' from gnomon.version where id = $1",
            &[(&n.open, Type::UUID)],
        )
        .await
        .unwrap();
    assert!(open[0].get::<_, bool>(0), "closed in Recorded time");
    // Tenant two is untouched.
    let other = admin
        .query_typed(
            "select count(*) from gnomon.version where tenant_id = $1 and recorded_to = 'infinity'",
            &[(&n.w.t2, Type::UUID)],
        )
        .await
        .unwrap();
    assert_eq!(other[0].get::<_, i64>(0), 1);
}

#[tokio::test]
async fn a_caller_cannot_retract_an_episode_of_another_tenant_or_a_scope_it_cannot_see() {
    let n = nodes().await;
    let (t1, t2) = (n.w.t1, n.w.t2);
    for role in [USER, WORKER] {
        // Tenant two's Episode, named under Tenant one's claims.
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(t1, &["support"])).await;
        assert_refused(
            tx.query_typed(
                RETRACT_EPISODE,
                &[(&t2, Type::UUID), (&n.w.t2_support, Type::UUID)],
            )
            .await,
            &format!("{role}: another Tenant's Episode by its Tenant"),
        );
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(t1, &["support"])).await;
        assert_invalid_write(
            tx.query_typed(
                RETRACT_EPISODE,
                &[(&t1, Type::UUID), (&n.w.t2_support, Type::UUID)],
            )
            .await,
            &format!("Episode {} is not visible to the caller", n.w.t2_support),
        );
        // Tenant one's Episode in a Scope the claims do not name.
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(t1, &["support"])).await;
        assert_invalid_write(
            tx.query_typed(
                RETRACT_EPISODE,
                &[(&t1, Type::UUID), (&n.w.t1_billing, Type::UUID)],
            )
            .await,
            &format!("Episode {} is not visible to the caller", n.w.t1_billing),
        );
    }
    let rows =
        n.w.db
            .admin()
            .await
            .query_typed("select count(*) from gnomon.episode_retraction", &[])
            .await
            .unwrap();
    assert_eq!(rows[0].get::<_, i64>(0), 0);
}

#[tokio::test]
async fn no_transaction_both_writes_a_row_naming_an_episode_and_retracts_it() {
    // ADR-0028, #695. `set constraints all immediate` runs the check of a
    // write at the row's insert, before a later Episode Retraction exists.
    let n = nodes().await;
    let t = n.w.t1;
    let (node, open) = (n.n1, n.open);
    let admin = n.w.db.admin().await;
    let record = async || -> Uuid {
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, USER, &claims(t, &["support"])).await;
        let id = tx
            .query_typed(
                "select gnomon.record_episode($1, 'support', 'to retract', now(), 0)",
                &[(&t, Type::UUID)],
            )
            .await
            .unwrap()[0]
            .get(0);
        tx.commit().await.unwrap();
        id
    };
    let episode = record().await;
    // One that nothing cites.
    let other = record().await;
    // One older than the Node's, so its value is outranked and its write
    // stores a Contribution and no other row.
    let older: Uuid = {
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, USER, &claims(t, &["support"])).await;
        let id = tx
            .query_typed(
                "select gnomon.record_episode($1, 'support', 'older', '2000-01-01', 0)",
                &[(&t, Type::UUID)],
            )
            .await
            .unwrap()[0]
            .get(0);
        tx.commit().await.unwrap();
        id
    };
    // A write for each table that takes a row naming the Episode, under the
    // table it is here for.
    let writes = [
        (
            "contribution and citation",
            episode,
            format!(
                "select gnomon.write_node('{t}', '{node}', '{episode}', null, null, null, null,
                   '{{\"name\": \"third\"}}', null)"
            ),
        ),
        (
            "contribution alone",
            older,
            format!(
                "select gnomon.write_node('{t}', '{node}', '{older}', null, null, null, null,
                   '{{\"name\": \"outranked\"}}', null)"
            ),
        ),
        (
            "statement",
            episode,
            format!("select gnomon.retract_version('{t}', '{node}', false, '{episode}', '{open}')"),
        ),
        (
            "bound_statement",
            episode,
            format!(
                "select gnomon.state_bound('{t}', '{node}', '{episode}', '{open}', 'to',
                   '2030-01-01T00:00:00Z', 'day')"
            ),
        ),
        (
            "summary_citation",
            episode,
            format!(
                "select gnomon.write_summary('{t}', 'support', '{node}', 'a Summary', now(),
                   array['{episode}']::uuid[], null, null, 0, 0)"
            ),
        ),
        (
            "community_citation",
            episode,
            format!(
                "select gnomon.write_community('{t}', 'support', '{{}}', null,
                   array['{node}']::uuid[], 'a Community', now(),
                   array['{episode}']::uuid[], null, null, 0)"
            ),
        ),
    ];
    let retract = |e: Uuid| format!("select gnomon.retract_episode('{t}', '{e}')");

    for (table, episode, write) in &writes {
        let retract = retract(*episode);
        for set in ["", "set constraints all immediate"] {
            for [first, second] in [[write, &retract], [&retract, write]] {
                let case = format!("{table}, {set:?}, first {first}");
                let mut client = n.w.db.login().await;
                let tx = as_caller(&mut client, USER, &claims(t, &["support"])).await;
                tx.batch_execute(set).await.unwrap();
                let result = async {
                    tx.batch_execute(first).await?;
                    tx.batch_execute(second).await?;
                    tx.commit().await
                }
                .await;
                let e = result.expect_err(&case);
                assert_eq!(
                    e.code().map(|c| c.code()),
                    Some(gnomon::INVALID_WRITE),
                    "{case}: {e:?}"
                );
                let message = e.as_db_error().unwrap().message();
                assert!(message.contains("is retracted"), "{case}: {message}");
            }
        }
    }

    // Each write is one the Store accepts beside a Retract Episode of another
    // Episode, so the refusals above are of the retraction and nothing else.
    let retract_other = retract(other);
    for (table, _, write) in &writes {
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, USER, &claims(t, &["support"])).await;
        tx.batch_execute("set constraints all immediate")
            .await
            .unwrap();
        tx.batch_execute(write).await.expect(table);
        tx.batch_execute(&retract_other).await.expect(table);
        tx.rollback().await.unwrap();
    }
    let rows = admin
        .query_typed("select count(*) from gnomon.episode_retraction", &[])
        .await
        .unwrap();
    assert_eq!(rows[0].get::<_, i64>(0), 0);
}

#[tokio::test]
async fn a_transaction_that_cites_an_episode_again_and_then_retracts_it_is_refused() {
    // Another Episode's write gives the Node a Version that cites the
    // Episode again. The Citation is the only row the transaction writes
    // that names it (ADR-0028, #695).
    let n = nodes().await;
    let t = n.w.t1;
    for set in ["", "set constraints all immediate"] {
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, USER, &claims(t, &["support"])).await;
        tx.batch_execute(set).await.unwrap();
        let other: Uuid = tx
            .query_typed(
                "select gnomon.record_episode($1, 'support', 'other', now(), 0)",
                &[(&t, Type::UUID)],
            )
            .await
            .unwrap()[0]
            .get(0);
        // From 2030 only, so the Version before then keeps the old value.
        tx.batch_execute(&format!(
            "select gnomon.write_node('{t}', '{}', '{other}', '2030-01-01T00:00:00Z', 'day',
               null, null, '{{\"name\": \"later\"}}', null)",
            n.n1
        ))
        .await
        .unwrap();
        let result = async {
            tx.query_typed(
                RETRACT_EPISODE,
                &[(&t, Type::UUID), (&n.w.t1_support, Type::UUID)],
            )
            .await?;
            tx.commit().await
        }
        .await;
        let e = result.expect_err(set);
        assert_eq!(
            e.code().map(|c| c.code()),
            Some(gnomon::INVALID_WRITE),
            "{set:?}: {e:?}"
        );
    }
}

#[tokio::test]
async fn restored_marks_that_match_the_retracting_transaction_do_not_refuse_it() {
    // ADR-0009. After a restore with pg_dump a later transaction's id can
    // equal the mark of a committed row, so a mark alone does not make a
    // Citation this transaction's own.
    let n = nodes().await;
    let t = n.w.t1;
    let (episode, node) = (n.w.t1_support, n.n1);
    let mut client = n.w.db.login().await;
    let tx = as_caller(&mut client, USER, &claims(t, &["support"])).await;
    tx.batch_execute(&format!(
        "select gnomon.write_summary('{t}', 'support', '{node}', 'a Summary', now(),
           array['{episode}']::uuid[], null, null, 0, 0);
         select gnomon.write_community('{t}', 'support', '{{}}', null,
           array['{node}']::uuid[], 'a Community', now(),
           array['{episode}']::uuid[], null, null, 0);"
    ))
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // A Node for the Summary and the Community the retracting transaction
    // writes, which cite another Episode. Its own parents must not lend their
    // start time to the older Citations.
    let mut client = n.w.db.login().await;
    let tx = as_caller(&mut client, USER, &claims(t, &["support"])).await;
    let other: Uuid = tx
        .query_typed(
            "select gnomon.record_episode($1, 'support', 'other', now(), 0)",
            &[(&t, Type::UUID)],
        )
        .await
        .unwrap()[0]
        .get(0);
    let second: Uuid = tx
        .query_typed(
            "select gnomon.create_node($1, 'support', 'node')",
            &[(&t, Type::UUID)],
        )
        .await
        .unwrap()[0]
        .get(0);
    tx.commit().await.unwrap();

    let mut client = n.w.db.login().await;
    let tx = as_caller(&mut client, USER, &claims(t, &["support"])).await;
    let me = own_xid(&tx).await;
    let marks: String = ["citation", "summary_citation", "community_citation"]
        .map(|table| {
            format!(
                "update gnomon.{table} set written_in = '{me}'::xid8
                 where episode_id = '{episode}';"
            )
        })
        .concat();
    restore_marks(&n.w.db, &marks).await;
    tx.batch_execute(&format!(
        "select gnomon.write_summary('{t}', 'support', '{second}', 'a Summary', now(),
           array['{other}']::uuid[], null, null, 0, 0);
         select gnomon.write_community('{t}', 'support', '{{}}', null,
           array['{second}']::uuid[], 'a Community', now(),
           array['{other}']::uuid[], null, null, 0);"
    ))
    .await
    .unwrap();
    tx.query_typed(RETRACT_EPISODE, &[(&t, Type::UUID), (&episode, Type::UUID)])
        .await
        .unwrap();
    tx.commit().await.unwrap();
}
