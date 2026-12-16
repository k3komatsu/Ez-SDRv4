# #158 — dispositions (orchestrator, 2026-12-16)

`mech:radio-rule-implemented-twice` (20th; one release point, notes 36/38/40's answer). Risky (queue/deadline in the Replay transmit owner). Found by the pre-freeze rule sweep: after a cancel the link must be held until the booking's `freed` instant (UR-28b, RM-40, owner 2026-12-11), but only a drain still running honoured it. Plan by Opus: [i158-brief.md](i158-brief.md), [i158-test-plan.md](i158-test-plan.md). Orchestrator decision: the issue's blocking wait in `restart_ports` is replaced by a hold in the link queue (`held_until`, read by `is_head(order, now)` in `upload()`); the wait could not cover a booking cancelled in the stream's list without delaying the STOP, and a sleep on the authority's clock hangs under the manual clock.

Six early paths found (three beyond the issue); five failed on the old code (`B began … before the link was freed`), the sixth by reading. Rows I158-1..9 killed in a scratch copy; RP2B-109/138/272 retargeted, RP2B-294/301 removed with their branches.

| Round | Reviewer | Finding | Disposition |
|---|---|---|---|
| plan | Neon (FAIL) | M1: out-of-order cancels (Stop order vs owner wake-up order) move `held_until` backwards, so C starts before A's hold ends | Accepted: `max`, failing-first test `rp2b_s07z` (fails with `Some(at)`), row I158-9; settled by the test, not a re-check (AGENTS §9 step 3) |
| plan | Neon | minors: the brief's test list; UR-28b punctuation, path 4, Test line | Done by the implementer |
| code | Neon (PASS) | minors: `rp2b_s07w` has no killing row; test-plan record | Labelled a guard; record amended |
| code | Opus (PASS) | m1: test plan out of date (I158-1 anchor, I158-9, `rp2b_s07z`); m2: guards unlabelled; notes: `watch_head` compares device ticks with root ticks; `is_head` false if `Core::now()` failed | m1, m2 and the first note fixed by the orchestrator (comments, test-plan amendment); the second note kept (the production root clock cannot fail) |
| gate | `gate.py` (FAIL) | row I148-13 survived: `return Err(error)` for `lost = Some(error); break;` in `restart_ports` became equivalent once the booking leaves the queue in `leave_ledger` | Orchestrator collapsed the branch to `return Err(error)` and removed the row; Neon fix re-check PASS (the condition stays pinned by `i148_r7_a_stop_read`, I158-6 and RP2B-138) |

Implementer: DeepSeek V4.1 Flash from the Opus-drafted plan amended by the plan review; code passed both reviews on the first round. No bench check: no hardware test reads this hand-over (reasoned in the brief).
