# Prototype: a merge with no borrowed dates

A throwaway branch for #703. The code is `crates/gnomon-model/src/said.rs`. It has no database. It was built on `prototype/one-pass-merge`, whose histories and hand cases it reuses.

## Answer

The merge works with no borrowed date. All five borrowing writes of ADR-0058 go away, and nothing is recorded as borrowed, held, lapsed or merged under a rule. It changes more reads than the one-pass merge does.

## The rules

A statement holds only what its Episode said. Belief after any number of transactions is one function of the statements that stand then.

| Statement | What it holds |
|---|---|
| Write | Values, and the dates the Episode stated. An unstated side stays open, as today |
| Repeat | The same, marked as a repeat |
| Statement of a bound | The statements it names, a side and an instant |
| End of validity | The properties, and the instant they stopped |
| Retraction | The statements it rejects |
| Correction | A rejection over its stated time, and a write that names what it replaces |
| Link | The newer Edge that replaced this one |

- **A repeat** takes each side it did not state from what the statements recorded before it hold around its Reference time: the Version there, or the gap between the nearest dates.
- **An End of validity** lasts until the writes and Ends recorded before it next change.
- **A Link** ends the older Edge where the newer one is stated to start.
- **A Correction** applies where what it names applied.
- **A statement of a bound** is held whole if it names a statement of higher Authority. Where two that apply would cross, the higher one wins.

## The five borrowing writes

| ADR-0058 | Now |
|---|---|
| A repeat borrows the Version's bounds | Worked out on each read |
| A new older Edge borrows its end | A Link |
| A Correction is clipped to borrowed bounds | It names what it replaces |
| An End of validity borrows the end | Worked out on each read |
| A Retraction borrows both bounds | It names what it rejects, and has no bounds |

Two writes still hold a reference to other data: the names in a Correction or Retraction, and the Link. A statement of a bound is a kind the ticket did not list. It is still needed, to move a date.

## Retract Episode and Erasure

Both properties below held in 1,000,000 random histories over two Edges (`tests/said_random.rs`), with Retract Episode or Erasure at every point of each history:

- Retracting an Episode reads as erasing it there, at every later write too. A Link does let a write to one Edge change another, but nothing records when a date stopped holding, so the two cannot come apart. The names a write stores are chosen from the standing statements, which are the same in both.
- A read as of an earlier Recorded time never changes.
- No date stated only by an erased Episode remains in what any statement states.

An Erasure can still differ from a history that never had the Episode, because a write chose what to name, or was accepted, while the Episode was there. On the reference model's generator this happened for 14,408 of 239,998 Episodes (6.0%), against 16,279 (6.8%) today.

## Which reads change

Against the reference model on its own generator, 60,000 histories, ranked merge only. Reference times were spread over the days, so that they mean something.

| A repeat's Reference time | Histories that read differently |
|---|---|
| Inside the Version it repeats | 6,317 (10.5%) |
| Anywhere | 12,939 (21.6%) |

The one-pass merge differed in 0.1% to 0.3% of histories, on a generator without spread Reference times, so the two are only roughly comparable. By the operation after which the first difference appeared (repeats inside): Retraction 4,249, repeat 1,083, write 666, statement of a bound 271, Episode Retraction 26, End of validity 22. The smallest example of most sorts was read, not every difference.

Each change, with the test that asserts it:

1. **A repeat dated outside the period it repeats covers that time too.** A job stated for 20 to 25, repeated by a message of day 10: day 10 now reads the job (`said_changes.rs`).
2. **A Retraction brings back what was outranked.** Acme from 16, Initech 22 to 24, Initech retracted: day 23 reads Acme, and today reads nothing (`said_changes.rs`).
3. **A Retraction rejects a statement over all its time.** Retracting the early part of a fact that another cuts in two now removes the late part too (`said_changes.rs`).
4. **An erased Episode's precision goes with it.** "March" whose month only the erased Episode stated reads as the day another stated (`said_agreed.rs`, `said_edges_hand.rs`).
5. **A date stated again brings a taken end back.** The order of loading a corrected document and erasing the old one no longer matters (`said_agreed.rs`).
6. **A later write to the newer Edge moves the older Edge's end** (`said_edges_hand.rs`).
7. **A Link reads the finest precision the newer Edge's start is stated in** (`said_edges_hand.rs`).
8. **A Link goes with the Episode that made it,** even while a repeat of the older Edge stands. Today the repeat keeps the end (`said_edges_hand.rs`).
9. **A confirmed date is defended,** as agreed for the one-pass merge (`said_agreed.rs`).
10. **The latest-wins rule is gone,** as settled on #702.

## Choices to revisit

- Taking dates from all standing statements, later ones too, was also tried (`Log::from_later_too`). It differed from today more (13,708 and 7,241 histories in an earlier run).
- A Correction of a repeat, or a chain of Corrections, is covered only by the random histories.

## Not covered

- Speed. A read recomputes belief from every row, several times over. #707 measures the write path.
- A differential test of Edges against a model of today's rules. There is none. Edges are held to the properties and to hand cases.
- Scopes and locks, Aliases, a Store that must accept or refuse exactly as today. A write was accepted differently in 3,117 to 3,354 of 60,000 histories, and those were not sorted.

## Running it

    cargo test --release -p gnomon-model --test said_agreed --test said_edges_hand --test said_changes
    GNOMON_MODEL_CASES=1000000 cargo test --release -p gnomon-model --test said_random -- --nocapture
    GNOMON_MODEL_CASES=60000 cargo test --release -p gnomon-model --test said_reference -- --nocapture

## Decided on 2026-12-30

1. Go on with this design. The one-pass merge is not needed as a fallback.
2. The Store counts a write as a repeat only if the value holds at its Reference time. Otherwise it is an ordinary write. The prototype does not implement this. Its "inside the Version" numbers are the nearest measure.
3. A Retraction rejects the whole of each statement it names.
