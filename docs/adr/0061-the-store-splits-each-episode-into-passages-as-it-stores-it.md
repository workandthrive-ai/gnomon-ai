---
status: accepted
---

# The Store splits each Episode into Passages as it stores it

ADR-0035 has Search find Episodes, and splits a long one into Passages, each with its own words. ADR-0036 promises that full-text Search finds an Episode's words as soon as `add_episode` returns, and embeds its Passages in a stage of its own. This record settles who splits an Episode, where it is cut, what is indexed, how a Passage gets its vector and which locks cover the writes. It amends ADR-0010, ADR-0035 and ADR-0036.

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

## Each Passage's vector

With an embedder, the Pipeline embeds an Episode's Passages in a stage of its own, `passage_embeddings`. `add_episode` queues it in the transaction that stores the Episode, for an Episode that is evidence and for one that is not, which has this stage alone. It is outside the arrival order (ADR-0060), and `gnomon.claim_stage` takes its first attempt before any other stage it may claim. Without an embedder no record is written. A later `add_episode` of the same ID by a Pipeline with an embedder queues it, and nothing else does: `maintain` and the gap listing do not cover Passages. So an Episode stored with no embedder, or recorded through the Store alone, has no vectors until then.

- The text that is embedded is `Speaker: Passage`, with the Speaker's name cut to 256 characters as for the words, or the Passage alone when there is no Speaker. `gnomon.passages_without_embedding` gives that text, so the Store defines it (ADR-0010). A blank Passage gets no vector.
- The vector is a row of `gnomon.passage_embedding`, keyed as its Passage is, and written by `gnomon.store_passage_embedding`, a definer owned by `gnomon_writer` (ADR-0009). Each Passage has its own, so ADR-0010's one vector for each distinct text in a Scope does not cover Passages. The table holds the bits of the vector too, a column generated from it, and copies of the Episode's Recorded time, Reference time and Conversation key, which never change. The index `passage_embedding_scan` covers all of them for the bit scan (#420).
- Only the first attempt has the priority. A later one takes its turn by due time, so an embedder that fails does not hold back Extraction (ADR-0060).
- The priority is within what one claim sees. The server's worker and `run_due` give out turns by Tenant and Scope pair (ADR-0060), so the stage still waits for its pair's turn behind other pairs' stages. ADR-0036 promises no time for a vector.
- Each batch commits, so a retry embeds only the Passages that still lack a vector. A temporary failure is retried for 24 hours and a permanent one fails at once, as for any stage. There is no limit on the Passages of one run, because nothing else would embed the rest.
- A waiting `add_episode` runs this stage first. If the attempt fails, the call records it, leaves the stage to a later attempt and goes on, which is what `p_skip_stage` of `gnomon.claim_stage` is for. Stopping there would let an embedder outage block Extraction where no worker runs.
- A retracted Episode is embedded too, because a read at an earlier Recorded time finds it.
- A worker with no embedder that claims the stage records `stage.no_embedder`, and it is retried.

## Locks and Erasure

- A write of an Episode already takes its Scope's lock in shared mode before the insert (ADR-0052), and the trigger runs inside that insert. So Erase Scope waits for it or makes it wait, and Erase Episode cannot name an Episode that has not committed. No new advisory lock is taken.
- A Passage is the Episode's own words and not generated text, so no erasure count is checked for it or its vector (ADR-0054).
- A write of a Passage's vector holds the Episode's Scope lock in shared mode, so it and Erase Scope wait for each other. Its foreign key locks the Passage, so Erase Episode either removes the vector with the Passage or leaves the write no Passage, and it is refused. No new advisory lock is taken. The Pipeline finishes the stage record before it writes the last batch, the order in which an Erasure takes the record and the Passages.
- An Episode can be erased and recorded again under its ID, with other content, while the embedder call is out. A new stage record can then be at the attempt the old claim had. So each batch reads the stage record after its writes, and commits only while the record holds the `claim_id` of the worker's own claim, which no other claim gets. A worker whose record another worker claimed since stores no further batch either. The writes hold the record or the Passages, so no Erasure commits between that read and the commit.
- The count rows of the Scope are changed at commit, as for any search text.
- Erase Episode and Erase Scope delete the token rows, the vectors and then the Passages in `gnomon.erase_episode_rows`. Foreign keys that cascade from the Episode back this up.
- Episode Retraction, Erase Node and Erase Edge keep the Passages, as they keep the Episode.

A retried `add_episode` finds the Episode under its ID and inserts nothing, so no Passage is written twice.

## How they are searched

`gnomon.search_episodes`, an invoker function under row-level security (ADR-0009), is Episode Search. The Store's Search returns its hits in a list of their own. It fuses two branches, both invoker functions too: `gnomon.search_episodes_full_text` and `gnomon.search_episodes_vector`.

The full-text branch:

- An Episode's score is the BM25 score of its best Passage, and of Passages that tie the first is shown. A sum over Passages would favour long messages.
- Equal scores go to the newer Episode: the later Reference time, then the later Recorded time, then the higher ID. This is the order in which Extraction's background reads an exchange.
- Its place in the branch is its full-text rank.
- Common words are bounded as ADR-0010 bounds the full-text branch's: max-score first, then the cutoff, with the same M of 12,000 token rows and X of 10%. Neither value was measured for Passages, and no timing of this function exists yet.
- A request returns 10 Episodes unless it says otherwise, and 0 returns none.

The vector branch (#420):

- An Episode's place is that of its Passage nearest the query by cosine distance, at full precision, and of Passages that tie the first is shown. Equal distances go to the newer Episode, as equal scores do.
- The Passages have a pool of candidates of their own: the 400 nearest by bit distance, or the limit when it is larger, re-ranked at full precision, as ADR-0010's one pool of the other search texts is. An Episode of several Passages can take several places of it, so fewer Episodes than the limit can come back.
- The bit scan reads `passage_embedding_scan` alone, with no vector index, with the settings of `gnomon.search_vector`.
- Known-at and the Conversation filter are checked on the index tuples. Retraction is not on them, and the Conversation is a hash there, so each Passage taken, nearest first, has its Episode looked up by key. Every filter applies before the pool is cut, so the pool is exact over the rows the caller can see.
- The scan first keeps twice the pool, which a sort of bounded memory gives. Only when more than half of those are left out does it read them all.
- An Episode stored with no vector is found by full text alone.

The fusion (#420):

- An Episode's score is the vector weight over 60 plus its vector rank, plus the full-text weight over 60 plus its full-text rank, as a result of `gnomon.search` scores. A branch weighted 0 adds no Episode. Equal scores go to the newer Episode.
- Each branch gives `greatest(100, limit)` Episodes, as a branch of `gnomon.search` does. With no vector branch, for want of an embedding or of a weight, the full-text branch gives the limit alone, so such a Search ranks and costs as before.
- A hit shows the Passage of the branch that ranks the Episode better, and the full text's when both rank it the same.

## Considered options

- Splitting in Rust and passing the Passages to the Store. A direct SQL caller could then record an Episode with none, or with text the content does not hold, so the Store would have to check them.
- Passages as rows of `gnomon.search_text`. They would share the pool of vector candidates with Versions, Summaries and Communities, which ADR-0035 rules out.
- Count tables of their own for Passages. The existing Search functions would not change, and the two count triggers and their locking would exist twice.
- Limits in model tokens. The Store has no tokenizer, and a deployment chooses its models.
- Passages that overlap. A sentence cut at a boundary would be whole in one of them, and its words would count twice.
- No copies of the Episode's columns beside the vector, and a lookup of each Episode for known-at and the Conversation. The schema is smaller, but a small Conversation or an early known-at looks up every Passage.
- A pool cut first and filtered after. A small Conversation could then find nothing.
- Fusing Passages and then taking each Episode's best. Each branch would no longer rank Episodes.
- Passage vectors as rows of `gnomon.embedding`, shared by the hash of the text. `gnomon.passage` would need new columns and indexes and the writer a right to update it, `store_embedding`, the cleanup of unused vectors and every Erasure would change, and Erase Episode would take an advisory lock for each Passage's vector (ADR-0052). It saves only the embedding of a message repeated word for word.
- A `due_pairs` that returns the pairs with a Passage stage first. It changes the scheduler's function and the turn rule of ADR-0060, for a time ADR-0036 does not promise.
- A Passage that keeps only its offsets. Each read of its text would read the whole content again.

## Consequences

- Each Episode's text is stored twice, once as the content and once in its Passages.
- Concurrent writes of Episodes to one Scope wait for each other at commit, on the Scope's count row.
- A transaction that records an Episode and then changes its Tenant claim is refused at commit (ADR-0056).
- A role that inserts an Episode itself, such as a later migration file, needs claims for its Tenant and Scope, as one that inserts a Version does.
- A delete by hand of an Episode whose Passages hold words, with no Tenant claim in a multi-tenant deployment, is refused at the statement by row-level security on the count changes, before the check of ADR-0056 at commit. A delete by hand of a searched text with words is refused the same way.
- With an embedder, every Episode costs an embedder call of its own when it is stored.
- Each Passage vector's bits and the copies are stored in the table and in the scan index.
- Episode Search by vector has not been timed.
