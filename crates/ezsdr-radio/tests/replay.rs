//! RM-40: the Replay radio's pure rules. Expected numbers are hand-computed literals with their derivation; none is read from the function under test.

mod generator;

use std::collections::BTreeMap;

use ezsdr_kernel::spec::{Ident, Scalar, Value};
use ezsdr_kernel::time::Rational;
use ezsdr_radio::channels::{self, Description};
use ezsdr_radio::payloads::RxOverflowCause;
use ezsdr_radio::replay::{
    DramRefusal, Queued, Readout, ReadoutLedger, RxTails, SegmentEnd, Span, chunk_issue_ns, guaranteed_end, intervals, lead_ns, overrun_words, plan_dram, readout_ns, readout_schedule, record_span,
    rx_ready, rx_tails, rx_window_ticks, start_floor, stop_window_ticks, stop_words, sub_period_parts, tile_samples, upload_bytes, upload_ns,
};
use ezsdr_radio::staging::ordinary_k;
use ezsdr_radio::x3xx::{self, ReplayRxTerms, ReplayTxTerms, replay_rx_terms, rx_readout_chunk_samples};

const GIB: u64 = 1 << 30;
const ZERO: u64 = 32_768; // 8192 samples * 4 B

#[test]
fn rp_01_the_share_for_one_and_two_channels() {
    // one channel: (2^30 - 32768) / 1 / 8 * 8 = 1_073_709_056 B = 268_427_264 samples; the zero region is the top 32768 B
    let one = plan_dram(GIB, 8, 1, 0, 2).unwrap();
    assert_eq!(one.share_bytes, 1_073_709_056);
    assert_eq!(one.repeat_max_samples(), 268_427_264);
    assert_eq!(one.repeat_align_samples(), 2);
    assert_eq!(one.zero, Span { start: GIB - ZERO, len: ZERO });
    // two channels: 1_073_709_056 / 2 = 536_854_528 B = 134_213_632 samples each, at 0 and 536_854_528
    let two = plan_dram(GIB, 8, 2, 0, 2).unwrap();
    assert_eq!(two.repeat_max_samples(), 134_213_632);
    assert_eq!(two.shares, vec![Span { start: 0, len: 536_854_528 }, Span { start: 536_854_528, len: 536_854_528 }]);
}

#[test]
fn rp_02_no_share_overlaps_the_zero_region_for_every_port_and_channel_combination() {
    for mem in [GIB, 4 * GIB, 8 * GIB] {
        for tx in 0..=2u64 {
            for rx in 0..=2u64 {
                let plan = plan_dram(mem, 8, tx, rx, 2);
                let channels = tx + rx;
                assert_eq!(plan.is_ok(), (1..=2).contains(&channels), "mem {mem} tx {tx} rx {rx}");
                let Ok(dram) = plan else { continue };
                assert_eq!(dram.shares.len() as u64, channels);
                let mut previous_end = 0;
                for share in &dram.shares {
                    assert_eq!(share.start % 8, 0);
                    assert_eq!(share.len % 8, 0);
                    assert!(share.start >= previous_end, "disjoint and ordered");
                    previous_end = share.start + share.len;
                }
                assert!(previous_end <= dram.zero.start, "the zero region is last");
                assert_eq!(dram.zero.start + dram.zero.len, mem);
            }
        }
    }
    // a hypothetical 3-port block on 2^30 B: (1_073_709_056 / 3) = 357_903_018 B, truncated to a word: 357_903_016
    let three = plan_dram(GIB, 8, 3, 0, 3).unwrap();
    assert_eq!(three.share_bytes, 357_903_016);
    assert_eq!(three.shares[2], Span { start: 715_806_032, len: 357_903_016 });
    assert!(three.shares[2].start + three.shares[2].len <= three.zero.start);
}

#[test]
fn rp_03_ports_before_bytes_and_no_channels() {
    assert_eq!(plan_dram(GIB, 8, 2, 1, 2), Err(DramRefusal::PortsExceeded { needed: 3, ports: 2 }));
    // ports are judged before bytes: a too-small memory with too many channels names the ports
    assert_eq!(plan_dram(8, 8, 2, 1, 2), Err(DramRefusal::PortsExceeded { needed: 3, ports: 2 }));
    let both = plan_dram(GIB, 8, 1, 1, 2).unwrap();
    assert_eq!(both.shares.len(), 2);
    assert_eq!(both.shares[0].len, both.shares[1].len);
    assert_eq!(plan_dram(GIB, 8, u64::MAX, 1, 2), Err(DramRefusal::PortsExceeded { needed: u64::MAX, ports: 2 })); // no wrap to 0
    assert_eq!(plan_dram(GIB, 8, 0, 0, 2), Err(DramRefusal::NoChannels));
    assert_eq!(plan_dram(GIB, 8, 0, 0, 0), Err(DramRefusal::NoChannels));
}

#[test]
fn rp_04_a_memory_too_small_for_the_zero_region_is_refused() {
    // the zero region (32768 B) is exactly half of 65536 B: refused
    assert_eq!(plan_dram(65_536, 8, 1, 0, 2), Err(DramRefusal::MemoryTooSmall));
    // 65544 - 32768 = 32776 B = 4097 words
    assert_eq!(plan_dram(65_544, 8, 1, 0, 2).unwrap().share_bytes, 32_776);
    // two shares: (65544 - 32768) / 2 = 16388 B, truncated to a word: 16384; a word as big as the memory leaves no share
    assert_eq!(plan_dram(65_544, 8, 2, 0, 2).map(|d| d.share_bytes), Ok(16_384));
    assert_eq!(plan_dram(65_544, 65_536, 1, 0, 2), Err(DramRefusal::MemoryTooSmall)); // a share of zero words
}

#[test]
fn rp_05_tiling_boundaries() {
    let share = 268_427_264;
    // target 2 * 4096 = 8192 samples
    for (len, tiled) in [(2, 8192), (8190, 16_380), (8192, 8192), (8194, 8194), (4096, 8192), (2730, 10_920), (share, share)] {
        assert_eq!(tile_samples(len, share), Some(tiled), "len {len}");
    }
    assert_eq!(tile_samples(6000, 12_000), Some(12_000));
    assert_eq!(tile_samples(6000, 11_998), Some(6000)); // cap: 1 * 6000
    assert_eq!(tile_samples(6000, 10_000), Some(6000));
    for len in [0, 3, share + 2] {
        assert_eq!(tile_samples(len, share), None, "len {len}");
    }
    for len in (2..=20_000u64).step_by(2) {
        let tiled = tile_samples(len, share).unwrap();
        assert!(tiled % len == 0 && tiled % 2 == 0 && tiled <= share && tiled >= 8192);
        assert!(tiled == len || tiled - len < 8192, "the least m: one tile fewer is under the target, len {len}");
    }
}

#[test]
fn rp_06_upload_bytes_are_tiled_bytes_of_every_port_of_the_stream() {
    let share = 268_427_264;
    // len 1000: m = ceil(8192 / 1000) = 9, 9000 samples = 36_000 B a port
    assert_eq!(upload_bytes(1000, share, 1), Some(36_000));
    assert_eq!(upload_bytes(1000, share, 2), Some(72_000));
    assert_eq!(upload_bytes(2, share, 1), Some(32_768)); // 8192 samples, not 2 * 4 = 8
    assert_eq!(upload_bytes(3, share, 1), None);
    assert_eq!(upload_bytes(2, share, u64::MAX), None); // overflow is None, not a wrap
}

#[test]
fn rp_07_the_upload_time_per_link_speed() {
    let (ten, one) = (x3xx::replay_terms(10), x3xx::replay_terms(1));
    // 10 GbE: C = 10 ms, U = 380 MB/s: ceil(bytes * 1e9 / 380e6) = ceil(bytes * 25 / 9.5) ns
    for (bytes, ns) in [
        (36_000, 10_094_737),         // 94_736.84.. -> 94_737 (ceil; floor is 94_736)
        (32_768, 10_086_232),         // 86_231.57.. -> 86_232
        (65_536, 10_172_464),         // 172_463.15.. -> 172_464
        (380_000_000, 1_010_000_000), // exactly 1 s
        (380_000_001, 1_010_000_003), // 1_000_000_002.6 ns -> 1_000_000_003
        (GIB, 2_835_636_379),         // 2_825_636_378.9.. -> ..379
        (8, 10_000_022),              // 21.05 -> 22
    ] {
        assert_eq!(upload_ns(&ten, bytes), ns, "10 GbE {bytes} B");
    }
    // 1 GbE: C = 15 ms, U = 95 MB/s
    for (bytes, ns) in [(36_000, 15_378_948), (65_536, 15_689_853), (GIB, 11_317_545_516)] {
        assert_eq!(upload_ns(&one, bytes), ns, "1 GbE {bytes} B");
    }
    // saturation
    let slow = ReplayTxTerms { tx_upload_bytes_per_s: 1, ..ten };
    assert_eq!(upload_ns(&slow, u64::MAX), i64::MAX);
}

#[test]
fn rp_08_the_lead_is_the_larger_of_the_device_and_the_issue_lead() {
    let terms = x3xx::replay_terms(10);
    assert_eq!(lead_ns(2_000_000, &terms), 5_000_000);
    assert_eq!(lead_ns(7_000_000, &terms), 7_000_000);
}

#[test]
fn rp_09_the_stop_window_follows_the_rate() {
    // 1 GHz root: ratio ticks a sample = 1e9 / rate; W = 10_000_000 + 74_752 * ratio
    let t = 10_000_000;
    // (MS/s, W, the bench's maximum total at that rate)
    for (mega, w, bench) in [(1, 84_752_000, 79_300_000), (5, 24_950_400, 17_000_000), (10, 17_475_200, 9_100_000), (50, 11_495_040, 5_200_000), (200, 10_373_760, 4_200_000)] {
        let ratio = Rational::new(1000, mega).unwrap(); // 1000 / mega ticks a sample
        let window = stop_window_ticks(t, 74_752, ratio);
        assert_eq!(window, w, "{mega} MS/s");
        assert!(window > bench, "{mega} MS/s: the window is above the bench maximum");
    }
    assert!(stop_window_ticks(t, 74_752, Rational::new(1000, 1).unwrap()) > 79_800_000, "and above the 1 GbE maximum at 1 MS/s");
    // 200e6 / 11 S/s: 55 ticks a sample: 74_752 * 55 = 4_111_360
    assert_eq!(stop_window_ticks(t, 74_752, Rational::new(55, 1).unwrap()), 14_111_360);
    // 10/3 ticks a sample: 74_752 * 10 / 3 = 249_173.33 -> 249_174 (truncation gives 249_173)
    assert_eq!(stop_window_ticks(t, 74_752, Rational::new(10, 3).unwrap()), 10_249_174);
    assert_eq!(stop_window_ticks(i64::MAX, 74_752, Rational::new(1000, 1).unwrap()), i64::MAX);
}

#[test]
fn rp_10_start_floor_cases() {
    // 1 MS/s on a 1 GHz root, origin 0: sample k is at 1000 * k ticks
    let at_or_after = |t: i64| t.saturating_add(999).div_euclid(1000);
    let instant = |k: i64| k.saturating_mul(1000);
    let (fa, fi) = (|t: i64| Some(at_or_after(t)), |k: i64| Some(instant(k)));
    let (lead, upload) = (5_000_000, 10_094_737); // upload: 36_000 B on 10 GbE (rp_07)
    let floor = |decided, stop, link| {
        let f = start_floor(decided, stop, link, lead, upload, fa, fi).unwrap();
        (f.floor, f.k)
    };
    assert_eq!(floor(0, None, None), (15_094_737, 15_095));
    assert_eq!(floor(0, Some(3_000_000), None), (18_094_737, 18_095)); // the Stop bound 3 ms, then the upload and the lead
    assert_eq!(floor(0, Some(84_752_000), None), (99_846_737, 99_847));
    assert_eq!(floor(10_000_000, Some(3_000_000), None), (25_094_737, 25_095)); // a cleared Stop adds nothing
    assert_eq!(floor(10_000_000, Some(10_000_000), None), (25_094_737, 25_095));
    assert_eq!(floor(0, None, Some(20_000_000)), (35_094_737, 35_095)); // the link is busy until 20 ms
    assert_eq!(floor(0, Some(84_752_000), Some(20_000_000)), (99_846_737, 99_847));
    // `decided` is snapped to the sample at or after it, as the ordinary path does: 100 -> sample 1 -> 1000, then 15_094_737 (unsnapped: 15_094_837 -> sample 15_095)
    assert_eq!(floor(100, None, None), (15_095_737, 15_096));
    // the Stop bound and the link-free time enter unrounded, the sum is rounded once at the end:
    // 103_301_137 + 15_094_737 = 118_395_874 -> 118_396 (rounding the link first gives 118_396_737 -> 118_397)
    assert_eq!(floor(0, None, Some(103_301_137)), (118_395_874, 118_396));
    // an off-lattice Stop bound: 84_752_200 + 15_094_737 = 99_846_937 -> 99_847 (rounding the bound first gives 99_847_737 -> 99_848)
    assert_eq!(floor(0, Some(84_752_200), None), (99_846_937, 99_847));
    // with nothing but the lead, it is the ordinary path's sample
    for d in [0, 1, 999, 1000, 1001, 123_456_789] {
        assert_eq!(start_floor(d, None, None, lead, 0, fa, fi).unwrap().k, ordinary_k(d, lead, at_or_after, instant), "decided {d}");
    }
    // overflow is an error at each point, not a saturation, and a floor whose sample does not fit has no earliest start (1 MS/s, last sample at b = 9_223_372_036_854_775_000)
    let b = (i64::MAX / 1000) * 1000;
    let (la, li) = (|t: i64| (t >= 0).then(|| (i128::from(t) + 999).div_euclid(1000)).and_then(|k| i64::try_from(k).ok()), |k: i64| k.checked_mul(1000));
    let at = |decided, stop, link, lead, upload| start_floor(decided, stop, link, lead, upload, la, li).map(|f| (f.floor, f.k));
    assert_eq!(at(b, None, None, 0, 0), Some((b, b / 1000)), "the last sample is its own floor");
    assert_eq!(at(b - 15_086_000, None, None, 10_086_000, 5_000_000), Some((b, b / 1000)));
    assert_eq!(at(b - 15_086_000, None, None, 10_086_232, 5_000_000), None, "a floor 232 ticks past the last sample has no sample (the sum fits i64)");
    assert_eq!(at(b + 1, None, None, 0, 0), None, "the receipt snap does not fit");
    assert_eq!(at(0, Some(b + 1), None, 0, 0), None, "the Stop bound's sample does not fit");
    assert_eq!(at(0, None, Some(i64::MAX), 0, 0), None, "a link free at the clock's end has no sample");
    assert_eq!(at(0, None, Some(i64::MAX), 0, 1), None, "the sum overflows");
    assert_eq!(at(0, None, None, 0, i64::MAX), None, "an upload as long as the clock has no sample (the floor is not a sample's instant)");
    assert_eq!(at(0, None, None, i64::MAX, 0), None);
    assert_eq!(at(0, None, None, i64::MAX, 1), None, "the sum overflows");
    assert_eq!(at(-1, None, None, 0, 0), None, "before the clock");
    // a snap that refuses while the clock's last instant has a value (a one-tick lattice): the receipt has no sample, so there is no floor, never a saturated one
    let one = |t: i64| (t >= 0).then_some(t);
    assert_eq!(start_floor(-1, None, None, 0, 0, one, Some), None);
    assert_eq!(start_floor(0, None, None, 0, 0, one, Some).map(|f| (f.floor, f.k)), Some((0, 0)));
    // the snap is applied as given (RM-40): a decision 20 ms before an origin at 10 ms. Unclamped, the floor keeps it; clamped at sample 0, it is raised to the origin.
    let origin = 10_000_000;
    let unclamped = |t: i64| (t - origin).saturating_add(999).div_euclid(1000);
    let clamped = |t: i64| unclamped(t).max(0);
    let shifted = |k: i64| origin + k.saturating_mul(1000);
    let (fu, fc, fs) = (|t: i64| Some(unclamped(t)), |t: i64| Some(clamped(t)), |k: i64| Some(shifted(k)));
    assert_eq!(start_floor(-10_000_000, None, None, lead, upload, fu, fs).unwrap().floor, upload + lead - 10_000_000);
    assert_eq!(start_floor(-10_000_000, None, None, lead, upload, fc, fs).unwrap().floor, origin + upload + lead);
    assert_eq!(start_floor(-10_000_000, None, None, lead, upload, fu, fs).unwrap().k, -4_905);
    assert_eq!(start_floor(-10_000_000, None, None, lead, upload, fc, fs).unwrap().k, 15_095);
}

#[test]
fn rp_11_a_period_over_one_second_is_k_equal_parts() {
    let r = |n, d| Rational::new(n, d).unwrap();
    let parts = |v: &[(u64, u64)]| v.iter().map(|&(start, len)| Span { start, len }).collect::<Vec<_>>();
    assert_eq!(sub_period_parts(500_000, r(1_000_000, 1)), Some(parts(&[(0, 500_000)])));
    assert_eq!(sub_period_parts(1_000_000, r(1_000_000, 1)), Some(parts(&[(0, 1_000_000)])));
    assert_eq!(sub_period_parts(1_000_002, r(1_000_000, 1)), Some(parts(&[(0, 500_002), (500_002, 500_000)])));
    assert_eq!(sub_period_parts(268_427_264, r(200_000_000, 1)), Some(parts(&[(0, 134_213_632), (134_213_632, 134_213_632)])));
    assert_eq!(sub_period_parts(3_000_000, r(1_000_000, 1)).unwrap().len(), 3);
    // 200e6 / 6 S/s, exactly 3 s: 50_000_000 words = 16_666_666 * 3 + 2
    assert_eq!(sub_period_parts(100_000_000, r(100_000_000, 3)), Some(parts(&[(0, 33_333_334), (33_333_334, 33_333_334), (66_666_668, 33_333_332)])));
    // exactly one word per part
    assert_eq!(sub_period_parts(4, r(2, 1)), Some(parts(&[(0, 2), (2, 2)])));
    // guards
    assert_eq!(sub_period_parts(0, r(1, 1)), None);
    assert_eq!(sub_period_parts(1_001, r(1_000_000, 1)), None);
    assert_eq!(sub_period_parts(1000, r(1, 1)), None); // 1000 s: 1000 parts, 500 words
    // sweep: exact cover, whole words, within one word of each other, k = ceil(period / 1 s)
    for (len, rate) in [(2_000_000u64, 1_000_000u64), (2_999_998, 1_000_000), (10_000_000, 3_000_000), (7_000_000, 2_000_000), (1_000_004, 1_000_000)] {
        let k = len.div_ceil(rate);
        let ps = sub_period_parts(len, r(rate, 1)).unwrap();
        assert_eq!(ps.len() as u64, k);
        let mut at = 0;
        for p in &ps {
            assert_eq!((p.start, p.len % 2), (at, 0));
            at += p.len;
        }
        assert_eq!(at, len);
        let (min, max) = (ps.iter().map(|p| p.len).min().unwrap(), ps.iter().map(|p| p.len).max().unwrap());
        assert!(max - min <= 2);
    }
}

#[test]
fn rp_12_the_declared_values_are_the_decided_ones() {
    let ten = x3xx::replay_terms(10);
    assert_eq!((ten.tx_upload_bytes_per_s, ten.tx_upload_fixed_ns, ten.tx_stop_held_samples, ten.tx_issue_lead_ns), (380_000_000, 10_000_000, 74_752, 5_000_000));
    let one = x3xx::replay_terms(1);
    assert_eq!((one.tx_upload_bytes_per_s, one.tx_upload_fixed_ns, one.tx_stop_held_samples, one.tx_issue_lead_ns), (95_000_000, 15_000_000, 74_752, 5_000_000));
    assert_eq!((x3xx::REPLAY_DRAM_BYTES, x3xx::REPLAY_WORD_BYTES, x3xx::REPLAY_ZERO_SAMPLES, x3xx::REPLAY_K_WORDS), (1_073_741_824, 8, 8192, 4096));
}

#[test]
fn rp_13_the_late_outcome_is_on_time_at_the_floor_sample_and_late_by_the_unrounded_shortfall() {
    use ezsdr_kernel::id::ClockDomainId;
    use ezsdr_kernel::stream::{LateOutcome, LatePolicy};
    use ezsdr_kernel::time::Duration;
    use ezsdr_radio::replay::{StartFloor, late_outcome};
    let floor = StartFloor { floor: 15_094_737, k: 15_095 };
    let host = |ticks: i64| Duration::new(ClockDomainId::HOST_MONOTONIC, ticks);
    // a target at the floor sample is on time under every policy
    for policy in [LatePolicy::RejectAtPlan, LatePolicy::SendAsapAndFlag, LatePolicy::DropAndFlag] {
        assert_eq!(late_outcome::<()>(policy, 15_095, floor, 15_095_000, |_| Ok(host(0))), Ok(LateOutcome::OnTime {}));
    }
    // sample 15 094 (15 094 000 ticks) is 737 ticks short of the unrounded floor, and the policy maps the outcome
    let late = |policy| late_outcome::<()>(policy, 15_094, floor, 15_094_000, |behind| Ok(host(behind)));
    assert_eq!(late(LatePolicy::DropAndFlag), Ok(LateOutcome::Drop { late_by: host(737) }));
    assert_eq!(late(LatePolicy::SendAsapAndFlag), Ok(LateOutcome::SendAsap { late_by: host(737) }));
    assert_eq!(late(LatePolicy::RejectAtPlan), Ok(LateOutcome::PlanViolation { late_by: host(737) }));
    // a failing conversion is the caller's error
    assert_eq!(late_outcome(LatePolicy::DropAndFlag, 15_094, floor, 15_094_000, |_| Err("overflow")), Err("overflow"));
}

#[test]
fn rp_14b_a_cancelled_upload_holds_the_link_for_the_chunk_it_may_have_on_the_wire() {
    use ezsdr_radio::replay::{UPLOAD_CHUNK_BYTES, Upload, cancel_upload, chunk_hold_ns, link_schedule};
    // The hold is one chunk's link time, without `C`: 256 KiB at 380 MB/s and at 95 MB/s, rounded up.
    assert_eq!(UPLOAD_CHUNK_BYTES, 262_144);
    assert_eq!((chunk_hold_ns(&x3xx::replay_terms(10)), chunk_hold_ns(&x3xx::replay_terms(1))), (689_853, 2_759_411));
    let up = |order, ready, dur| Upload { order, ready, dur, prepare: 0 };
    // Started (now 40 is past its start 0) and not through: the one behind it is ready at now + hold = 47, not at 40.
    let mut uploads = vec![up(1, 0, 100), up(2, 5, 15)];
    assert!(cancel_upload(&mut uploads, 1, 40, 7));
    assert_eq!(link_schedule(&uploads), vec![(1, 47), (2, 62)]);
    // The hold never runs past the upload's own end.
    let mut uploads = vec![up(1, 0, 100), up(2, 5, 15)];
    assert!(cancel_upload(&mut uploads, 1, 95, 20));
    assert_eq!(link_schedule(&uploads), vec![(1, 100), (2, 115)], "min(end 100, 95 + 20)");
    // Not started (its start is 50, now 30; and now exactly at its start): the hold counts all the same (a Provider's owner may start before the declared start).
    for (now, end) in [(30, 41), (50, 61)] {
        let mut uploads = vec![up(1, 50, 10), up(2, 0, 4)];
        assert!(cancel_upload(&mut uploads, 1, now, 7));
        assert_eq!(link_schedule(&uploads), vec![(1, now + 7), (2, end)], "now {now}: order 2 is ready at `now + hold`");
    }
    let mut uploads = vec![up(1, 50, 10), up(2, 55, 4)];
    assert!(cancel_upload(&mut uploads, 1, 30, 7));
    assert_eq!(link_schedule(&uploads), vec![(1, 37), (2, 59)], "an upload not started holds the link too");
    // One tick past its start it has started: the hold counts.
    let mut uploads = vec![up(1, 50, 10), up(2, 0, 4)];
    assert!(cancel_upload(&mut uploads, 1, 51, 7));
    assert_eq!(link_schedule(&uploads), vec![(1, 58), (2, 62)], "ready at min(60, 51 + 7) = 58, ends 62");
    // A hold of 0 is the plain cancel.
    let mut uploads = vec![up(1, 0, 10), up(2, 5, 15)];
    assert!(cancel_upload(&mut uploads, 1, 4, 0));
    assert_eq!(link_schedule(&uploads), vec![(1, 4), (2, 20)]);
}

#[test]
fn rp_14c_a_cancel_holds_the_link_with_nothing_behind_it_and_two_cancels_in_a_row_keep_both_holds() {
    use ezsdr_radio::replay::{Upload, cancel_upload, link_free_at, link_schedule, prune_uploads};
    let up = |order, ready, dur| Upload { order, ready, dur, prepare: 0 };
    // The only upload, started and not through, cancelled at 40 with a hold of 7: the link is free at 47, not at once (a booking made after the cancel reads the schedule).
    let mut uploads = vec![up(1, 0, 100)];
    assert!(cancel_upload(&mut uploads, 1, 40, 7));
    assert_eq!(link_free_at(&uploads), Some(47));
    // The last of two, with nothing behind it: the hold is its own.
    let mut uploads = vec![up(1, 0, 10), up(2, 0, 100)];
    assert!(cancel_upload(&mut uploads, 2, 40, 7));
    assert_eq!(link_free_at(&uploads), Some(47));
    // Two in a row: the second cancelled later keeps the first's hold behind it as long as it is later, and its own hold from its own cancel.
    let mut uploads = vec![up(1, 0, 100), up(2, 0, 100)];
    assert!(cancel_upload(&mut uploads, 1, 40, 7));
    assert_eq!(link_schedule(&uploads), vec![(1, 47), (2, 147)]);
    assert!(cancel_upload(&mut uploads, 2, 50, 7));
    assert_eq!(link_free_at(&uploads), Some(57), "order 2 started at 47, now 50: min(147, 50 + 7)");
    // Cancel 2 before hold 1 has run out (at 42, hold 1 ends at 47): the link is free at 42 + 7.
    let mut early = vec![up(1, 0, 100), up(2, 0, 100)];
    assert!(cancel_upload(&mut early, 1, 40, 7) && cancel_upload(&mut early, 2, 42, 7));
    assert_eq!(link_free_at(&early), Some(49));
    // A booking made after the cancel is behind the tombstone.
    uploads.push(up(3, 0, 5));
    assert_eq!(link_free_at(&uploads), Some(62));
    // Before, at and after its start tick the hold is the same.
    for (now, free) in [(30, 37), (50, 57), (51, 58)] {
        let mut uploads = vec![up(1, 50, 100)];
        assert!(cancel_upload(&mut uploads, 1, now, 7));
        assert_eq!(link_free_at(&uploads), Some(free), "cancelled at {now}");
    }
    // A tombstone that ended is dropped as any upload that ended.
    let mut uploads = vec![up(1, 0, 100)];
    assert!(cancel_upload(&mut uploads, 1, 40, 7));
    prune_uploads(&mut uploads, 47);
    assert!(uploads.is_empty());
}

#[test]
fn rp_14_the_link_schedule_cancel_and_prune() {
    use ezsdr_radio::replay::{Upload, cancel_upload, link_free_at, link_schedule, prune_uploads};
    let up = |order, ready, dur| Upload { order, ready, dur, prepare: 0 };
    // serialized in order: 0..10, 10..25 (ready 5, waits for the first), 40..45 (ready 40)
    let mut uploads = vec![up(3, 40, 5), up(1, 0, 10), up(2, 5, 15)];
    assert_eq!(link_schedule(&uploads), vec![(1, 10), (2, 25), (3, 45)]);
    assert_eq!(link_free_at(&uploads), Some(45));
    assert_eq!(link_free_at(&[]), None);
    // order 2 cancelled at 12: it counts as ended at 12, so the one behind it is ready no earlier than 12 (its own ready 40 is later)
    let mut cancelled = uploads.clone();
    assert!(cancel_upload(&mut cancelled, 2, 12, 0));
    assert_eq!(link_schedule(&cancelled), vec![(1, 10), (2, 12), (3, 45)]);
    // order 1 cancelled at 4: the second is ready at max(5, min(10, 4)) = 5, runs 5..20
    assert!(cancel_upload(&mut uploads, 1, 4, 0));
    assert_eq!(link_schedule(&uploads), vec![(1, 4), (2, 20), (3, 45)]);
    assert!(!cancel_upload(&mut uploads, 9, 4, 0), "an unknown order changes nothing");
    // pruning what ended by `now` leaves the schedule of the rest unchanged, for every `now`
    let all = vec![up(1, 0, 10), up(2, 5, 15), up(3, 40, 5), up(4, 41, 30)];
    for now in [0, 9, 10, 24, 25, 26, 44, 45, 80] {
        let mut pruned = all.clone();
        prune_uploads(&mut pruned, now);
        let rest: Vec<_> = link_schedule(&all).into_iter().filter(|&(_, end)| end > now).collect();
        assert_eq!(link_schedule(&pruned), rest, "now {now}");
        assert!(pruned.len() <= all.len());
    }
    let mut pruned = all.clone();
    prune_uploads(&mut pruned, 80);
    assert!(pruned.is_empty());
}

#[test]
fn rp_15_the_stop_reach_and_the_issue_edge() {
    use ezsdr_radio::replay::{StopReach, stop_reach, unissued};
    // 1 MS/s on a 1 GHz root, origin 0; the last sample whose instant fits is k_max at `b`
    let at_or_after = |t: i64| (t >= 0).then(|| (i128::from(t) + 999).div_euclid(1000)).and_then(|k| i64::try_from(k).ok());
    let instant = |k: i64| k.checked_mul(1000);
    assert_eq!(stop_reach(20_000_000, None, 84_752_000, at_or_after, instant), Some(StopReach { end: 104_752_000, cut: 104_752, busy_until: 104_752_000 }));
    // off the lattice: the cut is the sample at or after, and the busy end its instant
    assert_eq!(stop_reach(20_000_500, None, 84_752_000, at_or_after, instant), Some(StopReach { end: 104_752_500, cut: 104_753, busy_until: 104_753_000 }));
    // exactly the last sample that fits is taken, a tick later is not, nor is a sum that overflows, nor a Stop before the clock
    let b = (i64::MAX / 1000) * 1000;
    assert_eq!(stop_reach(b - 84_752_000, None, 84_752_000, at_or_after, instant).map(|r| (r.end, r.cut, r.busy_until)), Some((b, b / 1000, b)));
    assert_eq!(stop_reach(b - 84_752_000 + 1, None, 84_752_000, at_or_after, instant), None);
    assert_eq!(stop_reach(i64::MAX, None, 1, at_or_after, instant), None);
    assert_eq!(stop_reach(-1, None, 1, at_or_after, instant), None);
    // the issue edge: a Stop strictly before `start - lead` cancels, at it or after it does not
    assert!(unissued(100_000_000, 5_000_000, 94_999_999));
    assert!(!unissued(100_000_000, 5_000_000, 95_000_000));
    assert!(!unissued(100_000_000, 5_000_000, 96_000_000));
}

// ------------------------------------------------------------ 8c-2b-1: the shared composition (RM-40)

/// 1 MS/s on a 1 GHz root, origin 0: sample k is at 1000 * k ticks; nanoseconds are ticks.
fn grid() -> (impl Fn(i64) -> Option<i64>, impl Fn(i64) -> Option<i64>) {
    (|t: i64| (t >= 0).then(|| (i128::from(t) + 999).div_euclid(1000)).and_then(|k| i64::try_from(k).ok()), |k: i64| k.checked_mul(1000))
}

#[test]
fn rp2b_u01_booking_floor_is_the_one_composition_of_the_earliest_start() {
    use ezsdr_radio::replay::{FloorRefusal, booking_floor};
    let (at_or_after, instant) = grid();
    let terms = x3xx::replay_terms(10); // C 10 ms, U 380 MB/s, issue lead 5 ms; the device lead below is 2 ms, so the issue lead is the lead (rp_08)
    let max = 268_427_264;
    let floor = |len, channels, decided, stop, link| {
        let f = booking_floor::<()>(&terms, 2_000_000, len, max, channels, decided, stop, link, Ok, &at_or_after, &instant).unwrap();
        (f.floor.floor, f.floor.k, f.ready, f.upload_ticks)
    };
    // len 1000 on one port: 36_000 B, 10_094_737 ns (rp_07), preparation 2_000_000, lead 5_000_000: floor 17_094_737, sample 17_095, ready the receipt's sample 0 plus the preparation (the device lead alone gives 12_094_737)
    assert_eq!(floor(1000, 1, 0, None, None), (17_094_737, 17_095, 2_000_000, 10_094_737));
    // two ports: 72_000 B, 10_000_000 + ceil(72_000e9 / 380e6 = 189_473.68) = 10_189_474 (one port's bytes would give 17_094_737); floor 17_189_474
    assert_eq!(floor(1000, 2, 0, None, None), (17_189_474, 17_190, 2_000_000, 10_189_474));
    // a 2-sample waveform is tiled to 8192 samples: 32_768 B, 10_086_232 ns
    assert_eq!(floor(2, 1, 0, None, None), (17_086_232, 17_087, 2_000_000, 10_086_232));
    // the Stop term enters the floor and the ready; the link's free instant enters the floor only
    assert_eq!(floor(1000, 1, 0, Some(3_000_000), None), (20_094_737, 20_095, 5_000_000, 10_094_737));
    assert_eq!(floor(1000, 1, 0, None, Some(20_000_000)), (35_094_737, 35_095, 2_000_000, 10_094_737));
    assert_eq!(floor(1000, 1, 0, Some(84_752_000), Some(20_000_000)), (101_846_737, 101_847, 86_752_000, 10_094_737));
    // the receipt is snapped to its sample (100 -> 1000)
    assert_eq!(floor(1000, 1, 100, None, None), (17_095_737, 17_096, 2_001_000, 10_094_737));
    // a device lead above the issue lead is the lead
    let seven = booking_floor::<()>(&terms, 7_000_000, 1000, max, 1, 0, None, None, Ok, &at_or_after, &instant).unwrap();
    assert_eq!(seven.floor.floor, 19_094_737);
    // len = the share: the waveform is its own tiling (no longer cut), 4 bytes a sample on each port; the terms' own arithmetic, not typed values, on both links (upload + preparation + lead)
    for (gbps, rate, fixed) in [(10u8, 380_000_000u128, 10_000_000i64), (1, 95_000_000, 15_000_000)] {
        let terms = x3xx::replay_terms(gbps);
        for (len, channels) in [(max, 1u64), (max, 2), (max / 2, 2)] {
            let bytes = u128::from(len) * 4 * u128::from(channels);
            let upload = i64::try_from((bytes * 1_000_000_000).div_ceil(rate)).unwrap() + fixed;
            let f = booking_floor::<()>(&terms, 2_000_000, len, max, channels, 0, None, None, Ok, &at_or_after, &instant).unwrap();
            assert_eq!((f.upload_ticks, f.floor.floor), (upload, upload + 7_000_000), "{gbps} GbE len {len} x {channels}");
        }
    }
    // refusals: no upload (odd), a conversion that fails, a start that does not fit the clock
    assert_eq!(booking_floor::<()>(&terms, 2_000_000, 3, max, 1, 0, None, None, Ok, &at_or_after, &instant), Err(FloorRefusal::NoUpload));
    assert_eq!(booking_floor(&terms, 2_000_000, 1000, max, 1, 0, None, None, |ns| if ns > 9_000_000 { Err("convert") } else { Ok(ns) }, &at_or_after, &instant), Err(FloorRefusal::Ticks("convert")));
    assert_eq!(booking_floor::<()>(&terms, 2_000_000, 1000, max, 1, -1, None, None, Ok, &at_or_after, &instant), Err(FloorRefusal::DoesNotFit));
}

#[test]
fn rp2b_u03_periods_per_command_is_one_second_of_whole_periods_at_least_one() {
    use ezsdr_radio::replay::periods_per_command;
    let one_mega = Rational::new(1_000_000, 1).unwrap();
    assert_eq!(periods_per_command(1000, one_mega), 1000);
    assert_eq!(periods_per_command(3_000_000, one_mega), 1, "a period over a second: one command (at least one)");
    assert_eq!(periods_per_command(700_000, one_mega), 1, "1.43 rounds to 1");
    assert_eq!(periods_per_command(300_000, one_mega), 3, "3.33 rounds to 3");
    // the tie 2.5 rounds up; a hair either side of it falls to its side
    assert_eq!(periods_per_command(400_000, one_mega), 3);
    assert_eq!(periods_per_command(400_002, one_mega), 2);
    assert_eq!(periods_per_command(399_998, one_mega), 3);
    // a rate with a denominator: 200e6 / 11 samples a second, a period of 1000 samples: 18_181.8 periods
    assert_eq!(periods_per_command(1000, Rational::new(200_000_000, 11).unwrap()), 18_182);
    // the u64 extremes: no overflow, the answer is a count of periods (the numerator and denominator at their largest, a period of the largest length)
    let wide = Rational::new(u64::MAX, u64::MAX - 1).unwrap();
    assert_eq!(periods_per_command(u64::MAX, wide), 1);
    assert_eq!(periods_per_command(1, Rational::new(u64::MAX, 1).unwrap()), u64::MAX, "saturates");
    assert_eq!(periods_per_command(1, Rational::new(u64::MAX, u64::MAX).unwrap()), 1);
    assert_eq!(periods_per_command(2, Rational::new(u64::MAX, u64::MAX - 1).unwrap()), 1);
    assert_eq!(periods_per_command(u64::MAX, Rational::new(u64::MAX, 1).unwrap()), 1);
}

#[test]
fn rp2b_u04_stop_term_a_radiating_stop_bounds_and_a_later_one_inside_it_keeps_the_first() {
    use ezsdr_kernel::id::ClockDomainId;
    use ezsdr_radio::replay::{ReplayStop, StopDecision, stop_reach, stop_term};
    let (at_or_after, instant) = grid();
    let (domain, other) = (ClockDomainId::local(7), ClockDomainId::local(8));
    let reach = |now| stop_reach(now, None, 84_752_000, &at_or_after, &instant).unwrap();
    // a Stop at 20_000_000 that radiated: s + W = 104_752_000, cut sample 104_752, busy until its instant
    let first = stop_term(None, domain, true, true, 20_000_000, reach(20_000_000), at_or_after(20_000_000));
    let held = ReplayStop { domain, bound: 104_752_000, cut: 104_752, busy_until: 104_752_000 };
    assert_eq!(first, StopDecision { bound: 104_752_000, region: Some((20_000, 104_752)), stop: Some(held) });
    // a later Stop that cancelled only unissued bookings, between the bound and the cut (the cut is off the bound): keeps the first's bound and cut, and no new term
    let off = ReplayStop { domain, bound: 104_752_500, cut: 104_753, busy_until: 104_753_000 };
    let second = stop_term(Some(off), domain, false, true, 104_752_700, reach(104_752_700), at_or_after(104_752_700));
    assert_eq!(second, StopDecision { bound: 104_753_000, region: Some((104_753, 104_753)), stop: None }, "the earlier Stop's busy end holds until its busy_until, and its cut is the region's");
    // inside the earlier Stop: its busy end and cut, not the new Stop's own
    let third = stop_term(Some(held), domain, false, true, 50_000_000, reach(50_000_000), at_or_after(50_000_000));
    assert_eq!(third, StopDecision { bound: 104_752_000, region: Some((50_000, 104_752)), stop: None });
    // after its busy end (equality too), at another domain, or not a hand-over: nothing is held
    for (earlier, dom, handover, now) in [(held, domain, true, 104_752_000), (held, other, true, 50_000_000), (held, domain, false, 50_000_000)] {
        let d = stop_term(Some(earlier), dom, false, handover, now, reach(now), at_or_after(now));
        assert_eq!(d, StopDecision { bound: now, region: Some((at_or_after(now).unwrap(), at_or_after(now).unwrap())), stop: None }, "{now} {handover}");
    }
    // the Stop's instant has no sample: no region
    assert_eq!(stop_term(None, domain, false, true, 5, reach(5), None).region, None);
}

#[test]
fn rp2b_u05_a_floor_or_a_stop_that_does_not_fit_the_clock_is_an_error_not_a_saturation() {
    use ezsdr_radio::replay::{FloorRefusal, booking_floor, stop_reach};
    let (at_or_after, instant) = grid();
    let terms = x3xx::replay_terms(10);
    // the last sample whose instant fits is b / 1000; a receipt after it has no floor, and a floor past it neither (no clamped result is returned)
    let b = (i64::MAX / 1000) * 1000;
    assert_eq!(booking_floor::<()>(&terms, 2_000_000, 1000, 268_427_264, 1, b + 1, None, None, Ok, &at_or_after, &instant), Err(FloorRefusal::DoesNotFit));
    assert_eq!(
        booking_floor::<()>(&terms, 2_000_000, 1000, 268_427_264, 1, b, None, None, Ok, &at_or_after, &instant),
        Err(FloorRefusal::DoesNotFit),
        "the upload and the lead push the floor past the last sample"
    );
    assert_eq!(booking_floor::<()>(&terms, 2_000_000, 1000, 268_427_264, 1, 0, Some(b + 1), None, Ok, &at_or_after, &instant), Err(FloorRefusal::DoesNotFit));
    // a Stop whose s + W does not fit is refused (None), and a Replay Stop has no host close margin: busy_until is the cut's own instant
    assert_eq!(stop_reach(b - 84_752_000 + 1, None, 84_752_000, &at_or_after, &instant), None);
    assert_eq!(stop_reach(20_000_000, None, 84_752_000, &at_or_after, &instant).map(|r| (r.cut, r.busy_until)), Some((104_752, 104_752_000)));
}

#[test]
fn rp2b_u04_stop_reach_is_bound_from_the_start_of_an_issued_repeat_ahead_of_the_stop() {
    // 2b-4c (owner, 2026-12-10): `end = max(s, at) + W`; `at` is the issued repeat's start in root ticks, none when nothing was issued.
    use ezsdr_radio::replay::stop_reach;
    let (at_or_after, instant) = grid();
    let w = 84_752_000;
    // s before `at`: the bound counts from `at`; the cut and the busy end follow it
    let r = stop_reach(97_000_000, Some(100_000_000), w, &at_or_after, &instant).unwrap();
    assert_eq!((r.end, r.cut, r.busy_until), (184_752_000, 184_752, 184_752_000));
    // an `at` off the lattice: the sum is rounded once, up
    let r = stop_reach(97_000_000, Some(100_000_500), w, &at_or_after, &instant).unwrap();
    assert_eq!((r.end, r.cut, r.busy_until), (184_752_500, 184_753, 184_753_000));
    // s at `at`, and after it: s + W
    assert_eq!(stop_reach(100_000_000, Some(100_000_000), w, &at_or_after, &instant).map(|r| r.end), Some(184_752_000));
    assert_eq!(stop_reach(120_000_000, Some(100_000_000), w, &at_or_after, &instant).map(|r| r.end), Some(204_752_000));
    // nothing issued: s + W
    assert_eq!(stop_reach(97_000_000, None, w, &at_or_after, &instant).map(|r| r.end), Some(181_752_000));
    // an `at` whose bound overflows is refused
    assert_eq!(stop_reach(0, Some(i64::MAX), 1, &at_or_after, &instant), None);
}

#[test]
fn rp_16_the_r4_refusal_texts_are_the_specs() {
    // UR-39 (R4), MR-43: the two texts a Provider gives for a repeat over RM-13's limit and off its alignment, each Provider's rule id in front.
    assert_eq!(ezsdr_radio::replay::refusal_over_limit("UR-21", 300, 200), "UR-21: a repeated waveform of 300 samples is over RM-13's limit of 200 samples");
    assert_eq!(ezsdr_radio::replay::refusal_not_aligned("MR-16", 101, 2), "MR-16: a repeated waveform of 101 samples is not a multiple of RM-13's alignment of 2 samples");
}

#[test]
fn rp_17a_every_booking_is_ready_the_preparation_term_after_its_receipt() {
    use ezsdr_radio::replay::{FloorRefusal, booking_floor};
    let (at_or_after, instant) = grid();
    let terms = x3xx::replay_terms(10);
    assert_eq!((terms.tx_prepare_ns, x3xx::replay_terms(1).tx_prepare_ns), (2_000_000, 2_000_000));
    let floor = |decided, stop, link| {
        let f = booking_floor::<()>(&terms, 2_000_000, 1000, 268_427_264, 1, decided, stop, link, Ok, &at_or_after, &instant).unwrap();
        (f.floor.floor, f.floor.k, f.ready, f.upload_ticks, f.prepare_ticks)
    };
    assert_eq!(floor(0, None, None), (17_094_737, 17_095, 2_000_000, 10_094_737, 2_000_000));
    assert_eq!(floor(0, Some(3_000_000), None), (20_094_737, 20_095, 5_000_000, 10_094_737, 2_000_000));
    assert_eq!(floor(0, None, Some(1_000_000)), (17_094_737, 17_095, 2_000_000, 10_094_737, 2_000_000), "a link free before `ready` adds nothing");
    assert_eq!(floor(0, None, Some(20_000_000)), (35_094_737, 35_095, 2_000_000, 10_094_737, 2_000_000), "the link wait hides the term");
    let fails_at_term = |ns: i64| if ns == 2_000_000 { Err("convert") } else { Ok(ns) };
    assert_eq!(booking_floor(&terms, 2_000_000, 1000, 268_427_264, 1, 0, None, None, fails_at_term, &at_or_after, &instant), Err(FloorRefusal::Ticks("convert")));
}

#[test]
fn rp_17c_the_earliest_start_matches_a_reference_model() {
    use ezsdr_radio::replay::booking_floor;
    let (at_or_after, instant) = grid();
    let terms = x3xx::replay_terms(10);
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = |bound: u64| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x % bound) as i64
    };
    for _ in 0..5_000 {
        let decided = next(50_000_000);
        let stop = if next(2) == 0 { None } else { Some(next(60_000_000)) };
        let link = if next(2) == 0 { None } else { Some(next(80_000_000)) };
        let f = booking_floor::<()>(&terms, 2_000_000, 1000, 268_427_264, 1, decided, stop, link, Ok, &at_or_after, &instant).unwrap();
        let snap = instant(at_or_after(decided).unwrap()).unwrap();
        let ready = snap.max(stop.unwrap_or(i64::MIN)) + 2_000_000;
        let floor = ready.max(link.unwrap_or(i64::MIN)) + 10_094_737 + 5_000_000;
        assert_eq!((f.floor.floor, f.floor.k, f.ready, f.upload_ticks), (floor, at_or_after(floor).unwrap(), ready, 10_094_737), "{decided} {stop:?} {link:?}");
        assert_eq!(Some(f.floor), start_floor(decided, Some(ready), link, 5_000_000, 10_094_737, &at_or_after, &instant));
    }
}

#[test]
fn rp_17d_a_cancel_inside_the_preparation_holds_the_link_to_its_end() {
    use ezsdr_radio::replay::{Upload, cancel_upload, link_schedule};
    // ready 5_000 with a preparation of 2_000 inside it (from 3_000), 1_000 of upload; one behind it of 100; hold 300.
    let uploads = || vec![Upload { order: 1, ready: 5_000, dur: 1_000, prepare: 2_000 }, Upload { order: 2, ready: 0, dur: 100, prepare: 0 }];
    for (now, freed) in [(4_000, 5_000), (3_000, 5_000), (1_000, 3_000), (4_900, 5_200), (5_500, 5_800)] {
        let mut list = uploads();
        assert!(cancel_upload(&mut list, 1, now, 300));
        assert_eq!(link_schedule(&list), vec![(1, freed), (2, freed + 100)], "cancelled at {now}");
    }
    let mut list = vec![Upload { order: 1, ready: 5_000, dur: 1_000, prepare: 2_000 }];
    assert!(cancel_upload(&mut list, 1, 5_900, 300));
    assert_eq!(link_schedule(&list), vec![(1, 6_000)], "never past its end");
    let mut list = vec![Upload { order: 1, ready: 5_000, dur: 1_000, prepare: 0 }];
    assert!(cancel_upload(&mut list, 1, 4_000, 300));
    assert_eq!(link_schedule(&list), vec![(1, 4_300)], "no preparation: today's rule");
}

// ------------------------------------------------------------ RX-2 2b: the receive Replay pure rules

/// The receive Replay terms of a one-channel 1 GiB X3xx on `link_gbps`.
fn receive_terms(link_gbps: u8) -> ReplayRxTerms {
    let dram = plan_dram(x3xx::REPLAY_DRAM_BYTES, x3xx::REPLAY_WORD_BYTES, 0, 1, x3xx::REPLAY_PORTS).unwrap();
    replay_rx_terms(link_gbps, &dram)
}

#[test]
fn rp_20_the_receive_window() {
    // `w_r`: one Replay packet (2 032 samples) at the stream's ratio plus the 3 ms delivery allowance, capped at 100 ms, on a 1 GHz root.
    let (allowance, cap) = (x3xx::DELIVERY_ALLOWANCE_NS, x3xx::RX_WAIT_MAX_NS);
    assert_eq!(rx_window_ticks(2_032, Rational::new(5, 1).unwrap(), allowance, cap), 3_010_160, "200 MS/s: 2032 * 5 ns + 3 ms");
    assert_eq!(rx_window_ticks(2_032, Rational::new(1_000, 1).unwrap(), allowance, cap), 5_032_000, "1 MS/s: 2032 * 1000 ns + 3 ms");
    // D = 2040 at 200 MS/s: 10 200 ns a sample; 2032 * 10 200 + 3 000 000 = 23 726 400 ns
    assert_eq!(rx_window_ticks(2_032, Rational::new(10_200, 1).unwrap(), allowance, cap), 23_726_400, "D = 2040");
    // capped at 100 ms: 2032 samples at 1 ms a sample
    assert_eq!(rx_window_ticks(2_032, Rational::new(1_000_000, 1).unwrap(), allowance, cap), 100_000_000, "cap");
    // the window is not the host's block_len window (a 2 000-sample block would give a shorter one)
    assert_ne!(rx_window_ticks(2_032, Rational::new(5, 1).unwrap(), allowance, cap), x3xx::rx_wait_ticks(2_000, 2_032, Rational::new(5, 1).unwrap(), allowance, cap), "block_len is not read");
}

#[test]
fn rp_21_readout_time() {
    for link in [10u8, 1] {
        let terms = receive_terms(link);
        assert_eq!(readout_ns(&terms, 0), terms.rx_readout_fixed_ns, "{link} GbE: C_r");
        assert_eq!(readout_ns(&terms, terms.rx_readout_bytes_per_s), terms.rx_readout_fixed_ns + 1_000_000_000, "{link} GbE: U_r bytes take 1 s");
        let one_byte = (1_000_000_000u128).div_ceil(u128::from(terms.rx_readout_bytes_per_s)) as i64;
        assert_eq!(readout_ns(&terms, 1), terms.rx_readout_fixed_ns + one_byte, "{link} GbE: 1 byte rounds up");
        let slow = ReplayRxTerms { rx_readout_bytes_per_s: 1, ..terms };
        assert_eq!(readout_ns(&slow, u64::MAX), i64::MAX, "{link} GbE: saturates");
    }
}

#[test]
fn rp_22_the_readout_queue_is_booking_ordered() {
    let mut rng = generator::Rng(0x22B0_0C4D);
    let mut saw_free = 0;
    for _ in 0..2_000 {
        let n = rng.below(9) as usize;
        let free_at = if rng.below(4) == 0 { None } else { Some(rng.below(5_000) as i64) };
        let readouts: Vec<Readout> = (0..n).map(|i| Readout { order: rng.below(100_000) << 8 | i as u64, ready: rng.below(5_000) as i64, dur: rng.below(2_000) as i64 }).collect();
        let mut reversed = readouts.clone();
        reversed.reverse();
        let out = readout_schedule(free_at, &readouts);
        assert_eq!(readout_schedule(free_at, &reversed), out, "the input's order does not matter");
        assert_eq!(out.len(), n);
        let mut sorted = readouts.clone();
        sorted.sort_by_key(|readout| readout.order);
        let mut end = free_at.unwrap_or(i64::MIN);
        for (row, readout) in out.iter().zip(&sorted) {
            let (order, start, row_end) = *row;
            assert_eq!(order, readout.order, "sorted by booking order");
            assert_eq!(start, end.max(readout.ready), "start = max(previous end or free_at, ready)");
            assert_eq!(row_end, start + readout.dur, "end = start + dur");
            end = row_end;
        }
        if let Some(free) = free_at {
            let first = out.first().map(|row| (row.1, row.2));
            assert!(first.is_none_or(|(start, _)| start >= free), "first start >= free_at");
            if first.is_some_and(|(start, _)| start == free) && !sorted.is_empty() && sorted[0].ready < free {
                saw_free += 1;
            }
        }
    }
    assert!(saw_free > 0, "free_at pushed the first start past ready");
}

#[test]
fn rp_23_the_readout_queue_is_monotone() {
    let mut rng = generator::Rng(0x23B0_0C4D);
    for _ in 0..2_000 {
        let n = 1 + rng.below(6) as usize;
        let free_at = if rng.below(4) == 0 { None } else { Some(rng.below(4_000) as i64) };
        let readouts: Vec<Readout> = (0..n).map(|i| Readout { order: i as u64 * 2 + rng.below(2), ready: rng.below(4_000) as i64, dur: rng.below(1_000) as i64 }).collect();
        let base = readout_schedule(free_at, &readouts);
        let base_end = |order: u64| base.iter().find(|row| row.0 == order).expect("every order is scheduled").2;
        let index = rng.below(n as u64) as usize;
        // a smaller ready
        let mut smaller = readouts.clone();
        smaller[index].ready -= 1 + rng.below(3_000) as i64;
        for row in readout_schedule(free_at, &smaller) {
            assert!(row.2 <= base_end(row.0), "a smaller ready increased the end of order {}: {} -> {}", row.0, base_end(row.0), row.2);
        }
        // a smaller dur
        let cut = rng.below(readouts[index].dur as u64 + 1) as i64;
        if cut > 0 {
            let mut shorter = readouts.clone();
            shorter[index].dur -= cut;
            for row in readout_schedule(free_at, &shorter) {
                assert!(row.2 <= base_end(row.0), "a smaller dur increased the end of order {}: {} -> {}", row.0, base_end(row.0), row.2);
            }
        }
        // a later booking added leaves every earlier end unchanged
        let next_order = readouts.iter().map(|readout| readout.order).max().unwrap() + 1 + rng.below(3);
        let mut more = readouts.clone();
        more.insert(rng.below(n as u64 + 1) as usize, Readout { order: next_order, ready: rng.below(4_000) as i64, dur: rng.below(1_000) as i64 });
        let extended = readout_schedule(free_at, &more);
        for readout in &readouts {
            let end_after = extended.iter().find(|row| row.0 == readout.order).unwrap().2;
            assert_eq!(end_after, base_end(readout.order), "a later booking changed the end of order {}", readout.order);
        }
    }
}

#[test]
fn rp_24_the_next_ready_follows_the_last_readout() {
    for receipt in [0i64, 100, 125_000_000, -5_000] {
        for w in [0i64, 3_000_000, 23_726_400] {
            assert_eq!(rx_ready(receipt, None, w), receipt, "no readout: receipt {receipt}");
            for end in [-10_000i64, 0, 50_000_000, 500_000_000] {
                assert_eq!(rx_ready(receipt, Some(end), w), receipt.max(end + w), "receipt {receipt}, end {end}, w {w}");
            }
        }
    }
    assert_eq!(rx_ready(10, Some(100), 50), 150, "the last readout end plus w_r");
    assert_eq!(rx_ready(200, Some(100), 50), 200, "the receipt is later");
}

#[test]
fn rp_25_the_record_span_stays_inside_the_share() {
    let share = Span { start: 536_854_528, len: 536_854_528 };
    assert_eq!(record_span(share, 0, 134_213_632, 2), Some(Span { start: 536_854_528, len: 536_854_528 }));
    assert_eq!(record_span(share, 2, 10, 2), Some(Span { start: 536_854_536, len: 32 }));
    assert_eq!(record_span(share, 0, 134_213_632 + 2, 2), None, "past the share");
    assert_eq!(record_span(share, 1, 4, 2), None, "misaligned s_p");
    assert_eq!(record_span(share, 2, 5, 2), None, "misaligned samples");
    assert_eq!(record_span(share, 0, 0, 2), Some(Span { start: 536_854_528, len: 0 }));
    assert_eq!(record_span(share, 4, 2, 2), None, "s_p past samples");
    // align is a parameter: a 4-sample word rejects s_p 2 and accepts 4
    let small = Span { start: 100, len: 64 };
    assert_eq!(record_span(small, 2, 8, 4), None);
    assert_eq!(record_span(small, 4, 8, 4), Some(Span { start: 116, len: 16 }));
    assert_eq!(record_span(small, 8, 20, 4), None, "past the share");
}

#[test]
fn rp_26_the_guaranteed_end() {
    for align in [2u64, 4, 16] {
        for samples in (align..=64).step_by(align as usize) {
            for s_p in (0u64..=samples).step_by(align as usize) {
                let full = (samples - s_p) / align;
                for words in 0..=full {
                    for overrun in [false, true] {
                        let end = guaranteed_end(s_p, words, samples, overrun, align);
                        let expected = if words == 0 {
                            s_p
                        } else if !overrun && words * align == samples - s_p {
                            samples
                        } else {
                            s_p + align * (words - 1)
                        };
                        assert_eq!(end, expected, "align {align}, samples {samples}, s_p {s_p}, words {words}, overrun {overrun}");
                        assert!(end <= samples && end >= s_p, "non-negative and within the range: align {align}, samples {samples}, s_p {s_p}, words {words}, overrun {overrun}: {end}");
                    }
                }
                // words past the range never pass samples
                assert!(guaranteed_end(s_p, full + 1, samples, false, align) <= samples, "align {align}, samples {samples}, s_p {s_p}: clamped to samples");
                assert!(guaranteed_end(s_p, full + 2, samples, true, align) <= samples, "align {align}, samples {samples}, s_p {s_p}: clamped to samples");
                for c in 0..=samples {
                    let words = stop_words(s_p, c, samples, align);
                    assert!(words <= full, "align {align}, stop_words within the range: samples {samples}, s_p {s_p}, c {c}, words {words}");
                    assert!(guaranteed_end(s_p, words, samples, false, align) >= c, "align {align}, stop_words reaches c: samples {samples}, s_p {s_p}, c {c}, words {words}");
                    if words > 0 {
                        assert!(guaranteed_end(s_p, words - 1, samples, false, align) < c, "align {align}, stop_words is the least: samples {samples}, s_p {s_p}, c {c}, words {words}");
                    }
                }
                for k_f in 0..=samples + 2 {
                    let words = overrun_words(s_p, k_f, align);
                    if k_f <= s_p {
                        assert_eq!(words, 0, "align {align}: k_f <= s_p: s_p {s_p}, k_f {k_f}");
                    } else {
                        assert!(words * align >= k_f - s_p && (words - 1) * align < k_f - s_p, "align {align}, overrun_words is the ceiling: s_p {s_p}, k_f {k_f}, words {words}");
                    }
                }
            }
            // a Stop at the cap's near edge: full words with overrun false reaches samples, so B = samples >= c
            let words = stop_words(0, samples - 1, samples, align);
            assert_eq!(guaranteed_end(0, words, samples, false, align), samples, "align {align}, Stop near the cap: samples {samples}");
        }
    }
    // samples 1000 (align 2): k_f = 0, 1, 2, 3, 999 gives B = 0, 0, 0, 2, 998; k_f = n - 1 stays below n and emits RX_OVERFLOW { lost: 2 }
    let align = 2u64;
    for (k_f, b) in [(0u64, 0u64), (1, 0), (2, 0), (3, 2), (999, 998)] {
        assert_eq!(guaranteed_end(0, overrun_words(0, k_f, align), 1_000, true, align), b, "k_f {k_f}");
    }
    assert!(guaranteed_end(0, overrun_words(0, 999, align), 1_000, true, align) < 1_000, "k_f = n - 1 is below n");
}

#[test]
fn rp_27_the_intervals_partition_the_cut() {
    let mut unrecorded_cases = 0;
    for align in [2u64, 4] {
        let mut rng = generator::Rng(0x27B0_0C4D ^ align);
        for _ in 0..10_000 {
            let ports = 1 + rng.below(2) as usize;
            let c = rng.below(10_000) as i64;
            let samples = c as u64 + rng.below(2_000);
            let starts: Vec<i64> = (0..ports).map(|_| (rng.below(c as u64 / align + 1) * align) as i64).collect();
            let ends: Vec<i64> = (0..ports)
                .map(|_| {
                    let words = rng.below(samples / align + 1);
                    let s_p = if rng.below(4) == 0 { words * align } else { 0 };
                    let g = guaranteed_end(s_p.min(samples), words.min((samples - s_p.min(samples)) / align), samples, true, align);
                    if rng.below(4) == 0 { g as i64 + rng.below(500) as i64 } else { g as i64 }
                })
                .collect();
            let published = rng.below(samples + 2_000) as i64 - 100;
            let iv = intervals(&starts, &ends, c, published);
            let a = *starts.iter().max().unwrap();
            let b = ends.iter().copied().min().unwrap().min(c);
            assert_eq!((iv.a, iv.b), (a, b), "align {align}: A = max s_p, B = min(c, min g_p)");
            assert!(a <= iv.p && iv.p <= a.max(b), "align {align}: A <= P <= max(A, B): A {a}, B {b}, P {}", iv.p);
            let (head, published_len, unread, unrecorded) = (iv.head(), iv.published(), iv.unread(), iv.unrecorded(c));
            assert!(head >= 0 && published_len >= 0 && unread >= 0 && unrecorded >= 0, "align {align}, non-negative lengths: {iv:?}");
            assert_eq!(head + published_len + unread + unrecorded, c, "align {align}, the intervals partition c: {iv:?}");
            if b < c {
                unrecorded_cases += 1;
            }
        }
    }
    assert!(unrecorded_cases > 0);
    let align = 2u64;
    // design §6.3's example: A = 100, B = 78, c = 1 000, P clamped to A gives 100, 0, 0, 900
    let iv = intervals(&[100], &[78], 1_000, 50);
    assert_eq!((iv.a, iv.b, iv.p), (100, 78, 100));
    assert_eq!((iv.head(), iv.published(), iv.unread(), iv.unrecorded(1_000)), (100, 0, 0, 900));
    // P inside the common region
    let iv = intervals(&[100], &[200], 1_000, 150);
    assert_eq!((iv.head(), iv.published(), iv.unread(), iv.unrecorded(1_000)), (100, 50, 50, 800));
    // all ports full with s_p = 0 gives B == c
    let samples = 1_000u64;
    let full = samples / align;
    for ports in 1..=2 {
        let starts = vec![0i64; ports];
        let ends: Vec<i64> = (0..ports).map(|_| guaranteed_end(0, full, samples, false, align) as i64).collect();
        assert_eq!(intervals(&starts, &ends, samples as i64, 0).b, samples as i64);
    }
}

#[test]
fn rp_27_one_short_port_shortens_both_views() {
    let align = 2u64;
    let (samples, c) = (1_000u64, 1_000i64);
    for words in [[40u64, 500], [500, 40]] {
        let ends: Vec<i64> = words.iter().map(|&w| guaranteed_end(0, w, samples, false, align) as i64).collect();
        let iv = intervals(&[0, 0], &ends, c, 0);
        assert_eq!((iv.a, iv.b), (0, 78), "one short port: words {words:?}");
        assert_eq!(iv.published() + iv.unread(), 78, "both views deliver B - A");
        let tails = rx_tails(iv, c, SegmentEnd::Delivered, false);
        assert_eq!(tails.unread, None);
        assert_eq!(tails.overflow, Some((78, 922, RxOverflowCause::Overrun)), "words {words:?}");
    }
}

#[test]
fn rp_28_tails_by_how_the_segment_ended() {
    // A = 10, B = 40, c = 100, P = 25: head 10, published 15, unread 15, unrecorded 60
    let iv = intervals(&[10], &[40], 100, 25);
    assert_eq!((iv.a, iv.b, iv.p), (10, 40, 25));
    assert_eq!(rx_tails(iv, 100, SegmentEnd::Delivered, false), RxTails { unread: None, overflow: Some((40, 60, RxOverflowCause::Overrun)) });
    assert_eq!(rx_tails(iv, 100, SegmentEnd::RunEnd, false), RxTails { unread: Some((25, 15)), overflow: Some((40, 60, RxOverflowCause::Overrun)) });
    assert_eq!(rx_tails(iv, 100, SegmentEnd::Abort, false), RxTails { unread: None, overflow: None });
    // B == c: Delivered has no tail, RunEnd has the unread interval only
    let full = intervals(&[10], &[100], 100, 25);
    assert_eq!(rx_tails(full, 100, SegmentEnd::Delivered, false), RxTails { unread: None, overflow: None });
    assert_eq!(rx_tails(full, 100, SegmentEnd::RunEnd, false), RxTails { unread: Some((25, 75)), overflow: None });
    // A > B: nothing is common, so no block carries the head [0, A): the whole segment is lost, and P is clamped to A
    let short = intervals(&[50], &[20], 100, 10);
    assert_eq!((short.a, short.b, short.p), (50, 20, 50));
    for end in [SegmentEnd::Delivered, SegmentEnd::RunEnd] {
        assert_eq!(rx_tails(short, 100, end, false), RxTails { unread: None, overflow: Some((0, 100, RxOverflowCause::Overrun)) });
    }
    // Every port missed its start: each starts at the cut.
    assert_eq!(rx_tails(intervals(&[100], &[100], 100, 0), 100, SegmentEnd::Delivered, false), RxTails { unread: None, overflow: Some((0, 100, RxOverflowCause::Overrun)) });
    assert_eq!(rx_tails(intervals(&[0], &[0], 0, 0), 0, SegmentEnd::Delivered, false), RxTails { unread: None, overflow: None });
    // retries exhausted with everything read: no tail
    assert_eq!(rx_tails(intervals(&[10], &[100], 100, 100), 100, SegmentEnd::Delivered, true), RxTails { unread: None, overflow: None });
    // retries exhausted: one tail [P, c), cause overrun when B < c and sequence when B == c
    assert_eq!(rx_tails(iv, 100, SegmentEnd::Delivered, true), RxTails { unread: None, overflow: Some((25, 75, RxOverflowCause::Overrun)) });
    assert_eq!(rx_tails(full, 100, SegmentEnd::Delivered, true), RxTails { unread: None, overflow: Some((25, 75, RxOverflowCause::Sequence)) });
}

#[test]
fn rp_29_the_x3xx_receive_replay_values() {
    // owner Q-C (2026-12-21): 10 GbE U_r 400 MB/s, C_r 5 ms, 1 MiB chunk; 1 GbE 80 MB/s, 15 ms, 256 KiB chunk
    for (link, u_r, c_r, chunk) in [(10u8, 400_000_000u64, 5_000_000i64, 262_144u64), (1, 80_000_000, 15_000_000, 65_536)] {
        let terms = receive_terms(link);
        assert_eq!(terms.rx_readout_bytes_per_s, u_r, "{link} GbE U_r");
        assert_eq!(terms.rx_readout_fixed_ns, c_r, "{link} GbE C_r");
        assert_eq!(rx_readout_chunk_samples(link), chunk, "{link} GbE chunk samples");
        assert_eq!(terms.record_align_samples, 2, "{link} GbE alignment");
        assert_eq!(terms.record_max_samples, 268_427_264, "{link} GbE share");
        assert!(terms.rx_readout_bytes_per_s <= x3xx::performance(link).rx_bytes_per_s as u64, "{link} GbE: U_r is within the host receive declaration");
    }
}

#[test]
fn rm_40_the_feed_a_receive_replay_radio_needs() {
    // EA-10e, KL-64: twice the blocks of a readout chunk at block_len, for a radio with receive Replay terms; block_len 2 000 and 300 divide neither chunk.
    let follow = |rx_replay: bool, tx_replay: bool, link_gbps: i64, block_len: u32| {
        let mut selector = BTreeMap::from([
            (Ident::parse("rx").unwrap(), Value::List(vec![Scalar::from("0:A:ubx:0")])),
            (Ident::parse("tx").unwrap(), Value::List(vec![Scalar::from("0:A:ubx:0")])),
            (Ident::parse("link_gbps").unwrap(), Value::List(vec![Scalar::from(link_gbps)])),
        ]);
        if rx_replay {
            selector.insert(Ident::parse("rx_replay").unwrap(), Value::Scalar(Scalar::Bool(true)));
        }
        if tx_replay {
            selector.insert(Ident::parse("tx_replay").unwrap(), Value::Scalar(Scalar::Bool(true)));
        }
        Description::new(&channels::from_selector(&selector).unwrap(), block_len).rx_feed_capacity()
    };
    for (link, block_len, expected) in [(10, 2_000, 264), (10, 256, 2_048), (10, 300, 1_748), (1, 2_000, 66), (1, 256, 512), (1, 300, 438)] {
        assert_eq!(follow(true, false, link, block_len), Some(expected), "{link} GbE at block_len {block_len}");
    }
    assert_eq!(follow(false, false, 10, 2_000), None, "a host radio");
    assert_eq!(follow(false, true, 10, 2_000), None, "a transmit Replay radio");
    let no_rx = BTreeMap::from([
        (Ident::parse("rx").unwrap(), Value::List(Vec::new())),
        (Ident::parse("tx").unwrap(), Value::List(vec![Scalar::from("0:A:ubx:0")])),
        (Ident::parse("rx_replay").unwrap(), Value::Scalar(Scalar::Bool(true))),
        (Ident::parse("link_gbps").unwrap(), Value::List(vec![Scalar::from(10)])),
    ]);
    assert_eq!(Description::new(&channels::from_selector(&no_rx).unwrap(), 2_000).rx_feed_capacity(), None, "no receive channel");
    let ideal = Description::new(&channels::ideal_from_selector(&BTreeMap::new()).unwrap(), 2_000);
    assert_eq!(ideal.rx_feed_capacity(), None, "an ideal radio");
}

#[test]
fn rp_30_the_readout_chunk_is_never_early() {
    // A port's worst one-chunk read, from the RX-0 bench's `R3a-cells-r2.log` (`RXCHUNK attempt=0`, 10 GbE):
    // 256 KiB (65 536 samples) 0.656 ms, 1 MiB (262 144 samples) 1.630 ms, 4 MiB (1 048 576 samples) 5.241 ms.
    // 10 GbE is checked on R3a; 1 GbE and two ports read in turn are INFERRED (1 GbE has no measured table here).
    let bench: [(u64, i64); 3] = [(65_536, 656_000), (262_144, 1_630_000), (1_048_576, 5_241_000)];
    let terms = receive_terms(10);
    let s = rx_readout_chunk_samples(10);
    assert_eq!(s, 262_144, "the 10 GbE chunk is 1 MiB");
    let t = bench.iter().find(|&&(samples, _)| samples == s).expect("bench table has the chunk").1;
    for ports in 1..=2u64 {
        assert!(ports as i64 * t <= terms.rx_readout_fixed_ns, "(i) p*t <= C_r: p {ports}, t {t}, C {}", terms.rx_readout_fixed_ns);
        assert!(4 * u128::from(s) * 1_000_000_000 / t as u128 >= u128::from(terms.rx_readout_bytes_per_s), "(ii) 4s/t >= U_r");
    }
    // chunk_issue_ns excludes C_r
    assert_eq!(chunk_issue_ns(&terms, 0), 0);
    assert_eq!(chunk_issue_ns(&terms, terms.rx_readout_bytes_per_s), 1_000_000_000);
    for bytes in [0u64, 1, 1_048_576, 4_000_000_001] {
        assert_eq!(readout_ns(&terms, bytes), terms.rx_readout_fixed_ns + chunk_issue_ns(&terms, bytes), "bytes {bytes}");
    }
    // Simulated prefix: E = 0, chunks of `s` samples on `ports` ports; the real finish `done_k` stays at or before the Mock's first block
    // of chunk k (`E + readout_ns(terms, bytes before k)`), for 1..=64 chunks.
    for ports in 1..=2u64 {
        let chunk_bytes = 4 * s * ports;
        for chunks in 1..=64u64 {
            let mut done = i64::MIN;
            for k in 0..chunks {
                let bytes_before = k * chunk_bytes;
                let issue = chunk_issue_ns(&terms, bytes_before);
                done = done.max(issue) + ports as i64 * t;
                let mock_first_block = readout_ns(&terms, bytes_before);
                assert!(done <= mock_first_block, "ports {ports}, chunk {k}: real finish {done} after Mock block time {mock_first_block}");
                assert!(mock_first_block <= readout_ns(&terms, bytes_before + 4), "a block ends after the bytes before it");
            }
        }
    }
}

/// A booking of the naive queue of `rx4_m02`.
struct Modelled {
    stream: usize,
    ready: i64,
    dur: i64,
    started: Option<i64>,
    settled: bool,
}

/// The naive queue: one booking at a time in order, each found by walking the ticks until it may start.
fn modelled_queue(bookings: &BTreeMap<u64, Modelled>, free_at: i64, floor: i64) -> Vec<Queued> {
    let mut end = free_at;
    bookings
        .iter()
        .map(|(&order, b)| {
            let start = b.started.unwrap_or_else(|| {
                let mut t = end;
                while t < b.ready || t < floor {
                    t += 1;
                }
                t
            });
            end = start + b.dur;
            Queued { order, stream: b.stream, start, end }
        })
        .collect()
}

#[test]
fn rx4_m02_ledger_matches_a_simulated_queue() {
    let (mut shortened, mut removed, mut pruned, mut floored, mut finished_in_plan, mut early, mut forgotten) = (0, 0, 0, 0, 0, 0, 0);
    for seed in 0..600u64 {
        let mut rng = generator::Rng(0x44B0_0C4D ^ seed);
        let mut ledger = ReadoutLedger::default();
        // `bookings` is the unfinished queue; `plan` is what a Provider still holds, a finished segment until a prune.
        let mut bookings: BTreeMap<u64, Modelled> = BTreeMap::new();
        let mut plan: Vec<(usize, Readout)> = Vec::new();
        let (mut free_at, mut floor, mut now, mut order) = (0, 0, 0, 0);
        let mut last_end: BTreeMap<usize, i64> = BTreeMap::new();
        for step in 0..60 {
            now += rng.below(8) as i64;
            let queue = modelled_queue(&bookings, free_at, floor);
            let head = queue.first().copied();
            match rng.below(7) {
                0 => {
                    order += 1;
                    let (stream, ready, dur) = (rng.below(3) as usize + 2, now + 1 + rng.below(20) as i64, 1 + rng.below(15) as i64);
                    bookings.insert(order, Modelled { stream, ready, dur, started: None, settled: false });
                    plan.push((stream, Readout { order, ready, dur }));
                }
                1 => {
                    let open: Vec<u64> = bookings.iter().filter(|(_, b)| !b.settled).map(|(&o, _)| o).collect();
                    if !open.is_empty() {
                        let o = open[rng.below(open.len() as u64) as usize];
                        let b = bookings.get_mut(&o).unwrap();
                        let dur = 1 + rng.below(b.dur as u64) as i64;
                        shortened += usize::from(dur < b.dur);
                        (b.dur, b.settled) = (dur, true);
                        ledger.settle(b.stream, Readout { order: o, ready: b.ready, dur });
                    }
                }
                // The settled head starts and later finishes at any time, also before its declared start (the UHD owner does not wait for it): only the declared times count.
                2 | 3 => {
                    if let Some(head) = head.filter(|head| bookings[&head.order].settled) {
                        if bookings[&head.order].started.is_none() || rng.below(2) == 0 {
                            bookings.get_mut(&head.order).unwrap().started = Some(head.start);
                            early += usize::from(head.start > now);
                            ledger.begin(head.order, head.start);
                        } else {
                            ledger.finish(head.order);
                            bookings.remove(&head.order);
                            free_at = free_at.max(head.end);
                            last_end.insert(head.stream, head.end);
                        }
                    }
                }
                // A Stop: the release, then a booking that had not started may vanish (a cut at sample 0, or a refusal).
                4 => {
                    ledger.release(&plan, now);
                    for queued in queue.iter().filter(|queued| queued.start <= now) {
                        bookings.get_mut(&queued.order).unwrap().started.get_or_insert(queued.start);
                    }
                    floor = floor.max(now);
                    let open: Vec<u64> = bookings.iter().filter(|(_, b)| !b.settled && b.started.is_none()).map(|(&o, _)| o).collect();
                    if !open.is_empty() {
                        let o = open[rng.below(open.len() as u64) as usize];
                        bookings.remove(&o);
                        plan.retain(|(_, b)| b.order != o);
                        removed += 1;
                    }
                }
                // A segment given up while the plan still holds it: it leaves the queue and counts for nothing.
                5 => {
                    let open: Vec<u64> = bookings.iter().filter(|(_, b)| b.started.is_none()).map(|(&o, _)| o).collect();
                    if !open.is_empty() {
                        let o = open[rng.below(open.len() as u64) as usize];
                        bookings.remove(&o);
                        ledger.forget(o);
                        forgotten += 1;
                    }
                }
                _ => {
                    let before = plan.len();
                    plan.retain(|(_, b)| bookings.contains_key(&b.order));
                    pruned += before - plan.len();
                    // What the plan dropped is forgotten; a finished order it still holds is not, or the queue would take it again.
                    ledger.prune(&plan);
                    assert!(ledger.finished_kept() <= plan.len(), "seed {seed}: {} finished orders kept, {} planned", ledger.finished_kept(), plan.len());
                }
            }
            finished_in_plan += usize::from(plan.iter().any(|(_, b)| !bookings.contains_key(&b.order)));
            let expected = modelled_queue(&bookings, free_at, floor);
            floored += usize::from(expected.iter().any(|q| q.start == floor && floor > free_at.max(bookings[&q.order].ready)));
            let what = format!("seed {seed} step {step}");
            assert_eq!(ledger.queue(&plan), expected, "{what}");
            for stream in 2..5 {
                let end = expected.iter().filter(|q| q.stream == stream).map(|q| q.end).next_back().or(last_end.get(&stream).copied());
                assert_eq!(ledger.ready(&plan, stream, now, 7), end.map_or(now, |end| now.max(end + 7)), "{what} stream {stream}");
            }
        }
    }
    let reached = [shortened, removed, pruned, floored, finished_in_plan, early, forgotten];
    assert!(reached.iter().all(|&n| n > 100), "{reached:?}");
}

#[test]
fn rp_31_the_ledger_keeps_only_the_finished_orders_the_plan_holds() {
    // Many short segments, each begun and finished, the plan keeping the last two.
    let mut ledger = ReadoutLedger::default();
    let mut plan: Vec<(usize, Readout)> = Vec::new();
    for order in 1..=1_000u64 {
        let readout = Readout { order, ready: order as i64 * 10, dur: 1 };
        plan.push((2, readout));
        ledger.settle(2, readout);
        ledger.prune(&plan);
        let start = ledger.queue(&plan)[0].start;
        ledger.begin(order, start);
        ledger.finish(order);
        assert!(ledger.finished_kept() >= 1, "segment {order}: the plan still holds it");
        // One finished order the plan still holds stays out of the queue.
        assert!(ledger.queue(&plan).is_empty(), "segment {order}: {:?}", ledger.queue(&plan));
        plan.retain(|(_, b)| b.order + 1 >= order);
        assert!(ledger.finished_kept() <= 3, "segment {order}: {} kept", ledger.finished_kept());
    }
}
