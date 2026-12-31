//! Search above the Store (#420, ADR-0035): it embeds the query text for a
//! caller that sends no embedding. The Store makes no model call.

use super::Pipeline;
use crate::child_span::{self, child_span};
use crate::embed::InputKind;
use crate::model::attempt::{Failed, Model, Task, attempt};
use crate::model::for_tenant;
use crate::{Caller, Error, SearchRequest, SearchResults, TenantId};

/// What one [`Pipeline::search`] found.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Searched {
    /// What the Store's Search returned.
    pub found: SearchResults,
    /// Whether the Pipeline embedded the query text for this Search. False
    /// for an embedding of the caller's own.
    pub embedded: bool,
}

impl Pipeline {
    /// As [`Caller::search`], by vector too when the request has no embedding
    /// and the Pipeline has an embedder: it embeds the query text, with the
    /// query input type.
    ///
    /// It makes no call for a text that is empty or only white space, or for a
    /// vector weight of 0. It makes one attempt, and searches by text alone
    /// when that fails. The Tenant is checked before the call, in a
    /// transaction of its own that ends before it, so no connection is held
    /// during the call.
    ///
    /// Only the Store's errors are returned.
    pub async fn search(
        &self,
        caller: &Caller<'_>,
        tenant: impl Into<Option<TenantId>>,
        request: &SearchRequest<'_>,
        limit: i32,
    ) -> Result<Searched, Error> {
        let tenant = tenant.into();
        let wanted = request.embedding.is_none()
            && request.weights.vector > 0.0
            && !request.text.trim().is_empty();
        let embedding = if wanted && self.embedder.is_some() {
            let mut probe = caller.transaction(tenant).await?;
            let share = probe.share_tenant().await;
            probe.rollback().await?;
            self.embed_query(share?, request.text).await
        } else {
            None
        };
        let embedded = embedding.is_some();
        let request = SearchRequest {
            embedding: embedding.as_deref().or(request.embedding),
            ..request.clone()
        };
        let found = caller.search(tenant, &request, limit).await?;
        Ok(Searched { found, embedded })
    }

    /// The vector of `query`, from one attempt on the embedder, or `None`
    /// with no embedder or when the attempt fails. `tenant` is the one the
    /// call is charged to.
    pub(super) async fn embed_query(
        &self,
        tenant: Option<TenantId>,
        query: &str,
    ) -> Option<Vec<f32>> {
        let embedder = self.embedder.as_ref()?;
        let texts = [query.to_owned()];
        // The call itself runs inside `for_tenant`, so an embedder that reads
        // the Tenant before its future starts sees it.
        let model = Model::of_embedder(embedder.as_ref());
        let embed = async {
            let call = embedder.embed(&texts, InputKind::Query);
            attempt(Task::Embeddings, &model, 1, call).await
        };
        let span = child_span!(target: "gnomon::pipeline", "pipeline.embed_query");
        let step = for_tenant(tenant, embed);
        let done = child_span::within(span, step, |done| match done {
            Ok(done) if done.vectors.len() == 1 => "ok".into(),
            Ok(_) => "embedder.unexpected_response".into(),
            Err(error) => error.outcome().into(),
        });
        match done.await {
            Ok(mut done) if done.vectors.len() == 1 => done.vectors.pop(),
            _ => None,
        }
    }
}
