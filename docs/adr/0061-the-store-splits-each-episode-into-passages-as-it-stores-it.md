---
status: accepted
---

# The Store splits each Episode into Passages as it stores it

ADR-0035 has Search find Episodes, and splits a long one into Passages, each with its own words. ADR-0036 promises that full-text Search finds an Episode's words as soon as `add_episode` returns. This record settles who splits an Episode, where it is cut, what is indexed and which locks cover the write. It amends ADR-0010 and ADR-0035.

## Who splits

The Store does, in SQL. An `after insert` statement trigger of `gnomon.episode` writes the Passages and their words in the transaction that stores the Episode. So every Episode has them, one recorded by a direct SQL call of `gnomon.record_episode` too. The trigger function is a definer owned by `gnomon_definer`, granted to no role (ADR-0009). No caller role writes either table.

A Passage is a row of `gnomon.passage`: its place among the Episode's Passages (`ordinal`, from 0), where it starts in the content (`starts_at`, in characters from 0), its text and its length in words. An Episode never changes, so its Passages never do.

## Where an Episode is cut

Lengths are in characters, not bytes or model tokens.

- Content of up to 1,500 characters is one Passage, empty content too.
- Longer content is cut from its start. While more than 1,500 characters are left, the next Passage ends at the best place among their first 1,500 that makes it at least 750 long:
  1. after the last line break;
  2. otherwise after the last sentence end: `.`, `!` or `?` with the white space that follows it, or `。`, `！` or `？`;
  3. otherwise after the last white space;
  4. otherwise at 1,500, inside a word.
- What is left is the last Passage, which may be short.

Passages do not overlap, and joined in order they are the content. The content is read once, so the cost of splitting grows with its length.

## What is indexed

`gnomon.passage_token` holds one row for each word of each Passage, keyed by Tenant, Scope, word, Episode and `ordinal`, with the word's count and the Passage's length. It has the shape of the other token table, for the reason ADR-0010 gives: an equality on the word is leakproof, so under row-level security it is an index condition, and `@@` on a `tsvector` is not.

- The words come from the `simple` text search configuration.
- Every Passage also holds the words of the Speaker's name, from its first 256 characters, because the Store puts no limit on a Speaker.
- A word longer than 512 bytes is not indexed. A Scope may be 1,024 bytes, and a B-tree entry has a limit.

Passages have BM25 counts of their own, so an Episode changes the ranking of no Version, Summary or Community. The three count tables hold both, told apart by a `passage` column in their keys, and one commit-time apply keeps them in one order of locks.

## Locks and Erasure

- A write of an Episode already takes its Scope's lock in shared mode before the insert (ADR-0052), and the trigger runs inside that insert. So Erase Scope waits for it or makes it wait, and Erase Episode cannot name an Episode that has not committed. No new advisory lock is taken.
- A Passage is the Episode's own words and not generated text, so no erasure count is checked (ADR-0054).
- The count rows of the Scope are changed at commit, as for any search text.
- Erase Episode and Erase Scope delete the token rows and then the Passages in `gnomon.erase_episode_rows`. Foreign keys that cascade from the Episode back this up.
- Episode Retraction, Erase Node and Erase Edge keep the Passages, as they keep the Episode.

A retried `add_episode` finds the Episode under its ID and inserts nothing, so no Passage is written twice.

## How they are searched

`gnomon.search_episodes`, an invoker function under row-level security (ADR-0009), is Episode Search by full text. The Store's Search returns its hits in a list of their own.

- An Episode's score is the BM25 score of its best Passage, and of Passages that tie the first is shown. A sum over Passages would favour long messages.
- Equal scores go to the newer Episode: the later Reference time, then the later Recorded time, then the higher ID. This is the order in which Extraction's background reads an exchange.
- Its place is fused as any result's is, the full-text weight over 60 plus its rank, so that a vector branch can join it.
- Common words are bounded as ADR-0010 bounds the full-text branch's: max-score first, then the cutoff, with the same M of 12,000 token rows and X of 10%. Neither value was measured for Passages, and no timing of this function exists yet.
- A request returns 10 Episodes unless it says otherwise, and 0 returns none.

## Considered options

- Splitting in Rust and passing the Passages to the Store. A direct SQL caller could then record an Episode with none, or with text the content does not hold, so the Store would have to check them.
- Passages as rows of `gnomon.search_text`. They would share the pool of vector candidates with Versions, Summaries and Communities, which ADR-0035 rules out.
- Count tables of their own for Passages. The existing Search functions would not change, and the two count triggers and their locking would exist twice.
- Limits in model tokens. The Store has no tokenizer, and a deployment chooses its models.
- Passages that overlap. A sentence cut at a boundary would be whole in one of them, and its words would count twice.
- A Passage that keeps only its offsets. Each read of its text would read the whole content again.

## Consequences

- Each Episode's text is stored twice, once as the content and once in its Passages.
- Concurrent writes of Episodes to one Scope wait for each other at commit, on the Scope's count row.
- A transaction that records an Episode and then changes its Tenant claim is refused at commit (ADR-0056).
- A role that inserts an Episode itself, such as a later migration file, needs claims for its Tenant and Scope, as one that inserts a Version does.
- A delete by hand of an Episode whose Passages hold words, with no Tenant claim in a multi-tenant deployment, is refused at the statement by row-level security on the count changes, before the check of ADR-0056 at commit. A delete by hand of a searched text with words is refused the same way.
- Embedding the Passages, and so searching them by vector, is not built.
