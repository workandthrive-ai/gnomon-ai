//! The scripted model every runner's Pipeline uses, so a case that asserts
//! graph content gets the same graph on every surface.
//!
//! The script reads names in square brackets: an Episode whose content is
//! `[Ada] met [Babbage] and [Lovelace].` mentions three Nodes, named `Ada`,
//! `Babbage` and `Lovelace`, of the first Node Kind the request offers. The
//! first Node mentioned gets an Edge to each of the others, of the first
//! Edge Kind offered. Content with no brackets mentions nothing, so such an
//! Episode writes no Node.
//!
//! A name in braces, as in `{Ada}`, is no Node of its own Episode. It is
//! mentioned by an Episode that reads that one as background, after the
//! Episode's own names. A response does not say what background was read, so
//! this is how a case sees it: a Search finds the Node only when it was.
//!
//! The name `I`, as in `[I]` or `{I}`, is the Speaker the request gives for
//! the Episode that says it, and stays `I` when the request gives none. So a
//! Search for a Speaker's name shows whom the model was told said what.
//!
//! Content with the words `fails once` fails the first attempt at its graph
//! stage: the reply that lists its mentions fits no schema, and neither does
//! the repair. The attempt after that is answered.
//!
//! Content with the words `always fails` fails every attempt at its graph
//! stage in the same way. A case that leaves a failed stage waiting for its
//! retry uses these words: `fails once` counts its replies over the whole
//! process, so such a case would not fail when a runner replays it.
//!
//! When a verb is asked for, it is the words between the first two names, or
//! [`VERB`] when there are none. An Edge has no Valid time unless the content
//! says `since` and a month, as in `since 2024-03`, which is then its start.
//! A content with the word `again` repeats the first Edge each statement is
//! offered, and otherwise none. A content with `no longer` ends whatever it
//! is compared with.
//!
//! Each Edge Version gets the Sentence [`SENTENCE`], which names no Node, so
//! a Search for a Node's name finds the Node alone. Every Node Summary and
//! Community Summary is [`SUMMARY`], which names no Node either. Every other
//! step gets the empty answer: no property value and no Resolution
//! judgement. A contradiction check labels every other pair `unrelated`. A
//! runner in another language reaches the same rules through
//! [`crate::endpoint::ScriptedEndpoint`].
//!
//! The embedder a case with `embedder` configures is scripted too: see
//! [`scripted_embedding`].

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

use serde::Deserialize;
use serde_json::{Value, json};

/// The length of the scripted embedder's vectors, the Store's default
/// embedding dimension.
pub const EMBEDDING_DIMENSIONS: usize = 1536;

/// A text holding this word makes the scripted embedder fail.
pub const EMBEDDER_OUTAGE: &str = "outage";

/// Words the scripted embedder takes to mean the same, so that two texts that
/// share no word can be near each other.
const SYNONYMS: [&[&str]; 2] = [&["car", "automobile"], &["doctor", "physician"]];

/// The scripted embedder's vector for `text`, of unit length, or `None` when
/// it fails: one direction for each word, and one for all the words of a group
/// of [`SYNONYMS`]. So texts that share a meaning are near, and texts that
/// share none are at right angles, but for a hash collision.
pub fn scripted_embedding(text: &str) -> Option<Vec<f32>> {
    let mut vector = vec![0.0_f32; EMBEDDING_DIMENSIONS];
    let words = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase);
    for word in words {
        if word == EMBEDDER_OUTAGE {
            return None;
        }
        let at = match SYNONYMS.iter().position(|g| g.contains(&word.as_str())) {
            Some(group) => group,
            None => {
                // FNV-1a, so every runner gets the same vectors.
                let hash = word.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
                    (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
                });
                SYNONYMS.len() + (hash % (EMBEDDING_DIMENSIONS - SYNONYMS.len()) as u64) as usize
            }
        };
        vector[at] += 1.0;
    }
    let length = vector.iter().map(|x| x * x).sum::<f32>().sqrt();
    if length == 0.0 {
        // A vector of length zero has no direction.
        vector[0] = 1.0;
    } else {
        vector.iter_mut().for_each(|x| *x /= length);
    }
    Some(vector)
}

/// The Sentence of every Edge Version.
pub const SENTENCE: &str = "The two are joined.";

/// The text of every Node Summary and Community Summary.
pub const SUMMARY: &str = "Known from the Episodes.";

/// The verb of an Edge whose Episode has no words between its names.
pub const VERB: &str = "knows";

/// How many replies in turn are for an Episode that says `fails once`: the two
/// of the attempt that fails, a reply and its repair, and the one after them.
const FAILS_ONCE_REPLIES: usize = 3;

/// How many times the mentions of each Episode that says `fails once` were
/// asked for, by its content. The count starts over after an attempt that is
/// answered, so one process can run a case on more than one surface.
static ASKED: Mutex<BTreeMap<String, usize>> = Mutex::new(BTreeMap::new());

/// Whether this request for the mentions of `content` is one to fail.
fn fails(content: &str) -> bool {
    if says(content, "always fails") {
        return true;
    }
    if !says(content, "fails once") {
        return false;
    }
    let mut asked = ASKED.lock().unwrap_or_else(PoisonError::into_inner);
    let count = asked.entry(content.to_owned()).or_default();
    *count += 1;
    !count.is_multiple_of(FAILS_ONCE_REPLIES)
}

/// The reply to one model request, from the request's JSON Schema and the
/// text of its user turn.
pub fn scripted_reply(schema: &Value, prompt: &str) -> Value {
    let properties = &schema["properties"];
    let has = |key: &str| properties.get(key).is_some();
    if has("mentions") {
        let content = episode_content(prompt);
        if fails(&content) {
            return json!({});
        }
        let kind = first_enum(&properties["mentions"]["items"]["properties"]["kind"]);
        let own = said_by(bracketed(&content), speaker(prompt));
        let earlier = background(prompt)
            .into_iter()
            .flat_map(|b| said_by(delimited(&b.content, '{', '}'), b.speaker));
        let mut names: Vec<String> = Vec::new();
        for name in own.into_iter().chain(earlier) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        let mentions: Vec<Value> = names
            .into_iter()
            .map(|name| json!({ "name": name, "kind": kind }))
            .collect();
        json!({ "mentions": mentions })
    } else if has("edges") {
        let kind = first_enum(&properties["edges"]["items"]["properties"]["kind"]);
        let nodes =
            json_after(prompt, "The Nodes:\n").map_or(0, |n| n.as_array().map_or(0, Vec::len));
        let content = episode_content(prompt);
        let unknown = json!({ "value": "", "precision": "unknown" });
        let from = since(&content).map_or_else(
            || unknown.clone(),
            |month| json!({ "value": month, "precision": "month" }),
        );
        let asks_verb = properties["edges"]["items"]["properties"]
            .get("verb")
            .is_some();
        let edges: Vec<Value> = (1..nodes)
            .map(|target| {
                let mut edge = json!({
                    "source": 0, "target": target, "kind": kind,
                    "valid_from": from, "valid_to": unknown
                });
                if asks_verb {
                    edge["verb"] = json!(verb(&content));
                }
                edge
            })
            .collect();
        json!({ "edges": edges })
    } else if has("repeats") {
        let statements = json_after(prompt, "The statements:\n").unwrap_or_default();
        let repeats: Vec<Value> = statements
            .as_array()
            .filter(|_| says(&episode_content(prompt), "again"))
            .into_iter()
            .flatten()
            .map(|s| json!({ "statement": s["statement"], "edge": s["edges"][0]["edge"] }))
            .collect();
        json!({ "repeats": repeats })
    } else if has("sentences") {
        let versions = json_after(prompt, "The Edge Versions, as JSON:\n")
            .and_then(|v| v.as_array().map(Vec::len))
            .unwrap_or(0);
        let sentences: Vec<Value> = (0..versions)
            .map(|index| json!({ "index": index, "sentence": SENTENCE }))
            .collect();
        json!({ "sentences": sentences })
    } else if has("summary") {
        json!({ "summary": SUMMARY })
    } else if has("labels") {
        let pairs = json_after(prompt, "The pairs:\n")
            .and_then(|p| p.as_array().map(Vec::len))
            .unwrap_or(0);
        let label = if says(&episode_content(prompt), "no longer") {
            "contradicts_and_ended"
        } else {
            "unrelated"
        };
        let labels: Vec<Value> = (0..pairs)
            .map(|pair| json!({ "pair": pair, "label": label }))
            .collect();
        json!({ "labels": labels })
    } else {
        let key = ["nodes", "judgements"]
            .into_iter()
            .find(|k| has(k))
            .unwrap_or_else(|| panic!("the scripted model has no answer for {schema}"));
        json!({ key: [] })
    }
}

fn first_enum(schema: &Value) -> Value {
    schema["enum"][0].clone()
}

/// The Episode's content: the JSON string on the line after the header the
/// Pipeline writes before it. Some steps write the header twice, so the last
/// one is read. The header ends a line, which no Episode's JSON string can.
fn episode_content(prompt: &str) -> String {
    prompt
        .rsplit_once("The Episode, as a JSON string:\n")
        .and_then(|(_, rest)| rest.lines().next())
        .and_then(|line| serde_json::from_str(line).ok())
        .unwrap_or_default()
}

fn json_after(prompt: &str, header: &str) -> Option<Value> {
    let (_, rest) = prompt.split_once(header)?;
    let mut values = serde_json::Deserializer::from_str(rest).into_iter::<Value>();
    values.next()?.ok()
}

/// The Speaker of the Episode: the JSON string on the line after the block the
/// Pipeline writes about it. The block's last words end a line, which no
/// Episode's JSON string can, so a content that holds them is not read.
fn speaker(prompt: &str) -> Option<String> {
    let (_, rest) = prompt.rsplit_once("by one of those words:\n")?;
    serde_json::from_str(rest.lines().next()?).ok()
}

/// One background Episode as the Pipeline writes it: its content alone, or
/// with its Speaker.
#[derive(Deserialize)]
#[serde(untagged)]
enum Written {
    Said { speaker: String, content: String },
    Unsaid(String),
}

struct Earlier {
    speaker: Option<String>,
    content: String,
}

/// The background Episodes: the JSON array on the line after the header the
/// Pipeline writes before it.
fn background(prompt: &str) -> Vec<Earlier> {
    json_after(prompt, "List and state nothing from them:\n")
        .and_then(|v| serde_json::from_value::<Vec<Written>>(v).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|w| match w {
            Written::Said { speaker, content } => Earlier {
                speaker: Some(speaker),
                content,
            },
            Written::Unsaid(content) => Earlier {
                speaker: None,
                content,
            },
        })
        .collect()
}

/// `names` with `I` as `speaker`, when there is one.
fn said_by(names: Vec<String>, speaker: Option<String>) -> Vec<String> {
    names
        .into_iter()
        .map(|name| match &speaker {
            Some(speaker) if name == "I" => speaker.clone(),
            _ => name,
        })
        .collect()
}

/// Each `[name]` in `text`, in order, each name once.
fn bracketed(text: &str) -> Vec<String> {
    delimited(text, '[', ']')
}

/// Each name between `open` and `close` in `text`, in order, each name once.
fn delimited(text: &str, open: char, close: char) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find(open) {
        let after = &rest[start + open.len_utf8()..];
        let Some(end) = after.find(close) else { break };
        let name = after[..end].trim().to_owned();
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
        rest = &after[end + close.len_utf8()..];
    }
    names
}

/// Whether `text` holds `words` as whole words, ignoring punctuation.
fn says(text: &str, words: &str) -> bool {
    let plain: Vec<&str> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    format!(" {} ", plain.join(" ")).contains(&format!(" {words} "))
}

/// The words between the first name in brackets and the second, spaced as
/// written, or [`VERB`] when there are none.
fn verb(content: &str) -> &str {
    content
        .split_once(']')
        .and_then(|(_, rest)| rest.split_once('['))
        .map(|(between, _)| between.trim())
        .filter(|between| !between.is_empty())
        .unwrap_or(VERB)
}

/// The month after the word `since`, as in `since 2024-03`.
fn since(content: &str) -> Option<&str> {
    let (_, rest) = content.split_once("since ")?;
    let month = rest.get(..7)?;
    let bytes = month.as_bytes();
    let digits = [0, 1, 2, 3, 5, 6];
    (bytes[4] == b'-' && digits.iter().all(|&i| bytes[i].is_ascii_digit())).then_some(month)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema(key: &str, kind: Option<&str>) -> Value {
        let mut item = json!({ "properties": {} });
        if let Some(kind) = kind {
            item["properties"]["kind"] = json!({ "enum": [kind, "other"] });
        }
        json!({ "properties": { key: { "items": item } } })
    }

    #[test]
    fn a_name_in_braces_is_mentioned_only_by_an_episode_that_reads_it_as_background() {
        let prompt = "Earlier Episodes, as a JSON array of strings. They are read-only \
                      background to understand what the Episode below refers to. List and state \
                      nothing from them:\n[\"{Ada} wrote.\",\"[Grace] wrote.\"]\n\n\
                      The Episode, as a JSON string:\n\"{Babbage} and [Lovelace].\"";
        assert_eq!(
            scripted_reply(&schema("mentions", Some("node")), prompt),
            json!({ "mentions": [
                { "name": "Lovelace", "kind": "node" },
                { "name": "Ada", "kind": "node" },
            ] })
        );
    }

    #[test]
    fn the_name_i_is_the_speaker_given_for_the_episode_that_says_it() {
        let prompt = "List and state nothing from them:\n[{\"speaker\":\"Ada\",\"content\":\"{I} \
                      wrote.\"},\"{I} too.\"]\n\nThe speaker of the Episode below ... by one of \
                      those words:\n\"Grace\"\n\nThe Episode, as a JSON string:\n\"[I] replied.\"";
        assert_eq!(
            scripted_reply(&schema("mentions", Some("node")), prompt),
            json!({ "mentions": [
                { "name": "Grace", "kind": "node" },
                { "name": "Ada", "kind": "node" },
                { "name": "I", "kind": "node" },
            ] })
        );
    }

    #[test]
    fn an_episode_that_fails_once_is_answered_after_a_reply_and_its_repair() {
        let prompt = "The Episode, as a JSON string:\n\"[Ada] wrote, and it fails once.\"";
        let schema = schema("mentions", Some("node"));
        let answer = json!({ "mentions": [{ "name": "Ada", "kind": "node" }] });
        for expected in [json!({}), json!({}), answer].iter().cycle().take(6) {
            assert_eq!(&scripted_reply(&schema, prompt), expected);
        }
    }

    #[test]
    fn an_episode_that_always_fails_is_never_answered() {
        let prompt = "The Episode, as a JSON string:\n\"[Bo] wrote, and it always fails.\"";
        let schema = schema("mentions", Some("node"));
        for _ in 0..6 {
            assert_eq!(scripted_reply(&schema, prompt), json!({}));
        }
    }

    #[test]
    fn bracketed_names_are_the_mentions_of_the_first_kind() {
        let prompt = "The Episode, as a JSON string:\n\"[Ada] met [Babbage] and [Ada].\"";
        assert_eq!(
            scripted_reply(&schema("mentions", Some("node")), prompt),
            json!({ "mentions": [
                { "name": "Ada", "kind": "node" },
                { "name": "Babbage", "kind": "node" }
            ] })
        );
    }

    #[test]
    fn content_without_brackets_mentions_nothing() {
        let prompt = "The Episode, as a JSON string:\n\"Jo reported a billing problem.\"";
        assert_eq!(
            scripted_reply(&schema("mentions", Some("node")), prompt),
            json!({ "mentions": [] })
        );
    }

    #[test]
    fn the_first_node_is_joined_to_each_other_node() {
        let prompt = "The Episode...\n\nThe Nodes:\n[{\"index\":0},{\"index\":1},{\"index\":2}]";
        let reply = scripted_reply(&schema("edges", Some("edge")), prompt);
        let pairs: Vec<(i64, i64)> = reply["edges"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| (e["source"].as_i64().unwrap(), e["target"].as_i64().unwrap()))
            .collect();
        assert_eq!(pairs, [(0, 1), (0, 2)]);
        assert_eq!(reply["edges"][0]["kind"], "edge");
        assert_eq!(reply["edges"][0]["valid_from"]["precision"], "unknown");
    }

    #[test]
    fn a_verb_is_the_words_between_the_first_two_names() {
        let mut asked = schema("edges", Some("edge"));
        asked["properties"]["edges"]["items"]["properties"]["verb"] = json!({});
        let reply = |content: &str| {
            let prompt = format!(
                "The Episode, as a JSON string:\n{}\n\nThe Nodes:\n[{{}},{{}}]",
                json!(content)
            );
            scripted_reply(&asked, &prompt)["edges"][0].clone()
        };
        assert_eq!(reply("[Ada] works at [Acme].")["verb"], "works at");
        assert_eq!(reply("[Ada][Acme]")["verb"], VERB);
        assert_eq!(
            reply("[Ada] met [Acme].")["valid_from"]["precision"],
            "unknown"
        );
        assert_eq!(
            reply("[Ada] met [Acme] since 2024-03.")["valid_from"],
            json!({ "value": "2024-03", "precision": "month" })
        );
    }

    #[test]
    fn only_an_episode_that_says_again_repeats_an_edge() {
        let prompt = |content: &str| {
            format!(
                "The Episode, as a JSON string:\n{}\n\nThe statements:\n{}",
                json!(content),
                json!([{ "statement": 0, "edges": [{ "edge": 3 }, { "edge": 4 }] }])
            )
        };
        let repeats = |content| scripted_reply(&schema("repeats", None), &prompt(content));
        assert_eq!(repeats("[A] hires [B]."), json!({ "repeats": [] }));
        assert_eq!(
            repeats("[A] hires [B] again."),
            json!({ "repeats": [{ "statement": 0, "edge": 3 }] })
        );
    }

    #[test]
    fn each_edge_version_gets_the_one_sentence() {
        let prompt = "The Edge Versions, as JSON:\n[{\"index\":0},{\"index\":1}]";
        assert_eq!(
            scripted_reply(&schema("sentences", None), prompt),
            json!({ "sentences": [
                { "index": 0, "sentence": SENTENCE },
                { "index": 1, "sentence": SENTENCE }
            ] })
        );
    }

    #[test]
    fn every_summary_is_the_one_summary() {
        assert_eq!(
            scripted_reply(&schema("summary", None), "x"),
            json!({ "summary": SUMMARY })
        );
    }

    #[test]
    fn every_other_step_is_answered_empty() {
        for key in ["nodes", "judgements"] {
            assert_eq!(scripted_reply(&schema(key, None), "x"), json!({ key: [] }));
        }
        let labels = scripted_reply(&schema("labels", None), "The pairs:\n[{}, {}]");
        assert_eq!(
            labels["labels"][1],
            json!({ "pair": 1, "label": "unrelated" })
        );
    }
}
