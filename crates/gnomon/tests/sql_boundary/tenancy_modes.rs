//! Tenancy modes (ADR-0005). The mode is one row that no caller role may
//! write, and multi-tenant mode never falls back to the default Tenant, not
//! even for a caller that bypasses the Rust core.

use crate::helpers::{
    USER, WORKER, as_caller, assert_refused, claims, embed_gaps, tenant_tables, visible_ids, world,
};
use crate::support;
use crate::support::TestDb;
use gnomon::{NewEpisode, Scope, Store, TenantId};
use serde_json::json;
use tokio_postgres::types::Type;
use uuid::Uuid;

#[tokio::test]
async fn a_caller_cannot_switch_the_tenancy_mode_or_write_the_tenancy_row() {
    let w = world().await;
    for multi in [false, true] {
        if multi {
            w.db.switch_to_multi_tenant().await;
        }
        for role in [USER, WORKER] {
            for sql in [
                "select gnomon.switch_to_multi_tenant()",
                "update gnomon.tenancy set mode = 'single'",
                "update gnomon.tenancy set mode = 'multi'",
                "update gnomon.tenancy set default_tenant_id = gen_random_uuid()",
                "insert into gnomon.tenancy (singleton, mode, default_tenant_id) values (false, 'single', gen_random_uuid())",
                "delete from gnomon.tenancy",
                "truncate gnomon.tenancy",
            ] {
                let mut client = w.db.login().await;
                let tx = as_caller(&mut client, role, &claims(w.t1, &["support"])).await;
                assert_refused(tx.batch_execute(sql).await, &format!("{role}: {sql}"));
            }
        }
    }
    let mode: String =
        w.db.operator()
            .await
            .query_typed("select mode from gnomon.tenancy", &[])
            .await
            .unwrap()[0]
            .get(0);
    assert_eq!(mode, "multi", "only the operator's switch took effect");
}

#[tokio::test]
async fn in_multi_tenant_mode_claims_that_bind_no_tenant_reach_no_row_of_the_former_default_tenant()
{
    let db = TestDb::migrated().await;
    db.grant_kind_registration("authenticated").await;
    let first = db.default_tenant().await.0;
    // A single-tenant deployment writes through the Store, naming no Tenant.
    let store = Store::connect(&db.login_url(), &support::connect_options())
        .await
        .unwrap();
    let single = store.as_worker(None, Scope::new("support"), None);
    let episode = single
        .record_episode(&NewEpisode {
            tenant: None,
            scope: Scope::new("support"),
            content: "the default Tenant's".into(),
            reference_time: "2024-01-01T00:00:00Z".parse().unwrap(),
            authority: None,
        })
        .await
        .unwrap();
    single
        .create_node(
            &gnomon::NewNode {
                tenant: None,
                scope: Scope::new("support"),
                kind: gnomon::ROOT_NODE_KIND.into(),
            },
            &gnomon::Patch::new(
                episode,
                gnomon::ValidTime::UNKNOWN,
                serde_json::from_value(json!({ "name": "Ada" })).unwrap(),
            ),
        )
        .await
        .unwrap();
    let no_tenant =
        json!({ "role": "authenticated", "app_metadata": { "scopes": ["support"] } }).to_string();

    // Before the switch, such claims act in the default Tenant.
    let mut client = db.login().await;
    let tables = tenant_tables(&client).await;
    {
        let tx = as_caller(&mut client, USER, &no_tenant).await;
        let tenant: Option<Uuid> = tx
            .query_typed("select gnomon.tenant_id()", &[])
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(tenant, Some(first));
        // A deployment's own `gnomon.tenant_id()` falls back to
        // `gnomon.default_tenant()`, as 0001 says, so it gives the default
        // Tenant here and null once the deployment is multi-tenant.
        let default: Option<Uuid> = tx
            .query_typed("select gnomon.default_tenant()", &[])
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(default, Some(first));
        let n: i64 = tx
            .query_typed("select count(*) from gnomon.node", &[])
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(n, 1);
    }

    db.switch_to_multi_tenant().await;

    let tx = as_caller(&mut client, USER, &no_tenant).await;
    let tenant: Option<Uuid> = tx
        .query_typed("select gnomon.tenant_id()", &[])
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(
        tenant, None,
        "multi-tenant mode fell back to the default Tenant"
    );
    let default: Option<Uuid> = tx
        .query_typed("select gnomon.default_tenant()", &[])
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(
        default, None,
        "gnomon.default_tenant() gave the first Tenant in multi-tenant mode"
    );
    for t in &tables {
        let n: i64 = tx
            .query_typed(&format!("select count(*) from gnomon.{t}"), &[])
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(n, 0, "claims with no Tenant see {n} rows of gnomon.{t}");
    }
    let read = visible_ids(
        &tx,
        "select id from gnomon.read_episode($1, $2)",
        &[(&first, Type::UUID), (&episode.0, Type::UUID)],
    )
    .await;
    assert!(read.is_empty(), "read_episode returned {read:?}");
    tx.rollback().await.unwrap();

    let tx = as_caller(&mut client, USER, &no_tenant).await;
    assert_refused(
        tx.query_typed(
            "select gnomon.record_episode($1, 'support', 'into the first Tenant', now(), null)",
            &[(&first, Type::UUID)],
        )
        .await,
        "recording into the first Tenant with claims that bind no Tenant",
    );
}

#[tokio::test]
async fn in_single_tenant_mode_claims_that_bind_no_tenant_reach_only_the_default_tenant() {
    let w = world().await;
    let no_tenant =
        json!({ "role": "authenticated", "app_metadata": { "scopes": ["support", "billing"] } })
            .to_string();
    let mut client = w.db.login().await;
    let tx = as_caller(&mut client, USER, &no_tenant).await;
    let ids = visible_ids(&tx, "select id from gnomon.episode", &[]).await;
    assert!(ids.is_empty(), "the default Tenant saw {ids:?}");
    let read = visible_ids(
        &tx,
        "select id from gnomon.read_episode($1, $2)",
        &[(&w.t1, Type::UUID), (&w.t1_support, Type::UUID)],
    )
    .await;
    assert!(read.is_empty(), "read_episode returned {read:?}");
    assert_refused(
        tx.query_typed(
            "select gnomon.record_episode($1, 'support', 'into t1', now(), null)",
            &[(&w.t1, Type::UUID)],
        )
        .await,
        "recording into another Tenant with claims that bind no Tenant",
    );
}

#[tokio::test]
async fn after_the_switch_a_caller_of_the_former_default_tenant_sees_every_row_of_every_table() {
    let db = TestDb::migrated().await;
    db.grant_kind_registration("authenticated").await;
    db.grant_erasure("authenticated").await;
    let first = db.default_tenant().await.0;
    // A single-tenant deployment writes a row into every table through the
    // Store, naming no Tenant.
    let store = Store::connect(&db.login_url(), &support::connect_options())
        .await
        .unwrap();
    let single = store.as_user(
        serde_json::from_value(
            json!({ "role": "authenticated", "app_metadata": { "scopes": ["support"] } }),
        )
        .unwrap(),
    );
    // An Erasure writes the Scope's erasure count. Before anything else is
    // written, it erases nothing.
    single
        .erase_scope(None, &Scope::new("support"))
        .await
        .unwrap();
    single
        .register_kind(&gnomon::NewKind {
            tenant: None,
            name: "person".into(),
            of: gnomon::KindOf::Node,
            parent: None,
            properties: json!({ "properties": { "age": { "type": "integer" } } }),
            search: vec![],
        })
        .await
        .unwrap();
    single
        .set_merge_rule(None, "person", gnomon::MergeRule::Ranked)
        .await
        .unwrap();
    let episode = single
        .record_episode(&NewEpisode {
            tenant: None,
            scope: Scope::new("support"),
            content: "Ada, 36.".into(),
            reference_time: "2024-01-01T00:00:00Z".parse().unwrap(),
            authority: None,
        })
        .await
        .unwrap();
    let (node, written) = single
        .create_node(
            &gnomon::NewNode {
                tenant: None,
                scope: Scope::new("support"),
                kind: "person".into(),
            },
            &gnomon::Patch::new(
                episode,
                gnomon::ValidTime::UNKNOWN,
                serde_json::from_value(json!({ "name": "Ada", "age": 36 })).unwrap(),
            ),
        )
        .await
        .unwrap();
    // A Refinement writes a bound statement.
    single
        .state_bound(
            None,
            node,
            &gnomon::BoundStatement {
                episode,
                version: written.opened[0],
                side: gnomon::BoundSide::Start,
                bound: gnomon::Bound::Period {
                    at: "2024-03-01T00:00:00Z".parse().unwrap(),
                    precision: gnomon::Precision::Month,
                },
            },
        )
        .await
        .unwrap();
    // An End of validity writes a statement.
    single
        .end_node_validity(
            None,
            node,
            &gnomon::EndOfValidity {
                episode,
                at: gnomon::Bound::At("2024-06-01T00:00:00Z".parse().unwrap()),
            },
        )
        .await
        .unwrap();
    // Retract Version writes a statement and records the Episodes behind the
    // Version it retracts (#346).
    let (other, other_written) = single
        .create_node(
            &gnomon::NewNode {
                tenant: None,
                scope: Scope::new("support"),
                kind: "person".into(),
            },
            &gnomon::Patch::new(
                episode,
                gnomon::ValidTime::UNKNOWN,
                serde_json::from_value(json!({ "name": "Bob" })).unwrap(),
            ),
        )
        .await
        .unwrap();
    single
        .retract_node_version(
            None,
            other,
            &gnomon::Retraction {
                episode,
                version: other_written.opened[0],
            },
        )
        .await
        .unwrap();
    // Retract Episode writes a mark. An Episode nothing cites needs no
    // Retraction.
    let spare = single
        .record_episode(&NewEpisode {
            tenant: None,
            scope: Scope::new("support"),
            content: "retracted".into(),
            reference_time: "2024-02-01T00:00:00Z".parse().unwrap(),
            authority: None,
        })
        .await
        .unwrap();
    single.retract_episode(None, spare).await.unwrap();
    // A request to run `maintain` (#43).
    single
        .schedule_maintain(None, std::time::Duration::from_secs(3600))
        .await
        .unwrap();
    // A stage record with usage counts (ADR-0011).
    single
        .write_stages(None, &[gnomon::StageWrite::pending(episode, "graph")])
        .await
        .unwrap();
    let claim = single
        .claim_stage(None, Some(episode), std::time::Duration::from_secs(3600))
        .await
        .unwrap()
        .unwrap();
    single
        .write_stages(
            None,
            &[gnomon::StageWrite::finish(
                &claim,
                gnomon::StageOutcome::Succeeded,
                vec![gnomon::StageUsage {
                    model: "claude-sonnet-5-5".into(),
                    calls: 1,
                    input_tokens: 10,
                    output_tokens: 1,
                    cost_usd: None,
                }],
            )],
        )
        .await
        .unwrap();
    // An Edge from the Node to itself, and its Version's Sentence.
    let (_, edge) = single
        .create_edge(
            &gnomon::NewEdge {
                tenant: None,
                scope: Scope::new("support"),
                kind: gnomon::ROOT_EDGE_KIND.into(),
                source: node,
                target: node,
            },
            &gnomon::Patch::new(episode, gnomon::ValidTime::UNKNOWN, serde_json::Map::new()),
        )
        .await
        .unwrap();

    let operator = db.operator().await;
    support::store_sentence(
        &db,
        TenantId(first),
        "support",
        edge.opened[0].0,
        "Ada knows herself.",
    )
    .await;
    // A Summary of the Node and a Community holding it, each citing the
    // Episode (ADR-0014, `0003_reads_and_writes.sql`).
    let count = single
        .erasure_count(None, &Scope::new("support"))
        .await
        .unwrap();
    single
        .write_summary(
            None,
            &gnomon::NewSummary {
                scope: Scope::new("support"),
                node,
                content: "Ada is 36.".into(),
                as_of_valid: "2024-04-01T00:00:00Z".parse().unwrap(),
                citations: vec![gnomon::DerivedCitation::of(episode)],
            },
            count,
            count,
        )
        .await
        .unwrap();
    single
        .write_community(
            None,
            &gnomon::NewCommunity {
                scope: Scope::new("support"),
                replaces: vec![],
                inherits: None,
                members: vec![node],
                content: "Ada, on her own.".into(),
                as_of_valid: "2024-04-01T00:00:00Z".parse().unwrap(),
                citations: vec![gnomon::DerivedCitation::of(episode)],
            },
            count,
        )
        .await
        .unwrap();
    // Their embeddings and the others', for Search (`0004_search.sql`). The
    // search texts and token rows are written with each source.
    embed_gaps(&single, None, "support", 8).await;
    // A failure record of a gap (#39).
    single
        .record_gap_failure(
            None,
            &Scope::new("support"),
            &gnomon::GapKey::Summary(node),
            "model.refused",
        )
        .await
        .unwrap();
    let tables = tenant_tables(&operator).await;
    for expected in [
        "citation",
        "contribution",
        "episode",
        "kind",
        "kind_rule",
        "kind_merge",
        "node",
        "version",
        "bound_statement",
        "edge",
        "episode_retraction",
        "retracted_version_episode",
        "sentence",
        "erasure_count",
        "stage_record",
        "stage_usage",
        "statement",
        "embedding",
        "summary",
        "summary_citation",
        "community",
        "community_member",
        "community_citation",
        "search_text",
        "search_token",
    ] {
        assert!(
            tables.iter().any(|t| t == expected),
            "{expected} is not in {tables:?}"
        );
    }
    let mut before = Vec::new();
    for t in &tables {
        let n: i64 = operator
            .query_typed(&format!("select count(*) from gnomon.{t}"), &[])
            .await
            .unwrap()[0]
            .get(0);
        // A transaction's changes to the BM25 counts go at its commit.
        if t == "search_count_delta" {
            assert_eq!(n, 0, "committed changes to the counts are left");
            before.push(n);
            continue;
        }
        assert!(
            n > 0,
            "the single-tenant deployment wrote no row into gnomon.{t}"
        );
        before.push(n);
    }

    db.switch_to_multi_tenant().await;

    let mut client = db.login().await;
    let tx = as_caller(&mut client, USER, &claims(first, &["support"])).await;
    for (t, n) in tables.iter().zip(before) {
        let seen: i64 = tx
            .query_typed(
                &format!("select count(*) from gnomon.{t} where tenant_id = $1"),
                &[(&first, Type::UUID)],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(
            seen, n,
            "gnomon.{t}: the first Tenant sees {seen} of {n} rows"
        );
    }
}
