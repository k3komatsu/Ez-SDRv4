# Pre-freeze review of the 20 non-Kernel schemas

**Verdict — change before freezing.** Four findings warrant holding the freeze. Three concern radio events that can give a researcher a false account of what happened. The fourth is a conflict over which simulator documents the release promises to preserve.

I found no planned addition in issues #168–178 or stages S3, M1, M2 and S4 that inherently requires a non-additive change to these 20 documents. Several additions depend on preserving the distinction between a declared limit, a scheduled operation and an observed result.

## Review basis

I applied OV-10, OV-12 and OV-12b in `design/00-documents-and-crates.md:23–46`. In particular:

- A description or title can be corrected after the freeze. Narrowing a schema that currently accepts a value is a shape change.
- Adding an optional member can be additive. Assigning a different meaning to an existing value cannot.
- Vocabulary payloads evolve with their owning crate. The enclosing Kernel document keeps its version.
- A server frame shape change requires a new protocol. The server need not retain the previous protocol.
- JSON compatibility and Rust source compatibility are separate questions. Adding a member to a public struct constructed by literal can break Rust users even when the JSON change is additive.

**VERIFIED** means established by the committed source, rules, existing test assertions or a schema validation probe. **INFERRED** identifies a consequence or future compatibility risk that I did not reproduce.

The following path abbreviations keep the references short.

| Abbreviation | Directory or file |
|---|---|
| R | `crates/ezsdr-radio/src/` |
| U | `crates/ezsdr-radio-uhd/src/provider/` |
| M | `crates/ezsdr-mock-radio/src/` |
| S | `crates/ezsdr-sim/src/` |
| C | `crates/ezsdr-sink-capture/src/` |
| SV | `crates/ezsdr-server/src/` |
| K | `crates/ezsdr-kernel/src/` |
| P | `python/ezsdr/session.py` |

Schema names below are relative to `schemas/`, with `.v1.json` omitted. Design document numbers refer to the corresponding `design/NN-*.md` files.

## 1. Must change before the freeze

### F1. A command that never went out has an actual application time

**`radio/late_command_payload` — `applied`**  
**Class 1 · must change before the freeze · VERIFIED**

`applied` is mandatory and described as the actual instant applied. Its writers use it for several different facts.

| Scenario | Value written as `applied` | Evidence |
|---|---|---|
| Startup refused because synchronization finishes too late | Earliest possible startup | M `lib.rs:4049–4057`, U `mod.rs:860–866` |
| A booked receive segment moves later | Segment origin | U `rx.rs:415–425` |
| Restart would fall beyond a finite segment's cut | Calculated restart, although no restart is issued | U `rx.rs:750–775` |
| Replay reissue falls outside the record | Calculated aligned instant, although the port enters `Never` | U `replay/rx.rs:682–703` |

The Python warning at P `270–273` tells the researcher that the stream **started** at that instant. The bound case establishes that this can be false even without a subsequent hardware failure.

The definition is at R `lib.rs:989–994`. RM-11 is at design 07:141.

**Smallest change.** Give the event an explicit disposition and distinguish a candidate or planned instant from an applied instant. Make the latter absent when no command was applied. Preserve the requested instant and its clock. Change the warning accordingly.

**Breakage.** Both Providers, the payload's Rust literals, the Python warning and readers requiring `applied` need coordinated changes. Renaming the existing field or changing its meaning later would be non-additive.

### F2. Replay reports measured zero lateness when no measurement exists

**`radio/time_error_payload` — `late_by_ns`, `outcome`**  
**Class 1 · must change before the freeze · VERIFIED**

A UHD asynchronous report may have no timestamp. The conversion also discards a timestamp that cannot be converted. See `crates/ezsdr-radio-uhd/src/uhd.rs:774–784,1817–1820,3991–3996`. The last reference includes a `TimeError` with `tick: None`.

Replay accepts that report, selects `LateRadiated`, substitutes zero through `map_or(0, ...)`, and uses the current time for the event. See U `replay/tx.rs:1216–1236,1288–1300`. The host implementation keeps a tickless time error as a raw report only, U `tx.rs:1880–1883`.

Consequently a client can receive `outcome: "late_radiated"` and `late_by_ns: 0` without evidence of the report's instant. UR-28d defines the quantity by subtracting the start from the error tick, design 18:630,638.

There is a second, distinguishable use of zero for an inapplicable quantity in the Mock's `unclosed_burst` path, M `lib.rs:3421–3429`.

**Smallest change.** Permit an absent lateness when it is unknown or inapplicable. Define the disposition of an untimestamped Replay error explicitly. Give a definite radiation outcome only where the Provider has evidence for that assertion. Document the time source and rounding of a reported duration.

**Breakage.** Numeric-only readers and Rust constructors need updating. Making a required field optional is additive under OV-12b, but a historical zero cannot subsequently be distinguished from a real zero. That lost information is the reason to change it now.

### F3. The absence of a resume time can prompt an incorrect second transmission

**`radio/tx_underflow_payload` — `resumes_at`, `cause`**  
**Class 1 · must change before the freeze · VERIFIED**

UR-28 explicitly says that absence of a resume plan does not establish that the repeat ended, design 18:597–600. The implementation can emit an underflow for a report that caused no new drop and has no correlated plan, U `tx.rs:1854–1874`.

EA-16 and Python nevertheless say the transmission ended and instruct the user to start it again. See design 16:226–228 and P `250–258`.

There is also a concrete counterexample to the advertised interval of silence. The test at U `tx.rs:2821–2829` delivers a report at sample 102000 with an earlier resume plan at sample 100500. The payload description at R `lib.rs:937–944` would make the interval run backwards.

Replay can classify a late or failed refill as `starved` without observing an actual instant at which the device ran dry, U `replay/tx.rs:1267–1280,1290–1306`.

**Smallest change.** State the disposition independently of the resume plan, for example `ended`, `resume_planned` or `unknown`. Describe `resumes_at` as the correlated plan. Make the warning recommend restarting only when termination is established. Distinguish a report time from a known loss boundary when deriving an interval.

**Breakage.** An optional disposition can preserve old JSON documents. It requires a Rust construction change and corresponding warning changes. Existing records without a disposition must remain ambiguous.

### F4. The simulator promises both a freeze and permission to break it

**`sim/radios` — whole document, including stage and front-end definitions**  
**Class 2 · must change before the freeze · VERIFIED**

The generated description permits a `sim` minor to change the shape or numbers and refuse the old shape until the measuring tool lands. The same commitment appears in S `radios.rs:70–77`, design 08:22, design 11:134 and `KNOWN_LIMITATIONS.md:322–327`.

OV-12b requires an additive successor to retain earlier valid documents and their meaning. Its opaque-content provision identifies the owner of the version change. It does not supply the stated general exemption for a minor to reject an older form.

For example, a researcher could preserve an accepted `gain_table` today and have it refused after M1 changes the measuring convention.

**Smallest change.** Settle the promise before release. I recommend freezing the existing accepted form and numerical conventions, with any corrections made now, and removing the provisional exception from the schema description, SE-1, CH-13 and KL-68. Make later measurement formats additive where possible.

S3–S4 already have a workable additive path, `plan/maintenance/36-sim-impairments.md:631–639,752`.

**Breakage.** No existing documents need break. This removes the freedom to replace the accepted format in a later minor. Retaining that freedom requires an explicit, consistently scoped owner decision about the freeze itself.

## 2. Better before the freeze

### F5. One lateness value describes several different quantities

**`radio/time_error_payload` — `target`, `late_by_ns`, `outcome`, `resumes_at`**  
**Classes 1 and 4 · better before · VERIFIED**

There are three separate interpretation problems.

- **`send_asap`.** U `control.rs:849–851,882–886,1018–1019` computes a lead shortfall before finding a free interval. The test at U `tx.rs:3262–3284` requests sample 1000 and places the burst at 2044 because another booking occupies the earlier interval. P `263–265` describes the shortfall as how late the burst starts.
- **`late_at_device`.** The generated description at R `lib.rs:915–917` says nothing was transmitted. RM-11 explicitly allows another channel to have transmitted, design 07:149.
- **Joined bursts.** U `tx.rs:1897–1904` calculates lateness relative to the device burst's first instant and repeats it for every joined target. Subtracting an individual joined target from the report instant gives a different number. The reporting channel is available to the writer at U `tx.rs:1840–1846` but absent from the event.

**Smallest change.** Define the time basis for each outcome. Correct the multi-channel assertion. Report a moved booking's new start when known, using a field whose meaning is consistent across outcomes. Preserve the device-burst start and reporting logical channel where necessary to interpret a device report.

**Breakage.** Description and warning corrections are compatible. Additional optional evidence is additive in JSON. Changing `late_by_ns` to mean actual displacement everywhere would alter the interpretation of existing records.

### F6. Start results allow contradictory answers and have incompatible reader behavior

**`radio/start_result_payload` — `outcome`, `at`**  
**Classes 1 and 4 · better before · VERIFIED**

Both of these cases pass the committed schema:

- `{"action":1,"outcome":"started"}`.
- A `refused` result containing a valid `at` point.

RM-44 requires a start instant for `started`, allows one for `planned`, and gives none for `refused`, `not_started` and `uncertain`, design 07:482–490. It also requires an unknown outcome to be treated as uncertain.

R `lib.rs:1011–1036` uses a closed derived enum and an independently optional `at`. An unknown outcome fails ordinary Rust deserialization. Python already takes a conservative path at P `241–242,1871`.

The description of `started` also omits the held one-sample join exception, design 07:492. A client must not infer confirmed RF output from that answer.

**Smallest change.** Describe the allowed outcome/time combinations in the schema, enforce them in the producer representation or validation, and provide a conservative reader for future outcomes. Specify the primary-root rounding and the joined-sample exception.

**Breakage.** The conditional schema narrows malformed documents. Current compliant writers need no wire change. A tolerant consumption path can coexist with strict producer validation.

### F7. A frequency-reference loss does not identify the affected board

**`radio/clock_lost_payload` — `reference`**  
**Class 1 · better before · VERIFIED**

A two-device Provider can lose device 1's lock and later device 0's. Both events have the same Provider source and `{"reference":"frequency"}`. The writer knows the device and places it in a separate timing row.

See U `control.rs:1025–1036,3146–3164,3170–3180` and design 18:594.

A live event consumer cannot distinguish these failures. A later Manifest reader depends on a separate bounded record.

**Smallest change.** Include an optional device identifier in the Provider's declared device order. Specify that absence means unspecified. Keep the existing frequency reference and allow further reference kinds when implemented.

**Breakage.** Additive JSON change, with affected Rust constructors and strict payload readers needing adjustment. Do not assign device zero to historical events.

### F8. Rejection fields do not have the advertised vocabulary

**`radio/command_rejected_payload` — `action`, `kind`, `reason`**  
**Classes 1 and 4 · better before · VERIFIED**

R `lib.rs:1042–1050` says that later refusals omit the action ID and that `kind` is the Action's tag. RM-11 retains the ID whenever available, design 07:143.

U `core.rs:1398–1416` implements that retention. U `rx.rs:613–624` produces both `"start"` and `"command"` for receive failures depending on correlation. `"start"` is not a Kernel Action tag. The defensive overflow path at U `tx.rs:1898–1900` even has `"tx_report"`.

Python consequently interprets the strings and specific English reasons to decide whether to suppress a warning or assert that nothing happened, P `274–289,1353–1359`.

**Smallest change.** Define the actual refusal contexts, correct the ID-presence rule, and distinguish the Action tag from an uncorrelated Provider failure. Supply a stable reason code for cases in which the client must branch on the reason. Keep human-readable text.

**Breakage.** Documentation alone is compatible. Replacing existing `kind` strings or reason text would break present Python decisions. Add machine-readable distinctions before changing those strings.

### F9. Throughput has conflicting scope, and zero lead already has a meaning

**`radio/envelope` — `performance.*`, `timing.min_timed_command_lead_ns`, `timing.overflow_restart_gap_ns`, `replay`**  
**Classes 1 and 4 · better before · VERIFIED**, with future-device consequences **INFERRED**

RM-7 excludes Replay TX from the streaming throughput check. RM-32 and the implementation exclude both Replay directions. Compare design 07:99,389 with R `channels.rs:879–903`.

For example, two 200 MS/s receive channels at four bytes per sample amount to 1.6 GB/s. The current 10 GbE envelope says 800 MB/s, R `x3xx.rs:385–390`. A client applying the advertised ordinary aggregate test to receive Replay can reject a configuration the Provider admits.

There are related portability traps.

- Zero minimum lead already describes an ideal radio with hardware time, R `channels.rs:474–477,511–521`. It cannot later mean that timed commands are unsupported.
- The restart-gap description refers to `x3xx::rx_wait_ticks`, R `lib.rs:770–772`. That is an implementation-specific way to calculate part of a bound.
- Python knows four bytes per Replay sample and the current short-burst packet and gap rules independently of the envelope, P `510–512,532–534,1888–1901`. The latter correspond to X3xx terms at R `x3xx.rs:74–85`.

**Smallest change.** Align RM-7 with RM-32. Specify that the existing throughput values are the current direction-wide host-stream limits and that Replay uses its separate transfer terms. State the restart bound without requiring a Rust helper. Preserve zero's existing meaning. Add explicit capability or profile-specific terms when a different device actually requires them.

**Breakage.** The immediate corrections are annotations and rules. Future per-link limits, transfer widths and timing support can be additive. Reinterpreting the existing scalar limits as independent per-link limits would break old records.

### F10. The RF envelope accepts an undocumented positional form

**`radio/rf_envelope` — `allowed_bands[]`, `tx_enabled`**  
**Classes 1 and 4 · better before · VERIFIED by source inspection**

The schema requires each band to be an object. For example, `{"allowed_bands":[[0,100000000]]}` fails schema validation.

The derived `Band` struct also has a positional deserialization path. Both R `lib.rs:330–354,378–383` and U `mod.rs:292–300` deserialize the raw section without the object-only check that S `channel.rs:80–88` and S `lib.rs:128–132` apply in equivalent circumstances.

The enable-list default is also important for foreign clients. At R `lib.rs:621–626`, absent or null enables all channels, `[]` enables none, and `[true]` enables channel 0 while denying missing higher indices. The schema describes neither the default's effect nor the short-list rule.

**Smallest change.** Share an object-only RF-envelope reader between admission and the UHD pre-open check. Document the enable-list indexing, missing elements and null semantics.

**Breakage.** Positional inputs cease working. OV-10 already puts those inputs outside the compatibility promise. No currently schema-valid RF envelope needs to change.

### F11. The custom stage namespace consumes names reserved for future built-ins

**`sim/radios` — `$defs.Stage.oneOf[1].model`, `$defs.FrontEnd.model`, `version`**  
**Classes 2 and 4 · better before · VERIFIED**

The open branch excludes only `"gain_table"`. A stage such as `{"model":"fir","version":"X"}` satisfies that branch today. A server cannot register this as its own stage because custom IDs require two nonempty parts separated by a dot. Registration also refuses control characters and the reserved version `"-"`.

See S `stage.rs:240–260`, S `radios.rs:110–126,504–546` and design 11:135,146.

This matters directly to S3. A closed built-in `fir` can be added as a disjoint alternative if its shape stays disjoint from the current custom branch. Retrospectively excluding every undotted name from the existing branch would narrow the schema.

**Smallest change.** Express the existing registration namespace and reserved version constraints in the custom branches now. Keep model-specific parameters open.

**Breakage.** This removes schema-valid forms that no conforming custom implementation can register. Existing registered models such as `lab.fir` remain usable. The S3 keys themselves need not be introduced early.

### F12. An allowed phase can turn a gain correction through 180 degrees

**`sim/radios` — `GainPoint.deg`, `GainPoint.db`, `GainPoint.gain_db`**  
**Classes 1 and 4 · better before · VERIFIED**

CH-13 permits arbitrary finite phase values. S `radios.rs:770–779,796–816` folds phase by adding 180 before taking the remainder.

For the exactly representable value `1e20` degrees, floating-point addition loses the 180. The current expression returns 100 degrees. The mathematically wrapped angle is −80 degrees. The multiplier therefore has the opposite sign.

The distinction between the two gain fields is also easy to miss when generating a table. `gain_db` is a lookup coordinate. The configured radio gain is already applied under MR-33, design 09:238. The table's `db` is an additional amplitude correction, design 11:140–143 and S `stage.rs:465–466`. Writing the nominal 20 dB gain again as a 20 dB correction yields 40 dB in total.

**Smallest change.** Reduce large angles before the range adjustment, retain the negative direction at a 180-degree tie, and pin the numerical boundary cases. Explain the independent coordinate and correction in the generated descriptions before M1 produces measurements.

**Breakage.** Correcting the phase calculation changes reproducible sample values for affected inputs. Establish the numerical convention before promising old results. The gain clarification requires no format change.

### F13. Static simulator constraints are present in prose or code only

**`sim/channel`, `sim/fault_entry`, `sim/radios` — ranges, object keys and table constraints**  
**Class 4 · better before · VERIFIED**

Targeted Draft 2020-12 validation accepted examples that the corresponding readers refuse.

| File and member | Example | Reader |
|---|---|---|
| `channel.couplings[].gain_db` | `401` | S `channel.rs:88–91` |
| `channel.couplings[].delay_ns` | `4611686018427387905` | S `channel.rs:95–97` |
| `channel.noise_dbfs_at_0db_gain` | `{"rx":150}` | S `channel.rs:98–100` |
| `fault_entry.at_ns` | `4611686018427387905` | S `lib.rs:132–135` |
| `radios` radio and channel keys | Invalid Ident or channel `"65536"` | S `radios.rs:355–359,404–424` |
| `radios` gain-table points | Empty `points` | S `radios.rs:218–234` |
| `radios` delay keys | A positive decimal exceeding `u64` | S `radios.rs:471–494` |

The simultaneous use of transmit loop delay and receive delay is another explicitly refused combination, S `radios.rs:387–393`.

**Smallest change.** Encode the inexpensive, static limits, identifier patterns and nonempty collections. Document the remaining cross-map, rectangular-grid and resource-dependent checks at their containing objects. Keep #177's rate-dependent interpolation budget in admission.

**Breakage.** Tighter validators reject documents already refused by the implementation. This is precisely the useful narrowing to do before OV-12b applies.

### F14. A handshake silently consumes an unused body

**`server/request_frame` — `body_bytes`, `request.hello`**  
**Class 1 · better before · VERIFIED**

This header followed by one raw byte is accepted on the first request:

```json
{"request":{"op":"hello","protocol":2},"body_bytes":1}
```

SV `transport.rs:108–143` consumes the byte. SV `lib.rs:237–252` returns from the handshake before checking that the operation permits a body. The byte serves no purpose.

EA-2 through EA-5, design 16:21–40, define framing and protocol errors.

**Smallest change.** Apply the no-body check to the handshake and express the zero-body restriction for bodyless requests in the frame contract. Keep the existing framing recovery behavior.

**Breakage.** Clients sending unused handshake bytes will be refused. Compliant protocol-2 clients are unaffected by the reader fix. Changing the committed frame shape after freeze would require a new protocol.

### F15. Foreign clients can construct requests the schema cannot distinguish from usable ones

**`server/request_frame` — `advance`, `wait_for`, `StreamInit`, `ChannelRef`**  
**Class 4 · better before · VERIFIED**

`{"request":{"op":"advance"}}` passes schema validation. The server requires exactly one of `to` and `by`. Likewise `wait_for` requires exactly one of `within` and `until`, and each initial stream requires exactly one non-null `number` or `name`.

See SV `lib.rs:822–845`, `initial.rs:79–97` and `protocol.rs:64–94,143–165`.

The channel-name description still says names need a later stage, although the resolver uses them, SV `initial.rs:122–136,168–180,209–225`. Per-channel setting keys use canonical ASCII decimal numbers or selector names. The generated initial settings also leave the units of rate, frequency and gain implicit.

**Smallest change.** Encode the three exclusive choices with null semantics matching the reader. Document samples per second, Hz, dB, the key grammar, selector lookup and ascending logical channel order from EA-10a, design 16:99–100.

**Breakage.** Rejects malformed request forms already refused at runtime. The annotations are compatible. The shape corrections are cheaper before protocol freeze.

### F16. A read reply declares its body length twice

**`server/reply_frame` — `body_bytes`, `reply.result.read.size`**  
**Class 3 · better before · VERIFIED**

Both file reads and memory reads copy the same length into `size` and the body representation, SV `lib.rs:470–483`. The transport computes `body_bytes` again, SV `transport.rs:155–159`. Python uses the latter, `python/ezsdr/_client.py:120–132`.

A schema-valid peer could declare `size: 10` and `body_bytes: 1`. A new client must decide which number controls framing.

**Smallest change.** Use `body_bytes` as the sole count and remove `read.size`. If retaining both for existing clients, specify equality and require clients to frame by `body_bytes` and reject disagreement.

**Breakage.** Removal affects clients reading `size`, the Rust variant and EA-4. This is a good opportunity to remove the duplicate before freezing the protocol.

### F17. Optional reply members and the Python reader disagree

**`server/reply_frame` — `waited.index`, `waited.event`, `ran.manifest`, `ran.path`, `spec_ran.path`, `finished.path`**  
**Classes 1 and 4 · better before · VERIFIED**

The Rust options ordinarily serialize as explicit nulls, SV `protocol.rs:291–301,334–355`. The schema allows several of these members to be omitted. Python directly indexes `index` and `path` at P `2019,2300,2477,2509`.

A foreign server returning a timeout without `index` or a completed run without `path` can therefore produce a schema-valid reply that raises `KeyError`. A successful child run and a rejected child run also have different meaningful uses of `manifest`.

**Smallest change.** Declare whether omission and null are equivalent. Have Python tolerate both where absence is meaningful. Specify that `index` and `event` occur together and the conditions under which a child Manifest exists.

**Breakage.** A tolerant reader is compatible. Choosing mandatory nullable members instead would narrow the frame schema and impose additional obligations on other server implementations.

## 3. Can follow

### F18. Receive-loss causes look more diagnostic than they are

**`radio/rx_overflow_payload` — `cause`, `lost`**  
**Class 4 · can follow · VERIFIED**

For Replay, exhausted readout retries with all samples recorded produce `sequence`. A segment with no common recorded interval produces `overrun`. Neither case requires a corresponding firmware sequence or overflow report.

See R `replay.rs:658–679`, U `replay/rx.rs:1045–1065` and design 07:459.

**Smallest change.** Describe the values as receive-loss accounting categories, including their Replay mappings. Specify that the count is the missing sample positions on each channel. **Breakage:** none. No additional cause is needed for the existing behavior.

### F19. The short-lead timestamp is a readiness observation

**`radio/start_lead_short_payload` — `configured`, `lead_left_ns`**  
**Class 4 · can follow · VERIFIED**

The host reads the clock before issuing the command, U `rx.rs:514–529`. Replay reads it after setting up records, at the first eligible port's command check, U `replay/rx.rs:422–436,462–468`.

A client treating the difference as the exact duration of configuration work includes intervening work. The conversion to nanoseconds also truncates fractional nanoseconds, U `core.rs:1231–1233`.

**Smallest change.** Define `configured` precisely as the Provider's readiness check for the start, and document the conversion. Keep both root instants and the threshold. The strict positive lead check is already correct, R `timeline.rs:416–424`. **Breakage:** none.

### F20. A capture event is an intermediate artifact record

**`sink/capture_written_payload` — `artifact.partial`, `artifact.marks`, `artifact.uri`**  
**Classes 1 and 4 · can follow · VERIFIED**

The inherited description says `partial` is true for cleanup or abort, `schemas/sink/capture_written_payload.v1.json:82–94`. An ordinary Stop or cancellation can also produce a partial capture, C `lib.rs:262–269,337–342,552–573` and design 10:91.

Marks are attached to the final artifact records after the Run's cut, K `coordinator/ending.rs:483–501`. A `mem:` artifact may be reported even when its bytes were never held, design 10:92 and design 16:41.

A reader cannot infer that an empty marks list is final, or that an emitted URI guarantees readable bytes.

**Smallest change.** Describe the event as a capture-completion snapshot. Document the extra partial cases, final Manifest marks and memory retention semantics. **Breakage:** none. The existing ArtifactRef representation remains suitable.

### F21. The connection reply promises an equality the device clock need not preserve

**`server/reply_frame` — `connected.now`, `connected.start_instant`**  
**Class 1 · can follow · VERIFIED**

SV `protocol.rs:235–242` says the two instants are equal. SV `lib.rs:427–443` advances to T0 and then reads `now` separately. The latter reads the Authority, K `coordinator/state.rs:453–459`. UHD extrapolates the advancing device clock, `crates/ezsdr-radio-uhd/src/authority.rs:149–155,250–259`.

Thus a device-paced connection may return an instant later than T0.

**Smallest change.** Describe `start_instant` as the fixed T0 and `now` as the observation made for the reply. Keep both. **Breakage:** none.

### F22. `events` denotes both a count and an array

**`server/reply_frame` — `submitted.events`, `advanced.events`, `waited.events`, `status.events`, `events.events`**  
**Class 3 · can follow · VERIFIED**

SV `protocol.rs:281,288,301,306,323` uses the same word for an integer and a list. P `1752–1759` consequently tests the runtime type. EA-4's general statement that `events` is a count also needs the list exception, design 16:31–38.

**Smallest change.** Correct the description now. On the next otherwise necessary protocol revision, use `event_count` for the integer, preserving `events` for the array. **Breakage:** renaming requires a new protocol and client changes. This alone does not justify one.

### F23. A JSON Schema integer does not express the accepted number spelling

**`sim/seed` — root value**  
**Class 4 · can follow · VERIFIED**

The inclusive range through `2^53` is correct. Draft 2020-12 also regards `1.0` as an integer. The reader uses `as_u64()` and explicitly refuses decimal points and exponents, S `lib.rs:103–118`. Absence of the section means zero.

**Smallest change.** Describe the integer-token requirement and the absent-section default, consistent with SE-2 and OV-13. Apply the same explanation to other affected integer fields where foreign clients construct them. **Breakage:** none. A numeric range or `multipleOf` alone cannot enforce this lexical distinction.

## 4. Files I would retain as they are

I found no independent defect warranting a change to these three files.

| Schema | Assessment |
|---|---|
| `radio/alignment_error_payload.v1.json` | `lost` correctly describes sample positions lost to alignment on each channel. An alignment event and an overflow event can describe the same loss, as demonstrated at U `rx.rs:1811–1819`. The two counts must not be added. RM-11 and UR-17 already distinguish their roles. |
| `radio/rx_unread_payload.v1.json` | A single unsigned count is sufficient. The common recorded interval, its published prefix and the event's first unread instant determine the result. R `replay.rs:665–679` and U `replay/rx.rs:1045–1062` keep this separate from material never recorded. The event supplies the clock. |
| `sink/request_rejected_payload.v1.json` | The mandatory Action ID, Action tag and human-readable reason match the writer and the correlation needed by the client. Cancellation of an unstarted request correctly identifies the original request. C `lib.rs:327–342,712–722`, design 10:74–76 and P `2040–2065`. |

I would also retain the underlying shapes of `sim/seed`, `radio/start_lead_short_payload` and `sink/capture_written_payload`, subject to the annotation corrections above.

## 5. Planned additions and other Providers

**INFERRED**, based on the proposals in `issues.md` and the simulator plan. These are compatibility assessments, not findings that the proposed features already work.

| Planned work | Freeze assessment |
|---|---|
| **#168** Cancel a booked receive segment | An additional Vocabulary command can carry the identity returned by the original booking. Preserve the existing meaning of unqualified Stop. No new Kernel Action variant is necessary. |
| **#169** Probed and unverified USRPs | Device ranges and the verification declaration can travel in the binding and Provider-owned records. Preserve the existing RF safety envelope independently. Additional gain stages must not silently redefine the current gain value or limit. |
| **#170, #175** Multiple links and negotiated speed | Add per-link information and assignment where available. Retain the old aggregate and declared-limit semantics for existing documents. An observed speed must remain distinguishable from a declared speed. See F9. |
| **#171, #172** Repeatable LO phase and DC removal | These can be expressed through additional Provider configuration and capability declarations. The current envelopes need no new mandatory member. |
| **#173** SigMF frequency and datetime | The proposed metadata addition belongs in the SigMF output. The capture event already carries an artifact reference. No duplicate frequency or wall-clock fields are needed there. |
| **#174** Replay lead warning | Existing upload, preparation and issue terms provide the basis for the calculation. The warning does not require a new late-command meaning. |
| **#176** Running RX gain change | Preserve the current staged gain semantics. A distinct operation can describe the change. The unresolved capture-spanning behavior must be decided before implementation. A new signal or mark must distinguish two gain regimes in one recording. |
| **#177** Excessive interpolation window | A joint bound on rates and delay belongs in simulator validation. A narrower standalone `delay_ns` range would reject harmless configurations as well. This proposal does raise a separate behavioral-compatibility question for previously admitted Runs. |
| **#178** Native component parameter checking | The Executor can validate its own parameters before applying them. The server's existing opaque component values do not require a new frame representation. |
| **S3** Additional impairments | Add disjoint built-in stage alternatives, keeping model-specific coordinates such as FIR rate and PA input level within those alternatives. Reserve the existing dotted custom namespace now, F11. |
| **M1, M2** Measurement and comparison | Existing calibration coordinates, source and chain descriptions can remain meaningful. Additional measurement provenance or `bench.setup` can be optional and separately owned. F12 should be settled before measurement files become reference data. |
| **S4** Reference and clock offsets | Add `reference_ppm` and `time_offset_ns` when implemented, with absence preserving previous output. Applying reference error to LO and sample clock together avoids changing an existing key's numerical meaning, as decided in the plan at line 752. |

For a future untimed, half-duplex or asymmetric Provider, I would keep three distinctions explicit in the design review. A zero lead is a valid timing value. A direction-wide throughput bound is different from a physical link's capacity. A calibrated or staged gain setting is different from a total RF gain limit. None of these distinctions requires speculative mandatory fields in today's schemas.

## 6. Coverage and limits

I inspected all **20 committed schemas**, their generating Rust definitions, the connected writers and readers, the relevant Python handling, the specified design rules, issues #168–178 and the named simulator stages. All 20 passed the Draft 2020-12 schema self-check. I also exercised targeted document-validation examples, including the start-result, simulator range, custom-stage, RF band and server request cases.

I did not run the Rust or Python application test suites, regenerate schemas, run mutation tests, start a server, exercise hardware or measure a radio. The runtime findings above are based on implementation paths and existing assertions. I did not independently re-audit the 51 Kernel schemas embedded in the larger documents, establish physical RF behavior beyond the available evidence, or prove that every extreme numeric value is reachable through a real device.

I did not read `plan/maintenance/reviews/`. No repository files were changed.

**Recommendation:** resolve F1–F4 before declaring the freeze. Take the static narrowing and protocol cleanup opportunities in F5–F17 while the existing files remain editable. Keep the remaining annotation corrections separate from the decision to freeze the shapes.