# Prototype: the merge as one pass over a log

This is a throwaway branch. It asks whether the merge and Erasure rules (ADR-0007, ADR-0008, ADR-0055, ADR-0058) can be stated without suppliers, held groups and a rule recorded on each row. The code is `crates/gnomon-model/src/one_pass.rs`, compared with the reference model in `crates/gnomon-model/tests/one_pass.rs`. `tests/one_pass_edges.rs` covers what that model does not: precision, Corrections and Edges that take bounds from each other. It has no database, and nothing here measures speed. `docs/adr/0061-the-merge-is-one-pass-over-the-stored-rows.md` is a draft of the decision.

## The design

- A write that takes a bound from another Episode stores the instant and the places it may come from. The bound holds while a standing Episode states that instant for one of those places, and otherwise falls back to what the write's own Episode stated. Once it stops holding it does not return. The merge reads no supplier. The prototype records them only so that the tests can compare with ADR-0058.
- A statement of a bound is one row that names every bound it moves. Rows apply in the order they were recorded. One applies whole, or not at all when it is outranked or would leave an empty Valid time. A start refused beside an end of the same repeat is tried once more after it.
- A Kind's rule cannot change once anything is stored. The comparison leaves rule changes out of both sides.

The first idea was a link to the rows a bound came from (commit `3a0e7a1` has it). It differs from today about ten times as often in ordinary histories, because a link misses an Episode that states the same instant later.

## Results

| Histories | Count | Differ from the reference model |
|---|---|---|
| The reference model's own generator | 24,000 | 6 (0.03%) |
| Dense: one Node, many statements of bounds | 60,000 | 182 (0.30%) |

Of the 60,000 dense histories, 1,006 hold a group for a lost bound and 179 hold one for an empty Valid time, so the logic this removes was exercised, the second kind thinly.

In every generated history checked, no date that only erased Episodes stated remained in a read. "Erased" still differs from "never existed" about as often as today: 7,075 against 7,077 of 96,304 Episodes.

The breakdown below is of the first version, commit `3a0e7a1`, which had 186 differences. The final one has 104 and 78 in place of 103 and 83:

- 103 are in histories where the reference model holds a group to avoid an empty Valid time. Statements contradict each other there and the two designs keep different ones. Not each was read.
- 83 are in other histories. Leaving out one deliberate change, storing a statement that confirms the bound a Version already has, brought the same count to 17. Storing it keeps the bound once the Episode that first stated it is gone, which ADR-0058 lists as a gap. It also lets a high-Authority confirmation block a later low-Authority change, with nothing erased. The switch used for that run is not in the code.
- The 17 were not all read. One lost a start that a standing Episode stated, which led to the retry above.

## Two Edges, Corrections and precision

There is no reference model for these. The random histories of `tests/one_pass_edges.rs` have two Edges, four Episodes and three to ten operations, with bounds in three precisions. They are held to these statements:

- While no Episode is retracted or erased, every read is that of a Store that copied each instant, to the precision.
- A taken bound holds while any Episode that ADR-0058 would record as its supplier stands.
- No bound shown is one that only erased Episodes stated.
- Retracting an Episode at any point reads as erasing it there, at every later write too.
- Erasing two Episodes one by one reads as erasing them at once.
- A read as of an earlier Recorded time never changes unless an Episode is erased.

All of them held in 1,000,000 histories on the final code. In 734,749 of those a bound was taken, in 589,380 a taken bound stopped holding, in 49,258 one could come from both Edges, and 358,387 had a Correction.

The larger runs mattered. The default of 16,000 histories passed while two faults were left, which runs of 400,000 and 600,000 found:

- A repeat took the finest precision on either side of the instant, so it could show another precision than a copy. It now takes the one its Version shows.
- A repeat inherited places from a taken bound that had lapsed, so Retract Episode and Erasure came apart later. Only a bound that still holds now passes its places on.

Hand-written cases state what `precision.rs` and `borrowed_bound.rs` pin. These results differ from the Store:

- A repeat of a held older Edge loses the end with the Episode that stated it. The Store keeps it, a gap ADR-0058 records.
- The older Edge falls back to a later end its own Episode stated. ADR-0058 leaves this open.
- A later Episode that states the other Edge's start again, while the end still holds, keeps the older Edge's end. ADR-0058 says today that it does not.
- A repeat reads at the precision its Version shows. The Store can read finer. ADR-0058 leaves this open.

Faults were planted in the code to test the tests, and each was caught in the end. One, which dated a lapse by the first of two Retractions, was caught only after a case by hand was added for it. The random histories still miss it.

## What a real version still has to answer

- An Erasure and Retract Episode must find and recompute each place that took a bound from a place they change. That needs an index on the places a bound may come from.
- Both update taken bounds on other Episodes' rows, which are otherwise never updated.
- The prototype recomputes everything from the start of the log. What the pass costs in SQL or Rust on a long history is not known.
- Writes that run at the same time, locks, Scopes and row-level security are not covered. Nor are Aliases.
- The hand-written cases were written from the Store's tests by reading. The Store's own suite has not run against this design.

## Running it

    cargo test -p gnomon-model --test one_pass
    GNOMON_MODEL_CASES=1000000 cargo test --release -p gnomon-model --test one_pass_edges -- --nocapture
    GNOMON_MODEL_CASES=60000 cargo test -p gnomon-model --test one_pass classify -- --ignored --nocapture
    GNOMON_MODEL_CASES=24000 cargo test -p gnomon-model --test one_pass measure_usual -- --ignored --nocapture
