//! An Episode's Passages and their words (#682, ADR-0061): the transaction
//! that stores an Episode writes them. No Operation reads them yet, so these
//! tests record through the Rust core's Store API and read the tables as a
//! caller role, under row-level security, against real Postgres.

#![allow(clippy::unwrap_used)]

mod support;

use gnomon::{AsOf, EpisodeId, NewEpisode, Scope, ValidTime};
use serde_json::json;
use support::branches;
use support::erasure::{SCOPE, World, assert_search_counts_match_the_token_rows, at};
use tokio_postgres::GenericClient;
use tokio_postgres::types::Type;

fn saying(w: &World, content: &str) -> NewEpisode {
    NewEpisode {
        tenant: Some(w.tenant),
        ..NewEpisode::new(Scope::new(SCOPE), content, at(2026, 3, 1))
    }
}

async fn record(w: &World, episode: &NewEpisode) -> EpisodeId {
    w.caller().record_episode(episode).await.unwrap()
}

#[derive(Debug, PartialEq)]
struct Passage {
    ordinal: i32,
    starts_at: i32,
    content: String,
    words: i32,
}

/// The Passages of `episode` the client's role can read, in order.
async fn passages(client: &impl GenericClient, episode: EpisodeId) -> Vec<Passage> {
    client
        .query_typed(
            "select ordinal, starts_at, content, words from gnomon.passage
             where episode_id = $1 order by ordinal",
            &[(&episode.0, Type::UUID)],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| Passage {
            ordinal: r.get(0),
            starts_at: r.get(1),
            content: r.get(2),
            words: r.get(3),
        })
        .collect()
}

/// The words of one Passage with their counts, in order of word, each with
/// the Passage's length as its row holds it.
async fn words(
    client: &impl GenericClient,
    episode: EpisodeId,
    ordinal: i32,
) -> Vec<(String, i32, i32)> {
    client
        .query_typed(
            "select token, tf, dl from gnomon.passage_token
             where episode_id = $1 and ordinal = $2 order by token collate \"C\"",
            &[(&episode.0, Type::UUID), (&ordinal, Type::INT4)],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get(1), r.get(2)))
        .collect()
}

fn word(token: &str, tf: i32, dl: i32) -> (String, i32, i32) {
    (token.into(), tf, dl)
}

#[tokio::test]
async fn a_short_episode_is_one_passage_that_holds_its_words_and_its_speakers() {
    let w = World::new().await;

    let id = record(
        &w,
        &NewEpisode {
            speaker: Some("Priya Raman".into()),
            ..saying(&w, "Berlin, Berlin! I moved.")
        },
    )
    .await;

    let mut client = w.db.login().await;
    let tx = w.raw(&mut client).await;
    assert_eq!(
        passages(&tx, id).await,
        [Passage {
            ordinal: 0,
            starts_at: 0,
            content: "Berlin, Berlin! I moved.".into(),
            words: 6,
        }]
    );
    assert_eq!(
        words(&tx, id, 0).await,
        [
            word("berlin", 2, 6),
            word("i", 1, 6),
            word("moved", 1, 6),
            word("priya", 1, 6),
            word("raman", 1, 6),
        ]
    );
}

/// Records `content` and checks that its Passages have these lengths in
/// characters, follow each other from the start and, joined, are the content.
async fn assert_cut(w: &World, what: &str, content: &str, lengths: &[usize]) {
    let id = record(w, &saying(w, content)).await;
    let mut client = w.db.login().await;
    let tx = w.raw(&mut client).await;
    let found = passages(&tx, id).await;
    let cut: Vec<usize> = found.iter().map(|p| p.content.chars().count()).collect();
    assert_eq!(cut, lengths, "{what}");
    let mut starts_at = 0;
    for (ordinal, passage) in found.iter().enumerate() {
        assert_eq!(passage.ordinal, ordinal as i32, "{what}");
        assert_eq!(passage.starts_at, starts_at, "{what}");
        starts_at += passage.content.chars().count() as i32;
    }
    let joined: String = found.iter().map(|p| p.content.as_str()).collect();
    assert_eq!(joined, content, "{what}");
}

fn run(letter: &str, times: usize) -> String {
    letter.repeat(times)
}

#[tokio::test]
async fn content_of_more_than_1500_characters_is_cut_into_passages() {
    let w = World::new().await;

    assert_cut(&w, "no content", "", &[0]).await;
    assert_cut(&w, "1,500 characters", &run("a", 1500), &[1500]).await;
    assert_cut(&w, "one more", &run("a", 1501), &[1500, 1]).await;
    // Characters, not bytes: each of these is two or three bytes.
    assert_cut(&w, "two bytes each", &run("é", 3100), &[1500, 1500, 100]).await;
    assert_cut(&w, "three bytes each", &run("語", 1501), &[1500, 1]).await;
}

#[tokio::test]
async fn a_passage_ends_after_a_line_break_before_a_sentence_end_or_a_space() {
    let w = World::new().await;
    let (a, b) = (run("a", 999), run("b", 299));
    let (c, d) = (run("c", 98), run("d", 400));

    assert_cut(
        &w,
        "a line break",
        &format!("{a}\n{b}. {c} {d}"),
        &[1000, 800],
    )
    .await;
}

#[tokio::test]
async fn with_no_line_break_a_passage_ends_after_a_sentence_end() {
    let w = World::new().await;
    let (a, b, c) = (run("a", 999), run("b", 299), run("c", 500));

    for end in [".", "!", "?"] {
        assert_cut(&w, end, &format!("{a}{end} {b} {c}"), &[1001, 800]).await;
    }
    let (a, b, c) = (run("あ", 999), run("い", 299), run("う", 400));
    for end in ["。", "！", "？"] {
        assert_cut(&w, end, &format!("{a}{end}{b} {c}"), &[1000, 700]).await;
    }
    // A full stop inside a number ends no sentence.
    let content = format!("{} {}.{}", run("a", 999), run("1", 200), run("4", 400));
    assert_cut(&w, "a number", &content, &[1000, 601]).await;
}

#[tokio::test]
async fn with_no_sentence_end_a_passage_ends_after_a_space() {
    let w = World::new().await;
    let (a, b, c) = (run("a", 999), run("b", 400), run("c", 300));

    assert_cut(&w, "a space", &format!("{a} {b} {c}"), &[1401, 300]).await;
    assert_cut(&w, "a tab", &format!("{a}\t{b}\t{c}"), &[1401, 300]).await;
}

#[tokio::test]
async fn a_passage_is_cut_after_a_break_only_where_that_makes_it_750_long() {
    let w = World::new().await;
    let tail = run("b", 1000);

    let content = format!("{}\n{tail}", run("a", 749));
    assert_cut(&w, "a break at 750", &content, &[750, 1000]).await;
    let content = format!("{}\n{tail}", run("a", 748));
    assert_cut(&w, "a break at 749", &content, &[1500, 249]).await;
    // A line break too early is passed over for a later space.
    let content = format!("{}\n{} {}", run("a", 700), run("b", 299), run("c", 600));
    assert_cut(&w, "an early line break", &content, &[1001, 600]).await;
    let content = format!("{}\n{tail}", run("a", 1499));
    assert_cut(&w, "a break at 1,500", &content, &[1500, 1000]).await;
    let content = format!("{}\n{tail}", run("a", 1500));
    assert_cut(&w, "a break at 1,501", &content, &[1500, 1001]).await;
}

#[tokio::test]
async fn each_passage_holds_its_own_words_and_the_speakers() {
    let w = World::new().await;
    let content = format!("{}omega", "alpha ".repeat(250));

    let id = record(
        &w,
        &NewEpisode {
            speaker: Some("Priya".into()),
            ..saying(&w, &content)
        },
    )
    .await;

    let mut client = w.db.login().await;
    let tx = w.raw(&mut client).await;
    let found = passages(&tx, id).await;
    assert_eq!(
        found
            .iter()
            .map(|p| (p.starts_at, p.words))
            .collect::<Vec<_>>(),
        [(0, 251), (1500, 2)]
    );
    assert_eq!(
        words(&tx, id, 0).await,
        [word("alpha", 250, 251), word("priya", 1, 251)]
    );
    assert_eq!(
        words(&tx, id, 1).await,
        [word("omega", 1, 2), word("priya", 1, 2)]
    );
}

/// The BM25 counts of the client's Scopes, of Passages or of the other
/// searched texts: each word with how many hold it, in order of word, and how
/// many hold a word and how many words they hold.
async fn counts(client: &impl GenericClient, passage: bool) -> (Vec<(String, i64)>, (i64, i64)) {
    let words = client
        .query_typed(
            "select token, versions from gnomon.search_token_frequency
             where passage = $1 order by token collate \"C\"",
            &[(&passage, Type::BOOL)],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();
    let totals = client
        .query_typed(
            "select coalesce(sum(versions), 0)::bigint, coalesce(sum(words), 0)::bigint
             from gnomon.search_scope_length where passage = $1",
            &[(&passage, Type::BOOL)],
        )
        .await
        .unwrap();
    (words, (totals[0].get(0), totals[0].get(1)))
}

fn counted(words: &[(&str, i64)]) -> Vec<(String, i64)> {
    words.iter().map(|(w, n)| ((*w).into(), *n)).collect()
}

#[tokio::test]
async fn passages_have_bm25_counts_of_their_own() {
    let w = World::new().await;

    record(&w, &saying(&w, "alpha beta")).await;
    record(&w, &saying(&w, "alpha alpha gamma")).await;

    let mut client = w.db.login().await;
    let tx = w.raw(&mut client).await;
    assert_eq!(
        counts(&tx, true).await,
        (counted(&[("alpha", 2), ("beta", 1), ("gamma", 1)]), (2, 5))
    );
    assert_eq!(counts(&tx, false).await, (vec![], (0, 0)));
}

#[tokio::test]
async fn an_episode_changes_no_score_of_a_version() {
    let w = World::new().await;
    let e = record(&w, &saying(&w, "the first")).await;
    let ada = json!({ "name": "Ada Lovelace" });
    w.node("account", e, ValidTime::UNKNOWN, ada).await;
    w.node("account", e, ValidTime::UNKNOWN, json!({ "name": "Grace" }))
        .await;
    let found = async || {
        let as_of = AsOf::current(at(2026, 6, 1));
        let search = branches::full_text(&w.caller(), w.tenant, "ada", as_of, 10)
            .await
            .unwrap();
        let mut client = w.db.login().await;
        let tx = w.raw(&mut client).await;
        let resolution: Vec<String> = tx
            .query_typed(
                "select r::text from gnomon.resolve_full_text($1, 'ada', null, 10) r",
                &[(&w.tenant.0, Type::UUID)],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect();
        (search, resolution)
    };
    let before = found().await;
    assert_eq!((before.0.len(), before.1.len()), (1, 1));

    for _ in 0..3 {
        record(&w, &saying(&w, "Ada, Ada and Ada said so")).await;
    }

    assert_eq!(found().await, before);
}

/// The rows of `episode` in the Passage tables, read past row-level security:
/// its Passages and their words.
async fn rows(w: &World, episode: EpisodeId) -> (i64, i64) {
    let row =
        w.db.admin()
            .await
            .query_typed(
                "select (select count(*) from gnomon.passage where episode_id = $1),
                    (select count(*) from gnomon.passage_token where episode_id = $1)",
                &[(&episode.0, Type::UUID)],
            )
            .await
            .unwrap();
    (row[0].get(0), row[0].get(1))
}

/// An Episode of two Passages that shares the word `alpha` with another that
/// stays.
async fn two_episodes(w: &World) -> (EpisodeId, EpisodeId) {
    let long = format!("{}omega", "alpha ".repeat(250));
    let going = record(w, &saying(w, &long)).await;
    let staying = record(w, &saying(w, "alpha beta")).await;
    assert_eq!(rows(w, going).await, (2, 2));
    (going, staying)
}

#[tokio::test]
async fn erasing_an_episode_removes_its_passages_their_words_and_their_counts() {
    let w = World::new().await;
    let (going, staying) = two_episodes(&w).await;

    w.caller().erase_episode(w.tenant, going).await.unwrap();

    assert_eq!(rows(&w, going).await, (0, 0));
    assert_eq!(rows(&w, staying).await, (1, 2));
    let mut client = w.db.login().await;
    let tx = w.raw(&mut client).await;
    assert_eq!(
        counts(&tx, true).await,
        (counted(&[("alpha", 1), ("beta", 1)]), (1, 2))
    );
    assert_search_counts_match_the_token_rows(&w.db.admin().await).await;
}

#[tokio::test]
async fn erasing_a_scope_removes_the_passages_of_every_episode() {
    let w = World::new().await;
    let (first, second) = two_episodes(&w).await;

    w.caller()
        .erase_scope(w.tenant, &Scope::new(SCOPE))
        .await
        .unwrap();

    assert_eq!(rows(&w, first).await, (0, 0));
    assert_eq!(rows(&w, second).await, (0, 0));
    let mut client = w.db.login().await;
    let tx = w.raw(&mut client).await;
    assert_eq!(counts(&tx, true).await, (vec![], (0, 0)));
    assert_search_counts_match_the_token_rows(&w.db.admin().await).await;
}

#[tokio::test]
async fn retracting_an_episode_keeps_its_passages() {
    let w = World::new().await;
    let id = record(&w, &saying(&w, "alpha beta")).await;

    w.caller().retract_episode(w.tenant, id).await.unwrap();

    assert_eq!(rows(&w, id).await, (1, 2));
}

#[tokio::test]
async fn the_passages_are_written_in_the_transaction_that_stores_the_episode() {
    let w = World::new().await;
    let mut client = w.db.login().await;
    let tx = w.raw(&mut client).await;

    // A direct SQL call, read before anything commits.
    let id = EpisodeId(
        tx.query_typed(
            "select gnomon.record_episode($1, $2, 'alpha beta', now(), null)",
            &[(&w.tenant.0, Type::UUID), (&SCOPE, Type::TEXT)],
        )
        .await
        .unwrap()[0]
            .get(0),
    );
    assert_eq!(passages(&tx, id).await.len(), 1);
    assert_eq!(
        words(&tx, id, 0).await,
        [word("alpha", 1, 2), word("beta", 1, 2)]
    );

    tx.rollback().await.unwrap();
    assert_eq!(rows(&w, id).await, (0, 0));
}

#[tokio::test]
async fn only_the_first_256_characters_of_a_speakers_name_are_words() {
    let w = World::new().await;
    // 256 characters end after `early`.
    let speaker = format!("{} early late", run("x", 250));

    let id = record(
        &w,
        &NewEpisode {
            speaker: Some(speaker),
            ..saying(&w, "hello")
        },
    )
    .await;

    let mut client = w.db.login().await;
    let tx = w.raw(&mut client).await;
    let found: Vec<String> = words(&tx, id, 0).await.into_iter().map(|w| w.0).collect();
    assert_eq!(found, ["early".to_owned(), "hello".into(), run("x", 250)]);
}

/// `characters` Cyrillic letters in no pattern, two bytes each, which an
/// index entry cannot compress.
fn letters(characters: u32, seed: u32) -> String {
    let mut state = seed;
    (0..characters)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            char::from_u32('а' as u32 + (state >> 16) % 32).unwrap()
        })
        .collect()
}

#[tokio::test]
async fn a_word_of_more_than_512_bytes_is_not_indexed() {
    let w = World::new().await;
    // The longest Scope, and words of 512, 514 and 2,000 bytes. The last with
    // that Scope is more than a B-tree entry holds.
    let scope = Scope::new(letters(512, 7));
    let (kept, over, long) = (letters(256, 1), letters(257, 2), letters(1000, 3));

    let id = w
        .store
        .as_worker(w.tenant, scope.clone(), None)
        .record_episode(&NewEpisode {
            tenant: Some(w.tenant),
            ..NewEpisode::new(scope, format!("short {kept} {over} {long}"), at(2026, 3, 1))
        })
        .await
        .unwrap();

    let admin = w.db.admin().await;
    assert_eq!(
        words(&admin, id, 0).await,
        [word("short", 1, 2), word(&kept, 1, 2)]
    );
    assert_eq!(passages(&admin, id).await[0].words, 2);
}

/// What the full-text branch and Resolution's full-text half give the client
/// for `ada`, each row with its score.
async fn ranked(client: &impl GenericClient, w: &World) -> Vec<String> {
    let mut found = Vec::new();
    for sql in [
        "select r::text from gnomon.search_full_text($1, 'ada', now(), null, 10) r",
        "select r::text from gnomon.resolve_full_text($1, 'ada', null, 10) r",
    ] {
        let rows = client
            .query_typed(sql, &[(&w.tenant.0, Type::UUID)])
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "{sql}");
        found.push(rows[0].get(0));
    }
    found
}

#[tokio::test]
async fn an_episode_not_yet_committed_changes_no_score_of_a_version() {
    let w = World::new().await;
    let e = record(&w, &saying(&w, "the first")).await;
    for name in ["Ada Lovelace", "Grace"] {
        w.node("account", e, ValidTime::UNKNOWN, json!({ "name": name }))
            .await;
    }
    let mut client = w.db.login().await;
    let tx = w.raw(&mut client).await;
    let before = ranked(&tx, &w).await;

    // Its count changes are still the transaction's own.
    for _ in 0..3 {
        tx.query_typed(
            "select gnomon.record_episode($1, $2, 'Ada, Ada and Ada said so', now(), null)",
            &[(&w.tenant.0, Type::UUID), (&SCOPE, Type::TEXT)],
        )
        .await
        .unwrap();
    }

    assert_eq!(ranked(&tx, &w).await, before);
}

#[tokio::test]
async fn a_word_of_a_version_and_of_an_episode_is_counted_apart() {
    let w = World::new().await;
    let e = record(&w, &saying(&w, "source")).await;
    let node = w
        .node(
            "account",
            e,
            ValidTime::UNKNOWN,
            json!({ "name": "alpha beta" }),
        )
        .await;
    w.node("account", e, ValidTime::UNKNOWN, json!({ "name": "alpha" }))
        .await;
    let first = record(&w, &saying(&w, "alpha beta gamma")).await;
    record(&w, &saying(&w, "alpha")).await;
    record(&w, &saying(&w, "alpha")).await;
    let admin = w.db.admin().await;
    assert_search_counts_match_the_token_rows(&admin).await;
    let mut client = w.db.login().await;
    let tx = w.raw(&mut client).await;
    let versions = counts(&tx, false).await;
    assert_eq!(versions, (counted(&[("alpha", 2), ("beta", 1)]), (2, 3)));
    assert_eq!(
        counts(&tx, true).await,
        (
            counted(&[("alpha", 3), ("beta", 1), ("gamma", 1), ("source", 1)]),
            (4, 6)
        )
    );
    tx.rollback().await.unwrap();

    // Counts of Passages fall, one of a word that the Versions count too, and
    // two reach zero.
    w.caller().erase_episode(w.tenant, first).await.unwrap();

    assert_search_counts_match_the_token_rows(&admin).await;
    let tx = w.raw(&mut client).await;
    assert_eq!(counts(&tx, false).await, versions);
    assert_eq!(
        counts(&tx, true).await,
        (counted(&[("alpha", 2), ("source", 1)]), (3, 3))
    );
    tx.rollback().await.unwrap();

    // And then those of a Version, whose word the Passages count too.
    w.caller().erase_node(w.tenant, node).await.unwrap();

    assert_search_counts_match_the_token_rows(&admin).await;
    let tx = w.raw(&mut client).await;
    assert_eq!(counts(&tx, false).await, (counted(&[("alpha", 1)]), (1, 1)));
    assert_eq!(
        counts(&tx, true).await,
        (counted(&[("alpha", 2), ("source", 1)]), (3, 3))
    );
}

#[tokio::test]
async fn one_statement_that_stores_several_episodes_gives_each_its_own_passages() {
    let w = World::new().await;
    let mut admin = w.db.admin().await;
    let tx = admin.transaction().await.unwrap();
    // As the writer, with the caller's claims: what a later migration file
    // that copies Episodes would do.
    tx.batch_execute("set local role gnomon_writer")
        .await
        .unwrap();
    tx.query_typed(
        "select set_config('request.jwt.claims', $1, true)",
        &[(&w.claims(), Type::TEXT)],
    )
    .await
    .unwrap();
    let long = format!("{}omega", "alpha ".repeat(250));

    let ids: Vec<EpisodeId> = tx
        .query_typed(
            "insert into gnomon.episode (tenant_id, scope, id, content, reference_time)
             values ($1, $2, gnomon.uuid_v7(), 'beta', now()),
                    ($1, $2, gnomon.uuid_v7(), $3, now())
             returning id",
            &[
                (&w.tenant.0, Type::UUID),
                (&SCOPE, Type::TEXT),
                (&long, Type::TEXT),
            ],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| EpisodeId(r.get(0)))
        .collect();
    tx.commit().await.unwrap();

    assert_eq!(rows(&w, ids[0]).await, (1, 1));
    assert_eq!(rows(&w, ids[1]).await, (2, 2));
    let found = passages(&admin, ids[1]).await;
    assert_eq!(found.iter().map(|p| p.words).collect::<Vec<_>>(), [250, 1]);
    assert_search_counts_match_the_token_rows(&admin).await;
}

#[tokio::test]
async fn a_caller_finds_the_passages_that_hold_a_word_by_key() {
    // ADR-0010 and ADR-0061: under row-level security only a leakproof
    // condition can be an index condition, so the word is matched by equality
    // on a key that starts with the Tenant and the Scope. 100 Episodes hold
    // 10,000 words, and each query word is in one of them.
    let w = World::new().await;
    let mut client = w.db.login().await;
    let tx = w.raw(&mut client).await;
    tx.query_typed(
        "select gnomon.record_episode($1, $2,
             (select string_agg('word' || (i * 100 + j), ' ') from generate_series(0, 99) j),
             now(), null)
         from generate_series(0, 99) i",
        &[(&w.tenant.0, Type::UUID), (&SCOPE, Type::TEXT)],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    support::texts::vacuum_until_clean(&w.db, "gnomon.passage_token").await;

    for setting in support::texts::PLAN_SETTINGS {
        let tx = w.raw(&mut client).await;
        tx.batch_execute(setting).await.unwrap();
        let before = support::texts::reads(&tx, "gnomon.passage_token").await;
        let found: i64 = tx
            .query_typed(
                "select count(*) from gnomon.passage_token
                 where tenant_id = $1 and scope = $2 and token in ('word17', 'word4242')",
                &[(&w.tenant.0, Type::UUID), (&SCOPE, Type::TEXT)],
            )
            .await
            .unwrap()[0]
            .get(0);
        let r = support::texts::reads(&tx, "gnomon.passage_token").await - before;
        tx.rollback().await.unwrap();
        assert_eq!(found, 2, "with {setting:?}");
        assert!(
            r.sequential_scans == 0 && r.index_entries == 2,
            "with {setting:?}, the caller read gnomon.passage_token by {r:?}, where the two \
             words' entries, read by key, are the plan"
        );
    }
}
