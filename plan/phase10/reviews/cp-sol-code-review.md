## Verdict **FAIL**

Reviewed Phase 10 C′, `75131d34..8b16d64f`. Two runtime findings and one test race need fixes.

## Majors

1. **A dropped refusal can take precedence over an earlier queued stop.** The ordinary drain releases the ring lock after taking the bodies, then reads the drop tallies and escalation flags separately. A concurrent emission can therefore contribute an escalation to a drain that never took its batch. C′ exposes this existing collector race through the new refusal policy. `crates/ezsdr-kernel/src/event.rs:836` · `crates/ezsdr-kernel/src/event.rs:871` · `crates/ezsdr-kernel/src/coordinator/stepping.rs:297`

   ```text
   HardwareInLoop policy: DEADLINE_MISS → stop, ACTION_REFUSED → abort
   Control: take the empty ring and pause before processing the drain
   Data: queue one deadline miss, then emit 4096 ordinary admission refusals
   Control: resume the drain and settle the Run
   ```

   The last refusal drops and sets the abort flag. The Manifest names `COMPONENT_ACTION_REFUSED` as the primary cause. The earlier deadline miss reaches a later drain and can only appear in `termination.also`. Capture the drop deltas and escalation with the ring batch so its queued bodies react first. The plan tests per-row omission and a single stopping refusal separately. native lib.rs:296 (`crates/ezsdr-exec-native/src/lib.rs:296`) · RS-36 (`design/04-run-and-session.md:236`) · KC-31 (`design/06-kernel-coordinator.md:389`)

2. **The default child profile can violate its parent’s runtime-check contract.** Registration permits a runtime check to read `ezsdr.arm_order`. RS-25a requires the child to preserve every section such a check reads, while `for_child_run` removes Island edges from that section. `crates/ezsdr-kernel/src/binding.rs:151` · `crates/ezsdr-kernel/src/binding.rs:405` · RS-25a (`design/04-run-and-session.md:202`)

   ```text
   Register an always-allow Runtime check on ezsdr.arm_order
   Connect a valid Simulation Session with arm_order = [a → island_0]
   Run a graph-free child using parent_profile.for_child_run()
   ```

   Projection changes the section to `[]`. `run_child` logs `Rejected` with `ezsdr.run_child` and produces no child Manifest. Resolve the conflicting rules before Stage F adopts the helper, and cover the combination in the child test. `crates/ezsdr-kernel/src/coordinator/pipeline.rs:1162` · `crates/ezsdr-kernel/src/coordinator/pipeline.rs:1228`

3. **The paced Session policy test can fail on correct behavior.** `missing_session` requires `Running` after connect, and the `stop` case then waits for three data passes. The fixture emits on its first step. `crates/ezsdr-kernel/tests/executor_data_thread.rs:434` · `crates/ezsdr-kernel/tests/executor_data_thread.rs:469` · `crates/ezsdr-kernel/tests/support/run_doubles.rs:1632`

   ```text
   Connect with DEADLINE_MISS → stop
   Let the data thread emit and drain its first miss before connect settles
   Resume connect
   ```

   Connect correctly returns a `CleanedUp` Run with the policy cause, and the test panics at the `Running` assertion. Gate the first emission until connect returns, then wait for the policy outcome. `crates/ezsdr-kernel/src/coordinator/pipeline.rs:365` · coordinator/mod.rs:532 (`crates/ezsdr-kernel/src/coordinator/mod.rs:532`)

## Minors

- KC-31’s source sentence omits executor-emitted Kernel kinds such as the new component refusal. Cite NX-6 there so the coordinator spec agrees with the Manifest’s component source. The schema-visible `EventKind` description also still says six kinds. KC-31 (`design/06-kernel-coordinator.md:389`) · `crates/ezsdr-kernel/src/event.rs:37`
- PCP48 introduces a `String` allocation and changes saturation to wrapping. Its one-violation fixture isolates the allocation in practice. Preserve saturation in that row and leave the count change to PCP51. `plan/maintenance/tools/mutations.json:40702` · `plan/maintenance/tools/mutations.json:40722`

## Notes

- The legacy Spec hash goldens and deduplicated-ID reservation cover the identity cases I traced. The final Manifest cut takes the ring and control locks together, so its body and tally snapshot avoids the split in finding 1. All three new schema files are registered with the freeze test. `crates/ezsdr-kernel/tests/coordinator.rs:7436` · `crates/ezsdr-kernel/tests/coordinator.rs:7759` · `crates/ezsdr-kernel/src/event.rs:919` · `crates/ezsdr-kernel/src/schema.rs:78` · `crates/ezsdr-kernel/src/schema.rs:111`
- `git diff --check` and `rules.py` passed with the recorded test renames. Rust tests, schema regeneration, and mutation execution were outside this read-only review. The worktree remained clean.