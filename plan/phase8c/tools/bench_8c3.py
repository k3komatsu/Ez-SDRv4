"""8c-3 bench, part 1: the Replay radio through the UHD Module, driven from the Python client (no crate code changed).

The hardware tests (`hw_8c2b_*`) lay out slot A's board only (`tests/common/mod.rs` `layout_of`), so slot B and the mixed OBX + UBX
two-port layout are reached here, through a hand-written BindingProfile. Every invocation transmits into the loopback: run it only after
the owner's attenuator confirmation for the day's wiring.

    long   --slots A|B|AB --rate R --seconds S      a repeat for S seconds, Stopped; the Manifest's Replay rows and the Run's events
    onset  --slots A|B|AB --rate R --trials N [--host]
           each trial: repeat 1 at t with a capture from t - 1 ms on the same slots, Stop, then repeat 2 at a later t2 with its capture
           (#142's RF check through the Module: the Provider's zero close must leave repeat 2 waiting for t2); the RF onset per channel
           against t. --host runs the same on a host radio (the reference for the two-port alignment).

    EZSDR_SERVER=plan/phase8/tools/server-in-image.sh EZSDR_BENCH_DIR=<abs dir> PYTHONPATH=<tree>/python python3 bench_8c3.py onset --slots AB --rate 1e6 --trials 10

One JSON row per run or trial on stdout; the Manifest of each Session is written to EZSDR_BENCH_DIR.
"""

import argparse
import json
import os
import sys
import time

sys.dont_write_bytecode = True

import numpy as np  # noqa: E402

import ezsdr  # noqa: E402

ARGS = "addr=192.168.40.36"
BOARD = {"A": "obx", "B": "ubx"}  # X300 #1 as wired on 2026-12-14 (bench-env.md)
PRE_S = 20e-3  # the capture starts this far before `at`: before the issue (`at` - 5 ms), so an early play shows as an early onset
BASE_S = 5e-3  # the baseline: the capture's first 5 ms, which must be as quiet as the Run's idle capture
RUN = 8  # samples in a row over the threshold make an onset


def profile(slots, replay, bench_dir):
    layout = [f"0:{s}:{BOARD[s]}:0" for s in slots]
    selector = {"args": [ARGS], "id": "usrp", "rx": layout, "tx": layout, "link_gbps": [10]}
    if replay:
        selector["replay"] = True
    return {
        "version": 1,
        "bindings": {
            "radio": {
                "module": {"id": "ezsdr.radio.uhd", "version": {"major": 0, "minor": 4, "patch": 0}},
                "profile": {"name": "x3xx", "version": {"major": 0, "minor": 1, "patch": 0}},
                "selector": selector,
            },
            "rec": {
                "module": {"id": "ezsdr.sink.capture", "version": {"major": 1, "minor": 2, "patch": 0}},
                "selector": {"dir": os.path.join(bench_dir, "capture")},
                "feed": {"port": {"component": "radio", "port": "rx0_sc16"}, "policy": "drop_oldest", "capacity": 64},
            },
        },
        "authority": "radio",
        "placements": {
            "links": [{
                "link": {"id": "ezsdr.link.host", "version": {"major": 1, "minor": 0, "patch": 0}},
                "from": {"component": "radio", "port": "rx0_sc16"},
                "to": {"component": "rec", "port": "in"},
            }]
        },
        "environment": {
            "ezsdr.time": {"class": "hardware_in_loop", "start_lead_ns": 2000000000},
            "ezsdr.rf_path": {"path": "cabled"},
            "radio.rf_envelope": {"allowed_bands": [{"lo_hz": 999e6, "hi_hz": 1001e6}], "max_gain_db": 0.0, "tx_enabled": [True] * len(slots)},
        },
    }


def tone(channels, rate, length=4096):
    # Whole cycles in the period, at most 500 kHz off the 1 GHz carrier (inside the 999-1001 MHz band) and at most rate/64; amplitude 0.5 (the bench's
    # TX limit); the length is even (RM-13's alignment 2).
    cycles = max(1, min(length // 64, int(5e5 * length / rate)))
    k = np.arange(length)
    x = (0.5 * np.exp(2j * np.pi * cycles * k / length)).astype(np.complex64)
    return np.tile(x, (channels, 1)) if channels > 1 else x


def event_kinds(manifest):
    """The Run's event counters that are not zero, by kind."""
    return {c["kind"]: c["count"] for c in manifest.get("events", {}).get("counters", []) if c.get("count")}


def section(manifest, name):
    rows = []
    for s in manifest.get("sections", []):
        if s.get("name") == name and isinstance(s.get("content"), list):
            rows += s["content"]
    return rows


def replay_rows(manifest):
    return section(manifest, "ezsdr.radio.uhd.replay")


def save(manifest, bench_dir, name):
    path = os.path.join(bench_dir, f"{name}.{time.strftime('%H%M%S')}.manifest.json")
    with open(path, "w") as f:
        json.dump(manifest, f)
    return path


def connect(a, rx_rate):
    n = len(a.slots)
    rx = ezsdr.Stream(list(range(n)), sample_rate=rx_rate, gain={c: 0.0 for c in range(n)}, antenna={c: "RX2" for c in range(n)})  # the loopback lands on RX2
    tx = ezsdr.Stream(list(range(n)), sample_rate=a.rate, gain={c: 0.0 for c in range(n)})
    return ezsdr.connect(profile(a.slots, not a.host, a.dir), runs_dir=os.path.join(a.dir, "runs"), rx={0: rx}, tx={0: tx})


def cmd_long(a):
    sdr = connect(a, 1e6)
    try:
        sdr.tx.repeat(tone(len(a.slots), a.rate))
        sdr.sleep(a.seconds)
        sdr.tx.stop()
        sdr.sleep(0.5)
    finally:
        manifest = sdr.close()
    rows = replay_rows(manifest or {})
    by_row = {}
    for r in rows:
        by_row[str(r.get("row"))] = by_row.get(str(r.get("row")), 0) + 1
    print(json.dumps({"item": "long", "slots": a.slots, "rate": a.rate, "seconds": a.seconds, "host": a.host, "replay_rows": by_row,
                      "ends": [r for r in rows if r.get("row") == "end"], "sections": sorted({x.get("name") for x in (manifest or {}).get("sections", [])}), "event_kinds": event_kinds(manifest or {}), "manifest": save(manifest or {}, a.dir, f"long-{a.slots}")}))


def db(p):
    return round(10 * np.log10(float(p) + 1e-20), 1)


def onset(y, rate, quiet):
    """One channel's capture from `at` - PRE_S: its baseline (the first BASE_S) against the idle capture's power `quiet`, and the first sample that starts RUN samples in a
    row 10 dB over the idle power, in samples after `at` (negative: before it). `class` is ok, early (an onset before `at`), loud_baseline (the baseline more than 3 dB over
    idle: something radiated before the issue), or missing (no onset)."""
    p = np.abs(y) ** 2
    pre, base = int(PRE_S * rate), int(BASE_S * rate)
    baseline = float(np.mean(p[:base]))
    over = (p > 10 * quiet).astype(np.int8)
    runs = np.convolve(over, np.ones(RUN, dtype=np.int8), mode="valid") == RUN
    hits = np.nonzero(runs)[0]
    first = int(hits[0]) - pre if hits.size else None
    cls = "loud_baseline" if baseline > 2 * quiet else "missing" if first is None else "early" if first < 0 else "ok"
    return {"onset_samples": first, "baseline_db": db(baseline), "class": cls}


def cmd_onset(a):
    n_ch = len(a.slots)
    n = int(PRE_S * a.rate) + max(int(2e-3 * a.rate), 256)
    sdr = connect(a, a.rate)
    shape = lambda y: y[None, :] if y.ndim == 1 else (y.T if y.shape[0] == n else y)  # (channels, samples)
    try:
        idle = shape(sdr.rx.capture(n, at=sdr.after(0.1)))  # nothing booked: the idle power of each channel
        quiet = [float(np.mean(np.abs(idle[c]) ** 2)) for c in range(n_ch)]
        print(json.dumps({"item": "idle", "slots": a.slots, "rate": a.rate, "host": a.host, "idle_db": [db(q) for q in quiet]}), flush=True)
        x = tone(n_ch, a.rate)
        for trial in range(a.trials):
            row = {"item": "onset", "slots": a.slots, "rate": a.rate, "host": a.host, "trial": trial}
            for which in ("first", "second"):
                t = sdr.after(0.5)
                start = {**t, "ticks": t["ticks"] - round(PRE_S * float(sdr._rate))}  # the root's tick rate (the client keeps it private)
                sdr.tx.repeat(x, at=t)
                y = shape(sdr.rx.capture(n, at=start))
                row[which] = [onset(y[c], a.rate, quiet[c]) for c in range(n_ch)]
                sdr.tx.stop()
                sdr.sleep(0.2)
            print(json.dumps(row), flush=True)
    finally:
        manifest = sdr.close()
    print(json.dumps({"item": "onset_run", "slots": a.slots, "rate": a.rate, "host": a.host, "event_kinds": event_kinds(manifest or {}), "manifest": save(manifest or {}, a.dir, f"onset-{a.slots}")}))


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("cmd", choices=["long", "onset"])
    p.add_argument("--slots", choices=["A", "B", "AB"], required=True)
    p.add_argument("--rate", type=float, required=True)
    p.add_argument("--seconds", type=float, default=300)
    p.add_argument("--trials", type=int, default=10)
    p.add_argument("--host", action="store_true", help="a host radio (no `replay` key): the reference")
    a = p.parse_args()
    a.dir = os.environ.get("EZSDR_BENCH_DIR") or sys.exit("set EZSDR_BENCH_DIR (absolute)")
    os.makedirs(os.path.join(a.dir, "capture"), exist_ok=True)
    {"long": cmd_long, "onset": cmd_onset}[a.cmd](a)


if __name__ == "__main__":
    main()
