# 33 再照合 — Astra のレビュー（2026-12-24）

gpt-6.3-astra，effort medium，read-only，2 つ目のアカウント．対象は 33-recheck-2026-12-24.md の初版．最終報告をそのまま写す．採否は同文書 §7．

**VERDICT FAIL**

Conclusion 1 is premature. I found a concrete Kernel start-time limitation and a separate loss of sample-accurate scheduling. F1 also needs a stronger admission and execution design before freeze.

### Major findings

**1. F4 — KC-15 can make an otherwise feasible X440 experiment impossible to arm.**

`design/06-kernel-coordinator.md:251–252`, `crates/ezsdr-kernel/src/coordinator/pipeline.rs:757–777`.

Consider an X440 `X4_200` at 125 MHz with eight independent RX streams, using decimations twice each of 211, 223, 227, 229, 233, 239, 241 and 251. Their LCM is 16,478,711,088,255,442,766, exceeding `i64::MAX`. With an MCR root, arm fails. Even without doubling, the common start period exceeds 2,000 years.

UHD provides eight DDC ports (`fpga/usrp3/top/x400/x440_X4_200_rfnoc_image_core.yml:83–107`), supports these factors (`host/include/uhd/rfnoc/blocks/ddc.yml:13–16`, `host/lib/rfnoc/ddc_block_control.cpp:81–89,169–173`), and documents 125 MHz (`host/docs/devices/usrp_x4xx.dox:1548`).

**Correction:** Reconsider the global lattice requirement before freeze. Permit independent stream origins where alignment to an epoch-zero sample grid is unnecessary. Include RM-25 in that review.

**2. F4/F5 — A rational relationship does not preserve every scheduled sample.**

`design/01-time-model.md:138`, `design/03-spec-and-binding.md:189`, `design/02-stream-contract.md:250`, `pipeline.rs:809–831`.

UHD documents simultaneous 1024 and 1280 MHz (`usrp_x4xx.dox:1591–1602`). With a 1280 MHz root, a scheduled burst one 1024 MHz sample after T0 resolves to `ceil(5/4) = 2` root ticks. SC-23a then advances it to sample 2. Sample 1 is lost. The minimum root representing both grids exactly is 5120 MHz, above TM-3.

**Correction:** Preserve stream-relative deadlines through admission or provide an exact common time representation. F5's individual-rate argument cannot establish dual-rate correctness.

**3. F1 — Independent scalar updates cannot guarantee an atomic multi-channel hop.**

`design/06-kernel-coordinator.md:256,354–358`, `crates/ezsdr-kernel/src/coordinator/admission.rs:230–248`, `design/05-module-api.md:232,241`.

An N321 shared-LO group changing from A/A to B/B encounters intermediate B/A during KC-17. A consistency check can reject it. If admitted separately, one channel can subsequently refuse while KC-27 retains both admitted values. UHD executes same-time commands serially and does not reorder earlier deadlines (`host/docs/driver_usage/timed_cmd.dox:95–107`).

**Correction:** Define one scalar group-setting key where physically shared, or a predeclared group configuration selected by one scalar. Specify booking, partial failure, ordering and settling. Demonstrate that this covers independently programmable simultaneous hops before ruling out Kernel changes.

**4. F1 — The proposed key does not automatically receive RF protection.**

`design/07-radio-model.md:240–245,378`, `admission.rs:191–211`.

RM-33 explicitly checks existing frequency keys. A new hop key can leave the checked frequency unchanged. The document correctly identifies that `Command.params` never enters `proposed`, although registered checks still run.

**Correction:** Extend RM-33 to check the resulting TX frequency, including DSP offsets and every affected channel. Define actual tuning history across continuous bursts and straddling RX blocks. UC-6 provides no block-boundary guarantee. SB-16 also refuses a device-root update when stream rates differ unless its clock resolves unambiguously.

### Minor findings

- **F1 device qualification.** N320/N321 cross-band timed tuning can malfunction with highband spur reduction enabled (`host/lib/usrp/dboard/rhodium/rhodium_radio_control.cpp:224–233,276–284`). Qualify the capability by transition and configuration.
- **F2 holds.** OV-12 covers committed Vocabulary schemas through PO-7 (`plan/phase1/00-overview.md:153`, `plan/phase2/00-overview.md:156`). Separate sections work under SB-26/29 and RS-39 (`design/03-spec-and-binding.md:279–293`, `design/04-run-and-session.md:314`). Require the new safety section when its capability is enabled.
- **F3 holds conditionally.** MA-14b is the relevant rule, not KC-14b (`design/05-module-api.md:177,246,269`). A Sink may enqueue immutable blocks, but must finish booking Actions before the next `recv()`, drain workers before returning final artifacts, and respect orderly versus abort cleanup (`design/04-run-and-session.md:144`).
- **F4/F6.** Equal sample rates alone do not guarantee equal raw timestamps. Verify equal timestamp tick scales and synchronization (`host/lib/include/uhdlib/transport/get_aligned_buffs.hpp:88–131`). Dual-rate disables MTS (`usrp_x4xx.dox:1628–1635`). F6's channel count and opaque memory handles appear adequate (`design/02-stream-contract.md:73,197–201`). GPU interoperability remains a Vocabulary obligation.

### Additional scenarios missed

The independent-decimation lattice overflow, dual-rate double rounding, shared-LO intermediate configuration, and out-of-order future Session hops are missing. A slow recorder can still starve another Sink through the shared dispatch thread despite private workers.

### Unverified

No hardware measurements or execution tests. I checked the cited FPGA alignment, Replay layouts, timing and transport sources. Sustained throughput, LO settling, simultaneous cross-board execution, and every image-specific combination remain unverified. No files changed.