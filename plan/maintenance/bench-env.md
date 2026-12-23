# Bench Environment & Hardware Setup (`usrp-lnx03`)

Moved from `handoff.md` §6 so `handoff.md` stays short and holds only the present state. Bench procedures live in [plan/phase7/bench.md](../phase7/bench.md) and [plan/phase8/bench.md](../phase8/bench.md); results live in [plan/phase7/bench-results.md](../phase7/bench-results.md) and [plan/phase8/bench-results.md](../phase8/bench-results.md).

**RF safety rule:** before transmitting on the bench, the owner confirms the attenuators (>= 30 dB) are in the loopback. One confirmation covers the wiring as it stands (owner 2026-12-10): confirm again after any rewiring (a branch moved, a board moved, a cable re-seated by a power cycle) and on each new day.

## 1. Development & Bench PC (`usrp-lnx03`)

| Item | Value |
|---|---|
| Host | `usrp-lnx03` (lab-resident Linux PC; direct `ssh sim02`, `ssh sim03`, `ssh ydev`) |
| Rust / UHD | Standard builds need no libuhd (UR-35). Host UHD is 4.9 while X300 FPGAs run UHD 4.10 HG images (do not reflash). All `--features uhd` builds, clippy checks, and hardware tests run inside Docker image `ezsdr-v4-dev:uhd4.10` ([docker/uhd4.10/Dockerfile](../../docker/uhd4.10/Dockerfile)), build output in volume `ezsdr-v4-cargo-target`. |
| NICs | 10 GbE x 4 (Intel X710, `i40e`): `enp1s0f0np0`, `enp1s0f1np1`, `enp1s0f2np2`, `enp1s0f3np3`. Port-to-X300 mapping is physical wiring; set host IPs to match each X300 subnet. |
| Device #1 | USRP X300 (serial `347D545`), UHD 4.10 HG FPGA. As of 2026-12-15 (8c-3): slot A: OBX, slot B: UBX-160 v2 (moved from #2); slot A TX/RX -> 30 dB -> splitter -> #1 A RX2 and #2 CBX A RX2 (the monitor). As of 2026-12-23 (RX-4, RX-5): slot A TX/RX -> 30 dB -> #1 A RX2, slot B open (the owner's confirmation covers 2026-12-23 and 12-24; RX-5 told the owner the wiring may be removed). `ARGS=addr=192.168.40.36`, 10 GbE SFP1 -> NIC `enp1s0f1np1`; 1 GbE SFP0 (1000BASE-T SFP, 192.168.10.36) -> `enp1s0f2np2` (192.168.10.1/24) when a 1 GbE bench needs it. RF loopback per used slot: TX/RX -> 30–40 dB att -> RX2 (gain 0 dB, amp <= 0.5, 1 GHz, envelope 999–1001 MHz). Note: `ref_locked` reads false on #1 even after power cycle. |
| Device #2 | USRP X300 (serial `347D541`), UHD 4.10 HG FPGA. As of 2026-12-15 (8c-3): slot A: CBX (receive only, the monitor of #1 slot A through the splitter; 1.2–6 GHz, so monitored sends use 1.25 GHz), slot B: empty. `ARGS=addr=192.168.47.37`, NIC `enp1s0f0np0`. |
| Reference wiring | #1 REF/PPS OUT -> #2 (or OctoClock-G distributor for two-device benches). Both X300s may be connected simultaneously (earlier single-device restriction lifted, owner 2026-12-13). |
| Known quirks | Internal ref PLL lock fails on ~4 % of opens (UR-7 auto-reopen recovers). X300 ignores timed RX stop (handled). Unplugging 10 GbE aborts UHD in static teardown (UR-29). |

## 2. Host Settings Required for 200 MS/s (Revert on Reboot)

Apply with `plan/phase8/tools/bench-host.sh --nic <nic> --subnet <n> --apply` as root after every reboot (check without `--apply`):

- **Disable NIC PCIe ASPM** on all functions of the same physical link (root cause of 4.0 % -> 0.00 % RX packet loss, 2026-10-13).
- **MTU 9000** (large pings to X300 ZPU go unanswered; confirm via UHD log `[X300] Maximum frame size: 8000 bytes`).
- **sysctl:** `net.core.wmem_max=33554432` (32 MiB), `net.core.rmem_max=50000000` (50 MB), `net.core.netdev_max_backlog=30000`.
- **NIC rings:** maximize with `ethtool -G`.
- **NetworkManager:** mark the USRP NIC unmanaged so DHCP does not drop manual IPs.

## 3. Running Bench Tests & Probes

Hardware test container invocation (keep `-w /work`):

```sh
docker run --rm --network=host --cap-add=SYS_NICE --ulimit rtprio=99 --user "$(id -u):$(id -g)" \
  -v "$PWD:/work" -v "$HOME/ezsdr-bench:/bench" -v ezsdr-v4-cargo-target:/cargo-target -w /work \
  -e EZSDR_UHD_ARGS=addr=192.168.40.36 ezsdr-v4-dev:uhd4.10 \
  cargo test -q --release -p ezsdr-radio-uhd --features uhd --test hardware <test> -- --exact --ignored --nocapture \
  > ~/ezsdr-bench/<test>.log 2>&1
```

`--exact`: a test name is otherwise a filter, and one that is part of another's name runs both, a transmitting one among them.

Device probe:

```sh
docker run --rm --network=host ezsdr-v4-dev:uhd4.10 uhd_usrp_probe --args addr=192.168.40.36
```

Bench discipline:
- Write long outputs to a file before reading.
- `uhd_find_devices` may return empty immediately after link-up; retry.
- On hardware failure, never hot-patch in place: record -> write a reproducing FakeDevice test -> fix.

## 4. Remaining Host Setup Item (from 2026-10-16 Mac Migration)

- [ ] Persist NIC/sysctl settings on `usrp-lnx03` (or run `sudo plan/phase8/tools/bench-host.sh --nic <nic> --apply` after reboots; requires `sudo` by the owner).
