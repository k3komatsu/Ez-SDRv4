- **Vision §19 — closed.** It now measures each component step in host time and describes a counted miss. [Vision §19](../../../design/vision/04-execution-model-and-data-contracts.md)
- **`plan.rs` comment — closed.** The forward obligation to compare budgets with block periods is gone. [plan.rs](../../../crates/ezsdr-kernel/src/plan.rs)
- **MA-39 history — closed.** The rule retains the admission requirement; the withdrawal is in the Changes table. [MA-39](../../../design/05-module-api.md), [Changes](../../../design/05-module-api.md)
- **Freeze checklist — closed.** It explicitly says the five-item list is not exhaustive. [handoff.md](../../../handoff.md)
- **N4 alternative — closed.** It identifies the coordinator’s data thread and leaves support pending. [spec 14](../../../design/14-native-executor.md)
- **NX-4 parenthetical — no new issue.** Its removal leaves the refusal and its explanation intact. [spec 14](../../../design/14-native-executor.md)

**New minor:** The fix describes the hardware budget check as current and cites spec 14 as its normative source, but spec 14 excludes budgets; implementation is scheduled for stage B. This affects [Vision §19](../../../design/vision/04-execution-model-and-data-contracts.md), [plan.rs](../../../crates/ezsdr-kernel/src/plan.rs), and the [MA-39 Changes entry](../../../design/05-module-api.md). The [stage plan](../../../plan/phase10/00-overview.md) places the check in B.

**Verdict: changes required for the premature budget-check claims.** No edits, builds, or formatting were performed.