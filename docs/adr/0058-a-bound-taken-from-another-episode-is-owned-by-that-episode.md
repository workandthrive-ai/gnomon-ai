---
status: accepted
---

# A bound taken from another Episode is owned by that Episode

A Contribution and a statement row store only the bounds their own Episode stated. When a write needs a bound that another Episode stated, the Store records it as a borrowed bound: a bound statement on the Contribution, owned by the Episode that supplied the instant, one for each supplier. Erasing or retracting every supplier leaves that bound unstated. It amends ADR-0007, ADR-0008, ADR-0028 and ADR-0031. We chose this because copying the instant into a row that only the new Episode owns keeps it after the Episode that stated it is erased (#598), and leaving it out widens the Valid time while that Episode still stands.

## Where a bound is borrowed

| The write | What it borrows |
|---|---|
| A repeated statement of an Edge | The held Version's bounds, on each side where the repeating Episode did not state the same instant in the same precision. A different bound it stated is then a bound statement of its own, over the borrowed one |
| A new Edge older than one it contradicts | Its end, from where the other Edge's Version starts. A repeat of an Edge the graph already holds does not borrow here (see the last consequence) |
| A Correction clipped to the held Version | The bounds it was clipped to |
| An End of validity | The end of the Version it ends |
| A Retraction | Both bounds of the Version it retracts |

## The rules

- While every Episode stands, every read holds the values at the instants it would if the instant were copied. The precision a read shows can be finer than a copy's: the bound is borrowed in the finest precision any supplier stated it in, on either side, and the Version it is taken from shows that of the side that starts there (ADR-0008). Whether a borrow should be capped at the Version's precision, as a later supplier's is at the borrowed one, is open.
- A real bound statement beats a borrowed bound, and ranked merge never holds a borrowed one. Otherwise an Episode of higher Authority would ignore the bound of the Episode it borrowed from.
- A caller names the Version to borrow from, and the Store works out which Episodes supplied each bound. A caller that named the supplier could name the wrong one, and Erasure would miss the bound.
- The suppliers are the standing Episodes that stated the instant for the Node or Edge the Version is of: by a Contribution of any property whose start or end it is, or by a bound statement in effect there. Either side counts, because a Version begins where another value ends as well as where its own begins. A Retraction with nothing left to retract supplies nothing.
- The Version may be of another Node or Edge of the same Scope. The write then takes that one's lock after its own, and fails with a serialization failure when another transaction wrote that one after this transaction began, as a write to it would (#266). Without this, a write that would succeed when run again is refused as an invalid write, which the Pipeline records as a permanent failure. A deadlock between two such writes also ends in a failure that can be run again.
- A side the Version leaves unknown leaves nothing to borrow.
- One call of the Store borrows nothing on a side it states, except a Correction. A bound the writing Episode stated itself is its own: a write stores it on its Contributions, and a repeat states one that differs from the Version's by a bound statement, in a second call. A repeat stops stating bounds once the Edge no longer holds the repeated value at the Reference time (#630).
- A Correction may state a wider bound than the Version it is clipped to has. Its statement row and its Contributions then store the wider bound as its own, and it borrows the narrower one too, which applies in its place while a supplier remains. Without this, erasing one Episode would leave the Correction covering time that no remaining Episode disputes, although its own Episode said when it applied (#624). Where its Episode stated no bound, the side is stored open. The Correction needs a current Version over the Valid time the borrowed instants give, not over the wider one it stores.
- `list_statements` shows a borrowed bound while a supplier remains.
- A Retraction counts for nothing once every Episode that cited the Version it retracts, or that stated its value and is missing from its Citations (#587), is erased or retracted. An Erasure deletes such a Retraction, and an Episode Retraction must read the same. Otherwise the Retraction loses its borrowed bounds, covers all time and removes values of other periods.
- A later Episode that states an instant already borrowed on the same Node or Edge becomes a supplier of it, with a borrowed bound of its own. Otherwise erasing the first supplier leaves the bound unstated although a standing Episode says it. This holds only within one Node or Edge. A new Edge older than another borrows its end from the other Edge's Version, and an Episode that later states that instant for the other Edge does not become its supplier.
- A later supplier's borrowed bound takes the coarser of the precision it states and the finest the bound is borrowed in, so that adding it changes no read while the other suppliers stand. So once they are gone the bound can read coarser than the later Episode stated it, unless that Episode's own Contribution or bound statement gives it. An Episode that is retracted states nothing and supplies nothing, and an instant counts as borrowed only while a supplier of it is not retracted (#626).

## Considered options

- A confirmation: a new kind of Contribution whose missing bounds come from other Episodes, counting only where nothing else holds. It fixes only the repeated statement, so the other four writes need a second mechanism.
- Copying the instant and recording which Episodes it came from. An Erasure would have to rewrite Contribution rows, which are otherwise never updated.
- Leaving the copy out. A repeat with no date would make the start unknown while the Episode that stated it still stands.

## Consequences

- The prototype shows the rules above, except those of a later supplier (#626), of a Correction's wider bound (#624) and of the lock on another Node or Edge, which came after it.
- An End of validity or a Retraction whose supplier is gone covers more time, and can then override statements from older sources about other periods. So can a Correction, but only over the time its own Episode stated: once every supplier of a side is gone, that side is the bound its Episode stated, and is open only where the Episode stated none.
- A statement of a bound that changes no bound is recorded only as a borrowed bound, on the Contributions that borrow the instant when it is made (#626). So it supplies nothing to a borrow made later, if nothing borrowed the instant then or if the Episodes that did are erased or retracted before that borrow. Erasing the other suppliers then leaves the bound unstated, although the Episode that made the statement stands. A write that states the instant has a Contribution of its own and does supply a later borrow.
- An Erasure's result can differ from a history in which the erased Episode never existed. If one Episode writes "from 2019", a second writes "from 2018" and a third repeats the statement, the repeat borrows 2018. Erasing the second leaves the start unknown, although the first still says 2019. Nothing the erased Episode supplied remains.
- A Retraction that stands only for an Episode that stated no dates has lost its borrowed bounds and covers all time. Its suppliers are gone, and the Episode that wrote the Node or Edge with no dates still stands behind the Version. Two tests in `borrowed_bound.rs` pin this. Whether such a Retraction should count for nothing instead is open.
- Only a Correction keeps a wider bound its Episode stated under a borrowed one. A new Edge older than another, whose Episode stated a later end than where the other's Version starts, stores only the borrowed end. Once its suppliers are gone the Edge has no end, although its Episode stated one. Whether it should keep the later end, as a Correction does, is open.
- A repeat of an Edge the graph already holds, which is the older of two that contradict, is a gap in the rule this decision states. The Pipeline ends that Edge where the other's Version starts by a bound statement of the repeating Episode, so the instant stays after every Episode that stated it is erased or retracted, and a later end the repeating Episode stated is lost. A borrowed bound on the repeat's own Contributions would not end the Edge, because the earlier Episodes' Contributions run on. It needs a bound statement that is in effect only while both the repeating Episode and a supplier stand, which the Store does not have. `a_repeated_older_edge_keeps_the_end_it_took_from_an_episode_that_is_gone` pins what happens today.
