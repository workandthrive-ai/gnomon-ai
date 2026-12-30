//! The database a binding case runs on (`cases/bindings/`, #429): a
//! multi-tenant deployment in which another Tenant has queued work, so the
//! one call a case makes has pairs of two Tenants to run.

use std::sync::Arc;

use gnomon::model::{ModelClient, ModelFuture, ModelRequest, Models};
use gnomon::pipeline::{AddEpisode, Ontology, Pipeline};
use gnomon::{Scope, TenantId};

use super::TestDb;

/// The stages of the three Episodes: two of the case and one here.
const STAGES: i64 = 6;

struct NoCall;

impl ModelClient for NoCall {
    fn complete<'a>(&'a self, _: &'a ModelRequest) -> ModelFuture<'a> {
        unreachable!("an Episode that does not wait calls no model")
    }
}

/// A migrated, multi-tenant database with one queued Episode of a Tenant no
/// case runs as, which records the claims of each stage record written.
pub async fn database() -> TestDb {
    let db = TestDb::migrated().await;
    db.switch_to_multi_tenant().await;
    let other: TenantId = super::tenant();
    let store = db.store().await;
    let model: Arc<dyn ModelClient> = Arc::new(NoCall);
    let pipeline = Pipeline::new(Models::new(model.clone(), model), Ontology::default());
    let scope = Scope::new("support");
    let caller = store.as_worker(other, scope.clone(), None);
    let at = "2026-03-01T09:00:00Z".parse().unwrap();
    let mut episode = AddEpisode::new(scope, "[Eve] reported a problem to [Fay].", at);
    episode.tenant = Some(other);
    episode.wait = false;
    pipeline.add_episode(&caller, episode).await.unwrap();
    db.note_claims().await;
    db
}

/// Every stage of both Tenants has run, each write of its record under claims
/// for its pair alone.
pub async fn assert_all_ran(db: &TestDb) {
    let row = db
        .admin()
        .await
        .query_one(
            "select count(*), count(*) filter (where status = 'succeeded'),
                    count(distinct tenant_id)
             from gnomon.stage_record",
            &[],
        )
        .await
        .unwrap();
    let got: (i64, i64, i64) = (row.get(0), row.get(1), row.get(2));
    assert_eq!(got, (STAGES, STAGES, 2), "stages, succeeded, Tenants");
    db.assert_each_write_was_for_its_pair_alone(STAGES as usize)
        .await;
}
