//! RM-17: the receive wait `w` that bounds the restart after an overrun at G + w, one integer function for every caller (uhd-rx, the
//! MockRadio profile, the bench tools). Every expectation is a literal in root ticks (OVR plan, section 0), never read from the code
//! under test.

use ezsdr_kernel::time::Rational;
use ezsdr_radio::x3xx;

/// `x3xx::rx_wait_ticks` as a caller on a `root_hz` root would call it: the stream's ratio `num/den` root ticks a sample, the allowance and the
/// cap converted from nanoseconds to root ticks, rounded up.
fn wait_ticks(root_hz: u64, ratio: (u64, u64), block_len: u64, packet_samples: u64) -> i64 {
    let ticks = |ns: i64| ((ns as i128 * root_hz as i128 + 999_999_999) / 1_000_000_000) as i64;
    x3xx::rx_wait_ticks(block_len, packet_samples, Rational::new(ratio.0, ratio.1).unwrap(), ticks(x3xx::DELIVERY_ALLOWANCE_NS), ticks(x3xx::RX_WAIT_MAX_NS))
}

const GHZ: u64 = 1_000_000_000;
const MCR: u64 = 200_000_000;

#[test]
fn rm_17_the_restart_bound_is_the_gap_plus_the_receive_wait() {
    assert_eq!((x3xx::RX_PACKET_SAMPLES, x3xx::RX_WAIT_MAX_NS), (1_996, 100_000_000), "the X300's packet at MTU 9000 and the cap");
    // (root Hz, ratio, block, packet, expected ticks): min(block, packet) samples at the rate, rounded up, plus 3 ms, at most 100 ms.
    let rows = [
        (GHZ, (1_000, 1), 2_000, 1_996, 4_996_000),  // 1 MS/s, the Mock's packet: 4.996 ms
        (GHZ, (1_000, 1), 2_000, 0, 5_000_000),      // an unknown packet falls back to the block
        (GHZ, (1_000, 1), 65_536, 1_996, 4_996_000), // the long block drops out
        (GHZ, (1_000, 1), 65_536, 0, 68_536_000),    // ... unless the packet is unknown
        (GHZ, (2_560, 1), 65_536, 1_996, 8_109_760), // 390 625 S/s
        (GHZ, (2_560, 1), 65_536, 0, 100_000_000),   // the cap binds only without a packet
        (MCR, (512, 1), 65_536, 0, 20_000_000),      // the same on the 200 MHz root: 100 ms = 20 000 000 ticks
        (GHZ, (1_000, 1), 500, 1_996, 3_500_000),    // a block shorter than the packet
        (GHZ, (1_000, 1), 500, 5_000, 3_500_000),    // and the shorter of the two is the block
        (GHZ, (100, 1), 2_000, 1_996, 3_199_600),    // 10 MS/s
        (GHZ, (10, 1), 2_000, 1_996, 3_019_960),     // 100 MS/s
        (MCR, (1, 1), 2_000, 1_996, 601_996),        // 200 MS/s, the top of the grid: 1 996 + 600 000 ticks, 3.00998 ms
        (MCR, (2_040, 1), 2_000, 1_996, 4_671_840),  // 98 039.2 S/s, the bottom of the grid: 23.3592 ms
        (GHZ, (1_000, 1), 2_000, 1_000, 4_000_000),  // a device reporting a smaller packet
    ];
    for (root, ratio, block, packet, expected) in rows {
        assert_eq!(wait_ticks(root, ratio, block, packet), expected, "root {root} Hz, ratio {ratio:?}, block {block}, packet {packet}");
    }
}

#[test]
fn rm_17_a_fractional_ratio_and_a_184_32_mhz_root_round_up() {
    // 1.92 MS/s on a 1 GHz root is 3125/6 ticks a sample: ceil(1 996 * 3125 / 6) = 1 039 584 (a floor gives 1 039 583), plus 3 000 000.
    assert_eq!(wait_ticks(GHZ, (3_125, 6), 2_000, 1_996), 4_039_584);
    // The same stream on a 184.32 MHz root is 96 ticks a sample: 1 996 * 96 + 552 960 = 744 576 ticks, 4 039 583 1/3 ns.
    assert_eq!(wait_ticks(184_320_000, (96, 1), 2_000, 1_996), 744_576);
}

#[test]
fn rm_17_the_silence_span_is_the_block_through_the_same_arithmetic() {
    // `quiet_span` (UR-17): the whole block plus the allowance, not min(block, packet) and not capped.
    let allowance = 3_000_000;
    assert_eq!(x3xx::rx_span_ticks(2_000, Rational::new(1_000, 1).unwrap(), allowance), 5_000_000);
    assert_eq!(x3xx::rx_span_ticks(65_536, Rational::new(1_000, 1).unwrap(), allowance), 68_536_000);
    assert_eq!(x3xx::rx_span_ticks(65_536, Rational::new(2_560, 1).unwrap(), allowance), 167_772_160 + 3_000_000, "no cap");
    assert_eq!(x3xx::rx_span_ticks(2_000, Rational::new(3_125, 6).unwrap(), allowance), 1_041_667 + 3_000_000, "rounded up: 2 000 * 3125 / 6 = 1 041 666.67");
}
