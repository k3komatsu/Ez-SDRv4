# 8b-2 — review dispositions and counts

Step 8b-2 (the N = 1 device `Bundle`, design [01-device-bundle](../01-device-bundle.md) §13) was risky (FFI, a lifecycle, the boundary between the FakeDevice and the X310). Briefs: `8b2-brief.md`. Test plan v2: `8b2-test-plan.md`. Owner decisions and the plan re-check dispositions: `8b2-decisions.md`. The raw reviews stay outside the repository (`~/.cache/ezsdr-fixes/2026-11-21-8b2/`). Every disposition below was decided by the orchestrator unless it is marked owner.

Implementers:
- 8b-2a: Sonnet driving Go DeepSeek. Sonnet wrote the production code; DeepSeek wrote the round-1 tests and rows.
- 8b-2b: Sonnet driving Go DeepSeek. DeepSeek wrote the tests and rows.
- 8b-2c and the whole-step fixes: Sonnet alone (owner 2026-11-21, a comparison).

## Test plan

| review | verdict | findings | disposition |
|---|---|---|---|
| Sol, v1 | FAIL | 7 major | v2 written; see below |
| Terra re-check, v2 | FAIL | 2 major | adopted; amended v2 without another re-check (AGENTS §9 step 3) |
| Opus re-check, v2 | FAIL | 2 major | adopted; amended v2 without another re-check (AGENTS §9 step 3) |

Sol's seven v1 majors:
1. Sub-steps that could not stay green.
2. A9 missing the getter lock and the error-read window.
3. A10 accepting a broken setter.
4. The fake PPS passing on the wrong clock.
5. A shared last-lost slot pairing the wrong index.
6. UR-2 promising an error the step could not establish.
7. UR-29 contradicting C4.

The two re-check majors:
- A re-wrap dropping the device stamp. Fixed by building every production `DeviceError` from another with `..e`.
- No killer for a constant index at a site. Fixed by having every error site call `publish_loss(&error)`, a two-leaf interleaving through publication.

## 8b-2a: leaf PPS methods, the `Bundle`, the UHD loss classifier

Sub-step review:
- Terra: FAIL, 2 major, 1 minor.
- Opus: PASS, 8 minor.

Terra's majors, both adopted:
- The receive-silence attribution was not tested through its caller. Fixed with a two-leaf silence test at the real timeout site.
- The PPS helper could fail correct hardware after a scheduling delay. Fixed with bracketed windows: a missed window gives `Missed`, three retries, then `Inconclusive`.

Narrow re-check rounds 1–8 (Terra and Opus side by side):

| round | Terra majors | Opus majors |
|---|---|---|
| 1 | 2 | 0 |
| 2 | 1 | 0 |
| 3 | 2 | — |
| 4 | 2 | — |
| 5 | 1 | — |
| 6 | 2 | — |
| 7 | 2 | — |
| 8 | 0 | — |

Rounds 1–2:
- The channel lookup hid a device loss behind a "no channel" error. Fixed with a channel map built at construction and re-read after `set_subdev_spec`.
- The PPS test passed an ignored setter. Fixed by arming at the latch + 1000.25 s, with a negative control.
- A failed count refresh was cached as zero.

Rounds 3–7 found UHD `lost` answers observed at one point while the native handle was freed, or the device left unmarked, at another:
- A count read after construction.
- A lost `set_subdev_spec`.
- A streamer open that freed the streamer before the `Bundle` marked the loss.
- Streamer allocation.
- Runtime streamer errors.
- The master-clock read in `open`.
- An ignored `pp_string` code.

Each was adopted. Rounds 5–7 closed the class structurally rather than site by site:
- One classifier, `check_with`, sets the shared lost flag for control, allocation and runtime calls.
- The `Bundle` marks every leaf on any lost answer.
- `open` keeps the handle on a lost clock read.
- `describe` classifies `pp_string`.
- A source-scan test pins that every `uhd_*` return code reaches a checker.

The minors (measurement-guard latching, verdict arithmetic overflow, scan precision, rehearsal coverage) were adopted. Round 8 (Terra) passed.

Deferred to later steps, decided by the orchestrator:
- 8b-4: remove the single-leaf fallback for never-opened streams; re-read the named device's channel counts after `set_subdev_spec`; decide what an `args` element addressing several boards (`addr0=…,addr1=…`) does.
- 8b-3: align the `Scripted`/`ProbeDevice` doubles' PPS clock with their scripted `time_now`.
- When touched: `UhdDevice::channels` ignores UHD's return code at construction. It is harmless for a direction that maps no channel.

## 8b-2b: per-device binding lists

Sub-step review:
- Terra: FAIL, 1 major, 2 minor.
- Opus: PASS, 3 minor, 6 notes.

| finding | disposition |
|---|---|
| Terra major: `[["x"]]` is refused by the Kernel's profile parse (SB-21) without naming the key | downgraded to minor: still refused before the open, and naming it needs a Kernel `Value` change. The test asserts refusal before the open and SB-21 instead of serde's wording |
| Opus m1: an indexed `clock_source0=` slipped past the check | adopted: the key matches with a trailing board index |
| Opus m2 / Terra: the shared `Bundle` was unpinned | adopted: `ur_06_the_provider_and_the_authority_share_one_bundle` |
| Opus m3 / Terra: spec text | adopted |
| n4 (`place_measurement.py` self-test input), n5 (duplicate helper) | adopted |

The refusal texts are the owner's: approved 2026-11-21, with two changes. The length-mismatch text names `args`' count, and the device count is checked before the source lengths.

## 8b-2c: per-device Manifest rows, `rx_segment.channels`, the device named in loss reports

Sub-step review:
- Terra: FAIL, 1 major, 1 minor.
- Opus: PASS, 6 minor, 6 notes.

| finding | disposition |
|---|---|
| Terra major: nothing protected the `clock_lost` row being booked before `CLOCK_LOST` is emitted | adopted: a probe-time test and the swap row N8B2C-17. A missing test |
| Opus m1–m3: spec text | adopted |
| Opus m4: `starts_with` replaced the panic tests' whole-message pins | adopted: whole-message comparison |
| Opus m5: one helper instead of five copies | adopted |
| Opus m6: a doc comment | adopted |
| Note: a constant-device row | adopted: N8B2C-18 |
| Note: `c2.rs` panic simulated with `Some(0)` | adopted: `None` |

Terra's narrow re-check of the fix: PASS. The owner's 2026-11-21 decisions bind the shapes: `time_check: null`, and a loss row's `device` is `null` when unknown.

## Whole step

Full mutation lists before Sol (0fec1916): 3612/3616. Besides G09 (known), three rows were broken across the sub-steps:
- N47S4-14 and phase7 B40 failed to compile. Both were retargeted to the new `device_lost(device, message)` call with the same intent.
- phase7 B33 survived. Its killer became `ur_29_a_silent_stream_is_a_lost_device`, the path where the Provider finds the loss itself. Where a call answers lost, the classifier and the `Bundle` already mark the device.

Sol code review: FAIL, 1 major, 2 minor, 1 note. All adopted.

| finding | disposition |
|---|---|
| Major: the hardware PPS check (A10) passed a setter that resets `time_now` before the edge and then arms correctly | `time_now` is read before the arm and in the pre-edge window, within the host-time bracket ± 50 ms. FakeDevice rehearsal `ArmFault::resets_the_clock`; row N8B2D-2 |
| Minor: the FakeDevice lost a pending arm across an edge | one host timestamp (`fold_at`) |
| Minor: the FakeDevice latch overflowed | checked arithmetic, an out-of-range error |
| Note: N8B2A-21 duplicated N8B2C-9 | N8B2A-21 retired |

Re-check of the fix:
- Opus: PASS, 2 minor.
- Terra: 1 minor, the saturated latch.

Both minors were adopted: checked arithmetic on both paths, an error instead of a plausible false latch, and A10's doc names the clock check.

Pre-landing gate (rebased on d55c5bb6, before the 2026-11-30 bench): PASS, mutation 3661/3662 (G09). The landing gate runs again after the day-1 records are placed.

## Counts

| source | major | minor | where |
|---|---|---|---|
| Sol (plan v1) | 7 | — | test plan |
| Terra + Opus (plan re-check) | 2 + 2 | several | test plan |
| Terra (2a, rounds 1–7) | 2 + 12 | about 8 | code |
| Opus (2a and re-checks) | 0 | about 12 | code |
| Terra / Opus (2b) | 1 (downgraded) / 0 | 2 / 3 | code |
| Terra / Opus (2c) | 1 / 0 | 1 / 6 | code |
| Sol (whole step) | 1 | 2 | code |
| re-checks of the Sol fix | 0 | 2 | code |

Mechanisms, matched against `plan/maintenance/failure-mechanisms.md`:
- **New, `loss-observed-apart-from-mark`.** A UHD answer that reports a lost device is observed or classified at one point, while the native handle is freed or the device left unmarked at another. Seven code findings in 2a rounds 3–7, plus round 1's cached zero count. It reached three findings within one step, so the design question was asked in the step itself, and its answer is the structure above: one classifier sets the shared lost flag at the FFI boundary, the `Bundle` marks every leaf, and a source scan pins that no `uhd_*` code bypasses the classifier. No open bug remains of this mechanism.
- **`failure-collapsed-into-value`:** two findings, the ignored `pp_string` and `num_channels` codes (also counted above). One is closed; `UhdDevice::channels` is deferred, as noted under 8b-2a.
- **None:**
  - Missing or weak tests: Terra 2c, Opus m2 and m4, the PPS helper windows.
  - Spec text that went stale.
  - Rows broken across sub-steps.
  - The PPS setter check (a test oracle too weak, not a design mechanism).
