//! The routes of the HTTP API: one `POST /v1/<operation>` for each entry of
//! the registry, [`gnomon::api::REGISTRY`] (ADR-0017). An entry's
//! [`Operation::route`](gnomon::api::Operation::route) says whose token it
//! takes: a user's, or a worker's on a queue route (ADR-0018).

use std::sync::Arc;

use axum::Router;
use axum::body::Body as AxumBody;
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{HeaderMap, HeaderValue, Uri, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use gnomon::api::{self, ApiError};
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::sync::Semaphore;
use tower_http::catch_panic::CatchPanicLayer;
use tracing::Instrument;

use crate::App;
use crate::app::{Body, Token};
use crate::problem::Problem;
use crate::serve::Components;

/// The arguments of an MCP tool that differs from its Operation, as the
/// request type. A field it does not have, a missing one or a value of the
/// wrong type is `invalid_request`, as a registry entry answers them.
pub(crate) fn read<T: DeserializeOwned>(body: Value) -> Result<T, ApiError> {
    serde_json::from_value(body).map_err(|e| ApiError::InvalidRequest(e.to_string()))
}

/// The router of the server: the API's routes, the queue routes among them,
/// when `components.api` is on, and a problem details `404` for any other
/// path.
pub fn router(app: Arc<App>, components: Components) -> Router {
    let mut router = Router::new();
    if components.api {
        for operation in api::REGISTRY {
            let route = post(
                move |State(app): State<Arc<App>>, request: Request| async move {
                    let token = bearer(request.headers()).map(str::to_owned);
                    let token = Token::Bearer(token.as_deref());
                    // The span carries the operation's name and nothing from
                    // the request, so a trace holds no token and no text.
                    let span = tracing::info_span!("request", operation = operation.name);
                    // The gate reads the body only once it has verified the
                    // token and the rate limiter has admitted the call.
                    match app
                        .invoke(
                            operation.route,
                            token,
                            operation,
                            Body::Unread(Box::new(request)),
                        )
                        .instrument(span)
                        .await
                    {
                        Ok(body) => json(body),
                        Err(problem) => problem.into_response(),
                    }
                },
            )
            .fallback(|| async { Problem::method_not_allowed() });
            router = router.route(&format!("/v1/{}", operation.name), route);
        }
        // The document is the same for every caller and names no data, so it
        // needs no token.
        router = router.route(
            crate::openapi::PATH,
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "application/json")],
                    crate::openapi::text(),
                )
            }),
        );
    }
    router
        .fallback(|uri: Uri| async move { Problem::no_route(uri.path()) })
        // The size limit of the body the gate reads (`App::invoke`).
        .layer(DefaultBodyLimit::max(app.max_body_bytes))
        .with_state(app)
}

/// Caps the requests `routes` runs at once at `server.max_requests_in_flight`
/// (ADR-0030). A request over the cap is refused at once with 503 and is not
/// queued, because a queued request would only wait on the database pool.
/// Routes merged in after this call are not counted: the probes are merged in
/// afterwards, so a busy replica still answers its liveness probe.
pub(crate) fn limit_in_flight(routes: Router, app: &App) -> Router {
    routes.layer(middleware::from_fn_with_state(
        app.in_flight.clone(),
        |State(permits): State<Arc<Semaphore>>, request: Request, next: Next| async move {
            // The permit comes back when the answer is ready, or when the
            // client goes and the request is dropped.
            let Ok(_permit) = permits.try_acquire_owned() else {
                return Problem::at_capacity().into_response();
            };
            next.run(request).await
        },
    ))
}

/// Answers a panic that reaches the router with a 500 problem details
/// response and logs it, so the connection, the other requests and the
/// process go on (ADR-0030). It is the outer net: a call that passes the gate
/// has its panic caught there, which MCP needs because rmcp runs a tool in a
/// task of its own. The permit of a request that panics is dropped as it
/// unwinds.
pub(crate) fn catch_panics(routes: Router) -> Router {
    routes.layer(CatchPanicLayer::custom(
        |_panic: Box<dyn std::any::Any + Send>| -> Response<AxumBody> {
            Problem::from_panic().into_response()
        },
    ))
}

fn json(body: Value) -> Response {
    let mut response = body.to_string().into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

/// The token of an `Authorization: Bearer <token>` header. The scheme is
/// case-insensitive (RFC 9110 section 11.1).
pub(crate) fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token)
}
