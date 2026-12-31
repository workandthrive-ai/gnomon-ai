# Prototype: all the new statement rules together

A throwaway branch for #739. It has no database. The rules are written out in
`crates/gnomon-model/src/rules/RULES.md`. `merge.rs` there is a rough interval
merge and `model.rs` a day-by-day model, first written by an agent that did not
see the merge. Both were then corrected as the rules were made precise.

Run: `cargo test --release -p gnomon-model --test rules_random -- --nocapture`
(`GNOMON_MODEL_CASES=1000000` for the figures below), and `--test rules_hand`.

## Answer: yes, with four changes

Figures are from 1,000,000 random histories on two Nodes and two Edges, with all
four changes in.

- The merge and the model accept the same calls, store the same statements and
  read the same.
- Retract Episode never read differently from deleting the Episode's statements,
  or accepted a different later call.
- One property reads the same from its own statements (#738).
- Past reads do not change, by construction: a read takes statements with
  `tx < k`. Retract and Erase differ at a known-at before the retraction, as
  they must.
- The finer-date rules 1, 3, 4, 5 and 6 of #728 behave as written on the hand
  cases.

## The four changes, decided

1. **A Correction is cut only by statements of its own property.** This changes
   the third decision of #714. With none of its property, it applies over the
   dates it states. Before, 25,464 of 8,000,000 property reads needed other
   properties.
2. **A date is narrowed only by a statement whose time overlaps.** This changes
   #728. Before, the end of one stint could be read from a later one and fill
   the gap between them (hand case 8).
3. **A statement of the newer Edge that is rejected on its start starts no
   Replacement.** A retracted newer Edge no longer ends the older one (hand
   case 9). A Correction of the newer Edge's `Holds` can give the start.
4. **Retract and Erase may differ on a later call to a place Erasure removed**
   (#709). Accepted, and left out of the promise. 12,899 (Episode, retraction
   point) pairs differ this way. Removal alone never changed a read.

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
