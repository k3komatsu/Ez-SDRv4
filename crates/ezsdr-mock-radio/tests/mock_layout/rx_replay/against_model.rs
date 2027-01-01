//! RX-2 2d, layer 2: the receive Replay Mock against the reference model (`RefReplay`, generator/ref_replay.rs) over seeded sequences (test plan 5.1). The model is written from the rules and
//! shares only the reference line with the Mock's own timeline; the run is driven the way the Kernel drives a Provider (a step at each due wakeup and at each round, then the Run's end).
use super::*;
use crate::generator::ref_replay::{self, At, Block, Counts, Tail};
use crate::generator::{self, EndMode, Fault, Op, ReplaySequence, ReplayTerms};
use ezsdr_kernel::event::EventSource;

/// The seeds the layer runs (one to two streams).
const SEEDS: std::ops::Range<u64> = 0..2000;

fn fault_name(fault: Fault) -> &'static str {
    match fault {
        Fault::Overrun => "rx_overflow",
        Fault::Sequence => "rx_sequence_error",
        Fault::Loss => "device_lost",
    }
}

/// `op`'s Action; `starts` holds the Action ids of the stream's `start_rx`s, in order.
fn action(stream: u8, op: Op, round: i64, starts: &[i64]) -> Action {
    match op {
        Op::StopStart { back } => Action::Command {
            target: tgt(&format!("mock/rx/s{stream}")),
            ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
            verb: Ident::parse("stop_rx").unwrap(),
            // One sent before the stream's first start names an Action that is no start.
            params: BTreeMap::from([(key(ezsdr_radio::RX_START_ACTION), Value::from(starts.iter().rev().nth(back as usize).copied().unwrap_or(1_000_000)))]),
            at: None,
        },
        Op::Stop { device: true } => Action::Stop { target: Some(tgt("mock")) },
        Op::Stop { device: false } => Action::Stop { target: Some(tgt(&format!("mock/rx/s{stream}"))) },
        Op::StartRx { at, samples } => Action::Command {
            target: tgt(&format!("mock/rx/s{stream}")),
            ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(),
            verb: Ident::parse("start_rx").unwrap(),
            params: samples.map(|n| BTreeMap::from([(key(ezsdr_radio::RX_SAMPLES), Value::from(n))])).unwrap_or_default(),
            at: at.map(|ns| ezsdr_kernel::time::AbsoluteDeadline::new(TimePoint::new(ROOT, T0 + round + ns))),
        },
        Op::Set { .. } => unreachable!("the receive Replay generator draws no Set"),
    }
}

/// Steps at every due wakeup before `bound` (at it too when `inclusive`). Returns whether a step failed.
fn step_dues(h: &mut Harness, logs: &mut Vec<Log>, bound: i64, inclusive: bool) -> bool {
    while let Some(due) = h.auth.next_due() {
        let tick = due.ticks_in(ROOT).unwrap();
        if tick > bound || tick == bound && !inclusive || logs.last().is_some_and(|last| last.tick == tick) {
            break;
        }
        logs.push(step_log(h, tick));
        if logs.last().is_some_and(|log| log.result.is_err()) {
            return true;
        }
    }
    false
}

fn stamp(time: TimePoint) -> At {
    let ticks = time.ticks_in(time.domain()).unwrap();
    if time.domain() == ROOT { At::Root(ticks - T0) } else { At::Sample(ticks) }
}

fn stream_of(source: &EventSource) -> usize {
    let EventSource::Node { node } = source else { panic!("a node source") };
    node.path().rsplit("/s").next().unwrap().parse().unwrap()
}

fn num(value: serde_json::Value) -> u64 {
    value.as_u64().unwrap_or(0)
}

/// Runs `sequence`, drawn from `seed` at the rate of `terms`, on the Mock and the model, compares everything the plan names, and returns the model's counts.
fn run_seed(seed: u64, sequence: ReplaySequence, terms: &ReplayTerms) -> Counts {
    let streams = sequence.linked.len();
    let (two, step_at_end) = (streams == 1 && seed % 5 == 0, seed % 3 != 0);
    let channels = if two { 2 } else { 1 };
    let expected = ref_replay::expect(&sequence, terms, channels, step_at_end);
    let env = faults_env(ref_replay::faults_of(&sequence).iter().map(|&(at, fault)| serde_json::json!({ "at_ns": at, "fault": fault_name(fault), "target": "radio" })).collect());
    let ports: Vec<String> = (0..streams).filter(|&k| sequence.linked[k]).map(|k| format!("rx{k}")).collect();
    let ports: Vec<&str> = ports.iter().map(String::as_str).collect();
    let mut h = rig_on(streams, &ports, two, &env, None, Some(10), Some(1e9 / terms.stream.config.ratio.num() as f64));
    let t_end = sequence.end.0;
    let stepped = step_at_end || sequence.end.1 == EndMode::Loss;
    let mut logs: Vec<Log> = Vec::new();
    let mut failed = false;
    // The Action ids count what is pushed, from 1.
    let (mut index, mut id, mut starts) = (0, 0, vec![Vec::new(); streams]);
    while !failed && index < sequence.rounds.len() && sequence.rounds[index].0 < t_end {
        let round = sequence.rounds[index].0;
        failed = step_dues(&mut h, &mut logs, T0 + round, false);
        if failed {
            break;
        }
        while index < sequence.rounds.len() && sequence.rounds[index].0 == round {
            for &(stream, op) in &sequence.rounds[index].1 {
                h.push(action(stream, op, round, &starts[stream as usize]));
                id += 1;
                if matches!(op, Op::StartRx { .. }) {
                    starts[stream as usize].push(id);
                }
            }
            index += 1;
        }
        logs.push(step_log(&mut h, T0 + round));
        failed = logs.last().is_some_and(|log| log.result.is_err());
    }
    if !failed {
        if stepped {
            failed = step_dues(&mut h, &mut logs, T0 + t_end, true);
            if !failed && logs.last().is_none_or(|last| last.tick != T0 + t_end) {
                logs.push(step_log(&mut h, T0 + t_end));
                failed = logs.last().is_some_and(|log| log.result.is_err());
            }
        } else {
            failed = step_dues(&mut h, &mut logs, T0 + t_end, false);
            advance_auth(&h, T0 + t_end);
        }
    }
    let end = end_run(&mut h, if sequence.end.1 == EndMode::Orderly { StopMode::Orderly } else { StopMode::Abort });
    let context = format!("seed {seed} ({streams} streams, {channels} ch, step_at_end {step_at_end}, end {:?})", sequence.end);
    assert!(end.result.is_ok(), "{context}: the Run's end fails: {:?}", end.result);
    assert!(end.blocks.is_empty(), "{context}: the Run's end publishes nothing");
    // The step that fails is the one that applies the loss, and the last (a loss at the Run's own instant, stopped before it is stepped, fails inside `stop`).
    match expected.lost_at {
        Some(at) => {
            assert!(failed && logs.last().unwrap().tick == T0 + at || !stepped && at == t_end, "{context}: the loss at {at} is reported by a failing step ({failed})");
            if failed {
                assert_eq!(logs.last().unwrap().kind, Some(ezsdr_kernel::module_api::ModuleErrorKind::DeviceLost), "{context}: the failing step is the device's loss");
            }
        }
        None => assert!(!failed, "{context}: no step fails: {:?}", logs.iter().find(|log| log.result.is_err()).map(|log| (log.tick, log.result.clone()))),
    }
    let rows_of: Vec<Vec<(i64, i64)>> = (0..streams).map(|k| rows(&h, k as i64).iter().map(|row| (origin_of(row) - T0, ended_of(row) - T0)).collect()).collect();
    assert_eq!(rows_of, expected.rows, "{context}: the segment rows");
    let faults: Vec<(bool, u64)> = fault_rows(&h).iter().map(|(applied, lost)| (applied.as_bool().unwrap(), lost.as_u64().unwrap())).collect();
    assert_eq!(faults, expected.faults, "{context}: the fault rows");
    // A row's values are the stream's channels' staged values, the same in every row (no value is set): a leaf each for the channels the stream holds.
    for k in 0..streams {
        let held: Vec<String> = if channels == 2 { vec!["c0".to_owned(), "c1".to_owned()] } else { vec![format!("c{k}")] };
        let all = rows(&h, k as i64);
        for row in &all {
            let values = row["values"].as_object().expect("a row has values");
            assert_eq!(values.keys().cloned().collect::<Vec<_>>(), held, "{context}: the row's channels");
            assert!(values.values().all(|channel| ["frequency_hz", "gain_db", "antenna"].iter().all(|leaf| !channel[leaf].is_null())), "{context}: every value is stated");
            assert_eq!(row["values"], all[0]["values"], "{context}: the rows of a stream state the same values");
        }
    }
    // The rows' `sequence` orders them as the segments were booked.
    let mut booked: Vec<(u64, usize, i64)> =
        (0..streams).flat_map(|k| rows(&h, k as i64).into_iter().map(move |row| (row["sequence"].as_u64().expect("a booked segment"), k, origin_of(&row) - T0))).collect();
    booked.sort_unstable();
    assert_eq!(booked.iter().map(|&(_, k, origin)| (k, origin)).collect::<Vec<_>>(), expected.booking_order, "{context}: the rows' sequence");
    // Blocks: stream, the segment's origin (its clock's), first sample, length and the step that publishes them; no flags; the content is the ramp.
    let mut blocks = Vec::new();
    for k in (0..streams).filter(|&k| sequence.linked[k]) {
        let port = format!("rx{k}");
        assert_ramp_n(&logs, &port, channels as usize);
        let clocks = h.clocks_of(&format!("mock/rx/s{k}"));
        for log in &logs {
            for (_, block) in log.blocks.iter().filter(|(p, _)| *p == port) {
                let header = block.header();
                let domain = header.first_sample_time.domain();
                assert_eq!(header.lost, None, "{context}: no block carries a gap");
                assert_eq!(header.flags, BlockFlags::NONE, "{context}: no block carries a flag");
                let clock = clocks.iter().find(|clock| clock.domain == domain).expect("the block's clock is registered");
                blocks.push(Block {
                    at: log.tick - T0,
                    stream: k,
                    origin: clock.origin.ticks_in(ROOT).unwrap() - T0,
                    first: header.first_sample_time.ticks_in(domain).unwrap(),
                    len: i64::from(header.len),
                });
            }
        }
    }
    blocks.sort();
    assert_eq!(blocks, expected.blocks, "{context}: the blocks");
    let mut tails: Vec<Tail> = logs
        .iter()
        .chain([&end])
        .flat_map(|log| log.events.iter())
        .filter_map(|event| {
            let (unread, lost) = match event.kind.as_str() {
                kind if kind == ezsdr_radio::kinds::RX_UNREAD => (true, serde_json::from_value::<RxUnreadPayload>(event.payload.clone()).unwrap().lost),
                kind if kind == ezsdr_radio::kinds::RX_OVERFLOW => {
                    let payload = RxOverflowPayload::from_payload(&event.payload).unwrap();
                    assert_eq!(payload.cause, ezsdr_radio::payloads::RxOverflowCause::Overrun, "{context}: a receive Replay overflows only by an overrun");
                    (false, payload.lost)
                }
                _ => return None,
            };
            let stream = stream_of(&event.source);
            // The segment whose clock the sample instant is in: its origin.
            let origin = (event.time.domain() != ROOT).then(|| {
                h.clocks_of(&format!("mock/rx/s{stream}")).iter().find(|clock| clock.domain == event.time.domain()).expect("the event's clock is registered").origin.ticks_in(ROOT).unwrap() - T0
            });
            Some(Tail { stream, unread, at: stamp(event.time), origin, lost })
        })
        .collect();
    tails.sort();
    let mut want = expected.tails.clone();
    want.sort();
    assert_eq!(tails, want, "{context}: the events");
    let rejected = logs.iter().flat_map(|log| log.events.iter()).filter(|event| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED).count() as u64;
    assert_eq!(rejected, expected.counts.refused + expected.counts.streaming + expected.counts.ran_out, "{context}: the refused starts and `stop_rx`s");
    assert_eq!(stat(&h, "rx_readout_retries").as_u64().expect("the counter is a number"), 0, "{context}: no readout is retried");
    let stats = ["rx_record_samples", "rx_unread_samples", "rx_blocks", "rx_samples"].map(|name| num(stat(&h, name)));
    let published = (expected.blocks.len() as u64, expected.blocks.iter().map(|block| block.len as u64).sum::<u64>());
    assert_eq!(stats, [expected.record_samples, expected.unread_samples, published.0, published.1], "{context}: the stats");
    expected.counts
}

#[test]
fn mr_46_receive_replay_against_the_model() {
    let mut total = Counts::default();
    let (mut reversed, mut cut_reversed, mut unlinked, mut three, mut aborts, mut losses, mut two_ch, mut sweeps) = (0, 0, 0, 0, 0, 0, 0, 0u64);
    for seed in SEEDS {
        let c = run_seed(seed, generator::replay(seed), &ReplayTerms::x3xx());
        total.by_bound += c.by_bound;
        total.by_stop += c.by_stop;
        total.waited += c.waited;
        total.overruns += c.overruns;
        total.overrun_last += c.overrun_last;
        total.after_stopped += c.after_stopped;
        total.second += c.second;
        total.empty += c.empty;
        total.unread_recording += c.unread_recording;
        total.unread_queued += c.unread_queued;
        total.unread_reading += c.unread_reading;
        total.refused += c.refused;
        total.streaming += c.streaming;
        total.begin_at_fault += c.begin_at_fault;
        total.cut_at_fault += c.cut_at_fault;
        total.freed += c.freed;
        sweeps += c.in_sweep;
        reversed += u64::from(c.reversed);
        cut_reversed += u64::from(c.cut_reversed);
        unlinked += u64::from(c.unlinked);
        three += u64::from(c.three);
        aborts += u64::from(c.aborted && !c.lossy);
        losses += u64::from(c.lossy);
        two_ch += u64::from(seed % 5 == 0 && generator::replay(seed).linked.len() == 1);
    }
    eprintln!("layer 2 over {SEEDS:?}: {total:?} reversed {reversed} cut_reversed {cut_reversed} unlinked {unlinked} three {three} aborts {aborts} losses {losses} two_ch {two_ch} sweeps {sweeps}");
    assert!(total.by_bound >= 100 && total.by_stop >= 40 && total.waited >= 30, "placements: {total:?}");
    assert!(
        total.overruns >= 30
            && total.overrun_last >= 3
            && total.second >= 5
            && total.after_stopped >= 5
            && total.empty >= 5
            && total.begin_at_fault >= 5
            && total.cut_at_fault >= 5
            && total.freed >= 100,
        "overruns: {total:?}"
    );
    assert!(total.unread_recording >= 10 && total.unread_queued >= 5 && total.unread_reading >= 10, "the Run's end: {total:?}");
    assert!(aborts >= 20 && losses >= 5 && reversed >= 10 && cut_reversed >= 10 && unlinked >= 5 && three >= 10 && two_ch >= 20 && sweeps >= 10 && total.refused >= 20, "shapes");
}

/// #181: the same at 100 kS/s, where the sweep behind every record (23.3 ms) is longer than the start lead (10 ms). At 98 kS/s, the lowest rate, the rig's T0 is not on the sample lattice, which the model counts from T0.
#[test]
fn mr_46_receive_replay_at_a_low_rate_against_the_model() {
    let (terms, mut total) = (ReplayTerms::at(10_000), Counts::default());
    for seed in SEEDS {
        let c = run_seed(seed, generator::replay_at(seed, &terms), &terms);
        total.by_bound += c.by_bound;
        total.by_stop += c.by_stop;
        total.waited += c.waited;
        total.overruns += c.overruns;
        total.freed += c.freed;
        total.in_sweep += c.in_sweep;
    }
    eprintln!("100 kS/s: {total:?}");
    assert!(total.by_bound >= 1_000 && total.by_stop >= 300 && total.waited >= 200 && total.overruns >= 500 && total.freed >= 50 && total.in_sweep >= 10, "{total:?}");
}

/// RM-46: the same with `stop_rx` among the operations: the rows, blocks, tails, counters and refusals of a start ended by itself, one or two streams on one link, at 1 MS/s and at 100 kS/s.
#[test]
fn rm_46_receive_replay_with_one_start_stopped_against_the_model() {
    for sample in [1_000, 10_000] {
        let (terms, mut total) = (ReplayTerms::at(sample), Counts::default());
        for seed in SEEDS {
            let c = run_seed(seed, generator::replay_stopping_one(seed, &terms), &terms);
            total.ran_out += c.ran_out;
            total.stopped_before += c.stopped_before;
            total.stopped_running += c.stopped_running;
            total.freed += c.freed;
        }
        eprintln!(
            "RM-46, {sample} ticks a sample, over {SEEDS:?}: {} stopped before they began, {} while they recorded, {} refused after their end; {} readouts freed",
            total.stopped_before, total.stopped_running, total.ran_out, total.freed
        );
        assert!(total.stopped_before >= 500 && total.stopped_running >= 40 && total.ran_out >= 40 && total.freed >= 100, "{total:?}");
    }
}
