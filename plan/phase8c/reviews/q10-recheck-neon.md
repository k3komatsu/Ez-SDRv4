**Verdict: FAIL (major — test plan only; production design D1–D6 is sound).**

### 1. First-round CHANGE status

**Astra ([q10-plan-astra.md](../../../plan/phase8c/reviews/q10-plan-astra.md)):**
- D1 slot lifecycle & ordinal: **CLOSED** ([8c3-q10-brief.md:63-74,104](../../../plan/phase8c/reviews/8c3-q10-brief.md)).
- D2 claim-aware `upload`/`issue`/`observe`/`feed`: **CLOSED** ([8c3-q10-brief.md:76-91,108](../../../plan/phase8c/reviews/8c3-q10-brief.md)).
- D4/S5 pre-loss halt precedence: **CLOSED** ([8c3-q10-brief.md:137-141,230](../../../plan/phase8c/reviews/8c3-q10-brief.md)).
- D5 joined panic, dropped assert: **CLOSED** ([8c3-q10-brief.md:163-165,235](../../../plan/phase8c/reviews/8c3-q10-brief.md)).
- D6/S2/S8 RF residual & post-claim loss: **CLOSED** ([8c3-q10-brief.md:20,155,181,191,228](../../../plan/phase8c/reviews/8c3-q10-brief.md)).
- S6/`q10d_03` admission vs refusal: **OPEN (major)** — D2a fixed, `q10d_03` still passes Q10D-05 ([8c3-q10-brief.md:229,249](../../../plan/phase8c/reviews/8c3-q10-brief.md)).
- S10 stale-slot close between bookings: **CLOSED** ([8c3-q10-brief.md:212,237](../../../plan/phase8c/reviews/8c3-q10-brief.md)).
- Independent expectations, live `rec`, `rp2b_k17`: **CLOSED** ([8c3-q10-brief.md:217,222,227,253](../../../plan/phase8c/reviews/8c3-q10-brief.md)).
- Bench uncertainty, port 0, non-gating RF: **CLOSED** ([8c3-q10-brief.md:56,277-284](../../../plan/phase8c/reviews/8c3-q10-brief.md)).

**Neon ([q10-plan-neon.md](../../../plan/phase8c/reviews/q10-plan-neon.md)):**
- #1 (D1) 2-port ordinal & S6 samples: **CLOSED** ([8c3-q10-brief.md:63-64,104,231](../../../plan/phase8c/reviews/8c3-q10-brief.md)).
- #2 (D2) guard all `Closing` updates: **CLOSED** ([8c3-q10-brief.md:76-91,228](../../../plan/phase8c/reviews/8c3-q10-brief.md)).
- #3 (D1/D2) slot at `:546`, direct pre-`Active`, citations: **CLOSED** ([8c3-q10-brief.md:40,72-74,234](../../../plan/phase8c/reviews/8c3-q10-brief.md)).
- #4 (§5/§6) tightened tests: **OPEN (major)** — `q10d_02` misses Q10D-11; `ReplaySpy::time_now` skips `enter`/`hooks` ([test_support.rs:1731-1734](../../../crates/ezsdr-radio-uhd/src/provider/test_support.rs)).
- #5 (§7) bench tolerance, port 0, VERIFIED root: **CLOSED** ([8c3-q10-brief.md:56,277,284](../../../plan/phase8c/reviews/8c3-q10-brief.md)).
- #6 (D6/D1) D6 in `issue()`, `:1011`, radiating ports: **CLOSED** ([8c3-q10-brief.md:66,83,102,179](../../../plan/phase8c/reviews/8c3-q10-brief.md)).

### 2. New problems in rev 2

**(a) `Bundle::call` closure ([bundle.rs:121-124](../../../crates/ezsdr-radio-uhd/src/bundle.rs)):** OK. `admit()` is one atomic load ([bundle.rs:102-111](../../../crates/ezsdr-radio-uhd/src/bundle.rs)), so no `Bundle`/leaf lock is held before or inside the closure (closure must drop `replay_block` before returning). Add a dedicated `replay_play_admitted_of` helper so other `Bundle::call` callers stay untouched. `replay_block` totally orders claim vs `in_flight` (no hole). Minor: ensure `play_lease` ([tx.rs:949-955](../../../crates/ezsdr-radio-uhd/src/provider/replay/tx.rs)) also clears `in_flight` on `error.lost && !error.reached` (`rp2b_md09` `Refusal::LeafCheck`).

**(b) Stop closes every open slot ([mod.rs:964](../../../crates/ezsdr-radio-uhd/src/provider/mod.rs)):** OK. Normally-joined TX owners already `.join()`ed ([mod.rs:581,955](../../../crates/ezsdr-radio-uhd/src/provider/mod.rs)) and removed their slots before the RX stage/sweep. Against a late detached owner, `replay_block` serializes `close` once (owner removes; stop leaves `claimed = true`, and a late owner's `close` must return early without deleting the `claimed` tombstone).

**(c) Peeking `book.list.halted()` ([staging.rs:712](../../../crates/ezsdr-radio/src/staging.rs)):** Minor lock-order omission. `streams` and `replay_block` are never nested, and [8c3-q10-brief.md:76,306](../../../plan/phase8c/reviews/8c3-q10-brief.md) forbid `streams` inside a slot section; state explicitly that `stop` peeks under `streams`, drops it, then locks `replay_block` (never inside `close`). Minor race: a detached owner preempted between `drain_lost`'s `book.read()` ([tx.rs:438](../../../crates/ezsdr-radio-uhd/src/provider/replay/tx.rs)) and `cancel_begun_at_loss` ([tx.rs:459](../../../crates/ezsdr-radio-uhd/src/provider/replay/tx.rs)) leaves `halted == false`, so `stop` writes `lost`.

**(d) Tests passing without the fix (major):**
1. **`q10d_03` / `Q10D-05` ([8c3-q10-brief.md:229,249](../../../plan/phase8c/reviews/8c3-q10-brief.md)):** `(ii)` (`replay_call_checked`) and `(iii)` (`replay_play`) only publish loss without calling `close` inside the probe; `play_lease` clears `in_flight` on `!error.reached`, so Q10D-05 passes. `(iv)` (`fail_unreached_after`, [test_support.rs:1678-1684](../../../crates/ezsdr-radio-uhd/src/provider/test_support.rs)) fires *after* admission with `lost: false`, so it cannot test pre-admission refusal or kill Q10D-05. Fix: run `loss + close` inside `(ii)`/`(iii)` probes; treat `(iv)` separately as leaf-error cleanup.
2. **`q10d_02` / `Q10D-11` ([8c3-q10-brief.md:228,255](../../../plan/phase8c/reviews/8c3-q10-brief.md)):** Releasing the held refill on 1 port satisfies `refill_due` for ~1 s; advance the clock to the next refill (or use 2 due ports) before `Shutdown`, or no post-claim `play_lease` runs and Q10D-11 passes.
3. **`ReplaySpy::time_now` ([test_support.rs:1731-1734](../../../crates/ezsdr-radio-uhd/src/provider/test_support.rs)):** Bypasses `enter()`/`hooks`, so `on_call`/`stop_before("time_now")` (`q10d_01,04,05,09`) won't fire and `q10d_10`'s `enter()` check skips `time_now`. Hook `time_now` in `ReplaySpy` without altering `self.log`.

---
Skipped running `cargo test` and reading `uhd.rs` (read-only re-check). Risk: leaving `q10d_03`, `q10d_02`, and `ReplaySpy::time_now` unadjusted lets Q10D-05, Q10D-11, and lock-across-`time_now` bugs pass green.
