# Prototype: the repeat and Correction rules of #706

For #714. Built on `prototype/no-borrowed-dates`. The code is
`crates/gnomon-model/src/said.rs`. `Log::marked` runs the #703 rules.

## Answer

Retract Episode reads as an Erasure does, and past reads never changed. This
held for 200,000 random histories on two Nodes and 200,000 on two Edges, under
each of five rule variants. It follows from the shape of the model: belief is a
function of the standing rows, and none of the rules adds stored state.

An Erasure differs from a history without the Episode for 6.1% of erased
Episodes (14,593 of 239,998), against 6.0% under #703 and 6.8% today.

## Reads that change

A former repeat whose original is erased is an ordinary write, open on both
sides. Example: `x` from 1 to 8, `y` from 8, then `y` with no date. Erase the
Episode of the dated `y`, and `y` reads for all time, over `x`. #703 kept `y`
from 8. See `a_fact_shown_as_march_stays_march_when_repeated`.

A plain undated write that restates a held value now takes its dates.

Against today's rules (reference model, Nodes, no Corrections, 60,000):

| A repeat stands | #703 | #706 |
|---|---|---|
| On the day it is aimed at | 10.5% | 16.6% |
| At its Reference time | 21.6% | 27.0% |

Against the #703 prototype, same transactions (200,000 each):

| Variant compared with all of #706 | Edges | Nodes |
|---|---|---|
| #703 | 23.8% | 32.6% |
| Correction rejects whole statements | 6.7% | 9.8% |
| Repeat dates for all properties together | 9.7% | 5.2% |
| Dates only from statements that took none | 0.3% | 0.1% |

The generators are built to reach corners. These are not production rates.

## Required properties

Share of accepted writes that state the required property and leave a day with a
value but without it:

| | Per property | Together |
|---|---|---|
| Nodes | 10,668 of 805,986 (1.32%) | 2,567 (0.32%) |
| of those, from plain writes | 8,095 | 699 |
| Edges | 0.15% | 0.18% |

Edges are spared because `holds` is dated too and gates every property.

## A rule #706 did not state

A Correction may give a property that none of the statements it names had. The
prototype cuts it to where those statements applied. Without the cut it covers
all time and leaves the property alone on days the Node did not hold.

## Running it

    cargo test --release -p gnomon-model --test said_agreed --test said_edges_hand --test said_changes
    GNOMON_MODEL_CASES=200000 cargo test --release -p gnomon-model --test said_random -- --nocapture --test-threads=1
    GNOMON_MODEL_CASES=60000 cargo test --release -p gnomon-model --test said_reference -- --nocapture
