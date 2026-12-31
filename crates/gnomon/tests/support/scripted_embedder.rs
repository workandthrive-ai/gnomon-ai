//! The conformance suite's scripted embedder, as a runner in Rust gives it to
//! its Pipeline.

use std::sync::Arc;

use gnomon::embed::{EmbedError, EmbedFuture, Embedded, Embedder, InputKind};
use gnomon_conformance::script::scripted_embedding;

struct Scripted;

impl Embedder for Scripted {
    fn max_batch(&self) -> usize {
        100
    }

    fn model_name(&self) -> String {
        "scripted-embedder".to_owned()
    }

    fn embed<'a>(&'a self, texts: &'a [String], _: InputKind) -> EmbedFuture<'a> {
        Box::pin(async move {
            let vectors = texts
                .iter()
                .map(|t| scripted_embedding(t))
                .collect::<Option<Vec<_>>>()
                .ok_or(EmbedError::Status {
                    status: 503,
                    code: None,
                    retry_after: None,
                })?;
            Ok(Embedded {
                vectors,
                usage: None,
            })
        })
    }
}

/// The embedder of a case that asks for one, and none of one that does not.
pub fn for_case(case: &gnomon_conformance::Case) -> Option<Arc<dyn Embedder>> {
    case.embedder
        .then(|| Arc::new(Scripted) as Arc<dyn Embedder>)
}
