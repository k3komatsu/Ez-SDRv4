//! Ez-SDR v4 host memory domain and buffer pool (plan/phase2/10-host-data-path.md).
#![forbid(unsafe_code)]
#![warn(missing_docs)]

use std::sync::Arc;

use ezsdr_kernel::id::MemoryDomainId;
use ezsdr_kernel::stream::SampleBlock;

/// The host-accessible memory domain used by Phase 2 Modules (HD-1).
pub const HOST_MEMORY: MemoryDomainId = MemoryDomainId::local(0);

/// Bytes in one `ezsdr.stream.cf32` complex sample (HD-3).
pub const CF32_BYTES: usize = 8;

/// Reuses host byte buffers after every block reference has been released (HD-2).
pub struct HostPool {
    slot_bytes: usize,
    slots: Vec<Arc<[u8]>>,
}

impl HostPool {
    /// Creates a pool whose reusable slots hold `slot_bytes` bytes (HD-2).
    pub fn new(slot_bytes: usize) -> HostPool {
        HostPool { slot_bytes, slots: Vec::new() }
    }

    /// Fills and returns a shared buffer, reusing only an unreferenced slot (HD-2).
    pub fn fill(&mut self, len: usize, write: impl FnOnce(&mut [u8])) -> Arc<[u8]> {
        if len > self.slot_bytes {
            let mut bytes = vec![0; len];
            write(&mut bytes);
            return bytes.into();
        }

        for slot in &mut self.slots {
            if let Some(bytes) = Arc::get_mut(slot) {
                write(&mut bytes[..len]);
                return Arc::clone(slot);
            }
        }

        let mut bytes = vec![0; self.slot_bytes];
        write(&mut bytes[..len]);
        let slot: Arc<[u8]> = bytes.into();
        self.slots.push(Arc::clone(&slot));
        slot
    }

    /// Returns the number of reusable slots allocated so far (HD-2).
    pub fn slots(&self) -> usize {
        self.slots.len()
    }
}

/// Writes one planar `cf32` sample in little-endian real/imaginary order (HD-3).
pub fn write_cf32(buf: &mut [u8], len: usize, channel: usize, index: usize, re: f32, im: f32) {
    let offset = (channel * len + index) * CF32_BYTES;
    buf[offset..offset + 4].copy_from_slice(&re.to_le_bytes());
    buf[offset + 4..offset + CF32_BYTES].copy_from_slice(&im.to_le_bytes());
}

/// Reads one planar `cf32` sample in little-endian real/imaginary order (HD-3).
pub fn read_cf32(buf: &[u8], len: usize, channel: usize, index: usize) -> (f32, f32) {
    let offset = (channel * len + index) * CF32_BYTES;
    let re = f32::from_le_bytes(buf[offset..offset + 4].try_into().expect("four real bytes"));
    let im = f32::from_le_bytes(buf[offset + 4..offset + CF32_BYTES].try_into().expect("four imaginary bytes"));
    (re, im)
}

/// Bytes of one `sc16` sample (I and Q, little-endian `i16` each).
pub const SC16_BYTES: usize = 4;

/// Writes one planar `sc16` sample, I then Q, each a little-endian `i16` (HD-3, SC-4).
pub fn write_sc16(buf: &mut [u8], len: usize, channel: usize, index: usize, i: i16, q: i16) {
    let offset = (channel * len + index) * SC16_BYTES;
    buf[offset..offset + 2].copy_from_slice(&i.to_le_bytes());
    buf[offset + 2..offset + SC16_BYTES].copy_from_slice(&q.to_le_bytes());
}

/// Reads one planar `sc16` sample, I then Q, each a little-endian `i16` (HD-3, SC-4).
pub fn read_sc16(buf: &[u8], len: usize, channel: usize, index: usize) -> (i16, i16) {
    let offset = (channel * len + index) * SC16_BYTES;
    (i16::from_le_bytes(buf[offset..offset + 2].try_into().expect("two I bytes")), i16::from_le_bytes(buf[offset + 2..offset + SC16_BYTES].try_into().expect("two Q bytes")))
}

/// `cf32 -> sc16` component quantizer `Q(x) = clamp(rne(fl32(x * 32767)), -32768, 32767)`; NaN maps to 0 (RM-13 refuses it earlier) (#74, RM-2, RM-13).
pub fn quantize(x: f32) -> i16 {
    rounded(x) as i16
}

/// `rne(fl32(x * 32767))`, before the saturating cast: the one rounding rule of `quantize` and `saturates`.
fn rounded(x: f32) -> f32 {
    (x * 32767.0).round_ties_even()
}

/// True when `Q` saturates `x`: the rounded product is outside `[-32768, 32767]` (MR-36). NaN is not saturated (RM-13 refuses it earlier).
pub fn saturates(x: f32) -> bool {
    let r = rounded(x);
    r > 32767.0 || r < -32768.0
}

/// `sc16 -> cf32` component inverse `D(q) = q * fl32(1/32767)`, UHD's conversion (#74, RM-2, RM-13).
pub fn dequantize(q: i16) -> f32 {
    q as f32 * (1.0f64 / 32767.0) as f32
}

/// `quantize` over a slice; the lengths must be equal (#74, RM-2, RM-13).
pub fn quantize_into(src: &[f32], dst: &mut [i16]) {
    assert_eq!(src.len(), dst.len(), "quantize_into: slice lengths differ");
    for (d, &s) in dst.iter_mut().zip(src) {
        *d = quantize(s);
    }
}

/// `dequantize` over a slice; the lengths must be equal (#74, RM-2, RM-13).
pub fn dequantize_into(src: &[i16], dst: &mut [f32]) {
    assert_eq!(src.len(), dst.len(), "dequantize_into: slice lengths differ");
    for (d, &s) in dst.iter_mut().zip(src) {
        *d = dequantize(s);
    }
}

/// Copies a sample range from planar host bytes into channel-interleaved order (HD-3).
pub fn interleave(block: &SampleBlock, bytes_per_sample: usize, from: usize, to: usize) -> Vec<u8> {
    let header = block.header();
    let Some(bytes) = block.host_bytes() else {
        return Vec::new();
    };
    let len = header.len as usize;
    if from > to || to > len {
        return Vec::new();
    }

    let channels = header.channels as usize;
    if from == to || channels == 0 {
        return Vec::new();
    }
    // A buffer short for *this* contract (SC-10a checks the producer's own `bytes_per_sample`,
    // which is not stored on the block) is refused here, before any copy; an overflowing
    // bound is refused too. Every slice below ends at or before `needed`.
    let needed = (channels - 1).checked_mul(len).and_then(|n| n.checked_add(to)).and_then(|n| n.checked_mul(bytes_per_sample));
    if needed.is_none_or(|needed| bytes.len() < needed) {
        return Vec::new();
    }
    if channels == 1 {
        // One channel: the planar bytes are the interleaved bytes.
        return bytes[from * bytes_per_sample..to * bytes_per_sample].to_vec();
    }
    let mut interleaved = Vec::with_capacity((to - from) * channels * bytes_per_sample);
    for sample in from..to {
        for channel in 0..channels {
            let offset = (channel * len + sample) * bytes_per_sample;
            interleaved.extend_from_slice(&bytes[offset..offset + bytes_per_sample]);
        }
    }
    interleaved
}
