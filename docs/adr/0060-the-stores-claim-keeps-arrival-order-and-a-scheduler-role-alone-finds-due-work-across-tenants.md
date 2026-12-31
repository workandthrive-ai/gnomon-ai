---
status: accepted
---

# The Store's claim keeps arrival order, and a scheduler role alone finds due work across Tenants

ADR-0036 promises that queued Extraction is applied in arrival order within a Scope, and that a worker finds due work without being given a list of Scopes. The queue claims the record due longest, two workers can claim two Episodes of one Scope, and no policy lets any caller read across Tenants. This record settles how both promises are kept. It amends ADR-0009, ADR-0011 and ADR-0029.

## Arrival order

The arrival order of a Scope is the order of its Extraction stage records by creation time, then Episode ID. The creation time is the start of the transaction that queued the stage, which for `add_episode` is the transaction that stored the Episode. A retry of the same call keeps the record and its place.

Commit order can differ from this order. It differs only between calls whose transactions overlapped, and neither such call had returned when the other began. So a message recorded after another call returned is always later. An Episode that commits late takes its earlier place among the records not yet claimed. It does not undo an Extraction already running or applied.

## One Extraction of a Scope at a time

A stage record gains a mark that says it is in the order. A claim takes a marked record only as follows.

- While a marked record of the Scope is running, only that record can be claimed, once its lease ends.
- Otherwise only the earliest marked record that is pending or waiting for a retry can be claimed, and only when it is due.
- A succeeded or failed record holds nothing back.

Before it takes a marked record, the claim takes an exclusive advisory lock of the Scope's queue, without waiting. While another claim holds that lock, it skips the Scope's marked records and can still take its records outside the order. It reads the records after it holds the lock. The lock ends when the claim commits, so none is held during a model call. Without the lock, two claims can each see a different earliest record when one record commits between them.

A stage has passed the retry limit when it has had its most attempts and was queued 24 hours ago or longer, and it is then not claimed again. For a stage that waits for a retry, the 24 hours are counted to the end of its last attempt, so a retry set before they passed still runs. The claim marks it failed and goes on to the next record, so an Episode that kills its worker on every attempt does not hold its Scope for good.

A running record is first even when an earlier one has since appeared. So an abandoned worker cannot commit beside a new claim: either it finishes before its record is claimed again, or the new claim gives the record a new `claim_id` and its write is refused.

A claim takes the first attempt of a Passage embedding stage before any other stage it may claim (ADR-0061). A later attempt takes its turn by due time with the rest. Otherwise an embedder that fails could keep a Passage stage always due, and no Extraction of the Scope would be claimed.

The claim of one named Episode's stages and the count of due work follow the same rule.

## What is in the order

The mark is set when a record is written and defaults to off. The Pipeline sets it only on the Extraction record of an `add_episode` with `wait: false`. So these are outside the order:

- the stages of a waiting `add_episode`, including any it leaves for a worker to retry;
- Sentence, embedding and Passage embedding stages, so a pending one does not hold back the next Extraction;
- a requeued stage, because the requeue clears the mark.

A waiting call that names an Episode already queued does not clear its mark. It gets the stage as pending if the order does not yet allow it.

## Finding due work

One new Store function returns the distinct Tenant and Scope pairs that have a claimable stage record or a due `maintain` request. It returns those two columns and nothing else, and takes no lock. Only `gnomon_worker` may execute it. It uses no claims.

It is a definer function owned by a fourth owner role, `gnomon_scheduler`: NOLOGIN, NOINHERIT, unable to bypass row-level security, a member of no role and with no member among the caller roles. The role owns this function and nothing else. It holds SELECT on the columns of `gnomon.stage_record` and `gnomon.maintain_request` that the function reads, and no other table right. Each of the two tables gets a SELECT policy `to gnomon_scheduler using (true)`.

A policy that names one role gives nothing to any other. So no caller, and no other definer function, reads a row it could not read before. The worker then acts on each pair with claims for that pair alone.

The function is `gnomon.due_pairs()`, and `Store::due_pairs` calls it. Beside those columns and its two policies, the role holds USAGE on the `gnomon` schema, without which its function cannot name the two tables. It holds no right to execute `gnomon.claimable_stages`, so the function states that rule itself, and a test holds the two to the same answer. The function sets `enable_seqscan` off: under row-level security the planner cannot use the statistics of a record's status, and would read every finished record.

`gnomon.open_change()`, `gnomon.close_change()` and the checks on the owner roles count four roles. No release tag exists yet, so the migration files are edited in place. This must land before the first tag, which freezes the two procedures.

## Turns between Tenants

The worker asks for the due pairs and hands its free slots to Tenants in turn, and within a Tenant to its Scopes in turn. A slot runs one stage or one `maintain` run of one pair and is then free again. The position in the turn is held in the worker's memory. A configured Tenant and Scope list filters the pairs. When the Rust setting `QueueSettings::maintain_every` puts `maintain` on a schedule, each Scope of that list gets a turn after every read of the pairs, due or not, because a turn is what schedules it. A list with no Tenant means the default Tenant of a single-tenant deployment here, and in a multi-tenant one it schedules nothing.

## Considered options

- Order by a number that each Scope counts up in the transaction that records an Episode. Numbers would follow commit order, but every write to a Scope would wait on every other, inside the latency target of ADR-0036.
- Order by the Episode's ID. A caller may choose the ID.
- A unique index that allows one running marked record in a Scope. A claim would meet the limit as an error, and an abandoned running record can block the earlier record that should run.
- A lock held for the whole stage. It would hold a transaction open during model calls, which ADR-0011 avoids.
- Holding the next Extraction until the Sentences and embeddings of the last are written. A slow embedder or Sentence model would delay the Scope. Extraction compares an Edge with no Sentence by its names and Verb.
- Giving `gnomon_definer` the two policies. Kind registration, the merge-rule setter and the search index trigger run as that role, and would get a reach across Tenants that they do not need.
- A table of due pairs outside row-level security, kept by triggers. It is a second copy of the queue to keep right.
- A claim in SQL that picks the Tenant and the stage itself. It would claim outside the pair's claims and need a definer that writes across Tenants.

## Consequences

- A Scope runs one queued Extraction at a time across all workers.
- The order rests on the database server's clock. A clock set back can put a later message first.
- Two calls that overlap have no promised order between them.
- A waiting or requeued Extraction can run beside a queued one of the same Scope.
- An Extraction can run before the Sentences and embeddings of the Episode before it are stored, so Resolution and contradiction have less to compare with during a backlog.
- A record whose worker dies on every attempt holds its Scope until it passes the retry limit.
- `gnomon_worker` gains its first read across Tenants. Anyone who can reach that role in SQL can list every Tenant ID and Scope key with due work. A Scope key can name a person, so the worker never logs one (ADR-0051).
