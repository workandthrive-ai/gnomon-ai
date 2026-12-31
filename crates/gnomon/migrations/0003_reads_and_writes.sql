-- gnomon 0003: reads and writes. Episodes, Nodes, Edges, Contributions,
-- Versions and Citations, bound statements, Corrections, End of validity and
-- Retraction, Retract Episode, stage records, Summaries and Communities, and
-- the triggers that guard them (ADR-0003, ADR-0007, ADR-0008, ADR-0011,
-- ADR-0014, ADR-0015).
--
-- Who writes (ADR-0009, #81). Callers read the tables and execute the Store
-- functions, and hold no INSERT, UPDATE, DELETE or TRUNCATE privilege on any
-- gnomon table or column. Every function a caller writes through is a
-- `SECURITY DEFINER` function owned by `gnomon_writer`, a NOLOGIN role that
-- owns no table and cannot bypass RLS, so its own policies apply to every
-- write (see 0001): it reads the caller's allowed Scopes, and writes only a
-- Scope that `gnomon.writable_scopes()` names too. Each write function
-- checks that first, and refuses a read-only Scope with
-- `insufficient_privilege`, because a policy alone lets an UPDATE or a
-- DELETE change no row without an error. A row a write only refers to, such
-- as a Node an Edge joins or a Summary describes, needs only to be readable.
-- The write functions call invoker functions of their own, which only the
-- definer roles may execute. The read functions stay invokers and run as
-- the caller.
--
-- The isolation level (ADR-0026, #132). A write that takes a lock then reads
-- what the transaction that held the lock committed, which needs READ
-- COMMITTED. So every write function calls `gnomon.require_read_committed()`
-- (see 0001) before anything else. At REPEATABLE READ or SERIALIZABLE it
-- fails with 9GI01 and changes nothing. The Store opens every transaction at
-- READ COMMITTED, and the read functions run at any level. A serialization
-- failure or a deadlock rolls the whole transaction back. The Store runs a
-- single call again, up to 8 times. The holder of a Store `Transaction`, and
-- a caller of raw SQL, runs its whole transaction again itself.
--
-- Episodes. An Episode is an immutable source of its own, not a Node
-- (ADR-0003). It records who recorded it, `gnomon.user_id()` at its
-- insert, in `recorded_by`, and so does the row that marks it retracted. A
-- trigger refuses every update of an Episode, by any role. No caller may
-- delete one. Only Erasure, a definer function in 0005, removes one.
--
-- Nodes, Contributions, Versions and Citations. A write states, for one Node and citing one Episode, a value for each of
-- some properties over one Valid time. Each value is stored as a
-- Contribution, and the Node's Versions are computed from its Contributions
-- (ADR-0007), under the merge rule of its Kind (see 0002).
--
-- Every Version is bi-temporal. Valid time and Recorded time are four scalar
-- timestamptz columns with B-tree indexes (ADR-0004), both half-open,
-- `[from, to)`, with `infinity` for an open bound. Each Valid-time bound
-- carries a precision (ADR-0008). An exclusion constraint keeps a Node's or
-- an Edge's Versions from overlapping in both times at once, with
-- btree_gist's GiST equality on the Tenant and the Node or Edge.
--
-- The writer role inserts only the columns a write may choose, so an ID's
-- default, a Recorded time and a transaction mark are always gnomon's. On
-- Versions it also updates the Recorded-time end column alone, and its
-- update policy lets that only close an open Version at the start of the
-- current transaction, or reopen one this transaction closed. It deletes a
-- Version or a Citation only when its own transaction wrote it, as its
-- delete policy says. Each Version and Citation records the transaction
-- that wrote it in `written_in`, which an insert default sets. Only Erasure
-- deletes committed history.
--
-- The triggers keep what a write must hold whoever writes: every
-- Contribution value and every Version value is checked against the Node
-- Kind's compiled rules (ADR-0002), every new Version holds the Kind's
-- required properties, and a Citation may be added only to a current
-- Version. The merge checks that every Version it opens is cited, so no
-- write commits a Version that no Episode cites.
--
-- Bound precision, Refinement and the `uncertain` marker. Each Valid-time
-- bound carries a precision of `unknown`, `year`, `month`,
-- `day` or `instant`, and is stored as the start of that period in UTC
-- (ADR-0008). A write may name any instant inside the period, and the Store
-- truncates it, so the stored bound never depends on the session's time zone.
-- An unknown start is stored as -infinity and reads as open.
--
-- An As-of read marks a result `uncertain` when its valid-at instant falls
-- inside the period of one of the result's imprecise bounds. The stored end
-- of a half-open Valid time is the start of its period, so a result's valid-at
-- instant always lies before its end bound's period, and only the start bound
-- can mark a result.
--
-- A bound statement is an Episode's statement of one Valid-time bound of one
-- Contribution (ADR-0007). It states a bound that was unknown or coarse, or
-- one that contradicts the earlier bound. It moves no row: a Contribution's
-- effective bound is the latest statement made about it, and every
-- recompute reads the effective bounds, so a later write to the Node cannot
-- undo it, and Erasing the statement's Episode brings the earlier bound
-- back. The trigger on bound statements decides, from the earlier bound,
-- whether a statement is a Refinement or a Correction, so no caller can
-- label one as the other:
--
--   Refinement  the earlier bound was unknown, or the statement narrows its
--               precision inside the same period. The earlier Version was
--               incomplete, not wrong.
--   Correction  any other change. A bound outside the earlier period, or a
--               coarser one, contradicts the earlier Version.
--
-- Either way the earlier Version is closed in Recorded time and stays
-- readable As-of before the statement. The writer gets no new UPDATE or
-- DELETE: bound statements are insert only, like Contributions.
--
-- Edges, their Sentences, traversal and the batch As-of read. An Edge is a stable identity for a directed relationship between two
-- Nodes, of an Edge Kind, in one Scope. It joins the Nodes themselves, not
-- their Versions. What is known about it is held in its Versions, which are
-- computed from its Contributions exactly as a Node's are (ADR-0007): the
-- Contribution, Version, Citation and bound statement tables hold the rows
-- of Edges beside those of Nodes. Each such row names its Node in
-- `node_id` or its Edge in `edge_id`, never both, and `versioned_id` is
-- whichever it names. The merge, the triggers, bound precision and
-- ranked merge read `versioned_id`, so they cover Edge Versions with no
-- second copy of their rules.
--
-- An Edge holds over a Valid time. Every write to an Edge records, besides
-- the property values it states, a Contribution of the built-in property
-- `holds` with the value true over the write's Valid time. An Edge Version
-- exists only where `holds` wins, and its values are the Edge Kind's
-- properties there: `holds` never appears among them, but the Citations name
-- it, so a write that states no property value still cites its Episode. A
-- write to an Edge may state no property value at all. An End of validity of
-- an Edge is a Contribution of `holds` with a JSON null.
--
-- The Store checks only that both endpoints exist in the Tenant and that the
-- Edge Kind allows their Kinds (ADR-0008). Temporal referential integrity is
-- not enforced: a Node's Valid time belongs to each Version, so there is no
-- lifespan to check an Edge against. An Edge lives in one Scope, and each
-- endpoint may be in any Scope of the Tenant that the caller can see. A
-- foreign key on the Tenant and the Node refuses an endpoint in another
-- Tenant whatever RLS allows, and the insert trigger, which runs under the
-- writer's read policy, refuses a Node the caller cannot see. A Node with no
-- Versions stays as a bare identity while any Edge joins it: the foreign keys
-- keep it.
--
-- A Sentence states in plain language what one Edge Version says. The
-- Pipeline writes it after the Version commits, from the Version as
-- committed (ADR-0013), so it is held outside the Version's values, in a
-- table keyed by the Edge Version, and a write to an Edge takes none. Reads
-- and traversal return each Edge Version's Sentence, or none until one is
-- stored with `gnomon.store_sentence` (see 0004).
--
-- Correction, End of validity and Retraction. A Correction, an End of validity and a Retraction are statements of the
-- Episode that makes them, held like Contributions (ADR-0007). Each has a row
-- in `gnomon.statement` that records its kind, its Episode, its Valid time
-- and, for an End of validity or a Retraction, the Version it ended or
-- retracted. The merge reads no statement row: a statement takes effect
-- through Contributions that name it in `contribution.statement_id`, so
-- `gnomon.recompute_versions`, ranked merge, Citations and the triggers
-- cover statements with no second copy of their rules, and Erasure
-- recomputes through the same merge.
--
--   Correction        Contributions of the values it states, over the Valid
--                     time it states them for. The values replace the earlier
--                     Version's where the merge lets them win: the earlier
--                     Version is closed in Recorded time and a new one opens,
--                     so the earlier Version stays readable As-of before the
--                     Correction.
--   End of validity   Contributions of JSON null from the stated instant,
--                     for each property of the Version that held across it.
--                     For an Edge it is one Contribution of the built-in
--                     `holds`, so the Edge holds no Version from that instant
--                     whatever property values remain. They state no end:
--                     the end of that Version is borrowed from the Episodes
--                     that stated it (ADR-0058).
--   Retraction        Contributions of JSON null over the whole Valid time of
--                     a current Version, for each property of that Version
--                     and, for an Edge, `holds`. The Version is closed in
--                     Recorded time and stays readable As-of before the
--                     Retraction. They state no bound: both are borrowed
--                     from the Episodes that stated them. Once every Episode
--                     behind the Version is erased or retracted, they count
--                     for nothing (ADR-0058).
--
-- An Episode that states an instant a bound of the Node or Edge is borrowed
-- at becomes a supplier of it, whichever of these borrowed it
-- (`gnomon.supply_borrowed_bound`).
--
-- Because a statement is a set of Contributions, ranked merge applies to it
-- as it does to values: a statement from a lower-Authority Episode loses to
-- the values a higher-Authority Episode supplied where their Valid times
-- overlap, stays held, and takes effect when that Episode is erased
-- (ADR-0007). Without ranked merge a statement wins only when its Episode's
-- Reference time is not before the values it ends, as any Contribution does.
--
-- `bound_statement` is the other statement table. It names one Contribution
-- and one bound, and the merge reads it. The rows one statement of a bound
-- writes form one group, and under ranked merge the group takes effect on
-- every Contribution it names or is held whole (#182). `statement` names a
-- Node or an Edge, and the merge reads the Contributions that carry its
-- `statement_id`. Erasure deletes, for an Episode: its `contribution` rows,
-- which include those of its statements, then its `statement` rows, then
-- its `bound_statement` rows. A statement's Contributions are deleted with
-- it, by the foreign key. No role but `gnomon_eraser`, for Erasure, holds
-- an UPDATE or DELETE right on either table (ADR-0009).
--
-- Retract Episode. It records an Episode Retraction, the finding that nothing
-- the Episode stated ever held, and keeps history readable (ADR-0003). It is
-- not Erasure: it deletes no Contribution, no Citation, no statement and no
-- Episode, so an As-of read at a known-at instant before it returns what it
-- returned then, and Erasure is still the only route that deletes.
--
-- `gnomon.episode_retraction` records it. From the row's Recorded time on,
-- the merge counts none of the Episode's Contributions, whether they are of
-- values or of its statements, and whether or not they were winning when it
-- was recorded, and none of its bound statements (#258). So the Versions
-- come out as an Erasure of the Episode would leave them, a value the
-- Episode outranked comes back (#222), and a value of the Episode that
-- something else outranked then stays withdrawn once that goes. A Version
-- that another Episode also cites keeps that Episode's values: it is
-- replaced by one without the Episode's, or stays current if they changed
-- nothing (#251). Retract Episode writes no statement: it records the row
-- and recomputes every Node and Edge the Episode touched. The rows stay in
-- their tables, so history stays readable; only the merge stops reading
-- them, and `gnomon.state_bound_of`, `gnomon.contribution_bound` and
-- `gnomon.held_bound_groups` with it. A retracted Episode takes no new
-- Contribution, statement, bound statement or Citation (ADR-0028).
--
-- Erasure of a retracted Episode deletes its `episode_retraction` row with
-- the rest: the row cascades from the Episode. `retract_episode` runs as
-- `gnomon_writer` (ADR-0009), which may not update or delete the row.
--
-- Stage records. The Pipeline's `add_episode` is one resumable call (ADR-0011). Each stage
-- commits its output to the Store together with its own stage record, so a
-- retry resumes at the first unfinished stage. The optional server queue is
-- the same table: a worker claims a pending or retry-due record with a lease,
-- runs the stage, and finishes the record in the stage's own transaction.
--
-- A stage record holds the Episode, the stage name, a status, an attempt
-- count, the last error, a retry time and a lease time. Its usage counts,
-- one row per model, hold the model name, the call count, the input and
-- output tokens and the provider's reported cost when given. Neither table
-- has a column for model output or any other text (ADR-0011): anything
-- derived from an Episode must be reachable by Erasure (ADR-0003), and model
-- output would be one more copy of the Episode to delete. So every text
-- column but the Scope is an identifier, refused by a check constraint unless
-- it matches a fixed pattern with no spaces and a fixed maximum length. The
-- Scope is the Episode's own, which the foreign key to the Episode checks.
-- The last error is a code, such as `rate_limited` or `output.invalid_json`,
-- and an optional number, such as the provider's HTTP status. It has no
-- message, because a provider's message, or a parser's, often quotes its
-- input or the model's output.
--
-- Status. A record is
--
--   pending    written, not yet claimed;
--   running    claimed, with a lease until `lease_until`;
--   retry      failed, and due again at `retry_at`;
--   succeeded  finished, in the transaction that committed the stage's output;
--   failed     failed for the last time. It stays visible as failed.
--
-- A claim (`gnomon.claim_stage`) takes one record that is pending, retry-due
-- or running with an expired lease, sets it running with a lease, counts the
-- attempt and returns it. A claim that is given a retry limit marks a record
-- past it failed instead. The Store commits the claim as its own call. The
-- claim locks the record with FOR UPDATE SKIP LOCKED, so two concurrent
-- claimers never get the same record: the second skips the record the first
-- holds and takes another, or none. Every time is the database's clock,
-- `now()`, so workers on hosts whose clocks differ agree on when a lease
-- expires and when a retry is due. A lease of zero expires at once.
--
-- Arrival order (ADR-0060). A record written with the mark `in_order` is in
-- the order of its Scope: by creation time, then Episode. The Pipeline marks
-- the Extraction record of an `add_episode` that does not wait, and no other.
-- While a record of the order is running, a claim takes no other record of
-- the order in that Scope. Otherwise it takes only the first one that is
-- pending or waiting for a retry, once it is due. A record that succeeded or
-- failed holds nothing back, and a record outside the order is held back by
-- none. A claim of a record of the order also holds the lock of the Scope's
-- queue until it commits.
--
-- A finish (`gnomon.finish_stage`) names the `claim_id` its claim returned.
-- It finishes the record only while the record is still running under that
-- claim, and otherwise fails with SQLSTATE 9GS01. A worker whose lease
-- expired and whose record another worker claimed since cannot finish it, and
-- the stage output in the same transaction rolls back with it. A worker whose
-- lease expired but whom no one replaced still finishes.
--
-- Isolation. Both tables carry the Tenant and the Episode's Scope, and RLS
-- checks both for every caller (ADR-0005). The write functions run as
-- `gnomon_writer` (ADR-0009), which may insert and update only the columns
-- a claim or a finish changes, in a writable Scope. Claiming a record is a
-- write. Only Erasure deletes a stage record.
--
-- Erasure. `gnomon.erase_episode_rows` deletes the Episode's usage counts
-- and stage records. Erase Scope calls it for each of its Episodes, so a
-- Scope's Erasure removes them too. Erase
-- Node and Erase Edge leave Episodes, and their stage records, alone. The
-- eraser role gets its Tenant policy and SELECT and DELETE on both tables. Retract Episode changes neither table.
--
-- Summaries and Communities. The Pipeline writes a Summary of a Node, generated prose describing it,
-- and a Community of Nodes, a group of closely connected Nodes with a
-- generated Summary of the group (GLOSSARY.md). The Store writes and reads
-- them with their Citations under the same Tenant and Scope rules as every
-- other row. It makes no model calls: the text is the Pipeline's.
--
-- One Scope (ADR-0014). A Summary or Community belongs to one Scope and
-- cites only Episodes of that Scope. The foreign key from a Citation to its
-- Episode carries the Scope of the Summary or Community, so a Citation of an
-- Episode in another Scope is refused whoever writes it. A Summary describes
-- one Node the writer can see, in any of the writer's Scopes: a Node in Scope
-- A that Edges in Scope B join may have a Summary in Scope B too, built from
-- Scope B's Episodes, which is how a Node cited from two Scopes has one
-- Summary per Scope. A Community is detected over the Nodes and Edges of one
-- Scope, so every Node it holds is in its own Scope. The foreign key from a
-- member to its Node carries the Community's Scope, so a Node of another
-- Scope is refused, even one the writer can see.
--
-- Versioned by Recorded time (ADR-0015). Each row carries a Recorded time,
-- which only gnomon assigns, and `as_of_valid`, the valid-at instant the
-- Pipeline wrote it for. A read at `(v, k)` finds a row only when its
-- Recorded time contains `k` and `v >= as_of_valid`. Regenerating one closes
-- the old row at the start of the current transaction and adds a new one, so
-- nothing is deleted and a read at an earlier known-at instant still finds
-- the old row. A Node has at most one current Summary in each Scope. A new
-- Community names the current Communities it replaces, which it closes.
--
-- A Community's ID lasts across its rows (ADR-0022). A row has its own ID and
-- a lasting ID. A new Community's lasting ID is its row's ID. A write that
-- replaces Communities names which of them, if any, passes its lasting ID on,
-- and its new row takes that one's. The caller cannot choose a lasting ID.
-- `gnomon.end_community` closes a current Community that no write replaces
-- and records that it ended on purpose, which the gap listing reads. A Node is
-- never in two current Communities: a constraint trigger checks it when the
-- transaction commits, so one transaction can move Nodes between Communities
-- in any order.
-- Replacing a row the current transaction wrote deletes it instead, as for
-- Versions (ADR-0015): closing a row at the instant it opened would leave it
-- an empty Recorded time, so a second write in one transaction replaces the
-- first (ADR-0008, ADR-0009). No committed row is deleted.
--
-- Who writes (ADR-0009). Callers write through `gnomon.write_summary` and
-- `gnomon.write_community`, definers owned by `gnomon_writer`. What a row
-- may hold is kept by the writer's policies and grants, the write
-- functions and the tables' own checks:
--
--   * foreign keys that carry the Scope, and insert grants on the columns a
--     write may choose, so that the ID, the Recorded time and the
--     transaction mark always take their defaults;
--   * triggers that refuse a Summary of a Node the caller cannot see, a
--     Summary whose Recorded time would overlap another of the same Node
--     and Scope, and a Citation or a member added to a row an earlier
--     transaction wrote;
--   * the write functions, which refuse a Summary with no Citation and a
--     Community with no Citation or no Node;
--   * update policies that let a row's Recorded-time end change only by
--     closing an open row at the start of the current transaction;
--   * delete policies that let a row be deleted only by the transaction
--     that wrote it.
--
-- Every write takes the advisory lock of each Scope it writes to, in shared
-- mode, before any other (`gnomon.lock_scopes`, ADR-0052). Erase Scope holds
-- its Scope's lock in exclusive mode, so no write lands in a Scope while it
-- is erased. A write function added later takes it too.
--
-- Both write functions take the advisory lock of every Node they describe or
-- hold (`gnomon.lock_for_write`), in order of ID, as an Erasure does, so a
-- write and an Erasure of the same Node serialise. A Citation's foreign key
-- takes a share lock on its Episode's row, which Erase Episode locks FOR
-- UPDATE, so a write citing an Episode and its Erasure serialise too.
--
-- Erasure (ADR-0003). Every Summary and Community that cites an erased
-- Episode goes, closed or open, with its Citations and members:
-- `gnomon.erase_episode_rows` deletes them before the Episode. An Erasure
-- also removes every Summary, whatever its Scope, of each Node it erases and
-- of the Nodes at both ends of each Edge it erases, and every Community that
-- holds one of them: `gnomon.erase_reached_texts` deletes them (ADR-0054).
-- Erasing a Scope removes every Summary and Community in it, because each
-- cites at least one of the Scope's Episodes. All go through
-- `gnomon.erase_summaries_and_communities`, which also deletes the rows
-- Search derives from a Summary's or Community's text. A Retraction changes
-- neither table: a Citation of a retracted Episode still counts.
--
-- Summaries of other Scopes. A Summary of a Node in Scope B may describe a
-- Node in Scope A. Erasing the Node, or Scope A, removes it, even when the
-- caller cannot see Scope B, because Erasure runs as `gnomon_eraser`, whose
-- policies check the Tenant only (ADR-0009, see 0005). Communities hold
-- Nodes of their own Scope only.
--
-- A Node that an Erasure would leave bare and delete stays as a bare identity
-- while a Summary of it, or a Community holding it, still names it, as it
-- does while an Edge still joins it. Only a Summary that cites no erased
-- Episode can name it then.

-- Whether the current user is the NOLOGIN eraser role, which is true only
-- inside an Erasure function, which that role owns. The triggers that check
-- a write let an Erasure past, because it deletes and replays committed
-- history (see 0005). No other role is let past: Kind registration, the
-- merge-rule setter and the search index trigger run as `gnomon_definer`,
-- and the write functions as `gnomon_writer`.
create function gnomon.running_as_eraser() returns boolean
  language sql stable parallel safe security invoker set search_path = pg_catalog, pg_temp
  as $$ select current_user = 'gnomon_eraser'::name $$;

-- Refuses a write to a Scope the caller may read and may not write (#81).
-- A Scope the caller cannot read is left to the write: one that looks a row
-- up finds none it can see, and an insert fails the writer's policy.
create function gnomon.refuse_read_only_scope(p_scope text) returns void
  language plpgsql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    if p_scope = any(gnomon.allowed_scopes())
       and not coalesce(p_scope = any(gnomon.writable_scopes()), false) then
      raise exception using errcode = 'insufficient_privilege',
        message = pg_catalog.format('Scope %s is read-only for the caller', p_scope);
    end if;
  end
  $$;

-- Refuses a Scope the caller may not read. Only a Scope known to be among
-- the caller's passes: `= any` is NULL for a NULL key, for a NULL list and
-- for a key that matches none of a list holding a NULL, and NULL is a no
-- (ADR-0024). `p_refusal` is the message of a call that named something in
-- the Scope and not the Scope, so a hidden one and an absent one read alike.
create function gnomon.require_visible_scope(p_scope text, p_refusal text default null)
  returns void
  language plpgsql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    if not coalesce(p_scope = any(gnomon.allowed_scopes()), false) then
      raise exception using errcode = '9GW01',
        message = coalesce(
          p_refusal,
          pg_catalog.format('Scope %s is not visible to the caller', p_scope));
    end if;
  end
  $$;

-- Refuses a Scope the caller may not both read and write. A call uses it
-- when row-level security does not hold it to the caller's Scopes, as in an
-- Erasure, or when it must answer before it writes.
create function gnomon.require_writable_scope(p_scope text, p_refusal text default null)
  returns void
  language plpgsql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    perform gnomon.require_visible_scope(p_scope, p_refusal);
    perform gnomon.refuse_read_only_scope(p_scope);
  end
  $$;

-- Records an Episode and returns its ID. Like every write function it runs
-- as `gnomon_writer`, with a search path that ends in `pg_temp` (ADR-0009).
create function gnomon.record_episode(
  p_tenant_id uuid,
  p_scope text,
  p_content text,
  p_reference_time timestamptz,
  p_authority integer,
  p_speaker text default null,
  p_conversation text default null,
  p_evidence boolean default true,
  p_from_person boolean default false
) returns uuid
  language plpgsql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
  declare
    v_id uuid;
  begin
    perform gnomon.require_read_committed();
    perform gnomon.refuse_read_only_scope(p_scope);
    perform gnomon.lock_scopes(p_tenant_id, array[p_scope]);
    insert into gnomon.episode
        (tenant_id, scope, id, content, reference_time, authority, speaker, conversation,
         evidence, from_person)
      values (p_tenant_id, p_scope, gnomon.uuid_v7(), p_content, p_reference_time, p_authority,
              p_speaker, p_conversation, p_evidence, p_from_person)
      returning id into v_id;
    return v_id;
  end
  $$;

-- Records an Episode under an ID the caller chose, so that a retry of a
-- Pipeline call can find the Episode again. It fails with a unique violation
-- when the Tenant has an Episode of that ID already. The caller reads the
-- Episode and compares it before it records again. A caller that cannot see
-- the Episode that holds the ID learns only that the ID is taken, which a
-- chosen ID reveals whatever the error says.
create function gnomon.record_episode_with_id(
  p_tenant_id uuid,
  p_scope text,
  p_id uuid,
  p_content text,
  p_reference_time timestamptz,
  p_authority integer,
  p_speaker text default null,
  p_conversation text default null,
  p_evidence boolean default true,
  p_from_person boolean default false
) returns uuid
  language plpgsql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
  declare
    v_id uuid;
  begin
    perform gnomon.require_read_committed();
    perform gnomon.refuse_read_only_scope(p_scope);
    if p_id is null then
      raise exception using errcode = '9GW01', message = 'an Episode ID is required';
    end if;
    perform gnomon.lock_scopes(p_tenant_id, array[p_scope]);
    insert into gnomon.episode
        (tenant_id, scope, id, content, reference_time, authority, speaker, conversation,
         evidence, from_person)
      values (p_tenant_id, p_scope, p_id, p_content, p_reference_time, p_authority,
              p_speaker, p_conversation, p_evidence, p_from_person)
      returning id into v_id;
    return v_id;
  end
  $$;

-- Reads an Episode, with who recorded it and, once it is retracted, when its
-- Retraction was recorded and by whom.
create function gnomon.read_episode(p_tenant_id uuid, p_episode_id uuid)
  returns table (
    tenant_id uuid,
    scope text,
    id uuid,
    content text,
    reference_time timestamptz,
    authority integer,
    recorded_at timestamptz,
    recorded_by text,
    retracted_at timestamptz,
    retracted_by text,
    speaker text,
    conversation text,
    evidence boolean,
    from_person boolean
  )
  language sql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
    select e.tenant_id, e.scope, e.id, e.content, e.reference_time, e.authority, e.recorded_at,
           e.recorded_by, r.recorded_at, r.recorded_by, e.speaker, e.conversation, e.evidence,
           e.from_person
    from gnomon.episode e
    left join gnomon.episode_retraction r
      on r.tenant_id = e.tenant_id and r.episode_id = e.id
    where e.tenant_id = p_tenant_id and e.id = p_episode_id
  $$;

-- The Episodes Extraction reads as background for one: at most `p_limit` of
-- the Episodes just before it in its Conversation and Scope, oldest first,
-- each with its content and Speaker.
-- One Episode is before another by Reference time, then Recorded time, then
-- ID, so an imported Conversation is read in the order it was said. One
-- recorded later than this Episode is left out, whatever its Reference time,
-- so a queued or retried stage reads what a waiting call read (ADR-0034). An
-- Episode with no Conversation has none. A retracted Episode is left out: a
-- Retraction leaves the graph as an Erasure would, so what it said is not
-- read again for a later one.
--
-- The read starts at the Episode's place in the Conversation and stops at the
-- limit, so it never sorts the whole Conversation. So the Episode is read on
-- its own, not joined to the earlier ones, and the `offset 0` keeps the
-- planner from making an anti-join of the Retraction lookup.
create function gnomon.read_background(p_tenant_id uuid, p_episode_id uuid, p_limit integer)
  returns table (id uuid, content text, speaker text)
  language plpgsql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    e gnomon.episode%rowtype;
  begin
    select x.* into e from gnomon.episode x
    where x.tenant_id = p_tenant_id and x.id = p_episode_id;
    return query
      select b.id, b.content, b.speaker
      from (
        select p.id, p.content, p.speaker, p.reference_time, p.recorded_at
        from gnomon.episode p
        where p.tenant_id = e.tenant_id and p.scope = e.scope
          and p.conversation_key = e.conversation_key
          and p.conversation = e.conversation
          and (p.reference_time, p.recorded_at, p.id) < (e.reference_time, e.recorded_at, e.id)
          and p.recorded_at <= e.recorded_at
          and not exists (
            select from gnomon.episode_retraction r
            where r.tenant_id = p.tenant_id and r.episode_id = p.id
            offset 0)
        order by p.reference_time desc, p.recorded_at desc, p.id desc
        limit p_limit
      ) b
      order by b.reference_time, b.recorded_at, b.id;
  end
  $$;

-- An Episode never changes (ADR-0003). The eraser holds UPDATE of its
-- content only because `select ... for update` needs an UPDATE right on some
-- column (see 0006), and the tables' owner may update every row. So the
-- trigger has no condition on the role (ADR-0009).
create function gnomon.episode_refuse_update() returns trigger
  language plpgsql security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    raise exception using errcode = 'insufficient_privilege',
      message = 'an Episode is immutable: it never changes';
  end
  $$;

create trigger episode_refuse_update before update on gnomon.episode
  for each row execute function gnomon.episode_refuse_update();

-- Checks one value of a property of a Node of `p_kind` against the Kind's
-- compiled rule (ADR-0002). A null ends the property and is not checked, but
-- the Kind must still have the property.
create function gnomon.check_node_value(p_tenant_id uuid, p_kind text, p_property text, p_value jsonb)
  returns void
  language plpgsql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    rule jsonpath := coalesce(
      (select x.rule from gnomon.kind_rule x
       where x.tenant_id = p_tenant_id and x.kind = p_kind and x.property = p_property),
      (select b.rule from gnomon.node_builtin_rules() b where b.property = p_property)
    );
  begin
    if rule is null then
      raise exception using errcode = '9GW01',
        message = format('Kind "%s" has no property "%s"', p_kind, p_property);
    end if;
    if p_value <> 'null'::jsonb and not jsonb_path_match(p_value, rule) then
      raise exception using errcode = '9GW01',
        message = format(
          'the value %s of property "%s" does not satisfy Kind "%s"', p_value, p_property, p_kind);
    end if;
  end
  $$;

-- Checks a new Node's Kind: the root Kind `node`, or a Node Kind the Tenant
-- registered.
create function gnomon.node_check_kind() returns trigger
  language plpgsql security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    if new.kind = 'node' then
      return new;
    end if;
    if not exists (
      select from gnomon.kind k
      where k.tenant_id = new.tenant_id and k.name = new.kind and k.kind_of = 'node'
    ) then
      raise exception using errcode = '9GW01',
        message = format('"%s" is not a Node Kind of the Tenant', new.kind);
    end if;
    return new;
  end
  $$;

create trigger node_check_kind before insert on gnomon.node
  for each row execute function gnomon.node_check_kind();

-- A Contribution's value is checked against its Kind's rules. One that names a statement
-- must be the statement's own: the same Node or Edge, Episode, Valid time and
-- Recorded time, and a JSON null unless the statement is a Correction.
create function gnomon.contribution_check_insert() returns trigger
  language plpgsql security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    v_kind text;
    s gnomon.statement;
  begin
    if new.node_id is not null then
      select n.kind into v_kind
        from gnomon.node n
        where n.tenant_id = new.tenant_id and n.scope = new.scope and n.id = new.node_id;
      if found then
        perform gnomon.check_node_value(new.tenant_id, v_kind, new.property, new.value);
      end if;
    elsif new.edge_id is not null then
      select e.kind into v_kind
        from gnomon.edge e
        where e.tenant_id = new.tenant_id and e.scope = new.scope and e.id = new.edge_id;
      if found then
        perform gnomon.check_edge_value(new.tenant_id, v_kind, new.property, new.value);
      end if;
    end if;
    if new.statement_id is not null then
      select * into s from gnomon.statement x
        where x.tenant_id = new.tenant_id and x.scope = new.scope and x.id = new.statement_id;
      if found and (
        (s.node_id, s.edge_id, s.episode_id) is distinct from
          (new.node_id, new.edge_id, new.episode_id)
        or (s.valid_from, s.valid_from_precision, s.valid_to, s.valid_to_precision)
          is distinct from
          (new.valid_from, new.valid_from_precision, new.valid_to, new.valid_to_precision)
        or s.recorded_at <> new.recorded_at
        or (s.kind <> 'correction' and new.value <> 'null'::jsonb)
      ) then
        raise exception using errcode = '9GW01',
          message = 'a Contribution of a statement is of the statement''s Node or Edge, '
            'Episode and Valid time, and an End of validity or a Retraction states only null';
      end if;
    end if;
    -- A Node, Edge, statement or Episode the caller cannot see fails a
    -- foreign key or the policy, and a row naming both or neither Node and
    -- Edge fails the check constraint.
    return new;
  end
  $$;

create trigger contribution_check_insert before insert on gnomon.contribution
  for each row when (not gnomon.running_as_eraser())
  execute function gnomon.contribution_check_insert();

-- A new Version holds only values its Node's or Edge's Kind's rules accept.
-- An Edge Version's values never hold the built-in `holds`. Its Recorded
-- time and transaction mark are the defaults, because the writer role may
-- not insert them. Whether a Version holds the properties its Kind requires
-- is judged against what the Node or Edge held before, which only the write
-- path knows (`gnomon.recompute_versions`).
create function gnomon.version_check_insert() returns trigger
  language plpgsql security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    v_kind text;
    v_of text;
    k text;
    v jsonb;
  begin
    if new.node_id is not null then
      v_of := 'Node';
      select n.kind into v_kind
        from gnomon.node n
        where n.tenant_id = new.tenant_id and n.scope = new.scope and n.id = new.node_id;
    elsif new.edge_id is not null then
      v_of := 'Edge';
      select e.kind into v_kind
        from gnomon.edge e
        where e.tenant_id = new.tenant_id and e.scope = new.scope and e.id = new.edge_id;
    end if;
    if v_kind is null then
      return new; -- The foreign keys, the check or the policy refuse it.
    end if;
    for k, v in select e.key, e.value from jsonb_each(new.props) e order by e.key loop
      if v = 'null'::jsonb then
        raise exception using errcode = '9GW01',
          message = format('a Version holds no null; property "%s" is null', k);
      end if;
      if v_of = 'Node' then
        perform gnomon.check_node_value(new.tenant_id, v_kind, k, v);
      elsif exists (select from gnomon.edge_builtin_rules() b where b.property = k) then
        raise exception using errcode = '9GW01',
          message = format('an Edge Version''s values never hold the built-in property "%s"', k);
      else
        perform gnomon.check_edge_value(new.tenant_id, v_kind, k, v);
      end if;
    end loop;
    return new;
  end
  $$;

create trigger version_check_insert before insert on gnomon.version
  for each row when (not gnomon.running_as_eraser())
  execute function gnomon.version_check_insert();

-- Records which transaction closed a Version: the writer's update policy
-- lets a write close an open Version at the start of its transaction, or
-- reopen one its transaction closed, and checks the mark this sets (see
-- 0001). Erasure sets its own (see 0005).
create function gnomon.version_set_closed_in() returns trigger
  language plpgsql security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    new.closed_in := case when new.recorded_to = 'infinity' then null
                          else pg_catalog.pg_current_xact_id() end;
    return new;
  end
  $$;

create trigger version_set_closed_in before update of recorded_to on gnomon.version
  for each row when (not gnomon.running_as_eraser())
  execute function gnomon.version_set_closed_in();

-- A Citation is added only to a current Version, so closed history keeps
-- the Citations it had.
create function gnomon.citation_check_insert() returns trigger
  language plpgsql security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    if not exists (
      select from gnomon.version v
      where v.tenant_id = new.tenant_id and v.scope = new.scope and v.id = new.version_id
        and v.recorded_to = 'infinity'
    ) then
      raise exception using errcode = 'insufficient_privilege',
        message = 'a Citation may be added only to a current Version';
    end if;
    return new;
  end
  $$;

create trigger citation_check_insert before insert on gnomon.citation
  for each row when (not gnomon.running_as_eraser())
  execute function gnomon.citation_check_insert();

-- The key of a Node's advisory lock. Writes to a Node, and Erasure, take it
-- for the rest of the transaction, so they serialise on each Node (ADR-0007).
create function gnomon.node_lock_key(p_tenant_id uuid, p_node_id uuid)
  returns bigint
  language sql immutable parallel safe security invoker set search_path = pg_catalog, pg_temp
  as $$ select pg_catalog.hashtextextended(p_tenant_id::text || '/' || p_node_id::text, 0) $$;

-- The key of a Scope's advisory lock (ADR-0052). It is not the key of
-- `Transaction::lock_scope`, which is exclusive, so every write would queue
-- behind it.
create function gnomon.scope_lock_key(p_tenant_id uuid, p_scope text)
  returns bigint
  language sql immutable parallel safe security invoker set search_path = pg_catalog, pg_temp
  as $$ select pg_catalog.hashtextextended(p_tenant_id::text || '/' || p_scope, 2) $$;

-- Takes the lock of each Scope of `p_scopes` for the rest of the
-- transaction, in order of their keys: in shared mode, and `p_erased`, when
-- it is one of them, in exclusive mode. A null Scope is left out. So is every
-- Scope when `p_tenant_id` is not the caller's Tenant, whose write row-level
-- security refuses, so no caller waits for another Tenant's lock. Every write
-- and Erasure takes its Scope locks before any Episode, Node or Edge lock
-- (ADR-0052).
create function gnomon.lock_scopes(p_tenant_id uuid, p_scopes text[], p_erased text default null)
  returns void
  language plpgsql volatile security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    l record;
  begin
    for l in
      select gnomon.scope_lock_key(p_tenant_id, s) as key,
             bool_or(s is not distinct from p_erased) as erased
      from pg_catalog.unnest(p_scopes) s
      where s is not null and p_tenant_id = gnomon.tenant_id()
      group by 1
      order by 1
    loop
      if l.erased then
        perform pg_catalog.pg_advisory_xact_lock(l.key);
      else
        perform pg_catalog.pg_advisory_xact_lock_shared(l.key);
      end if;
    end loop;
  end
  $$;

-- The key of the lock on a Scope's erasure count (ADR-0054). An Erasure that
-- reaches the Scope takes it in exclusive mode and a write of generated text
-- in shared mode, each for the rest of its transaction.
create function gnomon.erasure_count_lock_key(p_tenant_id uuid, p_scope text)
  returns bigint
  language sql immutable parallel safe security invoker set search_path = pg_catalog, pg_temp
  as $$ select pg_catalog.hashtextextended(p_tenant_id::text || '/' || p_scope, 3) $$;

-- The check a call that writes generated text makes (`gnomon.store_sentence`,
-- `gnomon.write_summary` and `gnomon.write_community`): no Erasure has
-- reached Scope `p_scope` since its writer read the count
-- `p_erasure_count` (`gnomon.read_erasure_count`). Its caller has checked
-- that `p_tenant_id` is the caller's Tenant.
--
-- The Scope locks do not order a write and an Erasure, since both take them
-- in shared mode, and Erase Episode locks no Edge of a neighbour. So the
-- count has a lock of its own, which the check takes and holds to the end of
-- the transaction. The call makes the check directly after its Scope locks
-- and before any Edge or Node lock, which is where an Erasure takes the lock
-- (`gnomon.advance_erasure_counts`, 0005). So a transaction that stores
-- several texts of one Scope cannot deadlock with an Erasure on it. Either the
-- write takes it first, and the Erasure waits for the commit and then sees the
-- text, or the Erasure does, and the check waits for its commit and then reads
-- the advanced count.
-- A plain read would see the count as it stood before an Erasure still
-- running. A lock of the count's row would hold nothing before the first
-- Erasure of a Scope, when there is no row, and would need the writer role to
-- hold UPDATE on the count.
create function gnomon.require_erasure_count(
  p_tenant_id uuid,
  p_scope text,
  p_erasure_count bigint
)
  returns void
  language plpgsql volatile security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    if p_erasure_count is null then
      raise exception using errcode = 'invalid_parameter_value',
        message = 'a write of generated text names the erasure count its writer read';
    end if;
    perform pg_catalog.pg_advisory_xact_lock_shared(
      gnomon.erasure_count_lock_key(p_tenant_id, p_scope));
    -- A statement of its own, so it sees an Erasure that committed while the
    -- lock was waited for.
    if p_erasure_count is distinct from coalesce(
         (select c.erasures from gnomon.erasure_count c
          where c.tenant_id = p_tenant_id and c.scope = p_scope), 0) then
      raise exception using errcode = '9GE01',
        message = pg_catalog.format(
          'an Erasure has reached Scope %s since its erasure count was read; read the count '
          'and the inputs again, and write from what is left', p_scope);
    end if;
  end
  $$;

-- The erasure count of Scope `p_scope`, which a writer of generated text
-- reads before it reads its inputs and passes to the call that writes the
-- text. Each statement sees a snapshot of its own, so the other order would
-- let an Erasure fall between them unnoticed.
create function gnomon.read_erasure_count(p_tenant_id uuid, p_scope text)
  returns bigint
  language plpgsql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    if p_tenant_id is null or p_tenant_id is distinct from gnomon.tenant_id() then
      raise exception using errcode = 'insufficient_privilege',
        message = 'the erasure count is read only in the caller''s own Tenant';
    end if;
    perform gnomon.require_visible_scope(p_scope);
    return coalesce(
      (select c.erasures from gnomon.erasure_count c
       where c.tenant_id = p_tenant_id and c.scope = p_scope), 0);
  end
  $$;

-- For a call that names no Scope: takes the shared lock of each Scope of
-- `p_scopes` that is free, without waiting, and returns those Scopes. So a
-- Scope that is being erased holds up no work in the others. When none is
-- free it waits for them all, as `gnomon.lock_scopes` does, and returns
-- `p_scopes`. It does not check the Tenant: its caller has, or has read
-- `p_scopes` from rows of `p_tenant_id`, which row-level security hides when
-- that is not the caller's.
create function gnomon.lock_free_scopes(p_tenant_id uuid, p_scopes text[])
  returns text[]
  language plpgsql volatile security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    v_scope text;
    v_free text[] := '{}';
  begin
    foreach v_scope in array coalesce(p_scopes, '{}') loop
      if pg_catalog.pg_try_advisory_xact_lock_shared(
           gnomon.scope_lock_key(p_tenant_id, v_scope)) then
        v_free := v_free || v_scope;
      end if;
    end loop;
    if pg_catalog.cardinality(v_free) = 0 then
      perform gnomon.lock_scopes(p_tenant_id, p_scopes);
      return p_scopes;
    end if;
    return v_free;
  end
  $$;

-- Takes the shared lock of the Scope of an Episode the caller sees.
create function gnomon.lock_episode_scope(p_tenant_id uuid, p_episode_id uuid) returns void
  language plpgsql volatile security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    perform gnomon.lock_scopes(p_tenant_id, array(
      select e.scope from gnomon.episode e
      where e.tenant_id = p_tenant_id and e.id = p_episode_id));
  end
  $$;

-- Creates a Node of a Kind in a Scope and returns its ID, a UUID v7. The Node
-- holds no Version until a write states a value for it.
create function gnomon.create_node(p_tenant_id uuid, p_scope text, p_kind text)
  returns uuid
  language plpgsql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
  declare
    v_id uuid;
  begin
    perform gnomon.require_read_committed();
    perform gnomon.refuse_read_only_scope(p_scope);
    perform gnomon.lock_scopes(p_tenant_id, array[p_scope]);
    insert into gnomon.node (tenant_id, scope, kind) values (p_tenant_id, p_scope, p_kind)
      returning id into v_id;
    return v_id;
  end
  $$;

-- Lists the Citations of a Version: each Episode it was derived from, with
-- the property and the place.
create function gnomon.list_citations(p_tenant_id uuid, p_version_id uuid)
  returns table (
    episode_id uuid,
    property text,
    place text,
    recorded_at timestamptz,
    episode_recorded_at timestamptz
  )
  language sql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
    select c.episode_id, c.property, c.place, c.recorded_at, c.episode_recorded_at
    from gnomon.citation c
    where c.tenant_id = p_tenant_id and c.version_id = p_version_id
    order by c.property, c.episode_recorded_at, c.episode_id, c.place
  $$;

-- The start of the period of `p_at` at a precision, in UTC.
create function gnomon.period_start(p_at timestamptz, p_precision gnomon.time_precision)
  returns timestamptz
  language sql immutable parallel safe security invoker set search_path = pg_catalog, pg_temp
  as $$
    select case p_precision
      when 'year' then date_trunc('year', p_at at time zone 'UTC') at time zone 'UTC'
      when 'month' then date_trunc('month', p_at at time zone 'UTC') at time zone 'UTC'
      when 'day' then date_trunc('day', p_at at time zone 'UTC') at time zone 'UTC'
      else p_at
    end
  $$;

-- The end of the period that starts at `p_start`: the start of the next
-- period. An instant has no extent, so its period ends where it starts.
create function gnomon.period_end(p_start timestamptz, p_precision gnomon.time_precision)
  returns timestamptz
  language sql immutable parallel safe security invoker set search_path = pg_catalog, pg_temp
  as $$
    select case p_precision
      when 'year' then (p_start at time zone 'UTC' + interval '1 year') at time zone 'UTC'
      when 'month' then (p_start at time zone 'UTC' + interval '1 month') at time zone 'UTC'
      when 'day' then (p_start at time zone 'UTC' + interval '1 day') at time zone 'UTC'
      else p_start
    end
  $$;

-- Reads a Node As-of a valid-at and a known-at instant: the Version that
-- held then, with the Node's Kind, or no row when the caller cannot see the
-- Node or it held no Version then. A null known-at reads the current belief.
-- It finds the Node by its key, then its Version by `(tenant_id, scope,
-- versioned_id)` with the Node's Scope, each in a lateral subquery with
-- `offset 0`, as `read_nodes` does. A plain join that filtered `version` by
-- `node_id` let the planner, on tables with no statistics, read every Version
-- of the Tenant: 180 index entries for one Node among 60 Nodes and 120 Edges
-- (#264).
create function gnomon.read_node(
  p_tenant_id uuid,
  p_node_id uuid,
  p_valid_at timestamptz,
  p_known_at timestamptz
) returns table (
    id uuid,
    node_id uuid,
    scope text,
    kind text,
    props jsonb,
    valid_from timestamptz,
    valid_from_precision gnomon.time_precision,
    valid_to timestamptz,
    valid_to_precision gnomon.time_precision,
    recorded_from timestamptz,
    recorded_to timestamptz,
    uncertain boolean
  )
  language sql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
    select v.id, v.node_id, v.scope, n.kind, v.props,
           v.valid_from, v.valid_from_precision, v.valid_to, v.valid_to_precision,
           v.recorded_from, v.recorded_to,
           v.valid_from_precision in ('year', 'month', 'day')
             and p_valid_at < gnomon.period_end(v.valid_from, v.valid_from_precision)
    from (
      select x.tenant_id, x.scope, x.id, x.kind from gnomon.node x
      where x.tenant_id = p_tenant_id and x.id = p_node_id
      offset 0
    ) n
    cross join lateral (
      select x.* from gnomon.version x
      where x.tenant_id = n.tenant_id and x.scope = n.scope and x.node_id = n.id
        and x.versioned_id = n.id
        and x.valid_from <= p_valid_at and x.valid_to > p_valid_at
        and case
              when p_known_at is null then x.recorded_to = 'infinity'
              else x.recorded_from <= p_known_at and x.recorded_to > p_known_at
            end
      offset 0
    ) v
  $$;

-- Whether stating a bound is a Refinement, a Correction, or no change.
create function gnomon.classify_bound(
  p_old_at timestamptz,
  p_old_precision gnomon.time_precision,
  p_new_at timestamptz,
  p_new_precision gnomon.time_precision
) returns text
  language sql immutable parallel safe security invoker set search_path = pg_catalog, pg_temp
  as $$
    select case
      when p_old_at = p_new_at and p_old_precision = p_new_precision then 'unchanged'
      when p_old_precision = 'unknown' then 'refinement'
      when p_new_precision > p_old_precision
        and p_new_at >= p_old_at and p_new_at < gnomon.period_end(p_old_at, p_old_precision)
        then 'refinement'
      else 'correction'
    end
  $$;

-- A bound statement's insert check, for a Contribution of a Node or of an
-- Edge. The statement names the Node or Edge of its Contribution, and its
-- insert takes that one's lock.
--
-- It is volatile, so that it reads what committed while it waited for that
-- lock (ADR-0026). It then also sees the rows stored before the new one in the
-- same statement. A group's rows go in one by one, and one that is stored can
-- hold a group below it (`gnomon.held_bound_groups`, #576), which would change
-- the bound that the next row of the group is judged against. So it leaves the
-- rows of the new row's group out when it finds the held groups.
-- `gnomon.state_bound_of` gives each call a new group, so those are only the
-- rows its own insert stored. A direct insert that names the group of a
-- committed statement has that group left out too, and is judged against the
-- bounds as they would be without it.
create function gnomon.bound_statement_check_insert() returns trigger
  language plpgsql security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    earlier record;
    other record;
    empty boolean;
  begin
    if new.bound_at in ('-infinity', 'infinity') or new.bound_precision = 'unknown' then
      return new; -- The check constraints refuse it.
    end if;
    if num_nonnulls(new.node_id, new.edge_id) <> 1 then
      return new; -- The check constraint refuses it.
    end if;
    -- The insert serialises with writes and Erasure (ADR-0007). The
    -- generated `versioned_id` is not yet set in a before trigger.
    perform pg_catalog.pg_advisory_xact_lock(
      gnomon.node_lock_key(new.tenant_id, coalesce(new.node_id, new.edge_id)));
    if exists (
      select from gnomon.contribution c
      where c.tenant_id = new.tenant_id and c.id = new.contribution_id
        and (c.node_id, c.edge_id) is distinct from (new.node_id, new.edge_id)
    ) then
      raise exception using errcode = '9GW01',
        message = format('a statement names the %s of the Contribution it is about',
                         case when new.edge_id is null then 'Node' else 'Edge' end);
    end if;
    -- One more supplier of an instant the Contribution's bound is already
    -- borrowed at gives what the first gave, so it is not judged again
    -- (#626). A later statement may have moved the Contribution's other bound
    -- past the instant since, and then outranks both rows.
    if new.borrowed and exists (
      select from gnomon.bound_statement b
      where b.tenant_id = new.tenant_id and b.contribution_id = new.contribution_id
        and b.side = new.side and b.borrowed and b.bound_at = new.bound_at
    ) then
      new.kind := 'refinement';
      return new;
    end if;
    select * into earlier from gnomon.contribution_bound(
      new.tenant_id, new.contribution_id, new.side, new.statement_group);
    if earlier.bound_at is null then
      return new; -- A Contribution the caller cannot see fails the foreign key.
    end if;
    new.bound_at := gnomon.period_start(new.bound_at, new.bound_precision);
    new.kind := gnomon.classify_bound(
      earlier.bound_at, earlier.bound_precision, new.bound_at, new.bound_precision);
    if new.borrowed then
      -- Each Episode that stated the instant gets a row for it, so the second
      -- row gives the bound the first one gave.
      new.kind := 'refinement';
    elsif new.kind = 'unchanged' then
      raise exception using errcode = '9GW01',
        message = 'the statement gives the bound the Contribution already has';
    end if;
    select * into other from gnomon.contribution_bound(
      new.tenant_id, new.contribution_id, case new.side when 'from' then 'to' else 'from' end,
      new.statement_group);
    empty := case new.side
      when 'from' then new.bound_at >= other.bound_at
      else other.bound_at >= new.bound_at
    end;
    if empty then
      raise exception using errcode = '9GW01',
        message = format('the Valid time [%s, %s) is empty',
          case new.side when 'from' then new.bound_at else other.bound_at end,
          case new.side when 'from' then other.bound_at else new.bound_at end);
    end if;
    return new;
  end
  $$;

create trigger bound_statement_check_insert before insert on gnomon.bound_statement
  for each row execute function gnomon.bound_statement_check_insert();

-- Checks one value of a property of an Edge of `p_kind`, as
-- `gnomon.check_node_value` does for a Node. The built-in comes first.
create function gnomon.check_edge_value(p_tenant_id uuid, p_kind text, p_property text, p_value jsonb)
  returns void
  language plpgsql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    rule jsonpath := coalesce(
      (select b.rule from gnomon.edge_builtin_rules() b where b.property = p_property),
      (select r.rule from gnomon.root_properties() r
       where r.kind = p_kind and r.property = p_property),
      (select x.rule from gnomon.kind_rule x
       where x.tenant_id = p_tenant_id and x.kind = p_kind and x.property = p_property)
    );
  begin
    if rule is null then
      raise exception using errcode = '9GW01',
        message = format('Kind "%s" has no property "%s"', p_kind, p_property);
    end if;
    if p_value <> 'null'::jsonb and not jsonb_path_match(p_value, rule) then
      raise exception using errcode = '9GW01',
        message = format(
          'the value %s of property "%s" does not satisfy Kind "%s"', p_value, p_property, p_kind);
    end if;
  end
  $$;

-- The insert check on Edges, with the reserved Kinds among the Edge Kinds
-- of every Tenant. An Edge of a symmetric Kind joins two
-- different Nodes, and once both are checked its endpoints are stored in
-- the canonical order, the lower ID as the source, whatever order the caller
-- gave, so the unique index below sees one Edge per pair.
create function gnomon.edge_check_insert() returns trigger
  language plpgsql security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    allowed record;
    v_end record;
    v_kind text;
  begin
    select r.source_kinds, r.target_kinds into allowed
      from gnomon.root_kinds() r where r.name = new.kind and r.kind_of = 'edge';
    if not found then
      select r.source_kinds, r.target_kinds into allowed
        from gnomon.reserved_kinds() r where r.name = new.kind;
    end if;
    if not found then
      select k.source_kinds, k.target_kinds into allowed
        from gnomon.kind k
        where k.tenant_id = new.tenant_id and k.name = new.kind and k.kind_of = 'edge';
      if not found then
        raise exception using errcode = '9GW01',
          message = format('"%s" is not an Edge Kind of the Tenant', new.kind);
      end if;
    end if;
    if gnomon.is_symmetric_kind(new.kind) and new.source_id = new.target_id then
      raise exception using errcode = '9GW01',
        message = format('an Edge of the symmetric Kind "%s" joins two different Nodes', new.kind);
    end if;
    for v_end in
      select * from (values
        ('source', new.source_id, allowed.source_kinds, 'start at'),
        ('target', new.target_id, allowed.target_kinds, 'end at')
      ) x(side, node_id, kinds, verb)
    loop
      select n.kind into v_kind
        from gnomon.node n where n.tenant_id = new.tenant_id and n.id = v_end.node_id;
      if not found then
        raise exception using errcode = '9GW01',
          message = format('the %s Node %s is not visible to the caller', v_end.side, v_end.node_id);
      end if;
      if not gnomon.kind_lineage(new.tenant_id, v_kind) && v_end.kinds then
        raise exception using errcode = '9GW01',
          message = format(
            'Edge Kind "%s" may not %s a Node of Kind "%s"; it allows %s',
            new.kind, v_end.verb, v_kind, array_to_string(v_end.kinds, ', '));
      end if;
    end loop;
    if gnomon.is_symmetric_kind(new.kind) then
      select least(new.source_id, new.target_id), greatest(new.source_id, new.target_id)
        into new.source_id, new.target_id;
    end if;
    return new;
  end
  $$;

create trigger edge_check_insert before insert on gnomon.edge
  for each row execute function gnomon.edge_check_insert();

-- A Sentence belongs to an Edge Version.
create function gnomon.sentence_check_insert() returns trigger
  language plpgsql security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    if not exists (
      select from gnomon.version v
      where v.tenant_id = new.tenant_id and v.scope = new.scope and v.id = new.version_id
        and v.edge_id is not null
    ) then
      raise exception using errcode = '9GW01',
        message = format('a Sentence states what an Edge Version says; %s is not one', new.version_id);
    end if;
    return new;
  end
  $$;

create trigger sentence_check_insert before insert on gnomon.sentence
  for each row execute function gnomon.sentence_check_insert();

-- Opens a write to a Node or an Edge: checks the Tenant against the
-- caller's, takes the lock of its Scope and then that of the Node or Edge,
-- and returns its Scope and Kind. It does not ask for the Scope to be
-- writable: a Summary of a Node in a read-only Scope locks the Node it
-- describes, and the write that changes the Node or Edge checks its Scope
-- itself. An Edge's lock has the key `gnomon.node_lock_key` gives its ID, so
-- writes to one Edge serialise as writes to one Node do (ADR-0007).
create function gnomon.lock_for_write(
  p_tenant_id uuid,
  p_id uuid,
  p_is_edge boolean,
  out scope text,
  out kind text
)
  language plpgsql volatile security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    v_scope text;
  begin
    if p_tenant_id is null or p_tenant_id is distinct from gnomon.tenant_id() then
      raise exception using errcode = 'insufficient_privilege',
        message = 'a write may write only in the caller''s own Tenant';
    end if;
    -- The Scope's lock comes first, and a Node or an Edge never changes its
    -- Scope. It is read again under the two locks, because an Erasure that
    -- held either may have erased it.
    if p_is_edge then
      select e.scope into v_scope
        from gnomon.edge e where e.tenant_id = p_tenant_id and e.id = p_id;
    else
      select n.scope into v_scope
        from gnomon.node n where n.tenant_id = p_tenant_id and n.id = p_id;
    end if;
    perform gnomon.lock_scopes(p_tenant_id, array[v_scope]);
    perform pg_catalog.pg_advisory_xact_lock(gnomon.node_lock_key(p_tenant_id, p_id));
    if p_is_edge then
      select e.scope, e.kind into scope, kind
        from gnomon.edge e where e.tenant_id = p_tenant_id and e.id = p_id;
    else
      select n.scope, n.kind into scope, kind
        from gnomon.node n where n.tenant_id = p_tenant_id and n.id = p_id;
    end if;
    if not found then
      raise exception using errcode = '9GW01',
        message = format('%s %s is not visible to the caller',
                         case when p_is_edge then 'Edge' else 'Node' end, p_id);
    end if;
  end
  $$;

-- Refuses a write to a Node or an Edge in a transaction that another
-- transaction's write to it overtook, with a serialization failure, so the
-- caller runs the transaction again (ADR-0026). A write calls it once it
-- holds the lock (`gnomon.lock_for_write`) and has refused a read-only
-- Scope, and before it reads any Version, Contribution or bound statement:
-- the merge, and `gnomon.admit_write`, for every write that cites one
-- Episode, some of which check a Version first: a bound statement, an End
-- of validity, a Retraction and a Correction.
-- Those checks judge the write by what this transaction can count: a
-- Version it read before the other write committed may be current no
-- longer, and the Contributions and bound statements recorded after its
-- start are left out. Without this refusal they would refuse an overtaken
-- write as invalid, and the caller would drop a write that succeeds when
-- run again (#266).
-- When the transaction runs again it sees the other write, and judges the
-- write on its merits. An Erasure's replay does not call it.
--
-- A transaction that started before another wrote this Node or Edge, but
-- took the lock after that one committed, would record a Version earlier
-- than one already recorded. Another transaction's write shows as a
-- Contribution or a bound statement recorded after `t`, as an Episode
-- Retraction recorded after `t` of an Episode with either here, or as a
-- Version that another transaction opened or closed at or after `t`. A held
-- or hidden bound statement and a Retract Episode that changes no Version
-- show only in the rows (#258, #551). A write that started at the same
-- instant as this one records no row after `t`, so only the Versions it
-- opened or closed show it. Such a recompute can open a Version and
-- close none, or close one and open none: withdrawing a bound can give a
-- Contribution back a Valid time where nothing held, or take one away. So
-- both tests are needed. An open Version has no `closed_in`, so the second
-- test passes it by. A Version is this transaction's own only when its mark
-- is this transaction's id and its time is this transaction's start (a
-- restore with pg_dump keeps old marks, which a later transaction's id can
-- equal, ADR-0009), so a mark alone clears no Version recorded or closed
-- after `t`. An Erasure's replay writes and closes Versions only at instants
-- already recorded, marked by no transaction ('0'), so it refuses a write
-- only where a later transaction's write is replayed, which refuses it
-- anyway. Otherwise the write takes the lock after the Erasure commits and
-- merges what the Erasure left.
--
-- It is internal, not an entry point, so it does not call
-- `gnomon.require_read_committed()`: every caller's entry point has
-- (ADR-0009, ADR-0026).
create function gnomon.refuse_overtaken_write(
  p_tenant_id uuid,
  p_scope text,
  p_id uuid,
  p_is_edge boolean
) returns void
  language plpgsql volatile security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    t constant timestamptz := transaction_timestamp();
    me constant xid8 := pg_current_xact_id();
  begin
    if exists (
      select from gnomon.contribution c
      where c.tenant_id = p_tenant_id and c.scope = p_scope and c.versioned_id = p_id
        and c.recorded_at > t
    ) or exists (
      select from gnomon.bound_statement b
      where b.tenant_id = p_tenant_id and b.scope = p_scope and b.versioned_id = p_id
        and b.recorded_at > t
    ) or exists (
      select from gnomon.version x
      where x.tenant_id = p_tenant_id and x.scope = p_scope and x.versioned_id = p_id
        and ((x.recorded_from > t or (x.recorded_from = t and x.written_in <> me))
             or (x.recorded_to > t and x.closed_in is not null)
             or (x.recorded_to = t and x.closed_in <> me))
    ) or exists (
      select from gnomon.contribution c
      join gnomon.episode_retraction r
        on r.tenant_id = c.tenant_id and r.episode_id = c.episode_id
      where c.tenant_id = p_tenant_id and c.scope = p_scope and c.versioned_id = p_id
        and r.recorded_at > t
    ) or exists (
      select from gnomon.bound_statement b
      join gnomon.episode_retraction r
        on r.tenant_id = b.tenant_id and r.episode_id = b.episode_id
      where b.tenant_id = p_tenant_id and b.scope = p_scope and b.versioned_id = p_id
        and r.recorded_at > t
    ) then
      raise exception using errcode = 'serialization_failure',
        message = format('a later transaction wrote %s %s first; retry the write',
                         case when p_is_edge then 'Edge' else 'Node' end, p_id);
    end if;
  end
  $$;

-- What every write to a Node or an Edge that cites one Episode does before it
-- reads anything else of either: it takes the locks
-- (`gnomon.lock_for_write`), refuses a read-only Scope, refuses an overtaken
-- write before any check of the Versions, so that the caller runs it again
-- (#266), and reads the Episode, which must be in the Node's or Edge's Scope.
-- The merge refuses an overtaken write again, for Retract Episode and for a
-- caller that calls it directly. That the Episode is not retracted is checked
-- at commit (ADR-0028), not here.
--
-- It also reads the Kind's merge rule, once, and returns it as `merge_rule`.
-- The write records that value on every row the call stores (ADR-0055), so a
-- `gnomon.set_merge_rule` that commits during the call, which takes no lock
-- against the write, cannot give two rows of one call two rules. The write
-- reads the rule nowhere else for its rows: under read committed every
-- statement takes a new snapshot and would see that commit.
--
-- It is internal, as `gnomon.refuse_overtaken_write` is.
create function gnomon.admit_write(
  p_tenant_id uuid,
  p_id uuid,
  p_is_edge boolean,
  p_episode_id uuid,
  out scope text,
  out kind text,
  out episode_reference_time timestamptz,
  out episode_recorded_at timestamptz,
  out merge_rule gnomon.merge_rule
)
  language plpgsql volatile security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    select l.scope, l.kind into scope, kind
      from gnomon.lock_for_write(p_tenant_id, p_id, p_is_edge) l;
    merge_rule := gnomon.kind_merge_rule(p_tenant_id, kind)::gnomon.merge_rule;
    perform gnomon.refuse_read_only_scope(scope);
    perform gnomon.refuse_overtaken_write(p_tenant_id, scope, p_id, p_is_edge);
    select e.reference_time, e.recorded_at into episode_reference_time, episode_recorded_at
      from gnomon.episode e
      where e.tenant_id = p_tenant_id and e.scope = admit_write.scope and e.id = p_episode_id;
    if not found then
      raise exception using errcode = '9GW01',
        message = format('Episode %s is not visible in the %s''s Scope', p_episode_id,
                         case when p_is_edge then 'Edge' else 'Node' end);
    end if;
  end
  $$;

-- The Retractions of a Node or an Edge that have nothing left to retract by
-- `p_at`: every Episode behind the Version each one names, as
-- `gnomon.retracted_version_episode` records them, is retracted by then. Such
-- a Retraction counts for nothing (ADR-0058): its Contributions count in no
-- merge, hold no group of bound statements, take no new one and supply no
-- borrowed bound. That is how the Node or Edge reads once an Erasure of those
-- Episodes has deleted it (see 0005).
--
-- Every merge calls it, and few Nodes have a Retraction. In plpgsql a session
-- keeps its plan, where a SQL function that sets `search_path` is planned
-- again in each transaction, which took longer than the look-up itself (#623).
create function gnomon.retractions_with_nothing_left(
  p_tenant_id uuid,
  p_scope text,
  p_id uuid,
  p_at timestamptz
) returns bigint[]
  language plpgsql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    return (
      select coalesce(array_agg(s.id), '{}')
      from gnomon.statement s
      -- An Episode behind the Version it retracts that still stands. Keyed
      -- lateral lookups, which the planner does not turn into a join over the
      -- whole of either table.
      left join lateral (
        select v.episode_id from gnomon.retracted_version_episode v
        left join lateral (
          select true as retracted from gnomon.episode_retraction r
          where r.tenant_id = v.tenant_id and r.episode_id = v.episode_id
            and r.recorded_at <= p_at
          offset 0
        ) r on true
        where v.tenant_id = s.tenant_id and v.statement_id = s.id and r.retracted is null
        limit 1
      ) standing on true
      where s.tenant_id = p_tenant_id and s.scope = p_scope and s.versioned_id = p_id
        and s.kind = 'retraction' and standing.episode_id is null
    );
  end
  $$;

-- The groups of bound statements about a Node's or an Edge's Contributions
-- that the merge holds at `p_at` (ADR-0007, ADR-0008, #182, #576, #577). The
-- statements one statement of a bound writes, one for each Contribution that
-- gives the Version that bound, form one group
-- (`bound_statement.statement_group`), and all record the one rule their call
-- read (ADR-0055). A held group stays stored and is taken for none of its
-- bounds, so a Version and its neighbour move together or not at all
-- (ADR-0008). It returns two lists:
--
--   for_authority  groups recorded under ranked merge that name a
--                  Contribution of higher Authority than the group's Episode.
--   for_bound      the groups held by what becomes of their bounds: a group
--                  recorded under ranked merge of which a row would not be
--                  the statement taken for its bound, and a group recorded
--                  under either rule that would leave a Contribution with no
--                  Valid time.
--
-- `p_group`, when given, is the group whose rows are being inserted, and its
-- rows take no part.
--
-- A row of a statement of a retracted Episode, and one that names a
-- Contribution of a retracted Episode, takes no part: the merge no longer
-- counts them (#258), so a group that names such a Contribution is judged as
-- after an Erasure of the Episode, which deletes the row (#256). Nor does one
-- that names a Contribution of a Retraction with nothing left to retract
-- (ADR-0058). Like the merge, this reads only the rows recorded by `p_at`.
--
-- A borrowed bound is never held, and every other statement that counts is
-- taken before it (ADR-0058), so it holds no group, whatever the Authority of
-- the Episode that supplied it. Where no statement is taken for a bound, the
-- Contribution has its borrowed bound there, else its own.
--
-- Lost bounds are resolved from the top of the merge order down (Authority,
-- Reference time, Recorded time, then ID). A group recorded under ranked
-- merge is held when a statement above one of its rows is not held itself: a
-- group above it that takes effect, or a statement recorded under
-- latest-wins. That is the same as holding the highest group that has a row
-- not taken, and again, until no group does. A group is judged only by what
-- lies above it, so one held for a lost bound does not hold the group below it
-- that shares another bound with it, and the walk down gives one set whatever
-- the rules the rows recorded. A group recorded under latest-wins is never
-- held for a lost bound.
--
-- No Contribution is then left with a start at or after its end (#577).
-- While one would be, one more group is held and the lost bounds are resolved
-- again, without the groups held so far:
--
--   Where statements are taken for both of its bounds, the lower of the two
--   is skipped. Of all such Contributions, the highest skipped group is held
--   first. The order across two bounds is the merge's: a group is ordered by
--   Authority, Reference time and Recorded time where ranked merge orders one
--   of the bounds it names, and by Recorded time alone where latest-wins
--   orders them all, below every group ranked merge orders at Authority 0.
--   Then by ID.
--
--   Where one statement is taken and its bound lies at or past the other
--   bound of the Contribution, borrowed or its own, it stands alone. Once no
--   Contribution is left as above, one such group is held, for good: the
--   highest of those no statement could save, else the lowest. A statement
--   could save it if it ranks for the other bound, would leave a Valid time
--   there, and is in no group held for standing alone. A group skipped as the
--   lower of two may have lost only to the one held, so those are all judged
--   again, and one that comes back can save a group that stood alone. That is
--   why the order here is not the merge's: held first, a higher group that
--   such a statement could save would stay held although it was valid when it
--   was made.
--
-- A statement taken for one bound can so move the other bound past the one the
-- Contribution has without a statement: a lower statement there saves it.
--
-- The rule that orders a bound is the rule of the latest recorded statement
-- of it that is not held for Authority (ADR-0055). A group held for a lost
-- bound or for an empty Valid time still counts for that choice. Were it left
-- out, holding the group could change the rule and bring the group back, and
-- the answer would depend on where the resolution began. Where that rule is
-- latest-wins, the latest statement is taken unless it is held for an empty
-- Valid time, so each ranked group below it at that bound is held. Where it
-- is ranked, a statement recorded under latest-wins is ordered by Authority
-- as any other.
--
-- `gnomon.merge_candidates`, `gnomon.contribution_bound` and
-- `gnomon.state_bound_of` apply the two lists, so they read a bound the same
-- way: they leave out the first list before they choose the rule and the
-- second one after, then order what is left. The order of a bound's
-- statements here is theirs: keep the four in step. One ordered by
-- latest-wins ignores Authority, and the statements of one group all record
-- the same rule. `gnomon.borrow_bound` leaves out both lists, because a held
-- statement supplies no bound.
--
-- It reads the Node's or Edge's bound statements by `versioned_id`, and
-- each one's Contribution and the two Episodes by a keyed lookup, so its
-- cost grows with that Node's or Edge's bound statements only. The walk down
-- the groups runs once for each group that has a row below another
-- statement. The whole resolution runs again for each group held for an empty
-- Valid time, which only a release or a reorder of statements leaves one to
-- hold.
create function gnomon.held_bound_groups(
  p_tenant_id uuid,
  p_scope text,
  p_id uuid,
  p_at timestamptz,
  p_group uuid default null,
  out for_authority uuid[],
  out for_bound uuid[]
)
  language plpgsql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    -- The groups held for an empty Valid time: as the lower of two
    -- statements, and as the one statement against a Contribution's own bound.
    outranked uuid[] := '{}';
    alone uuid[] := '{}';
    step record;
  begin
    loop
      with recursive s as materialized (
        select b.statement_group as grp, b.contribution_id as c, b.side, b.merge_rule,
               b.bound_at as at, c.valid_from as own_from, c.valid_to as own_to,
               b.merge_rule = 'ranked' and ca.authority > sa.authority as lacks,
               sa.authority as auth, b.episode_reference_time as ref, b.recorded_at as rec, b.id
        from gnomon.bound_statement b
        cross join lateral (
          select coalesce(se.authority, 0) as authority from gnomon.episode se
          where se.tenant_id = b.tenant_id and se.id = b.episode_id
          offset 0
        ) sa
        cross join lateral (
          select c.tenant_id, c.episode_id, c.statement_id, c.valid_from, c.valid_to
          from gnomon.contribution c
          where c.tenant_id = b.tenant_id and c.id = b.contribution_id
          offset 0
        ) c
        cross join lateral (
          select coalesce(ce.authority, 0) as authority from gnomon.episode ce
          where ce.tenant_id = c.tenant_id and ce.id = c.episode_id
          offset 0
        ) ca
        left join lateral (
          select r.recorded_at from gnomon.episode_retraction r
          where r.tenant_id = c.tenant_id and r.episode_id = c.episode_id
          offset 0
        ) cr on true
        left join lateral (
          select r.recorded_at from gnomon.episode_retraction r
          where r.tenant_id = b.tenant_id and r.episode_id = b.episode_id
          offset 0
        ) br on true
        where b.tenant_id = p_tenant_id and b.scope = p_scope and b.versioned_id = p_id
          and b.recorded_at <= p_at and not b.borrowed
          and coalesce(cr.recorded_at > p_at, true)
          and coalesce(br.recorded_at > p_at, true)
          and b.statement_group is distinct from p_group
          and (c.statement_id is null or c.statement_id <> all (
            (select gnomon.retractions_with_nothing_left(p_tenant_id, p_scope, p_id, p_at))::bigint[]))
      ), lacking as materialized (
        -- The groups some row of which names a Contribution of higher Authority.
        select coalesce(array_agg(distinct s.grp), '{}') as groups from s where s.lacks
      ), ruled as materialized (
        -- The rows that rank for a bound, each with whether ranked merge
        -- orders that bound: the rule of the latest recorded of them there.
        select s.*,
               first_value(s.merge_rule) over (
                 partition by s.c, s.side order by s.rec desc, s.id desc) = 'ranked' as ranked
        from s
        cross join lacking l
        where s.grp <> all (l.groups)
      ), ordered as materialized (
        -- The rows of the groups not held for an empty Valid time, each with
        -- the groups above it at its bound, in the order the merge takes a
        -- bound's statements in: under ranked merge by Authority, Reference
        -- time and Recorded time, else the latest wins. And with what orders
        -- its group across bounds.
        select r.*,
               array_agg(r.grp) over (
                 partition by r.c, r.side
                 order by case when r.ranked then r.auth else 0 end desc,
                          case when r.ranked then r.ref end desc nulls last,
                          case when r.ranked then r.rec end desc nulls last,
                          r.id desc
                 rows between unbounded preceding and 1 preceding) as above
        from (
          select r.*, bool_or(r.ranked) over (partition by r.grp) as group_ranked,
                 max(r.id) over (partition by r.grp) as group_id
          from ruled r
        ) r
        where r.grp <> all (alone || outranked)
      ), blocked as materialized (
        -- Each ranked group that has a row below another statement, with the
        -- groups above its rows, and its place in the merge order.
        select g.grp, g.blockers,
               row_number() over (order by g.auth desc, g.ref desc, g.rec desc, g.id desc) as n
        from (
          select o.grp, max(o.auth) as auth, max(o.ref) as ref, max(o.rec) as rec,
                 max(o.id) as id, array_agg(distinct x.above) as blockers
          from ordered o
          cross join lateral unnest(o.above) x(above)
          where o.merge_rule = 'ranked'
          group by o.grp
        ) g
      ), walk(n, held) as (
        -- From the top: a group is held unless each group above one of its
        -- rows is held itself.
        select 0::bigint, '{}'::uuid[]
        union all
        select g.n, case when g.blockers <@ w.held then w.held else w.held || g.grp end
        from walk w
        join blocked g on g.n = w.n + 1
      ), lost as materialized (
        select w.held from walk w order by w.n desc limit 1
      ), taken as materialized (
        -- The statement taken for each bound: the one not held with only held
        -- groups above it. Each with its group's place across bounds, 1 the
        -- highest, and the bound borrowed for the Contribution's other side.
        select o.grp, o.c, o.side, o.at, o.own_from, o.own_to, a.bound_at as across,
               row_number() over (
                 order by case when o.group_ranked then o.auth else 0 end desc,
                          case when o.group_ranked then o.ref end desc nulls last,
                          case when o.group_ranked then o.rec end desc nulls last,
                          o.group_id desc) as n
        from ordered o
        cross join lost l
        left join lateral (
          -- Every borrowed statement of one side gives the same instant
          -- (`gnomon.borrow_bound`, `gnomon.supply_borrowed_bound`).
          select b.bound_at from gnomon.bound_statement b
          left join lateral (
            select r.recorded_at from gnomon.episode_retraction r
            where r.tenant_id = b.tenant_id and r.episode_id = b.episode_id
            offset 0
          ) br on true
          where b.tenant_id = p_tenant_id and b.contribution_id = o.c
            and b.side = case o.side when 'from' then 'to' else 'from' end
            and b.borrowed and b.recorded_at <= p_at
            and coalesce(br.recorded_at > p_at, true)
          limit 1
        ) a on true
        where o.grp <> all (l.held) and coalesce(o.above <@ l.held, true)
      ), emptied as (
        -- Each Contribution the taken statements leave with no Valid time, and
        -- the group to hold for it: the lower of its two, or its only one.
        select count(*) = 2 as paired, max(t.n) as n,
               (array_agg(t.grp order by t.n desc))[1] as grp,
               t.c, min(t.side) as side, min(t.at) as at
        from taken t
        group by t.c
        -- `across` is read only for a side with no statement taken, and every
        -- row of the Contribution is then of the other side.
        having coalesce(max(t.at) filter (where t.side = 'from'), max(t.across), min(t.own_from))
          >= coalesce(max(t.at) filter (where t.side = 'to'), max(t.across), min(t.own_to))
      )
      select k.groups as lacking, l.held, e.grp, e.paired
        into step
        from lacking k
        cross join lost l
        left join lateral (
          -- The lower of two first, the highest such, then the highest no
          -- statement could save, then the lowest.
          select e.grp, e.paired
          from emptied e
          cross join lateral (
            -- Whether a statement of the other bound could save the only one.
            select not e.paired and exists (
              select from ruled r
              where r.c = e.c and r.side <> e.side and r.grp <> all (alone)
                and case e.side when 'from' then e.at < r.at else r.at < e.at end
            ) as savable
          ) v
          order by e.paired desc, v.savable, case when v.savable then -e.n else e.n end
          limit 1
        ) e on true;

      exit when step.grp is null;
      if step.paired then
        outranked := outranked || step.grp;
      else
        alone := alone || step.grp;
        outranked := '{}';
      end if;
    end loop;
    for_authority := step.lacking;
    for_bound := step.held || alone || outranked;
  end
  $$;

-- The bound a Contribution has now, for the Contribution of a Node or of
-- an Edge: the bound statement the merge takes for it, else its own. Like
-- the merge, it reads only the bound statements recorded by the start of
-- this transaction, which under read committed leaves out one another
-- transaction committed since (#234), and it leaves out the bound
-- statements of an Episode retracted by then, so the bound statement insert
-- check judges a new statement against the bound the merge uses (#181),
-- and the groups `gnomon.held_bound_groups` holds (#182, #576, #577). Each
-- statement is judged under the rule it recorded, and the latest recorded one
-- that is not held for Authority orders them (ADR-0055). The groups held for
-- what would become of their bounds are left out after that choice. A borrowed
-- bound counts under any rule and is held never, and ranks below every other
-- bound statement, the finest precision first (ADR-0058). So the two bounds
-- this returns leave a Valid time. The order of the bound statements is the
-- merge's: keep it in step with `gnomon.merge_candidates` and
-- `gnomon.state_bound_of`. Which of them count is also what
-- `gnomon.borrow_bound` reads its suppliers by. `p_group`, when given, is the
-- group whose rows are being inserted, which `gnomon.held_bound_groups`
-- leaves out.
create function gnomon.contribution_bound(
  p_tenant_id uuid,
  p_contribution_id bigint,
  p_side text,
  p_group uuid default null,
  out bound_at timestamptz,
  out bound_precision gnomon.time_precision
)
  language sql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
    select coalesce(s.bound_at, case p_side when 'from' then c.valid_from else c.valid_to end),
           coalesce(s.bound_precision,
                    case p_side when 'from' then c.valid_from_precision else c.valid_to_precision end)
    from gnomon.contribution c
    join gnomon.episode ce on ce.tenant_id = c.tenant_id and ce.id = c.episode_id
    cross join lateral gnomon.held_bound_groups(
      c.tenant_id, c.scope, c.versioned_id, transaction_timestamp(), p_group) h
    left join lateral (
      select x.bound_at, x.bound_precision
      from (
        select x.id, x.bound_at, x.bound_precision, x.episode_reference_time, x.recorded_at,
               x.statement_group, x.borrowed, coalesce(se.authority, 0) as auth,
               first_value(x.merge_rule) over (order by x.borrowed, x.recorded_at desc, x.id desc)
                 = 'ranked' as ranked
        from gnomon.bound_statement x
        join gnomon.episode se on se.tenant_id = x.tenant_id and se.id = x.episode_id
        where x.tenant_id = c.tenant_id and x.contribution_id = c.id and x.side = p_side
          and x.recorded_at <= transaction_timestamp()
          and not exists (select from gnomon.episode_retraction er
                          where er.tenant_id = x.tenant_id and er.episode_id = x.episode_id
                            and er.recorded_at <= transaction_timestamp())
          and (x.borrowed or x.merge_rule <> 'ranked'
               or (coalesce(se.authority, 0) >= coalesce(ce.authority, 0)
                   and x.statement_group <> all (h.for_authority)))
        offset 0
      ) x
      where x.statement_group <> all (h.for_bound)
      order by x.borrowed, case when x.borrowed then x.bound_precision end desc,
               case when x.ranked then x.auth else 0 end desc,
               case when x.ranked then x.episode_reference_time end desc nulls last,
               case when x.ranked then x.recorded_at end desc nulls last,
               x.id desc
      limit 1
    ) s on true
    where c.tenant_id = p_tenant_id and c.id = p_contribution_id
  $$;

-- The write path's recompute: it merges at the start of its transaction, and
-- the merge locks the Node or Edge and refuses a write that a later
-- transaction overtook.
--
-- It then refuses a Version the merge opened without a property its Kind
-- requires, unless the Node or Edge held no Version with that property at
-- any instant of the new Version's Valid time before the write (#549): a
-- write is refused only when it takes a required property away, or creates a
-- Version without it where there was no Version before. A Node or Edge that
-- lost the property already, as after an Erasure, takes later writes that
-- leave it lost. What it held before is its open Versions just before this
-- merge, read under its lock, which is what an earlier call of the same
-- transaction left: a Retract Episode earlier in the transaction excuses a
-- later write, and a write earlier in the transaction that put a required
-- property back does not let a later one take it away. The merge's window
-- holds every open Version that touches the written Valid time, so those are
-- the Versions read. A Version the merge keeps or reopens is not new: a
-- reopened one is what the Node or Edge held when the transaction began.
-- Retract Episode merges without this step (`gnomon.retract_episode`), and
-- so does an Erasure's replay.
create function gnomon.recompute_versions(
  p_tenant_id uuid,
  p_id uuid,
  p_is_edge boolean,
  p_from timestamptz,
  p_to timestamptz,
  out changed boolean,
  out opened uuid[]
)
  language plpgsql volatile security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    t constant timestamptz := transaction_timestamp();
    me constant xid8 := pg_current_xact_id();
    v_scope text;
    v_kind text;
    v_required text[];
    v_before gnomon.version[];
    step record;
    v_missing text;
    v_from timestamptz;
    v_to timestamptz;
  begin
    select l.scope, l.kind into v_scope, v_kind
      from gnomon.lock_for_write(p_tenant_id, p_id, p_is_edge) l;
    select array(select jsonb_array_elements_text(coalesce(x.properties -> 'required', '[]')))
      into v_required
      from gnomon.kind x where x.tenant_id = p_tenant_id and x.name = v_kind;
    if cardinality(v_required) > 0 then
      select coalesce(array_agg(v), '{}') into v_before
        from gnomon.version v
        where v.tenant_id = p_tenant_id and v.scope = v_scope and v.versioned_id = p_id
          and v.recorded_to = 'infinity'
          and v.valid_from <= p_to and v.valid_to >= p_from;
    end if;
    select * into step from gnomon.merge_versions(
      p_tenant_id, v_scope, p_id, p_is_edge, p_from, p_to, t, false);
    changed := step.changed;
    opened := step.opened;
    if cardinality(v_required) > 0 and cardinality(step.opened) > 0 then
      -- A new Version is one this step inserted, not one it reopened. The
      -- Versions before it that lack the property must cover its whole
      -- Valid time. They do not overlap each other, so a gap or a Version
      -- that holds the property leaves it uncovered.
      select m.property, n.valid_from, n.valid_to into v_missing, v_from, v_to
        from gnomon.version n
        cross join lateral unnest(v_required) m(property)
        where n.tenant_id = p_tenant_id and n.scope = v_scope and n.versioned_id = p_id
          and n.id = any(step.opened) and n.recorded_from = t and n.written_in = me
          and not n.props ? m.property
          and not coalesce((
                select pg_catalog.range_agg(pg_catalog.tstzrange(b.valid_from, b.valid_to))
                  from unnest(v_before) b
                  where b.valid_from < n.valid_to and b.valid_to > n.valid_from
                    and not b.props ? m.property
              ), '{}'::pg_catalog.tstzmultirange)
              @> pg_catalog.tstzrange(n.valid_from, n.valid_to)
        order by n.valid_from, m.property
        limit 1;
      if v_missing is not null then
        raise exception using errcode = '9GW01',
          message = format(
            'the write leaves required property "%s" of Kind "%s" without a value over [%s, %s)',
            v_missing, v_kind, v_from, v_to);
      end if;
    end if;
  end
  $$;

-- Creates an Edge and returns its ID. For a
-- symmetric Kind it returns the Scope's Edge of that Kind between the two
-- Nodes when one exists, in either order, so creating the Edge from B to A
-- after the one from A to B addresses the same Edge. The insert trigger
-- checks the Kind and the endpoints first, in both cases. Each endpoint may
-- be in any Scope the caller can read, and the Edge's own Scope must be
-- writable.
create function gnomon.create_edge(
  p_tenant_id uuid,
  p_scope text,
  p_kind text,
  p_source_id uuid,
  p_target_id uuid
) returns uuid
  language plpgsql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
  declare
    v_id uuid;
  begin
    perform gnomon.require_read_committed();
    perform gnomon.refuse_read_only_scope(p_scope);
    insert into gnomon.edge (tenant_id, scope, kind, source_id, target_id)
    values (p_tenant_id, p_scope, p_kind, p_source_id, p_target_id)
    on conflict (tenant_id, scope, kind, source_id, target_id)
      where gnomon.is_symmetric_kind(kind)
      do nothing
    returning id into v_id;
    if v_id is null then
      select e.id into v_id
        from gnomon.edge e
        where e.tenant_id = p_tenant_id and e.scope = p_scope and e.kind = p_kind
          and e.source_id = least(p_source_id, p_target_id)
          and e.target_id = greatest(p_source_id, p_target_id);
    end if;
    return v_id;
  end
  $$;

-- States a bound of a current Version's Valid time, citing one Episode, for
-- a Node or an Edge. `state_bound` and `state_edge_bound` call it. For an
-- Edge the statement is about the Contributions of `holds` too,
-- so the Edge holds over the stated bound.
create function gnomon.state_bound_of(
  p_tenant_id uuid,
  p_id uuid,
  p_is_edge boolean,
  p_episode_id uuid,
  p_version_id uuid,
  p_side text,
  p_bound_at timestamptz,
  p_precision text
) returns table (change text, recorded_at timestamptz, versions uuid[])
  language plpgsql volatile security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    t constant timestamptz := transaction_timestamp();
    v_of constant text := case when p_is_edge then 'Edge' else 'Node' end;
    v_precision gnomon.time_precision;
    v_scope text;
    -- The Kind's rule, read once by `gnomon.admit_write` and recorded on every
    -- bound statement this call stores (ADR-0055).
    v_rule gnomon.merge_rule;
    v_reference_time timestamptz;
    v_recorded_at timestamptz;
    v gnomon.version;
    v_at timestamptz;
    v_earlier_at timestamptz;
    v_earlier_precision gnomon.time_precision;
    v_contributions bigint[];
    v_stated_sides text[];
    -- The groups the merge holds (`gnomon.held_bound_groups`), for Authority
    -- and for what would become of their bounds, and the group this call's
    -- statements form.
    v_held_authority uuid[];
    v_held_bound uuid[];
    v_group constant uuid := gnomon.uuid_v7();
    -- The Retractions with nothing left to retract, whose Contributions the
    -- merge leaves out.
    v_idle bigint[];
    step record;
  begin
    if p_episode_id is null then
      raise exception using errcode = '9GW01',
        message = 'every statement cites an Episode';
    end if;
    if p_side is null or p_side not in ('from', 'to') then
      raise exception using errcode = '9GW01', message = 'a bound is the from or the to bound';
    end if;
    if p_bound_at is null or p_bound_at in ('-infinity', 'infinity')
      or p_precision is null or p_precision not in ('year', 'month', 'day', 'instant')
    then
      raise exception using errcode = '9GW01',
        message = 'a statement gives an instant and a precision of year, month, day or instant';
    end if;
    v_precision := p_precision::gnomon.time_precision;
    v_at := gnomon.period_start(p_bound_at, v_precision);

    select a.scope, a.merge_rule, a.episode_reference_time, a.episode_recorded_at
      into v_scope, v_rule, v_reference_time, v_recorded_at
      from gnomon.admit_write(p_tenant_id, p_id, p_is_edge, p_episode_id) a;
    select * into v from gnomon.version x
      where x.tenant_id = p_tenant_id and x.scope = v_scope and x.versioned_id = p_id
        and x.id = p_version_id and x.recorded_to = 'infinity';
    if not found then
      raise exception using errcode = '9GW01',
        message = format('Version %s is not a current Version of %s %s', p_version_id, v_of, p_id);
    end if;
    select h.for_authority, h.for_bound into v_held_authority, v_held_bound
      from gnomon.held_bound_groups(p_tenant_id, v_scope, p_id, t) h;
    v_idle := gnomon.retractions_with_nothing_left(p_tenant_id, v_scope, p_id, t);

    v_earlier_at := case p_side when 'from' then v.valid_from else v.valid_to end;
    v_earlier_precision := case p_side
      when 'from' then v.valid_from_precision else v.valid_to_precision end;
    change := gnomon.classify_bound(v_earlier_at, v_earlier_precision, v_at, v_precision);
    recorded_at := t;
    versions := '{}';
    -- The Episode states `v_at`, whether or not that moves a bound, so it
    -- supplies what is already borrowed there (ADR-0058). It states no other
    -- instant, so a statement that moves a bound supplies nothing at the old
    -- one.
    perform gnomon.supply_borrowed_bound(
      p_tenant_id, v_scope, p_id, p_is_edge, p_episode_id, v_at, v_precision,
      v_reference_time, v_recorded_at, v_rule);
    if change = 'unchanged' then
      return next;
      return;
    end if;
    if (p_side = 'from' and v_at >= v.valid_to) or (p_side = 'to' and v.valid_from >= v_at) then
      raise exception using errcode = '9GW01',
        message = format('the Valid time [%s, %s) is empty',
          case p_side when 'from' then v_at else v.valid_from end,
          case p_side when 'from' then v.valid_to else v_at end);
    end if;

    -- The Contributions that gave the Version this bound, and which of their
    -- bounds it is. A Version ends where Contributions end and where
    -- Contributions begin, such as an End of validity's or a later value's,
    -- and the merge takes the bound's precision from either (#94). The
    -- statement states every one of them: the end of those that end there
    -- and the start of those that begin there. So the Version's end and its
    -- neighbour's start move together, and a Contribution that begins there
    -- cannot keep winning where the Version's end has moved past it (#164).
    -- A start works the same way round.
    --
    -- The Contributions and bounds are those the merge reads at the start
    -- of this transaction. Each Contribution's bound is the bound statement
    -- the merge takes for it, else its own. Like the merge, this leaves out
    -- the bound statements of an Episode retracted by then, so a bound a
    -- retracted Episode stated does not hide the bound the Version has. It
    -- also leaves out every Contribution of that Episode, which the merge no
    -- longer counts (#258), so none of them is stated again, nor any of a
    -- Retraction with nothing left to retract (ADR-0058). It leaves out
    -- the groups `gnomon.held_bound_groups` holds, as the merge does (#182,
    -- #576, #577), and judges each statement under the rule it recorded
    -- (ADR-0055): the groups held for Authority before the rule is chosen, and
    -- the groups held for what would become of their bounds after it. The
    -- order of the bound statements is the merge's: keep it in step with
    -- `gnomon.merge_candidates` and `gnomon.contribution_bound`.
    --
    -- The statements this call writes form one group and record one rule, so
    -- under ranked merge they take effect on every Contribution stated here
    -- or on none.
    with bounds as (
      select c.id, s.side,
             coalesce(x.bound_at,
                      case s.side when 'from' then c.valid_from else c.valid_to end) as bound_at,
             coalesce(x.bound_precision,
                      case s.side when 'from' then c.valid_from_precision
                                  else c.valid_to_precision end) as bound_precision
      from gnomon.contribution c
      join gnomon.episode ce on ce.tenant_id = c.tenant_id and ce.id = c.episode_id
      cross join (values ('from'), ('to')) s(side)
      left join lateral (
        select b.bound_at, b.bound_precision
        from (
          select b.id, b.bound_at, b.bound_precision, b.episode_reference_time, b.recorded_at,
                 b.statement_group, b.borrowed, coalesce(se.authority, 0) as auth,
                 first_value(b.merge_rule) over (order by b.borrowed, b.recorded_at desc, b.id desc)
                   = 'ranked' as ranked
          from gnomon.bound_statement b
          join gnomon.episode se on se.tenant_id = b.tenant_id and se.id = b.episode_id
          where b.tenant_id = c.tenant_id and b.contribution_id = c.id and b.side = s.side
            and b.recorded_at <= t
            and not exists (select from gnomon.episode_retraction r
                            where r.tenant_id = b.tenant_id and r.episode_id = b.episode_id
                              and r.recorded_at <= t)
            and (b.borrowed or b.merge_rule <> 'ranked'
                 or (coalesce(se.authority, 0) >= coalesce(ce.authority, 0)
                     and b.statement_group <> all (v_held_authority)))
          offset 0
        ) b
        where b.statement_group <> all (v_held_bound)
        order by b.borrowed, case when b.borrowed then b.bound_precision end desc,
                 case when b.ranked then b.auth else 0 end desc,
                 case when b.ranked then b.episode_reference_time end desc nulls last,
                 case when b.ranked then b.recorded_at end desc nulls last,
                 b.id desc
        limit 1
      ) x on true
      where c.tenant_id = p_tenant_id and c.scope = v_scope and c.versioned_id = p_id
        and c.recorded_at <= t
        and not exists (select from gnomon.episode_retraction r
                        where r.tenant_id = c.tenant_id and r.episode_id = c.episode_id
                          and r.recorded_at <= t)
        and (c.statement_id is null or c.statement_id <> all (v_idle))
    ), stated as (
      select b.id, b.side from bounds b
      where b.bound_at = v_earlier_at
        and not (b.bound_at = v_at and b.bound_precision = v_precision)
    )
    select coalesce(array_agg(s.id order by s.id), '{}'),
           coalesce(array_agg(s.side order by s.id), '{}')
      into v_contributions, v_stated_sides
      from stated s;
    if cardinality(v_contributions) = 0 then
      raise exception using errcode = '9GW01',
        message = format('no Contribution gave Version %s its %s bound', p_version_id, p_side);
    end if;

    insert into gnomon.bound_statement (
      tenant_id, scope, node_id, edge_id, episode_id, contribution_id, side, bound_at,
      bound_precision, episode_reference_time, episode_recorded_at, statement_group, merge_rule
    )
    select p_tenant_id, v_scope,
           case when not p_is_edge then p_id end, case when p_is_edge then p_id end,
           p_episode_id, x.c, x.side, v_at, v_precision, v_reference_time, v_recorded_at, v_group,
           v_rule
    from unnest(v_contributions, v_stated_sides) x(c, side);

    -- The recompute covers the whole Valid time, as an Erasure's replay of a
    -- bound statement does. The statement can change which bound statement
    -- counts for a Contribution far from the bound it states: one recorded
    -- under ranked merge can make an older one of higher Authority win over
    -- a later one recorded under latest-wins (ADR-0055).
    select * into step from gnomon.recompute_versions(
      p_tenant_id, p_id, p_is_edge, '-infinity', 'infinity');
    versions := step.opened;
    return next;
  end
  $$;

-- States a bound of a Node's current Version. A statement the merge holds
-- (`gnomon.held_bound_groups`) is stored and moves no bound to the instant it
-- states, so it opens no Versions, and an empty `versions` list
-- with a `change` other than 'unchanged' means it was held. A held statement
-- opens Versions in one case, after a change of the Kind's rule: a group held
-- for what would become of its bounds still chooses the rule that orders each
-- bound, so it can bring back an older statement that one recorded under
-- latest-wins had replaced (ADR-0055). `change` compares the bound with the
-- Version's either way.
create function gnomon.state_bound(
  p_tenant_id uuid,
  p_node_id uuid,
  p_episode_id uuid,
  p_version_id uuid,
  p_side text,
  p_bound_at timestamptz,
  p_precision text
) returns table (change text, recorded_at timestamptz, versions uuid[])
  language sql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
    select gnomon.require_read_committed();
    select s.change, s.recorded_at, s.versions
    from gnomon.state_bound_of(
      p_tenant_id, p_node_id, false, p_episode_id, p_version_id, p_side, p_bound_at, p_precision) s
  $$;

-- States a bound of an Edge's current Version, as `gnomon.state_bound` does
-- for a Node.
create function gnomon.state_edge_bound(
  p_tenant_id uuid,
  p_edge_id uuid,
  p_episode_id uuid,
  p_version_id uuid,
  p_side text,
  p_bound_at timestamptz,
  p_precision text
) returns table (change text, recorded_at timestamptz, versions uuid[])
  language sql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
    select gnomon.require_read_committed();
    select s.change, s.recorded_at, s.versions
    from gnomon.state_bound_of(
      p_tenant_id, p_edge_id, true, p_episode_id, p_version_id, p_side, p_bound_at, p_precision) s
  $$;

-- Whether an As-of read at `p_valid_at` marks a Version `uncertain`: the
-- instant falls inside the period of an imprecise start bound (ADR-0008).
create function gnomon.uncertain_at(
  p_valid_at timestamptz,
  p_valid_from timestamptz,
  p_valid_from_precision gnomon.time_precision
) returns boolean
  language sql immutable parallel safe security invoker set search_path = pg_catalog, pg_temp
  as $$
    select p_valid_from_precision in ('year', 'month', 'day')
      and p_valid_at < gnomon.period_end(p_valid_from, p_valid_from_precision)
  $$;

-- Reads an Edge As-of a valid-at and a known-at instant, as `read_node`
-- reads a Node, with its Kind, its endpoints and its Sentence, or a null
-- Sentence until one is stored. A null known-at reads the current belief.
-- The read follows the rule of `traverse`: an Edge with an endpoint the
-- caller cannot see reads as no Edge, so a read never names a Node outside
-- the caller's Scopes. It finds the Edge by its key, then each endpoint, the
-- Version and its Sentence by theirs, each in a lateral subquery with
-- `offset 0`. Plain joins let the planner, on tables with no statistics,
-- read every Version of the Tenant and every Node of the Scope for each
-- endpoint: 41 index entries of `node` for one Edge among 60 Nodes (#224).
create function gnomon.read_edge(
  p_tenant_id uuid,
  p_edge_id uuid,
  p_valid_at timestamptz,
  p_known_at timestamptz
) returns table (
    id uuid,
    edge_id uuid,
    scope text,
    kind text,
    source_id uuid,
    target_id uuid,
    props jsonb,
    valid_from timestamptz,
    valid_from_precision gnomon.time_precision,
    valid_to timestamptz,
    valid_to_precision gnomon.time_precision,
    recorded_from timestamptz,
    recorded_to timestamptz,
    uncertain boolean,
    sentence text
  )
  language sql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
    select v.id, v.edge_id, v.scope, e.kind, e.source_id, e.target_id, v.props,
           v.valid_from, v.valid_from_precision, v.valid_to, v.valid_to_precision,
           v.recorded_from, v.recorded_to,
           gnomon.uncertain_at(p_valid_at, v.valid_from, v.valid_from_precision),
           s.sentence
    from (
      select x.tenant_id, x.scope, x.id, x.kind, x.source_id, x.target_id
      from gnomon.edge x
      where x.tenant_id = p_tenant_id and x.id = p_edge_id
      offset 0
    ) e
    cross join lateral (
      select from gnomon.node x where x.tenant_id = e.tenant_id and x.id = e.source_id
      offset 0
    ) src
    cross join lateral (
      select from gnomon.node x where x.tenant_id = e.tenant_id and x.id = e.target_id
      offset 0
    ) tgt
    cross join lateral (
      select x.* from gnomon.version x
      where x.tenant_id = e.tenant_id and x.scope = e.scope and x.edge_id = e.id
        and x.versioned_id = e.id
        and x.valid_from <= p_valid_at and x.valid_to > p_valid_at
        and case
              when p_known_at is null then x.recorded_to = 'infinity'
              else x.recorded_from <= p_known_at and x.recorded_to > p_known_at
            end
      offset 0
    ) v
    left join lateral (
      select x.sentence from gnomon.sentence x
      where x.tenant_id = v.tenant_id and x.scope = v.scope and x.version_id = v.id
      offset 0
    ) s on true
  $$;

-- Reads one Edge Version by its ID, open or closed, as `read_edge` returns
-- it, for a stage that writes from the Version as the Store holds it. It has
-- no valid-at instant, so `uncertain` is false. The visibility rule is
-- `read_edge`'s: a Version of an Edge with an endpoint the caller cannot see
-- reads as no Version. It finds the Version by its key, then the Edge, each
-- endpoint and the Sentence by theirs, as `read_edge` does.
create function gnomon.read_edge_version(p_tenant_id uuid, p_version_id uuid)
  returns table (
    id uuid,
    edge_id uuid,
    scope text,
    kind text,
    source_id uuid,
    target_id uuid,
    props jsonb,
    valid_from timestamptz,
    valid_from_precision gnomon.time_precision,
    valid_to timestamptz,
    valid_to_precision gnomon.time_precision,
    recorded_from timestamptz,
    recorded_to timestamptz,
    uncertain boolean,
    sentence text
  )
  language sql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
    select v.id, v.edge_id, v.scope, e.kind, e.source_id, e.target_id, v.props,
           v.valid_from, v.valid_from_precision, v.valid_to, v.valid_to_precision,
           v.recorded_from, v.recorded_to,
           false,
           s.sentence
    from (
      select x.* from gnomon.version x
      where x.tenant_id = p_tenant_id and x.id = p_version_id
      offset 0
    ) v
    cross join lateral (
      select x.kind, x.source_id, x.target_id from gnomon.edge x
      where x.tenant_id = v.tenant_id and x.scope = v.scope and x.id = v.edge_id
      offset 0
    ) e
    cross join lateral (
      select from gnomon.node x where x.tenant_id = v.tenant_id and x.id = e.source_id
      offset 0
    ) src
    cross join lateral (
      select from gnomon.node x where x.tenant_id = v.tenant_id and x.id = e.target_id
      offset 0
    ) tgt
    left join lateral (
      select x.sentence from gnomon.sentence x
      where x.tenant_id = v.tenant_id and x.scope = v.scope and x.version_id = v.id
      offset 0
    ) s on true
  $$;

-- Reads many Nodes As-of one valid-at and one known-at instant, in one
-- call: for each Node in `p_node_ids` that the caller can see and that held
-- a Version then, that Version, as `read_node` returns it. The rows come in
-- the order the Nodes were given, each Node once. Each Node, then its
-- Version, is found by its key in a lateral subquery with `offset 0`: a
-- plain join let the planner, on tables with no statistics, read every Node
-- of the Scope and every Version of the Tenant for 3 Nodes (#224).
create function gnomon.read_nodes(
  p_tenant_id uuid,
  p_node_ids uuid[],
  p_valid_at timestamptz,
  p_known_at timestamptz
) returns table (
    id uuid,
    node_id uuid,
    scope text,
    kind text,
    props jsonb,
    valid_from timestamptz,
    valid_from_precision gnomon.time_precision,
    valid_to timestamptz,
    valid_to_precision gnomon.time_precision,
    recorded_from timestamptz,
    recorded_to timestamptz,
    uncertain boolean
  )
  language sql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
    select v.id, v.node_id, v.scope, n.kind, v.props,
           v.valid_from, v.valid_from_precision, v.valid_to, v.valid_to_precision,
           v.recorded_from, v.recorded_to,
           gnomon.uncertain_at(p_valid_at, v.valid_from, v.valid_from_precision)
    from (
      select x.node_id, min(x.ord) as ord
      from unnest(p_node_ids) with ordinality as x(node_id, ord)
      group by x.node_id
    ) w
    cross join lateral (
      select x.tenant_id, x.scope, x.id, x.kind from gnomon.node x
      where x.tenant_id = p_tenant_id and x.id = w.node_id
      offset 0
    ) n
    cross join lateral (
      select x.* from gnomon.version x
      where x.tenant_id = n.tenant_id and x.scope = n.scope and x.node_id = n.id
        and x.versioned_id = n.id
        and x.valid_from <= p_valid_at and x.valid_to > p_valid_at
        and case
              when p_known_at is null then x.recorded_to = 'infinity'
              else x.recorded_from <= p_known_at and x.recorded_to > p_known_at
            end
      offset 0
    ) v
    order by w.ord
  $$;

-- Traverses the Edges of a Node As-of a valid-at and a known-at instant,
-- following an Edge of a symmetric Kind
-- from either of its Nodes: `out` and `in` each find it from both ends, and
-- `both` finds it once, as `out`. Its source and target are the canonical
-- order, and the neighbour is the Node at the other end. Every other Edge is
-- followed in its own direction.
create function gnomon.traverse(
  p_tenant_id uuid,
  p_node_id uuid,
  p_valid_at timestamptz,
  p_known_at timestamptz,
  p_direction text,
  p_kinds text[]
) returns table (
    direction text,
    id uuid,
    edge_id uuid,
    scope text,
    kind text,
    source_id uuid,
    target_id uuid,
    props jsonb,
    valid_from timestamptz,
    valid_from_precision gnomon.time_precision,
    valid_to timestamptz,
    valid_to_precision gnomon.time_precision,
    recorded_from timestamptz,
    recorded_to timestamptz,
    uncertain boolean,
    sentence text,
    neighbour_id uuid,
    neighbour_scope text,
    neighbour_kind text,
    neighbour_version_id uuid,
    neighbour_props jsonb,
    neighbour_valid_from timestamptz,
    neighbour_valid_from_precision gnomon.time_precision,
    neighbour_valid_to timestamptz,
    neighbour_valid_to_precision gnomon.time_precision,
    neighbour_recorded_from timestamptz,
    neighbour_recorded_to timestamptz,
    neighbour_uncertain boolean
  )
  language plpgsql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    if p_direction is null or p_direction not in ('out', 'in', 'both') then
      raise exception using errcode = 'invalid_parameter_value',
        message = 'a traversal follows Edges out, in or both';
    end if;
    -- Each step looks up a row by its key in a lateral subquery with
    -- `offset 0`: the origin's Edges by each endpoint's key, then each
    -- Edge's Version, its Sentence, the neighbour and the neighbour's
    -- Version. A join of the origin to `edge` let the planner, which
    -- estimates one row for every scan under RLS, read every Edge of the
    -- Scope for every Node of it: 14,400 index entries for an account's 4
    -- Edges among 120 (#221, ADR-0010). A Version is also found by
    -- `versioned_id`, which its Node or Edge ID implies, so the probe has a
    -- key on every index of `version`: without it, on tables with no
    -- statistics, each probe read every Version of the Tenant.
    return query
      with origin as (
        select o.tenant_id, o.id from gnomon.node o
        where o.tenant_id = p_tenant_id and o.id = p_node_id
      ), steps as (
        -- An Edge of a symmetric Kind is followed whichever end the Node is,
        -- in the direction asked for, and once, as `out`, for `both`. It
        -- never joins a Node to itself.
        select e.*
        from origin o
        cross join lateral (
          select case when p_direction = 'in' and gnomon.is_symmetric_kind(x.kind)
                      then 'in' else 'out' end as direction,
                 x.tenant_id, x.scope, x.id, x.kind,
                 x.source_id, x.target_id, x.target_id as neighbour
          from gnomon.edge x
          where x.tenant_id = o.tenant_id and x.source_id = o.id
            and (p_direction in ('out', 'both') or gnomon.is_symmetric_kind(x.kind))
          offset 0
        ) e
        union all
        select e.*
        from origin o
        cross join lateral (
          select case when p_direction <> 'in' and gnomon.is_symmetric_kind(x.kind)
                      then 'out' else 'in' end as direction,
                 x.tenant_id, x.scope, x.id, x.kind,
                 x.source_id, x.target_id, x.source_id as neighbour
          from gnomon.edge x
          where x.tenant_id = o.tenant_id and x.target_id = o.id
            and (p_direction in ('in', 'both') or gnomon.is_symmetric_kind(x.kind))
            and not (p_direction = 'both' and x.source_id = x.target_id)
          offset 0
        ) e
      )
      select s.direction, v.id, s.id, s.scope, s.kind, s.source_id, s.target_id, v.props,
             v.valid_from, v.valid_from_precision, v.valid_to, v.valid_to_precision,
             v.recorded_from, v.recorded_to,
             gnomon.uncertain_at(p_valid_at, v.valid_from, v.valid_from_precision),
             st.sentence,
             nb.id, nb.scope, nb.kind, nv.id, nv.props,
             nv.valid_from, nv.valid_from_precision, nv.valid_to, nv.valid_to_precision,
             nv.recorded_from, nv.recorded_to,
             case when nv.id is not null
                  then gnomon.uncertain_at(p_valid_at, nv.valid_from, nv.valid_from_precision) end
      from steps s
      cross join lateral (
        select x.tenant_id, x.scope, x.id, x.kind from gnomon.node x
        where x.tenant_id = s.tenant_id and x.id = s.neighbour
        offset 0
      ) nb
      cross join lateral (
        select x.* from gnomon.version x
        where x.tenant_id = s.tenant_id and x.scope = s.scope and x.edge_id = s.id
          and x.versioned_id = s.id
          and x.valid_from <= p_valid_at and x.valid_to > p_valid_at
          and case
                when p_known_at is null then x.recorded_to = 'infinity'
                else x.recorded_from <= p_known_at and x.recorded_to > p_known_at
              end
        offset 0
      ) v
      left join lateral (
        select x.sentence from gnomon.sentence x
        where x.tenant_id = v.tenant_id and x.scope = v.scope and x.version_id = v.id
        offset 0
      ) st on true
      left join lateral (
        select x.* from gnomon.version x
        where x.tenant_id = nb.tenant_id and x.scope = nb.scope and x.node_id = nb.id
          and x.versioned_id = nb.id
          and x.valid_from <= p_valid_at and x.valid_to > p_valid_at
          and case
                when p_known_at is null then x.recorded_to = 'infinity'
                else x.recorded_from <= p_known_at and x.recorded_to > p_known_at
              end
        limit 1
      ) nv on true
      where p_kinds is null or cardinality(p_kinds) = 0
         or gnomon.kind_lineage(s.tenant_id, s.kind) && p_kinds
      order by s.id, s.direction desc;
  end
  $$;

-- A statement serialises with writes and Erasure on its Node or Edge
-- (ADR-0007).
create function gnomon.statement_check_insert() returns trigger
  language plpgsql security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    if num_nonnulls(new.node_id, new.edge_id) = 1 then
      perform pg_catalog.pg_advisory_xact_lock(
        gnomon.node_lock_key(new.tenant_id, coalesce(new.node_id, new.edge_id)));
    end if;
    return new;
  end
  $$;

create trigger statement_check_insert before insert on gnomon.statement
  for each row when (not gnomon.running_as_eraser())
  execute function gnomon.statement_check_insert();

-- Records on the Contributions `p_contributions` that their `p_side` bound is
-- `p_bound`, borrowed from every Episode that states that instant for the
-- Node or Edge `p_source_id` (ADR-0058): one bound statement for each
-- Episode and Contribution, owned by that Episode. A Contribution of the
-- source counts as stating the instant when its own bound, or the bound
-- statement the merge takes for it, is the instant, on either side, because
-- a Version begins where a Contribution ends as well as where one begins
-- (see `gnomon.state_bound_of`). One of a retracted Episode, or of a
-- Retraction with nothing left to retract, states nothing. An Episode that
-- supplied the instant on two Contributions, or in two precisions, supplies
-- one bound with the finest precision. It refuses a bound that no Episode
-- states. Which bound statements count is the merge's rule: keep it in step
-- with `gnomon.merge_candidates`, `gnomon.contribution_bound` and
-- `gnomon.state_bound_of`.
create function gnomon.borrow_bound(
  p_tenant_id uuid,
  p_scope text,
  p_id uuid,
  p_is_edge boolean,
  p_contributions bigint[],
  p_side text,
  p_bound timestamptz,
  p_rule gnomon.merge_rule,
  p_source_id uuid
) returns void
  language plpgsql volatile security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    t constant timestamptz := transaction_timestamp();
    -- The groups of the source's bound statements that the merge holds, for
    -- Authority or for what would become of their bounds (#576, #577). No
    -- borrowed bound is among them.
    v_held constant uuid[] := (
      select h.for_authority || h.for_bound
      from gnomon.held_bound_groups(p_tenant_id, p_scope, p_source_id, t) h);
    -- The source's Retractions with nothing left to retract, which supply
    -- nothing.
    v_idle constant bigint[] :=
      gnomon.retractions_with_nothing_left(p_tenant_id, p_scope, p_source_id, t);
    n bigint;
  begin
    -- Each look-up of an Episode Retraction and of a Contribution's bound
    -- statements is keyed, so a misjudged row count cannot turn it into a scan
    -- of the Tenant's.
    with counting as (
      select c.* from gnomon.contribution c
      left join lateral (
        select true as retracted from gnomon.episode_retraction r
        where r.tenant_id = c.tenant_id and r.episode_id = c.episode_id
          and r.recorded_at <= t
        offset 0
      ) gone on true
      where c.tenant_id = p_tenant_id and c.scope = p_scope and c.versioned_id = p_source_id
        and c.recorded_at <= t and c.id <> all (p_contributions)
        and gone.retracted is null
        and (c.statement_id is null or c.statement_id <> all (v_idle))
    ), there as (
      select c.id, s.side, c.episode_id, c.episode_reference_time, c.episode_recorded_at,
             case s.side when 'from' then c.valid_from else c.valid_to end as own_at,
             case s.side when 'from' then c.valid_from_precision
                         else c.valid_to_precision end as own_precision
      from counting c
      cross join (values ('from'), ('to')) s(side)
      cross join lateral gnomon.contribution_bound(c.tenant_id, c.id, s.side) e
      where e.bound_at = p_bound
    ), suppliers as (
      select x.episode_id, x.episode_reference_time, x.episode_recorded_at,
             x.own_precision as precision
      from there x where x.own_at = p_bound
      union all
      select b.episode_id, b.episode_reference_time, b.episode_recorded_at, b.bound_precision
      from there x
      cross join lateral (
        select b.episode_id, b.episode_reference_time, b.episode_recorded_at, b.bound_precision
        from gnomon.bound_statement b
        left join lateral (
          select true as retracted from gnomon.episode_retraction r
          where r.tenant_id = b.tenant_id and r.episode_id = b.episode_id
            and r.recorded_at <= t
          offset 0
        ) gone on true
        where b.tenant_id = p_tenant_id and b.contribution_id = x.id and b.side = x.side
          and b.bound_at = p_bound and b.recorded_at <= t
          and b.statement_group <> all (v_held)
          and gone.retracted is null
        offset 0
      ) b
    ), one_each as (
      select s.episode_id, s.episode_reference_time, s.episode_recorded_at,
             max(s.precision) as precision
      from suppliers s group by 1, 2, 3
    )
    insert into gnomon.bound_statement (
      tenant_id, scope, node_id, edge_id, episode_id, contribution_id, side, bound_at,
      bound_precision, episode_reference_time, episode_recorded_at, merge_rule, borrowed
    )
    select p_tenant_id, p_scope,
           case when not p_is_edge then p_id end, case when p_is_edge then p_id end,
           s.episode_id, c.id, p_side, p_bound, s.precision, s.episode_reference_time,
           s.episode_recorded_at, p_rule, true
    from one_each s cross join unnest(p_contributions) c(id)
    order by s.episode_id, c.id;
    get diagnostics n = row_count;
    if n = 0 then
      raise exception using errcode = '9GW01',
        message = format('no Episode states the %s bound %s that the write borrows', p_side, p_bound);
    end if;
  end
  $$;

-- Makes Episode `p_episode_id`, which states the instant `p_at` for the Node
-- or Edge `p_id`, a supplier of each bound already borrowed at that instant
-- there (ADR-0058, #626): one borrowed bound statement for each Contribution
-- and side that has one. Without it, erasing the earlier suppliers would leave
-- the bound unstated although this Episode says it. Every statement of an
-- instant calls it: a write or a Correction for each bound it states, a
-- statement of a bound, also one that changes no bound, and an End of
-- validity. It reads no other Node's or Edge's rows, so a bound borrowed from
-- another Edge gains no supplier from a statement about that Edge.
--
-- The instant is borrowed already where a borrowed bound statement's supplier
-- is not retracted, which is what an Erasure of the supplier would leave. An
-- Episode that is retracted states nothing, and gets none. The new row takes
-- the coarser of `p_precision` and the finest the bound is borrowed in there,
-- so adding a supplier changes no read while the others stand: a finer one
-- would show at once, also where ranked merge holds this Episode's own
-- statement. It adds no row for an Episode that supplies the bound there at
-- that precision or a finer one.
--
-- The caller has admitted the write (`gnomon.admit_write`), which holds the
-- lock and has refused a write a later transaction overtook, so every row
-- here was recorded by the start of this transaction.
create function gnomon.supply_borrowed_bound(
  p_tenant_id uuid,
  p_scope text,
  p_id uuid,
  p_is_edge boolean,
  p_episode_id uuid,
  p_at timestamptz,
  p_precision gnomon.time_precision,
  p_reference_time timestamptz,
  p_recorded_at timestamptz,
  p_rule gnomon.merge_rule
) returns void
  language plpgsql volatile security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    b record;
  begin
    -- Almost every write finds no row here. A loop costs it a query, where an
    -- `insert ... select` starts an insert too and takes longer.
    for b in
      select x.contribution_id, x.side, max(x.bound_precision) as finest,
             max(x.bound_precision) filter (where x.episode_id = p_episode_id) as own
      from (
        select s.tenant_id, s.contribution_id, s.side, s.episode_id, s.bound_precision
        from gnomon.bound_statement s
        where s.tenant_id = p_tenant_id and s.scope = p_scope and s.versioned_id = p_id
          and s.borrowed and s.bound_at = p_at
        offset 0
      ) x
      -- A keyed lookup of the Episode Retraction of either Episode, so a
      -- misjudged row count cannot turn it into a scan of the Tenant's.
      left join lateral (
        select true as retracted from gnomon.episode_retraction r
        where r.tenant_id = x.tenant_id and r.episode_id in (x.episode_id, p_episode_id)
        limit 1
      ) gone on true
      where gone.retracted is null
      group by x.contribution_id, x.side
      order by x.contribution_id, x.side
    loop
      if coalesce(b.own, 'unknown') < least(p_precision, b.finest) then
        insert into gnomon.bound_statement (
          tenant_id, scope, node_id, edge_id, episode_id, contribution_id, side, bound_at,
          bound_precision, episode_reference_time, episode_recorded_at, merge_rule, borrowed
        ) values (
          p_tenant_id, p_scope, case when not p_is_edge then p_id end,
          case when p_is_edge then p_id end, p_episode_id, b.contribution_id, b.side, p_at,
          least(p_precision, b.finest), p_reference_time, p_recorded_at, p_rule, true
        );
      end if;
    end loop;
  end
  $$;

-- Writes a patch of property values for a Node or an Edge, and records it as a
-- Correction when `p_kind` is 'correction': a statement row, and the
-- Contributions name it. A Correction needs a current Version over the Valid
-- time it states and borrows, because it replaces what that Version said.
-- `write_patch` is this function with no kind.
create function gnomon.write_patch_as(
  p_tenant_id uuid,
  p_id uuid,
  p_is_edge boolean,
  p_episode_id uuid,
  p_valid_from timestamptz,
  p_valid_from_precision text,
  p_valid_to timestamptz,
  p_valid_to_precision text,
  p_values jsonb,
  p_places jsonb,
  p_kind text,
  -- {"from": {"version": id, "side": "from"|"to"}, "to": {...}}: the bounds
  -- the write takes from a current Version of the Scope instead of stating
  -- them (ADR-0058). Null for a write that borrows none. Only
  -- `gnomon.write_edge_borrowing` and `gnomon.correct_edge_borrowing` pass
  -- one. A side the write states is its own and is not borrowed, but for a
  -- Correction, which borrows a narrower bound than the one it states and
  -- keeps both.
  p_borrow jsonb default null
) returns table (status text, recorded_at timestamptz, versions uuid[])
  language plpgsql volatile security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    v_of constant text := case when p_is_edge then 'Edge' else 'Node' end;
    v_values jsonb := p_values;
    vfp gnomon.time_precision;
    vtp gnomon.time_precision;
    vf timestamptz;
    vt timestamptz;
    v_scope text;
    v_reference_time timestamptz;
    v_recorded_at timestamptz;
    -- The Kind's rule, read once by `gnomon.admit_write` and recorded on every
    -- Contribution this call stores (ADR-0055).
    v_rule gnomon.merge_rule;
    v_statement bigint;
    step record;
    v_new bigint[];
    v_from_at timestamptz;
    v_to_at timestamptz;
    v_from_source uuid;
    v_to_source uuid;
  begin
    if p_episode_id is null then
      raise exception using errcode = '9GW01',
        message = 'every write cites an Episode';
    end if;
    if p_valid_from in ('-infinity', 'infinity') or p_valid_to in ('-infinity', 'infinity') then
      raise exception using errcode = '9GW01',
        message = 'a stated Valid-time bound is an instant; leave an unknown bound null';
    end if;
    if (p_valid_from is null and p_valid_from_precision is distinct from 'unknown'
          and p_valid_from_precision is not null)
      or (p_valid_to is null and p_valid_to_precision is distinct from 'unknown'
          and p_valid_to_precision is not null)
      or p_valid_from is not null and p_valid_from_precision = 'unknown'
      or p_valid_to is not null and p_valid_to_precision = 'unknown'
    then
      raise exception using errcode = '9GW01',
        message = 'a stated bound has a precision of year, month, day or instant, and an unknown bound has none';
    end if;
    if p_valid_from_precision is not null
      and p_valid_from_precision not in ('unknown', 'year', 'month', 'day', 'instant')
      or p_valid_to_precision is not null
      and p_valid_to_precision not in ('unknown', 'year', 'month', 'day', 'instant')
    then
      raise exception using errcode = '9GW01',
        message = 'a precision is year, month, day or instant';
    end if;
    vfp := coalesce(p_valid_from_precision, case when p_valid_from is null then 'unknown' else 'instant' end)
      ::gnomon.time_precision;
    vtp := coalesce(p_valid_to_precision, case when p_valid_to is null then 'unknown' else 'instant' end)
      ::gnomon.time_precision;
    vf := coalesce(gnomon.period_start(p_valid_from, vfp), '-infinity');
    vt := coalesce(gnomon.period_start(p_valid_to, vtp), 'infinity');
    if vf >= vt then
      raise exception using errcode = '9GW01',
        message = format('the Valid time [%s, %s) is empty', vf, vt);
    end if;
    if p_is_edge then
      v_values := coalesce(v_values, '{}');
      if jsonb_typeof(v_values) <> 'object' then
        raise exception using errcode = '9GW01',
          message = 'a write states its values as {property: value}';
      end if;
      -- A Correction may state a JSON null for `holds`: the Edge never held
      -- over the Valid time. No other write names it.
      if exists (
        select from gnomon.edge_builtin_rules() b
        where v_values ? b.property
          and not (coalesce(p_kind, '') = 'correction' and v_values -> b.property = 'null'::jsonb)
      ) then
        raise exception using errcode = '9GW01',
          message = '"holds" is built in: every write to an Edge states that the Edge holds over its Valid time';
      end if;
    elsif jsonb_typeof(v_values) is distinct from 'object' or v_values = '{}' then
      raise exception using errcode = '9GW01',
        message = 'a write states a value for at least one property';
    end if;
    if p_places is not null and (
      jsonb_typeof(p_places) <> 'object'
      or exists (
        select from jsonb_each(p_places) p
        where jsonb_typeof(p.value) <> 'string' or not v_values ? p.key
      )
    ) then
      raise exception using errcode = '9GW01',
        message = 'places are {property: place}, a string for a property the write states';
    end if;

    select a.scope, a.episode_reference_time, a.episode_recorded_at, a.merge_rule
      into v_scope, v_reference_time, v_recorded_at, v_rule
      from gnomon.admit_write(p_tenant_id, p_id, p_is_edge, p_episode_id) a;

    -- The Episode states each bound the write gives, so it supplies what is
    -- already borrowed there (ADR-0058). A side the write borrows is not
    -- stated.
    if vf <> '-infinity' then
      perform gnomon.supply_borrowed_bound(
        p_tenant_id, v_scope, p_id, p_is_edge, p_episode_id, vf, vfp,
        v_reference_time, v_recorded_at, v_rule);
    end if;
    if vt <> 'infinity' then
      perform gnomon.supply_borrowed_bound(
        p_tenant_id, v_scope, p_id, p_is_edge, p_episode_id, vt, vtp,
        v_reference_time, v_recorded_at, v_rule);
    end if;

    -- The bounds to borrow, read before the write changes anything. Each
    -- names a side of a current Version of the Scope, which may be one of
    -- another Node or Edge.
    if p_borrow is not null then
      if jsonb_typeof(p_borrow) <> 'object' or p_borrow = '{}'
        or exists (select from jsonb_each(p_borrow) b where b.key not in ('from', 'to'))
        or exists (
          select from jsonb_each(p_borrow) b
          where coalesce(b.value ->> 'side', '') not in ('from', 'to')
            or coalesce(b.value ->> 'version', '')
               !~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
        )
      then
        raise exception using errcode = '9GW01',
          message = 'a borrowed bound is {"from" or "to": {"version": id, "side": "from" or "to"}}';
      end if;
      -- A Version of another Node or Edge is read under that one's lock, and
      -- the write is refused as a write to it would be when another transaction
      -- wrote it since this one started (`gnomon.refuse_overtaken_write`): the
      -- suppliers are judged by what this transaction can count, so without
      -- the refusal the call would refuse an overtaken write as invalid, or
      -- name an Episode retracted since (#266). Holding the lock, a Retract
      -- Episode or an Erasure of a supplier waits for this write, and then
      -- finds what it borrowed. A Version that was current before the wait and
      -- is not after it is one an Erasure deleted or closed meanwhile, which
      -- that refusal does not see. The caller names the Version, so the Scope
      -- is checked here: it cannot wait on the lock of another Scope's Node.
      for step in
        select source.versioned_id as id, source.edge_id is not null as is_edge,
               array_agg(source.id) filter (where source.recorded_to = 'infinity')
                 as current_versions
        from gnomon.version source
        where source.tenant_id = p_tenant_id and source.scope = v_scope
          and source.versioned_id <> p_id
          and source.id in ((p_borrow -> 'from' ->> 'version')::uuid,
                            (p_borrow -> 'to' ->> 'version')::uuid)
        group by 1, 2
        order by 1
      loop
        perform pg_catalog.pg_advisory_xact_lock(gnomon.node_lock_key(p_tenant_id, step.id));
        perform gnomon.refuse_overtaken_write(p_tenant_id, v_scope, step.id, step.is_edge);
        if (select count(*) from gnomon.version source
            where source.tenant_id = p_tenant_id and source.id = any (step.current_versions)
              and source.recorded_to = 'infinity') < cardinality(step.current_versions)
        then
          raise exception using errcode = 'serialization_failure',
            message = format('an Erasure replaced a Version of %s %s first; retry the write',
                             case when step.is_edge then 'Edge' else 'Node' end, step.id);
        end if;
      end loop;
      select case p_borrow -> 'from' ->> 'side' when 'from' then source.valid_from
                                              else source.valid_to end,
             source.versioned_id
        into v_from_at, v_from_source
        from gnomon.version source
        where source.tenant_id = p_tenant_id and source.scope = v_scope
          and source.id = (p_borrow -> 'from' ->> 'version')::uuid
          and source.recorded_to = 'infinity';
      select case p_borrow -> 'to' ->> 'side' when 'from' then source.valid_from
                                              else source.valid_to end,
             source.versioned_id
        into v_to_at, v_to_source
        from gnomon.version source
        where source.tenant_id = p_tenant_id and source.scope = v_scope
          and source.id = (p_borrow -> 'to' ->> 'version')::uuid
          and source.recorded_to = 'infinity';
      if (p_borrow ? 'from' and v_from_source is null) or (p_borrow ? 'to' and v_to_source is null)
      then
        raise exception using errcode = '9GW01',
          message = 'a borrowed bound names a side of a current Version of the Scope';
      end if;
      -- The instant a side takes, if it takes one: a Version's unknown bound
      -- leaves nothing to borrow, whichever side takes it, so an end taken
      -- from an unknown start is unknown. The bound statement insert check
      -- refuses the borrowed bounds, with the bounds the write states, that
      -- leave an empty Valid time.
      --
      -- A side the write states is its own and is not borrowed (#628). A
      -- Correction is the one exception (#624): it may state a wider bound
      -- than the Version it was clipped to has. It then stores what it
      -- states and borrows the narrower bound too, which applies on top while
      -- a supplier stands, because a bound statement beats the bound its
      -- Contribution stores. Once every supplier is gone the Correction
      -- covers what its Episode stated, and not all time. A bound it states
      -- at or inside the Version's is its own, and it borrows none there.
      if v_from_at in ('-infinity', 'infinity')
        or p_valid_from is not null and (p_kind is distinct from 'correction' or v_from_at <= vf)
      then
        v_from_at := null;
      end if;
      if v_to_at in ('-infinity', 'infinity')
        or p_valid_to is not null and (p_kind is distinct from 'correction' or v_to_at >= vt)
      then
        v_to_at := null;
      end if;
    end if;

    if p_kind = 'correction' then
      -- The Correction replaces what the Edge holds over the Valid time the
      -- write ends up with, which includes the instants it borrows. The
      -- statement row below stores only the bounds the Episode stated, so a
      -- borrowed side holds the wider bound it stated there, or is open.
      if not exists (
        select from gnomon.version x
        where x.tenant_id = p_tenant_id and x.scope = v_scope and x.versioned_id = p_id
          and x.recorded_to = 'infinity'
          and x.valid_from < coalesce(v_to_at, vt) and x.valid_to > coalesce(v_from_at, vf)
      ) then
        raise exception using errcode = '9GW01',
          message = format('%s %s has no current Version over [%s, %s) to correct', v_of, p_id,
            coalesce(v_from_at, vf), coalesce(v_to_at, vt));
      end if;
      insert into gnomon.statement (
        tenant_id, scope, node_id, edge_id, episode_id, kind,
        valid_from, valid_from_precision, valid_to, valid_to_precision,
        episode_reference_time, episode_recorded_at
      ) values (
        p_tenant_id, v_scope, case when not p_is_edge then p_id end,
        case when p_is_edge then p_id end, p_episode_id, 'correction',
        vf, vfp, vt, vtp, v_reference_time, v_recorded_at
      ) returning id into v_statement;
    end if;

    -- In property order, so the first refused value is the same on every
    -- host.
    with inserted as (
      insert into gnomon.contribution (
        tenant_id, scope, node_id, edge_id, episode_id, property, value, place,
        valid_from, valid_from_precision, valid_to, valid_to_precision,
        episode_reference_time, episode_recorded_at, statement_id, merge_rule
      )
      select p_tenant_id, v_scope,
             case when not p_is_edge then p_id end, case when p_is_edge then p_id end,
             p_episode_id, x.key, x.value, p_places ->> x.key,
             vf, vfp, vt, vtp, v_reference_time, v_recorded_at, v_statement, v_rule
      from (
        select e.key, e.value from jsonb_each(v_values) e
        union all
        select b.property, 'true'::jsonb from gnomon.edge_builtin_rules() b
          where p_is_edge and not v_values ? b.property
      ) x
      order by x.key
      returning id
    )
    select array_agg(i.id) into v_new from inserted i;

    -- The Contributions do not hold the instant a side borrows. They are open
    -- there, or hold the wider bound a Correction states. The bound
    -- statements of the Episodes that stated the instant give it, and the
    -- recompute covers the Valid time they leave.
    if v_from_at is not null then
      perform gnomon.borrow_bound(
        p_tenant_id, v_scope, p_id, p_is_edge, v_new, 'from', v_from_at, v_rule, v_from_source);
      vf := v_from_at;
    end if;
    if v_to_at is not null then
      perform gnomon.borrow_bound(
        p_tenant_id, v_scope, p_id, p_is_edge, v_new, 'to', v_to_at, v_rule, v_to_source);
      vt := v_to_at;
    end if;

    select * into step from gnomon.recompute_versions(p_tenant_id, p_id, p_is_edge, vf, vt);
    status := case when step.changed then 'written' else 'unchanged' end;
    recorded_at := transaction_timestamp();
    versions := step.opened;
    return next;
  end
  $$;

create function gnomon.write_patch(
  p_tenant_id uuid,
  p_id uuid,
  p_is_edge boolean,
  p_episode_id uuid,
  p_valid_from timestamptz,
  p_valid_from_precision text,
  p_valid_to timestamptz,
  p_valid_to_precision text,
  p_values jsonb,
  p_places jsonb
) returns table (status text, recorded_at timestamptz, versions uuid[])
  language sql volatile security invoker set search_path = pg_catalog, pg_temp
  as $$
    select w.status, w.recorded_at, w.versions
    from gnomon.write_patch_as(
      p_tenant_id, p_id, p_is_edge, p_episode_id, p_valid_from, p_valid_from_precision,
      p_valid_to, p_valid_to_precision, p_values, p_places, null) w
  $$;

-- Writes a patch of property values for an Edge, citing one Episode, over
-- one Valid time, and records that the Edge holds then. `p_values` may be
-- null or empty. The rest is as `gnomon.write_node`.
create function gnomon.write_edge(
  p_tenant_id uuid,
  p_edge_id uuid,
  p_episode_id uuid,
  p_valid_from timestamptz,
  p_valid_from_precision text,
  p_valid_to timestamptz,
  p_valid_to_precision text,
  p_values jsonb,
  p_places jsonb
) returns table (status text, recorded_at timestamptz, versions uuid[])
  language sql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
    select gnomon.require_read_committed();
    select w.status, w.recorded_at, w.versions
    from gnomon.write_patch(
      p_tenant_id, p_edge_id, true, p_episode_id, p_valid_from, p_valid_from_precision,
      p_valid_to, p_valid_to_precision, p_values, p_places) w
  $$;

-- Writes a patch of property values for an Edge, as `gnomon.write_edge` does,
-- and takes the bounds `p_borrow` names from the Episodes that stated them
-- (ADR-0058). `p_borrow` is {"from": B, "to": B}, with at least one of them,
-- where B is {"version": id, "side": "from" or "to"}: the bound of that side
-- of a current Version of the Edge's Scope becomes the Edge's start or end.
-- The Store works out which Episodes stated the instant, and records one
-- borrowed bound for each, so erasing or retracting every one of them leaves
-- the bound unstated. A side the patch states itself is its own, stored on
-- the write's Contributions, and is not borrowed. A Version side that is
-- unknown leaves nothing to borrow, whichever side takes it. It refuses a side
-- that is neither "from" nor "to", a Version that is not a current Version of
-- the Scope, a bound that no Episode states and a Valid time that is empty. A
-- Version of another Edge or Node is read under that one's lock, and the call
-- fails with a serialization failure, to run again, when a later transaction
-- wrote that one first.
create function gnomon.write_edge_borrowing(
  p_tenant_id uuid,
  p_edge_id uuid,
  p_episode_id uuid,
  p_valid_from timestamptz,
  p_valid_from_precision text,
  p_valid_to timestamptz,
  p_valid_to_precision text,
  p_values jsonb,
  p_places jsonb,
  p_borrow jsonb
) returns table (status text, recorded_at timestamptz, versions uuid[])
  language sql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
    select gnomon.require_read_committed();
    select w.status, w.recorded_at, w.versions
    from gnomon.write_patch_as(
      p_tenant_id, p_edge_id, true, p_episode_id, p_valid_from, p_valid_from_precision,
      p_valid_to, p_valid_to_precision, p_values, p_places, null,
      coalesce(p_borrow, 'null'::jsonb)) w
  $$;

-- Writes a patch of property values for a Node.
create function gnomon.write_node(
  p_tenant_id uuid,
  p_node_id uuid,
  p_episode_id uuid,
  p_valid_from timestamptz,
  p_valid_from_precision text,
  p_valid_to timestamptz,
  p_valid_to_precision text,
  p_values jsonb,
  p_places jsonb
) returns table (status text, recorded_at timestamptz, versions uuid[])
  language sql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
    select gnomon.require_read_committed();
    select w.status, w.recorded_at, w.versions
    from gnomon.write_patch(
      p_tenant_id, p_node_id, false, p_episode_id, p_valid_from, p_valid_from_precision,
      p_valid_to, p_valid_to_precision, p_values, p_places) w
  $$;

-- Records a Correction of a Node: as `gnomon.write_node`, and the Node must
-- have a current Version over the Valid time.
create function gnomon.correct_node(
  p_tenant_id uuid,
  p_node_id uuid,
  p_episode_id uuid,
  p_valid_from timestamptz,
  p_valid_from_precision text,
  p_valid_to timestamptz,
  p_valid_to_precision text,
  p_values jsonb,
  p_places jsonb
) returns table (status text, recorded_at timestamptz, versions uuid[])
  language sql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
    select gnomon.require_read_committed();
    select w.status, w.recorded_at, w.versions
    from gnomon.write_patch_as(
      p_tenant_id, p_node_id, false, p_episode_id, p_valid_from, p_valid_from_precision,
      p_valid_to, p_valid_to_precision, p_values, p_places, 'correction') w
  $$;

-- Records a Correction of an Edge, as `gnomon.write_edge` does for a write.
create function gnomon.correct_edge(
  p_tenant_id uuid,
  p_edge_id uuid,
  p_episode_id uuid,
  p_valid_from timestamptz,
  p_valid_from_precision text,
  p_valid_to timestamptz,
  p_valid_to_precision text,
  p_values jsonb,
  p_places jsonb
) returns table (status text, recorded_at timestamptz, versions uuid[])
  language sql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
    select gnomon.require_read_committed();
    select w.status, w.recorded_at, w.versions
    from gnomon.write_patch_as(
      p_tenant_id, p_edge_id, true, p_episode_id, p_valid_from, p_valid_from_precision,
      p_valid_to, p_valid_to_precision, p_values, p_places, 'correction') w
  $$;

-- Records a Correction of an Edge, as `gnomon.correct_edge` does, and takes
-- the bounds `p_borrow` names from the Episodes that stated them, as
-- `gnomon.write_edge_borrowing` does (ADR-0058, #624), with one difference. A
-- side the call states wider than the bound it names is stored as stated, and
-- the named bound is borrowed too and applies on top while an Episode that
-- stated it remains. So the Correction's statement row and Contributions store
-- the bounds the call states and no others, and once every supplier is gone
-- the Correction covers those, and is open on a side the call left unstated.
-- The Edge must have a current Version over the Valid time the borrowed
-- instants give.
create function gnomon.correct_edge_borrowing(
  p_tenant_id uuid,
  p_edge_id uuid,
  p_episode_id uuid,
  p_valid_from timestamptz,
  p_valid_from_precision text,
  p_valid_to timestamptz,
  p_valid_to_precision text,
  p_values jsonb,
  p_places jsonb,
  p_borrow jsonb
) returns table (status text, recorded_at timestamptz, versions uuid[])
  language sql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
    select gnomon.require_read_committed();
    select w.status, w.recorded_at, w.versions
    from gnomon.write_patch_as(
      p_tenant_id, p_edge_id, true, p_episode_id, p_valid_from, p_valid_from_precision,
      p_valid_to, p_valid_to_precision, p_values, p_places, 'correction',
      coalesce(p_borrow, 'null'::jsonb)) w
  $$;

-- Lists the statements about a Node or an Edge, in the order they were
-- recorded, with the Episode that made each. A statement that lost on
-- Authority is listed too: it is held. So is a Retraction with nothing left
-- to retract after Retract Episode, until an Erasure deletes it. One whose
-- Version an Erasure deleted names no Version (see 0005). A statement lists
-- the bounds its Episode stated, and each one it borrowed (ADR-0058) while an
-- Episode that supplied it remains: an End of validity borrows its end, a
-- Retraction both its bounds, and a Correction may borrow either. A borrowed
-- bound is shown in place of a wider one the Correction's Episode stated on
-- that side. A retracted supplier's borrowed bound is left out, and an
-- Erasure has deleted an erased one's. Where several suppliers state the
-- instant in different precisions it shows the finest, as the merge reads it.
create function gnomon.list_statements(p_tenant_id uuid, p_id uuid)
  returns table (
    kind text,
    episode_id uuid,
    version_id uuid,
    valid_from timestamptz,
    valid_from_precision gnomon.time_precision,
    valid_to timestamptz,
    valid_to_precision gnomon.time_precision,
    recorded_at timestamptz
  )
  language sql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
    select s.kind, s.episode_id, s.version_id,
           coalesce(f.bound_at, s.valid_from), coalesce(f.bound_precision, s.valid_from_precision),
           coalesce(u.bound_at, s.valid_to), coalesce(u.bound_precision, s.valid_to_precision),
           s.recorded_at
    from gnomon.statement s
    left join lateral (
      -- A keyed lookup of the statement's Contributions, their bound
      -- statements and the Episode Retractions of their Episodes, for each
      -- side. `query_plans.rs` covers it.
      select b.bound_at, b.bound_precision
      from gnomon.contribution c
      cross join lateral (
        select b.bound_at, b.bound_precision
        from gnomon.bound_statement b
        left join lateral (
          select true as retracted from gnomon.episode_retraction r
          where r.tenant_id = b.tenant_id and r.episode_id = b.episode_id
          offset 0
        ) gone on true
        where b.tenant_id = c.tenant_id and b.contribution_id = c.id
          and b.side = 'from' and b.borrowed
          and gone.retracted is null
        offset 0
      ) b
      where c.tenant_id = s.tenant_id and c.statement_id = s.id
      -- `time_precision` is declared from coarsest to finest.
      order by b.bound_precision desc
      limit 1
    ) f on true
    left join lateral (
      select b.bound_at, b.bound_precision
      from gnomon.contribution c
      cross join lateral (
        select b.bound_at, b.bound_precision
        from gnomon.bound_statement b
        left join lateral (
          select true as retracted from gnomon.episode_retraction r
          where r.tenant_id = b.tenant_id and r.episode_id = b.episode_id
          offset 0
        ) gone on true
        where b.tenant_id = c.tenant_id and b.contribution_id = c.id
          and b.side = 'to' and b.borrowed
          and gone.retracted is null
        offset 0
      ) b
      where c.tenant_id = s.tenant_id and c.statement_id = s.id
      order by b.bound_precision desc
      limit 1
    ) u on true
    where s.tenant_id = p_tenant_id and s.versioned_id = p_id
    order by s.id
  $$;

-- The marker's Scope is its Episode's, and the caller names only the Episode.
-- The Episode must be visible to the caller.
create function gnomon.episode_retraction_check_insert() returns trigger
  language plpgsql security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    select e.scope into new.scope
      from gnomon.episode e where e.tenant_id = new.tenant_id and e.id = new.episode_id;
    if not found then
      raise exception using errcode = '9GW01',
        message = format('Episode %s is not visible to the caller', new.episode_id);
    end if;
    return new;
  end
  $$;

create trigger episode_retraction_check_insert before insert on gnomon.episode_retraction
  for each row execute function gnomon.episode_retraction_check_insert();

-- Nothing is derived from an Episode that is not evidence, such as an agent's
-- reply: no Contribution, statement, bound statement or Citation, of a
-- Version, a Summary or a Community, names one (ADR-0034). The mark never
-- changes, so the row's insert is the time to judge it, under the claims that
-- insert it, and not at commit. Erasure's replay is let past, as it is past
-- the other checks of a write (ADR-0009).
create function gnomon.write_of_non_evidence_check() returns trigger
  language plpgsql security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    if exists (
      select from gnomon.episode e
      where e.tenant_id = new.tenant_id and e.id = new.episode_id and not e.evidence
    ) then
      raise exception using errcode = '9GW01',
        message = format('Episode %s is not evidence, and no Contribution, statement, '
          'bound statement or Citation is made of it', new.episode_id);
    end if;
    return new;
  end
  $$;

create trigger statement_of_non_evidence before insert on gnomon.statement
  for each row when (not gnomon.running_as_eraser())
  execute function gnomon.write_of_non_evidence_check();

create trigger contribution_of_non_evidence before insert on gnomon.contribution
  for each row when (not gnomon.running_as_eraser())
  execute function gnomon.write_of_non_evidence_check();

create trigger bound_statement_of_non_evidence before insert on gnomon.bound_statement
  for each row when (not gnomon.running_as_eraser())
  execute function gnomon.write_of_non_evidence_check();

create trigger citation_of_non_evidence before insert on gnomon.citation
  for each row when (not gnomon.running_as_eraser())
  execute function gnomon.write_of_non_evidence_check();

create trigger summary_citation_of_non_evidence before insert on gnomon.summary_citation
  for each row when (not gnomon.running_as_eraser())
  execute function gnomon.write_of_non_evidence_check();

create trigger community_citation_of_non_evidence before insert on gnomon.community_citation
  for each row when (not gnomon.running_as_eraser())
  execute function gnomon.write_of_non_evidence_check();

-- A retracted Episode takes no new rows (ADR-0028, #258). At commit, a
-- transaction is refused if it inserted a Contribution, statement, bound
-- statement or Citation, of a Version, a Summary or a Community, that names
-- an Episode retracted by then: by another transaction that committed while it ran,
-- such as a Retract Episode during the Pipeline's graph stage, or by this
-- transaction itself, before or after the row. Run at commit and at READ
-- COMMITTED (ADR-0026), its look-up reads the `episode_retraction` row of
-- either. It takes no lock, and asks no more than that look-up by primary
-- key. Erasure's replay is let past, as it is past the other checks of a
-- write (ADR-0009). It is inline because it runs at commit as whoever
-- commits, and callers execute only the Store's functions. A caller can run
-- it at the insert instead, with `set constraints`, before a later Retract
-- Episode of the same transaction:
-- `gnomon.retraction_of_written_episode_check` refuses that one.
create function gnomon.write_of_retracted_episode_check() returns trigger
  language plpgsql security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    if exists (
      select from gnomon.episode_retraction r
      where r.tenant_id = new.tenant_id and r.episode_id = new.episode_id
    ) then
      raise exception using errcode = '9GW01',
        message = format('Episode %s is retracted, and a retracted Episode takes no new '
          'Contribution, statement, bound statement or Citation', new.episode_id);
    end if;
    return null;
  end
  $$;

create constraint trigger statement_of_retracted_episode
  after insert on gnomon.statement
  deferrable initially deferred
  for each row when (not gnomon.running_as_eraser())
  execute function gnomon.write_of_retracted_episode_check();

create constraint trigger contribution_of_retracted_episode
  after insert on gnomon.contribution
  deferrable initially deferred
  for each row when (not gnomon.running_as_eraser())
  execute function gnomon.write_of_retracted_episode_check();

create constraint trigger bound_statement_of_retracted_episode
  after insert on gnomon.bound_statement
  deferrable initially deferred
  for each row when (not gnomon.running_as_eraser())
  execute function gnomon.write_of_retracted_episode_check();

create constraint trigger citation_of_retracted_episode
  after insert on gnomon.citation
  deferrable initially deferred
  for each row when (not gnomon.running_as_eraser())
  execute function gnomon.write_of_retracted_episode_check();

create constraint trigger summary_citation_of_retracted_episode
  after insert on gnomon.summary_citation
  deferrable initially deferred
  for each row when (not gnomon.running_as_eraser())
  execute function gnomon.write_of_retracted_episode_check();

create constraint trigger community_citation_of_retracted_episode
  after insert on gnomon.community_citation
  deferrable initially deferred
  for each row when (not gnomon.running_as_eraser())
  execute function gnomon.write_of_retracted_episode_check();

-- The other half of the check above, from the Episode Retraction's side
-- (ADR-0028, #695): a transaction is refused if it retracts an Episode and
-- holds a row it wrote that names it. `set constraints` can bring the check
-- of the row forward to its insert, where no retraction exists yet. It can
-- only bring this one forward to the retraction's insert, which every such
-- row precedes, and a row written after it finds the retraction. A row is
-- this transaction's by its Recorded time, its transaction mark, or both, as
-- ADR-0009's delete policies tell it, so a row Erasure replayed, which keeps
-- neither, is not one.
create function gnomon.retraction_of_written_episode_check() returns trigger
  language plpgsql security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    t constant timestamptz := transaction_timestamp();
    me constant xid8 := pg_current_xact_id();
  begin
    if exists (
      select from gnomon.contribution x
      where x.tenant_id = new.tenant_id and x.episode_id = new.episode_id
        and x.recorded_at = t
    ) or exists (
      select from gnomon.statement x
      where x.tenant_id = new.tenant_id and x.episode_id = new.episode_id
        and x.recorded_at = t
    ) or exists (
      select from gnomon.bound_statement x
      where x.tenant_id = new.tenant_id and x.episode_id = new.episode_id
        and x.recorded_at = t
    ) or exists (
      select from gnomon.citation x
      where x.tenant_id = new.tenant_id and x.episode_id = new.episode_id
        and x.recorded_at = t and x.written_in = me
    ) or exists (
      select from gnomon.summary_citation x
      join gnomon.summary s on s.tenant_id = x.tenant_id and s.id = x.summary_id
      where x.tenant_id = new.tenant_id and x.episode_id = new.episode_id
        and x.written_in = me and s.recorded_from = t
    ) or exists (
      select from gnomon.community_citation x
      join gnomon.community c on c.tenant_id = x.tenant_id and c.id = x.community_id
      where x.tenant_id = new.tenant_id and x.episode_id = new.episode_id
        and x.written_in = me and c.recorded_from = t
    ) then
      raise exception using errcode = '9GW01',
        message = format('Episode %s is retracted, and a retracted Episode takes no new '
          'Contribution, statement, bound statement or Citation', new.episode_id);
    end if;
    return null;
  end
  $$;

create constraint trigger retraction_of_written_episode
  after insert on gnomon.episode_retraction
  deferrable initially deferred
  for each row execute function gnomon.retraction_of_written_episode_check();

-- A Citation the merge gives a candidate Version: the property, the Episode
-- and the place, whether the step recorded the Contribution, and the
-- Episode's Reference time and Recorded time, which the Citation's foreign
-- key to the Episode names.
create type gnomon.merge_citation as (
  property text,
  episode_id uuid,
  place text,
  fresh boolean,
  episode_reference_time timestamptz,
  episode_recorded_at timestamptz
);

-- A Version the merge computes over its window, with its Citations.
create type gnomon.merge_candidate as (
  valid_from timestamptz,
  valid_from_precision gnomon.time_precision,
  valid_to timestamptz,
  valid_to_precision gnomon.time_precision,
  props jsonb,
  citations gnomon.merge_citation[]
);

-- An End of validity or a Retraction. Each stores only what its own Episode
-- stated, and borrows the rest from the Episodes that stated it, one borrowed
-- bound for each, owned by that Episode (ADR-0058). An End of validity states
-- its instant: it ends the Version that holds across it from then, and
-- borrows the end of that Version. A Retraction states no bound: it borrows
-- both bounds of the Version it names. Erasing or retracting every supplier
-- of a bound leaves the statement unbounded on that side, where it covers all
-- earlier or later time.
create function gnomon.write_ending(
  p_tenant_id uuid,
  p_id uuid,
  p_is_edge boolean,
  p_episode_id uuid,
  p_kind text,
  p_version_id uuid,
  p_at timestamptz,
  p_precision text
) returns table (status text, recorded_at timestamptz, versions uuid[])
  language plpgsql volatile security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    v_of constant text := case when p_is_edge then 'Edge' else 'Node' end;
    v_precision gnomon.time_precision;
    v_at timestamptz;
    v_scope text;
    v_reference_time timestamptz;
    v_recorded_at timestamptz;
    -- The Kind's rule, read once by `gnomon.admit_write` and recorded on every
    -- Contribution this call stores (ADR-0055).
    v_rule gnomon.merge_rule;
    v gnomon.version;
    -- The start the statement states: an End of validity's instant, and none
    -- for a Retraction. Neither states an end.
    sf timestamptz;
    sfp gnomon.time_precision;
    v_statement bigint;
    -- The Version a Retraction names as the merge computes it, with every
    -- Episode it should cite.
    v_supported gnomon.merge_candidate[];
    v_new bigint[];
    step record;
  begin
    if p_episode_id is null then
      raise exception using errcode = '9GW01',
        message = 'every statement cites an Episode';
    end if;
    if p_kind = 'end_of_validity' then
      if p_at is null or p_at in ('-infinity', 'infinity')
        or p_precision is null or p_precision not in ('year', 'month', 'day', 'instant')
      then
        raise exception using errcode = '9GW01',
          message = 'an End of validity gives an instant and a precision of year, month, day or instant';
      end if;
      v_precision := p_precision::gnomon.time_precision;
      v_at := gnomon.period_start(p_at, v_precision);
    elsif p_version_id is null then
      raise exception using errcode = '9GW01',
        message = 'a Retraction names the Version it retracts';
    end if;

    select a.scope, a.episode_reference_time, a.episode_recorded_at, a.merge_rule
      into v_scope, v_reference_time, v_recorded_at, v_rule
      from gnomon.admit_write(p_tenant_id, p_id, p_is_edge, p_episode_id) a;

    if p_kind = 'retraction' then
      select * into v from gnomon.version x
        where x.tenant_id = p_tenant_id and x.scope = v_scope and x.versioned_id = p_id
          and x.id = p_version_id and x.recorded_to = 'infinity';
      if not found then
        raise exception using errcode = '9GW01',
          message = format('Version %s is not a current Version of %s %s', p_version_id, v_of, p_id);
      end if;
      sf := '-infinity';
      sfp := 'unknown';
    else
      select * into v from gnomon.version x
        where x.tenant_id = p_tenant_id and x.scope = v_scope and x.versioned_id = p_id
          and x.recorded_to = 'infinity' and x.valid_from < v_at and x.valid_to > v_at;
      if not found then
        raise exception using errcode = '9GW01',
          message = format('%s %s has no current Version that holds across %s; '
            'a Retraction states that a Version never held', v_of, p_id, v_at);
      end if;
      sf := v_at;
      sfp := v_precision;
    end if;

    insert into gnomon.statement (
      tenant_id, scope, node_id, edge_id, episode_id, kind, version_id,
      valid_from, valid_from_precision, valid_to, valid_to_precision,
      episode_reference_time, episode_recorded_at
    ) values (
      p_tenant_id, v_scope, case when not p_is_edge then p_id end,
      case when p_is_edge then p_id end, p_episode_id, p_kind, v.id,
      sf, sfp, 'infinity', 'unknown', v_reference_time, v_recorded_at
    ) returning id into v_statement;

    -- A Retraction records every Episode behind the Version it retracts, under
    -- the lock above and before its own nulls are stored, so an Erasure can
    -- tell when the last of them is gone, after a replay has deleted the
    -- Version (see 0005, #346). They are the Episodes the Version cites and
    -- those it should cite (ADR-0007): each with a Contribution in effect over
    -- part of it that states a value it holds. A Version kept current can lack
    -- the Citation of one of those (#587), and without it the Retraction would
    -- count for nothing while an Episode that states the value stands. The
    -- compute step runs in an assignment of its own, as in
    -- `gnomon.merge_versions` (#583).
    if p_kind = 'retraction' then
      v_supported := gnomon.merge_candidates(
        p_tenant_id, v_scope, p_id, p_is_edge, v.valid_from, v.valid_to,
        transaction_timestamp());
      insert into gnomon.retracted_version_episode (
        tenant_id, scope, statement_id, episode_id,
        episode_reference_time, episode_recorded_at
      )
      select p_tenant_id, v_scope, v_statement, c.episode_id,
             c.episode_reference_time, c.episode_recorded_at
      from gnomon.citation c
      where c.tenant_id = p_tenant_id and c.scope = v_scope and c.version_id = v.id
      union
      select p_tenant_id, v_scope, v_statement, cc.episode_id,
             cc.episode_reference_time, cc.episode_recorded_at
      from unnest(v_supported) m
      cross join lateral unnest(m.citations) cc;
    end if;

    -- In property order, as a write's Contributions are.
    with inserted as (
      insert into gnomon.contribution (
        tenant_id, scope, node_id, edge_id, episode_id, property, value,
        valid_from, valid_from_precision, valid_to, valid_to_precision,
        episode_reference_time, episode_recorded_at, statement_id, merge_rule
      )
      select p_tenant_id, v_scope,
             case when not p_is_edge then p_id end, case when p_is_edge then p_id end,
             p_episode_id, x.property, 'null'::jsonb,
             sf, sfp, 'infinity', 'unknown', v_reference_time, v_recorded_at, v_statement,
             v_rule
      from (
        select k as property from jsonb_object_keys(v.props) k
          where not p_is_edge or p_kind = 'retraction'
        union
        select b.property from gnomon.edge_builtin_rules() b where p_is_edge
      ) x
      order by x.property
      returning id
    )
    select array_agg(i.id) into v_new from inserted i;

    -- An End of validity states its instant, so it supplies what is already
    -- borrowed there (ADR-0058). A Retraction states none.
    if p_kind = 'end_of_validity' then
      perform gnomon.supply_borrowed_bound(
        p_tenant_id, v_scope, p_id, p_is_edge, p_episode_id, v_at, v_precision,
        v_reference_time, v_recorded_at, v_rule);
    end if;

    -- The bounds the statement takes from its Version are not its own: they
    -- are borrowed from the Episodes that stated them, from the Node or Edge
    -- itself. An unknown start or an open end leaves nothing to borrow.
    if p_kind = 'retraction' and v.valid_from <> '-infinity' then
      perform gnomon.borrow_bound(
        p_tenant_id, v_scope, p_id, p_is_edge, v_new, 'from', v.valid_from, v_rule, p_id);
    end if;
    if v.valid_to <> 'infinity' then
      perform gnomon.borrow_bound(
        p_tenant_id, v_scope, p_id, p_is_edge, v_new, 'to', v.valid_to, v_rule, p_id);
    end if;

    -- The recompute covers what the statement does with the bounds it
    -- borrowed: the whole of the Version a Retraction names.
    select * into step from gnomon.recompute_versions(
      p_tenant_id, p_id, p_is_edge,
      case when p_kind = 'retraction' then v.valid_from else v_at end, v.valid_to);
    status := case when step.changed then 'written' else 'unchanged' end;
    recorded_at := transaction_timestamp();
    versions := step.opened;
    return next;
  end
  $$;

create function gnomon.retract_version(
  p_tenant_id uuid,
  p_id uuid,
  p_is_edge boolean,
  p_episode_id uuid,
  p_version_id uuid
) returns table (status text, recorded_at timestamptz, versions uuid[])
  language sql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
    select gnomon.require_read_committed();
    select w.status, w.recorded_at, w.versions
    from gnomon.write_ending(
      p_tenant_id, p_id, p_is_edge, p_episode_id, 'retraction', p_version_id, null, null) w
  $$;

create function gnomon.end_validity(
  p_tenant_id uuid,
  p_id uuid,
  p_is_edge boolean,
  p_episode_id uuid,
  p_at timestamptz,
  p_precision text
) returns table (status text, recorded_at timestamptz, versions uuid[])
  language sql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
    select gnomon.require_read_committed();
    select w.status, w.recorded_at, w.versions
    from gnomon.write_ending(
      p_tenant_id, p_id, p_is_edge, p_episode_id, 'end_of_validity', null, p_at, p_precision) w
  $$;

-- Retract Episode: records the Episode Retraction, from which on none of
-- the Episode's Contributions or bound statements count, and recomputes the
-- whole Valid time of every Node and Edge the Episode touched (#258). It
-- writes no statement. It returns the Versions current at the call that
-- cited the Episode and that the call closed. A second call for the same
-- Episode retracts nothing.
--
-- It takes the lock of every Node and Edge it touches up front, in a fixed
-- order, so two Retract Episodes cannot deadlock and a write waits for it
-- (ADR-0007).
create function gnomon.retract_episode(p_tenant_id uuid, p_episode_id uuid)
  returns table (recorded_at timestamptz, versions uuid[])
  language plpgsql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
  declare
    v_scope text;
    v_id uuid;
    t record;
    v_cited uuid[];
    v_touched_scope text;
  begin
    perform gnomon.require_read_committed();
    if p_tenant_id is null or p_tenant_id is distinct from gnomon.tenant_id() then
      raise exception using errcode = 'insufficient_privilege',
        message = 'Retract Episode may act only in the caller''s own Tenant';
    end if;
    select e.scope into v_scope
      from gnomon.episode e where e.tenant_id = p_tenant_id and e.id = p_episode_id;
    if not found then
      raise exception using errcode = '9GW01',
        message = format('Episode %s is not visible to the caller', p_episode_id);
    end if;
    perform gnomon.refuse_read_only_scope(v_scope);
    perform gnomon.lock_scopes(p_tenant_id, array[v_scope]);
    perform pg_catalog.pg_advisory_xact_lock(gnomon.node_lock_key(p_tenant_id, p_episode_id));
    recorded_at := transaction_timestamp();
    if exists (select from gnomon.episode_retraction r
               where r.tenant_id = p_tenant_id and r.episode_id = p_episode_id) then
      versions := '{}';
      return next;
      return;
    end if;

    -- Every Node and Edge the Episode touched, locked in id order, one lock
    -- per row: PostgreSQL does not promise to evaluate a select list in the
    -- order of its `order by`. A statement's Contributions are the
    -- Episode's too, so they name every Node and Edge its statements do.
    for v_id in
      select x.id
      from (
        select c.versioned_id as id from gnomon.contribution c
          where c.tenant_id = p_tenant_id and c.episode_id = p_episode_id
        union
        select b.versioned_id from gnomon.bound_statement b
          where b.tenant_id = p_tenant_id and b.episode_id = p_episode_id
      ) x
      order by x.id
    loop
      perform pg_catalog.pg_advisory_xact_lock(gnomon.node_lock_key(p_tenant_id, v_id));
    end loop;

    -- The Versions current now that cite the Episode, which the report
    -- draws from.
    select coalesce(array_agg(x.id), '{}') into v_cited
      from gnomon.version x
      where x.tenant_id = p_tenant_id and x.scope = v_scope and x.recorded_to = 'infinity'
        and exists (select from gnomon.citation c
                    where c.tenant_id = x.tenant_id and c.version_id = x.id
                      and c.episode_id = p_episode_id);

    -- From here none of the Episode's Contributions or bound statements
    -- count.
    insert into gnomon.episode_retraction (tenant_id, episode_id)
      values (p_tenant_id, p_episode_id);

    -- Recompute every Node and Edge the Episode touched, over the whole
    -- Valid time. A bound statement can move the bound of the Contribution
    -- it names anywhere, so a Contribution of the Episode can hold a group
    -- of bound statements (#182), or reach, past its own Valid time, where
    -- its Episode's bound statement moved it.
    for t in
      select x.id, bool_or(x.is_edge) as is_edge
      from (
        select c.versioned_id as id, c.edge_id is not null as is_edge
          from gnomon.contribution c
          where c.tenant_id = p_tenant_id and c.episode_id = p_episode_id
        union all
        select b.versioned_id, b.edge_id is not null
          from gnomon.bound_statement b
          where b.tenant_id = p_tenant_id and b.episode_id = p_episode_id
      ) x
      group by x.id
      order by x.id
    loop
      -- The merge `gnomon.recompute_versions` runs, without its refusal of a
      -- Version that lacks a required property: the Episode Retraction leaves
      -- the Node or Edge as an Erasure of the Episode would, which is never
      -- refused for one (#549).
      select l.scope into v_touched_scope
        from gnomon.lock_for_write(p_tenant_id, t.id, t.is_edge) l;
      perform gnomon.merge_versions(
        p_tenant_id, v_touched_scope, t.id, t.is_edge, '-infinity', 'infinity',
        transaction_timestamp(), false);
    end loop;

    -- The report: each Version that cited the Episode and that the
    -- recompute closed. One whose values and Valid time another Episode
    -- gives it stays current and is not reported.
    select coalesce(array_agg(x.id order by x.id), '{}') into versions
      from gnomon.version x
      where x.tenant_id = p_tenant_id and x.id = any (v_cited) and x.recorded_to <> 'infinity';
    return next;
  end
  $$;

-- Creating an Edge takes the locks of the Edge's Scope and of both
-- endpoints' Scopes (ADR-0052), then the locks of both its endpoints, in
-- order of their IDs, as an Erasure does (see 0005). The trigger's name sorts before
-- `edge_check_insert`, so the check runs after the lock and sees an endpoint
-- an Erasure erased as gone.
create function gnomon.edge_await_endpoints() returns trigger
  language plpgsql security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    x uuid;
  begin
    perform gnomon.lock_scopes(new.tenant_id, new.scope || array(
      select n.scope from gnomon.node n
      where n.tenant_id = new.tenant_id and n.id in (new.source_id, new.target_id)));
    for x in select distinct e.id from unnest(array[new.source_id, new.target_id]) e(id)
             where e.id is not null order by e.id
    loop
      perform pg_catalog.pg_advisory_xact_lock(gnomon.node_lock_key(new.tenant_id, x));
    end loop;
    return new;
  end
  $$;

create trigger edge_await_endpoints before insert on gnomon.edge
  for each row execute function gnomon.edge_await_endpoints();

-- The compute step of the merge (ADR-0007): the Versions a Node or an Edge
-- holds over a Valid-time window at a chosen Recorded time, each with its
-- Citations. `gnomon.merge_versions` calls it for the write path and for an
-- Erasure's replay alike, and writes what it returns. It reads only the
-- Contributions, bound statements and Episode Retractions recorded by `p_at`,
-- and no Version, so it can be called on its own and writes no row. It takes
-- no rule: each row records the rule it was written under (ADR-0055).
--
--   p_from, p_to  the window, which the caller has already widened to the
--                 open Versions it overlaps or touches. The candidates cover
--                 it and nothing outside it.
--   p_at          the step's Recorded time.
--
-- A candidate's bound has a precision only where a Contribution, or a bound
-- statement taken for one, states it there. Where none does, which happens
-- only at the window's edges, the precision is null, and the caller fills it.
create function gnomon.merge_candidates(
  p_tenant_id uuid,
  p_scope text,
  p_id uuid,
  p_is_edge boolean,
  p_from timestamptz,
  p_to timestamptz,
  p_at timestamptz
) returns gnomon.merge_candidate[]
  language plpgsql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    t constant timestamptz := p_at;
    v_scope constant text := p_scope;
    w0 constant timestamptz := p_from;
    w1 constant timestamptz := p_to;
    -- The bound statements of this Node or Edge that belong to an Episode
    -- retracted by `p_at`, which the merge leaves out.
    ignored_bounds bigint[];
    -- The groups of bound statements that it holds whole
    -- (`gnomon.held_bound_groups`, #182, #576, #577): for Authority, and for
    -- what would become of their bounds. The second list also holds groups
    -- recorded under latest-wins that would leave a Contribution with no Valid
    -- time, so the merge finds none left with one.
    held_authority uuid[];
    held_bound uuid[];
    -- The Retractions with nothing left to retract by `p_at`, which the
    -- merge leaves out (`gnomon.retractions_with_nothing_left`).
    idle_retractions bigint[];
    candidates gnomon.merge_candidate[];
  begin
    select coalesce(array_agg(b.id), '{}') into ignored_bounds
      from gnomon.bound_statement b
      where b.tenant_id = p_tenant_id and b.scope = v_scope and b.versioned_id = p_id
        and b.recorded_at <= t
        and exists (select from gnomon.episode_retraction r
                    where r.tenant_id = b.tenant_id and r.episode_id = b.episode_id
                      and r.recorded_at <= t);
    select h.for_authority, h.for_bound into held_authority, held_bound
      from gnomon.held_bound_groups(p_tenant_id, v_scope, p_id, t) h;
    idle_retractions := gnomon.retractions_with_nothing_left(p_tenant_id, v_scope, p_id, t);

    -- The Versions over the window, each with its Citations.
    --
    -- Every step is materialized, so each runs once whatever PostgreSQL
    -- estimates, and no step joins two sets of rows on a condition a
    -- misestimate could turn into a nested loop over both. The instants of
    -- the window are one sorted array, and segment `ord` runs from its
    -- `ord`th instant to the next. A Contribution finds the segments it
    -- covers by binary search in the array (`width_bucket`), each segment's
    -- winner and the Contributions that state its value come from one window
    -- over those pairs, and each island gathers its Citations by a window
    -- over the segments, not a join.
    --
    -- Each Contribution's bounds are the bound statement taken for each of
    -- them, else its own. Each bound statement is judged under the rule it
    -- recorded (ADR-0055). One recorded under ranked merge counts for a
    -- Contribution only when its group is not held
    -- (`gnomon.held_bound_groups`) and its Episode's Authority is at least
    -- the Contribution's. The second test decides only for a Contribution
    -- of a retracted Episode, which holds no group (#182). The merge leaves
    -- every such Contribution out (#258), so here it never decides; it
    -- stays so that the three test a bound alike. Of the statements that
    -- count, the latest recorded one's rule orders them: under ranked merge
    -- by Authority, Reference time and Recorded time, else the latest wins.
    -- A statement held for Authority, or one of a retracted Episode, does
    -- not choose that rule. A group held for what would become of its bounds
    -- does choose it, and is left out of the order after (#576, #577). A
    -- borrowed bound counts under any rule, is never held and ranks below
    -- every other statement, the finest precision first (ADR-0058).
    -- The order of the bound statements is shared with
    -- `gnomon.contribution_bound` and `gnomon.state_bound_of`: keep the
    -- three in step.
    --
    -- For each property in each segment, the rule of the latest recorded
    -- Contribution there, by Recorded time and then ID, chooses the winner
    -- (ADR-0055). Every Contribution that covers the segment counts, of a
    -- value or of a null.
    with contributions as materialized (
      select c.id, c.episode_id, c.property, c.value, c.place,
             greatest(e.vf, w0) as vf, least(e.vt, w1) as vt,
             case when e.vf >= w0 then e.vfp end as vfp,
             case when e.vt <= w1 then e.vtp end as vtp,
             coalesce(ce.authority, 0) as auth, c.merge_rule as rule,
             c.episode_reference_time as ref, c.episode_recorded_at as episode_rec,
             c.recorded_at as rec
      from gnomon.contribution c
      join gnomon.episode ce on ce.tenant_id = c.tenant_id and ce.id = c.episode_id
      cross join lateral (
        select coalesce(f.bound_at, c.valid_from) as vf,
               coalesce(f.bound_precision, c.valid_from_precision) as vfp,
               coalesce(u.bound_at, c.valid_to) as vt,
               coalesce(u.bound_precision, c.valid_to_precision) as vtp
        from (select 1) one
        left join lateral (
          select s.bound_at, s.bound_precision
          from (
            select s.id, s.bound_at, s.bound_precision, s.episode_reference_time, s.recorded_at,
                   s.statement_group, s.borrowed, coalesce(se.authority, 0) as auth,
                   first_value(s.merge_rule) over (order by s.borrowed, s.recorded_at desc, s.id desc)
                     = 'ranked' as ranked
            from gnomon.bound_statement s
            join gnomon.episode se on se.tenant_id = s.tenant_id and se.id = s.episode_id
            where s.tenant_id = c.tenant_id and s.contribution_id = c.id and s.side = 'from'
              and s.recorded_at <= t
              and s.id <> all (ignored_bounds)
              and (s.borrowed or s.merge_rule <> 'ranked'
                   or (coalesce(se.authority, 0) >= coalesce(ce.authority, 0)
                       and s.statement_group <> all (held_authority)))
            offset 0
          ) s
          where s.statement_group <> all (held_bound)
          order by s.borrowed, case when s.borrowed then s.bound_precision end desc,
                   case when s.ranked then s.auth else 0 end desc,
                   case when s.ranked then s.episode_reference_time end desc nulls last,
                   case when s.ranked then s.recorded_at end desc nulls last,
                   s.id desc
          limit 1
        ) f on true
        left join lateral (
          select s.bound_at, s.bound_precision
          from (
            select s.id, s.bound_at, s.bound_precision, s.episode_reference_time, s.recorded_at,
                   s.statement_group, s.borrowed, coalesce(se.authority, 0) as auth,
                   first_value(s.merge_rule) over (order by s.borrowed, s.recorded_at desc, s.id desc)
                     = 'ranked' as ranked
            from gnomon.bound_statement s
            join gnomon.episode se on se.tenant_id = s.tenant_id and se.id = s.episode_id
            where s.tenant_id = c.tenant_id and s.contribution_id = c.id and s.side = 'to'
              and s.recorded_at <= t
              and s.id <> all (ignored_bounds)
              and (s.borrowed or s.merge_rule <> 'ranked'
                   or (coalesce(se.authority, 0) >= coalesce(ce.authority, 0)
                       and s.statement_group <> all (held_authority)))
            offset 0
          ) s
          where s.statement_group <> all (held_bound)
          order by s.borrowed, case when s.borrowed then s.bound_precision end desc,
                   case when s.ranked then s.auth else 0 end desc,
                   case when s.ranked then s.episode_reference_time end desc nulls last,
                   case when s.ranked then s.recorded_at end desc nulls last,
                   s.id desc
          limit 1
        ) u on true
      ) e
      where c.tenant_id = p_tenant_id and c.scope = v_scope and c.versioned_id = p_id
        and c.recorded_at <= t
        and e.vf < w1 and e.vt > w0
        -- No Contribution of an Episode retracted by `p_at` counts, of a
        -- value or of a statement, whether or not it was winning when the
        -- Episode was retracted (#258).
        and not exists (select from gnomon.episode_retraction r
                        where r.tenant_id = c.tenant_id and r.episode_id = c.episode_id
                          and r.recorded_at <= t)
        -- Nor does one of a Retraction with nothing left to retract
        -- (ADR-0058).
        and (c.statement_id is null or c.statement_id <> all (idle_retractions))
    ), instants as materialized (
      -- The bounds of the Contributions and of the window, sorted, each with
      -- the precision a Version takes that starts or ends there (ADR-0008,
      -- #94). A Version that starts there takes the finest precision a
      -- Contribution starting there states. Where none starts there, the
      -- Version starts because something ended, and it takes the finest a
      -- Contribution ending there states. A Version that ends there takes
      -- the same, the other way round: the Contributions that end there,
      -- else those that begin there. So two Contributions that meet each
      -- keep their own side's precision, and a Version that an End of
      -- validity or a later value cuts takes the precision of the cut. Where
      -- no Contribution in the window starts or ends there, which happens
      -- only at the window's edges, the precision is null.
      select array_agg(p.at order by p.at) as at,
             array_agg(coalesce(p.fp, p.tp) order by p.at) as fp,
             array_agg(coalesce(p.tp, p.fp) order by p.at) as tp
      from (
        select b.at, max(b.fp) as fp, max(b.tp) as tp
        from (
          select c.vf as at, c.vfp as fp, null::gnomon.time_precision as tp
            from contributions c
          union all
          select c.vt, null, c.vtp from contributions c
          union all
          select w0, null, null
          union all
          select w1, null, null
        ) b
        group by b.at
      ) p
    ), cover as materialized (
      -- Each Contribution with each segment it covers, and the rule of the
      -- latest recorded Contribution of its property there.
      select c.*, g.ord,
             first_value(c.rule) over (partition by g.ord, c.property
                                       order by c.rec desc, c.id desc) as segment_rule
      from contributions c
      cross join instants i
      cross join lateral generate_series(
        pg_catalog.width_bucket(c.vf, i.at), pg_catalog.width_bucket(c.vt, i.at) - 1) g(ord)
    ), ranked as materialized (
      -- In each segment, the Contributions of each property in merge order,
      -- under the rule of the latest recorded one there: the first wins,
      -- and the Version cites every one that states its value.
      select k.ord, k.property, k.value, k.episode_id, k.place, k.ref, k.episode_rec, k.rec,
             row_number() over w = 1 as wins,
             first_value(k.value) over w as winning
      from cover k
      window w as (partition by k.ord, k.property
                   order by case when k.segment_rule = 'ranked' then k.auth else 0 end desc,
                            k.ref desc, k.rec desc, k.id desc)
    ), segment_values as materialized (
      select r.ord,
             coalesce(
               jsonb_object_agg(r.property, r.value)
                 filter (where r.value <> 'null'::jsonb and not (p_is_edge and r.property = 'holds')),
               '{}'::jsonb) as props,
             case when p_is_edge
                  then coalesce(bool_or(r.property = 'holds' and r.value <> 'null'::jsonb), false)
                  else bool_or(r.value <> 'null'::jsonb) end as held
      from ranked r
      where r.wins
      group by r.ord
    ), islands as materialized (
      -- Held segments in a row with the same values make one Version.
      select ord, props,
             sum(case when prev_ord = ord - 1 and prev_props = props then 0 else 1 end)
               over (order by ord) as island
      from (
        select ord, props,
               lag(ord) over (order by ord) as prev_ord, lag(props) over (order by ord) as prev_props
        from segment_values where held
      ) x
    ), supporters as materialized (
      -- Every Contribution in a segment that states its winning value, and
      -- whether the step recorded it.
      select r.ord, r.property, r.episode_id, r.place, r.ref, r.episode_rec,
             bool_or(r.rec = t) as fresh
      from ranked r
      where r.value = r.winning and r.winning <> 'null'::jsonb
      group by r.ord, r.property, r.episode_id, r.place, r.ref, r.episode_rec
    ), merged as materialized (
      -- Each island's segments and Citations. A supporter takes the island of
      -- its segment from the segment's own row, by a window over the
      -- segment, and one of a segment no island holds is dropped.
      select y.island, min(y.ord) as first_ord, max(y.ord) as last_ord,
             (array_agg(y.props) filter (where not y.is_cite))[1] as props,
             coalesce(array_agg(distinct y.cite) filter (where y.is_cite), '{}') as cites
      from (
        select max(x.island) over (partition by x.ord) as island, x.ord, x.props, x.cite,
               x.is_cite
        from (
          select i.ord, i.island, i.props, null::gnomon.merge_citation as cite,
                 false as is_cite
          from islands i
          union all
          select s.ord, null, null,
                 row(s.property, s.episode_id, s.place, s.fresh, s.ref,
                     s.episode_rec)::gnomon.merge_citation,
                 true
          from supporters s
        ) x
      ) y
      where y.island is not null
      group by y.island
    )
    select coalesce(
             array_agg(row(n.at[m.first_ord], n.fp[m.first_ord], n.at[m.last_ord + 1],
                           n.tp[m.last_ord + 1], m.props, m.cites)::gnomon.merge_candidate),
             '{}')
      into candidates
      from merged m cross join instants n;
    return candidates;
  end
  $$;

-- The merge, at a chosen Recorded time, so that the write path and Erasure
-- share it (ADR-0007). It recomputes the open Versions of a Node or an Edge
-- over a Valid-time window: it widens the window, has
-- `gnomon.merge_candidates` compute the Versions over it, and writes the
-- difference. It takes no rule: each row records the rule it was written
-- under (ADR-0055), so a write and its replay choose the same.
--
--   p_at      the step's Recorded time. The write path passes the start of
--             its transaction; an Erasure passes the step it replays.
--   p_replay  false for the write path. A Version or Citation the current
--             step wrote is one its transaction wrote, and a Version the step
--             closed is one its transaction closed, as before. Every Version
--             it opens must cite an Episode.
--             true for an Erasure's replay, which runs as `gnomon_eraser`
--             past the triggers: the step wrote what was recorded at `p_at`
--             and closed what it closed at `p_at`, and what it writes is
--             recorded at `p_at` and marked written by no transaction.
--
-- A write takes the Node's or Edge's lock here, and is refused when
-- another transaction's write to the Node or Edge overtook it
-- (`gnomon.refuse_overtaken_write`), so a caller that calls the merge
-- directly gets the write path's guarantees. An Erasure has taken its locks
-- already, and its replay skips that refusal.
create function gnomon.merge_versions(
  p_tenant_id uuid,
  p_scope text,
  p_id uuid,
  p_is_edge boolean,
  p_from timestamptz,
  p_to timestamptz,
  p_at timestamptz,
  p_replay boolean,
  out changed boolean,
  out opened uuid[]
)
  language plpgsql volatile security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    t constant timestamptz := p_at;
    me constant xid8 := pg_current_xact_id();
    v_scope constant text := p_scope;
    w0 timestamptz;
    w1 timestamptz;
    -- What `gnomon.merge_candidates` returns, before step 3 fills the
    -- precisions it leaves unstated.
    computed gnomon.merge_candidate[];
    candidates gnomon.merge_candidate[];
    -- What step 4 finds: the candidates to insert, those that open a Version
    -- (inserted or reopened), those an open Version already holds, and the
    -- closed Versions to reopen.
    v_fresh gnomon.merge_candidate[];
    v_opening gnomon.merge_candidate[];
    v_kept gnomon.merge_candidate[];
    v_reopen uuid[];
    stale uuid[];
    v_uncited uuid;
  begin
    if p_replay and not gnomon.running_as_eraser() then
      raise exception using errcode = 'insufficient_privilege',
        message = 'only Erasure replays history';
    end if;
    if not p_replay then
      if p_at is distinct from transaction_timestamp() then
        raise exception using errcode = 'insufficient_privilege',
          message = 'a write merges at the start of its own transaction';
      end if;
      if (select l.scope from gnomon.lock_for_write(p_tenant_id, p_id, p_is_edge) l)
           is distinct from p_scope then
        raise exception using errcode = '9GW01',
          message = format('%s %s is not in Scope %s',
                           case when p_is_edge then 'Edge' else 'Node' end, p_id, p_scope);
      end if;
      perform gnomon.refuse_overtaken_write(p_tenant_id, v_scope, p_id, p_is_edge);
    end if;
    -- 1. The window: the caller's, widened to every open Version that
    -- overlaps or touches it, so the merge recomputes the whole of each
    -- (ADR-0007).
    select least(p_from, min(v.valid_from)), greatest(p_to, max(v.valid_to)) into w0, w1
      from gnomon.version v
      where v.tenant_id = p_tenant_id and v.scope = v_scope and v.versioned_id = p_id
        and v.recorded_to = 'infinity'
        and v.valid_from <= p_to and v.valid_to >= p_from;

    -- 2 and 3. The new Versions over the window, each with its Citations
    -- (`gnomon.merge_candidates`). Where no Contribution states a bound's
    -- precision, which happens only at the window's edges, the open
    -- Version's bound there gives it, else it is instant, or unknown at an
    -- infinite bound. Open Versions do not overlap in Valid time, so at most
    -- one starts and one ends at an instant, and each lookup runs only for
    -- a bound left without a precision.
    --
    -- The compute step runs in an assignment of its own, never as the
    -- argument of `unnest` in the query below. To estimate how many rows
    -- `unnest` returns, the planner evaluates a stable function whose
    -- arguments are known, and in a custom plan the arguments here are, so
    -- that query would run the compute step once to plan and again to
    -- execute (#583).
    computed := gnomon.merge_candidates(p_tenant_id, v_scope, p_id, p_is_edge, w0, w1, t);
    select coalesce(
             array_agg(row(c.valid_from,
                           coalesce(c.valid_from_precision, f.bound_precision,
                                    case when c.valid_from = '-infinity' then 'unknown'
                                         else 'instant' end::gnomon.time_precision),
                           c.valid_to,
                           coalesce(c.valid_to_precision, u.bound_precision,
                                    case when c.valid_to = 'infinity' then 'unknown'
                                         else 'instant' end::gnomon.time_precision),
                           c.props, c.citations)::gnomon.merge_candidate
                       order by c.ord),
             '{}')
      into candidates
      from unnest(computed)
             with ordinality c(valid_from, valid_from_precision, valid_to, valid_to_precision,
                               props, citations, ord)
      left join lateral (
        select x.valid_from_precision as bound_precision
        from gnomon.version x
        where c.valid_from_precision is null
          and x.tenant_id = p_tenant_id and x.scope = v_scope and x.versioned_id = p_id
          and x.recorded_to = 'infinity' and x.valid_from = c.valid_from
        offset 0
      ) f on true
      left join lateral (
        select x.valid_to_precision as bound_precision
        from gnomon.version x
        where c.valid_to_precision is null
          and x.tenant_id = p_tenant_id and x.scope = v_scope and x.versioned_id = p_id
          and x.recorded_to = 'infinity' and x.valid_to = c.valid_to
        offset 0
      ) u on true;

    -- 4. Each candidate, by its Valid time, precisions and values, against the
    -- Versions that hold the same: the open Versions in the window, and the
    -- closed Versions the step closed. One grouping finds them, so no
    -- candidate is compared with every Version:
    --
    --   stale     an open Version no candidate holds
    --   reopen    a closed Version a candidate holds again
    --   fresh     a candidate no Version holds, which is inserted
    --   opening   the fresh candidates and those that reopen a Version
    --   kept      a candidate an open Version already holds
    -- A composite is null only when every field is, so each row says what
    -- it is with `is_candidate`. A group holds at most one open Version and
    -- one closed at the step: open Versions do not overlap in Valid time,
    -- and two closed at the step with the same Valid time would overlap in
    -- Recorded time, which `version_no_overlap` refuses.
    select coalesce(array_agg(g.open_id) filter (where not g.wanted and g.open_id is not null),
                    '{}'),
           coalesce(array_agg(g.closed_id) filter (where g.wanted and g.closed_id is not null),
                    '{}'),
           coalesce(array_agg(g.cand)
                      filter (where g.wanted and g.open_id is null and g.closed_id is null), '{}'),
           coalesce(array_agg(g.cand) filter (where g.wanted and g.open_id is null), '{}'),
           coalesce(array_agg(g.cand) filter (where g.wanted and g.open_id is not null), '{}')
      into stale, v_reopen, v_fresh, v_opening, v_kept
      from (
        select bool_or(k.is_candidate) as wanted,
               (array_agg(k.cand) filter (where k.is_candidate))[1] as cand,
               (array_agg(k.open_id) filter (where k.open_id is not null))[1] as open_id,
               (array_agg(k.closed_id) filter (where k.closed_id is not null))[1] as closed_id
        from (
          select cand.valid_from, cand.valid_from_precision, cand.valid_to,
                 cand.valid_to_precision, cand.props, cand::gnomon.merge_candidate as cand,
                 true as is_candidate, null::uuid as open_id, null::uuid as closed_id
          from unnest(candidates) cand
          union all
          select v.valid_from, v.valid_from_precision, v.valid_to, v.valid_to_precision, v.props,
                 null, false, case when v.recorded_to = 'infinity' then v.id end,
                 case when v.recorded_to <> 'infinity' then v.id end
          from gnomon.version v
          where v.tenant_id = p_tenant_id and v.scope = v_scope and v.versioned_id = p_id
            and ((v.recorded_to = 'infinity' and v.valid_from >= w0 and v.valid_to <= w1)
                 or (v.recorded_to = t and (p_replay or v.closed_in = me)))
        ) k
        group by k.valid_from, k.valid_from_precision, k.valid_to, k.valid_to_precision, k.props
      ) g;

    -- The stale Versions. One the step wrote is deleted with its Citations,
    -- so no empty Recorded time is left; every other is closed at the step
    -- and loses the Citations the step added to it. A write's `t` is the
    -- start of its transaction, so a row is this transaction's own only when
    -- its start time is `t` as well as its mark `me`: after a restore with
    -- pg_dump a later transaction's id can equal an old row's mark
    -- (ADR-0009). The same holds for a Version "the step closed" in step 4,
    -- which also needs `recorded_to = t`.
    changed := cardinality(stale) > 0;
    delete from gnomon.citation x
      where x.tenant_id = p_tenant_id and x.version_id = any(stale)
        and x.recorded_at = t and (p_replay or x.written_in = me);
    delete from gnomon.version v
      where v.tenant_id = p_tenant_id and v.id = any(stale)
        and v.recorded_from = t and (p_replay or v.written_in = me);
    update gnomon.version v set recorded_to = t
      where v.tenant_id = p_tenant_id and v.id = any(stale);

    -- 5. Reopen what the step closed and now restores, and insert the rest.
    with reopened as (
      update gnomon.version v set recorded_to = 'infinity'
        where v.tenant_id = p_tenant_id and v.id = any(v_reopen)
        returning v.id
    )
    select coalesce(array_agg(id), '{}') into opened from reopened;
    if p_replay then
      with inserted as (
        insert into gnomon.version (
          tenant_id, scope, node_id, edge_id, props, valid_from, valid_from_precision,
          valid_to, valid_to_precision, recorded_from, recorded_to, written_in
        )
        select p_tenant_id, v_scope,
               case when not p_is_edge then p_id end, case when p_is_edge then p_id end,
               f.props, f.valid_from, f.valid_from_precision, f.valid_to, f.valid_to_precision,
               t, 'infinity', '0'::xid8
        from unnest(v_fresh) f
        returning id
      )
      select opened || coalesce(array_agg(id), '{}') into opened from inserted;
    else
      -- A caller may not name a Recorded time or a transaction mark, so the
      -- write path leaves them to the defaults.
      with inserted as (
        insert into gnomon.version (
          tenant_id, scope, node_id, edge_id, props, valid_from, valid_from_precision,
          valid_to, valid_to_precision
        )
        select p_tenant_id, v_scope,
               case when not p_is_edge then p_id end, case when p_is_edge then p_id end,
               f.props, f.valid_from, f.valid_from_precision, f.valid_to, f.valid_to_precision
        from unnest(v_fresh) f
        returning id
      )
      select opened || coalesce(array_agg(id), '{}') into opened from inserted;
    end if;
    changed := changed or cardinality(opened) > 0;

    -- 6. The Citations: all of each Version the step opened, and those the
    -- step recorded of each Version it kept.
    if p_replay then
      insert into gnomon.citation (
        tenant_id, scope, version_id, episode_id, property, place,
        episode_reference_time, episode_recorded_at, recorded_at, written_in
      )
        select p_tenant_id, v_scope, v.id, cc.episode_id, cc.property, cc.place,
               cc.episode_reference_time, cc.episode_recorded_at, t, '0'::xid8
        from (
          select o.valid_from, o.valid_to, o.citations, true as opening from unnest(v_opening) o
          union all
          select k.valid_from, k.valid_to, k.citations, false from unnest(v_kept) k
        ) cand
        join gnomon.version v
          on v.tenant_id = p_tenant_id and v.scope = v_scope and v.versioned_id = p_id
         and v.recorded_to = 'infinity'
         and v.valid_from = cand.valid_from and v.valid_to = cand.valid_to
        cross join lateral unnest(cand.citations) cc
        where cand.opening or cc.fresh
        on conflict do nothing;
    else
      insert into gnomon.citation (
        tenant_id, scope, version_id, episode_id, property, place,
        episode_reference_time, episode_recorded_at
      )
        select p_tenant_id, v_scope, v.id, cc.episode_id, cc.property, cc.place,
               cc.episode_reference_time, cc.episode_recorded_at
        from (
          select o.valid_from, o.valid_to, o.citations, true as opening from unnest(v_opening) o
          union all
          select k.valid_from, k.valid_to, k.citations, false from unnest(v_kept) k
        ) cand
        join gnomon.version v
          on v.tenant_id = p_tenant_id and v.scope = v_scope and v.versioned_id = p_id
         and v.recorded_to = 'infinity'
         and v.valid_from = cand.valid_from and v.valid_to = cand.valid_to
        cross join lateral unnest(cand.citations) cc
        where cand.opening or cc.fresh
        on conflict do nothing;
      -- 7. Every Version the step opened cites an Episode, so Erase Episode,
      -- which starts from an Episode's Citations, finds it.
      select v.id into v_uncited
        from unnest(opened) v(id)
        where not exists (select from gnomon.citation c
                          where c.tenant_id = p_tenant_id and c.scope = v_scope
                            and c.version_id = v.id)
        limit 1;
      if v_uncited is not null then
        raise exception using errcode = '9GW01',
          message = pg_catalog.format('Version %s cites no Episode', v_uncited);
      end if;
    end if;
  end
  $$;

-- Writes a pending record of a stage of an Episode the caller sees, unless a
-- record of that stage exists already, which it leaves as it is. With
-- `p_in_order` the record it writes is in the arrival order of its Scope,
-- which the claim keeps (ADR-0060).
create function gnomon.stage_pending(
  p_tenant_id uuid,
  p_episode_id uuid,
  p_stage text,
  p_in_order boolean default false
) returns void
  language plpgsql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
  declare
    v_scope text;
  begin
    perform gnomon.require_read_committed();
    perform gnomon.lock_episode_scope(p_tenant_id, p_episode_id);
    select e.scope into v_scope
      from gnomon.episode e
      where e.tenant_id = p_tenant_id and e.id = p_episode_id;
    if v_scope is null then
      raise exception using errcode = '9GW01',
        message = pg_catalog.format('Episode %s is not visible to the caller', p_episode_id);
    end if;
    perform gnomon.refuse_read_only_scope(v_scope);
    insert into gnomon.stage_record (tenant_id, scope, episode_id, stage, in_order)
      values (p_tenant_id, v_scope, p_episode_id, p_stage, p_in_order)
      on conflict (tenant_id, episode_id, stage) do nothing;
  end
  $$;

-- The key of the lock on a Scope's queue. A claim of a record in the arrival
-- order takes it in exclusive mode, so two claims never choose the first
-- record of one Scope at once (ADR-0060).
create function gnomon.queue_lock_key(p_tenant_id uuid, p_scope text)
  returns bigint
  language sql immutable parallel safe security invoker set search_path = pg_catalog, pg_temp
  as $$ select pg_catalog.hashtextextended(p_tenant_id::text || '/' || p_scope, 4) $$;

-- The records of `p_scopes` a claim may take now, or those of one Episode
-- when `p_episode_id` is not null, each with the time it has been due since:
-- every due record outside the arrival order, and of each Scope's records in
-- the order, the first of those not yet finished, when it is due (ADR-0060).
-- A running record is first even when an earlier one has since appeared.
-- Otherwise the order is by creation time, then Episode. The named Episode
-- narrows the answer after the first record is chosen, so naming a later
-- Episode gets nothing.
create function gnomon.claimable_stages(p_tenant_id uuid, p_scopes text[], p_episode_id uuid)
  returns table (
    scope text,
    episode_id uuid,
    stage text,
    in_order boolean,
    due_at timestamptz,
    status gnomon.stage_status,
    attempts integer
  )
  language sql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
    with unfinished as (
      select d.scope, d.episode_id, d.stage, d.in_order, d.status, d.attempts, d.created_at,
             case d.status
               when 'pending' then d.created_at
               when 'retry' then d.retry_at
               else d.lease_until
             end as due_at
      from gnomon.stage_record d
      where d.tenant_id = p_tenant_id
        and d.scope = any(p_scopes)
        and d.status in ('pending', 'running', 'retry')
    ),
    first_in_order as (
      select distinct on (u.scope) u.*
      from unfinished u
      where u.in_order
      order by u.scope, u.status <> 'running', u.created_at, u.episode_id, u.stage
    )
    select c.scope, c.episode_id, c.stage, c.in_order, c.due_at, c.status, c.attempts
    from (
      select u.* from unfinished u where not u.in_order
      union all
      select f.* from first_in_order f
    ) c
    where (c.status = 'pending' or c.due_at <= pg_catalog.now())
      and (p_episode_id is null or c.episode_id = p_episode_id)
  $$;

-- Claims one record a claim may take (`gnomon.claimable_stages`) in the
-- caller's writable Scopes, or of one Episode when `p_episode_id` is not
-- null: the first attempt of a Passage embedding stage before any other, so
-- that it does not wait behind model calls (ADR-0036), and then the one due
-- longest first. A later attempt of a Passage embedding stage has no such
-- priority, or an embedder that fails could keep every Extraction of the Scope
-- waiting (ADR-0060). A record of the stage `p_skip_stage` is passed over: a
-- waiting call leaves a stage that failed to a later attempt and runs the
-- rest. It returns the claimed record, or no row.
--
-- With `p_max_attempts`, a record that has had that many attempts, and at
-- least one, and was queued `p_retry_for` ago or longer, has passed the retry
-- limit (ADR-0060). For a record waiting for a retry, that time is counted to
-- the end of its last attempt, so a retry set before it passed still runs.
-- The claim does not take a record past the limit. It marks it failed and
-- goes on to the next record. A record that was running keeps no finish to
-- tell why, so its error is `stage.abandoned`, and one waiting for a retry
-- keeps the error of its last attempt.
-- A claim is a write, so a record of a read-only Scope is never claimed, and
-- naming an Episode of one is refused.
--
-- Before it takes a record in the arrival order, the claim takes the lock of
-- the Scope's queue without waiting, and skips the Scope when another claim
-- holds it. It reads the records again after it holds the lock, which ends
-- when the claim commits. A record outside the order needs no such lock.
create function gnomon.claim_stage(
  p_tenant_id uuid,
  p_episode_id uuid,
  p_lease interval,
  p_max_attempts integer default null,
  p_retry_for interval default null,
  p_skip_stage text default null
)
  returns setof gnomon.stage_record
  language plpgsql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
  declare
    v_scopes text[];
    v_next record;
    v_taken gnomon.stage_record;
  begin
    perform gnomon.require_read_committed();
    if p_lease is null or p_lease < interval '0' then
      raise exception using errcode = '9GW01', message = 'a lease is zero or longer';
    end if;
    if p_retry_for < interval '0' then
      raise exception using errcode = '9GW01', message = 'a retry span is zero or longer';
    end if;
    if p_episode_id is not null then
      perform gnomon.refuse_read_only_scope(e.scope)
        from gnomon.episode e where e.tenant_id = p_tenant_id and e.id = p_episode_id;
    end if;
    -- A claim names no Scope, so it locks those with a record to claim that
    -- are free, and claims in them.
    v_scopes := gnomon.lock_free_scopes(p_tenant_id, array(
      select distinct c.scope
      from gnomon.claimable_stages(p_tenant_id, gnomon.writable_scopes(), p_episode_id) c));
    for v_next in
      select c.* from gnomon.claimable_stages(p_tenant_id, v_scopes, p_episode_id) c
      where c.stage is distinct from p_skip_stage
      order by c.stage <> 'passage_embeddings' or c.attempts > 0, c.due_at, c.episode_id, c.stage
    loop
      continue when v_next.in_order
        and not pg_catalog.pg_try_advisory_xact_lock(
          gnomon.queue_lock_key(p_tenant_id, v_next.scope));
      -- A record past the retry limit is marked failed, and the next one of
      -- the order takes its place.
      loop
        -- This statement reads the records again, after the lock. Another
        -- claim or a finish may still change the record it chooses before the
        -- row is locked, so it takes the record only while its status and
        -- attempts are as read.
        select r.* into v_taken
          from gnomon.stage_record r
          where (r.tenant_id, r.episode_id, r.stage) = (
            select d.tenant_id, d.episode_id, d.stage
            from gnomon.stage_record d
            where d.tenant_id = p_tenant_id
              and (d.episode_id, d.stage, d.status, d.attempts) = (
                select c.episode_id, c.stage, c.status, c.attempts
                from gnomon.claimable_stages(p_tenant_id, array[v_next.scope], p_episode_id) c
                -- Of the order, whichever record is first now. Outside it,
                -- the record chosen above.
                where c.in_order = v_next.in_order
                  and (c.in_order
                       or (c.episode_id = v_next.episode_id and c.stage = v_next.stage)))
            for update skip locked);
        exit when not found;
        -- `greatest` passes over a null, so the limit is asked for first.
        if p_max_attempts is not null
           and v_taken.attempts >= greatest(p_max_attempts, 1)
           and v_taken.created_at
             <= (case v_taken.status when 'retry' then v_taken.updated_at
                                     else pg_catalog.now() end)
                - coalesce(p_retry_for, interval '0') then
          update gnomon.stage_record r
            set status = 'failed',
                lease_until = null,
                retry_at = null,
                last_error_code = case when r.status = 'running' then 'stage.abandoned'
                                       else r.last_error_code end,
                last_error_status = case when r.status = 'running' then null
                                         else r.last_error_status end,
                updated_at = pg_catalog.now()
            where r.tenant_id = p_tenant_id and r.episode_id = v_taken.episode_id
              and r.stage = v_taken.stage;
          continue;
        end if;
        return query
          update gnomon.stage_record r
            set status = 'running',
                attempts = r.attempts + 1,
                claim_id = pg_catalog.gen_random_uuid(),
                lease_until = pg_catalog.now() + p_lease,
                retry_at = null,
                updated_at = pg_catalog.now()
            where r.tenant_id = p_tenant_id and r.episode_id = v_taken.episode_id
              and r.stage = v_taken.stage
            returning r.*;
        return;
      end loop;
    end loop;
  end
  $$;

-- Finishes a claimed record as succeeded, retry or failed. `p_claim_id` is the
-- id its claim returned. A retry is due `p_retry_after` from now.
-- A success keeps the last error an earlier attempt recorded.
create function gnomon.finish_stage(
  p_tenant_id uuid,
  p_episode_id uuid,
  p_stage text,
  p_claim_id uuid,
  p_status gnomon.stage_status,
  p_error_code text,
  p_error_status integer,
  p_retry_after interval
) returns void
  language plpgsql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
  begin
    perform gnomon.require_read_committed();
    if p_status is null or p_status not in ('succeeded', 'retry', 'failed') then
      raise exception using errcode = '9GW01',
        message = 'a claimed stage finishes as succeeded, retry or failed';
    end if;
    if (p_status = 'succeeded') <> (p_error_code is null)
       or (p_error_code is null and p_error_status is not null) then
      raise exception using errcode = '9GW01',
        message = 'a stage that fails records an error code, and one that succeeds records no error';
    end if;
    if (p_status = 'retry') <> (p_retry_after is not null) or p_retry_after < interval '0' then
      raise exception using errcode = '9GW01',
        message = 'a retry, and only a retry, is due after an interval of zero or longer';
    end if;
    perform gnomon.refuse_read_only_scope(e.scope)
      from gnomon.episode e where e.tenant_id = p_tenant_id and e.id = p_episode_id;
    perform gnomon.lock_episode_scope(p_tenant_id, p_episode_id);
    update gnomon.stage_record r
      set status = p_status,
          lease_until = null,
          retry_at = pg_catalog.now() + p_retry_after,
          last_error_code = coalesce(p_error_code, r.last_error_code),
          last_error_status = case when p_error_code is null then r.last_error_status
                                   else p_error_status end,
          updated_at = pg_catalog.now()
      where r.tenant_id = p_tenant_id and r.episode_id = p_episode_id and r.stage = p_stage
        and r.status = 'running' and r.claim_id = p_claim_id;
    if not found then
      raise exception using errcode = '9GS01',
        message = pg_catalog.format(
          'the claim of stage %s of Episode %s is no longer held',
          p_stage, p_episode_id);
    end if;
  end
  $$;

-- Adds a model's usage to a stage record of the caller's. Usage the table's
-- checks would refuse, by the same rules, fails first with SQLSTATE 9GU01 and
-- adds nothing, so the Pipeline knows a refused count by its code alone and
-- writes the stage record without it (ADR-0032). An absent count is refused
-- too, as the table's `not null` would. The message names the argument and
-- never its value. The table's checks stay, behind these.
create function gnomon.add_stage_usage(
  p_tenant_id uuid,
  p_episode_id uuid,
  p_stage text,
  p_model text,
  p_calls integer,
  p_input_tokens bigint,
  p_output_tokens bigint,
  p_cost_usd numeric
) returns void
  language plpgsql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
  begin
    perform gnomon.require_read_committed();
    if p_stage is null or p_stage !~ '^[a-z][a-z0-9_]{0,62}$' then
      raise exception using errcode = '9GU01',
        message = 'usage refused: a stage name is a lower-case identifier of 1 to 63 characters';
    end if;
    if p_model is null or p_model !~ '^[A-Za-z0-9][A-Za-z0-9._:/@-]{0,127}$' then
      raise exception using errcode = '9GU01',
        message = 'usage refused: a model name is an identifier of 1 to 128 characters';
    end if;
    if p_calls is null or p_calls < 0 then
      raise exception using errcode = '9GU01',
        message = 'usage refused: a call count is zero or more';
    end if;
    if p_input_tokens is null or p_input_tokens < 0 then
      raise exception using errcode = '9GU01',
        message = 'usage refused: an input token count is zero or more';
    end if;
    if p_output_tokens is null or p_output_tokens < 0 then
      raise exception using errcode = '9GU01',
        message = 'usage refused: an output token count is zero or more';
    end if;
    if p_cost_usd < 0 then
      raise exception using errcode = '9GU01',
        message = 'usage refused: a cost is zero or more';
    end if;
    perform gnomon.refuse_read_only_scope(e.scope)
      from gnomon.episode e where e.tenant_id = p_tenant_id and e.id = p_episode_id;
    perform gnomon.lock_episode_scope(p_tenant_id, p_episode_id);
    insert into gnomon.stage_usage as u
        (tenant_id, scope, episode_id, stage, model, calls, input_tokens, output_tokens, cost_usd)
      select r.tenant_id, r.scope, r.episode_id, r.stage, p_model, p_calls, p_input_tokens,
             p_output_tokens, p_cost_usd
      from gnomon.stage_record r
      where r.tenant_id = p_tenant_id and r.episode_id = p_episode_id and r.stage = p_stage
      on conflict (tenant_id, episode_id, stage, model) do update
        set calls = u.calls + excluded.calls,
            input_tokens = u.input_tokens + excluded.input_tokens,
            output_tokens = u.output_tokens + excluded.output_tokens,
            cost_usd = case when u.cost_usd is null and excluded.cost_usd is null then null
                            else coalesce(u.cost_usd, 0) + coalesce(excluded.cost_usd, 0) end;
    if not found then
      raise exception using errcode = '9GW01',
        message = pg_catalog.format(
          'no stage record of stage %s of Episode %s is visible to the caller',
          p_stage, p_episode_id);
    end if;
  end
  $$;

-- Every stage record of an Episode the caller sees, in the order written.
create function gnomon.read_stage_records(p_tenant_id uuid, p_episode_id uuid)
  returns table (
    tenant_id uuid,
    scope text,
    episode_id uuid,
    stage text,
    status gnomon.stage_status,
    attempts integer,
    claim_id uuid,
    last_error_code text,
    last_error_status integer,
    retry_at timestamptz,
    lease_until timestamptz,
    created_at timestamptz,
    updated_at timestamptz
  )
  language sql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
    select r.tenant_id, r.scope, r.episode_id, r.stage, r.status, r.attempts, r.claim_id,
           r.last_error_code, r.last_error_status,
           r.retry_at, r.lease_until, r.created_at, r.updated_at
    from gnomon.stage_record r
    where r.tenant_id = p_tenant_id and r.episode_id = p_episode_id
    order by r.created_at, r.stage
  $$;

-- The usage counts of an Episode's stage records, by stage and model.
create function gnomon.read_stage_usage(p_tenant_id uuid, p_episode_id uuid)
  returns table (
    stage text,
    model text,
    calls integer,
    input_tokens bigint,
    output_tokens bigint,
    cost_usd numeric
  )
  language sql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
    select u.stage, u.model, u.calls, u.input_tokens, u.output_tokens, u.cost_usd
    from gnomon.stage_usage u
    where u.tenant_id = p_tenant_id and u.episode_id = p_episode_id
    order by u.stage, u.model
  $$;

-- The `maintain` queue (#43). A request names a Scope and no Episode, so it
-- survives the Erasure that asks for it (0005 has the trigger that asks).
-- `schedule_maintain` makes each writable Scope of the caller due at the end
-- of `p_every` after its last run, or now for a Scope never run, and leaves
-- an earlier due time alone. A Scope that is being erased while another is
-- free is left for the next call.
create function gnomon.schedule_maintain(p_tenant_id uuid, p_every interval)
  returns void
  language plpgsql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
  begin
    perform gnomon.require_read_committed();
    if p_tenant_id is null or p_tenant_id is distinct from gnomon.tenant_id() then
      raise exception using errcode = 'insufficient_privilege',
        message = 'a schedule may be set only in the caller''s own Tenant';
    end if;
    if p_every is null or p_every <= interval '0' then
      raise exception using errcode = '9GW01', message = 'a schedule is longer than zero';
    end if;
    insert into gnomon.maintain_request as m (tenant_id, scope)
      select p_tenant_id, s
      from pg_catalog.unnest(
        gnomon.lock_free_scopes(p_tenant_id, gnomon.writable_scopes())) s
      -- A claim may list a key no Scope can have, which holds nothing to
      -- maintain and must not stop the schedule of the others.
      where gnomon.is_scope(s)
      on conflict (tenant_id, scope) do update
        set due_at = least(m.due_at, coalesce(m.last_run_at, pg_catalog.now()) + p_every)
        where m.due_at > coalesce(m.last_run_at, pg_catalog.now()) + p_every;
  end
  $$;

-- Claims the Scope that has been due longest among the caller's writable
-- Scopes: due, and with no lease or an expired one. It sets a lease of
-- `p_lease` from now, by the database's clock, counts the attempt, notes the
-- request count the run answers and gives the claim an id of its own. It
-- returns the Scope, the attempt and the id, or no row. Two concurrent claims
-- never return the same Scope.
create function gnomon.claim_maintain(p_tenant_id uuid, p_lease interval)
  returns table (scope text, attempts integer, claim_id uuid)
  language plpgsql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
  declare
    v_scopes text[];
  begin
    perform gnomon.require_read_committed();
    if p_tenant_id is null or p_tenant_id is distinct from gnomon.tenant_id() then
      raise exception using errcode = 'insufficient_privilege',
        message = 'a claim may claim only in the caller''s own Tenant';
    end if;
    if p_lease is null or p_lease < interval '0' then
      raise exception using errcode = '9GW01', message = 'a lease is zero or longer';
    end if;
    -- As `claim_stage`: the free Scopes with a due request, then a claim in
    -- those.
    v_scopes := gnomon.lock_free_scopes(p_tenant_id, array(
      select d.scope from gnomon.maintain_request d
      where d.tenant_id = p_tenant_id
        and d.scope = any(gnomon.writable_scopes())
        and d.due_at <= pg_catalog.now()
        and (d.lease_until is null or d.lease_until <= pg_catalog.now())));
    return query
      update gnomon.maintain_request r
        set lease_until = pg_catalog.now() + p_lease,
            claimed_seq = r.request_seq,
            claim_id = pg_catalog.gen_random_uuid(),
            attempts = r.attempts + 1
        where (r.tenant_id, r.scope) = (
          select d.tenant_id, d.scope
          from gnomon.maintain_request d
          where d.tenant_id = p_tenant_id
            and d.scope = any(v_scopes)
            and d.due_at <= pg_catalog.now()
            and (d.lease_until is null or d.lease_until <= pg_catalog.now())
          order by d.due_at, d.scope
          limit 1
          for update skip locked)
        returning r.scope, r.attempts, r.claim_id;
  end
  $$;

-- Finishes a claimed run. `p_claim_id` is the id its claim returned. A
-- run that succeeded (`p_error_code` null) is next due `p_next` from now, or
-- never when `p_next` is null, and at once when an Erasure asked for a run
-- since the claim. A run that failed is due `p_retry_after` from now. A
-- finish after another claim took the Scope fails with SQLSTATE 9GS01. A run
-- whose lease expired but whom no one replaced still finishes.
create function gnomon.finish_maintain(
  p_tenant_id uuid,
  p_scope text,
  p_claim_id uuid,
  p_error_code text,
  p_retry_after interval,
  p_next interval
) returns void
  language plpgsql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
  begin
    perform gnomon.require_read_committed();
    perform gnomon.check_write_scope(p_tenant_id, p_scope);
    if (p_error_code is null) = (p_retry_after is not null)
       or p_retry_after < interval '0' or p_next <= interval '0' then
      raise exception using errcode = '9GW01',
        message = 'a run that failed records an error code and a retry delay, and one that succeeded neither';
    end if;
    perform gnomon.lock_scopes(p_tenant_id, array[p_scope]);
    update gnomon.maintain_request r
      set lease_until = null,
          last_error_code = p_error_code,
          attempts = case when p_error_code is null then 0 else r.attempts end,
          last_run_at = case when p_error_code is null then pg_catalog.now()
                             else r.last_run_at end,
          due_at = case
            when p_error_code is not null then pg_catalog.now() + p_retry_after
            when r.request_seq <> r.claimed_seq then pg_catalog.now()
            when p_next is null then 'infinity'
            else pg_catalog.now() + p_next end
      where r.tenant_id = p_tenant_id and r.scope = p_scope
        and r.claim_id = p_claim_id and r.lease_until is not null;
    if not found then
      raise exception using errcode = '9GS01',
        message = pg_catalog.format('the claim of Scope %s is no longer held', p_scope);
    end if;
  end
  $$;

-- How many stage records and `maintain` requests are due in the caller's
-- writable Scopes: the ones a claim would take. So of a Scope's records in the
-- arrival order it counts one at most (ADR-0060).
create function gnomon.count_due(p_tenant_id uuid)
  returns table (stages bigint, maintains bigint)
  language plpgsql stable security definer set search_path = pg_catalog, pg_temp
  as $$
  begin
    perform gnomon.require_read_committed();
    return query
      select (select pg_catalog.count(*)
              from gnomon.claimable_stages(p_tenant_id, gnomon.writable_scopes(), null)),
             (select pg_catalog.count(*) from gnomon.maintain_request m
              where m.tenant_id = p_tenant_id
                and m.scope = any(gnomon.writable_scopes())
                and m.due_at <= pg_catalog.now()
                and (m.lease_until is null or m.lease_until <= pg_catalog.now()));
  end
  $$;

-- The Tenant and Scope pairs with due work, each once, in no particular
-- order, and nothing else of them. A pair has due work when it holds a stage
-- record a claim would take or a `maintain` request that is due. It takes no
-- lock and reads no claims (ADR-0060).
--
-- It is owned by `gnomon_scheduler`, whose policies show it every Tenant and
-- Scope of the two tables, and only `gnomon_worker` may execute it. So it
-- states the rule of `gnomon.claimable_stages` itself, because the scheduler
-- holds no right to execute that function, and a change to the one is a change
-- to the other.
--
-- Finished records stay, so it must read the unfinished ones by their partial
-- index. Under row-level security the planner cannot use the statistics of
-- `status` and takes most records for unfinished, so it is told not to scan
-- the table.
create function gnomon.due_pairs()
  returns table (tenant_id uuid, scope text)
  language sql stable security definer set search_path = pg_catalog, pg_temp
  set enable_seqscan = off
  as $$
    with unfinished as (
      select d.tenant_id, d.scope, d.episode_id, d.stage, d.in_order, d.status, d.created_at,
             case d.status
               when 'pending' then d.created_at
               when 'retry' then d.retry_at
               else d.lease_until
             end as due_at
      from gnomon.stage_record d
      where d.status in ('pending', 'running', 'retry')
    ),
    first_in_order as (
      select distinct on (u.tenant_id, u.scope) u.*
      from unfinished u
      where u.in_order
      order by u.tenant_id, u.scope, u.status <> 'running', u.created_at, u.episode_id, u.stage
    )
    select c.tenant_id, c.scope
    from (
      select u.* from unfinished u where not u.in_order
      union all
      select f.* from first_in_order f
    ) c
    where c.status = 'pending' or c.due_at <= pg_catalog.now()
    union
    select m.tenant_id, m.scope
    from gnomon.maintain_request m
    where m.due_at <= pg_catalog.now()
      and (m.lease_until is null or m.lease_until <= pg_catalog.now())
  $$;

-- A refused write raises SQLSTATE 9GW01 with a message that says why, as on
-- every other table.

-- A new Summary is of a Node the caller can see, and its Recorded time
-- overlaps no other Summary of that Node in its Scope: none is current, and
-- none was closed after the current transaction started.
create function gnomon.summary_check_insert() returns trigger
  language plpgsql security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    if not exists (select from gnomon.node n
                   where n.tenant_id = new.tenant_id and n.id = new.node_id) then
      raise exception using errcode = '9GW01',
        message = pg_catalog.format('Node %s is not visible to the caller', new.node_id);
    end if;
    if exists (select from gnomon.summary s
               where s.tenant_id = new.tenant_id and s.scope = new.scope
                 and s.node_id = new.node_id and s.id <> new.id
                 and s.recorded_to > new.recorded_from) then
      raise exception using errcode = '9GW01',
        message = pg_catalog.format(
          'Node %s has a Summary in Scope %s whose Recorded time a new one would overlap; '
          'close it first', new.node_id, new.scope);
    end if;
    return new;
  end
  $$;

create trigger summary_check_insert before insert on gnomon.summary
  for each row when (not gnomon.running_as_eraser())
  execute function gnomon.summary_check_insert();

-- A Citation or a member is added only to a Summary or Community the current
-- transaction wrote, so what a row cites and holds is fixed when it commits.
-- The parent is the transaction's own only when its mark is the transaction's
-- id and its `recorded_from` is the transaction's start: after a restore with
-- pg_dump a later transaction's id can equal an old row's mark (ADR-0009).
-- `tg_argv[0]` names the parent table and `tg_argv[1]` the column naming it.
create function gnomon.derived_check_insert() returns trigger
  language plpgsql security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    v_parent uuid := (pg_catalog.to_jsonb(new) ->> tg_argv[1])::uuid;
    v_written_in xid8;
    v_recorded_from timestamptz;
  begin
    if tg_argv[0] = 'summary' then
      select s.written_in, s.recorded_from into v_written_in, v_recorded_from
        from gnomon.summary s
        where s.tenant_id = new.tenant_id and s.scope = new.scope and s.id = v_parent;
    else
      select c.written_in, c.recorded_from into v_written_in, v_recorded_from
        from gnomon.community c
        where c.tenant_id = new.tenant_id and c.scope = new.scope and c.id = v_parent;
    end if;
    if v_written_in is distinct from pg_current_xact_id()
       or v_recorded_from is distinct from transaction_timestamp() then
      raise exception using errcode = '9GW01',
        message = pg_catalog.format(
          'a %s''s Citations and Nodes are written with it, and %s was written earlier',
          case when tg_argv[0] = 'summary' then 'Summary' else 'Community' end, v_parent);
    end if;
    return new;
  end
  $$;

create trigger summary_citation_check_insert before insert on gnomon.summary_citation
  for each row when (not gnomon.running_as_eraser())
  execute function gnomon.derived_check_insert('summary', 'summary_id');

create trigger community_member_check_insert before insert on gnomon.community_member
  for each row when (not gnomon.running_as_eraser())
  execute function gnomon.derived_check_insert('community', 'community_id');

create trigger community_citation_check_insert before insert on gnomon.community_citation
  for each row when (not gnomon.running_as_eraser())
  execute function gnomon.derived_check_insert('community', 'community_id');

-- A Community's lasting ID is its own row's ID unless the write passed one
-- on.
create function gnomon.community_set_lasting_id() returns trigger
  language plpgsql security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    new.lasting_id := coalesce(new.lasting_id, new.id);
    return new;
  end
  $$;

create trigger community_set_lasting_id before insert on gnomon.community
  for each row execute function gnomon.community_set_lasting_id();

-- A Node is in at most one current Community of its Scope (ADR-0022, ADR-0025).
-- It is checked when the transaction commits, so the order of the writes in a
-- transaction does not matter, and it sees the Communities other
-- transactions committed. The write functions lock each Node they hold until
-- the transaction ends, so two transactions that hold one Node run one after
-- the other.
create function gnomon.community_member_exclusive() returns trigger
  language plpgsql volatile security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    if exists (
         select from gnomon.community c
         where c.tenant_id = new.tenant_id and c.scope = new.scope
           and c.id = new.community_id and c.recorded_to = 'infinity')
       and exists (
         select from gnomon.community_member m
         join gnomon.community k
           on k.tenant_id = m.tenant_id and k.scope = m.scope and k.id = m.community_id
         where m.tenant_id = new.tenant_id and m.scope = new.scope and m.node_id = new.node_id
           and m.community_id <> new.community_id and k.recorded_to = 'infinity') then
      raise exception using errcode = '9GW01',
        message = pg_catalog.format(
          'Node %s is in two current Communities of Scope %s', new.node_id, new.scope);
    end if;
    return null;
  end
  $$;

create constraint trigger community_member_exclusive after insert on gnomon.community_member
  deferrable initially deferred
  for each row execute function gnomon.community_member_exclusive();

-- The Citations a write names, checked: at least one, each of an Episode the
-- caller sees in `p_scope`, with that Episode's Reference time and Recorded
-- time. `p_properties` and `p_places` are as long as `p_episodes`, or null
-- for none. An Episode of another Scope the caller sees is refused by name;
-- one the caller cannot see is not visible, wherever it is.
create function gnomon.derived_citations(
  p_tenant_id uuid,
  p_scope text,
  p_episodes uuid[],
  p_properties text[],
  p_places text[]
) returns table (
    episode_id uuid,
    property text,
    place text,
    episode_reference_time timestamptz,
    episode_recorded_at timestamptz
  )
  language plpgsql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    n integer := coalesce(pg_catalog.cardinality(p_episodes), 0);
    i integer;
    e record;
  begin
    if n = 0 then
      raise exception using errcode = '9GW01',
        message = 'a Summary or Community cites at least one Episode';
    end if;
    if pg_catalog.cardinality(p_properties) is distinct from n and p_properties is not null
       or pg_catalog.cardinality(p_places) is distinct from n and p_places is not null then
      raise exception using errcode = '9GW01',
        message = 'each Citation names its Episode, and its property and place or none';
    end if;
    for i in 1 .. n loop
      if p_episodes[i] is null then
        raise exception using errcode = '9GW01', message = 'a Citation names its Episode';
      end if;
      select x.scope, x.reference_time, x.recorded_at into e
        from gnomon.episode x
        where x.tenant_id = p_tenant_id and x.id = p_episodes[i];
      if not found then
        raise exception using errcode = '9GW01',
          message = pg_catalog.format('Episode %s is not visible to the caller', p_episodes[i]);
      end if;
      if e.scope <> p_scope then
        raise exception using errcode = '9GW01',
          message = pg_catalog.format(
            'Episode %s is in Scope %s, and a Summary or Community in Scope %s cites only '
            'Episodes of its own Scope', p_episodes[i], e.scope, p_scope);
      end if;
      episode_id := p_episodes[i];
      property := p_properties[i];
      place := p_places[i];
      episode_reference_time := e.reference_time;
      episode_recorded_at := e.recorded_at;
      return next;
    end loop;
  end
  $$;

-- The Tenant and Scope of a write, checked before anything is read: the
-- caller's own Tenant, and a Scope it may read and write.
create function gnomon.check_write_scope(p_tenant_id uuid, p_scope text) returns void
  language plpgsql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    if p_tenant_id is null or p_tenant_id is distinct from gnomon.tenant_id() then
      raise exception using errcode = 'insufficient_privilege',
        message = 'a write may write only in the caller''s own Tenant';
    end if;
    perform gnomon.require_writable_scope(p_scope);
  end
  $$;

-- Writes a Summary of a Node in a writable Scope of the caller's and returns
-- its ID. The Node may be in any Scope the caller can read.
-- The Node's current Summary in that Scope, if any, is closed, or deleted
-- when the current transaction wrote it. A current Summary that a
-- transaction started later than this one wrote fails the write with a
-- serialization failure, which the caller retries.
--
-- `p_erasure_count` is the erasure count of `p_scope` and
-- `p_node_erasure_count` that of the Node's Scope, both as the writer read
-- them before its inputs, and the same count when the two Scopes are one
-- (ADR-0054). Both are checked, because an Erasure that takes a name from the
-- Node reaches the Node's Scope, and reaches `p_scope` only through an Edge
-- or a Summary already there. So the first Summary of a Node of another
-- Scope, still in flight, is told by the Node's count alone.
create function gnomon.write_summary(
  p_tenant_id uuid,
  p_scope text,
  p_node_id uuid,
  p_content text,
  p_as_of_valid timestamptz,
  p_episodes uuid[],
  p_properties text[],
  p_places text[],
  p_erasure_count bigint,
  p_node_erasure_count bigint
) returns uuid
  language plpgsql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
  declare
    t constant timestamptz := transaction_timestamp();
    v_node_scope text;
    v_count record;
    v_old record;
    v_id uuid;
  begin
    perform gnomon.require_read_committed();
    perform gnomon.check_write_scope(p_tenant_id, p_scope);
    select n.scope into v_node_scope
      from gnomon.node n where n.tenant_id = p_tenant_id and n.id = p_node_id;
    -- The Node may be of another Scope, so both locks are taken together,
    -- in order.
    perform gnomon.lock_scopes(p_tenant_id, array[p_scope, v_node_scope]);
    -- The counts are checked between the Scope locks and the Node's, as an
    -- Erasure takes their locks, and in the order it takes them, or the two
    -- could deadlock. A Node the caller cannot see has no Scope here, and
    -- `gnomon.lock_for_write` refuses it.
    for v_count in
      select c.scope, c.erasure_count
      from (values (p_scope, p_erasure_count),
                   (v_node_scope, p_node_erasure_count)) c(scope, erasure_count)
      where c.scope is not null
      order by gnomon.erasure_count_lock_key(p_tenant_id, c.scope), c.scope
    loop
      perform gnomon.require_erasure_count(p_tenant_id, v_count.scope, v_count.erasure_count);
    end loop;
    perform from gnomon.lock_for_write(p_tenant_id, p_node_id, false);
    select s.id, s.recorded_from, s.written_in into v_old
      from gnomon.summary s
      where s.tenant_id = p_tenant_id and s.scope = p_scope and s.node_id = p_node_id
        and s.recorded_to = 'infinity';
    if found then
      -- The row is this transaction's own only when its start time is `t` as
      -- well as its mark: after a restore with pg_dump a later transaction's
      -- id can equal an old row's mark (ADR-0009). The delete policies need
      -- both too.
      if v_old.written_in = pg_current_xact_id() and v_old.recorded_from = t then
        delete from gnomon.summary_citation c
          where c.tenant_id = p_tenant_id and c.scope = p_scope and c.summary_id = v_old.id;
        delete from gnomon.summary s where s.tenant_id = p_tenant_id and s.id = v_old.id;
      elsif v_old.recorded_from >= t then
        raise exception using errcode = 'serialization_failure',
          message = pg_catalog.format(
            'a later transaction wrote the Summary of Node %s in Scope %s first; retry the write',
            p_node_id, p_scope);
      else
        update gnomon.summary s set recorded_to = t
          where s.tenant_id = p_tenant_id and s.id = v_old.id;
      end if;
    end if;
    insert into gnomon.summary (tenant_id, scope, node_id, content, as_of_valid)
      values (p_tenant_id, p_scope, p_node_id, p_content, p_as_of_valid)
      returning id into v_id;
    insert into gnomon.summary_citation
        (tenant_id, scope, summary_id, episode_id, property, place,
         episode_reference_time, episode_recorded_at)
      select distinct p_tenant_id, p_scope, v_id, c.episode_id, c.property, c.place,
             c.episode_reference_time, c.episode_recorded_at
      from gnomon.derived_citations(p_tenant_id, p_scope, p_episodes, p_properties, p_places) c;
    -- The gap is repaired, so a failure recorded for it ends (#39).
    delete from gnomon.gap_failure f
      where f.tenant_id = p_tenant_id and f.scope = p_scope and f.node_id = p_node_id;
    return v_id;
  end
  $$;

-- Writes a Community of Nodes in a writable Scope of the caller's, with its
-- Summary, and returns its row's ID. Every Node is in that Scope (ADR-0014). The current
-- Communities `p_replaces` names, all of that Scope, are closed, or deleted
-- when the current transaction wrote them. `p_inherits`, one of them or null,
-- passes its lasting ID on to the new row. A null `p_inherits` gives the new
-- row a lasting ID of its own (ADR-0022). `p_erasure_count` is the erasure
-- count of `p_scope` as the writer read it before its inputs (ADR-0054). It
-- is the only count a Community has: each of its Nodes is in `p_scope`, so an
-- Erasure that reaches one reaches that Scope.
create function gnomon.write_community(
  p_tenant_id uuid,
  p_scope text,
  p_replaces uuid[],
  p_inherits uuid,
  p_members uuid[],
  p_content text,
  p_as_of_valid timestamptz,
  p_episodes uuid[],
  p_properties text[],
  p_places text[],
  p_erasure_count bigint
) returns uuid
  language plpgsql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
  declare
    t constant timestamptz := transaction_timestamp();
    v_members uuid[] := array(select distinct m from pg_catalog.unnest(p_members) m order by m);
    v_member uuid;
    v_member_scope text;
    v_old record;
    v_id uuid;
    v_lasting uuid;
  begin
    perform gnomon.require_read_committed();
    perform gnomon.check_write_scope(p_tenant_id, p_scope);
    if pg_catalog.cardinality(v_members) = 0
       or pg_catalog.array_position(v_members, null) is not null then
      raise exception using errcode = '9GW01',
        message = 'a Community holds at least one Node, and names each';
    end if;
    if p_inherits is not null and not (p_inherits = any(coalesce(p_replaces, '{}'))) then
      raise exception using errcode = '9GW01',
        message = pg_catalog.format(
          'Community %s passes its lasting ID on, so the write must replace it', p_inherits);
    end if;
    -- A Node of another Scope is refused below, and its Scope's lock must
    -- not come after a Node's lock.
    perform gnomon.lock_scopes(p_tenant_id, p_scope || array(
      select n.scope from gnomon.node n
      where n.tenant_id = p_tenant_id and n.id = any(v_members)));
    -- Before any member's lock, as in `write_summary`. A linked group holds
    -- the count from its first write.
    perform gnomon.require_erasure_count(p_tenant_id, p_scope, p_erasure_count);
    foreach v_member in array v_members loop
      select l.scope into v_member_scope
        from gnomon.lock_for_write(p_tenant_id, v_member, false) l;
      if v_member_scope <> p_scope then
        raise exception using errcode = '9GW01',
          message = pg_catalog.format(
            'Node %s is in Scope %s, and a Community in Scope %s holds only Nodes of its own '
            'Scope', v_member, v_member_scope, p_scope);
      end if;
    end loop;
    for v_old in
      select r.id, c.recorded_from, c.recorded_to, c.written_in, c.lasting_id
      from (select distinct x as id from pg_catalog.unnest(p_replaces) x where x is not null) r
      left join gnomon.community c
        on c.tenant_id = p_tenant_id and c.scope = p_scope and c.id = r.id
      order by r.id
    loop
      if v_old.recorded_to is distinct from 'infinity' then
        raise exception using errcode = '9GW01',
          message = pg_catalog.format(
            'Community %s is not a current Community of Scope %s the caller sees',
            v_old.id, p_scope);
      end if;
      if v_old.id = p_inherits then
        v_lasting := v_old.lasting_id;
      end if;
      -- Its own only by mark and start time, as in `write_summary`.
      if v_old.written_in = pg_current_xact_id() and v_old.recorded_from = t then
        delete from gnomon.community_citation c
          where c.tenant_id = p_tenant_id and c.scope = p_scope and c.community_id = v_old.id;
        delete from gnomon.community_member m
          where m.tenant_id = p_tenant_id and m.scope = p_scope and m.community_id = v_old.id;
        delete from gnomon.community c where c.tenant_id = p_tenant_id and c.id = v_old.id;
      elsif v_old.recorded_from >= t then
        raise exception using errcode = 'serialization_failure',
          message = pg_catalog.format(
            'a later transaction wrote Community %s first; retry the write', v_old.id);
      else
        update gnomon.community c set recorded_to = t
          where c.tenant_id = p_tenant_id and c.id = v_old.id and c.recorded_to = 'infinity';
        if not found then
          raise exception using errcode = 'serialization_failure',
            message = pg_catalog.format(
              'another transaction replaced Community %s first; retry the write', v_old.id);
        end if;
      end if;
    end loop;
    insert into gnomon.community (tenant_id, scope, lasting_id, content, as_of_valid)
      values (p_tenant_id, p_scope, v_lasting, p_content, p_as_of_valid)
      returning id into v_id;
    insert into gnomon.community_member (tenant_id, scope, community_id, node_id)
      select p_tenant_id, p_scope, v_id, m from pg_catalog.unnest(v_members) m;
    insert into gnomon.community_citation
        (tenant_id, scope, community_id, episode_id, property, place,
         episode_reference_time, episode_recorded_at)
      select distinct p_tenant_id, p_scope, v_id, c.episode_id, c.property, c.place,
             c.episode_reference_time, c.episode_recorded_at
      from gnomon.derived_citations(p_tenant_id, p_scope, p_episodes, p_properties, p_places) c;
    return v_id;
  end
  $$;

-- Ends a current Community of a writable Scope of the caller's with no row
-- to replace it, and records that it ended on purpose (ADR-0022). The gap
-- listing skips such a Community. A Community the current transaction wrote
-- is deleted instead, as a write that replaces it would delete it. It takes
-- the lock of each Node the Community holds, as a write does.
create function gnomon.end_community(
  p_tenant_id uuid,
  p_scope text,
  p_community_id uuid
) returns void
  language plpgsql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
  declare
    t constant timestamptz := transaction_timestamp();
    v_old record;
    v_member uuid;
  begin
    perform gnomon.require_read_committed();
    perform gnomon.check_write_scope(p_tenant_id, p_scope);
    perform gnomon.lock_scopes(p_tenant_id, array[p_scope]);
    select c.recorded_from, c.recorded_to, c.written_in into v_old
      from gnomon.community c
      where c.tenant_id = p_tenant_id and c.scope = p_scope and c.id = p_community_id;
    if not found or v_old.recorded_to <> 'infinity' then
      raise exception using errcode = '9GW01',
        message = pg_catalog.format(
          'Community %s is not a current Community of Scope %s the caller sees',
          p_community_id, p_scope);
    end if;
    for v_member in
      select m.node_id from gnomon.community_member m
      where m.tenant_id = p_tenant_id and m.scope = p_scope and m.community_id = p_community_id
      order by m.node_id
    loop
      perform from gnomon.lock_for_write(p_tenant_id, v_member, false);
    end loop;
    -- Its own only by mark and start time, as in `write_summary`.
    if v_old.written_in = pg_current_xact_id() and v_old.recorded_from = t then
      delete from gnomon.community_citation c
        where c.tenant_id = p_tenant_id and c.scope = p_scope and c.community_id = p_community_id;
      delete from gnomon.community_member m
        where m.tenant_id = p_tenant_id and m.scope = p_scope and m.community_id = p_community_id;
      delete from gnomon.community c where c.tenant_id = p_tenant_id and c.id = p_community_id;
    elsif v_old.recorded_from >= t then
      raise exception using errcode = 'serialization_failure',
        message = pg_catalog.format(
          'a later transaction wrote Community %s first; retry the write', p_community_id);
    else
      update gnomon.community c set recorded_to = t, ended_on_purpose = true
        where c.tenant_id = p_tenant_id and c.id = p_community_id and c.recorded_to = 'infinity';
      if not found then
        raise exception using errcode = 'serialization_failure',
          message = pg_catalog.format(
            'another transaction replaced Community %s first; retry the write', p_community_id);
      end if;
    end if;
  end
  $$;

-- The Summaries of a Node As-of `p_valid_at` and `p_known_at`, one in each
-- of the caller's Scopes that has one, with their Citations. A null
-- `p_known_at` reads the current Summaries. A Summary is found only at a
-- valid-at instant on or after the one it was written for (ADR-0015). It
-- refuses a valid-at of `infinity` or `-infinity`, as Search does (#135,
-- ADR-0010). No `Timestamp` holds either. It is PL/pgSQL so that it can
-- raise: its `SET` clause already kept the SQL function from being inlined.
create function gnomon.read_summaries(
  p_tenant_id uuid,
  p_node_id uuid,
  p_valid_at timestamptz,
  p_known_at timestamptz
) returns table (
    id uuid,
    scope text,
    node_id uuid,
    content text,
    as_of_valid timestamptz,
    recorded_from timestamptz,
    recorded_to timestamptz,
    cited_episodes uuid[],
    cited_properties text[],
    cited_places text[]
  )
  language plpgsql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    if not pg_catalog.isfinite(p_valid_at) then
      raise exception using errcode = 'invalid_parameter_value',
        message = pg_catalog.format('a read of Summaries needs a finite valid-at instant, not %s',
                                    p_valid_at);
    end if;
    return query
      select s.id, s.scope, s.node_id, s.content, s.as_of_valid, s.recorded_from,
             nullif(s.recorded_to, 'infinity'),
             coalesce(c.episodes, '{}'), coalesce(c.properties, '{}'), coalesce(c.places, '{}')
      from gnomon.summary s
      cross join lateral (
        select pg_catalog.array_agg(x.episode_id order by x.episode_id, x.property, x.place) as episodes,
               pg_catalog.array_agg(x.property order by x.episode_id, x.property, x.place) as properties,
               pg_catalog.array_agg(x.place order by x.episode_id, x.property, x.place) as places
        from gnomon.summary_citation x
        where x.tenant_id = s.tenant_id and x.scope = s.scope and x.summary_id = s.id
      ) c
      where s.tenant_id = p_tenant_id and s.node_id = p_node_id
        and s.as_of_valid <= p_valid_at
        and case
              when p_known_at is null then s.recorded_to = 'infinity'
              else s.recorded_from <= p_known_at and s.recorded_to > p_known_at
            end
      order by s.scope;
  end
  $$;

-- The Communities that hold a Node As-of `p_valid_at` and `p_known_at`, with
-- their Nodes and Citations, as `gnomon.read_summaries` reads Summaries, and
-- with the same refusal of an infinite valid-at.
create function gnomon.read_communities(
  p_tenant_id uuid,
  p_node_id uuid,
  p_valid_at timestamptz,
  p_known_at timestamptz
) returns table (
    id uuid,
    lasting_id uuid,
    scope text,
    members uuid[],
    content text,
    as_of_valid timestamptz,
    recorded_from timestamptz,
    recorded_to timestamptz,
    cited_episodes uuid[],
    cited_properties text[],
    cited_places text[]
  )
  language plpgsql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    if not pg_catalog.isfinite(p_valid_at) then
      raise exception using errcode = 'invalid_parameter_value',
        message = pg_catalog.format('a read of Communities needs a finite valid-at instant, not %s',
                                    p_valid_at);
    end if;
    return query
      select k.id, k.lasting_id, k.scope,
             array(select m.node_id from gnomon.community_member m
                   where m.tenant_id = k.tenant_id and m.scope = k.scope and m.community_id = k.id
                   order by m.node_id),
             k.content, k.as_of_valid, k.recorded_from, nullif(k.recorded_to, 'infinity'),
             coalesce(c.episodes, '{}'), coalesce(c.properties, '{}'), coalesce(c.places, '{}')
      from gnomon.community_member h
      join gnomon.community k
        on k.tenant_id = h.tenant_id and k.scope = h.scope and k.id = h.community_id
      cross join lateral (
        select pg_catalog.array_agg(x.episode_id order by x.episode_id, x.property, x.place) as episodes,
               pg_catalog.array_agg(x.property order by x.episode_id, x.property, x.place) as properties,
               pg_catalog.array_agg(x.place order by x.episode_id, x.property, x.place) as places
        from gnomon.community_citation x
        where x.tenant_id = k.tenant_id and x.scope = k.scope and x.community_id = k.id
      ) c
      where h.tenant_id = p_tenant_id and h.node_id = p_node_id
        and k.as_of_valid <= p_valid_at
        and case
              when p_known_at is null then k.recorded_to = 'infinity'
              else k.recorded_from <= p_known_at and k.recorded_to > p_known_at
            end
      order by k.scope, k.id;
  end
  $$;

-- The current Communities of a Scope, with their Nodes and Citations, as
-- `gnomon.read_communities` returns them, in order of ID. The Pipeline matches a
-- new partition to them (ADR-0022). A Scope the caller cannot see has none.
create function gnomon.read_scope_communities(
  p_tenant_id uuid,
  p_scope text
) returns table (
    id uuid,
    lasting_id uuid,
    scope text,
    members uuid[],
    content text,
    as_of_valid timestamptz,
    recorded_from timestamptz,
    recorded_to timestamptz,
    cited_episodes uuid[],
    cited_properties text[],
    cited_places text[]
  )
  language sql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
    select k.id, k.lasting_id, k.scope,
           array(select m.node_id from gnomon.community_member m
                 where m.tenant_id = k.tenant_id and m.scope = k.scope and m.community_id = k.id
                 order by m.node_id),
           k.content, k.as_of_valid, k.recorded_from, nullif(k.recorded_to, 'infinity'),
           coalesce(c.episodes, '{}'), coalesce(c.properties, '{}'), coalesce(c.places, '{}')
    from gnomon.community k
    cross join lateral (
      select pg_catalog.array_agg(x.episode_id order by x.episode_id, x.property, x.place) as episodes,
             pg_catalog.array_agg(x.property order by x.episode_id, x.property, x.place) as properties,
             pg_catalog.array_agg(x.place order by x.episode_id, x.property, x.place) as places
      from gnomon.community_citation x
      where x.tenant_id = k.tenant_id and x.scope = k.scope and x.community_id = k.id
      offset 0
    ) c
    where k.tenant_id = p_tenant_id and k.scope = p_scope and k.recorded_to = 'infinity'
    order by k.id
  $$;

-- The Summaries of the Nodes of a Scope in that Scope As-of `p_valid_at` and
-- `p_known_at`, one call in place of a read for each Node, as
-- `gnomon.read_summaries` returns them, in order of Node. It refuses an
-- infinite valid-at as that does.
create function gnomon.read_scope_summaries(
  p_tenant_id uuid,
  p_scope text,
  p_valid_at timestamptz,
  p_known_at timestamptz
) returns table (
    id uuid,
    scope text,
    node_id uuid,
    content text,
    as_of_valid timestamptz,
    recorded_from timestamptz,
    recorded_to timestamptz,
    cited_episodes uuid[],
    cited_properties text[],
    cited_places text[]
  )
  language plpgsql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    if not pg_catalog.isfinite(p_valid_at) then
      raise exception using errcode = 'invalid_parameter_value',
        message = pg_catalog.format('a read of Summaries needs a finite valid-at instant, not %s',
                                    p_valid_at);
    end if;
    return query
      select s.id, s.scope, s.node_id, s.content, s.as_of_valid, s.recorded_from,
             nullif(s.recorded_to, 'infinity'),
             coalesce(c.episodes, '{}'), coalesce(c.properties, '{}'), coalesce(c.places, '{}')
      from gnomon.summary s
      cross join lateral (
        select pg_catalog.array_agg(x.episode_id order by x.episode_id, x.property, x.place) as episodes,
               pg_catalog.array_agg(x.property order by x.episode_id, x.property, x.place) as properties,
               pg_catalog.array_agg(x.place order by x.episode_id, x.property, x.place) as places
        from gnomon.summary_citation x
        where x.tenant_id = s.tenant_id and x.scope = s.scope and x.summary_id = s.id
        offset 0
      ) c
      where s.tenant_id = p_tenant_id and s.scope = p_scope
        and s.as_of_valid <= p_valid_at
        and case
              when p_known_at is null then s.recorded_to = 'infinity'
              else s.recorded_from <= p_known_at and s.recorded_to > p_known_at
            end
      order by s.node_id;
  end
  $$;

-- The Edge Versions of a Scope As-of `p_valid_at` and `p_known_at`: those of
-- the Scope's Edges whose two Nodes are both in the Scope, that are current
-- in Recorded time (or were at `p_known_at`) and hold at `p_valid_at`, with
-- their Sentences. An Edge from a Node to itself is left out. The Pipeline
-- builds the graph its Community detector reads from them (ADR-0022). It
-- joins each Edge to its Versions and Sentences by a keyed lookup in a lateral
-- subquery with `offset 0`, as CODING_STANDARDS.md asks. It refuses an
-- infinite valid-at as `gnomon.read_summaries` does.
create function gnomon.read_scope_edges(
  p_tenant_id uuid,
  p_scope text,
  p_valid_at timestamptz,
  p_known_at timestamptz
) returns table (
    version_id uuid,
    edge_id uuid,
    kind text,
    source_id uuid,
    target_id uuid,
    recorded_from timestamptz,
    sentence text
  )
  language plpgsql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    if not pg_catalog.isfinite(p_valid_at) then
      raise exception using errcode = 'invalid_parameter_value',
        message = pg_catalog.format('a read of Edges needs a finite valid-at instant, not %s',
                                    p_valid_at);
    end if;
    return query
      select v.id, e.id, e.kind, e.source_id, e.target_id, v.recorded_from, st.sentence
      from gnomon.edge e
      cross join lateral (
        select x.id, x.recorded_from from gnomon.version x
        where x.tenant_id = e.tenant_id and x.scope = e.scope and x.edge_id = e.id
          and x.valid_from <= p_valid_at and x.valid_to > p_valid_at
          and case
                when p_known_at is null then x.recorded_to = 'infinity'
                else x.recorded_from <= p_known_at and x.recorded_to > p_known_at
              end
        offset 0
      ) v
      left join lateral (
        select s.sentence from gnomon.sentence s
        where s.tenant_id = e.tenant_id and s.scope = e.scope and s.version_id = v.id
        offset 0
      ) st on true
      where e.tenant_id = p_tenant_id and e.scope = p_scope and e.source_id <> e.target_id
        and exists (select from gnomon.node n
                    where n.tenant_id = e.tenant_id and n.id = e.source_id and n.scope = p_scope)
        and exists (select from gnomon.node n
                    where n.tenant_id = e.tenant_id and n.id = e.target_id and n.scope = p_scope)
      order by e.id, v.id;
  end
  $$;

-- One Community by ID, As-of `p_valid_at` and `p_known_at`, with the columns
-- of `gnomon.read_communities`: no row when the caller cannot see it or it
-- was not held then. It lets a caller read the Community a Search found.
create function gnomon.read_community(
  p_tenant_id uuid,
  p_community_id uuid,
  p_valid_at timestamptz,
  p_known_at timestamptz
) returns table (
    id uuid,
    lasting_id uuid,
    scope text,
    members uuid[],
    content text,
    as_of_valid timestamptz,
    recorded_from timestamptz,
    recorded_to timestamptz,
    cited_episodes uuid[],
    cited_properties text[],
    cited_places text[]
  )
  language plpgsql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    if not pg_catalog.isfinite(p_valid_at) then
      raise exception using errcode = 'invalid_parameter_value',
        message = pg_catalog.format('a read of a Community needs a finite valid-at instant, not %s',
                                    p_valid_at);
    end if;
    return query
      select k.id, k.lasting_id, k.scope,
             array(select m.node_id from gnomon.community_member m
                   where m.tenant_id = k.tenant_id and m.scope = k.scope and m.community_id = k.id
                   order by m.node_id),
             k.content, k.as_of_valid, k.recorded_from, nullif(k.recorded_to, 'infinity'),
             coalesce(c.episodes, '{}'), coalesce(c.properties, '{}'), coalesce(c.places, '{}')
      from gnomon.community k
      cross join lateral (
        select pg_catalog.array_agg(x.episode_id order by x.episode_id, x.property, x.place) as episodes,
               pg_catalog.array_agg(x.property order by x.episode_id, x.property, x.place) as properties,
               pg_catalog.array_agg(x.place order by x.episode_id, x.property, x.place) as places
        from gnomon.community_citation x
        where x.tenant_id = k.tenant_id and x.scope = k.scope and x.community_id = k.id
        offset 0
      ) c
      where k.tenant_id = p_tenant_id and k.id = p_community_id
        and k.as_of_valid <= p_valid_at
        and case
              when p_known_at is null then k.recorded_to = 'infinity'
              else k.recorded_from <= p_known_at and k.recorded_to > p_known_at
            end;
  end
  $$;

insert into gnomon.schema_version (version, name) values (3, '0003_reads_and_writes');
