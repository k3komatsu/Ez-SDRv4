//! The PPS arm's rule on any [`Device`] (UR-34): A10 runs it on a USRP as
//! `hw_pps_arm_applies_at_the_next_edge`, and `rehearsal_hw_pps_arm_applies_at_the_next_edge`
//! runs the same helper on a `FakeDevice`, with a broken arm's and a delayed arm's rehearsals beside it.
//!
//! The verdict is computed from the clock the caller supplies, never from a sleep having been
//! exact (`now()` reads that clock, `sleep_until(t)` returns only once it reads `t` or more).
//! The observed edge is bracketed, `(lo, hi]`: it came after the last read that still saw the old
//! latch began and not after the read that saw the new one ended. Every later read is placed from
//! that bracket, and a read or a call that ran past the edge it was meant to sit before is a
//! missed window: the attempt is repeated, and after `ATTEMPTS` of them the verdict is
//! `Inconclusive`. A scheduling delay is never a `Fail`.

use std::time::Duration;

use ezsdr_radio_uhd::Device;

/// How often step 1 looks for the next PPS edge.
const POLL: Duration = Duration::from_millis(10);
/// How long step 1 polls, after its first read, before it gives up on proving anything.
const EDGE_WAIT: Duration = Duration::from_secs(3);
/// How much later than a second an unchanged read must begin to prove that no edge came.
const NO_EDGE_MARGIN: Duration = Duration::from_millis(50);
/// The widest bracket that still places the later reads: a wider one means the polling was delayed.
const MAX_BRACKET: Duration = Duration::from_millis(100);
/// The attempts a missed window is repeated in before the verdict is `Inconclusive`.
const ATTEMPTS: usize = 3;
/// The armed time is the observed latch plus this many seconds and a quarter: no latch the device holds anyway (the observed one plus whole seconds) can be it, so a setter
/// that does nothing is not mistaken for one that works.
const ARMED_AHEAD_SECONDS: i64 = 1000;
const ARMED_QUARTER: i64 = 4;

/// What the helper concluded.
#[derive(Debug)]
pub enum Outcome {
    /// The next edge held exactly the armed time and `time_now` ran on from it.
    Pass,
    /// A device call failed, or the arm behaved wrongly inside windows that were observed.
    Fail(String),
    /// Every attempt had a read or a call run past the edge it was meant to sit before: the arm was not judged.
    Inconclusive(String),
}

/// Why one attempt did not end in a verdict.
enum Stop {
    Failed(String),
    Missed(String),
}

/// Arms `device.set_time_next_pps` 300 ms after an observed PPS edge, and checks that `time_now` is not touched before the next edge, and that the
/// edge after latches exactly the armed time while `time_now` runs on from it (UR-3, UR-34).
/// The pending arm is cancelled with `set_time_zero(false)` after every attempt, `Err` included; a cleanup that fails is a `Fail` of its own, with its text.
pub fn pps_arm_applies_at_the_next_edge(device: &dyn Device, now: &dyn Fn() -> Duration, sleep_until: &dyn Fn(Duration)) -> Outcome {
    let mut missed = Vec::new();
    for _ in 0..ATTEMPTS {
        let attempt = arm_and_read(device, now, sleep_until);
        // Always: an arm left pending would change the next attempt's or step's time axis.
        if let Err(e) = device.set_time_zero(false) {
            return Outcome::Fail(format!("the cleanup set_time_zero(false) failed, an arm may be left pending: {} (the attempt: {})", e.message, describe(&attempt)));
        }
        match attempt {
            Ok(()) => return Outcome::Pass,
            Err(Stop::Failed(message)) => return Outcome::Fail(message),
            Err(Stop::Missed(why)) => missed.push(why),
        }
    }
    Outcome::Inconclusive(format!("{ATTEMPTS} attempts missed their window: {}", missed.join("; ")))
}

fn describe(attempt: &Result<(), Stop>) -> String {
    match attempt {
        Ok(()) => "passed".to_owned(),
        Err(Stop::Failed(message)) => format!("failed: {message}"),
        Err(Stop::Missed(why)) => format!("missed its window: {why}"),
    }
}

fn arm_and_read(device: &dyn Device, now: &dyn Fn() -> Duration, sleep_until: &dyn Fn(Duration)) -> Result<(), Stop> {
    let failed = |step: &str, call: &str, e: ezsdr_radio_uhd::DeviceError| Stop::Failed(format!("{step}: {call} failed: {}", e.message));
    let second = Duration::from_secs(1);
    // 1. The next edge: the first read that differs from the first one. The edge `E` lies in
    // `(lo, hi]`: after the last unchanged read began, not after the changed one ended. A device
    // that serves a read late (the first one included) must not look like one with no edge: it is
    // no edge only when an unchanged read *began* more than a second (and a margin) after the
    // first one ended, for that read was certainly served after the next edge.
    let began = now();
    let p0 = device.time_last_pps().map_err(|e| failed("step 1", "time_last_pps", e))?;
    let first_end = now();
    let mut lo = began;
    let (hi, p1) = loop {
        sleep_until(now() + POLL);
        let before = now();
        let seen = device.time_last_pps().map_err(|e| failed("step 1", "time_last_pps", e))?;
        let after = now();
        if seen != p0 {
            break (after, seen);
        }
        if before > first_end + Duration::from_secs(1) + NO_EDGE_MARGIN {
            return Err(Stop::Failed(format!("step 1: no PPS edge: time_last_pps stayed {p0} in a read that began at {before:?}, over a second after the first read ended at {first_end:?}")));
        }
        lo = before;
        if after.saturating_sub(first_end) >= EDGE_WAIT {
            return Err(Stop::Missed(format!("step 1: {EDGE_WAIT:?} of polling, none of its reads late enough to prove there was no edge (last {before:?} to {after:?})")));
        }
    };
    if hi - lo > MAX_BRACKET {
        return Err(Stop::Missed(format!("step 1: the edge was only placed within {:?} ({lo:?} to {hi:?})", hi - lo)));
    }
    // 2. The arm, 300 ms after the bracket: it applies at the edge after `E`, which is after
    // `lo + 1 s`, so the call must have ended by then.
    sleep_until(hi + Duration::from_millis(300));
    let mcr = device.master_clock_rate() as i64;
    // The clock's own reading just before the arm, bracketed: step 3 asks that the clock has run on from it, which a setter that moves `time_now` at the call does not.
    let pre_started = now();
    let pre_arm = device.time_now().map_err(|e| failed("step 2", "time_now", e))?;
    let pre_ended = now();
    let Some(armed) = ARMED_AHEAD_SECONDS.checked_mul(mcr).and_then(|ahead| p1.checked_add(ahead)).and_then(|t| t.checked_add(mcr / ARMED_QUARTER)) else {
        return Err(Stop::Failed(format!("step 2: the armed time (the observed latch {p1} + {ARMED_AHEAD_SECONDS} s + a quarter second at {mcr} Hz) overflows a tick count")));
    };
    device.set_time_next_pps(armed).map_err(|e| failed("step 2", &format!("set_time_next_pps({armed})"), e))?;
    let armed_at = now();
    if armed_at > lo + second {
        return Err(Stop::Missed(format!("step 2: the arm call ended at {armed_at:?}, after the edge it was meant to precede (the observed edge in ({lo:?}, {hi:?}])")));
    }
    // 3. 600 ms after the bracket the arm has not applied yet: the edge it applies at is still
    // ahead, so the latch is the observed edge's, and `time_now` has run on from its reading before the arm.
    sleep_until(hi + Duration::from_millis(600));
    let read_from = now();
    let before_edge = device.time_last_pps().map_err(|e| failed("step 3", "time_last_pps", e))?;
    let clock = device.time_now().map_err(|e| failed("step 3", "time_now", e))?;
    let read_at = now();
    if read_at > lo + second {
        return Err(Stop::Missed(format!("step 3: the read ended at {read_at:?}, after the next edge (the observed edge in ({lo:?}, {hi:?}])")));
    }
    if before_edge != p1 {
        return Err(Stop::Failed(format!("step 3: time_last_pps {before_edge} at {read_at:?} is not the observed edge's {p1}: the arm applied before the next edge (armed {armed})")));
    }
    let Some(ran) = clock.checked_sub(pre_arm) else {
        return Err(Stop::Failed(format!("step 3: time_now {clock} - its reading {pre_arm} before the arm overflows a tick count")));
    };
    let ran = ran as f64 / mcr as f64;
    let (low, high) = (read_from.as_secs_f64() - pre_ended.as_secs_f64() - 0.05, read_at.as_secs_f64() - pre_started.as_secs_f64() + 0.05);
    if !(low..=high).contains(&ran) {
        return Err(Stop::Failed(format!(
            "step 3: time_now {clock} is {ran} s past its reading {pre_arm} before the arm, outside [{low}, {high}] s: the device time changed before the next PPS edge (armed {armed})"
        )));
    }
    // 4. 1.4 s after the bracket the next edge has passed and the one after it has not: the
    // latch is exactly the armed time, and `time_now` is that far past it.
    sleep_until(hi + Duration::from_millis(1400));
    let t_before = now();
    let latched = device.time_last_pps().map_err(|e| failed("step 4", "time_last_pps", e))?;
    let device_now = device.time_now().map_err(|e| failed("step 4", "time_now", e))?;
    let t_after = now();
    if t_after > lo + 2 * second {
        return Err(Stop::Missed(format!("step 4: the reads ended at {t_after:?}, after the edge past the armed one (the observed edge in ({lo:?}, {hi:?}])")));
    }
    if latched != armed {
        return Err(Stop::Failed(format!("step 4: time_last_pps {latched} after the next edge is not the armed {armed} (the observed edge {p1} in ({lo:?}, {hi:?}])")));
    }
    let Some(ticks) = device_now.checked_sub(armed) else {
        return Err(Stop::Failed(format!("step 4: time_now {device_now} - the armed {armed} overflows a tick count")));
    };
    let held = ticks as f64 / mcr as f64;
    let low = t_before.as_secs_f64() - hi.as_secs_f64() - 1.0 - 0.05;
    let high = t_after.as_secs_f64() - lo.as_secs_f64() - 1.0 + 0.05;
    if !(low..=high).contains(&held) {
        return Err(Stop::Failed(format!("step 4: time_now - {armed} = {held} s after the next edge, outside [{low}, {high}] s: the device time did not run on from the armed edge")));
    }
    Ok(())
}
