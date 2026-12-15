//! The sc16 grid for the test suites (#74 S3a): the values a sample can take after the UHD Module's `Q`/`D` pair, and a checker that
//! reads a capture for them. The scale is written out here, not taken from `ezsdr_hostmem`, so a change of the rule turns this file's
//! tests red (the unit tests below pin it against hostmem once).

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::sync::Arc;

use ezsdr_kernel::manifest::{ArtifactRef, Manifest};
use ezsdr_kernel::run::{StopCause, Termination};
use ezsdr_kernel::stream::ContinuityMap;
use ezsdr_radio_uhd::Device;
use serde_json::{Value as Json, json};

use super::tone::Verdict;
use super::{Run, TempDir, after, bench_hz, bench_profile, capture_of, captured, events_of, kind, ms, read_capture, receive_spec, require_stream_timing, spec_run};

/// The grid's step, `fl32(1/32767)`.
pub const SCALE: f32 = f32::from_bits(0x3800_0100);

/// The cf32 value of the sc16 code `q`: `q * SCALE`, exact in `f32`.
pub const fn g(q: i16) -> f32 {
    q as f32 * SCALE
}

/// The nearest grid value of `x` (`D(Q(x))`, ties to even, clamped): what the UHD Module sends for `x`, as a cf32 sample.
pub fn on_grid(x: f32) -> f32 {
    g((x * 32767.0).round_ties_even() as i16)
}

/// `on_grid` over a waveform's components.
pub fn snap(samples: &[(f32, f32)]) -> Vec<(f32, f32)> {
    samples.iter().map(|&(re, im)| (on_grid(re), on_grid(im))).collect()
}

/// What `grid_report` found in a capture.
#[derive(Debug, PartialEq)]
pub struct GridReport {
    /// Components read (two per sample).
    pub n: usize,
    /// Components that are not `g(q)` for any code `q`.
    pub off_grid: usize,
    /// The index of the first such component, counting `re` before `im` per sample.
    pub first_off: Option<usize>,
    /// The largest absolute component.
    pub max_abs: f32,
    /// Components that are not zero.
    pub nonzero: usize,
}

/// A component is on the grid when it is the value of its own nearest code: `x == g(round_ties_even(x * 32767))`, the code taken
/// clamped to the `i16` range (a NaN is off the grid).
fn on_the_grid(x: f32) -> bool {
    x.is_finite() && x.to_bits() == on_grid(x).to_bits()
}

pub fn grid_report(samples: &[(f32, f32)]) -> GridReport {
    let mut report = GridReport { n: 0, off_grid: 0, first_off: None, max_abs: 0.0, nonzero: 0 };
    for &(re, im) in samples {
        for x in [re, im] {
            if !on_the_grid(x) {
                report.off_grid += 1;
                report.first_off.get_or_insert(report.n);
            }
            report.max_abs = report.max_abs.max(x.abs());
            report.nonzero += usize::from(x != 0.0);
            report.n += 1;
        }
    }
    report
}

/// The largest component a capture of codes can hold: `D(-32768)` is `-1.0000305`, and a sample beyond `1.0000306` is not a code's value.
pub const MAX_ABS: f32 = 1.000_030_6;

/// Fails (panics) when a component of `samples` is off the grid: a received capture is `D` of codes, so one off it means the host and the wire disagree on the format.
pub fn assert_on_grid(samples: &[(f32, f32)], what: &str) {
    let report = grid_report(samples);
    assert!(report.off_grid == 0, "{what}: {} of {} components are off the sc16 grid, the first at component {:?}", report.off_grid, report.n, report.first_off);
}

/// Which gaps a D8 cell accepts. D8 (owner, 2026-12-07): at 200 MS/s the tests' capture path drops blocks on the way to the sink, the build before #74 as much as #74's
/// (bench/2026-12-07-n74-8b), so a 200 MS/s cell accepts link drops and judges the samples that arrived; every other cell accepts no gap.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Drops {
    None,
    LinkDrops,
}

/// D8's choice by rate: link drops accepted at 200 MS/s only.
pub fn drops_at(rate: f64) -> Drops {
    if rate >= 200e6 { Drops::LinkDrops } else { Drops::None }
}

/// A capture's one map against `drops`, given the blocks the Run's links dropped (`link_drops`, the Manifest's `links`). With `Drops::None` it starts at receive sample 0 and has no gap. With
/// `Drops::LinkDrops` every gap is a link drop that names the blocks the link dropped in it (the sink's builder calls any unflagged jump a `LinkDrop`, SC-20b; only a real drop carries
/// `link_dropped > 0`), and it starts at sample 0, or later when a link dropped something (a capture starts at the first sample its link delivered, HD-9, so blocks dropped before it leave no gap,
/// only a later start). Returns the gaps, the samples they span and the first sample.
pub fn check_gaps(maps: &[ContinuityMap], drops: Drops, link_drops: u64) -> Result<(usize, u64, i64), String> {
    let [map] = maps else { return Err(format!("{} continuity maps, not one", maps.len())) };
    let first = map.first.ticks_in(map.domain).map_err(|e| format!("the capture's first sample is not in its own domain: {e:?}"))?;
    if first < 0 || (first != 0 && (drops == Drops::None || link_drops == 0)) {
        return Err(format!("the capture starts at receive sample {first} with {link_drops} block(s) dropped by the Run's links, not at the requested index (receive sample 0)"));
    }
    let not_a_drop = |gap: &&ezsdr_kernel::stream::Gap| gap.cause != ezsdr_kernel::stream::GapCause::LinkDrop {} || gap.link_dropped == 0;
    match drops {
        Drops::None if !map.gaps.is_empty() => Err(format!("{} gap(s) where none is accepted: {:?}", map.gaps.len(), map.gaps)),
        Drops::LinkDrops if map.gaps.iter().any(|gap| not_a_drop(&gap)) => Err(format!("a gap that is not a link drop: {:?}", map.gaps.iter().find(not_a_drop))),
        _ => Ok((map.gaps.len(), map.gaps.iter().map(|gap| gap.len).sum(), first)),
    }
}

/// The blocks the Run's links dropped, from the Manifest (a link cleanup never read counts 0).
pub fn link_drops(manifest: &Manifest) -> u64 {
    manifest.links.iter().filter_map(|link| link.drops).sum()
}

/// The receive-sample runs `[start, end)` a one-channel map holds: `[first, end)` less its gaps, in order. A capture's samples are these runs back to back.
pub fn held_runs(map: &ContinuityMap) -> Vec<(i64, i64)> {
    let tick = |at: ezsdr_kernel::time::TimePoint| at.ticks_in(map.domain).expect("one domain");
    let (mut runs, mut at) = (Vec::new(), tick(map.first));
    for gap in &map.gaps {
        let start = tick(gap.start);
        if start > at {
            runs.push((at, start));
        }
        at = at.max(start + gap.len as i64);
    }
    if tick(map.end) > at {
        runs.push((at, tick(map.end)));
    }
    runs
}

/// D8's receive cell: a Run of `n` samples at `rate` from the device's own receive path. It asserts that the capture holds the `n` samples asked for, starts where `check_gaps` requires, has only
/// the gaps `drops` accepts and ended without an overflow, then returns what the grid check found over the samples that arrived, with the gaps, the samples they span and the first sample. The Fake
/// (default suite) and a USRP
/// (`hw_n74_s3_sc16_receive_grid`) run this one function.
pub fn rehearse_sc16_receive(device: Arc<dyn Device>, rate: f64, n: i64, drops: Drops) -> (GridReport, (usize, u64, i64)) {
    let dir = TempDir::new();
    let manifest = captured(spec_run(&receive_spec(1, rate, bench_hz(&*device), Some(n)), &bench_profile(&*device, &dir, json!({}), json!({}), false), device, BTreeMap::new()));
    require_stream_timing(&manifest, "N74 S3 receive", false);
    assert!(matches!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} }), "{:?}", manifest.termination);
    assert!(events_of(&manifest, "radio.RX_OVERFLOW").is_empty(), "an overflow: {:?}", events_of(&manifest, "radio.RX_OVERFLOW"));
    let artifact = capture_of(&manifest, "rec");
    let gaps = check_gaps(&artifact.continuity, drops, link_drops(&manifest)).unwrap_or_else(|why| panic!("{why}"));
    let samples = read_capture(&artifact, 1).remove(0);
    assert_eq!(samples.len() as i64, n, "the capture holds every sample asked for");
    (grid_report(&samples), gaps)
}

/// A receive Spec and its profile with the sc16 view's own capture beside `rec`'s (RM-2): a second output `rec16` fed from `rx0_sc16`, bound and placed as `rec` is, so that one Run captures both views of
/// the one stream.
pub fn with_sc16_output(mut spec: Json, mut profile: Json) -> (Json, Json) {
    let mut output = spec["outputs"][0].clone();
    output["id"] = json!("rec16");
    output["feed"]["port"]["port"] = json!("rx0_sc16");
    spec["outputs"].as_array_mut().unwrap().push(output);
    profile["bindings"]["rec16"] = profile["bindings"]["rec"].clone();
    let mut placement = profile["placements"]["links"][0].clone();
    placement["from"]["port"] = json!("rx0_sc16");
    placement["to"]["component"] = json!("rec16");
    profile["placements"]["links"].as_array_mut().unwrap().push(placement);
    (spec, profile)
}

/// `two::captured_all` (a wait by count for every output, so that no output's artifact stays partial), with a missing capture a failure here rather than a short Manifest that a later read trips over.
pub fn captured_all(run: Run, outputs: usize) -> Manifest {
    let manifest = super::two::captured_all(run, outputs);
    let written = events_of(&manifest, "sink.CAPTURE_WRITTEN").len();
    assert_eq!(written, outputs, "{written} of {outputs} captures were written");
    manifest
}

/// An artifact's file, read whole.
pub fn artifact_bytes(artifact: &ArtifactRef) -> Vec<u8> {
    std::fs::read(artifact.uri.strip_prefix("file://").expect("a file artifact")).expect("the artifact's file")
}

/// Whether `maps` is one continuity map that starts at receive sample 0 and has no gaps: a capture with nothing lost.
fn capture_gapless(maps: &[ContinuityMap]) -> bool {
    matches!(maps, [map] if map.first.ticks_in(map.domain).ok() == Some(0) && map.gaps.is_empty())
}

/// The receive indices both maps hold, counted by two pointers over their held runs.
fn count_common(wide: &[(i64, i64)], narrow: &[(i64, i64)]) -> usize {
    let (mut i, mut j, mut common) = (0, 0, 0usize);
    while i < wide.len() && j < narrow.len() {
        let ((ws, we), (ns, ne)) = (wide[i], narrow[j]);
        common += (we.min(ne) - ws.max(ns)).max(0) as usize;
        if we <= ne {
            i += 1;
        }
        if ne <= we {
            j += 1;
        }
    }
    common
}

/// What `two_view_report` found when it compared the cf32 capture of a stream with the sc16 capture of the same stream.
#[derive(Debug, PartialEq)]
pub struct TwoViewReport {
    /// The samples asked for.
    pub n: usize,
    /// Components of the cf32 capture that are not `code * SCALE` of the sc16 capture's code, over the samples both captures hold.
    pub mismatches: usize,
    /// The index of the first such component, counting `re` before `im` per sample.
    pub first_mismatch: Option<usize>,
    /// The cf32 capture is `8 n` bytes and the sc16 capture `4 n` (one channel).
    pub size_ratio_ok: bool,
    /// Both captures are gapless: each continuity map starts at receive sample 0 and has no gaps.
    pub gapless: bool,
    /// The two captures' continuity maps are equal (the same time, gaps and validity); where both captures are gapless equality is exact, and where a capture has a gap under `Drops::LinkDrops` the maps need only be in
    /// the same domain with the same channels (each capture's link drops, and so its gaps and its first sample, are its own: each output has its own link).
    pub continuity_equal: bool,
    /// Samples both captures hold at the same receive index, the ones compared.
    pub compared: usize,
    /// Receive indices both captures' continuity maps hold, from the maps alone.
    pub common_indices: usize,
    /// Components of the sc16 capture that are not zero.
    pub nonzero: usize,
}

/// Compares the two views' captures of one channel: each cf32 component must be the bits of `code * SCALE` of the sc16 capture's code at the same receive index, the sizes must be `8 n` and `4 n` bytes, the
/// continuity maps equal (with `Drops::LinkDrops`: exactly equal while both captures are gapless, otherwise in the same domain with the same channels), and the sc16 capture must hold a nonzero component among
/// those compared (all-zero captures agree with each other and prove no conversion). The samples are aligned by each map's held runs, so a block one view's link dropped is skipped, not compared with the other
/// view's next block. The scale and the byte order are written here, not taken from `ezsdr_hostmem`. A mismatch's index counts components of the cf32 capture, `re` before `im` per sample.
pub fn two_view_report(n: usize, cf32: &[u8], sc16: &[u8], cf32_continuity: &[ContinuityMap], sc16_continuity: &[ContinuityMap], drops: Drops) -> TwoViewReport {
    let gapless = capture_gapless(cf32_continuity) && capture_gapless(sc16_continuity);
    let continuity_equal = match drops {
        Drops::None => cf32_continuity == sc16_continuity,
        Drops::LinkDrops if gapless => cf32_continuity == sc16_continuity,
        Drops::LinkDrops => cf32_continuity.len() == sc16_continuity.len() && cf32_continuity.iter().zip(sc16_continuity).all(|(a, b)| a.domain == b.domain && a.channels == b.channels),
    };
    let mut report =
        TwoViewReport { n, mismatches: 0, first_mismatch: None, size_ratio_ok: cf32.len() == 8 * n && sc16.len() == 4 * n, gapless, continuity_equal, compared: 0, common_indices: 0, nonzero: 0 };
    let (Some(wide_map), Some(narrow_map)) = (cf32_continuity.first(), sc16_continuity.first()) else { return report };
    let (wide_runs, narrow_runs) = (held_runs(wide_map), held_runs(narrow_map));
    report.common_indices = count_common(&wide_runs, &narrow_runs);
    // Two pointers over the runs: `base` is each run's first position in its capture.
    let (mut i, mut j, mut wide_base, mut narrow_base) = (0, 0, 0i64, 0i64);
    while i < wide_runs.len() && j < narrow_runs.len() {
        let ((ws, we), (ns, ne)) = (wide_runs[i], narrow_runs[j]);
        for at in ws.max(ns)..we.min(ne) {
            let (w, q) = ((wide_base + at - ws) as usize, (narrow_base + at - ns) as usize);
            if w >= cf32.len() / 8 || q >= sc16.len() / 4 {
                break;
            }
            report.compared += 1;
            for part in 0..2 {
                let code = i16::from_le_bytes(sc16[q * 4 + part * 2..][..2].try_into().unwrap());
                let seen = u32::from_le_bytes(cf32[w * 8 + part * 4..][..4].try_into().unwrap());
                if seen != g(code).to_bits() {
                    report.mismatches += 1;
                    report.first_mismatch.get_or_insert(2 * w + part);
                }
                report.nonzero += usize::from(code != 0);
            }
        }
        if we <= ne {
            wide_base += we - ws;
            i += 1;
        }
        if ne <= we {
            narrow_base += ne - ns;
            j += 1;
        }
    }
    report
}

/// The report of a two-view Run whose Manifest is in hand: asserts what `rehearse_sc16_receive` does of each capture (`check_gaps` against `drops`, no overflow) and returns the comparison of the two.
fn two_view_report_of_manifest(manifest: &Manifest, n: i64, drops: Drops) -> TwoViewReport {
    require_stream_timing(manifest, "N74 S2 two views", false);
    assert!(matches!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} }), "{:?}", manifest.termination);
    assert!(events_of(manifest, "radio.RX_OVERFLOW").is_empty(), "an overflow: {:?}", events_of(manifest, "radio.RX_OVERFLOW"));
    let (wide, narrow) = (capture_of(manifest, "rec"), capture_of(manifest, "rec16"));
    for (artifact, what) in [(&wide, "cf32"), (&narrow, "sc16")] {
        check_gaps(&artifact.continuity, drops, link_drops(manifest)).unwrap_or_else(|why| panic!("the {what} capture: {why}"));
        let map = &artifact.continuity[0];
        println!("N74 S2 SPAN view={what} first={:?} end={:?} gaps={}", map.first.ticks_in(map.domain).ok(), map.end.ticks_in(map.domain).ok(), map.gaps.len());
    }
    two_view_report(n as usize, &artifact_bytes(&wide), &artifact_bytes(&narrow), &wide.continuity, &narrow.continuity, drops)
}

/// A Run of `n` samples at `rate` that captures both views of the one receive stream, `rec` from `rx0` and `rec16` from `rx0_sc16`, from the device's own receive path (RM-2). It asserts what
/// `rehearse_sc16_receive` does of each capture (`check_gaps` against `drops`, no overflow) and returns the comparison of the two. The Fake (default suite) and a USRP
/// (`hw_n74_s2_both_views`) run this one function; nothing is transmitted.
pub fn rehearse_two_views(device: Arc<dyn Device>, rate: f64, n: i64, drops: Drops) -> TwoViewReport {
    let dir = TempDir::new();
    let (spec, profile) = with_sc16_output(receive_spec(1, rate, bench_hz(&*device), Some(n)), bench_profile(&*device, &dir, json!({}), json!({}), false));
    let manifest = captured_all(spec_run(&spec, &profile, device, BTreeMap::new()), 2);
    two_view_report_of_manifest(&manifest, n, drops)
}

/// The verdict on a two-view cell: every component equal, both sizes right, the maps equal, and some component nonzero.
pub fn two_view_verdict(report: &TwoViewReport) -> Verdict {
    let text = format!(
        "{} samples, {} compared, {} components differ, sizes ok {}, continuity equal {}, {} nonzero",
        report.n, report.compared, report.mismatches, report.size_ratio_ok, report.continuity_equal, report.nonzero
    );
    if report.mismatches > 0 {
        Verdict::Fail(format!("{text}; the first differing component is {:?}", report.first_mismatch))
    } else if !report.size_ratio_ok {
        Verdict::Fail(format!("{text}; a capture is not 8 n and 4 n bytes"))
    } else if !report.continuity_equal {
        Verdict::Fail(format!("{text}; the views' continuity differs"))
    } else if report.compared == 0 {
        Verdict::Fail(format!("{text}; the two captures hold no sample at the same receive index"))
    } else if report.nonzero == 0 {
        Verdict::Fail(format!("{text}; an all-zero capture"))
    } else {
        Verdict::Pass(text)
    }
}

/// D8 needs two boards: refuses (the message names both variables) when `first` and `second`, each a variable name and the motherboard serial read through it, are the same board.
pub fn require_distinct_boards(first: (&str, &str), second: (&str, &str)) -> Result<(), String> {
    if first.1 == second.1 {
        return Err(format!("{} and {} both reach the motherboard with serial {}: the D8 receive smoke needs two different X300s", first.0, second.0, first.1));
    }
    Ok(())
}

/// The verdict on a receive cell: every component on the grid, some component nonzero (an all-zero capture proves no conversion), none beyond `MAX_ABS`.
pub fn receive_verdict(report: &GridReport) -> Verdict {
    let text = format!("{} components, {} off the grid, {} nonzero, max |x| {}", report.n, report.off_grid, report.nonzero, report.max_abs);
    if report.off_grid > 0 {
        Verdict::Fail(format!("{text}; the first off-grid component is {:?}", report.first_off))
    } else if report.max_abs > MAX_ABS {
        Verdict::Fail(format!("{text}; beyond D(-32768)"))
    } else if report.nonzero == 0 {
        Verdict::Fail(format!("{text}; an all-zero capture"))
    } else {
        Verdict::Pass(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scale_and_g_are_hostmem_s_dequantization() {
        for q in i16::MIN..=i16::MAX {
            assert_eq!(g(q).to_bits(), ezsdr_hostmem::dequantize(q).to_bits(), "code {q}");
        }
        assert_eq!(g(32767), 1.0);
    }

    #[test]
    fn every_grid_value_passes_the_check() {
        let all: Vec<(f32, f32)> = (i16::MIN..=i16::MAX).map(|q| (g(q), g(!q))).collect();
        assert_eq!(grid_report(&all), GridReport { n: 131_072, off_grid: 0, first_off: None, max_abs: g(-32768).abs(), nonzero: 131_072 - 2 });
        assert_eq!(g(-32768), -1.000_030_5);
    }

    #[test]
    fn the_check_books_both_sides_of_its_boundary() {
        let off = |x: f32| grid_report(&[(0.0, x)]);
        let bad = [1.0f32.next_up(), (-1.000_030_5f32).next_down(), g(1).next_up(), g(16384).next_up(), g(16384).next_down(), 3.0e-5, 1.0 / 65_536.0, 0.25, f32::NAN, f32::INFINITY, -0.0];
        for x in bad {
            assert_eq!((off(x).off_grid, off(x).first_off), (1, Some(1)), "{x:e} is not on the grid");
        }
        assert_eq!(off(0.0).off_grid, 0, "+0.0 is D(0); -0.0 above has another bit pattern");
        // The count and the first index are exact: sample 2's imaginary part is component 5.
        let report = grid_report(&[(0.0, 0.0), (g(5), g(-5)), (g(7), 3.0e-5), (0.25, g(1))]);
        assert_eq!((report.n, report.off_grid, report.first_off, report.nonzero), (8, 2, Some(5), 6));
        assert_eq!(grid_report(&[]), GridReport { n: 0, off_grid: 0, first_off: None, max_abs: 0.0, nonzero: 0 });
    }

    /// The cf32 value of each code these tests use, written as a literal (not `g`), so that a wrong `SCALE` in the comparator disagrees with the synthetic captures.
    fn literal(q: i16) -> f32 {
        match q {
            i16::MIN => -1.000_030_5,
            -3 => -9.155_553e-5,
            -1 => -3.051_851e-5,
            0 => 0.0,
            1 => 3.051_851e-5,
            3 => 9.155_553e-5,
            4 => 1.220_740_4e-4,
            5 => 1.525_925_5e-4,
            i16::MAX => 1.0,
            _ => panic!("no literal for code {q}"),
        }
    }

    /// The two captures of `codes` as `two_view_report` reads them: cf32 `D(code)` from `literal` and sc16 codes, one channel.
    fn captures(codes: &[(i16, i16)]) -> (Vec<u8>, Vec<u8>) {
        let wide = codes.iter().flat_map(|&(re, im)| [literal(re).to_le_bytes(), literal(im).to_le_bytes()].concat()).collect();
        let narrow = codes.iter().flat_map(|&(re, im)| [re.to_le_bytes(), im.to_le_bytes()].concat()).collect();
        (wide, narrow)
    }

    /// A one-domain continuity map of `end` samples, with `gap` samples lost at its start when nonzero.
    fn map(end: i64, gap: u64) -> Vec<ContinuityMap> {
        let domain = ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC;
        let at = |ticks| ezsdr_kernel::time::TimePoint::new(domain, ticks);
        let gaps =
            if gap > 0 { vec![ezsdr_kernel::stream::Gap { start: at(0), len: gap, lost: Some(gap), cause: ezsdr_kernel::stream::GapCause::OverflowRestart {}, link_dropped: 0 }] } else { Vec::new() };
        vec![ContinuityMap { domain, channels: 1, valid: vec![Vec::new()], gaps, channel_gaps: Vec::new(), first: at(0), end: at(end) }]
    }

    fn report_of(codes: &[(i16, i16)], mutate: impl FnOnce(&mut Vec<u8>, &mut Vec<u8>, &mut Vec<ContinuityMap>)) -> TwoViewReport {
        let (mut wide, mut narrow) = captures(codes);
        let mut other = map(codes.len() as i64, 0);
        mutate(&mut wide, &mut narrow, &mut other);
        two_view_report(codes.len(), &wide, &narrow, &map(codes.len() as i64, 0), &other, Drops::None)
    }

    #[test]
    fn the_two_view_check_reads_the_planar_bytes_and_finds_one_lsb() {
        let codes = [(i16::MIN, -1), (0, 1), (i16::MAX, 5)];
        assert_eq!(
            report_of(&codes, |_, _, _| {}),
            TwoViewReport { n: 3, mismatches: 0, first_mismatch: None, size_ratio_ok: true, gapless: true, continuity_equal: true, compared: 3, common_indices: 3, nonzero: 5 }
        );
        // One LSB off in the last sample's imaginary code of the sc16 view: the cf32 component no longer matches, and it is component 5.
        let off = report_of(&codes, |_, narrow, _| narrow[4 * 2 + 2] ^= 1);
        assert_eq!((off.mismatches, off.first_mismatch), (1, Some(5)));
        // One LSB off in the cf32 view's first component: the first component.
        let off = report_of(&codes, |wide, _, _| wide[0] ^= 1);
        assert_eq!((off.mismatches, off.first_mismatch), (1, Some(0)));
    }

    #[test]
    fn the_two_view_verdict_books_both_sides_of_each_rule() {
        let codes = [(3, -3), (4, 0)];
        let pass = |report: &TwoViewReport| matches!(two_view_verdict(report), Verdict::Pass(_));
        assert!(pass(&report_of(&codes, |_, _, _| {})), "clean");
        assert!(!pass(&report_of(&codes, |_, narrow, _| narrow[0] ^= 1)), "one LSB off");
        assert!(
            !pass(&report_of(&codes, |_, narrow, _| {
                narrow.truncate(narrow.len() - 4);
            })),
            "the sc16 capture misses its last sample"
        );
        assert!(
            !pass(&report_of(&codes, |wide, _, _| {
                wide.truncate(wide.len() - 8);
            })),
            "the cf32 capture misses its last sample"
        );
        let missing = report_of(&codes, |_, narrow, _| {
            narrow.truncate(narrow.len() - 4);
        });
        assert_eq!((missing.size_ratio_ok, missing.mismatches), (false, 0), "bytes that are not there are a size failure, and the samples both hold still agree");
        assert!(!pass(&report_of(&codes, |_, _, other| *other = map(2, 1))), "the continuity changed by a gap");
        assert!(!pass(&report_of(&codes, |_, _, other| *other = map(3, 0))), "the continuity changed by its end");
        assert!(!pass(&report_of(&[(0, 0), (0, 0)], |_, _, _| {})), "two all-zero captures agree with each other and prove nothing");
        assert!(pass(&report_of(&[(0, 0), (0, 1)], |_, _, _| {})), "one nonzero component is enough");
    }

    /// A one-domain map of `[first, end)` with a link drop at each `(start, len)` of `drops`.
    fn dropped(first: i64, end: i64, drops: &[(i64, u64)]) -> ContinuityMap {
        let domain = ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC;
        let at = |ticks| ezsdr_kernel::time::TimePoint::new(domain, ticks);
        let gaps = drops.iter().map(|&(start, len)| ezsdr_kernel::stream::Gap { start: at(start), len, lost: None, cause: ezsdr_kernel::stream::GapCause::LinkDrop {}, link_dropped: 1 }).collect();
        ContinuityMap { domain, channels: 1, valid: vec![Vec::new()], gaps, channel_gaps: Vec::new(), first: at(first), end: at(end) }
    }

    #[test]
    fn d8_accepts_link_drops_at_200_msps_only() {
        assert_eq!([1e6, 100e6, 200e6].map(drops_at), [Drops::None, Drops::None, Drops::LinkDrops]);
        let check = |map: ContinuityMap, drops, link_drops| check_gaps(&[map], drops, link_drops);
        assert_eq!(check(dropped(0, 8, &[]), Drops::None, 0), Ok((0, 0, 0)));
        assert_eq!(check(dropped(0, 8, &[]), Drops::LinkDrops, 0), Ok((0, 0, 0)));
        assert!(check(dropped(0, 10, &[(2, 2)]), Drops::None, 1).is_err(), "a link drop where none is accepted");
        assert_eq!(check(dropped(0, 10, &[(2, 2)]), Drops::LinkDrops, 1), Ok((1, 2, 0)));
        let mut restart = map(10, 2).remove(0);
        restart.gaps[0].link_dropped = 1;
        assert!(check(restart, Drops::LinkDrops, 1).unwrap_err().contains("not a link drop"), "an overflow restart is never accepted");
        let mut unflagged = dropped(0, 10, &[(2, 2)]);
        unflagged.gaps[0].link_dropped = 0;
        assert!(check(unflagged, Drops::LinkDrops, 1).unwrap_err().contains("not a link drop"), "a jump no link dropped a block in is not a link drop");
        assert!(check(dropped(1, 9, &[]), Drops::None, 1).unwrap_err().contains("requested index"), "without drops a capture starts at sample 0");
        assert_eq!(check(dropped(1, 9, &[]), Drops::LinkDrops, 1), Ok((0, 0, 1)), "the link dropped the first block: a later start, no gap");
        assert!(check(dropped(1, 9, &[]), Drops::LinkDrops, 0).unwrap_err().contains("requested index"), "a later start with nothing dropped is a wrong start");
        assert!(check(dropped(-1, 9, &[]), Drops::LinkDrops, 1).unwrap_err().contains("requested index"), "never before sample 0");
        assert!(check_gaps(&[], Drops::LinkDrops, 1).unwrap_err().contains("not one"));
        assert!(check_gaps(&[dropped(0, 8, &[]), dropped(8, 9, &[])], Drops::LinkDrops, 1).unwrap_err().contains("not one"), "a second map's samples would go uncompared");
    }

    #[test]
    fn held_runs_are_the_map_less_its_gaps() {
        assert_eq!(held_runs(&dropped(0, 8, &[])), [(0, 8)]);
        assert_eq!(held_runs(&dropped(0, 10, &[(2, 2), (6, 1)])), [(0, 2), (4, 6), (7, 10)]);
        assert_eq!(held_runs(&dropped(0, 6, &[(0, 2), (4, 2)])), [(2, 4)], "a gap at either end leaves no empty run");
    }

    #[test]
    fn two_views_with_their_own_link_drops_are_compared_at_the_same_receive_index() {
        // Ten receive samples with distinct codes; the cf32 view's link dropped samples 2..4, the sc16 view's 5..8. Each capture holds its own samples back to back.
        const CODES: [i16; 8] = [i16::MIN, -3, -1, 1, 3, 4, 5, i16::MAX];
        let codes: Vec<(i16, i16)> = (0..10).map(|k| (CODES[k % 8], CODES[(k + 3) % 8])).collect();
        let (all_wide, all_narrow) = captures(&codes);
        let keep = |bytes: &[u8], size: usize, runs: &[(i64, i64)]| -> Vec<u8> { runs.iter().flat_map(|&(s, e)| bytes[s as usize * size..e as usize * size].to_vec()).collect() };
        let (wide_map, narrow_map) = (dropped(0, 10, &[(2, 2)]), dropped(0, 10, &[(5, 3)]));
        let wide = keep(&all_wide, 8, &held_runs(&wide_map));
        let narrow = keep(&all_narrow, 4, &held_runs(&narrow_map));
        let report = two_view_report(8, &wide, &narrow[..], std::slice::from_ref(&wide_map), std::slice::from_ref(&narrow_map), Drops::LinkDrops);
        // Held by both: 0, 1, 4, 8, 9. The cf32 capture holds 8 samples, the sc16 capture 7: the sizes say so.
        assert_eq!((report.compared, report.mismatches, report.continuity_equal, report.nonzero), (5, 0, true, 10), "{report:?}");
        assert!(!report.size_ratio_ok);
        // Compared by position instead of by receive index, the sc16 view's samples after its drop sit under other cf32 samples: one shifted sc16 sample is found.
        let mut shifted = narrow.clone();
        shifted.splice(4 * 4..4 * 4, all_narrow[5 * 4..6 * 4].to_vec());
        shifted.truncate(narrow.len());
        let report = two_view_report(8, &wide, &shifted, std::slice::from_ref(&wide_map), std::slice::from_ref(&narrow_map), Drops::LinkDrops);
        assert!(report.mismatches > 0, "{report:?}");
        // A later first sample (the sc16 link dropped the first block) is aligned too; another channel count is not the same stream.
        let late = dropped(1, 10, &[(5, 3)]);
        let report = two_view_report(8, &wide, &keep(&all_narrow, 4, &held_runs(&late)), std::slice::from_ref(&wide_map), std::slice::from_ref(&late), Drops::LinkDrops);
        assert_eq!((report.compared, report.mismatches, report.continuity_equal), (4, 0, true), "{report:?}");
        let mut stereo = late;
        stereo.channels = 2;
        assert!(!two_view_report(8, &wide, &narrow, std::slice::from_ref(&wide_map), &[stereo], Drops::LinkDrops).continuity_equal);
        // Without accepted drops the maps must be equal.
        assert!(!two_view_report(8, &wide, &narrow, &[wide_map], &[narrow_map], Drops::None).continuity_equal);
    }

    #[test]
    fn one_serial_twice_is_refused_and_names_both_variables() {
        assert_eq!(require_distinct_boards(("BOARD_A_VAR", "347D545"), ("BOARD_B_VAR", "347D541")), Ok(()));
        let why = require_distinct_boards(("BOARD_A_VAR", "347D545"), ("BOARD_B_VAR", "347D545")).unwrap_err();
        assert!(why.contains("BOARD_A_VAR") && why.contains("BOARD_B_VAR") && why.contains("347D545"), "{why}");
    }

    #[test]
    fn snap_lands_on_the_grid_and_leaves_the_grid_alone() {
        let wave: Vec<(f32, f32)> = (0..1_000).map(|i| (0.1 + i as f32 / 4_000.0, -0.05)).collect();
        let snapped = snap(&wave);
        assert_eq!(grid_report(&snapped).off_grid, 0);
        assert_eq!(snap(&snapped), snapped, "a grid value stays");
        for (a, b) in wave.iter().zip(&snapped) {
            assert!((a.0 - b.0).abs() <= 1.6e-5 && (a.1 - b.1).abs() <= 1.6e-5);
        }
    }

    #[test]
    #[should_panic(expected = "1 of 4 components are off the sc16 grid, the first at component Some(3)")]
    fn assert_on_grid_fails_on_one_off_grid_component() {
        assert_on_grid(&[(g(1), g(2)), (g(3), 0.25)], "case");
    }

    #[test]
    fn assert_on_grid_passes_a_grid_capture() {
        assert_on_grid(&[(g(1), g(-32768)), (g(32767), 0.0)], "case");
    }

    #[test]
    fn the_receive_verdict_books_both_sides_of_each_rule() {
        let report = |off_grid, max_abs, nonzero| GridReport { n: 8, off_grid, first_off: (off_grid > 0).then_some(2), max_abs, nonzero };
        assert!(matches!(receive_verdict(&report(0, 0.5, 1)), Verdict::Pass(_)), "one nonzero component is enough");
        assert!(matches!(receive_verdict(&report(0, MAX_ABS, 8)), Verdict::Pass(_)), "MAX_ABS itself passes");
        assert!(matches!(receive_verdict(&report(0, g(-32768).abs(), 8)), Verdict::Pass(_)), "D(-32768) is inside");
        assert!(matches!(receive_verdict(&report(1, 0.5, 8)), Verdict::Fail(_)), "one off-grid component fails");
        assert!(matches!(receive_verdict(&report(0, MAX_ABS.next_up(), 8)), Verdict::Fail(_)), "beyond MAX_ABS fails");
        assert!(matches!(receive_verdict(&report(0, 0.5, 0)), Verdict::Fail(_)), "an all-zero capture fails");
    }
}
