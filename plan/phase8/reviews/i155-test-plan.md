# #155 test plan rev 2 — UR-40 at connect; the transmit sites need no test (2026-12-16)

Brief: [i155-brief.md](i155-brief.md) rev 2. Base `4c9a2f46`. Risky step (a new refusal at connect). Every transmit site is PROVEN under UR-40
(brief §4), so the only new behaviour, and the only failing-first tests, are UR-40's.

## 1. UR-40 tests — exact code, in `crates/ezsdr-radio-uhd/src/set_time.rs`'s `mod tests` (after `ur_07a_n2_healthy_passes_at_one_edge_and_both_devices_read_the_same_latch`)

The rig is that module's own: `rig(...)`/`two(...)` build fakes on a manual host clock this thread drives and holds (`at_whole_second`), so the clock does
not move between reads and every value below is exact. `FakeFault::StepBack(Duration::ZERO, s)` fires on a device's first `time_now` (its count, 0 after
`set_time_now(0)`, is already `>= ticks_of(0)`, `device.rs:1688-1690,1994-1998`) and makes the count `0 − s`; every later read returns the same value.

```rust
    /// UR-40: one device set at once whose time reads `0 - step` (the clock held): the Authority's outcome and the device's time.
    fn ur_40_connect_one(step: i64) -> (Result<(), String>, i64) {
        let rig = rig(vec![faults(vec![FakeFault::StepBack(Duration::ZERO, step)])]);
        let (authority, _clocks) = rig.run(&[OneDevice::internal("a")]);
        // The Authority is dropped here, while the rig's clock is still held.
        (authority.map(drop), rig.bundle.time_now_of(0).unwrap())
    }

    #[test]
    fn ur_40_a_device_time_above_the_range_at_connect_is_refused() {
        // 0 - (-(2^62 + 1)) = 2^62 + 1 = 4611686018427387905, one past the range's top.
        let (authority, time) = ur_40_connect_one(-(1 << 62) - 1);
        assert_eq!(time, (1 << 62) + 1);
        assert_eq!(authority.err().as_deref(), Some("UR-40: the device time at connect is outside the supported range: 4611686018427387905"));
    }

    #[test]
    fn ur_40_a_device_time_below_the_range_at_connect_is_refused() {
        // 0 - 2_000_001 = -2_000_001, one below the range's bottom.
        let (authority, time) = ur_40_connect_one(2_000_001);
        assert_eq!(time, -2_000_001);
        assert_eq!(authority.err().as_deref(), Some("UR-40: the device time at connect is outside the supported range: -2000001"));
    }

    #[test]
    fn ur_40_device_times_at_the_bounds_of_the_range_are_accepted() {
        for (step, time) in [(-(1_i64 << 62), 1_i64 << 62), (2_000_000, -2_000_000)] {
            let (authority, read) = ur_40_connect_one(step);
            assert_eq!(read, time);
            assert!(authority.is_ok(), "{time} is inside the range: {:?}", authority.err());
        }
    }

    #[test]
    fn ur_40_a_follower_s_time_is_checked_at_connect() {
        // Two devices set at one edge on the held clock: the reads come SETTLE = 10 ms = 2_000_000 ticks after the set edge, so both devices read 2_000_000.
        // The follower's time_now #0 is the judge's one round (UR-7c passes on the first round); #1 is UR-40's read. Stepped back on #1 by
        // 4_000_000 it reads -2_000_000 (accepted), by 4_000_001 it reads -2_000_001 (refused). Without UR-40's read the step never fires.
        for (ticks, refused) in [(4_000_000_i64, None), (4_000_001, Some("UR-40: the device time at connect is outside the supported range: -2000001"))] {
            let rig = two(vec![], vec![]);
            rig.budget(3_000);
            rig.fakes[1].step_back_on_read(1, ticks);
            let (authority, _clocks) = rig.run(&chain(2));
            assert_eq!(rig.bundle.time_now_of(0).unwrap(), 2_000_000, "device 0 is inside the range");
            assert_eq!(rig.bundle.time_now_of(1).unwrap(), 2_000_000 - ticks, "UR-40 read the follower once (the step fired)");
            assert_eq!(authority.as_ref().err().map(String::as_str), refused, "{ticks}");
        }
    }
```

| Test | What it hits today (`4c9a2f46`) | With UR-40 | Observed in the sketch |
|---|---|---|---|
| `…above_the_range…` | `new` returns `Ok` (no check): `authority.err()` is `None`, the `assert_eq!` on the reason fails | `Err` with the exact reason | as stated |
| `…below_the_range…` | same, `Ok` | `Err` with `-2000001` | as stated |
| `…at_the_bounds…` | passes (pin: kills an exclusive or shifted bound) | passes | as stated |
| `…follower_s_time…` | follower read #1 never happens: `time_now_of(1)` (that test's own read #1) fires the step, so it reads `2_000_000 − ticks` but `authority` is `Ok` for 4 000 001 — fails at the last `assert_eq!` | as stated | as stated |

Note for the follower test today: the test's own `time_now_of(1)` is read #1 when `new` made only #0, so its second assertion still holds today;
the failing assertion is the refusal one (`Ok` where `Some(reason)` is expected). Keep `time_now_of(0)` before `time_now_of(1)` as written.

## 2. Mutation rows (`plan/maintenance/tools/mutations.json`, appended after the last I153 row; `crate` `ezsdr-radio-uhd`, `test_bin` `lib`, `file` `crates/ezsdr-radio-uhd/src/authority.rs`)

| id | name | old | new | filter |
|---|---|---|---|---|
| I155-1 | `#155 (UR-40): the range's top is one past 2^62` | `const DEVICE_TIME_RANGE: std::ops::RangeInclusive<i64> = -2_000_000..=1 << 62;` | `const DEVICE_TIME_RANGE: std::ops::RangeInclusive<i64> = -2_000_000..=(1 << 62) + 1;` | `ur_40_a_device_time_above_the_range_at_connect_is_refused` |
| I155-2 | `#155 (UR-40): the range's bottom is one below -2 000 000` | same `old` | `const DEVICE_TIME_RANGE: std::ops::RangeInclusive<i64> = -2_000_001..=1 << 62;` | `ur_40_a_device_time_below_the_range_at_connect_is_refused` |
| I155-3 | `#155 (UR-40): the range's top excludes 2^62` | same `old` | `const DEVICE_TIME_RANGE: std::ops::RangeInclusive<i64> = -2_000_000..=(1 << 62) - 1;` | `ur_40_device_times_at_the_bounds_of_the_range_are_accepted` |
| I155-4 | `#155 (UR-40): the range's bottom excludes -2 000 000` | same `old` | `const DEVICE_TIME_RANGE: std::ops::RangeInclusive<i64> = -1_999_999..=1 << 62;` | `ur_40_device_times_at_the_bounds_of_the_range_are_accepted` |
| I155-5 | `#155 (UR-40): the followers' times are not checked` | `for i in 1..bundle.len() {` | `for i in 1..1 {` | `ur_40_a_follower_s_time_is_checked_at_connect` |
| I155-6 | `#155 (UR-40): device 0's anchor is not checked` | `device_time_in_range(lock(&authority.time.anchor).device)?;` | `let _ = lock(&authority.time.anchor).device;` | `ur_40_a_device_time_above_the_range_at_connect_is_refused` |

Each `old` must occur exactly once in `authority.rs` (rules.py checks it). Sketch (2026-12-16, `/tmp` copy, removed): each mutant failed its named test
(I155-2 and I155-4 also fail the follower test). Show each row failing with `remote_mutate.py` (never locally).

## 3. Transmit sites (brief §4): no test, no row

All 25 sites and the extras are PROVEN; comments change no behaviour, so no mutation row. The premises are pinned by: UR-40's tests (§1, R-T);
`x3xx_the_decimation_set_is_the_ddc_s` (R-N); `ur_21_a_burst_time_that_does_not_fit_the_clock_is_refused_with_its_id_and_the_next_booking_is_served`
(`tx/tests/e2a.rs:667`) and I153-1/2/13 (L-B); I153-7/8/9 (the checked resume point and the saturating abandon front). No rig can reach the
boundary without breaking UR-40 or R-N: a 200 MHz `ManualTimeAuthority` refuses to advance near `i64::MAX` (`Overflow`, `test_support.rs:453`,
observed in rev 1), and a large swapped `n` lies outside R-N.

## 4. What the implementer runs

1. Code of brief §2, comments of brief §5, tests of §1, rows of §2, spec bullet + `*Test:*` + Changes row of brief §7; `chmod 644` on every touched file.
2. Show each new refused-case test failing on the base first (stash the `authority.rs` change, run, restore).
3. `cargo fmt --all`; `cargo test -p ezsdr-radio-uhd` and `cargo test -p ezsdr-server` (connect paths); `python3 plan/maintenance/tools/rules.py --base 4c9a2f46`.
4. `remote_mutate.py` on I155-1..6; `gate.py --mutation all --base 4c9a2f46` after the records.

## 5. If a reviewer shows a transmit site REACHABLE despite UR-40

That site gets a failing-first test before code, with the #153 rig (`tx/tests/i153.rs`): book on time under the rig clock, swap **both** the stream's
and the owner's clock with `set_clock` (`i153.rs:11-15`), swap back before the next burst plays. The swapped clock must keep `n ≤ 2040` and an origin in
`[−2 000 000, 2^62 + 2039]` (else it shows only a case UR-40/R-N exclude). Write origin, `n`, sample, tick and the leaving addition in the test's
comment, and the exact panic at the base (`core.rs:255` "a representable stream instant", `core.rs:265` "a representable sample index", or an
arithmetic overflow). Outcome as the surrounding rule says (refuse before booking per RM-14/UR-21, saturate as `Tx::abandon`'s close front, or no resume
point per UR-22); a new user-visible text goes to the owner first; add an `I155-n` row in §2's format.
