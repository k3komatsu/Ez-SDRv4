# Pre-freeze review — Simulation and Mock (specs 08, 09, 11; `ezsdr-sim`, `ezsdr-sim-engine`, `ezsdr-mock-radio`, `schemas/sim`)

Reviewer: Fable. Read-only. Paths are relative to the reviewed copy (`pf/src`).
`VERIFIED` = I read the code or rule cited. `INFERRED` = derived from what I read, not run.

The `sim` Vocabulary and the Mock are not Kernel, so the freeze rule that bites here is the weaker one: "their users exist from v4.0 on". Under spec 11 decision C2 a change of the model is a new `sim` version, and a refusal cannot be added later without breaking an accepted document. "Before the freeze" below means: cheap today, a `sim` major (or a broken user document) afterwards.

Findings are ordered by value. Eleven findings; the first six are the ones I would argue for.

---

## SIM-1 — `sim.radios` and the two user-code mouths (Stage, FrontEnd) would be promised three days after they landed, before their producer exists

- **Question:** 1 (what can be simpler or go) and 3 (what hurts once frozen).
- **When:** before the freeze. After it, every key of `radios.v1.json`, every `CH-13`/`CH-14` sentence and the Rust traits have users, and C2 makes a change a new `sim` version.
- **Evidence:**
  - Landed 2026-12-19 … 12-22 (`design/11-simulation-channel.md` Changes; `plan/maintenance/36-sim-impairments.md:5`: stages S1a, S1b, U, C, S2 landed; **S3, M1, M2, S4 remain**).
  - The tool that is meant to write `gain_table`, `loop_delay_samples` and the coupling values (`python/tools/measure_device.py`, plan 36 §3, §13) does not exist: there is no `python/tools/` directory. VERIFIED. So the point shape `{frequency_hz, gain_db, db, deg}`, the `lookup` rule and the delay table have never been filled from a measurement.
  - Planned built-ins `fir`, `pa_table`, `dc_notch` and the keys `reference_ppm`, `time_offset_ns` are not in the schema (`schemas/sim/radios.v1.json`), so the document a user writes after M1/S3/S4 is not the document v4.0 would promise.
  - Cost carried today for this surface: `crates/ezsdr-sim/src/radios.rs` (826 lines, a hand-written parser beside a hand-written schema, `radios.rs:276-314`), `stage.rs` (482), `frontend.rs` (123), the kernel and front-end half of `channel.rs` (1 739), MR-44/MR-45 with a failure flag and two `catch_unwind` sites in the Mock (`crates/ezsdr-mock-radio/src/lib.rs:1982, 3825`), `stage::check`, `--list-stages`, and KL-63 with twelve numbered restrictions.
  - The only models that exist are the built-in `gain_table` and three examples in `crates/ezsdr-acceptance/src/lab.rs` (234 lines). No user stage or front end exists outside the repository. A Python-only researcher cannot write one at all (it needs a Rust server build, plan 36 §4.3).
- **Scenario:** M1 runs on the bench in January and finds that a gain table needs a rate axis (plan 36 already had to add `rate_hz` to `fir` points, §4.1 N3), or that `deg` must be relative to another reference. After the freeze that is `sim` 2.0 or a second stage name beside a dead one.
- **Smallest change:** do not delete; do not promise. One sentence in SE-1 and CH-13, and one KL line: "`sim.radios`, the `Stage` and `FrontEnd` traits and the band-limiting kernel's constants are provisional in v4.0: a `sim` minor may change them until the measurement tool (M1/M2) has landed." `sim.seed`, `sim.faults` and `sim.channel` (CH-1 … CH-12) are old enough to promise.
- **Cost:** a user who writes `sim.radios` in v4.0 may have to edit it once. No code.
- **If the owner prefers deletion instead:** the part with the least user per line is the `FrontEnd` mouth (CH-14, MR-45, the `back` argument of `radiated`, the per-radio horizon, `Rf`/`Air`, the latch, the lock rules no check can detect, `frontend.rs`). A user would lose: images, LO leakage and external mixers in simulation, which today only `lab.iq_mixer` shows. I do not recommend deleting it, since the owner asked for it this month; I recommend not freezing it.
- **Sure:** VERIFIED (dates, missing tool, schema content, line counts); the forecast that M1 changes the shape is INFERRED.

## SIM-2 — A misspelt `sim.*` section is accepted and the Run silently receives zeros

- **Question:** 4 (wrong result without an error). Touches the Kernel's `validate` (spec 03), so it crosses into another reviewer's area.
- **When:** before the freeze. It is a new refusal; refusals can be lifted later (OV-12a) but not added.
- **Evidence:** SB-31, `design/03-spec-and-binding.md:293`: "A section with no registered check is informational and is still recorded." Plan 36 §4.6 last table row accepts it as a ceiling ("綴りを誤った節の名（`sim.radio`）… 拒否しない"). It is not in `KNOWN_LIMITATIONS.md` (no entry mentions it; VERIFIED by search). Without a `sim.channel` section the Mock is not in channel mode (`lib.rs:3532-3538`), every receive byte is 0 (MR-13) and a transmit burst goes nowhere.
- **Scenario:** a student copies an environment and types `"sim.chanel"` or `"sim.channels"`. `validate` passes, the loopback transmits, the capture is all zeros, the Manifest is `Completed`. The same typo on `sim.faults` gives a fault test that passes because no fault fired; on `sim.seed`, every "different seed" run is seed 0.
- **Smallest change:** one Kernel `validate` rule: an environment section whose name lies under the `prefix` of a registered Vocabulary (`VocabularyDescriptor.prefix`, SE-1) and has no registered check is a violation ("`sim.chanel`: the `sim` Vocabulary has no such section; it has sim.seed, sim.faults, sim.channel, sim.radios"). Sections outside any registered prefix stay informational, so SB-31's `vendor.thing` test still holds.
- **Cost:** a few lines in the admission path and one test; a Vocabulary can no longer keep an unchecked informational section under its own prefix (none does today: all four `sim` sections have checks, `crates/ezsdr-sim/src/lib.rs:86-91`). The same rule protects `radio.*` and `sink.*` sections.
- **Sure:** VERIFIED for SB-31 and the Mock's behaviour without the section; the end-to-end "Completed with zeros" is INFERRED (not run).

## SIM-3 — A user stage id is not namespaced, and the Vocabulary is about to add built-ins beside it

- **Question:** 3 (a closed set that will need a member).
- **When:** before the freeze. Afterwards the restriction refuses a server table that was accepted.
- **Evidence:** `crates/ezsdr-sim/src/stage.rs:230-243`: `table()` refuses only a control character, the hash `-` and a repeated id, "a built-in one included". The schema tells a built-in from a user stage by `model` alone (`schemas/sim/radios.v1.json`, `Stage.oneOf`: `const "gain_table"` against `not const "gain_table"`). Plan 36 §4.1 and §18 schedule the built-ins `fir`, `pa_table` and `dc_notch` (S3, not landed).
- **Scenario:** a lab registers its own `fir` or `dc_notch` in v4.0 and records Runs with `{"model": "fir", "hash": "…", …}`. v4.1 adds the built-in `fir`: the lab's server no longer starts ("two stage implementations are registered as fir"), and its recorded environments now mean another model, or are refused for carrying a `hash` a built-in does not take.
- **Smallest change:** `table()` refuses an extra id without a dot ("a stage id of your own needs a namespace, such as `lab.fir`; ids without a dot are the Vocabulary's"), and the schema's second arm takes `"pattern": "\\."` instead of `not const gain_table`. The examples already follow it (`lab.cubic`, `lab.iq_mixer`). This is the project's own tier rule (Extensions are namespaced, AGENTS §3).
- **Cost:** about five lines and one test; nothing existing breaks.
- **Sure:** VERIFIED.

## SIM-4 — `loop_delay_samples` and `tx_delay_samples` are one thing with two names

- **Question:** 4 (two ways to say one thing) and 1.
- **When:** before the freeze (removing a key later is a `sim` major; keeping both forever is the cost).
- **Evidence:** `crates/ezsdr-mock-radio/src/lib.rs:3597`: `channel.loop_delay_samples.as_ref().or(channel.tx_delay_samples.as_ref())`, then one `apply_delay`. MR-44: "a transmit channel uses `loop_delay_samples`, else `tx_delay_samples`". The reader refuses both on one channel (`crates/ezsdr-sim/src/radios.rs:440`) but accepts `loop_delay_samples` on a transmit channel together with `rx_delay_samples` on the receive channel it loops into, which counts the receive part twice with no message. The `delays` Manifest row does not say which key was read.
- **Scenario:** a researcher reads "loop" as "the whole loop, so the receive side is handled", adds a measured `rx_delay_samples` too, and the loopback's first sample is late by the receive delay. Or two people exchange profiles and argue over which key is right; the Mock treats them alike.
- **Smallest change:** keep one key. I would keep `tx_delay_samples` (it says what the Mock does) and let the measuring tool's documentation say that a loopback measures only the sum, which it writes there. Otherwise keep `loop_delay_samples` and refuse it beside any `rx_delay_samples` of the same radio.
- **Cost:** one schema key, one refusal and a handful of test fixtures (`s1a_d*`). KL-16 names the key.
- **Sure:** VERIFIED.

## SIM-5 — The stage `hash` is not a hash, is required, and its Rust shapes cannot grow

- **Question:** 3 (names that mislead, required fields, shapes that cannot grow additively).
- **When:** before the freeze: `hash` is a required schema key; the Rust items are public API of a Vocabulary crate that stage authors compile against.
- **Evidence:**
  - `stage.rs:215-222`: `StageImpl.hash` is "the author's version label"; KL-18 (c) says so too; the examples write `"hash": "lab.cubic 1"`. The schema requires it on every user stage and front end (`radios.v1.json`, `"required": ["model", "hash"]`).
  - `stage.rs:88-98`: `pub enum Why { Burst, Start, Overrun, Gap }` has no `#[non_exhaustive]`, while `Begin`, `Place`, `StageContext`, `Make`, `Kind`, `Tone` and `FrontEndContext` have it. `StageImpl` (`stage.rs:214`) has public fields and no `#[non_exhaustive]` either, and every author builds it with a struct literal.
- **Scenario:** (a) a user reads `hash`, expects the server to compute and compare a content hash, and trusts a reproduction that only compared a label the author forgot to bump. (b) A timed retune during a stream (note 38) needs a fifth reason for `begin`, say `Why::Tune`; adding it breaks every stage that matches `Why` exhaustively. (c) Adding a field to `StageImpl` (a description for `--list-stages`, a parameter schema) breaks every author's literal.
- **Smallest change:** rename the key and the field to `version` (the refusal texts already call it the author's label); add `#[non_exhaustive]` to `Why`, and to `StageImpl` together with a `StageImpl::new(id, version, make)`. Whether `version` should be optional (absent = whatever this server has, with the id and label written to a Mock Manifest row) is an owner question on refusal appearance; I would leave it required.
- **Cost:** a rename across `radios.rs`, `stage.rs`, the server's listing, `lab.rs` and the tests; the schema regenerates. No behaviour changes.
- **Sure:** VERIFIED.

## SIM-6 — Spec 11 makes the order of an `f64` sum normative, which forecloses the one speed upgrade KL-19 names

- **Question:** 3 (promises nobody can keep) and 2 (C2, C11).
- **When:** before the freeze: it decides what a `sim` minor may change.
- **Evidence:** CH-4: "The sum is taken in `f64`, in document order" (pinned by `ch_04_c`, whose inputs are chosen so another order gives 0.0 instead of 1.0). CH-15: "in point then component order". C2: "CH-4 and CH-5 are normative, so a change of the model is a new `sim` version". C11's upgrade path: "block-wise evaluation is the upgrade". KL-19: a band-limited path costs 6 to 14 µs a received sample at 1 MS/s, that is 6 to 14 times slower than real time, and the kernel is three days old. CH-11 already limits bit identity to "one build of the program on one platform".
- **Scenario:** after v4.0 the kernel is vectorised or evaluated per block to get back to real time. The sums differ in the last bits. By C2's wording that is a new model, so a `sim` major, for a change no experiment can see; or the rule is quietly ignored and C2 stops meaning anything.
- **Smallest change:** one sentence in C2 / CH-11 separating the two: "the `sim` version names the formulas (gate, rotation, kernel shape and constants, noise law); the order of floating-point operations is the build's, and a `sim` patch may change last bits. A Manifest reproduces bit for bit only on the build that made it (KL-28)." Keep `ch_04_c` as a regression test of today's build, not as a version promise.
- **Cost:** none in code. It gives up nothing CH-11 and KL-28 have not already given up.
- **Sure:** VERIFIED for the texts; that a faster kernel changes bits is INFERRED (it reorders sums).

## SIM-7 — Channel noise is drawn per evaluation although a counter-based draw now exists in the same crate

- **Question:** 2 (a decision made from an incomplete list).
- **When:** before the freeze, or never: it changes every noisy sample, which C2 makes a `sim` major later.
- **Evidence:** `crates/ezsdr-sim/src/channel.rs:599-606`: one sequential `SimRng` per `(rx, channel)`, advanced on each `field` call. CH-5's ceiling and KL-18 (a): a sample lost in an overflow's gap shifts every later draw. CH-11 had to add: "the field as a whole is the same only when each channel's samples are asked in that order." Decisions C6 and C7 list SNR, per-path noise, sum of uniforms, ziggurat and `rand_distr`; none is "a function of the sample's instant". That option did not exist until 2026-12-21, when `draw(key, n)` was added for front ends for exactly this reason (`frontend.rs:31-35`; plan 36 §8.10 rejects a sequential `SimRng` there "because the order of calls is not monotonic").
- **Scenario:** a researcher compares a Run with an injected `rx_overflow` against the same Run without it, to see what the gap does to the decoder. After the gap the two Runs have different noise on every sample, so the comparison measures noise, not the gap. The same happens between a host receive and a receive Replay of the same seed if their evaluation counts ever differ.
- **Smallest change:** key the pair by the sample, not by the call: `gaussian_pair` from `draw(key, 2n)` and `draw(key, 2n + 1)`, where `n` is derived from the receive sample (the Mock passes the segment origin tick and the sample index, or the Medium mixes the reduced `at` into the key). Roughly 20 lines; CH-5's ceiling, KL-18 (a) and CH-11's ordering sentence go away.
- **Cost:** every recorded noisy sample changes once (the model already changed on 12-20, KL-28); one extra argument or a `gcd` per noisy sample; `ch_05_*` and `v58_03_*` expectations regenerate. If the owner judges the ceiling harmless, the alternative is to add the rejected option to C6 so the choice is on record.
- **Sure:** VERIFIED for the code and the texts; the size of the fix is INFERRED.

## SIM-8 — How well a path is band-limited is set by an incidental quantity, and only a Manifest row says so

- **Question:** 4 (wrong result without an error).
- **When:** can follow (a warning or a counter is additive). Deciding to drop the `Shrunk` form would be a model change and would have to come before.
- **Evidence:** CH-15: budget `B_p = min D_c·T_c + τ_p + D_rx·T_r`, full half-width `H_p = 16 · max(T_c, T_r)`, window `min(H_p, B_p)`, and a hold below one transmit sample. The Mock always declares grids (`lib.rs:3611-3616`), so the form is decided by the applied path delays and the coupling's `delay_ns`. The only trace is the `ezsdr.radio.mock.windows` row (`kernel: full | shrunk | zoh`, MR-27).
- **Scenario (computed from the rule, not run):** an `x3xx` Mock transmits at 10 MS/s and receives at 1 MS/s through a coupling with `delay_ns: 0`. Budget = 45 transmit samples = 4.5 µs; full half-width = 16 receive samples = 16 µs. The kernel is shrunk to 4.5 receive periods, so the decimation aliases far more than the X310's DDC would, and the Run completes normally. On `ideal` (path delay 0) the same environment holds with no band limit at all, so a tone outside the receiver's band folds in. Adding `delay_ns: 12000` silently makes both exact.
- **Smallest change:** count it where a Python user looks: `stats.paths_shrunk` and `stats.paths_zoh` beside `impairment_outside`, and one line in KL-17 with the remedy ("give the coupling at least 16 periods of the slower side as `delay_ns`"). A `PrepareReport` warning is not possible: the windows are known only after every radio has armed.
- **Cost:** two counters and a KL sentence.
- **Sure:** INFERRED (arithmetic from CH-15 and MR-3's 45 samples; I did not run it).

## SIM-9 — `sim.seed` takes the whole `u64`, which a JSON reader in a browser cannot carry

- **Question:** 3 (a frontend that replays a recorded Session).
- **When:** before the freeze: narrowing a range later refuses accepted documents (plan 36 §4.4 states the same rule for its own ranges and starts narrow).
- **Evidence:** SE-2: "a JSON integer in `0 ..= 2^64 − 1`"; `crates/ezsdr-sim/src/lib.rs:113` (`as_u64`); `schemas/sim/seed.v1.json` (`format: uint64`). The Manifest records the environment as parsed (SB-27).
- **Scenario:** a script seeds with `random.getrandbits(64)`. A web frontend loads the Manifest with `JSON.parse`, shows it and resubmits it: the seed has lost its low bits (above 2^53), `validate` passes, and the "replay" is another Run with no error.
- **Smallest change:** SE-2's range becomes `0 ..= 2^53` (the I-JSON range), with the refusal saying so. `at_ns` and `delay_ns` allow 2^62 too, but nobody writes 104 days in nanoseconds, so I would leave them.
- **Cost:** one comparison, one test row (`se_02_seed_reader` expects `u64::MAX` accepted). Seeds above 2^53 in existing fixtures, if any, change.
- **Sure:** VERIFIED for the range; the frontend's behaviour is that of IEEE doubles.

## SIM-10 — `DeviceModel` (MR-24, decision M10) is a public type guarding an arm the code itself marks unreachable

- **Question:** 1.
- **When:** before the freeze is cheapest (a public type of a Module crate); it can follow.
- **Evidence:** `crates/ezsdr-mock-radio/src/device.rs` (39 lines, `pub use` at `lib.rs:43`). The Mock builds every transmit header itself, feeds the Kernel's `BurstTracker` first and the device model second (`lib.rs:3118-3150`); both refusal arms carry "CH-9, INFERRED: a reserved sequence never reaches a refusal" and a `debug_assert`. M10 keeps it public so that "the #15 bypass case" can be tested; the only user outside `lib.rs` is `tests/mock_radio.rs`.
- **What a user loses:** nothing; no Run can reach `TIME_ERROR { unclosed_burst }` on the Mock through its Actions.
- **Smallest change:** make `DeviceModel` crate-private now (so it can be deleted later without a version), or delete it with MR-24 and its test.
- **Cost:** one test moves or goes.
- **Sure:** VERIFIED that it is public and second in line; "unreachable" is the code's own INFERRED mark, which I did not disprove.

## SIM-11 — The planned device clock (`reference_ppm`, S4) assumes sample periods of whole root ticks, which only the 200 MHz family has

- **Question:** 2 (premise) and 3 (N310, X410, B210).
- **When:** can follow; it is a note for the S4 brief, and nothing landed depends on it.
- **Evidence:** plan 36 §4.4: "`reference_ppm` needs samples on whole root ticks; this radio is ideal (use profile x3xx)", justified by "x3xx は 200 MHz/N で常に整数". Decision S5 / Y11 fixes the virtual root at 1 GHz, and S6 locks it to `host.monotonic` tick for tick, so the root rate cannot move.
- **Scenario:** a Mock profile for an N310 (122.88 MHz), an X410 (245.76 or 250 MHz) or a B210 (30.72 MHz) has periods such as `15625·N/3840` ns. Everything landed handles that exactly (CH-3, CH-8's 2^30 bound, MR-7 step 6). The S4 design as written would refuse `reference_ppm` on every one of them, so the feature would exist for one radio family.
- **Smallest change:** none now. When S4 is briefed, state the condition as a property of the arithmetic to be removed, not of the profile, or accept and write down that drift is `x3xx` only.
- **Sure:** INFERRED from the plan's text; S4's code does not exist.

---

## Decision tables: what I checked and how it came out

| Decision | Verdict |
|---|---|
| S1 / Y9 faults as a document | Sound. The entry can gain an optional `stream` or `device` later; the default "lowest-numbered running receive stream" (MR-21, `lib.rs:1273-1282`) then stays as the default, which is acceptable. A fault that meets no stream is recorded `applied: false`, so it is visible. |
| S2 seed in the environment | Sound, apart from SIM-9. |
| S3, S4 SplitMix64 and named streams | Sound. All streams walk one additive orbit from `seed ^ fnv(name)`; two streams overlap only if their start states differ by a small multiple of the increment, probability about draws / 2^64. Streams are named partly by the selector `id` (`<device>/lo`, `<device>/rx/s<k>`) and partly by the fragment (`sim.channel/<rx>/<c>`, `sim.stage/<radio>/…`); harmless because `validate` refuses two instances with one path (SB-3), but it is two names for one radio. |
| S5, S6 / Y11 1 GHz root, lockstep | Sound for every master clock I tried by hand (200, 122.88, 245.76, 250, 30.72 MHz): periods are exact rationals with small denominators. See SIM-11 for the one planned feature that assumes more. |
| S7 advance inside `next_wakeup` | Sound; `sim-engine/src/lib.rs` is 193 lines and matches SE-9 … SE-13. |
| C1 shared `Medium` | Sound for one process. |
| C2 who versions the model | See SIM-1 and SIM-6. |
| C3, C4 (re-decided 12-21) | The rejected list is complete as far as I can see; the consequence is SIM-8. |
| C6, C7 noise | See SIM-7. |
| C8 finality, C9, C10, C5 | Sound. |
| C11 one evaluation per sample | See SIM-6. |
| M1 … M15 | M2 and M13 still say "Phase 8 measures"; that has happened (KL-16), wording only. M10: SIM-10. M8 / Y7 (a test pattern when there is no channel): the premise "then no Phase 2 test has data" is gone, but an rx-only pattern is still useful to a Processor author; the real hazard is SIM-2. Others sound. |

## Futures tested against the shapes

- **B210, N310, X410:** a new profile is a new name in `binding.profile` and a new arm in `ProfileKind` (`profile.rs:18-25`); nothing in `schemas/sim` names a device. Additive.
- **An unknown radio driven from probed ranges:** on the Mock this is a third profile that reads ranges; `ideal` already shows a profile with no device behind it. Additive.
- **Cancelling one receive segment by its tag:** nothing in my area fixes the shape; the Mock already keeps segments by `sequence` (MR-27).
- **Frequency change at a set time during a stream:** the Medium is ready (a `Radiated` carries its own frequency per sample, CH-8; the gate and rotation are per component, CH-4; the Mock keeps gain, frequency and phase as timelines, MR-33). The one shape that is not ready is `Why` (SIM-5). A transmit stage runs at booking with the booking's values, so it cannot follow a retune inside a burst (plan 36 §16 accepts this).
- **A Processor on a GPU:** the Mock publishes host blocks only; nothing in `sim` constrains it.
- **A frontend that replays a recorded Session:** SIM-9; and KL-28 (a user stage reproduces only on the same server binary), which is stated.

## Looked at and found sound

- `crates/ezsdr-sim/src/lib.rs` (readers, checks, `SimRng`) against SE-1 … SE-7.
- `crates/ezsdr-sim-engine/src/lib.rs` against SE-8 … SE-13, including the callback dropped outside the lock and the cap.
- `Medium::join`, `release`, `horizon`, `missing`, `field`'s top level and `window_of` (`channel.rs:385-665`) against CH-6, CH-7, CH-12, CH-15.
- The Mock's `prepare` (`lib.rs:3431-3660`): order of the `sim.radios` checks before `medium.join`, LO phase draws, delay resolution, the channel-mode refusals; each refusal I read names the section path and what to change.
- The fault path (`lib.rs:1270-1370`, `3225-3262`) against MR-20 … MR-22 and SE-4.
- Two Mocks in one Run are exactly time- and frequency-locked with no way to say otherwise; this is looser than two USRPs without a shared reference, but it is known (KL-16, plan 36 S4) and its fix is additive with default 0.

## Not read

- Most of spec 09's 200 kB: MR-15 … MR-19, MR-23, MR-25, MR-26, MR-28 … MR-30, MR-32 in full, MR-42, MR-43 and MR-46 beyond their first sentences; the step algorithm (§4); the test tables.
- Most of `crates/ezsdr-mock-radio/src/lib.rs` (4 299 lines): transmit booking, switches, Replay, Stop, the step loop; `rx_replay.rs`, `time.rs`; `channel.rs` of the Mock beyond its outline.
- The kernel arithmetic of `crates/ezsdr-sim/src/channel.rs:730-1310` (sums, rings, `Band`), the `gain_table` lookup in `radios.rs`, and `stage::check`'s front-end half.
- Every test file (about 30 000 lines); I did not check that a named test asserts what its rule says.
- `plan/phase2` and `plan/phase3` beyond their decision tables; `plan/maintenance/36-*` beyond §1, §3 … §5, §8.10 … §8.11, §15 … §19; the reviews and dispositions of plan 36; `plan/phase4/00-overview.md` §3.
- The server's side of the stage table and the Python client, except where cited.
- Nothing was built or run; every behaviour claim marked VERIFIED is from reading.

## The three to do first

1. **SIM-2** — refuse an unknown section under a registered Vocabulary prefix. It is the only finding where a beginner gets a wrong result with no trace, and the only one that cannot be added after the freeze at all.
2. **SIM-1** — mark `sim.radios`, `Stage` and `FrontEnd` provisional in v4.0. One sentence removes the freeze risk from the youngest and largest part of the area, and makes SIM-4, SIM-5 and SIM-7 less urgent.
3. **SIM-3** (with **SIM-4** in the same edit) — namespace user stage ids and keep one transmit delay key. Both are a few lines now and a `sim` major later.
