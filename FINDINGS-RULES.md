# Prototype: all the new statement rules together

A throwaway branch for #739. It has no database. The rules are written out in
`crates/gnomon-model/src/rules/RULES.md`. `merge.rs` there is a rough interval
merge and `model.rs` a day-by-day model, first written by an agent that did not
see the merge. Both were then corrected as the rules were made precise.

Run: `cargo test --release -p gnomon-model --test rules_random -- --nocapture`
(`GNOMON_MODEL_CASES=1000000` for the figures below), and `--test rules_hand`.

## Results, 1,000,000 random histories on two Nodes and two Edges

- The merge and the model accept the same calls and store the same statements.
  11 histories read differently, in the precision of a date only.
- Retract Episode never read differently from deleting the Episode's statements,
  or accepted a different later call.
- Past reads do not change, by construction: a read takes statements with
  `tx < k`. Retract and Erase differ at a known-at before the retraction, as
  they must.
- With emptied places also removed (#709), 12,856 (Episode, retraction point)
  pairs differ. Removal alone never changed a read. Every difference needs a
  later call on a place that Erasure removed and Retraction kept.
- The finer-date rules 1, 3, 4, 5 and 6 of #728 behave as written on the hand
  cases.

## Where the rules do not hold together

1. **One property is not enough (#738).** 25,464 of 8,000,000 property reads
   differ when computed from that property's statements alone. The cause is
   #714's third decision: a property that none of the named statements had is
   cut to where they applied, so it needs other properties, and their history.
   Not cutting it took the count to 0.
2. **Narrowing can close a real gap (#728).** "at Acme from the 1st until
   March", then a later stint "from the 11th until the 14th of March". The first
   end reads the 14th, and the days between are filled (hand case 8). Narrowing
   only between statements whose times overlap keeps the gap. Retract still
   read as Erase under that change (200,000 histories).
3. **A retracted newer Edge still ends the older one** (hand case 9). The
   Replacement belongs to the Episode that said it, and nothing says it stops
   when the newer Edge is rejected.

## Points the rules left open, as chosen here

- On an Edge, every property is hidden where the Edge does not hold.
- A Correction is never narrowed by a statement it replaces. Without this the
  day it takes back returns.
- A Correction rejects over its dates after narrowing.
- A Correction cut to no time says nothing and still rejects.
- The end of a statement is narrowed before its start, and neither if that
  leaves no time.
- A date cannot be moved on an open side.
- A Replacement with no standing Contribution of the older Edge says nothing.
- A Bound that agrees with a finer date still counts as having set that side.

## Not covered

Aliases, Erase Node, Edge and Scope, Erasures in different orders, the history
read, `required`, and speed.
