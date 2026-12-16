# #155 brief rev 2 — device time range-checked at connect (UR-40); the transmit path's instant reads proven under it (2026-12-16)

Issue: #155, split from #153 (`i153-design.md` §8). Base `4c9a2f46`, branch `work/i155`. Rev 2 answers Neon's plan review (FAIL:
`~/.cache/ezsdr-fixes/i155/plan-review-neon.md`) under the **owner decision of 2026-12-16** (issue #155): the device time is range-checked once,
where it enters, at connect. Result: one new refusal at connect (UR-40); then **every listed site is PROVEN (a)**; none is REACHABLE. The other edits are comments.

## 1. Risk

**Risky** (AGENTS §9 step 1): a new refusal at connect, on the fake/hardware boundary (`DeviceAuthority::new`). Hardware assumptions: a real device's time
at connect is in `[0, 1.1 s)` (immediate set: `authority.rs:393`; one-edge set: `set_time.rs:161-162`) and a follower's within 10 ms = 2 000 000 ticks
of device 0's bracket (`set_time.rs:164-166`), so no real device trips UR-40 (VERIFIED from the code; INFERRED for the X310's counter after the set).

## 2. The check (UR-40) — exact code (`crates/ezsdr-radio-uhd/src/authority.rs`)

After `const FIRST_ANCHOR` (line 48):
```rust
/// UR-40: the device times `DeviceAuthority::new` accepts at connect, in root ticks.
const DEVICE_TIME_RANGE: std::ops::RangeInclusive<i64> = -2_000_000..=1 << 62;

/// UR-40: a device time at connect outside [`DEVICE_TIME_RANGE`] refuses the Authority.
fn device_time_in_range(tick: i64) -> Result<(), String> {
    if DEVICE_TIME_RANGE.contains(&tick) { Ok(()) } else { Err(format!("UR-40: the device time at connect is outside the supported range: {tick}")) }
}
```
In `new`, immediately before `bundle.set_time_setting(check.map_or(TimeSetting::AtOnce, TimeSetting::Passed));` (line 508):
```rust
        // UR-40: device 0's time at the first anchor and each follower's, read once now, lie in the supported range.
        device_time_in_range(lock(&authority.time.anchor).device)?;
        for i in 1..bundle.len() {
            device_time_in_range(bundle.time_now_of(i).map_err(|e| format!("UR-7: device {i}: {e}"))?)?;
        }
```
- **Which read:** device 0 — the anchor `new` returns with (real clock: `new`'s own read, line 407; manual clock: `uhd-clock`'s exact first read, which
  replaced it), i.e. the value `now()` extrapolates from. Followers — one `time_now_of(i)` each, after the time set (immediate or one-edge) and after
  device 0's anchor. A failing follower read uses UR-7d's existing text `UR-7: device <i>: <message>` (`set_time.rs:76-78`).
- **Single and multi-device, Fake included:** the one path every UHD Authority takes (`ezsdr-server/src/catalogue.rs:242`); a `FakeDevice` bundle goes
  through it too. A refusal returns `Err` like the manual first-read refusal (lines 497-505): the Authority is dropped (its `uhd-clock` stops) and
  `Bundle::time_setting()` stays as cleared (no record of a procedure for an Authority not built, as `ur_07a_a_first_anchor_that_fails_after_a_passing_procedure_leaves_no_record`).
- **Refusal path:** the server returns `EA-7: <binding>: <reason>` as the Connect's refusal (`catalogue.rs:254`), as for UR-7; no new error kind.
- Sketch (2026-12-16, `/tmp` copy, removed): with this code `ezsdr-radio-uhd` (1501 + 1206) and `ezsdr-server` passed; the UR-40 tests failed on the base and passed with it.

## 3. Bounds the proofs use

- **R-N (VERIFIED, enforced):** an armed clock's `n` is `decimation(mcr, rate)` (`core.rs:1403`), refused otherwise: `1 ≤ n ≤ 2040` (`x3xx.rs:34-46`, pinned by
  `x3xx_the_decimation_set_is_the_ddc_s`); production `Clock`s are built only at `mod.rs:797-800` and `rx.rs:158`; `register(_in)` is `#[cfg(test)]`.
  `mcr = 200 MHz` (`mod.rs:344`). `busy.1 ≤ 20 001` (`SEND_CAP_MAX` + a held tail, `tx.rs:764`).
- **R-T (enforced by UR-40 + premise E):** every device time read in a Run lies in `D = [−2 000 000, H]`, `H = 2^62 + E`, where **E**, the Run's elapsed device
  ticks, is `< 2^60` (≈ 183 years at 200 MHz; the one range premise, INFERRED). So `H < 5·2^60 = 5 764 607 523 034 234 880`. `Core::now()` is
  `DeviceTime::now(root)` (`authority.rs:242-252`, never `Err` for the root, so the `i64::MIN` fallback at `core.rs:1058` is unreachable), extrapolated
  from such reads; device report ticks and `t3_floor`'s reads (`core.rs:1455-1465`) are device times. Arm: `a = now ∈ D`, `origin = lattice(a, n) ∈ [−2 000 000, H + 2039]`. `D' = [−2 000 000, H + 2039]` holds every device tick and the origin.
- **R-Δ:** any timing-envelope span as ticks, `Core::ticks(ns)` for any `i64` ns (`core.rs:1100-1102`, mcr 200 MHz), has `|Δ| ≤ i64::MAX/5 + 1 < 2^61` —
  this covers `tx_in_flight_ns`, `startup_latency_ns` and the resume margin, which `with_measurement_*` may set (`mod.rs:472-486`). The lead is 400 000.
- **F-A (`at_or_after(t)` fits)** whenever `|t − origin| ≤ 2^63 − 2040`, for any `n ≥ 1`: the quotient is `ceil((t − origin)/n)`, at most `|t − origin| + 1` in size.
- **F-I (`instant(j)` for `j = at_or_after(t)`)**: `T(j) ∈ [t, t + n − 1]`, so it fits if `t ≤ i64::MAX − 2039`.
- **L-B (VERIFIED, unchanged from rev 1):** a held finite booking `[k, e)` has `k + len` without overflow and `T(k)`, `T(e)` representable: receipt
  `control.rs:805-808` + `accept`'s checked `predicted_front` (`staging.rs:1721`, `segment.rs:195-201`); dispatch moves gate with `clock_fits` (`tx.rs:263-271`);
  nothing else moves a finite `k`. `T(k) ≥ start_up = a + Δ` (`control.rs:809`, `mod.rs:758`).
- **L-W:** a send has `1 ≤ count ≤ window_cut − next` (`segment.rs:101,134-139`), and `window_cut = at_or_after(now.saturating_add(in_flight))` is the first
  sample whose tick reaches that sum (`tx.rs:529`, `staging.rs:2434-2436`): `T(next) < now + in_flight ≤ H + 2^61 < i64::MAX` (no saturation under R-T, R-Δ).
- **L-C:** `open.next`, `device.next()`, `cursor()` are `≤ e` for a finite booking (L-B) and, for a repeat, `≤` the `window_cut` of the send that advanced
  them; a repeat not yet sent has `open.next = k`, its start, booked below the hand-over horizon and checked at receipt (`control.rs:812`), so `T ≤ now_then + in_flight + n − 1 ≤ H + 2^61 + 2039 < i64::MAX` (F-I).

## 4. Site table (HEAD lines; old §8 line in brackets) — every site (a)

| # | Site (HEAD) | Proof, per expression | Comment |
|---|---|---|---|
| 1 | `tx.rs:423` [404] `read_cut` `instant(cut)` | a transmit segment is cut only by `end_at_origin` (`timeline.rs:448-458,509-512`): `cut = 0`, `T(0) = origin` | C1 |
| 2 | `tx.rs:512` [493] `at_or_after(now)` | `now, origin ∈ D'`: `|now − origin| ≤ H + 2 002 039 < 2^63` → F-A | C2 |
| 3 | `tx.rs:529` [510] `handover_horizon(now, in_flight)` | `t = now + in_flight ∈ [−2e6 − 2^61, H + 2^61]` (no saturation); `|t − origin| < H + 2^61 + 2e6 < 2^63` → F-A | C3 |
| 4 | `tx.rs:550` [531] `instant(next)` | finite: L-B (`next ≤ e`); repeat: L-C, including a repeat not yet sent whose `next` is still its start `k` (booked below the hand-over horizon, start checked at receipt) | C4 |
| 5 | `tx.rs:571` [552] `instant(c)` | `c = device.next()`: a finite end (L-B) or a repeat's cursor before its switch opens (L-C) | C4 |
| 6 | `tx.rs:638` [619] `at_or_after(now)` | as 2 | C2 |
| 7 | `tx.rs:729` [710] `plan_send`'s instant closure | runs only when the send ends the waveform (`segment.rs:78-80,144`): at `e` → L-B | C5 |
| 8 | `tx.rs:736` [717] `busy = (instant(next), …)` | L-W | C6 |
| 9 | `tx.rs:761,764` [742,745] `instant(next − 1)` | `continuing` ⇒ `first` ⇒ `next = k`; `k − 1` is the held tail, the previous finite booking's sample `e_prev − 1` → L-B | C5 above 761 |
| 10 | `tx.rs:797` [778] `instant(next)` | L-W | C6 |
| 11 | `tx.rs:810` [792] `end = next + count` | `next + count ≤ window_cut` (L-W) | C6 above 810 |
| 12 | `tx.rs:811` [792] `first: instant(next)` | L-W (`plan.front` saturates) | — (C6 above 810 covers it) |
| 13 | `tx.rs:812` [792] `busy.1 * clock.n` | R-N: `≤ 20 001 · 2040 = 40 802 040`; `note_sent` saturates the sum (`staging.rs:1163-1165`) | C7 |
| 14 | `tx.rs:988,991` [969-972] close `instant(first)`, `CLOSE_SAMPLES * n` | `first = cursor` or `cursor − 1`: L-C; `2n ≤ 4080` (R-N) | C8 above 988 |
| 15 | `tx.rs:1035` [1016] `at_or_after(ack_tick − 1)` | `ack_tick` is a device tick (follower's included) `∈ D`, so `t ≥ −2 000 001`; `|t − origin| < 2^63` → F-A | C2 |
| 16 | `tx.rs:1150,1151` [1120-1121] `gap_turn` `instant(next)` | a paused booking's `next` is `R` from `resume_boundary` (`try_instant`-filtered, `tx.rs:257`; set by `resume_at`/`move_resume_point`, `staging.rs:1189-1201`) or, when that failed and the caller did not abandon (`tx.rs:1642-1645` returns on `UR-28: lateness overflow` before `abandon`), the handed cursor `H` (`TxBook::pause`, `staging.rs:1181-1186`) → L-C | C9 above 1150 |
| 17 | `tx.rs:1274` [1241] `at_or_after(now)` | as 2 | C2 |
| 18 | `tx.rs:1332` [1297] `at_or_after(decided_at(now, origin, lead))` | `t − origin = max(now − origin, −lead) ∈ [−400 000, H + 2e6]` → F-A (also for the unguarded call from `step`, `tx.rs:545`) | C10 |
| 19 | `core.rs:1082` `join_by` `instant(e) − (lead + allowance)` | `e` is a joinable chain's end (`staging.rs:1763,2335`; `index.rs:39-43`), a booked finite end → `T(e)` fits (L-B); `T(e) ≥ start_up ≥ −2e6 − 2^61`, so subtracting `lead + allowance` (≈ 10^6) stays `> i64::MIN` | C11 |
| 20 | `control.rs:736` `at_or_after(host_decided())` | as 18 with `receipt` | C10 |
| 21 | `control.rs:761` `ordinary_k(decided, lead, …)` | inner `at_or_after(decided)`: as 18; `instant(j)`: F-I with `decided ≤ H + 2039`; `T(j) + lead` (saturating) `≤ H + 402 078`; outer `at_or_after`: F-A | C12 |
| 22 | `control.rs:763` `handover_horizon(receipt, window)` | as 3 | C3 |
| 23 | `control.rs:768` `at_or_after(receipt)` | as 2 | C2 |
| 24 | `control.rs:798` `at_or_after(receipt + window + lead)` (saturating) | `≤ H + 2^61 + 400 000 < i64::MAX`, no saturation; F-A | C3 |
| 25 | `control.rs:812,829` `at_or_after(receipt)` | as 2 | C2 each |

Also checked: `tx.rs:1592` `tick − clock.origin` (unlisted; Neon) — both in `D'`, difference `< 2^63` → comment C13; `tx.rs:1272` `k + len` — L-B, comment C5
above line 1271; `control.rs:805` `saturating_add` — a saturated end is refused by `accept` (L-B), no edit; `mod.rs:758` `a + Δ` — fits (R-T, R-Δ), no edit;
§8's `predicted_front` misreport needs `n = 1` and `origin < 4`, which UR-40 allows only within 4 ticks of a device time of 0 at arm — no edit; Replay and RX out of scope.
**Opus risk** (a burst ending at the last representable tick): its send and close read only ticks `≤ T(e)` (L-B, L-W, L-C), products by R-N; a rig cannot
drive a 200 MHz root near `i64::MAX` (`ManualTimeAuthority` `Overflow`, rev 1), and UR-40 now keeps every device far below it.

## 5. Comment texts (exact; one line above the statement)
- C1 `// fits (#155): a transmit segment is cut only at sample 0, whose tick is the clock's origin.`
- C2 `// fits (#155): UR-40 keeps device ticks and the clock's origin within 2^63 of each other, so the sample index fits.`
- C3 `// fits (#155): UR-40 bounds the device tick; adding a timing window (under 2^61 ticks) neither saturates nor leaves 2^63 of the origin.`
- C4 `// fits (#155): at most a finite booking's checked end, or a repeat's cursor within one sample of a hand-over horizon UR-40 keeps below i64::MAX.`
- C5 `// fits (#155): at most a finite booking's end, whose tick receipt and the dispatch move checked (UR-21).`
- C6 `// fits (#155): a send's samples lie below the hand-over horizon, the first sample whose tick reaches now plus the in-flight window, so their ticks are below that sum.`
- C7 `// fits (#155): n is an X3xx decimation (at most 2040) and busy counts at most 20 001 samples.`
- C8 `// fits (#155): the close starts at or before the cursor (a finite booking's checked end, or within one sample of a hand-over horizon); 2 * n is at most 4080.`
- C9 `// fits (#155): a paused booking's next is a resume point checked against the clock, or its handed cursor, within one sample of a hand-over horizon.`
- C10 `// fits (#155): the decision tick is at least the origin less the lead and at most a device tick UR-40 bounds, so the sample index fits.`
- C11 `// fits (#155): e is a joinable chain's booked end, checked at receipt or move (UR-21); its tick is at least the start-up instant, so subtracting the lead and allowance cannot underflow.`
- C12 `// fits (#155): the decision sample's tick is within one sample of a decision tick UR-40 keeps far below i64::MAX.`
- C13 `// fits (#155): UR-40 bounds the report's tick and the clock's origin, so their difference fits.`

Then `cargo fmt --all`; `rules.py --base 4c9a2f46` must pass (a doubled mutation anchor: reword the comment, never the anchor).

## 6. Operation sequences that matter

| Sequence | Expected | Evidence |
|---|---|---|
| S1 connect, one device, time read `2^62 + 1` / `−2 000 001` / `2^62` / `−2 000 000` (Fake `StepBack(0, ·)`) | refused with that tick / refused / connects / connects | sketch-VERIFIED |
| S4 two devices, one edge; follower's post-set read `−2 000 000` / `−2 000 001` | connects / refused with that tick | sketch-VERIFIED |
| S5 Neon's sequences 1–3 (`StepBack` near `±i64::MAX`, origin −1 on n = 1) | refused at connect (UR-40) | follows from S1 |
| S6 real X310, one or two devices | connects as today (times in `[−2e6, 222e6]`) | INFERRED; no bench run needed |
| S7 receipt / dispatch / send / close / gap / resume near the clock's end | as #153; reads proven (§4) | VERIFIED by proof |

**Not covered (owner's "once"; Fake-only):** a device time that jumps after connect — `FakeFault::StepBack` firing mid-Run with a huge value, an extreme
`FakeConfig::drift_ppm`, or a custom `Device` reporting arbitrary ticks; and a Run longer than 2^60 ticks (premise E). Real devices do neither.

## 7. Refusals, specs, records

- **New refusal (owner-decided):** `UR-40: the device time at connect is outside the supported range: <tick>`. Checked against EA-16: a Connect refusal,
  raised as today; no Python change. Needs owner: nothing further.
- **Spec (DA-1), `design/18-uhd-radio.md`:** new bullet after UR-39's block (before `### Parameter updates`):
  `- **UR-40** At connect, as its last step, `DeviceAuthority::new` refuses a device whose time lies outside `[-2 000 000, 2^62]` root ticks — device 0's at the first anchor (UR-7) and each follower's, read once with `time_now_of(i)` in list order after it — with `UR-40: the device time at connect is outside the supported range: <tick>` (`<tick>` the decimal tick read), which the server returns as the Connect's refusal; a follower read that fails refuses with `UR-7: device <i>: <message>`.`
  next line `  *Test:* `ur_40_a_device_time_above_the_range_at_connect_is_refused`, `ur_40_a_device_time_below_the_range_at_connect_is_refused`, `ur_40_device_times_at_the_bounds_of_the_range_are_accepted`, `ur_40_a_follower_s_time_is_checked_at_connect`.`
  Changes row: `| 2026-12-16 | UR-40 | #155 (owner, 2026-12-16): the device time is range-checked once where it enters, so the transmit path's instant arithmetic near now fits an `i64` for any Run shorter than 2^60 ticks; a real device (time set to 0, followers within 10 ms) never trips it | [i155-brief](../plan/phase8/reviews/i155-brief.md) |`
- `KNOWN_LIMITATIONS.md`: **none** (no real device reaches it; 2^60 ticks ≈ 183 years: no user-visible ceiling). Mock spec, schemas, versions: none.
- Commit `fix: #155 …`, `mech:invariant-outside-type` (the device-time range lived only in the callers' assumption) + ledger update. It would be that
  mechanism's 8th entry; `failure-mechanisms.md:105` asks for a design note before the next fix of it — this brief's §2–§3 can serve; orchestrator's call.
- Mutation rows I155-1..6 (test plan §2); affected hardware tests: none (every bench connect passes the check).
