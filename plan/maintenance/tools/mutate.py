#!/usr/bin/env python3
"""Run mutation rows from any phase using one matcher and one runner.

Copies the repository into a scratch directory, and there, for each mutation in the
JSON list: runs its test unmutated (it must pass and run at least one test), applies the
`old`/`new` replacement in `file`, runs the test again, expects it to FAIL, then restores
the file. Rust `.rs` anchors match lexer tokens while ignoring whitespace between tokens;
strings remain exact and comments match with internal whitespace collapsed. Other files
use exact substrings. An optional `scope` uniquely names a Rust block by text before its
first following balanced `{ ... }`; it limits both `old` and `old2`. A row may add a second
replacement as `old2` / `new2`, and a `features` list (cargo features of the row's crate, for
example `["uhd"]`, which needs libuhd: the remote image has it) that its build and tests get as `--features`. The working tree is never modified. A mutation with a
`python` field
instead runs that unittest id (for example `test_easy_api.EasyApi.test_ea_17_two_channels_round_trip`)
from the scratch copy's `python/tests`, with the interpreter in `EZSDR_PYTHON` (default: this
one) and the scratch copy's `ezsdr-server`, built first.

Usage (from the repository root):
    python3 plan/maintenance/tools/mutate.py plan/maintenance/tools/mutations.json <scratch-dir> [H01 H02 ...]
    python3 plan/maintenance/tools/mutate.py --batch <manifest.json> <scratch-dir>

`--batch` runs the rows of several lists in one scratch copy, with one baseline cache and one Cargo target
(`remote_mutate.py` starts one per shard). The manifest is a JSON list of `{"json": <mutations.json>,
"ids": [<row id>, ...] (all rows when absent; an empty list is refused), "log": <file>}`; each list's `EZSDR-ROW` lines and free-text lines
go to its own `log`, in the form the single-list run prints. Rows are grouped by test target; for each target
every baseline runs first, on the unmutated tree, and then its rows run grouped by file: it is the baselines-first order, not the
file grouping, that avoids a rebuild (a restored file is newer than its build) before each baseline. Every write of a file bumps its mtime, as always.

The scratch directory must lie outside the repository. If it exists it must be one this
script created (it holds the marker file `.ezsdr-mutation-scratch`); anything else is
refused and nothing is deleted.

Prints per mutation a line `M01 <name>: killed` (or `killed (bound)`, `SURVIVED`, `ERROR`,
`NOT FOUND[: reason]`, `COMPILE ERROR`, `BASELINE FAILED`) and, first, the line a runner reads:
`EZSDR-ROW {"id": ..., "outcome": ..., "real_clock": ..., "declared": ..., "reruns": ..., "why": ...}` (`why` only for `ERROR` and `killed (bound)`: `build timeout`, `test timeout`,
`infra marker`, `signal`, `no test result line`, `no test ran`, `real-clock row without a bound declaration`, or `re-run unsettled` for two timing-marked re-runs; otherwise the decisive re-run's own reason; a fixed field, so a row's
name cannot be read as a result: #91; `declared` is whether the row says `"kill": "bound"`). Exits 1 unless every selected mutation is killed.
A mutation recorded as equivalent carries an `equivalent` field saying why no test
can kill it in this tree; it must survive, and prints `equivalent (survived)` (spec 20,
Appendix A: F24 once VF-4 is in).

A row is `killed` only when the output shows a test failure (`test result: FAILED`, Python
`FAILED (`) with no `EZSDR-INFRA:` marker and no Cargo `(signal:`. A marker, a test timeout, a
signal, a failure with no `test result:` line, and a build timeout are `ERROR`: the mutant was not
shown to be caught. A row with `"kill": "bound"` declares that its only kill is a real-time bound; the
marker and the test timeout then give `killed (bound)`, which the gate counts. A failure whose tests all
carry an `EZSDR-TIMING:` marker (matched by name, not by count) and where nothing else went wrong (no infra marker, no
signal, no build error) is re-run one at a time while the mutant is applied (at most twice each): a re-run that fails
without the marker is conclusive and kills, a marker-free pass does not, two markers are `ERROR`; any other re-run
result is kept and stops the attempts.
The baseline of each row runs with `EZSDR_REAL_CLOCK_PROBE` set and `--show-output`, to find the rows
that select a real-clock FakeDevice test (`real_clock`). A row whose baseline is marked real-clock and that does not declare
`"kill": "bound"` is `ERROR` (`real-clock row without a bound declaration`) whatever its outcome: killed, survived, or recorded as
equivalent (note 51 §6.5: a real clock is the one input the host's load can move, so a kill or a survival there is not shown to be
the mutant's doing); an `ERROR` that has another reason keeps it, and `BASELINE FAILED` stays a baseline failure. The mark belongs to
the baseline key and the declaration to the row, so two rows that share a baseline are judged each by its own declaration. On an
`equivalent` row the declaration only classifies its filter: nothing is killed. The baseline is judged like a mutated run: a failure whose tests all
carry an `EZSDR-TIMING:` marker is re-run alone (at most twice each) and the baseline is good when a re-run passes marker-free;
its re-runs are counted in the `reruns` of the first row that uses it. A build runs with `CARGO_PROFILE_DEV_DEBUG=0` (no test reads debug info).

Mutant schemata (Stage 2, enabled by default; disable with `--no-schema` or `EZSDR_MUTATE_SCHEMA=0`):
for each Rust `(crate, features, test_bin)` target with at least two switchable rows, `schema.py`
combines eligible `.rs` rows into one compiled binary switched via `EZSDR_MUTANT=<id>` and restores
the clean `.rs` files on disk before executing the built test binary directly. `kill: "bound"` rows,
rows whose baseline carries `real_clock`, `equivalent` rows, and rows in `SOURCE_SCAN_BINS` (a time
saver; restoring clean files and fallback also protect source scans) always run textually. Any schema
row that yields `SURVIVED` or a non-`UNDECLARED` `ERROR` falls back to textual `run_one`, and all
paths share the single verdict function `evaluate_row`. Mutants always run serially (`jobs = 1`).
With `EZSDR_MUTATE_NOOP=1` (used by `remote_mutate.py --noop-schema`), every row is tested with
`new := old` (`new2 := old2`) and emits a free-text `EZSDR-SCHEMA-PHASE {...}` line before fallback
to prove zero schema-induced false kills at full load.

`--self-test` checks the verdict table, the re-run rule, direct-binary normalization, and schema
fallback on strings. `--e2e <scratch-dir>` runs the `infra_fixture_*` tests of
`crates/ezsdr-radio-uhd/tests/infra_fixtures/` through `cargo_test()` (plus a direct-binary parity
check) and prints `EZSDR-E2E {...}` per case; run it through `remote_mutate.py --e2e`, in the
mutation image. Standard library only.
"""
import contextlib
import io
import json
import os
import re
import shutil
import signal
import subprocess
import sys
sys.dont_write_bytecode = True
import tempfile
import anchor
import schema

IGNORED = {".git", "target", "v3", "tmp", ".cargo", "ezsdr-runs", ".claude"}
MARKER = ".ezsdr-mutation-scratch"


def refuse(message):
    print(f"refused: {message}")
    sys.exit(2)


def prepare_scratch(root, scratch):
    root = os.path.realpath(root)
    parent = os.path.realpath(os.path.dirname(scratch.rstrip(os.sep)) or ".")
    scratch = os.path.join(parent, os.path.basename(scratch.rstrip(os.sep)))
    if os.path.commonpath([root, scratch]) in (root, scratch):
        refuse(f"the scratch directory {scratch} is the repository, inside it, or contains it")
    if os.path.exists(scratch):
        if not os.path.isfile(os.path.join(scratch, MARKER)):
            refuse(f"{scratch} exists and was not created by this script (no {MARKER})")
        shutil.rmtree(scratch)

    def ignore(directory, names):
        if os.path.realpath(directory) != root:
            return []
        return [name for name in names if name in IGNORED]

    # Fresh timestamps (shutil.copy, not copytree's default copy2): Cargo judges freshness
    # by mtime, so a copy that keeps old timestamps reuses whatever another copy last built
    # in the shared target directory, mutated builds included (Phase 5 Review F, P1-4).
    shutil.copytree(root, scratch, ignore=ignore, copy_function=shutil.copy)
    open(os.path.join(scratch, MARKER), "w").close()
    return scratch


# A build may take minutes on a cold target; the tests themselves take well under a
# minute (the slowest, 35 s). A mutant that hangs is killed after TEST_TIMEOUT, not after
# the build's allowance (G16 and G21 used to cost 15 minutes each).
BUILD_TIMEOUT, TEST_TIMEOUT = 900, 180


def run(command, cwd, env, timeout):
    """`subprocess.run` whose timeout kills the whole process group: cargo's test
    binary, not only cargo, which would leave a hung mutant spinning (Phase 7, G16)."""
    process = subprocess.Popen(command, cwd=cwd, env=env, stdout=subprocess.PIPE,
                               stderr=subprocess.PIPE, text=True, start_new_session=True)
    try:
        stdout, stderr = process.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        os.killpg(process.pid, signal.SIGKILL)
        process.communicate()
        raise
    return subprocess.CompletedProcess(command, process.returncode, stdout, stderr)


class Ran:
    """What one `cargo_test` saw: the exit code (None after a timeout), the output of both streams,
    and which timeout fired (`"build"` or `"test"`)."""

    def __init__(self, returncode, output, timeout=None):
        self.returncode, self.output, self.timeout = returncode, output, timeout


def timed(command, cwd, env, timeout, phase):
    try:
        done = run(command, cwd, env, timeout)
    except subprocess.TimeoutExpired:
        return Ran(None, "", phase)
    return Ran(done.returncode, done.stdout + done.stderr)


def test_command(mutation):
    """The `cargo test` a row's baseline, mutated run and re-runs share; its optional `features` list becomes `--features a,b`."""
    # `test_bin: "lib"` names the crate's own unit tests (`--lib`).
    target = ["--lib"] if mutation["test_bin"] == "lib" else ["--test", mutation["test_bin"]]
    features = ["--features", ",".join(mutation["features"])] if mutation.get("features") else []
    return ["cargo", "+stable", "test", "-q", "-p", mutation["crate"], *features, *target, mutation["filter"]]


def _schema_build_command(mutation):
    target = ["--lib"] if mutation["test_bin"] == "lib" else ["--test", mutation["test_bin"]]
    features = ["--features", ",".join(mutation["features"])] if mutation.get("features") else []
    return ["cargo", "+stable", "test", "-p", mutation["crate"], *features, *target, "--no-run", "--message-format=json"]


def parse_build_json(output, crate, test_bin):
    """Extract `(exe_path, error_spans, rendered_errors)` from `cargo test --no-run --message-format=json`."""
    exe, error_spans, rendered = None, [], []
    want_lib, lib_name = test_bin == "lib", crate.replace("-", "_")
    for line in output.splitlines():
        if not line.startswith("{"):
            continue
        try:
            msg = json.loads(line)
        except ValueError:
            continue
        reason = msg.get("reason")
        if reason == "compiler-artifact" and msg.get("executable") and msg.get("profile", {}).get("test"):
            target = msg.get("target", {})
            kinds = target.get("kind", [])
            if (want_lib and "lib" in kinds and target.get("name") == lib_name) or (not want_lib and "test" in kinds and target.get("name") == test_bin):
                exe = msg["executable"]
        elif reason == "compiler-message":
            m = msg.get("message", {})
            if m.get("level") == "error":
                if m.get("rendered"):
                    rendered.append(m["rendered"])
                for sp in m.get("spans", []):
                    error_spans.append((sp.get("file_name", ""), sp.get("line_start", 0), sp.get("line_end", 0)))
    return exe, error_spans, "".join(rendered)


def build_test_exe(scratch, env, mutation):
    """Compile a Rust test target once and return `(exe_path, Ran, error_spans)` (`exe_path` is None on failure/timeout)."""
    build = timed(_schema_build_command(mutation), scratch, env, BUILD_TIMEOUT, "build")
    if build.timeout:
        return None, build, []
    exe, error_spans, rendered = parse_build_json(build.output, mutation["crate"], mutation["test_bin"])
    if build.returncode != 0:
        return None, Ran(build.returncode, rendered + "\n" + build.output), error_spans
    return exe, build, error_spans


def format_exe_result(exe, returncode, output, mutation):
    """Normalize a direct test-binary result so `verdict()`, `failed_tests()` and `rerunnable()` see cargo's exact contract."""
    if returncode < 0:
        output += f"\nerror: test failed\n  process didn't exit successfully: `{exe}` (signal: {-returncode})\n"
        return Ran(101, output)
    if returncode != 0 and "test result: FAILED" in output:
        target_flag = "--lib" if mutation["test_bin"] == "lib" else f"--test {mutation['test_bin']}"
        if output and not output.endswith("\n"):
            output += "\n"
        output += f"error: test failed, to rerun pass `-p {mutation['crate']} {target_flag}`\n"
    return Ran(returncode, output)


def run_test_exe(exe, scratch, env, mutation, show_output=False):
    """Run an already-built Rust test binary directly (used by mutant schemata after clean `.rs` files are restored)."""
    flags = (["--exact", "--test-threads=1"] if mutation.get("exact") else []) + (["--show-output"] if show_output else [])
    filt = [mutation["filter"]] if mutation.get("filter") else []
    command = [exe, "-q", *filt, *flags]
    crate_dir = os.path.join(scratch, "crates", mutation["crate"])
    cwd = crate_dir if os.path.isdir(crate_dir) else scratch
    run_env = dict(env, CARGO_MANIFEST_DIR=cwd)
    ran = timed(command, cwd, run_env, TEST_TIMEOUT, "test")
    return ran if ran.timeout else format_exe_result(exe, ran.returncode, ran.output, mutation)


def cargo_test(scratch, env, mutation, show_output=False):
    if "python" in mutation:
        return python_test(scratch, env, mutation)
    command = test_command(mutation)
    build = timed([*command, "--no-run"], scratch, env, BUILD_TIMEOUT, "build")
    if build.timeout or build.returncode != 0:
        return build
    # A serial, exact re-run of one test (the `EZSDR-TIMING:` rule) goes through here too.
    flags = (["--exact", "--test-threads=1"] if mutation.get("exact") else []) + (["--show-output"] if show_output else [])
    return timed([*command, *(["--", *flags] if flags else [])], scratch, env, TEST_TIMEOUT, "test")


def python_test(scratch, env, mutation):
    try:
        build = subprocess.run(["cargo", "+stable", "build", "-q", "-p", "ezsdr-server"], cwd=scratch,
                               env=env, capture_output=True, text=True, timeout=BUILD_TIMEOUT)
    except subprocess.TimeoutExpired:
        return Ran(None, "", "build")
    if build.returncode != 0:
        return Ran(build.returncode, build.stdout + build.stderr)
    server = os.path.join(env["CARGO_TARGET_DIR"], "debug", "ezsdr-server")
    python = os.environ.get("EZSDR_PYTHON", sys.executable)
    command = [python, "-m", "unittest", mutation["python"]]
    run_env = dict(env, EZSDR_SERVER=server, PYTHONDONTWRITEBYTECODE="1")
    return timed(command, os.path.join(scratch, "python", "tests"), run_env, TEST_TIMEOUT, "test")


def ran_tests(output):
    cargo = sum(int(n) for n in re.findall(r"test result: ok\. (\d+) passed", output))
    python = sum(int(n) for n in re.findall(r"^Ran (\d+) tests?", output, re.MULTILINE))
    return cargo + (python if "\nOK" in output else 0) > 0


INFRA, SIGNAL = "EZSDR-INFRA:", "(signal:"
FAILURE_LINE = re.compile(r"test result: FAILED|^FAILED \(", re.MULTILINE)
TIMING = re.compile(r"EZSDR-TIMING: (\S+) (\S+) (\S+): ")
REAL_CLOCK = "EZSDR-CLASS: real-clock"
UNDECLARED = "real-clock row without a bound declaration"
RERUNS = 2


def verdict(ran, bound=False):
    """The outcome of one test invocation, from its output (note 51 §6.3). Never `killed` for anything
    but a test failure that no marker and no signal explains."""
    if ran.timeout == "build":
        return "ERROR"
    if "could not compile" in ran.output:
        return "COMPILE ERROR"
    if ran.timeout == "test" or INFRA in ran.output:
        return "killed (bound)" if bound else "ERROR"
    if ran.returncode == 0:
        return "SURVIVED"
    return "killed" if FAILURE_LINE.search(ran.output) and SIGNAL not in ran.output else "ERROR"


def why(ran, outcome):
    """Why a row is `ERROR` or `killed (bound)`, for the row line (empty otherwise)."""
    if outcome not in ("ERROR", "killed (bound)"):
        return ""
    return ("build timeout" if ran.timeout == "build" else "test timeout" if ran.timeout == "test" else "infra marker" if INFRA in ran.output
            else "signal" if SIGNAL in ran.output else "no test ran" if ran.returncode == 0 else "no test result line")


def timing_tests(output):
    """The `(package, test binary, test path)` of each `EZSDR-TIMING:` marker, once, in order."""
    return list(dict.fromkeys(TIMING.findall(output)))


def failed_count(output):
    return sum(int(n) for n in re.findall(r"test result: FAILED\. \d+ passed; (\d+) failed", output))


CARGO_FAILED = re.compile(r"^error: test failed, to rerun pass `-p (\S+) ([^`]*)`\n", re.MULTILINE)


def failed_tests(output):
    """The `(package, test binary, test path)` of the failed tests, from `test x ... FAILED` lines and from the `failures:` list
    of a quiet run. A binary's package and name come from cargo's `error: test failed, to rerun pass` line that closes its
    output (`--test b` gives `b`, `--lib` gives `--lib`); a failure after the last such line has `None` for both, so no marker matches it."""
    parts = CARGO_FAILED.split(output)
    owners = [(package, target.removeprefix("--test ")) for package, target in zip(parts[1::3], parts[2::3])] + [(None, None)]
    failed = set()
    for text, (package, binary) in zip(parts[0::3], owners):
        listed = [name for block in re.findall(r"^failures:\n((?:    \S+\n)+)\n", text, re.MULTILINE) for name in block.split()]
        failed |= {(package, binary, name) for name in set(re.findall(r"^test (\S+) \.\.\. FAILED$", text, re.MULTILINE)) | set(listed)}
    return failed


def rerunnable(output):
    """The timing-marked tests to re-run, or `[]` when the failure is not wholly timing (note 51 Q16 b''): every failed test
    must be named and carry a marker for its own package, binary and path, and nothing else may be wrong anywhere in the output: no
    infra marker, no signal (another test binary's included), no build error, no test binary that ended without a `test result: FAILED` line."""
    names, marked = failed_tests(output), timing_tests(output)
    if (not names or failed_count(output) > len(names) or not names <= set(marked) or INFRA in output or SIGNAL in output
            or "could not compile" in output or output.count("error: test failed") != output.count("test result: FAILED")):
        return []
    return [test for test in marked if test in names]


def settle_test(test, rerun, bound=False):
    """Re-runs one timing-marked test alone, at most `RERUNS` times, and returns `(result, last Ran, attempts)`. `result` is
    `SURVIVED` for a marker-free pass, `unsettled` when every attempt was timing-marked, otherwise the first conclusive
    `verdict` of an attempt (a failure without the marker, a signal, a timeout, an infra marker ...), which stops at once."""
    for attempt in range(1, RERUNS + 1):
        again = rerun(*test)
        result = verdict(again, bound)
        if result == "SURVIVED":
            if not ran_tests(again.output):
                return "ERROR", again, attempt
            if not timing_tests(again.output):
                return "SURVIVED", again, attempt
        elif not (result == "killed" and timing_tests(again.output)):
            return result, again, attempt
    return "unsettled", again, RERUNS


def judge(ran, bound, rerun):
    """`(outcome, number of re-runs, why)`: `verdict`, then the re-run rule for a failure whose tests all carry a timing marker.
    `rerun(package, binary, path)` runs one test alone and returns a `Ran`."""
    outcome = verdict(ran, bound)
    tests = rerunnable(ran.output) if outcome == "killed" else []
    reruns, unsettled = 0, False
    for test in tests:
        result, again, attempts = settle_test(test, rerun, bound)
        reruns += attempts
        if result == "unsettled":
            unsettled = True
        elif result != "SURVIVED":
            return result, reruns, why(again, result)
    if tests:
        return ("ERROR", reruns, "re-run unsettled") if unsettled else ("SURVIVED", reruns, "")
    return outcome, 0, why(ran, outcome)


def row_line(row_id, outcome, real_clock, reruns, reason="", declared=False):
    fields = {"id": row_id, "outcome": outcome, "real_clock": real_clock, "declared": declared, "reruns": reruns}
    return "EZSDR-ROW " + json.dumps(dict(fields, why=reason) if reason else fields)


BASELINES = {}  # key -> [good, real_clock, re-runs not yet counted in a row]
ORIGINALS = {}


def exact_rerun(scratch, env, features=None, exe=None):
    if exe is not None:
        return lambda package, binary, path: run_test_exe(
            exe, scratch, env, {"crate": package, "test_bin": binary, "filter": path, "exact": True, "features": features}
        )
    return lambda package, binary, path: cargo_test(scratch, env, {"crate": package, "test_bin": binary, "filter": path, "exact": True, "features": features})


# Time-saver only: these test binaries primarily scan `.rs` files on disk (restoring clean files and SURVIVED fallback
# already protect verdicts, so skipping schemata here avoids wasted builds).
SOURCE_SCAN_BINS = {"governance", "kernel_surface"}
# Test functions that compile-time `include_str!` a `.rs` file: restoring clean files on disk after build
# cannot undo a compile-time `include_str!` baked into the schema binary, so route any row whose filter
# substring-matches one of these tests on the same `(crate, test_bin)` target textually up front.
SOURCE_SCAN_TESTS = {
    ("ezsdr-radio-uhd", "lib"): (
        "uhd::ffi_tests::uhd_every_uhd_return_code_is_classified_by_check_with",
        "uhd::replay_tests::rp2_u03_the_guard_is_in_every_function",
        "uhd::replay_tests::rp2_u05_the_header_and_the_declarations_agree",
        "uhd::replay_tests::rp2_u06_free_is_once_and_zeroes_the_handle",
    ),
    ("ezsdr-radio-uhd", "uhd_api"): ("ur_03_the_declared_pps_functions_match_the_installed_header",),
    ("ezsdr-acceptance", "example_server"): ("f3_6_the_example_binary_has_the_failstop_of_the_shipped_one",),
    ("ezsdr-acceptance", "v58"): ("v58_10_experiments_name_no_mock_type",),
}
SCHEMA_MAX_RETRIES = 3


def _hits_source_scan(mutation):
    """True when `mutation` runs a source-scanning test binary or a filter substring-matching an `include_str!` test."""
    if mutation.get("test_bin") in SOURCE_SCAN_BINS:
        return True
    tests = SOURCE_SCAN_TESTS.get((mutation.get("crate"), mutation.get("test_bin")), ())
    flt = mutation.get("filter", "")
    return any(flt in name for name in tests)


def schema_enabled(env):
    return env.get("EZSDR_MUTATE_SCHEMA", "1") != "0"


def noop_mode(env):
    return env.get("EZSDR_MUTATE_NOOP", "0") == "1"


def attribute_schema_errors(error_spans, file_ranges):
    """Map `rustc` error `(file_name, line_start, line_end)` spans back to offending schema mutant IDs."""
    bad = set()
    for fn, l1, l2 in error_spans:
        for rel_file, ranges in file_ranges.items():
            if fn == rel_file or fn.endswith("/" + rel_file):
                for mid, (a, b) in ranges.items():
                    if a <= l2 and l1 <= b:
                        bad.add(mid)
    return bad


def evaluate_row(mutation, entry, ran, rerun_fn, consume_baseline=True):
    """The ONE verdict function shared by textual Rust, schema Rust and Python rows.
    Returns `(outcome, real_clock, reruns, why, declared)`. Consumes `entry[2]` (pending baseline re-runs)
    only when `consume_baseline` is True, so a schema fallback preserves baseline re-runs for the final verdict."""
    declared = mutation.get("kill") == "bound"
    _ok, real_clock, baseline_reruns = entry
    if consume_baseline:
        entry[2] = 0
    outcome, reruns, reason = judge(ran, declared, rerun_fn)
    if real_clock and not declared and outcome in ("killed", "SURVIVED"):
        outcome, reason = "ERROR", UNDECLARED
    return outcome, real_clock, (baseline_reruns if consume_baseline else 0) + reruns, reason, declared


def check_row(mutation):
    """The `NOT FOUND` outcome of a malformed row, or None."""
    if mutation.get("kill") not in (None, "bound"):
        return f"NOT FOUND: unknown \"kill\" value {mutation['kill']!r}"
    features = mutation.get("features")
    if features is not None and not (isinstance(features, list) and features and all(isinstance(f, str) for f in features)):
        return f"NOT FOUND: \"features\" must be a non-empty list of cargo features, not {features!r}"
    return None


def target_key(mutation):
    """What one build serves: rows with the same key share a cargo test target (`run_rows` groups by it)."""
    return "python" if "python" in mutation else (mutation["crate"], str(mutation.get("features")), mutation["test_bin"])


def baseline_key(mutation):
    """What one baseline serves: a Python test, or crate, features, test target and filter (`remote_mutate.py` packs shards by it)."""
    return mutation["python"] if "python" in mutation else (*target_key(mutation), mutation["filter"])


def _read_original(scratch, rel_file):
    if rel_file not in ORIGINALS:
        ORIGINALS[rel_file] = open(os.path.join(scratch, rel_file), encoding="utf-8").read()
    return ORIGINALS[rel_file]


def baseline(scratch, env, mutation, runner=None, rerun_exe=None, cache=None):
    """The row's baseline, `[good, real_clock, pending re-runs]`, run once per key in `cache` (default `BASELINES`).
    It goes through `judge` like a mutated run (a timing-marked baseline is re-run alone); `evaluate_row` adds its
    pending re-runs to the first final row that uses it. Schemata pass a separate per-target `cache` so textual
    fallback rows (including `kill: bound` and `real_clock`) always establish an uninstrumented baseline in `BASELINES`."""
    store = BASELINES if cache is None else cache
    features = mutation.get("features")
    key = baseline_key(mutation)
    if key not in store:
        run_fn = runner or cargo_test
        ran = run_fn(scratch, dict(env, EZSDR_REAL_CLOCK_PROBE="1"), mutation, show_output=True)
        outcome, reruns, _ = judge(ran, False, exact_rerun(scratch, env, features, exe=rerun_exe))
        store[key] = [outcome == "SURVIVED" and (reruns > 0 or ran_tests(ran.output)), REAL_CLOCK in ran.output, reruns]
    return store[key]


def run_one(scratch, env, mutation):
    """Textual verdict of a row, `(outcome, real_clock, reruns, why, declared)` (`declared`: it says `"kill": "bound"`):
    its baseline (cached; `run_rows` has run it already), the mutated run, `evaluate_row`."""
    if bad := check_row(mutation):
        return bad, False, 0, "", False
    declared = mutation.get("kill") == "bound"
    entry = baseline(scratch, env, mutation)
    ok, real_clock, baseline_reruns = entry
    if not ok:
        entry[2] = 0
        return "BASELINE FAILED", real_clock, baseline_reruns, "", declared
    path = os.path.join(scratch, mutation["file"])
    original = _read_original(scratch, mutation["file"])
    try:
        mutated = anchor.apply(original, mutation)
    except anchor.AnchorError as error:
        return f"NOT FOUND: {error}", real_clock, 0, "", declared
    open(path, "w", encoding="utf-8").write(mutated)
    try:
        ran = cargo_test(scratch, env, mutation)
        return evaluate_row(mutation, entry, ran, exact_rerun(scratch, env, mutation.get("features")), consume_baseline=True)
    finally:
        open(path, "w", encoding="utf-8").write(original)


def _emit_excluded(item, reason):
    print("EZSDR-SCHEMA-EXCLUDED " + json.dumps({"id": item["mutation"].get("id", ""), "reason": reason}),
          file=item.get("out", sys.stdout), flush=True)


def _run_schema_target(scratch, env, group, emit):
    """Compile switchable `.rs` rows of one Rust target into one binary switched via `EZSDR_MUTANT` (serially, jobs=1).
    `kill: "bound"`, `real_clock`, `equivalent`, `SOURCE_SCAN_BINS`, non-`.rs`, bad-anchor, unswitchable, rustc-excluded,
    failed-baseline, and `SURVIVED`/non-`UNDECLARED` `ERROR` rows fall back to textual `run_one` (returned as a list).
    Switch-0 baselines live in a per-target `schema_baselines` cache separate from `BASELINES`; any executed reruns
    (baseline or mutant) are transferred via `item["prior_reruns"]` on fallback so no rerun is ever dropped or double-counted."""
    is_noop = noop_mode(env)
    if not group or "python" in group[0]["mutation"] or group[0]["mutation"]["test_bin"] in SOURCE_SCAN_BINS:
        if is_noop:
            reason = "source_scan" if (group and group[0]["mutation"].get("test_bin") in SOURCE_SCAN_BINS) else "ineligible"
            for item in group:
                _emit_excluded(item, reason)
        return list(group)

    candidates, fallback = [], []
    for item in group:
        m = item["mutation"]
        if _hits_source_scan(m):
            if is_noop:
                _emit_excluded(item, "source_scan")
            fallback.append(item)
            continue
        if check_row(m) or not m["file"].endswith(".rs") or "equivalent" in m or m.get("kill") == "bound":
            if is_noop:
                _emit_excluded(item, "ineligible")
            fallback.append(item)
            continue
        try:
            anchor.apply(_read_original(scratch, m["file"]), m)
        except anchor.AnchorError:
            if is_noop:
                _emit_excluded(item, "ineligible")
            fallback.append(item)
            continue
        candidates.append(item)

    if len(candidates) < 2:
        if is_noop:
            for item in candidates:
                _emit_excluded(item, "too_few_candidates")
        return list(group)

    id_to_item, by_file = {}, {}
    for mid, item in enumerate(candidates, 1):
        id_to_item[mid] = item
        by_file.setdefault(item["mutation"]["file"], []).append((mid, item["mutation"]))

    excluded, included, exe = set(), set(), None
    stop_reason = "build_failed"
    sample_mut = candidates[0]["mutation"]
    for _ in range(SCHEMA_MAX_RETRIES):
        file_ranges, included, modified_files = {}, set(), []
        try:
            for rel_file, fitems in by_file.items():
                active = [(mid, m) for mid, m in fitems if mid not in excluded]
                if not active:
                    continue
                new_text, inc, lranges = schema.build_file_schema(_read_original(scratch, rel_file), active)
                if inc:
                    included |= inc
                    file_ranges[rel_file] = lranges
                    modified_files.append(rel_file)
                    with open(os.path.join(scratch, rel_file), "w", encoding="utf-8") as f:
                        f.write(new_text)
            if len(included) < 2:
                exe = None
                stop_reason = "too_few_candidates"
                break
            exe, build, error_spans = build_test_exe(scratch, env, sample_mut)
        finally:
            # Restore clean `.rs` files on disk BEFORE running tests (protects source-scanning tests and scratch cleanliness).
            for rel_file in modified_files:
                with open(os.path.join(scratch, rel_file), "w", encoding="utf-8") as f:
                    f.write(ORIGINALS[rel_file])

        if exe and not build.timeout and build.returncode == 0:
            stop_reason = ""
            break
        bad = attribute_schema_errors(error_spans, file_ranges)
        if not bad:
            exe = None
            stop_reason = "build_failed"
            break
        excluded |= bad
        exe = None

    if not exe or not included:
        if is_noop:
            for mid, item in id_to_item.items():
                if mid in excluded:
                    _emit_excluded(item, "rustc_excluded")
                elif mid not in included:
                    _emit_excluded(item, "unswitchable")
                else:
                    _emit_excluded(item, stop_reason or "build_failed")
        return list(group)

    for mid, item in id_to_item.items():
        if mid not in included:
            if is_noop:
                _emit_excluded(item, "rustc_excluded" if mid in excluded else "unswitchable")
            fallback.append(item)

    # Run switch-off baselines (EZSDR_MUTANT=0) serially on the schema binary in a separate `schema_baselines`
    # cache so textual fallback always establishes an uninstrumented baseline in `BASELINES` (and shared failing
    # schema baselines run once per key, never repeated per row).
    schema_baselines = {}
    base_env = dict(env, EZSDR_MUTANT="0")
    exe_runner = lambda sc, e, mut, show_output=False: run_test_exe(exe, sc, e, mut, show_output=show_output)
    for mid in sorted(included):
        baseline(scratch, base_env, id_to_item[mid]["mutation"], runner=exe_runner, rerun_exe=exe, cache=schema_baselines)

    for mid in sorted(included):
        item = id_to_item[mid]
        m = item["mutation"]
        k = baseline_key(m)
        entry = schema_baselines.get(k)
        # Opus M1: failed switch-0 baseline or real-clock baseline always goes to textual fallback on an uninstrumented binary.
        if entry is None or not entry[0] or entry[1]:
            if entry is not None and entry[2]:
                item["prior_reruns"] = item.get("prior_reruns", 0) + entry[2]
                entry[2] = 0
            if is_noop:
                _emit_excluded(item, "real_clock" if (entry is not None and entry[1]) else "failed_schema_baseline")
            fallback.append(item)
            continue
        mut_env = dict(env, EZSDR_MUTANT=str(mid))
        ran = run_test_exe(exe, scratch, mut_env, m)
        outcome, real_clock, mut_reruns, reason, declared = evaluate_row(
            m, entry, ran, exact_rerun(scratch, mut_env, m.get("features"), exe=exe), consume_baseline=False
        )
        if is_noop:
            # Free-text diagnostic line for `--noop-schema` (never alters `EZSDR-ROW` fields).
            print("EZSDR-SCHEMA-PHASE " + json.dumps({"id": m.get("id", ""), "outcome": outcome, "why": reason}), file=item.get("out", sys.stdout), flush=True)
            b_reruns = entry[2]
            entry[2] = 0
            if outcome == "SURVIVED":
                emit(item, (outcome, real_clock, b_reruns + mut_reruns, reason, declared))
            else:
                item["prior_reruns"] = item.get("prior_reruns", 0) + b_reruns + mut_reruns
                fallback.append(item)
            continue
        # Only a clean kill (or UNDECLARED) is final from schemata; SURVIVED or other ERROR falls back to textual `run_one`.
        if outcome == "killed" or (outcome == "ERROR" and reason == UNDECLARED):
            b_reruns = entry[2]
            entry[2] = 0
            emit(item, (outcome, real_clock, b_reruns + mut_reruns, reason, declared))
        else:
            b_reruns = entry[2]
            entry[2] = 0
            item["prior_reruns"] = item.get("prior_reruns", 0) + b_reruns + mut_reruns
            fallback.append(item)
    return fallback


def run_rows(scratch, env, items, emit):
    """Runs `items` (`{"mutation": row, ...}`) grouped by `target_key`. When schemata are enabled, switchable Rust
    rows of each target compile once and run serially via `EZSDR_MUTANT`; all other rows (and any schema fallbacks,
    including in `--noop-schema` mode) run textually through `run_one` with uninstrumented baselines first."""
    groups = {}
    for item in items:
        groups.setdefault(target_key(item["mutation"]), []).append(item)
    use_schema = schema_enabled(env)
    for group in groups.values():
        textual = _run_schema_target(scratch, env, group, emit) if use_schema else list(group)
        if not textual:
            continue
        for item in textual:
            if not check_row(item["mutation"]):
                baseline(scratch, env, item["mutation"])
        for item in sorted(textual, key=lambda item: item["mutation"].get("file", "")):
            outcome, real_clock, reruns, reason, declared = run_one(scratch, env, item["mutation"])
            emit(item, (outcome, real_clock, reruns + item.get("prior_reruns", 0), reason, declared))


# The end-to-end cases (note 51 §6.4): fixture, extra environment, whether the row declares `"kill": "bound"`,
# the outcome the runner must draw, and what else the output must show (counts, `has`: patterns that must match, `lacks`: patterns that must not). `{state}` is a directory made for the run.
E2E = [
    {"id": "1-assert-failure", "fixture": "assert_failure", "env": {}, "bound": False, "expect": "killed", "markers": 0},
    {"id": "2-stopped-clock", "fixture": "stopped_clock", "env": {"EZSDR_TEST_WATCHDOG_SECS": "1"}, "bound": False, "expect": "ERROR", "markers": 1, "signal": True},
    {"id": "2-stopped-clock-bound", "fixture": "stopped_clock", "env": {"EZSDR_TEST_WATCHDOG_SECS": "1"}, "bound": True, "expect": "killed (bound)", "markers": 1, "signal": True},
    {"id": "3-creation-limit", "fixture": "creation_limit", "env": {}, "bound": False, "expect": "ERROR", "markers": 1, "panics": 1,
     "has": [r"EZSDR-INFRA: [^\n]*KC-12a", r"test result: FAILED"]},
    {"id": "3b-creation-limit-spec", "fixture": "creation_limit_spec", "env": {}, "bound": False, "expect": "ERROR", "markers": 1, "panics": 1,
     "has": [r"EZSDR-INFRA: [^\n]*KC-12a", r"test result: FAILED"]},
    {"id": "4-submit-limit", "fixture": "submit_limit", "env": {}, "bound": False, "expect": "ERROR", "markers": 1, "panics": 1,
     "has": [r"EZSDR-INFRA: [^\n]*a submit met KC-21a", r"test result: FAILED"], "lacks": [r"FIXTURE-4-AFTER"]},
    {"id": "4b-agenda-limit", "fixture": "agenda_limit", "env": {}, "bound": False, "expect": "ERROR", "markers": 1, "panics": 1,
     "has": [r"EZSDR-INFRA: [^\n]*an advance met KC-21a", r"test result: FAILED"], "lacks": [r"FIXTURE-4B-AFTER"]},
    {"id": "6-cleanup-limit", "fixture": "cleanup_limit", "env": {}, "bound": False, "expect": "ERROR", "markers": 1, "panics": 1,
     "has": [r"EZSDR-INFRA: [^\n]*the Run met RS-8a", r"test result: FAILED"], "lacks": [r"no section"]},
    {"id": "7-declared-end-cleanup-limit", "fixture": "declared_end_cleanup_limit", "env": {}, "bound": False, "expect": "ERROR", "markers": 1, "panics": 1,
     "has": [r"EZSDR-INFRA: [^\n]*a wait met RS-8a", r"test result: FAILED"], "lacks": [r"no section"]},
    {"id": "8-join-at-finish", "fixture": "join_at_finish", "env": {}, "bound": False, "expect": "ERROR", "markers": 1, "panics": 1,
     "has": [r"EZSDR-INFRA: [^\n]*the Run met join", r"test result: FAILED"], "lacks": [r"cannot be finished inside"]},
    {"id": "5-abort-without-marker", "fixture": "abort_without_marker", "env": {}, "bound": False, "expect": "ERROR", "markers": 0, "signal": True},
    {"id": "5-abort-without-marker-bound", "fixture": "abort_without_marker", "env": {}, "bound": True, "expect": "ERROR", "markers": 0, "signal": True},
    {"id": "T1-timing-always", "fixture": "timing_always", "env": {}, "bound": False, "expect": "ERROR", "reruns": RERUNS},
    {"id": "T2-timing-once", "fixture": "timing_once", "env": {"EZSDR_INFRA_FIXTURE_STATE": "{state}"}, "bound": False, "expect": "SURVIVED", "reruns": 1},
    {"id": "T3-trials-plain-failure", "fixture": "trials_plain_failure", "env": {}, "bound": False, "expect": "killed", "reruns": 0, "lacks": [r"EZSDR-TIMING:"]},
    {"id": "T4-trials-all-skipped", "fixture": "trials_all_skipped", "env": {}, "bound": False, "expect": "ERROR", "reruns": RERUNS, "has": [r"EZSDR-TIMING:"]},
]


def default_env():
    """The environment of every build and test: the Cargo target forced shared by every review copy (AGENTS.md §7; a per-scratch
    target cost ~2 GB each), and no debug info (-23 % cold build, -56 % disk; no test reads it)."""
    return dict(os.environ, CARGO_TARGET_DIR=os.path.expanduser("~/.cache/cargo-target/Ez-SDRv4-review"), CARGO_PROFILE_DEV_DEBUG="0")


def e2e_seen(case, ran, outcome, reruns):
    """What an e2e case checks in a run's output: the outcome, the counts it names, every `has` pattern present and no `lacks` pattern."""
    seen = {"markers": ran.output.count(INFRA), "panics": ran.output.count("panicked at"), "signal": SIGNAL in ran.output, "reruns": reruns}
    seen["has"] = [pattern for pattern in case.get("has", []) if re.search(pattern, ran.output)]
    seen["lacks"] = [pattern for pattern in case.get("lacks", []) if re.search(pattern, ran.output)]
    ok = outcome == case["expect"] and all(seen[k] == case[k] for k in seen if k in case and k not in ("has", "lacks")) and seen["has"] == case.get("has", []) and not seen["lacks"]
    return seen, ok


def e2e_case(scratch, env, case, state):
    mutation = {"crate": "ezsdr-radio-uhd", "test_bin": "fake", "filter": f"infra_fixture_{case['fixture']}"}
    env = dict(env, EZSDR_INFRA_FIXTURE=case["fixture"], **{k: v.format(state=state) for k, v in case["env"].items()})
    ran = cargo_test(scratch, env, mutation)
    outcome, reruns, _ = judge(ran, case["bound"], exact_rerun(scratch, env))
    seen, ok = e2e_seen(case, ran, outcome, reruns)
    return {"id": case["id"], "bound": case["bound"], "outcome": outcome, "expected": case["expect"], "seen": seen, "ok": ok}


def e2e(scratch_arg):
    root = os.getcwd()
    scratch = prepare_scratch(root, os.path.abspath(scratch_arg))
    env = default_env()
    failures = 0
    with tempfile.TemporaryDirectory() as state:
        for case in E2E:
            result = e2e_case(scratch, env, case, state)
            print("EZSDR-E2E " + json.dumps(result), flush=True)
            failures += not result["ok"]
        # Also verify direct test-binary execution (`build_test_exe` + `run_test_exe`) on representative E2E fixtures
        # (assert failure, signal with marker, signal without marker, timing rerun) without altering EZSDR-E2E lines.
        exe, build, _ = build_test_exe(scratch, env, {"crate": "ezsdr-radio-uhd", "test_bin": "fake", "filter": ""})
        if not exe or build.timeout or build.returncode != 0:
            print("direct-exe e2e build failed", flush=True)
            return 1
        for cid in ("1-assert-failure", "2-stopped-clock", "5-abort-without-marker", "T1-timing-always"):
            case = next(c for c in E2E if c["id"] == cid)
            mut = {"crate": "ezsdr-radio-uhd", "test_bin": "fake", "filter": f"infra_fixture_{case['fixture']}"}
            cenv = dict(env, EZSDR_INFRA_FIXTURE=case["fixture"], **{k: v.format(state=state) for k, v in case["env"].items()})
            ran = run_test_exe(exe, scratch, cenv, mut)
            outcome, reruns, _ = judge(ran, case["bound"], exact_rerun(scratch, cenv, exe=exe))
            _, ok = e2e_seen(case, ran, outcome, reruns)
            if not ok:
                print(f"direct-exe e2e mismatch on {cid}: got {outcome} (reruns={reruns}), want {case['expect']}", flush=True)
                failures += 1
    return 1 if failures else 0


def self_test():
    """The §6.3 verdict table, cell by cell, and the re-run rule, on strings."""
    failed = "running 1 test\ntest a ... FAILED\n\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n"
    ok = "running 1 test\n.\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n"
    marker = "EZSDR-INFRA: t::a: a bound expired\n"
    signal = "error: test failed\n  process didn't exit successfully: `fake-1` (signal: 6, SIGABRT: process abort signal)\n"
    python_failed = "FAIL: test_x\n\nRan 1 test in 0.1s\n\nFAILED (failures=1)\n"
    cells = [
        ("test failure", Ran(101, failed), "killed", "killed"),
        ("python failure", Ran(1, python_failed), "killed", "killed"),
        ("marker with a failure line", Ran(101, marker + failed), "ERROR", "killed (bound)"),
        ("marker with no failure line", Ran(101, marker), "ERROR", "killed (bound)"),
        ("marker and a signal (the watchdog)", Ran(101, marker + signal), "ERROR", "killed (bound)"),
        ("test timeout", Ran(None, "", "test"), "ERROR", "killed (bound)"),
        ("signal, no marker", Ran(101, signal), "ERROR", "ERROR"),
        ("signal with a failure line", Ran(101, failed + signal), "ERROR", "ERROR"),
        ("failure with no `test result:` line", Ran(101, "thread panicked\n"), "ERROR", "ERROR"),
        ("build timeout", Ran(None, "", "build"), "ERROR", "ERROR"),
        ("passes", Ran(0, ok), "SURVIVED", "SURVIVED"),
        ("does not compile", Ran(101, "error: could not compile `x`\n"), "COMPILE ERROR", "COMPILE ERROR"),
    ]
    for name, ran, assertion, bound in cells:
        assert (verdict(ran), verdict(ran, True)) == (assertion, bound), f"self-test: {name}: {(verdict(ran), verdict(ran, True))}"

    def tm(test):
        return f"EZSDR-TIMING: p b {test}: late (serial re-run: x)\n"

    def fails(*names):
        """A quiet cargo run with these tests failed: the `failures:` list, the result line and cargo's own error line."""
        return ("\nfailures:\n" + "".join(f"    {n}\n" for n in names) + f"\ntest result: FAILED. 0 passed; {len(names)} failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n"
                "error: test failed, to rerun pass `-p p --test b`\n")
    one = tm("t::a") + fails("t::a")
    two = tm("t::a") + tm("t::b") + fails("t::a", "t::b")
    log = []

    def rerun_with(*results):
        queue = list(results)

        def rerun(package, binary, path):
            log.append((package, binary, path))
            return queue.pop(0)
        return rerun
    for name, ran, bound, results, expected in [
        ("a re-run that passes does not kill", Ran(101, one), False, [Ran(0, ok)], ("SURVIVED", 1, "")),
        ("a re-run that fails without the marker kills", Ran(101, one), False, [Ran(101, fails("t::a"))], ("killed", 1, "")),
        ("timing, then a pass", Ran(101, one), False, [Ran(101, one), Ran(0, ok)], ("SURVIVED", 2, "")),
        ("timing, then a failure kills", Ran(101, one), False, [Ran(101, one), Ran(101, fails("t::a"))], ("killed", 2, "")),
        ("timing, a conclusive failure, never a third attempt: the failure stays", Ran(101, one), False, [Ran(101, one), Ran(101, fails("t::a")), Ran(0, ok)], ("killed", 2, "")),
        ("the marker twice is ERROR", Ran(101, one), False, [Ran(101, one), Ran(101, one)], ("ERROR", 2, "re-run unsettled")),
        ("the marker twice is ERROR for a bound row too", Ran(101, one), True, [Ran(101, one), Ran(101, one)], ("ERROR", 2, "re-run unsettled")),
        ("a re-run that hits a marker", Ran(101, one), False, [Ran(101, marker + fails("t::a"))], ("ERROR", 1, "infra marker")),
        ("a re-run that hits a marker, bound row", Ran(101, one), True, [Ran(101, marker + fails("t::a"))], ("killed (bound)", 1, "infra marker")),
        ("a re-run that ran no test", Ran(101, one), False, [Ran(0, "running 0 tests\n")], ("ERROR", 1, "no test ran")),
        ("a re-run that passes with a marker is not a pass", Ran(101, one), False, [Ran(0, tm("t::a") + ok), Ran(0, tm("t::a") + ok)], ("ERROR", 2, "re-run unsettled")),
        ("a re-run that passes with a marker, then without", Ran(101, one), False, [Ran(0, tm("t::a") + ok), Ran(0, ok)], ("SURVIVED", 2, "")),
        ("a re-run that times out", Ran(101, one), False, [Ran(None, "", "test")], ("ERROR", 1, "test timeout")),
        ("a re-run that is signalled: the signal is the reason", Ran(101, one), False, [Ran(101, signal)], ("ERROR", 1, "signal")),
        ("a re-run that does not build", Ran(None, "", "build"), False, [], ("ERROR", 0, "build timeout")),
        ("a failure beyond the marked ones kills at once", Ran(101, tm("t::a") + fails("t::a", "t::c")), False, [], ("killed", 0, "")),
        ("an unnamed failure beside a marked one kills at once", Ran(101, tm("t::a") + fails("t::a").replace("1 failed", "2 failed")), False, [], ("killed", 0, "")),
        ("no marker, no re-run", Ran(101, fails("t::a")), False, [], ("killed", 0, "")),
        ("a signal with a marker is not re-run", Ran(101, one + signal), False, [], ("ERROR", 0, "signal")),
        ("another binary that ended with no result line is not excused", Ran(101, one + "error: test failed, to rerun pass `-p q --test c`\n"), False, [], ("killed", 0, "")),
        ("a pass is not re-run", Ran(0, ok), False, [], ("SURVIVED", 0, "")),
    ]:
        log.clear()
        assert judge(ran, bound, rerun_with(*results)) == expected, f"self-test: {name}: {judge(ran, bound, rerun_with(*results))}"
    log.clear()
    assert judge(Ran(101, two), False, rerun_with(Ran(0, ok), Ran(101, fails("t::b")))) == ("killed", 2, "") and log == [("p", "b", "t::a"), ("p", "b", "t::b")], "self-test: each marked test is re-run alone, one kill is a kill"
    log.clear()
    assert judge(Ran(101, two), False, rerun_with(Ran(0, ok), Ran(0, ok))) == ("SURVIVED", 2, ""), "self-test: all re-runs pass"
    assert timing_tests(tm("t::a") + tm("t::a") + tm("t::b")) == [("p", "b", "t::a"), ("p", "b", "t::b")], "self-test: markers once each"
    assert rerunnable(tm("t::a") + fails("t::a", "t::b")) == [] and rerunnable(one) == [("p", "b", "t::a")], "self-test: every failed test must carry a marker, by name, not by count"
    other_binary = tm("t::c") + fails("t::c").replace("--test b", "--test c")
    assert rerunnable(other_binary) == [] and rerunnable(tm("t::c").replace("p b", "p c") + other_binary) == [("p", "c", "t::c")], "self-test: a marker of another binary's test of the same path does not excuse a failure"
    assert rerunnable(one + signal) == [] and rerunnable(one + marker) == [], "self-test: a signal or an infra marker anywhere keeps the failure"

    sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "remote"))
    from remote_mutate import row_outcome
    tricky = row_line("M01", "ERROR", True, 2)
    for name, ran, outcome, _, expected in [
        ("build timeout", Ran(None, "", "build"), "ERROR", 0, "build timeout"), ("test timeout", Ran(None, "", "test"), "ERROR", 0, "test timeout"),
        ("marker", Ran(101, marker + failed), "ERROR", 0, "infra marker"), ("marker and signal", Ran(101, marker + signal), "ERROR", 0, "infra marker"),
        ("signal", Ran(101, signal), "ERROR", 0, "signal"), ("no result line", Ran(101, "thread panicked\n"), "ERROR", 0, "no test result line"),
        ("bound, marker", Ran(101, marker), "killed (bound)", 0, "infra marker"), ("passed, no test ran", Ran(0, "running 0 tests\n"), "ERROR", 0, "no test ran"),
        ("killed", Ran(101, failed), "killed", 0, ""), ("survived", Ran(0, ok), "SURVIVED", 0, ""),
    ]:
        assert why(ran, outcome) == expected, f"self-test: why: {name}"
    assert json.loads(row_line("M01", "ERROR", False, 0, "signal").split(" ", 1)[1])["why"] == "signal" and "why" not in row_line("M01", "killed", False, 0), "self-test: why in the row line"
    assert row_outcome(tricky) == ("M01", "ERROR") and row_outcome("M01 the row's name: killed") is None, "self-test: a result is read from the fixed field only"
    assert row_outcome(row_line("M01", "killed, but recorded as equivalent", False, 0)) == ("M01", "killed, but recorded as equivalent"), "self-test: the outcome text is the whole field"
    assert run_one(".", {}, {"kill": "unbound"})[0].startswith("NOT FOUND"), "self-test: an unknown kill value is refused"
    for name, mutation, outcome, expected in [
        ("equivalent, ERROR", {"equivalent": "x"}, "ERROR", ("ERROR, but recorded as equivalent", True)),
        ("equivalent, killed", {"equivalent": "x"}, "killed", ("killed, but recorded as equivalent", True)),
        ("equivalent, survived", {"equivalent": "x"}, "SURVIVED", ("equivalent (survived)", False)),
        ("not equivalent, killed", {}, "killed", ("killed", False)),
        ("not equivalent, killed (bound)", {}, "killed (bound)", ("killed (bound)", False)),
        ("not equivalent, survived", {}, "SURVIVED", ("SURVIVED", True)),
    ]:
        assert settle(mutation, outcome) == expected, f"self-test: settle: {name}: {settle(mutation, outcome)}"
    assert json.loads(row_line("M01", "killed", True, 0, "", True).split(" ", 1)[1])["declared"] is True and json.loads(row_line("M01", "killed", True, 0).split(" ", 1)[1])["declared"] is False, "self-test: the row line carries `declared`"

    # The baseline goes through `judge`: `run_one` driven with a stub `cargo_test` (a queue of results, the calls recorded).
    global cargo_test
    real_cargo_test, calls = cargo_test, []

    def stub(*queue):
        queue = list(queue)

        def fake(scratch, env, mutation, show_output=False):
            calls.append(("exact" if mutation.get("exact") else "run", "EZSDR_REAL_CLOCK_PROBE" in env, show_output))
            return queue.pop(0)
        return fake
    row = {"crate": "p", "test_bin": "b", "filter": "t", "file": "x.txt", "old": "aaa", "new": "bbb"}
    first_run, re_run, mutated_run = ("run", True, True), ("exact", False, False), ("run", False, False)
    try:
        with tempfile.TemporaryDirectory() as dir_:
            open(os.path.join(dir_, "x.txt"), "w").write("aaa")
            for name, queue, expected, expected_calls in [
                ("baseline marked once, then a pass: the row runs", [Ran(101, one), Ran(0, ok), Ran(101, fails("t::a"))], ("killed", False, 1, ""), [first_run, re_run, mutated_run]),
                ("baseline marked, the probe line survives the failing run (the row is undeclared)", [Ran(101, REAL_CLOCK + "\n" + one), Ran(0, ok), Ran(101, fails("t::a"))], ("ERROR", True, 1, UNDECLARED), [first_run, re_run, mutated_run]),
                ("baseline marked on every attempt", [Ran(101, one), Ran(101, one), Ran(101, one)], ("BASELINE FAILED", False, 2, ""), [first_run, re_run, re_run]),
                ("baseline fails plainly", [Ran(101, fails("t::a"))], ("BASELINE FAILED", False, 0, ""), [first_run]),
                ("baseline passes with no test run", [Ran(0, "running 0 tests\n")], ("BASELINE FAILED", False, 0, ""), [first_run]),
                ("baseline marked, then a re-run that fails plainly", [Ran(101, one), Ran(101, fails("t::a"))], ("BASELINE FAILED", False, 1, ""), [first_run, re_run]),
                ("baseline marked, then a re-run that ran no test", [Ran(101, one), Ran(0, "running 0 tests\n")], ("BASELINE FAILED", False, 1, ""), [first_run, re_run]),
                ("baseline passes: no re-run", [Ran(0, ok), Ran(101, fails("t::a"))], ("killed", False, 0, ""), [first_run, mutated_run]),
            ]:
                BASELINES.clear(), ORIGINALS.clear(), calls.clear()
                cargo_test = stub(*queue)
                got = run_one(dir_, {}, row)
                assert got == expected + (False,) and calls == expected_calls, f"self-test: baseline: {name}: {got} {calls}"
                assert open(os.path.join(dir_, "x.txt")).read() == "aaa", f"self-test: baseline: {name}: the file is restored"
            BASELINES.clear(), ORIGINALS.clear(), calls.clear()
            cargo_test = stub(Ran(101, one), Ran(0, ok), Ran(101, fails("t::a")), Ran(101, fails("t::a")))
            assert [run_one(dir_, {}, row)[2] for _ in range(2)] == [1, 0], "self-test: baseline: its re-runs are counted once, in the first row that uses it"
            # Note 51 §6.5: a row whose baseline is marked real-clock needs `"kill": "bound"`, whatever its outcome.
            marked, bound_row = REAL_CLOCK + "\n" + ok, dict(row, kill="bound")
            for name, this, queue, expected in [
                ("marked, undeclared, killed: ERROR", row, [Ran(0, marked), Ran(101, fails("t::a"))], ("ERROR", True, 0, UNDECLARED)),
                ("marked, undeclared, survived: ERROR", row, [Ran(0, marked), Ran(0, ok)], ("ERROR", True, 0, UNDECLARED)),
                ("marked, declared, killed", bound_row, [Ran(0, marked), Ran(101, fails("t::a"))], ("killed", True, 0, "")),
                ("marked, declared, survived", bound_row, [Ran(0, marked), Ran(0, ok)], ("SURVIVED", True, 0, "")),
                ("not marked, undeclared, killed", row, [Ran(0, ok), Ran(101, fails("t::a"))], ("killed", False, 0, "")),
                ("not marked, undeclared, survived", row, [Ran(0, ok), Ran(0, ok)], ("SURVIVED", False, 0, "")),
                ("marked, undeclared, baseline failed: stays a baseline failure", row, [Ran(101, REAL_CLOCK + "\n" + fails("t::a"))], ("BASELINE FAILED", True, 0, "")),
                ("marked, undeclared, already ERROR: keeps its own reason (signal)", row, [Ran(0, marked), Ran(101, signal)], ("ERROR", True, 0, "signal")),
                ("marked, undeclared, already ERROR: keeps its own reason (marker)", row, [Ran(0, marked), Ran(101, marker + failed)], ("ERROR", True, 0, "infra marker")),
                ("marked, declared, marker: killed (bound)", bound_row, [Ran(0, marked), Ran(101, marker + failed)], ("killed (bound)", True, 0, "infra marker")),
            ]:
                BASELINES.clear(), ORIGINALS.clear(), calls.clear()
                cargo_test = stub(*queue)
                got = run_one(dir_, {}, this)
                assert got == expected + (this is bound_row,), f"self-test: real clock: {name}: {got}"
            BASELINES.clear(), ORIGINALS.clear(), calls.clear()
            cargo_test = stub(Ran(0, marked), Ran(101, fails("t::a")), Ran(101, fails("t::a")))
            got = [(g[0], g[1], g[4]) for g in (run_one(dir_, {}, r) for r in (bound_row, row))]
            assert got == [("killed", True, True), ("ERROR", True, False)] and calls.count(first_run) == 1, f"self-test: real clock: the mark is the baseline's, the declaration the row's: {got} {calls}"
    finally:
        cargo_test = real_cargo_test
        BASELINES.clear(), ORIGINALS.clear()
    # `run_rows` groups by target, runs a target's baselines before its mutated runs, and emits every row once.
    seen = []

    def ordered(scratch, env, mutation, show_output=False):
        seen.append(("base" if "EZSDR_REAL_CLOCK_PROBE" in env else "mut", mutation["filter"]))
        return Ran(0, ok) if "EZSDR_REAL_CLOCK_PROBE" in env else Ran(101, fails("t::a"))
    cargo_test = ordered
    emitted = []
    try:
        with tempfile.TemporaryDirectory() as dir_:
            for name in ("x.txt", "y.txt"):
                open(os.path.join(dir_, name), "w").write("aaa")
            rows = [dict(row, filter="t1", file="x.txt"), dict(row, crate="q", filter="t3", file="x.txt"), dict(row, filter="t2", file="y.txt")]
            BASELINES.clear(), ORIGINALS.clear()
            run_rows(dir_, {}, [{"mutation": r} for r in rows], lambda item, result: emitted.append((item["mutation"]["filter"], result[0])))
        assert seen == [("base", "t1"), ("base", "t2"), ("mut", "t1"), ("mut", "t2"), ("base", "t3"), ("mut", "t3")], f"self-test: run_rows order: {seen}"
        assert sorted(emitted) == [("t1", "killed"), ("t2", "killed"), ("t3", "killed")], f"self-test: run_rows emits each row once: {emitted}"
    finally:
        cargo_test = real_cargo_test
        BASELINES.clear(), ORIGINALS.clear()
    # `run_lists` (the production path of `--batch`): two lists with the same row id write to their own streams, a Python row runs, and a
    # failing baseline is reported as before.
    def by_probe(scratch, env, mutation, show_output=False):
        if "EZSDR_REAL_CLOCK_PROBE" in env:
            return Ran(101, failed) if mutation.get("crate") == "bad" else Ran(0, ok)
        return Ran(101, failed)
    cargo_test = by_probe
    streams = [io.StringIO(), io.StringIO()]
    try:
        with tempfile.TemporaryDirectory() as dir_:
            open(os.path.join(dir_, "x.txt"), "w").write("aaa")
            base = {"name": "n", "crate": "p", "test_bin": "b", "file": "x.txt", "old": "aaa", "new": "bbb"}
            lists = [[dict(base, id="A", filter="t1"), {"id": "P", "name": "n", "python": "m.T", "file": "x.txt", "old": "aaa", "new": "bbb"}],
                     [dict(base, id="A", filter="t2"), dict(base, id="B", crate="bad", filter="t3"), dict(base, id="C", filter="t4")]]
            paths = []
            for n, rows in enumerate(lists):
                paths.append(os.path.join(dir_, f"{n}.json"))
                json.dump(rows, open(paths[-1], "w"))
            BASELINES.clear(), ORIGINALS.clear()
            failures = run_lists(dir_, {}, [(paths[0], set(), streams[0]), (paths[1], {"A", "B"}, streams[1])])
        got = [{f["id"]: f["outcome"] for f in (json.loads(l[len("EZSDR-ROW "):]) for l in s.getvalue().splitlines() if l.startswith("EZSDR-ROW "))} for s in streams]
        assert got == [{"A": "killed", "P": "killed"}, {"A": "killed", "B": "BASELINE FAILED"}] and failures == 1, f"self-test: run_lists: {got}, {failures}"
        assert "B n: BASELINE FAILED" in streams[1].getvalue() and "P n: killed" in streams[0].getvalue(), "self-test: run_lists writes the free-text line to the row's list"
    finally:
        cargo_test = real_cargo_test
        BASELINES.clear(), ORIGINALS.clear()
    # `features` reach the row's cargo command, its serial re-run and its baseline key; a malformed list is refused.
    plain, uhd = {"crate": "p", "test_bin": "b", "filter": "t"}, {"crate": "p", "test_bin": "lib", "filter": "t", "features": ["uhd", "x"]}
    assert test_command(plain) == ["cargo", "+stable", "test", "-q", "-p", "p", "--test", "b", "t"], "self-test: a row without features runs as before"
    assert test_command(uhd) == ["cargo", "+stable", "test", "-q", "-p", "p", "--features", "uhd,x", "--lib", "t"], "self-test: features become --features"
    seen_rows = []
    cargo_test = lambda scratch, env, mutation, show_output=False: seen_rows.append(mutation) or Ran(0, ok)
    try:
        exact_rerun(".", {}, ["uhd"])("p", "b", "t::a")
        assert seen_rows == [{"crate": "p", "test_bin": "b", "filter": "t::a", "exact": True, "features": ["uhd"]}], "self-test: the serial re-run keeps the row's features"
        BASELINES.clear(), ORIGINALS.clear()
        assert run_one(".", {}, dict(plain, features="uhd"))[0].startswith("NOT FOUND"), "self-test: features must be a list"
        assert run_one(".", {}, dict(plain, features=[]))[0].startswith("NOT FOUND") and len(seen_rows) == 1, "self-test: an empty features list is refused, before any build"
    finally:
        cargo_test = real_cargo_test
    shown = Ran(101, marker + "thread 'a' panicked at x\n" + failed)
    cell = {"expect": "ERROR", "markers": 1, "panics": 1, "has": [r"EZSDR-INFRA: [^\n]*bound", r"test result: FAILED"]}
    assert e2e_seen(cell, shown, "ERROR", 0)[1] and e2e_seen(dict(cell, lacks=[r"never printed"]), shown, "ERROR", 0)[1], "self-test: an e2e case passes when its `lacks` patterns are absent"
    assert not e2e_seen(dict(cell, lacks=[r"test a \.\.\. FAILED"]), shown, "ERROR", 0)[1], "self-test: an e2e case fails when a `lacks` pattern is present"
    assert not e2e_seen(dict(cell, has=[r"never printed"]), shown, "ERROR", 0)[1] and not e2e_seen(cell, shown, "killed", 0)[1] and not e2e_seen(dict(cell, markers=0), shown, "ERROR", 0)[1], "self-test: `has`, the outcome and the counts still decide"
    fixtures = open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "..", "crates", "ezsdr-radio-uhd", "tests", "infra_fixtures", "mod.rs"), encoding="utf-8").read()
    assert all(f"fn infra_fixture_{case['fixture']}()" in fixtures for case in E2E), "self-test: every e2e case names a fixture test"

    # Stage 2 self-tests: direct binary normalization, rustc error attribution, schema path + fallback preserving
    # baseline re-runs (Opus M3), and routing `kill: bound` / `real_clock` rows to textual fallback (Opus M1).
    assert schema.self_test() == 0
    sig_ran = format_exe_result("/tmp/fake", -6, "EZSDR-INFRA: a: b\n", {"crate": "p", "test_bin": "b"})
    assert verdict(sig_ran, False) == "ERROR" and verdict(sig_ran, True) == "killed (bound)" and SIGNAL in sig_ran.output, "self-test: direct-exe signal normalization"
    fail_ran = format_exe_result("/tmp/fake", 101, tm("t::a") + "test t::a ... FAILED\n\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n", {"crate": "p", "test_bin": "b"})
    assert rerunnable(fail_ran.output) == [("p", "b", "t::a")], "self-test: direct-exe failure footer feeds rerunnable()"
    assert parse_build_json(
        json.dumps({"reason": "compiler-artifact", "executable": "/x/lib", "profile": {"test": True}, "target": {"kind": ["lib"], "name": "ezsdr_foo"}}) + "\n"
        + json.dumps({"reason": "compiler-artifact", "executable": "/x/t", "profile": {"test": True}, "target": {"kind": ["test"], "name": "fake"}}) + "\n",
        "ezsdr-foo", "lib",
    )[0] == "/x/lib", "self-test: parse_build_json selects exact lib target"
    assert attribute_schema_errors([("crates/a/src/lib.rs", 12, 12)], {"crates/a/src/lib.rs": {1: (10, 15), 2: (20, 25)}}) == {1}, "self-test: schema error span attribution"
    assert _hits_source_scan({"crate": "ezsdr-radio-uhd", "test_bin": "lib", "filter": "rp2_u"}) is True, "self-test: substring filter hits include_str! test"
    assert _hits_source_scan({"crate": "ezsdr-radio-uhd", "test_bin": "lib", "filter": "uhd::replay_tests::rp2_u"}) is True, "self-test: module-qualified filter hits include_str! test"
    assert _hits_source_scan({"crate": "ezsdr-radio-uhd", "test_bin": "lib", "filter": "uhd::ffi_tests::uhd_every"}) is True, "self-test: module-qualified ffi_tests filter hits include_str! test"
    assert _hits_source_scan({"crate": "ezsdr-radio-uhd", "test_bin": "lib", "filter": "uhd_every_uhd_return_code_is_classified_by_check_with"}) is True
    assert _hits_source_scan({"crate": "ezsdr-radio-uhd", "test_bin": "lib", "filter": "unrelated_test"}) is False
    assert _hits_source_scan({"crate": "ezsdr-radio-uhd", "test_bin": "fake", "filter": "rp2_u"}) is False, "self-test: source-scan match is scoped to (crate, test_bin)"

    # Drive `_run_schema_target` + `run_rows` end-to-end with stubbed `build_test_exe`, `run_test_exe`, and `cargo_test`:
    # - row S1: killed in schema (never falls back to textual)
    # - row S2: timing-rerun baseline + SURVIVED in schema -> textual fallback preserves the 1 schema baseline rerun (Opus M3)
    # - row B1 (`kill: bound`, sharing filter `t_s1` with S1): excluded up front, MUST establish its own uninstrumented textual baseline (Minor 2)
    # - row R1 (`real_clock` baseline): routed to textual fallback, establishes uninstrumented textual baseline (Opus M1 + Minor 2)
    # - row M1: schema mutant hits 1 timing rerun, passes (`SURVIVED`), falls back to textual kill -> MUST preserve rerun=1 (Minor 1)
    # - rows F1, F2: share a failing switch-0 baseline that runs 2 timing reruns -> schema baseline runs ONCE (not twice!),
    #   both fall back to textual where baseline passes, and F1 carries reruns=2, F2 carries reruns=0 (Minor 1)
    # - row E1: triggers rustc error span on build attempt 1 -> excluded & rebuilt on attempt 2, runs textually (Note 1)
    global build_test_exe, run_test_exe
    real_build_exe, real_run_exe = build_test_exe, run_test_exe
    schema_runs, textual_runs, build_attempts = [], [], []
    src_rs = (
        "fn f(a: i32) -> i32 {\n"
        "    let mut r: i32 = 0;\n"
        "    r += a + 1;\n"
        "    r += a + 2;\n"
        "    r += a + 3;\n"
        "    r += a + 4;\n"
        "    r += a + 5;\n"
        "    r += a + 6;\n"
        "    r += a + 7;\n"
        "    r += a + 8;\n"
        "    r\n"
        "}\n"
    )
    try:
        with tempfile.TemporaryDirectory() as dir_:
            open(os.path.join(dir_, "m.rs"), "w").write(src_rs)
            def fake_build(sc, e, mut):
                txt = open(os.path.join(sc, "m.rs")).read()
                assert "EZSDR_MUTANT" in txt
                build_attempts.append("a - 8" in txt)
                if len(build_attempts) == 1:
                    # Point compiler error directly at the line containing E1 (`a - 8`)
                    err_line = next(i for i, l in enumerate(txt.splitlines(), 1) if "a - 8" in l)
                    return None, Ran(101, "error"), [("m.rs", err_line, err_line)]
                assert "a - 8" not in txt, "self-test: excluded E1 must be absent on rebuild"
                return "/tmp/fake-exe", Ran(0, ""), []
            def fake_run_exe(exe, sc, e, mut, show_output=False):
                # Clean `.rs` file must already be restored before running tests!
                assert open(os.path.join(sc, "m.rs")).read() == src_rs
                mid = e.get("EZSDR_MUTANT")
                schema_runs.append((mid, mut["filter"], "EZSDR_REAL_CLOCK_PROBE" in e, bool(mut.get("exact"))))
                if "EZSDR_REAL_CLOCK_PROBE" in e:
                    if mut["filter"] == "t_s2":
                        return Ran(101, one)
                    if mut["filter"] == "t_fail":
                        return Ran(101, tm("t::fail_b") + fails("t::fail_b"))
                    if mut["filter"] == "t_r1":
                        return Ran(0, marked)
                    return Ran(0, ok)
                if mut.get("exact"):
                    if mid == "0" and mut["filter"] == "t::fail_b":
                        return Ran(101, tm("t::fail_b") + fails("t::fail_b"))  # fails both timing reruns -> failed schema baseline with reruns=2
                    return Ran(0, ok)  # t_s2 baseline rerun or t_m1 mutant rerun passes
                if mut["filter"] == "t_s1":
                    return Ran(101, fails("t::a"))  # killed in schema
                if mut["filter"] == "t_s2":
                    return Ran(0, ok)  # SURVIVED in schema -> falls back to textual
                if mut["filter"] == "t_m1":
                    return Ran(101, one)  # timing-marked failure -> exact rerun passes -> SURVIVED -> textual fallback
                raise AssertionError(f"unexpected schema run for {mut['filter']}")
            def fake_textual(sc, e, mut, show_output=False):
                textual_runs.append((mut["filter"], "EZSDR_REAL_CLOCK_PROBE" in e))
                if "EZSDR_REAL_CLOCK_PROBE" in e:
                    if mut["filter"] == "t_r1":
                        return Ran(0, marked)
                    return Ran(0, ok)
                return Ran(101, fails("t::a"))
            build_test_exe, run_test_exe, cargo_test = fake_build, fake_run_exe, fake_textual
            srows = [
                {"id": "S1", "name": "s1", "crate": "p", "test_bin": "b", "filter": "t_s1", "file": "m.rs", "old": "a + 1", "new": "a - 1"},
                {"id": "S2", "name": "s2", "crate": "p", "test_bin": "b", "filter": "t_s2", "file": "m.rs", "old": "a + 2", "new": "a - 2"},
                {"id": "B1", "name": "b1", "crate": "p", "test_bin": "b", "filter": "t_s1", "file": "m.rs", "old": "a + 3", "new": "a - 3", "kill": "bound"},
                {"id": "R1", "name": "r1", "crate": "p", "test_bin": "b", "filter": "t_r1", "file": "m.rs", "old": "a + 4", "new": "a - 4"},
                {"id": "M1", "name": "m1", "crate": "p", "test_bin": "b", "filter": "t_m1", "file": "m.rs", "old": "a + 5", "new": "a - 5"},
                {"id": "F1", "name": "f1", "crate": "p", "test_bin": "b", "filter": "t_fail", "file": "m.rs", "old": "a + 6", "new": "a - 6"},
                {"id": "F2", "name": "f2", "crate": "p", "test_bin": "b", "filter": "t_fail", "file": "m.rs", "old": "a + 7", "new": "a - 7"},
                {"id": "E1", "name": "e1", "crate": "p", "test_bin": "b", "filter": "t_e1", "file": "m.rs", "old": "a + 8", "new": "a - 8"},
            ]
            out_res = {}
            BASELINES.clear(), ORIGINALS.clear()
            run_rows(dir_, {"EZSDR_MUTATE_SCHEMA": "1"}, [{"mutation": r} for r in srows], lambda it, res: out_res.__setitem__(it["mutation"]["id"], res))
            assert build_attempts == [True, False], f"self-test: rustc error excluded E1 and rebuilt: {build_attempts}"
            assert out_res["S1"] == ("killed", False, 0, "", False), f"self-test: S1 killed in schema: {out_res['S1']}"
            assert out_res["S2"] == ("killed", False, 1, "", False), f"self-test: S2 fallback preserved schema baseline rerun: {out_res['S2']}"
            assert out_res["B1"] == ("killed", False, 0, "", True), f"self-test: B1 bound row ran textually: {out_res['B1']}"
            assert out_res["R1"] == ("ERROR", True, 0, UNDECLARED, False), f"self-test: R1 real_clock row ran textually: {out_res['R1']}"
            assert out_res["M1"] == ("killed", False, 1, "", False), f"self-test: M1 fallback preserved schema mutant timing rerun: {out_res['M1']}"
            assert out_res["F1"] == ("killed", False, RERUNS, "", False) and out_res["F2"] == ("killed", False, 0, "", False), f"self-test: shared failed schema baseline reruns conserved: {out_res['F1']}, {out_res['F2']}"
            assert out_res["E1"] == ("killed", False, 0, "", False), f"self-test: E1 rustc-excluded fell back to textual: {out_res['E1']}"
            # Minor 2: B1 (sharing filter `t_s1` with S1) and R1 MUST each run an uninstrumented textual baseline.
            assert ("t_s1", True) in textual_runs and ("t_r1", True) in textual_runs, f"self-test: textual rows use uninstrumented baselines: {textual_runs}"
            # Minor 1: shared failing schema baseline `t_fail` ran its probe ONCE, not twice.
            assert sum(1 for mid, f, probe, _ in schema_runs if mid == "0" and f == "t_fail" and probe) == 1, f"self-test: failing schema baseline not repeated: {schema_runs}"
            assert all(not (mid != "0" and f == "t_r1") for mid, f, _, _ in schema_runs), f"self-test: real_clock mutant never ran on schema exe: {schema_runs}"
            assert ("t_s1", False) in textual_runs and sum(1 for f, probe in textual_runs if f == "t_s1" and not probe) == 1, f"self-test: only B1 ran textually on t_s1: {textual_runs}"

            # Major 2: `--noop-schema` runs textual fallback for excluded rows and accounts for every candidate with SURVIVED.
            noop_stream = io.StringIO()
            noop_list = os.path.join(dir_, "noop.json")
            open(os.path.join(dir_, "m2.rs"), "w").write("const K: i32 = 1;\nfn g(a: i32) -> i32 {\n    let mut r: i32 = a;\n    r += 1;\n    r += 2;\n    r\n}\n")
            json.dump([
                {"id": "N1", "name": "n1", "crate": "p", "test_bin": "b", "filter": "t1", "file": "m2.rs", "old": "r += 1;", "new": "r += 10;"},
                {"id": "N2", "name": "n2", "crate": "p", "test_bin": "b", "filter": "t2", "file": "m2.rs", "old": "r += 2;", "new": "r += 20;"},
                {"id": "NC", "name": "nc", "crate": "p", "test_bin": "b", "filter": "tc", "file": "m2.rs", "old": "const K: i32 = 1;", "new": "const K: i32 = 2;"},
            ], open(noop_list, "w"))
            build_test_exe = lambda sc, e, mut: ("/tmp/fake-exe", Ran(0, ""), [])
            run_test_exe = lambda exe, sc, e, mut, show_output=False: Ran(0, ok)
            cargo_test = lambda sc, e, mut, show_output=False: Ran(0, ok)
            BASELINES.clear(), ORIGINALS.clear()
            nfails = run_lists(dir_, {"EZSDR_MUTATE_SCHEMA": "1", "EZSDR_MUTATE_NOOP": "1"}, [(noop_list, set(), noop_stream)])
            nlines = noop_stream.getvalue().splitlines()
            nrows = {json.loads(l[10:])["id"]: json.loads(l[10:])["outcome"] for l in nlines if l.startswith("EZSDR-ROW ")}
            nphase = {json.loads(l[19:])["id"]: json.loads(l[19:])["outcome"] for l in nlines if l.startswith("EZSDR-SCHEMA-PHASE ")}
            nexcl = {json.loads(l[22:])["id"]: json.loads(l[22:])["reason"] for l in nlines if l.startswith("EZSDR-SCHEMA-EXCLUDED ")}
            assert nfails == 0 and nrows == {"N1": "SURVIVED", "N2": "SURVIVED", "NC": "SURVIVED"}, f"self-test: noop accounts for every row including fallback: {nfails}, {nrows}"
            assert nphase == {"N1": "SURVIVED", "N2": "SURVIVED"} and nexcl == {"NC": "unswitchable"}, f"self-test: noop phase/excluded records: {nphase}, {nexcl}"
    finally:
        build_test_exe, run_test_exe, cargo_test = real_build_exe, real_run_exe, real_cargo_test
        BASELINES.clear(), ORIGINALS.clear()

    print("mutate.py self-test: ok")
    return 0


def settle(mutation, outcome):
    """`(outcome, failed)` for a row: a row recorded as equivalent must survive; any other row must be killed."""
    if "equivalent" in mutation:
        outcome = "equivalent (survived)" if outcome == "SURVIVED" else f"{outcome}, but recorded as equivalent"
        return outcome, not outcome.startswith("equivalent")
    return outcome, not outcome.startswith("killed")


def run_lists(scratch, env, entries):
    """Runs the rows of `entries` (`(mutations.json path, selected ids or empty, output stream)`) and writes each row's `EZSDR-ROW`
    line and free-text line to its list's stream; the number of rows that did not pass."""
    is_noop = noop_mode(env)
    items = []
    for path, ids, out in entries:
        for m in json.load(open(path, encoding="utf-8")):
            if not ids or m["id"] in ids:
                if is_noop:
                    m = dict(m, new=m["old"], **({"new2": m["old2"]} if "old2" in m else {}))
                items.append({"mutation": m, "out": out})
    failures = 0

    def emit(item, result):
        nonlocal failures
        mutation, out = item["mutation"], item["out"]
        outcome, real_clock, reruns, reason, declared = result
        if is_noop:
            failed = outcome != "SURVIVED"
        else:
            outcome, failed = settle(mutation, outcome)  # recorded as equivalent: a kill means the record is wrong, not the code
        print(row_line(mutation["id"], outcome, real_clock, reruns, reason, declared), file=out)
        print(f"{mutation['id']} {mutation['name']}: {outcome}", file=out, flush=True)
        failures += failed
    run_rows(scratch, env, items, emit)
    return failures


def main():
    argv = list(sys.argv[1:])
    extra_env = {}
    while argv and argv[0] in ("--no-schema", "--noop-schema"):
        flag = argv.pop(0)
        if flag == "--no-schema":
            extra_env["EZSDR_MUTATE_SCHEMA"] = "0"
        elif flag == "--noop-schema":
            extra_env["EZSDR_MUTATE_NOOP"] = "1"
    if argv[:1] == ["--self-test"]:
        return self_test()
    if len(argv) < 2 or (argv[0] == "--batch" and len(argv) != 3):
        print(__doc__)
        return 2
    if argv[0] == "--e2e":
        return e2e(argv[1])
    root = os.getcwd()
    if not os.path.isfile(os.path.join(root, "Cargo.toml")) or not os.path.isdir(os.path.join(root, "plan", "maintenance")):
        refuse("run from the repository root")
    env = dict(default_env(), **extra_env)
    if argv[0] == "--batch":
        manifest = json.load(open(argv[1], encoding="utf-8"))
        scratch = prepare_scratch(root, os.path.abspath(argv[2]))
        with contextlib.ExitStack() as stack:
            if any("ids" in e and not e["ids"] for e in manifest):
                refuse('a manifest entry with "ids": [] selects nothing; leave "ids" out to run every row')
            entries = [(e["json"], set(e.get("ids") or ()), stack.enter_context(open(e["log"], "w", encoding="utf-8"))) for e in manifest]
            return 1 if run_lists(scratch, env, entries) else 0
    scratch = prepare_scratch(root, os.path.abspath(argv[1]))
    return 1 if run_lists(scratch, env, [(argv[0], set(argv[2:]), sys.stdout)]) else 0


if __name__ == "__main__":
    sys.exit(main())
