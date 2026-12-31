//! Seam 1, ranked merge and Authority: every Kind ranks unless it is set to
//! latest-wins, and a Version's values are then chosen by Authority, then
//! Reference time, then Recorded time, through the Rust core's Store API
//! against real Postgres (ADR-0007, ADR-0034). The adversarial cases live in
//! sql_boundary/merge_rules.rs.

#![allow(clippy::unwrap_used)]

mod support;

use gnomon::{
    AsOf, Bound, BoundChange, BoundOutcome, BoundSide, BoundStatement, EdgeId, EndOfValidity,
    EpisodeId, Error, KindOf, MergeRule, NewEdge, NewEpisode, NewKind, NewNode, NodeId,
    NodeVersion, Patch, Precision, Retraction, Scope, Store, TenantId, ValidTime, VersionId,
};
use jiff::Timestamp;
use serde_json::{Map, Value, json};
use support::{TestDb, assert_overtaken};

const SCOPE: &str = "support";

fn at(y: i16, m: i8, d: i8) -> Timestamp {
    support::utc(y, m, d)
}

fn values(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        other => panic!("not an object: {other}"),
    }
}

struct World {
    db: TestDb,
    store: Store,
    tenant: TenantId,
}

impl World {
    /// A Tenant with the Node Kind `account`, which declares `plan`, and the
    /// Kind `team_account` below it. Neither has a setting, so both rank.
    async fn new() -> World {
        let db = TestDb::migrated().await;
        db.grant_kind_registration("gnomon_worker").await;
        let store = Store::connect(&db.login_url(), &support::connect_options())
            .await
            .unwrap();
        let w = World {
            db,
            store,
            tenant: support::tenant(),
        };
        w.register("account", None, json!({ "plan": { "type": "string" } }))
            .await;
        w.register(
            "team_account",
            Some("account"),
            json!({ "seats": { "type": "integer" } }),
        )
        .await;
        w
    }

    async fn register(&self, name: &str, parent: Option<&str>, properties: Value) {
        self.caller()
            .register_kind(&NewKind {
                tenant: Some(self.tenant),
                name: name.to_owned(),
                of: KindOf::Node,
                parent: parent.map(str::to_owned),
                properties: json!({ "type": "object", "properties": properties }),
                search: vec![],
            })
            .await
            .unwrap();
    }

    fn caller(&self) -> gnomon::Caller<'_> {
        self.store.as_worker(self.tenant, Scope::new(SCOPE), None)
    }

    async fn set_rule(&self, kind: &str, rule: MergeRule) -> Result<(), Error> {
        self.caller().set_merge_rule(self.tenant, kind, rule).await
    }

    async fn episode(&self, reference_time: Timestamp, authority: Option<i32>) -> EpisodeId {
        self.caller()
            .record_episode(&NewEpisode {
                tenant: Some(self.tenant),
                authority,
                ..NewEpisode::new(
                    Scope::new(SCOPE),
                    format!("an Episode from {reference_time}"),
                    reference_time,
                )
            })
            .await
            .unwrap()
    }

    /// Retracts an Episode of the Tenant that no statement of the test is
    /// about.
    async fn retract_an_unrelated_episode(&self) {
        let gone = self.episode(at(2024, 1, 1), Some(0)).await;
        self.create("account", gone, ValidTime::UNKNOWN, json!({ "plan": "z" }))
            .await;
        self.caller()
            .retract_episode(self.tenant, gone)
            .await
            .unwrap();
    }

    async fn create(&self, kind: &str, episode: EpisodeId, vt: ValidTime, v: Value) -> NodeId {
        self.caller()
            .create_node(
                &NewNode {
                    tenant: Some(self.tenant),
                    scope: Scope::new(SCOPE),
                    kind: kind.to_owned(),
                },
                &Patch::new(episode, vt, values(v)),
            )
            .await
            .unwrap()
            .0
    }

    async fn write(&self, node: NodeId, episode: EpisodeId, vt: ValidTime, v: Value) {
        self.caller()
            .write_node(self.tenant, node, &Patch::new(episode, vt, values(v)))
            .await
            .unwrap();
    }

    async fn read(&self, node: NodeId, valid_at: Timestamp) -> Option<NodeVersion> {
        self.caller()
            .read_node(self.tenant, node, AsOf::current(valid_at))
            .await
            .unwrap()
    }

    async fn plan(&self, node: NodeId, valid_at: Timestamp) -> Option<String> {
        self.read(node, valid_at).await.and_then(|v| {
            v.values
                .get("plan")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
    }

    /// How many Contributions the Node holds, which a losing one stays among.
    async fn contributions(&self, node: NodeId) -> i64 {
        self.db
            .admin()
            .await
            .query_typed(
                "select count(*) from gnomon.contribution where node_id = $1",
                &[(&node.0, tokio_postgres::types::Type::UUID)],
            )
            .await
            .unwrap()[0]
            .get(0)
    }

    /// Deletes an Episode's Contributions and bound statements as the
    /// operator, and leaves the Episode. The Node's next write then
    /// recomputes its current Versions from what remains. These tests
    /// predate Erasure (erase_episode.rs), which also rewrites the Node's
    /// closed history.
    async fn erase_rows_of(&self, episode: EpisodeId) {
        let admin = self.db.admin().await;
        for sql in [
            "delete from gnomon.bound_statement where episode_id = $1",
            "delete from gnomon.contribution where episode_id = $1",
        ] {
            admin
                .execute_typed(sql, &[(&episode.0, tokio_postgres::types::Type::UUID)])
                .await
                .unwrap();
        }
    }
}

#[tokio::test]
async fn a_higher_authority_contribution_wins_over_a_later_lower_authority_one_where_valid_times_overlap()
 {
    let w = World::new().await;
    w.set_rule("account", MergeRule::Ranked).await.unwrap();
    let high = w.episode(at(2024, 1, 1), Some(10)).await;
    let low = w.episode(at(2024, 6, 1), Some(0)).await;
    let from = ValidTime::since(at(2024, 1, 1));

    let node = w
        .create("account", high, from, json!({ "plan": "gold" }))
        .await;
    w.write(node, low, from, json!({ "plan": "basic" })).await;

    let v = w.read(node, at(2024, 7, 1)).await.unwrap();
    assert_eq!(v.values["plan"], "gold");
}

#[tokio::test]
async fn where_valid_times_do_not_overlap_each_period_keeps_its_own_winner_whatever_its_authority()
{
    let w = World::new().await;
    w.set_rule("account", MergeRule::Ranked).await.unwrap();
    let high = w.episode(at(2024, 1, 1), Some(10)).await;
    let low = w.episode(at(2024, 6, 1), Some(0)).await;

    // The higher Authority holds January and February, the lower one March on.
    let node = w
        .create(
            "account",
            high,
            ValidTime::between(at(2024, 1, 1), at(2024, 3, 1)),
            json!({ "plan": "gold" }),
        )
        .await;
    w.write(
        node,
        low,
        ValidTime::since(at(2024, 3, 1)),
        json!({ "plan": "basic" }),
    )
    .await;
    assert_eq!(w.plan(node, at(2024, 2, 15)).await.as_deref(), Some("gold"));
    assert_eq!(w.plan(node, at(2024, 4, 1)).await.as_deref(), Some("basic"));

    // A lower Authority that overlaps only part of the higher one's period
    // wins the rest.
    let node = w
        .create(
            "account",
            high,
            ValidTime::between(at(2024, 1, 1), at(2024, 3, 1)),
            json!({ "plan": "gold" }),
        )
        .await;
    w.write(
        node,
        low,
        ValidTime::since(at(2024, 2, 1)),
        json!({ "plan": "basic" }),
    )
    .await;
    assert_eq!(w.plan(node, at(2024, 2, 15)).await.as_deref(), Some("gold"));
    assert_eq!(w.plan(node, at(2024, 4, 1)).await.as_deref(), Some("basic"));
    assert_eq!(
        w.contributions(node).await,
        2,
        "a Contribution a period loses stays held"
    );
}

/// Every Kind ranks with no setting (ADR-0034): a registered Kind, its child,
/// the root Kinds, the reserved Edge Kinds and a name the Tenant has not
/// registered.
#[tokio::test]
async fn every_kind_ranks_by_authority_by_default_root_kinds_included() {
    let w = World::new().await;
    for kind in [
        "account",
        "team_account",
        "node",
        "edge",
        "same_as",
        "different_from",
        "ghost",
    ] {
        assert_eq!(
            w.caller().merge_rule(w.tenant, kind).await.unwrap(),
            MergeRule::Ranked,
            "{kind}"
        );
    }
    let high = w.episode(at(2024, 1, 1), Some(10)).await;
    let low = w.episode(at(2024, 6, 1), Some(0)).await;
    let from = ValidTime::since(at(2024, 1, 1));
    for (kind, property) in [
        ("account", "plan"),
        ("team_account", "plan"),
        ("node", "name"),
    ] {
        let node = w
            .create(kind, high, from, json!({ property: "gold" }))
            .await;
        w.write(node, low, from, json!({ property: "basic" })).await;
        let v = w.read(node, at(2024, 7, 1)).await.unwrap();
        assert_eq!(v.values[property], "gold", "{kind}");
    }

    // An Edge of the root Kind, whose built-in property is the Verb.
    let ends = [
        w.create("node", high, from, json!({ "name": "a" })).await,
        w.create("node", high, from, json!({ "name": "b" })).await,
    ];
    let (edge, _) = w
        .caller()
        .create_edge(
            &NewEdge {
                tenant: Some(w.tenant),
                scope: Scope::new(SCOPE),
                kind: "edge".to_owned(),
                source: ends[0],
                target: ends[1],
            },
            &Patch::new(high, from, values(json!({ "verb": "advises" }))),
        )
        .await
        .unwrap();
    w.write_to(Subject::Edge(edge), low, from, json!({ "verb": "employs" }))
        .await;
    let v = w
        .read_at(Subject::Edge(edge), at(2024, 7, 1))
        .await
        .unwrap();
    assert_eq!(v.values["verb"], "advises", "edge");
}

#[tokio::test]
async fn on_a_latest_wins_kind_the_later_reference_time_wins_whatever_the_authority() {
    let w = World::new().await;
    w.set_rule("account", MergeRule::LatestWins).await.unwrap();
    let high = w.episode(at(2024, 1, 1), Some(10)).await;
    let low = w.episode(at(2024, 6, 1), Some(0)).await;
    let from = ValidTime::since(at(2024, 1, 1));
    let node = w
        .create("account", high, from, json!({ "plan": "gold" }))
        .await;
    w.write(node, low, from, json!({ "plan": "basic" })).await;

    let v = w.read(node, at(2024, 7, 1)).await.unwrap();
    assert_eq!(v.values["plan"], "basic");
}

/// A Note has Authority -1 and what a person says has 0 (ADR-0034), so a
/// Note that conflicts with it is held, however much later it is, and no Kind
/// needs a setting for that. It is applied once the person's Episode is
/// retracted.
#[tokio::test]
async fn a_note_that_conflicts_with_what_a_person_said_is_held() {
    let w = World::new().await;
    let person = w.episode(at(2024, 1, 1), None).await;
    let note = w.episode(at(2024, 6, 1), Some(-1)).await;
    let from = ValidTime::since(at(2024, 1, 1));
    let node = w
        .create("account", person, from, json!({ "plan": "gold" }))
        .await;
    w.write(node, note, from, json!({ "plan": "basic" })).await;
    assert_eq!(w.plan(node, at(2024, 7, 1)).await.as_deref(), Some("gold"));

    // Nor does a Note end what the person said.
    w.caller()
        .end_node_validity(
            w.tenant,
            node,
            &EndOfValidity {
                episode: note,
                at: Bound::At(at(2024, 4, 1)),
            },
        )
        .await
        .unwrap();
    assert_eq!(w.plan(node, at(2024, 7, 1)).await.as_deref(), Some("gold"));

    w.caller().retract_episode(w.tenant, person).await.unwrap();
    assert_eq!(w.plan(node, at(2024, 2, 1)).await.as_deref(), Some("basic"));
    assert_eq!(w.plan(node, at(2024, 7, 1)).await, None);
}

/// With equal Authority values keep the latest-wins order: the later Reference
/// time, then the later Recorded time. So the same writes give the same values
/// on a Kind with no setting and on a latest-wins Kind.
#[tokio::test]
async fn equal_authority_falls_back_to_reference_time_then_recorded_time_and_none_ranks_as_0() {
    let w = World::new().await;
    w.register("lead", None, json!({ "plan": { "type": "string" } }))
        .await;
    w.set_rule("lead", MergeRule::LatestWins).await.unwrap();
    // Both Kinds read the same below, so nothing else shows that `lead` does
    // not rank.
    assert_eq!(
        w.caller().merge_rule(w.tenant, "lead").await.unwrap(),
        MergeRule::LatestWins
    );
    let from = ValidTime::since(at(2024, 1, 1));

    for kind in ["account", "lead"] {
        // Equal Authority: the later Reference time wins, though it was recorded first.
        let newer = w.episode(at(2024, 6, 1), Some(5)).await;
        let older = w.episode(at(2024, 2, 1), Some(5)).await;
        let node = w
            .create(kind, newer, from, json!({ "plan": "from_june" }))
            .await;
        w.write(node, older, from, json!({ "plan": "from_february" }))
            .await;
        assert_eq!(
            w.plan(node, at(2024, 7, 1)).await.as_deref(),
            Some("from_june"),
            "{kind}"
        );

        // The same Reference time: the Contribution recorded later wins.
        let first = w.episode(at(2024, 3, 1), Some(5)).await;
        let second = w.episode(at(2024, 3, 1), Some(5)).await;
        let node = w
            .create(kind, first, from, json!({ "plan": "first" }))
            .await;
        w.write(node, second, from, json!({ "plan": "second" }))
            .await;
        assert_eq!(
            w.plan(node, at(2024, 7, 1)).await.as_deref(),
            Some("second"),
            "{kind}"
        );
    }

    // An Episode with no Authority ranks as 0: above -1, below 1, and level
    // with 0, where the later Reference time decides.
    let none_early = w.episode(at(2024, 1, 1), None).await;
    let minus = w.episode(at(2024, 9, 1), Some(-1)).await;
    let node = w
        .create("account", none_early, from, json!({ "plan": "none" }))
        .await;
    w.write(node, minus, from, json!({ "plan": "minus_one" }))
        .await;
    assert_eq!(w.plan(node, at(2024, 10, 1)).await.as_deref(), Some("none"));
    let one = w.episode(at(2024, 1, 2), Some(1)).await;
    w.write(node, one, from, json!({ "plan": "one" })).await;
    assert_eq!(w.plan(node, at(2024, 10, 1)).await.as_deref(), Some("one"));
    let zero_late = w.episode(at(2024, 12, 1), Some(0)).await;
    let node = w
        .create("account", none_early, from, json!({ "plan": "none" }))
        .await;
    w.write(node, zero_late, from, json!({ "plan": "zero" }))
        .await;
    assert_eq!(w.plan(node, at(2025, 1, 1)).await.as_deref(), Some("zero"));
}

#[tokio::test]
async fn a_child_kind_takes_the_nearest_setting_above_it() {
    let w = World::new().await;
    w.register(
        "trial_account",
        Some("team_account"),
        json!({ "days": { "type": "integer" } }),
    )
    .await;
    async fn rules(w: &World) -> [MergeRule; 3] {
        let mut rules = [MergeRule::Ranked; 3];
        for (rule, kind) in rules
            .iter_mut()
            .zip(["account", "team_account", "trial_account"])
        {
            *rule = w.caller().merge_rule(w.tenant, kind).await.unwrap();
        }
        rules
    }
    use MergeRule::{LatestWins, Ranked};

    w.set_rule("account", LatestWins).await.unwrap();
    assert_eq!(rules(&w).await, [LatestWins, LatestWins, LatestWins]);
    w.set_rule("team_account", Ranked).await.unwrap();
    assert_eq!(rules(&w).await, [LatestWins, Ranked, Ranked]);
    w.set_rule("trial_account", LatestWins).await.unwrap();
    assert_eq!(rules(&w).await, [LatestWins, Ranked, LatestWins]);
    w.set_rule("account", Ranked).await.unwrap();
    assert_eq!(rules(&w).await, [Ranked, Ranked, LatestWins]);
    w.set_rule("team_account", LatestWins).await.unwrap();
    assert_eq!(rules(&w).await, [Ranked, LatestWins, LatestWins]);

    // A write of the child is chosen under the setting it inherits, below a
    // parent that ranks.
    w.register(
        "solo_account",
        Some("team_account"),
        json!({ "owner": { "type": "string" } }),
    )
    .await;
    let high = w.episode(at(2024, 1, 1), Some(10)).await;
    let low = w.episode(at(2024, 6, 1), Some(0)).await;
    let from = ValidTime::since(at(2024, 1, 1));
    for (kind, chosen) in [("solo_account", "basic"), ("account", "gold")] {
        let node = w.create(kind, high, from, json!({ "plan": "gold" })).await;
        w.write(node, low, from, json!({ "plan": "basic" })).await;
        assert_eq!(
            w.plan(node, at(2024, 7, 1)).await.as_deref(),
            Some(chosen),
            "{kind}"
        );
    }

    // A root Kind has no rule of its own, and an unregistered Kind has none to set.
    for kind in ["node", "ghost"] {
        assert!(
            matches!(
                w.set_rule(kind, LatestWins).await,
                Err(Error::InvalidKind(_))
            ),
            "{kind}"
        );
    }
}

/// Setting the rule a Kind already inherits gives it a setting of its own, so
/// a later change above it does not reach it.
#[tokio::test]
async fn setting_the_inherited_rule_keeps_it_when_the_parent_changes() {
    for (inherited, later) in [
        (MergeRule::LatestWins, MergeRule::Ranked),
        (MergeRule::Ranked, MergeRule::LatestWins),
    ] {
        let w = World::new().await;
        w.set_rule("account", inherited).await.unwrap();
        w.set_rule("team_account", inherited).await.unwrap();
        w.set_rule("account", later).await.unwrap();
        assert_eq!(
            w.caller()
                .merge_rule(w.tenant, "team_account")
                .await
                .unwrap(),
            inherited,
            "{inherited:?}"
        );
    }

    // The default is inherited too: a Kind with no setting above it that is
    // set to ranked stays ranked.
    let w = World::new().await;
    w.set_rule("team_account", MergeRule::Ranked).await.unwrap();
    w.set_rule("account", MergeRule::LatestWins).await.unwrap();
    assert_eq!(
        w.caller()
            .merge_rule(w.tenant, "team_account")
            .await
            .unwrap(),
        MergeRule::Ranked
    );
}

/// Setting a Kind's own rule again adds no row to the log of rule changes,
/// which no public call reads.
#[tokio::test]
async fn setting_a_kinds_own_rule_again_writes_nothing() {
    let w = World::new().await;
    for rule in [MergeRule::LatestWins, MergeRule::Ranked] {
        w.set_rule("account", rule).await.unwrap();
        w.set_rule("account", rule).await.unwrap();
    }
    let changes: i64 =
        w.db.admin()
            .await
            .query_typed("select count(*) from gnomon.kind_merge", &[])
            .await
            .unwrap()[0]
            .get(0);
    assert_eq!(changes, 2);
}

#[tokio::test]
async fn a_rule_change_leaves_existing_versions_unchanged() {
    let w = World::new().await;
    let higher = w.episode(at(2024, 1, 1), Some(5)).await;
    let later = w.episode(at(2024, 2, 1), Some(0)).await;
    let jan = ValidTime::between(at(2024, 1, 1), at(2024, 2, 1));
    let march = ValidTime::between(at(2024, 3, 1), at(2024, 4, 1));
    let may = ValidTime::between(at(2024, 5, 1), at(2024, 6, 1));
    // Under latest-wins the later Episode's value wins.
    w.set_rule("account", MergeRule::LatestWins).await.unwrap();
    let node = w
        .create("account", higher, jan, json!({ "plan": "gold" }))
        .await;
    w.write(node, later, jan, json!({ "plan": "basic" })).await;
    let in_january = w.read(node, at(2024, 1, 15)).await.unwrap();
    assert_eq!(in_january.values["plan"], "basic");

    // The change itself touches no Version: it is the same row, same
    // Recorded time, same open belief.
    w.set_rule("account", MergeRule::Ranked).await.unwrap();
    assert_eq!(w.read(node, at(2024, 1, 15)).await.unwrap(), in_january);

    // Later writes to another period are chosen under the new rule, where the
    // higher Authority wins, and the earlier Version stays as it was.
    w.write(node, higher, march, json!({ "plan": "gold" }))
        .await;
    w.write(node, later, march, json!({ "plan": "basic" }))
        .await;
    let in_march = w.read(node, at(2024, 3, 15)).await.unwrap();
    assert_eq!(in_march.values["plan"], "gold");
    assert_eq!(w.read(node, at(2024, 1, 15)).await.unwrap(), in_january);

    // Setting latest-wins again leaves both as they were, and whatever is
    // stated next is chosen by the latest statement, whoever made it.
    w.set_rule("account", MergeRule::LatestWins).await.unwrap();
    assert_eq!(w.read(node, at(2024, 1, 15)).await.unwrap(), in_january);
    assert_eq!(w.read(node, at(2024, 3, 15)).await.unwrap(), in_march);
    w.write(node, higher, may, json!({ "plan": "gold" })).await;
    w.write(node, later, may, json!({ "plan": "basic" })).await;
    assert_eq!(
        w.plan(node, at(2024, 5, 15)).await.as_deref(),
        Some("basic")
    );
    assert_eq!(w.read(node, at(2024, 3, 15)).await.unwrap(), in_march);
}

#[tokio::test]
async fn a_write_recomputes_only_the_versions_it_touches_so_the_others_keep_the_values_the_old_rule_chose()
 {
    // Under latest-wins the lower-Authority later value wins in January and in
    // May. After the rule change a write in March recomputes March alone,
    // so neither neighbour turns to the higher-Authority value.
    let w = World::new().await;
    let higher = w.episode(at(2024, 1, 1), Some(5)).await;
    let later = w.episode(at(2024, 1, 2), Some(0)).await;
    let jan = ValidTime::between(at(2024, 1, 1), at(2024, 2, 1));
    let may = ValidTime::between(at(2024, 5, 1), at(2024, 6, 1));
    w.set_rule("account", MergeRule::LatestWins).await.unwrap();
    let node = w
        .create("account", higher, jan, json!({ "plan": "gold" }))
        .await;
    w.write(node, higher, may, json!({ "plan": "gold" })).await;
    for vt in [jan, may] {
        w.write(node, later, vt, json!({ "plan": "silver" })).await;
    }
    // Another account's Version runs over the whole year, and widens no
    // window of this one.
    w.create(
        "account",
        higher,
        ValidTime::between(at(2024, 1, 1), at(2025, 1, 1)),
        json!({ "plan": "gold" }),
    )
    .await;
    w.set_rule("account", MergeRule::Ranked).await.unwrap();

    let march = w.episode(at(2024, 3, 1), Some(0)).await;
    w.write(
        node,
        march,
        ValidTime::between(at(2024, 3, 1), at(2024, 4, 1)),
        json!({ "plan": "basic" }),
    )
    .await;

    assert_eq!(
        w.plan(node, at(2024, 3, 15)).await.as_deref(),
        Some("basic")
    );
    for month in [1, 5] {
        let version = w.read(node, at(2024, month, 15)).await.unwrap();
        assert_eq!(version.values["plan"], "silver", "month {month}");
    }
}

#[tokio::test]
async fn a_lower_authority_end_of_validity_loses_to_the_values_a_higher_authority_supplied_and_stays_held()
 {
    let w = World::new().await;
    w.set_rule("account", MergeRule::Ranked).await.unwrap();
    let high = w.episode(at(2024, 1, 1), Some(10)).await;
    let low = w.episode(at(2024, 6, 1), Some(0)).await;
    let node = w
        .create(
            "account",
            high,
            ValidTime::since(at(2024, 1, 1)),
            json!({ "plan": "gold" }),
        )
        .await;

    // The lower Authority says the plan ended in March. Where their Valid
    // times overlap, the higher Authority's value stands.
    w.write(
        node,
        low,
        ValidTime::since(at(2024, 3, 1)),
        json!({ "plan": null }),
    )
    .await;
    assert_eq!(w.plan(node, at(2024, 5, 1)).await.as_deref(), Some("gold"));
    assert_eq!(w.plan(node, at(2024, 2, 1)).await.as_deref(), Some("gold"));
    assert_eq!(
        w.contributions(node).await,
        2,
        "the losing statement is held"
    );

    // The statement takes effect once the higher-Authority Episode is gone.
    w.erase_rows_of(high).await;
    let other = w.episode(at(2024, 7, 1), Some(0)).await;
    w.write(
        node,
        other,
        ValidTime::since(at(2024, 1, 1)),
        json!({ "name": "Acme" }),
    )
    .await;
    assert_eq!(
        w.plan(node, at(2024, 5, 1)).await,
        None,
        "the held End of validity now holds"
    );
}

#[tokio::test]
async fn a_higher_authority_end_of_validity_wins_over_a_later_lower_authority_value() {
    let w = World::new().await;
    w.set_rule("account", MergeRule::Ranked).await.unwrap();
    let low = w.episode(at(2024, 1, 1), Some(0)).await;
    let high = w.episode(at(2024, 2, 1), Some(10)).await;
    let later_low = w.episode(at(2024, 9, 1), Some(0)).await;
    let node = w
        .create(
            "account",
            low,
            ValidTime::since(at(2024, 1, 1)),
            json!({ "plan": "gold" }),
        )
        .await;
    w.write(
        node,
        high,
        ValidTime::since(at(2024, 3, 1)),
        json!({ "plan": null }),
    )
    .await;
    assert_eq!(w.plan(node, at(2024, 2, 1)).await.as_deref(), Some("gold"));
    assert_eq!(w.plan(node, at(2024, 5, 1)).await, None);

    // A later, lower-Authority value does not undo the End of validity.
    w.write(
        node,
        later_low,
        ValidTime::since(at(2024, 1, 1)),
        json!({ "plan": "basic" }),
    )
    .await;
    assert_eq!(w.plan(node, at(2024, 5, 1)).await, None);
    assert_eq!(w.plan(node, at(2024, 2, 1)).await.as_deref(), Some("basic"));
}

/// An account whose plan the higher Authority stated over [Jan, Apr), so its
/// one Version ends on 1 April.
async fn account_to_april(w: &World, authority: i32) -> (NodeId, VersionId, EpisodeId) {
    let first = w.episode(at(2024, 1, 1), Some(authority)).await;
    let node = w
        .create(
            "account",
            first,
            ValidTime::between(at(2024, 1, 1), at(2024, 4, 1)),
            json!({ "plan": "gold" }),
        )
        .await;
    let v = w.read(node, at(2024, 2, 1)).await.unwrap();
    (node, v.id, first)
}

async fn state_end(
    w: &World,
    node: NodeId,
    version: VersionId,
    episode: EpisodeId,
    to: Timestamp,
) -> gnomon::BoundOutcome {
    w.caller()
        .state_bound(
            w.tenant,
            node,
            &BoundStatement {
                episode,
                version,
                side: BoundSide::End,
                bound: Bound::At(to),
            },
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn a_bound_statement_from_a_lower_authority_episode_loses_and_stays_held() {
    let w = World::new().await;
    w.set_rule("account", MergeRule::Ranked).await.unwrap();
    let (node, version, _) = account_to_april(&w, 5).await;

    // The statement is a Correction against the Version's stored bound, and
    // is recorded as one, though the merge ignores it: the call reports what
    // the earlier bound decides, not whether the statement won.
    let weak = w.episode(at(2024, 6, 1), Some(0)).await;
    let outcome = state_end(&w, node, version, weak, at(2024, 2, 15)).await;
    assert_eq!(outcome.change, BoundChange::Correction);
    assert!(
        outcome.opened.is_empty(),
        "the held statement opened no Version"
    );
    let v = w.read(node, at(2024, 3, 1)).await.unwrap();
    assert_eq!(v.id, version, "the Version still runs to April");
    assert_eq!(v.valid_time.to, Bound::At(at(2024, 4, 1)));
    assert!(v.recorded_to.is_none());

    // An equal Authority corrects it, as a later statement did before ranked merge.
    let peer = w.episode(at(2024, 6, 2), Some(5)).await;
    let outcome = state_end(&w, node, version, peer, at(2024, 3, 1)).await;
    assert_eq!(outcome.change, BoundChange::Correction);
    assert_eq!(outcome.opened.len(), 1);
    assert_eq!(
        w.read(node, at(2024, 3, 15)).await,
        None,
        "the Version now ends on 1 March"
    );
}

#[tokio::test]
async fn a_bound_statement_is_held_only_by_the_contributions_it_states_not_by_another_nodes() {
    let w = World::new().await;
    w.set_rule("account", MergeRule::Ranked).await.unwrap();
    let (node, version, _) = account_to_april(&w, 1).await;
    // Another account, stated by an Episode that outranks the statement's.
    let high = w.episode(at(2024, 1, 2), Some(9)).await;
    w.create(
        "account",
        high,
        ValidTime::between(at(2024, 1, 1), at(2024, 4, 1)),
        json!({ "plan": "platinum" }),
    )
    .await;

    // The statement outranks the one Contribution it states, so it takes
    // effect, whatever Authority the other account's Contribution has.
    let middle = w.episode(at(2024, 6, 1), Some(5)).await;
    let outcome = state_end(&w, node, version, middle, at(2024, 3, 1)).await;
    assert_eq!(outcome.change, BoundChange::Correction);
    assert_eq!(outcome.opened.len(), 1, "the statement took effect");
    let v = w.read(node, at(2024, 2, 15)).await.unwrap();
    assert_eq!(v.valid_time.to, Bound::At(at(2024, 3, 1)));
    assert_eq!(w.read(node, at(2024, 3, 15)).await, None);
}

#[tokio::test]
async fn the_higher_of_two_counted_bound_statements_gives_the_bound_a_later_statement_moves() {
    let w = World::new().await;
    w.set_rule("account", MergeRule::Ranked).await.unwrap();
    let (node, version, _) = account_to_april(&w, 1).await;

    // Both statements outrank the Contribution, so both count, and the
    // higher one wins though the lower one is later.
    let high = w.episode(at(2024, 6, 1), Some(9)).await;
    state_end(&w, node, version, high, at(2024, 5, 1)).await;
    let current = w.read(node, at(2024, 2, 1)).await.unwrap().id;
    let lower = w.episode(at(2024, 6, 5), Some(5)).await;
    state_end(&w, node, current, lower, at(2024, 2, 1)).await;
    let v = w.read(node, at(2024, 2, 15)).await.unwrap();
    assert_eq!(v.valid_time.to, Bound::At(at(2024, 5, 1)));

    // So a statement about the May end finds the Contribution that has it,
    // and the end the lower statement named is a change.
    let again = w.episode(at(2024, 6, 9), Some(9)).await;
    let outcome = state_end(&w, node, v.id, again, at(2024, 2, 1)).await;
    assert_eq!(outcome.change, BoundChange::Correction);
    assert_eq!(w.read(node, at(2024, 2, 15)).await, None);
}

#[tokio::test]
async fn the_higher_of_two_counted_start_statements_gives_the_start() {
    let w = World::new().await;
    w.set_rule("account", MergeRule::Ranked).await.unwrap();
    let (node, version, _) = account_to_april(&w, 1).await;

    // Both statements outrank the Contribution, so both count, and the
    // higher one's start wins though the lower one is later.
    let high = w.episode(at(2024, 6, 1), Some(9)).await;
    state_start(&w, node, version, high, at(2023, 11, 1)).await;
    let current = w.read(node, at(2024, 2, 1)).await.unwrap().id;
    let lower = w.episode(at(2024, 6, 5), Some(5)).await;
    state_start(&w, node, current, lower, at(2024, 2, 1)).await;
    let v = w.read(node, at(2024, 2, 15)).await.unwrap();
    assert_eq!(v.valid_time.from, Bound::At(at(2023, 11, 1)));
    assert_eq!(w.plan(node, at(2023, 12, 1)).await.as_deref(), Some("gold"));
}

async fn state_start(
    w: &World,
    node: NodeId,
    version: VersionId,
    episode: EpisodeId,
    from: Timestamp,
) -> gnomon::BoundOutcome {
    w.caller()
        .state_bound(
            w.tenant,
            node,
            &BoundStatement {
                episode,
                version,
                side: BoundSide::Start,
                bound: Bound::At(from),
            },
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn a_statement_reads_each_bound_the_merge_gives_once_a_higher_episode_is_retracted() {
    let w = World::new().await;
    w.set_rule("account", MergeRule::Ranked).await.unwrap();
    // The Tenant's first Episode outranks every statement below.
    w.episode(at(2023, 1, 1), Some(9)).await;
    let (jan, mar, apr) = (at(2024, 1, 1), at(2024, 3, 1), at(2024, 4, 1));
    // A higher and a lower Episode state gold over [January, April), and
    // the higher one is retracted. From then on its Contribution does not
    // count (#258), and the lower one gives the Version alone, so the
    // Version stays current.
    let high = w.episode(at(2024, 1, 1), Some(5)).await;
    let low = w.episode(at(2024, 1, 2), Some(0)).await;
    let node = w
        .create(
            "account",
            high,
            ValidTime::between(jan, apr),
            json!({ "plan": "gold" }),
        )
        .await;
    w.write(
        node,
        low,
        ValidTime::between(jan, apr),
        json!({ "plan": "gold" }),
    )
    .await;
    w.caller().retract_episode(w.tenant, high).await.unwrap();
    let v = w.read(node, at(2024, 2, 1)).await.unwrap();
    assert_eq!(v.valid_time.to, Bound::At(apr));

    // So a statement of Authority 0 moves the end, as after an Erasure of
    // the higher Episode.
    let weak = w.episode(at(2024, 6, 1), Some(0)).await;
    state_end(&w, node, v.id, weak, mar).await;
    let v = w.read(node, at(2024, 2, 1)).await.unwrap();
    assert_eq!(v.valid_time.to, Bound::At(mar));
    // The statement counts for the lower Contribution, of equal Authority,
    // so the next one finds it by its March end, and stating April is a
    // change for it.
    let again = w.episode(at(2024, 6, 2), Some(0)).await;
    let outcome = state_end(&w, node, v.id, again, apr).await;
    assert_eq!(outcome.change, BoundChange::Correction);
    let v = w.read(node, at(2024, 3, 15)).await.unwrap();
    assert_eq!(v.valid_time.to, Bound::At(apr));

    // With no Episode retracted, the April end of a lower and a higher
    // Contribution: a statement of Authority 3 names both and is held.
    let lower = w.episode(at(2024, 1, 1), Some(0)).await;
    let higher = w.episode(at(2024, 1, 2), Some(5)).await;
    let node = w
        .create(
            "account",
            lower,
            ValidTime::between(jan, apr),
            json!({ "plan": "gold" }),
        )
        .await;
    w.write(
        node,
        higher,
        ValidTime::between(jan, apr),
        json!({ "plan": "gold" }),
    )
    .await;
    let v = w.read(node, at(2024, 2, 1)).await.unwrap();
    let held = w.episode(at(2024, 6, 1), Some(3)).await;
    let outcome = state_end(&w, node, v.id, held, at(2024, 2, 1)).await;
    assert!(outcome.opened.is_empty());
    // The held statement gives the lower Contribution no bound, so the same
    // end from Authority 8 is a change for it, and moves both.
    let first = w.episode(at(2024, 6, 2), Some(8)).await;
    state_end(&w, node, v.id, first, at(2024, 2, 1)).await;
    let v = w.read(node, at(2024, 1, 15)).await.unwrap();
    assert_eq!(v.valid_time.to, Bound::At(at(2024, 2, 1)));
    // A later statement of Authority 6 counts too, and loses to Authority 8.
    let second = w.episode(at(2024, 6, 5), Some(6)).await;
    state_end(&w, node, v.id, second, at(2024, 1, 20)).await;
    let v = w.read(node, at(2024, 1, 15)).await.unwrap();
    assert_eq!(v.valid_time.to, Bound::At(at(2024, 2, 1)));
    // So the next statement finds both Contributions by the February end,
    // and the end the lower statement named is a change for them.
    let third = w.episode(at(2024, 6, 9), Some(9)).await;
    let outcome = state_end(&w, node, v.id, third, at(2024, 1, 20)).await;
    assert_eq!(outcome.change, BoundChange::Correction);
    let v = w.read(node, at(2024, 1, 15)).await.unwrap();
    assert_eq!(v.valid_time.to, Bound::At(at(2024, 1, 20)));
}

#[tokio::test]
async fn retracting_the_episode_of_a_higher_end_of_validity_lets_a_group_it_held_take_effect() {
    let w = World::new().await;
    w.set_rule("account", MergeRule::Ranked).await.unwrap();
    let (jan, apr) = (at(2024, 1, 1), at(2024, 4, 1));
    let base = w.episode(at(2024, 1, 1), Some(0)).await;
    let node = w
        .create(
            "team_account",
            base,
            ValidTime::since(jan),
            json!({ "plan": "basic" }),
        )
        .await;
    let high = w.episode(at(2024, 1, 2), Some(5)).await;
    w.caller()
        .end_node_validity(
            w.tenant,
            node,
            &EndOfValidity {
                episode: high,
                at: Bound::At(apr),
            },
        )
        .await
        .unwrap();
    let seats = w.episode(at(2024, 1, 3), Some(0)).await;
    w.write(node, seats, ValidTime::since(apr), json!({ "seats": 5 }))
        .await;
    let v = w.read(node, at(2024, 2, 1)).await.unwrap();
    assert_eq!(v.valid_time.to, Bound::At(apr));

    // Moving the end to March names the End of validity, which outranks the
    // statement, and the seats, which do not: it is held whole.
    let middle = w.episode(at(2024, 6, 1), Some(1)).await;
    let outcome = state_end(&w, node, v.id, middle, at(2024, 3, 1)).await;
    assert!(outcome.opened.is_empty());
    assert!(
        !w.read(node, at(2024, 3, 15))
            .await
            .unwrap()
            .values
            .contains_key("seats")
    );

    // Once its Episode is retracted the End of validity holds nothing, and
    // the statement moves the seats' start to March.
    w.caller().retract_episode(w.tenant, high).await.unwrap();
    let after = w.read(node, at(2024, 3, 15)).await.unwrap();
    assert_eq!(after.values["seats"], 5);
    assert_eq!(after.values["plan"], "basic");
}

#[tokio::test]
async fn a_held_bound_statement_takes_effect_when_the_higher_authority_statement_is_erased() {
    let w = World::new().await;
    w.set_rule("account", MergeRule::Ranked).await.unwrap();
    let (node, version, _) = account_to_april(&w, 0).await;

    // A higher Authority moves the end to May, then a lower one, later, says
    // February. The higher statement holds, and the lower one is held.
    let strong = w.episode(at(2024, 5, 1), Some(9)).await;
    assert_eq!(
        state_end(&w, node, version, strong, at(2024, 5, 1))
            .await
            .change,
        BoundChange::Correction
    );
    let current = w.read(node, at(2024, 4, 15)).await.unwrap();
    let weak = w.episode(at(2024, 9, 1), Some(0)).await;
    state_end(&w, node, current.id, weak, at(2024, 2, 1)).await;
    assert!(
        w.read(node, at(2024, 4, 15)).await.is_some(),
        "the higher statement still holds"
    );
    assert_eq!(
        w.read(node, at(2024, 4, 15)).await.unwrap().valid_time.to,
        Bound::At(at(2024, 5, 1))
    );

    // Erase the higher statement's Episode: the held one takes effect.
    w.erase_rows_of(strong).await;
    let other = w.episode(at(2024, 10, 1), Some(0)).await;
    w.write(
        node,
        other,
        ValidTime::since(at(2024, 1, 1)),
        json!({ "name": "Acme" }),
    )
    .await;
    let after = w.read(node, at(2024, 4, 15)).await.unwrap();
    assert!(
        !after.values.contains_key("plan"),
        "the plan ended on 1 February"
    );
    let before = w.read(node, at(2024, 1, 15)).await.unwrap();
    assert_eq!(before.values["plan"], "gold");
    assert_eq!(before.valid_time.to, Bound::At(at(2024, 2, 1)));
}

#[tokio::test]
async fn a_version_starting_where_an_imprecise_end_falls_takes_its_start_precision_from_contributions_that_start_there()
 {
    // Ticket 8 left this open for ranked merge. A Contribution's imprecise
    // end gives the Version it closes an imprecise end, and gives the next
    // Version nothing: the next Version's start precision comes only from the
    // Contributions that start at it, whatever their Authority.
    let w = World::new().await;
    w.set_rule("account", MergeRule::Ranked).await.unwrap();
    let high = w.episode(at(2024, 1, 1), Some(10)).await;
    let low = w.episode(at(2024, 6, 1), Some(0)).await;
    let march = Bound::Period {
        at: at(2024, 3, 17),
        precision: Precision::Month,
    };
    let node = w
        .create(
            "account",
            high,
            ValidTime {
                from: Bound::At(at(2024, 1, 1)),
                to: march,
            },
            json!({ "plan": "gold" }),
        )
        .await;
    w.write(
        node,
        low,
        ValidTime::since_bound(Bound::Period {
            at: at(2024, 3, 1),
            precision: Precision::Day,
        }),
        json!({ "plan": "basic" }),
    )
    .await;
    let first = w.read(node, at(2024, 2, 1)).await.unwrap();
    let second = w.read(node, at(2024, 3, 1)).await.unwrap();
    assert_eq!(
        first.valid_time.to,
        Bound::Period {
            at: at(2024, 3, 1),
            precision: Precision::Month
        }
    );
    assert_eq!(
        second.valid_time.from,
        Bound::Period {
            at: at(2024, 3, 1),
            precision: Precision::Day
        }
    );
    assert_eq!(first.values["plan"], "gold");
    assert_eq!(second.values["plan"], "basic");
}

// Bound statements stated where Contributions meet (#182). One `state_bound`
// call states the end of every Contribution that ends at the bound and the
// start of every one that begins there (#164). Under ranked merge those
// statements rank as one group: they take effect on all of them, or are held
// for all of them. Each case runs on a Node and on an Edge, whose `holds`
// Contributions the call states too.

/// What a case runs on.
#[derive(Clone, Copy, Debug)]
enum On {
    Node,
    Edge,
}

/// The Node or Edge a case states bounds of.
#[derive(Clone, Copy, Debug)]
enum Subject {
    Node(NodeId),
    Edge(EdgeId),
}

impl Subject {
    fn id(self) -> uuid::Uuid {
        match self {
            Subject::Node(n) => n.0,
            Subject::Edge(e) => e.0,
        }
    }
}

/// The ID, Valid time and values of a Version of the subject, as a read
/// returns them.
#[derive(Debug)]
struct ReadVersion {
    id: VersionId,
    valid_time: ValidTime,
    values: Map<String, Value>,
}

impl World {
    /// A World for the cases where Contributions meet: the ranking Node Kind
    /// `contract` and Edge Kind
    /// `subscribes`, each declaring `plan` and `seats`, where the worker may
    /// erase Episodes.
    async fn meeting() -> World {
        let w = World::new().await;
        w.db.grant_erasure("gnomon_worker").await;
        let properties = json!({
            "type": "object",
            "properties": {
                "plan": { "type": "string" },
                "seats": { "type": "integer" },
            },
        });
        for (name, of) in [
            ("contract", KindOf::Node),
            (
                "subscribes",
                KindOf::Edge {
                    source: vec![],
                    target: vec![],
                },
            ),
        ] {
            w.caller()
                .register_kind(&NewKind {
                    tenant: Some(w.tenant),
                    name: name.to_owned(),
                    of,
                    parent: None,
                    properties: properties.clone(),
                    search: vec![],
                })
                .await
                .unwrap();
            w.set_rule(name, MergeRule::Ranked).await.unwrap();
        }
        w
    }

    /// A new subject whose first patch `episode` writes.
    async fn subject(&self, on: On, episode: EpisodeId, vt: ValidTime, v: Value) -> Subject {
        match on {
            On::Node => Subject::Node(self.create("contract", episode, vt, v).await),
            On::Edge => {
                let endpoints = self.episode(at(2020, 1, 1), Some(0)).await;
                let source = self
                    .create(
                        "account",
                        endpoints,
                        ValidTime::UNKNOWN,
                        json!({ "plan": "a" }),
                    )
                    .await;
                let target = self
                    .create(
                        "account",
                        endpoints,
                        ValidTime::UNKNOWN,
                        json!({ "plan": "b" }),
                    )
                    .await;
                let (edge, _) = self
                    .caller()
                    .create_edge(
                        &NewEdge {
                            tenant: Some(self.tenant),
                            scope: Scope::new(SCOPE),
                            kind: "subscribes".to_owned(),
                            source,
                            target,
                        },
                        &Patch::new(episode, vt, values(v)),
                    )
                    .await
                    .unwrap();
                Subject::Edge(edge)
            }
        }
    }

    async fn write_to(&self, s: Subject, episode: EpisodeId, vt: ValidTime, v: Value) {
        let patch = Patch::new(episode, vt, values(v));
        match s {
            Subject::Node(n) => {
                self.caller()
                    .write_node(self.tenant, n, &patch)
                    .await
                    .unwrap();
            }
            Subject::Edge(e) => {
                self.caller()
                    .write_edge(self.tenant, e, &patch)
                    .await
                    .unwrap();
            }
        }
    }

    async fn read_at(&self, s: Subject, valid_at: Timestamp) -> Option<ReadVersion> {
        let as_of = AsOf::current(valid_at);
        match s {
            Subject::Node(n) => self
                .caller()
                .read_node(self.tenant, n, as_of)
                .await
                .unwrap()
                .map(|v| ReadVersion {
                    id: v.id,
                    valid_time: v.valid_time,
                    values: v.values,
                }),
            Subject::Edge(e) => self
                .caller()
                .read_edge(self.tenant, e, as_of)
                .await
                .unwrap()
                .map(|v| ReadVersion {
                    id: v.id,
                    valid_time: v.valid_time,
                    values: v.values,
                }),
        }
    }

    /// States `side` of `version` at `bound`, citing `episode`.
    async fn state_on(
        &self,
        s: Subject,
        version: VersionId,
        episode: EpisodeId,
        side: BoundSide,
        bound: Timestamp,
    ) -> BoundOutcome {
        let statement = BoundStatement {
            episode,
            version,
            side,
            bound: Bound::At(bound),
        };
        match s {
            Subject::Node(n) => self.caller().state_bound(self.tenant, n, &statement).await,
            Subject::Edge(e) => {
                self.caller()
                    .state_edge_bound(self.tenant, e, &statement)
                    .await
            }
        }
        .unwrap()
    }

    /// How many bound statements the subject holds, which a held one stays
    /// among.
    async fn bound_statements(&self, s: Subject) -> i64 {
        self.db
            .admin()
            .await
            .query_typed(
                "select count(*) from gnomon.bound_statement where versioned_id = $1",
                &[(&s.id(), tokio_postgres::types::Type::UUID)],
            )
            .await
            .unwrap()[0]
            .get(0)
    }
}

/// A gold plan from an Episode of Authority 1 over [Jan, Apr), and a basic
/// one from an Episode of Authority 3 from April on, so the two
/// Contributions meet on 1 April. It returns the subject, the first
/// Version's ID and the higher Episode.
async fn gold_then_basic(w: &World, on: On) -> (Subject, VersionId, EpisodeId) {
    let low = w.episode(at(2024, 1, 1), Some(1)).await;
    let high = w.episode(at(2024, 2, 1), Some(3)).await;
    let s = w
        .subject(
            on,
            low,
            ValidTime::between(at(2024, 1, 1), at(2024, 4, 1)),
            json!({ "plan": "gold" }),
        )
        .await;
    w.write_to(
        s,
        high,
        ValidTime::since(at(2024, 4, 1)),
        json!({ "plan": "basic" }),
    )
    .await;
    let first = w.read_at(s, at(2024, 2, 1)).await.unwrap();
    assert_eq!(first.valid_time.to, Bound::At(at(2024, 4, 1)), "{on:?}");
    (s, first.id, high)
}

/// Asserts that gold holds over [Jan, Apr) in `version` and basic from April.
async fn assert_meeting_on_april(w: &World, on: On, s: Subject, version: VersionId) {
    for day in [at(2024, 2, 15), at(2024, 3, 15)] {
        let gold = w.read_at(s, day).await;
        let gold = gold.unwrap_or_else(|| panic!("{on:?}: no Version on {day}: a gap opened"));
        assert_eq!(gold.id, version, "{on:?}: the first Version stays current");
        assert_eq!(gold.values["plan"], "gold", "{on:?}");
        assert_eq!(gold.valid_time.to, Bound::At(at(2024, 4, 1)), "{on:?}");
    }
    let basic = w.read_at(s, at(2024, 4, 15)).await.unwrap();
    assert_eq!(basic.values["plan"], "basic", "{on:?}");
    assert_eq!(basic.valid_time.from, Bound::At(at(2024, 4, 1)), "{on:?}");
}

#[tokio::test]
async fn a_peer_restating_the_bound_of_a_held_statement_makes_a_correction() {
    for on in [On::Node, On::Edge] {
        let w = World::meeting().await;
        w.retract_an_unrelated_episode().await;
        // Other Nodes or Edges of the Tenant, so the statements below must
        // find their own one's Kind.
        let other = w.episode(at(2024, 1, 1), Some(0)).await;
        for _ in 0..2 {
            w.subject(on, other, ValidTime::UNKNOWN, json!({ "plan": "x" }))
                .await;
        }
        let first = w.episode(at(2024, 1, 1), Some(5)).await;
        let s = w
            .subject(
                on,
                first,
                ValidTime::between(at(2024, 1, 1), at(2024, 4, 1)),
                json!({ "plan": "gold" }),
            )
            .await;
        let version = w.read_at(s, at(2024, 2, 1)).await.unwrap().id;
        let weak = w.episode(at(2024, 6, 1), Some(0)).await;
        let held = w
            .state_on(s, version, weak, BoundSide::End, at(2024, 2, 15))
            .await;
        assert!(held.opened.is_empty(), "{on:?}");

        // The held statement gave the end it names to no Version, so stating
        // the same end with an equal Authority corrects the April end.
        let peer = w.episode(at(2024, 6, 2), Some(5)).await;
        let outcome = w
            .state_on(s, version, peer, BoundSide::End, at(2024, 2, 15))
            .await;
        assert_eq!(outcome.change, BoundChange::Correction, "{on:?}");
        assert_eq!(outcome.opened.len(), 1, "{on:?}");
        assert!(w.read_at(s, at(2024, 3, 1)).await.is_none(), "{on:?}");

        // The end an equal Authority gave counts, so another equal
        // Authority can move it again.
        let version = w.read_at(s, at(2024, 2, 1)).await.unwrap().id;
        let again = w.episode(at(2024, 6, 3), Some(5)).await;
        let outcome = w
            .state_on(s, version, again, BoundSide::End, at(2024, 2, 10))
            .await;
        assert_eq!(outcome.opened.len(), 1, "{on:?}");
        assert!(w.read_at(s, at(2024, 2, 12)).await.is_none(), "{on:?}");

        // And the April end the Contribution itself gives is a change too.
        let version = w.read_at(s, at(2024, 2, 1)).await.unwrap().id;
        let back = w.episode(at(2024, 6, 4), Some(5)).await;
        let outcome = w
            .state_on(s, version, back, BoundSide::End, at(2024, 4, 1))
            .await;
        assert_eq!(outcome.change, BoundChange::Correction, "{on:?}");
        assert!(w.read_at(s, at(2024, 3, 15)).await.is_some(), "{on:?}");
    }
}

#[tokio::test]
async fn a_bound_where_contributions_meet_is_held_whole_when_its_authority_falls_between_theirs() {
    for on in [On::Node, On::Edge] {
        let w = World::meeting().await;
        let (s, first, _) = gold_then_basic(&w, on).await;
        let before = w.bound_statements(s).await;

        // Earlier: moving the end to March would leave basic's start, which
        // Authority 3 holds, in April, and open a gap.
        let middle = w.episode(at(2024, 6, 1), Some(2)).await;
        let outcome = w
            .state_on(s, first, middle, BoundSide::End, at(2024, 3, 1))
            .await;
        assert!(
            outcome.opened.is_empty(),
            "{on:?}: the held statement opened no Version"
        );
        assert_meeting_on_april(&w, on, s, first).await;
        // One statement for each Contribution: gold's end and basic's start,
        // and on an Edge the end and start of `holds` too.
        let per_call = match on {
            On::Node => 2,
            On::Edge => 4,
        };
        let stored = w.bound_statements(s).await;
        assert_eq!(
            stored,
            before + per_call,
            "{on:?}: the statements about both Contributions are stored"
        );

        // Later: moving the end to May is held the same way.
        let middle = w.episode(at(2024, 6, 2), Some(2)).await;
        let outcome = w
            .state_on(s, first, middle, BoundSide::End, at(2024, 5, 1))
            .await;
        assert!(
            outcome.opened.is_empty(),
            "{on:?}: the held statement opened no Version"
        );
        assert_meeting_on_april(&w, on, s, first).await;
        assert_eq!(w.bound_statements(s).await, stored + per_call, "{on:?}");
    }
}

#[tokio::test]
async fn a_statement_that_outranks_a_held_group_makes_a_correction_of_its_bound() {
    for on in [On::Node, On::Edge] {
        let w = World::meeting().await;
        let (s, first, _) = gold_then_basic(&w, on).await;
        w.retract_an_unrelated_episode().await;
        let middle = w.episode(at(2024, 6, 1), Some(2)).await;
        w.state_on(s, first, middle, BoundSide::End, at(2024, 3, 1))
            .await;
        assert_meeting_on_april(&w, on, s, first).await;

        // The held statement gave no Contribution its March bound, so
        // Authority 3 can state it.
        let strong = w.episode(at(2024, 6, 2), Some(3)).await;
        let outcome = w
            .state_on(s, first, strong, BoundSide::End, at(2024, 3, 1))
            .await;
        assert_eq!(outcome.change, BoundChange::Correction, "{on:?}");
        assert!(!outcome.opened.is_empty(), "{on:?}");
        let moved = w.read_at(s, at(2024, 3, 15)).await.unwrap();
        assert_eq!(moved.values["plan"], "basic", "{on:?}");
    }
}

#[tokio::test]
async fn an_end_two_properties_share_is_held_whole_when_its_authority_falls_between_theirs() {
    for on in [On::Node, On::Edge] {
        let w = World::meeting().await;
        // The plan from Authority 1 and the seats from Authority 3 both end
        // on 1 April, so one Version holds both.
        let low = w.episode(at(2024, 1, 1), Some(1)).await;
        let high = w.episode(at(2024, 2, 1), Some(3)).await;
        let quarter = ValidTime::between(at(2024, 1, 1), at(2024, 4, 1));
        let s = w.subject(on, low, quarter, json!({ "plan": "gold" })).await;
        w.write_to(s, high, quarter, json!({ "seats": 5 })).await;
        let version = w.read_at(s, at(2024, 2, 1)).await.unwrap();
        assert_eq!(version.values["seats"], 5, "{on:?}");

        // Earlier, then later: neither moves the plan's end without the
        // seats' end.
        for (day, end) in [(1, at(2024, 3, 1)), (2, at(2024, 5, 1))] {
            let middle = w.episode(at(2024, 6, day), Some(2)).await;
            let outcome = w.state_on(s, version.id, middle, BoundSide::End, end).await;
            assert!(
                outcome.opened.is_empty(),
                "{on:?}: the held statement opened no Version"
            );
            for day in [at(2024, 3, 15), at(2024, 3, 31)] {
                let after = w.read_at(s, day).await.unwrap();
                assert_eq!(after.id, version.id, "{on:?}: the Version did not split");
                assert_eq!(after.values["plan"], "gold", "{on:?}");
                assert_eq!(after.values["seats"], 5, "{on:?}");
                assert_eq!(after.valid_time.to, Bound::At(at(2024, 4, 1)), "{on:?}");
            }
            assert!(
                w.read_at(s, at(2024, 4, 15)).await.is_none(),
                "{on:?}: nothing holds after April"
            );
        }
    }
}

/// States the end of gold's Version in March, citing an Episode of
/// Authority 2, which the higher Episode's basic plan holds.
async fn held_march_end(w: &World, s: Subject, first: VersionId) {
    let middle = w.episode(at(2024, 6, 1), Some(2)).await;
    w.state_on(s, first, middle, BoundSide::End, at(2024, 3, 1))
        .await;
}

/// Asserts that gold holds until 1 March and nothing holds after it.
async fn assert_gold_ends_in_march(w: &World, on: On, s: Subject) {
    let gold = w.read_at(s, at(2024, 2, 15)).await.unwrap();
    assert_eq!(gold.values["plan"], "gold", "{on:?}");
    assert_eq!(
        gold.valid_time.to,
        Bound::At(at(2024, 3, 1)),
        "{on:?}: the held statement took effect"
    );
    for day in [at(2024, 3, 15), at(2024, 4, 15)] {
        assert!(w.read_at(s, day).await.is_none(), "{on:?}: {day}");
    }
}

#[tokio::test]
async fn erasing_the_higher_episode_lets_a_held_bound_where_contributions_meet_take_effect() {
    for on in [On::Node, On::Edge] {
        let w = World::meeting().await;
        let (s, first, high) = gold_then_basic(&w, on).await;
        held_march_end(&w, s, first).await;
        w.caller().erase_episode(w.tenant, high).await.unwrap();
        assert_gold_ends_in_march(&w, on, s).await;
    }
}

/// An `account` with gold from an Episode of Authority 9 in January, then
/// silver from an Episode of Authority 0 in February, which latest-wins lets win
/// and which the caller then erases. `account` keeps latest-wins while
/// `contract`, another Kind of the Tenant, ranks. Returns the Node, the
/// February Episode, the silver Version and a March Episode of Authority 0.
async fn gold_then_erased_silver(w: &World) -> (NodeId, EpisodeId, VersionId, EpisodeId) {
    w.set_rule("account", MergeRule::LatestWins).await.unwrap();
    let strong = w.episode(at(2024, 1, 1), Some(9)).await;
    let node = w
        .create(
            "account",
            strong,
            ValidTime::UNKNOWN,
            json!({ "plan": "gold" }),
        )
        .await;
    let erased = w.episode(at(2024, 2, 1), Some(0)).await;
    w.write(
        node,
        erased,
        ValidTime::UNKNOWN,
        json!({ "plan": "silver" }),
    )
    .await;
    let silver = w.read(node, at(2024, 6, 1)).await.unwrap();
    assert_eq!(silver.values, values(json!({ "plan": "silver" })));
    let march = w.episode(at(2024, 3, 1), Some(0)).await;
    (node, erased, silver.id, march)
}

#[tokio::test]
async fn an_erasure_replays_a_write_that_opened_no_version_under_the_rule_its_kind_had_then() {
    // A step whose write opened no Version recorded no rule, so the replay
    // takes the rule `account` had at that step (0005's header): not
    // another Kind's, and not one set after it.
    let w = World::meeting().await;
    let (node, erased, silver, march) = gold_then_erased_silver(&w).await;
    w.write(node, march, ValidTime::UNKNOWN, json!({ "plan": "silver" }))
        .await;
    assert_eq!(
        w.read(node, at(2024, 6, 1)).await.unwrap().id,
        silver,
        "the same value opened no Version"
    );
    w.set_rule("account", MergeRule::Ranked).await.unwrap();

    w.caller().erase_episode(w.tenant, erased).await.unwrap();

    // By latest-wins March's silver beats January's gold. By Authority gold
    // would win.
    assert_eq!(
        w.plan(node, at(2024, 6, 1)).await.as_deref(),
        Some("silver")
    );
}

#[tokio::test]
async fn an_erasure_replays_a_write_that_opened_no_version_under_the_rule_it_recorded_though_its_transaction_changed_the_rule()
 {
    // The March write opens no Version under latest-wins, and the same
    // transaction then turns ranked merge on. The write's Contribution
    // records latest-wins, the rule it read, and the replay merges under that
    // (ADR-0055).
    let w = World::meeting().await;
    let (node, erased, silver, march) = gold_then_erased_silver(&w).await;
    let mut tx = w.caller().transaction(w.tenant).await.unwrap();
    let outcome = tx
        .write_node(
            node,
            &Patch::new(
                march,
                ValidTime::UNKNOWN,
                values(json!({ "plan": "silver" })),
            ),
        )
        .await
        .unwrap();
    assert!(
        outcome.opened.is_empty(),
        "the same value opened no Version"
    );
    tx.set_merge_rule("account", MergeRule::Ranked)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(w.read(node, at(2024, 6, 1)).await.unwrap().id, silver);

    w.caller().erase_episode(w.tenant, erased).await.unwrap();

    // By latest-wins March's silver beats January's gold. By Authority gold
    // would win.
    assert_eq!(
        w.plan(node, at(2024, 6, 1)).await.as_deref(),
        Some("silver")
    );
}

#[tokio::test]
async fn an_erasure_replays_a_held_bound_as_held_until_the_retraction_that_let_it_take_effect() {
    for on in [On::Node, On::Edge] {
        let w = World::meeting().await;
        let (s, first, high) = gold_then_basic(&w, on).await;
        // An Episode whose Erasure replays the subject's history.
        let erased = w.episode(at(2024, 1, 15), Some(0)).await;
        w.write_to(
            s,
            erased,
            ValidTime::between(at(2024, 6, 1), at(2024, 7, 1)),
            json!({ "seats": 5 }),
        )
        .await;
        let middle = w.episode(at(2024, 6, 1), Some(2)).await;
        let held = w
            .state_on(s, first, middle, BoundSide::End, at(2024, 3, 1))
            .await;
        w.caller().retract_episode(w.tenant, high).await.unwrap();
        w.caller().erase_episode(w.tenant, erased).await.unwrap();

        // Between the statement and the Retraction, gold still ran to April.
        let as_of = AsOf::at(at(2024, 3, 15), held.recorded_at);
        let plan = match s {
            Subject::Node(n) => w
                .caller()
                .read_node(w.tenant, n, as_of)
                .await
                .unwrap()
                .map(|v| v.values),
            Subject::Edge(e) => w
                .caller()
                .read_edge(w.tenant, e, as_of)
                .await
                .unwrap()
                .map(|v| v.values),
        };
        assert_eq!(
            plan.as_ref().map(|v| v["plan"].clone()),
            Some(json!("gold")),
            "{on:?}"
        );
        assert_gold_ends_in_march(&w, on, s).await;
    }
}

#[tokio::test]
async fn retracting_the_higher_episode_lets_a_held_bound_where_contributions_meet_take_effect() {
    for on in [On::Node, On::Edge] {
        let w = World::meeting().await;
        let (s, first, high) = gold_then_basic(&w, on).await;
        held_march_end(&w, s, first).await;
        w.caller().retract_episode(w.tenant, high).await.unwrap();
        assert_gold_ends_in_march(&w, on, s).await;
    }
}

#[tokio::test]
async fn a_bound_where_contributions_meet_moves_both_when_its_authority_is_at_least_theirs() {
    for authority in [3, 5] {
        for on in [On::Node, On::Edge] {
            let w = World::meeting().await;
            let (s, first, _) = gold_then_basic(&w, on).await;
            let strong = w.episode(at(2024, 6, 1), Some(authority)).await;
            let outcome = w
                .state_on(s, first, strong, BoundSide::End, at(2024, 3, 1))
                .await;
            assert!(!outcome.opened.is_empty(), "{on:?}");
            let gold = w.read_at(s, at(2024, 2, 15)).await.unwrap();
            assert_eq!(gold.valid_time.to, Bound::At(at(2024, 3, 1)), "{on:?}");
            let basic = w.read_at(s, at(2024, 3, 15)).await.unwrap();
            assert_eq!(basic.values["plan"], "basic", "{on:?}");
            assert_eq!(basic.valid_time.from, Bound::At(at(2024, 3, 1)), "{on:?}");
        }
    }
}

/// States the end of gold's Version in May, citing an Episode of Authority
/// 2, which the higher Episode's basic plan holds.
async fn held_may_end(w: &World, s: Subject, first: VersionId) {
    let middle = w.episode(at(2024, 6, 1), Some(2)).await;
    w.state_on(s, first, middle, BoundSide::End, at(2024, 5, 1))
        .await;
}

/// Asserts that gold holds until 1 May and nothing holds after it.
async fn assert_gold_ends_in_may(w: &World, on: On, s: Subject) {
    for day in [at(2024, 2, 15), at(2024, 4, 15)] {
        let gold = w
            .read_at(s, day)
            .await
            .unwrap_or_else(|| panic!("{on:?}: no Version on {day}"));
        assert_eq!(gold.values["plan"], "gold", "{on:?}: {day}");
        assert_eq!(
            gold.valid_time.to,
            Bound::At(at(2024, 5, 1)),
            "{on:?}: the held statement took effect"
        );
    }
    assert!(w.read_at(s, at(2024, 5, 15)).await.is_none(), "{on:?}");
}

#[tokio::test]
async fn erasing_the_higher_episode_lets_a_held_later_bound_where_contributions_meet_take_effect() {
    for on in [On::Node, On::Edge] {
        let w = World::meeting().await;
        let (s, first, high) = gold_then_basic(&w, on).await;
        held_may_end(&w, s, first).await;
        w.caller().erase_episode(w.tenant, high).await.unwrap();
        assert_gold_ends_in_may(&w, on, s).await;
    }
}

#[tokio::test]
async fn retracting_the_higher_episode_lets_a_held_later_bound_where_contributions_meet_take_effect()
 {
    for on in [On::Node, On::Edge] {
        let w = World::meeting().await;
        let (s, first, high) = gold_then_basic(&w, on).await;
        held_may_end(&w, s, first).await;
        w.caller().retract_episode(w.tenant, high).await.unwrap();
        assert_gold_ends_in_may(&w, on, s).await;
    }
}

#[tokio::test]
async fn retracting_the_higher_episode_brings_back_a_lower_value_it_outranked_as_erasure_does() {
    // On an Edge, gold's Episode supplies `holds` from January on, so the
    // Version from April cites it too (#251).
    for (on, retract) in [
        (On::Node, false),
        (On::Node, true),
        (On::Edge, false),
        (On::Edge, true),
    ] {
        let w = World::meeting().await;
        // Gold from Authority 1 for all time, and basic from Authority 3
        // from April, which outranks gold there.
        let low = w.episode(at(2024, 1, 1), Some(1)).await;
        let high = w.episode(at(2024, 2, 1), Some(3)).await;
        let s = w
            .subject(
                on,
                low,
                ValidTime::since(at(2024, 1, 1)),
                json!({ "plan": "gold" }),
            )
            .await;
        w.write_to(
            s,
            high,
            ValidTime::since(at(2024, 4, 1)),
            json!({ "plan": "basic" }),
        )
        .await;
        if retract {
            w.caller().retract_episode(w.tenant, high).await.unwrap();
        } else {
            w.caller().erase_episode(w.tenant, high).await.unwrap();
        }
        let after = w
            .read_at(s, at(2024, 5, 15))
            .await
            .unwrap_or_else(|| panic!("{on:?}, retract {retract}: no Version in May"));
        assert_eq!(after.values["plan"], "gold", "{on:?}, retract {retract}");
    }
}

#[tokio::test]
async fn a_bound_statement_that_a_held_one_overtook_is_a_conflict_and_runs_again() {
    for on in [On::Node, On::Edge] {
        let w = World::meeting().await;
        let (s, first, _) = gold_then_basic(&w, on).await;
        let strong = w.episode(at(2024, 6, 2), Some(3)).await;
        let statement = BoundStatement {
            episode: strong,
            version: first,
            side: BoundSide::End,
            bound: Bound::At(at(2024, 3, 1)),
        };

        // A starts, then another call states the same end from Authority 2
        // and commits. Ranked merge holds that group whole, so it opens no
        // Version, and only the bound statement shows that it overtook A.
        let mut a = w.caller().transaction(w.tenant).await.unwrap();
        held_march_end(&w, s, first).await;
        let late = match s {
            Subject::Node(n) => a.state_bound(n, &statement).await,
            Subject::Edge(e) => a.state_edge_bound(e, &statement).await,
        };
        assert_overtaken(late);
        drop(a);

        // Run again, the statement outranks the held one.
        match s {
            Subject::Node(n) => w.caller().state_bound(w.tenant, n, &statement).await,
            Subject::Edge(e) => w.caller().state_edge_bound(w.tenant, e, &statement).await,
        }
        .unwrap();

        let gold = w.read_at(s, at(2024, 2, 15)).await.unwrap();
        assert_eq!(gold.valid_time.to, Bound::At(at(2024, 3, 1)), "{on:?}");
        let basic = w.read_at(s, at(2024, 3, 15)).await.unwrap();
        assert_eq!(basic.values["plan"], "basic", "{on:?}");
        assert_eq!(basic.valid_time.from, Bound::At(at(2024, 3, 1)), "{on:?}");
    }
}

#[tokio::test]
async fn a_patch_that_a_held_bound_statement_overtook_is_a_conflict_and_leaves_the_version_whole() {
    // Each side: the held bound, the patch that touches the Version on that
    // side, an instant the bound would leave the plan out of, and one the
    // patch covers.
    let march = (at(2024, 3, 1), at(2024, 4, 1), at(2024, 5, 1));
    let february = (at(2024, 2, 1), at(2023, 12, 1), at(2024, 1, 1));
    for (side, (bound, from, to), inside, patched) in [
        (BoundSide::End, march, at(2024, 3, 15), at(2024, 4, 15)),
        (
            BoundSide::Start,
            february,
            at(2024, 1, 15),
            at(2023, 12, 15),
        ),
    ] {
        for on in [On::Node, On::Edge] {
            let w = World::meeting().await;
            // The plan from Authority 1 and the seats from Authority 3 both
            // hold over the first quarter, so one Version holds both.
            let low = w.episode(at(2024, 1, 1), Some(1)).await;
            let high = w.episode(at(2024, 2, 1), Some(3)).await;
            let quarter = ValidTime::between(at(2024, 1, 1), at(2024, 4, 1));
            let s = w.subject(on, low, quarter, json!({ "plan": "gold" })).await;
            w.write_to(s, high, quarter, json!({ "seats": 5 })).await;
            let version = w.read_at(s, at(2024, 2, 15)).await.unwrap();
            let patching = w.episode(at(2024, 7, 1), Some(0)).await;
            let patch = Patch::new(
                patching,
                ValidTime::between(from, to),
                values(json!({ "plan": "basic" })),
            );

            // A starts, then another call states the bound of both from
            // Authority 2 and commits. Ranked merge holds that group whole,
            // so it opens no Version. A's patch touches the Version, and A
            // is refused: its merge would recompute the Version without the
            // statement (#551). Run again, the merge holds the group whole,
            // so the patch does not move the plan's bound alone (#259).
            let mut a = w.caller().transaction(w.tenant).await.unwrap();
            let middle = w.episode(at(2024, 6, 1), Some(2)).await;
            let held = w.state_on(s, version.id, middle, side, bound).await;
            assert!(held.opened.is_empty(), "{side:?} {on:?}");
            let late = match s {
                Subject::Node(n) => a.write_node(n, &patch).await,
                Subject::Edge(e) => a.write_edge(e, &patch).await,
            };
            assert_overtaken(late);
            drop(a);
            match s {
                Subject::Node(n) => w.caller().write_node(w.tenant, n, &patch).await,
                Subject::Edge(e) => w.caller().write_edge(w.tenant, e, &patch).await,
            }
            .unwrap();

            let after = w.read_at(s, inside).await.unwrap();
            assert_eq!(
                after.id, version.id,
                "{side:?} {on:?}: the Version did not split"
            );
            assert_eq!(after.values["plan"], "gold", "{side:?} {on:?}");
            assert_eq!(after.values["seats"], 5, "{side:?} {on:?}");
            let beside = w.read_at(s, patched).await.unwrap();
            assert_eq!(beside.values["plan"], "basic", "{side:?} {on:?}");
        }
    }
}

// A group counts only if every row of it is the statement taken for the bound
// it names, and is otherwise held whole (ADR-0008, #576). Groups are resolved
// from the top of the merge order down.

impl On {
    /// The ranking Kind of the subject.
    fn kind(self) -> &'static str {
        match self {
            On::Node => "contract",
            On::Edge => "subscribes",
        }
    }

    /// How many bound statements one call stores for two bounds, where an
    /// Edge's `holds` Contributions are stated too.
    fn per_call(self, bounds: i64) -> i64 {
        match self {
            On::Node => bounds,
            On::Edge => 2 * bounds,
        }
    }
}

/// The sequence of #576. Episode E1 (Authority 0) states gold over [Jan, Jul),
/// E5 (Authority 5) ends it in May, and E2 (Authority 0) states platinum from
/// May. E3 (Authority 1) then states the end of gold at `bound`, where gold's
/// end and platinum's start meet. Neither Contribution outranks E3, but E5's
/// statement is taken for the end of gold. Returns the subject, the Version of
/// gold, E5's Episode and the outcome of E3's statement.
async fn the_sequence_of_576(
    w: &World,
    on: On,
    bound: Timestamp,
) -> (Subject, VersionId, EpisodeId, BoundOutcome) {
    let e1 = w.episode(at(2024, 1, 1), Some(0)).await;
    let e5 = w.episode(at(2024, 2, 1), Some(5)).await;
    let e2 = w.episode(at(2024, 3, 1), Some(0)).await;
    let e3 = w.episode(at(2024, 4, 1), Some(1)).await;
    let s = w
        .subject(
            on,
            e1,
            ValidTime::between(at(2024, 1, 1), at(2024, 7, 1)),
            json!({ "plan": "gold" }),
        )
        .await;
    let gold = w.read_at(s, at(2024, 2, 1)).await.unwrap().id;
    w.state_on(s, gold, e5, BoundSide::End, at(2024, 5, 1))
        .await;
    w.write_to(
        s,
        e2,
        ValidTime::since(at(2024, 5, 1)),
        json!({ "plan": "platinum" }),
    )
    .await;
    let gold = w.read_at(s, at(2024, 2, 1)).await.unwrap().id;
    let before = w.bound_statements(s).await;
    let outcome = w.state_on(s, gold, e3, BoundSide::End, bound).await;
    assert_eq!(
        w.bound_statements(s).await,
        before + on.per_call(2),
        "{on:?}: the statements about both Contributions are stored"
    );
    (s, gold, e5, outcome)
}

/// Gold holds until `end` and platinum from `end`, with no gap or overlap, on
/// every read around it.
async fn assert_gold_then_platinum_at(w: &World, on: On, s: Subject, end: Timestamp) {
    let gold = w.read_at(s, at(2024, 4, 15)).await.unwrap();
    assert_eq!(gold.values["plan"], "gold", "{on:?}");
    assert_eq!(gold.valid_time.to, Bound::At(end), "{on:?}");
    let platinum = w.read_at(s, end).await.unwrap();
    assert_eq!(platinum.values["plan"], "platinum", "{on:?}");
    assert_eq!(platinum.valid_time.from, Bound::At(end), "{on:?}");
    assert_ne!(gold.id, platinum.id, "{on:?}");
    // The last day of gold and the first of platinum are one apart: nothing
    // reads between, and nothing reads twice.
    let day_before = end.checked_sub(jiff::SignedDuration::from_secs(1)).unwrap();
    let last = w.read_at(s, day_before).await.unwrap();
    assert_eq!(last.id, gold.id, "{on:?}: a gap opens before {end}");
    assert!(
        w.read_at(s, at(2024, 8, 1)).await.unwrap().values["plan"] == "platinum",
        "{on:?}"
    );
}

#[tokio::test]
async fn a_group_that_loses_one_bound_to_a_higher_statement_is_held_whole_and_leaves_no_gap() {
    for on in [On::Node, On::Edge] {
        let w = World::meeting().await;
        let (s, _, _, outcome) = the_sequence_of_576(&w, on, at(2024, 6, 1)).await;
        assert_eq!(outcome.change, BoundChange::Correction, "{on:?}");
        assert!(
            outcome.opened.is_empty(),
            "{on:?}: the held statement opened no Version"
        );
        // Gold ends in May and platinum starts in May, on every read.
        assert_gold_then_platinum_at(&w, on, s, at(2024, 5, 1)).await;
        assert!(
            w.read_at(s, at(2024, 5, 15)).await.unwrap().values["plan"] == "platinum",
            "{on:?}: nothing reads gold or nothing in [May, Jun)"
        );
    }
}

#[tokio::test]
async fn a_group_that_loses_one_bound_to_a_higher_statement_is_held_whole_and_leaves_no_overlap() {
    for on in [On::Node, On::Edge] {
        let w = World::meeting().await;
        let (s, _, _, outcome) = the_sequence_of_576(&w, on, at(2024, 4, 1)).await;
        assert_eq!(outcome.change, BoundChange::Correction, "{on:?}");
        assert!(
            outcome.opened.is_empty(),
            "{on:?}: the held statement opened no Version"
        );
        // Stating April moves neither side: [Apr, May) is gold's alone.
        assert_gold_then_platinum_at(&w, on, s, at(2024, 5, 1)).await;
        let inside = w.read_at(s, at(2024, 4, 15)).await.unwrap();
        assert_eq!(inside.values["plan"], "gold", "{on:?}");
    }
}

/// Erasing or retracting the Episode of the statement that took the bound
/// releases the group, and gold's end and platinum's start both move to June.
#[tokio::test]
async fn releasing_the_statement_that_took_the_bound_releases_the_group_and_moves_both_sides() {
    for on in [On::Node, On::Edge] {
        for retract in [false, true] {
            let w = World::meeting().await;
            let (s, _, e5, _) = the_sequence_of_576(&w, on, at(2024, 6, 1)).await;
            if retract {
                w.caller().retract_episode(w.tenant, e5).await.unwrap();
            } else {
                w.caller().erase_episode(w.tenant, e5).await.unwrap();
            }
            let gold = w.read_at(s, at(2024, 5, 15)).await.unwrap();
            assert_eq!(gold.values["plan"], "gold", "{on:?} {retract}");
            assert_eq!(gold.valid_time.to, Bound::At(at(2024, 6, 1)), "{on:?}");
            let platinum = w.read_at(s, at(2024, 6, 1)).await.unwrap();
            assert_eq!(platinum.values["plan"], "platinum", "{on:?} {retract}");
            assert_eq!(
                platinum.valid_time.from,
                Bound::At(at(2024, 6, 1)),
                "{on:?}"
            );
        }
    }
}

/// Three groups in descending merge order: A states the end of the plan, B
/// the end the plan and the seats share, and C the end of the seats alone.
/// B loses the end of the plan to A, so it is held. C takes the end of the
/// seats: the hold does not spread to it.
#[tokio::test]
async fn the_hold_of_a_group_does_not_spread_to_the_group_below_it() {
    for on in [On::Node, On::Edge] {
        let w = World::meeting().await;
        let write = w.episode(at(2024, 1, 1), Some(0)).await;
        let c = w.episode(at(2024, 2, 1), Some(1)).await;
        let a = w.episode(at(2024, 3, 1), Some(5)).await;
        let b = w.episode(at(2024, 4, 1), Some(3)).await;
        // The plan ends in April and the seats in June.
        let s = w
            .subject(
                on,
                write,
                ValidTime::between(at(2024, 1, 1), at(2024, 4, 1)),
                json!({ "plan": "gold" }),
            )
            .await;
        w.write_to(
            s,
            write,
            ValidTime::between(at(2024, 1, 1), at(2024, 6, 1)),
            json!({ "seats": 5 }),
        )
        .await;
        // C: the end of the seats, June to July. Nothing else ends in June.
        let seats = w.read_at(s, at(2024, 5, 1)).await.unwrap().id;
        w.state_on(s, seats, c, BoundSide::End, at(2024, 7, 1))
            .await;
        // A: the end of the plan, April to July, where it meets the seats'.
        let both = w.read_at(s, at(2024, 2, 1)).await.unwrap().id;
        w.state_on(s, both, a, BoundSide::End, at(2024, 7, 1)).await;
        let joined = w.read_at(s, at(2024, 2, 1)).await.unwrap();
        assert_eq!(joined.valid_time.to, Bound::At(at(2024, 7, 1)), "{on:?}");
        // B: the end both share, July to August. A's statement is taken for
        // the end of the plan, so B is held whole.
        let before = w.bound_statements(s).await;
        let outcome = w
            .state_on(s, joined.id, b, BoundSide::End, at(2024, 8, 1))
            .await;
        assert_eq!(outcome.change, BoundChange::Correction, "{on:?}");
        assert!(outcome.opened.is_empty(), "{on:?}: B is held");
        assert_eq!(
            w.bound_statements(s).await,
            before + on.per_call(2),
            "{on:?}"
        );

        // A counts, and C counts: both end in July, and nothing holds after.
        let june = w.read_at(s, at(2024, 6, 15)).await.unwrap();
        assert_eq!(june.values["plan"], "gold", "{on:?}: A counts");
        assert_eq!(june.values["seats"], 5, "{on:?}: C counts");
        assert_eq!(june.valid_time.to, Bound::At(at(2024, 7, 1)), "{on:?}");
        assert!(
            w.read_at(s, at(2024, 7, 15)).await.is_none(),
            "{on:?}: B's August end for the seats alone did not take effect"
        );
    }
}

/// A group recorded under latest-wins is never held for a lost bound, and a
/// group held for one still counts for the rule that orders that bound
/// (ADR-0055), so the result is one and the same however often it is computed.
/// A (Authority 5) ends gold in April under ranked merge. L (Authority 0) ends
/// it in June under latest-wins, and wins. Platinum starts in June. G
/// (Authority 3) states August under ranked merge, where gold's end and
/// platinum's start meet. G is the latest statement that counts, so ranked
/// merge orders the end of gold: A's April is taken, and G is held whole.
/// Platinum starts in June as it was written, and an Erasure that replays the
/// subject gives the same.
#[tokio::test]
async fn a_group_held_for_a_lost_bound_still_chooses_the_rule_that_orders_it() {
    for on in [On::Node, On::Edge] {
        let w = World::meeting().await;
        w.db.grant_erasure("gnomon_worker").await;
        let first = w.episode(at(2024, 1, 1), Some(0)).await;
        let a = w.episode(at(2024, 2, 1), Some(5)).await;
        let l = w.episode(at(2024, 3, 1), Some(0)).await;
        let platinum = w.episode(at(2024, 4, 1), Some(0)).await;
        let g = w.episode(at(2024, 5, 1), Some(3)).await;
        let s = w
            .subject(
                on,
                first,
                ValidTime::between(at(2024, 1, 1), at(2024, 12, 1)),
                json!({ "plan": "gold" }),
            )
            .await;
        let gold = w.read_at(s, at(2024, 2, 1)).await.unwrap().id;
        w.state_on(s, gold, a, BoundSide::End, at(2024, 4, 1)).await;
        w.set_rule(on.kind(), MergeRule::LatestWins).await.unwrap();
        let gold = w.read_at(s, at(2024, 2, 1)).await.unwrap().id;
        w.state_on(s, gold, l, BoundSide::End, at(2024, 6, 1)).await;
        assert_eq!(
            w.read_at(s, at(2024, 2, 1)).await.unwrap().valid_time.to,
            Bound::At(at(2024, 6, 1)),
            "{on:?}: latest-wins takes L's end"
        );
        w.write_to(
            s,
            platinum,
            ValidTime::since(at(2024, 6, 1)),
            json!({ "plan": "platinum" }),
        )
        .await;
        w.set_rule(on.kind(), MergeRule::Ranked).await.unwrap();
        let gold = w.read_at(s, at(2024, 2, 1)).await.unwrap().id;
        // G's statement is a change, and it opens the Version that gold's
        // end in April closes: it brings A's older end back (ADR-0055). The
        // start of platinum it names does not move.
        let outcome = w.state_on(s, gold, g, BoundSide::End, at(2024, 8, 1)).await;
        assert_eq!(outcome.change, BoundChange::Correction, "{on:?}");

        let unrelated = w.episode(at(2024, 1, 3), Some(0)).await;
        for replayed in [false, true] {
            if replayed {
                w.write_to(
                    s,
                    unrelated,
                    ValidTime::between(at(2030, 1, 1), at(2030, 2, 1)),
                    json!({ "seats": 1 }),
                )
                .await;
                w.caller().erase_episode(w.tenant, unrelated).await.unwrap();
            }
            let held = w.read_at(s, at(2024, 3, 15)).await.unwrap();
            assert_eq!(held.valid_time.to, Bound::At(at(2024, 4, 1)), "{on:?}");
            assert!(
                w.read_at(s, at(2024, 5, 15)).await.is_none(),
                "{on:?} {replayed}: A's end reclaims it"
            );
            let starts = w.read_at(s, at(2024, 7, 1)).await.unwrap();
            assert_eq!(starts.values["plan"], "platinum", "{on:?} {replayed}");
            assert_eq!(starts.valid_time.from, Bound::At(at(2024, 6, 1)), "{on:?}");
        }
    }
}

/// The insert check reads after it has waited for the Node's lock, so it
/// judges a bound statement against what the holder of the lock committed
/// meanwhile (ADR-0007, ADR-0026). Two statements, inserted past the write
/// functions, take no lock before their own insert. Alone, each is within
/// gold's [Jan, Jul). Together they leave no Valid time, so the one that
/// waited is refused.
#[tokio::test]
async fn a_bound_statement_that_waited_for_the_lock_is_judged_against_what_committed_meanwhile() {
    let w = World::meeting().await;
    let first = w.episode(at(2024, 1, 1), Some(0)).await;
    let s = w
        .subject(
            On::Node,
            first,
            ValidTime::between(at(2024, 1, 1), at(2024, 7, 1)),
            json!({ "plan": "gold" }),
        )
        .await;
    let claims = json!({ "role": "authenticated",
        "app_metadata": { "tenant_id": w.tenant.0.to_string(), "scopes": [SCOPE] } })
    .to_string();
    let insert = |side: &str, bound: &str| {
        format!(
            "insert into gnomon.bound_statement (tenant_id, scope, node_id, episode_id,
               contribution_id, side, bound_at, bound_precision, episode_reference_time,
               episode_recorded_at, merge_rule)
             select c.tenant_id, c.scope, c.node_id, c.episode_id, c.id, '{side}', '{bound}',
               'day', c.episode_reference_time, c.episode_recorded_at, 'ranked'
             from gnomon.contribution c where c.node_id = $1"
        )
    };
    let writer = format!(
        "set local role gnomon_writer;
         select set_config('request.jwt.claims', '{claims}', true)"
    );
    let params: &[(
        &(dyn tokio_postgres::types::ToSql + Sync),
        tokio_postgres::types::Type,
    )] = &[(&s.id(), tokio_postgres::types::Type::UUID)];

    let mut one = w.db.admin().await;
    let holder = one.transaction().await.unwrap();
    holder.batch_execute(&writer).await.unwrap();
    holder
        .execute_typed(&insert("from", "2024-05-01"), params)
        .await
        .unwrap();

    let mut two = w.db.admin().await;
    let waiter = two.transaction().await.unwrap();
    waiter.batch_execute(&writer).await.unwrap();
    let admin = w.db.admin().await;
    let second = insert("to", "2024-04-01");
    let commit = async {
        for _ in 0..600 {
            let waiting = admin
                .query_typed(
                    "select from pg_stat_activity
                     where datname = current_database() and wait_event_type = 'Lock'",
                    &[],
                )
                .await
                .unwrap();
            if !waiting.is_empty() {
                holder.commit().await.unwrap();
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("the second statement never waited for the lock");
    };
    let (r, ()) = tokio::join!(waiter.execute_typed(&second, params), commit);
    let err = r.expect_err("a statement that leaves no Valid time was stored");
    assert_eq!(
        err.code().map(tokio_postgres::error::SqlState::code),
        Some("9GW01"),
        "{err:?}"
    );
}

/// A latest-wins group is never held for a lost bound: it takes effect where
/// another of its statements is the one taken (ADR-0055). L moves the boundary
/// of gold and platinum to June under latest-wins. G's later ranked statement
/// is held, and it makes ranked merge order both bounds, so A's end of gold in
/// April comes back. Platinum keeps the start in June that L stated.
#[tokio::test]
async fn a_latest_wins_group_that_loses_one_of_its_bounds_is_not_held() {
    for on in [On::Node, On::Edge] {
        let w = World::meeting().await;
        let first = w.episode(at(2024, 1, 1), Some(0)).await;
        let a = w.episode(at(2024, 2, 1), Some(5)).await;
        let l = w.episode(at(2024, 3, 1), Some(0)).await;
        let platinum = w.episode(at(2024, 4, 1), Some(0)).await;
        let g = w.episode(at(2024, 5, 1), Some(3)).await;
        let s = w
            .subject(
                on,
                first,
                ValidTime::between(at(2024, 1, 1), at(2024, 12, 1)),
                json!({ "plan": "gold" }),
            )
            .await;
        let gold = w.read_at(s, at(2024, 2, 1)).await.unwrap().id;
        w.state_on(s, gold, a, BoundSide::End, at(2024, 4, 1)).await;
        w.write_to(
            s,
            platinum,
            ValidTime::since(at(2024, 4, 1)),
            json!({ "plan": "platinum" }),
        )
        .await;
        w.set_rule(on.kind(), MergeRule::LatestWins).await.unwrap();
        let gold = w.read_at(s, at(2024, 2, 1)).await.unwrap().id;
        w.state_on(s, gold, l, BoundSide::End, at(2024, 6, 1)).await;
        assert_gold_then_platinum_at(&w, on, s, at(2024, 6, 1)).await;
        w.set_rule(on.kind(), MergeRule::Ranked).await.unwrap();
        let gold = w.read_at(s, at(2024, 2, 1)).await.unwrap().id;
        w.state_on(s, gold, g, BoundSide::End, at(2024, 8, 1)).await;

        let gold = w.read_at(s, at(2024, 3, 15)).await.unwrap();
        assert_eq!(gold.valid_time.to, Bound::At(at(2024, 4, 1)), "{on:?}");
        assert!(w.read_at(s, at(2024, 5, 15)).await.is_none(), "{on:?}");
        let platinum = w.read_at(s, at(2024, 7, 1)).await.unwrap();
        assert_eq!(platinum.values["plan"], "platinum", "{on:?}");
        assert_eq!(
            platinum.valid_time.from,
            Bound::At(at(2024, 6, 1)),
            "{on:?}: L's group was held"
        );
    }
}

/// A statement is judged against the bounds the merge uses, which leave out a
/// group held for a lost bound. E3's group is held in the sequence of #576, so
/// platinum still starts in May. E9 (Authority 9) then states the June that E3
/// stated: it names both sides, neither of which has that bound, and both move.
#[tokio::test]
async fn a_higher_statement_can_restate_the_bound_of_a_group_held_for_a_lost_bound() {
    for on in [On::Node, On::Edge] {
        let w = World::meeting().await;
        let (s, _, _, _) = the_sequence_of_576(&w, on, at(2024, 6, 1)).await;
        let e9 = w.episode(at(2024, 5, 1), Some(9)).await;
        let gold = w.read_at(s, at(2024, 2, 1)).await.unwrap().id;
        let before = w.bound_statements(s).await;
        let outcome = w
            .state_on(s, gold, e9, BoundSide::End, at(2024, 6, 1))
            .await;
        assert_eq!(outcome.change, BoundChange::Correction, "{on:?}");
        assert_eq!(
            w.bound_statements(s).await,
            before + on.per_call(2),
            "{on:?}: the end of gold and the start of platinum are both stated"
        );
        assert_gold_then_platinum_at(&w, on, s, at(2024, 6, 1)).await;
    }
}

/// A group held for Authority takes no bound, so it does not hold a group
/// below it. C (Authority 1) moves the end of the seats from April to June,
/// where the plan (Authority 4) ends. B (Authority 3) states August for the end
/// they share. The plan outranks B, so B is held, and C still counts.
#[tokio::test]
async fn a_group_held_for_authority_does_not_hold_the_group_below_it() {
    for on in [On::Node, On::Edge] {
        let w = World::meeting().await;
        let low = w.episode(at(2024, 1, 1), Some(0)).await;
        let high = w.episode(at(2024, 1, 2), Some(4)).await;
        let c = w.episode(at(2024, 2, 1), Some(1)).await;
        let b = w.episode(at(2024, 3, 1), Some(3)).await;
        let s = w
            .subject(
                on,
                low,
                ValidTime::between(at(2024, 1, 1), at(2024, 4, 1)),
                json!({ "seats": 5 }),
            )
            .await;
        w.write_to(
            s,
            high,
            ValidTime::between(at(2024, 1, 1), at(2024, 6, 1)),
            json!({ "plan": "gold" }),
        )
        .await;
        let both = w.read_at(s, at(2024, 2, 1)).await.unwrap().id;
        w.state_on(s, both, c, BoundSide::End, at(2024, 6, 1)).await;
        let both = w.read_at(s, at(2024, 5, 1)).await.unwrap();
        assert_eq!(both.values["seats"], 5, "{on:?}: C counts");
        assert_eq!(both.valid_time.to, Bound::At(at(2024, 6, 1)), "{on:?}");

        let before = w.bound_statements(s).await;
        let outcome = w
            .state_on(s, both.id, b, BoundSide::End, at(2024, 8, 1))
            .await;
        assert_eq!(
            w.bound_statements(s).await,
            before + on.per_call(2),
            "{on:?}: B states the end of the plan and of the seats"
        );
        assert!(outcome.opened.is_empty(), "{on:?}: B is held");
        let may = w.read_at(s, at(2024, 5, 1)).await.unwrap();
        assert_eq!(may.values["seats"], 5, "{on:?}: C still counts");
        assert_eq!(may.valid_time.to, Bound::At(at(2024, 6, 1)), "{on:?}");
    }
}

/// The two reasons to hold a group apply side by side. In the sequence of #576
/// E3's group is held for the bound it loses. A statement about seats years
/// later is then held for Authority, and E3's group stays held.
#[tokio::test]
async fn a_group_held_for_authority_leaves_another_held_for_a_lost_bound() {
    for on in [On::Node, On::Edge] {
        let w = World::meeting().await;
        let (s, _, _, _) = the_sequence_of_576(&w, on, at(2024, 6, 1)).await;
        let high = w.episode(at(2024, 5, 1), Some(9)).await;
        w.write_to(
            s,
            high,
            ValidTime::between(at(2030, 1, 1), at(2030, 6, 1)),
            json!({ "seats": 5 }),
        )
        .await;
        let low = w.episode(at(2024, 5, 2), Some(0)).await;
        let seats = w.read_at(s, at(2030, 2, 1)).await.unwrap().id;
        let outcome = w
            .state_on(s, seats, low, BoundSide::End, at(2030, 4, 1))
            .await;
        assert_eq!(outcome.change, BoundChange::Correction, "{on:?}");
        assert!(outcome.opened.is_empty(), "{on:?}: held for Authority");
        assert_gold_then_platinum_at(&w, on, s, at(2024, 5, 1)).await;
    }
}

/// A group is held only by what was recorded by the instant the merge computes.
/// G (Authority 1) moves the end of gold and the start of platinum to June. A
/// (Authority 5) later moves both to August, so from then on G is held. An
/// Erasure of an Episode that wrote to the subject before G replays G's step,
/// and a read As-of a known-at before A still returns June (ADR-0007).
#[tokio::test]
async fn a_replay_does_not_hold_a_group_for_a_statement_recorded_after_it() {
    for on in [On::Node, On::Edge] {
        let w = World::meeting().await;
        let e1 = w.episode(at(2024, 1, 1), Some(0)).await;
        let unrelated = w.episode(at(2024, 1, 2), Some(0)).await;
        let g = w.episode(at(2024, 2, 1), Some(1)).await;
        let a = w.episode(at(2024, 3, 1), Some(5)).await;
        let s = w
            .subject(
                on,
                e1,
                ValidTime::between(at(2024, 1, 1), at(2024, 5, 1)),
                json!({ "plan": "gold" }),
            )
            .await;
        w.write_to(
            s,
            unrelated,
            ValidTime::between(at(2030, 1, 1), at(2030, 2, 1)),
            json!({ "seats": 1 }),
        )
        .await;
        w.write_to(
            s,
            e1,
            ValidTime::since(at(2024, 5, 1)),
            json!({ "plan": "platinum" }),
        )
        .await;
        let gold = w.read_at(s, at(2024, 2, 1)).await.unwrap().id;
        let moved = w.state_on(s, gold, g, BoundSide::End, at(2024, 6, 1)).await;
        let gold = w.read_at(s, at(2024, 2, 1)).await.unwrap().id;
        w.state_on(s, gold, a, BoundSide::End, at(2024, 8, 1)).await;

        for erased in [false, true] {
            if erased {
                w.caller().erase_episode(w.tenant, unrelated).await.unwrap();
            }
            let mut then = vec![];
            for day in [at(2024, 5, 15), at(2024, 6, 15)] {
                let as_of = AsOf::at(day, moved.recorded_at);
                let values = match s {
                    Subject::Node(n) => w
                        .caller()
                        .read_node(w.tenant, n, as_of)
                        .await
                        .unwrap()
                        .map(|v| (v.values, v.valid_time)),
                    Subject::Edge(e) => w
                        .caller()
                        .read_edge(w.tenant, e, as_of)
                        .await
                        .unwrap()
                        .map(|v| (v.values, v.valid_time)),
                };
                then.push(values.unwrap());
            }
            assert_eq!(then[0].0["plan"], "gold", "{on:?} {erased}");
            assert_eq!(then[0].1.to, Bound::At(at(2024, 6, 1)), "{on:?} {erased}");
            assert_eq!(then[1].0["plan"], "platinum", "{on:?} {erased}");
            assert_eq!(then[1].1.from, Bound::At(at(2024, 6, 1)), "{on:?} {erased}");
            let now = w.read_at(s, at(2024, 7, 1)).await.unwrap();
            assert_eq!(now.values["plan"], "gold", "{on:?} {erased}: A counts now");
            assert_eq!(now.valid_time.to, Bound::At(at(2024, 8, 1)), "{on:?}");
        }
    }
}

// A borrowed bound beside a real group (ADR-0058, #576). A borrowed bound is
// never held and is taken only where no real statement counts, so it takes no
// part in which groups are held.

impl World {
    /// An End of validity of the subject at `end`, citing `episode`. It borrows
    /// the end of the Version it ends.
    async fn end(&self, s: Subject, episode: EpisodeId, end: Timestamp) {
        let end = EndOfValidity {
            episode,
            at: Bound::At(end),
        };
        match s {
            Subject::Node(n) => self
                .caller()
                .end_node_validity(self.tenant, n, &end)
                .await
                .map(drop),
            Subject::Edge(e) => self
                .caller()
                .end_edge_validity(self.tenant, e, &end)
                .await
                .map(drop),
        }
        .unwrap();
    }

    /// A Retraction of `version`, citing `episode`. It borrows both bounds.
    async fn retract(&self, s: Subject, episode: EpisodeId, version: VersionId) {
        let retraction = Retraction { episode, version };
        match s {
            Subject::Node(n) => self
                .caller()
                .retract_node_version(self.tenant, n, &retraction)
                .await
                .map(drop),
            Subject::Edge(e) => self
                .caller()
                .retract_edge_version(self.tenant, e, &retraction)
                .await
                .map(drop),
        }
        .unwrap();
    }

    /// The plan the subject reads as on each of `days`.
    async fn plans(&self, s: Subject, days: &[Timestamp]) -> Vec<Option<String>> {
        let mut plans = vec![];
        for &day in days {
            let read = self.read_at(s, day).await;
            plans.push(read.map(|v| v.values["plan"].as_str().unwrap().to_owned()));
        }
        plans
    }

    /// The Episodes that supply the subject a borrowed bound at `bound`.
    async fn suppliers(&self, s: Subject, bound: Timestamp) -> Vec<EpisodeId> {
        use tokio_postgres::types::Type;
        self.db
            .admin()
            .await
            .query_typed(
                "select distinct episode_id from gnomon.bound_statement
                 where versioned_id = $1 and bound_at = $2::text::timestamptz and borrowed
                 order by episode_id",
                &[(&s.id(), Type::UUID), (&bound.to_string(), Type::TEXT)],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| EpisodeId(r.get(0)))
            .collect()
    }
}

/// The plans as `plans` returns them.
fn plans<const N: usize>(plans: [Option<&str>; N]) -> Vec<Option<String>> {
    plans.map(|p| p.map(str::to_owned)).to_vec()
}

/// A borrowed bound does not hold a real group, even where its supplier ranks
/// above the group. An ending in April borrows July, the end of gold, from the
/// Episode that wrote gold. A statement of the same Authority and an earlier
/// Reference time then moves July, where platinum starts, to August. It counts
/// for all three bounds, the borrowed one among them. Were the borrowed bound
/// ranked with it, platinum would still start in July.
#[tokio::test]
async fn a_borrowed_bound_of_a_later_episode_does_not_hold_a_real_group() {
    for on in [On::Node, On::Edge] {
        let w = World::meeting().await;
        let mover = w.episode(at(2024, 1, 1), Some(0)).await;
        let writer = w.episode(at(2024, 2, 1), Some(0)).await;
        let ender = w.episode(at(2024, 3, 1), Some(0)).await;
        let s = w
            .subject(
                on,
                writer,
                ValidTime::between(at(2024, 1, 1), at(2024, 7, 1)),
                json!({ "plan": "gold" }),
            )
            .await;
        w.end(s, ender, at(2024, 4, 1)).await;
        assert_eq!(w.suppliers(s, at(2024, 7, 1)).await, [writer], "{on:?}");
        w.write_to(
            s,
            writer,
            ValidTime::since(at(2024, 7, 1)),
            json!({ "plan": "platinum" }),
        )
        .await;
        let days = [
            at(2024, 3, 15),
            at(2024, 6, 15),
            at(2024, 7, 15),
            at(2024, 8, 15),
        ];
        assert_eq!(
            w.plans(s, &days).await,
            plans([Some("gold"), None, Some("platinum"), Some("platinum")]),
            "{on:?}"
        );

        let platinum = w.read_at(s, at(2024, 7, 15)).await.unwrap().id;
        w.state_on(s, platinum, mover, BoundSide::Start, at(2024, 8, 1))
            .await;
        assert_eq!(
            w.plans(s, &days).await,
            plans([Some("gold"), None, None, Some("platinum")]),
            "{on:?}: the start of platinum and the end of the ending both move"
        );
    }
}

/// Gold over [Jan, Jul), which `high` (Authority 5) ends in June, an ending in
/// April that borrows June from `high`, and platinum from June on. `middle`
/// (Authority 1) then moves June to August. Its group names the end of gold,
/// which `high` holds, so it is held whole. Returns the subject and `high`.
async fn a_held_group_over_a_borrowed_bound(w: &World, on: On) -> (Subject, EpisodeId) {
    let writer = w.episode(at(2024, 1, 1), Some(0)).await;
    let high = w.episode(at(2024, 2, 1), Some(5)).await;
    let ender = w.episode(at(2024, 3, 1), Some(0)).await;
    let middle = w.episode(at(2024, 4, 1), Some(1)).await;
    let s = w
        .subject(
            on,
            writer,
            ValidTime::between(at(2024, 1, 1), at(2024, 7, 1)),
            json!({ "plan": "gold" }),
        )
        .await;
    let gold = w.read_at(s, at(2024, 2, 1)).await.unwrap().id;
    w.state_on(s, gold, high, BoundSide::End, at(2024, 6, 1))
        .await;
    w.end(s, ender, at(2024, 4, 1)).await;
    assert_eq!(w.suppliers(s, at(2024, 6, 1)).await, [high], "{on:?}");
    w.write_to(
        s,
        writer,
        ValidTime::since(at(2024, 6, 1)),
        json!({ "plan": "platinum" }),
    )
    .await;
    let platinum = w.read_at(s, at(2024, 6, 15)).await.unwrap().id;
    w.state_on(s, platinum, middle, BoundSide::Start, at(2024, 8, 1))
        .await;
    (s, high)
}

/// A held group leaves a borrowed bound in effect, and takes it over once it is
/// released. The ending still ends in June, where platinum starts, until the
/// Episode that both supplied June and held the group is gone. The group then
/// gives the ending its end, and platinum its start, in August.
#[tokio::test]
async fn a_held_group_leaves_a_borrowed_bound_in_effect_until_it_is_released() {
    for on in [On::Node, On::Edge] {
        for retract in [false, true] {
            let w = World::meeting().await;
            let (s, high) = a_held_group_over_a_borrowed_bound(&w, on).await;
            let days = [
                at(2024, 3, 15),
                at(2024, 5, 15),
                at(2024, 6, 15),
                at(2024, 8, 15),
            ];
            assert_eq!(
                w.plans(s, &days).await,
                plans([Some("gold"), None, Some("platinum"), Some("platinum")]),
                "{on:?}: the group is held whole"
            );
            if retract {
                w.caller().retract_episode(w.tenant, high).await.unwrap();
            } else {
                w.caller().erase_episode(w.tenant, high).await.unwrap();
            }
            assert_eq!(
                w.plans(s, &days).await,
                plans([Some("gold"), None, None, Some("platinum")]),
                "{on:?} {retract}: the group counts for each bound it names"
            );
        }
    }
}

/// A statement held for a lost bound supplies no borrowed bound, as one held
/// for Authority does not. A higher Episode moves June to the August that the
/// held group states, so the bounds are in August while that group is still
/// held. A Retraction of platinum borrows its start from the higher Episode
/// alone.
#[tokio::test]
async fn a_group_held_for_a_lost_bound_supplies_no_borrowed_bound() {
    for on in [On::Node, On::Edge] {
        let w = World::meeting().await;
        let (s, _) = a_held_group_over_a_borrowed_bound(&w, on).await;
        let highest = w.episode(at(2024, 5, 1), Some(9)).await;
        let retracting = w.episode(at(2024, 5, 2), Some(0)).await;
        let platinum = w.read_at(s, at(2024, 6, 15)).await.unwrap().id;
        w.state_on(s, platinum, highest, BoundSide::Start, at(2024, 8, 1))
            .await;
        let platinum = w.read_at(s, at(2024, 8, 15)).await.unwrap().id;
        w.retract(s, retracting, platinum).await;
        assert_eq!(w.suppliers(s, at(2024, 8, 1)).await, [highest], "{on:?}");
    }
}

/// A Contribution of a Retraction with nothing left to retract holds no group
/// for a lost bound (ADR-0058). `high` (Authority 5) moves the end of gold, of
/// its Retraction and the start of platinum to June. `middle` (Authority 1)
/// moves June to August, which silver starts at too, and is held. Once the
/// Episode of gold and platinum is retracted the Retraction is idle. Only
/// silver's start is left of the group's bounds, and it moves.
#[tokio::test]
async fn an_idle_retraction_does_not_hold_a_real_group() {
    for on in [On::Node, On::Edge] {
        let w = World::meeting().await;
        // The Edge outlasts the Episode of gold.
        let first = w.episode(at(2023, 1, 1), Some(0)).await;
        let writer = w.episode(at(2024, 1, 1), Some(0)).await;
        let retracting = w.episode(at(2024, 2, 1), Some(0)).await;
        let high = w.episode(at(2024, 3, 1), Some(5)).await;
        let other = w.episode(at(2024, 4, 1), Some(0)).await;
        let middle = w.episode(at(2024, 5, 1), Some(1)).await;
        let s = w
            .subject(
                on,
                first,
                ValidTime::between(at(2020, 1, 1), at(2021, 1, 1)),
                json!({ "plan": "basic" }),
            )
            .await;
        w.write_to(
            s,
            writer,
            ValidTime::between(at(2024, 1, 1), at(2024, 7, 1)),
            json!({ "plan": "gold" }),
        )
        .await;
        w.write_to(
            s,
            writer,
            ValidTime::since(at(2024, 7, 1)),
            json!({ "plan": "platinum" }),
        )
        .await;
        let gold = w.read_at(s, at(2024, 2, 1)).await.unwrap().id;
        w.retract(s, retracting, gold).await;
        let platinum = w.read_at(s, at(2024, 7, 15)).await.unwrap().id;
        w.state_on(s, platinum, high, BoundSide::Start, at(2024, 6, 1))
            .await;
        w.write_to(
            s,
            other,
            ValidTime::since(at(2024, 6, 1)),
            json!({ "plan": "silver" }),
        )
        .await;
        let silver = w.read_at(s, at(2024, 7, 15)).await.unwrap().id;
        w.state_on(s, silver, middle, BoundSide::Start, at(2024, 8, 1))
            .await;
        let days = [at(2024, 3, 15), at(2024, 7, 15), at(2024, 8, 15)];
        assert_eq!(
            w.plans(s, &days).await,
            plans([None, Some("silver"), Some("silver")]),
            "{on:?}: the group is held"
        );
        w.caller().retract_episode(w.tenant, writer).await.unwrap();
        assert_eq!(
            w.plans(s, &days).await,
            plans([None, None, Some("silver")]),
            "{on:?}: the group is released"
        );
    }
}

/// Of two statements of one bound recorded under latest-wins, the later one
/// gives the bound, whatever the Authority of the earlier one, for a start and
/// for an end. No group is held, so only the order of the statements decides.
#[tokio::test]
async fn the_later_of_two_latest_wins_statements_gives_a_start_and_an_end() {
    for on in [On::Node, On::Edge] {
        for (side, first, second) in [
            (BoundSide::Start, at(2024, 1, 1), at(2024, 2, 1)),
            (BoundSide::End, at(2024, 9, 1), at(2024, 8, 1)),
        ] {
            let w = World::meeting().await;
            w.set_rule(on.kind(), MergeRule::LatestWins).await.unwrap();
            let writer = w.episode(at(2024, 1, 1), Some(0)).await;
            let high = w.episode(at(2024, 1, 2), Some(5)).await;
            let low = w.episode(at(2024, 1, 3), Some(1)).await;
            let s = w
                .subject(
                    on,
                    writer,
                    ValidTime::between(at(2024, 3, 1), at(2024, 7, 1)),
                    json!({ "plan": "gold" }),
                )
                .await;
            for (episode, bound) in [(high, first), (low, second)] {
                let gold = w.read_at(s, at(2024, 5, 1)).await.unwrap().id;
                w.state_on(s, gold, episode, side, bound).await;
            }
            let gold = w.read_at(s, at(2024, 5, 1)).await.unwrap().valid_time;
            let stated = if side == BoundSide::Start {
                gold.from
            } else {
                gold.to
            };
            assert_eq!(stated, Bound::At(second), "{on:?} {side:?}");
        }
    }
}

// A statement that would leave a Contribution with no Valid time, given the
// statements taken above it, is skipped and its group is held whole
// (ADR-0008, #577).

/// Asserts that the subject holds gold over [`from`, `to`), read just inside
/// each bound.
async fn assert_gold_from_to(w: &World, on: On, s: Subject, from: Timestamp, to: Timestamp) {
    let last = to.checked_sub(jiff::SignedDuration::from_secs(1)).unwrap();
    for day in [from, last] {
        let gold = w.read_at(s, day).await;
        let gold = gold.unwrap_or_else(|| panic!("{on:?}: no Version on {day}"));
        assert_eq!(gold.values["plan"], "gold", "{on:?}");
        assert_eq!(gold.valid_time.from, Bound::At(from), "{on:?}");
        assert_eq!(gold.valid_time.to, Bound::At(to), "{on:?}");
    }
}

/// The first sequence of #577. L states gold over [Jan, Jul) and H (Authority
/// 3) five seats over the same days. M (Authority 2) states an end of March,
/// held while H's seats outrank it. N (Authority 3) states a start of April,
/// judged against the end of July. Retracting or erasing H releases M's
/// statement, which would end gold before it starts: N outranks M, so M's
/// group stays held and gold runs from April to July.
#[tokio::test]
async fn a_released_statement_that_would_leave_no_valid_time_stays_held() {
    for on in [On::Node, On::Edge] {
        for retract in [true, false] {
            let w = World::meeting().await;
            let l = w.episode(at(2024, 1, 1), Some(0)).await;
            let h = w.episode(at(2024, 2, 1), Some(3)).await;
            let m = w.episode(at(2024, 3, 1), Some(2)).await;
            let n = w.episode(at(2024, 4, 1), Some(3)).await;
            let first_half = ValidTime::between(at(2024, 1, 1), at(2024, 7, 1));
            let s = w
                .subject(on, l, first_half, json!({ "plan": "gold" }))
                .await;
            w.write_to(s, h, first_half, json!({ "seats": 5 })).await;
            let version = w.read_at(s, at(2024, 2, 1)).await.unwrap().id;
            let held = w
                .state_on(s, version, m, BoundSide::End, at(2024, 3, 1))
                .await;
            assert!(held.opened.is_empty(), "{on:?}: M is held for Authority");
            w.state_on(s, version, n, BoundSide::Start, at(2024, 4, 1))
                .await;
            let both = w.read_at(s, at(2024, 5, 1)).await.unwrap();
            assert_eq!(both.values["seats"], 5, "{on:?}");

            if retract {
                w.caller().retract_episode(w.tenant, h).await.unwrap();
            } else {
                w.caller().erase_episode(w.tenant, h).await.unwrap();
            }
            assert_gold_from_to(&w, on, s, at(2024, 4, 1), at(2024, 7, 1)).await;
            let gold = w.read_at(s, at(2024, 5, 1)).await.unwrap();
            assert!(!gold.values.contains_key("seats"), "{on:?} {retract}");
            assert!(w.read_at(s, at(2024, 3, 15)).await.is_none(), "{on:?}");
        }
    }
}

/// Steps 1 to 4 of the second sequence of #577, of bound statements alone,
/// with the Kind latest-wins at the end. L states gold over [Jan, Jul) under
/// latest-wins. H (Authority 5) ends it in March under ranked merge, unless
/// `end_of_h` says otherwise. Under latest-wins again, X moves the end to July
/// and Y states a start of May. Returns the subject, then holding [May, Jul).
async fn gold_from_may_to_july(
    w: &World,
    on: On,
    (of_h, of_y): (i32, i32),
    end_of_h: Timestamp,
) -> Subject {
    let l = w.episode(at(2024, 1, 1), Some(0)).await;
    let h = w.episode(at(2024, 2, 1), Some(of_h)).await;
    let x = w.episode(at(2024, 3, 1), Some(0)).await;
    let y = w.episode(at(2024, 4, 1), Some(of_y)).await;
    w.set_rule(on.kind(), MergeRule::LatestWins).await.unwrap();
    let s = w
        .subject(
            on,
            l,
            ValidTime::between(at(2024, 1, 1), at(2024, 7, 1)),
            json!({ "plan": "gold" }),
        )
        .await;
    for (rule, episode, side, bound) in [
        (MergeRule::Ranked, h, BoundSide::End, end_of_h),
        (MergeRule::LatestWins, x, BoundSide::End, at(2024, 7, 1)),
        (MergeRule::LatestWins, y, BoundSide::Start, at(2024, 5, 1)),
    ] {
        w.set_rule(on.kind(), rule).await.unwrap();
        let gold = w.read_at(s, at(2024, 2, 15)).await.unwrap();
        w.state_on(s, gold.id, episode, side, bound).await;
    }
    assert_gold_from_to(w, on, s, at(2024, 5, 1), at(2024, 7, 1)).await;
    s
}

/// The second sequence of #577. Z's ranked statement of the end orders the end
/// by Authority, so H's March comes back, before the May that Y stated. Ranked
/// merge orders H's group and not Y's, which recorded latest-wins, so Y's group
/// is skipped, whether Y has less Authority than H or more, and gold runs from
/// January to March. A later write under either rule leaves it so. An end of H
/// in May, the day of Y's start, leaves no Valid time either.
#[tokio::test]
async fn a_statement_that_brings_back_an_end_before_a_later_start_skips_that_start() {
    let (march, may) = (at(2024, 3, 1), at(2024, 5, 1));
    for (on, of, end_of_h) in [On::Node, On::Edge]
        .into_iter()
        .flat_map(|on| [(on, (5, 0), march), (on, (1, 5), march), (on, (5, 0), may)])
    {
        let w = World::meeting().await;
        let s = gold_from_may_to_july(&w, on, of, end_of_h).await;
        let z = w.episode(at(2024, 5, 1), Some(0)).await;
        w.set_rule(on.kind(), MergeRule::Ranked).await.unwrap();
        let gold = w.read_at(s, at(2024, 5, 15)).await.unwrap().id;
        let outcome = w
            .state_on(s, gold, z, BoundSide::End, at(2024, 6, 15))
            .await;
        assert_eq!(outcome.change, BoundChange::Correction, "{on:?}");

        for rule in [MergeRule::Ranked, MergeRule::LatestWins] {
            w.set_rule(on.kind(), rule).await.unwrap();
            let later = w.episode(at(2024, 6, 1), Some(0)).await;
            w.write_to(
                s,
                later,
                ValidTime::between(at(2030, 1, 1), at(2030, 2, 1)),
                json!({ "seats": 1 }),
            )
            .await;
            assert_gold_from_to(&w, on, s, at(2024, 1, 1), end_of_h).await;
            assert!(w.read_at(s, at(2024, 5, 15)).await.is_none(), "{on:?}");
        }
    }
}

/// A change of the Kind's rule and then a write leave no empty Valid time
/// (ADR-0055): each statement keeps the rule it recorded, so H's March does not
/// come back, and gold still runs from May to July.
#[tokio::test]
async fn a_rule_change_and_a_write_leave_gold_where_the_statements_put_it() {
    for on in [On::Node, On::Edge] {
        let w = World::meeting().await;
        let s = gold_from_may_to_july(&w, on, (5, 0), at(2024, 3, 1)).await;
        w.set_rule(on.kind(), MergeRule::Ranked).await.unwrap();
        let z = w.episode(at(2024, 5, 1), Some(0)).await;
        w.write_to(
            s,
            z,
            ValidTime::between(at(2024, 1, 1), at(2024, 7, 1)),
            json!({ "seats": 1 }),
        )
        .await;
        let gold = w.read_at(s, at(2024, 5, 15)).await.unwrap();
        assert_eq!(gold.values["plan"], "gold", "{on:?}");
        assert_eq!(gold.valid_time.from, Bound::At(at(2024, 5, 1)), "{on:?}");
        assert_eq!(gold.valid_time.to, Bound::At(at(2024, 7, 1)), "{on:?}");
    }
}

/// The skipped group is held whole. M (Authority 1) moves the boundary of gold
/// and platinum to March, and A (Authority 2) to September. N (Authority 3)
/// starts gold in April. Erasing A leaves M's March before that start, so M's
/// group is skipped: gold ends in July, and platinum starts there too, not in
/// March. Erasing N then releases M's group, and both sides move.
#[tokio::test]
async fn a_group_skipped_for_one_bound_moves_neither_side() {
    for on in [On::Node, On::Edge] {
        let w = World::meeting().await;
        let l = w.episode(at(2024, 1, 1), Some(0)).await;
        let m = w.episode(at(2024, 2, 1), Some(1)).await;
        let a = w.episode(at(2024, 3, 1), Some(2)).await;
        let n = w.episode(at(2024, 4, 1), Some(3)).await;
        let s = w
            .subject(
                on,
                l,
                ValidTime::between(at(2024, 1, 1), at(2024, 7, 1)),
                json!({ "plan": "gold" }),
            )
            .await;
        w.write_to(
            s,
            l,
            ValidTime::since(at(2024, 7, 1)),
            json!({ "plan": "platinum" }),
        )
        .await;
        for (episode, side, bound) in [
            (m, BoundSide::End, at(2024, 3, 1)),
            (a, BoundSide::End, at(2024, 9, 1)),
            (n, BoundSide::Start, at(2024, 4, 1)),
        ] {
            let gold = w.read_at(s, at(2024, 2, 1)).await.unwrap().id;
            w.state_on(s, gold, episode, side, bound).await;
        }
        assert_gold_from_to(&w, on, s, at(2024, 4, 1), at(2024, 9, 1)).await;

        w.caller().erase_episode(w.tenant, a).await.unwrap();
        assert_gold_from_to(&w, on, s, at(2024, 4, 1), at(2024, 7, 1)).await;
        let platinum = w.read_at(s, at(2024, 7, 1)).await.unwrap();
        assert_eq!(platinum.values["plan"], "platinum", "{on:?}");
        assert_eq!(
            platinum.valid_time.from,
            Bound::At(at(2024, 7, 1)),
            "{on:?}: M's start for platinum is held with its end of gold"
        );
        assert!(w.read_at(s, at(2024, 3, 15)).await.is_none(), "{on:?}");

        w.caller().erase_episode(w.tenant, n).await.unwrap();
        assert_gold_from_to(&w, on, s, at(2024, 1, 1), at(2024, 3, 1)).await;
        let platinum = w.read_at(s, at(2024, 3, 1)).await.unwrap();
        assert_eq!(platinum.values["plan"], "platinum", "{on:?}");
        assert_eq!(
            platinum.valid_time.from,
            Bound::At(at(2024, 3, 1)),
            "{on:?}"
        );
    }
}

/// A statement that no other can save is the one skipped, and what it outranked
/// is taken. T (Authority 1) ends gold in March, A (Authority 2) in October and
/// S (Authority 3) starts it in August. Retracting A leaves T's March before
/// S's start, and gold's own end of June is too: S is skipped, and gold runs
/// from January to March.
#[tokio::test]
async fn a_statement_no_other_can_save_is_the_one_skipped() {
    for on in [On::Node, On::Edge] {
        let w = World::meeting().await;
        let l = w.episode(at(2024, 1, 1), Some(0)).await;
        let t = w.episode(at(2024, 2, 1), Some(1)).await;
        let a = w.episode(at(2024, 3, 1), Some(2)).await;
        let late = w.episode(at(2024, 4, 1), Some(3)).await;
        let s = w
            .subject(
                on,
                l,
                ValidTime::between(at(2024, 1, 1), at(2024, 6, 1)),
                json!({ "plan": "gold" }),
            )
            .await;
        for (episode, side, bound) in [
            (t, BoundSide::End, at(2024, 3, 1)),
            (a, BoundSide::End, at(2024, 10, 1)),
            (late, BoundSide::Start, at(2024, 8, 1)),
        ] {
            let gold = w.read_at(s, at(2024, 2, 1)).await.unwrap().id;
            w.state_on(s, gold, episode, side, bound).await;
        }
        assert_gold_from_to(&w, on, s, at(2024, 8, 1), at(2024, 10, 1)).await;

        w.caller().retract_episode(w.tenant, a).await.unwrap();
        assert_gold_from_to(&w, on, s, at(2024, 1, 1), at(2024, 3, 1)).await;
    }
}

/// Of two statements that each stand alone, the one no statement could save is
/// skipped first. A moves the boundary of gold and platinum to April, and B to
/// October. C starts gold in September. Retracting B leaves C past every end
/// gold has, so C is skipped and A's April stands on both sides. D then ends
/// platinum in May. While A is skipped below C, D's May lies before platinum's
/// own start of August too, but A's April would save D, and nothing would save
/// C. So C is skipped, A comes back and D is taken.
#[tokio::test]
async fn a_statement_another_could_save_is_not_skipped_before_one_none_could() {
    for (on, rule) in [On::Node, On::Edge]
        .into_iter()
        .flat_map(|on| [(on, MergeRule::LatestWins), (on, MergeRule::Ranked)])
    {
        let w = World::meeting().await;
        w.set_rule(on.kind(), rule).await.unwrap();
        let l = w.episode(at(2024, 1, 1), Some(0)).await;
        let a = w.episode(at(2024, 2, 1), Some(0)).await;
        let b = w.episode(at(2024, 3, 1), Some(0)).await;
        let c = w.episode(at(2024, 4, 1), Some(0)).await;
        let d = w.episode(at(2024, 5, 1), Some(0)).await;
        let s = w
            .subject(
                on,
                l,
                ValidTime::between(at(2024, 1, 1), at(2024, 8, 1)),
                json!({ "plan": "gold" }),
            )
            .await;
        w.write_to(
            s,
            l,
            ValidTime::between(at(2024, 8, 1), at(2024, 12, 1)),
            json!({ "plan": "platinum" }),
        )
        .await;
        for (episode, side, bound) in [
            (a, BoundSide::End, at(2024, 4, 1)),
            (b, BoundSide::End, at(2024, 10, 1)),
            (c, BoundSide::Start, at(2024, 9, 1)),
        ] {
            let gold = w.read_at(s, at(2024, 2, 1)).await.unwrap().id;
            w.state_on(s, gold, episode, side, bound).await;
        }
        w.caller().retract_episode(w.tenant, b).await.unwrap();
        assert_gold_from_to(&w, on, s, at(2024, 1, 1), at(2024, 4, 1)).await;

        let platinum = w.read_at(s, at(2024, 4, 15)).await.unwrap().id;
        let outcome = w
            .state_on(s, platinum, d, BoundSide::End, at(2024, 5, 1))
            .await;
        assert_eq!(outcome.change, BoundChange::Correction, "{on:?} {rule:?}");
        assert_eq!(outcome.opened.len(), 1, "{on:?} {rule:?}: D is taken");
        assert_gold_from_to(&w, on, s, at(2024, 1, 1), at(2024, 4, 1)).await;
        let platinum = w.read_at(s, at(2024, 4, 15)).await.unwrap();
        assert_eq!(platinum.values["plan"], "platinum", "{on:?} {rule:?}");
        assert_eq!(
            platinum.valid_time,
            ValidTime::between(at(2024, 4, 1), at(2024, 5, 1)),
            "{on:?} {rule:?}"
        );
        assert!(
            w.read_at(s, at(2024, 5, 15)).await.is_none(),
            "{on:?} {rule:?}"
        );
    }
}

/// What counts as a statement that could save another, and which group goes
/// first. Days are of January 2024. In each case gold and platinum meet, a
/// Retraction leaves C past every bound gold has, and D holds only if C is held
/// first, which brings back the boundary that saves D.
///
/// 1. None of the statements about C saves it: an end on C's own day (Z), a
///    start (G), platinum's end (E) and an end before C (A).
/// 2. The same with the two sides exchanged.
/// 3. The one end past C is of K, held already for standing alone.
/// 4. Two groups could each be saved, and the lower goes first.
#[tokio::test]
async fn what_could_save_a_statement_that_stands_alone() {
    use BoundSide::{End, Start};
    let january = |day: i8| at(2024, 1, day);
    let cases = [
        SavingCase {
            name: "what does not save a start",
            rule: MergeRule::Ranked,
            values: [(2, 16), (16, 24)],
            steps: &[
                Step::State(0, 4, End, 18),    // Z
                Step::State(0, 4, End, 8),     // A
                Step::State(0, 4, End, 22),    // B
                Step::State(1, 4, Start, 18),  // C
                Step::State(0, 20, Start, 20), // G
                Step::Retract(2),
                Step::State(0, 15, End, 22), // E
                Step::State(0, 9, End, 10),  // D
            ],
            expected: [(2, 8), (8, 10)],
        },
        SavingCase {
            name: "what does not save an end",
            rule: MergeRule::Ranked,
            values: [(16, 30), (8, 16)],
            steps: &[
                Step::State(0, 27, Start, 14), // Z
                Step::State(0, 27, Start, 24), // A
                Step::State(0, 27, Start, 10), // B
                Step::State(1, 27, End, 14),   // C
                Step::State(0, 11, End, 12),   // G
                Step::Retract(2),
                Step::State(0, 16, Start, 10), // E
                Step::State(0, 22, Start, 22), // D
            ],
            expected: [(24, 30), (22, 24)],
        },
        SavingCase {
            name: "a group held for standing alone saves none",
            rule: MergeRule::Ranked,
            values: [(2, 16), (16, 21)],
            steps: &[
                Step::State(0, 3, End, 8),    // A
                Step::State(1, 17, End, 28),  // M
                Step::State(0, 27, End, 10),  // D
                Step::State(0, 3, End, 22),   // K
                Step::State(0, 3, Start, 18), // C
                Step::Retract(1),
            ],
            expected: [(2, 8), (8, 10)],
        },
        SavingCase {
            name: "the lower of two that could be saved",
            rule: MergeRule::LatestWins,
            values: [(2, 16), (16, 24)],
            steps: &[
                Step::State(0, 5, End, 6),    // A
                Step::State(0, 4, End, 22),   // K
                Step::State(0, 4, End, 18),   // B
                Step::State(0, 4, Start, 16), // C
                Step::State(0, 20, End, 22),  // E
                Step::Retract(2),
                Step::State(0, 8, End, 9), // D
            ],
            expected: [(2, 6), (6, 9)],
        },
    ];
    for on in [On::Node, On::Edge] {
        for case in &cases {
            let [gold, platinum] = case.values;
            let w = World::meeting().await;
            w.set_rule(on.kind(), case.rule).await.unwrap();
            let l = w.episode(january(1), Some(0)).await;
            let over = |(from, to)| ValidTime::between(january(from), january(to));
            let s = w
                .subject(on, l, over(gold), json!({ "plan": "gold" }))
                .await;
            w.write_to(s, l, over(platinum), json!({ "plan": "platinum" }))
                .await;
            let mut episodes = vec![];
            for step in case.steps {
                match *step {
                    Step::State(authority, day, side, bound) => {
                        let episode = w.episode(january(1), Some(authority)).await;
                        episodes.push(episode);
                        let version = w.read_at(s, january(day)).await.unwrap().id;
                        w.state_on(s, version, episode, side, january(bound)).await;
                    }
                    Step::Retract(i) => {
                        w.caller()
                            .retract_episode(w.tenant, episodes[i])
                            .await
                            .unwrap();
                    }
                }
            }
            for (plan, (from, to)) in ["gold", "platinum"].into_iter().zip(case.expected) {
                let version = w.read_at(s, january(from)).await.unwrap();
                assert_eq!(version.values["plan"], plan, "{on:?}: {}", case.name);
                assert_eq!(
                    version.valid_time,
                    over((from, to)),
                    "{on:?}: {}",
                    case.name
                );
            }
        }
    }
}

/// A case of [`what_could_save_a_statement_that_stands_alone`]: the days gold
/// and platinum are written over, and those they hold after the steps.
struct SavingCase {
    name: &'static str,
    rule: MergeRule,
    values: [(i8, i8); 2],
    steps: &'static [Step],
    expected: [(i8, i8); 2],
}

/// A statement's Authority, a day of the Version it names, its side and its
/// instant, or the statement whose Episode is retracted, by its place.
enum Step {
    State(i32, i8, BoundSide, i8),
    Retract(usize),
}

/// Between two latest-wins statements the later one is kept, whatever the
/// Authority. A1 and A2 (Authority 9) end gold in March and April. B moves the
/// end to September and C starts gold in June. Retracting B leaves A2's April,
/// and then A1's March, before that start: both are skipped, and gold runs from
/// June to its own end.
#[tokio::test]
async fn latest_wins_keeps_the_later_statement_whatever_the_authority() {
    for on in [On::Node, On::Edge] {
        let w = World::meeting().await;
        w.set_rule(on.kind(), MergeRule::LatestWins).await.unwrap();
        let l = w.episode(at(2024, 1, 1), Some(0)).await;
        let a1 = w.episode(at(2024, 2, 1), Some(9)).await;
        let a2 = w.episode(at(2024, 3, 1), Some(9)).await;
        let b = w.episode(at(2024, 4, 1), Some(0)).await;
        let c = w.episode(at(2024, 5, 1), Some(0)).await;
        let s = w
            .subject(
                on,
                l,
                ValidTime::between(at(2024, 1, 1), at(2024, 12, 1)),
                json!({ "plan": "gold" }),
            )
            .await;
        for (episode, side, bound, day) in [
            (a1, BoundSide::End, at(2024, 3, 1), at(2024, 2, 1)),
            (a2, BoundSide::End, at(2024, 4, 1), at(2024, 2, 1)),
            (b, BoundSide::End, at(2024, 9, 1), at(2024, 2, 1)),
            (c, BoundSide::Start, at(2024, 6, 1), at(2024, 8, 1)),
        ] {
            let gold = w.read_at(s, day).await.unwrap().id;
            w.state_on(s, gold, episode, side, bound).await;
        }
        assert_gold_from_to(&w, on, s, at(2024, 6, 1), at(2024, 9, 1)).await;

        w.caller().retract_episode(w.tenant, b).await.unwrap();
        assert_gold_from_to(&w, on, s, at(2024, 6, 1), at(2024, 12, 1)).await;
    }
}

/// A held group takes no bound when the merge looks for a Contribution with no
/// Valid time. H (Authority 5) ends gold in May, and platinum starts there. G
/// (Authority 3) moves their boundary to July, below H on gold, so it is held,
/// though no other statement names platinum's start. F then ends platinum in
/// June, before G's July, and is taken.
#[tokio::test]
async fn a_held_group_has_no_statement_skipped_for_it() {
    for on in [On::Node, On::Edge] {
        let w = World::meeting().await;
        let l = w.episode(at(2024, 1, 1), Some(0)).await;
        let h = w.episode(at(2024, 2, 1), Some(5)).await;
        let g = w.episode(at(2024, 3, 1), Some(3)).await;
        let f = w.episode(at(2024, 4, 1), Some(0)).await;
        let s = w
            .subject(
                on,
                l,
                ValidTime::between(at(2024, 1, 1), at(2024, 6, 1)),
                json!({ "plan": "gold" }),
            )
            .await;
        let gold = w.read_at(s, at(2024, 2, 1)).await.unwrap().id;
        w.state_on(s, gold, h, BoundSide::End, at(2024, 5, 1)).await;
        w.write_to(
            s,
            l,
            ValidTime::between(at(2024, 5, 1), at(2024, 12, 1)),
            json!({ "plan": "platinum" }),
        )
        .await;
        let gold = w.read_at(s, at(2024, 2, 1)).await.unwrap().id;
        let held = w.state_on(s, gold, g, BoundSide::End, at(2024, 7, 1)).await;
        assert!(held.opened.is_empty(), "{on:?}: G is held");

        let platinum = w.read_at(s, at(2024, 5, 15)).await.unwrap().id;
        w.state_on(s, platinum, f, BoundSide::End, at(2024, 6, 1))
            .await;
        assert_gold_from_to(&w, on, s, at(2024, 1, 1), at(2024, 5, 1)).await;
        let platinum = w.read_at(s, at(2024, 5, 15)).await.unwrap();
        assert_eq!(platinum.values["plan"], "platinum", "{on:?}");
        assert_eq!(
            platinum.valid_time.from,
            Bound::At(at(2024, 5, 1)),
            "{on:?}"
        );
        assert_eq!(platinum.valid_time.to, Bound::At(at(2024, 6, 1)), "{on:?}");
        assert!(w.read_at(s, at(2024, 6, 15)).await.is_none(), "{on:?}");
    }
}

/// A statement is held where the bound it would cross is a borrowed one
/// (ADR-0008, ADR-0058, #577). An ending in April borrows July, where platinum
/// starts, as its end. A later statement moves July to September, and another
/// moves April to August. Retracting the Episode of the first brings the
/// borrowed July back, so the second stays held. Retracting the one supplier of
/// July leaves the ending with no end, and the second takes effect.
#[tokio::test]
async fn a_released_statement_that_would_cross_a_borrowed_bound_stays_held() {
    for on in [On::Node, On::Edge] {
        let w = World::meeting().await;
        let writer = w.episode(at(2024, 1, 1), Some(0)).await;
        let supplier = w.episode(at(2024, 2, 1), Some(0)).await;
        let ender = w.episode(at(2024, 3, 1), Some(0)).await;
        let later = w.episode(at(2024, 4, 1), Some(0)).await;
        let mover = w.episode(at(2024, 5, 1), Some(0)).await;
        let s = w
            .subject(
                on,
                writer,
                ValidTime::since(at(2024, 1, 1)),
                json!({ "plan": "gold" }),
            )
            .await;
        w.write_to(
            s,
            supplier,
            ValidTime::since(at(2024, 7, 1)),
            json!({ "plan": "platinum" }),
        )
        .await;
        w.end(s, ender, at(2024, 4, 1)).await;
        assert_eq!(w.suppliers(s, at(2024, 7, 1)).await, [supplier], "{on:?}");
        let platinum = w.read_at(s, at(2024, 7, 15)).await.unwrap().id;
        w.state_on(s, platinum, later, BoundSide::Start, at(2024, 9, 1))
            .await;
        let gold = w.read_at(s, at(2024, 2, 1)).await.unwrap().id;
        w.state_on(s, gold, mover, BoundSide::End, at(2024, 8, 1))
            .await;
        let days = [
            at(2024, 3, 15),
            at(2024, 5, 15),
            at(2024, 7, 15),
            at(2024, 8, 15),
        ];
        assert_eq!(
            w.plans(s, &days).await,
            plans([Some("gold"), Some("gold"), Some("gold"), None]),
            "{on:?}: the start is moved"
        );
        w.caller().retract_episode(w.tenant, later).await.unwrap();
        assert_eq!(
            w.plans(s, &days).await,
            plans([Some("gold"), None, Some("platinum"), Some("platinum")]),
            "{on:?}: the start is held"
        );
        w.caller()
            .retract_episode(w.tenant, supplier)
            .await
            .unwrap();
        assert_eq!(
            w.plans(s, &days).await,
            plans([Some("gold"), Some("gold"), Some("gold"), None]),
            "{on:?}: no end is left to cross"
        );
    }
}

/// A borrowed bound holds a statement only from the instant it was recorded.
/// The statement of the April start is held against the July an ending
/// borrowed. A second Episode then states July too, and the first one is
/// erased. The replay of the earlier step finds no borrowed July yet, so a read
/// As-of then has the statement in effect.
#[tokio::test]
async fn a_replay_does_not_hold_a_statement_for_a_bound_borrowed_after_it() {
    for on in [On::Node, On::Edge] {
        let w = World::meeting().await;
        let writer = w.episode(at(2024, 1, 1), Some(0)).await;
        let supplier = w.episode(at(2024, 2, 1), Some(0)).await;
        let ender = w.episode(at(2024, 3, 1), Some(0)).await;
        let later = w.episode(at(2024, 4, 1), Some(0)).await;
        let mover = w.episode(at(2024, 5, 1), Some(0)).await;
        let second = w.episode(at(2024, 6, 1), Some(0)).await;
        let s = w
            .subject(
                on,
                writer,
                ValidTime::since(at(2024, 1, 1)),
                json!({ "plan": "gold" }),
            )
            .await;
        let platinum = ValidTime::since(at(2024, 7, 1));
        w.write_to(s, supplier, platinum, json!({ "plan": "platinum" }))
            .await;
        w.end(s, ender, at(2024, 4, 1)).await;
        let version = w.read_at(s, at(2024, 7, 15)).await.unwrap().id;
        w.state_on(s, version, later, BoundSide::Start, at(2024, 9, 1))
            .await;
        let gold = w.read_at(s, at(2024, 2, 1)).await.unwrap().id;
        w.state_on(s, gold, mover, BoundSide::End, at(2024, 8, 1))
            .await;
        let released = w.caller().retract_episode(w.tenant, later).await.unwrap();
        let patch = Patch::new(second, platinum, values(json!({ "plan": "platinum" })));
        let repeated = match s {
            Subject::Node(n) => w.caller().write_node(w.tenant, n, &patch).await,
            Subject::Edge(e) => w.caller().write_edge(w.tenant, e, &patch).await,
        }
        .unwrap();
        w.caller().erase_episode(w.tenant, supplier).await.unwrap();

        for (known_at, plan) in [
            (released.recorded_at, Some("gold")),
            (repeated.recorded_at, None),
        ] {
            let as_of = AsOf::at(at(2024, 5, 15), known_at);
            let read = match s {
                Subject::Node(n) => w
                    .caller()
                    .read_node(w.tenant, n, as_of)
                    .await
                    .unwrap()
                    .map(|v| v.values),
                Subject::Edge(e) => w
                    .caller()
                    .read_edge(w.tenant, e, as_of)
                    .await
                    .unwrap()
                    .map(|v| v.values),
            };
            assert_eq!(
                read.map(|v| v["plan"].as_str().unwrap().to_owned()),
                plan.map(str::to_owned),
                "{on:?} {known_at}"
            );
        }
        assert_eq!(
            w.plans(s, &[at(2024, 5, 15)]).await,
            plans([None]),
            "{on:?}"
        );
    }
}
