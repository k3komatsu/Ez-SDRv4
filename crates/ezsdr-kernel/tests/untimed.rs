//! Spec 01 TM-13b and spec 02 SC-13 for a Provider whose receive clock is placed by estimate (plan 37): the fake Provider `support::untimed::UntimedFake` and what it owes the Stream Contract. The
//! Run is device-paced (`WallAuthority`) because the Provider waits for the Authority's `now`; a count or a flag is a condition waited for, never a measured interval.

mod support;

use std::time::Duration as Wall;

use ezsdr_kernel::coordinator::start_spec_run;
use ezsdr_kernel::id::ResourceId;
use ezsdr_kernel::manifest::Manifest;
use ezsdr_kernel::run::RunState;
use ezsdr_kernel::stream::{BackPressure, BlockFlags, ContinuityBuilder, DataLink, DropCarry, GapCause, PublishOutcome};
use ezsdr_kernel::time::{ClockEstimate, Rational, SampleClockRecord, TimePoint};
use support::untimed::{Span, UntimedFake, end_of, held, samples_by};
use support::{FinishChecked, MemLink, Probe, RecordingSink, block, header, output_docs, paced, provider, sink};

const WAIT: Wall = Wall::from_secs(10);

/// The drift bound covers a crystal 5 % slow: the true instant of a sample lies at most d / 0.95 from its start, d being the distance on the clock, so 1 / 0.95 - 1 = 52_631_578.9 ppb, rounded up (TM-13d).
fn estimate() -> ClockEstimate {
    ClockEstimate { uncertainty_ticks: Some(50_000), drift_uncertainty_ppb: Some(52_631_579) }
}

fn ratio(num: u64, den: u64) -> Rational {
    Rational::new(num, den).unwrap()
}

// ---------------------------------------------------------------- (u) the count

#[test]
fn untimed_fake_counts_due_samples_by_floor() {
    let third = ratio(1_000_000, 3);
    let one = ratio(1_000_000, 1);
    assert_eq!(samples_by(3_333_333, 0, third, 0), Ok(9), "a third of a sample short of the tenth");
    assert_eq!(samples_by(3_333_334, 0, third, 0), Ok(10), "the tenth is due");
    assert_eq!(samples_by(999_999, 0, third, 0), Ok(2));
    assert_eq!(samples_by(1_000_000, 0, third, 0), Ok(3));
    assert_eq!(samples_by(1_000_000, 0, one, 50_000), Ok(1), "+5 %: 1.05 samples");
    assert_eq!(samples_by(20_000_000, 0, one, 50_000), Ok(21));
    assert_eq!(samples_by(19_000_000, 0, one, -50_000), Ok(18), "-5 %: 18.05 samples");
    assert_eq!(samples_by(5, 10, ratio(1, 1), 0), Ok(0), "before the origin");
    assert!(samples_by(i64::MAX, i64::MIN, ratio(1, 1), 0).is_err(), "not an i64: refused, not wrapped");
    assert_eq!(end_of(100, 10, third), Ok(100 + 3_333_334), "an inexact end rounds up");
}

#[test]
fn tm_13d_the_written_drift_bound_holds_for_a_slow_and_a_fast_crystal() {
    // d is the distance on the clock (the sample's instant on the clock minus the start's); the bound is uncertainty_ticks + ceil(d * ppb / 10^9) (TM-13d).
    let ppb = estimate().drift_uncertainty_ppb.unwrap();
    let ppb = i128::from(ppb);
    let bound = |d: i128| (d * ppb + 999_999_999) / 1_000_000_000;
    for (case, ppm) in [("slow", -50_000i128), ("fast", 50_000)] {
        // A crystal off by `ppm` hands over (10^6 + ppm) samples per 10^6 root-time samples, so the true instant of a sample is d * 10^6 / (10^6 + ppm) and its distance from d is d * |ppm| / (10^6 + ppm).
        for m in 0..=3_000i128 {
            let d = m * 1_000_000;
            assert!(d * ppm.abs() <= bound(d) * (1_000_000 + ppm), "{case}: sample {m} lies {} / {} ticks off, beyond the bound {}", d * ppm.abs(), 1_000_000 + ppm, bound(d));
        }
    }
}

#[test]
fn untimed_fake_holds_only_what_the_root_has_not_reached() {
    assert_eq!(held(18, 19), 0, "a backlog is not held");
    assert_eq!(held(19, 19), 0);
    assert_eq!(held(21, 19), 2, "two handed over ahead of the root");
    assert_eq!(held(0, 0), 0);
}

// ---------------------------------------------------------------- T12(a) the header of the first block after a loss

/// Publishes one block of `len` samples from `span` to `link` as the fake does, and returns what the header said and what the link answered.
fn put(span: &mut Span, link: &dyn DataLink, len: u32) -> (BlockFlags, Option<u64>, PublishOutcome) {
    let (flags, lost) = span.header(len);
    let mut h = header(TimePoint::new(span.domain, span.next), len, 1);
    h.flags = flags;
    h.lost = lost;
    let outcome = link.publish(block(h));
    span.after_publish(len, outcome);
    (flags, lost, outcome)
}

fn span(restart: bool) -> Span {
    let domain = ezsdr_kernel::id::ClockDomainId::local(5);
    if restart { Span::restarted(domain, 0, ratio(50, 1)) } else { Span::started(domain, 0, ratio(50, 1)) }
}

/// A block that is not the span's, to fill a link.
fn filler(span: &Span) -> ezsdr_kernel::stream::BlockRef {
    block(header(TimePoint::new(span.domain, 1_000), 8, 1))
}

/// The gaps of a builder fed every block the link holds, as (start, len, lost, cause); every `push` must be `Ok`.
fn drain(builder: &mut ContinuityBuilder, link: &MemLink, case: &str) -> usize {
    let mut pushed = 0;
    while let Some((received, carry)) = link.receive() {
        assert!(builder.push(received.header(), carry).is_ok(), "{case}: the link's header is a valid continuation");
        pushed += 1;
    }
    pushed
}

fn rows(map: &ezsdr_kernel::stream::ContinuityMap, span: &Span) -> Vec<(i64, u64, Option<u64>, GapCause)> {
    map.gaps.iter().map(|gap| (gap.start.ticks_in(span.domain).unwrap(), gap.len, gap.lost, gap.cause)).collect()
}

#[test]
fn sc_13_a_clock_placed_by_estimate_after_a_loss_starts_with_a_restart_gap() {
    let gr = BlockFlags::GAP_BEFORE | BlockFlags::RESTARTED;
    // (i) A restart on a link with room: the first block tells it, `lost` absent from the origin; the next is plain.
    let (mut s, link) = (span(true), MemLink::new(BackPressure::Block, 2));
    assert_eq!(put(&mut s, &link, 8), (gr, None, PublishOutcome::Accepted), "(i) the first block");
    assert_eq!(put(&mut s, &link, 8), (BlockFlags::NONE, None, PublishOutcome::Accepted), "(i) the second block");
    // (ii) A restart whose first two blocks the `Block` link refuses: the first block the link accepts carries the flags and the jump (RM-38), and `Full` twice keeps the mark.
    let (mut s, link) = (span(true), MemLink::new(BackPressure::Block, 1));
    assert_eq!(link.publish(filler(&s)), PublishOutcome::Accepted, "(ii) premise: the link is full");
    assert_eq!(put(&mut s, &link, 8).2, PublishOutcome::Full, "(ii) [0, 8) is refused");
    assert_eq!(put(&mut s, &link, 8).2, PublishOutcome::Full, "(ii) [8, 16) is refused");
    assert!(link.receive().is_some(), "(ii) premise: the filler is read and thrown away");
    assert_eq!(put(&mut s, &link, 8), (gr, Some(16), PublishOutcome::Accepted), "(ii) [16, 24) is the first block the link accepts");
    let mut builder = ContinuityBuilder::new(s.domain, 1, true);
    assert_eq!(drain(&mut builder, &link, "(ii)"), 1, "(ii) one block queued");
    assert_eq!(put(&mut s, &link, 8), (BlockFlags::NONE, None, PublishOutcome::Accepted), "(ii) [24, 32) is plain");
    assert_eq!(drain(&mut builder, &link, "(ii)"), 1, "(ii) one block queued");
    let map = builder.finish(DropCarry::default());
    assert_eq!(rows(&map, &s), vec![(0, 16, Some(16), GapCause::OverflowRestart {})], "(ii) the builder's gap");
    // (iii) A start after a user's Stop and `start_rx`: nothing to tell.
    let (mut s, link) = (span(false), MemLink::new(BackPressure::Block, 2));
    assert_eq!(put(&mut s, &link, 8), (BlockFlags::NONE, None, PublishOutcome::Accepted), "(iii)");
    // (iv) A restart on a `DropNewest` link that is full: the block is dropped by the link, so the mark is spent and the link's carry tells the loss (SC-20b).
    let (mut s, link) = (span(true), MemLink::new(BackPressure::DropNewest, 1));
    assert_eq!(link.publish(filler(&s)), PublishOutcome::Accepted, "(iv) premise: the link is full");
    assert_eq!(put(&mut s, &link, 8), (gr, None, PublishOutcome::DroppedNewest), "(iv) [0, 8) is dropped");
    assert!(link.receive().is_some(), "(iv) premise: the filler is read");
    assert_eq!(put(&mut s, &link, 8), (BlockFlags::NONE, None, PublishOutcome::Accepted), "(iv) [8, 16) carries no false mark");
    let (_, carry) = link.receive().expect("(iv) the block is queued");
    assert!(carry.blocks >= 1 && link.drops() >= 1, "(iv) the link's carry says what it dropped: {carry:?}");
    // (v) A user's start whose second and third blocks the `Block` link refuses: the next block that is accepted has `GAP_BEFORE` alone and the whole jump.
    let (mut s, link) = (span(false), MemLink::new(BackPressure::Block, 1));
    assert_eq!(put(&mut s, &link, 8), (BlockFlags::NONE, None, PublishOutcome::Accepted), "(v) [0, 8)");
    assert_eq!(put(&mut s, &link, 8).2, PublishOutcome::Full, "(v) [8, 16)");
    assert_eq!(put(&mut s, &link, 8).2, PublishOutcome::Full, "(v) [16, 24)");
    let mut builder = ContinuityBuilder::new(s.domain, 1, true);
    assert_eq!(drain(&mut builder, &link, "(v)"), 1, "(v) the first block is read");
    assert_eq!(put(&mut s, &link, 8), (BlockFlags::GAP_BEFORE, Some(16), PublishOutcome::Accepted), "(v) [24, 32) tells the jump, without `RESTARTED`");
    assert_eq!(drain(&mut builder, &link, "(v)"), 1, "(v) one block queued");
    assert_eq!(put(&mut s, &link, 8), (BlockFlags::NONE, None, PublishOutcome::Accepted), "(v) [32, 40) is plain");
    assert_eq!(drain(&mut builder, &link, "(v)"), 1, "(v) one block queued");
    let map = builder.finish(DropCarry::default());
    assert_eq!(rows(&map, &s), vec![(8, 16, Some(16), GapCause::Stream {})], "(v) the builder's gap");
}

// ---------------------------------------------------------------- the Run

struct Observed {
    probe: Probe,
    manifest: Manifest,
    root: ezsdr_kernel::id::ClockDomainId,
}

/// Runs `fake` on a device-paced Run feeding a recording Sink through a drop-oldest link, waits (at most 10 s) until `until` holds over the probe, and ends the Run Orderly.
fn drive(fake: impl FnOnce(&Probe) -> UntimedFake, until: impl Fn(&[String]) -> bool) -> Observed {
    let probe = Probe::new();
    let rig = paced();
    let root = rig.root;
    let (spec, profile) = output_docs(64);
    let assembly = sink(provider(rig.assembly, "radio", fake(&probe)), RecordingSink::new("rec", &probe), &probe);
    let run = start_spec_run(&spec, &profile, assembly).unwrap();
    assert!(matches!(run.state(), RunState::Running {}), "premise: the Run is running: {:?}", run.state());
    // The Sink must have received a block, so a fake that publishes to no link cannot pass.
    let waited = probe.wait_until(|lines| until(lines) && lines.iter().any(|line| line.starts_with("rec:block:")), WAIT);
    let manifest = run.finish_checked();
    assert!(waited, "the condition was reached within 10 s: {:?}", probe.lines());
    Observed { probe, manifest, root }
}

/// A `fake:pub` line.
#[derive(Clone, Debug)]
struct Pub {
    domain: u32,
    first: i64,
    len: i64,
    flags: String,
    lost: Option<u64>,
    outcome: String,
    now: i64,
}

fn parse_pubs(lines: &[String]) -> Vec<Pub> {
    lines
        .iter()
        .filter_map(|line| line.strip_prefix("fake:pub:"))
        .map(|rest| {
            let f: Vec<&str> = rest.split(':').collect();
            Pub {
                domain: f[0].parse().unwrap(),
                first: f[1].parse().unwrap(),
                len: f[2].parse().unwrap(),
                flags: f[3].to_owned(),
                lost: f[4].parse().ok(),
                outcome: f[5].to_owned(),
                now: f[6].parse().unwrap(),
            }
        })
        .collect()
}

/// The `fake:<kind>:` lines, split after the kind.
fn fields(lines: &[String], kind: &str) -> Vec<Vec<String>> {
    let prefix = format!("fake:{kind}:");
    lines.iter().filter_map(|line| line.strip_prefix(&prefix)).map(|rest| rest.split(':').map(str::to_owned).collect()).collect()
}

fn count(lines: &[String], kind: &str) -> usize {
    fields(lines, kind).len()
}

fn records_of_fake(manifest: &Manifest) -> Vec<SampleClockRecord> {
    let stream = ResourceId::parse("radio/rx").unwrap();
    manifest.clocks.sample_clocks.iter().filter(|record| record.stream() == Some(&stream)).cloned().collect()
}

fn ticks_in_root(t: TimePoint) -> i64 {
    t.ticks_in(t.domain()).unwrap()
}

/// The knobs of the fast case: 1 kS/s, 10-sample blocks, +5 % crystal, a hold of 20 samples.
fn fast(probe: &Probe) -> UntimedFake {
    UntimedFake::new("radio", probe).ratio(1_000_000, 1).block_len(10).ppm(50_000).hold_cap(20).estimate(estimate())
}

/// Every domain of `pubs` has a `fake:registered` line and a pub, in that order: the spans that published.
fn spans_with_pubs(lines: &[String]) -> usize {
    let pubs = parse_pubs(lines);
    fields(lines, "registered").iter().filter(|f| pubs.iter().any(|p| p.domain.to_string() == f[0])).count()
}

/// A1 to A6 of T13 over what a Run left, for the knobs it ran with.
fn check_run(case: &str, o: &Observed, num: u64, den: u64) {
    let lines = o.probe.lines();
    let pubs = parse_pubs(&lines);
    let records = records_of_fake(&o.manifest);
    let registered = count(&lines, "registered");
    let record_of = |domain: u32| records.iter().find(|r| r.domain.local == domain).unwrap_or_else(|| panic!("{case}: a record for domain {domain}"));
    // A1: a block is published only once `now` has reached its end on the root, an inexact end rounded up.
    for p in &pubs {
        let record = record_of(p.domain);
        let end = ticks_in_root(record.origin) + ((i128::from(p.first + p.len) * i128::from(num) + i128::from(den) - 1) / i128::from(den)) as i64;
        assert!(p.now >= end, "{case} A1: {p:?} was published at {} before its end {end}", p.now);
    }
    // A2: within a clock the indices run on from 0 with no carry-over and no jump.
    for record in &records {
        let mut next = 0;
        for p in pubs.iter().filter(|p| p.domain == record.domain.local) {
            assert_eq!((p.first, p.len), (next, 10), "{case} A2: {p:?}");
            next = p.first + p.len;
        }
    }
    // A3: the first clock's blocks carry no mark; a later clock's first block is `GR` with `lost` absent, the rest carry none.
    for (index, record) in records.iter().enumerate() {
        for (position, p) in pubs.iter().filter(|p| p.domain == record.domain.local).enumerate() {
            let want = if index > 0 && position == 0 { "GR" } else { "-" };
            assert_eq!((p.flags.as_str(), p.lost), (want, None), "{case} A3: {p:?}");
            assert!(p.outcome == "Accepted" || p.outcome == "DroppedOldest", "{case} A3: {p:?}");
        }
    }
    // A4 is the caller's (a restart is expected or not).
    // A5: one clock per start and restart, each an estimate on the primary root that ended exactly where its last block ended and not after the next began.
    assert_eq!(records.len(), registered + 1, "{case} A5: records {records:?}");
    for (index, record) in records.iter().enumerate() {
        assert_eq!(record.estimate, Some(estimate()), "{case} A5: {index}");
        assert_eq!(record.root, o.root, "{case} A5: {index} hangs on the primary root");
        let ended = record.ended_at.unwrap_or_else(|| panic!("{case} A5: record {index} has no `ended_at`"));
        let next = pubs.iter().filter(|p| p.domain == record.domain.local).map(|p| p.first + p.len).max().unwrap_or(0);
        let want_end = ticks_in_root(record.origin) + ((i128::from(next) * i128::from(num) + i128::from(den) - 1) / i128::from(den)) as i64;
        assert_eq!(ticks_in_root(ended), want_end, "{case} A5: record {index} ends where its last block ended");
        if let Some(following) = records.get(index + 1) {
            assert!(ticks_in_root(ended) <= ticks_in_root(following.origin), "{case} A5: record {index} ended at {ended:?} after the next began at {:?}", following.origin);
        }
    }
    for f in fields(&lines, "restart") {
        let record = record_of(f[0].parse().unwrap());
        assert_eq!(record.ended_at.map(ticks_in_root), Some(f[1].parse().unwrap()), "{case} A5: the restart line");
    }
    // A6: the Provider's relations (none) and a clean cleanup.
    assert!(o.manifest.clocks.relations.iter().all(|r| r.source() == o.root), "{case} A6");
    assert!(o.manifest.termination.cleanup_failures.is_empty(), "{case} A6: {:?}", o.manifest.termination.cleanup_failures);
    assert!(!matches!(o.manifest.termination.reason, ezsdr_kernel::run::Termination::Failed { .. }), "{case} A6: {:?}", o.manifest.termination.reason);
}

fn held_max(lines: &[String]) -> i64 {
    fields(lines, "held_max")[0][0].parse().unwrap()
}

#[test]
fn tm_13b_an_estimated_block_is_published_only_once_its_end_has_come() {
    // (f) Fast: a crystal 5 % fast holds more than it may and restarts; each restart discards what it held and places a new clock.
    let o = drive(fast, |lines| count(lines, "registered") >= 2 && spans_with_pubs(lines) >= 2);
    check_run("(f)", &o, 1_000_000, 1);
    let lines = o.probe.lines();
    assert!(count(&lines, "restart") >= 2, "(f) A4 premise: restarts {lines:?}");
    assert!(fields(&lines, "restart").iter().all(|f| f[2].parse::<i64>().unwrap() > 0), "(f) A4: every restart discards something: {lines:?}");
    assert!(held_max(&lines) > 20, "(f) A4: held {}", held_max(&lines));
    // (i) A fractional end: 3 kS/s.
    let o = drive(|probe| fast(probe).ratio(1_000_000, 3), |lines| count(lines, "registered") >= 1 && parse_pubs(lines).len() >= 20);
    check_run("(i)", &o, 1_000_000, 3);
    let lines = o.probe.lines();
    assert!(fields(&lines, "restart").iter().all(|f| f[2].parse::<i64>().unwrap() > 0), "(i) A4: every restart discards something: {lines:?}");
    assert!(held_max(&lines) > 20, "(i) A4");
    assert!(parse_pubs(&lines).iter().any(|p| (i128::from(p.first + p.len) * 1_000_000) % 3 != 0), "(i) a block whose end is not whole: {lines:?}");
    // (s) Slow: a crystal 5 % slow never holds a sample, so it never restarts and never marks a block.
    let o = drive(|probe| fast(probe).ppm(-50_000), |lines| parse_pubs(lines).len() >= 30);
    check_run("(s)", &o, 1_000_000, 1);
    let lines = o.probe.lines();
    assert_eq!(held_max(&lines), 0, "(s) nothing is held");
    assert_eq!(count(&lines, "restart"), 0, "(s) no restart");
    assert!(parse_pubs(&lines).iter().all(|p| p.flags == "-"), "(s) no mark");
}

#[test]
fn untimed_fake_stop_before_a_restart_registers_no_clock() {
    let o = drive(|probe| fast(probe).pause_before_decision(1), |lines| lines.iter().any(|line| line == "fake:paused:before"));
    let lines = o.probe.lines();
    assert!(lines.iter().any(|line| line == "fake:restart_skipped"), "a Stop that began in the window wins: {lines:?}");
    let paused = lines.iter().position(|line| line == "fake:paused:before").expect("premise: the worker paused");
    assert!(!lines[paused..].iter().any(|line| line.starts_with("fake:pub:") || line.starts_with("fake:registered:")), "nothing is published or registered after the pause: {lines:?}");
    let records = records_of_fake(&o.manifest);
    assert_eq!(records.len(), 1, "one clock: {records:?}");
    let restart = &fields(&lines, "restart")[0];
    assert_eq!(records[0].ended_at.map(ticks_in_root), Some(restart[1].parse().unwrap()), "it ended at the restart's end");
    assert!(o.manifest.termination.cleanup_failures.is_empty(), "{:?}", o.manifest.termination.cleanup_failures);
}

#[test]
fn untimed_fake_stop_after_a_restart_ends_the_new_clock_at_its_origin() {
    let o = drive(|probe| fast(probe).pause_after_register(1), |lines| lines.iter().any(|line| line == "fake:paused:after"));
    let lines = o.probe.lines();
    let records = records_of_fake(&o.manifest);
    assert_eq!(records.len(), 2, "the restart registered a second clock: {records:?}");
    assert!(records.iter().all(|r| r.ended_at.is_some()), "every clock ended: {records:?}");
    let (origin, ended) = (ticks_in_root(records[1].origin), records[1].ended_at.map(ticks_in_root));
    assert_eq!(ended, Some(origin), "it published nothing, so it ends at its origin");
    let domain = records[1].domain.local;
    assert!(!parse_pubs(&lines).iter().any(|p| p.domain == domain), "nothing was published on it: {lines:?}");
    assert!(lines.iter().any(|line| *line == format!("fake:end:{domain}:{origin}")), "{lines:?}");
    assert!(o.manifest.termination.cleanup_failures.is_empty(), "{:?}", o.manifest.termination.cleanup_failures);
}
