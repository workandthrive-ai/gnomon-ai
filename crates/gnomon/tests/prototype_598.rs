//! PROTOTYPE, throwaway (#598, ADR-0058): borrowed bounds on Edges.
//!
//! Each scenario writes through the Store, takes a borrowed bound through
//! `gnomon.write_borrowing`, and reads the Edge before and after an Erasure or
//! an Episode Retraction.

#![allow(clippy::unwrap_used)]

mod support;

use gnomon::{
    AsOf, Bound, BoundSide, BoundStatement, EdgeId, EdgeVersion, EndOfValidity, EpisodeId, KindOf,
    MergeRule, NewEdge, NewEpisode, NewKind, NewNode, NodeId, Patch, ROOT_EDGE_KIND,
    ROOT_NODE_KIND, Retraction, Scope, Store, TenantId, ValidTime, VersionId,
};
use jiff::Timestamp;
use serde_json::{Map, Value, json};
use support::TestDb;
use tokio_postgres::types::Type;

const SCOPE: &str = "support";

fn at(y: i16) -> Timestamp {
    support::utc(y, 1, 1)
}

fn span(from: Option<i16>, to: Option<i16>) -> ValidTime {
    ValidTime {
        from: from.map_or(Bound::Unknown, |y| Bound::At(at(y))),
        to: to.map_or(Bound::Unknown, |y| Bound::At(at(y))),
    }
}

struct World {
    db: TestDb,
    store: Store,
    tenant: TenantId,
    raw: tokio_postgres::Client,
}

impl World {
    async fn new() -> World {
        let db = TestDb::migrated().await;
        db.grant_erasure("gnomon_worker").await;
        db.grant_kind_registration("gnomon_worker").await;
        let store = Store::connect(&db.login_url(), &support::connect_options())
            .await
            .unwrap();
        let tenant = support::tenant();
        let raw = db.admin().await;
        let claims = json!({
            "role": "authenticated",
            "app_metadata": { "tenant_id": tenant.0.to_string(), "scopes": [SCOPE] }
        })
        .to_string();
        raw.batch_execute("set role authenticated; set timezone = 'UTC'")
            .await
            .unwrap();
        raw.query_typed(
            "select set_config('request.jwt.claims', $1, false)",
            &[(&claims, Type::TEXT)],
        )
        .await
        .unwrap();
        World {
            db,
            store,
            tenant,
            raw,
        }
    }

    fn caller(&self) -> gnomon::Caller<'_> {
        self.store.as_worker(self.tenant, Scope::new(SCOPE), None)
    }

    async fn episode(&self, reference: i16, authority: i32) -> EpisodeId {
        self.caller()
            .record_episode(&NewEpisode {
                tenant: Some(self.tenant),
                scope: Scope::new(SCOPE),
                content: format!("an Episode from {reference}"),
                reference_time: at(reference),
                authority: Some(authority),
            })
            .await
            .unwrap()
    }

    async fn node(&self, episode: EpisodeId) -> NodeId {
        let mut values = Map::new();
        values.insert("name".into(), json!("someone"));
        self.caller()
            .create_node(
                &NewNode {
                    tenant: Some(self.tenant),
                    scope: Scope::new(SCOPE),
                    kind: ROOT_NODE_KIND.into(),
                },
                &Patch::new(episode, ValidTime::UNKNOWN, values),
            )
            .await
            .unwrap()
            .0
    }

    /// A root Edge between two new Nodes. The Nodes are written by an Episode
    /// of their own, so no Erasure of `episode` reaches them.
    async fn edge(&self, episode: EpisodeId, vt: ValidTime) -> EdgeId {
        self.edge_of(ROOT_EDGE_KIND, episode, vt).await
    }

    async fn edge_of(&self, kind: &str, episode: EpisodeId, vt: ValidTime) -> EdgeId {
        let other = self.episode(2000, 0).await;
        let (source, target) = (self.node(other).await, self.node(other).await);
        self.caller()
            .create_edge(
                &NewEdge {
                    tenant: Some(self.tenant),
                    scope: Scope::new(SCOPE),
                    kind: kind.into(),
                    source,
                    target,
                },
                &Patch::new(episode, vt, verb("works at")),
            )
            .await
            .unwrap()
            .0
    }

    async fn read(&self, edge: EdgeId, year: i16) -> Option<EdgeVersion> {
        self.caller()
            .read_edge(self.tenant, edge, AsOf::current(at(year)))
            .await
            .unwrap()
    }

    /// The years, of those given, at which the Edge holds.
    async fn holds(&self, edge: EdgeId, years: &[i16]) -> Vec<i16> {
        let mut out = Vec::new();
        for &y in years {
            if self.read(edge, y).await.is_some() {
                out.push(y);
            }
        }
        out
    }

    async fn start(&self, edge: EdgeId, year: i16) -> Bound {
        self.read(edge, year).await.unwrap().valid_time.from
    }

    /// A write of `edge` that states `from` and `to` itself and borrows the
    /// bounds named in `borrow` (`from`/`to` to a Version and its side).
    async fn borrowing(
        &self,
        edge: EdgeId,
        episode: EpisodeId,
        stated: (Option<i16>, Option<i16>),
        kind: Option<&str>,
        values: Value,
        borrow: Value,
    ) {
        let from = stated.0.map(|y| at(y).to_string());
        let to = stated.1.map(|y| at(y).to_string());
        self.raw
            .query_typed(
                "select status from gnomon.write_borrowing($1, $2, true, $3, $4::timestamptz,
                     $5::timestamptz, $6::jsonb, $7, $8::jsonb)",
                &[
                    (&self.tenant.0, Type::UUID),
                    (&edge.0, Type::UUID),
                    (&episode.0, Type::UUID),
                    (&from, Type::TEXT),
                    (&to, Type::TEXT),
                    (&values.to_string(), Type::TEXT),
                    (&kind, Type::TEXT),
                    (&borrow.to_string(), Type::TEXT),
                ],
            )
            .await
            .unwrap();
    }

    /// An undated repeat: both bounds of the Version at `year` are borrowed.
    async fn repeat(&self, edge: EdgeId, episode: EpisodeId, year: i16) {
        let v = self.read(edge, year).await.unwrap().id;
        self.borrowing(
            edge,
            episode,
            (None, None),
            None,
            json!({ "verb": "works at" }),
            json!({ "from": side(v, "from"), "to": side(v, "to") }),
        )
        .await;
    }

    async fn erase(&self, episode: EpisodeId) {
        self.caller()
            .erase_episode(self.tenant, episode)
            .await
            .unwrap();
    }

    /// The rows of any table that still hold the start of `year` as a bound.
    async fn rows_holding(&self, year: i16) -> i64 {
        let admin = self.db.admin().await;
        let when = at(year).to_string();
        admin
            .query_typed(
                "select (select count(*) from gnomon.contribution
                           where $1::timestamptz in (valid_from, valid_to))
                      + (select count(*) from gnomon.bound_statement where bound_at = $1::timestamptz)
                      + (select count(*) from gnomon.statement
                           where $1::timestamptz in (valid_from, valid_to))
                      + (select count(*) from gnomon.version
                           where $1::timestamptz in (valid_from, valid_to))",
                &[(&when, Type::TEXT)],
            )
            .await
            .unwrap()[0]
            .get(0)
    }
}

fn verb(v: &str) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("verb".into(), json!(v));
    m
}

fn side(v: VersionId, side: &str) -> Value {
    json!({ "version": v.0.to_string(), "side": side })
}

const YEARS: [i16; 7] = [2016, 2018, 2020, 2021, 2023, 2024, 2030];

#[tokio::test]
async fn the_issue_steps_leave_the_start_unknown_after_an_erasure() {
    let w = World::new().await;
    let (e1, e2) = (w.episode(2019, 0).await, w.episode(2020, 0).await);
    let edge = w.edge(e1, span(Some(2019), None)).await;
    w.repeat(edge, e2, 2020).await;
    assert_eq!(w.holds(edge, &YEARS).await, [2020, 2021, 2023, 2024, 2030]);
    assert_eq!(w.start(edge, 2020).await, Bound::At(at(2019)));

    w.erase(e1).await;
    assert_eq!(w.holds(edge, &YEARS).await, YEARS);
    assert_eq!(w.start(edge, 2020).await, Bound::Unknown);
    assert_eq!(w.rows_holding(2019).await, 0);
}

#[tokio::test]
async fn an_episode_retraction_of_the_supplier_does_the_same() {
    let w = World::new().await;
    let (e1, e2) = (w.episode(2019, 0).await, w.episode(2020, 0).await);
    let edge = w.edge(e1, span(Some(2019), None)).await;
    w.repeat(edge, e2, 2020).await;
    w.caller().retract_episode(w.tenant, e1).await.unwrap();
    assert_eq!(w.start(edge, 2020).await, Bound::Unknown);
    assert_eq!(w.holds(edge, &YEARS).await, YEARS);
}

#[tokio::test]
async fn ranked_merge_does_not_hold_a_borrowed_bound() {
    let w = World::new().await;
    w.caller()
        .register_kind(&NewKind {
            tenant: Some(w.tenant),
            name: "employs".into(),
            of: KindOf::Edge {
                source: vec![ROOT_NODE_KIND.into()],
                target: vec![ROOT_NODE_KIND.into()],
            },
            parent: None,
            properties: json!({ "type": "object", "properties": { "verb": { "type": "string" } } }),
            search: vec![],
        })
        .await
        .unwrap();
    w.caller()
        .set_merge_rule(w.tenant, "employs", MergeRule::Ranked)
        .await
        .unwrap();
    let (e1, e2) = (w.episode(2019, 0).await, w.episode(2020, 5).await);
    let edge = w.edge_of("employs", e1, span(Some(2019), None)).await;
    w.repeat(edge, e2, 2020).await;
    assert_eq!(w.start(edge, 2020).await, Bound::At(at(2019)));
    w.erase(e1).await;
    assert_eq!(w.start(edge, 2020).await, Bound::Unknown);
}

#[tokio::test]
async fn a_bound_two_episodes_state_stays_while_either_remains() {
    let w = World::new().await;
    let (e1, e2, e3) = (
        w.episode(2019, 0).await,
        w.episode(2020, 0).await,
        w.episode(2019, 0).await,
    );
    let edge = w.edge(e1, span(Some(2019), None)).await;
    w.caller()
        .write_edge(
            w.tenant,
            edge,
            &Patch::new(e3, span(Some(2019), None), Map::new()),
        )
        .await
        .unwrap();
    w.repeat(edge, e2, 2020).await;
    w.erase(e1).await;
    assert_eq!(w.start(edge, 2020).await, Bound::At(at(2019)));
    w.erase(e3).await;
    assert_eq!(w.start(edge, 2020).await, Bound::Unknown);
    assert_eq!(w.rows_holding(2019).await, 0);
}

#[tokio::test]
async fn a_repeats_own_stated_bound_is_not_borrowed() {
    let w = World::new().await;
    let (e1, e2) = (w.episode(2019, 0).await, w.episode(2020, 0).await);
    let edge = w.edge(e1, span(Some(2019), None)).await;
    let v = w.read(edge, 2020).await.unwrap().id;
    // E2 also says "since 2019".
    w.borrowing(
        edge,
        e2,
        (Some(2019), None),
        None,
        json!({ "verb": "works at" }),
        json!({ "to": side(v, "to") }),
    )
    .await;
    w.erase(e1).await;
    assert_eq!(w.start(edge, 2020).await, Bound::At(at(2019)));
}

#[tokio::test]
async fn a_later_bound_statement_moves_the_repeat_and_survives_the_supplier() {
    let w = World::new().await;
    let (e1, e2, e3) = (
        w.episode(2019, 0).await,
        w.episode(2020, 0).await,
        w.episode(2023, 0).await,
    );
    let edge = w.edge(e1, span(Some(2019), None)).await;
    w.repeat(edge, e2, 2020).await;
    let version = w.read(edge, 2023).await.unwrap().id;
    w.caller()
        .state_edge_bound(
            w.tenant,
            edge,
            &BoundStatement {
                episode: e3,
                version,
                side: BoundSide::Start,
                bound: Bound::At(at(2021)),
            },
        )
        .await
        .unwrap();
    assert_eq!(w.holds(edge, &YEARS).await, [2021, 2023, 2024, 2030]);
    w.erase(e1).await;
    assert_eq!(w.start(edge, 2023).await, Bound::At(at(2021)));
}

#[tokio::test]
async fn an_end_of_validity_borrows_the_end_of_the_version_it_ends() {
    let w = World::new().await;
    let (e1, e2) = (w.episode(2019, 0).await, w.episode(2022, 0).await);
    let edge = w.edge(e1, span(Some(2019), Some(2025))).await;
    // An undated Episode keeps the Edge after E1 is gone.
    let e3 = w.episode(2020, 0).await;
    w.repeat(edge, e3, 2020).await;
    w.caller()
        .end_edge_validity(
            w.tenant,
            edge,
            &EndOfValidity {
                episode: e2,
                at: Bound::At(at(2022)),
            },
        )
        .await
        .unwrap();
    assert_eq!(w.holds(edge, &YEARS).await, [2020, 2021]);
    let listed = w
        .caller()
        .list_edge_statements(w.tenant, edge)
        .await
        .unwrap();
    assert_eq!(listed[0].valid_time, span(Some(2022), Some(2025)));

    w.erase(e1).await;
    // The ending runs on from 2022, and nothing holds 2025.
    assert_eq!(w.holds(edge, &YEARS).await, [2016, 2018, 2020, 2021]);
    let listed = w
        .caller()
        .list_edge_statements(w.tenant, edge)
        .await
        .unwrap();
    assert_eq!(listed[0].valid_time, span(Some(2022), None));
    assert_eq!(w.rows_holding(2025).await, 0);
}

#[tokio::test]
async fn a_retraction_widens_with_what_it_retracts() {
    let w = World::new().await;
    let (e1, e2, e3) = (
        w.episode(2019, 0).await,
        w.episode(2022, 0).await,
        w.episode(2020, 0).await,
    );
    let edge = w.edge(e1, span(Some(2019), Some(2021))).await;
    w.repeat(edge, e3, 2020).await;
    let version = w.read(edge, 2020).await.unwrap().id;
    w.caller()
        .retract_edge_version(
            w.tenant,
            edge,
            &Retraction {
                episode: e2,
                version,
            },
        )
        .await
        .unwrap();
    assert_eq!(w.holds(edge, &YEARS).await, Vec::<i16>::new());
    w.erase(e1).await;
    assert_eq!(w.holds(edge, &YEARS).await, Vec::<i16>::new());
    assert_eq!(w.rows_holding(2019).await, 0);
    assert_eq!(w.rows_holding(2021).await, 0);
    // Erasing the last Episode the Retraction retracted deletes it.
    w.erase(e3).await;
    assert_eq!(w.holds(edge, &YEARS).await, Vec::<i16>::new());
}

#[tokio::test]
async fn an_older_edge_borrows_its_end_from_another_edges_start() {
    let w = World::new().await;
    let (e1, e2) = (w.episode(2019, 0).await, w.episode(2020, 0).await);
    let newer = w.edge(e1, span(Some(2019), None)).await;
    let older = w.edge(e2, span(Some(2016), Some(2017))).await;
    let v = w.read(newer, 2020).await.unwrap().id;
    w.borrowing(
        older,
        e2,
        (Some(2016), None),
        None,
        json!({}),
        json!({ "to": side(v, "from") }),
    )
    .await;
    assert_eq!(w.holds(older, &YEARS).await, [2016, 2018]);
    w.erase(e1).await;
    assert_eq!(w.holds(older, &YEARS).await, YEARS);
    assert_eq!(w.rows_holding(2019).await, 0);
}

#[tokio::test]
async fn a_clipped_correction_borrows_the_bound_it_was_clipped_to() {
    let w = World::new().await;
    let (e1, e2, e3) = (
        w.episode(2019, 0).await,
        w.episode(2022, 0).await,
        w.episode(2020, 0).await,
    );
    let edge = w.edge(e1, span(Some(2019), None)).await;
    w.repeat(edge, e3, 2020).await;
    let v = w.read(edge, 2020).await.unwrap().id;
    w.borrowing(
        edge,
        e2,
        (None, None),
        Some("correction"),
        json!({ "holds": null }),
        json!({ "from": side(v, "from"), "to": side(v, "to") }),
    )
    .await;
    assert_eq!(w.holds(edge, &YEARS).await, Vec::<i16>::new());
    let listed = w
        .caller()
        .list_edge_statements(w.tenant, edge)
        .await
        .unwrap();
    assert_eq!(listed[0].valid_time, span(Some(2019), None));
    w.erase(e1).await;
    assert_eq!(w.rows_holding(2019).await, 0);
}

/// The gap: E3 says "since 2019" after the repeat borrowed 2019 from E1.
#[tokio::test]
async fn a_bound_stated_after_the_borrow_does_not_keep_it() {
    let w = World::new().await;
    let (e1, e2, e3) = (
        w.episode(2019, 0).await,
        w.episode(2020, 0).await,
        w.episode(2021, 0).await,
    );
    let edge = w.edge(e1, span(Some(2019), None)).await;
    w.repeat(edge, e2, 2020).await;
    let v = w.read(edge, 2021).await.unwrap().id;
    w.borrowing(
        edge,
        e3,
        (Some(2019), None),
        None,
        json!({ "verb": "works at" }),
        json!({ "to": side(v, "to") }),
    )
    .await;
    w.erase(e1).await;
    // E3 still says 2019, and E2's undated statement widens it.
    assert_eq!(w.start(edge, 2020).await, Bound::Unknown);
}

/// A Retraction whose only retracted Episode is retracted reads as after its
/// Erasure, which deletes it (#346), and does not widen over other stints.
#[tokio::test]
async fn retracting_the_only_retracted_episode_matches_erasing_it() {
    for erase in [false, true] {
        let w = World::new().await;
        let (e1, e2, e3) = (
            w.episode(2019, 0).await,
            w.episode(2022, 0).await,
            w.episode(2020, 0).await,
        );
        let edge = w.edge(e1, span(Some(2019), Some(2021))).await;
        w.caller()
            .write_edge(
                w.tenant,
                edge,
                &Patch::new(e3, span(Some(2024), None), Map::new()),
            )
            .await
            .unwrap();
        let version = w.read(edge, 2020).await.unwrap().id;
        let retraction = Retraction {
            episode: e2,
            version,
        };
        w.caller()
            .retract_edge_version(w.tenant, edge, &retraction)
            .await
            .unwrap();
        if erase {
            w.erase(e1).await;
        } else {
            w.caller().retract_episode(w.tenant, e1).await.unwrap();
        }
        assert_eq!(w.holds(edge, &YEARS).await, [2024, 2030], "erase: {erase}");
    }
}

/// A borrowed bound may not leave an empty Valid time, and names a real side.
#[tokio::test]
async fn a_borrow_that_is_empty_or_names_no_side_is_refused() {
    let w = World::new().await;
    let (e1, e2) = (w.episode(2019, 0).await, w.episode(2020, 0).await);
    let edge = w.edge(e1, span(Some(2019), Some(2021))).await;
    let v = w.read(edge, 2020).await.unwrap().id;
    let claims = "select status from gnomon.write_borrowing($1, $2, true, $3, $4::timestamptz,
         null, '{}'::jsonb, null, $5::jsonb)";
    for (from, borrow) in [
        // Stated from 2022, borrowed end 2021.
        (Some(at(2022).to_string()), json!({ "to": side(v, "to") })),
        (None, json!({ "to": side(v, "end") })),
    ] {
        let refused = w
            .raw
            .query_typed(
                claims,
                &[
                    (&w.tenant.0, Type::UUID),
                    (&edge.0, Type::UUID),
                    (&e2.0, Type::UUID),
                    (&from, Type::TEXT),
                    (&borrow.to_string(), Type::TEXT),
                ],
            )
            .await
            .unwrap_err();
        assert_eq!(
            refused.code().map(|c| c.code()),
            Some("9GW01"),
            "{refused:?}"
        );
    }
    assert_eq!(w.holds(edge, &YEARS).await, [2020]);
}
