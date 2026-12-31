# Workflow Operations — multi-model coordination, gates, and records

Operational reference for the orchestrator and tooling, extracted from `AGENTS.md` so the core rule file stays small enough to load untruncated in every agent harness. Core safety rules, architectural constraints, and the high-level step order live in [AGENTS.md](../../AGENTS.md). Current state and open items live in [handoff.md](../../handoff.md).

## 1. Current Model Assignments (Single Source of Truth)

| Role | Model / Tool | Notes |
|---|---|---|
| Orchestrator | Claude Opus (Claude Code) | Owns owner decisions, briefs, adjudication, gates, commits, and pushes. |
| Implementer | Claude Code Sonnet subagent (`general-purpose`, `model: sonnet`, default since 2026-11-21), or DeepSeek V4.1 Flash direct (owner 2026-12-16, after the #152, #150, #154 and #153 trials) | **DeepSeek** (`cd <lane worktree> && opencode2 run --standalone -m "opencode-go/deepseek-v4.1-flash#max" --auto "$(cat task.txt)" < /dev/null`, one run per tree, 30-minute watch) takes a step whose brief, or for a risky step whose Opus-drafted and reviewed test plan, already fixes what changes, where, and which tests: it implemented such plans exactly and passed code review on the first round, at about a tenth of Sonnet's cost (INFERRED). Its task requires each new test shown failing on the old code at its claimed point (quote the line) and each new mutation row checked in a /tmp copy; the orchestrator reads the diff and reruns the tests before review; the review chain is unchanged. **Sonnet** keeps steps that leave design to the implementer or concurrency, lock or lifecycle judgment inside the implementation: DeepSeek's self-directed design missed whether a test reaches its code, what a loosened check stops checking, and saturation or policy details (#154, #153 plan rounds). Either may offload mechanical bulk edits to DeepSeek (prompt template `~/.cache/ezsdr-fixes/tools/deepseek-offload.txt`; touch no files while it runs, inspect diff & run tests before accepting). |
| Design reviewer (step 0; also the pre-owner check) | Fable 5.2 (`model: fable` if `claude-fable-5-2`, else `claude -p --model claude-fable-5-2` with prompt on stdin) + GPT-6.3 Astra + Gemini 4 Neon high | Three model families on the chosen direction, same prompt, each writing its own failure scenarios first. Report Fable's model and cost (no budget cap). Avoid running an Astra design review in the same 5-hour Codex window as an Astra code review. |
| Test-plan reviewer (step 3) | Astra at medium effort (`codex exec -m gpt-6.3-astra -c model_reasoning_effort=medium -s read-only -C <checkout> -o <file> "<prompt>" < /dev/null`; owner 2026-12-14, replaces Sol 6.2) + Gemini 4 Neon high (when Gemini window allows) | Same prompt; each writes its own failure scenarios before reading the brief or checklist. |
| Sub-step reviewer | Claude Opus subagent (`model: opus`, effort `high`, read-only) + Gemini 4 Neon high | Both run in parallel on every sub-step that changes behaviour. A mechanical sub-step that changes no behaviour runs Neon alone. |
| Fix re-check reviewer (step 8) | Gemini 4 Neon high alone for every fix round; for concurrency, lock, lifecycle, or design-level fixes the orchestrator also reads the fixed code against the finding (trial from 2026-12-21, owner) | [The review analysis of 2026-12-21](reviews/2026-12-21-reviewer-analysis.md) (RX-1 … RX-2, S2): in 14 re-checks with both, Opus raised no major Neon lacked; Neon raised 3 Opus lacked. Trial so far (S2, RX-2, RX-3): eleven re-checks by Neon alone, three of them FAIL; two found a production defect the orchestrator's own reading had passed over (the step-end fixes of RX-2 and RX-3). RX-5: two more, both PASS. Review the trial after a few steps. |
| Step-end independent code reviewer (step 7) | GPT-6.3 Astra (`codex exec -m gpt-6.3-astra -c model_reasoning_effort=high -s read-only -C <checkout> -o <file> "<prompt>"`) alone; Gemini 4 Neon high optional (trial from 2026-12-21, owner) | Runs without seeing the orchestrator's findings. The 2026-12-21 analysis: in 6 of 7 steps only Astra found the production defects that passed the sub-step reviews (9); Neon found 1 Astra lacked. RX-5: Astra alone found 2 Majors in production code that the Opus and Neon reviews had passed. |
| Fallback second reviewer | GPT-6.1 Terra (`CODEX_HOME=<second account> codex exec -m gpt-6.1-terra -c model_reasoning_effort=high -s read-only … < /dev/null`) | Used only when the Gemini weekly/5-hour window is low. Gemini Hydrogen and Carbon are not used. |

## 2. CLI Invocation & Quota Discipline

- **Neon (`agy`):** always runs in a disposable `/tmp` copy, never in a checkout:
  ```sh
  rsync -a --no-times --exclude .cargo --exclude target --exclude .git <checkout>/ /tmp/<copy>/
  # copy referenced brief / plan / diff into /tmp/<copy>/ and point prompt there
  (cd /tmp/<copy> && agy -p "<prompt>" --model gemini-4-neon-high --mode plan --sandbox --dangerously-skip-permissions --print-timeout 1800s < /dev/null > <review-file>)
  rm -rf /tmp/<copy>
  ```
  Run one `agy` call at a time and check `agy usage` beforehand. Neon may run beside Astra or Opus (different accounts).
- **Codex (Astra):** check both windows without spending a turn via `python3 plan/maintenance/tools/codex_limits.py` (prefix `CODEX_HOME=~/.codex-2` for the second account). One Astra code review uses ~22–29 % of the 5-hour window (at most two per window). Run one Codex review at a time (launching two in parallel can hang at 0 bytes). When the main account's 5-hour window runs low, use the second account and say which account ran the review; when both are low, wait for reset while continuing work that does not need that review.
- **OpenCode2 (when used for DeepSeek offload or legacy sessions):** `--standalone` for one-shot offload. If using the background service (`opencode serve`), delete finished sessions with `opencode2 session delete` and verify `opencode2 session list` before restarting the service (restarting resumes interrupted sessions against the checkout). Never send a new task to an idle session with `-s` (can hang); start a fresh run instead. Check `~/.local/share/opencode/log/opencode.log` before killing an apparent hang (initial snapshot can take >4 min). Watch for `Session interrupted: inactivity` in DeepSeek logs, not only report files.
- **Every review prompt** asks the reviewer to write its own failure scenarios before reading the checklist, the plan, or earlier reviews.

## 3. Detailed Step Procedures & Guardrails

### Step 0 (Design) & UX Check
Required for any step changing a Kernel/Vocabulary contract or schema, user-facing API meaning, a rule shared by both Providers, a user-visible Ceiling or `KNOWN_LIMITATIONS.md` entry, or anything hard to reverse.
1. An Opus subagent (`effort: max`) drafts: user-facing contract, >=2 alternatives with rejection reasons, deciding principles, check against existing promises (EA, RM, KL), hardware evidence (`VERIFIED`/`INFERRED`), and what becomes impossible later.
2. **UX 3-question check** (required whenever the step touches user-facing API, errors, Profile keys, or `KNOWN_LIMITATIONS.md`):
   - Can an experimenter who does not know internal rule IDs (`RM-xx`, `UR-xx`, `KC-xx`) tell what to do next from the error text alone? (Prefer actionable text with the rule ID at the end, e.g., `... (RM-8)`.)
   - How few lines does it take from Python, and is there a working example or update in `python/examples/`?
   - Is any new `KNOWN_LIMITATIONS.md` entry a real user limit rather than internal architecture notes?
   - **Blind prediction** (owner 2026-12-27; every change of behaviour a user can see): *does a researcher who does not know the specs, looking at their own code, predict what happens? If not, doubt the spec first.* Whoever has read the spec can no longer answer this, so it is a procedure:
     1. An agent that is told not to open `design/`, `plan/`, `KNOWN_LIMITATIONS.md` or the source gets the user-facing text (README, docstrings of the calls used) and a few short programs or profiles, the easily mistaken spellings included, and writes down what each will return, raise or transmit.
     2. The same programs run on the Mock.
     3. Each difference is settled by changing the spec, the text or the code. An entry in `KNOWN_LIMITATIONS.md` alone does not settle one: it names its cause (hardware, a trade-off with its reason, or a gap in our design), and a gap goes to the owner as a question whether to close it.
     A few programs per change; once before the freeze about 30, after the findings of [prefreeze-findings](reviews/prefreeze-findings.md) are repaired. It does not find what only hardware shows, the Kernel's inner shapes or needless complexity; the reviews keep those. Reason: tests and reviews measured the code against the spec, so a wrong spec passed (table D there).
3. **Pre-owner check (owner 2026-12-19):** before any owner question, Fable reads the draft's owner questions together and checks each recommendation's premises (code, specs, physics, hardware facts), whether a better option exists, and what the owner is likely to ask back; the orchestrator revises the recommendations with it. A recommendation the orchestrator composes mid-conversation (a follow-up answer, a reworked option) has its premises checked in code/specs first, or goes to an agent when that cannot be done in a few lookups; an unchecked claim is not presented as a recommendation. Reason: in the 2026-12-18/19 step 0s several recommendations were reversed or rested on false premises (TM-13a sentence, the bounded-drift SCO, the LO-offset stage, silent interpolation, separable transmit delay, RX-1's "B does not move").
4. Orchestrator owns the draft and brings decisions to the owner one at a time before spending review quota.
5. Fable 5.2 + Astra + Neon review the chosen direction with the same prompt. Owner settles remaining points (and may reopen direction).

### Steps 1–3 (Brief, Test Plan, Plan Review)
- **Risky step:** changes a queue, deadline, identity, lifecycle, FFI ownership, or fake-vs-hardware boundary. Non-risky steps skip steps 2–3.
- **Risky brief requirements (mandatory):**
  - List the operation sequences that matter, each with its expected result (short sequences, not a Cartesian product of every state and operation), and the hardware or UHD behaviour they rely on marked `VERIFIED` or `INFERRED` (keep shared multi-step behaviour once with its sources in the shared plan file).
  - Check every refusal the step adds against `EA-16` and the user-facing specs before the brief fixes it.
  - Check state-machine discipline: (a) do not overload an existing composite state machine with a second meaning; (b) share rules between MockRadio and UHD via pure functions in `ezsdr-radio`.
  - List prior stage error patterns as explicit prohibitions; list affected `#[ignore]` hardware tests for the implementer's audit table (test, expectation, still right / fixed / cannot tell).
- **Brief operational checklist (always include):**
  - Target ~1,500 lines (prod + tests) per stage; factor repeated setup into helpers; 1–2 assertions per planned sequence.
  - Mutation runs only via `remote_mutate.py` (never local `mutate.py`, never mutate the checkout); `cargo fmt --all` before reporting; foreground waits for reviews/builds/gates (backgrounding stops on agent exit).
  - Never delete a reachable sequence's test without a replacement; grep deleted names in `mutations.json` (`new` and `filter`); add no wall-clock-dependent tests.
- **Test plan (step 2, risky steps, before code):**
  - For each planned sequence, state the test, what it asserts, how the assertion observes the behaviour, and the wrong behaviour that would fail it.
  - **Differential / model-based default (state machines):** for risky steps touching `staging`, `timeline`, `tx`, `rx`, or `replay`, pair a small independent reference model with randomized/exhaustive sequence tests (like `T-D` or the sorted-`Vec` model test of `staging/index/tests.rs`), keeping FakeDevice/thread integration tests focused on wiring, locks, and hardware boundaries. Keep test plans concise (target <= 20 KB where practical).
  - **Implementation extension (step 4):** the implementer extends the test plan for every state or failure path the implementation adds.
- **Plan review cap (step 3):** Astra at medium effort (+ Neon) reviews once; at most **one** narrow re-check of the corrected plan (Opus + Neon). Remaining plan items move to failing-first tests and the first sub-step review, or back to step 0 if they are design questions.

### Steps 4–8 (Implementation, Reviews, Fix-Loop Cap, Gate)
- **Self-review (step 5, optional when sub-step reviews cover it):** one fresh read-only round; waive in brief when non-risky or covered by immediate sub-step review. Checklist: planned sequences & mutation power, scope (missing/extra), caller/transition grep for every "every/only/all" claim, `design/` contradictions, and maintainability checks below.
- **Local sub-step commits:** keep one local commit per sub-step on a work branch (`work/<step>`, **never pushed**); the orchestrator commits only **after the implementer has exited**.
- **2-FAIL Fix-Loop Cap (anti-churn rule):** if a sub-step's fix round fails review **twice in a row** with a major in production code or design (especially on the same `mech:` failure mechanism), **do not attempt a third local patch**. Stop and either (a) decouple the new responsibility from the existing state machine or (b) return to step 0 to revise the design.
  - **Test-only FAILs:** when both FAILs' majors are only in tests, mutation rows or text (the class §6 of `AGENTS.md` does not count as a strike), going back to the design fixes nothing. The third fix instead follows the reviewer's concrete fix; the implementer runs the test with the mutant applied (in a `/tmp` copy) and quotes it failing at the assert it claims; Neon re-checks once. A further FAIL goes to the owner. (Owner, 2026-12-13.)
- **Step 6 (pre-code-review checks):** orchestrator checks brief fidelity, unchanged behaviour, and design intent. Runs the **full mutation lists** (`remote_mutate.py all`) once before Astra's code review and settles every failing row, so cross-sub-step broken rows surface before spending code-review quota.
- **Step 8 (fix rounds & gate):** after a major fix, re-check per §1. Repeat new timing-sensitive tests 20 times (not pure tests). Run the full gate once before landing, and **re-gate for any code, test, schema, configuration, or tooling change** made after it; closing records (`dispositions`, `brief`, final `test-plan`, `gate.json`, `handoff.md`) may be added afterwards without re-gating if nothing else changed and `rules.py` passes.
- **Watchdog:** run `plan/maintenance/tools/mutation_watchdog.py` in the background during implementation runs and stop it at gate close. Note it can false-alarm on deletion mutants or common words in `new`.

## 4. Build, Test, Mutation & Parallel Lanes

- **Build output** never lives in the tree: main checkout uses `~/.cache/cargo-target/Ez-SDRv4` (untracked `.cargo/config.toml`); host review copies use `CARGO_TARGET_DIR=~/.cache/cargo-target/Ez-SDRv4-review` with `CARGO_INCREMENTAL=0` and fresh timestamps (`rsync -a --no-times --exclude .cargo`, `find <copy> -type f -exec touch {} +` before each build session, never interleaving two copies). Local post-commit hook deletes `Ez-SDRv4-review` when no `cargo`/`rustc` runs.
- **Remote builds (`rdev.py`):** run builds, tests (`cargo nextest run` is installed in `ezsdr-v4-dev:uhd4.10`; `gate.py` pairs it with `cargo test --workspace --doc`), clippy, and Python suites on `sim02`/`sim03` via `python3 plan/maintenance/tools/remote/rdev.py [--host sim03] -- <cmd>` (per-checkout copy + target volume; run one call per checkout at a time). Local builds/tests are also allowed on `usrp-lnx03` (`gate.py --remote local`), though remote is the default to keep the bench PC quiet.
- **Mutation runs (`remote_mutate.py`):**
  - Fix rounds: touched/added rows only.
  - Sub-step local commits: `plan/maintenance/tools/impact_rows.py --base <sub-step start>`.
  - Full gate: `REMOTE_SSH="ssh -o BatchMode=yes" REMOTE_CPUS=2 python3 plan/maintenance/tools/remote/remote_mutate.py all sim02:16,sim03:16`.
  - Mutant schemata (`plan/maintenance/tools/schema.py`) are enabled by default (`EZSDR_MUTATE_SCHEMA=1`, serial `jobs=1`; `kill: "bound"`, `real_clock`, `equivalent`, and source-scan rows run textually). Disable with `EZSDR_MUTATE_SCHEMA=0` or `mutate.py --no-schema`; validate full-load zero-false-kill invariance with `remote_mutate.py --noop-schema all sim02:16,sim03:16`.
  - Keep `shards * REMOTE_CPUS <= 32` per host. Outcome comes from structured `EZSDR-ROW` lines (signals/timeouts/infra markers are `ERROR` unless `"kill": "bound"`).
  - Adding rows: prefer 1 row per rule condition, refusal, or lock boundary; where a pure function already has a differential/model-based test suite, keep 1–2 representative sanity rows rather than duplicating every branch.
- **One gate command:**
  ```sh
  PYTHONDONTWRITEBYTECODE=1 python3 plan/maintenance/tools/gate.py \
      --out ~/.cache/ezsdr-fixes/gates/<tag> --mutation all --base <pre-change-commit>
  ```
  Pass `--parallel-local` when no RF hardware bench test is running on `usrp-lnx03` to run the local build/test lane (`fmt`..`py39`) concurrently with remote `e2e` + `mutation` on `sim02`/`sim03`.
  Verdict counts only with its `gate.json` manifest (checked against `plan/maintenance/tools/known-survivors.txt`). Every step in `gate.py` (including `e2e`) is mandatory for a full `PASS`.
- **GitHub CI** ([ci.yml](../../.github/workflows/ci.yml), about 15 minutes) runs format, clippy, `rules.py`, the Rust and Python suites and the wheel on every push to `main` and pull request. A timing-marked test is re-run alone by the gate's rule (`ci_test.py`). It has no UHD build, mutation rows or bench, so it replaces no gate. Try a change to it on a `ci/**` branch, and one to [release.yml](../../.github/workflows/release.yml) on `trial/**`, which publishes nothing. A red `main` is looked at before the next landing.
- **Python:** always `PYTHONDONTWRITEBYTECODE=1` (and tools set `sys.dont_write_bytecode = True`), venv outside tree (`~/.cache/ezsdr-venv`), `EZSDR_SERVER` pointing at the same tree's `ezsdr-server`.
- **Parallel lanes:**
  - At most two active lanes: lane 1 in main tree, lane 2 in a worktree (`~/local_work/Ez-SDRv4-<topic>` with its own ignored `.cargo/config.toml` and work branch). Never edit the same files concurrently. A third worktree is allowed only while one lane is stopped waiting on the owner.
  - Heavy compute uses `~/.cache/ezsdr-fixes/tools/simq`: pass `--host sim02` or `--host sim03` for single-host jobs, and omit `--host` for full two-host mutation runs (acquires `sim02` then `sim03` in fixed order). The `--host` flag must match every host the command actually touches (note: `gate.py --hosts sim03:16` still defaults remote build steps to `sim02` unless `--remote sim03` is also passed). Do not nest `simq` calls or spawn background processes that inherit lock fds 8/9.
  - Each lane rebases on `main` and lands squashed via `~/.cache/ezsdr-fixes/tools/land.sh` (which verifies `mech:` labels and `failure-mechanisms.md`). Only the orchestrator lands; no sub-orchestrators. Remove obsolete worktree Docker volumes (`docker volume rm ezsdr-v4-cargo-target-<hash>`) when deleting a worktree.

## 5. Quality Standards (Hardware, Maintainability, Counterexamples)

- **Hardware tests & bench values:** every `#[ignore]` hardware test whose expectations come from a rule needs a FakeDevice rehearsal in the default suite covering both sides of the boundary. Bench-derived values must record exact conditions (rates, shapes, trials/cell, boards); extrapolating requires a reviewed sweep plan (>= 10 trials/cell near boundaries) checked against raw records, never summaries.
- **Maintainability checks (steps 5–7; enforce only debt introduced or worsened by the step):**
  1. **Duplication:** search for an existing helper/decision before adding a copy; name copies and co-change risk.
  2. **State:** keep lifecycle facts with their owning state and transitions, not scattered flags/caches.
  3. **Tests:** test pure decisions at that level; reserve rig/concurrency tests for wiring and ordering; add new rig builders only with a stated reason.
  4. **Leftovers:** remove obsolete code, params, tests, and mutation rows (including outside edited hunks).
  5. **Mutation rows:** minimal uniquely matching anchors; no production scaffolding solely as anchors.
- **Counterexamples:** a major finding states a minimal operation sequence and its observable wrong outcome (pseudocode for read-only reviewers; turned into a failing-first test by the implementer where practical, except unsafe FFI, RF hazards, and deadlocks).

## 6. Durable Records

- **Step records (`plan/phaseN/reviews/<step>-*`):** commit `brief`, the final `test-plan` if any, `dispositions` (the disposition of every finding — adopted, fixed, or rejected with its reason — plus finding counts by source, severity, and mechanism matched against `failure-mechanisms.md`), and `gate.json`. Strip credentials/private infra details. Raw logs and transcripts stay outside git in `~/.cache/ezsdr-fixes/`.
- **Bench records (`bench/<YYYY-MM-DD>-<topic>/`):** `conditions.json`, machine-generated `results/`, `README.md`, and `raw.txt` (release tag + sha256 of `.tar.xz` uploaded to private repo `k3komatsu/Ez-SDRv4-bench-raw`). Link from `plan/phaseN/bench-results.md`.
- **Orchestrator in-flight edits:** while an implementer runs, the orchestrator may edit process/plan/record files (`AGENTS.md`, `handoff.md`, `plan/maintenance/*`, review records) outside the files assigned to the implementer.
