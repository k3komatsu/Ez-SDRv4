#!/usr/bin/env python3
"""Q53 (plan/phase8/53-capture-in-memory.md section 4): does evicting and allocating in-memory captures on the server's data thread add link drops?

Receive only; nothing here transmits. One Session per repetition, 1 channel, capture memory C (default 1 GiB, ``connect(capture_memory=...)``,
protocol.rs:131 / lib.rs:321). Per rate, two modes of --secs seconds each, --reps repetitions:
  a  baseline: captures of about 0.4*C one after another, each read (``result``) as it arrives: nothing is evicted.
  b  churn:    the same captures, never read, so each later one makes the server evict about 0.4*C and allocate.
Count of link drops of a repetition = gaps whose ``cause.kind`` is ``link_drop`` in the continuity of every capture (the ``sink.CAPTURE_WRITTEN``
event carries the artifact, so mode b sees them without reading a byte; a capture with a gap raises ``CaptureGap`` in mode a, whose artifact is
counted and then read with ``pieces``), plus the drops of the Run's links in the Manifest (``links[].drops``), added.
Verdict per rate, fixed before the run: PASS when b <= a, and b == 0 when a == 0.  ``evictions`` is not reported to a client (StoreStats stays in
the server), so it prints ``unknown``.

    PYTHONDONTWRITEBYTECODE=1 python3 plan/phase8/tools/q53_capture_churn.py --quick        # simulation, under a minute
    EZSDR_SERVER=<built with --features uhd> EZSDR_PROFILE=<X310 profile> python3 plan/phase8/tools/q53_capture_churn.py   # hardware: 200e6 and 100e6, 10 x 60 s x 2 modes per rate
Receive gain: --gain or EZSDR_RX_GAIN_DB, default 0 dB.
"""

import argparse
import os
import sys
import time

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "..", "python"))
import ezsdr  # noqa: E402
from ezsdr.session import CAPTURE_WRITTEN, REQUEST_REJECTED  # noqa: E402

AHEAD = 0.2  # seconds a capture is booked ahead so its request precedes its first sample (EA-17)


def count_gaps(artifact):
    """(link-drop gaps, samples they lost, other gaps) of one artifact's continuity: ``gaps[].cause.kind``, ``len`` and ``lost`` (continuity.rs:33,52-61)."""
    g = s = o = 0
    for m in artifact.get("continuity", []):
        for gap in m.get("gaps", []):
            if gap["cause"]["kind"] == "link_drop":
                g += 1
                s += gap["len"] - (gap.get("lost") or 0)
            else:
                o += 1
        o += len(m.get("channel_gaps", []))
    return g, s, o


def run_one(rate, mode, secs, cap, gain, runs_dir):
    stream = ezsdr.Stream([0], sample_rate=rate, gain={0: gain})
    t0 = time.monotonic()
    tot = [0, 0, 0]
    k = 0
    with ezsdr.connect(runs_dir=runs_dir, rx={0: stream}, capture_memory=cap) as sdr:
        rx = sdr.rx
        fs = float(rx.sample_rate)
        bps = sdr._recorder_bps(sdr._recorder(rx._radio, rx._number))
        n = int(0.4 * cap) // bps
        while time.monotonic() - t0 < secs:
            start = sdr._status()["events"]
            handle = rx.request(n, at=sdr.after(AHEAD))
            k += 1
            if mode == "a":
                try:
                    rx.result(handle)
                    continue
                except ezsdr.CaptureGap as e:
                    sdr.pieces(e.artifact)  # read it, so that nothing is held
                    artifact = e.artifact
            else:  # b: wait for the event and keep its artifact, read nothing
                dispatched = handle.entry["outcome"]["dispatched"]
                wait = {"within": sdr._duration(n / fs + 1.0 + AHEAD + 5)}
                artifact = None
                while artifact is None:
                    r, _ = sdr._call({"op": "wait_for", "kinds": [CAPTURE_WRITTEN, REQUEST_REJECTED], "from": start, **wait})
                    if r["index"] is None:
                        raise SystemExit(f"Q53 error: capture {k} not written in time")
                    start, wait = r["index"] + 1, {"until": r["horizon"]}
                    ev = r["event"]
                    if ev["payload"].get("action") in dispatched:
                        if ev["kind"] == REQUEST_REJECTED:
                            raise SystemExit(f"Q53 error: capture {k} rejected: {ev['payload']}")
                        artifact = ev["payload"]["artifact"]
            for i, v in enumerate(count_gaps(artifact)):
                tot[i] += v
    drops = sum(link.get("drops") or 0 for link in (sdr.manifest or {}).get("links", []))
    return k, tot[0] + drops, tot[1], tot[2], drops, time.monotonic() - t0


def main():
    p = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    p.add_argument("--rates", default="200e6,100e6")
    p.add_argument("--reps", type=int, default=10)
    p.add_argument("--secs", type=float, default=60)
    p.add_argument("--capture-memory", type=int, default=1 << 30, help="C in bytes")
    p.add_argument("--gain", type=float, default=float(os.environ.get("EZSDR_RX_GAIN_DB", "0")))
    p.add_argument("--runs-dir")
    p.add_argument("--quick", action="store_true", help="simulation: default rate, C = 4 MiB, 2 x 2 s x 2 modes")
    a = p.parse_args()
    rates = [None] if a.quick else [float(r) for r in a.rates.split(",")]
    if a.quick:
        a.reps, a.secs, a.capture_memory = 2, 2.0, 4 << 20
    ok = True
    for rate in rates:
        label = "default" if rate is None else int(rate)
        score = {"a": [], "b": []}
        for mode in "ab":
            for rep in range(a.reps):
                k, g, s, o, md, t = run_one(rate, mode, a.secs, a.capture_memory, a.gain, a.runs_dir)
                score[mode].append(g)
                print(f"Q53 rate={label} mode={mode} rep={rep} captures={k} link_drop_gaps={g} link_dropped_samples={s} other_gaps={o} evictions=unknown elapsed_s={t:.1f} manifest_link_drops={md}", flush=True)
        ta, tb = sum(score["a"]), sum(score["b"])
        if ta == 0 and tb > 0:
            v = f"FAIL baseline has 0 link drops, churn has {tb}"
        elif tb > ta:
            v = f"FAIL churn {tb} > baseline {ta}"
        else:
            v = "PASS"
        ok &= v == "PASS"
        print(f"VERDICT q53 rate={label} {v}", flush=True)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
