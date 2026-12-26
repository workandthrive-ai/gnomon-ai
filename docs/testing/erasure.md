# Erasure

`vector_search.rs` is described in [Vector Search](vector-search.md).

## Tests

- `crates/gnomon/tests/erase_episode.rs` is seam 1 for Erase Episode (ADR-0003, ADR-0007, ADR-0011,
  ADR-0013). Its no-residue test writes stage records and usage counts for the erased Episode and
  another, and an embedding of every text the gap listing names, and reads every table in the schema
  from the catalog and finds no row whose text holds the erased Episode's ID or a value only it
  stated, no row of a table that references an Episode naming it, and no row of a table derived from
  a Version's text (a foreign key to `gnomon.version`, apart from Citations) naming a Version the
  Erasure deleted or recomputed, so a table a later ticket adds fails it until Erasure deletes from
  it. The search texts and name rows are the two such tables whose rows the Store derives again. A
  recomputed Version that survives may keep only the search text, hash and times included, the token
  rows and the name rows that its text as it stands gives. The test gives E an Alias, which Node
  Kinds search, and a Sentence holding the marker, and a Sentence to the Version F alone gave an
  Edge, which E's write closes and the Erasure reopens; that Version stays, with no Sentence and no
  word of it. A full vector names no Version, so the check also finds no full vector left that no
  search text and no name row of its Scope uses (`support::erasure::assert_no_unused_full_vector`),
  and the before-and-after comparisons of `erase_graph.rs` leave the full vectors out and run that
  check instead. The other tests show surviving Versions, current and closed, recomputed from the
  remaining Contributions at every known-at instant; each replayed step choosing under the rules
  its rows recorded after the Kind's rule changed, so an Erasure of an unrelated Episode leaves a
  value as the write chose it, after a bound statement or a write that read the rule after its
  transaction began (#548); a lower-Authority End of validity that lost to the erased
  Episode's Correction taking effect; erasing the Episode behind a Retraction making the retracted
  Version current again; a Node left with no Versions erased with its last Edge, while a bare Node
  no Edge joins stays, and one joined by an Edge in a Scope the caller cannot see stays bare without
  failing the Erasure; another Episode's Retraction of a Version only the erased Episode supplied
  erased with it, so the remaining value holds over that Valid time again; another Episode's End of
  validity or Retraction of a Version the replay deletes naming no Version afterwards, while it
  still takes effect (#335); a Retraction of a Node Version and of an Edge Version that two Episodes
  supplied staying through the Erasure of one and still blanking its Valid time, and erased with the
  other though the first Erasure's replay deleted the Version, so the Node or Edge, left with
  nothing, is erased, and a Retraction of a Version another Episode supplied stays (#346); the
  Erasure of the last Episode behind a retracted Version, in either order of Episodes and as an Erase
  Scope, deleting a bound statement another Episode stated on a Contribution of the Retraction it
  deletes (#619); the same Erasure removing
  the same rows in two runs on the same data and when the Store commits it; a write and an Edge
  creation on an affected Node waiting for the Erasure to commit while a write to an unaffected Node
  does not; the Sentence of every Edge Version the Erasure deletes or recomputes gone; a Version
  that a retracted Episode and the erased Episode both cite no longer current, because the replay
  applies the Episode Retraction at its step; an Erasure of 500 Nodes holding 503 advisory locks;
  and Erasure refused without the grant and for an Episode already erased. The lock tests show the
  Erasure locking each Node the Episode wrote, where its write lost too, and the ends of its Edges
  and no other Node; waiting for a running write that cites the Episode and undoing it; locking a
  Node such a write recorded while it waited before it checks for later writes; and refused with a
  serialization failure when a later transaction wrote what the Episode touched, and as an invalid
  write in a transaction that already did, though not for what either wrote elsewhere. The Sentence
  of each Version recorded from the Episode's first write goes, where that write lost or only held a
  bound too, while one closed before it stays, and a Citation a Version took only because the
  Episode reopened it goes. The no-residue test also writes a
  Summary that cites the erased Episode and is then regenerated to cite another, so a closed row
  cites it, and a Community that cites both. Every row that cites the erased Episode goes, closed or
  open, with its Citations and members, and the rows that cite the other alone stand. Each of the
  four is embedded for Search and has a search text and token rows, and those of the two that cite
  the erased Episode go with them while the counts match the token rows. Last, the test looks up the
  hash of each text E alone gave, an Alias, two Sentences, a Summary and a Community, and of the
  Sentence the Erasure deleted, and finds no full vector and no search text with it. The Edge
  Version E never touches has a Sentence holding the marker that was embedded and then replaced and
  embedded again, so the full-vector check fails if a replaced Sentence's embedding is left.
- `crates/gnomon/tests/erase_graph.rs` is seam 1 for erasing a Node, an Edge or a Scope (ADR-0003,
  ADR-0005, ADR-0009, ADR-0013), and for the list of the Episodes behind a Node. Erasing an Edge
  removes its rows and Sentences and its bare endpoints, a bare endpoint of a Scope the caller
  cannot see among them, and the result names only the one the caller sees. Erasing a Node removes
  its rows and every Edge that joins it, whatever the Edge's Scope, an Edge of a Scope the caller
  cannot see among them, and every bare endpoint those Edges leave, whatever its Scope. Erasing a
  Scope leaves no row in any table with a `scope` column but its erasure count
  ([below](#the-erasure-count)). The stage records and usage counts of its Episodes go, while
  another Scope's stay. Erasing a Node keeps the stage records of the
  Episodes that wrote it. It also removes every Edge of another Scope that joins one of its Nodes,
  and the bare endpoints they leave. Erasing a Node, an Edge or a Scope removes each Retraction of
  what it erases, with the rows that record the Episodes behind the retracted Version (#346). Each test runs the shared no-residue check,
  `assert_no_residue` in `crates/gnomon/tests/support/erasure.rs`, for the Nodes, Edges, Versions
  and Episodes it erased. It also compares every row of every table before and after, and finds
  that the only rows gone are those naming what was erased. The BM25 counts are left out of that
  comparison, because an Erasure lowers a count while its Scope holds other documents; instead the
  stored counts must equal those the token rows give. An Erasure's result names only the Nodes and Edges in Scopes
  the caller sees, though it erases the others too. One test runs Erase Episode, Erase Node, Erase
  Edge and Erase Scope on the same data, each in a transaction that rolls back, as a user of one
  Scope and as a user of all three, and finds the same rows left after each, with a bare Node of a
  Scope the first user cannot read erased and named only to the second (#83). The data holds a
  Sentence, a Summary and a Community in each Scope and a name only the erased Episode states, and
  the test names the texts each Erasure removes, so none stays because the caller cannot read it.
  The other tests show a
  write to an endpoint of an Edge the Erasure erases and a new Edge to the erased Node waiting for
  the Erasure, the new Edge then failing, while a write elsewhere does not wait; and Erasure refused
  without the grant and for what is already erased. An Erasure locks each endpoint of the Edges it
  erases and no endpoint of another Edge, and a write citing a Scope's Episode while the Scope is
  erased waits and fails once the Episode is gone. Last, `Caller::list_node_episodes` lists each Episode once,
  with its Scope, that states a value, an End of validity or a bound of the Node, replaced one of
  its Versions, states an Edge that joins it or that Edge's End of validity or bound, or a current
  or closed Summary of it cites. It leaves out an Episode that only a Community holding the Node
  cites, one behind a neighbour's own values and an unrelated one. A worker of the Node's Scope
  lists none of another Scope's, a worker of that Scope lists only its own though it cannot read the
  Node, and a user of both lists each once.
- `crates/gnomon/tests/summaries.rs` is seam 1 for what drew on an erased Edge (ADR-0054). An Edge
  of one Scope joins two Nodes of another. Erase Node, Edge and Scope, each made by a caller that
  cannot read all three Scopes, leave no Summary of either end and no Community that holds one,
  current or closed, in any Scope, with no search text, token row or full vector of theirs.
  Each end has a closed Summary and a Community of its own. Erase Scope also removes the Sentence
  another Scope holds of an Edge to one of its Nodes.
  The texts of the far Node's other neighbour stay, and each Scope that lost a text is asked for one
  run of `maintain`, one that lost only a Summary and one that lost only a Community among them.
  Erase Episode does the same for an Edge only the erased Episode stated, and not for one it only
  recomputes, and a bare endpoint goes with the Summary that drew on the erased Edge.

  It is also seam 1 for a name Erase Episode leaves a Node without (#641). Only the erased Episode
  states a Node's name, and other Episodes state its Edges. The Sentences of those Edges, current
  and closed, one in a Scope the caller cannot see among them, and the Summaries and Communities of
  the Node and its neighbours go, past row-level security, and Search finds the name nowhere. The
  texts of a neighbour's other neighbour stay, and a Scope that lost only a Sentence is asked for
  `maintain`. The other tests show that a name another Episode also states removes nothing, that a
  Node that keeps one name and loses another is reached, that a name only a closed Version holds
  counts both before and after, that an Alias is not a name, that an Edge Version that loses its
  Sentence is still found by its marked properties, and that a Node left bare by the loss goes with
  the texts that held the name. `sentences.rs` shows the gap listing naming such a Version again.
- `crates/gnomon/tests/no_residue_pipeline.rs` is seam 2: the same four Erasures over what the
  Pipeline wrote (ADR-0054). Random Episodes go through `add_episode` with a scripted chat model and
  embedder, `maintain` writes the Sentences, Summaries, Communities and embeddings, and random
  Erasures of Episodes, Nodes and Edges follow, then an Erasure of one more Node and Edge and of the
  Scope. In every case the first Episode calls its account by a name no other Episode states, and
  the second calls the same account by the name the other Episodes use, which the scripted model
  judges the same Node. So the second Episode's Sentence, the Summaries around it and a Community
  hold a name it never stated. The first Episode is always among those erased. Only an Episode that
  creates its Node states such a name, since a later Alias would rewrite the list of Aliases and
  keep it (#539). After each Erasure, and after `maintain` runs again, no row of any table holds a
  value or a name that only an erased Episode stated, and no full vector of a text that held one is
  left (`support::erasure::assert_no_residue`). No table but the Episodes' holds a value or a name
  the graph held before and no longer does, since Erase Node and Erase Edge keep the Episodes
  (`assert_held_nowhere`). Every Sentence, Summary and Community that drew on something the Erasure
  removed is gone, and every other is left as it was, except a Sentence of a recomputed Edge, which
  may go or stay. `maintain` gives neither model anything that was erased. The suite fails unless
  each of the four Erasures removed a text, some texts had to be left, a name travelled into a
  Sentence, a Summary and a Community, and the loss of a name alone reached a Sentence and a Summary
  that held it. `PROPTEST_RNG_SEED` fixes the cases.

  One more test has the scripted model erase the Episode that alone states a name while it writes a
  Sentence that holds it, in the Sentence stage and in `maintain`. The model is called again without
  the name, and no table holds it. With a stage that stores the reply it has under the new count,
  the test fails on the stored Sentence.
- `crates/gnomon/tests/scope_locks.rs` is seam 1 for the Scope lock (ADR-0052, #279, #519). Each
  definer function that writes, held against its Scope's lock in exclusive mode, waits and then
  succeeds, and the test reads the functions from the catalog, so a new one without a case fails it.
  An Episode and a Node written while a Scope is erased wait and land after it, while a write to a
  Scope that no Edge connects to it goes on. An Edge that would join a Node of an erased Scope waits
  and fails. Erase Scope holds two advisory locks, its Scope's and its erasure count's, for a small
  Scope and for a larger one. Two Erase
  Scopes of Scopes that Edges join, run in either order, both complete. Erase Scope, Erase Node and
  Erase Episode each fail with a serialization failure when a further Scope appears after their
  Scope locks. A write that waits for a Scope's lock holds no other, an Erasure waits first for the
  lock with the lower key, and it holds the lock of each Scope it reaches, one reached by a Summary
  alone among them. Each of the four Erasures locks the Scope of a Summary it removes only because
  it drew on an erased Edge. Erase Episode locks the Scope of each text a lost name reaches, and
  fails with a serialization failure when an Edge of a Node it touched, or a Summary of such a
  Node's neighbour, appears in a further Scope. A queue claim and scheduling `maintain` leave out a Scope that is being
  erased and do not wait for it, and a call of another Tenant is refused without waiting.
  A write, a claim and an Erasure lock no Scope they do not reach. A call
  that waited for an Erasure which erased what it names is refused, an Erasure of a Node or an Edge
  among them.
- `crates/gnomon/tests/erase_oracle.rs` is the oracle test for Erasure, and its oracle is the Rust
  reference model alone ([The reference model](reference-model.md), ADR-0031). Random sequences of
  writes from up to four Episodes in two Scopes, some batched in one transaction, go to three Nodes
  whose Kind ranks or does not. Three Edges join the Nodes, two of them across the Scopes. Then
  every Episode is erased in turn, with up to three Erasures of a Node, an Edge or a Scope among
  them. Before the first Erasure and after each, the model's reads are compared with batch As-of
  reads of every Node at every known-at instant and with current reads, and so are which Edges
  exist and which transactions the Store accepted. Each write states each bound as an instant or
  as its day. Precision is outside the model, so on a case of writes alone the reads' bound
  precisions and `uncertain` markers are compared with those `support/bounds.rs` gives from the
  remaining Contributions. After each Erasure the no-residue check of `support/erasure.rs` reads
  every table for the Episodes, Nodes, Edges and Versions the Erasure removed and the token and
  name rows of the Versions it recomputed, and the stored BM25 counts must equal the counts the
  token rows give. A failing sequence shrinks to a short one; `PROPTEST_RNG_SEED` fixes the
  sequences. A second test runs the extended cases, 32 by default or `GNOMON_ORACLE_CASES`, against
  the model with the same no-residue checks after each Erasure. They add Ends of validity, Episode
  Retractions, merge rule changes, bound statements, writes to the Edges, repeats of an Edge's
  Version and Retractions of a Version to the sequence, and the test recomputes the whole timeline
  of each Node and Edge to show that this changes nothing. A repeat borrows the bounds it needs from
  the Episodes that stated them (ADR-0058, #630), so an Erasure of every Episode that supplied one
  leaves it unstated, as it would have been had the Episode never existed. An End of validity
  borrows the end of the Version it ends the same way (#622), so an Erasure of every Episode that
  stated that end leaves the ending open-ended, which is not the history without the Episode and is
  why T1b assumes none. A Retraction borrows both bounds of its Version (#623): it goes once every
  Episode behind the Version is erased, and Retract Episode of them leaves it counting for nothing.
  A statement or a write of an instant that a bound is borrowed at makes its Episode a supplier too
  (#626), so the bound stays while that Episode does.
  The model reads each Edge as a place beside the Nodes, and an Edge another Episode wrote to
  survives the erasure of the Episode that created it. The model starts each Edge with the `holds`
  Contribution its creation wrote, so under ranked merge a statement over a bound the Edge leaves
  unknown is held until the Episode that created it is erased, as the Store holds it. Repeats state
  bounds under either rule. Its generator runs the model on the sequence before each End of validity
  and aims four in five at a Node and day where a Version holds across the day before. The rest go
  where none does, so the Store refuses them, and where there is no such Node and day they fall back
  to one where a Version holds. An aimed statement cites an Episode not yet retracted, where there
  is one, and an unaimed one may cite a retracted Episode. With `GNOMON_ORACLE_CASES` set to 32 or
  more, the test fails unless at least half of its Ends of validity were accepted and some were
  refused. A default run only prints the tally. Two tests replay cases the sequences once shrank to:
  one where Erase Episode left a current Version it never closed without its token and name rows,
  and one in which an Erasure adds texts to a Scope's totals and removes words from them. The
  reproduction of #335 erases an Episode that supplied part of a Version another Episode's End of
  validity names, and the no-residue checks find no statement row still naming the deleted Version.
  A further property, which runs no Erasure, compares the merge's compute step with the Versions the
  model gives ([The reference model](reference-model.md#the-compute-step-against-the-model), #584).
  `.config/nextest.toml` gives each test of this binary eight minutes instead of three.

## Erasure's locks and `max_locks_per_transaction`

Every write takes the advisory lock (`gnomon.scope_lock_key`) of each Scope it writes to, in shared
mode, before any other lock (`gnomon.lock_scopes`, ADR-0052). So does every Erasure, in order of the
locks' keys, except that Erase Scope takes the lock of the Scope it erases in exclusive mode. A
write to a Scope therefore waits while that Scope is erased, then goes ahead, unless it reaches its
statement timeout first. What it adds lands in the Scope, and one that names something the Erasure
removed is refused. An application stops recording for a user before it erases their Scopes.

Erase Episode learns which Nodes lose a name only after its replay, when the Scope locks must
already be held. So it locks as if every Node the Episode touched lost one: the Scopes of their
Edges, of their neighbours and of those Nodes' Summaries. An Erasure that removes nothing on that
account therefore still waits for an Erase Scope of a neighbour's Scope.

Next every Erasure takes the lock of each of those Scopes' erasure counts and advances the count
(see [The erasure count](#the-erasure-count)). It holds no other lock but the Scope locks then.

An Erase Episode then takes the advisory lock of the Episode's ID, then the advisory lock
(`gnomon.node_lock_key`) of every Node and Edge the Episode touched and of both endpoints of every
such Edge, in order of their IDs, and then the Episode's row FOR UPDATE. It then locks whatever the
writes it waited for touched. Writes take the lock of the Node or Edge they write, and creating an
Edge takes the locks of both endpoints in order of their IDs, so a write to an affected Node waits
for the Erasure, and two Erasures cannot deadlock on these locks.
The header of `0005_erasure.sql` says the same.

Erasing a Node or an Edge takes the lock of every Node and Edge it erases and of both endpoints of
each such Edge, in order of their IDs, an Edge of a Scope the caller cannot see among them. Erasing
a Scope takes these only for what reaches in from other Scopes: their Edges that join its Nodes, and
their endpoints of the Edges it erases. It takes none for its own Episodes, Nodes and Edges.

An Erasure that finds, after it has taken its Scope locks, that it reaches a Scope it holds no lock
of fails with a serialization failure, because that lock would come out of order. Whoever opened the
transaction runs it again. For a single call the Store does, up to 8 times. The holder of a
`Transaction` gets `Error::Conflict` and runs the whole transaction again itself, and so does a
caller of raw SQL, on the Postgres error (ADR-0026). The same holds for the deadlocks below.

Last, an Erasure takes the advisory lock (`gnomon.embedding_lock_key`) of each full vector that its
deleted texts used and another row still appears to use, once for all its texts, in order of Scope
and hash. A full vector that only the erased texts used takes no lock. Every one of these locks is
taken before any full vector is deleted. Storing a Sentence takes the lock of its Scope's erasure
count, and then the lock of its Edge. So a Sentence write in a Scope an Erasure reaches waits until
the Erasure commits, on an Edge the Erasure does not touch too, and is then refused. The check after
the lock needs READ COMMITTED. The Store opens every transaction there whatever the default, and
every Erasure refuses REPEATABLE READ and SERIALIZABLE with `9GI01` (ADR-0026, #132).
`read_committed.rs` covers the refusal, and `vector_search.rs` runs the overlapping deletions under
each higher default.

Two transactions can deadlock on the full vectors themselves, because a row that takes one waits for
a transaction that has deleted it. Two Erase Episodes did, with a third transaction to pause them.
They no longer can, because both advance the count of the vectors' Scope before either deletes. Two
Sentence replacements did too, with no pause. A call that stores an embedding and an Erasure
did, and so did a write and a check at commit, each with its order forced. ADR-0010 gives the runs,
and the cases that were only read. The suite has no test of these deadlocks, because they are
accepted until #131. It covers the case that was fixed, an Erase Episode beside an Erase Node
(`vector_search.rs`).

Each advisory lock is an entry in the server's shared lock table, which holds
`max_locks_per_transaction * (max_connections + max_prepared_transactions)` entries for every
session together. An Erasure holds two per Scope, the Scope's and its erasure count's, one per Node,
Edge and endpoint it locks, one per full
vector it locks, and Erase Episode one for the Episode, and one transaction may hold more than
`max_locks_per_transaction` while the table has room. An Erasure that needs more than the table has
free fails with SQLSTATE 53200 and erases nothing. The locks are not batched, because an Erasure is
one transaction. `erase_episode.rs` erases an Episode across 500 Nodes on the test images' defaults
(`max_locks_per_transaction = 64`) and counts its 503 advisory locks. `scope_locks.rs` shows that
Erase Scope of a small and of a larger Scope, with nothing reaching in, each hold two. A deployment
that erases Episodes cited across many thousands of Nodes, Scopes that many thousands of other
Scopes' Edges reach into, or texts that share many thousands of full vectors with other rows, raises
the setting first. No test exceeds the table, because the suites share one server and a test that
filled its lock table would fail the tests running beside it.

## The erasure count

A writer of generated text reads what it writes from, waits on a model and then writes, so it can
write what an Erasure removed in between (ADR-0054). `gnomon.erasure_count` holds one integer for
each Tenant and Scope. Each Erasure advances it, once, for every Scope whose lock it holds
(`gnomon.advance_erasure_counts`). For Erase Episode those are the Scopes it would reach were every
Node the Episode touched to lose a name, so it refuses a write in flight in a Scope where it removes
nothing. A writer reads the count first (`gnomon.read_erasure_count`), then its inputs, and passes
the count to the call that writes the text. `gnomon.require_erasure_count` refuses a moved count
with `9GE01`. `gnomon.store_sentence`, `gnomon.write_summary` and `gnomon.write_community` make this
check.

`write_summary` checks two counts: that of the Summary's Scope and that of the Node's Scope, which
differ when the Node is of another Scope. An Erasure that takes a name from a Node reaches the
Node's Scope, and reaches the Summary's Scope only through an Edge there or a Summary already stored
there, so a first Summary in flight would pass on its own Scope's count alone. It takes the two
counts' locks in the order an Erasure does, by the locks' keys. `write_community` checks its own
Scope's count alone, because every Node of a Community is in its Scope.

The Scope locks do not order the two: a write and every Erasure but the erased Scope's own take them
in shared mode, and Erase Episode locks no Edge of a neighbour. So the count has its own advisory
lock. The check takes it in shared mode and an Erasure in exclusive mode, each directly after its
Scope locks and before any Episode, Node or Edge lock. A write that came first is committed and
visible to the Erasure, and one that came second reads the advanced count. A `select ... for share`
of the row would lock nothing before a Scope's first Erasure, when there is no row, and would need
`gnomon_writer` to hold UPDATE on the count.

The row of a Scope outlives an Erase Scope of it, so a count never repeats. It holds the Tenant, the
Scope's key and the number, and nothing of what was erased.

Two Erasures that reach one Scope run one after the other from the advance on. An Erasure that waits
for a write to a Node it touches holds the count meanwhile, so Sentence writes in the Scope wait for
that write too. They would be refused in any case. `vector_search.rs` shows a second Erasure waiting
for one that waits for a full vector.

A transaction that stores several Sentences of one Scope, as each batch of the Sentence stage does,
cannot deadlock with an Erasure on the count's lock. It holds the lock from its first Sentence while
it takes each later Edge's lock, and an Erasure that waits for the count holds no Edge yet. With the
count taken after the Edge locks, the two did deadlock, and Postgres rolled the Erasure back. A
transaction that writes a Node or an Edge and then a Sentence takes the count after their locks, so
it can deadlock with an Erasure that touches them, and so can one that stores Sentences of two
Scopes. Postgres rolls one of the two back, as for the Node and Edge locks.

A Sentence whose Edge a running Erasure erases waits at the count and is refused with `9GE01`. Once
the Erasure has committed, the Version is not there and names no Scope to check, so the call is
refused as one for a Version that does not exist.

The Sentence stage and the `maintain` repair take either refusal as a reading an Erasure has
outdated. For `9GW01`, which also refuses what was never an Edge Version, they first look up the
batch's Versions, and only a Version that is gone counts. They never store a refused reply. They
read the count, the Versions and the names again and call the model for the Versions still without a
Sentence, at most `Timing::conflict_reruns` times in one run of the stage or one pass of the repair.
Past that the stage's record is left to be retried with `store.erasure_count_moved`, and the pass
reports the same code and leaves its gaps. `sentence_stage.rs` shows these, and
`no_residue_pipeline.rs` shows the name an Erasure removed during a call staying out.

The Pipeline's Summary and Community refreshes read the counts before the graph too. A refused
Summary is dropped and its Node read and decided again, at most `Timing::conflict_reruns` times for
that Node. A refused linked group commits nothing, and the refresh reads the count and the graph
again and decides again, at most that often in one refresh. A group already committed is found as it
was written. A write refused as invalid counts as a refusal of an Erasure when a count the writer
read has moved since. Past the bound the Node or the group has the outcome `ErasureCountMoved`,
which the HTTP API reports as `store.erasure_count_moved`, and is left for the next run. A queued
`maintain` run that leaves one is recorded as failed with that code and is due again after its
backoff, because an Erasure that deletes nothing of the Scope asks for no run there. `queue.rs`
shows this.
A linked group writes before it ends: `gnomon.end_community` takes Node locks without the count, so
an end before the first write would hold them while it waited for the count.

`sentences.rs` shows the refusal, the two orders of a write beside an Erasure, a batch of Sentences
beside an Erasure of a later one's Edge, and that the check needs the lock: with a plain read the
concurrency tests fail. `summaries.rs` shows the same for a Summary and a Community, beside each of
Erase Episode, Erase Node and Erase Edge,
`communities.rs` a group that ends and writes beside an Erasure and a refused group generated again
whole, and `no_residue_pipeline.rs` a name erased during a Summary's or a Community's call and a
refresh that reads the count before its inputs. `erase_graph.rs` shows each of the four Erasures
advancing the Scopes it reaches and no other. `maintain.rs` shows the run each of the four queues
writing the removed texts again from inputs that hold nothing erased. It does not cover a Summary of
another Scope's Node, which no run writes again (#645).

## Erasure's checks on statements and bound statements, and its other reads

Before an Erasure deletes a Node or Edge that holds nothing, it looks for a statement or bound
statement that names it, and the foreign keys check again as the row is deleted. The partial
indexes `statement_node`, `statement_edge`, `bound_statement_node` and `bound_statement_edge` serve
both (#301). Each leads with the Tenant, then the Node or Edge, then the Scope, because the foreign
key checks give the Scope and Erasure's own probes do not. `query_plans.rs` shows the plans.

The other reads of an Erase Episode that lacked an index read a whole table or the whole Tenant's
part of one, and #377 changes them with no change of what Erasure deletes:

- The `not exists` probes on `contribution`, `version` and `community_member`, in
  `erase_empty_nodes` and in the Edge delete of `erase_episode`, and the history guards on
  `contribution` and `bound_statement`, named no Scope, so the indexes that lead with the Tenant and
  the Scope were read over the Tenant's whole range, or not used. They name it now. A row of a Node
  or an Edge is in that Node's or Edge's Scope, by the foreign key from `(tenant_id, scope, node_id)`
  or `(tenant_id, scope, edge_id)`, and the Nodes and Edges an Episode touched are in the Episode's
  Scope, since each Contribution, statement, bound statement and Citation also names an Episode of
  its own Scope. So no row that the old condition found is outside the new one. The probes in
  `erase_empty_nodes` name each Node's own Scope and not the Episode's, because an endpoint of an
  Edge the Erasure deletes can be a Node of another Scope.
- The history guard on `version` stays as it was. It goes through `version_no_overlap`, which leads
  with the Tenant and the Node or Edge, at 10 blocks for three of them.
- The reset of the statements that name a rewound Version, in the same loop, also names the Scope.
  It read the whole `statement` table.
- The delete of the Episode's bound statements was one statement with an `or` between the Episode
  and its Contributions, which no index serves. It is two, one through `bound_statement_episode` and
  one a join through `bound_statement_contribution`.
- The delete of a Retraction's statement is by primary key, `statement_pkey`, and needed no change.
  The statement #282 quotes, a delete of retraction rows by their Episode, is in no migration file.

The README's durations for an Erase Episode across 500 Nodes come from two runs, one at #301 and one
at #377. Their Scope held 50,000 Nodes and 50,000 Edges, each with one Contribution, one Version, two
statements and one bound statement, loaded directly. Beside them were the 500 Nodes, each with one
property, that only the erased Episode held, so the Erasure deleted all 500. Each run timed the same
database twice over, three times, each time after `vacuum analyze`, in a session of its own and in a
transaction that was rolled back, so no time includes a commit. Both ran on PostgreSQL 17.11 in the
test container, with its data on a tmpfs, `shared_buffers` 128 MB, `max_locks_per_transaction` 64 and
`max_connections` 100, on a 48-core machine.

At #301 the database was timed without the four indexes on `statement` and `bound_statement` and then
with them. The load average over one minute was between 1.6 and 1.8.

| Round | Without the indexes | With the indexes | Advisory locks |
|---|---|---|---|
| 1 | 29.0 s | 12.0 s | 501 |
| 2 | 28.8 s | 11.7 s | 501 |
| 3 | 28.9 s | 12.0 s | 501 |

At #377 the database, with those indexes, was timed with the Erasure functions
`erase_episode_rows`, `erase_empty_nodes` and `erase_episode` as they stood before and after #377. The
load average over one minute was between 1.71 and 1.76, 1.79 before the first run.

| Round | Before #377 | After #377 | Advisory locks |
|---|---|---|---|
| 1 | 12.143 s | 1.101 s | 501 |
| 2 | 12.020 s | 1.102 s | 501 |
| 3 | 12.131 s | 1.086 s | 501 |

The median is 12.131 s before and 1.101 s after. The 12 s of the first table is the second table's
"before". The harness for both runs was temporary and is not committed.
