# Note 55 step A (#138) — briefs (orchestrator, 2026-12-11 to 12-12)

Step A was not risky (AGENTS §9 step 1): no test plan, no plan review, no self-review round; sub-step reviews by Opus and Neon, the code review by GPT-6.3 Astra (the owner's trial in place of Sol). Design: [../55-provider-memory-bounds.md](../55-provider-memory-bounds.md). The A3 brief and the A4 brief follow the A1–A2 brief.


Design: `plan/phase8/55-provider-memory-bounds.md` (read §1–§4, §6, §11 and §12 first; §2 and §11 hold the owner's decisions). Tree: the main checkout `~/local_work/Ez-SDRv4`, branch `work/n55` (from 22328f08). Another lane works in `~/local_work/Ez-SDRv4-mem144` on MockRadio and `ezsdr-sim`: **do not touch `crates/ezsdr-mock-radio/` or `crates/ezsdr-sim/`** in this step (A3, MockRadio, comes after that lane lands). You are the implementer (AGENTS §9): no commit, no push, no mutation runs (the orchestrator runs rows through `remote_mutate.py`); `cargo fmt --all` before you report; build output stays outside the tree (the checkout's `.cargo/config.toml` already points it there; heavy runs may use `plan/maintenance/tools/remote/rdev.py`).

## Risk
Not risky (AGENTS §9 step 1: it changes what is recorded, not a queue, deadline, identity, lifecycle, FFI ownership or the fake/hardware boundary). No test plan, no Sol plan review. Your self-review round (step 5) is waived for this step; the orchestrator runs the sub-step reviews (Opus and Neon).

## A1 — move the bound to `ezsdr-radio` (no behaviour change)
- Move `Bounded`, `RowKey`, `KIND_CAP`/`other`, the key functions and their unit tests from `crates/ezsdr-radio-uhd/src/provider/core/records.rs` (lines ~10-123) and the `record_rows_per_kind` selector parse (`crates/ezsdr-radio-uhd/src/provider/mod.rs:243-251`) into a module of `ezsdr-radio` (e.g. `ezsdr_radio::records`), and use them from the UHD Module. Same names where sensible; same behaviour, same tests passing.
- UR-30's spec text and the tests it names stay true after A1.

## A2 — the UHD Module under RM-42 (decisions 1, 2, 8 and the orchestrator's §11 items)
1. **No exemption.** Remove `RowKey::Exempt` and every use: `TIMING_EXEMPT` (the five `timing` kinds), the booked `BurstAck`, the burst records, `applied`, `switches`, and the `exempt` rows in `records.rs:266,273`. Every row list the Module keeps (`applied`, `async`, `bursts`, `rejected`, `replay`, `switches`, `timing`) keeps the first N rows of each kind and counts the rest in `record_bound.omitted`.
2. **Kinds.** A `bursts` row's kind is its transmit stream `s<k>`; a booked `BurstAck` is `BurstAck:s<k>`; an intermediate part is `resumed_part:s<k>`. These per-stream kinds are fixed by the layout and do not count against the 64-kind cap (`other`). Other kinds as today.
3. **Outcomes stay exact.** Exact counters in `stats` for what decision 2 newly bounds: switches by outcome (`tx_switches_applied`, `tx_switches_cancelled`, `tx_switches_uncertain`) and Stops applied (`tx_stops_applied`, `rx_stops` or what the five former `timing` exemptions record — name them consistently with existing `stats` keys and say so). Each is counted where the outcome is decided, never derived from kept rows. `stats.tx_bursts`, `tx_resumes` etc. stay exact.
4. **Settled switches drained (note 55 §12 R-3).** `Bookings.settled` is drained when a switch settles (or at each receipt, as MockRadio does at `crates/ezsdr-mock-radio/src/lib.rs:2228`), not only at `write_sections` (`crates/ezsdr-radio-uhd/src/provider/core.rs:1287-1292`); the outcome counters are updated there. A switch row written `pending` at receipt (`control.rs` ~700-710) and settled later by `staging::write_settled` must settle correctly whether its row was kept or omitted (an omitted row's outcome is only counted).
5. Do not change the `replay` rows' existing bound; they follow the same `Bounded` now.

## Sequences to pin (tests in `crates/ezsdr-radio` for the pure bound, in `crates/ezsdr-radio-uhd` on the FakeDevice for the wiring)
- N = 2, three bursts on stream 0 and one on stream 1: `bursts` keeps s0's first two and s1's one; `record_bound.omitted.bursts.s0 == 1`; `stats.tx_bursts == 4`.
- 70 transmit streams' worth of per-stream kinds do not spill into `other` (pure test of the cap rule), while 65 other kinds still do.
- N = 1, two switches, the second's row omitted: both outcomes counted exactly in `stats`; the kept row settles to its outcome; nothing panics when the omitted one settles.
- N = 1 and two Stops: the second `tx_stop_applied` row omitted and counted; `tx_stops_applied == 2`.
- A booked burst's `BurstAck` past N is omitted and counted under `BurstAck:s<k>`.
- `Bookings.settled` is empty after a switch settles mid-Run (before `write_sections`).

## Tests that change (note 55 §6, verify each)
`ur_30_a_clean_run_with_more_than_n_booked_bursts_keeps_every_booked_row`, `key_async_by_code_with_booked_acks_exempt`, `bound_an_exempt_key_is_never_bounded`, `key_timing_by_what_and_the_five_exempt_names`, `ur_30_a_stop_per_action_is_never_bounded_past_n` invert or go; re-check the `mt3d_…_closing_record_…` pair, `mt3d_a_booked_bursts_ack_is_kept_and…` and `ur_30_a_repeat_the_device_drops_late_every_time_keeps_its_first_and_closing_records`. Bench helpers in `crates/ezsdr-radio-uhd/tests/common/` (`mod.rs:761-787`, `replay_run.rs`) read sections and panic on omission: check that every bench and rehearsal that expects more than N rows of one kind sets N (report a table: helper/test, max rows of one kind it reads, N it sets). Hardware tests computing expectations from these rows: list them (AGENTS §9 "Hardware tests").

## Spec text (in the diff)
`design/18-uhd-radio.md` UR-30 (the bound's paragraph: no exemption list; per-stream kinds; the new `stats` counters) and UR-5's `record_rows_per_kind` row citing the shared bound; `design/07-radio-model.md` gains RM-42 (§3's draft, as decided: no exemptions; N the binding's `record_rows_per_kind`, default 1000, at most 100 000; per-stream kinds outside the 64-kind cap; `ezsdr_radio` holds it) with a Changes row; SC-28 and RS-44c as note 55 §6 says. Keep DA-1 format (AGENTS §2); `PYTHONDONTWRITEBYTECODE=1 python3 plan/maintenance/tools/rules.py --base 22328f08` must pass. MockRadio's spec (09) and KL text are A3/A4, not now.

## Mutation rows
Add rows (ids `N55A-*`) in `plan/maintenance/tools/mutations.json` for: the bound's keep/count comparison, the per-stream kind, the cap exception for stream kinds, each new outcome counter, the settled drain. Retarget or delete UR-30 rows the change makes obsolete (AGENTS §9 maintainability 4–5). Token anchors, smallest unique text.

## Report
`~/.cache/ezsdr-fixes/2026-12-11-mem/report-A12.md`: what changed per sub-step (A1 and A2 separately, so the orchestrator can commit them as two sub-steps — if practical, finish A1, report briefly, and wait; otherwise keep the two diffs separable), the tests added/changed with what each observes, the bench-helper table, the mutation rows, the spec changes, and anything you could not do. Run `cargo test -p ezsdr-radio -p ezsdr-radio-uhd` (and `--features uhd --lib` through rdev if feasible) and `cargo clippy` for the touched crates before reporting; report the counts.

## A3

Tree: the main checkout `~/local_work/Ez-SDRv4`, branch `work/n55`, now rebased onto main c2c8a197 (#144 landed: MockRadio channel-mode retire and fold; mutations.json holds I144-* and N55A-* rows). Design: note 55 §11 ("Outcomes stay exact", "Kinds", "Tests", A3 in the staging) and §12 (MockRadio rows). Same rules as A1/A2: no commit, push or mutation runs; `cargo fmt --all`; build output outside the tree. Not risky; no self-review round (Opus + Neon review the diff).

## What
1. **Every MockRadio Manifest row list goes through `ezsdr_radio::records::Bounded`** with the binding's `record_rows_per_kind` (the same selector key, parse and refusal text through `rows_per_kind`, rule `MR-…`/RM-42 as the spec names it): `bursts` (kind `s<k>` via `RowKey::stream`), `rejected`, `switches`, `segments`, `applied`/`timing`-like lists if the Mock has them, every list in the Mock's Manifest sections. No exemption. Per-stream kinds sit outside the 64-kind cap. Watch Neon's A2 note N2: a plain kind and a stream kind must not share a name.
2. **`record_bound` section** in the Mock's Manifest beside its rows, the same shape as UHD's (`rows_per_kind` effective value, `omitted` per section and kind).
3. **Counters from events, never from kept rows**: MockRadio's `stats.tx_blocks` (today derived from `bursts`, `lib.rs` ~1039-1079 before #144; find it) is counted where the block is emitted; switch outcomes and Stops applied as in A2 with the same `stats` key names. A roll-back (a loss inside a Stop's tail rolling records back, `settle_records_to`) restores the counters with the rows. Initial value of new counters: as UHD now (absent until counted) — an owner decision may change both Providers to 0 later; keep it one line to change.
4. **Settled switches** drained as UHD does (no list of settled outcomes growing for the Run).

## Sequences to pin (FakeDevice not involved; MockRadio unit/integration tests and the parity test)
- N = 2, three bursts on stream 0 and one on stream 1: `bursts` keeps s0's first two and s1's one; `record_bound.omitted.bursts.s0 == 1`; `stats.tx_bursts == 4`; `stats.tx_blocks` equal to the same Run at N = 1000.
- N = 1, two switches, the second's row omitted: both outcomes counted; the kept row settles; nothing panics.
- A pending → settled → rolled-back record sequence (a loss inside a Stop's tail) at N = 1: rows and counters roll back together and stay equal to a Run without the omission where the kept rows overlap.
- Parity (`crates/ezsdr-acceptance/tests/parity.rs`): MockRadio's section readers get the omission guard UHD's helper has (`crates/ezsdr-radio-uhd/tests/common/mod.rs` `section`); the existing parity cases still pass at the default N.
- 70 transmit streams' kinds do not spill into `other` on the Mock either (or say why the pure test in `ezsdr-radio` already covers it and the Mock only wires it).

## Spec text
design/09 (MockRadio): the Mock's records follow RM-42 (cite, do not restate); its `record_bound` section; the selector key. SC-28 / the Manifest sections spec as note 55 §6 says for the Mock. DA-1 format; `rules.py --base c2c8a197` (with `--renames` if tests are renamed) at 0 problems.

## Rows
`N55A-17…` (continue; never reuse an id): the Mock's bound wiring per list, the per-stream key, the counter at the event, the roll-back of counters, the `record_bound` section. Retarget rows #144 or this change moves.

## Report
`~/.cache/ezsdr-fixes/2026-12-11-mem/report-A3.md`: changes, tests and what each observes, rows, spec text, the test counts of `cargo test -p ezsdr-radio -p ezsdr-mock-radio -p ezsdr-acceptance -p ezsdr-server`, clippy, rules, anything not done.

## A4

Tree: main checkout, branch `work/n55` (A1 dbf3294a, A2 021a6733, A3 2369c849, on main c2c8a197). Design: note 55 §6 (lines ~130-140, the text table), §11 decision 8, §12 (the SampleClock registry Ceiling). Same rules: no commit, push or mutation runs; `cargo fmt --all`; Python with `PYTHONDONTWRITEBYTECODE=1`, the venv `~/.cache/ezsdr-venv`, `EZSDR_SERVER` at the server built from this tree (AGENTS §7). Not risky; no self-review round.

## What
1. **Python warning (decision 8):** `Session.close()` and `ezsdr.run`'s result warn once (Python `warnings.warn`, one category, a message naming the radio, the sections and kinds left out, and the key to raise: `record_rows_per_kind` in the radio binding's selector) when any radio Provider's `record_bound.omitted` is not empty, or the Kernel's event `omitted` is not empty (name the Kernel's knob for that, as RS-34a says). One warning per close, not per row. Python 3.9-compatible. Tests in `python/tests` (a Run past N warns once with that text; a Run within N does not; both Providers' section names).
2. **User-facing text:** RM-37 and EA-16's `switch` text and the `session.py` docstring say that past N only the outcome counts remain (`stats.tx_switches_*`). Find every user-facing sentence that promises every switch/burst/stop row is kept (grep `design/`, `python/`, `KNOWN_LIMITATIONS.md`) and correct it.
3. **KL-46:** covers both Providers (MockRadio's `ezsdr.radio.mock.record_bound` too), per-stream `bursts`, no exemption list (decision 2), the exact counters in `stats` as the workaround for counts; evidence tests renamed in A2/A3.
4. **KL-57:** its records sentence (#138 half): the radio's rows are bounded by RM-42; Reactor Runs past N keep counts, not rows. Leave the RM-41 / booked-bytes half and its workaround line for step B (say so in the report).
5. **SampleClock registry Ceiling (§12):** one KL line (a new entry or a line in the closest existing entry; say which and why) — the Kernel keeps one domain per receive segment for the Manifest's time references; it grows with receive restarts and is not bounded.
6. **Rows:** a row for the warning condition (Python rows follow the existing Python row form in mutations.json), N55A ids continue after 40.

## Report
`report-A4.md` in the same directory: changes, tests and what each observes, rows, the text changes with paths, the Python suite counts (3.14 venv; 3.9 container if quick, command in handoff §5), `cargo test` for anything Rust touched, rules.py --base c2c8a197 at 0.
Owner decision still pending (do not change): whether new `stats` counters start at 0.
