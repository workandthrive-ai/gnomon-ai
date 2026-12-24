//! The registry of the Operations (ADR-0017). Each one is declared here
//! once, in [`REGISTRY`], and [`call`](super::call), the HTTP API and the
//! OpenAPI document read it.

use std::future::Future;
use std::pin::Pin;

use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::*;
use crate::Caller;
use crate::auth::Route;
use crate::pipeline::Pipeline;

type Answer<'a> = Pin<Box<dyn Future<Output = Result<Value, ApiError>> + Send + 'a>>;

/// One Operation, as every Surface that exposes it needs it.
pub struct Operation {
    /// The Operation's name: the HTTP route's last segment and the MCP
    /// tool's name.
    pub name: &'static str,
    /// The JSON Schema of the request body.
    pub request: fn(&mut SchemaGenerator) -> Schema,
    /// The JSON Schema of a successful response's body.
    pub response: fn(&mut SchemaGenerator) -> Schema,
    /// Whose token the Operation's HTTP route takes: [`Route::Api`], a
    /// user's, and the call runs as with `Store::as_user`, or
    /// [`Route::Queue`], a worker's, and it runs as with
    /// `Store::as_worker_with_claims`. A token of the other trust set is
    /// refused (ADR-0018).
    pub route: Route,
    /// How the server bounds the call in time. Every entry names a class,
    /// and the type has no default, so an Operation cannot be added without
    /// one (ADR-0030).
    pub deadline: DeadlineClass,
    /// Reads the body as the request type and runs the call.
    run: for<'a> fn(&'a Pipeline, &'a Caller<'a>, Value) -> Answer<'a>,
}

impl Operation {
    /// The entry of [`REGISTRY`] named `name`, if there is one.
    pub fn named(name: &str) -> Option<&'static Operation> {
        REGISTRY.iter().find(|operation| operation.name == name)
    }

    /// Reads `request`, the JSON body of the Operation's route, as its
    /// request type, runs the Operation as `caller` and returns its response
    /// as JSON. A body the request type refuses is
    /// [`ApiError::InvalidRequest`].
    ///
    /// A Tenant the body leaves out stays left out: [`call`](super::call)
    /// and the server's request gate fill it before they come here.
    pub async fn run(
        &self,
        pipeline: &Pipeline,
        caller: &Caller<'_>,
        request: Value,
    ) -> Result<Value, ApiError> {
        (self.run)(pipeline, caller, request).await
    }
}

/// How the server bounds an Operation in time (ADR-0030). A binding, which
/// runs in its caller's process, puts no deadline of its own on a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DeadlineClass {
    /// The Operation has no bound of its own, so the call ends after
    /// `server.request_deadline_seconds` and answers `unavailable`.
    Bounded,
    /// The Operation carries its own deadline, as `maintain` and `run_queue`
    /// do, and a second clock would cut it short.
    ExemptOwnDeadline,
    /// The Operation has no bound yet, and a request deadline would roll
    /// back a long `add_episode` or Erasure every time. Bounding it in time
    /// is the work of the later spec on timeouts and resource bounds (#281).
    ExemptForNow,
}

fn schema<T: JsonSchema>(generator: &mut SchemaGenerator) -> Schema {
    generator.subschema_for::<T>()
}

/// The body as the Operation's request type. A field it does not have, a
/// missing one or a value of the wrong type is `invalid_request`.
fn read<T: DeserializeOwned>(body: Value) -> Result<T, ApiError> {
    serde_json::from_value(body).map_err(|e| ApiError::InvalidRequest(e.to_string()))
}

fn answer<T: Serialize>(result: Result<T, ApiError>) -> Result<Value, ApiError> {
    Ok(serde_json::to_value(result?).expect("a response serializes"))
}

/// One entry of [`REGISTRY`]: the Operation's name, route and deadline class,
/// and its function in `gnomon::api` with the request and response types.
/// `pipeline` marks a function that takes the Pipeline, and `store` one that
/// takes the caller alone.
macro_rules! operation {
    ($name:ident, $route:ident, $deadline:ident,
     pipeline $function:ident($request:ident) -> $response:ident) => {
        operation!(@entry $name, $route, $deadline, $request, $response,
            |pipeline, caller, request| $function(pipeline, caller, &request))
    };
    ($name:ident, $route:ident, $deadline:ident,
     store $function:ident($request:ident) -> $response:ident) => {
        operation!(@entry $name, $route, $deadline, $request, $response,
            |_, caller, request| $function(caller, &request))
    };
    (@entry $name:ident, $route:ident, $deadline:ident, $request:ident, $response:ident,
     |$pipeline:pat_param, $caller:ident, $read:ident| $call:expr) => {
        Operation {
            name: $name,
            request: schema::<$request>,
            response: schema::<$response>,
            route: Route::$route,
            deadline: DeadlineClass::$deadline,
            run: |$pipeline, $caller, body| {
                Box::pin(async move {
                    let $read: $request = read(body)?;
                    answer($call.await)
                })
            },
        }
    };
}

/// Every Operation, in the order the bindings document them: the Pipeline
/// calls first, then the Store calls beside them (ADR-0016). Adding an
/// Operation adds an entry here.
///
/// The deadline classes (ADR-0030):
///
/// - [`DeadlineClass::Bounded`], every Operation with no bound of its own.
/// - [`DeadlineClass::ExemptOwnDeadline`], `maintain` and `run_queue`.
/// - [`DeadlineClass::ExemptForNow`], `add_episode` and the four Erasures,
///   which the later spec on timeouts and resource bounds bounds.
pub static REGISTRY: &[Operation] = &[
    // `wait` runs every stage inline, so no deadline fits `add_episode` yet.
    operation!(ADD_EPISODE, Api, ExemptForNow, pipeline add_episode(AddEpisodeRequest) -> AddEpisodeResponse),
    operation!(MAINTAIN, Api, ExemptOwnDeadline, pipeline maintain(MaintainRequest) -> MaintainResponse),
    operation!(CONTEXT, Api, Bounded, pipeline context(ContextRequest) -> ContextResponse),
    // The queue routes take a worker token, and run as the worker in the
    // Tenant and Scope its claims name (ADR-0018).
    operation!(RUN_QUEUE, Queue, ExemptOwnDeadline, pipeline run_queue(RunQueueRequest) -> RunQueueResponse),
    operation!(COUNT_DUE, Queue, Bounded, store count_due(CountDueRequest) -> DueView),
    operation!(GET_AS_OF, Api, Bounded, store get_as_of(GetAsOfRequest) -> GetAsOfResponse),
    operation!(TRAVERSE, Api, Bounded, store traverse(TraverseRequest) -> TraverseResponse),
    operation!(SEARCH, Api, Bounded, store search(SearchRequest) -> SearchResponse),
    operation!(CITATIONS, Api, Bounded, store citations(CitationsRequest) -> CitationsResponse),
    operation!(LIST_NODE_EPISODES, Api, Bounded, store list_node_episodes(ListNodeEpisodesRequest) -> ListNodeEpisodesResponse),
    operation!(RETRACT_EPISODE, Api, Bounded, store retract_episode(RetractEpisodeRequest) -> RetractEpisodeResponse),
    // The Erasures and Kind registration run for any verified caller: the
    // database refuses them with `forbidden` unless the deployment granted
    // EXECUTE on them to the caller's role (ADR-0009).
    operation!(ERASE_EPISODE, Api, ExemptForNow, store erase_episode(EraseEpisodeRequest) -> EraseEpisodeResponse),
    operation!(ERASE_NODE, Api, ExemptForNow, store erase_node(EraseNodeRequest) -> GraphErasureResponse),
    operation!(ERASE_EDGE, Api, ExemptForNow, store erase_edge(EraseEdgeRequest) -> GraphErasureResponse),
    operation!(ERASE_SCOPE, Api, ExemptForNow, store erase_scope(EraseScopeRequest) -> GraphErasureResponse),
    operation!(REGISTER_KIND, Api, Bounded, store register_kind(RegisterKindRequest) -> KindView),
    operation!(READ_KIND, Api, Bounded, store read_kind(ReadKindRequest) -> ReadKindResponse),
    operation!(KIND_SCHEMAS, Api, Bounded, store kind_schemas(KindSchemasRequest) -> KindSchemasResponse),
];

/// The name of every Operation, in [`REGISTRY`]'s order.
pub const OPERATIONS: [&str; REGISTRY.len()] = {
    let mut names = [""; REGISTRY.len()];
    let mut i = 0;
    while i < names.len() {
        names[i] = REGISTRY[i].name;
        i += 1;
    }
    names
};
