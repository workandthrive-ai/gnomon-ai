//! Seam 1, an Episode's Speaker and Conversation (#677, ADR-0034) and its
//! evidence and person marks (#679, ADR-0034, ADR-0043), through the Rust
//! core's Store API against real Postgres. All are optional and, as the whole
//! Episode is, immutable. The Store derives nothing from an Episode that is
//! not evidence.

#![allow(clippy::unwrap_used)]

mod support;

use gnomon::{
    AsOf, Bound, BoundSide, BoundStatement, Caller, Conversation, DerivedCitation, EdgeId,
    EndOfValidity, EpisodeId, Error, NewEdge, NewEpisode, NewNode, NewSummary, NodeId, Patch,
    Retraction, Scope, Store, TenantId, ValidTime,
};
use serde_json::{Value, json};
use support::TestDb;
use tokio_postgres::types::Type;

#[tokio::test]
async fn an_episode_reads_back_the_speaker_and_conversation_it_was_recorded_with() {
    let db = TestDb::migrated().await;
    let store = db.store().await;
    let t = db.default_tenant().await;
    let alice = store.as_user(support::user(t, &["support"]));

    let id = alice
        .record_episode(&NewEpisode {
            tenant: Some(t),
            speaker: Some("Priya Raman".into()),
            conversation: Some(Conversation::new("thread-42")),
            ..NewEpisode::new(
                Scope::new("support"),
                "I moved to Berlin.",
                support::utc(2026, 3, 1),
            )
        })
        .await
        .unwrap();

    let episode = alice.read_episode(t, id).await.unwrap().unwrap();
    assert_eq!(episode.speaker.as_deref(), Some("Priya Raman"));
    assert_eq!(episode.conversation, Some(Conversation::new("thread-42")));
}

#[tokio::test]
async fn an_episode_needs_neither_a_speaker_nor_a_conversation() {
    let db = TestDb::migrated().await;
    let store = db.store().await;
    let t = db.default_tenant().await;
    let alice = store.as_user(support::user(t, &["support"]));

    let id = alice
        .record_episode(&NewEpisode::new(
            Scope::new("support"),
            "An imported document.",
            support::utc(2026, 3, 1),
        ))
        .await
        .unwrap();

    let episode = alice.read_episode(t, id).await.unwrap().unwrap();
    assert_eq!(episode.speaker, None);
    assert_eq!(episode.conversation, None);
    assert_eq!(episode.authority, None);
}

#[tokio::test]
async fn an_episode_reads_back_the_evidence_and_person_marks_it_was_recorded_with() {
    let db = TestDb::migrated().await;
    let store = db.store().await;
    let t = db.default_tenant().await;
    let alice = store.as_user(support::user(t, &["support"]));
    let new =
        |content: &str| NewEpisode::new(Scope::new("support"), content, support::utc(2026, 3, 1));

    // An agent's reply, and a person's own message.
    let reply = alice
        .record_episode(&NewEpisode {
            tenant: Some(t),
            evidence: false,
            ..new("Noted: you live in Berlin.")
        })
        .await
        .unwrap();
    let message = alice
        .record_episode(&NewEpisode {
            tenant: Some(t),
            from_person: true,
            ..new("I moved to Berlin.")
        })
        .await
        .unwrap();
    let document = alice
        .record_episode(&NewEpisode {
            tenant: Some(t),
            ..new("An imported document.")
        })
        .await
        .unwrap();

    for (id, evidence, from_person) in [
        (reply, false, false),
        (message, true, true),
        (document, true, false),
    ] {
        let episode = alice.read_episode(t, id).await.unwrap().unwrap();
        assert_eq!(
            (episode.evidence, episode.from_person),
            (evidence, from_person),
            "{}",
            episode.content
        );
    }
}

const SCOPE: &str = "support";

/// Two Nodes and the Edge between them, stated by an Episode that is evidence,
/// and a reply that is not.
struct World {
    db: TestDb,
    store: Store,
    tenant: TenantId,
    said: EpisodeId,
    reply: EpisodeId,
    person: NodeId,
    company: NodeId,
    edge: EdgeId,
}

fn patch(episode: EpisodeId, values: Value) -> Patch {
    let Value::Object(values) = values else {
        panic!("not an object: {values}")
    };
    Patch::new(episode, ValidTime::since(support::utc(2024, 1, 1)), values)
}

fn new_node(tenant: TenantId) -> NewNode {
    NewNode {
        tenant: Some(tenant),
        scope: Scope::new(SCOPE),
        kind: "node".into(),
    }
}

fn new_edge(tenant: TenantId, source: NodeId, target: NodeId) -> NewEdge {
    NewEdge {
        tenant: Some(tenant),
        scope: Scope::new(SCOPE),
        kind: "edge".into(),
        source,
        target,
    }
}

impl World {
    async fn new() -> World {
        let db = TestDb::migrated().await;
        let store = db.store().await;
        let tenant = db.default_tenant().await;
        let caller = store.as_worker(tenant, Scope::new(SCOPE), None);
        let mut episodes = Vec::new();
        for (content, evidence) in [("Ada works at Acme.", true), ("You work at Acme.", false)] {
            let episode = NewEpisode {
                tenant: Some(tenant),
                evidence,
                ..NewEpisode::new(Scope::new(SCOPE), content, support::utc(2024, 1, 1))
            };
            episodes.push(caller.record_episode(&episode).await.unwrap());
        }
        let (said, reply) = (episodes[0], episodes[1]);
        let mut nodes = Vec::new();
        for name in ["Ada", "Acme"] {
            let (node, _) = caller
                .create_node(&new_node(tenant), &patch(said, json!({ "name": name })))
                .await
                .unwrap();
            nodes.push(node);
        }
        let (person, company) = (nodes[0], nodes[1]);
        let (edge, _) = caller
            .create_edge(
                &new_edge(tenant, person, company),
                &patch(said, json!({ "verb": "works at" })),
            )
            .await
            .unwrap();
        World {
            db,
            store,
            tenant,
            said,
            reply,
            person,
            company,
            edge,
        }
    }

    fn caller(&self) -> Caller<'_> {
        self.store.as_worker(self.tenant, Scope::new(SCOPE), None)
    }

    /// A Summary of the person, citing `episode`.
    async fn write_derived(&self, episode: EpisodeId) -> Result<(), Error> {
        let caller = self.caller();
        let scope = Scope::new(SCOPE);
        let count = caller.erasure_count(self.tenant, &scope).await.unwrap();
        caller
            .write_summary(
                self.tenant,
                &NewSummary {
                    scope,
                    node: self.person,
                    content: "Ada works at Acme.".into(),
                    as_of_valid: support::utc(2024, 6, 1),
                    citations: vec![DerivedCitation::of(episode)],
                },
                count,
                count,
            )
            .await
            .map(drop)
    }

    /// A Community of the person that cites `episode`, written through SQL,
    /// as no gnomon call writes a Community (#802). The function and the
    /// trigger on its Citations stay until #759.
    async fn write_community_by_sql(
        &self,
        episode: EpisodeId,
    ) -> Result<(), tokio_postgres::Error> {
        let claims = json!({
            "role": "gnomon_worker",
            "app_metadata": { "tenant_id": self.tenant.0.to_string(), "scopes": [SCOPE] }
        })
        .to_string();
        let mut client = self.db.login().await;
        let tx = client.transaction().await.unwrap();
        tx.batch_execute("set local role gnomon_worker")
            .await
            .unwrap();
        tx.query_typed(
            "select set_config('request.jwt.claims', $1, true)",
            &[(&claims, Type::TEXT)],
        )
        .await
        .unwrap();
        tx.query_typed(
            "select gnomon.write_community($1, $2, '{}', null, array[$3], 'The people of Acme.',
                 '2024-06-01T00:00:00Z', array[$4], array[null]::text[], array[null]::text[], 0)",
            &[
                (&self.tenant.0, Type::UUID),
                (&SCOPE, Type::TEXT),
                (&self.person.0, Type::UUID),
                (&episode.0, Type::UUID),
            ],
        )
        .await?;
        tx.commit().await
    }

    /// The rows that name `episode` in each table that derives from one.
    async fn rows_naming(&self, episode: EpisodeId) -> i64 {
        let admin = self.db.admin().await;
        let mut rows = 0;
        for table in DERIVING {
            let count: i64 = admin
                .query_one(
                    &format!(
                        "select count(*) from gnomon.{table} where episode_id::text = $1::text"
                    ),
                    &[&episode.to_string()],
                )
                .await
                .unwrap()
                .get(0);
            rows += count;
        }
        rows
    }
}

fn assert_not_evidence<T: std::fmt::Debug>(what: &str, written: Result<T, Error>) {
    match written {
        Err(Error::InvalidWrite(message)) if message.contains("is not evidence") => {}
        other => panic!("{what}: expected a refusal of a non-evidence Episode, got {other:?}"),
    }
}

/// The tables whose rows derive something from the Episode they name: a
/// Contribution, a statement or a Citation.
const DERIVING: [&str; 6] = [
    "bound_statement",
    "citation",
    "community_citation",
    "contribution",
    "statement",
    "summary_citation",
];

#[tokio::test]
async fn the_store_refuses_every_write_that_derives_from_an_episode_that_is_not_evidence() {
    let w = World::new().await;
    let (t, reply) = (w.tenant, w.reply);
    let caller = w.caller();
    let now = AsOf::current(support::utc(2024, 6, 1));
    let node_version = caller
        .read_node(t, w.person, now)
        .await
        .unwrap()
        .unwrap()
        .id;
    let edge_version = caller.read_edge(t, w.edge, now).await.unwrap().unwrap().id;
    let renamed = || patch(reply, json!({ "name": "Ada Lovelace" }));
    let held = || patch(reply, json!({}));
    let ended = EndOfValidity {
        episode: reply,
        at: Bound::At(support::utc(2025, 1, 1)),
    };
    let retraction = |version| Retraction {
        episode: reply,
        version,
    };
    let bound = |version| BoundStatement {
        episode: reply,
        version,
        side: BoundSide::End,
        bound: Bound::At(support::utc(2025, 1, 1)),
    };

    assert_not_evidence(
        "create_node",
        caller.create_node(&new_node(t), &renamed()).await,
    );
    assert_not_evidence(
        "create_edge",
        caller
            .create_edge(&new_edge(t, w.company, w.person), &held())
            .await,
    );
    assert_not_evidence(
        "write_node",
        caller.write_node(t, w.person, &renamed()).await,
    );
    assert_not_evidence("write_edge", caller.write_edge(t, w.edge, &held()).await);
    assert_not_evidence(
        "correct_node",
        caller.correct_node(t, w.person, &renamed()).await,
    );
    assert_not_evidence(
        "correct_edge",
        caller.correct_edge(t, w.edge, &held()).await,
    );
    assert_not_evidence(
        "end_node_validity",
        caller.end_node_validity(t, w.person, &ended).await,
    );
    assert_not_evidence(
        "end_edge_validity",
        caller.end_edge_validity(t, w.edge, &ended).await,
    );
    assert_not_evidence(
        "retract_node_version",
        caller
            .retract_node_version(t, w.person, &retraction(node_version))
            .await,
    );
    assert_not_evidence(
        "retract_edge_version",
        caller
            .retract_edge_version(t, w.edge, &retraction(edge_version))
            .await,
    );
    assert_not_evidence(
        "state_bound",
        caller.state_bound(t, w.person, &bound(node_version)).await,
    );
    assert_not_evidence(
        "state_edge_bound",
        caller
            .state_edge_bound(t, w.edge, &bound(edge_version))
            .await,
    );
    assert_not_evidence("write_summary", w.write_derived(reply).await);
    let refused = w.write_community_by_sql(reply).await.unwrap_err();
    let refused = refused.as_db_error().unwrap();
    assert_eq!(refused.code().code(), gnomon::INVALID_WRITE);
    assert!(
        refused.message().contains("is not evidence"),
        "write_community: {refused:?}"
    );

    assert_eq!(w.rows_naming(reply).await, 0);
}

#[tokio::test]
async fn a_direct_insert_that_derives_from_an_episode_that_is_not_evidence_is_refused() {
    let w = World::new().await;
    let caller = w.caller();
    let now = AsOf::current(support::utc(2024, 6, 1));
    // One row of each table, citing the evidence.
    caller
        .correct_node(
            w.tenant,
            w.person,
            &patch(w.said, json!({ "name": "Ada L." })),
        )
        .await
        .unwrap();
    let version = caller
        .read_node(w.tenant, w.person, now)
        .await
        .unwrap()
        .unwrap()
        .id;
    caller
        .state_bound(
            w.tenant,
            w.person,
            &BoundStatement {
                episode: w.said,
                version,
                side: BoundSide::End,
                bound: Bound::At(support::utc(2025, 1, 1)),
            },
        )
        .await
        .unwrap();
    w.write_derived(w.said).await.unwrap();
    w.write_community_by_sql(w.said).await.unwrap();
    let admin = w.db.admin().await;

    for table in DERIVING {
        // Only the check under test stays on: the others judge the rest of a
        // row, and this row is a copy.
        let others = admin
            .query(
                "select tgname::text from pg_trigger
                 where tgrelid = ('gnomon.' || $1::text)::regclass and not tgisinternal
                   and tgname <> $1::text || '_of_non_evidence'",
                &[&table],
            )
            .await
            .unwrap();
        for other in others {
            let other: String = other.get(0);
            admin
                .batch_execute(&format!(
                    "alter table gnomon.{table} disable trigger {other}"
                ))
                .await
                .unwrap();
        }
        let row = admin
            .query_one(
                "select string_agg(a.attname, ', ' order by a.attnum),
                        string_agg(case a.attname
                                     when 'episode_id' then 'e.id'
                                     when 'episode_reference_time' then 'e.reference_time'
                                     when 'episode_recorded_at' then 'e.recorded_at'
                                     else 's.' || a.attname
                                   end, ', ' order by a.attnum)
                 from pg_attribute a
                 where a.attrelid = ('gnomon.' || $1::text)::regclass and a.attnum > 0
                   and not a.attisdropped and a.attidentity = '' and a.attgenerated = ''",
                &[&table],
            )
            .await
            .unwrap();
        let (columns, values): (String, String) = (row.get(0), row.get(1));
        let insert = format!(
            "insert into gnomon.{table} ({columns})
             select {values} from gnomon.{table} s, gnomon.episode e
             where e.id::text = $1::text limit 1"
        );

        let refused = admin
            .execute(&insert, &[&w.reply.to_string()])
            .await
            .expect_err(table);

        let refused = refused.as_db_error().unwrap();
        assert_eq!(refused.code().code(), "9GW01", "{table}: {refused}");
        assert!(
            refused.message().contains("is not evidence"),
            "{table}: {refused}"
        );
    }
}

/// Every table that names an Episode, and whether a row of it is refused when
/// that Episode is not evidence. A table this list leaves out fails the test:
/// decide whether its rows derive something from the Episode.
const EPISODE_TABLES: &[(&str, bool)] = &[
    ("bound_statement", true),
    ("citation", true),
    ("community_citation", true),
    ("contribution", true),
    // A marker that the Episode never held, which any Episode can get.
    ("episode_retraction", false),
    // The Episode's own text and words, not derived from it: Search finds
    // replies too (ADR-0035).
    ("passage", false),
    ("passage_embedding", false),
    ("passage_token", false),
    // Written by a Retraction from the retracted Version's Citations, and no
    // Citation names an Episode that is not evidence.
    ("retracted_version_episode", false),
    // The Pipeline's progress and cost.
    ("stage_record", false),
    ("stage_usage", false),
    ("statement", true),
    ("summary_citation", true),
];

#[tokio::test]
async fn every_table_that_names_an_episode_says_whether_a_non_evidence_one_is_refused() {
    let db = TestDb::migrated().await;
    let admin = db.admin().await;

    // Bits 1, 2 and 4 of `tgtype`: a row trigger, before the row, on insert.
    let tables: Vec<(String, bool)> = admin
        .query(
            "select c.relname::text,
                    exists (select from pg_trigger t
                            join pg_proc p on p.oid = t.tgfoid
                            where t.tgrelid = c.oid and t.tgtype & 7 = 7
                              and p.proname = 'write_of_non_evidence_check')
             from pg_class c
             where c.relnamespace = 'gnomon'::regnamespace and c.relkind in ('r', 'p')
               and exists (select from pg_attribute a
                           where a.attrelid = c.oid and a.attname = 'episode_id'
                             and not a.attisdropped)
             order by c.relname collate \"C\"",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();

    let expected: Vec<(String, bool)> = EPISODE_TABLES
        .iter()
        .map(|&(t, refused)| (t.to_owned(), refused))
        .collect();
    assert_eq!(tables, expected);
}
