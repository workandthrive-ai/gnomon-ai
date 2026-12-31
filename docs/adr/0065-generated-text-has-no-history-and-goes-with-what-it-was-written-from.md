---
status: accepted
---

# Generated text has no history, records what it was written from, and is deleted with it

The Store keeps only the current Sentences and Summaries. Each records every Episode, Node and Edge its writer was given, including each Episode that supplied a name, value or date. An Erasure deletes exactly the texts whose record includes something it removes, under one rule for all four Erasures. We chose this because working the reach out from the graph deletes texts that never held the erased content, and because Search no longer reads the past, so closed texts have no reader.

It will replace ADR-0015 and ADR-0054, which describe the code on `main` until the new core takes over.

## Rules

- A read that names a known-at returns no Sentence or Summary. A read with a valid-at earlier than the instant a Summary was written for hides it.
- A Sentence belongs to an Edge and the values it was written from, so an Edge whose values differ across Valid time has one for each set. A write that leaves an Edge without those values deletes the Sentence. A Sentence is shown only when the values and both endpoint names match.
- A text is stale when current belief gives something other than what it was written from, including an end that arrives as time passes. A stale Summary shows until it is rewritten.
- A Correction, a Retraction and Retract Episode remove the Summaries, in the Scope written, of the changed Nodes, and of their neighbours when a name is rejected.
- A Node Summary is written from at most 50 of the Node's Edges, those that hold at the time of writing and changed most recently (ADR-0067).
- The read that gathers a text's inputs returns one opaque value with the inputs, their Citations and the Scope's ID (ADR-0064). The save passes it back, for the Pipeline and for a caller writing its own text alike.
- A record may name an Episode of another Scope, such as the one that supplied a foreign endpoint's name. The Citations a reader sees stay in the text's Scope.

## Considered options

- Versioned texts, as before. Nothing reads them once Search covers current belief only.
- Erasure counts in 256 buckets per Tenant. The random ID on the Scope's row does the same job with no counts and no locks of their own.
- A walk of the graph from what was erased, as before. It deletes more, and every new kind of text has to be added to it.

## Consequences

- The Store trusts the read, not the writer, for what a text was written from. A caller can still write anything with a fresh value.
- Facts a caller added from elsewhere, and values a model copied into another Episode's statements, are outside what Erasure promises.
- A save after any Correction or Erasure in the Scope is refused, even for an unrelated text, and the text is written again.
