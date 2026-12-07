//! #74 S2: the planar `sc16` sample pair (`write_sc16`, `read_sc16`), checked against the bytes `i16::to_le_bytes` gives.

use ezsdr_hostmem::{SC16_BYTES, read_sc16, write_sc16};

const LEN: usize = 5;
const CHANNELS: usize = 3;

/// A pair that differs in every cell, both components, and covers the `i16` extremes at the corners.
fn pair(channel: usize, index: usize) -> (i16, i16) {
    match (channel, index) {
        (0, 0) => (i16::MIN, i16::MAX),
        (2, 4) => (i16::MAX, i16::MIN),
        _ => ((channel * 1000 + index) as i16, -((channel * 1000 + index) as i16) - 1),
    }
}

#[test]
fn n74_s2_write_sc16_is_planar_i_then_q_little_endian() {
    assert_eq!(SC16_BYTES, 4);
    let mut buffer = vec![0xEE; CHANNELS * LEN * SC16_BYTES];
    assert_eq!(buffer.len(), 60);
    for channel in 0..CHANNELS {
        for index in 0..LEN {
            let (i, q) = pair(channel, index);
            write_sc16(&mut buffer, LEN, channel, index, i, q);
        }
    }
    for channel in 0..CHANNELS {
        for index in 0..LEN {
            let (i, q) = pair(channel, index);
            let at = (channel * LEN + index) * 4;
            assert_eq!(buffer[at..at + 2], i.to_le_bytes(), "I of channel {channel} sample {index}");
            assert_eq!(buffer[at + 2..at + 4], q.to_le_bytes(), "Q of channel {channel} sample {index}");
        }
    }
}

#[test]
fn n74_s2_write_sc16_touches_only_its_own_cell() {
    let mut buffer = vec![0xEE; CHANNELS * LEN * SC16_BYTES];
    write_sc16(&mut buffer, LEN, 1, 2, 0x1234, 0x5678);
    let at = (LEN + 2) * 4;
    assert_eq!(buffer[at..at + 4], [0x34, 0x12, 0x78, 0x56]);
    assert!(buffer.iter().enumerate().all(|(index, byte)| (at..at + 4).contains(&index) || *byte == 0xEE), "no other byte changed");
}

#[test]
fn n74_s2_read_sc16_inverts_it() {
    let mut buffer = vec![0; CHANNELS * LEN * SC16_BYTES];
    for channel in 0..CHANNELS {
        for index in 0..LEN {
            let (i, q) = pair(channel, index);
            write_sc16(&mut buffer, LEN, channel, index, i, q);
        }
    }
    for channel in 0..CHANNELS {
        for index in 0..LEN {
            assert_eq!(read_sc16(&buffer, LEN, channel, index), pair(channel, index), "channel {channel} sample {index}");
        }
    }
    // Read from bytes laid out by hand: I = 0x0102, Q = 0xFFFE (-2) at channel 1, sample 0.
    let mut by_hand = vec![0u8; CHANNELS * LEN * SC16_BYTES];
    by_hand[LEN * 4..LEN * 4 + 4].copy_from_slice(&[0x02, 0x01, 0xFE, 0xFF]);
    assert_eq!(read_sc16(&by_hand, LEN, 1, 0), (0x0102, -2));
}
