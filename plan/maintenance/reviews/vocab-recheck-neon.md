### Finding-by-finding status

#### Astra (`check-astra-clean.md`, A1–A9)

| ID | Status | Evidence |
|---|---|---|
| **A1** | **FIXED** *(per settled meaning)* | rx.rs:416-425, rx.rs:433, rx.rs:681, rx.rs:776, rx.rs:5583-5599, lib.rs:1028-1029, late_command_payload.v1.json:64, 07-radio-model.md:141,321, 18-uhd-radio.md:414. `tell_late`'s `started` parameter and `VR-A15` were removed; late-booked segments always emit `applied: Some(origin)` (pinned by `VR-A25` across `at = 20 ms`, `26 ms`, and `26 ms` + `Timeout`), and schema/RM-11/RM-25 state `applied` is the given start, not sample evidence. |
| **A2** | **FIXED** *(per settled meaning)* | replay/rx.rs:565-571, late_command_payload.v1.json:64, 07-radio-model.md:141,321, session.py:295. `record()` emitting `applied: Some(origin)` now matches RM-11/RM-25 and Python's `"was moved to"` wording. |
| **A3** | **FIXED** *(code & UR-28d; see Minor 2 for UR-28c)* | replay/tx.rs:1199, replay/tx.rs:1289-1294, replay/tx.rs:1305, replay/tx.rs:1540, owner_tests.rs:3353-3379, 18-uhd-radio.md:638, `VR-A33`/`VR-A34`. `own_report` requires `tick >= start` for ticked `TimeError` in both running and settling paths. |
| **A4** | **FIXED** | replay/tx.rs:260-261, replay/tx.rs:1409, replay/tx.rs:1540-1548, owner_tests.rs:3382-3407, 18-uhd-radio.md:638,641, `VR-A35`–`VR-A38`. `Settle::told_late` separates emission from optional `Settle::late`; all three report orders are tested after settlement. |
| **A5** | **FIXED** *(normative/schema/Python; see Minor 3 for RM-11 test note)* | lib.rs:928-929,1013, time_error_payload.v1.json:70,130, 07-radio-model.md:149, 16-easy-api.md:227,231, session.py:285-287, test_telling.py:128-131, `VR-A42`. |
| **A6** | **FIXED** | session.py:292-296, 16-easy-api.md:236, test_telling.py:147-149,155-163,948, `LS12`, `VR-A44`. Text uses `"was moved to <t2>"` / `"did not start then"` and keys by `(str(requested), str(applied))`. |
| **A7** | **FIXED** | session.py:288-289, 16-easy-api.md:232, test_telling.py:127, lib.rs:931, time_error_payload.v1.json:75, `VR-A43`. Dedicated warning with no `"send it again"`. |
| **A8** | **FIXED** | starts_tests.rs:1157-1166,1189, rx.rs:749,765,773, `VR-A27`, `VR-A28`. Asserts count 1, stream node, exact payload without `applied`, `[LATE_COMMAND, COMMAND_REJECTED]` order, and count 1 after segment end. |
| **A9** | **FIXED** | KNOWN_LIMITATIONS.md:159 (`starts_at`), radio_model.rs:731-733 (`TimeErrorCause::Late`). |

#### Neon (`check-neon-clean.md`, N1–N8)

| ID | Status | Evidence |
|---|---|---|
| **N1** | **FIXED** *(per settled meaning)* | Same as A1: rx.rs:416-425,433,681,776,5583-5599. |
| **N2a** | **FIXED** | replay/rx.rs:689-697 (`reissue(...)?` + `if core.is_lost()`), replay/rx_tests.rs:584-603, `VR-A31`/`VR-A32`; rx.rs:792-796, starts_tests.rs:1205-1223, `VR-A29`/`VR-A30`; 18-uhd-radio.md:414,429. |
| **N2b** | **FIXED** *(per settled meaning)* | Same as A2: replay/rx.rs:565-571. |
| **N3** | **FIXED** | tx.rs:1342,1428,1437-1445,1884,4941-4955, 07-radio-model.md:150, 18-uhd-radio.md:597, `VR-A39`. `underflow()` converts `self.point(resumes_at)` before picking `Resumes` vs `Unknown`. |
| **N4** | **FIXED** | tx.rs:618,1530-1546,1621-1631,1670,1722-1735, i153.rs:256-282, 07-radio-model.md:151, 18-uhd-radio.md:461, `VR-A40`. Stand-in is stripped via `known(late_by)` across `Refused`, `Drop`, `PlanViolation`, and `on_time` refusal. |
| **N5** | **FIXED** | session.py:196-213, test_telling.py:208-213, `VR-A41`. `_ticks()` refreshes clocks for both `before()` and `seconds()`. |
| **N6** | **FIXED** | Same as A6: session.py:296, test_telling.py:155-163, `VR-A44`. |
| **N7** | **FIXED** | Same as A8: starts_tests.rs:1157-1166,1189, `VR-A28`. |
| **N8** | **NOT FIXED** *(N8.1 & N8.3 FIXED; N8.2 partially missed)* | N8.1 FIXED at 18-uhd-radio.md:1429 (`UR-28d`); N8.3 FIXED at rx.rs:753-757,5602-5621 and 18-uhd-radio.md:414 (`VR-A26`); N8.2 FIXED in UR-22 at 18-uhd-radio.md:477,484, **NOT FIXED** in UR-28d at 18-uhd-radio.md:639 (still omits `outcome: ended` on `TX_UNDERFLOW`). |

---

### Faults introduced or left disagreeing by the repair

#### 1. Repeated `LateCommand` on `lattice` overflow doubles `COMMAND_REJECTED` on a nameless segment
- **Failure scenario:** On a receive segment with `stream.action == None` (such as the initial T0 segment, or `bounded_rig` in the new test `ur_17_a_restart_that_leaves_the_clock_is_told_without_an_instant`), a first `RxRecv::LateCommand` hits the `lattice(...)` `Err` branch at rx.rs:750-759, emits `LATE_COMMAND { applied: None }`, and calls `self.refuse_restart(...)`, which sets `Progress::RestartRefused` and emits `COMMAND_REJECTED { kind: "start" }`. When a second `RxRecv::LateCommand` arrives, `if !refused` skips `self.late_command`, **but line 757 still calls `self.refuse_restart(...)`**. Because `stream.action` is `None`, rx.rs:621 takes the early `else` and emits a **second** `COMMAND_REJECTED { kind: "start" }` instead of recording a refusal row only (as rx.rs:765 and UR-17 require). The test at rx.rs:5619-5620 triggers this second `COMMAND_REJECTED` and misses it because it only asserts `late_of(&drained(&events)).is_empty()`.
- **Severity:** minor
- **Status:** VERIFIED
- **Location:** rx.rs:749-759, rx.rs:614-621, rx.rs:5619-5620
- **Smallest fix:** In the `Err(error)` arm of `lattice`, if `refused`, write `self.core.refusal_row("command", "UR-17: a late command after a refused restart"); return false;` instead of calling `self.refuse_restart(...)`, and assert `of_kind(&told2, kinds::COMMAND_REJECTED).is_empty()` at rx.rs:5620.

#### 2. `UR-28c` disagrees with `UR-28d` and `ReplayTx::own_report` on pre-start `TimeError`
- **Failure scenario:** A reader consulting `UR-28c`'s **Turn** rule (18-uhd-radio.md:630) reads that a `TimeError` "drained after the repeat's first command and ticked at or after it ... settles the stream", directly contradicting `UR-28d` (18-uhd-radio.md:638) and `ReplayTx::own_report` (replay/tx.rs:1289-1294), which ignore a `TimeError` ticked between the first command and the repeat's start.
- **Severity:** minor
- **Status:** VERIFIED
- **Location:** 18-uhd-radio.md:630
- **Smallest fix:** Qualify `TimeError` in `UR-28c` to "at or after the repeat's start (UR-28d)".

#### 3. Remaining spec text omissions in `UR-28d` and `RM-11`'s test note
- **Failure scenario:** `UR-28d` (18-uhd-radio.md:639) still says `` `device` and `starved` endings emit `TX_UNDERFLOW` with that cause `` without `outcome: ended` (missed part of N8.2; code emits `TxUnderflowOutcome::Ended` at replay/tx.rs:1323). Separately, `RM-11`'s `*Test:*` parenthetical (07-radio-model.md:155) still says `ur_22_a_late_send_asap_repeat_resumes (nothing of the repeat transmitted from the drop to resumes_at)`, conflicting with line 149's updated rule ("it does not promise that nothing was transmitted before it").
- **Severity:** minor
- **Status:** VERIFIED
- **Location:** 18-uhd-radio.md:639, 07-radio-model.md:155

---

### Targeted checks that came back clean

- **Repeat/port settlement when pre-start `TimeError` is ignored (VERIFIED in code, INFERRED on hardware):** In replay/tx.rs:1194-1207, when `own_report` rejects a pre-start `TimeError`, `found` is empty and `block.take(rec.port)` drains the stash so the report does not linger. In replay/tx.rs:1515-1565, settlement waits on `Underflow` + `BurstAck` bounded by `settle.deadline`, never on `TimeError`; on hardware a `TimeError` is stamped at radio-current-time (`>= start`) and Replay radiates rather than stalling.
- **Locking across emissions (VERIFIED):** rx.rs:782-796 drops `rx_chain[self.k]` before `self.late_command(...)`; replay/rx.rs:689-697 holds no lock across `core.emit`; replay/tx.rs:1194-1236,1515-1548 drops the Replay block lock before `tell_ending`; tx.rs:1437-1445,1665-1737 holds no `streams` lock across `underflow`/`time_error`/`refuse`. (`finish_locked` -> `tell_late` at rx.rs:433 retains its pre-existing `rx_chain` guard, unchanged from `main`.)
- **Python texts & grouping (VERIFIED):** session.py:257-297 matches 16-easy-api.md:224-237 and `vr-fix1.md` verbatim.
- **Tests & mutation rows (VERIFIED statically):** All new/modified tests assert their changed behaviors and fail without them; read-only anchor verification via `rules.rows_exact_once` across all six `mutations.json` lists reported 0 anchor problems, and all cited test names and links in `design/{07,16,18}-*.md` resolved cleanly.

---

### Verdict

**PASS** (0 major, 3 minor findings).

**What I did not check / risks:** No builds, unit tests, `schema_freeze` schema regeneration, Python unittest runs, or remote mutation jobs were executed (read-only review); I did not re-audit unchanged parts of `diff.patch` outside the repair scope (server/simulator/MockRadio/RF envelope), and hardware behavior for Replay pre-start `TimeError` remains INFERRED rather than bench-verified.
