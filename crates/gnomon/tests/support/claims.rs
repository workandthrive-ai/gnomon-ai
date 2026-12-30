//! The claims each stage record was written under, for the tests of work that
//! runs across pairs (#421, #429).

use super::TestDb;

impl TestDb {
    /// Records the claims under which each later write of a stage record is
    /// made.
    pub async fn note_claims(&self) {
        self.admin()
            .await
            .batch_execute(
                "create table public.written (tenant_id uuid, scope text, claims jsonb);
                 grant insert on public.written to public;
                 create function public.note_claims() returns trigger language plpgsql as $$
                 begin
                   insert into public.written values
                     (new.tenant_id, new.scope,
                      current_setting('request.jwt.claims')::jsonb);
                   return new;
                 end $$;
                 create trigger note_claims after update on gnomon.stage_record
                   for each row execute function public.note_claims()",
            )
            .await
            .unwrap();
    }

    /// The claim of a stage record, and its end, were each written by a
    /// worker whose claims name the record's Tenant and Scope and nothing
    /// else.
    pub async fn assert_each_write_was_for_its_pair_alone(&self, at_least: usize) {
        let rows = self
            .admin()
            .await
            .query(
                "select claims = jsonb_build_object(
                     'role', 'gnomon_worker',
                     'app_metadata', jsonb_build_object(
                         'tenant_id', tenant_id, 'scopes', jsonb_build_array(scope))),
                   claims::text from public.written",
                &[],
            )
            .await
            .unwrap();
        assert!(rows.len() >= at_least, "a claim and an end for each stage");
        for row in rows {
            assert!(row.get::<_, bool>(0), "{}", row.get::<_, String>(1));
        }
    }
}
