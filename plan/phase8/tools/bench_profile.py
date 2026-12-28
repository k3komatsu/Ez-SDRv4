"""Writes the bench BindingProfile for the Python client on X3xx hardware (the server's default profile with the UHD Module in place of the Mock).

    python3 plan/phase8/tools/bench_profile.py --device addr=192.168.40.36:obx --dir <capture dir> [--device addr=192.168.47.37:ubx] [--max-tx-gain-db 0] > profile.json

Each --device is `<UHD args>:<board>` (slot A of that device, both directions); two --device give an N = 2 Bundle (device 0 first). The
two --device set `clock_source`/`time_source` to `--source0` (default `internal`: device 0 is the reference) then `external` (UR-5c). The
recorder takes `rx0_sc16`, as the default profile does (#74 S4; `crates/ezsdr-server/src/catalogue.rs` `default_profile`). The RF envelope
allows 999-1001 MHz only (rates up to 2 MS/s, RM-19 judges the centre and half the rate on each side) and `--max-tx-gain-db` (default 0 dB) as the highest transmit gain: the owner raises it at the bench, never this file.
The UHD Module version and the selector shape are those of `ssh-drop-driver.py` and `tests/common/mod.rs` `bench_profile`.
"""

import argparse
import json
import sys


def profile(devices, capture_dir, max_tx_gain_db, source0="internal"):
    args, slots = [], []
    for i, device in enumerate(devices):
        uhd_args, _, board = device.rpartition(":")
        if not uhd_args or board not in ("obx", "ubx", "cbx"):
            raise SystemExit(f"--device {device!r}: expected <UHD args>:<obx|ubx|cbx>")
        args.append(uhd_args)
        slots.append(f"{i}:A:{board}:0")
    selector = {"args": args, "id": "usrp", "rx": slots, "tx": slots, "link_gbps": [10] * len(args)}
    if len(args) > 1:  # UR-5c: a device after the first takes device 0's 10 MHz and PPS
        selector["clock_source"] = selector["time_source"] = [source0] + ["external"] * (len(args) - 1)
    return {
        "version": 1,
        "bindings": {
            "radio": {
                "module": {"id": "ezsdr.radio.uhd", "version": {"major": 0, "minor": 4, "patch": 0}},
                "profile": {"name": "x3xx", "version": {"major": 0, "minor": 1, "patch": 0}},
                "selector": selector,
            },
            "rec": {
                "module": {"id": "ezsdr.sink.capture", "version": {"major": 1, "minor": 2, "patch": 0}},
                "selector": {"dir": capture_dir},
                "feed": {"port": {"component": "radio", "port": "rx0_sc16"}, "policy": "drop_oldest", "capacity": 64},
            },
        },
        "authority": "radio",
        "placements": {
            "links": [{
                "link": {"id": "ezsdr.link.host", "version": {"major": 1, "minor": 0, "patch": 0}},
                "from": {"component": "radio", "port": "rx0_sc16"},
                "to": {"component": "rec", "port": "in"},
            }]
        },
        "environment": {
            "ezsdr.time": {"class": "hardware", "start_lead_ns": 2000000000},
            "radio.rf_envelope": {"allowed_bands": [{"lo_hz": 999e6, "hi_hz": 1001e6}], "max_gain_db": max_tx_gain_db, "tx_enabled": [True] * len(slots)},
        },
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--device", action="append", required=True)
    parser.add_argument("--dir", required=True, help="the capture Sink's directory (an absolute path the server can write)")
    parser.add_argument("--max-tx-gain-db", type=float, default=0.0)
    parser.add_argument("--source0", choices=["internal", "external"], default="internal", help="device 0's clock and time source at N >= 2 (external behind a distributor)")
    opts = parser.parse_args()
    if opts.max_tx_gain_db < 0 or opts.max_tx_gain_db > 31.5:
        raise SystemExit("--max-tx-gain-db must be in 0..31.5")
    json.dump(profile(opts.device, opts.dir, opts.max_tx_gain_db, opts.source0), sys.stdout, indent=2)
    print()
