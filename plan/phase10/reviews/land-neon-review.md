### Pre-Diff Failure Scenarios (sc16 & Complex Tones)

Before reading `p10land-diff.patch`, I wrote the following failure modes to test against the diff and code:

1. **Clipping / saturation mismatch**: A complex tone with `|z| > 1` avoids per-component saturation (`|I|, |Q| ≤ 1`) only at specific phases; any phase where one component exceeds full scale clips to `±1.0` (or `-32768/32767 ≈ -1.0000305`) and produces non-constant power or false edges.
2. **Threshold margin inversion against quantization and FakeDevice ramp**: `FakeDevice`'s idle ramp wraps `i16` (`-32768..=32767`), peaking at `D(-32768)² ≈ 1.000061`. Any threshold `≤ 1.000061` false-triggers on idle samples; any PING sample whose quantized power dips `≤ threshold` drops or fragments detections.
3. **Vacuous pass / over-widened tolerance**: Loosening tolerances beyond the sc16 bound (`√2 · 0.5 / 32767 ≈ 2.16e-5` on magnitude) or dropping exact/zero assertions lets wrong gains, non-zero quiet samples, or off-grid unquantized outputs pass.
4. **Fixture or input-id edit changing what is tested**: Dropping or renaming an input to satisfy KC-9 could alter which waveform or code path is exercised, or leave mismatched hashes/schedules.
5. **Copied ramp/quantization model drifting from production**: Re-implementing `FakeDevice::sample_at` or `Q`/`D` in tests can drift in wrap boundary, sign, or scale (`32767` vs `32768`), or collide with transmitted samples inside a ramp mask.
6. **Hardware test spillover**: Changes to shared reactor helpers altering `hardware_reactor.rs` (`BENCH_LEVELS`, tone phase `0.0`, or verdict logic).
7. **Spec / Vision / `KNOWN_LIMITATIONS.md` drift or format violations**: Inline rationale/history in `design/02`, renumbered Vision sections, missing test citations or non-existent tests, or KL claims contradicting the current code/specs.

---

### Verdict & Findings

**Major findings: none.**

#### Minor findings

1. **KL-53 contradicts NX-10 and `ezsdr-exec-native` on what a deadline miss measures** (`KNOWN_LIMITATIONS.md:82-83`):
   - KL-53 ("What a miss tells") says *"emits one `ezsdr.PROCESSOR_DEADLINE_MISS` for each of its steps longer than the budget (exactly the budget is not a miss; a step that fails is not a miss, NX-10)"* and *"The elapsed time is that of the one `step` call on the host clock."*
   - After stage C, the measurement wraps the component's **whole turn** — all due `on_timer` calls **plus** `step` (`crates/ezsdr-exec-native/src/lib.rs:289-299`, `design/14-native-executor.md:123` NX-10 and N7 (`design/14-native-executor.md:137`), tested by `nx_10_a_slow_on_timer_is_a_miss_of_its_component`), and a failing `on_timer` likewise emits no miss.
   - In the preceding bullet (`KNOWN_LIMITATIONS.md:82`), *"submits an Action to a Sink or to another Executor"* omits submitting a Session Action to a component on the *same* Executor, which also blocks on the data thread and hits KC-21a.

2. **Vision §29 still lists six Kernel event kinds instead of seven** (`design/vision/05-coherence-calibration-and-runtime-semantics.md:238`):
   - Part B updated `EventKind`'s doc (`crates/ezsdr-kernel/src/event.rs:38`) and regenerated all 13 schemas from "six" to "seven" (matching `design/04-run-and-session.md:209-211` RS-27/RS-28 and `EventKind::kernel_kinds()`), but Vision §29 still omits `COMPONENT_ACTION_REFUSED` from its list.

3. **Stale / slightly inaccurate level comments**:
   - `crates/ezsdr-acceptance/tests/uhd_reactor.rs:6-9` and `crates/ezsdr-acceptance/tests/uhd_reactor.rs:164` still cite the pre-#74 levels (`amplitude 2`, `PONG, of power 1`, `power 1 < the threshold`, `On a real device both are within full scale`) rather than `FAKE_LEVELS` (`ping: 1.08`, `pong: 0.54` / power `0.292`, both components within full scale).
   - hold/mod.rs (`crates/ezsdr-acceptance/tests/hold/mod.rs:97`) (edited in this diff), reactor/mod.rs (`crates/ezsdr-acceptance/tests/reactor/mod.rs:102`), and `crates/ezsdr-acceptance/tests/uhd_reactor.rs:72` say the FakeDevice idle ramp's power is `at most 1.0` / `reaches 1.0`, whereas `D(-32768)² = (-32768 · fl32(1/32767))² ≈ 1.000061` (stated accurately at reactor/mod.rs (`crates/ezsdr-acceptance/tests/reactor/mod.rs:106`) and `crates/ezsdr-acceptance/tests/uhd_pdu.rs:29`).

4. **Maintainability — copied ramp expression and duplicated grid check**:
   - reactor/mod.rs (`crates/ezsdr-acceptance/tests/reactor/mod.rs:352-355`) (`fake_ramp_at`) duplicates `[count.rem_euclid(65_536) as u16 as i16, 0]` because `FakeDevice::sample_at` (`crates/ezsdr-radio-uhd/src/device.rs:1629-1648`) is private and the brief forbade touching production code. The same formula is now copied in 9 sites across `crates/ezsdr-radio-uhd/src/device.rs:1648`, `crates/ezsdr-radio-uhd/src/device.rs:3087`, `crates/ezsdr-radio-uhd/tests/common/c7_rf.rs:56`, `crates/ezsdr-radio-uhd/tests/common/c7_rf.rs:511`, `crates/ezsdr-radio-uhd/tests/fake.rs:2357`, `crates/ezsdr-radio-uhd/tests/fake.rs:2378`, `crates/ezsdr-radio-uhd/tests/fake.rs:2539`, `crates/ezsdr-radio-uhd/tests/fake.rs:2684`, and reactor/mod.rs (`crates/ezsdr-acceptance/tests/reactor/mod.rs:353`). Exposing a single `pub fn idle_ramp(sample_index: i64) -> Iq` in `ezsdr_radio_uhd::device` in a follow-up would prevent drift.
   - The `scale = f32::from_bits(0x3800_0100)` grid check in `crates/ezsdr-acceptance/tests/pdu_path.rs:593-604` duplicates `crates/ezsdr-acceptance/tests/reactive.rs:207-216` (kept independent of `ezsdr_hostmem` by design; both could share a helper in oracle/mod.rs (`crates/ezsdr-acceptance/tests/oracle/mod.rs:80`)).

#### Notes

- `crates/ezsdr-acceptance/tests/uhd_reactor.rs:73-79` verifies `FAKE_LEVELS` properties on the unquantized `tone(...)` rather than `D(Q(...))`. Independent verification confirms all 8 tone phases stay unclipped and well separated after `D(Q(x))` (details below).
- `crates/ezsdr-acceptance/tests/uhd_reactor.rs:175` keeps the existing `0.05` absolute tolerance on `reading.pong_power` (previously 5% of `1.0`, now ~17% of `0.2916`; actual quantized error is `1.2e-5`). It remains a non-vacuous sanity check after `analyse`.
- `crates/ezsdr-acceptance/tests/uhd_pdu.rs:301` computes `want` via production `cf32_from_iq(iq_from_cf32(...))` rather than a spec-written literal; this is fine because the test distinguishes class 0 (`1.0`) from class 1 (`0.81`) across a `1e-4` tolerance, not the quantizer's rounding. Note `crates/ezsdr-acceptance/tests/uhd_pdu.rs:291-292` still says "unchanged" while line 300 clarifies `D(Q(x))`.
- `design/02-stream-contract.md:477` (§9 coverage row for `§28`) does not list `SC-33, SC-34`, though Vision §28's `Normative:` line (`design/vision/05-coherence-calibration-and-runtime-semantics.md:189`) now cites them.

---

### What Was Checked

1. **Test oracles and level math (Part A)**
   - `crates/ezsdr-acceptance/tests/pdu_path.rs:591-605` (`v58_09_a_pdu_reactor_answers_a_ping_with_a_pong_whose_content_follows_the_pdu`): Matches `crates/ezsdr-acceptance/tests/reactive.rs:204-219`. `Q(0.5) = 16384`, `Q(1.0) = 32767`, `scale = 0x3800_0100 = fl32(1/32767)`. Magnitude bound `2.2e-5` covers `√2 · 0.5 / 32767 ≈ 2.158e-5` plus float slack, while remaining strictly below one grid step (`1/32767 ≈ 3.052e-5`), so quiet samples are still forced to `(0.0, 0.0)` and every component is pinned to the `sc16` grid.
   - reactor/mod.rs (`crates/ezsdr-acceptance/tests/reactor/mod.rs:86-107`) (`FAKE_LEVELS`, `tone`), `crates/ezsdr-acceptance/tests/uhd_reactor.rs:61-175`, and `crates/ezsdr-acceptance/tests/uhd_component_actions.rs:136-212` (`nx_11_*` via `carrier` + `hold::onsets`):
     - Verified all 8 phases of `tone(1.08, len, FRAC_PI_8)` and `tone(0.54, len, FRAC_PI_8)` in exact IEEE-754 `f32`:
       - PING (`1.08`, `22.5°`): `max(|re|, |im|) = 0.9977902 < 1.0` (no clipping), `Q = (±32695, ±13543)` or swapped, quantized power `1.16643713` on every sample (`+0.0814` over `threshold = 1.085`).
       - PONG (`0.54`, `22.5°`): `Q = (±16347, ±6771)` or swapped, quantized power `0.29158775` on every sample (`-0.7934` under `1.085`).
       - FakeDevice idle ramp: worst-case sample `code = -32768`, `D(-32768) = -1.0000305`, power `1.00006104` (`-0.0849` under `1.085`).
     - `fake_ramp_at` / `mask_fake_ramp` (reactor/mod.rs (`crates/ezsdr-acceptance/tests/reactor/mod.rs:352-373`)): Verified `Q(D(q)) == q` exhaustively for all 65,536 `i16` codes (`-32768..=32767`); `rem_euclid(65_536) as u16 as i16` matches `FakeDevice::sample_at` (`crates/ezsdr-radio-uhd/src/device.rs:1648`) across `32767 → -32768` and `-1 → 0`, handles a ramp starting on code `0` cleanly, and cannot collide with `FAKE_LEVELS` tones because `im == 0.0` on the ramp and `|im| ≥ 0.2066` on every PING/PONG sample.
   - `crates/ezsdr-acceptance/tests/uhd_pdu.rs:28-35`, chained (`crates/ezsdr-acceptance/tests/uhd_pdu.rs:139-168`), decides_with_the_clock_held (`crates/ezsdr-acceptance/tests/uhd_pdu.rs:299-315`):
     - Verified `PING_LEVELS`: `(1.0, 0.6)` → `D(Q)` power `1.35999266` (`+0.275` over `1.085`, `-0.340` under `CLASS_THRESHOLD = 1.7`); `(1.0, 1.0)` → power `2.00000000` (`+0.300` over `1.7`); neither clips. `PONG_AMPLITUDES`: `1.0` → power `1.0` (`-0.085` under `1.085`), `0.9` → power `0.80998354` (`-0.275` under `1.085`), separated by `0.190` against the `1e-4` assertion.
     - Dropping `carrier`'s unused `"pong"` tone from `c.spec["inputs"]` and `c.inputs` fixes the KC-9 name/hash collision with `pong(0, "pong")` without altering what `pdu_chain::chain` or the tests exercise.
   - `crates/ezsdr-radio-uhd/src/provider/tx/tests/b10.rs:13`: One-line conversion to `iq_from_cf32([0.25, 0.0])` matches the `sc16` `waveform_input` signature.
   - Mutation anchors (`rows_exact_once` across all 6 `mutations.json` lists): 0 problems; inspected `PB24d`, `PB24e`, and `PD1-23..PD1-30` to confirm killer tests remain intact.

2. **Hardware test unchanged**
   - `crates/ezsdr-acceptance/tests/hardware_reactor.rs:21-46`: `BENCH_PING = 0.7`, `BENCH_PONG = 0.1`, `LOOP_EXCESS_DB = 5.0`, `THRESHOLD_UNDER_PING = 0.14`, and `phase: 0.0` (which produces bit-identical `tone()` output to the previous `tone(amp, len)`).

3. **Spec, Vision, and schema text (Part B)**
   - `design/02-stream-contract.md:180-188` (SC-4, SC-33, SC-34, §8, §9, §11, Changes table): Verified against `crates/ezsdr-kernel/src/contract.rs:199-216`, `crates/ezsdr-kernel/src/stream/block.rs:251-283`, and `crates/ezsdr-kernel/tests/stream_contract.rs:122-399`. Conforms to AGENTS.md §2 (normative text only, `*Test:*` lines, history in Changes table); `rules.py` link, marker, line-length, and cited-test checks pass cleanly on all touched docs.
   - Vision Part 04 (`design/vision/04-execution-model-and-data-contracts.md:106-271`), Part 05 (`design/vision/05-coherence-calibration-and-runtime-semantics.md:174-189`), and `Ez-SDR_v4_ARCHITECTURE_VISION.md:177`: Section numbers and header/footer navigation preserved; revision row added; `Normative:` lines updated.
   - `crates/ezsdr-kernel/src/event.rs:38` and all 13 schema files in `schemas/`: No remaining "six of RS-28" references anywhere in `schemas/` or `crates/`.

4. **`KNOWN_LIMITATIONS.md` (Part C)**
   - Verified entry numbering (no reuse; `KL-52` was highest before `KL-53`/`KL-54`), required fields (`Symptom`, `When`, `Workaround`, `Evidence`, `Status`), existence of all 28 cited test functions, existence of `bench/2026-12-07-p10-b10/` and `plan/phase10/reviews/fable-design.md`, and consistency with cited rules (`KC-2a`, `KC-21a`, `KC-24`, `KC-46`, `NX-4..NX-12`, `RS-12a`, `RS-26`, `RS-32b`, `RS-34a`, `SB-16`, `SB-17`, `SC-21`, `SC-34`, `HD-10`, `SinkDescriptor::contracts`). Found Minor #1 above.

---

Skipped running `cargo test`, `cargo clippy`, schema-freeze tests, and git-based `rules.py --base main` (read-only review on a `.git`-less copy); verify the test/schema/rules gates and the KL-53 / Vision §29 wording tweaks before merging.
rc=0
