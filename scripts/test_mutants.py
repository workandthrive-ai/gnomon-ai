"""Tests of scripts/mutants.py on a fixture coverage map (#204). Run: python3 scripts/test_mutants.py"""
import json
import os
import shlex
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("mutants.py")


def diff(*paths):
    """A `git diff` that changes one line of each of `paths`."""
    return "".join(
        f"diff --git a/{p} b/{p}\n--- a/{p}\n+++ b/{p}\n@@ -1 +1 @@\n-old\n+new\n" for p in paths
    )


class Checkout:
    def __init__(self, path):
        self.root = Path(path)
        for crate in ("gnomon", "gnomon-server", "gnomon-model"):
            path = self.root / "crates" / crate / "Cargo.toml"
            path.parent.mkdir(parents=True)
            path.write_text(f'[package]\nname = "{crate}"\n')

    def write_map(self, rust, test_files=()):
        path = self.root / ".cargo" / "coverage-map.json"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps({"test_files": list(test_files), "rust": rust, "sql": {}}))

    def write(self, path, text=""):
        path = self.root / path
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
        return path

    def run(self, *args):
        """Runs the script with --print and returns its exit code, the command
        it would run as a list of words, and its standard error."""
        code, commands, stderr = self.run_all(*args)
        return code, [word for command in commands for word in command], stderr

    def run_all(self, *args):
        """As `run`, with each command it would run as its own list."""
        result = subprocess.run(
            [sys.executable, str(SCRIPT), "--root", str(self.root), "--print", *args],
            capture_output=True,
            text=True,
        )
        return result.returncode, [shlex.split(line) for line in result.stdout.splitlines()], result.stderr


class Runner(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.checkout = Checkout(self.dir.name)
        self.checkout.write_map(
            {
                "crates/gnomon/src/embed/mod.rs": ["crates/gnomon/tests/embed.rs", "crates/gnomon/tests/maintain.rs"],
                "crates/gnomon/src/embed/openai.rs": ["crates/gnomon/src/lib.rs", "crates/gnomon/tests/embed.rs"],
                "crates/gnomon/src/rerank/mod.rs": ["crates/gnomon/tests/rerank.rs", "crates/gnomon-server/tests/http.rs"],
                "crates/gnomon/src/unreached.rs": [],
            }
        )

    def tearDown(self):
        self.dir.cleanup()

    def test_a_module_runs_only_the_test_files_that_execute_its_files(self):
        code, words, stderr = self.checkout.run("crates/gnomon/src/embed", "--", "-j", "4")

        self.assertEqual(code, 0, stderr)
        self.assertEqual(words[words.index("cargo") : words.index("cargo") + 2], ["cargo", "mutants"])
        self.assertIn("--cargo-arg=--package=gnomon", words)
        self.assertNotIn("--cargo-arg=--package=gnomon-server", words)
        self.assertIn("--file=crates/gnomon/src/embed/mod.rs", words)
        self.assertIn("--file=crates/gnomon/src/embed/openai.rs", words)
        self.assertNotIn("--file=crates/gnomon/src/rerank/mod.rs", words)
        cargo_args = sorted(w.removeprefix("--cargo-arg=") for w in words if w.startswith("--cargo-arg="))
        self.assertEqual(cargo_args, ["--lib", "--package=gnomon", "--test=embed", "--test=maintain"])
        self.assertEqual(words[-2:], ["-j", "4"], "arguments after -- go to cargo mutants")

    def test_test_files_of_two_crates_test_both_packages(self):
        code, words, stderr = self.checkout.run("crates/gnomon/src/rerank/mod.rs")

        self.assertEqual(code, 0, stderr)
        self.assertIn("--cargo-arg=--package=gnomon", words)
        self.assertIn("--cargo-arg=--package=gnomon-server", words)
        cargo_args = sorted(w.removeprefix("--cargo-arg=") for w in words if w.startswith("--cargo-arg="))
        self.assertEqual(cargo_args, ["--package=gnomon", "--package=gnomon-server", "--test=http", "--test=rerank"])

    def test_the_build_copies_stay_under_the_target_directory(self):
        code, words, stderr = self.checkout.run("crates/gnomon/src/embed")

        self.assertEqual(code, 0, stderr)
        self.assertIn(f"TMPDIR={self.checkout.root.resolve() / 'target' / 'mutants-tmp'}", words)

    def test_a_module_that_no_test_file_executes_is_refused(self):
        code, words, stderr = self.checkout.run("crates/gnomon/src/unreached.rs")

        self.assertNotEqual(code, 0)
        self.assertIn("no test file executes crates/gnomon/src/unreached.rs", stderr)
        self.assertEqual(words, [])

    def test_a_module_the_map_does_not_name_is_refused(self):
        code, words, stderr = self.checkout.run("crates/gnomon/src/embedder")

        self.assertNotEqual(code, 0)
        self.assertIn("names no source file under crates/gnomon/src/embedder", stderr)

class InDiff(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.checkout = Checkout(self.dir.name)
        for name in ("embed", "maintain", "rerank"):
            self.checkout.write(f"crates/gnomon/tests/{name}.rs")
        self.checkout.write_map(
            {
                "crates/gnomon/src/embed/mod.rs": ["crates/gnomon/tests/embed.rs"],
                "crates/gnomon/src/rerank/mod.rs": ["crates/gnomon/tests/rerank.rs"],
            }
        )

    def tearDown(self):
        self.dir.cleanup()

    def run_diff(self, text):
        path = self.checkout.write("pr.diff", text)
        code, words, stderr = self.checkout.run("--in-diff", str(path), "--", "--in-place")
        cargo_args = sorted(w.removeprefix("--cargo-arg=") for w in words if w.startswith("--cargo-arg="))
        return code, words, cargo_args, stderr

    def test_the_changed_source_files_run_their_test_files(self):
        code, words, cargo_args, stderr = self.run_diff(diff("crates/gnomon/src/embed/mod.rs", "README.md"))

        self.assertEqual(code, 0, stderr)
        self.assertEqual([w for w in words if w.startswith("--file=")], ["--file=crates/gnomon/src/embed/mod.rs"])
        self.assertIn(f"--in-diff={self.checkout.root.resolve() / 'pr.diff'}", words)
        self.assertEqual(cargo_args, ["--package=gnomon", "--test=embed"])
        self.assertEqual(words[-1], "--in-place")

    def test_a_test_file_the_diff_adds_or_changes_runs_too(self):
        # The map is older than the pull request, so it cannot name a new test
        # file. A test file behind required-features is not a target here.
        self.checkout.write(
            "crates/gnomon/Cargo.toml",
            '[package]\nname = "gnomon"\n[[test]]\nname = "performance"\nrequired-features = ["performance"]\n',
        )
        for name in ("bounds", "performance"):
            self.checkout.write(f"crates/gnomon/tests/{name}.rs")
        self.checkout.write("crates/gnomon/tests/support/mod.rs")

        code, _, cargo_args, stderr = self.run_diff(
            diff(
                "crates/gnomon/src/embed/mod.rs",
                "crates/gnomon/tests/bounds.rs",
                "crates/gnomon/tests/performance.rs",
                "crates/gnomon/tests/support/mod.rs",
            )
        )

        self.assertEqual(code, 0, stderr)
        self.assertEqual(cargo_args, ["--package=gnomon", "--test=bounds", "--test=embed"])

    def test_a_changed_test_file_runs_only_where_a_map_of_the_same_diff_names_it(self):
        # The diff regenerates the map, so the map knows which source files
        # the changed test file executes. One it does not list is newer still.
        self.checkout.write("crates/gnomon/tests/new.rs")
        tests = [f"crates/gnomon/tests/{name}.rs" for name in ("embed", "maintain", "rerank")]
        self.checkout.write_map({"crates/gnomon/src/embed/mod.rs": tests[:1]}, test_files=tests)
        changed = ["crates/gnomon/src/embed/mod.rs", "crates/gnomon/tests/rerank.rs", "crates/gnomon/tests/new.rs"]

        _, _, with_map, stderr = self.run_diff(diff(*changed, ".cargo/coverage-map.json"))
        _, _, without_map, _ = self.run_diff(diff(*changed))

        self.assertEqual(with_map, ["--package=gnomon", "--test=embed", "--test=new"], stderr)
        self.assertEqual(without_map, ["--package=gnomon", "--test=embed", "--test=new", "--test=rerank"])

    def test_a_changed_module_of_a_test_binary_with_a_main_rs_runs_that_binary(self):
        # The map names such a binary by its main.rs. A module under a
        # directory with no main.rs, such as support/, is not a binary.
        self.checkout.write("crates/gnomon/tests/boundary/main.rs")
        self.checkout.write("crates/gnomon/tests/boundary/edges.rs")
        self.checkout.write("crates/gnomon/tests/support/mod.rs")
        changed = [
            "crates/gnomon/src/embed/mod.rs",
            "crates/gnomon/tests/boundary/edges.rs",
            "crates/gnomon/tests/support/mod.rs",
        ]

        _, _, without_map, stderr = self.run_diff(diff(*changed))
        self.checkout.write_map(
            {"crates/gnomon/src/embed/mod.rs": ["crates/gnomon/tests/embed.rs"]},
            test_files=["crates/gnomon/tests/embed.rs", "crates/gnomon/tests/boundary/main.rs"],
        )
        _, _, with_map, _ = self.run_diff(diff(*changed, ".cargo/coverage-map.json"))

        self.assertEqual(without_map, ["--package=gnomon", "--test=boundary", "--test=embed"], stderr)
        self.assertEqual(with_map, ["--package=gnomon", "--test=embed"])

    def test_each_source_file_runs_its_own_test_files_and_not_the_whole_diffs(self):
        self.checkout.write_map(
            {
                "crates/gnomon/src/embed/mod.rs": ["crates/gnomon/tests/embed.rs"],
                "crates/gnomon/src/embed/openai.rs": ["crates/gnomon/tests/embed.rs"],
                "crates/gnomon/src/rerank/mod.rs": ["crates/gnomon/tests/embed.rs", "crates/gnomon/tests/rerank.rs"],
            }
        )
        path = self.checkout.write(
            "pr.diff",
            diff(
                "crates/gnomon/src/rerank/mod.rs",
                "crates/gnomon/src/embed/mod.rs",
                "crates/gnomon/src/embed/openai.rs",
            ),
        )

        code, commands, stderr = self.checkout.run_all("--in-diff", str(path))

        self.assertEqual(code, 0, stderr)
        picked = [[w for w in c if w.startswith(("--file=", "--cargo-arg=--test="))] for c in commands]
        self.assertEqual(
            picked,
            [
                [
                    "--file=crates/gnomon/src/embed/mod.rs",
                    "--file=crates/gnomon/src/embed/openai.rs",
                    "--cargo-arg=--test=embed",
                ],
                ["--file=crates/gnomon/src/rerank/mod.rs", "--cargo-arg=--test=embed", "--cargo-arg=--test=rerank"],
            ],
            "one command for each set of test files, the smallest set first",
        )

    def test_a_test_file_the_diff_removed_is_not_run(self):
        (self.checkout.root / "crates/gnomon/tests/rerank.rs").unlink()

        self.checkout.write_map(
            {
                "crates/gnomon/src/embed/mod.rs": [
                    "crates/gnomon/tests/embed.rs",
                    "crates/gnomon/tests/rerank.rs",
                ]
            }
        )

        code, _, cargo_args, stderr = self.run_diff(diff("crates/gnomon/src/embed/mod.rs"))

        self.assertEqual(code, 0, stderr)
        self.assertEqual(cargo_args, ["--package=gnomon", "--test=embed"])

    def test_a_source_file_the_map_does_not_name_runs_its_directorys_test_files(self):
        code, words, cargo_args, stderr = self.run_diff(diff("crates/gnomon/src/embed/local.rs"))

        self.assertEqual(code, 0, stderr)
        self.assertIn("--file=crates/gnomon/src/embed/local.rs", words)
        self.assertEqual(cargo_args, ["--package=gnomon", "--test=embed"])
        self.assertIn("the map gives no test file for crates/gnomon/src/embed/local.rs", stderr)

    def test_a_change_to_the_model_runs_its_tests_and_the_erasure_property_test(self):
        self.checkout.write("crates/gnomon/tests/erase_oracle.rs")
        self.checkout.write("crates/gnomon-model/tests/properties.rs")
        self.checkout.write_map(
            {
                "crates/gnomon-model/src/lib.rs": [
                    "crates/gnomon-model/tests/properties.rs",
                    "crates/gnomon/tests/erase_oracle.rs",
                ]
            }
        )

        code, words, cargo_args, stderr = self.run_diff(diff("crates/gnomon-model/src/lib.rs"))

        self.assertEqual(code, 0, stderr)
        self.assertIn("--file=crates/gnomon-model/src/lib.rs", words)
        self.assertEqual(
            cargo_args,
            ["--package=gnomon", "--package=gnomon-model", "--test=erase_oracle", "--test=properties"],
        )

    def test_a_diff_that_changes_no_mutated_source_runs_nothing(self):
        path = self.checkout.write(
            "pr.diff",
            diff("README.md", "crates/gnomon/tests/embed.rs", "crates/gnomon-node/src/lib.rs")
            + "diff --git a/crates/gnomon/src/gone.rs b/crates/gnomon/src/gone.rs\n"
            + "--- a/crates/gnomon/src/gone.rs\n+++ /dev/null\n@@ -1 +0,0 @@\n-old\n",
        )

        code, words, stderr = self.checkout.run("--in-diff", str(path))

        self.assertEqual((code, words), (0, []), stderr)
        self.assertIn("changes no source file of gnomon, gnomon-server, gnomon-model", stderr)

    def test_a_diff_without_the_a_and_b_prefixes_is_refused(self):
        # `git diff` writes i/ and w/ under diff.mnemonicPrefix, which
        # cargo-mutants reads as a diff that changes nothing.
        path = self.checkout.write("pr.diff", diff("x").replace("a/", "i/").replace("b/", "w/"))

        code, words, stderr = self.checkout.run("--in-diff", str(path))

        self.assertNotEqual(code, 0)
        self.assertIn("--src-prefix=a/ --dst-prefix=b/", stderr)

# Stands in for `cargo mutants`. STUB names each source file's mutants and the
# outcome of each that is not caught. It lists them, or writes the results of
# a run as cargo-mutants lays them out and exits with its code. Each run adds
# its arguments, its output directory and its mutants to calls.jsonl.
STUB = """#!/usr/bin/env python3
import json, os, re, sys
from pathlib import Path
stub = json.loads(os.environ["STUB"])
args = sys.argv[1:]
files = [a.removeprefix("--file=") for a in args if a.startswith("--file=")]
only = [a.removeprefix("--re=") for a in args if a.startswith("--re=")]
found = [
    {"name": name, "file": file}
    for file in files
    for name in stub["mutants"].get(file, [])
    if not only or any(re.search(o, name) for o in only)
]
if "--list" in args:
    if stub.get("refuse"):
        sys.exit("the diff does not match the tree")
    if "--json" in args and found:
        print(json.dumps(found))
    elif "--json" not in args:
        print("".join(m["name"] + "\\n" for m in found), end="")
    sys.exit(0)
results = Path(os.environ["CARGO_MUTANTS_OUTPUT"])
names = [m["name"] for m in found]
with open(Path(__file__).with_name("calls.jsonl"), "a") as calls:
    calls.write(json.dumps({"args": args, "out": str(results), "files": files, "names": names}) + "\\n")
out = results / "mutants.out"
out.mkdir(parents=True)
(out / "mutants.json").write_text(json.dumps(found))
broken = stub.get("broken", {})
code = next((broken[f] for f in files if f in broken), None)
outcomes = {n: stub.get("outcomes", {}).get(n, "caught") for n in names} if code is None else {}
for outcome in ("caught", "missed", "timeout", "unviable"):
    (out / f"{outcome}.txt").write_text("".join(f"{n}\\n" for n, o in outcomes.items() if o == outcome))
if code is None:
    code = 3 if "timeout" in outcomes.values() else 2 if "missed" in outcomes.values() else 0
sys.exit(code)
"""

EMBED = "crates/gnomon/src/embed/mod.rs"
RERANK = "crates/gnomon/src/rerank/mod.rs"


def mutants(source, count):
    """`count` mutants of `source`, named as cargo-mutants names them."""
    return [f"{source}:{n}:5: replace f -> Vec<(u8, u8)> with vec![({n}, 1)]" for n in range(1, count + 1)]


class Run(unittest.TestCase):
    """Runs of a diff against the stub: how the script calls cargo mutants, and
    what it reports."""

    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.checkout = Checkout(self.dir.name)
        for name in ("embed", "maintain", "rerank"):
            self.checkout.write(f"crates/gnomon/tests/{name}.rs")
        self.checkout.write_map(
            {
                EMBED: ["crates/gnomon/tests/embed.rs"],
                RERANK: ["crates/gnomon/tests/maintain.rs", "crates/gnomon/tests/rerank.rs"],
            }
        )
        self.diff = self.checkout.write("pr.diff", diff(EMBED, RERANK))
        self.checkout.write("bin/cargo", STUB).chmod(0o755)

    def tearDown(self):
        self.dir.cleanup()

    def script(self, *args, stub=None):
        env = {k: v for k, v in os.environ.items() if k != "CARGO_MUTANTS_OUTPUT"}
        env["PATH"] = f"{self.checkout.root / 'bin'}{os.pathsep}{env['PATH']}"
        env["STUB"] = json.dumps(stub)
        command = [sys.executable, str(SCRIPT), "--root", str(self.checkout.root), *args]
        return subprocess.run(command, capture_output=True, text=True, env=env)

    def calls(self):
        """The runs of cargo mutants since the last call of this."""
        path = self.checkout.root / "bin" / "calls.jsonl"
        lines = path.read_text().splitlines() if path.exists() else []
        path.unlink(missing_ok=True)
        return [json.loads(line) for line in lines]

    def run_then_report(self, *args, exit=0, **stub):
        run = self.script("--in-diff", str(self.diff), *args, stub=stub)
        self.assertEqual(run.returncode, exit, run.stderr)
        report = self.script("--report", *args)
        self.assertEqual(report.returncode, 0, report.stderr)
        return report.stdout

    # How a diff's mutants are run.

    def test_each_set_of_test_files_is_one_run_with_results_of_its_own(self):
        self.run_then_report(mutants={EMBED: mutants(EMBED, 2), RERANK: mutants(RERANK, 1)})

        calls = self.calls()
        self.assertEqual([c["files"] for c in calls], [[EMBED], [RERANK]], "the smallest set first")
        self.assertEqual([c["names"] for c in calls], [mutants(EMBED, 2), mutants(RERANK, 1)])
        self.assertEqual(len({c["out"] for c in calls}), 2)

    def test_a_set_of_test_files_with_no_mutant_is_not_run(self):
        # Its unmutated run alone can take ten minutes.
        self.run_then_report(mutants={EMBED: mutants(EMBED, 1)})

        self.assertEqual([c["files"] for c in self.calls()], [[EMBED]])

    def test_the_shards_split_the_diffs_mutants_evenly_and_test_each_once(self):
        for embed, rerank, count in ((9, 4, 4), (1, 9, 4), (2, 1, 4), (20, 3, 3), (0, 7, 2)):
            every = {EMBED: mutants(EMBED, embed), RERANK: mutants(RERANK, rerank)}
            shards = []
            for k in range(count):
                self.run_then_report("--shard", f"{k}/{count}", mutants=every)
                shards.append([name for call in self.calls() for name in call["names"]])

            with self.subTest(embed=embed, rerank=rerank, count=count):
                self.assertEqual(sorted(sum(shards, [])), sorted(every[EMBED] + every[RERANK]))
                sizes = [len(s) for s in shards]
                self.assertLessEqual(max(sizes) - min(sizes), 1, sizes)

    def test_a_dear_set_of_test_files_goes_to_as_few_shards_as_hold_it(self):
        # Each shard that takes a mutant of a set runs that set unmutated first.
        every = {EMBED: mutants(EMBED, 9), RERANK: mutants(RERANK, 3)}
        ran = []
        for k in range(3):
            self.run_then_report("--shard", f"{k}/3", mutants=every)
            ran.append([c["files"] for c in self.calls()])

        self.assertEqual(ran, [[[EMBED], [RERANK]], [[EMBED]], [[EMBED]]])

    def test_a_shard_takes_no_name_filter_of_cargo_mutants(self):
        # cargo-mutants runs what any --re matches, so the filter would add
        # mutants to the ones the shard names.
        for option in (["--re", "x"], ["--re=x"], ["-F", "x"], ["-Fx"]):
            run = self.script("--in-diff", str(self.diff), "--shard", "0/2", "--", *option, stub={"mutants": {}})

            self.assertNotEqual(run.returncode, 0)
            self.assertIn("--shard takes no --re", run.stderr)

    def test_a_shard_that_is_not_one_of_n_is_refused(self):
        for shard in ("4/4", "1", "a/b", "0/0", "-1/4"):
            run = self.script("--in-diff", str(self.diff), f"--shard={shard}", stub={"mutants": {}})

            self.assertNotEqual(run.returncode, 0, shard)
            self.assertIn("--shard", run.stderr)

    def test_list_names_each_sets_mutants_and_runs_none(self):
        every = {EMBED: mutants(EMBED, 2), RERANK: mutants(RERANK, 2)}

        run = self.script("--in-diff", str(self.diff), "--", "--list", stub={"mutants": every})
        shard = self.script("--in-diff", str(self.diff), "--shard", "0/2", "--", "--list", stub={"mutants": every})

        self.assertEqual(run.stdout.splitlines(), every[EMBED] + every[RERANK])
        self.assertIn("2 mutants, 1 test file", run.stderr)
        self.assertIn("2 mutants, 2 test files", run.stderr)
        self.assertEqual(shard.stdout.splitlines(), every[RERANK])
        self.assertEqual(self.calls(), [])

    # What it reports.

    def test_the_report_lists_the_survivors_and_timeouts_of_every_set(self):
        (killed, missed), (unviable, slow) = mutants(EMBED, 2), mutants(RERANK, 2)
        report = self.run_then_report(
            exit=3,
            mutants={EMBED: [killed, missed], RERANK: [unviable, slow]},
            outcomes={missed: "missed", slow: "timeout", unviable: "unviable"},
        )

        self.assertIn("1 survivor in the changed lines", report)
        self.assertIn(missed, report)
        self.assertIn("1 timeout", report)
        self.assertIn(slow, report)
        self.assertIn("1 killed, 1 survived, 1 timed out, 1 unviable", report)

    def test_a_survivor_in_the_first_set_is_the_exit_status_of_the_run(self):
        self.run_then_report(
            exit=2,
            mutants={EMBED: mutants(EMBED, 1), RERANK: mutants(RERANK, 1)},
            outcomes={mutants(EMBED, 1)[0]: "missed"},
        )

        self.assertEqual(len(self.calls()), 2, "the second set runs all the same")

    def test_a_run_that_killed_every_mutant_reports_no_survivors(self):
        report = self.run_then_report(mutants={EMBED: mutants(EMBED, 1)})

        self.assertIn("No survivors in the changed lines", report)

    def test_changed_lines_with_no_mutant_report_no_survivors(self):
        self.run_then_report(exit=2, mutants={EMBED: ["an earlier run's survivor"]}, outcomes={"an earlier run's survivor": "missed"})

        report = self.run_then_report(mutants={})

        self.assertIn("No survivors in the changed lines", report)
        self.assertNotIn("an earlier run's survivor", report)

    def test_a_shards_report_speaks_for_its_shard_alone(self):
        report = self.run_then_report("--shard", "1/4", mutants={EMBED: mutants(EMBED, 4)})

        self.assertIn("## Mutation testing, shard 1/4", report)
        self.assertIn("No survivors in this shard", report)
        self.assertNotIn("No survivors in the changed lines", report)

    def test_a_run_that_failed_does_not_report_no_survivors(self):
        # Exit 4: the tests failed on the unmutated tree. The other set's
        # mutants are tested all the same.
        report = self.run_then_report(
            exit=4,
            mutants={EMBED: mutants(EMBED, 3), RERANK: mutants(RERANK, 2)},
            broken={EMBED: 4},
        )

        self.assertIn("did not finish", report)
        self.assertIn("exited with 4", report)
        self.assertIn("3 of 5 mutants were not tested", report)
        self.assertIn("2 killed", report)
        self.assertNotIn("No survivors", report)

    def test_a_run_that_was_stopped_reports_what_it_found_so_far(self):
        # A step timeout kills the runner in its second set.
        survivor = mutants(EMBED, 1)[0]
        for shard, where in (([], ""), (["--shard", "0/1"], " of this shard")):
            self.run_then_report(
                *shard,
                exit=2,
                mutants={EMBED: mutants(EMBED, 2), RERANK: mutants(RERANK, 3)},
                outcomes={survivor: "missed"},
            )
            (self.checkout.root / "target/mutants.diff/1/exit").unlink()
            results = self.checkout.root / "target/mutants.diff/1/mutants.out"
            (results / "caught.txt").write_text(mutants(RERANK, 1)[0] + "\n")

            report = self.script("--report", *shard).stdout

            self.assertIn("did not finish", report)
            self.assertIn("was stopped", report)
            self.assertIn(survivor, report)
            self.assertIn(f"2 of 5 mutants{where} were not tested", report)

    def test_a_set_the_run_never_reached_counts_as_not_tested(self):
        self.run_then_report(mutants={EMBED: mutants(EMBED, 2), RERANK: mutants(RERANK, 3)})
        shutil.rmtree(self.checkout.root / "target/mutants.diff/1")

        self.assertIn("3 of 5 mutants were not tested", self.script("--report").stdout)

    def test_a_refused_diff_leaves_no_earlier_result_to_report(self):
        whole = self.diff.read_text()
        for refusal in ("the script", "cargo mutants"):
            self.diff.write_text(whole)
            self.run_then_report(mutants={EMBED: mutants(EMBED, 1)})
            if refusal == "the script":
                self.diff.write_text(diff("x").replace("a/", "i/").replace("b/", "w/"))
            run = self.script("--in-diff", str(self.diff), stub={"mutants": {}, "refuse": True})
            self.assertNotEqual(run.returncode, 0, refusal)

            report = self.script("--report").stdout

            self.assertIn("did not finish", report, refusal)
            self.assertNotIn("No survivors", report, refusal)

    def test_a_later_sweep_leaves_the_diff_runs_results_as_they_were(self):
        report = self.run_then_report(mutants={EMBED: mutants(EMBED, 1)})
        self.script("crates/gnomon/src/embed", stub={"mutants": {EMBED: mutants(EMBED, 1)}, "broken": {EMBED: 4}})

        self.assertEqual(self.calls()[-1]["out"], str(self.checkout.root.resolve() / "target"))
        self.assertEqual(self.script("--report").stdout, report)


if __name__ == "__main__":
    unittest.main()
