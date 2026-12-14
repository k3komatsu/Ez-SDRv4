# #146 — dispositions (orchestrator, 2026-12-14)

Raw reviews, reports, plant logs and row runs: `~/.cache/ezsdr-fixes/2026-12-13-i146/` (outside the repository). Design: [58](../58-booking-record-index.md). Risky step (the booking record both Providers use, under the UHD Module's lock). Lane 1 of two parallel lanes (lane 2: #149, then #145). Promise: no answer changes; only the cost of each call. The 2026-12-12 treap attempt (`work/i146`, not landed) failed on three behaviour differences; this step first strengthened the oracle (B0).

## Findings by source and severity
| Stage | Reviewer | Verdict | Majors | Disposition |
|---|---|---|---|---|
| B0 (oracle: #147 A's record as `old.rs`, the `shadow` pair, the differential) | Neon (three re-checks) | FAIL, FAIL, PASS | probe budgets, clones restarting counters, large records left unprobed | fixed in three rounds (test-only); reach mutation 173/173 |
| Design (step 0) | Fable 5.2, GPT-6.3 Astra, Neon | sound with changes / unsound as drafted, keep (b) / sound with changes | several | Revision 1; owner chose (b) |
| Test plan | Sol 6.2, Neon | FAIL, FAIL | 4, 7 | Revision 2; re-check Opus PASS (one condition), Neon FAIL (2 narrow) → dated text fixes (J4 weak form, the first hop counts) |
| B1 (joined pieces in a deque) | Opus, Neon | PASS, FAIL | 0, 2 | per-call cascade bounds; the shadow's "small" by pieces too; Neon PASS |
| B2 (the index alone) | Opus, Neon | PASS, FAIL | 0, 5 | counts, progress assert, cap count, wider model generator; one window slot (I146-28 equivalent); Opus + Neon PASS |
| B3a (the record on the index) | Opus, Neon | PASS, FAIL | 0, 4 | differential at STEPS 1, W6 workload, exact overhang tests, rows; B3b's tests moved in; Neon PASS |
| Full lists (e23efd71, after the oracle was removed and the branch rebased) | — | 5953/5953 | — | — |
| Code (e23efd71) | Astra, Neon | FAIL, FAIL | 2 (cost), 2 (tests/rows) | Astra M1 (a late finite abandon moves up to P points in one call) and M2 (a seek per 33 short-gap heads) accepted as named costs in design §3.7, pinned by tests; Neon's and the minors fixed; Neon re-check |

No reviewer found an answer that differs from #147 A's record. Mechanism: none (a cost, not a correctness failure; see the issue's `mech: none` comment).

## Owner decisions
- Direction (b), one augmented treap over chains and ended regions keyed by start (2026-12-13).
- Two Claude subagents in lane 1 at once (2026-12-13).

## Orchestrator decisions
- The skip reaches the record at B3a (no switch to hold it off); B3b's tests moved into B3a, so B3b was empty.
- B2.1 runs 200 × 1 000 operations (the planned 200 × 2 000 took 214 s), with the edge coverage asserted directly.
- Astra M1/M2 named, not changed (above).

## Left for later
- #153 (found in the design review): a UHD dispatch move books an end the clock cannot represent.
- What stays linear (design §3.7): crossing k short gaps, halts, a late finite abandon (once per point), MockRadio's per-step reads.
