---
status: accepted
---

# A separate reference model checks the merge, and the Store is held to it

A Rust model that shares no code with the merge function picks winners one day and one property at a time. It covers Nodes and Edges, all six statement kinds, date precision and the refusals that depend on stored statements. Random histories compare it with the merge function with no database, and the Store test compares the database with the model, not with the merge function run in the test. We chose this because a merge that is wrong consistently, such as one that always drops an outranked value, passes every property that only compares the merge with itself.

It will replace ADR-0031, which describes the model on `main` until the new core takes over.

## Rules

- The model's own property tests state four promises: Retract Episode reads as Erase Episode at every known-at, Erasures give the same reads in any order, a new write never changes an earlier known-at read, and the history read agrees with a read at each known-at. "As if the Episode never existed" is not one of them.
- The Store test sends random histories through public Operations and checks which writes are accepted, every read at every known-at, and which statements are left after each Erasure. A rebuild from the remaining statements and a scan for erased IDs both pass an Erasure that deletes too much, so neither is enough.
- After every Erasure in a random history, belief, Search rows, counts and embeddings equal a rebuild from what remains, no column of any gnomon table holds an erased ID or a marker string, and no text survives whose record names something erased.
- Ontology rules, Search and generated text have their own tests.
- Before the old model is deleted, each difference in accepted or refused writes is put down to a decided change or fixed as a bug. This covers only what the old model covers.
- A change to what a property claims is called out in the pull request body.

## Considered options

- Using the merge function as its own oracle in the Store test. It cannot find a consistently wrong merge.
- Dropping the model and keeping the properties. The same gap.

## Consequences

- A change to a merge rule is written twice.
- Property tests sample. A property false only on rare inputs can pass.
