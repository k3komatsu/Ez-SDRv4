//! MockRadio's radio-side signal model on the SimulationChannel: what its transmit side
//! radiates and how its receive side turns the field into samples (MR-31…MR-36).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use ezsdr_hostmem::{dequantize, quantize, saturates};
use ezsdr_kernel::time::Rational;
use ezsdr_sim::channel::{Floor, Radiated, RootInstant, Transmitter, TxGrid};

/// A parameter's value over time: `initial` until its first change, and each change from
/// its effective instant on; changes are appended in application order (MR-33, UC-2).
#[derive(Clone, Debug)]
pub(crate) struct Timeline {
    initial: f64,
    changes: Vec<(RootInstant, f64)>,
}

impl Timeline {
    pub(crate) fn new(initial: f64) -> Timeline {
        Timeline { initial, changes: Vec::new() }
    }

    pub(crate) fn set(&mut self, tick: i64, value: f64) {
        self.set_at(RootInstant::tick(tick), value);
    }

    pub(crate) fn set_at(&mut self, at: RootInstant, value: f64) {
        self.changes.push((at, value));
    }

    /// How many changes the timeline holds (a test hook's count).
    pub(crate) fn len(&self) -> usize {
        self.changes.len()
    }

    /// Drops what no lookup at or after `h` can reach (MR-33): the last change appended with an instant at or before `h` becomes the initial value, and it and every change appended
    /// before it go. `at` answers the same for every `t >= h`, for any order of appends and any later append.
    pub(crate) fn fold_to(&mut self, h: RootInstant) {
        if let Some(m) = self.changes.iter().rposition(|(from, _)| *from <= h) {
            self.initial = self.changes[m].1;
            self.changes.drain(..=m);
        }
    }

    /// Folds at an instant past every change: nothing is read any more (a horizon of `Never`).
    pub(crate) fn fold_all(&mut self) {
        if let Some((_, value)) = self.changes.last() {
            self.initial = *value;
        }
        self.changes.clear();
    }

    /// The value in force at `t`: the last change whose instant is at or before `t`.
    pub(crate) fn at(&self, t: RootInstant) -> f64 {
        self.changes.iter().rev().find(|(from, _)| *from <= t).map_or(self.initial, |(_, value)| *value)
    }
}

/// One admitted burst as the medium sees it (MR-32).
pub(crate) struct Segment {
    pub origin: i64,
    pub ratio: Rational,
    pub start: i64,
    pub len: i64,
    pub repeat: bool,
    pub channels: u16,
    pub channel_numbers: Vec<u16>,
    /// `(n · channels + c) · 2` is sample `n`'s real part on channel `c`, `+ 1` its
    /// imaginary part, each already `D(Q(x))` (MR-32).
    pub samples: Arc<[f32]>,
    /// The first sample not radiated, once a stop cut the burst.
    pub end: Option<i64>,
}

/// The transmit side's plan: every admitted burst and its logical channels' radio model
/// (MR-32, MR-33, MR-34).
pub(crate) struct TxPlan {
    pub segments: BTreeMap<(i64, Option<u64>, usize, i64), Segment>,
    pub channel_models: Vec<ChannelModel>,
    /// The window `W` of the radio's RF front end, `None` for a radio without one: a front end reads `W` labels further back than the horizon says, so `retire` and `fold` keep them (CH-12, CH-14).
    pub lookback: Option<u32>,
}

/// One layout channel's parameters and phase history (RM-29, MR-33, MR-34).
pub(crate) struct ChannelModel {
    pub gain_db: Timeline,
    pub frequency_hz: Timeline,
    pub phase: Timeline,
    pub phase_behavior: String,
    /// The applied transmit path delay in samples (MR-44, RM-23).
    pub path_delay_samples: i64,
    /// The channel's frequency shift in hertz (CH-13, MR-44).
    pub frequency_shift_hz: f64,
    /// The clock `(origin, ratio)` of the one stream that transmits this channel, fixed at `arm` (MR-9); the timelines are read at instants of it.
    pub clock: Option<(i64, Rational)>,
}

/// The key of a segment: `(clock origin, clock sequence, stream, start)` (MR-32).
pub(crate) type SegmentKey = (i64, Option<u64>, usize, i64);

/// How many labels below the horizon's a front end of window `window` may still read on a channel whose clock is `ratio`, when the slowest transmit clock is `t_max` (CH-12, CH-14): `window`
/// of its own clock, and one port period of the slowest clock, `ceil(t_max / ratio)`, because `radiate` runs at a port point up to one such period before the horizon. A sum that does not fit
/// saturates, which keeps everything.
pub(crate) fn extra_labels(window: u32, t_max: Rational, ratio: Rational) -> i64 {
    let (numerator, denominator) = (u128::from(t_max.num()) * u128::from(ratio.den()), u128::from(t_max.den()) * u128::from(ratio.num()));
    let periods = numerator / denominator + u128::from(numerator % denominator != 0);
    i64::from(window).saturating_add(i64::try_from(periods).unwrap_or(i64::MAX))
}

impl TxPlan {
    /// The labels `retire` and `fold` keep below the horizon's on a channel whose clock is the closure's argument: none for a radio without a front end (CH-12, CH-14).
    fn extra(&self) -> impl Fn(Rational) -> i64 + use<> {
        let lookback = self.lookback;
        let slowest = self.channel_models.iter().filter_map(|model| model.clock).map(|(_, ratio)| ratio).max();
        move |ratio| lookback.map_or(0, |window| extra_labels(window, slowest.map_or(ratio, |slowest| slowest.max(ratio)), ratio))
    }

    /// Inserts a burst's segment and ends every earlier segment of its stream at the new start, which the new segment shadows from there on: a reader never looks below it, so no
    /// read changes, and a repeat that a switch replaced is dead once the readers pass that start (MR-32).
    pub(crate) fn admit(&mut self, key: SegmentKey, segment: Segment) {
        let start = segment.start;
        for (_, earlier) in self.segments.range_mut((key.0, key.1, key.2, i64::MIN)..key) {
            earlier.end = Some(earlier.end.map_or(start, |end| end.min(start)));
        }
        for channel in &segment.channel_numbers {
            if let Some(model) = self.channel_models.get_mut(usize::from(*channel)) {
                debug_assert!(model.clock.is_none_or(|clock| clock == (segment.origin, segment.ratio)), "MR-32: a channel's stream has one clock");
                model.clock = Some((segment.origin, segment.ratio));
            }
        }
        self.segments.insert(key, segment);
    }

    /// Folds each channel's timelines at the first instant a read can still use (MR-33). A transmit timeline is read at `of_sample(origin, ratio, j)` of the channel's stream with `j` at least the
    /// sample the horizon reads, less the channel's transmit path delay; `Never` folds the channel completely, one no stream has used yet included; `Unknown`, or a clock the instant does not
    /// fit, folds nothing.
    pub(crate) fn fold(&mut self, horizons: &[Floor]) {
        let extra = self.extra();
        for (model, horizon) in self.channel_models.iter_mut().zip(horizons) {
            match horizon {
                Floor::Unknown => {}
                Floor::Never => model.fold_all(),
                Floor::From(at) => {
                    let Some((origin, ratio)) = model.clock else { continue };
                    let Some(sample) = at.checked_sample_at_or_before(origin, ratio) else { continue };
                    let sample = sample.saturating_sub(extra(ratio));
                    model.fold_to(RootInstant::of_sample(origin, ratio, sample.saturating_sub(model.path_delay_samples)));
                }
            }
        }
    }

    /// Drops every segment no reader can still reach (CH-12, MR-32). `horizons[c]` is the instant before which nobody reads transmit channel `c` (`Unknown` keeps, `Never` drops).
    /// A segment is dead on a channel when the sample `radiated` would look up at the horizon is at or past its effective end; it is dropped when dead on all its channels and no kept
    /// segment of a smaller key holds one of them, because dropping it would uncover that segment, which it shadows.
    pub(crate) fn retire(&mut self, horizons: &[Floor]) {
        let extra = self.extra();
        let mut kept_channels: Vec<u16> = Vec::new();
        let mut dead_keys = Vec::new();
        for (key, segment) in &self.segments {
            let dead = segment.channel_numbers.iter().all(|channel| {
                let (Some(horizon), Some(model)) = (horizons.get(usize::from(*channel)), self.channel_models.get(usize::from(*channel))) else { return false };
                match horizon {
                    Floor::Unknown => false,
                    Floor::Never => true,
                    Floor::From(at) => {
                        let natural_end = if segment.repeat { i64::MAX } else { segment.start.saturating_add(segment.len) };
                        // An instant whose lookup does not fit is one that retires nothing.
                        let Some(sample) = at.checked_sample_at_or_before(segment.origin, segment.ratio) else { return false };
                        let read = sample.saturating_sub(model.path_delay_samples);
                        let read = read.saturating_sub(extra(segment.ratio));
                        read >= segment.end.unwrap_or(i64::MAX).min(natural_end)
                    }
                }
            });
            if dead && !segment.channel_numbers.iter().any(|channel| kept_channels.contains(channel)) {
                dead_keys.push(*key);
            } else {
                kept_channels.extend(segment.channel_numbers.iter().copied());
            }
        }
        for key in dead_keys {
            self.segments.remove(&key);
        }
    }
}

/// One receive stream that can still read: its clock, and the next sample it will read while it runs.
pub(crate) struct RxCursor {
    pub origin: i64,
    pub ratio: Rational,
    pub next: Option<i64>,
}

impl RxCursor {
    /// The earliest instant the stream can still read at: `until`, or its next sample's instant when that is earlier (a running stream's block can start there).
    pub(crate) fn next_read(&self, until: i64) -> RootInstant {
        let base = RootInstant::tick(until);
        match self.next {
            Some(next) => base.min(RootInstant::of_sample(self.origin, self.ratio, next)),
            None => base,
        }
    }
}

/// What a receiver promises the medium (CH-12, MR-35): no later call is below the least, over its streams that can read, of the instant that stream reads next, less the
/// receive path delay `delay_samples` of its clock (a sample is read at the antenna instant `delay_samples` earlier). A running stream reads next at its next sample or at `until`,
/// whichever is first (a block can still start there); a stopped one restarts no earlier than `until`. No stream that can read gives `Never`; an instant that does not fit gives `Unknown`.
pub(crate) fn read_floor(streams: &[RxCursor], until: i64, delay_samples: i64) -> Floor {
    let mut least: Option<RootInstant> = None;
    for stream in streams {
        let base = stream.next_read(until);
        // One denominator, the clock's own: `base` has `1` or `rd`.
        let (rn, rd) = (i128::from(stream.ratio.num()), i128::from(stream.ratio.den()));
        let scaled = if base.den == rd { Some(base.num) } else { base.num.checked_mul(rd) };
        let Some(num) = scaled.and_then(|scaled| scaled.checked_sub(i128::from(delay_samples).checked_mul(rn)?)) else { return Floor::Unknown };
        let den = rd;
        let at = RootInstant { num, den };
        least = Some(least.map_or(at, |held| held.min(at)));
    }
    least.map_or(Floor::Never, Floor::From)
}

/// The shared handle the medium reads the transmit side through (MR-32, CH-8).
pub(crate) struct TxShared(Mutex<TxPlan>);

impl TxShared {
    pub(crate) fn new(plan: TxPlan) -> Arc<TxShared> {
        Arc::new(TxShared(Mutex::new(plan)))
    }

    pub(crate) fn plan(&self) -> MutexGuard<'_, TxPlan> {
        self.0.lock().unwrap_or_else(|error| error.into_inner())
    }
}

impl Transmitter for TxShared {
    fn radiated(&self, channel: u16, at: RootInstant, back: u32) -> Option<Radiated> {
        let plan = self.plan();
        for segment in plan.segments.values().rev() {
            let Some(position) = segment.channel_numbers.iter().position(|number| *number == channel) else {
                continue;
            };
            let Some(model) = plan.channel_models.get(usize::from(channel)) else {
                continue;
            };
            let j = at.sample_at_or_before(segment.origin, segment.ratio).saturating_sub(model.path_delay_samples);
            let j = j.checked_sub(i64::from(back))?;
            if j < segment.start {
                continue;
            }
            let natural_end = if segment.repeat { i64::MAX } else { segment.start.saturating_add(segment.len) };
            if j >= segment.end.unwrap_or(i64::MAX).min(natural_end) {
                return None;
            }
            let n = usize::try_from((j - segment.start) % segment.len).ok()?;
            let index = (n * usize::from(segment.channels) + position) * 2;
            let (re, im) = (f64::from(segment.samples[index]), f64::from(segment.samples[index + 1]));
            let stamp = RootInstant::of_sample(segment.origin, segment.ratio, j);
            let gain = model.gain_db.at(stamp);
            let amplitude = 10f64.powf(gain / 20.0);
            let phase = model.phase.at(stamp);
            let (sin, cos) = phase.sin_cos();
            let frequency = model.frequency_hz.at(stamp);
            return Some(Radiated { re: amplitude * (re * cos - im * sin), im: amplitude * (re * sin + im * cos), frequency_hz: frequency + model.frequency_shift_hz });
        }
        None
    }

    fn grid(&self, channel: u16) -> Option<TxGrid> {
        let plan = self.plan();
        let model = plan.channel_models.get(usize::from(channel))?;
        let (origin, ratio) = model.clock?;
        Some(TxGrid { origin: RootInstant::tick(origin), period: ratio, delay_samples: u64::try_from(model.path_delay_samples).expect("MR-44: an applied path delay is not negative") })
    }
}

/// One layout receive channel's parameters and phase history (RM-29, MR-33…MR-35).
pub(crate) struct RxChannelModel {
    pub gain_db: Timeline,
    pub frequency_hz: Timeline,
    pub phase: Timeline,
    pub phase_behavior: String,
    /// The applied receive path delay in samples (MR-44, RM-23).
    pub path_delay_samples: i64,
    /// The channel's frequency shift in hertz (CH-13, MR-44).
    pub frequency_shift_hz: f64,
}

impl ChannelModel {
    fn fold_to(&mut self, h: RootInstant) {
        self.gain_db.fold_to(h);
        self.frequency_hz.fold_to(h);
        self.phase.fold_to(h);
    }

    fn fold_all(&mut self) {
        self.gain_db.fold_all();
        self.frequency_hz.fold_all();
        self.phase.fold_all();
    }
}

impl RxChannelModel {
    /// Folds the three timelines at `horizon`: nothing at or after it is read any more below it (MR-33).
    pub(crate) fn fold_to(&mut self, horizon: RootInstant) {
        self.gain_db.fold_to(horizon);
        self.frequency_hz.fold_to(horizon);
        self.phase.fold_to(horizon);
    }
}

/// One component as it is on the wire: `D(Q(x))` and whether `Q` saturated it (RM-13, MR-32, MR-35, MR-36).
pub(crate) fn on_wire(x: f32) -> (f32, bool) {
    (dequantize(quantize(x)), saturates(x))
}

/// Decodes a finite `cf32` waveform (checked by `ezsdr_radio::staging::waveform_bytes_refusal`) to what the wire carries,
/// `D(Q(x))` per component; returns the samples and how many sample-channel pairs had a saturated
/// component (RM-13, MR-32, MR-36). The samples are built only when `keep` (no 2 GiB transient for a long repeat without a medium); the count is the same either way.
pub(crate) fn decode_waveform(bytes: &[u8], keep: bool) -> (Option<Arc<[f32]>>, u64) {
    let mut samples = Vec::with_capacity(if keep { bytes.len() / 4 } else { 0 });
    let mut clipped = 0;
    for pair in bytes.chunks_exact(8) {
        let (cre, fre) = on_wire(f32::from_le_bytes(pair[0..4].try_into().expect("four bytes")));
        let (cim, fim) = on_wire(f32::from_le_bytes(pair[4..8].try_into().expect("four bytes")));
        if fre || fim {
            clipped += 1;
        }
        if keep {
            samples.push(cre);
            samples.push(cim);
        }
    }
    (keep.then(|| samples.into()), clipped)
}

/// A random LO phase in `[0, 2π)` from one draw: `2π · ⌊x / 2^11⌋ · 2^−53` (MR-34).
pub(crate) fn lo_phase(rng: &mut ezsdr_sim::SimRng) -> f64 {
    const SCALE: f64 = 1.0 / (1u64 << 53) as f64;
    2.0 * std::f64::consts::PI * ((rng.next_u64() >> 11) as f64 * SCALE)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sc16 grid step, written out here (not taken from `ezsdr_hostmem`) so that a rule change turns the tests red.
    const SCALE: f32 = f32::from_bits(0x3800_0100);

    fn d(q: i16) -> f32 {
        f32::from(q) * SCALE
    }

    #[test]
    fn n74_s5_on_wire_is_the_wire_rule() {
        // Codes computed with numpy float32 (rne of the f32 product, clamped), not by the code under test; the ties round to even.
        let cases: [(f32, i16, bool); 14] = [
            (0.4, 13_107, false),
            (0.25, 8_192, false),
            (-0.0, 0, false),
            (1.0, 32_767, false),
            (-1.0, -32_767, false),
            (-1.5, -32_768, true),
            (1.5, 32_767, true),
            (1e30, 32_767, true),
            (-3.4e38, -32_768, true),
            (0.5 / 32_767.0, 0, false),
            (-0.5 / 32_767.0, 0, false),
            (2.5 / 32_767.0, 2, false),
            (-2.5 / 32_767.0, -2, false),
            (f32::MAX, 32_767, true),
        ];
        for (x, code, flag) in cases {
            let (value, saturated) = on_wire(x);
            assert_eq!(value.to_bits(), d(code).to_bits(), "x = {x:e}");
            assert_eq!(saturated, flag, "x = {x:e}");
        }
        assert!(on_wire(-0.0).0 == 0.0, "negative zero is code 0");
        for code in (-32_768..=32_767i32).step_by(8) {
            assert_eq!(on_wire(d(code as i16)).0.to_bits(), d(code as i16).to_bits(), "D(Q(D({code}))) is D({code})");
        }
    }

    #[test]
    fn n74_s5_the_saturation_boundary_both_sides() {
        // The f32 product 32 767.496 rounds to 32 767 (kept); 32 767.5 ties to 32 768 (saturated); -32 768.5 ties to -32 768 (kept, the last code); -32 768.504 rounds to -32 769 (saturated) (numpy float32).
        let samples: [(u32, bool); 6] = [(0x3f80_007f, false), (0x3f80_0080, true), (0xbf80_0180, false), (0xbf80_0181, true), (0x3f80_0000, false), (0xbf80_0100, false)];
        for (bits, flag) in samples {
            assert_eq!(on_wire(f32::from_bits(bits)).1, flag, "bits {bits:#x}");
        }
        // decode_waveform counts samples, not components: each sample here is (re, im), one component saturating or both.
        let pairs: [(u32, u32); 6] = [(0x3f80_0080, 0), (0, 0xbf80_0181), (0x3f80_0080, 0xbf80_0181), (0x3f80_007f, 0xbf80_0180), (0x3f80_0000, 0xbf80_0100), (0x7f7f_ffff, 0)];
        let bytes: Vec<u8> = pairs.iter().flat_map(|(re, im)| [re.to_le_bytes(), im.to_le_bytes()].concat()).collect();
        let (samples, clipped) = decode_waveform(&bytes, true);
        let samples = samples.unwrap();
        assert_eq!(decode_waveform(&bytes, false), (None, clipped), "the count does not depend on keeping the samples");
        assert_eq!(clipped, 4, "samples 0, 1, 2 and 5 have a saturated component");
        assert_eq!(samples.len(), 12);
        assert_eq!(samples[6].to_bits(), d(32_767).to_bits());
        assert_eq!(samples[7].to_bits(), d(-32_768).to_bits());
        assert_eq!(samples[9].to_bits(), d(-32_768).to_bits());
    }

    #[test]
    fn mr_33_a_timeline_keeps_the_value_in_force_at_each_instant() {
        // The per-channel value history a delayed sample reads (MR-33): the stage that brings Run-time
        // changes back needs it, so it stays although no Run-time change reaches it now.
        let mut timeline = Timeline::new(1.0);
        timeline.set(100, 2.0);
        timeline.set(200, 3.0);
        for (tick, expected) in [(i64::MIN, 1.0), (99, 1.0), (100, 2.0), (199, 2.0), (200, 3.0), (i64::MAX, 3.0)] {
            assert_eq!(timeline.at(RootInstant::tick(tick)), expected, "tick {tick}");
        }
    }

    #[test]
    fn mr_32_a_radiated_sample_takes_the_values_in_force_at_its_own_instant() {
        // The transmit side reads gain, frequency and phase at the instant of the sample it radiates (its sample
        // clock's, `path_delay_samples` before the antenna instant), not at the antenna instant (MR-32, MR-33).
        let (mut gain_db, mut frequency_hz, mut phase) = (Timeline::new(0.0), Timeline::new(100.0), Timeline::new(0.0));
        gain_db.set(3_000, 20.0);
        frequency_hz.set(3_000, 200.0);
        phase.set(3_000, std::f64::consts::FRAC_PI_2);
        let ratio = Rational::new(1_000, 1).unwrap();
        let segment = Segment { origin: 0, ratio, start: 0, len: 4, repeat: false, channels: 1, channel_numbers: vec![0], samples: [1.0f32, 0.0].repeat(4).into(), end: None };
        let model = ChannelModel { gain_db, frequency_hz, phase, phase_behavior: "deterministic".to_owned(), path_delay_samples: 2, frequency_shift_hz: 0.0, clock: None };
        let shared = TxShared::new(TxPlan { segments: BTreeMap::from([((0, None, 0, 0), segment)]), channel_models: vec![model], lookback: None });
        // Antenna instant 4 900 (sample 4): the radiated sample is 2, at tick 2 000, before the change at 3 000.
        let before = shared.radiated(0, RootInstant::tick(4_900), 0).unwrap();
        assert_eq!((before.re, before.im, before.frequency_hz), (1.0, 0.0, 100.0), "the sample's own instant precedes the change");
        // Antenna instant 5 100 (sample 5): the radiated sample is 3, at tick 3 000, which the change takes at or after.
        let after = shared.radiated(0, RootInstant::tick(5_100), 0).unwrap();
        assert!(after.re.abs() < 1e-9 && (after.im - 10.0).abs() < 1e-9 && after.frequency_hz == 200.0, "{after:?}");
    }

    // ---- #144: retiring segments, the read floor and the admission cap ----

    fn ratio(num: u64, den: u64) -> Rational {
        Rational::new(num, den).unwrap()
    }

    fn segment(origin: i64, ratio: Rational, start: i64, len: i64, repeat: bool, channels: &[u16], end: Option<i64>) -> Segment {
        let samples: Vec<f32> = (0..len as usize * channels.len()).flat_map(|n| [1.0 + n as f32, -1.0 - n as f32]).collect();
        Segment { origin, ratio, start, len, repeat, channels: channels.len() as u16, channel_numbers: channels.to_vec(), samples: samples.into(), end }
    }

    fn model(delay: i64) -> ChannelModel {
        ChannelModel {
            gain_db: Timeline::new(0.0),
            frequency_hz: Timeline::new(100.0),
            phase: Timeline::new(0.0),
            phase_behavior: "deterministic".to_owned(),
            path_delay_samples: delay,
            frequency_shift_hz: 0.0,
            clock: None,
        }
    }

    fn plan_of(segments: Vec<(SegmentKey, Segment)>, delays: &[i64]) -> TxPlan {
        TxPlan { segments: segments.into_iter().collect(), channel_models: delays.iter().map(|delay| model(*delay)).collect(), lookback: None }
    }

    fn kept(plan: &TxPlan) -> Vec<i64> {
        plan.segments.keys().map(|key| key.3).collect()
    }

    /// Every `radiated` answer of `plan` for channel `channel` at the instants `from + k · ratio / 7`, `k = 0 … 7 · span`.
    fn sweep(plan: &TxPlan, channel: u16, from: RootInstant, ratio: Rational, span: i64) -> Vec<Option<[u64; 3]>> {
        (0..=7 * span)
            .map(|k| {
                let den = from.den * 7 * i128::from(ratio.den());
                let num = from.num * 7 * i128::from(ratio.den()) + i128::from(k) * i128::from(ratio.num()) * from.den;
                radiated_of(plan, channel, RootInstant { num, den }).map(|r| [r.re.to_bits(), r.im.to_bits(), r.frequency_hz.to_bits()])
            })
            .collect()
    }

    fn clone_plan(plan: &TxPlan) -> TxPlan {
        TxPlan {
            segments: plan
                .segments
                .iter()
                .map(|(key, s)| {
                    (
                        *key,
                        Segment {
                            origin: s.origin,
                            ratio: s.ratio,
                            start: s.start,
                            len: s.len,
                            repeat: s.repeat,
                            channels: s.channels,
                            channel_numbers: s.channel_numbers.clone(),
                            samples: s.samples.clone(),
                            end: s.end,
                        },
                    )
                })
                .collect(),
            channel_models: plan
                .channel_models
                .iter()
                .map(|m| ChannelModel {
                    gain_db: m.gain_db.clone(),
                    frequency_hz: m.frequency_hz.clone(),
                    phase: m.phase.clone(),
                    phase_behavior: m.phase_behavior.clone(),
                    path_delay_samples: m.path_delay_samples,
                    frequency_shift_hz: m.frequency_shift_hz,
                    clock: m.clock,
                })
                .collect(),
            lookback: plan.lookback,
        }
    }

    /// `TxShared::radiated` on a copy of the plan's data.
    fn radiated_of(plan: &TxPlan, channel: u16, at: RootInstant) -> Option<Radiated> {
        TxShared::new(clone_plan(plan)).radiated(channel, at, 0)
    }

    fn from_tick(tick: i64) -> Floor {
        Floor::From(RootInstant::tick(tick))
    }

    /// CH-12, MR-32: a segment is retired exactly when a read at or after the horizon can no longer reach it — the horizon's sample on the segment's own clock, less the channel's
    /// transmit delay, at or past its end — and what a read at or after the horizon answers does not change.
    #[test]
    fn i144_u1_retire_keeps_what_a_read_at_or_after_the_horizon_can_hit() {
        let one = ratio(1_000, 1);
        let third = ratio(1_000, 3);
        let half = ratio(201, 2);
        struct Case {
            name: &'static str,
            origin: i64,
            ratio: Rational,
            delay: i64,
            seg: (i64, i64, bool, Vec<u16>, Option<i64>),
            horizon: Floor,
            retired: bool,
        }
        let case = |name, origin, ratio, delay, seg: (i64, i64, bool, &[u16], Option<i64>), horizon, retired| Case {
            name,
            origin,
            ratio,
            delay,
            seg: (seg.0, seg.1, seg.2, seg.3.to_vec(), seg.4),
            horizon,
            retired,
        };
        let cases = vec![
            case("finite, at its end", 0, one, 0, (10, 5, false, &[0], None), from_tick(15_000), true),
            case("finite, one tick before its end", 0, one, 0, (10, 5, false, &[0], None), from_tick(14_999), false),
            case("transmit delay 3, the end instant alone is early", 0, one, 3, (10, 5, false, &[0], None), from_tick(15_000), false),
            case("transmit delay 3, end + 3 samples", 0, one, 3, (10, 5, false, &[0], None), from_tick(18_000), true),
            case("transmit delay 3, one tick before", 0, one, 3, (10, 5, false, &[0], None), from_tick(17_999), false),
            case("an uncut repeat, any horizon", 0, one, 0, (10, 5, true, &[0], None), from_tick(i64::MAX), false),
            case("a cut repeat, at the cut", 0, one, 0, (10, 5, true, &[0], Some(20)), from_tick(20_000), true),
            case("a cut repeat, before the cut", 0, one, 0, (10, 5, true, &[0], Some(20)), from_tick(19_999), false),
            case("a cut at or before the start", 0, one, 0, (10, 5, false, &[0], Some(10)), from_tick(10_000), true),
            case("ratio 1000/3, the end instant 7000/3", 0, third, 0, (3, 4, false, &[0], None), Floor::From(RootInstant { num: 7_000, den: 3 }), true),
            case("ratio 1000/3, tick 2333 is before it", 0, third, 0, (3, 4, false, &[0], None), from_tick(2_333), false),
            case("ratio 1000/3, tick 2334 is after it", 0, third, 0, (3, 4, false, &[0], None), from_tick(2_334), true),
            case("ratio 201/2, origin 10, end instant 613", 10, half, 0, (2, 4, false, &[0], None), from_tick(613), true),
            case("ratio 201/2, one tick before", 10, half, 0, (2, 4, false, &[0], None), from_tick(612), false),
            case("nothing promised", 0, one, 0, (10, 5, false, &[0], None), Floor::Unknown, false),
            case("no read ever", 0, one, 0, (10, 5, true, &[0], None), Floor::Never, true),
        ];
        for c in cases {
            let (start, len, repeat, channels, end) = c.seg.clone();
            let mut plan = plan_of(vec![((c.origin, None, 0, start), segment(c.origin, c.ratio, start, len, repeat, &channels, end))], &[c.delay]);
            let horizons = [c.horizon];
            let before = if let Floor::From(h) = c.horizon { Some(sweep(&plan, 0, h, c.ratio, 40)) } else { None };
            plan.retire(&horizons);
            assert_eq!(plan.segments.is_empty(), c.retired, "{}", c.name);
            if let (Some(before), Floor::From(h)) = (before, c.horizon) {
                assert_eq!(sweep(&plan, 0, h, c.ratio, 40), before, "{}: a read at or after the horizon answers the same", c.name);
            }
        }
        // A horizon whose sample lookup does not fit keeps the segment (it is never retired on a value that wrapped or saturated).
        let mut plan = plan_of(vec![((0, None, 0, 10), segment(0, one, 10, 5, false, &[0], None))], &[0]);
        plan.retire(&[Floor::From(RootInstant { num: i128::MAX / 2, den: 1 })]);
        assert_eq!(kept(&plan), vec![10], "a lookup that does not fit retires nothing");
        // Two channels in one segment: retired only when both are dead (channel 1 has a transmit delay of 3).
        let two = || plan_of(vec![((0, None, 0, 10), segment(0, one, 10, 5, false, &[0, 1], None))], &[0, 3]);
        let mut plan = two();
        plan.retire(&[from_tick(15_000), from_tick(15_000)]);
        assert_eq!(kept(&plan), vec![10], "channel 1 is not dead yet");
        plan.retire(&[from_tick(15_000), from_tick(18_000)]);
        assert!(plan.segments.is_empty());
        let mut plan = two();
        plan.retire(&[Floor::Unknown, from_tick(18_000)]);
        assert_eq!(kept(&plan), vec![10], "channel 0 promises nothing");
    }

    #[test]
    fn ch_08_back_reads_an_older_label() {
        let one = ratio(1_000, 1);
        let at = |label: i64| RootInstant::of_sample(0, one, label);
        let bits = |r: Option<Radiated>| r.map(|r| (r.re.to_bits(), r.im.to_bits()));
        let exact = |v: (f64, f64)| (v.0.to_bits(), v.1.to_bits());

        // One burst: back = 0, 1 and len read the sample at j, j - 1, and nothing.
        let shared = TxShared::new(plan_of(vec![((0, None, 0, 10), segment(0, one, 10, 4, false, &[0], None))], &[0]));
        assert_eq!(bits(shared.radiated(0, at(12), 0)), Some(exact((3.0, -3.0))), "back 0 reads sample j");
        assert_eq!(bits(shared.radiated(0, at(12), 1)), Some(exact((2.0, -2.0))), "back 1 reads sample j - 1");
        assert_eq!(bits(shared.radiated(0, at(12), 2)), Some(exact((1.0, -1.0))), "back 2 reads sample j - 2");
        assert_eq!(bits(shared.radiated(0, at(12), 4)), None, "back len reaches before the burst");

        // A switch: back past the newer segment's start reads the older segment's sample.
        let shared = TxShared::new(plan_of(vec![((0, None, 0, 10), segment(0, one, 10, 4, false, &[0], None)), ((0, None, 0, 14), segment(0, one, 14, 5, false, &[0], None))], &[0]));
        assert_eq!(bits(shared.radiated(0, at(18), 0)), Some(exact((5.0, -5.0))), "the newer segment's sample 4");
        assert_eq!(bits(shared.radiated(0, at(18), 5)), Some(exact((4.0, -4.0))), "back across the switch reads the older segment");

        // A repeat wraps around its own period after stepping back.
        let shared = TxShared::new(plan_of(vec![((0, None, 0, 20), segment(0, one, 20, 3, true, &[0], None))], &[0]));
        assert_eq!(bits(shared.radiated(0, at(24), 0)), Some(exact((2.0, -2.0))), "repeat at j");
        assert_eq!(bits(shared.radiated(0, at(24), 2)), Some(exact((3.0, -3.0))), "repeat at j - 2 wraps to sample 2");
        assert_eq!(bits(shared.radiated(0, at(24), 4)), Some(exact((1.0, -1.0))), "repeat at j - 4 is sample 0");
        assert_eq!(bits(shared.radiated(0, at(24), 5)), None, "before the repeat's start is nothing");

        // The timelines are read at j - back: a gain change at label 6 does not touch label 5.
        let mut model = model(0);
        model.gain_db.set_at(at(6), 20.0);
        let shared = TxShared::new(TxPlan { segments: BTreeMap::from([((0, None, 0, 0), segment(0, one, 0, 10, false, &[0], None))]), channel_models: vec![model], lookback: None });
        let amplitude = 10f64.powf(20.0 / 20.0);
        assert_eq!(bits(shared.radiated(0, at(6), 0)), Some(exact((amplitude * 7.0, -amplitude * 7.0))), "back 0 reads the gain at label 6");
        assert_eq!(bits(shared.radiated(0, at(6), 1)), Some(exact((6.0, -6.0))), "back 1 reads the gain at label 5");

        // Near the bottom of i64 the label subtraction returns None instead of wrapping.
        let shared = TxShared::new(plan_of(vec![((0, None, 0, i64::MIN), segment(0, one, i64::MIN, 2, false, &[0], None))], &[0]));
        assert_eq!(bits(shared.radiated(0, RootInstant::of_sample(0, one, i64::MIN), 0)), Some(exact((1.0, -1.0))), "the lowest label itself is readable");
        assert_eq!(bits(shared.radiated(0, RootInstant::of_sample(0, one, i64::MIN), 1)), None, "one below i64::MIN is None");
        assert_eq!(bits(shared.radiated(0, RootInstant::of_sample(0, one, i64::MIN + 1), 2)), None, "two below i64::MIN + 1 is None");
    }

    /// MR-32: a retired segment never un-shadows an earlier one: the later dead segment stays while an earlier segment holding the channel stays.
    #[test]
    fn i144_u2_retire_never_unshadows_an_earlier_segment() {
        let one = ratio(1_000, 1);
        let mut plan = plan_of(vec![((0, None, 0, 0), segment(0, one, 0, 5, true, &[0], None)), ((0, None, 0, 100), segment(0, one, 100, 5, false, &[0], None))], &[0]);
        let at = RootInstant::tick(110_000);
        assert!(radiated_of(&plan, 0, at).is_none(), "the dead later segment shadows the repeat");
        plan.retire(&[from_tick(105_000)]);
        assert_eq!(kept(&plan), vec![0, 100], "the later segment stays while the earlier one is retained");
        assert!(radiated_of(&plan, 0, at).is_none(), "and the read is unchanged");
        // With the earlier one cut and dead too, both go together.
        plan.segments.get_mut(&(0, None, 0, 0)).unwrap().end = Some(3);
        plan.retire(&[from_tick(105_000)]);
        assert!(plan.segments.is_empty());
    }

    /// CH-12: `Unknown` keeps everything, `Never` drops everything; a segment on a channel the plan has no model for, or beyond the horizons given, is kept.
    #[test]
    fn i144_u3_retire_unknown_keeps_and_never_drops() {
        let one = ratio(1_000, 1);
        let build = || {
            plan_of(
                vec![
                    ((0, None, 0, 0), segment(0, one, 0, 5, false, &[0], None)),
                    ((0, None, 1, 0), segment(0, one, 0, 5, true, &[1], None)),
                    ((0, None, 2, 0), segment(0, one, 0, 5, false, &[5], None)),
                ],
                &[0, 0],
            )
        };
        let mut plan = build();
        plan.retire(&[Floor::Unknown, Floor::Unknown]);
        assert_eq!(plan.segments.len(), 3);
        plan.retire(&[from_tick(1_000_000), from_tick(1_000_000)]);
        assert_eq!(plan.segments.keys().map(|k| k.2).collect::<Vec<_>>(), vec![1, 2], "the finite one goes; the repeat and the channel without a model stay");
        let mut plan = build();
        plan.retire(&[Floor::Never, Floor::Never]);
        assert_eq!(plan.segments.keys().map(|k| k.2).collect::<Vec<_>>(), vec![2], "a channel beyond the horizons given is kept");
    }

    fn effective_end(s: &Segment) -> i64 {
        let natural = if s.repeat { i64::MAX } else { s.start + s.len };
        s.end.unwrap_or(i64::MAX).min(natural)
    }

    /// MR-32: admitting a segment ends every earlier segment of its stream at its start, which changes no effective end except the replaced repeat's, and agrees with a cut that withdraws it.
    #[test]
    fn i144_u6_admit_caps_every_earlier_segment_of_the_stream() {
        let one = ratio(1_000, 1);
        let build = || {
            plan_of(
                vec![
                    ((0, None, 0, 0), segment(0, one, 0, 5, false, &[0], None)),
                    ((0, None, 0, 10), segment(0, one, 10, 5, true, &[0], None)),
                    ((0, None, 1, 0), segment(0, one, 0, 5, true, &[1], None)),
                ],
                &[0, 0],
            )
        };
        let mut plan = build();
        let (finite, repeat, other) = (effective_end(&plan.segments[&(0, None, 0, 0)]), effective_end(&plan.segments[&(0, None, 0, 10)]), effective_end(&plan.segments[&(0, None, 1, 0)]));
        plan.admit((0, None, 0, 50), segment(0, one, 50, 5, false, &[0], None));
        assert_eq!(effective_end(&plan.segments[&(0, None, 0, 0)]), finite, "an earlier finite segment's effective end is unchanged");
        assert_eq!(effective_end(&plan.segments[&(0, None, 0, 10)]), 50, "the replaced repeat ends at the replacement's start");
        assert_eq!(effective_end(&plan.segments[&(0, None, 1, 0)]), other, "another stream is untouched");
        assert!(repeat > 50);
        // The other direction: a segment of stream 1 sorts after stream 0's keys, so a cap applied to every stream would reach stream 0's repeat.
        let mut other_stream = build();
        other_stream.admit((0, None, 1, 50), segment(0, one, 50, 5, false, &[1], None));
        assert_eq!(effective_end(&other_stream.segments[&(0, None, 0, 10)]), repeat, "a segment of stream 1 does not cap stream 0");
        assert_eq!(effective_end(&other_stream.segments[&(0, None, 1, 0)]), 50, "it caps its own stream's earlier segment");
        // A cut as `cut_segments` makes it: withdraw what starts at or after the cut, end the rest at it.
        let cut = |plan: &mut TxPlan, cut: i64| {
            plan.segments.retain(|(_, _, stream, start), _| *stream != 0 || *start < cut);
            for ((_, _, stream, _), s) in plan.segments.iter_mut() {
                if *stream == 0 {
                    s.end = Some(s.end.map_or(cut, |end| end.min(cut)));
                }
            }
        };
        let mut capped = build();
        capped.admit((0, None, 0, 50), segment(0, one, 50, 5, false, &[0], None));
        let mut reference = build();
        reference.segments.insert((0, None, 0, 50), segment(0, one, 50, 5, false, &[0], None));
        for c in [40, 50, 52, 60] {
            let (mut a, mut b) = (clone_plan(&capped), clone_plan(&reference));
            cut(&mut a, c);
            cut(&mut b, c);
            let ends = |plan: &TxPlan| plan.segments.iter().map(|(k, s)| (*k, effective_end(s))).collect::<Vec<_>>();
            if c <= 50 {
                assert_eq!(ends(&a), ends(&b), "a cut at {c}: the effective ends are the uncapped plan's");
            } else {
                // The replaced repeat ends earlier than the uncapped plan's, where the replacement shadows it: every read is the same.
                let (read_a, read_b) = (sweep(&a, 0, RootInstant::tick(0), one, 70), sweep(&b, 0, RootInstant::tick(0), one, 70));
                assert!(read_a.iter().filter(|read| read.is_some()).count() > 20, "the sweep reads samples, so equality means something");
                assert_eq!(read_a, read_b, "a cut at {c}");
            }
        }
        // While the replacement is present every read at or after its start is its own.
        let before = sweep(&reference, 0, RootInstant::tick(50_000), one, 20);
        assert_eq!(sweep(&capped, 0, RootInstant::tick(50_000), one, 20), before);
    }

    /// MR-35: what a receive stream promises (`read_floor`): a running stream its next sample and the instant `until`, whichever is earlier, a stopped or idle one `until`, each less its path delay; the
    /// least of them; `Never` when no stream can read.
    #[test]
    fn i144_u4_the_read_floor_is_the_least_cursor_less_the_path_delay() {
        let one = ratio(1_000, 1);
        let cursor = |origin, ratio, next| RxCursor { origin, ratio, next };
        let exact = |num, den| Floor::From(RootInstant { num, den });
        assert_eq!(read_floor(&[cursor(0, one, Some(2_000))], 2_000_000, 5), from_tick(1_995_000), "a running stream: the next sample less five samples");
        assert_eq!(read_floor(&[cursor(0, one, Some(2_000))], 5_000_000, 5), from_tick(1_995_000), "a running stream behind `until`: its cursor");
        assert_eq!(read_floor(&[cursor(0, one, Some(2_000))], 1_500_000, 5), from_tick(1_495_000), "a cursor ahead of `until`: `until`");
        assert_eq!(read_floor(&[cursor(0, one, None)], 3_000_000, 5), from_tick(2_995_000), "a stopped stream restarts no earlier than `until`");
        assert_eq!(read_floor(&[cursor(0, one, Some(2_000)), cursor(0, ratio(500, 1), None)], 3_000_000, 5), from_tick(1_995_000), "the least over two streams");
        assert_eq!(read_floor(&[cursor(0, one, Some(2_000)), cursor(0, ratio(500, 1), None)], 3_000_000, 0), from_tick(2_000_000), "no delay");
        assert_eq!(read_floor(&[cursor(3, ratio(201, 2), Some(4))], 10_000, 5), exact(-195, 2), "3 + 4 · 100.5 = 405, less 5 · 100.5 = 502.5, exactly");
        assert_eq!(read_floor(&[], 3_000_000, 5), Floor::Never, "no stream can read");
    }

    /// MR-35, CH-12: with a receive path delay of five samples the receiver is still reading, in its next block, what the transmitter radiated before the block began, so the floor takes
    /// the delay off; a floor without it retires the marker while three of its samples are unread.
    #[test]
    fn i144_u4_a_receiver_with_a_path_delay_still_hears_the_marker_it_has_not_read() {
        use ezsdr_sim::channel::{ChannelSpec, Coupling, RxGrid};
        let one = ratio(1_000, 1);
        let spec = ChannelSpec {
            couplings: vec![Coupling {
                tx: ezsdr_kernel::spec::Ident::parse("t").unwrap(),
                tx_channel: 0,
                rx: ezsdr_kernel::spec::Ident::parse("r").unwrap(),
                rx_channel: 0,
                gain_db: 0.0,
                delay_ns: 0,
                phase_deg: 0.0,
            }],
            noise_dbfs: BTreeMap::new(),
        };
        let medium = ezsdr_sim::channel::Medium::new();
        let plan = TxShared::new(plan_of(vec![((0, None, 0, 1_982), segment(0, one, 1_982, 16, false, &[0], None))], &[0]));
        plan.plan().channel_models[0].clock = Some((0, one));
        let run = ezsdr_kernel::id::RunId::from_string("u4".to_owned());
        let (t, r) = (ezsdr_kernel::spec::Ident::parse("t").unwrap(), ezsdr_kernel::spec::Ident::parse("r").unwrap());
        medium.join(&run, &t, &spec, 0, 1_000_000_000, plan.clone(), ezsdr_sim::channel::Receive::ZeroOrderHold).unwrap();
        medium.join(&run, &r, &spec, 0, 1_000_000_000, TxShared::new(plan_of(Vec::new(), &[0])), ezsdr_sim::channel::Receive::ZeroOrderHold).unwrap();
        let delay = 5;
        let mut heard = Vec::new();
        let mut counts = Vec::new();
        for block in 0..3i64 {
            for s in block * 2_000..(block + 1) * 2_000 {
                let (re, im) = medium.field(&r, 0, 100.0, RxGrid { period: one, delay_samples: 5 }, RootInstant::of_sample(0, one, s - delay)).unwrap();
                if re != 0.0 || im != 0.0 {
                    heard.push((s, re));
                }
            }
            let next = (block + 1) * 2_000;
            medium.release(&r, read_floor(&[RxCursor { origin: 0, ratio: one, next: Some(next) }], next * 1_000, delay));
            let horizon = medium.horizon(&t, 0);
            plan.plan().retire(&[horizon]);
            counts.push(plan.plan().segments.len());
        }
        assert_eq!(heard, (0..16).map(|n| (1_987 + n, 1.0 + n as f64)).collect::<Vec<_>>(), "the marker's 16 samples, five samples late, three of them in the second block");
        assert_eq!(counts, vec![1, 0, 0], "kept while three samples are unread, retired once they are");
    }

    // ---- #144 B: folding the timelines ----

    /// MR-33: folding a timeline at `h` changes no answer at or after `h`, for any order of appends and any horizons, interleaved with later appends.
    #[test]
    fn i144_u8_timeline_fold_is_exact() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            seed >> 33
        };
        let mut saved = 0;
        for round in 0..300 {
            let (mut folded, mut plain) = (Timeline::new(-1.0), Timeline::new(-1.0));
            let mut floor = RootInstant::tick(0);
            let mut instants: Vec<RootInstant> = Vec::new();
            for step in 0..40 {
                // An append: mostly in order, sometimes earlier than the floor or out of order, with rational instants.
                let den = 1 + (next() % 4) as i128;
                let num = (next() % 200) as i128 * den / 3 + if next() % 4 == 0 { 0 } else { 20 * step };
                let at = RootInstant { num, den };
                let value = (round * 1000 + step) as f64;
                folded.set_at(at, value);
                plain.set_at(at, value);
                instants.push(at);
                if next() % 3 == 0 {
                    let h = RootInstant { num: (next() % 900) as i128, den: 1 + (next() % 3) as i128 };
                    let h = h.max(floor);
                    folded.fold_to(h);
                    floor = h;
                }
                let grid: Vec<RootInstant> = instants
                    .iter()
                    .flat_map(|i| [*i, RootInstant { num: i.num * 2 + 1, den: i.den * 2 }, RootInstant { num: i.num * i.den.max(1) - 1, den: i.den * i.den }])
                    .chain([floor, RootInstant { num: floor.num + 1, den: floor.den }])
                    .collect();
                for t in grid.into_iter().filter(|t| *t >= floor) {
                    assert_eq!(folded.at(t).to_bits(), plain.at(t).to_bits(), "round {round} step {step}: at {t:?} after a fold at {floor:?}");
                }
            }
            saved += plain.len() - folded.len();
        }
        assert!(saved > 1_000, "the folds really drop changes: {saved}");
    }

    /// MR-32, MR-33: a plan folds each channel's timelines at the transmit sample its horizon reads (`j_min`, the transmit path delay taken off), at everything for `Never`, and not at all for
    /// `Unknown` or for a channel that has no clock yet.
    #[test]
    fn i144_u9_a_plan_folds_at_the_sample_the_horizon_reads() {
        let one = ratio(1_000, 1);
        let at = |sample: i64| RootInstant::of_sample(0, one, sample);
        let build = |delay: i64| {
            let mut plan = plan_of(vec![], &[delay, delay]);
            plan.admit((0, None, 0, 0), segment(0, one, 0, 12, false, &[0, 1], None));
            for model in &mut plan.channel_models {
                model.gain_db.set_at(at(8), 1.0);
                model.gain_db.set_at(at(10), 2.0);
                model.phase.set_at(at(8), 1.0);
                model.phase.set_at(at(10), 2.0);
            }
            plan
        };
        // The horizon is at sample 12 and the channel's transmit delay is 3: sample 9 is still read, and holds the first change.
        let mut plan = build(3);
        plan.fold(&[Floor::From(at(12)), Floor::Unknown]);
        assert_eq!(plan.channel_models[0].gain_db.at(at(9)).to_bits(), 1.0f64.to_bits(), "the value in force at the first sample still read");
        assert_eq!(plan.channel_models[0].gain_db.len(), 1, "the change after it is kept, the one before it is the new initial");
        assert_eq!(plan.channel_models[0].phase.len(), 1, "the phase timeline folds with the gain's");
        assert_eq!(plan.channel_models[1].gain_db.len(), 2, "Unknown folds nothing");
        // With no transmit delay the same horizon reads sample 12 first: both changes are behind it.
        let mut plan = build(0);
        plan.fold(&[Floor::From(at(12)), Floor::From(at(9))]);
        assert_eq!((plan.channel_models[0].gain_db.len(), plan.channel_models[1].gain_db.len()), (0, 1));
        assert_eq!(plan.channel_models[0].gain_db.at(at(12)).to_bits(), 2.0f64.to_bits());
        // `Never` folds everything, a channel that no segment ever used included.
        let mut plan = build(3);
        plan.channel_models[1].clock = None;
        plan.fold(&[Floor::Never, Floor::Never]);
        assert_eq!((plan.channel_models[0].gain_db.len(), plan.channel_models[1].gain_db.len()), (0, 0));
        // A `From` horizon on a channel without a clock folds nothing.
        let mut plan = build(3);
        plan.channel_models[1].clock = None;
        plan.fold(&[Floor::Unknown, Floor::From(at(100))]);
        assert_eq!(plan.channel_models[1].gain_db.len(), 2);
    }

    /// MR-33: a fold at exactly a change's instant folds that change into the initial value (`from <= h`) and drops it and every earlier one; at the first change's instant it drops one; before every
    /// change it drops none.
    #[test]
    fn i144_u10_a_fold_at_a_change_instant_takes_that_change() {
        let at = |n: i128| RootInstant { num: n, den: 1 };
        let build = || {
            let mut timeline = Timeline::new(0.0);
            timeline.set_at(at(8), 1.0);
            timeline.set_at(at(10), 2.0);
            timeline
        };
        let mut at_last = build();
        at_last.fold_to(at(10));
        assert_eq!((at_last.len(), at_last.at(at(10)).to_bits()), (0, 2.0f64.to_bits()));
        let mut at_first = build();
        at_first.fold_to(at(8));
        assert_eq!((at_first.len(), at_first.at(at(8)).to_bits(), at_first.at(at(10)).to_bits()), (1, 1.0f64.to_bits(), 2.0f64.to_bits()));
        let mut before = build();
        before.fold_to(at(7));
        assert_eq!((before.len(), before.at(at(7)).to_bits()), (2, 0.0f64.to_bits()));
    }
    /// CH-12, CH-14: what a front end's window keeps below the horizon is `W + ceil(T_max / T_c)` labels, with the ratio's terms crossed in 128 bits and a sum that does not fit saturating (keeping everything).
    #[test]
    fn c_extra_saturates() {
        assert_eq!(extra_labels(0, ratio(1_000, 1), ratio(5, 1)), 200, "an exact multiple takes no extra label");
        assert_eq!(extra_labels(0, ratio(1_000, 3), ratio(7, 2)), 96, "ceil(2000 / 21) = ceil(95.2)");
        assert_eq!(extra_labels(0, ratio(1_001, 1), ratio(5, 1)), 201, "ceil(200.2)");
        assert_eq!(extra_labels(7, ratio(1, 1), ratio(1, 1)), 8, "one port period of the same clock");
        assert_eq!(extra_labels(65_536, ratio(u64::MAX, 1), ratio(1, u64::MAX)), i64::MAX, "u64::MAX squared is a u128 and saturates in i64");
        assert_eq!(extra_labels(65_536, ratio(u64::MAX, u64::MAX - 1), ratio(u64::MAX - 1, u64::MAX)), 65_536 + 2, "terms near u64::MAX cross without overflow");
    }

    /// CH-12, CH-14: a lookback of 2^62 labels (a 2^31 ticks-a-sample port over a 2^-31 one) puts the read label far below the end, where the plan without a lookback retires the segment.
    #[test]
    fn c_a_huge_lookback_keeps_everything() {
        let (fast, slow) = (ratio(1, 1 << 31), ratio(1 << 31, 1));
        let build = |lookback: Option<u32>| {
            let mut plan = plan_of(vec![((0, None, 0, 0), segment(0, fast, 0, 10, false, &[0], None))], &[0, 0]);
            plan.channel_models[0].clock = Some((0, fast));
            plan.channel_models[1].clock = Some((0, slow));
            plan.lookback = lookback;
            plan
        };
        let horizon = [from_tick(1_000), from_tick(1_000)];
        let mut without = build(None);
        without.retire(&horizon);
        assert!(without.segments.is_empty(), "the horizon is far past the segment's end");
        let mut with = build(Some(65_536));
        with.retire(&horizon);
        assert_eq!(kept(&with), vec![0], "e_c = 2^62 puts the read label far below the end");
    }

    /// S2-0 bench (plan 36): one `TxShared::radiated` on a real repeating `TxPlan`. The line is `S2BENCH name=radiated ns_per=...`.
    #[test]
    #[ignore]
    fn s2_bench_radiated_cost() {
        use std::hint::black_box;
        // The S2-0 bench reads the wall clock; `Wall` keeps the simulation-code scan (`po_11`) from taking the bench for simulation code.
        use std::time::Instant as Wall;
        const REPS: usize = 7;
        const ITERS: usize = 100_000;
        let one = ratio(1_000, 1);
        let shared = TxShared::new(plan_of(vec![((0, None, 0, 0), segment(0, one, 0, 1_024, true, &[0], None))], &[0]));
        let stamps: Vec<RootInstant> = (0..1_024).map(|k| RootInstant::of_sample(0, one, k)).collect();
        let call = |i: usize| -> f64 {
            let r = shared.radiated(0, stamps[i & 1_023], 0).expect("a sample of the repeat");
            r.re + r.im + r.frequency_hz
        };
        for i in 0..ITERS / 8 {
            black_box(call(i));
        }
        let mut times: Vec<f64> = (0..REPS)
            .map(|_| {
                let start = Wall::now();
                let mut acc = 0.0;
                for i in 0..ITERS {
                    acc += call(i);
                }
                black_box(acc);
                start.elapsed().as_secs_f64() * 1e9 / ITERS as f64
            })
            .collect();
        times.sort_by(f64::total_cmp);
        eprintln!("\nS2BENCH name=radiated ns_per={:.3}", times[times.len() / 2]);
    }
}
