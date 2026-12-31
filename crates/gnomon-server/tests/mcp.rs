//! MCP over Streamable HTTP in `gnomon serve` (#65, ADR-0019), driven by a
//! real MCP client, rmcp's, and by plain HTTP where a test reads a header.
//!
//! The server is an OAuth resource server: it serves RFC 9728 protected
//! resource metadata, answers a request without an accepted token with the
//! 401 challenge, accepts only a token whose `aud` is an issuer's
//! `mcp_audience`, refuses a request from an Origin it does not trust, and
//! runs each tool as `Store::as_user` with the verified claims.
//!
//! The conformance runners here also hold what gnomon emitted to the
//! Telemetry allowlist of ADR-0051 (`support/telemetry.rs`), and count one Operation span
//! for each step that calls an Operation.

#![allow(clippy::unwrap_used)]

#[path = "../../gnomon/tests/support/erasure_checks.rs"]
mod erasure_checks;
#[path = "../../gnomon/tests/issuer/mod.rs"]
mod issuer;
mod running;
#[path = "../../gnomon/tests/support/mod.rs"]
mod support;
#[path = "../../gnomon/tests/support/telemetry.rs"]
mod telemetry;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use erasure_checks::Erasures;
use gnomon::api::{Operation, REGISTRY};
use gnomon::auth::{IssuerConfig, Verifier};
use gnomon::config::{EmbedderConfig, McpConfig, WorkerConfig};
use gnomon::embed::Embedder;
use gnomon::model::Models;
use gnomon::pipeline::{ContextRequest, Ontology, Pipeline};
use gnomon::{ConnectOptions, Store, Tls};
use gnomon_conformance::{
    Caller, GRANT_ERASURE, GRANT_KIND_REGISTRATION, Outcome, Ran, Reply, Surface, SurfaceName,
    cases_dir, default_token, load_cases, run_case, tokens_dir,
};
use gnomon_server::{App, Components};
use rmcp::model::{CallToolRequestParams, CallToolResult, ErrorCode, ProtocolVersion};
use rmcp::service::{RoleClient, RunningService, ServiceError};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::{ClientLifecycleMode, ClientServiceExt, service::ClientInitializeError};
use running::{Running, Scripted};
use serde_json::{Map, Value, json};
use support::erasure::{World, at};
use telemetry::{Capture, OneSpanEach};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Where the metadata of the endpoint at `base` is (RFC 9728 section 3.1).
fn metadata_url(base: &str) -> String {
    format!("{base}/.well-known/oauth-protected-resource/mcp")
}

fn no_database() -> &'static str {
    "postgres://nobody@127.0.0.1:1/none"
}

type Client = RunningService<RoleClient, ()>;

/// An MCP client of the 2026-07-28 revision, connected to `url` with
/// `token` as its bearer token and `origin` as its `Origin`, when given.
// The error is rmcp's own type, and a test hands it to its caller unboxed.
#[allow(clippy::result_large_err)]
async fn connect(
    url: &str,
    token: Option<&str>,
    origin: Option<&str>,
) -> Result<Client, ClientInitializeError> {
    let mut config = StreamableHttpClientTransportConfig::with_uri(url.to_owned());
    if let Some(token) = token {
        config = config.auth_header(token.to_owned());
    }
    if let Some(origin) = origin {
        config = config.custom_headers(HashMap::from([(
            reqwest::header::ORIGIN,
            origin.parse().unwrap(),
        )]));
    }
    ().serve_with_lifecycle(
        StreamableHttpClientTransport::from_config(config),
        ClientLifecycleMode::Discover {
            preferred_versions: vec![ProtocolVersion::V_2026_07_28],
        },
    )
    .await
}

async fn call(client: &Client, tool: &'static str, arguments: Value) -> CallToolResult {
    let Value::Object(arguments) = arguments else {
        panic!("arguments are an object");
    };
    client
        .call_tool(CallToolRequestParams::new(tool).with_arguments(arguments))
        .await
        .unwrap()
}

fn text(result: &CallToolResult) -> &str {
    &result.content[0].as_text().expect("a text block").text
}

/// A JSON-RPC request a client of the 2026-07-28 revision would send, for
/// a test that reads the HTTP answer.
async fn post(server: &Running, token: Option<&str>, origin: Option<&str>) -> reqwest::Response {
    discover_request(server, token, origin)
        .send()
        .await
        .unwrap()
}

/// The request [`post`] sends, before it is sent, for a test that changes
/// a header the client would not.
fn discover_request(
    server: &Running,
    token: Option<&str>,
    origin: Option<&str>,
) -> reqwest::RequestBuilder {
    let mut request = server
        .http
        .post(server.mcp_url())
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("mcp-protocol-version", "2026-07-28")
        .header("mcp-method", "server/discover")
        .body(
            json!({"jsonrpc": "2.0", "id": 1, "method": "server/discover", "params": {"_meta": {
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientInfo": {"name": "plain-http", "version": "0"},
                "io.modelcontextprotocol/clientCapabilities": {}
            }}})
            .to_string(),
        );
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    if let Some(origin) = origin {
        request = request.header("origin", origin);
    }
    request
}

fn header(response: &reqwest::Response, name: &str) -> Option<String> {
    response
        .headers()
        .get(name)
        .map(|v| v.to_str().unwrap().to_owned())
}

/// RFC 9728: the metadata names the endpoint as the resource and lists the
/// deployment's user issuers as its authorization servers. The server also
/// trusts a worker issuer, which is not listed: MCP refuses its tokens.
#[tokio::test]
async fn the_metadata_lists_the_issuers_as_authorization_servers() {
    Capture::install();
    let server = Running::start(no_database(), Components::all()).await;
    let response = server
        .http
        .get(metadata_url(&server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(
        header(&response, "content-type").unwrap(),
        "application/json"
    );
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["resource"], server.mcp_url());
    assert_eq!(
        body["authorization_servers"],
        json!(["https://issuer.test/auth/v1"])
    );
    assert_eq!(body["bearer_methods_supported"], json!(["header"]));

    let configured = Running::start_with_mcp(
        no_database(),
        McpConfig {
            resource: Some("https://gnomon.example/mcp".to_owned().try_into().unwrap()),
            ..McpConfig::default()
        },
    )
    .await;
    let body: Value = configured
        .http
        .get(metadata_url(&configured.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(body["resource"], "https://gnomon.example/mcp");
    let challenge = header(&post(&configured, None, None).await, "www-authenticate").unwrap();
    assert_eq!(
        challenge,
        r#"Bearer resource_metadata="https://gnomon.example/.well-known/oauth-protected-resource/mcp""#
    );
}

/// A request with no token gets the 401 challenge, which names the metadata,
/// and a client that follows it finds the issuers there (ADR-0019).
#[tokio::test]
async fn an_unauthenticated_request_gets_the_challenge() {
    Capture::install();
    let server = Running::start(no_database(), Components::all()).await;
    let expected = format!(
        r#"Bearer resource_metadata="{}""#,
        metadata_url(&server.base)
    );

    let response = post(&server, None, None).await;
    assert_eq!(response.status(), 401);
    assert_eq!(header(&response, "www-authenticate").unwrap(), expected);
    assert_eq!(
        header(&response, "content-type").unwrap(),
        "application/problem+json"
    );
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["code"], "unauthenticated");

    let get = server.http.get(server.mcp_url()).send().await.unwrap();
    assert_eq!(get.status(), 401);
    assert_eq!(header(&get, "www-authenticate").unwrap(), expected);

    let refused = connect(&server.mcp_url(), None, None).await.unwrap_err();
    let challenge = refused.auth_challenge().expect("a challenge").to_owned();
    assert_eq!(challenge, expected);
    let url = challenge
        .split('"')
        .nth(1)
        .expect("the challenge quotes a URL");
    let metadata: Value = server
        .http
        .get(url)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(metadata["resource"], server.mcp_url());
}

/// Every token the verifier refuses gets the challenge with
/// `invalid_token` (RFC 6750 section 3.1), among them a token issued for
/// the HTTP API and one for another service: only the issuer's
/// `mcp_audience` names this server.
#[tokio::test]
async fn every_refused_token_gets_the_challenge() {
    Capture::install();
    let server = Running::start(no_database(), Components::all()).await;
    let tenant = support::tenant().to_string();
    let scopes = vec!["support".to_owned()];
    let expected = format!(
        r#"Bearer error="invalid_token", resource_metadata="{}""#,
        metadata_url(&server.base)
    );
    let mut refused = vec![
        (
            "an API token",
            server.issuer.token("valid", &tenant, &scopes),
        ),
        ("not a JWT", "not-a-token".to_owned()),
    ];
    for kind in [
        "wrong_audience",
        "expired",
        "unknown_issuer",
        "alg_none",
        "signed_with_public_key",
        "rotated_key",
        // A worker token, and a user token that claims a worker's role
        // (ADR-0018).
        "worker",
        "user_with_worker_role",
    ] {
        refused.push((kind, server.issuer.mcp_token(kind, &tenant, &scopes)));
    }
    for (what, token) in refused {
        let response = post(&server, Some(&token), None).await;
        assert_eq!(response.status(), 401, "{what}");
        assert_eq!(
            header(&response, "www-authenticate").as_deref(),
            Some(expected.as_str()),
            "{what}"
        );
        let body: Value = response.json().await.unwrap();
        assert_eq!(body["code"], "unauthenticated", "{what}");

        let error = connect(&server.mcp_url(), Some(&token), None)
            .await
            .unwrap_err();
        assert_eq!(error.auth_challenge(), Some(expected.as_str()), "{what}");
    }

    // A scheme other than Bearer carries no bearer token at all.
    let basic = server
        .http
        .post(server.mcp_url())
        .header(
            "authorization",
            format!("Basic {}", server.mcp_token(&tenant, &["support"])),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(basic.status(), 401);
    assert_eq!(
        header(&basic, "www-authenticate").unwrap(),
        format!(
            r#"Bearer resource_metadata="{}""#,
            metadata_url(&server.base)
        )
    );
}

/// The audiences do not overlap the other way either: a token issued for
/// the MCP server is refused by the HTTP API.
#[tokio::test]
async fn a_token_for_the_mcp_server_is_refused_by_the_http_api() {
    Capture::install();
    let server = Running::start(no_database(), Components::all()).await;
    let tenant = support::tenant().to_string();
    let token = server.mcp_token(&tenant, &["support"]);
    let reply = server
        .post(
            "get_as_of",
            Some(&token),
            r#"{"target": {"type": "episode", "id": "0192e5a0-0000-7000-8000-000000000001"}, "known_at": "not a time"}"#,
        )
        .await;
    assert_eq!(reply.status, 401);
    assert_eq!(reply.body["code"], "unauthenticated");
}

/// Keys that cannot be fetched are the server's trouble: 503, and no
/// challenge, since a new token would not help.
#[tokio::test]
async fn keys_that_cannot_be_fetched_are_unavailable() {
    Capture::install();
    let server = Running::start(no_database(), Components::all()).await;
    server.issuer.keys().fail_with(500);
    let tenant = support::tenant().to_string();
    let response = post(
        &server,
        Some(&server.mcp_token(&tenant, &["support"])),
        None,
    )
    .await;
    assert_eq!(response.status(), 503);
    assert_eq!(header(&response, "www-authenticate"), None);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["code"], "unavailable");
}

/// Origin validation is on: a request that carries an Origin the
/// configuration does not list is refused before its token is read, so a
/// web page cannot drive the server. A client that sends no Origin, as a
/// non-browser client does, passes.
#[tokio::test]
async fn a_request_from_an_untrusted_origin_is_refused() {
    Capture::install();
    let server = Running::start(no_database(), Components::all()).await;
    let tenant = support::tenant().to_string();
    let token = server.mcp_token(&tenant, &["support"]);
    for origin in ["https://attacker.example", "null", "not an origin"] {
        for token in [Some(token.as_str()), None] {
            let response = post(&server, token, Some(origin)).await;
            assert_eq!(response.status(), 403, "{origin}");
            assert_eq!(header(&response, "www-authenticate"), None, "{origin}");
            let body: Value = response.json().await.unwrap();
            assert_eq!(body["code"], "forbidden", "{origin}");
        }
    }
    let refused = connect(
        &server.mcp_url(),
        Some(&token),
        Some("https://attacker.example"),
    )
    .await
    .unwrap_err();
    // The client keeps the status only in the transport error's text.
    let why = format!("{refused:?}");
    assert!(
        matches!(refused, ClientInitializeError::TransportError { .. })
            && why.contains("HTTP 403 Forbidden"),
        "{why}"
    );
    connect(&server.mcp_url(), Some(&token), None)
        .await
        .unwrap();

    let trusting = Running::start_with_mcp(
        no_database(),
        McpConfig {
            allowed_origins: vec!["https://app.example".to_owned().try_into().unwrap()],
            ..McpConfig::default()
        },
    )
    .await;
    let token = trusting.mcp_token(&tenant, &["support"]);
    for origin in [
        "https://app.example:8443",
        "http://app.example",
        "https://other.example",
    ] {
        let response = post(&trusting, Some(&token), Some(origin)).await;
        assert_eq!(response.status(), 403, "{origin}");
    }
    for origin in [
        "https://app.example",
        "https://app.example:443",
        "HTTPS://APP.example",
    ] {
        let response = post(&trusting, Some(&token), Some(origin)).await;
        assert_eq!(response.status(), 200, "{origin}");
    }
    connect(
        &trusting.mcp_url(),
        Some(&token),
        Some("https://app.example"),
    )
    .await
    .unwrap();
}

/// The endpoint takes only the `Host` values it serves, so a name that a
/// web page rebinds to the server's address is refused with 403 (DNS
/// rebinding). With no `mcp.allowed_hosts` and no `mcp.resource` those are
/// the listen address and the loopback names; with a list, only the list.
#[tokio::test]
async fn a_request_for_a_host_the_server_does_not_serve_is_refused() {
    Capture::install();
    let tenant = support::tenant().to_string();
    let server = Running::start(no_database(), Components::all()).await;
    let listening = server.base.trim_start_matches("http://").to_owned();
    let answers = [
        (listening.as_str(), 200),
        ("localhost", 200),
        ("rebound.example", 403),
    ];
    assert_hosts(&server, &tenant, &answers).await;

    let named = Running::start_with_mcp(
        no_database(),
        McpConfig {
            allowed_hosts: vec!["gnomon.example".to_owned()],
            ..McpConfig::default()
        },
    )
    .await;
    let listening = named.base.trim_start_matches("http://").to_owned();
    let answers = [("gnomon.example", 200), (listening.as_str(), 403)];
    assert_hosts(&named, &tenant, &answers).await;
}

/// Sends the request of [`post`] with each `Host` and checks its status.
async fn assert_hosts(server: &Running, tenant: &str, answers: &[(&str, u16)]) {
    let token = server.mcp_token(tenant, &["support"]);
    for (host, status) in answers {
        let response = discover_request(server, Some(&token), None)
            .header("host", *host)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), *status, "{host}");
    }
}

/// An Origin list entry that is not an origin fails at start, so a typo
/// does not leave a list that trusts nothing the operator meant.
#[test]
fn an_origin_that_is_not_one_is_a_configuration_error() {
    for (origin, valid) in [
        ("https://app.example", true),
        ("http://localhost:5173", true),
        ("https://app.example/path", false),
        ("app.example", false),
        ("*", false),
    ] {
        let config =
            gnomon::config::Config::from_value(json!({"mcp": {"allowed_origins": [origin]}}), []);
        let refused = config.err().map(|e| e.to_string());
        assert_eq!(refused.is_none(), valid, "{origin}: {refused:?}");
        if let Some(why) = refused {
            assert!(why.contains("mcp.allowed_origins"), "{origin}: {why}");
        }
    }
    let why =
        gnomon::config::Config::from_value(json!({"mcp": {"resource": "gnomon.example/mcp"}}), [])
            .unwrap_err()
            .to_string();
    assert!(why.contains("mcp.resource"), "{why}");
}

/// The client speaks 2026-07-28 with the server, which lists `context` as a
/// read-only tool, and serves no session.
#[tokio::test]
async fn the_server_speaks_2026_07_28_and_lists_context_as_read_only() {
    Capture::install();
    let server = Running::start(no_database(), Components::all()).await;
    let tenant = support::tenant().to_string();
    let token = server.mcp_token(&tenant, &["support"]);
    let client = connect(&server.mcp_url(), Some(&token), None)
        .await
        .unwrap();
    // The server names itself and says it has tools.
    let peer = client.peer_info().expect("the server described itself");
    let named = peer.server_info.as_ref().expect("server info");
    assert_eq!(named.name, "gnomon");
    assert_eq!(named.version, env!("CARGO_PKG_VERSION"));
    assert!(peer.capabilities.tools.is_some(), "{peer:?}");
    let tools = client.list_all_tools().await.unwrap();
    let context = tools.iter().find(|t| t.name == "context").unwrap();
    let hints = context.annotations.as_ref().expect("annotations");
    assert_eq!(hints.read_only_hint, Some(true));
    assert_eq!(hints.open_world_hint, Some(false));
    assert_eq!(context.input_schema["required"], json!(["query"]));
    assert!(context.description.as_deref().unwrap().contains("Context"));

    let response = post(&server, Some(&token), None).await;
    assert_eq!(response.status(), 200);
    assert_eq!(header(&response, "mcp-session-id"), None);
    let body = response.text().await.unwrap();
    assert!(body.contains("2026-07-28"), "{body}");

    // A client of an earlier revision starts with `initialize`, which this
    // server does not serve.
    let legacy = server
        .http
        .post(server.mcp_url())
        .bearer_auth(&token)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .body(
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": {"name": "old", "version": "0"}
            }})
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    let status = legacy.status().as_u16();
    let body = legacy.text().await.unwrap();
    assert!(
        status >= 400 || body.contains("\"error\""),
        "{status}: {body}"
    );
    assert!(!body.contains("\"result\""), "{body}");
}

/// A request the tool cannot read, and a Tenant the token does not carry,
/// are tool errors with the shared code, so the model can read them.
#[tokio::test]
async fn a_tool_error_carries_the_shared_code() {
    Capture::install();
    let server = Running::start(no_database(), Components::all()).await;
    let tenant = support::tenant().to_string();
    let client = connect(
        &server.mcp_url(),
        Some(&server.mcp_token(&tenant, &["support"])),
        None,
    )
    .await
    .unwrap();
    for (arguments, code) in [
        (
            json!({"tenant": support::tenant().to_string(), "query": "gizmo"}),
            "tenant_mismatch",
        ),
        (
            json!({"query": "gizmo", "valid_at": "not a time"}),
            "invalid_request",
        ),
        (
            json!({"query": "gizmo", "colour": "red"}),
            "invalid_request",
        ),
        (json!({"tenant": tenant, "query": "gizmo"}), "unavailable"),
    ] {
        let result = call(&client, "context", arguments.clone()).await;
        assert_eq!(result.is_error, Some(true), "{arguments}");
        let error = result
            .structured_content
            .clone()
            .expect("a structured error");
        assert_eq!(error["code"], code, "{arguments}");
        assert!(text(&result).starts_with(code), "{arguments}");
    }
}

/// Postgres refuses an Erasure that no grant allows, and its message names
/// what it refused. The tool error says only that the caller may not make
/// the call (spec #281), with the same code.
#[tokio::test]
async fn a_forbidden_tool_error_carries_the_public_detail() {
    Capture::install();
    let db = support::TestDb::migrated().await;
    db.switch_to_multi_tenant().await;
    let server = Running::start_with_mcp(
        &db.login_url(),
        McpConfig {
            erasure: true,
            ..McpConfig::default()
        },
    )
    .await;
    let tenant = support::tenant().to_string();
    let client = connect(
        &server.mcp_url(),
        Some(&server.mcp_token(&tenant, &["support"])),
        None,
    )
    .await
    .unwrap();
    let result = call(
        &client,
        "erase_episode",
        json!({"episode_id": "0192e5a0-0000-7000-8000-000000000001"}),
    )
    .await;
    assert_eq!(result.is_error, Some(true), "{result:?}");
    let error = result.structured_content.clone().unwrap();
    assert_eq!(error["code"], "forbidden");
    assert_eq!(error["detail"], "the caller may not make this call");
    assert_eq!(
        text(&result),
        "forbidden: the caller may not make this call"
    );
}

/// With MCP off, neither the endpoint nor its metadata is served.
#[tokio::test]
async fn mcp_can_be_turned_off() {
    Capture::install();
    let server = Running::start(
        no_database(),
        Components {
            mcp: false,
            ..Components::all()
        },
    )
    .await;
    let tenant = support::tenant().to_string();
    let token = server.mcp_token(&tenant, &["support"]);
    assert_eq!(post(&server, Some(&token), None).await.status(), 404);
    let metadata = server
        .http
        .get(metadata_url(&server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(metadata.status(), 404);
}

fn claims(w: &World, scopes: &[&str]) -> Map<String, Value> {
    let Value::Object(claims) = json!({
        "role": "authenticated",
        "app_metadata": { "tenant_id": w.tenant.0.to_string(), "scopes": scopes }
    }) else {
        unreachable!()
    };
    claims
}

/// `context` runs as the signed-in caller under row-level security, and its
/// text is the text the core's `Pipeline::context` gives the same caller
/// (#49, story 79). A caller who sees `support` does not get the `hr` Node.
#[tokio::test]
async fn context_runs_as_the_caller_and_matches_the_core() {
    Capture::install();
    let w = World::new().await;
    let e = w.episode_in("support", at(2024, 1, 1), "an Episode").await;
    w.node_in("support", "account", e, json!({"name": "gizmo one"}))
        .await;
    let h = w.episode_in("hr", at(2024, 1, 1), "an Episode").await;
    w.node_in("hr", "account", h, json!({"name": "gizmo payroll"}))
        .await;
    let server = Running::start(&w.db.login_url(), Components::all()).await;
    let core = Pipeline::new(
        Models::new(Arc::new(Scripted), Arc::new(Scripted)),
        Ontology::default(),
    );
    let tenant = w.tenant.0.to_string();

    for (scopes, sees_hr) in [(vec!["support"], false), (vec!["support", "hr"], true)] {
        let token = server.mcp_token(&tenant, &scopes);
        let client = connect(&server.mcp_url(), Some(&token), None)
            .await
            .unwrap();
        let result = call(
            &client,
            "context",
            json!({
                "tenant": tenant,
                "query": "gizmo",
                "valid_at": "2025-01-01T00:00:00Z",
                "max_tokens": 10000
            }),
        )
        .await;
        assert_ne!(result.is_error, Some(true), "{result:?}");
        let mut request = ContextRequest::new("gizmo", 10_000);
        request.tenant = Some(w.tenant);
        request.valid_at = Some(at(2025, 1, 1));
        let expected = core
            .context(&w.store.as_user(claims(&w, &scopes)), request)
            .await
            .unwrap();
        assert_eq!(text(&result), expected.text, "{scopes:?}");
        assert_eq!(result.content.len(), 1);
        assert!(text(&result).contains("gizmo one"), "{scopes:?}");
        assert_eq!(
            text(&result).contains("gizmo payroll"),
            sees_hr,
            "{scopes:?}"
        );
    }
}

/// What a fake embedding endpoint received, as raw HTTP text.
#[derive(Clone, Default)]
struct Received(Arc<Mutex<Vec<String>>>);

/// An embedding endpoint that records each request and fails it, so Context
/// falls back to a Search by text.
async fn recording_endpoint() -> (String, Received) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let received = Received::default();
    let log = received.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let log = log.clone();
            tokio::spawn(async move {
                let mut seen = Vec::new();
                let mut buffer = [0u8; 4096];
                loop {
                    match socket.read(&mut buffer).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => seen.extend_from_slice(&buffer[..n]),
                    }
                    let text = String::from_utf8_lossy(&seen);
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let length = head
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse::<usize>().unwrap())
                            })
                            .unwrap_or(0);
                        if body.len() >= length {
                            break;
                        }
                    }
                }
                log.0
                    .lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&seen).into_owned());
                let _ = socket
                    .write_all(b"HTTP/1.1 500 X\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                    .await;
                let _ = socket.shutdown().await;
            });
        }
    });
    (url, received)
}

/// The server never passes the caller's token on (#49, story 76): the
/// embedding call `context` makes carries the endpoint's own key and no
/// part of the token the client sent.
#[tokio::test]
async fn the_token_is_not_passed_through_to_another_service() {
    Capture::install();
    let w = World::new().await;
    let e = w.episode_in("support", at(2024, 1, 1), "an Episode").await;
    w.node_in("support", "account", e, json!({"name": "gizmo one"}))
        .await;
    let (endpoint, received) = recording_endpoint().await;
    let embedder: EmbedderConfig = serde_json::from_value(json!({
        "adapter": "openai",
        "base_url": endpoint,
        "model": "an-embedding-model",
        "api_key_env": "EMBEDDING_KEY",
        "max_batch": 8,
        "max_input_tokens": 512
    }))
    .unwrap();
    let embedder =
        gnomon::embed::embedder(&embedder, |_| Some("the-endpoints-own-key".into())).unwrap();

    let issuer = issuer::TestIssuer::start().await;
    let issuers: Vec<IssuerConfig> = serde_json::from_value(json!([issuer.entry.clone()])).unwrap();
    let store = Store::connect(
        &w.db.login_url(),
        &ConnectOptions::default().tls(Tls::plaintext()),
    )
    .await
    .unwrap();
    let pipeline = Pipeline::new(
        Models::new(Arc::new(Scripted), Arc::new(Scripted)),
        Ontology::default(),
    )
    .with_embedder(embedder);
    let app = Arc::new(App::new(
        store,
        pipeline,
        Verifier::with_env(&issuers, |_| None).unwrap(),
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let server = tokio::spawn(gnomon_server::serve(
        listener,
        app,
        Components::all(),
        std::future::pending(),
    ));

    let tenant = w.tenant.0.to_string();
    let token = issuer.mcp_token("valid", &tenant, &["support".to_owned()]);
    let client = connect(&url, Some(&token), None).await.unwrap();
    let result = call(
        &client,
        "context",
        json!({"tenant": tenant, "query": "gizmo", "valid_at": "2025-01-01T00:00:00Z"}),
    )
    .await;
    assert_ne!(result.is_error, Some(true), "{result:?}");
    assert!(text(&result).contains("gizmo one"));

    let received = received.0.lock().unwrap().clone();
    assert!(!received.is_empty(), "context made no embedding call");
    let signature = token.rsplit('.').next().unwrap();
    for request in &received {
        assert!(request.contains("the-endpoints-own-key"), "{request}");
        assert!(!request.contains(signature), "{request}");
        assert!(!request.contains(&token), "{request}");
    }
    server.abort();
}

/// The tools a server lists, by name, in the order it lists them.
async fn tool_names(server: &Running) -> Vec<String> {
    let tenant = support::tenant().to_string();
    let client = connect(
        &server.mcp_url(),
        Some(&server.mcp_token(&tenant, &["support"])),
        None,
    )
    .await
    .unwrap();
    let tools = client.list_all_tools().await.unwrap();
    tools.iter().map(|t| t.name.to_string()).collect()
}

/// ADR-0019 and ADR-0003: the reads and the two writes are tools, Erasure
/// is one only when the deployment turns `mcp.erasure` on, and Kind
/// registration, `maintain`, queue control and the other Erasures never
/// are (#49, stories 77, 78, 80 and 83). A real client reads the list with
/// the switch off and on.
#[tokio::test]
async fn erase_episode_is_a_tool_only_with_the_switch_on() {
    Capture::install();
    let reads = ["context", "search", "get_as_of", "traverse", "citations"];
    let writes = ["add_episode", "retract_episode"];
    let off = Running::start(no_database(), Components::all()).await;
    let names = tool_names(&off).await;
    let expected: Vec<&str> = reads.iter().chain(&writes).copied().collect();
    assert_eq!(names, expected);

    let on = Running::start_with_mcp(
        no_database(),
        McpConfig {
            erasure: true,
            ..McpConfig::default()
        },
    )
    .await;
    let names = tool_names(&on).await;
    let mut expected = expected;
    expected.push("erase_episode");
    assert_eq!(names, expected);
    for absent in [
        "register_kind",
        "read_kind",
        "kind_schemas",
        "maintain",
        "run_queue",
        "count_due",
        "erase_node",
        "erase_edge",
        "erase_scope",
        "list_node_episodes",
    ] {
        assert!(!names.iter().any(|n| n == absent), "{absent} is a tool");
    }
}

/// The tool list is read from the registry: it is the entries whose MCP
/// exposure is a tool, in the order their positions give, without the
/// Erasure-gated ones while the switch is off. Seven are tools and one is a
/// gated tool, `erase_episode`, so no Operation becomes a tool by default
/// (ADR-0019).
#[tokio::test]
async fn the_tool_list_is_the_registrys_exposed_entries() {
    Capture::install();
    let mut exposed: Vec<(u8, &str, bool)> = REGISTRY
        .iter()
        .filter_map(|operation| {
            let tool = operation.mcp?;
            Some((tool.position, operation.name, tool.erasure_gated))
        })
        .collect();
    exposed.sort_unstable();
    let gated: Vec<&str> = exposed.iter().filter(|e| e.2).map(|e| e.1).collect();
    assert_eq!(gated, ["erase_episode"]);
    assert_eq!(exposed.len(), 7 + gated.len(), "{exposed:?}");
    let mut positions: Vec<u8> = exposed.iter().map(|e| e.0).collect();
    positions.dedup();
    assert_eq!(positions.len(), exposed.len(), "two tools share a position");

    for erasure in [false, true] {
        let server = Running::start_with_mcp(
            no_database(),
            McpConfig {
                erasure,
                ..McpConfig::default()
            },
        )
        .await;
        let listed: Vec<&str> = exposed
            .iter()
            .filter(|e| erasure || !e.2)
            .map(|e| e.1)
            .collect();
        assert_eq!(tool_names(&server).await, listed, "erasure: {erasure}");
    }
}

/// The hints a client may ask for confirmation by (#49, story 81): every
/// read is read-only, the writes are not and are not destructive, and
/// Erasure is destructive. None reaches outside gnomon. Each tool says what
/// it returns, and each but `context` describes its result with an output
/// schema.
#[tokio::test]
async fn the_tools_carry_their_hints_and_say_what_they_return() {
    Capture::install();
    let server = Running::start_with_mcp(
        no_database(),
        McpConfig {
            erasure: true,
            ..McpConfig::default()
        },
    )
    .await;
    let tenant = support::tenant().to_string();
    let client = connect(
        &server.mcp_url(),
        Some(&server.mcp_token(&tenant, &["support"])),
        None,
    )
    .await
    .unwrap();
    for tool in client.list_all_tools().await.unwrap() {
        let name = tool.name.as_ref();
        let hints = tool.annotations.as_ref().expect("annotations");
        assert_eq!(hints.open_world_hint, Some(false), "{name}");
        let read = ["context", "search", "get_as_of", "traverse", "citations"].contains(&name);
        assert_eq!(hints.read_only_hint, Some(read), "{name}");
        if !read {
            assert_eq!(
                hints.destructive_hint,
                Some(name == "erase_episode"),
                "{name}"
            );
        }
        let description = tool.description.as_deref().unwrap();
        assert!(description.starts_with("Returns "), "{name}: {description}");
        assert_eq!(tool.output_schema.is_some(), name != "context", "{name}");
        // `wait` is the deployment's to decide on MCP.
        assert!(
            tool.input_schema["properties"].get("wait").is_none(),
            "{name}"
        );
    }
}

/// The answer to `tools/list` of a server with the Erasure switch at
/// `erasure`, byte for byte as a client receives it.
async fn served_tool_list(erasure: bool) -> String {
    let server = Running::start_with_mcp(
        no_database(),
        McpConfig {
            erasure,
            ..McpConfig::default()
        },
    )
    .await;
    let token = server.mcp_token(&support::tenant().to_string(), &["support"]);
    let response = server
        .http
        .post(server.mcp_url())
        .bearer_auth(token)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("mcp-protocol-version", "2026-07-28")
        .header("mcp-method", "tools/list")
        .body(
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {"_meta": {
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientInfo": {"name": "plain-http", "version": "0"},
                "io.modelcontextprotocol/clientCapabilities": {}
            }}})
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    response.text().await.unwrap()
}

/// The tools a client is served are pinned: their names, titles,
/// descriptions, input and output schemas, hints and order, with the switch
/// off and on. A change to any of them changes what a model reads, so it is
/// made on purpose, with these files.
#[tokio::test]
async fn the_served_tool_list_does_not_change() {
    Capture::install();
    for (erasure, pinned) in [
        (false, include_str!("tool_list/erasure_off.json")),
        (true, include_str!("tool_list/erasure_on.json")),
    ] {
        assert_eq!(
            served_tool_list(erasure).await,
            pinned,
            "erasure: {erasure}"
        );
    }
}

// ---------------------------------------------------------------------------
// The conformance suite over MCP

/// MCP as a surface of the conformance suite. Two servers share the case's
/// database, both with the Erasure switch on and no worker of their own. On
/// `waits`, `add_episode` waits for its stages; `returns` is told that a
/// worker runs elsewhere, so there it returns the Episode ID at once.
///
/// The tool takes no `wait`, because the deployment decides. A step's
/// `wait` picks the server instead: `false` goes to `returns`, and `true` or
/// none to `waits`. A step whose operation has no MCP exposure in the
/// registry, such as Kind registration or the queue calls, is setup for the
/// case: it goes to the HTTP API of `waits` and is reported as HTTP setup,
/// never as an MCP pass.
/// `context` over MCP returns only the text, so the runner sends the same
/// input over HTTP too, checks that MCP's text is the HTTP text, gives the
/// case the HTTP answer, rows and all, and reports both Surfaces.
///
/// The tool records a Note and takes no Authority, Speaker, evidence mark or
/// person mark. A step that names one is first sent to the tool, which must
/// refuse it, and then over HTTP as setup, and reports both. An `add_episode`
/// step that names none runs on the tool, and when `get_as_of` reads that
/// Episode back the runner checks that it is a Note and gives the case the
/// Authority and Speaker the input named: none.
struct Mcp {
    waits: Running,
    returns: Running,
    /// The IDs of the Notes the tool recorded.
    notes: Mutex<HashSet<Value>>,
}

/// The arguments of `add_episode` that the tool does not take.
const NOT_TOOL_ARGUMENTS: [&str; 4] = ["authority", "speaker", "evidence", "from_person"];

impl Mcp {
    async fn start(url: &str) -> Mcp {
        Mcp::start_with_embedder(url, None).await
    }

    async fn start_with_embedder(url: &str, embedder: Option<Arc<dyn Embedder>>) -> Mcp {
        let off = Components {
            worker: false,
            ..Components::all()
        };
        let erasure = McpConfig {
            erasure: true,
            ..McpConfig::default()
        };
        let elsewhere = WorkerConfig {
            elsewhere: true,
            ..WorkerConfig::default()
        };
        let server = |worker: WorkerConfig| {
            let (erasure, embedder) = (erasure.clone(), embedder.clone());
            Running::start_configured_with_embedder(url, off, worker, erasure, embedder)
        };
        Mcp {
            waits: server(WorkerConfig::default()).await,
            returns: server(elsewhere).await,
            notes: Mutex::default(),
        }
    }

    /// `outcome` as the case reads it. A Note that `get_as_of` returns must
    /// say it is one, and then shows the Authority and Speaker its step
    /// named, which is none.
    fn without_note_values(&self, operation: &str, mut outcome: Outcome) -> Outcome {
        if operation == "get_as_of"
            && let Outcome::Ok(body) = &mut outcome
            && self.notes.lock().unwrap().contains(&body["episode"]["id"])
        {
            let episode = &mut body["episode"];
            assert_eq!(episode["authority"], -1, "a Note's Authority");
            assert_eq!(episode["speaker"], "agent", "a Note's Speaker");
            assert_eq!(episode["evidence"], true, "a Note is evidence");
            assert_eq!(episode["from_person"], false, "a Note is no person's");
            episode["authority"] = Value::Null;
            episode["speaker"] = Value::Null;
        }
        outcome
    }
}

/// `operation` as a tool call on `server`, as `caller`, or `None` when the
/// server refuses the token with the 401 challenge.
async fn tool_result(
    server: &Running,
    caller: &Caller,
    operation: &str,
    input: Value,
) -> Option<CallToolResult> {
    let kind = caller.token.as_deref().unwrap_or(default_token(operation));
    let token = server
        .issuer
        .mcp_token(kind, &caller.tenant, &caller.scopes);
    let client = match connect(&server.mcp_url(), Some(&token), None).await {
        Ok(client) => client,
        Err(refused) => {
            assert!(refused.auth_challenge().is_some(), "{refused}");
            return None;
        }
    };
    let Value::Object(arguments) = input else {
        panic!("a step's input is an object");
    };
    let result = client
        .call_tool(CallToolRequestParams::new(operation.to_owned()).with_arguments(arguments))
        .await
        .unwrap();
    Some(result)
}

/// The outcome of `operation` as a tool call on `server`, as `caller`. A
/// refused token is the code `unauthenticated`.
async fn tool_outcome(server: &Running, caller: &Caller, operation: &str, input: Value) -> Outcome {
    let Some(result) = tool_result(server, caller, operation, input).await else {
        return Outcome::Error("unauthenticated".into());
    };
    let structured = result.structured_content.clone();
    if result.is_error == Some(true) {
        let code = structured.expect("a structured error")["code"].clone();
        return Outcome::Error(code.as_str().unwrap().to_owned());
    }
    match structured {
        // The text is the same JSON, for a client that reads only text.
        Some(value) => {
            let text: Value = serde_json::from_str(text(&result)).unwrap();
            assert_eq!(text, value, "{operation}");
            Outcome::Ok(value)
        }
        None => Outcome::Ok(Value::String(text(&result).to_owned())),
    }
}

/// Checks that `result` refuses one of the arguments of `input` that the tool
/// does not take, and names it. Another fault of the input has the same code,
/// so the code alone would let a tool that takes the argument pass.
fn assert_refuses_an_argument(result: &CallToolResult, input: &Value) {
    assert_eq!(result.is_error, Some(true), "{input}");
    let refusal = result.structured_content.as_ref().unwrap();
    assert_eq!(refusal["code"], "invalid_request", "{input}");
    let detail = refusal["detail"].as_str().unwrap();
    assert!(
        NOT_TOOL_ARGUMENTS.iter().any(|argument| {
            input.get(argument).is_some()
                && detail.contains(&format!("`{argument}` is not an argument of the MCP tool"))
        }),
        "{input}: {detail}"
    );
}

/// `operation` over the HTTP API of `server`, as `caller`.
async fn http_outcome(server: &Running, caller: &Caller, operation: &str, input: Value) -> Outcome {
    let kind = caller.token.as_deref().unwrap_or(default_token(operation));
    let token = server.issuer.token(kind, &caller.tenant, &caller.scopes);
    let reply = server
        .post(operation, Some(&token), &input.to_string())
        .await;
    if reply.status == 200 {
        Outcome::Ok(reply.body)
    } else {
        Outcome::Error(reply.body["code"].as_str().unwrap().to_owned())
    }
}

impl Surface for Mcp {
    fn call(
        &self,
        caller: &Caller,
        operation: &str,
        input: Value,
    ) -> impl std::future::Future<Output = Reply> {
        let (caller, operation) = (caller.clone(), operation.to_owned());
        async move {
            match operation.as_str() {
                "rotate_keys" => {
                    self.waits.issuer.rotate();
                    self.returns.issuer.rotate();
                    Reply {
                        outcome: Outcome::Ok(json!({})),
                        ran: Ran::by_the_runner(),
                    }
                }
                // The tool takes none of these, so a step that names one is
                // setup over the HTTP API (ADR-0034).
                "add_episode"
                    if NOT_TOOL_ARGUMENTS
                        .iter()
                        .any(|argument| input.get(argument).is_some()) =>
                {
                    let mut arguments = input.clone();
                    arguments.as_object_mut().unwrap().remove("wait");
                    let refused = tool_result(&self.waits, &caller, &operation, arguments)
                        .await
                        .expect("a token the server accepts");
                    assert_refuses_an_argument(&refused, &input);
                    Reply {
                        outcome: http_outcome(&self.waits, &caller, &operation, input).await,
                        ran: Ran {
                            surfaces: vec![SurfaceName::Mcp, SurfaceName::Http],
                            setup: true,
                        },
                    }
                }
                "add_episode" => {
                    let mut input = input;
                    let wait = input.as_object_mut().unwrap().remove("wait");
                    let server = match wait {
                        Some(Value::Bool(false)) => &self.returns,
                        _ => &self.waits,
                    };
                    let outcome = tool_outcome(server, &caller, &operation, input).await;
                    if let Outcome::Ok(added) = &outcome {
                        let id = added["episode_id"].clone();
                        self.notes.lock().unwrap().insert(id);
                    }
                    outcome.on(SurfaceName::Mcp)
                }
                "context" => {
                    let mcp = tool_outcome(&self.waits, &caller, &operation, input.clone()).await;
                    let http = http_outcome(&self.waits, &caller, &operation, input).await;
                    match (&mcp, &http) {
                        (Outcome::Ok(Value::String(text)), Outcome::Ok(body)) => {
                            assert_eq!(body["text"], text.as_str(), "MCP's Context text");
                        }
                        (Outcome::Error(a), Outcome::Error(b)) => assert_eq!(a, b),
                        _ => panic!("MCP gave {mcp:?} and HTTP {http:?}"),
                    }
                    Reply {
                        outcome: http,
                        ran: Ran {
                            surfaces: vec![SurfaceName::Mcp, SurfaceName::Http],
                            setup: false,
                        },
                    }
                }
                // Both servers have the switch on, so every tool is listed.
                tool if Operation::named(tool).is_some_and(|o| o.mcp.is_some()) => {
                    let outcome = tool_outcome(&self.waits, &caller, &operation, input).await;
                    self.without_note_values(&operation, outcome)
                        .on(SurfaceName::Mcp)
                }
                _ => Reply {
                    outcome: http_outcome(&self.waits, &caller, &operation, input).await,
                    ran: Ran::setup_on(SurfaceName::Http),
                },
            }
        }
    }
}

/// What a deployment grants before a case runs, as the HTTP runner does.
async fn grant(db: &support::TestDb, grants: &[String]) {
    for g in grants {
        match g.as_str() {
            GRANT_ERASURE => db.grant_erasure("authenticated").await,
            GRANT_KIND_REGISTRATION => db.grant_kind_registration("authenticated").await,
            other => panic!("no grant {other}"),
        }
    }
}

/// Every case replays through the MCP tools and gives what the other
/// surfaces give (ADR-0016, ADR-0019). The run also proves each tool: every
/// registry entry MCP exposes has a step, in the runner's report, that ran
/// over MCP and not as setup, so a new tool cannot ship untested on MCP.
#[tokio::test]
async fn every_case_passes_over_mcp() {
    let telemetry = Capture::install();
    let erasures = Erasures::default();
    let cases = load_cases(&cases_dir()).unwrap();
    assert!(cases.len() >= 2, "the suite lost its cases");
    let mut over_mcp = HashSet::new();
    for (file, case) in cases {
        let db = support::TestDb::migrated().await;
        grant(&db, &case.grants).await;
        let embedder = support::scripted_embedder::for_case(&case);
        let surface = OneSpanEach(Mcp::start_with_embedder(&db.login_url(), embedder).await);
        let tenant = support::tenant();
        let surface = erasures.checking(&surface);
        let report = match run_case(&surface, &case, &tenant.to_string()).await {
            Ok(report) => report,
            Err(e) => panic!("{file}: {e}"),
        };
        for (step, ran) in case.steps.into_iter().zip(report) {
            if !ran.setup && ran.surfaces.contains(&SurfaceName::Mcp) {
                over_mcp.insert(step.operation);
            }
        }
        telemetry.assert_only_allowed(&file);
    }
    let untested: Vec<&str> = REGISTRY
        .iter()
        .filter(|operation| operation.mcp.is_some() && !over_mcp.contains(operation.name))
        .map(|operation| operation.name)
        .collect();
    assert_eq!(
        untested,
        Vec::<&str>::new(),
        "add a conformance step that runs each of these tools over MCP"
    );
    // A capture that saw nothing would pass every case.
    assert!(
        telemetry
            .emitted()
            .iter()
            .any(|e| e.target == "gnomon::pipeline::usage"),
        "the capture missed the usage events"
    );
    erasures.assert_all_four_ran();
    assert!(
        telemetry
            .emitted()
            .iter()
            .any(|e| e.target == "gnomon::pipeline::valid_time"),
        "no case reached the warning for a Valid-time bound"
    );
}

/// Tenant isolation under concurrency (#63) through the MCP tools: 24
/// callers in 12 Tenants at once, spread over two MCP surfaces on one
/// database, as `gnomon_conformance::isolation` describes, with raw
/// login-role connections watching beside them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tenants_stay_apart_under_concurrency_over_mcp() {
    let telemetry = Capture::install();
    let db = support::TestDb::migrated().await;
    let url = db.login_url();
    let surfaces = [Mcp::start(&url).await, Mcp::start(&url).await];
    support::isolation::tenants_stay_apart(&db, &surfaces).await;
    telemetry.assert_only_allowed("the isolation run");
}

/// The surface report (#324): over MCP, a step whose operation is not a tool
/// runs over HTTP as setup, as does an `add_episode` step that names an
/// argument the tool does not take, after the tool has refused it. `context`
/// runs on both, and a step the runner answers itself runs on neither. Each input is one the Surface refuses, so
/// no database is needed.
#[tokio::test]
async fn the_mcp_runner_reports_which_surface_ran_each_step() {
    let telemetry = Capture::install();
    let target = json!({ "type": "episode", "id": "0192e5a0-0000-7000-8000-000000000001" });
    let refused = json!({ "error": "invalid_request" });
    let case: gnomon_conformance::Case = serde_json::from_value(json!({
        "name": "a step of each kind",
        "caller": { "scopes": ["support"] },
        "steps": [
            { "operation": "run_queue", "expect": refused,
              "input": { "tenant": "${tenant}", "deadline_ms": 0 } },
            { "operation": "get_as_of", "expect": refused,
              "input": { "target": target, "known_at": "not a time" } },
            { "operation": "context", "expect": refused, "input": {} },
            { "operation": "rotate_keys", "expect": { "ok": {} }, "input": {} },
            { "operation": "add_episode", "expect": refused,
              "input": { "scope": "support", "content": "Jo.", "reference_time": "not a time" } },
            { "operation": "add_episode", "expect": refused,
              "input": { "scope": "support", "content": "Jo.", "reference_time": "not a time",
                         "speaker": "Priya" } }
        ]
    }))
    .unwrap();
    let surface = OneSpanEach(Mcp::start(no_database()).await);
    let tenant = support::tenant();
    let report = run_case(&surface, &case, &tenant.to_string())
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(report).unwrap(),
        json!([
            { "surfaces": ["http"], "setup": true },
            { "surfaces": ["mcp"], "setup": false },
            { "surfaces": ["mcp", "http"], "setup": false },
            { "surfaces": [], "setup": true },
            { "surfaces": ["mcp"], "setup": false },
            { "surfaces": ["mcp", "http"], "setup": true },
        ])
    );
    telemetry.assert_only_allowed("a step of each kind");
}

/// The token cases need no database, as over HTTP.
#[tokio::test]
async fn every_token_case_passes_over_mcp() {
    let telemetry = Capture::install();
    let cases = load_cases(&tokens_dir()).unwrap();
    assert!(cases.len() >= 5, "the token cases were lost");
    for (file, case) in cases {
        let surface = OneSpanEach(Mcp::start(no_database()).await);
        let tenant = support::tenant();
        if let Err(e) = run_case(&surface, &case, &tenant.to_string()).await {
            panic!("tokens/{file}: {e}");
        }
        telemetry.assert_only_allowed(&file);
    }
    // A capture that saw nothing would pass every case.
    assert!(
        telemetry
            .emitted()
            .iter()
            .any(|e| e.target == "gnomon_server::app"),
        "the capture missed the refusals"
    );
}

// ---------------------------------------------------------------------------
// The rules of the MCP tools

fn new_episode(scope: &str) -> Value {
    json!({
        "scope": scope,
        "content": "[Jo] reported a problem to [Sam].",
        "reference_time": "2026-03-01T09:00:00Z"
    })
}

/// ADR-0019: `add_episode` returns the Episode ID at once when this
/// server's worker claims the Episode's Scope, and the worker runs the
/// stages. For a Scope the worker does not claim it waits, so the stages
/// do not wait on a worker that will never come (#49, story 82).
#[tokio::test]
async fn add_episode_returns_at_once_when_the_worker_claims_the_scope() {
    Capture::install();
    let db = support::TestDb::migrated().await;
    let tenant = db.default_tenant().await.to_string();
    let worker = WorkerConfig {
        scopes: vec!["support".into()],
        ..WorkerConfig::default()
    };
    let server = Running::start_configured(
        &db.login_url(),
        Components::all(),
        worker,
        McpConfig::default(),
    )
    .await;
    let token = server.mcp_token(&tenant, &["support", "hr"]);
    let client = connect(&server.mcp_url(), Some(&token), None)
        .await
        .unwrap();

    let claimed = call(&client, "add_episode", new_episode("support")).await;
    let added = claimed.structured_content.clone().unwrap();
    assert_eq!(added["complete"], false, "{added}");
    let id = added["episode_id"].as_str().unwrap().to_owned();
    // The stages are the worker's: a search finds the Episode's Nodes once
    // it has run them.
    let search = json!({"text": "Jo", "weights": {"neighbourhood": 0}});
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let found = call(&client, "search", search.clone()).await;
        let results = found.structured_content.unwrap()["results"].clone();
        if !results.as_array().unwrap().is_empty() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the worker did not run the stages of {id}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }

    let unclaimed = call(&client, "add_episode", new_episode("hr")).await;
    let added = unclaimed.structured_content.unwrap();
    assert_eq!(added["complete"], true, "{added}");
}

/// With no configured list the worker finds every Scope's work, so
/// `add_episode` returns at once in any Scope (#421).
#[tokio::test]
async fn add_episode_returns_at_once_when_the_worker_has_no_list() {
    Capture::install();
    let db = support::TestDb::migrated().await;
    let tenant = db.default_tenant().await.to_string();
    let server = Running::start_configured(
        &db.login_url(),
        Components::all(),
        WorkerConfig::default(),
        McpConfig::default(),
    )
    .await;
    let token = server.mcp_token(&tenant, &["support", "hr"]);
    let client = connect(&server.mcp_url(), Some(&token), None)
        .await
        .unwrap();

    for scope in ["support", "hr"] {
        let added = call(&client, "add_episode", new_episode(scope)).await;
        let added = added.structured_content.unwrap();
        assert_eq!(added["complete"], false, "{scope}: {added}");
    }
}

/// A worker that names a Tenant claims only that Tenant's stages, so
/// `add_episode` returns at once for a caller in that Tenant and waits for
/// a caller in another, whose stages no worker will run (ADR-0019).
#[tokio::test]
async fn add_episode_waits_unless_the_worker_works_in_the_callers_tenant() {
    Capture::install();
    let db = support::TestDb::migrated().await;
    db.switch_to_multi_tenant().await;
    let (claimed, other) = (support::tenant(), support::tenant());
    let worker = WorkerConfig {
        tenant: Some(claimed.0),
        scopes: vec!["support".into()],
        ..WorkerConfig::default()
    };
    let server = Running::start_configured(
        &db.login_url(),
        Components::all(),
        worker,
        McpConfig::default(),
    )
    .await;
    for (tenant, complete) in [(other, true), (claimed, false)] {
        let token = server.mcp_token(&tenant.to_string(), &["support"]);
        let client = connect(&server.mcp_url(), Some(&token), None)
            .await
            .unwrap();
        let added = call(&client, "add_episode", new_episode("support")).await;
        let added = added.structured_content.unwrap();
        assert_eq!(added["complete"], complete, "{tenant:?}: {added}");
    }
}

/// Only `add_episode` records a Note, so no other tool that names an Episode
/// calls its `episode_id` a Note's or says that sending it again resumes it.
#[tokio::test]
async fn only_add_episode_describes_its_episode_id_as_a_notes() {
    Capture::install();
    let server = Running::start_with_mcp(
        no_database(),
        McpConfig {
            erasure: true,
            ..McpConfig::default()
        },
    )
    .await;
    let token = server.mcp_token(&support::tenant().to_string(), &["support"]);
    let client = connect(&server.mcp_url(), Some(&token), None)
        .await
        .unwrap();
    let tools = client.list_all_tools().await.unwrap();
    for name in ["retract_episode", "erase_episode"] {
        let tool = tools.iter().find(|t| t.name == name).unwrap();
        let description = tool.input_schema["properties"]["episode_id"]["description"]
            .as_str()
            .unwrap();
        assert!(!description.contains("Note"), "{name}: {description}");
    }
}

/// The tool takes no `wait`: the deployment decides, so a call that names
/// one is refused, and the schema leaves it out.
#[tokio::test]
async fn add_episode_refuses_a_wait_argument() {
    Capture::install();
    let server = Running::start(no_database(), Components::all()).await;
    let tenant = support::tenant().to_string();
    let client = connect(
        &server.mcp_url(),
        Some(&server.mcp_token(&tenant, &["support"])),
        None,
    )
    .await
    .unwrap();
    let mut episode = new_episode("support");
    episode["wait"] = json!(false);
    let result = call(&client, "add_episode", episode).await;
    assert_eq!(result.is_error, Some(true));
    assert_eq!(
        result.structured_content.unwrap()["code"],
        "invalid_request"
    );
}

/// The tool takes no Authority, Speaker, evidence mark or person mark: a
/// model sends nothing that could raise the rank of what it notes (ADR-0034).
/// A call that names one is refused, and the schema leaves it out. The
/// Conversation is an argument.
#[tokio::test]
async fn add_episode_refuses_the_arguments_a_note_sets() {
    Capture::install();
    let server = Running::start(no_database(), Components::all()).await;
    let tenant = support::tenant().to_string();
    let client = connect(
        &server.mcp_url(),
        Some(&server.mcp_token(&tenant, &["support"])),
        None,
    )
    .await
    .unwrap();
    let tools = client.list_all_tools().await.unwrap();
    let add = tools.iter().find(|t| t.name == "add_episode").unwrap();
    assert!(add.input_schema["properties"].get("conversation").is_some());
    let episode_id = add.input_schema["properties"]["episode_id"]["description"]
        .as_str()
        .unwrap();
    assert!(!episode_id.contains("Speaker"), "{episode_id}");
    // An Episode the application recorded can hold the same four values, and
    // its ID is refused: only a Note resumes.
    assert!(
        episode_id.contains("The ID of a Note with the same content"),
        "{episode_id}"
    );
    for (argument, value) in [
        ("authority", json!(9)),
        ("speaker", json!("Priya")),
        ("evidence", json!(true)),
        ("from_person", json!(true)),
    ] {
        assert!(
            add.input_schema["properties"].get(argument).is_none(),
            "{argument}"
        );
        for value in [value, Value::Null] {
            let mut episode = new_episode("support");
            episode[argument] = value;
            let result = call(&client, "add_episode", episode).await;
            assert_eq!(result.is_error, Some(true), "{argument}");
            let refusal = result.structured_content.unwrap();
            assert_eq!(refusal["code"], "invalid_request", "{argument}");
            let detail = refusal["detail"].as_str().unwrap();
            assert!(detail.contains(&format!("`{argument}`")), "{detail}");
        }
    }
}

/// What the tool records is a Note: evidence, below what people say, with the
/// agent as its Speaker, and no person's message (ADR-0034, ADR-0043).
#[tokio::test]
async fn add_episode_records_a_note() {
    Capture::install();
    let db = support::TestDb::migrated().await;
    let server = Running::start(&db.login_url(), Components::all()).await;
    let tenant = support::tenant().to_string();
    let client = connect(
        &server.mcp_url(),
        Some(&server.mcp_token(&tenant, &["support"])),
        None,
    )
    .await
    .unwrap();

    let added = call(&client, "add_episode", new_episode("support")).await;
    assert_ne!(added.is_error, Some(true), "{added:?}");
    let id = added.structured_content.unwrap()["episode_id"].clone();
    let read = call(
        &client,
        "get_as_of",
        json!({ "target": { "type": "episode", "id": id } }),
    )
    .await;
    let read = read.structured_content.unwrap();
    let episode = &read["episode"];

    assert_eq!(episode["authority"], -1);
    assert_eq!(episode["speaker"], "agent");
    assert_eq!(episode["evidence"], true);
    assert_eq!(episode["from_person"], false);
}

/// A Tenant left out is the token's, even in a multi-tenant deployment, as
/// over HTTP: a model cannot know a Tenant's ID (ADR-0005). Naming another
/// Tenant is still refused.
#[tokio::test]
async fn a_tenant_left_out_is_the_tokens() {
    Capture::install();
    let db = support::TestDb::migrated().await;
    db.switch_to_multi_tenant().await;
    let off = Components {
        worker: false,
        ..Components::all()
    };
    let server = Running::start(&db.login_url(), off).await;
    let tenant = support::tenant().to_string();
    let client = connect(
        &server.mcp_url(),
        Some(&server.mcp_token(&tenant, &["support"])),
        None,
    )
    .await
    .unwrap();
    let added = call(&client, "add_episode", new_episode("support")).await;
    assert_ne!(added.is_error, Some(true), "{added:?}");
    let id = added.structured_content.unwrap()["episode_id"].clone();
    let read = call(
        &client,
        "get_as_of",
        json!({"target": {"type": "episode", "id": id}}),
    )
    .await;
    assert_eq!(
        read.structured_content.unwrap()["episode"]["tenant"],
        tenant.as_str()
    );
    let mut other = new_episode("support");
    other["tenant"] = json!(support::tenant().to_string());
    let refused = call(&client, "add_episode", other).await;
    assert_eq!(
        refused.structured_content.unwrap()["code"],
        "tenant_mismatch"
    );
}

/// With the switch off, `erase_episode` is refused as a tool that does not
/// exist, even for a client that calls it without reading the list, and so
/// are the operations that are never tools.
#[tokio::test]
async fn a_tool_that_is_not_listed_is_refused() {
    Capture::install();
    let server = Running::start(no_database(), Components::all()).await;
    let tenant = support::tenant().to_string();
    let client = connect(
        &server.mcp_url(),
        Some(&server.mcp_token(&tenant, &["support"])),
        None,
    )
    .await
    .unwrap();
    let Value::Object(arguments) = json!({"episode_id": "0192e5a0-0000-7000-8000-000000000001"})
    else {
        unreachable!()
    };
    for tool in ["erase_episode", "register_kind", "maintain", "run_queue"] {
        let refused = client
            .call_tool(CallToolRequestParams::new(tool).with_arguments(arguments.clone()))
            .await;
        assert!(
            matches!(&refused, Err(ServiceError::McpError(e))
                if e.code == ErrorCode::INVALID_PARAMS
                    && e.message == format!("there is no tool {tool}")),
            "{tool}: {refused:?}"
        );
    }
}
