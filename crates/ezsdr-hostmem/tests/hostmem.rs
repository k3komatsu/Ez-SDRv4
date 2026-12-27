use std::sync::Arc;

use ezsdr_hostmem::{CF32_BYTES, HOST_MEMORY, HostPool, dequantize, dequantize_into, interleave, quantize, quantize_into, read_cf32, saturates, write_cf32};
use ezsdr_kernel::contract::DataContractId;
use ezsdr_kernel::id::{ClockDomainId, MemoryDomainId};
use ezsdr_kernel::stream::{BlockHeader, BlockRef, BufferRef, ChannelMask, Direction, SampleBlock};
use ezsdr_kernel::time::TimePoint;

fn header(ticks: i64, len: u32, channels: u16) -> BlockHeader {
    BlockHeader {
        first_sample_time: TimePoint::new(ClockDomainId::local(7), ticks),
        len,
        channels,
        direction: Direction::Rx,
        valid: ChannelMask::full(channels),
        flags: Default::default(),
        lost: None,
        contract: DataContractId::parse("ezsdr.stream.cf32").unwrap(),
    }
}

fn hosted_block(ticks: i64, len: u32, channels: u16, bytes: Arc<[u8]>) -> BlockRef {
    Arc::new(SampleBlock::new_host(header(ticks, len, channels), HOST_MEMORY, bytes, CF32_BYTES as u32).unwrap())
}

#[test]
fn hd_02_a_released_slot_is_reused_and_a_held_one_is_not() {
    assert_eq!(HOST_MEMORY, MemoryDomainId::local(0));
    assert_eq!(CF32_BYTES, 8);

    let mut pool = HostPool::new(32);
    let first = pool.fill(16, |bytes| bytes.fill(1));
    let first_block = hosted_block(0, 2, 1, first);
    assert_eq!(pool.slots(), 1);

    let second = pool.fill(16, |bytes| bytes.fill(2));
    assert_eq!(pool.slots(), 2, "a held block keeps its buffer immutable");
    assert_eq!(&first_block.host_bytes().unwrap()[..16], &[1; 16]);
    drop(first_block);
    drop(second);

    let reused = pool.fill(8, |bytes| bytes.fill(3));
    assert_eq!(pool.slots(), 2, "the unreferenced first slot is reused");
    assert_eq!(&reused[..8], &[3; 8]);

    let unpooled = pool.fill(33, |bytes| bytes.fill(4));
    assert_eq!(unpooled.len(), 33);
    assert_eq!(pool.slots(), 2, "an oversized buffer is not added to the pool");
}

#[test]
fn hd_02_a_short_block_in_a_reused_slot_shows_no_old_bytes() {
    let mut pool = HostPool::new(32);
    let long = hosted_block(0, 4, 1, pool.fill(32, |bytes| bytes.fill(1)));
    drop(long);
    let short = hosted_block(4, 1, 1, pool.fill(8, |bytes| bytes.fill(2)));
    assert_eq!(pool.slots(), 1, "the slot is reused");
    assert_eq!(short.host_bytes(), Some(&[2u8; 8][..]), "SC-8: the block's own bytes, none of the slot's earlier ones");
}

#[test]
fn hd_03_layout_round_trip() {
    let (channels, len) = (3_u16, 3_usize);
    let mut pool = HostPool::new(channels as usize * len * CF32_BYTES);
    let bytes = pool.fill(channels as usize * len * CF32_BYTES, |bytes| {
        for channel in 0..channels as usize {
            for index in 0..len {
                write_cf32(bytes, len, channel, index, channel as f32 * 10.0 + index as f32, -(channel as f32 * 10.0 + index as f32));
            }
        }
    });
    let block = SampleBlock::new_host(header(100, len as u32, channels), HOST_MEMORY, bytes, 8).unwrap();

    for channel in 0..channels as usize {
        for index in 0..len {
            let value = channel as f32 * 10.0 + index as f32;
            assert_eq!(read_cf32(block.host_bytes().unwrap(), len, channel, index), (value, -value));
        }
    }

    let mut expected = Vec::new();
    for index in 1..3 {
        for channel in 0..channels as usize {
            let value = channel as f32 * 10.0 + index as f32;
            expected.extend_from_slice(&value.to_le_bytes());
            expected.extend_from_slice(&(-value).to_le_bytes());
        }
    }
    assert_eq!(interleave(&block, CF32_BYTES, 1, 3), expected);
    assert!(interleave(&block, CF32_BYTES, 3, 2).is_empty());
    assert!(interleave(&block, CF32_BYTES, 0, 4).is_empty());

    let no_host_bytes = SampleBlock::new(header(200, 1, 1), BufferRef { memory_domain: HOST_MEMORY, handle: 0, len_bytes: CF32_BYTES as u64 }, CF32_BYTES as u32).unwrap();
    assert!(interleave(&no_host_bytes, CF32_BYTES, 0, 1).is_empty());
}

/// HD-3: the result is, per sample, each channel's bytes in channel order. The fast paths
/// (one channel: a slice copy; several: a presized buffer) equal that definition, and a
/// buffer short for the last channel is refused whole, never half-copied.
#[test]
fn hd_03_interleave_equals_the_per_sample_definition() {
    let (len, bps) = (7_usize, 4_usize);
    for channels in 1_u16..=3 {
        let bytes: Arc<[u8]> = (0..channels as usize * len * bps).map(|i| (i * 31 + 7) as u8).collect();
        let block = SampleBlock::new_host(header(0, len as u32, channels), HOST_MEMORY, bytes.clone(), bps as u32).unwrap();
        for (from, to) in [(0, len), (0, 1), (2, 5), (6, 7), (3, 3), (0, 0), (len, len)] {
            let mut expected = Vec::new();
            for sample in from..to {
                for channel in 0..channels as usize {
                    let at = (channel * len + sample) * bps;
                    expected.extend_from_slice(&bytes[at..at + bps]);
                }
            }
            assert_eq!(interleave(&block, bps, from, to), expected, "{channels} channels, {from}..{to}");
        }
        assert!(interleave(&block, bps, 0, len + 1).is_empty());
        assert!(interleave(&block, bps, 5, 4).is_empty());
        // Read at twice the width the buffer was built for: with several channels the last one
        // runs past the end, so the whole result is refused, though channel 0 alone could serve it.
        let wide = interleave(&block, 2 * bps, 0, 1);
        assert_eq!(wide.is_empty(), channels > 1);
    }
}

/// A buffer one byte short of the last byte the range reads is refused whole, a range that
/// stops before `len` needs only its own end (HD-3), and a contract whose bounds overflow
/// `usize` is refused, not wrapped into a pass or a panic.
#[test]
fn hd_03_the_bound_is_exact_and_an_overflowing_one_is_refused() {
    // A block holds `channels · len · producer` bytes (SC-8); the consumer asks for `bps` wide samples up to `to`, which ends at byte `((channels - 1) · len + to) · bps`.
    for (channels, len, producer, bps, to, fits) in [(1_u16, 8_u32, 1_u32, 4_usize, 2_usize, true), (1, 7, 1, 4, 2, false), (2, 4, 3, 4, 2, true), (2, 5, 2, 3, 2, false)] {
        let bytes = vec![0u8; channels as usize * len as usize * producer as usize];
        let block = SampleBlock::new_host(header(0, len, channels), HOST_MEMORY, bytes.into(), producer).unwrap();
        let expected = if fits { to * channels as usize * bps } else { 0 };
        assert_eq!(interleave(&block, bps, 0, to).len(), expected, "{channels} channels, {len} samples of {producer} bytes read as {bps}");
    }
    let one = SampleBlock::new_host(header(0, 2, 1), HOST_MEMORY, vec![1u8; 16].into(), 8).unwrap();
    for huge in [1_usize << 63, (1 << 63) + 1] {
        assert!(interleave(&one, huge, 0, 2).is_empty(), "bytes_per_sample {huge}");
        assert!(interleave(&one, huge, 1, 2).is_empty(), "bytes_per_sample {huge}");
    }
}

/// HD-3, and the check `interleave` keeps after the arithmetic guards were dropped:
/// SC-10a sizes the buffer against the **producer's** `bytes_per_sample`, which the
/// block does not store, so a producer that under-declares it yields a block that is
/// well formed and short for the consumer's contract. That must read as an empty
/// result, which `sink-capture` turns into HD-10's "no readable host bytes", and never
/// as a panic.
#[test]
fn hd_03_a_buffer_short_for_the_consumers_contract_reads_empty() {
    let bytes: Arc<[u8]> = vec![0u8; CF32_BYTES].into();
    let short = SampleBlock::new_host(header(0, 1, 2), HOST_MEMORY, bytes, 4).unwrap();
    assert_eq!(short.host_bytes().map(<[u8]>::len), Some(CF32_BYTES));
    assert!(interleave(&short, CF32_BYTES, 0, 1).is_empty());

    // The same block read at the width it was built for is not short.
    let honest: Arc<[u8]> = vec![0u8; 2 * CF32_BYTES].into();
    let whole = SampleBlock::new_host(header(0, 1, 2), HOST_MEMORY, honest, CF32_BYTES as u32).unwrap();
    assert_eq!(interleave(&whole, CF32_BYTES, 0, 1).len(), 2 * CF32_BYTES);
}

#[test]
fn sc16_q_inverts_d_on_every_code() {
    for q in i16::MIN..=i16::MAX {
        assert_eq!(quantize(dequantize(q)), q, "code {q}");
    }
}

#[test]
fn sc16_d_is_the_uhd_formula_bitwise() {
    for q in i16::MIN..=i16::MAX {
        assert_eq!(dequantize(q).to_bits(), (q as f32 * (1.0f64 / 32767.0) as f32).to_bits(), "code {q}");
    }
}

/// An `f32` whose product with 32767 is exactly `n + 0.5` in f32, found among the neighbours of `(n + 0.5) / 32767`.
fn tie_input(n: i32) -> f32 {
    let target = n as f32 + 0.5;
    let base = (target / 32767.0).to_bits() as i64;
    (-8..=8).map(|d| f32::from_bits((base + d) as u32)).find(|x| *x * 32767.0 == target).expect("an exact tie input")
}

#[test]
fn sc16_q_rounds_ties_to_even() {
    // n = 100 (even) rounds down to 100; n = 101 (odd) rounds up to 102; negatives mirror.
    assert_eq!(quantize(tie_input(100)), 100);
    assert_eq!(quantize(tie_input(101)), 102);
    assert_eq!(quantize(-tie_input(100)), -100);
    assert_eq!(quantize(-tie_input(101)), -102);
}

#[test]
fn sc16_q_saturates_and_maps_zero_and_nan() {
    for x in [2.0f32, 1e30, f32::MAX, f32::INFINITY] {
        assert_eq!(quantize(x), 32767, "{x}");
        assert_eq!(quantize(-x), -32768, "-{x}");
    }
    assert_eq!(quantize(-1.0000305), -32768);
    assert_eq!(quantize(1.0), 32767);
    assert_eq!(quantize(-1.0), -32767);
    assert_eq!(quantize(0.5), 16384);
    assert_eq!(quantize(-0.0), 0);
    assert_eq!(quantize(f32::NAN), 0);
}

#[test]
fn sc16_saturates_exactly_where_the_rounded_product_leaves_the_code_range() {
    // numpy float32: 0x3f80007f * 32767 = 32767.496 (rounds to 32767), 0x3f800080 * 32767 = 32767.5 (ties to 32768), 0xbf800180 * 32767 = -32768.5 (ties to -32768),
    // 0xbf800181 * 32767 rounds to -32769; D(-32768) = 0xbf800100.
    for (bits, flag) in [(0x3f80_007f_u32, false), (0x3f80_0080, true), (0xbf80_0180, false), (0xbf80_0181, true), (0x3f80_0000, false), (0xbf80_0000, false), (0xbf80_0100, false), (0, false)] {
        assert_eq!(saturates(f32::from_bits(bits)), flag, "bits {bits:#x}");
    }
    assert!(saturates(f32::MAX) && saturates(-f32::MAX) && saturates(f32::INFINITY));
    assert!(!saturates(f32::NAN), "RM-13 refuses NaN earlier; it is no saturation");
}

#[test]
fn sc16_slice_forms_equal_the_scalar_forms_and_refuse_unequal_lengths() {
    let xs = [0.0f32, -0.0, 0.5, -0.5, 1.0, -1.0, -1.0000305, 2.0, -2.0, 1e30, f32::INFINITY, f32::NEG_INFINITY, f32::NAN, tie_input(100), tie_input(101)];
    let mut qs = [0i16; 15];
    quantize_into(&xs, &mut qs);
    for (x, q) in xs.iter().zip(qs) {
        assert_eq!(q, quantize(*x));
    }
    let codes = [i16::MIN, -1, 0, 1, 16384, i16::MAX];
    let mut fs = [0f32; 6];
    dequantize_into(&codes, &mut fs);
    for (q, f) in codes.iter().zip(fs) {
        assert_eq!(f.to_bits(), dequantize(*q).to_bits());
    }
    assert!(std::panic::catch_unwind(|| quantize_into(&[0.0; 2], &mut [0; 3])).is_err());
    assert!(std::panic::catch_unwind(|| quantize_into(&[0.0; 3], &mut [0; 2])).is_err());
    assert!(std::panic::catch_unwind(|| dequantize_into(&[0; 3], &mut [0.0; 2])).is_err());
    assert!(std::panic::catch_unwind(|| dequantize_into(&[0; 2], &mut [0.0; 3])).is_err());
}
