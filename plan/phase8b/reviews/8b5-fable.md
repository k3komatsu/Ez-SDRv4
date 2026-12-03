# 8b-5 — Fable 5.2 design review, verbatim except local paths

---- fable-review.md

# 8b-5 step-0 design — adversarial review

Reviewer: Fable 5.2 (`claude-fable-5-2`), 2026-12-03, read-only on `~/local_work/Ez-SDRv4` main `7d84bd95`. Reviewed: `design.md` and `design-brief.md` in this directory. No build or test was run; every claim below is from reading.

Method, stated honestly: I read the brief and the code (`ezsdr-mock-radio/src/*`, `ezsdr-radio/src/channels.rs`, the UHD `provider/{mod.rs,devices.rs}`, `ezsdr-sim*`) first and formed the scenarios of §4 from them, but I opened the draft before I had written them down. They are not fully independent of the draft.

## 1. Verdict

**No major finding. I would not reopen the direction.** Option C is right, and the reason is stronger than the draft says: after 8b-4 every device-dependent admission rule is already in `Description` (`crates/ezsdr-radio/src/channels.rs:619-624`), and both Providers re-run it at `prepare` (`crates/ezsdr-mock-radio/src/lib.rs:2178`, `crates/ezsdr-radio-uhd/src/provider/mod.rs:605`). The step is one count argument and one key.

The findings are about the test list (too many tests that cannot fail from this change, one missing), one wrong sketch in 8b-5b, and three places where the user-facing text says "same as hardware" a little too broadly.

## 2. Findings

### Major
None.

### Minor

**m1. The 8b-5b sketch's UHD binding is refused by D-4 before the comparison starts.**
Design §8 (8b-5b) builds the UHD side as `uhd_binding(+ args ["type=fake", "type=fake"])`. With no source lists, each device's `clock_source` and `time_source` default to `internal` (`crates/ezsdr-radio-uhd/src/provider/devices.rs:88`), and `devices()` refuses device 1: "UR-5: device 1's `clock_source` is `internal`; a device after the first must be `external`…" (`devices.rs:105-111`). `UhdRadio::from_binding` calls it at `provider/mod.rs:284`.
Fix: give `clock_source` and `time_source` `["internal", "external"]`, as `two_device_selector` does in `crates/ezsdr-radio-uhd/tests/fake.rs:6802`. The design's §9 lists this construction as INFERRED but for another reason (the Authority).

**m2. Six of the eleven sequences cannot fail from anything 8b-5 changes.**
The Mock's runtime has no device concept and gets none: `grep -rn "timekeeper\|\.element" crates/ezsdr-mock-radio/src crates/ezsdr-sim/src crates/ezsdr-sim-engine/src` returns nothing. So a Run at `devices: 2` behaves exactly as a Run on a one-device layout with the same channel count.
- S6, S9, S10, S11 pass identically with `rx: ["0:A:ubx:0", "0:B:ubx:0"]` and no `devices`. S9 and S10 are already pinned layout-wide by `mr_20_a_lost_device_stops_every_layout_stream` and `mr_21_a_fault_cuts_the_lowest_running_receive_stream` (`design/09-mock-radio.md:159`).
- S7 and S8 repeat pure decisions already tested where they live: `rm_31_full_duplex_cases` (`crates/ezsdr-radio/tests/channels.rs:850`) and `rm_32_a_throughput_boundary_across_two_1gbe_links` (`:447`, the same 160 MB/s case). S5's rule is at `:469` and `:497`.

What needs a Mock-level test is only the wiring: the key is read, bounded, and reaches the parser. Recommended list: S1–S5 (S5 as the one proof that the count reaches `coerce` at Validate), m3's case, and one Run (S6) because it pins the KL-16 sentence. S11 is optional. Drop S7–S10 from the Mock, or the step adds about six tests whose mutation rows cannot exist (AGENTS §9 Maintainability 3 and 5).

**m3. A missing sequence: a device no element names.**
The UHD Module admits a reference-only device (`provider/mod.rs:317-318`; `two_devices_a_reference_only_source_takes_the_same_edge`, `fake.rs:6902`). The draft uses this against C′ but has no test for it.
Sequence: `devices: 2`, `rx: ["1:A:ubx:0"]`, `tx: []` → admitted, one receive channel c0. An implementation that also checks "every device has an element", or that derives the count from the elements after reading the key, passes S1–S11 and refuses this. Add it to 8b-5a, and to the 8b-5b comparison.

**m4. "As on the UHD Module" is true for the Run's outcome, not for what the healthy devices do after a loss.**
Design §1 and §4 say `device_lost` behaves as on the UHD Module and that MR-20 "holds". Below the Run level it differs at N ≥ 2:
- Mock: every stream of every device stops at `f` exactly; the transmit side stops at `f` (`design/09-mock-radio.md:158`).
- X310 pair: the other devices are not told to stop; each may transmit about 10 ms of samples already handed to it, and their receive ends on overflow (`KNOWN_LIMITATIONS.md:63`, KL-49 Workaround).

Sequence: `devices: 2`, a repeat playing on a transmit stream of each device, `device_lost` at `f`. The Mock's records end both at `f`. On hardware the healthy device radiates up to about 10 ms past the loss. In channel mode a coupled receiver in simulation never sees that tail.
This is a fidelity gap, not a looser admission. It belongs in the KL-16 line next to the alignment sentence (owner's text): one clause such as "after a loss, MockRadio stops every device at the loss instant; healthy USRPs can transmit about 10 ms longer (KL-49)".

**m5. The refusals a Mock user now reaches never name the key that fixes them.**
A user who copies a two-device UHD layout into a Mock binding gets S1's text: "names timekeeper 1; this binding has 1 device(s), numbered 0 to 0" (`channels.rs:288-292`). Nothing says `devices`. S3's text says "this binding has 2 timekeepers" (`channels.rs:130`) for a key the user spelled `devices`. Both texts are shared, so the parser cannot name a Mock key.
Lean fix: none in code; MR-2's row for `devices` says that an element naming a device at or beyond it is refused with RM-28's text. If the owner wants the hint in the message (how a refusal appears is the owner's), the Mock can append "; MockRadio's device count is its selector's `devices`" to an RM-28 refusal at `lib.rs:415`. I would not add it now.

**m6. The KL-14 draft's workaround reads as "declare 10" rather than "use 10 GbE".**
"Workaround: `link_gbps` 10 on every device." Nothing compares the declared speed with the device: no code in `crates/ezsdr-radio-uhd/src` reads `link_gbps` (search: `grep -rn "link_gbps" crates/ezsdr-radio-uhd/src`, no hit outside tests). A user on two real 1 GbE links who follows the sentence literally is admitted at rates the links cannot carry.
Suggested wording: "Workaround: put every device on its 10 GbE port and declare it (`link_gbps: [10, 10]`); on 1 GbE links keep the sum within one link." The existing KL-14 text has the same habit at N = 1 ("on the X300's 10 GbE port, add …"), which is clearer.

### Notes

**n1. KL-15 is missing from the §4 table, and P3 is not literally true for the envelope.**
KL-15 already says the timing values were measured on one device and that with several USRPs "the receive calls of every device wait for one another" (`KNOWN_LIMITATIONS.md:239`), on MockRadio's `x3xx` and on the USRP alike. So it holds and needs no edit. But after 8b-5 the Mock declares `Fidelity { timing: Envelope, continuity: Envelope, … }` (`crates/ezsdr-mock-radio/src/profile.rs:164-166`) at N = 2 from one-device measurements, and the Mock does not model that waiting. P3 ("declares only what was measured or decided") should say "adds no per-device value"; the shared envelope at N ≥ 2 is INFERRED until the two-USRP Run that KL-6 still awaits (`KNOWN_LIMITATIONS.md:58`).

**n2. `next_pps` is the plan's own tool for N ≥ 2, and it never runs on the Mock.**
On hardware at N ≥ 2 the time is always set at an edge (`crates/ezsdr-radio-uhd/src/authority.rs:337-339`) and the plan presents `next_pps` as usable there (`plan/phase8b/01-device-bundle.md:240`). A script that calls it raises on the Mock at every N (`design/16-easy-api.md:118`). The owner decided this (Q2) knowing it, so I do not reopen it. The KL-16 line could say that a script meant for both uses `aligned(at)` with an instant counted from `now`.

**n3. The risk class.** The plan marked 8b-5 risky on 2026-11-20 (`plan/phase8b/01-device-bundle.md:447`), before its scope was known. Under option C it changes no queue, deadline, identity, lifecycle or FFI ownership; what is left of "the boundary between a fake and its hardware" is the admission parity, which m2's short list covers. The test plan and Sol's review of it would cost more than the code. The orchestrator's call; if it stays risky, the plan is the seven sequences of m2 and m3.

**n4. One step, not two.** 8b-5b is the only test that compares the Providers at N = 2. Landing 8b-5a alone leaves "never looser" pinned by Mock-side tests only. They are small; land them together.

**n5. The bound 64.** Its stated reason (the per-direction element limit) does not bind a device count, since a device may carry no element (m3). The real reason is the allocation per device (`channels.rs:158,160,170`) and the `timekeepers - 1` at `:291`, which underflows at 0. The bound is harmless. S4's 0 and 65 are enough, provided the range check is made on the `i64` before any cast.

**n6. Stale text the draft does not list (no action needed now).** Vision §8's `selector: { instances: 2 }` (`design/vision/02-spec-binding-and-compilation.md:95`) stays an illustrative shape that the Mock refuses; SB-23's new sentence covers it. `plan/phase8/54-mock-vs-x310-facts.md:134` (CK3, "one device per instance") is a dated snapshot.

## 3. The questions the task asked

**Is every claim true at its `path:line`?** Those I checked are, except m1. Checked: `lib.rs:383,415,42`; `profile.rs:82-83`; `channels.rs:149-200, 282-306, 619-624, 697-745`; `provider/mod.rs:253-255, 274`; `devices.rs:99-119`; `authority.rs:337-352`; `design/07:302, 305, 337, 340, 383`; `design/09:30-39, 158-160, 180, 197, 271, 399`; `design/03:269`; `design/16:43, 50, 118, 249`; `design/04:317`; `design/08:23-24`; `design/11:48-59`; `mock_radio.rs:449-452, 499-503`; `fake.rs:6884, 6902`; `protocol.rs:2507`; `catalogue.rs:100-122, 157-160`; KL-14, KL-16, KL-49, KL-50; the plan's `:243, :341, :447` and D-3 in the decisions file. Not checked: the bench READMEs, `core.rs:1105`, `bundle.rs:76`, `set_time.rs:124`, the 8b-4 review records.

**Is "nothing else in the Mock learns about devices" true?** Yes. By place:
- Rate grids and master clock: one value for every device. The parser accepts only 200 MHz (`channels.rs:158`); the grids are built from it (`:386-387`); the Mock's own uses are the constant (`profile.rs:112`, `lib.rs:1370, 1526`).
- Throughput: per direction, the slowest link (`channels.rs:174, 718-745`). No Mock code models a link at run time.
- `Layout`'s `image` and `links` hold device 0's (`channels.rs:173-174`), and nothing outside `channels.rs` reads them (`grep -rn "Layout::X3xx\|\.image\b" crates --include=*.rs`, no reader outside that file).
- Fault targets: a fragment id (`crates/ezsdr-sim/src/lib.rs:40-50`).
- Couplings: a fragment and a logical channel; the Mock checks them against channel counts only (`lib.rs:2253-2254`); a fragment may be both ends (`crates/ezsdr-sim/src/channel.rs:28`).
- Manifest: seven sections, none per device (`lib.rs:420-427`).
- Tree and `describe`: no timekeeper node (`channels.rs:425-452`); the server's name tables are count-free (`catalogue.rs:100-122`).
- `profile_ref`: `x3xx 0.1.0` at every N on both Providers (`lib.rs:375`, `channels.rs:385`, `provider/mod.rs:265-268`).
- Python: builds no selector (`grep -rn "link_gbps\|block_len_jitter\|timekeeper" python --include=*.py`, no hit outside tests).

**Is anything looser than the UHD path at N ≥ 2?** Not in admission.
- D-3/RM-39, RM-31 per (device, slot), RM-32 and the 64-entry bound are one code path for both.
- The UHD-only backstop `bundle.rs:259` has no Mock twin and needs none: a channel's `stream` cannot change after `prepare` (`design/07-radio-model.md:302`), and the Mock's `prepare` runs `coerce` on the whole request (`lib.rs:2178-2181`).
- The default configuration puts every channel in no stream (`channels.rs:498-514`; EA-10a, `design/16-easy-api.md:79`), so a bare connect at N = 2 does not trip RM-39 on either Provider.
- RM-32 at N ≥ 2 is stricter than separate links on both, never looser: the sum over all devices is at least any one device's, and the limit is the least link.
- Below admission the Mock is more generous than hardware in three known ways: exact alignment (Q3), m4's loss tail, and n1's serialised receive calls. All three are fidelity lines, not admissions.

**Are the sub-steps' risk and sequences right?** See m1, m2, m3, n3, n4.

## 4. A better alternative?

No. I looked for one in three places and rejected each:
- **Put the count in the shared parser** (a layout key `devices` in `x3xx::SELECTOR_KEYS`, which the UHD Module would check against `args`). One layout would then be copyable between bindings. But the UHD binding would carry two counts that must agree, which is the defect the draft rejects in C″. Cost: a UHD refusal, its tests, a UR-5 edit. Not better.
- **A `pps` root in simulation at N ≥ 2**, so that `next_pps` scripts run on the Mock (n2). It changes SE-9 and EA-16 for every simulation and claims an edge that does not exist. `aligned` already serves. Not better.
- **Refuse N ≥ 2 until per-device modelling exists** (B). It keeps the Mock honest about m4 and n1 by having nothing to say, at the price of no simulation of the same Spec. The three gaps fit in one KL-16 line. Not better.

## 5. My scenarios and their verdicts

| # | Scenario | Verdict |
|---|---|---|
| 1 | A stream spanning two devices is admitted by the Mock and claims per-segment coherence (MR-27) that an X310 pair cannot give | Closed: RM-39 through shared `coerce`, re-run at `prepare`. S5 pins it |
| 2 | A later change moves a channel into a stream of another device after admission | Closed: no update class for `stream`; shared staging |
| 3 | `devices` 0, negative or huge panics or allocates (`timekeepers - 1`, `vec![…; n]`) | Open until implemented; S4 covers it if the check precedes the cast (n5) |
| 4 | The Mock demands an element on every device, or miscounts with a reference-only device | Not covered: m3 |
| 5 | Per-device values read from device 0 only give a wrong limit at N ≥ 2 | Closed: only `link_gbps` matters and it is the minimum; `image` and `links` are unread |
| 6 | The Mock admits a rate sum that two real links refuse | Closed: both are stricter than hardware, alike (KL-14, #130) |
| 7 | A bare connect at N = 2 fails RM-39 by default | Closed: default is no stream |
| 8 | Faults, couplings or noise address a device and break at N ≥ 2 | Closed: they address fragments and logical channels |
| 9 | The server's catalogue or name tables parse the layout with a count of one | Closed: `names_of` is count-free; the Mock path calls `from_binding` |
| 10 | A test passes on wrong code because the Run cannot observe devices | Real: m2 (six sequences). The mutation "count → 1" is killed only by admission tests |
| 11 | The cross-Provider test cannot be built as sketched | Real: m1 |
| 12 | After a loss the Mock and the pair differ in what is radiated | Real, fidelity only: m4 |
| 13 | The Mock declares a measured envelope at N = 2 that nobody measured | Known and already written (KL-15); n1 |
| 14 | A two-USRP script cannot be rehearsed because of `next_pps` | Known, owner-decided (Q2); n2 |
| 15 | Cross-device samples are exactly aligned in simulation and a few ticks apart on a chain | Known, owner-decided (Q3); the KL-16 line states it |
| 16 | The user cannot tell from a refusal that `devices` is the key | Real, small: m5 |
| 17 | The KL-14 workaround leads a user to misdeclare a 1 GbE link | Real, wording: m6 |
