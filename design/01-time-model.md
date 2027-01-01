# Phase 1 spec 01 — Time model

| Field | Value |
|---|---|
| Status | Accepted 2026-09-23 (Gate A; Phase 1 Step 5). Normative for `ezsdr-kernel::time`. Its amendments are listed in the closing Changes table. |
| Scope | Kernel time primitives: rational tick rates, clock domains and their registry, TimePoint and Duration, the two deadline kinds, ClockRelation, the TimeAuthority interface, SampleClock lifecycle, and the time records the Manifest carries. |
| Not in scope | The Simulation Engine (spec 08); TimingEnvelope field values (the Radio Model, spec 07); how a Provider measures its device clock against the host (spec 18 for the UHD Provider); conversions from UHD or SoapySDR representations, which are Provider boundary code. |
| Vision § covered | §15 in full; §19 "Two kinds of deadline"; §24; §27's sample-rate rule; §49 for `ClockDomainId`; §50's epoch ↔ UTC record (shape only); §58 #2 and #3 (interface only); §61's capture-at-sample-index consequence. |
| Audit §14.1 items | 2 in full (TimePoint representation, epoch, TimeAuthority, step-driven simulation: F2, F18); 11 in part (the deadline kinds: F8); 10 for the records defined here. |
| Re-review | R6 (a sample-rate change starts a new SampleClock), R9 (time naming), R12 (language-neutral shapes). |
| Modal verbs | "must" and "must not" are the normative verbs (OV-4a). "Should" does not appear inside a rule; where a rule needs a default that is not binding, it says so in explanatory text. |

---

## 1. Purpose

Every Module contract in Ez-SDR v4 carries a timestamp, and Vision invariant 32 fixes its representation: integer ticks at a rational rate, in a named ClockDomain, never floating-point seconds. This document turns that sentence into types, an exactness rule, and an interface for "now" and "wait until".

Three things must be true:

1. A block's time is a sample index in a domain whose relation to the device clock is exact, so that "capture at sample 4 096" and "transmit at device time T" are the same kind of statement.
2. Two timestamps that cannot be compared exactly cannot be compared at all, by construction rather than by convention.
3. Virtual time and device time are the same type behind the same interface, so that a component written against one runs against the other (Vision §15).

## 2. Evidence

- **Field representations.** UHD's `time_spec_t` is `int64` seconds plus a `double` fraction; srsRAN carries `uint64` sample ticks; SoapySDR uses `int64` nanoseconds. Three integer-leaning conventions, none of them floating seconds end to end. Verified in the audit, Finding 2 and Appendix B.
- **Why exactness matters.** On an X310 both 20 Msps and 25 Msps derive from one 200 MHz master clock, by decimation 10 and 8. Deciding whether a sample instant of one stream is also a sample instant of the other is a divisibility question, and floating point cannot answer it: of the 40 001 indices below 200 000 that do land on a shared sample instant, `floor(n / 25e6 * 20e6)` misplaces 2 208, the first at n = 105, where the product lands at 83.999… instead of 84. This corrects the framing in audit Finding 2, which attributes the problem to magnitude ("rounding at 10^12 samples"); the ulp of 50 000 seconds is about 7 ps, far finer than a 5 ns tick. The mechanism is inexact products under `floor` and `==`, not the size of the numbers. The conclusion is unchanged.
- **Arbitrary epochs.** A USRP's t = 0 is whatever PPS synchronisation set it to, and `set_time_unknown_pps` can take up to two seconds. Hence Vision §15 and §50 require every Run to record an epoch ↔ UTC relation with its uncertainty.
- **v3 lost time entirely.** `v3/cpp/uhd_usrp/multiusrp.cpp:698-702` returns only the sample count from `recv`, discarding both `md.time_spec` and `md.error_code`. The RFNoC receive path is slightly better and still loses the time: it prints the error code and restarts on a late command (`v3/cpp/uhd_usrp/uhd_rfnoc.cpp:449-465`) but reads no timestamp. No receive `time_spec` is read anywhere in `v3/cpp/`, so v3's received data carried no time at all. `v3/client/ezsdr.py:115-119` converted float seconds to nanoseconds in the client (`onTime`).
- **v3's `alignSize` is the requirement in disguise.** `v3/source/controller/cyclicrx.d:84-145` only serviced a capture request when every channel's `alignSize`-sized buffer was full, so a capture could start only at multiples of that buffer length (default 4 096, lines 228 and 449). Users set it to the transmitted waveform length to make the capture phase deterministic and to detect one-sample drifts by hand. Under this model a SampleClock tick *is* a sample index, so Vision §61's `capture(n, at: TimePoint | sample_index)` needs no separate mechanism.

## 3. Model

There are two kinds of domain and exactly two conversion paths.

```text
Root domains (one per timekeeper)              Derived domains (SampleClocks and their decimations)
  utc            1 GHz, epoch 1970               rx0.clk#7   root_ticks_per_tick 10/1, origin 1 000 000 003
  host.monotonic 1 GHz, arbitrary epoch          tx0.clk#8   root_ticks_per_tick  8/1, origin 1 000 000 000
  dev:x310#3     200 MHz, arbitrary epoch        proc.dd#9   root_ticks_per_tick 40/1  (a decimate-by-4 of #7)
  virtual#4      engine-chosen, arbitrary

same root        → integer arithmetic → Exact, or Inexact with a floor and a remainder
different roots  → ClockRelation      → UncertainTimePoint
anything else    → refused
```

A Derived domain names its Root directly; there are no chains. One tick of a SampleClock is one sample of that stream, so a `TimePoint` in a SampleClock is a sample index relative to the domain's origin.

## 4. Types

Language-neutral shapes (normative):

```text
NodeId              unsigned 32-bit; LOCAL = 0, the only value in v4.0 (§49)
ClockDomainId       { node: NodeId, local: unsigned 32-bit }
                    reserved local ids: 0 = utc, 1 = host.monotonic (both Root, tick_rate 1 000 000 000 / 1)
Rational            { num: unsigned 64-bit, den: unsigned 64-bit }   num > 0, den > 0, gcd(num, den) = 1
EpochRef            Utc1970 | Arbitrary { set_by: string }           e.g. "uhd.set_time_now", "sim.run_start"
                    | Pps { set_by: string }                   tick zero is the PPS edge set_by names, e.g. "uhd.set_time_unknown_pps"
ClockDomain         { id: ClockDomainId,
                      kind: Root    { tick_rate: Rational, epoch: EpochRef }
                          | Derived { root: ClockDomainId, root_ticks_per_tick: Rational,
                                      origin: signed 64-bit (root ticks) },
                      ended_at: optional TimePoint (in the root domain) }
TimePoint           { domain: ClockDomainId, ticks: signed 64-bit }
Duration            { domain: ClockDomainId, ticks: signed 64-bit }
Converted           Exact { point: TimePoint }
                  | Inexact { floor: TimePoint, remainder: Rational }
                    a reduced Rational (TM-2) with 0 < num < den: the fraction of one target tick left over
ClockRelation       { source: ClockDomainId, target: ClockDomainId,
                      measured_at: TimePoint (source),
                      offset: TimePoint (target),        the image of measured_at in the target domain
                      drift: float64,                    dimensionless: target seconds per source second, minus 1
                      drift_uncertainty: float64,        dimensionless, ≥ 0: the one-sided error bound on drift
                      uncertainty: Duration (target),    the bound at measured_at, before drift error accumulates
                      method: string (namespaced),
                      valid: { from: TimePoint (source), to: optional TimePoint (source) } }
UncertainTimePoint  { nominal: TimePoint, uncertainty: Duration }            both in the same domain
RelativeBudget      { duration: Duration }               positive, and in host.monotonic (TM-15)
AbsoluteDeadline    { time_point: TimePoint }
SampleClockRecord   { stream: ResourceId | port: PortRef { component, port },   exactly one
                      domain: ClockDomainId, root: ClockDomainId,
                      root_ticks_per_tick: Rational, origin: TimePoint (root),
                      ended_at: optional TimePoint (root), nominal_rate: Rational,
                      estimate: optional ClockEstimate,
                      annotations: Map<Namespace, Value>, omitted when empty } TM-13d
ClockEstimate       { uncertainty_ticks: optional unsigned 64-bit,            root ticks: the bound at each start's sample
                      drift_uncertainty_ppb: optional unsigned 64-bit }       its growth, per 10^9 of `d`, the distance on the clock from that sample
TimeError           DomainMismatch { expected, found } | NotARoot { id } | Unrelated { a, b }
                  | Inexact { floor }                the remainder lives on Converted
                  | Overflow
                  | UnknownDomain { id } | DuplicateDomain { id } | NotGoverned { id }
                  | OutsideValidity { at } | InvalidRational | LimitExceeded
                  | InPast { now, requested } | Stopped
                  | Malformed { field, why }        a value breaks its type's shape (TM-14, TM-15)
```

Illustrative Rust sketch, not normative:

```rust
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)] pub struct ClockDomainId { pub node: u32, pub local: u32 }
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)] pub struct Rational { num: u64, den: u64 } // ctor normalises
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)] pub struct TimePoint { domain: ClockDomainId, ticks: i64 }
// deliberately no PartialOrd on TimePoint or Duration; Duration's fields are private too
impl TimePoint {
    pub fn new(domain: ClockDomainId, ticks: i64) -> TimePoint;              // any pair is a valid value
    pub fn domain(self) -> ClockDomainId;
    pub fn try_cmp(self, other: TimePoint) -> Result<core::cmp::Ordering, TimeError>;
    pub fn checked_add(self, d: Duration) -> Result<TimePoint, TimeError>;
    pub fn checked_sub(self, other: TimePoint) -> Result<Duration, TimeError>;
    pub fn ticks_in(self, domain: ClockDomainId) -> Result<i64, TimeError>;   // one id check, then raw i64;
}                                                                             // the only read of the integer
pub struct ExactConversion { from: ClockDomainId, to: ClockDomainId, a: i128, n: u128, d: u128 }
impl ExactConversion {
    pub fn apply(&self, t: TimePoint) -> Result<Converted, TimeError>;
    pub fn try_exact(&self, t: TimePoint) -> Result<TimePoint, TimeError>;
}
pub struct ClockRegistry { /* RwLock<BTreeMap<ClockDomainId, ClockDomain>>, AtomicU32 next_local */ }
pub trait TimeAuthority: Send + Sync {
    fn now(&self, domain: ClockDomainId) -> Result<TimePoint, TimeError>;
    fn wait_until(&self, t: TimePoint) -> Result<(), TimeError>;
    fn schedule(&self, t: TimePoint, f: Box<dyn FnOnce(TimePoint) + Send>) -> Result<ScheduleHandle, TimeError>;
    fn cancel(&self, h: ScheduleHandle) -> bool;
}
pub struct ManualTimeAuthority { /* root id, Mutex<{now, BinaryHeap<(t, seq, f)>}>, Condvar, Arc<ClockRegistry> */ }
impl ManualTimeAuthority { pub fn advance_to(&self, t: TimePoint) -> Result<usize, TimeError>; }
```

## 5. Normative rules

### Representation and arithmetic

- **TM-1** A `TimePoint` is a pair of a `ClockDomainId` and a signed 64-bit tick count. No Kernel type stores a time or a duration as floating-point seconds. (Vision §15, invariant 32.)
  *Test:* the type definitions, and `ov_22_schema_freeze` on the committed schemas of `time_point`, `duration`, `clock_domain`, `clock_relation`, `relative_budget`, `absolute_deadline` and `sample_clock_record`.
- **TM-2** A `Rational` has `num > 0` and `den > 0`, is stored reduced by the greatest common divisor, and compares structurally. Constructing one with a zero component fails with `InvalidRational`. Multiplication, division and comparison are evaluated with 128-bit intermediates; a reduced result whose numerator or denominator exceeds 64 bits fails with `Overflow`. Nothing wraps, saturates or panics.
  *Test:* `tm_02_rational_normalises_by_gcd`, `tm_02_rational_rejects_zero`, `tm_02_rational_mul_div_use_wide_intermediates`, `tm_02_rational_cmp_cross_multiplies`; none named for the 128-bit intermediates.
- **TM-3** A `ClockDomain` is either `Root`, carrying a tick rate and an epoch reference — `Utc1970`, `Arbitrary { set_by }` (tick zero is whatever `set_by` set), or `Pps { set_by }` (tick zero is the PPS edge at which `set_by` set the time, and the root's oscillator is locked to the PPS's reference, so every whole second of the root is a PPS edge) —, or `Derived`, carrying its root's id, the exact number of root ticks per one of its own ticks, and an origin expressed in root ticks. A `Derived` domain names a `Root` directly: registration refuses a `Derived` domain whose root is unknown or is itself `Derived`, and refuses with `LimitExceeded` any `root_ticks_per_tick`, or any `Root`'s `tick_rate`, whose numerator or denominator exceeds 2^31.
  *Test:* `tm_03_a_pps_epoch_is_its_own_kind`, `tm_03_registration_limits`, `tm_03_root_tick_rate_capped`; none named for a denominator above 2^31 alone, on a Derived ratio or a Root `tick_rate`.
- **TM-4** Two domains are **exactly related** if and only if they have the same root, where a `Root` is its own root. For such a pair the conversion is
  `t_to = ((o_from − o_to) · d_from + t_from · n_from) · d_to / (d_from · n_to)`,
  evaluated with checked 128-bit integers, where `n`/`d` are the numerator and denominator of `root_ticks_per_tick` and `o` the origin (a `Root` has `o = 0`, `n = d = 1`). The result is `Exact` when the division leaves no remainder, and otherwise `Inexact`, whose `floor` is the largest tick at or before the true instant and whose `remainder` is the leftover fraction of one target tick. `try_exact` returns `Inexact` as an error.
  *Test:* `tm_04_derived_to_root_exact`, `tm_04_sibling_20_25_msps_exact`, `tm_04_sibling_20_25_msps_inexact`, `tm_04_disjoint_grids_never_exact`; none named for a negative instant's floor.
- **TM-5** Converting a `TimePoint` between domains with different roots is possible only through a `ClockRelation` whose source and target match, and yields an `UncertainTimePoint` (TM-14). There is no other path. (Vision §15.)
  *Test:* `tm_05_unrelated_roots_need_relation`, `tm_14_relation_converts_with_uncertainty`; none named for `ClockRelation::convert` refusing a `t` outside the relation's source.
- **TM-6** `TimePoint`s compare only within one domain. `try_cmp` and `checked_sub` on different domains fail with `DomainMismatch`. The type exposes no ordering operators; the only access to the raw integer is `ticks_in(domain)`, which fails on mismatch.
  *Test:* `tm_06_cross_domain_cmp_is_error`; decision T3's own-domain reads by `tm_06_the_own_domain_detector_sees_the_pattern` and `tm_06_no_crate_reads_ticks_in_their_own_domain`.
- **TM-7** A `Duration` names a domain. Adding or subtracting a `Duration` and a `TimePoint`, and subtracting two `TimePoint`s, require equal domains and fail with `DomainMismatch` otherwise.
  *Test:* `tm_07_duration_add_checks_domain` (a `Duration` with a `TimePoint`) and `tm_06_cross_domain_cmp_is_error` (two `TimePoint`s).
- **TM-8** All tick arithmetic is checked. A result outside the signed 64-bit range fails with `Overflow`.
  *Test:* `tm_08_tick_add_overflow_is_error`, `tm_08_conversion_overflow_is_error`, `tm_08_relation_rounding_does_not_saturate_at_two_to_the_63`, `tm_21_duration_cmp_overflow_is_error`.
- **TM-9** A `Duration` may be **rescaled nominally** between any two registered domains by the ratio of their nominal tick rates (`ticks · rate_to / rate_from`, checked 128-bit, exact or with a remainder). Rescaling ignores drift and produces no uncertainty. It is permitted for budgets, admission arithmetic and display, and it must not be used to place a `TimePoint` in another domain, which is TM-4 and TM-5.
  *Test:* `tm_09_duration_nominal_rescale`.
- **TM-10** A `Derived` domain's nominal tick rate is its root's tick rate divided by `root_ticks_per_tick`. Because one tick of a SampleClock is one sample, `ticks` in a SampleClock is the sample index relative to the domain's origin, and Vision §61's "capture at a requested sample index" is a `TimePoint` in that domain with no additional mechanism.
  *Test:* the conversion tests, whose expected values are all derived from this formula (`tm_04_derived_to_root_exact`, `tm_04_sibling_20_25_msps_exact`, `tm_04_sibling_20_25_msps_inexact`, `tm_04_disjoint_grids_never_exact`, `tm_09_duration_nominal_rescale`); the nominal rate by `tm_13a_sample_clock_declared_before_its_origin_exists`, the sample index by `mr_12_block_lengths` (block starts equal the running sample count) and, for the first sample, `tm_13b_first_block_is_tick_zero`.

### Identity and the registry

- **TM-11** `ClockDomainId`s are node-qualified; in v4.0 `node` is `LOCAL`. Local ids 0 and 1 are reserved for `utc` and `host.monotonic`, both `Root` at 1 GHz with epochs `Utc1970` and `Arbitrary` respectively. Every other id is allocated by the node's `ClockRegistry`, strictly increasing, and never reused within a Run. `allocate_id` returns `Result<ClockDomainId, TimeError>`; exhaustion returns `LimitExceeded` without changing allocator state. Local id `u32::MAX` is reserved as the exhaustion sentinel and cannot be registered. A failed SampleClock declaration records no handle. `register` refuses a domain whose `ended_at` is already set, with `Stopped`: `end` is the only way to end a domain (TM-12).
  *Test:* `tm_11_reserved_domains_present`, `tm_11_registry_allocates_monotonic_unique`, `tm_11_registration_at_the_id_ceiling_does_not_wrap`, `tm_11_sparse_high_ids_exhaust_without_reuse_or_partial_declarations`, `tm_12_register_refuses_an_ended_domain`.
- **TM-12** Every domain named by a `TimePoint` that leaves its producer — in a block, an event, an action or a record — must be registered first. Registering a duplicate id fails with `DuplicateDomain`. A registered domain is immutable except that `ended_at` may be set once. `ClockRegistry::domains()` returns every registered domain in id order, which is what the Manifest's `clocks.domains` records (RS-38). `declare_sample_clock` and `declare_port_clock` also record the handle they return, and `ClockRegistry::declared_sample_clocks()` lists every declared handle in declaration order, registered or not: the first receive clock of a stream that exists at `prepare` is declared then and registered only at its first sample (TM-13b), and KC-16 resolves a `SpecTime` against its ratio before then; a later clock is declared when TM-13a says. A SampleClock's domain and its record (TM-13d) appear at one instant.
  *Test:* `tm_12_duplicate_registration_is_error`, `tm_12_register_refuses_an_ended_domain`, `tm_13c_sample_clock_new_id_on_rate_change`, `tm_13b_first_block_is_tick_zero`, `tm_12_domains_lists_every_registered_domain`, `tm_13a_declared_clocks_are_listed_before_registration`; none named for the producer obligation that a domain named by a block, event, action or record is registered first.
- **TM-13a** A SampleClock is a `Derived` domain owned by exactly one owner: a stream (a Provider's `declare_sample_clock`, naming a `ResourceId` within its own tree) or a component's out port (an Executor's `declare_port_clock`, naming a `PortRef`). The rules below apply to both, except TM-13b, TM-13c and TM-13e, which are a stream clock's origin and rate change; a port clock's start and end are TM-13f's. Its id and its `root_ticks_per_tick` are allocated from the effective, post-coercion rate. The first SampleClock of a stream that exists at `prepare` is allocated then, from the rate in the PrepareReport; a later one is allocated when its Provider declares it, at a moment its Vocabulary sets (radio: RM-25), which the Kernel does not fix. The domain it hangs off **must** be a `Root`; naming a `Derived` one is refused as `NotARoot`. The Provider allocates it through `PrepareContext.clocks.declare_sample_clock`, from its own effective post-coercion rate, naming the stream by a `ResourceId` within its own tree; it registers the domain with `register_sample_clock` when TM-13b or TM-13e fixes the origin. A clock whose record TM-13d requires to carry `estimate`, a stream's or a port's (TM-13f), is registered with `register_estimated_sample_clock` instead, which records the estimate with the origin. The coordinator records every registered SampleClock in the Manifest (KC-45).
  *Test:* `tm_13a_sample_clock_declared_before_its_origin_exists`, `tm_13a_declared_clocks_are_listed_before_registration`, `tm_13a_a_record_names_exactly_one_owner`, `tm_13a_the_published_schemas_name_no_private_wire_type`, `tm_13a_a_port_clock_hangs_off_a_root_like_any_other`, `tm_13d_an_estimated_clock_is_recorded_with_its_bounds` (an estimated clock registered with its bound), `tm_13f_a_port_clock_copies_its_input_estimate` (a port clock registered from its input's estimate), spec 06's `kc_45_sample_clocks_and_domains_are_recorded` (a Provider's `prepare` declares through `PrepareContext.clocks` and the Manifest records the clock) and, on MockRadio, `mr_07_prepare_cases` (two clocks declared at prepare on the effective rate); none named for a ratio taken from a coerced rate.
- **TM-13b** A **receive** stream's SampleClock origin **must** be the root tick its first sample was scheduled for, and a sample's index counts from that origin; the domain **must** be registered before the first block naming it is published. A component's output clock is TM-13f's. Where its Vocabulary lets it (radio: RM-25), a Provider that cannot know the root tick of a receive clock's first sample — as when its device cannot be told when to start — places the origin at its estimate of that tick instead and registers the clock with `estimate` (TM-13d); it publishes a block on such a clock only once the Authority's `now` is at or after the block's end on the root, an inexact end rounded up, so that the block ends at or before the `until` of every pass or round that begins after its publish (spec 05 MA-20, MA-30). Conversions on the root stay exact arithmetic (TM-4); only `estimate` says how far the clock's instants may lie from the device's.
  *Producer obligation:* a Provider that places a receive clock by estimate; no v4.0 Provider does. *Test:* `tm_13b_first_block_is_tick_zero` and, on MockRadio, `mr_11_start_cases` (MR-11); the publish rule by `tm_13b_an_estimated_block_is_published_only_once_its_end_has_come` (a fake Provider on a device-paced Run); none named for the domain being registered before the first block naming it is published and for a Simulation round.
- **TM-13e** The first SampleClock of a **transmit** stream that exists at `prepare` has its id and ratio allocated then (TM-13a), but its origin is fixed at **`arm`**: the first instant at or after the root tick at which the stream is armed at which the new clock may have its first sample — for a radio stream, the first on its root's lattice (RM-25) —, and the domain is registered before any burst is admitted against it. A plan-time admission check compares leads only, which TM-21 does from the nominal rates TM-13a already fixed and which needs no origin; the conversion of a target onto the sample grid (spec 02, SC-23a) happens at the first admission point after `arm`. A transmit stream re-created by a `cold` update (UC-3) takes as the origin of its new SampleClock, allocated when TM-13a says, the new origin its Vocabulary places.
  *Test:* `tm_13e_tx_origin_fixed_at_arm`; on MockRadio, `mr_09_the_transmit_clock_starts_on_its_lattice`; on the UHD Provider, spec 18's `ur_15_every_clock_starts_on_its_lattice`; none named for the domain being registered before any burst is admitted against it and the origin of the SampleClock a `cold` update re-creates.
- **TM-13c** A SampleClock never changes its rate: a rate change of a running stream ends its clock and starts a new one (UC-3), so a consumer sees the change in the block's domain id. A component's output clock ends as TM-13f says.
  *Test:* `tm_13c_sample_clock_new_id_on_rate_change` (the registry's mechanics), spec 02's `sc_13_tm_13c_rate_change_is_a_new_domain_not_a_gap` (a block naming the new domain is `DomainChanged`) and spec 10's `hd_10_a_capture_spans_a_gap_and_a_clock_change` (two continuity maps).
- **TM-13f** A component's output SampleClock is a port clock (TM-13a) of an out port of a sample-stream contract, declared and registered by the component on its data thread, on the first block it consumes in an input domain, before it publishes anything and whether or not that block yields output: its origin is the root tick of that input clock's origin and its ratio is the input's times the component's decimation, and its record copies that input clock's `estimate` (TM-13d, registered as TM-13a says). A new input domain (an id that differs, whatever the rate or origin) ends the output clock and starts a new one, in the order end, declare and register, publish.
  The end instant is an integer root tick: the input clock's `ended_at` when it has one, else the end of the last block consumed in that domain converted to root with an inexact result rounded up. A live output clock is also ended by the same rule when the component stops, and one already ended is not ended again. A block's time on a port clock is an index on the output's own grid, so `lost` after an input gap counts output ticks. A port clock is no transmit target (KC-24 step 7). A decimated port clock's `ended_at` can precede the root image of its last output block's end. Loss seen on the input persists across a domain change and the first block of the new clock reports it (SC-13a); loss pending when the component stops, after its last published block, has no block to ride on: a link drop in it is counted in `links[].drops` only, and any other (a radio overrun) is in the radio's own records.
  *Producer obligation:* a component that publishes a sample stream, tested through the reference producers of `ezsdr-acceptance`. *Test:* `tm_13f_a_new_input_domain_ends_the_output_clock_and_starts_one_before_its_first_block`, `tm_13f_a_drop_carried_at_a_domain_change_is_reported_on_the_new_clock`, `tm_13f_a_drop_after_the_last_block_is_counted_but_not_in_the_continuity`, `sc_13_a_decimator_counts_lost_on_its_output_grid`, `sc_13_a_port_clocks_first_block_measures_its_jump_from_the_origin`, `hd_10_a_capture_across_a_component_clock_change_has_two_maps`, `tm_13f_a_first_block_whose_end_overflows_registers_no_output_clock`, `tm_13f_a_non_host_first_block_registers_no_output_clock`, `tm_13f_a_port_clock_copies_its_input_estimate`, `uhd_d2_a_gated_receive_is_one_omitted_gap_whatever_the_block_length`.
- **TM-13d** The Manifest records one `SampleClockRecord` per SampleClock, in order, per owner. (Vision §15, §23, §27, §50.) A record carries `estimate` exactly when its clock's instants are an estimate rather than its device's own count, as are those of a receive clock placed by estimate (TM-13b), of a transmit clock whose Provider starts each burst by its own reading of the root, and of a port clock whose input clock carries one (TM-13f). `uncertainty_ticks`, when present, bounds in root ticks how far the true instant of a start's sample lies from its instant on the clock — a start's sample being a receive clock's first sample or a burst's first sample on a transmit clock —, and `drift_uncertainty_ppb`, when present, bounds how much that distance grows for a later sample of the clock or burst: with `d` the distance on the clock, the later sample's instant on the clock minus the start's sample's instant on the clock, in root ticks, the later sample's distance from its true instant exceeds the start's sample's by at most `⌈d·ppb/10^9⌉` (with `uncertainty_ticks` also present, the total bound is `uncertainty_ticks + ⌈d·ppb/10^9⌉`); a Provider writes a bound only when it holds at every start on the clock, and an absent bound is unknown. `annotations`, absent when empty, is what the owner says of everything on the clock, by namespace (`SampleClockHandle::annotated`, before the registration); the Kernel reads none of it, and a clock derived from another takes none of its.
  *Producer obligation:* a Provider that places a clock by estimate. *Test:* `tm_13c_sample_clock_new_id_on_rate_change` (the records in order), `tm_13d_a_provider_clock_record_serializes_as_before` (a stream-owned record's JSON), `tm_13d_a_record_keeps_its_owner_s_annotations`, `tm_13c_a_port_clock_is_ended_like_a_stream_clock` (a port-owned record's end), `tm_13d_an_estimated_clock_is_recorded_with_its_bounds` (the estimate's bounds and the record lookup), `tm_13d_an_estimate_s_shape_is_closed` (the closed shape in the decoder and schema), `tm_13d_a_record_is_read_only_from_an_object` (a JSON array is no record) and `tm_13d_the_written_drift_bound_holds_for_a_slow_and_a_fast_crystal` (`untimed.rs`; the written bound covers a crystal 5 % slow and one 5 % fast) and spec 06's `kc_45_sample_clocks_and_domains_are_recorded` (the Manifest's `clocks.sample_clocks`); the record's shape is §4's, the envelope spec 04's.

### Relations and deadlines

- **TM-14** **Relation conversion.** Given `t` in the source domain with `valid.from ≤ t` and, when `valid.to` is present, `t ≤ valid.to` — otherwise `OutsideValidity` — let `delta = t − measured_at` in source ticks, let `delta_t` be `delta` rescaled to the target domain by TM-9, and let `drift_ticks = round(delta_t · drift)`. Then

  ```text
  nominal     = offset + delta_t + drift_ticks
  uncertainty = relation.uncertainty
              + |delta_t| · drift_uncertainty, rounded away from zero    drift error since measured_at
              + 1 tick + (1 tick if the rescale had a remainder)
  ```

  `ClockRelation::new` is the relation's shape check, and its deserialiser goes through it, so no other relation exists: `measured_at` and both `valid` bounds are in `source`; `offset` and `uncertainty` are in `target`; `uncertainty` is not negative; `drift` is finite; `drift_uncertainty` is finite and not negative; and `valid.from ≤ valid.to` when `to` is present. A failure is `Malformed { field, why }`, naming the field. Conversion therefore checks only `t`.

  The uncertainty **must** grow with elapsed time. `drift` and `drift_uncertainty` are the only floating-point quantities in the time model, and neither reaches a stored `TimePoint` unrounded. A `drift_uncertainty` of zero claims that the drift is known exactly. The Kernel does not chain relations: a caller needing source → A → target measures or composes that relation explicitly.
  *Test:* `tm_14_relation_converts_with_uncertainty`, `tm_14_relation_outside_validity`, `tm_14_uncertainty_grows_with_elapsed_time`, `tm_14_zero_drift_uncertainty_is_constant`, `tm_14_new_refuses_each_malformed_field_by_name`, `tm_14_deserialising_goes_through_new`; none named for the uncertainty formula's rounding steps (the extra tick when the rescale has a remainder, the away-from-zero drift-error term, and `drift_ticks`'s rounding).
- **TM-15** `RelativeBudget` and `AbsoluteDeadline` are distinct types with no common supertype. A `RelativeBudget`'s duration must be positive and in `host.monotonic`, the domain in which an Executor measures elapsed processing time; constructing or deserialising one in another domain fails with `DomainMismatch`, and one of zero or fewer ticks with `Malformed`. `RelativeBudget::deadline_from(arrival)` yields `AbsoluteDeadline(arrival + duration)` and fails with `DomainMismatch` unless `arrival` is in `host.monotonic`. `AbsoluteDeadline::remaining(now)` is a same-domain checked subtraction. Nothing compares a budget at admission; the native Executor checks one at run time in the device-paced classes only, each component's turn (its due `on_timer` calls and its `step`) in host time (spec 14 NX-10), and Simulation charges no processing time; the event of a miss is `COMPONENT_DEADLINE_MISS`, whose `ComponentDeadlineMissPayload` is in `host.monotonic` nanoseconds (RS-32b); envelope checks compare absolute deadlines in device domains (SC-27). (Vision §19.)
  *Test:* `tm_15_budget_deadline_from_arrival`, `tm_15_budget_rejects_non_host_domain`, `tm_15_deserialized_budget_preserves_the_host_domain_constraint`, `tm_15_budget_must_be_positive` and `nx_10_a_slow_on_timer_is_a_miss_of_its_component` (a slow `on_timer` alone and a fast handler with a slow `step` each make one miss of the turn's elapsed time).

- **TM-21** Two `Duration`s of the same domain compare on their ticks. Two `Duration`s of different domains compare **exactly**, by cross-multiplying against their nominal tick rates with 128-bit intermediates: `a` in domain A is at least `b` in domain B exactly when `a.ticks · num_B · den_A ≥ b.ticks · num_A · den_B`, where `num/den` are the domains' nominal rates (TM-10). The products are evaluated with checked 128-bit intermediates. An overflow returns `Overflow` rather than wrapping, as TM-8 does everywhere else. Nothing is rescaled and nothing is rounded. It is what spec 02's SC-27 uses to compare a transmit target's lead, expressed in a SampleClock, against a `min_command_lead` declared in `host.monotonic` (MA-10). TM-9 is the rule for *producing* a `Duration` in another domain; it is not needed to compare two.
  *Test:* `tm_21_duration_cmp_same_domain`, `tm_21_duration_cmp_across_domains_is_exact`, `tm_21_duration_cmp_survives_awkward_rates`, `tm_21_duration_cmp_overflow_is_error`.

### Time Authority

- **TM-16a** A Run has exactly one `TimeAuthority`. It **declares** the set of domains it governs, which must include one **primary** `Root`, every `Derived` domain of that root, and `host.monotonic`. A Simulation Authority declares every root it simulates, including device timekeepers that drift independently of its primary root. `host.monotonic` is always governed.
  *Test:* `tm_16a_host_monotonic_always_governed`, `tm_16b_engine_governs_a_drifting_virtual_device`, and the every-`Derived` clause by `tm_16_authority_now_in_derived_floors` (its `now` on a `Derived` domain of the primary root is `Ok`, which requires `governs`).
- **TM-16a1** The Authority **drives** `host.monotonic` as virtual time in the **Simulation** class only. In RealtimeEmulation and Hardware it reads the real host clock and paces its primary root against that.
  *Test:* `tm_16a1_host_monotonic_driven_only_in_simulation`.
- **TM-16b** Governing a domain and being exactly related to it are different properties, and the governed set is declared rather than inferred from relatedness. An Authority advances the clocks it governs and accepts callbacks on them even where no exact conversion to its primary root exists. `NotGoverned` means that **no timekeeper in this Run advances that domain**, not that the domain is unrelated to the primary root. A Simulation Engine driving two independently drifting virtual devices governs both, so each model schedules on its own domain at an instant the Engine generated exactly, and the event order reproduces from the seed (Vision §58 #3). In the Simulation class what `next_wakeup` returns is an instant on the primary root, so an Authority that governs a second root is scheduled on it but not woken from it (spec 05 MA-29).
  *Test:* `tm_16b_engine_governs_a_drifting_virtual_device`, `tm_16b_ungoverned_root_is_not_answered`.
- **TM-16b1** Converting between a governed domain and a domain with another root still goes through a `ClockRelation` (TM-14) supplied by that domain's owner, and still yields an uncertain result. Governance settles who advances a clock, not what arithmetic is exact.
  *Test:* `tm_16b_ungoverned_root_is_not_answered`.
- **TM-16c** `now(d)` for a `Derived` domain returns the floor conversion of its root's current time. `schedule(t, f)` requires `t` in a governed domain and **a tick of that domain's root** (`Inexact` otherwise), and at or after `now` under an Authority whose pacing is `FreeRunning` (`InPast` otherwise); under a `WallPaced` or `Device` Authority it requires `t` only at or after the last instant `next_wakeup` fired (`InPast` otherwise), and an accepted `t` at or before `now` fires at the next `next_wakeup`, which returns `t`. Callbacks fire in ascending time, ties in insertion order; under a `FreeRunning` Authority they observe `now()` equal to their fire time while running, and under a `WallPaced` or `Device` one, whose clock does not stop for a callback (TM-16a1), they observe `now()` at or after their fire time. A caller that wants a rounding converts and rounds before scheduling; the Kernel does not pick one on its behalf. In `ManualTimeAuthority`, `schedule`, `advance_to` and `wait_until` require a tick of the root; `schedule` and `advance_to` refuse a past instant with `InPast`, and `wait_until` returns at once for an instant already reached (TM-16d); the Simulation Engine's `wait_until` waits for the next root tick at or after an instant between ticks (SE-10). `cancel` reports whether the callback was still pending. A handle means something only to the Authority that returned it; given to another, it may cancel a callback of that one.
  In this rule, "ascending time" and "the last instant `next_wakeup` fired" are per **root timeline**: a device root and the domains derived from it share one queue and one `last_fired`, and `host.monotonic` — not derived from any root — another. Two instants on different timelines are not compared as numbers, and a root and a `host.monotonic` instant due in one check fire root first.
  *Test:* `tm_16c_a_derived_instant_between_root_ticks_is_refused`, `tm_16_authority_order_and_now` (ascending time, the tie order from its callbacks' distinct markers, and `now()` equal to each fire time), `tm_17_authority_cancel_and_in_past`, `tm_16_authority_now_in_derived_floors`, `tm_16_authority_wait_until_wakes`; the paced clauses by `tm_16c_a_paced_callback_sees_now_at_or_after_its_instant` and `tm_16c_a_paced_authority_accepts_an_instant_already_passed` (`crates/ezsdr-kernel/tests/device_paced.rs`, on the `WallAuthority` double; the Kernel has no paced Authority of its own), and the firing of an accepted instant at or before `now` by spec 06's `kg_02_a_wake_that_fires_before_schedule_returns_still_clears` (a wake scheduled at the current instant runs on a waiting `next_wakeup` before `schedule` returns); the root timelines by spec 18's `ur_07_the_root_fires_first_when_both_are_due` and `ur_07_in_past_is_judged_per_root_timeline`, on the UHD Provider's Authority; spec 08's `se_11_next_wakeup_order_ties_and_cap` pins ties for the Engine's own Authority and `se_10_time_authority_contract` pins `schedule`'s `NotGoverned` on a domain it does not govern; none named for `advance_to`'s `NotGoverned` on a domain the Authority does not govern.
- **TM-16d** `wait_until(t)` fails with `NotGoverned` unless `t` is in a governed domain, and otherwise returns once `now` reaches `t`. It blocks, so it belongs to thread-driven components and must not be called by a step-driven one.
  *Test:* `tm_16d_wait_until_non_governed`, `tm_16_authority_wait_until_wakes`, and that it blocks by `tm_17a_every_waiter_wakes` (eight waiters blocked when the single `advance_to(50)` runs, and all eight return); none named for the step-driven prohibition — no test refuses a step-driven caller.
- **TM-17a** The Kernel ships `ManualTimeAuthority`: time advances only on `advance_to(t)`, which fails with `InPast` when `t` precedes `now`, fires every due callback — including callbacks scheduled by callbacks during the same advance — in TM-16c order, then sets `now` to `t` and wakes every `wait_until` waiter. `next_due` reports the earliest pending instant on the primary root without advancing.
  *Test:* `tm_16_authority_order_and_now`, `tm_17_authority_nested_schedule`, `tm_17_authority_cancel_and_in_past`, `tm_17_next_due_reports_without_advancing`, `tm_16_authority_wait_until_wakes`, and the plural by `tm_17a_every_waiter_wakes` (in `crates/ezsdr-kernel/src/time/authority.rs`, where eight threads call `wait_until(50)` and each one, under the Authority's state mutex, announces on a `cfg(test)`-only channel that it is about to block, so that after all eight announcements the single `advance_to(50)`, which the test makes only once it has held that same mutex again, finds every caller blocked, barring a spurious condvar wakeup, and all eight return).
- **TM-17b** `advance_to` fails with `LimitExceeded` after a bounded number of callbacks fire at one instant (the default is 1 000).
  *Test:* `tm_17b_advance_to_zero_delay_cap` (a cap of 8 set with `with_callback_cap`), and the default by `tm_17b_the_default_cap_is_one_thousand` (`DEFAULT_CALLBACK_CAP` and 1 000 callbacks at one instant before `LimitExceeded`).
- **TM-18** In v4.0 the Manifest's `clocks.relations` holds the Run's Authority's relations only; a Provider that owns a timekeeper of its own writes that timekeeper's relation in its own Manifest section (RS-39). In Hardware the Manifest records a `ClockRelation` from the Run's primary root to `utc`, with its uncertainty; a device-paced Run whose Authority publishes none records a `CleanupFailure` saying so (KC-45). The Kernel defines the record; the Authority measures its relations (MA-29), and a Provider that owns a timekeeper of its own measures that timekeeper's relation. In the Simulation class the primary root is virtual and has no relation to `utc`; the Manifest records none, and the Run's placement in wall-clock time is the `host_utc_nanos` of its transitions (RS-5). In Hardware the Run's Authority returns its relations from `Authority::relations` (MA-29), from its primary root to `host.monotonic` and to `utc`, each with `source` its primary root and an `uncertainty` that bounds its own error. The relation to `utc` cannot bound the host clock's own error against UTC, which the Authority does not know: its `uncertainty` excludes that error and its `method` says so, and a reader who needs a bound on UTC itself adds the host's (from NTP or PTP, outside the Run). (Vision §15, §50.)
  *Producer obligation:* the measurement, which spec 18 tests for the UHD Provider (`ur_08_the_relations_bracket_a_device_read`). *Test:* the coordinator's recording by `kg_11_a_device_paced_run_records_its_root_s_relations`, `kg_11_a_simulation_run_records_none`, `kg_11_a_device_paced_run_without_a_utc_relation_says_so` (KC-45); none named for a Provider-owned timekeeper's relation in its own Manifest section (RS-39).

### Serialisation

- **TM-19** In documents, a `TimePoint` serialises as `{domain: {node, local}, ticks}`, a `Rational` as `{num, den}` with integer members, and `ClockRelation.drift` as a JSON number. The encoding of 64-bit integers is settled in `00-overview.md` §6.
  *Test:* `ov_22_schema_freeze`, `tm_14_deserialising_goes_through_new`.
- **TM-20** Converting from an external representation — UHD seconds plus fraction, SoapySDR nanoseconds — is Provider boundary code that uses TM-9 rescaling with explicit rounding. The Kernel offers no approximation of a floating-point value by a `Rational` in v4.0.
  *Producer obligation* at the Provider boundary, which spec 18 tests for the UHD Provider (`ur_03_time_specs_round_trip`).

## 6. Worked numbers

Exact conversion on an X310. Root `dev` runs at 200 MHz. Stream A at 20 Msps has `root_ticks_per_tick = 10/1`, stream B at 25 Msps has `8/1`.

| case | t_A → root | → t_B | result |
|---|---|---|---|
| origins 0, t_A = 4 | 40 | 40/8 | `Exact 5` |
| origins 0, t_A = 7 | 70 | 70/8 | `Inexact { floor 8, remainder 3/4 }` |
| origins 0, t_A = 10^12 | 10^13 | 1.25 · 10^12 | `Exact`; fits in `i64`, and floating point could not have proven exactness |
| o_A = 1 000 000 003, o_B = 1 000 000 000, t_A = 0 | 1 000 000 003 | 3/8 | `Inexact { 0, 3/8 }` |
| same origins, t_A = 5 | 1 000 000 053 | 53/8 | `Inexact { 6, 5/8 }` |
| same origins, any t_A | 3 + 10·t_A | always odd mod 8 | never exact: the two sample grids are disjoint |

The last row is why `origin` exists. A stream started with `stream_now` begins on an arbitrary root tick, and two such streams may share no sample instant at all. Floating seconds would report spurious coincidences between them.

Overflow bound. With `|ticks|` and `|origin|` at most 2^62 and every ratio term at most 2^31 by TM-3, the numerator of TM-4 needs at most 126 bits and fits in a signed 128-bit integer. At the extremes of all fields the expression would need 193 bits, which is why TM-3 caps the ratio and TM-8 checks every step rather than reaching for arbitrary precision.

Relation conversion. Source `dev` at 200 MHz, target `utc` at 1 GHz, `measured_at = 200 000 000` (device time one second), `offset = 1 700 000 000 000 000 000` ns, `drift = 1e-6`, `drift_uncertainty = 1e-8`, `uncertainty = 50` ns. Converting `t = 400 000 000`: `delta` is 200 000 000 device ticks, which rescales exactly to 1 000 000 000 ns; `drift_ticks = round(1e9 · 1e-6) = 1 000`; `nominal = offset + 1 000 001 000` ns; `uncertainty = 50 + ceil(1e9 · 1e-8) + 1 = 61` ns.

The growth term is the point of TM-14. One second after the measurement it adds 10 ns; ten minutes after it adds 6 µs and dominates. The `offset` in this example, 1.7 × 10^18, is also why the canonical form carries the integer profile of `00-overview.md` X5: through a strict RFC 8785 double it would lose its last bits and two Runs a nanosecond apart would share a Manifest hash.

## 7. Decisions

| # | Decision | Choice | Rejected (one line each) | Ceiling / upgrade path |
|---|---|---|---|---|
| T1 | Rational tick rates | Own `Rational` of two unsigned 64-bit fields, gcd-normalised, 128-bit intermediates, errors not panics; about forty lines | `num-rational` (a dependency plus `num-traits` for what fits in forty lines, and its `Ratio` multiplication panics on overflow where we must return an error); floating-point rates (TM-1); a fixed 1 ns tick (30.72 MHz is not an integer number of nanoseconds) | Ratio terms and `Root` tick-rate terms ≤ 2^31 with ticks ≤ 2^62 make overflow provably impossible (TM-3, TM-21). The cap puts a `Root` above about 2.1 GHz out of direct reach; a 4 Gsps direct-sampling clock registers as a 2 GHz root with `root_ticks_per_tick = 1/2`, which TM-3 and TM-4 both accept. Widening the fields to 128 bits is a layout change only, since documents already carry integers |
| T2 | Domain tree | `Root` plus `Derived`-to-root with a ratio and an origin in root ticks | Parent chains (composition arithmetic and a deeper overflow analysis for no gain in exactness); a shared epoch without an origin (cannot express a `stream_now` start on a root tick not divisible by the decimation, so the disjoint-grid row above becomes unrepresentable); block times in root ticks (then a SampleClock is not a domain and TM-10 is lost) | Every domain's tick zero lies on a root tick; a rational origin is the upgrade if a future device needs one |
| T3 | Cross-domain comparison | Runtime check returning `DomainMismatch`; no ordering operators; private fields, so `ticks_in()` is the only read of the integer: it does the check once at ingress and then the hot loop is raw `i64`. The reader names the domain it expects; outside the time model `x.ticks_in(x.domain())` is refused by `tm_06_no_crate_reads_ticks_in_their_own_domain` unless the line says why (`// own domain: …`) | `PartialOrd` returning `None` (`a < b` silently false is exactly the bug class this model exists to prevent); a type-level domain parameter (domains are runtime objects created at `prepare`, serialised forms carry ids anyway, and branded types would wreck link and plugin ergonomics); panicking (the real-time path) | One id comparison per block at ingress |
| T4 | Duration | Domain-tagged, checked against `TimePoint` | Untagged (1 000 ticks at 20 Msps added to a 200 MHz point is a silent factor-of-ten error) | none |
| T5 | Deadlines | Two newtypes; `RelativeBudget` in `host.monotonic` | One `Deadline` enum (the audit §13 tree writes it that way as shorthand, but Vision §19 says distinct types and the checks that consume them differ); a domain-less nanosecond budget type (a second duration type where the reserved domain gives the same thing with one) | In the Simulation class the Engine must drive `host.monotonic` as virtual time (Phase 2) |
| T6 | ClockRelation numerics | Offset and uncertainty in integer target ticks; `drift` and `drift_uncertainty` as floats; the stored uncertainty is the bound **at `measured_at`**, which TM-14 grows with elapsed time | Drift as a `Rational` (it is a measurement; there is nothing exact to preserve); deferring `drift_uncertainty` as an additive change — it is not, because the ClockRelation schema freezes at v4.0 and a reader of a v1 Manifest would take a constant bound at face value; storing relations inside `ClockDomain` (they are re-measured and there are many per Run) | A linear bound with no allowance for a non-linear excursion; a relation whose `valid.to` is absent grows its bound without limit, which is honest rather than wrong |
| T7 | Conversion API | `ExactConversion` precomputed at plan time, `apply` returning `Converted`, plus `try_exact` | Going through the registry on every call. The reason is not mainly the map lookup: precomputing the three integer terms once is where §6's 126-bit overflow bound is pinned, because registration enforces the caps that make every later `apply` provably safe, and a per-call path would have to re-derive them. Also rejected: returning a floating-point remainder | none |
| T8 | TimeAuthority shape and scope | Synchronous trait with `now`, `wait_until`, `schedule`, `cancel`; one Authority per Run that **declares** the domains it governs, which must include a primary root, that root's derived domains and `host.monotonic`, and for a Simulation Authority every root it simulates even where no exact conversion exists; `host.monotonic` is driven as virtual time in the Simulation class and read from the real clock in every other; `ManualTimeAuthority` in Phase 1 behind a `testing` feature | An async trait (pulls a runtime into the Kernel and forces every Provider to be async); one Authority per *root*, which was the first draft's rule and made `now(host.monotonic)` fail in every Simulation Run, so no `RelativeBudget` could be evaluated and `COMPONENT_DEADLINE_MISS` could never fire, while leaving a two-device Run with two Authorities and no rule for which one `wait_until` uses; an Authority that answers exactly for every root (it cannot — unrelated roots are related only by measurement); scheduling Kernel `Action` values directly (`Action` belongs to spec 04, which wraps `schedule`); building the discrete-event Engine now (Phase 2) | Conversion between roots stays uncertain however governance is declared (TM-16b1); the Engine generalises the manual authority without changing the trait |
| T9 | SampleClock lifecycle | Id and ratio at `prepare`, origin and registration before the first block, a new id on a rate change | Creating it at `start` (then the plan and the links cannot reference it); origin always zero (T2); changing the rate in place (re-review R6) | none |
| T10 | Reserved domains | `utc` and `host.monotonic` at 1 GHz with fixed local ids | Seconds plus fraction (UHD's shape, not ticks); reserving none (the Manifest's epoch ↔ UTC target becomes ad hoc and budgets have no static domain) | 1 ns resolution for host and UTC; finer would be a new reserved id |
| T11 | Overflow | Checked, returning `Overflow` | Wrapping, saturating, panicking | none |
| T12 | `now()` in a derived domain | Floor | Erroring on an inexact instant (makes `now` unusable in a SampleClock, which is where it is needed) | none |
| T13 | Relation chaining | Not in the Kernel | A graph search over registered relations (Finding 2 asks only for the type) | A composition helper can live in a Vocabulary crate |

## 8. Tests

| test | input | expected | rules |
|---|---|---|---|
| `tm_02_rational_normalises_by_gcd` | 200 000 000/10, 6/4 | 20 000 000/1, 3/2, structurally equal | TM-2 |
| `tm_02_rational_rejects_zero` | 0/5, 5/0 | `InvalidRational` | TM-2 |
| `tm_02_rational_mul_div_use_wide_intermediates` | (u64::MAX/1)·(1/u64::MAX), (2^40/3)·(3/2^40) | 1/1 for both, no panic | TM-2 |
| `tm_02_rational_cmp_cross_multiplies` | 1/3 versus 2/5, then near-maximum values | correct ordering, no overflow | TM-2 |
| `tm_04_derived_to_root_exact` | ratio 10, origin 1 000 000 003, t = 7 | root 1 000 000 073, `Exact` | TM-4 |
| `tm_04_sibling_20_25_msps_exact` | origins 0, t_A = 4, then 10^12 | `Exact 5`, `Exact 1.25e12` | TM-4 |
| `tm_04_sibling_20_25_msps_inexact` | origins 0, t_A = 7 | `Inexact { 8, 3/4 }`; `try_exact` gives `Inexact` | TM-4 |
| `tm_04_disjoint_grids_never_exact` | o_A = 1e9+3, o_B = 1e9, t_A in 0..1000 | every result inexact | TM-4 |
| `tm_08_conversion_overflow_is_error` | t = 2^62 with ratio 2^31/1 in both directions | `Overflow`, no panic | TM-8 |
| `tm_03_a_pps_epoch_is_its_own_kind` | `{ kind: pps, set_by }`; `{ kind: arbitrary, set_by: "uhd.set_time_unknown_pps" }` | `Pps`, serialised back as `pps`; the second stays `Arbitrary` | TM-3 |
| `tm_03_registration_limits` | ratio 2^31+1; a derived domain of a derived domain; an unknown root | `LimitExceeded`, error, `UnknownDomain` | TM-3 |
| `tm_06_cross_domain_cmp_is_error` | `try_cmp` and `checked_sub` across domains, then within one | `DomainMismatch`, then success | TM-6 |
| `tm_06_the_own_domain_detector_sees_the_pattern` | `x.ticks_in(x.domain())` spelt on one line, across lines, with spaces and on a call; `x.ticks_in(root)`, `x.ticks_in(y.domain())`, and a line marked `// own domain: …` | the first four are found, the last three are not | TM-6, T3 |
| `tm_06_no_crate_reads_ticks_in_their_own_domain` | every `.rs` file under `crates/*/src` outside `ezsdr-kernel/src/time/` | no unmarked `x.ticks_in(x.domain())` | TM-6, T3 |
| `tm_07_duration_add_checks_domain` | `t_A + d_B`, then `t_A + d_A` | error, then success | TM-7 |
| `tm_08_tick_add_overflow_is_error` | `i64::MAX` plus one tick | `Overflow` | TM-8 |
| `tm_09_duration_nominal_rescale` | 1 000 samples at 20 Msps into ns; one tick at 3 Hz into ns | 50 000 exactly; inexact with remainder 1/3 | TM-9 |
| `tm_05_unrelated_roots_need_relation` | a conversion between a device root and `utc` | `Unrelated` | TM-5 |
| `tm_14_relation_converts_with_uncertainty` | the example of §6 | nominal offset + 1 000 001 000 ns, uncertainty 61 ns | TM-14 |
| `tm_14_relation_outside_validity` | `t` beyond `valid.to` | `OutsideValidity` | TM-14 |
| `tm_14_new_refuses_each_malformed_field_by_name` | a well-formed relation with one field broken at a time: each bound or value in the wrong domain, a negative `uncertainty` or `drift_uncertainty`, a NaN or infinite `drift` or `drift_uncertainty`, `valid.to` before `valid.from`; then zero bounds, `-0.0`, a one-instant window and no `valid.to` | `Malformed` naming the field and the cause in each case; the boundaries are accepted | TM-14 |
| `tm_14_deserialising_goes_through_new` | a serialised relation, then the same document with each JSON-expressible break of the previous test | it round-trips; each break is refused, the error naming the field and the cause | TM-14, TM-19 |
| `tm_15_budget_deadline_from_arrival` | a 500 µs budget with an arrival in `host.monotonic`, then in a device root | an absolute deadline, then `DomainMismatch` | TM-15 |
| `tm_15_budget_rejects_non_host_domain` | a budget in a SampleClock | error at construction | TM-15 |
| `tm_15_budget_must_be_positive` | a `host.monotonic` budget of 0, −1 and `i64::MIN` ticks, built and deserialised; then 1 tick | `Malformed { duration, "is not positive" }` each way; 1 tick is accepted | TM-15 |
| `tm_11_reserved_domains_present` | a fresh registry | `utc` and `host.monotonic` registered at 1 GHz; `utc` `Root` with epoch `Utc1970` (host.monotonic's kind and epoch unasserted) | TM-11 |
| `tm_11_registry_allocates_monotonic_unique` | three allocations | strictly increasing local ids, node `LOCAL` | TM-11 |
| `tm_12_register_refuses_an_ended_domain` | a derived domain handed to `register` with `ended_at` set; then the same domain with it unset | `Stopped`, and the registry does not learn the id; then registered | TM-11, TM-12 |
| `tm_13c_sample_clock_new_id_on_rate_change` | declare and register A, then change the rate | A's `ended_at` set, B's id differs, records in order with origins | TM-13c |
| `tm_13e_tx_origin_fixed_at_arm` | a transmit stream declared at prepare, then registered at the arm anchor, with a burst target in root ticks | the origin is the arm anchor and the target converts onto the sample grid as `Inexact` | TM-13e, SC-23a |
| `tm_16b_engine_governs_a_drifting_virtual_device` | a Simulation Authority declaring two roots, the second drifting | `now` and `schedule` succeed on the second root; the same schedule fires in the same order on a fresh Authority (the Engine's order from one seed by `mr_30_two_layout_mocks_one_seed_identical_output` and `v58_03_same_seed_same_manifest_projection`) | TM-16a, TM-16b |
| `tm_16a1_host_monotonic_driven_only_in_simulation` | a Simulation Authority and a RealtimeEmulation one, each advanced | the first moves `host.monotonic` itself; the second tracks the real clock | TM-16a1 |
| `tm_16c_a_derived_instant_between_root_ticks_is_refused` | a domain with two ticks per root tick; `schedule`, `wait_until` and `advance_to` at its tick 3, then `schedule` at tick 4 | `Inexact` three times; tick 4 is scheduled | TM-16c |
| `tm_16d_wait_until_non_governed` | `wait_until` on a root no Authority declared | `NotGoverned` | TM-16d |
| `tm_03_root_tick_rate_capped` | a `Root` at 2^40 / (2^40 − 1) | `LimitExceeded` | TM-3 |
| `tm_13b_first_block_is_tick_zero` | a stream whose origin is its first sample's root tick; then a lookup for an unregistered domain | the first sample's instant converts to domain tick 0 (a published first block's `ticks` is 0 by `mr_39_each_receive_stream_declares_and_runs_its_own_clock`); the unregistered domain has no conversion | TM-13b, TM-12 |
| `tm_16_authority_order_and_now` | schedule at 30, 10, 10 (with a distinct marker each), then `advance_to(30)` | fired in order 10, 10, 30 with the two at 10 in insertion order; `now()` inside each equals its fire time | TM-16c, TM-17a |
| `tm_17a_every_waiter_wakes` | eight threads that park on the Authority's condvar at 50, each counted under its state mutex so the count is visible only once it is registered there, then one `advance_to(50)` | every waiter returns | TM-17a |
| `tm_17b_the_default_cap_is_one_thousand` | a callback that reschedules itself at its own fire time, no `with_callback_cap` | `DEFAULT_CALLBACK_CAP` is 1 000, and 1 000 callbacks fire before `LimitExceeded` | TM-17b |
| `tm_17_authority_nested_schedule` | a callback at 10 schedules one at 20, then `advance_to(30)` | 20 fires in the same advance, after 10 and before 30 | TM-17a |
| `tm_17_authority_cancel_and_in_past` | cancel a pending callback; schedule before now; advance backwards | true then false; `InPast`; `InPast` | TM-16c, TM-17a |
| `tm_16_authority_now_in_derived_floors` | root now 1 000 000 007, SampleClock ratio 10 origin 3 | 100 000 000 | TM-16c |
| `tm_16_authority_wait_until_wakes` | a thread calls `wait_until(50)`, the main thread advances to 20 then 50 | the call returns `Ok` (that it blocks until the advance, and wakes every waiter, by `tm_17a_every_waiter_wakes`) | TM-16c |
| `tm_16a_host_monotonic_always_governed` | `now(host.monotonic)` on a device-root authority and on a virtual-root one | both succeed | TM-16a |
| `tm_16b_ungoverned_root_is_not_answered` | `now` on a root that no Authority declared | `NotGoverned`; conversion through its relation still succeeds | TM-16b, TM-16b1 |
| `tm_17b_advance_to_zero_delay_cap` | a callback that reschedules itself at its own fire time | `LimitExceeded` after the cap, not a hang | TM-17b |
| `tm_21_duration_cmp_same_domain` | 1 000 against 2 000 ticks in one SampleClock | ordered | TM-21 |
| `tm_21_duration_cmp_across_domains_is_exact` | 1 ms in `host.monotonic` against 30 000 ticks at 20 Msps | the host value is the smaller (a rescale that rounds a fractional tick up is caught by `tm_21_duration_cmp_survives_awkward_rates`; none named for a rescale that floors) | TM-21 |
| `tm_21_duration_cmp_survives_awkward_rates` | 1 ms against one tick at 3 Hz, and against one tick at 30.72 Msps | correct both ways, although neither rate divides the other; a rescale-and-round implementation reports the 3 Hz case 333 times too strict and fails this test | TM-21 |
| `tm_21_duration_cmp_overflow_is_error` | cross-multiplication near `i64::MAX` with 2^31 rate terms | `Overflow`, no panic | TM-21, TM-8 |
| `tm_14_uncertainty_grows_with_elapsed_time` | `drift_uncertainty` 1e-8 with `delta_t` of 600 s | about 6 µs, not 51 ns | TM-14 |
| `tm_14_zero_drift_uncertainty_is_constant` | `drift_uncertainty` 0 | the stored bound plus rounding only | TM-14 |
| `tm_12_domains_lists_every_registered_domain` | a fresh registry, then a root and a derived domain | `domains()` lists `utc` and `host.monotonic`, then all four, in id order | TM-12, KA-2 |
| `tm_13a_declared_clocks_are_listed_before_registration` | two declared SampleClocks, one registered | both declarations are listed; only the registered one has a record | TM-13a, KA-2 |
| `tm_13d_a_provider_clock_record_serializes_as_before` | a stream-owned record, serialised | the JSON keys and shape are the pre-owner ones | TM-13d |
| `tm_13d_an_estimated_clock_is_recorded_with_its_bounds` | five clocks: estimated stream with a bound, estimated stream with `{}`, plain stream, estimated port with both bounds, plain port | the estimates are recorded, written in JSON only when present, and round-trip; `sample_clock_record` finds each record by id; `end` keeps the estimate; a second registration is refused | TM-13d |
| `tm_13d_an_estimate_s_shape_is_closed` | stream and port record JSON with `estimate` replaced by valid and malformed documents, the string path with duplicates and 2^64, direct `ClockEstimate` decoding, and the committed schema | bounds and `{}` round-trip; `null` is absent; arrays, unknown keys, negatives, fractions, strings and non-objects are refused by both decoder and schema, which agree, and a literal 2^64 by the decoder alone (the schema's `format` is an annotation, `minimum` is checked); the schema is a closed object of two optional nullable uint64 bounds | TM-13d |
| `tm_13d_a_record_is_read_only_from_an_object` | a stream and a port record as 7- and 8-element JSON arrays in field order | refused by the decoder, as the schema refuses them | TM-13d |
| `tm_13d_the_written_drift_bound_holds_for_a_slow_and_a_fast_crystal` (`untimed.rs`) | the fake's bound `uncertainty_ticks + ⌈d·ppb/10^9⌉` against a crystal 5 % slow and one 5 % fast, `d` the distance on the clock | the true instant of every sample lies within the bound | TM-13d |
| `tm_13f_a_port_clock_copies_its_input_estimate` (`stream_clock.rs`) | a gate and a decimator following a scripted source through clocks with a bound, `{}` and no estimate | each output port record copies its input clock's `estimate`, with the input's origin | TM-13f |
| `tm_13b_an_estimated_block_is_published_only_once_its_end_has_come` (`untimed.rs`) | a device-paced Run of a fake Provider whose receive clock is placed by estimate: a crystal 5 % fast, one at a fractional ratio, one 5 % slow | no block is published before `now` reaches its end on the root (an inexact end rounded up); a Provider that holds more than its cap ends its clock where its last block ended, discards what it holds and registers a new clock, whose first block is `GAP_BEFORE｜RESTARTED` with no `lost`; the slow one holds nothing and marks nothing | TM-13b, TM-13d |
| `tm_13a_a_record_names_exactly_one_owner` | stream and port records; nine documents (valid, both owners, neither, null owner, unknown keys) through the decoder and the published schema | exactly one owner key is accepted by both; the schema is an `anyOf` of two closed objects; a decode error names no private type | TM-13a, TM-13d |
| `tm_13a_the_published_schemas_name_no_private_wire_type` | the committed `sample_clock_record`, `manifest` and `reply_frame` schemas | no `title`, `$defs` or `definitions` name contains `Wire` | TM-13a |
| `tm_13a_a_port_clock_hangs_off_a_root_like_any_other` | `declare_port_clock` off a derived domain, with an over-limit rate, then interleaved with stream declarations | `NotARoot`, `LimitExceeded`, no handle recorded; ids strictly increase across both kinds; the handle names its port; all are listed | TM-13a, TM-12 |
| `tm_13c_a_port_clock_is_ended_like_a_stream_clock` | a registered port clock, ended once, then again, then ended on another domain | `ended_at` is set once and survives the wire form; a second end is `Stopped`; a mismatched domain is refused | TM-13c |
| `tm_17_next_due_reports_without_advancing` | pending callbacks at different instants | earliest pending instant is returned and `now` is unchanged | TM-17a, KA-17 |

## 9. Vision coverage

| Vision | This spec |
|---|---|
| §15 representation: ticks, SampleClock, exact versus ClockRelation, rate change, epoch | §3, §4, TM-1…TM-5, TM-10, TM-13a…d, TM-13f, TM-18 |
| §15 Time Authority | §4 trait, TM-16a…d, TM-17a, TM-17b |
| §19 two kinds of deadline | TM-15, decision T5 |
| §24 ClockRelation | §4, TM-14, decision T6 |
| §27 a sample-rate change is cold and starts a new SampleClock | TM-13c |
| §49 node-qualified `ClockDomainId` | TM-11 |
| §50 epoch ↔ UTC relation in the Manifest | TM-18 and the record shapes; the envelope is spec 04 |
| §58 #2, #3 | the interface only (TM-16a…d, TM-17a, TM-17b); the tests themselves are Phase 2 |
| §61 capture at a TimePoint or a sample index | TM-10 |

## 10. Vision issues found

1. **§19 versus §15 on a budget's domain.** §19 gives `RelativeBudget { duration }` while §15 says a `Duration` is "in a named domain", but a static `ComponentDescriptor` cannot name a domain created at `prepare`. Resolved by reserving `host.monotonic` (TM-11, TM-15).
2. **§15's "no other path" versus §19's admission arithmetic.** The admission comparison of a block period with a budget is withdrawn. TM-9 stays: `Duration`s rescale nominally, while `TimePoint`s keep the no-other-path rule.
3. **§15 omits a SampleClock's origin.** It says a SampleClock is "derived from its device clock by an exact rational", but a `stream_now` start lands on an arbitrary root tick, so a ratio alone cannot represent block times exactly. Resolved by `origin` (decision T2), demonstrated by the disjoint-grid row in §6.
4. **Audit §13 writes one `Deadline{Relative | Absolute}` type** where Vision §19 says two distinct types. This spec follows §19; the audit tree is shorthand.
5. **Audit Finding 2's justification is wrong in mechanism.** "f64 rounds at 10^12 samples" attributes the failure to magnitude; the real failure is that grid membership is undecidable in floating point, first breaking at n = 105. The conclusion, integer ticks, stands.
6. **§15's "functional simulation may run faster than wall clock"** is a property of the Engine, not of these types, and is untestable here. Deferred to Phase 2 (§58 #2).
7. **§15 names the Time Authority in the singular but never scopes it.** "Something must be the authority on 'now' and on 'wait until'" leaves open whether that is per Run, per device or per clock domain. A Run with a USRP and a HackRF has two timekeepers, and a Simulation Run needs the Engine to answer for `host.monotonic` as well as for virtual device time. TM-16a and TM-16b scope it: one Authority per Run, governing its primary root, that root's derived domains and `host.monotonic`, with every other root reached by measurement. Without the `host.monotonic` clause a `RelativeBudget` could not be evaluated in simulation at all, so Vision §29's `COMPONENT_DEADLINE_MISS` could never fire there.

## 11. Deferred

The wall-clock pacing of RealtimeEmulation. SoapySDR boundary conversions (TM-20). Approximating a float by a `Rational`. Relation composition. Identifiers with `node ≠ LOCAL` (Vision §49).

## Changes

| date | rules | change | record |
|---|---|---|---|
| 2026-09-23 | TM-1…TM-21 | accepted at Gate A (Phase 1 Step 5) | [plan/phase1/00-overview.md](../plan/phase1/00-overview.md) §12 |
| 2026-09-25 | TM-12, TM-13a, TM-13e, TM-17a, TM-18 | KA-2: a Provider declares its SampleClocks through `PrepareContext.clocks`, and the registry lists its registered domains and every declaration; KA-10: a transmit stream re-created by a `cold` update takes a new origin; KA-16: a Simulation Run records no relation to `utc`; KA-17: `ManualTimeAuthority::next_due` | [spec 06](06-kernel-coordinator.md) §2, [plan/phase2/00-overview.md](../plan/phase2/00-overview.md) |
| 2026-10-01 | TM-13b, TM-13e, TM-16c, TM-18 | KG-9: a `WallPaced` or `Device` Authority's `schedule` refuses only an instant before the last one `next_wakeup` fired, and its callbacks observe `now()` at or after their instant; KG-11: in HardwareInLoop and Hardware the Authority returns its root's relations to `host.monotonic` and `utc`, the `utc` one excluding the host clock's own error; KG-14: a receive origin kept at T0 when a device misses its start, and a transmit origin on its root's lattice | [spec 19](../plan/phase7/19-amendments.md), [Review J](../plan/phase7/reviews/review-j.md), [Review K](../plan/phase7/reviews/review-k.md) |
| 2026-10-03 | TM-11 | `allocate_id` returns a `Result`: exhaustion is `LimitExceeded` without changing the allocator, local id `u32::MAX` is the reserved sentinel and cannot be registered, and a failed SampleClock declaration records no handle | [#14](https://github.com/k3komatsu/Ez-SDRv4/issues/14), commit `b0c8ce8` |
| 2026-10-07 | TM-13c | a `cold` change starts a new SampleClock only for a running stream | [spec 22](../plan/maintenance/22-timing-simplification.md) |
| 2026-10-10 | TM-13b | only the generic rule stays: the origin is the root tick the first sample was scheduled for; a device's missed start moves to RM-25, its first-block gap to SC-13 | [audit item 6](../plan/maintenance/24-prefreeze-audit.md), owner decision 2026-10-09 |
| 2026-10-08 | TM-3 | `EpochRef` gains `Pps { set_by }`: tick zero is a PPS edge; `Arbitrary` keeps its meaning (invariant 39) | owner decision, 2026-10-08 |
| 2026-10-09 | TM-3 | `Pps` also means the root is locked to the PPS's reference, so every whole second of it is a PPS edge; a root a PPS set with an unlocked clock is `Arbitrary` (UR-7) | owner decision, 2026-10-09 |
| 2026-10-10 | TM-11, TM-14, TM-15, T3, §4 | the invariants live in the types: `TimePoint`, `Duration` and `ClockRelation` have private fields; `ClockRelation::new` (and its deserialiser) checks TM-14's shape and names the field (`Malformed`), so `convert` no longer checks it; a `RelativeBudget` is positive; `register` refuses an ended domain; `ticks_in` is the only read of the integer, with the expected domain named | [spec 26](../plan/maintenance/26-invariants-in-types.md) §2, audit item 1 |
| 2026-10-13 | TM-16c | "ascending time" and "the last instant `next_wakeup` fired" are per root timeline — a root with the domains derived from it, and `host.monotonic` — and a root's and a `host.monotonic` instant due in one check fire root first | [plan 30](../plan/maintenance/30-fakedevice-manual-time.md) §4.6, #60 |
| 2026-10-13 | all; TM-13e, TM-18, §8, §11 | rewritten to spec 22's DA-1 format: rationale, history, phase labels, review ids and finding ids leave the rules, and each rule ends in its test line (the full text as it last stood is at commit `4a88047`); TM-18 and the doc of `ClocksSection.relations`: v4.0's `clocks.relations` holds the Run's Authority's relations only, and a Provider with its own timekeeper writes its relation in its own section (RS-39), the sentence on a second device's root deleted; TM-13e's re-created transmit origin is the one its Vocabulary places, as UC-3 says since spec 22's KJ-1; #60's note on TM-16c becomes rule text; §11 drops the items later specs settled, and §8's heading its phase; by the orchestrator's rulings, §4's `TimeError` lists `NotARoot`, TM-15 cites TM-21 for comparing a budget with a block period, TM-18 says the Authority measures its relations and a Provider with its own timekeeper its own, §8's row for `tm_12_domains_lists_every_registered_domain` claims only what the test checks, and `ClockRelation`'s doc says a Simulation Run records no relation to `utc`; by the orchestrator's re-ruling of 2026-10-13, TM-13a fixes the allocation moment only for the first SampleClock of a stream that exists at `prepare`, a later one being allocated when its Provider declares it (RM-25), at a moment the Kernel does not fix, and TM-12, TM-13e and `SampleClockHandle`'s doc say the same; after Sol 6.1's review, TM-1's Test line names only its test and targets and TM-19 drops an editorial note; no change of behaviour | [plan 31](../plan/maintenance/31-item8-kernel-specs.md), [audit 28](../plan/maintenance/28-forward-audit.md) decision 1, orchestrator rulings and re-ruling (2026-10-13) on stage 8c, Sol 6.1's review |
| 2026-10-16 | TM-11, TM-12, TM-13e, TM-15, TM-16c, TM-16d, TM-17a, TM-17b; §8 rows `tm_03_registration_limits`, `tm_11_reserved_domains_present`, `tm_13e_tx_origin_fixed_at_arm`, `tm_16_authority_now_in_derived_floors` | Test lines and §8 rows state only what their tests assert (the Test-line sweep): two expected cells narrowed to the asserted fields; TM-12's citations dropped where the test asserts only TM-3 or TM-16c; TM-13e's MockRadio citation corrected from the receive side's test to its transmit counterpart; `none named` added for the admission budget-against-period comparison, the tie order, the step-driven prohibition, the plural "every waiter" and the default callback cap; no change of behaviour | Test-line sweep, 2026-10-16 |
| 2026-10-16 | TM-16c, TM-17a, TM-17b; §8 row `tm_16_authority_order_and_now` and the added rows `tm_17a_every_waiter_wakes` and `tm_17b_the_default_cap_is_one_thousand` | tests added for conditions the Test-line sweep found unpinned: the tie order by distinct markers in `tm_16_authority_order_and_now`, `tm_17a_every_waiter_wakes`, `tm_17b_the_default_cap_is_one_thousand`; fix round 1 moved `tm_17a_every_waiter_wakes` beside the Authority (`crates/ezsdr-kernel/src/time/authority.rs`), and fix round 2 has each of its eight callers call `wait_until` and announce its wait under the state mutex on a `cfg(test)`-only channel, which the test forms into a barrier before its one `advance_to`, so the advance cannot run until every caller has blocked; no change of behaviour | [plan 32](../plan/maintenance/32-test-line-sweep.md), triage A1 |
| 2026-10-25 | TM-2, TM-3, TM-4, TM-5, TM-7, TM-10, TM-12, TM-13b, TM-13e, TM-14, TM-16b, TM-16c, TM-21 | Test lines narrowed to what their tests assert, tests that pin a condition named, and conditions no test asserts listed under none named (second test-line sweep); no change of behaviour | [plan 32](../plan/maintenance/32-test-line-sweep.md) |
| 2026-11-04 | TM-13a, TM-13e | the test lines no longer cite the MockRadio tests of a `cold` clock change, which no radio key can make | [Phase 8 note 47](../plan/phase8/47-no-change-while-streaming.md) stage 2 |
| 2026-11-15 | TM-13a, TM-13b, TM-13c, TM-13e, TM-16a, TM-16c, TM-16d, TM-18 | Test lines narrowed to what their tests assert, tests that pin a condition named, and conditions no test asserts listed under none named (third test-line sweep); no change of behaviour | [plan 32](../plan/maintenance/32-test-line-sweep.md) |
| 2026-11-15 | TM-13e, TM-15, TM-16c, TM-18, TM-21 | rule text aligned with what the Kernel does (Kernel rule sweep); no change of behaviour | [plan 32](../plan/maintenance/32-test-line-sweep.md) |
| 2026-12-05 | TM-15, TM-21, §9 | the promise that admission compares an Island's budgets with its block period is withdrawn; a budget is not checked at admission | Phase 10 stage A (owner decision P10-4) |
| 2026-12-05 | TM-15 | the event of a miss is `PROCESSOR_DEADLINE_MISS`, whose `ProcessorDeadlineMissPayload` is in `host.monotonic` nanoseconds | Phase 10 stage B-1 ([design](../plan/phase10/01-design.md) §3.1 items 3, 18, 21) |
| 2026-12-05 | TM-15 | the native Executor checks a budget at run time in the device-paced classes (spec 14 NX-10); Simulation charges no processing time | Phase 10 stage B-2 ([design](../plan/phase10/01-design.md) §3.1 items 3, 18, 21) |
| 2026-12-05 | TM-16b | a pointer to MA-29: in the Simulation class `next_wakeup` returns a primary-root instant | Phase 10 stage C |
| 2026-12-07 | TM-12, TM-13a, TM-13d, §4 | a SampleClock has exactly one owner, a stream or a component's out port (`declare_port_clock`, `SampleClockOwner`); the record names `stream` or `port` and the JSON of a stream-owned record is unchanged | Phase 10 stage D2 ([plan](../plan/phase10/00-overview.md)) |
| 2026-12-07 | TM-13b, TM-13c, TM-13f | a component's output SampleClock: registered before its first block, ended and replaced at an input domain change and at stop, the new clock's first block reporting loss seen on the input (TM-13f) | Phase 10 stage D2 ([plan](../plan/phase10/00-overview.md)) |
| 2026-12-16 | TM-15 | the Executor's measured interval is each component's turn, its due `on_timer` calls and its `step` (spec 14 NX-10), and the Test line names `nx_10_a_slow_on_timer_is_a_miss_of_its_component` (pre-freeze rule sweep, specs 07–18); no change of behaviour | [plan 32](../plan/maintenance/32-test-line-sweep.md) |
| 2026-12-20 | §4, TM-13a, TM-13d, TM-13e, TM-13f | plan 37 stage K1: `SampleClockRecord.estimate` and `ClockEstimate` (TM-13d); an estimated clock is registered with `register_estimated_sample_clock` (TM-13a); TM-13d's bounds and producer obligation; the radio fact on transmit clocks moves to spec 07 RM-21 (TM-13e); a port clock copies its input's `estimate` (TM-13f) | [plan 37](../plan/maintenance/37-untimed-devices.md) |
| 2026-12-20 | TM-13b | plan 37 stage K2: a Provider that places a receive clock by estimate publishes a block only once the Authority's `now` has reached the block's end on the root, an inexact end rounded up (Producer obligation; no v4.0 Provider does) | [plan 37](../plan/maintenance/37-untimed-devices.md) |
| 2026-12-27 | TM-16c | a `ScheduleHandle` means something only to the Authority that returned it | pre-freeze review A24 |
| 2026-12-28 | TM-16a1, TM-18 | the class HardwareInLoop leaves (spec 05 MA-41) | owner 2026-12-27 |
| 2026-12-28 | TM-15 | the event of a miss is `COMPONENT_DEADLINE_MISS`, its payload `ComponentDeadlineMissPayload` | owner 2026-12-28 |
| 2026-12-29 | TM-12 | a clock ended between its domain and its record stayed running in the record | freeze review |
| 2027-01-01 | TM-13d | a clock's owner may annotate it: what holds for everything on the clock, such as a receiver's frequency, reaches a Sink with the clock (#173) | owner 2027-01-01 |
