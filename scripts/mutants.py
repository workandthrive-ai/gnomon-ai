"""Runs `cargo mutants` on one module, with only the test files that execute it (#204, ADR-0027).

    python3 scripts/mutants.py [--print] <module>... [-- <cargo mutants arguments>]
    python3 scripts/mutants.py [--print] --in-diff <diff> [--shard <k/n>] [-- <cargo mutants arguments>]
    python3 scripts/mutants.py --report [--shard <k/n>]

<module> is a source file or a directory of one, such as crates/gnomon/src/embed.
The script reads .cargo/coverage-map.json (scripts/coverage-map.sh writes it),
takes the test files that execute any file of the module, and passes them to
`cargo mutants` as cargo target arguments: `--test=<name>` for an integration
test file, `--lib` and `--bins` for a crate's unit tests, and `--package=<name>`
for each crate that holds one. Arguments after `--`,
such as `-j 4`, `--in-place` or `--list`, go to `cargo mutants` unchanged.
.cargo/mutants.toml holds the settings every run shares.

--in-diff mutates only the lines the diff changes, as CI's mutants job does on a
pull request (#205). The modules are the diff's source files of the mutated
crates, and each file's mutants run against that file's own test files: the
files with the same test files are one group, and `cargo mutants` runs once for
each group that has a mutant, the group with the fewest test files first. A test
file the diff adds or changes joins every group that `changed_tests` gives it. A
diff that changes no such source file runs nothing. --report then prints that
run's survivors as Markdown, for the job's summary.

--shard k/n tests shard k of n, k from 0, so that n runs with the same diff and
arguments test each mutant once. The shards' numbers of mutants differ by one at
most, and `split` keeps a group with many test files in as few shards as hold
it. CI's mutants job runs one shard in each leg of its matrix. With --report it
says that the results are that shard's alone.

It sets TMPDIR to target/mutants-tmp, so the copies of the tree that
cargo-mutants builds in stay off /tmp. A module's run writes mutants.out under
target/, and a diff's writes one for each group, target/mutants.diff/<n>/mutants.out.
CARGO_MUTANTS_OUTPUT names another directory than target/. --print prints the
commands and runs nothing. docs/testing/mutation.md describes a sweep.
Tests: python3 scripts/test_mutants.py
"""

import argparse
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
from dataclasses import dataclass, field, replace
from pathlib import Path

from mutation_scope import COVERAGE_MAP, CRATES, cargo_targets, on_demand

NAMES = ", ".join(Path(c).name for c in CRATES)

MUTATED = tuple(f"{c}/src/" for c in CRATES)
TESTS = tuple(f"{c}/tests/" for c in CRATES)

# The lists of mutants cargo-mutants writes, by outcome.
OUTCOMES = ("caught", "missed", "timeout", "unviable")


def changed_files(diff):
    """The paths the diff leaves changed or new, as its `+++` headers name them."""
    lines = diff.read_text(errors="replace").splitlines()
    headers = [new for old, new in zip(lines, lines[1:]) if old.startswith("--- ") and new.startswith("+++ ")]
    if any(not h.startswith(("+++ b/", "+++ /dev/null")) for h in headers):
        # cargo-mutants reads other prefixes as a diff that changes nothing.
        raise SystemExit(f"mutants: write {diff.name} with git diff --src-prefix=a/ --dst-prefix=b/")
    # git ends a path that holds a space with a tab.
    return [h.removeprefix("+++ b/").rstrip("\t") for h in headers if h.startswith("+++ b/")]


def nearby_test_files(coverage_map, source):
    """The test files of the nearest directory above `source` that the map has any for."""
    for directory in Path(source).parents:
        found = {
            t for s, tests in coverage_map["rust"].items() if Path(s).is_relative_to(directory) for t in tests
        }
        if found:
            return found
    return set()


def test_target(root, path):
    """The test file that names the test binary `path` belongs to, as the map
    names it, or None if a plain build of its crate has no such binary. A file
    under `tests/<name>/` belongs to `tests/<name>/main.rs`, when there is one."""
    parts = Path(path).parts
    if len(parts) < 4 or parts[2] != "tests" or not path.endswith(".rs"):
        return None
    target = path if len(parts) == 4 else Path(*parts[:4], "main.rs").as_posix()
    if len(parts) > 4 and not (root / target).exists():
        return None
    return None if target in on_demand(root, Path(*parts[:2]).as_posix()) else target


def changed_tests(root, coverage_map, changed):
    """The test files the diff adds or changes that run against every one of its
    source files. A committed map may be older than the diff, so it cannot say
    what a changed test file executes now. A diff that changes the map too
    regenerated it. That map gives each test file it lists to the source files
    the test file executes, and a test cannot kill a mutant of a file it does not
    execute, so only a test file that map does not list is still in doubt."""
    tests = {test_target(root, p) for p in changed if p.startswith(TESTS)} - {None}
    if COVERAGE_MAP.as_posix() in changed:
        tests -= set(coverage_map["test_files"])
    return tests


def diff_modules(root, coverage_map, changed):
    """Each source file of the mutated crates that the diff changes, with its
    test files. A source file the map gives no test file for, such as one newer
    than the map, takes its neighbours'. A test file the diff removed is left
    out."""
    sources = {}
    in_doubt = changed_tests(root, coverage_map, changed)
    for source in changed:
        if not (source.startswith(MUTATED) and source.endswith(".rs")):
            continue
        tests = set(coverage_map["rust"].get(source, []))
        if not tests:
            print(f"mutants: the map gives no test file for {source}, so its neighbours' run", file=sys.stderr)
            tests = nearby_test_files(coverage_map, source)
        sources[source] = sorted(t for t in tests | in_doubt if (root / t).exists())
    return sources


@dataclass
class Group:
    """Source files of a diff with the same test files, and the names of their
    mutants. `part` says that `mutants` are only some of them."""

    sources: list
    tests: list
    mutants: list = field(default_factory=list)
    part: bool = False


def grouped(sources):
    """The groups of `sources`, each source file with its test files, the group
    with the fewest test files first. That one is the quickest, so a run stopped
    for time has tested the most mutants it can."""
    by_tests = {}
    for source, tests in sources.items():
        by_tests.setdefault(tuple(tests), []).append(source)
    return [Group(sorted(by_tests[t]), list(t)) for t in sorted(by_tests, key=lambda t: (len(t), t))]


def split(groups, count):
    """The groups of each of `count` shards, whose numbers of mutants differ by
    one at most. A shard runs the test files of each group it has a mutant of on
    the unmutated tree first, and with many test files that takes longer than
    its mutants do. So the group with the most test files is placed first, each
    group in the shard with the fewest test files to run so far, and it goes on
    to a second shard only when the first is full. The groups with few test
    files fill the shards up."""
    total = sum(len(g.mutants) for g in groups)
    room = [total // count + (k < total % count) for k in range(count)]
    test_files = [0] * count
    shards = [[] for _ in range(count)]
    for group in reversed(groups):
        left = group.mutants
        while left:
            k = min((k for k in range(count) if room[k]), key=lambda k: test_files[k])
            size = min(room[k], len(left))
            # Evenly spaced, so one function's slow mutants are spread over the shards.
            taken = {i * len(left) // size for i in range(size)}
            mine = [m for i, m in enumerate(left) if i in taken]
            left = [m for i, m in enumerate(left) if i not in taken]
            shards[k].insert(0, replace(group, mutants=mine, part=len(mine) < len(group.mutants)))
            room[k] -= size
            test_files[k] += len(group.tests)
    return shards


def named_modules(coverage_map, modules):
    """Each source file under `modules`, with its test files."""
    sources = {}
    for module in modules:
        prefix = module.rstrip("/")
        found = {s: t for s, t in coverage_map["rust"].items() if s == prefix or s.startswith(prefix + "/")}
        if not found:
            raise SystemExit(f"mutants: the coverage map names no source file under {module}")
        sources.update(found)
    return sources


def command(root, sources, test_files, described, extra):
    if not test_files:
        raise SystemExit(f"mutants: no test file executes {described}, so every mutant would survive")
    # The packages go in as cargo arguments, not --test-package, because
    # cargo-mutants 27.1 builds and tests the unmutated baseline with only the
    # mutated package, where a test file of the other crate is no target.
    return [
        "cargo",
        "mutants",
        *(f"--file={s}" for s in sorted(sources)),
        *(f"--cargo-arg={a}" for a in cargo_targets(root, test_files)),
        *extra,
    ]


def group_command(root, group, extra):
    # --re takes the names --list prints. cargo-mutants reads exclude_re from
    # .cargo/mutants.toml all the same.
    only = [f"--re=^{re.escape(m)}$" for m in group.mutants] if group.part else []
    return command(root, group.sources, group.tests, ", ".join(group.sources), [*only, *extra])


def list_mutants(root, groups, extra, env):
    """Gives each of `groups` its mutants, without the groups that have none."""
    sources = [s for g in groups for s in g.sources]
    words = ["cargo", "mutants", *(f"--file={s}" for s in sources), *extra, "--list", "--json"]
    listed = subprocess.run(words, cwd=root, env={**os.environ, **env}, stdout=subprocess.PIPE, text=True)
    if listed.returncode:
        raise SystemExit(listed.returncode)
    # With no mutant to list, cargo-mutants prints nothing.
    found = json.loads(listed.stdout or "[]")
    for group in groups:
        group.mutants = [m["name"] for m in found if m["file"] in group.sources]
    return [g for g in groups if g.mutants]


# The exit codes of cargo-mutants that mean it tested every mutant: all killed,
# survivors, and timeouts.
FINISHED = (0, 2, 3)


def results_of(out):
    """Where an --in-diff run under `out` keeps its results: plan.json, the
    number of mutants of each group it is to run, and for group n the directory
    `n`, with cargo-mutants' mutants.out and, once it has ended, its exit
    status in `exit`."""
    return out / "mutants.diff"


def output(directory):
    """The setting that has cargo-mutants write mutants.out in `directory`."""
    return {"CARGO_MUTANTS_OUTPUT": str(directory)}


def run_groups(root, out, groups, extra, env):
    """Runs `cargo mutants` for each group, whatever became of the one before,
    and returns one exit status for them all."""
    results = results_of(out)
    results.mkdir(parents=True)
    (results / "plan.json").write_text(json.dumps([len(g.mutants) for g in groups]))
    if not groups:
        print("mutants: no mutant to test", file=sys.stderr)
    codes = [0]
    for n, group in enumerate(groups):
        print(f"mutants: {described(n, groups)}", file=sys.stderr, flush=True)
        mine = results / str(n)
        mine.mkdir()
        code = subprocess.run(
            group_command(root, group, extra), cwd=root, env={**os.environ, **env, **output(mine)}
        ).returncode
        (mine / "exit").write_text(str(code))
        codes.append(code)
    # A timeout, 3, outranks a survivor, 2.
    return next((c for c in codes if c not in FINISHED), max(codes))


def described(n, groups):
    def count(items, noun):
        return f"{len(items)} {noun}{'' if len(items) == 1 else 's'}"

    group = groups[n]
    size = f"{count(group.mutants, 'mutant')}, {count(group.tests, 'test file')}"
    return f"group {n + 1} of {len(groups)}, {size}: {', '.join(group.sources)}"


def report(out, shard=None):
    """The results of the last --in-diff run under `out`, as Markdown. A run
    that did not test every mutant is never reported as without survivors."""
    results = results_of(out)
    plan = results / "plan.json"
    planned = json.loads(plan.read_text()) if plan.exists() else None
    found = {name: [] for name in OUTCOMES}
    codes = [] if planned is not None else [None]
    for n in range(len(planned or [])):
        for name in OUTCOMES:
            path = results / str(n) / "mutants.out" / f"{name}.txt"
            found[name] += path.read_text().splitlines() if path.exists() else []
        status = results / str(n) / "exit"
        codes.append(int(status.read_text()) if status.exists() else None)
    # A shard's results say nothing of the lines the other shards mutated.
    where = "this shard" if shard else "the changed lines"
    of_shard = " of this shard" if shard else ""
    lines = ["## Mutation testing" + (f", shard {shard}" if shard else ""), ""]
    unfinished = [c for c in codes if c not in FINISHED]
    if unfinished:
        code = unfinished[0]
        how = "was stopped, or never started" if code is None else f"exited with {code}"
        lines += [f"The run did not finish: `cargo mutants` {how}. The log says why."]
        if planned is not None:
            total = sum(planned)
            left = total - sum(len(names) for names in found.values())
            lines += [f"{left} of {total} mutants{of_shard} were not tested."]
        lines += [""]
    elif not found["missed"]:
        lines += [f"No survivors in {where}.", ""]
    for name, one, many in (
        ("missed", f"survivor in {where}", f"survivors in {where}"),
        ("timeout", "timeout, to look at", "timeouts, to look at"),
    ):
        if found[name]:
            count = len(found[name])
            lines += [f"{count} {one if count == 1 else many}:", ""]
            lines += [f"- `{mutant}`" for mutant in found[name]] + [""]
    counts = [len(found[n]) for n in OUTCOMES]
    lines += ["{} killed, {} survived, {} timed out, {} unviable.".format(*counts)]
    return "\n".join(lines)


def forget_last_run(out):
    """Moves the last --in-diff run's results aside, so that they cannot pass for
    the next one's."""
    results = results_of(out)
    if results.exists():
        old = results.with_name(results.name + ".old")
        shutil.rmtree(old, ignore_errors=True)
        results.rename(old)


def shard_of(text):
    """`k/n` as two numbers."""
    k, _, n = text.partition("/")
    if not (k.isdecimal() and n.isdecimal() and int(k) < int(n)):
        raise argparse.ArgumentTypeError(f"{text} is not k/n with k from 0 to n-1")
    return int(k), int(n)


def run_diff(root, out, coverage_map, args, extra, env):
    listing = "--list" in extra
    if not (args.print or listing):
        # Before anything can refuse the run.
        forget_last_run(out)
    diff = args.in_diff.resolve()
    sources = diff_modules(root, coverage_map, changed_files(diff))
    if not sources:
        print(f"mutants: {diff.name} changes no source file of {NAMES}", file=sys.stderr)
    groups = grouped(sources)
    extra = [f"--in-diff={diff}", *extra]
    # CI prints the commands before it installs cargo-mutants, so --print alone
    # lists no mutants, and shows a group that turns out to have none.
    if groups and (args.shard or not args.print):
        groups = list_mutants(root, groups, [a for a in extra if a != "--list"], env)
        if args.shard:
            k, n = args.shard
            groups = split(groups, n)[k]
    if args.print:
        for n, group in enumerate(groups):
            show(group_command(root, group, extra), {**env, **output(results_of(out) / str(n))})
        return 0
    if listing:
        for n, group in enumerate(groups):
            print(f"mutants: {described(n, groups)}", file=sys.stderr, flush=True)
            print("\n".join(group.mutants), flush=True)
        return 0
    return run_groups(root, out, groups, extra, env)


def show(words, env):
    print(shlex.join([f"{k}={v}" for k, v in env.items()] + words))


def main():
    argv = sys.argv[1:]
    extra = []
    if "--" in argv:
        at = argv.index("--")
        argv, extra = argv[:at], argv[at + 1 :]
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("modules", nargs="*")
    parser.add_argument("--in-diff", type=Path, help="mutate only the lines this diff changes")
    parser.add_argument("--shard", type=shard_of, help="test shard k of n, given as k/n, k from 0")
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parent.parent)
    parser.add_argument("--map", type=Path, help="default: <root>/.cargo/coverage-map.json")
    parser.add_argument("--report", action="store_true", help="print the last --in-diff run's results")
    parser.add_argument("--print", action="store_true", help="print the command and run nothing")
    args = parser.parse_args(argv)
    if args.shard and any(a.startswith(("--re=", "-F")) or a == "--re" for a in extra):
        # cargo-mutants runs what any --re matches, and a shard names its mutants with it.
        parser.error("--shard takes no --re")
    root = args.root.resolve()
    out = Path(os.environ.get("CARGO_MUTANTS_OUTPUT", root / "target"))
    if args.report:
        print(report(out, "{}/{}".format(*args.shard) if args.shard else None))
        return 0
    if bool(args.modules) == bool(args.in_diff):
        parser.error("name modules, or give --in-diff, but not both")
    if args.shard and not args.in_diff:
        parser.error("--shard goes with --in-diff")
    coverage_map = json.loads((args.map or root / COVERAGE_MAP).read_text())
    env = {"TMPDIR": str(root / "target" / "mutants-tmp")}
    if not args.print:
        Path(env["TMPDIR"]).mkdir(parents=True, exist_ok=True)
    if args.in_diff:
        return run_diff(root, out, coverage_map, args, extra, env)
    if "CARGO_MUTANTS_OUTPUT" not in os.environ:
        env |= output(out)
    sources = named_modules(coverage_map, args.modules)
    test_files = sorted({t for tests in sources.values() for t in tests})
    words = command(root, sources, test_files, " ".join(args.modules), extra)
    if args.print:
        show(words, env)
        return 0
    return subprocess.run(words, cwd=root, env={**os.environ, **env}).returncode


if __name__ == "__main__":
    sys.exit(main())
