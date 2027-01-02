# The statement rules

How belief is computed from Statements, and what each call stores. Two implementations follow this
file, the merge function and the reference model, and they share no logic (ADR-0066). The types are
in `mod.rs`, in this folder, which also says where each side lives. The decisions behind the rules
are in ADR-0062. Where this file and an ADR differ, the ADR is right.

If a rule here can be read in two ways, change the text. Do not settle it in code.

## Words used here

- **Instant.** Valid time is a line of whole microseconds. An instant is one of them. "Just before
  `t`" is the instant one microsecond earlier, `t.just_before()`.
- **Date.** A year, a month or a day in UTC, or a single instant (ADR-0008). It has a start, its
  first instant. One date is *inside* another when its start is in the other's period and its
  precision is the same or finer. It is *finer* when its precision is strictly finer.
- **Side.** The start (`from`) or the end (`to`) of a statement's time.
- **Time of a statement.** It covers the instants from the start of its `from` up to, and not
  including, the start of its `to`. So "until March" stops when March starts. A missing side is
  open and has no limit. A start at or after the end leaves *no time*.
- **Just inside** a `from` is its start. Just inside a `to` is just before its start.
- **Value statement.** A Contribution of a property, or a Correction. An Alias is not one.
- **Statements of a property.** The value statements and the Ends that hold it. A Replacement is a
  statement of `Holds` of the older Edge.
- **A reading** is what one property of one place reads at one instant: a value or nothing.
- **A run** is the longest unbroken stretch of instants around an instant that all have the same
  reading. A stretch that reads nothing is a run too.

## What counts

Belief is asked for at a known-at, or for now. A statement counts when all of these hold:

- its Recorded time is at or before the known-at
- its Episode is in the History
- its Episode is not retracted, or was retracted after the known-at

With no known-at, every stored statement whose Episode is in the History and not retracted counts.

Nothing else has any effect. A Correction, a Retraction or a Bound statement that names a statement
that does not count, or that is gone, is computed as if it did not name it. From here on,
"statement" means one that counts.

## Orders

There are two, and they can differ, because a statement from an Episode that waited to be processed
has the Recorded time of the Episode's arrival (ADR-0062).

- **Rank** chooses between statements: the Episode's Authority, then its Reference time, then the
  statement's Recorded time, then its number, then its position. The higher wins.
- **Stored order** is the number, then the position. "Earlier" and "later" statements are earlier
  and later in this order. A call only ever names statements that were stored earlier.

## The order of work

1. Take the dates each statement holds.
2. Bound statements move them.
3. A vaguer date reads as a finer one that agrees.
4. Dates nobody stated are worked out, one statement at a time in stored order.
5. For each place, property and instant, the highest-ranked statement gives the value.

**Stated date**, in a later rule, means the date on a side after steps 2 and 3, before step 4 fills
anything. It includes a date taken from the Reference time. The mark `from_reference` matters in
step 3 only.

## Step 1: the dates a statement holds

A value statement has the dates it holds. An End has its `at` as `from`, and no `to`. It gives its
property nothing, and that hides lower-ranked statements as a value does. A Replacement gets its
dates in step 4.

## Step 2: Bound statements

A Bound statement applies only if none of the statements it names has a higher Authority than its
own.

Take one named statement and the Bound statements that apply to it, highest rank first. For the side
that a Bound statement names, its *proposal* is:

- the date the statement itself holds on that side, when that date is inside the Bound statement's
  date, because a vaguer date never removes a finer one
- the Bound statement's date in any other case

The Bound statement sets the side to its proposal, with that date's mark `from_reference`. It does
nothing if a higher Bound statement has set that side, or if a higher Bound statement has set the
other side and the two would leave no time. A Bound statement that did nothing does not stop a lower
one from setting the side.

After the last Bound statement, if only one side is set, and it and the date the statement itself
holds on the other side leave no time, then the side goes back to the date the statement holds. No
lower Bound statement is tried again.

Each side that a Bound statement names is worked out by itself, so one can move while another does
not. The groups of ADR-0008, which move together or not at all, belong to the core on `main` (#757).

A Bound statement can move the `from` of an End. It never names an Alias, a Retraction, a Bound
statement, a Replacement or the `to` of an End, and never both sides of one statement.

## Step 3: a vaguer date reads as a finer one

Take the date on side S of a value statement X, after step 2. Another value statement Y narrows it
when all of these hold:

- Y has the same place, property and value
- X is not a Correction that names Y
- X's time and Y's time have an instant in common
- Y's date on side S is inside X's date and finer
- Y's Authority is equal to X's or higher
- Y's date on side S is not from the Reference time
- Y is not rejected just inside its date on side S

X then takes the finest such date. Of several that are equally fine, it takes the one whose Y ranks
highest.

Every condition uses the dates after step 2, and so do the rejections it asks about. A date that was
itself narrowed narrows nothing further. The end is narrowed first, and then the start, each only if
X still has time afterwards. When the finest date would leave X with no time, that side is not
narrowed, and no other date is tried.

A date from the Reference time can be narrowed. An End's date is not narrowed and narrows nothing.

## Rejections

- A Retraction rejects each statement it names, at every instant.
- A Correction rejects each statement it names that has the Correction's own property, over the
  Correction's stated time, an open side having no limit. It does not reject a statement of another
  property. Its rejection can go on past its stated `to`, as "A finer end that a Correction takes
  back" says.

Either rejects only a statement that does not rank above it.

A Correction's stated time uses its stated dates, after step 3, and never the dates step 4 gives it.
Only step 3 itself uses the dates after step 2. A Correction or Retraction goes on rejecting when it
is rejected, outranked or left with no time.

A date of a statement is *rejected* when its statement is rejected just inside that date.

### A finer end that a Correction takes back

"Until 15 March", corrected to "until March", reads until March. The Correction's stated time stops
where March starts. If its rejection stopped there too, the first statement would hold again from 1
until 15 March. So the rejection goes on to the finer end.

Take a Correction C that has a stated `to`, and one statement X that C rejects. The *finer ends* of
X are those of these dates that are inside C's stated `to`:

- the `to` of X after step 4
- the stated `from` of each End of the same property that is earlier than C in stored order, ranks
  above X and does not rank above C

C rejects X from the start of C's stated `from`, or with no limit when that is open, up to and not
including the start of the finer end that starts latest. With no finer end, the rejection stops at
the start of C's stated `to`. Each X is worked out by itself, so a named statement that holds until
15 April is not rejected after March starts. The value that C gives makes no difference.

X has finer ends only if C's stated time has an instant in common with the stated time of at least
one statement that C names and that has C's property. Take a value that holds only from 5 until 15
March. "Until March" leaves it no time, so the Correction says nothing, and the value stays.

Two rules ask about rejections where step 4 is not worked out: step 3, and the start of the newer
Edge of a Replacement. There the `to` of X is its stated one. In step 3, every stated date in this
section is the date after step 2.

No other end is taken back. That leaves an end that is there because another value or a Replacement
starts, and an End that is later than C.

## Readings

Every reading is made from a set of statements with their dates, and a set of rejections. At the
end of the work both are those of all statements. In step 4 the set of statements is smaller, and is
called a base. The rejections are still those of all statements, except while a Contribution is
worked out, as "Step 4" says. "Rejected", below, means rejected by one of the set's rejections.

The reading of a property at an instant is that of the highest-ranked statement of the property that
is in the set, covers the instant and is not rejected there. It is nothing when there is no such
statement, or when the statement is an End or a Replacement. On an Edge, every other property reads
nothing at an instant where `Holds` reads nothing.

### The date where a reading changes

A run ends where the reading changes, and its side there needs a date. Let `t` be the first instant
after the change. Look among these dates for those that start at `t`:

- the dates of the property's statements in the set, leaving out rejected dates
- the stated `from` of every Correction of the property, counted as an end, and its stated `to`,
  counted as a start. These mark where its rejection begins and ends. They are used even if the
  Correction is not in the set or is itself rejected
- the stated `from` of every End that is a finer end of a statement in the set and starts where a
  Correction's rejection of that statement stops, counted as a start. It is used even if the End is
  not in the set
- on an Edge, for every property, also the same dates of `Holds`

For the start of a run, take the finest of those that are starts, and if there are none, the finest
of those that are ends. For the end of a run, take the finest of the ends, and otherwise the finest
of the starts. There is always one. A side where the reading never changes is open.

### Instants that matter

Every date that any step gives a statement is one that some statement states, so a reading changes
only where a stated date starts. For one place these are the dates held by its value statements,
Ends and Bound statements and, for an Edge with a Replacement, the dates of the same kinds of
statement of `Holds` of the newer Edge. Between two neighbouring starts no reading changes. So it is
exact to read at each start and once before the first.

## Step 4: dates nobody stated

Go through the statements in stored order. Each is worked out from its base: the earlier statements,
with the dates they have after step 4. What a base reads at an instant, and the dates of its runs,
are as in "Readings".

**Rejections while a Contribution is worked out.** While it is, only the rejections that earlier
statements make apply,
Corrections' and Retractions' alike. This covers all of its base:

- what the base reads, on an Edge `Holds` too
- the dates of its runs, including the dates that mark where a Correction's rejection begins and
  ends, so a later Correction marks none
- the dates of each End and Replacement in the base. They are worked out again, as this step says,
  with the same rejections, and so can differ from their dates in belief. This applies to the start
  of the newer Edge of a Replacement too

A call names only value statements in a Correction, so no other dates in a base depend on which
rejections apply, and only those of Ends and Replacements are worked out again.

Only the rejections change. Steps 1 to 3 are as for belief, and so is which statements give the
newer Edge of a Replacement its stated dates. Every other rule, and belief itself, uses the
rejections of all statements. So an End or a Replacement still ends in belief where the reading of
all that is left would change.

**Contribution.** Its anchor is its Episode's Reference time, moved up to the start of its stated
`from` if that is later, and then to just before the start of its stated `to` if it is not before
that start. Its base leaves out each End and Replacement whose Authority is lower than the
Contribution's. If the base reads the Contribution's value for its property at the anchor, each side
the Contribution did not state takes the date on that side of the run around the anchor. If not,
those sides stay open. This is how a repeat keeps the dates already held.

**Correction.** It is never a repeat. It applies only where what it replaces applied. Take the
statements it names that have its own property and some time, rejected or not, with their dates
after step 4. With none, it keeps its stated dates. Otherwise it is cut. "Its own" date is its
stated one.

- Its `from` becomes the earliest `from` of theirs, if its own is open or starts earlier than that.
  If one of theirs is open, nothing is cut on that side.
- Its `to` becomes the latest `to` of theirs, if its own is open or starts later than that. If one
  of theirs is open, nothing is cut on that side.
- A date of theirs that is inside its own does not cut it, on either side. So a Correction to "from
  March" takes back "from 15 March". The earliest or the latest of theirs is found first, among them
  all. When that one is inside its own, no other date of theirs cuts that side. A `to`
  that is inside its own never starts earlier, so in practice this changes a `from` only. A finer
  `to` is taken back by what the Correction rejects instead.
- Where several of theirs start at that same instant, it takes the finest date. Where its own date
  starts there, it keeps its own.

A Correction that this leaves with no time says nothing. It gives no value and has no dates after
step 4. Its stated dates still count in every rule that uses stated dates: in step 3, for what it
rejects, for the date where a reading changes, and for the start of a newer Edge. The one exception
is that MoveDate does not name it.

**End.** Its `to` is the date of the end of the run around the start of its stated `from`, which is
where a Bound statement has moved it, if one has. The run is that of its base. So it lasts until the
reading would have changed anyway. Its base leaves nothing out.

**Replacement.** It is a statement of `Holds` of the older Edge, and gives it nothing.

- The older Edge has an anchor for each Contribution of its `Holds`, rejected or not, whenever it
  was stored: the start of its stated `from`, or its Episode's Reference time when that side is
  open.
- The newer Edge has the stated `from` of each value statement of its `Holds`, whenever it was
  stored, leaving out rejected dates. A Correction that says nothing gives its stated `from` here
  too.
- The Replacement's `from` is the earliest date of the newer Edge that starts after the earliest
  anchor of the older one. Of several at the same instant, it is the finest.
- Its `to` is worked out from its base as that of an End is, from the start of its `from`.

With no anchor, or no such date, it says nothing. The newer Edge's dates are after step 3, so they
need none of its step 4.

A statement that says nothing has no time and no dates after step 4, and is in no base.

## Belief

Belief about a place has the runs that read a value, for each property, from all statements with
their dates after step 4. `Holds` of an Edge is among them.

One property can be computed from its own statements and, on an Edge, those of `Holds`. A
Replacement also needs the statements of `Holds` of the newer Edge.

## Aliases

Two names are the same Alias when they are equal without outer spaces and without case. That is
Rust's `str::trim`, and then `str::to_lowercase`.

- Each Alias statement is a Contribution of one name for a Node. It has no Valid time, so no
  Correction, End or Bound statement reaches it. Nothing in steps 1 to 5 applies to it.
- A Retraction rejects the Alias statements it names that do not rank above it.
- Belief about a Node has one Alias for each name that some Alias statement gives that is not
  rejected. The highest-ranked Alias statement of that name that is not rejected gives the spelling,
  without outer spaces.
- A name stated again after a Retraction is an Alias again, because the Retraction names only
  statements stored before it.
- A value of a property called `name` is not an Alias.

An Alias therefore depends on the known-at and not on an instant of Valid time.

## What a call stores

A call is worked out from belief now, with no known-at, over the History before the call. It gives
the statements it adds, in the order given here, or a refusal. Each call lists its checks in order,
and the first that fails gives the refusal.

Every call is first refused with `EpisodeGone` when its Episode is not in the History or is
retracted, at whatever time. The Store makes its other checks, such as the Ontology's, itself.

Values go in order of property name, and `Holds` is last.

"The statements behind a reading" of a property at an instant are its value statements that state
the value read, have an instant in common with the run around the instant, and are not rejected at
the instant. Their dates are those after step 4. Nothing is behind a reading of nothing.

A call is accepted even if it can change no reading, because what it names ranks higher or has a
finer date.

- **Contribute.** `NoTime` if its `from` starts at or after its `to` starts. `Nothing` if the place
  is a Node and there are no values. It stores a Contribution for each value, and on an Edge one of
  `Holds` with the value `Value::held()`, all with the dates given.
- **AddAlias.** `Nothing` if the name is empty without its outer spaces. It stores one Alias
  statement with the name as given.
- **Correct.**
  - `NoTime` as for Contribute.
  - `Changed` if a property given does not read, at `at`, what the caller saw there, whether that
    was a value or nothing. On an Edge, also if `Holds` reads nothing at `at`.
  - `Nothing` if the place is a Node and no property given reads a value at `at`.
  - It stores a Correction for each value given, and on an Edge one of `Holds`, all with the dates
    given. Each one names the same statements: those behind the readings at `at` of every property
    given and, on an Edge, of `Holds`.
- **Retract.** `Nothing` if the caller names no property. `Changed` if a property named does not
  read, at `at`, the value the caller saw. It stores one Retraction that names the statements behind
  the readings of those properties at `at`.
- **RetractAlias.** `Changed` if the Node has no such Alias now. It stores one Retraction that names
  every Alias statement of that name that is not rejected.
- **MoveDate.** Let the run be the one around `at`, and `old` the date the caller saw.
  - `Changed` if the property reads nothing at `at`, or if the run's date on the side named is open
    or is not `old`, its precision included.
  - A side of a statement of the property *goes with* the call when two things hold. Its date,
    stated or after step 4, starts where `old` starts. And every statement that rejects it just
    inside that date is a Correction whose same side goes with the call. So a side that nothing
    rejects there goes with the call, and one that a Retraction rejects there does not. What rejects
    the statement at any other instant makes no difference. A statement that says nothing has no
    side that goes with the call. A statement is rejected only by later ones, so this is worked out
    from the latest statement to the earliest.
  - Of the sides that go with the call, it names each one whose stated date starts where `old`
    starts, other than of a Replacement. This is either side of a statement, and not only the side
    moved: with `a` from January and `b` from March, moving the end of `a` to April moves the start
    of `b`. It also names the side moved of each statement behind the reading at `at` whose date on
    that side, after step 4, starts there. This one is named even when a Correction that does not go
    with the call rejects it just inside that date, so that the move takes effect.
  - So a corrected statement moves with its Correction. If it did not, it would hold again where the
    moved Correction no longer rejects it.
  - `Nothing` if that names no side. This happens, for example, where a run ends only because a
    retracted Correction rejects up to there.
  - `NoTime` if the run would have no time with the new date on the side moved. Also if a statement
    named would have none with the new date on the side named and its date after step 4 on the other
    side. The new date goes on the side named even where step 4 had cut that side to a date other
    than `old`. Neither check is made when the new date starts where `old` starts.
  - It stores one Bound statement with the new date.
- **End.** It stores one End for each property named that reads a value at the start of `at` and the
  same value just before it. `Nothing` if there is none. To end an Edge, a caller names `Holds`.
- **Replace.** `Nothing` in any of these cases: the two Edges are the same one, one of them never
  holds, or no value statement of the newer Edge's `Holds` has a stated `from`. A rejected `from` is
  enough here, although it ends nothing while it is rejected. It stores one Replacement about the
  older Edge.

## Known limits

A later call can still change the dates that a repeat took, by a route that the rejections of step 4
do not limit. Both implementations build these as the rules say. Whether to change them is decided
in [#815](https://github.com/workandthrive-ai/gnomon-ai/issues/815).

- Step 3 uses all statements and rejections. Take `a` from March, then `a` with no dates and
  Reference time 10 March, corrected to `a` from 15 March. The Correction narrows the first
  statement to 15 March, so the repeat finds nothing at its anchor, and `a` reads for all time. A
  Retraction can also change which date narrows a statement.
- A Correction's stated `from` is a start of the newer Edge of a Replacement, whenever it was
  stored. A later one can move the end of the older Edge to its repeat's anchor or before, which
  opens the repeat.
- A moved date can take the source past the repeat's anchor, and the move does not name the repeat.
  Take `a` from January, then `a` with no dates and Reference time 1 February, corrected to `b`.
  Moving the start of `b` to March leaves `a` reading until March.

Moving a date of a Correction can bring back the value it corrected, when the Correction's date was
the vaguer one. Take `a` until 15 March, corrected to `b` until March. Moving the end of `b` to 10
March names only the Correction, because 15 March does not start where March does. 15 March is not
inside the new date, so it is no longer a finer end, and the rejection stops where 10 March starts.
So `a` reads again from 10 until 15 March. A start does the same when it moves past the finer start
of the corrected statement. Both implementations build this as the rules say. Whether to change it
is decided in [#812](https://github.com/workandthrive-ai/gnomon-ai/issues/812).

## Examples

All are about one property of one Node, or about `Holds`, and every Episode has the same Authority
unless one is given. Reference times are in the stored order. "March" is March 2024, and a day is a
day of 2024.

| Said, in stored order | Reads | Why |
|---|---|---|
| `a` from March. `a` from 15 March | `a` from 15 March | The vaguer date reads as the finer one |
| The same, and the second Episode is erased | `a` from March | Statements keep only what was said |
| `a` from March. `a` from 15 March, a date from the Reference time | `a` from March | Such a date narrows nothing |
| `a` from March, Authority 1. `a` from 15 March, Authority 0 | `a` from March | A lower Authority narrows nothing |
| `a` from 1 January until March. `a` from 11 until 14 March | `a` from 1 January until March, and `a` from 11 until 14 March | The times do not overlap, so the gap stays |
| `a` from 10 January until 1 June. `a`, no dates, Reference time 1 May | `a` from 10 January until 1 June | A repeat takes the dates around it |
| The same, but with Reference time 1 July | `a`, open on both sides | The value did not hold at its anchor |
| `a` from 1 March. Correct it to `a` from March | `a` from March | The first statement's date is rejected, so it gives no precision |
| `a` from 15 March. Correct it to `a` from March | `a` from March | The day is inside the Correction's own date, so it does not cut it, and it is rejected |
| `a` from 15 April. Correct it to `a` from March | `a` from 15 April | The Correction applies only where the first statement did |
| `a` until 15 March. Correct it to `a` until March | `a` until March | The day is inside the Correction's own date, so the rejection goes on to 15 March |
| `a` until 15 March. Correct it to `b` until March | `b` until March | The same, whatever value the Correction gives |
| `a` until 15 April. Correct it to `a` until March | `a` until 15 April | 15 April is not inside March, so the Correction rejects only up to where March starts, and the first statement holds after that |
| `a` from 10 January until 15 March. Correct it to `b`, no dates. Correct that to `b` until March | `b` from 10 January until March | The first Correction ends on 15 March after step 4, and that is its finer end |
| `a` from 10 January. It ended on 15 March. Correct it to `a` until March | `a` from 10 January until March | The End's date is a finer end of the first statement |
| `a` from 10 January. Correct it to `a` until March. It ended on 15 March | `a` from 10 January until 15 March | The End is later than the Correction, so its date is not taken back |
| `a` from 10 January. It ended on 15 March, Authority 1. Correct it to `a` until March, Authority 0 | `a` from 10 January until 15 March | The End ranks above the Correction |
| `a` from 5 March until 15 March. Correct it to `a` until March | `a` from 5 March until 15 March | The Correction's time and the first statement's have no instant in common |
| `a` from 10 January until 15 March. `a`, no dates, Reference time 1 February. Correct it to `a` until March | `a` from 10 January until March | The repeat keeps the dates it took, and the Correction takes back 15 March from both |
| `a` from January. `b` from 1 March, a date from the Reference time. `b`, no dates, Reference time 1 May. Correct `b` to `c`, no dates | `a` from January until 1 March, and `c` from 1 March | The Correction names the repeat, which keeps its date |
| `a` from January. `b` from May. It ended on 1 March. `b`, no dates, Reference time 1 June. Correct `b` to `c`, no dates | `a` from January until 1 March, and `c` from May | The repeat's base has the End as it was then, until May |
| `a` from January. `b` from May. It ended on 1 March. Retract `b` | `a` from January until 1 March | In belief the End uses all rejections, so no later value ends it |
| `a` from March. `a`, no dates, Reference time 10 March. Correct it to `a` from 15 March | `a`, open on both sides | A known limit of #815 |
| `a` from January. `a`, no dates, Reference time 1 February. Correct it to `b`, no dates. Move the start of `b` to March | `a` until March with an open start, and `b` from March | A known limit of #815 |
| `a` until 15 March. Correct it to `b` until March. Move the end of `b` to 10 March | `b` until 10 March, and `a` from 10 until 15 March | The known limit of #812 |
| `a` from January. Correct it to `b`, no dates. Move the start of `b` to February | `b` from February | The Correction goes with the call, so the statement it rejects does too |
| `a` from January. Correct it to `b`, no dates. Correct that to `c`, no dates. Move the start of `c` to February | `c` from February | The first Correction starts in January after step 4, so it goes with the call, and so does the first statement |
| `a` from January, Authority 1. Retract it, Authority 1. `a` from January, Authority 0. Move its start to February, Authority 0 | `a` from February | The retracted statement is not named, so its Authority does not stop the Bound statement |
| `a` from 15 March. Correct it to `b`, no dates. Retract `b` | nothing | A rejected Correction still rejects |
| Edge 1 from 2 January. Edge 2 from 14 March, and it replaced Edge 1. Then Edge 2 is also said to hold from 1 February | Edge 1 from 2 January until 1 February | The end moves with the newer Edge's earliest start |
| Edge 1 from 2 January. Edge 2 from 14 March, and it replaced Edge 1. Retract that Edge 2 held | Edge 1 from 2 January, with an open end | A rejected start ends nothing |
