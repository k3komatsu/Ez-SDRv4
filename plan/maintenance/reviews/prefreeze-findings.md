# Findings of the pre-freeze review (2026-12-25)

Brief: [39-prefreeze-review](../39-prefreeze-review.md). Read at `2a6d08a5` (landed as `70acb99c`). Reports, unchanged but for their link paths:
Kernel [Fable](prefreeze-kernel-fable.md) (KF) and [Astra](prefreeze-kernel-astra.md) (KA); Radio [Fable](prefreeze-radio-fable.md) (RF) and [Astra](prefreeze-radio-astra.md) (RA);
Simulation [Fable](prefreeze-sim-fable.md) (SF) and [Astra](prefreeze-sim-astra.md) (SA); Data path and Python [Fable](prefreeze-data-fable.md) (DF) and [Astra](prefreeze-data-astra.md) (DA); across, [Neon](prefreeze-across-neon.md) (X).

The middle column is the reviewers' own claim, shortened; the last column is the orchestrator's view. **owner**: the owner decides before the freeze. **fix**: the code or text breaks an accepted rule, repaired without a decision.
**later**: can follow v4.0. **pass**: not taken, with the reason. "Read" means the orchestrator read the code behind the claim; nothing here has been run unless it says so.

## A. Before the freeze: the Kernel's shapes and rules

| # | Findings | The reviewers' claim | View |
|---|---|---|---|
| A1 | KF F1, KA preliminary, RF-1, DF DP-1, X-01 | OV-12 lets no document grow; M11, K7 and R6 call added fields additive | **decided** (owner, 12-26; [reviews](additive-documents-dispositions.md)): an added optional member or alternative makes the next version, and a reader keeps the older ones (OV-12b). X-01's way, ignoring unknown members, is not taken (invariant 39). The rule is about documents; a Rust type with public fields or a closed enum still breaks its users when it grows, which is A20 |
| A2 | KA K09, KF F5, RA R08, DA DP-07 | `Action::Command` and its template drop the verb's namespace, so two Vocabularies' `cancel` cannot be told apart | **decided** (owner, 12-26): `Command` and its template carry the required `ns`, and each receiver matches it |
| A3 | KA K06, SF SIM-2 | A misspelt section (`radio.rf_envelop`, `sim.chanel`) is kept as information and its check never runs | **decided** (owner, 12-26): `validate` and `plan` refuse a section under a registered Vocabulary's prefix, or under `ezsdr`, that no rule reads (SB-31); any other stays information. With it: `ezsdr.rf_path` and an entry of `ezsdr.arm_order` refuse a member they do not know (found in the review of OV-12b) |
| A4 | DA DP-04 | One failed `stop` of a Sink drops the artifacts it had already finished from the Manifest | **decided** (owner, 12-27): `stop` returns the finished artifacts and its failure together, and the Manifest keeps both (MA-26) |
| A5 | KF F4, X-12 | Inputs use the output type `ArtifactRef` and must carry three members KC-9 refuses (KL-27) | **decided** (owner, 12-27): a small `InputRef` |
| A6 | DF DP-2 | A capture's `ArtifactRef` does not say whether its bytes are cf32 or sc16 | **decided** (owner, 12-27): `contract`, optional, written by the capture Sink |
| A7 | KF F3 | A profile pins an exact Module version and a Spec a component's hash, so the first patch release refuses saved files | **decided** (owner, 12-27): both optional; a written Module or profile version is the caret requirement of MA-33, one registered version must satisfy it, a written hash must be equal (SB-22e, MA-19b) |
| A8 | KA K10, DA DP-05, X-02 | A Link's memory-domain pairs count in both directions, and equal domains pass without asking the Link | **decided** (owner, 2026-12-27): only the ordered pairs a Link declares. Built |
| A9 | KA K01, KF F8 | `ResourceReq.needs` reserves a resource and tells nobody which | **decided** (owner, 2026-12-27): `needs` is removed. Built |
| A10 | KF F8, DF DP-6 | Detached Leases, `Adopt` and `Renew` have no way in: the only server refuses them | **decided** (owner, 2026-12-27): the detached Lease leaves v4.0. Built: with only the attached one there was nothing to choose, so the Lease type and the Manifest's `lease` member went; `Release`, then the same as `Stop {}`, went too, and the cleanup step is `write_manifest` |
| A11 | KA K07, RA (users), SA SIM-11, DF DP-9, X-03 | After a refused change the getter and later checks read the refused value (KL-23) | **decided** (owner, 2026-12-27): a refusal at receipt puts the earlier value back. Built (`7810badf`) |
| A12 | KA K08 | A schedule entry cannot name the stream clock it counts in (KL-26) | **later** under A1 (an optional member); **owner** if A1 is declined |
| A13 | KA K11, SA SIM-08, KF F7, X-07 | A Session's record cannot reproduce a Run exactly: advances, child horizons and action references are missing | **decided** (owner, 2026-12-27): RS-20 is withdrawn; the log is for checking what was done |
| A14 | KA K12, DA DP-06 | SC-9 and SC-20a promise a path with no allocation and no parking; the shipped path allocates and locks | **decided** (owner, 2026-12-27): the texts say what holds |
| A15 | KA K13 | `host_bytes()` returns the whole slot, stale bytes of an earlier block behind a short one | **fixed** (`36a45fcf`): a short block shows its own bytes |
| A16 | RA R01 | `BurstRecord.wraps` saturates at `u32::MAX`: 43 s for a two-sample repeat at 200 MS/s. The tracker belongs to the Radio Vocabulary | **decided** (owner, 2026-12-27): both counts become 64 bit. Built |
| A17 | KA K04 | `Max(3)` picks 3, `Range { max: 3 }` picks 1 | **decided** (owner, 2026-12-27): `nearest` with bounds, `range` only filters, `min` and `max` go. Built (`7810badf`) |
| A18 | KA K03 | The scan for placement words refuses innocent names (`environment`, `island`) and can be bypassed | **decided** (owner, 2026-12-27): the scan for six words goes. Built |
| A19 | SA SIM-01 | `arm_after` and `ezsdr.arm_order` say one thing twice, and a dangling `arm_after` is dropped silently | **decided** (owner, 2026-12-27): `ezsdr.arm_order` only. Built |
| A20 | KF F2, SF SIM-5 | Module authors build descriptors by literal, so an added field breaks them | **decided** (owner, 2026-12-27): `#[non_exhaustive]` and `new` on the types that can grow. 78 structs and 14 enums may grow; the rule is OV-12c. Built (this commit): [43-growable-types.md](../43-growable-types.md) |
| A21 | RA R09 | `validate` admits a scheduled retune that every radio refuses, and the Run goes on | **later** under A1: an optional member of `KeyDecl`. KL-35 names the symptom |
| A22 | KF F6, X-06 | The instant of an untimed action is recorded as a coercion of a key that does not exist, without its clock | **decided** (owner, 2026-12-27): `at` in the outcome. Built |
| A23 | DA DP-08 | An Executor's components can take no command, and OV-12a does not list that refusal | **decided** (owner, 2026-12-27): OV-12a's list becomes conditions, his idea (four; the reviews added the fifth, which he confirmed); this is one of its examples |
| A24 | SA SIM-09 | A `ScheduleHandle` of one Authority can cancel another's callback | **decided** (orchestrator, 2026-12-27): TM-16c says a handle is its Authority's; the type joins A20, so that a check can follow |
| A25 | X-04 | A hot event's payload stands in the Manifest as an array of bytes | **decided** (owner, 2026-12-27): the drain writes a hot payload as its named object; the three hot schemas go. Built |
| A26 | X-05 | `Binding.selector` cannot hold a table of channels | **pass**: `environment` can (KA, SA and KF agree that #169 needs no Kernel change) |
| A27 | X-02 | A GPU buffer has no owner that hears the last reference drop, and memory domains have no kind | **later**: `SampleBlock`'s fields are private, so an owner can be added (KA, SA) |
| A28 | X-10 | `Executor::step` names no Island; OV-12a ties another thread to `affinity`/`rt_policy` | **decided** with A23 |
| A29 | X-09 | `HardwareTimed` has no user; `deterministic` is claimed unconditionally; a scheduled Stop and a later start | **pass** on the class (the timed retune needs it, [38](../38-timed-retune.md)); the Stop order is KL-35; `deterministic` with A13 |
| A30 | KA K02 | A plan is validated twice | **later**: internal since the stages left the public API; SB-39's text needs a look |
| A31 | RA R10, KF F9, KL-65 | The common start waits for unrelated streams, silently | **pass** on the rule (owner, 12-24). A warning can follow |
| A32 | X-11 (1) | Past 1000 events of a row, captures carry no mark and look clean (KL-48) | **decided** (owner, 2026-12-27): past the bound each artifact still gets the first mark of a kind, and `more: true` when others were left out. Run on the Mock: a receive gap is still seen in `continuity`, so the loss is for the other kinds |
| A33 | KF F10 | Small names: `UnknownKeyPrefix`, M11's text, `EpochRef` | **done** with A20: `UnknownKey { key, reason }`; `EpochRef` **later** under A1 |
| A34 | review of A4 (Neon) | A Sink's `stop` that a deadline abandoned can hand in its artifacts between `record_marks` and the Manifest's copy: such an artifact carries no mark (RS-30, KC-42) | **fixed** (`7810badf`) |
| A35 | re-check of A23 (Neon) | OV-12b counts only a new optional member or alternative as additive, so a wider range of a value a document holds (`delivered_per_source_kind` past 100 000, a `NodeId` other than 0 for several nodes) would be a Kernel major | **decided** (owner, 2026-12-27): OV-12b says additive by a principle, what accepts more and changes no older document's meaning |
| A36 | review of A7 (Astra 3) | `connect` derives its Spec from the Provider handed under each binding's name, so the one object KC-4 asks for two bindings of one description is refused at the second name, and two objects are refused by KC-4 | **fixed** (`36a45fcf`): the group's one object is looked up, as KC-4 says |
| A37 | review of A7 (Astra 8) | A binding description spells the selector as JSON, so `1` and `1.0`, equal under SB-6, name two instances, and a child written the other way is refused (RS-25a) | **fixed** (`36a45fcf`) |

## B. Before v4.0 has users: Radio, simulation, Python

| # | Findings | The reviewers' claim | View |
|---|---|---|---|
| B1 | KA K05, RA R05 | A Reactor's setting is never checked against the radio's range | **fix**, [repaired](prefreeze-fixes-dispositions.md). |
| B2 | DA DP-09 | `next_at()` can start one sample late at a fractional rate | **fix**, [repaired](prefreeze-fixes-dispositions.md). The X3x0 rates are whole ticks and not affected |
| B3 | RF-3, DA (student) | A radio profile without `radio.rf_envelope` transmits at a default 1 GHz; an example can reach a radio through `EZSDR_PROFILE` | **decided** (owner, 2026-12-27): a real radio refuses a transmit channel in use without the section, at connect; receive only and the Mock need none. Built (`fc14e007`) |
| B4 | DF DP-3, DA (researcher), X-11 (2) | A late `capture(at=t)` returns later samples with no error (KL-22) | **decided** (owner, 2026-12-27): it raises, and `pieces` still reads the samples. Built (`0428502b`) |
| B5 | RA R12, DA DP-10 | `rx={0: [1, 0]}` is taken as a set, so rows can belong to the other antenna | **decided** (owner, 2026-12-27): an order that is not ascending is refused. Built (`7810badf`) |
| B6 | RF-5, RA R06 | `path_delay_samples` says 45 for every rate; the bench measured 35 to 44 | **decided** (owner, 2026-12-27): the claim is withdrawn. Built (`74e41e24`) |
| B7 | RF-4 | `random_unless_timed_tune` is declared though no timed tune exists | **decided** (owner, 2026-12-27): `random`, by the measurements of Phase 8; repeatable phase is #171. Built (`74e41e24`) |
| B8 | RF-10 | Host transmit is admitted up to 800 MB/s though 200 MS/s underflows (KL-5) | **decided** (owner, 2026-12-27): the limit stays the link's, 800 MB/s; an underflow is a warning in Python (`0428502b`) |
| B9 | RF-7, RA R03, SA SIM-03 | `image`, `links` and `master_clock_hz` do nothing | **decided** (owner, 2026-12-27): removed, with a refusal that says what to write; both 10 GbE links are #170. Built (`648d7154`) |
| B10 | DF DP-5 | One channel gives `(n,)`, two give `(channels, n)` | **decided** (owner, 2026-12-27): numpy's rule, `0` gives `(n,)` and `[0]` gives `(1, n)`. Built (`7810badf`) |
| B11 | DA DP-01, DF DP-7 | A capture is spelled as a parameter change, with a second verb and key for memory | **decided** (owner, 2026-12-27): a capture is a `Command`. Built (`146a02d0`) |
| B12 | SF SIM-1 | `sim.radios`, stages and front ends are days old and would be promised | **decided** (owner, 2026-12-27): `sim.radios` is provisional in v4.0. Built (`74e41e24`) |
| B13 | SF SIM-3, SIM-4, SIM-5, SA SIM-02 | User stage ids collide with later built-ins; two keys for one delay; `hash` is a label | **decided** (owner, 2026-12-27): a user stage's name has a dot, `hash` becomes `version`; the delay names stay, since a loopback cannot tell the two directions apart, and writing both counts is refused. Built (`74e41e24`) |
| B14 | SF SIM-6, SIM-7, SA SIM-06 | The order of a sum is normative; noise shifts after a gap | **decided** (owner, 2026-12-27) with B12: the noise follows the instant, and its key is `noise_dbfs_at_0db_gain`. Built (`74e41e24`) |
| B15 | RF-2 | One gain limit for every transmit channel | **later** under the separate-section decision of 12-24 |
| B16 | RF-9 | Members nobody fills: `LateCommandPayload.key`; the bench's `measurement` schema is frozen | **fixed** by the principle of B9 |
| B17 | RA R02, R04 | Drop `Block` on radio receive links; settings addressed to a stream | **decided** (owner, 2026-12-27): nothing changes but the text: a radio cannot wait, and `block` tells at once that samples were lost |
| B18 | SF SIM-9 | A 64-bit seed does not survive a browser | **decided** (owner, 2026-12-27): `sim.seed` ends at 2^53 |
| B19 | DA DP-11 | An artifact of another Session can take a capture of this one from memory | **fixed** (`7810badf`) |
| B20 | DF DP-4, DP-11, DP-13 | `pieces` hides a timeout; Ctrl-C ends the Session; keywords that only raise | **fixed** by the rule of D3 (`7810badf`, `0428502b`) |

## D. Silent results and guesses (search of 2026-12-27)

The owner doubted that the silent cases above (A11, A32, B3, B4, B5) are all of them. Six read-only searches by code reading, nothing run: [Python](silent-python.md) (P), [documents](silent-documents.md) (F), [USRP](silent-usrp.md) (U), [data](silent-data.md) (C), [record and simulation](silent-record-sim.md) (R), and [the known limitations sorted by cause](silent-limitations.md) (L).
Order (owner, 12-27): table A first, then this table with B, the most harmful first. "Read" means as above. A refusal that is new to a running script belongs before v4.0; a warning can follow.

| # | Findings | The claim | View |
|---|---|---|---|
| D1 | F1, P5 | `waveform()` drops the channel count, so a Spec's one-channel waveform on a two-channel stream is split between the channels | **decided** (owner, 12-27): an optional `channels` on the input, checked by the radio |
| D2 | P2, U1, C1, R3 | A transmit component beyond full scale is clipped; the Mock counts it, the USRP Module does not, Python says nothing | **decided** by the rule of D3: a warning at the call. Built (`0428502b`) |
| D3 | P3, C2 | `capture()` returns a plain array for a capture the Run marked (underflow, late burst); the SigMF file has no marks. A scheduled Action the radio refuses raises nothing either: it is an event in the Manifest (EA-16) | **decided** (owner, 2026-12-27) by one rule for D3 to D6 and D11: not done is an exception, done but not as asked is a warning |
| D4 | R1 | A Run whose cleanup failed ends `completed`; Python never reads `cleanup_failures` | **decided** with D3: a warning |
| D5 | P6, F2, U5 | `coercion: warn`, the default, warns only in the Manifest | **decided** with D3: a warning at the call |
| D6 | P9 | A late transmit instant is moved and `repeat` returns as if it were met | **decided** with B4: refused when late at the call; late after acceptance, it starts at the next boundary of the period counted from `at`, with a warning. Run: today the phase is arbitrary |
| D7 | P1 | `sdr.rx.frequency = x` or a misspelt attribute is accepted, sends nothing and reads back | **decided** (owner, 2026-12-27): assigning to a name that does not exist raises and names the right spelling |
| D8 | P4, P7, P8, P10 | A fractional sample count is truncated; `wait_for` accepts a kind that does not exist and has one cursor for all kinds; `aligned()` skips `stop` and `set` | **fixed** by the rule of D3 (`7810badf`) |
| D9 | U2 | `allowed_bands` judges the carrier only; the signal can reach half its rate outside | **decided** (owner, 2026-12-27): the whole range carrier ± rate/2 is judged. Built (`fc14e007`) |
| D10 | U3 | The LO's lock is never read; an unlocked tune gives a clean Run | **decided** (owner, 2026-12-27): refused when the LO does not lock. Built (`fc14e007`); the bound of 100 ms is INFERRED, to be measured on the bench |
| D11 | U4 | A send that comes up short ends a repeat for good; only a Manifest row tells | **decided** by D3's rule; its event is still to be checked |
| D12 | F3, R2, L KL-20 | `sim.*` in a USRP profile, or aimed at a name that takes no fault, is accepted and applied by nobody | **decided** (owner, 2026-12-27): refused. Built (`648d7154`) |
| D13 | F4, F6, F7, F8 | `ezsdr.capture`, an Executor binding's `selector` and `profile`, extra `params` of a capture and `resources.<name>.extensions` do nothing | **decided** (owner, 2026-12-27) with B9: removed or refused. Built (`648d7154`) |
| D14 | F5 | A radio without `ezsdr.rf_path` is recorded as `hardware_in_loop` | **decided** (owner, 2026-12-27): `ezsdr.rf_path` goes, and a real radio has one class, `hardware`. Built (`648d7154`) |
| D15 | C3, C4 | A channel invalid at a capture's start has no SigMF annotation; a request not started when the Run ends vanishes | **fixed** (2026-12-28) by the rule of D3, with the late receive start. Run on the Mock: the request vanished |
| D16 | R4, R5, L KL-18(a) | A random transmit stage becomes periodic on a repeat; `noise_dbfs` is not at the receiver's output; a fault shifts all later noise | **decided** (owner, 2026-12-27) with B12 and B14. Built (`74e41e24`) |
| D17 | L | 22 of the 59 known limitations have a cause in our own design. Beyond the rows of A, B and D: KL-35 (a scheduled restart passes `validate`), KL-61 (DC removal cannot be turned off), KL-16, KL-66 (#168), KL-14, KL-58, KL-64, KL-53, KL-24, KL-8, KL-28, KL-30 | **decided** (owner, 2026-12-27): the build identity before v4.0 (`74e41e24`); #172, #173, #174 and #175 after it |
| D18 | review of A6/D1 (Opus) | A component gets a declared input's bytes by hash, not its `InputRef`, so the burst it sends states no `channels` and no `contract`, and a one-channel waveform on a two-channel stream is split as before: D1 and D19 stay open for Rust components (`responder.rs`, `beacon.rs`; the shipped server has none) | **fixed** (`36a45fcf`): an admitted burst takes what the Run's inputs declare |
| D19 | review of A6/D1 (Opus m4) | An sc16 capture's record copied into `inputs` or a schedule was read as cf32 by both radios: refused only if a pair decoded as non-finite, otherwise wrong samples on the air with no error | **decided** (owner, 12-27): an optional `contract` on the input, written by `waveform()`; both radios refuse another than cf32 |
| D20 | blind prediction of A11 | `start(frequency={0: 2.4e9, 1: 99e9})` is refused for channel 1, and channel 0 stays changed: the next `start` records there with no error. Run on the Mock | **fixed** (`7810badf`): the earlier values are put back |
| D21 | question for D9 | A Session refused at connect said only that it ended while connecting; the reason was in `termination` alone | **fixed** (`7810badf`): the reason is in the text |
| D22 | question on Specs | `ComponentDescriptor.kind` was required and nothing read it; the two names differ in nothing the code or a rule states | **decided** (owner, 2026-12-28): the member goes, and with it the names Processor and Reactor; the one word is Component |

## C. Can follow v4.0

RF-6, RF-8, RA R07, R13, SA SIM-10, X-08 (X3x0 terms in the Radio Vocabulary: the plan of 12-24 for after the freeze); RF-11; RA R11 (with #168); SA SIM-04, SIM-05, SIM-07, SIM-12; SF SIM-8, SIM-10, SIM-11;
DA DP-02, DP-03, DP-12; DF DP-8 (its wording before the freeze), DP-10, DP-12, DP-14; X-06 (the Executor drops an action's id), X-11 (3, 4).
SA SIM-07 (an extreme path delay can exhaust memory) and DA DP-12 (a component's bad parameter is not refused) are defects of rare inputs: Issues #177 and #178 (2026-12-29; an update for a stopped component is refused since), not freeze work.
