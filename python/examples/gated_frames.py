"""Keeping requests waiting, and joining a frame by time (EA-17, EA-17f, EA-17g): captures from a squelch that leaves the silence out.

    cargo build -p ezsdr-acceptance --bin ezsdr-example-server
    EZSDR_EXAMPLE_SERVER=<target>/debug/ezsdr-example-server PYTHONPATH=python python3 python/examples/gated_frames.py

A transmitter repeats a long waveform: a 3 000-sample chirp (a frame) and then silence. A squelch component between the radio and the recorder passes the 2 000-sample
blocks that hold signal and leaves the others out, so the recorder hears the frames in runs with the silence missing between them. The receiver keeps ``DEPTH`` requests of
``N`` samples waiting and, each time the oldest one ends or times out, adds one: a request that waits for a frame longer than ``TIMEOUT`` is cancelled (``sdr.output(...).pieces``
raises ``CaptureTimeout``, whose ``artifact`` holds what it had, possibly nothing, and the request is gone), the next one is served from where the last one ended. A frame is longer than one capture, so it is found by joining
a piece to the one before it whenever its SampleClock time is the other's end, and by correlating the joined run with the frame.

This example needs the example embedding server (README): the shipped server has no squelch to run. It runs in simulation only: with ``EZSDR_PROFILE`` set it refuses, as it transmits. Needs numpy.
"""

import collections

import numpy as np

import ezsdr
from _common import on_hardware, pyplot, save
from _squelch import documents, example_server

N = 3000  # samples a request asks for: less than a frame and a gap, so that a frame spans two captures
DEPTH = 3  # requests kept waiting
TIMEOUT = 0.012  # seconds of Run time a request may wait: shorter than the silence between two frames
PERIOD = 20_000  # samples from one frame to the next
FRAME = 3000


def frame_waveform():
    """The chirp the transmitter sends: unit-less phase ``pi * k^2 / FRAME`` at amplitude 0.5, so that its correlation peak is sharp."""
    k = np.arange(FRAME)
    return (0.5 * np.exp(1j * np.pi * k * k / FRAME)).astype(np.complex64)


def waveform():
    x = np.zeros(PERIOD, dtype=np.complex64)
    x[1000 : 1000 + FRAME] = frame_waveform()
    return x


def join(pieces, runs):
    """Appends ``pieces`` to ``runs``, a list of ``[domain, start, [the samples of each piece]]``: a piece that begins on the SampleClock tick the last run ends at continues it."""
    for piece in pieces:
        domain, start = piece.start["domain"], piece.start["ticks"]
        if runs and runs[-1][0] == domain and runs[-1][1] + sum(len(s) for s in runs[-1][2]) == start:
            runs[-1][2].append(piece.samples[0])  # (channels, n): the squelch's output has one channel
        else:
            runs.append([domain, start, [piece.samples[0]]])


def pieces_of(sdr, out, handle):
    """What the request recorded, whether it filled or timed out: ``[]`` when it had not started."""
    try:
        return out.pieces(handle, TIMEOUT)
    except ezsdr.CaptureTimeout as e:
        return [] if e.artifact is None else sdr.pieces(e.artifact)


def frames_in(run):
    """``(offset, spans)`` of each frame found in a run: its offset in the joined samples and whether it crosses the boundary between two pieces."""
    domain, start, parts = run
    samples, template = np.concatenate(parts), frame_waveform()
    if len(samples) < len(template):
        return []  # a shorter run is no frame (and np.correlate would swap its arguments)
    correlation = np.abs(np.correlate(samples, template, "valid"))
    peak = float(np.sum(np.abs(template) ** 2))
    found, edges = [], np.cumsum([len(p) for p in parts])[:-1]
    for i in np.flatnonzero(correlation > 0.9 * peak):
        if found and i - found[-1][0] < FRAME:
            continue
        found.append((int(i), any(i < e < i + FRAME for e in edges)))
    return found


def main(quick=False, runs_dir=None, figures=True):
    rounds = 24 if quick else 48  # requests made in all
    if on_hardware():
        raise ezsdr.Error("gated_frames transmits and runs in simulation only: unset EZSDR_PROFILE")
    with ezsdr.connect(server=example_server(), runs_dir=runs_dir) as sdr:
        base = sdr.profile
    prof, spec = documents(base)
    runs, short, requests = [], 0, 0
    with ezsdr.connect(prof, server=example_server(), runs_dir=runs_dir, rx={0: [0]}, tx={0: [0]}, session_spec=spec) as sdr:
        out = sdr.output("rec")
        sdr.sleep(0.001)  # puts the frames on the squelch's 2 ms blocks: connect() returned 1 ms into the Run
        sdr.tx.repeat(waveform())  # returns when it is out
        waiting = collections.deque(out.request(N) for _ in range(DEPTH))
        requests += DEPTH
        while requests < rounds:
            handle = waiting.popleft()
            pieces = pieces_of(sdr, out, handle)
            if sum(p.samples.shape[-1] for p in pieces) < N:
                short += 1  # it timed out: cancelled (nothing, or what it had recorded)
            join(pieces, runs)
            waiting.append(out.request(N))  # one ends or times out, one is added
            requests += 1
        for handle in waiting:  # the requests still waiting are part of the observation
            pieces = pieces_of(sdr, out, handle)
            short += sum(p.samples.shape[-1] for p in pieces) < N
            join(pieces, runs)
        # A request booked for later that you stop waiting for is cancelled before it starts: nothing comes back, and the Manifest records the refusal as a Warning.
        print(f"a request booked 1 s ahead, given up after {TIMEOUT} s: {pieces_of(sdr, out, out.request(N, at=sdr.after(1.0)))}")
    found = []
    for run in runs:
        for offset, spans in frames_in(run):
            found.append({"at": run[1] + offset, "spans": spans})
    for f in found:
        print(f"a frame at sample {f['at']} of the receive SampleClock" + (" (across two captures)" if f["spans"] else ""))
    print(f"{len(found)} frames found in {len(runs)} runs, {sum(f['spans'] for f in found)} across two captures; {short} requests timed out")
    omitted = sum(1 for a in sdr.manifest["artifacts"]["rec"] for m in a["continuity"] for g in m["gaps"] if g["cause"]["kind"] == "omitted")
    # A request cancelled before it started is a Warning (HD-11), not a failure.
    cancelled = [(e["severity"], e["payload"]["reason"]) for e in sdr.manifest["events"]["delivered"] if e["kind"] == "sink.REQUEST_REJECTED"]
    print(f"{len(cancelled)} requests cancelled before they started: sink.REQUEST_REJECTED {sorted(set(cancelled))}")
    print(f"{omitted} gaps of cause Omitted in the artifacts (the silence the squelch left out)")
    if figures and (plt := pyplot()):
        fig, ax = plt.subplots(figsize=(7, 2.5))
        for domain, start, parts in runs:
            n = sum(len(p) for p in parts)
            ax.barh(0, n / 1e3, left=start / 1e3, color="tab:blue")
        for f in found:
            ax.axvline(f["at"] / 1e3, color="tab:green")
        ax.set(xlabel="ms on the receive SampleClock", yticks=[], title="runs the squelch passed (blue), frames found (green)")
        save(plt, fig, "gated_frames.png")
    return {"found": found, "runs": len(runs), "timeouts": short, "omitted": omitted, "cancelled": cancelled, "period": PERIOD}


if __name__ == "__main__":
    main()
