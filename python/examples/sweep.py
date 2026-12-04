"""Vision §54's sweep: one `ezsdr.run` per gain, each a Run of its own with its Manifest, on the default profile or a USRP's (EA-19)."""

import ezsdr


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
                "feed": {"port": {"component": "radio", "port": "rx0"}, "policy": "drop_oldest", "capacity": 64},
            }
        ],
    }


for gain in (0.0, 10.0, 20.0):
    with ezsdr.run(build_experiment(gain), duration=0.02) as result:
        y = result.capture("rec")
        print(f"gain {gain:4.1f} dB: {len(y)} samples, Manifest {result.path}")
