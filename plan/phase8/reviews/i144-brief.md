# #144 — brief (orchestrator, 2026-12-11)

Issue: https://github.com/k3komatsu/Ez-SDRv4/issues/144 (`gh issue view 144 -R k3komatsu/Ez-SDRv4`).
Worktree: `~/local_work/Ez-SDRv4-mem144`, branch `work/144` (from main 33d6ae4b). Work only there. Never in `~/local_work/Ez-SDRv4` (another review is reading it).

## Goal
In channel mode (a SimulationChannel medium, spec 11), MockRadio keeps every admitted transmit burst's samples in `TxPlan.segments` for the whole Run (`crates/ezsdr-mock-radio/src/lib.rs` ~2155-2161 inserts; `cut_segments` ~1025-1035 is the only removal). The medium's `field` (`crates/ezsdr-sim/src/channel.rs` ~273-305) calls `Transmitter::radiated` once per received sample per path, and `TxShared::radiated` (`crates/ezsdr-mock-radio/src/channel.rs` ~84-115) scans every segment in reverse. Memory and per-sample time both grow with everything transmitted so far.

Fix: a segment is dropped once no receiver can read it any more, so memory and the scan are bounded by what is still in reach. **What any receiver receives must not change, sample for sample** (same seed → same bytes), in every case below.

## Constraints
- AGENTS.md §3, §7 (build output outside the tree; this worktree builds into `~/.cache/cargo-target/Ez-SDRv4-mem144` via its `.cargo/config.toml`; heavy builds may go through `plan/maintenance/tools/remote/rdev.py`), §9 (you are the implementer: no commit, no push, no mutation rows run by you).
- The horizon (the earliest instant any receiver can still ask `radiated` about) is derived from what the medium and the radios know in virtual time. A guessed margin or a wall clock is a defect unless the plan proves the bound from the code and spec. Determinism (CH-9: one logical thread, virtual-time order) must hold: when a segment is dropped may depend only on virtual time and the Run's documents.
- Both places are candidates for knowing the horizon: the Medium (it sees every receiver's `field` calls, in sample order per receiver and channel, CH-4/CH-5/CH-9) or MockRadio (its own virtual time, path delays and coupling delays). A receiver on another MockRadio joined to the same medium may hear this radio (spec 11 CH-6, CH-4: any tx × rx). Choose with evidence in the plan; a change to spec 11's `Transmitter`/`Medium` contract is allowed if it is the simpler correct one, and its `design/11-simulation-channel.md` and `design/09-mock-radio.md` text is part of the diff.
- Other code that looks a segment up by key after insertion (`lib.rs` ~1088, ~1116, ~1232, and the `cut_segments` path ~1376) must stay correct when the segment is gone (no panic, same records).
- Not in scope: the radio's Manifest `segments` rows (a separate bound, note 55 / #138), MockRadio outside channel mode, the UHD Module.

## Risk
**Risky** (AGENTS §9 step 1: it changes a lifecycle, the lifetime of transmitted samples that the medium reads). So: **write the test plan first, no production code**, and stop. Sol reviews the plan before code.

## Sequences that matter (each with its expected result; VERIFIED = read in code/spec by the orchestrator, INFERRED = not yet checked)
1. Many short finite bursts over a long Run, one radio looping back to itself: the number of kept segments stays bounded by those still in reach; the receiver's capture is identical to the same Run on main (a golden hash taken from main before the change).
2. A coupling delay longer than a receive block (and a nonzero `path_delay_samples` on both sides): a burst whose end has passed in device time but is still within delay of a future read is still heard, sample for sample.
3. A repeat segment (`repeat: true`, no natural end) is kept while it radiates; once a Stop cuts it (`end` set) and the horizon passes the cut, it goes.
4. A Stop that cuts bookings after some segments were dropped: `cut_segments` and the records behave as before.
5. A receive stream started later (a timed start in the future, or a restart after a stop) reads from its own start: segments wholly before that instant are not needed by it, but are by any other receiver still behind.
6. Two MockRadios on one medium, B's receiver hearing A's transmitter, B stepping behind or ahead of A in virtual time (CH-9 order): A never drops what B can still read. INFERRED: whether one radio can be behind another in virtual time when `field` is called; find out from the engine (crates/ezsdr-sim-engine) and say.
7. Different rates / clock domains for transmit and receive streams (`origin`, `ratio` on the segment; RootInstant arithmetic): the horizon comparison is in one domain and rounds the safe way.
8. A device loss (MR-20) and a switch between repeats (RM-37) that touch segments after admission (`lib.rs` ~1088, ~1116, ~1232): same records and same received signal.
9. Determinism: the same Run twice gives the same capture bytes and the same Manifest.

## Test plan format (write to `~/.cache/ezsdr-fixes/2026-12-11-i144/test-plan.md`)
First: the horizon design you propose (where it is computed, from what, the proof that no read can go below it, citing path:line; alternatives you rejected and why; spec text it changes). Then for each sequence above (and any you add): the test (name, crate, file), what it asserts, how the assertion observes the behaviour (for "segment dropped": an observable count or a test hook; for "signal unchanged": a capture hash or sample comparison against a reference made the same way without dropping), and the wrong implementation that would fail it (dropping too early, never dropping, wrong domain rounding). Then mutation rows you plan (AGENTS §7: Rust token anchors, smallest unique text; they come with the code). Keep it compact.

Report: the plan's path, your horizon choice in three lines, and open questions for the orchestrator. Do not write production code or tests yet.
