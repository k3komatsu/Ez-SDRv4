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
import subprocess
import sys
import threading
import time

sys.dont_write_bytecode = True

import numpy as np  # noqa: E402

import ezsdr  # noqa: E402

ARGS = "addr=192.168.40.36"
BOARD = {"A": "obx", "B": "ubx"}  # X300 #1 as wired on 2026-12-14 (bench-env.md)
PRE_S = 20e-3  # the capture starts this far before `at`: before the issue (`at` - 5 ms), so an early play shows as an early onset
BASE_S = 5e-3  # the baseline: the capture's first 5 ms, which must be as quiet as the Run's idle capture
RUN = 8  # samples in a row over the threshold make an onset


def profile(slots, replay, bench_dir, freq=1e9, tx=True, rate=2e6):
    layout = [f"0:{s}:{BOARD[s]}:0" for s in slots]
    selector = {"args": [ARGS], "id": "usrp", "rx": layout, "tx": layout if tx else [], "link_gbps": [10]}
    if replay:
        selector["tx_replay"] = True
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
            "ezsdr.time": {"class": "hardware", "start_lead_ns": 2000000000},
            "radio.rf_envelope": {"allowed_bands": [{"lo_hz": freq - max(rate, 2e6) / 2, "hi_hz": freq + max(rate, 2e6) / 2}], "max_gain_db": 0.0, "tx_enabled": [True] * (len(slots) if tx else 0)},
        },
    }


def tone(channels, rate, length=4096):
    # Whole cycles in the period, at most 500 kHz off the 1 GHz carrier (inside the envelope's band) and at most rate/64; amplitude 0.5 (the bench's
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


def connect(a, rx_rate, tx=True):
    n = len(a.slots)
    chans = list(range(n))
    f = {c: a.freq for c in chans}
    rx = ezsdr.Stream(chans, sample_rate=rx_rate, frequency=f, gain={c: 0.0 for c in chans}, antenna={c: "RX2" for c in chans})  # the loopback lands on RX2
    txs = {0: ezsdr.Stream(chans, sample_rate=a.rate, frequency=f, gain={c: 0.0 for c in chans})} if tx else {}
    return ezsdr.connect(profile(a.slots, not a.host, a.dir, a.freq, tx, a.rate), runs_dir=os.path.join(a.dir, "runs"), rx={0: rx}, tx=txs)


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
                sdr.tx.repeat(x, at=t, wait=False)  # book only: waiting would pass `start`
                y = shape(sdr.rx.capture(n, at=start))
                row[which] = [onset(y[c], a.rate, quiet[c]) for c in range(n_ch)]
                sdr.tx.stop()
                sdr.sleep(0.2)
            print(json.dumps(row), flush=True)
    finally:
        manifest = sdr.close()
    print(json.dumps({"item": "onset_run", "slots": a.slots, "rate": a.rate, "host": a.host, "event_kinds": event_kinds(manifest or {}), "manifest": save(manifest or {}, a.dir, f"onset-{a.slots}")}))


LOOP_DELAY = 41  # samples from the device tick to the loopback capture (2026-12-14 #7: 40-42 at 1 and 10 MS/s)
ZERO_SAMPLES = 8192  # the zero play's length (01-replay.md: zero region)
NIC = "enp1s0f1np1"  # X300 #1's 10 GbE (bench-env.md): its carrier times a cable pull
SERVER_CUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "server-cut.sh")
_HOST_TC_LIBS = ["libbpf.so.1", "libelf.so.1", "libmnl.so.0", "libcap.so.2", "libm.so.6", "libxtables.so.12", "libc.so.6", "libz.so.1", "libzstd.so.1"]


def _tc(args):
    # The host's iproute2 tc in the server container's network namespace: the images carry BusyBox's tc, which has no netem (2026-12-14).
    libs = sum((["-v", f"/usr/lib/x86_64-linux-gnu/{l}:/usr/lib/x86_64-linux-gnu/{l}:ro"] for l in _HOST_TC_LIBS), [])
    return ["docker", "run", "--rm", "--net", "container:ezsdr-cut", "--cap-add", "NET_ADMIN"] + libs + ["-v", "/usr/sbin/tc:/usr/local/bin/tc:ro", "--entrypoint", "/usr/local/bin/tc", "ezsdr-v4-dev:uhd4.10"] + args.split()


def carrier():
    with open(f"/sys/class/net/{NIC}/carrier") as f:
        return f.read().strip() == "1"


def cut_link(how, record):
    """Cuts the server's link: `drop` (every packet of its namespace dropped in silence, as a pulled cable: 2026-12-14), `pull` (the owner pulls SFP1: timed by the NIC's carrier),
    `kill` (SIGKILL of the server container). Records the epoch times in `record`."""
    record["start"] = time.time()
    if how == "drop":
        record["steps"] = []
        for args in ("qdisc add dev eth0 root netem loss 100%", "qdisc add dev eth0 ingress", "filter add dev eth0 parent ffff: protocol all u32 match u32 0 0 action drop"):
            t = time.time()
            r = subprocess.run(_tc(args), capture_output=True, text=True)
            record["steps"].append([round(t, 3), round(time.time(), 3)])
            if r.returncode:
                record["error"] = r.stderr.strip()[-300:]
                return
        record["cut"] = record["steps"][0][1]  # the egress (the feeder's lease commands) is cut once the first step returns
    elif how == "kill":
        r = subprocess.run(["docker", "kill", "--signal", "KILL", "ezsdr-cut"], capture_output=True, text=True)
        record["cut"] = time.time()
        record["rc"] = r.returncode
        if r.returncode:
            record["error"] = "docker kill failed: " + r.stderr.strip()[-300:]
    else:
        with open(os.path.join(a_dir(), "PULL_NOW"), "w") as f:
            f.write(f"{time.time()}\n")
        deadline = time.time() + 300
        while carrier() and time.time() < deadline:
            time.sleep(0.001)
        if carrier():
            record["error"] = "the cable was not pulled within 300 s"
            return
        record["cut"] = time.time()
        deadline = time.time() + 180
        while not carrier() and time.time() < deadline:
            time.sleep(0.01)
        record["replugged"] = time.time() if carrier() else None


def a_dir():
    return os.environ["EZSDR_BENCH_DIR"]


def cmd_cut(a):
    if os.environ.get("EZSDR_SERVER") != SERVER_CUT:
        sys.exit(f"cut needs EZSDR_SERVER={SERVER_CUT} (the server in its own network namespace)")
    if a.cut == "pull" and not carrier():
        sys.exit(f"{NIC} has no carrier before the pull")
    sdr = connect(a, 1e6, tx=a.tx)
    record = {}
    if a.tx:
        sdr.tx.repeat(tone(len(a.slots), a.rate))
    t0 = time.time()
    timer = threading.Timer(a.cut_after, cut_link, (a.cut, record))
    timer.start()
    ended, why = None, None
    try:
        while time.time() - t0 < a.cut_after + 360:  # a pull waits up to 300 s for the owner
            if "error" in record or ("cut" in record and a.cut == "kill" and time.time() > record["cut"] + 10):
                break
            sdr.sleep(0.1)
    except Exception as e:
        ended, why = time.time(), f"{type(e).__name__}: {str(e)[:300]}"
    timer.join()
    manifest = None
    try:
        manifest = sdr.close()
    except Exception as e:
        why = f"{why} | close: {type(e).__name__}: {str(e)[:200]}"
    manifest = manifest or {}
    lost = [e for e in manifest.get("events", {}).get("delivered", []) if e.get("kind") == "ezsdr.DEVICE_LOST"]
    term = manifest.get("termination") or {}
    lost_after = None
    if lost and term and "cut" in record:
        # The loss's Run tick against the termination's (Run tick, wall time) pair: both on the 200 MHz device root.
        lost_after = round(term["host_utc_nanos"] / 1e9 - (term["at"]["ticks"] - lost[0]["time"]["ticks"]) / float(sdr._rate) - record["cut"], 3)
    print(json.dumps({"item": "cut", "cut": a.cut, "tx": a.tx, "slots": a.slots, "rate": a.rate, "freq": a.freq, "record": record,
                      "run_end_after_cut_s": round(ended - record["cut"], 3) if ended and "cut" in record else None, "why": why,
                      "device_lost_after_cut_s": lost_after, "device_lost": [e.get("payload") for e in lost], "termination": term.get("reason"),
                      "ends": [r for r in replay_rows(manifest) if r.get("row") == "end"], "event_kinds": event_kinds(manifest),
                      "bursts": section(manifest, "ezsdr.radio.uhd.bursts"),
                      "detached": [r.get("thread") for r in section(manifest, "ezsdr.radio.uhd.rejected") if "detached" in str(r.get("reason"))],
                      "manifest": save(manifest, a.dir, f"cut-{a.cut}") if manifest else None}))


def cmd_stopwin(a):
    """The RF while a Stop's zero play closes the burst (8c-3): each trial books a repeat, captures from `at` + 100 ms across the Stop at `at` + 150 ms and past its bound, and the
    Manifest's `end` row (the waveform's observed end, `end_tick`, and the zero play's confirmation, `confirmed_until`) places the windows: the waveform before the end, the zero
    play between them, and after the confirmation; each against the channel's idle power.
    `confirmed_until` is the last clean poll, not the zero play's end (Astra 2026-12-15): the zero play's end is the channel's first Replay `BurstAck` after `end_tick` in the
    `ezsdr.radio.uhd.async` section (both on the device root, as the capture's `at`), and the zero play is the ZERO_SAMPLES before it."""
    n_ch = len(a.slots)
    dur = 0.25 if a.rate <= 1e6 else 0.12
    n = int(dur * a.rate)
    sdr = connect(a, a.rate)
    caps = []
    shape = lambda y: y[None, :] if y.ndim == 1 else (y.T if y.shape[0] == n else y)
    try:
        root = float(sdr._rate)
        idle = shape(sdr.rx.capture(n, at=sdr.after(0.1)))
        quiet = [float(np.mean(np.abs(idle[c]) ** 2)) for c in range(n_ch)]
        x = tone(n_ch, a.rate)
        for trial in range(a.trials):
            t = sdr.after(0.5)
            start = {**t, "ticks": t["ticks"] + round(0.1 * root)}
            sdr.tx.repeat(x, at=t, wait=False)
            req = sdr.rx.request(n, at=start)
            sdr.wait_until({**t, "ticks": t["ticks"] + round(0.15 * root)})
            sdr.tx.stop()
            y = shape(sdr.rx.result(req))
            caps.append((start["ticks"], [np.abs(y[c]) ** 2 for c in range(n_ch)]))
            sdr.sleep(0.2)
    finally:
        manifest = sdr.close() or {}
    per = root / a.rate  # root ticks a sample
    ends = [r for r in replay_rows(manifest) if r.get("row") == "end"]
    acks = [r for s in manifest.get("sections", []) if s.get("name") == "ezsdr.radio.uhd.async" for r in s.get("content", []) if r.get("code") == "BurstAck" and r.get("replay")]
    guard = 64  # samples kept off each window edge
    if len(ends) != a.trials * n_ch:
        print(json.dumps({"item": "stopwin_error", "error": f"{len(ends)} end rows for {a.trials} trials x {n_ch} ports"}))
    for trial, (t0, ps) in enumerate(caps):
        row = {"item": "stopwin", "slots": a.slots, "rate": a.rate, "freq": a.freq, "trial": trial, "idle_db": [db(q) for q in quiet], "channels": []}
        for c, p in enumerate(ps):
            end = next((e for e in ends[trial * n_ch:(trial + 1) * n_ch] if e.get("port") == c), None) if len(ends) >= (trial + 1) * n_ch else None
            if not end or end.get("cause") != "stop" or end.get("end_tick") is None:
                row["channels"].append({"error": "no stop end row", "end": end})
                continue
            ack = next((r["tick"] for r in acks if r.get("channel") == c and r["tick"] > end["end_tick"]), None)
            if ack is None:
                row["channels"].append({"error": "no BurstAck after the end", "end": end})
                continue
            d = LOOP_DELAY
            i_end, i_ack = int((end["end_tick"] - t0) / per) + d, int((ack - t0) / per) + d  # where each shows in the capture
            i_zero = i_ack - ZERO_SAMPLES
            win = lambda lo, hi: db(np.mean(p[max(lo, 0):min(hi, len(p))])) if min(hi, len(p)) - max(lo, 0) >= 64 else None
            peak = lambda lo, hi: db(max((np.mean(p[k:k + 64]) for k in range(max(lo, 0), min(hi, len(p)) - 64, 64)), default=0)) if min(hi, len(p)) - max(lo, 0) >= 128 else None
            row["channels"].append({"end_sample": i_end, "ack_sample": i_ack, "end_to_ack_ms": round((i_ack - i_end) / a.rate * 1e3, 3), "clipped": i_ack + guard > len(p),
                                    "wave_db": win(i_end - int(20e-3 * a.rate), i_end - guard), "gap_db": win(i_end + guard, i_zero - guard),
                                    "zero_db": win(i_zero + guard, i_ack - guard), "zero_peak_db": peak(i_zero + guard, i_ack - guard),
                                    "after_db": win(i_ack + guard, i_ack + guard + int(20e-3 * a.rate)), "idle_db": db(quiet[c])})
        print(json.dumps(row), flush=True)
    npz = os.path.join(a.dir, f"stopwin-{a.slots}-{int(a.rate)}.{time.strftime('%H%M%S')}.npz")  # the power traces, to redo the windows offline
    np.savez_compressed(npz, starts=np.array([t for t, _ in caps]), power=np.array([np.array(ps, dtype=np.float32) for _, ps in caps]), idle=np.array(quiet))
    print(json.dumps({"item": "stopwin_run", "slots": a.slots, "rate": a.rate, "ends": len(ends), "acks": len(acks), "npz": npz, "event_kinds": event_kinds(manifest), "manifest": save(manifest, a.dir, f"stopwin-{a.slots}")}))


def cmd_config(a):
    """The transmit configure time of a Replay booking that changes its frequency (owner 2026-12-10): repeats alternately with a new frequency (`freq` -/+ 0.5 MHz) and with none,
    each booked 0.5 s ahead and Stopped; the Manifest gives each booking's receipt (`action_log`) and its upload's start (`started_at_tick`), which the configure delays."""
    sdr = connect(a, 1e6)
    kinds = []
    try:
        x = tone(len(a.slots), a.rate)
        for i in range(2 * a.trials):
            change = i % 2 == 0
            f = a.freq + (0.5e6 if (i // 2) % 2 else -0.5e6)
            sdr.tx.repeat(x, at=sdr.after(0.5), frequency={c: f for c in range(len(a.slots))} if change else None, wait=False)  # the Stop is timed from the booking
            kinds.append("change" if change else "none")
            sdr.sleep(0.6)
            sdr.tx.stop()
            sdr.sleep(0.2)
    finally:
        manifest = sdr.close() or {}
    receipts = [e["time"]["ticks"] for e in manifest.get("action_log", []) if e.get("action", {}).get("verb") == "start_repeat"]
    uploads = [r for r in replay_rows(manifest) if r.get("row") == "upload" and r.get("port", 0) == 0]
    root = float(sdr._rate)
    deltas = {"change": [], "none": []}
    if len(receipts) == len(uploads) == len(kinds):
        for kind, rec, up in zip(kinds, receipts, uploads):
            deltas[kind].append(round((up["started_at_tick"] - rec) / root * 1e3, 3))
    print(json.dumps({"item": "config", "slots": a.slots, "rate": a.rate, "freq": a.freq, "bookings": len(kinds), "receipts": len(receipts), "uploads": len(uploads),
                      "receipt_to_upload_ms": deltas, "event_kinds": event_kinds(manifest), "manifest": save(manifest, a.dir, f"config-{a.slots}")}))


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("cmd", choices=["long", "onset", "cut", "stopwin", "config"])
    p.add_argument("--slots", choices=["A", "B", "AB"], required=True)
    p.add_argument("--rate", type=float, required=True)
    p.add_argument("--seconds", type=float, default=300)
    p.add_argument("--trials", type=int, default=10)
    p.add_argument("--host", action="store_true", help="a host radio (no `replay` key): the reference")
    p.add_argument("--freq", type=float, default=1e9, help="carrier (Hz); the envelope allows +/- 1 MHz around it")
    p.add_argument("--cut", choices=["drop", "pull", "kill"], default="drop")
    p.add_argument("--cut-after", type=float, default=8)
    p.add_argument("--tx", action="store_true", help="cut: a Replay repeat plays during the cut")
    a = p.parse_args()
    a.dir = os.environ.get("EZSDR_BENCH_DIR") or sys.exit("set EZSDR_BENCH_DIR (absolute)")
    os.makedirs(os.path.join(a.dir, "capture"), exist_ok=True)
    {"long": cmd_long, "onset": cmd_onset, "cut": cmd_cut, "stopwin": cmd_stopwin, "config": cmd_config}[a.cmd](a)


if __name__ == "__main__":
    main()
