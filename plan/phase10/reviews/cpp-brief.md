# Phase 10 stage C″ — a Session Command/Emit aimed at a component is refused at admission (brief)

Worktree `~/local_work/Ez-SDRv4-p10`, branch `work/p10`, on top of stage C′ (local commits up to the C″ overview line). Not risky (a refusal at admission; no queue, deadline, identity or lifecycle change): no test plan, self-review waived; Opus + Terra review the diff.

## Owner decision (O7, 2026-12-05)
A client's Session `Command` or `Emit` whose target is a component (placed on an Island) is refused at admission: the client's Action gets a rejected log entry with a violation naming the rule, the Session stays `Running`, and nothing is dispatched to the Executor. This replaces NX-7's path for the Session case, where the Executor failed the step and the Session ended. NX-6's rule (a refusal does not end the Run) is the model.

## Scope
- Admission (crates/ezsdr-kernel/src/coordinator/admission.rs or wherever a Session Action's target is resolved): a `Command`/`Emit` whose target resolves to a component → refused with a violation, check id in the existing `ezsdr.*` style (pick the one that fits, e.g. `ezsdr.target`, or say why a new one is needed), text naming NX-7.
- NX-7 (design/14) text: a component cannot receive `Command` or `Emit`; a Session's is refused at admission (this rule's new sentence); a component's own Command/Emit to another component keeps the existing Executor-internal failure. RS-13/RS-17 or KC-28 if they list what admission refuses. Changes rows.
- KL: the stage C KL draft (`~/.cache/ezsdr-fixes/2026-12-05-p10c/kl-draft.md`) says Command/Emit after Stop still fail; do not edit KL here, report what the KL text must now say.
- Tests: a Session with a component; client `Command` to it → rejected entry, Session `Running`, a later valid Action (e.g. `UpdateParameter`) still applied; same for `Emit`; a Spec Run's scheduled `Command` to a component — find what happens today and keep or refuse consistently (report which, with the reason). Mutation rows (Rust token anchors), named killer tests.
- Before anything, check every caller and path that dispatches a Session `Command`/`Emit` (an "every" claim): list them in the report with path:line.

## Checks
`cargo fmt --all`; Kernel tests (`--features testing`), exec-native tests, the acceptance files touched; clippy on touched crates; `rules.py --base <C″ start commit> --renames ~/.cache/ezsdr-fixes/2026-12-05-p10cp/c2-renames.txt`. Mutation rows only in a /tmp copy (own target dir, deleted). Kill by PID only. No commit.

## Report
Files changed; the dispatch paths found; tests (name → case); rows; command results; the Spec Run decision; what the KL text must say. Then stop.
