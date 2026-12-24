---
status: accepted
---

# A change the Episode says replaced an Edge ends it at the Reference time

"I moved from Acme to Initech" states no date, so the new Edge had an unknown start, an Edge with an unknown start closes nothing (ADR-0048, `contradict.rs`), and both Edges stayed current (#594). When an Episode says a new Edge replaces an earlier one, with words such as "moved", "switched", "no longer" or "left", but gives no date, the new Edge now starts at the Episode's Reference time, and the contradiction rules end the older Edge there. It amends ADR-0048, which said a change with no stated time ends nothing. We chose this because a memory that answers "where does Ana work?" with two employers is wrong, and ADR-0047 already ends a Node property at the Reference time when the Episode gives no date.

## The rule

- The Edge prompt's Valid time rules (`VALID_TIME_RULES`) carry one added exception. When the Episode says a new Edge replaces an earlier one and gives no date, the model gives the Reference time as the new Edge's start, with precision `instant`. Nothing else changes: the existing contradiction code ends the older Edge at that start.
- "Now" and "started" alone do not say an earlier Edge ended, so "Ana works at Initech now" closes nothing. Neither does a statement with no change in it. A person can hold two jobs, and an Edge Kind has no way to say it holds one target at a time (#589 was closed as not planned).
- The rule covers every Edge Kind, root Edges included.
- The start is stored as an ordinary bound. A read cannot tell it from a date the Episode gave. The Citation names the Episode, and the Reference time is that Episode's. It is the Episode's own bound, so an Erasure of the Episode removes it with the rest of what the Episode stated.

## What was measured

Two Episodes with no registered Kinds, on the code at `0769a5d` (which has the root-Edge verb, #600) and live models: "Ana works at Acme." on 2024-01-10, then the second one on 2024-06-01. Five trials each. A trial counts the Edges current on 2024-06-02.

| Second Episode | Current prompt | With the rule |
|---|---|---|
| "Ana moved from Acme to Initech." | 2 current, 5 of 5 | Acme ended, 5 of 5 |
| "Ana switched from Acme to Initech." | not run | Acme ended, 5 of 5 |
| "Ana no longer works at Acme. She works at Initech." | not run | Acme ended, 5 of 5 |
| "Ana works at Initech now." | 2 current, 5 of 5 | 2 current, 5 of 5 |
| "Ana works at Initech." | 2 current, 5 of 5 | 2 current, 5 of 5 |

An earlier wording that also counted "now" ended Acme in 5 of 5 for "now" as well, and was dropped for the reason in the second bullet above. In the trials where the rule ended Acme, the end and the new start were both exactly 2024-06-01T09:00Z. With precision `day` they were 2024-06-01T00:00Z, nine hours before the message was sent.

## Considered options

- Keep the rule and let ADR-0049's "a fact changes" cases accept both Edges as current. Five of five trials left both current, so a later question about Ana's employer would return two.
- A new extraction field that says a change was signalled, with code supplying the Reference time. It needs a schema change and a second place that knows the rule, and the prompt rule alone ended Acme in every signalled trial.
- Mark an inferred start so a read can tell it from a stated one. It needs a Store change. The Citation already points at the Episode, so this can wait for a reader who needs it.
- Treat "now" as a replacement. It would end the first job of someone who has two.
- Precision `day`. It stores midnight, before the Episode existed.

## Consequences

- The model judges whether the words signal a replacement. Five trials of five phrasings say nothing about other wording, other languages, a long message with several relations, or a message that uses these words about something else.
- An Episode that reports a move after the fact ends the older Edge at the time of the report, which is later than the move. The Episode gave no earlier time.
- ADR-0049's "a fact changes" cases must use a replacement word. A case that says only "now" expects both Edges current.
- The prompt set has no case for this yet. A change to the rule counts as a change to an Extraction prompt under ADR-0049, so the memory-quality section runs again after it.
