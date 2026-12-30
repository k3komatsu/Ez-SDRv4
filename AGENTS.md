# AGENTS.md — working in the Ez-SDR repository

Read this before touching anything. Current state and next step: [handoff.md](handoff.md).
Operational details (CLI commands, model assignments, quotas, gates, parallel lanes): [plan/maintenance/workflow-ops.md](plan/maintenance/workflow-ops.md).
Claude Code subagent policy: [plan/maintenance/claude-subagents.md](plan/maintenance/claude-subagents.md).
Bench host & hardware setup: [plan/maintenance/bench-env.md](plan/maintenance/bench-env.md).

> Size cap: `AGENTS.md` stays <= 16,000 bytes (enforced by `plan/maintenance/tools/rules.py`) so every agent harness loads it untruncated. Put detailed procedures and history in `plan/maintenance/workflow-ops.md`.

## Safety core (every agent, every task)

- Never push `master` or v3 tags, never `git push --tags`/`--all`, never `git add v3/` (§1). Only the orchestrator commits and pushes (§9).
- Mutation rows run only through `plan/maintenance/tools/remote/remote_mutate.py`; never run `mutate.py` locally or apply a mutant to a checkout (§7). Mutant sweeps (`sweep_mutants.py` under `simq`) likewise run only in a sim container on the tool's own copy (per-crate check of pure-rule crates before the release, not a gate).
- One agent edits a tree at a time (except orchestrator edits to process/plan/record files outside the implementer's task); reviewers stay read-only (§9).
- Kill processes by PID, never by name pattern. Test temp files go on `/tmp`. Build output never goes inside the tree (§7).
- Before any transmit on the bench, the owner confirms >= 30 dB attenuators are in the loopback ([bench-env.md](plan/maintenance/bench-env.md)).
- No version bumps and no `schemas/SCHEMA_CHANGELOG.md` entries before the v4.0 release (§6).
- Implementers run `cargo fmt --all` before reporting; read-only reviewers never format (§9).
- `agy --dangerously-skip-permissions` runs only in a disposable `/tmp` copy of the tree, never in a checkout ([workflow-ops.md](plan/maintenance/workflow-ops.md)).

## 1. Repository layout

v4 lives in **[k3komatsu/Ez-SDRv4](https://github.com/k3komatsu/Ez-SDRv4)** (`origin`, default branch `main`); v3 lives in **[k3komatsu/Ez-SDR](https://github.com/k3komatsu/Ez-SDR)** (`master` and `v2.11`/`v3.0.x` tags).

| Branch | Content | Status |
|---|---|---|
| `main` | **v4** — Rust rewrite (`crates/`, `schemas/`, `python/`), accepted specs (`design/`), phase records (`plan/phaseN/00-overview.md`). Phases 1–8 and 10 are Gate X accepted; current work is in [handoff.md](handoff.md). | active |
| `master` | **v3** — D + C++ UHD bridge + Python client. Local only here; GitHub home is `k3komatsu/Ez-SDR`. | maintenance |
| `spike/uhd` | Throwaway UHD spike (2026-09-26). Never merge; findings in `plan/spikes/2026-09-26-uhd.md`. | archived |
| `worktree-phase7-impl` | Merged Phase 7 branch. Takes no new work. | merged |
| `gh-pages` | Orphan branch for https://k3komatsu.github.io/Ez-SDRv4/. Change only when the user asks. | published |

Rules:
- Never graft, rebase, or merge `master`, `main`, or `gh-pages` into each other. Never commit to `master` from a v4 session unless explicitly asked.
- v4 work lands on `main` (via approved work branches/worktrees integrated by the orchestrator).
- `v3/` is an ignored git worktree detached at `4a474e99` (v3.0.28). Never `git add v3/`, never delete or move it: design/plan docs cite `v3/...` paths and line numbers at that commit.

## 2. Design truth & accepted specs

- **Vision:** index [Ez-SDR_v4_ARCHITECTURE_VISION.md](Ez-SDR_v4_ARCHITECTURE_VISION.md), body [design/vision/](design/vision) (§1–§68). Never renumber, merge, or delete `§N` (audits cite `§N` and `CMA §N`). [design/archive/Ez-SDR_v4_core_module_architecture.md](design/archive/Ez-SDR_v4_core_module_architecture.md) is frozen; never edit it. When editing the Vision, preserve navigation headers/footers and add an index revision row. Vision sections covered by accepted specs keep their rationale and end in a `Normative:` line; do not add normative text to the Vision.
- **Accepted specs (`design/00-documents-and-crates.md` … `design/18-uhd-radio.md`):** normative text only (DA-1 format: one topic in a few lines, ending in `*Test:*` or `*Producer obligation*`; rationale/history belong in the closing `## Changes` table and linked decision record). One home per topic; Provider specs cite Vocabulary rules. Never renumber or reuse rule IDs (withdrawn rules keep a one-line stub). `plan/maintenance/tools/rules.py` must pass (`--base` pre-change commit; `--self-test` checks the tool). The OV/PO rules (schemas, releases, hashes, crates, checks) are in `design/00-documents-and-crates.md`.
- **User-visible limitations:** [KNOWN_LIMITATIONS.md](KNOWN_LIMITATIONS.md). Update in the same commit that adds/changes a user-visible Ceiling or fixes a listed entry. Never reuse KL numbers. GitHub-tracked bugs do not go there.
- **Reading order:** new agents read index "How to read" -> Vision Part 01 -> §65 (42 invariants) -> relevant `design/` specs -> §58. Returning agents read [handoff.md](handoff.md), the brief, touched contracts, and connected code.

## 3. Settled design constraints (do not relitigate)

Full list: Vision §65 (42 invariants). Core rules that shape every type:
- **Kernel stays small:** three tiers — Kernel (never breaks in a patch release, OV-12d), Vocabulary (additive), Extensions (namespaced). Nothing on §6's exclusion list (UHD API, CUDA, wasmtime, RFNoC graphs, 802.11, placement optimisers, metrics frameworks) enters Kernel crates.
- **"Kernel" means only the Core tier.** The simulator is the **Simulation Engine** (`sim-engine`), never a kernel.
- **Time is integer ticks at a rational rate; every timestamp names its `ClockDomain`.** Never floating-point seconds. A sample-rate change starts a new `SampleClock`.
- **Stream Contract is normative:** `SampleBlock`s are immutable-after-publish refcounted handles tagged with a `MemoryDomain`; gaps are flags + time jumps, never filled; validity is per channel; TX bursts use `START_OF_BURST`/`END_OF_BURST`; in-burst jumps are `TX_DISCONTINUITY`, never zero-padded.
- **Mock enforces the hardware envelope:** a Mock that accepts what an X310 rejects is a bug. Timing/Performance envelopes are checked at `validate()` and runtime on both.
- **Intent and binding are separate:** `ExperimentSpec` = intent (`rx`/`tx` resource requests); `BindingProfile` = bindings + placements + environment (channel, faults, RF safety). Never mix them.
- **Everything is a Run:** `connect()` opens a Session = Run with an implicit Spec and typed action log; every Action is admitted on the control path before dispatch.
- **Compile before RUN; real-time path never parses Spec/JSON.** No structural graph mutation during RUN; parameters change only through declared update classes.
- **Modules talk only through Kernel contracts** (no concrete Module-to-Module dependency). Coherence is declared by the owning Provider, never inferred across Providers.
- **Kernel public types are schema-first, versioned, language-neutral.** Unsupported versions are refused, never silently reinterpreted.
- **Core validates; it does not optimise** (no automatic placement, graph fusion, or transfer planning).

## 4. Order of work

Vision §67: Phases 1–7 -> Phase 8 (Mock <-> X310 parity, accepted) -> 8b (multi-device, implemented; bench checks left) -> 8c (RFNoC Replay, accepted) -> receive Replay (landed) -> Radio/UHD generality audit (done) -> Phase 10 (native components, accepted) -> full rule verification & Kernel review (done) -> bench checks (next) -> **v4.0 release** (no freeze, OV-12d) -> Phase 11+ (Packet/PDU + TUN/TAP, WASM, GPU).

- Most tests run without hardware (§61); parity tests fail if Mock is looser than measured hardware (§59).
- Logical boundaries matter, not crate count (§60).

## 5. v3 is evidence, not a template

Use `v3/` only for behavioural requirements and historical lessons (cite as `v3/<path>[:line]`). Never port its wire format, structure, or command IDs. Key behavioural regressions (§61): continuous repeat across wrap; capture at requested `TimePoint`/sample index; timed TX/RX start; multi-device 10 MHz + PPS aligned start with PPS armed first.

## 6. Design & engineering discipline

- **Adversarial, evidence-driven, minimal-core:** verify claims against repo and primary sources; tag `VERIFIED` vs `INFERRED`. "Not in Core" is a good answer; scope creep equals a missing feature. Lead with one recommendation plus rejected alternatives, not a menu. Review-only tasks edit no design docs unless asked.
- **Pre-release: long-term benefit over compatibility:** before the v4.0 release breaking changes are allowed, in the Kernel too, when clearly better long-term. v4.0 freezes nothing (owner 2026-12-30): 4.0.x never breaks, 4.x may, with a change-log entry (OV-12d). Do not bump crate/module/schema/package versions or write `SCHEMA_CHANGELOG.md` entries before the release; keep `schema_freeze` green and refuse unsupported versions.
- **Simplify, but stay in control:** every simplification lands with pinning tests, independent review, and the mutation gate; stage large changes so every step stays green.
- **Three strikes on one failure mechanism -> doubt the design:** count bugs, issues, and review findings alike by root mechanism (`mech:<name>`), not symptom (`area:<name>`); review FAILs that are only a missing test or a stale copy of a rule do not count. Ledger: [plan/maintenance/failure-mechanisms.md](plan/maintenance/failure-mechanisms.md). Every commit naming an issue requires a `mech:` label + ledger update (or a `mech: none — <reason>` comment; enforced by `land.sh`). On the third strike for a mechanism, stop patching locally and write a design note before fixing any open bug of that mechanism.

## 7. Git, build, and mutation rules

- Stop exactly where asked (`git add` != commit != push). Conventional Commits subjects (`feat:`, `fix:`, `chore:`, `docs:`); commit body records decisions, not diffs.
- Build outputs stay outside the tree (`~/.cache/cargo-target/Ez-SDRv4` locally, or `rdev.py` on `sim02`/`sim03`). Keep the tree free of `__pycache__` (`PYTHONDONTWRITEBYTECODE=1`; Python tools set `sys.dont_write_bytecode = True`) and OS/editor junk.
- Rust formatting uses `rustfmt.toml` (`max_width = 200`); format changed code with its change, never mix unrelated repo-wide formatting into a structural diff. After formatting, `rules.py` must still match every mutation anchor exactly once.
- Full build/remote/mutation/gate commands live in [plan/maintenance/workflow-ops.md](plan/maintenance/workflow-ops.md) §4.

## 8. Subagent usage policy (Claude Code only)

See [plan/maintenance/claude-subagents.md](plan/maintenance/claude-subagents.md). Defaults: fact-finding -> Haiku, bounded implementation -> Sonnet, or DeepSeek V4.1 Flash when the brief or reviewed test plan fixes what, where and which tests ([workflow-ops.md](plan/maintenance/workflow-ops.md) §1), judgment/review/design -> Opus, step-0 design review -> Fable; single subagent at a time unless explicitly approved (except re-check reviewer and one agent per approved parallel lane).

## 9. Multi-model workflow (summary)

Full operational details, CLI invocations, quotas, and checklists live in [plan/maintenance/workflow-ops.md](plan/maintenance/workflow-ops.md). Current model assignments live ONLY in `workflow-ops.md` §1 (single source of truth).

**Step order:**
0. **Design** (for lasting decisions: Kernel/Vocab/schema, user API, shared Provider rule, Ceiling/`KNOWN_LIMITATIONS.md`, hard-to-reverse choices): Opus (`max`) drafts (>= 2 alternatives + UX check with a blind prediction, `workflow-ops.md` step 0) -> Fable checks every owner question's recommendation and premises -> owner settles direction -> Fable + Astra + Neon review adversarially with the same prompt -> owner decides remaining points.
1. **Brief:** names risk. A step is **risky** if it changes a queue, deadline, identity, lifecycle, FFI ownership, or fake/hardware boundary (non-risky steps skip steps 2–3). Lists the operation sequences that matter (with expected outcomes and `VERIFIED`/`INFERRED` hardware assumptions), checks new refusals against `EA-16` and user specs, checks state-machine discipline (no overloaded composite states; share Provider rules in `ezsdr-radio`), and lists affected hardware tests.
2. **Test plan** (risky steps, before code): states the test, assertion, observation mechanism, and caught failure for each sequence; for state machines (`staging`, `timeline`, `tx`, `rx`, `replay`), default to a small independent reference model + randomized/differential sequence tests, keeping rig tests for wiring/locks/boundaries. Extend the plan for every state/failure path added during implementation.
3. **Plan review:** Astra at medium effort (+ Neon) reviews, writing failure scenarios first. Orchestrator adjudicates; at most **one** narrow re-check (Opus + Neon). Remaining items go to failing-first tests / sub-step review, or back to step 0 if design.
4. **Implement** (Sonnet, or DeepSeek when the plan is fixed; `workflow-ops.md` §1). Add tests & mutation rows for every added path.
5. **Sub-step review / self-review:** behaviour-changing sub-steps are reviewed by Opus + Neon in parallel (mechanical sub-steps: Neon alone). Orchestrator commits each clean sub-step locally on `work/<step>` (never pushed) only after the implementer has exited.
6. **Pre-code-review check:** orchestrator checks brief fidelity, unchanged behaviour, and design intent, and runs the full mutation lists (`remote_mutate.py all`) so broken rows settle before code review.
7. **Independent step-end code review:** Astra alone (trial from 2026-12-21; Neon optional), without seeing orchestrator findings. Checks correctness, missed scenarios, maintainability, and UX clarity.
8. **Fixes & Gate:**
   - **Fix re-check:** Neon alone, plus the orchestrator reading the fixed code for concurrency, lock, lifecycle, or design-level fixes (trial from 2026-12-21).
   - **2-FAIL loop cap:** if a sub-step's fix round fails review **twice in a row** with a major in production code or design (especially on the same `mech:`), stop local patching and either decouple the responsibility or return to step 0. If both FAILs are only tests, mutation rows or text, the third fix follows the reviewer's concrete fix, is shown failing at its claimed assert with the mutant applied, and gets one Neon re-check; a further FAIL goes to the owner.
   - Close with `gate.py --mutation all --base <step start>` (re-gate after any code, test, schema, configuration, or tooling change), squash-land on `main` via `land.sh`, and archive durable records (`brief`, final `test-plan` if any, per-finding `dispositions`, `gate.json`).

**What the owner decides:** user-visible API/Spec/Python semantics, error/refusal appearance, Manifest schema, `KNOWN_LIMITATIONS.md`, feature removal, defaults/limits/bench values, RF attenuator check (each wiring and each new day, `bench-env.md`), irreversible actions, process rule changes, and extra costly model runs. Everything else is decided and recorded by the orchestrator (reversible by the owner). If a review refutes a decision's premise, bring it back to the owner immediately rather than wording around it. Before bringing a recommendation to the owner, have it checked: a draft's owner questions by Fable (step 0), and a recommendation the orchestrator composes mid-conversation by checking its premises in code/specs itself, or by an agent when it cannot.

**`handoff.md` holds only the present** (<= 300 lines and <= 25,000 bytes, enforced by `rules.py`). Move finished records to `plan/phaseN/00-overview.md` or the step's plan file at landing.
