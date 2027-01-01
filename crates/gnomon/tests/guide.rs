//! What the consumer guide and the package READMEs state, checked against the
//! code (#70): each default the guide names is the default the code has, and
//! each link it makes leads somewhere. No database is needed.

use std::path::{Path, PathBuf};

use gnomon::api::{DEFAULT_RUN_QUEUE_DEADLINE_MS, MAX_RUN_QUEUE_DEADLINE_MS};
use gnomon::config::{BINDING_MAX_CONNECTIONS, ModelsConfig, PipelineConfig, PoolConfig};

const GUIDE: &str = "docs/consumer-guide.md";
const NODE_README: &str = "crates/gnomon-node/README.md";

/// Where a package README's links to the repository start. npm shows the
/// README away from the repository, so its links must be absolute.
const REPOSITORY_FILES: &str = "https://github.com/workandthrive-ai/gnomon-ai/blob/main/";

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(path: &str) -> String {
    std::fs::read_to_string(repo().join(path)).unwrap_or_else(|e| panic!("read {path}: {e}"))
}

/// The guide with each run of whitespace made one space, so a phrase may
/// wrap across lines.
fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn assert_states(path: &str, text: &str, phrase: &str) {
    assert!(
        flat(text).contains(phrase),
        "{path} should say {phrase:?}: change the text or the code so they agree"
    );
}

/// Every Markdown link target in `text`: the part in parentheses after `](`.
fn links(text: &str) -> Vec<String> {
    text.split("](")
        .skip(1)
        .filter_map(|rest| rest.split(')').next())
        .map(|target| target.split_whitespace().next().unwrap_or("").to_owned())
        .collect()
}

#[test]
fn the_guide_states_the_queue_defaults_the_code_has() {
    let guide = read(GUIDE);
    let pipeline = PipelineConfig::default();
    let grace = pipeline.queue_grace().as_secs();
    // The server keeps the core's default, and a binding has its own.
    assert_states(
        GUIDE,
        &guide,
        &format!("In the server, `queue_grace` defaults to {grace} seconds"),
    );
    assert_states(
        GUIDE,
        &guide,
        &format!(
            "In a binding, `queue_grace` defaults to {}, so `run_queue` returns by its deadline",
            pipeline.binding().queue_grace().as_secs()
        ),
    );
    assert_states(
        GUIDE,
        &guide,
        &format!(
            "`deadline_ms` defaults to {DEFAULT_RUN_QUEUE_DEADLINE_MS} and may be at most {MAX_RUN_QUEUE_DEADLINE_MS}"
        ),
    );
    // A run_queue call on the server with the default deadline can last its
    // deadline plus the grace.
    let longest = DEFAULT_RUN_QUEUE_DEADLINE_MS / 1000 + grace;
    assert_states(
        GUIDE,
        &guide,
        &format!("can last up to about {longest} seconds"),
    );
    assert_states(
        GUIDE,
        &guide,
        &format!(
            "`stage_deadline` defaults to {} seconds and `lease_margin` to {}",
            pipeline.stage_deadline, pipeline.lease_margin
        ),
    );
}

#[test]
fn the_guide_states_the_request_timeout_the_code_has() {
    let guide = read(GUIDE);
    let models = ModelsConfig::default();
    assert_states(
        GUIDE,
        &guide,
        &format!(
            "`[models] request_timeout_seconds`, which defaults to {}",
            models.request_timeout_seconds
        ),
    );
}

#[test]
fn the_guide_states_the_pool_defaults_the_code_has() {
    let guide = read(GUIDE);
    let pool = PoolConfig::default();
    assert_states(
        GUIDE,
        &guide,
        &format!("at most {BINDING_MAX_CONNECTIONS} connections in a binding"),
    );
    assert_states(
        GUIDE,
        &guide,
        &format!("`idle_timeout` defaults to {} seconds", pool.idle_timeout),
    );
    assert_states(
        GUIDE,
        &guide,
        &format!("`wait_timeout` defaults to {} seconds", pool.wait_timeout),
    );
    assert_states(
        GUIDE,
        &guide,
        &format!(
            "`connect_timeout` defaults to {} seconds",
            pool.connect_timeout
        ),
    );
    for (key, seconds) in [
        ("statement_timeout", pool.statement_timeout),
        (
            "idle_in_transaction_timeout",
            pool.idle_in_transaction_timeout,
        ),
        ("connection_check_interval", pool.connection_check_interval),
    ] {
        assert_states(
            GUIDE,
            &guide,
            &format!("`{key}` defaults to {seconds} seconds"),
        );
    }
    // The long one has no limit by default, and the guide says so.
    assert_eq!(pool.long_statement_timeout, 0);
    assert_states(
        GUIDE,
        &guide,
        &format!(
            "`long_statement_timeout` defaults to {}, which is no limit",
            pool.long_statement_timeout
        ),
    );
}

#[test]
fn the_guide_links_lead_to_files_in_the_repository() {
    let guide = read(GUIDE);
    let base = repo().join("docs");
    for target in links(&guide) {
        if target.starts_with("http") || target.starts_with('#') {
            continue;
        }
        let file = target.split('#').next().unwrap();
        assert!(
            base.join(file).exists(),
            "{GUIDE} links to {target}, which does not exist"
        );
    }
}

#[test]
fn the_package_readme_links_to_the_repository_with_absolute_urls() {
    let text = read(NODE_README);
    let targets = links(&text);
    assert!(
        targets
            .iter()
            .any(|t| t == &format!("{REPOSITORY_FILES}{GUIDE}")),
        "{NODE_README} links to the consumer guide"
    );
    for target in targets {
        assert!(
            target.starts_with("https://"),
            "{NODE_README} links to {target}, which npm cannot follow"
        );
        if let Some(file) = target.strip_prefix(REPOSITORY_FILES) {
            let file = file.split('#').next().unwrap();
            assert!(
                repo().join(file).exists(),
                "{NODE_README} links to {file}, which does not exist"
            );
        }
    }
}

#[test]
fn the_package_names_its_readme_so_npm_shows_it() {
    let package: serde_json::Value =
        serde_json::from_str(&read("crates/gnomon-node/package.json")).unwrap();
    let files = package["files"]
        .as_array()
        .expect("package.json lists its files");
    assert!(
        files.iter().any(|f| f == "README.md"),
        "package.json lists README.md in files"
    );
}
