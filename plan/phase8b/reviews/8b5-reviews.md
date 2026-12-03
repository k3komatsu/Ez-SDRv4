# 8b-5 — reviews (Sol plan and code, Terra re-check and sub-step reviews, Opus sub-step review), verbatim except local paths

---- sol-plan.md

**Revise the test plan before implementation.** Both sub-steps have fixtures that would fail on correct code. The alignment test also needs an absolute time assertion, and the differential needs expected results for each Provider. The settled design can stand. I reviewed `main` at `7d84bd95` read-only. I checked the existing mutation anchors against that commit and ran no builds, tests, or mutants.

## Major

1. **8b-5a expects two invalid layouts to bind.** Set `devices: 3` or `devices: 64` with `rx: []` and `tx: []`. Correct code returns `MR-2: the layout names no front end`, so S12 and S4 fail. For S4, use one valid front end on device 63 and reuse that layout for the `65` refusal. For S12, keep the device-1-only case and add `devices: 3`, one front end on device 0, and a valid three-entry shared list. With all lists absent, the proposed device-0-only case also passes if the count is inferred as one. The three-entry list makes that error observable. Test plan:24 (`test-plan.md:24`), layout parser:125 (`crates/ezsdr-radio/src/channels.rs:125`), empty-layout guard:312 (`crates/ezsdr-radio/src/channels.rs:312`)

2. **8b-5b’s Mock EA-7d twin fails before Validate.** Take `default_profile`, add `devices: 2`, replace `rx` as proposed, and connect with channels 0 and 1 in stream 0. The profile still carries four one-entry lists. Correct code refuses `master_clock_hz` during assembly and returns `ErrorKind::Refused` without a Run termination. Remove all four optional keys or give each two valid entries. The `rx0` recorder remains valid. A hardwired count of one would also fail at assembly, on the device-1 layout entry. With a valid fixture, keep the exact Validate-stage and RM-39 key assertions. Test plan:71 (`test-plan.md:71`), default profile:260 (`crates/ezsdr-server/src/catalogue.rs:260`), server connect:271 (`crates/ezsdr-server/src/lib.rs:271`), UHD EA-7d test:2495 (`crates/ezsdr-server/tests/protocol.rs:2495`)

3. **S6 can fail on correct blocks and pass when both start late.** Start the two RX streams at nonzero `T0` and inspect their first headers. `ticks_in(ROOT)` on a header timestamp returns `DomainMismatch` because the header names a SampleClock. Comparing each header in its own domain and comparing the origins only to each other still lets a common one-sample delay pass. Drain each port once, require two blocks, tie each header to its own distinct stream clock, and assert that both first headers convert to the requested `T0` on the shared root. Pin the sample ratios and a nonzero ramp value. The existing mixed-rate Mock and UHD tests show how to observe the clock and first-block results. Test plan:28 (`test-plan.md:28`), TimePoint:153 (`crates/ezsdr-kernel/src/time/point.rs:153`), Mock headers and ramp:685 (`crates/ezsdr-mock-radio/src/lib.rs:685`), Mock harness:342 (`crates/ezsdr-mock-radio/tests/mock_layout.rs:342`), UHD first-block test:6834 (`crates/ezsdr-radio-uhd/tests/fake.rs:6834`)

4. **The differential can agree on the wrong answer.** Put RX and TX of device 1 slot A in streams and request RX antenna `TX/RX`. A shared RM-31 bug that ignores device 1 admits the request on both Providers. The plan only tests the same-board refusal on device 0, and even there it specifies equality alone. A shared tree bug can also omit a capability from both sides and pass a `.get()` comparison, or reverse identical UBX channel descriptions without changing the compared values. Assert the expected RM-31 refusal key and reason, the expected applied values for accepted rows, and presence for every compared capability. Use a distinguishable board on one device to pin logical numbering. For S8, use asymmetric link speeds and assert the actual `100000000` cap. The `[1,1]` row cannot distinguish the minimum from the first or fastest link. Test plan:64 (`test-plan.md:64`), existing capability comparison:80 (`crates/ezsdr-acceptance/tests/x3xx.rs:80`), shared judgments:619 (`crates/ezsdr-radio/src/channels.rs:619`), rate total and refusal:720 (`crates/ezsdr-radio/src/channels.rs:720`)

## Minor

- **S7–S11 coverage.**

  | Sequence | What the named test actually covers |
  |---|---|
  | **S7** | Partial. `rm_31_full_duplex_cases` covers same-board refusal and different-slot admission on device 0. The two-device, same-slot distinction belongs in the corrected differential. channels tests:850 (`crates/ezsdr-radio/tests/channels.rs:850`) |
  | **S8** | Covered at the shared-rule level. The named test checks the 160 MB/s aggregate refusal, admission of each stream alone, and a mixed-link refusal. The separate minimum-link test checks both link orders. channels tests:433 (`crates/ezsdr-radio/tests/channels.rs:433`) |
  | **S9** | Partial. The named test checks both RX clock ends and both held TX cancellations on one device. The Run-level `DEVICE_LOST` termination is checked separately by `v58_05_device_lost_aborts_with_full_cleanup`. The two tests justify reusing the device-blind loss path. Mock layout tests:937 (`crates/ezsdr-mock-radio/tests/mock_layout.rs:937`), acceptance tests:223 (`crates/ezsdr-acceptance/tests/v58.rs:223`) |
  | **S10** | The named test checks overflow selection and fallback to `rx1` on one device. Its unaffected-stream `.all()` also passes if `rx1` produces zero blocks. Require a delivered block before checking that its continuity is intact. Mock layout tests:798 (`crates/ezsdr-mock-radio/tests/mock_layout.rs:798`) |
  | **S11** | The named test proves `ideal` c0→c0 loopback. It would pass if a coupling to nonzero logical channel c1 were silently routed to c0. A small c0→c1 case would pin the claim if it remains in the coverage record. Mock layout tests:755 (`crates/ezsdr-mock-radio/tests/mock_layout.rs:755`) |

- **Other independent scenarios the plan misses.** The one-device suite already exercises the omitted key. Add equivalence with explicit `devices: 1` to a positive fixture with one-entry lists. On a valid N=2 binding, try `args`, `clock_source`, and `time_source` individually and require the unsupported-key reason. The reverse check should show that UHD refuses `devices` even with valid `args`. A positive N=2 Session with separate RX streams can verify `Arbitrary { set_by: "sim.run_start" }`, the count and layout in `manifest.binding.body`, and the absence of a Mock `device` section. The S6 harness supplies its own root, and the negative Session test checks only termination. Mock allowlist:382 (`crates/ezsdr-mock-radio/src/lib.rs:382`), UHD allowlist:274 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:274`), simulation root:131 (`crates/ezsdr-sim-engine/src/lib.rs:131`), BindingSection:139 (`crates/ezsdr-kernel/src/manifest.rs:139`)
- **Reuse existing shared-rule coverage.** It already exercises all four list lengths, malformed follower values, slot and front-end conflicts, and RM-39 on TX, on a nonzero stream, with reversed device order, and with a legal same-device pair. The remaining Provider-level gap is a positive same-device pair in one stream at N=2. S5’s two singleton streams serve a different case. Parser tests:365 (`crates/ezsdr-radio/tests/channels.rs:365`), RM-39 tests:469 (`crates/ezsdr-radio/tests/channels.rs:469`), UHD Validate and capture test:6868 (`crates/ezsdr-radio-uhd/tests/fake.rs:6868`)
- **Mutation rows.** S2 kills N8B5-1 and -4, S1 kills -6, and the exact `ideal` refusal kills -5. S4 needs a green baseline for -2, -3 and -7. Passing zero reaches `images[0]` before the element check, so -3 and -7 currently propose the same first observable kill, an index panic. Keep the narrower lower-bound row and drop the redundant guard-removal row. The proposed short anchors for -4 and -5 are ambiguous if used literally. `"devices"` appears in the allowlist and lookup, and a filter-only anchor repeats if the illustrated second chain is used. Anchor the entire devices-only chain. If `devices` is inserted inside the existing shared-key chain, **P16’s committed anchor stops matching**. Preserve that chain or re-anchor P16 with its original mutation semantics. N8B4A-15, -16, -23 and -25 each match once at `7d84bd95`. Proposed rows:43 (`test-plan.md:43`), zero-count path:156 (`crates/ezsdr-radio/src/channels.rs:156`), P16:3685 (`plan/maintenance/tools/mutations.json:3685`)
- **Spec amendments.** Add MR-6 item 4. Its enumeration names only RM-32 for whole-configuration judgment. RM-31 was already omitted and RM-39 now becomes reachable on the Mock. Cite RM-30’s shared judgment there. Also fix MR-2’s closing “every other selector key is refused” sentence so it agrees with the selector table. EA-7d’s existing wording already covers one binding, so add the Mock test reference in 8b-5b. UR-5’s description of the one-timekeeper wrapper stays correct. MR-6:89 (`design/09-mock-radio.md:89`), MR-2:43 (`design/09-mock-radio.md:43`), EA-7d:50 (`design/16-easy-api.md:50`), UR-5:170 (`design/18-uhd-radio.md:170`)

## Notes

- **Staging and timing.** As written, neither sub-step leaves the tree green. After the fixture and assertion fixes, 8b-5a can stand on its own with construction, coercion, alignment and the corresponding spec edits. 8b-5b can then add the differential, the Session test and its spec reference. The direct comparisons make no streaming or PPS waits, the Mock harness advances its clock explicitly, and the server refusal exits before arm. I found no scheduler or elapsed-wall-time dependency in those verdicts. Gate notes:86 (`test-plan.md:86`), Mock harness:323 (`crates/ezsdr-mock-radio/tests/mock_layout.rs:323`), Validate exit:273 (`crates/ezsdr-kernel/src/coordinator/pipeline.rs:273`)
- **Open questions.** Source inspection resolves four. `UhdRadio::from_binding` needs no Authority and allows unset time checking. Use the existing `FakeDevice::bundle_on` with one shared host clock and the planned external follower sources. The S3 text includes literal backticks around `link_gbps`, and `[200000000, 200000000]` is valid at N=2. `Scalar::try_from(2.0)` constructs `Scalar::Num`. The new mutation anchors still need an exact-once check against the formatted implementation. UHD construction:261 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:261`), time-check record:400 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:400`), fake bundle helper:1123 (`crates/ezsdr-radio-uhd/src/device.rs:1123`), shared list parser:125 (`crates/ezsdr-radio/src/channels.rs:125`), Scalar conversion:299 (`crates/ezsdr-kernel/src/spec.rs:299`)
- **Hardware scope.** The two fakes exercise Provider construction and shared admission. The existing UHD Run tests exercise routing, PPS and first-block timing on fakes. The two-link physical throughput comparison remains inferred and belongs with the settled KL-14 wording and #130. UHD Run tests:6834 (`crates/ezsdr-radio-uhd/tests/fake.rs:6834`), owner decisions:272 (`design.md:272`)
---- terra-recheck.md

**The revised plan still needs one fixture correction before 8b-5b can pass on correct code.** The other three major findings are closed. The proposed 8b-5a can stand alone in principle, but its green status cannot be verified before implementation.

### Major

- **The S12 differential reuses an incompatible device-1 board.** In test plan §3, test 1 (`test-plan.md:82`), first configure fake device 1 as CBX, then change `rx` to `["1:A:ubx:0"]` and expect both Providers to bind. If the original CBX TX entry remains, the shared layout parser rejects two board types in the same duplex slot. If TX is removed or changed to UBX, UHD still rejects the UBX layout against the fake’s CBX front end. Correct code therefore cannot satisfy the stated expectation. Use a fresh device-1 UBX fake and matching RX/TX layout, or retain CBX in the S12 layout. Layout check (`crates/ezsdr-radio/src/channels.rs:340`), UHD front-end check (`crates/ezsdr-radio-uhd/src/provider/mod.rs:337`), fake front-end naming (`crates/ezsdr-radio-uhd/src/device.rs:494`).

### Sol findings

- **M1 — closed.** §1, S4 and S12 (`test-plan.md:40`) uses nonempty layouts; the three-entry list makes an inferred count of one observable.
- **M2 — closed.** §3, EA-7d twin (`test-plan.md:94`) removes all four one-entry lists and requires the Validate-stage RM-39 termination. The remaining default TX layout is compatible with the new RX layout.
- **M3 — closed.** §1, S6 (`test-plan.md:45`) drains each port once, checks each distinct SampleClock and ratio, converts each first header to nonzero T0, and pins a nonzero ramp sample. The conversion respects TimePoint’s domain check (`crates/ezsdr-kernel/src/time/point.rs:153`); the ramp expectation agrees with the producer (`crates/ezsdr-mock-radio/src/lib.rs:691`).
- **M4 — not fully closed.** §3, tests 1–2 (`test-plan.md:82`) adds presence checks, board-specific expected values, device-1 RM-31, and both asymmetric-link orders with the expected cap. Those close the original shared-wrong-answer gaps, but the S12 fixture within test 1 needs the correction above.

### Minor

- **S7–S11:** S7 and S8 now have the planned differential coverage; S9 accurately records its existing coverage. S10 adds the missing nonempty check, but retain the drained blocks or headers for both assertions: `headers()` itself drains the port. Harness (`crates/ezsdr-mock-radio/tests/mock_layout.rs:342`). S11’s proposed c0→c1 case addresses the original logical-channel gap, but the plan does not specify `devices: 2` or place those channels on different devices; it cannot by itself support the row’s “across devices” claim. Plan S11 (`test-plan.md:50`).
- **Other minor scenarios — closed in the plan:** explicit-one equivalence, individual unsupported keys, UHD’s reverse refusal, a positive same-device pair, and a positive two-device Session are specified in §§1 and 3. The positive Session remains unexecuted.
- **Spec amendments — closed in the plan:** §4 (`test-plan.md:101`) includes MR-2, MR-6 and the EA-7d test reference.

### Notes

- **Mutation rows:** I found no proposed N8B5-1–6 row without a plausible named killer. The zero-count mutant’s expected panic follows from `images[0]` with zero timekeepers. The new source and its anchors do not exist yet, so uniqueness and actual kills remain unverified; §2 requires checking them after formatting and preserving or re-anchoring P16. Plan §2 (`test-plan.md:56`), parser (`crates/ezsdr-radio/src/channels.rs:156`).
- **8b-5a staging:** No identified fixture requires 8b-5b to make 8b-5a green. This is a plan-level conclusion, not a test result. No files were edited, and no build, test, or mutation was run.
---- review-5a-opus.md

# 8b-5a sub-step review — Opus (read-only), 2026-12-03

Checkout `~/local_work/Ez-SDRv4`, branch `work/8b5`, uncommitted diff against `7d84bd95`.
Checks run: `cargo test -p ezsdr-mock-radio -p ezsdr-radio` (review target, all green), `rules.py --base 7d84bd95` (0 problems, so every N8B5 anchor matches once and P16 still matches), `cargo fmt --all --check` (clean). No mutant applied.

## 1. Own failure scenarios (written before reading the plan)

| # | Scenario | Outcome |
|---|---|---|
| F1 | One-device behaviour changes: the default count differs from `from_selector`'s, or error texts shift | Holds: `None => 1` and `from_selector` is `from_selector_with(.., 1)` (`channels.rs:150-152`); `mr_02_from_binding_refusals` unchanged and green |
| F2 | `devices` parse edges: 0, 65, negative, i64::MAX, 2^32+1 cast wrap, Num 2.0, Str, Bool, List | Range checked on the `i64` before the cast (`lib.rs:421`); every case pinned with the exact text (`mock_radio.rs:612-637`) |
| F3 | `ideal` accepts `devices` | Refused through the x3xx-only chain (`lib.rs:384`); pinned |
| F4 | Shared lists vs count: `<=` instead of `==`, or a count inferred from elements | `per_timekeeper` uses `==` (`channels.rs:125`); `[10]` at 2 refused, `[1,1,10]` at 3 with one element admitted (kills an inferred count) |
| F5 | Mock admits a stream across devices that the UHD Module refuses | `coerce` -> `Description::violations` -> RM-39 (`channels.rs:697-715`); pinned with exact key and reason; positive same-device pair pinned |
| F6 | Mock admits what an X310 pair refuses: RM-31 on device 1, per-device subdev/slot rules | Shared parser judges slot kind and repeats per timekeeper (`channels.rs:312-352`); RM-31 compares timekeeper (`:677`). Mock admits a pair with no reference sources where UHD needs `external` on device >= 1 (`devices.rs:103-111`): owner decision Q2, not a finding |
| F7 | Mock looser than hardware on throughput | RM-32 sums all devices against the slowest link (`channels.rs:718-743`): stricter than a real pair, same on both Providers, documented in KL-14 / #130 |
| F8 | Anything else in the Mock assuming timekeeper 0 (LO phase seed, segment coherence, couplings) | `grep timekeeper crates/ezsdr-mock-radio/src` finds nothing; couplings are by logical channel (pinned by the new `mr_31_..._across_devices`); segment coherence never spans devices because RM-39 forbids it |
| F9 | Alignment test passes on wrong code / fails on correct code | Manual harness, no threads or wall clock; header ticks converted through each stream's own record to the nonzero T0 (catches a common delay). It does not discriminate devices from same-device streams (by construction the Mock is device-blind); W0 fails it only at construction. Acceptable as the KL-16 pin |
| F10 | Mutation rows unkilled or ambiguous | N8B5-1/-4 killed by `unwrap` in `mr_02_devices_2_admits...`; -2 by 65 admitted (`expect` on refusal panics); -3 by `images[0]` panic at count 0; -5: `ideal` with `devices` either builds (refusal `expect` panics) or is refused with another text — killed either way; -6 by `1:A:ubx:0` admitted in `mr_02_from_binding_refusals`. rules.py: each matches once |
| F11 | Spec text now false / not in rule format | See minors 1-2 |

No major found.

## 2. Findings

### Major
None.

### Minor
1. **Spec 09 *Changes* row states RM-32 is judged per device; it is not.** `design/09-mock-radio.md:479`: "with RM-31, RM-32 and RM-39 judged per device by the shared description". RM-32 compares the sum over every device's channels with one link, the slowest (`crates/ezsdr-radio/src/channels.rs:718-743`, `:174`); the same commit's KL-14 line and open issue #130 ("RM-32 counts every device's channels against one link at N >= 2 (make it per device)") say so, and design.md:12 too. Sequence: `devices: 2`, `link_gbps: [1, 1]`, rx c0 stream 0 and c1 stream 1 at 20 MS/s each -> refused `RM-32: rx needs 160000000 B/s, one link carries 100000000`, though each device alone needs 80 MB/s. Fix: "RM-31 and RM-39 judged per device, RM-32 over all devices against the slowest link (KL-14)", or drop RM-32 from the phrase.
2. **RM-39 *Test:* line lost its separator.** `design/07-radio-model.md` RM-39: "`rm_39_coerce_charges_the_named_key` `two_devices_a_stream_across_devices_is_refused_at_validate` (...) and `rm_39_a_mock_...`" — the old "and" was removed with no comma. Add ", ".

### Notes
3. MR-2 now states the refusal of `args`, `clock_source`, `time_source` twice (the `devices` row, `design/09-mock-radio.md:39`, and the closing sentence, `:44`), beside the generic "a selector key other than these" in the opening sentence. AGENTS §2 "a topic is written once": the row could drop "and refuses `args`, `clock_source` and `time_source`" and keep the closing sentence.
4. MR-6 item 4 restates RM-39's reason text verbatim (spec 07 owns it). Consistent with the existing RM-32 restatement there, so not a new pattern; noting it only.
5. KL-16's new loss line rests on MR-20, but the Evidence line adds MR-2 and the test, not MR-20. Not a factual error; the owner's text is not touched.
6. Two tests outside the plan or its *Test:* lines: `mr_21_a_fault_cuts_the_lowest_running_receive_stream_across_two_devices` (extra; harmless, small) and `mr_31_a_coupling_names_logical_channels_across_devices` (the plan's S11 asked to extend the existing `mr_31` test; a separate test is equivalent). Neither is named in MR-21's or MR-31's *Test:* line, so the "coupling names a logical channel across devices" claim is pinned but not cited.

## 3. Planned 8b-5a tests: missing
None. S1, S2, S3, S3b, S4 (incl. `devices: 1` == default and `ideal`), S5 (incl. the same-device positive pair), S6, S12 (a) and (b), S10 (both `.all()` sites now assert a delivered block, drained headers reused, R2), S11 (across devices, R3) are present and green. R1 belongs to 8b-5b. Rows N8B5-1…6 match the plan.

## 4. Maintainability
- `devices_binding` (`mock_radio.rs:530`) re-assembles module/profile/feed that `binding("x3xx")` (`:97`) already builds; it could start from `binding("x3xx")` and replace the selector. Minor duplication of test setup only; no decision duplicated.
- `from_selector` keeps production test callers (`measurement.rs:681,701` in its test module, UHD provider test modules) and many test callers, so keeping the wrapper is right; no leftover.
- Production change is the minimum (one key, one parse, one argument); no new state or flags.

Not checked: 8b-5b (differential, Session test); `cargo clippy`/workspace tests; the mutation rows were judged by reading, not run.

---- review-5a-terra.md

**Recommendation: fix two minor findings before closing 8b-5a.** I found no major production-code defect in the selector change.

**Minor**

1. **The alignment test does not check the planned distance between blocks.** In mock_layout.rs (`crates/ezsdr-mock-radio/tests/mock_layout.rs:564`), both first-block times are checked against `T0`, but the second-block assertion checks only that the two streams agree with each other. Both second headers could incorrectly repeat `T0` and the test would still pass if their ramp data advanced correctly. The v3 plan requires each second header to be one first-block length after its first header. Assert that distance on both streams.

2. **The new Changes row misstates RM-32.** design/09-mock-radio.md (`design/09-mock-radio.md:479`) says RM-31, RM-32 and RM-39 are judged “per device.” RM-32 instead sums channels across the instance and applies the slowest device’s one-link limit, as specified in RM-32 (`design/07-radio-model.md:340`). Correct the Changes row to distinguish that aggregate rule.

**Notes**

- Apart from the missing S6 assertion above, I found the planned 8b-5a cases present. The differential and Session tests are expressly assigned to 8b-5b.
- All six new mutation anchors, P16, and the four named N8B4A anchors each match once using `anchor.py`. The named killing tests appear capable of detecting their respective mutations by inspection; mutations were not run.
- I found no concrete maintainability issue introduced by this step. The manual-clock tests reviewed do not rely on wall-clock scheduling.
- No files were edited or formatted. I did not run builds or tests; the findings are based on read-only inspection.
---- review-5b-terra.md

**Major — the positive Session test does not observe device 1’s stream.** In protocol.rs (`crates/ezsdr-server/tests/protocol.rs:2547`), the test discards `Connected.effective`; the manifest assertion checks the supplied profile, not the applied stream membership. Its recorder is connected only to `rx0`.

Counterexample: connect with `s0 → c0` and `s1 → c1`; a server bug silently drops the second initial request; connect, advance and finish still succeed, and the manifest still contains the original two-device profile. The test passes although device 1 has no active stream. Assert both effective memberships and observe stream 1 running—for example, through a second recorder or a suitable stream record.

**Planned tests missing:** No named 8b-5b test is absent. The positive Session test has the observation gap above; its current assertions match the written plan, so this is also a gap in that plan.

**Notes:** The differential tests check key presence, concrete board values, refusal keys and reasons, and admitted values. The S12 fixture uses the fresh UBX fake required by the re-check disposition. I found no new maintainability issue requiring a change.

I reviewed the diff and connected code read-only; I did not run builds or tests.
---- sol-code.md

**Step 8b-5 has no major findings.** The `x3xx` Mock passes the validated device count to the shared RM-28 parser. Omitting `devices` preserves the one-device path. I found no new Mock/UHD admission mismatch in the shared layout rules.

### Minor

1. **The differential misses layout order that differs from device order.** Both mixed-board layouts list device 0 first, and the RM-31 cases give each board the same logical channel number in RX and TX. Sorting both layouts by device, or pairing RX and TX by channel number for RM-31, would pass. Reverse the RX list in the existing cases and keep TX in device order. Then TX `c1` on device 1 must cause a refusal on RX `c0` on that same device. x3xx.rs:382 (`crates/ezsdr-acceptance/tests/x3xx.rs:382`) · x3xx.rs:423 (`crates/ezsdr-acceptance/tests/x3xx.rs:423`)

2. **The two-device overflow test can pass when the peer stops delivering.** A single unflagged block from `rx1` satisfies the assertion. The fixture also gives stream 0 to device 0, so choosing the lowest device would pass in place of choosing the lowest running stream. Swap the devices in the layout and check that the peer delivers contiguous sample indices across the fault. The harness retains 64 blocks, so drain in stages if checking the full interval. mock_layout.rs:281 (`crates/ezsdr-mock-radio/tests/mock_layout.rs:281`) · mock_layout.rs:940 (`crates/ezsdr-mock-radio/tests/mock_layout.rs:940`)

3. **The alignment test can miss a wrong SampleClock origin.** A clock origin one sample before `T0` and headers shifted forward by one sample give the same converted root times. Assert each origin is `T0` and each first header is at tick zero. The second-block assertion also uses `rx0`’s first-block length for both ports, leaving a short first block on `rx1` undetected. Use each port’s own first-block length. mock_layout.rs:555 (`crates/ezsdr-mock-radio/tests/mock_layout.rs:555`) · 01-time-model.md:161 (`design/01-time-model.md:161`)

4. **MR-6 obscures which requested key is refused.** On two 1 GbE devices, put `c0` in `s0` at the default 1 MS/s and `c1` in `s1` at a requested 25 MS/s. `violations` names `s0.sample_rate_hz`, while `coerce` rejects the requested `s1.sample_rate_hz` under RM-32. MR-6 says the violation removes the named key. Cite RM-30’s attribution rule and leave the error strings with their owning rules. SB-23 can likewise state the Kernel rule and point to MR-2 for the Mock selector, without carrying the illustrative `instances` and `addrs` spellings into accepted text. 09-mock-radio.md:94 (`design/09-mock-radio.md:94`) · 07-radio-model.md:340 (`design/07-radio-model.md:340`) · 03-spec-and-binding.md:269 (`design/03-spec-and-binding.md:269`)

5. **KL-16’s alignment claim needs a rate qualifier.** Start the two Mock streams together at 1 and 2 MS/s. Their first samples share `T0`, and sample index 1 lands at `T0 + 1 µs` and `T0 + 0.5 µs`. The shared clock guarantees a common first-sample instant and matching sample grids at equal rates. This is a wording correction within the settled clock model. KL-14’s aggregate refusal agrees with RM-32. KNOWN_LIMITATIONS.md:266 (`KNOWN_LIMITATIONS.md:266`) · 07-radio-model.md:271 (`design/07-radio-model.md:271`)

### Notes

- The v3 fixture corrections are present. The differential uses fresh matching fakes for the device-with-no-channels case. The Mock EA-7d twin reaches Validate, and the positive Session checks effective membership, both RX clocks, the recorded selector, the Arbitrary epoch, and the absence of a device section. The remaining scenarios above extend the observations in those tests.
- The production change is small and reuses the parser, coercion, and stream lifecycle without adding per-device runtime state. The single-device parser wrapper still has callers. The existing loss path stops every stream of the instance, which supports the plan’s decision to reuse its all-stream loss coverage. lib.rs:419 (`crates/ezsdr-mock-radio/src/lib.rs:419`) · lib.rs:1248 (`crates/ezsdr-mock-radio/src/lib.rs:1248`)

`git diff --check`, `rules.py --base 7d84bd95`, and the rules self-test passed. The supplied mutation log shows all six new rows killed and `phase7/G09` as the sole survivor. The checkout stayed clean. I did not rerun Cargo tests, mutations, or bench checks. Mutation log (`mutate-all.log:8219`)