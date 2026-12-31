# The statement rules

PROTOTYPE. The rules of issues #706, #712, #714 and #728, written out once for
two implementations that share no logic. The types are in `mod.rs`.

## Belief

Belief after `k` transactions is one function of the statements with `tx < k`
whose Episode stands (`Gone::stands`). Names of statements that do not stand
(a target, a replaced statement) do nothing.

## Rank

A statement's rank is (its Episode's Authority, its Episode's Reference time,
`tx`, its index). Higher wins.

## The order of work in a read

1. Stated dates.
2. Bound statements move them.
3. A vaguer date reads as a finer one that agrees.
4. Dates nobody stated are worked out, statement by statement in index order.
5. For each place, property and day, the highest-ranked statement in effect
   gives the value.

## Stated dates

Where a later rule says a "stated date", it means the date after steps 2 and 3,
before step 4 fills anything.

A Contribution or Correction has the dates it holds. A date is a period: `day`
is its first day. A statement covers the days from `from.day` up to but not
including `to.day`. A missing date is open.

An End has `from = at` and no `to`, and gives its property no value (null).

## Bound statements

A Bound applies only if no standing target has a higher Authority than the
Bound's own. Applicable Bounds are taken highest rank first. For one target, a
Bound sets the side it names unless a higher one has set that side, or it would
leave no time against a side already set by a higher one. If the target still
has no time, its lowest-ranked moves are dropped until it has.

A Bound whose period contains the target's own stated date on that side does
not replace it: a vaguer date never removes a finer one.

## A vaguer date reads as a finer one

Take the date on side S of a Contribution or Correction X, after step 2. A
Contribution or Correction Y narrows it when all of these hold:

- same place, property and value
- X is not a Correction that replaces Y
- X's and Y's times overlap
- Y's date on side S lies inside X's period and is strictly finer
- Y's Authority is equal to X's or higher
- Y's date is not `from_reference`
- Y is not rejected (by a Retraction or Correction) on the day just inside its
  date: its first day for a start, the day before its end for an end

X then reads the finest such date. Among several of the finest precision, the
highest-ranked Y. All narrowing is worked out from the dates as they were after
step 2, not from already narrowed ones. The end is narrowed first, then the start;
either is not done if it would leave X with no time. A date that is `from_reference` can be narrowed by this rule
but narrows nothing.

## Rejections

- A Retraction rejects each target whole, over all time.
- A Correction rejects each statement it replaces, for that statement's
  property, over the Correction's stated time (`from`, `to`; all time when
  unstated). It rejects only a property the Correction itself gives: a
  Correction statement holds one property, so it rejects only targets of that
  property.
- Either rejects only a statement whose (Authority, Reference time, `tx`) is
  not above its own.

A Correction's stated time is its dates after step 3. Step 3 itself asks what
is rejected with the Corrections' dates after step 2.

## Dates nobody stated

Go through statements in index order. Each works from a **base**: the
statements in effect that have a lower index, with their Bounds, narrowing and
filled dates, under all standing rejections.

**Reading the base.** The value of a property of a place on a day is that of
the highest-ranked statement in the base that covers the day and is not
rejected there. On an Edge, no other property reads anything on a day where
`Holds` reads nothing.

- **A Contribution** (a repeat is one). If the base reads the same value for its
  property at its anchor, each side it did not state takes that side of the
  run of days, around the anchor, over which the base reads that value. The
  anchor is its Episode's Reference time, moved inside its stated sides (up to
  `from.day`, then down to `to.day - 1`).
- **An End** takes its `to` from the run of days around `at.day` over which the
  base's reading of that property does not change (a value or nothing).
- **A Replacement** gives `Holds` of the older Edge a null from the earliest
  stated start (after step 3) of a standing `Holds` Contribution or Correction
  of the newer Edge, not rejected on that start, that is after the older Edge's earliest anchor. The older Edge's anchor
  for each of its `Holds` Contributions is its stated `from.day`, or its
  Episode's Reference time. With no such start, or no anchor, it says nothing. Its `to` is
  filled as an End's is.
- **A Correction** is never a repeat. It applies only where what it replaces
  applied: it is cut to the hull of the dates of the named statements of its
  property, an open side of the hull cutting nothing. With none of its
  property, it is not cut.

A base for a Contribution leaves out an End or Replacement of lower Authority
than the Contribution: an ending of lower Authority never cuts a statement
short. A base for an End or Replacement does not.

A filled date keeps the precision that the run of days shows for that side
(below), computed in the base.

## Reads

For a place, property and day: the value of the highest-ranked statement in
effect that covers the day and is not rejected there. An Edge reads nothing for any
other property where `Holds` reads nothing. `Holds` is not returned by a read, but is
compared. A null value reads nothing.

Where there is a value, the cell also has the start and end of the run of days
that read it: the nearest day, among the dates of that property's statements
(on an Edge, those of `Holds` count for every property), where the reading
changes. The precision of such a day is the finest stated for
it on its own side (starts for a start, ends for an end) among those same
dates, else on the other side. The dates are those of statements in effect
after step 4, and of Corrections' stated `from` (an end for the run it cuts) and
`to` (a start). Where there is no date, the side is open (`None`).

## What a call stores

`store` returns the statements the call adds, or `None` when it is refused.
Refusals and targets are worked out from belief after the transactions so far
(`k = t`). A call whose Episode does not stand is refused.

- **Contribute**: one Contribution for each value. On an Edge, also one for
  `Holds` with `HELD` and the same dates, unless the values already hold
  `Holds`.
- **Correct**: refused unless some property given reads a value at `day` (on an
  Edge, unless the Edge holds at `day`). The targets are, for each property the
  caller saw (those given; on an Edge also `Holds`), the statements in effect
  that state the value read at `day` and overlap its run of days, and are not
  rejected at `day`. It stores one Correction for each value given (on an Edge
  also one for `Holds`), each replacing all the targets.
- **Retract**: refused if none of the named properties reads a value at `day`.
  The targets are as for a Correction, over the named properties that read a
  value. Naming `Holds` retracts the Edge. It stores one Retraction.
- **MoveDate**: refused unless the property reads a value at `day`. Let `old` be
  the day of that side of the run; an open side is refused. A statement that says nothing (a Correction cut to no time) is
  not a target. The targets are every side of every
  statement of that place and property, other than a Replacement, whose stated
  date is on `old`, and the named side of the Correction-style targets that
  have that side on `old`. Refused if there are none, if the move would leave
  the run with no time, or if it would leave a target statement with no time,
  unless the date does not change.
- **End**: one End for each named property that reads a value at both `at.day`
  and `at.day - 1`, the same value. Refused if none does.
- **Replace**: refused unless both Edges exist (some day holds) and the newer
  Edge has a stated start. It stores one Replacement on the older Edge.
