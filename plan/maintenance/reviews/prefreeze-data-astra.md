# Ez-SDR v4 pre-freeze review

**I would change five Kernel decisions before freezing.** The most consequential are what happens to completed artifacts when a Sink fails, what a Link promises about memory transfers, and which actions an Executor is allowed to accept.

I would also shrink the capture interface. It currently makes a request for samples look like a configuration change, then spends considerable effort recovering the distinction.

I found one concrete sample-alignment error in Python, independently of those design questions.

This was a read-only review. I made no edits, ran no builds or tests, and did not open the three excluded files.

## How I approached the review

Before reading the justifications, I wrote down the failure scenarios I wanted the design to survive.

- A recorder loses its disk during the last capture of an otherwise successful experiment.
- A slow recorder shares an execution thread with a latency-sensitive Processor.
- A unidirectional GPU transfer is selected for the opposite direction.
- A capture requested on a fractional sample grid starts one sample late.
- A researcher supplies channels in antenna order and assumes the array follows that order.
- A second Session accidentally consumes the first Session's artifact reference.
- A frontend replays an experiment containing a cancellation while a Reactor generates additional Actions.
- A new radio or Processor needs an operation the original implementation did not anticipate.

I then followed those paths through the code and checked the decisions against the accepted rules.

I use **VERIFIED** for behavior established by reading the implementation, including arithmetic consequences. **INFERRED** identifies a prospective failure or a consequence that depends on an implementation or experiment that does not yet exist.

## 1. What can be simpler or go?

### DP-01 — Stop treating a capture as a parameter change

**Q1, Q2, Q3 · Before the freeze · VERIFIED**

A researcher can request essentially the same operation through three interfaces: a capture declared in an output, a `sink.capture` vocabulary verb, or a `SetParameter` of `sink.capture_samples`. In-memory capture adds another key and another verb.

The vocabulary verbs actually compile to parameter updates. The Kernel therefore stores the number of samples requested as configuration, even though requesting another 10,000 samples is an operation with a new identity and a new result.

There is also a semantic difference between the two interactive spellings. The vocabulary compiler supplies an instant for an absent `at`. The bare parameter update retains an absent instant. The recorder distinguishes these cases when consuming queued data.

The original decisions H6 and Phase 6 S2 correctly sought to avoid a second command vocabulary in Python. The missing option was to use the existing Kernel `Command` for the recorder operation, just as cancellation already does.

**Evidence:** HD-6, HD-10, HD-11, RS-14, RS-19; `crates/ezsdr-sink/src/lib.rs:53–72`, `crates/ezsdr-kernel/src/session.rs:215–278`, `crates/ezsdr-kernel/src/coordinator/admission.rs:319–322`, `crates/ezsdr-sink-capture/src/lib.rs:246–258,344–375`.

**Smallest change:** Keep `sink.capture_samples` for an output's initial recording. Make interactive and scheduled captures commands with an explicit sample count and destination. Retire the runtime setter aliases. Remove `CompileRule::UpdateParameter` if this leaves it without a producer, and remove the unused `CompileRule::None`.

**Cost:** Existing raw capture actions and schedules need migration. The capture-specific validation moves into the Sink vocabulary. The Python `capture`, `request`, `result` and `pieces` calls can stay.

**Why before:** Removing compile-rule variants changes a Kernel document schema. Changing how existing verbs compile also changes their logs and replay semantics. OV-12 makes postponement expensive.

---

### DP-02 — Move SigMF metadata generation out of the recording step

**Q1, Q2 · Can follow · VERIFIED**

Suppose a Processor intentionally omits many small intervals. The recorder finishes a large capture while another Processor needs to react to incoming samples.

The recorder constructs every metadata segment and annotation, builds a JSON value, pretty-prints it, writes it and renames it before announcing completion. All of this happens in the Sink's turn on the shared data thread.

Phase 4 Q5 rejected post-Run export because the user would have to invoke it. Phase 7 T5 justified the shared thread partly because the phase had one Sink and no Executor. Phase 10 removed that workload assumption.

The omitted option was **automatic export after recording**, outside the data thread. Q6 and Q7 already establish most of what that requires. The serializer is a pure function and the Manifest contains the information needed to reconstruct the metadata, together with the feed contract.

**Evidence:** H3; `plan/phase4/00-overview.md:86–88`, `plan/phase7/00-overview.md:141`, `plan/phase10/00-overview.md:15–19`; `crates/ezsdr-sink-capture/src/lib.rs:529–545`, `src/sigmf.rs:17–110`; KC-46, KL-53.

**Smallest change:** Finish and announce the Dataset and continuity first. Have the server automatically generate metadata from the completed artifact after recording, initially at Run finalization. Keep `sigmf_meta` as the shared implementation.

**Cost:** The sidecar may be unavailable until the Run ends. A process crash can leave a Dataset requiring export. Export failures need a visible result. Researchers retain SigMF without learning another recording mode.

The underlying artifact-loss problem requires its own Kernel change, described in DP-04.

---

### DP-03 — Remove the second receive-Replay scheduler from Python

**Q1, Q2, Q4 · Can follow · VERIFIED**

The Python client maintains its own per-radio and per-stream estimate of when booked recordings finish. It reproduces the readout calculation, adds 100 ms per segment and remembers the resulting debt.

This works for the paths the client knows. It deliberately cannot account for a raw `submit`, scheduled work or some clock domains. A stop does not shorten the estimate either.

Consider a researcher who books a long recording through `submit`, then requests a short one through the convenience API. The second operation's default timeout can expire before its recording begins. Conversely, after a cancelled booking an unnecessary wait can survive in the client.

Phase 6 S2 rejected frontend-owned Run semantics because every frontend would repeat them. Receive Replay Q4 assumes the client knows enough about bookings to estimate their completion. The implementation now documents where that premise fails.

**Evidence:** `plan/phase6/00-overview.md:94`, `plan/phase8c/02-rx-replay.md:131,458,533`; EA-17h; `python/ezsdr/session.py:786–800,1184–1211,1440–1452`; `crates/ezsdr-radio-uhd/src/provider/control.rs:558–567`.

**Smallest change:** Require an explicit timeout for receive Replay, as already happens for component outputs. If that proves too inconvenient, expose one Provider-owned completion estimate through the server.

**Cost:** Replay users must initially supply a timeout. Removing the estimate also removes its convenience for straightforward queues. It eliminates a second scheduling approximation that every future radio and frontend would otherwise need to understand.

---

## 2. Decisions I would reopen before freezing

### DP-04 — A Sink failure can erase every completed artifact from the Manifest

**Q2, Q3, Q4 · Before the freeze · VERIFIED**

This is my highest-priority finding.

A researcher's first 99 captures complete successfully. The hundredth is still recording when the Run ends. Finishing it fails while writing its metadata, or flushing its data.

The capture Sink already holds the 99 completed references in `done`. Its `stop` first calls the fallible `finish_front` with `?`, then returns `done`. A failure skips the return. The coordinator records the cleanup failure and keeps no artifacts for that Sink. Cleanup clears the accumulated references.

The data files may still exist. The Manifest's authoritative artifact list loses them.

MA-26 explicitly endorses this result on the premise that a failed Sink's outputs are unknown. That premise is false for captures which the same Sink has already hashed, closed and announced through HD-16.

**Evidence:** MA-26, KC-41, HD-13, HD-16; `crates/ezsdr-kernel/src/module_api.rs:1316–1331`, `src/coordinator/ending.rs:388–401,461–466`; `crates/ezsdr-sink-capture/src/lib.rs:501–545,655–668`.

**Smallest change:** Let the Sink return completed artifacts and an optional finalization failure together. Keep the existing cleanup failure record. Require each finished reference to be independently valid. An artifact whose completion cannot be established stays absent.

**Cost:** This changes the Sink trait and coordinator cleanup. Sink implementers must distinguish completed work from uncertain work. There is no need for a new Manifest artifact format.

**Why before:** Today's role signature makes successful reporting and failure mutually exclusive. MA-26 and KC-41 also require the existing loss of information. Recovering prior artifacts later would change the meaning of an accepted failure outcome.

---

### DP-05 — Link reachability assumes all transfers are reversible

**Q2, Q3 · Before the freeze · VERIFIED rule, INFERRED future failure**

A GPU Processor can upload host data to device memory. Its Link supports `(host, gpu)`. A later graph connects its device-memory output to a host recorder through the same Link.

Admission accepts the reverse transfer. It also accepts equal producer and consumer domains without consulting the Link's declared pairs.

The current host Link happens to queue opaque block references, so this distinction has little effect today. A device transfer implementation can have very different capabilities in either direction, and a Link restricted to one memory domain need not support arbitrary same-domain handles.

D77 and D81 fixed missing domain checks because tightening them after freeze would invalidate accepted profiles. The current symmetric check leaves the same problem for the next implementation.

**Evidence:** MA-28, MA-39; `plan/phase1/00-overview.md:908,945`; `crates/ezsdr-kernel/src/plan/islands.rs:143–173`, `src/module_api.rs:649–656`, `src/stream/link.rs:37–49`; `crates/ezsdr-link-host/src/lib.rs:30–41,62–68`.

**Smallest change:** Define `connects` as directed producer-to-consumer pairs, including same-domain pairs. Require the selected Link to declare what it actually supports. A bidirectional Link lists both directions.

**Cost:** Existing descriptors that rely on implicit equality or symmetry need additional entries. The host Link already declares host-to-host. No optimizer, transfer planner or GPU-specific Kernel type is required.

**Why before:** Changing this check rejects profiles accepted by the current MA-39. OV-12a provides no later exception for that tightening.

---

### DP-06 — The Kernel promises an allocation-free, non-parking path the shipped implementation does not provide

**Q1, Q2, Q3 · Before the freeze · VERIFIED**

SC-9 says the real-time path performs no allocation. SC-20a says `publish` never parks.

The UHD receive path builds a new `Arc<SampleBlock>` for each linked view of each block. `HostPool` reuses the sample storage but grows when all slots are referenced. HostLink acquires a mutex while publishing, and its queue grows dynamically. Taking the drop carry walks the queued blocks while holding the same mutex.

On a prospective X410 at 100 GbE, even a perfectly recycled payload pool would leave per-block allocations and contention. I have not measured their throughput impact.

H1 rejected a fixed pool because the Simulation class had no back-pressure story. H2 rejected a lock-free queue because the stepping loop was single-threaded. These are no longer adequate reasons for the hardware receive path.

**Evidence:** SC-9, SC-20a, H1, H2, S4, S9; `plan/phase2/00-overview.md:215`; `crates/ezsdr-hostmem/src/lib.rs:24–47`, `crates/ezsdr-link-host/src/lib.rs:75–118,131–139`, `crates/ezsdr-radio-uhd/src/provider/rx.rs:855–895`.

**Smallest change:** Narrow the Kernel promise to what the interface can enforce. A publish must never wait for queue capacity or for a consumer to make progress. Keep buffer lifetime and immutability mandatory. Make allocation and bounded synchronization guarantees explicit implementation or performance-envelope obligations.

**Cost:** A Module author loses the right to assume every conforming Link offers hard real-time behavior. Hardware implementations claiming stronger guarantees must establish them. The existing simple host queue can remain until measurements justify replacing it.

**Why before:** Weakening an unconditional Kernel guarantee after users depend on it is a breaking behavioral change.

---

### DP-07 — Command compilation discards the Vocabulary identity

**Q2, Q3 · Before the freeze · VERIFIED rule, INFERRED collision**

The Session action says `ns`, `verb`, `target` and `params`. The registry looks up the verb under its namespace. Compilation into `Action::Command` then discards the namespace.

Imagine a later radio vocabulary and a recorder vocabulary both define `cancel`. A frontend supplies the wrong namespace while targeting a recorder. Once compiled, a matching bare verb and parameter shape can be indistinguishable from the recorder's own command.

This is particularly relevant to cancellation by the tag returned from `start()`. Sink cancellation already exists and is matched by the bare verb `cancel`.

R3 and MA-35 correctly moved domain verbs out of the Kernel. The missing part is preserving their identity through dispatch.

**Evidence:** RS-13a, RS-14, RS-49; `schemas/server/request_frame.v1.json:638–669`; `crates/ezsdr-kernel/src/module_api/registry.rs:227–230`, `src/session.rs:226–227,275–277`, `src/event.rs:1347–1357,1444–1455`; `crates/ezsdr-sink-capture/src/lib.rs:286–313`.

**Smallest change:** Carry the namespace with `Command` and its scheduled template. Match the complete vocabulary verb at the receiving Module.

**Cost:** Command producers, consumers and scheduled command documents need migration. The Kernel still need not know any radio or recorder verb.

**Why before:** The dispatched and scheduled action shapes are Kernel schemas. Recovering a missing namespace after serialization is impossible in the general case.

---

### DP-08 — The native Executor's current limitations have become Kernel restrictions

**Q2, Q3, Q4 · Before the freeze · VERIFIED**

N3 rejected a component verb table because no component verb existed. The resulting rule now applies to every Executor.

A future GPU Processor that accepts a command such as `reset_accumulator` cannot receive it through a Session or a Spec schedule. The Kernel refuses it before consulting the implementation. A Module-originated command can instead reach the native Executor and fail the Run.

This is an incomplete choice between implementing a verb table immediately and rejecting all commands permanently.

**Evidence:** N3, NX-7, SB-16, KC-24 step 3; `plan/phase5/00-overview.md:95`, `plan/phase10/01-design.md:241–266`; `crates/ezsdr-kernel/src/coordinator/admission.rs:85–91`, `src/plan/validation.rs:394–398`, `src/module_api.rs:606–624`; `crates/ezsdr-exec-native/src/lib.rs:433–466`; OV-12a.

**Smallest change:** Keep the current refusal for v4.0, but explicitly allow its future lifting under OV-12a for an Executor declaring support. Preserve the current native Executor's behavior. There is no need to design component commands now.

**Cost:** Future admission must consult the selected Executor. The immediate cost is a narrowly defined compatibility exception.

**Why before:** OV-12a makes lifting unlisted Kernel refusals a major change. The current restriction is missing from that list.

## 3. Where researchers will get surprising results

### DP-09 — `next_at()` can select the following sample

**Q4, Q2 · Can follow, fix before public use · VERIFIED**

This is an arithmetic error in an existing supported configuration.

The fractional-rate Python test uses a 1 GHz root, 3 MS/s, an origin of tick 7 and a desired receive sample of 150,031.

| Calculation | Result |
|---|---:|
| Exact root instant of sample 150,031 | 50,010,340⅓ |
| Root tick returned by `next_at()` | 50,010,341 |
| Recorder's conversion back to sample ticks | 150,031.002 |
| First sample at or after that instant | **150,032** |

Python rounds upward to construct the root time. The recorder rounds upward again to find the first sample at or after that time.

The existing test explicitly endorses the intermediate root tick. The recorder code reveals why that tick breaks the advertised period alignment. On a continuous stream, the returned array can be perfectly valid and one sample out of phase.

**Evidence:** EA-16, HD-10, MR-7; `python/ezsdr/session.py:711–736`, `python/tests/test_easy_api.py:1836–1848`, `crates/ezsdr-sink-capture/src/lib.rs:692–701`, `crates/ezsdr-mock-radio/src/lib.rs:2427–2434`.

**Smallest change:** Return a root tick which converts under the recorder's ceiling rule to the intended sample, and verify the round trip. For this example it is 50,010,340. If no representable root tick selects the requested sample, return a SampleClock time where supported or refuse explicitly.

**Cost:** Some previously returned root ticks change by one. Clients comparing the intermediate timestamp instead of the selected sample will observe the correction. The Kernel's rational time model already supports the fix.

---

### DP-10 — Channel lists look ordered, but stream membership loses that order

**Q4 · Can follow · VERIFIED**

A researcher connects an array with `rx={0: [1, 0]}` because the physical antennas are arranged in that order. The same researcher transmits a two-row waveform with `tx={0: [1, 0]}`.

Python accepts both lists in that order. The server expands them into per-channel membership keys. The radio reconstructs the stream in ascending logical channel order. Python's `channels` property does the same. The waveform helper checks the number of channels, then interleaves the rows without reordering them.

The result is a plausible measurement from the opposite antenna order, or a waveform sent on the opposite channel from the one the experimenter intended. This is particularly costly in phase and direction-of-arrival experiments.

**Evidence:** RM-3, RM-30, EA-10, A6; `python/ezsdr/session.py:284–293,552–560,622–628,838–865,1657–1669`; `crates/ezsdr-server/src/initial.rs:39–47,115–130`; `crates/ezsdr-radio/src/channels.rs:685–696`.

**Smallest change:** Continue using the current canonical order. Refuse a noncanonical channel list after resolving aliases, with an error showing the actual logical order and how to reorder the array.

**Cost:** Existing scripts supplying reversed lists deliberately as unordered sets must change. Supporting arbitrary row permutations would require more state and a second ordering convention. I would avoid it.

---

### DP-11 — An artifact from another Session can consume the wrong capture

**Q3, Q4 · Can follow · VERIFIED**

Two Sessions each make their first capture on `rec`. Both can produce `mem:rec/capture_1`. The Action counter starts over for each Run.

Suppose a notebook keeps the first Session's artifact dictionary, reconnects and passes that dictionary to the second Session's `read()` after its own first capture completes.

`read()` extracts only the URI. The second server recognizes that URI and consumes its own capture. It does not compare the supplied hash, continuity or originating Run. The bytes can therefore be wrong, and the second capture is gone because memory reads are destructive.

The higher-level `pieces()` path already has ownership checks. A4 considered access to arbitrary files, but did not address identity reuse across Sessions.

**Evidence:** A4, HD-17, EA-13a; `crates/ezsdr-sink-capture/src/store.rs:35–67,469–490`, `crates/ezsdr-kernel/src/coordinator/pipeline.rs:164`, `crates/ezsdr-server/src/lib.rs:447–471`, `python/ezsdr/session.py:371–384,990–994,1318–1325`.

**Smallest change:** Include the Run ID in the memory URI. For artifact dictionaries, check identity before issuing a destructive read. Keep a string URI as an explicitly low-level interface.

**Cost:** Memory URI spelling changes, along with code that parses it. Its Kernel representation remains a string. No Kernel schema amendment is necessary.

---

### DP-12 — A component parameter can be admitted, reported as effective and never applied

**Q2, Q4 · Can follow · VERIFIED**

A Processor author exposes a numeric threshold. A Python user sends a string value, or updates the threshold after stopping the component.

The Kernel deliberately treats component parameter schemas as opaque. It records an admitted update in its configuration before the Executor applies it. The native Executor silently drops updates after a component stop. For a running component, the demonstration squelch detects a nonnumeric threshold only when processing a block, which can fail the Run.

The native Executor also returns an empty effective configuration at prepare because two components can share a key. That was N5's rationale. Admission now supports component-owned parameters, making the absence of a clear distinction between admitted and applied values more visible.

**Evidence:** MA-36, NX-8, NX-11, N5, KL-24; `crates/ezsdr-kernel/src/coordinator/admission.rs:120–130,319–322`, `src/coordinator/mod.rs:695–698`; `crates/ezsdr-exec-native/src/lib.rs:306,441–450`, `src/params.rs:38–45`; `crates/ezsdr-acceptance/src/squelch.rs:47–53,85–86`.

**Smallest change:** For native components, validate values against the implementation's parameter contract before inserting them into the timeline. Report a rejected update or a stopped target as an identifiable refusal. Keep this validation in the native Executor or its registration layer.

**Cost:** Component authors must supply a validator for mutable parameters. Users lose the current ability to submit malformed updates without an immediate refusal. No general JSON Schema interpreter belongs on the data thread.

## 4. Checks against the proposed futures

| Future | Assessment |
|---|---|
| **B210 and N310** | The immediately visible restrictions are in the radio descriptions and server catalogue. `crates/ezsdr-radio/src/channels.rs:41–49,364–380` and `crates/ezsdr-server/src/catalogue.rs:100–128` select known descriptions. These can evolve outside the Kernel. |
| **X410 at 100 GbE** | DP-06 is the contract problem. DP-02 is a likely throughput problem. The existing per-view conversion, per-block allocation, interleaving and hashing deserve measurements before any bandwidth promise. I found no basis for certifying 100 GbE throughput. |
| **Unknown radio with probe-derived ranges** | Keep this as a new radio description and Provider policy. The server currently recognizes specific Modules and layouts. Its `connected.envelopes` is already an opaque document map in `schemas/server/reply_frame.v1.json:2548–2554`. That is useful extension space. I would keep probe interpretation outside Core. |
| **Cancel a booked receive by its returned tag** | The existing `Outcome.dispatched` and `Dispatched.id` provide a usable Run-local identity. UHD already retains the booking's ActionId in addition to its timeline sequence (`provider/control.rs:558–567`). Add a vocabulary cancellation command after resolving DP-07. Preserve `stop()` as the operation on the current stream. |
| **Timed frequency changes during streaming** | The Kernel already carries `SetParameter.at` through to a timed update. The present refusal is in shared radio staging (`crates/ezsdr-radio/src/staging.rs:2503–2524`). That is appropriately a radio decision. I found no need for another Kernel action variant. |
| **GPU Processor** | DP-05 and DP-08 matter. A GPU backend can own its implementation ABI and memory handling. The existing Simulation determinism requirement also means a nondeterministic GPU implementation must refuse that class under NX-13. That is a real, deliberate restriction. |
| **Frontend replaying a Session** | RS-20 correctly requires the same binding and separately kept waveform bytes. A replayer must also translate Run-local action references using the replayed entries' new `dispatched` IDs. The counter is shared with Module actions (`coordinator/admission.rs:304–305`). Blindly copying a recorded `sink.request` can therefore target a different request when dispatch order changes. This is **INFERRED** for a future frontend. |

I would resist adding a universal cancellation mechanism, a general replay engine or a hardware capability interpreter to the Kernel to address these cases.

## 5. The three user journeys

**Student running the first loopback.** The basic example is admirably short. One important operational surprise remains. `python/examples/minimal.py:9–11` supplies no profile and immediately calls `repeat`. Phase 6 S7 defaults to simulation, but Phase 7 T15 permits an inherited `EZSDR_PROFILE` to select hardware (`crates/ezsdr-server/src/process.rs:95–96`, `src/lib.rs:323–332`). The example can consequently request real transmission in a lab environment already configured for it. I would make the first tutorial explicitly select simulation, retaining the environment override for the hardware examples. This costs a little tutorial simplicity and requires no Kernel change. **VERIFIED** selection behavior, **INFERRED** unintended transmission given a suitable hardware configuration.

**Researcher running a timed multi-channel experiment.** DP-09 and DP-10 are the most dangerous combination. Both can give clean-looking arrays with the wrong experimental interpretation. KL-22 adds a third issue. `capture(at=t)` is a lower-bound request and returns an array without its actual start. For a sample-exact experiment I would expose the first delivered sample time alongside the array through an additional Python result method, using the existing continuity information. I would retain the simple array interface for the introductory experiment.

**Radio or Processor author.** The explicit registration model is manageable. The difficult parts are realizing that some apparently generic Kernel features are deliberately unavailable to one's Executor, that a memory-domain pair is treated as symmetric, and that admitting a component parameter says little about whether the component can use it. DP-05, DP-08 and DP-12 address those problems without requiring an extensible plugin framework.

## 6. What I would do first

1. **DP-04 — Preserve completed artifacts across Sink failure.** An experiment may be impossible or expensive to repeat. The Kernel currently requires avoidable loss of its record.
2. **DP-09 — Correct fractional-grid alignment.** The error is reproducible by arithmetic from an existing example and can silently change a scientific result.
3. **DP-05 — Make Link reachability directional and explicit.** This is a small rule correction now and a significant restriction on future accelerator implementations after freeze.

I would settle DP-01, DP-06, DP-07 and DP-08 in the same pre-freeze decision round, before committing to the final schemas and behavioral guarantees.

## What I looked at and found sound

- **Delivered-sample counting and sequential capture requests.** H4 and H5 remain good simplifications. The recorder's seam handling preserves loss information across queued requests without requiring overlapping capture machinery.
- **Refusal to flatten discontinuous data into one array.** EA-17's `CaptureGap` and `pieces()` preserve distinctions that matter scientifically, including intentional omission and per-channel invalidity.
- **The two receive views.** Building only linked views and retaining `sc16` through the recorder avoids unnecessary expansion. The shared quantization and Python decoding rules are consistent.
- **Explicit native implementation registration.** N1 is a reasonable fit for a system maintained by one person. I would keep the compiled-in table and avoid dynamic loading.
- **The server transport choice.** JSON control documents with separate binary bodies, action-log entries as replies, and simulation-time waits remain defensible. I would not introduce another RPC framework.
- **Using rational clock conversions and separate SampleClocks.** The DP-09 error is in composing two conversions. The underlying time representation is adequate.

I considered the H1–H8, N1–N7 and A1–A8 decision tables, together with the relevant Phase 2, 4, 5, 6, 7, 8 and 10 decisions. I would retain the other decisions unless new measurements or a concrete additional consumer give a reason to reopen them.

## What I did not read or verify

I did not perform an exhaustive line-by-line audit of every test, every generated schema definition, every historical review disposition or every linked phase note. I followed the Kernel, Mock and UHD code outside the assigned crates where needed to establish the behavior above. I did not audit the UHD FFI, FPGA images, physical wiring, all radio envelope measurements, or external SigMF implementations.

No hardware, performance, concurrency or fault-injection experiments were performed. The performance projections and future hardware scenarios are consequently inferences. The three excluded summaries remained unopened.