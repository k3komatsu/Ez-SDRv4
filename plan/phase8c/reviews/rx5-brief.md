# RX-5 brief — receive Replay from Python

Base: `f2b18fbc` (branch `work/rx5`). Design: `plan/phase8c/02-rx-replay.md` §4.2, §4.4, §14.1, owner decisions Q3, Q4, v2-1, v2-5, and "RX-4 の着地".
Risk: **not risky** (AGENTS §9: no queue, deadline, identity, lifecycle, FFI or fake/hardware boundary changes; the Providers are not changed). No test plan. One implementer, one review by Opus + Neon, then Astra at the step's end.

## What the user gets

```python
with ezsdr.connect(profile, rx={0: ezsdr.Stream([0, 1], sample_rate=200e6)}) as sdr:   # selector: "rx_replay": true
    t = sdr.after(0.1)
    sdr.rx.start(at=t, samples=20_000_000)
    x = sdr.rx.capture(20_000_000, at=t)
```
No `timeout=`, no feed arithmetic, no block lost at the recorder's link.

## Changes

### 1. Server: `connected.envelopes`
- `Response::Connected` gets `envelopes: BTreeMap<String, serde_json::Value>` with `#[serde(default)]`, as `streams` and `channels` have: one entry per Provider radio of the profile, the document of `RadioEnvelope`, equal to the one its Provider records in the Manifest.
- Made from the binding alone, before any device opens, beside `catalogue::channel_counts`: one function `catalogue::descriptions(&BindingProfile) -> Result<BTreeMap<String, ezsdr_radio::channels::Description>, String>`. `channel_counts` is then read from it if that is a deletion; otherwise leave it.
  - Mock: `MockRadio::from_binding(binding)` holds the description (`profile`); give it a `pub fn description(&self)`.
  - UHD: `parse_binding` holds `block_len` and `layout`; add a `pub fn` beside `check_binding` that returns `channels::Description::new(&layout, block_len)`. `UhdRadio::from_binding` builds the same value (`provider/mod.rs:352`).
- Regenerate `schemas/server/reply_frame.v1.json` with `EZSDR_UPDATE_SCHEMAS=1` as the schema test says. No version bump, no `SCHEMA_CHANGELOG.md`.

### 2. Server: a receive Replay recorder's feed is long enough
- In `connect`, after the profile parsed and before `assemble`: for every binding with a `feed` whose `port.component` is a radio with `rx_replay` terms and whose port is one of its receive ports (`rx<k>`, `rx<k>_sc16`), the feed's `capacity` becomes `max(capacity, 2 * ceil(rx_readout_chunk_samples / block_len))`, both numbers from that radio's `Description`. Write it into the profile document the Run is built from, so `connected.profile` and the Manifest show the capacity in force.
- Only a Session's `feed`. Not: a Spec Run's `outputs[]`, a `session_spec`'s links, a host radio's feed, a feed from a component's port. A capacity already larger is kept.
- Put the number in `ezsdr-radio` as one method on `Description` (for example `rx_feed_capacity() -> Option<u32>`, `None` without receive Replay). The hardware test helper in `crates/ezsdr-radio-uhd/tests/` that computes the same number uses it.
- Why the server and not the client: the chunk and `block_len` live there, and a raw-protocol client gets it too.

### 3. Python: `Rx.start(at=None, *, samples=None, frequency=…, …)`
- `samples` is checked before anything is sent, with the other checks: an `int` or numpy integer, not a bool, 1 to 2^63 - 1; else `Error("EA-16: samples …")`. Sent as `params: {"radio.rx.samples": int(samples)}`; `None` sends `params: {}` as now. It works on a host radio too.
- The maximum, the alignment and "needs samples" stay the Provider's refusals (`Rejected`); do not repeat them in the client.
- Docstring: a segment with `samples` ends by itself, and a finite segment does not make the stream streaming, so a further `start` is accepted and queued; on `rx_replay` nothing is recorded until such a start, and samples come after the record has been read out.

### 4. Python: the default timeout on a receive Replay radio (Q4)
- `Session` keeps `connected.get("envelopes", {})` in a private attribute. `Output._timeout` with no `timeout` given:
  - host radio: `n / rate + 1`, unchanged.
  - receive Replay radio (`envelope["replay"]["rx"]` present): `readout(k) = rx_readout_fixed_ns / 1e9 + k * channels * 4 / rx_readout_bytes_per_s`; the default is `max(n / rate + readout(n) + 1, (owed - now) / root_rate + 1)`, where `owed` is the root instant by which this client's last booked segment has been read out (absent: only the first term).
- `Rx.start(samples=…)` on such a radio, once **admitted**, books: `begin = max(at if on the primary root, now, the stream's own owed)`, `end = begin + samples / rate`, `owed(radio) = max(end, owed(radio)) + readout(samples)`; the stream's own owed is that same value. (The radio reads one segment at a time in booking order, RM-40; a stream's next segment waits for its own readout.) Keep it as one small dict on the Session. Integer or `Fraction` arithmetic on ticks; seconds only at the end.
- A `stop()` does not shorten `owed`: `shortcut:` comment; it only makes a capture that will never fill wait longer. Waits the client cannot know (a Spec's schedule, raw submits) are not in it; `timeout=` wins.
- Update the docstrings of `result`, `capture` where they say `n / rate + 1`.

### 5. Example `python/examples/replay_capture.py` (EA-19)
- About 50 lines in the style of `timed_loopback.py`: two receive channels at 200 MS/s into the device memory, a marker (chirp) sent from the **host** transmitter of the same radio on one channel at the same instant, `start(at=t, samples=n)`, `capture(n, at=t)`, correlate, print where the marker lies and how long the readout took. On the Mock the profile is `_common.profile(...)` with the radio's selector given `"rx_replay": true` and `"link_gbps": [10]` (look at the default profile's selector for the two-channel layout); on hardware `EZSDR_PROFILE` is used as written, so say in the docstring what its selector needs, and that it transmits.
- `n`: 2 ms at 200 MS/s in the quick test, 20 ms otherwise. A test in `test_examples.py`; a paragraph in `python/examples/README.md`.

### 6. Specs and KL
- `design/16-easy-api.md`: the `connected` row; new rules **EA-10e** (envelopes; the feed's capacity) and **EA-17h** (the default timeout); the `start` row of EA-16; EA-17's statement of the default; EA-19; the test table; one `Changes` row dated 2026-12-23. Format of the file: normative text, then `*Test:*`/`*Checked by*`. Never renumber.
- `KNOWN_LIMITATIONS.md` KL-64: the title loses "and the Python API cannot start it yet"; the bullet on starting a segment says Python too (`Rx.start(samples=…)`) and the default `timeout`; the feed bullet says a Session's recorder feed is lengthened at `connect`, and that a Spec Run's output and a graph link are the user's to size; the Workaround accordingly. Keep every other bullet word for word.
- `grep -rn "RX-5\|cannot until" design KNOWN_LIMITATIONS.md python crates` for other stale lines.

## Tests (each shown failing without its change)

| Test | Where | Asserts |
|---|---|---|
| `ea_10e_connected_gives_each_radio_its_envelope` | `ezsdr-server/tests/protocol.rs` | Mock host radio, Mock `rx_replay` radio, UHD on the FakeDevice with `rx_replay`: `envelopes[radio]` equals the envelope section of the finished Run's Manifest, value for value; a radio only |
| `ea_10e_a_receive_replay_feed_is_lengthened` | same | 10 GbE at `block_len` 2 000 → 264, at 256 → 2 048; 1 GbE at 2 000 → 66; a feed of 5 000 stays 5 000; a host radio's 64 stays 64; `tx_replay` only stays 64; `connected.profile` and the Manifest's binding section both show it. All numbers distinct |
| `ea_10e_a_component_s_feed_is_left` | same, or the example server's tests | a recorder fed from a component's port keeps its capacity on an `rx_replay` radio |
| `rm_40_the_feed_a_receive_replay_radio_needs` | `ezsdr-radio/tests/replay.rs` | the method's values at the two links and three block lengths, a non-dividing one included; `None` for host, transmit-only and ideal |
| `test_ea_16_start_samples_is_checked_before_anything_is_sent` | `python/tests/test_easy_api.py` (mocked connection, as `StartValues`) | `True`, `0`, `-1`, `1.5`, `"8"`, `2**63` raise `Error` with no request sent, given with a `frequency` too; `np.int64(8)` and `8` send `{"radio.rx.samples": 8}` with a JSON int; `None` sends `{}` |
| `test_ea_16_a_finite_segment_on_a_host_radio_ends_itself` | same, Mock | after `stop()`, `start(at, samples=5000)`, `capture(5000)` whole; a second `start` without a `stop` between is admitted |
| `test_ea_17h_a_receive_replay_capture_needs_no_timeout` | same, Mock `rx_replay` | a record whose record time plus readout is over `n / rate + 1` s (choose rate and `n` so; say the numbers in a comment) is captured whole with no `timeout`; it raises `CaptureTimeout` with the old formula |
| `test_ea_17h_the_default_timeout_counts_what_is_booked` | mocked connection | exact values: one segment; two on one stream; two on two streams of one radio (different `samples`, rates and channel counts); a rejected start books nothing; an `at` in the future; `timeout=` wins; a host radio's unchanged |
| `test_ea_17h_two_queued_segments_are_both_captured` | Mock `rx_replay` | two starts, two requests, both whole with no `timeout` |
| the example | `test_examples.py` | the marker lies at the expected sample on the Mock |

Test habits that cost review rounds in RX-3 and RX-4: give every index, channel, rate and count a different value; assert that the case under test was reached, never skip silently; no dependence on wall time.

Mutation rows (`plan/maintenance/tools/mutations.json`, ids `RX5-1…`) for every new Rust branch: the `max` with the given capacity, the factor 2, the rounding up, the port test, the `rx_replay` test, the envelope's source. Follow the rows of `RX4-*`. If the list holds rows on Python files, add rows for the two terms of the timeout and the `owed` arithmetic too.

## Not in this step
A faster readout, a paced delivery, a client-side check of max/align, `next_at` on a receive Replay stream (it needs a running SampleClock), anything in the Providers.

## Bench after review (orchestrator)
1. `hw_8c_rx_replay_module` on a quiet host (RX-4's remainder).
2. The Python snapshot through the real recorder (R3b): 200 MS/s × 1 and × 2 ports, memory and file (`keep=True`), `block_len` 2 000 and 256: whole captures, link drops 0, no `timeout`.
3. The example on the 30 dB loopback of slot A (re-confirm on a new day).
4. R7's remainder: kill while recording, then a transmit Replay Run, and the reverse.
5. R8: the link cut (`drop`, macvlan) during a record and during a readout: `DEVICE_LOST`, an ended Run, no hang.
Not possible with today's wiring: 1 GbE.
