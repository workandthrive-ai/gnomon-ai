-- gnomon 0005: Erasure. Erase Episode, the Erasure of a Node, an Edge or a
-- Scope, and the list of the Episodes behind a Node (ADR-0003, ADR-0009).
--
-- Erase Episode. Erasure physically deletes an Episode and leaves no tombstone (ADR-0003).
-- In one transaction it deletes the Episode, its Contributions, its
-- statements, its Citations and every Version derived from it alone. It then
-- recomputes every surviving Version the Episode touched, current and
-- closed, from the Contributions that remain (ADR-0007). It is the only route
-- that deletes or rewrites committed history.
--
-- Who runs it. The four Erasure functions are SECURITY DEFINER, owned by
-- `gnomon_eraser`, a NOLOGIN role that owns no table, cannot bypass RLS and
-- has no members (ADR-0009, #83). Its policies check the Tenant against
-- `gnomon.tenant_id()` and nothing else. So an Erasure removes what depends
-- on what it erases in every Scope of the caller's Tenant, even a Scope the
-- caller may not write or read. It removes nothing of another Tenant. The
-- files grant the four to no caller role: each deployment grants them to
-- the roles it chooses.
--
-- Since no policy limits an Erasure to the caller's Scopes, each function
-- checks them itself:
--
--   * The Scope of the named Episode, Node or Edge, or the named Scope, must
--     be one the caller may read (`gnomon.allowed_scopes()`) and write
--     (`gnomon.writable_scopes()`, #81), which
--     `gnomon.require_writable_scope` checks. One it cannot read, or is not
--     known to read, gets the error an absent one gets, so a caller learns
--     nothing of a hidden Scope. One it may only read is refused with
--     `insufficient_privilege`.
--   * A result names only Nodes and Edges in Scopes the caller can read.
--   * Every other query names its Scope, or reads by IDs that came from a
--     row of the named Scope, so the Tenant policy alone never widens what
--     the named item is.
--
-- The accepted cost is that a bug in an Erasure could remove rows in
-- another Scope of the same Tenant. Another Tenant's rows stay out of reach
-- of every query an Erasure runs, because the policies check the Tenant.
--
-- Recompute is replay, from prototype 4 (`prototype/recompute-cost`,
-- FINDINGS.md). For each Node and Edge the Episode touched:
--
--   1. T0 is the earliest Recorded time at which the Episode touched it.
--      History before T0 owes nothing to the Episode and stays as it is.
--   2. The Episode's rows are deleted (`gnomon.erase_episode_rows`).
--   3. Every Version recorded from T0 on is deleted, with its Citations.
--      A statement of another Episode that names one of them, the Version
--      an End of validity ended or a Retraction retracted, names none from
--      then on, so no row names a Version the Erasure deleted (#335). The
--      statement's Contributions stay, so it still takes effect.
--      Every Version current at T0 is reopened and loses the Citations added
--      from T0 on. The Node or Edge now stands as it stood just before T0.
--   4. Every Recorded time from T0 on at which something that remains was
--      written to the Node or Edge is a step. Each step runs the write
--      path's merge, `gnomon.merge_versions`, at that Recorded time. It
--      merges over the Valid time that step's write named and reads only the
--      rows recorded by then. The merge takes no rule: each value and each
--      bound statement is merged under the rule its row recorded (ADR-0055),
--      so the replay reads no rule history and chooses what the write chose.
--
-- An Erasure deletes the Episode's rows and merges again from what remains.
-- Another Episode's End of validity stores only its own instant and borrows
-- the end of the Version it ends from the Episodes that stated that end
-- (ADR-0058). Once the erased Episode was the last of them, the ending has
-- no end and covers all later time, where without the Episode it would have
-- ended where the Version did. Another Episode's Correction loses a bound it
-- borrowed the same way, and is left with the wider one its Episode stated, if
-- it stated one. So the result is not always the history as
-- if the Episode had never existed. When another Episode's End of validity ended a
-- Version the erased Episode contributed to, it still applies to what
-- remains. Without the Episode, that instant can fall where no Version held,
-- and the Store would then have refused the End of validity. ADR-0031's T1b
-- states when the two readings agree. The checked `example` beside T1b in
-- `lean/GnomonModel/Theorems.lean` at the `archive/lean-reference-model`
-- tag shows a case where they differ.
--
-- A statement that lost to a value the erased Episode alone supplied, such as
-- a lower-Authority End of validity, takes effect at the step that recorded
-- it, because the merge no longer finds the value it lost to. Erasing the
-- Episode behind a Retraction makes the retracted Version current again,
-- because the Retraction's null Contributions are gone. As-of reads at a
-- past known-at instant are stable except across an Erasure, which rewrites
-- Recorded-time history (ADR-0007).
--
-- Retract Version records the Episodes behind the Version it retracts, in
-- `gnomon.retracted_version_episode`: each Episode with a Citation of that
-- Version when the Retraction was written, and each that the Version should
-- have cited and did not (#587). An Erasure deletes the erased Episode's rows
-- there. Another Episode's Retraction that has no row left there is deleted
-- with it, with its Contributions. Nothing that remains supplied the Version
-- it retracted. It borrowed that Version's bounds from the Episodes that
-- stated them, so with them gone it would cover all time and blank other
-- values (ADR-0058). Retract Episode leaves such a Retraction in place, and no
-- merge counts it (`gnomon.retractions_with_nothing_left`, see 0003). The rule
-- reads those rows and not the Version's Citations, because a replay may have
-- deleted the Version. So a Retraction stays while any Episode behind it
-- remains, whether or not the Version still exists (#346). An Episode that
-- cited the Version only after the Retraction was written does not keep it. A
-- bound statement of another Episode about the erased Episode's Contributions
-- goes too. Another Episode's End of validity stays, because the instant it
-- states is its own, and it takes effect once the values it lost to are gone.
-- The end it borrowed is a bound statement owned by each Episode that supplied
-- it, and goes with that Episode (ADR-0058). A Retraction that stays loses a
-- bound it borrowed the same way, and covers more time.
--
-- A Citation of a retracted Episode counts as a Citation of another Episode.
-- The replay applies an Episode Retraction at the step that recorded it: from
-- that step on the merge counts none of the retracted Episode's
-- Contributions or bound statements, as on the write path (#258). So a
-- retracted Episode's value is never left current because Erasure removed
-- the Episode that corroborated or outranked it.
--
-- Erasure also deletes what was derived from the text of every Version it
-- deletes or recomputes, which is every Version of an affected Node or Edge
-- held at or after T0: its search text, token rows and name rows, the full
-- vectors no other row uses, and the Sentence of each such Edge Version
-- (ADR-0013). The Store writes the search text of a Version that survives
-- again from its text as it stands, and the Pipeline writes the rest.
--
-- A Summary or a Community may repeat what an Edge said and cite no erased
-- Episode, because a Node Summary is written from the Sentences of the Node's
-- Edges (ADR-0054). So every Erasure that erases an Edge also removes the
-- Summaries of the Nodes at both ends of it and the Communities that hold
-- them, current and closed, in every Scope of the Tenant
-- (`gnomon.erase_reached_texts`). The texts of those Nodes' other neighbours
-- never drew on that Edge and stay.
--
-- A Sentence is written with the names of both ends of its Edge and cites
-- neither. So a name is all of a Node that another Node's text holds without
-- a Citation. When Erase Episode leaves a name a Node held before in none of
-- its remaining Versions, current or closed, the same reach also removes the
-- Sentences of the Node's Edges, its own Summaries, its neighbours' and the
-- Communities that hold any of them (`gnomon.held_names`). Aliases are not
-- names here, because no Sentence is written with one. A Node that keeps
-- every name is reached only as an end of an erased Edge: reaching the
-- neighbours of every Node recomputed would delete most Sentences, since a
-- busy Node is in most Episodes (ADR-0054).
--
-- A writer may have read what an Erasure removes and not yet written the
-- text it makes of it. So every Erasure advances the erasure count of each
-- Scope whose lock it holds (`gnomon.advance_erasure_counts`), and the Store
-- refuses a Sentence, a Summary or a Community written from an older count
-- (ADR-0054). Those Scopes are all that such a writer could have read from,
-- and for a Summary they include its Node's Scope. They include a
-- Scope that holds no text yet, and for Erase Episode each Scope it would
-- reach were every Node the Episode touched to lose a name.
--
-- A Node or Edge the Episode touched that is left with no Contribution, and
-- so with no Version, is erased with it. A Node left so stays as a bare
-- identity while any Edge joins it, and is erased with its last Edge
-- (ADR-0007). An endpoint of an Edge the Erasure erases goes too when nothing
-- is left of it: no Contribution, statement or Version and no other Edge. Its
-- Summaries and the Communities that held it are gone by then. That holds in
-- whichever Scope the Node is, so the same request removes the same rows for
-- every caller (ADR-0007). A Node no Edge joins and the Episode never touched
-- is left alone, bare or not.
--
-- Locks (ADR-0007, ADR-0052). An Erasure takes these, for the rest of its
-- transaction:
--
--   1. in shared mode, the advisory lock (`gnomon.scope_lock_key`) of the
--      Episode's Scope and of every Scope its reach could write to, in order
--      of their keys (`gnomon.lock_scopes`). Which Nodes lose a name is known
--      only after the replay, so it takes them as if every Node the Episode
--      touched lost one: the Scopes of the Edges that join those Nodes, of
--      their neighbours and of the Summaries of any of them, and the same
--      for both ends of every Edge the Episode touched, which may be erased
--      with its Edge. Every write takes the lock of each Scope it writes to
--      before any other, and Erase Scope holds its own in exclusive mode;
--   2. in exclusive mode, the lock of the erasure count
--      (`gnomon.erasure_count_lock_key`) of each Scope of step 1, in order of
--      the locks' keys (`gnomon.advance_erasure_counts`). A write of
--      generated text that checks the count holds this lock in shared mode to
--      its commit, so the Erasure waits for each such write in flight, and
--      then sees what it stored. The write takes it before its Edge's or
--      Nodes' locks, too. So a transaction that stores several texts of one
--      Scope holds the count when it takes each later Edge or Node, and an
--      Erasure that waits for the count holds none it could want;
--   3. the advisory lock of the Episode's ID, which Retract Episode also
--      takes;
--   4. the advisory lock (`gnomon.node_lock_key`) of every Node and Edge the
--      Episode touched and of both endpoints of every such Edge, in order of
--      their IDs, so two Erasures, or an Erasure and a Retract Episode,
--      cannot deadlock on these locks;
--   5. the Episode's row FOR UPDATE. A write takes its Node's or Edge's lock
--      and then, through a Contribution's foreign key, a share lock on the
--      Episode's row, so this is the same order. Taking the row waits for
--      every write citing the Episode that is still running. The Erasure
--      then locks whatever those writes touched, and from then on a write
--      that cites the Episode waits for the Erasure and fails its foreign key.
--
-- A Scope that the Erasure finds it reaches only after its Scope locks, such
-- as that of an endpoint of an Edge written meanwhile, fails it with a
-- serialization failure (`gnomon.refuse_further_scope`), because the Scope's
-- lock would come out of order. Erase Episode takes no lock of a neighbour of
-- a Node it touched, so it checks the Scopes of the Summaries again when it
-- deletes them.
--
-- Then, for each full vector its deleted texts used, it takes the advisory
-- lock of that vector, in order of Scope and hash (`gnomon.embedding_lock_key`,
-- see 0004), whether or not another row still appears to use it. It does so
-- once, after every lock above and before it reopens or replays any Version,
-- because a reopened or replayed Version that has one of those texts takes
-- its full vector. Only after the reopen and the replay does it delete the
-- full vectors nothing uses (`gnomon.delete_unused_embeddings`), so one whose
-- text a kept Version still has stays (#191). The texts that drew on an
-- erased Edge or a lost name are known only once the replay shows which
-- Edges and names go, so `gnomon.delete_unused_embeddings` locks their full
-- vectors then, those that another row still appears to use.
--
-- Two Erasures do not deadlock on full vectors: one that uses a full vector of
-- a Scope holds the lock of that Scope's erasure count, so the other waits for
-- its commit before it deletes or replays anything. An Erasure can deadlock
-- with a call that stores an embedding. The call gives its bits to a row a race left
-- without them, and waits for a name row the Erasure deleted. The Erasure
-- waits to delete the full vector. PostgreSQL rolls one of the two back in
-- full, and the paragraph on conflicts below says who runs it again (#131).
-- 0004 says which cases were run and which were only read.
--
-- Every write to a Node or Edge takes that Node's or Edge's lock, and
-- creating an Edge takes the locks of both its endpoints, in order of their
-- IDs. A write to an affected Node therefore waits until the Erasure
-- commits. A Sentence, Summary or Community written in a Scope of step 1
-- waits for it at the erasure count, and is then refused. Any other write to an unaffected one
-- does not wait for these locks, but it can wait for a full vector until the
-- Erasure commits. It does when it takes a full vector the Erasure has
-- deleted. An Edge cannot join
-- a Node while an Erasure decides whether to erase it. Reads never wait.
-- A transaction that writes several Nodes takes their locks in the order it
-- writes them, one that writes to several Scopes takes their locks as it
-- goes, and one that writes a Node or an Edge, or ends a Community, and
-- then writes generated text takes the count's lock after theirs. Each can still deadlock with an Erasure. Postgres detects the
-- deadlock and rolls one of them back in full.
--
-- Conflicts and the isolation level (ADR-0026, #132). A deadlock (40P01) or
-- a serialization failure (40001) rolls a transaction back, and whoever
-- opened it runs it again. For a single Store call the Store does, up to 8
-- times. The holder of a Store `Transaction` gets `Error::Conflict` and runs
-- its whole transaction again. So does a caller of raw SQL, on the Postgres
-- error. The locks above are followed by reads that must see what the
-- transaction that held each lock committed. So every Erasure calls
-- `gnomon.require_read_committed()` first. At REPEATABLE READ or
-- SERIALIZABLE it fails with 9GI01 and changes nothing.
--
-- Each advisory lock is an entry in the server's shared lock table, which
-- holds `max_locks_per_transaction * (max_connections +
-- max_prepared_transactions)` entries for every session together. One
-- transaction may hold more than `max_locks_per_transaction` while the table
-- has room. An Erase Episode holds one advisory lock for each Scope it
-- locks and one for that Scope's erasure count, one for the Episode, one for
-- each Node and Edge it touched, one for
-- each endpoint of those Edges and one for each full vector it locks, beside
-- its ordinary table locks. An Erasure that
-- needs more than the table has free fails with SQLSTATE 53200 (out of shared
-- memory). It rolls back and erases nothing. The locks are not batched,
-- because a batch would have to commit, and an Erasure is one transaction. A
-- deployment that erases Episodes cited across many thousands of Nodes, or
-- texts that share many thousands of full vectors with other rows, raises
-- `max_locks_per_transaction` first.
--
-- No caller writes a table, and the writer role's policies refuse every
-- delete or rewrite of committed history (#81). Erasure writes it because
-- it runs as `gnomon_eraser`, whose policies have no such condition, and
-- passes the triggers that check a write. `gnomon.running_as_eraser()` is
-- true only when the current user is that role. No caller role can become
-- it, because it has no members and never logs in, and no setting a caller
-- can change affects the check. The
-- Versions, Citations, statements and Contributions the replay writes carry
-- the Recorded times of the steps they replay. Their transaction mark,
-- `written_in`, and the `closed_in` of each Version the replay closes are
-- '0', which no transaction ever has. So no transaction, not even the
-- Erasure's own, may delete or reopen them afterwards.
--
-- An Erasure runs in a transaction of its own. It refuses to erase when its
-- transaction already wrote to a Node or Edge the Episode touched. It fails
-- with a serialization failure when a transaction that started later wrote
-- one first. The paragraph on conflicts above says who runs it again.
--
-- Erasure reaches the tables beyond the graph's own in five places, and
-- only there, but for the requests for `maintain` that the triggers at the
-- end of this file write:
--
--   `gnomon.advance_erasure_counts`
--                                the erasure count of each Scope it reaches,
--                                which it advances and never deletes.
--   `gnomon.erase_episode_rows`  every row that names the Episode: stage
--                                records and usage counts, Passages with
--                                their words and BM25 counts, and Summaries
--                                and Communities with their Citations.
--   `gnomon.erase_version_text`  every row derived from a Version's text:
--                                its search text, with its bits, token rows
--                                and BM25 counts, name rows and Sentences.
--   `gnomon.erase_reached_texts`
--                                the Summaries and Communities that drew on
--                                an erased Edge or a lost name, with their
--                                Citations, members, search texts and token
--                                rows, and the Sentences that hold a lost
--                                name. It writes the search text of the
--                                Edge Versions those leave again.
--   `gnomon.delete_unused_embeddings`
--                                the full vectors that only the rows deleted
--                                in the three above used and that no Version
--                                it reopens or replays takes again.
--                                `gnomon.erase_episode` calls it once.
--
-- Erase a Node, an Edge or a Scope. Erasure physically deletes what it names
-- and leaves no tombstone (ADR-0003, GLOSSARY.md: Erasure). Beside Erase
-- Episode there are three more:
--
--   gnomon.erase_node(tenant, node)    the Node, its Versions, Contributions,
--                                      statements and Citations, and every
--                                      Edge that joins it.
--   gnomon.erase_edge(tenant, edge)    the Edge, its Versions, Contributions,
--                                      statements, Citations and Sentences.
--   gnomon.erase_scope(tenant, scope)  every row in the Scope, its Episodes
--                                      among them, and every Edge of another
--                                      Scope that joins one of its Nodes.
--
-- Each erased Edge goes as in Erase Episode: what drew on it (above), its
-- rows, the Sentence of each of its Versions (ADR-0013), and then each
-- endpoint it leaves with nothing. Such an endpoint is erased when no row
-- names it and no other Edge joins it, in whichever Scope it is, as after
-- Erase Episode. The result names it only when the caller can read its Scope.
--
-- None of them recomputes anything, because no Version that survives was
-- derived from what they erase. A Contribution, statement or Citation names an
-- Episode of its own Node's or Edge's Scope. So an Episode that a Scope's
-- Erasure deletes touched only that Scope's Nodes and Edges. A Node's Versions
-- owe nothing to its Edges. The Episodes that wrote an erased Node or Edge
-- stay, apart from a Scope's own. A statement of another Episode about an
-- erased Node or Edge is that Node's or Edge's, so it goes with it.
--
-- An Edge lives in one Scope and may join a Node in any Scope of the Tenant
-- that its writer could see. Erasing a Node, or the Nodes of a Scope, erases
-- every Edge that joins them, whatever the Edge's Scope, even one the caller
-- cannot see, because the foreign key on the Node would refuse the Node's
-- delete while it stood. It erases every Summary of them in every Scope and
-- every Community that holds one. Erasing a Scope removes nothing else outside
-- it but those Edges' rows, the Summaries and Communities of its Nodes and of
-- the ends of the Edges it erases, and the endpoints those Edges leave with
-- nothing.
--
-- Like Erase Episode these three are SECURITY DEFINER, owned by
-- `gnomon_eraser`, and granted to no caller role. The Node, Edge or Scope
-- must be one the caller can read and write, as the header says.
--
-- Locks (ADR-0007, ADR-0052), in this order:
--
--   1. the advisory lock (`gnomon.scope_lock_key`) of each Scope it writes
--      to, in order of their keys: those of the Nodes and Edges it erases,
--      of the Edges' endpoints and of the Summaries of those Nodes and
--      endpoints (`gnomon.reached_scopes`). Erase Scope takes the lock of the
--      Scope it erases in exclusive mode, so every write to it waits, and the
--      others in shared mode, as Erase Node and Erase Edge take all of
--      theirs;
--   2. in exclusive mode, the lock of the erasure count of each Scope of
--      step 1 (`gnomon.advance_erasure_counts`), as Erase Episode does;
--   3. the advisory lock (`gnomon.node_lock_key`) of every Node and Edge it
--      erases and of both endpoints of every such Edge, in order of their
--      IDs. A write to one of them, and an Edge that would join one, waits
--      until the Erasure commits. Erase Scope takes none for the Episodes,
--      Nodes and Edges of its own Scope, which its Scope lock covers, so the
--      number of locks it holds does not grow with its Scope. It takes them
--      for what reaches in from other Scopes: the Edges that join its Nodes,
--      and the endpoints of the Edges it erases;
--   4. the advisory lock (`gnomon.embedding_lock_key`) of each full vector
--      its deleted texts used that another row still appears to use, once,
--      in order of Scope and hash. Erase Episode locks every one, used or
--      not, because it replays; these replay nothing.
--
-- Each lock step re-reads what it erases, since a write that held a lock
-- first may have added an Edge, and locks what is new until nothing is. A
-- Scope found only after the Scope locks fails the Erasure with a
-- serialization failure, because its lock would come out of order. So two
-- Erase Scopes of Scopes that Edges join do not deadlock on their Scope
-- locks: one waits for the other. The paragraph on conflicts above says who
-- runs an Erasure again. Each advisory lock is an entry in the shared lock
-- table, as Erase Episode's locks are: an Erasure that needs more than the
-- table has free fails with SQLSTATE 53200 and erases nothing.
--
-- A write that arrives during an Erase Scope waits, and then goes ahead,
-- unless it reaches its statement timeout first. What it adds lands in the
-- Scope, and one that names something erased is refused. So an application
-- stops recording for a user before it erases their Scopes.
--
-- An Erasure tells the caller only of what it can see. Its result names the
-- Nodes and Edges it erased in the caller's Scopes, and not those of other
-- Scopes, so a caller learns no ID from a Scope it cannot see.
--
-- Unlike Erase Episode, these Erasures run in any transaction and need no
-- check that a later transaction wrote first. They replay nothing and keep no
-- history of what they erase: every row of it goes, whoever wrote it and
-- whenever. A write that still holds a lock commits first, and the Erasure
-- then erases what it wrote too.
--
-- Copies of the erased bytes stay in dead tuples and index pages until
-- Postgres vacuums the tables (ADR-0003).
--
-- These Erasures reach the tables beyond the graph's own in six places, and
-- only there, but for the same requests for `maintain`:
--
--   `gnomon.advance_erasure_counts`
--                                  the erasure count of each Scope they
--                                  reach, which they advance. That of an
--                                  erased Scope stays too.
--   `gnomon.erase_reached_texts`   the Summaries and Communities that drew on
--                                  an erased Node or Edge, with their
--                                  Citations and members.
--   `gnomon.erase_versioned_rows`  every row of a Node or an Edge: name and
--                                  Alias rows among them. There is no
--                                  adjacency table: Search's neighbourhood
--                                  reads the Edges and their Versions
--                                  (ADR-0010).
--   `gnomon.erase_version_text`    every row derived from a Version's text.
--   `gnomon.erase_episode_rows`    every row that names an Episode, which a
--                                  Scope's Erasure calls for each of its
--                                  Episodes.
--   `gnomon.delete_unused_embeddings`
--                                  the full vectors that only the rows
--                                  deleted in the four above used.
--                                  `gnomon.erase_graph` calls it once.
--
-- Every table of the graph has the `<table>_eraser` policy of 0001, so an
-- Erasure reaches it in every Scope of the Tenant. A table added later
-- needs it too.
--
-- The Episodes behind a Node. Erase Node and Erase Edge keep the Episodes,
-- so a person's name can remain in an Episode's text after their Node is
-- erased (ADR-0003). `gnomon.list_node_episodes` lists each Episode once,
-- with its Scope, that the Node or an Edge that joins it was derived from:
-- the Contributions, statements and bound statements of the Node and of
-- each such Edge, the Citations of their Versions, current and closed, and
-- the Citations of the Node's Summaries, current and closed. Communities are
-- left out, because they cite Episodes about other Nodes too. It is an
-- invoker, so it lists only what the caller can read: a worker reads one
-- Scope, and the call is repeated for each.

-- During an Erasure a Version still changes only in its Recorded-time end.
-- One the replay closes is marked closed by no transaction, and one it
-- reopens is open again.
create function gnomon.version_erasure_update() returns trigger
  language plpgsql security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    if (new.tenant_id, new.scope, new.id, new.node_id, new.edge_id, new.props, new.valid_from,
        new.valid_from_precision, new.valid_to, new.valid_to_precision, new.recorded_from,
        new.written_in)
      is distinct from
       (old.tenant_id, old.scope, old.id, old.node_id, old.edge_id, old.props, old.valid_from,
        old.valid_from_precision, old.valid_to, old.valid_to_precision, old.recorded_from,
        old.written_in)
    then
      raise exception using errcode = 'insufficient_privilege',
        message = 'a Version is immutable apart from the end of its Recorded time';
    end if;
    new.closed_in := case when new.recorded_to = 'infinity' then null else '0'::xid8 end;
    return new;
  end
  $$;

create trigger version_erasure_update before update on gnomon.version
  for each row when (gnomon.running_as_eraser())
  execute function gnomon.version_erasure_update();

-- Erasure (ADR-0003). Every row derived from the text of a Version an
-- Erasure deletes or recomputes goes: its search text and token rows, its
-- name rows and its Sentence. It returns the texts whose full vectors they
-- used. So does every function below that deletes such rows, and each
-- Erasure passes all of them to `gnomon.delete_unused_embeddings` once (see
-- Locks in the header).
create function gnomon.erase_version_text(p_tenant_id uuid, p_versions uuid[])
  returns gnomon.scoped_hash[]
  language plpgsql volatile security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    delete from gnomon.sentence s
      where s.tenant_id = p_tenant_id and s.version_id = any(p_versions);
    return gnomon.delete_search_texts(p_tenant_id, p_versions);
  end
  $$;

-- Deletes the Episode and every row that names it: its rows among the
-- Episodes behind a Retraction, another Episode's Retraction that has none
-- of those left (see the header) and the bound statements about that
-- Retraction's Contributions, the bound statements about its own
-- Contributions, its Contributions, statements, Citations and retraction
-- mark, its stage records and usage counts, its Passages and their words,
-- and the Summaries and Communities that cite it.
create function gnomon.erase_episode_rows(p_tenant_id uuid, p_episode_id uuid)
  returns gnomon.scoped_hash[]
  language plpgsql volatile security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    v_texts gnomon.scoped_hash[];
    v_retractions bigint[];
  begin
    with gone as (
      delete from gnomon.retracted_version_episode r
        where r.tenant_id = p_tenant_id and r.episode_id = p_episode_id
        returning r.statement_id
    )
    select array_agg(g.statement_id) into v_retractions from gone g;
    -- Deleting a Retraction cascades to its Contributions, which a bound
    -- statement of another Episode may name (#619).
    delete from gnomon.bound_statement b
      using gnomon.contribution c
      where b.tenant_id = p_tenant_id and c.tenant_id = p_tenant_id
        and c.statement_id = any(v_retractions) and b.contribution_id = c.id
        and not exists (select from gnomon.retracted_version_episode r
                        where r.tenant_id = c.tenant_id and r.statement_id = c.statement_id);
    -- Deletes the Retractions the bound statements above were about, so the
    -- two `not exists` conditions must stay the same.
    delete from gnomon.statement s
      where s.tenant_id = p_tenant_id and s.id = any(v_retractions)
        and not exists (select from gnomon.retracted_version_episode r
                        where r.tenant_id = s.tenant_id and r.statement_id = s.id);
    -- Two deletes, each through an index. One delete with an `or` between the
    -- two conditions reads every bound statement of the Tenant (#377).
    delete from gnomon.bound_statement b
      where b.tenant_id = p_tenant_id and b.episode_id = p_episode_id;
    delete from gnomon.bound_statement b
      using gnomon.contribution c
      where b.tenant_id = p_tenant_id and c.tenant_id = p_tenant_id
        and c.episode_id = p_episode_id and b.contribution_id = c.id;
    delete from gnomon.contribution c
      where c.tenant_id = p_tenant_id and c.episode_id = p_episode_id;
    delete from gnomon.statement s
      where s.tenant_id = p_tenant_id and s.episode_id = p_episode_id;
    delete from gnomon.citation c
      where c.tenant_id = p_tenant_id and c.episode_id = p_episode_id;
    delete from gnomon.episode_retraction r
      where r.tenant_id = p_tenant_id and r.episode_id = p_episode_id;
    delete from gnomon.stage_usage u
      where u.tenant_id = p_tenant_id and u.episode_id = p_episode_id;
    delete from gnomon.stage_record r
      where r.tenant_id = p_tenant_id and r.episode_id = p_episode_id;
    -- The words and the vectors in one statement each, and not one Passage at
    -- a time by the foreign keys.
    delete from gnomon.passage_token k
      where k.tenant_id = p_tenant_id and k.episode_id = p_episode_id;
    delete from gnomon.passage_embedding v
      where v.tenant_id = p_tenant_id and v.episode_id = p_episode_id;
    delete from gnomon.passage p
      where p.tenant_id = p_tenant_id and p.episode_id = p_episode_id;
    v_texts := gnomon.erase_summaries_and_communities(
      p_tenant_id,
      array(select distinct c.summary_id from gnomon.summary_citation c
            where c.tenant_id = p_tenant_id and c.episode_id = p_episode_id),
      array(select distinct c.community_id from gnomon.community_citation c
            where c.tenant_id = p_tenant_id and c.episode_id = p_episode_id));
    delete from gnomon.episode e
      where e.tenant_id = p_tenant_id and e.id = p_episode_id;
    return v_texts;
  end
  $$;

-- Replays one Node's or Edge's history from T0 (see the header).
create function gnomon.replay_versions(
  p_tenant_id uuid,
  p_scope text,
  p_id uuid,
  p_is_edge boolean,
  p_t0 timestamptz
) returns void
  language plpgsql volatile security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    s record;
    w record;
    v_whole boolean;
  begin
    if not gnomon.running_as_eraser() then
      raise exception using errcode = 'insufficient_privilege',
        message = 'only Erasure replays history';
    end if;
    for s in
      select x.at from (
        select c.recorded_at as at from gnomon.contribution c
          where c.tenant_id = p_tenant_id and c.scope = p_scope and c.versioned_id = p_id
            and c.recorded_at >= p_t0
        union
        select b.recorded_at from gnomon.bound_statement b
          where b.tenant_id = p_tenant_id and b.scope = p_scope and b.versioned_id = p_id
            and b.recorded_at >= p_t0
        union
        select er.recorded_at from gnomon.episode_retraction er
          where er.tenant_id = p_tenant_id and er.recorded_at >= p_t0
            and (exists (select from gnomon.contribution c
                         where c.tenant_id = er.tenant_id and c.episode_id = er.episode_id
                           and c.scope = p_scope and c.versioned_id = p_id)
                 or exists (select from gnomon.bound_statement b
                            where b.tenant_id = er.tenant_id and b.episode_id = er.episode_id
                              and b.scope = p_scope and b.versioned_id = p_id))
      ) x
      order by x.at
    loop
      -- A bound statement can move a bound of the Contribution it names
      -- anywhere, and an Episode Retraction stops the Episode's
      -- Contributions counting wherever they are, so such a step recomputes
      -- the whole Valid time.
      -- Every other step recomputes each Valid time its writes named, in the
      -- order they were written.
      v_whole := exists (
          select from gnomon.bound_statement b
          where b.tenant_id = p_tenant_id and b.scope = p_scope and b.versioned_id = p_id
            and b.recorded_at = s.at)
        or exists (
          select from gnomon.episode_retraction er
          where er.tenant_id = p_tenant_id and er.recorded_at = s.at
            and (exists (select from gnomon.contribution c
                         where c.tenant_id = er.tenant_id and c.episode_id = er.episode_id
                           and c.scope = p_scope and c.versioned_id = p_id)
                 or exists (select from gnomon.bound_statement b
                            where b.tenant_id = er.tenant_id and b.episode_id = er.episode_id
                              and b.scope = p_scope and b.versioned_id = p_id)));
      for w in
        select '-infinity'::timestamptz as vf, 'infinity'::timestamptz as vt, 0::bigint as first
          where v_whole
        union all
        select c.valid_from, c.valid_to, min(c.id)
          from gnomon.contribution c
          where not v_whole
            and c.tenant_id = p_tenant_id and c.scope = p_scope and c.versioned_id = p_id
            and c.recorded_at = s.at
          group by c.valid_from, c.valid_to
        order by 3
      loop
        perform gnomon.merge_versions(
          p_tenant_id, p_scope, p_id, p_is_edge, w.vf, w.vt, s.at, true);
      end loop;
    end loop;
  end
  $$;

-- Erases each of the Nodes `p_candidates` that holds nothing: no
-- Contribution, statement, bound statement or Version, no Edge that joins it
-- and no Summary or Community that names it. It does so in whichever Scope
-- the Node is (see the header), and returns the erased Nodes the caller can
-- read, in order of ID. An end of an erased Edge has no Summary or Community
-- left by then (`gnomon.erase_reached_texts`). Another Node an Erase Episode
-- touched can have one, and stays with it.
create function gnomon.erase_empty_nodes(p_tenant_id uuid, p_candidates uuid[])
  returns uuid[]
  language sql volatile security invoker set search_path = pg_catalog, pg_temp
  as $$
    with gone as (
      delete from gnomon.node n
        where n.tenant_id = p_tenant_id and n.id = any(p_candidates)
          and not exists (select from gnomon.contribution c
                          where c.tenant_id = n.tenant_id and c.scope = n.scope
                            and c.node_id = n.id)
          and not exists (select from gnomon.statement s
                          where s.tenant_id = n.tenant_id and s.node_id = n.id)
          and not exists (select from gnomon.bound_statement b
                          where b.tenant_id = n.tenant_id and b.node_id = n.id)
          and not exists (select from gnomon.version v
                          where v.tenant_id = n.tenant_id and v.scope = n.scope
                            and v.node_id = n.id)
          and not exists (select from gnomon.edge e
                          where e.tenant_id = n.tenant_id
                            and (e.source_id = n.id or e.target_id = n.id))
          and not exists (select from gnomon.summary s
                          where s.tenant_id = n.tenant_id and s.node_id = n.id)
          and not exists (select from gnomon.community_member m
                          where m.tenant_id = n.tenant_id and m.scope = n.scope
                            and m.node_id = n.id)
        returning n.id, n.scope
    )
    select coalesce(pg_catalog.array_agg(g.id order by g.id), '{}')
    from gone g
    where g.scope = any(gnomon.allowed_scopes())
  $$;

-- Erase Episode. It returns when the Erasure ran, the Nodes and Edges it
-- recomputed, and the Nodes and Edges it erased because nothing was left of
-- them, each list in order of ID. The header says what it deletes, which
-- locks it takes and how it replays.
create function gnomon.erase_episode(p_tenant_id uuid, p_episode_id uuid)
  returns table (
    erased_at timestamptz,
    recomputed_nodes uuid[],
    recomputed_edges uuid[],
    erased_nodes uuid[],
    erased_edges uuid[]
  )
  language plpgsql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
  declare
    t constant timestamptz := transaction_timestamp();
    v_scope text;
    v_touched uuid[];
    v_plan jsonb := '[]';
    it record;
    v_text uuid[];
    v_texts gnomon.scoped_hash[];
    v_open uuid[] := '{}';
    v_edges uuid[] := '{}';
    v_nodes uuid[] := '{}';
    v_gone uuid[];
    -- The names held before the replay, and the Nodes that lose one.
    v_held jsonb;
    v_renamed uuid[];
    v_lock uuid[];
    v_locked uuid[] := '{}';
    v_row_locked boolean := false;
    -- The Scopes whose locks are held, null until they are taken.
    v_scopes text[];
    v_reached text[];
    v_id uuid;
  begin
    perform gnomon.require_read_committed();
    if p_tenant_id is null or p_tenant_id is distinct from gnomon.tenant_id() then
      raise exception using errcode = 'insufficient_privilege',
        message = 'Erasure may erase only in the caller''s own Tenant';
    end if;
    -- The eraser's policies show every Scope of the Tenant, so the check
    -- refuses a hidden Episode as it does an absent one, whose Scope is NULL.
    select e.scope into v_scope
      from gnomon.episode e
      where e.tenant_id = p_tenant_id and e.id = p_episode_id;
    perform gnomon.require_writable_scope(
      v_scope, format('Episode %s is not visible to the caller', p_episode_id));

    -- The Scope locks, those of the Scopes' erasure counts and the Episode's,
    -- then the locks of every Node and
    -- Edge the Episode touched and of their Edges' endpoints, in order of ID,
    -- then the Episode's row, as a write
    -- takes its Node's lock and then, through a foreign key, a lock on the
    -- Episode's row. Locking the row waits for every write citing the
    -- Episode that is still running, and what those wrote is locked next.
    -- After that no write can cite the Episode, so the set is final.
    loop
      select coalesce(array_agg(distinct x.id order by x.id), '{}') into v_touched
        from (
          select c.versioned_id as id from gnomon.contribution c
            where c.tenant_id = p_tenant_id and c.episode_id = p_episode_id
          union
          select s.versioned_id from gnomon.statement s
            where s.tenant_id = p_tenant_id and s.episode_id = p_episode_id
          union
          select b.versioned_id from gnomon.bound_statement b
            where b.tenant_id = p_tenant_id and b.episode_id = p_episode_id
          union
          select v.versioned_id from gnomon.citation c
            join gnomon.version v on v.tenant_id = c.tenant_id and v.id = c.version_id
            where c.tenant_id = p_tenant_id and c.episode_id = p_episode_id
        ) x;
      -- The Episode's Scope, and those the reach could write to were every
      -- Node it touched to lose a name and every Edge it touched to go.
      -- `v_touched` holds both, and each ID is one or the other.
      v_reached := v_scope || gnomon.reached_scopes(p_tenant_id, v_touched, v_touched);
      if v_scopes is null then
        v_scopes := v_reached;
        perform gnomon.lock_scopes(p_tenant_id, v_scopes);
        perform gnomon.advance_erasure_counts(p_tenant_id, v_scopes);
        perform pg_catalog.pg_advisory_xact_lock(gnomon.node_lock_key(p_tenant_id, p_episode_id));
        -- Again, because an Erasure that held one of the locks may have
        -- erased it.
        if not exists (select from gnomon.episode e
                       where e.tenant_id = p_tenant_id and e.id = p_episode_id) then
          raise exception using errcode = '9GW01',
            message = format('Episode %s is not visible to the caller', p_episode_id);
        end if;
        continue;
      end if;
      perform gnomon.refuse_further_scope(v_scopes, v_reached);
      v_lock := array(
        select distinct l.id from (
          select unnest(v_touched) as id
          union
          select e.source_id from gnomon.edge e
            where e.tenant_id = p_tenant_id and e.id = any(v_touched)
          union
          select e.target_id from gnomon.edge e
            where e.tenant_id = p_tenant_id and e.id = any(v_touched)
        ) l
        where l.id <> all (v_locked)
        order by l.id);
      exit when cardinality(v_lock) = 0 and v_row_locked;
      foreach v_id in array v_lock loop
        perform pg_catalog.pg_advisory_xact_lock(gnomon.node_lock_key(p_tenant_id, v_id));
      end loop;
      v_locked := v_locked || v_lock;
      if not v_row_locked then
        perform from gnomon.episode e
          where e.tenant_id = p_tenant_id and e.id = p_episode_id
          for update;
        v_row_locked := true;
      end if;
    end loop;

    -- History is rewritten up to the Erasure's own start, and no further.
    -- Every Node and Edge in `v_touched` is in the Episode's Scope. Each was
    -- read from a Contribution, statement, bound statement or Citation that
    -- names the Episode, and by their foreign keys such a row is in the
    -- Scope of that Episode and of the Node, Edge or Version it names. A
    -- Contribution or bound statement of one of them is in its Scope too, so
    -- the guards on those two tables name the Scope, which makes each an
    -- index lookup (#377). The guard on `version` names none: it goes
    -- through `version_no_overlap`, which leads with the Node or Edge.
    if exists (
      select from gnomon.contribution c
      where c.tenant_id = p_tenant_id and c.scope = v_scope
        and c.versioned_id = any(v_touched) and c.recorded_at > t
    ) or exists (
      select from gnomon.version v
      where v.tenant_id = p_tenant_id and v.versioned_id = any(v_touched)
        and (v.recorded_from > t or (v.recorded_to > t and v.recorded_to <> 'infinity'))
    ) or exists (
      select from gnomon.bound_statement b
      where b.tenant_id = p_tenant_id and b.scope = v_scope
        and b.versioned_id = any(v_touched) and b.recorded_at > t
    ) then
      raise exception using errcode = 'serialization_failure',
        message = format('a later transaction wrote what Episode %s touched first; retry the Erasure',
                         p_episode_id);
    end if;
    if exists (
      select from gnomon.contribution c
      where c.tenant_id = p_tenant_id and c.scope = v_scope
        and c.versioned_id = any(v_touched) and c.recorded_at = t
    ) or exists (
      select from gnomon.version v
      where v.tenant_id = p_tenant_id and v.versioned_id = any(v_touched)
        and (v.recorded_from = t or v.recorded_to = t)
    ) or exists (
      select from gnomon.bound_statement b
      where b.tenant_id = p_tenant_id and b.scope = v_scope
        and b.versioned_id = any(v_touched) and b.recorded_at = t
    ) or exists (
      select from gnomon.episode_retraction r
      where r.tenant_id = p_tenant_id and r.episode_id = p_episode_id and r.recorded_at = t
    ) then
      raise exception using errcode = '9GW01',
        message = 'an Erasure runs in a transaction of its own, and this one already wrote '
          'what the Episode touched';
    end if;

    -- The plan: each Node and Edge and its T0, read before anything is
    -- deleted.
    select coalesce(jsonb_agg(jsonb_build_object(
             'id', p.id, 'is_edge', p.is_edge, 't0', p.t0)
           order by p.id), '[]')
      into v_plan
      from (
        select x.id, e.id is not null as is_edge,
               (select min(a.at) from (
                  select c.recorded_at as at from gnomon.contribution c
                    where c.tenant_id = p_tenant_id and c.episode_id = p_episode_id
                      and c.versioned_id = x.id
                  union all
                  select s.recorded_at from gnomon.statement s
                    where s.tenant_id = p_tenant_id and s.episode_id = p_episode_id
                      and s.versioned_id = x.id
                  union all
                  select b.recorded_at from gnomon.bound_statement b
                    where b.tenant_id = p_tenant_id and b.episode_id = p_episode_id
                      and b.versioned_id = x.id
                  union all
                  select c.recorded_at from gnomon.citation c
                    join gnomon.version v on v.tenant_id = c.tenant_id and v.id = c.version_id
                    where c.tenant_id = p_tenant_id and c.episode_id = p_episode_id
                      and v.versioned_id = x.id
                ) a) as t0
        from unnest(v_touched) x(id)
        left join gnomon.edge e on e.tenant_id = p_tenant_id and e.id = x.id
      ) p;

    -- The names, before any Version is deleted.
    select coalesce(jsonb_agg(to_jsonb(h)), '[]') into v_held
      from gnomon.held_names(p_tenant_id, v_scope, v_touched) h;

    -- The Episode's rows, while the Citations still show what it alone
    -- supplied.
    v_texts := gnomon.erase_episode_rows(p_tenant_id, p_episode_id);

    -- The text derived from every Version held at or after T0 goes, of every
    -- Node and Edge. Then the advisory lock of the full vector of each text
    -- the Erasure deleted is taken, in order of Scope and hash, used or not,
    -- before any Version is reopened or replayed. A reopened or replayed
    -- Version that has one of those texts takes its full vector, so its lock
    -- must not come after that wait (see the header).
    for it in
      select (p ->> 'id')::uuid as id, (p ->> 't0')::timestamptz as t0
      from jsonb_array_elements(v_plan) p
    loop
      select coalesce(array_agg(v.id), '{}') into v_text
        from gnomon.version v
        where v.tenant_id = p_tenant_id and v.versioned_id = it.id and v.recorded_to >= it.t0;
      v_open := v_open || array(
        select v.id from gnomon.version v
        where v.tenant_id = p_tenant_id and v.versioned_id = it.id
          and v.recorded_to = 'infinity' and v.recorded_from < it.t0);
      v_texts := v_texts || gnomon.erase_version_text(p_tenant_id, v_text);
    end loop;
    for it in
      select x.scope, x.text_hash from unnest(v_texts) x
      group by x.scope, x.text_hash
      order by x.scope collate "C", x.text_hash collate "C"
    loop
      perform pg_catalog.pg_advisory_xact_lock(
        gnomon.embedding_lock_key(p_tenant_id, it.scope, it.text_hash));
    end loop;

    -- Each Node and Edge back to where it stood just before T0.
    for it in
      select (p ->> 'id')::uuid as id, (p ->> 't0')::timestamptz as t0
      from jsonb_array_elements(v_plan) p
    loop
      delete from gnomon.citation c
        using gnomon.version v
        where c.tenant_id = p_tenant_id and v.tenant_id = p_tenant_id and v.id = c.version_id
          and v.versioned_id = it.id
          and (v.recorded_from >= it.t0 or (v.recorded_to >= it.t0 and c.recorded_at >= it.t0));
      update gnomon.statement s set version_id = null
        where s.tenant_id = p_tenant_id and s.scope = v_scope and s.versioned_id = it.id
          and s.version_id in (select v.id from gnomon.version v
                               where v.tenant_id = p_tenant_id and v.versioned_id = it.id
                                 and v.recorded_from >= it.t0);
      delete from gnomon.version v
        where v.tenant_id = p_tenant_id and v.versioned_id = it.id and v.recorded_from >= it.t0;
      update gnomon.version v set recorded_to = 'infinity'
        where v.tenant_id = p_tenant_id and v.versioned_id = it.id
          and v.recorded_to >= it.t0 and v.recorded_to <> 'infinity';
    end loop;

    for it in
      select (p ->> 'id')::uuid as id, (p ->> 'is_edge')::boolean as is_edge,
             (p ->> 't0')::timestamptz as t0
      from jsonb_array_elements(v_plan) p
    loop
      perform gnomon.replay_versions(p_tenant_id, v_scope, it.id, it.is_edge, it.t0);
    end loop;

    -- A Version current at T0 that was never closed lost its text-derived
    -- rows above, and the replay neither inserts nor reopens it, so nothing
    -- indexes it again. An update that changes nothing sends it through the
    -- search index trigger, which writes its token and name
    -- rows from its text as it stands, as for a Version the reset reopened.
    -- One the replay closed was indexed then, and the trigger writes nothing
    -- for it twice.
    update gnomon.version v set recorded_to = v.recorded_to
      where v.tenant_id = p_tenant_id and v.id = any(v_open);

    -- What is left of nothing: each Edge the Episode touched that no row
    -- names any more, then each such Node, and each endpoint of an erased
    -- Edge, that no row names and no Edge joins.
    v_gone := array(
      select e.id from gnomon.edge e
      where e.tenant_id = p_tenant_id and e.id = any(v_touched)
        and not exists (select from gnomon.contribution c
                        where c.tenant_id = e.tenant_id and c.scope = e.scope
                          and c.edge_id = e.id)
        and not exists (select from gnomon.statement s
                        where s.tenant_id = e.tenant_id and s.edge_id = e.id)
        and not exists (select from gnomon.bound_statement b
                        where b.tenant_id = e.tenant_id and b.edge_id = e.id)
        and not exists (select from gnomon.version v
                        where v.tenant_id = e.tenant_id and v.scope = e.scope
                          and v.edge_id = e.id));

    -- The Nodes left holding a name they held before in no Version.
    v_renamed := array(
      select x.node_id from (
        select h.node_id, h.name from jsonb_to_recordset(v_held) h(node_id uuid, name text)
        except
        select h.node_id, h.name
          from gnomon.held_names(p_tenant_id, v_scope, v_touched) h
      ) x);

    -- What drew on those names and Edges, read from the Edges before they go.
    v_texts := v_texts || gnomon.erase_reached_texts(p_tenant_id, v_renamed, v_gone, v_scopes);

    -- Only now, once every Version that stays is indexed, do the full
    -- vectors that nothing uses go. One whose text a reopened or replayed
    -- Version still holds stays with it (#191).
    perform gnomon.delete_unused_embeddings(p_tenant_id, v_texts);

    with gone as (
      delete from gnomon.edge e
        where e.tenant_id = p_tenant_id and e.id = any(v_gone)
        returning e.id, e.scope, e.source_id, e.target_id
    )
    select coalesce(array_agg(g.id) filter (where g.scope = any(gnomon.allowed_scopes())), '{}'),
           coalesce(array_agg(g.source_id) || array_agg(g.target_id), '{}')
      into v_edges, v_nodes
      from gone g;
    -- In whichever Scope it is (see the header).
    v_nodes := gnomon.erase_empty_nodes(p_tenant_id, v_touched || v_nodes);

    erased_at := t;
    erased_nodes := array(select u.id from unnest(v_nodes) u(id) order by u.id);
    erased_edges := array(select u.id from unnest(v_edges) u(id) order by u.id);
    recomputed_nodes := array(
      select (p ->> 'id')::uuid from jsonb_array_elements(v_plan) p
      where not (p ->> 'is_edge')::boolean and (p ->> 'id')::uuid <> all (v_nodes)
      order by 1);
    recomputed_edges := array(
      select (p ->> 'id')::uuid from jsonb_array_elements(v_plan) p
      where (p ->> 'is_edge')::boolean and (p ->> 'id')::uuid <> all (v_edges)
      order by 1);
    return next;
  end
  $$;

-- Each name the Nodes among `p_ids`, all of the Scope `p_scope`, hold in a
-- Version, current or closed. Aliases are not names here (see the header).
-- A name an Edge Version among them holds comes with a null Node, which
-- reaches nothing.
create function gnomon.held_names(p_tenant_id uuid, p_scope text, p_ids uuid[])
  returns table (node_id uuid, name text)
  language sql volatile security invoker set search_path = pg_catalog, pg_temp
  as $$
    select distinct v.node_id, v.props ->> 'name'
    from gnomon.version v
    where v.tenant_id = p_tenant_id and v.scope = p_scope and v.versioned_id = any(p_ids)
      and pg_catalog.jsonb_typeof(v.props -> 'name') = 'string'
  $$;

-- The Edges that join a Node of `p_nodes`, in every Scope of the Tenant.
create function gnomon.joining_edges(p_tenant_id uuid, p_nodes uuid[])
  returns uuid[]
  language sql volatile security invoker set search_path = pg_catalog, pg_temp
  as $$
    select coalesce(pg_catalog.array_agg(e.id), '{}') from gnomon.edge e
    where e.tenant_id = p_tenant_id
      and (e.source_id = any(p_nodes) or e.target_id = any(p_nodes))
  $$;

-- The Nodes whose Summaries and Communities an Erasure removes (ADR-0054):
-- `p_nodes`, the Nodes it reaches, their neighbours, and the Nodes at both
-- ends of the Edges `p_edges`, which it erases. An erased Edge reaches no
-- other neighbour of its ends, whose texts never drew on it. The Edges must
-- still be there.
create function gnomon.reached_nodes(p_tenant_id uuid, p_nodes uuid[], p_edges uuid[])
  returns uuid[]
  language plpgsql volatile security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    -- Read first. `gnomon.joining_edges` is volatile, so a condition that
    -- called it would run it for every Edge of the Tenant and use no index.
    v_edges constant uuid[] := p_edges || gnomon.joining_edges(p_tenant_id, p_nodes);
  begin
    return (
      with edges as (
        select e.source_id, e.target_id from gnomon.edge e
        where e.tenant_id = p_tenant_id and e.id = any(v_edges)
      )
      select coalesce(pg_catalog.array_agg(x.id), '{}') from (
        select u.id from pg_catalog.unnest(p_nodes) u(id)
        union
        select e.source_id from edges e
        union
        select e.target_id from edges e
      ) x);
  end
  $$;

-- The reach all four Erasures share (ADR-0054). A reached Node, of `p_nodes`,
-- loses the Sentences of its Edges, its Summaries, its neighbours' and the
-- Communities that hold any of those Nodes. An erased Edge, of `p_edges`,
-- reaches the Summaries and Communities of the Nodes at both ends of it. It
-- removes current and closed texts, in every Scope of the Tenant, whether or
-- not they cite what is erased, and returns the texts whose full vectors
-- those used. Erase Episode calls it with the Nodes that lost a name and the
-- Edges it is about to erase, and the other three with the Nodes and the
-- Edges they erase.
--
-- `p_locked` is the Scopes whose locks the Erasure holds. Erase Episode holds
-- no lock of a neighbour, so a Summary of one can commit in a further Scope
-- after its last look, and it fails then as for any further Scope.
create function gnomon.erase_reached_texts(
  p_tenant_id uuid,
  p_nodes uuid[],
  p_edges uuid[],
  p_locked text[]
)
  returns gnomon.scoped_hash[]
  language plpgsql volatile security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    v_nodes constant uuid[] := gnomon.reached_nodes(p_tenant_id, p_nodes, p_edges);
    -- A Community is in the Scope of each Node it holds, and the index of its
    -- members by Node leads with the Scope.
    v_scopes constant text[] := array(
      select distinct n.scope from gnomon.node n
      where n.tenant_id = p_tenant_id and n.id = any(v_nodes));
    -- The Edges of the Nodes `p_nodes` that stay. An erased Edge loses its
    -- Versions, and their Sentences with them.
    v_kept constant uuid[] := array(
      select j.id from pg_catalog.unnest(gnomon.joining_edges(p_tenant_id, p_nodes)) j(id)
      except
      select d.id from pg_catalog.unnest(p_edges) d(id));
    -- Their Versions that have a Sentence, current and closed.
    v_worded constant uuid[] := array(
      select s.version_id
      from gnomon.edge e
      join gnomon.version v
        on v.tenant_id = e.tenant_id and v.scope = e.scope and v.versioned_id = e.id
      join gnomon.sentence s
        on s.tenant_id = v.tenant_id and s.scope = v.scope and s.version_id = v.id
      where e.tenant_id = p_tenant_id and e.id = any(v_kept));
    v_summaries uuid[];
    v_summary_scopes text[];
    v_texts gnomon.scoped_hash[];
  begin
    -- One read gives the Summaries and their Scopes, so none is deleted whose
    -- Scope was not checked.
    select coalesce(pg_catalog.array_agg(s.id), '{}'),
           coalesce(pg_catalog.array_agg(distinct s.scope), '{}')
      into v_summaries, v_summary_scopes
      from gnomon.summary s
      where s.tenant_id = p_tenant_id and s.node_id = any(v_nodes);
    perform gnomon.refuse_further_scope(p_locked, v_summary_scopes);
    -- Those Versions stay, so their search texts are written again from what
    -- is left of them. The eraser writes them itself: the search index
    -- trigger reads under the caller's claims, which may not show the Scope.
    v_texts := gnomon.erase_version_text(p_tenant_id, v_worded);
    perform gnomon.index_search_text(p_tenant_id, 'version', v_worded, false);
    return v_texts || gnomon.erase_summaries_and_communities(
      p_tenant_id,
      v_summaries,
      array(select distinct m.community_id from gnomon.community_member m
            where m.tenant_id = p_tenant_id and m.scope = any(v_scopes)
              and m.node_id = any(v_nodes)));
  end
  $$;

-- Deletes every row of the Nodes and Edges `p_ids`: what derives from their
-- Versions' text, then their own rows. `gnomon.erase_reached_texts` has
-- deleted the Summaries and Communities that drew on them.
create function gnomon.erase_versioned_rows(p_tenant_id uuid, p_ids uuid[])
  returns gnomon.scoped_hash[]
  language plpgsql volatile security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    v_texts gnomon.scoped_hash[];
    v_scopes text[];
  begin
    v_scopes := array(
      select n.scope from gnomon.node n
        where n.tenant_id = p_tenant_id and n.id = any(p_ids)
      union
      select e.scope from gnomon.edge e
        where e.tenant_id = p_tenant_id and e.id = any(p_ids));
    v_texts := gnomon.erase_version_text(p_tenant_id, array(
      select v.id from gnomon.version v
      where v.tenant_id = p_tenant_id and v.versioned_id = any(p_ids)));
    -- These tables' indexes by `versioned_id` lead with the Scope, so the
    -- deletes name the Scopes of the Nodes and Edges, which are few. A row's
    -- Scope is that of its Node or Edge, by the composite foreign keys (#409).
    delete from gnomon.bound_statement b
      where b.tenant_id = p_tenant_id and b.scope = any(v_scopes)
        and b.versioned_id = any(p_ids);
    delete from gnomon.contribution c
      where c.tenant_id = p_tenant_id and c.scope = any(v_scopes)
        and c.versioned_id = any(p_ids);
    delete from gnomon.statement s
      where s.tenant_id = p_tenant_id and s.scope = any(v_scopes)
        and s.versioned_id = any(p_ids);
    delete from gnomon.citation c
      using gnomon.version v
      where c.tenant_id = p_tenant_id and v.tenant_id = p_tenant_id and v.id = c.version_id
        and v.versioned_id = any(p_ids);
    delete from gnomon.version v
      where v.tenant_id = p_tenant_id and v.versioned_id = any(p_ids);
    return v_texts;
  end
  $$;

-- The Scopes an Erasure that reaches the Nodes `p_nodes` and erases the Edges
-- `p_edges` writes to: those of the reached Nodes, which hold the Edges'
-- ends, those of the Edges, whose Sentences go, and those of the Summaries
-- `gnomon.erase_reached_texts` deletes. A Community is in the Scope of each
-- Node it holds, so it adds none.
create function gnomon.reached_scopes(p_tenant_id uuid, p_nodes uuid[], p_edges uuid[])
  returns text[]
  language plpgsql volatile security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    -- Read first, as in `gnomon.reached_nodes`.
    v_nodes constant uuid[] := gnomon.reached_nodes(p_tenant_id, p_nodes, p_edges);
    v_edges constant uuid[] := p_edges || gnomon.joining_edges(p_tenant_id, p_nodes);
  begin
    return (
      select coalesce(pg_catalog.array_agg(x.scope), '{}') from (
        select n.scope from gnomon.node n
          where n.tenant_id = p_tenant_id and n.id = any(v_nodes)
        union
        select e.scope from gnomon.edge e
          where e.tenant_id = p_tenant_id and e.id = any(v_edges)
        union
        select s.scope from gnomon.summary s
          where s.tenant_id = p_tenant_id and s.node_id = any(v_nodes)
      ) x);
  end
  $$;

-- Advances the erasure count of each Scope of `p_scopes`, once (ADR-0054):
-- the Scopes whose locks the Erasure holds, which are those a writer in
-- flight could have read from. It takes the lock of each count in exclusive
-- mode, in order of the locks' keys, and holds it to the commit, so a write
-- of generated text either committed first or waits and is refused
-- (`gnomon.require_erasure_count`, 0003). An Erasure calls it directly after
-- its Scope locks, before any other lock and before it reads which texts to
-- remove, so it sees every text a write it waited for stored.
create function gnomon.advance_erasure_counts(p_tenant_id uuid, p_scopes text[]) returns void
  language plpgsql volatile security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    l record;
  begin
    for l in
      select distinct gnomon.erasure_count_lock_key(p_tenant_id, s) as key, s as scope
      from pg_catalog.unnest(p_scopes) s
      order by 1, 2
    loop
      perform pg_catalog.pg_advisory_xact_lock(l.key);
      insert into gnomon.erasure_count as c (tenant_id, scope)
        values (p_tenant_id, l.scope)
        on conflict (tenant_id, scope) do update set erasures = c.erasures + 1;
    end loop;
  end
  $$;

-- The failure of an Erasure that finds, after it has taken its Scope locks,
-- a Scope it holds no lock of. Its lock would come out of order, so the
-- Erasure is run again (ADR-0052).
create function gnomon.refuse_further_scope(p_locked text[], p_reached text[]) returns void
  language plpgsql immutable security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    if not p_reached <@ p_locked then
      raise exception using errcode = 'serialization_failure',
        message = 'what the Erasure reaches grew into another Scope while it took its locks; '
          'retry the Erasure';
    end if;
  end
  $$;

-- The Erasure the three definers share (see the header). It erases the Nodes
-- `p_nodes`, the Edges `p_edges`, and, when `p_scope` is given, every Episode,
-- Node and Edge of that Scope. The caller has checked that it sees them.
create function gnomon.erase_graph(
  p_tenant_id uuid,
  p_scope text,
  p_nodes uuid[],
  p_edges uuid[]
)
  returns table (
    erased_at timestamptz,
    erased_episodes uuid[],
    erased_nodes uuid[],
    erased_edges uuid[]
  )
  language plpgsql volatile security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    v_episodes uuid[] := '{}';
    v_nodes uuid[];
    v_edges uuid[];
    v_lock uuid[];
    v_locked uuid[] := '{}';
    -- The Scopes whose locks are held, null until they are taken.
    v_scopes text[];
    v_reached text[];
    v_texts gnomon.scoped_hash[];
    v_candidates uuid[];
    v_bare uuid[];
    v_seen_edges uuid[];
    v_id uuid;
  begin
    if not gnomon.running_as_eraser() then
      raise exception using errcode = 'insufficient_privilege',
        message = 'only Erasure erases Nodes, Edges and Scopes';
    end if;

    -- The Scope locks and those of the Scopes' erasure counts, then the
    -- locks of the Nodes and Edges, the Edges that
    -- join the Nodes in every Scope, and their endpoints, in order of ID. The
    -- Scope of `p_scope` is held in exclusive mode, so nothing of it needs a
    -- lock of its own. Each pass reads them again and locks what a write that
    -- held a lock first added, until nothing is new.
    loop
      v_nodes := array(
        select distinct x.id from (
          select unnest(p_nodes) as id
          union
          select n.id from gnomon.node n
            where p_scope is not null and n.tenant_id = p_tenant_id and n.scope = p_scope
        ) x order by x.id);
      v_edges := array(
        select distinct x.id from (
          select unnest(p_edges) as id
          union
          select e.id from gnomon.edge e
            where p_scope is not null and e.tenant_id = p_tenant_id and e.scope = p_scope
          union
          select e.id from gnomon.edge e
            where e.tenant_id = p_tenant_id
              and (e.source_id = any(v_nodes) or e.target_id = any(v_nodes))
        ) x order by x.id);
      -- `p_scope` is null for a Node or an Edge.
      v_reached := pg_catalog.array_remove(
        gnomon.reached_scopes(p_tenant_id, v_nodes, v_edges) || p_scope, null);
      if v_scopes is null then
        v_scopes := v_reached;
        perform gnomon.lock_scopes(p_tenant_id, v_scopes, p_scope);
        perform gnomon.advance_erasure_counts(p_tenant_id, v_scopes);
        continue;
      end if;
      perform gnomon.refuse_further_scope(v_scopes, v_reached);
      v_lock := array(
        select distinct l.id from (
          select unnest(v_nodes || v_edges) as id
          union
          select e.source_id from gnomon.edge e
            where e.tenant_id = p_tenant_id and e.id = any(v_edges)
          union
          select e.target_id from gnomon.edge e
            where e.tenant_id = p_tenant_id and e.id = any(v_edges)
        ) l
        where l.id <> all (v_locked)
          and not exists (select from gnomon.node n
                          where n.tenant_id = p_tenant_id and n.id = l.id and n.scope = p_scope)
          and not exists (select from gnomon.edge e
                          where e.tenant_id = p_tenant_id and e.id = l.id and e.scope = p_scope)
        order by l.id);
      exit when cardinality(v_lock) = 0;
      foreach v_id in array v_lock loop
        perform pg_catalog.pg_advisory_xact_lock(gnomon.node_lock_key(p_tenant_id, v_id));
      end loop;
      v_locked := v_locked || v_lock;
    end loop;
    -- The caller found the Node or Edge it names before any lock was held,
    -- and an Erasure that held one may have erased it since. Such a call is
    -- refused, as one made afterwards is.
    if exists (select from pg_catalog.unnest(p_nodes) u(id)
               where not exists (select from gnomon.node n
                                 where n.tenant_id = p_tenant_id and n.id = u.id)) then
      raise exception using errcode = '9GW01',
        message = format('Node %s is not visible to the caller', p_nodes[1]);
    end if;
    if exists (select from pg_catalog.unnest(p_edges) u(id)
               where not exists (select from gnomon.edge e
                                 where e.tenant_id = p_tenant_id and e.id = u.id)) then
      raise exception using errcode = '9GW01',
        message = format('Edge %s is not visible to the caller', p_edges[1]);
    end if;
    v_episodes := array(
      select e.id from gnomon.episode e
      where e.tenant_id = p_tenant_id and e.scope = p_scope order by e.id);

    -- The erased Edges the caller can see, which are all it is told of, and
    -- the endpoints the erased Edges may leave with nothing, read before the
    -- Edges go.
    v_seen_edges := array(
      select e.id from gnomon.edge e
      where e.tenant_id = p_tenant_id and e.id = any(v_edges)
        and e.scope = any(gnomon.allowed_scopes())
      order by e.id);
    v_candidates := array(
      select distinct x.id from (
        select e.source_id as id from gnomon.edge e
          where e.tenant_id = p_tenant_id and e.id = any(v_edges)
        union
        select e.target_id from gnomon.edge e
          where e.tenant_id = p_tenant_id and e.id = any(v_edges)
      ) x
      where x.id <> all (v_nodes)
      order by x.id);

    -- The Edges' endpoints are read from the Edges, so before they go.
    v_texts := gnomon.erase_reached_texts(p_tenant_id, v_nodes, v_edges, v_scopes);
    v_texts := v_texts || gnomon.erase_versioned_rows(p_tenant_id, v_edges || v_nodes);
    delete from gnomon.edge e where e.tenant_id = p_tenant_id and e.id = any(v_edges);
    foreach v_id in array v_episodes loop
      v_texts := v_texts || gnomon.erase_episode_rows(p_tenant_id, v_id);
    end loop;
    perform gnomon.delete_unused_embeddings(p_tenant_id, v_texts);
    delete from gnomon.node n where n.tenant_id = p_tenant_id and n.id = any(v_nodes);

    -- Each endpoint left with nothing, in whichever Scope it is, as Erase
    -- Episode erases one.
    v_bare := gnomon.erase_empty_nodes(p_tenant_id, v_candidates);

    erased_at := transaction_timestamp();
    erased_episodes := v_episodes;
    -- Every Node of `v_nodes` is the named one or one of the named Scope,
    -- which the caller can read.
    erased_nodes := array(select u.id from unnest(v_nodes || v_bare) u(id) order by u.id);
    erased_edges := v_seen_edges;
    return next;
  end
  $$;

-- The Tenant check every Erasure makes first.
create function gnomon.erasure_check_tenant(p_tenant_id uuid) returns void
  language plpgsql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    if p_tenant_id is null or p_tenant_id is distinct from gnomon.tenant_id() then
      raise exception using errcode = 'insufficient_privilege',
        message = 'Erasure may erase only in the caller''s own Tenant';
    end if;
  end
  $$;

-- Erase a Node. It returns when the Erasure ran, the Episodes it erased
-- (none), the Nodes it erased (this one and each endpoint left with nothing)
-- and the Edges, each list in order of ID.
create function gnomon.erase_node(p_tenant_id uuid, p_node_id uuid)
  returns table (
    erased_at timestamptz,
    erased_episodes uuid[],
    erased_nodes uuid[],
    erased_edges uuid[]
  )
  language plpgsql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
  declare
    v_scope text;
  begin
    perform gnomon.require_read_committed();
    perform gnomon.erasure_check_tenant(p_tenant_id);
    -- As in Erase Episode, the check refuses a hidden Node as an absent one.
    select n.scope into v_scope
      from gnomon.node n
      where n.tenant_id = p_tenant_id and n.id = p_node_id;
    perform gnomon.require_writable_scope(
      v_scope, format('Node %s is not visible to the caller', p_node_id));
    return query select * from gnomon.erase_graph(p_tenant_id, null, array[p_node_id], '{}');
  end
  $$;

-- Erase an Edge, returning as Erase a Node does.
create function gnomon.erase_edge(p_tenant_id uuid, p_edge_id uuid)
  returns table (
    erased_at timestamptz,
    erased_episodes uuid[],
    erased_nodes uuid[],
    erased_edges uuid[]
  )
  language plpgsql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
  declare
    v_scope text;
  begin
    perform gnomon.require_read_committed();
    perform gnomon.erasure_check_tenant(p_tenant_id);
    -- As in Erase Episode, the check refuses a hidden Edge as an absent one.
    select e.scope into v_scope
      from gnomon.edge e
      where e.tenant_id = p_tenant_id and e.id = p_edge_id;
    perform gnomon.require_writable_scope(
      v_scope, format('Edge %s is not visible to the caller', p_edge_id));
    return query select * from gnomon.erase_graph(p_tenant_id, null, '{}', array[p_edge_id]);
  end
  $$;

-- Erase a Scope, returning as Erase a Node does, with the Scope's Episodes.
create function gnomon.erase_scope(p_tenant_id uuid, p_scope text)
  returns table (
    erased_at timestamptz,
    erased_episodes uuid[],
    erased_nodes uuid[],
    erased_edges uuid[]
  )
  language plpgsql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
  begin
    perform gnomon.require_read_committed();
    perform gnomon.erasure_check_tenant(p_tenant_id);
    perform gnomon.require_writable_scope(p_scope);
    return query select * from gnomon.erase_graph(p_tenant_id, p_scope, '{}', '{}');
  end
  $$;

-- Deletes the Summaries `p_summaries` and the Communities `p_communities`
-- with their Citations and members. Their search texts and token rows go
-- first. It returns the texts whose full vectors those used.
create function gnomon.erase_summaries_and_communities(
  p_tenant_id uuid,
  p_summaries uuid[],
  p_communities uuid[]
) returns gnomon.scoped_hash[]
  language plpgsql volatile security invoker set search_path = pg_catalog, pg_temp
  as $$
  declare
    v_texts gnomon.scoped_hash[] :=
      gnomon.delete_search_texts(p_tenant_id, p_summaries || p_communities);
  begin
    delete from gnomon.summary_citation c
      where c.tenant_id = p_tenant_id and c.summary_id = any(p_summaries);
    delete from gnomon.summary s
      where s.tenant_id = p_tenant_id and s.id = any(p_summaries);
    delete from gnomon.community_citation c
      where c.tenant_id = p_tenant_id and c.community_id = any(p_communities);
    delete from gnomon.community_member m
      where m.tenant_id = p_tenant_id and m.community_id = any(p_communities);
    delete from gnomon.community c
      where c.tenant_id = p_tenant_id and c.id = any(p_communities);
    return v_texts;
  end
  $$;

-- The Episodes behind a Node (see the header): each Episode once, with its
-- Scope, in order of ID. An invoker, under the caller's policies, so it
-- names only Episodes the caller can read. The Node itself need not be one
-- the caller can read, because an Edge of the caller's Scope may join a Node
-- of another.
create function gnomon.list_node_episodes(p_tenant_id uuid, p_node_id uuid)
  returns table (episode_id uuid, scope text)
  language sql stable security invoker set search_path = pg_catalog, pg_temp
  as $$
    with versioned as (
      select p_node_id as id
      union
      select e.id from gnomon.edge e
        where e.tenant_id = p_tenant_id and e.source_id = p_node_id
      union
      select e.id from gnomon.edge e
        where e.tenant_id = p_tenant_id and e.target_id = p_node_id
    ),
    cited as (
      select c.episode_id from gnomon.contribution c
        where c.tenant_id = p_tenant_id and c.versioned_id in (select id from versioned)
      union
      select s.episode_id from gnomon.statement s
        where s.tenant_id = p_tenant_id and s.versioned_id in (select id from versioned)
      union
      select b.episode_id from gnomon.bound_statement b
        where b.tenant_id = p_tenant_id and b.versioned_id in (select id from versioned)
      union
      select c.episode_id from gnomon.citation c
        join gnomon.version v on v.tenant_id = c.tenant_id and v.id = c.version_id
        where c.tenant_id = p_tenant_id and v.versioned_id in (select id from versioned)
      union
      select c.episode_id from gnomon.summary_citation c
        join gnomon.summary s on s.tenant_id = c.tenant_id and s.id = c.summary_id
        where c.tenant_id = p_tenant_id and s.node_id = p_node_id
    )
    select e.id, e.scope
    from cited x
    join gnomon.episode e on e.tenant_id = p_tenant_id and e.id = x.episode_id
    order by e.id
  $$;

-- An Erasure may leave a gap for `maintain` (#43): a Summary, a Community or
-- a Sentence that its rebuild now needs. The Erasure asks for a run when it
-- commits, so the request's row lock is held for the commit alone, and
-- neither a claim nor a finish waits on it before then. A
-- transaction asks once for each Tenant and Scope it deletes from. The
-- request counts, so a run claimed before it finishes leaves the Scope due.
-- It reads under the claims at commit, so it refuses a commit whose Tenant
-- claim is not the Tenant of the row that fired it
-- (`gnomon.refuse_changed_tenant`, 0004).
create function gnomon.request_maintain_after_erasure() returns trigger
  language plpgsql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
  declare
    -- A key that names no Scope. A caller that makes the triggers fire before
    -- the commit can read the setting, and an Erasure reaches Scopes the
    -- caller cannot see. `pg_locks` shows the same key while the Erasure's
    -- transaction holds its Scope locks.
    v_key constant text := gnomon.scope_lock_key(old.tenant_id, old.scope)::text;
    -- The key of every Scope the transaction has asked for. The triggers fire
    -- row by row, in no order of Scope.
    v_asked constant jsonb := coalesce(
      nullif(pg_catalog.current_setting('gnomon.maintain_requested', true), ''), '{}')::jsonb;
  begin
    perform gnomon.refuse_changed_tenant('the request for a run of maintain', old.tenant_id);
    if not v_asked ? v_key then
      -- An Erasure of a whole Scope leaves nothing to rebuild and no row of
      -- the Scope but its erasure count.
      if not exists (select from gnomon.episode e
                     where e.tenant_id = old.tenant_id and e.scope = old.scope)
         and not exists (select from gnomon.node n
                         where n.tenant_id = old.tenant_id and n.scope = old.scope) then
        delete from gnomon.maintain_request m
          where m.tenant_id = old.tenant_id and m.scope = old.scope;
        return null;
      end if;
      insert into gnomon.maintain_request as m (tenant_id, scope)
        values (old.tenant_id, old.scope)
        on conflict (tenant_id, scope) do update
          set request_seq = m.request_seq + 1,
              due_at = least(m.due_at, pg_catalog.now());
      perform pg_catalog.set_config('gnomon.maintain_requested',
        (v_asked || pg_catalog.jsonb_build_object(v_key, true))::text, true);
    end if;
    return null;
  end
  $$;

create constraint trigger episode_request_maintain after delete on gnomon.episode
  deferrable initially deferred
  for each row execute function gnomon.request_maintain_after_erasure();

create constraint trigger node_request_maintain after delete on gnomon.node
  deferrable initially deferred
  for each row execute function gnomon.request_maintain_after_erasure();

create constraint trigger edge_request_maintain after delete on gnomon.edge
  deferrable initially deferred
  for each row execute function gnomon.request_maintain_after_erasure();

-- A Scope may lose a Sentence, a Summary or a Community and nothing else
-- (`gnomon.erase_reached_texts`). A write that replaces its own transaction's
-- row deletes a Summary or a Community too, and asks for nothing.
create constraint trigger sentence_request_maintain after delete on gnomon.sentence
  deferrable initially deferred
  for each row when (gnomon.running_as_eraser())
  execute function gnomon.request_maintain_after_erasure();

create constraint trigger summary_request_maintain after delete on gnomon.summary
  deferrable initially deferred
  for each row when (gnomon.running_as_eraser())
  execute function gnomon.request_maintain_after_erasure();

create constraint trigger community_request_maintain after delete on gnomon.community
  deferrable initially deferred
  for each row when (gnomon.running_as_eraser())
  execute function gnomon.request_maintain_after_erasure();

insert into gnomon.schema_version (version, name) values (5, '0005_erasure');
