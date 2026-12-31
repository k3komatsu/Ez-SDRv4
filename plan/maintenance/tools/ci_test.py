#!/usr/bin/env python3
"""ci_test.py <cargo nextest run arguments>: the gate's `test` step for GitHub's CI, without the doctests. A test that failed and wrote an
`EZSDR-TIMING:` marker (the host missed a precondition; not a verdict) is re-run alone by the gate's own rule, `gate.excuse_timing`; any other failure stays one."""
import sys

sys.dont_write_bytecode = True
import subprocess
from pathlib import Path

import gate

gate.ROOT = str(Path(__file__).resolve().parents[3])

argv = ["cargo", "nextest", "run", "--color", "never", "--no-fail-fast", "--status-level", "fail", "--final-status-level", "slow", *sys.argv[1:]]
with subprocess.Popen(argv, cwd=gate.ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace") as run:
    lines = []
    for line in run.stdout:
        print(line, end="", flush=True)
        lines.append(line)
text = "".join(lines)
counts, reasons = gate.judge("test", run.returncode, text)


def rerun(package, binary, path):
    code, again = gate.run_rerun(gate.rerun_argv(package, binary, path, "local"))
    print(again, flush=True)
    return code, again


if run.returncode == 100:  # nextest ran every test and some failed; any other code (a build error, a cancelled run) is never excused
    counts, reasons = gate.excuse_timing("test", counts, reasons, text, rerun)
if counts and not counts["passed"] + counts["failed"]:
    reasons.append("test: no test ran")
print(counts, *reasons, sep="\n")
sys.exit(1 if reasons else 0)
