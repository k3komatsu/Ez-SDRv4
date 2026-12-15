# Q10 brief rev 2 — narrow re-check (Opus, read-only)

**Verdict: PASS** (no major; five minors below, fix in the brief before code).

## 1. First-round CHANGEs

Astra
- D1 slot life + lease ordinal — CLOSED, brief:62-74, :104; code tx.rs:983-986, :504/:546.
- D2 every closing writer claim-aware — CLOSED, brief:76-91, :108.
- D4 pre-loss halt precedence — CLOSED, brief:138-141 (staging.rs:712, tx.rs:436-462).
- D5 panicked owner — CLOSED, brief:50, :161-171.
- D6 / S2 in-flight RF bound — CLOSED by restating Q10 as "handed over", residual written down, brief:18-20, :181, :191.
- S5, S8, S10 — CLOSED, brief:206, :209/:155, :212/:237 (but see minor 4).
- S6 admission vs refusal — CLOSED for pre-admission refusals, brief:115-120. Remaining gap: minor 1.
- Probe hooks / admitted hook — CLOSED, brief:220-221. Independent expected values — CLOSED, brief:217. Post-Stop TimeError — CLOSED, brief:227, row 09 (tx.rs:1492). Live `rec` checks — CLOSED, brief:222.
- Bench thresholds and clock — CLOSED, brief:56, :277, :284.

Neon
- 1 lease_index — CLOSED, brief:64, :104.
- 2 guard every writer — CLOSED, brief:78-91.
- 3 slot at :546, pre-Active direct rows — CLOSED, brief:72-74 (tx.rs:507, :518-536).
- 4 tests: 09(ii) in-hook assert — CLOSED, brief:235. :1078/:1474/k19 — CLOSED, brief:227, :232. try_lock incl. apply — CLOSED, brief:236. Waking writers, apply_values, starved — CLOSED, brief:228, :234, :227.
- 5 bench — CLOSED, brief:277, :284.
- 6 issue() not via issue_refused; issued_at at :1009-1012; issue rows only for radiating ports; citations — CLOSED, brief:179, :66, :102, :40.

## 2. New in rev 2

(a) The admission closure.
- VERIFIED: `Bundle::call` takes no lock before `f` (bundle.rs:121-124). `admit` is one atomic load (:102-111), and `replay_call` checks only the index (:578-583). The caller holds no Provider lock (call.rs:34-41). So the closure's block lock adds the order block → nothing. No hole between the claim and the mark: both are under the block lock.
- **Minor 1 (VERIFIED code; the window is INFERRED).** The mark comes after `admit()` but before the leaf's own loss check: `UhdDevice::replay_op` waits on `h.control`, then runs `check_not_lost` (uhd.rs:587-592); the Fake has the same check (fake_replay.rs:762). If a loss lands after the mark, the leaf answers `reached: false`. tx.rs:950-952 classes that answer as "not handed over". The window is real when another stream's owner on the same device holds `h.control` inside a hung native call (several streams can share one block, tx.rs:1050). A stop that claims inside this window counts that play: it overstates by one lease and never understates. Fix: word the UR-28d text as "admitted by the Bundle", and add this case to the Changes-row note. No code change.
- **Minor 2.** Leave `Bundle::call` as it is: put the mark inside the leaf closure of a new `replay_play_of` variant. That way no other caller changes. The "claimed" answer must **not** be a `DeviceError`. As one, it would be stamped (:71-84), turned into a `replay_owner_error` row by `guard`/`lose` (tx.rs:385-401), and sent to `issue_refused` inside `issue()` (tx.rs:1017), which D6 forbids. Make it a non-error outcome.

(b) The sweep of every open slot. No problem found. A joined owner has finished, and `shutdown` closes every active phase (tx.rs:332-341). A late owner's `close` is a no-op once the slot is claimed. `read_list` reads Provider::stop's halt before `begin` (tx.rs:370-371, :405-421), so a woken owner never inserts a fresh slot over a claimed one. Core is per Run (mod.rs:691), so no slot leaks across Runs.

(c) The halt peek. No deadlock, provided the order is **streams → block → rec**. That order already exists: `drop_late` runs under `streams` (tx.rs:868, :877) and will remove the slot. **Minor 3:** state it, and say the stop peeks before (or while holding `streams` before) taking the block, never under it. Peeking and claiming separately is safe: after a loss no halt is pushed (tx.rs:341), and an owner that consumes the halt in between wins the claim with the same `cancelled` rows.

(d) Tests that pass with the fix absent or mutated.
- **Minor 4a:** `q10d_03` (ii)/(iii) do not kill row 05. The owner clears `in_flight` on the refusal before its own `close`, so the probe must also run `close` (as the stop would) after publishing the loss.
- **Minor 4b:** `q10d_02` kills row 11 only if the manual clock is moved past the next refill point after the release. Say so.
- **Minor 4c:** row 17 is an equivalent mutant: a claimed slot that is never removed is inert and gets replaced at :546. Drop the row, or drop the removal.
- **Minor 4d:** `q10d_03` (iv), `fail_unreached_after`, is a refusal by the leaf after admission, not "before admission". Relabel it.

Skipped: compiling or running anything, and the bench tool.
