# Prototype: the merge as one pass over a log

This is a throwaway branch. It asks whether the merge and Erasure rules (ADR-0007, ADR-0008, ADR-0055, ADR-0058) can be stated without suppliers, held groups and a rule recorded on each row. The code is `crates/gnomon-model/src/one_pass.rs`, compared with the reference model in `crates/gnomon-model/tests/one_pass.rs`. `tests/one_pass_edges.rs` covers what that model does not: precision, Corrections and Edges that take bounds from each other. `tests/one_pass_agreed.rs` asserts each agreed change of behaviour as a worked case. It has no database. "Timing on Postgres" below is the one part that does. `docs/adr/0061-the-merge-applies-stored-rows-in-order.md` is a draft of the decision.

## The design

- A write that takes a bound from another Episode stores the instant and the places it may come from. The bound holds while a standing Episode states that instant for one of those places, and otherwise falls back to what the write's own Episode stated. Once it stops holding it does not return. The merge reads no supplier. The prototype records them only so that the tests can compare with ADR-0058.
- A statement of a bound is one row that names every bound it moves. Rows apply in the order they were recorded. One applies whole, or not at all when it is outranked or would leave an empty Valid time. A start refused beside an end of the same repeat is tried once more after it.
- Where two statements cannot both be true, the lower-ranked one gives way and the pass runs again without it. It gives way only if that makes room, so never where the Contribution's own bound is in the way too. Each run holds one more row, so the loop ends.
- A repeat stores a statement for each bound it states, a confirmation too.
- A Kind's rule cannot change while anything is stored. The comparison leaves rule changes out of both sides.

The first idea was a link to the rows a bound came from (commit `3a0e7a1` has it). It differs from today about ten times as often in ordinary histories, because a link misses an Episode that states the same instant later.

## The "lapsed" mark

The mark can be worked out from the log, so Retract Episode updates no other Episode's row. A bound lapsed at the first Retract Episode after it was taken that left no standing Episode stating it, counting the rows recorded by then.

An Erasure still has to store the answer before it deletes rows. Episodes A and B state a date, another Edge takes it, A is retracted, C states it and B is erased. Retracting A must read as erasing it, and where A was erased the bound holds. A history with no B leaves the same rows and Retraction times, and there it has lapsed. So the log alone cannot tell them apart. The row holds the Recorded time of the lapse, if any, and the time up to which the Erasure judged.

Both versions read the same in 600,000 histories with Erasures in the middle, for every set of erased Episodes and every earlier Recorded time. 43,724 of them had both a Retract Episode and an Erasure in the sequence. That comparison was a temporary test and is not in the tree.

## Results

| Histories | Count | Differ from the reference model |
|---|---|---|
| The reference model's own generator | 24,000 | 25 (0.10%) |
| Dense: one Node, many statements of bounds | 60,000 | 181 (0.30%) |

Before repeats stored their confirmations the counts were 6 and 166. The added differences are of two kinds. A confirmation now blocks a change from a lower or an older source. And a confirmed bound stays once its first source is retracted or erased, on either merge rule, which the user agreed on 29 December. They were sorted by rule and by whether anything was erased or retracted, and the smallest case of each sort was read. Not every difference was read.

Of the 60,000 dense histories, 1,006 hold a group for a lost bound in the reference model and 179 hold one for an empty Valid time, so the logic this removes was exercised, the second kind thinly.

In every generated history checked, no date that only erased Episodes stated remained in a read. "Erased" still differs from "never existed" about as often as today: 7,054 against 7,077 of 96,304 Episodes.

## Two Edges, Corrections and precision

There is no reference model for these. The random histories of `tests/one_pass_edges.rs` have two Edges, four Episodes and three to ten operations, with bounds in three precisions. They are held to these statements:

- While no Episode is retracted or erased, every read is that of a Store that copied each instant, to the precision.
- A taken bound holds while any Episode that ADR-0058 would record as its supplier stands.
- No bound shown is one that only erased Episodes stated.
- Retracting an Episode at any point reads as erasing it there, at every later write too.
- Erasing two Episodes one by one, in either order, reads as erasing them at once.
- A read as of an earlier Recorded time never changes unless an Episode is erased.

All of them held in 1,000,000 histories on the final code. In 734,936 of those a bound was taken, in 589,396 a taken bound stopped holding, in 49,679 one could come from both Edges, and 358,209 had a Correction.

The larger runs mattered. The default of 16,000 histories passed while two faults were left, which runs of 400,000 and 600,000 found:

- A repeat took the finest precision on either side of the instant, so it could show another precision than a copy. It now takes the one its Version shows.
- A repeat inherited places from a taken bound that had lapsed, so Retract Episode and Erasure came apart later. Only a bound that still holds now passes its places on.

Hand-written cases state what `precision.rs` and `borrowed_bound.rs` pin. These results differ from the Store:

- A repeat of a held older Edge that states no end loses the end with the Episode that stated it. The Store keeps it, a gap ADR-0058 records.
- The older Edge falls back to a later end its own Episode stated. ADR-0058 leaves this open.
- A later Episode that states the other Edge's start again, while the end still holds, keeps the older Edge's end. ADR-0058 says today that it does not.
- A repeat reads at the precision its Version shows. The Store can read finer. ADR-0058 leaves this open.

Faults were planted in the code to test the tests. Two got past the random histories and are caught only by cases written by hand: letting a higher-ranked statement give way to a lower one, and giving way where that makes no room.

Two choices are not pinned by any test. Where several lower statements stand in the way, the lowest gives way first. The rule that a start and an end of one transaction do not displace each other cannot be reached here, because a repeat of the prototype states one start and one end of a Valid time that is not empty. The Store's repeat can state several, so a real version needs a test.

## Timing on Postgres

`crates/gnomon/tests/proto_one_pass` replaces only the merge. A scratch copy of a test database runs the real write, Retract Episode and Erasure with `merge_versions` and the replay doing nothing but locking. A Rust client then reads the rows, computes the Versions and writes the difference through two prototype functions, in the same transaction. Row-level security, Scopes and locks stay. After each case the whole history (Versions, precisions, values, order of Recorded times, Citations) was the same under both merges.

The pass mark, agreed before measuring: a small write, a long-history write or Retract Episode fails over 1.5 times the current p50 and more than 2 ms slower. A large Erasure fails over 1.25 times. Every case passed with taken bounds in a separate table. p50 in ms, commit included:

| Case | SQL | Rust | Ratio |
|---|---|---|---|
| Write, Node of 10 Contributions | 9.7 | 9.4 | 0.97 |
| Write, Node of 500 | 19.9 | 10.4 | 0.52 |
| Open-ended write, Node of 500 | 66.7 | 18.3 | 0.28 |
| Write rewriting 200 Versions | 129 | 131 | 1.01 |
| Write, Edge of 500, a fifth of writes borrowing | 50.4 | 33.5 | 0.67 |
| Retract Episode, 500 Nodes | 6184 | 1103 | 0.18 |
| Erase Episode, 500 Nodes | 23940 | 5127 | 0.21 |
| Retract an early Episode, Node of 500 | 136 | 36 | 0.26 |
| Erase an early Episode, Node of 500 | 2404 | 241 | 0.10 |

Writes are from the second run (load 8 to 12, 22 cores), the other rows from the first (load 12 to 18). In the first run the write ratios were 0.97, 0.78, 0.23, 0.81 and 0.56, though the SQL times themselves moved by up to 2.2 times between runs.

Taken bounds on the row and in a table of their own took the same time (ratios within 0.11 of each other on writes, except 0.81 and 1.40 on the 200 Version rewrite in the first run, 1.01 and 1.03 in the second). Retract Episode and Erasure were not timed with them on the row. A first version of the on-row query looked up supporters for rows that took nothing and cost 2.2 s on a Node of 500, so that lookup must be guarded.

A shared advisory lock on the Episode costs 0.002 ms inside a write function, and about 0.1 ms as its own round trip on this machine.

A write makes 6 round trips against 4, Retract Episode 7 against 4 and Erasure 6 against 4.

Not measured:

- Network latency. The server was on loopback.
- Writes that run at the same time. The Node's lock is now held over three more round trips and the computation.
- Stated Refinements, Corrections and Retractions of Versions in the data, latest-wins Kinds, and batches of writes. The Rust merge has no rule for a Retraction with nothing left to retract.
- Erasure or Retract Episode of an Episode that supplied a taken bound.
- Sentences, embeddings, Summaries and Communities.
- A real disk. `fsync` was off.

The prototype's apply function is granted to a caller role, so that role can write any Version and Citation. ADR-0009 rules that out. A real version needs an answer to it.

## What a real version still has to answer

- An Erasure and Retract Episode must find and recompute each place that took a bound from a place they change. That needs an index on the places a bound may come from.
- An Erasure updates taken bounds on other Episodes' rows, which are otherwise never updated. A table of their own is the alternative.
- A write and a Retract Episode can miss each other (ADR-0028, and F2 of the audit). Taken bounds widen this. The lock that closes it has no design yet.
- The merge runs in SQL inside definer functions today. Where it runs, if it is Rust, and who may write its result (ADR-0009) is open.
- Writes that run at the same time, locks, Scopes and row-level security are not covered. Nor are Aliases.
- A vaguer date still replaces an exact one it agrees with, as today.
- The hand-written cases were written from the Store's tests by reading. The Store's own suite has not run against this design.

## Running it

    cargo test -p gnomon-model --test one_pass
    GNOMON_MODEL_CASES=1000000 cargo test --release -p gnomon-model --test one_pass_edges -- --nocapture
    GNOMON_MODEL_CASES=60000 cargo test -p gnomon-model --test one_pass classify -- --ignored --nocapture
    GNOMON_MODEL_CASES=24000 cargo test -p gnomon-model --test one_pass measure_usual -- --ignored --nocapture
    GNOMON_TEST_POSTGRES_ARGS="-c fsync=off" cargo test --release -p gnomon --test proto_one_pass -- --ignored --nocapture
