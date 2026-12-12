# #148 — dispositions (orchestrator, 2026-12-12)

Raw reviews, reports, the failing-first log and row runs: `~/.cache/ezsdr-fixes/2026-12-12-i148/` (outside the repository). Owner decision (2026-12-12, on #148): the UHD Replay transmit owner reports bookings at a device loss as the host owner does. Risky (the owner's lifecycle at a loss, the link queue, threads). No step-0 design review (decided by the orchestrator: it restores UR-26's promise as written before note 55 step B narrowed it). Order: test plan (Sol 6.2 + Neon), implementation, the full lists before the code review (5830/5831, phase7/G09 known), the step-end code review (GPT-6.3 Astra + Neon), two fix rounds re-checked by Opus and Neon, a last minor round.

## Findings by source and severity

| source | major | minor | mechanism of the majors |
|---|---|---|---|
| Test plan: Sol / Neon | 5 / 6 | 2 / 5 | none (plan: loss races, unreachable setups, a wrong observation of the link queue) |
| Code: Astra / Neon | 1 / 0 | 5 / 9 | `loss-checked-apart-from-call` (a refusal after another thread's loss) |
| Fix re-check 1: Opus / Neon | 0 / 1 | 2 / 3 | `loss-checked-apart-from-call` (the same finding: check and commit in two lock sections) |
| Fix re-check 2: Opus / Neon | 0 / 0 | 2 / 2 | — |

Decided by the orchestrator (the owner may reverse any): the receipt-order rule against the loss's publication (D1–D2, a Stop after the loss dropped entirely, on both owners, transmit and receive); a refused upload is reported by its own refusal (D4); a begun booking at a loss goes back to the list (no flag); every disposition below.

---

<!-- plan-dispositions.md -->
# #148 — test-plan review dispositions (orchestrator, 2026-12-12)

Reviews: Sol 6.2 `sol-plan-review.md` (FAIL: 5 majors, 2 minors; 3 minutes), Neon `neon-plan-review.md` (FAIL: 6 majors, 5 minors). All adopted, decided by the orchestrator. They go into the plan and failing-first tests; the first code review checks them (no plan re-check).

**The rule, sharpened (receipt order against the loss's publication, under the streams lock):**
- D1. A halt (`Stop` or `Provider::stop`) queued **before** the loss was published cancels what it cancels as if no loss came: its note (`by Stop` / `by Provider::stop`) and, for a begun booking, end rows cause `cancelled` — whichever path discovers the loss (the loss branch of `pass`, `guard → lose` after an upload/issue call answers lost, `begin`'s configure answering lost). (Neon M4, M5; Sol M2.)
- D2. A `Stop` whose receipt comes **after** the loss was published (checked under the streams lock at receipt, in `Control::book`, shared by both owners) cancels nothing in the list: the bookings it would have cut are reported `by Provider::stop` at the owner's shutdown, begun ones with end rows `lost`. This also changes the host owner in that race (decided by the orchestrator: the same receipt-order rule; say so in UR-26). (Sol M1, Neon minor.)
- D3. No booking is ever outside `book.list` and `active` when the owner can be lost: `begin` restores a booking it took (or installs it as `active`) before a configure that answers lost returns. (Sol M3, Neon M3.)
- D4. A refused upload whose restart answers lost (R7b): exactly one `COMMAND_REJECTED` with A's Action id and the upload's refusal text, no cancellation note, its order leaves the link queue (the tombstone case included), end rows `cancelled`. (Sol M5, Neon M6.)
- D5. The link queue is observed by membership (a `#[cfg(test)]` accessor on the link queue, every order, not `is_head` and not `holds`, which is the admission ledger). R4's `!holds` assertion goes unless `give_back` is part of the rule (it is not). (Neon M1, Sol M4.)
- D6. R6 is rebuilt on reachable sequences: Neon's (a) and (b) (Stops separate the repeats on one stream) and Sol's two-stream variant (B1 active on stream 0, B2 pending on stream 1, an instance Stop, B3 on stream 0 at its new floor, loss before either owner reads the Stop). Distinct waveforms where per-booking `Weak`s are asserted. (Sol M4, Neon M2, Neon minor.)
- D7. R8 repeats lost passes **before** `shutdown` and inspects the retained core after it; I148-9 is retargeted (Neon's proposal) so it is killable. R3 reaches `Live` (and pins `Issuing` at the first-play boundary, Sol minor); add a no-Stop `Live` + loss + shutdown case (no note). R7 on two ports, port 1 gets no call after port 0's lost restart. (Sol and Neon minors.)
- D8. Rows for `refuse_upload`, `lose`, `begin` (Neon's table); the `end_streams(.., false, true)` after `device_lost` in the plan is dropped (Neon minor).
- D9. MockRadio unchanged: it reports a pending booking at a loss as `MR-20: device lost` and a pre-loss Stop as `MR-25: cancelled by stop` (Sol minor); no Replay pairing in parity exists (`parity.rs` scope). UR-28d's wording is checked against D1 (Neon minor).

---

<!-- code-dispositions.md -->
# #148 — step-end code review dispositions (orchestrator, 2026-12-12)

Reviews of 038281b6 → 9bb249e3: GPT-6.3 Astra `astra-code-review.md` (FAIL: 1 major, 5 minors; 4 minutes), Neon `neon-code-review.md` (PASS: 0 majors, 2 correctness minors, 5 test-power minors, 2 row minors, 1 text). Full lists before the review: 5830/5831 (phase7/G09 known). All adopted, decided by the orchestrator:

1. **Astra M1 = Neon correctness 2 (major):** a loss published by another thread after `pass`'s loss check lets `begin`'s unusable-port refusal (`refuse_unstarted`) or `issue_edge`'s refuse a booking that a halt or the loss owns. Fix: before either refusal commits, check under the streams lock whether a halt was queued or the loss published (the same check a move makes, B2's halt-wins); if so, leave the booking to it. Deterministic regressions with the existing lock hooks, begun and held. A refused upload genuinely refused before its cleanup finds the loss keeps D4.
2. **Astra m1 = Neon correctness 1:** a Stop received after the loss (under the lock) still appends to the line, stops the Replay admissions, writes `tx_stop_applied` and counts `tx_stops_applied`. It is dropped as `Control::run` drops an action after a loss it sees first: nothing of it is applied or recorded. Test it.
3. **Astra m5 (state):** drop `unissued_at_loss`: `enter_lost` writes a begun booking's `lost` rows and returns the booking to the list's held map, so the shutdown's one `cancel_all` path reports it by `Provider::stop` and frees its queue entry.
4. **Tests (Astra m2–m4, Neon test power 1–5):** R8's Stop/no-Stop by an explicit boolean; R3 queues a Stop at `Issuing` (first play) so `cancel_begun_at_loss` is exercised there; R7b checks the refusal text and kind, the tombstone (`freed_at`), no device call after the lost restart, and the `Weak`; D1 exact end rows; D2 with an unread booking and its `Weak`; R6a/b capture B1's `Weak` before its first pass.
5. **Rows (Astra m5, Neon rows 1–2):** I148-4 (same mutation as N55B-123) retargeted to the `lose` path; I148-1 and I148-6 anchors to the smallest unique text.
6. **UR-26 text (Astra, Neon):** "a refused upload or first configure whose cleanup answers lost" — a configure answering lost restores the booking; say only what the code does.

## Re-checks of the fix round (ff320be4)
Opus `opus-recheck.md` (PASS: 2 minors, 2 notes), Neon `neon-recheck.md` (FAIL: 1 major, 3 minors). Decided by the orchestrator, all adopted:
7. **Neon M1 (major; item 1 not closed):** `begin` and `issue_edge` check `halt_or_lost` under the streams lock, then release it before the refusal's streams changes (`give_back`, the link queue): a Stop in the gap sees the booking still admitted, and past its due instant treats it as issued (a radiating `replay_stop` bound that blocks later bookings, `tx_stop_applied`), while the owner rejects it; a loss in the gap gives `cancelled` rows and a rejection after `DEVICE_LOST`. Fix: the check and the refusal's streams changes in one lock section (the claim's pattern in `issue_edge`), one helper; `drop_late`'s same gap (Neon minor 3) with it. Regressions hook the lock before `give_back`. Mechanism: `loss-checked-apart-from-call` (with Astra M1, one finding carried over; the ledger's #129 the other).
8. **Neon minor 1:** an RX or instance Stop received after the loss is dropped on the receive side too (no `seq`, no line item). Each stream's receipt is ordered against the loss in its own lock section (an instance Stop split by a loss is accepted; UR-26 says so).
9. **Tests (Neon minor 2, Opus m2):** `i148_d2` asserts no `Kind::Stop` line item and captures stream 0's `Weak` before the first pass; R3 asserts the hooked Stop was applied (`tx_stops_applied == 1`).
10. **Opus m1, n1, n2:** the claim's hand-written halt-or-lost check uses the helper where the borrow allows (else say why); UR-26's post-loss-Stop sentence covers both directions; the comment at tx.rs ~337 says "is dropped".

## Second re-checks (4841c612)
Opus `opus-recheck2.md` (PASS: 2 minors, 2 notes), Neon `neon-recheck2.md` (PASS: 2 minors; the second is the same as Opus m1). Minor-only, so no re-review (AGENTS §9). Decided by the orchestrator:
11. **Opus m1 = Neon minor 1:** `gap_case(Gap::Begin)` refuses a booking before its due instant, so the old split lock passes it; advance past the due instant, and add a row that splits `refuse_unstarted`'s lock section.
12. **Opus m2:** UR-26 says each stream is ordered in its own section; the receive streams share one. Say so.
13. Opus n1 (`upload()`'s device refusals keep the same gap: past the issue due the Stop bound is the documented conservative `Admission::issued`) and n2 (`DEVICE_LOST` may precede a refusal decided in the section): no change; recorded.

