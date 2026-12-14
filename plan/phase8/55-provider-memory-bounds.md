# 55 — Provider memory bounds: booked bursts (#137) and burst records (#138)

Design draft (AGENTS §9 step 0), 2026-12-11, at `main` 33d6ae4b; read-only investigation, nothing decided. Issues [#137](https://github.com/k3komatsu/Ez-SDRv4/issues/137) and [#138](https://github.com/k3komatsu/Ez-SDRv4/issues/138) come from Fable's Phase 10 stage E review, M2 and M3 (`plan/phase10/reviews/e-fable-design.md:37-44`), and the owner's F-Q6 (`plan/phase10/01-design.md:667`: stage E files them, does not fix them). Every claim carries `path:line`; **V** = VERIFIED (read), **I** = INFERRED. Sections 1 and 2 are the part to read; the rest is the detail behind them.

## 1. In two minutes

**What grows today.** The Kernel already bounds its own share: generated waveform bytes in flight are capped at 1 GiB until the Provider's `recv()` takes the Action (RS-44b, `design/04-run-and-session.md:328`, V), and delivered events at N per source and kind (RS-34a, KL-48, V). What the Providers keep after that is unbounded:

- **#137, booked bursts.** The UHD Module decodes every burst at receipt into its own sc16 copy (`crates/ezsdr-radio-uhd/src/provider/control.rs:549-555,732`, V) and keeps it in the shared booking list (`crates/ezsdr-radio/src/staging.rs:315-318`; `control.rs:745`, V) until the 10 ms hand-over window reaches it (`crates/ezsdr-radio/src/x3xx.rs:440`, V). Nothing limits how far ahead a stream is booked (searches in section 10). Spec Runs reach this too: every scheduled burst is admitted at arm and dispatched at start (KC-17/KC-18, `design/06-kernel-coordinator.md:256-258`, V), so a Spec's whole schedule is held at once. MockRadio differs from what the issue inferred: outside channel mode it holds no samples; in channel mode it keeps every admitted burst's samples for the whole Run, played or not (section 9, R1, V).
- **#138, burst records.** One `BurstRecord` per burst is kept until the Run ends. UHD exempts a booked burst's record and its `BurstAck` from its record bound, so it keeps two unbounded rows per burst (`crates/ezsdr-radio-uhd/src/provider/core/records.rs:111-123`, V). MockRadio has no record bound at all (`crates/ezsdr-mock-radio/src/lib.rs:1006-1010`, V). At 2000 bursts/s that is 7.2 M records an hour: about 18–36 GB in memory (I, section 4) and 2–3 GB of `manifest.json`. The server also sends the whole Manifest inline in the `finished` reply (`crates/ezsdr-server/src/lib.rs:563`, V), and Python reads that reply with an unbounded `readline()` (`python/ezsdr/_client.py:101`, V).

**Recommendation: one principle for both issues.** Every per-Run list a radio Provider keeps is bounded once, in shared Radio Model code (`ezsdr-radio`, Vocabulary tier). Bytes are bounded by refusing at receipt; rows are bounded by keeping the first N and counting the rest. Nothing waits and nothing is evicted.

- **#137 → new RM-41.** At receipt, a finite `TxBurst` is refused (`radio.COMMAND_REJECTED`, reason `RM-41: …`) when its transmit stream's accepted finite bookings **already** hold ≥ 1 GiB not yet played. Bytes are counted in the cf32 contract (samples × channels × 8) from the shared booking record, at the receipt instant both Providers already prune at, so MockRadio and UHD refuse the same bursts. Repeats are neither counted nor refused.
- **#138 → new RM-42.** UR-30's bound moves to `ezsdr-radio` and both Providers apply it. Each record list keeps the first N rows of each kind and counts the rest in `record_bound`. A `bursts` row's kind is its stream `s<k>`. N is the existing `record_rows_per_kind` (default 1000, at most 100 000), which becomes a MockRadio binding key as well. Recommended with it: drop UR-30's exemption list, so that no Provider row list is unbounded.

**What a user sees.** There is no new error kind, event kind, Manifest field or schema (`schemas/` has no Provider-section shape: `grep -rln "radio.mock\|record_bound\|rows_per_kind" schemas/` finds nothing; the refusal payload already has `action`, `kind` and `reason`, `schemas/radio/command_rejected_payload.v1.json`, V).

| | When a stream reaches #137's bound (RM-41) | When a stream passes #138's bound (RM-42) |
|---|---|---|
| Session | the `submit` reply's `refused` names the burst (EA-11, `design/16-easy-api.md:101`, V). The Python Easy API has no finite-burst verb (only `repeat`/`switch`, which are not counted); the generic `Session.submit` returns the entry without raising (`python/ezsdr/session.py:1271-1273`, V), so a Python script sees the refusal as an event | nothing during the Run |
| Spec Run | finite bursts past 1 GiB on one stream are refused at start, in `(instant, schedule index)` order (KC-18), as `radio.COMMAND_REJECTED` events. The default reaction is `mark_artifact`; a Policy may map the event to `stop` or `abort` (RS-26, `design/04-run-and-session.md:207`, V). The Run goes on (`design/07-radio-model.md:161`, V) | nothing during the Run |
| Reactor | each burst past the bound is refused and the Run goes on. The component is not told: a component has no event callback (`crates/ezsdr-exec-native/src/lib.rs:126-137`, V) | nothing during the Run |
| Manifest | the event appears in `events` (RS-34a bound, exact counters); the Provider's `rejected` row has kind `tx_burst:RM-41` (`records.rs:93-101`, V) and falls under RM-42; `generated_waveforms.admitted` still counts the burst (KL-57) | `bursts` keeps the first N rows per stream; `record_bound.omitted.bursts.s<k>` gives the exact count of the rest; UHD's `stats.tx_bursts` stays exact (`design/18-uhd-radio.md:582`, V) |

## 2. Owner decisions (one per line, each decidable alone, in this order)

**Decided by the owner on 2026-12-11:** 1–3, 5 and 6 as recommended; 4 changed, see its line. #144 is decision 6's issue.

1. **#138:** both Providers keep the first N `bursts` rows of each transmit stream and count the rest exactly, using the existing `record_rows_per_kind` (default 1000, max 100 000), MockRadio included. **Recommend: yes, default 1000.**
2. **Exemptions:** also bound what UR-30 never bounds today (`applied`, `switches`, the five Action `timing` kinds, a booked burst's `BurstAck`, a repeat's closing record) and MockRadio's `switches` and `segments`, so that no Provider row list grows without bound. **Recommend: yes.** This deletes the exemption concept. Past N, an Action's outcome is counted, not listed; its anomalies stay events.
3. **#137:** refuse at receipt a finite burst whose stream already holds ≥ B bytes of booked, unplayed finite bursts; repeats are not counted; no waiting, no eviction. **Recommend: yes.**
4. **B:** 1 GiB per transmit stream. **Decided: a binding selector key `tx_booked_bytes` on both radios** (the same key, parsed once in `ezsdr-radio`, beside `record_rows_per_kind`), default 1 GiB, a lower bound only (about 1 MiB), no upper bound: the right value depends on the host's memory, a binding fact, and a constant would need a rebuild to change. Not an envelope value (the device never sees bookings, H1). The draft's original recommendation was a constant in `ezsdr-radio`. That is 1.34 s booked ahead at 100 MS/s, 13.4 s at 10 MS/s, 134 s at 1 MS/s on one channel. **Recommend: 1 GiB.** The alternative is 4 GiB (section 4).
5. **KNOWN_LIMITATIONS:** KL-57's "not bounded" sentence and its "keep Reactor Runs short" workaround go (`KNOWN_LIMITATIONS.md:470,480`); KL-46 covers both Providers and per-stream `bursts`; a new Ceiling entry, KL-59, states RM-41. **Recommend: yes.**
6. **Separate issue:** file a P3 issue for MockRadio channel mode keeping every transmitted burst's samples for the whole Run (section 9, R1). **Recommend: yes, outside this work.**

The orchestrator decides the rest (AGENTS §9): `mech:` labels (section 9, note), where the checks sit, test shapes and staging (section 8).

## 3. The two rules as drafted

The normative text is reviewed as the implementing diff (AGENTS §2); these drafts only fix the meaning.

- **RM-41 (draft).** A transmit stream holds at most `tx_booked_bytes` (the binding selector's key, default 1 GiB, decision 4) of booked finite bursts not yet played. At receipt, a finite `TxBurst` that RM-13, RM-14 and RM-15 accept is refused with `radio.COMMAND_REJECTED` (`RM-41: the stream already holds <n> bytes of booked bursts not yet played; the bound is <B>`) when the stream's accepted finite bookings already hold at least `tx_booked_bytes`. A booking counts `8 · channels` bytes for every sample from the later of its start and the receipt instant RM-15 prunes the record at, up to its end, or up to where a `Stop`, `Provider::stop` or a loss ended it (RM-16). A repeat is neither counted nor refused. `ezsdr_radio::staging` decides it for both Providers from the booking record they share.
- **RM-42 (draft).** A radio Provider keeps, in each Manifest section that lists rows, the first N rows of each kind and counts every row it leaves out. N is the binding selector's `record_rows_per_kind`: an Int in 1…100 000, default 1000, the same key on MockRadio and on the UHD Module. `record_bound` is always written as `{ "rows_per_kind": N, "omitted": { "<section>": { "<kind>": <count> } } }`. A `bursts` row's kind is its transmit stream, `s<k>`; a repeat's intermediate part keeps the kind `resumed_part`. A `rejected` row's kind is its `call`, else its `kind` and the rule id its `reason` starts with. The Provider specs name the other sections' kinds. A section tells at most 64 kinds apart, and later kinds share `other`. Under decision 2, no row is exempt. `ezsdr_radio` holds the bound for both Providers.

Why "already ≥ B" and not RS-44b's "would pass B": the RS-44b form would refuse a single input burst over 1 GiB that works today (for example a recorded 2.7 s waveform at 100 MS/s; a host burst may hold up to 4 294 967 295 samples, `design/07-radio-model.md:156`, V). With the "already ≥ B" form, a stream below B accepts every burst it accepts today. The price is one burst over B: for a generated waveform that burst is itself ≤ 1 GiB (RS-44b refuses a larger one); for an input, its bytes are already held by the Run.

## 4. Values and arithmetic

**B (decision 4).** Bytes are counted in the cf32 contract, 8 per sample per channel (RM-13, `design/07-radio-model.md:149`, V). That is what MockRadio channel mode holds (f32 re/im, `crates/ezsdr-mock-radio/src/channel.rs:46-49`, V). UHD holds half, sc16 (`crates/ezsdr-radio-uhd/src/device.rs:22`, V).

| Booked ahead on one channel at | B = 1 GiB | B = 4 GiB |
|---|---|---|
| 1 MS/s | 134 s | 537 s |
| 10 MS/s | 13.4 s | 53.7 s |
| 100 MS/s | 1.34 s | 5.37 s |
| 200 MS/s | 0.67 s | 2.68 s |

Two channels in one stream halve these times.

- **Per-stream memory at the bound.** UHD holds B/2 plus one burst; MockRadio in channel mode holds B plus one burst (plus its retained played segments, R1); MockRadio outside channel mode holds nothing. The worst case for a Run is B × transmit streams, plus the Kernel's 1 GiB in flight. Two devices with two streams each at B = 1 GiB is ≤ 2 GiB in UHD, on a 60 GiB bench host (usrp-lnx03, `free -g` 2026-12-11, V). For comparison, a 60 s in-memory capture at 100 MS/s is 24 GB at 4 bytes per sample (arithmetic).
- **Fable's Reactor** (2000 frames/s of 2000 samples, 32 MB/s cf32, booked 60 s ahead = 1.92 GB cf32, 0.96 GB sc16 in UHD): with 1 GiB, refusals start once 33.5 s is booked ahead. A Reactor that books ≤ 1 s ahead never meets the bound. B10's PONG is 500 samples = 4 kB (`bench/2026-12-07-p10-b10/README.md`, V).
- **A dense Spec Run:** 2000 bursts of 1 ms at 100 MS/s (0.8 MB each, 1.6 GB in all) on one stream. With 1 GiB, the first 1343 are accepted and the rest refused at start; with 4 GiB, all are accepted (the first 5369 would be).
- **Nothing on record meets either bound.** The largest finite booking found is `crates/ezsdr-radio-uhd/tests/hardware.rs` at 200 bursts of 100 samples. The sustained 100–200 MS/s benches use a 20 000-sample repeat (`bench/2026-11-16-stage4/README.md:22`, V), and KL-5 already steers sustained high-rate transmit to repeats and the Replay radio (`KNOWN_LIMITATIONS.md:48`, V). (Searched: `grep -n -i "repeat\|burst"` over that README and `bench/2026-12-02-4b/README.md`; not every bench README was read.)
- **Why 1 GiB:** it is the same figure as the Kernel's own share (RS-44b), so the user has one number to remember. It meets nothing on record. It costs only dense Spec schedules of more than about a second at ≥ 100 MS/s, whose remedy is a repeat or the Replay radio. Choose 4 GiB if the owner expects Spec schedules of seconds at ≥ 50 MS/s; UHD then holds up to 2 GiB per stream.

**N (decision 1).** All sizes below are for one record.

- JSON: 206–320 B compact and 283–433 B pretty-printed. These figures were computed for a representative record without and with hash and `actual_start` (I: the shape follows `crates/ezsdr-kernel/src/stream/burst.rs:160-185` and `crates/ezsdr-kernel/src/time/point.rs:23-28`). `manifest.json` is pretty-printed (`crates/ezsdr-server/src/lib.rs:628`, V).
- Memory: 2.5–5 kB as a `serde_json::Value` (I). Objects are B-trees (no `preserve_order`, `crates/ezsdr-kernel/Cargo.toml:13`, V), and a record has 3–7 of them.

| Bursts/s | Records/h | Memory/h | `manifest.json`/h |
|---|---|---|---|
| 2000 | 7.2 M | 18–36 GB (UHD about twice that, with its ack row) | 2.0–3.1 GB |
| 100 | 0.36 M | 0.9–1.8 GB | — |
| 10 | 36 000 | 90–180 MB | — |

- With N = 1000, a stream's `bursts` list stays ≤ 5 MB in memory and ≤ 0.45 MB of JSON; with N = 100 000, ≤ 0.5 GB and ≤ 45 MB.
- 1000 is the default UR-30 and RS-34a already use (`design/18-uhd-radio.md:215`; `KNOWN_LIMITATIONS.md:434`, V): one knob, one default.
- Cost: under `generated_waveforms: keep` the Run keeps up to 4096 waveforms (RS-44d). With N = 1000, kept files past a stream's first 1000 bursts have no transmit row unless the binding raises N. That goes in KL-57; a separate `bursts` default would be a second knob.

## 5. Alternatives rejected

**#137**

| Alternative | Why rejected |
|---|---|
| Count bursts | A count bounds no memory: one burst can be one sample or 4.29 G samples (`design/07-radio-model.md:156`, V). |
| Count samples, not bytes | It ignores channels. Bytes in the contract are channel-aware and the same unit as RS-44b. |
| Count each Provider's own held bytes (UHD `held`, Mock segments) | They differ: UHD hands over 10 ms early, Mock outside channel mode holds nothing, and Mock in channel mode never releases (R1). Mock and UHD would refuse different bursts, which breaks parity, and the rule would be implemented twice. |
| Per radio | It couples streams: one stream's backlog would refuse another stream's bursts. |
| Per Run | The Kernel would have to learn when a Provider plays a burst, through a new Provider→Kernel report. That is Kernel machinery. |
| Time horizon ("no booking more than T ahead") | It refuses sparse, long Spec schedules (all dispatched at start, KC-18) that hold little memory. Bytes are what runs out. |
| Back-pressure (receipt waits for room) | A device-paced Run waits for the Provider to book each Action (EA-11, `design/16-easy-api.md:101`, V), so the wait would stall the one data thread (KL-53, `KNOWN_LIMITATIONS.md:88`). A Spec dispatched at start would wait for bursts that play only after T0: a deadlock (I). The owner's stance is that a device-paced Run never waits (F-Q1, `plan/phase10/01-design.md:667`). |
| Evict (drop the farthest booking) | It breaks the rule that the answer is given at receipt (`design/07-radio-model.md:161`): an accepted burst would vanish later. |
| Extend RS-44b until the burst is played (RAII release) | Release would depend on Provider threads; Mock channel mode never releases; RS-44b covers generated waveforms only, not inputs. |
| UHD decodes at hand-over, or shares decoded copies per hash | Either removes UHD's copy of an input only; generated bytes must still be held. Decoding at hand-over moves work onto the send path, which is the bottleneck at ≥ 100 MS/s (KL-5). Possible later as an optimisation, orthogonal to the bound. |
| Envelope or profile value | It is not a hardware property: the device never sees bookings (section 7, H1), and no parity test could measure it. |
| A constant in `ezsdr-radio` (the draft's first recommendation) | Rejected by decision 4: changing it needs a rebuild, and the right value depends on the host's memory, which the binding describes. |
| Count repeats too | A repeat holds one waveform and cannot pile up (one open repeat and one pending switch per stream). Counting it would add a refusal to EA-16's `repeat` and to Replay streams. |

**#138**

| Alternative | Why rejected |
|---|---|
| Ring (keep the last N) | It loses a Run's start, where set-up errors show, and it differs from UR-30 and RS-34a (first N). A tail can be added later. |
| Stream records to a file artifact | It needs a writer, a format and a failure path, like RS-44d's keeper: machinery nobody asked for. |
| Summary only (counts, no rows) | It loses the per-burst detail that short Runs and the acceptance tests read. |
| One `bursts` kind per Run | One stream's flood would hide another stream's first records. |
| Kinds per outcome (late, clean, …) | More kinds for little gain: anomalies are already events (`TIME_ERROR`, `TX_UNDERFLOW`). |
| Exempt Session bursts by origin | `Dispatched` carries no origin (`crates/ezsdr-kernel/src/module_api.rs:1066-1083`, V), so this needs a Kernel change. |
| The Kernel bounds every Provider section | The Kernel does not read Provider sections (RS-39). The radio Providers are the only ones with per-burst rows. |
| A separate `bursts` default (4096, RS-44d's count) | A second knob. The mismatch with `keep` is stated instead (section 4). |

## 6. Promise check and amendments

**Each new refusal or bound, against the promises a user reads:**

- **RM-41 refusal.** Under RM-13's promise (`design/07-radio-model.md:149-166`), a burst is refused only for a listed reason; RM-41 joins that closed list. "A refusal is the Action's answer at receipt: the Run goes on" (`:161`) stays true. EA-11 (`design/16-easy-api.md:101`) already carries Provider refusals in `refused`. EA-16's transmit verbs (`:124-136`: `repeat`, `switch`) are repeats, which are not counted, so EA-16 is untouched. MR-16 (`design/09-mock-radio.md:139`) and UR-21 (`design/18-uhd-radio.md:396`) list each Provider's refusals in order; both gain RM-41 as the last check. KC-17/KC-18 are unchanged; their consequence (a Spec's tail refused at start) goes into KL-59. RS-44b stays true; only its KL wording changes.
- **RM-42 bound.** SC-28 promises "one `BurstRecord` per burst", and allows leaving out only a repeat's intermediate parts (`design/02-stream-contract.md:264`, V). RS-44c promises that "a Provider's `bursts` record of a burst carries the waveform's length and the hash" (`design/04-run-and-session.md:330`, V). Under `hash`, that list is the only place a generated waveform's hash lives (Fable M3, `plan/phase10/reviews/e-fable-design.md:43`). Past N, those hashes are counted, not listed. MR-23 (`design/09-mock-radio.md:173`) appends every record. MR-27 (`:187-190`) says seven sections; it becomes eight with `record_bound`. UR-30 (`design/18-uhd-radio.md:576-589`) has its "Never bounded" list. EA-15 (`design/16-easy-api.md:114`) is unchanged and returns a smaller Manifest.

**Text that becomes false and needs amending:**

| Text | Where | Change | Decision |
|---|---|---|---|
| SC-28 | `design/02-stream-contract.md:264` | "may leave out the records of its intermediate parts past a bound its spec states" → "within the Radio Model's record bound (spec 07 RM-42), counting what it leaves out" | 1 |
| RS-44c | `design/04-run-and-session.md:330` | "A Provider's `bursts` record" → "a `bursts` record the Provider keeps (RM-42)" | 1 |
| RM-13 | `design/07-radio-model.md:150-159` | add RM-41 to the closed list | 3 |
| RM-41, RM-42 | `design/07-radio-model.md`, after RM-40 (`:400`) | new, with a row in the Changes table | 1, 3 |
| MR-16 | `design/09-mock-radio.md:139` | RM-41 is the last receipt refusal | 3 |
| MR-20 | `design/09-mock-radio.md:163` | a loss's settlement (`lib.rs:1039-1062`) revises kept `bursts` rows only; `omitted` counts records as they were written | 1 |
| MR-23, MR-27 | `design/09-mock-radio.md:173,187-190` | within RM-42; `record_bound` is the eighth section; `rejected` (and, under decision 2, `switches` and `segments`) are bounded | 1, 2 |
| UR-5 selector row | `design/18-uhd-radio.md:215` | the key's meaning cites RM-42 | 1 |
| UR-21 | `design/18-uhd-radio.md:396` | uhd-control refuses RM-41 last; a refused burst's decoded copy is dropped at once | 3 |
| UR-30 | `design/18-uhd-radio.md:576-589` | `bursts` keyed per stream; the bound cites RM-42; the "Never bounded" list goes (decision 2), or with decision 1 alone loses only the booked record, its `BurstAck` and the closing record | 1, 2 |
| KL-57 | `KNOWN_LIMITATIONS.md:470,480` | the radio's share is bounded by RM-41 and the records by RM-42; the workaround line goes | 5 |
| KL-46 | `KNOWN_LIMITATIONS.md:239-245` | both Providers; `bursts` per stream; its "Never left out" list per decision 2; the evidence test name changes | 5 |
| KL-59 (new) | — | Ceiling: a transmit stream books at most 1 GiB of finite bursts ahead; a Spec schedule past it loses its tail at start; near the bound, on hardware, which burst is refused depends on device time at receipt (as RM-14 does); workaround: a repeat, the Replay radio, or booking closer to the instant | 5 |

**Tests that change** (V: names from the files or from UR-30's *Test:* line, `design/18-uhd-radio.md:586-589`):

- On MockRadio, `rs_44c_ten_thousand_distinct_generated_waveforms_are_recorded_in_each_mode` and `rs_44d_ten_thousand_distinct_waveforms_keep_the_first_4096` (`crates/ezsdr-acceptance/tests/generated_waveforms.rs:43,204`) assert 10 000 `bursts` rows. They need `record_rows_per_kind` ≥ 10 001, or assertions of first N plus the count.
- UHD tests that pin the exemptions invert: `ur_30_a_clean_run_with_more_than_n_booked_bursts_keeps_every_booked_row`, `key_async_by_code_with_booked_acks_exempt` and `bound_an_exempt_key_is_never_bounded`. Under decision 2, so do `key_timing_by_what_and_the_five_exempt_names` and `ur_30_a_stop_per_action_is_never_bounded_past_n`.
- To re-check, because they rely on the closing record outliving the `resumed_part` budget: the `mt3d_…_closing_record_…_is_kept_when_the_intermediate_parts_budget_is_spent` pair, `mt3d_a_booked_bursts_ack_is_kept_and…` and `ur_30_a_repeat_the_device_drops_late_every_time_keeps_its_first_and_closing_records`.
- No other generated-carrier test books more than 40 bursts (`grep` of the `generated_carrier` calls in `crates/ezsdr-acceptance/tests/`, V); the other test suites were not swept.

## 7. Hardware evidence

- **H1 (V): the device never bounds bookings.** The UHD Module holds every accepted booking on the host (`staging.rs:315-318`, `control.rs:745`) and hands samples to the device only inside the in-flight window `radio.timing.tx_in_flight_ns` (RM-15, `design/07-radio-model.md:178`), 10 ms on x3xx (`crates/ezsdr-radio/src/x3xx.rs:440`). The X310's transmit buffer can bound only what has been handed over, never what is booked. Both rules are host-side and pure.
- **H2 (not verified): the X310's transmit FIFO depth.** Not read (neither UHD docs nor FPGA source); neither rule depends on it.
- **H3 (V): representations.** UHD's copy is sc16 (`device.rs:22`), half the contract bytes; MockRadio channel mode holds f32 re/im (`channel.rs:46-49`), equal to the contract bytes.
- **H4 (V): Replay radio.** It books repeats only (`design/07-radio-model.md:155`; `crates/ezsdr-mock-radio/src/lib.rs:1957-1965`), so RM-41 never applies. Its burst records go through the same key function (`crates/ezsdr-radio-uhd/src/provider/replay/tx.rs:1101,1186`), so RM-42 applies unchanged. Its `replay` rows are already bounded per kind (`design/18-uhd-radio.md:584`).
- **No bench session is needed.** The FakeDevice and MockRadio exercise both rules. No `#[ignore]` hardware test would compute its expectation from RM-41 or RM-42, so the FakeDevice-rehearsal rule (AGENTS §9) is not triggered (I: none found by name; the step's audit confirms).

## 8. What becomes impossible later; risk and staging

**Made impossible or harder.**

- **RM-41:**
  - A stream cannot book more than about 1 GiB of finite bursts ahead. Raising the constant, or adding a binding key, is additive.
  - A Reactor that over-books loses bursts rather than slowing down, and is not told. Feedback to components would be a later Kernel feature; nothing here forecloses it.
  - On hardware, near the bound, the verdict depends on device time at receipt. A later time-free count (every accepted booking until its end) would refuse more, so it would be a breaking change.
- **RM-42:**
  - Per-burst detail past N per stream is gone once the Run ends. A user who needs it raises N (at most 100 000) before the Run; more would need a records file, which is additive.
  - Under `hash`, the hashes past N are counted, not listed.
  - It keeps the first N, not the last N. A Run's end is told by counts and events; a kept tail is additive.

**Risk** (AGENTS §9 step 1):

- **Step A (#138, decisions 1–2) is not risky.** It changes what is recorded, not a queue, a deadline, an identity, a lifecycle, ownership across the FFI or the boundary between the fake and the hardware. It needs this step-0 design (a rule both Providers call, a KL entry, Manifest meaning), but no test plan and no Sol test-plan review.
- **Step B (#137, decisions 3–4) is risky.** It changes the transmit booking queue's receipt decision in both Providers, and with it the boundary between the fake and the hardware (Mock/FakeDevice parity). It needs a test plan and Sol's test-plan review before code.

**Staging.** A goes first, so that MockRadio's `rejected` is bounded before RM-41 can add one row per refused burst (`crates/ezsdr-mock-radio/src/lib.rs:993`, V).

- **A1.** Move `Bounded`, `RowKey`, the key functions and the `record_rows_per_kind` parse into `ezsdr-radio` (`records.rs:10-123`, `crates/ezsdr-radio-uhd/src/provider/mod.rs:243-251`). No behaviour change; UHD's unit tests move with them.
- **A2.** UHD: `bursts` keyed per stream; the booked `BurstAck` and the closing record follow; exemptions per decision 2.
- **A3.** MockRadio: `bursts`, `rejected` (and `switches`, `segments`) go through the bound; add the `record_bound` section and the selector key.
- **A4.** Specs and KL. Mutation rows: retarget UR-30's rows; add rows for Mock's wiring and for the per-stream key.

**Step B.**

- **B0.** The test plan. Sequences and the expected result of each:
  - S1: a burst on a stream below B is accepted.
  - S2: a finite burst on a stream at ≥ B is refused `RM-41`, and the next is judged as if it had not come.
  - S3: the burst that takes a stream from < B to > B is accepted, and the next is refused.
  - S4: once device time passes the bookings, a burst is accepted again.
  - S5: a `Stop` that cuts bookings frees their unplayed bytes at once (`staging.rs:1347-1371`).
  - S6: a repeat or a switch on a stream at ≥ B is not refused by RM-41.
  - S7: two channels count 16 bytes a sample.
  - S8: a burst that RM-14 or RM-15 refuses keeps that reason.
  - S9: one Session on MockRadio and on the FakeDevice refuses the same Action ids.
  - S10: in a Spec Run, the tail past B is refused at start and the head transmits.
  - S11: a refused generated burst leaves the Kernel's count (RS-44b, already tested).
- **B1.** The pure rule in `ezsdr_radio::staging`, with unit tests for S1–S8.
- **B2.** Wiring in both Providers (Mock after its current receipt checks, `lib.rs:1957-1992`; UHD uhd-control), with the parity test S9 and the Spec test S10.
- **B3.** Specs and KL-57/KL-59.
- Mutation rows: the `≥` comparison, the repeat exclusion, the clamp at `now`, the channel factor and the Stop cut.
- The count must come from the shared booking record (`staging.rs:1125-1323`), never from a Provider's own buffers, or the Providers drift apart by the in-flight window.

## 9. Other per-Run growth found

- **R1. MockRadio channel mode keeps every admitted burst's f32 samples for the whole Run.**
  - Where: inserted at `crates/ezsdr-mock-radio/src/lib.rs:2161` into `TxPlan.segments` (`channel.rs:57`); the only removal is a cut (`lib.rs:1028`; search: `grep -rn "segments\.\(retain\|remove\|split_off\|pop_first\|clear\|drain\)" crates/ezsdr-mock-radio/src/` finds only that line). V.
  - This is a different mechanism (the medium keeps what it carried), and RM-41 bounds only its unplayed part.
  - Recommendation: a separate Mock-only issue (decision 6), to drop a segment once every coupled receive stream has passed its end plus the largest coupling delay (MR-32).
- **R2. Same mechanism as #138.** UHD's `applied`, `switches` and five Action `timing` kinds (`design/18-uhd-radio.md:584`), and MockRadio's `switches` and `segments` (`lib.rs:484-485`): decision 2.
- **R3. Kernel update history (KL-24, `KNOWN_LIMITATIONS.md:356`).** A key updated at 1 kHz holds about 3.6 M entries an hour. This is state the Kernel reads, not a record, and an owner-accepted Ceiling; it does not belong here.
- **R4. Session `action_log` (RS-15, `design/04-run-and-session.md:176`) and client inputs (RS-44a).** One entry per client request: client-paced, not this mechanism.
- **R5. Already bounded:** Kernel events and marks (RS-34a, #128); kept generated waveforms (RS-44d); Replay uploads, lease chain and rows (H4).
- **R6. MockRadio's settlement after a loss** re-reads every `bursts` row (`lib.rs:1039-1062`): O(rows) per loss today, O(N) after step A.
- **R7. Repeats and Stops alternated far ahead** (I): each repeat holds its waveform and is not counted. This is reachable only by alternating `Stop` and `repeat` ahead of time. No rule is recommended until it is seen.

**Note for the orchestrator.** #106, #128, #137 and #138 are four issues of per-Run growth. None carries a `mech:` label or comment. (Searched: `gh issue view N --comments` for "mech", `gh issue view N --json labels`, and `grep -n '#106\|#128\|#137\|#138' plan/maintenance/failure-mechanisms.md`: no hits.) If they are given one mechanism, the three-strikes rule has already fired, and this note can serve as its design note: it removes a concept (UR-30's exemption list) and states the principle (section 1).

## 10. Corrections to the inputs, and searches

**Corrections.**

- The brief's "KL-53, about line 470" is KL-57 (`KNOWN_LIMITATIONS.md:455`; the #137/#138 sentence is at `:470`, the workaround at `:480`). Fable's review calls it KL-53 (`plan/phase10/reviews/e-fable-design.md:109`). KL-53 is the one-data-thread entry (`:88`).
- "Every update stays in memory" is KL-24 (`:356`).
- #138 and Fable cite `design/18-uhd-radio.md:500` for UR-30; UR-30 now starts at `:576`, and its bound is at `:584`. Fable cites UHD's decode at `control.rs:493-502,653`; it is now at `:549-555,732`.
- #137 and Fable infer MockRadio holds booked samples like UHD. Outside channel mode it holds none: `HeldBurst` has no samples (`lib.rs:326`), and the decode keeps samples only with a medium (`lib.rs:1990-1992`). In channel mode it keeps every burst's samples for the Run (R1).
- Fable's 1.9 GB is in cf32; UHD holds sc16, about 0.96 GB.

**Searches for "no booking bound".**

- Mine: `grep -n -i "max_ahead\|too far\|far ahead\|horizon\|ahead of"` over `design/04-run-and-session.md`, `design/05-module-api.md`, `design/06-kernel-coordinator.md` and `design/07-radio-model.md` found only unrelated hits (RM-15's hand-over horizon).
- Fable's: `MAX_BOOK|max_booked|bookings.len()|booked.*limit` over `staging.rs` and spec 07 found none (`plan/phase10/reviews/e-fable-design.md:38`).
- The record-key search: `grep -rn "record_rows_per_kind"` over `crates/ezsdr-mock-radio`, `crates/ezsdr-radio`, `design/07-radio-model.md` and `design/09-mock-radio.md` found nothing (MockRadio has no record bound).

## 11. Decisions after the design review (2026-12-11)

Fable 5.2's review: `~/.cache/ezsdr-fixes/2026-12-11-mem/fable-design-review.md` (verdict: direction sound with changes; copied into the step's review record at landing). Owner decisions, in addition to §2:

- **7 (Fable M1, owner).** §2 decisions 3–4 counted every finite booking, but a Spec dispatches its whole schedule at start (KC-18), so 1 GiB was a cap on a Spec's total finite airtime (about 134 M samples per channel, at any rate). **RM-41 counts generated bookings only**, and the UHD Module decodes an input once per `(hash, stream)` and its bookings share the copy. A Spec or Session that sends inputs never meets RM-41; a Reactor meets it as drafted. Rejected: deferring the Kernel's dispatch of scheduled bursts (new lateness on hardware when the host stalls, Kernel machinery, and it saves only UHD's duplicate decodes); a default of 8 GiB (keeps counting what is not the problem); 1 GiB with KL-59 reworded (ordinary Specs still refused).
- **8 (Fable M2, owner).** Past N, a Session's `switch` outcomes were nowhere. Python's `Session.close()` and `ezsdr.run`'s result warn once when `record_bound.omitted` (or the Kernel's event `omitted`) is not empty, naming the key to raise; RM-37, EA-16's `switch` text and the `session.py` docstring say that past N only the outcome counts remain. N's default stays 1000.
- **9 (Fable m5, owner).** `tx_booked_bytes` is an Int ≥ 1 (no MiB floor); its effective value is written in the radio's Provider section beside `record_bound.rows_per_kind`; KL-59 states the unit (cf32 bytes of generated waveforms; UHD holds half).

Decided by the orchestrator:

- **Outcomes stay exact (M2.1, m1).** Exact `stats` counters per outcome for what decision 2 newly bounds (switches applied/cancelled/uncertain, Stops applied); no stat is derived from kept rows (MockRadio's `stats.tx_blocks` from `bursts`, `lib.rs:1039-1079`, is counted at the event instead); a roll-back restores the counters with the rows. Step A3 is formally not risky but its brief lists the record sequences (pending → settled → rolled back, a loss inside a Stop's tail, N = 1).
- **Kinds (m2).** Rows that are one per burst are keyed per stream: `bursts` → `s<k>`, a booked `BurstAck` → `BurstAck:s<k>`, an intermediate part → `resumed_part:s<k>`. These kinds are fixed by the layout at prepare and do not count against the 64-kind cap.
- **One decision point (m3, m4).** RM-41 is decided inside `Bookings::accept` (one more refusal variant after the overlap verdict), not wired in each Provider; a Stop-cut chain counts up to `min(end, front)`.
- **Tests (m7, m8).** The time-dependent cases (S4, partly played bookings) are pure unit tests of the booking record; the parity test books everything ahead of both clocks. MockRadio's section readers in `crates/ezsdr-acceptance/tests/parity.rs` get the omission guard the UHD helper has (`crates/ezsdr-radio-uhd/tests/common/mod.rs:783-787`).
- **Bench.** Before step A lands, check Phase 10's and 8c's bench tools against the cap (a Reactor bench at 2000 bursts/s keeps rows for 50 s at N = 100 000; a long Replay bench must set N).
- **Mechanism (AGENTS §6).** New `mech:per-run-list-unbounded` — a list held for the whole Run gains one entry per occurrence of something whose count no rule bounds. #106 (its records half), #128, #138 and #144: four, so the rule has fired and this note is its design note. It removes UR-30's exemption concept and puts one first-N-with-count bound in `ezsdr-radio` for both Providers; the Kernel's RS-34a bound stays a second implementation because the Kernel cannot depend on a Vocabulary crate (tier direction). The mechanical sweep of per-Run lists in every crate is in §12. #137 is a missing limit on what is booked ahead, decided once by RM-41: `mech: none`.

**Staging (replaces §8's).**
- **Step A** (#138, decisions 1, 2, 8; not risky; Mock part after #144 lands, since both edit `crates/ezsdr-mock-radio/src/lib.rs`): A1 move `Bounded`, the keys and the selector parse to `ezsdr-radio` (no behaviour change); A2 UHD (per-stream kinds, no exemptions, outcome counters, effective values); A3 MockRadio (the bound on every list, `record_bound`, the selector keys, counters from events); A4 Python's warning, specs, KL-46/KL-57, mutation rows.
- **Step B** (#137, decisions 3, 4, 7, 9; risky: test plan and Sol's review first): B1 RM-41 inside `Bookings::accept`, counting generated bookings only, with pure tests; B2 the UHD Module's shared input decode per `(hash, stream)`; B3 wiring of `tx_booked_bytes` and its Manifest value in both Providers, parity (S9) and Spec (S10) tests; B4 specs and KL-57/KL-59.

## 12. The per-Run growth sweep (three-strikes evidence)

A Sonnet sweep of every non-test collection that grows per run-time occurrence (`~/.cache/ezsdr-fixes/2026-12-11-mem/sweep.md`), each claim then verified and classified by an Opus subagent (`sweep-classified.md`, same directory; both copied into the step's review record at landing). Classes: **R** rate-driven (this mechanism), **C** client-paced (grows only per client request or distinct client input), **A** an accepted Ceiling, **F** not actually unbounded.

- **R, covered here or by #144 (11):** the radio record lists of both Providers (step A), MockRadio's `TxPlan.segments` (#144), MockRadio's `settle_records_to` re-reading every row per loss (O(N) after step A).
- **R, not covered above, decided by the orchestrator:**
  - *Receive-segment history* (MockRadio never calls `prune_stream` and replays every receive command each step; both Providers keep every past segment in `Line.plan` and scan it per packet or block; UHD writes them all in one `plan` row; MockRadio's `rx[k].snapshots`): a separate issue (#145), fixed after this note's steps: `Line::prune` hands back the segments it folds and drains them from the plan, each Provider writes them as `segments` rows (RM-43) within RM-42's bound, MockRadio prunes every receive line at each step's end, and a start's snapshot is kept while a planned segment names it. Superseded by [57](57-receive-segment-history.md) (#145, landed 2026-12-14): `Line::prune` hands ended segments back instead of keeping the first N.
  - *MockRadio `Timeline.changes`* (two per burst per channel): folded into #144 as its second sub-step (fold changes before the horizon into the initial value).
  - *UHD `Bookings.settled`* (cleared only at the Run's end): step A2 drains it when a switch settles, where the exact outcome counters are updated.
  - *The Kernel's SampleClock registry* (one domain per receive segment): the Manifest's time references, which cannot be dropped; a Ceiling line in KL in step A4, no fix.
- **C (9):** the Session action log, the Kernel's input store and inputs per distinct waveform, delivery bookkeeping per Session request, the server's readable set, the capture store's tombstones, Python's issued and owner maps: their size is the client's request count; accepted.
- **A (5):** the executor's parameter timeline (KL-24) and the in-memory capture lists (KL-52).
- **F:** the Replay booking list (a Stop clears it); the claimed quadratic lookups (`Timeline::at`, `TxShared::radiated`, `Ordered::insert` scan from the newest entry and stop early).

**Outcome for the rule (AGENTS §6).** The concept is not removed: Runs are long by design. The design answer is one shared first-N-with-count bound for radio records (`ezsdr-radio`, step A), refusal at receipt for generated bookings (step B), and pruning what can never be read again (#144, #145), each pinned by tests; client-paced lists are accepted because their size is the client's choice.

## 13. Step B outcome (B4, 2026-12-12)

What landed in the specs (the code is B1 to B3; the records are in `plan/phase8/reviews/`): RM-41 is the ledger as the code counts it, not §3's draft. It is a per-stream ledger of generated finite bookings, each charged its cf32 bytes from the later of its start and the receipt sample until played, plus 1 KiB (decision 7); a Stop cuts what it cancels at its bound, an abandon at its close front; a refused, dropped or failed booking leaves; three imprecisions are accepted and stated in RM-41 (a cancelled booking starting before the Stop's bound stays charged until a prune; a short head the owner may have handed is clipped; a booking a prune retired and the owner then moves is not charged again). The verdict is given at receipt after RM-15, with the reason `RM-41: …generated bookings…(each charged its cf32 bytes plus 1 KiB)…`. `tx_booked_bytes` is a selector key on both Providers (default 1 GiB, Int at least 1) and an admission threshold, not a memory limit (decision 8, KL-59, which lists how memory differs). The effective bounds are `<namespace>.limits` (`{record_rows_per_kind, tx_booked_bytes}`), `record_bound` is `{omitted}` only (decision 1). UHD shares one decoded input copy per `(hash, stream)` and one configuration snapshot, releases the payloads of bookings a halt cancels unread, and lets a halt or a loss win over a dispatch move (UR-21, UR-26). Texts changed: RM-13, RM-41, RM-42 (07); MR-2, MR-16, MR-27 (09); UR-5, UR-5h, UR-21, UR-26, UR-30 (18); EA-16 (16); RS-44b (04); KL-46, KL-57, KL-59 (new). §3's `min(end, front)` wording and §6's "workaround line" items are superseded by these.
