//! Search, Resolution and embeddings.

use std::collections::HashMap;

use tokio_postgres::types::{FromSql, Type};

use super::Transaction;
use super::columns::{ColumnSource, Columns};
use crate::child_span;
use crate::{
    BranchRank, CommunityId, ConversationFilter, EdgeId, EpisodeHit, EpisodeId, Error,
    FullTextNameMatch, LastingCommunityId, Mention, NodeId, Passage, ResolutionCandidate, Scope,
    SearchHit, SearchRequest, SearchResult, SearchResults, SignalRank, SummaryId,
    UnembeddedPassage, VectorNameMatch, VersionId, Versioned,
};

/// The columns of a row of `gnomon.passages_without_embedding`.
const UNEMBEDDED: [&str; 2] = ["ordinal", "embed_text"];

/// Search, Resolution and embeddings.
impl Transaction {
    /// As [`Caller::store_embedding`](crate::Caller::store_embedding), in
    /// this transaction.
    pub async fn store_embedding(
        &mut self,
        scope: &Scope,
        text_hash: &str,
        embedding: &[f32],
    ) -> Result<(), Error> {
        let call = self.call();
        self.query(
            "select gnomon.store_embedding($1, $2, $3, $4)",
            &[
                (&self.tenant.0, Type::UUID),
                (&scope.as_str(), Type::TEXT),
                (&text_hash, Type::TEXT),
                (&embedding, Type::FLOAT4_ARRAY),
            ],
        )
        .await?;
        self.done(call, ())
    }

    /// As
    /// [`Caller::passages_without_embedding`](crate::Caller::passages_without_embedding),
    /// in this transaction.
    pub async fn passages_without_embedding(
        &mut self,
        episode: EpisodeId,
    ) -> Result<Vec<UnembeddedPassage>, Error> {
        let call = self.call();
        let rows = self
            .query(
                "select ordinal, embed_text from gnomon.passages_without_embedding($1, $2)",
                &[(&self.tenant.0, Type::UUID), (&episode.0, Type::UUID)],
            )
            .await?;
        let passages = rows
            .iter()
            .map(|row| {
                let columns =
                    Columns::new(row, 0, &UNEMBEDDED, "gnomon.passages_without_embedding");
                Ok(UnembeddedPassage {
                    ordinal: columns.get(0)?,
                    text: columns.get(1)?,
                })
            })
            .collect::<Result<_, Error>>()?;
        self.done(call, passages)
    }

    /// As
    /// [`Caller::store_passage_embedding`](crate::Caller::store_passage_embedding),
    /// in this transaction.
    pub async fn store_passage_embedding(
        &mut self,
        episode: EpisodeId,
        ordinal: i32,
        embedding: &[f32],
    ) -> Result<(), Error> {
        let call = self.call();
        self.query(
            "select gnomon.store_passage_embedding($1, $2, $3, $4)",
            &[
                (&self.tenant.0, Type::UUID),
                (&episode.0, Type::UUID),
                (&ordinal, Type::INT4),
                (&embedding, Type::FLOAT4_ARRAY),
            ],
        )
        .await?;
        self.done(call, ())
    }

    /// As [`Caller::resolve`](crate::Caller::resolve), in this transaction.
    pub async fn resolve(
        &mut self,
        mention: &Mention<'_>,
        limit: i32,
    ) -> Result<Vec<ResolutionCandidate>, Error> {
        let call = self.call();
        let embedding: Option<Vec<f32>> = mention.embedding.map(<[f32]>::to_vec);
        let rows = self
            .query(
                &format!(
                    "select {} from gnomon.resolve($1, $2, $3, $4, $5)",
                    CANDIDATE.join(", ")
                ),
                &[
                    (&self.tenant.0, Type::UUID),
                    (&mention.text, Type::TEXT),
                    (&embedding, Type::FLOAT4_ARRAY),
                    (&mention.valid_at, Type::TIMESTAMPTZ),
                    (&limit, Type::INT4),
                ],
            )
            .await?;
        let candidates = rows
            .iter()
            .map(|r| resolution_candidate(&Columns::new(r, 0, &CANDIDATE, "gnomon.resolve")))
            .collect::<Result<_, _>>()?;
        self.done(call, candidates)
    }

    /// As [`Caller::search`](crate::Caller::search), in this transaction.
    pub async fn search(
        &mut self,
        request: &SearchRequest<'_>,
        limit: i32,
    ) -> Result<SearchResults, Error> {
        match self.search_span() {
            Some(span) => {
                let search = self.search_rows(request, limit);
                child_span::within(span, search, child_span::of_store).await
            }
            None => self.search_rows(request, limit).await,
        }
    }

    /// The Search of [`search`](Self::search), in whichever span it is.
    async fn search_rows(
        &mut self,
        request: &SearchRequest<'_>,
        limit: i32,
    ) -> Result<SearchResults, Error> {
        let call = self.call();
        let embedding: Option<Vec<f32>> = request.embedding.map(<[f32]>::to_vec);
        let seeds: Vec<uuid::Uuid> = request.seeds.iter().map(|n| n.0).collect();
        let w = &request.weights;
        let rows = self
            .query(
                &format!(
                    "select {} from gnomon.search($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)",
                    SEARCH_HIT.join(", ")
                ),
                &[
                    (&self.tenant.0, Type::UUID),
                    (&request.text, Type::TEXT),
                    (&embedding, Type::FLOAT4_ARRAY),
                    (&request.as_of.valid_at, Type::TIMESTAMPTZ),
                    (&request.as_of.known_at, Type::TIMESTAMPTZ),
                    (&seeds, Type::UUID_ARRAY),
                    (&request.depth, Type::INT4),
                    (&w.vector, Type::FLOAT8),
                    (&w.full_text, Type::FLOAT8),
                    (&w.neighbourhood, Type::FLOAT8),
                    (&w.mentions, Type::FLOAT8),
                    (&w.connectedness, Type::FLOAT8),
                    (&limit, Type::INT4),
                ],
            )
            .await?;
        let mut results = rows
            .iter()
            .map(|r| search_result(&Columns::new(r, 0, &SEARCH_HIT, "gnomon.search")))
            .collect::<Result<Vec<_>, _>>()?;
        // A Community's lasting ID is not in the Search result of the Store, so
        // the ones the page holds are read in one more query, under the same
        // policies.
        let communities: Vec<uuid::Uuid> = results
            .iter()
            .filter_map(|r| match r.hit {
                SearchHit::Community(c) => Some(c.0),
                _ => None,
            })
            .collect();
        if !communities.is_empty() {
            let lasting = self
                .query(
                    &format!(
                        "select {} from gnomon.community
                         where tenant_id = $1 and id = any($2)",
                        LASTING_COMMUNITY.join(", ")
                    ),
                    &[
                        (&self.tenant.0, Type::UUID),
                        (&communities, Type::UUID_ARRAY),
                    ],
                )
                .await?;
            let lasting = lasting
                .iter()
                .map(|r| {
                    lasting_community(&Columns::new(r, 0, &LASTING_COMMUNITY, "gnomon.community"))
                })
                .collect::<Result<HashMap<_, _>, _>>()?;
            for result in &mut results {
                if let SearchHit::Community(c) = result.hit {
                    result.lasting_community = lasting.get(&c).copied();
                }
            }
        }
        let episodes = self.search_episodes(request, embedding.as_ref()).await?;
        self.done(call, SearchResults { results, episodes })
    }

    /// The Episodes of [`search`](Self::search), from a ranking of their own.
    async fn search_episodes(
        &mut self,
        request: &SearchRequest<'_>,
        embedding: Option<&Vec<f32>>,
    ) -> Result<Vec<EpisodeHit>, Error> {
        if request.episode_limit == 0 {
            return Ok(Vec::new());
        }
        let (only, but) = match request.conversation {
            None => (None, None),
            Some(ConversationFilter::Only(c)) => (Some(c.as_str()), None),
            Some(ConversationFilter::AllBut(c)) => (None, Some(c.as_str())),
        };
        let rows = self
            .query(
                &format!(
                    "select {} from gnomon.search_episodes($1, $2, $3, $4, $5, $6, $7, $8, $9)",
                    EPISODE_HIT.join(", ")
                ),
                &[
                    (&self.tenant.0, Type::UUID),
                    (&request.text, Type::TEXT),
                    (&embedding, Type::FLOAT4_ARRAY),
                    (&request.as_of.known_at, Type::TIMESTAMPTZ),
                    (&only, Type::TEXT),
                    (&but, Type::TEXT),
                    (&request.weights.vector, Type::FLOAT8),
                    (&request.weights.full_text, Type::FLOAT8),
                    (&request.episode_limit, Type::INT4),
                ],
            )
            .await?;
        rows.iter()
            .map(|r| episode_hit(&Columns::new(r, 0, &EPISODE_HIT, "gnomon.search_episodes")))
            .collect()
    }
}

/// The columns of `gnomon.resolve`, in the order [`resolution_candidate`]
/// reads them.
const CANDIDATE: [&str; 16] = [
    "node_id",
    "scope",
    "name",
    "alias",
    "score",
    "rank",
    "full_text_version_id",
    "full_text_name",
    "full_text_alias",
    "full_text_score",
    "full_text_rank",
    "vector_version_id",
    "vector_name",
    "vector_alias",
    "vector_distance",
    "vector_rank",
];

/// The columns of `gnomon.search`, in the order [`search_result`] reads them.
const SEARCH_HIT: [&str; 17] = [
    "kind",
    "id",
    "node_id",
    "edge_id",
    "scope",
    "score",
    "rank",
    "vector_distance",
    "vector_rank",
    "full_text_score",
    "full_text_rank",
    "neighbourhood_depth",
    "neighbourhood_rank",
    "mentions",
    "mentions_rank",
    "connectedness",
    "connectedness_rank",
];

/// The columns of `gnomon.search_episodes`, in the order [`episode_hit`] reads
/// them.
const EPISODE_HIT: [&str; 14] = [
    "episode_id",
    "scope",
    "speaker",
    "reference_time",
    "evidence",
    "ordinal",
    "starts_at",
    "content",
    "score",
    "rank",
    "vector_distance",
    "vector_rank",
    "full_text_score",
    "full_text_rank",
];

/// The columns of `gnomon.community` that a Search reads for the Communities
/// it found.
const LASTING_COMMUNITY: [&str; 2] = ["id", "lasting_id"];

/// A Resolution candidate from `columns`, a shape of [`CANDIDATE`].
fn resolution_candidate<R: ColumnSource>(
    columns: &Columns<'_, R>,
) -> Result<ResolutionCandidate, Error> {
    let full_text = match columns.get::<Option<uuid::Uuid>>(6)? {
        Some(version) => Some(FullTextNameMatch {
            version: VersionId(version),
            name: columns.get(7)?,
            alias: columns.get(8)?,
            score: columns.get(9)?,
            rank: columns.get(10)?,
        }),
        None => None,
    };
    let vector = match columns.get::<Option<uuid::Uuid>>(11)? {
        Some(version) => Some(VectorNameMatch {
            version: VersionId(version),
            name: columns.get(12)?,
            alias: columns.get(13)?,
            distance: columns.get(14)?,
            rank: columns.get(15)?,
        }),
        None => None,
    };
    Ok(ResolutionCandidate {
        node: NodeId(columns.get(0)?),
        scope: Scope::new(columns.get::<String>(1)?),
        name: columns.get(2)?,
        alias: columns.get(3)?,
        score: columns.get(4)?,
        rank: columns.get(5)?,
        full_text,
        vector,
    })
}

/// A Search result from `columns`, a shape of [`SEARCH_HIT`], without the
/// lasting ID of a Community, which the function does not return.
fn search_result<R: ColumnSource>(columns: &Columns<'_, R>) -> Result<SearchResult, Error> {
    let id: uuid::Uuid = columns.get(1)?;
    let hit = match columns.get::<&str>(0)? {
        "summary" => SearchHit::Summary {
            summary: SummaryId(id),
            node: NodeId(columns.get(2)?),
        },
        "community" => SearchHit::Community(CommunityId(id)),
        "version" => SearchHit::Version {
            version: VersionId(id),
            of: match columns.get::<Option<uuid::Uuid>>(2)? {
                Some(node) => Versioned::Node(NodeId(node)),
                None => Versioned::Edge(EdgeId(columns.get(3)?)),
            },
        },
        other => {
            return Err(columns.unexpected(0, format!("no search result kind is named {other:?}")));
        }
    };
    Ok(SearchResult {
        hit,
        lasting_community: None,
        scope: Scope::new(columns.get::<String>(4)?),
        score: columns.get(5)?,
        rank: columns.get(6)?,
        vector: branch(columns, 7, 8)?,
        full_text: branch(columns, 9, 10)?,
        neighbourhood: branch(columns, 11, 12)?,
        mentions: SignalRank {
            count: columns.get(13)?,
            rank: columns.get(14)?,
        },
        connectedness: SignalRank {
            count: columns.get(15)?,
            rank: columns.get(16)?,
        },
    })
}

/// An Episode a Search found, from `columns`, a shape of [`EPISODE_HIT`].
fn episode_hit<R: ColumnSource>(columns: &Columns<'_, R>) -> Result<EpisodeHit, Error> {
    Ok(EpisodeHit {
        episode: EpisodeId(columns.get(0)?),
        scope: Scope::new(columns.get::<String>(1)?),
        speaker: columns.get(2)?,
        reference_time: columns.get(3)?,
        evidence: columns.get(4)?,
        passage: Passage {
            ordinal: columns.get(5)?,
            starts_at: columns.get(6)?,
            content: columns.get(7)?,
        },
        score: columns.get(8)?,
        rank: columns.get(9)?,
        vector: branch(columns, 10, 11)?,
        full_text: branch(columns, 12, 13)?,
    })
}

/// What one branch of a Search found of a hit, from the columns `value` and
/// `rank`, or none when the branch did not find it.
fn branch<'r, T: FromSql<'r>, R: ColumnSource>(
    columns: &Columns<'r, R>,
    value: usize,
    rank: usize,
) -> Result<Option<BranchRank<T>>, Error> {
    Ok(match columns.get::<Option<i64>>(rank)? {
        Some(rank) => Some(BranchRank {
            value: columns.get(value)?,
            rank,
        }),
        None => None,
    })
}

/// A Community's ID and its lasting ID, from `columns`, a shape of
/// [`LASTING_COMMUNITY`].
fn lasting_community<R: ColumnSource>(
    columns: &Columns<'_, R>,
) -> Result<(CommunityId, LastingCommunityId), Error> {
    Ok((
        CommunityId(columns.get(0)?),
        LastingCommunityId(columns.get(1)?),
    ))
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use tokio_postgres::types::Type;

    use super::*;
    use crate::transaction::columns::{FakeRow, assert_refuses, id, unexpected};

    /// A row of `gnomon.resolve` with both name matches.
    fn candidate_row() -> FakeRow {
        FakeRow::default()
            .with(&id(1), Type::UUID)
            .with(&"people", Type::TEXT)
            .with(&"Ada", Type::TEXT)
            .with(&false, Type::BOOL)
            .with(&0.5_f64, Type::FLOAT8)
            .with(&1_i64, Type::INT8)
            .with(&Some(id(2)), Type::UUID)
            .with(&"Ada Lovelace", Type::TEXT)
            .with(&true, Type::BOOL)
            .with(&0.25_f64, Type::FLOAT8)
            .with(&2_i64, Type::INT8)
            .with(&Some(id(3)), Type::UUID)
            .with(&"A. Lovelace", Type::TEXT)
            .with(&false, Type::BOOL)
            .with(&0.125_f64, Type::FLOAT8)
            .with(&3_i64, Type::INT8)
    }

    fn decode_candidate(row: &FakeRow) -> Result<ResolutionCandidate, Error> {
        resolution_candidate(&Columns::new(row, 0, &CANDIDATE, "gnomon.resolve"))
    }

    /// A row of `gnomon.search` of `kind`, found by every branch.
    fn hit_row(kind: &str) -> FakeRow {
        FakeRow::default()
            .with(&kind, Type::TEXT)
            .with(&id(1), Type::UUID)
            .with(&Some(id(2)), Type::UUID)
            .with(&Some(id(3)), Type::UUID)
            .with(&"people", Type::TEXT)
            .with(&0.5_f64, Type::FLOAT8)
            .with(&1_i64, Type::INT8)
            .with(&Some(0.25_f64), Type::FLOAT8)
            .with(&Some(2_i64), Type::INT8)
            .with(&Some(0.125_f64), Type::FLOAT8)
            .with(&Some(3_i64), Type::INT8)
            .with(&Some(4_i32), Type::INT4)
            .with(&Some(5_i64), Type::INT8)
            .with(&6_i64, Type::INT8)
            .with(&Some(7_i64), Type::INT8)
            .with(&8_i64, Type::INT8)
            .with(&Some(9_i64), Type::INT8)
    }

    fn decode_hit(row: &FakeRow) -> Result<SearchResult, Error> {
        search_result(&Columns::new(row, 0, &SEARCH_HIT, "gnomon.search"))
    }

    #[test]
    fn a_well_formed_row_decodes_to_its_candidate() {
        assert_eq!(
            decode_candidate(&candidate_row()).unwrap(),
            ResolutionCandidate {
                node: NodeId(id(1)),
                scope: Scope::new("people"),
                name: "Ada".into(),
                alias: false,
                score: 0.5,
                rank: 1,
                full_text: Some(FullTextNameMatch {
                    version: VersionId(id(2)),
                    name: "Ada Lovelace".into(),
                    alias: true,
                    score: 0.25,
                    rank: 2,
                }),
                vector: Some(VectorNameMatch {
                    version: VersionId(id(3)),
                    name: "A. Lovelace".into(),
                    alias: false,
                    distance: 0.125,
                    rank: 3,
                }),
            }
        );
        let found = decode_candidate(&candidate_row().nulled(6).nulled(11)).unwrap();
        assert_eq!(found.full_text, None);
        assert_eq!(found.vector, None);
    }

    #[test]
    fn a_candidate_row_that_does_not_match_is_refused() {
        assert_refuses(
            &candidate_row(),
            "gnomon.resolve",
            &CANDIDATE,
            &[6, 11],
            &[],
            decode_candidate,
        );
    }

    #[test]
    fn a_well_formed_row_decodes_to_its_search_result() {
        assert_eq!(
            decode_hit(&hit_row("summary")).unwrap(),
            SearchResult {
                hit: SearchHit::Summary {
                    summary: SummaryId(id(1)),
                    node: NodeId(id(2)),
                },
                lasting_community: None,
                scope: Scope::new("people"),
                score: 0.5,
                rank: 1,
                vector: Some(BranchRank {
                    value: 0.25,
                    rank: 2,
                }),
                full_text: Some(BranchRank {
                    value: 0.125,
                    rank: 3,
                }),
                neighbourhood: Some(BranchRank { value: 4, rank: 5 }),
                mentions: SignalRank {
                    count: 6,
                    rank: Some(7),
                },
                connectedness: SignalRank {
                    count: 8,
                    rank: Some(9),
                },
            }
        );

        let unfound = decode_hit(&hit_row("summary").nulled(8).nulled(10).nulled(12)).unwrap();
        assert_eq!(unfound.vector, None);
        assert_eq!(unfound.full_text, None);
        assert_eq!(unfound.neighbourhood, None);
    }

    /// Each kind of result, with the columns that name what it is of. A
    /// Version of an Edge has no Node ID.
    #[test]
    fn each_kind_of_search_result_decodes_and_refuses_a_row_that_does_not_match() {
        for (row, hit, nullable, unread) in [
            (
                hit_row("summary"),
                SearchHit::Summary {
                    summary: SummaryId(id(1)),
                    node: NodeId(id(2)),
                },
                &[8, 10, 12, 14, 16][..],
                &[3][..],
            ),
            (
                hit_row("community"),
                SearchHit::Community(CommunityId(id(1))),
                &[8, 10, 12, 14, 16][..],
                &[2, 3][..],
            ),
            (
                hit_row("version"),
                SearchHit::Version {
                    version: VersionId(id(1)),
                    of: Versioned::Node(NodeId(id(2))),
                },
                &[2, 8, 10, 12, 14, 16][..],
                &[3][..],
            ),
            (
                hit_row("version").nulled(2),
                SearchHit::Version {
                    version: VersionId(id(1)),
                    of: Versioned::Edge(EdgeId(id(3))),
                },
                &[8, 10, 12, 14, 16][..],
                &[2][..],
            ),
        ] {
            assert_eq!(decode_hit(&row).unwrap().hit, hit);
            assert_refuses(
                &row,
                "gnomon.search",
                &SEARCH_HIT,
                nullable,
                unread,
                decode_hit,
            );
        }
    }

    #[test]
    fn a_summary_with_no_node_is_refused() {
        assert_eq!(
            unexpected(decode_hit(&hit_row("summary").nulled(2))),
            "gnomon.search, column node_id: null, which the column cannot hold"
        );
    }

    #[test]
    fn an_unknown_search_result_kind_names_the_column_and_the_kind() {
        assert_eq!(
            unexpected(decode_hit(&hit_row("alias"))),
            "gnomon.search, column kind: no search result kind is named \"alias\""
        );
    }

    #[test]
    fn a_well_formed_row_decodes_to_its_episode_hit_and_one_that_does_not_is_refused() {
        let said_at: Timestamp = "2026-03-01T00:00:00Z".parse().unwrap();
        let row = FakeRow::default()
            .with(&id(1), Type::UUID)
            .with(&"people", Type::TEXT)
            .with(&Some("Priya"), Type::TEXT)
            .with(&said_at, Type::TIMESTAMPTZ)
            .with(&false, Type::BOOL)
            .with(&2_i32, Type::INT4)
            .with(&1500_i32, Type::INT4)
            .with(&"I moved.", Type::TEXT)
            .with(&0.5_f64, Type::FLOAT8)
            .with(&3_i64, Type::INT8)
            .with(&Some(0.125_f64), Type::FLOAT8)
            .with(&Some(2_i64), Type::INT8)
            .with(&Some(0.25_f64), Type::FLOAT8)
            .with(&Some(4_i64), Type::INT8);
        let decode = |row: &FakeRow| {
            episode_hit(&Columns::new(
                row,
                0,
                &EPISODE_HIT,
                "gnomon.search_episodes",
            ))
        };

        assert_eq!(
            decode(&row).unwrap(),
            EpisodeHit {
                episode: EpisodeId(id(1)),
                scope: Scope::new("people"),
                speaker: Some("Priya".into()),
                reference_time: said_at,
                evidence: false,
                passage: Passage {
                    ordinal: 2,
                    starts_at: 1500,
                    content: "I moved.".into(),
                },
                score: 0.5,
                rank: 3,
                vector: Some(BranchRank {
                    value: 0.125,
                    rank: 2,
                }),
                full_text: Some(BranchRank {
                    value: 0.25,
                    rank: 4,
                }),
            }
        );
        assert_eq!(decode(&row.clone().nulled(2)).unwrap().speaker, None);
        assert_eq!(decode(&row.clone().nulled(11)).unwrap().vector, None);
        assert_eq!(decode(&row.clone().nulled(13)).unwrap().full_text, None);
        assert_refuses(
            &row,
            "gnomon.search_episodes",
            &EPISODE_HIT,
            &[2, 11, 13],
            &[],
            decode,
        );
    }

    #[test]
    fn a_lasting_id_decodes_and_refuses_a_row_that_does_not_match() {
        let row = FakeRow::default()
            .with(&id(1), Type::UUID)
            .with(&id(2), Type::UUID);
        let decode = |row: &FakeRow| {
            lasting_community(&Columns::new(
                row,
                0,
                &LASTING_COMMUNITY,
                "gnomon.community",
            ))
        };

        assert_eq!(
            decode(&row).unwrap(),
            (CommunityId(id(1)), LastingCommunityId(id(2)))
        );
        assert_refuses(
            &row,
            "gnomon.community",
            &LASTING_COMMUNITY,
            &[],
            &[],
            decode,
        );
    }
}
