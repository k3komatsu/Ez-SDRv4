//! ContinuityMap to SigMF metadata (HD-15, SC-32).

use ezsdr_kernel::contract::DataContractId;
use ezsdr_kernel::id::ClockDomainId;
use ezsdr_kernel::stream::ContinuityMap;
use ezsdr_kernel::time::{ClockRegistry, ClockRelation, Converted, Duration, Rational, SampleClockRecord, TimePoint};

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

/// The frequencies in Hz a radio received `meta`'s channels at, in channel order: each in `ezsdr:frequency`, and in every capture segment's
/// `core:frequency`, which holds one number for all channels, when they are equal (HD-15a).
pub(crate) fn add_frequency(meta: &mut serde_json::Value, frequency_hz: &[f64]) {
    meta["global"]["ezsdr:frequency"] = serde_json::json!(frequency_hz);
    let Some(first) = frequency_hz.first().filter(|first| frequency_hz.iter().all(|hz| hz == *first)) else { return };
    for segment in meta["captures"].as_array_mut().into_iter().flatten() {
        segment["core:frequency"] = serde_json::json!(first);
    }
}

/// Each capture segment's `core:datetime`, the UTC time of its first sample by the clock's instants and `utc`, the relation of its root, and the bound
/// of that time's error (HD-15b). A segment has neither where the relation does not hold, nor any on a clock whose instants are an estimate.
pub(crate) fn add_utc(meta: &mut serde_json::Value, clocks: &ClockRegistry, clock: &SampleClockRecord, utc: &ClockRelation) {
    if clock.estimate.is_some() {
        return;
    }
    for segment in meta["captures"].as_array_mut().into_iter().flatten() {
        let Some((nanos, bound)) = segment["core:global_index"].as_i64().and_then(|tick| utc_of(clocks, TimePoint::new(clock.domain, tick), utc)) else { continue };
        let Some(bound) = bound.checked_add(nanos.rem_euclid(1000)) else { continue };
        segment["core:datetime"] = rfc3339(nanos.div_euclid(1000)).into();
        segment["ezsdr:datetime_uncertainty_ns"] = bound.into();
    }
}

/// `t` in nanoseconds since 1970 and the bound of its error, or `None` where `utc` does not reach it.
fn utc_of(clocks: &ClockRegistry, t: TimePoint, utc: &ClockRelation) -> Option<(i64, i64)> {
    let at = |root: TimePoint| {
        let utc = utc.convert(clocks, root).ok()?;
        Some((utc.nominal().ticks_in(ClockDomainId::UTC).ok()?, utc.uncertainty().ticks_in(ClockDomainId::UTC).ok()?))
    };
    match clocks.convert(t, utc.source()).ok()? {
        Converted::Exact { point } => at(point),
        // The instant lies between two root ticks: the relation holds at both, and the bound reaches the later one's.
        Converted::Inexact { floor, .. } => {
            let (nanos, bound) = at(floor)?;
            let (next, next_bound) = at(floor.checked_add(Duration::new(utc.source(), 1)).ok()?)?;
            Some((nanos, bound.max(next_bound).checked_add(next.checked_sub(nanos)?.max(0))?))
        }
    }
}

/// Microseconds since 1970 as RFC 3339 in UTC (days to a Gregorian date by eras of 400 years from 0000-03-01).
fn rfc3339(micros: i64) -> String {
    let (days, rest) = (micros.div_euclid(86_400_000_000), micros.rem_euclid(86_400_000_000));
    let z = days + 719_468;
    let (era, day_of_era) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let from_march = (5 * day_of_year + 2) / 153;
    let (day, month) = (day_of_year - (153 * from_march + 2) / 5 + 1, if from_march < 10 { from_march + 3 } else { from_march - 9 });
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    let seconds = rest / 1_000_000;
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:06}Z", seconds / 3600, seconds / 60 % 60, seconds % 60, rest % 1_000_000)
}

#[cfg(test)]
mod tests {
    use super::rfc3339;

    #[test]
    fn hd_15b_a_time_is_written_as_rfc_3339() {
        for (seconds, text) in [
            (0, "1970-01-01T00:00:00.000000Z"),
            (951_782_400, "2000-02-29T00:00:00.000000Z"),
            (1_709_251_199, "2024-02-29T23:59:59.000000Z"),
            (1_735_689_599, "2024-12-31T23:59:59.000000Z"),
            (4_107_542_400, "2100-03-01T00:00:00.000000Z"),
        ] {
            assert_eq!(rfc3339(seconds * 1_000_000), text);
        }
        assert_eq!(rfc3339(1_798_762_530_123_456), "2027-01-01T00:15:30.123456Z");
        assert_eq!(rfc3339(-1), "1969-12-31T23:59:59.999999Z");
    }
}
