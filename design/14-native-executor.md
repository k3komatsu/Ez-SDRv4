# Phase 5 spec 14 — The native Executor (`ezsdr.exec.native` 1.0.0)

| Field | Value |
|---|---|
| Status | Accepted at Gate X (owner, 2026-09-26, as recommended; [`plan/phase5/00-overview.md`](../plan/phase5/00-overview.md) §11) and moved here at Step X. Normative for `crates/ezsdr-exec-native`. Its record — the prototype, the reviews and the mutations — stays in [`plan/phase5/`](../plan/phase5). Amended by maintenance spec 20: KH-2 (NX-4; issue #39; [`plan/maintenance/20-amendments.md`](../plan/maintenance/20-amendments.md)). |
| Scope | The Executor Module `ezsdr.exec.native` 1.0.0: its descriptors, how it loads a component by its `impl` identity, `prepare`, the stepping of its components, how it submits their Actions and handles refusals, the Actions addressed to it, `stop` and `cleanup`; and its component ABI (`Component`, `ComponentContext`, `Implementation`). |
| Not in scope | Components that apply Actions: not yet. The device-paced classes (KC-2): not yet. A component's processing time in virtual time: withdrawn. A run-time check of a budget: not yet. WASM and GPU Executors: none. Event edges: none. |
| Crate | `crates/ezsdr-exec-native`, library `ezsdr_exec_native`. Depends on `ezsdr-kernel` and `serde_json`. Dev-dependency: `ezsdr-kernel` with `testing`. |
| Vision § covered | §19 ("Concrete execution engines remain Modules"; the Executor owns its ABI); §20 (placement validated, never selected); §32's driving model for the Simulation class. |
| Modal verbs | "must" and "must not" are normative (OV-4a). |

---

## 1. Purpose

Vision §19 puts the descriptor of a component and the Actions it speaks in the Kernel and the way it is called in an Executor: "The execution ABI — how a native, WASM or GPU component is invoked, how buffers are handed to it — belongs to each Executor." Phases 1–4 built the Kernel side and tested it with doubles; MA-19b's producer obligation — "the Executor loads each component by its `impl` identity and returns a `PrepareReport` for the Island" — was left "tested by the Phase 5 Reactor Executor". This document is that Executor: the smallest one that runs a Reactor in a deterministic Simulation Run.

It is deliberately small. It runs compiled-in Rust components, step-driven, in the Simulation class only, and applies no Action. Budgets, threads and applied parameters are not part of it.

## 2. Evidence

- **MA-19b is the Phase 1 Module-API obligation that names this phase's Executor as its producer** (`plan/phase1/exit-review/05-module-api.md`: "Phase 2 Simulation Engine and Phase 5 Reactor Executor"; the Simulation Engine is an Authority and loads nothing). Two other producer obligations have no producer yet, and this Executor does not take them on: MA-24's applying half — spec 15 KE-5 limits it to Executors that apply Actions, which this one does not (NX-7) — and MA-17, a Peripheral's timing class (Phase 9).
- **The coordinator already drives an Executor end to end**: KC-10 attaches a component's link ends to its Island fragment, KC-11 hands the Island exactly its descriptors (MA-19a), KC-23 steps every Executor in MA-30's order, KC-24 admits what it submits, KC-39 stops and cleans it up. `ProbeExecutor` in `crates/ezsdr-kernel/tests/support/run_doubles.rs` exercises each; it loads nothing.
- **The prototype** (`plan/phase5/00-overview.md` §2): this Executor with the responder of `plan/phase5/00-overview.md` §7 ran a PING → PONG Run through the real coordinator, and showed that a component submitting its own Actions reports a refusal during the orderly drain as an error, which the coordinator records as an abort (KE-3). NX-6 is the answer.

## 3. Types

```rust
pub const MODULE_ID: &str = "ezsdr.exec.native";
pub const EXECUTOR_KIND: &str = "ezsdr.exec.native";
pub const IMPL_KIND: &str = "ezsdr.impl.native";

pub fn descriptor() -> ModuleDescriptor;                 // NX-1
pub fn executor_descriptor() -> ExecutorDescriptor;      // NX-2

/// The execution ABI this Executor owns (MA-21).
pub trait Component: Send {
    fn prepare(&mut self, ctx: ComponentContext) -> Result<(), ModuleError>;
    fn step(&mut self, until: TimePoint, out: &mut Vec<Action>) -> Result<StepOutcome, ModuleError>;
    fn stop(&mut self, _mode: StopMode) -> Result<(), ModuleError> { Ok(()) }
    fn cleanup(&mut self) {}
}

pub struct ComponentContext {
    pub descriptor: ComponentDescriptor,     // the Spec graph's, parameters included (MA-36)
    pub class: ExecutionClass,
    pub time: Arc<dyn TimeAuthority>,
    pub clocks: Arc<ClockRegistry>,
    pub events: Arc<dyn EventSink>,
    pub inputs: Arc<dyn InputStore>,
    pub links: Vec<AttachedPort>,            // this component's link ends only
    pub source: EventSource,                 // the Island's source root, as the Kernel gives it (KC-8)
}

#[derive(Clone)]
pub struct Implementation {
    pub id: String,                          // the impl.id a descriptor names
    pub hash: ContentHash,                   // the impl.hash it must name
    pub make: fn() -> Box<dyn Component>,
}

pub struct NativeExecutor { /* private */ }
impl NativeExecutor {
    pub fn new(implementations: Vec<Implementation>) -> Result<NativeExecutor, ModuleError>;  // NX-3
}
impl Executor for NativeExecutor { /* NX-4 … NX-8 */ }
```

A `ComponentContext` carries no `ActionSubmitter`: a component's Actions go through its Executor (NX-6).

## 4. Rules

### Identity

- **NX-1** The Module is `ModuleDescriptor { id: ezsdr.exec.native, version: 1.0.0, kernel_api: 4.0.0, roles: [Executor], vocabularies: [], impl_hash: Some(ContentHash::of_bytes(b"ezsdr.exec.native 1.0.0")) }`, returned by `ezsdr_exec_native::descriptor()`. It declares no Vocabulary: it has no keys, no event kinds and no verbs of its own. *Checked by `nx_01_descriptor_registers`; none named for `kernel_api: 4.0.0` exactly.*
- **NX-2** `executor_descriptor()` is `ExecutorDescriptor { module: { ezsdr.exec.native, 1.0.0 }, kind: ezsdr.exec.native, memory_domains: [HOST_MEMORY] (MemoryDomainId::local(0), HD-1), impl_kinds: [ezsdr.impl.native], capabilities: {} }`, and `NativeExecutor::descriptor()` returns it. Admission reads the kind, the domains and the implementation kinds (MA-18, MA-39). *Checked by `nx_01_descriptor_registers`.*

### Loading

- **NX-3** `NativeExecutor::new(implementations)` takes the compiled-in implementations the runtime assembles, as it assembles Modules (MA-32: explicitly, no link-time registration), and refuses two with one `id` (`Rejected`, "NX-3: two implementations are registered as <id>"): which one a Spec meant would be undecidable. `prepare` loads each component of the Island by the descriptor's `impl`: `impl.kind` must be `ezsdr.impl.native`, `impl.id` must name an implementation, and `impl.hash` must equal that implementation's `hash`; otherwise `prepare` returns `Rejected` naming the component and the mismatch, and that component is not built — the Island's components loaded before it were, and `stop` and `cleanup` reach them (NX-4). The hash is what the Manifest records for the component (KC-45, RS-45), so a Run whose Spec names one version of a component cannot run another. This carries MA-19b's producer obligation. *Checked by `nx_03_a_component_is_loaded_by_its_impl_identity` (an unknown id, a wrong hash and a wrong kind each refused, naming the component; a duplicate registration refused; the right identity built and prepared with its descriptor's id, its link end and its Island's source, and a component loaded before a refused one kept, so `stop` and `cleanup` reach it); none named for nothing built.* *Ceiling: the hash is a label the implementation's author chooses, so NX-3 catches a Spec and a registration that disagree, not changed code under an unchanged label.*

### `prepare`

- **NX-4** `prepare(island, ctx)`, which receives each component's memory domain with its Island — an entry of `island.components` is `{ component, memory_domain }` (MA-38; spec 20, KH-2; issue #39):
  1. `ctx.class` other than Simulation returns `Unsupported` ("NX-4: … runs the Simulation class only"): the components are stepped on the calling thread, as the Simulation class steps them; the device-paced classes step Executors on the data thread (MA-30's table as Phase 7's KG-2 amends it), which this Executor does not yet accept.
  2. Every `ctx.links` entry must name the `component` of an entry of `island.components` (spec 20, KH-2; issue #39); one that does not is `Rejected`.
  3. For the `component` of each entry of `island.components` (spec 20, KH-2; issue #39), in the Island's order: a component this Executor already holds (from another Island) is `Rejected`; its descriptor is `ctx.components[id]`, and a missing one is `Rejected`; it is loaded (NX-3); `(implementation.make)()` builds it, and the Executor keeps it **before** calling its `prepare`, so that `stop` and `cleanup` reach a component whose `prepare` failed, as MA-7 has them reach every instance that reached `prepare`; its `prepare` receives a `ComponentContext` whose `descriptor` is the Spec's, whose `links` are exactly the `ctx.links` entries naming it, whose `source` is `ctx.source` (the Kernel gives an Executor `{island}`, KC-8), and whose other handles are `ctx`'s. A component's error is `prepare`'s error.
  4. The Executor keeps `ctx.actions` and `ctx.actions_out` (MA-5a).
  5. It returns `PrepareReport { effective: {}, coercions: [], warnings: [] }`, which the Kernel files under the Island's fragment (SB-41).

  One Executor may run several Islands (SB-22a); `prepare` is then called once per Island (MA-7), and each call adds that Island's components. *Checked by `nx_04_prepare_cases` (a non-Simulation class `Unsupported`; a link end for a component outside the Island refused; a component placed on two Islands refused; each component receives only its own link ends and its Island's source; two Islands on one Executor; a component whose `prepare` fails fails the Island's and is still cleaned up) and `v58_09_a_reactor_answers_a_ping_with_a_timed_pong` (the responder reads `ctx.inputs` and `ctx.clocks`); none named for `stop` reaching a component whose `prepare` failed, for a component of the Island with no descriptor in `ctx.components`, and for `ctx.time` and `ctx.events` being the `ctx`'s.*

### Stepping

- **NX-5** `step(until)` first reads its Action queue (NX-7), then steps every component it holds in component-id order — the order of a `BTreeMap` keyed by `Ident`, across all its Islands — calling `step(until, out)` with an empty `out`. After each component's step, and before the next component's, it submits the Actions that component pushed, in the order pushed (NX-6). It reports `progressed` when any component reported it or pushed an Action (MA-20). Components are stepped under MA-20's contract, which the Executor passes on: consume every input at or before `until`, emit nothing after it, never block, never call `wait_until`. The order is fixed by component id, not by registration or Island order, so a Run's decisions do not depend on how the runtime assembled it (Vision §58 #3). *Checked by `nx_05_components_step_in_id_order_and_their_actions_follow_each_step`; none named for the component-id order across two Islands and for the order of two Actions pushed by one component.*
- **NX-6** Each Action is submitted through `ctx.actions_out` (MA-14a), and only from `step`. A refusal that names at least one violation, **every** one of which has the check `ezsdr.dispatch` or `ezsdr.run_state`, is dropped: those are KC-24's steps 1 and 2, and a round runs only while the Run is `Running` or in cleanup's drain, which freezes dispatch first (RS-6 step 1), so from `step` they say the Run is ending; the decision came too late to act on and the termination already says why, and reporting it would record a clean stop as an abort (KC-32; spec 15 KE-3). Any other refusal fails the step with `Rejected`, "NX-6: component <id>'s <Action kind> was refused: <check>: <reason>; …", which the coordinator records as `Failed { run }` naming the Island (KC-30). *Ceiling: a decision refused because the Run was ending is recorded nowhere; an Executor has no Manifest section (KA-13 is the Provider's).* *Checked by `nx_06_a_refusal_because_the_run_is_ending_is_not_a_failure` (a submitter refusing with each of the two checks: the step succeeds) and `nx_06_any_other_refusal_fails_the_step` (the `ezsdr.target` refusal fails the step with the exact message naming the component, the Action kind and the check; a refusal mixing `ezsdr.dispatch` with `ezsdr.input` fails with a message naming each check; a refusal naming no check fails the step), and end to end by `ke_03_a_decision_after_the_stop_is_not_an_abort` (the responder decides once, in the drain, and the stop stays clean).*
- **NX-7** The Executor applies no Action. An Action in its queue — an `UpdateParameter` of a component parameter, a `SetTimer`, a `Stop` of a component — fails the step with `Rejected`, "NX-7: ezsdr.exec.native 1.0.0 applies no Action, and <kind> for <target> reached it", before any component is stepped: MA-14 forbids accepting it silently, and the Executor has no Vocabulary event to report it with. *Ceiling: the Kernel admits an update of a component parameter, because the parameter declares its class (RS-17); this Executor refuses it at run time, as MA-24 now allows an Executor that applies no Action to do (spec 15 KE-5), so a Run whose components update each other fails. An Executor that applies UC-2…UC-6 to component parameters is Phase 10's.* *Checked by `nx_07_an_action_addressed_to_the_executor_fails_the_step`.*

### Ending

- **NX-8** `arm` and `start` do nothing and succeed. `stop(mode)` calls every component's `stop(mode)` in component-id order, all of them even after an error, and returns the first error. `cleanup()` calls every component's `cleanup()`, drops every component and every kept handle, and is idempotent (MA-7). *Checked by `nx_08_stop_reaches_every_component_and_cleanup_is_idempotent` (a failing `stop` does not keep the next component's from running; after `cleanup` the Action queue and the submitter are held by the harness alone, and an Action pushed then reaches nothing); none named for `arm` and `start` doing nothing, for `stop` called as `Abort` reaching every component, and for the first error when two components fail.*
- **NX-9** The Executor has no randomness and no time source but the components' `ctx.time`, and iterates ordered collections only (PO-11): two Executors prepared with the same Island and fed the same blocks submit the same Actions in the same order. *Checked by `po_11_no_hashmap_and_no_wall_clock_in_simulation_code` (the crate is in its list) and, end to end, `v58_03_reactor_decisions_reproduce_with_their_seed`.*

## 5. Decisions

| # | Decision | Choice | Rejected (one line each) | Ceiling / upgrade path |
|---|---|---|---|---|
| N1 | How components are found | A table of compiled-in `Implementation`s handed to `new`, checked against `impl.kind`, `impl.id` and `impl.hash` (NX-3) | Dynamic loading (Rust has no stable ABI, Vision §62; it is the Plugin path); a global registry filled at link time (MA-32 rejects it for Modules for the same reasons) | Phase 10's native engine may add a loader; the table stays the explicit form |
| N2 | How a component emits an Action | Pushes it onto `out`; the Executor submits (NX-5, NX-6) | Each component holding `actions_out` (`plan/phase5/00-overview.md` R6: each would have to know KC-24's refusal checks) | A component that must learn an admission result |
| N3 | Actions addressed to a component | Refused, failing the step (NX-7) | Applying them (no Phase 5 path sends one); dropping them (MA-14) | when an Executor applies Actions |
| N4 | Execution classes | Simulation only (NX-4) | Accepting any class and stepping anyway (a device-paced class steps Executors on the coordinator's data thread, KC-46) | when this Executor accepts the device-paced classes: not yet |
| N5 | `PrepareReport.effective` | Empty | The components' parameter defaults (two components of one Island may share a key, and the Spec already records every descriptor, KC-45) | An Executor that applies parameters reports what it applied |
| N6 | Where a component's `prepare` error goes | It is `prepare`'s error, so the Run fails `Failed { prepare }` naming the Island (KC-12) | Skipping the component (a Run would lack a component its Spec declares) | none |

## 6. Tests

In `crates/ezsdr-exec-native/tests/native_executor.rs`, with a harness in the style of spec 09's: a `ManualTimeAuthority` on a 1 GHz root, an `EventCollector`, a queue `ActionReceiver`, a recording `ActionSubmitter` whose answer each test sets, and test components that record their calls and push the Actions a test gives them.

| test | expected | rules |
|---|---|---|
| `nx_01_descriptor_registers` | NX-1's descriptor registers with the Executor factory; NX-2's descriptor, and `NativeExecutor::descriptor()` returns it | NX-1, NX-2 |
| `nx_03_a_component_is_loaded_by_its_impl_identity` | an unknown `impl.id`, a wrong `impl.hash`, a wrong `impl.kind` each refused naming the component, and no component prepared; a duplicate id refused by `new`; the right identity built and its `prepare` called with its descriptor's id, its link end and its Island's source; an Island `["c", "d"]` whose `d` is unknown, so `c` was loaded before the refusal: `stop` and `cleanup` reach it | NX-3, MA-19b |
| `nx_04_prepare_cases` | a RealtimeEmulation class `Unsupported`; a link end naming a component outside the Island refused; a component on two Islands refused; each component sees only its own link ends and the source its context gave; two Islands on one Executor, the first `prepare` returning an empty `PrepareReport`, and each Island's components prepared with that Island's own source; a component whose `prepare` fails fails the Island's `prepare` and is cleaned up | NX-4, MA-7 |
| `nx_05_components_step_in_id_order_and_their_actions_follow_each_step` | components `b` and `a` placed in the Island in that order step `a` then `b`; `a`'s Actions are submitted before `b` is stepped; `progressed` is true when only an Action was pushed and false when nothing happened | NX-5, MA-20 |
| `nx_06_a_refusal_because_the_run_is_ending_is_not_a_failure` | refusals with `ezsdr.dispatch` and with `ezsdr.run_state` leave the step `Ok` | NX-6, KE-3 |
| `nx_06_any_other_refusal_fails_the_step` | a refusal with `ezsdr.target`, one with `ezsdr.dispatch` and `ezsdr.input` together, and one naming no check, the `ezsdr.target` refusal fails the step with the exact message naming the component, the Action kind and the check; the mixed refusal's message names each check; a refusal naming no check fails the step | NX-6 |
| `nx_07_an_action_addressed_to_the_executor_fails_the_step` | an `UpdateParameter` in the queue fails the step naming it; no component was stepped | NX-7, MA-14 |
| `nx_08_stop_reaches_every_component_and_cleanup_is_idempotent` | a component failing `stop` does not keep the next from being stopped, and its error is returned; `cleanup` twice is harmless; afterwards the harness alone holds the Action queue and the submitter, and a `step` with an Action queued steps nothing and refuses nothing | NX-8, MA-7 |

The end-to-end carriers, which run this Executor with the responder through the coordinator, are in `plan/phase5/00-overview.md` §8 and spec 15 (`plan/phase5/15-amendments.md`).

## 7. Vision coverage

| Vision | This spec |
|---|---|
| §19 "Concrete execution engines remain Modules"; the ABI belongs to each Executor | §3, NX-3, NX-5 |
| §20 placement is explicit and validated | NX-2 (what admission reads), NX-4 |
| §32 the Simulation class steps every Island | NX-4, NX-5 |
| §58 #3, #9 | NX-5, NX-6, NX-9 and `plan/phase5/00-overview.md` §8 |

## 8. Vision issues found

1. **§19 says "Concrete execution engines remain Modules"** and names none. A `Normative:` line naming this spec as the first (re-review R13).

## 9. Deferred

Applying Actions to components, including updates of component parameters under their classes: not yet. A component's processing time charged in virtual time: withdrawn. Threads, and the classes other than Simulation: not yet. Event edges and their queue: none. A Manifest section of an Executor's own (when one needs it).

## Changes

| date | rules | change | record |
|---|---|---|---|
| 2026-10-10 | NX-4, §4 | `ComponentContext.source` is the `EventSource` the Kernel hands the Executor (`{island}`), not a `ResourceId` formatted from the Island id; the fragment id `island_<n>` is unchanged | [spec 27](../plan/maintenance/27-role-typed-identities.md) §2 |
| 2026-10-11 | NX-3 | the report names no fragment, so the Executor derives no `island_<n>` label; the Kernel files it under the fragment it invoked | [spec 27](../plan/maintenance/27-role-typed-identities.md) §3 |
| 2026-10-16 | NX-3, NX-4 (§6 `nx_04_prepare_cases`) | Test lines and §6 rows state only what their tests assert (the Test-line sweep): the §6 row's stale fragment claim is narrowed to the empty `PrepareReport` and each Island's own source, and `none named` is added for a component with no descriptor in `ctx.components` and for the components loaded before a refused one; no change of behaviour | Test-line sweep, 2026-10-16 |
| 2026-10-16 | NX-3 and the §6 row for `nx_03_a_component_is_loaded_by_its_impl_identity` | test added for a condition the Test-line sweep found unpinned (the components loaded before a refused one, kept so `stop` and `cleanup` reach them): `nx_03_a_component_is_loaded_by_its_impl_identity`, whose §6 row is amended; no change of behaviour | plan 32, triage A1 |
| 2026-10-25 | NX-1, NX-3, NX-4, NX-5, NX-6, NX-8 | Test lines narrowed to what their tests assert, tests that pin a condition named, and conditions no test asserts listed under none named (second test-line sweep); no change of behaviour | [plan 32](../plan/maintenance/32-test-line-sweep.md) |
| 2026-11-15 | NX-4, NX-8 | Test lines narrowed to what their tests assert, tests that pin a condition named, and conditions no test asserts listed under none named (third test-line sweep); no change of behaviour | [plan 32](../plan/maintenance/32-test-line-sweep.md) |
| 2026-12-05 | §0 Not in scope, §1, N3, §9 | the Phase 10 labels leave: what is not built is stated as not yet, and the processing time in virtual time is withdrawn | Phase 10 stage A (owner decision P10-4) |
