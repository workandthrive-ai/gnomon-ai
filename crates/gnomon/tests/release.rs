//! What every release artifact shares (#69): one version number across the
//! crates, the wheel, the npm packages, the HTTP clients and the server
//! binary, and the range of `gnomon.schema_version` the release accepts. No
//! database is needed.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use gnomon::migrations::{ACCEPTED_SCHEMA_VERSIONS, MIGRATIONS, SCHEMA_VERSION};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(path: &str) -> String {
    std::fs::read_to_string(repo().join(path)).unwrap_or_else(|e| panic!("read {path}: {e}"))
}

#[test]
fn every_crate_takes_the_workspace_version() {
    let workspace = read("Cargo.toml");
    assert!(
        workspace.contains(&format!("version = \"{}\"", gnomon::VERSION)),
        "the workspace sets the version"
    );
    for dir in std::fs::read_dir(repo().join("crates")).unwrap() {
        let manifest = dir.unwrap().path().join("Cargo.toml");
        let text = std::fs::read_to_string(&manifest).unwrap();
        assert!(
            text.contains("\nversion.workspace = true\n"),
            "{} sets its own version",
            manifest.display()
        );
    }
}

#[test]
fn the_wheel_takes_the_crate_version() {
    // maturin reads the version from Cargo.toml when pyproject.toml lists it
    // as dynamic.
    let pyproject = read("crates/gnomon-python/pyproject.toml");
    assert!(pyproject.contains("dynamic = [\"version\"]"), "{pyproject}");
    assert!(
        !pyproject.lines().any(|l| l.starts_with("version")),
        "pyproject.toml sets its own version"
    );
}

/// The Node package writes the version in its manifest, its lockfile and
/// native.js, where napi-rs writes it into the check of each platform package.
/// scripts/test-node.sh fails when native.js differs from a fresh build.
/// Mutation: change the version in any one.
#[test]
fn the_npm_package_has_the_crate_version() {
    let json = |file: &str| -> serde_json::Value { serde_json::from_str(&read(file)).unwrap() };
    // `napi create-npm-dirs` copies it into each platform package.
    let package = json("crates/gnomon-node/package.json");
    assert_eq!(package["version"], gnomon::VERSION, "package.json");
    let lock = json("crates/gnomon-node/package-lock.json");
    assert_eq!(lock["version"], gnomon::VERSION, "package-lock.json");
    assert_eq!(
        lock["packages"][""]["version"],
        gnomon::VERSION,
        "package-lock.json's root package"
    );

    let native = read("crates/gnomon-node/native.js");
    let mut checks = 0;
    for line in native.lines() {
        let expected = if line.contains("bindingPackageVersion !== ") {
            format!("bindingPackageVersion !== '{}'", gnomon::VERSION)
        } else if line.contains("package version mismatch") {
            format!("expected {} but got", gnomon::VERSION)
        } else {
            continue;
        };
        checks += 1;
        assert!(line.contains(&expected), "native.js: {line}");
    }
    assert!(checks > 0, "native.js checks no version");
}

/// The two HTTP clients release under gnomon's version number (ADR-0041). Each
/// writes it in its manifest, its lockfile and a generated constant, which is
/// generated from the OpenAPI document. Mutation: change the version in any one.
#[test]
fn both_http_clients_have_the_crate_version() {
    let json = |file: &str| -> serde_json::Value { serde_json::from_str(&read(file)).unwrap() };
    let package = json("clients/typescript/package.json");
    assert_eq!(package["version"], gnomon::VERSION, "package.json");
    let lock = json("clients/typescript/package-lock.json");
    assert_eq!(lock["version"], gnomon::VERSION, "package-lock.json");
    assert_eq!(
        lock["packages"][""]["version"],
        gnomon::VERSION,
        "package-lock.json's root package"
    );
    let document = json("crates/gnomon-server/openapi.json");
    assert_eq!(document["info"]["version"], gnomon::VERSION, "openapi.json");

    let pyproject: toml::Table = read("clients/python/pyproject.toml").parse().unwrap();
    assert_eq!(
        pyproject["project"]["version"].as_str(),
        Some(gnomon::VERSION),
        "pyproject.toml"
    );
    let lock: toml::Table = read("clients/python/uv.lock").parse().unwrap();
    let locked = lock["package"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"].as_str() == Some("gnomon-ai-client"))
        .expect("uv.lock lists the client");
    assert_eq!(
        locked["version"].as_str(),
        Some(python_version(gnomon::VERSION).as_str()),
        "uv.lock"
    );

    for (file, line) in [
        (
            "clients/typescript/src/methods.ts",
            format!("export const version = '{}'", gnomon::VERSION),
        ),
        (
            "clients/python/src/gnomon_client/methods.py",
            format!("VERSION = \"{}\"", gnomon::VERSION),
        ),
    ] {
        assert!(
            read(file).lines().any(|l| l == line),
            "{file} lacks `{line}`"
        );
    }
}

/// A version as Python writes it, and as uv.lock holds it: `0.2.0-rc.1` is
/// `0.2.0rc1`, and so is `0.2.0-rc1`.
fn python_version(version: &str) -> String {
    let Some((release, pre)) = version.split_once('-') else {
        return version.to_string();
    };
    let pre = pre.replace("alpha", "a").replace("beta", "b");
    format!("{release}{}", pre.replace('.', ""))
}

#[test]
fn the_accepted_schema_versions_end_at_the_last_migration_file() {
    assert_eq!(*ACCEPTED_SCHEMA_VERSIONS.end(), SCHEMA_VERSION);
    assert!(ACCEPTED_SCHEMA_VERSIONS.start() <= ACCEPTED_SCHEMA_VERSIONS.end());
    assert!(
        MIGRATIONS
            .iter()
            .any(|m| m.version == *ACCEPTED_SCHEMA_VERSIONS.start())
    );
}

// Apache-2.0 asks that every copy carry the licence text, and the licences of
// the crates compiled in ask for their notices, so each artifact ships the
// root LICENSE, and THIRD-PARTY-NOTICES where it compiles crates in
// (docs/releasing.md). The binding's wheel takes
// them from copies beside pyproject.toml, since maturin includes only licence
// files in the project's directory. scripts/notices/generate.sh --check, in
// the lint job, keeps THIRD-PARTY-NOTICES in step with Cargo.lock.
// scripts/pack-npm.sh, scripts/smoke/image.sh and scripts/smoke/run.sh check
// the built npm tarballs, image and wheel, and scripts/smoke/clients.sh the
// HTTP clients' packages.

/// The files an artifact with compiled code ships beside it.
const SHIPPED: [&str; 2] = ["LICENSE", "THIRD-PARTY-NOTICES"];

#[test]
fn the_root_licence_names_its_holder_and_is_the_apache_2_text() {
    let licence = read("LICENSE");
    for line in [
        "Copyright 2026 Matt Gordon",
        "Apache License",
        "Version 2.0, January 2004",
        "END OF TERMS AND CONDITIONS",
    ] {
        assert!(licence.contains(line), "LICENSE lacks {line:?}");
    }
}

#[test]
fn the_wheel_ships_the_root_licence_and_notices() {
    for file in SHIPPED {
        assert_eq!(
            read(&format!("crates/gnomon-python/{file}")),
            read(file),
            "crates/gnomon-python/{file} differs from the root {file}"
        );
    }
}

/// The HTTP clients compile no Rust crate in and hold no Leiden code, so they
/// ship LICENSE and no notices. Each holds a copy of it beside its manifest:
/// npm adds that file to a package by itself, and the wheel takes the files
/// pyproject.toml names. Mutations: change a copy, or drop `license-files`.
#[test]
fn both_http_clients_ship_the_root_licence() {
    for client in ["clients/typescript", "clients/python"] {
        assert_eq!(
            read(&format!("{client}/LICENSE")),
            read("LICENSE"),
            "{client}/LICENSE differs from the root LICENSE"
        );
    }
    let pyproject: toml::Table = read("clients/python/pyproject.toml").parse().unwrap();
    assert_eq!(
        pyproject["project"]["license-files"],
        toml::Value::from(vec!["LICENSE"])
    );
}

#[test]
fn every_image_build_context_holds_the_licence_and_notices() {
    for workflow in [
        ".github/workflows/packages.yml",
        ".github/workflows/release.yml",
    ] {
        let commands = commands(&read(workflow));
        let contexts = commands.iter().filter(|c| *c == "mkdir context").count();
        assert!(contexts > 0, "{workflow} lays out no build context");
        for file in SHIPPED {
            let copy = format!("cp {file} context/{file}");
            assert_eq!(
                commands.iter().filter(|c| **c == copy).count(),
                contexts,
                "{workflow} lays out a build context without {file}"
            );
        }
    }
}

#[test]
fn the_github_release_attaches_the_licence_and_notices_under_its_checksums() {
    let commands = commands(&read(".github/workflows/release.yml"));
    let sums = commands
        .iter()
        .find(|c| c.contains("> SHA256SUMS"))
        .expect("release.yml writes SHA256SUMS");
    let create = commands
        .iter()
        .find(|c| c.starts_with("gh release create"))
        .expect("release.yml creates the release");
    for file in SHIPPED {
        assert!(
            sums.split_whitespace().any(|w| w == file),
            "SHA256SUMS leaves out {file}: {sums}"
        );
        let asset = format!("server/{file}");
        assert!(
            create.split_whitespace().any(|w| w == asset),
            "the release leaves out {file}: {create}"
        );
    }
}

// A migration file that a v* tag released never changes (ADR-0006, #272).
// scripts/check-migration-freeze.sh enforces it from every v* tag the commit
// descends from, and passes when it finds none, so the lint job's
// checkout must fetch the tags and the history down to them: a shallow clone
// would pass by seeing no tag.

#[test]
fn the_lint_job_refuses_a_change_to_a_released_migration_file() {
    let lint = job(&read(".github/workflows/ci.yml"), "lint");
    let commands = commands(&lint);
    for command in [
        "run: python3 scripts/test_migration_freeze.py",
        "run: scripts/check-migration-freeze.sh",
    ] {
        assert!(
            commands.iter().any(|c| c == command),
            "the lint job does not {command}"
        );
    }
}

#[test]
fn the_lint_job_checks_out_the_tags_and_their_history() {
    let lint = job(&read(".github/workflows/ci.yml"), "lint");
    let lines: Vec<&str> = lint.lines().map(str::trim).collect();
    let checkout = step(&lines, "uses: actions/checkout@");
    for option in ["fetch-depth: 0", "fetch-tags: true"] {
        assert!(
            checkout.contains(&option),
            "the lint job's checkout lacks {option}: {checkout:?}"
        );
    }
}

/// No run caches the build or its dependencies (ADR-0020). jdx/mise-action
/// caches its tools unless told not to. Mutations: give any workflow an
/// actions/cache step, or drop `cache: false` from any mise-action step.
#[test]
fn no_workflow_restores_or_saves_a_cache() {
    for entry in std::fs::read_dir(repo().join(".github/workflows")).unwrap() {
        let path = entry.unwrap().path();
        let workflow = std::fs::read_to_string(&path).unwrap();
        for command in commands(&workflow) {
            assert!(
                !command.contains("uses: actions/cache"),
                "{} caches: {command}",
                path.display()
            );
        }
        let lines: Vec<&str> = workflow.lines().map(str::trim).collect();
        for (at, line) in lines.iter().enumerate() {
            if !line
                .trim_start_matches("- ")
                .starts_with("uses: jdx/mise-action@")
            {
                continue;
            }
            let first = lines[..=at]
                .iter()
                .rposition(|l| l.starts_with("- "))
                .unwrap_or(at);
            let rest = lines[first + 1..]
                .iter()
                .take_while(|l| !l.starts_with("- "));
            let step: Vec<&str> = std::iter::once(lines[first]).chain(rest.copied()).collect();
            assert!(
                step.contains(&"cache: false"),
                "{}'s mise-action step caches: {step:?}",
                path.display()
            );
        }
    }
}

/// mise.toml is where a tool version is chosen (ADR-0020). These files cannot
/// read it and state a version again. Mutations: change the version in any one.
#[test]
fn every_copy_of_a_tool_version_matches_mise_toml() {
    let mise: toml::Table = read("mise.toml").parse().expect("mise.toml is TOML");
    let tool = |name: &str| &mise["tools"][name];
    let pin = |name: &str| tool(name).as_str().expect(name).to_string();
    let supabase = pin("supabase");
    for (file, line) in [
        (
            "crates/gnomon/tests/support/mod.rs",
            format!("pub const SUPABASE_CLI: &str = \"supabase@{supabase}\";"),
        ),
        (
            "crates/gnomon/tests/support/supabase/run-lane-3.sh",
            format!("cli=(npx --yes supabase@{supabase})"),
        ),
        (
            "crates/gnomon/tests/support/pooler/run-lane-4.sh",
            format!("cli=(npx --yes supabase@{supabase})"),
        ),
    ] {
        assert!(
            read(file).lines().any(|l| l.trim() == line),
            "{file} lacks `{line}`, the version mise.toml pins"
        );
    }

    // The npm publishing jobs check out no repository, so they cannot read
    // mise.toml. They publish with the npm that this Node brings.
    let release = read(".github/workflows/release.yml");
    let nodes: Vec<&str> = release
        .lines()
        .filter_map(|l| l.trim().strip_prefix("node-version: "))
        .collect();
    let node = format!("\"{}\"", pin("node"));
    assert_eq!(nodes, [node.as_str(), node.as_str()], "release.yml's Node");
}

/// A script that is deleted leaves with every task and step that runs it. CI
/// runs only some of the mise tasks, so nothing else fails on a stale one.
/// Mutations: name a script that is not there in mise.toml or a workflow.
#[test]
fn the_tasks_and_workflows_name_only_scripts_that_exist() {
    let mut files = vec![repo().join("mise.toml")];
    for entry in std::fs::read_dir(repo().join(".github/workflows")).unwrap() {
        files.push(entry.unwrap().path());
    }
    let mut missing = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        let words = text.split(|c: char| c.is_whitespace() || "\"'`(),;".contains(c));
        for script in words
            .map(|w| w.trim_end_matches(['.', ':']))
            .filter(|w| w.starts_with("scripts/") && !w.contains('*'))
        {
            if !repo().join(script).exists() {
                missing.push(format!("{} names {script}", file.display()));
            }
        }
    }
    assert!(missing.is_empty(), "{missing:#?}");
}

/// Each workflow names the mise it installs with, which mise.toml cannot choose.
/// Mutations: change MISE_VERSION in one workflow.
#[test]
fn the_workflows_install_with_one_mise_version() {
    let version = |file: &str| {
        read(file)
            .lines()
            .find_map(|l| l.trim().strip_prefix("MISE_VERSION: "))
            .unwrap_or_else(|| panic!("{file} sets no MISE_VERSION"))
            .to_string()
    };
    let ci = version(".github/workflows/ci.yml");
    assert_eq!(version(".github/workflows/packages.yml"), ci);
    assert_eq!(version(".github/workflows/advisories.yml"), ci);
}

/// The oldest Python and Node the packages support are declared in their
/// manifests, and the tests that run on them state them again. Mutations:
/// change the floor in any one.
#[test]
fn the_tests_of_the_oldest_supported_runtimes_name_the_manifests_floors() {
    let floor = |file: &str, prefix: &str| {
        read(file)
            .lines()
            .find_map(|l| l.trim().strip_prefix(prefix))
            .and_then(|rest| rest.split('"').next())
            .unwrap_or_else(|| panic!("{file} declares no floor"))
            .to_string()
    };
    let python = floor(
        "crates/gnomon-python/pyproject.toml",
        "requires-python = \">=",
    );
    let node = floor("crates/gnomon-node/package.json", "\"node\": \">=");
    let node_major = node.split('.').next().unwrap();
    // The HTTP clients support what the bindings do (ADR-0041).
    assert_eq!(
        floor("clients/python/pyproject.toml", "requires-python = \">="),
        python
    );
    assert_eq!(
        floor("clients/typescript/package.json", "\"node\": \">="),
        node
    );
    for (file, text) in [
        (
            ".github/workflows/packages.yml",
            format!("nodejs{node_major} nodejs{node_major}-npm "),
        ),
        ("mise.toml", format!("UV_PYTHON = \"{python}\"")),
        (
            ".github/workflows/ci.yml",
            format!("UV_PYTHON: \"{python}\""),
        ),
        (
            ".github/workflows/packages.yml",
            format!("SMOKE_PYTHON_VERSION: \"{python}\""),
        ),
        ("scripts/test-python.sh", format!("--python {python} ")),
        ("mise.toml", format!("tools = {{ node = \"{node}\" }}")),
        (
            ".github/workflows/packages.yml",
            format!("mise exec node@{node} -- "),
        ),
    ] {
        assert!(read(file).contains(&text), "{file} lacks `{text}`");
    }
}

/// The targets the two bindings are released for (ADR-0016, ADR-0040). Each is
/// built as a wheel and as an npm platform package, and its crates' licences are
/// in THIRD-PARTY-NOTICES. Mutations: drop a target from package.json, the
/// wheels matrix or scripts/notices/about.toml.
#[test]
fn both_bindings_are_released_for_the_same_targets_apple_silicon_included() {
    let targets = [
        ("x86_64-unknown-linux-gnu", "linux-x64-gnu"),
        ("aarch64-unknown-linux-gnu", "linux-arm64-gnu"),
        ("x86_64-unknown-linux-musl", "linux-x64-musl"),
        ("aarch64-unknown-linux-musl", "linux-arm64-musl"),
        ("aarch64-apple-darwin", "darwin-arm64"),
    ];
    let expected: BTreeSet<&str> = targets.iter().map(|(t, _)| *t).collect();

    let package: serde_json::Value =
        serde_json::from_str(&read("crates/gnomon-node/package.json")).unwrap();
    let npm: BTreeSet<&str> = package["napi"]["targets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t.as_str().unwrap())
        .collect();
    assert_eq!(npm, expected, "package.json's napi targets");

    let about: toml::Table = read("scripts/notices/about.toml").parse().unwrap();
    let noticed: BTreeSet<&str> = about["targets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t.as_str().unwrap())
        .collect();
    assert_eq!(
        noticed, expected,
        "the targets of scripts/notices/about.toml"
    );

    let packages = read(".github/workflows/packages.yml");
    let wheels = job(&packages, "wheels");
    let wheels = matrix_values(&wheels, "target");
    assert_eq!(wheels, expected, "the wheels matrix");
    let addons = job(&packages, "node-addons");
    let addons = matrix_values(&addons, "platform");
    let platforms = targets.iter().map(|(_, p)| *p).collect();
    assert_eq!(addons, platforms, "the node-addons matrix");
}

/// Apple silicon runners cannot run Docker, so the macOS smoke job installs
/// Postgres and pgvector with Homebrew, then runs the Linux jobs' smoke test on
/// the wheel and the npm packages (ADR-0041). The server binary is Linux only
/// (ADR-0016). Mutations: drop the job's install, database or smoke step, or
/// its SMOKE_PARTS.
#[test]
fn the_macos_smoke_job_runs_the_smoke_test_against_homebrews_postgres() {
    let smoke = job(&read(".github/workflows/packages.yml"), "smoke-macos");
    let commands = commands(&smoke);
    for line in [
        "runs-on: macos-26",
        "needs: [version, sums]",
        "SMOKE_PARTS: python node",
        "run: brew install --quiet postgresql@18 pgvector",
    ] {
        assert!(
            commands.iter().any(|c| c == line),
            "smoke-macos lacks `{line}`"
        );
    }
    for part in [
        "scripts/smoke/database.sh start",
        "scripts/smoke/run.sh dist ",
    ] {
        assert!(
            commands.iter().any(|c| c.contains(part)),
            "smoke-macos does not run {part}"
        );
    }
}

/// A smoke test with no database URL loads an artifact and does not call
/// run_queue, so each job passes on the URL that database.sh printed, and a
/// database that does not start fails its step. `echo "url=$(...)"` would hide
/// that failure. Mutations: drop `"$URL"` or the URL variable from a smoke
/// step, or start a database inside an `echo`.
#[test]
fn every_smoke_job_calls_run_queue_on_the_database_it_started() {
    let packages = read(".github/workflows/packages.yml");
    for line in commands(&packages) {
        if line.contains("scripts/smoke/database.sh start") {
            assert_eq!(line, "url=$(scripts/smoke/database.sh start)");
        }
    }
    for (name, tests) in [("smoke-linux", 2), ("smoke-macos", 1)] {
        let commands = commands(&job(&packages, name));
        let count = |found: &dyn Fn(&str) -> bool| commands.iter().filter(|c| found(c)).count();
        let runs = |c: &str| c.contains("scripts/smoke/run.sh dist ");
        assert_eq!(count(&runs), tests, "{name}'s smoke tests");
        assert_eq!(
            count(&|c| runs(c) && c.ends_with("\"$VERSION\" \"$URL\"")),
            tests,
            "a smoke test in {name} is given no database"
        );
        assert_eq!(
            count(&|c| c == "URL: ${{ steps.db.outputs.url }}"),
            tests,
            "a smoke test in {name} takes its URL from elsewhere"
        );
        assert_eq!(
            count(&|c| c == "echo \"url=$url\" >> \"$GITHUB_OUTPUT\""),
            1,
            "{name} does not hand on the database's URL"
        );
    }
}

/// An empty URL is a database that did not start, not a request to skip
/// run_queue. Mutation: drop the check from scripts/smoke/run.sh.
#[test]
fn the_smoke_test_refuses_an_empty_database_url() {
    let run = std::process::Command::new("bash")
        .current_dir(repo())
        .args(["scripts/smoke/run.sh", "scripts/smoke", "0.0.0", ""])
        .env("SMOKE_PARTS", "none")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert_eq!(run.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("the database URL is empty"), "{stderr}");
}

/// release.yml names no platform: it publishes every wheel and every npm
/// tarball that packages.yml uploads, once all of its jobs pass. Mutations:
/// narrow the `wheel-*` pattern, the tarball glob or an artifact's name.
#[test]
fn the_release_publishes_every_wheel_and_npm_package_that_was_built() {
    let packages = read(".github/workflows/packages.yml");
    let release = read(".github/workflows/release.yml");
    for (workflow, name, lines) in [
        (
            &packages,
            "wheels",
            ["name: wheel-${{ matrix.name }}", "path: dist/*.whl"],
        ),
        (&packages, "npm", ["name: npm", "path: npm/*.tgz"]),
        (
            &release,
            "pypi",
            ["needs: [tag, packages]", "pattern: wheel-*"],
        ),
        (
            &release,
            "npm",
            ["needs: [tag, packages]", "for tarball in ./npm/*.tgz; do"],
        ),
    ] {
        let commands = commands(&job(workflow, name));
        for line in lines {
            assert!(
                commands.iter().any(|c| c == line),
                "the {name} job lacks `{line}`"
            );
        }
    }
}

/// packages.yml packs both HTTP clients, then a second job installs what was
/// uploaded, on the oldest Node and Python they support, and a pull request
/// that changes a client runs both (ADR-0041). The install takes the wheel's
/// dependencies from PyPI and imports them, so it runs where it cannot change
/// what the release publishes. Mutations: drop the pack or the smoke step, run
/// the smoke test in the job that uploads, or drop `clients/**` from the paths.
#[test]
fn packages_builds_and_installs_both_http_clients() {
    let packages = read(".github/workflows/packages.yml");
    let build = commands(&job(&packages, "clients"));
    assert!(
        build
            .iter()
            .any(|c| c.ends_with("run: scripts/pack-clients.sh dist")),
        "{build:?}"
    );
    assert!(
        !build.iter().any(|c| c.contains("scripts/smoke/")),
        "the job that uploads the clients also installs them: {build:?}"
    );
    let smoke = commands(&job(&packages, "smoke-clients"));
    for line in [
        "needs: [version, sums]",
        "name: client-npm",
        "path: dist/npm",
        "name: client-wheel",
        "path: dist/wheels",
    ] {
        assert!(
            smoke.iter().any(|c| c == line),
            "smoke-clients lacks `{line}`"
        );
    }
    assert!(
        smoke.iter().any(|c| {
            c.starts_with("mise exec node@24.0.0 -- env SMOKE_PYTHON=")
                && c.ends_with("scripts/smoke/clients.sh dist \"$VERSION\"")
        }),
        "{smoke:?}"
    );
    let paths = commands(&packages);
    for path in ["- clients/**", "- scripts/pack-clients.sh"] {
        assert!(paths.iter().any(|c| c == path), "paths lack `{path}`");
    }
}

/// Each registry takes the clients from a job of its own, so a failure there is
/// re-run without publishing the bindings again. PyPI holds one pending
/// publisher for a given repository, workflow and environment, so
/// gnomon-ai-client publishes from another environment than gnomon-ai. The
/// clients' artifacts are named so that no job of the bindings takes them.
/// Mutations: give pypi-client the `pypi` environment, name the client wheel
/// `wheel-client`, or drop a client job from github-release's needs.
#[test]
fn the_release_publishes_both_http_clients() {
    let packages = read(".github/workflows/packages.yml");
    let release = read(".github/workflows/release.yml");
    let has = |workflow: &str, name: &str, lines: &[&str]| {
        let commands = commands(&job(workflow, name));
        for line in lines {
            assert!(
                commands.iter().any(|c| c == line),
                "the {name} job lacks `{line}`"
            );
        }
    };
    has(
        &packages,
        "clients",
        &[
            "name: client-npm",
            "path: dist/npm/*.tgz",
            "name: client-wheel",
            "path: dist/wheels/*.whl",
        ],
    );
    has(
        &release,
        "pypi-client",
        &[
            "needs: [tag, packages]",
            "name: pypi-client",
            "id-token: write",
            "name: client-wheel",
            "packages-dir: client-wheel",
        ],
    );
    has(
        &release,
        "npm-client",
        &[
            "needs: [tag, packages]",
            "name: npm",
            "id-token: write",
            "name: client-npm",
            "npm publish --provenance --access public --tag \"$tag\" \"./client-npm/gnomon-ai-client-$VERSION.tgz\"",
        ],
    );
    has(&release, "pypi", &["name: pypi"]);
    has(
        &release,
        "github-release",
        &["needs: [tag, packages, pypi, pypi-client, npm, npm-client, image]"],
    );
}

/// A job that may publish installs nothing from a package registry, so no
/// package there can use its rights. npm comes with the pinned Node. Mutation:
/// add `npm install -g npm` to a publishing job.
#[test]
fn no_publishing_job_installs_from_a_registry() {
    let release = read(".github/workflows/release.yml");
    let publishing = publishing_jobs(&release);
    assert_eq!(
        publishing,
        [
            "pypi",
            "pypi-client",
            "npm",
            "npm-client",
            "image",
            "github-release"
        ]
    );
    for name in publishing {
        for command in commands(&job(&release, name)) {
            let words: Vec<&str> = command.split_whitespace().collect();
            for word in [
                "install", "i", "ci", "add", "exec", "npx", "pip", "pipx", "uv", "uvx",
            ] {
                assert!(
                    !words.contains(&word),
                    "the {name} job installs code: {command}"
                );
            }
        }
    }
}

/// Any job of a run can upload an artifact or replace one, and the smoke tests
/// run code that no lockfile pins. So the `sums` job writes down the SHA-256 of
/// each file once the builds are done, every later job waits for it, and each
/// publishing job compares what it downloaded with that list. A job's output,
/// unlike an artifact, cannot be changed by another job. Mutations: drop the
/// check from a publishing job, move it after the upload, or let a smoke job
/// start without `sums`.
#[test]
fn the_release_publishes_only_the_files_that_were_built() {
    let packages = read(".github/workflows/packages.yml");
    let sums = commands(&job(&packages, "sums"));
    for line in [
        "needs: [wheels, npm, clients, server]",
        "sha256sums: ${{ steps.sums.outputs.sha256sums }}",
        "sha256sum wheels/* npm/* client-wheel/* client-npm/* server/* > sums",
    ] {
        assert!(sums.iter().any(|c| c == line), "sums lacks `{line}`");
    }
    assert!(
        commands(&packages)
            .iter()
            .any(|c| c == "value: ${{ jobs.sums.outputs.sha256sums }}"),
        "packages.yml does not hand on the sums"
    );
    let builds = [
        "version",
        "wheels",
        "node-addons",
        "npm",
        "clients",
        "server",
        "sums",
    ];
    for name in jobs(&packages) {
        if !builds.contains(&name) {
            assert!(
                commands(&job(&packages, name))
                    .iter()
                    .any(|c| c == "needs: [version, sums]"),
                "the {name} job may start before the sums are taken"
            );
        }
    }

    let release = read(".github/workflows/release.yml");
    for (name, dir, publish) in [
        ("pypi", "wheels", "uses: pypa/gh-action-pypi-publish@"),
        (
            "pypi-client",
            "client-wheel",
            "uses: pypa/gh-action-pypi-publish@",
        ),
        ("npm", "npm", "npm publish "),
        ("npm-client", "client-npm", "npm publish "),
        ("image", "server", "mkdir context"),
        ("github-release", "server", "chmod +x server/"),
    ] {
        let commands = commands(&job(&release, name));
        assert!(
            commands
                .iter()
                .any(|c| c.starts_with("needs: [tag, packages")),
            "the {name} job cannot read the output of packages"
        );
        let at = |start: &str| {
            commands
                .iter()
                .position(|c| c.trim_start_matches("- ").starts_with(start))
                .unwrap_or_else(|| panic!("the {name} job lacks `{start}`"))
        };
        assert!(
            commands.iter().any(|c| *c == format!("path: {dir}")),
            "the {name} job downloads to another directory than {dir}"
        );
        assert!(
            commands
                .iter()
                .any(|c| c == "SHA256SUMS: ${{ needs.packages.outputs.sha256sums }}"),
            "the {name} job takes its sums from elsewhere"
        );
        // GitHub runs `shell: bash` with pipefail, and the default without it.
        let check = [
            "shell: bash".to_string(),
            "run: |".to_string(),
            "shopt -s dotglob".to_string(),
            format!("grep '  {dir}/' <<<\"$SHA256SUMS\" > built"),
            format!("sha256sum {dir}/* | diff built -"),
        ];
        let first = at("name: Check that these are the files");
        assert_eq!(
            commands[first + 1..=check.len() + first],
            check,
            "the {name} job's check"
        );
        assert!(at("uses: actions/download-artifact@") < first, "{name}");
        assert!(
            first < at(publish),
            "the {name} job publishes before it checks"
        );
    }
}

/// The check above, run as GitHub runs it: it passes on the files that were
/// built, and fails on a changed file, an added one, a missing one and an empty
/// list. It fails on a directory too, which `npm publish` would take as a
/// package and whose scripts it would run, and on a hidden file. Mutation: drop
/// `diff`, `grep`, `dotglob` or `shell: bash` from the check.
#[test]
fn the_check_of_the_sums_refuses_any_other_set_of_files() {
    let release = read(".github/workflows/release.yml");
    let check = commands(&job(&release, "npm"));
    let at = check
        .iter()
        .position(|c| c.starts_with("- name: Check that these are the files"))
        .expect("the npm job checks the sums");
    let step: Vec<&str> = check[at + 1..]
        .iter()
        .map(String::as_str)
        .take_while(|c| *c != "env:")
        .collect();
    // What GitHub runs a step with, by its `shell`.
    let options: &[&str] = if step.contains(&"shell: bash") {
        &["--noprofile", "--norc", "-eo", "pipefail"]
    } else {
        &["-e"]
    };
    let run = step.iter().position(|c| *c == "run: |").unwrap();
    let script = step[run + 1..].join("\n");
    let dir = std::env::temp_dir().join(format!("gnomon-sums-{}", std::process::id()));
    let passes = |files: &[(&str, &str)], sums: &str| {
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("npm")).unwrap();
        for (name, text) in files {
            let file = dir.join("npm").join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        let run = std::process::Command::new("bash")
            .args(options)
            .args(["-c", &script])
            .current_dir(&dir)
            .env("SHA256SUMS", sums)
            .output()
            .unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        run.status.success()
    };
    // The SHA-256 of "a" and "b", with a line of another artifact.
    let sums = "\
ca978112ca1bbdcafac231b39a23dc4da786eff8147c4e72b9807785afee48bb  npm/a.tgz
3e23e8160039594a33894f6564e1b1348bbd7a0088d42c4acb73eeaed59c009d  npm/b.tgz
3e23e8160039594a33894f6564e1b1348bbd7a0088d42c4acb73eeaed59c009d  client-npm/b.tgz";
    let built = [("a.tgz", "a"), ("b.tgz", "b")];
    assert!(passes(&built, sums), "the files that were built");
    assert!(!passes(&[("a.tgz", "a"), ("b.tgz", "x")], sums), "changed");
    assert!(
        !passes(&[built[0], built[1], ("c.tgz", "c")], sums),
        "added"
    );
    assert!(
        !passes(&[built[0], built[1], ("c.tgz/package.json", "{}")], sums),
        "a directory"
    );
    assert!(
        !passes(&[built[0], built[1], (".c.tgz", "c")], sums),
        "a hidden file"
    );
    assert!(!passes(&built[..1], sums), "missing");
    assert!(!passes(&built, ""), "no list");
    assert!(!passes(&[], ""), "nothing at all");
}

/// npm reads `npm/name.tgz` as the GitHub repository `name.tgz` of the owner
/// `npm`, and a path that starts with `./` as the file. The main package's path
/// is also what the loop over the others skips, so both are written one way.
/// Mutation: drop a `./` from a tarball path in release.yml.
#[test]
fn the_release_hands_npm_publish_each_tarball_as_a_file() {
    let release = read(".github/workflows/release.yml");
    let npm = commands(&job(&release, "npm"));
    for line in [
        "main=\"./npm/gnomon-ai-$VERSION.tgz\"",
        "for tarball in ./npm/*.tgz; do",
    ] {
        assert!(npm.iter().any(|c| c == line), "the npm job lacks `{line}`");
    }
    for command in commands(&release) {
        if command.starts_with("npm publish ") {
            let spec = command.split_whitespace().last().unwrap().trim_matches('"');
            assert!(
                spec == "$tarball" || spec == "$main" || spec.starts_with("./"),
                "npm would not read {spec} as a file: {command}"
            );
        }
    }
}

/// The values a job's `matrix.include` rows, each written on one line, give
/// `key`.
fn matrix_values<'a>(job: &'a str, key: &str) -> BTreeSet<&'a str> {
    let key = format!("{key}: ");
    job.lines()
        .filter_map(|l| l.trim().strip_prefix("- {"))
        .flat_map(|row| row.trim_end_matches('}').split(','))
        .filter_map(|field| field.trim().strip_prefix(&key))
        .collect()
}

/// The trimmed lines of the first step that has a line starting with `start`,
/// up to the next step.
fn step<'a>(lines: &[&'a str], start: &str) -> Vec<&'a str> {
    let at = lines
        .iter()
        .position(|l| l.trim_start_matches("- ").starts_with(start))
        .unwrap_or_else(|| panic!("no step has {start}"));
    let first = lines[..=at]
        .iter()
        .rposition(|l| l.starts_with("- "))
        .unwrap_or(at);
    let rest = lines[first + 1..]
        .iter()
        .copied()
        .take_while(|l| !l.starts_with("- "));
    std::iter::once(lines[first]).chain(rest).collect()
}

/// The names of a workflow's jobs, in order.
fn jobs(workflow: &str) -> Vec<&str> {
    workflow
        .lines()
        .skip_while(|l| *l != "jobs:")
        .filter_map(|l| l.strip_prefix("  ")?.strip_suffix(':'))
        .filter(|name| !name.starts_with([' ', '#']))
        .collect()
}

/// The jobs that hold a right to publish: a registry's OIDC token, or write
/// access to the repository or its container packages.
fn publishing_jobs(workflow: &str) -> Vec<&str> {
    jobs(workflow)
        .into_iter()
        .filter(|name| {
            commands(&job(workflow, name))
                .iter()
                .any(|c| c.ends_with(": write"))
        })
        .collect()
}

/// One job of a workflow: its key's line and every line indented under it.
fn job(workflow: &str, name: &str) -> String {
    let key = format!("  {name}:");
    let mut lines = workflow.lines().skip_while(|l| *l != key);
    let first = lines
        .next()
        .unwrap_or_else(|| panic!("the workflow has no job {name}"));
    let body = lines.take_while(|l| l.is_empty() || l.starts_with("   "));
    std::iter::once(first)
        .chain(body)
        .map(|l| format!("{l}\n"))
        .collect()
}

/// The shell commands of a workflow, one per entry: comment lines left out,
/// each line trimmed, and a line that ends in a backslash joined to the next.
fn commands(workflow: &str) -> Vec<String> {
    let mut commands = Vec::new();
    let mut pending = String::new();
    for line in workflow.lines().map(str::trim) {
        if line.starts_with('#') {
            continue;
        }
        match line.strip_suffix('\\') {
            Some(start) => pending.push_str(start),
            None => {
                pending.push_str(line);
                commands.push(std::mem::take(&mut pending));
            }
        }
    }
    commands
}
