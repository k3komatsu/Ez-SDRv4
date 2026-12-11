"""Reproducible sweeps (Vision §54): one ``ezsdr.run`` per gain, each a Run of its own with its Manifest, on the default profile or a USRP's (EA-19).

    python3 python/examples/sweep.py                   # in simulation, whose receiver hears -40 dBFS of noise at 0 dB gain (env/sweep.json)
    EZSDR_SERVER=<built with --features uhd> EZSDR_PROFILE=<a USRP profile> python3 python/examples/sweep.py

The Spec asks for 10 000 samples at one receive gain, fed from the radio's sc16 view ``rx0_sc16``, the one the default profile places
(EA-9; a profile that places only ``rx0`` names that port, see plan/phase8/bench.md). Each point's Manifest identifies it: the
Spec's hash, the settings the radio really ran with (an X310 coerces a gain to its grid) and the capture's hash. The first point is
run twice: in simulation the Run is deterministic (seeded), so the second capture has the first one's hash; a real
receiver's noise is not repeatable, so there the Spec hash is the same and the capture hash is not.

What you should see: the received power rising dB for dB with the gain (the noise is referred to the receiver's input, MR-35), three
lines of Manifest identity per point, and "reproduced". Needs numpy; matplotlib, when installed, adds ``sweep.png``.
"""

import numpy as np

import ezsdr
from _common import on_hardware, profile, pyplot, save


def build_experiment(gain_db):
    """A fully expanded ExperimentSpec: receive 10 000 samples at the given gain."""
    return {
        "version": 1,
        "requirements": {"vocabularies": [{"id": "radio", "major": 2}, {"id": "sink", "major": 1}]},
        "resources": {
            "radio": {
                "kind": "radio.device",
                "requires": {
                    "radio.rx.c0.stream": {"kind": "eq", "value": 0},
                    "radio.rx.c0.gain_db": {"kind": "eq", "value": gain_db},
                },
            }
        },
        "outputs": [
            {
                "id": "rec",
                "kind": "sink.capture",
                "params": {"sink.capture_samples": 10_000},
                "feed": {"port": {"component": "radio", "port": "rx0_sc16"}, "policy": "drop_oldest", "capacity": 64},
            }
        ],
    }


def point(gain, prof, runs_dir):
    """One Run at ``gain`` dB: its received power in dBFS and what its Manifest says identifies it."""
    with ezsdr.run(build_experiment(gain), prof, duration=0.02, runs_dir=runs_dir) as result:
        y = result.capture("rec")
        m = result.manifest
        return {
            "gain": gain,
            "power_db": 10 * np.log10(np.mean(np.abs(y) ** 2)),
            "spec": m["spec"]["hash"],
            "effective_gain": m["prepare"]["reports"]["radio"]["effective"]["radio.rx.c0.gain_db"],
            "capture": m["artifacts"]["rec"][0]["hash"],
            "uri": m["artifacts"]["rec"][0]["uri"],
            "path": result.path,
        }


def main(quick=False, runs_dir=None, figures=True):
    gains = (0.0, 10.0, 20.0) if quick else (0.0, 5.0, 10.0, 15.0, 20.0, 25.0, 30.0)
    prof, _ = profile("sweep", runs_dir, feed=False)  # no transmitter: what the simulated receiver hears is its noise
    points = [point(g, prof, runs_dir) for g in gains]
    for p in points:
        print(f"gain {p['gain']:4.1f} dB (ran at {p['effective_gain']:4.1f}): {p['power_db']:6.1f} dBFS")
        print(f"    spec {p['spec'][:19]}  capture {p['capture'][:19]}  {p['path']}")
    again = point(gains[0], prof, runs_dir)
    same_spec, same_capture = again["spec"] == points[0]["spec"], again["capture"] == points[0]["capture"]
    print(f"re-run of gain {gains[0]} dB: same Spec hash {same_spec}, same capture hash {same_capture}" + (" (reproduced)" if same_spec and same_capture else ""))
    if on_hardware():
        print("on hardware the capture hash differs: the receiver's noise is not repeatable")
    if figures and (plt := pyplot()):
        fig, ax = plt.subplots(figsize=(5.5, 3.5))
        ax.plot(gains, [p["power_db"] for p in points], "o-")
        ax.set(xlabel="receive gain (dB)", ylabel="received power (dBFS)", title="one Run per gain")
        ax.grid(alpha=0.3)
        save(plt, fig, "sweep.png")
    return {"gains": list(gains), "power_db": [p["power_db"] for p in points], "points": points, "rerun_capture_same": same_capture, "rerun_spec_same": same_spec}


if __name__ == "__main__":
    main()
