//! The registry of the Operations (ADR-0017). Each one is declared here
//! once, in [`REGISTRY`], and [`call`](super::call), the HTTP API, the
//! OpenAPI document and the MCP server read it.

use std::future::Future;
use std::pin::Pin;

use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tracing::Span;

use super::span::{operation_span, refused};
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
    /// How MCP exposes the Operation: the tool it is, or `None`, and then no
    /// MCP client can call it. Every entry states which, and there is no
    /// default, so an Operation cannot become a tool unasked (ADR-0019).
    pub mcp: Option<McpTool>,
    /// Reads the body as the request type and runs the call.
    run: for<'a> fn(&'a Pipeline, &'a Caller<'a>, Value) -> Answer<'a>,
    /// The span of a call, under the Operation's name.
    span: fn(&Caller<'_>) -> Span,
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

    /// Emits the span of a call that a Surface refuses with `error` while it
    /// reads `request`, before [`run`](Self::run), and returns `error`. A
    /// Surface that checks an argument of its own, as MCP's `add_episode`
    /// does, calls this so that the call still has its span.
    pub fn refused(&self, caller: &Caller<'_>, request: &Value, error: ApiError) -> ApiError {
        refused((self.span)(caller), caller, tenant_named(request), error)
    }
}

/// The Tenant a request body names, if it names one.
fn tenant_named(request: &Value) -> Option<uuid::Uuid> {
    request.get("tenant")?.as_str()?.parse().ok()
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

/// The MCP tool an Operation is (ADR-0019). The tool's name is the
/// Operation's.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct McpTool {
    /// Where the tool stands in the list a client is served: a lower position
    /// comes first. That list has an order of its own, which puts `context`,
    /// the main read, first, and no two tools share a position.
    pub position: u8,
    /// The tool's title, which a client may show.
    pub title: &'static str,
    /// Which of the MCP server's descriptions says what the tool returns.
    pub description: McpDescription,
    /// What the tool may do to the graph.
    pub effect: McpEffect,
    /// The JSON Schema of the request type as a document of its own, from a
    /// generator whose settings the caller chooses.
    pub input_schema: fn(SchemaGenerator) -> Schema,
    /// The same of the response type, or `None` when the tool publishes no
    /// output schema.
    pub output_schema: Option<fn(SchemaGenerator) -> Schema>,
    /// The tool is listed, and can be called, only when the deployment turns
    /// the Erasure switch on (`mcp.erasure`, ADR-0003).
    pub erasure_gated: bool,
}

/// What a tool may do to the graph, which sets the hints a client is given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum McpEffect {
    /// Reads, and changes nothing.
    Read,
    /// Adds to the graph, and removes nothing a later As-of read could see.
    Write,
    /// Erasure: deletes rows for good (ADR-0003).
    Erase,
}

/// Names a tool's description. The text is in the MCP server and not here,
/// because only a model that is served the tool reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum McpDescription {
    /// The description of `context`.
    Context,
    /// The description of `search`.
    Search,
    /// The description of `get_as_of`.
    GetAsOf,
    /// The description of `traverse`.
    Traverse,
    /// The description of `citations`.
    Citations,
    /// The description of `add_episode`.
    AddEpisode,
    /// The description of `retract_episode`.
    RetractEpisode,
    /// The description of `erase_episode`.
    EraseEpisode,
}

/// The schema of `T` as a whole document, not as a part of another.
fn document<T: JsonSchema>(generator: SchemaGenerator) -> Schema {
    generator.into_root_schema_for::<T>()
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

/// The [`Operation::mcp`] of one entry: `not_a_tool`, or the tool it is,
/// whose schemas come from the entry's own request and response types.
macro_rules! exposure {
    (not_a_tool, $request:ident, $response:ident) => {
        None
    };
    ({
        position: $position:literal,
        title: $title:literal,
        description: $description:ident,
        effect: $effect:ident,
        output_schema: $output:tt,
        erasure_gated: $gated:literal
    }, $request:ident, $response:ident) => {
        Some(McpTool {
            position: $position,
            title: $title,
            description: McpDescription::$description,
            effect: McpEffect::$effect,
            input_schema: document::<$request>,
            output_schema: exposure!(@output $output, $response),
            erasure_gated: $gated,
        })
    };
    (@output true, $response:ident) => {
        Some(document::<$response>)
    };
    (@output false, $response:ident) => {
        None
    };
}

/// One entry of [`REGISTRY`]: the Operation's name, route, deadline class and
/// MCP exposure, and its function in `gnomon::api` with the request and
/// response types. `pipeline` marks a function that takes the Pipeline, and
/// `store` one that takes the caller alone.
macro_rules! operation {
    ($name:ident, $route:ident, $deadline:ident, $mcp:tt,
     pipeline $function:ident($request:ident) -> $response:ident) => {
        operation!(@entry $name, $route, $deadline, $mcp, $request, $response,
            |pipeline, caller, request| $function(pipeline, caller, &request))
    };
    ($name:ident, $route:ident, $deadline:ident, $mcp:tt,
     store $function:ident($request:ident) -> $response:ident) => {
        operation!(@entry $name, $route, $deadline, $mcp, $request, $response,
            |_, caller, request| $function(caller, &request))
    };
    (@entry $name:ident, $route:ident, $deadline:ident, $mcp:tt,
     $request:ident, $response:ident,
     |$pipeline:pat_param, $caller:ident, $read:ident| $call:expr) => {
        Operation {
            name: $name,
            request: schema::<$request>,
            response: schema::<$response>,
            route: Route::$route,
            deadline: DeadlineClass::$deadline,
            mcp: exposure!($mcp, $request, $response),
            run: |$pipeline, $caller, body| {
                Box::pin(async move {
                    let tenant = tenant_named(&body);
                    let $read: $request = read(body).map_err(|error| {
                        refused(operation_span!($name, $caller), $caller, tenant, error)
                    })?;
                    answer($call.await)
                })
            },
            span: |caller| operation_span!($name, caller),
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
    operation!(
        ADD_EPISODE, Api, ExemptForNow, {
            position: 6,
            title: "Add Episode",
            description: AddEpisode,
            effect: Write,
            output_schema: true,
            erasure_gated: false
        },
        pipeline add_episode(AddEpisodeRequest) -> AddEpisodeResponse
    ),
    operation!(
        MAINTAIN, Api, ExemptOwnDeadline, not_a_tool,
        pipeline maintain(MaintainRequest) -> MaintainResponse
    ),
    operation!(
        CONTEXT, Api, Bounded, {
            position: 1,
            title: "Context",
            description: Context,
            effect: Read,
            output_schema: false,
            erasure_gated: false
        },
        pipeline context(ContextRequest) -> ContextResponse
    ),
    // The queue routes take a worker token, and run as the worker in the
    // Tenant and Scope its claims name (ADR-0018).
    operation!(
        RUN_QUEUE, Queue, ExemptOwnDeadline, not_a_tool,
        pipeline run_queue(RunQueueRequest) -> RunQueueResponse
    ),
    operation!(
        COUNT_DUE, Queue, Bounded, not_a_tool,
        store count_due(CountDueRequest) -> DueView
    ),
    operation!(
        GET_AS_OF, Api, Bounded, {
            position: 3,
            title: "As-of read",
            description: GetAsOf,
            effect: Read,
            output_schema: true,
            erasure_gated: false
        },
        store get_as_of(GetAsOfRequest) -> GetAsOfResponse
    ),
    operation!(
        TRAVERSE, Api, Bounded, {
            position: 4,
            title: "Traverse",
            description: Traverse,
            effect: Read,
            output_schema: true,
            erasure_gated: false
        },
        store traverse(TraverseRequest) -> TraverseResponse
    ),
    operation!(
        SEARCH, Api, Bounded, {
            position: 2,
            title: "Search",
            description: Search,
            effect: Read,
            output_schema: true,
            erasure_gated: false
        },
        store search(SearchRequest) -> SearchResponse
    ),
    operation!(
        CITATIONS, Api, Bounded, {
            position: 5,
            title: "Citations",
            description: Citations,
            effect: Read,
            output_schema: true,
            erasure_gated: false
        },
        store citations(CitationsRequest) -> CitationsResponse
    ),
    operation!(
        LIST_NODE_EPISODES, Api, Bounded, not_a_tool,
        store list_node_episodes(ListNodeEpisodesRequest) -> ListNodeEpisodesResponse
    ),
    operation!(
        RETRACT_EPISODE, Api, Bounded, {
            position: 7,
            title: "Retract Episode",
            description: RetractEpisode,
            effect: Write,
            output_schema: true,
            erasure_gated: false
        },
        store retract_episode(RetractEpisodeRequest) -> RetractEpisodeResponse
    ),
    // The Erasures and Kind registration run for any verified caller: the
    // database refuses them with `forbidden` unless the deployment granted
    // EXECUTE on them to the caller's role (ADR-0009).
    operation!(
        ERASE_EPISODE, Api, ExemptForNow, {
            position: 8,
            title: "Erase Episode",
            description: EraseEpisode,
            effect: Erase,
            output_schema: true,
            erasure_gated: true
        },
        store erase_episode(EraseEpisodeRequest) -> EraseEpisodeResponse
    ),
    operation!(
        ERASE_NODE, Api, ExemptForNow, not_a_tool,
        store erase_node(EraseNodeRequest) -> GraphErasureResponse
    ),
    operation!(
        ERASE_EDGE, Api, ExemptForNow, not_a_tool,
        store erase_edge(EraseEdgeRequest) -> GraphErasureResponse
    ),
    operation!(
        ERASE_SCOPE, Api, ExemptForNow, not_a_tool,
        store erase_scope(EraseScopeRequest) -> GraphErasureResponse
    ),
    operation!(
        REGISTER_KIND, Api, Bounded, not_a_tool,
        store register_kind(RegisterKindRequest) -> KindView
    ),
    operation!(
        READ_KIND, Api, Bounded, not_a_tool,
        store read_kind(ReadKindRequest) -> ReadKindResponse
    ),
    operation!(
        KIND_SCHEMAS, Api, Bounded, not_a_tool,
        store kind_schemas(KindSchemasRequest) -> KindSchemasResponse
    ),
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
