# B3′ — dispositions of Sol's code review (sol-code.md), decided by the orchestrator

| # | Finding | Disposition | Who |
|---|---|---|---|
| M1 | Stop completion counts any EOB (a failed close, a recovery EOB between the open check and the Stop); poll granularity; integer ms | Adopted: count only successful EOB sends, stamped on the probe's clock; completion = first successful EOB stamped at/after the Stop's submission; compare ns against 1 s | implementer |
| M2 | A silent successor after a restart passes | Adopted: a quiet-safe receive-sample counter in the probe; each cycle's successor must show samples before the next cycle (and before the Stop); a rehearsal with a successor that only times out | implementer |
| M3 | Unreadable trial hides counter failures; a panic in the shared Run helper skips the verdict | Adopted: counter/refusal failures always judged; only the Stop time and policy become unreadable; `b3_run` catches a trial's panic as a stop, so the verdict line is always printed | implementer |
| M4 | `--star` PASS with a stale handle-0 lock | Adopted: re-read both locks after the edge observation; with `--star`, PASS needs 1,1 | orchestrator (sync_check.c) |
| M5 | `s6stop` treats a failed docker query as TX off | Adopted: s6stop checks each docker call's status and prints `S6 TX stopped` only on a successful empty listing; otherwise `S6 TX STATE UNKNOWN` and the procedure stops | orchestrator (bench.md) |
| m1 | Retries read stale log names; E-2 compares against E-1 levels that may be skipped | Adopted: newest log via `ls -t`; E-2 takes its own floor | orchestrator |
| m2 | Quiet probe still appends to control_log on every receive; missing schedstat discards policy; missing threads print 0 | Adopted: quiet skips the control_log push for rx_recv/tx_send; wait optional; missing threads print `none` | implementer |
| m3 | `cycle_keys` duplicate; startup repeats `await_tx` | Adopted: remove cycle_keys (its test asserts the driver's own keys instead), reuse `await_tx` | implementer |
| m4 | Anchors TXPB3-34/39 longer than needed; TXPB3-33 can survive if the EOB arrives before the first poll | Adopted: shorten; make the 33 killer deterministic or retarget | implementer |
| n1 | `common::ms` uses the fixture's 200 MHz literal | Adopted if the trial can read the device's master clock rate in one place; otherwise note | implementer |

## Re-check (Opus recheck-opus.md, Terra recheck-terra.md) — decided by the orchestrator
| # | Finding | Disposition | Who |
|---|---|---|---|
| R1 | M1 still open: (Opus) after a failed Stop close the reopen's 4-sample flush counts as the close → PASS; (Terra/Opus) an underflow's recovery close between stamp and submission counts, or one between the open check and the stamp leaves the Stop no close → false FAIL | Adopted: completion = first fully accepted send of class `Close` (`probe_device.rs` SendClass) entered at/after the stamp **with no payload send entered after it**; a `tx_resume` (recovery) observed after the open check makes the trial's Stop time unreadable (INCONCLUSIVE for that part); rehearsals: a short Stop close → `none` → FAIL; a recovery close then payload then the Stop's close → attributed to the later | implementer |
| R2 | M2 partly: a successor that delivers one block then times out passes | Adopted: a quiet-safe received-sample counter in the probe; per cycle the delivered fraction of rate × interval; a cycle below 0.5 FAILs naming it (threshold INFERRED, stated in the line); print the minimum fraction | implementer |
| R3 | M3: panic rehearsal panics before the Run starts | Adopted: a rehearsal that panics after the repeat started and shows the fake's transmit closed after the catch | implementer |
| R4 | TXPB3-49 killer not deterministic; `< 500 ms` wall bound in a rehearsal; silent rehearsal's margin to the 1 s loss bound | Adopted: deterministic killer (drive the manual clock), drop the wall bound, widen the margin | implementer |
| R5 | `--star` gate and `s6stop` have no default-suite check | Adopted for `--star`: a pure `star_ok` in sync_check.c with selftest cases. `s6stop`: checked by hand with a stub docker (Opus); bench shell is not in the suite — note | orchestrator |
| R6 | bench.md A2: old line form, grep misses `B3 stop`, INCONCLUSIVE after a stopped run needs a power-cycle; `ms_text` doc says 3 decimals | Adopted: bench by orchestrator after the field names settle; doc comment by implementer | both |

## Re-check 2 (recheck2-opus.md: R1–R3 closed with minors; recheck2-terra.md: R1, R2 open) — decided by the orchestrator
Design kept (Opus closed R1 with the `tx_resume` guard; Terra's remaining R1 path needs the timing section cut, which the bench profile's 100 000 rows make unlikely but the code does not check). Fix round 3, small:
| # | Finding | Disposition | Who |
|---|---|---|---|
| S1 | (Terra R1) `timing`/`applied` read with `section_unchecked`; a cut section hides a `tx_resume` | Adopted: any omitted row in a section the trial reads (`omitted_rows`) makes the Stop time unreadable (INCONCLUSIVE part), with the omitted kinds in the reason | implementer |
| S2 | (both, R2) last interval too short to judge; one block then silence passes | Adopted: the cycles end so that the last restart has at least one full step before the open check, and the last interval is judged like the others | implementer |
| S3 | (Opus m1) `tx_resume` guard unpinned | Adopted: a hook after the open check arms an underflow; assert the reason text; a row on the guard | implementer |
| S4 | (Opus m4) `abandon` close credited as the Stop's | Adopted: a `tx_close`/abandon reject row from the open check on makes the Stop time unreadable, same pattern as S1/S3 | implementer |
| S5 | (both) `< 500 ms` wall bound still at fake.rs:11745 | Adopted: remove | implementer |
| S6 | (Opus m6) recovery rehearsal accepts INCONCLUSIVE or FAIL | Adopted: assert the reason never names `stop_to_tx_end_ms` | implementer |
| S7 | (Opus m5) bench wording 「Stop の直前に」 | Adopted: 「開いている確認の後に」 | orchestrator |
After this round: Terra alone re-checks (small fix), then the gate.
