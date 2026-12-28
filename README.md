# Ez-SDR v4

Ez-SDR v4 is a clean-sheet Rust rewrite of Ez-SDR — an SDR experiment runtime built around a small experiment microkernel (the Core tier) and replaceable Modules, with software simulation (`MockRadio` + `SimulationChannel`) treated as a first-class execution target equal to physical SDR hardware (USRP X300/X310 via UHD 4.10).

Phases 1–8 (Kernel, Radio Model, Simulation Engine, MockRadio, SimulationChannel, Native Executor, Server & Python Easy API, Native UHD Provider, Mock <-> X310 parity), RFNoC Replay transmit (8c) and Phase 10 (in-experiment native Processor/Reactor components) are accepted, and receive Replay (`rx_replay`: record into the device memory, then read out) is implemented; multi-device (8b) is in active development toward the v4.0 Kernel freeze. The v3 line lives in a separate repository.

## Quick Start (Software Mock — no hardware required)

Requires Rust (`>= 1.85`), Python (`>= 3.9`), and `numpy`:

```sh
cargo build -p ezsdr-server
TARGET_DIR="$(cargo metadata --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')"
PYTHONDONTWRITEBYTECODE=1 PYTHONPATH=python EZSDR_SERVER="$TARGET_DIR/debug/ezsdr-server" python3 python/examples/minimal.py
```

See [python/examples/README.md](python/examples/README.md) for runnable examples (timed loopback, reproducible sweeps, simulation-to-hardware, gap handling, and OFDM BER run unchanged on Mock and X310; `gated_frames.py` is simulation-only and requires `ezsdr-example-server`).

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
