use gnomon_model::statement::{Call, Refusal};

use super::call::{ask, new, then};
use super::*;

/// The Aliases of the Node now, in order.
fn aliases(said: impl IntoIterator<Item = Said>) -> Vec<String> {
    known_by(&history(said), None)
}

/// Its Aliases now or at a known-at.
fn known_by(history: &History, known_at: Option<&str>) -> Vec<String> {
    let belief = belief(history, NODE, known_at.map(instant));
    belief.aliases.into_iter().collect()
}

#[test]
fn a_node_has_every_name_it_was_given() {
    assert_eq!(
        aliases([named("Ada"), named("Countess"), named("Ada")]),
        ["Ada", "Countess"]
    );
}

#[test]
fn names_that_differ_in_case_or_outer_spaces_are_one_alias() {
    assert_eq!(aliases([named(" ADA\t"), named("Ada")]), ["Ada"]);
    assert_eq!(aliases([named("ÉMILE"), named("émile")]), ["émile"]);
    // A space inside a name counts.
    assert_eq!(
        aliases([named("Ada Byron"), named("AdaByron")]),
        ["Ada Byron", "AdaByron"]
    );
}

#[test]
fn the_highest_ranked_statement_of_a_name_spells_it_without_outer_spaces() {
    assert_eq!(
        aliases([named("  Ada "), named("ada").authority(-1)]),
        ["Ada"]
    );
    assert_eq!(
        aliases([named("ADA").authority(1), named("Ada"), named("ada")]),
        ["ADA"]
    );
}

#[test]
fn a_retraction_removes_the_alias_statements_it_names() {
    assert_eq!(
        aliases([named("Ada"), named("Countess"), retracts([1])]),
        ["Countess"]
    );
    // What is left of a name spells it.
    assert_eq!(
        aliases([named("ada"), named("ADA"), retracts([2])]),
        ["ada"]
    );
}

#[test]
fn a_retraction_removes_no_alias_statement_that_ranks_above_it() {
    assert_eq!(
        aliases([named("Ada").authority(1), named("ADA"), retracts([1, 2])]),
        ["Ada"]
    );
    assert_eq!(
        aliases([named("Ada").authority(1), retracts([1]).authority(1)]),
        [""; 0]
    );
}

#[test]
fn a_name_stated_again_after_its_retraction_is_an_alias_again() {
    assert_eq!(
        aliases([named("Ada"), retracts([1]), named("ada")]),
        ["ada"]
    );
}

#[test]
fn an_alias_depends_on_the_known_at() {
    let history = history([
        named("Ada").recorded("2024-06-10"),
        retracts([1]).recorded("2024-06-20"),
        named("Countess")
            .recorded("2024-06-10")
            .retracted("2024-06-20"),
    ]);
    assert_eq!(known_by(&history, Some("2024-06-09")), [""; 0]);
    assert_eq!(known_by(&history, Some("2024-06-10")), ["Ada", "Countess"]);
    assert_eq!(known_by(&history, Some("2024-06-20")), [""; 0]);
}

#[test]
fn an_alias_is_apart_from_the_properties_and_from_other_nodes() {
    let history = history([
        said("Ada").property("name"),
        named("Countess"),
        named("Byron").about(Place::Node(NodeId(2))),
    ]);
    assert_eq!(known_by(&history, None), ["Countess"]);
    assert_eq!(
        belief(&history, NODE, None).properties,
        BTreeMap::from([(property("name"), vec![run("Ada", None, None)])])
    );
}

fn add(name: &str) -> impl Fn(EpisodeId) -> Call {
    move |episode| Call::AddAlias {
        node: NodeId(1),
        episode,
        name: name.into(),
    }
}

fn retract(name: &str) -> impl Fn(EpisodeId) -> Call {
    move |episode| Call::RetractAlias {
        node: NodeId(1),
        episode,
        name: name.into(),
    }
}

#[test]
fn adding_an_alias_stores_the_name_as_given() {
    let none = History::default();
    assert_eq!(ask(&none, add(" Ada ")), new([named(" Ada ")]));
    // It is stored again even when the Node has it.
    assert_eq!(
        ask(&history([named("Ada")]), add("Ada")),
        new([named("Ada")])
    );
}

#[test]
fn adding_an_empty_name_is_refused() {
    for empty in [
        "", " 	
",
    ] {
        assert_eq!(
            ask(&History::default(), add(empty)),
            Err(Refusal::Nothing),
            "{empty:?}"
        );
    }
}

#[test]
fn retracting_an_alias_names_every_statement_of_it_that_is_not_rejected() {
    let history = history([
        named("Ada"),
        retracts([1]),
        named("ADA "),
        named("Countess"),
        named("ada").about(Place::Node(NodeId(2))),
        named("ada").retracted("2030-01-01"),
        // Named, although it ranks above the Retraction.
        named("ada").authority(1),
    ]);
    assert_eq!(ask(&history, retract(" aDa")), new([retracts([3, 7])]));
    assert_eq!(
        known_by(&then(&history, 0, retract("Ada")), None),
        ["Countess", "ada"]
    );
    assert_eq!(
        known_by(&then(&history, 1, retract("Ada")), None),
        ["Countess"]
    );
}

#[test]
fn retracting_a_name_the_node_does_not_have_now_is_refused() {
    let history = history([
        named("Ada"),
        retracts([1]),
        said("Countess").property("name"),
        named("Byron").about(Place::Node(NodeId(2))),
    ]);
    for name in ["Ada", "Countess", "Byron", ""] {
        assert_eq!(
            ask(&history, retract(name)),
            Err(Refusal::Changed),
            "{name:?}"
        );
    }
}
