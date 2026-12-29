"""An experiment written as a document: one burst and two captures at instants the document names, run with ``ezsdr.run`` (EA-19).

    python3 python/examples/scheduled_run.py                   # in simulation (env/timed_loopback.json: a channel that delays by 25 us)
    EZSDR_SERVER=<built with --features uhd> EZSDR_PROFILE=<a USRP profile> python3 python/examples/scheduled_run.py

Every instant is counted in samples from the start of the Run. The burst and the first capture begin together, so the burst is found in it
at the delay of the path; the second capture begins 20 ms later and hears nothing of it.

What you should see: the burst at sample 70 in simulation (25 of the channel, 45 of the simulated radio), and a second capture at least 10 dB weaker.
"""

import numpy as np

import ezsdr
from _common import profile, rx_gain_db, tx_gain_db

RATE = 1e6
START = 10_000  # samples from the start of the Run: 10 ms


def eq(value):
    return {"kind": "eq", "value": value}


def at(sample, action):
    """``action`` at ``sample``, counted on the radio's stream clock from the start of the Run."""
    return {"at": {"clock": "radio", "offset_ticks": sample}, "action": action}


def burst(reference):
    # late_policy: what to do when the burst comes too late for its instant, "drop_and_flag" or "send_asap_and_flag" (as soon as it can).
    return {"kind": "tx_burst", "target": ezsdr.Target.resource("radio", "tx/s0"), "waveform": reference, "repeat": False, "late_policy": "drop_and_flag", "metadata": {}}


def capture(n):
    return {"kind": "command", "target": ezsdr.Target.output("rec"), "ns": "sink", "verb": "capture", "params": {"sink.capture_samples": n}}


def experiment(reference):
    return {
        "version": 1,
        "requirements": {"vocabularies": [{"id": "radio", "major": 2}, {"id": "sink", "major": 1}]},
        "resources": {"radio": {"kind": "radio.device", "requires": {
            "radio.tx.c0.stream": eq(0), "radio.tx.s0.sample_rate_hz": eq(RATE), "radio.tx.c0.gain_db": eq(tx_gain_db()),
            "radio.rx.c0.stream": eq(0), "radio.rx.s0.sample_rate_hz": eq(RATE), "radio.rx.c0.gain_db": eq(rx_gain_db()),
        }}},
        "outputs": [{"id": "rec", "kind": "sink.capture", "params": {},
                     "feed": {"port": {"component": "radio", "port": "rx0_sc16"}, "policy": "drop_oldest", "capacity": 64}}],
        "schedule": [at(START, burst(reference)), at(START, capture(3000)), at(START + 20_000, capture(3000))],
    }


def main(quick=False, runs_dir=None, figures=True):  # one short Run and no figure, whatever is asked
    rng = np.random.default_rng(1)
    x = (0.5 * np.exp(0.5j * np.pi * rng.integers(0, 4, 1000))).astype(np.complex64)
    reference, data = ezsdr.waveform(x)
    prof, _ = profile("timed_loopback", runs_dir, feed=False)
    with ezsdr.run(experiment(reference), prof, inputs=[(reference, data)], duration=0.1, runs_dir=runs_dir) as result:
        first, second = result.capture("rec", 0)[0], result.capture("rec", 1)[0]  # in the order they finished
    found = int(np.argmax(np.abs(np.correlate(first, x, "valid"))))
    drop = 10 * np.log10(np.mean(np.abs(first[found : found + len(x)]) ** 2) / np.mean(np.abs(second) ** 2))
    print(f"the burst is at sample {found} of the first capture; the second is {drop:.1f} dB weaker")
    return {"found": found, "drop_db": drop}


if __name__ == "__main__":
    main()
