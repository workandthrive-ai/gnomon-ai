//! Episode Search bounds the work it spends on common words as the full-text
//! branch does (ADR-0010, #683): max-score pruning, which leaves BM25's
//! ranking unchanged, and the cutoff above M token rows, which does not. It is
//! compared with unpruned BM25, `support::bm25`, kept for tests only.

#![allow(clippy::unwrap_used)]

mod support;

use jiff::Timestamp;
use support::erasure::{SCOPE, World};
use support::vectors::Rng;
use tokio_postgres::Transaction;
use tokio_postgres::types::Type;
use uuid::Uuid;

/// A word of a vocabulary of 300, drawn with weight 1/rank: `v1`, the
/// commonest, is in about three texts of four of 8 words, and most words are
/// in a few texts.
fn zipf_word(rng: &mut Rng) -> String {
    const WORDS: usize = 300;
    let total: f64 = (1..=WORDS).map(|r| 1.0 / r as f64).sum();
    let mut u = rng.uniform() * total;
    for r in 1..=WORDS {
        u -= 1.0 / r as f64;
        if u <= 0.0 {
            return format!("v{r}");
        }
    }
    format!("v{WORDS}")
}

fn zipf_text(rng: &mut Rng, n: usize) -> String {
    let words: Vec<String> = (0..n).map(|_| zipf_word(rng)).collect();
    words.join(" ")
}

/// Records one Episode for each content and Conversation, in one transaction
/// of the Scope's worker, and returns their IDs in that order. Each has a
/// Reference time of its own day, in no order of recording.
async fn record_all(w: &World, episodes: &[(String, Option<&str>)]) -> Vec<Uuid> {
    let contents: Vec<&str> = episodes.iter().map(|(c, _)| c.as_str()).collect();
    let conversations: Vec<Option<&str>> = episodes.iter().map(|(_, c)| *c).collect();
    let mut client = w.db.login().await;
    let tx = w.raw(&mut client).await;
    let ids = tx
        .query_typed(
            "select gnomon.record_episode($1, $2, u.content,
                      timestamptz '2025-01-01' + (u.n % 97) * interval '1 day',
                      null, null, u.conversation)
             from unnest($3::text[], $4::text[]) with ordinality u(content, conversation, n)
             order by u.n",
            &[
                (&w.tenant.0, Type::UUID),
                (&SCOPE, Type::TEXT),
                (&contents, Type::TEXT_ARRAY),
                (&conversations, Type::TEXT_ARRAY),
            ],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    tx.commit().await.unwrap();
    ids
}

/// What a Search filters Episodes by.
#[derive(Debug, Clone, Copy, Default)]
struct Filter {
    known_at: Option<Timestamp>,
    only: Option<&'static str>,
    but: Option<&'static str>,
}

/// One ranked Episode: its ID, its best Passage, its BM25 score and its rank.
type Ranked = (Uuid, i32, f64, i64);

/// What the Store's Episode Search returns.
async fn searched(
    tx: &Transaction<'_>,
    w: &World,
    query: &str,
    filter: Filter,
    limit: i32,
) -> Vec<Ranked> {
    tx.query_typed(
        "select episode_id, ordinal, full_text_score, full_text_rank
         from gnomon.search_episodes_full_text($1, $2, $3, $4, $5, 1, $6) order by rank",
        &[
            (&w.tenant.0, Type::UUID),
            (&query, Type::TEXT),
            (&filter.known_at, Type::TIMESTAMPTZ),
            (&filter.only, Type::TEXT),
            (&filter.but, Type::TEXT),
            (&limit, Type::INT4),
        ],
    )
    .await
    .unwrap()
    .iter()
    .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3)))
    .collect()
}

/// What unpruned BM25 returns.
async fn unpruned(
    tx: &Transaction<'_>,
    w: &World,
    query: &str,
    filter: Filter,
    limit: i32,
) -> Vec<Ranked> {
    tx.query_typed(
        "select id, ordinal, score, rank
         from gnomon_test.search_episodes_unpruned($1, $2, $3, $4, $5, $6) order by rank",
        &[
            (&w.tenant.0, Type::UUID),
            (&query, Type::TEXT),
            (&filter.known_at, Type::TIMESTAMPTZ),
            (&filter.only, Type::TEXT),
            (&filter.but, Type::TEXT),
            (&limit, Type::INT4),
        ],
    )
    .await
    .unwrap()
    .iter()
    .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3)))
    .collect()
}

#[tokio::test]
async fn below_m_the_episodes_are_unpruned_bm25s_in_ids_passages_scores_and_order() {
    // 1,500 Episodes of 4 to 12 words of the vocabulary above, one in ten
    // long enough for a second Passage, in three Conversations or none. Every
    // fourth is retracted, and 300 more are recorded after `known_at`, so some
    // of the best Passages of a word belong to Episodes a read cannot see.
    // The token rows of any query stay under M, so only max-score prunes.
    let w = World::new().await;
    let mut rng = Rng::new(683);
    let mut episode = |i: usize| {
        let n = 4 + rng.below(9);
        let mut content = zipf_text(&mut rng, n);
        if i.is_multiple_of(10) {
            // A run too long to be a word, so that the content is cut.
            let n = 4 + rng.below(9);
            let second = zipf_text(&mut rng, n);
            content = format!(
                "{content} {}\n{second} {}",
                "x".repeat(1000),
                "y".repeat(600)
            );
        }
        let conversation = [Some("a"), Some("b"), Some("c"), None][i % 4];
        (content, conversation)
    };
    let first: Vec<_> = (0..1_500).map(&mut episode).collect();
    let later: Vec<_> = (0..300).map(&mut episode).collect();
    let ids = record_all(&w, &first).await;
    let mut admin = w.db.admin().await;
    support::bm25::install(&admin).await;
    let known_at: Timestamp = admin
        .query_typed("select max(recorded_at) from gnomon.episode", &[])
        .await
        .unwrap()[0]
        .get(0);
    record_all(&w, &later).await;
    admin.batch_execute("analyze").await.unwrap();
    let retracted: Vec<Uuid> = ids.iter().skip(1).step_by(4).copied().collect();
    let tx = admin.transaction().await.unwrap();
    tx.batch_execute("set local session_replication_role = replica")
        .await
        .unwrap();
    tx.execute_typed(
        "insert into gnomon.episode_retraction (tenant_id, scope, episode_id)
         select tenant_id, scope, id from gnomon.episode where id = any($1)",
        &[(&retracted, Type::UUID_ARRAY)],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let word =
        |rng: &mut Rng, from: usize, to: usize| format!("v{}", from + rng.below(to - from + 1));
    let mut queries = vec![];
    for _ in 0..8 {
        let r = &mut rng;
        let (rare, mid) = (word(r, 150, 300), word(r, 20, 60));
        let (c1, c2, c3) = (word(r, 1, 8), word(r, 1, 8), word(r, 1, 8));
        queries.extend([
            format!("{rare} {c1} {c2}"),
            format!("{mid} {c1}"),
            format!("{c1} {mid} {c2} {c3} {rare}"),
            format!("{c1} {c2} {c3}"),
            format!("{mid} {} {c1}", word(r, 20, 60)),
        ]);
    }
    let filters = [
        Filter::default(),
        Filter {
            known_at: Some(known_at),
            ..Filter::default()
        },
        Filter {
            only: Some("a"),
            ..Filter::default()
        },
        Filter {
            but: Some("a"),
            ..Filter::default()
        },
    ];

    let mut client = w.db.login().await;
    let tx = w.raw(&mut client).await;
    for query in &queries {
        for limit in [1, 10, 50] {
            for filter in filters {
                let expected = unpruned(&tx, &w, query, filter, limit).await;
                assert!(!expected.is_empty(), "{query:?} finds nothing");
                assert_eq!(
                    searched(&tx, &w, query, filter, limit).await,
                    expected,
                    "{query:?} at a limit of {limit}, {filter:?}"
                );
            }
        }
    }
}

/// A World whose Episodes are these many of each content, with unpruned BM25,
/// and the Scope's worker's connection to it.
async fn saying(contents: &[(usize, &str)]) -> (World, tokio_postgres::Client) {
    let w = World::new().await;
    let episodes: Vec<_> = contents
        .iter()
        .flat_map(|(n, content)| std::iter::repeat_n((content.to_string(), None), *n))
        .collect();
    record_all(&w, &episodes).await;
    support::bm25::install(&w.db.admin().await).await;
    let client = w.db.login().await;
    (w, client)
}

#[tokio::test]
async fn above_m_a_word_in_more_than_x_of_the_passages_is_left_out() {
    // 12,000 Passages: `c` is in all, `t` in 1,200, X of them and no more, and
    // `r` in 5. So every query below of two words or more reads more than M.
    let (w, mut client) = saying(&[(5, "r c"), (1_200, "c t"), (10_795, "c d")]).await;
    let tx = w.raw(&mut client).await;
    let none = Filter::default();

    // Fewer Episodes hold `r` or `t` than this limit, so max-score cannot
    // skip `c`, and it is left out. `t`, at X, is kept, so both rarer words
    // are scored.
    let got = searched(&tx, &w, "r t c", none, 1_300).await;
    assert_eq!(got.len(), 1_205);
    assert_eq!(got, unpruned(&tx, &w, "r t", none, 1_300).await);

    // `r` alone is kept, and only its 5 Episodes are found.
    let got = searched(&tx, &w, "r c", none, 10).await;
    assert_eq!(got.len(), 5, "only the Episodes that hold `r`: {got:?}");
    assert_eq!(got, unpruned(&tx, &w, "r", none, 10).await);

    // Both words are in more than X of the Passages: the rarer is kept.
    let got = searched(&tx, &w, "c d", none, 10).await;
    assert_eq!(got, unpruned(&tx, &w, "d", none, 10).await);

    // A query of one word is scored whole, however many rows it reads.
    let got = searched(&tx, &w, "c", none, 10).await;
    assert_eq!(got.len(), 10);
    assert_eq!(got, unpruned(&tx, &w, "c", none, 10).await);
}

#[tokio::test]
async fn the_cutoff_ignores_a_word_whose_only_episode_the_callers_transaction_erased() {
    // Both words are in more than X of the 12,001 Passages, so the cutoff
    // keeps the rarer, `d`. The query also says `zulu`, whose only Episode the
    // caller's own transaction has erased. Its count with that change is
    // zero, so it is no word of the query and changes nothing.
    let (w, mut client) = saying(&[(1, "c"), (12_000, "c d")]).await;
    let zulu = record_all(&w, &[("zulu".to_string(), None)]).await[0];
    let tx = w.raw(&mut client).await;
    tx.execute_typed(
        "select gnomon.erase_episode($1, $2)",
        &[(&w.tenant.0, Type::UUID), (&zulu, Type::UUID)],
    )
    .await
    .unwrap();
    let none = Filter::default();

    let got = searched(&tx, &w, "c d zulu", none, 10).await;

    assert_eq!(got.len(), 10);
    assert_eq!(got, unpruned(&tx, &w, "d", none, 10).await);
}

#[tokio::test]
async fn a_query_that_reads_m_token_rows_and_no_more_is_scored_whole() {
    // `r` is in 5 Passages and `c` in all 11,995, so the two words have
    // 12,000 token rows, and fewer Episodes hold `r` than the limit.
    let (w, mut client) = saying(&[(5, "r c"), (11_990, "c d")]).await;
    let tx = w.raw(&mut client).await;
    let none = Filter::default();

    let got = searched(&tx, &w, "r c", none, 10).await;

    assert_eq!(got.len(), 10);
    assert_eq!(got, unpruned(&tx, &w, "r c", none, 10).await);
}

#[tokio::test]
async fn max_score_skips_a_common_word_that_cannot_change_the_best() {
    // Three Episodes say `a`, each longer than the one before, and they are
    // the best 3 whatever `b`, which all 12,001 say, adds. So its token rows
    // are not read, the query stays under M, and nothing is left out.
    let (w, mut client) = saying(&[(1, "a b"), (1, "a b x"), (1, "a b x x"), (11_998, "b")]).await;
    let tx = w.raw(&mut client).await;
    let none = Filter::default();

    let got = searched(&tx, &w, "a b", none, 3).await;

    assert_eq!(got.len(), 3);
    assert_eq!(got, unpruned(&tx, &w, "a b", none, 3).await);
}

#[tokio::test]
async fn only_a_passage_that_can_still_reach_the_best_needs_a_lookup() {
    // 7,003 Passages say `a`, so one lookup of `b`, which all say, for each
    // would pass M. Only the 3 short ones can be among the best 3.
    let long = format!("a b{}", " x".repeat(20));
    let (w, mut client) = saying(&[(3, "a b"), (7_000, &long), (6_997, "b")]).await;
    let tx = w.raw(&mut client).await;
    let none = Filter::default();

    let got = searched(&tx, &w, "a b", none, 3).await;

    assert_eq!(got.len(), 3);
    assert_eq!(got, unpruned(&tx, &w, "a b", none, 3).await);
    drop(tx);
    // One scan for the token rows of `a`, by whichever way the planner reads
    // half the table, and one lookup of `b` for each of those 3 Passages.
    w.db.admin().await.batch_execute("analyze").await.unwrap();
    let call =
        "select count(*) from gnomon.search_episodes_full_text($1, 'a b', null, null, null, 1, 3)";
    let params: &[(&(dyn tokio_postgres::types::ToSql + Sync), Type)] =
        &[(&w.tenant.0, Type::UUID)];
    for (setting, reads, found) in
        support::texts::reads_of_call(&w, "gnomon.passage_token", call, params).await
    {
        assert_eq!(found, 3, "{setting:?}");
        assert!(reads.index_scans <= 4, "{setting:?}: {reads:?}");
    }
}

#[tokio::test]
async fn lookups_that_bring_a_query_to_m_and_no_more_are_made() {
    // `p` is in 6,000 Passages, often enough in each to outweigh `q`, which is
    // in 1,000 more. So each of the 6,000 needs one lookup of `q`, and `zzz`,
    // which is in none, needs none. The query reads 12,000 token rows, where
    // reading `q` whole would take it past M.
    let often = format!("{}q", "p ".repeat(8));
    let filler = "z ".repeat(9);
    let (w, mut client) = saying(&[(6_000, &often), (1_000, "q"), (1_000, &filler)]).await;
    let tx = w.raw(&mut client).await;
    let none = Filter::default();

    assert_eq!(
        searched(&tx, &w, "p q zzz", none, 3).await,
        unpruned(&tx, &w, "p q", none, 3).await
    );
}

#[tokio::test]
async fn the_lookups_that_would_read_past_m_count_toward_it() {
    // Every Passage says `p q`. `p` alone is under M, and it prunes nothing,
    // so the other word needs one lookup for each Passage.
    for (episodes, scored) in [(6_000, "p q"), (6_001, "p")] {
        let w = World::new().await;
        record_all(&w, &vec![("p q".to_string(), None); episodes]).await;
        support::bm25::install(&w.db.admin().await).await;
        let mut client = w.db.login().await;
        let tx = w.raw(&mut client).await;

        assert_eq!(
            searched(&tx, &w, "p q", Filter::default(), 3).await,
            unpruned(&tx, &w, scored, Filter::default(), 3).await,
            "{episodes} Episodes"
        );
    }
}

#[tokio::test]
async fn an_episode_and_its_passage_are_read_by_key_with_or_without_statistics() {
    // 2,000 Episodes, 20 of them saying `w7`, all alike, so each is looked up
    // to find the newest, and 100 saying `lazy`, each longer than the one
    // before, so that no two tie and only the best are looked up. Under RLS the planner can misjudge a join, so the
    // reads are counted with nested loops off too, and with no statistics,
    // where it may take any index that leads with the Tenant.
    let w = World::new().await;
    let admin = w.db.admin().await;
    for table in ["episode", "passage", "passage_token"] {
        admin
            .batch_execute(&format!(
                "alter table gnomon.{table} set (autovacuum_enabled = off)"
            ))
            .await
            .unwrap();
    }
    let mut episodes: Vec<_> = (0..2_000)
        .map(|i| (format!("w{} said", i % 100), None))
        .collect();
    episodes.extend((0..100).map(|i| (format!("lazy{}", " and".repeat(i)), None)));
    record_all(&w, &episodes).await;
    let call = |word: &str| {
        format!(
            "select count(*) from gnomon.search_episodes_full_text($1, '{word}', null, null, null, 1, 10)"
        )
    };
    let params: &[(&(dyn tokio_postgres::types::ToSql + Sync), Type)] =
        &[(&w.tenant.0, Type::UUID)];

    for statistics in ["none", "analyzed"] {
        if statistics == "analyzed" {
            admin.batch_execute("analyze").await.unwrap();
        }
        // A lookup of each Episode to see that it is visible, and another of
        // each result for its Speaker and time. For `lazy` that is the best
        // 10, the next to see that it ties none of them, and the 10 again.
        for (word, table, most) in [
            ("w7", "gnomon.episode", 40),
            ("w7", "gnomon.passage", 10),
            ("lazy", "gnomon.episode", 21),
            ("lazy", "gnomon.passage", 10),
        ] {
            let call = call(word);
            for (setting, reads, found) in
                support::texts::reads_of_call(&w, table, &call, params).await
            {
                let what = format!("{word}, {table}, statistics {statistics}, {setting:?}");
                assert_eq!(found, 10, "{what}");
                assert_eq!(reads.sequential_scans, 0, "{what}: {reads:?}");
                assert!(reads.index_entries <= most, "{what}: {reads:?}");
            }
        }
    }
}

#[tokio::test]
async fn each_scored_episodes_retraction_is_read_by_key() {
    // 2,000 Episodes, 20 of them saying each of `w0` to `w99`, and those of
    // `w50` and above retracted. The 20 of a word tie, so each is looked up,
    // and its Retraction by one probe, which finds one row or none.
    let w = World::new().await;
    let episodes: Vec<_> = (0..2_000)
        .map(|i| (format!("w{} said", i % 100), None))
        .collect();
    let ids = record_all(&w, &episodes).await;
    let retracted: Vec<Uuid> = (0..2_000)
        .filter(|i| i % 100 >= 50)
        .map(|i| ids[i])
        .collect();
    let mut admin = w.db.admin().await;
    let tx = admin.transaction().await.unwrap();
    tx.batch_execute("set local session_replication_role = replica")
        .await
        .unwrap();
    tx.execute_typed(
        "insert into gnomon.episode_retraction (tenant_id, scope, episode_id)
         select tenant_id, scope, id from gnomon.episode where id = any($1)",
        &[(&retracted, Type::UUID_ARRAY)],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    admin.batch_execute("analyze").await.unwrap();

    let params: &[(&(dyn tokio_postgres::types::ToSql + Sync), Type)] =
        &[(&w.tenant.0, Type::UUID)];
    for (word, results, entries) in [("w7", 10, 0), ("w57", 0, 20)] {
        let call = format!(
            "select count(*) from gnomon.search_episodes_full_text($1, '{word}', null, null, null, 1, 10)"
        );
        for (setting, r, found) in
            support::texts::reads_of_call(&w, "gnomon.episode_retraction", &call, params).await
        {
            assert_eq!(found, results, "{word}, {setting:?}");
            assert_eq!(
                (r.sequential_scans, r.index_scans, r.index_entries),
                (0, 20, entries),
                "{word}, {setting:?}: {r:?}"
            );
        }
    }
}

/// A World of 5,000 Episodes, each of a word that 500 say and one of its own.
async fn many_words() -> World {
    let w = World::new().await;
    let episodes: Vec<_> = (0..5_000)
        .map(|i| (format!("alpha{} n{i}", i % 10), None))
        .collect();
    record_all(&w, &episodes).await;
    w
}

#[tokio::test]
async fn only_the_counts_of_the_query_words_are_read() {
    // Each query word has one count, among those of the 5,010 words the
    // Passages hold. The table is vacuumed first, so no index entry of an old
    // row version is left to read.
    let w = many_words().await;
    support::texts::vacuum_until_clean(&w.db, "gnomon.search_token_frequency").await;
    let call = "select count(*)
                from gnomon.search_episodes_full_text($1, 'alpha3 n7', null, null, null, 1, 10)";
    let params: &[(&(dyn tokio_postgres::types::ToSql + Sync), Type)] =
        &[(&w.tenant.0, Type::UUID)];
    for (setting, r, found) in
        support::texts::reads_of_call(&w, "gnomon.search_token_frequency", call, params).await
    {
        assert_eq!(found, 10, "{setting:?}");
        assert!(
            r.sequential_scans == 0 && r.index_entries == 2 && r.rows_fetched <= 2,
            "{setting:?}: {r:?}, where the counts of the two words, read by key, are the plan"
        );
    }
}

#[tokio::test]
async fn only_the_transactions_count_changes_of_the_query_words_are_read() {
    // The caller's transaction has changed the Passage counts of 5,000 words
    // and of its Scope. A Search in it reads those of its two words and of the
    // Scope, each by key. The rows are inserted as the superuser in the
    // caller's transaction, whose mark they carry.
    let w = many_words().await;
    let mut client = w.db.admin().await;
    for setting in support::texts::PLAN_SETTINGS {
        let tx = client.transaction().await.unwrap();
        tx.batch_execute("set constraints all deferred")
            .await
            .unwrap();
        tx.execute_typed(
            "insert into gnomon.search_count_delta
                 (tenant_id, scope, token, passage, versions, words)
             select $1, $2, t, true, 1, 0
             from (select 'word' || i as t from generate_series(1, 4998) i
                   union all values ('alpha3'), ('n7'), (null)) x",
            &[(&w.tenant.0, Type::UUID), (&SCOPE, Type::TEXT)],
        )
        .await
        .unwrap();
        tx.batch_execute(&format!(
            "analyze gnomon.search_count_delta; set local role gnomon_worker; {setting}"
        ))
        .await
        .unwrap();
        tx.query_typed(
            "select set_config('request.jwt.claims', $1, true)",
            &[(&w.claims(), Type::TEXT)],
        )
        .await
        .unwrap();
        let before = support::texts::reads(&tx, "gnomon.search_count_delta").await;
        let found = searched(&tx, &w, "alpha3 n7", Filter::default(), 10).await;
        let r = support::texts::reads(&tx, "gnomon.search_count_delta").await - before;
        tx.rollback().await.unwrap();
        assert_eq!(found.len(), 10, "{setting:?}");
        assert_eq!(
            (r.sequential_scans, r.index_scans, r.index_entries),
            (0, 3, 3),
            "{setting:?}: {r:?}, where one lookup by key of the Scope's change and of each \
             word's is the plan"
        );
    }
}
