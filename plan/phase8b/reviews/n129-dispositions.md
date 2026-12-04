# #129 — dispositions (plan and code reviews)

---- plan-dispositions.md

# #129 — dispositions of Sol's plan review (sol-plan.md), decided by the orchestrator 2026-12-04

Principle: #129 is a narrow bug (a poll/T3 read made after the loss is published). Sol's majors 1, 2 and 7 come from D3 (the leaf-level synthetic refusal) and 3 from changing close behaviour; the lean answer is to drop what created them, not to grow the step.

| # | Finding | Disposition |
|---|---|---|
| M1 | D3's refusal can erase the original cause; cause precedence | **D3 dropped** (removes the erasing path). D2 kept but stated narrowly: a call the Bundle refuses returns the first lost answer the Bundle saw (or the generic text after a bare `mark_lost`). No promise about which of two genuine concurrent causes Core publishes (first publication wins, as today). Test: the refused call's publication carries A's cause when it publishes first (reverse order of 5c). |
| M2 | native entry windows (queued on a leaf mutex, compound methods, recv/send) | **Not in scope; spec states it.** Admission is at Bundle entry; a call admitted before the mark runs to its end, every native request in it included, and a call waiting on a leaf's mutex is admitted. UR-29 says so. Owner streaming calls keep their existing core gates. D3 dropped. |
| M3 | close exceptions vs F4 / KEPT | **No behaviour change for close/drop/teardown**: `rx_close`, `tx_close`, `close_streams`, drop, `describe` keep exactly today's behaviour (not routed through the new check, not changed). Test: existing F4/KEPT tests stay green unchanged; no new forwarding test that asserts more than today. |
| M4 | C1 puts leaf callbacks under `streams` | **Adopt the split**: the Bundle gets a nonblocking admission latch (`close_admission()`: one atomic store, no leaf callback) that `device_lost_locked` sets **before** core's `lost` store; the leaf fan-out (`mark_lost`) stays where it is today. `stamp` on a lost answer closes the latch too. Test: publication paused after the latch (probe) → the poll's read is refused with no leaf call. |
| M5 | `describe`; the Authority as a caller | `describe`: unchanged (binding time, before any Run; listed exception). Authority: its reads go through the Bundle, so after the latch it makes no leaf call — add one test (anchor read after the mark: no leaf call, counted as a failed read as today). |
| M6 | test 7a fails on correct code; scan escape | Adopt: valid streams opened before marking, N=1 for singular, N=2 for indexed/routed; drop `raise_thread_priority` from the refused set. Replace the source scan with a behavioural check where Sol shows one (the channel-read counter). Keep a scan only if it pins something behaviour cannot. |
| M7 | FFI tests / rows | Moot with D3 dropped: no `uhd.rs` change, no `dummy()`/`Drop` change. |
| M8 | existing gate rows masked by the new guard | Adopt: audit P511, P1290, N117-*, N108-*, N8B2A-45 and siblings; where core's gate owns a distinct behaviour, make its test observe it distinctly (e.g. the Bundle refusal counter or the error text). Table in the plan. |
| m1 | caller sequences at the right boundary | Adopt for poll (both seams) and T3 via the opened-stream recovery fixture; others (recv/send/EOB/async) out of scope per M2, with a positive live twin for each boundary tested. |
| m2 | poll fixtures | Adopt (drive the clock inside a scripted non-lost read for the 1 s rule if a test of it is touched; acknowledged checkpoints; call counts). |
| m3 | fixture/row audit | Adopt (routing test order, lost-rates final count, `rx_recv` through the same helper, N129-5/-6 compile). |
| m4 | spec once in UR-29 | Adopt: the admission rule once in UR-29; UR-2 and UR-16 cite it; KL-49 unchanged unless its text becomes false. |

## Re-check of plan v2 (Terra recheck-plan-terra.md, Opus recheck-plan-opus.md) — orchestrator, 2026-12-04; no further plan re-check (AGENTS §9 step 3)
| # | Finding | Disposition |
|---|---|---|
| T-M1 | `OnceLock::set` can block while `streams` is held | Adopt: the admission latch is an `AtomicBool` (`closed`); the cause is a separate `OnceLock<DeviceError>` set only on the `stamp` path (never under `streams`), **before** `closed` is stored (Release), so a refused caller that sees `closed` (Acquire) reads the cause with `get()` (never blocks); core's `close_admission()` is the bare store. Contention test: a refused call while another thread holds the cause's initialisation gets the generic text or the cause, never blocks. |
| T-M2 / O-m1 | 10b ends in a watchdog on wrong code | Adopt Opus's form: the poll runs on the test thread; the `device_gate_waiting` (or the latch) probe releases the publisher; wrong code fails by assertion (a completed leaf read). |
| T-M3 | test 4 cannot see `tx_async` | Adopt: count `tx_async` entries separately. |
| T (M4 table) | 10a observes `lost_at`, not the end | Adopt: observe the booked end itself. |
| O-m2 | exceptions not pinned after the latch | Adopt: a block in 7a that checks today's forwarding (`rx_close`, `tx_close`, `describe`, `rx_packet_samples`) and nothing more, and a row (`rx_close` behind the admission check). |
| O-m3 / T (test 11) | Authority test timing | Adopt: force one read through the existing pause hook; assert at least one failed read and no `time_now` in the leaf log; drop the `publish_loss` assertion. |
| O-m4 | `refusals()` scope | Adopt: an oracle only where the test's own threads are the only callers (P511, P1290); elsewhere assert the call's own text. |
| O notes | `bundle.rs:7` doc; `close_admission` in `mark_lost` | Update the doc; keep the bare close in `mark_lost` (UR-29's bare-`mark_lost` wording). |
| T (M8) | survivors known only after the run | As planned: the full lists before Sol's code review settle it. |

---- code-dispositions.md

# #129 — dispositions of Sol's code review (sol-code.md), decided by the orchestrator 2026-12-04

| # | Finding | Disposition |
|---|---|---|
| M1 | arm's refusal names the loop index `i`, while the refused `ref_locked_of(i)` carries another device's cause | Adopt: the rejection names the error's own device (`error.device`, falling back to `i` only when it has none); a test with d0 lost through uhd-clock and arm reading d1 asserts the rejection, the event and the row name device 0. Existing text format kept (no new text). |
| M2 | the P476 lib test requires `start` to win publication against the running owner | Adopt: keep the fake test for event and teardown; arrange the lib test so the owner cannot publish first (e.g. hold the owner at a probe before its receive until `start` has reached its publication point), so the baseline cannot fail on correct code and P476 still dies by assertion. |
| M3 | Authority test samples two counters independently while uhd-clock runs | Adopt: drive one re-anchor through the existing pause hook; assert the failed-read advance and no leaf `time_now`. |
| m1 | N117-2's Bundle-wide `refusals()==0` | Adopt: assert stream 1's exact `UR-15` pre-start refusal instead. |
| m2 | 10a observes `lost_at`, not the end; J58 | Adopt: observe the booked end at the probe; re-check J58's re-anchor against it (make it killable or record why equivalent). |
| m3 | T3 `tx_async` not counted; n99 lost the admitted-send coverage | Adopt both: count `tx_async`; keep the pre-admission assertion in n99 and add the admitted send at a leaf-side checkpoint. |
| m4 | fixture timeouts without the infra marker | Adopt: use the direct-to-stderr infra helper for those bounds. |
| m5 | N8B2A-37, N8B3A-3 replacements bypass admission | Adopt: keep admission in each replacement. |
| m6 | spec wording; double close; public bare close | Adopt: UR-2 (the stamped index except for a refusal carrying the recorded cause), UR-29 ("the first loss the Bundle recorded"), the rule once in UR-29; `stamp_error` closes once; `close_admission` `pub(crate)`. |
| note | an idle TX owner now publishes a loss earlier than uhd-control's next poll | Accepted (earlier detection; KL-2/KL-49 values unaffected, per Sol's reading); recorded in the landing message. |

## Re-check round 1 (recheck-code-terra.md, recheck-code-opus.md) — orchestrator, 2026-12-04
| # | Finding | Disposition |
|---|---|---|
| T-M1 | window between `cause.set` and the close inside `mark_lost`: UR-29 says "from recording" | Fix the code, keep the text: `stamp_error` sets the cause, then `close_admission()`, then `mark_lost()` (a second store of `closed` inside `mark_lost` is harmless); a test parks the stamping thread after `close_admission` (probe) and shows another call refused. |
| T-M2 / O m-A | the Authority test's `until` bound has no infra marker; N129-18 dies on the bound | Stop waiting also when `time_now` appears in the leaf log (Opus's form), and give the bound the direct-to-stderr `EZSDR-INFRA:` marker; N129-18 then fails on its assertion. |
| T minor / O m-D | N8B2A-43 removes the close too | Moot after T-M1 (the close is no longer inside the removed line); confirm the row still matches and keeps its intent. |
| O m-B | N99-17 not shown killed by u7b alone | Run N99-17 with filter u7b once; record. |
| O m-C | UR-13a says the rejection names the checked device | Add the clause (the device of the recorded cause when the read was refused, UR-29). |
| O m-E | no row deletes the close | Add a row deleting `close_admission()` in `stamp_error` (killed by the T-M1 test). |

- N129-22 (N99-17 under u7b alone) and N129-23 (a bare `mark_lost` without the close, added by the orchestrator after the second re-check note): see mutate-r3; the implementer ran N129-22 killed in round 2.
- Second re-check (Terra alone, recheck2-terra.md): no major or minor; m-B evidence is the round-2 run; Note (the trait `mark_lost` close had no row) → N129-23 added by the orchestrator.
