## Verdict: FAIL

Independent, read-only review of `work/p10` at `2c238a88` against `fc0a9157`. Three major findings affect Simulation reproducibility, memory retention across child Runs, and the keeper’s no-overwrite guarantee.

### Majors

1. **The same Simulation Run can keep different files after the same `Abort`, with every write inside its deadline.** RS-44d gives an offer priority when the bytes fit, even after an end request. If the bytes still need room, that same end request releases the submission without offering them. RS-42 and OQ1′ promise reproducibility unless the keeper exceeds a deadline. The existing end-request test uses a second waveform that fits in both schedules. [RS-42 and RS-44d](../../../design/04-run-and-session.md#L320) · [Offer and release decision](../../../crates/ezsdr-kernel/src/coordinator/keep.rs#L171) · [Existing test](../../../crates/ezsdr-kernel/tests/generated_keep.rs#L1047) · OQ1′

   ```text
   unwritten limit = 3 units
   one Reactor turn pushes [generated A(2), Abort, generated B(2)]

   A is acknowledged before B's hand-over:
       admitted=2, kept=[A, B], not_kept=0
   A is acknowledged after B returns, within step 5's deadline:
       admitted=2, kept=[A], not_kept=1, plus an unwritten count of 1
   ```

   Reconcile the end-release rule with the reproducibility promise and test both acknowledgement orders with this same turn.

2. **A wedged child’s keeper can retain an unbounded backlog across a Session.** Each child gets a fresh 256 MiB allowance, but every child sends to the same unbounded channel. Step 5 can time out and seal the child’s record without releasing any queued waveform bytes. The next child can then add another allowance to the same queue. The existing wedge test finishes the Session immediately after the first child. [Unbounded channel](../../../crates/ezsdr-server/src/keeper.rs#L100) · [Shared keeper for children](../../../crates/ezsdr-server/src/lib.rs#L433) · [Keep record seal](../../../crates/ezsdr-kernel/src/coordinator/keep.rs#L236) · [Existing wedge test](../../../crates/ezsdr-acceptance/tests/generated_keeper.rs#L386)

   ```text
   connect a Simulation Session
   park the keeper indefinitely in child 1's first write
   repeat N times:
       run a child that offers 256 MiB of fresh waveform bytes
       receive its Manifest after step 5 times out
   the shared keeper still retains about N × 256 MiB
   ```

   Bound the shared writer’s retained bytes across child Runs. Add a regression that submits another child while the first write is still parked.

3. **The rename can overwrite a foreign file created after the reservation.** `create_new` checks ownership at reservation time. The keeper closes that handle and later renames over the pathname regardless of what occupies it then. The existing collision test creates the foreign file before reservation, so it misses this window. [EA-8a](../../../design/16-easy-api.md#L58) · [Reservation and rename](../../../crates/ezsdr-server/src/keeper.rs#L161) · [Existing collision test](../../../crates/ezsdr-acceptance/tests/generated_keeper.rs#L320)

   ```text
   pause the keeper after it writes .part and before it renames
   replace the empty generated-0.cf32 reservation with a foreign file
   resume the keeper
   the foreign bytes are lost and the Manifest reports a successful keep
   ```

   Enforce no-replace at publication and test the collision through the existing between-write-and-rename hook.

### Minors

- **A successful keep can return an unreadable URI on Unix.** A Rust embedding can supply a non-UTF-8 `runs_dir`. `path.display()` replaces invalid bytes in the URI, and `read` opens that altered spelling. The file exists, but EA-13 returns `io`. Validate that the canonical path can be represented before starting the Run, or preserve it losslessly in the URI. [Server configuration](../../../crates/ezsdr-server/src/lib.rs#L70) · [URI construction](../../../crates/ezsdr-server/src/keeper.rs#L145) · [Read path](../../../crates/ezsdr-server/src/lib.rs#L389)
- **KL-57 understates when a burst is refused and overstates when disconnect releases a wait.** A 256 MiB burst can be refused with 896 MiB already queued. The sum is what exceeds the limit. During the initial stepping round, the server has yet to install the Run’s disconnect signal, so the 5 s bound can still govern that wait. Correct both in the landing text. KL-57 draft · [Admission check](../../../crates/ezsdr-kernel/src/coordinator/admission.rs#L174) · [Initial stepping round](../../../crates/ezsdr-kernel/src/coordinator/pipeline.rs#L400) · [Server watch registration](../../../crates/ezsdr-server/src/lib.rs#L811)
- **Test-plan sequence 13’s two-channel end-to-end comparison is missing.** The Provider-level fixtures check two channels. The end-to-end Mock and FakeDevice generator tests both use one, where `size_bytes / 8` and samples per channel are identical. Keep the two-channel case at the Run boundary as planned, or record the coverage substitution. Test plan · [Mock Run fixture](../../../crates/ezsdr-acceptance/tests/observe/mod.rs#L472) · [FakeDevice Run fixture](../../../crates/ezsdr-acceptance/tests/uhd_component_actions.rs#L288)

### Verification and limits

The saved diff matches Git. `git diff --check` passed, and `rules.py --base fc0a9157` reported zero problems, including mutation anchor matching. I traced queue admission, receipt and freeze, hash memoization, Provider provenance, keeper accounting, and the Manifest cut. I left the tree unchanged. The counterexamples are from source inspection. Rust and Python suites, mutation execution, actual disk failure behavior, and RF hardware were outside this review’s execution checks.