# What CI runs

`.github/workflows/ci.yml` runs on each pull request, on each merge group of the merge queue
(`merge_group`), and on demand through `workflow_dispatch`. It does not run on pushes to `main`, and
it caches nothing: `crates/gnomon/tests/release.rs` fails when a workflow restores or saves a cache.
`.github/workflows/advisories.yml` runs weekly. ADR-0020 records why.

| Job | Runs |
|---|---|
| `test-pg17` | `cargo nextest run --workspace` on `pgvector/pgvector:pg17`, then `cargo nextest run -p gnomon-server --features otlp`, for the tests behind the feature that is off by default (#229) |
| `test-supabase` | The workspace run on `supabase/postgres` 17.x (`GNOMON_TEST_IMAGE=supabase`), without the `otlp` run |
| `test-python` | `scripts/test-python.sh` on `pgvector/pgvector:pg17`: the conformance cases and the pytest suite through the built wheel, on Python 3.12 |
| `test-node` | `mise run test:node` (`scripts/test-node.sh`) on `pgvector/pgvector:pg17`: the conformance cases and the `node:test` suite through the packed npm packages, on Node 24.0.0 |
| `test-clients` | `mise run test:client-typescript` (`scripts/test-ts-client.sh`) on Node 24.0.0, then `mise run test:client-python` (`scripts/test-py-client.sh`) on Python 3.12, both on `pgvector/pgvector:pg17`: each fails when its checked-in client differs from what the OpenAPI document generates, then checks its types and runs its tests against `gnomon serve` |
| `test-adapter-eve` | `mise run test:adapter-eve` (`scripts/test-eve-adapter.sh`) on Node 24.0.0 and `pgvector/pgvector:pg17`: builds `adapters/eve`, checks its types and lints its tests, then runs eve's real agent loop, on the eve version its lockfile records, with a scripted model against `gnomon serve` built from the same commit |
| `lint` | the migration freeze check `scripts/check-migration-freeze.sh` (ADR-0029), `cargo fmt --all --check`, `ruff check` and ESLint on the Node package's tests, which check only that a test expecting a failure says which one (`CODING_STANDARDS.md`), the release notes script's tests, the migration freeze check's tests, `cargo deny check bans licenses sources`, `scripts/notices/generate.sh --check`, which fails when `THIRD-PARTY-NOTICES` no longer matches `Cargo.lock`, and `cargo clippy --workspace --all-targets --all-features -- -D warnings` |
| `advisories` | `cargo deny check advisories` |

The names `test-pg17`, `test-supabase`, `lint`, `test-python` and `test-node` are the required status
checks of the ruleset on `main`. A change to one of them changes the ruleset too. `test-clients`,
`test-adapter-eve` and `advisories` are not required.

The `lint` job checks out the whole history and its tags (`fetch-depth: 0`, `fetch-tags: true`). A
shallow clone sees no `v*` tag, and the freeze check would pass. `crates/gnomon/tests/release.rs`
fails when the job loses either setting or the check. It also fails when `mise.toml` or a workflow
names a script under `scripts/` that is not there.

## Releases and tools

`.github/workflows/packages.yml` builds every release artifact and smoke tests it on its target. It
runs on a pull request that changes what it builds, on demand, and from
`.github/workflows/release.yml` on a version tag. `docs/releasing.md` describes both.

To run the dependency checks on your machine, run `mise exec -- cargo deny check`, which uses the
version CI runs, as `mise.toml` pins it. `mise run lint` runs the lint job's checks. Stay on
cargo-deny 0.21, because 0.22 needs a newer Rust than the pinned toolchain to build. `deny.toml` holds the rules. When the
advisory check in the weekly workflow does not succeed, the workflow opens an issue, or comments on
the open one.

`test-pg17` and `test-supabase` install the pinned Supabase CLI with mise and set
`GNOMON_TEST_SUPABASE_CLI=supabase`, so the suite runs the installed CLI. Those two, `test-python`,
`test-node`, `test-clients` and `test-adapter-eve` pull their database image before the tests start, so no download counts against a
test's time limit. The pull is `scripts/pull-test-image.sh`: it pulls `TEST_IMAGE_REF`, making 4
attempts 20 seconds apart when the registry refuses, and then pulls `TEST_IMAGE_MIRROR_REF` with the
same retries. That is the same image by digest from a second registry (`ghcr.io` or
`mirror.gcr.io`), and the script tags it `TEST_IMAGE_REF`. If all of that fails, the step fails and
its log shows each registry's error. The workflow names each image itself, so a new image tag in
`tests/support/server.rs` goes into `ci.yml` too, with the digest of the mirror (`docker buildx
imagetools inspect <ref>` prints it). A test in `tests/image_pull.rs` fails when `TEST_IMAGE_REF`
and the harness's table disagree. Builds leave out debug information (`CARGO_PROFILE_DEV_DEBUG=0`).

`rust-toolchain.toml` selects stable Rust, and rustup installs it on your machine as it does in
CI. `rust-version` in `Cargo.toml` is the minimum the project claims; no job tests an older one.
`mise.toml` sets the version of every other tool the workflows use, and `jdx/mise-action` installs
them from it, checked against `mise.lock`.

Lanes 3 and 4 and the performance suite run on demand. Only the performance suite asserts a time
budget.

A new version is chosen in `mise.toml`, followed by `mise install && mise lock`. A new Supabase CLI
version also changes the copies that `crates/gnomon/tests/release.rs` checks. `release.yml`'s
`npm` and `npm-client` jobs are the only ones that set up their own Node, and `release.rs` checks its
version too.
