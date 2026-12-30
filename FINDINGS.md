# Prototype: the merge as one pass over a log

This is a throwaway branch. It asks whether the merge and Erasure rules (ADR-0007, ADR-0008, ADR-0055, ADR-0058) can be stated without suppliers, held groups and a rule recorded on each row. The code is `crates/gnomon-model/src/one_pass.rs`, compared with the reference model in `crates/gnomon-model/tests/one_pass.rs`. It has no database, no precision and no Corrections, and nothing here measures speed.

## The design

- A write that takes a bound from another Episode stores the instant and the places it may come from. The bound holds while a standing Episode states that instant for one of those places, and otherwise falls back to what the write's own Episode stated. No supplier is recorded.
- A statement of a bound is one row that names every bound it moves. Rows apply in the order they were recorded. One applies whole, or not at all when it is outranked or would leave an empty Valid time. A start refused beside an end of the same repeat is tried once more after it.
- A Kind's rule cannot change once anything is stored. The comparison leaves rule changes out of both sides.

The first idea was a link to the rows a bound came from (`Taking::Rows`). It differs from today about ten times as often in ordinary histories, because a link misses an Episode that states the same instant later.

## Results

| Histories | Count | Differ from the reference model |
|---|---|---|
| The reference model's own generator | 24,000 | 7 (0.03%) |
| Dense: one Node, many statements of bounds | 60,000 | 186 (0.31%) |

Of the 60,000 dense histories, 1,006 hold a group for a lost bound and 179 hold one for an empty Valid time, so the logic this removes was exercised, the second kind thinly.

In every generated history checked, no date that only erased Episodes stated remained in a read, and Retract Episode read as an Erasure. "Erased" still differs from "never existed" about as often as today: 7,075 against 7,077 of 96,304 Episodes.

The 186 differences:

- 103 are in histories where the reference model holds a group to avoid an empty Valid time. Statements contradict each other there and the two designs keep different ones. Not each was read.
- 83 are in other histories. Leaving out one deliberate change, storing a statement that confirms the bound a Version already has, brought the same count to 17. Storing it keeps the bound once the Episode that first stated it is gone, which ADR-0058 lists as a gap. It also lets a high-Authority confirmation block a later low-Authority change, with nothing erased. The switch used for that run is not in the code.
- The 17 were not all read. One lost a start that a standing Episode stated, which led to the retry above.

## Two Edges

The reference model has no Edge that takes its end from another, so hand-written cases state what the Store's tests pin. An older Edge ends at another's start while an Episode states it, in every order of Erasure, and so does a repeat of that Edge. The repeat failed at first: it must inherit the places its bound came from. Three results differ from the Store:

- A repeat of a held older Edge loses the end with the Episode that stated it. The Store keeps it, a gap ADR-0058 records.
- The older Edge falls back to a later end its own Episode stated. ADR-0058 leaves this open.
- A later Episode that states the other Edge's start again keeps the older Edge's end. ADR-0058 says today that it does not.

## What a real version still has to answer

- An Erasure must find and recompute each place that took a bound from a place it changes. That needs an index on the places a bound may come from.
- An instant no standing Episode states stays in the row until the Erasure clears it, so an Erasure would update Contribution rows, which are otherwise never updated.
- Two Episodes that state the same instant for unrelated reasons support each other's bounds.
- Precision, Corrections and random histories over two Edges are not covered.

## Running it

    cargo test -p gnomon-model --test one_pass
    GNOMON_MODEL_CASES=60000 cargo test -p gnomon-model --test one_pass classify -- --ignored --nocapture
    GNOMON_MODEL_CASES=24000 cargo test -p gnomon-model --test one_pass measure_usual -- --ignored --nocapture
