# Kinds, Nodes, Edges and statements

`erase_episode.rs` is described in [Erasure](erasure.md).

- `crates/gnomon/tests/add_episode_verb.rs` is seam 1 for the verb of a root Edge (#434, ADR-0048),
  through `add_episode` with a scripted model. An identical verb, ignoring case and spacing, is cited
  on the held Edge with no model call. A paraphrase or a reversed statement is that Edge when the
  model names it, and keeps its direction and verb. Two verbs between the same Nodes are two Edges,
  also within one Episode. A changed relation ends the old Edge only when the Episode states when.
  The verb is recomputed on Erasure, only an Edge of the Episode's Scope can match, no other Edge
  Kind takes a verb, and `context` returns it. A restatement is kept when the same Episode ends the
  Edge it restates, two statements of one held Edge list it once, and a blank verb keeps the Edge
  without one. A repeat whose stated start leaves the Edge with no verb at its Reference time stops
  there: it keeps its write and that start, and states no end (#630).
- `crates/gnomon/tests/add_episode_contradiction.rs` is seam 1 for the Pipeline's handling of an
  Edge that an Episode states again, and of contradiction between Edges (#33), through `add_episode`
  with a scripted model. A repeat writes only the bounds its Episode stated and borrows the bounds
  of the held Version (#629, ADR-0058). A repeat that states no start leaves the Edge with an
  unknown start after an Erasure or a Retract Episode of the Episode that stated it. A bound the
  repeat stated and the Version already had is its own and outlasts the Episode it matches. A bound
  two Episodes stated stays while either remains. A start the repeat states over the borrowed one
  outlasts the Episode it borrowed from. Each bound the Version can hold is stated and the rest are
  left. A new Edge that is older than the Edge it contradicts ends where that Edge's Version starts,
  and borrows that end: an Erasure or a Retract Episode of the Episode that stated the start leaves
  the older Edge with no end, the end stays while another Episode states the same start, and an end
  the older Edge stated itself is its own and stays (#625). A Correction clipped to the held Version
  borrows the start or the end it was clipped to, or both: an Erasure or a Retract Episode of the
  Episode that stated it leaves the Correction with the bounds its own Episode stated, so it does
  not reach the Edge's other periods outside them, and is open where that Episode stated none. A
  bound the new Edge's Episode stated is the Correction's own, also where it equals the Version's or
  is wider. A Version bound that is unknown is not borrowed. A bound that two Episodes stated stays
  while either remains. A Correction clipped to the end the new Edge borrowed from another Edge's
  Version borrows that end from that other Version too (#624).
  A repeat of an Edge the graph already holds, given an end where another Edge's Version starts,
  keeps that end after the Episode that stated it is gone: a test pins that gap (ADR-0058).
- `crates/gnomon/tests/borrowed_bound.rs` is seam 1 for `gnomon.write_edge_borrowing` and the
  borrowed bound it records (#628, #629): the suppliers of each instant, the merge ranking a
  borrowed bound below every real statement, the refusals, Erasure and Retract Episode in every
  order, `Transaction::write_edge_borrowing`, the Rust call the Pipeline's repeat makes,
  `gnomon.correct_edge_borrowing` and `Transaction::correct_edge_borrowing`, the calls that record a
  Correction over borrowed bounds (#624), and `Transaction::create_edge_borrowing`, the call that
  creates the older Edge with an end borrowed from a Version of another Edge (#625). A Version of
  another Scope is refused for a new Edge as for an existing one. A borrow from another Edge that a
  later transaction wrote, or an Erasure replaced while the borrow waited, is refused as a
  serialization failure, and a Retract Episode or an Erasure of the supplier waits for an open
  borrow. The tests after those are for the
  End of validity (#622), which borrows the end of the Version it ends from the Episodes that stated
  it: erasing or retracting the Episode that stated the end, or the one that wrote the Version,
  leaves the ending open-ended and no row keeps the instant, a ranked merge never holds the borrowed
  end, a Node's ending borrows the same way, and `list_statements` shows the borrowed end only while
  a supplier remains. An ending of two properties borrows from each of two suppliers, and keeps its
  end until the second goes. An ending whose end another Episode moved keeps that move once its
  supplier is erased, in either order of the two Erasures. The Correction's tests come next: a
  Correction reads and lists as one that states the Version's Valid time itself while every Episode
  stands, under latest-wins and under ranked merge, whichever Authority is higher. It stores no
  bound its Episode did not state, it needs a current Version over the borrowed instants and not
  over the open bounds it stores, and an Erasure or a Retract Episode of the supplier leaves it with
  the bounds its Episode stated, whether the supplier or the Correction's own Episode goes first. A
  wider bound its Episode stated is stored under the borrowed one and is left without the suppliers,
  each side apart and under ranked merge too, and no other write borrows on a side it states. Its
  open stored bounds change no read while a supplier stands and no newer statement after, and once
  every supplier is gone it replaces what an older Episode stated about another period, as an End of
  validity does. The Retraction's tests follow (#623): it borrows each bound of its Version from the
  Episode that stated it, of a Node or an Edge, and borrows nothing where the Version has none. It
  stands while either of two Episodes that cited the Version remains, and counts for nothing once
  both are erased or retracted: its Contributions then count in no merge, hold no group of bound
  statements, take no new one and supply no borrowed bound, so that Retract Episode reads as Erasure
  does. A ranked merge never holds its borrowed bounds, and `list_statements` shows them only while
  a supplier remains. A Version can lack the Citation of an Episode that states its value (#587),
  and its Retraction stands while that Episode does, also where the Version cites only a retracted
  Episode. It also stands for an Episode the Version cites that no longer states the value. A
  Retraction that stands only for the Episode that wrote an Edge or a Node with no dates has lost
  its bounds and covers all time, which two tests pin. The tests of a later supplier follow
  (#626): an Episode that states a borrowed instant after the borrow, by a statement that changes
  no bound, a write, a Correction, a repeat or an End of validity, supplies it too, so erasing or
  retracting the first supplier leaves the bound and erasing or retracting both leaves it unstated.
  Adding one changes no read, also at another precision or a lower Authority. Two tests take an Edge
  and a Node through every order of undoing the three Episodes, by Erasure, by Retract Episode and
  by both in turn, under each merge rule, with the later supplier the lowest in Authority. A
  statement of another instant, one of another Edge and one of a retracted Episode supply nothing.
  Seven tests of two of these writes at once end the file. Each takes three Episodes through every
  order of undoing them, as those two do: a Retraction of an Edge and of a Node and a Correction,
  each with a later supplier of one of its bounds, a Correction clipped to a bound an End of validity
  borrowed, a repeat and a Retraction of an Edge that ends at another's start, and a repeat of that
  other Edge.
- `crates/gnomon/tests/kinds.rs` is seam 1 for Kind registration: registering and reading Kinds, and
  evaluating their compiled rules with `jsonb_path_match`.
- `crates/gnomon/tests/nodes.rs` is seam 1 for Nodes: writing a patch of property values citing an
  Episode, the merge order, same-transaction replacement, As-of reads and Citations.
- `crates/gnomon/tests/precision.rs` is seam 1 for bound precision (ADR-0008): a bound stored as the
  start of its period in UTC, an unknown start reading as open, the `uncertain` marker inside and
  outside an imprecise bound's period, a Refinement within the earlier period, a bound outside it
  recorded as a Correction, the earlier Version staying readable As-of before the statement, and a
  later write keeping a refined bound. It also covers a bound taking the precision of what ends or
  begins there (#94): an End of validity at `year`, `month` and `day` of a Node and of an Edge, a
  later value cutting the earlier Version at its precision, a value written inside a Version cutting
  both neighbours at its own precisions and marking a read inside the new start period `uncertain`,
  `state_bound` refining such an end or start as a Refinement, and an Erasure of an unrelated
  Episode keeping those precisions. Where one Contribution ends and another begins, refining the end
  or the start moves the Version's bound and its neighbour's together (#164). A bound a retracted
  Episode stated, or a Correction of a retracted Episode that begins at the bound, is left out of
  what `state_bound` states, as the merge leaves it out (#165). The bound statement insert check
  leaves out a retracted Episode's bound statements too (#181): a live Episode can state, of a Node
  or of an Edge, the bound a retracted Episode stated, as a Refinement, and a start a retracted
  Episode stated does not make a new end empty. A bound stated again in the transaction that moved
  it is judged against that transaction's own statement, so stating it back where the Contribution
  gave it is a Correction.
- `crates/gnomon/tests/ranked_merge.rs` is seam 1 for ranked merge and Authority (ADR-0007): a
  higher-Authority Contribution beating a later lower one where Valid times overlap and each period
  keeping its own winner where they do not, equal Authority falling back to Reference time then
  Recorded time, an Episode with no Authority ranking as 0, every Kind ranking by default, root
  Kinds included, a Note that conflicts with what a person said being held, a Kind taking the
  nearest setting above it, also where it was set to the rule it already inherited, a rule change
  leaving existing Versions alone, and a
  lower-Authority End of validity or bound statement losing and staying held. These tests predate
  Erasure: the ones that show a held statement taking effect delete the higher-Authority Episode's
  rows as the operator and let the Node's next write recompute its current Versions.
  `erase_episode.rs` shows the same through Erasure itself. A bound stated where Contributions meet ranks as one group (#182), on a Node and
  on an Edge: an Episode whose Authority falls between those of two Contributions that meet, or of
  two properties that end together, moves nothing, whether it states the bound earlier or later.
  Erasing or retracting the higher Episode lets the held statement take effect, whether it moves the
  bound earlier or later (#222), and an Episode with Authority at least each Contribution's moves
  both bounds. Retracting a higher-Authority Episode brings back, on a Node, a lower-Authority value
  it outranked, as erasing it does (#222). A held bound statement that another transaction commits
  after a transaction started, on either side, refuses that transaction's bound statement or patch of
  the Node or Edge as a conflict, although it opens no Version (#551). The patch run again leaves the
  Version whole (#259). A bound statement is held only by the Contributions it states: a
  higher-Authority Contribution of another Node does not hold it. A group also takes effect only
  if each of its rows is the statement taken for the bound it names (#576): a lower-Authority
  statement that names the end of one Contribution and the start of the next, where an earlier
  statement of higher Authority already takes the end, is held whole, so no gap or overlap opens, on
  a Node and on an Edge. Of three groups in descending merge order, where A names a bound x, B names
  x and y and C names y, B is held and A and C take effect. Erasing or retracting the Episode that
  took the bound releases the group, and both sides move together. A group held for a lost bound
  still chooses the rule that orders its bound, so the result is the same whenever it is computed,
  including after an Erasure replays the Node. A group held for Authority holds no group below it, and a
  held group's bound is not the bound the Contribution has, so a higher statement can state it again. A latest-wins group that loses one of its bounds is
  not held and takes effect on the others. No Contribution is left with no Valid time (#577):
  where a Retraction or an Erasure releases a held end that lies before a later start of higher
  merge order, or a ranked statement brings an older end back before such a start, the statement
  lower in the merge order is skipped and its group held whole, even one recorded under
  latest-wins, and a rule change and a later write leave it so. Between two latest-wins statements
  the later one is kept. A statement that no other can save is the one skipped, and what it
  outranked is taken, before a statement that another could save is skipped. A bound statement inserted past the write functions, which
  waits for the Node's lock, is judged against what the holder of the lock committed, and is refused
  where the two together leave no Valid time.
- `crates/gnomon/tests/merge_candidates.rs` is seam 1 for the merge's compute step,
  `gnomon.merge_candidates` (ADR-0007, #583). Called on its own as `gnomon_writer`, over the whole
  timeline, it returns the Versions the merge wrote and writes no row. Over a narrower window it
  does not widen, and it states no precision at a bound no Contribution in the window states. The
  merge fills such a bound's precision from the open Version that starts or ends there, not from a
  Version a Refinement or a write closed, nor from another Node's Version at the same instant. With
  the Version table renamed in a new session, compute returns the same candidates while the merge
  fails, so compute reads no Version. A merge calls compute once: the planner does not run it a
  second time to estimate rows, as it did when the merge read it through `unnest`. What
  compute returns for generated cases is held against the reference model in `erase_oracle.rs`
  ([The reference model](reference-model.md#the-compute-step-against-the-model), #584).
- `crates/gnomon/tests/recorded_merge_rule.rs` is seam 1 for the merge rule each Contribution and
  bound statement records (ADR-0055): the rule its Kind had when the row was written, its own, the
  nearest above it or ranked with no setting, on Nodes and on Edges, kept when the rule changes later
  and when an Erasure replays the Node. Where one call stores several rows and `set_merge_rule` commits during it, every row holds
  the rule the Kind had when the call began: a write, a Correction, an End of validity, a Retraction
  and a bound statement. A `set_merge_rule` that commits before a write inserts its Version does
  not fail the write (#548). Each bound statement is judged under its own rule: a held one does not
  choose the rule that orders the others on its bound, one recorded under ranked merge can bring
  back an older end of higher Authority past every bound it names, and a statement group is held or
  applied whole under the rule it recorded, whatever the Kind's rule is later.
- `crates/gnomon/tests/edges.rs` is seam 1 for Edges: an Edge with no property values holding over
  its Valid time and citing its Episode, its values going through Contributions and Versions as a
  Node's do, endpoint Kinds the Edge Kind refuses, endpoints in any Scope the caller can see and
  none in another Tenant, each Edge Version's Sentence or none until the Store stores one, traversal
  As-of an instant with the neighbours' Versions then, a Node with no Versions staying while an Edge
  joins it, the batch As-of read of many Nodes, same-transaction replacement, and ranked merge and
  bound statements on Edges. A Scope's Edges, as the read of a whole Scope returns them, are those joining
  two of its Nodes, with their Sentences. Last, three plan tests in one Scope of 60 Nodes and 120
  Edges with no statistics (`support::graph_plans`), each with nested loops on and off. A traversal
  (#221) reads its Node and its Node's Edges by one index scan of each key and no other Node or Edge
  of the Scope, then each Edge's Version, its Sentence, the neighbour and the neighbour's Version by
  key, so its cost follows the Node's Edges, not the Scope's Nodes and Edges. The batch As-of read of
  3 Nodes, an unknown ID and a Node of a Scope the caller cannot see (#224) reads one index entry of
  `node` for each Node the caller sees and one of `version` for each Version. A read of one Edge,
  and of one Edge Version, reads the Edge, its Version, its Sentence and its two endpoints by key:
  two index entries of `node`.
- `crates/gnomon/tests/reserved_edge_kinds.rs` is seam 1 for the reserved Edge Kinds `same_as` and
  `different_from` (ADR-0012). A fresh deployment, which has granted no one Kind registration, reads
  both as Edge Kinds below `edge`. Each joins `node` to `node` and is symmetric. They read the same
  after the Tenant registers Node Kinds of its own, and in a second Tenant that first appears after
  the migrations ran and registers nothing. The root Kinds and registered Kinds are not symmetric.
  Each reserved Kind joins Nodes of any Kinds. Creating the Edge from B to A after the one from A to
  B returns the same Edge, and its Version then cites both Episodes. A traversal from either Node
  finds it, whether it follows Edges out, in or both, while the root Kind `edge` keeps its
  direction. A reserved Edge from a Node to itself is refused. With the grant, Kind registration
  refuses either name as an Edge Kind, with a definition of its own, below another Edge Kind, or as
  a Node Kind. It refuses a Kind below either, and the merge-rule setter refuses both, so each reads
  back as before. A reserved Edge cites its Episode. A Retraction ends it, and it stays readable
  As-of before. Stating it again from B to A makes the same Edge hold again. Erasing the Edge
  removes it, and either order then addresses one new Edge. Erasing the one Episode that Edge cites
  erases it. Last, two Nodes joined by `same_as` each keep their own values in a read, in the batch
  As-of read and in a traversal.
- `crates/gnomon/tests/statements.rs` is seam 1 for Correction, End of validity and Retraction
  (ADR-0007): a Correction replacing the earlier Version for the same Valid time, an End of validity
  closing what a Version stated at the stated Valid time while it stays current at earlier valid-at
  instants, a Retraction stopping a Version being current, the earlier Version staying readable
  As-of an earlier known-at instant in each case, each statement recording its Episode, an End of
  validity of an Edge leaving it holding no Version whatever property values remain, and, with
  ranked merge on, a lower-Authority statement not ending a higher-Authority Version, staying held,
  and taking effect when the higher-Authority Episode's rows are deleted. These tests predate
  Erasure: the ones that show a held statement taking effect delete an Episode's `contribution`,
  `statement` and `bound_statement` rows as the operator and let the Node's next write recompute its
  current Versions. `erase_episode.rs` shows the same through Erasure itself. Last, a write in a
  transaction that started before another transaction wrote the same Node or Edge is refused with
  `Error::Conflict` and SQLSTATE 40001, whatever committed in between: a bound statement on a Node
  or an Edge, Retract Episode of the Episode that made one or of a Node's only Episode, an End of
  validity or a Retraction (#259). Retract Episode of an Episode whose only statement on the Node is
  a bound statement records no Contribution, and is refused both where it opens a Version and
  closes none and where it closes one and opens none. A held bound statement, which changes no
  Version, refuses the older transaction too (#551). The transaction run again succeeds with the
  merged result. A transaction that started after the other committed, or that wrote the Node
  itself several times, is not refused, and one open while an Erasure commits merges what the
  Erasure left.
- `crates/gnomon/tests/retract_episode.rs` is seam 1 for Retract Episode (ADR-0003, ADR-0007): an
  Episode Retraction closes every current Version, of a Node or an Edge, that cites the Episode,
  whatever other Episodes it also cites (a Valid time split so that one half is shared, a Version
  taking one property from each of two Episodes, and an Edge whose `holds` the creating Episode
  supplies), with the result matched against an Erasure control (#251), and writes no statement. A
  Version another Episode corroborates is left current and unreported, an Erasure replays the
  Episode Retraction, a Version the Episode cites twice is reported once, As-of reads before the
  Episode Retraction still return the Version with no row of the Episode's added or deleted, and a
  second call retracts nothing. It also covers the two criteria ticket #11 names for Retract
  Episode: the lower-Authority Episode's held End of validity or Correction stops counting, so
  erasing the higher-Authority Episode's rows later leaves it without effect (a control runs the
  same sequence with no Retract Episode and shows it ending the plan), and, with ranked merge on,
  retracting a lower-Authority Episode leaves the Version a higher-Authority Episode supplied. These
  tests predate Erasure, so the ones that erase the higher-Authority Episode delete its rows as the
  operator. Two cases write after the Episode Retraction (#196, ADR-0028, #258): a write that cites
  the retracted Episode alone, and one that repeats a value a standing Episode states, are both
  refused at commit and leave no row of it. On a Node the Episode had not touched, a write after
  the Retraction is refused too, and a write made while the Retraction is uncommitted is not, which
  an ignored test shows. A transaction that writes a value citing an Episode and
  retracts it is refused, in either order. A bound statement takes the same commit-time check: one
  that cites a retracted Episode is refused, on a Node and on an Edge, and so is one followed by the
  Episode Retraction in its own transaction. A call that changes no bound and cites a retracted
  Episode stores nothing and succeeds. One that states a borrowed instant stores a borrowed bound
  (#626), so it is refused where the Episode Retraction follows in its transaction.
  Before that commit, the Retract Episode's recompute already leaves out the bound its own
  transaction stated, which is recorded at the same instant as the Episode Retraction.
  A catalog test lists every table with an `episode_id` column and whether it takes the check, so a
  new table fails it (#550). Eight cases run the same setup and a later write twice,
  once with Retract Episode and once with Erase Episode, and compare the Versions on a ranked Node
  and a ranked Edge (#256): a bound statement stated before the Episode Retraction and one stated
  after it, both from a lower Authority, one stated after it at the retracted Episode's Authority,
  and a Correction after it over the retracted Episode's Valid time. Four more do the same for an
  Episode retracted while another outranked it (#258): retracting the other then, on a Node and on
  an Edge where the outranked Episode alone states `holds`, leaves what Erasure of both leaves;
  erasing the other leaves the outranked value withdrawn; and erasing a third Episode that touched
  the Node replays the Episode Retraction. #258's own reproduction, where retracting the other
  Episode was refused, now succeeds, and an As-of read before it still returns the Version. A write
  whose transaction started before a Retract Episode that then committed fails as a conflict, which
  the caller retries: where the Retract Episode closed a Version through an Episode that had only a
  bound statement there, and where it closed none but the write would have let the retracted value
  back. A held bound statement refuses an older Retract Episode, and the Retract Episode of a hidden
  bound statement, which changes no Version, refuses an older `state_bound` (#551). A Kind that
  requires a property does not stop Retract Episode, which leaves the Node or Edge without it as
  Erase Episode does (#549). A later write is then refused only when it takes a required property
  away or creates a Version without it where there was none: one that leaves it missing is accepted
  after a retract and after an erase, on a Node and on an Edge, and `{required: null}`, an End of
  validity and a Retract Version that remove it stay refused. A write is judged against what the
  Node or Edge held just before it, so a write after a Retract Episode in the same transaction is
  accepted, a write that takes away what an earlier write of the transaction put back is refused,
  and neither another Node's Versions nor closed history excuses a new Version. A write judges only
  the Versions it opens, and an open Version that only touches the written Valid time counts as held
  before, because the merge joins it to the new Version. The Versions it opens are chosen under the
  rules the Contributions recorded: a lower-Authority null written under ranked merge loses and is
  accepted, and after the Kind turns back to latest-wins a later null is refused (ADR-0055).
- The Erasure oracle test checks how the merge rules combine Node writes, before its first Erasure
  and after each. On a case of writes alone it also checks the precision and `uncertain` marker of
  each Version's bounds at every step ([Erasure](erasure.md)).
