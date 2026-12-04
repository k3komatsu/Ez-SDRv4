# overflow_restart — decisions and the disposition of every finding

---- decisions.md

# overflow_restart — orchestrator decisions on the phase A plan's open questions (2026-12-03)
- O1: the rule's exact values stand (packet 1 996 → 1 MS/s w 4.996 ms, bound 144.996 ms); the owner's 145 / 143.2 ms were the same formula rounded. KL-15 prints "about 145 ms" — to be shown to the owner with the KL text at landing.
- O2: packet length unknown (0) → fall back to the block (C2): adopted.
- O3: tools use the constant 1 996, not a device read (C4): adopted.
- O4: the record subtracts the cell's w (C6): adopted (under P w ≤ 23.4 ms; Fable m1's three ranges not needed).
- O5: KL-15 medians after the next bench re-run with (b): as the owner decided.
- O6: S9 verdicts change at 65 536 blocks; UR-34 text says so: adopted.
- O7, O8: keep the 2-channel case, the second parity rate and the 184.32 MHz round trip only if they need no new harness scaffolding; otherwise drop with a one-line reason.
- P11 (owner, 2026-12-03 「KL15はokです」, the recommendation): KL-15 prints no number for the 1 MS/s / 65 536-block cell now; it says the value is measured with (b) at the next bench re-run and printed then. The median-derived 92 ms is not a bound on every trial (raw max 158.857 ms; per-trial upper estimate 92.989 ms).

---- plan-dispositions.md

# overflow_restart — Sol plan review dispositions (sol-plan.md); decided by the orchestrator unless marked owner
| # | Finding | Disposition |
|---|---|---|
| P1 | M1: T3 rejects correct long-block behaviour (silence rule allows the stop only at cut + 68.536 ms). | Adopted: first turn observes the booking; physical stop at the silence boundary; successor at its RM-25 origin. |
| P2 | M2: T9 needs a sample-exact second fault (144 996 samples); separate Mock case inside the gap; same correction in the overrun-then-sequence case. | Adopted. |
| P3 | M3: per-packet timeout ≠ whole-call deadline; UR-17 cannot promise every booking read within one packet + allowance; T20/S12 do not force a late second packet. | Adopted: UR-17's text distinguishes the per-packet timeout from the call's elapsed time; script the late second packet separately (short nonempty block, contiguous recovery); S12 with a 1 996-sample packet honouring the passed timeout and the booking inside the call. |
| P4 | M4: wrong stream's packet size / read before open / cache across reopen. | Adopted: assert the first actual `rx_recv` timeout on each side of a reopen (500 → 1 996 packet) with the existing spy. |
| P5 | M5: S9 rehearsal can pass with the wrong window; fake packet size unknown. | Adopted: both sides (+44 800 399 / +44 800 400 ns at 10 MS/s) through the verdict path with controlled stamps; set the fake packet explicitly; keep the stop-pair check. |
| P6 | M6: tools assume 1 996 while the device may report another packet size → false pass. | **O3 re-decided**: S4, the record and S9 compute w from the stream's **recorded** packet size (the probe already records it); a trial without it is Incomplete. Mismatch case (packet 1 000, block 2 000, 144.5 ms at 1 MS/s → violation) added. The constant 1 996 stays only in the Mock. |
| P7 | M7: the differential's scripted device keeps a whole-request model. | Adopted: give it per-packet behaviour consistent with the fake (or pin the actual wait at the overflow call while preserving its ordering coverage); state which in the plan. |
| P8 | Hardware audit gaps (S4 through the verdict on both sides incl. 144.5 ms @1 MS/s and 144.0 ms @10 MS/s in one run; record through the real builder at the bound and one sample above, companion-TX through the changed extractor; S9 per P5; B5 comment). | Adopted. |
| P9 | Minors: fractional ratio row; 184.32 MHz case (no new harness needed); distinct host/root clocks in T6; T16 controls both ticks; missing resume row through extraction (Incomplete/Unmeasured, no first-sample estimate via either caller); mutation anchors that disappear (N108-01/03/110, P795/796/801, N108-60, N108-12); stronger killers (OVR-19 actual window 138 ms, OVR-12 real extractor, S4B-04 ns equality, delegation at each call site); spec inventory (Vision §13, spec 07 test table, UR-17 wording, spec 18 S12 row, bench runbook). | All adopted. |
| P10 | Staging: A1/A2 red as written; A3 incomplete; keep the Mock capability assertion on G. | Adopted: restage so each sub-step is green; RM-17 normative text lands with its model behaviour. |
| P11 | KL-15 "≤ 92 ms" is a median-derived estimate; raw max 158.857 ms; per-trial upper estimate 92.989 ms. | **Owner** (refutes the premise of the owner's KL-15 number decision): asked. |

---- recheck-dispositions.md

# overflow_restart — plan v2 re-check dispositions (terra-recheck.md "T", opus-recheck.md "O"); decided by the orchestrator
The plan was re-checked once; no second re-check. These go into plan v3, as failing-first tests where they are tests, and the A1 sub-step review checks them.
| # | Finding | Disposition |
|---|---|---|
| Q1 | T-M1/O-M1 (P4): LockSpy's packet value is shared across streams; T2b cannot catch RX1 reading RX0. | O's fix: stream identity on a plain fake with only stream 1 open (fake returns 0 for an unopened stream → fallback 5 ms vs correct 3.5 ms); reopen side stays on the spy (500 → 1 996 → a third value). T2c on the fake's config. |
| Q2 | T-M2 (P5/P6): the S9 boundary must go through the production path (recorded packet → window → classifier → verdict). O-M3: no test kills OVR-20's S9 site (every rehearsal at 1 996). | Adopted: one S9 rehearsal with `rx_packet: Some(1_000)` asserting the 138.000 ms window through the real run path (mutant: 137.004 ms); both boundary stamps through the production path; OVR-20 split into S4, record and S9 rows. |
| Q3 | T-M3 (P8): the record rehearsal must use a Manifest from a completed FakeDevice Run (and the companion-TX caller). | Adopted: real Run Manifest, unmodified extraction checked, then only the resume row moved by one sample for the boundary case. |
| Q4 | T-M4/O (P10): A1 holds tests whose wiring is in A3 (T23 each caller; T5b's fake rehearsal at 138 ms). | Adopted: split by checkpoint — A1 keeps the pure and uhd-rx tests; T23's per-caller clauses and T5b's fake rehearsal move to the sub-step that wires those callers. |
| Q5 | O-M2 (P7): C8 option A's premise is wrong (one-packet calls after an overrun shorten blocks; the exact oracle fails on correct code); the fallback is Sol's M7. | O's recommendation: the scripted device keeps packet 0, its restart adds the wait passed to that call, and the test asserts the recorded passed wait; the ordering coverage stays. |
| Q6 | O-M4: T6 cannot distinguish OVR-11 (ManualTimeAuthority not advanced by `host.sleep`). | Adopted: OVR-11's killer is T16 (fake Run; the resume moves by the stall); T6 checks the row's presence and order only. |
| Q7 | T/O minors: T3's 4.996 ms only on the call during the booking (later calls are min(...)); T14 add c + 4 001 ns; S12 one timeline with the booking inside the call, paired with a per-packet device test; T22 decide now — `recv_timeout`'s ns conversion rounds up (4 039 584 ns at 184.32 MHz / 1.92 MS/s); timing-dependent waits get note-51 bounds with the infra marker (20 repeats are not a bound); T16 exact (no one-sample relaxation); T17 one source for block length; T18c tells a recorded 0 from a missing row; `rx_fault_pair_uhd` change audited for its 4 callers; §8 UR-17 contradiction (lines 225/231); N108-110 one disposition; OVR-22's source scan kept only beside behavioural caller tests; T19: fake side kept, Mock side only if the existing harness makes 2 channels in one stream. | All adopted. |

---- review-a1-dispositions.md

# overflow_restart A1 — sub-step review dispositions (review-a1-opus.md "O", review-a1-terra.md "T"); decided by the orchestrator
| # | Finding | Disposition |
|---|---|---|
| R1 | O M1 / T M1: OVR-23's anchor takes the closing `)`; the mutant does not compile. | Fix: anchor `+ i128::from(self.core.mcr) - 1` (no `)`), checked unique; the mutant is a floor. |
| R2 | T M2 / O m1: S9's recorded-packet read moved into A1 with no FakeDevice rehearsal through the production path; `S9_NO_PACKET` untested. | Fix in A1 (Q2's rehearsal moves with the read): one S9 FakeDevice rehearsal with `rx_packet: Some(1_000)` asserting the window computed from the recorded packet through the real run path (the fake still restarts at G — assert only `window_ns` and what does not depend on the restart), and one case where no packet row is recorded → `Inconclusive(S9_NO_PACKET)`. Rows: the read (packet substituted by 1 996) and the missing-row branch, each with its killer. |
| R3 | T minor: the reopen test checks `recv_timeout()` but not the timeout handed to `rx_recv` across a reopen (P4). | Fix if the existing spy records the handed timeout; else say why not. |
| R4 | T minor: the literal grid table lacks 200 MS/s. | Fix: add the 200 MS/s row. |
| R5 | T minor: the `recv_timeout` comment says the wait is never shorter than w (false with a cut pending). | Fix the comment. |
| R6 | O m2: `first_rx_block`'s `packet_samples` and `block_len` are stated only in a Changes row. | Fix: one producer clause in UR-17 or UR-34 (rule format). |
| R7 | O m3: T6's name claims an order it cannot observe. | Fix: rename to what it checks; OVR-11 and T16 stay in A3 (A3's brief names them). |
| R8 | O m4, notes: T23 is a token heuristic; B12's anchor; per-caller ns→tick conversion. | Accepted: literal tests cover the values; settled signature. |
Re-check: Terra alone (row and test fixes, no production behaviour change).

---- review-a2-dispositions.md

# overflow_restart A2 — sub-step review dispositions (review-a2-opus.md "O", review-a2-terra.md "T"); decided by the orchestrator
| # | Finding | Disposition |
|---|---|---|
| S1 | O M1 / T M: B01 retired as "OVR-05's program", but the mutants remove opposite operands of the `min`; no row now mutates the cut term. | Fix: retarget B01 (old: the `Some(cut) => wait.min(…quiet_span…)` arm; new: `Some(_) => wait,`; filter `ur_25_a_stream_silent_before_e1_switches_before_e2`), anchor unique; correct §11. |
| S2 | O m1 / T m: T12 asserts only `min_recv_timeout()` but claims every no-cut call gets 4.996 ms. | Fix: record every handed timeout in the fake (if a recorder exists or is a few lines) and assert all no-cut calls equal w; otherwise narrow the comment, the spec 18 test row and §11. |
| S3 | T m: RM-17 says the reading call is handed w; with a cut pending it can be less. The differential accepts a range whenever any cut/stop exists in the run. | Fix RM-17's text and test line (a cut pending shortens the call's wait, UR-17). Differential: use the range only when a cut is pending at that call if the harness has that fact cheaply; else state the limit in its comment. |
| S4 | O m2: design/09 row still names the 282 ms case and fault rows 140 000 / 1 000. | Fix the row. |
| S5 | O m3: `mr_37_pending_reports_…` comments derived from G alone. | Fix the comments. |
| S6 | O m4: MR-3 names `rx_packet_samples` (a UHD Device method). | Fix: name `x3xx::RX_PACKET_SAMPLES` and the Mock's block. |
| S7 | O notes: duplicate G conversion and `clocks`/`root` fetched twice in the Mock overrun branch; differential `wait()` hardcodes ratio 200; 150.990 ms horizon; OVR-07 warning only. | Fix the Mock duplicate (small). The rest accepted (correct today; horizon derived). |
| S8 | O note: RM-17 says every tool uses the function before A3 wires S4/record; KL-15 must be in the landing commit. | Accepted: the step lands as one squash after A3/A4; KL-15 is the orchestrator's before the gate. |
Re-check: Terra alone (row retarget and text/test fixes).

---- review-a3-dispositions.md

# overflow_restart A3 — sub-step review dispositions (review-a3-opus.md "O", review-a3-terra.md "T"); decided by the orchestrator
No major from either reviewer; minor-only fixes, no re-check (AGENTS §9).
| # | Finding | Disposition |
|---|---|---|
| U1 | O m1 / T m: the planned fake `s4_run` at block 500 (143.5 ms at or below, +1 µs above) is missing and not listed. | Fix: add that Run (T16's shape with block 500) through the D5 verdict on both sides. |
| U2 | O m2: fake.rs:13167 and measurement.rs:4493 comments misstate the first-sample estimate (A2 measured 274.336 vs 144.996 ms). | Fix the comments from the a3-failfirst figures. |
| U3 | O m3 / T: bench.md §4's Incomplete causes omit a Run with no `rx_stall` row (and missing timing fields). | Fix the runbook line. |
| U4 | O m4: `S4Trial::complete()` / `overflow_trial_complete` accept a trial without packet/block, which `s4_tightest` then drops silently; the summary's `unwrap_or_default()` makes w = 0. | Fix: a trial without its bound is incomplete in the completeness check; no `unwrap_or_default` for w. One small test. |
| U5 | T m / O N3: T18c's missing-field cases not passed through both callers. | Accepted: direct extraction plus OVR-29/30's caller-wiring killers cover it; §12 says so. |
| U6 | O N1, N2: rows carry no stream index; a failed time read records `i64::MIN` as `resumed`. | Accepted: one-RX overflow Runs today; the trial ends Unmeasured. Note in §12. |

---- sol-code-dispositions.md

# overflow_restart — Sol code review dispositions (sol-code.md); decided by the orchestrator
| # | Finding | Disposition |
|---|---|---|
| V1 | major: the extractor rounds the resume up to a whole sample, so a restart 995 ns above G + w reads as exactly G + w (S4 "at or below", record G = 140 ms). | Fix: elapsed = gap-end root tick − recorded resume root tick, rounded once at the end (up, for a bound check); S4 and the record use it. Failing-first test: resume one tick after sample k, restart at k + 144 997 at 1 MS/s / 200 MHz → above the bound; T18's rounding assertion corrected. Row: the early rounding restored. |
| V2 | major: UHD 4.10 can request the restart in a call that returns partial samples and cache the overflow for the next `recv`; S9 measures from the later call and can call a trial A that should be inconclusive. | Fix (conservative): S9 measures its window from the start of the earliest call that could have requested the restart — the call before the overflow-reporting one when that call returned fewer samples than asked — or is INCONCLUSIVE when the trace cannot tell. Test: a trace with a short call then the overflow call (Sol's 10 MS/s sequence) → not A. Row. UHD path VERIFIED by source (rx_streamer_impl.hpp, rfnoc_rx_streamer.cpp); the timing INFERRED. |
| V3 | major: UR-17 still promises a whole-call deadline in one-packet mode; with two channels UHD waits up to one timeout per channel (get_aligned_buffs.hpp), so a Stop/start can be late by up to one more wait. | Fix the text: UR-17/UR-25 state the bound per channel (a call with c channels can take up to c waits), INFERRED for the sequence; no change of w or of the silence rule. Add a FakeDevice test with staggered channel delivery only if the fake already supports per-channel delay; else state why not. KL-15's draft gets the sentence (orchestrator). |
| V4 | minor: the fake's restart `+ wait` can overflow i64 near the end of time. | Fix: checked arithmetic; validate before changing stream state (both the scripted and the reader-behind branch); a test at `i64::MAX − 28 500 000`. |
| V5 | minor: S9's stop-pair check accepts one stop. | Fix: require both stops; a test with one; T5b arms `RestartOvertakesStop` or its comment stops claiming the premise. |
| V6 | minor: the 2026-11-30 archived overflow row (73.542 ms, old estimator) enters the G comparator as a measurement. | Fix: keep it as a historical observation but exclude old-estimator overflow rows from the current G comparison (mark by the record's estimator/commit, not by value); a test. |
| V7 | minor: UR-18 calls G the full bound; `FakeFault::Overflow` doc; the 2026-12-02 README correction misstates the old estimator. | Fix the three texts (the old estimate = capture's first sample + configured pre-stall delay + stall duration). |
Notes accepted (G stays provisional until the corrected bench run, as KL-15 says). Re-check after the fix: Opus + Terra (two majors in the tools' verdicts).

---- recheck-sol-dispositions.md

# overflow_restart — re-check dispositions after the Sol fix round (recheck-sol-opus.md "O", recheck-sol-terra.md "T"); decided by the orchestrator
V1–V7 closed (V7 except T's line-27 summary). No major; minor-only fixes, no further re-check.
| # | Finding | Disposition |
|---|---|---|
| W1 | O m1: "up to c waits" is not a bound: a misaligned channel makes UHD fetch again with a fresh timeout (get_aligned_buffs.hpp:100-127). | Fix UR-17/UR-25: VERIFIED is "a fresh timeout per fetch, per channel, and again when channels are misaligned"; no whole-call bound; the sequence INFERRED. KL-15 draft follows (orchestrator). |
| W2 | O m2: `S9_NO_REQUEST` decided before the A/B branch, turning a B trace INCONCLUSIVE. | Fix: the check only in the A branch; UR-34's sentence narrowed to cell A; a test with a B trace lacking `request_samples`. |
| W3 | O m3: one-stop check before the resumed check gives the wrong reason. | Fix the order; a test pinning the RESUMED reason. |
| W4 | O m4 / T m: UR-17 and UR-34 carry rationale and test-infrastructure history inline. | Fix: rule text only; the reasons go to spec 18's Changes row (and test-plan §12). |
| W5 | T m: spec 18's UHD evidence summary (line 27) still implies the overflow is returned before the restart request. | Fix the summary to the cached-overflow sequence. |
| W6 | O note: the S9 output row does not say which call the window was measured from. | Fix: add `requested_ns` (the start of the call the window counts from) to the S9 row. |
| W7 | O notes: records from commits between 2a1e3d78 and the fix; unchecked i128 products; a spent fault after a failed fake overflow. | Accepted: no such record is checked in and `place_measurement.py` flags it; the others are unrealistic. |

---- recheck-w-dispositions.md

# overflow_restart — W-round re-check dispositions (recheck-w-terra.md); decided by the orchestrator
| # | Finding | Disposition |
|---|---|---|
| X1 | major: the block-500 Run and T16 substitute the exact bound before the D5 verdict, so a looser bound (e.g. the packet's 144.996 ms instead of the block's 143.5 ms) passes; U1's Run-to-verdict check is open. | Fix: keep the Run's own trial (its recorded packet and block) and judge it shifted to the literal bound − 1 µs ("at or below") and + 1 µs ("above"); the bound is a literal in the test, not recomputed by the code under test. A wrong bound in the code fails one side. Same in T16. |
| X2 | minor: the ±25 ns allowance has no demonstrated bound (the fake's Authority and device floor time from different anchors; the record is not an early wake). | Fix: tolerance = less than one sample period at the Run's rate (the device restarts on the sample grid), named in one helper with a `shortcut:` comment that cites the two anchors (authority.rs) and the upgrade path (one anchor for the fake's Authority and device). Rows still killed (OVR-11 ≈ 300 ms off; OVR-30/31 by completeness). |
| X3 | minor: the measurement record's text still states the sample-rounded formula. | Fix the text to the root-tick difference rounded once. |
| X4 | minor: W4 incomplete — UR-17 still carries UHD evidence and rationale, UR-34 the cached-overflow rationale. | Fix: rule text only in UR-17/UR-34; evidence and reasons into §2 or the Changes row. |

## Re-check of X1–X4 (recheck-x-terra.md); decided by the orchestrator
- X1: closed by the orchestrator against Terra's "not fully closed". The Run's trial keeps its recorded packet and block (which decide the bound) and only its `restart_ns` is set to the literal bound ± 1 µs, as disposed; the Run's own `restart_ns` is checked separately against the exact value within one sample. The unshifted value sits at the bound within the fake's 5 ns clock artefact, so judging it unshifted would make the verdict depend on that artefact (note 51). Terra confirms both wrong-bound mutants fail. No further re-check (AGENTS §9: one re-check per fix).
- X2: accepted as a recorded `shortcut:` (tests only; no row survives inside it, per Terra). X3, X4 closed.
