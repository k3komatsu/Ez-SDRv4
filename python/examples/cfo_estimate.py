"""Carrier frequency offset: tune the receiver away from the transmitter and estimate the offset from what it hears.

A constant is transmitted at ``f``; the receiver is tuned to ``f - delta``, so it hears the constant rotating at ``delta``. The estimate
is the phase of the lag-1 autocorrelation, ``angle(sum y[n+1] conj(y[n])) * rate / 2 pi``, which holds for ``|delta| < rate / 2``. Each
capture drops its first 24 samples, the receive start's settling head (KL-47). The estimate is compared with the difference of the
two frequencies the Session accepted (the effective ones, not a read-back from the device), not with the one asked for.

    python3 python/examples/cfo_estimate.py                      # in simulation: a channel with a delay and a little noise
    EZSDR_SERVER=<built with --features uhd> EZSDR_PROFILE=<a USRP profile> python3 python/examples/cfo_estimate.py

What you should see: a table of the offset asked for, the one applied (the accepted difference), the estimate and the error, within a few tens of Hz.
Needs numpy; matplotlib, when installed, adds ``cfo_estimate.png``.
"""

import numpy as np

import ezsdr
from _common import profile, pyplot, rx_gain_db, save, tx_gain_db

F = 1.0e9  # the transmit frequency
HEAD = 24  # the receive start's settling head at 1 MS/s (KL-47)


def main(quick=False, runs_dir=None, figures=True):
    # Offsets inside the receiver's passband (|delta| <= 0.3 rate), both signs.
    deltas = [-250e3, 1e3] if quick else [-250e3, -1e3, 1e3, 50e3, 250e3]
    n = 10_000
    x = np.full(1024, 0.5, np.complex64)
    prof, _ = profile("cfo_estimate", runs_dir)
    rows = []
    tx = {0: ezsdr.Stream([0], frequency={0: F}, gain={0: tx_gain_db()})}
    rx = {0: ezsdr.Stream([0], frequency={0: F - deltas[0]}, gain={0: rx_gain_db()})}
    with ezsdr.connect(prof, runs_dir=runs_dir, rx=rx, tx=tx) as sdr:
        rate = float(sdr.rx.sample_rate)
        sdr.tx.repeat(x)
        sdr.sleep(0.05)  # the repeat is radiating before the first capture starts (an untimed start waits for the command lead)
        for i, delta in enumerate(deltas):
            if i:
                sdr.rx.stop()
                sdr.rx.start(frequency={0: F - delta})
            y = sdr.rx.capture(HEAD + n)[HEAD:]
            estimate = float(np.angle(np.sum(y[1:] * np.conj(y[:-1]))) * rate / (2 * np.pi))
            applied = float(sdr.tx_channels[0].frequency - sdr.rx_channels[0].frequency)
            rows.append({"set_hz": delta, "applied_hz": applied, "estimate_hz": estimate})
        sdr.tx.stop()
    print(f"{'set (Hz)':>12} {'applied (Hz)':>14} {'estimate (Hz)':>14} {'error (Hz)':>11}")
    for r in rows:
        print(f"{r['set_hz']:12.0f} {r['applied_hz']:14.1f} {r['estimate_hz']:14.1f} {r['estimate_hz'] - r['applied_hz']:11.1f}")
    if figures and (plt := pyplot()):
        fig, ax = plt.subplots(figsize=(6, 3.5))
        ax.plot([r["applied_hz"] / 1e3 for r in rows], [(r["estimate_hz"] - r["applied_hz"]) for r in rows], "o-")
        ax.set(xlabel="applied offset (kHz)", ylabel="estimate - applied (Hz)", title="carrier frequency offset estimate")
        save(plt, fig, "cfo_estimate.png")
    return {"rows": rows}


if __name__ == "__main__":
    main()
