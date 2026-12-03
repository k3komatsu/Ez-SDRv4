# 8b-5 — dispositions of every finding (decided by the orchestrator unless marked owner), verbatim except local paths

---- fable-dispositions.md

# 8b-5 — Fable 5.2 design review dispositions (2026-12-03)

Fable: no majors, direction C stands (owner Q1–Q5 unchanged). Cost: one subagent run, ~208k tokens, 34 tool calls, 7.8 min.
Caveat recorded: Fable opened the draft before writing its own scenarios.

| # | Finding | Disposition |
|---|---|---|
| m1 | 8b-5b differential sketch: `args: ["type=fake","type=fake"]` alone is refused by D-4 (device 1 sources default internal). | Adopted (orchestrator): the UHD side of the differential sets `clock_source`/`time_source` `["internal","external"]`. |
| m2 | S6, S9, S10, S11 pass on a one-device layout; S7, S8 repeat shared `channels.rs` tests. | Adopted (orchestrator): sequences S1–S5, m3, S6 (pins the KL-16 sentence). |
| m3 | Missing: a device no element names (`devices: 2`, `rx: ["1:A:ubx:0"]`) must be admitted, as UHD does (`fake.rs:6902`). | Adopted (orchestrator): sequence S12. |
| m4 | Loss: the Mock stops every device at the loss instant; healthy USRPs transmit ~10 ms longer (KL-49). | Owner (KL wording): one clause in the KL-16 line. Asked after the pending #73 question. |
| m5 | Shared RM-28 refusals say "timekeeper", never the `devices` key. | Adopted (orchestrator): MR-2's spec text names the key; refusal texts unchanged, no code. |
| m6 | KL-14 workaround reads as "declare 10"; nothing checks the declared speed. | Owner (KL wording): "use the 10 GbE port and declare it". Asked with m4. |
| notes | KL-15 P3 wording overstates what was measured; one step, not two landings; risky or not. | P3 wording corrected in the brief (orchestrator). 8b-5a+5b land as one squashed step (already the plan). Kept **risky** (orchestrator): it moves the boundary between the Mock and the hardware it stands for (AGENTS §9 step 1), so a test plan and Sol's plan review stay, but over the trimmed sequences. |

---- plan-dispositions.md

# 8b-5 — Sol test-plan review dispositions (2026-12-03; decided by the orchestrator)

All adopted (no owner decision is touched; KL texts stay with the owner).

| # | Finding | Disposition |
|---|---|---|
| M1 | S4/S12 fixtures with empty layouts fail on correct code (`MR-2: the layout names no front end`). | Adopted: S4 uses one front end on device 63 (and the same layout for the 65 refusal); S12 keeps device-1-only and adds `devices: 3`, one front end on device 0, a valid three-entry shared list. |
| M2 | Mock EA-7d twin refused at assembly (four one-entry lists in `default_profile`). | Adopted: drop the four optional keys or give each two entries; keep the exact Validate-stage and RM-39 key assertions. |
| M3 | S6 compares in the wrong domain and misses a common delay. | Adopted: drain each port once, two blocks, each header on its own stream clock, both first headers convert to the requested nonzero T0 on the shared root; pin ratios and a nonzero ramp value. |
| M4 | Differential can agree on a shared wrong answer. | Adopted: expected RM-31 key/reason on device 1 slot A, expected applied values, presence of every compared capability, a distinguishable board on one device, asymmetric `link_gbps` with the 100000000 cap. |
| minors | S7–S11 coverage partial (S7 → differential; S10 delivered-block check; S11 c0→c1 case); `devices: 1` equivalence; `args`/`clock_source`/`time_source` refused individually at N=2 and UHD refusing `devices`; a positive N=2 Session (Arbitrary root, binding body, no device section); a positive same-device pair at N=2; mutation rows (drop -7 as redundant with -3, anchor whole devices-only chain, preserve or re-anchor P16); spec: MR-6 item 4, MR-2 closing sentence, EA-7d test reference. | Adopted. S10/S11 strengthenings are small additions to the existing tests. |
| notes | Staging: after fixes 8b-5a stands alone; 8b-5b adds differential + Session test + spec reference. Open questions resolved by Sol (no Authority, `FakeDevice::bundle_on`, `[200000000,200000000]` valid, `Scalar::try_from(2.0)`). | Agreed. |

---- recheck-dispositions.md

# 8b-5 plan v2 re-check (Terra alone; decided by the orchestrator: the fixes were fixture corrections, AGENTS §9 "small fix")

| # | Finding | Disposition |
|---|---|---|
| R1 | Major: S12 differential reuses the CBX device-1 fake with a UBX layout; correct code refuses. | Adopted: S12's differential uses a fresh device-1 UBX fake with a matching RX/TX layout (the CBX case stays in its own fixture). Failing-first where practical. |
| R2 | S10: `headers()` drains the port; keep the drained headers for both assertions. | Adopted. |
| R3 | S11: the c0→c1 case must use `devices: 2` with the channels on different devices to support "across devices". | Adopted. |
| — | M1–M3 closed; rows plausible; 8b-5a stands alone (plan-level). | Noted; anchors are checked after formatting, P16 kept matching. |
No second re-check; the first sub-step review checks R1–R3.

---- review-5a-dispositions.md

# 8b-5a sub-step review dispositions (Opus review-5a-opus.md "O", Terra review-5a-terra.md "T"); decided by the orchestrator
No majors. Minor-only → fixed without re-review (AGENTS §9).
| # | Finding | Disposition |
|---|---|---|
| A1 | T1: S6 does not assert the second header is one first-block length after the first, on both streams. | Fix. |
| A2 | T2/O1: spec 09 Changes row says RM-32 is judged per device; it is the sum over devices vs the slowest link. | Fix the row. |
| A3 | O2: RM-39 *Test:* line lost its comma separator. | Fix. |
| A4 | O note: MR-2 states the `args`/`clock_source`/`time_source` refusal twice. | Fix: once (AGENTS §2). |
| A5 | O note: KL-16 Evidence lacks MR-20 for the loss line. | Fix: add MR-20 to Evidence (owner text unchanged). |
| A6 | O note: two new tests named in no *Test:* line. | Fix: name them in MR-21 / MR-31 *Test:* lines. |
| A7 | O note: `devices_binding` rebuilds what `binding("x3xx")` builds. | Fix if it is a small change (build on `binding("x3xx")`); otherwise leave with a one-line reason. |
| — | O note: MR-6 item 4 repeats RM-39 text, as it already does for RM-32. | No change (existing pattern). |

---- sol-code-dispositions.md

# 8b-5 Sol code review dispositions (sol-code.md); decided by the orchestrator unless marked owner
No majors. Minor-only → fixed without re-review.
| # | Finding | Disposition |
|---|---|---|
| C1 | Differential misses layout order ≠ device order (RM-31 pairing by channel number would pass). | Fix: reverse the RX list in the existing cases, TX in device order; TX c1 on device 1 must refuse RX c0 on that device. |
| C2 | Two-device overflow test passes if the peer stops delivering; stream 0 on device 0 hides "lowest device" vs "lowest running stream". | Fix: swap devices in the layout; check the peer delivers contiguous sample indices across the fault (drain in stages). |
| C3 | Alignment test misses a wrong SampleClock origin; second-block check uses rx0's first-block length for both. | Fix: assert each origin is T0 and each first header at tick 0; each port's own first-block length. |
| C4 | MR-6 hides which requested key is refused (RM-30 attribution); SB-23 carries illustrative `instances`/`addrs` spellings. | Fix: MR-6 cites RM-30's attribution and leaves error strings to their rules; SB-23 states the Kernel rule and points to MR-2. |
| C5 | KL-16 "sample-aligned" needs "at equal rates" (different rates share the first-sample instant only). | **Owner** (KL wording). |
