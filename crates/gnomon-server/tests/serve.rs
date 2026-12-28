//! The `gnomon serve` command itself (#54): the binary reads a configuration
//! file and `GNOMON_DATABASE_URL`, listens, answers the HTTP API as the
//! verified caller, and stops on SIGTERM.

#![allow(clippy::unwrap_used)]

#[path = "../../gnomon/tests/issuer/mod.rs"]
mod issuer;
#[path = "../../gnomon/tests/support/mod.rs"]
mod support;
#[path = "../../gnomon/tests/support/telemetry.rs"]
mod telemetry;

use std::process::Stdio;
#[cfg(feature = "otlp")]
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(feature = "otlp")]
use gnomon_conformance::endpoint::ScriptedEndpoint;
use issuer::TestIssuer;
use serde_json::{Value, json};
use support::TestDb;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

const BINARY: &str = env!("CARGO_BIN_EXE_gnomon");

/// A configuration whose models are never called (every Episode here is
/// added with `wait: false`), whose issuer is `issuer`, and whose server
/// listens on a port the system picks.
fn config(issuer: &TestIssuer) -> String {
    let entry = &issuer.entry;
    format!(
        r#"
[models.main]
adapter = "openai"
base_url = "http://127.0.0.1:1/v1"
model = "unused"

[models.small]
adapter = "openai"
base_url = "http://127.0.0.1:1/v1"
model = "unused"

[[issuers]]
iss = {iss}
jwks_url = {jwks}
audiences = ["authenticated"]
mcp_audience = "https://gnomon.test/mcp"
algorithms = ["ES256"]

[server]
listen = "127.0.0.1:0"
database_tls = "plaintext"
"#,
        iss = entry["iss"],
        jwks = entry["jwks_url"],
    )
}

/// The binary, started with `args` after `serve --config <file>`, and the
/// address it listens on, read from its log.
async fn start(file: &std::path::Path, url: &str, args: &[&str]) -> (Child, String) {
    let (child, address, _) = start_logging(file, url, args).await;
    (child, address)
}

/// As [`start`], with the lines the server logs, but for the one that says
/// it listens, as they come. The channel closes when the server ends.
async fn start_logging(
    file: &std::path::Path,
    url: &str,
    args: &[&str],
) -> (Child, String, UnboundedReceiver<String>) {
    let mut child = Command::new(BINARY)
        .arg("serve")
        .arg("--config")
        .arg(file)
        .args(args)
        .env("GNOMON_DATABASE_URL", url)
        .env("RUST_LOG", "info")
        .env("NO_COLOR", "1")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let (kept, log) = unbounded_channel();
    let address = tokio::time::timeout(Duration::from_secs(30), async {
        while let Some(line) = lines.next_line().await.unwrap() {
            if let Some((_, rest)) = line.split_once("listening on ") {
                let mut words = rest.split_whitespace();
                let address = words.next().unwrap().to_owned();
                assert_startup_fields(words);
                return address;
            }
            kept.send(line).unwrap();
        }
        panic!("the server ended before it listened");
    })
    .await
    .expect("the server listens within 30 s");
    // Keep reading its log, so a full pipe never blocks it.
    tokio::spawn(async move {
        while let Ok(Some(line)) = lines.next_line().await {
            // A test that does not read the log drops the receiver.
            let _ = kept.send(line);
        }
    });
    (child, address, log)
}

/// The fields of the startup line, one `name=value` a word, are on the
/// Telemetry allowlist (ADR-0051).
fn assert_startup_fields<'a>(words: impl Iterator<Item = &'a str>) {
    let names: Vec<&str> = words.map(|w| w.split_once('=').unwrap().0).collect();
    assert_eq!(names, ["api", "mcp", "worker"]);
    for name in names {
        assert!(telemetry::FIELDS.contains(&name), "`{name}` is not listed");
    }
}

async fn post(base: &str, operation: &str, token: &str, body: &Value) -> (u16, Value) {
    let response = reqwest::Client::new()
        .post(format!("{base}/v1/{operation}"))
        .bearer_auth(token)
        .json(body)
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    (status, response.json().await.unwrap())
}

#[tokio::test]
async fn gnomon_serve_answers_the_http_api_as_the_verified_caller() {
    let db = TestDb::migrated().await;
    let issuer = TestIssuer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("gnomon.toml");
    std::fs::write(&file, config(&issuer)).unwrap();
    let (mut child, base) = start(&file, &db.login_url(), &[]).await;

    let tenant = db.default_tenant().await.to_string();
    let token = issuer.token("valid", &tenant, &["support".to_owned()]);
    let (status, added) = post(
        &base,
        "add_episode",
        &token,
        &json!({
            "scope": "support",
            "content": "Jo reported a billing problem.",
            "reference_time": "2026-03-01T09:00:00Z",
            "wait": false
        }),
    )
    .await;
    assert_eq!(status, 200, "{added}");
    let (status, read) = post(
        &base,
        "get_as_of",
        &token,
        &json!({"target": {"type": "episode", "id": added["episode_id"]}}),
    )
    .await;
    assert_eq!(status, 200, "{read}");
    assert_eq!(read["episode"]["content"], "Jo reported a billing problem.");
    assert_eq!(read["episode"]["tenant"], tenant.as_str());

    let expired = issuer.token("expired", &tenant, &["support".to_owned()]);
    let (status, problem) = post(&base, "get_as_of", &expired, &json!({})).await;
    assert_eq!(status, 401);
    assert_eq!(problem["code"], "unauthenticated");

    // SIGTERM stops it cleanly.
    let pid = child.id().unwrap().to_string();
    let killed = std::process::Command::new("kill")
        .args(["-TERM", &pid])
        .status()
        .unwrap();
    assert!(killed.success());
    let exit = tokio::time::timeout(Duration::from_secs(30), child.wait())
        .await
        .expect("the server stops within 30 s of SIGTERM")
        .unwrap();
    assert!(exit.success(), "{exit}");
}

/// Without `--no-worker`, `gnomon serve` runs the queue worker: it claims the
/// stage of an Episode added with `wait: false`. (`--no-worker` is
/// `the_flags_turn_the_http_api_off`.) The model it calls is not
/// there, so the stage fails and counts the attempt.
#[tokio::test]
async fn gnomon_serve_runs_the_worker_by_default() {
    let db = TestDb::migrated().await;
    let issuer = TestIssuer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("gnomon.toml");
    let config = format!(
        "{}\n[server.worker]\nscopes = [\"support\"]\n",
        config(&issuer)
    );
    std::fs::write(&file, config).unwrap();
    let (_child, base) = start(&file, &db.login_url(), &[]).await;

    let tenant = db.default_tenant().await.to_string();
    let token = issuer.token("valid", &tenant, &["support".to_owned()]);
    let (status, added) = post(
        &base,
        "add_episode",
        &token,
        &json!({
            "scope": "support",
            "content": "Jo reported a billing problem.",
            "reference_time": "2026-03-01T09:00:00Z",
            "wait": false
        }),
    )
    .await;
    assert_eq!(status, 200, "{added}");
    let episode = added["episode_id"].as_str().unwrap().to_owned();
    let operator = db.operator().await;
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let attempts: i32 = operator
            .query_one(
                "select coalesce(max(attempts), 0) from gnomon.stage_record \
                 where episode_id = $1::text::uuid",
                &[&episode],
            )
            .await
            .unwrap()
            .get(0);
        if attempts > 0 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no worker claimed the stage within 30 s"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn the_flags_turn_the_http_api_off() {
    let db = TestDb::migrated().await;
    let issuer = TestIssuer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("gnomon.toml");
    std::fs::write(&file, config(&issuer)).unwrap();
    let (_child, base) = start(
        &file,
        &db.login_url(),
        &["--no-api", "--no-mcp", "--no-worker"],
    )
    .await;
    let token = issuer.token("valid", &support::tenant().to_string(), &[]);
    let (status, problem) = post(&base, "get_as_of", &token, &json!({})).await;
    assert_eq!(status, 404, "{problem}");
}

#[tokio::test]
async fn it_refuses_to_start_against_a_schema_version_it_does_not_accept() {
    let db = TestDb::migrated().await;
    let next = gnomon::migrations::SCHEMA_VERSION + 1;
    db.operator()
        .await
        .batch_execute(&format!(
            "insert into gnomon.schema_version (version, name) values ({next}, 'later')"
        ))
        .await
        .unwrap();
    let issuer = TestIssuer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("gnomon.toml");
    std::fs::write(&file, config(&issuer)).unwrap();
    let out = tokio::time::timeout(
        Duration::from_secs(30),
        Command::new(BINARY)
            .arg("serve")
            .arg("--config")
            .arg(&file)
            .env("GNOMON_DATABASE_URL", db.login_url())
            .env("NO_COLOR", "1")
            .output(),
    )
    .await
    .expect("it exits within 30 s")
    .unwrap();
    assert!(!out.status.success());
    let error = String::from_utf8(out.stderr).unwrap();
    assert!(error.contains("schema"), "{error}");
    assert!(!error.contains("listening on"), "{error}");
}

/// The log holds no key, no token and no Episode text, even with every
/// target at `trace` (#49, story 49). Each refused token is logged once at
/// `info` with its reason, route and operation, and with no claim of the
/// token (#289, ADR-0030).
#[tokio::test]
async fn the_log_holds_no_key_token_or_episode_text_at_trace() {
    let db = TestDb::migrated().await;
    let issuer = TestIssuer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("gnomon.toml");
    let with_key = config(&issuer).replace(
        "model = \"unused\"\n",
        "model = \"unused\"\napi_key_env = \"GNOMON_TEST_MODEL_KEY\"\n",
    );
    std::fs::write(&file, with_key).unwrap();
    let key = "sk-test-key-that-must-not-be-logged";
    let mut child = Command::new(BINARY)
        .arg("serve")
        .arg("--config")
        .arg(&file)
        .env("GNOMON_DATABASE_URL", db.login_url())
        .env("GNOMON_TEST_MODEL_KEY", key)
        .env("RUST_LOG", "trace")
        .env("NO_COLOR", "1")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let mut log = Vec::new();
    let base = loop {
        let line = tokio::time::timeout(Duration::from_secs(30), lines.next_line())
            .await
            .expect("the server listens within 30 s")
            .unwrap()
            .expect("the server ended before it listened");
        let address = line
            .split_once("listening on ")
            .map(|(_, rest)| rest.split_whitespace().next().unwrap().to_owned());
        log.push(line);
        if let Some(address) = address {
            break address;
        }
    };
    let reader = tokio::spawn(async move {
        while let Ok(Some(line)) = lines.next_line().await {
            log.push(line);
        }
        log
    });

    let tenant = db.default_tenant().await.to_string();
    let token = issuer.token("valid", &tenant, &["support".to_owned()]);
    let text = "Episode text that must not be logged";
    let (status, added) = post(
        &base,
        "add_episode",
        &token,
        &json!({
            "scope": "support",
            "content": text,
            "reference_time": "2026-03-01T09:00:00Z",
            "wait": false
        }),
    )
    .await;
    assert_eq!(status, 200, "{added}");
    let (status, _) = post(
        &base,
        "get_as_of",
        &token,
        &json!({"target": {"type": "episode", "id": added["episode_id"]}}),
    )
    .await;
    assert_eq!(status, 200);

    // A tool call over MCP, whose library logs each request at `debug`.
    let mcp_token = issuer.mcp_token("valid", &tenant, &["support".to_owned()]);
    let query = "Query text that must not be logged";
    {
        use rmcp::model::{CallToolRequestParams, ProtocolVersion};
        use rmcp::transport::StreamableHttpClientTransport;
        use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
        use rmcp::{ClientLifecycleMode, ClientServiceExt};
        let transport = StreamableHttpClientTransportConfig::with_uri(format!("{base}/mcp"))
            .auth_header(mcp_token.clone());
        let client = ()
            .serve_with_lifecycle(
                StreamableHttpClientTransport::from_config(transport),
                ClientLifecycleMode::Discover {
                    preferred_versions: vec![ProtocolVersion::V_2026_07_28],
                },
            )
            .await
            .unwrap();
        let arguments = json!({"query": query});
        let Value::Object(arguments) = arguments else {
            unreachable!()
        };
        client
            .call_tool(CallToolRequestParams::new("context").with_arguments(arguments))
            .await
            .unwrap();
    }

    // Four refusals: three on the HTTP API and one at MCP's guard.
    let scopes = ["support".to_owned()];
    let expired = issuer.token("expired", &tenant, &scopes);
    let (status, problem) = post(&base, "get_as_of", &expired, &json!({})).await;
    assert_eq!(status, 401);
    assert_eq!(problem["code"], "unauthenticated");
    let elsewhere = issuer.token("unknown_issuer", &tenant, &scopes);
    let (status, problem) = post(&base, "search", &elsewhere, &json!({"query": query})).await;
    assert_eq!(status, 401);
    assert_eq!(problem["code"], "unauthenticated");
    let missing = reqwest::Client::new()
        .post(format!("{base}/v1/retract_episode"))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), 401);
    let problem: Value = missing.json().await.unwrap();
    assert_eq!(problem["code"], "unauthenticated");
    let mcp_expired = issuer.mcp_token("expired", &tenant, &scopes);
    let refused = reqwest::Client::new()
        .post(format!("{base}/mcp"))
        .bearer_auth(&mcp_expired)
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), 401);
    let problem: Value = refused.json().await.unwrap();
    assert_eq!(problem["code"], "unauthenticated");

    let pid = child.id().unwrap().to_string();
    std::process::Command::new("kill")
        .args(["-TERM", &pid])
        .status()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(30), child.wait())
        .await
        .unwrap()
        .unwrap();
    let log = reader.await.unwrap().join("\n");
    assert!(log.contains("listening on"), "{log}");
    let signature = token.rsplit('.').next().unwrap();
    let secrets = [
        key,
        text,
        query,
        &token,
        signature,
        &mcp_token,
        &expired,
        &elsewhere,
        &mcp_expired,
    ];
    for secret in secrets {
        assert!(!log.contains(secret), "the log holds {secret:?}:\n{log}");
    }

    let refusals: Vec<&str> = log
        .lines()
        .filter(|line| line.contains("a call was refused"))
        .collect();
    let expected = [
        r#"reason=Expired route=Api operation="get_as_of""#,
        r#"reason=UnknownIssuer route=Api operation="search""#,
        r#"reason=NoBearerToken route=Api operation="retract_episode""#,
        "reason=Expired route=Mcp",
    ];
    assert_eq!(refusals.len(), expected.len(), "{refusals:#?}");
    for (line, fields) in refusals.iter().zip(expected) {
        assert!(line.contains(" INFO "), "{line}");
        assert!(line.ends_with(fields), "{line}");
    }
    // No claim of a refused token: its subject, or its issuer, whether
    // configured or not.
    let subject = issuer::claims(&issuer.iss, "", &tenant, &[])["sub"]
        .as_str()
        .unwrap()
        .to_owned();
    for line in &refusals {
        for claim in [subject.as_str(), &issuer.iss, "elsewhere.test"] {
            assert!(!line.contains(claim), "{line}");
        }
    }
}

#[cfg(not(feature = "otlp"))]
#[test]
fn without_the_otlp_feature_it_refuses_an_export_setting() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("gnomon.toml");
    std::fs::write(
        &file,
        "[server.otlp]\nendpoint = \"http://127.0.0.1:4318\"\n",
    )
    .unwrap();
    let out = std::process::Command::new(BINARY)
        .args(["serve", "--config"])
        .arg(&file)
        .env("GNOMON_DATABASE_URL", "postgres://nobody@127.0.0.1:1/none")
        .output()
        .unwrap();
    assert!(!out.status.success());
    let error = String::from_utf8(out.stderr).unwrap();
    assert!(error.contains("otlp feature"), "{error}");
}

/// The body of the one request a collector gets, as text: a protobuf message
/// holds its strings as they are.
#[cfg(feature = "otlp")]
async fn collected(collector: tokio::net::TcpListener) -> (String, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (mut stream, _) = collector.accept().await.unwrap();
    let mut request = Vec::new();
    let mut buffer = [0u8; 4096];
    loop {
        if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&request[..end]).into_owned();
            let length: usize = head
                .lines()
                .filter_map(|line| line.split_once(':'))
                .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                .map(|(_, value)| value.trim().parse().unwrap())
                .expect("a content-length");
            if request.len() >= end + 4 + length {
                let body = String::from_utf8_lossy(&request[end + 4..]).into_owned();
                let _ = stream
                    .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n")
                    .await;
                return (head, body);
            }
        }
        let n = stream.read(&mut buffer).await.unwrap();
        assert!(n > 0, "the exporter closed the connection");
        request.extend_from_slice(&buffer[..n]);
    }
}

/// With the feature and `server.otlp`, the span of a call reaches the
/// collector by the time the server has stopped.
#[cfg(feature = "otlp")]
#[tokio::test]
async fn with_the_otlp_feature_it_exports_the_span_of_a_call() {
    let collector = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", collector.local_addr().unwrap());
    let received = tokio::spawn(collected(collector));

    let issuer = TestIssuer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("gnomon.toml");
    let with_otlp = format!(
        "{}\n[server.otlp]\nendpoint = \"{endpoint}\"\n",
        config(&issuer)
    );
    std::fs::write(&file, with_otlp).unwrap();
    let db = TestDb::migrated().await;
    let (mut child, base) = start(&file, &db.login_url(), &[]).await;
    let token = issuer.token("valid", &db.default_tenant().await.to_string(), &[]);
    let (status, body) = post(&base, "kind_schemas", &token, &json!({})).await;
    assert_eq!(status, 200, "{body}");

    let pid = child.id().unwrap().to_string();
    std::process::Command::new("kill")
        .args(["-TERM", &pid])
        .status()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(30), child.wait())
        .await
        .unwrap()
        .unwrap();
    let (head, spans) = tokio::time::timeout(Duration::from_secs(10), received)
        .await
        .expect("the collector got the spans")
        .unwrap();
    assert!(head.starts_with("POST /v1/traces "), "{head}");
    for name in ["kind_schemas", "surface", "outcome", "duration", "tenant"] {
        assert!(spans.contains(name), "{name} is missing from {spans:?}");
    }
}

/// Every attribute of an exported span and of its events is a field ADR-0051
/// lists. The capture of `telemetry.rs` sees what gnomon emits; this sees what
/// the exporter's layer adds to it.
#[cfg(feature = "otlp")]
#[tokio::test]
async fn every_attribute_of_an_exported_span_and_its_events_is_listed() {
    let model = ScriptedEndpoint::start().unwrap();
    let (endpoint, exported) = collector().await;
    let issuer = TestIssuer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("gnomon.toml");
    let config = config(&issuer).replace("http://127.0.0.1:1/v1", &model.base_url());
    let with_otlp = format!("{config}\n[server.otlp]\nendpoint = \"{endpoint}\"\n");
    std::fs::write(&file, with_otlp).unwrap();
    let db = TestDb::migrated().await;
    // With no worker the call runs its stages itself, in its span.
    let (mut child, base) = start(&file, &db.login_url(), &["--no-worker"]).await;
    let tenant = db.default_tenant().await.to_string();
    let token = issuer.token("valid", &tenant, &["support".to_owned()]);
    let episode = json!({
        "scope": "support", "content": "[Jo] left.", "reference_time": "2026-01-01T00:00:00Z"
    });
    let (status, body) = post(&base, "add_episode", &token, &episode).await;
    assert_eq!(status, 200, "{body}");

    let pid = child.id().unwrap().to_string();
    std::process::Command::new("kill")
        .args(["-TERM", &pid])
        .status()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(30), child.wait())
        .await
        .unwrap()
        .unwrap();

    // The paths are the field numbers of OTLP's `trace.proto`: resource spans,
    // scope spans, spans, and then the span's name, its attributes' keys, its
    // events' names and their attributes' keys. Two exports in a row read as
    // one, since protobuf joins repeated fields.
    let exported = exported.lock().unwrap().clone();
    let read = |path: &[u64]| -> std::collections::BTreeSet<String> {
        let found = protobuf_at(&exported, path).into_iter();
        found
            .map(|v| String::from_utf8(v.to_vec()).unwrap())
            .collect()
    };
    let names = read(&[1, 2, 2, 5]);
    assert!(names.contains("add_episode"));
    // A model attempt's span is exported under its GenAI name (#497), and
    // the fields that say so are no attributes of it.
    assert!(
        names.iter().any(|name| name.starts_with("chat ")),
        "{names:?}"
    );
    assert!(read(&[1, 2, 2, 11, 2]).contains("stage usage"));
    let (span, event) = (read(&[1, 2, 2, 9, 1]), read(&[1, 2, 2, 11, 3, 1]));
    assert!(span.contains("outcome"), "{span:?}");
    assert!(event.contains("input_tokens"), "{event:?}");
    let unlisted: Vec<_> = span
        .union(&event)
        .filter(|name| !telemetry::FIELDS.contains(&name.as_str()))
        .collect();
    assert!(
        unlisted.is_empty(),
        "exported and not listed: {unlisted:?}, of the span's {span:?} and its events' {event:?}"
    );
}

/// The values at `path`, a field number for each level of nesting, in a
/// protobuf message. It reads fields with a length: strings and messages.
#[cfg(feature = "otlp")]
fn protobuf_at<'a>(message: &'a [u8], path: &[u64]) -> Vec<&'a [u8]> {
    fn varint(rest: &mut &[u8]) -> u64 {
        let mut value = 0;
        for shift in (0..).step_by(7) {
            let byte = rest[0];
            *rest = &rest[1..];
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                break;
            }
        }
        value
    }
    let Some((&wanted, deeper)) = path.split_first() else {
        return vec![message];
    };
    let mut found = Vec::new();
    let mut rest = message;
    while !rest.is_empty() {
        let key = varint(&mut rest);
        let length = match key & 7 {
            0 => {
                varint(&mut rest);
                continue;
            }
            1 => 8,
            2 => usize::try_from(varint(&mut rest)).unwrap(),
            5 => 4,
            other => panic!("wire type {other}"),
        };
        let (value, after) = rest.split_at(length);
        rest = after;
        if key & 7 == 2 && key >> 3 == wanted {
            found.extend(protobuf_at(value, deeper));
        }
    }
    found
}

/// The line of a failed call names its Operation. The event is the gate's, and
/// the gate is outside the Operation's span, so it says so itself.
#[tokio::test]
async fn the_line_of_a_failed_call_names_its_operation() {
    let issuer = TestIssuer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("gnomon.toml");
    std::fs::write(&file, config(&issuer)).unwrap();
    let db = TestDb::migrated().await;
    let (_child, base, mut log) = start_logging(&file, &db.login_url(), &[]).await;
    // No role holds the Erasure grant, so the database refuses the call.
    let token = issuer.token("valid", &db.default_tenant().await.to_string(), &[]);
    let request = json!({ "episode_id": "0192e5a0-0000-7000-8000-000000000001" });
    let (status, body) = post(&base, "erase_episode", &token, &request).await;
    assert_eq!(status, 403, "{body}");

    let failed = async {
        while let Some(line) = log.recv().await {
            if line.contains("a call failed") {
                return line;
            }
        }
        panic!("the server ended before it logged the call");
    };
    let line = tokio::time::timeout(Duration::from_secs(30), failed)
        .await
        .expect("the failed call is logged");
    for field in [
        r#"operation="erase_episode""#,
        r#"code="forbidden""#,
        r#"sqlstate="42501""#,
    ] {
        assert!(line.contains(field), "{field} is missing from: {line}");
    }
}

/// A collector that cannot be reached is reported while the server runs, by
/// gnomon's own line: the exporter's events are a dependency's and are
/// dropped (ADR-0051).
#[cfg(feature = "otlp")]
#[tokio::test]
async fn with_the_otlp_feature_a_failed_export_is_logged() {
    let issuer = TestIssuer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("gnomon.toml");
    // Nothing listens on port 1.
    let with_otlp = format!(
        "{}\n[server.otlp]\nendpoint = \"http://127.0.0.1:1\"\n",
        config(&issuer)
    );
    std::fs::write(&file, with_otlp).unwrap();
    let db = TestDb::migrated().await;
    let (_child, base, mut log) = start_logging(&file, &db.login_url(), &[]).await;
    // A call that reaches its Operation, so that there is a span to export.
    let token = issuer.token("valid", &db.default_tenant().await.to_string(), &[]);
    let (status, _) = post(&base, "get_as_of", &token, &json!({})).await;
    assert_eq!(status, 400);

    let reported = async {
        while let Some(line) = log.recv().await {
            if line.contains("the traces could not be exported") {
                return line;
            }
        }
        panic!("the server ended before it reported the export");
    };
    let line = tokio::time::timeout(Duration::from_secs(30), reported)
        .await
        .expect("the failed export is logged");
    assert!(line.contains(" WARN "), "{line}");
    assert!(line.ends_with("the traces could not be exported"), "{line}");
}

/// What an MCP client chooses, its own info, a tool's name and a
/// cancellation's reason, reaches neither the log nor an exported span
/// (ADR-0051).
#[tokio::test]
async fn what_an_mcp_client_chose_reaches_neither_the_log_nor_a_span() {
    use rmcp::model::{
        CallToolRequestParams, CancelledNotificationParam, ClientCapabilities, ClientConfig,
        ErrorCode, Implementation, NumberOrString, ProtocolVersion,
    };
    use rmcp::transport::StreamableHttpClientTransport;
    use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
    use rmcp::{ClientLifecycleMode, ClientServiceExt, ServiceError};

    let issuer = TestIssuer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("gnomon.toml");
    #[cfg(feature = "otlp")]
    let (endpoint, exported) = collector().await;
    #[cfg(feature = "otlp")]
    let config = format!(
        "{}\n[server.otlp]\nendpoint = \"{endpoint}\"\n",
        config(&issuer)
    );
    #[cfg(not(feature = "otlp"))]
    let config = config(&issuer);
    std::fs::write(&file, config).unwrap();
    let db = TestDb::migrated().await;
    let (mut child, base, mut log) = start_logging(&file, &db.login_url(), &[]).await;

    let tenant = db.default_tenant().await.to_string();
    let scopes = ["support".to_owned()];
    let token = issuer.token("valid", &tenant, &scopes);
    let (status, _) = post(&base, "get_as_of", &token, &json!({})).await;
    assert_eq!(status, 400);
    let client_info = ClientConfig::new(
        ClientCapabilities::default(),
        Implementation::new("zq_marker_client", "1"),
    );
    let transport = StreamableHttpClientTransportConfig::with_uri(format!("{base}/mcp"))
        .auth_header(issuer.mcp_token("valid", &tenant, &scopes));
    let client = client_info
        .serve_with_lifecycle(
            StreamableHttpClientTransport::from_config(transport),
            ClientLifecycleMode::Discover {
                preferred_versions: vec![ProtocolVersion::V_2026_07_28],
            },
        )
        .await
        .unwrap();
    let refused = client
        .call_tool(CallToolRequestParams::new("zq_marker_tool"))
        .await;
    assert!(
        matches!(&refused, Err(ServiceError::McpError(e)) if e.code == ErrorCode::INVALID_PARAMS),
        "{refused:?}"
    );
    client
        .notify_cancelled(CancelledNotificationParam::new(
            Some(NumberOrString::Number(99)),
            Some("zq_marker_reason".to_owned()),
        ))
        .await
        .unwrap();
    client.cancel().await.unwrap();

    let pid = child.id().unwrap().to_string();
    std::process::Command::new("kill")
        .args(["-TERM", &pid])
        .status()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(30), child.wait())
        .await
        .unwrap()
        .unwrap();
    let mut lines = Vec::new();
    while let Some(line) = log.recv().await {
        lines.push(line);
    }
    let log = lines.join("\n");
    assert!(!log.contains("zq_marker"), "{log}");
    assert!(!log.contains("rmcp"), "{log}");
    #[cfg(feature = "otlp")]
    {
        // What the collector was posted, as text: protobuf keeps each
        // string as its bytes.
        let exported = String::from_utf8_lossy(&exported.lock().unwrap()).into_owned();
        assert!(exported.contains("get_as_of"), "no span was exported");
        // The resource the exporter is told of names the service.
        assert!(exported.contains("service.name"), "{exported}");
        assert!(!exported.contains("zq_marker"), "{exported}");
        assert!(!exported.contains("rmcp"), "{exported}");
    }
}

/// Stands in for a collector: accepts every export and keeps what was
/// posted. Returns its endpoint.
#[cfg(feature = "otlp")]
async fn collector() -> (String, Arc<Mutex<Vec<u8>>>) {
    let exported: Arc<Mutex<Vec<u8>>> = Arc::default();
    let kept = exported.clone();
    let app = axum::Router::new().fallback(move |body: axum::body::Bytes| async move {
        kept.lock().unwrap().extend_from_slice(&body);
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (endpoint, exported)
}

/// The server says which build it is once, as it starts.
#[tokio::test]
async fn it_logs_its_version_once_at_startup() {
    let issuer = TestIssuer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("gnomon.toml");
    std::fs::write(&file, config(&issuer)).unwrap();
    let db = TestDb::migrated().await;
    let (child, _, mut log) = start_logging(&file, &db.login_url(), &[]).await;
    terminate(child).await;

    let version = format!(r#"build_version="{}""#, gnomon::VERSION);
    let mut said = 0;
    while let Some(line) = log.recv().await {
        said += usize::from(line.contains(&version));
    }
    assert_eq!(said, 1);
    assert!(telemetry::FIELDS.contains(&"build_version"));
}

/// Stops the server and waits for it to end, which is when it has exported
/// what it had left.
async fn terminate(mut child: Child) {
    let pid = child.id().unwrap().to_string();
    std::process::Command::new("kill")
        .args(["-TERM", &pid])
        .status()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(30), child.wait())
        .await
        .unwrap()
        .unwrap();
}

/// The configuration of [`config`] with export to `endpoint`, written to a
/// file.
#[cfg(feature = "otlp")]
fn exporting_config(
    dir: &std::path::Path,
    issuer: &TestIssuer,
    endpoint: &str,
) -> std::path::PathBuf {
    let file = dir.join("gnomon.toml");
    let with_otlp = format!(
        "{}\n[server.otlp]\nendpoint = \"{endpoint}\"\n",
        config(issuer)
    );
    std::fs::write(&file, with_otlp).unwrap();
    file
}

/// A caller's `traceparent` makes the span of its call a child of the
/// caller's span, over HTTP and MCP. A malformed one is ignored, and no
/// other header's value is exported.
#[cfg(feature = "otlp")]
#[tokio::test]
async fn an_incoming_traceparent_is_the_parent_of_the_operation_span() {
    use rmcp::model::{CallToolRequestParams, ClientCapabilities, ClientConfig, Implementation};
    use rmcp::transport::StreamableHttpClientTransport;
    use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
    use rmcp::{ClientLifecycleMode, ClientServiceExt};

    let (endpoint, exported) = collector().await;
    let issuer = TestIssuer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let file = exporting_config(dir.path(), &issuer, &endpoint);
    let db = TestDb::migrated().await;
    let (child, base) = start(&file, &db.login_url(), &[]).await;
    let tenant = db.default_tenant().await.to_string();
    let scopes = ["support".to_owned()];
    let token = issuer.token("valid", &tenant, &scopes);

    let call = async |operation: &str, traceparent: &str| {
        reqwest::Client::new()
            .post(format!("{base}/v1/{operation}"))
            .bearer_auth(&token)
            .header("traceparent", traceparent)
            .header("tracestate", "zq=zq_marker_state")
            .header("baggage", "zq=zq_marker_baggage")
            .header("x-request-id", "zq_marker_request")
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16()
    };
    let http = "00-11111111111111111111111111111111-2222222222222222-01";
    assert_eq!(call("kind_schemas", http).await, 200);
    // A request that does not read as its request type has its span too.
    let refused = "00-33333333333333333333333333333333-4444444444444444-01";
    assert_eq!(call("get_as_of", refused).await, 400);
    let malformed = "00-zq_marker_parent-6666666666666666-01";
    assert_eq!(call("traverse", malformed).await, 400);
    let not_sampled = "00-99999999999999999999999999999999-aaaaaaaaaaaaaaaa-00";
    assert_eq!(call("citations", not_sampled).await, 400);

    let mcp = "00-77777777777777777777777777777777-8888888888888888-01";
    let transport = StreamableHttpClientTransportConfig::with_uri(format!("{base}/mcp"))
        .auth_header(issuer.mcp_token("valid", &tenant, &scopes))
        .custom_headers(
            [("traceparent", mcp), ("baggage", "zq=zq_marker_mcp")]
                .map(|(name, value)| (name.parse().unwrap(), value.parse().unwrap()))
                .into(),
        );
    let client = ClientConfig::new(
        ClientCapabilities::default(),
        Implementation::new("client", "1"),
    )
    .serve_with_lifecycle(
        StreamableHttpClientTransport::from_config(transport),
        ClientLifecycleMode::Discover {
            preferred_versions: vec![rmcp::model::ProtocolVersion::V_2026_07_28],
        },
    )
    .await
    .unwrap();
    let arguments = json!({ "query": "who left", "scopes": ["support"] });
    client
        .call_tool(
            CallToolRequestParams::new("search")
                .with_arguments(arguments.as_object().unwrap().clone()),
        )
        .await
        .unwrap();
    client.cancel().await.unwrap();
    terminate(child).await;

    // A span's trace ID, parent span ID and trace state are its fields 1, 4
    // and 3, and its name field 5.
    let exported = exported.lock().unwrap().clone();
    let spans = protobuf_at(&exported, &[1, 2, 2]);
    let span = |name: &str| {
        let named = |span: &&&[u8]| protobuf_at(span, &[5]) == [name.as_bytes()];
        let found: Vec<_> = spans.iter().filter(named).collect();
        assert_eq!(found.len(), 1, "one span of {name}");
        let hex = |field| {
            let bytes = protobuf_at(found[0], &[field]).concat();
            bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
        };
        assert_eq!(hex(3), "", "the trace state of {name}");
        (hex(1), hex(4))
    };
    let of = |traceparent: &str| {
        let mut parts = traceparent.split('-').skip(1).map(str::to_owned);
        (parts.next().unwrap(), parts.next().unwrap())
    };
    assert_eq!(span("kind_schemas"), of(http));
    assert_eq!(span("get_as_of"), of(refused));
    assert_eq!(span("search"), of(mcp));
    // The call with a malformed one starts a trace of its own.
    let (trace, parent) = span("traverse");
    assert_eq!(parent, "");
    assert_eq!(trace.len(), 32);
    // The caller's trace is not sampled, so neither is its call.
    assert!(
        !spans
            .iter()
            .any(|span| protobuf_at(span, &[5]) == [b"citations"])
    );
    let exported = String::from_utf8_lossy(&exported);
    assert!(!exported.contains("zq_marker"), "{exported}");
}

/// Every export names the build and the process that made it, in the
/// attributes of its resource.
#[cfg(feature = "otlp")]
#[tokio::test]
async fn an_export_names_the_build_and_the_instance() {
    let issuer = TestIssuer::start().await;
    let db = TestDb::migrated().await;
    let tenant = db.default_tenant().await.to_string();
    let token = issuer.token("valid", &tenant, &[]);

    let mut instances = Vec::new();
    for _ in 0..2 {
        let (endpoint, exported) = collector().await;
        let dir = tempfile::tempdir().unwrap();
        let file = exporting_config(dir.path(), &issuer, &endpoint);
        let (child, base) = start(&file, &db.login_url(), &[]).await;
        let (status, body) = post(&base, "kind_schemas", &token, &json!({})).await;
        assert_eq!(status, 200, "{body}");
        terminate(child).await;

        // A batch's resource is its field 1, and the resource's attributes
        // its field 1: a key, field 1, and a value, field 2, whose string is
        // field 1.
        let exported = exported.lock().unwrap().clone();
        let attribute = |key: &str| {
            let attributes = protobuf_at(&exported, &[1, 1, 1]);
            let values: std::collections::BTreeSet<_> = attributes
                .into_iter()
                .filter(|a| protobuf_at(a, &[1]) == [key.as_bytes()])
                .flat_map(|a| protobuf_at(a, &[2, 1]))
                .map(|v| String::from_utf8(v.to_vec()).unwrap())
                .collect();
            assert_eq!(values.len(), 1, "one {key}: {values:?}");
            values.into_iter().next().unwrap()
        };
        assert_eq!(attribute("service.name"), "gnomon");
        assert_eq!(attribute("service.version"), gnomon::VERSION);
        instances.push(uuid::Uuid::parse_str(&attribute("service.instance.id")).unwrap());
    }
    assert_ne!(instances[0], instances[1]);
}

#[test]
fn the_help_lists_the_component_flags() {
    let out = std::process::Command::new(BINARY)
        .args(["serve", "--help"])
        .output()
        .unwrap();
    let help = String::from_utf8(out.stdout).unwrap();
    for flag in ["--config", "--no-api", "--no-mcp", "--no-worker"] {
        assert!(help.contains(flag), "{flag} is missing from:\n{help}");
    }
}

/// Each release embeds the range of `gnomon.schema_version` it accepts
/// (#69), and the binary prints it beside the release's version.
#[test]
fn the_version_names_the_schema_versions_it_accepts() {
    let out = std::process::Command::new(BINARY)
        .arg("--version")
        .output()
        .unwrap();
    assert!(out.status.success());
    let range = &gnomon::migrations::ACCEPTED_SCHEMA_VERSIONS;
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        format!(
            "gnomon {} (gnomon.schema_version {} to {})\n",
            gnomon::VERSION,
            range.start(),
            range.end()
        )
    );
}

#[test]
fn without_a_database_url_it_refuses_to_start_and_says_why() {
    let out = std::process::Command::new(BINARY)
        .arg("serve")
        .env_remove("GNOMON_DATABASE_URL")
        .output()
        .unwrap();
    assert!(!out.status.success());
    let error = String::from_utf8(out.stderr).unwrap();
    assert!(error.contains("GNOMON_DATABASE_URL"), "{error}");
}

/// The server checks the database at startup (`Store::check`, #62), so a
/// database it cannot reach stops it before it listens, with a reason.
#[tokio::test]
async fn it_refuses_to_start_when_the_database_cannot_be_reached() {
    let issuer = TestIssuer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("gnomon.toml");
    std::fs::write(&file, config(&issuer)).unwrap();
    let out = tokio::time::timeout(
        Duration::from_secs(30),
        Command::new(BINARY)
            .arg("serve")
            .arg("--config")
            .arg(&file)
            .env("GNOMON_DATABASE_URL", "postgres://nobody@127.0.0.1:1/none")
            .env("NO_COLOR", "1")
            .output(),
    )
    .await
    .expect("it stops within 30 s")
    .unwrap();
    assert!(!out.status.success());
    let error = String::from_utf8(out.stderr).unwrap();
    assert!(!error.contains("listening on"), "{error}");
    assert!(error.contains("database"), "{error}");
    assert!(error.contains("could not be opened"), "{error}");
}
