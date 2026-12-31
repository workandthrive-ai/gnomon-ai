---
status: accepted
---

# One lock and one row for each Scope

Writes of statements and belief in one Scope run one at a time, under a Postgres advisory lock keyed by the Scope. Model calls stay outside it. The lock replaces the Node, Edge, Episode, full vector and erasure count locks. We chose this because computing belief in Rust needs the statements to hold still, and one lock per Scope removes the lock ordering and most of the deadlocks that finer locks brought. At 2 ms of network delay a Scope took 20 writes a second with a p95 of 254 ms, and about 26 at most.

It will replace ADR-0052 and ADR-0028, which describe the code on `main` until the new core takes over.

## The lock

| Mode | Taken by |
|---|---|
| Exclusive | writes of statements and belief, Sentence, Summary and embedding writes, Retract Episode, and every Erasure on each Scope it reaches |
| Shared | recording an Episode, queue claims and usage, and any Scope a write only points at |

- One call takes its locks in key order.
- Inside a caller's own transaction every write takes exclusive mode from the start, recording an Episode included. Two transactions that each recorded and then wrote would otherwise deadlock.
- A queue claim takes the Scope's lock in shared mode and then the queue's lock. It skips a Scope that is being erased and never waits on it.
- A write takes its Recorded time after the lock, not from the start of its transaction.

## The row

A Scope has one row, with a random ID, a counter and a mark.

- Every Erasure that reaches the Scope changes the ID, and so does a Correction or Retraction. A save of generated text passes back the ID read with its inputs and is refused if it changed (ADR-0065). Erase Scope deletes the row, and a later write makes a new ID.
- Each exclusive write takes the next number from the counter. It breaks ties in the merge (ADR-0062), and a name row records it, so the repeat lookup under the lock reads only names written since the first lookup.
- The mark says that Erase Scope or a rebuild is unfinished (ADR-0067). While a Scope is being erased, every write that adds or changes data in it, or points into it, is refused. Erasures still run.

No row holds a Scope key once Erase Scope finishes.

## A retracted Episode

A retracted Episode takes no new statement or Citation. The write function checks this under the Scope's lock, and a write that cites an Episode of another Scope holds that Scope's lock in shared mode. So there is no check at commit. Inside one transaction, retracting and then writing is refused, and writing and then retracting is allowed.

## Considered options

- A row lock. The row does not exist before the first write, Erase Scope deletes it, and row-level security skips a row lock on a Scope a writer may read but not write.
- Node and Edge locks, as before. A computation over a property's statements would need every writer of that property to take the same lock, across several Scopes and for Replacements.

## Consequences

- A Scope has a write capacity. Each write holds the lock for about five round trips. Sending the read with the write and the save with the commit is the first thing to try if that is too low.
- An Erasure holds every Scope it reaches until it commits, so writes it does not touch wait. Erase Episode over 500 Nodes must finish in under 5 s, the lock timeout.
- A transaction that spans Scopes can still deadlock. It gets `Error::Conflict` and runs again.
- Two concurrent Episodes can still leave two facts current or make two Nodes for one thing under different words, because the lookups run outside the lock.
