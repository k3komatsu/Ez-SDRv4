# P10-6: can an external-process (Python) Executor be added after the v4.0 freeze without a Kernel major?

Read-only check, 2026-12-09. Sources: `main` at `7fd4bd2a`, exported unchanged (so every `path:line` below matches `git show main:<path>`); stage G's uncommitted diff `~/.cache/ezsdr-fixes/2026-12-09-p10g/g.diff` for NX-13, NX-14 and the seventh liftable item (`g.diff:<line>`). Nothing was built or run. **VERIFIED** = the cited lines were read in this check; **INFERRED** = reasoning, not read.

## Verdict

**No blocker.** One route needs no Kernel change: the route MA-46 already describes for a Plugin host (`design/05-module-api.md:340`, "one Module implementing a role trait by proxy"). The Python Executor is a compiled-in Rust Executor Module, say `ezsdr.exec.python`, with its own `kind`, its own `impl_kind`, and `memory_domains: [HOST_MEMORY]`. It starts a Python child process and talks to it over pipes or shared memory of its own. That ABI belongs to the Executor (MA-21; Vision §42 gives the WASM Executor the same footing).

To the Kernel this is an ordinary in-process Executor, so none of the following needs a new Kernel contract or schema field:
- admission and Island placement;
- inputs and parameters;
- stepping in both class families;
- Actions and generated waveforms;
- events, failure handling and component hashes.

The work that remains is outside the Kernel: the server's catalogue (EA-7 fixes it "exactly"), `run_process`'s native-only `implementations` argument, and the Python client's NX-3 guidance text.

Three texts should still be settled before the freeze, so that the *useful* form of that Executor stays additive:
- **(A) Determinism.** NX-13 (stage G) gives a Python Executor that cannot reproduce bit-exactly "whatever its host" one choice: refuse Simulation, which contradicts invariant 8 for Python components. Running the Simulation and recording `deterministic: false` is already representable, because `Manifest::seal` keeps a false claim. List it as liftable, and drop NX-13's "stays a function of the Run's class".
- **(B) Concurrency.** NX-14's last sentence (stage G) and MA-30's "No Island runs on a thread of its own" read as a ban on an Executor whose Islands compute between data-thread passes. That is the asynchronous external Executor MA-20's device-paced relaxation was made for (Fable must-have 3). Scope NX-14's sentence to the native Executor, or list this concurrency as liftable.
- **(C) Deployment field.** Spec 05 §3 promises "the descriptor field that names" a Plugin deployment. Under OV-12 that field is a `module_descriptor` v2, and with `ModuleDescriptor` exhaustive it is also a Rust break. The proxy route needs no such field, so drop the phrase.

## Walk-through

| # | Step | What a Python Executor does | Status | Evidence |
|---|---|---|---|---|
| 1 | Described | Registers a ModuleDescriptor (role Executor, its own Vocabulary for health events). Its ExecutorDescriptor is `{kind: ezsdr.exec.python, impl_kinds: [ezsdr.impl.python], memory_domains: [HOST_MEMORY], capabilities: {...}}`. It declares no deployment. | allowed | VERIFIED: `schemas/module_descriptor.v1.json` (props `id, impl_hash, kernel_api, roles, version, vocabularies`; `additionalProperties: false`); `schemas/executor_descriptor.v1.json` (`kind` is a Namespace; `capabilities` is "Opaque to the Kernel (MA-18)"); MA-32 `design/05-module-api.md:297`; MA-21 `:218`; `ComponentImpl {kind, id, hash}` and "never inspects impl beyond its identity" at `crates/ezsdr-kernel/src/module_api.rs:358-367` |
| 2 | Admitted, placed on an Island | Its components state `requires.executor_kind` = its kind or `any`, `impl.kind` = its impl kind, and an Island memory domain of `HOST_MEMORY`. A host Link joins it to native Islands. | allowed | VERIFIED: generic checks at `crates/ezsdr-kernel/src/plan/islands.rs:66-83`, reachability at `:89-118`; `schemas/island_decl.v1.json` |
| 2a | — `cross_process: true` Link | Needed only for MA-46's "an `Endpoint` a shared-memory Link" (zero-copy to the child). The copy route does not use it. | refused, liftable (listed) | VERIFIED: `islands.rs:36-41` (MA-28); `handoff.md:63` |
| 2b | — Island `affinity` / `rt_policy` | Not needed. | refused, liftable (listed) | VERIFIED: `handoff.md:64` (KC-2a) |
| 3 | Inputs: SampleBlocks and PDUs | Reads blocks from its in-process links and copies `host_bytes()` to the child. For each result it builds `SampleBlock::new_host(header, HOST_MEMORY, Arc<[u8]>, bps)` from its pool and publishes it. It writes headers to the Stream Contract (gaps, validity, burst flags, port clocks through `ctx.clocks`), just as the native Executor's `Out` does. PDUs are one-channel blocks (SC-34). | allowed | VERIFIED: `crates/ezsdr-kernel/src/stream/block.rs:176-180` (no schema, never leaves the process, X8), `:220` `new`, `:292` `new_host` (pub), `:301` `host_bytes`, `:191` `HostBytes` private; SC-8 and SC-9 at `design/02-stream-contract.md:199,201`; X7/X8 at `plan/phase1/00-overview.md:97-98`. INFERRED: one copy per block each way. A shared-memory-backed host-bytes constructor would be an added Kernel API (`HostBytes` is private), not a change. |
| 4 | Parameters, timers, Stop | `UpdateParameter` to a `{component}` carries an opaque value, which the Executor forwards. The Executor may refuse at `prepare` an update class it cannot apply. `SetTimer` and `Stop` to its components are its own business, as NX-7/NX-12 handle them for the native Executor. | allowed | VERIFIED: KC-24 step 6 (`design/06-kernel-coordinator.md:291-301`); MA-24 `05:225`; `PrepareContext.clocks`, `.time` at `module_api.rs:1171-1208` |
| 4a | — `Command`/`Emit` from a Session to a component | The Kernel's admission refuses it for every Executor, citing NX-7. A Spec schedule entry is refused at validate (SB-16). | refused, **not listed** (not specific to external Executors) | VERIFIED: KC-24 step 3 `06:295`, table `06:321`; NX-7 `design/14-native-executor.md:112` |
| 5 | Finding the implementation | Either an importable module on the server host (`impl.id`) whose source the Executor hashes and compares with `impl.hash` at `prepare`, or the code shipped as a Session input under that hash and read from `ctx.inputs`. | allowed | VERIFIED: SB-20a `design/03-spec-and-binding.md:201` ("a Module reads them by hash … The Kernel reads nothing else about an input"); `PrepareContext.inputs` `module_api.rs:1171-1208`; KC-9 `06:232` (hash and size checked, the coordinator opens no uri) |
| 6 | Stepping, Simulation | Synchronous round trip in `step(until)`: send the inputs at or before `until`, wait for the child, publish, submit, return. Every input at or before `until` is consumed. | allowed | VERIFIED: MA-20 `05:215`; MA-30 loop and cap `05:269-291`; MA-8 Ceiling (a hang hangs the transaction; no wall-clock timeout) `05:155-157`; PO-11 `plan/phase2/00-overview.md:160` (a text scan of the Phase 2 crates; a new crate is outside it). INFERRED: MA-20's "never block on input" means the Executor's input links, not its own child's computation, which is the step's work as a native component's is. The Executor adds no wall-clock timeout of its own in Simulation (RS-42's record). |
| 7 | Stepping, device-paced | **Synchronous:** the same round trip on the data thread, within 5 s. **Asynchronous:** hand the child what it can take, collect its results at later passes, and leave the rest of the input in its link (MA-20's relaxation). | synchronous allowed; asynchronous unclear in the text (recommendation B) | VERIFIED: KC-46 `06:457` (the data thread steps every Executor; it says nothing about an Executor's own threads); KC-21a `06:280`; MA-20 relaxation `05:215`; MA-30 "No Island runs on a thread of its own" `05:284`; stage G NX-14 "An Executor starts no thread of its own (KC-46)" `g.diff:317`; per-Island data thread added to the list at `g.diff:353`; Fable must-have 3 ("an asynchronous external-process Executor") `plan/phase10/reviews/fable-design.md:83` |
| 7a | — prepare/arm budget | Interpreter start plus imports must fit KC-12a's 5 s on hardware, or the interpreter starts when the server builds the Executor (per Run, in `assemble`). | allowed (a limit, not a refusal) | VERIFIED: KC-12a `06:242`, KC-11 `06:238`; `crates/ezsdr-server/src/catalogue.rs:200-202`. INFERRED: a configurable budget later can come from a new Kernel environment section (the map is open, SB-26 `03:279`). That is additive. |
| 8 | Budgets, `PROCESSOR_DEADLINE_MISS` | Times each component's turn and emits the miss from `Component {island, component}`. | allowed | VERIFIED: rows are planned for every placed, budgeted component in a device-paced class, whatever its Executor (`crates/ezsdr-kernel/src/coordinator/pipeline.rs:568-583`); `schemas/processor_deadline_miss_payload.v1.json`; the Island view admits component sources (RS-32, `design/04-run-and-session.md:220`). INFERRED: the elapsed time includes the IPC round trip, which that Executor's own spec should say. |
| 9 | Determinism (RS-42, NX-13) | In Simulation it must reproduce Actions and bytes "whatever its host" or refuse at `prepare`. CPython's str-hash seed, numpy's CPU-dispatched kernels and threaded BLAS have to be pinned by the Executor or avoided by component authors. A third option, run but record `deterministic: false`, is not in the text. | allowed (reproduce, or refuse); the third option needs a list entry (recommendation A) | VERIFIED: `crates/ezsdr-kernel/src/coordinator/ending.rs:87` (`deterministic` = class is Simulation); KC-45 `06:448`; RS-42 `04:320` ("may be claimed only for the Simulation class", a necessary condition); `crates/ezsdr-kernel/src/manifest.rs:430-434` (`seal` clamps a true claim outside Simulation and keeps a false one); NX-13 `g.diff:315`; invariant 8 `design/vision/11-boundaries-invariants-and-roadmap.md:123`. INFERRED (numpy and CPython documentation not read): cross-host bit-exactness is not automatic. |
| 10 | Actions | Submits the child's requests through `ctx.actions_out.submit`. A refusal is the Run's answer: dropped, counted and reported as `COMPONENT_ACTION_REFUSED`. The closed Action set is enough. | allowed | VERIFIED: `ActionSubmitter` `module_api.rs:1123-1142`; MA-14a `05:175`; the refusal row is planned per placed component at `pipeline.rs:578`; RS-48 `04:242` |
| 11 | Generated waveforms | `GeneratedWaveform::new(bytes)` and `submit_generated`. The Kernel hashes the bytes, enforces the 1 GiB in-flight bound and the `keep` wait. | allowed | VERIFIED: `module_api.rs:929` (pub constructor); KC-24 step 7 `06:291-301`; RS-44b `04:328`, RS-44d `04:332-338`; `plan/phase10/reviews/e-fable-design.md:99` ("not blocked: its submit is a request with a body, and the hash is computed in the host") |
| 12 | Events | Reports the child's health (start, exit code, signal, interpreter version) as kinds of its own Vocabulary from the Island source (invariant 20). A component's own kinds fall into the fallback row, as for native components (P10-7). | allowed | VERIFIED: the Island source gets every kind of the Executor Module's Vocabularies at `pipeline.rs:550-561`, through `module_event_kinds` at `:1334-1343`; P10-7 `plan/phase10/01-design.md:647` |
| 13 | Failure and loss | The child exits or crashes: the next `step` sees EOF or exit and returns `ModuleError {Internal}`, which fails the Run (KC-30), after an event as in row 12. A hang in Simulation is MA-8's Ceiling. On hardware, KC-21a and KC-12a bound it. `cleanup` (infallible) kills the child by PID, within RS-8a's 5 s. Each step drains `recv()` (MA-14b). | allowed | VERIFIED: KC-30 `06:394`; `ModuleErrorKind` `module_api.rs:829-840`; MA-14b `05:177`; RS-8a `04:153` |
| 14 | Manifest provenance | `components` records each component's `impl.hash`. For Python it can be the real content hash of the code the Executor checked, which is stronger than NX-3's label. Interpreter and library versions have no section of their own today, so they go in a prepare-time event (row 12). | allowed; an Executor section later is additive | VERIFIED: `schemas/manifest.v1.json` (`components` maps to a ContentHash; `ModuleEntry.impl_hash`); RS-45 `04:341`; NX-3 `14:91`; RS-39 `04:314` and `ending.rs:55-75` (only Providers hand in sections); `ModuleSection.source` already admits `{kind: island}` in `manifest.v1.json`; `PrepareContext` is `#[non_exhaustive]` ("a field can join it without breaking a Module", `module_api.rs:1170-1171`). INFERRED: a section handle added as a `PrepareContext` field is a Kernel minor. |
| 15 | Python side | `connect(profile, …, session_spec={graph, inputs, …}, inputs=[(ref, bytes)])` already carries components with `impl` and the code's bytes. The client hard-codes neither executor nor impl kind. The server must add the Module to its catalogue. | allowed in the Kernel; outside it, an EA-7 server change (user-visible) | VERIFIED: `python/ezsdr/session.py:1552-1617`; `schemas/server/request_frame.v1.json` (`session_spec`, `inputs`); a grep of `python/ezsdr/*.py` for `exec\.native\|impl\.native\|"impl"\|'impl'\|executor_kind` had no hits; EA-7 `design/16-easy-api.md:46`; `catalogue.rs:258` refuses any other Module; `run_process(…, implementations: Vec<Implementation>, …)` at `crates/ezsdr-server/src/process.rs:45`; the native-only NX-3 guidance at `session.py:39` |

## Blockers

None. The conditions behind that verdict:
- The Executor is a compiled-in proxy (MA-46, MA-21), not a Module deployed out of process with a descriptor field of its own.
- On hardware it steps synchronously, or B is settled.
- In Simulation it reproduces or refuses, or A is settled.

## Recommendations before the freeze

None of these blocks P10-6. Each one keeps the later change additive.

**A. Simulation without a determinism claim (NX-13, KC-45).**
- Problem: after stage G, an Executor admitted to a Simulation Run reproduces "whatever its host" or refuses (`g.diff:315`). The sentence "the Manifest's `deterministic` stays a function of the Run's class" reads as a frozen promise. A Python Executor that cannot pin cross-host bit-exactness then has to refuse Simulation, which works against invariant 8.
- The field already supports the honest third option. RS-42 is a necessary condition only, and `Manifest::seal` keeps a false claim in Simulation (`manifest.rs:430-434`).
- Smallest change: in NX-13, drop "stays a function of the Run's class", or write "in v4.0, a function of the Run's class". Then add the list entry below.
- The later lift is one `PrepareContext` field (non-exhaustive) or a defaulted `Executor` method through which an Executor says it does not reproduce, with KC-45 deriving "Simulation and every Executor reproduces". It needs no schema change.
- User-visible: not now. When lifted, some Simulation Runs record `deterministic: false`.

**B. An Executor's own concurrency (NX-14's last sentence, MA-30 `05:284`).**
- Problem: "An Executor starts no thread of its own (KC-46)" (`g.diff:317`) binds every Executor, yet KC-46 (`06:457`) does not say it.
- Read together with MA-30's "No Island runs on a thread of its own", it can be taken to forbid an Executor whose Islands compute between passes, in a helper thread or in a child process. That is the asynchronous external Executor the MA-20 relaxation exists for (`fable-design.md:83`).
- A synchronous proxy needs neither a thread nor this lift. It can poll the child's pipes and `try_wait` inside `step`.
- Smallest change, while stage G is still open: "The native Executor starts no thread of its own" (spec 14 is that Executor's spec), plus the list entry below.
- User-visible: no.

**C. Spec 05 §3, "the descriptor field that names it" (`05:44`).**
- Problem: `module_descriptor.v1.json` has `additionalProperties: false`, and `ModuleDescriptor` is not `#[non_exhaustive]` (`module_api.rs:680`). After the freeze such a field is therefore a schema v2 under OV-12 (`plan/phase1/00-overview.md:153`) and a break for every Module that builds the struct (the logic at `:836`).
- MA-46 itself (`05:340`) makes the Plugin host one compiled-in Module by proxy, which needs no field.
- Smallest change: drop the phrase, or state that a Plugin host is an in-process Module.
- User-visible: no. This is not a P10-6 blocker, but the sentence promises an additive path that does not exist.

## Additions to the liftable list (`handoff.md:62-68`; wording to match it)

- NX-13：Simulation の Run で再現できない Executor を `prepare` で拒むこと．後で Executor が「再現しない」と申告し，Manifest の `deterministic` を false にする道に替えてよい（schema は変えない．`run.deterministic` はあり，RS-42 は必要条件だけで，`Manifest::seal` も false の主張を残す）．
- MA-30 の "No Island runs on a thread of its own" と NX-14 の最後の文：Executor が自分の仕事を data thread の pass の外で進めること（自分の thread，または外部 process）．装置に律速される class での MA-20 の緩め（Fable の must-have 3）は，このためにある．
- （任意．外部 process に限らない）KC-24 の段 3：Session の `Command`／`Emit` の宛先が component のときの拒否（NX-7）．

Additive changes that are not refusals, for the freeze review's record (no list entry needed):
- an Executor's own Manifest section (a `PrepareContext` field; the schema already admits an Island source);
- a configurable prepare/arm budget (KC-11's constant; a new Kernel environment section);
- a shared-memory-backed constructor of host bytes (`HostBytes` is private).

## Not checked

- Stage G's diff is uncommitted and Sol's code review of it was running, so NX-13 and NX-14 may still change. They were read only from `g.diff`.
- Cross-host reproducibility of CPython and numpy (str-hash seed, SIMD dispatch, BLAS threads): from general knowledge, documentation not read.
- Rust's semver class of a defaulted trait method (the Cargo SemVer guide calls it possibly breaking, minor in practice): not read here. The `PrepareContext`-field route avoids the question.
- Nothing was built or prototyped, so IPC latency and copy costs are not measured.
- Spec 06 was read rule by rule (KC-1…KC-12a, KC-21a, KC-24, KC-30, KC-45, KC-46), not end to end.
- Vision §25 was not re-read for this question. §5–§7, §20, §31, §42, §62, §64 and §65 were.
- Vision §62's "the sample path never crosses an IPC boundary" is stated for v4.0 (`design/vision/11-boundaries-invariants-and-roadmap.md:31-37`). A Python Executor that copies blocks to a child makes that line false afterwards, so the Vision needs a revision row when P10-6 lands.
