# Ez-SDR v4

Ez-SDR v4 is a clean-sheet Rust rewrite of Ez-SDR — an SDR experiment runtime built around a small experiment microkernel (the Core tier) and replaceable Modules, with software simulation (`MockRadio` + `SimulationChannel`) treated as a first-class execution target equal to physical SDR hardware (USRP X300/X310 via UHD 4.10).

Phases 1–8 (Kernel, Radio Model, Simulation Engine, MockRadio, SimulationChannel, Native Executor, Server & Python Easy API, Native UHD Provider, Mock <-> X310 parity), RFNoC Replay transmit (8c) and Phase 10 (in-experiment native components) are accepted, and receive Replay (`rx_replay`: record into the device memory, then read out) is implemented; multi-device (8b) is in active development toward the v4.0 Kernel freeze. The v3 line lives in a separate repository.

## Quick Start (Software Mock — no hardware required)

Requires Rust (`>= 1.85`), Python (`>= 3.9`), and `numpy`:

```sh
cargo build -p ezsdr-server
TARGET_DIR="$(cargo metadata --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')"
PYTHONDONTWRITEBYTECODE=1 PYTHONPATH=python EZSDR_SERVER="$TARGET_DIR/debug/ezsdr-server" python3 python/examples/minimal.py
```

See [python/examples/README.md](python/examples/README.md) for runnable examples (timed loopback, reproducible sweeps, simulation-to-hardware, gap handling, and OFDM BER run unchanged on Mock and X310; `gated_frames.py` is simulation-only and requires `ezsdr-example-server`).

## The first five minutes

Without a profile the radio is simulated, and its default channel is a cable from transmit channel 0 to receive channel 0: 0 dB, no noise, 45 samples late at any sample rate (the default is 1 MS/s). No other receive channel hears anything. The gains of both ends apply (0 dB unless set), and full scale is 1.

A value (gain, frequency, antenna) does not change while its stream is in use, and `connect` starts every receive stream that has a recorder (except on a receive Replay radio). A transmit gain sweep:

```python
import ezsdr, numpy as np
x = 0.25 * np.exp(2j * np.pi * np.arange(1000) / 100)
with ezsdr.connect(rx={0: 0}, tx={0: 0}) as sdr:
    for g in (0, 6, 12):
        sdr.tx.stop(); sdr.sleep(0.1)           # nothing left to send: the value can change
        sdr.tx.repeat(x, gain={0: g})
        sdr.sleep(0.1)                          # let the repeat start before capturing
        print(g, np.abs(sdr.rx.capture(1000)).max())
```
For a receive gain it is `sdr.rx.stop()`, then `sdr.rx.start(gain={0: g})`.

An instant (`sdr.now`, `sdr.after(s)`) is a dict, `{"domain": ..., "ticks": n}`. The tick rate is in the Manifest, which exists only after the `with` block (`sdr.manifest` is `None` inside it):

```python
import ezsdr
with ezsdr.connect(rx={0: 0}) as sdr:
    t0 = sdr.now
    sdr.rx.capture(1000)
    t1 = sdr.now
root = next(d for d in sdr.manifest["clocks"]["domains"] if d["id"] == t0["domain"])
rate = root["kind"]["tick_rate"]
print((t1["ticks"] - t0["ticks"]) * rate["den"] / rate["num"], "s")
```

With several streams, `sdr.rx` and `sdr.tx` are stream 0; the others are in `sdr.rx_streams` and `sdr.tx_streams`. To capture both channels together put them in one stream, `rx={0: [0, 1]}`. Without a profile every receive stream can be captured; a profile of your own needs a recorder for each stream you capture. A profile's `environment` section under `sim.`, `radio.`, `sink.` or `ezsdr.` that does not exist (a misspelling) is refused, and a real radio refuses every `sim.` section; a section of your own name is kept as a note.

| Catch | When |
|---|---|
| `ezsdr.Rejected` | the radio, the recorder or the Kernel refused a value or a command |
| `ezsdr.CaptureTimeout` | no capture within the timeout (is the stream receiving?) |
| `ezsdr.CaptureGap` | the capture is not one whole run of samples, or started later than asked: `sdr.pieces(e.artifact)` |
| `ezsdr.ServerError` | the server refused a request: a `connect` or `run` it cannot set up, an artifact no longer held |
| `ezsdr.RunEnded` | the Run is over, or ended during `connect` (a `ServerError`) |
| `ezsdr.ProtocolError` | the server is gone, or the Session is closed (a `ServerError`) |
| `ezsdr.Error` | all of the above, and most bad arguments |

Some bad arguments raise Python's own exceptions instead: a duration (`ValueError`, `TypeError`), an assignment that would do nothing (`AttributeError`), an unknown stream or channel name (`KeyError`).

## What did not go as asked
Asked and not done is an exception; done, but not as asked, is a warning (`ezsdr.EzsdrWarning`):

```python
try:
    sdr.tx.repeat(x, at=sdr.after(0.001))        # a time the radio cannot meet
except ezsdr.Rejected as refused:
    print(refused)                               # nothing was sent
sdr.tx_channels[0].gain = 7.77                   # CoercionWarning: gain of tx channel 0: asked 7.77, got 8.0 (RM-8: nearest grid value)

import warnings
warnings.filterwarnings("error", category=ezsdr.EzsdrWarning)   # warnings become exceptions
```
Python's `-W error::ezsdr.EzsdrWarning` does not work: `-W` is read before the package can be imported.

## Running on a USRP X300/X310

- Build `ezsdr-server` with `--features uhd` inside the UHD 4.10 image ([docker/uhd4.10/Dockerfile](docker/uhd4.10/Dockerfile)) and point `EZSDR_SERVER` at it.
- Point `EZSDR_PROFILE` at a hardware `BindingProfile` (see `plan/phase8/bench.md` for bench profiles) and apply the host NIC/sysctl settings (`sudo plan/phase8/tools/bench-host.sh --nic <nic> --apply`).
- **RF safety:** always transmit through >= 30 dB of attenuation in loopback.
- A profile with a transmit channel needs `radio.rf_envelope` in its `environment`, or `connect` and `run` are refused: `"radio.rf_envelope": {"allowed_bands": [{"lo_hz": 2.40e9, "hi_hz": 2.48e9}], "max_gain_db": 0.0}`. Each band holds for what a channel radiates, its centre plus and minus half its sample rate. Receive only needs none.
- Note the wiring in the profile's `environment`, in a section of your own such as `"lab.setup": {"wiring": "cable", "attenuator_db": 30, "external_pa": null, "antennas": null, "distance_m": null}`. The Manifest keeps it and nothing checks it: it is a note, never an authorisation. `radio.rf_envelope`'s `max_gain_db` is the radio's own gain setting and does not count the gain of an external PA.
- Read [KNOWN_LIMITATIONS.md](KNOWN_LIMITATIONS.md) before relying on hardware timing, throughput, or multi-device behaviour.

## Documentation

- Project site: <https://k3komatsu.github.io/Ez-SDRv4/>
- [python/examples/README.md](python/examples/README.md) — Easy API examples (Mock and USRP).
- [KNOWN_LIMITATIONS.md](KNOWN_LIMITATIONS.md) — active limits on MockRadio, simulator, and USRP X300/X310, with workarounds.
- [Ez-SDR_v4_ARCHITECTURE_VISION.md](Ez-SDR_v4_ARCHITECTURE_VISION.md) — architecture design; accepted normative specs live in `design/`.
- [AGENTS.md](AGENTS.md) — repository rules for contributors and agents.
- [handoff.md](handoff.md) — current development state and next steps.
- [k3komatsu/Ez-SDR](https://github.com/k3komatsu/Ez-SDR) — v3 line (behavioural reference only).

## Tests

```sh
cargo test --workspace --no-fail-fast
cargo build -p ezsdr-server -p ezsdr-acceptance --bin ezsdr-server --bin ezsdr-example-server
TARGET_DIR="$(cargo metadata --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')"
PYTHONDONTWRITEBYTECODE=1 PYTHONPATH=python \
    EZSDR_SERVER="$TARGET_DIR/debug/ezsdr-server" \
    EZSDR_EXAMPLE_SERVER="$TARGET_DIR/debug/ezsdr-example-server" \
    python3 -m unittest discover -s python/tests
```
