**Major**

- [Vision §19](../../../design/vision/04-execution-model-and-data-contracts.md) still defines a budget per block from block arrival. P10-4 instead measures each component’s `step` in host time. For example, a block can wait longer than its budget before a short step: the Vision calls that a miss, while the decided check does not. The text also says the miss is handled by the Policy table, whereas P10-4 specifies counted events. Update the definition and handling to match the decision.

**Minor**

- [plan.rs](../../../crates/ezsdr-kernel/src/plan.rs) still describes the withdrawn budget/block-period comparison as a forward obligation. This is active public API documentation, not a historical record.
- [MA-39](../../../design/05-module-api.md) puts the history of the arithmetic’s withdrawal inside a DA-1 rule. Move that history to the Changes table; keep the operative runtime statement in the rule.
- [Freeze checklist](../../../handoff.md) adds that **only** the five listed refusals may be lifted without a Kernel major. The brief asks for those five to be listed, but does not authorize making the list exhaustive.
- [spec 14](../../../design/14-native-executor.md) still says its rejected alternative concerns the other classes running Executors on threads and points to a Phase 7 upgrade path. The device-paced driver uses the coordinator’s data thread, and accepting those classes is still pending.

**Notes**

- The production graph check still rejects the same stream-link cycles; I found no remaining mutation row anchored to the removed edge types. The changed refusal’s old full text has no match in `design/`, `crates/`, `python/`, or `plan/`.
- Remaining `EdgeKind` and old edge-language hits are historical plans, review records, or descriptions of this removal. “Before Phase 10” remains in the Phase 7 exit review and amendment record, and in the Phase 10 design record. “Crosses an Island” remains in a historical sweep record.
- Exact negative searches, run from the checkout root:

  ```text
  rg -n -F 'a cycle is legal only when every edge that closes it is an Event or Action edge crossing an Island boundary' design crates python plan
  rg -n -F 'RealtimeEmulation (Phase 10)' design crates python plan
  ```

- I did not edit, format, build, or run tests. The remaining brief items and scenarios did not produce a finding in this review.

**Verdict: changes required.**