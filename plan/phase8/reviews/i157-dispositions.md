# #157 — dispositions (orchestrator, 2026-12-16)

`mech:loss-observed-apart-from-mark` (9th; the 8b-2 answer — one classifier, every leaf marked — applied outside the Bundle, so no new design note). Risky (device lifecycle, FFI ownership). Found by the pre-freeze rule sweep: a loss seen while a binding's devices open, before any Bundle exists, dropped the devices already opened unmarked and freed them, against UR-5h and the owner's F2 decision (plan/phase8b/01-device-bundle.md §3.4). Plan by Opus: [i157-brief.md](i157-brief.md), [i157-test-plan.md](i157-test-plan.md).

Fix: `ezsdr_radio_uhd::open` returns `DeviceError` with the classifier's `lost` (also `uhd_usrp_make`'s IO/USB/OS failures, which the planner found beyond the issue); `open_devices` puts each leaf in its list before `serial()` and sends both errors through the one `mark_if_lost` that `Bundle::new` uses. Refusal texts unchanged; a refusal that is not a loss still frees. Every new test failed on the old code (the `uhd`-feature ones on sim02); rows I157-1..7 killed in a scratch copy; N8B2A-42 moved into the helper, N8B2A-53 kept.

| Round | Reviewer | Finding | Disposition |
|---|---|---|---|
| plan | Neon (PASS) | minors: assert `!error.lost` in `ur_04_open_without_the_feature_refuses`; cite the clock-read test on UR-4; the bench rig `open_bundle` keeps the hole | First two done by the implementer; the bench rig is hardware-only, its leaves still pass `UhdDevice::drop`'s answer probe (brief) |
| code | Neon (PASS) | none | — |
| code | Opus (PASS) | m1: "the failing one included" is exact only for `serial()`; m2: `gone` read twice; m3: no non-loss `serial()` control | m1 reworded in UR-5h, its Changes row and `catalogue.rs`; m2 kept (N8B2A-53's anchor); m3 kept (FakeDevice's `serial()` fails only by loss; I157-3 pins the condition) |

Implementer: DeepSeek V4.1 Flash from the Opus-drafted, Neon-reviewed plan; code passed both reviews on the first round.
