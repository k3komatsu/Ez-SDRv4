# Two defects of the pre-freeze review, repaired (2026-12-25)

Rows B1 and B2 of [prefreeze-findings.md](prefreeze-findings.md). Both break an accepted rule, so no decision was needed.

- **B1** (KA K05, RA R05): a Reactor's `cold` setting reached the radio unchecked (gain 100 dB on a UBX, a word for a number). `Staging::set` now checks it against the description, for MockRadio and the UHD Module alike (RM-21, RS-17).
- **B2** (DA DP-09): `Rx.next_at()` rounded the sample's instant up and the recorder rounds a tick up to a sample, so a capture could start one sample late at a rate whose samples miss the root ticks (EA-16). It rounds down now. The X3x0 rates are whole ticks and were not affected.

| Round | Reviewer | Verdict | Findings and what became of them |
|---|---|---|---|
| 1 | Opus | PASS | A drop that ends just before the sample can make a capture raise `CaptureGap` with every sample there: said in `next_at`'s docstring. A refused value stays in the Kernel's configuration and can block a later setting of another key: KL-23, and row A11 of the findings. The check runs under the UHD Module's streams lock: see round 1 of Neon |
| 1 | Neon | FAIL | Major: the check copied the configuration and scanned every rule of it under that lock, for each value. Now only a receive antenna is checked against RM-31, the one such rule that reads a staged key. Minor: order of the checks stated in RM-21; integer case, minimality of `next_at` and rows PFR-6 and PFR-7 added |
| 2 | Neon | FAIL | Only a row: PFR-6 failed in `next_at`'s own guard. It mutates the return line now and fails at the sample. Minor, not taken: an antenna update still copies the map (rare, and `set` copies it on accept) |
| 3 | Neon | PASS | |

Rows PFR-1 to PFR-7: all killed. No hardware run.
