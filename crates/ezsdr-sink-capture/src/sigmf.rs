//! ContinuityMap to SigMF metadata (HD-15, SC-32).

use ezsdr_kernel::contract::DataContractId;
use ezsdr_kernel::stream::ContinuityMap;
use ezsdr_kernel::time::Rational;

use super::{CF32_CONTRACT, SC16_CONTRACT, SIGMF_VERSION};

/// The SigMF metadata of a capture with one ContinuityMap: each run of delivered
/// samples between stream gaps is a capture segment, and the gaps, per-channel
/// validity and whether the capture is partial go in the `ezsdr` extension (HD-15,
/// SC-32).
///
/// A file index counts delivered samples from `map.first`: gaps are not in the file,
/// so a tick's index is its offset less the extent of every gap before it. A map
/// whose indices would be negative or out of range — which no `ContinuityBuilder`
/// produces, but a hand-built map can — is refused rather than described wrongly.
pub fn sigmf_meta(map: &ContinuityMap, rate: Rational, contract: &DataContractId, partial: bool) -> Result<serde_json::Value, String> {
    let datatype = match contract.as_str() {
        CF32_CONTRACT => "cf32_le",
        SC16_CONTRACT => "ci16_le",
        other => return Err(format!("HD-15: contract {other} has no SigMF datatype")),
    };
    // Every instant of the map is in the map's own SampleClock (SC-12).
    let tick = |t: ezsdr_kernel::time::TimePoint| t.ticks_in(map.domain).map_err(|e| format!("HD-15: {e}"));
    let first = i128::from(tick(map.first)?);
    let gap_end = |gap: &ezsdr_kernel::stream::Gap| -> Result<i128, String> { Ok(i128::from(tick(gap.start)?) + i128::from(gap.len)) };
    // Gap ends sorted, with the running total of lengths: a tick's skipped extent is the
    // total of the gaps ending at or before it, one binary search per index (O(gaps log gaps)
    // for the whole metadata, whatever order the ticks are asked in).
    let mut ends: Vec<(i128, i128)> = map.gaps.iter().filter_map(|gap| gap_end(gap).ok().map(|end| (end, i128::from(gap.len)))).collect();
    ends.sort_by_key(|(end, _)| *end);
    let mut total = 0;
    let cumulative: Vec<i128> = ends
        .iter()
        .map(|(_, len)| {
            total += len;
            total
        })
        .collect();
    let file_index = |tick: i64| -> Result<u64, String> {
        let tick = i128::from(tick);
        let covered = ends.partition_point(|(end, _)| *end <= tick);
        let skipped = if covered == 0 { 0 } else { cumulative[covered - 1] };
        u64::try_from(tick - first - skipped).ok().filter(|index| *index <= i64::MAX as u64).ok_or_else(|| format!("HD-15: tick {tick} has no file index in this map"))
    };
    let segment = |tick: i64| -> Result<serde_json::Value, String> { Ok(serde_json::json!({ "core:sample_start": file_index(tick)?, "core:global_index": tick })) };

    let mut captures = Vec::new();
    let mut run_start = first;
    for gap in &map.gaps {
        if i128::from(tick(gap.start)?) > run_start {
            captures.push(segment(run_start as i64)?);
        }
        run_start = gap_end(gap)?;
    }
    if i128::from(tick(map.end)?) > run_start {
        captures.push(segment(run_start as i64)?);
    }
    let gaps = map
        .gaps
        .iter()
        .map(|gap| {
            let after = i64::try_from(gap_end(gap)?).map_err(|_| format!("HD-15: a gap of {} samples leaves the tick range", gap.len))?;
            Ok(serde_json::json!({
                "sample_start": file_index(after)?,
                "global_index": tick(gap.start)?,
                "len": gap.len,
                "lost": gap.lost,
                "cause": gap.cause,
                "link_dropped": gap.link_dropped,
            }))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let valid = map
        .valid
        .iter()
        .map(|segments| segments.iter().map(|s| Ok(serde_json::json!({ "sample_start": file_index(tick(s.start)?)?, "sample_count": s.len }))).collect::<Result<Vec<_>, String>>())
        .collect::<Result<Vec<_>, String>>()?;
    // What a channel's valid segments leave of the file: `channel_gaps` lists no break of a channel that was not yet valid when the capture began (SC-31c).
    let delivered = file_index(tick(map.end)?)?;
    let mut invalid = Vec::new();
    for (channel, segments) in map.valid.iter().enumerate() {
        let mut next = 0;
        for s in segments {
            let start = file_index(tick(s.start)?)?;
            if start > next {
                invalid.push((next, channel, start - next));
            }
            next = start.checked_add(s.len).filter(|end| *end <= delivered).ok_or_else(|| format!("HD-15: channel {channel} is valid past the end of the file"))?;
        }
        if delivered > next {
            invalid.push((next, channel, delivered - next));
        }
    }
    // SigMF requires start order.
    invalid.sort_unstable();
    let annotations: Vec<_> = invalid
        .into_iter()
        .map(|(start, channel, count)| {
            serde_json::json!({
                "core:sample_start": start,
                "core:sample_count": count,
                "core:label": "invalid channel",
                "ezsdr:channel": channel,
            })
        })
        .collect();
    Ok(serde_json::json!({
        "global": {
            "core:datatype": datatype,
            "core:version": SIGMF_VERSION,
            "core:num_channels": map.channels,
            "core:sample_rate": rate.num() as f64 / rate.den() as f64,
            "core:recorder": "ezsdr.sink.capture 1.2.0",
            "core:extensions": [{ "name": "ezsdr", "version": "1.0.0", "optional": true }],
            "ezsdr:sample_rate": { "num": rate.num(), "den": rate.den() },
            "ezsdr:partial": partial,
            "ezsdr:gaps": gaps,
            "ezsdr:valid": valid,
        },
        "captures": captures,
        "annotations": annotations,
    }))
}
