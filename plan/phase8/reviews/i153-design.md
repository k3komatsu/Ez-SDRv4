# #153 design note rev 3 — UHD dispatch move never books an unrepresentable burst end (2026-12-16)

Issue: #153; owner decision 2026-12-15. Base `cb52a0d1`; rev 3 applies the two narrow plan re-checks (Opus, Neon) and the orchestrator's decisions A–E below.
**Risk: risky** (booking/queue decision and event path change; no device call changes on an accepted path). Hardware assumptions: none new — every refusal is decided before a device call, so `FakeDevice`/manual-clock unit tests suffice; hardware parity unchanged (INFERRED, not run).

## 1. Condition and refusal tick (VERIFIED)

- `Clock { domain, origin, n }` (`crates/ezsdr-radio-uhd/src/provider/core.rs:99-104`): sample `k` has root tick `T(k) = origin + k*n`; `try_instant(k)` is `i64::try_from(origin + k*n)` in `i128` (`core.rs:249-251`), `instant(k)` panics on `None` (`core.rs:254-256`); `try_at_or_after(t)` checks the sample index.
- A finite burst (`held.record_len() == Some(L)`, `tx.rs:98-102`; `None` for a repeat) at start `s` fits iff `s.checked_add(L)` is a valid `i64` **and** `try_instant(s)` and `try_instant(s+L)` are `Some` (the start check is redundant for a later start under positive `n`, kept in the shared predicate). For a repeat `len=None` only `try_instant(start)` is asked. `clock_fits(clock, start, len) -> Result<(), i128>` is the one predicate (`tx.rs`).
- **Refusal tick:** `T = origin + (start + len) * n` in `i128`, never `i64::start + len`; for a repeat `len=0` (`T(start)`). Example: `origin=0, n=1<<60, start=1, len=7` → `T=8·2^60 = 2^63 = 9223372036854775808`.
- **Why today's panic:** after `move_head` books the chain (`staging.rs:2212`), `plan_send`'s hold test, `send` (`tx.rs:710,717,778,792,969-972`) and `Core::join_by` call `instant` on the out-of-range end; the dispatch guard `try_instant(now)+lead` overflows (`tx.rs:1329`).

## 2. Gate, dispatch guard, order (decisions A, B, D)

- **Typed refusal:** `pub enum MoveRefusal { Overlap, ClockRange(i128) }` in `ezsdr-radio::staging`; `Record::move_head`/`move_start`/`move_untimed` and `TxBook::move_start`/`move_untimed` return `Result<_, MoveRefusal>` (`TxBook::move_untimed` returns `Result<i64, MoveRefusal>`). UHD passes `fits = |start, len| clock_fits(clock, start, len)`.
- **One gate order (VERIFIED lines):** `move_head` (`staging.rs:2193-2218`) is the shared rewrite of both moves; its non-head refusal (`staging.rs:2195`) runs first. `Record::move_start` runs `fits(new, len)` **before** `predicted_front`/`meets`. `Index::place` (`staging/index.rs:912-930`) runs `fits(from, len)` before the walk (`from` before `Walk::first_free`) and `fits(k, len)` on each candidate immediately after `walk.first_free(from, handed)?`, **before** `cstar`/`predicted_front`/`met`. `Bookings::place` keeps its receipt signature/callers and calls the named private gated sibling `Bookings::place_fits(..., &|_, _| Ok(()))`; `Record::move_untimed` calls `place_fits` with the gate. `predicted_front` returning `None` after the gate passed is `Overlap` (pre-existing sample-index limit kept, §8).
- **Untimed cleanup:** `TxBook::move_untimed` drops the piece on **every** `Err` (Overlap and ClockRange) under the caller's lock, as `TxBook::move_start` does; `Record::move_head` on `Err` undoes the removed head and takes the piece; the caller's `drop_piece` removes the head's region.
- **`dispatch_start` guard yields `Option<current>` (order settled):** the guard is computed first, in `i128`: `decided = decided_at(core.now(), origin, lead)`; `now_i = ceil((decided - origin)/n)`; `current_i = ceil((T(now_i) + lead - origin)/n)`; `bound_i = max(current_i, front)`; `end_tick = origin + (bound_i + len.unwrap_or(0)) * n`. The fallible forms `now = try_at_or_after(decided)`, `tick = try_instant(now)?.checked_add(lead)?`, `current = try_at_or_after(tick)?` with `try_instant(current)?` yield `Some(current)` or `None`.
  - `start_outcome` is taken when the decision sample `now` fits; otherwise its policy outcome uses the fallback `late_by = Duration(HOST_MONOTONIC, DEVICE_LEAD_NS)`; `late_policy_front_outcome` gets `current.unwrap_or(i64::MAX)` (no front past it when `current` is `None`).
  - Only the **untimed** and timed **`SendAsapAndFlag`** arms refuse a start that does not fit (`bound` is `None` or `move_*` returns `Err(ClockRange(tick))`): `drop_unless_halted` (honouring `halt_wins`/`leave_for_halt`) then one `self.refuse(&held, late_by, &clock_range_reason(tick))` for timed (`TIME_ERROR { refused }` + `COMMAND_REJECTED`) and `command_rejected` only for untimed. Overlap refusals keep their existing reason.
  - **`DropAndFlag` and `RejectAtPlan` keep their own arms** (`drop_unless_halted` + `TIME_ERROR { drop | plan_violation }` + `reject_note`) even when the start does not fit (Opus M2, Neon M1). `self.refuse` is called once in each refusing timed arm (Neon M1: no double `COMMAND_REJECTED`).
- **Receipt unchanged (adjudicated):** UHD `control.rs:804-808` and MockRadio `lib.rs:2322-2324` stay as they are; Mock has no deferred dispatch move; Replay's `floor.k` is `try_instant`-filtered (`replay/tx.rs:880-887`) and passes an always-`Ok` gate.
- **Repeats:** `move_start`/`move_untimed` callers are `tx.rs:1345,1365`, `replay/tx.rs:883`; the guard makes a held repeat's `current` fit; no repeat spec sentence, test or mutation (shared predicate still checks `len=None` start only).

## 3. Boundary abandon and device front (decision A; Neon major 2)

- **Saturate ONLY `tx.rs:1242`** (`Tx::abandon`): `clock.try_instant(close_front(cursor, CLOSE_SAMPLES, CLOSE_GAP)).unwrap_or(i64::MAX)`, as `note_sent` saturates `busy`. A burst ending at the last representable tick (`T(e)=MAX`) stays playable, and the read past the end caps `until`.
- **Do NOT saturate `tx.rs:1117` (`gap_turn`) or `tx.rs:1187` (`resume_repeat`):** when a same-domain device front's `clock.try_instant(front)` is `None`, no resume point fits (Neon M2: saturating to `MAX` could make `resume_boundary` return a sample before `device.front`, violating UR-22). `gap_turn` rejects with `UR-22: the resume point does not fit the clock; burst not resumed` and calls `self.abandon(false, self.cursor(), false)`; `resume_repeat` returns `None` (caller abandons). No accept decision or event changes on accepted paths.

## 4. Refusal shape, rules and wording (decision E)

- **Rules:** `UR-21` (existing, `design/18-uhd-radio.md:399-404`) is the UHD home; the shared condition sentence goes in **RM-14** (`design/07-radio-model.md:168-170`), not RM-13. No Mock spec edit, no schema/KL/version change; EA-16 unchanged.
- **Wording (owner pending; in use):** `UR-21: the burst time overflows the transmit clock: the moved end is root tick <T>` with `<T>` the decimal `i128` tick from §1 (`clock_range_reason`). Receipt keeps `UR-21: the burst time overflows the transmit clock`.
- **Events/cleanup:** timed `SendAsap` refusal uses `self.refuse` once (`TIME_ERROR { cause: late, outcome: refused, late_by_ns, target }` + `COMMAND_REJECTED { action, kind: "tx_burst", reason }`); untimed refusal uses `command_rejected` only (no `TIME_ERROR`); both write one `rejected` row `tx_burst:UR-21` keyed by reason. On refusal the head's region and RM-41 piece leave the overlap rule while its booked end stays in the value rule (`stageable`, RM-21); the Run goes on.

## 5. Spec edits (DA-1)

- `design/07-radio-model.md` **RM-14**: dispatch-move paragraph gains the moved start/end clock refusal, region/piece/value-rule outcome, reason tick, timed-vs-untimed events, and Drop/PlanViolation keeping their outcomes; RM-14's `*Test:*` names the new tests; `## Changes` row dated 2026-12-16 links `../plan/phase8/reviews/i153-design.md`.
- `design/18-uhd-radio.md` **UR-21**: dispatch-head paragraph gains the dispatch refusal wording, events, cleanup, Drop/PlanViolation, front-past-clock abandon/resume and abandon saturation; UR-21's `*Test:*` names them; `## Changes` row dated 2026-12-16 links the note.
- RM-13, RM-15, `design/09-mock-radio.md`, `design/16-easy-api.md` unchanged (UR-22's existing "R does not fit the clock ends the repeat by abandon" covers the front case).

## 6. Tests and rig arithmetic (decision C, D)

| Test (file) | Assertion / recipe | Failing-first / catches |
|---|---|---|
| `rm_14_burst_fits_clock_cases` (`tx/tests/i153.rs`, UHD `Clock` visible) | `clock_fits` on `n=1<<60`, origin 0: end 7 `Ok`, end 8 `Err(2^63)`; moved end 8 error; `start+len` overflow false with i128 tick; repeat start only | boundary/pure guard (I153-1/2); new predicate |
| `ur_21_an_untimed_dispatch_move_whose_end_leaves_the_clock_is_refused` (same rig) | rig `rig_at(3*MS, [len 7, len 200])`: book untimed at 0 on time; swap stream+owner clock to `{origin:0,n:1<<60}` (b2.rs:461 pattern); `window_cut=at_or_after(2_000_000)=1`, 0<1 dispatches; moved bound 1, end 8, `T(8)=2^63=9223372036854775808`; assert no `TIME_ERROR`, one `COMMAND_REJECTED` action 1 exact reason, one `rejected` row, held empty, `stageable` busy before booked end `rec.until`, no send; swap back and next burst at 0 accepted and plays | today moves to 1, no refusal (fails at rejected events) |
| `ur_21_a_timed_dispatch_move_whose_end_leaves_the_clock_is_refused` | same rig/numbers with `SendAsapAndFlag`: one `TIME_ERROR { outcome: refused }` + `COMMAND_REJECTED` action/reason, rejected row, cleanup/value rule, next burst plays | today emits `send_asap` not refused |
| `ur_21_a_dispatch_move_to_the_last_representable_end_is_kept` | len 6: moved 0→1 end 7, `T(7)=7·2^60=8070450532247928832` fits; untimed, no events/rows, held [1]; swap back, plays | guard passes today; kills I153-2 |
| `ur_21_a_dispatch_move_past_a_joined_piece_whose_end_leaves_the_clock_is_refused` | rig `switch_rig_on` n=32768 (200e6/32768): H(33) untimed at 13, P(40) at 46 joins (deadline 46·32768−1 000 000=507 328>0); swap stream+owner to `{origin:-13*2^57, n:2^57}`; decided 0, sample 13, current=14, `window_cut=14`, H moves to 14; H front 14+33+4=51 meets P at 46 (front 46+40+4=90); candidate 90, end 123, `T(123)=(123−13)·2^57=110·2^57` out; refusal exact tick, P stays held [46], P plays after swap back | today moves H to 90 (fails at rejected events/held) |
| `ur_21_dispatch_start_refuses_a_burst_whose_dispatch_bound_leaves_the_clock` | guard rig: `rig_at(3*MS, len 1)` book SendAsap at 0 on time; swap to `{origin:0,n:i64::MAX}`, `at(&rig,1)`: decided 1, decision sample 1, `T(1)=MAX`, `+lead` overflows; i128 bound `ceil((MAX+400_000)/MAX)=2`, end 3, `T=3·MAX=27670116110564327421`; assert refused+rejected exact reason, cleanup/value rule, no send, next burst plays | today panics `attempt to add with overflow` at tx.rs:1329 |
| `ur_21_dispatch_start_refuses_an_untimed_burst_whose_dispatch_bound_leaves_the_clock` | same guard rig untimed: `COMMAND_REJECTED` only, exact `3·MAX` tick, cleanup, no send | today panics tx.rs:1329 |
| `ur_21_a_dispatch_bound_that_leaves_the_clock_keeps_drop_and_plan_violation_outcomes` | loop `DropAndFlag`/`RejectAtPlan`: `TIME_ERROR { drop | plan_violation }` + existing note, no `COMMAND_REJECTED`, held empty, no send | catches guard misreporting (Opus M2, Neon M1) |
| `rm_15_a_short_send_on_a_burst_ending_at_the_last_tick_abandons_without_panic` (`i153.rs`, `txp_rig`) | send 4-sample burst at 3000 whole on rig clock (n=200); swap stream+owner to `{origin:MAX−e·200, n:200}` with cursor 3002, `e=cursor+4=3006`, origin=`MAX−601_200`; `T(e)=MAX`, `T(cursor+5)=MAX+200` out; call `Tx::abandon(false, Some(cursor), false)` directly; assert true, no panic/send | today panics "a representable stream instant" at tx.rs:1242 |
| `ur_22_a_gap_turn_with_a_device_front_past_the_clock_abandons_the_repeat` | `txp_rig`; swap stream+owner to `{origin:1,n:1}`; set device front sample `i64::MAX` via `tx.chain().advance_front(domain, MAX)` (the field `DeviceSend.front` writes through `DeviceChain::send`; `T(MAX)=MAX+1` out); paused repeat (`poke_open` + `Book::pause`), call `gap_turn(boundary,0,2_000)`: returns true, open none, note recorded, no send | today panics core.rs:255 at tx.rs:1117 |
| `ur_22_a_repeat_resume_with_a_device_front_past_the_clock_ends_the_repeat` | same clock/front with open repeat; `resume_repeat(boundary,"underflow")` returns `None`, booking left paused, no panic | today panics core.rs:255 at tx.rs:1187 |
| `rm_14_a_dispatch_move_that_overlaps_and_leaves_the_clock_reports_the_clock_range` (`staging/tests.rs`) | `Record::move_start(0, 100, len 40, fits=Err(999))` with chain at 100 → `ClockRange(999)`; near `i64::MAX−5` (predicted_front None) → `ClockRange(777)` | gate before predicted_front/meets (I153-3) |
| `rm_14_an_untimed_place_past_the_clock_does_not_report_overlap` (`staging/tests.rs`) | gate Err(555) on `from=1000` with open repeat (first_free None) → `ClockRange(555)`; candidate at `i64::MAX−5` where predicted_front None: closure Ok on `from`, Err(888) on candidate → `ClockRange(888)`, calls=2 | gate before walk and before predicted_front (I153-4/13) |
| `ur_21_a_clock_refused_move_drops_its_piece_and_region_through_the_book` (`booked_bytes.rs`) | `TxBook::move_start` and `move_untimed` with gate Err: result `ClockRange`, piece_count/held_bytes 0, region gone (input at old start accepted) | untimed drop on every Err (I153-5/12) |

## 7. Mutation rows (`plan/maintenance/tools/mutations.json`, `I153-1..13`)

| Id | Mutated condition | Killed by |
|---|---|---|
| I153-1 | `clock_fits` drops end check (`try_instant(end)` → start) | `rm_14_burst_fits_clock_cases` |
| I153-2 | `clock_fits` checks `end+1` | `ur_21_a_dispatch_move_to_the_last_representable_end_is_kept` |
| I153-3 | `Record::move_start` gate after predicted_front/meets | `rm_14_a_dispatch_move_that_overlaps_and_leaves_the_clock_reports_the_clock_range` |
| I153-4 | `Index::place` candidate gate after predicted_front | `rm_14_an_untimed_place_past_the_clock_does_not_report_overlap` |
| I153-5 | `TxBook::move_untimed` omits `drop_piece` on every Err | `ur_21_a_clock_refused_move_drops_its_piece_and_region_through_the_book` |
| I153-6 | `dispatch_start` unchecked `instant(now)+lead`/`at_or_after` | `ur_21_dispatch_start_refuses_a_burst_whose_dispatch_bound_leaves_the_clock` |
| I153-7 | abandon close front uses `instant` instead of `try_instant(...).unwrap_or(MAX)` | `rm_15_a_short_send_on_a_burst_ending_at_the_last_tick_abandons_without_panic` |
| I153-8 | `gap_turn` front uses `instant` | `ur_22_a_gap_turn_with_a_device_front_past_the_clock_abandons_the_repeat` |
| I153-9 | `resume_repeat` front uses `instant` | `ur_22_a_repeat_resume_with_a_device_front_past_the_clock_ends_the_repeat` |
| I153-10 | clock reason prints `tick as i64` | `ur_21_a_timed_dispatch_move_whose_end_leaves_the_clock_is_refused` |
| I153-11 | timed clock refusal emits `COMMAND_REJECTED` only (no `refuse`) | same timed refusal test |
| I153-12 | `TxBook::move_untimed` drops only on Overlap, not ClockRange | booked_bytes refused-move test |
| I153-13 | `Index::place` asks the fit gate on `from` only, not on the candidate k | joined-piece dispatch test |

## 8. Out of scope — separate issue (adjudicated)

`tx.rs` unchecked `instant`/`at_or_after`/additions outside #153: `404`, `493`, `510`, `531`, `552`, `619`, `710,717,742,745,778,792,969-972`, `1016`, `1120-1121`, `1241`, `1297` (`start_outcome` guarded on dispatch only), `core.rs:1081-1083`, receipt `control.rs:736,761,763,768,798,812,829`; `predicted_front` sample-index overflow near `i64::MAX` still reports overlap; Replay/RX sites not checked.

## 9. Dispositions — first review and both narrow re-checks

| Finding | Disposition |
|---|---|
| Opus/Neon first review majors (order, typed refusal, untimed cleanup, guard, wording, RM-14) | Adopted in rev 2; kept in rev 3 with `place_fits`, `i128` tick and guard fixes below. |
| Opus re-check M1 (dispatch rig late at receipt; abandon rig panics at busy 792/972) | Fixed per C: book on time at `rig_at(3*MS)`, swap stream+owner clocks, swap back; abandon test sends a 4-sample burst on rig clock then swaps to `{origin:MAX−601_200,n:200}` and calls `Tx::abandon` directly (cursor 3002, e=3006, close 3007). |
| Opus re-check M2 (guard misreports DropAndFlag/RejectAtPlan) + minor (contradiction before/after start_outcome) | Fixed per B/§2: guard yields `Option<current>` first; outcome taken after with fallback `DEVICE_LEAD_NS`; only untimed/SendAsap refuse clock; Drop/PlanViolation keep arms; tests cover both plus untimed. |
| Opus minor (name gated sibling; pure test where `Clock` visible; front setting; joined `from`) | Done: `Bookings::place_fits`; `rm_14_burst_fits_clock_cases` in UHD crate; tests state front is set by `chain().advance_front` (same field `DeviceSend.front` writes); joined test walks from 14 past P at 46 with gate on candidate 90. |
| Neon re-check M1 (guard misreport, i128/refuse once, double COMMAND_REJECTED) | Fixed per B/§2: policy arms, i128 bound/end tick, front `.max`, `record_len().unwrap_or(0)`, single `self.refuse` per timed refusal (untimed `command_rejected` only), fallback late_by; untimed + Drop + Plan tests. |
| Neon re-check M2 (saturating 1117/1187 resumes before device front) | Fixed per A/§3: saturate only 1242; 1117 abandons with note, 1187 returns `None`; tests with front sample `i64::MAX` on origin 1, n=1. |
| Neon re-check M3 (boundary abandon test arithmetic) | Fixed per C with Opus rig; arithmetic above; I153-7. |
| Neon re-check §4 vagueness (b2 clock swap stream+owner; joined `from`) | Fixed per C/D/§6. |
| Remaining risk | Verified by failing-first tests and the mutation rows; stale notes updated in this rev. |
