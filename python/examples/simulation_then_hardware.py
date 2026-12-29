"""Try a receiver in simulation, then on hardware: the same code, the same rules.

A receiver written in numpy: it finds a known chirp in a capture, and estimates its delay, its gain and the signal-to-noise ratio
of what came back. In simulation the channel is the profile's environment (``env/receiver.json``): a coupling 3 dB down with a delay
of 40 us, and receive noise of -40 dBFS, so every estimate can be compared with the value that was set. The example sweeps the
transmit gain, which moves the SNR. The receiver then runs unchanged on an X310 when ``EZSDR_PROFILE`` names a USRP profile: there
nothing is set and the example prints what it measures, at the gains ``EZSDR_TX_GAINS`` names (or one point at ``EZSDR_TX_GAIN_DB``,
default 0). The software radio also enforces the hardware's envelope: a request the X310 refuses (a transmit gain beyond the UBX's
31.5 dB, say; the example asks for 100 dB, which no profile accepts, so it can never configure hardware at a gain you did not choose) is refused at ``connect``, before anything runs, and the example shows one.

    python3 python/examples/simulation_then_hardware.py
    EZSDR_SERVER=<built with --features uhd> EZSDR_PROFILE=<a USRP profile> EZSDR_TX_GAINS=0,10 python3 python/examples/simulation_then_hardware.py

What you should see: four lines, one per transmit gain, each estimate beside the value that was set (the delay exact, the gain and the
SNR within a fraction of a dB), then the refusal's reason (``RM-8: 100 is outside 0..31.5``). In simulation a transmit gain is a plain
gain on the samples, so the chirp is small (amplitude 0.05) to stay inside full scale at the gains swept. Needs numpy; matplotlib,
when installed, adds ``simulation_then_hardware.png``.
"""

import re

import numpy as np

import ezsdr
from _common import SIM_PATH_DELAY, profile, pyplot, rx_gain_db, save, tx_gains

L = 1024
AMPLITUDE = 0.05  # the chirp's, so its power is -26 dBFS


def chirp():
    k = np.arange(L)
    return (AMPLITUDE * np.exp(1j * np.pi * k * k / L)).astype(np.complex64)


def receive(y, x):
    """The receiver under test: ``y`` holds at least three periods of the repeated ``x``. Returns the delay (samples), the gain (dB)
    and the SNR (dB) of what came back: the correlation peak, then a least-squares fit of one complex gain on whole periods."""
    delay = int(np.argmax(np.abs(np.correlate(y, x, mode="valid"))[:L]))
    seg = y[delay : delay + 2 * L]
    ref = np.tile(x, 2)
    p = np.vdot(ref, seg) / np.vdot(ref, ref)  # the LO phase rotates it; its magnitude is the gain
    noise = np.mean(np.abs(seg - p * ref) ** 2)
    signal = np.mean(np.abs(p * ref) ** 2)
    return delay, 20 * np.log10(np.abs(p)), 10 * np.log10(signal / noise)


def measure(prof, tx_gain, runs_dir):
    """One Run: the chirp at one instant booked for transmit and capture, and the receiver's estimates."""
    x = chirp()
    with ezsdr.connect(prof, runs_dir=runs_dir, rx={0: ezsdr.Stream(0, gain={0: rx_gain_db()})}, tx={0: ezsdr.Stream(0, gain={0: tx_gain})}) as sdr:
        with sdr.aligned(sdr.after(0.05)):
            sdr.tx.repeat(x)
            asked = sdr.rx.request(3 * L)
        y = sdr.rx.result(asked)
        rate = float(sdr.rx.sample_rate)
    return receive(y, x), rate


def refusal(prof, runs_dir):
    """A request beyond the hardware's envelope: refused at ``connect``, in validation, in simulation as on an X310. Its reason, or ``None`` if accepted."""
    try:
        ezsdr.connect(prof, runs_dir=runs_dir, rx={0: 0}, tx={0: ezsdr.Stream(0, gain={0: 100.0})}).close()
    except ezsdr.RunEnded as e:
        found = re.search(r"RM-8: [^\"]*", e.termination["reason"])
        return found.group(0) if found else str(e.termination)
    return None


def main(quick=False, runs_dir=None, figures=True):
    prof, expect = profile("receiver", runs_dir)
    rows = []
    for g in tx_gains([0, 12] if quick else [0, 6, 12, 18]):
        (delay, gain, snr), rate = measure(prof, g, runs_dir)
        if not expect:
            print(f"tx gain {g:4.1f} dB, measured: delay {delay} samples, loop gain {gain:.2f} dB, SNR {snr:.1f} dB")
            rows.append((None, None, delay, gain, snr))
            continue
        want_delay = round(expect["delay_ns"] * 1e-9 * rate) + SIM_PATH_DELAY
        want_gain = expect["coupling_db"] + g + rx_gain_db()
        # The chirp's power is 20 log10(AMPLITUDE) dBFS; the noise is referred to the receiver's input, so the SNR is their difference.
        want_snr = 20 * np.log10(AMPLITUDE) + expect["coupling_db"] + g - expect["noise_dbfs_at_0db_gain"]  # the receive gain scales signal and noise alike
        print(f"tx gain {g:4.1f} dB: delay {delay} (set {want_delay}) samples, loop gain {gain:6.2f} (set {want_gain}) dB, SNR {snr:5.1f} (set {want_snr:5.1f}) dB")
        rows.append((want_snr, want_delay, delay, gain, snr))
    reason = refusal(prof, runs_dir)
    print(f"a transmit gain of 100 dB: {'refused, ' + reason if reason else 'accepted (this profile allows it)'}")
    if figures and expect and (plt := pyplot()):
        fig, ax = plt.subplots(figsize=(5, 4))
        ax.plot([r[0] for r in rows], [r[0] for r in rows], "k:", label="set")
        ax.plot([r[0] for r in rows], [r[4] for r in rows], "o", label="estimated by the receiver")
        ax.set(xlabel="SNR set (dB)", ylabel="SNR estimated (dB)", title="a receiver tried on a simulated channel")
        ax.legend()
        save(plt, fig, "simulation_then_hardware.png")
    return {"rows": rows, "refusal": reason, "expect": expect}


if __name__ == "__main__":
    main()
