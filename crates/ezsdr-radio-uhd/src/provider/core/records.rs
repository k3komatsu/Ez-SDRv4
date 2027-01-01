//! What the threads record, and the bound on it (UR-30, RM-42): the first N rows of each kind of every list, the rest counted. No row is exempt.

use std::collections::BTreeMap;

use ezsdr_kernel::event::ActionId;
use ezsdr_radio::records::{Bounded, DEFAULT_RECORD_ROWS, OTHER, RowKey, rule_id};
use serde_json::{Value as Json, json};

/// The `timing` rows only an Action writes, and the `stats` counter each is counted in where it is written (UR-30): past N the row is left out, the count stays.
const TIMING_COUNTED: [(&str, &str); 5] =
    [("tx_stop_applied", "tx_stops_applied"), ("rx_segment", "rx_segments"), ("first_rx_block", "rx_first_blocks"), ("rx_stop_untimed", "rx_stops_untimed"), ("rx_stop_late", "rx_stops_late")];

/// The `stats` counter of a `timing` row that is counted, by its `what`.
pub(crate) fn timing_stat(row: &Json) -> Option<&'static str> {
    let what = row["what"].as_str()?;
    TIMING_COUNTED.iter().find(|(name, _)| *name == what).map(|(_, stat)| *stat)
}

/// The kind of a `timing` row: its `what`.
pub(crate) fn timing_key(row: &Json) -> RowKey {
    row["what"].as_str().map_or_else(|| RowKey::kind(OTHER), RowKey::kind)
}

/// The kind of an `applied` row: its `key`.
pub(crate) fn applied_key(row: &Json) -> RowKey {
    row["key"].as_str().map_or_else(|| RowKey::kind(OTHER), RowKey::kind)
}

/// The kind of a `switches` row: one kind (a row names no stream).
pub(crate) fn switch_key() -> RowKey {
    RowKey::kind("switch")
}

/// The kind of a `rejected` row: its `call`; else its `kind` and the rule id its `reason` starts with (a reason carries device text, so never the whole of it);
/// else the name of the field that identifies it.
pub(crate) fn rejected_key(row: &Json) -> RowKey {
    if let Some(call) = row["call"].as_str() {
        return RowKey::kind(call);
    }
    if let Some(kind) = row["kind"].as_str() {
        return match row["reason"].as_str().and_then(rule_id) {
            Some(id) => RowKey::kind(format!("{kind}:{id}")),
            None => RowKey::kind(kind),
        };
    }
    ["thread", "leaked", "event_not_emitted", "burst_tracker", "clock_not_ended", "clock_not_registered"]
        .into_iter()
        .find(|field| row.get(field).is_some())
        .map_or_else(|| RowKey::kind(OTHER), RowKey::kind)
}

/// The kind of an `async` row: its `code`, a flush's acknowledgement apart (`BurstAck:flush`, so a flood of ordinary ones cannot hide the recovery's evidence).
/// `booked_ack`: the row acknowledges the end of a booked burst of the row's `stream`, whose kind is `BurstAck:s<k>`.
pub(crate) fn async_key(row: &Json, booked_ack: bool) -> RowKey {
    match row["code"].as_str() {
        Some("BurstAck") if row["tx_flush"] == true => RowKey::kind("BurstAck:flush"),
        Some("BurstAck") if booked_ack => row["stream"].as_u64().map_or_else(|| RowKey::kind("BurstAck"), |k| RowKey::stream(Some("BurstAck"), k as usize)),
        Some(code) => RowKey::kind(code),
        None => RowKey::kind(OTHER),
    }
}

/// The key of a burst record of transmit stream `k`: its kind is the stream, `s<k>`; a repeat's intermediate part (a record a later resume closed) is
/// `resumed_part:s<k>`.
pub(crate) fn burst_key(k: usize, intermediate_part: bool) -> RowKey {
    RowKey::stream(intermediate_part.then_some("resumed_part"), k)
}

/// Everything the threads record; written to the sections at `cleanup` (UR-30).
pub(crate) struct Records {
    pub applied: Bounded,
    pub bursts: Bounded,
    pub device_async: Bounded,
    pub rejected: Bounded,
    /// A Replay stream's `upload`, `issue` and `end` rows (UR-28d), each kind bounded on its own.
    pub replay: Bounded,
    pub switches: Bounded,
    /// The id of the newest switch whose row was kept: a later one has none (RM-42), and settling it searches no row.
    pub newest_kept_switch: Option<ActionId>,
    pub timing: Bounded,
    /// One row per segment of a stream, kinds `rx:s<k>` and `tx:s<k>` (RM-43, UR-30): written when a prune hands the segment back and for the rest at the stop.
    pub segments: Bounded,
    pub stats: BTreeMap<&'static str, i64>,
    /// The frequency each receive channel last read back, for its segment's clock (RM-45); no section holds it, `applied`'s rows being bounded.
    pub rx_frequency_hz: BTreeMap<usize, f64>,
    /// N, the binding's `record_rows_per_kind` (UR-5): also the most Kernel bursts one device burst names past its first (UR-28).
    pub rows_per_kind: usize,
}

impl Default for Records {
    fn default() -> Self {
        Records::with_limit(DEFAULT_RECORD_ROWS)
    }
}

impl Records {
    pub fn with_limit(rows_per_kind: usize) -> Records {
        let stats = [
            "rx_blocks",
            "rx_samples",
            "rx_overflows",
            "rx_errors",
            "rx_off_lattice",
            "rx_overlapping",
            "rx_before_origin",
            ezsdr_radio::rx_link::DISCARDED_STAT,
            "link_drops_seen",
            "tx_bursts",
            "tx_samples",
            "tx_errors",
            "tx_resumes",
            "tx_gap_samples",
            "tx_late_unnamed",
            // The outcome counters of what a bounded row alone told start at 0 too (UR-30, owner 2026-12-12).
            "tx_switches_applied",
            "tx_switches_cancelled",
            "tx_switches_uncertain",
            "tx_stops_applied",
            "rx_stops_applied",
            "rx_segments",
            "rx_first_blocks",
            "rx_stops_untimed",
            "rx_stops_late",
        ]
        .into_iter()
        .map(|name| (name, 0))
        .collect();
        Records {
            applied: Bounded::new(rows_per_kind),
            bursts: Bounded::new(rows_per_kind),
            device_async: Bounded::new(rows_per_kind),
            rejected: Bounded::new(rows_per_kind),
            replay: Bounded::new(rows_per_kind),
            switches: Bounded::new(rows_per_kind),
            newest_kept_switch: None,
            timing: Bounded::new(rows_per_kind),
            segments: Bounded::new(rows_per_kind),
            stats,
            rx_frequency_hz: BTreeMap::new(),
            rows_per_kind,
        }
    }

    /// A `switches` row for the Action `id` (RM-37): kept while the kind has budget, else only counted.
    pub fn push_switch(&mut self, id: ActionId, row: Json) {
        if self.switches.push_kept(switch_key(), row) {
            self.newest_kept_switch = Some(self.newest_kept_switch.map_or(id, |kept| kept.max(id)));
        }
    }

    /// Every section the Module writes from these records, with `record_bound`, from one borrow: the rows and the count of what was left out agree.
    pub fn written(&self) -> Vec<(&'static str, Json)> {
        let mut omitted = serde_json::Map::new();
        for (section, rows) in [
            ("applied", &self.applied),
            ("bursts", &self.bursts),
            ("async", &self.device_async),
            ("rejected", &self.rejected),
            ("switches", &self.switches),
            ("timing", &self.timing),
            ("segments", &self.segments),
            ("replay", &self.replay),
        ] {
            if !rows.omitted().is_empty() {
                omitted.insert(section.to_owned(), json!(rows.omitted()));
            }
        }
        let mut sections = vec![
            ("applied", Json::Array(self.applied.to_vec())),
            ("bursts", Json::Array(self.bursts.to_vec())),
            ("async", Json::Array(self.device_async.to_vec())),
            ("rejected", Json::Array(self.rejected.to_vec())),
            ("switches", Json::Array(self.switches.to_vec())),
            ("timing", Json::Array(self.timing.to_vec())),
            ("segments", Json::Array(self.segments.to_vec())),
            ("stats", json!(self.stats)),
            ("record_bound", json!({ "omitted": omitted })),
        ];
        // Only a Run that booked a Replay repeat has the section.
        if !self.replay.is_empty() || !self.replay.omitted().is_empty() {
            sections.push(("replay", Json::Array(self.replay.to_vec())));
        }
        sections
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(name: &str) -> RowKey {
        RowKey::kind(name)
    }

    // B9
    #[test]
    fn records_written_builds_every_section_and_record_bound_from_one_borrow() {
        let mut records = Records::with_limit(3);
        for i in 0..5 {
            records.timing.push(kind("tx_resume"), json!({ "what": "tx_resume", "i": i }));
        }
        for i in 0..4 {
            records.device_async.push(kind("Underflow"), json!({ "code": "Underflow", "i": i }));
            records.bursts.push(burst_key(0, true), json!({ "i": i }));
        }
        for i in 0..5 {
            records.rejected.push(kind("tx_burst:UR-22"), json!({ "i": i }));
            records.segments.push(ezsdr_radio::records::RowKey::stream(Some("rx"), 0), json!({ "i": i }));
        }
        for i in 0..10 {
            records.applied.push(applied_key(&json!({ "key": "tx0.gain_db" })), json!({ "i": i }));
            records.switches.push(switch_key(), json!({ "i": i }));
        }
        let written: BTreeMap<_, _> = records.written().into_iter().collect();
        assert_eq!(written.keys().copied().collect::<Vec<_>>(), ["applied", "async", "bursts", "record_bound", "rejected", "segments", "stats", "switches", "timing"]);
        for section in ["applied", "async", "bursts", "rejected", "segments", "switches", "timing"] {
            assert_eq!(written[section].as_array().unwrap().len(), 3, "{section} is its first 3 rows");
        }
        assert_eq!((written["applied"].as_array().unwrap().len(), written["switches"].as_array().unwrap().len()), (3, 3), "applied and switches are bounded too");
        assert_eq!(
            written["record_bound"],
            json!({ "omitted": { "timing": { "tx_resume": 2 }, "async": { "Underflow": 1 }, "rejected": { "tx_burst:UR-22": 2 }, "bursts": { "resumed_part:s0": 1 }, "applied": { "tx0.gain_db": 7 }, "switches": { "switch": 7 }, "segments": { "rx:s0": 2 } } })
        );
        let clean: BTreeMap<_, _> = Records::with_limit(7).written().into_iter().collect();
        assert_eq!(clean["record_bound"], json!({ "omitted": {} }), "a clean Run still writes record_bound");
    }

    // K1
    #[test]
    fn key_async_by_code_with_booked_acks_per_stream() {
        let row = |code: &str| json!({ "code": code, "tick": 1, "channel": 0, "stream": 0 });
        assert_eq!(async_key(&row("Underflow"), false), kind("Underflow"));
        assert_eq!(async_key(&row("TimeError"), false), kind("TimeError"));
        assert_eq!(async_key(&row("SeqError"), false), kind("SeqError"));
        assert_eq!(async_key(&row("Other(7)"), false), kind("Other(7)"));
        assert_eq!(async_key(&row("BurstAck"), true), RowKey::stream(Some("BurstAck"), 0), "a booked burst's ack is bounded per stream");
        let on_stream_3 = json!({ "code": "BurstAck", "tick": 1, "channel": 0, "stream": 3 });
        assert_eq!(async_key(&on_stream_3, true), RowKey::Stream("BurstAck:s3".to_owned()));
        assert_eq!(async_key(&row("BurstAck"), false), kind("BurstAck"), "a resume's close or an unmatched ack");
        let flush = json!({ "code": "BurstAck", "tick": 1, "channel": 0, "stream": 0, "tx_flush": true });
        assert_eq!(async_key(&flush, false), kind("BurstAck:flush"));
        assert_eq!(async_key(&flush, true), kind("BurstAck:flush"), "a flush ack matches no entry, whatever the caller thinks");
        let flagged = json!({ "code": "Underflow", "tx_flush": true });
        assert_eq!(async_key(&flagged, false), kind("Underflow"), "only a flush's BurstAck is keyed apart");
    }

    // K2
    #[test]
    fn key_timing_by_what_and_the_five_counted_names() {
        let row = |what: &str| json!({ "what": what });
        assert_eq!(timing_key(&row("tx_resume")), kind("tx_resume"));
        for (name, stat) in
            [("tx_stop_applied", "tx_stops_applied"), ("rx_segment", "rx_segments"), ("first_rx_block", "rx_first_blocks"), ("rx_stop_untimed", "rx_stops_untimed"), ("rx_stop_late", "rx_stops_late")]
        {
            assert_eq!(timing_key(&row(name)), kind(name), "no timing row is exempt: {name}");
            assert_eq!(timing_stat(&row(name)), Some(stat), "{name} is counted where it is written");
        }
        assert_eq!(timing_stat(&row("tx_resume")), None);
        for name in ["rx_error", "ref_locked_failed", "time_read_failed", "rx_restart", "rx_block_refused", "device_lost", "clock_lost"] {
            assert_eq!(timing_key(&row(name)), kind(name), "every kind is bounded: {name}");
        }
        assert_eq!(timing_key(&json!({ "at": 1 })), kind("other"));
    }

    // K3
    #[test]
    fn key_rejected_by_call_then_kind_and_rule_then_field() {
        assert_eq!(rejected_key(&json!({ "call": "tx_flush", "attempt": 2 })), kind("tx_flush"));
        for call in ["tx_async", "tx_close", "set_thread_priority"] {
            assert_eq!(rejected_key(&json!({ "call": call })), kind(call));
        }
        assert_eq!(rejected_key(&json!({ "kind": "tx_burst", "reason": "UR-22: a send; burst not resumed" })), kind("tx_burst:UR-22"));
        assert_eq!(rejected_key(&json!({ "kind": "stop", "reason": "UR-26: the Stop target" })), kind("stop:UR-26"));
        assert_ne!(rejected_key(&json!({ "kind": "tx_burst", "reason": "UR-21: x" })), rejected_key(&json!({ "kind": "tx_burst", "reason": "UR-22: x" })));
        assert_eq!(rejected_key(&json!({ "kind": "tx_burst", "reason": "EOB close accepted 1 of 2 samples" })), kind("tx_burst"));
        assert_eq!(rejected_key(&json!({ "kind": "tx_burst", "reason": "device said UR-22 inside" })), kind("tx_burst"), "the id counts only at the start");
        let keys: std::collections::BTreeSet<RowKey> = (0..200).map(|n| rejected_key(&json!({ "kind": "stop", "reason": format!("UR-26: the device said {n}") }))).collect();
        assert_eq!(keys.len(), 1, "device text makes no new kind");
        for field in ["thread", "leaked", "event_not_emitted", "burst_tracker", "clock_not_ended", "clock_not_registered"] {
            assert_eq!(rejected_key(&json!({ field: "x", "error": "y" })), kind(field));
        }
        assert_eq!(rejected_key(&json!({ "something": 1 })), kind("other"));
    }

    // K5
    #[test]
    fn cardinality_a_flood_of_new_kinds_cannot_grow_a_section_without_bound() {
        let mut timing = Bounded::new(5);
        for n in 0..10_000 {
            let row = json!({ "what": format!("w{n}") });
            timing.push(timing_key(&row), row);
        }
        assert!(timing.len() <= 65 * 5 && timing.omitted().len() <= 65, "{} rows, {} kinds omitted", timing.len(), timing.omitted().len());
        let mut asyncs = Bounded::new(5);
        for n in 0..1_000 {
            let row = json!({ "code": format!("Other({n})") });
            asyncs.push(async_key(&row, false), row);
        }
        assert!(asyncs.len() <= 65 * 5 && asyncs.omitted().len() <= 65);
    }
}
