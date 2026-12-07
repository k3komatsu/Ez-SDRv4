"""Sample-exact timing: a transmit burst and a capture booked for the same device instant, over and over.

Ez-SDR books both at a ``TimePoint`` (``at=``), so the radio starts the burst and the recorder starts the capture on the same
device instant (v3's ``onTime`` and ``alignSize``), provided the booking is made ahead: a capture starts at ``at`` when its request
reaches the recorder before those samples do, so the example books 50 ms ahead. The transmitted chirp then sits at the same place
in every capture, and a correlation finds it at the same sample index every time (modulo the chirp's period of 1024 samples,
which the delay must stay below).

    python3 python/examples/timed_loopback.py                    # in simulation: the channel delays the chirp by 25 samples
    EZSDR_SERVER=<built with --features uhd> EZSDR_PROFILE=<a USRP profile> python3 python/examples/timed_loopback.py

What you should see: ten equal peak indices. In simulation the index is the channel's 25 samples plus the radio's own 45-sample
path delay; on a USRP it is the loopback's latency in samples, the same every repetition. Needs numpy;
matplotlib, when installed, adds ``timed_loopback.png``.
"""

import numpy as np

import ezsdr
from _common import profile, pyplot, rx_gain_db, save, tx_gain_db

L = 1024  # the waveform's period, longer than any delay we look for


def main(quick=False, runs_dir=None, figures=True):
    reps = 4 if quick else 10
    # A chirp has a sharp autocorrelation, so its correlation peak names the sample it starts on.
    k = np.arange(L)
    x = (0.5 * np.exp(1j * np.pi * k * k / L)).astype(np.complex64)
    prof, expect = profile("timed_loopback", runs_dir)
    peaks, captures = [], []
    with ezsdr.connect(prof, runs_dir=runs_dir, rx={0: ezsdr.Stream([0], gain={0: rx_gain_db()})}, tx={0: ezsdr.Stream([0], gain={0: tx_gain_db()})}) as sdr:
        rate = float(sdr.rx.sample_rate)
        for _ in range(reps):
            t = sdr.after(0.05)  # an instant ahead of the Run's clock: the same TimePoint books the burst and the capture
            sdr.tx.repeat(x, at=t)
            y = sdr.rx.capture(3 * L, at=t)
            # np.correlate(y, x) is sum y[n + j] conj(x[j]); the first period holds exactly one peak.
            peaks.append(int(np.argmax(np.abs(np.correlate(y, x, mode="valid"))[:L])))
            captures.append(y)
            sdr.tx.stop()
            sdr.sleep(0.05)  # the stop takes effect before the next burst is booked
    print(f"peak sample index over {reps} repetitions: {peaks}")
    expected = None
    if expect:
        channel = round(expect["delay_ns"] * 1e-9 * rate)
        expected = channel + expect["radio_path_delay_samples"]
        print(f"expected {expected} = {channel} (channel delay) + {expect['radio_path_delay_samples']} (the radio's own path delay): spread {max(peaks) - min(peaks)} samples")
    else:
        print(f"spread {max(peaks) - min(peaks)} samples (the latency itself is the loopback's)")
    if figures and (plt := pyplot()):
        fig, ax = plt.subplots(figsize=(7, 3.5))
        for y in captures:
            ax.plot(np.abs(y[: 2 * max(peaks) + 40]), lw=0.8, alpha=0.6)
        ax.axvline(peaks[0], color="k", ls=":", label=f"peak index {peaks[0]}")
        ax.set(xlabel="sample in the capture", ylabel="|y|", title=f"{reps} captures booked at the same instant as their burst")
        ax.legend()
        save(plt, fig, "timed_loopback.png")
    return {"peaks": peaks, "expected": expected}


if __name__ == "__main__":
    main()
