//! Search (ADR-0010, `0004_search.sql`). The fused call, the search texts of
//! Versions, Summaries and Communities, and its graph signals run as the
//! caller under RLS. No caller writes a search text, a token row or a vector.

use crate::helpers::{
    SEARCH_TEXT_TABLES, USER, WORKER, World, as_caller, assert_refused_write, claims, embed_gaps,
    searchable_world, sha256, sql_vector,
};
use crate::support;
use crate::support::TestDb;
use gnomon::{EpisodeId, NewEpisode, Scope, Store, TenantId};
use serde_json::json;
use tokio_postgres::error::SqlState;
use tokio_postgres::types::Type;
use uuid::Uuid;

/// `searchable_world()` with a Summary and a Community of each Scope's Node,
/// "zebra summary <scope>" and "zebra community <scope>", each citing the
/// Scope's Episode, and every text embedded by the Scope's worker.
struct DerivedWorld {
    w: World,
    /// Tenant 1's rows: its `support` Summary, its `billing` Summary, and
    /// Tenant 2's `support` Summary.
    support_summary: Uuid,
    billing_summary: Uuid,
    other_tenant_summary: Uuid,
    support_node: Uuid,
}

async fn derived_world() -> DerivedWorld {
    let w = searchable_world().await;
    let store = Store::connect(&w.db.login_url(), &support::connect_options())
        .await
        .unwrap();
    let admin = w.db.admin().await;
    let mut summaries = std::collections::HashMap::new();
    let mut nodes = std::collections::HashMap::new();
    for row in admin
        .query_typed(
            "select n.tenant_id, n.scope, n.id, e.id from gnomon.node n
             join gnomon.episode e on e.tenant_id = n.tenant_id and e.scope = n.scope",
            &[],
        )
        .await
        .unwrap()
    {
        let (tenant, scope, node, episode): (Uuid, String, Uuid, Uuid) =
            (row.get(0), row.get(1), row.get(2), row.get(3));
        let caller = store.as_worker(TenantId(tenant), Scope::new(scope.clone()), None);
        let at = "2024-01-01T00:00:00Z".parse().unwrap();
        let summary = caller
            .write_summary(
                TenantId(tenant),
                &gnomon::NewSummary {
                    scope: Scope::new(scope.clone()),
                    node: gnomon::NodeId(node),
                    content: format!("zebra summary {scope}"),
                    as_of_valid: at,
                    citations: vec![gnomon::DerivedCitation::of(EpisodeId(episode))],
                },
                0,
                0,
            )
            .await
            .unwrap();
        caller
            .write_community(
                TenantId(tenant),
                &gnomon::NewCommunity {
                    scope: Scope::new(scope.clone()),
                    replaces: vec![],
                    inherits: None,
                    members: vec![gnomon::NodeId(node)],
                    content: format!("zebra community {scope}"),
                    as_of_valid: at,
                    citations: vec![gnomon::DerivedCitation::of(EpisodeId(episode))],
                },
                0,
            )
            .await
            .unwrap();
        embed_gaps(&caller, Some(TenantId(tenant)), &scope, 23).await;
        summaries.insert((tenant, scope.clone()), summary.0);
        nodes.insert((tenant, scope), node);
    }
    let support_node = nodes[&(w.t1, "support".to_owned())];
    DerivedWorld {
        support_summary: summaries[&(w.t1, "support".to_owned())],
        billing_summary: summaries[&(w.t1, "billing".to_owned())],
        other_tenant_summary: summaries[&(w.t2, "support".to_owned())],
        support_node,
        w,
    }
}

async fn search_text_rows(db: &TestDb) -> Vec<String> {
    let tables: Vec<String> = SEARCH_TEXT_TABLES.iter().map(|t| t.to_string()).collect();
    support::erasure::rows_of(&db.admin().await, &tables).await
}

/// `gnomon.search` as SQL, at valid-at 2025-01-01, reading the current
/// belief, with the default seeds, depth and weights.
fn search_sql(query_vector: &str) -> String {
    format!(
        "select kind, id, scope, score, rank, vector_rank, full_text_rank, neighbourhood_rank,
                mentions, mentions_rank, connectedness, connectedness_rank
         from gnomon.search($1, 'zebra', {query_vector}, '2025-01-01', null, null, null,
                            null, null, null, null, null, 50)"
    )
}

#[tokio::test]
async fn a_direct_read_of_a_search_text_table_by_a_caller_of_another_tenant_or_scope_returns_no_row()
 {
    // Every source, its token rows and its vector are there to read, so a
    // row the policies let through is seen. Each read names the rows of one
    // Tenant and Scope past the caller's own, as a caller who knows them
    // would.
    let dw = derived_world().await;
    let w = &dw.w;
    let admin = w.db.admin().await;
    for (table, what) in [
        ("search_text", "version_id is not null"),
        ("search_text", "summary_id is not null"),
        ("search_text", "community_id is not null"),
        ("search_text", "q is not null"),
        ("search_token", "true"),
        ("embedding", "true"),
    ] {
        let sql = format!(
            "select count(*) from gnomon.{table} where tenant_id = $1 and scope = $2 and {what}"
        );
        for (tenant, scope) in [(w.t1, "support"), (w.t1, "billing"), (w.t2, "support")] {
            let params: &[(&(dyn tokio_postgres::types::ToSql + Sync), Type)] =
                &[(&tenant, Type::UUID), (&scope, Type::TEXT)];
            let there: i64 = admin.query_typed(&sql, params).await.unwrap()[0].get(0);
            assert!(there > 0, "{sql}: nothing to read of {tenant} {scope}");
            for role in [USER, WORKER] {
                for (claimed, scopes) in [
                    (w.t1, &["support"][..]),
                    (w.t1, &["billing"][..]),
                    (w.t2, &["support"][..]),
                    (w.t2, &["billing"][..]),
                    (w.t1, &[][..]),
                ] {
                    let mut client = w.db.login().await;
                    let tx = as_caller(&mut client, role, &claims(claimed, scopes)).await;
                    let seen: i64 = tx.query_typed(&sql, params).await.unwrap()[0].get(0);
                    let own = claimed == tenant && scopes.contains(&scope);
                    assert_eq!(
                        seen,
                        if own { there } else { 0 },
                        "{role} of {claimed} {scopes:?}: {sql} of {tenant} {scope}"
                    );
                }
            }
        }
    }
}

#[tokio::test]
async fn a_caller_searches_only_its_own_tenants_and_scopes_versions_summaries_and_communities() {
    let dw = derived_world().await;
    let w = &dw.w;
    let search = search_sql(&sql_vector());
    for role in [USER, WORKER] {
        let mut client = w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(w.t1, &["support"])).await;
        // Search finds Versions, Summaries and Communities of the caller's
        // own Scope only, and nothing when it names the other Tenant.
        for (tenant, expected) in [(w.t1, vec!["support".to_owned()]), (w.t2, vec![])] {
            let rows = tx
                .query_typed(&search, &[(&tenant, Type::UUID)])
                .await
                .unwrap();
            let mut scopes: Vec<String> = rows.iter().map(|r| r.get(2)).collect();
            scopes.dedup();
            assert_eq!(scopes, expected, "{role} searched in {tenant}");
            if tenant == w.t1 {
                let mut kinds: Vec<String> = rows.iter().map(|r| r.get(0)).collect();
                kinds.sort();
                kinds.dedup();
                assert_eq!(kinds, ["community", "summary", "version"], "{role}");
            }
        }
    }
}

#[tokio::test]
async fn search_and_the_summary_and_community_reads_refuse_a_valid_at_of_infinity_or_minus_infinity()
 {
    // Only raw SQL can send these instants: no `Timestamp` holds them (#135,
    // ADR-0010). Each function refuses both with 22023 and says which it
    // got. At the largest finite `timestamptz` each still finds what it finds
    // at any other instant after `as_of_valid`: Search the Summary and the
    // Community of the caller's Scope, and each read its own one.
    let dw = derived_world().await;
    let w = &dw.w;
    let (vector, node) = (sql_vector(), dw.support_node);
    let calls = |t: &str| {
        [
            (
                format!(
                    "select kind from gnomon.search($1, 'zebra', {vector}, {t}, null, null, null,
                                                    null, null, null, null, null, 50)"
                ),
                "a Search",
                &["community", "summary"][..],
            ),
            (
                format!("select kind from gnomon.search_full_text($1, 'zebra', {t}, null, 50)"),
                "a Search",
                &["community", "summary"][..],
            ),
            (
                format!("select kind from gnomon.search_vector($1, {vector}, {t}, null, 50)"),
                "a Search",
                &["community", "summary"][..],
            ),
            (
                format!("select 'summary' from gnomon.read_summaries($1, '{node}', {t}, null)"),
                "a read of Summaries",
                &["summary"][..],
            ),
            (
                format!("select 'community' from gnomon.read_communities($1, '{node}', {t}, null)"),
                "a read of Communities",
                &["community"][..],
            ),
        ]
    };
    for role in [USER, WORKER] {
        let mut client = w.db.login().await;
        for instant in ["infinity", "-infinity"] {
            for (sql, what, _) in calls(&format!("'{instant}'::timestamptz")) {
                let tx = as_caller(&mut client, role, &claims(w.t1, &["support"])).await;
                let e = tx
                    .query_typed(&sql, &[(&w.t1, Type::UUID)])
                    .await
                    .expect_err(&format!("{role}: {sql} was allowed"));
                let db = e
                    .as_db_error()
                    .unwrap_or_else(|| panic!("{role}: {sql}: {e:?}"));
                assert_eq!(
                    db.code(),
                    &SqlState::INVALID_PARAMETER_VALUE,
                    "{role}: {sql}"
                );
                assert_eq!(
                    db.message(),
                    format!("{what} needs a finite valid-at instant, not {instant}"),
                    "{role}: {sql}"
                );
            }
        }
        // The largest finite `timestamptz` is after every `as_of_valid`, and
        // before the end of every open Valid time.
        for (sql, _, expected) in calls("'294276-12-31 23:59:59.999999+00'::timestamptz") {
            let tx = as_caller(&mut client, role, &claims(w.t1, &["support"])).await;
            let mut kinds: Vec<String> = tx
                .query_typed(&sql, &[(&w.t1, Type::UUID)])
                .await
                .unwrap_or_else(|e| panic!("{role}: {sql}: {e:?}"))
                .iter()
                .map(|r| r.get(0))
                .collect();
            kinds.retain(|k| k != "version");
            kinds.sort();
            assert_eq!(kinds, expected, "{role}: {sql}");
        }
    }
}

#[tokio::test]
async fn a_caller_cannot_write_the_search_rows_of_a_summary_or_forge_an_embedding_of_one() {
    let dw = derived_world().await;
    let w = &dw.w;
    let before = search_text_rows(&w.db).await;
    let (t1, t2) = (w.t1, w.t2);
    let (own, billing, other_tenant) = (
        dw.support_summary,
        dw.billing_summary,
        dw.other_tenant_summary,
    );
    let own_hash = sha256(&w.db, "zebra summary support").await;
    let billing_hash = sha256(&w.db, "zebra summary billing").await;
    let v = sql_vector();
    let text = |tenant: Uuid, scope: &str, summary: Uuid| {
        format!(
            "insert into gnomon.search_text (tenant_id, scope, summary_id, words, text_hash,
                                             valid_from, valid_to, recorded_from, recorded_to)
             values ('{tenant}', '{scope}', '{summary}', 1, repeat('ab', 32), '-infinity',
                     'infinity', '-infinity', 'infinity')"
        )
    };
    let token = |tenant: Uuid, scope: &str, summary: Uuid| {
        format!(
            "insert into gnomon.search_token (tenant_id, scope, token, text_id, tf, dl)
             values ('{tenant}', '{scope}', 'forged', '{summary}', 1, 1)"
        )
    };
    let vector = |tenant: Uuid, scope: &str, hash: &str| {
        format!(
            "insert into gnomon.embedding (tenant_id, scope, text_hash, embedding)
             values ('{tenant}', '{scope}', '{hash}', gnomon.embedding_vector({v}))"
        )
    };
    // Rows in the caller's own Scope, another Scope and another Tenant, and
    // a row of the caller's own Scope about another's Summary: callers hold
    // no INSERT.
    let mut attempts = vec![];
    for (tenant, scope, summary) in [
        (t1, "support", own),
        (t1, "billing", billing),
        (t2, "support", other_tenant),
        (t1, "support", billing),
    ] {
        attempts.push(text(tenant, scope, summary));
        attempts.push(token(tenant, scope, summary));
        attempts.push(vector(tenant, scope, &billing_hash));
    }
    attempts.extend([
        // What only the Store derives, and what only Erasure deletes.
        "update gnomon.search_token set tf = tf + 1".to_owned(),
        "update gnomon.search_text set recorded_to = '2001-01-01'".to_owned(),
        "update gnomon.search_text set q = ~q".to_owned(),
        format!("update gnomon.search_text set text_hash = '{billing_hash}'"),
        format!("update gnomon.search_text set summary_id = '{billing}'"),
        "update gnomon.embedding set embedding = embedding".to_owned(),
        // The Store's function, for another Scope's or Tenant's text.
        format!("select gnomon.store_embedding('{t1}', 'billing', '{billing_hash}', {v})"),
        format!("select gnomon.store_embedding('{t1}', 'support', '{billing_hash}', {v})"),
        format!("select gnomon.store_embedding('{t2}', 'support', '{own_hash}', {v})"),
        // The functions that write and delete the rows, called directly, and
        // the search index trigger attached to a table of the caller's own.
        format!("select gnomon.index_search_text('{t1}', 'summary', array['{own}'::uuid], true)"),
        format!("select gnomon.delete_search_texts('{t1}', array['{own}'::uuid])"),
        "create temp table mine (id uuid, tenant_id uuid);
         create trigger mine after insert on mine referencing new table as changed
           for each statement execute function gnomon.index_changed_search_texts()"
            .to_owned(),
    ]);
    for table in SEARCH_TEXT_TABLES {
        attempts.push(format!("delete from gnomon.{table}"));
        attempts.push(format!("truncate gnomon.{table} cascade"));
    }
    for role in [USER, WORKER] {
        for sql in &attempts {
            let through_a_trigger = format!(
                "create temp table pulled (i int);
                 create function pg_temp.pull() returns trigger language plpgsql as $f$
                 begin
                   execute $q${sql}$q$;
                   return null;
                 end $f$;
                 create trigger pull after insert on pulled
                   for each statement execute function pg_temp.pull();
                 insert into pulled values (1);"
            );
            for attempt in [sql.clone(), through_a_trigger] {
                let mut client = w.db.login().await;
                let tx = as_caller(&mut client, role, &claims(t1, &["support"])).await;
                assert_refused_write(
                    tx.batch_execute(&attempt).await,
                    &format!("{role}: {attempt}"),
                );
            }
        }
    }
    assert_eq!(search_text_rows(&w.db).await, before);

    // The helper that gives a source's text, which callers run for the gap
    // listing, reads as the caller.
    for role in [USER, WORKER] {
        let mut client = w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(t1, &["support"])).await;
        let ids = [own, billing, other_tenant];
        for (tenant, expected) in [(t1, vec!["zebra summary support".to_owned()]), (t2, vec![])] {
            let texts: Vec<String> = tx
                .query_typed(
                    "select embed_text from gnomon.search_texts($1, 'summary', $2)",
                    &[(&tenant, Type::UUID), (&&ids[..], Type::UUID_ARRAY)],
                )
                .await
                .unwrap()
                .iter()
                .map(|r| r.get(0))
                .collect();
            assert_eq!(texts, expected, "{role} read the texts of {tenant}");
        }
    }
}

#[tokio::test]
async fn an_episode_edge_or_summary_of_a_scope_the_caller_cannot_see_changes_no_ranking_of_search()
{
    let dw = derived_world().await;
    let w = &dw.w;
    let search = search_sql(&sql_vector());
    let ranked = |scopes: &'static [&'static str]| {
        let search = &search;
        async move {
            let mut client = w.db.login().await;
            let tx = as_caller(&mut client, USER, &claims(w.t1, scopes)).await;
            let rows = tx
                .query_typed(search, &[(&w.t1, Type::UUID)])
                .await
                .unwrap();
            rows.iter()
                .map(|r| {
                    format!(
                        "{} {} {} {:?} {} {:?} {:?} {:?} {} {:?} {} {:?}",
                        r.get::<_, String>(0),
                        r.get::<_, Uuid>(1),
                        r.get::<_, String>(2),
                        r.get::<_, f64>(3).to_bits(),
                        r.get::<_, i64>(4),
                        r.get::<_, Option<i64>>(5),
                        r.get::<_, Option<i64>>(6),
                        r.get::<_, Option<i64>>(7),
                        r.get::<_, i64>(8),
                        r.get::<_, Option<i64>>(9),
                        r.get::<_, i64>(10),
                        r.get::<_, Option<i64>>(11),
                    )
                })
                .collect::<Vec<String>>()
        }
    };
    let before = ranked(&["support"]).await;
    let both_before = ranked(&["support", "billing"]).await;
    assert!(!before.is_empty());

    // In `billing`, which the caller cannot see: three Episodes, each the
    // source of an Edge from the caller's `support` Node to a `billing` Node,
    // and of another Summary of the `support` Node, written by a user who
    // sees both Scopes.
    let store = Store::connect(&w.db.login_url(), &support::connect_options())
        .await
        .unwrap();
    let t1 = TenantId(w.t1);
    let both = store.as_user(support::erasure::values(json!({
        "role": "authenticated",
        "app_metadata": { "tenant_id": w.t1.to_string(), "scopes": ["support", "billing"] }
    })));
    let mut episodes = vec![];
    for i in 0..3 {
        let e = both
            .record_episode(&NewEpisode {
                tenant: Some(t1),
                scope: Scope::new("billing"),
                content: format!("hidden {i}"),
                reference_time: "2024-01-01T00:00:00Z".parse().unwrap(),
                authority: None,
            })
            .await
            .unwrap();
        episodes.push(e);
        let (far, _) = both
            .create_node(
                &gnomon::NewNode {
                    tenant: Some(t1),
                    scope: Scope::new("billing"),
                    kind: gnomon::ROOT_NODE_KIND.into(),
                },
                &gnomon::Patch::new(
                    e,
                    gnomon::ValidTime::UNKNOWN,
                    support::erasure::values(json!({ "name": format!("far {i}") })),
                ),
            )
            .await
            .unwrap();
        both.create_edge(
            &gnomon::NewEdge {
                tenant: Some(t1),
                scope: Scope::new("billing"),
                kind: gnomon::ROOT_EDGE_KIND.into(),
                source: gnomon::NodeId(dw.support_node),
                target: far,
            },
            &gnomon::Patch::new(e, gnomon::ValidTime::UNKNOWN, serde_json::Map::new()),
        )
        .await
        .unwrap();
    }
    both.write_summary(
        t1,
        &gnomon::NewSummary {
            scope: Scope::new("billing"),
            node: gnomon::NodeId(dw.support_node),
            content: "zebra zebra, as billing tells it".into(),
            as_of_valid: "2024-01-01T00:00:00Z".parse().unwrap(),
            citations: episodes
                .iter()
                .map(|e| gnomon::DerivedCitation::of(*e))
                .collect(),
        },
        0,
        0,
    )
    .await
    .unwrap();

    // The caller of `support` alone sees the same ranking, every score,
    // rank and count included, while a caller of both Scopes sees another.
    assert_eq!(ranked(&["support"]).await, before);
    assert_ne!(ranked(&["support", "billing"]).await, both_before);
}
