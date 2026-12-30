---
status: proposed
---

# The merge applies stored rows in order, and a taken bound names where it came from

The merge applies the rows of a Node or Edge in the order they were recorded. Where two statements of a bound cannot both be true, it holds the lower-ranked one and applies the rows again without it. A bound that a write takes from another Episode is stored on that write, as the instant, its precision and the Nodes or Edges whose rows may state it. It holds while a standing Episode states that instant there. A Kind's merge rule is fixed while anything is stored under it. This replaces ADR-0055 and ADR-0058, and amends ADR-0007, ADR-0008, ADR-0028, ADR-0031 and ADR-0034. We chose this because the merge now needs a resolution that holds and releases groups of statements until nothing changes, a bound statement for each supplier of a borrowed bound, and a rule on every row, and most of ADR-0007's text on bound statements explains how the three affect each other. Nothing is released yet, so the migrations can still change (ADR-0006).

## The rules

**Taken bounds**

- The five writes that borrow under ADR-0058 take a bound in the same places: a repeat, a new Edge older than one it contradicts, a Correction clipped to a Version, an End of validity and a Retraction. A repeat of a held older Edge now takes its end too.
- A taken bound holds while a standing Episode states that instant, on either side, for one of the places it names. Any Episode counts, whenever it stated the instant.
- Those places are the Node or Edge it was taken from and, where a bound there was itself taken and still holds, the places that one names.
- When it stops holding, the bound the write's own Episode stated applies, or none if it stated none.
- Once it stops holding it does not return, even if an Episode states the instant again. So a write to one Edge never changes a bound of another.
- When it stopped holding is worked out from the log: the first Retract Episode after it was taken that left no standing Episode stating it, counting the rows recorded by then. A read as of an earlier Recorded time still shows it.
- An Erasure removes the rows that answer this, so it first records the answer on the taken bound, with the Recorded time up to which it has judged. It clears a taken bound whose instant no remaining row states.
- It takes the precision the Version shows. It reads no finer than that, and no finer than a standing Episode states.

**Statements of a bound**

- One statement is one row that names every bound it moves. It applies whole or not at all.
- A statement that confirms the bound a Version already has is stored. A repeat makes one for each bound it states.
- Under ranked merge a statement is skipped if a Contribution it names, or the statement that last moved a bound it names, ranks above it.
- A statement that would leave a Contribution with no Valid time is skipped, unless a lower-ranked statement set the other bound and the Valid time the Contribution claims would leave room for the new one. Then the lower one gives way, and the merge runs again without it. Each run holds one more row, so it ends. Under latest-wins every earlier statement ranks lower. A start and an end stated in one transaction do not displace each other.
- A repeat can state a start and an end. If the start is refused, it is tried once more after the end.
- A skipped or held row stays stored, and is judged again each time the merge runs.

**The merge rule**

- `set_merge_rule` is refused while a row is stored under the Kind, or under a Kind below it that takes its rule from it. It is accepted again once all of that data is erased. Rows and Versions record no rule.

## What reads differently

1. A confirmation counts as much as a change, and a repeat that states a bound is one. Under ranked merge it blocks a later change from a source of lower Authority, and from an older source of equal Authority, even while every Episode stands.
2. A confirmed bound stays once the Episode that first stated it is retracted or erased, under either rule. If one Episode says March, a second corrects it to May and a third repeats May, the start stays May without the second. Today it goes back to March. ADR-0058 records this as a gap.
3. A repeated older Edge that states no end loses the end it took once no standing Episode states it. One that states the end keeps it.
4. An older Edge falls back to the later end its own Episode stated. ADR-0058 leaves this open.
5. Two Episodes that state the same instant for unrelated reasons support each other's bounds. ADR-0058 counts only the Episodes behind the bound when it was taken, and later ones on the same Node or Edge.
6. A repeat reads at the precision its Version shows, where the Store may read finer. ADR-0058 leaves this open.
7. Where statements contradict each other so that a Contribution would have no Valid time, the two merges can skip different ones.
8. A change of merge rule is refused while data is stored under the Kind.

## Considered options

- Suppliers, held groups and a recorded rule. We did this, and drop it for the reasons above.
- Link a taken bound to the rows it came from, and not to an instant and places. In the prototype it differed from the reference model in 123 of 24,000 ordinary histories, against 7 for instants and places at that stage, because a link misses an Episode that states the same instant later.
- Let a taken bound hold again when its instant is stated again. It needs no record of when the bound lapsed. But a write to one Edge would then change another, and Retract Episode would read differently from an Erasure at later writes, which ADR-0007 rules out.
- Have Retract Episode mark each bound that lapses. It reads the same as working it out, and it updates other Episodes' rows on every Retract Episode.
- Work out every lapse from the log, with no record at all. An Erasure cannot then be told apart from a history with fewer sources. Episodes A and B state a date, another Edge takes it, A is retracted, C states it and B is erased. This must read as it does where A was erased, so the bound holds. A history with no B leaves the same rows and Retraction times, and there the bound has lapsed.
- Keep taken bounds in a table of their own, so that no Contribution row is ever updated. This is the alternative to storing them on the row. A prototype on Postgres timed writes the same either way (FINDINGS.md), so speed does not decide it.
- Let a Kind's rule change, and recompute every Node and Edge of the Kind. It can be added later without a change to the rows.

## Consequences

- A Tenant that wants another rule for a Kind it has used registers a new Kind, or erases the data first. A write must hold off a concurrent `set_merge_rule`, which ADR-0055 did not need. The refusal tells a caller that rows of the Kind exist in some Scope of its Tenant.
- An Erasure updates taken bounds on the rows of other Episodes. Contribution rows are otherwise never updated, and ADR-0058 rejected a design for that reason. We accept it because the database refuses any change to another Episode's row except to clear a taken bound, or to record when it lapsed and how far that was judged. It never touches what an Episode stated.
- Retract Episode updates no other Episode's row. It and an Erasure must still find and recompute each Node and Edge that took a bound from one they change, so the places need an index. Those Nodes and Edges are locked in the same transaction, in ADR-0007's order.
- A Retract Episode must also reach the Edges that took a date from the Episode while another transaction is writing one. ADR-0028 accepts a window in which a write and a Retract Episode miss each other, and a taken bound widens what that window can leave behind. ADR-0028 rejected the lock that closes it: writers take the Episode's lock shared and a retraction takes it alone. We have agreed to reopen that decision. No design is chosen.
- A corrected document is loaded before the old one is erased. A taken bound that lapsed does not return, so the other order loses it. This advice is not true of the current Store, so the consumer guide gets it only with this change.
- An Erasure can still leave a result that differs from a history without the erased Episode, about as often as today.
- The glossary's Borrowed bound, Held statement and Merge rule change when this is accepted.

## Evidence

A prototype without a database, on the branch `prototype/one-pass-merge`, gives the results and their limits in `FINDINGS.md`. It says nothing about speed. The SQL or Rust that would carry this has not been written, and the differential test (ADR-0031) has not run against it.
