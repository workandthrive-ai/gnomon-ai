---
status: accepted
---

# Statements are kept, and current belief is computed by versioned code

The Store keeps what each Episode said about a Node or an Edge, as statements that hold nothing the Episode did not say. Belief is computed from them by one Rust function, and only current belief is stored, as a cache with its Search rows. A read at a past known-at runs the same function over the statements whose Episodes gnomon had received by then. We chose this because storing a merged Version forced a write to borrow dates it did not state, and Erasure then had to track who owned each borrowed date and replay history.

It will replace ADR-0007, ADR-0055 and ADR-0058, which describe the code on `main` until the new core takes over.

## Statements

| Kind | What it holds | What it names |
|---|---|---|
| Contribution | one value for one property, and the start and end the Episode stated | nothing |
| Correction | a value and the stated time | the statements it replaces |
| Retraction | nothing else | the statements that were never true |
| End of validity | a property and an instant | a Node or Edge |
| Bound statement | an instant | the statements whose date it moves, and the side of each |
| Replacement | that one Edge replaced another | the newer Edge |

A caller names no statement ID. A Correction, a Retraction and a Bound statement name a Node or Edge, an instant and what the caller saw there. The Store picks the statements in effect and refuses the write when what the caller saw no longer holds. One kind of statement that is not in effect is picked too. A Bound statement also names a statement that is rejected on the date moved, if only Corrections whose date moves with it reject it there. Otherwise the value they corrected would hold again in the time the move leaves. It names nothing that a Retraction rejects there. A statement of the value the caller saw, in effect at the instant the caller saw, is moved even where a Correction that stays rejects it on the date moved, so that the move takes effect. A move names the start of one statement and the end of another when both have the date, whichever side the caller named.

## Order

Authority, then Reference time, then Recorded time, then a counter on the Scope (ADR-0064). There is no latest-wins rule and no per-Kind Merge rule. A Correction or Retraction rejects only what ranks no higher than itself. A Bound statement needs only an Authority that is not lower.

## Rules of the computation

- **Order of work.** Stated dates, then Bound statements, then a vaguer date reads as a finer one that agrees, then the dates nobody stated, then the highest-ranked statement in effect gives each property's value on each day.
- **Repeats** are not marked when written. A Contribution whose value already holds at its Reference time takes the dates around it on the sides it did not state, property by property. Otherwise those sides are open. "Already holds" is judged on the statements stored before it, without the rejections that later ones make when the dates nobody stated are worked out. The steps before that one still use every statement, so a later call can still change what a repeat takes (#815).
- **A vaguer date** reads as a finer date inside it, when both state the same value and side of one property, their times overlap, the finer one has equal or higher Authority and it was not taken from the Reference time. A date taken from the Reference time, as on an undated change, is recorded as such.
- **A Correction** rejects only the properties it gives a value for, over the time it states, and applies only where what it replaces applied. A date of a replaced statement that is inside the Correction's own date does not cut it, so a Correction to "from March" takes back "from 15 March". An end inside the Correction's own end is taken back too, so "until 15 March", corrected to "until March", reads until March. For that, the Correction rejects past the time it states, up to the finer end, whether the replaced statement holds that end or an earlier End of validity set it. An End that ranks above the Correction keeps its date. Only statements of its own property cut it. It is never narrowed by a statement it replaces.
- **A Retraction** rejects each named statement whole.
- **A Replacement** ends the older Edge where the newer one is stated to start, and moves with that start. It belongs to the Episode judged to say it. A newer Edge whose start is rejected starts none.
- **On an Edge**, no property reads anything where the Edge does not hold.
- **Targets all gone.** A statement stays as long as its Episode does, unless an Erasure removes its Node or Edge. A Retraction and a Bound statement with no target then do nothing, and a Correction's value still stands.
- **One property** can be computed from its own statements and, on an Edge, those of whether it holds.
- **Aliases** are a set. Each Contribution states one name, has no Valid time and is removed by a Retraction of that name, which compares without case or outer spaces.

## Known-at and versions

- Known-at is when gnomon received the Episode, however long processing takes. A write takes that time only while its Episode waits to be processed, and otherwise the time of the write. The write time is kept as well.
- A past answer can change only through an Erasure, or through processing an Episode gnomon had already received. A direct write still being committed can appear when a read at a recent known-at is repeated.
- Each saved belief records the merge version that made it. An upgrade takes over at one instant for the whole database, recorded by an explicit step that only the migrating role may run. A read at a known-at before it uses the version then in force, so history can show a change at the takeover. A process that finds an active version it does not know computes no belief.

## Considered options

- One merge pass that stores Versions, changed to borrow nothing. The prototype showed the statement design works, so this fallback was not needed.
- Keeping past belief in rows. A change to the merge would leave two kinds of history, and Erasure would have to rewrite it.
- Freezing every old merge function, or running the newest one over all history. The second rewrites past answers.
- Marking repeats when they are written. A repeat whose original is erased would then behave as before the Erasure, but the mark is one more thing an Erasure has to undo.

## Consequences

- Retract Episode reads as Erase Episode at every known-at. Neither is the same as the Episode never having existed, because other writes chose what to name while it was there.
- A repeat whose original is erased is an ordinary undated write, open on both sides, and can outrank other values over all time.
- A Retraction brings back a value the retracted statement outranked, and rejects the whole statement even where it had been cut in two.
- A Replacement goes with its Episode, even while a repeat of the older Edge stands.
- No merge is checked in SQL. A wrong cache is found and rebuilt by one Store operation, under the Scope's lock, in bounded batches (ADR-0067).
