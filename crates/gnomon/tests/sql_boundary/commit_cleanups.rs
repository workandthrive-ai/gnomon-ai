//! The commit-time cleanups that refuse a changed Tenant claim (ADR-0056).

use crate::helpers::{USER, WORKER, World, as_caller, claims, searchable_world};
use crate::support;
use gnomon::{EpisodeId, NewEpisode, Scope, Store, TenantId};
use serde_json::json;
use tokio_postgres::Client;
use tokio_postgres::error::SqlState;
use tokio_postgres::types::Type;
use uuid::Uuid;

/// One trigger of the three commit-time cleanups that refuse a changed Tenant
/// claim (ADR-0056), with the role that may fire it by a delete or a write, and
/// the SQL that fires it from a row the test made.
/// Each trigger is fired alone: the test turns off the other triggers of the
/// three in its own transaction, so a missing check cannot hide behind
/// another cleanup's refusal.
struct CleanupDriver {
    function: &'static str,
    /// What the refusal's message calls the cleanup.
    cleanup: &'static str,
    table: &'static str,
    trigger: &'static str,
    role: &'static str,
    /// Run as `role` under the Tenant's claims before the claims change.
    fire: String,
}

/// The functions of deferred triggers that follow another rule than the check
/// of a changed Tenant claim (ADR-0056), by function. The vector cleanup keeps
/// its own, stricter rule: it must see the Scope of a full vector to check it,
/// so it refuses a change of either claim
/// (`a_transaction_that_changes_its_claims_commits_no_vector_its_commit_cannot_check`).
/// The others are invoker checks, the two of a write of a retracted Episode
/// among them. None calls this check. A commit check read under the caller's claims can be
/// passed by changing them, and ADR-0024 says so.
const COMMIT_TRIGGERS_WITH_OTHER_RULES: &[&str] = &[
    "gnomon.delete_unused_vector()",
    "gnomon.write_of_retracted_episode_check()",
    "gnomon.retraction_of_written_episode_check()",
    "gnomon.community_member_exclusive()",
];

/// The tables whose rows the three cleanups and the rows that fire them touch.
const CLEANUP_TABLES: &[&str] = &[
    "episode",
    "node",
    "edge",
    "version",
    "search_text",
    "search_token",
    "search_token_frequency",
    "search_scope_length",
    "search_count_delta",
    "node_name",
    "gap_failure",
    "maintain_request",
    "sentence",
];

/// What the refusal of a changed Tenant claim says, before it names the
/// cleanup.
const TENANT_CLAIM_REFUSAL: &str = "a transaction whose Tenant claim at commit is not the Tenant \
                                    of the rows it changed cannot commit, because ";

struct CleanupWorld {
    w: World,
    drivers: Vec<CleanupDriver>,
}

/// A searchable world and, in Tenant one's `support`, the rows that fire each
/// cleanup: an Episode, a Node and an Edge that nothing cites, a Summary, a
/// Community, a Sentence, a search text that has a text hash, and the name row
/// of the Node `searchable_world` made.
/// The search text's hash and the name's each have a recorded gap failure.
async fn cleanup_world() -> CleanupWorld {
    let w = searchable_world().await;
    let store = Store::connect(&w.db.login_url(), &support::connect_options())
        .await
        .unwrap();
    let EpisodeId(episode) = store
        .as_worker(TenantId(w.t1), Scope::new("support"), None)
        .record_episode(&NewEpisode {
            tenant: Some(TenantId(w.t1)),
            ..NewEpisode::new(
                Scope::new("support"),
                // It has no word, so its delete changes no count of
                // Passages (ADR-0061).
                "...".to_owned(),
                "2024-01-01T00:00:00Z".parse().unwrap(),
            )
        })
        .await
        .unwrap();
    let mut client = w.db.login().await;
    let tx = as_caller(&mut client, WORKER, &claims(w.t1, &["support"])).await;
    let t1 = w.t1;
    let mut made = Vec::new();
    for _ in 0..3 {
        made.push(
            tx.query_typed(
                "select gnomon.create_node($1, 'support', 'node')",
                &[(&t1, Type::UUID)],
            )
            .await
            .unwrap()[0]
                .get::<_, Uuid>(0),
        );
    }
    let edge: Uuid = tx
        .query_typed(
            "select gnomon.create_edge($1, 'support', 'edge', $2, $3)",
            &[
                (&t1, Type::UUID),
                (&made[1], Type::UUID),
                (&made[2], Type::UUID),
            ],
        )
        .await
        .unwrap()[0]
        .get(0);
    tx.commit().await.unwrap();
    // A Summary and a Community of a Node no driver deletes.
    let caller = store.as_worker(TenantId(t1), Scope::new("support"), None);
    let summary = caller
        .write_summary(
            TenantId(t1),
            &gnomon::NewSummary {
                scope: Scope::new("support"),
                node: gnomon::NodeId(made[1]),
                content: "a Summary to delete".into(),
                as_of_valid: "2024-06-01T00:00:00Z".parse().unwrap(),
                citations: vec![gnomon::DerivedCitation::of(EpisodeId(w.t1_support))],
            },
            0,
            0,
        )
        .await
        .unwrap()
        .0;
    let community = caller
        .write_community(
            TenantId(t1),
            &gnomon::NewCommunity {
                scope: Scope::new("support"),
                replaces: vec![],
                inherits: None,
                members: vec![gnomon::NodeId(made[1])],
                content: "a Community to delete".into(),
                as_of_valid: "2024-06-01T00:00:00Z".parse().unwrap(),
                citations: vec![gnomon::DerivedCitation::of(EpisodeId(w.t1_support))],
            },
            0,
        )
        .await
        .unwrap()
        .0;
    // A Sentence of an Edge no driver deletes.
    let (owned, _) = caller
        .create_edge(
            &gnomon::NewEdge {
                tenant: Some(TenantId(t1)),
                scope: Scope::new("support"),
                kind: "edge".into(),
                source: gnomon::NodeId(made[1]),
                target: gnomon::NodeId(made[2]),
            },
            &gnomon::Patch::new(
                EpisodeId(w.t1_support),
                gnomon::ValidTime::UNKNOWN,
                Default::default(),
            ),
        )
        .await
        .unwrap();
    let version = caller
        .read_edge(
            TenantId(t1),
            owned,
            gnomon::AsOf::current("2024-06-01T00:00:00Z".parse().unwrap()),
        )
        .await
        .unwrap()
        .expect("the Edge holds")
        .id;
    let read = caller
        .erasure_count(TenantId(t1), &Scope::new("support"))
        .await
        .unwrap();
    caller
        .store_sentence(TenantId(t1), version, "a Sentence to delete", read)
        .await
        .unwrap();
    // A search text that has a hash, as a Sentence's has, so that the trigger
    // that forgets a failure fires on its delete.
    w.db.admin()
        .await
        .batch_execute(&format!(
            "update gnomon.search_text set text_hash = repeat('ab', 32)
             where tenant_id = '{t1}' and scope = 'support';
             insert into gnomon.gap_failure (tenant_id, scope, text_hash, error_code)
             select distinct tenant_id, scope, text_hash, 'refused'
             from (select tenant_id, scope, text_hash from gnomon.search_text
                   union all
                   select tenant_id, scope, text_hash from gnomon.node_name) x
             where tenant_id = '{t1}' and scope = 'support'"
        ))
        .await
        .unwrap();
    let drivers = vec![
        CleanupDriver {
            function: "gnomon.apply_search_count_delta()",
            cleanup: "the count apply",
            table: "search_count_delta",
            trigger: "search_count_delta_apply",
            role: USER,
            fire: format!(
                "do $$ declare n uuid := gnomon.create_node('{t1}', 'support', '{kind}'); begin
                   perform gnomon.write_node('{t1}', n, '{ep}', null, 'unknown', null, 'unknown',
                                             '{{\"name\": \"zebra cleanup\"}}', null);
                 end $$",
                kind = gnomon::ROOT_NODE_KIND,
                ep = w.t1_support,
            ),
        },
        CleanupDriver {
            function: "gnomon.forget_gap_failure()",
            cleanup: "the forgetting of a gap failure",
            table: "search_text",
            trigger: "search_text_forget_failure",
            role: "gnomon_definer",
            fire: format!(
                "delete from gnomon.search_text where tenant_id = '{t1}' and scope = 'support'"
            ),
        },
        CleanupDriver {
            function: "gnomon.forget_gap_failure()",
            cleanup: "the forgetting of a gap failure",
            table: "node_name",
            trigger: "node_name_forget_failure",
            role: "gnomon_definer",
            fire: format!(
                "delete from gnomon.node_name where tenant_id = '{t1}' and scope = 'support'"
            ),
        },
        CleanupDriver {
            function: "gnomon.request_maintain_after_erasure()",
            cleanup: "the request for a run of maintain",
            table: "episode",
            trigger: "episode_request_maintain",
            role: "gnomon_eraser",
            fire: format!(
                "delete from gnomon.episode where tenant_id = '{t1}' and id = '{episode}'"
            ),
        },
        CleanupDriver {
            function: "gnomon.request_maintain_after_erasure()",
            cleanup: "the request for a run of maintain",
            table: "node",
            trigger: "node_request_maintain",
            role: "gnomon_eraser",
            fire: format!(
                "delete from gnomon.node where tenant_id = '{t1}' and id = '{}'",
                made[0]
            ),
        },
        CleanupDriver {
            function: "gnomon.request_maintain_after_erasure()",
            cleanup: "the request for a run of maintain",
            table: "edge",
            trigger: "edge_request_maintain",
            role: "gnomon_eraser",
            fire: format!("delete from gnomon.edge where tenant_id = '{t1}' and id = '{edge}'"),
        },
        // The three fire for the eraser alone.
        CleanupDriver {
            function: "gnomon.request_maintain_after_erasure()",
            cleanup: "the request for a run of maintain",
            table: "sentence",
            trigger: "sentence_request_maintain",
            role: "gnomon_eraser",
            fire: format!(
                "delete from gnomon.sentence where tenant_id = '{t1}' and version_id = '{}'",
                version.0
            ),
        },
        // The eraser's function deletes the rows that reference a Summary or
        // a Community first.
        CleanupDriver {
            function: "gnomon.request_maintain_after_erasure()",
            cleanup: "the request for a run of maintain",
            table: "summary",
            trigger: "summary_request_maintain",
            role: "gnomon_eraser",
            fire: format!(
                "select gnomon.erase_summaries_and_communities('{t1}', array['{summary}']::uuid[], \
                 '{{}}')"
            ),
        },
        CleanupDriver {
            function: "gnomon.request_maintain_after_erasure()",
            cleanup: "the request for a run of maintain",
            table: "community",
            trigger: "community_request_maintain",
            role: "gnomon_eraser",
            fire: format!(
                "select gnomon.erase_summaries_and_communities('{t1}', '{{}}', \
                 array['{community}']::uuid[])"
            ),
        },
    ];
    CleanupWorld { w, drivers }
}

/// One transaction as the superuser that turns off every cleanup trigger but
/// the driver's, becomes the driver's role under `before`, fires the trigger,
/// sets `after` and commits. The batch's own `begin` and `commit` keep the
/// refusal at the commit.
async fn fire_cleanup(
    admin: &Client,
    driver: &CleanupDriver,
    all: &[CleanupDriver],
    before: &str,
    after: &str,
) -> Result<(), tokio_postgres::Error> {
    // A commit keeps what it turned off, so the driver's own is turned on.
    let others: String = all
        .iter()
        .map(|d| {
            let state = if d.trigger == driver.trigger {
                "enable"
            } else {
                "disable"
            };
            format!(
                "alter table gnomon.{} {state} trigger {};",
                d.table, d.trigger
            )
        })
        .collect();
    admin
        .batch_execute(&format!(
            "begin;
             {others}
             set local role {role};
             select set_config('request.jwt.claims', '{before}', true);
             {fire};
             select set_config('request.jwt.claims', '{after}', true);
             commit;",
            role = driver.role,
            fire = driver.fire,
        ))
        .await
}

/// Every constraint trigger in the catalog that can run at commit, as its
/// table, its name, the function it calls and that function's definition. A
/// caller can defer one that is initially immediate, with `set constraints`.
async fn deferred_triggers(admin: &Client) -> Vec<(String, String, String, String)> {
    admin
        .query_typed(
            "select c.relname::text, t.tgname::text,
                    p.pronamespace::regnamespace::text || '.' || p.proname || '()',
                    pg_get_functiondef(p.oid)
             from pg_trigger t join pg_proc p on p.oid = t.tgfoid
             join pg_class c on c.oid = t.tgrelid
             where not t.tgisinternal and t.tgdeferrable
             order by 1, 2",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3)))
        .collect()
}

#[tokio::test]
async fn each_deferred_cleanup_trigger_calls_the_tenant_check_or_is_named_as_following_another_rule()
 {
    // ADR-0056. A commit-time cleanup that lacks the check fails here: the
    // test lists the deferred triggers from the catalog, and each function
    // they call either calls the check, or is named with the reason it
    // follows another rule, or fails the test.
    let c = cleanup_world().await;
    let admin = c.w.db.admin().await;
    let listed = deferred_triggers(&admin).await;
    let mut cleanups = Vec::new();
    for (table, trigger, function, definition) in &listed {
        if COMMIT_TRIGGERS_WITH_OTHER_RULES.contains(&function.as_str()) {
            continue;
        }
        // As a statement, so that a comment that names the check is not one.
        assert!(
            definition.lines().any(|l| l
                .trim_start()
                .starts_with("perform gnomon.refuse_changed_tenant(")),
            "{function}, the function of {trigger}, is a commit-time cleanup that does not call \
             the check of a changed Tenant claim. Add the check, or name the function in \
             COMMIT_TRIGGERS_WITH_OTHER_RULES with the reason it follows another rule."
        );
        cleanups.push((table.clone(), trigger.clone()));
    }
    // Every cleanup trigger has a driver in this suite, and every driver is a
    // listed trigger, so a new or a renamed one fails here.
    let mut drivers: Vec<(String, String)> = c
        .drivers
        .iter()
        .map(|d| (d.table.to_owned(), d.trigger.to_owned()))
        .collect();
    drivers.sort();
    cleanups.sort();
    assert_eq!(
        cleanups, drivers,
        "the cleanup triggers, and the triggers this suite fires"
    );
    // The vector cleanup and the invoker checks are the only others.
    let mut others: Vec<&str> = listed
        .iter()
        .map(|(_, _, f, _)| f.as_str())
        .filter(|f| COMMIT_TRIGGERS_WITH_OTHER_RULES.contains(f))
        .collect();
    others.sort();
    others.dedup();
    let mut expected = COMMIT_TRIGGERS_WITH_OTHER_RULES.to_vec();
    expected.sort();
    assert_eq!(
        others, expected,
        "a function of COMMIT_TRIGGERS_WITH_OTHER_RULES has no deferred trigger"
    );
}

#[tokio::test]
async fn each_deferred_cleanup_trigger_refuses_a_changed_tenant_claim_and_leaves_no_work_half_done()
{
    // ADR-0056. The three cleanups read their rows under the claims at commit.
    // A caller that changes the Tenant claim after its write would make row
    // security hide every row they need, and the commit would succeed with the
    // work undone. Each refuses, and the transaction rolls back. The test
    // fires each trigger the catalog lists, but those of the functions that
    // follow another rule.
    let c = cleanup_world().await;
    let w = &c.w;
    let admin = w.db.admin().await;
    let tables: Vec<String> = CLEANUP_TABLES.iter().map(|t| t.to_string()).collect();
    let before = support::erasure::rows_of(&admin, &tables).await;
    let mut fired = 0;
    for (table, trigger, function, _) in deferred_triggers(&admin).await {
        if COMMIT_TRIGGERS_WITH_OTHER_RULES.contains(&function.as_str()) {
            continue;
        }
        let driver = c
            .drivers
            .iter()
            .find(|d| d.table == table && d.trigger == trigger)
            .unwrap_or_else(|| {
                panic!("{trigger} on {table} calls {function}, and no driver of this test fires it")
            });
        assert_eq!(driver.function, function, "the function of {trigger}");
        for later in [
            // Another Tenant, with this Scope and with none.
            claims(w.t2, &["support"]),
            claims(w.t2, &[]),
            // A claim that binds no Tenant hides every row of a multi-tenant
            // deployment, as another Tenant's claim does.
            json!({ "role": "authenticated", "app_metadata": { "scopes": ["support"] } })
                .to_string(),
        ] {
            let r = fire_cleanup(
                &admin,
                driver,
                &c.drivers,
                &claims(w.t1, &["support"]),
                &later,
            )
            .await;
            // The refusal is the cleanup's own, and names it.
            let e = r.expect_err(&format!("{trigger} on {table} committed with {later}"));
            assert_eq!(
                e.code(),
                Some(&SqlState::INSUFFICIENT_PRIVILEGE),
                "{trigger} on {table} with {later}: {e:?}"
            );
            let message = e.as_db_error().map(|d| d.message()).unwrap_or_default();
            assert!(
                message.starts_with(&format!("{TENANT_CLAIM_REFUSAL}{},", driver.cleanup)),
                "{trigger} on {table} with {later}: {message}"
            );
            assert_eq!(
                support::erasure::rows_of(&admin, &tables).await,
                before,
                "{trigger} on {table} left changed rows after its refusal"
            );
        }
        fired += 1;
    }
    assert_eq!(fired, c.drivers.len(), "triggers fired");
}

#[tokio::test]
async fn a_delete_by_hand_with_no_tenant_claim_is_refused_at_commit() {
    // ADR-0056. In a multi-tenant deployment a superuser that sets no claims
    // deletes past row security, but the cleanups run as `gnomon_eraser` and
    // would see no row, as with another Tenant's claim.
    let c = cleanup_world().await;
    let admin = c.w.db.admin().await;
    let tables: Vec<String> = CLEANUP_TABLES.iter().map(|t| t.to_string()).collect();
    let before = support::erasure::rows_of(&admin, &tables).await;
    for table in ["node_name", "episode", "node", "edge"] {
        let driver = c.drivers.iter().find(|d| d.table == table).unwrap();
        let by_hand = CleanupDriver {
            role: "none",
            fire: driver.fire.clone(),
            ..*driver
        };
        let e = fire_cleanup(&admin, &by_hand, &c.drivers, "", "")
            .await
            .expect_err(&format!("a delete from {table} with no claims committed"));
        assert_eq!(
            e.code(),
            Some(&SqlState::INSUFFICIENT_PRIVILEGE),
            "{table}: {e:?}"
        );
        let message = e.as_db_error().map(|d| d.message()).unwrap_or_default();
        assert!(
            message.starts_with(&format!("{TENANT_CLAIM_REFUSAL}{},", driver.cleanup)),
            "{table}: {message}"
        );
        assert_eq!(
            support::erasure::rows_of(&admin, &tables).await,
            before,
            "the refused delete from {table} left changed rows"
        );
    }
    // An Episode whose Passages hold words is refused sooner, by row-level
    // security on the changes to the counts, as a search text with words is
    // (ADR-0061).
    let store = Store::connect(&c.w.db.login_url(), &support::connect_options())
        .await
        .unwrap();
    let EpisodeId(episode) = store
        .as_worker(TenantId(c.w.t1), Scope::new("support"), None)
        .record_episode(&NewEpisode {
            tenant: Some(TenantId(c.w.t1)),
            ..NewEpisode::new(
                Scope::new("support"),
                "words that nothing cites".to_owned(),
                "2024-01-01T00:00:00Z".parse().unwrap(),
            )
        })
        .await
        .unwrap();
    let before = support::erasure::rows_of(&admin, &tables).await;
    let e = admin
        .query_typed(
            "delete from gnomon.episode where id = $1",
            &[(&episode, Type::UUID)],
        )
        .await
        .expect_err("a delete of an Episode with words and no claim committed");
    assert_eq!(e.code(), Some(&SqlState::INSUFFICIENT_PRIVILEGE), "{e:?}");
    assert_eq!(support::erasure::rows_of(&admin, &tables).await, before);
}

#[tokio::test]
async fn a_commit_time_cleanup_still_commits_and_does_its_work_after_a_change_of_the_scope_claim_alone()
 {
    // #75 and ADR-0056: the policies these three run under do not test
    // Scope, so a transaction that changes its Scopes before commit commits
    // on purpose, and the cleanup finishes its work.
    let c = cleanup_world().await;
    let w = &c.w;
    let admin = w.db.admin().await;
    let tables: Vec<String> = CLEANUP_TABLES.iter().map(|t| t.to_string()).collect();
    let scope_only = [claims(w.t1, &["billing"]), claims(w.t1, &[])];
    // The failures recorded for the hash of a text of this kind, and the runs
    // of `maintain` asked for, in the Scope.
    let failures = async |table: &str| -> i64 {
        // The name rows go with their hashes, so the search texts' one hash
        // tells the two apart.
        let of = if table == "search_text" { "=" } else { "<>" };
        admin
            .query_typed(
                &format!(
                    "select count(*) from gnomon.gap_failure
                     where tenant_id = $1 and scope = 'support'
                       and text_hash {of} repeat('ab', 32)"
                ),
                &[(&w.t1, Type::UUID)],
            )
            .await
            .unwrap()[0]
            .get(0)
    };
    let requests = async || -> i64 {
        admin
            .query_typed(
                "select coalesce(max(request_seq), 0) from gnomon.maintain_request
                 where tenant_id = $1 and scope = 'support'",
                &[(&w.t1, Type::UUID)],
            )
            .await
            .unwrap()[0]
            .get(0)
    };
    for (i, driver) in c.drivers.iter().enumerate() {
        let before = support::erasure::rows_of(&admin, &tables).await;
        let asked = requests().await;
        let forgets = driver.function == "gnomon.forget_gap_failure()";
        if forgets {
            assert_eq!(failures(driver.table).await, 1, "{}", driver.trigger);
        }
        let later = &scope_only[i % scope_only.len()];
        fire_cleanup(
            &admin,
            driver,
            &c.drivers,
            &claims(w.t1, &["support"]),
            later,
        )
        .await
        .unwrap_or_else(|e| panic!("{} with {later}: {e:?}", driver.trigger));
        assert_ne!(
            support::erasure::rows_of(&admin, &tables).await,
            before,
            "{} changed nothing with {later}",
            driver.trigger
        );
        if driver.trigger == "search_count_delta_apply" {
            let counted: (i64, i64) = {
                let r = admin
                    .query_typed(
                        "select (select count(*) from gnomon.search_count_delta),
                                (select coalesce(sum(versions), 0)::bigint
                                 from gnomon.search_scope_length
                                 where tenant_id = $1 and scope = 'support' and not passage)",
                        &[(&w.t1, Type::UUID)],
                    )
                    .await
                    .unwrap();
                (r[0].get(0), r[0].get(1))
            };
            // The change went into the Scope's counts: the Node of
            // `searchable_world`, the Summary, Community and Sentence of
            // `cleanup_world` and the Node this driver wrote.
            assert_eq!(counted, (0, 5), "the count apply after {later}");
        }
        if driver.function == "gnomon.request_maintain_after_erasure()" {
            // The Scope still holds Nodes, so each commit asked for a run.
            assert_eq!(
                requests().await,
                asked + 1,
                "{} after {later}",
                driver.trigger
            );
        }
        if forgets {
            assert_eq!(
                failures(driver.table).await,
                0,
                "{} after {later}",
                driver.trigger
            );
        }
    }
}
