---
status: proposed
---

# The merge is one pass over the stored rows, and a taken bound names where it came from

The merge applies the rows of a Node or Edge once, in the order they were recorded. A bound that a write takes from another Episode is stored on that write, as the instant, its precision and the Nodes or Edges whose rows may state it. It holds while a standing Episode states that instant there. A Kind's merge rule is fixed once anything is stored under it. This replaces ADR-0055 and ADR-0058, and amends ADR-0007, ADR-0008, ADR-0028, ADR-0031 and ADR-0034. We chose this because the merge now needs a resolution that holds and releases groups of statements until nothing changes, a bound statement for each supplier of a borrowed bound, and a rule on every row, and most of ADR-0007's text on bound statements explains how the three affect each other. Nothing is released yet, so the migrations can still change (ADR-0006).

## The rules

**Taken bounds**

- The five writes that borrow under ADR-0058 take a bound in the same places: a repeat, a new Edge older than one it contradicts, a Correction clipped to a Version, an End of validity and a Retraction. A repeat of a held older Edge now takes its end too.
- A taken bound holds while a standing Episode states that instant, on either side, for one of the places it names. Any Episode counts, whenever it stated the instant.
- Those places are the Node or Edge it was taken from and, where a bound there was itself taken and still holds, the places that one names.
- When it stops holding, the bound the write's own Episode stated applies, or none if it stated none.
- Once it stops holding it does not return, even if an Episode states the instant again. So a write to one Edge never changes a bound of another. Retract Episode records when the bound lapsed, so a read as of an earlier Recorded time still shows it. An Erasure removes an instant that no remaining Episode states.
- It takes the precision the Version shows. It reads no finer than that, and no finer than a standing Episode states.

**Statements of a bound**

- One statement is one row that names every bound it moves. It applies whole or not at all.
- A row is skipped if, under ranked merge, a Contribution it names or the statement that last moved a bound it names ranks above it, or if it would leave a Contribution with no Valid time. A skipped row stays stored, and is judged again whenever an Erasure or an Episode Retraction changes the rows before it.
- A repeat can state a start and an end. If the start is refused, it is tried once more after the end.
- A statement that confirms the bound a Version already has is stored, so it supports that bound.

**The merge rule**

- `set_merge_rule` is refused once a row is stored under the Kind, or under a Kind below it that takes its rule from it. Rows and Versions record no rule.

## What reads differently

1. A confirmation of high Authority blocks a later change of lower Authority, even while every Episode stands.
2. A repeated older Edge loses the end it took once no standing Episode states it. ADR-0058 records the present behaviour as a gap.
3. An older Edge falls back to the later end its own Episode stated. ADR-0058 leaves this open.
4. Two Episodes that state the same instant for unrelated reasons support each other's bounds. ADR-0058 counts only the Episodes behind the bound when it was taken, and later ones on the same Node or Edge.
5. A repeat reads at the precision its Version shows, where the Store may read finer. ADR-0058 leaves this open.
6. Where statements contradict each other so that a Contribution would have no Valid time, a different one can be skipped.

## Considered options

- Suppliers, held groups and a recorded rule. We did this, and drop it for the reasons above.
- Link a taken bound to the rows it came from, and not to an instant and places. In the prototype it differed from the reference model in 123 of 24,000 ordinary histories, against 7, because a link misses an Episode that states the same instant later.
- Let a taken bound hold again when its instant is stated again. It needs no record of when the bound lapsed. But a write to one Edge would then change another, and Retract Episode would read differently from an Erasure at later writes, which ADR-0007 rules out.
- Let a Kind's rule change, and recompute every Node and Edge of the Kind. It can be added later without a change to the rows.

## Consequences

- A Tenant that wants another rule for a Kind it has used registers a new Kind. A write must hold off a concurrent `set_merge_rule`, which ADR-0055 did not need. The refusal tells a caller that rows of the Kind exist in some Scope of its Tenant.
- Retract Episode and an Erasure update taken bounds on the rows of other Episodes. Contribution rows are otherwise never updated, and ADR-0058 rejected a design for that reason. We accept it because the update only clears a taken bound or marks it lapsed, and never touches what an Episode stated.
- Both must find each Node and Edge that took a bound from one they change, so the places need an index. Those Nodes and Edges are recomputed and locked in the same transaction, in ADR-0007's order.
- An Erasure can still leave a result that differs from a history without the erased Episode, about as often as today.
- The glossary's Borrowed bound, Held statement and Merge rule change when this is accepted.

## Evidence

A prototype without a database, on the branch `prototype/one-pass-merge`, gives the results and their limits in `FINDINGS.md`. It says nothing about speed. The SQL or Rust that would carry this has not been written, and the differential test (ADR-0031) has not run against it.
