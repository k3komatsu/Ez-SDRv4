# Pre-freeze review — Radio and UHD (specs 07, 18; `ezsdr-radio`, `ezsdr-radio-uhd`, `schemas/radio`)

Reviewer: Fable. Read-only; nothing built or run. All paths are relative to the review copy `pf/src`.
"VERIFIED" = I read the code or schema that decides it. "INFERRED" = follows from spec text or from code I read only in part.

The one-paragraph picture: the per-channel key model (`radio.{rx,tx}.c<n>.*`, `radio.{rx,tx}.s<k>.sample_rate_hz`, stream membership by key) is sound and survives a B210, an N310 and an X410. What will hurt is around it: (1) the radio Vocabulary's thirteen document schemas freeze in shape together with the Kernel although every one of them is closed and the spec calls their growth "additive"; (2) three capabilities promise something the system does not deliver today (retune phase, path delay, transmit throughput); (3) spec 07 and the `ezsdr-radio` crate state X300 packet mechanics as rules for "every radio Provider", so the first author of a second radio edits the Vocabulary, not a Module.

---

## Findings

### RF-1 — The radio document schemas freeze with the Kernel, and none of them can grow
- **Question:** 3 (hurts once frozen). **Before the freeze.**
- **Evidence (VERIFIED):** `crates/ezsdr-radio/tests/radio_model.rs:613` passes `ezsdr_kernel::schema::FROZEN` to `check_committed`, the same constant the Kernel's own freeze test uses (`crates/ezsdr-kernel/src/schema/freeze.rs:9`, "Set at the freeze, never back"). OV-12 (`design/00-documents-and-crates.md:25`): after the freeze a committed `*.v1.json` is immutable in shape, a change makes `*.v2.json`, "and the older major is refused". All thirteen files in `schemas/radio/` have `additionalProperties: false`; `envelope.v1.json` requires exactly five `timing` members and exactly the X300's five/four Replay terms; the enums are closed (`TimeErrorOutcome` 6 members, `TxUnderflowCause` 3, `RxOverflowCause` 2, `ClockReference` 1).
- **Contradicted promise:** RM-22 (`design/07-radio-model.md:272`) says of `ClockReference { Frequency }`: "`time` is additive when a Provider monitors its PPS". Decision R3 (`:470`): "A new envelope value is an additive capability key". Under OV-12 neither is additive: a new enum member or a new optional member is a change of shape. The files' own history shows how often they grow (`late_at_device`, `late_radiated`, cause `device`, `resumes_at`, `rx_unread_payload`, the `replay` object, `rx_start_lead_ns`/`tx_in_flight_ns` replacing older timing members, RM-20).
- **Scenarios:** (a) an N310 Provider needs one more timing term (its own Stop tail): `envelope.v2.json`, and every reader of v1 Manifests is on a refused major. (b) PPS monitoring adds `reference: "time"`: `clock_lost_payload.v2.json`. (c) a B210 has no Replay and other buffer terms; an X410 Replay has other port/word terms: the `replay` object's required names (`tx_stop_held_samples`, `tx_issue_lead_ns`, `tx_prepare_ns`) are an X300 block's.
- **Smallest change:** decide before the freeze that OV-12's immutability covers Kernel schemas (and, if wanted, user-written sections) and that a Vocabulary's Manifest documents version with their Vocabulary: give the Vocabulary freeze tests their own flag (one constant per crate, or `false` at the three Vocabulary call sites) and one sentence in OV-12. If the owner prefers to freeze them, then at least: drop `measurement.v1.json` from the frozen set (RF-9), and make the envelope's `timing`/`replay` open maps.
- **Cost:** a Manifest reader cannot treat radio payloads as closed forever (it must tolerate a new member within a Vocabulary major). One constant, one rule sentence, no behaviour change.
- **Sure:** VERIFIED (flag, schemas, rule text). That the owner intends Vocabulary schemas to be frozen at all: not established; the brief says Vocabulary "can still change".

### RF-2 — `RfEnvelope` is a user-written, closed document with one gain limit for every channel
- **Question:** 3, 4. **Before the freeze** (same OV-12 mechanism; and it is the one radio document users write by hand into their BindingProfiles).
- **Evidence (VERIFIED):** `crates/ezsdr-radio/src/lib.rs:313-347`: `deny_unknown_fields`; `max_gain_db: Option<f64>` (one number, "applies to every transmit channel", RM-19); `tx_enabled` is `bool | [bool]`; bands are not per channel. Vision §52 (`design/vision/09-provenance-validation-and-ownership.md:78-83`) draws `max_gain_db | max_power_dbm per channel`. The check is run per fragment with the one section (`lib.rs:362-385`), so two radios in one profile share one envelope.
- **Scenario:** a bench with a UBX on c0 behind a 30 dB amplifier and an LFTX on c1, or two radios of which only one has an antenna. The site needs "c0 at most 5 dB, c1 unrestricted". Today: one number. After the freeze: `rf_envelope.v2.json`, and every existing profile's section is a refused major.
- **Smallest change:** `max_gain_db: num | [num]`, read like `tx_enabled` (index = logical transmit channel). Nothing else; per-channel bands and dBm can wait if RF-1 is adopted (then this can follow, additively).
- **Cost:** ~20 lines in `check_numbered_configuration`, one schema regeneration, two tests.
- **Sure:** VERIFIED for the shape; the need is a judgment.

### RF-3 — A USRP binding with a transmit channel and no `radio.rf_envelope` section radiates at a default 1 GHz
- **Question:** 4 (wrong result without an error). **Before v4.0** (adding a refusal after users exist breaks their scripts).
- **Evidence:** `RfEnvelopeCheck::check` receives a present section only (`lib.rs:362`; `rm_01`: "`checks.run` on a present `radio.rf_envelope` section runs the check") — VERIFIED. RM-30: an unconstrained key takes the Provider's default; the UBX/OBX default frequency is 1 GHz, CBX 2.45 GHz (`crates/ezsdr-radio/src/x3xx.rs:199-203`), transmit gain 0, antenna `TX/RX` — VERIFIED. `python/examples/minimal.py` is `ezsdr.connect(rx={0: [0]}, tx={0: [0]})` then `sdr.tx.repeat(x)`: no frequency, no gain. That a real profile without the section reaches the device unrefused end to end: INFERRED (spec 18 names no refusal for it; I found none in `ezsdr-radio-uhd/src` by search).
- **Scenario:** the student's first loopback. They copy `minimal.py`, point `EZSDR_PROFILE` at a USRP profile written from the README, forget the section (it is optional), and the cable is not yet on. The X310 transmits a tone at 1 GHz (960–1215 MHz is aeronautical radionavigation) with nothing in the Manifest saying a default was used for an emission.
- **Smallest change (one of, owner's choice):** (a) on a profile other than `ideal`, a transmit channel that is in a stream has no default frequency: `coerce` refuses `radio.tx.c<n>.stream ≥ 0` when the request does not constrain `radio.tx.c<n>.frequency_hz` ("set the transmit frequency"); or (b) the UHD Module refuses, at `from_binding`/`check_binding`, a layout with a transmit element when the profile carries no `radio.rf_envelope`. (a) is Mock-parity-clean and needs no access to the environment section.
- **Cost:** examples and tests that transmit on `x3xx` defaults must name a frequency; `minimal.py` runs on the default (simulation) profile and would too. Owner decision (user-visible refusal).
- **Sure:** defaults and the absent-section path VERIFIED; hardware end-to-end INFERRED.

### RF-4 — `phase_behavior_on_retune: random_unless_timed_tune` is declared, but no timed tune exists
- **Question:** 2, 4. **Before v4.0** (weakening a declared capability later is not additive; a Spec that constrains it would start failing `validate`).
- **Decision and premise:** design 33 D13 / RM-9 / UR-9: declare per channel what a timed tune would give. Premise at the time: `frequency_hz` was `hardware_timed`. Note 47 then made it `cold` and withdrew UR-24.
- **What contradicts it today (VERIFIED):** UR-9: "No timed setting reaches the device". The only users of `uhd_usrp_set_command_time` for a tune are `tune_dsp`/`tune_auto`, documented "bench probes only" (`crates/ezsdr-radio-uhd/src/uhd.rs:824-857`); a schedule or `set(..., at=)` of a channel value is refused by the Provider (RM-21, RM-27). KL-3/KL-32 say it outright: "a timed retune has no form today". Yet `x3xx.rs:193` declares `random_unless_timed_tune` for UBX/OBX and `:336` for Basic/LF, and Vision §8's example (`design/vision/02-spec-binding-and-compilation.md:28-31`) has a four-channel Spec *require* that value.
- **Scenario:** the researcher writing a 4-channel coherent receive Spec copies the Vision example, `validate` passes ("the radio offers the phase behaviour I asked for"), and every Session start and every `start_rx` gives four fresh random phases. No error; the guarantee they matched on cannot be invoked.
- **Missing option:** declare what the system delivers. `measurement.rs`'s `Guarantee` rule already orders `random < random_unless_timed_tune < deterministic` and accepts a profile weaker than the device.
- **Smallest change:** declare `random` for every `x3xx` board until a timed tune has a form (then strengthening it is additive); fix the Vision example. Keep the three-value enum.
- **Cost:** `x3xx.rs` two lines, MR-34 text, the `ur_09_*`/`rm_29_*` expected values, the Vision example. Nothing a user can do today is lost.
- **Sure:** VERIFIED.

### RF-5 — `path_delay_samples` is declared exact (45, every board, every rate) and is known to be wrong
- **Question:** 2, 4. **Before v4.0** (removing or redefining a capability key later is a Vocabulary major).
- **Evidence (VERIFIED):** RM-23: "a channel's fixed path delay, in samples of its stream's current rate", `One(Int)`. `x3xx.rs:209-211`: transmit 45, receive 0 for every board. RM-35 compares it with rule `Equal` (`p = m`). KL-16 (`KNOWN_LIMITATIONS.md:269`): the X300's measured loop delay "was 35, 44, 44 and 36 samples at 400 k, 500 k, 1 M and 2 MS/s", and "the capability `path_delay_samples` stays 45". The committed measurement records mark both keys `unmeasured` (`crates/ezsdr-radio/measurements/2026-11-30-347D541-a-ubx.json:729, 1539`). No file in `ezsdr-radio-uhd/src/provider` or `python/ezsdr` reads the key.
- **Premise that fails:** that the delay is a constant number of samples. A fixed analog/FIFO time plus a rate-dependent filter delay is not an integer-samples constant; the unit chosen cannot hold the truth.
- **Scenario:** the timed-loopback researcher subtracts `radio.tx.c0.path_delay_samples` to align; at 2 MS/s they are 9 samples off, silently. `examples/env/*.json` already bake in `"radio_path_delay_samples": 45` as the expectation.
- **Smallest change:** withdraw the key from the Vocabulary before v4.0 (the Mock keeps its `sim.radios.*.loop_delay_samples` and its `applied` record, which are simulation's own); bring delay back with the CalibrationArtifact that RM-23 already defers to. If the owner wants to keep a key: rename it `nominal_path_delay_samples` and move it to `NotCompared`.
- **Cost:** one row of RM-27, RM-23, the Mock's use of the declared value as its default, example `expect` blocks. A user loses a number that is wrong on hardware.
- **Sure:** VERIFIED.

### RF-6 — X300 packet mechanics are Vocabulary rules and Vocabulary code, applied to every profile including `ideal`
- **Question:** 1, 3, 4 (author adding a radio). **Decide before the freeze, do after** (crate internals can follow; what the Vocabulary *promises* should not be read by users for a release and then withdrawn).
- **Evidence (VERIFIED):**
  - Spec 07 states as "Producer obligation" for every radio Provider: a closed device burst of 1–32 samples, padded to four, fronted by `g = max(3, ceil(15 µs × rate))`; "plus five samples" at a Stop; an EOB "of at least two samples per channel" (RM-15, RM-16, `design/07-radio-model.md:184-201`); "Every Provider and tool takes `w` from `ezsdr_radio::x3xx::rx_wait_ticks`" (RM-17, `:216`); the whole of RM-40 (DRAM words, 74 752 held samples, 256 KiB chunks).
  - Code: `crates/ezsdr-radio/src/staging.rs:19` `use crate::x3xx::PACKETS;` and `Bookings::accept` calls `predicted_front(&PACKETS, self.gap, …)` unconditionally (`:1721`, also `:419-478, 1748, 1793, 1854, 2220-2241`); `segment.rs:11-37` fixes `CLOSE_GAP`, `CLOSE_SAMPLES`; `replay.rs` reads `x3xx::REPLAY_*` directly. `Layout` is a closed enum `{ X3xx, Ideal }` (`channels.rs:44`), `Channel.element` is an `x3xx` slot/board, `Description.replay` is `x3xx::ReplayTxTerms`.
  - MockRadio arms the 15 µs gap for every transmit stream, with no test of the profile (`crates/ezsdr-mock-radio/src/lib.rs:3494`). So on `ideal` — whose `tx_in_flight_ns` is 0 and whose description says "timing values 0" — a burst booked right behind a 20-sample burst is still refused as overlapping. End-to-end on `ideal`: INFERRED from that call path (RM-15's "A zero window preserves the ordinary behavior" suggests the spec did not intend it).
- **Decision and missing option:** design 33 D5 (`plan/phase8/33-channels-and-streams.md:109-135`) chose "one profile name per motherboard family, values in `ezsdr_radio`" and rejected a profile per configuration, per-Module value tables, and a nested selector. The option not on the list: a description built from *data* (ranges, steps, antennas, rate set, packet rules) that a profile or a probe supplies. Its premise — a handful of boards on one bench — does not match "every USRP, used worldwide, none at hand".
- **Scenarios:** (a) the author of a B210 Provider must add a `Layout` variant, a board table and packet rules to the Vocabulary crate and amend RM-15/16/17/28/29, i.e. a Vocabulary release, to add a Module. (b) "a radio the project does not know, driven from ranges a probe wrote into the profile": `Description`'s fields are public and a hand-built one with `element: None` passes `coerce`/`violations` (RM-31 and RM-39 skip it), but `from_selector_with` and `UhdRadio::from_binding` refuse anything except `x3xx` 0.1.0 at 200 MHz (UR-5), and the booking record would still impose the X300's 32-sample/15 µs rule on it. (c) a simulation-only student on `ideal` meets KL-36's refusal for a reason that exists only on an X300.
- **Smallest change:** (1) text, before v4.0: in spec 07, head RM-15's constants, RM-16's `+5`, RM-17's `w` and all of RM-40 "profile `x3xx`" and state the Vocabulary rule in terms of a profile's `PacketRules`/terms (the function signatures already take `rules`); (2) code, can follow: `Bookings` takes its `PacketRules` and gap from the `Description` (None for `ideal`) instead of the `x3xx` static; (3) later, when a second radio arrives: a `Layout::Described` read from selector ranges. Do not build (3) now.
- **Cost:** (1) is relocation of text; (2) ~30 call sites in `staging.rs`, and `ideal` Mock behaviour changes (back-to-back short bursts accepted), which is a parity-visible change the owner decides.
- **Sure:** VERIFIED for spec text and code paths; `ideal` end-to-end INFERRED.

### RF-7 — Selector keys that do nothing: `image`, `links`, `master_clock_hz`; and the always-true board table
- **Question:** 1 (can go), 4 (two ways to say one thing). **Before v4.0** (users copy selectors into profiles; removing a key later breaks them, while adding one later is free).
- **Evidence (VERIFIED):** UR-5's own table: `image` "checked and used by nothing yet", `links` "checked and used by nothing yet", `master_clock_hz` "200 MHz is the only accepted value" (`design/18-uhd-radio.md` UR-5). Code: `channels.rs:179` checks the clock and drops it; `image` only chooses `link_gbps`'s default (`:192`); `Layout::X3xx { image, links }` have no reader outside the constructor. The server's own default profile writes `"image": ["hg"], "link_gbps": [10]` (`crates/ezsdr-server/src/catalogue.rs:300-303`) — an HG image with a 10 GbE link, the pair the default rule says does not go together. `x3xx::boards_compatible` returns `true` for every pair (`x3xx.rs:357`) and RM-28 spends four sentences on it.
- **Scenario:** KL-14: a user on the 10 GbE port is refused above 25 MS/s; the fix is `link_gbps`, but the profile also has `image` and `links: [2]`, both of which look like the fix and neither is.
- **Smallest change:** delete `image`, `links`, `master_clock_hz` from the selector (default `link_gbps` 1), delete `Image`, `boards_compatible` and their RM-28 text. Re-add `master_clock_hz` the day 184.32 MHz is supported.
- **Cost:** every profile and fixture that writes the three keys (unknown keys are refused); mechanical.
- **Sure:** VERIFIED.

### RF-8 — The Replay block's terms are `radio.` Vocabulary keys
- **Question:** 1, 3. **Can follow if RF-1 is adopted; otherwise before** (the `replay` object is in the frozen `envelope.v1.json`).
- **Evidence (VERIFIED):** nine of RM-4's twenty-two instance keys are Replay terms (`radio.perf.tx_upload_*`, `tx_prepare_ns`, `radio.timing.tx_stop_held_samples`, `tx_issue_lead_ns`, `radio.rx.record_*`, `radio.perf.rx_readout_*`); RM-40 is the longest rule of the Vocabulary and its values are one X300 image's (`x3xx.rs:445-514`). Replay is 23.4k of the UHD Module's ~70k source lines (`fake_replay*.rs`, `provider/replay/*`, `cpp/replay.*`, `ezsdr-radio/src/replay.rs`).
- **Scenario:** an X410's Replay (4 GiB, other word size, 100 GbE upload) or an N310 without one. Either the nine names are stretched to mean something else, or a second set appears beside them.
- **What a user gets from the feature:** the only continuous 200 MS/s transmit and gap-free 200 MS/s record on this host (KL-5). I would keep the feature. What can go is its place: the terms belong to the profile.
- **Smallest change:** name the nine keys under the Module's own namespace (`ext.ezsdr.radio.uhd.replay.*`, mirrored by the Mock's profile emulation) and take `replay` out of `RadioEnvelope`; the Vocabulary keeps only `repeat_max_samples`/`repeat_align_samples` and the two generic record limits. If that is too much before v4.0, do RF-1 and leave this.
- **Cost:** key renames across both Providers, `python/ezsdr/session.py`'s `_readout_seconds`, tests. Real work; hence "can follow".
- **Sure:** VERIFIED for the counts and locations; the judgment is mine.

### RF-9 — Vocabulary members with no producer or no reader
- **Question:** 1. **Before the shapes freeze** (each is cheap to delete now and permanent after).
- **Evidence (VERIFIED by search of `crates/`, tests excluded):**
  - `radio.TX_DISCONTINUITY`: registered kind, no Provider emits it (RM-10, RM-11: "none emits"); only tests and the Kernel's tracker name it.
  - `LateCommandPayload.key`: every construction is `key: None` (`provider/mod.rs:831`, `provider/rx.rs:630`, `provider/replay/rx.rs:673`, `ezsdr-mock-radio/src/lib.rs:3744`); it dates from timed parameter updates (UR-24, withdrawn).
  - `TimeErrorCause::UnclosedBurst`: one producer, MockRadio (`lib.rs:3133`); the UHD Module never emits it.
  - `radio.full_duplex`, `radio.hardware_time`: `true` in both layouts (`channels.rs:519-520, 541-542`); read only by the measurement comparison.
  - `radio.rx.block_len`: "informational" (RM-4), `NotCompared` (RM-35).
  - `radio.timing.startup_latency_ns`: "kept for parity with MR-3" (UR-9).
  - `schemas/radio/measurement.v1.json` (615 lines): the bench's record format, in the PO-7 frozen set (`lib.rs:915`).
- **Smallest change:** remove `key` from `LateCommandPayload`; take `measurement` out of `document_schemas()` (keep the type, it is a tool format); leave the two bools and `block_len` (cheap, plausibly useful for a half-duplex or host-timed radio); keep `TX_DISCONTINUITY` only if the link-fed transmit port is really the next step after the freeze, else remove with R9's reserved `tx` port.
- **Cost:** a schema regeneration and four constructors. A user loses nothing observable.
- **Sure:** VERIFIED.

### RF-10 — The transmit PerformanceEnvelope admits what the device was measured not to carry, and the comparison skips it on purpose
- **Question:** 2, 4. **Before v4.0** (lowering an admission limit later refuses Specs that passed).
- **Evidence (VERIFIED):** `x3xx::performance` declares 800 MB/s in both directions on 10 GbE (`x3xx.rs:436-439`). KL-5: host-fed transmit at 200 MS/s underflows on every measured configuration; 100 MS/s underflowed in 2 of 10 trials; two channels in one streamer "failed from 40 MS/s each". RM-35 puts `radio.perf.tx_bytes_per_s` in `NotCompared` and `rm_35_the_transmit_byte_rate_is_not_compared_and_a_row_for_it_is_refused` pins that a measured row for it is refused; KL-5's last line: "not compared against the profile's 800 MB/s".
- **Premise that fails:** AGENTS §3 "a Mock that accepts what an X310 rejects is a bug" and R7/§59 ("parity tests fail if Mock is looser than measured hardware"). Here both Providers admit 200 MS/s host transmit, MockRadio plays it cleanly, the X300 underflows. The one envelope value with a contradicting measurement is the one excluded from the check.
- **Scenario:** the researcher validates a 2 × 100 MS/s single-stream transmit in simulation, moves to hardware by changing the BindingProfile, and gets a repeat that "keeps dropping and resuming until it is stopped" (KL-13).
- **Missing option:** declare the measured value and compare it. Host transmit at 400 MB/s (100 MS/s) on 10 GbE is what the bench supports; `tx_replay` already bypasses the sum (RM-32) for those who need 200.
- **Smallest change:** `tx_bytes_per_s` 400 000 000 on 10 GbE; move the key from `NotCompared` to `UpperBound`. Per-streamer limits (the 2 × 40 MS/s case) stay a KL.
- **Cost:** a 200 MS/s host transmit is refused at `validate` with the Replay hint instead of underflowing; owner decision (limits).
- **Sure:** VERIFIED for values and the exclusion; that 400 MB/s is the right number is the owner's bench call.

### RF-11 — Spec 07 and spec 18 are no longer documents an author or a user can act on
- **Question:** 1, 4 (author adding a radio; "a refusal they cannot act on"). **Can follow**, but it is the reason RF-4, RF-5, RF-7 and RF-9 survived this long.
- **Evidence (VERIFIED):** spec 07 is 220 KB for a Vocabulary of 40 keys, 10 events and 3 verbs; spec 18 is 652 KB. RM-15, RM-37 and RM-40 are each a page-long paragraph of case law (abandons, halts, footprints, "cursor plus five") followed by 40–60 test names. The "Not in scope" header of spec 18 still lists "RFNoC Replay" while UR-2b…UR-39 specify it, and its Scope says "its refusal of Run-time parameter updates" while U6/UR-26 stage them.
- **Scenario:** the author adding a radio must find, inside RM-15, which sentences are obligations on *their* device (regions are refused at receipt; a Stop cancels unhanded bursts) and which are the X300's arithmetic. They cannot.
- **Smallest change:** none to behaviour. Split each of RM-15/16/37/40 into (a) the 5–10 line rule a second Provider must meet and (b) an `x3xx` annex holding today's text; fix spec 18's Scope/Not-in-scope lines. Same edit as RF-6 step (1).
- **Cost:** editorial; rule IDs stay.
- **Sure:** VERIFIED (sizes, header lines).

---

## The futures, tested against the shapes

| Future | Verdict | Why |
|---|---|---|
| B210 | workable after RF-6 | Per-channel keys hold. Shared LO between the two channels is a `violations()` rule like RM-31. Variable master clock → the root tick and rate grid are chosen at connect; `Grid` has a range form. Blocked today only by `Layout`/UR-5 (Module-level, additive). |
| N310 | workable after RF-1/RF-6 | 4 channels, LO shared per pair, 122.88/125/153.6 MHz: new layout variant; needs its own timing/packet terms (RF-1, RF-6). |
| X410 at 100 GbE | workable | `link_gbps` is an Int and byte rates are `i64`; `link_gbps ∈ {1, 10}` is a per-profile check. Its Replay has other terms (RF-8). |
| Unknown radio from probed ranges | not without Vocabulary work | RF-6: no data-driven layout; booking rules are the X300's. |
| Cancel one booked receive segment by its tag | additive (INFERRED) | A new verb is a `CompileRule::Command` with params (RM-12), and the Provider already holds each `start_rx`'s `Dispatched.id`. KL-66 plans it (#168). One gap: RM-43's `segments.sequence` is "an order, never a count", not the Action id, so the tag `start()` returns cannot be joined to a Manifest row today; adding an `action` member to the row is worth doing with it. |
| Frequency at a set time during a stream | additive at the Provider (INFERRED) | The Kernel carries `at` on `UpdateParameter` and has `UpdateClass::HardwareTimed` (`crates/ezsdr-kernel/src/module_api.rs:304-318`); the Provider refuses a timed value today, and lifting a Provider refusal is additive. Changing RM-27's class from `cold` back to `hardware_timed` would not be (design 33 D6 notes the class applies to untimed updates too); the path that stays open is "a `cold` key whose timed form the Provider accepts on a stream that takes it". Worth one sentence in RM-21 now so nobody reads `cold` as "never timed". See RF-4. |
| Processor on a GPU; a frontend replaying a recorded Session | outside this area, except RF-1 | The replaying frontend is the reader that OV-12's "older major is refused" hits first. |

## The three I would do first

1. **RF-1** — settle whether Vocabulary schemas freeze with the Kernel. It is one constant and one sentence, and it decides whether RF-2, RF-8 and RF-9 are urgent.
2. **RF-3** — no emission on a default frequency. The only finding where the wrong result leaves the building.
3. **RF-4 with RF-5** — withdraw the two capability claims the system cannot keep (`random_unless_timed_tune`, `path_delay_samples` = 45) while weakening them is still free.

## Looked at and found sound

- The per-channel/per-stream key model (R1, R10) and membership by `stream` key; default "no channel in a stream" (R2). `Description::coerce`/`violations` are pure and whole-configuration (RM-30); the charge-to-a-request-key rule is fussy but right.
- Out-of-range rejected, never clamped (R5); ties to the lower grid value (R4); the transmit rate floor refused rather than coerced (KL-40) — every one gives a refusal a user can act on.
- One `Device` trait with ticks only (U1) and the fake behind it; `open`/`find` kept apart from the Provider. A second backend fits.
- Device time set when the Authority is built, not at `arm` (U5); followers forced to `external` with a refusal that names the alternative (UR-5c).
- `sc16` and `cf32` as two views of one stream (RM-2): cheap, and it is what lets a capture cost 4 bytes a sample. (A radio with no integer wire format would have to synthesize the view; acceptable.)
- Ledger 46 / note 47's "no change while streaming": the owner decided it feature by feature with costs counted; KL-35 and KL-66 say what it costs users. I do not reopen it, only its leftover claim (RF-4).
- 8b decisions D-1…D-6 (one radio = ordered list of devices sharing a reference; a stream never spans devices; any loss is the radio's loss): each has a stated fallback and a KL.
- RM-41/RM-42 bounds (`tx_booked_bytes`, `record_rows_per_kind`): honest about being admission and record bounds, not memory limits (KL-59, KL-46).

## Not read

- Spec 07's Changes table (53 KB) and the second half of RM-40; RM-37 only in outline.
- Most of spec 18's rule bodies: UR-2…UR-4 (the trait and FFI list), UR-7…UR-8 and UR-40 (the Authority, PPS edge setting), UR-12…UR-20, UR-22…UR-25, UR-27…UR-39, the test tables, §8 mutations and the Changes table. I read its header, §2–§3, UR-5, UR-9, UR-21 and UR-26 heads, §5 and §10.
- The logic of `provider/tx.rs`, `provider/rx.rs`, `provider/control.rs`, `provider/core.rs`, `bundle.rs`, `authority.rs`, `set_time.rs`, `host.rs`, every Replay file, `cpp/replay.cpp`, and the `unsafe` FFI of `uhd.rs` beyond the two probe functions. No concurrency, lock or lifecycle claim in this report rests on them, and I make none.
- All tests of both crates, `tests/hardware.rs`, the measurement JSON beyond two keys.
- `plan/phase7/*`, `plan/phase8/00-overview.md`'s tables, notes 35–45 and 48–58, `plan/phase8c/01-replay.md` and `02-rx-replay.md`, all `reviews/` folders. Of the decision records I read: spec 07 §5, spec 18 §5, design 33 D5/D6/D10, ledger 46's F1 row, note 47 §1, the 8b decision log, the head of the 8c decision log.
- Spec 09 (MockRadio) and spec 16 (Easy API) beyond what KL entries quote; `python/ezsdr/session.py` beyond its outline.
- As instructed: `handoff.md`, `plan/maintenance/39-prefreeze-review.md`, `plan/maintenance/24-prefreeze-audit.md`, and `pf/out`.
