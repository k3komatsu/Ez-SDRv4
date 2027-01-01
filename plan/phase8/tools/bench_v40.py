"""The bench steps before v4.0 that go through the Python client (plan/maintenance/45-bench-2027-01.md §3.4).

    stop    a repeat Stopped N times: from the Stop's reply to the last sample heard, and silence once `tx.stop()` has returned
    retune  a receive restart at another frequency N times: how long the call takes, and that no start was late (transmits nothing)
    clip    a tone at transmit gain 0 dB and a high --rx-gain: a capture that reaches full scale warns
    late    `ezsdr.run` with a burst after the Run's planned end: Rejected
    cancel  `rx.stop(b)` of a start 1 s ahead and a start 100 ms behind its instant N times, with `at` and without: the next capture is whole (transmits nothing; #168)
    two     two USRPs, a code each at one instant, both receivers: the receive offset and the transmit offset, one connect a row

    EZSDR_SERVER=plan/phase8/tools/server-in-image.sh EZSDR_BENCH_DIR=<abs dir> PYTHONPATH=<tree>/python \
        python3 plan/phase8/tools/bench_v40.py stop --device addr=192.168.40.36:obx

`--mock` runs the same step on the simulated radio (EZSDR_SERVER: a local ezsdr-server). Every step but `retune` and `cancel` transmits: only after the owner's
attenuator confirmation for the day's wiring. One JSON row a trial and one `VERDICT <step> PASS|FAIL|INCONCLUSIVE` line; exit 1 unless PASS.
INCONCLUSIVE: what the step is about did not happen (no signal, no full scale, a gap in the capture), so it says nothing about the radio.
"""

import argparse
import json
import os
import sys
import time
import warnings

sys.dont_write_bytecode = True

import numpy as np  # noqa: E402

import ezsdr  # noqa: E402
from bench_profile import profile as usrp_profile  # noqa: E402

AMPLITUDE = 0.5  # the bench's transmit limit
STOP_BOUND_S = 11.05e-3  # note 44 §4: tx_in_flight_ns, 35 samples and the client's 1 ms, on an x3xx at 1 MS/s
CODE = 4096
VAGUE = "inconclusive: "


def recorder(doc, k):
    """Adds a recorder of receive stream ``k`` to ``doc``, a copy of stream 0's."""
    rec = json.loads(json.dumps(doc["bindings"]["rec"]))
    rec["feed"]["port"]["port"] = f"rx{k}_sc16"
    doc["bindings"][f"rec{k}"] = rec
    link = json.loads(json.dumps(doc["placements"]["links"][0]))
    link["from"]["port"], link["to"]["component"] = f"rx{k}_sc16", f"rec{k}"
    doc["placements"]["links"].append(link)


def make_profile(a, devices):
    if a.mock:
        with ezsdr.connect(runs_dir=os.path.join(a.dir, "runs")) as sdr:  # the server's default profile, read back
            doc = json.loads(json.dumps(sdr.profile))
        doc["bindings"]["rec"]["selector"]["dir"] = os.path.join(a.dir, "capture")
        selector = doc["bindings"]["radio"]["selector"]
        selector["devices"] = devices
        selector["link_gbps"] = [10] * devices
        selector["rx"] = selector["tx"] = [f"{i}:A:ubx:0" for i in range(devices)]
        # every transmitter reaches every receiver, as through the combiner and the splitter; 20 dB down keeps the sum in range
        doc["environment"]["sim.channel"] = {
            "couplings": [{"tx": "radio", "tx_channel": t, "rx": "radio", "rx_channel": r, "gain_db": a.mock_gain_db} for t in range(devices) for r in range(devices)],
            "noise_dbfs_at_0db_gain": {"radio": -80.0},
        }
    else:
        if len(a.device) != devices:
            raise SystemExit(f"{a.cmd} needs {devices} --device")
        doc = usrp_profile(a.device, os.path.join(a.dir, "capture"), 0.0, a.source0)
        half = max(a.rate, 2e6) / 2
        doc["environment"]["radio.rf_envelope"]["allowed_bands"] = [{"lo_hz": a.freq - half, "hi_hz": a.freq + half}]
        selector = doc["bindings"]["radio"]["selector"]
    for name in ("tx_replay", "rx_replay"):
        if getattr(a, name):
            selector[name] = True
    for k in range(1, devices):
        recorder(doc, k)
    return doc


def connect(a, devices=1, tx=True):
    doc = make_profile(a, devices)
    if not tx and not a.mock:  # a step that must not transmit has no transmit channel
        doc["bindings"]["radio"]["selector"]["tx"] = []
        doc["environment"].pop("radio.rf_envelope")
    streams = lambda gain, antenna: {k: ezsdr.Stream(k, sample_rate=a.rate, frequency={k: a.freq}, gain={k: gain}, antenna={k: antenna}) for k in range(devices)}
    return ezsdr.connect(doc, runs_dir=os.path.join(a.dir, "runs"), rx=streams(a.rx_gain, "RX2"), tx=streams(0.0, "TX/RX") if tx else {})


def row(a, **values):
    print(json.dumps({"item": a.cmd, "mock": a.mock, "rate": a.rate, **values}), flush=True)


def tone(rate, n=1000):
    return (AMPLITUDE * np.exp(2j * np.pi * 10 * np.arange(n) / n)).astype(np.complex64)  # ten cycles: off the X310's DC removal (KL-61)


def loud(y, steady):
    """The indices of the samples in the middle of a run of 8 whose mean power is over half of ``steady``: the same crossing at a rising and at a falling edge, so a delay taken at one cancels at the other."""
    return np.nonzero(np.convolve(np.abs(y) ** 2, np.ones(8) / 8, mode="same") > steady / 2)[0]


def cmd_stop(a):
    x, failed = tone(a.rate), a.failed
    with connect(a) as sdr:
        root, per = float(sdr._rate), float(sdr._rate) / a.rate
        quiet = float(np.mean(np.abs(sdr.rx.capture(int(20e-3 * a.rate), at=sdr.after(0.05))) ** 2)) + 1e-12
        at = sdr.after(0.1)
        n = int(2e-3 * a.rate)
        with sdr.aligned(at):
            sdr.tx.repeat(x)
            first = sdr.rx.request(n)
        y = sdr.rx.result(first)
        steady = float(np.mean(np.abs(y[n // 2 :]) ** 2))
        if steady < 20 * quiet:
            return [f"{VAGUE}the first repeat has mean power {steady:.1e} over {quiet:.1e} of noise"]
        delay = int(loud(y, steady)[0])  # samples from `at` to the receiver
        for trial in range(a.trials):
            if trial:
                sdr.tx.repeat(x)
            n = int(60e-3 * a.rate)
            start = sdr.after(0.02)
            request = sdr.rx.request(n, at=start)
            sdr.wait_until(start + 0.01)
            asked = sdr.now
            entry = sdr.tx.stop(wait=False)
            reply = sdr._now["ticks"]  # the Run's instant in the Stop's own reply
            with warnings.catch_warnings(record=True) as told:
                warnings.simplefilter("always")
                y = sdr.rx.result(request)
            heard = loud(y, steady)
            last = start["ticks"] + (int(heard[-1]) + 1 - delay) * per if heard.size else None
            after_reply = None if last is None else (last - reply) / root
            sdr.tx.repeat(x)
            sdr.tx.stop()
            left = loud(sdr.rx.capture(int(5e-3 * a.rate)), steady).size
            # whole, and loud up to the instant the Stop was asked at: else the capture says nothing about the Stop
            before = int((asked["ticks"] - start["ticks"]) / per)
            clear = not told and heard.size and loud(y[:before], steady).size > 0.9 * (before - delay)
            ok = bool(clear and after_reply <= STOP_BOUND_S and not left)
            row(a, trial=trial, delay_samples=delay, ask_to_reply_ms=round((reply - asked["ticks"]) / root * 1e3, 3), receipt=entry.get("time"),
                reply_to_last_ms=None if after_reply is None else round(after_reply * 1e3, 3), loud_after_return=int(left), warnings=[str(w.message)[:200] for w in told], ok=ok)
            if not ok:
                failed.append(f"{'' if clear else VAGUE}trial {trial}")
    return failed


def cmd_retune(a):
    with warnings.catch_warnings(record=True) as told:
        warnings.simplefilter("always")
        with connect(a, tx=False) as sdr:
            opened = len(told)  # what `connect` said of a coerced setting
            for trial in range(a.trials):
                f = a.freq2 if trial % 2 == 0 else a.freq
                sdr.rx.stop()
                t0 = time.monotonic()
                sdr.rx.start(frequency={0: f})
                wall = time.monotonic() - t0
                row(a, trial=trial, frequency=f, call_ms=round(wall * 1e3, 2), captured=len(sdr.rx.capture(1000)))
    late = [str(w.message)[:200] for w in told[opened:]]  # also those told when the Session closed
    row(a, warnings=late)
    return late


def cmd_clip(a):
    with connect(a) as sdr:
        sdr.tx.repeat(tone(a.rate))
        with warnings.catch_warnings(record=True) as told:
            warnings.simplefilter("always")
            y = sdr.rx.capture(int(5e-3 * a.rate))
        sdr.tx.stop()
    texts = [str(w.message) for w in told]
    peak = max(np.abs(y.real).max(), np.abs(y.imag).max())
    row(a, rx_gain=a.rx_gain, peak=round(float(peak), 4), warnings=texts)
    warned, rail = any("full scale" in t for t in texts), peak >= 1.0
    if warned == rail:
        return [] if rail else [f"{VAGUE}the peak is {peak:.3f}, below full scale (a front end may saturate there, KL-72): do not raise the transmit gain for it"]
    return [f"peak {peak:.4f}, warned {warned}"]


def cmd_late(a):
    eq = lambda value: {"kind": "eq", "value": value}
    reference, data = ezsdr.waveform(tone(a.rate))
    burst = {"kind": "tx_burst", "target": ezsdr.Target.resource("radio", "tx/s0"), "waveform": reference, "repeat": False, "late_policy": "drop_and_flag", "metadata": {}}
    spec = {
        "version": 1,
        "requirements": {"vocabularies": [{"id": "radio", "major": 2}, {"id": "sink", "major": 1}]},
        "resources": {"radio": {"kind": "radio.device", "requires": {
            "radio.tx.c0.stream": eq(0), "radio.tx.s0.sample_rate_hz": eq(a.rate), "radio.tx.c0.frequency_hz": eq(a.freq), "radio.tx.c0.gain_db": eq(0.0),
            # a simulated Run goes on to its next wakeup: without a recorded receive stream that is the burst itself
            "radio.rx.c0.stream": eq(0), "radio.rx.s0.sample_rate_hz": eq(a.rate), "radio.rx.c0.frequency_hz": eq(a.freq)}}},
        "outputs": [{"id": "rec", "kind": "sink.capture", "params": {"sink.capture_samples": 1000},
                     "feed": {"port": {"component": "radio", "port": "rx0_sc16"}, "policy": "drop_oldest", "capacity": 64}}],
        "schedule": [{"at": {"clock": "radio", "offset_ticks": int(0.2 * a.rate)}, "action": burst}],
    }
    doc = make_profile(a, 1)
    doc["bindings"]["rec"].pop("feed")  # the Spec's output names it
    try:
        ezsdr.run(spec, doc, inputs=[(reference, data)], duration=0.1, runs_dir=os.path.join(a.dir, "runs")).close()
    except ezsdr.Rejected as error:
        row(a, raised=str(error)[:300])
        return [] if "RM-16: the Run ended before the burst began" in str(error) else ["refused for another reason"]
    return ["a burst after the end was not refused"]


def lag(y, code):
    """Where ``code`` begins in ``y``, in samples with a fraction (a parabola through the peak and its neighbours: about 0.2 sample at worst), and the peak over the rest in dB."""
    n = len(y) + len(code)
    c = np.abs(np.fft.ifft(np.fft.fft(y, n) * np.conj(np.fft.fft(code, n))))[: len(y) - len(code) + 1]
    k = int(np.argmax(c))
    rest = np.delete(c, np.arange(max(k - 2, 0), min(k + 3, len(c))))
    if not 0 < k < len(c) - 1:
        return float(k), 0.0  # at the edge: nothing to compare
    left, peak, right = c[k - 1 : k + 2]
    return float(k + 0.5 * (left - right) / (left - 2 * peak + right)), float(20 * np.log10(peak / rest.max()))


def cmd_two(a):
    rng = np.random.default_rng(45)
    codes = [(AMPLITUDE * np.exp(0.5j * np.pi * rng.integers(0, 4, CODE))).astype(np.complex64) for _ in range(2)]
    failed = a.failed
    for trial in range(a.trials):
        with connect(a, devices=2) as sdr:
            n = 4 * CODE
            at = sdr.after(0.3)
            with sdr.aligned(at):
                for k in range(2):
                    sdr.tx_streams[k].repeat(codes[k]) if a.tx_replay else sdr.tx_streams[k].send(codes[k])
                if a.rx_replay:
                    for k in range(2):
                        sdr.rx_streams[k].start(samples=n)
                requests = [sdr.rx_streams[k].request(n) for k in range(2)]
            got = [sdr.rx_streams[k].result(requests[k]) for k in range(2)]
        # A repeat fills the capture with copies: the first period and the path's delay hold one whole code.
        found = [[lag(y[: 2 * CODE], code) for code in codes] for y in got]
        seen = min(peak for pair in found for _, peak in pair)
        rx = found[1][0][0] - found[0][0][0]  # code A at receiver 1 against receiver 0
        tx = found[0][1][0] - found[0][0][0]  # code B against code A at receiver 0
        found_all = seen >= 6
        ok = found_all and abs(rx) <= a.max_offset and abs(tx) <= a.max_offset
        row(a, trial=trial, tx_replay=a.tx_replay, rx_replay=a.rx_replay, lags=[[round(l, 2) for l, _ in pair] for pair in found], least_peak_db=round(seen, 1),
            rx_offset_samples=round(rx, 2), tx_offset_samples=round(tx, 2), ok=ok)
        if not ok:
            failed.append(f"trial {trial}" if found_all else f"{VAGUE}trial {trial}: a code stands out by {seen:.1f} dB only")
    return failed


def cmd_cancel(a):
    n, failed = int(10e-3 * a.rate), a.failed
    with warnings.catch_warnings(record=True) as told:
        warnings.simplefilter("always")
        with connect(a, tx=False) as sdr:
            sdr.rx.stop()
            opened = len(told)  # what `connect` said of a coerced setting
            for trial in range(a.trials):
                for timed in (True, False):
                    before = len(told)
                    at = sdr.after(1.0)
                    b = sdr.rx.start(at, samples=n, wait=False)
                    withdrawn = sdr.rx.request(n, at=at)
                    sdr.rx.stop(b)
                    sdr.rx.cancel(withdrawn)
                    then = at + 0.1 if timed else None
                    sdr.rx.start(then, samples=n, wait=False)
                    try:
                        # without `at` the request waits out the hole `b` left, which is longer than the default timeout
                        got, why = len(sdr.rx.result(sdr.rx.request(n, at=then), timeout=5.0)), None
                    except ezsdr.Error as error:
                        got, why = 0, str(error)[:300]
                    texts = [str(w.message) for w in told[before:]]
                    ok = got == n and (not texts if timed else len(texts) == 1 and "(KL-75)" in texts[0])
                    row(a, trial=trial, timed=timed, captured=got, error=why, warnings=[text[:200] for text in texts], ok=ok)
                    if not ok:
                        failed.append(f"trial {trial}{'' if timed else ' without at'}")
            late = sum(event["kind"] == "radio.LATE_COMMAND" for event in sdr.events())
    row(a, late_commands=late, warnings=[str(w.message)[:200] for w in told[opened:] if "(KL-75)" not in str(w.message)])
    return failed + ([f"{late} late command(s)"] if late else [])


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("cmd", choices=["stop", "retune", "clip", "late", "cancel", "two"])
    p.add_argument("--device", action="append", default=[], help="<UHD args>:<obx|ubx|cbx>, slot A; two for `two`")
    p.add_argument("--mock", action="store_true")
    p.add_argument("--mock-gain-db", type=float, default=-20.0)
    p.add_argument("--rate", type=float, default=1e6)
    p.add_argument("--freq", type=float, default=1e9)
    p.add_argument("--trials", type=int)
    p.add_argument("--freq2", type=float, default=2.45e9, help="`retune`: the other frequency")
    p.add_argument("--rx-gain", type=float, default=0.0)
    p.add_argument("--source0", choices=["internal", "external"], default="external", help="`two`: device 0's clock and time source (external: a distributor)")
    p.add_argument("--max-offset", type=float, default=1.0, help="`two`: samples")
    p.add_argument("--tx-replay", action="store_true")
    p.add_argument("--rx-replay", action="store_true")
    a = p.parse_args()
    if (a.tx_replay and a.cmd != "two") or (a.rx_replay and a.cmd not in ("two", "cancel")):
        p.error("--tx-replay is for `two`, --rx-replay for `two` and `cancel`: a Replay Stop has another bound")
    if a.cmd == "retune" and a.freq == a.freq2:
        p.error("--freq and --freq2 are the same: nothing would retune")
    a.trials = a.trials or (10 if a.cmd == "two" else 20)
    a.dir = os.environ.get("EZSDR_BENCH_DIR") or sys.exit("set EZSDR_BENCH_DIR (absolute)")
    os.makedirs(os.path.join(a.dir, "capture"), exist_ok=True)
    a.failed = []  # what failed before a gap ends the step still counts
    try:
        failed = {"stop": cmd_stop, "retune": cmd_retune, "clip": cmd_clip, "late": cmd_late, "cancel": cmd_cancel, "two": cmd_two}[a.cmd](a)
    except ezsdr.CaptureGap as gap:
        failed = a.failed + [f"{VAGUE}a capture has a gap: {gap}"]
    word = "PASS" if not failed else "INCONCLUSIVE " if all(why.startswith(VAGUE) for why in failed) else "FAIL "
    print(f"VERDICT {a.cmd} {word}" + "; ".join(failed))
    sys.exit(bool(failed))


if __name__ == "__main__":
    main()
