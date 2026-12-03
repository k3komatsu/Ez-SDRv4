# 8b-5 — step-0 design (Opus draft) with the owner's decisions, verbatim except local paths

---- design-brief.md

# 8b-5 — MockRadio over several devices, and RM-28's timekeeper refusal lifted for MockRadio: step-0 design brief

You draft the step-0 design (AGENTS.md §9 step 0) for step 8b-5 of the Ez-SDR v4 repository, read-only. Checkout: `~/local_work/Ez-SDRv4` (main `7d84bd95`). Write nothing in any tree. Write the draft to `design.md`. If you build to check a fact, do it in a copy outside the repository with `CARGO_TARGET_DIR=~/.cache/cargo-target/Ez-SDRv4-review CARGO_INCREMENTAL=0`. Another lane is working in `~/local_work/Ez-SDRv4-n73`; do not touch it.

## Goal
8b-4 (landed 2026-12-03, `2df8d0c5`) lets one `ezsdr.radio.uhd` binding open N ≥ 2 X3xx devices as one `Bundle`:
- the layout elements name their timekeeper (`"<i>:<slot>:<board>:<frontend>"`);
- `ezsdr_radio::channels::from_selector_with(sel, timekeepers)` takes the count from the UHD Module;
- RM-39 requires one stream's channels to share one timekeeper (D-3);
- time is set at one PPS edge, and the epoch is `pps` per the 4a rule.

MockRadio still passes one timekeeper (`from_selector`) and so refuses timekeeper ≥ 1. 8b-5 is the step the decided plan left for MockRadio over several devices (`plan/phase8b/01-device-bundle.md` §9 "後の段", §7 row RM-28, §13 row 8b-5; `design/09-mock-radio.md` M1 at :271 and its Deferred line at :399). After 8b-5, an experimenter can bind MockRadio with the same multi-device layout and selector they would give the UHD Module, and run the same Spec. The Mock must enforce the hardware envelope (Vision §13, §34, §59; AGENTS.md §3: a Mock that accepts what an X310 pair would reject is a bug).

## Constraints already decided (do not relitigate)
- AGENTS.md §3, and the owner's 8b decisions in `plan/phase8b/01-device-bundle.md`:
  - D-1: an ordered list, behind a composite;
  - D-2: any device's loss is the radio's loss;
  - D-3: a stream never spans devices;
  - D-4: sources and followers;
  - D-5: per-device Manifest rows;
  - F1–F3;
  - §12: unsynchronised radios are separate Runs.
- 8b-4's records: `plan/phase8b/reviews/8b4-{brief,test-plan,dispositions}.md` and the owner's KL texts KL-49…51 in `KNOWN_LIMITATIONS.md`.
- Pre-release: breaking changes are allowed when better long term, with no version bumps (AGENTS.md §6). Proportionate: lean, and refuse or delete rather than build a framework.

## What the design must answer
1. **The user-facing contract.** What a MockRadio binding with N timekeepers lets a user do and not do. Cover:
   - layout, selector and profile keys (`master_clock_hz`, `image`, `links`, `link_gbps` per timekeeper; what MockRadio's existing keys such as `instances`, `arm_after`, `rx_test_pattern` and `block_len_jitter` mean per device);
   - the D-3 refusal on Mock (same text and rule id as the UHD path?);
   - the D-4 source lists. Does Mock take `clock_source`/`time_source` lists at all, and if so are the same follower refusals enforced?
   - the epoch (`pps` vs arbitrary) and `Session.next_pps`/`aligned`, set the same way as the UHD Module's rule;
   - what the Manifest records per device (D-5 rows: does Mock write a `device` section?);
   - what loss and fault injection look like per device (`FaultSchedule` targets; does a fault name a device?);
   - whether per-device throughput (RM-32) applies.
2. **At least two alternatives**, each with the reasons it is rejected. For example: (A) Mock models N devices inside one instance, with the parity rules shared with the UHD path; (B) Mock keeps one device and refuses N ≥ 2 explicitly with a pointer, as M1 does now; (C) something in between, such as a Mock that admits N timekeepers but models them as one clock. Include the cost to the differential and parity tests.
3. **The principles that decide cases**, such as "a rule both Providers call lives once, in `ezsdr-radio`" and "Mock never looser than the UHD Module's refusals at N ≥ 2".
4. **A check against the existing promises.** Read `design/07-radio-model.md` RM-27/28/32/39 and the *Changes* table; `design/09-mock-radio.md` MR-* and M1; `design/16-easy-api.md` EA-7/EA-16; `design/11-simulation-channel.md` (whether a channel model's nodes or couplings name devices); `design/18-uhd-radio.md` UR-2, UR-5, UR-7f; `KNOWN_LIMITATIONS.md` KL-16, KL-49…51. List every rule the step makes false.
5. **The rules implemented twice today** that 8b-5 should make one (MockRadio vs UHD Module: the source rule, the epoch rule, D-3, the per-device row shape), with `path:line`. Mark which are already shared in `ezsdr-radio`.
6. **Hardware evidence** (VERIFIED/INFERRED) for any envelope the Mock must now model per device: the inter-device sample offset (KL-50: distributor 0, chain −2…−10 ticks), the PPS-edge time setting, and per-device rates (the master clock must match, UR-2). Say what the Mock declares about inter-device alignment (Vision §25 coherence) and why.
7. **What the choice makes impossible later**, and what it leaves open (8c Replay, heterogeneous devices, `t<i>` nodes).
8. **A rough split** into sub-steps that each leave the tree green, the risky ones named per AGENTS.md §9 step 1, and the owner questions (user-visible only, one recommendation each).

Evidence for every claim is `path:line` (or a UHD v4.10.0.0 URL). Mark what you could not verify as INFERRED. Lead with one recommendation and the rejected alternatives, not a menu. Write in English or Japanese; keep `§N` and rule-id citations either way.

---- design.md

# 8b-5: MockRadio over several devices (step-0 design draft)

Draft by an Opus subagent, 2026-12-03, read-only on `~/local_work/Ez-SDRv4` main `7d84bd95`; for the orchestrator, then the owner, then Fable (AGENTS.md §9 step 0). Brief: `design-brief.md` in this directory. Evidence is `path:line` from the repository root; INFERRED marks what was not checked. No build was run.

## 0. Recommendation

**MockRadio gets one new `x3xx`-only selector key, `devices` (an integer 1…64, default 1). It passes that count to the shared layout parser, `ezsdr_radio::channels::from_selector_with(selector, devices)`, instead of `from_selector` (the call with one). Nothing else in the Mock learns about devices.**

Why this is enough. Every rule that depends on the device count already lives once, in `ezsdr-radio`, and already runs in the Mock's `coerce` through `Description`:
- RM-28: an element names a device below the count, and each shared list is absent or has one entry per device;
- RM-31: full duplex per (device, slot);
- RM-32: one link, the slowest device's;
- RM-39 (D-3): a stream lives on one device.

The Mock's call path is `crates/ezsdr-mock-radio/src/profile.rs:82-83` → `Description::coerce` → `violations`, `crates/ezsdr-radio/src/channels.rs:619-624`. So at N devices the Mock refuses what the UHD Module refuses, with the same reason text, and there is no second copy of any rule.

What the Mock models and does not model:
- **One clock.** The runtime stays one instance on one simulated root, so streams of different devices started at one `at` are exactly aligned.
- **One loss.** A `device_lost` fault ends the whole radio (D-2).
- **No hardware facts.** No source keys, no epoch rule, no `device` Manifest section, and no device field in faults.
- **No coherence claim.** The Mock declares no coherence across devices; the UHD Module declares none either (Vision §25).

The user-visible changes are four:
- the key;
- exact inter-device alignment in simulation (a KL-16 line);
- RM-32's one-link limit, now reachable on the Mock at N ≥ 2 (a KL-14 line);
- the RM-39/RM-31 refusals, now reachable on the Mock.

This is the brief's option (C): the Mock admits N devices and models them on one clock.

**Rejected** (reasons in §2):
- (A) per-device modelling in the Mock: source lists with the D-4 checks and the UR-7f epoch, a per-device offset, per-device faults and loss, and `device` rows;
- (B) keep refusing N ≥ 2, as M1 does now;
- (C′) infer N from the highest device an element names;
- (C″) infer N from the shared lists' length (design 33's reading);
- (C‴) accept `args` (and the source lists) on the Mock as labels;
- two Mock radios in one profile;
- a `pps` simulated root.

## 1. The user-facing contract

### Selector keys of a MockRadio `x3xx` binding with N devices

| Key | Meaning | Change |
|---|---|---|
| `devices` | integer `1..=64`, default 1; `x3xx` only (refused under `ideal`, like `master_clock_hz`). It is the number of X3xx devices the radio holds, numbered 0…N−1. 64 is the parser's per-direction element limit (`CHANNEL_LIMIT`, `crates/ezsdr-radio/src/channels.rs:16,183`). The bound is needed because the parser allocates one default per device (`channels.rs:158,160,170`). | **new** |
| `rx`, `tx` | each element is `"<device>:<slot>:<board>:<frontend>[#name]"`, with `<device>` below `devices`. The list position is the logical channel number, across devices (RM-27, RM-28 `design/07-radio-model.md:305`). This is the same parser and the same refusals as the UHD Module (`crates/ezsdr-radio-uhd/src/provider/mod.rs:253-255`). | now N devices |
| `master_clock_hz`, `image`, `links`, `link_gbps` | each is absent (every device takes the default) or has exactly `devices` entries; 200 MHz is the only master clock (`channels.rs:158`). For example, `link_gbps: [10]` with `devices: 2` is refused: "the layout's `link_gbps` has 1 entries; this binding has 2 timekeepers, one entry each". | was "list of one" (`design/09-mock-radio.md:39`) |
| `id` | the one instance (the whole radio), one resource (MR-7) | unchanged |
| `arm_after` | other *instances* this one arms after (SB-39). The devices of one Mock are one instance and arm together. | unchanged |
| `rx_test_pattern` | per stream (MR-13, `design/09-mock-radio.md:126`). `ramp`'s `re` is the stream's SampleClock tick, so streams of two devices started at one instant at one rate show equal `re`. | unchanged |
| `block_len_jitter` | per-stream generator (MR-12, `:124`); a stream is on one device | unchanged |
| `args`, `clock_source`, `time_source`, `block_len`, `reopen_on_unlock`, `record_rows_per_kind` | UHD-only keys (`provider/mod.rs:274`); the Mock refuses them as unsupported (`crates/ezsdr-mock-radio/src/lib.rs:383`) | unchanged |
| `instances` | removed on 2026-10-17 and refused as unknown (`crates/ezsdr-mock-radio/tests/mock_radio.rs:499-503`). Vision §8's `selector: { instances: 2 }` (`design/vision/02-spec-binding-and-compilation.md:95`) is an illustrative shape (AGENTS §2; SB-23 reads it as selector content); `devices` is its form. | unchanged (the brief lists it as a current key; it is not) |

### What a user can do
- Give the Mock the same layout as the UHD binding and run the same Spec: channels by number or by `#name`. Only the binding differs: `devices` here, `args` there. It differs at N = 1 today too, because each Module refuses the other's keys.
- Get D-3 on the Mock at Validate, with RM-39's text: `RM-39: rx stream s0 holds channel c0 of timekeeper 0 and channel c1 of timekeeper 1; a stream lives on one device`. This is the text the UHD fake test asserts (`crates/ezsdr-radio-uhd/tests/fake.rs:6884`) and the server's EA-7d test asserts (`crates/ezsdr-server/tests/protocol.rs:2507`).
- Receive and transmit on every device, and start streams of different devices at one `at` (`aligned(at)` works on any root, EA-16 `design/16-easy-api.md:118`).
- Couple channels of different devices of one Mock in `sim.channel`. Couplings name a fragment and a logical channel number, never a device (CH-1, `design/11-simulation-channel.md:48-59`; MR-31, `design/09-mock-radio.md:197`). So "device 0's TX into device 1's RX" is a loopback inside one fragment.
- Inject `rx_overflow` / `rx_sequence_error`. They hit the lowest-numbered running receive stream (MR-20/21, `:158-160`), whichever device holds it.
- Inject `device_lost`. The whole radio stops (MR-20) and the Run stops `Stopped { policy { DEVICE_LOST } }`, as on the UHD Module (D-2; KL-49).

### What a user cannot do
- Name sources or followers. D-4 is checked only where wiring exists: the UHD binding refuses a bad follower at `from_binding`, before any open (`crates/ezsdr-radio-uhd/src/provider/devices.rs:105-111`).
- Use `Session.next_pps`. It raises, as it does today in every simulation (EA-16; `test_ea_16_next_pps_is_refused_in_simulation`, `design/16-easy-api.md:249`).
- See an inter-device offset. The alignment is exact; KL-50's wiring offsets are not modelled.
- Lose one device and keep the others (D-2, as KL-49 says for USRPs).
- Aim a fault at one device, or read a `device` Manifest section.
- Get more than one link. RM-32 compares the sum of every device's streams with one link of the slowest device (`channels.rs:718-745`, `design/07-radio-model.md:340`). The UHD Module does the same, so both are stricter than separate links (INFERRED; 8b-4 test plan O6).

### Epoch
The Mock's root is the Simulation Engine's, `Arbitrary { set_by: "sim.run_start" }` (SE-9; `crates/ezsdr-sim-engine/src/lib.rs:136`, `crates/ezsdr-sim/src/lib.rs:20`), at every N. The UR-7f rule (`design/18-uhd-radio.md:256`) is not applied: the Mock has no sources and no edge.

### Manifest (D-5)
- The BindingProfile body is recorded (RS-45, `design/04-run-and-session.md:317`), so each channel's device can be read from its layout element.
- MR-27's seven sections are unchanged (`design/09-mock-radio.md:180`).
- There is no `device` section. UR-30's fields (`design/18-uhd-radio.md:488`) are hardware facts the Mock does not have: `args`, `describe()`, `serial`, `subdev_spec`, `sources`, `rates_checked` and `time_check`.

### Faults
SE-3/SE-4 entries target a fragment (`design/08-simulation.md:23-24`; `crates/ezsdr-sim/src/lib.rs:31-50`). Nothing changes there. The loss message stays `"MR-20: device lost"` (`crates/ezsdr-mock-radio/src/lib.rs:42`). On the UHD Module, the message and the `timing { device_lost }` row name the device (`crates/ezsdr-radio-uhd/src/provider/core.rs:1105`). The Run-level outcome is the same on both.

## 2. Alternatives and why they are rejected

**(A) A per-device Mock.** Per-device `clock_source` / `time_source` with the D-4 follower checks and the UR-7f epoch; a per-device sample offset (configured, or random as M12 does for the LO phase); `FaultEntry.device`; a `device` section.
- *Rejected:*
  - **The offset would be invented.** F1 says the offset is the wiring's property, measured and never assumed (`plan/phase8b/01-device-bundle.md` §3.7). The Mock has no wiring. On the distributor wiring KL-50 recommends, the bench measured 0 ticks in 10 of 10 opens (`bench/2026-12-02-8b0/README.md:9`), which is the Mock's behaviour. M12's random phase is different: it models a per-retune behaviour seen on every bench. The chain offset comes from a wiring choice that KL-50 tells users to avoid.
  - **Sources protect wiring the Mock lacks.** The D-4 refusals stay on the UHD binding (`devices.rs:105-111`). A `pps` epoch in simulation contradicts SE-9 and the owner's 2026-10-08 decision that `next_pps` raises in simulation (`design/16-easy-api.md:273`).
  - **Per-device loss contradicts D-2.** Any loss is the radio's, so the radio-level fault already shows the Run-level outcome (KC-30).
  - **It builds a framework.** It needs a `sim` Vocabulary change (SE-3), a Mock section schema, and `devices()` / `epoch()` moved from the UHD crate into `ezsdr-radio` for one caller.
- *Test cost:* parity would need source-aware rigs on both sides, an offset oracle with no measurement behind it, and a regenerated fault schema: several hundred lines (INFERRED). It would also create three rules implemented twice (§5).

**(B) Keep refusing N ≥ 2 (M1, `design/09-mock-radio.md:271`).**
- *Rejected:*
  - The same Spec could not be simulated at N ≥ 2 (Vision §12, §59).
  - The D-3 refusal the plan requires on the Mock would be unreachable: `plan/phase8b/01-device-bundle.md:243` (§7, RM-28 row); D-3 "MockRadio follows the same rule" (`plan/phase8b/01-device-bundle-decisions.md:9`); Fable §4.
  - The plan already scheduled the step (`plan/phase8b/01-device-bundle.md:341,447`).
- *Test cost:* nothing now. But no N ≥ 2 differential or parity check is possible, and the UHD side at N ≥ 2 stays pinned only by `fake.rs` (6797–6902).

**(C′) N = 1 + the highest device an element names.**
- *Rejected:*
  - RM-28's "names timekeeper k; this binding has n device(s)" (`channels.rs:282-306`) becomes unreachable on the Mock. A typo `2:A:ubx:0` would silently add devices, and their default `link_gbps` (1 for `hg`) would lower RM-32's limit.
  - A reference-only device, which the UHD Module admits (`fake.rs:6902`), cannot be written.
  - It still needs a bound.

**(C″) N = the shared lists' length.** This is design 33's reading: "MockRadio の `instances` はなくなる（timekeeper の数が代わる）" (`plan/phase8/33-channels-and-streams.md:127`).
- *Rejected:* since 8b-4a the lists are optional; when absent, each device takes the default (RM-28). With every list absent, N would silently be 1. It would also make four value lists double as a count that must agree.

**(C‴) Accept `args` (and the source lists) on the Mock, so that a UHD selector can be copied unchanged.**
- *Rejected:*
  - The strings would be unchecked labels: present, but not modelled.
  - Today MR-2 refuses such keys, and it should keep doing so (principle P4).
  - Vision §59 asks the Spec to stay the same, not the binding. The bindings already differ at N = 1 (`provider/mod.rs:274` against `lib.rs:383`).

**Two Mock radios in one profile.** This works today, but it is not the same Spec:
- two instances are two resources, numbered separately, while the UHD side is one radio (EA-7: one UHD binding per Run);
- the cross-device D-3 refusal has nothing to refuse.

**A `pps` simulated root.**
- *Rejected:*
  - It changes SE-9.
  - It is a false claim: a simulation has no PPS.
  - It would be looser than the UHD Module, whose epoch is `arbitrary` for some source pairs (UR-7f).

## 3. Principles that decide cases

- **P1** A rule both Providers apply lives once, in `ezsdr-radio`; a Provider supplies only the count ("一つの規則は一か所", `plan/phase8b/01-device-bundle.md` §6).
- **P2** For the same Spec at N devices, the Mock is never looser than the UHD Module. It makes every Spec refusal the UHD Module makes, with the same reason. Stricter is allowed and is listed in KNOWN_LIMITATIONS.
- **P3** The Mock models and declares only what was measured or decided: no invented per-device value (F1; "確かめたことだけを約束する", §6).
- **P4** A binding key the Mock cannot model is refused, not ignored.
- **P5** Everything per device is decided at admission (`validate` / `coerce`), where the code is shared. The Mock's run loop never learns devices. This holds because a channel's stream cannot change during a Run: `radio.{rx,tx}.c<n>.stream` has no update class (`design/07-radio-model.md:302`).

## 4. Check against the existing promises

| Promise | After 8b-5 | Change |
|---|---|---|
| RM-27 (logical channel numbers) | holds; numbers run across devices in layout order | none |
| **RM-28** (`design/07-radio-model.md:305`) | **false**: "the UHD Module gives its device count and MockRadio, through `from_selector`, one" | MockRadio gives its `devices` (MR-2) |
| RM-31 (`:337`) | holds, per (device, slot); now reachable across devices on the Mock | none |
| RM-32 (`:340`) | holds, one link of the slowest device; reachable on the Mock at N ≥ 2 | KL-14 line (Q5) |
| RM-39 (`:383`) | holds; the Mock refuses through `violations` | Test line gains the Mock's test |
| RM *Changes* table | history unchanged | one new row at landing |
| **MR-2** (`design/09-mock-radio.md:30-39`) | **false**: no `devices`; shared lists are "list of one"; "every refusal `from_selector` … makes" | the `devices` row; "absent or one entry per device"; `from_selector_with(selector, devices)` |
| MR-7, MR-12, MR-13, MR-20, MR-21, MR-22, MR-27, MR-31 | hold (the runtime is device-blind; coupling channels are logical) | none |
| **M1** (`design/09-mock-radio.md:271`) | **false**: "A multi-device Mock is 8b's" | one instance holds N devices on one clock; still one resource per instance |
| **spec 09 §8 Deferred** (`:399`) | **false** for "a Mock that emulates several devices … several timekeepers" | keep deferred: a per-device offset and per-device loss |
| **SB-23** (`design/03-spec-and-binding.md:269`) | **false**: "no accepted rule pins a Mock selector key here" | MR-2 pins `devices` |
| UR-2, UR-5, UR-7f (`design/18-uhd-radio.md:71,161,256`) | hold (UHD only) | the UR-5 table row (`:170`) "of which `from_selector` is the call with one" is still literally true; optional edit: "MockRadio passes its `devices`" |
| EA-7 (`design/16-easy-api.md:43`) | holds (catalogue unchanged; the Mock path is `crates/ezsdr-server/src/catalogue.rs:157-160`; `channel_tables` is count-free, `:100-122`) | none |
| EA-7d (`:50`) | holds, but is placed among the UHD rules | widen to "one radio binding", with the Mock's test (orchestrator's call) |
| EA-16 | holds (`next_pps` raises in simulation; `aligned` works) | none |
| spec 11 CH-1, CH-4 | holds: couplings name fragments and logical channels, never devices | none |
| SE-3, SE-4, SE-9 | hold | none |
| Vision §25, §12 | hold; §8's `{ instances: 2 }` is illustrative | none |
| **KL-16** (`KNOWN_LIMITATIONS.md:263`) | incomplete: no inter-device line | add exact alignment (Q3, owner's text) |
| KL-50 (`:67`) | holds (USRP) | optional pointer: "MockRadio models no offset (KL-16)" |
| KL-49, KL-51 | hold (hardware) | none |
| **KL-14** (`:231-236`) | incomplete at N ≥ 2 (8b-4's O6 line was planned, `plan/phase8b/reviews/8b4-test-plan.md:409,416`, but is not among 8b-4's KL decisions, `8b4-dispositions.md:200-208`) | add one sentence (Q5) |
| code comment `channels.rs:149` "MockRadio's call" | false | edit; the wrapper stays while `measurement.rs:681,701` and the `ezsdr-radio` tests call it (implementer checks for leftovers) |
| test `mock_radio.rs:449-452` (device 1 refused) | still true: the default is 1 | comment only |

## 5. Rules implemented twice today

| Rule | UHD Module | MockRadio | Shared in `ezsdr-radio` | After 8b-5 |
|---|---|---|---|---|
| RM-28 parser (count, lists, elements) | `provider/mod.rs:253-255` passes N | `lib.rs:415` passes 1 | **yes**, `channels.rs:156-200`, `:282-306` | the Mock passes `devices` |
| RM-31, RM-32, RM-39 (D-3) | through `Description` | through `Description` (`profile.rs:82-83`) | **yes**, `violations` `channels.rs:619-624`, RM-39 `:697-716`, RM-32 `:718-745` | unchanged; reachable on the Mock |
| D-3 runtime backstop | `crates/ezsdr-radio-uhd/src/bundle.rs:259` ("UR-2: … spans devices") on the device path, unreachable after admission | none (no device path) | no, deliberately | unchanged |
| D-4 source and follower rule | `devices.rs:99-114` (follower `:105-111`) | none (no source keys) | no | unchanged: wiring rule, UHD only |
| Epoch rule (UR-7f) | `crates/ezsdr-radio-uhd/src/authority.rs:337,345,352`, plus the hardware tests' independent oracle `crates/ezsdr-radio-uhd/tests/common/set_time.rs:124` | the SimEngine's root (`ezsdr-sim-engine/src/lib.rs:136`) | no | unchanged |
| D-5 `device` rows | UR-30 (`design/18-uhd-radio.md:488`) | none | no | unchanged |
| Device in messages | `at_device` `devices.rs:117-119`; `device_lost(Option<usize>)` `core.rs:1105` | none | no | unchanged |

Nothing is implemented twice today, and 8b-5 adds no copy. Option (A) would have added three: sources, epoch and rows.

## 6. Hardware evidence and what the Mock declares

- **Inter-device offset.** VERIFIED on two X300s with UHD 4.10:
  - an OctoClock-G distributor gave 0 ticks in 10 of 10 opens;
  - a daisy chain gave −2 ticks in 8, +3 in 1 and −10 in 1 (`bench/2026-12-02-8b0/README.md:9-10`; KL-50).

  Beyond these two topologies it is INFERRED (KL-50 Status). The Mock gives 0 ticks, the distributor case. It does not model the chain. This is a gap in fidelity, not a looser admission, and it goes into KL-16 (Q3).

  A user who wants to rehearse an offset can put `delay_ns` on the couplings into one device's channels (CH-4, `design/11-simulation-channel.md:69-79`, in 1 ns root ticks). INFERRED as a stand-in: it delays only the coupled signal, not the device's time base, and how a sub-sample delay changes the samples was not checked.
- **Time set at one PPS edge.** VERIFIED: 10 PASS with the distributor and 10 PASS with the chain, all on the first attempt with `time_delta_ticks` 0 (`bench/2026-12-02-8b3/README.md:7-8`). The Mock has no time setting: there is one simulated root, so the devices share every second by construction.
- **Rates.**
  - The parser accepts only 200 MHz per device (`channels.rs:158`; UR-5 table, `design/18-uhd-radio.md:171`).
  - The UHD `Bundle` refuses devices whose master clocks differ (`:109`).
  - Each stream takes its rate from the shared rate grid, on both Providers (VERIFIED in code).
  - Different rates on different devices are untried on hardware (KL-6 lists the untried N ≥ 2 configurations).
- **Coherence (Vision §25).**
  - The rule: aligned multi-channel samples come only from one stream of one Provider instance, and independently started streams form a DeviceGroup whatever the wiring (`design/vision/05-coherence-calibration-and-runtime-semantics.md:15-16,20,36`).
  - The Radio Model declares no direction-wide coherence key (RM-9, `design/07-radio-model.md:99`), and RM-29 builds no timekeeper node.
  - MR-27's `coherence` is per segment, which is one stream and so one device.

  **So the Mock declares nothing across devices, as the UHD Module declares nothing.** Nothing has been measured that could be declared: KL-50 has no bound, and the check at connect is not added now. A declaration on the Mock alone would claim what the hardware cannot back (P2, P3). If a cross-device declaration comes after S6, it goes into the shared `Description`, for both Providers at once (`plan/phase8b/01-device-bundle.md:8`, §9).

## 7. What the choice closes, and what it leaves open

**Closed:** nothing hard to reverse. The key is additive, with no version bump before the freeze. The one commitment is that a Mock binding is not a UHD binding: it has `devices`, not `args`. That is already so at N = 1.

**Open:**
- **A per-device offset model** (a per-device value on the Mock, or a channel impairment), after S6 and a declared bound. The count key does not block it.
- **Per-device loss as a non-fatal event** (the door D-2 leaves). It needs a device in `FaultEntry` (SE-3) and an event, on both Providers.
- **8c Replay.** A stream is on one device (D-3), so the Mock's per-stream repeat limits (RFNoC Replay's, KL-16) are already per device. The plan's caution that a Replay stop must stop the healthy devices too (§3.4) is a UHD runtime matter; on the Mock, a loss already stops everything (MR-20).
- **Heterogeneous devices.** The shared parser admits different boards on different devices (untried on hardware, KL-6). Different motherboards are another profile; `devices` would then become a per-device list, a breaking change allowed before the freeze.
- **`t<i>` nodes.** The shared `Description` (RM-29) would build them, for both Providers at once.
- **Per-device RM-32.** It goes in the shared `throughput`, for both Providers, after a bench check of two links (`plan/phase8b/01-device-bundle.md:243-244` RM-32 row; `plan/phase8b/reviews/8b4-brief.md:27`).

## 8. Sub-steps, risk and owner questions

### 8b-5a: the key, the parser call, the spec text and the Mock's tests
**Risky** (AGENTS §9 step 1): it moves the boundary between a fake and the hardware it stands for, so it needs a test plan and Sol's review of that plan. No hardware test computes its expectations from a rule this step changes.

| # | Sequence | Expected | Relies on |
|---|---|---|---|
| S1 | no `devices`; `rx: ["1:A:ubx:0"]` | refused: "names timekeeper 1; this binding has 1 device(s), numbered 0 to 0" (today's `mock_radio.rs:449-452`) | RM-28 |
| S2 | `devices: 2`; `rx: ["0:A:ubx:0", "1:A:ubx:0"]` | admitted; two receive channels, as the UHD Module describes them | RM-28 |
| S3 | `devices: 2`, `link_gbps: [10]` | refused: "…has 1 entries; this binding has 2 timekeepers, one entry each" | RM-28 |
| S4 | `devices` 0, 65, `"2"`, 2.0; `devices` under `ideal` | refused with MR-2's text | MR-2 |
| S5 | `devices: 2`; one receive stream holds c0 (device 0) and c1 (device 1) | Validate fails with RM-39's exact text; no stream starts | RM-39; UHD fake `fake.rs:6884` VERIFIED |
| S6 | two streams, one per device, same rate, one `at`, `ramp` | first blocks at one TimePoint; equal `re` at equal instants | one root; distributor 0/10 VERIFIED |
| S7 | TX on `0:A` in a stream; RX on `0:A` with `TX/RX` / RX on `1:A` with `TX/RX` | refused (RM-31) / admitted (another device's board) | RM-31 per (device, slot) |
| S8 | `devices: 2`, `link_gbps: [1, 1]`; 20 MS/s RX on each device | refused, RM-32 (160 MB/s against 100 MB/s); either stream alone is admitted | RM-32; hardware INFERRED (O6) |
| S9 | `device_lost` at f with streams on both devices | both stop at f; held bursts on both go to `rejected` with "MR-20: device lost"; `Stopped { policy { DEVICE_LOST } }` | D-2, MR-20 |
| S10 | `rx_overflow` at f, receive streams on both devices | only the lowest-numbered running receive stream gets the gap | MR-21 |
| S11 | channel mode: coupling `radio` tx c0 (device 0) → `radio` rx c1 (device 1) | device 1's receive carries device 0's transmission | CH-1, CH-4, MR-31 |

Spec text in rule format:
- RM-28; MR-2; M1; spec 09 §8; SB-23;
- optionally UR-5's table row (`:170`) and EA-7d;
- *Changes* rows;
- KL-16 and KL-14 (texts are the owner's).

Mutation rows:
- `from_selector_with(&binding.selector, devices)` changed to `…, 1)` must be killed by S2;
- the bound `1..=64` widened must be killed by S4;
- dropping `devices` from the allowed keys must be killed by S2.

### 8b-5b: the cross-Provider differential at N = 2 (tests only, not risky)
In `crates/ezsdr-acceptance/tests/x3xx.rs`, compare a Mock with `devices: 2` against `UhdRadio::from_binding(uhd_binding(+ args ["type=fake", "type=fake"]), Bundle::new([fake, fake]))`. This follows the existing pattern (`x3xx.rs:70-77`; `crates/ezsdr-radio-uhd/src/bundle.rs:76`). The two must agree on:
- equal capabilities and defaults;
- equal `coerce` outcomes for a stream within one device, for S5 and for S8;
- an equal RM-28 refusal for an element that names device 2.

Add a Mock twin of the server's EA-7d test (`protocol.rs:2497-2507`). About 100–150 lines (INFERRED).

No two-fake parity rig in `parity.rs`. Its UHD half would repeat `fake.rs:6834-6889`, and both Providers' admission at N devices is one shared `Description`.

Each sub-step leaves the tree green; the two could also land as one step.

### Owner questions (user-visible only; one recommendation each)
1. **How a Mock binding says it has N devices.** A new selector key `devices`: an integer 1…64, default 1, `x3xx` only. *Recommend: yes.* Rejected: inferring N from the layout or from the list lengths, and accepting `args`.
2. **Sources and epoch on the Mock.** At every N the Mock keeps refusing `args`, `clock_source` and `time_source`, so D-4 is checked only on the UHD binding. The simulated root stays `arbitrary`: `Session.next_pps` keeps raising in simulation, and `aligned(at)` works. *Recommend: yes (unchanged).*
3. **Alignment.** The devices of one Mock share one clock exactly. Streams of different devices started at one `at` are sample-aligned in simulation. The chain offsets (KL-50) are not modelled, and neither Provider declares coherence across devices. *Recommend: yes, with a KL-16 line.* Draft: "inter-device timing: the devices of one MockRadio share one clock exactly, so streams of different devices started at one instant are sample-aligned; on the USRP the offset is set by the wiring (0 ticks with a distributor, −10 to +3 with a daisy chain; KL-50)."
4. **Loss, faults and the Manifest.**
   - A `device_lost` fault ends the whole Mock radio (D-2), and no fault names a device.
   - The message stays "MR-20: device lost".
   - The Mock writes no `device` section; each channel's device is in the recorded profile.

   *Recommend: yes.*
5. **RM-32 at N ≥ 2.** Both Providers compare the sum over every device's channels with one link of the slowest device. That is stricter than separate links (INFERRED). 8b-4 planned a KL line (O6) that was not written. *Recommend: add one sentence to KL-14 now; per-device RM-32 stays a later step.* Draft: "With several devices (MockRadio `devices`, or several `args`), the limit is still one link's, the slowest device's, for the sum over every device's channels: two devices each on its own 1 GbE link are refused 2 × 20 MS/s (INFERRED: not tried on hardware). Workaround: `link_gbps` 10 on every device."

## 9. Not verified (INFERRED)
- The Mock's Validate failure in a Manifest contains the same RM-39 substring. The code path is verified (`profile.rs:82-83` → `Description::coerce` → `violations`); no Mock Run was made.
- `UhdRadio::from_binding` over `Bundle::new` of two `ClockMode::Manual` fakes needs no Authority. The one-device pattern needs none (`x3xx.rs:76-77`); the two-device case was not built.
- Whether `delay_ns` on couplings is a usable stand-in for a wiring offset.
- RM-32's strictness against hardware at N ≥ 2: two 1 GbE links, each carrying its own 20 MS/s, were never tried.
- The sizes of 8b-5a and 8b-5b (no build was run).
- Why 8b-4's O6 KL line was not written. `8b4-dispositions.md` records no decision on O6 (grep `O6\|RM-32`: only lines 11 and 181).

## Owner decisions
- Q1 (owner, 2026-12-03 「ok」): option C — one `x3xx` selector key `devices` (1…64, default 1) passed to `from_selector_with`; nothing else in the Mock learns about devices. Rejected: A (per-device modelling), B (keep refusing), inferring N.
- Q2 (owner, 2026-12-03 「ok」): unchanged — the Mock keeps refusing `args`, `clock_source`, `time_source` at every N; root stays `arbitrary`; `next_pps` raises in simulation; `aligned(at)` works. Rejected: source lists on the Mock with a `pps` epoch.
- Q3 (owner, 2026-12-03 「ok」): the devices of one Mock share one clock exactly; KL-50 offsets not modelled; no coherence declared; KL-16 gets the drafted line. Rejected: a modelled offset; no KL line.
- Q4 (owner, 2026-12-03 「ok」): `device_lost` ends the whole Mock radio (D-2); no fault names a device; message stays "MR-20: device lost"; no `device` section on the Mock. Rejected: device-addressed faults.
- Q5 (owner, 2026-12-03 「後で台ごとに直すという条件付きでokです」): KL-14 gets the drafted sentence now, with its Status naming the per-device fix; the condition is tracked as issue #130 (per-device RM-32, measured on two X3xx first). Rejected: per-device RM-32 now; no KL line.
- m4 (owner, 2026-12-03 「ok」): KL-16 gets, after the Q3 line: "loss: a `device_lost` fault stops every device of the MockRadio at the fault instant; on USRPs a healthy device can keep transmitting for about 10 ms after another is lost (KL-49)." Rejected: no line; modelling a 10 ms tail.
- m6 (owner, 2026-12-03 「KL-14はこれでok」): KL-14's workaround reads: "Workaround: connect every device through its 10 GbE port and declare `link_gbps` 10 for each; declaring 10 over a 1 GbE link is not checked and drops samples at run time." Rejected: checking the declared speed against the device in this step.
- C5 (owner, 2026-12-03 「ok」): KL-16 line reads "…share their first-sample instant, and are sample-aligned when their rates are equal; …".
