# 8b-4 — reviews (Sol plan and code; Opus and Terra sub-step reviews and re-checks), verbatim except local paths

---- sol-plan.md

**Verdict: revise before implementation.** Keep the pre-open serial check, the layout-derived channel map, and RM-39 at configuration admission. The plan still permits a second hardware open on a live motherboard, and several proposed tests would fail on correct code or miss the behavior they claim to pin.

I reviewed `work/8b4` at `1f8d24cd` read-only. I recorded the scenarios below before opening the brief and test plan. The shell’s `gh api` call could not connect, so I used the GitHub connector and tagged UHD source. This was a static review. Brief (`brief.md`) · Test plan (`test-plan.md`)

## Independent scenarios recorded first

- Discover one X310 through two addresses, or put two motherboards in one compound hint. Both can defeat a check based on string equality or discovery-result count.
- Refuse a bad follower before discovery or open. For a healthy bundle, open every device on internal sources before switching sources or arming PPS. Fail the second open, then retry. On a follower PLL refusal, release the first pair before opening either replacement.
- Interleave channels, leave one direction unused on a device, assign stream numbers that differ from channel and device numbers, then close and reopen. Wrong routing can configure the wrong front end, read the wrong rate grid, or attribute an event to the wrong device.
- Admit repeated slot names across devices. Refuse an out-of-range timekeeper or mixed-device stream at the earliest layer that has the required information. Exercise a source device with no stream.
- Alternate healthy and failing device reads. Check independent rate results, unlock events and failure timers. Lose the follower while the source is active, then verify one event, a common cut, and cleanup on both leaves.
- Stop with one blocked owner. Check the global TX-before-RX stages and shared join budget. At the fake/hardware boundary, verify physical identity, actual stream delivery and the PPS result independently.

## Major

1. **P2 detects duplicates within the new list but can open a motherboard already in use.** Keep `A` live through SFP 0, then assemble `[B, A-via-SFP1]`. Discovery yields two distinct serials for the new list. The server opens both before `from_binding` checks the live registry, so the second open can reach A’s initialization and claim release before the user sees the refusal. U1 verifies that the same-process claim can pass. U2 verifies caching by the **resolved address hash**, which includes the Ethernet address. U3 verifies constructor source writes and destructor claim release. Successful construction and the effect on the first run remain inferred. Check and reserve the discovered serials before the real open loop, release reservations on failure, and keep the post-open identity check. Test that the live-serial case makes **zero** new opens. B7’s current test also misses a mutant that registers B’s follower serial and immediately drops that guard. Build a successful two-device radio, then try to bind its follower alone while it remains live. `test-plan.md:13,72,87,133,139`; `provider/mod.rs:153–181,297–321` (`<test-plan.md:87>`) · [UHD `device.cpp`](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/host/lib/device.cpp#L212) · [X300 claim](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/host/lib/usrp/x300/x300_claim.cpp#L60) · [X300 teardown](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/host/lib/usrp/x300/x300_impl.cpp#L409)

2. **U4–U5 need a fail-closed identity rule.** Give two SFP addresses of A and let one EEPROM probe throw. UHD can return `serial=` with an empty value. The §11 fallback compares different whole strings and lets the duplicate reach `make`. A second case is `args=["addr0=A,addr1=B","addr=C"]`: X300 discovery can return **one** combined string with `serial0=` and `serial1=`, and `make` creates a handle with multiple motherboards. The leaf’s serial, time and subdevice calls address motherboard 0. Refuse compound hints and unverifiable identities with explicit, indexed reasons. Pin the open to the validated identity and verify the actual serial before configuration. Test blank, missing, compound and non-X300 results with zero opens. U5 is **VERIFIED in source** for ordinary single-X300 results: Ethernet and PCIe populate the key, the C wrapper calls `to_string()`, and the serializer emits every key/value pair. A usable nonempty serial is conditional on discovery. `test-plan.md:43–49,87,186,339`; `uhd.rs:501–519,783–810,860–874` (`<test-plan.md:339>`) · [Ethernet discovery](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/host/lib/usrp/x300/x300_eth_mgr.cpp#L156) · [PCIe discovery](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/host/lib/usrp/x300/x300_pcie_mgr.cpp) · [C wrapper](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/host/lib/usrp/usrp_c.cpp#L202) · [Address serialization](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/host/lib/types/device_addr.cpp#L74) · [Compound discovery](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/host/lib/usrp/x300/x300_impl.cpp#L64)

3. **Raw open arguments do not guarantee internal initialization.** Give B a UHD configuration-file default of `clock_source=external` under its serial, and connect a chain. UHD can apply the default during `make`, before the Authority switches sources. B can depend on the external reference during initialization even though the ordered fake hook passes. Make both initial sources explicit at the real opener and test the effective arguments, including on retry. U6 verifies the C make mutex. U7 verifies the post-initialization LMK wait on supported hardware revisions. UHD also has distinct FPGA/ADC lock failures, so exercise an exact retriable follower PLL failure and a different, terminal error. `test-plan.md:45–46,87,181,188`; `uhd.rs:501–506`; `authority.rs:356–382` (`<test-plan.md:87>`) · [UHD preference precedence](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/host/lib/utils/prefs.cpp#L42) · [X300 constructor and lock checks](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/host/lib/usrp/x300/x300_mb_controller.cpp#L236)

4. **P1’s nine source pairs exceed the evidence for a PPS epoch.** Give device 0 an external 10 MHz reference and PPS from an independent GPSDO. Feed its reference and PPS outputs to B. A one-edge check can pass, and the root is then advertised as `pps` even though the check did not establish that future PPS edges and root whole seconds coincide. Separate X300 setters accept the names. The N=1 test cited by P1 checks parsing, and its result does not validate the nine topologies. U8 is **VERIFIED** for the X300 motherboard sensor: it reads the same LMK, radio-clock and IDELAY lock bits regardless of source, and those bits give no GPS satellite-lock result. Keep the measured chain and distributor configurations as the supported cases and take GPSDO-at-source and mixed pairs to the owner with their clock assumptions. `test-plan.md:12,104,296`; `tests/fake.rs:243–268`; `authority.rs:336–354`; `design/18-uhd-radio.md:183`; `plan/phase8b/01-device-bundle.md:136–155,376` (`<crates/ezsdr-radio-uhd/src/authority.rs:336>`) · [X300 source and sensor code](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/host/lib/usrp/x300/x300_mb_controller.cpp#L654) · [X300 PPS output mux](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/fpga/usrp3/top/x300/x300.v#L479)

5. **P6 is right about the layer, but two assertions leave the admission boundary open.** Connect with initial RX `s0=[c0,c1]` across A and B. A regression can reach `prepare`, configure both devices, then refuse at `arm` before any leaf `rx_open`, so a no-`rx_open` assertion alone is insufficient. Assert the exact RM-39 refusal on both Spec validation and server `Connect` with `initial`, plus no `apply` or streamer open. Also keep a valid multi-channel stream wholly on one device. The proposed rate-only `coerce` case cannot create its stated violation: omitted memberships default to −1. Exercise attribution with a request naming only the **other member’s stream key** and a constraint or fixture that actually produces the mixed membership, or test whole-configuration `violations` and attribution separately. Remove “every update” from the contract since stream membership is fixed during a Run. `test-plan.md:17,68,115,149,280`; `channels.rs:471–486,522–535,593–614`; `server/src/initial.rs:31–49`; `provider/mod.rs:582–588,647–665`; `provider/control.rs:265–283` (`<crates/ezsdr-radio-uhd/src/provider/mod.rs:647>`)

6. **P7 rejects a usable reference source, and its test contradicts the proposed order.** Bind A as the 10 MHz/PPS source and receive only on B. A still has an Authority and loss-monitoring role, yet P7 refuses the binding. The draft checks P7 after serial reads, subdevice writes and front-end reads, so its “before any call” test also fails under the proposed implementation. Admit a reference-only source and check that A has no streamer, both devices take the same edge, and loss of A ends the radio. Any additional user-visible restriction belongs with the owner. `test-plan.md:18,72,134,306,340`; `plan/phase8b/01-device-bundle.md:131–137,188–199`; `authority.rs:373–401`; `AGENTS.md:177` (`<plan/phase8b/01-device-bundle.md:188>`)

7. **The advertised channel range lets a correct-looking connection silently lose a channel.** Give 33 devices a total of 65 RX layout entries and request only `c64` in a stream. The description advertises `c64`, while `Channels::with(64)` sets no bit. `prepare` can then declare no clock or streamer for the requested channel. Bound the layout to the representable logical channel count per direction and pin 64/65 before any open. This limit applies even when each individual stream uses one channel. `test-plan.md:62–68,110–116`; `channels.rs:433–449,491–500`; `timeline.rs:13–59`; `provider/mod.rs:647–665` (`<crates/ezsdr-radio/src/timeline.rs:13>`)

8. **P8 uses the source device’s time to reject valid follower TX acknowledgements.** Let B be 5 ms behind A, inside the accepted one-edge comparison tolerance, and arm a TX stream on B. If B acknowledges the fresh flush within that offset, the ACK’s tick is below the floor read from A. Repeated valid ACKs can end in a T3 refusal. The cited 20 ticks are measured PPS **increments** from limited bench runs, and the floor comparison has zero tolerance. Read the clock of the open stream’s device for the current-attempt floor, retaining the existing checks on old acknowledgements and booked ends. Add a follower TX arm/reopen test with skew, an older ACK and a fresh ACK. `test-plan.md:19`; `set_time.rs:26,148–149`; `provider/core.rs:1301–1314,1335–1347,1377–1390`; `bench/2026-11-30-8b0/README.md:8–17` (`<crates/ezsdr-radio-uhd/src/provider/core.rs:1301>`)

9. **The poll and timeout tests can reject correct code.** Start Control at `t=0`. The existing loop initializes `last_check` to now, so with a 250 ms period A first polls at 250 ms and B at 500 ms. If B’s fault ends at 1.2 s, it recovers before its 1.5 s loss verdict. Even an immediate first poll of A puts B’s verdict at 1.25 s. Anchor the fault to B’s first failed read, assert just before and at the one-second boundary, and script a recovery at a known B poll. Separate fake call lists have neither cross-leaf order nor timestamps. Use a shared timestamped log and exercise the due-poll logic, including N=3. The silence case also needs to pass **both** strict `> 1 s` guards. Extend the existing two-leaf silence test with the layout map or use it as the boundary oracle. Until corrected, D1–D3 and D10 lack a sound timing oracle. `test-plan.md:96,160–166,171,175`; `provider/control.rs:234–250,666–680`; `device.rs:1321–1324`; `provider/rx.rs:638–650,5865–5883` (`<crates/ezsdr-radio-uhd/src/provider/control.rs:234>`)

10. **The rate and row tests conflate mismatch, loss and an unopened direction.** Open A RX successfully, then have B RX return a mismatching grid. Correct cleanup records B’s RX as **checked**. The draft expects `false`. If RX arm refuses, A TX has not yet opened in that Run, so the expected A TX `true` also fails. Use a healthy asymmetric Run to distinguish the two Manifest rows, and separate mismatch and lost-read cases. Pin reuse with a call count, exercise both directions on one device, and assert that mismatch closes only the rejected streamer while a lost read preserves the device index, caches no result and closes neither leaf. If the contract promises a single comparison, recheck the cache after taking the gate so two same-device owners cannot both miss it and issue reads. D7–D8 need these corrected oracles. `test-plan.md:79,168–175`; `provider/core.rs:1156–1191,1547–1564`; `provider/mod.rs:695–715`; `design/18-uhd-radio.md:436` (`<crates/ezsdr-radio-uhd/src/provider/core.rs:1156>`)

11. **The two-stream fixture cannot observe the promised start, and the hardware verdict conflates timestamp units.** Run the proposed `receive_spec(2, …)`: it panics because the fixture supports only 0 or 1 channel. Its profile links only `rx0`, and `captured` waits for any one capture. In a repaired fixture, comparing a block’s sample index `0` directly with root `T0` still fails on a correct run. Conversely, a raw first tick of `T0+1` can publish at sample index `0` under the existing lattice rule. Use two links and identified captures, wait for both, convert each block’s time through its own SampleClock, and assert representative samples or per-leaf routing. Book the ±1 **root tick** boundary only if measuring raw device metadata. Route hardware setup through pre-open identity validation too. The proposed bench opener calls `make` before the duplicate rehearsal’s check, and the existing assembly helper unwraps build failures, so neither protects the bench verdict path as written. Exercise actual shared-run faults through `TimeSetting`, including a void attempt, and observe any TX open even if it closes before cleanup. `test-plan.md:145–150,197–203`; `tests/common/mod.rs:330–373,456–471,753–757,981–992`; `tests/hardware.rs:26–41`; `provider/rx.rs:663–675,755–760`; `tests/common/set_time.rs:201–219` (`<crates/ezsdr-radio-uhd/tests/common/mod.rs:356>`)

12. **The sub-step split has concrete red commits.** Land 4a as written and the existing empty-`args` assertion already fails. Land 4b and the same test still calls `from_binding` with two args and expects the old one-device refusal. Its new Manifest test also depends on 4d’s rate rows. Land the literal 4e call to `ezsdr_radio_uhd::find` and it cannot resolve: the current public export is feature-gated `uhd_find`. Update tests and mutation anchors with the edits that invalidate them, move the rate-row test to 4d, and gate the native opener and finder together so the default build preserves the no-UHD refusal. Thread the discovery hook through `Server::connect` and `run_child`, and preserve or migrate the public `assemble` callers. Run the full mutation lists at each local sub-step commit as §7 requires. `P04`, `P44`, `P331`, `N8B2B-11`, `N8B2B-14` and `N8B2C-4` already show why deferring the inventory or retargets leaves the gate red. `test-plan.md:23–34,137,209–216,238–244`; `tests/fake.rs:225–238`; `ezsdr-radio-uhd/src/lib.rs:29–35`; `server/src/lib.rs:245,330`; `acceptance/src/rig.rs:199,243`; `mutations.json:3606,3970,5366,32628,32658,32710`; `AGENTS.md:94` (`<plan/maintenance/tools/mutations.json:32658>`)

## Minor

- **Reopen needs order and negative controls.** After B’s lock failure, test `Weak::upgrade()` for both old leaves **inside the first replacement opener**, then assert the exact `A,B,A′,B′` argument trace. A count plus a final drop check permits early reopen against live handles. Add N=2 cases for `reopen_on_unlock=false`, missing PPS and a second refusal with a different reason. The extra-open mutant should receive a controlled result, so the test fails on its assertion. The shipped timing row is `reopened_on_unlock` with `first_error`. `test-plan.md:188–189,193`; `catalogue.rs:135–164`; `provider/mod.rs:639–641`; `server/tests/protocol.rs:1739–1756,1853` (`<crates/ezsdr-server/src/catalogue.rs:135>`)
- **Strengthen P4’s witnesses.** B5 mentions a TX interleave only in the mutation list. Add it to the actual test row. Use two different slots on one leaf, an interleaved other leaf, and the same stream number in RX and TX on different leaves. Verify routing of apply, open, packet size, close/reopen, and TX report positions. The existing Bundle test covers the original end-to-end mapping and can supply the call assertions. B9’s proposed two identical subdevice strings also cannot catch copying just that field. Give rows different markup and compare the values by serial. `test-plan.md:124–139`; `bundle.rs:216–240,323–384,1074` (`<crates/ezsdr-radio-uhd/src/bundle.rs:1074>`)
- **Make loss and stop observable through cleanup.** Assert the common cut, the indexed `timing` row, and cleanup on both leaves. Put a call from the other leaf at the admission boundary to detect calls after published loss. A fake mark establishes the marking contract. Actual UHD retention follows `Drop`, and Rust can reclaim a kept handle on a later same-args open. For stop, drive the injected `JoinSeam` clock. The normal deadline is real `Instant`, even with a manual device clock. Check both shutdown enqueue order and the no-close result after detach. Threaded tests need the §9 repeat when scheduling can affect the verdict. `test-plan.md:170–173,325,330`; `provider/core.rs:1109–1128`; `provider/mod.rs:474–521,850–895,2567–2587`; `uhd.rs:660–708` (`<crates/ezsdr-radio-uhd/src/provider/mod.rs:474>`)
- **P3 needs a real throughput boundary.** Keep the conservative instance cap if the owner adopts it. The 100 MS/s-per-device example on 1 GbE is already out of bounds for each device. Use two 20 MS/s streams on separate 1 GbE links and check the actual configuration refusal, then check that either stream alone passes. Test defaults from mixed images, a bad later `image`, `links` and `link_gbps` value, and a healthy stream confined to the faster link in a mixed-speed bundle. That last case exposes the global minimum’s effect. `test-plan.md:14,65–67,111,114,320`; `channels.rs:670–695`; `x3xx.rs:420–425` (`<crates/ezsdr-radio/src/x3xx.rs:420>`)
- **Make the draft amendments literal and complete.** UR-4/5/EA-7 need consistent conditions for N=1, supplied hooks, source defaults, malformed discovery, pre-open layout checks and `reopen_on_unlock=false`. Update the UR-5 selector table and old parser reference, UR-14’s poll clause, and UR-29’s “the device” loss/retention wording. Preserve UR-27’s fatal severity, event source and bounded row, and distinguish recorded non-lost read failures from loss. Use indented `*Test:*` lines with actual names and specific assertions. Remove placeholders, wildcards and duplicate Provider/Vocabulary rules. Add the missing owner-facing refusal texts, especially missing serial, compound hint, and actual-identity mismatch. `test-plan.md:250–292,302–325`; `design/18-uhd-radio.md:151–175,264,412,423–427`; `design/16-easy-api.md:43`; `AGENTS.md:42` (`<design/18-uhd-radio.md:151>`)

## Notes on the remaining decisions

- **P9 and P10 are valid fixes for enabling N≥2.** Keep the per-device arm check and `(timekeeper, slot)` validation. Add a lost follower `ref_locked` read at arm and assert one indexed loss before any streamer opens. For P10, also keep a same-device duplex conflict as a negative control. `test-plan.md:20–21`; `provider/mod.rs:677–700`; `channels.rs:296–341`; `x3xx.rs:440–444` (`<crates/ezsdr-radio-uhd/src/provider/mod.rs:677>`)
- **§11 hook decision:** A separate discovery hook is workable. Make the fake-only bypass explicit and retain discovery on the native path. Check the existing no-feature refusal and both public entry paths. Identity preflight remains required if an embedding’s opener can touch hardware. `test-plan.md:87,338`; `server/src/catalogue.rs:24–30`; `server/src/lib.rs:49–67,245,330` (`<crates/ezsdr-server/src/lib.rs:49>`)
- **KL-1’s `1−0.96^N` is an inference under independent, identical failure probabilities.** The single-device figure does not establish independence or the same probability for follower source switches. Record the verified whole-bundle retry behavior and keep the numerical model out of the user-facing limit. `test-plan.md:324`; `plan/phase8b/01-device-bundle.md:252,376–380` (`<plan/phase8b/01-device-bundle.md:252>`)

---- opus-4a.md

# 8b-4a sub-step review (Opus re-check reviewer, read-only)

Checkout `~/local_work/Ez-SDRv4-8b4`, `git diff df2db852..HEAD` (commit fc888114). Nothing was built. `rules.py --base df2db852` was run (read-only): 0 problems. The implementer's full-list log (`4a-logs/mutate-all.log`) reads 4000/4001, with only the known survivor phase7/G09.

Method: I wrote my own failure scenarios from the purpose and the production code (`devices.rs`, `authority.rs`, `channels.rs`, `timeline.rs`, `x3xx.rs`, plus `coerce`/`defaults`/`stream_of` in `channels.rs`) before reading the tests, the plan or the spec. Then I compared them with the diff, test-plan v2 §0/§1/§3.1/§3.2/§3.6/§4a, plan-dispositions(-2) and brief-4a. The scenarios and their verdicts are at the end.

**Verdict: 0 major, 5 minor, 6 notes.** The pure parts do what the plan says. I found no input that a wrong rule admits, no layout key that collides across devices, and no RM-39 slip-through. One-device behaviour changes only where the plan and the owner said it would: the epoch for `external/gpsdo` and `gpsdo/external`, the compound-hint refusal, and the refusal texts in O3.

---

## Major

None.

## Minor

**m1. A trimmed value is load-bearing but untested, so dropping `value.trim()` survives.** `crates/ezsdr-radio-uhd/src/provider/devices.rs:52-53`
`key_values` trims the value. The compound check (`devices.rs:84`, `*key == "addr" && value.contains(' ')`) depends on that trim, and so does identity's blank-serial check (`devices.rs:154`, `!serial.is_empty()`). No test admits an element such as `addr= 192.168.10.2`, and no test judges `serial= ` blank. Row N8B2B-3 was retargeted to mutate only the key's trim (`(key, value.trim())`). So the one-line wrong change `.map(|(key, value)| (key.trim(), value))` would be killed by no test.
```
devices({"args": ["addr= 192.168.10.2"]})
  correct: Ok (UHD's device_addr_t trims keys and values; INFERRED from device_addr.cpp, not re-read here)
  mutant:  Err("UR-5: `args` element 0 is a compound hint (`addr`); give one element per device")
```
Fix: add `"addr= 192.168.10.2"` to the admitted list in `ur_05_a_compound_hint_is_refused_at_every_n`, and `type=x300,serial= ` to the blank case of `ur_05_identify_refuses_what_it_cannot_prove`. Optionally add a row that drops the value trim.

**m2. UR-7f states a hardware premise as fact; neither the plan nor the spec records its evidence.** `design/18-uhd-radio.md:233`
The text says: "its `time_source` is `internal` (the X300 derives its PPS from its reference)". This premise carries owner decision M4. Under it, `external/internal`, `gpsdo/internal` and `internal/internal` with followers become `Pps`. It is not in the plan's UHD fact table (§2, U1–U10), and it is marked neither VERIFIED nor INFERRED. My own understanding is that the X300 FPGA's internal PPS is generated from the selected 10 MHz reference (`ppsgen` on the reference clock in the usrp3 X300 top), but I did not read it: INFERRED.
Fix: name the source in the decision record (plan §2 as a U11, or the *Changes* row) as VERIFIED or INFERRED, and drop the parenthetical from the rule text (rationale; see m3). The 8b-3 bench D1 (chain, device 0 `internal/internal`, 20/20 with epoch `pps`) is consistent with the premise but does not test the `external/internal` or `gpsdo/internal` rows.

**m3. Rule text carries rationale, against plan-dispositions-2 Minor 5 and AGENTS §2.** `rules.py` does not catch this.
- `design/07-radio-model.md:383` RM-39: "…which a request that creates the violation names, because a channel it does not name is in no stream." The "because" clause is a justification. The normative content is that `coerce` refuses on that key.
- `design/18-uhd-radio.md:182` UR-5b: "…is UHD's compound hint, one handle of several motherboards, whose per-device calls address motherboard 0 only."
- `design/18-uhd-radio.md:233` UR-7f: "(the X300 derives its PPS from its reference)" and "so that every whole second of the root is a PPS edge". The second clause predates 4a and matches the house style.

Fix: move the reasons into the *Changes* rows or the decision record.

**m4. Overlapping epoch tests: three copies of the nine-pair table, and one test whose name is now false.**
- `crates/ezsdr-radio-uhd/src/authority.rs:884` and `crates/ezsdr-radio-uhd/tests/fake.rs:717` hold the same nine-row table, and `fake.rs:695-708` holds a third (one device, nine rows). A rule change has to edit all three together, together with `tests/common/set_time.rs::expected_epoch`. That last copy is intended, because it is the hardware expectation the rehearsal pins.
- The plan asked for both new tests, so this is not a defect of the implementation. But the unit table in `authority.rs:884` adds nothing that `fake.rs:717` does not, except the `set_by` verb, and `ur_07_the_root_s_epoch_is_the_pps_edge_with_external_sources` already pins the verb for every pair at N = 1.
- `ur_07_the_epoch_of_two_devices_is_pps` (`authority.rs:869`) is now misnamed. `internal/external` with a follower is `Arbitrary`. It survives as N8B3C-28's killer.

Recommendation (orchestrator's call): either rename the old test (for example, `…_of_two_devices_is_pps_when_device_0_shares_its_reference`) or fold its four assertions into the table test and retarget N8B3C-28. Either way, keep one N = 2 table, with `set_by`, in one place.

**m5. A spec sentence and a doc comment describe code that 4b and 4e will write.** True at landing only if those sub-steps keep their plan.
- `design/07-radio-model.md:305` RM-28: "the UHD Module gives its device count". The UHD Module still calls `channels::from_selector` (`crates/ezsdr-radio-uhd/src/provider/mod.rs:296`), that is, count 1. This is observably equal today only because `one_device` refuses N ≥ 2.
- `crates/ezsdr-radio-uhd/src/provider/devices.rs:169-170`, `identify`: "The server and the bench helper both call it before the first open." No caller exists yet.

Fix: none needed in 4a if the steps are squashed at the gate. Add both to the 4b and 4e checklists so the gate reviewer can check that they became true. They must not be carried as false if 4e's plan changes.

## Notes

**n1. `from_selector_with(sel, 0)` panics.** The panic is the `timekeepers - 1` underflow (`channels.rs:291`, overflow panic in debug) or the `expect("at least one timekeeper")` on the `link_gbps` minimum (`channels.rs:174`). The doc says "at least 1" but nothing asserts it. No caller can pass 0 today (`args_list` refuses an empty list). A `debug_assert!(timekeepers >= 1)` at the entry, or nothing, is enough.

**n2. The texts are inconsistent for one count.** "this binding has 1 timekeepers, one entry each" (`channels.rs:132`) and "this binding has 1 device(s), numbered 0 to 0" (`channels.rs:288-291`). Both texts are the plan's O3 wording, so this is for the orchestrator or the owner, not the implementer. The grammar at N = 1 now reaches MockRadio users.

**n3. Mutation coverage of `identity`.** The type check (`b200` accepted), the compound-result check, the "finds N devices" arm and the `find` error wrap have no rows. The tests pin each one by full text: the plan's row list did not ask for them, and each listed mutant was killed. Optional.

**n4. Bare tokens.** `key_values` drops parts without `=`. UHD (INFERRED, from memory of `device_addr_t`'s constructor) treats a bare token as a key with an empty value, so a bare `addr1` or `clock_source` token passes both of `devices`' checks. This is exotic, and the open would fail or be caught later. Note only.

**n5. `at_device`, `open_args`, `identify` and `distinct_serials` are exported with no production caller.** This is expected for the staged plan. The 4e checklist should confirm each gains its caller, or remove it (AGENTS §9 Leftovers).

**n6. `base` duplicates the digit rule.** The `base` closure in `args_list` (`devices.rs:76`) trims trailing digits, and `is_indexed` (`devices.rs:57-59`) tests for them: two spellings of one rule. They are small and next to each other. Not worth a change.

## The declared deviations

| Deviation | Judgement |
|---|---|
| No `reserve_serials` | Correct. plan-dispositions-2 dropped it, with its test and rows. Nothing was left behind (I searched `reserve` in the diff). |
| No `timekeepers` field on `Layout::X3xx` | Accept. No reader in 4a (`grep "Layout::X3xx {"` finds only `..` patterns besides the constructor and `tests/channels.rs:248`). A field without a reader would be dead. 4b knows N from `devices()`. |
| No `coerce`-side attribution for RM-39 | Accept; the scenario is **impossible**. `coerce`'s `effective` is `self.defaults()` plus `report.applied` (`channels.rs:546-551`). `defaults()` puts every channel at stream −1 (`channels.rs:507`). `coerce_stream`'s `Present` default is −1 (`channels.rs:576`). So every member of a stream is a key the request names, including the `other` member that RM-39 charges. `violations` has no other caller (`grep "\.violations("` over the non-test crates: `channels.rs:553` only). Even if the case were reachable, `attributed(..).unwrap_or(violation)` still pushes a rejection: a misattribution, never an admission. |
| No separate `ur_05_one_device_still_refuses_more_for_now` | Accept. `fake.rs:385,416-420` and `protocol.rs:1991` already pin `one_device`'s "lists 2 devices; one device for now", and N8B2B-6 (retargeted) is killed. |
| The epoch Provider test extended rather than a new one | Accept. `ur_06_the_provider_accepts_its_own_authority_s_root` now covers all nine pairs. `ur_06_the_provider_refuses_the_other_kind_of_epoch` gives the two minimal witnesses: same `set_by`, other kind. It fails on the old rule, under which `external/gpsdo` was `Pps`, so it is failing-first. The plan's "refused for each pair" is not needed, because the Provider calls the same `authority::epoch` (`provider/mod.rs:285`). |
| Compound check before the serial check (`identity`) | Correct. Reversed, a `serial0=,serial1=` result would read "no serial". The test pins the specific text. |
| UR-7f split out of UR-7 | Accept. A new id, nothing renumbered, `rules.py` passes. |
| Helpers `key_values`, `is_indexed` | Accept. `key_values` is shared by the `args` parser and the find-result parser (one split rule), and `is_indexed` is used by both. See n6. |
| P04 retired | Correct. P04 and P44 had identical `old`/`new`/`filter`, so they were one mutant. P44 is retargeted to the new guard and N8B4A-15 adds the off-by-one. |

## Spec text (07, 18)

- RM-28, RM-32 and RM-39 (07) and UR-5a–d, UR-7f and the test-table rows (18) are true of the code, with the exceptions in m2, m3 and m5. Every `*Test:*` name exists. I grepped each name in UR-5a's list: the server and fake copies of the shared names both exist.
- *Changes* rows: the history is there, and the claims are correct, including "N = 1 `external/gpsdo`, `gpsdo/external` were Pps, now Arbitrary". The 18 row cites "owner item O1", which matches kl-decisions.md "OWNER M4".
- UR-5 (`18:156-157`) still says `from_binding` reads `one_device`. That is true, and through it the compound refusal now applies at N = 1 too, as UR-5b says ("at every number of devices").

## Mutation rows (new and retargeted)

Every row mutates what its name says, and its named test kills it. I checked each by hand against the tests:
- J35, J63, J67, N8B3C-28 and N8B3D-11 are retargeted onto `shares_reference`. N8B3C-28 is a neat retarget: `&& clock != internal` changes only N ≥ 2 with device 0 `internal/internal`, which matches its name.
- P08, P09, P43, P44, P45, P69, N8B2B-3, -5 and -6 are re-anchored.
- N8B4A-1 to -25: for example, -9's `rev().take(1)` is killed only by the `[a, b, c]` case (0 and 2), which exists. -21 at 65 elements reaches timekeeper 32 < 33, so it is admitted and killed. -25 moves the charge to c0, whose key the request also names, so the c2 assertion kills it.

The one gap is m1: the value trim has no row and no test.

## Maintainability (AGENTS §9) of what 4a introduces

- Duplication: m4 (the epoch tables) and n6.
- State: none (all pure).
- Tests: test helpers `many`, `description_over_two`, `devices_of` and `identified` keep the sequence and the assertions visible.
- Leftovers: the old `one_int` is removed. The changes to `set_time.rs` and `assembly_with_authority` are minimal. The test-only selector key `authority_time_source` is removed before `from_binding`, like `authority_args`.
- Rows use small anchors.

---

## Own failure scenarios (written before reading the tests and plan) and verdicts

| # | Scenario | Verdict |
|---|---|---|
| S1 | N=2, device 1 `clock_source internal` admitted | Covered: `ur_05_a_follower_must_be_external_for_both_sources` (8 pairs × device 1 of 2 and device 2 of 3), N8B4A-1. |
| S2 | N=3, device 2 bad: the refusal names device 1 or the wrong key | Covered: exact text with `{follower}`, clock before time. |
| S3 | Absent source lists at N=2 silently admitted | Covered: they default to `internal`, which the follower rule refuses (the text says "is `internal`" though the user wrote nothing; acceptable). |
| S4 | Device 0 `gpsdo/external` refused | Covered: `ur_05_every_device_0_pair_is_admitted_at_every_n`, N8B4A-2. |
| S5 | Every device gets device 0's sources (zip bug) | Covered: `ur_05_devices_reads_n_entries`, N8B4A-12. |
| S6 | `addr0=`, `serial1=`, `addr=a b` admitted, or refused only at N ≥ 2 | Covered: `ur_05_a_compound_hint_is_refused_at_every_n` at N=1 and at positions 0 and 1 of N=2; N8B4A-4/5/6. |
| S7 | `clock_source0=` gets the compound text instead of the source-key text | Covered (order asserted). |
| S8 | `second_addr=`, or `addr=` without a space, refused | Covered (admitted list). |
| S9 | `addr= x` (space after `=`) wrongly refused if the value is not trimmed | **Uncovered** → m1. |
| S10 | `identify` keeps searching after a refusal | Covered (call count), N8B4A-8. |
| S11 | Blank or absent serial accepted; `b200` accepted; no type accepted | Covered by text (rows only for the blank serial; n3). |
| S12 | A compound find result taken as one device | Covered; text asserted. |
| S13 | The same X310 through two addresses admitted; only adjacent elements compared | Covered: `[a,c]`, `[a,b,c]`, N8B4A-9. |
| S14 | `open_args` sets one source, or prepends | Covered (exact string). |
| S15 | `at_device` prefixes at N=1 | Covered, N8B4A-11. |
| S16 | Epoch wrong for a pair: `external/gpsdo` N=1 still Pps; `internal/external` N=2 Pps; `gpsdo/gpsdo` Arbitrary (GPSDO not counted as sharing) | Covered: three tables, J67, N8B4A-3/13. The premise for `*/internal` is m2. |
| S17 | Provider and Authority disagree on the kind (UR-6) | Impossible by construction (one function, `mod.rs:285`); the refusal witnesses are in `ur_06_the_provider_refuses_the_other_kind_of_epoch`. |
| S18 | Hardware expectation (`expected_epoch`) diverges from the rule | Covered: `ur_07_the_registered_root_epoch_follows_the_rule_for_every_pair` (18 cases on fakes), N8B4A-14. The manual clock is participant-gated (`host.rs:422-436`), so the 18 scoped threads do not make the verdict timing-dependent. |
| S19 | `"0:A:ubx:0","1:A:ubx:0"` refused as a repeat; slot kind keyed by slot only | Covered: N8B4A-18/19. |
| S20 | Same-device duplex conflict lost when keys gained the timekeeper | Covered (negative control at counts 1 and 2; the duplex check at `channels.rs:341` was already timekeeper-keyed). |
| S21 | Clock compatibility across devices wrongly applied | Unchanged; already keyed on `timekeeper ==` (`channels.rs:365`). Not tested at N=2. Low risk. |
| S22 | Timekeeper equal to the count admitted; MockRadio loosened | Covered: N8B4A-15/16, `mock_radio.rs` timekeeper-1 case. |
| S23 | Shared list read by its first entry only, or a short list admitted | Covered: bad later and first entries, N8B4A-17, P45. |
| S24 | 64/65 off by one | Covered: N8B4A-20/21. |
| S25 | RM-32 uses timekeeper 0's or the fastest link; image defaults ignored per timekeeper | Covered: N8B4A-22, image-only cases. |
| S26 | A stream spanning two devices slips through `coerce` (moving a channel into a stream whose other member is unnamed) | **Impossible**: `coerce` starts from defaults with every stream −1 (`channels.rs:507,546-551`), so every member is named. See the deviation table. |
| S27 | RM-39 charged to the first member, or fires at one timekeeper, or misses tx | Covered: N8B4A-23/24/25; the tx and N=1 cases are in `rm_39_violations_name_the_mixed_stream`. |
| S28 | One-device behaviour changed beyond the plan | Checked: the N=1 changes are the O1 epoch rows, the compound refusal and the O3 texts; the `check_layout` and `check_repeat` texts are unchanged at N=1 (`of()` is empty). Nothing else. |
| S29 | `from_selector_with(.., 0)` | Panics → n1 (unreachable today). |

---- terra-4a.md

**Review: changes requested.** I found no demonstrated path that admits a cross-device stream into a Run at this sub-step. The main issues are a coercion report that can retain a mixed stream after reporting a rejection, and accepted-spec text that gets ahead of the implementation or does not follow the required rule format.

**Major**

1. **A rejected coercion can still report a cross-device stream as applied.** In channels.rs (`crates/ezsdr-radio/src/channels.rs:703`), RM-39 reports only the first member on a different timekeeper. `coerce` removes that one key from `applied` without judging the remaining configuration again.

   Minimal example: channels `c0`, `c1`, `c2` are on timekeepers `0`, `1`, `1`; request all three in stream `s0`. The report rejects `c1.stream`, but retains both `c0.stream = 0` and `c2.stream = 0` in `applied`, still spanning devices. The existing three-member test checks `violations`, not the resulting coercion report (channels tests (`crates/ezsdr-radio/tests/channels.rs:479`)).

   This is a report-consistency defect in the new pure API. It is **not evidence that the current runtime opens such a stream**: admission rejects a report containing any rejection (admission.rs (`crates/ezsdr-kernel/src/coordinator/admission.rs:216`)).

**Minor**

2. **The accepted spec describes multi-device UHD parsing before it exists.** RM-28 (`design/07-radio-model.md:305`) says the UHD Module gives the parser its device count. The current provider calls the one-timekeeper wrapper and refuses multiple devices (provider/mod.rs (`crates/ezsdr-radio-uhd/src/provider/mod.rs:282`)). The selector table in UR-5 (`design/18-uhd-radio.md:162`) similarly describes per-timekeeper lists without stating that the current Module accepts only one. State the current restriction here and make the multi-device caller claim in the later sub-step that implements it.

3. **The new rules are not consistently in the required format.** UR-5b–UR-5d (`design/18-uhd-radio.md:182`) put rationale in normative text and combine distinct topics: for example, UR-5d covers discovery, duplicate serials, open arguments, and error attribution. RM-39 (`design/07-radio-model.md:383`) also embeds the rationale for attribution. Split topics and move explanations to Changes or the decision record, as the binding disposition requires.

4. **UR-5a overpromises error attribution.** UR-5a (`design/18-uhd-radio.md:179`) says refusals name “the key and the element,” but an empty list, a scalar string, and a length mismatch have no element named; an invalid source value also names neither its index nor its value (devices.rs (`crates/ezsdr-radio-uhd/src/provider/devices.rs:86`)). Qualify the sentence by refusal type or change the contract and implementation together.

**Notes and deviations**

- Dropping `reserve_serials` follows the overriding disposition. Omitting a `timekeepers` field is reasonable for this pure parser: no present reader needs the count after parsing. The separate one-device test is unnecessary because the existing test checks both the wrapper and `from_binding` (fake.rs (`crates/ezsdr-radio-uhd/tests/fake.rs:377`)).
- The RM-39 attribution deviation is sound for choosing a **requested** key: omitted memberships default to no stream. It does not resolve finding 1. Extending the provider epoch test, splitting UR-7f, and checking source keys before compound hints are reasonable. The small `key_values` and `is_indexed` helpers are justified by reuse. Retiring P04 is reasonable because P44 tests the same old anchor.
- The recorded remote mutation log (`4a-logs/mutate-all.log`) reports all 25 `N8B4A` rows and the retargeted rows killed; its final result is 4000/4001, with the known `phase7/G09` survivor. I inspected the changed anchors and named tests; I did not rerun mutations or builds. This review made no changes.

**My initial failure scenarios and verdicts**

| Scenario | Verdict and evidence |
|---|---|
| A follower accepts a non-external clock or time source | **Covered:** every invalid pair at device 1 and device 2 is checked with exact attribution (fake.rs (`crates/ezsdr-radio-uhd/tests/fake.rs:245`)). |
| Indexed key or space-separated `addr` slips through | **Covered:** first and later elements, plus source-key precedence (fake.rs (`crates/ezsdr-radio-uhd/tests/fake.rs:283`)). |
| Discovery admits no result, multiple results, a compound result, wrong type, or missing serial | **Covered:** each refusal and the stop-before-next-search property (fake.rs (`crates/ezsdr-radio-uhd/tests/fake.rs:328`)). |
| Duplicate serials, including non-adjacent elements, pass | **Covered:** exact pair attribution is checked (fake.rs (`crates/ezsdr-radio-uhd/tests/fake.rs:354`)). |
| Epoch is wrong for a mismatched source pair or a non-edge setting | **Covered:** all nine source pairs at one and two devices, including the registered root and hardware expectation (authority.rs (`crates/ezsdr-radio-uhd/src/authority.rs:884`), fake.rs (`crates/ezsdr-radio-uhd/tests/fake.rs:716`)). |
| Same slot or front end on different timekeepers collides | **Covered:** valid cross-timekeeper layouts and same-timekeeper negative controls (channels tests (`crates/ezsdr-radio/tests/channels.rs:396`)). |
| A mixed stream slips through coercion | **Covered for two members; uncovered for the residual three-member report:** finding 1. A rejected report does not pass current admission. |
| Refusal names the wrong element or device | **Covered for the tested follower, discovery, compound-hint, and layout cases** at the locations above; the broader spec wording has finding 4. |
| One-device behavior changes unexpectedly | **Covered for the wrapper, layout and epoch cases**, with the explicitly intended compound-hint and epoch changes (fake.rs (`crates/ezsdr-radio-uhd/tests/fake.rs:377`), channels tests (`crates/ezsdr-radio/tests/channels.rs:350`)). |
| Shared-list length or 64-channel boundary is wrong | **Covered:** short and long lists, later invalid values, and 64 versus 65 channels in both directions (channels tests (`crates/ezsdr-radio/tests/channels.rs:364`)). |

---- opus-4b.md

# 8b-4b sub-step review (Opus, read-only)

Scope: `git diff e3e3e156..HEAD` on `work/8b4` (df82249b) in `~/local_work/Ez-SDRv4-8b4`. I read the production diff (`bundle.rs`, `provider/mod.rs`), `provider/devices.rs`, `authority.rs::epoch`, `prepare`, the test diff (`tests/fake.rs`, `tests/common/mod.rs`, the `bundle.rs` unit tests), the spec diff (`design/18-uhd-radio.md`; `design/07-radio-model.md` RM-28 unchanged in 4b), the new and changed mutation rows (computed from `mutations.json` at e3e3e156 vs HEAD), and the full-list log `4b-mutate-all.log`. I wrote my own failure scenarios (end of this file) before I read the plan's 4b section and the dispositions.

Not run: no build, no tests, no `rules.py` (I relied on the implementer's report and the full mutation log for anchors: `4026/4027 passed; not passed or missing: ['phase7/G09']`, every `N8B4B-*` and retarget row `killed`).

**Result: 0 major, 4 minor, 7 notes.**

## Majors

None. I could not build an operation sequence through `from_binding`, the `Bundle` map or the serial registry that gives an observable wrong result at N = 1 or N = 2 (scenarios below).

## Minors

**m1. UR-5's refusal list still names `from_selector` for the layout refusals** — `design/18-uhd-radio.md:159`: "every refusal `ezsdr_radio::channels::from_selector` makes of the shared keys". The Module now calls `from_selector_with(&binding.selector, n)` (`provider/mod.rs:296`), and the set of refusals depends on `n` (the timekeeper bound, the shared-list lengths). Line 161 and the table row say it correctly, so line 159 disagrees with them. Fix: "`from_selector_with(selector, <number of devices>)`".

**m2. The UR-5 test-table row for `ur_05_args_that_name_no_device_or_many_are_refused_before_the_open` is stale** — `design/18-uhd-radio.md:627`: "for two devices saying one device for now". After 4b the same test asserts that `from_binding` refuses `["a","b"]` with the follower rule's text (`tests/fake.rs:389-396`); only `one_device` (and the server's catalogue) still says "one device for now". Fix: say that `one_device` says it and that `from_binding` gives the follower rule's text (UR-5c).

**m3. Undeclared narrowing of the planned UR-6 test** (plan §4a row `ur_06_the_provider_and_the_authority_agree_on_the_epoch_for_every_pair`, 4b half: for each of the 9 N = 2 pairs, accept the own root and refuse the other kind). What was implemented: 9 accepts (`ur_06_the_provider_accepts_its_own_authority_s_root_at_two_devices`, `tests/fake.rs:574-586`) and one refusal (`external/external` against `gpsdo`, `:588-594`). The accept loop already kills the mutant the plan names (the Provider reading device 0 alone: N8B4B-15, J36, J66). Each refusal case would cost one more ~2 s Run, so I would keep the implementation as it is. Record it in the dispositions as a deviation; it was not among the five the implementer declared.

**m4. Rows missing for two device-index decisions 4b adds** (AGENTS §9 maintainability 5: a row mutates the behaviour its name states):
- `provider/mod.rs:298`: the shared `refused` closure's `e.device.unwrap_or(0)`. It is the only place a spec, serial or front-end-read refusal gets its device. Mutant `at_device(n, 0, &e.message)`: `ur_05_a_device_spec_refusal_names_the_device` kills it (it asserts the `device 1:` prefix), but no row records that. N8B4B-12 covers only the separate `register_serial` mapping.
- `provider/mod.rs:349-352`: rows `i`'s `args`, `serial` and `sources` from index `i`. Only `subdev_spec` has a row (N8B4B-9). `devices[i]` → `devices[0]` and `serials[i]` → `serials[0]` are killed by `ur_05_two_devices_open_as_a_chain` / `_distributor` (they compare per row), but they have no row. The plan named "rows that copy device 0's values" as a risk.
Two or three small rows would do.

## Notes

- **n1. Test comment overstates which pairs a device-0-only Provider would accept** (`tests/fake.rs:578-580`): "would call `internal`/`gpsdo` `Arbitrary` against an Authority's `Arbitrary` and accept it too". The epoch's `set_by` joins the `args` (`authority.rs:352-358`), so a Provider computing from `devices[..1]` has `…:a` against the Authority's `…:a;b`, and all nine pairs are refused. The test is stronger than its comment says; only the comment is wrong.
- **n2. `refused` names device 0 for an unstamped error** (`provider/mod.rs:298`, `unwrap_or(0)`). At N ≥ 2, a `Bundle`-own refusal (device `None`, e.g. `UR-2: no rx channel …`) would read `device 0: …`. This is unreachable today: the map is built from the same elements the front-end loop walks, and `serial_of` and `set_subdev_spec_of` always stamp. Leaving the text without a prefix when `e.device` is `None` would be more honest. Not required.
- **n3. Declared deviation, map only for a direction with elements: accepted.** At N = 1 an empty direction keeps the leaf's count as before. At N = 2 an empty direction is laid end to end. Nothing addresses it (`Description::stream_count` is 0, and `Bundle::channels` has no production caller other than leaf `describe`, which reads leaves). The spec (`design/18:162` "the channel map of each direction with elements") matches the code.
- **n4. Map and counts are two representations** (`bundle.rs:23-26`). With a map, routing ignores `counts`, and `set_channel_map` does not check that a position's rank is below its leaf's count. `from_binding` keeps them consistent: each device's spec is its own elements, and H1 has UHD refuse a spec with fewer channels. Likewise `channels()` counts a position whose device is not held (`bundle.rs:295-300`), which UR-2a states. No reachable inconsistency; worth one line if 4e's reopen ever reuses a `Bundle` across two `from_binding`s (a stale map on a direction that became empty). Today the server builds a fresh `Bundle` per open.
- **n5. Declared: `UhdRadio.clock_source` is device 0's until 4d** (`provider/mod.rs:214`), and `write_sections` still writes `rates_checked` into row 0 only (`provider/mod.rs:560`). UR-30's new "each row from its own device" is therefore not yet true of `rates_checked` at N = 2, and `arm` and the poll check only device 0's lock. Only tests reach N = 2 before 4e, and 8b-4 lands squashed, so this is acceptable. Carry it as a check item into 4d's review.
- **n6. Declared: two N = 2 Run tests take ~19 s.** They run on the manual clock (no wall-clock oracle). Ten Runs through the one-edge procedure explain the time. Acceptable.
- **n7. Declared: `register_serial` returns `String` (no `reserve_serials`) and no `ur_05_the_n1_texts_are_unchanged`: both accepted.** The reservation was dropped by plan-dispositions-2. The N = 1 texts are pinned by exact-string asserts that already exist: the front-end texts at `tests/fake.rs:469-482` (no ` (device 0)`), the held-serial text in `ur_05_a_second_binding_of_one_serial_is_refused`, the spec refusal in `ur_05_a_device_spec_refusal_names_the_device`'s second half, and `ur_05_at_device_leaves_one_device_texts_alone` (4a).

## Carried check items from 4a

- RM-28's "the UHD Module gives its device count" (`design/07-radio-model.md:305`) is now true: `provider/mod.rs:296` calls `from_selector_with(&binding.selector, n)`. N8B4B-14 is killed by the exact text of `ur_05_a_layout_timekeeper_past_the_args_is_refused`.
- UR-5's table and selector text (`design/18:160-181`) say what `from_binding` accepts after 4b: lists of N, the follower rule, `from_selector_with`, and per-device spec, serial and front-end checks. The one sentence that still describes the server (`:161`, "the server's catalogue calls `one_device` … until it opens several devices") is true of the code and is 4e's to change. m1 and m2 are the two stale spots.

## Spec format (AGENTS §2)

UR-2a is one topic with an indented `*Test:*` line, and every test it names exists. UR-5's additions are normative with no history, and the new test names in its `*Test:*` paragraph and in the table rows `:630-631` exist in `tests/fake.rs`. The UR-6 and UR-30 `*Test:*` additions name real tests. The rationale and history are in the *Changes* row (`:1031`). I did not run `rules.py`.

## Mutation rows

New rows N8B4B-1…15 each mutate what their names state, and their named filters would fail. I checked each against the test's asserts:
- 1 / 2 / 11: the routing test distinguishes end to end, local = position, and count 0.
- 3: device 1's log.
- 4 / 9: per-device spec and row.
- 5: transmit reversed in the interleaved test.
- 6: exact text and `calls() == ["serial"]`.
- 7: the follower serial alone is admitted under the mutant, so `.err().unwrap()` panics.
- 8: device 0's calls are `["serial"]`.
- 10: the mirror's exact text.
- 12 / 13: exact `device 1` texts.
- 14: the exact text.
- 15: a device-0 epoch with `set_by …:a` refuses all nine.

The 14 retargets (J36, J66, P284, P287, P289, P291, P297, P298, P300, P302, P330, P332, N8B2B-11, N8B2C-2) keep their N = 1 programs: J36 and J66 rebuild the old single-device epoch from `devices[0]`, and P298 keys by the `Bundle` pointer, which would also wrongly collide two devices of one radio. All were killed in the full run. Gaps: m4.

## My failure scenarios and verdicts

1. **Interleaved receive layout routed end to end** (`rx: ["1:A", "0:B"]` → position 0 to device 0). Covered: `ur_05_an_interleaved_layout_is_applied_by_the_map` (`channel_device`, `rates` reached fake 1, front-end mismatch naming device 1) and the `Bundle` unit test with `[1, 0, 0]`. Rows N8B4B-1 and -13.
2. **Local channel = global position** (device 0's second position sent to local 2). Covered: the unit test's `(2, 0, 1)` row. N8B4B-2.
3. **Transmit map taken from receive, or rank counted across both directions.** Covered: the interleaved test lays transmit the other way round. N8B4B-5. Separate per-direction maps make a cross-direction rank structurally impossible (`bundle.rs:226-227` slices one direction's map).
4. **A device with no channels in one direction given a spec or a phantom channel.** Covered: `ur_05_two_devices_open_as_a_chain` (`tx: null` on both) and `ur_05_a_reference_only_device_is_admitted` (device 0: `calls() == ["serial"]`). N8B4B-8 and P287. A phantom end-to-end channel on an empty direction at N = 2 is unaddressed by any caller (n3).
5. **A stream spanning devices through the map.** Covered: the unit test (`rx_open(1, &[0, 1])` refused, no leaf call, nothing remembered). RM-39 refuses it earlier at `coerce` (4a).
6. **A write before the serial or distinct-serial refusal.** Covered: `ur_05_two_elements_naming_one_device_are_refused_before_a_write` (both fakes' calls are `["serial"]`), `ur_05_a_serial_read_that_fails_refuses` (N = 1), and P302 and N8B4B-6. The mirror refuses before any device call (`ur_05_a_bundle_of_another_length_is_refused` asserts empty logs).
7. **Serial guard released early or held for device 0 only.** Covered: `ur_05_every_device_of_a_live_radio_holds_its_serial` (follower alone refused while live, admitted after drop; swapped pair named `device 0`). N8B4B-7. A partial registration is released when `collect` drops the earlier `Ok` guards: covered by `ur_05_a_serial_held_by_another_instance_names_the_device`.
8. **A device-specific refusal naming the wrong device.**
   - Spec refusal: covered (`device 1:`).
   - Held serial: covered (N8B4B-12).
   - Front-end mismatch: covered (N8B4B-13).
   - Serial read failure at N = 2: uncovered but correct by construction (`serial_of` stamps `i`). No row for the shared closure (m4).
   - Unstamped `Bundle` error named device 0: unreachable (n2).
9. **Manifest rows copying device 0's values** (`args`, `serial`, `subdev_spec`, `sources`, channel counts). Covered: per-row asserts in the chain and distributor tests, and `ur_30_the_device_rows_are_filled_for_every_device` (`rx_channels` 2 and 1 from each leaf's `describe`). Rowed only for `subdev_spec` (m4). `rates_checked` stays row 0 at cleanup until 4d (n5).
10. **One-device behaviour changed.** Impossible or covered:
    - At N = 1, `own` holds every element, so the markups and order are unchanged.
    - The map `[0; k]` gives rank = position.
    - `at_device(1, …)` leaves texts alone, and the front-end ` (device i)` suffix appears only when `n > 1`.
    - The singular `set_subdev_spec` is now `set_subdev_spec_of(only)` with the same calls and count re-read (the existing `bundle_rereads_…` test).
    - Exact N = 1 texts are pinned (n7). The full lists pass.
11. **The Provider's epoch read from device 0 alone at N = 2.** Covered: nine accepted Runs (n1 on the comment). N8B4B-15, J36 and J66.
12. **Master clock of device 1 different and unchecked.** Impossible: `Bundle::new` refuses leaves whose master clocks differ, so `master_clock_rate()` of leaf 0 is every leaf's.
13. **The map left stale on a `Bundle` reused by a second `from_binding`.** Not reachable today: the server builds a fresh `Bundle` per open, and the bench helpers wrap a fresh `Bundle::one` per Run. Watch it in 4e's reopen (n4).
14. **`TxReport.channel` misread as an instance channel through the map.** Impossible: the channel is the streamer-relative index (`core.rs:1338` `expected = 0..channels.len()`, `tx.rs:372`), so no translation is needed. The plan's "TxReport channel positions" assert has nothing to observe.

---- terra-4b.md

**Review result: two minor findings; no major production-code defect found.** The requested construction, routing, serial-guard, Manifest, and epoch paths are consistent with the code I inspected.

1. **Minor — the channel-count mutation does not introduce the behavior its name claims.** mutations.json (`plan/maintenance/tools/mutations.json:36526`) names `N8B4B-11` as returning the leaves’ channel count when a map exists, but its replacement returns `0`. The named test kills that mutant, but the row does not demonstrate that it would catch the stated regression. Retarget it to return the sum of the leaf counts; the TX case in `bundle_set_channel_map_routes_by_the_layout` has two mapped positions versus three leaf channels.

2. **Minor — the length-check mutant is killed by an indexing panic before the refusal is checked.** fake.rs (`crates/ezsdr-radio-uhd/tests/fake.rs:6731`) tests a two-device binding with a one-leaf Bundle first. With `N8B4B-10`, removing the length check reaches `serial_of(1)` and panics, so the test fails before checking the case with an extra leaf. Put the extra-leaf case first or test it separately: without the check, that case can proceed, allowing the assertion to demonstrate that the intended refusal is required.

The retained mutation log reports all 15 new rows and all 14 retargeted rows killed. Those are recorded results, not a run I performed; the two qualifications above apply to what the kills establish. The full recorded run finished **4026/4027**, with the previously known `phase7/G09` listed as not passed. I did not run a build, tests, or mutation jobs.

The declared deviations are reasonable for this sub-step: leaving an empty direction unmapped preserves the existing one-device behavior, and the layout exposes no channels in that direction; the changed `register_serial` signature retains per-device guards and releases collected guards on failure; existing one-device refusal tests cover the unchanged texts; device 0’s `clock_source` is explicitly transitional until 4d; and the two longer epoch Run tests exercise the actual prepare boundary. The 4a carryovers also check out: RM-28’s parser-count statement is implemented by `from_selector_with(..., n)`, and UR-5 describes `from_binding` accepting the device list while the server still uses `one_device`. There is no 4b diff in `design/07-radio-model.md`. I found no additional false changed sentence in `design/18-uhd-radio.md` or new maintainability issue requiring a separate finding.

My failure scenarios and verdicts:

- **Wrong leaf or local channel, including interleaved RX/TX:** covered by bundle routing tests (`crates/ezsdr-radio-uhd/src/bundle.rs:1383`) and the interleaved provider test (`crates/ezsdr-radio-uhd/tests/fake.rs:6619`).
- **Empty direction or reference-only device gets unintended configuration:** covered by the existing empty-direction test and reference-only test (`crates/ezsdr-radio-uhd/tests/fake.rs:6649`). An unset direction retains the concatenated leaf map, but no layout channel can select it.
- **Write before a serial or length refusal:** serial ordering is covered by the duplicate-serial test; length ordering is asserted in the length test, with the mutation qualification above.
- **Serial held for only one device, released early, or leaked on partial registration:** covered by the live-radio and held-follower tests (`crates/ezsdr-radio-uhd/tests/fake.rs:6675`), plus the existing cleanup and failed-binding tests.
- **Refusal names the wrong device:** covered for a held follower serial, a follower’s subdevice refusal, and a front-end mismatch by the tests beginning at fake.rs:6619 (`crates/ezsdr-radio-uhd/tests/fake.rs:6619`).
- **Manifest rows copy device 0:** covered by the chain and per-device row tests at fake.rs:6571 (`crates/ezsdr-radio-uhd/tests/fake.rs:6571`).
- **One-device behavior changes:** the existing refusal and empty-direction tests cover the paths changed here; the intentionally changed epoch rule was already introduced in 4a.
- **Wrong list length or partial setup leaks a guard:** covered by the length and held-follower tests, subject to the length-mutant qualification above.

---- terra-4c.md

**Verdict: fix findings 1–3 before accepting 4c.** The tests give useful coverage of mapped delivery and per-device starts, but three assertions do not establish the behavior their tests claim.

**Major**

1. **The no-PPS test bypasses the binding assembly path.** In fake.rs (`crates/ezsdr-radio-uhd/tests/fake.rs:6889`), the test constructs `DeviceAuthority` directly. A server or assembly implementation could pass only device 0 to the Authority; a follower with no PPS would then be ignored and the binding would be accepted, while this test would still pass. The plan calls for refusal through the new connection path. Exercise that path with an error-returning assembly fixture and assert that it reports device 1.

2. **Call order does not prove both arms target one PPS edge.** assert_one_edge (`crates/ezsdr-radio-uhd/tests/fake.rs:6768`) records neither arm times nor their arguments. For example, an implementation could arm device 0, wait one edge, and arm device 1 for the following edge with its set value adjusted by one second. The call list is still `0, 1`, and the resulting clocks can agree, so zero time deltas do not independently prove one edge. Record the manual-clock instant and set value for each arm, then assert they fall between the same two PPS edges and use the required value. This affects the chain, distributor and reference-only tests.

3. **The capture time is converted using a clock without checking that the capture belongs to it.** In fake.rs (`crates/ezsdr-radio-uhd/tests/fake.rs:6828`), the test finds the SampleClock by stream but reads `map.first` in `map.domain`, then applies the selected clock’s origin and ratio without comparing their domain IDs. If stream 1’s blocks are incorrectly tagged with stream 0’s SampleClock, the first index can still be zero and the calculation can still equal T0. Assert that `map.domain` is the selected SampleClock’s domain, and check its full rational ratio.

**Minor**

4. **The chain and distributor tests do not verify source values.** Tagged::set_sources (`crates/ezsdr-radio-uhd/tests/common/two.rs:72`) logs only the method name, and the fake accepts the source arguments. An implementation that calls both devices in order but supplies `internal/internal` to the follower can pass. Assert each fake’s recorded `set_sources` arguments as well as their shared order.

5. **The refusal assertion covers three calls, not every device call.** fake.rs (`crates/ezsdr-radio-uhd/tests/fake.rs:6870`) checks `apply`, `rx_open` and `tx_open`, which matches the detailed test-plan row. It would not detect another device call made during validation. The spec’s “no device asked” wording is broader; either check the call-log delta across validation or narrow that wording to the three calls actually checked.

**Notes**

- The sample markers distinguish the fake that returned each sample, and the capture checks inspect every sample. They are a reasonable substitute for tones for device-routing coverage; they do not independently identify a channel within one device. The interleaved test also verifies the local channel passed to each open.
- The forwarding macro forwards the current `Device` methods and arguments faithfully, apart from the intentional logging and sample marking. Its upkeep risk is that a future trait method with a default could be omitted silently; a required method would cause a compile error.
- The valid same-device RM-39 case checks both captured channels. The direct no-PPS deviation is insufficient for the planned integration check, as described in finding 1. The shared call log establishes order, but not edge identity.
- N8B4C-1–3 (`plan/maintenance/tools/mutations.json:36596`) mutate the behavior their names describe. The recorded mutation log (`4c-mutate-all.log:6539`) reports all three killed; I did not rerun them, and the summary does not establish the precise assertion that killed each row.
- The diff also updates test references in two design files; it is not exclusively test files. I made no edits or builds.

**Scenario verdicts**

| Wrong implementation | Verdict |
|---|---|
| Start sent only to one device | Caught by the capture and per-device start assertions. |
| Stream served by the wrong device, map omitted, or one device’s samples duplicated into both captures | Caught by the device markers and interleaved layout test. |
| Time set only on device 0 | Caught by the required arm list; N8B4C-3 is recorded killed. |
| Device call before validation refusal | The three specified `apply`/open calls are caught; other calls are not. |
| Follower without PPS accepted or wrong device named | Caught by the direct Authority test, but not through binding assembly. |
| Raw sample index compared to root time | The test performs a conversion, but does not establish that the capture uses the selected SampleClock. |
| Different PPS edges or incorrect chain/distributor setup | Reversed call order is caught; source arguments and edge identity are not fully observed. |

---- terra-4c-recheck.md

**The fix closes three findings fully, one within the test-helper scope, and one only partially.** I found one remaining minor coverage gap and one limitation in the edge observation.

### Minor findings

1. **The validation check still cannot detect every device call.** fake.rs:6866 (`crates/ezsdr-radio-uhd/tests/fake.rs:6866`) compares `FakeDevice::calls()` before and after validation, but that log omits methods including `channels`, `front_end`, and `master_clock_rate` (device.rs:1613 (`crates/ezsdr-radio-uhd/src/device.rs:1613`)). A validation implementation could call `channels()` and then return the expected RM-39 refusal; the log would remain unchanged and the test would pass. Finding 5 is therefore **partially closed**: calls the fake logs are covered, but “no device was called” is not established.

2. **The recorded arm instants are just before the fake receives the arms.** two.rs:80 (`crates/ezsdr-radio-uhd/tests/common/two.rs:80`) samples the manual clock before calling the inner fake, which samples it again when assigning the edge (device.rs:1843 (`crates/ezsdr-radio-uhd/src/device.rs:1843`)). The manual clock can advance when no participant is busy (host.rs:121 (`crates/ezsdr-radio-uhd/src/host.rs:121`)). Thus, if the second call crosses an edge between those two reads, equal recorded integer seconds alone do not prove that the fake assigned both arms to the same edge. For the default fakes, PPS edges are whole manual-clock seconds and an arm at an edge targets the following edge, so comparing the **actual arm instants** by `as_secs()` would establish the intended interval. The additional zero-value and time-check assertions constrain the result, but do not make the recorded instant itself exact.

### Finding dispositions and notes

- **Finding 1 — closed for the adopted 4c scope.** The no-PPS test now goes through try_assembly_on (`crates/ezsdr-radio-uhd/tests/common/mod.rs:454`), which passes the binding’s full device list and bundle to the Authority, and requires a refusal naming device 1. It tests the test assembly helper; the production server assembly remains the explicitly deferred 4e path.
- **Finding 2 — substantially closed, with the timing-observation limitation above.** The test checks both arm calls, their order, and zero for each argument. Zero is the required set value (set_time.rs:31 (`crates/ezsdr-radio-uhd/src/set_time.rs:31`)); a compensating nonzero value is rejected.
- **Finding 3 — closed.** fake.rs:6833 (`crates/ezsdr-radio-uhd/tests/fake.rs:6833`) checks the full rational ratio and that the capture map uses the selected stream’s SampleClock before converting its first timestamp.
- **Finding 4 — closed.** fake.rs:6770 (`crates/ezsdr-radio-uhd/tests/fake.rs:6770`) checks each fake’s source arguments as well as the existing order.
- I found no other weakening in the fix diff. N8B4C-1–3 (`plan/maintenance/tools/mutations.json:36596`) still target the behaviors their names describe. The earlier recorded run reports all three killed; I did not rerun mutation or builds.

**Scenario verdicts**

| Wrong implementation | Verdict |
|---|---|
| Device 1 arms one edge later with a compensating value | Rejected by the zero-value assertion; the recorded-time check has the boundary limitation above. |
| Capture blocks use another stream’s SampleClock | Rejected by the domain assertion. |
| Follower receives wrong sources | Rejected by the per-device source assertions. |
| A device call occurs during Spec validation | Logged calls are detected; unlogged calls such as `channels()` can pass. |
| Assembly gives the Authority device 0 only | Rejected when this occurs in the tested assembly helper; production server assembly is outside this test’s scope. |

---- opus-4d.md

# 8b-4d review (Opus, read-only) — `129ccb79` on `work/8b4`, diff `HEAD~1..HEAD`

Verdict: **one major (a test gap at the production wiring), eight minors, several notes.** The production logic of 4d is correct as far as I can tell: I found no wrong behaviour in the code as committed. All 19 new rows and the re-anchored rows mutate what their names say. Each is killed by its named test (`4d-mutate-all.log`: 4050/4051, only `phase7/G09`). The full `ezsdr-radio-uhd` lib suite passed twice at `--test-threads 16` (998/998, built into `Ez-SDRv4-review`, which did not exist before the build). The 4d tests passed 3/3 when run on their own.

My scenarios were written from the purpose and the production diff before I read the tests and the plan. They are at the end, each with its verdict.

---

## Major

### M1 — The N ≥ 2 poll reaches production only through `start()`, and no test observes that path at N ≥ 2

`crates/ezsdr-radio-uhd/src/provider/mod.rs:783` is the only production place that builds uhd-control:
`Control::new(core.clone(), actions, config, self.monitored(), start)`. Every N ≥ 2 poll test builds its own `Control` and calls `poll()` directly:
- `poll_rig`/`control_monitoring` (`control.rs:799-821`, `:2111-2121`) takes a hand-written `Vec<bool>`;
- `control_over(&rig.core, rig.radio.monitored())` (`mod.rs` tests, used by `ur_29_a_loss_on_device_1_…` and `ur_29_a_lost_reference_only_source_ends_the_radio`) calls `monitored()` itself.

No N = 2 test goes through `arm` → `start` and waits for the real `run()` loop to reach device 1. I searched `tests/fake.rs` for `two_devices_*`/`ur_*two*` tests with `Unlocked`, `LostOnCall("time_now"`, `TimeReadFailsFor` or `Unreachable` after line 6500, and the `mod.rs` tests for `two_rig(` followed by `.start(`. I found none (`fake.rs:13515` is the Authority's `time_now`, not the poll). The N = 1 end-to-end tests (`ur_27_a_lost_reference_is_clock_lost`, `ur_29_a_lost_device_is_found_while_idle`) cannot tell a list of one from a list of N.

This also answers the declared deviation. The poll tests observe `Poller` and `check_device` correctly. They do not observe the real uhd-control loop at N ≥ 2: not that `run()` reaches device N−1, and not where the first turn falls relative to `start`.

Counterexample. The mutant below survives every test, I believe; no N = 2 test reaches it:
```
// mod.rs:783
let control = Control::new(core.clone(), actions, config, self.monitored()[..1].to_vec(), start);
// Session on two fakes, chain [internal, external], device 1 FakeFault::Unlocked(300 ms) (or LostOnCall("time_now", 0) with no stream on device 1)
connect; start; run 2 s
=> expected: one radio.CLOCK_LOST and a timing clock_lost {device: 1} (or DEVICE_LOST "device 1: …")
=> observed under the mutant: nothing. Poller::new(_, 1) polls device 0 alone every 500 ms; device 1's reference and time are never read
```
This is the scenario "a poll that never reaches device N−1", in the code users run. UR-14, UR-27 and UR-29 ("each device's every 500 ms … or one no layout element names") would then be false with every test green.

Fix: add one end-to-end test on the two-fake Session rig (`tests/common/two.rs`), chain `[internal, external]`, with device 1 `FakeFault::Unlocked(..)`. Assert one `clock_lost` row `{device: 1}` and `Stopped { policy { CLOCK_LOST } }`. A second case, a follower that carries no stream and whose `time_now` is lost, would cover the idle half of UR-29. Add one row that mutates the `start()` argument, killed by that test. Mechanism: none (a missing test; production is right today).

---

## Minor

**m1 — The "monitored" decision exists twice** (`mod.rs:552` `monitored()` and `mod.rs:701` `arm`'s `.filter(|(_, source)| *source != "internal")`). `monitored()`'s doc says it decides "whether each device's reference is checked at `arm` and polled", but `arm` does not call it. Rows N8B4D-5 and N8B4D-6 mutate the two copies separately. Concrete risk: if the rule changes (for example, `gpsdo` counted as the device's own reference), one copy can change without the other. Then `arm` refuses a device the poll never watches, or the reverse. Fix: `for (i, _) in self.monitored().iter().enumerate().filter(|(_, m)| **m)`, with `clock_sources[i]` for the text. Retarget N8B4D-6 onto that call, or retire it with N8B4D-5 killing both.

**m2 — The 25 ms rounding in the N = 2 and N = 1 poll tests absorbs real time, including the rig's own construction.** `poll_rig` builds the clock with no participant, so it runs at real speed between `advance_for_test` calls (`host.rs:123-131`, M5). `poll_reads` (`control.rs:2129-2131`) rounds absolute instants since the clock's origin to 50 ms. The real time spent building the Core, the `Bundle` and the `Control` before the first step therefore counts against the 25 ms tolerance. So does the real time between steps. Under heavy load (a 2-CPU mutation shard, 16 test threads), `ur_27_the_poll_alternates_devices_each_every_500_ms` and `ur_27_n1_polls_every_500_ms_as_before` can fail on correct code. The check only fails the wrong way: it can never pass wrong code. It passed twice under `--test-threads 16`, and it passed in the full mutation run. Cheaper and exact: keep the instants relative to `Poller::new`'s reading (read `core.device.host().now()` right after `poll_rig`). Or assert the step index at which each read happened (push the step number from `poll_at`) instead of clock instants. Either way, the expectation does not depend on real time.

**m3 — The `time_read_failed` row's `device` field is not in any rule.** UR-27 now states `ref_locked_failed {device, error}` (`design/18-uhd-radio.md` UR-27). The `time_read_failed {device, error}` row appears only in the *Changes* row (`:1035`). UR-29's text names the count but not the row. By rule format the Changes table records history and states no rule. Add to UR-29: "each failed read is recorded as `timing { time_read_failed, device, error }`". The N8B4D-10 test already pins it.

**m4 — UR-16's tests are listed under UR-29's `*Test:*`.** The last paragraph of UR-29 ends "and the stop's stages by `ur_16_stop_joins_every_transmit_of_both_devices_before_any_receive` and `ur_16_two_devices_share_one_second_per_stop_stage`". The stage order and the shared 1 s are UR-16's rule ("`stop` joins in three stages … share 1 s"). Move the two names to UR-16's *Test:* "the stages by …" list.

**m5 — The order "store the rate outcome before releasing the gate" is pinned only by chance.** `core.rs:1184-1186` stores `rates[device][dir]` and then calls `drop(device_gate)`; the old code did the reverse. Under the old order, owner B can take the gate after A's drop and before A's store, find `None` and read again. `ur_13_two_owners_of_one_device_compare_once` kills that order only when B wins the race in that window, and no row covers it. N8B4D-8 covers the missing re-check, not the order. This is minor because the current code is right and the spec says "read once". Either add a row (`lock(&self.rates)…= Some(outcome.clone()); drop(device_gate);` swapped) and report its kill rate over 20 runs, or say in the dispositions that the order is pinned by inspection only.

**m6 — `RecSpy` lost its doc comment** (`bundle.rs:446-452`). `TimedLog` was inserted between `RecSpy`'s three doc lines and `pub(crate) struct RecSpy`. The doc comment now covers the type alias: `TimedLog`'s doc reads "One leaf of a test `Bundle`: every `Device` method appends …" followed by its own line, and `RecSpy` has none. Move the alias above the doc block.

**m7 — The `ur_22_a_follower_transmit_flush_…` test does not include the plan's "older ACK" case** (plan §4d row, Sol M8: "an older ACK (tick below B's floor from an earlier attempt), then a fresh ACK"). Its negative case uses a raised `not_before`, which tests the other term of the floor. A follower ACK below *device 1's own* time read is not shown to be refused. A mutant that drops the time term is still killed by the N = 1 `ur_75_an_ack_older_than_the_floor_is_not_this_attempts`, so the gap is narrow. This deviation is not declared, though; either declare it or add the case.

**m8 — `ur_29_a_loss_on_device_1_ends_both_devices_streams_and_cleans_both_leaves` calls `core.publish_loss` directly.** The plan has device B's `rx_recv` return lost. The route from the owner (`rx_recv` → `Bundle::stamp_error` → `mark_lost` → publication) is not exercised at the Provider level at N = 2. `bundle_errors_carry_the_failing_handle_through_publication` and the 4c tests cover pieces of it. The deviation is not declared; declare it, or drive it through `rx.receive(RxRecv::Failed(lost))` on a stream of device 1.

---

## Notes

- **n1 (outside 4d's scope, the race exists before 4d):** a poll can call a leaf after another owner publishes a loss. `poll()` checks `is_lost()` once (`control.rs:290`). Then `ref_locked_of(d)` and `time_now_of(d)` are called with no lifecycle gate and no re-check between them (`control.rs:690`, `:712`). `UhdDevice::mark_lost` only sets a flag (`uhd.rs:1179-1181`), and `UhdDevice::ref_locked` still calls UHD (`uhd.rs:900-906`). The sequence: control passes `is_lost()`, uhd-rx publishes the loss of device 1, control reads device 1 → a UHD call on a dead link, which can block up to UHD's timeouts until the control stage's 1 s detaches it. This was the same at N = 1, and 4d does not widen the window. N = 2 adds the same window for every device. UR-29's "stop using the device" and UR-16's "no new device call is initiated once their owners see the loss" are a little stronger than the code. I would file it as an issue (or put it in the Phase-8-end review) rather than fix it in 4d.
- **n2:** `check_rates` and `t3_floor` fall back to device 0 when a lookup fails (`channel_device(..).unwrap_or(0)` at `core.rs:1164`, `stream_device(..).unwrap_or(0)` at `core.rs:1306`). In production neither fallback is reachable: `check_opened` runs only after a successful open on that channel, and `t3_floor` runs right after `open_device_locked`. But an invalid `chan` would store `"UR-13: UR-2: no rx channel …"` in device 0's slot and refuse device 0's later opens. The old one-slot-per-direction code had the same effect. An `expect` would make the fallback visible. Minor at most.
- **n3:** nothing checks that `monitored.len()` equals `core.device.len()` in `Control::new` (`control.rs:267-268`). In production the lengths agree (`clock_sources` comes from `devices`), but several unit rigs on a two-leaf `Bundle` pass `vec![false]` and poll device 0 alone. A `debug_assert_eq!` would catch a future mismatch. `Poller::new`'s `count.max(1)` guards a zero count that cannot occur.
- **n4:** the `radio.CLOCK_LOST` payload names no device (O5 decided, test-plan §8/§9 lists it for KL). At N = 2, a Policy that continues on `CLOCK_LOST` sees two identical events; only the Manifest's `timing` rows tell the devices apart. This is the owner's call. It is already listed; I mention it only so the landing's KL text covers it.
- **n5:** the recovery half of `ur_29_device_0_successes_do_not_reset_device_1_failing_count` (`control.rs` tests, "Recovery: …") cannot fail. After one failed read, every later read succeeds, so no failing read is left to trigger the loss check under any mutant. `ur_29_a_success_resets_only_its_own_device` carries the reset. Either drop the second half or make it fail again after the success, as the other test does.
- **n6:** the two N = 2 stop tests (`ur_16_stop_joins_every_transmit_of_both_devices_before_any_receive`, `ur_16_two_devices_share_one_second_per_stop_stage`) duplicate `ur_16_a_transmit_stage_of_stuck_threads_takes_one_bound` and the stage-order test on a different rig. The production stop has no per-device path: its stages are stream-indexed (UR-16). So these tests are pins that no plausible mutant separates from the N = 1 tests. The plan asked for them (D-2/D-6), which is acceptable. On the declared deviation: the stub threads and `JoinSeam` observe the real join order, because the order lives in `stop`, not in the threads. "A thread blocked in a leaf call" would add only the leaf, which the stage does not read.
- **n7:** `poll_at`'s doc names an `at_ms` parameter that does not exist (`control.rs:2122`). Its `step` accumulator is used only in one message. Small cleanup: `ur_29_*` repeats `DeviceError { lost: false, message: "a read failed" … }` three times next to the `fail_time_reads` helper.
- **n8:** the R2 fix in `tests/common/two.rs`/`fake.rs:6779` brackets the fake's arm between a before reading and an after reading, and requires all four readings to fall in one second. This holds whenever the fake's own instant holds, and is slightly stricter: a call that straddles a second boundary fails it. That is acceptable; it differs a little from the disposition's "the fake's own record".
- **n9:** row N8B4D-12's anchor carries `pub fn close_device` as context (maintainability 5). `self.close_device(dir, k);` alone is not unique, so the context is justified.

## Spec text (UR-13, UR-14, UR-22, UR-27, UR-29, UR-30)

The texts match the code: the per-device `arm` check in `args` order, stopping at the first refusal; the N-dependent refusal texts (N = 1 text unchanged); rates compared per (device, direction), re-taken under the lifecycle gate; one turn every `CHECK/N` from `start`, no catch-up; `clock_lost` per device; the failing count per device; the T3 floor read from the stream's own device; `rates_checked` per row, mismatch included. Exceptions: m3 (the `time_read_failed` row's shape is only in *Changes*) and m4 (UR-16 tests under UR-29). Rule format is otherwise kept: indented *Test:* lines with real names, and no rationale in the rule text. UR-14's "so that each device is polled every 500 ms" is the nominal period, which turns that wake late lengthen. That was already true at N = 1.

## Rows

| Row | Mutates what its name says | Killed by named test (reasoning; the full run confirms) |
|---|---|---|
| N8B4D-1 `check_device(0)` | yes | alternates: device 0 read every turn |
| N8B4D-2 period `CHECK` | yes | `poller_due_instants` N = 2 |
| N8B4D-3 `watch[0]` count and reset | yes | device 0's success at 750/1250 clears device 1's count → no loss at 1500 |
| N8B4D-4 `watch[0].clock_lost` | yes | device 1 never reported → 1 event, not 2 |
| N8B4D-5 `monitored` from device 0 | yes | `[false, false]` ≠ `[false, true]` |
| N8B4D-6 `arm` gated by device 0 | yes | chain → no check → `unwrap_err` panics |
| N8B4D-7 `device = 0` | yes | device 1's rates never read |
| N8B4D-8 no re-check under the gate | yes | barrier → 2 reads (deterministic: both pass the pre-gate lookup before either reads) |
| N8B4D-9 row from device 0 | yes | row 1 `tx: true` |
| N8B4D-10 / -14 no `device` | yes | `null` ≠ 1 |
| N8B4D-11 floor from device 0 | yes | device 0 at 1 000 000 → three refused attempts → `expect` panics |
| N8B4D-12 close every open streamer | yes | device 0 `rx_close` 1 ≠ 0 |
| N8B4D-13 lost read cached | yes | `rates_checked_of(1, Rx)` true |
| N8B4D-15/16/17 | yes | `poller_due_instants` (cursor, catch-up, `<=` at 600 ms) |
| N8B4D-18/19 | yes | N = 1 text at N = 2 |
| P295, P331, N8B2C-4/11/12/17, U27, U43, B39, B40 | re-anchored onto the new text with the same program change | named N = 1 tests, unchanged |

Missing rows: the `start()` argument (M1); the order of the store and the gate's release (m5).

## Maintainability (what 4d introduces)

`Watch { monitored, clock_lost, failing_since }` keeps each device's lifecycle facts with the device, replacing three radio-wide fields. This is a real improvement against item 2. `Poller` is pure and small. Debts: m1 (a duplicated decision), m6 and n7 (docs), n3 (an unchecked length agreement). The test helpers (`poll_rig`, `two_rig`, `stage_rig_on`) keep each sequence and its assertions visible in the test.

---

## My failure scenarios (written before reading the tests and the plan) and verdicts

| # | Scenario | Verdict |
|---|---|---|
| 1 | One device's unlock sets the `clock_lost` flag that suppresses another's report | **Covered**: `ur_27_each_device_loses_its_clock_once`, N8B4D-4 |
| 2 | A device's successful time read resets another device's failing count | **Covered**: `ur_29_device_0_successes_…`, N8B4D-3 |
| 3 | A device's own success does not reset its count | **Covered**: `ur_29_a_success_resets_only_its_own_device`, B39 (N = 1) |
| 4 | The poll stays on one device / double-reads one / skips one | **Covered**: `poller_due_instants`, alternates, N8B4D-1/15 |
| 5 | A late loop bursts the missed turns | **Covered**: `poller_due_instants` "late", N8B4D-16 |
| 6 | The period stays 500 ms per turn at N ≥ 2, so each device is read every N × 500 ms | **Covered**: N8B4D-2 |
| 7 | The poll never reaches device N−1 (cursor wraps early) | **Covered** in `Poller` (N = 3 test) |
| 7b | The same in production: uhd-control is built with fewer flags than devices | **Uncovered**: M1 |
| 8 | Every device's monitoring follows device 0's `clock_source` (poll, or `arm`) | **Covered** for each copy (N8B4D-5, -6); the copies can drift apart: m1 |
| 9 | The rate outcome is cached per direction only (device 1 inherits device 0's pass) | **Covered**: N8B4D-7 |
| 10 | The rate outcome is cached across directions on one device | **Covered**: `ur_13_rates_are_read_once_…` asserts `rates rx 0` and `rates tx 0` on device 0 |
| 11 | A lost read is cached as an outcome | **Covered**: N8B4D-13 |
| 12 | Two owners racing read the set twice | **Covered** for the missing re-check (N8B4D-8); the store-after-release order is pinned only by chance: m5 |
| 13 | A mismatch closes the wrong device's streamer, or every streamer | **Covered**: N8B4D-12 (the close routes through `Bundle::close` by stream) |
| 14 | The T3 floor is read from device 0's clock | **Covered**: N8B4D-11, on the open and the reopen |
| 15 | The T3 floor is read while the stream is not registered on the `Bundle` (fallback to 0) | **Impossible** in production: `t3_floor` follows `open_device_locked` (`core.rs:1491-1493`); n2 |
| 16 | A leaf is called after a loss is published: `arm`, the rate read, `cleanup` | **Covered** by the N = 2 `arm`/rate/loss tests (`mark_lost` last on both fakes) |
| 16b | The same, from the poll | **Uncovered, outside 4d's scope** (n1) |
| 17 | One device's loss ends only its own streams / marks only its leaf | **Covered**: `ur_29_a_loss_on_device_1_…` (through `publish_loss` directly: m8); `Bundle::stamp_error` marks every leaf |
| 18 | A loss of a reference-only device is ignored | **Covered**: `ur_29_a_lost_reference_only_source_ends_the_radio` (via `poll()`; through `start()`: M1) |
| 19 | Stop joins per device, so N seconds per stage, or orders stages per device | **Impossible** by construction (the stages are stream-indexed); pinned by the two `ur_16_*` tests (n6) |
| 20 | `rates_checked` rows copy device 0's | **Covered**: N8B4D-9 |
| 21 | The `clock_lost`/`ref_locked_failed`/`time_read_failed` rows lack `device`, or name the wrong one | **Covered**: N8B2C-11, N8B4D-10/14; device 1 and device 2 named in the tests |
| 22 | N = 1 text or cadence changed | **Covered**: N = 1 texts are separate branches, killed by N8B4D-18/19 in the other direction; the N = 1 500 ms cadence by `ur_27_n1_polls_every_500_ms_as_before`. The only N = 1 change is an additive `device: 0` on the two rows (O5), plus the first turn now timed from `Control::new` in `start()`, not from `run()`'s first iteration (same instant up to thread spawn) |
| 23 | The silence loss names device 0 for a stream on device 1 | **Covered**: `ur_29_a_silent_stream_on_device_1_names_device_1_through_both_guards` (both strict guards at their boundary) |

Not checked: I did not build with `--features uhd`, and I did not run `rules.py`. Under real CPU contention, m2 is only an argument from the clock's rules (M5); I did not reproduce a failure.

---- terra-4d.md

**Review result: changes needed.** I found one loss-publication race and two material coverage gaps. The race existed before 4d, but the new per-device polling path carries it into the N-device case that this step is meant to pin.

**Major — a poll can call a leaf after another owner publishes loss.** In control.rs (`crates/ezsdr-radio-uhd/src/provider/control.rs:288`), the loss check precedes the whole poll; the reference and time reads at control.rs:688 (`crates/ezsdr-radio-uhd/src/provider/control.rs:688`) do not use the lifecycle gate. For example:

```text
control: sees !lost; starts device 1 ref_locked and blocks
RX:      publishes loss; marks both leaves lost
control: ref_locked returns; calls device 1 time_now
```

The final call reaches a leaf after loss publication. bundle.rs:189 (`crates/ezsdr-radio-uhd/src/bundle.rs:189`) forwards it directly. The new loss test checks gated RX admissions after publication, but does not exercise an in-flight poll (mod.rs:3003 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:3003`)). Add a deterministic race test covering the interval between the reference and time calls, and the interval after the poll’s initial loss check. The admission design must also preserve the stop bound when a hardware read blocks.

**Minor — the poll tests do not test the real loop or its start epoch.** `Control::new` starts the poller clock (control.rs:267 (`crates/ezsdr-radio-uhd/src/provider/control.rs:267`)), before RX and TX startup and before `uhd-control` is spawned (mod.rs:783 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:783`), mod.rs:835 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:835`)). Previously the timer began inside `run`. A delayed startup can therefore make the first poll immediate, including at N = 1. The new tests call `poll()` directly at chosen instants (control.rs:2122 (`crates/ezsdr-radio-uhd/src/provider/control.rs:2122`)); they would still pass if the real loop failed to call it, slept incorrectly, or began with an already-expired timer. Exercise `run` with the manual clock, including delayed startup and a late loop.

**Minor — UR-14 overstates the timing guarantee.** `design/18-uhd-radio.md:294` says each device is polled every 500 ms and the first turn occurs one period after start. The loop sleeps in 1 ms increments and `Poller` resets its deadline to the actual late turn; at N = 3 even ideal 1 ms loop turns produce 501 ms rotations, and scheduling or a slow read extends them. State the scheduling rule and its delays rather than an exact interval. The changed UR-13 and UR-14 paragraphs also remain multi-topic, lengthy rules rather than the short, single-topic format required for rewritten specs (`design/18-uhd-radio.md:290`).

**Minor — the T3 test does not provide the planned stale-ACK witness.** mod.rs:2968 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:2968`) demonstrates that a fresh follower ACK below device 0’s time succeeds and that an artificially high previous front refuses a later attempt. It does not inject the planned older ACK followed by a fresh one. Consequently it does not establish that an old acknowledgement below the follower’s own floor is rejected while a fresh one is accepted. Add those two distinguishable ACKs to the same attempt sequence.

**Notes**

- The two-device stop tests use the real `stop`/`join_stage` orchestration and observe enqueue and stage order through `JoinSeam` (mod.rs:3048 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:3048`)). Stub threads are sufficient to catch a per-device stage order and per-thread deadline in that machinery; they do not establish behavior of owners actually blocked inside leaf calls.
- The `[internal, external]` and `[external, external]` cases are appropriate for the admitted chain. The separate `monitored()` test catches the specified device-0-source mutation, though an end-to-end running-control test would also cover its wiring.
- The split silence cases exercise both strict guards and the device mapping (rx.rs:5887 (`crates/ezsdr-radio-uhd/src/provider/rx.rs:5887`)). The loss and stop pins passing on the prior implementation are appropriate as regression pins; they are not failing-first evidence.
- The requested mutation rows’ edits correspond to their stated mechanisms. The existing 4d mutation log (`4d-mutate-all.log`) reports the requested rows killed, including the retargeted N8B4D-1 and N8B4D-5. I did not rerun mutation or independently verify the log’s source revision. I ran no builds or tests.
- Per-device `Watch` keeps the three polling facts together; the rate cache is indexed by device and direction, with the second lookup under the lifecycle gate. I found no additional maintainability issue in those new structures.

My scenario verdicts, based on the tests and code inspected:

| Scenario | Verdict |
|---|---|
| One leaf’s clock-loss flag suppresses another’s event | **Covered:** the two unlocks produce two events and indexed rows (control.rs:2222 (`crates/ezsdr-radio-uhd/src/provider/control.rs:2222`)). |
| Another leaf’s success clears a failing-since count | **Covered:** alternating success and failure pins the follower’s loss deadline (control.rs:2281 (`crates/ezsdr-radio-uhd/src/provider/control.rs:2281`)). |
| Cursor skips or double-reads leaves, misses N−1, or catches up in a burst | **Covered for `Poller` and manually driven `poll`; uncovered for the real loop**, as above. |
| Monitoring derives all leaves from device 0 | **Covered in the source-selection helper and poll separately** (mod.rs:2842 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:2842`), control.rs:2240 (`crates/ezsdr-radio-uhd/src/provider/control.rs:2240`)); their running-loop wiring lacks an end-to-end pin. |
| Rate outcome leaks across devices/directions, is cached after loss, or is read twice by racing owners | **Covered** by the asymmetric, lost-read and barrier tests (mod.rs:2900 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:2900`), mod.rs:2939 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:2939`)). |
| Mismatch closes the wrong leaf | **Covered:** the test checks each fake’s open and close log (mod.rs:2888 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:2888`)). |
| T3 uses the wrong device clock | **Covered for a fresh ACK; stale-then-fresh sequence uncovered**, as above. |
| A call reaches a leaf after loss | **Uncovered and possible** in the control poll, as above. |
| Stop joins per device or spends N seconds per stage | **Covered at stop-stage orchestration** by the seam tests; blocked leaf calls are not exercised. |
| N = 1 behavior or text changes | **Partially covered:** the pure and manually driven poll retain a 500 ms period, and existing refusal tests protect text. The timer’s start epoch changed and is not covered. |

---- opus-4d-recheck.md

# 8b-4d fix re-check (Opus high, read-only): `98e17659` on `work/8b4`

Scope: the fix round `git diff HEAD~1..HEAD`, with the whole sub-step `HEAD~2..HEAD` read around it. Issue #129 is out of scope.

**Verdict: 1 major, 4 minors, 4 notes.** Every adopted finding is closed in substance. O-M1, T-m1, T-m3/O-m7, O-m1, O-m3, O-m4, O-m6 and O-m8 are closed as their dispositions describe. O-m5 is recorded as decided. The exception is O-m2, the poll tests' real-time dependence. The fix claims "the instants in `log` are exactly the test's", but the tests still depend on real time, and now with 1 ms of slack instead of 25 ms. I reproduced the failure on correct code (major M1 below). T-m2 is partly closed: see m1 and m2.

What I ran:
- A build into `~/.cache/cargo-target/Ez-SDRv4-review` with `CARGO_INCREMENTAL=0`. The directory did not exist before; it was a fresh build.
- `rules.py --base HEAD~2`: 0 problems.
- The full `ezsdr-radio-uhd` lib suite at `--test-threads 16`: 1001/1001 passed.
- `--test fake -- ur_27 ur_29 ur_14 two_devices`: 36/36 passed.
- The seven new or changed poll and loss tests: 35 runs. Then the two absolute-instant poll tests alone: 60 runs, in parallel with the full suite. Together, 2 failures on correct code (below).

I ran no mutation rows. `4d-mutate-all.log` (20:39) predates both commits, so the fix's rows N8B4D-6 (re-anchored), -20, -21 and -22 have not yet been run. My kill verdicts for them below are reasoned, not measured.

---

## Major

### M1: `ur_27_n1_polls_every_500_ms_as_before` and `ur_27_the_poll_alternates_devices_each_every_500_ms` fail on correct code whenever ≥ 1 ms of real time passes before the clock is held

Where:
- `crates/ezsdr-radio-uhd/src/provider/control.rs:2123-2124`: `HostClock::manual()`, then `clock.drive()`.
- `control.rs:2142-2143`: `reads()` reports absolute `at.as_millis()` since the clock's origin.
- The expectations are the absolute instants 250, 500, …

A manual clock with no participant runs at real speed (`host.rs:121-131`, M5). So the clock advances from `HostClock::manual()` until `drive()` registers the test thread. In that window, which is longer whenever the thread is preempted or the rig's construction lets it idle, the reading δ at which `Control::new` builds the poller (`control.rs:267`) is not 0. From then on every turn lands at exactly δ + k·250 ms, and `as_millis()` floors it to 250 only while δ < 1 ms. The 25 ms rounding that the fix removed used to absorb this. The fix moved the dependence from "under heavy load" to "any 1 ms hiccup", and the doc comment at `control.rs:2111` ("the instants in `log` are exactly the test's") is not true.

Observed on an almost idle host (load 0.02), correct code:
```
run of the 7 changed tests, 5 times:  1 failure, ur_27_the_poll_alternates_devices_each_every_500_ms (control.rs:2196)
the two tests alone, 60 times beside the full lib suite at --test-threads 16:  1 failure
  ur_27_n1_polls_every_500_ms_as_before (control.rs:2207):
  left:  [(501, "d0 ref_locked"), (501, "d0 time_now"), (1001, …), …, (2001, "d0 time_now")]
  right: [(500, "d0 ref_locked"), (500, "d0 time_now"), (1000, …), …, (2000, "d0 time_now")]
```
The minimal sequence is: `HostClock::manual()`, then the thread is descheduled for ≥ 1 ms, then `drive()`, `Control::new` (poller start = 1.x ms), then `step(250)` × 2. The read is logged at 501.x ms, which `as_millis` gives as 501, and the `assert_eq!` fails.

On a 2-CPU mutation shard or at the gate the rate will be higher than the ~2 % seen here. N8B4D-1 is the only row filtered on one of these tests, and it is killed deterministically anyway, so there is no false kill. The damage is a gate that fails on correct code.

Fix (small and exact): take the base after the clock is held, and report instants relative to it. Read `let start = clock.now();` right after `control_monitoring(…)`, which is the reading `Control::new` gave the poller because the driver is busy from then on. Keep it in `PollRig`, and have `reads()` return `(at - start).as_millis()`. With that change no real time can enter.

---

## Minor

**m1: UR-14 states an invariant the code does not hold exactly: "so a device's turns are never closer than 500 ms"** (`design/18-uhd-radio.md:297`). The period is `CHECK / count as u32` (`control.rs:176`), integer `Duration` division. At N = 3 it is 166 666 666 ns, so three on-time turns are 499 999 998 ns apart. At N = 7 they are 499 999 997 ns apart. `Poller::due` sets `last = now` (`control.rs:186`), so each turn is only ≥ one period after the previous one. The shortfall is a few nanoseconds and harmless in practice, but this is a normative sentence. Either say "never closer than N periods" or drop the clause; the turn rule before it already says everything. In the same vein, the `Poller` doc still says "so that each is polled every `CHECK`" (`control.rs:164`), the exact-interval wording Terra flagged (T-m2). Align it with the new UR-14 sentence.

**m2: UR-13 is still five topics in one rule; the fix added line breaks, not rules** (`design/18-uhd-radio.md:290-295`). The disposition for T-m2 reads "split the changed UR-13/UR-14 paragraphs one topic per rule". The result keeps one ID, UR-13, for:
- the reference check;
- the streamer opens;
- the per-device rate comparison and its stored outcome;
- the transmit clock registration;
- "radiates no experiment data".

UR-14 likewise still holds the Action loop, the poll rotation, the clock and the delivery allowance under one ID. `rules.py` passes, so the repository's check accepts the format. Either record in the dispositions that "one topic per line" was the accepted reading, or add new IDs (for example UR-13a for the per-device rate comparison and UR-14a for the poll rotation; IDs are only added, never renumbered).

**m3: `ur_14_the_first_turn_is_one_period_after_run_begins` has an unbounded wait** (`control.rs:2223`: `while reads_in(&log).is_empty() { host.sleep(1 ms) }`). No mutant of its own row reaches it: N8B4D-21 fails at the 499 ms check first. But a future change that stops `run` from polling turns this test into a hang, not a failure. The sibling test `ur_27_the_running_poll_…` is wrapped in `test_support::bounded(30 s)` and caps its loop at 500 iterations. Do the same here, for example by capping the loop at 1 000 iterations and asserting.

**m4: the `Poller` epoch is still set in two places** (`control.rs:267` in `Control::new` and `control.rs:274` in `run`). Production uses only `run`'s. Every direct-`poll()` test (`poll_rig`, `control_over`) uses only `new`'s. So the poll tests run on an epoch that production never uses. This is harmless today because both call the same `Poller::new(host.now(), len)`, and N8B4D-21 pins `run`'s. It is still the "two competing representations" case of maintainability rule 2. A one-line comment at `:267` would make the split visible: the poller here is a placeholder for tests that drive `poll()` directly, and `run` resets it.

---

## Notes

- **n1:** N8B4D-21's name ("keeps the instant uhd-control was built") does not match its mutant, `Poller::new(Wall::ZERO, …)`, which keeps the clock's origin. The faithful mutant of the pre-fix behaviour is to delete the line in `run`. In `ur_14_the_first_turn_…` both are killed the same way, because the rig is built at about 0 and advanced 10 s. Either rename the row or delete the line as the mutant.
- **n2:** `ur_27_the_running_poll_…` breaks at the first `CLOCK_LOST` (`mod.rs:2871-2878`). So its message "reported once within 5 s" and the `rows.len() == 1` check observe "at least one, and one at that instant", not "once over time". The once-only rule is pinned by `ur_27_an_unlocked_device_1_is_one_clock_lost_naming_it` and N8B4D-4, so nothing is lost; only the message overstates.
- **n3:** UR-14 now names `run` (`design/18-uhd-radio.md:297` and the *Changes* row `:1040`). That is an internal method, not spec vocabulary; "after uhd-control starts" says the same in the rule's own terms. UR-27 ("every 500 ms") and UR-29 ("each device's every 500 ms") keep the nominal wording. That is acceptable as nominal, given UR-14's rule.
- **n4:** `two_rig` now wraps device 1 in `ReportFeed` for every two-device test (`mod.rs:2819-2820`). I checked that `ReportFeed` forwards every `Device` method, including the defaulted `time_last_pps`, `set_time_next_pps` and `host`, and that it differs only in `tx_async`, which serves the given reports first (`test_support.rs:1160-1252`). The existing two-device tests are therefore unchanged. The full lib suite agrees.

---

## Adopted findings: closed?

| Finding | Closed? | Evidence |
|---|---|---|
| O-M1: no N ≥ 2 test through `start()` | **Yes** | `mod.rs:2857` `ur_27_the_running_poll_reaches_device_1_and_not_an_internal_device_0`: `arm` + `start` on two fakes and the real uhd-control loop, then one `CLOCK_LOST`, a row `{device: 1}`, no device-0 `ref_locked`. N8B4D-20 (`[..1]`) leaves device 1 unpolled, so `events == 0` after 500 × 10 ms of clock (≥ 5 s real) and the assertion fails inside the 30 s bound: killed, not `ERROR`, unless load stretches 5 s of clock past 30 s of real time. A "device 0's source for all" mutant gives `[false, false]` and is killed too; an all-monitored mutant reads device 0's `ref_locked` and is killed too |
| T-m1: poller epoch at `Control::new` | **Yes** | `control.rs:273-274` resets the poller in `run`. `ur_14_the_first_turn_…` is exact: the driver and the spawned thread (registered before it runs, `host.rs:399`) keep the clock still from `begun` until both wait, so `run` reads `begun` exactly. N8B4D-21 is killed deterministically at the 499 ms check |
| T-m2: UR-14 exactness, one topic | **Partly** | The scheduling rule is stated, but see m1 (the "never closer than 500 ms" clause and the `Poller` doc) and m2 (topics split by line, not by rule) |
| T-m3 / O-m7: older then fresh follower ACK | **Yes** | `mod.rs:3024`: ACK `p - 1000` (below device 1's own time `p`) is set aside and `p + 1000` confirms, below device 0's 1 000 000. The flush reads `tx_async` after `tx_send` (`core.rs:1351`, `:1381`) and filters by `tick >= floor` (`:1387`). N8B4D-22 (floor = `not_before` = `i64::MIN`) takes the older ACK and `ack_tick` is wrong: killed. N8B4D-11 (floor from device 0) refuses the fresh one and `expect` panics: killed |
| O-m1: monitored decided twice | **Yes** | `arm` calls `self.monitored()` (`mod.rs:695`, `:702`), and `start` passes the same call to uhd-control (`mod.rs:785`). The re-anchored N8B4D-6 (`filter(\|_\| monitored[0])`) gives `[false, true]`, so nothing is checked and `unwrap_err` panics: killed |
| O-m2: real-time slack in poll tests | **No** | M1 |
| O-m3: `time_read_failed {device, error}` in the rule | **Yes** | UR-29 text; the code at `control.rs:720` writes `{what, device, error}` |
| O-m4: UR-16 tests under UR-29 | **Yes** | Moved to UR-16's stage list |
| O-m5: store-before-release order | **Recorded** | The disposition says it is pinned by inspection only |
| O-m6: `RecSpy` doc | **Yes** | `bundle.rs:447-452` |
| O-m8: loss through device 1's `rx_recv` | **Yes** | `mod.rs:3062-3073`: `FakeFault::Lost(3600 s)` on device 1, then a `Bundle` `rx_recv(1, …)` returns `Failed` with `device: Some(1)`, then `Rx::receive` publishes. The owner's handler is exercised, though not its loop, which is adequate. The rest of the assertions (4 ends at one instant, each leaf `mark_lost` once, no call after it) are unchanged |

## Spec text (UR-13, UR-14, UR-16, UR-22, UR-27, UR-29)

These are true of the code, with the exceptions m1, m2 and n3:
- UR-13: the reference check by `monitored()`, in `args` order, stops at the first refusal.
- UR-14: one turn every 500/N ms, the first one period after `run` begins, with no catch-up (`Poller::due`).
- UR-16: the two-device stage tests are listed under UR-16.
- UR-22: the floor is `max(time of the stream's device, not_before)` (`core.rs:1306-1315`).
- UR-27: the *Test:* list names the new end-to-end test.
- UR-29: each failed read is a `time_read_failed {device, error}` row, and the loss test's route is described accurately.

`rules.py --base HEAD~2` passes.

## Did the fix break anything next to it?

I found no production regression:
- `poll()` has one production caller (`control.rs:285`, in `run`).
- `advance_for_test` is `#[cfg(test)]` (`host.rs:307`), so its relaxed assertion (the caller may itself be busy) cannot reach production. No earlier test called it as a participant, because that used to panic.
- The `test_support.rs:870` host-call recorder is unaffected: `run` reads its own stored `HostClock`, not `Device::host()`.
- The N = 1 end-to-end poll and loss tests in `tests/fake.rs` pass (36/36).

The only breakage is M1, which is in the tests.

---

## My scenarios (written before reading the reviews and the fix) and verdicts

| # | Scenario | Verdict |
|---|---|---|
| S1 | `start()` hands uhd-control the monitored flags of device 0 only | **Closed**: `ur_27_the_running_poll_…` plus N8B4D-20 (reasoned kill; the row has not been run) |
| S2a | The poller's first turn is immediate when the threads start late (epoch at construction) | **Closed**: `run` resets it; `ur_14_the_first_turn_…` plus N8B4D-21 |
| S2b | The first turn never comes (epoch in the future, or a reset on every loop) | **Not possible**: one reset at `run`'s entry, `due` uses `saturating_sub`, and the new test observes the read at `begun + 500` exactly. A future regression of this kind would hang that test, not fail it (m3) |
| S3 | A poll test passes on real-time slack | **Inverted, open**: the slack is gone, but the tests still depend on real time and now **fail** correct code at ≥ 1 ms of drift before `drive()` (M1, reproduced twice) |
| S4 | A follower's older acknowledgement is accepted, or a fresh one refused | **Closed**: `ur_22_a_follower_acknowledgement_…` plus N8B4D-22 and N8B4D-11 |
| S5 | `arm` and the poll disagree on which devices are monitored | **Closed**: one decision, `monitored()`, feeds both (`mod.rs:695`, `:785`) |
| S6 | A loss driven from device 1's `rx_recv` does not reach both devices | **Closed**: the loss enters through the `Bundle`'s `rx_recv` and `Rx::receive`; both leaves are marked once, all four lines end at one instant, and no call follows |
| S7 | The test-only clock change (`advance_for_test`) alters production behaviour | **Not possible**: `#[cfg(test)]`; only the assertion was relaxed (caller may be busy; still no other busy participant and no deadline) |
| S8 | A new end-to-end test hangs instead of failing on a mutant | **Closed for the rows as written**: N8B4D-20's test is bounded (30 s) and its loop is capped, N8B4D-21 fails before the unbounded loop, and the N8B4D-22 and O-m8 tests have no loops. Residual: the unbounded `while` in `ur_14_the_first_turn_…` (m3) |

Not checked: the fix's mutation rows were not run (forbidden here, and no log exists after the fix commit). I did not build with `--features uhd`, and did not run the Python suites.

---- terra-4d-recheck.md

**Verdict: changes needed.** The production fix addresses the reported startup epoch and monitored-device wiring, but the new timing test can hang and does not establish an upper bound on the first poll. The revised spec also still makes timing claims the code does not guarantee and leaves UR-13 and UR-14 as multi-topic rules.

**Major**

1. **The new first-turn test hangs if polling never happens.** At control.rs:2223 (`crates/ezsdr-radio-uhd/src/provider/control.rs:2223`), the test waits without a bound for the first read; its later wait for the control thread to finish is also unbounded. Minimal sequence: change the real loop so it never calls `poll()`, then run `ur_14_the_first_turn_is_one_period_after_run_begins`. The test runs indefinitely instead of producing a failure, potentially timing out the mutation run as an infrastructure error. Bound both waits and assert that the first turn occurs within the intended observable window.

**Minor**

2. **The first-turn test proves only “not early,” not “one period after `run` begins.”** control.rs:2232 (`crates/ezsdr-radio-uhd/src/provider/control.rs:2232`) has only a lower-bound assertion, and `begun` is sampled before spawning the thread, not at entry to `run`. A poller delayed by several seconds can pass. Row N8B4D-21 does catch its specific zero-epoch mutation, but this test does not independently pin a first turn that is too late.

3. **The rewritten timing promises are inconsistent with the scheduler.** UR-14 (`design/18-uhd-radio.md:297`) says a device’s turns are never closer than 500 ms. The period is integer-duration division, however: at three devices it is 166,666,666 ns, so three minimum periods total 499,999,998 ns (control.rs:176 (`crates/ezsdr-radio-uhd/src/provider/control.rs:176`)). Also, UR-27 (`design/18-uhd-radio.md:447`) and UR-29 (`design/18-uhd-radio.md:458`) still say reads occur “every 500 ms,” although late loop turns and device reads can extend the interval. Describe the scheduling rule and its rounding and delays consistently across the rules.

4. **The adopted single-topic rewrite remains incomplete.** UR-13 (`design/18-uhd-radio.md:290`) still combines reference checks, streamer opens, rate comparisons, clock registration and radiation; UR-14 (`design/18-uhd-radio.md:296`) combines action handling, polling, clock semantics and delivery allowance under one rule and test block. Line breaks alone do not make these separate rules. The other requested rules retain substantial multi-topic text as well.

**Notes**

- The remaining adopted findings are closed by inspection: `arm` uses the same monitored flags as `start`; the follower test supplies stale then fresh acknowledgements; the loss test obtains a device-1 error from `rx_recv` and passes it through the receive owner’s handler; the timing error row is specified; UR-16’s test references moved; and the `RecSpy` comment is restored. The rate-cache publication order remains an explicitly recorded inspection-only pin.
- N8B4D-6, -20 and -22 have witnesses that distinguish their stated defects. N8B4D-21 distinguishes its stated zero-epoch defect, subject to the timing-test limitations above. The re-anchored rows preserve their prior intended changes by inspection. I did **not** run mutation rows or builds; the available full mutation log predates this fix and cannot establish kills for the new rows.
- The two-device running-poll test has both a finite virtual-time loop and a 30-second real-time bound (mod.rs:2861 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:2861`)). A wedged test reaches the bound and is reported as infrastructure failure; an ordinary missing follower poll reaches its assertion. It exercises Provider `arm` and `start`, rather than a complete coordinator Session or policy stop.
- Issue #129 was excluded as requested. No files were changed.

My scenario verdicts:

| Scenario | Verdict |
|---|---|
| `start()` passes only device 0’s monitored flag | Covered by the new running two-device test and row -20. |
| First poll is immediate after late startup, late indefinitely, or never | Production epoch is corrected; row -21 catches its specified immediate-poll mutation. The new test has no upper-bound proof and can hang if no poll occurs. |
| Poll test passes on real-time slack | The manual-clock participant removes the prior rounding slack from the direct poll tests. |
| Stale follower acknowledgement accepted or fresh one refused | Covered by distinct stale and fresh ticks and row -22. |
| `arm` and polling disagree about monitored devices | Both use `monitored()`; row -6 exercises the arm selection. |
| Device 1’s `rx_recv` loss fails to reach both devices | Covered through the receive handler and assertions on all four stream ends and both leaves; the handler is invoked directly rather than by a running receive thread. |
| `advance_for_test` changes production behavior | It is `#[cfg(test)]`; no production behavior change from that helper. |
| New end-to-end test hangs on a mutant | The two-device test is bounded; the separate new first-turn test is not, as in Major 1. |

---- terra-4d-recheck2.md

**The second fix closes the poll-clock failure and the first-turn timing assertion, but two documentation points and one test timeout remain incomplete.** I found no missing `begin_poll()` call among the current `Control::poll()` callers.

**Minor**

1. The first-turn test can still hang if the control thread stays busy. At control.rs:2236 (`crates/ezsdr-radio-uhd/src/provider/control.rs:2236`), the test sleeps on the manual clock. If a regression makes the spawned control thread spin or block while registered as busy, that clock stops, so neither the initial sleep nor the later 2,000-iteration bounds can expire. A real-time outer bound would cover that case. The specific regression in which the loop continues sleeping but never polls does now reach an assertion.

2. UR-14a says a read that takes time delays the next turn (`design/18-uhd-radio.md:304`). The poller measures from the **start** of the previous turn (control.rs:182 (`crates/ezsdr-radio-uhd/src/provider/control.rs:182`)): a 10 ms read in a 500 ms period need not delay the next turn at all. A sufficiently long read does delay it. The rule should describe that distinction.

3. UR-27 says each non-internal device’s `ref_locked` is read at its turn (`design/18-uhd-radio.md:454`), but the implementation stops reading that reference after its first unlocked result (control.rs:695 (`crates/ezsdr-radio-uhd/src/provider/control.rs:695`)). The rule should say so.

**Disposition verdicts**

| Item | Verdict |
|---|---|
| R-O1, poll tests depend on the initial wall-clock offset | **Closed by inspection.** The driver holds the clock before construction, and the logged times are relative to the held-clock origin. The requested 200-run evidence was not verified in this read-only session. |
| R-T1 / R-O3, first-turn test | **Partly closed.** It checks the exact first instant relative to the spawned thread’s start and bounds a no-poll loop that continues to sleep. A busy control thread can still prevent the bound from advancing, as above. |
| R-T3 / R-O-m1, poll-period wording | **Partly closed.** Integer rounding and no catch-up now match; the read-delay and post-loss reference-read wording above remain. The `Poller` doc matches its implementation. |
| R-T4 / R-O-m2, split rule IDs | **Closed.** UR-13a–c and UR-14a–b have distinct IDs and test lines. |
| R-O-m4, two poller start instants | **Closed.** Production initializes it in `run`; direct test callers explicitly initialize it. |
| Rows N8B4D-6, -20, -21, -22 | **Execution unverified.** N8B4D-21’s new anchor removes initialization in `run`; the test’s preinitialized rig and 10-second advance make the premature first read observable by inspection. I did not run mutation rows. |

I could not run the requested repeated tests: the environment permits filesystem reads only and the designated review target directory does not exist. `git diff --check HEAD~1..HEAD` passed.

**Scenario verdicts:** the manual-clock origin scenario is closed by inspection; an early or late first turn is detected, while a busy-thread hang remains possible; all current direct `Control::poll()` callers begin the poller; and the remaining spec contradictions are the two minor findings above.

---- opus-4e.md

# 8b-4e review (Opus, read-only)

Checkout `~/local_work/Ez-SDRv4-8b4`, `work/8b4` at `62465489` (diff `HEAD~1..HEAD`). Nothing built or run: judged from reading. I did not read `terra-4e.md`.

**Verdict: 0 majors, 7 minors, 6 notes.** The open path does what the brief, test plan v2 §3.5/§4e and plan-dispositions-2 ask:
- pure reads before any open: `devices`, `record_rows_per_kind`, `layout`;
- `identify` only at N >= 2, once per pass;
- open in list order with `open_args`;
- the found-vs-actual serial check;
- every leaf released by scope on every failure path;
- the whole bundle reopened once, with find and check run again, after the old pass is dropped.

Every failure scenario I wrote first is either covered by a test that would fail, or impossible by construction (verdicts at the end). Nothing found produces a wrong observable outcome that I could write as a counterexample, so no major.

## Minors

**m1. The binary's N >= 2 path never runs, at the gate or on the bench.** Where: `crates/ezsdr-server/src/catalogue.rs:186` (`(None, None) => Some(&ezsdr_radio_uhd::find)`) and the serial compare at `:53-57` against real UHD strings.
- The gate never tests `ezsdr-server` with `--features uhd`: `gate.py:321-328` runs uhd tests only for `-p ezsdr-radio-uhd`.
- 4f writes no server-path hardware test (declared deviation).
- So nothing executes the binary's N >= 2 find arm. The mutant `(None, None) => None` survives every test. Nothing compares find's `serial=` with `uhd_usrp_get_rx_info`'s `mboard_serial` (`uhd.rs:783-803`) on a device either. That the two strings agree is INFERRED: both come from the motherboard EEPROM. U10 (`type=x300` in find strings) is INFERRED too.
- If either assumption is wrong, every N >= 2 connect through the server is refused. The failure is loud, not silent, so this is minor.
- Recommendation: put one N = 2 server connect (Python client or the protocol binary) on the next bench's list, and print `uhd_find`'s strings there. Its bench rehearsal would then be the scripted pair tests already written. This is a cheaper deviation than the no-test state now.

**m2. The serial-mismatch text breaks the stage's text conventions.** Where: `catalogue.rs:56`. This is user-visible, so it is the owner's call under §9.
- Today it reads `EA-7: radio: device 1: the opened device's serial is S9 but the find named S1`.
- Every other refusal this connect stage authors carries its rule id and `Rejected:`, for example `EA-7: radio: Rejected: UR-5: `args` element 1 finds …`.
- `from_binding`'s per-device refusals read `EA-7: radio: Rejected: UR-5: device 1: …` (`provider/mod.rs:303`).
- The mismatch text has neither prefix. Only UHD's own open errors lack a rule id today (`EA-7: radio: uhd_usrp_make: …`, `protocol.rs:1663`), and those are not our refusals.
- Recommendation: `EA-7: radio: Rejected: UR-5: device 1: the opened device's serial is S9 but the find named S1`. That is `rejected(format!("UR-5: {}", at_device(..)))`, as `from_binding` does it. Change UR-5h's text to match. The serial-read error on the same path (`:53`) could keep UHD's text with the device prefix.

**m3. A count-read failure in `Bundle::new` loses its device at N >= 2.** Where: `catalogue.rs:194`, `built(&e.message)`.
- `Bundle::new` stamps the index into `e.device` (`bundle.rs:58-60,93`), not into the message.
- So a failed `channels()` read on device 1 reaches the user as `EA-7: radio: uhd_…: …` with no device named.
- EA-7a (`design/16-easy-api.md:44`) promises that an element's error names its device at several. UR-4 (`design/18-uhd-radio.md:154`) still says this refusal "does not carry … the device's index": text written for N = 1.
- Sequence: N = 2, device 1's `channels(Rx)` fails, and the user cannot tell which X300 failed.
- Fix: `built(&ezsdr_radio_uhd::at_device(n, e.device.unwrap_or(0), &e.message))`, as `from_binding`'s `refused` does, and update UR-4's sentence. Untested today.

**m4. The release on two refusal paths is unasserted, and two reopen properties have no mutation row.**
- `ea_07_no_reopen_after_a_terminal_failure_on_device_1` (`protocol.rs:2432`) and `ea_07_reopen_on_unlock_false_reopens_nothing_at_n_2` (`:2446`) assert the open count but not `pair.alive() == 0`. UR-5h says every refusal drops the opened devices. One line each.
- No mutation row covers "the old pass is still alive when the replacement opens", nor "the find is hoisted out of the loop". The tests would kill both: the reopen test's `(alive 0)` trace and the reopen-serial test's four finds. But the first property is the one that makes the reopen meaningful on UHD, whose device cache would hand back the old handle.
- Suggested rows:
  - keep the pass-1 bundle alive: `let held = bundle.clone();` with `old2` pushing it into a `Vec` declared before the loop;
  - hoist `found` above `loop {`, killed by `ea_07_the_reopen_finds_again_and_checks_the_serials_again`.

**m5. N8B4E-2 duplicates N8B2B-14.** `mutations.json:36850` has the same `file`, `old` and `new` as N8B2B-14 at `:32635`, so it builds and tests the same mutant twice under two filters. AGENTS §9 maintainability rules 4 and 5 apply. Keep one row and record the second killer in its name. Alternatively, give N8B4E-2 a distinct mutant that only the follower case catches, for example the follower check dropped from `devices`. That mutant is already pinned in 4a, so dropping the row is the lean option.

**m6. Spec text: one false sentence and three rule-format slips (AGENTS §2).**
- UR-5i (`design/18-uhd-radio.md:211`) says "runs UR-5h again from `identify` … every element is found". This is false at N = 1, where there is no `identify` and no find, and UR-5i applies at every N. Say "again (from `identify` when there are several devices)".
- UR-5h (`:208`) uses the notation `<UR-5g prefix>`. Write `device <i>: …`, or the m2 form.
- EA-7a (`design/16-easy-api.md:44`) restates UR-5h's whole order. The rule is "a topic is written once"; EA-7a could keep only the server's mapping (hooks, prefixes) and cite UR-5h.
- EA-7a also carries a second topic: RM-39 with `initial` fails at Validate. It belongs as its own lettered rule or as a sentence in RM-39's home. Its test `ea_07_rm_39_is_refused_at_connect_with_initial` sits in EA-7a's list.

**m7. Texts the change makes false.** Since 4e a binding opens N devices, so each of these is now untrue:
- `crates/ezsdr-radio-uhd/src/lib.rs:2`: "for one USRP X310 per Run";
- `design/18-uhd-radio.md:6` (Scope): "for one USRP X3xx";
- `:622` (U12): "one device per Run";
- `:180` (`reopen_on_unlock` row): "open the device again";
- `catalogue.rs:24`: "opens the USRP a binding's `args` names".

If 4f's leftovers (§6.4) own them, list them there. Otherwise fix them with 4e. `devices.rs:159-160`, "the server and the bench helper both call it", is now half true; the bench half is 4f's.

## Notes

**n1. RM-39 with `initial` coming back as `Ended` is consistent.** Every `initial` that the Run itself rejects at Validate or Plan comes back as `Ended` + `Failed { Validate | Plan }`, with `EA-10: the Session ended while it was being connected`, and the server exits:
- `lib.rs:286-303`;
- `ea_07_a_connect_refused_before_prepare_still_records_the_time_check`, `protocol.rs:1829-1845` (a 1 GS/s initial rate).

Only `initial::expand`'s structural errors are `Refused` (`lib.rs:282`). RM-39 is a Validate admission check, so `Ended` is the existing behaviour, and EA-7a's sentence states it correctly. New and changed texts are consistent with EA-7's existing forms:
- `EA-7: one ezsdr.radio.uhd binding per Run in this server` matches the "… in this server" pattern of `:337` and NO_UHD;
- the identity and list refusals keep `EA-7: <binding>: Rejected: UR-5: …`;
- the open errors keep the N = 1 form, `EA-7: <binding>: <error>`, unchanged via `at_device`, and gain `device <i>: ` only at N >= 2.

No Python test reads the old text (search for `USRP per Run|per Run in this server|one device for now` in `python/`: no hits).

**n2. A device held by another process may read as "finds no device" (INFERRED).** From memory of UHD's `x300_find_with_addr`: it skips a motherboard whose claim register says CLAIMED_BY_OTHER. So at N >= 2 a device another Ez-SDR process holds reads `UR-5: `args` element <i> finds no device`, while at N = 1 UHD's make reports the claim. Plan-dispositions O7 alludes to this. Not verified against source here. If confirmed, the "finds no device" text could add "(or another process holds it)". That wording is the owner's.

**n3. Other pure checks still run after the opens (pre-existing).** At N = 2, `from_binding`'s remaining pure checks (profile, `feed`, unknown selector keys, `block_len`, `master_clock_hz`, `id`) run after two finds and two opens, not before. This is pre-existing at N = 1, and the plan's order names only `devices`, `record_rows_per_kind` and the layout. A later pure "selector-only" pass in `from_binding` that the server calls would remove it. Not 4e's scope.

**n4. Shadowed `args`.** `catalogue.rs:176-177`: `let args: Vec<String>` (for `identify`) and the closure parameter `args: &str` share a name. It is harmless, but anchors such as N8B2B-12's `open(args)` read ambiguously.

**n5. Declared deviations, judged.** All accepted:
- `layout` public: one function serves both callers, so there is no second copy of the decision.
- `find_uhd` removed: NO_UHD is one constant, returned before any find. Feature unification, where only `ezsdr-radio-uhd/uhd` is on, still gives NO_UHD for both find and open, consistently.
- N8B4E-9 mutates "`open_args` not passed": one call site serves both passes, so "reopen only" cannot be expressed without restructuring.
- Extra rows N8B4E-11…14: each is killed by its named test, as I traced it:
  - 11: the timekeeper case's empty trace;
  - 12: in the default build the native find errs, so the connect is refused;
  - 13: the text becomes `Rejected: UR-5: `args` element 0: ezsdr.radio.uhd: built without UHD…`, not NO_UHD;
  - 14: `alive 1`.
- `alone()`: needed, because the pair uses fixed serials S0/S1 and the registry is process-wide. Default fakes use `FAKE%07d` (`device.rs:440-441`), so there is no collision with other tests.
- No 33-device/65-channel case: the "count 1" mutant it targeted is killed by every pair test, because `rx` names timekeeper 1.
- No "second failure for another reason" case: after `first_error` is set, the only reachable arm is `Err(error) => return Err(built(&error))`. A mutant that reopens there needs an invented condition.
- No hardware server-path test: see m1.

**n6. The three 4d minors are closed.**
- R2-1: `bounded("the first turn of the poll", 30 s, …)` (`control.rs:2223`). The verdict stays on the manual clock, and the bound only converts a spin into an `EZSDR-INFRA` panic.
- R2-2: UR-14a now says "since the previous turn began" and drops "a read delays the next turn".
- R2-3: UR-27 now reads "until the first read … that returns `Some(false)`".

The retargeted rows mutate what their names say:
- N8B2B-12: Debug quotes, killed by the one-entry trace.
- N8B2B-13 and phase7/R09: swapped or forced sources on device 0, at N = 1.
- N8B2B-16: two Bundles over the same leaves.
- N8B4B-14: `layout(…, 1)` in the shared helper.

Retiring N8B2B-6 is correct, because `one_device` is gone. No deleted test or `one_device` name is still cited: I searched `for_now|one_device` in `crates/`, specs 16 and 18 and `mutations.json`, and every hit outside history rows is an unrelated test name. Every `*Test:*` name in EA-7a–c, UR-4a, UR-5h and UR-5i exists. Two names exist once each in `fake.rs` and in `protocol.rs`; that ambiguity is pre-existing.

## My failure scenarios (written before reading tests, plan or spec) and verdicts

1. **An open before a refusal that should have prevented it.** Cases: follower rule, list lengths, layout, identity, duplicate, two bindings.
   - Covered: `ea_07_a_follower_not_external_never_calls_the_open_hook_or_the_find`, `ea_07_wrong_length_lists_are_refused_before_any_open` and `ea_07_an_identity_that_cannot_be_proved_is_refused_before_any_open` (trace empty / zero opens), plus `ea_07_two_uhd_bindings_are_refused` (`opened == 0`).
   - Rows: N8B4E-2, N8B4E-3, N8B4E-11, V07.
   - Other `from_binding` pure checks still run after the opens: n3, pre-existing.
2. **A leaf kept alive after a failure.**
   - Covered for: open failure on element 1 (`alive 0`, N8B4E-14), serial mismatch, `from_binding` refusal (live-serial test), a second lock failure, and the reopen-serial case.
   - Uncovered (one assert each): the terminal-Authority and reopen-off paths (m4).
   - Impossible to leak by structure: `leaves` is local to `open_devices`, and `radio` and `bundle` are local to the loop body (`catalogue.rs:48-62,190-219`).
3. **A reopen that reuses a stale leaf.** Impossible: there is no cache, each pass calls `open` anew. The "old pass still alive at the new open" variant is covered by the `(alive 0)` trace but has no row (m4).
4. **A reopen that opens more than once more.** Covered: `ea_07_a_second_lock_failure_stands` (four opens), N8B4E-8.
5. **A reopen on a terminal error.** Covered: `ea_07_no_reopen_after_a_terminal_failure_on_device_1` (two opens) at N = 2, and N8B3C-32 at N = 1.
6. **A reopen that skips the find or the serial check.** Covered: `ea_07_the_reopen_finds_again_and_checks_the_serials_again` (four finds, the mismatch text on pass 2). It has no row (m4).
7. **A found device that is not the opened one.** Covered: `ea_07_an_opened_device_must_be_the_found_one`, N8B4E-6. On hardware it is unexercised (m1).
8. **N = 1 behaviour changed.**
   - Find at N = 1: covered by `ea_07_one_device_is_not_found` and N8B4E-10.
   - Error text at N = 1: `at_device(1, …)` is the identity. The UHD branch of `ea_07_a_uhd_profile_without_the_feature_is_refused` pins it but never runs at the gate. The no-UHD branch pins NO_UHD.
   - Raw args at N = 1: deliberately changed. `open_args` applies at every N per UR-4/UR-5f and brief M3, pinned by `ur_05_a_one_entry_list_connects_as_today` and N8B2B-12. Explicit `internal` equals UHD's make default unless a config file says otherwise, which is the point.
9. **A server built without UHD that finds or opens.** Covered: `ea_07_a_server_without_uhd_refuses_the_native_find_and_open_alike` at N = 1 and 2, and N8B4E-13. `cfg!` (not `#[cfg]`) keeps both arms compiled in both builds.
10. **The args order or sources wrong.** Covered: `ea_07_two_devices_open_in_list_order_with_explicit_internal_sources` (exact trace), N8B4E-1, N8B4E-9. The Manifest keeps the element, not the effective string.
11. **An `initial` that reaches a device before RM-39 refuses it.** Covered: `ea_07_rm_39_is_refused_at_connect_with_initial`, where the kept fakes saw `set_subdev_spec` and no `apply` or `rx_open`. The `Ended` form is consistent (n1).
12. **Two UHD bindings admitted.** Covered: `ea_07_two_uhd_bindings_are_refused`, V07. The check runs before the bindings loop (`catalogue.rs:138`).
13. **Own extra: a lost device dropped by the server's serial read.** Could that end the process (UR-29)? Impossible: the native `check_usrp` marks the leaf's own `lost` flag (`uhd.rs:277-281,493-496`), and `Drop` frees no lost or unanswering device (`uhd.rs:687-698`).
14. **Own extra: different host clocks on the native path.** Could `Bundle::new` refuse that at N = 2? Impossible: `Device::host` defaults to one process-wide `real_host()` (`device.rs:230,246-249`).
15. **Own extra: which device failed a count read.** Uncovered and anonymous at N >= 2: m3.

Not checked: I built and ran nothing, and saw no 4e full-mutation log in the work dir. The UHD x300 claim-skip in n2 and the serial-string equality in m1 are from memory of UHD and INFERRED.

---- terra-4e.md

**Verdict: fix the minor findings before closing 4e.** I found no major production-code defect in the reviewed open and retry paths.

The change opens a multi-device UHD binding in list order, verifies identities before and after opening, and retries the whole bundle once after a reference-lock failure. The main remaining issues are contract wording and gaps in the evidence for two planned checks.

**Minor**

1. **The accepted spec describes behavior the server does not perform.** EA-7 (`design/16-easy-api.md:43`) still shows a three-argument `assemble`, while its actual signature takes five arguments. EA-7a (`design/16-easy-api.md:44`) says every UHD binding gets a UHD Authority; the server builds one only when that binding is the profile’s authority. UR-5h (`design/18-uhd-radio.md:208`) requires discovery for every multi-device runtime, but the explicitly supported test embedding can supply an opener without a finder. UR-5i (`design/18-uhd-radio.md:211`) says every retry finds every element, including the single-device case, although discovery is deliberately skipped at N = 1. Qualify these rules to match catalogue.rs (`crates/ezsdr-server/src/catalogue.rs:182`). EA-7a also combines construction, errors, retry and `initial` into one long rule; split the new material by topic to meet the requested rule format.

2. **Mutation N8B4E-2 can fail before exercising its stated ordering fault.** Its fallback replaces the two-device list with one device (mutations.json (`plan/maintenance/tools/mutations.json:36850`)). The test’s layout still names device 1, so the pre-open layout check rejects it first; the test then fails on the different error text (protocol.rs (`crates/ezsdr-server/tests/protocol.rs:2231`)). That kill does not demonstrate that the follower refusal occurs after an open. Make the mutant preserve a valid two-device layout and defer the follower refusal until after opening, so the trace assertion observes the intended fault. N8B2B-14 uses the same fallback technique and should likewise be checked against its claimed ordering behavior.

3. **Two explicitly planned edge cases are absent.** The 65-channel boundary is tested in the parser (channels.rs (`crates/ezsdr-radio/tests/channels.rs:417`)), and the server tests another invalid layout before opening (protocol.rs (`crates/ezsdr-server/tests/protocol.rs:2245`)). Together they support the implementation, but they do not directly prove the planned 33-device/65-channel request causes zero finds and opens. Add that server case. Likewise, the retry tests cover a second lock failure and a first terminal failure, but not a **different** terminal failure on the second pass; add that case to pin the returned second reason and cleanup (protocol.rs (`crates/ezsdr-server/tests/protocol.rs:2418`)).

**Notes**

- `initial` failing at Validate as `Ended` with `Failed { Validate }` follows the existing path: `coordinator::connect` returns a Run, and a Run that did not reach Running is finished and returned as `Ended` with its termination (lib.rs (`crates/ezsdr-server/src/lib.rs:287`)). The existing invalid-rate initial test exercises that path (protocol.rs (`crates/ezsdr-server/tests/protocol.rs:1830`)). Earlier expansion errors still return `Refused`.
- The new error texts I traced match the implementation and requested EA-7/UR-5 conventions. At N = 1, the opener now deliberately receives explicit internal sources; the Manifest retains the raw selector argument (protocol.rs (`crates/ezsdr-server/tests/protocol.rs:1983`)).
- Public `layout` reuses the Provider’s parser and is a reasonable way to enforce the pre-open check. Returning the no-UHD text directly is consistent with the native single-device path. The process-wide test lock is appropriate for the shared serial registry. N8B4E-9’s broader mutation is acceptable because the retry test checks both passes’ arguments. N8B4E-11–14 target useful additional boundaries; N8B2B-6’s retirement follows deletion of `one_device`.
- The lack of a hardware server-path test leaves the real UHD discovery/open integration unverified. The scripted pair tests establish server sequencing, not that hardware integration.
- I inspected the requested mutation definitions and their named tests, but **did not run mutation rows or builds**, and found no 4e mutation result log to establish actual kills. Apart from finding 2, the rows’ intended effects and assertions appear aligned on inspection; that is not a substitute for the required remote run. The bounded 4d test uses the existing infrastructure timeout helper (test_support.rs (`crates/ezsdr-radio-uhd/src/provider/test_support.rs:534`)); the revised UR-14a and UR-27 wording matches the intended per-device polling model.

**Initial failure-scenario verdicts**

- **Open before a refusal:** Covered for follower, list, identity and out-of-range timekeeper failures; the 65-channel server boundary remains uncovered directly.
- **Leaf retained after failure:** Covered for a later open failure and serial mismatch using weak references; a live-serial refusal is also followed by a successful later connection (protocol.rs (`crates/ezsdr-server/tests/protocol.rs:2299`)).
- **Bad retry lifecycle:** Covered for dropping the old pair, fresh discovery, serial comparison, retry count, first terminal error and disabled retry. A different terminal error on the second pass remains uncovered.
- **Found device differs from opened device:** Covered by the serial mismatch test (protocol.rs (`crates/ezsdr-server/tests/protocol.rs:2334`)).
- **N = 1 regression:** No discovery is covered; the changed effective open arguments are intentional and tested. The retry spec wording needs the correction above.
- **No-UHD server finds or opens natively:** Covered by the no-feature refusal test for one and two devices (protocol.rs (`crates/ezsdr-server/tests/protocol.rs:2371`)).
- **Wrong argument order or sources:** Covered on both passes by the recorded trace (protocol.rs (`crates/ezsdr-server/tests/protocol.rs:2386`)).
- **Invalid `initial` reaches device configuration before RM-39:** Covered for `apply` and stream open; construction’s subdevice setup intentionally happens earlier (protocol.rs (`crates/ezsdr-server/tests/protocol.rs:2459`)).
- **Two UHD bindings admitted:** Covered, including zero opens (protocol.rs (`crates/ezsdr-server/tests/protocol.rs:1958`)).

---- opus-4f.md

# 8b-4f review (Opus, read-only) — `git diff HEAD~1..HEAD` on `work/8b4` (a2b372ea)

I built nothing and ran nothing (no cargo, no mutation rows). Every verdict below comes from reading the code. I did not check the `--features uhd` compile; the `hardware.rs` call is a fn-item to `&dyn Fn` coercion and should compile.

## My failure scenarios, written before reading the diff

S1 The window is off by one: `T0 + step` accepted, or `T0` itself refused.
S2 Device 1's block time is converted through device 0's SampleClock, rate or origin.
S3 Root ticks and device or sample ticks are mixed: T0 in one domain, the block in another.
S4 A stream that never delivers is judged PASS, or ends in no verdict at all.
S5 The first block is taken from the wrong stream or recorder, or the same one is taken for both devices.
S6 A rehearsal books a threshold that the hardware test does not use (a second copy of the window).
S7 A device is opened before identity is checked.
S8 The helper opens a transmit stream, or misses a `tx_open` that was closed again.
S9 A device error becomes FAIL, or a rule breach becomes INCONCLUSIVE (including errors during the Run, not only before it).
S10 A test depends on the wall clock.
S11 The environment is read outside `hardware.rs`.
S12 The hardware test does not compile under `--features uhd`.
S13 `continuity.first` counts the first block's leading gap, so a missed start reads as index 0 and passes.
S14 One frequency for both devices is out of range for device 1's board, so the test can never pass on the bench pair.
S15 The probe's row cap hides a `tx_open`.

The verdict for each is at the end.

---

## Major

### M1 — Errors at Run level end in a panic of the Run harness, not INCONCLUSIVE. The new UR-34 sentence and the helper's own INCONCLUSIVE branches are false or dead.

`crates/ezsdr-radio-uhd/tests/common/bundle.rs:162-171` starts the Run with `Declared::default()`. The harness judges the end inside `Run::start_spec` (`common/run.rs:159-162` → `check` `:184-196` → `judge` `:198-216`) and inside `Run::finish`, which `two::captured_all` calls (`run.rs:293-298`). `judge_end` (`run.rs:74-80`) accepts only `Completed` and `Stopped { Client }` when nothing is declared; for any other end it panics with "`… ended unexpectedly`". `DEVICE_LOST` and `radio.CLOCK_LOST` end a Run as `Stopped { Policy { … } }` (`fake.rs:2294`, `:3049`; `kernel/src/policy.rs:80`), and an arm refusal ends it as `Failed { Arm }`. So:

```
chain topology; device 1's stream yields nothing (its start never reached it, or its link dropped)
  -> UR-29 "the receive stream yielded nothing for 1 s" -> DEVICE_LOST -> Stopped{Policy{DEVICE_LOST}}
  -> captured_all -> Run::finish -> judge_end: Unexpected -> panic!("the Run ended unexpectedly: …")
observable: the test fails with no BUNDLE line and no `VERDICT bundle …` line.
UR-34 (design/18-uhd-radio.md:554) and the device-error rule say INCONCLUSIVE.
```

The same happens when device 1's reference is unlocked at `arm` (UR-13 → `Failed { Arm }` → the panic comes from `start_spec`'s `check`, not from the `Err` branch at `:162-165`).

What follows:
- The helper's branches "the Run did not start" (`:164`, reachable only on a `SpecError`) and "the Run ended …" (`:169-171`, reachable only by `Completed {}`) are dead for every device or arm error.
- The new spec sentence "a failed device call and a Run that did not stop are INCONCLUSIVE" is true only for the serial read before the Run.
- The bench `results/` rows are built from VERDICT lines, so a run that panics leaves no row. A cabling fault in the chain is the most likely bench failure, and it is reported like a crash.

The fix is not just "declare `Expect::Any`". Once the harness lets the Run end through, the helper's check `matches!(…, Termination::Stopped { .. })` (`:169`) also accepts a `Policy` stop. A device lost after both first blocks were captured would then be judged PASS. The check must be `Stopped { cause: StopCause::Client {} }`; every other end is INCONCLUSIVE and names the termination.

No rehearsal goes through a Run-level error: `rehearsal_hw_bundle_a_device_call_error_is_inconclusive` fails before any open is used. Proposed additions:
- a rehearsal in which device 1 is lost after T0 (a fake that loses on `rx_recv`, as the DEVICE_LOST tests at `fake.rs:2294`/`:3192` do), expecting `VERDICT bundle INCONCLUSIVE` that names the Policy stop;
- a mutation row `Stopped { cause: StopCause::Client {} }` → `Stopped { .. }`, killed by that rehearsal.

## Minor

### m1 — The block-time conversion and the per-stream selection are wired but never exercised (S2, S5).

In every rehearsal both streams start on time, so `continuity.first` is sample 0 and `first_block_root_ticks == origin`. The following mutants all pass every test:
- `rec{i}` → `rec0` (`bundle.rs:179`);
- `usrp/rx/s{i}` → `s0` (`:175`);
- the product `map.first… * num / den` → `0` (`:182`).

On hardware, a missed start on device 1 would then be judged by device 0's block, or at device 1's origin, and pass. Today's code is correct by reading:
- the recorder `rec{s}` is fed by `rx{s}` (`two.rs:155-156,180-181`);
- channel `c` is on stream `c` and on device `c` (`bundle.rs:139-147`, `two.rs:148-149`);
- the capture without `at` drops the first block's leading gap (`ezsdr-sink-capture/src/lib.rs:541-555`), so `map.first` is the first delivered index, as `ur_17_a_missed_start_restarts_with_a_gap` pins (`fake.rs:2356-2367`).

N8B4F-7 removes only the origin term. Proposal: one rehearsal with `faulted(vec![FakeFault::LateStart])` on device 1, expecting FAIL that starts with `device 1: the first block is at root tick` and a tick above `T0 + step - 1`. It kills all three mutants and needs no new mechanism. Add one row on the product term.

### m2 — Spec 18 still says a second device per Run is out of scope.

`design/18-uhd-radio.md:7` reads "Not in scope | A second device per Run; …", and `:926` (§10 Deferred) reads "A second device per Run and its relation (Phase 8b, Vision §67)". Both contradict the Scope row at `:6` ("the USRP X3xx devices of one binding") and UR-4/UR-5h. The 4f brief gives 4f the design text that 4a–4e left false. If "its relation" (the multi-device relation and RFNoC sync) is still deferred, §10 can keep that half.

### m3 — The Python `next_pps` docstring still states the old epoch rule.

`python/ezsdr/session.py:717-719` says the epoch is `pps` for "USRPs whose time was set at one PPS edge, on an external clock or as the leader of a daisy chain …". Under UR-7f (`design/18:256`) and the 4a rule this is false for device 0 at (`external`, `gpsdo`) and (`gpsdo`, `external`), which are now `Arbitrary`. 4f corrected the same user-facing sentence in `design/16-easy-api.md:118` but not the client's docstring. Also, `design/16:118` and `session.py:719` both still give "(an internal source, a simulation)" as an example of a non-pps epoch, yet `internal`/`internal` at N ≥ 2 is `Pps` (test-plan §3.6 table). Suggested wording: "(time set at once, a PPS not from the 10 MHz's source, a simulation)".

### m4 — The open sequence of UR-5h exists in two copies.

`bundle.rs:118-131` repeats the server's `open_devices` (`crates/ezsdr-server/src/catalogue.rs:47-65`): open in list order through `open_args`, read `serial()`, compare it with `found[i]`. The hardware test claims it opens the devices "as the server opens them" (`hardware.rs`, and UR-34 "opens them as UR-4 says"), but nothing ties the two copies together. If UR-5h changes (another source at open, a reopen rule), the bench helper silently diverges.

`ezsdr-radio-uhd` already exports the pieces (`identify`, `distinct_serials`, `open_args`, `at_device`). One pure `open_devices(devices, found, open) -> Result<Vec<Arc<dyn Device>>, (usize, OpenError)>` in `devices.rs` would serve both callers, with each mapping the error to its own text (EA-7 refusal vs INCONCLUSIVE). This is maintainability (AGENTS §9 item 1); it can also be left to the Phase 8-end review if the orchestrator prefers.

### m5 — The new UR-34 sentence lists the INCONCLUSIVE causes incompletely.

`design/18-uhd-radio.md:554` does not mention four outcomes the code makes INCONCLUSIVE:
- a `Bundle::new` refusal (`bundle.rs:133-136`);
- a device with no receive channel (`:141-145`);
- a Run that did not start (`:162-165`);
- a Run with no start instant (`:166`).

Once M1 is fixed, the sentence "a Run that did not stop" should read "a Run not ended by the helper's own stop".

## Notes

- n1 `bundle.rs:21-22`: the doc line "Both streams run at this rate and capture this many samples." sits on `pub type Find` instead of on `RATE`/`CAPTURE` (`:26-27`), which have no doc.
- n2 `bundle.rs:192`: `tx_opens` counts probe rows, which stop at `PROBE_ROW_LIMIT` = 65 536 (`probe_device.rs:10,473-476`). A run this short stays far below the limit. Still, `probes[i].rows_complete()` → INCONCLUSIVE would close the gap at no cost (S15).
- n3 What PASS certifies: each device's first packet is stamped in that device's own time, so the window shows that each device started at T0 by its own clock. It cannot see an offset between the two clocks; that rests on the Authority (UR-7b–e). `time_check` is printed but not judged. The bench README should not describe a PASS as sample alignment across the devices.
- n4 `bundle.rs:157`: one frequency, `bench_hz(device 0)`, is used for both channels. This works for the current pair (#1 OBX in slot A, #2 UBX in slot A, `plan/phase8/bench.md:109-111`). A pair whose device 1 cannot tune device 0's default would end INCONCLUSIVE ("the Run did not start") every time.
- n5 The `device` rows are printed but `judge` does not compare their `serial` with `found[i]`, so a row swapped between devices would go unnoticed. The plan did not ask for this check; a one-line check in `judge` would cover it.
- n6 The tail format PASS/FAIL/INCONCLUSIVE is written both in `bundle::line` and in the `finish` closure of `set_time.rs`. Trivial; no action needed.

## Declared deviations

| Deviation | Verdict |
|---|---|
| `lattice_step` per device in `DeviceReading` | **accept**: each stream's own rate; the judge test books it (`own.devices[1].lattice_step = 100`) |
| `tx_opens` in `DeviceReading`, judged in `judge` | **accept**: keeps the rule in `judge` |
| `run_with(…, after_build)` seam | **accept**: hardware calls `run`; the seam runs after the Bundle and before the radio, and hides no assertion |
| N8B4F-2 = "the tx check removed" | **accept**: the plan's "the helper opens tx" is still caught by the healthy rehearsal's `tx_` call filter and by `judge`. No row pins that filter itself; acceptable |
| N8B4F-5…7 and `rehearsal_hw_bundle_a_transmit_open_is_a_fail_even_when_closed` | **accept**: N8B4F-7 is too narrow, see m1 |
| N8B3D-27 re-anchored on `distinct_serials(&serials)` → `&[]` | **accept**: `&[]` coerces to `&[String]`; the D1 rehearsal asserts the UR-5e text |
| The set_time duplicate-serial INCONCLUSIVE text is now UR-5e's | **accept**: spec 18 `:553` "both serials printed" still holds through the `serials=` head (`set_time.rs:202-203`) |
| `try_assembly_on` returns a `from_binding` failure as `Err` | **accept**: the one other caller using `.err()` (`fake.rs:6897`) is refused by the Authority first; the unwrapping caller (`mod.rs:451`) still panics |

## Rows N8B4F-1…7 (by reading; not run)

| Row | Mutates | Killed by |
|---|---|---|
| N8B4F-1 | window `+ step - 1` → `+ step` | the `T0 + step` assert of `…books_the_block_time_on_both_sides` ✓ |
| N8B4F-2 | tx check → `if false` | the transmit rehearsal now sees PASS ✓ |
| N8B4F-3 | serial-read error → FAIL | `…device_call_error_is_inconclusive` ✓ |
| N8B4F-4 | `identify` moved after the open (`old` + `old2`); compiles, `found` stays typed | `opens == 0` fails ✓ |
| N8B4F-5 | count → 0 | the transmit rehearsal ✓ |
| N8B4F-6 | `refusal_verdict` → FAIL | the void rehearsal ✓ |
| N8B4F-7 | origin term → 0 | the healthy rehearsal: block at 0 < T0 ✓ |

All anchors are unique token sequences.

## Spec text

- The UR-34 addition is in the existing UR-34 style, its `*Test:*` line names real tests, and the history sits in the Changes row. Its content is right except for M1 and m5.
- The `Session.next_pps` sentence in `design/16:118` agrees with UR-7f (`design/18:256`) and with the 4a rule: `Pps` ⇔ the time was set at an edge ∧ (`time_source` = `internal` ∨ `time_source` = `clock_source`). The "PPS from the source of its 10 MHz" gloss covers `internal` time because the X300 derives its internal PPS from its reference. The leftovers are in m3.

## Leftovers searched

I searched `crates`, `design`, `python`, `schemas` and `KNOWN_LIMITATIONS.md` (`*.rs`/`*.md`/`*.py`) for:

> `until 8b-4|one device for now|this stage has one device|refuses more than one device|more than one device until|one_device\b|binding is one device|only one device|a single device per`

It found nothing. A second search for `one device per|a second device|second device per Run|…` found m2. The `"several devices are set at one PPS|external clock or as the leader"` search found m3; the hit in `schemas/SCHEMA_CHANGELOG.md:24` is history and stays.

## My scenarios — verdicts

| Scenario | Verdict |
|---|---|
| S1 window off by one | **covered**: `…books_the_block_time_on_both_sides` books T0−1, T0, T0+step−1 and T0+step; N8B4F-1 |
| S2 another device's clock | **uncovered (m1)**; the code is correct. Both streams run at 1 MS/s with origin T0, so the hardware could not tell either |
| S3 root vs device ticks | **covered** by the healthy PASS: `t0` and `origin.ticks_in(root)` share a domain, or the rehearsal would fail. Device ticks equal root ticks after a set at one edge (UR-7) |
| S4 a stream that never delivers | not PASS. On hardware it becomes a **panic with no verdict (M1)**; `judge`'s "no block" FAIL is reachable only on a Run that ends normally |
| S5 the wrong stream or recorder | **uncovered (m1)**; the code is correct |
| S6 a second copy of a threshold | **none**: the window lives only in `judge`; the rehearsals and the hardware test call `run`/`judge` |
| S7 an open before identity | **covered**: zero opens and no fake call; N8B4F-4 |
| S8 a transmit open | **covered**: the closed `tx_open` is a FAIL (N8B4F-2/5); the helper's `tx: []`, and the healthy test filters `tx_` calls |
| S9 the error classification | before the Run **covered** (N8B4F-3/6); during the Run **wrong (M1)** |
| S10 the wall clock | **none found**: manual `HostClock`, Run-time horizon |
| S11 env outside `hardware.rs` | **none**: `two_device_list`/`args1` live in `hardware.rs` |
| S12 the uhd compile | **not built by me**; `&ezsdr_radio_uhd::find`/`open` match `Find`/`Open` |
| S13 the leading gap read as 0 | **impossible here**: the capture without `at` clips the gap (`sink-capture lib.rs:541-555`; `fake.rs:2356`) |
| S14 the frequency on device 1 | **fine for the current pair**; note n4 |
| S15 the row cap | **remote**; note n2 |

---- terra-4f.md

**Review: changes requested.** The shared judge has the intended window, but several paths can prevent the hardware test from producing the required verdict, and the TX observation can miss a call.

### Major

1. **Device errors during layout discovery can panic instead of producing INCONCLUSIVE.** bundle.rs:142 (`crates/ezsdr-radio-uhd/tests/common/bundle.rs:142`) calls `layout_of`, which calls `board_of` and unwraps channel-count reads. A failed or unrecognized first front-end read also reaches an `expect`. See common/mod.rs:107 (`crates/ezsdr-radio-uhd/tests/common/mod.rs:107`) and common/mod.rs:118 (`crates/ezsdr-radio-uhd/tests/common/mod.rs:118`).

   Minimal sequence: `identify succeeds → open succeeds → front_end(Rx, 0) returns DeviceError → panic`, with no `VERDICT bundle INCONCLUSIVE`. The existing error rehearsal only fails the earlier serial read. Make the discovery path return errors to the report and rehearse a discovery call failure.

2. **An abnormal Run can panic before the helper classifies it.** bundle.rs:162 (`crates/ezsdr-radio-uhd/tests/common/bundle.rs:162`) uses `Run` with `Declared::default()`. That wrapper checks and panics on an unexpected termination during start, wait, or finish before the termination check at bundle.rs:169 (`crates/ezsdr-radio-uhd/tests/common/bundle.rs:169`) can return INCONCLUSIVE; see run.rs:73 (`crates/ezsdr-radio-uhd/tests/common/run.rs:73`) and run.rs:184 (`crates/ezsdr-radio-uhd/tests/common/run.rs:184`).

   Minimal sequence: `start → device error or policy termination during receive → Run::wait_for checks end → panic`, instead of the specified INCONCLUSIVE line. Add an end-to-end rehearsal that causes such an end and verifies the report.

3. **A TX open after the probe trace fills can be missed.** bundle.rs:192 (`crates/ezsdr-radio-uhd/tests/common/bundle.rs:192`) counts retained trace rows. The trace stops retaining rows at 65,536, although `tx_open` continues to execute: probe_device.rs:10 (`crates/ezsdr-radio-uhd/tests/common/probe_device.rs:10`), probe_device.rs:473 (`crates/ezsdr-radio-uhd/tests/common/probe_device.rs:473`), probe_device.rs:659 (`crates/ezsdr-radio-uhd/tests/common/probe_device.rs:659`).

   Minimal sequence: `fill probe rows → tx_open → tx_close → receive succeeds → count("tx_open") == 0 → PASS`. Use an unbounded-by-trace call counter, or treat an incomplete trace as unable to establish the verdict, and test the limit.

4. **The clock and stream selection used by hardware are not discriminated by the rehearsals.** bundle.rs:175 (`crates/ezsdr-radio-uhd/tests/common/bundle.rs:175`) selects each clock and recorder and converts its first continuity entry, but the healthy rehearsal gives both streams the same rate and does not assert their independently observed times. The boundary rehearsal constructs `Reading` directly at fake.rs:13875 (`crates/ezsdr-radio-uhd/tests/fake.rs:13875`), bypassing that extraction.

   Minimal wrong implementation: `use device 0’s clock or rec0 for both devices → both healthy fake streams have matching timing → rehearsal PASS`, even though a late device-1 first block could be judged PASS on hardware. Add an end-to-end rehearsal with distinguishable clocks and first-block times, including a bad second stream. The origin-removal mutation checks an origin is used, but does not establish that the *correct device’s* origin and artifact are used.

### Minor

- **The `next_pps` entry still gives a false example.** `design/16-easy-api.md:118` correctly states the new epoch principle, but then lists “an internal source” as an example of a non-`pps` epoch. With two devices, device 0 `internal/internal` is set at an edge and is `Pps`; authority.rs:344 (`crates/ezsdr-radio-uhd/src/authority.rs:344`) and authority.rs:352 (`crates/ezsdr-radio-uhd/src/authority.rs:352`) implement that case. Qualify or remove the example.

- **The TX verdict is skipped on early exits after a TX call.** For example, the rehearsal hook can open and close TX at bundle.rs:137 (`crates/ezsdr-radio-uhd/tests/common/bundle.rs:137`), followed by an assembly or Run error that returns before `judge`. The result can be INCONCLUSIVE despite the stated “any `tx_open`” rule. The existing TX rehearsal only covers a subsequently successful run.

### Notes

- The per-device `lattice_step` and `tx_opens`, the `after_build` rehearsal seam, the `distinct_serials` reuse and its changed text, and returning the radio build error are reasonable deviations. The per-device threshold itself is covered at fake.rs:13887 (`crates/ezsdr-radio-uhd/tests/fake.rs:13887`).
- N8B4F-1 through -7 have anchors and named tests consistent with their descriptions, including the declared changed meaning of -2. N8B3D-27 targets the shared duplicate check. **I did not execute mutation rows**, so their actual kills remain unverified.
- The new UR-34 text describes the helper and provides an indented test line. The main `next_pps` epoch sentence agrees with UR-7f and the code apart from the example above.
- The helper reuses `set_time::refusal_verdict`, existing profile/recorder helpers, and `ProbeDevice`; I found no compelling additional shared abstraction. The conversion resembles measurement.rs:2019 (`crates/ezsdr-radio-uhd/tests/common/measurement.rs:2019`), but that helper is private and has a different error contract.
- Searches for `until 8b-4`, “one device for now,” and related single-device binding wording found historical Changes-table entries, not a current normative leftover. The new bundle helper reads no hardware environment variables.
- I did not build or run tests: this session’s filesystem is read-only, and the local UHD header is absent. Consequently, compilation under `--features uhd`, wall-clock behavior, and actual mutation outcomes are not verified.

### Initial scenario verdicts

| Scenario | Verdict |
|---|---|
| Window endpoints and off-by-one | **Covered** by the pure judge rehearsal and N8B4F-1’s intended mutation. |
| Wrong clock, rate, root/device units, or wrong stream’s first block | **Uncovered end to end**; see major 4. |
| Stream delivers no block | **Covered in the pure judge**, but not by a rehearsal driving a silent stream through the hardware helper. |
| Rehearsal books a separate threshold | **No duplicate found**: hardware and the boundary rehearsal call `judge`. |
| Open before identity | **Covered** by the duplicate-identity rehearsal and N8B4F-4’s intended mutation. |
| TX open, including one closed later | **Partially covered**; trace saturation and early exits remain, as above. |
| Device error versus rule breach | **Partially covered** for serial errors, void attempts, and demonstrated PPS failures; discovery errors and abnormal Run ends bypass the report. |
| Wall-clock dependence | **Unresolved** without executing the rehearsals and hardware path. |
| Environment read outside `hardware.rs` | **No such read in the new bundle helper**; unrelated existing fake-test environment uses remain. |
| UHD-feature hardware test compilation | **Unverified**; no build was run. |

---- opus-4f-recheck.md

# 8b-4f fix round — re-check (Opus, read-only)

Checkout `~/local_work/Ez-SDRv4-8b4`, `work/8b4`. Fix `c13e1f2c` (`HEAD~1..HEAD`) on 4f `a2b372ea`. The tree is unchanged (`git status` is clean).

What I ran, outside the tree:
- `cargo test -p ezsdr-radio-uhd --test fake rehearsal_hw_bundle` with `CARGO_TARGET_DIR=~/.cache/cargo-target/Ez-SDRv4-review CARGO_INCREMENTAL=0`: all 11 pass.
- The three end-to-end rehearsals (lost, healthy, late): 20 runs in a row, then 40 runs with 20 in parallel. All passed every time.
- `rules.py --base HEAD~2`: 0 problems.
- Two probes in a throw-away copy in the scratchpad, since deleted. One printed the Manifest's termination and artifacts from `attempt`. The other added one rehearsal with `FakeFault::Silence` on device 1.

I did not run the mutation rows; I judged them by reading. I did not build `--features uhd`, because `hardware.rs` is not in the fix.

## My failure scenarios (written before reading the dispositions)

- R1: A Run end or device error still panics or prints no `VERDICT bundle` line: a real-time bound, a panic in reading the Manifest, an error the helper unwraps.
- R2: A device lost after its first blocks is judged PASS.
- R3: A stop that the client did not make is judged PASS. Or the reverse: a stop that is really a rule breach (a stream that never started) is judged INCONCLUSIVE.
- R4: A `tx_open` is missed on some exit (an early return, the trace cap, a failed open), or a `tx_open` turns into INCONCLUSIVE.
- R5: Rates per device (1 and 2 MS/s) that an X310 refuses, or that make the hardware verdict wrong: the lattice step, root ticks against device ticks, the window.
- R6: The fallible discovery (`rx_element`) disagrees with `layout_of`/`bench_hz`: another element, another frequency, or `EZSDR_MEASUREMENT_SELECTOR` honoured before and ignored now.
- R7: The `ANY_ALLOWED` allowance is wider than needed.
- R8: A rehearsal passes on wrong code or fails on correct code (wall clock, ordering).
- R9: A rehearsal is named for a sequence it does not drive.

## Major

### M1 — A receive stream that never starts on one device is INCONCLUSIVE, not FAIL. UR-34 says "a stream with no block fails", and `judge`'s no-block branch is now unreachable from `run` in that case.

`crates/ezsdr-radio-uhd/tests/common/bundle.rs:205-208` makes every end other than `Stopped { Client }` INCONCLUSIVE before the reading is judged. The trouble is UR-29's silence monitor (`design/18-uhd-radio.md:473`: "a receive stream that yields only `Timeout` for 1 s after T0 + 1 s … ", `provider/rx.rs:649`). It ends the Run with `Stopped { Policy { DEVICE_LOST } }` long before `two::captured_all`'s 10 s horizon (`common/two.rs:188-197`). So the case the bundle test exists to catch, one device not started by the shared `start(T0)`, never reaches `judge`:

```
two devices; device 1's stream never delivers
  (a Provider bug that books the timed start on device 0 only, device 1's start at a wrong tick, or any silent stream)
start(T0) -> rec0 captures its 10 000 samples at index 0; rec1 gets nothing
-> UR-29 silence monitor on device 1 -> DEVICE_LOST -> Stopped{Policy{DEVICE_LOST}}
-> attempt: not Client -> return INCONCLUSIVE
observable: "VERDICT bundle INCONCLUSIVE the Run ended Stopped { cause: Policy { event: EventKind(\"ezsdr.DEVICE_LOST\") } }"
UR-34 (design/18-uhd-radio.md:554): "a stream with no block fails"  -> expected FAIL device 1: its stream delivered no block
```

I ran this sequence on fakes: `healthy_bundle(vec![faulted(vec![]), faulted(vec![FakeFault::Silence(Duration::ZERO)])])` in a scratch copy.
- The termination is `Stopped { Policy { DEVICE_LOST } }` at about T0 + 1.0 s.
- The artifacts are `[("rec0", first index 0)]`; rec1 has none.
- The verdict is the INCONCLUSIVE line above.

A device-1 start that comes more than about 1 s late ends the same way: INCONCLUSIVE, where the window rule calls for FAIL.

The test still fails on hardware, because `finish` requires PASS, so this is no false PASS. But the bench record files the most likely real defect as an inconclusive device loss. The text then points at cabling, and the rerun rule repeats the run instead of flagging the code.

This was not reachable before the fix: 4f panicked here. The fix's tightening (F1) produced this classification, and the spec sentence and the code now disagree.

Recommendation: judge the reading whatever the end, whenever the Manifest has the device rows.
- A first block outside the window is FAIL on any end.
- A stream with no block is FAIL when the end is the client's stop, or UR-29's silence loss of that stream (its `device_lost` row and reason). The device answered its time reads, so it is not gone.
- Every other non-client end is INCONCLUSIVE.

A rehearsal with `FakeFault::Silence(ZERO)` on device 1, expecting `FAIL device 1: its stream delivered no block`, pins it.

If the orchestrator prefers INCONCLUSIVE for a silent stream, the alternative is to rewrite UR-34's sentence instead. That changes what the bench test can say about the start, so it needs a decision, not a wording fix.

## Minor

### m1 — `rehearsal_hw_bundle_a_device_lost_while_receiving_is_inconclusive_with_a_verdict_line` loses the device about 1.5 s before T0, not while receiving.

Where: `crates/ezsdr-radio-uhd/tests/fake.rs:13821-13830`. The probe printed:
- termination `Stopped { Policy { DEVICE_LOST } }` at root tick 103 504 708, about 0.52 s;
- T0 = 402 956 800, about 2.01 s;
- `artifacts=[]`.

`LostOnCall("ref_locked", 1)` trips at device 1's first poll, which comes at 500 ms of host time; call 0 is `arm`'s check, at `provider/mod.rs:709`. That poll falls before T0. So:
- the name ("while receiving") is false;
- the comment ("polled while the Run receives") is false;
- F1's "device 1 lost after T0 / after its first blocks" sequence is not exercised.

N8B4F-9 (`Stopped { .. }`) is killed anyway, but only because a judged reading with no blocks is a FAIL, not an INCONCLUSIVE. The case F1 was about, a PASS after a loss that follows good first blocks, is not shown.

The order is deterministic: on the manual clock it was stable over 60 runs, 20 of them in parallel. Terra's "may finish before its fault fires" does not hold, because the fault fires before T0 every time.

Fix: lose device 1 between its first block and its 10 000th sample. That is `FakeFault::Lost(at)` with `at` ≈ T0 + 2 ms of device time. T0 varied by about 0.5 ms (402.87M–402.97M ticks), and device 1's capture ends at T0 + 5 ms. Or rename the test to what it drives ("before T0").

### m2 — The refusal example in `next_pps` reverses the relation.

`design/16-easy-api.md:118` and `python/ezsdr/session.py:719` read "a PPS that is not the source of device 0's 10 MHz". UR-7f (`design/18:256`) and `authority.rs:345-347` say the PPS must come from the source of the 10 MHz; the PPS is never the 10 MHz's source. Fix: "a PPS that does not come from the source of device 0's 10 MHz".

The main sentence in both files is right against the 4a rule: `Pps` ⇔ set at an edge ∧ (`time_source` = `internal` ∨ = `clock_source`). The examples are now true cases of `Arbitrary`: set at once, `internal`/`external`, `external`/`gpsdo`, and a simulation.

### m3 — UR-34's list of INCONCLUSIVE causes is still incomplete. F8 asked for complete.

`design/18-uhd-radio.md:554` lists the read failures as "(serial, receive channel count or front end)". It leaves out three outcomes the helper makes INCONCLUSIVE:
- a device with no receive channel (`bundle.rs:133-135`);
- a first front end that names no board the profile describes (`bundle.rs:137`);
- a Run with no start instant (`bundle.rs:209`).

The sentence "A `tx_open` is a FAIL on every exit once a device is open" is also slightly too wide, in two ways:
- a real-time bound (KC-21a, RS-8a, join) still panics in the Run harness under `Expect::Any` (`common/run.rs:378-380`), with an `EZSDR-INFRA` marker and no verdict;
- a device whose serial mismatches is open but never probed (`bundle.rs:158-161`).

Both are harmless: the helper never transmits, and a bound is infrastructure by convention. "Once a device is probed" and "a bound is the harness's" would make the sentence exact.

## Notes

- n1 R5: the X310 refuses neither rate: 200 MHz / 1 MS/s = 200 and / 2 MS/s = 100 are integer decimations, the fake reports `rates_checked.rx = true` and the steps are 200 and 100 (VERIFIED on fakes). Two parts are INFERRED, with no bench record found:
  - that the first block of a timed start at 2 MS/s carries exactly the command tick on an X310;
  - the one-sample window (100 ticks, 0.5 µs).
  Search: `grep -rn "2 MS/s|2e6|2000000"` in `plan/phase7/bench-results.md` and `plan/phase8/bench-results.md`, and B3 in `bench/*/README.md`. Under AGENTS §9 ("a value fixed from bench data states the conditions"), the bench README should say that device 1 runs at 2 MS/s for the first time in this test. If the first run fails by exactly one sample on device 1 only, read that before suspecting the alignment.
- n2 R6: `rx_element` (`bundle.rs:131-139`) gives the same element as the old `layout_of(..).first()` re-indexed: `{i}:A:{board}:0`, and both fail on a first front end that is no board. The frequency is device 0's board default, where the old `bench_hz` honoured `EZSDR_MEASUREMENT_SELECTOR`. The old layout did not honour the selector, so the new helper is the consistent one. A pair with device 0 on OBX/UBX (1 GHz) and device 1 on CBX (1.2 GHz and up) is refused every time, as N3 says (accepted).
- n3 `run_with` (`bundle.rs:122-126`) overwrites a FAIL from `refusal_verdict` with the tx FAIL's reason when both hold. Both are FAIL, so the Authority's reason is lost only in that double fault.
- n4 N8B4F-14 maps the read to `unwrap_or_default()`. That is still INCONCLUSIVE ("no board"), and the row is killed only by the reason text. The test comment's own wrong change ("the read unwrapped") would be the more direct row. Either kills.
- n5 F4 is closed by construction. `tx_opens` reads the probe's unbounded `control_log`, which records `tx_open` before the inner call (`probe_device.rs:659-660`). No rehearsal fills the trace first, which is acceptable for a minor.
- n6 The reading still takes each stream's clock by `stream` (`bundle.rs:215`), not by the continuity map's `domain`. That is correct while the test books no Stop/start that would make a successor clock. 4f did this already, not the fix.

## Mutation rows (by reading)

| Row | Mutates what its name says | Minimal anchor | Killed by (my reading) |
|---|---|---|---|
| N8B4F-1 | yes | yes | the both-sides booking |
| N8B4F-2 (re-anchored: `> 0` → `> 1`) | yes, "a single tx_open" | yes | the transmit rehearsal (1 open) |
| N8B4F-3 | yes | yes (the whole return, to change only the verdict) | the call-error rehearsal |
| N8B4F-4 | yes (identify moved after the open, `old`/`old2`) | as small as a move allows | zero opens |
| N8B4F-5 | yes | yes | the transmit rehearsal (the judged path) |
| N8B4F-6 | yes | yes | the void rehearsal |
| N8B4F-7 | yes | yes | healthy (block at tick `0 < T0`) |
| N8B4F-8 | yes (`rx_open` is logged too, so device 0's count shows) | yes | the transmit rehearsal's exact reason |
| N8B4F-9 | yes | yes | the lost rehearsal, by FAIL ≠ INCONCLUSIVE only (m1) |
| N8B4F-10 | yes | yes | the lost rehearsal (a panic in the Run) |
| N8B4F-11 | yes | yes | the late rehearsal (block at T0 → PASS) |
| N8B4F-12 | yes | yes | the late rehearsal (rec0's index 0) |
| N8B4F-13 | yes | yes | healthy `step=100` |
| N8B4F-14 | yes | yes | the front-end rehearsal's reason (n4) |
| N8B4F-15 | yes | yes | the transmit rehearsal's second half |
| N8B4F-16 | yes | yes | healthy `step=200`/`step=100` |
| N8B3D-27 (unchanged by the fix) | yes | yes | the D1 duplicate-serial rehearsal |

`rules.py` finds every anchor exactly once. `ANY_ALLOWED` (`governance.rs:437-438`) adds exactly `("…/bundle.rs", "attempt")`, the one function that declares `Expect::Any`, at the scanner's granularity (file, fn). It is not wider than needed, and `:568` flags a stale entry.

## Spec text

- `design/18:6-7` Scope / Not in scope and `:926` Deferred: these are true now. A binding of several devices is in scope; devices that share no reference are separate Sessions (UR-5c, `:193`). Dropping "its relation" from §10 is right, since nothing of it remains planned in this spec.
- UR-34 (`:554-555`): the format is right (one topic, a `*Test:*` line naming existing tests, the history in the Changes row `:1064`). Its content is wrong on M1 (no-block FAIL) and incomplete on m3.
- `design/16:118` and `session.py:714-720`: the main sentence states the 4a rule correctly; the one example is inverted (m2). The Changes row (`design/16:305`) matches.

## My scenarios: verdicts

| Scenario | Verdict |
|---|---|
| R1 a panic or no VERDICT | Fixed for every device read and every Run end except a real-time bound (by design, n3/m3). |
| R2 lost after its first blocks → PASS | The code is right (Client only, `bundle.rs:206`). The rehearsal does not drive it (m1). |
| R3 a non-client stop → PASS | Not possible. The reverse happens: a never-started stream → INCONCLUSIVE instead of FAIL (**M1**, reproduced). |
| R4 a tx_open missed or made INCONCLUSIVE | Closed: unbounded log; a check on the early-exit path (`bundle.rs:122-126`) and in `judge`. Only a bound's panic skips it (m3). |
| R5 the rates per device | Fine on fakes and for X310 decimation. The 2 MS/s one-sample window is INFERRED on hardware (n1). |
| R6 fallible discovery against `layout_of`/`bench_hz` | Same element; the frequency is device 0's board default (it ignores the measurement selector, which is consistent) (n2). |
| R7 `ANY_ALLOWED` too wide | No. |
| R8 wall clock or ordering | None. The manual clock gave the same result in 60 of 60 runs, 20 of them in parallel. |
| R9 a rehearsal named for a sequence it does not drive | Yes: the lost rehearsal (m1). |

## Dispositions

- F1 — **closed** in code: the new rehearsal fails on 4f, which panicked, and N8B4F-9/10 are killed. Two caveats: the rehearsal loses the device before T0 (m1), and the Client-only check now makes a silent stream INCONCLUSIVE (M1, a new finding from this fix).
- F2 — **closed**: `rehearsal_hw_bundle_a_front_end_read_that_fails_is_inconclusive` panics on 4f's `layout_of`; N8B4F-14 is killed.
- F3 — **closed**: the late-first-block rehearsal and the 1/2 MS/s rates kill N8B4F-11/12/13/16; 4f survived those mutants.
- F4 — **closed by construction** (unbounded `control_log`; N8B4F-8). No test fills the trace, which is acceptable for a minor.
- F5 — **closed**: the second half of the transmit rehearsal (a front-end failure after a `tx_open`) fails on 4f; N8B4F-15 is killed.
- F6 — **closed**.
- F7 — **not fully closed**: the rule is stated right, but the example is inverted in `design/16:118` and `session.py:719` (m2).
- F8 — **not fully closed**: no receive channel, a front end that names no board, and no start instant are missing, and "a stream with no block fails" is false for a silent stream (m3, M1).
- F9 (rejected) — **the rejection stands**: the decisions are shared; what remains is the loop with its own error mapping.
- N1 — **closed** (`bundle.rs:27`).

---- terra-4f-recheck.md

**Re-check: changes requested.** The helper’s main fixes look sound by inspection, but the TX trace-limit fix lacks a regression test, the loss rehearsal does not establish the requested ordering, and two documentation details remain inaccurate or incomplete. I found no major finding.

This was a read-only review. I did not build or run tests or mutation rows. I checked all 17 mutation rows’ anchors with `anchor.py`; each `old` and `old2` matched exactly once.

## Minor findings

1. **The `next_pps` examples reverse the source relationship.** `design/16-easy-api.md:118` and session.py:719 (`python/ezsdr/session.py:719`) describe an arbitrary epoch as “a PPS that is not the source of device 0’s 10 MHz.” UR-7f asks whether the PPS **comes from the same source as** the 10 MHz, including the internal-PPS case. The example can therefore misdescribe a valid `Pps` case. Use the UR-7f relationship or its explicit `time_source`/`clock_source` condition.

2. **The TX trace-limit fix has no test that distinguishes it from the old code.** bundle.rs:32 (`crates/ezsdr-radio-uhd/tests/common/bundle.rs:32`) correctly reads the unbounded control log, but the TX rehearsal (`crates/ezsdr-radio-uhd/tests/fake.rs:13892`) opens TX before the probe’s retained rows fill. The old row-based count would also see that call. Fill the row trace first, then open and close TX and require `FAIL`; that would fail on the old implementation.

3. **The loss rehearsal does not pin “after both first blocks,” and its scheduling premise is unverified.** fake.rs:13821 (`crates/ezsdr-radio-uhd/tests/fake.rs:13821`) triggers loss on the first post-arm reference poll and asserts only the final termination. It neither observes that both first blocks arrived before loss nor holds the Run open until the poll. The poll begins one period after control starts (control.rs:289 (`crates/ezsdr-radio-uhd/src/provider/control.rs:289`)); meanwhile `captured_all` finishes after both capture events (two.rs:188 (`crates/ezsdr-radio-uhd/tests/common/two.rs:188`)). Thus the reported kill of the broad-`Stopped` mutant does not by itself prove the specific post-block sequence, and scheduling can affect whether the poll occurs before finish. Arrange and observe the blocks and loss in order, then assert the verdict.

4. **UR-34 still omits two INCONCLUSIVE cases named in F8.** `design/18-uhd-radio.md:554` covers failed reads and abnormal endings, but a successful channel-count read of zero and a client-stopped Run with no start instant also return INCONCLUSIVE (bundle.rs:133 (`crates/ezsdr-radio-uhd/tests/common/bundle.rs:133`), bundle.rs:209 (`crates/ezsdr-radio-uhd/tests/common/bundle.rs:209`)). Add those cases or phrase the rule to include them.

## Notes

- `Expect::Any` is limited by file and function to `attempt` (governance.rs:436 (`crates/ezsdr-acceptance/tests/governance.rs:436`)); the helper then explicitly classifies termination. The allowance is no wider than the scanner’s existing function-level mechanism requires. Infrastructure-bound failures still deliberately panic with an `EZSDR-INFRA` marker (run.rs:61 (`crates/ezsdr-radio-uhd/tests/common/run.rs:61`)); I do not treat those as ordinary device-error verdicts.
- At the 200 MHz master clock, 1 and 2 MS/s use decimations 200 and 100, both on the X3xx grid (x3xx.rs:27 (`crates/ezsdr-radio/src/x3xx.rs:27`)). The helper selects each stream’s SampleClock and converts its recorded sample index to root ticks before applying its own 200- or 100-tick window (bundle.rs:214 (`crates/ezsdr-radio-uhd/tests/common/bundle.rs:214`)). This is a code review, not a hardware measurement.
- The fallible discovery produces the same first slot-A board element and board default as `layout_of` and `bench_hz` for the requested device-derived layout. Device 0’s board supplies the shared frequency. The current OBX/UBX bench pair shares the 1 GHz default; other board combinations can be refused.
- The Scope and Deferred corrections agree with the implemented multi-device boundary. UR-34’s existing structure keeps its test line, and spec 16 remains in its existing table format. The separate source-relationship issue is above.
- Rejecting F9 is reasonable: the identity and argument decisions are shared; the remaining open loop has different error reporting and probe ownership.

## Mutation rows

The rows below are assessed by reading their mutations and filters; “killed” is the reported result, not a rerun by me. Their anchors are unique; I found no material maintainability issue in their anchor sizes.

| Row | Assessment |
|---|---|
| N8B4F-1 | Mutates the upper window by one tick as named. |
| N8B4F-2 | Makes a single TX open insufficient for failure as named. |
| N8B4F-3 | Maps the serial-read error to FAIL as named. |
| N8B4F-4 | Moves identification after the first open as named; the two anchors are needed for the move. |
| N8B4F-5 | Removes the judged reading’s TX count as named. |
| N8B4F-6 | Makes an Authority refusal FAIL as named. |
| N8B4F-7 | Removes the clock-origin contribution as named. |
| N8B4F-8 | Counts a different control call as named; it does **not** test trace overflow. |
| N8B4F-9 | Accepts any `Stopped` cause as named; its rehearsal has the ordering limitation above. |
| N8B4F-10 | Restores the default Run declaration as named. |
| N8B4F-11 | Zeros the sample-index conversion contribution as named. |
| N8B4F-12 | Selects recorder 0 for every device as named. |
| N8B4F-13 | Selects stream 0’s clock for every device as named; the healthy rehearsal checks the printed steps. |
| N8B4F-14 | Replaces a failed front-end read with a blank name as named. |
| N8B4F-15 | Removes the early-exit TX check as named. |
| N8B4F-16 | Gives both streams the same rate as named. |
| N8B3D-27 | Bypasses the duplicate-serial check as named. |

Mutation-row locations start at mutations.json:36982 (`plan/maintenance/tools/mutations.json:36982`); N8B3D-27 is at mutations.json:35960 (`plan/maintenance/tools/mutations.json:35960`).

## My scenarios and verdicts

| Scenario | Verdict |
|---|---|
| Ordinary Run/device error produces no verdict | **Addressed by inspection:** `Expect::Any` permits ordinary abnormal ends to reach classification; bounds remain a deliberate exception. |
| Device lost after first blocks passes | **Code addressed; sequence not pinned:** only client stop reaches `judge`, but the rehearsal does not prove the requested ordering. |
| Non-client stop passes | **Addressed:** termination must be `Stopped { Client }`; row 9 exercises the broader-match regression, subject to the timing caveat. |
| TX open missed or downgraded on an exit | **Code addressed:** both judged and early-return paths check the unbounded log. The overflow regression is untested. |
| Rates, per-device lattice and root ticks | **Consistent by inspection:** supported grid, own clocks and steps; the late-block and healthy rehearsals exercise distinct parts. Hardware remains unrun. |
| Fallible discovery disagrees with device defaults | **No disagreement found** for the device-derived first channel and device 0’s board default. |
| `ANY_ALLOWED` too broad | **No:** scoped to the one function at the granularity the scanner supports. |
| Rehearsal passes wrong code or fails correct code on timing | **Gap:** the loss rehearsal lacks an ordering handshake and may finish before its fault fires. |

## Dispositions

- **F1 — Not fully closed:** code classifies abnormal ends; the requested loss-after-blocks sequence is not established by the rehearsal.
- **F2 — Closed:** the front-end failure rehearsal distinguishes the old panic from INCONCLUSIVE.
- **F3 — Closed:** late-block, recorder, conversion and different-clock regressions have targeted rehearsals and rows.
- **F4 — Not closed as a tested fix:** unbounded log is correct, but no rehearsal exceeds the row cap.
- **F5 — Closed:** the added TX-plus-early-exit case fails on the old path.
- **F6 — Closed:** Scope and Deferred no longer exclude a second device.
- **F7 — Not fully closed:** the old rule was replaced, but the refusal examples reverse the source relationship.
- **F8 — Not fully closed:** zero receive channels and missing start instant remain omitted.
- **F9 — Rejection stands:** sharing the small remaining loop is not required here.
- **N1 — Closed:** the rate comment now describes the rate constant.

---- opus-4f-recheck2.md

# 8b-4f re-check 2 (Opus, read-only) — fix 9253903a on c13e1f2c

Checkout `~/local_work/Ez-SDRv4-8b4`, `work/8b4`, HEAD 9253903a. Nothing in the tree was edited, formatted or built: the build ran in a `rsync --no-times` copy under the session scratchpad with `CARGO_TARGET_DIR=~/.cache/cargo-target/Ez-SDRv4-review CARGO_INCREMENTAL=0`. `git status` in the checkout stayed clean.

Checks run:
- `cargo test -p ezsdr-radio-uhd --test fake rehearsal_hw_bundle`: 13/13 pass.
- `rehearsal_hw_bundle_a_device_lost_after_both_first_blocks_is_inconclusive` 20× on an idle host (20/20), then 18× as six parallel copies pinned to 2 cores (`taskset -c 0,1`): 18/18. Each run took 4.17 to 4.20 s. The ordering is fixed by the manual clock, and the device times did not depend on load.
- `rules.py --base HEAD~1`: 0 problems.

## Own failure scenarios (written before the dispositions were weighed)

| # | Scenario | Verdict |
|---|---|---|
| S1 | **A silence loss misattributed, so a correct pair FAILs.** The UR-29 monitor fires on a healthy device before its first packet arrives. | Not reachable. The monitor needs device `now > stream.start + mcr` (1 s of root time after T0, since the root is the MCR, UR-7) and more than 1 s of wall time since the last `Samples` (`rx.rs:644`). A healthy stream delivers within milliseconds of T0, which resets `last_samples` (`rx.rs:589`). |
| S2 | **A client stop while a stream legitimately had not yet delivered**, so a missing block FAILs. | Not reachable for a correct pair. `captured_all` (`two.rs:188`) finishes only after n `CAPTURE_WRITTEN` events, or at a 10 s horizon. A healthy stream writes its 10 000-sample capture in 5 to 10 ms. A stream that is still empty at 10 s is broken. |
| S3 | **Another device's `device_lost` row is matched.** | Rejected by `row["device"] == i` (`bundle.rs:251`). A Run holds at most one `device_lost` row, because `device_lost_locked` returns once `lost` is set (`core.rs:1114`). The device that went silent therefore always has its own FAIL, and a mismatch could change only which device the FAIL names, never the verdict class. No row mutates this predicate (note n3). |
| S4 | **A start booked on device 0 only, so a broken pair passes or is INCONCLUSIVE.** | FAIL when the symptom is silence, as on hardware (UHD `recv` times out, then UR-29). `rehearsal_hw_bundle_a_stream_that_never_starts_on_device_1_is_a_fail_naming_it` drives exactly this. A start routed to the wrong leaf would instead surface as a device error and end INCONCLUSIVE. That is acceptable: the verdict is honest, and the routing is pinned by the Bundle's own tests. |
| S5 | **A late block on a Run that ended by a loss.** | FAIL. The window arm is checked before the end (`bundle.rs:82-90`), and the judge table books it (`ended([Some(t0 + step), None])`). |
| S6 | **The silence message is matched through a copied literal that can drift.** | `SILENCE` (`bundle.rs:71`) is a copy of `rx.rs:649`. Drift on either side turns `…never_starts_on_device_1…` red in the default suite, because the fake's `Silence` goes through the same `rx.rs` path. N8B4F-18 kills the helper-side change. This is guarded, not shared (note n1). |
| S7 | **`ReadFails { lost_after_blocks }` does not do what its name says, or depends on scheduling.** | It counts `rx_recv` calls that returned `Samples` (as its doc says), then answers `lost: true`. Device 1 runs at 2 MS/s, so its 4th call comes after device 0's first block on the manual clock. Ordering was stable in 38 runs, including under 3× CPU oversubscription. |
| S8 | **`fill_trace` does not fill, so the TX check passes on the bounded trace for the wrong reason.** | It fills. The closure asserts `count("tx_open") == 0` and `dropped_rows() > 0` after the open, so the `tx_open` row really was dropped, and N8B4F-20 (read the bounded trace) is killed. It does duplicate an existing helper (minor m2). |
| S9 | **A judge case table that books a threshold twice.** | Yes, once. `ended([Some(t0 + step), None])` books the upper window edge a second time to show "on any end" (note n2). |
| S10 | **The silence row also follows earlier deliveries.** A stream that delivered, then stalled for 1 s, gets the same row. | Harmless. `silent_loss` is read only when `first` is `None`. The field's doc overstates what the row means (note n4). |

## Findings

### Major

None.

### Minor

- **m1 — `design/18-uhd-radio.md:556`: UR-34 contradicts its own FAIL sentence.** The INCONCLUSIVE list ends with "and a Run that ended other than by the client's stop (a lost device, an unlocked reference, a refused stage), whatever its blocks". Line 555, and the code at `bundle.rs:82-91`, make two such Runs FAILs: one with a first block outside its window, and one whose missing block follows that device's UR-29 silence loss. A reader of line 556 alone would book the R1 case (`Stopped{Policy{DEVICE_LOST}}` with no block on the silent device) as INCONCLUSIVE.
  - Fix: replace "whatever its blocks" with "with no FAIL above", or with "every block in its window or a missing block it does not explain".
  - Also, the case "the Manifest has no `ezsdr.radio.uhd.device` section" (`bundle.rs:225-227`) is not named. "Every other verdict" covers it, so it may stay unnamed.
- **m2 — `crates/ezsdr-radio-uhd/tests/fake.rs:13930`: `fill_trace` duplicates `ProbeDevice::overfill` (`tests/common/probe_device.rs:323-328`).** The existing helper exists to "record `PROBE_ROW_LIMIT + 1` rows, so that the last is dropped". `fill_trace` reaches the same state through 65 536 fake `time_now` reads, which also put 65 536 entries into the control log.
  - Fix: `probes[1].overfill()` in place of `fill_trace(&probes[1])`, and delete `fill_trace`. The closure's assertion (`count("tx_open") == 0`, `dropped_rows() > 0`) still holds, and N8B4F-20 is killed the same way.
  - Maintainability rule 1. Not a correctness issue.
- **m3 — `crates/ezsdr-radio-uhd/tests/common/bundle.rs:91`: no mutation row on the client-stop half of the missing-block FAIL.** `None if r.ended.is_none() || d.silent_loss` → `None if d.silent_loss` (a stream with no block on a client stop becomes a PASS) survives no recorded row. The judge table's "a missing block" assertion would kill it.
  - Fix: one row with the same anchor as N8B4F-17, `new: "None if d.silent_loss =>"`, filter `rehearsal_hw_bundle_verdict_books_the_block_time_on_both_sides`.
  - The branch is reachable on hardware: a device whose samples all fall before the origin, or whose blocks are all refused, never goes silent and reaches the 10 s horizon with no block.

### Notes

- **n1 — `bundle.rs:71`:** `SILENCE` copies `rx.rs:649`'s literal. Drift is caught by the R1 rehearsal (S6), so no change is needed. `fake.rs:4146` holds a third copy.
- **n2 — `fake.rs` (judge table, `ended([Some(t0 + step), None])`):** rebooks the window's upper edge. A value well outside the window (`t0 + 10 * step`) would show "any end" without a second booking of the threshold.
- **n3 — `bundle.rs:251`:** no row on `row["device"] == i`. By S3 it changes only which device the FAIL names, so it may stay without a row.
- **n4 — `bundle.rs:56`:** `silent_loss`'s doc says "its stream never delivered". The UR-29 silence row also follows a stream that delivered and then stalled for 1 s (`rx.rs:644`). Suggested wording: "…a `device_lost` row naming it: no samples for 1 s after its start".
- **n5 — `fake.rs:13861`:** the R2 rehearsal asserts only the prefix `the Run ended `. The pre-T0 loss case also asserts `contains("ezsdr.DEVICE_LOST")`. Adding that here would keep a different self-ended Run (a refused stage, say) from satisfying the test. Low value.
- **n6 — `python/ezsdr/session.py:719`:** the docstring line now runs past its neighbours' wrap. Cosmetic.

## Rows N8B4F-1 and N8B4F-17 to N8B4F-20

| Row | What it mutates | Killer | Anchor |
|---|---|---|---|
| N8B4F-1 | `first > r.t0 + d.lattice_step - 1` → `… + d.lattice_step`: the window one tick too wide | judge table, `T0 + step` case | Minimal and unique. The `format!` at `:84` has no `first >`. |
| N8B4F-17 | drops `\|\| d.silent_loss`: the silence loss no longer makes a missing block a FAIL (the c13e1f2c behaviour on this path) | `…never_starts_on_device_1…` (INCONCLUSIVE ≠ FAIL) | Minimal. |
| N8B4F-18 | the helper's literal shortened, so the exact `==` misses the Provider's row | same test | Minimal: the literal itself. |
| N8B4F-19 | `Some(end) => Inconclusive` → `Some(_) => Pass` | R2 rehearsal (also the pre-T0 loss case and the judge table) | Minimal: one match arm. |
| N8B4F-20 | `tx_opens` reads the bounded row trace (`probe.count`) instead of the control log | TX rehearsal: the trace was full before `tx_open` | Minimal: the function body's one expression. |

A missing row is listed as m3.

## Spec text

- **UR-34 (`design/18-uhd-radio.md:554-557`):**
  - The rule is in the required format: normative text, a `*Test:*` line, no rationale or issue numbers, and `rules.py` passes.
  - Line 555 states the FAIL causes exactly as the code has them. The window applies on any end (`bundle.rs:82-90`). The missing block counts on a client stop or that device's silence loss (`:91`). A `tx_open` counts on every exit that prints a verdict: `judge` `:77-79`, and `run_with` `:136-140` when no reading exists. The time-setting refusal goes through `refusal_verdict` (`:211`).
  - Line 556 overstates the INCONCLUSIVE side (m1).
  - "PASS needs every block in its window and the client's stop" is true (`:95-97`).
  - The test list names both new rehearsals.
- **`design/16-easy-api.md:118` and `python/ezsdr/session.py:716-720` against UR-7f (`design/18-uhd-radio.md:256`):** both are true. The epoch is `pps` only when the time was set at an edge and device 0's PPS comes from the source of its 10 MHz. The `Error` cases are a time set at once, a PPS not from that source, or a simulation, and they match UR-7f's `Arbitrary` branches. The relation is no longer reversed.

## Dispositions

- **R1: closed.** `rehearsal_hw_bundle_a_stream_that_never_starts_on_device_1_is_a_fail_naming_it` fails on the previous code. c13e1f2c returned INCONCLUSIVE for any non-client end before `judge`, so the test's `Fail("device 1: …")` assertion fails. It also fails on N8B4F-17 and N8B4F-18. The loss is recognised from the Provider's `timing` `device_lost` row (device index and message), not from a wall clock.
- **R2: closed.** The new rehearsal loses device 1 by a lost call after 3 `Samples` calls. Both lines carry a first block, and the verdict is INCONCLUSIVE. The test fails on the previous code, which printed no device lines on a self-ended Run, so `lines.len() == 3` fails. It also fails on N8B4F-19. It was stable in 38 runs. The pre-T0 loss case is kept and still kills N8B4F-9 and N8B4F-10, now by a no-block FAIL rather than a PASS.
- **R3: closed.** The previous code was already right (it read the control log). The TX rehearsal now fills the trace first, asserts that the `tx_open` row was dropped, and kills N8B4F-20. Minor m2 applies to how the trace is filled.
- **R4: closed.** `design/16-easy-api.md:118` and `session.py:719` say "a PPS that does not come from the source of device 0's 10 MHz", which is true of UR-7f.
- **R5: closed, with minor m1.** UR-34 now lists the FAIL causes exactly and says "on every exit that prints a verdict". The new INCONCLUSIVE sentence's "whatever its blocks" contradicts the FAIL sentence.

Not checked: the full mutation lists (only the rows' kill paths were reasoned through, and only the R2 test was repeated), and any hardware behaviour beyond the UR-29 monitor's code.

---- terra-4f-recheck2.md

**Re-check: two minor findings remain.** The revised judge implements the requested verdict branches, including a late block on a loss-ended Run and a missing block attributed to the correct device. I did not run tests or mutations; the conclusions below are from the code and diff.

- **Minor — UR-34 still contradicts itself.** `design/18-uhd-radio.md:555` says an out-of-window block or the relevant silence loss is FAIL on any applicable ending. The next line says a non-client ending is INCONCLUSIVE “whatever its blocks,” which includes those FAIL cases. It also says “Every other verdict is INCONCLUSIVE” immediately before specifying PASS. Qualify the non-client ending as one with no established FAIL, then state the PASS condition separately. The added text otherwise has a named `*Test:*` line and puts history in the Changes table.

- **Minor — the post-block loss rehearsal depends on thread scheduling.** fake.rs:13852 (`crates/ezsdr-radio-uhd/tests/fake.rs:13852`) triggers device 1’s loss after *its* third sample-returning call, but does not synchronize that loss with device 0’s recorder. The assertion requires both recorders to contain a block. A sufficiently delayed device 0 can therefore make correct code fail the rehearsal; the counter establishes device 1’s progress only. The older rehearsal at fake.rs:13831 (`crates/ezsdr-radio-uhd/tests/fake.rs:13831`) also retains the misleading “while receiving” name and comment despite the earlier review’s evidence that its loss occurs before T0.

The duplicated silence literal at bundle.rs:71 (`crates/ezsdr-radio-uhd/tests/common/bundle.rs:71`) currently matches rx.rs:649 (`crates/ezsdr-radio-uhd/src/provider/rx.rs:649`). A future provider-only wording change would cause an INCONCLUSIVE instead of the intended FAIL, but the end-to-end silence rehearsal detects that drift. The `fill_trace` rehearsal explicitly verifies that the bounded trace dropped the open while the unbounded log retained it.

The requested mutation rows have minimal, uniquely scoped-looking anchors by inspection; I did not run the anchor checker or mutation gate:

| Row | Mutation |
|---|---|
| N8B4F-1 (`plan/maintenance/tools/mutations.json:36982`) | Widens the upper block window by one tick. |
| N8B4F-17 (`plan/maintenance/tools/mutations.json:37144`) | Removes silence loss as a missing-block FAIL cause. |
| N8B4F-18 (`plan/maintenance/tools/mutations.json:37154`) | Changes the matched silence message. |
| N8B4F-19 (`plan/maintenance/tools/mutations.json:37164`) | Makes a non-client end PASS after the block checks. |
| N8B4F-20 (`plan/maintenance/tools/mutations.json:37174`) | Reads TX opens from the bounded trace. |

`design/16-easy-api.md:118` and session.py:714 (`python/ezsdr/session.py:714`) now describe the PPS/source relationship consistently with UR-7f (`design/18-uhd-radio.md:256`).

My scenarios and verdicts:

- **Silence attributed to another device:** closed by the device-index match and a judge case; the latter does not independently exercise row parsing.
- **Client stop before a legitimate first block:** `captured_all` waits for both capture events or its ten-second horizon before stopping (two.rs:188 (`crates/ezsdr-radio-uhd/tests/common/two.rs:188`)). No premature stop path was found by inspection.
- **Start booked on one device only:** the silence rehearsal reaches FAIL for device 1; the message-drift protection is coupled to that rehearsal.
- **Late block followed by loss:** the judge checks the window before classifying the end; the case table exercises that ordering.
- **Rehearsal faults and scheduling:** `ReadFails` counts its own sample-returning calls as named, but does not order the other recorder; `fill_trace` checks its premise explicitly.
- **Threshold duplication:** the case table supplies boundary examples to `judge`; it does not implement a second verdict threshold.

Disposition status, including whether the new test distinguishes the previous code:

- **R1 — Closed:** the silence rehearsal would produce INCONCLUSIVE on the previous implementation, rather than the asserted FAIL.
- **R2 — Not fully closed:** the new rehearsal observes both blocks and a loss-ended INCONCLUSIVE, but that verdict was already produced by the previous implementation; its cross-device ordering is also unsynchronized.
- **R3 — Closed as coverage:** the filled-trace test distinguishes the bounded-log mutation, though the previous implementation already used the unbounded log and would pass it.
- **R4 — Closed:** both descriptions now match UR-7f; this is a text correction, not a test that fails on the previous code.
- **R5 — Not fully closed:** the omitted cases and verdict-printing qualification were added, but UR-34’s non-client-end wording remains contradictory.

---- sol-code.md

**Verdict: Hold step 8b-4. A refused two-device connect can leave the healthy X310 claimed.**

### Major

1. **A failed connect can retain the healthy board’s native handle.** UR-5h promises release before a refusal is reported. A lost answer during PPS setup goes through `Bundle::stamp_error`, which marks every leaf lost. Dropping the Rust leaves then puts both native handles in `KEPT`. The server can return the refusal and keep serving requests. In that process, reclamation requires the exact original effective `args`. A second process cannot reclaim the handle. The existing `Weak` assertions establish Rust object destruction and leave this native ownership path untested. UR-5h (`design/18-uhd-radio.md:208`) · set_time.rs:266 (`crates/ezsdr-radio-uhd/src/set_time.rs:266`) · bundle.rs:68 (`crates/ezsdr-radio-uhd/src/bundle.rs:68`) · uhd.rs:663 (`crates/ezsdr-radio-uhd/src/uhd.rs:663`) · catalogue.rs:211 (`crates/ezsdr-server/src/catalogue.rs:211`) · protocol.rs:2320 (`crates/ezsdr-server/tests/protocol.rs:2320`)

   ```text
   server1.connect([A, B])
     open A and B
     B.set_time_next_pps(0) returns a lost error
     connect refuses with device 1's error
   keep server1's input open
   server2.connect([A, C])
     find(A) returns no device, although A is healthy
   ```

   **VERIFIED in UHD 4.10 source:** `usrp_c.cpp:215–225` removes the native registry entry on free. `x300_impl.cpp:236–241,376–387` starts the claimer and releases it at destruction. `x300_eth_mgr.cpp:143–148` excludes a board claimed by another process. **INFERRED on an X310 pair:** the sequence above after a PPS call returns a code classified as lost. Separate pre-Run bundle refusal from native loss marking so a healthy sibling releases its claim. Keep the protection against freeing an unreachable handle. [UHD C registry](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/host/lib/usrp/usrp_c.cpp#L214-L225) · [X300 claim lifetime](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/host/lib/usrp/x300/x300_impl.cpp#L376-L389) · [X300 Ethernet discovery](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/host/lib/usrp/x300/x300_eth_mgr.cpp#L137-L149)

### Minor

2. **The bench helper can interpret a block on the wrong SampleClock and print PASS.** It looks up a clock by stream, then reads the block index with `ticks_in(map.domain)`. That checks the index against its own domain, leaving the selected clock unchecked. For example, if recorder 1 reports index zero on a different registered domain with a later origin, the helper uses stream 1’s T0 origin and accepts the block. The 4c test already checks `map.domain == clock.domain`. The 4f rehearsal that substitutes stream 0’s clock detects the printed step changing from 100 to 200 and leaves the wrong-domain counterexample open. bundle.rs:233 (`crates/ezsdr-radio-uhd/tests/common/bundle.rs:233`) · fake.rs:6844 (`crates/ezsdr-radio-uhd/tests/fake.rs:6844`) · fake.rs:13813 (`crates/ezsdr-radio-uhd/tests/fake.rs:13813`)

3. **An ordinary follower rate-read error loses its device index and records a comparison that never happened.** Open RX on both boards, let device 0’s read succeed and device 1’s return a non-loss error. `check_rates` caches only the text, and `rates_checked_of` treats the cached refusal as a completed comparison. The arm refusal omits device 1 and the Manifest says `device[1].rates_checked.rx = true`. A grid mismatch legitimately counts as a comparison. Retain the index and distinguish a failed read from a completed comparison when rendering the row. A failing `ref_locked` at arm likewise drops the index from the refusal text, although the fatal loss event retains it when applicable. core.rs:1177 (`crates/ezsdr-radio-uhd/src/provider/core.rs:1177`) · mod.rs:709 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:709`) · UR-30 (`design/18-uhd-radio.md:487`)

4. **Two rule descriptions need reconciliation.** RM-30 still enumerates RM-31 and RM-32 as the whole-configuration checks, although `violations` now also calls RM-39. UR-27 and UR-29 say a failed reference read only records `ref_locked_failed`, while the `lost: true` branch publishes `DEVICE_LOST` and skips the time read. Give the reference-read rule the non-loss qualifier and cite UR-29 for the lost branch. UR-5h’s release promise also needs to agree with UR-2’s native retention rule as part of finding 1. RM-30 (`design/07-radio-model.md:334`) · channels.rs:619 (`crates/ezsdr-radio/src/channels.rs:619`) · UR-27 (`design/18-uhd-radio.md:462`) · control.rs:706 (`crates/ezsdr-radio-uhd/src/provider/control.rs:706`)

5. **Several mutation descriptions overstate the behavior they exercise.** `N8B4D-21` disables the poll entirely. It claims the poll still runs using the construction instant, which is a different regression. Retargeted `N8B2B-13` and phase-7 `R09` collapse the list to one element, so at N ≥ 2 they trigger the length check before exercising the source change. Preserve the list length when mutating sources. `N8B4E-7` also drops the serial check on the first pass. Keep that pass intact so the row isolates the partial reopen. The static checker confirms anchor matching. N8B4D-21 (`plan/maintenance/tools/mutations.json:36820`) · N8B2B-13 (`plan/maintenance/tools/mutations.json:32625`) · R09 (`plan/phase7/tools/mutations.json:860`) · N8B4E-7 (`plan/maintenance/tools/mutations.json:36870`)

### Notes

- I agree with the dispositions on RM-39’s partial `CoerceReport`, the single wrong-epoch control at N = 2, and keeping the server and bench open loops separate. I also agree with dropping pre-open reservations for ordinary server Sessions. The native handle in finding 1 survives a refused assembly, so the one-live-Session guard cannot prevent that case. 4a disposition (`4a-dispositions.md:7`) · 4b disposition (`4b-dispositions.md:11`) · 4f disposition (`4f-dispositions.md:15`) · Plan overrides (`plan-dispositions-2.md:5`)
- The owner-approved N = 1 exceptions are present. `external/gpsdo` and `gpsdo/external` now register `Arbitrary`, and the server still skips discovery at N = 1. EA-16’s `next_pps` text tracks the new epoch. **VERIFIED in FPGA source:** `x300.v:297–302,428–453` divides the reference input for internal PPS and routes the selected PPS to the output. Exact edge alignment on the wired pair remains **INFERRED**. authority.rs:336 (`crates/ezsdr-radio-uhd/src/authority.rs:336`) · EA-16 (`design/16-easy-api.md:118`) · [X300 PPS logic](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/fpga/usrp3/top/x300/x300.v#L428-L453)
- `rules.py --base 3250af87 --renames …/4a-fix-renames.txt`, `rules.py --self-test`, and `git diff --check` passed. The bare `--base` invocation reports the superseded epoch test citation. Coverage judgments are from source and test inspection. The checkout remained clean. Rule checker (`plan/maintenance/tools/rules.py:23`) · Rename ledger (`4a-fix-renames.txt:1`)

### Independent failure scenarios and verdicts

| Scenario | Verdict |
|---|---|
| Two hints name A, a hint opens a different serial, or `[B,A]` is processed out of order. | **Covered.** The identity tests observe zero opens on failed identification, a refusal with both serials on mismatch, and the exact find/open order with explicit internal sources. **VERIFIED:** UHD discovery produces EEPROM serials and `device::make` searches again before choosing a result. protocol.rs:2203 (`crates/ezsdr-server/tests/protocol.rs:2203`) · protocol.rs:2272 (`crates/ezsdr-server/tests/protocol.rs:2272`) · protocol.rs:2334 (`crates/ezsdr-server/tests/protocol.rs:2334`) · [UHD `device.cpp:168–196`](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/host/lib/device.cpp#L168-L196) |
| B fails to open, fails validation after open, or fails reference lock. A later Session needs A. | **Covered** for ordinary drop, serial mismatch and one whole-bundle retry. **Uncovered** for native retention after a lost setup call, finding 1. A second simultaneous live Session through the same server is **impossible** under the connect guard. protocol.rs:2320 (`crates/ezsdr-server/tests/protocol.rs:2320`) · protocol.rs:2386 (`crates/ezsdr-server/tests/protocol.rs:2386`) · lib.rs:252 (`crates/ezsdr-server/src/lib.rs:252`) |
| Arms land on different numbered PPS edges, B sees no PPS, or mixed sources produce the wrong epoch. | **Covered.** The chain and distributor tests check the arms’ values and enclosing second. The delayed-arm and no-PPS paths exercise the real setup procedure on fakes. The 18-case table checks N = 1 and N = 2. **VERIFIED:** UHD selects the motherboard’s PPS input and arms its local timekeeper registers. fake.rs:6777 (`crates/ezsdr-radio-uhd/tests/fake.rs:6777`) · fake.rs:6891 (`crates/ezsdr-radio-uhd/tests/fake.rs:6891`) · fake.rs:13506 (`crates/ezsdr-radio-uhd/tests/fake.rs:13506`) · fake.rs:773 (`crates/ezsdr-radio-uhd/tests/fake.rs:773`) · [UHD `x300_mb_controller.cpp:110–116,155–169`](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/host/lib/usrp/x300/x300_mb_controller.cpp#L110-L169) |
| One stream goes to the wrong leaf or starts late. Both local starts can also say T0 while their physical starts differ. | **Covered** for routing and a late published first block. **Uncovered** for physical skew within the PPS check’s tolerance. **INFERRED example:** a follower PPS delayed by 1 ms can pass the 10 ms setup check and deliver a block stamped T0 about 1 ms later in physical time. The healthy fakes’ common clock supplies matching edges without modeling the wiring. I agree with 4f’s recorded interpretation of a bench PASS as local timing on both devices. fake.rs:6834 (`crates/ezsdr-radio-uhd/tests/fake.rs:6834`) · fake.rs:13818 (`crates/ezsdr-radio-uhd/tests/fake.rs:13818`) · set_time.rs:144 (`crates/ezsdr-radio-uhd/src/set_time.rs:144`) · device.rs:1840 (`crates/ezsdr-radio-uhd/src/device.rs:1840`) · [Ettus synchronization manual](https://files.ettus.com/manual/page_sync.html) |
| A’s rate pass, clock-loss flag, or successful read masks B. A delayed poll catches up several turns. | **Covered.** Tests check rates by leaf and direction, lock checks stopping at the first refusal, separate failure timers, one loss row per affected reference, and N = 1/2/3 poll scheduling. **VERIFIED:** X300 `ref_locked` combines LMK, radio-clock and IDELAY lock bits. mod.rs:2895 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:2895`) · mod.rs:2933 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:2933`) · control.rs:2164 (`crates/ezsdr-radio-uhd/src/provider/control.rs:2164`) · control.rs:2346 (`crates/ezsdr-radio-uhd/src/provider/control.rs:2346`) · [UHD `x300_mb_controller.cpp:600–610`](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/host/lib/usrp/x300/x300_mb_controller.cpp#L600-L610) |
| B is lost, A keeps streaming, the loss names A, or an admitted start or rate read slips past publication. | **Covered** for one indexed loss, a common cut, one mark per leaf, refusal at the lifecycle gate, and Run termination under the default policy. A rate read waiting on the gate and an RX owner racing the next start have explicit regressions. The separate control-poll window remains #129. Native release after a pre-Run loss remains uncovered. mod.rs:3063 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:3063`) · mod.rs:1641 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:1641`) · core.rs:2313 (`crates/ezsdr-radio-uhd/src/provider/core.rs:2313`) · fake.rs:13831 (`crates/ezsdr-radio-uhd/tests/fake.rs:13831`) |
| The bench prints PASS on a silent follower, an abnormal end after data, an opened-then-closed TX stream, or a capture on the wrong clock. | **Covered** for silence, abnormal end, TX opens, and both sides of the published-block window. **Uncovered** for a continuity map on the wrong domain, finding 2. fake.rs:13843 (`crates/ezsdr-radio-uhd/tests/fake.rs:13843`) · fake.rs:13852 (`crates/ezsdr-radio-uhd/tests/fake.rs:13852`) · fake.rs:13930 (`crates/ezsdr-radio-uhd/tests/fake.rs:13930`) · fake.rs:13968 (`crates/ezsdr-radio-uhd/tests/fake.rs:13968`) |

---- opus-sol-recheck.md

# 8b-4 — re-check of the Sol code-review fix round (Opus, read-only)

Checkout `~/local_work/Ez-SDRv4-8b4`, `work/8b4` at `282f7006` (fix = `HEAD~1..HEAD`, step = `3250af87..HEAD`). The tree was not touched (`git status` clean before and after).
What I ran: `cargo test -p ezsdr-radio-uhd -p ezsdr-server` in a copy on `/tmp`, made with fresh timestamps (`CARGO_TARGET_DIR=~/.cache/cargo-target/Ez-SDRv4-review CARGO_INCREMENTAL=0`). Every suite passed: lib 1006, fake 1065, server 115, plus the small binaries. `rules.py --base 3250af87 --renames 4a-fix-renames.txt` reports 0 problems; without `--renames` it reports the 4 expected renames. I removed the copy afterwards.

## Own failure scenarios (written before reading the dispositions)

| # | Scenario | Verdict |
|---|---|---|
| S1 | After a published loss, a call reaches a healthy leaf, because something relied on every leaf's native flag to refuse calls | **Holds.** No code reads the flag to refuse a call. `UhdDevice.lost` is read only in `Drop` (`uhd.rs:363,376,696,705`), and `FakeDevice::marked_lost` is only an observation point. Calls are stopped by `Core.lost` under `device_gate` (`core.rs:1114`, `1160/1170/1222/1527`, `close_device`). The old `Bundle.marked` was private and had no reader other than the marking itself. |
| S2 | A loss is published without its device index, so the lost leaf stays unmarked | **Holds, conservatively.** `publish_loss` passes `error.device` (`core.rs:1136-1140`), and every leaf error is stamped (`bundle.rs:69-74`, `395`). Errors built with `device: None, lost: true` (`core.rs:1161,1171,1224,1455,1528`) are made only when `is_lost()` is already true, so `device_lost_locked` returns early (`core.rs:1114`). A panic gives `None`, which marks every leaf (`mod.rs:479`). When `stream_device` returns `None`, the silence marks every leaf (`rx.rs:649`). |
| S3 | The Bundle finds the loss, and the Provider publishes it with a different index | **Holds.** The stamp has already marked the leaf that answered (`bundle.rs:70-72`). For a real device, `check_with` also sets the leaf's own flag (`uhd.rs:278-281`). The Provider's `mark_lost_of(other)` only adds a mark. |
| S4 | A second loss on another leaf after the first | **Holds on the native path:** a lost answer in flight is stamped (`bundle.rs:395`, `core.rs:2678` test), and `check_with` marks the leaf itself. A Provider-level second loss (silence, failing reads) is never published (early return, `core.rs:1114`). That leaf is caught only by the `answers()` check in `Drop` (`uhd.rs:696`). This is the window M1 below is about. |
| S5 | A healthy leaf is marked | **Only conservatively:** by `None` (a panic, or a stream whose device is unknown) or by an index past the last leaf (`bundle.rs:78`). |
| S6 | Dropping a healthy sibling writes to a device whose link is dead (F4) | **Not closed; it is reopened.** `Drop` reads `answers()` first (`uhd.rs:696`). If the link is up at that read and drops during `uhd_usrp_free`, the X300 `deinit()` throws out of a destructor. Before this fix, an N ≥ 2 Run that lost one device never reached this path: F2 marked every leaf. See M1. |
| S7 | `mark_lost_of` is called with an index out of range | **Holds:** every leaf is marked (`bundle.rs:78`). `bundle_mark_lost_of_marks_the_named_leaf_or_every_leaf_once_each` pins it, and N8B4G-4 mutates it. |
| S8 | The N = 1 path changes | **Marking is unchanged:** every loss marks the one leaf. **One behaviour change that is not text:** at N = 1 a rate read that fails without a loss is no longer held as the outcome. A later open (UR-36 reopen) reads the rates again, and `rates_checked` is `false` (`core.rs:1180-1183`). This matches UR-13b's new wording, but UR-30 is now incomplete (m3). |
| S9 | A healthy leaf's streamers are freed while a thread still uses them | **Holds.** `rx_recv`/`tx_*` clone the `Arc` and hold it across the native call (`uhd.rs:1039-1050`). The `UhdDevice` cannot drop while any `&self` call is in progress: a detached thread keeps `Core`, and `Core` keeps the `Bundle`. `RxStream`/`TxStream::drop` free only after the last `Arc` is gone. The new part is that a healthy leaf's streamers are now actually freed, including a continuous RX stream that was never stopped (see M1). |
| S10 | Per-leaf marks are ordered wrongly against `close_streams`/cleanup | **Holds (order unchanged).** `device_lost_locked` stores `lost` and then calls `mark_lost_of` (`core.rs:1124-1128`), and cleanup makes no device call once `lost` is set. The `Bundle` cannot be dropped while `device_lost_locked` holds `&Core`. The stamp marks before the error returns, so before any drop. |

## Findings

### Major

**M1. The fix also releases healthy siblings after a Run-time loss. That reverses F2, an owner-approved decision, and reopens the abort window Fable M3 gave as F2's reason. Sol's sequence did not need it.**

- Where: `core.rs:1128` (`self.device.mark_lost_of(device)`), `design/18-uhd-radio.md:477` ("a Run's other devices are released at its end"), `bundle.rs:29-31`.
- The decision being reversed: `plan/phase8b/01-device-bundle.md:6`, `:16`, `:72`, `:80`, `:104` (F2 says "whichever device is lost, mark every handle and keep it until the process ends; there is no window that releases a device assumed healthy (Fable M3)"). `:216` lists "mark only the lost handle and release the healthy one" as the **rejected** alternative. `:354` records the owner's approval ("F2：「okです」"). Fable's M3 (`plan/phase8b/reviews/01-device-bundle-fable.md:49-55`) gave three reasons:
  1. The minimal abort sequence below.
  2. "The healthy handle is freed with its continuous receive never stopped and its burst never closed with EOB: a teardown state N = 1 does not have, never run on the hardware."
  3. "The server gains nothing" (VERIFIED: one Session per process, `crates/ezsdr-server/src/main.rs:1`).
- None of `sol-dispositions.md`, the commit message, or the plan file mentions F2. All seven places in the plan still state F2.
- Sol's C1 sequence happens **before the Run** (`set_time_next_pps` lost while the Authority is built). Sol's own recommendation was to "separate the pre-Run bundle refusal from native loss marking". The stamp change alone (`bundle.rs:71`, and the `Bundle::new` path at `:106-110`) closes that sequence. The change to `Core::device_lost` is what extends the release into a running Run.
- Counterexample (INFERRED from F4 in UR-29, VERIFIED on the bench at N = 1; applying it to N = 2 is Fable M3's reasoning):
  ```
  two X310 on one switch, RX streaming on both (continuous stream cmd)
  switch blinks -> leaf 1 rx_recv answers lost:true -> stamp marks leaf 1 only
  Provider: device_lost(Some(1)) -> mark_lost_of(Some(1)); leaf 0 unmarked; no device call after this (leaf 0's RX never stopped)
  Policy abort -> finish -> modules/Bundle dropped (before finish returns the Manifest, UR-29)
  leaf 0 UhdDevice::drop: answers() succeeds (link back) -> close_streams + uhd_usrp_free on a streaming device
  link drops again during teardown -> poke32 throws out of ~rfnoc_graph_impl -> process aborts
  observable: no Manifest; KL-2's "the Manifest is written before the abort" is false at N >= 2
  previous code (F2): leaf 0 marked -> kept -> no teardown before the Manifest -> Manifest written
  ```
- The same change also adds an `answers()` read to every unmarked sibling's drop when the switch is dead (up to about 3 s per device, Fable `:117`) before the Manifest is written.
- Under AGENTS §9, when a review refutes the premise of a decision the owner approved, the decision goes back to the owner. Here the orchestrator re-decided it on its own, and the plan does not record that.
- Recommendation: narrow the change to Sol's case. Keep the per-leaf stamp in `stamp_error` and `Bundle::new`, so a refused connect before any stream releases the healthy device. Restore every-leaf marking in `Core::device_lost`, F2 unchanged: `mark_lost_of(None)`, or keep `device` only for the row and message. Revert the UR-29 sentence at `:477` to say only the refused connect.
  - Rejected alternative 1: keep the fix and take it to the owner as a reversal of F2. That needs Sol's "protocol client keeps the server open" premise weighed against M3. Even in that case, a retry with the same `args` already frees the kept device through `reclaim` (`uhd.rs:663-685`).
  - Rejected alternative 2: release at the end of a Run only after a stop is sent to the healthy device. That breaks UR-29's "no device call after the loss".
  - Prepare and arm refusals with a loss go through `device_lost`, so under the recommendation they would keep both devices again. Like the Authority case, they are refused connects in which no stream runs, and leaf 0 has an open but stopped streamer. If the owner wants those released too, a refusal-only path is the cleaner way (the `refuse()` helper at `mod.rs:62` could call `mark_lost_of(Some(i))` while `device_lost` marks every leaf only after `run`). That is a design question for the owner, not a fix-round edit.

### Minor

**m1. UR-2 is now false in two places that the disposition said would be fixed.**
- `design/18-uhd-radio.md:111`: "`…_of(i)` … stamp the error they return with `i`, and a `lost: true` answer marks every device lost (UR-29)".
- `design/18-uhd-radio.md:113`: "the `Bundle` marks all its leaves, once, at the one place it stamps a leaf's error (construction's count reads included), so a `Bundle` … that is dropped after any such answer … is kept".
- Under the code, only the leaf that answered is marked (`bundle.rs:69-74`, `106-110`). The Changes row at `:1069` does not list UR-2. The disposition C1 said "Spec: UR-2 / UR-29 … say which leaf". Only the Test line of UR-2 changed.

**m2. UR-29 still contradicts code on a lost `ref_locked` read at the poll (C4 is half closed).**
- UR-27 was fixed (`:462`). UR-29's list of loss sources (`:473`) still has no "uhd-control's `ref_locked` read" (code: `control.rs:706-708` publishes it).
- Its parenthetical still says, without qualification, "a failing `ref_locked` read is recorded as `timing { ref_locked_failed }` only: a device whose time it reads is not gone". That needs "that is not a loss".

**m3. UR-30's `rates_checked` text no longer lists every false case.**
- `design/18-uhd-radio.md:488` says the field is "false for one whose rates read was lost and for one no stream opened on that device". A non-lost failed read is now also false (`core.rs:1183`, test `ur_13_a_follower_s_failed_rate_read_is_no_comparison_and_names_the_device`). UR-13b says so, UR-30 does not.
- UR-13c (`:307`) "read once … every later open … re-enforces it, a pass or a refusal" is still true only because a failed read is now "no outcome". After a failed read the device is read again (at N = 1 too). Consider one clause: "a failed read is read again at the next open".

**m4. The follow-up "every arm open refusal names the device at N ≥ 2" does not hold for the T3 refusals, and the fallback names a device it does not know.**
- `open_refusal` (`mod.rs:246-248`) passes any message that already begins with `UR-13:` unchanged. Two `UR-13:` refusals do not name the device at two devices even though the stream lives on device 1:
  - the open flush's "UR-13: the open flush (UR-22) was not confirmed after 3 attempts" (`core.rs:857`, `:1504`);
  - "…could not read the device time for…" (`core.rs:1329`).
- `error.device.unwrap_or(0)` names device 0 for an error without an index (the `Bundle`'s own `UR-2:` refusals at `bundle.rs:236,269`). I believe RM-39 and the layout check make that unreachable at `arm` (INFERRED). `error.device.map_or(msg, |i| at_device(..))` would not guess.
- UR-13b's texts are consistent with the code: a mismatch names the device in `check_rates`, a failed read is named there, and a lost read is named through `open_refusal`. UR-13 promises no device name for the T3 refusals, so no spec text is false. KNOWN_LIMITATIONS has nothing affected.
- No test asserts a non-lost `rx_open`/`tx_open`/stop-on-open failure on device 1 (or 0) at N = 2. `grep -rn 'UR-13: device [0-9]: ' crates` finds only the four ref and rate cases (`mod.rs:2918,2939,2951,2978`).

### Notes

- n1. Freeing a healthy X3xx whose continuous RX was never stopped (S9 / M1 reason 2) has never run on hardware. If M1 keeps any release after streams start, the 8b bench plan should get an N = 2 B9 unplug step.
- n2. The N8B4G-10 name says "an open's lost rate read". The mutation removes the device name from every `open_refusal` that lacks a label. The name is narrower than the mutation, though its filter test does kill it.
- n3. The disposition says N8B2A-11 mutates "`Bundle::mark_lost` reaches leaf 0 only", but production code no longer calls the trait method `Bundle::mark_lost`; only tests reach it. Fine as a pin of UR-2's "`mark_lost` … reach every leaf".
- n4. `first_block_root_ticks` (`tests/common/bundle.rs:259-265`) checks only the first map. That is right for one artifact per stream.

## Rows

| Row | Mutates what its name says |
|---|---|
| N8B4G-1 | Yes. `stamp_error` with `None`. Killed by the (0,1) assertion. |
| N8B4G-2 | Yes. `device_lost` with `None`. Killed by `ur_29_a_loss_marks_the_leaf_it_names…`. |
| N8B4G-3 | Yes. |
| N8B4G-4 | Yes. An out-of-range index marks nothing. Killed by the `Some(7)` → (1,1) case. |
| N8B4G-5 | Yes. `None` marks leaf 0 only. |
| N8B4G-6 | Yes. |
| N8B4G-7 | Yes. |
| N8B4G-8 | Yes. The failed read is held as the outcome (`rates_checked` true); the text is unchanged. |
| N8B4G-9 | Yes. |
| N8B4G-10 | Yes, with the naming caveat in n2. |
| N8B4D-21 (renamed) | Yes. "the poll is never begun" matches `begin_poll` → `host.now()`. |
| N8B2B-13 / phase7 R09 | Yes. The list length is kept and every element's sources are swapped (R09: `time_source` internal for every element). |
| N8B4E-7 | Yes. The first pass keeps `found`, so its serial check holds; only the reopen is cut. |
| P346, P372, T42, N101-02/03/04, N8B2A-11/42/43/45, phase7 B33 (re-anchored) | Same program as before on the new text. `rules.py` finds each exactly once. |

## Spec rules asked about

- UR-2: false at `:111` and `:113` (m1).
- UR-5h: true for the code. "A refusal at any step drops the devices already opened" now also releases a healthy sibling natively.
- UR-27: true and in rule format.
- UR-29: the marking paragraph is true of the code. `:477` states the Run-time release that M1 questions, and the `ref_locked` parenthetical is stale (m2). The added sentence is acceptable in rule format.
- UR-34: true. The continuity-map clause matches `first_block_root_ticks`, and N8B4G-6 mutates it.
- RM-30 (`design/07-radio-model.md:334`): true (RM-31, RM-32 and RM-39 in both places) and in rule format.
- KL-2: becomes inaccurate at N ≥ 2 in the flicker race of M1 ("the Manifest is written before the abort").

## Dispositions

- C1: **closed for Sol's sequence** in code. The new tests fail on the previous code: `bundle_marks_only_the_lost_leaf_*`, `ur_07a_a_lost_pps_setup_on_device_1_marks_that_leaf_and_not_device_0`, `ur_29_a_loss_marks_the_leaf_it_names…`, `ur_13_a_lost_follower_reference_read…`. **Not closed as decided:** it goes beyond the finding into Run-time losses and reverses F2, an owner-approved decision, without bringing it back (M1). UR-2 is still false (m1). The plan's F2 is not superseded.
- C2: **closed.** The helper and the rehearsal are in place, and N8B4G-6 mutates the check.
- C3: **closed.** `ur_13_a_follower_s_failed_reference_read_at_arm_names_the_device` and `ur_13_a_follower_s_failed_rate_read_is_no_comparison_and_names_the_device` both fail on the previous text and outcome. Follow-up: the `open_refusal` naming is consistent with UR-13b, but "every arm open refusal" does not hold for the T3 refusals, and the `unwrap_or(0)` fallback guesses (m4). UR-30 is now incomplete (m3).
- C4: **RM-30 and UR-27 closed. UR-29 not closed** (m2).
- C5: **closed.** Each retargeted row mutates what its name says (one naming note, n2).

---- terra-sol-recheck.md

**One minor documentation finding remains; I found no major code finding in the paths reviewed.** The per-leaf marking change addresses Sol’s reported leak, subject to the verification limits below.

- **Minor — UR-29 still contradicts the reference-read behavior.** `design/18-uhd-radio.md:473` says a failing `ref_locked` read is recorded *only*, while control.rs:706 (`crates/ezsdr-radio-uhd/src/provider/control.rs:706`) publishes a `lost: true` read as `DEVICE_LOST`. UR-27 was corrected, but this sentence was not. Qualify it as a non-loss read.

- **Minor — UR-29 overstates release of unlost devices.** `design/18-uhd-radio.md:477` says a device that was not lost is not marked and the other devices are released. An unknown-device loss marks every leaf, including any healthy one (bundle.rs:76 (`crates/ezsdr-radio-uhd/src/bundle.rs:76`), provider/mod.rs:3125 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:3125`)). Also, an unmarked device that does not answer the drop-time probe is kept (uhd.rs:696 (`crates/ezsdr-radio-uhd/src/uhd.rs:696`)). The preceding paragraph describes both exceptions; the unconditional sentence should agree with it.

- **Note — the new fake tests prove marking decisions, not native release.** For example, provider/mod.rs:3107 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:3107`) checks the calls and provider/mod.rs:3114 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:3114`) infers release. The native conclusion follows from the drop implementation when the sibling answers; it is not directly observed by that test (uhd.rs:705 (`crates/ezsdr-radio-uhd/src/uhd.rs:705`)).

The arm refusal follow-up is consistent with UR-13b: failed rate reads are not cached and name the device at N ≥ 2; a grid mismatch remains a comparison and uses its specified wording (core.rs:1177 (`crates/ezsdr-radio-uhd/src/provider/core.rs:1177`), provider/mod.rs:57 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:57`)). `at_device` preserves the N = 1 text. I did not identify a conflicting KNOWN_LIMITATIONS entry in the material reviewed.

The inspected N8B4G-1–10 and named C5 retargets express their stated mutations; in particular, N8B4E-7 retains the corresponding serial checks for the remaining elements. I did **not** execute mutation rows, test the previous commit, or perform a complete anchor and rule-format check, so this is a static assessment, not evidence that every row is killed or every anchor is unique. No build or tests were run.

**Independent scenarios and verdicts**

- **A call after published loss:** guarded lifecycle calls and cleanup check the Provider-wide loss state; the two-device test checks a healthy-leaf start, lost-leaf stop, and cleanup (core.rs:1586 (`crates/ezsdr-radio-uhd/src/provider/core.rs:1586`), provider/mod.rs:3108 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:3108`)). No defect found in those paths; I did not exhaustively prove every call site.
- **Lost leaf unmarked, wrong index, or second loss:** Bundle stamps the actual leaf before returning the error, and a later loss on another leaf marks it independently (bundle.rs:59 (`crates/ezsdr-radio-uhd/src/bundle.rs:59`), bundle.rs:1556 (`crates/ezsdr-radio-uhd/src/bundle.rs:1556`)). Provider-originated known losses use their device; unknown losses mark all. No defect found in the traced paths.
- **Healthy leaf marked:** known-device losses mark only the named leaf; unknown-device loss intentionally marks all. The latter needs the documentation correction above.
- **Unmarked sibling with a dead link:** its drop probes the link and keeps the handle if it does not answer (uhd.rs:687 (`crates/ezsdr-radio-uhd/src/uhd.rs:687`)). This is a drop-time check, not proof the link cannot fail immediately afterward.
- **Out-of-range index:** falls back to all leaves and has a direct test (bundle.rs:77 (`crates/ezsdr-radio-uhd/src/bundle.rs:77`), bundle.rs:1575 (`crates/ezsdr-radio-uhd/src/bundle.rs:1575`)).
- **N = 1:** the one leaf is still marked on its loss and refusal formatting stays unchanged; no regression found by static inspection.
- **Healthy streamer in use during teardown:** native streaming calls hold an `Arc` to their streamer, and detached owners retain their state; cleanup skips closing streams after loss or detachment (uhd.rs:1038 (`crates/ezsdr-radio-uhd/src/uhd.rs:1038`), provider/mod.rs:912 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:912`)). No premature free found in the reviewed paths.
- **Mark versus cleanup ordering:** Bundle-originated losses mark before returning; Provider publication sets its loss state and marks before emitting the event, while cleanup skips `close_streams` after loss (bundle.rs:69 (`crates/ezsdr-radio-uhd/src/bundle.rs:69`), core.rs:1124 (`crates/ezsdr-radio-uhd/src/provider/core.rs:1124`)). No defect found in the traced ordering.

**Dispositions**

- **C1 — closed in the reviewed code**, with the native-release test limitation noted above.
- **C2 — closed statically:** the domain guard and its distinguishing test are present (tests/common/bundle.rs:261 (`crates/ezsdr-radio-uhd/tests/common/bundle.rs:261`)).
- **C3 — closed statically:** the new N = 2 assertions distinguish the previous refusal and cache behavior (provider/mod.rs:2933 (`crates/ezsdr-radio-uhd/src/provider/mod.rs:2933`)).
- **C4 — not closed:** RM-30 and UR-27 were corrected, but UR-29 retains the contradictory sentence identified above.
- **C5 — closed statically:** the named rows were renamed or retargeted; their execution and kills remain unverified.
