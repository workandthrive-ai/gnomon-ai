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
| `lint` | the migration freeze check `scripts/check-migration-freeze.sh` (ADR-0029), `cargo fmt --all --check`, `ruff check` and ESLint on the Node package's tests, which check only that a test expecting a failure says which one (ADR-0027), the release notes script's tests, the migration freeze check's tests, the tests of the coverage map, mutation runner and SQL mutation scripts, `cargo deny check bans licenses sources`, `scripts/notices/generate.sh --check`, which fails when `THIRD-PARTY-NOTICES` no longer matches `Cargo.lock`, and `cargo clippy --workspace --all-targets --all-features -- -D warnings` |
| `advisories` | `cargo deny check advisories` |
| `mutants` | Mutation testing of the lines the pull request changes, on `pgvector/pgvector:pg17`, in 4 shards; only with the `mutants` label; advisory, see below |

The names `test-pg17`, `test-supabase`, `lint`, `test-python` and `test-node` are the required status
checks of the ruleset on `main`. A change to one of them changes the ruleset too. `test-clients`,
`test-adapter-eve`, `advisories` and `mutants` are not required.

The `lint` job checks out the whole history and its tags (`fetch-depth: 0`, `fetch-tags: true`). A
shallow clone sees no `v*` tag, and the freeze check would pass. `crates/gnomon/tests/release.rs`
fails when the job loses either setting or the check.

## The mutants job

`mutants` runs `cargo mutants --in-diff` on the lines a pull request changes, through
`scripts/mutants.py` and the committed coverage map ([Mutation testing](mutation.md)). It runs
only on a pull request that has the `mutants` label (ADR-0027), and never on `merge_group` or
`workflow_dispatch`. Adding the label starts no run: push, or close and reopen the pull request.
Re-running an old run does not see the label. SQL is not mutated by this job.

The job is a matrix of 4 shards, `mutants (0)` to `mutants (3)`, so that a large diff finishes inside
the time limit (#607). `--shard k/4` gives each shard a quarter of the diff's mutants, so the four
together test each mutant once. They get the same diff and arguments, and a shard that fails does not
cancel the others. To change the count, change the list in the job's matrix, then the counts this
page and [Mutation testing](mutation.md) name.

A mutant runs against the test files of its own source file, and the source files with the same test
files are one group ([Mutation testing](mutation.md#the-lines-a-change-touches)). A shard builds and
runs each of its groups' test files on the unmutated tree before that group's mutants, so the runner
keeps a group with many test files in one shard while it fits there, and fills the shards up with the
mutants of small groups.

When the pull request changes no source file of `gnomon`, `gnomon-server` or `gnomon-model`, each
shard says so in its summary and passes without installing or building anything. Otherwise each
shard's summary on the run's page lists its own survivors and timeouts, or says it has none. Read all
four. A shard with a survivor or a timeout fails. A shard that did not test every mutant of its own
says so, and never that there are no survivors. The mutation step has 45 minutes and the job 55, so a
shard stopped for time still reports what it found. A shard with no mutant, as when the diff
has fewer than 4, builds nothing.

The unmutated runs take most of the time. The diff of #631 has 201 mutants in 5 groups. These are the
times on 4 of the 48-core machine's hardware threads, with nothing built before. A CI runner took
0.75 to 1.1 times as long for the one test set that ran on both.

| Source file | Test files | Unmutated build and tests | Mutants | Time per mutant that builds |
|---|---|---|---|---|
| `gnomon-model/src/lib.rs` | 3 | 4 to 5.5 min | 169 | 8 s |
| `pipeline/contradict.rs` | 26 | 4.6 min | 20 | 35 s |
| `pipeline/graph.rs` | 29 | 5.2 min | 1 | does not build |
| `transaction/edge.rs` | 59 | 15.3 min | 3 | do not build |
| `transaction/graph.rs` | 65 | 15.4 min | 8, of which 2 build | 2.2 min |

The slowest shard has the 8 mutants of `transaction/graph.rs` and 43 of the model. It took 30 minutes
there, so 23 to 33 on a CI runner, which a limit of 30 minutes would not hold. More shards would not
bring it well under: the group of `transaction/graph.rs` alone took 18 of the 30 minutes, whichever
shard has it. A
larger count helps a diff with many mutants in small groups.

The job sets up what `test-pg17` does, since a mutant's test files can be any of the suite's: the
Supabase CLI, uv and the database image. mise installs
cargo-nextest and cargo-mutants, each checked against the SHA-256 that `mise.lock` records. A new
cargo-mutants version also changes [Mutation testing](mutation.md).

The job is not a required check, and is not planned to become one, because it runs only on request
(ADR-0027).

## Releases and tools

`.github/workflows/packages.yml` builds every release artifact and smoke tests it on its target. It
runs on a pull request that changes what it builds, on demand, and from
`.github/workflows/release.yml` on a version tag. `docs/releasing.md` describes both.

To run the dependency checks on your machine, run `mise exec -- cargo deny check`, which uses the
version CI runs, as `mise.toml` pins it. `mise run lint` runs the lint job's checks. Stay on
cargo-deny 0.21, because 0.22 needs a newer Rust than the pinned toolchain to build. `deny.toml` holds the rules. When the
advisory check in the weekly workflow does not succeed, the workflow opens an issue, or comments on
the open one.

`test-pg17`, `test-supabase` and `mutants` install the pinned Supabase CLI with mise and set
`GNOMON_TEST_SUPABASE_CLI=supabase`, so the suite runs the installed CLI. Those three, `test-python`,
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
