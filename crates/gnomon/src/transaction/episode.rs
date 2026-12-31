//! Episodes: recording, reading, Episode Retraction and Erasure.

use std::time::Instant;

use jiff::Timestamp;

use tokio_postgres::types::Type;

use super::Transaction;
use super::columns::{ColumnSource, Columns, only_row, scalar};
use super::erasure::Erased;
use crate::{
    Conversation, EdgeId, Episode, EpisodeErasure, EpisodeId, EpisodeRetracted, EpisodeRetraction,
    Error, NewEpisode, NodeId, Scope, TenantId, VersionId,
};

/// Episodes.
impl Transaction {
    /// As [`Caller::record_episode`](crate::Caller::record_episode), in this
    /// transaction. An Episode that names another Tenant than the
    /// transaction's fails with [`Error::TenantMismatch`].
    pub async fn record_episode(&mut self, episode: &NewEpisode) -> Result<EpisodeId, Error> {
        let call = self.call();
        self.in_tenant(episode.tenant)?;
        let rows = self
            .query(
                "select gnomon.record_episode($1, $2, $3, $4, $5, $6, $7, $8, $9)",
                &[
                    (&self.tenant.0, Type::UUID),
                    (&episode.scope.as_str(), Type::TEXT),
                    (&episode.content, Type::TEXT),
                    (&episode.reference_time, Type::TIMESTAMPTZ),
                    (&episode.authority, Type::INT4),
                    (&episode.speaker, Type::TEXT),
                    (
                        &episode.conversation.as_ref().map(Conversation::as_str),
                        Type::TEXT,
                    ),
                    (&episode.evidence, Type::BOOL),
                    (&episode.from_person, Type::BOOL),
                ],
            )
            .await?;
        self.done(call, EpisodeId(scalar(&rows, "gnomon.record_episode")?))
    }

    /// As [`Caller::record_episode_with_id`](crate::Caller::record_episode_with_id),
    /// in this transaction.
    pub async fn record_episode_with_id(
        &mut self,
        id: EpisodeId,
        episode: &NewEpisode,
    ) -> Result<EpisodeId, Error> {
        let call = self.call();
        self.in_tenant(episode.tenant)?;
        let rows = self
            .query(
                "select gnomon.record_episode_with_id($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
                &[
                    (&self.tenant.0, Type::UUID),
                    (&episode.scope.as_str(), Type::TEXT),
                    (&id.0, Type::UUID),
                    (&episode.content, Type::TEXT),
                    (&episode.reference_time, Type::TIMESTAMPTZ),
                    (&episode.authority, Type::INT4),
                    (&episode.speaker, Type::TEXT),
                    (
                        &episode.conversation.as_ref().map(Conversation::as_str),
                        Type::TEXT,
                    ),
                    (&episode.evidence, Type::BOOL),
                    (&episode.from_person, Type::BOOL),
                ],
            )
            .await?;
        self.done(
            call,
            EpisodeId(scalar(&rows, "gnomon.record_episode_with_id")?),
        )
    }

    /// As [`Caller::read_episode`](crate::Caller::read_episode), in this
    /// transaction.
    pub async fn read_episode(&mut self, id: EpisodeId) -> Result<Option<Episode>, Error> {
        let call = self.call();
        let rows = self
            .query(
                &format!(
                    "select {} from gnomon.read_episode($1, $2)",
                    EPISODE.join(", ")
                ),
                &[(&self.tenant.0, Type::UUID), (&id.0, Type::UUID)],
            )
            .await?;
        let episode = rows
            .first()
            .map(|r| episode_record(&Columns::new(r, 0, &EPISODE, "gnomon.read_episode")))
            .transpose()?;
        self.done(call, episode)
    }

    /// The Episodes just before `episode` in its Conversation and Scope, of
    /// those recorded no later than it, at most `limit` of them, oldest first,
    /// each with its content and Speaker. None for an Episode with no
    /// Conversation.
    pub(crate) async fn read_background(
        &mut self,
        episode: EpisodeId,
        limit: usize,
    ) -> Result<Vec<BackgroundEpisode>, Error> {
        let call = self.call();
        let limit = i32::try_from(limit).unwrap_or(i32::MAX);
        let rows = self
            .query(
                "select id, content, speaker from gnomon.read_background($1, $2, $3)",
                &[
                    (&self.tenant.0, Type::UUID),
                    (&episode.0, Type::UUID),
                    (&limit, Type::INT4),
                ],
            )
            .await?;
        let background = rows
            .iter()
            .map(|r| {
                let columns = Columns::new(
                    r,
                    0,
                    &["id", "content", "speaker"],
                    "gnomon.read_background",
                );
                Ok(BackgroundEpisode {
                    id: EpisodeId(columns.get(0)?),
                    content: columns.get(1)?,
                    speaker: columns.get(2)?,
                })
            })
            .collect::<Result<_, Error>>()?;
        self.done(call, background)
    }

    /// As [`Caller::retract_episode`](crate::Caller::retract_episode), in
    /// this transaction.
    pub async fn retract_episode(
        &mut self,
        episode: EpisodeId,
    ) -> Result<EpisodeRetraction, Error> {
        let call = self.call();
        let rows = self
            .query(
                &format!(
                    "select {} from gnomon.retract_episode($1, $2)",
                    RETRACTION.join(", ")
                ),
                &[(&self.tenant.0, Type::UUID), (&episode.0, Type::UUID)],
            )
            .await?;
        let row = only_row(&rows, "gnomon.retract_episode")?;
        let retraction = retraction(&Columns::new(row, 0, &RETRACTION, "gnomon.retract_episode"))?;
        self.done(call, retraction)
    }

    /// As [`Caller::erase_episode`](crate::Caller::erase_episode), in this
    /// transaction.
    pub async fn erase_episode(&mut self, episode: EpisodeId) -> Result<EpisodeErasure, Error> {
        let started = Instant::now();
        let erasure = self
            .under_long_statement_timeout(async |tx| {
                let call = tx.call();
                let rows = tx
                    .query(
                        &format!(
                            "select {} from gnomon.erase_episode($1, $2)",
                            ERASURE.join(", ")
                        ),
                        &[(&tx.tenant.0, Type::UUID), (&episode.0, Type::UUID)],
                    )
                    .await?;
                let row = only_row(&rows, "gnomon.erase_episode")?;
                let erasure = erasure(&Columns::new(row, 0, &ERASURE, "gnomon.erase_episode"))?;
                tx.done(call, erasure)
            })
            .await?;
        self.erased.push(Erased::episode(
            crate::api::ERASE_EPISODE,
            started,
            &erasure,
        ));
        Ok(erasure)
    }
}

/// What Extraction reads of an Episode it has as background.
pub(crate) struct BackgroundEpisode {
    pub id: EpisodeId,
    pub content: String,
    pub speaker: Option<String>,
}

/// The columns of `gnomon.read_episode`, in the order [`episode_record`]
/// reads them.
const EPISODE: [&str; 14] = [
    "tenant_id",
    "scope",
    "id",
    "content",
    "reference_time",
    "authority",
    "recorded_at",
    "recorded_by",
    "retracted_at",
    "retracted_by",
    "speaker",
    "conversation",
    "evidence",
    "from_person",
];

/// The columns of `gnomon.retract_episode`, in the order [`retraction`] reads
/// them.
const RETRACTION: [&str; 2] = ["recorded_at", "versions"];

/// The columns of `gnomon.erase_episode`, in the order [`erasure`] reads
/// them.
const ERASURE: [&str; 5] = [
    "erased_at",
    "recomputed_nodes",
    "recomputed_edges",
    "erased_nodes",
    "erased_edges",
];

/// An Episode from `columns`, a shape of [`EPISODE`].
fn episode_record<R: ColumnSource>(columns: &Columns<'_, R>) -> Result<Episode, Error> {
    let retracted = match columns.get::<Option<Timestamp>>(8)? {
        Some(recorded_at) => Some(EpisodeRetracted {
            recorded_at,
            recorded_by: columns.get(9)?,
        }),
        None => None,
    };
    Ok(Episode {
        tenant: TenantId(columns.get(0)?),
        scope: Scope::new(columns.get::<String>(1)?),
        id: EpisodeId(columns.get(2)?),
        content: columns.get(3)?,
        reference_time: columns.get(4)?,
        authority: columns.get(5)?,
        speaker: columns.get(10)?,
        conversation: columns.get::<Option<String>>(11)?.map(Conversation::new),
        evidence: columns.get(12)?,
        from_person: columns.get(13)?,
        recorded_at: columns.get(6)?,
        recorded_by: columns.get(7)?,
        retracted,
    })
}

/// An Episode Retraction from `columns`, a shape of [`RETRACTION`].
fn retraction<R: ColumnSource>(columns: &Columns<'_, R>) -> Result<EpisodeRetraction, Error> {
    Ok(EpisodeRetraction {
        recorded_at: columns.get(0)?,
        retracted: columns.ids(1, VersionId)?,
    })
}

/// What an Erasure of an Episode did, from `columns`, a shape of
/// [`ERASURE`].
fn erasure<R: ColumnSource>(columns: &Columns<'_, R>) -> Result<EpisodeErasure, Error> {
    Ok(EpisodeErasure {
        erased_at: columns.get(0)?,
        recomputed_nodes: columns.ids(1, NodeId)?,
        recomputed_edges: columns.ids(2, EdgeId)?,
        erased_nodes: columns.ids(3, NodeId)?,
        erased_edges: columns.ids(4, EdgeId)?,
    })
}

#[cfg(test)]
mod tests {
    use tokio_postgres::types::Type;

    use super::*;
    use crate::transaction::columns::{FakeRow, assert_refuses, at, id, unexpected};

    /// A row of `gnomon.read_episode`, of a retracted Episode.
    fn row() -> FakeRow {
        FakeRow::default()
            .with(&id(1), Type::UUID)
            .with(&"people", Type::TEXT)
            .with(&id(2), Type::UUID)
            .with(&"Ada works at Acme.", Type::TEXT)
            .with(&at("2024-01-01T00:00:00Z"), Type::TIMESTAMPTZ)
            .with(&Some(3_i32), Type::INT4)
            .with(&at("2024-02-01T00:00:00Z"), Type::TIMESTAMPTZ)
            .with(&Some("writer"), Type::TEXT)
            .with(&Some(at("2024-03-01T00:00:00Z")), Type::TIMESTAMPTZ)
            .with(&Some("retractor"), Type::TEXT)
            .with(&Some("Ada"), Type::TEXT)
            .with(&Some("thread-1"), Type::TEXT)
            .with(&false, Type::BOOL)
            .with(&true, Type::BOOL)
    }

    fn decode(row: &FakeRow) -> Result<Episode, Error> {
        episode_record(&Columns::new(row, 0, &EPISODE, "gnomon.read_episode"))
    }

    #[test]
    fn a_well_formed_row_decodes_to_its_episode() {
        assert_eq!(
            decode(&row()).unwrap(),
            Episode {
                tenant: TenantId(id(1)),
                scope: Scope::new("people"),
                id: EpisodeId(id(2)),
                content: "Ada works at Acme.".into(),
                reference_time: at("2024-01-01T00:00:00Z"),
                authority: Some(3),
                speaker: Some("Ada".into()),
                conversation: Some(Conversation::new("thread-1")),
                evidence: false,
                from_person: true,
                recorded_at: at("2024-02-01T00:00:00Z"),
                recorded_by: Some("writer".into()),
                retracted: Some(EpisodeRetracted {
                    recorded_at: at("2024-03-01T00:00:00Z"),
                    recorded_by: Some("retractor".into()),
                }),
            }
        );
        assert_eq!(decode(&row().nulled(8)).unwrap().retracted, None);
    }

    #[test]
    fn an_episode_row_that_does_not_match_is_refused() {
        assert_refuses(
            &row(),
            "gnomon.read_episode",
            &EPISODE,
            &[5, 7, 8, 9, 10, 11],
            &[],
            decode,
        );
    }

    #[test]
    fn a_retraction_decodes_and_refuses_a_row_that_does_not_match() {
        let row = FakeRow::default()
            .with(&at("2024-03-01T00:00:00Z"), Type::TIMESTAMPTZ)
            .with(&vec![id(1), id(2)], Type::UUID_ARRAY);
        let decode = |row: &FakeRow| {
            retraction(&Columns::new(row, 0, &RETRACTION, "gnomon.retract_episode"))
        };

        assert_eq!(
            decode(&row).unwrap(),
            EpisodeRetraction {
                recorded_at: at("2024-03-01T00:00:00Z"),
                retracted: vec![VersionId(id(1)), VersionId(id(2))],
            }
        );
        assert_refuses(
            &row,
            "gnomon.retract_episode",
            &RETRACTION,
            &[],
            &[],
            decode,
        );
    }

    #[test]
    fn an_erasure_decodes_and_refuses_a_row_that_does_not_match() {
        let row = FakeRow::default()
            .with(&at("2024-03-01T00:00:00Z"), Type::TIMESTAMPTZ)
            .with(&vec![id(1)], Type::UUID_ARRAY)
            .with(&vec![id(2)], Type::UUID_ARRAY)
            .with(&vec![id(3)], Type::UUID_ARRAY)
            .with(&vec![id(4)], Type::UUID_ARRAY);
        let decode =
            |row: &FakeRow| erasure(&Columns::new(row, 0, &ERASURE, "gnomon.erase_episode"));

        assert_eq!(
            decode(&row).unwrap(),
            EpisodeErasure {
                erased_at: at("2024-03-01T00:00:00Z"),
                recomputed_nodes: vec![NodeId(id(1))],
                recomputed_edges: vec![EdgeId(id(2))],
                erased_nodes: vec![NodeId(id(3))],
                erased_edges: vec![EdgeId(id(4))],
            }
        );
        assert_refuses(&row, "gnomon.erase_episode", &ERASURE, &[], &[], decode);
    }

    #[test]
    fn an_array_that_holds_a_null_id_names_the_column() {
        let row = FakeRow::default()
            .with(&at("2024-03-01T00:00:00Z"), Type::TIMESTAMPTZ)
            .with(&vec![Some(id(1)), None], Type::UUID_ARRAY);

        assert_eq!(
            unexpected(retraction(&Columns::new(
                &row,
                0,
                &RETRACTION,
                "gnomon.retract_episode"
            ))),
            "gnomon.retract_episode, column versions: null, which the column cannot hold"
        );
    }
}
