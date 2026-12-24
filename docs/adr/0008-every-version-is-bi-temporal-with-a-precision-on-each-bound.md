---
status: accepted
---

# Every Version is bi-temporal, with a precision on each bound

No Kind is exempt from Valid time. A Version whose source states no Valid time gets an unknown start and an open end. Each Valid-time bound carries a precision, `unknown`, `year`, `month`, `day` or `instant`, and stores the start of that period in UTC. Both axes are half-open, `[from, to)`. We chose this because sources state dates loosely ("in March 2024"), because a thing that seems timeless still changes in the world (a firm renames itself), and because, with four scalar columns on every row (ADR-0004), a Kind without Valid time would save almost nothing.

## Considered options

- A per-Kind `temporality` flag that keeps Recorded time only for some Kinds. A real-world change to such a Kind could then only be recorded as a Correction, which claims the earlier state was always wrong.
- Bounds as plain instants, converted by the caller. Precision is lost, and a more exact date looks like a contradiction instead of a Refinement.

## Consequences

- `unknown` is the coarsest precision. It replaces the separate unknown flag in ADR-0004, and an unknown start still reads as open.
- Stating a bound that was unknown, or narrowing a precision within the same period, is a Refinement. A bound outside that period is a Correction.
- An As-of read marks a result `uncertain` when its valid-at instant falls inside the period of an imprecise bound.
- A Version that ends in an imprecise period holds only up to the start of that period, because a bound stores the start and the axis is half-open. An As-of read inside the end period does not return it. When nothing replaced it, the read returns nothing and gives no sign of the uncertainty. We accept this, so `uncertain` comes from the start bound of a returned Version.
- A Version's bound takes the precision of what ends or begins there, whether an End of validity or another write set it (#94). A start takes the finest precision of the Contributions that start there, and where none does, the finest of those that end there. An end takes the same the other way round. So two Contributions that meet each keep their own side's precision, and an End of validity at `month` ends the Version at `month`. A later statement can refine such a bound: it states the end of every Contribution that ends there and the start of every one that begins there, so the Version and its neighbour move together, even where two Contributions meet (#164). Under ranked merge they move together or not at all (#182): a group of bound statements takes effect only if every row of it is the statement taken for the bound it names, and is otherwise held whole, stored with no effect on any Contribution. A group can lose a bound to a statement of higher merge order that names only one side, such as an earlier statement of higher Authority, and then neither side moves (#576). An Erasure's replay keeps these precisions, because it runs the same merge.
- Temporal referential integrity is not enforced. A Node's Valid time belongs to each Version and says when that state held, not when the Node existed, so there is no lifespan to check an Edge against. The Store checks only that both endpoints exist in the Tenant and that their Kinds are allowed.
- Empty intervals are refused: a write or a bound statement that would leave a Valid time with its start at or after its end fails. The check judges a statement against the bounds in force when it is made, and what takes effect can change later, when a Retraction or an Erasure releases a held statement, or when a statement made after a rule change reorders the older statements of a bound (ADR-0055). A Retraction, an Erasure and a rule change are never refused, so the merge holds the guarantee itself: it skips a statement that would leave a Contribution with no Valid time, and holds that statement's group whole (ADR-0007, #577). The skipped statement was valid when it was made. This is the cost of a result that depends only on the stored rows (ADR-0055). A second write to the same Node or Edge in one transaction replaces the first Version in place, because no read could have seen it.
