"""Run recorded mutation rows on remote hosts, sharded, each shard in its own container.

Usage (from the repository root):
    python3 plan/maintenance/tools/remote/remote_mutate.py <lists> <host:shards>[,<host:shards>...] [ID ...]
    python3 plan/maintenance/tools/remote/remote_mutate.py --e2e <host:shards>[,...]
    python3 plan/maintenance/tools/remote/remote_mutate.py --noop-schema <lists> <host:shards>[,...] [ID ...]
    python3 plan/maintenance/tools/remote/remote_mutate.py --self-test

<lists> is `maintenance`, `phaseN`, a comma-separated set of them, or `all` (the six lists);
every list is run by plan/maintenance/tools/mutate.py with its own mutations.json. Every
selected row (all when no ID is given; an ID selects that row in every named list that has
it) is assigned to a shard by `pack_shards`: rows that share a baseline stay together, and
the rows of one test target go to as few shards as the balance allows. Each shard is one
container, with its own scratch copy and its own Cargo target directory, that runs all its
rows of every list in one `mutate.py --batch` (one baseline cache, one build of the workspace;
each list's rows go to `/out/<shard>-<list>.log`, a crash of the batch to `/out/<shard>-batch.log`,
which is printed when it is not empty), and no two shards share a build directory
(AGENTS.md §7). `--self-test` checks `pack_shards`; `--e2e` runs it too. Each run uploads into a directory of its own on each host
(`~/ezsdr-mut/<tag>`), builds the image under its own tag (`ezsdr-mut-<tag>`) and deletes both at the end, so two
runs, or two checkouts, never overwrite each other's files or image.
The tree is copied as it is on disk, uncommitted changes included. Prints each shard's log
and exits 1 unless every row is killed. Needs ssh and rsync locally, docker without sudo on
each host. `REMOTE_SSH` replaces the ssh command (for a tunnel's config file), and
`REMOTE_CPUS` is each shard's CPU limit (default 4). Results are read from the `EZSDR-ROW {...}` line
mutate.py prints per row, never from the free-text line (#91). `--e2e` runs `mutate.py --self-test` and
`mutate.py --e2e` (the infra fixtures, through the same `cargo_test()` the rows use) in one container of
the first host, and prints `e2e: N/M ok; failed: [...]; self-test: ok`. Standard library only.
"""
import base64
import json
import math
import os
import re
import shlex
import subprocess
import sys
sys.dont_write_bytecode = True
import time
import uuid

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from mutate import baseline_key, target_key  # one spelling of what a baseline and a build serve (`features` included)

REMOTE = "ezsdr-mut"
SSH = os.environ.get("REMOTE_SSH", "ssh").split()  # e.g. "ssh -F tunnels.conf"
CPUS = os.environ.get("REMOTE_CPUS", "4")  # per shard
EXCLUDES = [".git", "target", "v3", "tmp", ".cargo", "ezsdr-runs", ".claude", "__pycache__"]
ALL = ["maintenance", "phase3", "phase4", "phase5", "phase6", "phase7"]
KILLED = ("killed", "killed (bound)")  # `killed (bound)`: the row declares that a real-time bound is its kill (mutate.py)
PASSED = KILLED + ("equivalent (survived)",)  # a recorded equivalent must survive (mutate.py)
ROW = re.compile(r"^EZSDR-ROW (\{.*\})$")
E2E_LINE = re.compile(r"^EZSDR-E2E (\{.*\})$")
SCHEMA_PHASE_LINE = re.compile(r"^EZSDR-SCHEMA-PHASE (\{.*\})$")
SCHEMA_EXCLUDED_LINE = re.compile(r"^EZSDR-SCHEMA-EXCLUDED (\{.*\})$")
HEADER = re.compile(r"^--- (\S+) \((\S+)\)$")


def parse_remote_config(cpus_raw, schema_raw="1"):
    """Validate `REMOTE_CPUS` and `EZSDR_MUTATE_SCHEMA` before any remote upload or shell interpolation.
    Returns `(cpus_str, build_jobs: int, schema_env)` or raises `ValueError`."""
    if schema_raw not in ("0", "1"):
        raise ValueError(f"EZSDR_MUTATE_SCHEMA must be '0' or '1', got {schema_raw!r}")
    raw = str(cpus_raw).strip()
    try:
        cpus_val = float(raw)
    except ValueError:
        raise ValueError(f"REMOTE_CPUS must be a positive number, got {cpus_raw!r}") from None
    if not math.isfinite(cpus_val) or cpus_val <= 0:
        raise ValueError(f"REMOTE_CPUS must be a positive finite number, got {cpus_raw!r}")
    cpus_str = str(int(cpus_val)) if cpus_val.is_integer() else f"{cpus_val:g}"
    build_jobs = max(1, int(cpus_val))
    return cpus_str, build_jobs, schema_raw


def fixed_field(pattern, line):
    """The JSON object of a `EZSDR-ROW`/`EZSDR-E2E` line, or None for any other line (and for a malformed one)."""
    m = pattern.match(line)
    try:
        found = json.loads(m[1]) if m else None
    except ValueError:
        return None
    return found if isinstance(found, dict) else None


def row_record(line):
    """The row's fields (`id`, `outcome`, `real_clock`, `declared`, `reruns`, and `why` for an ERROR) from a mutate.py `EZSDR-ROW` line; None for other lines."""
    found = fixed_field(ROW, line)
    return found if found and isinstance(found.get("id"), str) and isinstance(found.get("outcome"), str) else None


def row_outcome(line):
    """(id, outcome) for a mutate.py row line; None for other lines. gate.py reads the results through this
    too, so the two cannot disagree about what passes."""
    found = row_record(line)
    return (found["id"], found["outcome"]) if found else None


def run(*args, **kw):
    return subprocess.run(args, check=True, text=True, **kw)


def image_of(work):
    """The image tag of one run: named after its work dir, so no other checkout's build can replace the image this run starts."""
    return f"{REMOTE}-{work.split('/')[-1]}"


def new_tag(prefix):
    """A tag no other run or checkout can share, even in the same second."""
    return f"{prefix}-{int(time.time())}-{uuid.uuid4().hex[:12]}"


def cleanup(host, work):
    """Remove the run's containers, work dir and image on `host`; raises when a removal fails (a missing container or image is fine)."""
    tag = work.split("/")[-1]
    img = image_of(work)
    script = (f"rc=0; for c in $(docker ps -aq --filter name={REMOTE}-{tag}); do "
              f"if ! docker rm -f $c >/dev/null 2>&1 && docker inspect $c >/dev/null 2>&1; then rc=1; fi; done; "
              f"rm -rf {work} || rc=1; "
              f"if docker image inspect {img} >/dev/null 2>&1 && ! docker rmi -f {img} >/dev/null; then rc=1; fi; exit $rc")
    subprocess.run([*SSH, host, script], text=True, check=True)


def cleanup_all(hosts, work):
    """Clean every host, one failing (or interrupted) never stops the next; errors are printed. Inside a `finally` the original exception
    propagates afterwards; otherwise the first cleanup error is raised after the last host."""
    first = None
    for host in hosts:
        try:
            cleanup(host, work)
        except BaseException as e:
            print(f"cleanup of {host}:{work} failed: {e!r}", file=sys.stderr)
            first = first or e
    if first and sys.exc_info()[0] is None:
        raise first


def upload(host, work):
    """Copy the tree to `host:work` and build the run's own image from its Dockerfile; returns the image tag."""
    run(*SSH, host, f"mkdir -p {work}/src {work}/out && chmod 777 {work}/out")  # the container runs as its own user
    run("rsync", "-a", "--chmod=Dgo+rx,Fgo+r", "--delete",  # a 0600 file (umask 0077) is unreadable to the container user
        "-e", " ".join(SSH), *[f"--exclude={e}" for e in EXCLUDES], "./", f"{host}:{work}/src/")
    built = run(*SSH, host, f"docker build -q -t {image_of(work)} {work}/src/plan/maintenance/tools/remote", capture_output=True).stdout.strip()
    print(f"image {host} {built}", flush=True)  # gate.py records it: the run's image is removed at the end
    return image_of(work)


def judge_e2e(rc, out):
    """Evaluate `--e2e` container exit status and stdout. Requires `rc == 0`, every structured `EZSDR-E2E` case ok,
    and both self-tests ok, so a direct-exe parity failure or crash after the 16 E2E lines never produces a green gate."""
    cases = [c for c in (fixed_field(E2E_LINE, line) for line in out.splitlines()) if c and "id" in c]
    bad = [c["id"] for c in cases if c.get("ok") is not True]
    selftest = "mutate.py self-test: ok" in out.splitlines() and "remote_mutate.py self-test: ok" in out.splitlines()
    summary = f"e2e: {len(cases) - len(bad)}/{len(cases)} ok; failed: {bad}; self-test: {'ok' if selftest else 'FAILED'}"
    ok = rc == 0 and bool(cases) and not bad and selftest
    return ok, summary


def e2e(spec):
    """One container on the first host runs mutate.py's self-test and its --e2e cases in the image the rows run in."""
    try:
        cpus_str, _, _ = parse_remote_config(CPUS, "1")
    except ValueError as err:
        print(f"refused: {err}", file=sys.stderr)
        return 2
    host = spec.split(",")[0].split(":")[0]
    work = f"{REMOTE}/{new_tag('e2e')}"
    try:
        rc, out = e2e_run(host, work, cpus_str)
    finally:
        cleanup_all([host], work)
    print(out, end="")
    ok, summary = judge_e2e(rc, out)
    if rc != 0:
        print(f"e2e: container exited {rc}")
    print(summary)
    return 0 if ok else 1


def e2e_run(host, work, cpus_str=None):
    if cpus_str is None:
        cpus_str, _, _ = parse_remote_config(CPUS, "1")
    image = upload(host, work)
    inner = ("cd /src && export EZSDR_PYTHON=python3 && python3 plan/maintenance/tools/mutate.py --self-test && "
             "python3 plan/maintenance/tools/remote/remote_mutate.py --self-test && python3 plan/maintenance/tools/mutate.py --e2e /tmp/scratch")
    proc = subprocess.run([*SSH, host, f"docker run --rm --cpus={cpus_str} --name {REMOTE}-{work.split('/')[-1]} -v ~/{work}/src:/src:ro {image} bash -c {shlex.quote(inner)}"],
                          text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    return proc.returncode, proc.stdout


# Estimated seconds per row per target and cold first-build charge under Stage 2 mutant schemata
# (interpolated from 2026-12-07-mutopt/neon-report.md §§2.2, 4.3 with CARGO_PROFILE_DEV_DEBUG=0,
# CARGO_BUILD_JOBS=2; the 0.5 baseline multiplier and 30s cold charge are heuristics). Used only for
# shard balance, never verdicts.
HEAVY = {
    ("ezsdr-radio-uhd", "None", "fake"): 3.2,
    ("ezsdr-server", "None", "protocol"): 2.5,
    ("ezsdr-acceptance", "None", "parity"): 2.2,
    ("ezsdr-kernel", "None", "device_paced"): 2.5,
    ("ezsdr-radio-uhd", "['uhd']", "lib"): 0.45,
    ("ezsdr-radio-uhd", "None", "lib"): 0.25,
    "python": 0.45,
}
ROW_COST, COLD_COST = 0.20, 30.0


def pack_shards(records, slots):
    """`{slot: [(list, id), ...]}` for `records` (`(list, row)`). The unit is a baseline group (rows with the same crate, features,
    test target and filter, or Python test, of any list), never split, so a baseline runs on one shard only. Largest unit first,
    each goes to the shard where it ends earliest, a target's first build on the shard included (LPT), which keeps a
    target on few shards unless its size asks for more."""
    units = {}
    for name, row in records:
        units.setdefault(baseline_key(row), []).append((name, row))
    shards, load, built = {slot: [] for slot in slots}, {slot: 0.0 for slot in slots}, {slot: set() for slot in slots}
    cost = lambda rows: HEAVY.get(target_key(rows[0][1]), ROW_COST) * (len(rows) + 0.5)  # rows + one baseline run
    for rows in sorted(units.values(), key=lambda rows: -cost(rows)):
        t = target_key(rows[0][1])
        slot = min(slots, key=lambda slot: load[slot] + (0 if t in built[slot] else COLD_COST))
        load[slot] += cost(rows) + (0 if t in built[slot] else COLD_COST)
        built[slot].add(t)
        shards[slot] += [(name, row["id"]) for name, row in rows]
    return shards


INTENTIONAL_EXCLUSIONS = {"source_scan", "ineligible", "too_few_candidates", "unswitchable", "rustc_excluded", "real_clock"}


def judge_noop(rows, outcomes, schema_outcomes, excluded_outcomes, launched_shards, shard_rcs, duplicates=()):
    """Verify a complete `--noop-schema` run: every launched shard exited 0, every candidate row has a final
    `SURVIVED` outcome, every candidate appears in exactly one of `schema_outcomes` or `excluded_outcomes`,
    every schema-phase outcome is `SURVIVED`, every exclusion reason is in `INTENTIONAL_EXCLUSIONS`,
    and zero duplicate or unexpected record IDs occurred."""
    row_set = set(rows)
    bad_shards = [(h, i, shard_rcs.get((h, i))) for h, i in launched_shards if shard_rcs.get((h, i)) != 0]
    missing = [r for r in rows if r not in outcomes]
    bad_final = sorted((k, o) for k, o in outcomes.items() if o != "SURVIVED")
    bad_schema = sorted((k, v) for k, v in schema_outcomes.items() if v[0] != "SURVIVED")
    unaccounted = [r for r in rows if r not in schema_outcomes and r not in excluded_outcomes]
    both = sorted(set(schema_outcomes) & set(excluded_outcomes))
    unexpected = sorted((set(outcomes) | set(schema_outcomes) | set(excluded_outcomes)) - row_set)
    bad_exclusions = sorted((k, reason) for k, reason in excluded_outcomes.items() if reason not in INTENTIONAL_EXCLUSIONS)
    dups = sorted(duplicates)
    by_reason = {}
    for reason in excluded_outcomes.values():
        by_reason[reason] = by_reason.get(reason, 0) + 1
    ok = (bool(rows) and bool(schema_outcomes) and not bad_shards and not missing and not bad_final
          and not bad_schema and not unaccounted and not both and not unexpected and not bad_exclusions and not dups)
    final_ok = sum(1 for r in rows if outcomes.get(r) == "SURVIVED")
    summary = (
        f"noop-schema: {len(schema_outcomes) - len(bad_schema)}/{len(schema_outcomes)} schema-included SURVIVED; "
        f"final: {final_ok}/{len(rows)} SURVIVED; excluded: {dict(sorted(by_reason.items()))}; "
        f"bad_shards: {bad_shards}; missing: {len(missing)}; bad_schema: {bad_schema}; "
        f"bad_final: {bad_final}; bad_exclusions: {bad_exclusions}; both: {both}; "
        f"duplicates: {dups}; unexpected: {unexpected}; unaccounted: {len(unaccounted)}"
    )
    return ok, summary


def self_test():
    row = lambda id, crate="c", test_bin="t", filter="f", **kw: dict(id=id, crate=crate, test_bin=test_bin, filter=filter, **kw)
    records = [("m", row("A")), ("p", row("A")), ("m", row("B", filter="g")), ("m", row("C", crate="d")), ("p", {"id": "P", "python": "x.Y"}),
               ("m", row("U", features=["uhd"])), ("m", row("U2", features=["uhd"]))]
    slots = [("h", 0), ("h", 1), ("h", 2)]
    packed = pack_shards(records, slots)
    assert sorted(x for v in packed.values() for x in v) == sorted((n, r["id"]) for n, r in records), f"self-test: every row once, ids of two lists kept apart: {packed}"
    assert any([("m", "A"), ("p", "A")] == [x for x in v if x[1] == "A"] for v in packed.values()), "self-test: a baseline group stays on one shard"
    assert any(("m", "U") in v and ("m", "U2") in v for v in packed.values()), "self-test: a target stays together when it is small"
    many = [("m", row(f"R{i}", filter=f"f{i}", crate="big")) for i in range(60)]
    spread = pack_shards(many, slots)
    assert sorted(len(v) for v in spread.values()) == [20, 20, 20], f"self-test: a large target is split evenly: {spread}"
    # Mixed-target calibration check: with calibrated HEAVY=0.45, 40 feature=uhd rows (~18.2s) outweigh
    # 5 fake rows (~17.6s), so the smaller staging group (6 rows, ~1.3s) lands with fake; if the uhd key missed
    # and fell back to ROW_COST=0.20 (~8.1s), fake would be heaviest and staging would land with uhd instead.
    mixed = ([("m", row(f"F{i}", filter="f_big", crate="ezsdr-radio-uhd", test_bin="fake")) for i in range(5)]
             + [("m", row(f"U{i}", filter="u_big", crate="ezsdr-radio-uhd", test_bin="lib", features=["uhd"])) for i in range(40)]
             + [("m", row(f"P{i}", filter="p_big", crate="ezsdr-radio", test_bin="staging")) for i in range(6)])
    assert target_key(mixed[5][1]) in HEAVY and target_key(mixed[0][1]) in HEAVY and "python" in HEAVY, "self-test: calibrated keys match target_key()"
    mixed_packed = pack_shards(mixed, [("h", 0), ("h", 1)])
    slot_for = lambda rid: next(sl for sl, items in mixed_packed.items() if any(i == rid for _, i in items))
    assert slot_for("F0") != slot_for("U0"), f"self-test: heavy fake and feature=uhd groups land on separate shards: {mixed_packed}"
    assert slot_for("P0") == slot_for("F0"), f"self-test: lighter staging group pairs with fake (smaller than calibrated uhd): {mixed_packed}"
    assert pack_shards([], slots) == {slot: [] for slot in slots}, "self-test: no rows"

    # Major 4 & Minor 3: config validation rejects unsafe/invalid env values and derives integer CARGO_BUILD_JOBS.
    assert parse_remote_config("2", "1") == ("2", 2, "1")
    assert parse_remote_config("1.5", "0") == ("1.5", 1, "0")
    assert parse_remote_config("0.5", "1") == ("0.5", 1, "1")
    for bad_cpus, bad_schema in [("2", "1; id"), ("2", "true"), ("2; id", "1"), ("0", "1"), ("-1", "1"), ("nan", "1")]:
        try:
            parse_remote_config(bad_cpus, bad_schema)
            raise AssertionError(f"self-test: should reject ({bad_cpus!r}, {bad_schema!r})")
        except ValueError:
            pass

    # Major 3: E2E wrapper must fail when container exits nonzero even if all structured E2E records and self-tests passed.
    good_e2e = ("mutate.py self-test: ok\nremote_mutate.py self-test: ok\n"
                + "".join('EZSDR-E2E {"id": "c' + str(i) + '", "ok": true}\n' for i in range(16)))
    assert judge_e2e(0, good_e2e)[0] is True, "self-test: clean E2E with rc=0 passes"
    assert judge_e2e(1, good_e2e + "direct-exe e2e build failed\n")[0] is False, "self-test: nonzero rc fails E2E even after 16 ok records"

    # Major 2: noop aggregator rejects crashed/missing shards, missing rows, schema kills, and unexpected execution failures.
    nrows = [("m", "A"), ("m", "B"), ("m", "C")]
    ok_out = {r: "SURVIVED" for r in nrows}
    ok_sp = {("m", "A"): ("SURVIVED", ""), ("m", "B"): ("SURVIVED", "")}
    ok_ex = {("m", "C"): "unswitchable"}
    launched = [("h", 0), ("h", 1)]
    assert judge_noop(nrows, ok_out, ok_sp, ok_ex, launched, {("h", 0): 0, ("h", 1): 0})[0] is True, "self-test: complete noop passes"
    assert judge_noop(nrows, {("m", "A"): "SURVIVED", ("m", "B"): "SURVIVED"}, ok_sp, {}, launched, {("h", 0): 0})[0] is False, "self-test: crashed shard / missing row fails noop"
    assert judge_noop(nrows, ok_out, {("m", "A"): ("killed", ""), ("m", "B"): ("SURVIVED", "")}, ok_ex, launched, {("h", 0): 0, ("h", 1): 0})[0] is False, "self-test: schema-phase kill fails noop"
    assert judge_noop(nrows, ok_out, ok_sp, {("m", "C"): "build_failed"}, launched, {("h", 0): 0, ("h", 1): 0})[0] is False, "self-test: build_failed fails noop"
    assert judge_noop(nrows, ok_out, ok_sp, {("m", "C"): "unknown_reason"}, launched, {("h", 0): 0, ("h", 1): 0})[0] is False, "self-test: unknown exclusion reason fails noop"
    assert judge_noop(nrows, ok_out, ok_sp, {("m", "A"): "unswitchable", ("m", "C"): "unswitchable"}, launched, {("h", 0): 0, ("h", 1): 0})[0] is False, "self-test: candidate in both schema and excluded fails noop"
    assert judge_noop(nrows, ok_out, ok_sp, ok_ex, launched, {("h", 0): 0, ("h", 1): 0}, duplicates=[("schema", ("m", "A"))])[0] is False, "self-test: duplicate record fails noop"
    assert judge_noop(nrows, {**ok_out, ("m", "EXTRA"): "SURVIVED"}, ok_sp, ok_ex, launched, {("h", 0): 0, ("h", 1): 0})[0] is False, "self-test: unexpected id fails noop"

    print("remote_mutate.py self-test: ok")
    return 0


def main():
    argv = list(sys.argv[1:])
    if argv[:1] == ["--self-test"]:
        return self_test()
    if argv[:1] == ["--e2e"] and len(argv) == 2:
        return e2e(argv[1])
    noop_schema = False
    if argv[:1] == ["--noop-schema"]:
        noop_schema = True
        argv.pop(0)
    if len(argv) < 2:
        print(__doc__)
        return 2
    names = ALL if argv[0] == "all" else argv[0].split(",")
    hosts = [(h.split(":")[0], int(h.split(":")[1])) for h in argv[1].split(",")]
    wanted = set(argv[2:])
    # Rows are keyed by (list, id): an id can occur in two lists (maintenance's G rows and
    # phase7's, for example).
    records = [(name, r) for name in names
               for r in json.load(open(f"plan/{name}/tools/mutations.json", encoding="utf-8"))
               if not wanted or r["id"] in wanted]
    if noop_schema:
        records = [(n, r) for n, r in records if r.get("file", "").endswith(".rs") and "python" not in r and "equivalent" not in r and r.get("kill") != "bound"]
    rows = [(name, r["id"]) for name, r in records]
    slots = [(host, i) for host, n in hosts for i in range(n)]
    shards = pack_shards(records, slots)
    prefix = "noop" if noop_schema else ("-".join(names) if len(names) < 3 else "multi")
    tag = new_tag(prefix)
    work = f"{REMOTE}/{tag}"
    image = image_of(work)
    uniq = list(dict.fromkeys(h for h, _ in hosts))
    try:
        cpus_str, build_jobs, schema_env = parse_remote_config(CPUS, os.environ.get("EZSDR_MUTATE_SCHEMA", "1"))
    except ValueError as err:
        print(f"refused: {err}", file=sys.stderr)
        return 2
    outcomes = {}
    schema_outcomes = {}
    excluded_outcomes = {}
    dup_records = []
    launched_shards = []
    shard_rcs = {}
    mutate_flags = "--noop-schema " if noop_schema else ""
    try:  # whatever fails, every host's containers, dir and image are removed
        for host in uniq:
            upload(host, work)
        for (host, i), chunk in shards.items():
            if not chunk:
                continue
            launched_shards.append((host, i))
            manifest = [{"json": f"plan/{name}/tools/mutations.json", "ids": ids, "log": f"/out/{i}-{name}.log"}
                        for name in names if (ids := [rid for n, rid in chunk if n == name])]
            batch = base64.b64encode(json.dumps(manifest).encode()).decode()
            inner = (f"cd /src && export EZSDR_PYTHON=python3 CARGO_BUILD_JOBS={build_jobs} EZSDR_MUTATE_SCHEMA={schema_env}; "
                     f"echo {batch} | base64 -d > /tmp/batch.json && "
                     f"python3 plan/maintenance/tools/mutate.py {mutate_flags}--batch /tmp/batch.json /tmp/scratch > /out/{i}-batch.log 2>&1; "
                     f"echo $? > /out/{i}-rc")
            run(*SSH, host, f"docker run -d --rm --cpus={cpus_str} --name {REMOTE}-{tag}-{i} -v ~/{work}/src:/src:ro "
                             f"-v ~/{work}/out:/out {image} bash -c {shlex.quote(inner)} >/dev/null")
        print(f"{len(rows)} rows of {', '.join(names)} on {len(slots)} shards ({tag})", flush=True)
        for host in uniq:
            while run(*SSH, host, f"docker ps -q --filter name={REMOTE}-{tag}", capture_output=True).stdout.strip():
                time.sleep(10)
        for host in uniq:
            # Read per-shard completion markers before collecting logs; `if [ -e "$f" ]` exits 0 when a host has
            # no markers (either 0 assigned shards or all shards crashed before finishing) so logs still print.
            rc_out = run(*SSH, host, f"for f in {work}/out/*-rc; do if [ -e \"$f\" ]; then printf '%s %s\\n' \"$(basename \"$f\")\" \"$(cat \"$f\")\"; fi; done", capture_output=True).stdout
            for line in rc_out.splitlines():
                parts = line.split()
                if len(parts) == 2 and parts[0].endswith("-rc"):
                    try:
                        shard_rcs[(host, int(parts[0][:-3]))] = int(parts[1])
                    except ValueError:
                        pass
            # `tail -v` heads each shard's file with its name (the shard index); not a `--- name (host)` line, which gate.py reads as a list header.
            crash = run(*SSH, host, f"tail -v -n +1 {work}/out/*-batch.log 2>/dev/null || true", capture_output=True).stdout
            if crash:
                print(f"batch log on {host}:\n{crash}", end="" if crash.endswith("\n") else "\n")
            for name in names:
                out = run(*SSH, host, f"cat {work}/out/*-{name}.log 2>/dev/null || true", capture_output=True).stdout
                if out:
                    print(f"--- {name} ({host})\n{out}", end="")
                for line in out.splitlines():
                    if found := row_outcome(line):
                        key = (name, found[0])
                        if key in outcomes:
                            dup_records.append(("row", key))
                        outcomes[key] = found[1]
                    elif sp := fixed_field(SCHEMA_PHASE_LINE, line):
                        if isinstance(sp.get("id"), str) and isinstance(sp.get("outcome"), str):
                            key = (name, sp["id"])
                            if key in schema_outcomes:
                                dup_records.append(("schema", key))
                            schema_outcomes[key] = (sp["outcome"], sp.get("why", ""))
                    elif ex := fixed_field(SCHEMA_EXCLUDED_LINE, line):
                        if isinstance(ex.get("id"), str) and isinstance(ex.get("reason"), str):
                            key = (name, ex["id"])
                            if key in excluded_outcomes:
                                dup_records.append(("excluded", key))
                            excluded_outcomes[key] = ex["reason"]
    finally:
        cleanup_all(uniq, work)
    if noop_schema:
        ok, summary = judge_noop(rows, outcomes, schema_outcomes, excluded_outcomes, launched_shards, shard_rcs, duplicates=dup_records)
        print(summary)
        return 0 if ok else 1
    crashed = [(h, i, shard_rcs.get((h, i))) for h, i in launched_shards if shard_rcs.get((h, i)) not in (0, 1)]
    if crashed:
        print(f"crashed shards: {crashed}")
    missing = [row for row in rows if row not in outcomes]
    bad = sorted(row for row, o in outcomes.items() if o not in PASSED) + missing
    for name in names:
        n = [row for row in rows if row[0] == name]
        ok = sum(outcomes.get(row) in PASSED for row in n)
        print(f"{name}: {ok}/{len(n)} passed; not passed or missing: {[rid for nm, rid in bad if nm == name]}")
    print(f"{sum(o in PASSED for o in outcomes.values())}/{len(rows)} passed; not passed or missing: {[f'{n}/{r}' for n, r in bad]}")
    return 1 if bad or crashed else 0


if __name__ == "__main__":
    sys.exit(main())
