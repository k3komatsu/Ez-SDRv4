"""Receive Replay: two receive channels record 200 MS/s into the device memory and read out after the segment.

A chirp is transmitted by the same radio's host transmitter on channel 0 at the same instant the segment starts, so the marker
sits at the radio's transmit path delay (45 samples in simulation) in the capture (found modulo the chirp's period of 1024 samples, which the delay must stay below); the capture is answered after the record has been read out.

    python3 python/examples/replay_capture.py
    EZSDR_SERVER=<built with --features uhd> EZSDR_PROFILE=<a USRP profile> python3 python/examples/replay_capture.py

With EZSDR_PROFILE set the profile is used as written: the radio binding's selector needs "rx_replay": true, "link_gbps": [10],
two receive channels and a transmit channel on the same device as receive channel 0, and a "radio.rf_envelope" whose band reaches 100 MHz on each side of the
transmit centre (200 MS/s). It transmits: put at least 30 dB of
attenuation in the loopback. Needs numpy; matplotlib, when installed, adds replay_capture.png.
"""

import numpy as np

import ezsdr
from _common import SIM_PATH_DELAY, profile, pyplot, rx_gain_db, save, tx_gain_db

RATE = 200e6  # samples per second on both receive channels
L = 1024  # chirp samples in one marker period


def main(quick=False, runs_dir=None, figures=True):
    n = int(RATE * (0.002 if quick else 0.020))  # the record: samples a channel
    k = np.arange(L)
    x = (0.5 * np.exp(1j * np.pi * k * k / L)).astype(np.complex64)
    prof, expect = profile("replay_capture", runs_dir)
    if prof is not None:
        prof["bindings"]["radio"]["selector"].update(rx_replay=True, link_gbps=[10])
    rx = {0: ezsdr.Stream([0, 1], sample_rate=RATE, gain={0: rx_gain_db(), 1: rx_gain_db()})}
    tx = {0: ezsdr.Stream(0, sample_rate=RATE, gain={0: tx_gain_db()})}
    with ezsdr.connect(prof, runs_dir=runs_dir, rx=rx, tx=tx) as sdr:
        with sdr.aligned(sdr.after(0.1)):
            sdr.tx.repeat(x)
            sdr.rx.start(samples=n)
            asked = sdr.rx.request(n)
        y = sdr.rx.result(asked)
        sdr.tx.stop()
    peak = int(np.argmax(np.abs(np.correlate(y[0, : 2 * L - 1], x, mode="valid"))))
    print(f"marker at sample {peak} of channel 0, in {n} samples a channel")
    expected = None
    if expect:
        channel = round(expect["delay_ns"] * 1e-9 * RATE)
        expected = channel + SIM_PATH_DELAY
        print(f"expected {expected} = {channel} (channel delay) + {SIM_PATH_DELAY} (the simulated radio's own path delay)")
    if figures and (plt := pyplot()):
        fig, ax = plt.subplots(figsize=(7, 3))
        ax.plot(np.abs(y[0, : 2 * peak + 2 * L]))
        ax.axvline(peak, color="k", ls=":", label=f"peak index {peak}")
        ax.set(xlabel="sample in the capture", ylabel="|y|", title="the marker in a receive Replay capture")
        ax.legend()
        save(plt, fig, "replay_capture.png")
    return {"peak": peak, "expected": expected}


if __name__ == "__main__":
    main()
