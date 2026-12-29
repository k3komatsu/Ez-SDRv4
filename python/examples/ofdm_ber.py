"""A communication example: a small OFDM link, its bit error rate against transmit gain, and the theory it should follow.

The link is numpy only: 64 subcarriers (52 used), a 16-sample cyclic prefix, QPSK, a frame of 4 known training symbols and 30 data
symbols, sent over and over. The receiver is told nothing but the booking: the capture starts at the instant the frame does (as in
``timed_loopback.py``), a correlation with the training symbols finds the frame's first sample anywhere in the first frame's length
(fine sync; a point whose correlation peak does not stand out of the noise is reported "no frame found" and has no BER), the training
symbols give a channel estimate per subcarrier and the noise power, and a one-tap equalizer per subcarrier decides the bits. Every
frame of a capture carries the same bits and meets new noise, so a capture of 40 frames gives about 125 000 independent bit decisions.

The experiment is the same on simulation and hardware: one environment (``env/ofdm_ber.json`` in simulation, the profile's own on
hardware), the transmit gain swept.

    python3 python/examples/ofdm_ber.py                      # simulation: transmit gains 0, 3, 6, 9, 12 dB against receive noise of -30 dBFS
    EZSDR_SERVER=<built with --features uhd> EZSDR_PROFILE=<an attenuated-loopback USRP profile> \\
        EZSDR_TX_GAINS=0,8,16,24 python3 python/examples/ofdm_ber.py

On hardware nothing sweeps the gain unless ``EZSDR_TX_GAINS`` names the values (attenuators in the loopback first): without it one point
is run at ``EZSDR_TX_GAIN_DB`` (default 0).

What you should see: a table of the Es/N0 per subcarrier that the gain law gives (simulation only: a transmit gain is a plain gain on
the samples there), the Es/N0 the receiver estimates from its training symbols, the BER, and QPSK's theory Q(sqrt(Es/N0)) at the
estimated Es/N0. The measured BER sits slightly above the theory: the receiver's own channel estimate is noisy (four training
symbols cost about 1 dB). On a loopback with attenuators the BER falls from near 0.5 to 0 as the gain rises. The frame's rms is
0.03 (a peak below 0.15), so that the gains swept stay within full scale on the sc16 path. Needs numpy; matplotlib, when installed,
adds ``ofdm_ber.png`` (the BER curve and a constellation).
"""

import math
import numpy as np

import ezsdr
from _common import profile, pyplot, rx_gain_db, save, tx_gains

N, CP, K_TRAIN, M = 64, 16, 4, 30  # FFT size, cyclic prefix, training symbols, data symbols per frame
USED = np.r_[1:27, 38:64]  # subcarriers -26..-1 and 1..26; DC and the band edges stay empty
SYM = N + CP
RMS = 0.03  # the frame's rms: a peak of a few times that, and the gains swept on top of it, stay inside full scale
BACKOFF = 4  # the FFT window starts this many samples early, inside the cyclic prefix, so that a sync error of a sample or two costs nothing
DETECT = 8.0  # the correlation peak must stand this many times above the correlation's median, or no frame was found (noise alone gives about 5)


def qpsk(bits):
    """Bit pairs to unit-power QPSK symbols (a pair is one subcarrier): ``(..., 2n)`` bits to ``(..., n)`` symbols."""
    b = bits.reshape(*bits.shape[:-1], -1, 2)
    return ((1 - 2 * b[..., 0]) + 1j * (1 - 2 * b[..., 1])) / np.sqrt(2)


def ofdm_symbol(X):
    spec = np.zeros(N, complex)
    spec[USED] = X
    t = np.fft.ifft(spec, norm="ortho")
    return np.concatenate([t[-CP:], t])


def build_frame(seed=7):
    """The frame: its samples (scaled to ``RMS``), the training symbols and the data bits. The receiver knows the first and the second only to
    compare them: the training symbols are known to both ends, the bits are what the link carries."""
    rng = np.random.default_rng(seed)
    train = qpsk(rng.integers(0, 2, (K_TRAIN, 2 * len(USED))))
    bits = rng.integers(0, 2, (M, 2 * len(USED)))
    frame = np.concatenate([ofdm_symbol(X) for X in (*train, *qpsk(bits))])
    frame = (frame * RMS / np.sqrt(np.mean(np.abs(frame) ** 2))).astype(np.complex64)
    assert np.max(np.abs(frame.real)) < 1 and np.max(np.abs(frame.imag)) < 1, "the sc16 path saturates beyond full scale"
    return frame, train, bits


def receive(y, frame, train, bits, frames):
    """The receiver: finds the first frame in ``y`` by correlation, demodulates ``frames`` of them. Returns ``None`` when no frame stands out
    of the noise or the training symbols show no signal, else the bit errors, the number of bits, the Es/N0 (dB) estimated from the
    training symbols and the equalized data symbols of the first frame."""
    pre = frame[: K_TRAIN * SYM]
    if not np.any(y[: len(frame) + len(pre)]):
        return None  # an all-zero capture: nothing to find
    corr = np.abs(np.correlate(y[: len(frame) + len(pre)], pre, mode="valid"))[: len(frame)]  # the frame starts somewhere in the first period
    start = int(np.argmax(corr))
    if not corr[start] > 0 or corr[start] < DETECT * np.median(corr):
        return None
    errors, snrs = 0, []
    for j in range(frames):
        s = start + j * len(frame)
        blocks = np.stack([y[s + i * SYM + CP - BACKOFF : s + i * SYM + CP - BACKOFF + N] for i in range(K_TRAIN + M)])
        Y = np.fft.fft(blocks, axis=1, norm="ortho")[:, USED]
        H = np.mean(Y[:K_TRAIN] / train, axis=0)  # per subcarrier; the cyclic shift of BACKOFF and the LO phase are in it
        noise = np.sum(np.abs(Y[:K_TRAIN] - H * train) ** 2) / (len(USED) * (K_TRAIN - 1))
        snrs.append((np.mean(np.abs(H) ** 2) - noise / K_TRAIN) / noise)
        X = Y[K_TRAIN:] / H
        hat = np.stack([X.real < 0, X.imag < 0], axis=-1).reshape(M, -1).astype(int)
        errors += int(np.sum(hat != bits))
        if j == 0:
            first = X
    if not np.mean(snrs) > 0:
        return None
    return errors, frames * bits.size, 10 * np.log10(np.mean(snrs)), first


def q(x):
    return 0.5 * math.erfc(x / math.sqrt(2))


def measure(prof, runs_dir, frames, tx_gain):
    """One Run: the frame booked with its capture at one instant, and the receiver's verdict."""
    frame, train, bits = build_frame()
    with ezsdr.connect(prof, runs_dir=runs_dir, rx={0: ezsdr.Stream(0, gain={0: rx_gain_db()})}, tx={0: ezsdr.Stream(0, gain={0: tx_gain})}) as sdr:
        with sdr.aligned(sdr.after(0.05)):
            sdr.tx.repeat(frame)
            asked = sdr.rx.request((frames + 1) * len(frame))
        y = sdr.rx.result(asked)
    return receive(y, frame, train, bits, frames)


def main(quick=False, runs_dir=None, figures=True):
    frames = 8 if quick else 40
    prof, expect = profile("ofdm_ber", runs_dir)
    rows = []
    print(f"{'':16s} {'Es/N0 set':>10s} {'Es/N0 est':>10s} {'BER':>10s} {'theory':>10s}")
    for g in tx_gains([3, 15] if quick else [0, 3, 6, 9, 12]):
        # In simulation the coupling is known and a transmit gain is a plain gain: the receiver hears the frame at RMS + g dB, the noise at noise_dbfs_at_0db_gain, and
        # Es/N0 per used subcarrier is their ratio plus the 64/52 of the empty subcarriers (a used one carries more than the frame's average).
        conf = 20 * np.log10(RMS) + g + expect["coupling_db"] + 10 * np.log10(N / len(USED)) - expect["noise_dbfs_at_0db_gain"] if expect else None
        label = f"tx gain {g:4.1f} dB"
        shown = "-" if conf is None else format(conf, ".1f")
        verdict = measure(prof, runs_dir, frames, g)
        if verdict is None:
            print(f"{label:16s} {shown:>10s} {'-':>10s}   no frame found (no correlation peak above {DETECT:g} x the median, or no signal in the training symbols)")
            continue
        errors, nbits, snr, constellation = verdict
        ber, theory = errors / nbits, q(math.sqrt(10 ** (snr / 10)))
        rows.append(dict(label=label, tx_gain=g, conf=conf, errors=errors, nbits=nbits, snr=snr, ber=ber, theory=theory, constellation=constellation))
        print(f"{label:16s} {shown:>10s} {snr:10.1f} {ber:10.2e} {theory:10.2e}   ({errors} errors in {nbits} bits)")
    if figures and rows and (plt := pyplot()):
        fig, (a, b) = plt.subplots(1, 2, figsize=(9, 4))
        grid = np.linspace(min(r["snr"] for r in rows) - 1, max(r["snr"] for r in rows) + 1, 100)
        a.semilogy(grid, [q(math.sqrt(10 ** (g / 10))) for g in grid], "k:", label="theory: Q(sqrt(Es/N0))")
        a.semilogy([r["snr"] for r in rows], [max(r["ber"], 0.5 / r["nbits"]) for r in rows], "o", label="measured (floor: no error seen)")
        a.set(xlabel="Es/N0 estimated by the receiver (dB)", ylabel="bit error rate", title="OFDM, QPSK, 52 subcarriers", ylim=(0.3 / rows[0]["nbits"], 1))
        a.grid(alpha=0.3, which="both")
        a.legend()
        worst = min(rows, key=lambda r: abs(r["snr"] - 10))  # a point whose symbols are still readable
        b.plot(worst["constellation"].real.ravel(), worst["constellation"].imag.ravel(), ".", ms=2)
        b.set(aspect="equal", xlabel="I", ylabel="Q", title=f"equalized data symbols, {worst['label'].strip()}")
        save(plt, fig, "ofdm_ber.png")
    return {"rows": [{k: v for k, v in r.items() if k != "constellation"} for r in rows]}


if __name__ == "__main__":
    main()
