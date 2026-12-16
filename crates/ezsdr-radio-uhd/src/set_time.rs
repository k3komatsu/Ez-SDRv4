//! The time of every device set at one PPS edge (spec 18 UR-7a to UR-7e): a far preset, an arm of 0, the set edge placed in a bracket, and a judgement that reads the devices'
//! `time_now` as the evidence that each was reset there. The Authority runs it when the device list has more than one device or its device's `time_source` is not `internal`.
//!
//! `judge` and the small decisions around it are pure; `set_time_at_one_edge` is the one place that calls devices and waits, always on the `Bundle`'s host clock.

use std::time::Duration;

use serde_json::{Value as Json, json};

use crate::bundle::{Bundle, TimeSetting};
use crate::device::{Device, DeviceError};

/// The attempts before the Session is refused (UR-7d).
pub(crate) const ATTEMPTS: usize = 3;
/// Between two polls of a latch, on the host clock (UR-7a).
const POLL: Duration = Duration::from_millis(1);
/// How long an edge is waited for (UR-7a, UR-7b).
const EDGE_WAIT: Duration = Duration::from_millis(1_100);
/// Between the set edge and the reads (UR-7b).
const SETTLE: Duration = Duration::from_millis(10);
/// The widest bracket the set edge may be placed in (UR-7b).
const MAX_BRACKET: Duration = Duration::from_millis(100);
/// The reads must end within this of the start of the bracket: the next edge is more than a second after it, less the margin (UR-7b).
const NEXT_EDGE_SAFE: Duration = Duration::from_millis(950);
/// The widest a read's bracket may be and the furthest a follower's `time_now` may lie from device 0's (UR-7b, UR-7c, UR-7e): one constant.
pub(crate) const BOUND: Duration = Duration::from_millis(10);
/// The upper end of the window device 0's `time_now` must lie in after the set edge, `[0, 1.1 s)` (UR-7c).
const NEW_TIME_MAX: Duration = Duration::from_millis(1_100);
/// The rounds of reads before the attempt is void (UR-7b).
const READS: usize = 3;
/// The time armed for the set edge: the root counts from it (TM-3).
const SET_VALUE: i64 = 0;
/// The time every device is set to at the start of an attempt, in seconds (UR-7a): far beyond any window, so that a device whose arm did not apply holds a count and a latch that
/// are never near `SET_VALUE`, and a pending arm of an earlier attempt is cancelled. On an X300/X310 this is `lib/rfnoc/utils/timekeeper.v` (instantiated at `fpga/usrp3/top/x300/bus_int.v:541-559`
/// in UHD's FPGA tree; read in the 8b-3c review, not run on a board): a CTRL write replaces the mode bits and re-arms (`:169-172, 285-289`), a set-now fires its event at once (`:263-279`),
/// and the latch at an armed edge is the armed value, otherwise the time plus one tick (`:298-308`).
const PRESET_S: i64 = 1_000;

/// What the Manifest's `time_check` records for a radio whose devices were set at one PPS edge (UR-30).
#[derive(Clone, Debug, PartialEq)]
pub struct TimeCheck {
    /// The attempts made, the passing one included.
    pub attempts: usize,
    /// The reason of each attempt before the passing one, void ones included.
    pub retried: Vec<String>,
    /// Each device's `time_now` distance outside device 0's bracket at the check, 0 for device 0.
    pub time_delta_ticks: Vec<i64>,
    /// The rounds of reads that were read again, all `READS` of them when none had a usable bracket (tests only).
    pub rereads: usize,
    /// The host-clock bracket `(lo, hi]` of the passing attempt's set edge: every device's count at a host instant `t` is `t` minus an instant in it, which is what a later check of
    /// the counts against the host clock needs.
    pub edge: (Duration, Duration),
}

impl TimeCheck {
    /// Device `i`'s `time_check` row (UR-30).
    pub(crate) fn row(&self, i: usize) -> Json {
        json!({ "method": "next_pps", "attempts": self.attempts, "retried": self.retried, "time_delta_ticks": self.time_delta_ticks.get(i).copied().unwrap_or(0) })
    }
}

fn ms(d: Duration) -> u128 {
    d.as_millis()
}

fn ticks_of(mcr: u64, d: Duration) -> i64 {
    (d.as_nanos() * mcr as u128 / 1_000_000_000) as i64
}

/// The refusal (UR-7d, owner item O3): `reason` is the last attempt's.
pub(crate) fn refusal(reason: &str) -> String {
    format!("UR-7: the devices did not take one PPS edge after {ATTEMPTS} attempts: {reason}")
}

/// A device call that failed ends the procedure (UR-7d).
pub(crate) fn call_failed(i: usize, e: &DeviceError) -> String {
    format!("UR-7: device {i}: {e}")
}

fn no_edge() -> String {
    format!("no PPS edge on device 0 within {} ms", ms(EDGE_WAIT))
}

fn below_preset(p0: i64) -> String {
    format!("device 0: last_pps {p0} at the first edge is below the preset time (the preset did not take effect)")
}

const STRADDLE: &str = "an edge passed while the arms were issued";

fn wide_bracket(width: Duration) -> String {
    format!("the set edge was only placed within {} ms (more than {} ms)", ms(width), ms(MAX_BRACKET))
}

fn late_reads(since_lo: Duration) -> String {
    format!("the reads ended {} ms after the edge's bracket began ({} ms allowed)", ms(since_lo), ms(NEXT_EDGE_SAFE))
}

fn no_bracket() -> String {
    format!("every read crossed an edge or was wider than {} ms", ms(BOUND))
}

fn wrong_latch(i: usize, t: i64) -> String {
    format!("device {i}: last_pps {t} is not the set time {SET_VALUE}")
}

fn outside_window(t: i64) -> String {
    format!("device 0: time_now {t} is not within 0 to {} s of the set edge", NEW_TIME_MAX.as_secs_f64())
}

fn apart(i: usize, d: i64) -> String {
    format!("device {i}: time_now differs from device 0's by {d} ticks (more than {} ms)", ms(BOUND))
}

fn no_edge_seen(i: usize, t: i64) -> String {
    format!("device {i}: no PPS edge by the check (its last_pps stayed {t})")
}

/// One round of reads after the set edge: device 0's latch before (`a`) and after (`b`) and its `time_now` before (`ta`) and after (`tb`) the others were read; each follower's
/// latch (`l`) and `time_now` (`tn`), followers in device order from device 1.
pub(crate) struct Read {
    pub a: i64,
    pub b: i64,
    pub ta: i64,
    pub tb: i64,
    pub l: Vec<i64>,
    pub tn: Vec<i64>,
}

/// What one round of reads decides (UR-7b, UR-7c).
#[derive(Debug, PartialEq)]
pub(crate) enum Judged {
    /// Every device was reset at the set edge; each follower's `time_now` distance outside `[ta, tb]`.
    Pass { delta: Vec<i64> },
    /// The bracket was crossed or too wide: read again.
    Reread,
    /// The reads cannot be judged.
    Void(String),
    /// A device was not reset at the set edge.
    Fail(String),
}

/// The judgement of UR-7b and UR-7c on one round: `pre` is each follower's latch right after the arms, `since_lo` the time from the start of the set edge's bracket to the end of the
/// reads. The first failing check decides the reason; the diagnostic only rewrites it for a follower whose latch did not change since `pre`.
pub(crate) fn judge(r: &Read, pre: &[i64], mcr: u64, since_lo: Duration) -> Judged {
    if since_lo > NEXT_EDGE_SAFE {
        return Judged::Void(late_reads(since_lo));
    }
    let bound = ticks_of(mcr, BOUND);
    // A bracket that is crossed (`a ≠ b`), wider than `BOUND`, or reversed (device 0's `time_now` went back between its two reads: its clock was stepped, so no bracket exists) is read again.
    if r.a != r.b || r.tb < r.ta || r.tb - r.ta > bound {
        return Judged::Reread;
    }
    let seen = |k: usize, reason: String| Judged::Fail(if r.l[k] == pre[k] { no_edge_seen(k + 1, r.l[k]) } else { reason });
    if r.a != SET_VALUE {
        return Judged::Fail(wrong_latch(0, r.a));
    }
    if let Some(k) = r.l.iter().position(|l| *l != SET_VALUE) {
        return seen(k, wrong_latch(k + 1, r.l[k]));
    }
    let max = ticks_of(mcr, NEW_TIME_MAX);
    if r.ta < 0 || r.tb >= max {
        return Judged::Fail(outside_window(if r.ta < 0 { r.ta } else { r.tb }));
    }
    let delta: Vec<i64> = r.tn.iter().map(|tn| if *tn < r.ta { r.ta - tn } else { tn.saturating_sub(r.tb).max(0) }).collect();
    if let Some(k) = delta.iter().position(|d| *d > bound) {
        return seen(k, apart(k + 1, delta[k]));
    }
    Judged::Pass { delta }
}

/// `Some(reason)` when a set edge placed in `(lo, hi]` is too wide to trust (UR-7b).
pub(crate) fn bracket_void(lo: Duration, hi: Duration) -> Option<String> {
    let width = hi.saturating_sub(lo);
    (width > MAX_BRACKET).then(|| wide_bracket(width))
}

/// `Err(reason)` when the first edge's latch is below the preset time: the preset, or its cancel of a pending arm, did not take effect (UR-7a).
pub(crate) fn first_edge_ok(p0: i64, mcr: u64) -> Result<(), String> {
    if p0 < PRESET_S * mcr as i64 { Err(below_preset(p0)) } else { Ok(()) }
}

/// The rounds of reads: `read` makes one and says how long after the bracket's start it ended; a crossed or wide round is read again, `READS` in all (UR-7b). Returns the decision and how many
/// rounds were read again.
pub(crate) fn rounds(mut read: impl FnMut() -> Result<(Read, Duration), String>, pre: &[i64], mcr: u64) -> Result<(Judged, usize), String> {
    for round in 0..READS {
        let (r, since_lo) = read()?;
        match judge(&r, pre, mcr, since_lo) {
            Judged::Reread => continue,
            decided => return Ok((decided, round)),
        }
    }
    Ok((Judged::Void(no_bracket()), READS))
}

/// A latch change seen by polling: the new value and the bracket `(lo, hi]` the edge lies in.
struct Edge {
    value: i64,
    lo: Duration,
    hi: Duration,
}

/// Polls device 0's latch every `POLL` of the host clock for a value other than `old` (read now when `None`; else `old` is `(value, start, end)` of the read that gave it). `lo` is the
/// start of the last poll that saw the old value, `hi` the end of the one that saw the new. The old value was sampled no later than the end of its read and the next edge is due within
/// a PPS period of that sample, so no edge is shown missing by anything but a read that began `EDGE_WAIT` after that end and still returned the old value (`None`): a loop that woke late,
/// or a read that was slow, hides nothing, for the next read decides. A change is returned whatever the time it was seen at; a wide bracket is the caller's to void.
fn wait_change(bundle: &Bundle, old: Option<(i64, Duration, Duration)>) -> Result<Option<Edge>, String> {
    let host = bundle.host();
    let latch = || bundle.time_last_pps_of(0).map_err(|e| call_failed(0, &e));
    let (old, mut lo, seen_end) = match old {
        Some(seen) => seen,
        None => {
            let before = host.now();
            let value = latch()?;
            (value, before, host.now())
        }
    };
    let deadline = seen_end + EDGE_WAIT;
    loop {
        host.sleep(POLL);
        let before = host.now();
        let value = latch()?;
        let after = host.now();
        if value != old {
            return Ok(Some(Edge { value, lo, hi: after }));
        }
        if before >= deadline {
            return Ok(None);
        }
        lo = before;
    }
}

/// What a passing attempt found: each device's distance outside device 0's bracket, and the set edge's bracket `(lo, hi]` on the host clock.
type Passed = (Vec<i64>, (Duration, Duration));

/// Why an attempt did not set the time: `judged` is true when it demonstrated a failure (no PPS edge, a latch or a `time_now` that is wrong) and false when it is void (a bracket too
/// wide, a read too late, an edge that passed while the arms were issued): no comparison was valid, so nothing was shown either way. The refusal's text does not carry it; the `Bundle`'s
/// `TimeSetting::Refused { unjudged }` does, for a caller that must tell a demonstrated failure from an unjudgeable run.
struct Stop {
    reason: String,
    judged: bool,
}

impl Stop {
    fn judged(reason: String) -> Stop {
        Stop { reason, judged: true }
    }

    fn void(reason: String) -> Stop {
        Stop { reason, judged: false }
    }
}

/// One attempt (UR-7a, UR-7b, UR-7c): `Ok(Ok(deltas))` when every device was reset at the set edge, `Ok(Err(stop))` when the attempt failed or is void, `Err` when a device call failed.
fn attempt(bundle: &Bundle, mcr: u64, rereads: &mut usize) -> Result<Result<Passed, Stop>, String> {
    let host = bundle.host();
    let n = bundle.len();
    let on = |i: usize, r: Result<(), DeviceError>| r.map_err(|e| call_failed(i, &e));
    for i in 0..n {
        on(i, bundle.set_time_now_of(i, PRESET_S * mcr as i64))?;
    }
    let Some(first) = wait_change(bundle, None)? else { return Ok(Err(Stop::judged(no_edge()))) };
    if let Err(reason) = first_edge_ok(first.value, mcr) {
        return Ok(Err(Stop::judged(reason)));
    }
    for i in 0..n {
        on(i, bundle.set_time_next_pps_of(i, SET_VALUE))?;
    }
    let straddle_from = host.now();
    let again = bundle.time_last_pps_of(0).map_err(|e| call_failed(0, &e))?;
    let straddle_end = host.now();
    if again != first.value {
        return Ok(Err(Stop::void(STRADDLE.to_owned())));
    }
    let pre = (1..n).map(|i| bundle.time_last_pps_of(i).map_err(|e| call_failed(i, &e))).collect::<Result<Vec<_>, _>>()?;
    let Some(set) = wait_change(bundle, Some((first.value, straddle_from, straddle_end)))? else { return Ok(Err(Stop::judged(no_edge()))) };
    if let Some(reason) = bracket_void(set.lo, set.hi) {
        return Ok(Err(Stop::void(reason)));
    }
    host.sleep(SETTLE);
    let read = || -> Result<(Read, Duration), String> {
        let latch = |i: usize| bundle.time_last_pps_of(i).map_err(|e| call_failed(i, &e));
        let now = |i: usize| bundle.time_now_of(i).map_err(|e| call_failed(i, &e));
        let a = latch(0)?;
        let ta = now(0)?;
        let (mut l, mut tn) = (Vec::new(), Vec::new());
        for i in 1..n {
            l.push(latch(i)?);
            tn.push(now(i)?);
        }
        let tb = now(0)?;
        let b = latch(0)?;
        Ok((Read { a, b, ta, tb, l, tn }, host.now().saturating_sub(set.lo)))
    };
    let (judged, again) = rounds(read, &pre, mcr)?;
    *rereads += again;
    match judged {
        Judged::Pass { delta } => Ok(Ok((std::iter::once(0).chain(delta).collect(), (set.lo, set.hi)))),
        Judged::Void(reason) => Ok(Err(Stop::void(reason))),
        Judged::Fail(reason) => Ok(Err(Stop::judged(reason))),
        Judged::Reread => unreachable!("`rounds` never ends on a round to be read again"),
    }
}

/// Sets every device's time at one PPS edge, up to `ATTEMPTS` attempts (UR-7a to UR-7d). `Err` is the refusal, or the text of the device call that failed.
pub(crate) fn set_time_at_one_edge(bundle: &Bundle) -> Result<TimeCheck, String> {
    let mcr = bundle.master_clock_rate();
    let (mut retried, mut rereads, mut any_judged) = (Vec::new(), 0, false);
    for made in 1..=ATTEMPTS {
        match attempt(bundle, mcr, &mut rereads)? {
            Ok((time_delta_ticks, edge)) => return Ok(TimeCheck { attempts: made, retried, time_delta_ticks, rereads, edge }),
            Err(stop) => {
                any_judged |= stop.judged;
                retried.push(stop.reason);
            }
        }
    }
    bundle.set_time_setting(TimeSetting::Refused { unjudged: !any_judged });
    Err(refusal(retried.last().expect("every attempt failed")))
}

#[cfg(test)]
mod tests {
    //! The judgement as a table (no clock, no device) and the procedure on fakes that share one driven manual clock (plan 8b-3 test plan v3 §5.3, §5.4). A rig's test thread is a
    //! participant of the clock and has stopped it at a whole second `S` it recorded before the fakes were built, so the clock moves only inside the procedure's own sleeps: the first
    //! edge is `S+1`, the set edge `S+2`, the reads `S+2.010`, and the figures below are exact. `poll_budget` bounds the polls of device 0, so a loop that does not end fails by an assertion.

    use std::sync::Arc;

    use ezsdr_kernel::module_api::Authority;
    use ezsdr_kernel::time::{ClockDomainKind, ClockRegistry, EpochRef};

    use super::*;
    use crate::authority::DeviceAuthority;
    use crate::device::{FakeConfig, FakeDevice, FakeFault};
    use crate::host::{Driver, HostClock};
    use crate::provider::OneDevice;

    const MCR: u64 = 200_000_000;
    const MS10: i64 = 2_000_000;
    /// The preset time in ticks.
    const F: i64 = PRESET_S * MCR as i64;

    fn read(a: i64, b: i64, ta: i64, tb: i64, l: &[i64], tn: &[i64]) -> Read {
        Read { a, b, ta, tb, l: l.to_vec(), tn: tn.to_vec() }
    }

    /// A clean round at 10 ms of one follower.
    fn clean() -> Read {
        read(0, 0, MS10, MS10, &[0], &[MS10])
    }

    fn eleven() -> Duration {
        Duration::from_millis(11)
    }

    // ------------------------------------------------------------------ the pure judgement

    #[test]
    fn judge_passes_a_clean_read() {
        assert_eq!(judge(&clean(), &[F + 1], MCR, eleven()), Judged::Pass { delta: vec![0] });
    }

    #[test]
    fn judge_demands_the_set_time_exactly_on_device_0() {
        // UR-7c: device 0's latch at the set edge is the armed time, exactly: not a whole number of seconds (a late arm reads 1·mcr or 2·mcr at the edge), not near it.
        for a in [1, MCR as i64, 2 * MCR as i64, F + MCR as i64, -1] {
            let r = read(a, a, MS10, MS10, &[0], &[MS10]);
            assert_eq!(judge(&r, &[F + 1], MCR, eleven()), Judged::Fail(format!("device 0: last_pps {a} is not the set time 0")), "a = {a}");
        }
    }

    #[test]
    fn judge_demands_the_set_time_on_every_follower_and_names_the_lowest_failing() {
        let three = |l: [i64; 2]| read(0, 0, MS10, MS10, &l, &[MS10, MS10]);
        for (l, device) in [([0, 1], 2), ([1, 0], 1), ([1, 1], 1)] {
            assert_eq!(judge(&three(l), &[5, 5], MCR, eleven()), Judged::Fail(format!("device {device}: last_pps 1 is not the set time 0")), "{l:?}");
        }
    }

    #[test]
    fn judge_reads_again_when_the_bracket_is_crossed_or_wide() {
        let round = |a, b, ta, tb| read(a, b, ta, tb, &[0], &[ta]);
        assert_eq!(judge(&round(0, MCR as i64, MS10, MS10), &[F], MCR, eleven()), Judged::Reread, "the latch moved between the reads of device 0");
        assert_eq!(judge(&round(0, 0, 1_000_000, 1_000_000 + MS10), &[F], MCR, eleven()), Judged::Pass { delta: vec![0] }, "10 ms wide is inside");
        assert_eq!(judge(&round(0, 0, 1_000_000, 1_000_000 + MS10 + 1), &[F], MCR, eleven()), Judged::Reread, "one tick wider is not");
    }

    #[test]
    fn judge_reads_again_when_the_bracket_is_reversed() {
        let round = |ta, tb| read(0, 0, ta, tb, &[0], &[ta]);
        assert_eq!(judge(&round(MS10, MS10), &[F], MCR, eleven()), Judged::Pass { delta: vec![0] }, "a bracket of width 0 is a bracket");
        assert_eq!(judge(&round(MS10, MS10 - 1), &[F], MCR, eleven()), Judged::Reread, "tb one tick before ta is not");
    }

    #[test]
    fn judge_bounds_a_follower_s_time_now_by_bound_of_the_bracket() {
        let (ta, tb) = (10_000_000, 10_000_000);
        let with = |tn: i64| judge(&read(0, 0, ta, tb, &[0], &[tn]), &[F], MCR, eleven());
        assert_eq!(with(tb + MS10), Judged::Pass { delta: vec![MS10] });
        assert_eq!(with(tb + MS10 + 1), Judged::Fail(format!("device 1: time_now differs from device 0's by {} ticks (more than 10 ms)", MS10 + 1)));
        assert_eq!(with(ta - MS10), Judged::Pass { delta: vec![MS10] });
        assert_eq!(with(ta - MS10 - 1), Judged::Fail(format!("device 1: time_now differs from device 0's by {} ticks (more than 10 ms)", MS10 + 1)));
        let wide = read(0, 0, ta, ta + 1_000_000, &[0], &[ta + 500_000]);
        assert_eq!(judge(&wide, &[F], MCR, eleven()), Judged::Pass { delta: vec![0] }, "inside the bracket is no distance");
    }

    #[test]
    fn judge_windows_device_0_s_time_now() {
        let at = |t: i64| judge(&read(0, 0, t, t, &[0], &[t]), &[F], MCR, eleven());
        let reason = |t: i64| Judged::Fail(format!("device 0: time_now {t} is not within 0 to 1.1 s of the set edge"));
        assert_eq!(at(-1), reason(-1));
        assert_eq!(at(219_999_999), Judged::Pass { delta: vec![0] });
        assert_eq!(at(220_000_000), reason(220_000_000));
    }

    #[test]
    fn judge_voids_reads_that_end_more_than_950_ms_after_lo() {
        assert_eq!(judge(&clean(), &[F], MCR, Duration::from_millis(950)), Judged::Pass { delta: vec![0] });
        assert_eq!(judge(&clean(), &[F], MCR, Duration::from_millis(950) + Duration::from_nanos(1)), Judged::Void("the reads ended 950 ms after the edge's bracket began (950 ms allowed)".to_owned()));
    }

    #[test]
    fn an_edge_bracket_wider_than_100_ms_is_void() {
        let lo = Duration::from_secs(5);
        assert_eq!(bracket_void(lo, lo + Duration::from_millis(100)), None);
        assert_eq!(bracket_void(lo, lo + Duration::from_millis(100) + Duration::from_nanos(1)), Some("the set edge was only placed within 100 ms (more than 100 ms)".to_owned()));
    }

    #[test]
    fn judge_orders_void_before_reread_before_fail() {
        let late = Duration::from_secs(1);
        assert!(matches!(judge(&read(0, MCR as i64, MS10, MS10, &[0], &[MS10]), &[F], MCR, late), Judged::Void(_)), "late and crossed");
        assert!(matches!(judge(&read(5, 5, MS10, MS10, &[0], &[MS10]), &[F], MCR, late), Judged::Void(_)), "late and wrong");
        assert_eq!(judge(&read(5, 6, MS10, MS10, &[0], &[MS10]), &[F], MCR, eleven()), Judged::Reread, "crossed and wrong");
    }

    #[test]
    fn judge_names_its_reasons_exactly_and_keeps_the_first() {
        assert_eq!(no_edge(), "no PPS edge on device 0 within 1100 ms");
        assert_eq!(below_preset(7), "device 0: last_pps 7 at the first edge is below the preset time (the preset did not take effect)");
        assert_eq!(STRADDLE, "an edge passed while the arms were issued");
        assert_eq!(no_bracket(), "every read crossed an edge or was wider than 10 ms");
        assert_eq!(wrong_latch(2, 9), "device 2: last_pps 9 is not the set time 0");
        assert_eq!(outside_window(-3), "device 0: time_now -3 is not within 0 to 1.1 s of the set edge");
        assert_eq!(apart(1, 4), "device 1: time_now differs from device 0's by 4 ticks (more than 10 ms)");
        assert_eq!(no_edge_seen(1, 6), "device 1: no PPS edge by the check (its last_pps stayed 6)");
        assert_eq!(refusal("x"), "UR-7: the devices did not take one PPS edge after 3 attempts: x");
        // A round that fails device 0's latch, its window and a follower's bound names the latch.
        let r = read(5, 5, -1, -1, &[0], &[F]);
        assert_eq!(judge(&r, &[F], MCR, eleven()), Judged::Fail("device 0: last_pps 5 is not the set time 0".to_owned()));
        // A round that fails device 0's window and a follower's bound names the window.
        let r = read(0, 0, -1, -1, &[0], &[F]);
        assert_eq!(judge(&r, &[F], MCR, eleven()), Judged::Fail("device 0: time_now -1 is not within 0 to 1.1 s of the set edge".to_owned()));
    }

    #[test]
    fn three_reads_without_a_bracket_are_a_void() {
        let crossed = || Ok((read(0, MCR as i64, MS10, MS10, &[0], &[MS10]), eleven()));
        let mut made = 0;
        let (judged, again) = rounds(
            || {
                made += 1;
                crossed()
            },
            &[F],
            MCR,
        )
        .unwrap();
        assert_eq!((judged, again, made), (Judged::Void("every read crossed an edge or was wider than 10 ms".to_owned()), READS, READS), "READS rounds and no more");
        let mut made = 0;
        let (judged, again) = rounds(
            || {
                made += 1;
                if made == 1 { crossed() } else { Ok((clean(), eleven())) }
            },
            &[F],
            MCR,
        )
        .unwrap();
        assert_eq!((judged, again), (Judged::Pass { delta: vec![0] }, 1), "a crossed round is read again");
    }

    #[test]
    fn the_diagnostic_names_a_follower_whose_latch_did_not_change() {
        let beyond = 4 * MS10;
        let failing = |l: i64| read(0, 0, MS10, MS10, &[l], &[MS10 + beyond]);
        assert_eq!(judge(&failing(0), &[0], MCR, eleven()), Judged::Fail("device 1: no PPS edge by the check (its last_pps stayed 0)".to_owned()), "the latch did not change since the arms");
        assert_eq!(
            judge(&failing(0), &[7], MCR, eleven()),
            Judged::Fail(format!("device 1: time_now differs from device 0's by {beyond} ticks (more than 10 ms)")),
            "the latch changed: the judgement's own reason"
        );
        assert_eq!(judge(&clean(), &[0], MCR, eleven()), Judged::Pass { delta: vec![0] }, "an unchanged latch of a follower that passes is not consulted");
        let nonzero = read(0, 0, MS10, MS10, &[9], &[MS10]);
        assert_eq!(judge(&nonzero, &[9], MCR, eleven()), Judged::Fail("device 1: no PPS edge by the check (its last_pps stayed 9)".to_owned()), "a stale non-zero latch carries its value");
    }

    #[test]
    fn the_followers_time_now_is_the_reset_evidence_not_its_latch() {
        // A follower that saw no edge reads its reset value 0 for a latch; its count is the preset's, far from device 0's.
        let stale = read(0, 0, MS10, MS10, &[0], &[F + 2 * MCR as i64]);
        let reason = format!("device 1: time_now differs from device 0's by {} ticks (more than 10 ms)", F + 2 * MCR as i64 - MS10);
        assert_eq!(judge(&stale, &[F], MCR, eleven()), Judged::Fail(reason));
        assert_eq!(judge(&clean(), &[F], MCR, eleven()), Judged::Pass { delta: vec![0] });
    }

    #[test]
    fn a_follower_that_took_its_arm_one_edge_early_is_refused() {
        let early = read(0, 0, MS10, MS10, &[MCR as i64], &[MS10 + MCR as i64]);
        assert_eq!(judge(&early, &[3], MCR, eleven()), Judged::Fail("device 1: last_pps 200000000 is not the set time 0".to_owned()));
    }

    #[test]
    fn a_first_edge_below_the_preset_fails_the_attempt() {
        for p0 in [0, F - 1] {
            assert_eq!(first_edge_ok(p0, MCR), Err(format!("device 0: last_pps {p0} at the first edge is below the preset time (the preset did not take effect)")));
        }
        assert_eq!((first_edge_ok(F, MCR), first_edge_ok(F + MCR as i64, MCR)), (Ok(()), Ok(())));
    }

    // ------------------------------------------------------------------ the procedure on fakes

    /// A manual clock this thread drives, stopped at a whole second `S` recorded here; fakes built after it have `zero == S`.
    fn at_whole_second() -> (HostClock, Driver, Duration) {
        let clock = HostClock::manual();
        let guard = clock.drive();
        let now = clock.now();
        let start = Duration::from_secs(now.as_secs() + 1);
        clock.sleep(start - now);
        assert_eq!(clock.now(), start);
        (clock, guard, start)
    }

    /// The rig: the driven clock, one fake per config on it, and their `Bundle`. `hold` is dropped explicitly where a test needs the clock running again.
    struct Rig {
        clock: HostClock,
        start: Duration,
        fakes: Vec<Arc<FakeDevice>>,
        bundle: Arc<Bundle>,
        _hold: Driver,
    }

    fn rig(configs: Vec<FakeConfig>) -> Rig {
        let (clock, hold, start) = at_whole_second();
        let (fakes, bundle) = FakeDevice::bundle_on(configs, &clock);
        Rig { clock, start, fakes, bundle, _hold: hold }
    }

    fn faults(f: Vec<FakeFault>) -> FakeConfig {
        FakeConfig { faults: f, ..FakeConfig::default() }
    }

    /// Device 0 on its own PPS and every other device on an external one (a daisy chain): the lists of the plan's rigs.
    fn chain(n: usize) -> Vec<OneDevice> {
        (0..n).map(|i| if i == 0 { OneDevice::new("a", "internal", "internal") } else { OneDevice::new("b", "external", "external") }).collect()
    }

    fn two(first: Vec<FakeFault>, second: Vec<FakeFault>) -> Rig {
        rig(vec![faults(first), faults(second)])
    }

    impl Rig {
        fn run(&self, devices: &[OneDevice]) -> (Result<DeviceAuthority, String>, Arc<ClockRegistry>) {
            let clocks = Arc::new(ClockRegistry::new());
            (DeviceAuthority::new(self.bundle.clone(), clocks.clone(), devices), clocks)
        }

        /// The time-setting calls a fake got, the polls of its latch left out.
        fn calls(&self, i: usize) -> Vec<String> {
            self.fakes[i].calls().into_iter().filter(|c| c != "time_last_pps").collect()
        }

        fn count(&self, i: usize, call: &str) -> usize {
            self.fakes[i].calls().iter().filter(|c| c.starts_with(call)).count()
        }

        fn budget(&self, polls: usize) {
            self.fakes[0].poll_budget(polls);
        }
    }

    fn refused(reason: &str) -> String {
        refusal(reason)
    }

    fn epoch_of(clocks: &ClockRegistry, authority: &DeviceAuthority) -> EpochRef {
        match clocks.get(authority.root()).unwrap().kind {
            ClockDomainKind::Root { epoch, .. } => epoch,
            other => panic!("not a root: {other:?}"),
        }
    }

    const F_CALL: &str = "set_time_now 200000000000";

    #[test]
    fn ur_07a_n1_external_pps_sets_the_time_at_one_edge() {
        let rig = rig(vec![FakeConfig::default()]);
        rig.budget(3_000);
        let (authority, clocks) = rig.run(&[OneDevice::new("x", "external", "external")]);
        let authority = authority.expect("a healthy device passes at the first edge");
        assert_eq!(rig.calls(0), ["set_sources external external", F_CALL, "set_time_next_pps 0"], "the preset, then one arm of 0; no unknown-PPS call");
        let check = rig.bundle.time_check().expect("a record");
        assert_eq!((check.attempts, check.retried.clone(), check.time_delta_ticks.clone()), (1, Vec::<String>::new(), vec![0]));
        assert_eq!(rig.clock.now(), rig.start + Duration::from_millis(2_010), "an edge, the set edge a second later, 10 ms");
        assert_eq!(epoch_of(&clocks, &authority), EpochRef::Pps { set_by: "ezsdr.radio.uhd.set_time_next_pps:x".to_owned() });
        let root = authority.time().now(authority.root()).unwrap().ticks_in(authority.root()).unwrap();
        assert!((0..=ticks_of(MCR, Duration::from_millis(50))).contains(&root), "the root counts from 0 at the set edge: {root}");
    }

    #[test]
    fn ur_07a_n1_internal_clock_external_pps_passes_on_an_unlocked_clock() {
        // The master clock is not locked to the PPS (a drifting clock): the set edge's latch is the armed value whatever the clock does; only a later latch drifts.
        let rig = rig(vec![FakeConfig { drift_ppm: 100.0, ..FakeConfig::default() }]);
        rig.budget(3_000);
        let (authority, clocks) = rig.run(&[OneDevice::new("x", "internal", "external")]);
        let authority = authority.expect("an unlocked clock still passes");
        assert_eq!(epoch_of(&clocks, &authority), EpochRef::Arbitrary { set_by: "ezsdr.radio.uhd.set_time_next_pps:x".to_owned() });
        assert_eq!(rig.bundle.time_check().unwrap().attempts, 1);
        rig.clock.sleep(Duration::from_secs(1));
        let later = rig.bundle.time_last_pps_of(0).unwrap();
        assert_ne!(later % MCR as i64, 0, "a later latch is not a whole second: {later}");
    }

    #[test]
    fn ur_07a_n1_internal_time_source_sets_the_time_at_once() {
        for (clock, sources) in [("internal", "set_sources internal internal"), ("external", "set_sources external internal")] {
            let rig = rig(vec![FakeConfig::default()]);
            let (authority, clocks) = rig.run(&[OneDevice::new("x", clock, "internal")]);
            let authority = authority.unwrap();
            assert_eq!(rig.calls(0), [sources, "set_time_now 0"], "no PPS call at all");
            assert_eq!(rig.count(0, "time_last_pps"), 0);
            assert!(rig.bundle.time_check().is_none(), "no check was made");
            assert_eq!(rig.clock.now(), rig.start, "nothing waited");
            assert_eq!(epoch_of(&clocks, &authority), EpochRef::Arbitrary { set_by: "ezsdr.radio.uhd.set_time_now:x".to_owned() });
        }
    }

    #[test]
    fn ur_07a_n1_without_a_pps_is_refused_after_3_attempts() {
        let rig = rig(vec![faults(vec![FakeFault::NoPps])]);
        rig.budget(7_000);
        let (result, clocks) = rig.run(&[OneDevice::new("x", "external", "external")]);
        assert_eq!(result.err().unwrap(), refused("no PPS edge on device 0 within 1100 ms"));
        assert_eq!(rig.count(0, "set_time_now"), 3, "a preset per attempt");
        assert_eq!(rig.count(0, "set_time_next_pps"), 0, "no arm without an observed edge");
        // The deadline is 1100 ms after the end of the read that gave the old latch, and only a read that began then and still saw it shows no edge: one read, then 1100 polls 1 ms apart.
        assert_eq!(rig.count(0, "time_last_pps"), 3 * 1_101);
        assert_eq!(rig.bundle.time_setting(), TimeSetting::Refused { unjudged: false }, "a demonstrated missing PPS is judged");
        assert_eq!(clocks.allocate_id().unwrap(), ClockRegistry::new().allocate_id().unwrap(), "no root was allocated or registered by the refused Authority");
    }

    #[test]
    fn ur_07a_n2_healthy_passes_at_one_edge_and_both_devices_read_the_same_latch() {
        let rig = two(vec![], vec![]);
        rig.budget(3_000);
        let (authority, clocks) = rig.run(&chain(2));
        let authority = authority.unwrap();
        let check = rig.bundle.time_check().unwrap();
        assert_eq!((check.attempts, check.time_delta_ticks.clone()), (1, vec![0, 0]));
        assert_eq!(rig.calls(0), ["set_sources internal internal", F_CALL, "set_time_next_pps 0"]);
        assert_eq!(rig.calls(1), ["set_sources external external", F_CALL, "set_time_next_pps 0"]);
        assert_eq!(rig.bundle.time_now_of(0).unwrap(), rig.bundle.time_now_of(1).unwrap());
        assert_eq!(epoch_of(&clocks, &authority), EpochRef::Pps { set_by: "ezsdr.radio.uhd.set_time_next_pps:a;b".to_owned() });
    }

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

    #[test]
    fn ur_40_a_follower_read_that_fails_at_connect_is_refused() {
        let rig = two(vec![], vec![FakeFault::LostOnCall("time_now", 1)]);
        rig.budget(3_000);
        let (authority, clocks) = rig.run(&chain(2));
        let error = authority.err().expect("the follower's failing read refuses the Authority");
        assert!(error.starts_with("UR-7: device 1: ") && error.contains("lost on time_now"), "{error}");
        assert_ne!(clocks.allocate_id().unwrap(), ClockRegistry::new().allocate_id().unwrap(), "the procedure passed and the root was allocated, so the failure is UR-40's read");
        assert!(rig.fakes[0].marked_lost() && rig.fakes[1].marked_lost(), "every leaf is marked");
    }

    #[test]
    fn ur_07a_n2_a_late_arm_on_device_1_is_retried_and_passes_on_attempt_2() {
        // Attempt 1: device 1's arm lands an edge late, so at the check its latch is its running count. Attempt 2's preset cancels that pending arm and everything is reset at one edge.
        let rig = two(vec![], vec![FakeFault::ArmLate(1)]);
        rig.budget(7_000);
        let (authority, _clocks) = rig.run(&chain(2));
        let _authority = authority.unwrap();
        let check = rig.bundle.time_check().unwrap();
        assert_eq!(check.attempts, 2);
        assert_eq!(check.retried, ["device 1: last_pps 200400000000 is not the set time 0"]);
        assert_eq!(check.time_delta_ticks, [0, 0]);
        for i in 0..2 {
            assert_eq!((rig.count(i, "set_time_now"), rig.count(i, "set_time_next_pps")), (2, 2), "device {i}: a preset and an arm per attempt");
        }
    }

    #[test]
    fn ur_07a_n2_a_late_arm_on_every_attempt_is_refused_naming_device_1() {
        let rig = two(vec![], vec![FakeFault::ArmLate(usize::MAX)]);
        rig.budget(7_000);
        let (result, _clocks) = rig.run(&chain(2));
        assert_eq!(result.err().unwrap(), refused("device 1: last_pps 200398000000 is not the set time 0"));
        for i in 0..2 {
            assert_eq!((rig.count(i, "set_time_now"), rig.count(i, "set_time_next_pps")), (3, 3), "device {i}");
        }
    }

    #[test]
    fn ur_07a_n2_no_pps_on_device_1_is_refused_and_a_stale_zero_latch_does_not_pass() {
        // Device 1's latch reads its reset value 0 for ever, which is the set time: only its count shows it was never reset.
        let rig = two(vec![], vec![FakeFault::NoPps]);
        rig.budget(7_000);
        let (result, _clocks) = rig.run(&chain(2));
        assert_eq!(result.err().unwrap(), refused("device 1: no PPS edge by the check (its last_pps stayed 0)"));
        for i in 0..2 {
            assert_eq!((rig.count(i, "set_time_now"), rig.count(i, "set_time_next_pps")), (3, 3), "device {i}");
        }
    }

    #[test]
    fn ur_07a_an_edge_that_passes_while_the_arms_are_issued_voids_the_attempt() {
        let rig = two(vec![], vec![]);
        rig.budget(7_000);
        rig.fakes[1].slow_next_arm(Duration::from_secs(1));
        let (authority, _clocks) = rig.run(&chain(2));
        let _authority = authority.unwrap();
        let check = rig.bundle.time_check().unwrap();
        assert_eq!((check.attempts, check.retried.clone(), check.time_delta_ticks.clone()), (2, vec![STRADDLE.to_owned()], vec![0, 0]));
        for i in 0..2 {
            assert_eq!((rig.count(i, "set_time_now"), rig.count(i, "set_time_next_pps")), (2, 2), "device {i}");
        }
    }

    #[test]
    fn ur_07a_a_wide_bracket_is_read_again_inside_the_deadline() {
        let rig = two(vec![], vec![]);
        rig.budget(3_000);
        *rig.fakes[1].slow_next_read.lock().unwrap() = Some(Duration::from_millis(50));
        let (authority, _clocks) = rig.run(&chain(2));
        let _authority = authority.unwrap();
        let check = rig.bundle.time_check().unwrap();
        assert_eq!((check.attempts, check.rereads), (1, 1));
        assert_eq!(rig.clock.now(), rig.start + Duration::from_millis(2_060));
    }

    #[test]
    fn ur_07a_a_reversed_bracket_is_read_again() {
        // Device 0's second `time_now` of round 1 (tb) comes back 5 ms behind its first (ta): its clock was stepped, so there is no bracket. Round 1 is read again, never judged.
        let rig = two(vec![], vec![]);
        rig.budget(3_000);
        rig.fakes[0].step_back_on_read(1, 5 * MS10 / 10);
        let (authority, _clocks) = rig.run(&chain(2));
        let _authority = authority.unwrap();
        let check = rig.bundle.time_check().unwrap();
        assert_eq!((check.attempts, check.rereads), (1, 1), "the reversed round was read again");
        assert_eq!(check.time_delta_ticks, [0, MS10 / 2], "judged on round 2, whose bracket is the stepped clock's");
    }

    #[test]
    fn ur_07a_a_second_attempt_starts_after_a_preset_that_did_not_take_effect() {
        // The preset of attempt 1 answers success and changes nothing: the first edge's latch is the running count, below the preset time. v3 retries; the next attempt's preset takes effect.
        let rig = two(vec![], vec![]);
        rig.budget(7_000);
        rig.fakes[0].ignore_next_set_time_now(1);
        let (authority, _clocks) = rig.run(&chain(2));
        let _authority = authority.unwrap();
        let check = rig.bundle.time_check().unwrap();
        assert_eq!(check.attempts, 2);
        assert_eq!(check.retried, [below_preset(MCR as i64)]);
        assert_eq!(rig.count(0, "set_time_next_pps"), 1, "no arm on the attempt whose first edge was below the preset");
    }

    #[test]
    fn ur_07a_the_record_of_a_refused_or_immediate_authority_replaces_the_one_before() {
        // One Bundle, three Authorities in turn: the external PPS leaves a record, a refused one (wrong list length) and an immediate set (`internal` time source) leave none.
        let rig = rig(vec![FakeConfig::default()]);
        rig.budget(3_000);
        let (first, _clocks) = rig.run(&[OneDevice::new("x", "external", "external")]);
        first.unwrap();
        assert_eq!(rig.bundle.time_check().map(|c| c.attempts), Some(1));
        let (refused, _clocks) = rig.run(&[]);
        assert!(refused.is_err());
        assert!(rig.bundle.time_check().is_none(), "a refused construction clears the record");
        rig.budget(3_000);
        rig.run(&[OneDevice::new("x", "external", "external")]).0.unwrap();
        assert!(rig.bundle.time_check().is_some());
        rig.run(&[OneDevice::new("x", "internal", "internal")]).0.unwrap();
        assert!(rig.bundle.time_check().is_none(), "an immediate set leaves none");
    }

    #[test]
    fn ur_07a_a_read_that_crosses_the_next_edge_is_void_and_the_next_attempt_passes() {
        let rig = two(vec![], vec![]);
        rig.budget(7_000);
        *rig.fakes[1].slow_next_read.lock().unwrap() = Some(Duration::from_millis(1_050));
        let (authority, _clocks) = rig.run(&chain(2));
        let _authority = authority.unwrap();
        let check = rig.bundle.time_check().unwrap();
        assert_eq!(check.attempts, 2);
        assert_eq!(check.retried, ["the reads ended 1061 ms after the edge's bracket began (950 ms allowed)"]);
        assert_eq!(rig.count(0, "set_time_next_pps"), 2);
    }

    #[test]
    fn ur_07a_a_lost_device_ends_the_procedure_and_marks_every_leaf() {
        let rig = two(vec![], vec![FakeFault::LostOnCall("time_now", 0)]);
        rig.budget(7_000);
        let (result, _clocks) = rig.run(&chain(2));
        let error = result.err().unwrap();
        assert!(error.starts_with("UR-7: device 1: ") && error.contains("lost on time_now"), "{error}");
        assert!(rig.fakes[0].marked_lost() && rig.fakes[1].marked_lost(), "every leaf is marked");
        assert_eq!(rig.count(0, "set_time_next_pps"), 1, "no second attempt");
    }

    #[test]
    fn ur_07a_a_lost_pps_setup_on_device_1_marks_every_leaf() {
        // UR-29, UR-5h: device 1 is lost at its `set_time_next_pps`; the Authority refuses and its Bundle is dropped by the caller: every leaf is marked, so both are kept to the process end (F2).
        // One-line wrong change: the stamp marking only the leaf that answered.
        let rig = two(vec![], vec![FakeFault::LostOnCall("set_time_next_pps", 0)]);
        rig.budget(7_000);
        let (result, _clocks) = rig.run(&chain(2));
        let error = result.err().unwrap();
        assert!(error.starts_with("UR-7: device 1: ") && error.contains("lost on set_time_next_pps"), "{error}");
        assert!(rig.fakes[0].marked_lost() && rig.fakes[1].marked_lost(), "every leaf is marked");
    }

    #[test]
    fn ur_07a_a_failed_call_is_not_retried() {
        let rig = two(vec![], vec![]);
        rig.budget(7_000);
        rig.fakes[1].fail_next_time_now(DeviceError::failed("boom"));
        let (result, _clocks) = rig.run(&chain(2));
        assert_eq!(result.err().unwrap(), "UR-7: device 1: boom");
        assert!(rig.fakes[1].fail_next_time_now_taken(), "the verification call was reached");
        assert!(!rig.fakes[0].marked_lost() && !rig.fakes[1].marked_lost(), "a failure that is not a loss marks nothing");
        assert_eq!((rig.count(0, "set_time_next_pps"), rig.count(1, "set_time_next_pps")), (1, 1));
        assert_eq!(rig.bundle.time_setting(), TimeSetting::Unset, "a device call that failed is neither a refusal nor a pass");
    }

    #[test]
    fn ur_07a_a_first_anchor_that_fails_after_a_passing_procedure_leaves_no_record() {
        // The procedure passes (device 0's reads take 5 ms each: a 5 ms bracket) but the Authority's first time read is not exact on the manual clock, so `new` is refused: the
        // record must not say the time was set. One-line wrong change: the record written when the procedure passes, not when the Authority is built.
        let rig = rig(vec![faults(vec![FakeFault::SlowTimeRead(Duration::ZERO)])]);
        rig.budget(3_000);
        let (result, _clocks) = rig.run(&[OneDevice::new("x", "external", "external")]);
        let error = result.err().unwrap();
        assert!(error.starts_with("UR-7: the device's first time read"), "{error}");
        assert_eq!(rig.bundle.time_setting(), TimeSetting::Unset);
    }

    #[test]
    fn ur_07a_n1_arms_that_apply_a_second_late_are_refused_not_passed() {
        let rig = rig(vec![faults(vec![FakeFault::ArmLate(usize::MAX)])]);
        rig.budget(7_000);
        let (result, _clocks) = rig.run(&[OneDevice::new("x", "external", "external")]);
        assert_eq!(result.err().unwrap(), refused("device 0: last_pps 200398000000 is not the set time 0"));
        assert_eq!((rig.count(0, "set_time_now"), rig.count(0, "set_time_next_pps")), (3, 3));
    }

    #[test]
    fn ur_07a_a_stalled_poll_voids_the_attempt_by_the_edge_bracket() {
        let rig = two(vec![], vec![]);
        rig.budget(7_000);
        rig.fakes[0].slow_latch_read_from(rig.start + Duration::from_millis(1_990), Duration::from_millis(200));
        let (authority, _clocks) = rig.run(&chain(2));
        let _authority = authority.unwrap();
        let check = rig.bundle.time_check().unwrap();
        assert_eq!((check.attempts, check.retried.clone()), (2, vec!["the set edge was only placed within 201 ms (more than 100 ms)".to_owned()]));
    }

    #[test]
    fn ur_07a_a_first_latch_read_that_stalls_across_a_timely_edge_is_not_a_missing_pps() {
        // The first latch read begins at S and returns 1.05 s later with the latch of the edge at S+1 (the fake samples at the end of the stall): that value is the old one, and the next
        // edge, due within a second of it, comes at S+2, inside the deadline measured from the end of that read. One-line wrong change: the deadline measured from the start of the wait.
        let rig = two(vec![], vec![]);
        rig.budget(7_000);
        rig.fakes[0].slow_latch_read_from(rig.start, Duration::from_millis(1_050));
        let (authority, _clocks) = rig.run(&chain(2));
        let _authority = authority.unwrap();
        let check = rig.bundle.time_check().unwrap();
        assert_eq!((check.attempts, check.retried.clone()), (1, Vec::<String>::new()));
    }

    #[test]
    fn ur_07a_a_slow_read_that_sampled_early_does_not_show_a_missing_edge_and_a_late_read_may_see_the_change() {
        // A poll at S+5 ms samples the old latch at once and its reply takes 1.3 s (after the deadline S+1.1 s, measured from the end of the first read); the edge came at S+1. The poll began
        // before the deadline, so it shows nothing, and the next read, which begins after the deadline, sees the change and is judged by it. One-line wrong change: the deadline tested on
        // the end of a read, or tested before the change.
        let rig = two(vec![], vec![]);
        rig.budget(7_000);
        rig.fakes[0].early_latch_read_from(rig.start + Duration::from_millis(5), Duration::from_millis(1_300));
        let (authority, _clocks) = rig.run(&chain(2));
        let _authority = authority.unwrap();
        let check = rig.bundle.time_check().unwrap();
        assert_eq!((check.attempts, check.retried.clone()), (1, Vec::<String>::new()));
    }

    #[test]
    fn ur_07a_n2_every_attempt_void_is_refused_after_exactly_3_arms() {
        let rig = two(vec![], vec![]);
        rig.budget(7_000);
        rig.fakes[1].slow_every_read(Duration::from_millis(950));
        let (result, _clocks) = rig.run(&chain(2));
        assert_eq!(result.err().unwrap(), refused("the reads ended 961 ms after the edge's bracket began (950 ms allowed)"));
        assert_eq!(rig.bundle.time_setting(), TimeSetting::Refused { unjudged: true }, "every attempt was void: nothing was shown either way");
        for i in 0..2 {
            assert_eq!((rig.count(i, "set_time_now"), rig.count(i, "set_time_next_pps")), (3, 3), "device {i}");
        }
    }

    #[test]
    fn ur_07a_a_refusal_is_unjudged_only_when_no_attempt_showed_a_failure() {
        // A void attempt (an edge passed while the arms were issued) followed by two attempts whose follower arm is a second late: the refusal text is the last reason, and the run
        // is judged (two attempts showed a mismatch). The next construction clears the flag. One-line wrong change: the flag set by any void attempt, or never cleared.
        let rig = two(vec![], vec![FakeFault::ArmLate(usize::MAX)]);
        rig.budget(7_000);
        rig.fakes[1].slow_next_arm(Duration::from_secs(1));
        let (result, _clocks) = rig.run(&chain(2));
        assert_eq!(result.err().unwrap(), refused("device 1: last_pps 200398000000 is not the set time 0"));
        assert_eq!(rig.bundle.time_setting(), TimeSetting::Refused { unjudged: false });
        rig.bundle.set_time_setting(TimeSetting::Refused { unjudged: true });
        assert!(rig.run(&[]).0.is_err());
        assert_eq!(rig.bundle.time_setting(), TimeSetting::Unset, "a construction clears it, a refused one included");
    }

    #[test]
    fn ur_07e_a_follower_whose_pps_leads_by_5_ms_passes_the_stated_limit() {
        let rig = two(vec![], vec![FakeFault::PpsOffset(-5_000_000)]);
        rig.budget(3_000);
        let (authority, _clocks) = rig.run(&chain(2));
        let _authority = authority.unwrap();
        let check = rig.bundle.time_check().unwrap();
        assert_eq!((check.attempts, check.time_delta_ticks.clone()), (1, vec![0, 1_000_000]));
    }

    #[test]
    fn ur_07e_a_lead_larger_than_bound_passes_when_the_reads_are_slow_by_the_bracket() {
        // The limit is the distance outside the read bracket, not the lead: device 1 leads by 12 ms, but a slow third device (5 ms) widens device 0's bracket to 5 ms, so device 1 lies 7 ms
        // outside it (1 400 000 ticks) and passes. One-line wrong change: the distance taken from `ta` alone.
        let rig = rig(vec![faults(vec![]), faults(vec![FakeFault::PpsOffset(-12_000_000)]), faults(vec![FakeFault::SlowTimeRead(Duration::ZERO)])]);
        rig.budget(3_000);
        let (authority, _clocks) = rig.run(&chain(3));
        let _authority = authority.unwrap();
        let check = rig.bundle.time_check().unwrap();
        assert_eq!((check.attempts, check.time_delta_ticks.clone()), (1, vec![0, 1_400_000, 0]));
    }

    #[test]
    fn ur_07e_a_follower_whose_pps_leads_by_more_than_bound_is_refused() {
        let rig = two(vec![], vec![FakeFault::PpsOffset(-10_000_005)]);
        rig.budget(7_000);
        let (result, _clocks) = rig.run(&chain(2));
        assert_eq!(result.err().unwrap(), refused("device 1: time_now differs from device 0's by 2000001 ticks (more than 10 ms)"));
        assert_eq!(rig.count(1, "set_time_next_pps"), 3);
    }

    #[test]
    fn ur_07e_a_follower_whose_pps_lags_by_less_than_its_arm_delivery_passes_the_stated_limit() {
        // Its arm reaches it 2 ms after device 0's edge, after its own edge 0.5 ms behind: it takes the next edge with device 0.
        let rig = two(vec![], vec![FakeFault::PpsOffset(500_000)]);
        rig.budget(3_000);
        rig.fakes[1].slow_next_arm(Duration::from_millis(2));
        let (authority, _clocks) = rig.run(&chain(2));
        let _authority = authority.unwrap();
        let check = rig.bundle.time_check().unwrap();
        assert_eq!((check.attempts, check.time_delta_ticks.clone()), (1, vec![0, 100_000]));
    }

    #[test]
    fn ur_07a_n1_two_late_arms_then_a_good_one_pass_on_attempt_3() {
        // Each attempt's preset cancels the late arm of the one before. Without it attempt 3's first edge would fire attempt 2's pending arm, read 0 as the first edge, and the
        // correct reset at the next edge would be 0 → 0, no change: refused although the device was reset.
        let rig = rig(vec![faults(vec![FakeFault::ArmLate(2)])]);
        rig.budget(7_000);
        let (authority, _clocks) = rig.run(&[OneDevice::new("x", "external", "external")]);
        let _authority = authority.expect("the third arm is on time");
        let check = rig.bundle.time_check().unwrap();
        assert_eq!(check.attempts, 3);
        assert_eq!(check.retried, ["device 0: last_pps 200400000000 is not the set time 0", "device 0: last_pps 200398000000 is not the set time 0"]);
        assert_eq!((rig.count(0, "set_time_now"), rig.count(0, "set_time_next_pps")), (3, 3));
    }

    #[test]
    fn ur_07a_a_follower_that_lost_its_pps_cannot_pass_on_an_old_count() {
        // Device 1 has no PPS and its count is set so that, without the preset, it would read device 0's at the check (0.010 s): its stale latch 0 and that count would pass it.
        let rig = two(vec![], vec![FakeFault::NoPps]);
        rig.budget(7_000);
        rig.fakes[1].set_time(-2 * MCR as i64);
        let (result, _clocks) = rig.run(&chain(2));
        assert_eq!(result.err().unwrap(), refused("device 1: no PPS edge by the check (its last_pps stayed 0)"));
        assert_eq!(rig.count(1, "set_time_now"), 3, "the preset reaches the follower in every attempt");
    }
}
