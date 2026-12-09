//! RM-40: the Replay radio's pure rules. Expected numbers are hand-computed literals with their derivation; none is read from the function under test.

use ezsdr_kernel::time::Rational;
use ezsdr_radio::replay::{DramRefusal, Span, lead_ns, plan_dram, start_floor, stop_window_ticks, sub_period_parts, tile_samples, upload_bytes, upload_ns};
use ezsdr_radio::staging::ordinary_k;
use ezsdr_radio::x3xx::{self, ReplayTerms};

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
    let slow = ReplayTerms { tx_upload_bytes_per_s: 1, ..ten };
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
fn rp_14_the_link_schedule_cancel_and_prune() {
    use ezsdr_radio::replay::{Upload, cancel_upload, link_free_at, link_schedule, prune_uploads};
    let up = |order, ready, dur| Upload { order, ready, dur };
    // serialized in order: 0..10, 10..25 (ready 5, waits for the first), 40..45 (ready 40)
    let mut uploads = vec![up(3, 40, 5), up(1, 0, 10), up(2, 5, 15)];
    assert_eq!(link_schedule(&uploads), vec![(1, 10), (2, 25), (3, 45)]);
    assert_eq!(link_free_at(&uploads), Some(45));
    assert_eq!(link_free_at(&[]), None);
    // order 2 cancelled at 12: it counts as ended at 12, so the one behind it is ready no earlier than 12 (its own ready 40 is later)
    let mut cancelled = uploads.clone();
    assert!(cancel_upload(&mut cancelled, 2, 12));
    assert_eq!(link_schedule(&cancelled), vec![(1, 10), (3, 45)]);
    // order 1 cancelled at 4: the second is ready at max(5, min(10, 4)) = 5, runs 5..20
    assert!(cancel_upload(&mut uploads, 1, 4));
    assert_eq!(link_schedule(&uploads), vec![(2, 20), (3, 45)]);
    assert!(!cancel_upload(&mut uploads, 9, 4), "an unknown order changes nothing");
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
    assert_eq!(stop_reach(20_000_000, 84_752_000, at_or_after, instant), Some(StopReach { end: 104_752_000, cut: 104_752, busy_until: 104_752_000 }));
    // off the lattice: the cut is the sample at or after, and the busy end its instant
    assert_eq!(stop_reach(20_000_500, 84_752_000, at_or_after, instant), Some(StopReach { end: 104_752_500, cut: 104_753, busy_until: 104_753_000 }));
    // exactly the last sample that fits is taken, a tick later is not, nor is a sum that overflows, nor a Stop before the clock
    let b = (i64::MAX / 1000) * 1000;
    assert_eq!(stop_reach(b - 84_752_000, 84_752_000, at_or_after, instant).map(|r| (r.end, r.cut, r.busy_until)), Some((b, b / 1000, b)));
    assert_eq!(stop_reach(b - 84_752_000 + 1, 84_752_000, at_or_after, instant), None);
    assert_eq!(stop_reach(i64::MAX, 1, at_or_after, instant), None);
    assert_eq!(stop_reach(-1, 1, at_or_after, instant), None);
    // the issue edge: a Stop strictly before `start - lead` cancels, at it or after it does not
    assert!(unissued(100_000_000, 5_000_000, 94_999_999));
    assert!(!unissued(100_000_000, 5_000_000, 95_000_000));
    assert!(!unissued(100_000_000, 5_000_000, 96_000_000));
}
