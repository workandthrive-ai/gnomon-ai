-- PROTOTYPE. Applied to a scratch copy of a test database only, never to a
-- migration. The SQL merge and the SQL replay do nothing here (the write keeps
-- its locks and its overtaken refusal), and the client writes the Versions.

create or replace function gnomon.merge_versions(
  p_tenant_id uuid, p_scope text, p_id uuid, p_is_edge boolean,
  p_from timestamptz, p_to timestamptz, p_at timestamptz, p_replay boolean,
  out changed boolean, out opened uuid[]
)
  language plpgsql volatile security invoker set search_path = pg_catalog, pg_temp
  as $$
  begin
    if not p_replay then
      perform from gnomon.lock_for_write(p_tenant_id, p_id, p_is_edge);
      perform gnomon.refuse_overtaken_write(p_tenant_id, p_scope, p_id, p_is_edge);
    end if;
    changed := true;
    opened := '{}';
  end
  $$;

create or replace function gnomon.replay_versions(
  p_tenant_id uuid, p_scope text, p_id uuid, p_is_edge boolean, p_t0 timestamptz
) returns void
  language plpgsql volatile security invoker set search_path = pg_catalog, pg_temp
  as $$ begin end $$;

-- The difference a write's merge makes, sent by the client in one call.
create function gnomon.proto_apply(p_tenant_id uuid, p_ops jsonb) returns void
  language plpgsql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
  begin
    delete from gnomon.citation x
      where x.tenant_id = p_tenant_id and x.recorded_at = transaction_timestamp()
        and x.written_in = pg_current_xact_id()
        and x.version_id in (select s::uuid from jsonb_array_elements_text(p_ops -> 'stale') s);
    delete from gnomon.version v
      where v.tenant_id = p_tenant_id and v.recorded_from = transaction_timestamp()
        and v.written_in = pg_current_xact_id()
        and v.id in (select s::uuid from jsonb_array_elements_text(p_ops -> 'stale') s);
    update gnomon.version v set recorded_to = transaction_timestamp()
      where v.tenant_id = p_tenant_id
        and v.id = any(array(select s::uuid from jsonb_array_elements_text(p_ops -> 'stale') s));
    insert into gnomon.version (tenant_id, scope, id, node_id, edge_id, props, valid_from,
                                valid_from_precision, valid_to, valid_to_precision)
      select p_tenant_id, v.scope, v.id, v.node_id, v.edge_id, v.props, v.valid_from,
             v.valid_from_precision, v.valid_to, v.valid_to_precision
      from jsonb_to_recordset(p_ops -> 'versions') v(
        scope text, id uuid, node_id uuid, edge_id uuid, props jsonb, valid_from timestamptz,
        valid_from_precision gnomon.time_precision, valid_to timestamptz,
        valid_to_precision gnomon.time_precision);
    insert into gnomon.citation (tenant_id, scope, version_id, episode_id, property, place,
                                 episode_reference_time, episode_recorded_at)
      select p_tenant_id, c.scope, c.version_id, c.episode_id, c.property, c.place,
             c.episode_reference_time, c.episode_recorded_at
      from jsonb_to_recordset(p_ops -> 'citations') c(
        scope text, version_id uuid, episode_id uuid, property text, place text,
        episode_reference_time timestamptz, episode_recorded_at timestamptz)
      on conflict do nothing;
  end
  $$;

-- The history an Erasure's replay makes, sent by the client in one call.
create function gnomon.proto_apply_replay(p_tenant_id uuid, p_ops jsonb) returns void
  language plpgsql volatile security definer set search_path = pg_catalog, pg_temp
  as $$
  begin
    update gnomon.version v set recorded_to = u.recorded_to
      from jsonb_to_recordset(p_ops -> 'closes') u(id uuid, recorded_to timestamptz)
      where v.tenant_id = p_tenant_id and v.id = u.id;
    insert into gnomon.version (tenant_id, scope, id, node_id, edge_id, props, valid_from,
                                valid_from_precision, valid_to, valid_to_precision,
                                recorded_from, recorded_to, written_in, closed_in)
      select p_tenant_id, v.scope, v.id, v.node_id, v.edge_id, v.props, v.valid_from,
             v.valid_from_precision, v.valid_to, v.valid_to_precision, v.recorded_from,
             v.recorded_to, '0'::xid8,
             case when v.recorded_to <> 'infinity' then '0'::xid8 end
      from jsonb_to_recordset(p_ops -> 'versions') v(
        scope text, id uuid, node_id uuid, edge_id uuid, props jsonb, valid_from timestamptz,
        valid_from_precision gnomon.time_precision, valid_to timestamptz,
        valid_to_precision gnomon.time_precision, recorded_from timestamptz,
        recorded_to timestamptz);
    insert into gnomon.citation (tenant_id, scope, version_id, episode_id, property, place,
                                 episode_reference_time, episode_recorded_at, recorded_at,
                                 written_in)
      select p_tenant_id, c.scope, c.version_id, c.episode_id, c.property, c.place,
             c.episode_reference_time, c.episode_recorded_at, c.recorded_at, '0'::xid8
      from jsonb_to_recordset(p_ops -> 'citations') c(
        scope text, version_id uuid, episode_id uuid, property text, place text,
        episode_reference_time timestamptz, episode_recorded_at timestamptz,
        recorded_at timestamptz)
      on conflict do nothing;
  end
  $$;

alter function gnomon.proto_apply(uuid, jsonb) owner to gnomon_writer;
alter function gnomon.proto_apply_replay(uuid, jsonb) owner to gnomon_eraser;
revoke all on function gnomon.proto_apply(uuid, jsonb),
  gnomon.proto_apply_replay(uuid, jsonb) from public;
grant execute on function gnomon.proto_apply(uuid, jsonb),
  gnomon.proto_apply_replay(uuid, jsonb) to gnomon_worker;

-- Taken bounds held two ways, filled from the borrowed bound statements the
-- current Store recorded: on the Contribution's own row, or in a table.
alter table gnomon.contribution
  add column proto_from_at timestamptz, add column proto_from_precision text,
  add column proto_from_places uuid[], add column proto_to_at timestamptz,
  add column proto_to_precision text, add column proto_to_places uuid[];

create table gnomon.proto_taken (
  tenant_id uuid not null, scope text not null, contribution_id bigint not null,
  versioned_id uuid not null, side text not null, at timestamptz not null,
  precision text not null, places uuid[] not null
);

create temporary table taken_now on commit preserve rows as
  select b.tenant_id, b.scope, b.contribution_id, b.versioned_id, b.side, b.bound_at as at,
         b.bound_precision::text as precision,
         array_agg(distinct s.versioned_id) as places
  from gnomon.bound_statement b
  join gnomon.contribution s on s.tenant_id = b.tenant_id and s.episode_id = b.episode_id
    and s.versioned_id <> b.versioned_id
    and (s.valid_from = b.bound_at or s.valid_to = b.bound_at)
  where b.borrowed
  group by 1, 2, 3, 4, 5, 6, 7;

insert into gnomon.proto_taken select * from taken_now;
update gnomon.contribution c
  set proto_from_at = t.at, proto_from_precision = t.precision, proto_from_places = t.places
  from taken_now t
  where t.side = 'from' and c.tenant_id = t.tenant_id and c.id = t.contribution_id;
update gnomon.contribution c
  set proto_to_at = t.at, proto_to_precision = t.precision, proto_to_places = t.places
  from taken_now t
  where t.side = 'to' and c.tenant_id = t.tenant_id and c.id = t.contribution_id;
drop table taken_now;

create index proto_taken_versioned on gnomon.proto_taken (tenant_id, scope, versioned_id);
alter table gnomon.proto_taken enable row level security;
create policy proto_taken_read on gnomon.proto_taken for select to gnomon_worker
  using (tenant_id = gnomon.tenant_id() and scope = any (gnomon.allowed_scopes()));
grant select on gnomon.proto_taken to gnomon_worker;
analyze gnomon.proto_taken, gnomon.contribution;
