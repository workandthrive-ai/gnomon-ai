---
status: accepted
---

# An Erasure removes every generated text that drew on what it removes, worked out from the graph

An Erasure removes every Sentence, Summary and Community, current or closed, whose writer was given something the Erasure removes, whether or not the text cites it. Citations cannot show this. A Sentence is written with the names of its Edge's endpoints and cites neither, and Node Summaries and Community Summaries are written from Sentences. So erasing the Episode that named a Node left that name in another Edge's Sentence and another Node's Summary. It amends ADR-0003, ADR-0007, ADR-0010, ADR-0013, ADR-0025 and ADR-0052.

A Summary or Community that a caller writes must cite every Episode it drew on. Where an Erase Episode takes no name and no Edge, Citations alone show which texts drew on the Episode.

## What an Erasure reaches

The Erasure works the reach out from the graph when it runs, in one place that all four Erasures use, beside the rule that removes what cites an erased Episode. For a Node it reaches:

- the Sentences of its Edges;
- the Summaries of the Node and of its neighbours;
- the Communities that hold any of those Nodes.

All four Erasures reach the Nodes at both ends of an Edge they erase. Erase Episode erases an Edge once nothing another Episode stated is left of it. From any other Node that survives it, Erase Episode reaches only when a name the Node held before is in none of its remaining Versions, because a name is all of a Node that another Node's text holds without a Citation.

## Text written while an Erasure runs

The Pipeline reads, waits on a model and then writes, so it can write an erased name after the Erasure commits. The Store keeps erasure counts, and each Erasure that reaches a Scope advances the count the Scope uses. A writer takes the count when it reads, and passes it to the call that writes a Sentence, a Summary or a Community, which refuses the write if the count has moved. The argument is required. The count says nothing about what was erased, so it is not a tombstone.

## The counts hold no Scope key

Each Tenant has 256 erasure counts. A hash of the Scope key picks the one a Scope uses, and a count's row holds the Tenant, the number of its bucket and the count. Rows are never deleted, so a count never repeats.

A row for each Scope kept the Scope's key after Erase Scope. A Scope key can name a person, such as `user:<id>` (ADR-0033), so that row recorded who had been erased.

A bucket is not fully anonymous. Someone who can read the counts and knows a Scope key can work out its bucket, and a count above 0 is weak evidence that the Scope was reached. By chance alone an unrelated key's count is above 0 with a probability of about 4% after 10 Erasures that each reach one bucket, and 98% after 1,000.

## The order of the locks

Each count has an advisory lock of its own. An Erasure takes it in exclusive mode, and a write of a Sentence, a Summary or a Community takes it in shared mode. An Erasure takes its locks in this order, and holds each until it commits:

1. the lock of each Scope it writes to, in order of the locks' keys (ADR-0052);
2. the lock of each erasure count those Scopes use, in order of the locks' keys, and it advances those counts;
3. for Erase Episode, the Episode's lock;
4. the locks of the Nodes and Edges, in order of ID (ADR-0007);
5. for Erase Episode, the Episode's row;
6. the locks of the full vectors, in order of Scope and hash (ADR-0010).

A write of a generated text takes its count's lock at the same place, after its Scope lock and before any Node or Edge lock. An Erasure that waits at a count therefore holds no Node or Edge.

## Outside the promise

A model sees earlier Episodes as background and the current values of the Nodes it matched, and could copy them into what it states from the new Episode. An agent's saved reply can repeat a name. An Erasure removes neither, because covering them would delete statements that a different Episode may well have made itself. A copy that gnomon's own code makes into a Contribution is not outside the promise. It is a bug (#539).

## Considered options

- Recording each text's inputs when it is written, and deleting exactly the texts that list an erased one. It deletes less. It needs new tables and write arguments, the Store would have to trust what a writer declares, and Erase Node and Erase Edge delete no Episode, so Citations alone would not carry it.
- Keeping the promise at what cites the erased item, and documenting that names can remain.
- Reaching the neighbours of every Node an Erase Episode recomputes. In agent memory the user's Node is touched by almost every Episode and joins most of the graph, so each Erase Episode would delete most Sentences.
- An optional count. A writer that left it out would reopen the gap with no sign of it.
- A count for each Scope, keyed by the Scope key. It refuses the fewest writes, and it keeps the key of an erased Scope.
- Deleting a Scope's count in Erase Scope. A missing count reads as 0, so a writer that read 0 before the Erasure could store erased text after it.
- A hash of the Scope key in each row. Anyone who knows the key can compute the hash and match it.
- One count for each Tenant. It says nothing about any Scope, but every Erasure would refuse every generated text in flight in the Tenant, and all its Erasures would run one after the other.

## Consequences

- An Erasure deletes some texts that never held the erased content. `maintain` and the Pipeline write them again with model calls, and until then they are missing.
- As-of reads lose the closed Summaries and Communities an Erasure reaches.
- The Scopes of the texts it reaches join what an Erasure writes to, so it takes their Scope locks (ADR-0052).
- The check of the count has to serialise with the Erasure. A Sentence write locks its own Edge, and Erase Episode holds no lock of a neighbour's Edge.
- Two Erasures that reach one Scope run one after the other, so they no longer deadlock on its full vectors (ADR-0010).
- Scopes of one bucket share a count. An Erasure that reaches one of them makes Erasures and writes of generated text in the others wait, and refuses their texts in flight. For a given unrelated Scope the chance is 1 in 256 for each bucket the Erasure advances.
- A caller who can read the counts sees every count of its Tenant, because a count belongs to no one Scope.
- Raising the number of buckets moves Scopes between counts, so it must never lower the count a Scope reads.
- A write of generated text in a Scope an Erasure reaches waits for the Erasure and is then refused. It can reach its statement timeout first (ADR-0050).
- A transaction that writes a Node or an Edge, or ends a Community, and then writes a generated text takes the count after Node and Edge locks, so it can deadlock with an Erasure. So can one that writes generated texts of two Scopes. PostgreSQL rolls one of the two back, and it is run again.
- An Erasure also refuses unrelated texts in flight in a Scope it reaches, and they are written again.
- A caller that writes its own text can take a fresh count and write anything, which the Store cannot police.
- The README's data protection section states what is outside the promise.
- One test lets a name travel into a Sentence, a neighbour's Summary and a Community and checks all four Erasures. Another fails when a table with a Scope has no eraser policy, where a delete would remove nothing and report success.
