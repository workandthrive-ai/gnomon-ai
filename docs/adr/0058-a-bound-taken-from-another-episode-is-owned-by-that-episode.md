---
status: accepted
---

# A bound taken from another Episode is owned by that Episode

A Contribution and a statement row store only the bounds their own Episode stated. When a write needs a bound that another Episode stated, the Store records it as a borrowed bound: a bound statement on the Contribution, owned by the Episode that supplied the instant, one for each supplier. Erasing or retracting every supplier leaves that bound unstated. It amends ADR-0007, ADR-0008 and ADR-0031. We chose this because copying the instant into a row that only the new Episode owns keeps it after the Episode that stated it is erased (#598), and leaving it out widens the Valid time while that Episode still stands.

## Where a bound is borrowed

| The write | What it borrows |
|---|---|
| A repeated statement of an Edge | The held Version's bounds, where the repeating Episode stated none or a wider one |
| A new Edge older than one it contradicts | Its end, from where the other Edge's Version starts |
| A Correction clipped to the held Version | The bounds it was clipped to |
| An End of validity | The end of the Version it ends |
| A Retraction | Both bounds of the Version it retracts |

## The rules

- While every Episode stands, every read returns what it would if the instant were copied.
- A real bound statement beats a borrowed bound, and ranked merge never holds a borrowed one. Otherwise an Episode of higher Authority would ignore the bound of the Episode it borrowed from.
- A caller names the Version to borrow from, and the Store works out which Episodes supplied each bound. A caller that named the supplier could name the wrong one, and Erasure would miss the bound.
- A bound the writing Episode stated itself is its own and is stored on its Contribution. A write borrows nothing on a side it states, except a Correction.
- A Correction may state a wider bound than the Version it is clipped to has. Its statement row and its Contributions then store the wider bound as its own, and it borrows the narrower one too, which applies in its place while a supplier remains. Without this, erasing one Episode would leave the Correction covering time that no remaining Episode disputes, although its own Episode said when it applied (#624). Where its Episode stated no bound, the side is stored open.
- `list_statements` shows a borrowed bound while a supplier remains.
- A Retraction counts for nothing once every Episode that cited the Version it retracts is erased or retracted. An Erasure deletes such a Retraction, and an Episode Retraction must read the same. Otherwise the Retraction loses its borrowed bounds, covers all time and removes values of other periods.
- A later Episode that states an instant already borrowed on the same Node or Edge becomes a supplier of it, with a borrowed bound of its own. Otherwise erasing the first supplier leaves the bound unstated although a standing Episode says it. This holds only within one Node or Edge. A new Edge older than another borrows its end from the other Edge's Version, and an Episode that later states that instant for the other Edge does not become its supplier.
- A later supplier's borrowed bound takes the coarser of the precision it states and the finest the bound is borrowed in, so that adding it changes no read while the other suppliers stand. So once they are gone the bound can read coarser than the later Episode stated it, unless that Episode's own Contribution or bound statement gives it. An Episode that is retracted states nothing and supplies nothing, and an instant counts as borrowed only while a supplier of it is not retracted (#626).

## Considered options

- A confirmation: a new kind of Contribution whose missing bounds come from other Episodes, counting only where nothing else holds. It fixes only the repeated statement, so the other four writes need a second mechanism.
- Copying the instant and recording which Episodes it came from. An Erasure would have to rewrite Contribution rows, which are otherwise never updated.
- Leaving the copy out. A repeat with no date would make the start unknown while the Episode that stated it still stands.

## Consequences

- The prototype shows the rules above, except that of a later supplier, which #626 built.
- The Store's Erasure of an Episode fails today when a bound statement of another Episode sits on a Retraction's Contribution, because that bound statement has no cascade. Borrowed bounds sit on such Contributions, so the fix for that failure ships with this change (#619).

- An End of validity or a Retraction whose supplier is gone covers more time, and can then override statements from older sources about other periods. So can a Correction, but only over the time its own Episode stated: once every supplier of a side is gone, that side is the bound its Episode stated, and is open only where the Episode stated none.
- A statement of a bound that changes no bound is recorded only as a borrowed bound, on the Contributions that borrow the instant when it is made (#626). So it supplies nothing to a borrow made later, if nothing borrowed the instant then or if the Episodes that did are erased or retracted before that borrow. Erasing the other suppliers then leaves the bound unstated, although the Episode that made the statement stands. A write that states the instant has a Contribution of its own and does supply a later borrow.
- An Erasure's result can differ from a history in which the erased Episode never existed. If one Episode writes "from 2019", a second writes "from 2018" and a third repeats the statement, the repeat borrows 2018. Erasing the second leaves the start unknown, although the first still says 2019. Nothing the erased Episode supplied remains.
