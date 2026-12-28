//! Borrowed bounds (ADR-0058, #598): `gnomon.write_edge_borrowing` takes a
//! bound of a current Version from the Episodes that stated it, and records
//! one bound statement for each, owned by that Episode. Most tests call it
//! through SQL as a caller does, and read the Edge through the Store before
//! and after an Erasure or an Episode Retraction of the supplier. Two call it
//! through `Transaction::write_edge_borrowing`, as the Pipeline's repeat does.
//! An End of validity borrows the end of the Version it ends with no call of
//! the caller's, so its tests, which come next, use the Store's own calls.
//! The tests of a Correction that borrows (#624), which calls
//! `gnomon.correct_edge_borrowing`, follow, and then those of a Retraction,
//! which borrows both bounds of its Version (#623), and of a later supplier
//! (#626), an Episode that states a borrowed instant after it was borrowed.
//! Tests of two of these writes at once end the file.

#![allow(clippy::unwrap_used)]

mod support;

use gnomon::{
    AsOf, BorrowedBound, BorrowedBounds, Bound, BoundSide, BoundStatement, EdgeId, EdgeVersion,
    EndOfValidity, EpisodeId, KindOf, MergeRule, NewEdge, NewEpisode, NewKind, NewNode, NodeId,
    Patch, Precision, ROOT_EDGE_KIND, ROOT_NODE_KIND, Retraction, Scope, StatementKind, Store,
    TenantId, ValidTime, VersionId,
};
use jiff::Timestamp;
use serde_json::{Map, Value, json};
use support::TestDb;
use tokio_postgres::types::Type;

const SCOPE: &str = "support";

/// The instants the reads below look at.
const YEARS: [i16; 7] = [2016, 2018, 2020, 2021, 2023, 2024, 2030];

fn at(y: i16) -> Timestamp {
    support::utc(y, 1, 1)
}

fn span(from: Option<i16>, to: Option<i16>) -> ValidTime {
    ValidTime {
        from: from.map_or(Bound::Unknown, |y| Bound::At(at(y))),
        to: to.map_or(Bound::Unknown, |y| Bound::At(at(y))),
    }
}

fn year(y: i16) -> Bound {
    Bound::Period {
        at: at(y),
        precision: Precision::Year,
    }
}

fn verb(v: &str) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("verb".into(), json!(v));
    m
}

/// One side of a Version, as the borrow argument names it.
fn side(v: VersionId, side: &str) -> Value {
    json!({ "version": v.0.to_string(), "side": side })
}

struct World {
    db: TestDb,
    store: Store,
    tenant: TenantId,
    /// A connection as a caller of the Scope, to call the function itself.
    raw: tokio_postgres::Client,
}

/// A connection as a caller of the Scope, for calls through SQL.
async fn caller_connection(db: &TestDb, tenant: TenantId) -> tokio_postgres::Client {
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
    raw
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
        let raw = caller_connection(&db, tenant).await;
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

    /// A root Edge between two new Nodes. An Episode of their own writes the
    /// Nodes, so no Erasure of `episode` reaches them.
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

    async fn valid_time(&self, edge: EdgeId, year: i16) -> ValidTime {
        self.read(edge, year).await.unwrap().valid_time
    }

    async fn start(&self, edge: EdgeId, year: i16) -> Bound {
        self.valid_time(edge, year).await.from
    }

    async fn version(&self, edge: EdgeId, year: i16) -> VersionId {
        self.read(edge, year).await.unwrap().id
    }

    /// Calls `gnomon.write_edge_borrowing` with the bounds the call states
    /// itself, as years, and the borrow argument.
    async fn borrowing(
        &self,
        edge: EdgeId,
        episode: EpisodeId,
        stated: (Option<i16>, Option<i16>),
        borrow: Value,
    ) -> Result<(), tokio_postgres::Error> {
        let from = stated.0.map(|y| at(y).to_string());
        let to = stated.1.map(|y| at(y).to_string());
        self.raw
            .query_typed(
                "select status from gnomon.write_edge_borrowing($1, $2, $3, $4::timestamptz, null,
                     $5::timestamptz, null, $6::jsonb, null, $7::jsonb)",
                &[
                    (&self.tenant.0, Type::UUID),
                    (&edge.0, Type::UUID),
                    (&episode.0, Type::UUID),
                    (&from, Type::TEXT),
                    (&to, Type::TEXT),
                    (&json!({ "verb": "works at" }).to_string(), Type::TEXT),
                    (&borrow.to_string(), Type::TEXT),
                ],
            )
            .await
            .map(|_| ())
    }

    /// A repeat that states no bound: both bounds of the Version held at
    /// `year` are borrowed.
    async fn repeat(&self, edge: EdgeId, episode: EpisodeId, year: i16) {
        let v = self.version(edge, year).await;
        self.borrowing(
            edge,
            episode,
            (None, None),
            json!({ "from": side(v, "from"), "to": side(v, "to") }),
        )
        .await
        .unwrap();
    }

    async fn erase(&self, episode: EpisodeId) {
        self.caller()
            .erase_episode(self.tenant, episode)
            .await
            .unwrap();
    }

    /// How many rows of the tables that can hold a bound hold the instant of
    /// `year` as one.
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

    /// The Episodes that own a borrowed bound statement of the side, with the
    /// precision of each, in the order they were recorded. Their IDs do not
    /// give that order: two made in one millisecond differ in random bits.
    async fn borrowed_precisions(&self, side: &str) -> Vec<(EpisodeId, String)> {
        let admin = self.db.admin().await;
        admin
            .query_typed(
                "select episode_id, bound_precision::text from gnomon.bound_statement
                 where borrowed and side = $1
                 group by episode_recorded_at, episode_id, bound_precision
                 order by episode_recorded_at, bound_precision",
                &[(&side, Type::TEXT)],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| (EpisodeId(r.get(0)), r.get(1)))
            .collect()
    }

    /// States a bound as a caller does, through the Store.
    async fn state(&self, edge: EdgeId, episode: EpisodeId, side: BoundSide, bound: Bound) {
        let version = self.version(edge, 2020).await;
        self.caller()
            .state_edge_bound(
                self.tenant,
                edge,
                &BoundStatement {
                    episode,
                    version,
                    side,
                    bound,
                },
            )
            .await
            .unwrap();
    }

    /// Registers the Kind `name` and sets its merge rule. A root Kind ranks and
    /// cannot be set, so a test under latest-wins needs a Kind from here. The
    /// rule is read back, because many tests read the same under both rules
    /// and would pass on a Kind of the other one.
    async fn kind_under(&self, name: &str, of: KindOf, properties: Value, rule: MergeRule) {
        self.caller()
            .register_kind(&NewKind {
                tenant: Some(self.tenant),
                name: name.into(),
                of,
                parent: None,
                properties: json!({ "type": "object", "properties": properties }),
                search: vec![],
            })
            .await
            .unwrap();
        self.caller()
            .set_merge_rule(self.tenant, name, rule)
            .await
            .unwrap();
        let read = self.caller().merge_rule(self.tenant, name).await.unwrap();
        assert_eq!(read, rule, "{name}");
    }

    /// Registers the Node Kind `name` under `rule`.
    async fn node_kind(&self, name: &str, rule: MergeRule) {
        self.kind_under(name, KindOf::Node, json!({}), rule).await;
    }

    /// Registers the Edge Kind `name`, between root Nodes, under `rule`.
    async fn edge_kind(&self, name: &str, rule: MergeRule) {
        let of = KindOf::Edge {
            source: vec![ROOT_NODE_KIND.into()],
            target: vec![ROOT_NODE_KIND.into()],
        };
        self.kind_under(name, of, json!({ "verb": { "type": "string" } }), rule)
            .await;
    }

    /// Registers the Node Kind `name` under ranked merge.
    async fn ranked_node_kind(&self, name: &str) {
        self.node_kind(name, MergeRule::Ranked).await;
    }

    /// Registers the Edge Kind `employs`, between root Nodes, under ranked
    /// merge.
    async fn ranked_kind(&self) {
        self.edge_kind("employs", MergeRule::Ranked).await;
    }

    /// As [`World::ranked_kind`], with `employs` set to latest-wins.
    async fn latest_wins_kind(&self) {
        self.edge_kind("employs", MergeRule::LatestWins).await;
    }

    /// Registers an Edge Kind under each merge rule: `advises` under
    /// latest-wins and `employs` under ranked merge.
    async fn edge_kinds_of_both_rules(&self) -> [&'static str; 2] {
        self.edge_kind("advises", MergeRule::LatestWins).await;
        self.edge_kind("employs", MergeRule::Ranked).await;
        ["advises", "employs"]
    }

    /// Registers a Node Kind under each merge rule: `vendor` under latest-wins
    /// and `person` under ranked merge.
    async fn node_kinds_of_both_rules(&self) -> [&'static str; 2] {
        self.node_kind("vendor", MergeRule::LatestWins).await;
        self.node_kind("person", MergeRule::Ranked).await;
        ["vendor", "person"]
    }

    /// The Episodes that own a borrowed bound statement, and its side, in the
    /// order the Episodes were recorded, as in
    /// [`World::borrowed_precisions`]. Each Contribution of the write that
    /// borrowed has a row for each of them.
    async fn borrowed(&self) -> Vec<(EpisodeId, String)> {
        let admin = self.db.admin().await;
        admin
            .query_typed(
                "select episode_id, side from gnomon.bound_statement
                 where borrowed
                 group by episode_recorded_at, episode_id, side
                 order by episode_recorded_at, side",
                &[],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| (EpisodeId(r.get(0)), r.get(1)))
            .collect()
    }
}

impl World {
    /// A new Node named `n` over `vt`.
    async fn named(&self, episode: EpisodeId, vt: ValidTime, n: &str) -> NodeId {
        self.named_of(ROOT_NODE_KIND, episode, vt, n).await
    }

    async fn named_of(&self, kind: &str, episode: EpisodeId, vt: ValidTime, n: &str) -> NodeId {
        self.caller()
            .create_node(
                &NewNode {
                    tenant: Some(self.tenant),
                    scope: Scope::new(SCOPE),
                    kind: kind.into(),
                },
                &Patch::new(episode, vt, name(n)),
            )
            .await
            .unwrap()
            .0
    }

    async fn write_name(&self, node: NodeId, episode: EpisodeId, vt: ValidTime, n: &str) {
        self.caller()
            .write_node(self.tenant, node, &Patch::new(episode, vt, name(n)))
            .await
            .unwrap();
    }

    /// A Retraction of the Version the Node has at the start of `year`.
    async fn retract_node(&self, node: NodeId, episode: EpisodeId, year: i16) {
        let version = self
            .caller()
            .read_node(self.tenant, node, AsOf::current(at(year)))
            .await
            .unwrap()
            .unwrap()
            .id;
        self.caller()
            .retract_node_version(self.tenant, node, &Retraction { episode, version })
            .await
            .unwrap();
    }

    /// States that the `side` of the Version the Node has at the start of
    /// `year` is the start of `bound`.
    async fn state_node_bound(
        &self,
        node: NodeId,
        episode: EpisodeId,
        year: i16,
        side: BoundSide,
        bound: i16,
    ) {
        let version = self
            .caller()
            .read_node(self.tenant, node, AsOf::current(at(year)))
            .await
            .unwrap()
            .unwrap()
            .id;
        self.caller()
            .state_bound(
                self.tenant,
                node,
                &BoundStatement {
                    episode,
                    version,
                    side,
                    bound: Bound::At(at(bound)),
                },
            )
            .await
            .unwrap();
    }

    /// An End of validity of the Node at the start of `year`.
    async fn end_node(&self, node: NodeId, episode: EpisodeId, year: i16) {
        self.caller()
            .end_node_validity(
                self.tenant,
                node,
                &EndOfValidity {
                    episode,
                    at: Bound::At(at(year)),
                },
            )
            .await
            .unwrap();
    }

    /// The Retractions of a Node, as the Episode that made each and the
    /// Valid time it lists.
    async fn retractions(&self, node: NodeId) -> Vec<(EpisodeId, ValidTime)> {
        self.caller()
            .list_node_statements(self.tenant, node)
            .await
            .unwrap()
            .into_iter()
            .filter(|s| s.kind == StatementKind::Retraction)
            .map(|s| (s.episode, s.valid_time))
            .collect()
    }

    /// An End of validity of the Edge at the start of `year`.
    async fn end_edge(&self, edge: EdgeId, episode: EpisodeId, year: i16) {
        self.caller()
            .end_edge_validity(
                self.tenant,
                edge,
                &EndOfValidity {
                    episode,
                    at: Bound::At(at(year)),
                },
            )
            .await
            .unwrap();
    }

    /// The `name` a Node reads as at the start of each of `years`.
    async fn names(&self, node: NodeId, years: &[i16]) -> Vec<(i16, Option<Value>)> {
        let mut out = Vec::new();
        for &y in years {
            let read = self
                .caller()
                .read_node(self.tenant, node, AsOf::current(at(y)))
                .await
                .unwrap();
            out.push((y, read.map(|v| v.values["name"].clone())));
        }
        out
    }

    /// The End of validity statements of an Edge, in order, as the Episode
    /// that made each and the end it lists.
    async fn endings(&self, edge: EdgeId) -> Vec<(EpisodeId, Bound)> {
        self.caller()
            .list_edge_statements(self.tenant, edge)
            .await
            .unwrap()
            .into_iter()
            .filter(|s| s.kind == StatementKind::EndOfValidity)
            .map(|s| (s.episode, s.valid_time.to))
            .collect()
    }

    /// Edge `edge` is written by `e0` over 2019 to 2025. Episode `e1` ends it
    /// at 2023 and then Episode `e2` ends it at 2021, so the Version `e2`
    /// ends stops at 2023, where `e1` stated it. Last, Episode `e3`, whose
    /// Reference time is before the others, writes "left" over 2022 to 2030:
    /// the Version ends hide it until 2025, and then it holds.
    async fn two_endings(&self) -> (EdgeId, [EpisodeId; 4]) {
        self.two_endings_to(Bound::At(at(2025))).await
    }

    /// As [`World::two_endings`], with the end `e0` states for the Edge.
    async fn two_endings_to(&self, to: Bound) -> (EdgeId, [EpisodeId; 4]) {
        let e0 = self.episode(2016, 0).await;
        let e1 = self.episode(2022, 0).await;
        let e2 = self.episode(2021, 0).await;
        let e3 = self.episode(2018, 0).await;
        let vt = ValidTime {
            from: Bound::At(at(2019)),
            to,
        };
        let edge = self.edge(e0, vt).await;
        self.end_edge(edge, e1, 2023).await;
        self.end_edge(edge, e2, 2021).await;
        self.caller()
            .write_edge(
                self.tenant,
                edge,
                &Patch::new(e3, span(Some(2022), Some(2030)), verb("left")),
            )
            .await
            .unwrap();
        (edge, [e0, e1, e2, e3])
    }
}

/// The refusal a call got, as the message of its error.
fn refusal(result: Result<(), tokio_postgres::Error>) -> String {
    let err = result.unwrap_err();
    assert_eq!(err.code().map(|c| c.code()), Some("9GW01"), "{err:?}");
    err.as_db_error().unwrap().message().to_owned()
}

#[tokio::test]
async fn an_erasure_of_the_episode_that_stated_the_start_leaves_the_start_unknown() {
    let w = World::new().await;
    let (e1, e2) = (w.episode(2019, 0).await, w.episode(2020, 0).await);
    let edge = w.edge(e1, span(Some(2019), None)).await;
    w.repeat(edge, e2, 2020).await;
    // Both Episodes stand, so the start is what Episode 1 stated.
    assert_eq!(w.holds(edge, &YEARS).await, [2020, 2021, 2023, 2024, 2030]);
    assert_eq!(w.start(edge, 2020).await, Bound::At(at(2019)));
    assert_eq!(w.borrowed().await, [(e1, "from".to_owned())]);

    w.erase(e1).await;
    assert_eq!(w.holds(edge, &YEARS).await, YEARS);
    assert_eq!(w.start(edge, 2020).await, Bound::Unknown);
    assert_eq!(w.rows_holding(2019).await, 0);
    assert_eq!(w.borrowed().await, []);
}

#[tokio::test]
async fn a_retract_episode_of_the_supplier_does_the_same() {
    let w = World::new().await;
    let (e1, e2) = (w.episode(2019, 0).await, w.episode(2020, 0).await);
    let edge = w.edge(e1, span(Some(2019), None)).await;
    w.repeat(edge, e2, 2020).await;
    assert_eq!(w.start(edge, 2020).await, Bound::At(at(2019)));
    w.caller().retract_episode(w.tenant, e1).await.unwrap();
    assert_eq!(w.start(edge, 2020).await, Bound::Unknown);
    assert_eq!(w.holds(edge, &YEARS).await, YEARS);
    // An Erasure of the repeating Episode then takes the retracted
    // supplier's borrowed bound with it.
    w.erase(e2).await;
    assert!(w.borrowed().await.is_empty());
}

#[tokio::test]
async fn the_end_is_borrowed_the_same_way_and_keeps_its_precision() {
    let w = World::new().await;
    let (e1, e2) = (w.episode(2019, 0).await, w.episode(2020, 0).await);
    let edge = w
        .edge(
            e1,
            ValidTime {
                from: year(2019),
                to: year(2025),
            },
        )
        .await;
    w.repeat(edge, e2, 2020).await;
    assert_eq!(
        w.valid_time(edge, 2020).await,
        ValidTime {
            from: year(2019),
            to: year(2025)
        }
    );
    w.erase(e1).await;
    assert_eq!(w.valid_time(edge, 2020).await, ValidTime::UNKNOWN);
}

/// While every Episode stands a borrow reads as copying the Version's Valid
/// time into the repeat does.
#[tokio::test]
async fn while_every_episode_stands_a_borrow_reads_as_a_copy() {
    let w = World::new().await;
    let (e1, e2, e3) = (
        w.episode(2019, 0).await,
        w.episode(2020, 0).await,
        w.episode(2021, 0).await,
    );
    let vt = ValidTime {
        from: year(2019),
        to: Bound::At(at(2025)),
    };
    let (copied, borrowed) = (w.edge(e1, vt).await, w.edge(e1, vt).await);
    let held = w.read(copied, 2020).await.unwrap();
    w.caller()
        .write_edge(
            w.tenant,
            copied,
            &Patch::new(e2, held.valid_time, verb("works at")),
        )
        .await
        .unwrap();
    w.repeat(borrowed, e3, 2020).await;
    for y in YEARS {
        let (a, b) = (w.read(copied, y).await, w.read(borrowed, y).await);
        assert_eq!(
            a.map(|v| (v.valid_time, v.values, v.uncertain)),
            b.map(|v| (v.valid_time, v.values, v.uncertain)),
            "{y}"
        );
    }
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
    // Episode 3 states the same start.
    w.caller()
        .write_edge(
            w.tenant,
            edge,
            &Patch::new(e3, span(Some(2019), None), Map::new()),
        )
        .await
        .unwrap();
    w.repeat(edge, e2, 2020).await;
    // One borrowed bound for each of the two Episodes.
    assert_eq!(
        w.borrowed().await,
        [(e1, "from".to_owned()), (e3, "from".to_owned())]
    );
    w.erase(e1).await;
    assert_eq!(w.start(edge, 2020).await, Bound::At(at(2019)));
    w.erase(e3).await;
    assert_eq!(w.start(edge, 2020).await, Bound::Unknown);
    assert_eq!(w.rows_holding(2019).await, 0);
}

#[tokio::test]
async fn a_real_bound_statement_moves_the_bound_and_outlasts_the_supplier() {
    let w = World::new().await;
    let (e1, e2, e3) = (
        w.episode(2019, 0).await,
        w.episode(2020, 0).await,
        w.episode(2023, 0).await,
    );
    let edge = w.edge(e1, span(Some(2019), None)).await;
    w.repeat(edge, e2, 2020).await;
    let version = w.version(edge, 2023).await;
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
    // Without the statement the borrowed bound is gone with its supplier.
    w.erase(e3).await;
    assert_eq!(w.start(edge, 2023).await, Bound::Unknown);
}

#[tokio::test]
async fn a_real_statement_of_a_lower_authority_still_beats_the_borrowed_bound() {
    let w = World::new().await;
    w.latest_wins_kind().await;
    let (e1, e2, e3) = (
        w.episode(2019, 3).await,
        w.episode(2020, 3).await,
        w.episode(2023, 0).await,
    );
    let edge = w.edge_of("employs", e1, span(Some(2019), None)).await;
    w.repeat(edge, e2, 2020).await;
    let version = w.version(edge, 2023).await;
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
    assert_eq!(w.start(edge, 2023).await, Bound::At(at(2021)));
}

#[tokio::test]
async fn a_ranked_kind_never_holds_a_borrowed_bound() {
    let w = World::new().await;
    w.ranked_kind().await;
    // The repeating Episode outranks the one that stated the start, so a
    // ranked merge would hold a bound statement of the lower one.
    let (e1, e2, e3) = (
        w.episode(2019, 0).await,
        w.episode(2020, 5).await,
        w.episode(2022, 9).await,
    );
    let edge = w.edge_of("employs", e1, span(Some(2019), None)).await;
    w.repeat(edge, e2, 2020).await;
    assert_eq!(w.start(edge, 2020).await, Bound::At(at(2019)));
    // A statement of an end recomputes the Edge over all time, so the merge
    // judges the borrowed bound again. The write itself recomputes only the
    // Valid time the borrow leaves.
    let version = w.version(edge, 2020).await;
    w.caller()
        .state_edge_bound(
            w.tenant,
            edge,
            &BoundStatement {
                episode: e3,
                version,
                side: BoundSide::End,
                bound: Bound::At(at(2025)),
            },
        )
        .await
        .unwrap();
    assert_eq!(w.valid_time(edge, 2020).await, span(Some(2019), Some(2025)));
    w.erase(e1).await;
    assert_eq!(w.valid_time(edge, 2020).await, span(None, Some(2025)));
}

#[tokio::test]
async fn a_bound_the_repeating_episode_states_itself_is_its_own() {
    let w = World::new().await;
    let (e1, e2) = (w.episode(2019, 0).await, w.episode(2020, 0).await);
    let edge = w.edge(e1, span(Some(2019), None)).await;
    let v = w.version(edge, 2020).await;
    // Episode 2 also says "since 2019" and borrows only the end.
    w.borrowing(edge, e2, (Some(2019), None), json!({ "to": side(v, "to") }))
        .await
        .unwrap();
    assert!(w.borrowed().await.is_empty());
    w.erase(e1).await;
    assert_eq!(w.start(edge, 2020).await, Bound::At(at(2019)));
}

#[tokio::test]
async fn a_side_the_call_states_is_not_borrowed_even_when_the_borrow_names_it() {
    let w = World::new().await;
    let (e1, e2) = (w.episode(2019, 0).await, w.episode(2020, 0).await);
    let edge = w.edge(e1, span(Some(2019), None)).await;
    let v = w.version(edge, 2020).await;
    // Episode 2 states a start of its own, 2021, and names the Version's.
    w.borrowing(
        edge,
        e2,
        (Some(2021), None),
        json!({ "from": side(v, "from") }),
    )
    .await
    .unwrap();
    assert!(w.borrowed().await.is_empty());
    assert_eq!(w.start(edge, 2023).await, Bound::At(at(2019)));
    w.erase(e1).await;
    assert_eq!(w.start(edge, 2023).await, Bound::At(at(2021)));
}

#[tokio::test]
async fn an_unknown_bound_leaves_nothing_to_borrow() {
    let w = World::new().await;
    let (e1, e2) = (w.episode(2019, 0).await, w.episode(2020, 0).await);
    let edge = w.edge(e1, span(None, Some(2025))).await;
    w.repeat(edge, e2, 2020).await;
    assert_eq!(w.borrowed().await, [(e1, "to".to_owned())]);
    assert_eq!(w.valid_time(edge, 2020).await, span(None, Some(2025)));
}

/// An unknown bound leaves nothing to borrow on the other side too: an end
/// taken from an unknown start, and a start taken from an unknown end.
#[tokio::test]
async fn an_unknown_bound_leaves_nothing_to_borrow_on_the_other_side() {
    let w = World::new().await;
    let (e1, e2) = (w.episode(2019, 0).await, w.episode(2020, 0).await);
    let no_start = w.edge(e1, span(None, Some(2025))).await;
    let no_end = w.edge(e1, span(Some(2027), None)).await;
    let (s, e) = (
        w.version(no_start, 2020).await,
        w.version(no_end, 2030).await,
    );

    let older = w.edge(e2, span(Some(2016), Some(2017))).await;
    w.borrowing(
        older,
        e2,
        (Some(2016), None),
        json!({ "to": side(s, "from") }),
    )
    .await
    .unwrap();
    assert_eq!(w.valid_time(older, 2020).await, span(Some(2016), None));

    let newer = w.edge(e2, span(Some(2026), Some(2030))).await;
    w.borrowing(
        newer,
        e2,
        (None, Some(2030)),
        json!({ "from": side(e, "to") }),
    )
    .await
    .unwrap();
    assert_eq!(w.valid_time(newer, 2020).await, span(None, Some(2030)));
    assert!(w.borrowed().await.is_empty());
}

/// A bound a Version holds can be an older Edge's end, taken from where
/// another Edge's Version starts.
#[tokio::test]
async fn a_bound_is_borrowed_from_a_version_of_another_edge() {
    let w = World::new().await;
    let (e1, e2) = (w.episode(2019, 0).await, w.episode(2020, 0).await);
    let newer = w.edge(e1, span(Some(2019), None)).await;
    let older = w.edge(e2, span(Some(2016), Some(2017))).await;
    let v = w.version(newer, 2020).await;
    w.borrowing(
        older,
        e2,
        (Some(2016), None),
        json!({ "to": side(v, "from") }),
    )
    .await
    .unwrap();
    assert_eq!(w.holds(older, &YEARS).await, [2016, 2018]);
    w.erase(e1).await;
    assert_eq!(w.holds(older, &YEARS).await, YEARS);
    assert_eq!(w.rows_holding(2019).await, 0);
}

#[tokio::test]
async fn a_call_that_names_no_side_of_a_current_version_is_refused() {
    let w = World::new().await;
    let (e1, e2) = (w.episode(2019, 0).await, w.episode(2020, 0).await);
    let edge = w.edge(e1, span(Some(2019), Some(2025))).await;
    let v = w.version(edge, 2020).await;
    let unknown = VersionId(uuid::Uuid::new_v4());
    for (borrow, why) in [
        (json!({ "to": side(v, "end") }), "a bad side"),
        (
            json!({ "to": side(v, "start") }),
            "a side that is not a bound",
        ),
        (json!({ "to": { "version": v.0.to_string() } }), "no side"),
        (json!({ "to": { "side": "to" } }), "no Version"),
        (json!({ "to": side(unknown, "to") }), "no such Version"),
        (
            json!({ "to": { "version": "not an id", "side": "to" } }),
            "no Version id",
        ),
        (json!({ "sideways": side(v, "to") }), "an unknown bound"),
        (json!({}), "nothing"),
        (json!(null), "null"),
        (json!([side(v, "to")]), "a list"),
    ] {
        let message = refusal(w.borrowing(edge, e2, (None, None), borrow).await);
        assert!(message.contains("a borrowed bound"), "{why}: {message}");
    }
    assert_eq!(w.holds(edge, &YEARS).await, [2020, 2021, 2023, 2024]);
    assert!(w.borrowed().await.is_empty());
}

#[tokio::test]
async fn a_version_that_is_no_longer_current_is_refused() {
    let w = World::new().await;
    let (e1, e2, e3) = (
        w.episode(2019, 0).await,
        w.episode(2020, 0).await,
        w.episode(2021, 0).await,
    );
    let edge = w.edge(e1, span(Some(2019), None)).await;
    let before = w.version(edge, 2020).await;
    // A later write closes the Version and opens another.
    w.caller()
        .write_edge(
            w.tenant,
            edge,
            &Patch::new(e3, span(Some(2019), None), verb("leads")),
        )
        .await
        .unwrap();
    assert_ne!(w.version(edge, 2020).await, before);
    for borrow in [
        json!({ "from": side(before, "from") }),
        json!({ "to": side(before, "to") }),
    ] {
        let message = refusal(w.borrowing(edge, e2, (None, None), borrow).await);
        assert!(message.contains("current Version"), "{message}");
    }
}

#[tokio::test]
async fn a_version_whose_bound_no_episode_states_is_refused() {
    let w = World::new().await;
    let (e1, e2) = (w.episode(2019, 0).await, w.episode(2020, 0).await);
    let edge = w.edge(e1, span(Some(2019), None)).await;
    let v = w.version(edge, 2020).await;
    // A Version that says 2018 where every Contribution says 2019.
    let admin = w.db.admin().await;
    admin
        .batch_execute("set session_replication_role = replica")
        .await
        .unwrap();
    admin
        .query_typed(
            "update gnomon.version set valid_from = $1::timestamptz where id = $2",
            &[(&at(2018).to_string(), Type::TEXT), (&v.0, Type::UUID)],
        )
        .await
        .unwrap();
    let message = refusal(
        w.borrowing(edge, e2, (None, None), json!({ "from": side(v, "from") }))
            .await,
    );
    assert!(message.contains("no Episode states"), "{message}");
    assert!(w.borrowed().await.is_empty());
}

#[tokio::test]
async fn a_call_that_leaves_an_empty_valid_time_is_refused() {
    let w = World::new().await;
    let (e1, e2, e3) = (
        w.episode(2019, 0).await,
        w.episode(2020, 0).await,
        w.episode(2021, 0).await,
    );
    let edge = w.edge(e1, span(Some(2019), Some(2021))).await;
    let v = w.version(edge, 2020).await;
    // A start of 2022 stated, and the end of 2021 borrowed.
    let message = refusal(
        w.borrowing(edge, e2, (Some(2022), None), json!({ "to": side(v, "to") }))
            .await,
    );
    assert!(message.contains("is empty"), "{message}");
    // The end of 2021 stated, and the start of 2019 borrowed from a Version
    // that starts later.
    let later = w.edge(e3, span(Some(2024), None)).await;
    let l = w.version(later, 2030).await;
    let message = refusal(
        w.borrowing(
            edge,
            e2,
            (None, Some(2021)),
            json!({ "from": side(l, "from") }),
        )
        .await,
    );
    assert!(message.contains("is empty"), "{message}");
    // Both borrowed: the start of 2024 and the end of 2021.
    let message = refusal(
        w.borrowing(
            edge,
            e2,
            (None, None),
            json!({ "from": side(l, "from"), "to": side(v, "to") }),
        )
        .await,
    );
    assert!(message.contains("is empty"), "{message}");
    // The start of 2019 borrowed and an end of 2019 stated leave no time.
    let message = refusal(
        w.borrowing(
            edge,
            e2,
            (None, Some(2019)),
            json!({ "from": side(v, "from") }),
        )
        .await,
    );
    assert!(message.contains("is empty"), "{message}");
    assert_eq!(w.holds(edge, &YEARS).await, [2020]);
    assert!(w.borrowed().await.is_empty());
}

/// One more supplier of a bound is not judged again (#626), and no other
/// borrowed bound is taken for one: neither the other side of the same
/// Contribution at the instant, nor the instant on another Contribution. Each
/// would leave no time, and is refused.
#[tokio::test]
async fn a_borrow_at_an_instant_borrowed_elsewhere_is_still_judged() {
    let w = World::new().await;
    let (e1, e2, e3) = (
        w.episode(2019, 0).await,
        w.episode(2020, 0).await,
        w.episode(2021, 0).await,
    );
    let edge = w.edge(e1, span(Some(2019), Some(2021))).await;
    let v = w.version(edge, 2020).await;
    // The start and the end of one write, both borrowed from the start.
    let message = refusal(
        w.borrowing(
            edge,
            e2,
            (None, None),
            json!({ "from": side(v, "from"), "to": side(v, "from") }),
        )
        .await,
    );
    assert!(message.contains("is empty"), "{message}");
    // A repeat borrows the start. Another write then states an end at that
    // instant and borrows its start there too.
    w.repeat(edge, e2, 2020).await;
    let v = w.version(edge, 2020).await;
    let message = refusal(
        w.borrowing(
            edge,
            e3,
            (None, Some(2019)),
            json!({ "from": side(v, "from") }),
        )
        .await,
    );
    assert!(message.contains("is empty"), "{message}");
}

fn day(y: i16) -> Bound {
    Bound::Period {
        at: at(y),
        precision: Precision::Day,
    }
}

/// The Episodes that supplied a bound are those that state the instant now.
/// An Episode whose statement of another instant was overtaken, one whose own
/// bound a later statement moved, and those that stated the instant for
/// another Edge supply nothing.
#[tokio::test]
async fn only_the_episodes_that_state_the_instant_of_this_version_supply_it() {
    let w = World::new().await;
    let (e1, e2, e3, e4, e5, e6) = (
        w.episode(2018, 0).await,
        w.episode(2020, 0).await,
        w.episode(2019, 0).await,
        w.episode(2017, 0).await,
        w.episode(2019, 0).await,
        w.episode(2019, 0).await,
    );
    // Episode 1 states 2018, Episode 4 then 2017 and Episode 3 then 2019.
    let edge = w.edge(e1, span(Some(2018), None)).await;
    w.state(edge, e4, BoundSide::Start, Bound::At(at(2017)))
        .await;
    w.state(edge, e3, BoundSide::Start, Bound::At(at(2019)))
        .await;
    assert_eq!(w.start(edge, 2020).await, Bound::At(at(2019)));
    // Another Edge starts in 2019 by Episode 5's own statement, and by
    // Episode 6's moved statement.
    let other = w.edge(e5, span(Some(2019), None)).await;
    let moved = w.edge(e5, span(Some(2018), None)).await;
    w.state(moved, e6, BoundSide::Start, Bound::At(at(2019)))
        .await;
    assert_eq!(w.start(other, 2020).await, Bound::At(at(2019)));
    assert_eq!(w.start(moved, 2020).await, Bound::At(at(2019)));
    w.repeat(edge, e2, 2020).await;
    assert_eq!(w.borrowed().await, [(e3, "from".to_owned())]);
}

/// An Episode that stated the instant, whose own bound a later statement
/// moved, no longer states it.
#[tokio::test]
async fn an_episode_whose_own_bound_a_statement_moved_is_no_supplier() {
    let w = World::new().await;
    let (e1, e2, e3, e5) = (
        w.episode(2019, 0).await,
        w.episode(2022, 0).await,
        w.episode(2021, 0).await,
        w.episode(2020, 0).await,
    );
    let edge = w.edge(e1, span(Some(2019), None)).await;
    // Episode 3 moves Episode 1's start to 2020, and Episode 5 states 2019.
    w.state(edge, e3, BoundSide::Start, Bound::At(at(2020)))
        .await;
    assert_eq!(w.start(edge, 2021).await, Bound::At(at(2020)));
    w.caller()
        .write_edge(
            w.tenant,
            edge,
            &Patch::new(e5, span(Some(2019), None), verb("works at")),
        )
        .await
        .unwrap();
    assert_eq!(w.start(edge, 2021).await, Bound::At(at(2019)));
    w.repeat(edge, e2, 2021).await;
    assert_eq!(w.borrowed().await, [(e5, "from".to_owned())]);
}

/// A statement a later statement moved supplies nothing, even where another
/// Contribution of the Version has that instant (#630). Episode 1 moves
/// Episode 0's start to 2019 and Episode 2 then to 2021. Episode 3 states
/// 2019 to 2021, so the Version starts in 2019 again by Episode 3's own bound
/// alone, and a repeat borrows from Episode 3 only.
#[tokio::test]
async fn a_moved_statement_on_another_contribution_is_no_supplier() {
    let w = World::new().await;
    let (e0, e1, e2, e3, e4) = (
        w.episode(2020, 0).await,
        w.episode(2021, 0).await,
        w.episode(2022, 0).await,
        w.episode(2023, 0).await,
        w.episode(2024, 0).await,
    );
    let edge = w.edge(e0, span(Some(2020), None)).await;
    w.state(edge, e1, BoundSide::Start, Bound::At(at(2019)))
        .await;
    w.state(edge, e2, BoundSide::Start, Bound::At(at(2021)))
        .await;
    w.caller()
        .write_edge(
            w.tenant,
            edge,
            &Patch::new(e3, span(Some(2019), Some(2021)), verb("works at")),
        )
        .await
        .unwrap();
    assert_eq!(w.start(edge, 2022).await, Bound::At(at(2019)));
    w.repeat(edge, e4, 2022).await;
    assert_eq!(w.borrowed().await, [(e3, "from".to_owned())]);
}

#[tokio::test]
async fn a_statement_a_ranked_merge_holds_does_not_make_its_episode_a_supplier() {
    let w = World::new().await;
    w.ranked_kind().await;
    let (e1, e2, e3) = (
        w.episode(2019, 5).await,
        w.episode(2020, 5).await,
        w.episode(2021, 0).await,
    );
    let edge = w
        .edge_of(
            "employs",
            e1,
            ValidTime {
                from: year(2019),
                to: Bound::Unknown,
            },
        )
        .await;
    // Episode 3 ranks below Episode 1, so the merge holds its finer start.
    w.state(edge, e3, BoundSide::Start, day(2019)).await;
    assert_eq!(w.valid_time(edge, 2020).await.from, year(2019));
    w.repeat(edge, e2, 2020).await;
    assert_eq!(
        w.borrowed_precisions("from").await,
        [(e1, "year".to_owned())]
    );
}

#[tokio::test]
async fn an_episode_retracted_before_the_borrow_is_no_supplier() {
    let w = World::new().await;
    let (e1, e2, e3, e4) = (
        w.episode(2019, 0).await,
        w.episode(2020, 0).await,
        w.episode(2021, 0).await,
        w.episode(2022, 0).await,
    );
    let edge = w
        .edge(
            e1,
            ValidTime {
                from: year(2019),
                to: Bound::Unknown,
            },
        )
        .await;
    // Episode 3 states the same start, and Episode 4 a finer one.
    w.caller()
        .write_edge(
            w.tenant,
            edge,
            &Patch::new(
                e3,
                ValidTime {
                    from: year(2019),
                    to: Bound::Unknown,
                },
                Map::new(),
            ),
        )
        .await
        .unwrap();
    w.state(edge, e4, BoundSide::Start, day(2019)).await;
    w.caller().retract_episode(w.tenant, e3).await.unwrap();
    w.caller().retract_episode(w.tenant, e4).await.unwrap();
    assert_eq!(w.valid_time(edge, 2020).await.from, year(2019));
    w.repeat(edge, e2, 2020).await;
    assert_eq!(
        w.borrowed_precisions("from").await,
        [(e1, "year".to_owned())]
    );
}

/// Everything one transaction wrote counts, as the Pipeline's repeat of an
/// Edge it has just written needs, and an Episode it retracted does not.
#[tokio::test]
async fn what_the_same_transaction_wrote_supplies_and_what_it_retracted_does_not() {
    let w = World::new().await;
    let (e0, e1, e2, e3, e4, e6, e7) = (
        w.episode(2000, 0).await,
        w.episode(2019, 0).await,
        w.episode(2020, 0).await,
        w.episode(2021, 0).await,
        w.episode(2022, 0).await,
        w.episode(2023, 0).await,
        w.episode(2024, 0).await,
    );
    let edge = w.edge(e0, span(Some(2000), Some(2010))).await;
    let from_2019 = ValidTime {
        from: year(2019),
        to: Bound::Unknown,
    };
    // Episodes 1 and 4 state the start before the transaction, and Episode 6
    // states it finer, as a month.
    for e in [e1, e4] {
        w.caller()
            .write_edge(w.tenant, edge, &Patch::new(e, from_2019, Map::new()))
            .await
            .unwrap();
    }
    w.state(
        edge,
        e6,
        BoundSide::Start,
        Bound::Period {
            at: at(2019),
            precision: Precision::Month,
        },
    )
    .await;
    let t = w.tenant.0;
    let current = format!(
        "select id from gnomon.version where edge_id = '{}' and recorded_to = 'infinity'
         and valid_from = '2019-01-01Z'",
        edge.0
    );
    // In one transaction Episode 7 states it, Episodes 4 and 6 are retracted,
    // Episode 3 states it finer, as a day, and Episode 2 repeats the Edge.
    w.raw.batch_execute("begin").await.unwrap();
    let steps = [
        format!(
            "select gnomon.write_edge('{t}', '{}', '{}', '2019-01-01Z', 'year', null, null, null, null)",
            edge.0, e7.0
        ),
        format!("select gnomon.retract_episode('{t}', '{}')", e4.0),
        format!("select gnomon.retract_episode('{t}', '{}')", e6.0),
    ];
    for sql in steps {
        w.raw.batch_execute(&sql).await.unwrap();
    }
    let version: uuid::Uuid = w.raw.query_one(&current, &[]).await.unwrap().get(0);
    w.raw
        .batch_execute(&format!(
            "select gnomon.state_edge_bound('{t}', '{}', '{}', '{version}', 'from', \
             '2019-01-01Z', 'day')",
            edge.0, e3.0
        ))
        .await
        .unwrap();
    let version: uuid::Uuid = w.raw.query_one(&current, &[]).await.unwrap().get(0);
    w.raw
        .batch_execute(&format!(
            "select gnomon.write_edge_borrowing('{t}', '{}', '{}', null, null, null, null,
             '{{\"verb\": \"works at\"}}', null,
             '{{\"from\": {{\"version\": \"{version}\", \"side\": \"from\"}}}}')",
            edge.0, e2.0
        ))
        .await
        .unwrap();
    w.raw.batch_execute("commit").await.unwrap();
    assert_eq!(
        w.borrowed_precisions("from").await,
        [
            (e1, "year".to_owned()),
            (e3, "day".to_owned()),
            (e7, "year".to_owned())
        ]
    );
}

/// A borrowed bound sits on the repeating Episode's Contributions and belongs
/// to the supplier. Erasing either Episode first, and then the other, leaves
/// nothing of the bound.
#[tokio::test]
async fn erasing_the_repeating_episode_before_or_after_the_supplier_leaves_nothing() {
    let w = World::new().await;
    let (e1, e2, e3, e4) = (
        w.episode(2019, 0).await,
        w.episode(2020, 0).await,
        w.episode(2018, 0).await,
        w.episode(2020, 0).await,
    );
    let supplier_first = w.edge(e1, span(Some(2019), None)).await;
    w.repeat(supplier_first, e2, 2020).await;
    let repeat_first = w.edge(e3, span(Some(2018), None)).await;
    w.repeat(repeat_first, e4, 2020).await;
    assert_eq!(
        w.borrowed().await,
        [(e1, "from".to_owned()), (e3, "from".to_owned())]
    );

    w.erase(e1).await;
    assert_eq!(w.start(supplier_first, 2020).await, Bound::Unknown);
    w.erase(e2).await;
    assert_eq!(w.rows_holding(2019).await, 0);

    // The Episode that stated the start keeps it, now with no borrowed row.
    w.erase(e4).await;
    assert_eq!(w.start(repeat_first, 2020).await, Bound::At(at(2018)));
    assert!(w.borrowed().await.is_empty());
    w.erase(e3).await;
    assert_eq!(w.rows_holding(2018).await, 0);
}

/// Retract Episode of the repeating Episode leaves the supplier's own bound,
/// and then of the supplier leaves the Edge holding nowhere.
#[tokio::test]
async fn a_retract_episode_of_the_repeating_episode_leaves_the_suppliers_own_bound() {
    let w = World::new().await;
    let (e1, e2) = (w.episode(2019, 0).await, w.episode(2020, 0).await);
    let edge = w.edge(e1, span(Some(2019), None)).await;
    w.repeat(edge, e2, 2020).await;
    w.caller().retract_episode(w.tenant, e2).await.unwrap();
    assert_eq!(w.start(edge, 2020).await, Bound::At(at(2019)));
    w.caller().retract_episode(w.tenant, e1).await.unwrap();
    assert!(w.holds(edge, &YEARS).await.is_empty());
}

/// Erase Edge and Erase Scope erase the supplier's and the repeating
/// Episode's rows together, the borrowed bounds with them.
#[tokio::test]
async fn erase_edge_and_erase_scope_take_the_borrowed_bounds_with_them() {
    let w = World::new().await;
    let (e1, e2) = (w.episode(2019, 0).await, w.episode(2020, 0).await);
    let edge = w.edge(e1, span(Some(2019), None)).await;
    w.repeat(edge, e2, 2020).await;
    w.caller().erase_edge(w.tenant, edge).await.unwrap();
    assert!(w.borrowed().await.is_empty());
    assert_eq!(w.rows_holding(2019).await, 0);

    let edge = w.edge(e1, span(Some(2018), None)).await;
    w.repeat(edge, e2, 2020).await;
    assert_eq!(w.borrowed().await, [(e1, "from".to_owned())]);
    w.caller()
        .erase_scope(w.tenant, &Scope::new(SCOPE))
        .await
        .unwrap();
    assert!(w.borrowed().await.is_empty());
    assert_eq!(w.rows_holding(2018).await, 0);
}

/// A repeat of a repeat borrows from the Episode that stated the instant,
/// not from the first repeat's Episode, which never stated it.
#[tokio::test]
async fn a_repeat_of_a_repeat_borrows_from_the_episode_that_stated_the_instant() {
    let w = World::new().await;
    let (e1, e2, e3) = (
        w.episode(2019, 0).await,
        w.episode(2020, 0).await,
        w.episode(2021, 0).await,
    );
    let edge = w.edge(e1, span(Some(2019), None)).await;
    w.repeat(edge, e2, 2020).await;
    w.repeat(edge, e3, 2020).await;
    assert_eq!(w.borrowed().await, [(e1, "from".to_owned())]);
    w.erase(e1).await;
    assert_eq!(w.start(edge, 2020).await, Bound::Unknown);
    assert_eq!(w.rows_holding(2019).await, 0);
}

/// Under ranked merge a borrowed bound counts for the repeat's
/// Contributions whatever the Authority of the Episode it belongs to, so a
/// repeat of that repeat finds its supplier through it. The first bound here
/// came from another Edge, so its supplier has no Contribution on this one.
#[tokio::test]
async fn a_ranked_repeat_of_a_repeat_finds_the_supplier_through_the_borrowed_bound() {
    let w = World::new().await;
    w.ranked_kind().await;
    let (e0, e1, e2, e3) = (
        w.episode(2000, 0).await,
        w.episode(2019, 0).await,
        w.episode(2020, 5).await,
        w.episode(2021, 0).await,
    );
    let source = w.edge_of("employs", e1, span(Some(2019), None)).await;
    let edge = w.edge_of("employs", e0, span(Some(2000), Some(2001))).await;
    // Episode 2 outranks Episode 1 and takes its start from the other Edge.
    let v = w.version(source, 2020).await;
    w.borrowing(edge, e2, (None, None), json!({ "from": side(v, "from") }))
        .await
        .unwrap();
    assert_eq!(w.start(edge, 2020).await, Bound::At(at(2019)));
    w.repeat(edge, e3, 2020).await;
    assert_eq!(w.borrowed().await, [(e1, "from".to_owned())]);
    w.erase(e1).await;
    assert_eq!(w.start(edge, 2020).await, Bound::Unknown);
    assert_eq!(w.rows_holding(2019).await, 0);
}

/// A borrow takes the finest precision any supplier stated the instant in, on
/// either side of it. A read shows the precision of what starts there. So a
/// repeat can make a read finer than a copy of the start would: `e1` states
/// 2019 as a year, and an older value ends there at an instant. ADR-0058
/// records this as open.
#[tokio::test]
async fn a_repeat_shows_the_finest_precision_of_either_side_of_the_instant() {
    let w = World::new().await;
    let e0 = w.episode(2010, 0).await;
    let e1 = w.episode(2019, 0).await;
    let e2 = w.episode(2020, 0).await;
    let edge = w.edge(e0, span(Some(2015), Some(2019))).await;
    let patch = Patch::new(e1, ValidTime::since_bound(year(2019)), verb("left"));
    w.caller().write_edge(w.tenant, edge, &patch).await.unwrap();
    assert_eq!(w.start(edge, 2020).await, year(2019));

    let v = w.version(edge, 2020).await;
    w.raw
        .query_typed(
            "select from gnomon.write_edge_borrowing($1, $2, $3, null, null, null, null,
                 '{\"verb\": \"left\"}', null, $4)",
            &[
                (&w.tenant.0, Type::UUID),
                (&edge.0, Type::UUID),
                (&e2.0, Type::UUID),
                (&json!({ "from": side(v, "from") }), Type::JSONB),
            ],
        )
        .await
        .unwrap();

    assert_eq!(w.start(edge, 2020).await, Bound::At(at(2019)));
}

/// The other Scope the tests below write a Version in.
const OTHER: &str = "billing";

/// A current Version of an Edge in another Scope, which the Tenant's worker
/// of that Scope wrote.
async fn a_version_of_another_scope(w: &World) -> VersionId {
    let elsewhere = w.store.as_worker(w.tenant, Scope::new(OTHER), None);
    let e3 = elsewhere
        .record_episode(&NewEpisode {
            tenant: Some(w.tenant),
            scope: Scope::new(OTHER),
            content: "an Episode of another Scope".into(),
            reference_time: at(2017),
            authority: Some(0),
        })
        .await
        .unwrap();
    let mut ends = Vec::new();
    for _ in 0..2 {
        let mut values = Map::new();
        values.insert("name".into(), json!("someone"));
        let (node, ..) = elsewhere
            .create_node(
                &NewNode {
                    tenant: Some(w.tenant),
                    scope: Scope::new(OTHER),
                    kind: ROOT_NODE_KIND.into(),
                },
                &Patch::new(e3, ValidTime::UNKNOWN, values),
            )
            .await
            .unwrap();
        ends.push(node);
    }
    let (there, ..) = elsewhere
        .create_edge(
            &NewEdge {
                tenant: Some(w.tenant),
                scope: Scope::new(OTHER),
                kind: ROOT_EDGE_KIND.into(),
                source: ends[0],
                target: ends[1],
            },
            &Patch::new(e3, span(Some(2017), None), verb("works at")),
        )
        .await
        .unwrap();
    elsewhere
        .read_edge(w.tenant, there, AsOf::current(at(2020)))
        .await
        .unwrap()
        .unwrap()
        .id
}

/// A Version of another Scope is no Version to borrow from, even for a
/// caller that can read both Scopes.
#[tokio::test]
async fn a_version_of_another_scope_is_refused() {
    let w = World::new().await;
    let (e1, e2) = (w.episode(2019, 0).await, w.episode(2020, 0).await);
    let edge = w.edge(e1, span(Some(2019), Some(2025))).await;
    let v = a_version_of_another_scope(&w).await;

    let claims = json!({
        "role": "authenticated",
        "app_metadata": { "tenant_id": w.tenant.0.to_string(), "scopes": [SCOPE, OTHER] }
    })
    .to_string();
    w.raw
        .query_typed(
            "select set_config('request.jwt.claims', $1, false)",
            &[(&claims, Type::TEXT)],
        )
        .await
        .unwrap();
    // Another transaction holds the lock of the Edge the Version is of. The
    // refusal does not wait for it, so a caller cannot tell what another Scope
    // is doing.
    let holder = w.db.admin().await;
    holder
        .batch_execute(&format!(
            "begin; select pg_advisory_xact_lock(gnomon.node_lock_key(tenant_id, versioned_id))
             from gnomon.version where id = '{}'",
            v.0
        ))
        .await
        .unwrap();
    w.raw
        .batch_execute("set lock_timeout = '2s'")
        .await
        .unwrap();
    for borrow in [
        json!({ "from": side(v, "from") }),
        json!({ "to": side(v, "from") }),
    ] {
        let message = refusal(w.borrowing(edge, e2, (None, None), borrow).await);
        assert!(
            message.contains("current Version of the Scope"),
            "{message}"
        );
    }
    assert!(w.borrowed().await.is_empty());
}

/// A statement of the other bound at the same instant, which a later
/// statement overtook, supplies nothing: only a statement of the bound the
/// Contribution has there now does.
#[tokio::test]
async fn an_overtaken_statement_of_the_other_bound_at_the_instant_is_no_supplier() {
    let w = World::new().await;
    let (e1, e2, e3, e4, e5) = (
        w.episode(2017, 0).await,
        w.episode(2026, 0).await,
        w.episode(2018, 0).await,
        w.episode(2019, 0).await,
        w.episode(2020, 0).await,
    );
    let edge = w.edge(e1, span(Some(2017), Some(2025))).await;
    let statement = |episode, version, side, year| BoundStatement {
        episode,
        version,
        side,
        bound: Bound::At(at(year)),
    };
    // Episode 3 ends the Edge in 2019, Episode 4 moves the end back to 2025
    // and Episode 5 then starts it in 2019.
    for (episode, side, year, held) in [
        (e3, BoundSide::End, 2019, 2018),
        (e4, BoundSide::End, 2025, 2018),
        (e5, BoundSide::Start, 2019, 2020),
    ] {
        let version = w.version(edge, held).await;
        w.caller()
            .state_edge_bound(w.tenant, edge, &statement(episode, version, side, year))
            .await
            .unwrap();
    }
    assert_eq!(w.valid_time(edge, 2020).await, span(Some(2019), Some(2025)));
    w.repeat(edge, e2, 2020).await;
    assert_eq!(
        w.borrowed().await,
        [
            (e1, "to".to_owned()),
            (e4, "to".to_owned()),
            (e5, "from".to_owned())
        ]
    );
}

/// Under latest-wins merge a bound statement counts whatever the Authority
/// of its Episode, so a lower Authority's statement supplies the instant.
#[tokio::test]
async fn a_latest_wins_statement_of_a_lower_authority_supplies_the_instant() {
    let w = World::new().await;
    w.latest_wins_kind().await;
    let (e1, e2, e3) = (
        w.episode(2018, 5).await,
        w.episode(2020, 0).await,
        w.episode(2019, 0).await,
    );
    let edge = w.edge_of("employs", e1, span(Some(2018), None)).await;
    w.state(edge, e3, BoundSide::Start, Bound::At(at(2019)))
        .await;
    assert_eq!(w.start(edge, 2020).await, Bound::At(at(2019)));
    w.repeat(edge, e2, 2020).await;
    assert_eq!(w.borrowed().await, [(e3, "from".to_owned())]);
}

/// The typed call: `Transaction::write_edge_borrowing` borrows the start and
/// leaves the end it states, and an Erasure of the supplier leaves the start
/// unknown.
#[tokio::test]
async fn the_transaction_call_borrows_the_side_it_names() {
    let w = World::new().await;
    let (e1, e2) = (w.episode(2019, 0).await, w.episode(2020, 0).await);
    let edge = w.edge(e1, span(Some(2019), Some(2025))).await;
    let version = w.version(edge, 2020).await;
    let mut tx = w.caller().transaction(w.tenant).await.unwrap();
    tx.write_edge_borrowing(
        edge,
        &Patch::new(e2, span(None, Some(2024)), verb("works at")),
        &BorrowedBounds {
            start: Some(BorrowedBound {
                version,
                side: BoundSide::Start,
            }),
            end: None,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(w.start(edge, 2020).await, Bound::At(at(2019)));
    assert_eq!(w.borrowed().await, [(e1, "from".to_owned())]);

    w.erase(e1).await;
    assert_eq!(w.start(edge, 2020).await, Bound::Unknown);
    assert_eq!(w.valid_time(edge, 2020).await.to, Bound::At(at(2024)));
}

/// A borrow that names no side is refused by the Store, and the call leaves
/// no write behind.
#[tokio::test]
async fn the_transaction_call_with_no_side_to_borrow_is_refused() {
    let w = World::new().await;
    let (e1, e2) = (w.episode(2019, 0).await, w.episode(2020, 0).await);
    let edge = w.edge(e1, span(Some(2019), None)).await;
    let mut tx = w.caller().transaction(w.tenant).await.unwrap();
    let err = tx
        .write_edge_borrowing(
            edge,
            &Patch::new(e2, span(Some(2019), None), verb("works at")),
            &BorrowedBounds {
                start: None,
                end: None,
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, gnomon::Error::InvalidWrite(_)), "{err:?}");
}

/// A new Edge that borrows its end from a Version of another Edge, as the
/// Pipeline's older Edge does (#625): the Store call takes a Version of
/// another Edge of the Scope, and an Erasure of the Episode that stated the
/// instant leaves the new Edge with no end.
#[tokio::test]
async fn a_new_edge_borrows_its_end_from_the_start_of_another_edge() {
    let w = World::new().await;
    let (e1, e2) = (w.episode(2019, 0).await, w.episode(2020, 0).await);
    let newer = w.edge(e1, span(Some(2019), None)).await;
    let version = w.version(newer, 2020).await;
    let ends = w.episode(2000, 0).await;
    let (source, target) = (w.node(ends).await, w.node(ends).await);
    let mut tx = w.caller().transaction(w.tenant).await.unwrap();
    let (older, _) = tx
        .create_edge_borrowing(
            &NewEdge {
                tenant: Some(w.tenant),
                scope: Scope::new(SCOPE),
                kind: ROOT_EDGE_KIND.into(),
                source,
                target,
            },
            &Patch::new(e2, span(Some(2016), None), verb("works at")),
            &BorrowedBounds {
                start: None,
                end: Some(BorrowedBound {
                    version,
                    side: BoundSide::Start,
                }),
            },
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(w.holds(older, &YEARS).await, [2016, 2018]);
    assert_eq!(w.borrowed().await, [(e1, "to".to_owned())]);

    w.erase(e1).await;
    assert_eq!(w.holds(older, &YEARS).await, YEARS);
    assert_eq!(w.rows_holding(2019).await, 0);
}

/// A Version of another Scope is refused for a new Edge as for an existing
/// one, and the Edge is not created.
#[tokio::test]
async fn a_new_edge_cannot_borrow_from_a_version_of_another_scope() {
    let w = World::new().await;
    let e2 = w.episode(2020, 0).await;
    let version = a_version_of_another_scope(&w).await;
    let ends = w.episode(2000, 0).await;
    let (source, target) = (w.node(ends).await, w.node(ends).await);
    let mut tx = w.caller().transaction(w.tenant).await.unwrap();
    let err = tx
        .create_edge_borrowing(
            &NewEdge {
                tenant: Some(w.tenant),
                scope: Scope::new(SCOPE),
                kind: ROOT_EDGE_KIND.into(),
                source,
                target,
            },
            &Patch::new(e2, span(Some(2016), None), verb("works at")),
            &BorrowedBounds {
                start: None,
                end: Some(BorrowedBound {
                    version,
                    side: BoundSide::Start,
                }),
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, gnomon::Error::InvalidWrite(_)), "{err:?}");
    assert!(w.borrowed().await.is_empty());
}

/// The error code a call got.
fn code(result: Result<(), tokio_postgres::Error>) -> String {
    let err = result.unwrap_err();
    err.code().expect("a database error").code().to_owned()
}

/// Edge A from 2019, which `e1` and `e3` both state, and Edge B from 2016,
/// which `e2` states.
async fn two_edges(w: &World) -> (EdgeId, EdgeId, [EpisodeId; 3]) {
    let e1 = w.episode(2019, 0).await;
    let e2 = w.episode(2020, 0).await;
    let e3 = w.episode(2018, 0).await;
    let a = w.edge(e1, span(Some(2019), None)).await;
    w.caller()
        .write_edge(
            w.tenant,
            a,
            &Patch::new(e3, span(Some(2019), None), verb("works at")),
        )
        .await
        .unwrap();
    let b = w.edge(e2, span(Some(2016), None)).await;
    (a, b, [e1, e2, e3])
}

/// A transaction borrows from Edge A's Version for a write to Edge B, and
/// another transaction that started later wrote A first. The borrow judges
/// A by what it held when the transaction started, so it is refused as a
/// write to A would be: with a serialization failure, which the caller runs
/// again, and not as an invalid write, which it would drop (#266).
#[tokio::test]
async fn a_borrow_from_another_edge_a_later_transaction_wrote_is_run_again() {
    for retract in [false, true] {
        let w = World::new().await;
        let (a, b, [e1, e2, e3]) = two_edges(&w).await;
        w.raw.batch_execute("begin").await.unwrap();
        if retract {
            // A keeps its start: `e3` states it too.
            w.undo(e1, false).await;
        } else {
            w.state(a, e3, BoundSide::Start, Bound::At(at(2018))).await;
        }
        let borrow = json!({ "to": side(w.version(a, 2020).await, "from") });

        let refused = w.borrowing(b, e2, (Some(2016), None), borrow.clone()).await;

        assert_eq!(code(refused), "40001", "retract: {retract}");
        w.raw.batch_execute("rollback").await.unwrap();

        // Run again, the call sees the other write and succeeds.
        w.borrowing(b, e2, (Some(2016), None), borrow)
            .await
            .unwrap();
        let supplier = [e3];
        assert_eq!(
            w.borrowed().await,
            supplier.map(|e| (e, "to".to_owned())),
            "retract: {retract}"
        );
    }
}

/// How many sessions of the test's database wait for an advisory lock.
async fn waiting(w: &World) -> i64 {
    w.db.admin()
        .await
        .query_typed(
            "select count(*) from pg_locks l join pg_database d on d.oid = l.database
             where l.locktype = 'advisory' and not l.granted and d.datname = current_database()",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0)
}

/// Waits until a session waits for an advisory lock.
async fn until_one_waits(w: &World) {
    for _ in 0..200 {
        if waiting(w).await > 0 {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("no session waits for an advisory lock");
}

/// A Retract Episode or an Erasure of the supplier that arrives while the
/// borrow is not yet committed waits for it, and then recomputes the Edge that
/// borrowed too. So neither is refused, and the borrowed end does not outlast
/// its supplier.
#[tokio::test]
async fn undoing_the_supplier_waits_for_a_borrow_from_its_edge() {
    for erase in [false, true] {
        let w = World::new().await;
        let (e1, e2) = (w.episode(2019, 0).await, w.episode(2020, 0).await);
        let a = w.edge(e1, span(Some(2019), None)).await;
        let b = w.edge(e2, span(Some(2016), Some(2017))).await;
        let borrow = json!({ "to": side(w.version(a, 2020).await, "from") });
        w.raw.batch_execute("begin").await.unwrap();
        w.borrowing(b, e2, (Some(2016), None), borrow)
            .await
            .unwrap();

        let undo = w.undo(e1, erase);
        let commit = async {
            until_one_waits(&w).await;
            w.raw.batch_execute("commit").await.unwrap();
        };
        tokio::join!(undo, commit);

        assert_eq!(
            w.holds(a, &YEARS).await,
            Vec::<i16>::new(),
            "erase: {erase}"
        );
        assert_eq!(w.holds(b, &YEARS).await, YEARS, "erase: {erase}");
        if erase {
            assert_eq!(w.rows_holding(2019).await, 0);
        }
    }
}

/// An Erasure that holds the source Edge's lock deletes the Version while the
/// borrow waits for it, or closes it: `e3`'s verb was hidden by `e1`, which
/// said again what the Version said, and takes its place once `e1` is erased.
/// The Version was there when the call looked, so the caller runs the
/// transaction again and reads the Edge as it is then.
#[tokio::test]
async fn a_borrow_whose_source_an_erasure_replaces_while_it_waits_is_run_again() {
    let w = World::new().await;
    w.db.grant_erasure("authenticated").await;
    w.ranked_kind().await;
    for closes in [false, true] {
        let (e1, e2) = (w.episode(2019, 5).await, w.episode(2020, 0).await);
        let a = if closes {
            let (e0, e3) = (w.episode(2018, 0).await, w.episode(2021, 1).await);
            let a = w.edge_of("employs", e0, span(Some(2019), None)).await;
            for (episode, says) in [(e1, "works at"), (e3, "left")] {
                w.caller()
                    .write_edge(
                        w.tenant,
                        a,
                        &Patch::new(episode, span(Some(2019), None), verb(says)),
                    )
                    .await
                    .unwrap();
            }
            a
        } else {
            w.edge(e1, span(Some(2019), None)).await
        };
        let b = w.edge(e2, span(Some(2016), None)).await;
        let version = w.version(a, 2020).await;
        let borrow = json!({ "to": side(version, "from") });
        let eraser = caller_connection(&w.db, w.tenant).await;
        eraser.batch_execute("begin").await.unwrap();
        eraser
            .query_typed(
                "select from gnomon.erase_episode($1, $2)",
                &[(&w.tenant.0, Type::UUID), (&e1.0, Type::UUID)],
            )
            .await
            .unwrap();

        let write = w.borrowing(b, e2, (Some(2016), None), borrow);
        let commit = async {
            until_one_waits(&w).await;
            eraser.batch_execute("commit").await.unwrap();
        };
        let (refused, ()) = tokio::join!(write, commit);

        assert_eq!(code(refused), "40001", "closes: {closes}");
        assert!(w.borrowed().await.is_empty());
        let left =
            w.db.admin()
                .await
                .query_typed(
                    "select from gnomon.version where id = $1 and recorded_to < 'infinity'",
                    &[(&version.0, Type::UUID)],
                )
                .await
                .unwrap();
        assert_eq!(left.len(), usize::from(closes), "the Version is closed");
    }
}

/// A Version of another Edge that a write closed before this call began is no
/// current Version, and running the call again would not change that. So it is
/// an invalid write, as for a Version of the same Edge.
#[tokio::test]
async fn a_superseded_version_of_another_edge_is_an_invalid_write() {
    let w = World::new().await;
    let (a, b, [_, e2, e3]) = two_edges(&w).await;
    let borrow = json!({ "to": side(w.version(a, 2020).await, "from") });
    w.state(a, e3, BoundSide::Start, Bound::At(at(2018))).await;

    let refused = w.borrowing(b, e2, (Some(2016), None), borrow).await;

    assert_eq!(code(refused), "9GW01");
}

/// A borrow takes the lock of the Edge it borrows from and of no other Edge of
/// the Scope.
#[tokio::test]
async fn a_borrow_does_not_wait_for_an_edge_it_does_not_name() {
    let w = World::new().await;
    let (a, b, [e1, e2, _]) = two_edges(&w).await;
    let unrelated = w.edge(e1, span(Some(2010), None)).await;
    let borrow = json!({ "to": side(w.version(a, 2020).await, "from") });
    let holder = w.db.admin().await;
    holder
        .batch_execute(&format!(
            "begin; select pg_advisory_xact_lock(gnomon.node_lock_key('{}', '{}'))",
            w.tenant.0, unrelated.0
        ))
        .await
        .unwrap();
    w.raw
        .batch_execute("set lock_timeout = '2s'")
        .await
        .unwrap();

    w.borrowing(b, e2, (Some(2016), None), borrow)
        .await
        .unwrap();
}

// ---------------------------------------------------------------------------
// An End of validity borrows the end of the Version it ends (#622).

/// The years the tests below read an Edge at.
const READS: [i16; 7] = [2018, 2020, 2021, 2022, 2024, 2026, 2030];

/// E1 ends a Version at 2023 and E2 ends it at 2021, so E2's ending stops
/// where E1's starts. While both stand it reads as an ending copied that end.
/// Erasing E1 leaves E2's ending with no end: it states none and no Episode
/// that stands supplied one, so it hides what a later Episode wrote at 2026.
#[tokio::test]
async fn erasing_the_episode_that_stated_the_end_leaves_the_ending_without_it() {
    let w = World::new().await;
    let (edge, [_, e1, e2, _]) = w.two_endings().await;
    assert_eq!(w.holds(edge, &READS).await, [2020, 2026]);
    assert_eq!(
        w.endings(edge).await,
        [(e1, Bound::At(at(2025))), (e2, Bound::At(at(2023)))]
    );

    w.erase(e1).await;
    assert_eq!(w.holds(edge, &READS).await, [2020]);
    // E2 states no end, and nothing that stands says one.
    assert_eq!(w.endings(edge).await, [(e2, Bound::Unknown)]);
    assert_eq!(w.rows_holding(2023).await, 0);
}

#[tokio::test]
async fn a_retract_episode_of_the_episode_that_stated_the_end_does_the_same() {
    let w = World::new().await;
    let (edge, [e0, e1, e2, _]) = w.two_endings().await;
    w.caller().retract_episode(w.tenant, e1).await.unwrap();
    assert_eq!(w.holds(edge, &READS).await, [2020]);
    // E1's own ending still has the end it borrowed from E0, who is not
    // retracted.
    assert_eq!(
        w.endings(edge).await,
        [(e1, Bound::At(at(2025))), (e2, Bound::Unknown)]
    );
    // An Erasure of the ending's Episode then takes the retracted supplier's
    // borrowed bound with it.
    w.erase(e2).await;
    // E1's own ending still holds the end it borrowed from E0.
    assert_eq!(w.borrowed().await, [(e0, "to".to_owned())]);
}

/// The end of the Version a first ending borrowed came from E0, which wrote
/// the Version. Erasing E0 leaves that ending open as well: no row of the
/// Store keeps 2025, which only E0 stated.
#[tokio::test]
async fn erasing_the_episode_that_wrote_the_version_leaves_its_ending_open() {
    let w = World::new().await;
    let (edge, [e0, e1, _, _]) = w.two_endings().await;
    assert!(w.rows_holding(2025).await > 0);
    w.erase(e0).await;
    assert_eq!(w.endings(edge).await[0], (e1, Bound::Unknown));
    assert_eq!(w.rows_holding(2025).await, 0);
}

/// Erasing the ending's Episode before or after the one that supplied its end
/// leaves no borrowed bound behind.
#[tokio::test]
async fn erasing_the_ending_and_its_supplier_in_either_order_leaves_nothing_borrowed() {
    for ending_first in [true, false] {
        let w = World::new().await;
        let (_, [_, e1, e2, _]) = w.two_endings().await;
        let order = if ending_first { [e2, e1] } else { [e1, e2] };
        for e in order {
            w.erase(e).await;
        }
        assert!(
            w.borrowed().await.is_empty(),
            "ending first: {ending_first}"
        );
    }
}

/// A ranked merge never holds a borrowed end. E0 (Authority 1) wrote the
/// Version, and E1 (Authority 9) ends it at 2021 and so borrows 2025 from E0,
/// which ranks lower. E2 (Authority 5) then writes "left" over 2026 to 2030,
/// which states no borrowed instant. Were the end held, E1's ending would run
/// on and outrank it.
#[tokio::test]
async fn a_ranked_kind_never_holds_a_borrowed_end() {
    let w = World::new().await;
    w.ranked_kind().await;
    let e0 = w.episode(2016, 1).await;
    let e1 = w.episode(2021, 9).await;
    let e2 = w.episode(2018, 5).await;
    let edge = w.edge_of("employs", e0, span(Some(2019), Some(2025))).await;
    w.end_edge(edge, e1, 2021).await;
    w.caller()
        .write_edge(
            w.tenant,
            edge,
            &Patch::new(e2, span(Some(2026), Some(2030)), verb("left")),
        )
        .await
        .unwrap();
    assert_eq!(w.holds(edge, &READS).await, [2020, 2026]);
    assert_eq!(w.endings(edge).await, [(e1, Bound::At(at(2025)))]);
    // With E0 gone nothing says where E1's ending stops, and it outranks E2.
    w.erase(e0).await;
    assert!(w.holds(edge, &READS).await.is_empty());
}

/// A Node's End of validity borrows the end of its Version the same way.
#[tokio::test]
async fn an_end_of_validity_of_a_node_borrows_its_end_too() {
    let w = World::new().await;
    let e0 = w.episode(2016, 0).await;
    let e1 = w.episode(2022, 0).await;
    let e2 = w.episode(2018, 0).await;
    let name = |n: &str| {
        let mut m = Map::new();
        m.insert("name".into(), json!(n));
        m
    };
    let node = w
        .caller()
        .create_node(
            &NewNode {
                tenant: Some(w.tenant),
                scope: Scope::new(SCOPE),
                kind: ROOT_NODE_KIND.into(),
            },
            &Patch::new(e0, span(Some(2019), Some(2025)), name("first")),
        )
        .await
        .unwrap()
        .0;
    w.caller()
        .end_node_validity(
            w.tenant,
            node,
            &EndOfValidity {
                episode: e1,
                at: Bound::At(at(2021)),
            },
        )
        .await
        .unwrap();
    w.caller()
        .write_node(
            w.tenant,
            node,
            &Patch::new(e2, span(Some(2022), Some(2030)), name("later")),
        )
        .await
        .unwrap();
    // E1's ending hides "later" until the Version it ends stops, in 2025.
    assert_eq!(
        w.names(node, &[2020, 2022, 2026]).await,
        [
            (2020, Some(json!("first"))),
            (2022, None),
            (2026, Some(json!("later")))
        ]
    );
    w.erase(e0).await;
    assert_eq!(
        w.names(node, &[2020, 2022, 2026]).await,
        [(2020, None), (2022, None), (2026, None)]
    );
    assert_eq!(w.rows_holding(2025).await, 0);
}

/// The Episode that wrote the Version ends it too, so it supplies the end its
/// own ending borrows. An Erasure or a Retract Episode of it takes both.
#[tokio::test]
async fn an_episode_that_ends_the_version_it_wrote_supplies_its_own_ending() {
    for erase in [true, false] {
        let w = World::new().await;
        let (e0, other) = (w.episode(2016, 0).await, w.episode(2017, 0).await);
        let edge = w.edge(e0, span(Some(2019), Some(2025))).await;
        w.end_edge(edge, e0, 2021).await;
        assert_eq!(w.borrowed().await, [(e0, "to".to_owned())]);
        assert_eq!(w.endings(edge).await, [(e0, Bound::At(at(2025)))]);
        // Another Episode ends it too, and then the first Episode goes.
        w.end_edge(edge, other, 2020).await;
        if erase {
            w.erase(e0).await;
            assert!(w.borrowed().await.is_empty());
            assert_eq!(w.rows_holding(2025).await, 0);
        } else {
            w.caller().retract_episode(w.tenant, e0).await.unwrap();
            assert_eq!(w.endings(edge).await[1], (other, Bound::Unknown));
        }
    }
}

/// Erase Edge and Erase Scope take the Episodes' endings and the bounds they
/// borrowed.
#[tokio::test]
async fn erase_edge_and_erase_scope_take_the_borrowed_ends_with_them() {
    let w = World::new().await;
    let (edge, _) = w.two_endings().await;
    w.caller().erase_edge(w.tenant, edge).await.unwrap();
    assert!(w.borrowed().await.is_empty());
    assert_eq!(w.rows_holding(2025).await, 0);

    let (_, _) = w.two_endings().await;
    assert!(!w.borrowed().await.is_empty());
    w.caller()
        .erase_scope(w.tenant, &Scope::new(SCOPE))
        .await
        .unwrap();
    assert!(w.borrowed().await.is_empty());
    assert_eq!(w.rows_holding(2025).await, 0);
}

/// `list_statements` says what the statement states and borrowed, as it does
/// for every statement: a statement of a bound by another Episode that moves
/// the end of the ending changes the Version's Valid time and not the row,
/// though it states the instant more finely than E0 did.
#[tokio::test]
async fn a_statement_that_moves_the_borrowed_end_does_not_change_the_listing() {
    let w = World::new().await;
    let (edge, [_, e1, e2, _]) = w.two_endings_to(year(2025)).await;
    let e4 = w.episode(2023, 0).await;
    // The Version that holds from 2025 starts where E1's ending stops.
    w.caller()
        .state_edge_bound(
            w.tenant,
            edge,
            &BoundStatement {
                episode: e4,
                version: w.version(edge, 2026).await,
                side: BoundSide::Start,
                bound: Bound::At(at(2026)),
            },
        )
        .await
        .unwrap();
    assert_eq!(w.holds(edge, &[2025, 2026]).await, [2026]);
    assert_eq!(
        w.endings(edge).await,
        [(e1, year(2025)), (e2, Bound::At(at(2023)))]
    );
}

impl World {
    /// How many borrowed bound statements each Episode owns, sorted by
    /// Episode.
    async fn borrowed_rows(&self) -> Vec<(EpisodeId, i64)> {
        let admin = self.db.admin().await;
        admin
            .query_typed(
                "select episode_id, count(*) from gnomon.bound_statement
                 where borrowed group by episode_id order by episode_id",
                &[],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| (EpisodeId(r.get(0)), r.get(1)))
            .collect()
    }

    /// The End of validity statements of a Node, in order, as the Episode that
    /// made each and the end it lists.
    async fn node_endings(&self, node: NodeId) -> Vec<(EpisodeId, Bound)> {
        self.caller()
            .list_node_statements(self.tenant, node)
            .await
            .unwrap()
            .into_iter()
            .filter(|s| s.kind == StatementKind::EndOfValidity)
            .map(|s| (s.episode, s.valid_time.to))
            .collect()
    }
}

/// E0 and E5 both write a Node's two properties over 2019 to 2025, so both
/// state its end. E1 ends it at 2021: each of its two Contributions borrows
/// the end from each supplier, four rows, two owned by each. E2, earlier than
/// E1, writes "later" over 2022 to 2030, which the ending hides until 2025.
/// The ending keeps its end, in reads and in `list_statements`, while either
/// supplier remains, and loses it with the second. Erase Node then takes the
/// rows that are left.
#[tokio::test]
async fn an_ending_keeps_its_end_while_either_of_two_suppliers_remains() {
    let w = World::new().await;
    let e0 = w.episode(2016, 0).await;
    let e5 = w.episode(2017, 0).await;
    let e1 = w.episode(2022, 0).await;
    let e2 = w.episode(2018, 0).await;
    let values = |name: &str| {
        let mut m = Map::new();
        m.insert("name".into(), json!(name));
        m.insert("aliases".into(), json!(["clerk"]));
        m
    };
    let node = w
        .caller()
        .create_node(
            &NewNode {
                tenant: Some(w.tenant),
                scope: Scope::new(SCOPE),
                kind: ROOT_NODE_KIND.into(),
            },
            &Patch::new(e0, span(Some(2019), Some(2025)), values("first")),
        )
        .await
        .unwrap()
        .0;
    w.caller()
        .write_node(
            w.tenant,
            node,
            &Patch::new(e5, span(Some(2019), Some(2025)), values("first")),
        )
        .await
        .unwrap();
    w.caller()
        .end_node_validity(
            w.tenant,
            node,
            &EndOfValidity {
                episode: e1,
                at: Bound::At(at(2021)),
            },
        )
        .await
        .unwrap();
    let mut later = Map::new();
    later.insert("name".into(), json!("later"));
    w.caller()
        .write_node(
            w.tenant,
            node,
            &Patch::new(e2, span(Some(2022), Some(2030)), later),
        )
        .await
        .unwrap();
    let read = [2020, 2022, 2026];
    let ended = [
        (2020, Some(json!("first"))),
        (2022, None),
        (2026, Some(json!("later"))),
    ];
    assert_eq!(w.names(node, &read).await, ended);
    assert_eq!(w.borrowed_rows().await, [(e0, 2), (e5, 2)]);
    assert_eq!(w.node_endings(node).await, [(e1, Bound::At(at(2025)))]);

    // E5 still states 2025, so nothing reads differently.
    w.erase(e0).await;
    assert_eq!(w.names(node, &read).await, ended);
    assert_eq!(w.borrowed_rows().await, [(e5, 2)]);
    assert_eq!(w.node_endings(node).await, [(e1, Bound::At(at(2025)))]);

    // With E5 retracted too, no supplier remains: the ending hides "later".
    w.caller().retract_episode(w.tenant, e5).await.unwrap();
    assert_eq!(
        w.names(node, &read).await,
        [(2020, None), (2022, None), (2026, None)]
    );
    assert_eq!(w.node_endings(node).await, [(e1, Bound::Unknown)]);

    w.caller().erase_node(w.tenant, node).await.unwrap();
    assert!(w.borrowed_rows().await.is_empty());
    assert_eq!(w.rows_holding(2025).await, 0);
}

/// E4 moves the start of the Version that follows E1's ending from 2025 to
/// 2026: a real bound statement on the ending's Contribution, which beats the
/// end it borrowed from E0. Without E0 the ending still stops at 2026, where
/// E4 says. Without E4 it stops at 2025 while E0 stands. Without both it has
/// no end. Each order of the two Erasures reads so.
#[tokio::test]
async fn an_ending_whose_end_another_episode_moved_keeps_the_move_without_its_supplier() {
    for supplier_first in [true, false] {
        let w = World::new().await;
        let (edge, [e0, e1, _, _]) = w.two_endings().await;
        let e4 = w.episode(2023, 0).await;
        w.caller()
            .state_edge_bound(
                w.tenant,
                edge,
                &BoundStatement {
                    episode: e4,
                    version: w.version(edge, 2026).await,
                    side: BoundSide::Start,
                    bound: Bound::At(at(2026)),
                },
            )
            .await
            .unwrap();
        let years = [2020, 2025, 2026];
        assert_eq!(w.holds(edge, &years).await, [2020, 2026]);
        if supplier_first {
            w.erase(e0).await;
            assert_eq!(w.holds(edge, &years).await, [2026], "E0 erased");
            // The listing shows what was borrowed, and nothing remains of it.
            assert_eq!(w.endings(edge).await[0], (e1, Bound::Unknown));
            w.erase(e4).await;
        } else {
            w.erase(e4).await;
            assert_eq!(w.holds(edge, &years).await, [2020, 2025, 2026], "E4 erased");
            assert_eq!(w.endings(edge).await[0], (e1, Bound::At(at(2025))));
            w.erase(e0).await;
        }
        assert!(
            w.holds(edge, &years).await.is_empty(),
            "supplier first: {supplier_first}"
        );
        // Only E2's ending keeps a borrowed end, 2023, from E1.
        assert_eq!(w.borrowed().await, [(e1, "to".to_owned())]);
    }
}

// A Correction that borrows (#624): `gnomon.correct_edge_borrowing` records
// the Correction's statement over the bounds its Episode stated, which are open
// where it stated none, and checks the Version it replaces against the borrowed
// instants. A wider bound the Episode stated is kept under the borrowed one.

impl World {
    /// Undoes an Episode: by Erasure, or by Retract Episode.
    async fn undo(&self, episode: EpisodeId, erase: bool) {
        if erase {
            self.erase(episode).await;
        } else {
            self.caller()
                .retract_episode(self.tenant, episode)
                .await
                .unwrap();
        }
    }

    /// Calls `gnomon.correct_edge_borrowing` with a `holds: null` patch, the
    /// bounds the call states itself, as years, and the borrow argument.
    async fn correcting(
        &self,
        edge: EdgeId,
        episode: EpisodeId,
        stated: (Option<i16>, Option<i16>),
        borrow: Value,
    ) -> Result<(), tokio_postgres::Error> {
        let from = stated.0.map(|y| at(y).to_string());
        let to = stated.1.map(|y| at(y).to_string());
        self.raw
            .query_typed(
                "select status from gnomon.correct_edge_borrowing($1, $2, $3, $4::timestamptz, null,
                     $5::timestamptz, null, $6::jsonb, null, $7::jsonb)",
                &[
                    (&self.tenant.0, Type::UUID),
                    (&edge.0, Type::UUID),
                    (&episode.0, Type::UUID),
                    (&from, Type::TEXT),
                    (&to, Type::TEXT),
                    (&json!({ "holds": null }).to_string(), Type::TEXT),
                    (&borrow.to_string(), Type::TEXT),
                ],
            )
            .await
            .map(|_| ())
    }

    /// A Correction that borrows both sides of the Version held at `year`.
    async fn correct_both_sides(&self, edge: EdgeId, episode: EpisodeId, year: i16) {
        let v = self.version(edge, year).await;
        self.correcting(
            edge,
            episode,
            (None, None),
            json!({ "from": side(v, "from"), "to": side(v, "to") }),
        )
        .await
        .unwrap();
    }

    /// The Corrections of an Edge, in order, as the Episode that made each and
    /// the Valid time it lists.
    async fn corrections(&self, edge: EdgeId) -> Vec<(EpisodeId, ValidTime)> {
        self.caller()
            .list_edge_statements(self.tenant, edge)
            .await
            .unwrap()
            .into_iter()
            .filter(|s| s.kind == StatementKind::Correction)
            .map(|s| (s.episode, s.valid_time))
            .collect()
    }

    /// Writes "works at" from `from` on, with no end, as another period of the
    /// Edge.
    async fn another_stint(&self, edge: EdgeId, episode: EpisodeId, from: i16) {
        self.caller()
            .write_edge(
                self.tenant,
                edge,
                &Patch::new(episode, span(Some(from), None), verb("works at")),
            )
            .await
            .unwrap();
    }
}

/// While every Episode stands, a Correction that borrows reads and lists as one
/// that states the Version's Valid time itself, and it leaves another period of
/// the Edge as it was. Under latest-wins that is so whichever Authority is
/// higher: ranked merge would hold the Correction in the case where the
/// Version's Episode has the higher one.
#[tokio::test]
async fn while_every_episode_stands_a_borrowing_correction_reads_as_a_copy() {
    // The merge rule, and the Authority of the Version's Episode and of the
    // Corrections'.
    let cases = [
        (MergeRule::Ranked, 0, 0),
        (MergeRule::LatestWins, 5, 0),
        (MergeRule::LatestWins, 0, 5),
    ];
    for (rule, stated, correcting) in cases {
        let case = format!("{rule:?}, {stated} against {correcting}");
        let w = World::new().await;
        w.edge_kind("employs", rule).await;
        let (e1, e2, e3, e4) = (
            w.episode(2019, stated).await,
            w.episode(2020, correcting).await,
            w.episode(2021, correcting).await,
            w.episode(2022, 0).await,
        );
        let (copied, borrowed) = (
            w.edge_of("employs", e1, span(Some(2018), Some(2025))).await,
            w.edge_of("employs", e1, span(Some(2018), Some(2025))).await,
        );
        for edge in [copied, borrowed] {
            w.another_stint(edge, e4, 2030).await;
        }
        let held = w.read(copied, 2020).await.unwrap();
        let mut nothing = Map::new();
        nothing.insert("holds".into(), Value::Null);
        w.caller()
            .correct_edge(w.tenant, copied, &Patch::new(e2, held.valid_time, nothing))
            .await
            .unwrap();
        w.correct_both_sides(borrowed, e3, 2020).await;

        for y in YEARS {
            let (a, b) = (w.read(copied, y).await, w.read(borrowed, y).await);
            assert_eq!(
                a.map(|v| (v.valid_time, v.values, v.uncertain)),
                b.map(|v| (v.valid_time, v.values, v.uncertain)),
                "{case}, {y}"
            );
        }
        // The Correction ends where the Version did, so the later stint holds.
        assert_eq!(w.holds(borrowed, &YEARS).await, [2030], "{case}");
        assert_eq!(
            w.corrections(copied).await,
            [(e2, span(Some(2018), Some(2025)))],
            "{case}"
        );
        assert_eq!(
            w.corrections(borrowed).await,
            [(e3, span(Some(2018), Some(2025)))],
            "{case}"
        );
        assert_eq!(
            w.borrowed().await,
            [(e1, "from".to_owned()), (e1, "to".to_owned())],
            "{case}"
        );
    }
}

/// The Correction's open stored bounds widen nothing while its suppliers stand,
/// and nothing a newer Episode wrote after. Once every supplier is gone the
/// Correction covers the time its own Episode stated, which is all of it, and
/// replaces what an older Episode wrote about another period: the Erasure
/// consequence of ADR-0058, which the End of validity and the Retraction share.
#[tokio::test]
async fn the_stored_open_bounds_widen_no_read_until_the_suppliers_are_gone() {
    let w = World::new().await;
    let (older, e1, e2, newer) = (
        w.episode(2017, 0).await,
        w.episode(2019, 0).await,
        w.episode(2020, 0).await,
        w.episode(2022, 0).await,
    );
    let edge = w.edge(e1, span(Some(2018), Some(2025))).await;
    // Two stints of the Edge, one stated before the Correction and one after.
    w.another_stint(edge, older, 2030).await;
    w.correct_both_sides(edge, e2, 2020).await;
    assert_eq!(w.holds(edge, &YEARS).await, [2030]);
    w.another_stint(edge, newer, 2040).await;
    assert_eq!(w.holds(edge, &[2030, 2040]).await, [2030, 2040]);

    w.erase(e1).await;
    // The older stint is replaced by the Correction, which now covers all
    // time. The newer one is not.
    assert_eq!(w.holds(edge, &[2020, 2030, 2040]).await, [2040]);
}

/// An Erasure of the Episode that stated both bounds leaves the Correction
/// with the bounds its own Episode stated, which are none, and no row keeps an
/// instant the erased Episode stated.
#[tokio::test]
async fn erasing_the_supplier_leaves_a_borrowing_correction_without_its_bounds() {
    let w = World::new().await;
    let (e1, e2) = (w.episode(2019, 0).await, w.episode(2020, 0).await);
    let edge = w.edge(e1, span(Some(2018), Some(2025))).await;
    w.correct_both_sides(edge, e2, 2020).await;
    assert_eq!(
        w.corrections(edge).await,
        [(e2, span(Some(2018), Some(2025)))]
    );

    w.erase(e1).await;
    assert_eq!(w.corrections(edge).await, [(e2, ValidTime::UNKNOWN)]);
    assert_eq!(w.rows_holding(2018).await, 0);
    assert_eq!(w.rows_holding(2025).await, 0);
    assert!(w.borrowed().await.is_empty());
    // An Erasure of the Correction's Episode leaves nothing of it.
    w.erase(e2).await;
    assert!(w.corrections(edge).await.is_empty());
}

/// The other order: the Correction's own Episode goes first, by Erasure or by
/// Retract Episode. The Version it replaced holds again, and the supplier's
/// Erasure then leaves no borrowed bound and no Correction in effect.
#[tokio::test]
async fn undoing_the_correcting_episode_first_brings_the_version_back() {
    for erase in [true, false] {
        let w = World::new().await;
        let (older, e1, e2) = (
            w.episode(2017, 0).await,
            w.episode(2019, 0).await,
            w.episode(2020, 0).await,
        );
        let edge = w.edge(e1, span(Some(2018), Some(2025))).await;
        w.another_stint(edge, older, 2030).await;
        w.correct_both_sides(edge, e2, 2020).await;
        assert_eq!(w.holds(edge, &YEARS).await, [2030]);

        if erase {
            w.erase(e2).await;
            assert!(w.borrowed().await.is_empty());
        } else {
            w.caller().retract_episode(w.tenant, e2).await.unwrap();
        }
        assert_eq!(
            w.holds(edge, &YEARS).await,
            [2018, 2020, 2021, 2023, 2024, 2030],
            "erase: {erase}"
        );

        w.erase(e1).await;
        assert!(w.borrowed().await.is_empty(), "erase: {erase}");
        // A retracted Episode's Correction counts for nothing, so its open
        // bounds do not hide the older stint.
        assert_eq!(w.holds(edge, &YEARS).await, [2030], "erase: {erase}");
    }
}

/// Ranked merge never holds a borrowed bound, so a Correction whose Episode
/// has a higher Authority than its supplier's still ends where the Version
/// did, and one of a lower Authority stays held as a copy does.
#[tokio::test]
async fn under_ranked_merge_a_borrowing_correction_reads_as_a_copy() {
    // The Authority of the Version's Episode and of the Correction's, and the
    // years at which the Edge then holds.
    let cases: [(i32, i32, &[i16]); 3] = [
        (0, 5, &[2030]),
        (3, 3, &[2030]),
        (5, 0, &[2018, 2020, 2021, 2023, 2024, 2030]),
    ];
    for (stated, correcting, expected) in cases {
        let w = World::new().await;
        w.ranked_kind().await;
        let (older, e1, e2) = (
            w.episode(2017, 0).await,
            w.episode(2019, stated).await,
            w.episode(2020, correcting).await,
        );
        let mut read = Vec::new();
        for copies in [true, false] {
            let edge = w.edge_of("employs", e1, span(Some(2018), Some(2025))).await;
            w.another_stint(edge, older, 2030).await;
            if copies {
                let mut nothing = Map::new();
                nothing.insert("holds".into(), Value::Null);
                let patch = Patch::new(e2, span(Some(2018), Some(2025)), nothing);
                w.caller()
                    .correct_edge(w.tenant, edge, &patch)
                    .await
                    .unwrap();
            } else {
                w.correct_both_sides(edge, e2, 2020).await;
            }
            let held = w.holds(edge, &YEARS).await;
            assert_eq!(
                held, expected,
                "{stated} against {correcting}, copies: {copies}"
            );
            read.push((held, w.corrections(edge).await));
        }
        assert_eq!(read[0], read[1], "{stated} against {correcting}");
    }
}

#[tokio::test]
async fn a_retract_episode_of_the_supplier_does_the_same_to_a_borrowing_correction() {
    let w = World::new().await;
    let (e1, e2) = (w.episode(2019, 0).await, w.episode(2020, 0).await);
    let edge = w.edge(e1, span(Some(2018), Some(2025))).await;
    w.correct_both_sides(edge, e2, 2020).await;
    w.caller().retract_episode(w.tenant, e1).await.unwrap();
    assert_eq!(w.corrections(edge).await, [(e2, ValidTime::UNKNOWN)]);
    // An Erasure of the Correction's Episode then takes the retracted
    // supplier's borrowed bounds with it.
    w.erase(e2).await;
    assert!(w.borrowed().await.is_empty());
}

/// A side the call states is the Correction's own, and stays when the Episode
/// that stated the Version's side is erased.
#[tokio::test]
async fn a_bound_the_correcting_episode_states_is_its_own() {
    let w = World::new().await;
    let (e1, e2) = (w.episode(2019, 0).await, w.episode(2020, 0).await);
    let edge = w.edge(e1, span(Some(2018), Some(2025))).await;
    let v = w.version(edge, 2020).await;
    // The call states a start of its own and names the Version's.
    w.correcting(
        edge,
        e2,
        (Some(2021), None),
        json!({ "from": side(v, "from"), "to": side(v, "to") }),
    )
    .await
    .unwrap();
    assert_eq!(w.borrowed().await, [(e1, "to".to_owned())]);
    assert_eq!(
        w.corrections(edge).await,
        [(e2, span(Some(2021), Some(2025)))]
    );

    w.erase(e1).await;
    assert_eq!(w.corrections(edge).await, [(e2, span(Some(2021), None))]);
}

/// A wider bound the call states is the Correction's own too, stored on its
/// statement and its Contributions, and the narrower bound it borrows applies
/// on top while a supplier stands. Each side is judged apart: here one Episode
/// supplies the start and another the end.
#[tokio::test]
async fn a_wider_bound_the_correcting_episode_states_is_left_once_the_suppliers_are_gone() {
    for erase in [true, false] {
        let w = World::new().await;
        let (older, e1, e2, e3) = (
            w.episode(2015, 0).await,
            w.episode(2019, 0).await,
            w.episode(2020, 0).await,
            w.episode(2019, 0).await,
        );
        let edge = w.edge(e1, span(Some(2018), None)).await;
        w.state(edge, e3, BoundSide::End, Bound::At(at(2025))).await;
        // Two periods an older Episode stated, one inside the wider bounds and
        // one outside them.
        for (from, to) in [(2026, 2027), (2032, 2033)] {
            w.caller()
                .write_edge(
                    w.tenant,
                    edge,
                    &Patch::new(older, span(Some(from), Some(to)), verb("works at")),
                )
                .await
                .unwrap();
        }
        let v = w.version(edge, 2020).await;
        w.correcting(
            edge,
            e2,
            (Some(2016), Some(2030)),
            json!({ "from": side(v, "from"), "to": side(v, "to") }),
        )
        .await
        .unwrap();
        assert_eq!(
            w.corrections(edge).await,
            [(e2, span(Some(2018), Some(2025)))]
        );
        assert_eq!(
            w.borrowed().await,
            [(e1, "from".to_owned()), (e3, "to".to_owned())]
        );
        let years = [2017, 2020, 2026, 2032];
        assert_eq!(w.holds(edge, &years).await, [2026, 2032]);

        // The start goes with the Episode that stated it, and the end stays.
        w.undo(e1, erase).await;
        assert_eq!(
            w.corrections(edge).await,
            [(e2, span(Some(2016), Some(2025)))],
            "erase: {erase}"
        );
        assert_eq!(w.holds(edge, &years).await, [2026, 2032]);

        // Without the end's Episode too, the Correction covers what its own
        // Episode stated, and the period outside that stays.
        w.undo(e3, erase).await;
        assert_eq!(
            w.corrections(edge).await,
            [(e2, span(Some(2016), Some(2030)))],
            "erase: {erase}"
        );
        assert_eq!(w.holds(edge, &years).await, [2032], "erase: {erase}");
    }
}

/// A side the correcting Episode states no bound for is open once its
/// suppliers are gone, though it stated the other. A bound it states at the
/// instant of the Version's is its own, and nothing is borrowed for it.
#[tokio::test]
async fn a_side_the_correcting_episode_leaves_unstated_is_open_without_its_suppliers() {
    let w = World::new().await;
    let (older, e1, e2) = (
        w.episode(2017, 0).await,
        w.episode(2019, 0).await,
        w.episode(2020, 0).await,
    );
    let edge = w.edge(e1, span(Some(2018), Some(2025))).await;
    w.another_stint(edge, older, 2030).await;
    let v = w.version(edge, 2020).await;
    w.correcting(
        edge,
        e2,
        (Some(2018), None),
        json!({ "from": side(v, "from"), "to": side(v, "to") }),
    )
    .await
    .unwrap();
    assert_eq!(w.borrowed().await, [(e1, "to".to_owned())]);
    assert_eq!(w.holds(edge, &YEARS).await, [2030]);

    w.erase(e1).await;
    assert_eq!(w.corrections(edge).await, [(e2, span(Some(2018), None))]);
    assert!(w.holds(edge, &YEARS).await.is_empty());
}

/// Both bounds the call states equal the Version's, so both are its own.
#[tokio::test]
async fn a_correction_that_states_the_bounds_it_names_borrows_neither() {
    let w = World::new().await;
    let (e1, e2) = (w.episode(2019, 0).await, w.episode(2020, 0).await);
    let edge = w.edge(e1, span(Some(2018), Some(2025))).await;
    let v = w.version(edge, 2020).await;
    let own = span(Some(2018), Some(2025));
    w.correcting(
        edge,
        e2,
        (Some(2018), Some(2025)),
        json!({ "from": side(v, "from"), "to": side(v, "to") }),
    )
    .await
    .unwrap();
    assert_eq!(w.borrowed().await, []);
    w.erase(e1).await;
    assert_eq!(w.corrections(edge).await, [(e2, own)]);
}

/// Only a Correction borrows on a side it states. A repeat that states a wider
/// bound and names the Version's keeps its own, as #628 has it.
#[tokio::test]
async fn a_write_that_is_no_correction_borrows_nothing_on_a_side_it_states() {
    let w = World::new().await;
    let (e1, e2) = (w.episode(2019, 0).await, w.episode(2020, 0).await);
    let edge = w.edge(e1, span(Some(2018), Some(2025))).await;
    let v = w.version(edge, 2020).await;
    w.borrowing(
        edge,
        e2,
        (Some(2016), Some(2030)),
        json!({ "from": side(v, "from"), "to": side(v, "to") }),
    )
    .await
    .unwrap();
    assert_eq!(w.borrowed().await, []);
    assert_eq!(w.valid_time(edge, 2020).await, span(Some(2016), Some(2030)));
}

/// Under ranked merge the borrowed bound applies over the wider one the
/// Correction states, whichever Authority is higher, and what the Correction
/// states is left without the supplier: a period outside it stays.
#[tokio::test]
async fn under_ranked_merge_a_correction_keeps_its_wider_bounds_under_the_borrowed_ones() {
    for (stated, correcting) in [(0, 5), (3, 3), (5, 0)] {
        for erase in [true, false] {
            let case = format!("{stated} against {correcting}, erase: {erase}");
            let w = World::new().await;
            w.ranked_kind().await;
            let (older, e1, e2) = (
                w.episode(2017, 0).await,
                w.episode(2019, stated).await,
                w.episode(2020, correcting).await,
            );
            let edge = w.edge_of("employs", e1, span(Some(2018), Some(2025))).await;
            w.another_stint(edge, older, 2026).await;
            let v = w.version(edge, 2020).await;
            w.correcting(
                edge,
                e2,
                (Some(2016), Some(2030)),
                json!({ "from": side(v, "from"), "to": side(v, "to") }),
            )
            .await
            .unwrap();
            assert_eq!(
                w.corrections(edge).await,
                [(e2, span(Some(2018), Some(2025)))],
                "{case}"
            );
            // A Correction of a lower Authority is held, and the Version stays.
            let years = [2017, 2020, 2026, 2031];
            let standing: &[i16] = if correcting < stated {
                &[2020, 2026, 2031]
            } else {
                &[2026, 2031]
            };
            assert_eq!(w.holds(edge, &years).await, standing, "{case}");

            w.undo(e1, erase).await;
            assert_eq!(
                w.corrections(edge).await,
                [(e2, span(Some(2016), Some(2030)))],
                "{case}"
            );
            assert_eq!(w.holds(edge, &years).await, [2031], "{case}");
        }
    }
}

/// A bound that stands while either of two Episodes states it: both are
/// suppliers, and the Store finds them.
#[tokio::test]
async fn a_borrowed_bound_two_episodes_state_stays_while_either_remains() {
    let w = World::new().await;
    let (e1, e2, e3) = (
        w.episode(2019, 0).await,
        w.episode(2020, 0).await,
        w.episode(2019, 0).await,
    );
    let edge = w.edge(e1, span(Some(2018), Some(2025))).await;
    // Episode 3 states the same start.
    w.caller()
        .write_edge(
            w.tenant,
            edge,
            &Patch::new(e3, span(Some(2018), None), Map::new()),
        )
        .await
        .unwrap();
    w.correct_both_sides(edge, e2, 2020).await;
    assert_eq!(
        w.borrowed().await,
        [
            (e1, "from".to_owned()),
            (e1, "to".to_owned()),
            (e3, "from".to_owned())
        ]
    );
    w.erase(e1).await;
    assert_eq!(w.corrections(edge).await, [(e2, span(Some(2018), None))]);
    w.erase(e3).await;
    assert_eq!(w.corrections(edge).await, [(e2, ValidTime::UNKNOWN)]);
}

/// A Retract Episode of one of two suppliers leaves the bound the other
/// stated in the listing, and a Retract Episode of the second leaves none:
/// the listing hides the bounds of a retracted Episode and no other's.
#[tokio::test]
async fn a_retract_episode_of_one_of_two_suppliers_leaves_the_bound_the_other_stated() {
    let w = World::new().await;
    let (e1, e2, e3) = (
        w.episode(2019, 0).await,
        w.episode(2020, 0).await,
        w.episode(2019, 0).await,
    );
    let edge = w.edge(e1, span(Some(2018), Some(2025))).await;
    // Episode 3 states the same start.
    w.caller()
        .write_edge(
            w.tenant,
            edge,
            &Patch::new(e3, span(Some(2018), None), Map::new()),
        )
        .await
        .unwrap();
    w.correct_both_sides(edge, e2, 2020).await;
    w.caller().retract_episode(w.tenant, e1).await.unwrap();
    assert_eq!(w.corrections(edge).await, [(e2, span(Some(2018), None))]);
    w.caller().retract_episode(w.tenant, e3).await.unwrap();
    assert_eq!(w.corrections(edge).await, [(e2, ValidTime::UNKNOWN)]);
}

/// The Edge needs a current Version over the Valid time the Correction
/// replaces, and the bounds it borrows are that time, not the open bounds it
/// stores.
#[tokio::test]
async fn a_correction_that_borrows_needs_a_version_over_the_instants_it_borrows() {
    let w = World::new().await;
    let (e1, e2, e3) = (
        w.episode(2019, 0).await,
        w.episode(2020, 0).await,
        w.episode(2021, 0).await,
    );
    let edge = w.edge(e1, span(Some(2018), Some(2020))).await;
    let other = w.edge(e3, span(Some(2030), Some(2035))).await;
    let v = w.version(other, 2030).await;
    let message = refusal(
        w.correcting(
            edge,
            e2,
            (None, None),
            json!({ "from": side(v, "from"), "to": side(v, "to") }),
        )
        .await,
    );
    assert!(message.contains("no current Version over"), "{message}");
    assert!(w.corrections(edge).await.is_empty());
    assert!(w.borrowed().await.is_empty());
    assert_eq!(w.holds(edge, &YEARS).await, [2018]);

    // A Version that overlaps what the borrowed instants name is corrected.
    let v = w.version(edge, 2018).await;
    w.correcting(
        edge,
        e2,
        (None, Some(2021)),
        json!({ "from": side(v, "from") }),
    )
    .await
    .unwrap();
    assert_eq!(
        w.corrections(edge).await,
        [(e2, span(Some(2018), Some(2021)))]
    );
}

/// A Version side that is unknown leaves nothing to borrow, so the Correction
/// is open there and no bound is recorded.
#[tokio::test]
async fn a_correction_borrows_nothing_from_an_unknown_side() {
    let w = World::new().await;
    let (e1, e2) = (w.episode(2019, 0).await, w.episode(2020, 0).await);
    let edge = w.edge(e1, span(Some(2018), None)).await;
    w.correct_both_sides(edge, e2, 2020).await;
    assert_eq!(w.borrowed().await, [(e1, "from".to_owned())]);
    assert_eq!(w.corrections(edge).await, [(e2, span(Some(2018), None))]);
    assert!(w.holds(edge, &YEARS).await.is_empty());
}

/// The typed call: `Transaction::correct_edge_borrowing` borrows the end it
/// names and leaves the start it states.
#[tokio::test]
async fn the_transaction_call_corrects_over_the_bounds_it_borrows() {
    let w = World::new().await;
    let (e1, e2) = (w.episode(2019, 0).await, w.episode(2020, 0).await);
    let edge = w.edge(e1, span(Some(2018), Some(2025))).await;
    let version = w.version(edge, 2020).await;
    let mut nothing = Map::new();
    nothing.insert("holds".into(), Value::Null);
    let mut tx = w.caller().transaction(w.tenant).await.unwrap();
    tx.correct_edge_borrowing(
        edge,
        &Patch::new(e2, span(Some(2021), None), nothing.clone()),
        &BorrowedBounds {
            start: None,
            end: Some(BorrowedBound {
                version,
                side: BoundSide::End,
            }),
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        w.corrections(edge).await,
        [(e2, span(Some(2021), Some(2025)))]
    );
    assert_eq!(w.borrowed().await, [(e1, "to".to_owned())]);

    w.erase(e1).await;
    assert_eq!(w.corrections(edge).await, [(e2, span(Some(2021), None))]);

    // A borrow that names no side is refused.
    let mut tx = w.caller().transaction(w.tenant).await.unwrap();
    let err = tx
        .correct_edge_borrowing(
            edge,
            &Patch::new(e2, span(Some(2021), None), nothing),
            &BorrowedBounds {
                start: None,
                end: None,
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, gnomon::Error::InvalidWrite(_)), "{err:?}");
}

/// `list_statements` says what a Correction states and borrowed, and a real
/// statement by another Episode that moves the bound where the Correction
/// begins changes the Versions and not the row. E3 moves the end of the
/// Version that stops where the Correction starts, and the Correction's
/// Contributions, which begin there, start with it.
#[tokio::test]
async fn a_statement_that_moves_the_start_a_correction_states_does_not_change_the_listing() {
    let w = World::new().await;
    let (e1, e2, e3) = (
        w.episode(2019, 0).await,
        w.episode(2020, 0).await,
        w.episode(2021, 0).await,
    );
    let edge = w.edge(e1, span(Some(2018), Some(2025))).await;
    let v = w.version(edge, 2020).await;
    w.correcting(edge, e2, (Some(2021), None), json!({ "to": side(v, "to") }))
        .await
        .unwrap();
    assert_eq!(w.holds(edge, &[2020, 2022]).await, [2020]);
    w.state(edge, e3, BoundSide::End, Bound::At(at(2022))).await;
    assert_eq!(w.holds(edge, &[2020, 2022]).await, [2020]);
    assert_eq!(w.valid_time(edge, 2020).await.to, Bound::At(at(2022)));
    assert_eq!(
        w.corrections(edge).await,
        [(e2, span(Some(2021), Some(2025)))]
    );
}

// ---------------------------------------------------------------------------
// A Retraction borrows both bounds of the Version it retracts, and counts for
// nothing once every Episode that cited that Version is gone (#623).

/// The years the tests below read a Node at.
const NAMED: [i16; 5] = [2018, 2020, 2022, 2025, 2030];

fn name(n: &str) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("name".into(), json!(n));
    m
}

/// E1 states a name over 2019 to 2021, E3 another from 2024, and E2, whose
/// Reference time is the latest, retracts the first Version.
struct Retracted {
    w: World,
    node: NodeId,
    episodes: [EpisodeId; 3],
}

async fn retracted() -> Retracted {
    let w = World::new().await;
    let e1 = w.episode(2016, 0).await;
    let e3 = w.episode(2017, 0).await;
    let e2 = w.episode(2022, 0).await;
    let node = w.named(e1, span(Some(2019), Some(2021)), "first").await;
    w.write_name(node, e3, span(Some(2024), None), "second")
        .await;
    w.retract_node(node, e2, 2020).await;
    Retracted {
        w,
        node,
        episodes: [e1, e2, e3],
    }
}

/// Retracting E1 and erasing E1 read the same: E2's Retraction has nothing
/// left to retract, so E3's name from 2024 stays.
#[tokio::test]
async fn a_retraction_with_nothing_left_to_retract_counts_for_nothing() {
    for erase in [true, false] {
        let Retracted {
            w,
            node,
            episodes: [e1, e2, _],
        } = retracted().await;
        let before = [
            (2018, None),
            (2020, None),
            (2022, None),
            (2025, Some(json!("second"))),
            (2030, Some(json!("second"))),
        ];
        assert_eq!(w.names(node, &NAMED).await, before, "erase: {erase}");
        if erase {
            w.erase(e1).await;
        } else {
            w.caller().retract_episode(w.tenant, e1).await.unwrap();
        }
        assert_eq!(w.names(node, &NAMED).await, before, "erase: {erase}");
        // An Erasure deletes the Retraction. Retract Episode keeps it listed,
        // with no bound, since E1 supplied both.
        let listed = w.retractions(node).await;
        if erase {
            assert_eq!(listed, []);
        } else {
            assert_eq!(listed, [(e2, span(None, None))]);
        }
    }
}

/// E1 states a name from 2019 on, and E3 another from 2024, so E1's Version
/// ends where only E3 says. E2 retracts that Version.
async fn retracted_up_to_anothers_start() -> Retracted {
    let w = World::new().await;
    let e1 = w.episode(2016, 0).await;
    let e3 = w.episode(2017, 0).await;
    let e2 = w.episode(2022, 0).await;
    let node = w.named(e1, span(Some(2019), None), "first").await;
    w.write_name(node, e3, span(Some(2024), None), "second")
        .await;
    w.retract_node(node, e2, 2020).await;
    Retracted {
        w,
        node,
        episodes: [e1, e2, e3],
    }
}

#[tokio::test]
async fn a_retraction_borrows_each_bound_from_the_episode_that_stated_it() {
    let Retracted {
        w,
        node,
        episodes: [e1, e2, e3],
    } = retracted_up_to_anothers_start().await;
    assert_eq!(
        w.borrowed().await,
        [(e1, "from".to_owned()), (e3, "to".to_owned())]
    );
    assert_eq!(
        w.retractions(node).await,
        [(e2, span(Some(2019), Some(2024)))]
    );

    // Nothing but E3 stated 2024, so the Retraction has no end without it,
    // and takes E1's name from 2024 on as well.
    w.erase(e3).await;
    assert_eq!(w.retractions(node).await, [(e2, span(Some(2019), None))]);
    assert_eq!(w.rows_holding(2024).await, 0);
    assert_eq!(
        w.names(node, &NAMED).await,
        NAMED.map(|y| (y, None)).to_vec()
    );
}

/// Two Episodes state the retracted name, so both are cited. The Retraction
/// stands while either remains, and counts for nothing once both are gone.
#[tokio::test]
async fn a_retraction_stands_while_either_episode_that_cited_the_version_remains() {
    for erase in [true, false] {
        let w = World::new().await;
        let e1 = w.episode(2016, 0).await;
        let f = w.episode(2015, 0).await;
        let e3 = w.episode(2017, 0).await;
        let e2 = w.episode(2022, 0).await;
        let year_of = span(Some(2019), Some(2021));
        let node = w.named(e1, year_of, "first").await;
        w.write_name(node, f, year_of, "first").await;
        w.write_name(node, e3, span(Some(2024), None), "second")
            .await;
        w.retract_node(node, e2, 2020).await;
        for gone in [e1, f] {
            assert_eq!(
                w.names(node, &[2020, 2025]).await,
                [(2020, None), (2025, Some(json!("second")))],
                "erase: {erase}"
            );
            if erase {
                w.erase(gone).await;
            } else {
                w.caller().retract_episode(w.tenant, gone).await.unwrap();
            }
        }
        assert_eq!(
            w.names(node, &[2020, 2025]).await,
            [(2020, None), (2025, Some(json!("second")))],
            "erase: {erase}"
        );
        // Retract Episode keeps the statement listed, as it keeps every other.
        assert_eq!(w.retractions(node).await.len(), usize::from(!erase));
    }
}

/// A statement of a bound names no Contribution of a Retraction that counts
/// for nothing. E3 and E4 state the instants E1 stated, so the Retraction
/// still has both its bounds. Were its end moved to 2018 with E3's start, it
/// would be left with no Valid time and the Store would refuse the statement,
/// which it accepts once E1 is erased.
#[tokio::test]
async fn a_statement_of_a_bound_names_nothing_of_a_retraction_that_counts_for_nothing() {
    for erase in [true, false] {
        let w = World::new().await;
        let e1 = w.episode(2016, 0).await;
        let e3 = w.episode(2017, 0).await;
        let e2 = w.episode(2022, 0).await;
        let e4 = w.episode(2015, 0).await;
        let e5 = w.episode(2023, 0).await;
        let node = w.named(e1, span(Some(2019), Some(2021)), "first").await;
        w.write_name(node, e3, span(Some(2021), None), "second")
            .await;
        w.write_name(node, e4, span(Some(2017), Some(2019)), "zeroth")
            .await;
        w.retract_node(node, e2, 2020).await;
        if erase {
            w.erase(e1).await;
        } else {
            w.caller().retract_episode(w.tenant, e1).await.unwrap();
        }
        w.state_node_bound(node, e5, 2022, BoundSide::Start, 2018)
            .await;
        assert_eq!(
            w.names(node, &[2016, 2018, 2020]).await,
            [
                (2016, None),
                (2018, Some(json!("second"))),
                (2020, Some(json!("second")))
            ],
            "erase: {erase}"
        );
    }
}

/// A borrowed bound of a Retraction that counts for nothing supplies no later
/// borrow. S states the end 2025 over E1's name, and E2's Retraction borrows
/// it. Once E1 is gone, the only Episode that states 2025 about a value that
/// counts is E3, so an End of validity that borrowed it loses it with E3.
#[tokio::test]
async fn a_retraction_that_counts_for_nothing_supplies_no_borrow() {
    for erase in [true, false] {
        let w = World::new().await;
        let e1 = w.episode(2016, 0).await;
        let supplier = w.episode(2017, 0).await;
        let e2 = w.episode(2022, 0).await;
        let e3 = w.episode(2018, 0).await;
        let e4 = w.episode(2019, 0).await;
        let node = w.named(e1, span(Some(2019), Some(2021)), "first").await;
        // Another Episode's name keeps the Node once E1 is erased.
        let e0 = w.episode(2015, 0).await;
        w.write_name(node, e0, span(Some(2010), Some(2012)), "old")
            .await;
        w.state_node_bound(node, supplier, 2020, BoundSide::End, 2025)
            .await;
        w.retract_node(node, e2, 2020).await;
        if erase {
            w.erase(e1).await;
        } else {
            w.caller().retract_episode(w.tenant, e1).await.unwrap();
        }
        w.write_name(node, e3, span(Some(2022), Some(2025)), "second")
            .await;
        w.end_node(node, e4, 2023).await;
        assert_eq!(w.node_endings(node).await, [(e4, Bound::At(at(2025)))]);
        w.erase(e3).await;
        assert_eq!(
            w.node_endings(node).await,
            [(e4, Bound::Unknown)],
            "erase: {erase}"
        );
    }
}

/// A Retraction that counts for nothing holds no group of bound statements.
/// S, of Authority 5, states the start of E3's name as 2020, about its
/// Contribution and about E2's Retraction, of Authority 9, so ranked merge
/// holds the statement. Once E1 is gone the statement takes effect.
#[tokio::test]
async fn a_retraction_that_counts_for_nothing_holds_no_group_of_bound_statements() {
    for erase in [true, false] {
        let w = World::new().await;
        w.ranked_node_kind("account").await;
        let e1 = w.episode(2016, 1).await;
        let e3 = w.episode(2017, 1).await;
        let e2 = w.episode(2022, 9).await;
        let supplier = w.episode(2018, 5).await;
        let node = w
            .named_of("account", e1, span(Some(2019), Some(2021)), "first")
            .await;
        w.write_name(node, e3, span(Some(2021), None), "second")
            .await;
        w.retract_node(node, e2, 2020).await;
        w.state_node_bound(node, supplier, 2022, BoundSide::Start, 2020)
            .await;
        assert_eq!(w.names(node, &[2020]).await, [(2020, None)]);
        if erase {
            w.erase(e1).await;
        } else {
            w.caller().retract_episode(w.tenant, e1).await.unwrap();
        }
        assert_eq!(
            w.names(node, &[2020]).await,
            [(2020, Some(json!("second")))],
            "erase: {erase}"
        );
    }
}

/// An Edge's Retraction is the same, as the Pipeline writes one for
/// `retracted_by_source`.
#[tokio::test]
async fn a_retraction_of_an_edge_version_borrows_its_bounds_too() {
    for erase in [true, false] {
        let w = World::new().await;
        let e1 = w.episode(2016, 0).await;
        let e3 = w.episode(2017, 0).await;
        let e2 = w.episode(2022, 0).await;
        let edge = w.edge(e1, span(Some(2019), Some(2021))).await;
        w.caller()
            .write_edge(
                w.tenant,
                edge,
                &Patch::new(e3, span(Some(2024), None), verb("left")),
            )
            .await
            .unwrap();
        let version = w.version(edge, 2020).await;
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
        assert_eq!(
            w.borrowed().await,
            [(e1, "from".to_owned()), (e1, "to".to_owned())]
        );
        assert_eq!(w.holds(edge, &YEARS).await, [2024, 2030]);
        if erase {
            w.erase(e1).await;
        } else {
            w.caller().retract_episode(w.tenant, e1).await.unwrap();
        }
        assert_eq!(w.holds(edge, &YEARS).await, [2024, 2030], "erase: {erase}");
    }
}

/// A Version with no bounds leaves a Retraction nothing to borrow. It still
/// counts for nothing once the Episode that stated the Version is gone.
#[tokio::test]
async fn a_retraction_of_a_version_with_no_bounds_borrows_nothing() {
    for erase in [true, false] {
        let w = World::new().await;
        let e1 = w.episode(2016, 0).await;
        let e3 = w.episode(2017, 0).await;
        let e2 = w.episode(2022, 0).await;
        let node = w.named(e1, ValidTime::UNKNOWN, "first").await;
        w.retract_node(node, e2, 2020).await;
        assert!(w.borrowed().await.is_empty());
        assert_eq!(w.retractions(node).await, [(e2, span(None, None))]);
        // A name an older Episode states is hidden while E1 stands.
        w.write_name(node, e3, span(Some(2019), None), "second")
            .await;
        assert_eq!(w.names(node, &[2020]).await, [(2020, None)]);
        if erase {
            w.erase(e1).await;
        } else {
            w.caller().retract_episode(w.tenant, e1).await.unwrap();
        }
        assert_eq!(
            w.names(node, &[2020]).await,
            [(2020, Some(json!("second")))],
            "erase: {erase}"
        );
    }
}

/// A ranked merge never holds a Retraction's borrowed bounds. E1, of
/// Authority 1, wrote the Version that E2, of Authority 9, retracts. Were the
/// bounds held, the Retraction would cover all time and outrank E3's name.
#[tokio::test]
async fn a_ranked_kind_never_holds_the_borrowed_bounds_of_a_retraction() {
    let w = World::new().await;
    w.ranked_node_kind("account").await;
    let e1 = w.episode(2016, 1).await;
    let e3 = w.episode(2017, 5).await;
    let e2 = w.episode(2022, 9).await;
    let node = w
        .named_of("account", e1, span(Some(2019), Some(2021)), "first")
        .await;
    w.retract_node(node, e2, 2020).await;
    w.write_name(node, e3, span(Some(2024), None), "second")
        .await;
    assert_eq!(
        w.names(node, &[2020, 2025]).await,
        [(2020, None), (2025, Some(json!("second")))]
    );
    assert_eq!(
        w.retractions(node).await,
        [(e2, span(Some(2019), Some(2021)))]
    );
}

/// An Erasure replays each step with the Retractions that were idle at it. A
/// read at a known-at instant before E1 was retracted still finds E2's
/// Retraction in force.
#[tokio::test]
async fn a_replay_keeps_a_retraction_in_force_until_its_episodes_are_retracted() {
    let w = World::new().await;
    let e0 = w.episode(2015, 0).await;
    let e1 = w.episode(2016, 0).await;
    let e2 = w.episode(2022, 0).await;
    let node = w.named(e1, span(Some(2019), Some(2021)), "first").await;
    w.write_name(node, e0, span(Some(2010), Some(2012)), "old")
        .await;
    let version = w
        .caller()
        .read_node(w.tenant, node, AsOf::current(at(2020)))
        .await
        .unwrap()
        .unwrap()
        .id;
    let retracted = w
        .caller()
        .retract_node_version(
            w.tenant,
            node,
            &Retraction {
                episode: e2,
                version,
            },
        )
        .await
        .unwrap()
        .recorded_at;
    w.caller().retract_episode(w.tenant, e1).await.unwrap();
    w.erase(e0).await;
    let then = w
        .caller()
        .read_node(w.tenant, node, AsOf::at(at(2020), retracted))
        .await
        .unwrap();
    assert!(then.is_none(), "{then:?}");
}

/// The Episode that wrote an Edge with no dates states `holds` over all time,
/// so it cites every Version of the Edge. E2 retracts the Version E1 stated.
/// With E1 gone the Retraction still has an Episode behind it, so it stands,
/// and with its borrowed bounds gone it covers all time (ADR-0058).
#[tokio::test]
async fn a_retraction_stands_and_covers_all_time_while_an_edges_undated_writer_remains() {
    for erase in [true, false] {
        let w = World::new().await;
        let e0 = w.episode(2015, 0).await;
        let e1 = w.episode(2016, 0).await;
        let e3 = w.episode(2017, 0).await;
        let e2 = w.episode(2022, 0).await;
        let edge = w.edge(e0, ValidTime::UNKNOWN).await;
        for (episode, vt, label) in [
            (e1, span(Some(2019), Some(2021)), "joined"),
            (e3, span(Some(2024), None), "left"),
        ] {
            w.caller()
                .write_edge(w.tenant, edge, &Patch::new(episode, vt, verb(label)))
                .await
                .unwrap();
        }
        let version = w.version(edge, 2020).await;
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
        assert_eq!(
            w.holds(edge, &YEARS).await,
            [2016, 2018, 2021, 2023, 2024, 2030]
        );
        if erase {
            w.erase(e1).await;
        } else {
            w.caller().retract_episode(w.tenant, e1).await.unwrap();
        }
        assert!(w.holds(edge, &YEARS).await.is_empty(), "erase: {erase}");
    }
}

/// A Node whose Version from 2015 stands on an Episode it does not cite
/// (#587). A states "first" from 2010 on, and D ends it at 2013. B states
/// "second" from 2013 to 2015, and C states "first" again from 2015, so that
/// Version cites C alone. Retracting D gives A's name its open end back. It is
/// then in effect over the Version from 2015, which the merge keeps as it is,
/// without a Citation of A. Returns the Node, C and E, which retracts later.
async fn standing_on_an_uncited_episode(w: &World) -> (NodeId, EpisodeId, EpisodeId) {
    let a = w.episode(2010, 0).await;
    let b = w.episode(2013, 0).await;
    let c = w.episode(2015, 0).await;
    let d = w.episode(2016, 0).await;
    let e = w.episode(2022, 0).await;
    let node = w.named(a, span(Some(2010), None), "first").await;
    w.state_node_bound(node, d, 2011, BoundSide::End, 2013)
        .await;
    w.write_name(node, b, span(Some(2013), Some(2015)), "second")
        .await;
    w.write_name(node, c, span(Some(2015), None), "first").await;
    w.caller().retract_episode(w.tenant, d).await.unwrap();
    (node, c, e)
}

/// A Retraction stands while an Episode that states the Version's value does,
/// whether or not the Version cites it. Here the Version cites C alone, and A
/// states the value too.
#[tokio::test]
async fn a_retraction_stands_while_an_episode_its_version_does_not_cite_states_the_value() {
    for erase in [true, false] {
        let w = World::new().await;
        let (node, c, e) = standing_on_an_uncited_episode(&w).await;
        w.retract_node(node, e, 2016).await;
        assert_eq!(w.names(node, &[2016]).await, [(2016, None)]);
        if erase {
            w.erase(c).await;
        } else {
            w.caller().retract_episode(w.tenant, c).await.unwrap();
        }
        assert_eq!(
            w.names(node, &[2016]).await,
            [(2016, None)],
            "erase: {erase}"
        );
    }
}

/// A Version kept current by an Episode it does not cite can cite a retracted
/// Episode alone. A Retraction of it still takes effect.
#[tokio::test]
async fn a_version_that_cites_only_a_retracted_episode_can_be_retracted() {
    let w = World::new().await;
    let (node, c, e) = standing_on_an_uncited_episode(&w).await;
    w.caller().retract_episode(w.tenant, c).await.unwrap();
    assert_eq!(w.names(node, &[2016]).await, [(2016, Some(json!("first")))]);
    w.retract_node(node, e, 2016).await;
    assert_eq!(w.names(node, &[2016]).await, [(2016, None)]);
}

/// A Retraction stands for every Episode its Version cited, also one that no
/// longer states the value (ADR-0058). D stretches A's name to 2030, so the
/// Version from 2015 cites A, and C states the same name there. Retracting D
/// takes A's name back to 2013, and the Version stands on C and still cites A.
/// With C gone the Retraction stands for A, and an older name stays hidden.
/// Once A is gone too it counts for nothing.
#[tokio::test]
async fn a_retraction_stands_for_an_episode_its_version_cites_that_no_longer_states_the_value() {
    for erase in [true, false] {
        let w = World::new().await;
        let a = w.episode(2010, 0).await;
        let b = w.episode(2013, 0).await;
        let c = w.episode(2015, 0).await;
        let d = w.episode(2016, 0).await;
        let older = w.episode(2005, 0).await;
        let e = w.episode(2022, 0).await;
        let later = span(Some(2015), Some(2030));
        let node = w.named(a, span(Some(2010), Some(2013)), "first").await;
        w.state_node_bound(node, d, 2011, BoundSide::End, 2030)
            .await;
        w.write_name(node, b, span(Some(2013), Some(2015)), "second")
            .await;
        w.write_name(node, c, later, "first").await;
        w.write_name(node, older, later, "older").await;
        w.caller().retract_episode(w.tenant, d).await.unwrap();
        assert_eq!(w.names(node, &[2016]).await, [(2016, Some(json!("first")))]);
        w.retract_node(node, e, 2016).await;
        for (gone, name) in [(c, None), (a, Some(json!("older")))] {
            assert_eq!(w.names(node, &[2016]).await, [(2016, None)]);
            if erase {
                w.erase(gone).await;
            } else {
                w.caller().retract_episode(w.tenant, gone).await.unwrap();
            }
            assert_eq!(
                w.names(node, &[2016]).await,
                [(2016, name)],
                "erase: {erase}"
            );
        }
    }
}

/// A Node's undated writer keeps a Retraction standing as an Edge's does. E0
/// states the name with no dates, and E1 an Alias over 2019 to 2021, so the
/// Version E2 retracts cites both. With E1 gone the Retraction stands for E0,
/// has lost both borrowed bounds, and removes E0's name from all time.
#[tokio::test]
async fn a_retraction_stands_and_covers_all_time_while_a_nodes_undated_writer_remains() {
    for erase in [true, false] {
        let w = World::new().await;
        let e0 = w.episode(2015, 0).await;
        let e1 = w.episode(2016, 0).await;
        let e2 = w.episode(2022, 0).await;
        let node = w.named(e0, ValidTime::UNKNOWN, "first").await;
        let mut aliases = Map::new();
        aliases.insert("aliases".into(), json!(["other"]));
        let patch = Patch::new(e1, span(Some(2019), Some(2021)), aliases);
        w.caller().write_node(w.tenant, node, &patch).await.unwrap();
        w.retract_node(node, e2, 2020).await;
        let first = Some(json!("first"));
        assert_eq!(
            w.names(node, &[2018, 2020, 2025]).await,
            [(2018, first.clone()), (2020, None), (2025, first)]
        );
        if erase {
            w.erase(e1).await;
        } else {
            w.caller().retract_episode(w.tenant, e1).await.unwrap();
        }
        assert_eq!(
            w.names(node, &[2018, 2020, 2025]).await,
            [(2018, None), (2020, None), (2025, None)],
            "erase: {erase}"
        );
    }
}

/// An Edge's Version can hold no value but that the Edge holds, which the
/// model and the comparison never retract. The Retraction borrows its bounds
/// and counts for nothing in the same way.
#[tokio::test]
async fn a_retraction_of_an_edge_version_with_no_values_does_the_same() {
    for erase in [true, false] {
        let w = World::new().await;
        w.ranked_kind().await;
        let e1 = w.episode(2016, 0).await;
        let e3 = w.episode(2017, 0).await;
        let e2 = w.episode(2022, 0).await;
        let (source, target) = (w.node(e3).await, w.node(e3).await);
        let new = NewEdge {
            tenant: Some(w.tenant),
            scope: Scope::new(SCOPE),
            kind: "employs".into(),
            source,
            target,
        };
        let patch = Patch::new(e1, span(Some(2019), Some(2021)), Map::new());
        let edge = w.caller().create_edge(&new, &patch).await.unwrap().0;
        w.caller()
            .write_edge(
                w.tenant,
                edge,
                &Patch::new(e3, span(Some(2024), None), Map::new()),
            )
            .await
            .unwrap();
        let version = w.version(edge, 2020).await;
        let retraction = Retraction {
            episode: e2,
            version,
        };
        w.caller()
            .retract_edge_version(w.tenant, edge, &retraction)
            .await
            .unwrap();
        assert_eq!(
            w.borrowed().await,
            [(e1, "from".to_owned()), (e1, "to".to_owned())]
        );
        assert_eq!(w.holds(edge, &YEARS).await, [2024, 2030]);
        if erase {
            w.erase(e1).await;
        } else {
            w.caller().retract_episode(w.tenant, e1).await.unwrap();
        }
        assert_eq!(w.holds(edge, &YEARS).await, [2024, 2030], "erase: {erase}");
    }
}

/// The instant of a bound, whatever its precision, and `None` where unknown.
fn instant(bound: Bound) -> Option<Timestamp> {
    match bound {
        Bound::At(at) | Bound::Period { at, .. } => Some(at),
        _ => None,
    }
}

/// How a later Episode states "since 2019" of an Edge that holds since then:
/// by a statement of the Version's start, which changes no bound, by a write,
/// by a Correction, or by a repeat that states the start and borrows the end.
#[derive(Clone, Copy, Debug)]
enum Again {
    Statement,
    Write,
    Correction,
    Repeat,
}

/// A later Episode that states a borrowed instant supplies it too (#626). E1
/// says "since 2019", E2 repeats with no date and borrows it, and E3 then says
/// "since 2019". So the start stays while E1 or E3 stands.
#[tokio::test]
async fn a_later_statement_of_a_borrowed_start_supplies_it() {
    for how in [
        Again::Statement,
        Again::Write,
        Again::Correction,
        Again::Repeat,
    ] {
        for erase in [true, false] {
            let w = World::new().await;
            let e1 = w.episode(2019, 0).await;
            let e2 = w.episode(2021, 0).await;
            let e3 = w.episode(2023, 0).await;
            let since = ValidTime {
                from: year(2019),
                to: Bound::Unknown,
            };
            let edge = w.edge(e1, since).await;
            w.repeat(edge, e2, 2020).await;
            match how {
                Again::Statement => w.state(edge, e3, BoundSide::Start, year(2019)).await,
                Again::Write => {
                    let patch = Patch::new(e3, since, verb("works at"));
                    w.caller().write_edge(w.tenant, edge, &patch).await.unwrap();
                }
                Again::Correction => {
                    let patch = Patch::new(e3, since, verb("works at"));
                    w.caller()
                        .correct_edge(w.tenant, edge, &patch)
                        .await
                        .unwrap();
                }
                Again::Repeat => {
                    let v = w.version(edge, 2020).await;
                    let borrow = json!({ "to": side(v, "to") });
                    w.borrowing(edge, e3, (Some(2019), None), borrow)
                        .await
                        .unwrap();
                }
            }
            w.undo(e1, erase).await;
            let why = format!("{how:?}, erase: {erase}");
            assert_eq!(instant(w.start(edge, 2020).await), Some(at(2019)), "{why}");
            assert_eq!(w.holds(edge, &YEARS).await, [2020, 2021, 2023, 2024, 2030]);
            w.undo(e3, erase).await;
            assert_eq!(w.start(edge, 2020).await, Bound::Unknown, "{why}");
        }
    }
}

/// An End of validity states its instant, so it supplies an end already
/// borrowed there. E2 repeats E1's Edge and borrows its end, 2024. A later
/// write of an older Episode takes the Edge on to 2030, and E3 ends it at
/// 2024. So E2's part still ends then while E1 or E3 stands.
#[tokio::test]
async fn an_end_of_validity_at_a_borrowed_end_supplies_it() {
    for erase in [true, false] {
        let w = World::new().await;
        let e1 = w.episode(2019, 0).await;
        let e2 = w.episode(2021, 0).await;
        let e3 = w.episode(2020, 0).await;
        let older = w.episode(2016, 0).await;
        let edge = w.edge(e1, span(Some(2019), Some(2024))).await;
        w.repeat(edge, e2, 2020).await;
        let more = Patch::new(older, span(Some(2023), Some(2030)), verb("works at"));
        w.caller().write_edge(w.tenant, edge, &more).await.unwrap();
        w.end_edge(edge, e3, 2024).await;
        w.undo(e1, erase).await;
        assert_eq!(w.holds(edge, &[2023, 2026]).await, [2023], "erase: {erase}");
        w.undo(e3, erase).await;
        assert_eq!(w.holds(edge, &[2023, 2026]).await, [2023, 2026]);
    }
}

/// A later statement can move the Contributions that borrowed past the instant
/// they borrowed. A further Episode that states the instant still writes, and
/// supplies it: E2 repeats E1's 2019 to 2024, and E4 then moves the start to
/// 2018 and the end to 2019, so the Edge holds no longer past 2019. E3 writes
/// from 2019. With E4 gone, E2's part starts at 2019 while E1 or E3 stands.
#[tokio::test]
async fn a_statement_supplies_a_bound_a_later_statement_moved_past() {
    let w = World::new().await;
    let e1 = w.episode(2019, 0).await;
    let e2 = w.episode(2021, 0).await;
    let e4 = w.episode(2022, 0).await;
    let e3 = w.episode(2023, 0).await;
    let edge = w.edge(e1, span(Some(2019), Some(2024))).await;
    w.repeat(edge, e2, 2020).await;
    w.state(edge, e4, BoundSide::Start, Bound::At(at(2018)))
        .await;
    let v = w.version(edge, 2018).await;
    let end = BoundStatement {
        episode: e4,
        version: v,
        side: BoundSide::End,
        bound: Bound::At(at(2019)),
    };
    w.caller()
        .state_edge_bound(w.tenant, edge, &end)
        .await
        .unwrap();
    let patch = Patch::new(e3, span(Some(2019), Some(2024)), verb("works at"));
    w.caller().write_edge(w.tenant, edge, &patch).await.unwrap();
    assert_eq!(w.holds(edge, &YEARS).await, [2018, 2020, 2021, 2023]);
    w.erase(e1).await;
    w.erase(e4).await;
    assert_eq!(w.start(edge, 2020).await, Bound::At(at(2019)));
    assert_eq!(w.holds(edge, &YEARS).await, [2020, 2021, 2023]);
}

/// Under ranked merge an Episode of lower Authority than the supplier's is a
/// supplier too, and its statement of a finer precision, which the merge
/// holds, changes no read. Erasing it changes none either. With the higher
/// Episode gone, the start it supplies keeps the precision the bound had.
#[tokio::test]
async fn a_later_supplier_of_a_lower_authority_and_a_finer_precision_changes_no_read() {
    for erase in [true, false] {
        for gone_first in ["lower", "higher"] {
            let w = World::new().await;
            w.ranked_kind().await;
            let e1 = w.episode(2019, 5).await;
            let e2 = w.episode(2021, 5).await;
            let e3 = w.episode(2023, 0).await;
            let since = ValidTime {
                from: year(2019),
                to: Bound::Unknown,
            };
            let edge = w.edge_of("employs", e1, since).await;
            w.repeat(edge, e2, 2020).await;
            w.state(edge, e3, BoundSide::Start, Bound::At(at(2019)))
                .await;
            assert_eq!(w.start(edge, 2020).await, year(2019));
            assert_eq!(
                w.borrowed_precisions("from").await,
                [(e1, "year".to_owned()), (e3, "year".to_owned())]
            );
            let why = format!("{gone_first} first, erase: {erase}");
            if gone_first == "lower" {
                w.undo(e3, erase).await;
                assert_eq!(w.start(edge, 2020).await, year(2019), "{why}");
                w.undo(e1, erase).await;
                assert_eq!(w.start(edge, 2020).await, Bound::Unknown, "{why}");
            } else {
                w.undo(e1, erase).await;
                assert_eq!(w.start(edge, 2020).await, year(2019), "{why}");
            }
        }
    }
}

/// A later supplier of a coarser precision changes no read while the finer
/// one stands, and gives its own once it is alone. E1 states the start as an
/// instant and E3 as the year 2019.
#[tokio::test]
async fn a_later_supplier_of_a_coarser_precision_gives_it_once_alone() {
    let w = World::new().await;
    let e1 = w.episode(2019, 0).await;
    let e2 = w.episode(2021, 0).await;
    let e3 = w.episode(2023, 0).await;
    let edge = w.edge(e1, span(Some(2019), None)).await;
    w.repeat(edge, e2, 2020).await;
    let patch = Patch::new(
        e3,
        ValidTime {
            from: year(2019),
            to: Bound::Unknown,
        },
        verb("works at"),
    );
    w.caller().write_edge(w.tenant, edge, &patch).await.unwrap();
    assert_eq!(w.start(edge, 2020).await, Bound::At(at(2019)));
    w.erase(e1).await;
    assert_eq!(w.start(edge, 2020).await, year(2019));
}

/// A later supplier that states the instant twice, coarser first, supplies it
/// in the finer precision, as two suppliers at the time of the borrow would.
#[tokio::test]
async fn a_later_supplier_that_states_a_finer_precision_again_supplies_it() {
    let w = World::new().await;
    let e1 = w.episode(2019, 0).await;
    let e2 = w.episode(2021, 0).await;
    let e3 = w.episode(2023, 0).await;
    let edge = w.edge(e1, span(Some(2019), None)).await;
    w.repeat(edge, e2, 2020).await;
    let from = |bound| ValidTime {
        from: bound,
        to: Bound::Unknown,
    };
    for bound in [year(2019), Bound::At(at(2019)), Bound::At(at(2019))] {
        let patch = Patch::new(e3, from(bound), verb("works at"));
        w.caller().write_edge(w.tenant, edge, &patch).await.unwrap();
    }
    assert_eq!(
        w.borrowed_precisions("from").await,
        [
            (e1, "instant".to_owned()),
            (e3, "instant".to_owned()),
            (e3, "year".to_owned())
        ]
    );
    w.erase(e1).await;
    assert_eq!(w.start(edge, 2020).await, Bound::At(at(2019)));
}

/// An Episode that states an instant after its only supplier is retracted or
/// erased supplies nothing: no bound is borrowed there any more. So both leave
/// the same.
#[tokio::test]
async fn a_statement_after_the_supplier_is_gone_adds_no_supplier() {
    for erase in [true, false] {
        let w = World::new().await;
        let e1 = w.episode(2019, 0).await;
        let e2 = w.episode(2021, 0).await;
        let e3 = w.episode(2023, 0).await;
        let edge = w.edge(e1, span(Some(2019), None)).await;
        w.repeat(edge, e2, 2020).await;
        w.undo(e1, erase).await;
        let patch = Patch::new(e3, span(Some(2019), None), verb("works at"));
        w.caller().write_edge(w.tenant, edge, &patch).await.unwrap();
        let by_e3 = w.borrowed().await.iter().any(|(e, _)| *e == e3);
        assert!(!by_e3, "erase: {erase}");
        assert_eq!(w.start(edge, 2016).await, Bound::Unknown, "erase: {erase}");
    }
}

/// A retracted Episode states nothing, so it gains no borrowed bound, and a
/// statement of the bound a Version has, which stores nothing, is still
/// accepted.
#[tokio::test]
async fn a_retracted_episode_that_states_a_borrowed_bound_supplies_nothing() {
    let w = World::new().await;
    let e1 = w.episode(2019, 0).await;
    let e2 = w.episode(2021, 0).await;
    let e3 = w.episode(2023, 0).await;
    let edge = w.edge(e1, span(Some(2019), None)).await;
    w.repeat(edge, e2, 2020).await;
    w.undo(e3, false).await;
    w.state(edge, e3, BoundSide::Start, Bound::At(at(2019)))
        .await;
    assert_eq!(w.borrowed().await, [(e1, "from".to_owned())]);
}

/// An Episode Retraction stops only its own Episode's supply: with another
/// Episode of the Tenant retracted, a later statement still supplies.
#[tokio::test]
async fn a_retraction_of_another_episode_stops_no_later_supplier() {
    let w = World::new().await;
    let e1 = w.episode(2019, 0).await;
    let e2 = w.episode(2021, 0).await;
    let e3 = w.episode(2023, 0).await;
    let other = w.episode(2018, 0).await;
    let edge = w.edge(e1, span(Some(2019), None)).await;
    w.repeat(edge, e2, 2020).await;
    w.undo(other, false).await;
    w.state(edge, e3, BoundSide::Start, Bound::At(at(2019)))
        .await;
    w.undo(e1, true).await;
    assert_eq!(w.start(edge, 2020).await, Bound::At(at(2019)));
    assert_eq!(w.borrowed().await, [(e3, "from".to_owned())]);
}

/// An Episode that states a borrowed instant twice, at one precision, gains
/// one borrowed bound.
#[tokio::test]
async fn an_episode_that_states_a_borrowed_bound_twice_supplies_it_once() {
    let w = World::new().await;
    let e1 = w.episode(2019, 0).await;
    let e2 = w.episode(2021, 0).await;
    let e3 = w.episode(2023, 0).await;
    let edge = w.edge(e1, span(Some(2019), None)).await;
    w.repeat(edge, e2, 2020).await;
    let admin = w.db.admin().await;
    let mut counts = Vec::new();
    for _ in 0..2 {
        w.state(edge, e3, BoundSide::Start, Bound::At(at(2019)))
            .await;
        let rows = admin
            .query_typed(
                "select count(*) from gnomon.bound_statement where borrowed and episode_id = $1",
                &[(&e3.0, Type::UUID)],
            )
            .await
            .unwrap();
        counts.push(rows[0].get::<_, i64>(0));
    }
    // One for each Contribution of the repeat.
    assert!(counts[0] > 0, "{counts:?}");
    assert_eq!(counts[1], counts[0]);
}

/// A statement that moves a borrowed bound to another instant states that one
/// and not the old one, so it supplies nothing at the old instant. With the
/// statement's Episode retracted the Version has the borrowed start again,
/// which holds only while E1 does.
#[tokio::test]
async fn a_statement_that_moves_a_borrowed_bound_supplies_nothing_at_the_old_instant() {
    let w = World::new().await;
    let e1 = w.episode(2019, 0).await;
    let e2 = w.episode(2021, 0).await;
    let e3 = w.episode(2023, 0).await;
    let edge = w.edge(e1, span(Some(2019), None)).await;
    w.repeat(edge, e2, 2020).await;
    w.state(edge, e3, BoundSide::Start, Bound::At(at(2018)))
        .await;
    assert_eq!(w.borrowed().await, [(e1, "from".to_owned())]);
    w.undo(e1, true).await;
    w.undo(e3, false).await;
    assert_eq!(w.start(edge, 2016).await, Bound::Unknown);
}

/// A later supplier supplies a repeat made after it too: the borrow finds it
/// by what it states, on its own Contribution or on the one it joined.
#[tokio::test]
async fn a_later_supplier_supplies_a_repeat_of_the_repeat() {
    let w = World::new().await;
    let e1 = w.episode(2019, 0).await;
    let e2 = w.episode(2021, 0).await;
    let e3 = w.episode(2023, 0).await;
    let e4 = w.episode(2024, 0).await;
    let edge = w.edge(e1, span(Some(2019), None)).await;
    w.repeat(edge, e2, 2020).await;
    w.state(edge, e3, BoundSide::Start, Bound::At(at(2019)))
        .await;
    w.repeat(edge, e4, 2020).await;
    w.erase(e1).await;
    w.erase(e2).await;
    assert_eq!(w.start(edge, 2020).await, Bound::At(at(2019)));
    w.erase(e3).await;
    assert_eq!(w.start(edge, 2020).await, Bound::Unknown);
}

/// A bound borrowed from another Edge gains a supplier from a statement about
/// the Edge that borrowed it. E2's older Edge ends in 2024, where E1's other
/// Edge starts, and E3 then states that end.
#[tokio::test]
async fn a_statement_of_an_end_borrowed_from_another_edge_supplies_it() {
    for erase in [true, false] {
        let w = World::new().await;
        let e1 = w.episode(2019, 0).await;
        let e2 = w.episode(2021, 0).await;
        let e3 = w.episode(2023, 0).await;
        let source = w.edge(e1, span(Some(2024), None)).await;
        let older = w.edge(e2, span(Some(2019), Some(2020))).await;
        let v = w.version(source, 2024).await;
        let borrow = json!({ "to": side(v, "from") });
        w.borrowing(older, e2, (Some(2016), None), borrow)
            .await
            .unwrap();
        w.state(older, e3, BoundSide::End, Bound::At(at(2024)))
            .await;
        w.undo(e1, erase).await;
        assert_eq!(w.holds(older, &[2023, 2024]).await, [2023], "{erase}");
        w.undo(e3, erase).await;
        assert_eq!(w.holds(older, &[2023, 2024]).await, [2023, 2024], "{erase}");
    }
}

/// A statement about one Edge supplies nothing another Edge borrowed from it:
/// a new Edge's end taken from where another Edge starts stays the other
/// Edge's Episodes' (#625).
#[tokio::test]
async fn a_statement_about_another_edge_adds_no_supplier() {
    let w = World::new().await;
    let e1 = w.episode(2019, 0).await;
    let e2 = w.episode(2021, 0).await;
    let e3 = w.episode(2023, 0).await;
    let source = w.edge(e1, span(Some(2024), None)).await;
    let older = w.edge(e1, span(Some(2019), None)).await;
    let v = w.version(source, 2024).await;
    w.borrowing(
        older,
        e2,
        (Some(2016), None),
        json!({ "to": side(v, "from") }),
    )
    .await
    .unwrap();
    let statement = BoundStatement {
        episode: e3,
        version: v,
        side: BoundSide::Start,
        bound: Bound::At(at(2024)),
    };
    w.caller()
        .state_edge_bound(w.tenant, source, &statement)
        .await
        .unwrap();
    assert_eq!(w.borrowed().await, [(e1, "to".to_owned())]);
}

/// The Episode that borrowed supplies the bound too once it states it: after a
/// repeat of E1's Edge, E2 says "since 2019" itself.
#[tokio::test]
async fn the_borrowing_episode_that_states_the_bound_supplies_it() {
    let w = World::new().await;
    let e1 = w.episode(2019, 0).await;
    let e2 = w.episode(2021, 0).await;
    let edge = w.edge(e1, span(Some(2019), None)).await;
    w.repeat(edge, e2, 2020).await;
    w.state(edge, e2, BoundSide::Start, Bound::At(at(2019)))
        .await;
    w.erase(e1).await;
    assert_eq!(w.start(edge, 2020).await, Bound::At(at(2019)));
    w.erase(e2).await;
    assert!(w.holds(edge, &YEARS).await.is_empty());
}

/// A Node's borrowed end gains a supplier in the same way, and
/// `list_statements` keeps showing it. E2 ends E1's name at 2021 and so
/// borrows the end, 2025, and E3 writes a name from 2025.
#[tokio::test]
async fn a_later_write_of_a_node_supplies_the_end_an_end_of_validity_borrowed() {
    for erase in [true, false] {
        let w = World::new().await;
        let e1 = w.episode(2019, 0).await;
        let e2 = w.episode(2021, 0).await;
        let e3 = w.episode(2018, 0).await;
        let node = w.named(e1, span(Some(2019), Some(2025)), "first").await;
        w.end_node(node, e2, 2021).await;
        w.write_name(node, e3, span(Some(2025), Some(2030)), "later")
            .await;
        w.undo(e1, erase).await;
        let ended = w
            .caller()
            .list_node_statements(w.tenant, node)
            .await
            .unwrap();
        let ended: Vec<_> = ended.iter().map(|s| (s.episode, s.valid_time)).collect();
        assert_eq!(
            ended,
            [(e2, span(Some(2021), Some(2025)))],
            "erase: {erase}"
        );
    }
}

/// The orders in which three Episodes can be undone.
const ORDERS: [[usize; 3]; 6] = [
    [0, 1, 2],
    [0, 2, 1],
    [1, 0, 2],
    [1, 2, 0],
    [2, 0, 1],
    [2, 1, 0],
];

/// Whether each of three undoings in turn is an Erasure or an Episode
/// Retraction: all of one kind, or each kind after the other.
const UNDOINGS: [[bool; 3]; 4] = [
    [true, true, true],
    [false, false, false],
    [true, false, true],
    [false, true, false],
];

/// Every order of undoing the Episode that stated an Edge's start (E1), the
/// one that borrowed it (E2) and the later supplier (E3), under latest-wins
/// and under ranked merge, where E3 ranks below both. E3 changes no read. The
/// start of E2's part stays while E1 or E3 stands and is unknown after.
#[tokio::test]
async fn a_later_supplier_of_an_edge_holds_in_every_order_of_undoing() {
    let w = World::new().await;
    for kind in w.edge_kinds_of_both_rules().await {
        for how in [Again::Statement, Again::Write] {
            for order in ORDERS {
                for undoing in UNDOINGS {
                    let why = format!("{kind}, {how:?}, {order:?}, erase: {undoing:?}");
                    let episodes = [
                        w.episode(2019, 5).await,
                        w.episode(2021, 5).await,
                        w.episode(2023, 0).await,
                    ];
                    let [e1, e2, e3] = episodes;
                    let edge = w.edge_of(kind, e1, span(Some(2019), None)).await;
                    w.repeat(edge, e2, 2020).await;
                    let before = w.valid_time(edge, 2020).await;
                    if matches!(how, Again::Statement) {
                        w.state(edge, e3, BoundSide::Start, Bound::At(at(2019)))
                            .await;
                    } else {
                        let patch = Patch::new(e3, span(Some(2019), None), verb("works at"));
                        w.caller().write_edge(w.tenant, edge, &patch).await.unwrap();
                    }
                    assert_eq!(w.valid_time(edge, 2020).await, before, "{why}");
                    assert_eq!(w.holds(edge, &[2018, 2020]).await, [2020], "{why}");
                    let mut stands = [true; 3];
                    for (gone, erase) in order.into_iter().zip(undoing) {
                        w.undo(episodes[gone], erase).await;
                        stands[gone] = false;
                        let [first, borrowed, later] = stands;
                        let expected: &[i16] = if borrowed && !first && !later {
                            &[2018, 2020]
                        } else if borrowed || first || later && matches!(how, Again::Write) {
                            &[2020]
                        } else {
                            // A statement gives no value of its own.
                            &[]
                        };
                        let holds = w.holds(edge, &[2018, 2020]).await;
                        assert_eq!(holds, expected, "{why}, after {gone}");
                    }
                }
            }
        }
    }
}

/// The same for a Node, whose end an End of validity borrows. E0 names it
/// "old" over 2016 to 2030, E1 names it "first" over 2019 to 2025, and E2 ends
/// that at 2021 and so borrows 2025. E3, of a lower Authority than E1 and E2,
/// then states 2025 as the start of "old", by a statement or by a write. So
/// "old" shows again from 2025 while E1 or E3 stands, and is hidden after.
#[tokio::test]
async fn a_later_supplier_of_a_node_holds_in_every_order_of_undoing() {
    const AT: [i16; 4] = [2018, 2020, 2023, 2026];
    let w = World::new().await;
    for kind in w.node_kinds_of_both_rules().await {
        for how in [Again::Statement, Again::Write] {
            for order in ORDERS {
                for undoing in UNDOINGS {
                    let why = format!("{kind}, {how:?}, {order:?}, erase: {undoing:?}");
                    let e0 = w.episode(2010, 0).await;
                    let episodes = [
                        w.episode(2019, 5).await,
                        w.episode(2021, 5).await,
                        w.episode(2012, 0).await,
                    ];
                    let [e1, e2, e3] = episodes;
                    let node = w
                        .named_of(kind, e0, span(Some(2016), Some(2030)), "old")
                        .await;
                    w.write_name(node, e1, span(Some(2019), Some(2025)), "first")
                        .await;
                    w.end_node(node, e2, 2021).await;
                    let before = w.names(node, &AT).await;
                    if matches!(how, Again::Statement) {
                        w.state_node_bound(node, e3, 2026, BoundSide::Start, 2025)
                            .await;
                    } else {
                        w.write_name(node, e3, span(Some(2025), Some(2030)), "old")
                            .await;
                    }
                    assert_eq!(w.names(node, &AT).await, before, "{why}");
                    let mut stands = [true; 3];
                    for (gone, erase) in order.into_iter().zip(undoing) {
                        w.undo(episodes[gone], erase).await;
                        stands[gone] = false;
                        let [first, ended, later] = stands;
                        let expected = AT.map(|y| {
                            let name = if ended && y > 2021 && (y < 2025 || !first && !later) {
                                None
                            } else if first && (2019..2025).contains(&y) {
                                Some(json!("first"))
                            } else {
                                Some(json!("old"))
                            };
                            (y, name)
                        });
                        let names = w.names(node, &AT).await;
                        assert_eq!(names, expected, "{why}, after {gone}");
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Two of the writes that borrow at once. Each test takes one history through
// every order of undoing three of its Episodes, by Erasure, by Retract Episode
// and by both in turn, under latest-wins and ranked merge.

impl World {
    /// Writes "works at" from `from` to `to`, as one period of the Edge.
    async fn stint(&self, edge: EdgeId, episode: EpisodeId, from: i16, to: Option<i16>) {
        self.caller()
            .write_edge(
                self.tenant,
                edge,
                &Patch::new(episode, span(Some(from), to), verb("works at")),
            )
            .await
            .unwrap();
    }

    /// A Retraction of the Version the Edge has at the start of `year`.
    async fn retract_edge(&self, edge: EdgeId, episode: EpisodeId, year: i16) {
        let version = self.version(edge, year).await;
        self.caller()
            .retract_edge_version(self.tenant, edge, &Retraction { episode, version })
            .await
            .unwrap();
    }

    /// The years, of those given, at which the Node holds a Version.
    async fn node_holds(&self, node: NodeId, years: &[i16]) -> Vec<i16> {
        let names = self.names(node, years).await;
        let held = names.into_iter().filter(|(_, name)| name.is_some());
        held.map(|(y, _)| y).collect()
    }
}

/// Builds a history with `build`, which gets the Edge Kind and the Node Kind
/// to use, both of one merge rule, and undoes its three Episodes in every
/// order. It does so under latest-wins and then ranked. `read` gives what it
/// reads as, which must be what `expected` gives for the Episodes that stand,
/// before the first undoing and after each.
async fn in_every_order<T, R: PartialEq + std::fmt::Debug>(
    build: impl AsyncFn(&World, &str, &str) -> ([EpisodeId; 3], T),
    read: impl AsyncFn(&World, &T) -> R,
    expected: impl Fn([bool; 3]) -> R,
) {
    let w = World::new().await;
    let edge_kinds = w.edge_kinds_of_both_rules().await;
    let node_kinds = w.node_kinds_of_both_rules().await;
    for (edge_kind, node_kind) in edge_kinds.into_iter().zip(node_kinds) {
        for order in ORDERS {
            for undoing in UNDOINGS {
                let why = format!("{edge_kind}, {order:?}, erase: {undoing:?}");
                let (episodes, of) = build(&w, edge_kind, node_kind).await;
                let mut stands = [true; 3];
                assert_eq!(read(&w, &of).await, expected(stands), "{why}, at first");
                for (gone, erase) in order.into_iter().zip(undoing) {
                    w.undo(episodes[gone], erase).await;
                    stands[gone] = false;
                    assert_eq!(read(&w, &of).await, expected(stands), "{why}, after {gone}");
                }
            }
        }
    }
}

/// Whether `year` lies in a period that ends at `to`, or has no end.
fn within(year: i16, from: i16, to: Option<i16>) -> bool {
    year >= from && to.is_none_or(|to| year < to)
}

/// A Retraction and a later supplier of one of its bounds. E0, which stands
/// throughout, states 2015 to 2022 and 2027 to 2030, and E1 states 2019 to
/// 2025, so one Version runs from 2015 to 2025. E2 retracts it and borrows its
/// start from E0 and its end from E1. E3, older than E2, then states another
/// period from 2025, and so supplies the Retraction's end. The Retraction
/// stands for E0, ends at 2025 while E1 or E3 stands, and has no end after.
fn retracted_with_a_later_supplier(years: &[i16], [e1, e2, e3]: [bool; 3]) -> Vec<i16> {
    let end = (e1 || e3).then_some(2025);
    let held = years.iter().copied().filter(|&y| {
        let stated = within(y, 2015, Some(2022))
            || within(y, 2027, Some(2030))
            || e1 && within(y, 2019, Some(2025))
            || e3 && within(y, 2025, Some(2026));
        stated && !(e2 && within(y, 2015, end))
    });
    held.collect()
}

#[tokio::test]
async fn a_retraction_of_an_edge_keeps_a_bound_a_later_episode_states_in_every_order() {
    const AT: [i16; 6] = [2014, 2016, 2020, 2023, 2025, 2028];
    in_every_order(
        async |w, kind, _| {
            let e0 = w.episode(2010, 0).await;
            let e1 = w.episode(2019, 5).await;
            let e2 = w.episode(2021, 5).await;
            let e3 = w.episode(2012, 0).await;
            let edge = w.edge_of(kind, e0, span(Some(2015), Some(2022))).await;
            w.stint(edge, e0, 2027, Some(2030)).await;
            w.stint(edge, e1, 2019, Some(2025)).await;
            w.retract_edge(edge, e2, 2020).await;
            w.stint(edge, e3, 2025, Some(2026)).await;
            ([e1, e2, e3], edge)
        },
        async |w, &edge| w.holds(edge, &AT).await,
        |stands| retracted_with_a_later_supplier(&AT, stands),
    )
    .await;
}

#[tokio::test]
async fn a_retraction_of_a_node_keeps_a_bound_a_later_episode_states_in_every_order() {
    const AT: [i16; 6] = [2014, 2016, 2020, 2023, 2025, 2028];
    in_every_order(
        async |w, _, kind| {
            let e0 = w.episode(2010, 0).await;
            let e1 = w.episode(2019, 5).await;
            let e2 = w.episode(2021, 5).await;
            let e3 = w.episode(2012, 0).await;
            let node = w
                .named_of(kind, e0, span(Some(2015), Some(2022)), "one")
                .await;
            for (episode, from, to) in [(e0, 2027, 2030), (e1, 2019, 2025)] {
                w.write_name(node, episode, span(Some(from), Some(to)), "one")
                    .await;
            }
            w.retract_node(node, e2, 2020).await;
            w.write_name(node, e3, span(Some(2025), Some(2026)), "one")
                .await;
            ([e1, e2, e3], node)
        },
        async |w, &node| w.node_holds(node, &AT).await,
        |stands| retracted_with_a_later_supplier(&AT, stands),
    )
    .await;
}

/// A Correction clipped to a bound an End of validity borrowed. E1 states 2012
/// to 2030 and E2 ends it at 2015, so E2's ending borrows 2030. E0, older than
/// both and never undone, states 2012 to 2040, which shows from 2030. E3
/// corrects that Version from 2028 to 2035 and is clipped to its start, so it
/// borrows 2030 from E1 too. Without E1 the ending has no end, and the
/// Correction starts at 2028, where E3 stated.
#[tokio::test]
async fn a_correction_clipped_to_a_bound_an_ending_borrowed_holds_in_every_order() {
    const AT: [i16; 6] = [2011, 2013, 2020, 2029, 2032, 2037];
    in_every_order(
        async |w, kind, _| {
            let e0 = w.episode(2005, 0).await;
            let e1 = w.episode(2010, 5).await;
            let e2 = w.episode(2015, 5).await;
            let e3 = w.episode(2020, 5).await;
            let edge = w.edge_of(kind, e1, span(Some(2012), Some(2030))).await;
            w.end_edge(edge, e2, 2015).await;
            w.stint(edge, e0, 2012, Some(2040)).await;
            let v = w.version(edge, 2032).await;
            w.correcting(
                edge,
                e3,
                (Some(2028), Some(2035)),
                json!({ "from": side(v, "from") }),
            )
            .await
            .unwrap();
            ([e1, e2, e3], edge)
        },
        async |w, &edge| w.holds(edge, &AT).await,
        |[e1, e2, e3]| {
            let ending = e1.then_some(2030);
            let correction = if e1 { 2030 } else { 2028 };
            let held = AT.into_iter().filter(|&y| {
                within(y, 2012, Some(2040))
                    && !(e2 && within(y, 2015, ending))
                    && !(e3 && within(y, correction, Some(2035)))
            });
            held.collect()
        },
    )
    .await;
}

/// A Correction and a later supplier of one of the bounds it borrowed. E1
/// states 2015 to 2025, and E0, which stands throughout, 2010 to 2012 and 2027
/// to 2030. E2 corrects E1's Version from 2011 to 2028 and borrows both its
/// bounds. E3, older than E2, then states a period from 2025, and so supplies
/// the Correction's end. The Correction ends at 2025 while E1 or E3 stands and
/// at 2028, which E2 stated, after. Its start has only E1 to supply it.
#[tokio::test]
async fn a_correction_keeps_a_bound_a_later_episode_states_in_every_order() {
    const AT: [i16; 5] = [2010, 2011, 2020, 2025, 2027];
    in_every_order(
        async |w, kind, _| {
            let e0 = w.episode(2005, 0).await;
            let e1 = w.episode(2010, 5).await;
            let e2 = w.episode(2021, 5).await;
            let e3 = w.episode(2012, 0).await;
            let edge = w.edge_of(kind, e0, span(Some(2010), Some(2012))).await;
            w.stint(edge, e0, 2027, Some(2030)).await;
            w.stint(edge, e1, 2015, Some(2025)).await;
            let v = w.version(edge, 2020).await;
            w.correcting(
                edge,
                e2,
                (Some(2011), Some(2028)),
                json!({ "from": side(v, "from"), "to": side(v, "to") }),
            )
            .await
            .unwrap();
            w.stint(edge, e3, 2025, Some(2026)).await;
            ([e1, e2, e3], edge)
        },
        async |w, &edge| w.holds(edge, &AT).await,
        |[e1, e2, e3]| {
            let from = if e1 { 2015 } else { 2011 };
            let to = if e1 || e3 { 2025 } else { 2028 };
            let held = AT.into_iter().filter(|&y| {
                let stated = within(y, 2010, Some(2012))
                    || within(y, 2027, Some(2030))
                    || e1 && within(y, 2015, Some(2025))
                    || e3 && within(y, 2025, Some(2026));
                stated && !(e2 && within(y, from, Some(to)))
            });
            held.collect()
        },
    )
    .await;
}

/// Edge A from 2024, as `e1` states, and Edge B from 2016, as `e2` states,
/// which is older than A and borrows its end from A's start.
async fn an_older_edge(w: &World, kind: &str, e1: EpisodeId, e2: EpisodeId) -> (EdgeId, EdgeId) {
    let e0 = w.episode(2000, 0).await;
    let a = w.edge_of(kind, e1, span(Some(2024), None)).await;
    let b = w.edge_of(kind, e0, span(Some(1990), Some(1991))).await;
    let v = w.version(a, 2025).await;
    w.borrowing(b, e2, (Some(2016), None), json!({ "to": side(v, "from") }))
        .await
        .unwrap();
    (a, b)
}

/// A repeat of an Edge that is older than another, which borrowed its end
/// there. E3 repeats Edge B and states no bound, so it borrows the start from
/// E2, and the end from E1 through E2's borrowed bound. E3's part keeps the
/// end after E2 is gone, and loses it with E1.
#[tokio::test]
async fn a_repeat_of_an_edge_that_ends_at_anothers_start_holds_in_every_order() {
    const AT: [i16; 3] = [2012, 2020, 2026];
    in_every_order(
        async |w, kind, _| {
            let e1 = w.episode(2019, 0).await;
            let e2 = w.episode(2020, 0).await;
            let e3 = w.episode(2021, 0).await;
            let (_, b) = an_older_edge(w, kind, e1, e2).await;
            w.repeat(b, e3, 2020).await;
            ([e1, e2, e3], b)
        },
        async |w, &b| w.holds(b, &AT).await,
        |[e1, e2, e3]| {
            let end = e1.then_some(2024);
            let start = if e2 { 2016 } else { i16::MIN };
            let held = AT
                .into_iter()
                .filter(|&y| e2 && within(y, 2016, end) || e3 && within(y, start, end));
            held.collect()
        },
    )
    .await;
}

/// A repeat of the Edge whose start another Edge borrowed. E3 repeats Edge A,
/// and states the start 2024 itself or borrows it from E1. A keeps its start
/// while an Episode that stated it stands. Edge B has its end while E1 does:
/// E3's later statement about A does not supply it (ADR-0058).
#[tokio::test]
async fn a_repeat_of_the_edge_another_ends_at_holds_in_every_order() {
    const AT: [i16; 3] = [2012, 2020, 2026];
    for states in [false, true] {
        in_every_order(
            async |w, kind, _| {
                let e1 = w.episode(2019, 0).await;
                let e2 = w.episode(2020, 0).await;
                let e3 = w.episode(2021, 0).await;
                let edges = an_older_edge(w, kind, e1, e2).await;
                if states {
                    w.stint(edges.0, e3, 2024, None).await;
                } else {
                    w.repeat(edges.0, e3, 2025).await;
                }
                ([e1, e2, e3], edges)
            },
            async |w, &(a, b)| (w.holds(a, &AT).await, w.holds(b, &AT).await),
            |[e1, e2, e3]| {
                let start = if e1 || states { 2024 } else { i16::MIN };
                let end = e1.then_some(2024);
                let a = |&y: &i16| e1 && y >= 2024 || e3 && y >= start;
                let b = |&y: &i16| e2 && within(y, 2016, end);
                (
                    AT.into_iter().filter(a).collect::<Vec<_>>(),
                    AT.into_iter().filter(b).collect::<Vec<_>>(),
                )
            },
        )
        .await;
    }
}

/// A Retraction of an Edge that is older than another. E3 retracts Edge B's
/// Version, and borrows its start from E2 and its end from E1, which stated it
/// for Edge A. E0, older than all, states 2026 to 2030 for B. Without E1 the
/// Retraction has no end and hides that period too, and without E2 it has
/// nothing left to retract and counts for nothing, whether or not E1 stands.
#[tokio::test]
async fn a_retraction_of_an_edge_that_ends_at_anothers_start_holds_in_every_order() {
    const AT: [i16; 4] = [2012, 2020, 2025, 2027];
    in_every_order(
        async |w, kind, _| {
            let e0 = w.episode(2005, 0).await;
            let e1 = w.episode(2019, 0).await;
            let e2 = w.episode(2020, 0).await;
            let e3 = w.episode(2021, 0).await;
            let (_, b) = an_older_edge(w, kind, e1, e2).await;
            w.stint(b, e0, 2026, Some(2030)).await;
            w.retract_edge(b, e3, 2020).await;
            ([e1, e2, e3], b)
        },
        async |w, &b| w.holds(b, &AT).await,
        |[e1, e2, e3]| {
            let end = e1.then_some(2024);
            let held = AT.into_iter().filter(|&y| {
                let stated = e2 && within(y, 2016, end) || within(y, 2026, Some(2030));
                stated && !(e2 && e3 && within(y, 2016, end))
            });
            held.collect()
        },
    )
    .await;
}
