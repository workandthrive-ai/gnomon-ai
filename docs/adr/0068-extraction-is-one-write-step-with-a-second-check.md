---
status: accepted
---

# Extraction is one write step, with a second check on every change

After mention extraction and Resolution, one call on the main model writes everything an evidence Episode states: properties, Edges, repeats, changes, endings and mistakes. It sees at most 50 held facts, and a second call checks every write that would replace, end or remove one of them. We chose this because separate property, Edge and contradiction calls could not move a fact from one shape to another, and without being shown a detail a model gives it a second name (31% of later statements landed on the same property, against 98.2% with every detail shown).

## The calls

- **Finding facts.** A small model rewrites the Episode into how each fact may already be held. Each rewrite, and the Episode, is searched by word and vector over the whole Scope, over every Node property and Edge, ended and future ones included.
- **Writing.** The write step names only resolved mentions, the Speaker and the Nodes of the facts it was shown. Property values are returned as text that code checks against the Kind, because a reply schema with one typed shape per property is refused above about 10 properties.
- **With no Kinds registered**, a detail is kept as a named property of a Node. A value such as a code or a date is not a Node.
- **What it becomes.** A new fact or a repeat is a Contribution. A changed relation is a Contribution and a Replacement. Something that ended is an End of validity. A mistake is a Correction, or a Retraction with or without a new Edge. A moved date is a Bound statement.
- **Dates.** An undated property change starts at the Reference time, and so does an Edge said to replace another. A plain new fact keeps an open start, and a second Edge alone ends nothing. The date of an event is a value, not Valid time.
- **The check** sees one held fact and the Episode, not the proposed write, and answers whether the fact is still true, stopped being true or never was. When it is still true, the write adds under a new property name that the check gives.
- **Stale facts.** If the Store refuses a statement because what the model saw no longer holds, the step runs again, at most 3 times.
- **Kinds.** An Edge that breaks its endpoint rules after a Node fell back to a parent Kind is written as a root Edge, with the Edge Kind's name as its verb.

## Considered options

- Keeping the separate calls. They found more stated Edges (98.0% against 95.9%) but invented 4 required values where the one step invented none.
- Showing only the facts of the mentioned Nodes. It found the right one for 29 of 58 changes, against 58.
- A prompt change in place of the second check. Two tries still overwrote in 3 to 4 of 8 calls.

## Consequences

- Zero overwrites is the bar and is not met. The check let through 3 in 378, lost 2.5% of real changes, and stopped all 16 harmful writes recorded before it.
- A lost change leaves the old value beside the new one. An overwrite loses it, so the check leans that way.
- Extraction removes no Alias. A caller does.
