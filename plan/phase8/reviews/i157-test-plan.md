# #157 test plan — a lost answer while a binding's devices open marks every device opened (2026-12-16)

Brief: [i157-brief.md](i157-brief.md) (sequences S1–S10). Base `7a6bb1bd`. Every test and row below was run in a `/tmp` copy with the fix
(green) and with the fix removed (red at the stated assert); the exact code is in `~/.cache/ezsdr-fixes/2026-12-16-i157/verified-sketch.patch`.

## 1. How "kept to the process end" is observed

On a `FakeDevice`, `marked_lost()` (`device.rs:1693`) is true once `mark_lost` ran or the fake answered lost itself. For a `UhdDevice`, "marked" *is* "kept":
`Drop` moves a marked handle into `KEPT` (`uhd.rs:1012-1040`), already pinned by `uhd_open_keeps_the_handle_…` and the `rp2_k0*` tests. So the server tests read
`marked_lost()` on every opened fake, held alive by the rig's `keep: true` (`PairScript.keep`, `protocol.rs:2248`); no weak ref is needed. No reference model:
the rule is one predicate over a list prefix, and the tables cover first/middle/last at N = 2 and 3.

## 2. Rig changes — `crates/ezsdr-server/tests/protocol.rs` (the `Pair` rig, `protocol.rs:2228-2340`; copy, do not invent)

1. `PairScript` gets `open_lost: bool` after `fail_open` (doc: "Whether that failing open answers `lost: true` (UR-5h)."); `script()` sets `open_lost: false`;
   `pair_server` destructures it and the failing open returns `Err(ezsdr_radio_uhd::DeviceError { lost: open_lost, ..ezsdr_radio_uhd::DeviceError::failed("boom") })`.
2. The device number comes from the digit after `addr=a` (so `addr=a2` is device 2, serial `S2`):
   `let device = args.strip_prefix("addr=a").and_then(|rest| rest.chars().next()).and_then(|c| c.to_digit(10)).map_or(0, |d| d as usize);`
3. New helpers before `ea_07_one_device_is_not_found`: `trio_profile(dir)` = `pair_profile` with `args` `["addr=a0","addr=a1","addr=a2"]`, `clock_source` and
   `time_source` `["internal","external","external"]` (device 2 is reference-only, admitted by UR-5); `gone_at(n) = vec![(n, FakeFault::Lost(std::time::Duration::ZERO))]`
   (the `n`th open's fake answers every call lost, `serial()` first — `device.rs:1833-1835`); `type MarkCase = (fn(&Path) -> serde_json::Value, usize, &'static [bool]);`
   and `refused_marks(name, profile, script) -> (String, usize, Vec<bool>)`: `TempDir::new(name)`, `pair_server(.., PairScript { keep: true, ..script })`,
   `connect_refused(.., profile(&temp.0), rx0())`, assert `ErrorKind::Refused`, return `(error.message, pair.opens(), kept.iter().map(|d| d.marked_lost()).collect())`.

## 3. Tests (each fails today at the named assert; VERIFIED)

| Test (file) | Sequences | Assertion | Fails today with |
|---|---|---|---|
| `ur_05h_a_lost_serial_marks_every_device_opened` (protocol.rs) | S2–S5 | for `[(pair,0,[T]), (pair,1,[T,T]), (trio,1,[T,T]), (trio,2,[T,T,T])]`, script `faults: gone_at(at)`: message `== format!("EA-7: radio: device {at}: fake: the device is gone")`; `(opens, marked) == (at + 1, want)` | `(2, [false, true])` vs `(2, [true, true])` |
| `ur_05h_a_lost_open_marks_every_device_opened_before_it` (protocol.rs) | S6 | for `[(pair,0,[]), (pair,1,[T]), (trio,1,[T]), (trio,2,[T,T])]`, script `fail_open: Some(at), open_lost: true`: message `== format!("EA-7: radio: device {at}: boom")`; `(opens, marked) == (at + 1, want)` | `(2, [false])` vs `(2, [true])` |
| `ur_05h_a_refusal_that_is_not_a_loss_marks_no_device` (protocol.rs) | S7, S8 | pair, `fail_open: Some(1)` → `("EA-7: radio: device 1: boom", 2, [false])`; trio, `serials: vec![(1, "S9")]` → `("EA-7: radio: Rejected: UR-5: device 1: the opened device's serial is S9 but the find named S1", 2, [false, false])` | passes today (negative control; kills I157-3) |
| `uhd_open_carries_the_make_s_class_and_frees_nothing` (`src/uhd.rs` `ffi_tests`, feature `uhd`) | S9 | new `static OPEN_MAKE_CODE: AtomicI32Code` beside `OPEN_CLOCK_CODE`; the `uhd_usrp_make` stub returns it and writes the handle only on `UHD_ERROR_NONE`. For IO and RUNTIME: message starts `uhd_usrp_make: UHD error `; `(lost, USRP_FREES, kept) == (code == UHD_ERROR_IO, 0, false)`; reset the code to NONE after the loop | does not compile today (`String` error); the mutant I157-7 fails it |
| `uhd_open_keeps_the_handle_when_the_clock_read_answers_lost_…` (extended, `uhd.rs:2793`) | S1, S6b | add `assert_eq!(refused.is_some_and(\|e\| e.lost), want_kept, …)` after the existing `message.contains("UR-3: the master clock rate")` | I157-6 fails it |

Existing tests that must stay green unchanged in their asserts: every `ea_07_*` (texts byte-identical; `alive() == 0` after non-loss refusals),
`bundle_marks_every_leaf_lost_before_it_refuses_on_a_lost_count_read` (S10), `ur_04_open_without_the_feature_refuses`, `uhd_api_open_of_an_absent_device_…` (`.message`).
Run: `cargo test -p ezsdr-server --test protocol -- ur_05h ea_07` locally; the feature-`uhd` tests via `rdev.py -- cargo test -p ezsdr-radio-uhd --features uhd --lib -- uhd_open`
(local builds lack UHD's headers). Whole-crate runs in the sketch: `ezsdr-radio-uhd --features uhd --lib` 1577/1577, `ezsdr-server` 191/191.

## 4. Mutation rows (`plan/maintenance/tools/mutations.json`, append; anchors after `cargo fmt`, each matches once)

```json
{"id": "I157-1", "name": "a lost open leaves the devices opened before it unmarked, so they are freed (UR-5h)", "file": "crates/ezsdr-server/src/catalogue.rs",
 "old": ".map_err(|e| ezsdr_radio_uhd::mark_if_lost(&leaves, e))", "new": ".map_err(|e| e)",
 "crate": "ezsdr-server", "test_bin": "protocol", "filter": "ur_05h_a_lost_open_marks_every_device_opened_before_it"},
{"id": "I157-2", "name": "a lost serial read leaves the devices opened unmarked (UR-5h)", "file": "crates/ezsdr-server/src/catalogue.rs",
 "old": "&ezsdr_radio_uhd::mark_if_lost(&leaves, e).message", "new": "&e.message",
 "crate": "ezsdr-server", "test_bin": "protocol", "filter": "ur_05h_a_lost_serial_marks_every_device_opened"},
{"id": "I157-3", "name": "a refusal that is not a loss marks the opened devices, so they are never released (UR-5h)", "file": "crates/ezsdr-radio-uhd/src/bundle.rs",
 "old": "if error.lost {\n        leaves.iter().for_each(|leaf| leaf.mark_lost());", "new": "if true {\n        leaves.iter().for_each(|leaf| leaf.mark_lost());",
 "crate": "ezsdr-server", "test_bin": "protocol", "filter": "ur_05h_a_refusal_that_is_not_a_loss_marks_no_device"},
{"id": "I157-4", "name": "a lost answer while opening marks only the first device opened (UR-5h)", "file": "crates/ezsdr-radio-uhd/src/bundle.rs",
 "old": "leaves.iter().for_each(|leaf| leaf.mark_lost());", "new": "leaves.iter().take(1).for_each(|leaf| leaf.mark_lost());",
 "crate": "ezsdr-server", "test_bin": "protocol", "filter": "ur_05h_a_lost_serial_marks_every_device_opened"},
{"id": "I157-5", "name": "the server's open loop does not refuse through the decision `Bundle::new` uses: the shared helper marks nothing (UR-5h)", "file": "crates/ezsdr-radio-uhd/src/bundle.rs",
 "old": "leaves.iter().for_each(|leaf| leaf.mark_lost());", "new": "let _ = &leaves;",
 "crate": "ezsdr-server", "test_bin": "protocol", "filter": "ur_05h_a_lost_open_marks_every_device_opened_before_it"},
{"id": "I157-6", "name": "feature `uhd`: a lost master-clock read at open refuses without `lost` (UR-4, UR-5h)", "file": "crates/ezsdr-radio-uhd/src/uhd.rs",
 "old": "DeviceError { lost, ..DeviceError::failed(format!(\"UR-3: the master clock rate", "new": "DeviceError { lost: false, ..DeviceError::failed(format!(\"UR-3: the master clock rate",
 "crate": "ezsdr-radio-uhd", "test_bin": "lib", "filter": "uhd_open_keeps_the_handle_when_the_clock_read_answers_lost_and_frees_it_when_it_does_not", "features": ["uhd"]},
{"id": "I157-7", "name": "feature `uhd`: a lost `uhd_usrp_make` refuses without `lost` (UR-4, UR-5h)", "file": "crates/ezsdr-radio-uhd/src/uhd.rs",
 "old": "uhd_usrp_make(&mut usrp, c_args.as_ptr()), false) }?;", "new": "uhd_usrp_make(&mut usrp, c_args.as_ptr()), false) }.map_err(|e| DeviceError::failed(e.message))?;",
 "crate": "ezsdr-radio-uhd", "test_bin": "lib", "filter": "uhd_open_carries_the_make_s_class_and_frees_nothing", "features": ["uhd"]}
```
I157-1…5 were killed by the stated filter in the sketch (local `cargo test`), I157-6/7 on `sim02` (`rdev.py`). N8B2A-42's anchor still matches once (it moved into
`mark_if_lost` verbatim) and its own filter still kills it; I157-4/5 share that line with other filters on purpose (they pin that the server reaches the shared helper).
Not rowed: pushing the leaf before its serial check — the failing leaf marks itself on a lost answer (FakeDevice `lost()`, `UhdDevice::check_usrp`), so no test can see it (equivalent).
After adding: `rules.py --base 7a6bb1bd` (anchors once each), then `remote_mutate.py` on `I157-*` and `N8B2A-42`.
