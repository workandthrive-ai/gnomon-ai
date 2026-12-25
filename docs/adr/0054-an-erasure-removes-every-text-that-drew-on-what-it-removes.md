---
status: accepted
---

# An Erasure removes every generated text that drew on what it removes, worked out from the graph

An Erasure removes every Sentence, Summary and Community, current or closed, whose writer was given something the Erasure removes, whether or not the text cites it. Citations cannot show this. A Sentence is written with the names of its Edge's endpoints and cites neither, and Node Summaries and Community Summaries are written from Sentences. So erasing the Episode that named a Node left that name in another Edge's Sentence and another Node's Summary. It amends ADR-0003, ADR-0007, ADR-0010, ADR-0013, ADR-0025 and ADR-0052.

## What an Erasure reaches

The Erasure works the reach out from the graph when it runs, in one place that all four Erasures use, beside the rule that removes what cites an erased Episode. For a Node it reaches:

- the Sentences of its Edges;
- the Summaries of the Node and of its neighbours;
- the Communities that hold any of those Nodes.

All four Erasures reach the Nodes at both ends of an Edge they erase. Erase Episode erases an Edge once nothing another Episode stated is left of it. From any other Node that survives it, Erase Episode reaches only when a name the Node held before is in none of its remaining Versions, because a name is all of a Node that another Node's text holds without a Citation.

## Text written while an Erasure runs

The Pipeline reads, waits on a model and then writes, so it can write an erased name after the Erasure commits. The Store keeps a count for each Scope, which each Erasure that reaches the Scope advances. A writer takes the count when it reads, and passes it to the call that writes a Sentence, a Summary or a Community, which refuses the write if the count has moved. The argument is required. The count says nothing about what was erased, so it is not a tombstone.

## The order of the locks

The count has an advisory lock of its own for each Scope. An Erasure takes it in exclusive mode, and a write of a Sentence, a Summary or a Community takes it in shared mode. An Erasure takes its locks in this order, and holds each until it commits:

1. the lock of each Scope it writes to, in order of their keys (ADR-0052);
2. the lock of each of those Scopes' erasure counts, in order of their keys, and it advances the counts;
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

## Consequences

- An Erasure deletes some texts that never held the erased content. `maintain` and the Pipeline write them again with model calls, and until then they are missing.
- As-of reads lose the closed Summaries and Communities an Erasure reaches.
- The Scopes of the texts it reaches join what an Erasure writes to, so it takes their Scope locks (ADR-0052).
- The check of the count has to serialise with the Erasure. A Sentence write locks its own Edge, and Erase Episode holds no lock of a neighbour's Edge.
- Two Erasures that reach one Scope run one after the other, so they no longer deadlock on its full vectors (ADR-0010).
- A write of generated text in a Scope an Erasure reaches waits for the Erasure and is then refused. It can reach its statement timeout first (ADR-0050).
- A transaction that writes a Node or an Edge, or ends a Community, and then writes a generated text takes the count after Node and Edge locks, so it can deadlock with an Erasure. So can one that writes generated texts of two Scopes. PostgreSQL rolls one of the two back, and it is run again.
- An Erasure also refuses unrelated texts in flight in a Scope it reaches, and they are written again.
- A caller that writes its own text can take a fresh count and write anything, which the Store cannot police.
- The README's data protection section states what is outside the promise.
- One test lets a name travel into a Sentence, a neighbour's Summary and a Community and checks all four Erasures. Another fails when a table with a Scope has no eraser policy, where a delete would remove nothing and report success.
