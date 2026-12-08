//! TXP B3's bench tool (`plan/phase8/bench.md`, the transmit real-time priority acceptance): a 100 MS/s transmit repeat and a 100 MS/s receive on one Session Run, the
//! receive restarted every `EZSDR_B3_UPDATE_MS` the way a user changes it (RM-21: `Stop`, a value, `start_rx`; no key changes on a streaming receive and none on an
//! open transmit repeat), then a transmit `Stop` while the repeat is open. A trial reports what the Run's counters, the Module's `applied` rows, the probe's device
//! calls and `/proc/self/task` show; `b3_decide` is the pure verdict. `b3_trial` is the driver both the hardware test and its FakeDevice rehearsal run.
//!
//! The probe (`ProbeDevice`) is the only way to see uhd-tx's end-of-burst live, and at 100 MS/s every `rx_recv` and `tx_send` it recorded would be per-call work on uhd-rx and
//! uhd-tx, the threads B3 measures. So the probe records **no `rx_recv` or `tx_send` row during the cycles or the Stop's wait** (`ProbeDevice::quiet`; `tx_eob_count` still counts),
//! and only for the short check that the repeat is open does it keep rows; `quiet_rows` counts what it kept when it should not have.
//!
//! "The Stop completed" is the first end-of-burst `tx_send` the device sees after the Stop was submitted (the probe's `tx_eob_count`): uhd-tx closes the repeat's device
//! burst there (UR-23). The Run's end is `finish()` returning. The release window is gone from the Module (design 07 changes of 2026-11-06), so the receive stops'
//! `issued - at` (`applied` rows, `provider/rx.rs`) is recorded and never judged.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration as Wall, Instant};

use ezsdr_kernel::manifest::Manifest;
use ezsdr_kernel::run::Lease;
use ezsdr_kernel::session::SessionAction;
use ezsdr_kernel::spec::Scalar;
use ezsdr_kernel::time::TimePoint;
use ezsdr_radio_uhd::Device;
use serde_json::{Value as Json, json};

use super::measurement;
use super::probe_device::ProbeDevice;
use super::{Declared, Run};

/// The transmit and receive rate of the bench's B3.
pub const B3_RATE_HZ: u64 = 100_000_000;
/// The Stop must complete within this (TXP's acceptance B3).
pub const B3_STOP_LIMIT_MS: u64 = 1_000;
/// The transmit Stop is submitted this long before the trial's seconds end.
pub const B3_STOP_BEFORE_END_MS: u64 = 1_000;
/// The device time the driver waits for the repeat's sends to show before the Stop.
pub const B3_OPEN_WAIT_MS: i64 = 100;
/// A stream interval delivering less than this fraction of rate x interval fails the trial. INFERRED (a restart's gap costs a few percent of a 1 s interval); the line prints the least fraction.
pub const B3_MIN_RX_FRACTION: f64 = 0.5;
/// The transmit repeat's policy in `stat` field 41 when uhd-tx runs real-time (`SCHED_RR`).
pub const SCHED_RR: u32 = 2;
pub const B3_ENV_NAMES: [&str; 3] = ["EZSDR_B3_TRIALS", "EZSDR_B3_SECONDS", "EZSDR_B3_UPDATE_MS"];

/// The receive values the cycles alternate between: gain 0 -> 10 -> 0 dB with the frequency 0 -> +0.5 MHz -> 0 around the bench frequency.
pub const B3_RX_STEP_HZ: f64 = 500_000.0;
pub const B3_RX_STEP_GAIN_DB: f64 = 10.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct B3Plan {
    pub rate_hz: u64,
    pub trials: usize,
    pub seconds: u64,
    pub update_ms: u64,
    pub waveform_samples: usize,
}

/// The plan from the environment (`EZSDR_B3_TRIALS` 3, `EZSDR_B3_SECONDS` 30, `EZSDR_B3_UPDATE_MS` 1 000, and the record plan's `EZSDR_TX_WAVEFORM_SAMPLES`), at B3's rate.
pub fn b3_plan(env: &BTreeMap<String, String>) -> Result<B3Plan, String> {
    let plan = B3Plan {
        rate_hz: B3_RATE_HZ,
        trials: measurement::env_count(env, "EZSDR_B3_TRIALS", 3)? as usize,
        seconds: measurement::env_count(env, "EZSDR_B3_SECONDS", 30)?,
        update_ms: measurement::env_count(env, "EZSDR_B3_UPDATE_MS", 1_000)?,
        waveform_samples: measurement::MeasurementPlan::from_env(env)?.tx_waveform_samples,
    };
    plan.validate()?;
    Ok(plan)
}

impl B3Plan {
    /// The cycles run in the trial's first `seconds - 1` s and the last restart is booked a full step before that window ends (so its interval is judged like the others): room for one
    /// cycle and that step.
    pub fn validate(&self) -> Result<(), String> {
        if self.seconds * 1_000 < B3_STOP_BEFORE_END_MS + 2 * self.update_ms {
            return Err(format!(
                "EZSDR_B3_SECONDS ({}) leaves no room for a cycle and its full step of EZSDR_B3_UPDATE_MS ({}) before the Stop {B3_STOP_BEFORE_END_MS} ms before the end",
                self.seconds, self.update_ms
            ));
        }
        Ok(())
    }

    /// Device time of the cycles: from the first sample after the receive runs to the Stop.
    fn window_ms(&self) -> i64 {
        (self.seconds * 1_000 - B3_STOP_BEFORE_END_MS) as i64
    }
}

/// A trial's host-side allowance beyond its seconds: the Session's start-up (2 s), the Stop's wait and the Run's end.
pub fn b3_planned_seconds(plan: &B3Plan) -> u64 {
    plan.trials as u64 * (plan.seconds + 20)
}

// ---------------------------------------------------------------- the transmit safety

/// bench.md's RF safety for this test: the transmit gain is at most 0 dB and the transmit frequency within `SAFE_TX_HZ`; asserted before the Session asks for either.
pub fn tx_is_safe(gain_db: f64, frequency_hz: f64) -> Result<(), String> {
    if gain_db.is_nan() || gain_db > 0.0 {
        return Err(format!("B3 transmits at a gain of at most 0 dB, not {gain_db}"));
    }
    if !super::SAFE_TX_HZ.contains(&frequency_hz) {
        return Err(format!("B3 transmits within {:?} Hz, not at {frequency_hz}", super::SAFE_TX_HZ));
    }
    Ok(())
}

fn scalar(x: f64) -> Result<Scalar, String> {
    Scalar::try_from(x).map_err(|()| format!("{x} is not a finite number"))
}

/// The Session's initial requests: both channels in stream 0, both rates, and the transmit gain and frequency written out (checked by [`tx_is_safe`] first).
fn b3_initial(profile: &Json, plan: &B3Plan, tx_hz: f64) -> Result<ezsdr_kernel::session::InitialRequests, String> {
    tx_is_safe(0.0, tx_hz)?;
    let rate = scalar(plan.rate_hz as f64)?;
    Ok(super::with_initial(
        super::rx0_tx0(profile),
        &[("radio.rx.s0.sample_rate_hz", rate.clone()), ("radio.tx.s0.sample_rate_hz", rate), ("radio.tx.c0.gain_db", scalar(0.0)?), ("radio.tx.c0.frequency_hz", scalar(tx_hz)?)],
    ))
}

// ---------------------------------------------------------------- thread facts (`/proc/self/task`)

/// One Provider thread: its `/proc` task id and name, the scheduling policy (`stat` field 41; `SCHED_RR` is 2), the real-time priority (field 40), the nice-style priority
/// (field 18) and, when `schedstat` could be read, the time it waited on a run queue (its second field, ns).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadFact {
    pub tid: String,
    pub name: String,
    pub policy: u32,
    pub rt_priority: u32,
    pub priority: i64,
    pub wait_ns: Option<u64>,
}

/// Whether `comm` names a Provider thread B3 reads: `uhd-tx-s<k>`, `uhd-rx-s<k>` or `uhd-control` (`provider/mod.rs`).
pub fn is_uhd_thread(comm: &str) -> bool {
    let stream = |prefix: &str| comm.strip_prefix(prefix).is_some_and(|k| !k.is_empty() && k.bytes().all(|b| b.is_ascii_digit()));
    comm == "uhd-control" || stream("uhd-tx-s") || stream("uhd-rx-s")
}

/// `(policy, rt_priority, priority)` from a `stat` line. The fields are counted after the last `)`, because the thread name may hold spaces and parentheses: field 3
/// (the state) is the first after it.
pub fn parse_stat(text: &str) -> Option<(u32, u32, i64)> {
    let rest = &text[text.rfind(')')? + 1..];
    let field = |n: usize| rest.split_whitespace().nth(n - 3);
    Some((field(41)?.parse().ok()?, field(40)?.parse().ok()?, field(18)?.parse().ok()?))
}

/// The run-queue wait (ns) of a `schedstat` line: `<run ns> <wait ns> <timeslices>`.
pub fn parse_wait_ns(text: &str) -> Option<u64> {
    text.split_whitespace().nth(1)?.parse().ok()
}

/// The Provider threads under `task_dir` (`/proc/self/task`).
pub fn read_threads(task_dir: &Path) -> Vec<ThreadFact> {
    let Ok(entries) = std::fs::read_dir(task_dir) else { return Vec::new() };
    let mut facts: Vec<ThreadFact> = entries
        .filter_map(|entry| {
            let dir = entry.ok()?.path();
            let name = std::fs::read_to_string(dir.join("comm")).ok()?.trim_end().to_owned();
            if !is_uhd_thread(&name) {
                return None;
            }
            let (policy, rt_priority, priority) = parse_stat(&std::fs::read_to_string(dir.join("stat")).ok()?)?;
            let wait_ns = std::fs::read_to_string(dir.join("schedstat")).ok().and_then(|text| parse_wait_ns(&text));
            Some(ThreadFact { tid: dir.file_name()?.to_string_lossy().into_owned(), name, policy, rt_priority, priority, wait_ns })
        })
        .collect();
    facts.sort_by(|a, b| a.name.cmp(&b.name));
    facts
}

/// The run-queue wait the threads named `prefix...` gained between two samples; `None` when there is no such thread or one of them has no `schedstat` reading (a missing
/// reading is not a wait of zero).
pub fn wait_delta(before: &[ThreadFact], after: &[ThreadFact], prefix: &str) -> Option<u64> {
    let threads: Vec<&ThreadFact> = after.iter().filter(|t| t.name.starts_with(prefix)).collect();
    if threads.is_empty() {
        return None;
    }
    threads.iter().map(|t| Some(t.wait_ns?.saturating_sub(before.iter().find(|b| b.tid == t.tid).map_or(Some(0), |b| b.wait_ns)?))).sum()
}

/// The `(policy, rt_priority)` of every `uhd-tx-s<k>` thread.
pub fn tx_threads(facts: &[ThreadFact]) -> Vec<(u32, u32)> {
    facts.iter().filter(|t| t.name.starts_with("uhd-tx-")).map(|t| (t.policy, t.rt_priority)).collect()
}

/// The line that records the host's real-time budget, once per test.
pub fn sched_line() -> String {
    let read = |name: &str| std::fs::read_to_string(format!("/proc/sys/kernel/{name}")).map_or_else(|_| "unknown".to_owned(), |text| text.trim().to_owned());
    format!("B3 sched: rt_runtime_us={} rt_period_us={}", read("sched_rt_runtime_us"), read("sched_rt_period_us"))
}

// ---------------------------------------------------------------- the Run's own numbers

/// How many of `kind` the Run emitted: the counter rows' `count`, which every emission raises whether or not its body was delivered (RS-33, RS-34a).
pub fn counted(manifest: &Manifest, kind: &str) -> u64 {
    let kind = super::kind(kind);
    manifest.events.counters.iter().filter(|row| row.kind == kind).map(|row| row.count).sum()
}

/// `issued - at` in ns of every receive stop the Module applied (`applied` rows, `provider/rx.rs`), `mcr` the device's master clock rate.
pub fn issue_delays_ns(applied: &Json, mcr: u64) -> Vec<i64> {
    applied
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| row["key"] == "rx_stop")
        .filter_map(|row| Some((row["issued"]["ticks"].as_i64()? - row["at"]["ticks"].as_i64()?) * 1_000_000_000 / mcr as i64))
        .collect()
}

/// The largest and the middle (index `len / 2` of the sorted values) of a trial's delays.
pub fn max_and_median(delays: &[i64]) -> Option<(i64, i64)> {
    let mut sorted = delays.to_vec();
    sorted.sort_unstable();
    Some((*sorted.last()?, sorted[sorted.len() / 2]))
}

/// Why the Stop's close cannot be attributed from the Manifest, when it cannot: rows left out of a section the trial reads (a recovery or a rejection may be among them), an
/// underflow's recovery at or after the open check, or a transmit burst rejection (an abandonment: a send that came up short, then a close the Stop did not make).
fn stop_unreadable(manifest: &Manifest, open_check_tick: i64) -> Option<String> {
    let omitted = super::omitted_rows(manifest);
    if !omitted.is_empty() {
        return Some(format!("the Provider left rows out of the Manifest ({}), so a recovery or a rejection may be hidden", omitted.join(", ")));
    }
    if resumed_since(super::section_unchecked(manifest, "timing"), open_check_tick) {
        return Some("the repeat was resumed (an underflow's recovery) after the open check, so the Stop's close cannot be attributed".to_owned());
    }
    let rejections = tx_burst_rejections(super::section_unchecked(manifest, "rejected"));
    (!rejections.is_empty()).then(|| format!("the Provider recorded a transmit burst rejection ({}), so a close may not be the Stop's", rejections.join("; ")))
}

/// The reasons of the `rejected` rows of kind `tx_burst` (a send that came up short, a repeat not resumed, a burst dropped): rows carry no time, so any of them in the trial counts.
pub fn tx_burst_rejections(rejected: &Json) -> Vec<String> {
    rejected.as_array().into_iter().flatten().filter(|row| row["kind"] == "tx_burst").map(|row| row["reason"].as_str().unwrap_or("no reason").to_owned()).collect()
}

/// Whether the Manifest's `timing` rows hold an underflow's recovery (`tx_resume`, `provider/tx.rs`) at or after root tick `tick`.
pub fn resumed_since(timing: &Json, tick: i64) -> bool {
    timing.as_array().into_iter().flatten().any(|row| row["what"] == "tx_resume" && row["at"].as_i64().is_some_and(|at| at >= tick))
}

/// Whether the probe's device calls since it was cleared show the transmit repeat playing: a `tx_send` and no end-of-burst among them.
pub fn repeat_open(rows: &[Json]) -> Result<(), String> {
    let sends: Vec<&Json> = rows.iter().filter(|row| row["call"] == "tx_send").collect();
    if sends.is_empty() {
        return Err("no transmit send reached the device in the wait before the Stop".to_owned());
    }
    if sends.iter().any(|row| row["eob"] == true) {
        return Err("the device saw a transmit end-of-burst before the Stop".to_owned());
    }
    Ok(())
}

// ---------------------------------------------------------------- one trial

/// What one completed trial showed.
#[derive(Clone, Debug, Default)]
pub struct B3Trial {
    pub rx_overflow: u64,
    pub tx_underflow: u64,
    pub late: u64,
    pub start_lead_short: u64,
    pub time_error: u64,
    pub rejected: u64,
    /// The cycles booked, the ones whose three Actions were all admitted, and why the first one that was not was refused.
    pub cycles: usize,
    pub cycles_success: usize,
    pub refusal: Option<String>,
    pub issue_delays_ns: Vec<i64>,
    /// From the transmit Stop's submission to the return of the first successful end-of-burst send entered after it (the probe's clock; nanoseconds, not rounded).
    pub stop_to_tx_end_ns: Option<u64>,
    /// The probe's clock at the Stop's submission.
    pub stop_stamp_ns: u64,
    pub stop_to_run_end_ms: u64,
    /// `rx_recv` and `tx_send` rows the probe kept while it was meant to be quiet (the cycles and the Stop's wait): zero unless the switch failed.
    pub quiet_rows: usize,
    pub tx_threads: Vec<(u32, u32)>,
    pub rx_wait_ns: Option<u64>,
    pub ctl_wait_ns: Option<u64>,
    pub tx_realtime: Option<i64>,
    /// Why the repeat's device burst was not seen open just before the Stop, when it was not.
    pub not_open: Option<String>,
    /// The first cycle whose successor showed no samples (no new receive SampleClock) before the next cycle or the Stop.
    pub silent: Option<String>,
    /// The least delivered fraction of rate x interval over the stream intervals judged, and the first interval below [`B3_MIN_RX_FRACTION`].
    pub min_rx_fraction: Option<f64>,
    pub starved: Option<String>,
}

/// One cycle's three Actions through the Session: the receive's `Stop`, its values (`book_receive_stop`), and an untimed `start_rx` (RM-21).
fn book_cycle(run: &mut Run, hz: f64, gain_db: f64) -> Result<(), String> {
    measurement::book_receive_stop(run, Some((hz, gain_db)), 1)?;
    let start = run.submit(super::verb("start_rx", super::resource("radio/rx/s0"), None, &[]), None).map_err(|error| error.to_string())?;
    if super::admitted(&start) { Ok(()) } else { Err(format!("the receive start was not admitted: {:?}", start.outcome)) }
}

/// The receive SampleClocks the Run has registered: the Module registers one at a stream's first block (UR-17), so each restart whose successor delivered samples adds one.
fn rx_clocks(run: &Run) -> usize {
    run.sample_clocks().iter().filter(|clock| clock.stream().is_some_and(|s| s.to_string().ends_with("usrp/rx/s0"))).count()
}

/// Notes the first cycle whose successor has delivered no samples: with `have` clocks beyond the first stream's, the cycles that succeeded should have added one each.
fn note_silent_successor(run: &Run, trial: &mut B3Trial, first_stream_clocks: usize) {
    let have = rx_clocks(run).saturating_sub(first_stream_clocks);
    if have < trial.cycles_success && trial.silent.is_none() {
        trial.silent = Some(format!("cycle {}: its successor showed no samples before the next cycle or the Stop", have + 1));
    }
}

/// Delivered samples over the samples the rate gives in `elapsed_ticks`; `None` for an interval shorter than half of `step_ticks`, which a restart's gap would dominate.
pub fn rx_fraction(delivered: u64, rate_hz: u64, elapsed_ticks: i64, step_ticks: i64, ticks_per_s: i64) -> Option<f64> {
    if elapsed_ticks <= 0 || elapsed_ticks * 2 < step_ticks {
        return None;
    }
    Some(delivered as f64 / (rate_hz as f64 * elapsed_ticks as f64 / ticks_per_s as f64))
}

/// Records one interval's fraction: the least so far, and the first below the floor. `index` 0 is the initial stream, k the successor of cycle k.
fn note_fraction(trial: &mut B3Trial, index: usize, fraction: Option<f64>) {
    let Some(fraction) = fraction else { return };
    trial.min_rx_fraction = Some(trial.min_rx_fraction.map_or(fraction, |least| least.min(fraction)));
    if fraction < B3_MIN_RX_FRACTION && trial.starved.is_none() {
        let who = if index == 0 { "the initial stream".to_owned() } else { format!("cycle {index}") };
        trial.starved = Some(format!("{who}: {fraction:.3} of rate x interval, floor {B3_MIN_RX_FRACTION} INFERRED"));
    }
}

fn advance(run: &mut Run, domain: ezsdr_kernel::id::ClockDomainId, tick: i64) -> Result<(), String> {
    run.advance_to(TimePoint::new(domain, tick)).map_err(|error| error.to_string())
}

/// One B3 trial on a fresh Session Run over `device`. `Err` is a trial that did not complete (a refused Run, a refused Stop, a Run that never reached the states
/// the trial needs); a trial that completed and broke a rule is `Ok` and `b3_decide` fails it.
pub fn b3_trial(device: Arc<dyn Device>, plan: &B3Plan) -> Result<B3Trial, String> {
    b3_trial_with(device, plan, |_, _| {}, |_, _| {})
}

/// [`b3_trial`] with two hooks, one run after the cycles and before the check that the repeat is open (a rehearsal's way to make the repeat not open, to make the Stop's close fail,
/// or to panic) and one right after that check (a recovery or an abandonment the check cannot have seen), through the real body.
pub fn b3_trial_with(device: Arc<dyn Device>, plan: &B3Plan, before_check: impl FnOnce(&mut Run, &ProbeDevice), after_check: impl FnOnce(&mut Run, &ProbeDevice)) -> Result<B3Trial, String> {
    plan.validate()?;
    let probe = Arc::new(ProbeDevice::new(device.clone()));
    probe.quiet(true);
    let dir = super::TempDir::new();
    let profile = super::bench_profile(&*probe, &dir, super::throughput_selector(), super::bench_envelope(&*probe), true);
    let base_hz = super::bench_hz(&*probe);
    let initial = b3_initial(&profile, plan, super::channel_hz(&*probe, ezsdr_radio_uhd::Dir::Tx, 0))?;
    let (bytes, _) = super::transmit_waveform(plan.waveform_samples);
    let assembly = super::assembly(&profile, probe.clone(), BTreeMap::new(), |radio| radio);
    let mut run = Run::connect(&profile, &initial, assembly, Lease::attached(), Declared::default()).map_err(|error| error.to_string())?;
    if run.start_instant().is_none() {
        return Err(format!("the Session did not start: {:?}", run.state()));
    }
    measurement::await_tx(&mut run);
    measurement::start_repeat(&mut run, &bytes)?;
    let has_rx_clock = |run: &Run| run.sample_clocks().iter().any(|clock| clock.stream().is_some_and(|s| s.to_string().ends_with("usrp/rx/s0")) && clock.ended_at.is_none());
    if !measurement::advance_until(&mut run, measurement::DEVICE_WAIT_MS, has_rx_clock) {
        return Err("no receive SampleClock after the repeat started".to_owned());
    }
    let first = read_threads(Path::new("/proc/self/task"));
    let first_stream_clocks = rx_clocks(&run);
    let mut interval_start = (run.now(), probe.rx_samples());

    // The cycle schedule is in the device's own ticks.
    let ticks_per_s = i64::try_from(device.master_clock_rate()).map_err(|_| "the master clock rate exceeds i64".to_owned())?;
    let ticks = |ms: i64| ms * ticks_per_s / 1_000;
    let begin = run.now();
    let (domain, begin_ticks) = (begin.domain(), begin.ticks_in(begin.domain()).map_err(|error| error.to_string())?);
    let mut trial = B3Trial::default();
    let step = ticks(plan.update_ms as i64);
    let window = ticks(plan.window_ms());
    let mut next = begin_ticks + step;
    let mut check_interval = |run: &Run, trial: &mut B3Trial, index: usize| -> Result<(), String> {
        let now = run.now();
        let elapsed = now.ticks_in(domain).map_err(|error| error.to_string())? - interval_start.0.ticks_in(domain).map_err(|error| error.to_string())?;
        note_fraction(trial, index, rx_fraction(probe.rx_samples() - interval_start.1, plan.rate_hz, elapsed, step, ticks_per_s));
        interval_start = (now, probe.rx_samples());
        Ok(())
    };
    while next - begin_ticks <= window - step && trial.refusal.is_none() {
        advance(&mut run, domain, next)?;
        note_silent_successor(&run, &mut trial, first_stream_clocks);
        let index = trial.cycles;
        check_interval(&run, &mut trial, index)?;
        let (hz, gain_db) = if trial.cycles % 2 == 0 { (base_hz + B3_RX_STEP_HZ, B3_RX_STEP_GAIN_DB) } else { (base_hz, 0.0) };
        trial.cycles += 1;
        match book_cycle(&mut run, hz, gain_db) {
            Ok(()) => trial.cycles_success += 1,
            Err(reason) => trial.refusal = Some(reason),
        }
        next += step;
    }
    advance(&mut run, domain, begin_ticks + window)?;
    note_silent_successor(&run, &mut trial, first_stream_clocks);
    if trial.refusal.is_none() {
        let index = trial.cycles_success;
        check_interval(&run, &mut trial, index)?;
    }

    let open_check_tick = run.now().ticks_in(domain).map_err(|error| error.to_string())?;
    before_check(&mut run, &probe);
    // Just before the Stop: the threads again, and the device calls of the last moments, which must show the repeat playing.
    let cycle_rows = probe.count("rx_recv") + probe.count("tx_send");
    probe.quiet(false);
    let has_send = |_: &Run| probe.with_rows(|rows| rows.iter().any(|row| row["call"] == "tx_send"));
    measurement::advance_until(&mut run, B3_OPEN_WAIT_MS, has_send);
    probe.quiet(true);
    trial.not_open = probe.with_rows(repeat_open).err();
    after_check(&mut run, &probe);
    let window_rows = probe.count("rx_recv") + probe.count("tx_send");
    let last = read_threads(Path::new("/proc/self/task"));
    trial.tx_threads = tx_threads(&last);
    trial.rx_wait_ns = wait_delta(&first, &last, "uhd-rx-");
    trial.ctl_wait_ns = wait_delta(&first, &last, "uhd-control");

    let stop_stamp = probe.clock_ns();
    trial.stop_stamp_ns = stop_stamp;
    let stopped_at = Instant::now();
    let stop = run.submit(SessionAction::Stop { target: Some(super::resource("radio/tx/s0")) }, None).map_err(|error| error.to_string())?;
    if !super::admitted(&stop) {
        return Err(format!("the transmit Stop was not admitted: {:?}", stop.outcome));
    }
    let give_up = Wall::from_millis(B3_STOP_LIMIT_MS + 1_000);
    trial.stop_to_tx_end_ns = loop {
        if let Some(returned) = probe.first_close_since(stop_stamp) {
            break Some(returned.saturating_sub(stop_stamp));
        }
        if stopped_at.elapsed() > give_up {
            break None;
        }
        super::wait(&mut run, super::ms(1));
    };
    trial.quiet_rows = cycle_rows + probe.count("rx_recv") + probe.count("tx_send") - window_rows;
    let manifest = run.finish();
    trial.stop_to_run_end_ms = stopped_at.elapsed().as_millis() as u64;

    // An underflow's recovery after the open check can close the burst before the Stop does, or leave the repeat paused for the Stop to find nothing to close: the Stop's time cannot be attributed.
    if trial.not_open.is_none() {
        trial.not_open = stop_unreadable(&manifest, open_check_tick);
    }
    trial.issue_delays_ns = issue_delays_ns(super::section_unchecked(&manifest, "applied"), ticks_per_s as u64);
    trial.tx_realtime = super::section_unchecked(&manifest, "stats")["tx_realtime"].as_i64();
    trial.rx_overflow = counted(&manifest, "radio.RX_OVERFLOW");
    trial.tx_underflow = counted(&manifest, "radio.TX_UNDERFLOW");
    trial.late = counted(&manifest, "radio.LATE_COMMAND");
    trial.start_lead_short = counted(&manifest, "radio.START_LEAD_SHORT");
    trial.time_error = counted(&manifest, "radio.TIME_ERROR");
    trial.rejected = counted(&manifest, "radio.COMMAND_REJECTED");
    Ok(trial)
}

// ---------------------------------------------------------------- the verdict

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum B3Verdict {
    Pass,
    Fail(String),
    Inconclusive(String),
}

/// What a completed trial broke and what it could not show. The counters and the cycles' answers are always judged. The Stop's time is judged only when the repeat was seen open at the
/// Stop, and uhd-tx's policy only when a uhd-tx thread was read; what is missing is reported as open, never as a reason to skip the rest.
fn trial_judgement(trial: &B3Trial) -> (Vec<String>, Vec<String>) {
    let (mut failures, mut open) = (Vec::new(), Vec::new());
    let mut count = |name: &str, value: u64| {
        if value > 0 {
            failures.push(format!("{name}={value}"));
        }
    };
    count("rx_overflow", trial.rx_overflow);
    count("rejected", trial.rejected);
    count("late", trial.late);
    count("start_lead_short", trial.start_lead_short);
    count("time_error", trial.time_error);
    if let Some(reason) = &trial.refusal {
        failures.push(format!("cycle refused ({reason})"));
    }
    if let Some(reason) = &trial.silent {
        failures.push(format!("successor silent ({reason})"));
    }
    if let Some(reason) = &trial.starved {
        failures.push(format!("rx starved ({reason})"));
    }
    match (&trial.not_open, trial.stop_to_tx_end_ns) {
        (Some(reason), _) => open.push(reason.clone()),
        (None, Some(ns)) if ns > B3_STOP_LIMIT_MS * 1_000_000 => failures.push(format!("stop_to_tx_end_ms={}", ms_text(ns))),
        (None, None) => failures.push("stop_to_tx_end_ms=none".to_owned()),
        (None, Some(_)) => {}
    }
    if trial.tx_threads.is_empty() {
        open.push("no uhd-tx thread was found in /proc/self/task".to_owned());
    } else if let Some((_, rt)) = trial.tx_threads.iter().find(|(policy, _)| *policy != SCHED_RR) {
        failures.push(format!("tx_policy={} rtprio={rt}", trial.tx_threads.iter().map(|(policy, _)| policy.to_string()).collect::<Vec<_>>().join("/")));
    }
    (failures, open)
}

/// Nanoseconds as milliseconds with six decimals.
fn ms_text(ns: u64) -> String {
    format!("{}.{:06}", ns / 1_000_000, ns % 1_000_000)
}

/// The verdict of `trials` against `planned`: FAIL when a trial broke a rule (it stands whatever else is missing), else INCONCLUSIVE when the run `stopped`, a trial was not done or
/// a trial could not show the Stop or the policy, else PASS. TX underflows are counted by the line and never judged.
pub fn b3_decide(trials: &[B3Trial], planned: usize, stopped: Option<&str>) -> B3Verdict {
    let mut failures = Vec::new();
    let mut open = Vec::new();
    for (index, trial) in trials.iter().enumerate() {
        let (broke, missing) = trial_judgement(trial);
        failures.extend(broke.into_iter().map(|failure| format!("trial {}: {failure}", index + 1)));
        open.extend(missing.into_iter().map(|reason| format!("trial {}: {reason}", index + 1)));
    }
    if !failures.is_empty() {
        return B3Verdict::Fail(failures.join("; "));
    }
    if let Some(reason) = stopped {
        open.push(format!("the run stopped: {reason}"));
    }
    if trials.len() < planned {
        open.push(format!("{} of {planned} trials ran", trials.len()));
    }
    if open.is_empty() { B3Verdict::Pass } else { B3Verdict::Inconclusive(open.join("; ")) }
}

fn list(values: impl Iterator<Item = String>) -> String {
    let joined = values.collect::<Vec<_>>().join("/");
    if joined.is_empty() { "none".to_owned() } else { joined }
}

/// The `B3 trial <i>: ...` line (the bench greps it).
pub fn b3_trial_line(index: usize, trial: &B3Trial) -> String {
    let (max, median) = max_and_median(&trial.issue_delays_ns).map_or(("none".to_owned(), "none".to_owned()), |(max, median)| (max.to_string(), median.to_string()));
    format!(
        "B3 trial {index}: rx_overflow={} tx_underflow={} cycles={} success={} refused={} rejected={} late={} start_lead_short={} time_error={} silent={} min_rx_fraction={} issued_minus_at_max_ns={max} issued_minus_at_median_ns={median} \
         stop_to_tx_end_ms={} stop_to_run_end_ms={} tx_policy={} tx_rtprio={} rx_wait_ns={} ctl_wait_ns={} tx_realtime={}",
        trial.rx_overflow,
        trial.tx_underflow,
        trial.cycles,
        trial.cycles_success,
        trial.cycles - trial.cycles_success,
        trial.rejected,
        trial.late,
        trial.start_lead_short,
        trial.time_error,
        if trial.silent.is_some() { "yes" } else { "no" },
        trial.min_rx_fraction.map_or("none".to_owned(), |fraction| format!("{fraction:.3}")),
        trial.stop_to_tx_end_ns.map_or("none".to_owned(), ms_text),
        trial.stop_to_run_end_ms,
        list(trial.tx_threads.iter().map(|(policy, _)| policy.to_string())),
        list(trial.tx_threads.iter().map(|(_, rt)| rt.to_string())),
        trial.rx_wait_ns.map_or("none".to_owned(), |ns| ns.to_string()),
        trial.ctl_wait_ns.map_or("none".to_owned(), |ns| ns.to_string()),
        trial.tx_realtime.map_or("none".to_owned(), |n| n.to_string()),
    )
}

/// The one `VERDICT b3` line.
pub fn b3_verdict_line(verdict: &B3Verdict, done: usize, planned: usize) -> String {
    let (word, reason) = match verdict {
        B3Verdict::Pass => ("PASS", "every trial met every criterion".to_owned()),
        B3Verdict::Fail(reason) => ("FAIL", reason.clone()),
        B3Verdict::Inconclusive(reason) => ("INCONCLUSIVE", reason.clone()),
    };
    format!("VERDICT b3 {word} trials={done}/{planned} reason=\"{reason}\"")
}

// ---------------------------------------------------------------- the run

fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    payload.downcast_ref::<String>().cloned().or_else(|| payload.downcast_ref::<&str>().map(|text| (*text).to_owned())).unwrap_or_else(|| "(no message)".to_owned())
}

#[derive(Debug, Default)]
pub struct B3Run {
    pub trials: Vec<B3Trial>,
    pub stopped: Option<String>,
}

/// Runs the plan's trials in order, handing every line to `emit` as it is known. Stops at the first `Err`, at a panic of a trial (the shared `Run` helper panics when a Run ends
/// unexpectedly or meets a bound), and when `latched` names a reason; the verdict line is printed whichever way it ends.
pub fn b3_run(device: &Arc<dyn Device>, plan: &B3Plan, latched: impl FnMut() -> Option<String>, emit: &mut dyn FnMut(&str)) -> B3Run {
    b3_run_with(device, plan, b3_trial, latched, emit)
}

/// [`b3_run`] with the trial function a rehearsal chooses.
pub fn b3_run_with(
    device: &Arc<dyn Device>,
    plan: &B3Plan,
    mut trial_fn: impl FnMut(Arc<dyn Device>, &B3Plan) -> Result<B3Trial, String>,
    mut latched: impl FnMut() -> Option<String>,
    emit: &mut dyn FnMut(&str),
) -> B3Run {
    let mut run = B3Run::default();
    emit(&sched_line());
    for index in 1..=plan.trials {
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| trial_fn(device.clone(), plan)));
        let done = done.unwrap_or_else(|payload| Err(format!("the trial panicked: {}", panic_text(payload.as_ref()))));
        match done {
            Err(error) => {
                run.stopped = Some(format!("trial {index}: {error}"));
                break;
            }
            Ok(trial) => {
                emit(&b3_trial_line(index, &trial));
                run.trials.push(trial);
            }
        }
        if let Some(reason) = latched() {
            run.stopped = Some(format!("the device handle is latched ({reason})"));
            break;
        }
    }
    if let Some(reason) = &run.stopped {
        emit(&format!("B3 stop: {reason}; no later trial runs on this device: power-cycle the board and tell the owner"));
    }
    let verdict = b3_decide(&run.trials, plan.trials, run.stopped.as_deref());
    emit(&b3_verdict_line(&verdict, run.trials.len(), plan.trials));
    run
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A trial that meets every criterion.
    fn clean() -> B3Trial {
        B3Trial {
            cycles: 3,
            cycles_success: 3,
            stop_to_tx_end_ns: Some(200_000_000),
            tx_threads: vec![(SCHED_RR, 50)],
            issue_delays_ns: vec![10, 30, 20],
            tx_underflow: 7,
            rx_wait_ns: Some(0),
            ctl_wait_ns: Some(0),
            ..B3Trial::default()
        }
    }

    fn with(change: impl FnOnce(&mut B3Trial)) -> B3Verdict {
        let mut trial = clean();
        change(&mut trial);
        b3_decide(&[trial], 1, None)
    }

    fn fails_with(verdict: B3Verdict, text: &str) {
        match verdict {
            B3Verdict::Fail(reason) => assert!(reason.contains(text), "{reason}"),
            other => panic!("expected a FAIL naming {text}: {other:?}"),
        }
    }

    #[test]
    fn b3_a_clean_trial_passes_whatever_the_transmit_underflows_and_the_issue_delays() {
        assert_eq!(b3_decide(&[clean()], 1, None), B3Verdict::Pass);
        assert_eq!(with(|t| t.tx_underflow = 100_000), B3Verdict::Pass);
        assert_eq!(with(|t| t.issue_delays_ns = vec![9_000_000_000]), B3Verdict::Pass);
    }

    #[test]
    fn b3_every_counted_event_kind_fails_at_one_and_not_at_zero() {
        fails_with(with(|t| t.rx_overflow = 1), "trial 1: rx_overflow=1");
        fails_with(with(|t| t.rejected = 1), "rejected=1");
        fails_with(with(|t| t.late = 1), "late=1");
        fails_with(with(|t| t.start_lead_short = 1), "start_lead_short=1");
        fails_with(with(|t| t.time_error = 1), "time_error=1");
        assert_eq!(with(|t| (t.rx_overflow, t.rejected, t.late, t.start_lead_short, t.time_error) = (0, 0, 0, 0, 0)), B3Verdict::Pass);
    }

    #[test]
    fn b3_the_stop_passes_at_1000_ms_fails_at_1001_and_when_it_was_not_seen() {
        assert_eq!(with(|t| t.stop_to_tx_end_ns = Some(1_000_000_000)), B3Verdict::Pass);
        fails_with(with(|t| t.stop_to_tx_end_ns = Some(1_000_000_001)), "stop_to_tx_end_ms=1000.000001");
        fails_with(with(|t| t.stop_to_tx_end_ns = None), "stop_to_tx_end_ms=none");
    }

    #[test]
    fn b3_a_transmit_thread_must_be_real_time_and_every_one_of_them() {
        assert_eq!(with(|t| t.tx_threads = vec![(2, 50), (2, 50)]), B3Verdict::Pass);
        fails_with(with(|t| t.tx_threads = vec![(0, 0)]), "tx_policy=0");
        fails_with(with(|t| t.tx_threads = vec![(2, 50), (0, 0)]), "tx_policy=2/0");
    }

    #[test]
    fn b3_a_refused_cycle_fails() {
        fails_with(with(|t| t.refusal = Some("the receive start was not admitted".to_owned())), "cycle refused (the receive start was not admitted)");
    }

    #[test]
    fn b3_a_trial_that_cannot_show_the_stop_or_the_policy_is_inconclusive_unless_something_else_failed() {
        assert!(matches!(with(|t| t.tx_threads.clear()), B3Verdict::Inconclusive(reason) if reason.contains("no uhd-tx thread")));
        assert!(matches!(with(|t| t.not_open = Some("no transmit send".to_owned())), B3Verdict::Inconclusive(reason) if reason.contains("trial 1: no transmit send")));
        // The Stop's time of a trial whose repeat was not open is not judged, and neither is a policy nobody read; nothing else is skipped for it.
        assert!(matches!(with(|t| (t.not_open, t.stop_to_tx_end_ns) = (Some("x".to_owned()), None)), B3Verdict::Inconclusive(_)));
        assert!(matches!(with(|t| (t.tx_threads, t.stop_to_tx_end_ns) = (vec![], Some(5_000_000_000))), B3Verdict::Fail(_)), "a late Stop is judged without a policy");
    }

    #[test]
    fn b3_a_counter_failure_stands_when_the_other_evidence_is_missing() {
        fails_with(with(|t| (t.rx_overflow, t.not_open) = (1, Some("no transmit send".to_owned()))), "trial 1: rx_overflow=1");
        fails_with(with(|t| (t.rx_overflow, t.tx_threads) = (1, vec![])), "trial 1: rx_overflow=1");
        fails_with(with(|t| (t.late, t.not_open, t.tx_threads) = (1, Some("x".to_owned()), vec![])), "late=1");
        fails_with(with(|t| (t.refusal, t.not_open) = (Some("refused".to_owned()), Some("x".to_owned()))), "cycle refused");
    }

    #[test]
    fn b3_a_silent_successor_fails_and_names_its_cycle() {
        fails_with(with(|t| t.silent = Some("cycle 2: its successor showed no samples before the next cycle or the Stop".to_owned())), "successor silent (cycle 2:");
    }

    #[test]
    fn b3_a_stopped_or_short_run_is_inconclusive_and_never_a_pass() {
        assert!(matches!(b3_decide(&[clean()], 1, Some("the device handle is latched (x)")), B3Verdict::Inconclusive(reason) if reason.contains("latched")));
        assert!(matches!(b3_decide(&[clean()], 2, None), B3Verdict::Inconclusive(reason) if reason.contains("1 of 2 trials ran")));
        assert_eq!(b3_decide(&[clean(), clean()], 2, None), B3Verdict::Pass);
        assert!(matches!(b3_decide(&[], 1, None), B3Verdict::Inconclusive(_)));
    }

    #[test]
    fn b3_the_lines_carry_the_names_the_bench_greps() {
        let line = b3_trial_line(2, &clean());
        for name in [
            "B3 trial 2: ",
            "rx_overflow=0",
            "tx_underflow=7",
            "cycles=3",
            "success=3",
            "refused=0",
            "rejected=0",
            "late=0",
            "start_lead_short=0",
            "time_error=0",
            "silent=no",
            "min_rx_fraction=none",
            "issued_minus_at_max_ns=30",
            "issued_minus_at_median_ns=20",
            "stop_to_tx_end_ms=200.000000",
            "stop_to_run_end_ms=0",
            "tx_policy=2",
            "tx_rtprio=50",
            "rx_wait_ns=0",
            "ctl_wait_ns=0",
            "tx_realtime=none",
        ] {
            assert!(line.contains(name), "{name} in {line}");
        }
        assert_eq!(b3_verdict_line(&B3Verdict::Pass, 3, 3), "VERDICT b3 PASS trials=3/3 reason=\"every trial met every criterion\"");
        assert_eq!(b3_verdict_line(&B3Verdict::Fail("trial 1: late=1".to_owned()), 1, 3), "VERDICT b3 FAIL trials=1/3 reason=\"trial 1: late=1\"");
        assert!(b3_verdict_line(&B3Verdict::Inconclusive("x".to_owned()), 0, 3).starts_with("VERDICT b3 INCONCLUSIVE trials=0/3"));
    }

    #[test]
    fn b3_the_plan_defaults_and_its_room_for_a_cycle() {
        let plan = b3_plan(&BTreeMap::new()).unwrap();
        assert_eq!((plan.rate_hz, plan.trials, plan.seconds, plan.update_ms), (100_000_000, 3, 30, 1_000));
        assert_eq!(plan.window_ms(), 29_000);
        assert_eq!(b3_planned_seconds(&plan), 150);
        let env = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect::<BTreeMap<_, _>>();
        assert!(b3_plan(&env(&[("EZSDR_B3_SECONDS", "3")])).is_ok(), "one cycle and its full step fit exactly");
        assert!(b3_plan(&env(&[("EZSDR_B3_SECONDS", "2")])).is_err(), "no room for a cycle and the step after it");
        assert!(b3_plan(&env(&[("EZSDR_B3_SECONDS", "3"), ("EZSDR_B3_UPDATE_MS", "1001")])).is_err());
        assert!(b3_plan(&env(&[("EZSDR_B3_TRIALS", "0")])).is_err());
    }

    #[test]
    fn b3_the_transmit_gain_and_frequency_are_checked_before_the_session_asks() {
        assert!(tx_is_safe(0.0, 1_000_000_000.0).is_ok());
        assert!(tx_is_safe(-3.0, 999_500_000.0).is_ok() && tx_is_safe(0.0, 1_000_500_000.0).is_ok());
        assert!(tx_is_safe(0.5, 1_000_000_000.0).is_err());
        assert!(tx_is_safe(f64::NAN, 1_000_000_000.0).is_err());
        assert!(tx_is_safe(0.0, 999_499_999.0).is_err() && tx_is_safe(0.0, 1_000_500_001.0).is_err());
        let plan = B3Plan { rate_hz: 1_000_000, trials: 1, seconds: 2, update_ms: 200, waveform_samples: 1_000 };
        assert!(
            b3_initial(&json!({ "bindings": { "radio": { "selector": { "rx": ["0:A:obx:0"] } } } }), &plan, 1_500_000_000.0).is_err(),
            "the Session is not asked for a frequency outside SAFE_TX_HZ"
        );
    }

    #[test]
    fn b3_thread_facts_are_read_after_the_last_parenthesis_and_by_name() {
        // A comm with spaces and parentheses, then field 3 (state) onwards; fields 18, 40 and 41 are the priority, rt_priority and policy.
        let mut fields: Vec<String> = (3..=52).map(|n| n.to_string()).collect();
        fields[0] = "S".to_owned();
        fields[18 - 3] = "-51".to_owned();
        fields[40 - 3] = "50".to_owned();
        fields[41 - 3] = "2".to_owned();
        let stat = format!("4242 (uhd-tx-s0 (x) y) {}", fields.join(" "));
        assert_eq!(parse_stat(&stat), Some((2, 50, -51)));
        assert_eq!(parse_stat("1 (short) S 1 2"), None);
        assert_eq!(parse_wait_ns("123 456 7"), Some(456));
        assert_eq!(parse_wait_ns("123"), None);
        assert!(
            [("uhd-tx-s0", true), ("uhd-rx-s12", true), ("uhd-control", true), ("uhd-tx-s", false), ("uhd-clock", false), ("uhd-tx-sx", false), ("main", false)]
                .iter()
                .all(|(name, yes)| is_uhd_thread(name) == *yes)
        );

        let root = super::super::TempDir::new();
        for (tid, name, policy, wait) in [("10", "uhd-tx-s0", 2, 5), ("11", "uhd-rx-s0", 0, 100), ("12", "uhd-control", 0, 30), ("13", "other", 0, 1)] {
            let dir = root.0.join(tid);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("comm"), format!("{name}\n")).unwrap();
            let mut fields: Vec<String> = (3..=52).map(|_| "0".to_owned()).collect();
            fields[41 - 3] = policy.to_string();
            std::fs::write(dir.join("stat"), format!("{tid} ({name}) {}", fields.join(" "))).unwrap();
            std::fs::write(dir.join("schedstat"), format!("1 {wait} 1")).unwrap();
        }
        let before = read_threads(&root.0);
        assert_eq!(before.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["uhd-control", "uhd-rx-s0", "uhd-tx-s0"], "only the Provider's threads");
        assert_eq!(tx_threads(&before), [(2, 0)]);
        std::fs::write(root.0.join("11").join("schedstat"), "1 160 1").unwrap();
        let after = read_threads(&root.0);
        assert_eq!((wait_delta(&before, &after, "uhd-rx-"), wait_delta(&before, &after, "uhd-control"), wait_delta(&[], &after, "uhd-rx-")), (Some(60), Some(0), Some(160)));
        // A thread with no schedstat keeps its policy, and a wait that was not read is not a wait of zero; no thread at all is not zero either.
        std::fs::remove_file(root.0.join("10").join("schedstat")).unwrap();
        std::fs::remove_file(root.0.join("11").join("schedstat")).unwrap();
        let degraded = read_threads(&root.0);
        assert_eq!(tx_threads(&degraded), [(2, 0)]);
        assert_eq!((wait_delta(&after, &degraded, "uhd-rx-"), wait_delta(&after, &degraded, "uhd-control"), wait_delta(&after, &degraded, "uhd-nothing")), (None, Some(0), None));
    }

    #[test]
    fn b3_a_transmit_burst_rejection_is_found_by_its_kind() {
        let rejected =
            json!([{ "call": "tx_close", "error": "x" }, { "kind": "tx_burst", "reason": "UR-22: a send did not complete within 1 s" }, { "kind": "command", "reason": "y" }, { "kind": "tx_burst" }]);
        assert_eq!(tx_burst_rejections(&rejected), ["UR-22: a send did not complete within 1 s", "no reason"]);
        assert!(tx_burst_rejections(&json!([{ "call": "tx_close" }])).is_empty() && tx_burst_rejections(&json!([])).is_empty());
    }

    #[test]
    fn b3_a_recovery_row_at_or_after_the_open_check_is_seen_and_one_before_it_is_not() {
        let timing = json!([{ "what": "start", "at": 500 }, { "what": "tx_resume", "at": 100 }, { "what": "tx_resume", "at": 200 }]);
        assert!(resumed_since(&timing, 200) && resumed_since(&timing, 150));
        assert!(!resumed_since(&timing, 201));
        assert!(!resumed_since(&json!([{ "what": "start", "at": 500 }]), 0) && !resumed_since(&json!([]), 0));
    }

    #[test]
    fn b3_a_stream_interval_under_half_the_rate_is_starved_and_a_short_one_is_not_judged() {
        // One second of device time at 1 MS/s, a step of 1 s, the master clock 200 MHz.
        let (rate, step, per_s) = (1_000_000, 200_000_000, 200_000_000);
        assert_eq!(rx_fraction(500_000, rate, per_s, step, per_s), Some(0.5));
        assert_eq!(rx_fraction(0, rate, per_s, step, per_s), Some(0.0));
        assert_eq!(rx_fraction(1, rate, step / 2 - 1, step, per_s), None, "an interval under half a step is dominated by a restart's gap");
        assert!(rx_fraction(1, rate, step / 2, step, per_s).is_some());
        assert_eq!(rx_fraction(1, rate, 0, step, per_s), None);
        let mut trial = B3Trial::default();
        note_fraction(&mut trial, 3, Some(0.5));
        assert_eq!((trial.min_rx_fraction, trial.starved.clone()), (Some(0.5), None), "half of rate x interval is not starved");
        note_fraction(&mut trial, 4, Some(0.499));
        note_fraction(&mut trial, 5, Some(0.1));
        note_fraction(&mut trial, 6, Some(0.9));
        note_fraction(&mut trial, 7, None);
        assert_eq!(trial.min_rx_fraction, Some(0.1));
        assert!(trial.starved.as_deref().is_some_and(|text| text.starts_with("cycle 4: 0.499 of rate x interval")), "the first interval below the floor is named: {:?}", trial.starved);
        let mut first = B3Trial::default();
        note_fraction(&mut first, 0, Some(0.2));
        assert!(first.starved.as_deref().is_some_and(|text| text.starts_with("the initial stream: 0.200")));
        fails_with(with(|t| t.starved = Some("cycle 4: 0.1 of rate x interval".to_owned())), "rx starved (cycle 4:");
    }

    #[test]
    fn b3_the_runs_numbers_come_from_the_rows_and_the_open_repeat_from_the_probe() {
        let applied = json!([
            { "key": "rx_stop", "at": { "domain": "x", "ticks": 1_000 }, "issued": { "domain": "x", "ticks": 1_400 } },
            { "key": "other", "at": { "ticks": 0 }, "issued": { "ticks": 99 } },
            { "key": "rx_stop", "at": { "ticks": 2_000 }, "issued": { "ticks": 2_200 } },
        ]);
        assert_eq!(issue_delays_ns(&applied, 200_000_000), [2_000, 1_000]);
        assert_eq!(max_and_median(&[2_000, 1_000, 500]), Some((2_000, 1_000)));
        assert_eq!(max_and_median(&[]), None);
        let send = |eob: bool| json!({ "call": "tx_send", "eob": eob });
        assert!(repeat_open(&[json!({ "call": "rx_recv" }), send(false)]).is_ok());
        assert!(repeat_open(&[json!({ "call": "rx_recv" })]).unwrap_err().contains("no transmit send"));
        assert!(repeat_open(&[send(false), send(true)]).unwrap_err().contains("end-of-burst"));
    }
}
