//! The Module's time setting at one PPS edge on real devices or fakes (UR-7a to UR-7e, UR-34): D1 (`hw_time_set_two_devices`, a `Bundle` of two) and D2
//! (`hw_time_set_one_device_with_an_external_pps`, a `Bundle` of one) run `run` on USRPs, and the rehearsals in `fake.rs` run the same helper on fakes that share one driven manual
//! clock. Nothing here transmits: the helper only sets sources and time and reads time, and a TX stream open on the `Bundle` when it ends is a FAIL.
//!
//! What the verdict rests on, all from the rules. Before the procedure the helper requires distinct motherboard serials (two addresses can reach one device, UHD returning its cached
//! handle): INCONCLUSIVE otherwise. The Authority's own refusal (a device that took no PPS edge, an arm that did not apply, a follower more than 10 ms from device 0: UR-7c) is a FAIL
//! with its reason when at least one attempt showed a failure and INCONCLUSIVE when every attempt was void (`TimeSetting::Refused { unjudged }`: the text is the same); any other error of
//! `new` (a device call that failed, a reference that did not lock after the retries) is INCONCLUSIVE. Once `new` returned, [`judge`] reads what the helper recorded: each device's
//! fresh `time_now` against the host time since the set edge's bracket `(lo, hi]` (the Authority's record), within 10 ms, and a fresh comparison of the devices' `time_now` within 10 ms.

use std::sync::Arc;
use std::time::Duration as Wall;

use ezsdr_kernel::module_api::Authority;
use ezsdr_kernel::time::{ClockDomainKind, ClockRegistry, EpochRef};
use ezsdr_radio_uhd::{Bundle, Device, DeviceAuthority, Dir, OneDevice, TimeSetting};
use serde_json::json;

use super::open_with_pll_retries;

/// The attempts the procedure may need (UR-7d); the Authority refuses after the third, so a larger count is itself a failure.
pub const MAX_ATTEMPTS: usize = 3;
/// The fresh comparison's bound and the widest device-0 bracket it is read in (UR-7c's `BOUND`).
const COMPARE_BOUND: Wall = Wall::from_millis(10);
/// The widest a fresh read's bracket and the set edge's bracket may be for the count check to mean 10 ms: the allowed range is the host time since the set edge widened by both, so a
/// wider one makes the check coarser than the bound it claims, and the run is INCONCLUSIVE.
pub const WIDTH_CAP: Wall = Wall::from_millis(10);
/// The rounds the fresh comparison is read in before a scheduling delay makes it inconclusive.
const COMPARE_TRIES: usize = 3;
/// D2: the later edges read after the procedure, each waited for at most `EDGE_DEADLINE`, polled `EDGE_POLL` apart.
const LATER_EDGES: usize = 3;
const EDGE_DEADLINE: Wall = Wall::from_millis(1_500);
const EDGE_POLL: Wall = Wall::from_millis(10);

/// What one run concluded.
#[derive(Debug, PartialEq)]
pub enum Verdict {
    Pass,
    /// The rule was broken, with the reason.
    Fail(String),
    /// Nothing was judged (a device call failed, a read was delayed), with the reason.
    Inconclusive(String),
}

/// The printed line and the verdict it ends in.
#[derive(Debug)]
pub struct Report {
    pub verdict: Verdict,
    pub line: String,
}

impl Report {
    /// Prints the line (a failing test's output keeps it), then panics unless it passed.
    pub fn finish(self) {
        println!("{}", self.line);
        assert!(self.verdict == Verdict::Pass, "{}", self.line);
    }
}

/// One device's `time_now` read after `new` returned, and the ticks the host clock says it should hold: `time_now` at a host instant `t` is `t` minus an instant of the set edge's
/// bracket `(lo, hi]`, so between `read_start - hi` and `read_end - lo`.
#[derive(Debug, Clone)]
pub struct DeviceCount {
    /// The host time the read took: `ended - started`.
    pub width: Wall,
    pub ticks: i64,
    pub expect_min: i64,
    pub expect_max: i64,
}

/// What the helper read once `new` returned, in the units the verdict is judged in.
#[derive(Debug, Clone)]
pub struct Reading {
    pub attempts: usize,
    /// Each device's fresh count against the host clock.
    pub counts: Vec<DeviceCount>,
    /// How far device 1's `time_now` lies outside device 0's bracket, `None` for one device.
    pub compare_ticks: Option<i64>,
    /// The set edge's bracket `hi - lo`.
    pub edge_width: Wall,
}

/// `Some(reason)` when the set edge's bracket or a fresh read's is wider than `cap`: the count check then cannot resolve 10 ms, and nothing is judged from it.
pub fn unjudgeable(r: &Reading, cap: Wall) -> Option<String> {
    if r.edge_width > cap {
        return Some(format!("the set edge's bracket is {} µs wide (more than {} µs): the counts cannot be judged to 10 ms", r.edge_width.as_micros(), cap.as_micros()));
    }
    let (i, c) = r.counts.iter().enumerate().find(|(_, c)| c.width > cap)?;
    Some(format!("device {i}'s fresh time_now read took {} µs (more than {} µs): the counts cannot be judged to 10 ms", c.width.as_micros(), cap.as_micros()))
}

fn ticks_of(mcr: u64, d: Wall) -> i64 {
    (d.as_nanos() * mcr as u128 / 1_000_000_000) as i64
}

/// `Err(reason)` when a reading breaks a rule: no or more than `MAX_ATTEMPTS` attempts, a fresh comparison more than 10 ms apart (checked first), a device whose count is more than
/// 10 ms outside what the host clock says it should hold since the set edge.
pub fn judge(mcr: u64, r: &Reading) -> Result<(), String> {
    if r.attempts == 0 {
        return Err("no attempt is recorded: the time was not set at one PPS edge".to_owned());
    }
    if r.attempts > MAX_ATTEMPTS {
        return Err(format!("{} attempts, more than {MAX_ATTEMPTS}", r.attempts));
    }
    let bound = ticks_of(mcr, COMPARE_BOUND);
    if let Some(distance) = r.compare_ticks {
        if distance > bound {
            return Err(format!("device 1's time_now is {distance} ticks outside device 0's bracket (more than {bound} ticks, 10 ms)"));
        }
    }
    for (i, c) in r.counts.iter().enumerate() {
        if c.ticks < c.expect_min - bound || c.ticks > c.expect_max + bound {
            return Err(format!(
                "device {i}: the count {} ticks is not within {bound} ticks (10 ms) of the time since the set edge ({} to {} ticks): it does not count from the set edge",
                c.ticks, c.expect_min, c.expect_max
            ));
        }
    }
    Ok(())
}

/// The root epoch the Authority must register for `list` (UR-7): `pps` when the time is set at a PPS edge (two or more devices, or device 0's time source is not `internal`) and
/// device 0's PPS comes from its 10 MHz's source (its time source is `internal` or its clock source), else `arbitrary`.
pub fn expected_epoch(list: &[OneDevice]) -> &'static str {
    let at_an_edge = list.len() > 1 || list[0].time_source != "internal";
    if at_an_edge && (list[0].time_source == "internal" || list[0].time_source == list[0].clock_source) { "pps" } else { "arbitrary" }
}

fn epoch_name(clocks: &ClockRegistry, authority: &DeviceAuthority) -> &'static str {
    match clocks.get(authority.root()).map(|domain| domain.kind).ok() {
        Some(ClockDomainKind::Root { epoch: EpochRef::Pps { .. }, .. }) => "pps",
        Some(ClockDomainKind::Root { epoch: EpochRef::Arbitrary { .. }, .. }) => "arbitrary",
        _ => "other",
    }
}

/// Device 1's `time_now` read between two reads of device 0's: the distance outside `[a, c]`, in a bracket of at most 10 ms; a delayed round is read again, `COMPARE_TRIES` in all.
fn fresh_comparison(bundle: &Bundle, mcr: u64) -> Result<i64, String> {
    let bound = ticks_of(mcr, COMPARE_BOUND);
    let read = |i: usize| bundle.time_now_of(i).map_err(|e| format!("a time_now read failed: {e}"));
    for _ in 0..COMPARE_TRIES {
        let (a, b, c) = (read(0)?, read(1)?, read(0)?);
        if c >= a && c - a <= bound {
            return Ok(if b < a { a - b } else { b.saturating_sub(c).max(0) });
        }
    }
    Err(format!("{COMPARE_TRIES} rounds of the comparison were wider than 10 ms or reversed (a delayed read)"))
}

/// D2's informational reads: up to `LATER_EDGES` latch changes of the device after the procedure, each waited for at most `EDGE_DEADLINE` of the host clock; `none` ends the reads.
/// Never a verdict: later latches are inexact (S4c).
fn later_edges(bundle: &Bundle) -> String {
    let host = Device::host(bundle);
    let mut found = Vec::new();
    let Ok(mut last) = bundle.time_last_pps_of(0) else { return "[unread]".to_owned() };
    for _ in 0..LATER_EDGES {
        let begun = host.now();
        let next = loop {
            host.sleep(EDGE_POLL);
            match bundle.time_last_pps_of(0) {
                Ok(seen) if seen != last => break Some(seen),
                Ok(_) if host.now().saturating_sub(begun) < EDGE_DEADLINE => {}
                _ => break None,
            }
        };
        let Some(seen) = next else {
            found.push("none".to_owned());
            break;
        };
        found.push((seen - last).to_string());
        last = seen;
    }
    format!("[{}]", found.join(","))
}

/// The first TX stream open on `bundle` when the helper ends, or `None` (the helper opens none; one that is open is a FAIL). A stream opened and closed within the run is not seen
/// here: the rehearsals read the fakes' call logs for that.
fn transmit_open(bundle: &Bundle) -> Option<usize> {
    bundle.open_streams(Dir::Tx).first().copied()
}

/// The verdict of an Authority (or a radio built on it) that refused with `error`. The refusal's text is the same whether an attempt showed a failure or every attempt was void (a
/// bracket too wide, a read too late): the `Bundle`'s record of the construction tells which, and a run that could not judge is INCONCLUSIVE, as is any error that is no refusal.
pub fn refusal_verdict(bundle: &Bundle, error: String) -> Verdict {
    match bundle.time_setting() {
        TimeSetting::Refused { unjudged: false } => Verdict::Fail(error),
        _ => Verdict::Inconclusive(error),
    }
}

/// Runs the Authority's time setting for `list` on `bundle`, reads what the verdict needs and judges it. `name` (`d1`, `d2`) and `label` (the topology or the variant) head the
/// printed line, which ends in `VERDICT <name> PASS|FAIL <reason>|INCONCLUSIVE <reason>`; `edges` adds D2's informational later-edge reads (`incr=[…]`, ticks between latches).
pub fn run(bundle: &Arc<Bundle>, list: &[OneDevice], name: &str, label: &str, edges: bool) -> Report {
    run_with(bundle, list, name, label, edges, WIDTH_CAP, &|| {})
}

/// `run` with `after_new` called once the Authority is built and before anything is read: a rehearsal's seam for a device that diverges after construction (a count set on a
/// fake's leaf). Hardware tests call `run`.
pub fn run_with(bundle: &Arc<Bundle>, list: &[OneDevice], name: &str, label: &str, edges: bool, cap: Wall, after_new: &dyn Fn()) -> Report {
    let host = Device::host(&**bundle);
    let mcr = bundle.master_clock_rate();
    let serials: Result<Vec<String>, String> = (0..bundle.len()).map(|i| bundle.serial_of(i).map_err(|e| format!("device {i}'s serial read failed: {e}"))).collect();
    let head = format!("{} {label} devices={} serials={}", name.to_uppercase(), bundle.len(), serials.as_ref().map_or("unread".to_owned(), |serials| json!(serials).to_string()));
    let finish = |verdict: Verdict, middle: String| {
        let tail = match &verdict {
            Verdict::Pass => "PASS".to_owned(),
            Verdict::Fail(reason) => format!("FAIL {reason}"),
            Verdict::Inconclusive(reason) => format!("INCONCLUSIVE {reason}"),
        };
        Report { line: format!("{head}{middle} VERDICT {name} {tail}"), verdict }
    };
    // Two addresses can reach one motherboard (UHD returns its cached device), and both arms would then set one counter: the pair needs distinct serials, checked before any call.
    let serials = match serials {
        Ok(serials) => serials,
        Err(reason) => return finish(Verdict::Inconclusive(reason), String::new()),
    };
    if let Err(error) = ezsdr_radio_uhd::distinct_serials(&serials) {
        return finish(Verdict::Inconclusive(error.message), String::new());
    }
    let clocks = Arc::new(ClockRegistry::new());
    let made = open_with_pll_retries(|| DeviceAuthority::new(bundle.clone(), clocks.clone(), list), 3, Wall::from_secs(1));
    let authority = match made {
        Ok(authority) => authority,
        Err(error) => {
            let middle = format!(" refusal={}", json!(error));
            return finish(refusal_verdict(bundle, error), middle);
        }
    };
    after_new();
    let epoch = epoch_name(&clocks, &authority);
    let rows = bundle.time_check_rows().map_or("null".to_owned(), |rows| json!(rows).to_string());
    let TimeSetting::Passed(check) = bundle.time_setting() else {
        return finish(Verdict::Inconclusive("the time was set at once, not at one PPS edge: the list has no external time source".to_owned()), format!(" epoch={epoch} time_check={rows}"));
    };
    let (lo, hi) = check.edge;
    let mut counts = Vec::new();
    for i in 0..bundle.len() {
        let (started, read, ended) = (host.now(), bundle.time_now_of(i), host.now());
        let Ok(ticks) = read else {
            return finish(Verdict::Inconclusive(format!("device {i}'s time_now read failed: {}", read.unwrap_err())), format!(" epoch={epoch} time_check={rows}"));
        };
        counts.push(DeviceCount { width: ended.saturating_sub(started), ticks, expect_min: ticks_of(mcr, started.saturating_sub(hi)), expect_max: ticks_of(mcr, ended.saturating_sub(lo)) });
    }
    let compare = if bundle.len() >= 2 { Some(fresh_comparison(bundle, mcr)) } else { None };
    let middle = format!(
        " epoch={epoch} time_check={rows} edge_ns=[{},{}] counts={} compare_ticks={}",
        lo.as_nanos(),
        hi.as_nanos(),
        json!(counts.iter().map(|c| [c.ticks, c.expect_min, c.expect_max]).collect::<Vec<_>>()),
        match &compare {
            Some(Ok(distance)) => distance.to_string(),
            Some(Err(_)) => "unread".to_owned(),
            None => "none".to_owned(),
        },
    );
    let middle = if edges { format!("{middle} incr={}", later_edges(bundle)) } else { middle };
    let middle = format!("{middle} tx_streams={}", usize::from(transmit_open(bundle).is_some()));
    if let Some(stream) = transmit_open(bundle) {
        return finish(Verdict::Fail(format!("a TX stream ({stream}) is open: the time setting never transmits")), middle);
    }
    if epoch != expected_epoch(list) {
        return finish(Verdict::Fail(format!("the root's epoch is {epoch}, not {} (UR-7)", expected_epoch(list))), middle);
    }
    let compare_ticks = match compare {
        Some(Ok(distance)) => Some(distance),
        Some(Err(reason)) => return finish(Verdict::Inconclusive(reason), middle),
        None => None,
    };
    let reading = Reading { attempts: check.attempts, counts, compare_ticks, edge_width: hi.saturating_sub(lo) };
    if let Some(reason) = unjudgeable(&reading, cap) {
        // A comparison that already failed is a demonstration whatever the widths; only the count check is lost.
        return match judge(mcr, &Reading { counts: Vec::new(), ..reading }) {
            Err(failed) => finish(Verdict::Fail(failed), middle),
            Ok(()) => finish(Verdict::Inconclusive(reason), middle),
        };
    }
    match judge(mcr, &reading) {
        Ok(()) => finish(Verdict::Pass, middle),
        Err(reason) => finish(Verdict::Fail(reason), middle),
    }
}
