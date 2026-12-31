---
status: accepted
---

# No operation's time grows without limit with a Scope's size unless it can stop and resume

gnomon's bindings run inside serverless functions, which are killed at a time limit, and in agent memory a person's own Node collects every fact they state about themselves. So a call's running time may grow with what the caller names, but not with what a Scope holds, unless the call does a bounded part, says whether more remains and can be called again. The bound is on the rows a call examines, not on the rows it returns.

## What follows

- **Every list that grows with stored data is paged**, in the Rust API too: `traverse` (about 1,000 Edges examined a call), history (by property and Edge), statements, the Episodes behind a Node or Edge, Citations, pending and failed Episodes, and gap failures. A page can be short or empty and still have a cursor. Pages are not a snapshot: an item that stays in the list is returned exactly once. There is no read of every Edge or Summary of a Scope.
- **Erase Scope is resumable.** The first call marks the Scope, and writes are refused until it finishes. A batch removes a bounded number of rows, Edges first, then Nodes with none left, then Episodes, and a read may see part of them. It keeps no progress record and no Scope key.
- **The rebuild of belief is resumable**, in batches that keep Edges joined by a Replacement together. Writes carry on between batches. Named reads compute out-of-date belief without saving it, and Search serves the old rows until the rebuild reaches them.
- **A worker finishes both** and never gives up, retrying after 5 s and doubling to 1 h. Unfinished erasures run before Extraction, and rebuilds after.
- **Reads of one Node's Edges are bounded.** Following links examines at most 100 of a Node's Edges and follows no Node with more than 100 in all or more than 20 that hold. `same_as` chains are followed to 20 Nodes, examining at most 100 `same_as` Edges from each. Context reads at most 100 standing preferences. Search has no signal that counts a Node's Edges or mentions.
- **Under the Scope's lock**, the repeat lookup reads only names written since the first lookup (ADR-0064).

## Accepted exceptions

- The work to compute one property grows with the number of statements about it.
- A Node read grows with the number of the Node's properties, which matters for a person's Node when no Kinds are registered.

## Considered options

- Longer time limits. A rolled-back call keeps no progress, so a large Scope could be impossible to erase.
- Erase Scope batches that remove whole Nodes with their Edges. One hub Node makes a batch grow with the Scope.
- Stored counts of a Node's Edges. They are hard to keep right under row-level security and valid-at.

## Consequences

- A caller of a paged read loops until there is no cursor.
- A person with more than 100 standing preferences can lose an old one that still holds.
- A deployment with no worker finishes an Erase Scope by calling again.
- The other three Erasures stay all or nothing. The numbers above are not tuned.
