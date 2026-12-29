//! The Replay radio's hardware tests (8c-2b-5, UR-13, UR-21, UR-28), written once: `tests/hardware.rs` calls each body on a real device (the TX ones after the owner's attenuator
//! confirmation) and `tests/fake.rs` calls the same body on a `FakeDevice` (the rehearsal). Each body runs a Session through the real coordinator and reads the Manifest; the rule it
//! judges the numbers by is the shared one (`ezsdr_radio::replay`: `stop_reach`, `booking_floor`, `upload_bytes`, `upload_ns`), never a copy, so a rule change turns a rehearsal red
//! without hardware (AGENTS 9).

use std::collections::BTreeMap;
use std::sync::Arc;

use ezsdr_kernel::manifest::Manifest;
use ezsdr_kernel::session::SessionAction;
use ezsdr_kernel::spec::Scalar;
use ezsdr_kernel::time::{Rational, TimePoint};
use ezsdr_radio::replay::{booking_floor, stop_reach, stop_window_ticks, upload_bytes, upload_ns};
use ezsdr_radio::x3xx::{self, ReplayTxTerms};
use ezsdr_radio_uhd::Device;
use serde_json::{Value as Json, json};

use super::{
    MCR, Run, TempDir, assembly, bench_envelope_at, bench_profile, effective_layout, events_of, events_of_unchecked, ms, past_t0, past_tx_origin, resource, rx0_tx0, section, section_unchecked,
    session_on, tx_at, verb, waveform_of, with_initial,
};

pub type Check = Result<(), String>;

thread_local! {
    static SKIPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The cells this thread's bodies skipped (a layout with too few transmit channels) since the last call: a hardware run may skip one; a rehearsal on the Fake never may.
pub fn take_skips() -> usize {
    SKIPS.with(|skips| skips.replace(0))
}

/// Opens the device a Run uses: one per Run (a real device's Replay handle is freed at the Run's end, a Fake's is the test's).
pub type Open<'a> = &'a dyn Fn() -> Arc<dyn Device>;

/// The DRAM share the bookings are judged against, in samples: it bounds a booking's tile only, and every body's repeat (at most 64 Mi frames a port) is below the share the 1 GiB boards give a port
/// (the Fake's 1 GiB gives 268 427 264 samples with one port and 134 213 632 with two); the share is the device's to declare (`radio.tx.repeat_max_samples`), which a body cannot read before its Run.
const SHARE: u64 = 1 << 27;

/// Root ticks of `ns` nanoseconds on the 200 MHz master clock, rounded up as the Module does.
pub fn ticks(ns: i64) -> i64 {
    ((i128::from(ns) * i128::from(MCR) + 999_999_999) / 1_000_000_000) as i64
}

// ---------------------------------------------------------------- the verdicts: the shared rule applied to what a body observed

/// RM-40: an upload of `bytes` takes at most its declared time (the shared `upload_ns`, as `booking_floor` composes it), measured on the device's clock from the `upload` row's `started_at_tick` to its
/// `finished_at_tick`, with no tolerance and no clock of the test's own (UR-34).
pub fn verdict_upload(started: i64, finished: i64, declared_ticks: i64) -> Check {
    let observed = finished - started;
    if observed < 0 {
        return Err(format!("the upload finished at {finished}, before it started at {started}"));
    }
    if observed <= declared_ticks { Ok(()) } else { Err(format!("the upload took {observed} ticks ({started} to {finished}), over its declared {declared_ticks}")) }
}

/// RM-16, RM-40, UR-28: a Stop decided at `s` of a repeat starting at `at` leaves nothing radiating after `max(s, at) + W` (the shared `stop_reach`): every port's observed end and the tick of its zero play's
/// `BurstAck` are by it, with no tolerance: the Module judges the same tick the same way, so a run this passes leaves the radio usable. `ports` is the number of ports the stream has; a missing row is a
/// failure; `refusal` is the Module's own refusal of a follow-up booking when it was "did not confirm its stop" (R5: the port is unusable), which fails the verdict whatever the ticks say.
pub fn verdict_stop(s: i64, at: i64, w: i64, ports: usize, ends: &[i64], acks: &[i64], refusal: Option<&str>) -> Check {
    let bound = stop_reach(s, Some(at), w, Some, Some).ok_or("the Stop's bound does not fit")?.end;
    if ends.len() != ports || acks.len() != ports {
        return Err(format!("{ports} port(s) but {} end row(s) and {} ACK(s)", ends.len(), acks.len()));
    }
    if let Some(end) = ends.iter().find(|end| **end > bound) {
        return Err(format!("a port's repeat ended at {end}, after max(s, at) + W = {bound}"));
    }
    if let Some(ack) = acks.iter().find(|ack| **ack > bound) {
        return Err(format!("a port's zero play was acknowledged at {ack}, after max(s, at) + W = {bound}"));
    }
    match refusal {
        Some(text) => Err(format!("the Module made the port unusable: {text}")),
        None => Ok(()),
    }
}

/// The Module's refusal of a booking because a port did not confirm its Stop (R5), read from the Run's `COMMAND_REJECTED` events.
fn unusable_refusal(manifest: &Manifest) -> Option<String> {
    events_of(manifest, "radio.COMMAND_REJECTED").into_iter().filter_map(|e| e.payload["reason"].as_str().map(str::to_owned)).find(|reason| reason.contains("did not confirm its stop"))
}

/// A Stop asked for before the repeat's start (`stop_after < 0`) must have been applied before it: a wake that overshot makes the cell a Stop after the start, which is not what the test says it books, so it is
/// inconclusive, not a pass.
pub fn verdict_stop_side(stop_after: i64, applied: i64, at: i64) -> Check {
    if stop_after < 0 && applied >= at {
        return Err(format!("{INCONCLUSIVE}: the Stop asked for {} ticks before the start was applied at {applied}, not before the start {at}", -stop_after));
    }
    Ok(())
}

/// The sample at or after root tick `t` on the lattice `(origin, root ticks a sample)`: the one rounding the verdicts and `Replay::grid` share.
fn sample_at_or_after(origin: i64, n: i64, t: i64) -> i64 {
    (t - origin + n - 1).div_euclid(n)
}

/// RM-16, RM-40: the bound the Provider put on the bookings at a Stop it received at `s` of a repeat starting at `at` is the shared rule's `max(s, at) + W` on the stream's lattice (`StopReach::busy_until`, the
/// instant of the sample at or after it) exactly: its `tx_stop_applied` row's `bound`. This catches a Stop bound off the rule, not a booking floor that is late after a correct bound (the row carries the bound,
/// not the floor): that one fails the next booking at the shift-0 earliest start, which is booked with no slack. `lattice` is the stream's `(origin, root ticks a sample)`.
pub fn verdict_stop_bound(s: i64, at: i64, w: i64, lattice: (i64, i64), applied_bound: i64) -> Check {
    let (origin, n) = lattice;
    let bound = stop_reach(s, Some(at), w, |t| Some(sample_at_or_after(origin, n, t)), |k| Some(origin + k * n)).ok_or("the Stop's bound does not fit")?.busy_until;
    if applied_bound == bound { Ok(()) } else { Err(format!("the Provider's Stop bound is {applied_bound}, the shared rule's max(s, at) + W on the lattice = {bound} (s {s}, at {at}, W {w})")) }
}

/// Prefix of a verdict that could not judge the cell (`verdict_stop_side`): not a failure, and not a pass.
pub const INCONCLUSIVE: &str = "inconclusive";

/// The verdicts of a hardware test's cells, collected so that one cell's failure or inconclusive result does not hide the cells after it: each is printed, and `finish` prints the test's one `VERDICT <test>
/// PASS|INCONCLUSIVE|FAIL` line (as UR-34's other bench tests do) and fails unless it is PASS. A cell that failed makes the test FAIL; none failed but one was inconclusive, or none was judged at all (every
/// cell skipped or inconclusive), makes it INCONCLUSIVE: an inconclusive or skipped cell is never a pass.
#[derive(Default)]
pub struct Cells {
    passed: usize,
    skipped: Vec<String>,
    inconclusive: Vec<String>,
    failed: Vec<String>,
}

impl Cells {
    pub fn record(&mut self, cell: &str, verdict: Check) {
        match verdict {
            Ok(()) => self.passed += 1,
            Err(why) if why.starts_with(INCONCLUSIVE) => {
                eprintln!("INCONCLUSIVE {cell}: {why}");
                self.inconclusive.push(format!("{cell}: {why}"));
            }
            Err(why) => {
                eprintln!("FAIL {cell}: {why}");
                self.failed.push(format!("{cell}: {why}"));
            }
        }
    }

    /// A body's result: a cell the body skipped (`Ok(None)`: the layout has no transmit channel) is counted as skipped, not passed.
    pub fn record_stopped(&mut self, cell: &str, result: Result<Option<Stopped>, String>) {
        match result {
            Ok(Some(stopped)) => self.record(cell, stopped.verdict()),
            Ok(None) => {
                eprintln!("SKIPPED {cell}");
                self.skipped.push(cell.to_owned());
            }
            Err(why) => self.record(cell, Err(why)),
        }
    }

    /// The test's word: FAIL when a cell failed, INCONCLUSIVE when none failed but one was inconclusive or no cell passed, else PASS.
    pub fn word(&self) -> &'static str {
        if !self.failed.is_empty() {
            "FAIL"
        } else if !self.inconclusive.is_empty() || self.passed == 0 {
            "INCONCLUSIVE"
        } else {
            "PASS"
        }
    }

    /// Prints the counts and the `VERDICT` line; `Ok` only for PASS, else `Err` listing the failed cells, or beginning `inconclusive` for an inconclusive test.
    pub fn finish(self, test: &str) -> Check {
        let word = self.word();
        eprintln!("{} cell(s) passed, {} skipped, {} inconclusive, {} failed", self.passed, self.skipped.len(), self.inconclusive.len(), self.failed.len());
        println!("VERDICT {test} {word}");
        match word {
            "PASS" => Ok(()),
            "FAIL" => Err(self.failed.join("; ")),
            _ => Err(format!(
                "{INCONCLUSIVE}: {} cell(s) passed, {} skipped, {} inconclusive ({}): retune the cells, not a pass",
                self.passed,
                self.skipped.len(),
                self.inconclusive.len(),
                self.inconclusive.join("; ")
            )),
        }
    }
}

/// RM-40: a repeat booked `shift` samples from the shared earliest start (`booking_floor`'s `k`) is on time at or after it (`shift >= 0`: no TIME_ERROR, #142) and late before it.
pub fn verdict_start(shift: i64, errors: &[Json]) -> Check {
    match (shift >= 0, errors.len()) {
        (true, 0) | (false, 1..) => Ok(()),
        (true, n) => Err(format!("{n} TIME_ERROR(s) for a repeat booked at the earliest start plus {shift} sample(s): {errors:?}")),
        (false, _) => Err(format!("a repeat booked {} sample(s) before the earliest start was not late", -shift)),
    }
}

// ---------------------------------------------------------------- the Session

/// A Replay Session on a device at `rate` samples a second, `tx_channels` transmit channels in stream 0 (1 or 2), the bench envelope around it (RM-19) and the transmit gain at 0 dB.
pub struct Replay {
    pub run: Run,
    pub rate: f64,
    pub channels: usize,
    pub terms: ReplayTxTerms,
    /// Root ticks per sample.
    pub n: i64,
    /// Root ticks the Provider's receipt of an Action is after the instant the body read before submitting it (the submit's own latency): added to every estimate of a receipt.
    pub lag: i64,
    _dir: TempDir,
}

impl Replay {
    /// `None` (and a printed reason) on a device whose layout has fewer transmit channels than the body needs: the cell is skipped, not a configuration error.
    pub fn open(open: Open, rate: f64, tx_channels: usize) -> Option<Replay> {
        let device = open();
        let layout = effective_layout(&*device).1.as_array().map_or(0, Vec::len);
        if layout < tx_channels {
            eprintln!("SKIPPED: the layout has {layout} transmit channel(s), the cell needs {tx_channels}");
            SKIPS.with(|skips| skips.set(skips.get() + 1));
            return None;
        }
        let dir = TempDir::new();
        let profile = bench_profile(&*device, &dir, json!({ "tx_replay": true }), bench_envelope_at(&*device, rate), true);
        let gbps = profile["bindings"]["radio"]["selector"]["link_gbps"][0].as_u64().unwrap_or(10) as u8;
        let mut extra = vec![("radio.tx.c0.gain_db", Scalar::try_from(0.0).unwrap()), ("radio.tx.s0.sample_rate_hz", Scalar::try_from(rate).unwrap())];
        if tx_channels == 2 {
            extra.push(("radio.tx.c1.stream", Scalar::from(0)));
            extra.push(("radio.tx.c1.gain_db", Scalar::try_from(0.0).unwrap()));
        }
        let initial = with_initial(rx0_tx0(&profile), &extra);
        let mut run = session_on(&profile, &initial, assembly(&profile, device, BTreeMap::new(), |r| r));
        past_t0(&mut run, ms(1));
        past_tx_origin(&mut run);
        Some(Replay { run, rate, channels: tx_channels, terms: x3xx::replay_terms(gbps), n: (MCR as f64 / rate).round() as i64, lag: 0, _dir: dir })
    }

    fn clock(&self) -> ezsdr_kernel::time::SampleClockRecord {
        self.run.sample_clocks().into_iter().rev().find(|r| r.stream().is_some_and(|s| s.to_string().ends_with("usrp/tx/s0")) && r.ended_at.is_none()).expect("a transmit clock")
    }

    /// The root tick of the Run's clock now.
    pub fn now(&self) -> i64 {
        self.run.now().ticks_in(self.clock().root).unwrap()
    }

    /// The root tick of a transmit-clock `TimePoint`.
    pub fn root(&self, at: TimePoint) -> i64 {
        let clock = self.clock();
        clock.origin.ticks_in(clock.root).unwrap() + at.ticks_in(clock.domain).unwrap() * self.n
    }

    /// The stream's lattice as the shared rule takes it: the sample at or after a root tick, and a sample's root tick.
    pub fn grid(&self) -> (impl Fn(i64) -> Option<i64> + use<>, impl Fn(i64) -> Option<i64> + use<>) {
        let clock = self.clock();
        let (origin, n) = (clock.origin.ticks_in(clock.root).unwrap(), self.n);
        (move |t: i64| Some(sample_at_or_after(origin, n, t)), move |k: i64| Some(origin + k * n))
    }

    /// The Stop window `W` of this stream in root ticks (RM-16, RM-40).
    pub fn window(&self) -> i64 {
        window_of(&self.terms, self.rate)
    }

    /// The shared earliest start of a repeat of `len` frames booked now (RM-40): its sample, and the declared upload in root ticks.
    pub fn floor(&self, stop_bound: Option<i64>) -> ezsdr_radio::replay::StartFloor {
        self.floor_of(LEN, stop_bound)
    }

    /// The shared earliest start of a repeat of `len` frames per channel.
    pub fn floor_of(&self, len: usize, stop_bound: Option<i64>) -> ezsdr_radio::replay::StartFloor {
        let (at_or_after, instant) = self.grid();
        booking_floor(&self.terms, DEVICE_LEAD_NS, len as u64, SHARE, self.channels as u64, self.now() + self.lag, stop_bound, None, |ns| Ok::<_, ()>(ticks(ns)), at_or_after, instant)
            .expect("a floor")
            .floor
    }

    /// Books a repeat of `LEN` frames (a quarter-scale ramp, one plane a channel) at root tick `start` from the grid sample `k`, or untimed (`None`). Returns the instant it was booked at.
    pub fn repeat_at(&mut self, k: Option<i64>) -> Option<i64> {
        self.repeat_len_at(LEN, k)
    }

    /// The same for `len` frames.
    pub fn repeat_len_at(&mut self, len: usize, k: Option<i64>) -> Option<i64> {
        let bytes = self.wave_bytes(len);
        self.book_bytes(&bytes, k)
    }

    /// The bytes of a `len`-frame repeat (built, and for a large one slow: a body reads the clock after this).
    pub fn wave_bytes(&self, len: usize) -> Vec<u8> {
        let wave: Vec<(f32, f32)> = (0..len * self.channels).map(|i| (0.25 * (i as f32 / (len * self.channels) as f32), 0.0)).collect();
        waveform_of(&wave).0
    }

    /// Books `bytes` as a repeat at sample `k` (or untimed); the instant it was booked at.
    pub fn book_bytes(&mut self, bytes: &[u8], k: Option<i64>) -> Option<i64> {
        let (_, instant) = self.grid();
        let start = k.map(|k| instant(k).unwrap());
        let domain = self.clock().domain;
        let at = k.map(|k| TimePoint::new(domain, k));
        let entry = self.run.submit(verb("start_repeat", resource("radio/tx/s0"), at, &[]), Some(bytes)).unwrap();
        assert!(super::admitted(&entry), "{entry:?}");
        start
    }

    /// Books a repeat `lead` root ticks from now, and the instant it starts at.
    pub fn repeat(&mut self, lead: i64) -> i64 {
        let k = self.grid().0(self.now() + lead).unwrap();
        self.repeat_at(Some(k)).unwrap()
    }

    /// The stream's lattice: the root tick of sample 0 and the root ticks a sample.
    pub fn lattice(&self) -> (i64, i64) {
        let clock = self.clock();
        (clock.origin.ticks_in(clock.root).unwrap(), self.n)
    }

    pub fn stop(&mut self) {
        let entry = self.run.submit(SessionAction::Stop { target: Some(resource("radio/tx/s0")) }, None).unwrap();
        assert!(super::admitted(&entry), "{entry:?}");
    }

    pub fn wait(&mut self, root_ticks: i64) {
        super::wait(&mut self.run, root_ticks.max(0));
    }
}

/// The device lead the Module books by (UR-21, RM-14): its own constant.
const DEVICE_LEAD_NS: i64 = ezsdr_radio_uhd::profile::DEVICE_LEAD_NS;

/// Frames in a repeat of every body: a multiple of RM-13's alignment, a few periods of a 1 MS/s stream in a millisecond.
const LEN: usize = 1_000;

/// The Stop window `W` of a stream at `rate` in root ticks (RM-16, RM-40).
pub fn window_of(terms: &ReplayTxTerms, rate: f64) -> i64 {
    stop_window_ticks(ticks(x3xx::timing().tx_in_flight_ns), terms.tx_stop_held_samples, Rational::new((MCR as f64 / rate).round() as u64, 1).unwrap())
}

/// The Manifest's rows of a kind in the Replay section (none when no repeat was booked).
fn rows(manifest: &Manifest, kind: &str) -> Vec<Json> {
    manifest.section(&super::usrp(), "ezsdr.radio.uhd.replay").and_then(Json::as_array).into_iter().flatten().filter(|row| row["row"] == kind).cloned().collect()
}

/// The Stops the Provider decided (the `tx_stop_applied` rows): the receipt's root tick and the bound the Provider put on the bookings.
fn stops(manifest: &Manifest) -> Vec<(i64, i64)> {
    section(manifest, "timing").as_array().unwrap().iter().filter(|row| row["what"] == "tx_stop_applied").filter_map(|row| Some((row["at"].as_i64()?, row["bound"].as_i64()?))).collect()
}

/// Each of `ports` ports's first `end` row's `end_tick` in `ends` (the Manifest's `end` rows), matched by the row's port: a missing port, or a row with no end tick, is an error, where a count of rows would take
/// two rows of one port for two ports.
pub fn end_ticks_of(ends: &[Json], ports: usize) -> Result<Vec<i64>, String> {
    (0..ports as u64)
        .map(|port| ends.iter().find(|row| row["port"] == port).and_then(|row| row["end_tick"].as_i64()).ok_or_else(|| format!("no `end` row with an end tick for port {port}: {ends:?}")))
        .collect()
}

fn end_ticks(manifest: &Manifest, ports: usize) -> Result<Vec<i64>, String> {
    end_ticks_of(&rows(manifest, "end"), ports)
}

/// A repeat a body booked: its instant `at` and sample `k`, and whether it is judged against them (`exact`: an on-time booking; a late one is moved, so only that it was issued and played is judged).
#[derive(Clone, Copy)]
pub struct Booked {
    pub at: i64,
    pub k: i64,
    pub exact: bool,
}

/// The evidence that every repeat a body booked was served (a refusal such as `QueueFull` writes no `TIME_ERROR`, so a verdict that reads only the errors passes without any play): `refused` (the
/// `radio.COMMAND_REJECTED` reasons) and `lost` (an `ezsdr.DEVICE_LOST`) are empty; each port `0..ports` has one `issue` row per booking, matched by the row's `port`, in booking order, with the booked instant when
/// the booking is `exact`; no row on another port; `targets` (each BurstRecord's target sample, in order) has one per booking, the booked sample for an `exact` one. `booked` is in booking order.
pub fn verdict_served(refused: &[String], lost: bool, issues: &[Json], targets: &[Option<i64>], ports: usize, booked: &[Booked]) -> Check {
    if !refused.is_empty() {
        return Err(format!("a booking was refused: {refused:?}"));
    }
    if lost {
        return Err("the device was lost during the cell".to_owned());
    }
    for port in 0..ports as u64 {
        let on_port: Vec<&Json> = issues.iter().filter(|row| row["port"] == port).collect();
        if on_port.len() != booked.len() {
            return Err(format!("{} issue row(s) on port {port} for {} booking(s): a play was never issued there: {issues:?}", on_port.len(), booked.len()));
        }
        if let Some((b, row)) = booked.iter().zip(&on_port).find(|(b, row)| b.exact && row["at"] != b.at) {
            return Err(format!("port {port}'s issue row is at {}, not the booked instant {}: {issues:?}", row["at"], b.at));
        }
    }
    if issues.len() != booked.len() * ports {
        return Err(format!("{} issue row(s) for {} booking(s) on {ports} port(s): a row on a port the cell does not use: {issues:?}", issues.len(), booked.len()));
    }
    if targets.len() != booked.len() {
        return Err(format!("{} BurstRecord(s) for {} booking(s): a booking radiated nothing: {targets:?}", targets.len(), booked.len()));
    }
    match booked.iter().zip(targets).find(|(b, target)| b.exact && **target != Some(b.k)) {
        Some((b, target)) => Err(format!("a BurstRecord's target is {target:?}, not the booked sample {}", b.k)),
        None => Ok(()),
    }
}

/// `verdict_served` on a Run's Manifest: the rejected and lost events (read with the delivery-cut check), the `issue` rows and each BurstRecord's target sample.
fn served(manifest: &Manifest, ports: usize, booked: &[Booked]) -> Check {
    let refused: Vec<String> = super::refusals_not_after_loss(super::delivered(manifest)?).map(|e| e.payload["reason"].to_string()).collect();
    let lost = !events_of(manifest, "ezsdr.DEVICE_LOST").is_empty();
    let targets: Vec<Option<i64>> = super::bursts(manifest).iter().map(|record| record.target.ticks_in(record.target.domain()).ok()).collect();
    verdict_served(&refused, lost, &rows(manifest, "issue"), &targets, ports, booked)
}

fn time_errors(manifest: &Manifest) -> Vec<Json> {
    events_of(manifest, "radio.TIME_ERROR").into_iter().map(|e| e.payload).collect()
}

// ---------------------------------------------------------------- the layout a bench names

/// The environment variable a bench names the bodies' layout with (8c-3 stage 2): a selector `parse_selector` takes, e.g. `{"rx":["0:B:ubx:0"],"tx":["0:B:ubx:0"]}` for slot B alone, or both slots
/// for two ports. Without it a body lays out the device's slot A board kind (`layout_of`), which skips every two-port cell on an OBX + UBX device.
pub const LAYOUT_ENV: &str = "EZSDR_REPLAY_SELECTOR";

/// Runs a hardware body on the layout `selector` names, or on the device's own (`None`: an override an earlier test left on this thread is cleared, Neon 8c-3 m1); the override before it is
/// restored after it, also on a panic. A cell that needs more transmit channels than the layout has is still skipped and printed `SKIPPED` (slot B alone skips the two-port cells); the bench counts
/// those lines.
pub fn on_layout(selector: Option<&str>, body: impl FnOnce()) {
    let parsed = selector.map(|text| super::parse_selector(text).unwrap_or_else(|why| panic!("{}", why.replace(super::measurement::SELECTOR_ENV, LAYOUT_ENV))));
    struct Restore(Option<Json>);
    impl Drop for Restore {
        fn drop(&mut self) {
            super::set_selector_override(self.0.take());
        }
    }
    let _restore = Restore(super::selector_override());
    super::set_selector_override(parsed);
    body();
}

// ---------------------------------------------------------------- the bodies

/// `hw_8c2b_arm_stop_free` (no RF, nothing is booked): the Replay radio arms, nothing is booked, and the Run ends cleanly: no `end` row.
pub fn arm_stop_free(open: Open) -> Check {
    let Some(replay) = Replay::open(open, 1e6, 1) else { return Ok(()) };
    let manifest = replay.run.finish();
    if rows(&manifest, "end").is_empty() { Ok(()) } else { Err("an idle Replay radio wrote an `end` row".to_owned()) }
}

/// The margin `hw_8c2b_upload_only` books its repeat past the shared earliest start: a minute, so the Stop comes far before the issue edge whatever the link's upload time is and whatever the Kernel spends admitting a
/// gigabyte payload before the Provider's receipt (the earliest start is read before `submit`). It costs nothing: the body Stops `upload_only_wait_ns` after the declared upload.
pub const UPLOAD_ONLY_MARGIN_NS: i64 = 60_000_000_000;

/// How long `upload_only` waits past the declared upload before it Stops: the upload's end is seen well before it.
const UPLOAD_ONLY_WAIT_NS: i64 = 500_000_000;

/// `submit` returns before uhd-control has quantized the payload to `sc16` (`control.rs`), so the upload starts after the receipt `upload_only` reads and a Stop that comes first cancels a healthy upload (no `upload` row:
/// a false failure). The wait grows with the payload by 5 ns per `cf32` byte (200 MB/s of quantizing, INFERRED: no bench measured it): 5.4 s more for the 1 GiB cell, 21 ms for the rehearsal's.
pub fn upload_only_wait_ns(len: usize, channels: usize) -> i64 {
    UPLOAD_ONLY_WAIT_NS + (len * channels * 8) as i64 * 5
}

/// `hw_8c2b_upload_only` (the owner confirms the attenuator first: the repeat is booked far past its issue edge and the body Stops long before it, but a test driver stalled past the edge lets the Provider issue it, which the guard below and the `issue` assertion report only after the fact): a repeat of `len` frames booked `margin_ns` past the shared earliest start (`booking_floor`: the upload for the measured bytes on the profile's link plus
/// the issue lead) and Stopped after the declared upload plus `upload_only_wait_ns`; the Stop must come before the issue edge (`at` less the lead), so the body refuses to go on (it Stops at once and fails) when it
/// would not, and it asserts nothing was issued (no `issue` row, no BurstRecord). The upload's observed time, from its row's `started_at_tick` to its `finished_at_tick`, is within the declared one (the shared `upload_ns`, on
/// `channels` ports).
pub fn upload_only(open: Open, len: usize, channels: usize, margin_ns: i64) -> Check {
    let Some(mut replay) = Replay::open(open, 1e6, channels) else { return Ok(()) };
    let bytes = upload_bytes(len as u64, SHARE, channels as u64).ok_or("no upload")?;
    let declared = ticks(upload_ns(&replay.terms, bytes));
    let lead = ticks(ezsdr_radio::replay::lead_ns(DEVICE_LEAD_NS, &replay.terms));
    // The waveform is built before the clock is read: the earliest start must not be spent on building it (the verb's late policy is `send_asap_and_flag`, RM-12; the margin is what keeps it from ever being issued).
    let data = replay.wave_bytes(len);
    let k = replay.floor_of(len, None).k + (margin_ns as f64 * replay.rate / 1e9) as i64;
    let at = replay.grid().1(k).unwrap();
    replay.book_bytes(&data, Some(k));
    drop(data);
    let receipt = replay.now();
    // The Stop lands about `declared + wait` after the receipt; the issue edge is `at - lead`.
    let wait = ticks(upload_only_wait_ns(len, channels));
    let stop_by = receipt + declared + wait;
    if stop_by + wait > at - lead {
        replay.stop();
        return Err(format!("the Stop at {stop_by} would come within {} ticks of the issue edge {}: the body does not wait for it", wait, at - lead));
    }
    replay.wait(declared + wait);
    replay.stop();
    replay.wait(ticks(100_000_000));
    let manifest = replay.run.finish();
    let uploads = rows(&manifest, "upload");
    if uploads.len() != channels {
        return Err(format!(
            "{} upload row(s) for {channels} port(s) after waiting {wait} ticks past the declared upload (the wait assumes 200 MB/s of quantizing, INFERRED: a short wait cancels a healthy upload): {uploads:?}",
            uploads.len()
        ));
    }
    if !rows(&manifest, "issue").is_empty() || !super::bursts(&manifest).is_empty() || rows(&manifest, "end").iter().any(|row| row["radiated"] == true) {
        return Err("a repeat of `upload_only` was issued (its Stop came after the issue edge)".to_owned());
    }
    for row in &uploads {
        let tick = |key: &str| row[key].as_i64().ok_or_else(|| format!("no `{key}` in {row}"));
        verdict_upload(tick("started_at_tick")?, tick("finished_at_tick")?, declared)?;
    }
    Ok(())
}

/// What a Stop of one repeat left: the shared rule's inputs.
#[derive(Debug)]
pub struct Stopped {
    pub s: i64,
    pub at: i64,
    pub w: i64,
    pub ports: usize,
    pub ends: Vec<i64>,
    pub acks: Vec<i64>,
    /// The Stop's bound as the Provider wrote it (`tx_stop_applied`; `s` is its receipt) and the stream's lattice `(origin, root ticks a sample)` it is judged on.
    pub applied_bound: i64,
    pub lattice: (i64, i64),
    /// The Module's R5 refusal of a booking after the Stop, if it gave one.
    pub refusal: Option<String>,
    /// `verdict_stop_side`'s result: an inconclusive cell is reported only after the Stop's own verdict passed (a late wake must not hide a broken Stop).
    pub side: Check,
}

impl Stopped {
    pub fn verdict(&self) -> Check {
        verdict_stop_bound(self.s, self.at, self.w, self.lattice, self.applied_bound)?;
        verdict_stop(self.s, self.at, self.w, self.ports, &self.ends, &self.acks, self.refusal.as_deref())?;
        self.side.clone()
    }

    /// How far the last ACK is inside the bound, in root ticks (negative: past it).
    pub fn margin(&self) -> i64 {
        let bound = stop_reach(self.s, Some(self.at), self.w, Some, Some).unwrap().end;
        self.acks.iter().copied().max().map_or(i64::MIN, |ack| bound - ack)
    }
}

/// A repeat booked 60 ms ahead and Stopped `stop_after` root ticks after its start (negative: between its issue and its start). The Stop is the one the Provider decided (the `timing` row), each port's end
/// row and each port's last zero-play `BurstAck` are read from the Manifest.
pub fn stop_once(open: Open, rate: f64, channels: usize, stop_after: i64) -> Result<Option<Stopped>, String> {
    let Some(mut replay) = Replay::open(open, rate, channels) else { return Ok(None) };
    let at = replay.repeat(ms(60));
    let until = at + stop_after - replay.now();
    replay.wait(until);
    replay.stop();
    let w = replay.window();
    replay.wait(w + ms(20));
    // The Module's own outcome: a booking after the Stop is refused when a port did not confirm in time. It is booked half a second ahead and Stopped at once, so it never radiates.
    replay.repeat(ms(500));
    replay.wait(ms(30));
    replay.stop();
    replay.wait(ms(20));
    let lattice = replay.lattice();
    let manifest = replay.run.finish();
    // The follow-up booking was never issued: one `issue` row a port, the first repeat's.
    if rows(&manifest, "issue").len() != channels {
        return Err(format!("{} issue row(s) for {channels} port(s): the follow-up booking of the Stop test was issued", rows(&manifest, "issue").len()));
    }
    let ends = end_ticks(&manifest, channels)?;
    let (s, applied_bound) = *stops(&manifest).first().ok_or("no Stop was decided")?;
    let acks = last_acks(&manifest, channels, s);
    Ok(Some(Stopped { s, at, w, ports: channels, ends, acks, applied_bound, lattice, refusal: unusable_refusal(&manifest), side: verdict_stop_side(stop_after, s, at) }))
}

/// Each channel's first `BurstAck` tick after `after` (the Stop's receipt) among the Replay's reports (`async` rows with `replay`): the zero play that closes the stopped repeat.
fn last_acks(manifest: &Manifest, channels: usize, after: i64) -> Vec<i64> {
    let async_rows = section_unchecked(manifest, "async").as_array().cloned().unwrap_or_default();
    (0..channels as u64)
        .filter_map(|channel| {
            async_rows.iter().filter(|row| row["code"] == "BurstAck" && row["replay"] == true && row["channel"] == channel).filter_map(|row| row["tick"].as_i64()).filter(|tick| *tick > after).min()
        })
        .collect()
}

/// `hw_8c2b_repeat_stop_repeat` (TX): repeat 1 on time and Stopped `stop_after` after its start (negative: between its issue and its start); the Stop is by `max(s, at) + W` on every port; repeat 2 is booked
/// `shift` samples from the shared earliest start after the Stop (`booking_floor` with the Stop's bound) and is on time at or after it and late before it. A Stop asked for before the start is booked from `at + W`
/// (its bound whatever the wake's lag is; if the Provider applied the Stop at or after `at` the second repeat is not judged and `Stopped::verdict` ends inconclusive, after the Stop's own verdict); one after the
/// start from the estimate `s`. Both repeats must have been issued and played (`served`). Returns the Stop's observation too.
pub fn repeat_stop_repeat(open: Open, rate: f64, lag: i64, stop_after: i64, shift: i64) -> Result<Option<Stopped>, String> {
    let Some(mut replay) = Replay::open(open, rate, 1) else { return Ok(None) };
    replay.lag = lag;
    let at = replay.repeat(ms(60));
    let until = at + stop_after - replay.now();
    replay.wait(until);
    let s = replay.now() + replay.lag;
    replay.stop();
    let w = replay.window();
    let bound = if stop_after < 0 { at + w } else { stop_reach(s, Some(at), w, Some, Some).ok_or("no bound")?.end };
    let k = replay.floor(Some(bound)).k;
    let _ = replay.repeat_at(Some(k + shift));
    let (at_or_after, instant) = replay.grid();
    let start = instant(k + shift).unwrap();
    replay.wait(start + ms(20) - replay.now());
    replay.stop();
    replay.wait(w + ms(20));
    let lattice = replay.lattice();
    let manifest = replay.run.finish();
    let (stopped, applied_bound) = *stops(&manifest).first().ok_or("no Stop was decided")?;
    // A cell whose Stop was applied on the wrong side of the start is booked on a premise that did not hold (repeat 2 from `at + W`): its second repeat is not judged, and `Stopped::verdict` reports the cell inconclusive
    // after the Stop's own verdict.
    let side = verdict_stop_side(stop_after, stopped, at);
    let refusal = unusable_refusal(&manifest);
    if side.is_ok() {
        verdict_start(shift, &time_errors(&manifest))?;
        // A port that did not confirm its Stop is the verdict's to report (`Stopped::verdict`), not a missing play.
        if refusal.is_none() {
            served(&manifest, 1, &[Booked { at, k: at_or_after(at).unwrap(), exact: true }, Booked { at: start, k: k + shift, exact: shift >= 0 }])?;
        }
    }
    let ends = end_ticks(&manifest, 1)?;
    let acks = last_acks(&manifest, 1, stopped);
    Ok(Some(Stopped { s: stopped, at, w, ports: 1, ends, acks: acks.into_iter().take(1).collect(), applied_bound, lattice, refusal, side }))
}

/// The rates of `hw_8c2b_repeat_stop_repeat` (the three of the 2026-12-08 bench): the hardware test and its rehearsal book the same ones.
pub const REPEAT_STOP_REPEAT_RATES: [f64; 3] = [1e6, 10e6, 200e6];

/// The rates of `hw_8c2b_issue_lead`, as above.
pub const ISSUE_LEAD_RATES: [f64; 3] = [1e6, 10e6, 50e6];

/// The cells `(rate, ports)` of `hw_8c2b_stop_bound_sweep`: every rate of the bench grid on one and on two ports. The rehearsal runs every one (the window and the lattice depend on the rate: at 200 MS/s a sample is one root tick).
pub fn sweep_cells() -> Vec<(f64, usize)> {
    [1e6, 5e6, 10e6, 50e6, 200e6].into_iter().flat_map(|rate| [(rate, 1), (rate, 2)]).collect()
}

/// `hw_8c2b_stop_bound_sweep` (TX): the Stop of a repeat on every cell, `trials` times each, is by `max(s, at) + W` on every port.
pub fn stop_bound_sweep(open: Open, cells: &[(f64, usize)], trials: usize) -> Check {
    for &(rate, ports) in cells {
        for trial in 0..trials {
            if let Some(stopped) = stop_once(open, rate, ports, ms(10))? {
                stopped.verdict().map_err(|why| format!("{rate} S/s, {ports} port(s), trial {trial}: {why}"))?;
            }
        }
    }
    Ok(())
}

/// `hw_8c2b_issue_lead` (TX): a repeat booked `shift` samples from its earliest start (the shared floor, `lag` ticks of submit latency added) is issued on time at `rate`: no TIME_ERROR for `shift >= 0`, one before it, and
/// in either case the repeat was issued on every port and played (`served`: a refused play writes no TIME_ERROR).
pub fn issue_lead(open: Open, rate: f64, channels: usize, lag: i64, shift: i64) -> Check {
    let Some(mut replay) = Replay::open(open, rate, channels) else { return Ok(()) };
    replay.lag = lag;
    let k = replay.floor(None).k + shift;
    let start = replay.repeat_at(Some(k)).unwrap();
    replay.wait(start + ms(20) - replay.now());
    replay.stop();
    replay.wait(replay.window() + ms(20));
    let manifest = replay.run.finish();
    verdict_start(shift, &time_errors(&manifest))?;
    served(&manifest, channels, &[Booked { at: start, k, exact: shift >= 0 }])
}

/// `hw_8c2b_two_port_aligned` (TX): one stream on two ports radiates its repeat; both ports' repeats end by the Stop's bound and nothing is late. The RF alignment of the two ports is the 8c-3 bench's.
pub fn two_port_aligned(open: Open, rate: f64) -> Check {
    match stop_once(open, rate, 2, ms(20))? {
        Some(stopped) => stopped.verdict(),
        None => Ok(()),
    }
}
