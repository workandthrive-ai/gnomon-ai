//! The reads, called directly with another Tenant (#200).

use crate::helpers::{USER, WORKER, as_caller, claims};
use crate::support;
use crate::support::TestDb;
use gnomon::{NewEpisode, Scope, Store, TenantId};
use serde_json::json;
use tokio_postgres::error::SqlState;
use tokio_postgres::types::Type;
use uuid::Uuid;

/// A call of each read a caller role may execute that takes a Tenant, by the
/// read's name, naming the Tenant `$1`. The other parameters hold both
/// Tenants' rows, so a call that takes ids names the other Tenant's rows as
/// well as the caller's: the query embedding `$2`, and every Node `$3`, Node
/// Version `$4`, Episode `$5`, Edge `$6`, Edge Version `$7` and Community
/// `$8`. A read that takes one id is called once for each.
fn tenant_read_calls() -> Vec<(&'static str, &'static str)> {
    vec![
        // The Tenant itself, and the check every write runs first. Each read
        // is called in `from`: a stable function in the target list of a
        // subquery whose columns nothing reads is never run.
        ("call_tenant", "select * from gnomon.call_tenant($1)"),
        (
            "check_write_scope",
            "select * from gnomon.check_write_scope($1, 'support')",
        ),
        // The Ontology. A Kind nobody set ranks, so only the caller's
        // `latest_wins` is a row of its own.
        (
            "kind_lineage",
            "select pg_catalog.unnest(gnomon.kind_lineage($1, 'product'))",
        ),
        (
            "kind_merge_rule",
            "select r from gnomon.kind_merge_rule($1, 'product') r where r = 'latest_wins'",
        ),
        (
            "kind_search",
            "select pg_catalog.unnest(gnomon.kind_search($1, 'product'))",
        ),
        ("read_kind", "select * from gnomon.read_kind($1, 'product')"),
        // Episodes, Nodes, Edges and what cites them.
        (
            "read_episode",
            "select r.* from pg_catalog.unnest($5) e(id), gnomon.read_episode($1, e.id) r",
        ),
        (
            "read_background",
            "select r.* from pg_catalog.unnest($5) e(id), gnomon.read_background($1, e.id, 5) r",
        ),
        (
            "read_node",
            "select r.* from pg_catalog.unnest($3) n(id),
                             gnomon.read_node($1, n.id, '2024-06-01', null) r",
        ),
        (
            "read_nodes",
            "select * from gnomon.read_nodes($1, $3, '2024-06-01', null)",
        ),
        (
            "sees_node",
            "select n.id from pg_catalog.unnest($3) n(id) where gnomon.sees_node($1, n.id)",
        ),
        (
            "read_edge",
            "select r.* from pg_catalog.unnest($6) x(id),
                             gnomon.read_edge($1, x.id, '2024-06-01', null) r",
        ),
        (
            "read_edge_version",
            "select r.* from pg_catalog.unnest($7) v(id), gnomon.read_edge_version($1, v.id) r",
        ),
        (
            "read_scope_edges",
            "select * from gnomon.read_scope_edges($1, 'support', '2024-06-01', null)",
        ),
        (
            "traverse",
            "select r.* from pg_catalog.unnest($3) n(id),
                             gnomon.traverse($1, n.id, '2024-06-01', null, 'both', null) r",
        ),
        (
            "list_citations",
            "select r.* from pg_catalog.unnest($4) v(id), gnomon.list_citations($1, v.id) r",
        ),
        (
            "list_node_episodes",
            "select r.* from pg_catalog.unnest($3) n(id), gnomon.list_node_episodes($1, n.id) r",
        ),
        (
            "list_statements",
            "select r.* from pg_catalog.unnest($3) n(id), gnomon.list_statements($1, n.id) r",
        ),
        // The count a writer of generated text reads (ADR-0054).
        (
            "read_erasure_count",
            "select * from gnomon.read_erasure_count($1, 'support')",
        ),
        // Summaries and Communities.
        (
            "read_summaries",
            "select r.* from pg_catalog.unnest($3) n(id),
                             gnomon.read_summaries($1, n.id, '2024-06-01', null) r",
        ),
        (
            "read_scope_summaries",
            "select * from gnomon.read_scope_summaries($1, 'support', '2024-06-01', null)",
        ),
        (
            "read_communities",
            "select r.* from pg_catalog.unnest($3) n(id),
                             gnomon.read_communities($1, n.id, '2024-06-01', null) r",
        ),
        (
            "read_community",
            "select r.* from pg_catalog.unnest($8) c(id),
                             gnomon.read_community($1, c.id, '2024-06-01', null) r",
        ),
        (
            "read_scope_communities",
            "select * from gnomon.read_scope_communities($1, 'support')",
        ),
        // The Pipeline's stage records.
        (
            "read_stage_records",
            "select r.* from pg_catalog.unnest($5) e(id), gnomon.read_stage_records($1, e.id) r",
        ),
        (
            "read_stage_usage",
            "select r.* from pg_catalog.unnest($5) e(id), gnomon.read_stage_usage($1, e.id) r",
        ),
        // Search and Resolution.
        // Each source is a branch of its own, with its own Tenant check.
        (
            "search_texts",
            "select * from gnomon.search_texts($1, 'version', $4)
             union all select * from gnomon.search_texts($1, 'community', $8)",
        ),
        (
            "search_full_text",
            "select * from gnomon.search_full_text($1, 'engine', '2024-06-01', null, 10)",
        ),
        (
            "search_episodes",
            "select * from gnomon.search_episodes($1, 'engines', $2, null, null, null, 1, 1, 10)",
        ),
        (
            "search_episodes_full_text",
            "select * from gnomon.search_episodes_full_text($1, 'engines', null, null, null, 1, 10)",
        ),
        (
            "search_episodes_vector",
            "select * from gnomon.search_episodes_vector($1, $2, null, null, null, 10)",
        ),
        (
            "search_vector",
            "select * from gnomon.search_vector($1, $2, '2024-06-01', null, 10)",
        ),
        (
            "search",
            "select * from gnomon.search($1, 'engine', $2, '2024-06-01', null, null, null,
                                         null, null, null, null, null, 10)",
        ),
        (
            "resolve_full_text",
            "select * from gnomon.resolve_full_text($1, 'engine', null, 10)",
        ),
        (
            "resolve_vector",
            "select * from gnomon.resolve_vector($1, $2, null, 10)",
        ),
        (
            "resolve",
            "select * from gnomon.resolve($1, 'engine', $2, null, 10)",
        ),
        (
            "search_mentions",
            "select * from gnomon.search_mentions(
               $1, $3, array_fill('node'::text, array[cardinality($3)]), $3,
               array_fill('support'::text, array[cardinality($3)]), '2024-06-01', null)",
        ),
        (
            "search_connectedness",
            "select * from gnomon.search_connectedness(
               $1, $3, $3, array_fill(null::uuid, array[cardinality($3)]), '2024-06-01', null)",
        ),
        (
            "neighbourhood_edges",
            "select * from gnomon.neighbourhood_edges($1, $3, '2024-06-01', null)",
        ),
        (
            "search_neighbourhood",
            "select * from gnomon.search_neighbourhood($1, $3, 1, '2024-06-01', null, 10)",
        ),
        // The gaps the Pipeline repairs.
        (
            "list_gaps",
            "select * from gnomon.list_gaps($1, 'support', null, null, null, 100)",
        ),
        (
            "list_episode_gaps",
            "select g.* from pg_catalog.unnest($5) e(id),
                             gnomon.list_episode_gaps($1, 'support', e.id, 100) g",
        ),
        // An Episode's Passages that have no vector.
        (
            "passages_without_embedding",
            "select p.* from pg_catalog.unnest($5) e(id),
                             gnomon.passages_without_embedding($1, e.id) p",
        ),
        (
            "read_gap_failures",
            "select * from gnomon.read_gap_failures($1, 'support')",
        ),
    ]
}

/// One Tenant's rows in `support`, of every kind a read returns: two
/// `product` Nodes, whose Kind marks `tagline` and ranks its merge, each
/// named with the word "engine", a Correction of the first, an Edge each
/// way between them, a Summary of the first and a Community of both, all
/// cited by one Episode, which has stage records and follows another in its
/// Conversation. Every text of the Nodes has `embedding`. The Edges'
/// Versions have no Sentence, so they are gaps, and one has a failure
/// recorded.
struct Readable {
    nodes: Vec<Uuid>,
    versions: Vec<Uuid>,
    episode: Uuid,
    edges: Vec<Uuid>,
    edge_versions: Vec<Uuid>,
    community: Uuid,
}

async fn readable(store: &Store, tenant: Uuid, embedding: &[f32]) -> Readable {
    let t = TenantId(tenant);
    let scope = Scope::new("support");
    let caller = store.as_worker(t, scope.clone(), None);
    caller
        .register_kind(&gnomon::NewKind {
            tenant: Some(t),
            name: "product".into(),
            of: gnomon::KindOf::Node,
            parent: None,
            properties: json!({ "type": "object",
                                "properties": { "tagline": { "type": "string" } } }),
            search: vec!["tagline".into()],
        })
        .await
        .unwrap();
    caller
        .set_merge_rule(t, "product", gnomon::MergeRule::LatestWins)
        .await
        .unwrap();
    let conversation = Some(gnomon::Conversation::new("engines"));
    let embedded = caller
        .record_episode(&NewEpisode {
            tenant: Some(t),
            conversation: conversation.clone(),
            ..NewEpisode::new(
                scope.clone(),
                "which engines",
                "2023-12-31T00:00:00Z".parse().unwrap(),
            )
        })
        .await
        .unwrap();
    // A vector for the vector branch of Episode Search to find. The other
    // Episode's Passage stays a gap, for the reads of those.
    caller
        .store_passage_embedding(t, embedded, 0, embedding)
        .await
        .unwrap();
    let episode = caller
        .record_episode(&NewEpisode {
            tenant: Some(t),
            conversation,
            ..NewEpisode::new(
                scope.clone(),
                "two engines",
                "2024-01-01T00:00:00Z".parse().unwrap(),
            )
        })
        .await
        .unwrap();
    let patch = |v: serde_json::Value| {
        gnomon::Patch::new(
            episode,
            gnomon::ValidTime::UNKNOWN,
            match v {
                serde_json::Value::Object(m) => m,
                _ => unreachable!(),
            },
        )
    };
    let mut nodes = Vec::new();
    let mut versions = Vec::new();
    for (name, tagline) in [
        ("Difference Engine", "tabulates polynomials"),
        ("Analytical Engine", "computes Bernoulli numbers"),
    ] {
        let (node, written) = caller
            .create_node(
                &gnomon::NewNode {
                    tenant: Some(t),
                    scope: scope.clone(),
                    kind: "product".into(),
                },
                &patch(json!({ "name": name, "tagline": tagline })),
            )
            .await
            .unwrap();
        nodes.push(node);
        versions.push(written.opened[0].0);
    }
    // A statement for the statement listing: a Correction of the first Node
    // that gives the values it has.
    caller
        .correct_node(
            t,
            nodes[0],
            &patch(json!({ "name": "Difference Engine", "tagline": "tabulates polynomials" })),
        )
        .await
        .unwrap();
    let mut edges = Vec::new();
    let mut edge_versions = Vec::new();
    let mut edge = async |source: gnomon::NodeId, target: gnomon::NodeId| {
        let (id, written) = caller
            .create_edge(
                &gnomon::NewEdge {
                    tenant: Some(t),
                    scope: scope.clone(),
                    kind: gnomon::ROOT_EDGE_KIND.into(),
                    source,
                    target,
                },
                &patch(json!({})),
            )
            .await
            .unwrap();
        edges.push(id.0);
        edge_versions.push(written.opened[0].0);
    };
    edge(nodes[0], nodes[1]).await;
    caller
        .write_summary(
            t,
            &gnomon::NewSummary {
                scope: scope.clone(),
                node: nodes[0],
                content: "the first engine".into(),
                as_of_valid: "2024-03-01T00:00:00Z".parse().unwrap(),
                citations: vec![gnomon::DerivedCitation::of(episode)],
            },
            0,
            0,
        )
        .await
        .unwrap();
    let gnomon::CommunityId(community) = caller
        .write_community(
            t,
            &gnomon::NewCommunity {
                scope: scope.clone(),
                replaces: vec![],
                inherits: None,
                members: nodes.clone(),
                content: "the engines".into(),
                as_of_valid: "2024-03-01T00:00:00Z".parse().unwrap(),
                citations: vec![gnomon::DerivedCitation::of(episode)],
            },
            0,
        )
        .await
        .unwrap();
    caller
        .write_stages(t, &[gnomon::StageWrite::pending(episode, "graph")])
        .await
        .unwrap();
    let claim = caller
        .claim_stage(t, Some(episode), std::time::Duration::from_secs(3600))
        .await
        .unwrap()
        .expect("the graph stage is due");
    caller
        .write_stages(
            t,
            &[gnomon::StageWrite::finish(
                &claim,
                gnomon::StageOutcome::Succeeded,
                vec![gnomon::StageUsage {
                    model: "a-model".into(),
                    calls: 1,
                    input_tokens: 10,
                    output_tokens: 1,
                    cost_usd: None,
                }],
            )],
        )
        .await
        .unwrap();
    let gaps = caller.list_gaps(t, &scope, None, 100).await.unwrap().gaps;
    let mut sentence = None;
    for gap in gaps {
        match &gap {
            gnomon::Gap::Embedding { text_hash, .. } => caller
                .store_embedding(t, &scope, text_hash, embedding)
                .await
                .unwrap(),
            gnomon::Gap::Sentence { .. } => sentence = Some(gap.key()),
            // The second Node has no Summary, which no read here needs.
            gnomon::Gap::Summary { .. } => {}
            other => panic!("an unexpected gap: {other:?}"),
        }
    }
    let sentence = sentence.expect("the Edge's Version is a Sentence gap");
    caller
        .record_gap_failure(t, &scope, &sentence, "model.timeout")
        .await
        .unwrap();
    // The gap listing of an Episode leaves out a gap with a failure, so a
    // second Edge leaves it one to list.
    edge(nodes[1], nodes[0]).await;
    Readable {
        nodes: nodes.iter().map(|n| n.0).collect(),
        versions,
        episode: episode.0,
        edges,
        edge_versions,
        community,
    }
}

#[tokio::test]
async fn every_read_returns_nothing_to_a_direct_call_naming_another_tenant() {
    // Each read names its Tenant explicitly and RLS repeats it, so either
    // keeps a direct call that names another Tenant empty (#200). The Store
    // refuses such a call before it reaches SQL (9GT02); a caller with SQL
    // access is held only by the functions themselves.
    let db = TestDb::migrated().await;
    db.grant_kind_registration(WORKER).await;
    let store = Store::connect(&db.login_url(), &support::connect_options())
        .await
        .unwrap();
    let embedding = support::vectors::Rng::new(200).unit();
    let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
    let rows = [
        readable(&store, a, &embedding).await,
        readable(&store, b, &embedding).await,
    ];
    let both = |of: fn(&Readable) -> Vec<Uuid>| -> Vec<Uuid> { rows.iter().flat_map(of).collect() };
    let nodes = both(|r| r.nodes.clone());
    let versions = both(|r| r.versions.clone());
    let episodes = both(|r| vec![r.episode]);
    let edges = both(|r| r.edges.clone());
    let edge_versions = both(|r| r.edge_versions.clone());
    let communities = both(|r| vec![r.community]);

    // The reads from the catalog: every gnomon function a caller role may
    // execute that runs as the invoker, takes a Tenant first and only reads.
    // A new one fails the test until it has a call.
    let mut client = db.login().await;
    let catalog: Vec<String> = db
        .admin()
        .await
        .query_typed(
            "select p.proname::text
             from pg_proc p
             where p.pronamespace = 'gnomon'::regnamespace and not p.prosecdef
               and p.provolatile <> 'v'
               and p.proargnames[1] = 'p_tenant_id' and p.proargtypes[0] = 'uuid'::regtype
               and (has_function_privilege('authenticated', p.oid, 'EXECUTE')
                    or has_function_privilege('gnomon_worker', p.oid, 'EXECUTE'))
             order by 1",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    let calls = tenant_read_calls();
    let mut named: Vec<String> = calls.iter().map(|(f, _)| f.to_string()).collect();
    named.sort();
    assert_eq!(
        catalog, named,
        "each caller read that takes a Tenant has a call here"
    );

    // A call naming the caller's own Tenant returns rows. One naming another
    // returns none, or is refused: as a write check or a gap listing refuses
    // it (42501), or as `gnomon.call_tenant` does (9GT02).
    let refusals = [
        SqlState::INSUFFICIENT_PRIVILEGE,
        SqlState::from_code("9GT02"),
    ];
    let mut wrong = Vec::new();
    for role in [USER, WORKER] {
        for (function, sql) in &calls {
            for (tenant, own) in [(a, true), (b, false)] {
                let tx = as_caller(&mut client, role, &claims(a, &["support"])).await;
                let counted = tx
                    .query_typed(
                        &format!("select count(*) from ({sql}) r"),
                        &[
                            (&tenant, Type::UUID),
                            (&embedding, Type::FLOAT4_ARRAY),
                            (&nodes, Type::UUID_ARRAY),
                            (&versions, Type::UUID_ARRAY),
                            (&episodes, Type::UUID_ARRAY),
                            (&edges, Type::UUID_ARRAY),
                            (&edge_versions, Type::UUID_ARRAY),
                            (&communities, Type::UUID_ARRAY),
                        ],
                    )
                    .await
                    .map(|r| r[0].get::<_, i64>(0));
                tx.rollback().await.unwrap();
                let whose = if own { "its own" } else { "another" };
                match counted {
                    Ok(rows) if (rows > 0) != own => wrong.push(format!(
                        "{role} {function} naming {whose} Tenant: {rows} rows"
                    )),
                    Ok(_) => {}
                    Err(e) if !own && e.code().is_some_and(|c| refusals.contains(c)) => {}
                    Err(e) => wrong.push(format!("{role} {function} naming {whose} Tenant: {e:?}")),
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "a direct call naming its own Tenant returns rows and one naming another returns none:\n{}",
        wrong.join("\n")
    );
}

#[tokio::test]
async fn only_the_eraser_writes_an_erasure_count_and_a_caller_reads_only_those_of_its_scopes() {
    let db = TestDb::migrated().await;
    let admin = db.admin().await;
    for (role, expected) in [
        (USER, vec!["SELECT"]),
        (WORKER, vec!["SELECT"]),
        ("gnomon_writer", vec!["SELECT"]),
        ("gnomon_definer", vec![]),
        (
            "gnomon_eraser",
            vec![
                "SELECT",
                "erasures UPDATE",
                "scope INSERT",
                "tenant_id INSERT",
            ],
        ),
    ] {
        let held: Vec<String> = admin
            .query_typed(
                "select p from unnest(array['SELECT', 'INSERT', 'UPDATE', 'DELETE',
                                            'TRUNCATE', 'REFERENCES', 'TRIGGER']) p
                 where has_table_privilege($1, 'gnomon.erasure_count', p)
                 union all
                 select c || ' ' || p
                 from unnest(array['tenant_id', 'scope', 'erasures']) c,
                      unnest(array['INSERT', 'UPDATE', 'REFERENCES']) p
                 where has_column_privilege($1, 'gnomon.erasure_count', c, p)
                 order by 1",
                &[(&role, Type::TEXT)],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect();
        let mut held = held;
        held.sort();
        assert_eq!(held, expected, "{role} on gnomon.erasure_count");
    }

    let tenant = db.default_tenant().await.0;
    admin
        .execute_typed(
            "insert into gnomon.erasure_count (tenant_id, scope)
             values ($1, 'support'), ($1, 'billing'), (gen_random_uuid(), 'support')",
            &[(&tenant, Type::UUID)],
        )
        .await
        .unwrap();
    for role in [USER, WORKER] {
        let mut client = db.login().await;
        let tx = as_caller(&mut client, role, &claims(tenant, &["support"])).await;
        let seen: Vec<String> = tx
            .query_typed("select scope from gnomon.erasure_count", &[])
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect();
        assert_eq!(seen, ["support"], "{role}");
        let refused = tx
            .query_typed(
                "select gnomon.read_erasure_count($1, 'billing')",
                &[(&tenant, Type::UUID)],
            )
            .await
            .unwrap_err();
        assert_eq!(
            refused.code().map(SqlState::code),
            Some(gnomon::INVALID_WRITE),
            "{role}: {refused}"
        );
    }
}
