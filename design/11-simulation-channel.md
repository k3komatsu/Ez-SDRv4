# Phase 3 spec 11 — The SimulationChannel (`sim` 1.1.0)

| Field | Value |
|---|---|
| Status | Accepted at Gate P (owner, 2026-09-26) and ratified at Gate X (owner, 2026-09-26; [`plan/phase3/00-overview.md`](../plan/phase3/00-overview.md) §11). Normative for `crates/ezsdr-sim` (module `channel`). CH-9 amended in Phase 4 by KD-1 ([`plan/phase4/13-amendments.md`](../plan/phase4/13-amendments.md)). |
| Scope | The `sim.channel` environment section and its admission check; the exact instants the channel computes at; the shared medium that the simulated radios of one Run transmit into and receive from; the field at a receiver — couplings, path gain, delay, the frequency gate and additive white Gaussian noise; the contract a transmitter meets; the rule that makes the field independent of the order in which the stepping loop steps the radios. |
| Not in scope | What a radio does with its own samples — gain, LO phase, clipping, path delay (spec 09 as amended by `plan/phase3/12-amendments.md` VB-3…VB-8). Carrier frequency offset, Doppler, phase noise, PA nonlinearity, IQ imbalance, band-limited interpolation, the carrier phase of a propagation delay, antennas, per-device drifting roots, RealtimeEmulation (Vision §16's richer models; `plan/phase3/00-overview.md` §3). |
| Crate | `crates/ezsdr-sim`, module `channel`. No new dependency (PO-4). |
| Depends on | Spec 08 as amended by VB-2 (`sim` 1.1.0); the Kernel's `RunId`, `Rational`, `AdmissionCheck` (unchanged). |
| Modal verbs | "must" and "must not" are normative (OV-4a). |

---

## 1. Purpose

Vision §16 separates radio semantics from propagation: MockRadio implements the Radio Model, and a SimulationChannel between MockRadios carries what one transmits to what another receives. §57 names the first models — loopback, gain, delay, AWGN — and §58 #8 is the acceptance test: two MockRadios communicate through a SimulationChannel declared in the BindingProfile's `environment`, with a Spec that contains no channel configuration.

This document specifies that channel. It is not a Module. A Module cannot reach another Module (MA-3), and no Kernel contract carries RF propagation — on hardware the coupling is a cable or the air, which no Kernel type describes either. The channel is the `sim` Vocabulary's model of that physics: a medium object that the runtime creates once per Run and hands to every simulated radio it constructs (CH-6, decision C1).

## 2. Evidence

- **Vision §16**: the channel is "a coupling matrix over all TX ports × all RX ports, including a device's own RX. Self-interference is a diagonal-block entry, not a special case." Hence CH-4's paths, whose transmitting and receiving fragment may be the same.
- **Vision §8**: "SimulationChannel configuration lives in the BindingProfile `environment`, never in the ExperimentSpec." Hence CH-1's section.
- **Vision §15**: "Determinism with a seed follows from delivering events in virtual-time order, not from threads happening to agree." Hence CH-9: with one logical thread, the only remaining source of disagreement is the order in which the stepping loop visits the radios at one instant, and CH-9 removes it.
- **Vision §13**: the OpenAirInterface `rfsimulator` passes experiments that fail on the bench. A channel that let a receiver hear a transmitter on another centre frequency would be the same false confidence; hence CH-4's frequency gate (decision C4).
- **TM-1**: time in a document is an integer, never floating-point seconds. Hence `delay_ns` (decision C5).

## 3. Model

```text
                 BindingProfile.environment["sim.channel"]            (CH-1, checked by CH-2)
                                  │  read by every simulated radio at prepare
                                  ▼
 ┌───────────────────────── Medium  (one per Run, CH-6) ─────────────────────────┐
 │  paths  (tx, tx_channel) ──amplitude, delay──▶ (rx, rx_channel)       (CH-4)   │
 │  noise  one SimRng stream per (rx, rx_channel)                         (CH-5)   │
 └────▲──────────────────────────────────────────────────────────────┬───────────┘
      │ radiated(channel, at) → value, frequency         (CH-8)       │ field(rx, channel, frequency, at)
 transmitting radio (its bursts, gain, LO phase, path delay)      receiving radio (its gain, LO phase, clipping)
```

Every instant the medium handles is an exact rational number of root ticks (CH-3). A receiver asks for the field only at instants in the past of the current round, and a transmitter changes what it radiates only from the current round's instant on (CH-9), so the field at any instant is already final when it is asked for.

## 4. Rules

### The section

- **CH-1** The environment section `sim.channel`, when present, is this document (`ChannelSpec`), and `ezsdr_sim::channel::read(environment) -> Result<Option<ChannelSpec>, String>` is its one reader:

  ```text
  ChannelSpec { couplings:  [Coupling],            default []
                noise_dbfs: Map<Ident, num> }      default {}; each value in −400 ..= 100
  Coupling    { tx: Ident, tx_channel: u16,
                rx: Ident, rx_channel: u16,
                gain_db:  num,                     in −400 ..= 400
                delay_ns: u64 }                    default 0; in 0 ..= 2^62
  ```

  Both types are `deny_unknown_fields`. The reader returns `Ok(None)` when the section is absent and an error beginning `"CH-1: "` when the section is not a JSON object, when `couplings` holds an element that is not a JSON object (serde would otherwise read a struct from an array), when the document does not deserialise, or when a value is outside its range. `tx` and `rx` name fragments — in practice Spec resource names, as `sim.faults` targets do (SE-4); `noise_dbfs` is keyed by the receiving fragment. `ezsdr_sim::channel::CHANNEL_SECTION = "sim.channel"` and `MAX_DELAY_NS = 2^62`. *Checked by `ch_01_reader`; none named for the inclusive ends of `gain_db` (-400 and 400) and `noise_dbfs` (-400 and 100).*

- **CH-2** `ChannelCheck` is the admission check of section `sim.channel` and runs at `validate` only. It reports one violation when CH-1's reader fails, whose reason is `"CH-2: "` followed by the reader's error; otherwise one violation per name, in `named`'s order, that is not a key of the per-fragment configuration it receives (KA-4), with the reason `"CH-2: <name> names no fragment of this Run"`. `ezsdr_sim::channel::named(spec)` returns every fragment id the document names — each coupling's `tx` and `rx` and every `noise_dbfs` key — once each, in `Ident` order. Every violation has `check: sim.channel`, `key: None`, `requested: None`. *Ceiling: the per-fragment configuration holds outputs as well as resources, so a name that is an output id passes; the radio refuses it at `arm`, because no radio joins under it (CH-7, MR-31).* *Checked by `ch_02_check`; none named for `requested: None` and for a name that is an output id passing the check.*

### Exact instants

- **CH-3** `RootInstant { num: i128, den: i128 }`, `den > 0`, is an instant of `num / den` root ticks of the Authority's primary root, not necessarily reduced. `RootInstant::tick(t)` is `t / 1`. `RootInstant::of_sample(origin, ratio, k)` is sample `k`'s instant on a SampleClock whose origin is root tick `origin` and whose `ratio` is `root_ticks_per_tick` (TM-13a): `(origin · ratio.den + k · ratio.num) / ratio.den`. `minus_ticks(d)` subtracts `d` root ticks exactly. `sample_at_or_before(origin, ratio)` is `⌊(self − origin) / ratio⌋`, the last sample of that clock whose instant is at or before `self`, computed exactly in `i128` (saturating to `i64::MIN` or `i64::MAX` when the quotient does not fit). `is_at_or_after(tick)` is `tick ≤ self`. No floating-point number is ever an instant. *Checked by `ch_03_root_instants_are_exact` and `ch_03_a_sample_at_or_before_saturates_with_the_sign_of_the_instant` (a quotient that does not fit an `i64` saturates to `i64::MIN` or `i64::MAX` by the sign of the instant, and is exact one tick inside the range); none named for `den > 0` and for an instant that is not reduced.*

### The field

- **CH-4** The **field** at receive channel `c` of fragment `rx` at instant `a`, for a receiver tuned to `f`, is

  ```text
  field(rx, c, f, a) = Σ over the paths p with p.rx = rx and p.rx_channel = c, in document order,
                          of  A_p · s     where  s = radiated(p.tx, p.tx_channel, a − D_p)  is Some
                                                  and s.frequency_hz = f exactly
                        + noise(rx, c)                                                   (CH-5)
  A_p = 10^(gain_db / 20)        D_p = ⌈delay_ns · R / 10^9⌉ root ticks, R the primary root's rate in hertz
  ```

  A path is one `Coupling`. Two couplings with the same ends are two paths and both count — a two-tap multipath channel costs nothing to allow (decision C9). A coupling whose `tx` and `rx` are one fragment is that radio's loopback or self-interference path; Vision §16's "loopback" model is this and nothing else. A path whose transmitter radiates nothing at `a − D_p`, or radiates on another centre frequency, contributes nothing: frequency offsets are not modelled (decision C4). The sum is taken in `f64`, in document order. *Checked by `ch_04_the_field_sums_paths_with_gain_delay_and_the_frequency_gate`, `ch_04_a_delay_rounds_up_to_a_root_tick`, `ch_04_b_two_couplings_with_the_same_ends_are_two_paths` (two couplings with the same ends are summed as two paths) and `ch_04_c_the_field_sums_the_paths_in_document_order` (the sum follows document order, where the ends order and the reverse give 0.0).*

- **CH-5** **Noise.** When `noise_dbfs` has an entry `P` for `rx`, every evaluation of the field at receive channel `c` of `rx` adds `σ · (g1, g2)` with `σ = sqrt(10^(P / 10) / 2)` — so the noise power, over both components, is `10^(P / 10)` of full scale — where `(g1, g2) = gaussian_pair(rng)` and `rng` is the stream `SimRng::new(seed, "sim.channel/<rx>/<c>")`, created at the first evaluation for that `(rx, c)` and kept for the Run. `seed` is the Run's `sim.seed` (SE-2). `ezsdr_sim::channel::gaussian_pair(rng)` is the Box–Muller transform of two draws: `u1 = (⌊x1 / 2^11⌋ + 1) · 2^−53`, `u2 = ⌊x2 / 2^11⌋ · 2^−53`, `r = sqrt(−2 · ln u1)`, and `(r · cos 2πu2, r · sin 2πu2)`. Each `(rx, c)` has its own stream, so a second receive channel never changes the first one's noise (SE-6's rule). With no entry for `rx` nothing is drawn. The noise is referred to the receiver's input: the receiving radio's gain scales it with the signal (MR-35). *Ceiling: a stream is indexed by evaluation, not by sample instant, so a sample the receiver never evaluates — one lost in an overflow's gap — shifts every later draw of that channel; a Run with the same faults reproduces, but a noise value is not a function of its sample's instant alone.*
  *Checked by `ch_05_noise_has_its_power_its_seed_and_one_stream_per_receive_channel`, `ch_05_gaussian_pair_follows_its_formula`, `ch_04_the_field_sums_paths_with_gain_delay_and_the_frequency_gate` (with no `noise_dbfs` entry nothing is added) and `mr_35_the_receive_gain_scales_the_noise_with_the_signal`; none named for a second receiving fragment's stream leaving the first one's noise unchanged.*

### The medium

- **CH-6** `Medium` is the shared object of one Run's SimulationChannel. `Medium::new() -> Arc<Medium>` creates an empty one; the runtime that assembles a Run creates one and hands a clone to every simulated radio it constructs (MockRadio: `MockRadio::with_medium`, MR-31). `join(run, fragment, spec, seed, root_rate_hz, transmitter)` registers `fragment` of Run `run` with its transmitter (CH-8). The first join fixes the Run, the document, the seed and the root rate, and precomputes each path's `A_p` and `D_p` (CH-4); it refuses a root rate of 0. A later join is refused when its Run differs ("CH-6: this medium serves Run <joined>, not <run>"), when its document, seed or root rate differs from the first join's ("CH-6: a join must carry the Run's one document, seed and root rate"), or when `fragment` has already joined ("CH-6: <fragment> has already joined"); the first join is also refused when a path's delay in root ticks does not fit an `i64` ("CH-6: a delay overflows the root"), which `delay_ns` up to 2^62 can reach only at a root faster than about 2 GHz. A refusal changes nothing. *Checked by `ch_06_join_rules_and_missing_fragments` (a later join refused for its Run, document, seed, root rate or an already joined fragment, each with the `CH-6: ` prefix; the overflow reason exactly); none named for the text of the Run and the document, seed and root rate refusals, and for `<fragment> has already joined` on the Medium itself.*

- **CH-7** `Medium::missing()` returns, in order, every name of `named(spec)` (CH-2) that has not joined; before any join it is empty. A receiving radio calls it at `arm`, after every fragment of the Run has been prepared (KC-12, KC-14), and refuses to arm when it is not empty (MR-31): a coupling to a fragment that never joined — an output id, a misspelling the check could not see, or a radio the runtime built without the shared medium — would otherwise be silently deaf. `Medium::has_joined(name) -> bool` reports whether that fragment has joined this medium (false before any join). *Checked by `ch_06_join_rules_and_missing_fragments` and, for the refusal, `mr_31_channel_mode_needs_a_medium_a_zero_pattern_and_valid_channels`; `s1a_d8_d9_prepare_refusals` and `s1a_d10_a_name_that_did_not_join_is_refused_at_arm` (`has_joined`); none named for `missing()`'s order when it differs from the document's.*

- **CH-8** A **transmitter** implements `ezsdr_sim::channel::Transmitter`: `radiated(channel, at) -> Option<Radiated>` returns what transmit channel `channel` radiates at instant `at` — the complex baseband value `re, im` of the sample it holds at `at` (a zero-order hold: a sample is radiated from its own instant until the next sample's), and the carrier `frequency_hz` it radiates it on — or `None` when that channel radiates nothing at `at`. For a Radio Provider, `channel` is the logical channel number (radio RM-27), which its segment mapping resolves to the stream and block position that hold it (MockRadio MR-32). It is read under the transmitter's own lock and must not call the medium, so that a radio whose receive side evaluates its own loopback path (CH-4) cannot deadlock. The medium calls it without holding its own lock. A transmitter may drop what CH-12 says no receiver can still read. *MockRadio's implementation is MR-32; its tests are MR-32's; the carrier frequency is pinned by `mr_33_a_receiver_hears_only_its_own_frequency`; none named for the zero-order hold or for the lock rule beyond the loopback tests not deadlocking.*

- **CH-9** **Finality.** During a stepping round at instant `now`:
  1. a transmitter changes what it radiates only at instants at or after `now` — a burst starts at or after `now`; a stop first transmits every burst that started before `now`, including one whose first sample lies between the previous round and `now` and which has therefore not been opened yet, and then cuts every burst at MR-25's transmit payload cut: the later of the stop sample, the payload handed within the in-flight window and any same-clock cut retained from an earlier Stop (MR-17, MR-25, MR-32);
  2. a receiver evaluates the field only at instants before `now` (MR-14).

  Both rest on the stepping loop stepping every radio at every instant any radio scheduled (KC-20 advances to the Authority's next wakeup; MA-30): a round that jumps past a transmitter's scheduled change applies it late, after a receiver may already have evaluated instants it covers. A test harness that steps radios itself must therefore step at every due wakeup, as `mock_channel.rs`'s `run_to` does.

  A round that a Module error interrupts still steps every other radio to quiescence (MA-30; Phase 4, KD-1), so the same holds when one radio fails; Phase 3's ceiling on this point (Review C P2-1) is lifted.

  Every path's delay is at least 0, so every radiated value a receiver reads at round `now` belongs to an instant before `now`, which no step at `now` can change. The field, and so every received sample, is therefore independent of the order in which the stepping loop steps the radios (MA-30). Without (1) and (2), a burst starting at exactly `now` would be heard or missed depending on whether its transmitter or its receiver was stepped first, and a burst whose first sample lies between two rounds would be heard by one receiver and withdrawn for another.
  *Checked by `ch_09_the_receive_output_does_not_depend_on_the_stepping_order` (the order swapped in the round in which a burst starts at the instant of the receiver's last block sample), `ch_09_a_burst_starting_between_rounds_survives_a_stop_in_either_order` (a burst whose first sample, at 666 333⅓ ns, precedes the round of a stop) and, end to end, `v58_08_a_session_hears_a_burst_from_its_first_sample_in_either_instance_order`, `kd_01_a_faulted_round_does_not_depend_on_fragment_names` for a round a `device_lost` interrupts (the receiver's block and sample counts are the same whichever fragment sorts first: one block of 2 000 samples) and `ch_09_a_faulted_round_does_not_depend_on_the_stepping_order` for that round's received samples (identical whichever radio is stepped first, the block holding the burst's first sample at 1 999 and zero at 1 998); the gain and the frequency by `mr_33_gain_scales_the_samples` and `mr_33_a_receiver_hears_only_its_own_frequency`.*

- **CH-10** `ChannelSpec` has the committed schema `schemas/sim/channel.v1.json` (PO-7), generated by `ezsdr_sim::document_schemas()` and frozen by `se_12_schema_freeze` in both directions; `RadiosSpec` has `schemas/sim/radios.v1.json` (CH-13) generated and frozen the same way. *Checked by `se_12_schema_freeze`.*

- **CH-11** **Determinism.** The medium draws random numbers only from its CH-5 streams, iterates ordered collections only (PO-11), and its output is a function of the first join's document, seed and root rate and of the calls made to it. Two Runs with one Spec, one BindingProfile and one set of inputs therefore produce identical fields, on one build of the program on one platform. *Ceiling: `ln`, `cos`, `sin` and `powf` come from the platform's math library, whose last-bit results Rust does not specify across platforms; two platforms may differ in the last bits of a noisy or scaled sample. A portable math library is the upgrade, when a cross-platform bit-exact reproduction is asked for.* *Checked by `po_11_no_hashmap_and_no_wall_clock_in_simulation_code` (the crate is in its list: no `HashMap`, `HashSet` or `rand::`), `ch_04_c_the_field_sums_the_paths_in_document_order`, `ch_05_noise_has_its_power_its_seed_and_one_stream_per_receive_channel`, `v58_03_channel_noise_reproduces_with_its_seed` and `v58_03_a_run_reproduces_from_its_own_manifest`.*
- **CH-12** **Read floors.** A receiver publishes `Medium::release(rx, floor)`, `floor` being `Unknown` (nothing promised), `From(t)` (no later `field(rx, …)` call has an antenna instant below the root instant `t`) or `Never` (no later call). A promise only rises: a lower `From` leaves the held one, and `Never` is final. `Medium::horizon(tx, channel)` is `Never` when no path carries the channel or every receiver of it has released `Never`; `Unknown` while any receiver of it that has not released `Never` has no `From`, or when a result does not fit `i128`; otherwise the least, over the paths from the channel to those receivers, of `From(t)` less that path's delay in root ticks (CH-4). A transmitter may drop what `radiated(channel, at)` can no longer be asked for at or after the horizon, its own timelines included, and nothing else. `RootInstant` is ordered and compared by value, without overflow. A `field` call below its receiver's released floor, or after `Never`, is a contract violation, and a receiver publishes a floor only once every `field` call below it that is already in flight has returned.
  *Checked by `ch_12_the_horizon_is_the_least_floor_minus_each_path_delay`, `ch_12_a_horizon_that_does_not_fit_is_unknown_and_a_fraction_is_exact`, `ch_12_root_instants_are_ordered_by_value_without_overflow`, `ch_12_a_read_below_a_published_floor_is_a_contract_violation`, `ch_12_a_read_after_never_is_a_contract_violation`, `ch_12_a_read_at_the_floor_and_a_read_with_no_floor_are_allowed`.*

- **CH-13** `sim.radios` is this document (`RadiosSpec`), and `ezsdr_sim::radios::read(environment, table: &[StageImpl]) -> Result<Option<RadiosSpec>, String>` is its one reader:

  ```text
  RadiosSpec { <radio: Ident>: Radio }
  Radio      { chain?: [string], tx?: { "<c>": TxChannel }, rx?: { "<c>": RxChannel } }
  TxChannel  { loop_delay_samples?: Delays, tx_delay_samples?: Delays, stages?: [Stage] }
  RxChannel  { rx_delay_samples?: Delays, stages?: [Stage] }
  Delays     { "<rate_hz>": integer in 0..=65535 }
  Stage      = GainTable | Other
  GainTable  { model: "gain_table", lookup: "nearest"|"linear", source?: string,
               points: [{ frequency_hz: num, gain_db: num, db: num, deg: num }] }
  Other      { model: <id in this server's table, not a built-in>, ...params }
  ```

  `<c>` is a canonical u16 decimal (`0`, or no leading zero, at most 65535) and `<rate_hz>` a canonical positive decimal integer in hertz; both are JSON object keys. `loop_delay_samples` and `tx_delay_samples` are mutually exclusive on one transmit channel. `gain_table` is a closed shape with `lookup` required (no default), non-empty `points` on a rectangular grid of rounded 1 Hz frequencies and `gain_db` values, no duplicate pair of rounded `frequency_hz` and `gain_db` (compared with `==`, so `-0.0` and `0.0` are equal), and `db` and `gain_db` in `-400..=400`; `frequency_hz` and `deg` have no range. Each `Other` stage is kept as its original JSON object and its `model` must be a string found in the server's table; `gain_table` is built in and takes no `hash` key.
  No other key is in this shape: `frequency_shift_hz`, `frontend`, `reference_ppm`, `time_offset_ns` and `carrier` are unknown keys here. The section is at most 1 MiB (`1 << 20` bytes) of compact JSON. The reader refuses every level that is not a JSON object, unknown keys, malformed names or keys, out-of-range values, non-integers, both delays, a missing or invalid `lookup`, an empty or non-rectangular point grid, duplicate points, a `model` that is not a string or not in the table, and a document over 1 MiB. It returns `None` when the section is absent, and otherwise the first error only, in JSON object key order, as a string beginning `"CH-13: "` whose next part is the section path (`sim.radios`, `sim.radios.<radio>`, `.tx`/`.rx`, `.<c>`, `.stages[i]`, `.points[j]`, and the delay rate key or point field where one applies).

  `ezsdr_sim::radios::RadiosCheck` is the admission check of section `sim.radios` and runs at `validate` only; `RadiosCheck::builtin()` holds the built-in stage table. A reader error is one violation with the reader's message as the whole reason; otherwise each radio name not a key of the per-fragment configuration it receives is one violation `"CH-13: <name> names no fragment of this Run"`. Every violation has `check: sim.radios`, `key: None`, `requested: None`.

  `ezsdr_sim::radios::lookup(table, frequency_hz, gain_db)` returns `((db, deg), Class)` where `Class` is `Exact`, `Interpolated` or `Outside`, on the two axes `frequency_hz` and `gain_db`. The query and the table frequencies are rounded to integer hertz with `f64::round` before comparing and interpolating. Per axis, a query equal to a grid value is `Exact`; one strictly between grid values is `Interpolated` (including a `nearest` query between points); one outside the grid is `Outside` and uses the end value without extrapolating; an axis with one grid value is `Exact` on that value and `Outside` elsewhere. The whole lookup is `Outside` if either axis is `Outside`, else `Interpolated` if either axis is `Interpolated`, else `Exact`. `nearest` chooses the closest grid value per axis, ties to the smaller value; a query outside the axis, or equal to a grid value, takes that end or value without comparing distances, and inside only the two neighbouring grid values are compared, and returns its `db` with its `deg` folded into `[-180, 180)` by `w(v) = (v + 180).rem_euclid(360) - 180`.
    `linear` clamps the query to the grid ends on each axis and uses `t = (x - x0) / (x1 - x0)` (both halved when `x1 - x0` overflows), `db` linear, and `deg` folded per value into `[-180, 180)` by `w(v) = (v + 180).rem_euclid(360) - 180` with `d = w(w(v1) - w(v0))` and result `w(v0) + t * d` (a difference of exactly 180 degrees goes the negative way); it interpolates the frequency axis first for each gain row and then the gain axis.

  The built-in `gain_table` stage is the entry `ezsdr_sim::stage::builtin()` offers, is made from its original object by `make`, multiplies each `(re, im)` sample by `g = (10^(db/20) * cos(deg * pi / 180), 10^(db/20) * sin(deg * pi / 180))` as `(re*g.re - im*g.im, re*g.im + im*g.re)`, and treats `db = 0, deg = 0` as the identity by value (signed zero may differ).

  `ezsdr_sim::radios::rate_key(rate: Rational) -> u64` rounds `num / den` to the nearest integer, half up. `ezsdr_sim::radios::delay(table: Option<&Delays>, key, declared) -> (applied, Source, outside)` returns `(declared, Source::Declared, false)` with no table; `(applied, Source::Measured, false)` when the table has `key`; and `(declared, Source::Declared, true)` when the table lacks `key`, where `Source` is `Measured` or `Declared`.

  *Test:* `ch_13_reader_accepts_the_documented_shape`, `ch_13_reader_refuses`, `ch_13_check`, `ch_13_lookup_by_hand`, `ch_13_lookup_against_a_reference`, `ch_13_a_gain_table_scales_by_its_factor`, `ch_13_rate_key_and_delay_resolution`, `ch_13_stage_schema_discriminates_by_model`, `ch_13_schema_pins_key_patterns_and_db_ranges`, `ch_13_gain_table_new_refuses_an_invalid_grid`, `ch_13_nearest_folds_the_phase_into_minus_180_to_180`, `ch_13_nearest_index_halves_before_subtracting`.
## 5. Decisions

| # | Decision | Choice | Rejected (one line each) | Ceiling / upgrade path |
|---|---|---|---|---|
| C1 | Where the channel lives | A shared `Medium` in the `sim` Vocabulary crate, created by the runtime once per Run and handed to each simulated radio (CH-6) | A channel Module (no role fits, and MA-3 forbids it reaching a radio); Kernel Links between radios (a link is a Spec graph edge, so the channel would be in the Spec, which Vision §8 and §58 #8 forbid); inside MockRadio (Vision §16 separates the two, and a second kind of simulated device could not share it); a process-global registry keyed by `RunId` (hidden coupling, and every MockRadio test harness uses one `RunId`) | In-process only: a Plugin-deployed radio would need a medium protocol (MA-46 names none) |
| C2 | Who versions the model | The `sim` Vocabulary: CH-4 and CH-5 are normative, so a change of the model is a new `sim` version, which the Manifest records | An implementation-defined model (a changed noise generator would change recorded Runs with no recorded version change) | none |
| C3 | Sampling between grids | Zero-order hold: a transmit sample is held until the next (CH-8) | Band-limited interpolation (a filter to choose and to cost, and no Phase 3 test needs it); refusing unequal rates or a delay off the grid (a runtime `cold` change could not be refused cleanly) | Exact only on a shared grid with a delay of whole transmit samples; a later `sim` version may add an interpolating model |
| C4 | Centre frequency | A path counts only between exactly equal frequencies (CH-4) | Ignoring frequency (a receiver would hear a transmitter on another band: looser than hardware, Vision §59); rotating by the offset (CFO is a model Vision §16 lists separately, and without a band limit it aliases) | A 1 Hz offset is silence, not a slowly rotating signal: stricter than hardware |
| C5 | Delay unit | Integer nanoseconds, rounded up to a root tick (CH-4) | Samples (a path between two rates has no one sample unit; Vision §8's `delay_samples` is illustrative); float seconds (TM-1) | none |
| C6 | Noise | Per receiving fragment, input-referred, as a power in dBFS (CH-5) | An SNR (undefined for a bursty signal); noise per path (noise belongs to a receiver) | Per-channel noise powers are an additive field later |
| C7 | Gaussian draws | Box–Muller over `SimRng` (CH-5) | A sum of uniforms (not Gaussian in the tails); a ziggurat (tables for no Phase 3 need); `rand_distr` (a dependency, PO-4) | CH-11's platform ceiling |
| C8 | How the order of stepping stops mattering | Finality: transmitters change only from `now`, receivers read only before `now` (CH-9) | Forbidding a zero command lead (the `ideal` profile needs it); stepping transmitters before receivers (a Kernel concept for a Vocabulary need, OV-21); computing received samples from emitted transmit blocks (a block is emitted only when complete, so the past samples of the block in progress would be missing) | none |
| C9 | Several paths between one pair of ends | Allowed and summed (CH-4) | Refusing a duplicate `(tx, tx_channel, rx, rx_channel)` (a two-tap channel is useful and costs nothing) | none |
| C10 | The carrier phase of a delay | Not modelled: a delayed path is a delayed copy with a real gain | `e^{−j2π f D}` per path (needs the carrier frequency in the medium and gives nothing Phase 3 tests) | A later `sim` version with complex path gains |
| C11 | Evaluation granularity | One field evaluation per receive sample (CH-4) | Block-wise evaluation (faster, but the noise streams, the gate and the timelines would have to be vectorised identically, for no Phase 3 need) | Measured on the planning machine: a channel-coupled receiver at 1 Msps costs about 1 s of wall time per virtual second in a debug build and about 0.15 s in a release build. Vision §58 #2's faster-than-wall-clock claim stays carried by a Run without a channel; block-wise evaluation is the upgrade |

## 6. Tests

`crates/ezsdr-sim/tests/sim_channel.rs` (new):

| test | input | expected | rules |
|---|---|---|---|
| `ch_01_reader` | absent; `{}`; a two-coupling document with noise; `{ couplings: [], noise_dbfs: {} }`; eleven malformed documents (an array; an extra member; a coupling without `gain_db`; one with an extra member; `tx_channel` −1 and 70 000; `delay_ns` −1 and 2^62 + 1; `tx` `"A b"`; a string noise; an array-form coupling); gains ±400.5; noises 100.5 and −400.5; `delay_ns` exactly 2^62 | `None`; the default; the values read back; `Some`; each refused with an error beginning `"CH-1: "`; the edge value accepted | CH-1 |
| `ch_02_check` | fragments `a`, `b`; a valid document; one naming `x`, `y` (twice) and `z`; `{ couplings: 3 }` | no violation, stage `validate` only, section `sim.channel`; exactly three violations `"CH-2: x …"`, `"CH-2: y …"`, `"CH-2: z …"`, each `key: None`; one violation beginning `"CH-2: CH-1: "` | CH-2 |
| `ch_03_root_instants_are_exact` | ratio 1000/3 at origin 10 | sample 7 is `7030/3`; `sample_at_or_before` gives 7, 6 one tick earlier, −1 before the origin, 0 at the origin and at 343, 1 at 344; `is_at_or_after` true at 2343, false at 2344 | CH-3 |
| `ch_03_a_sample_at_or_before_saturates_with_the_sign_of_the_instant` | a unit ratio at origin 0; instants `i64::MAX + 1` and `i64::MIN − 1`, and one root tick inside each end | `i64::MAX` and `i64::MIN` by the sign of the instant; `i64::MAX − 1` and `i64::MIN + 1` inside the range, so the saturation is a fallback, not a clamp | CH-3 |
| `ch_04_the_field_sums_paths_with_gain_delay_and_the_frequency_gate` | four transmitters (`a` on 1 GHz with two channels, a silent `b`, `c` on 2 GHz, `d` one f64 step above 1 GHz, about +1.19 × 10⁻⁷ Hz); paths `a/0→b/0` at −20 dB and 100 ns, `a/1→b/0` at 0 dB, `c/0→b/0` at 0 dB, `a/0→b/1` at +6 dB, `d/0→b/0` at 0 dB | the field at `b/0`, 1 GHz, tick 1000 is `0.1 × a₀(900) + a₁(1000)`, and `c` and `d` are asked but not counted (the gate is exact equality, C4); at `b/1` it is `10^0.3 × a₀(50)`; tuned to 2 GHz only `c` counts; before `a₀` starts only `a₁` counts; a fragment with no path into it has field 0 | CH-4 |
| `ch_04_a_delay_rounds_up_to_a_root_tick` | root 250 MHz, a 1 ns loopback | the transmitter is asked at tick 9 for the field at tick 10 | CH-4 |
| `ch_04_b_two_couplings_with_the_same_ends_are_two_paths` | one `a/0→b/0` pair at −20 dB/100 ns and one at 0 dB/0 ns | the field at `b/0`, 1 GHz, tick 1000 is `0.1 × a₀(900) + a₀(1000)`, so both couplings count | CH-4 |
| `ch_04_c_the_field_sums_the_paths_in_document_order` | couplings written tx channel 2, 0, 1, whose channels return `1e16`, `1`, `−1e16` | the field is `1.0` in document order, where the ends order and the reverse give `0.0` | CH-4 |
| `ch_05_noise_has_its_power_its_seed_and_one_stream_per_receive_channel` | −20 dBFS on `b`; 100 000 draws; seeds 7 and 8; channels 0 and 0+1 | mean power within 0.0005 of 0.01 and mean within 0.002 of 0; one seed reproduces, two seeds differ; channel 0's draws are the same whether or not channel 1 draws; channels 0 and 1 differ; the first draw is `σ · gaussian_pair(SimRng::new(7, "sim.channel/b/0"))` | CH-5, SE-6 |
| `ch_05_gaussian_pair_follows_its_formula` | `SimRng::new(0, "")` | the pair equals CH-5's formula applied to the stream's first two values, bit for bit; the stream then continues at its third value | CH-5 |
| `ch_06_join_rules_and_missing_fragments` | a document naming `a`, `b`, `c`; joins in turn | empty `missing()` before any join; `[b, c]` after `a`; the five refusals (a second `a`, another Run, another document, another seed, another root rate) each begin `"CH-6: "`; empty after all three; a root rate of 0 is refused; a 2^62 ns delay is refused at a 2 GHz root ("CH-6: a delay overflows the root") and accepted at 1 GHz | CH-6, CH-7 |

`crates/ezsdr-sim/tests/sim_radios.rs` (new):

| test | input | expected | rules |
|---|---|---|---|
| `ch_13_reader_accepts_the_documented_shape` | absent; `{}`; two radios with delays, `gain_table` stages, `chain` and `source`; a `test.add` stage with `{"c":[1,2]}`; delays 0 and 65535, `db`/`gain_db` ±400, exactly 1 MiB compact JSON | `None`; an empty document; the typed values as written and the non-built-in object unchanged; the edges accepted | CH-13 |
| `ch_13_reader_refuses` | one case at a time for every malformed level, unknown key, name/key form, range, both delays, missing/invalid `lookup`, empty/duplicate/non-grid points, unknown model, `hash` on `gain_table`, 1 MiB + 1 | each error's full text begins `CH-13: ` and carries the right path | CH-13 |
| `ch_13_check` | fragments a, b; a document naming a; one naming x, y; a malformed document | no violation; two violations in name order with `key: None`; one violation whose reason is the reader's message | CH-13 |
| `ch_13_lookup_by_hand` | nine hand-computed lookups (rounding, bilinear with the frequency axis first, outside end value, angle fold, one-value axis, nearest tie, ±1e308 Hz span) | class and `(db, deg)` within 1e-12 | CH-13 |
| `ch_13_lookup_against_a_reference` | seeds 0..1000 with grids of 1–4 frequencies and 1–3 gains, random points and queries; coverage floors for ties, outside, exact, wrapped arcs and one-value axes | class equal to the independent reference, db within 1e-12, deg modulo 360 within 1e-9, finite | CH-13 |
| `ch_13_a_gain_table_scales_by_its_factor` | the built-in made, begun and processed on a `-6 dB`, `30°` table and an identity table with `-0.0` | the factor formula bit for bit; identity values `==` and the same quantized codes | CH-13 |
| `ch_13_rate_key_and_delay_resolution` | rates `1e6/1`, `200e6/3`, `5/2`, `3/2` and the rate of ratio `1e9/999999997`; no table, hit, miss | `1000000`, `66666667`, `3`, `2`, `999999997`; `(declared, Declared, false)`, `(value, Measured, false)`, `(declared, Declared, true)` | CH-13 |

`crates/ezsdr-sim/tests/sim_vocabulary.rs` (amended by VB-2): `se_01_register_adds_the_descriptor_and_the_three_checks` (replaces `se_01_register_adds_the_descriptor_and_both_checks`; now four checks); `se_12_schema_freeze` now also generates `channel` and `radios`.

The rules whose carriers are MockRadio's (CH-7's refusal, CH-8, CH-9) are tested in `crates/ezsdr-mock-radio/tests/mock_channel.rs` (`plan/phase3/12-amendments.md` VB-7).

## 7. Vision issues found

1. **§15 lists "SimulationChannel delays" among the wake-ups the Simulation Engine delivers.** Phase 3 needs none: a transmitter's content is known before its instant, and a receiver computes a delayed path when it publishes a block (CH-4, CH-9). §15 should say the channel is evaluated by the receiving model, not scheduled.
2. **§8's `sim.channel` example** (`model: awgn, snr_db: 10, delay_samples: 37`) becomes CH-1's `{ couplings: [{ tx, tx_channel, rx, rx_channel, gain_db, delay_ns }], noise_dbfs: { <rx>: dBFS } }`: an integer delay in nanoseconds (C5), a noise power rather than an SNR (C6), and explicit ends, which a coupling matrix needs.
3. **§13's Simulation Environment lists SimulationChannel beside MockRadio and the Simulation Engine** as if it were a Module. It is the `sim` Vocabulary's shared medium, handed to each simulated radio by the runtime (C1), as §13 already says of the fault schedule.
4. **§16 and §57 list "loopback" as a model beside gain, delay and AWGN.** A loopback is a coupling whose two ends are one radio (CH-4); §16's own sentence that self-interference "is a diagonal-block entry, not a special case" already says so.

## 8. Deferred

The richer models of Vision §16 (multipath beyond summed couplings, CFO, Doppler, phase noise, PA nonlinearity, IQ imbalance, a MIMO channel beyond independent paths). Band-limited interpolation (C3). Complex path gains (C10). A medium protocol for a Plugin-deployed radio (C1). Per-device drifting roots (`plan/phase3/00-overview.md` Z2).

## Changes

| date | rules | change | record |
|---|---|---|---|
| 2026-10-16 | CH-2, CH-3, CH-4, CH-9 and the §6 rows for `ch_03_a_sample_at_or_before_saturates_with_the_sign_of_the_instant`, `ch_04_b_two_couplings_with_the_same_ends_are_two_paths` and `ch_04_c_the_field_sums_the_paths_in_document_order` | Test lines and §6 rows state only what their tests assert (the Test-line sweep): the tests that pin each claim are named (the signed saturation of `sample_at_or_before`, both couplings of a same-ends pair, the document-order sum, a faulted round's block and sample counts), the same-ends row's field expression names the one transmit channel both its couplings use, and `none named` is added for `requested: None` on a channel violation and for the faulted round's received sample contents; no change of behaviour | Test-line sweep, 2026-10-16 |
| 2026-10-16 | CH-9 | test added for a condition the Test-line sweep found unpinned: `ch_09_a_faulted_round_does_not_depend_on_the_stepping_order` (a `device_lost`'s round steps the receiver either way and its block holds the burst's own samples); no change of behaviour | plan 32, triage A1 |
| 2026-10-18 | CH-8 | states that a Radio Provider's channel argument is the logical channel number resolved through its active stream segment | [Phase 8 design 33](../plan/phase8/33-channels-and-streams.md) D3, §5 stage 1b-3c |
| 2026-10-25 | CH-1, CH-2, CH-3, CH-5, CH-6, CH-7, CH-8, CH-9, CH-11 | Test lines narrowed to what their tests assert, tests that pin a condition named, and conditions no test asserts listed under none named (second test-line sweep); no change of behaviour | [plan 32](../plan/maintenance/32-test-line-sweep.md) |
| 2026-11-04 | CH-8, CH-9 | the test lines no longer cite the tests of a gain, frequency or rate change at an instant: a radio value is fixed for the Run | [Phase 8 note 47](../plan/phase8/47-no-change-while-streaming.md) stage 2 |
| 2026-11-04 | CH-9 | a transmitter's finality names the stop only: no cold change and no gain or frequency change occurs during a Run | [Phase 8 note 47](../plan/phase8/47-no-change-while-streaming.md) stage 2 fix round |
| 2026-11-15 | CH-4 | Test lines narrowed to what their tests assert, tests that pin a condition named, and conditions no test asserts listed under none named (third test-line sweep); no change of behaviour | [plan 32](../plan/maintenance/32-test-line-sweep.md) |
| 2026-12-11 | CH-8, CH-12 | CH-12: receivers publish read floors, the medium derives each transmit channel's horizon, a transmitter may drop what is behind it; `RootInstant` is ordered by value | [issue #144](https://github.com/k3komatsu/Ez-SDRv4/issues/144) |
| 2026-12-16 | CH-9 | rule text aligned with what the code does (pre-freeze rule sweep, specs 07–18); no change of behaviour | [plan 32](../plan/maintenance/32-test-line-sweep.md) |
| 2026-12-19 | CH-7, CH-10, CH-13 | `Medium::has_joined` is added; `RadiosSpec` has `schemas/sim/radios.v1.json`; CH-13 specifies the `sim.radios` document, its reader and check, the `gain_table` lookup and formula, and `rate_key`/`delay`; the `sim_radios.rs` rows are listed; no other change of behaviour | [plan 36](../plan/maintenance/36-sim-impairments.md) |
