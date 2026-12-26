# Releasing

A release is one version number shared by the Rust crates, the `gnomon-ai` wheels, the `gnomon-ai`
npm packages, the `gnomon` server binary, its container image and the two HTTP clients, both named
`gnomon-ai-client`. The workspace sets it in `Cargo.toml`, and `crates/gnomon/tests/release.rs` fails
when `crates/gnomon-python/pyproject.toml` sets another, or when the manifest, lockfile or generated
code of the Node package or of a client disagrees.

Every artifact carries the root `LICENSE`, and every artifact with compiled code carries
`THIRD-PARTY-NOTICES` too. The second holds the licences of the Rust crates compiled into the
artifacts and of the vendored Leiden code. The HTTP clients compile no crate in and hold none of
that code, so they carry `LICENSE` alone, from a copy in each client's directory.
`scripts/notices/generate.sh` writes the notices from `Cargo.lock` with cargo-about, so run it after any
change to `Cargo.lock` and commit the result: the `lint` job runs it with `--check`. maturin includes
only the licence files beside `pyproject.toml`, so the wheel takes copies in `crates/gnomon-python`,
which the script writes too, and `release.rs` fails when a copy differs from the root file.
`scripts/pack-npm.sh`, `scripts/smoke/image.sh` and `scripts/smoke/run.sh` fail when an npm tarball,
the image or the installed wheel lacks either file, and `scripts/smoke/clients.sh` when an installed
client lacks `LICENSE`.

Each release states the range of `gnomon.schema_version` it runs against,
`gnomon::migrations::ACCEPTED_SCHEMA_VERSIONS`. The Store refuses a database outside it with
`schema_version` (ADR-0006). The server prints it with `gnomon --version`, the Python package as
`gnomon.SCHEMA_VERSIONS`, and the npm package as `schemaVersions`.

## Cutting a release

1. `mise exec -- scripts/set-version.sh 0.2.0`, then commit the change through a pull request.
2. Tag the merged commit `v0.2.0` and push the tag.

`.github/workflows/release.yml` then runs `.github/workflows/packages.yml`, which builds and smoke
tests every artifact, and publishes only when all of it passes:

| Artifact | Targets | Where it goes |
|---|---|---|
| abi3 wheel | manylinux_2_28 and musllinux_1_2 on x86_64 and aarch64, and macOS 11 or later on arm64 | PyPI, trusted publishing |
| npm packages | `gnomon-ai` and one `gnomon-ai-<platform>` per target above | npm, trusted publishing with provenance |
| server binary | static musl, Linux x86_64 and aarch64 | GitHub release, with `SHA256SUMS`, `LICENSE` and `THIRD-PARTY-NOTICES` |
| container image | linux/amd64 and linux/arm64 | `ghcr.io/<owner>/gnomon:<version>` and `:latest` |
| TypeScript HTTP client, `gnomon-ai-client` | Node 24 or later, any platform | npm, trusted publishing with provenance |
| Python HTTP client, `gnomon-ai-client` | Python 3.12 or later, any platform | PyPI, trusted publishing |

The release notes come from `scripts/release-notes.py`: the accepted schema versions, and the
migration files under `crates/gnomon/migrations` that the previous version tag did not hold. A
version with a pre-release part (`0.2.0-rc.1`) goes to npm under the `next` dist-tag, is not tagged
`latest` in the container registry, and is marked a pre-release on GitHub.

The workflow refuses a tag that does not name the version in `Cargo.toml`. It stores no registry
token: PyPI and npm accept the job's OIDC token.

The smoke tests run code that no lockfile pins, such as the Python client's dependencies, and any job
of a run can replace an artifact. So the `sums` job in `packages.yml` records the SHA-256 of every
built file before a smoke test starts, and each publishing job stops unless what it downloaded is
exactly those files. A publishing job installs nothing from a package registry: the npm jobs use the
npm that comes with the Node version `mise.toml` pins.

Tagging freezes the migration files. Every file under `crates/gnomon/migrations` at a `v*` tag,
pre-release tags such as `v0.2.0-rc.1` included, must stay byte-identical in every later commit
(ADR-0006). The `lint` job runs `scripts/check-migration-freeze.sh`, which fails, naming the file and
the tag, when a commit edits, deletes or renumbers one. A change to the schema after a tag is a new,
higher-numbered file. Before the first tag the check passes, and a database built from the untagged
files must be rebuilt at 0.1.

A 0.x release is a stop-the-world deploy. It accepts one schema version, so once an operator applies
its files, every older binary's Store refuses the database. The operator stops every older binary,
applies the new files, then starts the new release (README, Upgrading; ADR-0029). The release notes
name the new files. #270 tracks rolling deploys.

## Smoke tests

`packages.yml` installs each built artifact on its target (`scripts/smoke/`). The wheels, the npm
packages and the server binary call `run_queue` against a migrated database. The glibc Linux
artifacts run inside Amazon Linux 2023 and the musl ones inside Alpine, each on an x64 and an arm64
runner. The container image serves `GET /readyz` on `0.0.0.0:8080`, its default listen address.

The macOS wheel and npm package run the same `scripts/smoke/run.sh` on an Apple silicon runner
(ADR-0041). GitHub's Apple silicon runners cannot run Docker, so that job installs PostgreSQL 18 and
pgvector with Homebrew, and `scripts/smoke/database.sh` runs the server from the directory in
`SMOKE_POSTGRES_BINDIR`. PostgreSQL 18 is one of the versions Homebrew builds pgvector for. The
server binary is Linux only, so the job sets `SMOKE_PARTS="python node"`.

The HTTP clients hold no compiled code, so the `clients` job builds them once
(`scripts/pack-clients.sh`), and the `smoke-clients` job installs what it uploaded on Node 24.0.0
and Python 3.12 (`scripts/smoke/clients.sh`) and calls no server. CI's `test-clients` job tests
their code against `gnomon serve`. To build and install them on your machine, with an empty `dist/clients`:

```sh
mise exec -- scripts/pack-clients.sh dist/clients
mise exec -- scripts/smoke/clients.sh dist/clients 0.0.0
```

To build and smoke test the Linux artifacts on your machine, with Docker:

```sh
scripts/build-linux.sh server          # dist/gnomon-<version>-<arch>-unknown-linux-musl
scripts/build-linux.sh node gnu        # dist/gnomon.linux-<arch>-gnu.node
scripts/build-linux.sh node musl       # dist/gnomon.linux-<arch>-musl.node
url=$(scripts/smoke/database.sh start)
scripts/smoke/server.sh dist/gnomon-0.0.0-x86_64-unknown-linux-musl 0.0.0 "$url"
scripts/smoke/database.sh stop
```

On a Mac with Apple silicon, the Node addon and the wheel build without Docker:

```sh
scripts/build-macos.sh                 # dist/gnomon.darwin-arm64.node
(cd crates/gnomon-python && uvx maturin build --release --locked --out ../../dist/wheels)
```

`packages.yml` also runs on a pull request that changes what it builds, and on demand.

## Releasing a security fix

`SECURITY.md` says how vulnerabilities are reported. For a confirmed one:

1. Open a draft GitHub security advisory for it, and develop the fix in the advisory's private fork.
2. Cut the release as above from the merged fix. A fix to the schema is a new migration file, since
   a released file never changes (ADR-0006).
3. Publish the advisory once the release's artifacts are out. It names the affected versions and
   artifacts and the migration file to apply, and requests a CVE where one applies.

## One-time setup by the repository owner

These settings live outside the repository, so no pull request can make them. Make them all before
the first tag: the publishing jobs do not wait for each other, so a release that runs before this
publishes some artifacts and fails on the others.

- **PyPI**: add a trusted publisher (a pending one, before the first release) for each of two
  projects, both with owner `workandthrive-ai`, repository `gnomon-ai` and workflow `release.yml`:
  `gnomon-ai` with environment `pypi`, and `gnomon-ai-client` with environment `pypi-client`. The
  environments differ because PyPI holds one pending publisher for a given repository, workflow and
  environment.
- **npm**: a trusted publisher can only be added to a package that exists. Create `gnomon-ai`, the
  five `gnomon-ai-<platform>` packages and `gnomon-ai-client` (`npm stage publish`, or one publish by
  hand), then add a trusted publisher to each: workflow `release.yml`, environment `npm`, with
  `npm publish` allowed. Then disallow tokens in each package's settings.
- **GitHub environments**: create `pypi`, `pypi-client` and `npm`, limited to tags matching `v*`,
  with required reviewers if a person should approve each publish.
- **Security**: turn on private vulnerability reporting under Settings, Security, so the reporting
  link in `SECURITY.md` works, and turn on Dependabot security updates.
- **Container package**: after the first release, make `ghcr.io/<owner>/gnomon` public and link it
  to the repository.
