//! Contradiction between Edges inside `add_episode` (#33): a new Edge is
//! compared with the current Edges of its Kind that share an endpoint, and
//! the model's label for each is applied by the code. The model is a
//! scripted client, so the suite needs no network and no key.

#![allow(clippy::unwrap_used)]

mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use gnomon::model::{AttemptBudget, ModelClient, ModelFuture, ModelReply, ModelRequest, Models};
use gnomon::pipeline::{AddEpisode, KindBrief, Ontology, Pipeline, StageReport, Timing};
use gnomon::{
    AsOf, Bound, EdgeId, EpisodeId, KindOf, NewKind, NodeId, Patch, Precision, Scope,
    StatementKind, ValidTime, WriteStatus,
};
use jiff::Timestamp;
use serde_json::{Map, Value, json};
use support::erasure::{SCOPE, World, at};

/// A bound as the reply states it: its value and its precision.
type Stated = (&'static str, &'static str);

/// A bound the reply leaves unstated.
const UNSTATED: Stated = ("", "unknown");

/// Answers mention, Edge and labelling calls from what a test sets.
struct Script {
    requests: Mutex<Vec<ModelRequest>>,
    mentions: Vec<(&'static str, &'static str)>,
    valid_from: Stated,
    valid_to: Stated,
    /// The one Edge the model extracts: its source and target by index, and
    /// its Edge Kind.
    edge: (usize, usize, &'static str),
    /// The label for every pair the model is asked about.
    label: &'static str,
    /// A label for the pairs whose existing statement contains the text, in
    /// place of `label`.
    labels_for: Vec<(&'static str, &'static str)>,
}

impl Script {
    fn new(label: &'static str) -> Script {
        Script {
            requests: Mutex::default(),
            mentions: vec![("Sam", "account"), ("Acme", "company")],
            valid_from: ("2024-03", "month"),
            valid_to: ("", "unknown"),
            edge: (0, 1, "owns"),
            label,
            labels_for: Vec::new(),
        }
    }

    fn arc(self) -> Arc<Script> {
        Arc::new(self)
    }

    fn labelling(&self) -> Vec<ModelRequest> {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.schema["properties"].get("labels").is_some())
            .cloned()
            .collect()
    }

    fn models(self: &Arc<Self>) -> Models {
        Models::new(self.clone(), self.clone()).with_budget(AttemptBudget {
            retries: 0,
            first_wait: Duration::ZERO,
            longest_wait: Duration::ZERO,
        })
    }
}

impl ModelClient for Script {
    fn complete<'a>(&'a self, request: &'a ModelRequest) -> ModelFuture<'a> {
        self.requests.lock().unwrap().push(request.clone());
        let text = if request.schema["properties"].get("mentions").is_some() {
            let list: Vec<Value> = self
                .mentions
                .iter()
                .map(|(name, kind)| json!({ "name": name, "kind": kind }))
                .collect();
            json!({ "mentions": list })
        } else if request.schema["properties"].get("judgements").is_some() {
            json!({ "judgements": [] })
        } else if request.schema["properties"].get("nodes").is_some() {
            json!({ "nodes": [] })
        } else if request.schema["properties"].get("sentences").is_some() {
            // One Sentence for each Version in the input.
            let versions = request.messages[0].text.matches("\"index\":").count();
            let sentences: Vec<Value> = (0..versions)
                .map(|index| json!({ "index": index, "sentence": "An account owns a company" }))
                .collect();
            json!({ "sentences": sentences })
        } else if request.schema["properties"].get("labels").is_some() {
            // The pairs are numbered from 0 in the input.
            let input = &request.messages[0].text;
            let listed: Vec<Value> = input
                .split_once("The pairs:\n")
                .and_then(|(_, pairs)| serde_json::from_str(pairs).ok())
                .unwrap_or_default();
            let labels: Vec<Value> = listed
                .iter()
                .enumerate()
                .map(|(pair, listed)| {
                    let existing = listed["existing"].as_str().unwrap_or_default();
                    let label = self
                        .labels_for
                        .iter()
                        .find(|(text, _)| existing.contains(text))
                        .map_or(self.label, |(_, label)| label);
                    json!({ "pair": pair, "label": label })
                })
                .collect();
            json!({ "labels": labels })
        } else {
            let bound = |(value, precision): (&str, &str)| {
                json!({ "value": value, "precision": precision })
            };
            let (source, target, kind) = self.edge;
            json!({ "edges": [{
                "source": source, "target": target, "kind": kind,
                "valid_from": bound(self.valid_from),
                "valid_to": bound(self.valid_to)
            }] })
        }
        .to_string();
        Box::pin(async move { Ok(ModelReply::new(text)) })
    }
}

fn ontology() -> Ontology {
    Ontology {
        node_kinds: vec![
            KindBrief::new("account", "A customer's account"),
            KindBrief::new("company", "A registered company"),
        ],
        edge_kinds: vec![KindBrief::new("owns", "An account owns a company")],
    }
}

/// The Ontology with `knows`, an Edge Kind from an account to an account,
/// which the Tenant registers first ([`register_knows`]).
fn ontology_with_knows() -> Ontology {
    let mut ontology = ontology();
    ontology
        .edge_kinds
        .push(KindBrief::new("knows", "An account knows an account"));
    ontology
}

async fn register_knows(w: &World) {
    w.caller()
        .register_kind(&NewKind {
            tenant: Some(w.tenant),
            name: "knows".into(),
            of: KindOf::Edge {
                source: vec!["account".into()],
                target: vec!["account".into()],
            },
            parent: None,
            properties: json!({ "type": "object", "properties": {} }),
            search: vec![],
        })
        .await
        .unwrap();
}

fn fast() -> Timing {
    Timing {
        stage_deadline: Duration::from_secs(20),
        lease_margin: Duration::from_secs(20),
        poll_interval: Duration::from_millis(20),
        max_attempts: 1,
        retry_for: Duration::ZERO,
        conflict_reruns: 3,
        conflict_backoff: Duration::from_millis(5),
    }
}

fn request(w: &World, text: &str) -> AddEpisode {
    let mut r = AddEpisode::new(Scope::new(SCOPE), text, at(2024, 3, 15));
    r.tenant = Some(w.tenant);
    r
}

/// What the graph already holds: Jo, an account that owns Acme from
/// `owns_from`, through the Episode `old`.
struct Before {
    owns: EdgeId,
    old: EpisodeId,
}

async fn before(w: &World, owns_from: ValidTime) -> Before {
    let old = w.episode(at(2023, 1, 1), None).await;
    let jo: NodeId = w
        .node("account", old, ValidTime::UNKNOWN, json!({ "name": "Jo" }))
        .await;
    let acme = w
        .node(
            "company",
            old,
            ValidTime::UNKNOWN,
            json!({ "name": "Acme" }),
        )
        .await;
    let owns = w.edge(jo, acme, old, owns_from, json!({})).await;
    Before { owns, old }
}

/// The Valid time of the Edge's Version that holds at `valid_at`.
async fn valid_time_at(w: &World, edge: EdgeId, valid_at: Timestamp) -> ValidTime {
    w.caller()
        .read_edge(w.tenant, edge, AsOf::current(valid_at))
        .await
        .unwrap()
        .unwrap_or_else(|| panic!("the Edge holds at {valid_at}"))
        .valid_time
}

/// The start of a month, as the model states it.
fn month(y: i16, m: i8) -> Bound {
    Bound::Period {
        at: at(y, m, 1),
        precision: Precision::Month,
    }
}

/// An instant, as the Store holds a bound written with one.
fn instant(y: i16, m: i8, d: i8) -> Bound {
    Bound::At(at(y, m, d))
}

/// The statements the Edge holds, with the Valid time each is about.
async fn stated_times(w: &World, edge: EdgeId) -> Vec<(StatementKind, ValidTime)> {
    w.caller()
        .list_edge_statements(w.tenant, edge)
        .await
        .unwrap()
        .into_iter()
        .map(|s| (s.kind, s.valid_time))
        .collect()
}

async fn holds(w: &World, edge: EdgeId, valid_at: Timestamp) -> bool {
    w.caller()
        .read_edge(w.tenant, edge, AsOf::current(valid_at))
        .await
        .unwrap()
        .is_some()
}

async fn statements(w: &World, edge: EdgeId) -> Vec<(StatementKind, EpisodeId)> {
    w.caller()
        .list_edge_statements(w.tenant, edge)
        .await
        .unwrap()
        .into_iter()
        .map(|s| (s.kind, s.episode))
        .collect()
}

fn written(result: &gnomon::pipeline::AddEpisodeResult) -> &gnomon::pipeline::GraphWrite {
    let StageReport::Written(write) = &result.stages[0].report else {
        panic!("{:?}", result.stages)
    };
    write
}

#[tokio::test]
async fn contradicts_and_ended_ends_the_old_edge_at_the_new_edges_start() {
    let w = World::new().await;
    let b = before(&w, ValidTime::since(at(2023, 1, 1))).await;
    let model = Script::new("contradicts_and_ended").arc();
    let pipeline = Pipeline::new(model.models(), ontology()).with_timing(fast());

    let result = pipeline
        .add_episode(&w.caller(), request(&w, "Sam owns Acme from March 2024."))
        .await
        .unwrap();

    assert!(result.is_complete(), "{:?}", result.stages);
    // The old Edge held until March 2024 and does not hold after.
    assert!(holds(&w, b.owns, at(2024, 2, 1)).await);
    assert!(!holds(&w, b.owns, at(2024, 3, 2)).await);
    // The new Edge is a second Edge, from its own start.
    let new = written(&result).edges[0].0;
    assert_ne!(new, b.owns);
    assert!(holds(&w, new, at(2024, 3, 2)).await);
    // The End of validity is a statement of the new Episode.
    assert_eq!(
        statements(&w, b.owns).await,
        vec![(StatementKind::EndOfValidity, result.episode)]
    );
    assert_eq!(model.labelling().len(), 1, "one call covers the Episode");
    let _ = b.old;
}

async fn run(
    w: &World,
    model: &Arc<Script>,
    config: &gnomon::config::PipelineConfig,
    text: &str,
) -> gnomon::pipeline::AddEpisodeResult {
    run_with(w, model, ontology(), config, text).await
}

async fn run_with(
    w: &World,
    model: &Arc<Script>,
    ontology: Ontology,
    config: &gnomon::config::PipelineConfig,
    text: &str,
) -> gnomon::pipeline::AddEpisodeResult {
    let pipeline = Pipeline::new(model.models(), ontology)
        .with_config(config)
        .with_timing(fast());
    let result = pipeline
        .add_episode(&w.caller(), request(w, text))
        .await
        .unwrap();
    assert!(result.is_complete(), "{:?}", result.stages);
    result
}

fn defaults() -> gnomon::config::PipelineConfig {
    gnomon::config::PipelineConfig::default()
}

#[tokio::test]
async fn contradicts_and_wrong_is_a_correction_over_the_time_the_edges_share() {
    let w = World::new().await;
    let b = before(&w, ValidTime::since(at(2023, 1, 1))).await;
    let model = Script::new("contradicts_and_wrong").arc();

    let result = run(&w, &model, &defaults(), "Sam owns Acme from March 2024.").await;

    assert!(holds(&w, b.owns, at(2024, 2, 1)).await);
    assert!(!holds(&w, b.owns, at(2024, 3, 2)).await);
    assert_eq!(
        statements(&w, b.owns).await,
        vec![(StatementKind::Correction, result.episode)]
    );
}

#[tokio::test]
async fn retracted_by_source_is_a_retraction_of_the_old_edges_version() {
    let w = World::new().await;
    let b = before(&w, ValidTime::since(at(2023, 1, 1))).await;
    let model = Script::new("retracted_by_source").arc();

    let result = run(&w, &model, &defaults(), "Sam owns Acme from March 2024.").await;

    assert!(!holds(&w, b.owns, at(2023, 6, 1)).await, "never true");
    assert_eq!(
        statements(&w, b.owns).await,
        vec![(StatementKind::Retraction, result.episode)]
    );
}

#[tokio::test]
async fn allow_source_retractions_false_writes_no_retraction() {
    let w = World::new().await;
    let b = before(&w, ValidTime::since(at(2023, 1, 1))).await;
    let model = Script::new("retracted_by_source").arc();
    let config = gnomon::config::PipelineConfig {
        allow_source_retractions: false,
        ..defaults()
    };

    run(&w, &model, &config, "Sam owns Acme from March 2024.").await;

    assert!(holds(&w, b.owns, at(2024, 6, 1)).await);
    assert!(statements(&w, b.owns).await.is_empty());
}

#[tokio::test]
async fn unrelated_changes_nothing() {
    let w = World::new().await;
    let b = before(&w, ValidTime::since(at(2023, 1, 1))).await;
    let model = Script::new("unrelated").arc();

    run(&w, &model, &defaults(), "Sam owns Acme from March 2024.").await;

    assert!(holds(&w, b.owns, at(2024, 6, 1)).await);
    assert!(statements(&w, b.owns).await.is_empty());
}

#[tokio::test]
async fn a_new_edge_with_an_unknown_start_closes_nothing() {
    let w = World::new().await;
    let b = before(&w, ValidTime::since(at(2023, 1, 1))).await;
    let mut script = Script::new("retracted_by_source");
    script.valid_from = ("", "unknown");
    let model = script.arc();

    run(&w, &model, &defaults(), "Sam owns Acme.").await;

    assert!(holds(&w, b.owns, at(2024, 6, 1)).await);
    assert!(statements(&w, b.owns).await.is_empty());
}

#[tokio::test]
async fn a_new_edge_that_starts_before_the_candidate_ends_at_the_candidates_start() {
    let w = World::new().await;
    let b = before(&w, ValidTime::since(at(2024, 1, 1))).await;
    let mut script = Script::new("contradicts_and_ended");
    script.valid_from = ("2023-06", "month");
    let model = script.arc();

    let result = run(&w, &model, &defaults(), "Sam owned Acme from June 2023.").await;

    // The candidate is the newer fact, so it keeps its Version.
    assert!(holds(&w, b.owns, at(2024, 6, 1)).await);
    assert!(statements(&w, b.owns).await.is_empty());
    let new = written(&result).edges[0].0;
    assert!(holds(&w, new, at(2023, 7, 1)).await);
    assert!(!holds(&w, new, at(2024, 2, 1)).await);
}

#[tokio::test]
async fn a_model_same_on_an_edge_with_other_ends_is_unrelated_and_the_new_edge_is_written() {
    let w = World::new().await;
    let b = before(&w, ValidTime::since(at(2023, 1, 1))).await;
    let model = Script::new("same").arc();

    let result = run(&w, &model, &defaults(), "Sam owns Acme from March 2024.").await;

    // Sam is not Jo, so the model cannot choose Jo's Edge for Sam's.
    let edges = &written(&result).edges;
    assert_eq!(edges.len(), 1);
    assert_ne!(edges[0].0, b.owns, "a new Edge");
    let version = w.current_edge_version(b.owns, at(2024, 6, 1)).await;
    let cited: Vec<EpisodeId> = w
        .caller()
        .list_citations(w.tenant, version)
        .await
        .unwrap()
        .into_iter()
        .map(|c| c.episode)
        .collect();
    assert_eq!(
        cited,
        vec![b.old],
        "the old Edge cites only its own Episode"
    );
    assert!(statements(&w, b.owns).await.is_empty());
    assert!(holds(&w, edges[0].0, at(2024, 6, 1)).await);
}

#[tokio::test]
async fn an_edge_with_the_same_ends_and_kind_is_the_existing_edge_with_no_model_call() {
    let w = World::new().await;
    let b = before(&w, ValidTime::UNKNOWN).await;
    let mut script = Script::new("contradicts_and_wrong");
    script.mentions = vec![("Jo", "account"), ("Acme", "company")];
    let model = script.arc();

    let result = run(&w, &model, &defaults(), "Jo owns Acme from March 2024.").await;

    assert!(model.labelling().is_empty());
    assert_eq!(written(&result).edges[0].0, b.owns);
    // The later bound is stated for the Version that left its start unknown:
    // a Refinement, so no statement is held.
    let v = w
        .caller()
        .read_edge(w.tenant, b.owns, AsOf::current(at(2024, 6, 1)))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        v.valid_time.from,
        gnomon::Bound::Period {
            at: at(2024, 3, 1),
            precision: gnomon::Precision::Month
        }
    );
    assert!(statements(&w, b.owns).await.is_empty());
    assert!(!holds(&w, b.owns, at(2024, 2, 1)).await);
}

#[tokio::test]
async fn the_model_sees_sentences_and_no_dates() {
    let w = World::new().await;
    let b = before(&w, ValidTime::since(at(2023, 1, 1))).await;
    let version = w.current_edge_version(b.owns, at(2024, 1, 1)).await;
    w.store_sentence(version, "Jo owns Acme.").await;
    let model = Script::new("unrelated").arc();

    run(&w, &model, &defaults(), "Sam owns Acme now.").await;

    let call = &model.labelling()[0];
    let input = &call.messages[0].text;
    assert!(input.contains("Jo owns Acme."));
    assert!(!input.contains("2023"));
    assert!(!input.contains("valid_from"));
}

#[tokio::test]
async fn retract_episode_and_erasure_undo_what_the_episode_ended() {
    for erase in [false, true] {
        let w = World::new().await;
        let b = before(&w, ValidTime::since(at(2023, 1, 1))).await;
        let model = Script::new("contradicts_and_ended").arc();
        let result = run(&w, &model, &defaults(), "Sam owns Acme from March 2024.").await;
        assert!(!holds(&w, b.owns, at(2024, 6, 1)).await);

        if erase {
            w.erase(result.episode).await;
        } else {
            w.caller()
                .retract_episode(w.tenant, result.episode)
                .await
                .unwrap();
        }

        assert!(holds(&w, b.owns, at(2024, 6, 1)).await, "erase: {erase}");
    }
}

#[tokio::test]
async fn contradicts_and_ended_ends_only_a_version_the_new_start_falls_inside() {
    // The candidate's Valid time, the new Edge's bounds as the model states
    // them, and the new Edge's Valid time as the write leaves it. In none
    // of these does the new start fall inside the candidate's Version, so
    // the candidate keeps it.
    let cases: [(&str, ValidTime, Stated, Stated, ValidTime); 6] = [
        (
            "it starts when the candidate starts",
            ValidTime::since(at(2024, 3, 1)),
            ("2024-03", "month"),
            UNSTATED,
            ValidTime::since_bound(month(2024, 3)),
        ),
        (
            "it starts first and ends before the candidate starts",
            ValidTime::since(at(2024, 1, 1)),
            ("2023-06", "month"),
            ("2023-09", "month"),
            ValidTime {
                from: month(2023, 6),
                to: month(2023, 9),
            },
        ),
        (
            "it starts first and ends after the candidate starts, so it ends at that start",
            ValidTime::since(at(2024, 1, 1)),
            ("2023-06", "month"),
            ("2024-06", "month"),
            ValidTime {
                from: month(2023, 6),
                to: instant(2024, 1, 1),
            },
        ),
        (
            "it starts first and ends as the candidate starts, so it keeps its own end",
            ValidTime::since(at(2024, 1, 1)),
            ("2023-06", "month"),
            ("2024-01", "month"),
            ValidTime {
                from: month(2023, 6),
                to: month(2024, 1),
            },
        ),
        (
            "it starts as the candidate ends",
            ValidTime::between(at(2023, 1, 1), at(2024, 6, 1)),
            ("2024-06", "month"),
            UNSTATED,
            ValidTime::since_bound(month(2024, 6)),
        ),
        (
            "it starts after the candidate ends",
            ValidTime::between(at(2023, 1, 1), at(2024, 6, 1)),
            ("2024-09", "month"),
            UNSTATED,
            ValidTime::since_bound(month(2024, 9)),
        ),
    ];
    for (case, candidate, from, to, expected) in cases {
        let w = World::new().await;
        let b = before(&w, candidate).await;
        let mut script = Script::new("contradicts_and_ended");
        script.valid_from = from;
        script.valid_to = to;
        let model = script.arc();

        let result = run(&w, &model, &defaults(), "Sam owns Acme.").await;

        assert_eq!(model.labelling().len(), 1, "{case}");
        assert!(statements(&w, b.owns).await.is_empty(), "{case}");
        let new = written(&result).edges[0].0;
        assert_ne!(new, b.owns, "{case}");
        let inside = match expected.from {
            Bound::Period { at, .. } | Bound::At(at) => at,
            Bound::Unknown => unreachable!("every case states a start"),
            _ => unreachable!("a bound this test does not know"),
        };
        assert_eq!(valid_time_at(&w, new, inside).await, expected, "{case}");
    }
}

#[tokio::test]
async fn contradicts_and_wrong_corrects_the_time_the_two_share_and_nothing_when_they_share_none() {
    // The candidate's Valid time, the new Edge's bounds as the model states
    // them, and the Valid time of the Correction the candidate then holds:
    // from the later start to the earlier end.
    let cases: [(&str, ValidTime, Stated, Stated, Option<ValidTime>); 7] = [
        (
            "the candidate starts later, so the Correction starts with it",
            ValidTime::since(at(2024, 1, 1)),
            ("2023-06", "month"),
            UNSTATED,
            Some(ValidTime::since_bound(instant(2024, 1, 1))),
        ),
        (
            "both start together, so the Correction takes the new start",
            ValidTime::since(at(2024, 3, 1)),
            ("2024-03", "month"),
            UNSTATED,
            Some(ValidTime::since_bound(month(2024, 3))),
        ),
        (
            "the candidate ends first, so the Correction ends with it",
            ValidTime::between(at(2023, 1, 1), at(2024, 6, 1)),
            ("2024-03", "month"),
            ("2024-09", "month"),
            Some(ValidTime {
                from: month(2024, 3),
                to: instant(2024, 6, 1),
            }),
        ),
        (
            "the new Edge ends first, so the Correction ends with it",
            ValidTime::between(at(2023, 1, 1), at(2024, 9, 1)),
            ("2024-03", "month"),
            ("2024-06", "month"),
            Some(ValidTime {
                from: month(2024, 3),
                to: month(2024, 6),
            }),
        ),
        (
            "both end together, so the Correction takes the new end",
            ValidTime::between(at(2023, 1, 1), at(2024, 6, 1)),
            ("2024-03", "month"),
            ("2024-06", "month"),
            Some(ValidTime {
                from: month(2024, 3),
                to: month(2024, 6),
            }),
        ),
        (
            "the new Edge ends before the candidate starts",
            ValidTime::since(at(2024, 1, 1)),
            ("2023-01", "month"),
            ("2023-06", "month"),
            None,
        ),
        (
            "the new Edge ends as the candidate starts",
            ValidTime::since(at(2024, 1, 1)),
            ("2023-06", "month"),
            ("2024-01", "month"),
            None,
        ),
    ];
    for (case, candidate, from, to, corrected) in cases {
        let w = World::new().await;
        let b = before(&w, candidate).await;
        let mut script = Script::new("contradicts_and_wrong");
        script.valid_from = from;
        script.valid_to = to;
        let model = script.arc();

        run(&w, &model, &defaults(), "Sam owns Acme.").await;

        assert_eq!(model.labelling().len(), 1, "{case}");
        let expected: Vec<_> = corrected
            .into_iter()
            .map(|vt| (StatementKind::Correction, vt))
            .collect();
        assert_eq!(stated_times(&w, b.owns).await, expected, "{case}");
    }
}

#[tokio::test]
async fn an_edge_stated_again_takes_each_bound_its_version_can_hold_and_leaves_the_rest() {
    let until_june = ValidTime {
        from: Bound::Unknown,
        to: instant(2024, 6, 1),
    };
    let since_2023 = ValidTime::since(at(2023, 1, 1));
    // The Version's Valid time, the bounds the Episode states for the same
    // Edge, the Version's Valid time after the write, and the Edge's status.
    let cases: [(&str, ValidTime, Stated, Stated, ValidTime, WriteStatus); 7] = [
        (
            "a start after the Version's end is left",
            until_june,
            ("2024-09", "month"),
            UNSTATED,
            until_june,
            WriteStatus::Unchanged,
        ),
        (
            "a start at the Version's end is left",
            until_june,
            ("2024-06", "month"),
            UNSTATED,
            until_june,
            WriteStatus::Unchanged,
        ),
        (
            "a start before the Version's end is stated",
            until_june,
            ("2024-01", "month"),
            UNSTATED,
            ValidTime {
                from: month(2024, 1),
                to: instant(2024, 6, 1),
            },
            WriteStatus::Written,
        ),
        (
            "an end before the Version's start is left",
            since_2023,
            UNSTATED,
            ("2022-06", "month"),
            since_2023,
            WriteStatus::Unchanged,
        ),
        (
            "an end at the Version's start is left",
            since_2023,
            UNSTATED,
            ("2023-01", "month"),
            since_2023,
            WriteStatus::Unchanged,
        ),
        (
            "an end after the Version's start is stated",
            since_2023,
            UNSTATED,
            ("2024-09", "month"),
            ValidTime {
                from: instant(2023, 1, 1),
                to: month(2024, 9),
            },
            WriteStatus::Written,
        ),
        (
            "a start the Version already has changes nothing",
            ValidTime::since_bound(month(2024, 1)),
            ("2024-01", "month"),
            UNSTATED,
            ValidTime::since_bound(month(2024, 1)),
            WriteStatus::Unchanged,
        ),
    ];
    for (case, held, from, to, expected, status) in cases {
        let w = World::new().await;
        let b = before(&w, held).await;
        // A label that would record a Correction, were the Edge asked about.
        let mut script = Script::new("contradicts_and_wrong");
        script.mentions = vec![("Jo", "account"), ("Acme", "company")];
        script.valid_from = from;
        script.valid_to = to;
        let model = script.arc();

        let result = run(&w, &model, &defaults(), "Jo owns Acme.").await;

        // The same Edge is not its own candidate, so nothing is labelled.
        assert!(model.labelling().is_empty(), "{case}");
        assert_eq!(written(&result).edges, vec![(b.owns, status)], "{case}");
        assert_eq!(
            valid_time_at(&w, b.owns, at(2024, 3, 15)).await,
            expected,
            "{case}"
        );
        assert!(statements(&w, b.owns).await.is_empty(), "{case}");
    }
}

#[tokio::test]
async fn each_candidate_is_listed_once_and_named_by_its_endpoints_when_it_has_no_sentence() {
    let w = World::new().await;
    let b = before(&w, ValidTime::since(at(2023, 1, 1))).await;
    let kim = w
        .node(
            "account",
            b.old,
            ValidTime::UNKNOWN,
            json!({ "name": "Kim" }),
        )
        .await;
    let acme = w
        .caller()
        .read_edge(w.tenant, b.owns, AsOf::current(at(2024, 1, 1)))
        .await
        .unwrap()
        .unwrap()
        .target;
    w.edge(
        kim,
        acme,
        b.old,
        ValidTime::since(at(2023, 1, 1)),
        json!({}),
    )
    .await;
    let model = Script::new("unrelated").arc();

    run(&w, &model, &defaults(), "Sam owns Acme from March 2024.").await;

    let call = &model.labelling()[0];
    let input = &call.messages[0].text;
    assert_eq!(input.matches("\"pair\":").count(), 2, "{input}");
    assert!(input.contains("\"Jo owns Acme\""), "{input}");
    assert!(input.contains("\"Kim owns Acme\""), "{input}");
}

/// Two accounts that know each other, Kim knows Jo, through an Episode of
/// 2023.
async fn kim_knows_jo(w: &World) {
    register_knows(w).await;
    let old = w.episode(at(2023, 1, 1), None).await;
    let jo = w
        .node("account", old, ValidTime::UNKNOWN, json!({ "name": "Jo" }))
        .await;
    let kim = w
        .node("account", old, ValidTime::UNKNOWN, json!({ "name": "Kim" }))
        .await;
    w.caller()
        .create_edge(
            &gnomon::NewEdge {
                tenant: Some(w.tenant),
                scope: Scope::new(SCOPE),
                kind: "knows".into(),
                source: kim,
                target: jo,
            },
            &gnomon::Patch::new(
                old,
                ValidTime::since(at(2023, 1, 1)),
                serde_json::Map::new(),
            ),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn a_candidate_that_joins_both_ends_of_the_new_edge_is_listed_once() {
    let w = World::new().await;
    kim_knows_jo(&w).await;
    let mut script = Script::new("unrelated");
    script.mentions = vec![("Jo", "account"), ("Kim", "account")];
    script.edge = (0, 1, "knows");
    let model = script.arc();

    run_with(
        &w,
        &model,
        ontology_with_knows(),
        &defaults(),
        "Jo knows Kim from March 2024.",
    )
    .await;

    // Kim knows Jo is found from both Jo and Kim, and asked about once.
    let input = &model.labelling()[0].messages[0].text;
    assert_eq!(input.matches("\"pair\":").count(), 1, "{input}");
}

#[tokio::test]
async fn an_edge_from_a_node_to_itself_is_dropped_before_anything_is_asked_about_it() {
    let w = World::new().await;
    kim_knows_jo(&w).await;
    let mut script = Script::new("contradicts_and_ended");
    script.mentions = vec![("Jo", "account"), ("Kim", "account")];
    script.edge = (0, 0, "knows");
    let model = script.arc();

    let result = run_with(
        &w,
        &model,
        ontology_with_knows(),
        &defaults(),
        "Jo knows Jo from March 2024.",
    )
    .await;

    assert!(written(&result).edges.is_empty());
    assert!(model.labelling().is_empty());
}

/// A year, as the model states it.
fn year(y: i16) -> Bound {
    Bound::Period {
        at: at(y, 1, 1),
        precision: Precision::Year,
    }
}

/// Jo owns Acme, stated by `old` over `owns_from`. Another Episode writes the
/// two Nodes, so an Erasure of `old` leaves them.
async fn owned_since(w: &World, owns_from: ValidTime) -> Before {
    let nodes = w.episode(at(2022, 1, 1), None).await;
    let jo = w
        .node(
            "account",
            nodes,
            ValidTime::UNKNOWN,
            json!({ "name": "Jo" }),
        )
        .await;
    let acme = w
        .node(
            "company",
            nodes,
            ValidTime::UNKNOWN,
            json!({ "name": "Acme" }),
        )
        .await;
    let old = w.episode(at(2023, 1, 1), None).await;
    let owns = w.edge(jo, acme, old, owns_from, json!({})).await;
    Before { owns, old }
}

/// A script whose one Edge Jo owns Acme states the given bounds.
fn restating(from: Stated, to: Stated) -> Arc<Script> {
    let mut script = Script::new("unrelated");
    script.mentions = vec![("Jo", "account"), ("Acme", "company")];
    script.valid_from = from;
    script.valid_to = to;
    script.arc()
}

/// Undoes an Episode: by Erasure, or by Retract Episode.
async fn undo(w: &World, episode: EpisodeId, erase: bool) {
    if erase {
        w.erase(episode).await;
    } else {
        w.caller().retract_episode(w.tenant, episode).await.unwrap();
    }
}

#[tokio::test]
async fn a_repeat_that_states_no_bound_borrows_the_start_from_the_episode_that_stated_it() {
    for erase in [true, false] {
        let w = World::new().await;
        let b = owned_since(&w, ValidTime::since_bound(year(2019))).await;
        let model = restating(UNSTATED, UNSTATED);

        let result = run(&w, &model, &defaults(), "Jo owns Acme.").await;

        assert_eq!(written(&result).edges[0].0, b.owns);
        let held = valid_time_at(&w, b.owns, at(2024, 3, 15)).await;
        assert_eq!(held.from, year(2019), "erase: {erase}");

        undo(&w, b.old, erase).await;

        let held = valid_time_at(&w, b.owns, at(2024, 3, 15)).await;
        assert_eq!(held, ValidTime::UNKNOWN, "erase: {erase}");
    }
}

#[tokio::test]
async fn a_repeat_borrows_the_end_it_did_not_state_and_keeps_the_start_it_did() {
    let w = World::new().await;
    let held = ValidTime {
        from: year(2019),
        to: instant(2025, 1, 1),
    };
    let b = owned_since(&w, held).await;
    // The repeat states the end the Edge has, and no start.
    let model = restating(UNSTATED, ("2025-01-01T00:00:00Z", "instant"));
    run(&w, &model, &defaults(), "Jo owns Acme until 2025.").await;

    w.erase(b.old).await;

    let held = valid_time_at(&w, b.owns, at(2024, 3, 15)).await;
    assert_eq!(
        held,
        ValidTime {
            from: Bound::Unknown,
            to: instant(2025, 1, 1),
        },
        "its own end stays, and the start only Episode 1 stated does not"
    );
}

#[tokio::test]
async fn a_bound_the_repeat_stated_itself_survives_the_erasure_of_the_episode_it_matches() {
    for erase in [true, false] {
        let w = World::new().await;
        let b = owned_since(&w, ValidTime::since_bound(year(2019))).await;
        let model = restating(("2019", "year"), UNSTATED);

        run(&w, &model, &defaults(), "Jo owns Acme since 2019.").await;
        undo(&w, b.old, erase).await;

        let held = valid_time_at(&w, b.owns, at(2024, 3, 15)).await;
        assert_eq!(held.from, year(2019), "erase: {erase}");
    }
}

#[tokio::test]
async fn a_bound_two_episodes_stated_stays_while_either_remains() {
    let w = World::new().await;
    let b = owned_since(&w, ValidTime::since_bound(year(2019))).await;
    let second = run(
        &w,
        &restating(("2019", "year"), UNSTATED),
        &defaults(),
        "Jo owns Acme since 2019.",
    )
    .await
    .episode;
    // A third repeat states no bound, so it borrows the start from both.
    run(
        &w,
        &restating(UNSTATED, UNSTATED),
        &defaults(),
        "Jo owns Acme.",
    )
    .await;

    w.erase(b.old).await;
    let held = valid_time_at(&w, b.owns, at(2024, 3, 15)).await;
    assert_eq!(held.from, year(2019), "the second Episode states it too");

    w.erase(second).await;
    let held = valid_time_at(&w, b.owns, at(2024, 3, 15)).await;
    assert_eq!(held.from, Bound::Unknown, "no Episode states it now");
}

#[tokio::test]
async fn a_start_the_repeat_states_over_the_borrowed_one_outlasts_the_episode_it_borrowed_from() {
    for erase in [true, false] {
        let w = World::new().await;
        let b = owned_since(&w, ValidTime::since_bound(year(2019))).await;
        let model = restating(("2018", "year"), UNSTATED);

        run(&w, &model, &defaults(), "Jo owns Acme since 2018.").await;
        assert_eq!(
            valid_time_at(&w, b.owns, at(2024, 3, 15)).await.from,
            year(2018),
            "erase: {erase}"
        );
        undo(&w, b.old, erase).await;

        let held = valid_time_at(&w, b.owns, at(2024, 3, 15)).await;
        assert_eq!(held.from, year(2018), "erase: {erase}");
    }
}

/// Sam's Edge to Acme, which the model labels `contradicts_and_ended` against
/// Jo's, and the Edge Jo's Episode stated from 2024. Sam's Edge starts first,
/// so it is the older Edge and ends where Jo's Version starts (#625).
async fn an_older_edge(
    w: &World,
    from: Stated,
    to: Stated,
) -> (Before, gnomon::pipeline::AddEpisodeResult) {
    let b = owned_since(w, ValidTime::since_bound(year(2024))).await;
    let mut script = Script::new("contradicts_and_ended");
    script.valid_from = from;
    script.valid_to = to;
    let result = run(
        w,
        &script.arc(),
        &defaults(),
        "Sam owned Acme from June 2023.",
    )
    .await;
    (b, result)
}

#[tokio::test]
async fn an_older_edge_borrows_its_end_from_the_episode_that_stated_the_start_of_the_other_edge() {
    for erase in [true, false] {
        let w = World::new().await;
        let (b, result) = an_older_edge(&w, ("2023-06", "month"), UNSTATED).await;
        let older = written(&result).edges[0].0;
        assert_ne!(older, b.owns);

        // While every Episode stands, the Edge ends where the other starts.
        let held = valid_time_at(&w, older, at(2023, 7, 1)).await;
        assert_eq!(held.to, year(2024), "erase: {erase}");
        assert!(!holds(&w, older, at(2024, 2, 1)).await, "erase: {erase}");

        undo(&w, b.old, erase).await;

        // The Episode that stated 2024 is gone, and no other Episode says it.
        let held = valid_time_at(&w, older, at(2023, 7, 1)).await;
        assert_eq!(held.from, month(2023, 6), "erase: {erase}");
        assert_eq!(held.to, Bound::Unknown, "erase: {erase}");
        assert!(holds(&w, older, at(2024, 2, 1)).await, "erase: {erase}");
    }
}

#[tokio::test]
async fn an_older_edge_keeps_an_end_it_stated_before_the_other_edge_starts() {
    for erase in [true, false] {
        let w = World::new().await;
        let (b, result) = an_older_edge(&w, ("2023-06", "month"), ("2023-09", "month")).await;
        let older = written(&result).edges[0].0;

        undo(&w, b.old, erase).await;

        let held = valid_time_at(&w, older, at(2023, 7, 1)).await;
        assert_eq!(held.to, month(2023, 9), "erase: {erase}");
    }
}

#[tokio::test]
async fn an_older_edge_stays_ended_while_another_episode_states_the_start_it_borrowed() {
    let w = World::new().await;
    let b = owned_since(&w, ValidTime::since_bound(year(2024))).await;
    // A second Episode states the same start of Jo's Edge.
    let second = run(
        &w,
        &restating(("2024", "year"), UNSTATED),
        &defaults(),
        "Jo owns Acme since 2024.",
    )
    .await
    .episode;
    let mut script = Script::new("contradicts_and_ended");
    script.valid_from = ("2023-06", "month");
    let result = run(
        &w,
        &script.arc(),
        &defaults(),
        "Sam owned Acme from June 2023.",
    )
    .await;
    let older = written(&result).edges[0].0;

    w.erase(b.old).await;
    let held = valid_time_at(&w, older, at(2023, 7, 1)).await;
    assert_eq!(held.to, year(2024), "the second Episode states it too");

    w.erase(second).await;
    let held = valid_time_at(&w, older, at(2023, 7, 1)).await;
    assert_eq!(held.to, Bound::Unknown, "no Episode states it now");
}

/// A gap ADR-0058 leaves open: a repeat of an Edge that is the older of two
/// states the end it was given as its own. Sam owns Acme from 2023, as one
/// Episode stated, and Jo from 2024, as `old` stated. A later Episode says
/// again that Sam owned it, and the model labels Jo's Edge
/// `contradicts_and_ended`, so Sam's Edge ends where Jo's Version starts. That
/// end is a bound statement of the later Episode, not a borrowed one, so it
/// stays when no Episode states 2024 any more. A new Edge loses it, as
/// `an_older_edge_borrows_its_end_from_the_episode_that_stated_the_start_of_the_other_edge`
/// shows. A change that closes the gap changes the last two assertions.
#[tokio::test]
async fn a_repeated_older_edge_keeps_the_end_it_took_from_an_episode_that_is_gone() {
    for erase in [true, false] {
        let w = World::new().await;
        let b = owned_since(&w, ValidTime::since_bound(year(2024))).await;
        let mut first = Script::new("unrelated");
        first.valid_from = ("2023", "year");
        let sams = run(&w, &first.arc(), &defaults(), "Sam owns Acme since 2023.").await;
        let sams = written(&sams).edges[0].0;
        assert_ne!(sams, b.owns);
        let mut again = Script::new("contradicts_and_ended");
        again.valid_from = ("2023", "year");
        let result = run(&w, &again.arc(), &defaults(), "Sam owned Acme from 2023.").await;
        assert_eq!(written(&result).edges[0].0, sams, "a repeat");
        let held = valid_time_at(&w, sams, at(2023, 7, 1)).await;
        assert_eq!(held.to, year(2024), "erase: {erase}");

        undo(&w, b.old, erase).await;

        let held = valid_time_at(&w, sams, at(2023, 7, 1)).await;
        assert_eq!(held.to, year(2024), "erase: {erase}");
        assert!(!holds(&w, sams, at(2024, 2, 1)).await, "erase: {erase}");
    }
}

/// The Correction a `contradicts_and_wrong` Episode writes to Jo's Edge: the
/// Valid time it lists, by what the Episode `old` stated and what the new Edge
/// states (`from` and `to`).
async fn corrected(
    w: &World,
    b: &Before,
    from: Stated,
    to: Stated,
) -> (gnomon::pipeline::AddEpisodeResult, Vec<ValidTime>) {
    let mut script = Script::new("contradicts_and_wrong");
    script.valid_from = from;
    script.valid_to = to;
    let result = run(w, &script.arc(), &defaults(), "Sam owns Acme.").await;
    let listed = stated_times(w, b.owns)
        .await
        .into_iter()
        .map(|(kind, vt)| {
            assert_eq!(kind, StatementKind::Correction);
            vt
        })
        .collect();
    (result, listed)
}

#[tokio::test]
async fn a_correction_clipped_to_the_end_of_a_version_borrows_that_end() {
    for erase in [true, false] {
        let w = World::new().await;
        let b = owned_since(&w, ValidTime::between(at(2023, 1, 1), at(2024, 6, 1))).await;
        let (result, listed) = corrected(&w, &b, ("2024-03", "month"), UNSTATED).await;

        // While every Episode stands, the Correction ends where the Version did.
        let both = ValidTime {
            from: month(2024, 3),
            to: instant(2024, 6, 1),
        };
        assert_eq!(listed, [both], "erase: {erase}");

        undo(&w, b.old, erase).await;

        // The Episode that stated the end is gone, and the new Edge's Episode
        // stated only the start.
        let alone = ValidTime {
            from: month(2024, 3),
            to: Bound::Unknown,
        };
        assert_eq!(
            stated_times(&w, b.owns).await,
            [(StatementKind::Correction, alone)],
            "erase: {erase}"
        );
        assert_eq!(
            statements(&w, b.owns).await,
            [(StatementKind::Correction, result.episode)],
            "erase: {erase}"
        );
    }
}

#[tokio::test]
async fn a_correction_clipped_to_the_start_of_a_version_borrows_that_start() {
    for erase in [true, false] {
        let w = World::new().await;
        let b = owned_since(&w, ValidTime::since(at(2024, 1, 1))).await;
        let (_, listed) = corrected(&w, &b, ("2023-06", "month"), UNSTATED).await;

        assert_eq!(
            listed,
            [ValidTime::since_bound(instant(2024, 1, 1))],
            "erase: {erase}"
        );

        undo(&w, b.old, erase).await;

        // No Episode states the Version's start now, and the Correction is
        // left with the earlier one the new Edge's Episode stated.
        assert_eq!(
            stated_times(&w, b.owns).await,
            [(
                StatementKind::Correction,
                ValidTime::since_bound(month(2023, 6))
            )],
            "erase: {erase}"
        );
    }
}

#[tokio::test]
async fn a_correction_clipped_to_both_bounds_of_a_version_borrows_both() {
    for erase in [true, false] {
        let w = World::new().await;
        let b = owned_since(&w, ValidTime::between(at(2024, 1, 1), at(2024, 6, 1))).await;
        let (_, listed) = corrected(&w, &b, ("2023-06", "month"), ("2025-01", "month")).await;

        let clipped = ValidTime {
            from: instant(2024, 1, 1),
            to: instant(2024, 6, 1),
        };
        assert_eq!(listed, [clipped], "erase: {erase}");

        undo(&w, b.old, erase).await;

        // What the new Edge's Episode stated is left.
        let own = ValidTime {
            from: month(2023, 6),
            to: month(2025, 1),
        };
        assert_eq!(
            stated_times(&w, b.owns).await,
            [(StatementKind::Correction, own)],
            "erase: {erase}"
        );
    }
}

/// Jo's Edge also held in 2020 and in 2026, as an older Episode stated. Once
/// the Episode of the corrected Version is gone, the Correction covers what
/// its own Episode stated and no more: from June 2023 to January 2025, so both
/// periods stay. Where that Episode states no end, the Correction has none,
/// and it replaces the later period (ADR-0058).
#[tokio::test]
async fn a_correction_left_without_its_suppliers_covers_only_what_its_episode_stated() {
    for (to, later_stays) in [(("2025-01", "month"), true), (UNSTATED, false)] {
        for erase in [true, false] {
            let w = World::new().await;
            let b = owned_since(&w, ValidTime::between(at(2024, 1, 1), at(2024, 6, 1))).await;
            let older = w.episode(at(2020, 1, 1), None).await;
            for y in [2020, 2026] {
                let year = ValidTime::between(at(y, 1, 1), at(y + 1, 1, 1));
                w.caller()
                    .write_edge(w.tenant, b.owns, &Patch::new(older, year, Map::new()))
                    .await
                    .unwrap();
            }
            corrected(&w, &b, ("2023-06", "month"), to).await;
            let held = async || {
                let mut held = vec![];
                for y in [2020, 2024, 2026] {
                    held.push(holds(&w, b.owns, at(y, 3, 1)).await);
                }
                held
            };
            assert_eq!(held().await, [true, false, true], "{to:?}, erase: {erase}");

            undo(&w, b.old, erase).await;

            assert_eq!(
                held().await,
                [true, false, later_stays],
                "{to:?}, erase: {erase}"
            );
        }
    }
}

#[tokio::test]
async fn a_correction_keeps_the_bounds_the_new_edges_episode_stated() {
    // Each case: the Version the Edge holds, what the new Edge states, and
    // the Correction, which the Erasure of the Version's Episode leaves as it
    // is.
    let cases: [(&str, ValidTime, Stated, Stated, ValidTime); 3] = [
        (
            "the new Edge states both bounds inside the Version",
            ValidTime::since(at(2023, 1, 1)),
            ("2024-03", "month"),
            ("2024-04", "month"),
            ValidTime {
                from: month(2024, 3),
                to: month(2024, 4),
            },
        ),
        (
            "both start together, so the start is the new Edge's",
            ValidTime::since(at(2024, 3, 1)),
            ("2024-03", "month"),
            UNSTATED,
            ValidTime::since_bound(month(2024, 3)),
        ),
        (
            "both end together, so the end is the new Edge's",
            ValidTime::between(at(2023, 1, 1), at(2024, 6, 1)),
            ("2024-03", "month"),
            ("2024-06", "month"),
            ValidTime {
                from: month(2024, 3),
                to: month(2024, 6),
            },
        ),
    ];
    for (case, candidate, from, to, expected) in cases {
        for erase in [true, false] {
            let w = World::new().await;
            let b = owned_since(&w, candidate).await;
            let (_, listed) = corrected(&w, &b, from, to).await;
            assert_eq!(listed, [expected], "{case}, erase: {erase}");

            undo(&w, b.old, erase).await;

            assert_eq!(
                stated_times(&w, b.owns).await,
                [(StatementKind::Correction, expected)],
                "{case}, erase: {erase}"
            );
        }
    }
}

#[tokio::test]
async fn a_correction_clipped_to_a_version_with_no_end_borrows_no_end() {
    for erase in [true, false] {
        let w = World::new().await;
        let b = owned_since(&w, ValidTime::since(at(2023, 1, 1))).await;
        let (_, listed) = corrected(&w, &b, ("2024-03", "month"), UNSTATED).await;
        let expected = ValidTime::since_bound(month(2024, 3));
        assert_eq!(listed, [expected], "erase: {erase}");

        undo(&w, b.old, erase).await;

        assert_eq!(
            stated_times(&w, b.owns).await,
            [(StatementKind::Correction, expected)],
            "erase: {erase}"
        );
    }
}

#[tokio::test]
async fn a_correction_clipped_to_a_bound_two_episodes_stated_keeps_it_while_either_remains() {
    let w = World::new().await;
    let b = owned_since(&w, ValidTime::between(at(2023, 1, 1), at(2024, 6, 1))).await;
    // A second Episode states the same end of Jo's Edge: it repeats the Edge.
    let second = run(
        &w,
        &restating(("2023", "year"), ("2024-06", "month")),
        &defaults(),
        "Jo owns Acme until June 2024.",
    )
    .await
    .episode;
    let mut script = Script::new("contradicts_and_wrong");
    script.valid_from = ("2024-03", "month");
    run(&w, &script.arc(), &defaults(), "Sam owns Acme.").await;
    // The instant the Correction ends at, in whatever precision it lists.
    let ends = async |w: &World| match stated_times(w, b.owns).await.last().unwrap().1.to {
        Bound::At(at) | Bound::Period { at, .. } => Some(at),
        _ => None,
    };
    assert_eq!(ends(&w).await, Some(at(2024, 6, 1)));

    w.erase(b.old).await;
    assert_eq!(
        ends(&w).await,
        Some(at(2024, 6, 1)),
        "the second Episode states it too"
    );

    w.erase(second).await;
    assert_eq!(ends(&w).await, None, "no Episode states it now");
}

/// Jo owns Acme from 2024, as Episode `m` stated, and Kim owns Acme from 2022,
/// as `c` stated. Sam owned Acme from June 2023: older than Jo's Edge, so it
/// ends where that Version starts, and it contradicts Kim's Edge as wrong,
/// over the time they share. `to` is the end Sam's Episode states, and
/// `kims_end` the end of Kim's Edge.
async fn an_older_edge_that_corrects_another(
    w: &World,
    to: Stated,
    kims_end: Bound,
) -> (EpisodeId, EdgeId, gnomon::pipeline::AddEpisodeResult) {
    let nodes = w.episode(at(2022, 1, 1), None).await;
    let account = |name| {
        w.node(
            "account",
            nodes,
            ValidTime::UNKNOWN,
            json!({ "name": name }),
        )
    };
    let (jo, kim) = (account("Jo").await, account("Kim").await);
    let acme = w
        .node(
            "company",
            nodes,
            ValidTime::UNKNOWN,
            json!({ "name": "Acme" }),
        )
        .await;
    let m = w.episode(at(2023, 1, 1), None).await;
    let c = w.episode(at(2023, 1, 1), None).await;
    w.edge(jo, acme, m, ValidTime::since_bound(year(2024)), json!({}))
        .await;
    let kims = w
        .edge(
            kim,
            acme,
            c,
            ValidTime {
                from: instant(2022, 1, 1),
                to: kims_end,
            },
            json!({}),
        )
        .await;
    let mut script = Script::new("unrelated");
    script.valid_from = ("2023-06", "month");
    script.valid_to = to;
    script.labels_for = vec![
        ("Jo", "contradicts_and_ended"),
        ("Kim", "contradicts_and_wrong"),
    ];
    let result = run(
        w,
        &script.arc(),
        &defaults(),
        "Sam owned Acme from June 2023.",
    )
    .await;
    (m, kims, result)
}

/// A Correction reads the end its new Edge was given (#625): where the new
/// Edge ends at the start of another Edge's Version, the Correction ends
/// there too, and that end is borrowed from the Episode that stated it. A
/// later end the new Edge's Episode stated is the Correction's own under it.
/// The same holds when the corrected Version has an end of its own, which is
/// always later than the borrowed one.
#[tokio::test]
async fn a_correction_clipped_to_an_end_the_new_edge_borrowed_borrows_it_too() {
    for (erase, to, own_end, kims_end) in [
        (true, UNSTATED, Bound::Unknown, Bound::Unknown),
        (false, UNSTATED, Bound::Unknown, Bound::Unknown),
        (true, ("2025-01", "month"), month(2025, 1), Bound::Unknown),
        (false, ("2025-01", "month"), month(2025, 1), Bound::Unknown),
        (true, UNSTATED, Bound::Unknown, instant(2024, 9, 1)),
        (false, UNSTATED, Bound::Unknown, instant(2024, 9, 1)),
    ] {
        let w = World::new().await;
        let (m, kims, result) = an_older_edge_that_corrects_another(&w, to, kims_end).await;
        let older = written(&result).edges[0].0;
        assert_eq!(
            stated_times(&w, kims).await,
            [(
                StatementKind::Correction,
                ValidTime {
                    from: month(2023, 6),
                    to: year(2024)
                }
            )],
            "erase: {erase}, Kim's Edge ends at {kims_end:?}"
        );

        undo(&w, m, erase).await;

        // No Episode states that end now. The new Edge has none, and the
        // Correction has what the new Edge's Episode stated.
        assert_eq!(
            valid_time_at(&w, older, at(2023, 7, 1)).await.to,
            Bound::Unknown,
            "erase: {erase}, Kim's Edge ends at {kims_end:?}"
        );
        assert_eq!(
            stated_times(&w, kims).await,
            [(
                StatementKind::Correction,
                ValidTime {
                    from: month(2023, 6),
                    to: own_end
                }
            )],
            "erase: {erase}, Kim's Edge ends at {kims_end:?}"
        );
    }
}
