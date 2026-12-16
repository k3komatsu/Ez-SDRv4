# #157 brief — a lost answer while a binding's devices open marks every device opened (UR-5h) (2026-12-16)

Base `7a6bb1bd`, branch `work/i157`. Issue: #157 (`mech:loss-observed-apart-from-mark`, `area:session-lifecycle`). Test plan: [i157-test-plan.md](i157-test-plan.md).
A sketch of the whole change was built and run in a `/tmp` copy (every test below green; every I157 row killed; workspace `--all-targets` checks with and
without the feature `uhd`, clippy clean): `~/.cache/ezsdr-fixes/2026-12-16-i157/verified-sketch.patch` (applies to the base). The implementer may start from it.

## 1. Risk

**Risky** (AGENTS §9 step 1): it changes which native handles are freed and which are kept on the device lifecycle's loss path (FFI ownership), on the fake/hardware boundary.
No queue, deadline or identity changes; no new refusal; no user-visible text changes.

## 2. Third strike (AGENTS §6)

The mechanism stands at 8 (8b-2a review rounds 3–7), well past three. Its design answer exists and this fix follows it, so **no new design note is needed**:
- [8b2-dispositions](../../phase8b/reviews/8b2-dispositions.md) "Rounds 3–7": one classifier (`check_with`) sets the lost flag at the FFI boundary; the `Bundle` marks every leaf on any lost answer.
- [01-device-bundle](../../phase8b/01-device-bundle.md) §3.4 **F2** (owner, 2026-11): any device's loss marks *every* handle, kept to the process end; the rejected alternative was freeing the handles judged healthy (Fable M3: a teardown on a dead link can end the process).
#157 is the 9th instance and the first outside the `Bundle`: the server's open loop runs before any `Bundle` exists, so the answer's "the `Bundle` marks" never reaches it.
The fix routes that window through the **same decision function** `Bundle::new` already uses for its lost count read, as #117 applied notes 44/4b locally. Ledger: count 9, add #157 and one line saying so.

## 3. Sites (VERIFIED by reading; line numbers at the base)

Every leaf call before a `Bundle` exists, and every return that drops opened leaves:
1. `ezsdr_server::catalogue::open_devices` (`catalogue.rs:48-65`), element `i`'s **open** fails: `Opened` is `Result<_, String>` (`catalogue.rs:29`), so `lost` is gone; `?` drops leaves `0..i-1` unmarked. The open can lose in two ways:
   a. `uhd_usrp_make` answering IO/USB/OS — `check(None, …)` classifies it `lost: true` (`uhd.rs:337`), then `.map_err(|e| e.message)` drops the flag (`uhd.rs:689`). No handle exists. *Not named in the issue; found here.*
   b. the master-clock read answering lost (`uhd.rs:691-701`): the handle is kept in `KEPT` (correct), but the `UR-3: …` text carries no `lost`.
2. `open_devices`, element `i`'s **`serial()`** answers lost (`catalogue.rs:54`): mapped to a String; leaves `0..i-1` and leaf `i` dropped. Leaf `i` marks itself (`check_usrp` → own flag; FakeDevice's `lost()`), leaves `0..i-1` do not.
3. `Bundle::new`'s count read (`bundle.rs:142-149`): already marks every leaf on a lost read (N8B2A-42). Unchanged in behaviour; it becomes the helper's other caller.
4. Non-loss returns that drop leaves (must stay releases): a non-loss open failure; a serial mismatch (`catalogue.rs:55-60`); a non-loss `serial()` error; `Bundle::new`'s rate/host mismatch or non-loss count read.
Nothing else runs between `open_devices` and `Bundle::new` (`catalogue.rs:231-233`); `identify` runs before any open; after `Bundle::new` every call goes through the `Bundle`.
What "kept" means (VERIFIED, `uhd.rs:1012-1040`): `mark_lost` sets the `UhdDevice`'s `lost` flag; its `Drop` then moves the native handle into the static `KEPT` list instead of `uhd_usrp_free`;
a later open of the same `args` reclaims it if it answers (`reclaim`, `uhd.rs:967`), else UHD's static registry holds it to the process end. No `Arc` is leaked; the leaves are dropped as today.
Hardware severity today (VERIFIED code, INFERRED effect): `Drop` already keeps an unmarked handle that fails `answers()` (a time read), so a dead leaf 0 is kept anyway;
the gap frees a leaf that answered at the probe — F2's excluded window (its link dying between probe and free), not a routine crash. The fix is F2 conformance.

## 4. The fix (one decision, reused)

- `ezsdr-radio-uhd/src/bundle.rs`: new `pub fn mark_if_lost(leaves: &[Arc<dyn Device>], error: DeviceError) -> DeviceError` (marks every leaf when `error.lost`, returns `error`);
  `Bundle::new`'s lost-count branch becomes `counts.map_err(|error| mark_if_lost(&leaves, error))?`. Re-export from `lib.rs` (`pub use bundle::{Bundle, TimeSetting, mark_if_lost};`).
  N8B2A-42's anchor (`leaves.iter().for_each(|leaf| leaf.mark_lost());`) moves into the helper verbatim, so the row still matches once and still kills.
- `ezsdr_radio_uhd::open` and `UhdDevice::open` return `Result<_, DeviceError>`: the make's classified error passes through (`?`); the clock-read refusal is
  `DeviceError { lost, ..DeviceError::failed(<same UR-3 text>) }` with `lost = gone.load(..)`; built without `uhd`: `DeviceError::failed(<same text>)`.
- `catalogue.rs`: `Opened = Result<Arc<dyn Device>, DeviceError>`; `open_uhd` returns `Opened` (`DeviceError::failed(NO_UHD)`). In `open_devices`: the open's error goes through
  `mark_if_lost(&leaves, e)` before the existing text mapping (now on `e.message`); the leaf is pushed **before** its serial check, and a `serial()` error goes through
  `mark_if_lost(&leaves, e)` (so the failing leaf is included). Refusal texts are byte-identical (VERIFIED: existing `ea_07_*` text asserts pass).
- Callers that only change type (VERIFIED by `cargo check --workspace --all-targets`, both feature sets): `tests/uhd_api.rs:18` and `tests/fake.rs:96` (`.message`),
  `uhd.rs` test at 2808-2816 (`.message`, plus one `lost` assert), `tests/common/bundle.rs:17,27` (`Open` type), server tests `protocol.rs:2275`, `protocol/spec_run.rs:46`.
- Rejected: (a) parse `lost` out of the String — the issue forbids; (b) a second `for leaf … mark_lost()` in the server — the copy is how this mechanism recurs;
  (c) mark on every open failure — frees nothing on a typo'd `args`, against UR-5h's release; (d) move the open loop into `ezsdr-radio-uhd` — more churn, the refusal wording is the server's;
  (e) rely on `Drop`'s `answers()` probe and relax UR-5h — contradicts the owner's F2. (f) `tests/common/bundle.rs::open_bundle` (the bench rig's own open loop) gets the type change only:
  bench-only, its caller holds the probes, and `Drop`'s probe keeps a dead leaf; orchestrator's call, reversible.

## 5. Operation sequences (expected outcome; `[V]` = VERIFIED in the /tmp sketch, today's result in brackets)

| # | Devices, step that fails | Expected | Today |
|---|---|---|---|
| S1 | N=1, open loses (make or clock read) | nothing opened before; clock read keeps its own handle (existing test); text unchanged | same |
| S2 | N=2, `serial()` lost at element 0 | 1 open; leaf 0 marked `[V]` | same (self-mark) |
| S3 | N=2, `serial()` lost at element 1 (last) | 2 opens; leaves 0,1 marked; `EA-7: radio: device 1: fake: the device is gone` `[V]` | leaf 0 unmarked, freed `[V]` |
| S4 | N=3, `serial()` lost at element 1 (middle) | 2 opens, element 2 never opened; leaves 0,1 marked `[V]` | leaf 0 unmarked |
| S5 | N=3, `serial()` lost at element 2 (last) | leaves 0,1,2 marked `[V]` | 0,1 unmarked |
| S6 | N=2/3, open lost at element i (0, 1, 2) | leaves 0..i-1 marked; `EA-7: radio: device i: <text>` `[V]` | unmarked |
| S7 | N=2, non-loss open failure at 1 | leaf 0 unmarked, dropped = released (`UhdDevice::drop` frees it if it answers) `[V]` | same |
| S8 | N=3, serial mismatch at 1 | leaves 0,1 unmarked, released `[V]` | same |
| S9 | `make` IO vs RUNTIME (ffi double) | IO → `lost: true`, RUNTIME → `lost: false`; no handle freed or kept `[V]` | flag dropped |
| S10 | lost count read in `Bundle::new` | every leaf marked (existing N8B2A-42 test) `[V]` | same |

Loss vs ordinary failure: only a `lost: true` answer marks; every other refusal drops the leaves, which is their release, exactly as today.

## 6. Discipline, refusals, spec, limitations, hardware

- **State machines:** no state added; one pure function decides "lost → mark all" before a `Bundle` exists, shared with `Bundle::new`. No composite state. Lives in `ezsdr-radio-uhd` (UHD-only rule; MockRadio opens no device).
- **Refusals (EA-16):** none new, none reworded; the Python surface (EA-16) is untouched. The Rust API change (`open`'s error type) is Module-internal, pre-freeze (§6).
- **Spec 18 (DA-1):** UR-4: signature `-> Result<Arc<dyn Device>, DeviceError>`, one sentence that the error's `lost` is the classifier's verdict on `uhd_usrp_make` and the master-clock read
  (UR-29), not a loss without the feature; *Test:* add `uhd_open_carries_the_make_s_class_and_frees_nothing`. UR-5h: "after a loss … every one of them is marked" made exact — a `lost` answer
  of an open or a `serial()` marks every device opened so far, the failing one included, through `mark_if_lost` (as `Bundle::new`), before they are dropped; *Test:* add the three `ur_05h_*`.
  One `## Changes` row: `| 2026-12-16 | UR-4, UR-5h | #157: … | [i157-brief](../plan/phase8/reviews/i157-brief.md) |`. `rules.py --base 7a6bb1bd` must pass.
- **KNOWN_LIMITATIONS:** no change. KL-2/KL-49 already say every device stays claimed to the process end; this makes the open stage match. Server process per Session (F2), so no user-visible difference.
- **Ledger:** `failure-mechanisms.md` row: count 9, `#157`, "outside the `Bundle`: the server's pre-`Bundle` open loop; answered by the same `mark_if_lost` `Bundle::new` uses (F2)".
- **Hardware tests:** none change behaviour. `tests/hardware.rs` must compile with `--features uhd` (its rig's `Open` type), checked by the gate. N=2 bench steps
  (`hw_bundle_receive_two_devices`, server N=2 connect) take the success path, unchanged. No bench run needed.
- **KL-60 (bench 12-15, first-connect instability after a cut):** not related (INFERRED). KL-60's cause is a stream the previous process left running; nothing streams before a `Bundle`.
  The fix keeps, rather than frees, healthy leaves after an open-time loss; the server process then ends (F2), so UHD's exit teardown sees them as before. A make that hits a KL-60 IO error at element `i>0` now keeps leaves `0..i-1` until exit or reclaim.
- **Owner:** nothing needs the owner (no text, default, KL or Python change). Orchestrator decisions: S9 counts the make's classified loss (the classifier is the one definition, 8b-2); (f) above.
