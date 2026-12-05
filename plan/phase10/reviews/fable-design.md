<!-- Fable 5.2 (claude-fable-5-2), 2026-12-05: 206k tokens, 24 tool uses, 5.9 min -->
# Phase 10 design review (AGENTS §9 step 0)

The chosen direction is workable, but four decisions are wrong or incomplete as recorded: P10-5's new GapCause, P10-3's "generated waveforms are inputs", P10-6's `graph=` at connect, and the Session + Reactor combination. Everything below is read-only work: nothing was built or run, and code line citations are from grep.

## Blocking

**B1. P10-6 with Reactors: an interactive action can fail the whole Session through NX-6.** VERIFIED from rule text; the race itself is INFERRED.
- KC-24 step 7 refuses a `TxBurst` whose stream has no un-ended SampleClock, with `ezsdr.target` (`design/06-kernel-coordinator.md:293`; `crates/ezsdr-kernel/src/coordinator/state.rs:472`).
- NX-6 turns every refusal other than `ezsdr.dispatch` or `ezsdr.run_state` into a step failure, which is `Failed { run }` (`design/14-native-executor.md:96`).
- In a Spec Run the schedule is known. In a device-paced Session the client runs concurrently with the data thread.
- Counterexample: `connect(profile, graph={detect, answer})`; a frame arrives; the client calls `tx.stop()` or sets a `cold` TX key (UC-3 ends the clock, `design/05-module-api.md:229`); `answer` pushes a `TxBurst` on the clock it read a moment earlier. Outcome: the Session ends `Failed { run }` and the user loses it, where a rejected client call would only be logged (RS-16).
- Fix before stage C: NX-6 drops and counts a refused component Action, with an event, and fails the step only on an Executor-internal error. This also removes NX-6's Ceiling that such a decision is "recorded nowhere".

**B2. P10-5: `Omitted` cannot be "one more variant".** VERIFIED.
- Causes are derived from header flags alone (SC-30, `design/02-stream-contract.md:265`), so it needs a new `BlockFlags` bit; bits 8–15 are reserved (`:65-68`).
- SC-13 requires `lost` to equal the jump on a lossless path (`:208`), so one gap cannot say "15 000 omitted and 5 000 lost".
- SC-20b unions the flags of dropped blocks into the carry (`:231`), and SC-31 has no precedence for the new qualifier (`:273`).
- Counterexample 1: the gate is closed for 20 000 samples and the input carries `RESTARTED lost=5000` in that span. The next output block is either `Omitted lost=20000`, which hides a device overflow and breaks §23, or `lost=5000` with a jump of 20 000, which is `GapFlagWithoutJump`/SC-13 violation.
- Counterexample 2: gated Processor, then a `drop_oldest` link, then the Sink (SC-21 forces drop-class). A block next to a gate-off is dropped. The carry holds OMITTED, and the gap reads "omitted" though delivered samples were lost.
- Minimal rule: OMITTED implies GAP_BEFORE and is Rx-only. A producer sets it only when the whole jump is deliberate and no input gap flag arrived inside it; otherwise it forwards the loss qualifier. SC-31 yields `Omitted` only for OMITTED alone with `lost == jump` and `link_dropped == 0`. Loss dominates and is overstated, never hidden.
- User-visible, so the owner's: EA-17c raises `CaptureGap` on any gap (`design/16-easy-api.md:176`), so every capture of a gated output takes the exception path. Decide whether an all-`Omitted` capture is "whole pieces" or still raises.
- Also user-visible: `capture(n)` on a closed gate times out, and the stale request is still served first (EA-17a, `:172`), so it blocks later requests.

**B3. P10-3: generated waveforms as `inputs` grow without bound and change what `inputs` means.** VERIFIED for the mechanism; the rates are INFERRED.
- Ingestion today is control-thread state: a `Vec` on `RunHandle`, a linear hash search, ids `input_<len>`, and SHA-256 over the bytes (`crates/ezsdr-kernel/src/coordinator/pipeline.rs:992-1003`).
- Moved to the data thread it becomes shared state, O(n) per ingest, and hashes inside the reaction path.
- Counterexample: a Reactor acknowledging 2 000 frames/s with a sequence-numbered 16 kB waveform ingests about 32 MB/s, held to the Run's end, and adds 7.2 M `Manifest.inputs` entries per hour. The process runs out of memory in minutes to hours.
- Semantically, a waveform the Run computed is not something a replay must be given. Listing it under `inputs` breaks the reading "inputs + Spec + seed reproduce the Run".
- Fix: a separate bounded store for generated waveforms. The hash goes to `BurstRecord` (keep that part), the bytes are released once the Provider has booked the burst (MA-14b: it reads at receipt), and the Manifest gets a count, not a list. The Manifest schema freezes, so decide now.

## Major

**M1. One data thread: head-of-line blocking is fatal, not just slow.** VERIFIED.
- KC-21a makes a device-paced `submit` wait until the target instance's next `recv()`, for at most 5 s, then aborts with `Failed { run }` (`design/06-kernel-coordinator.md:274`; `crates/ezsdr-kernel/src/coordinator/mod.rs:347`; `paced.rs:226`).
- Sinks and Executors share the pass (KC-46, `:439`).
- Counterexample: component A's step takes more than 5 s (a backlog, or a blocking call); the client calls `capture()`; the Sink is not stepped. Outcome: the Run aborts "KC-21a: … did not finish its Actions".
- A step that never returns also blocks the data thread's Lease check (KC-36, `:400`) and step 3's join (`paced.rs:55`). RS-8a abandons step 3 after 5 s, and `Sink::stop` sits inside that step, so the captures are probably lost (INFERRED).
- The owner was told that slowness shows as "link drops and late PONGs". The KL text must also name the abort.

**M2. P10-6 breaks EA-14's default child profile.** VERIFIED.
- The child's default profile is the parent's with `feed` removed (`design/16-easy-api.md:99`).
- That profile now places the parent's components, and MA-39 refuses "island places unknown component" (`crates/ezsdr-kernel/src/plan/islands.rs:57`).
- Counterexample: `connect(sim, graph=G)`, then `sdr.run(spec_without_G)`. Outcome: refused, where today's sweep works. Either strip the Islands in the default child profile or require an explicit one.

**M3. `graph=` is too narrow; take a Spec fragment.** VERIFIED for the shape.
- The Spec also carries `inputs`, `policies` and `extensions` (`design/03-spec-and-binding.md:66-74`).
- A Session component has no way to get a declared input (SB-20a, `:198`), and `PROCESSOR_DEADLINE_MISS` cannot be overridden because `implicit_spec` leaves the policies at their defaults (`crates/ezsdr-kernel/src/session.rs:454`).
- Alternative: `connect(profile, initial, session_spec)`, where the fragment is `{graph, inputs, policies, extensions}` under one schema, merged into RS-12's derivation and hashed. The cost is the same, and it avoids a second amendment after the freeze.
- RS-13 seems to need no change: `SetParameter` already carries `Target::Component` (`design/04-run-and-session.md:57-58`). INFERRED: no Session test drives it.

**M4. P10-4's "rate-limited events, totals and max in Manifest stats" has no home and duplicates RS-34a.** VERIFIED.
- An Executor has no Manifest section; `sections` are Providers' only (KC-45; draft O9).
- RS-34a already bounds delivery per `(source, kind)` row and counts every event (`design/04-run-and-session.md:222`).
- `EventSource` has only `Island` (`:84`). All components of an Island share one row, so component A's misses omit B's first miss.
- The payload `{component, budget, elapsed}` exceeds the 32-byte hot path (RS-32, `:216`).
- Fix: add an `EventSource::Component` variant (see must-haves), use a 16-byte payload, and add no second limiter. Drop "max", or put it in the payload.
- The default reaction `mark_artifact` (RS-28, `:207`) marks every overlapping capture. Check what Python does with marks before the KL text is written.

**M5. The component SampleClock rules are missing.** VERIFIED for the constraints.
- A SampleClock must hang off a Root, with an integer root-tick origin (TM-13a, `design/01-time-model.md:159`), and be registered before the first block (TM-13b, `:161`).
- The rules must fix three things: the output origin is the image of the input clock's origin (not the first emitted sample, or gating before the first block is hidden); a new input domain ends the output clock and starts a new one, on the data thread; after an input gap the output's `lost` is counted in output ticks on the output grid.

## Minor

- A budget measured per step measures backlog, and it excludes time spent waiting behind other components; record that in the KL.
- TM-15 still promises admission arithmetic (`design/01-time-model.md:185`); the draft does withdraw it.
- The draft's principle P1 is broken by SC-24a (no producer until link-fed TX) and by `hardware_timed`; say so in the freeze review.
- Stage D's `GapCause`, `SampleClockRecord` and `BurstRecord` changes regenerate `schemas/server/reply_frame.v1.json` (grep count 9). So D and E touch `crates/ezsdr-server` and fall under the #74 wait, contrary to the draft's table.
- The Python client must accept the new cause (its `pieces` path).

## Better alternatives

1. **`session_spec` instead of `graph=`** (M3). It makes nothing impossible.
2. **A transient store for generated waveforms instead of `inputs`** (B3). A replay cannot fetch the bytes afterwards; the hash stays.
3. **No Executor-side rate limiter** (M4). The cost is one enum variant now.
4. **Loss-dominates rule for OMITTED** (B2) instead of a per-gap omitted count. It is cheaper, but it cannot split a mixed gap.

## Pre-freeze must-haves

1. `EventSource::Component { island, component }`, with the Executor's root admitting it. This covers post-freeze component event kinds and per-component rows.
2. `Executor::step` has no Island argument (`crates/ezsdr-kernel/src/module_api.rs:1122`). Either state that the thread unit is the Executor instance, or add the argument now; per-Island threads depend on it.
3. Restrict MA-20's "consume every input at or before `until`" to stepped classes. In device-paced classes input may stay in the link and the link policy accounts for it; otherwise an asynchronous external-process Executor needs a hidden, uncounted queue. Also state that `step` must return within the host budget (M1).
4. `run.deterministic` is computed as "class is Simulation" (`crates/ezsdr-kernel/src/coordinator/ending.rs:85`). Add an Executor-declared determinism bit, or a Python Executor makes the field false.
5. A Module-facing ingest handle with its bound (B3), and a typed SampleClock owner.
6. A list in the freeze definition of refusals that may lift without a Kernel major: `cross_process` (`plan/islands.rs:36`), affinity and rt_policy, RealtimeEmulation, device-paced child Runs, and MA-22's resource-level cycle node (needed for link-fed TX to the same radio).
7. The OMITTED flag bit and the SC-10/13/20b/30/31 text (B2).
8. The PDU contract: confirm that no generic path applies SC-12 time arithmetic to non-stream blocks (`end_time()` adds `len`), and that `DropCarry.blocks` is the PDU drop count a later Sink reads.

## Staging

- Order: A, B, C, **C′**, D, E, F. C′ is new: RS-12/SB-22c with `session_spec`, the NX-6 change, and EA-14's child default at Kernel level. It is risky (identity, lifecycle) and tested through `RunHandle` only.
- D is risky for the Stream Contract, not only for clock identity. Split D1 (PDU) from D2 (clock owner and OMITTED).
- B's bench should measure a `submit` under a deliberately slow component.

## Test sequences

| # | Sequence | Expected |
|---|---|---|
| 1 | Session with Reactor; end the TX clock; Reactor pushes a burst | Run stays `Running`; the refusal is counted |
| 2 | Slow component (manual clock past 5 s); `capture` submit | Whatever M1 decides, pinned |
| 3 | Gate closed across an input `RESTARTED` | Output gap is `OverflowRestart`, not `Omitted` |
| 4 | Gated output, drop link, one block dropped | Cause is not `Omitted`; `link_dropped` is 1 |
| 5 | Gate opens at sample k on a fresh clock | First block has `GAP_BEFORE` and OMITTED, `lost = k`, `first` at the origin |
| 6 | Decimate by 2; input gap of 101 samples | Output `lost` equals the output jump; no `TimeOverlap` |
| 7 | Input clock changes under a decimator | Old output clock ended; new one registered before its first block; capture has two maps |
| 8 | 10⁴ unique generated waveforms | Store stays bounded; every `BurstRecord` carries its hash |
| 9 | `connect(session_spec)`, then a default-profile child | Admitted |
| 10 | Two components missing budgets in one Island | Each one's first miss is delivered |
| 11 | Same Spec in Simulation, twice | Identical Actions and ids (NX-9) |

Not checked: the UHD and Mock `BurstOpen` sites, Python's handling of marks, and the server's protocol frames for `connect`.

Model ID: claude-fable-5-2