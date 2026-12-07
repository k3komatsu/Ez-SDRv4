"""Captures that stay honest: a gap is reported, never papered over (Stream Contract §23, EA-17).

    python3 python/examples/gaps.py                    # in simulation: an overrun injected 250 ms after T0 (env/gaps.json)
    EZSDR_SERVER=<built with --features uhd> EZSDR_PROFILE=<a USRP profile> EZSDR_RATE=100e6 python3 python/examples/gaps.py

When the receiver loses samples (an overrun: the host did not keep up), the stream restarts after a gap and the capture says so
instead of filling it with zeros. ``capture`` would hand back one array that hides the gap, so it raises ``CaptureGap`` before reading
a byte; ``sdr.pieces(e.artifact)`` returns what the capture really holds, the runs without a gap, each with the instant of its first
sample. In simulation the overrun is a fault written into the profile's environment; on a USRP it comes from asking more than the host can take
(``EZSDR_RATE``, default 100 MS/s, a capture of one second, booked 0.2 s ahead so that its request is there before its first sample): if none happens, the example says so and a higher rate will do.

What you should see: two pieces, the gap between them counted in samples and in milliseconds, and a following capture that is whole.
Needs numpy; matplotlib, when installed, adds ``gaps.png``.
"""

import os

import numpy as np

import ezsdr
from _common import on_hardware, profile, pyplot, rx_gain_db, save

AHEAD = 0.2  # seconds: the capture is booked this far ahead, so that its request reaches the recorder before the first sample (EA-17)


def main(quick=False, runs_dir=None, figures=True):
    prof, _ = profile("gaps", runs_dir)
    rate = float(os.environ.get("EZSDR_RATE", "100e6")) if on_hardware() else None
    stream = ezsdr.Stream([0], sample_rate=rate, gain={0: rx_gain_db()})
    with ezsdr.connect(prof, runs_dir=runs_dir, rx={0: stream}) as sdr:
        fs = float(sdr.rx.sample_rate)
        n = round(fs) if on_hardware() else 100_000  # in simulation: 200 ms to 300 ms after the start, across the overrun at 250 ms
        at = sdr.after(AHEAD)
        try:
            sdr.rx.capture(n, at=at)
            print(f"no gap in {n} samples" + (": try a higher EZSDR_RATE" if on_hardware() else " (the fault did not fall inside the capture)"))
            return {"gap": False}
        except ezsdr.CaptureGap as e:
            print(f"CaptureGap: {e}")
            artifact = e.artifact
        # A piece's start is a TimePoint on a SampleClock: its ticks are sample numbers, so on one clock a difference is a count of samples.
        pieces = sdr.pieces(artifact)
        if not pieces:
            print("the capture holds no sample (it was cut short before its first): nothing to show")
            return {"gap": True, "lengths": [], "gaps": [], "n": n, "span": None}
        rows, gaps = [], []
        for i, piece in enumerate(pieces):
            start, length = piece.start["ticks"], len(piece.samples)
            gap = start - rows[-1][0] - rows[-1][1] if rows and piece.start["domain"] == rows[-1][2] else None
            rows.append((start, length, piece.start["domain"]))
            gaps.append(gap)
            after = "" if gap is None else f", {gap} samples ({1e3 * gap / fs:.1f} ms) after the previous piece ends"
            invalid = "".join(f", channel {c}: {len(stretches)} invalid stretch(es)" for c, stretches in enumerate(piece.invalid) if stretches)
            print(f"piece {i}: starts at sample {start}, {length} samples{after}{invalid}")
        print(f"requested start: {at['ticks']} ticks of the Run's clock (booked {AHEAD} s ahead); the first piece starts at sample {rows[0][0]} of its SampleClock")
        lengths = [length for _, length, _ in rows]
        maps = artifact["continuity"]
        span = None
        if len(maps) == 1:
            span = maps[0]["end"]["ticks"] - maps[0]["first"]["ticks"]
        if span is not None and span - sum(lengths) > 0:
            print(f"pieces hold {sum(lengths)} samples; the capture spans {span}, so {span - sum(lengths)} were lost in the gap")
        else:  # not a gap: an invalid stretch, a restart, a partial capture or several SampleClocks; the reason is the CaptureGap's, printed above
            print(f"pieces hold {sum(lengths)} samples; no gap to count (the capture has {len(maps)} SampleClock map(s))")
        # The Session goes on: the next capture, past the restart, is whole.
        again = sdr.rx.capture(1000 if quick else 5000, at=sdr.after(AHEAD))
        print(f"the next capture: {len(again)} samples, whole")
    if figures and (plt := pyplot()):
        fig, ax = plt.subplots(figsize=(7, 2.5))
        for (start, length, _), gap in zip(rows, gaps):
            if gap:
                ax.barh(0, 1e3 * gap / fs, left=1e3 * (start - gap) / fs, color="tab:red", alpha=0.4, label="gap")
            ax.barh(0, 1e3 * length / fs, left=1e3 * start / fs, color="tab:blue", label="piece")
        handles, labels = ax.get_legend_handles_labels()
        ax.legend(dict(zip(labels, handles)).values(), dict(zip(labels, handles)).keys(), loc="upper left", bbox_to_anchor=(1.01, 1))
        ax.set(xlabel="time on the receive SampleClock (ms)", yticks=[], title="the pieces of one capture, and the gap between them")
        save(plt, fig, "gaps.png")
    return {"gap": True, "lengths": lengths, "gaps": gaps, "n": n, "span": span}


if __name__ == "__main__":
    main()
