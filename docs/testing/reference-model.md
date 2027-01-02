# The reference model

`crates/gnomon-model` is a Rust model of the merge and Erasure rules of ADR-0007. It is the only
oracle the property tests of `crates/gnomon/tests/erase_oracle.rs` compare the database against.
Property tests of the model state its rules. ADR-0031 records the decision and what the model
covers.

## The model of the new Store core

The new core (#757) gets a second model, which replaces this one at the switch (ADR-0066). Its rules
are in `crates/gnomon-model/src/statement/RULES.md`. The data types that it shares with the merge
function are beside them in `mod.rs`, which says where each side lives and how it uses them. A change
to a merge rule changes `RULES.md` first, and then both sides, each written from that text.

- `crates/gnomon-model/src/statement_model.rs` is the model, behind the feature `model`, which is on
  by default. `belief` computes what is believed about a Node or an Edge, and `call` what a call
  stores, or why it is refused. They cover every kind of Statement and every call.
- Five test files of `crates/gnomon-model/tests` check it on cases worked out by hand from
  `RULES.md`. `statement_nodes.rs` has belief from Contributions, `statement_kinds.rs` belief from
  Corrections, Retractions, Ends of validity and Bound statements, `statement_edges.rs` belief about
  an Edge and from a Replacement, `statement_aliases.rs` the Aliases, and `statement_calls.rs` the
  calls. They write a history with the helpers in `support/mod.rs`. The command under "Running the
  model's tests" runs them too.
- `statement_properties.rs`, beside them, holds the property tests, which "The promises of the new
  model" describes.
- `statement_dates.rs`, also there, checks the period that a date covers, which `mod.rs` lays out
  for both sides. The comparison below cannot find a fault in it, because both sides would share the
  fault. So its property test takes the calendar of the `jiff` crate as the independent source.
- `crates/gnomon/src/merge/against_model.rs` compares the merge function with the model on random
  histories, with no database.

Each case is a list of calls, mostly about one of two Nodes or about two of three Edges, which can
replace each other. Every kind of call is drawn. Each is made from what is believed when its turn
comes, so the history holds only what calls can store. Some callers saw something other than what is
believed, such as nothing where a value is read, so each refusal is reached too. Episodes can write
more than once, wait to be processed, and be retracted or erased between two calls. At each call the
test asks both sides for belief now, and for what the call stores or why it is refused. At the end it
asks both for belief at every known-at where the answer can change. All of it is compared with `==`.

One case in five is mostly about Aliases. Their names come from a short list with spellings that
differ only in case or in outer spaces, letters outside ASCII among them, and with names that look
alike and are two Aliases, such as `Straße` and `STRASSE`. Both sides compare names with the same two
functions of Rust's standard library, as `RULES.md` says to. So the comparison checks where each side
uses them, and not the functions.

The test takes 5,000 cases on a new random seed each run, and `GNOMON_MODEL_CASES` sets that number
here too. 0 fails, because it would compare nothing. Run a long search with `cargo test`, because
nextest ends a test after 180 s:

```sh
GNOMON_MODEL_CASES=100000 cargo test -p gnomon --lib merge::against_model
```

A failure prints the shrunk history in stored order, the call if the sides differ on one, and what
each side gives. Work out the right answer from `RULES.md` alone, and then fix the side that is
wrong. If the text allows both answers, change the text first. Keep the history as a named test of
the side that was wrong, because proptest saves no failure to a file:

| The history is about | The merge function, in `crates/gnomon/src/merge` | The model, in `crates/gnomon-model/tests` |
|---|---|---|
| belief from Contributions | `tests.rs` | `statement_nodes.rs` |
| belief from a Correction, a Retraction, an End or a Bound statement | `tests/correction.rs`, `tests/retraction.rs`, `tests/end.rs` or `tests/bound.rs` | `statement_kinds.rs` |
| belief about an Edge | `tests/edge.rs` | `statement_edges.rs` |
| belief from a Replacement | `tests/replacement.rs` | `statement_edges.rs` |
| belief about Aliases | `tests/alias.rs` | `statement_aliases.rs` |
| what a call stores, or why it is refused | `tests/call.rs` | `statement_calls.rs` |

`the_generator_reaches_each_rule_call_and_refusal` counts, on one fixed seed, the cases that reach
each rule, and each call with each of its refusals. It fails when fewer than 100 reach one, or 20 for
those listed in `RARE`. A rule goes in that list only once a small fault in it was seen to fail the
comparison in every one of several runs, because a fault often shows in only some of the cases that
reach its rule. For most rules it changes the data that the rule reads, such as the mark on a date
from the Reference time, and counts the cases where that changes what the model believes. A rule
about a property counts when it is reached on a Node or on an Edge. `reach/edges.rs` counts what only
an Edge or a Replacement has, and `reach/aliases.rs` the Aliases. A new kind of Statement or call in
the generator gets a line there, and a line in `against_model/text.rs`, which prints a failing case.

`reach/repeats.rs` counts the repeats whose dates a later rejection would change, if a repeat used
it. `RULES.md` works out a Contribution with only the rejections stored before it. Each count works
out the dates that one repeat would have if it broke that rule in one way, and asks whether belief
with those dates differs. The ways are to use a later Correction or a later Retraction of its
source, to look at an End or a Replacement with its dates in belief, to look at when its Edge holds
in belief, and to take a date that a later Correction marks. A case where the dates that the repeat
has now, once stated, already change belief is not counted, because it cannot tell.

Calls in any order rarely reach some rules. `aimed` in `against_model/generator.rs` has a list of
calls for each of those. Half of the time a list about one property is about a property of an Edge
that was first said to hold. A new rule that a small fault can break unseen gets a list there.

### The promises of the new model

`statement_properties.rs` states the promises of ADR-0066 about the model alone. Each property
compares belief about every Node and Edge of a case. The first three do so at each known-at where an
answer can change, the instant before it, and now. Each test named here passes one function to
`holds`, and the doc comment on that function is the exact statement: `retract_reads_as_erase`,
`erasures_commute`, `a_write_changes_no_earlier_read` and
`belief_changes_only_when_something_is_recorded`, in the order below.

- `retract_episode_reads_as_erase_episode_from_then_on`. From an Episode Retraction on, belief is
  what an Erasure of the Episode leaves, whatever was written after the Retraction. Before it, a
  Retraction changes no read and an Erasure can.
- `erasures_give_the_same_reads_in_any_order`, of Episodes, Nodes and Edges.
- `a_new_write_never_changes_an_earlier_known_at_read`. Earlier means before the write's Recorded
  time, which is when its Episode arrived if that was still waiting to be processed.
- `belief_changes_at_no_known_at_but_a_recorded_time_or_a_retraction`. At any other known-at, belief
  is what it was at the latest of those instants. This is the part about belief of the fourth
  promise, that the history read agrees with a read at each known-at. The model has no history read,
  so the promise about the read itself belongs to #770.

A case is up to 19 writes about three Edges and two Nodes, by up to five Episodes. Each write is a
call that the model accepts on what is believed then, or an Episode Retraction. What an Erasure
leaves is written in the test, from #757. Each property takes 5,000 cases, and `GNOMON_MODEL_CASES`
sets that number:

```sh
GNOMON_MODEL_CASES=100000 cargo test -p gnomon-model --test statement_properties
```

`the_generator_reaches_what_the_properties_are_about` counts cases on one fixed seed, and fails when
fewer than 100 of 2,000 reach one of these:

- a Correction, a Retraction, an End of validity, a Bound statement or a Replacement changes belief
- a Node has an Alias at the end
- an Episode waited to be processed, so that a write has an earlier Recorded time than the one before
  it
- an Episode Retraction changes belief
- an Erasure of an Episode changes belief
- an Erasure of an Edge changes belief about another Node or Edge

It does not count what a Contribution changes, nor an Erasure of a Node. Nor does it count a repeat
whose dates a later rejection would change. Few cases have one that shows in belief: 9 of the 2,000,
measured for #811.

The rest of this page is about the model of the core on `main`.

## Running the model's tests

```sh
cargo nextest run -p gnomon-model
```

They need no database and no Docker. `cargo nextest run --workspace` runs them too, so both test
jobs of CI do ([What CI runs](ci.md)).

- `crates/gnomon-model/tests/model.rs` checks behaviour through the model's public interface, on
  cases small enough to work out by hand. The counter-examples that the properties found are named
  tests here.
- `crates/gnomon-model/tests/properties.rs` holds the property tests.

Each of T1 to T9 and T1b takes 5,000 generated cases, on a new random seed each run.
`GNOMON_MODEL_CASES` sets that number. Run a long search with `cargo test`, because nextest ends a
test after 180 s. A change to the merge or to a bound statement's rule is searched at 100,000 cases
before it merges (#630):

```sh
GNOMON_MODEL_CASES=100000 cargo test -p gnomon-model --test properties
```

The root `Cargo.toml` builds this package with `opt-level = 3` in the test profile, which makes
the properties about ten times as fast.

A failing property prints a shrunk case. proptest saves no failure to a file, so a counter-example
is kept by writing it as a named test in `tests/model.rs`.

## What the properties claim

Each compares reads of the model at every known-at instant, valid-at day and Node of a case. The
doc comment on each function in `properties.rs` is its exact statement. A case starts under ranked
merge, the default (ADR-0034), or under latest-wins, and can change the rule partway (ADR-0055).
Each Contribution and bound statement records the rule in force when it was stored. At each day the rule of the latest recorded Contribution in effect
orders the values there, and each bound statement is judged under its own rule.

- **T1** (`t1_retract_episode_reads_as_erasure`). From its Recorded time on, Episode Retraction
  gives the same reads as an Erasure of the Episode, under any other Erasures.
- **T2** (`t2_lower_authority_end_of_validity_never_ends_a_higher_value`). Where the rule there is
  ranked, the winner where a higher-Authority Contribution is in effect, by the Valid times its
  bound statements leave it, is never a null of a lower-Authority End of validity.
- **T3** (`t3_held_end_of_validity_takes_effect_after_erasure`). An End of validity held back only
  by one Episode takes effect once that Episode is erased, where erasing it changes neither the
  rule at the day nor which other Contributions are in effect there.
- **T4** (`t4_erasures_commute`). Erasing two Episodes in either order gives the same reads.
- **T1b** (`t1b_retract_episode_reads_as_never_existed`). From its Recorded time on, Episode
  Retraction gives the same reads as if the Episode never existed, under five hypotheses: it is
  the Episode's first Retraction, no later batch cites the Episode, and no other Episode ended a
  Version, or stated a bound of one, repeated one or retracted one, of a Node the Episode
  contributed to or stated a bound of before the Retraction. A repeat borrows a bound from the
  Episodes that stated it, and a Retraction borrows both and stands while any Episode that cited
  its Version does, so without the Episode each has no Version to act on, or another one
  (ADR-0058).
- **T5** (`t5_a_rule_change_reaches_a_value_only_where_something_new_is_stated`). Leaving a rule
  change out gives the same value wherever neither sequence has a Contribution in effect recorded
  after it, nor a bound statement of that Node recorded after it.
- **T6** (`t6_the_latest_recorded_contribution_in_effect_chooses_the_rule`). The winner is the
  greatest under the rule in force when the latest recorded Contribution in effect was written,
  read from the sequence rather than from the stored row.
- **T7** (`t7_the_versions_are_the_reads_grouped_and_cite_each_episode_that_states_their_value`).
  `runs` agrees with the reads: every day with a value is in exactly one Version holding that read,
  a day without one is in none, two Versions that meet hold different values, and a Version cites a
  property and an Episode exactly when a Contribution of that Episode in effect on one of its days
  states the Version's value for it. ADR-0007 records both rules.
- **T8** (`t8_a_borrowed_bound_holds_only_while_a_supplier_remains_and_no_statement_beats_it`). A
  repeat borrows the bounds it needs, an End of validity the end of the Version it ends, and a
  Retraction both bounds of the Version it retracts, from the Episodes that stated them, one
  borrowed bound statement for each (ADR-0058). Under any step of Erasures and any read, a bound of
  a Contribution with borrowed bound statements is the instant borrowed while an Episode that
  supplied it remains and nothing else is stated for the bound, whatever the Authority of that
  Episode. A real statement that counts gives the bound instead, and with no supplier left the
  Contribution has the bound it would have with its borrowed statements left out, so the borrowed
  bound is unstated.
- **T9** (`t9_equal_authority_reads_as_latest_wins_where_no_bound_is_stated`). Where every Episode
  has one Authority and no sequence changes the rule or states a bound, by a statement or by a
  repeat, a Kind nobody set gives the reads a latest-wins Kind gives (ADR-0034). A stated bound is
  left out because ranked merge orders it by Reference time and latest-wins by Recorded time alone
  (ADR-0007).

Four more tests assert that proptest finds a counter-example to T1b with fewer hypotheses:
`never_existed_without_hypotheses_is_found_false`,
`never_existed_without_the_end_of_validity_hypothesis_is_found_false`,
`never_existed_without_the_repeat_hypothesis_is_found_false` and
`never_existed_without_the_retraction_hypothesis_is_found_false`. They run fixed seeds 0 to 7, so
their result does not change from run to run, and each seed has up to 50,000 cases to find one. A
seed took at most 13,683 cases without the hypothesis on Ends of validity and 1,111 without the one
on repeats. A further test, `the_generator_reaches_repeats_that_borrow_and_repeats_that_do_not`,
fails when the generator draws too few cases with a repeat that borrows a bound, one that borrows
from two Episodes, one that states a bound as the Version has it, one that states another over the
Version, one the model refuses, an End of validity that borrows the end of its Version, a Retraction
that borrows a bound, one with nothing left to retract, and a later write or statement that
supplies a borrowed bound, so that none of T1, T1b and T8 holds for want of a repeat, an ending, a
Retraction or a later supplier. An Episode that states an instant already borrowed on a place
becomes a supplier of it, unless it is retracted (ADR-0058, #626).

A repeat in the model, `Tx::Restate`, is a repeat of the Version of a place that holds at a day. It
states the Version's values. Each bound of the Version that the Episode states as the Version has
it is its own, on its Contribution, and each other bound is borrowed, unless the Version leaves it
unknown, which borrows nothing. A bound the Episode states that differs, and that the Version can
take, is then stated over the Version as a statement of a bound is. This is what `restate` in
`crates/gnomon/src/pipeline/contradict.rs` writes, over `gnomon.write_edge_borrowing`. The
suppliers of an instant are each Episode that states it now, by its own bound or by a bound
statement that counts, a borrowed one among them. A borrowed bound ranks below every real statement
and is never held, and a statement made by the same transaction is its own group.

An End of validity in the model, `Tx::EndValidity`, stores only its own instant: its nulls start at
the day and state no end. The end of the Version it ends is borrowed, with one borrowed bound
statement for each Episode that states it now and each null, as `gnomon.write_ending` does through
`gnomon.borrow_bound`. A Version with no end borrows nothing. Erasing or retracting every supplier
leaves the nulls open-ended, so they cover all later time, which is not the history without the
Episode and is why T1b assumes no End of validity of another Episode
(`erasing_or_retracting_the_episode_that_stated_the_end_leaves_the_ending_without_it` shows it).

A place of the model is a Node or an Edge, since the merge is the same. The Store borrows for a
repeat only on an Edge, so `Case::edge_places` names the Edges whose Versions a case writes, and the
model removes an Edge as the Store does, once no Episode with a Contribution to it remains. Each
Edge place starts with the Contribution of `holds` that created it, of the first Episode of its
Scope over all time, as the Store creates an Edge (ADR-0007). No read returns `holds`, but a
statement of a bound the Edge leaves unknown names that Contribution too. Under ranked merge such a
statement by an Episode of lower Authority than the writer's is held whole (#182) until the writer
is erased or retracted, which
`a_ranked_statement_over_an_unknown_bound_is_held_by_the_episode_that_wrote_the_edge` shows in the
model and against the database. A long run of #630 found this as a disagreement: the model then left
that Contribution out.

## How much 5,000 cases find

The rarest fault known is the one that T1b's hypothesis on Ends of validity guards against. Without
that hypothesis, seeds 0 to 255 of the generator took a median of 3,312 cases to fail and at most
27,693, and 88 of the 256 (34%) needed more than 5,000. So a run at the default count misses a
fault that rare about one time in three. (Before an End of validity borrowed its end, #622, the
median was 1,098, the most 10,432 and 19 seeds (7.4%) needed more than 5,000.) The named tests in
`tests/model.rs` pin the known counter-examples whatever the seed.

## Running the oracle test

```sh
cargo nextest run -p gnomon --test erase_oracle
```

The test needs Docker, as the other database suites do ([Running the database suites](running.md)).
It calls the model in process, through `mod oracle`. A case that starts under ranked merge leaves
its Kinds with no setting, so the database's default is compared with the model's (ADR-0034). The
cases share a database, so each first deletes the settings an earlier case made.

The extended cases add Ends of validity, Episode Retractions, merge rule changes in both directions,
bound statements, writes to the Edges, repeats of an Edge's Version, Retractions of a Version of
a Node or an Edge and restatements of a borrowed instant to the sequence. The Edges
have a Kind of their own that states a `label` and `tags`, the model's name and Aliases, since the
Store reserves `name` and `aliases` for Nodes, and its merge rule follows the Nodes' Kind. A repeat
is made through `Transaction::write_edge_borrowing` and `state_edge_bound`, in one transaction, as
`restate` of the Pipeline does. The test reads each Edge as it reads each Node and compares it with
the model's place for it. A write of an Edge before a repeat gives it a Version to repeat in most
cases. A repeat the Store refuses, because no Version holds at its day, rolls back whole and is
counted as refused. A repeat stops stating its bounds once its first statement leaves no value at
its day, and keeps what it wrote so far: the model, the test and `restate` of the Pipeline all do
this (#630). Stating the end on the stretch that holds no value there would be refused, and the
whole repeat with it. Repeats state bounds under either merge rule. Before the first Erasure and
after each, the test recomputes the whole timeline of every remaining Node and Edge and fails if
that changes a Version (ADR-0055). After each Erasure they run the same no-residue checks as the
cases of writes alone ([Erasure](erasure.md)). They run 32 cases by default, and
`GNOMON_ORACLE_CASES` sets that number:

```sh
GNOMON_ORACLE_CASES=300 cargo test -p gnomon --test erase_oracle \
  as_of_reads_with_ends_of_validity_and_episode_retractions_agree_with_the_model -- --nocapture
```

`.config/nextest.toml` gives each test of the binary eight minutes (a 60 s `slow-timeout`,
terminated after 8). A case takes about 3.5 s alone on the 48-core machine, and more under a full
run's load, so a run of more than about 100 cases can pass that limit: run a longer one with
`cargo test` as above. A case opens one admin connection and one writer session for its checks,
and reads each step in one transaction: with a connection for each check and a transaction for each
read, a case took about 10 s. The test prints how many transactions of each kind the Store accepted
and refused, how many cases store a borrowed bound in the model, and the time spent in the model.

The extended generator also runs the model, once for each End of validity it draws, on the case's
sequence up to that statement. From the reads at step 0 after the last of those transactions it
picks a Node and a day where one Version holds at the day and the day before, which is where the
model accepts an End of validity. One in five it picks a Node and day where none does instead, so
some are refused. Where there is no Node and day of the kind wanted, it takes one of the other kind.
A restatement of a borrowed instant picks one that the model holds as borrowed on the sequence
before it. It cites an Episode of that Node's or Edge's Scope that is not yet retracted, one that
does not supply the bound yet where the scope has one, so the Episode becomes a supplier (#626).
It is a statement of the bound of a Version that has the instant, with that Version's precision, so
it moves nothing, or a write that states the instant. It has a weight of 6, beside 6 for a repeat.
Half of them are aimed, so that a read depends on the supplier: at a bound that one Episode borrowed
from another for a value it states, with the earlier suppliers' Erasures moved to the front. Where
no such bound is there, a write of an Edge by one Episode and a repeat of it by another go in first.
A Scope of an extended case has one to three Episodes, so the later supplier can be a third one. In
3,000 cases drawn on the model alone, 325 had a third Episode supply a bound later, and in 288 of
those a read depended on it.
An End of validity the generator aims cites an Episode not yet retracted too, where its Node's Scope
has one. It never comes first in the sequence, so there is always a read to aim at. The generator's
runs are left out of the time in the model that the test prints. A run with `GNOMON_ORACLE_CASES`
set to 32 or more fails unless at least half of the Ends of validity were accepted and some were
refused, at least half of the repeats and of the Retractions of a Version were accepted, one case in
ten stores a borrowed bound, and in one case in 32 a third Episode supplies one later. A default
run, as in CI, only prints the tally, since at 32 cases the Ends of validity would fall short by
chance in about one run in a hundred, and the later suppliers in about three.

## The compute step against the model

`erase_oracle.rs` also holds the merge's compute step, `gnomon.merge_candidates`, against the model
(`the_compute_step_gives_the_versions_the_model_gives_over_the_same_window`, #584). The model's
`runs` groups the days of a window into Versions: days in a row on which a Node holds equal values
share one, whichever Contributions give them, and a day with no value is in none. A Version cites
every Episode whose Contribution in effect on one of its days states its value. T7 states the same
of the model alone.

ADR-0007 records both rules of `runs`: a current Version covers a run of instants on which a Node
holds equal values, whichever Contributions give them, and it cites every Episode with a
Contribution in effect over part of it that states a value it holds, whether that Contribution won
or not. The model takes the winner of each day from its own point-wise merge, not from the SQL's
segments, and groups and cites from there. The Store's stored Citations do not yet follow the rule
in one case (#587): a Version kept current gains Citations only for the Contributions the current
step records.

The property claims that for each Node of an extended case, at every Recorded time the sequence
produced and over each window, compute returns those Versions, with the same Valid times, values and
Citations. Each case takes the whole timeline and three generated windows. It runs before any
Erasure. It compares no precision, which the model does not have (#343), no Citation's place,
`fresh` mark or the Episode times it carries, and no Edge. Citations are compared as a set of
property and Episode, so one Episode that compute cites twice for one property, `fresh` and not,
counts once. The property checks what compute returns, not the Citations the merge stores, which
differ in the case of #587. The cases now write Edges, but an Edge holds whether or not a write
stated a value, so compute returns Versions of an Edge with no value that the model does not hold.
The property compares the Nodes only, and the Edges' Versions are compared through the reads of the
oracle properties.

A property that reads each day finds a value on the wrong day. This one also compares where each
bound falls, to the microsecond, and which Episodes are cited. The older two properties compare no
Citation. They were not blind to a moved end either: with an end moved one microsecond early, the
writes-only one failed through its precision check, which rebuilds each bound from whole days.

A case takes about 0.4 s, so it runs 128 by default, in about 50 s alone.
`GNOMON_ORACLE_CASES` sets that number too. The test prints how many cases reach each shape it is
there for, and a run of 128 or more fails when a share falls below a floor set from a run of 2,048
(`Shapes::assert_reached`). The last 2,048 cases, as four runs of 512 side by side, made 178,212
comparisons in 345 s with no disagreement. They ran before the sequences of #577 were appended:

| Shape | Cases of 2,048 |
| --- | --- |
| more than one Version | 1,737 |
| two Versions that meet | 1,405 |
| two Versions with days between them | 1,397 |
| a Version citing two Episodes for one property | 511 |
| a rule change | 889 |
| a stored bound statement | 1,701 |
| the state of #576 | 512 |

The model groups the days up to day 34 and reads that day as the open end, so every bound a case
states has to lie between day 1 and day 32. The property fails with `a bound off the axis` when the
generator breaks that, which is a fault of the test and not of the Store.

Three states are ones the generator does not reach by chance, in none of 2,048 cases. It appends a
sequence that builds one to 7 cases in 10 (`APPENDED`):

- `state_576`, a group that states both sides of a boundary held because one of its rows lost its
  bound to a statement above it (#576). Its sequence ends 3 cases in 10.
- `released_577`, a group held so that no Contribution is left with no Valid time, first after a
  Retraction, which released a statement (#577). Its sequence ends 2 cases in 10.
- `restated_577`, such a group first held after a statement of a bound, where bound statements
  alone reordered a bound (#577). Its sequence ends 2 cases in 10.

A run of 640 cases reached them in 169, 103 and 123 (0.26, 0.16 and 0.19), with 71,124
comparisons and no disagreement.
Twelve runs of 128 cases, each from its own random seed, reached them in shares of:

| State | Least | Median | Most | Floor |
| --- | --- | --- | --- | --- |
| `state_576` | 0.22 | 0.27 | 0.33 | 0.05 |
| `released_577` | 0.15 | 0.18 | 0.23 | 0.05 |
| `restated_577` | 0.12 | 0.14 | 0.20 | 0.02 |

`Shapes::assert_reached` fails a run of 128 or more cases when a share is below its floor. The seed
is random, so a floor near a true share fails by chance: at 0.05, `restated_577` would fail about one
run in 4,000. The sequences state each bound as a change: the model stores
nothing for a statement of the bound a Version already has, and the Store keeps one of another
precision as a refinement, where it can take the bound from a lower group, so
`the_shape_of_576_states_a_bound_that_changes_where_the_case_already_ends_the_version` holds a case
where other writes of the case already end the Version at that day.

No Contribution of a case may be left with no Valid time (ADR-0008, #577). After each transaction
and after each Erasure, the test reads both bounds of every Contribution of the case's Nodes and
Edges that a bound statement names, with `gnomon.contribution_bound`, and fails if a start is at or
after its end. The property over the compute step also fails if the model leaves one empty after any
number of transactions. The sequences of #576 and #577 have tests of their own, two each:
`compute_and_the_model_agree_on_the_sequence_of_576`, `..._under_mixed_rules`, where a rule change
makes the latest statement that counts choose the order,
`compute_and_the_model_agree_on_the_sequence_of_577` and `..._of_bound_statements_alone`.

```sh
GNOMON_ORACLE_CASES=2048 cargo test -p gnomon --test erase_oracle the_compute_step -- --nocapture
```

## Changing the model

A change to the merge or Erasure rules, in the SQL or in ADR-0007 or ADR-0008, updates the model and
its properties in the same pull request (`CODING_STANDARDS.md`). The oracle test fails while the SQL
and the model disagree.

- `crates/gnomon-model/src/lib.rs` is the model: point-wise, for each property and valid-at day,
  the winner among the Contributions in effect, and `runs` over those days. Recorded time is the
  order of the transactions, and every transaction has committed. Its only dependency is the
  standard library.
- `mod oracle` in `erase_oracle.rs` turns the test's case into the model's `Case` and the model's
  reads and runs into the Store's shape. A change to the model's public types changes it.
- A new rule goes into `properties.rs` as a function of a generated case, with a test that passes it
  to `holds`. A rule that needs input the generator does not make changes the generator there, which
  has the shape of the one in `erase_oracle.rs`.

A change to what a property claims, as against how it is checked, is called out in the pull request
body, because a wrong statement can still pass.

Precision, Correction and `holds: null` are not modelled yet, nor is a repeat of a Node, which
borrows nothing. Of `holds`, the model has the Contribution that creates an Edge place,
one for each write and repeat of it, and the null of an End of validity or a Retraction of it. It
takes an End of validity, a repeat, a statement of a bound and a Retraction only where a Version
with values holds, though the Store also takes some of them on an Edge's Version with none.
`borrowed_bound.rs` tests a Retraction of such a Version. The test's precision check,
`support/bounds.rs`, stays outside the model and runs on cases of writes alone.
