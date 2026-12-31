//! The two stages that call the embedder. The Passage stage gives each Passage
//! of the Episode its vector ([`run_passages`], ADR-0061).
//!
//! The embeddings stage stores one vector for each text of the Episode's Scope
//! that has none (ADR-0010, #36).
//!
//! The stage runs after the Sentence stage, so a new Sentence has its vector
//! when the call returns. It asks the Store's gap listing for the texts of
//! the Episode's Versions that lack an embedding: Node names and Aliases,
//! Node Version search texts and Sentences. The listing
//! names each text once, and leaves out a text whose vector the Scope
//! already holds, so a repeated text costs no call and a retry skips what an
//! earlier attempt stored.
//!
//! The texts go to the embedder as documents, in batches of at most the
//! embedder's `max_batch`. Each batch commits in its own Store transaction,
//! with one `store_embedding` call for each vector, so a later batch that
//! fails keeps the vectors already stored. The last batch commits with the
//! stage record. A conflict runs the batch's transaction again with the
//! vectors still in memory, so it costs no second embedder call, and the
//! vectors are stored nowhere else.
//!
//! The stage embeds the texts of the Versions the Episode cites, up to a
//! limit: the names and Aliases of its Nodes, the search texts of its Node
//! and Edge Versions, and so the Sentences of its Edges. A backlog of texts
//! elsewhere in the Scope costs the call nothing. `maintain` repairs those.

use super::graph::Failure;
use super::rerun::{Committer, Finish, commit_with_usage};
use super::usage::{self, Metered};
use super::{EmbeddingWrite, PassageEmbeddingWrite, Timing};
use crate::embed::{EmbedError, Embedder, InputKind};
use crate::model::attempt::{Model, Task, attempt};
use crate::model::{AttemptBudget, Retries};
use crate::{
    Caller, EpisodeId, Error, Gap, GapCursor, Scope, StageOutcome, StageRecord, StageUsage,
    StageWrite, TenantId,
};

/// The most texts one run of the stage embeds. Any beyond are left for
/// `maintain`, so one `add_episode` call is not charged for a large backlog.
const MAX_TEXTS: usize = 1000;

/// How many gaps one page of the listing holds.
const PAGE: i32 = 500;

pub(super) struct Context<'a> {
    pub models: &'a Metered<'a>,
    pub embedder: &'a dyn Embedder,
    pub timing: &'a Timing,
    pub budget: AttemptBudget,
}

/// A text with no embedding, and its hash as the Store names it.
struct Missing {
    hash: String,
    text: String,
}

pub(super) async fn run(
    cx: Context<'_>,
    caller: &Caller<'_>,
    tenant: TenantId,
    episode: EpisodeId,
    claim: &StageRecord,
) -> Result<EmbeddingWrite, Failure> {
    let (scope, missing) = gather(caller, tenant, episode).await?;
    let mut out = EmbeddingWrite::default();
    let to = Committer {
        caller,
        tenant,
        timing: cx.timing,
    };
    let batches: Vec<&[Missing]> = missing.chunks(cx.embedder.max_batch().max(1)).collect();
    if batches.is_empty() {
        let usage = cx.models.usage();
        let finish = Finish {
            claim,
            then: None,
            usage: &usage,
        };
        commit(&to, &scope, &[], &mut out, Some(&finish)).await?;
        return Ok(out);
    }
    let last = batches.len() - 1;
    for (i, batch) in batches.iter().enumerate() {
        // A failed batch ends the stage. Earlier batches are stored.
        let vectors = embed(&cx, texts_of(batch)).await?;
        let stored: Vec<(&str, Vec<f32>)> =
            batch.iter().map(|m| m.hash.as_str()).zip(vectors).collect();
        let done = i == last;
        let usage = if done { cx.models.usage() } else { Vec::new() };
        let finish = done.then_some(Finish {
            claim,
            then: None,
            usage: &usage,
        });
        commit(&to, &scope, &stored, &mut out, finish.as_ref()).await?;
        if done {
            usage::trace(episode, &claim.stage, &usage);
        }
    }
    Ok(out)
}

fn texts_of(batch: &[Missing]) -> Vec<String> {
    batch.iter().map(|m| m.text.clone()).collect()
}

/// The Passage embedding stage (ADR-0061): one vector for each Passage of the
/// Episode that has none, in batches as the embeddings stage sends them. The
/// last batch commits with the stage record. It reads what is missing, so a
/// retry embeds only that. There is no limit on the Passages of a run, as
/// nothing else would embed the rest.
pub(super) async fn run_passages(
    cx: Context<'_>,
    caller: &Caller<'_>,
    tenant: TenantId,
    episode: EpisodeId,
    claim: &StageRecord,
) -> Result<PassageEmbeddingWrite, Failure> {
    let mut tx = caller.transaction(tenant).await?;
    let missing = tx.passages_without_embedding(episode).await?;
    tx.rollback().await?;
    let mut out = PassageEmbeddingWrite::default();
    let to = Committer {
        caller,
        tenant,
        timing: cx.timing,
    };
    let mut batches = missing.chunks(cx.embedder.max_batch().max(1)).peekable();
    loop {
        // With nothing missing, one empty batch finishes the stage.
        let batch = batches.next().unwrap_or_default();
        let done = batches.peek().is_none();
        let vectors = if batch.is_empty() {
            Vec::new()
        } else {
            embed(&cx, batch.iter().map(|p| p.text.clone()).collect()).await?
        };
        let stored: Vec<(i32, Vec<f32>)> = batch.iter().map(|p| p.ordinal).zip(vectors).collect();
        let usage = if done { cx.models.usage() } else { Vec::new() };
        let finish = done.then_some(Finish {
            claim,
            then: None,
            usage: &usage,
        });
        commit_passages(&to, claim, &stored, finish.as_ref()).await?;
        out.passages
            .extend(stored.iter().map(|(ordinal, _)| ordinal));
        if done {
            usage::trace(episode, &claim.stage, &usage);
            return Ok(out);
        }
    }
}

/// [`commit`], for a batch of Passage vectors.
async fn commit_passages(
    to: &Committer<'_>,
    claim: &StageRecord,
    vectors: &[(i32, Vec<f32>)],
    finish: Option<&Finish<'_>>,
) -> Result<(), Failure> {
    match commit_with_usage(to.timing, finish.map(|f| f.usage), |usage| {
        store_passages(to, claim, vectors, finish, usage)
    })
    .await
    {
        Err(Error::InvalidWrite(_)) => Err(Failure::Stale),
        other => Ok(other?),
    }
}

/// The record is finished before the vectors are written, so this and an
/// Erasure of the Episode take the record and then the Passages, and neither
/// waits for the other while holding what it wants.
///
/// An Episode may be erased and recorded again under its ID while the
/// embedder call is out. Only the last batch finishes the record, which
/// refuses a lost claim, so [`still_claimed`] looks for the claim's id in every
/// batch. It looks after the writes: they lock the record or the Passages, so
/// no Erasure commits before this does.
async fn store_passages(
    to: &Committer<'_>,
    claim: &StageRecord,
    vectors: &[(i32, Vec<f32>)],
    finish: Option<&Finish<'_>>,
    usage: Option<&[StageUsage]>,
) -> Result<(), Error> {
    let mut tx = to.caller.transaction(to.tenant).await?;
    if let (Some(finish), Some(usage)) = (finish, usage) {
        tx.write_stages(&[StageWrite::finish(
            finish.claim,
            StageOutcome::Succeeded,
            usage.to_vec(),
        )])
        .await?;
    }
    for (ordinal, vector) in vectors {
        tx.store_passage_embedding(claim.episode, *ordinal, vector)
            .await?;
    }
    if !still_claimed(&tx.stage_records(claim.episode).await?, claim) {
        tx.rollback().await?;
        return Err(Error::StageClaimLost(format!(
            "the claim of stage {} of Episode {} is no longer held",
            claim.stage, claim.episode
        )));
    }
    tx.commit().await
}

/// Whether the latest claim of the stage in `records` is `claim`, and not one
/// of another worker or of an Episode recorded again under the same ID.
fn still_claimed(records: &[StageRecord], claim: &StageRecord) -> bool {
    records
        .iter()
        .any(|r| r.stage == claim.stage && r.claim_id == claim.claim_id)
}

/// The texts of the Versions the Episode cites that have no embedding, as
/// the Store lists them now.
async fn gather(
    caller: &Caller<'_>,
    tenant: TenantId,
    episode: EpisodeId,
) -> Result<(Scope, Vec<Missing>), Failure> {
    let mut tx = caller.transaction(tenant).await?;
    let Some(row) = tx.read_episode(episode).await? else {
        return Err(Failure::Store(Error::InvalidWrite(format!(
            "Episode {episode} is not visible to the caller"
        ))));
    };
    let gaps = tx
        .list_episode_gaps(&row.scope, episode, MAX_TEXTS as i32)
        .await?;
    tx.rollback().await?;
    let missing = gaps
        .into_iter()
        .filter_map(|gap| match gap {
            Gap::Embedding { text_hash, text } => Some(Missing {
                hash: text_hash,
                text,
            }),
            _ => None,
        })
        .collect();
    Ok((row.scope, missing))
}

/// The texts of `scope` that have no embedding, as the Store lists them now,
/// up to the stage's limit. It ends `tx`.
async fn gather_in(mut tx: crate::Transaction, scope: &Scope) -> Result<Vec<Missing>, Failure> {
    let mut missing: Vec<Missing> = Vec::new();
    let mut after: Option<GapCursor> = None;
    'pages: loop {
        let page = tx.list_gaps(scope, after.as_ref(), PAGE).await?;
        for gap in &page.gaps {
            match gap {
                Gap::Embedding { text_hash, text } => {
                    missing.push(Missing {
                        hash: text_hash.clone(),
                        text: text.clone(),
                    });
                    if missing.len() >= MAX_TEXTS {
                        break 'pages;
                    }
                }
                // Sentences come before embeddings in the listing.
                Gap::Sentence { .. } => {}
                // Summaries and Communities come after.
                _ => break 'pages,
            }
        }
        match page.next {
            Some(next) if !page.gaps.is_empty() => after = Some(next),
            _ => break,
        }
    }
    tx.rollback().await?;
    Ok(missing)
}

/// One embedder call for a batch, sent again after a transient failure
/// within the budget. The vectors come back in the order of the batch.
async fn embed(cx: &Context<'_>, texts: Vec<String>) -> Result<Vec<Vec<f32>>, Failure> {
    let mut retries = Retries::new(cx.budget);
    let model = Model::of_embedder(cx.embedder);
    let mut number = 1;
    let embedded = loop {
        let call = cx.embedder.embed(&texts, InputKind::Document);
        match attempt(Task::Embeddings, &model, number, call).await {
            Ok(embedded) => break embedded,
            Err(error) => {
                if !retries
                    .again(error.is_transient(), error.retry_after())
                    .await
                {
                    return Err(Failure::Embed(error));
                }
            }
        }
        number += 1;
    };
    cx.models.embedded(&model.name, embedded.usage.as_ref());
    if embedded.vectors.len() != texts.len() {
        return Err(Failure::Embed(EmbedError::UnexpectedResponse(
            "it does not embed each text once",
        )));
    }
    Ok(embedded.vectors)
}

/// Stores a batch's vectors, and with `done` the stage record, in one
/// transaction. A conflict runs it again. A text that is gone, as an Erasure
/// or a newer Version replaced it since the listing, is [`Failure::Stale`].
async fn commit(
    to: &Committer<'_>,
    scope: &Scope,
    vectors: &[(&str, Vec<f32>)],
    out: &mut EmbeddingWrite,
    finish: Option<&Finish<'_>>,
) -> Result<(), Failure> {
    match commit_with_usage(to.timing, finish.map(|f| f.usage), |usage| {
        store(to, scope, vectors, finish, usage)
    })
    .await
    {
        Err(Error::InvalidWrite(_)) => Err(Failure::Stale),
        Err(e) => Err(Failure::from(e)),
        Ok(()) => {
            out.texts
                .extend(vectors.iter().map(|(hash, _)| (*hash).to_owned()));
            Ok(())
        }
    }
}

async fn store(
    to: &Committer<'_>,
    scope: &Scope,
    vectors: &[(&str, Vec<f32>)],
    finish: Option<&Finish<'_>>,
    usage: Option<&[StageUsage]>,
) -> Result<(), Error> {
    let mut tx = to.caller.transaction(to.tenant).await?;
    for (hash, vector) in vectors {
        tx.store_embedding(scope, hash, vector).await?;
    }
    if let (Some(finish), Some(usage)) = (finish, usage) {
        tx.write_stages(&[StageWrite::finish(
            finish.claim,
            StageOutcome::Succeeded,
            usage.to_vec(),
        )])
        .await?;
    }
    tx.commit().await
}

/// What one `maintain` pass over the embedding gaps did.
#[derive(Debug, Default)]
pub(super) struct Repaired {
    /// The hash of each text that gained a vector.
    pub written: Vec<String>,
    /// The hash of each text the embedder rejects on its own, which no retry
    /// changes.
    pub refused: Vec<String>,
    /// The failure that ended the pass early, if one did.
    pub failure: Option<Failure>,
}

/// Whether the embedder rejected its input, so the same input is rejected
/// again: a bad request, a payload too large or an unprocessable entity.
/// Other statuses, such as a refused key, say nothing of a text.
fn rejects_input(error: &EmbedError) -> bool {
    matches!(error, EmbedError::Status { status, .. } if matches!(*status, 400 | 413 | 422))
}

/// Embeds the texts of `scope` that have no vector, up to the stage's limit,
/// with no stage record (`maintain`, #39). A batch the embedder rejects is
/// sent again one text at a time, so only a text it rejects on its own is
/// reported as refused. Any other failure ends the pass, and what earlier
/// batches stored stays.
pub(super) async fn repair(
    cx: &Context<'_>,
    caller: &Caller<'_>,
    tenant: TenantId,
    scope: &Scope,
) -> Result<Repaired, Failure> {
    let tx = caller.transaction(tenant).await?;
    let missing = gather_in(tx, scope).await?;
    let to = Committer {
        caller,
        tenant,
        timing: cx.timing,
    };
    let mut out = Repaired::default();
    for batch in missing.chunks(cx.embedder.max_batch().max(1)) {
        let mut stored: Vec<(&str, Vec<f32>)> = Vec::new();
        match embed(cx, texts_of(batch)).await {
            Ok(vectors) => {
                stored.extend(batch.iter().map(|m| m.hash.as_str()).zip(vectors));
            }
            Err(Failure::Embed(e)) if rejects_input(&e) => {
                for item in batch {
                    match embed(cx, texts_of(std::slice::from_ref(item))).await {
                        Ok(vectors) => {
                            stored.extend(std::iter::once(item.hash.as_str()).zip(vectors));
                        }
                        Err(Failure::Embed(e)) if rejects_input(&e) => {
                            out.refused.push(item.hash.clone());
                        }
                        Err(failure) => {
                            out.failure = Some(failure);
                            break;
                        }
                    }
                }
            }
            Err(failure) => {
                out.failure = Some(failure);
                return Ok(out);
            }
        }
        let mut write = EmbeddingWrite::default();
        match commit(&to, scope, &stored, &mut write, None).await {
            Ok(()) => out.written.extend(write.texts),
            // A text gone since the listing: the next pass lists again.
            Err(Failure::Stale) => {}
            Err(failure) => {
                out.failure = Some(failure);
                return Ok(out);
            }
        }
        if out.failure.is_some() {
            return Ok(out);
        }
    }
    Ok(out)
}
