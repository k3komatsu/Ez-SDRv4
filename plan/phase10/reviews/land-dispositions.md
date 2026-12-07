# Phase 10 stages B–D1 landing on main after #74 — dispositions (2026-12-07)

The stages B, C, C′, C″, C″-2 and D1 were committed on the lane-2 branch and closed their reviews there (records: `b-*`, `c-*`, `cp-*`, `cpp-*`, `cpp2-*`, `d1-*` here). #74 (host sc16) landed on main first (`3007730a`); the branch was squashed and rebased on it. Brief: [land-brief.md](land-brief.md). Implementer: a Claude Sonnet subagent; review: Gemini 4 Neon alone ([land-neon-review.md](land-neon-review.md)): the change fixes tests and writes text deferred to the landing, no production behaviour changes.

## Part A — the seven tests the rebase broke (root causes, all in tests)

| Test(s) | Cause | Fix |
|---|---|---|
| `v58_09_…` (pdu_path) | values now `D(Q(x))` on the 1/32767 grid | expected values from `D(16384)`, `D(32767)`; magnitude bound 2.2e-5, under one grid step |
| `nx_11_…` ×2 (uhd_component_actions), `nx_04_…` (uhd_reactor) | `FAKE_LEVELS` ping amplitude 2 saturates under sc16, so a tone's power falls under the threshold on some samples; the FakeDevice's ramp is the wrapping i16 code (power up to 1.00006) | `FAKE_LEVELS` ping 1.08, pong 0.54, threshold 1.085, tone start phase 22.5° (largest component 0.998, power 1.166 on every sample); `fake_ramp_at` through `cf32_from_iq` of the i16 code |
| `uhd_d1_…` ×3 (uhd_pdu) | KC-9: the `carrier` fixture's unused `pong` tone and `pong(0, "pong")` shared an input id | `carrier` no longer declares the unused PONG; PING levels (1.0, 0.6)/(1.0, 1.0), class threshold 1.7 |

## Part B — deferred text: `EventKind` doc "seven"; 13 schemas regenerated; design/02 SC-4, SC-33, SC-34, §8, §9, §11, Changes; Vision §19, §21, §23, §28 and a revision row.

## Part C — KNOWN_LIMITATIONS: KL-24 rewritten (two drafts merged), KL-53 (one data thread) and KL-54 (a PDU or a component's decision cannot leave the graph) new. Owner approved KL-54's wording on 2026-12-07; KL-24 and KL-53 follow the drafts the stage dispositions record.

## Neon review

| # | Severity | Finding | Disposition |
|---|---|---|---|
| 1 | minor | KL-53 says a miss measures one `step`; since stage C NX-10 measures the component's whole turn (`on_timer` calls and `step`); the KC-21a sentence omitted an Action to the slow component's own Executor | adopted: KL-53 says "turn" and "any Executor (the slow component's own included)" |
| 2 | minor | Vision §29 lists six Kernel kinds, without `COMPONENT_ACTION_REFUSED` | adopted |
| 3 | minor | comments in uhd_reactor.rs, hold/mod.rs, reactor/mod.rs still give the pre-#74 levels or the ramp's peak as 1.0 | adopted (1.00006, 0.29, `FAKE_LEVELS`); uhd_pdu.rs "unchanged" (note) too |
| 4 | minor (maintainability) | the FakeDevice ramp formula is copied at 9 sites; the sc16 grid check is in two tests | not adopted here (decided by the orchestrator): eight of the copies predate this change (#74) and the production function is private; to the Phase 8-end review of code and test architecture (handoff §2) |
| n | note | design/02 §9 coverage row for §28 lacks SC-33, SC-34, which Vision §28's Normative line cites | adopted |
| n | note | `pong_power`'s 0.05 tolerance is now 17 % of 0.29 | no change: a sanity check after `analyse`; `on_target` and the delay are the verdict |

Comment and text only; `rules.py` 0 problems, `cargo fmt --check` clean. Before the review: workspace tests 4428 passed / 0 failed; the 16 mutation rows whose killers changed were killed.
