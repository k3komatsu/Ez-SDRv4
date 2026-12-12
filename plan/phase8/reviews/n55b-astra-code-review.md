# Verdict — FAIL

Reviewed all four commits in `8f11373e..e3012c39` on `work/n55b`. The supplied diff matches that Git range byte for byte.

I found **two major findings**, three minor findings and two notes.

## Major

### M1. Pruning can leave multiple rescheduled generated bursts uncharged

`crates/ezsdr-radio/src/staging.rs:1486–1492, 1783–1787`  
`crates/ezsdr-radio-uhd/src/provider/tx.rs:578–596, 1352–1369`  
`design/07-radio-model.md:417–422`

RM-41 accepts an undercount of at most one pruned burst being opened. The owner can move several such bursts before opening any of them.

**Counterexample.** Use one channel at 1 MS/s, a 2 ms device lead, a 10 ms handover window and `tx_booked_bytes = 3648`. Each 100-sample generated burst costs 1,824 bytes.

1. Book timed `SendAsapAndFlag` bursts A at sample 5,000 and B at 6,000. Let the owner read both, then stall it.
2. At sample 8,000, control receives C at 30,000. Pruning removes both A and B. C is accepted.
3. The owner moves A to 10,000. B still precedes it, so the owner returns A to the held map.
4. At 8,500, the owner moves B to 10,500. A now precedes it, so B also returns to the held map.
5. Before another owner turn, control receives D at 40,000.

**Wrong outcome.** A, B and C are scheduled ahead, totalling 5,472 bytes. Even allowing RM-41's one-burst exception leaves 3,648 bytes. D should be refused. The ledger holds only C's 1,824 bytes and accepts D.

The cause is that `move_head` restores a charge only if `take_piece(old)` succeeds. UHD's `Held` carries no generated weight from which to recover it.

There is a second consequence. A refused receipt can prune an expired piece before the owner moves it, changing the next admission verdict compared with omitting that refused receipt. This contradicts RM-41's refusal semantics.

**Recommendation.** Preserve enough information in the owner-held booking to restore its generated charge on a successful dispatch move after pruning. Test this through the UHD owner, including the return-to-held path. The current pure test at `crates/ezsdr-radio/tests/booked_bytes.rs:356` explicitly expects the missing charge.

### M2. A device loss can suppress the cancellation record of an unread Replay booking

`crates/ezsdr-radio-uhd/src/provider/replay/tx.rs:314–326, 343–348, 383–399, 1203–1218`  
`crates/ezsdr-radio-uhd/src/provider/control.rs:477–483`  
`design/18-uhd-radio.md:500` and `design/07-radio-model.md:191`

**Counterexample.**

1. Control accepts a Replay repeat while its owner is idle.
2. Control receives a Stop before the owner reads the repeat. The new release path removes its waveform and configuration, preserving the booking for cancellation reporting.
3. Another thread publishes device loss before the Replay owner's next pass.
4. The owner runs `pass()` and subsequently `shutdown()`.

**Wrong outcome.** `pass()` enters `Lost` before reading the list. `enter_lost()` considers only `active`, which is empty. Shutdown repeats that path and exits. The cancelled booking never receives its required `rejected` row, and its Replay link-queue entry remains until teardown.

The early loss return predates this step, but the newly accepted UR-26 release-and-report guarantee explicitly covers this booking.

**Recommendation.** Drain outstanding cancellations without device calls on the Replay loss path. Extend `rp2b_b2_h6c` at `crates/ezsdr-radio-uhd/src/provider/replay/owner_tests.rs:4413` with loss between Stop receipt and the owner's first read.

## Minor

### m1. Configure refusal and halt precedence disagree about reporting

`crates/ezsdr-radio/src/staging.rs:1001–1012`  
`crates/ezsdr-radio-uhd/src/provider/tx.rs:660–669`  
`design/18-uhd-radio.md:497–500`

A non-loss configure refusal completing after a queued Stop removes the held booking and emits `COMMAND_REJECTED`. The Stop protects the booking record but never cancels that booking itself.

The implementation deliberately preserves this behaviour. UR-26's new wording says the booking is left to the halt. Clarify whether precedence covers only the record or also the reported outcome. The loss test at `tx/tests/b2.rs:643–644` checks the record and discards the events.

### m2. KL-59 overpromises visibility of refusal events

`KNOWN_LIMITATIONS.md:487`  
`design/04-run-and-session.md:230–232`  
`crates/ezsdr-kernel/tests/coordinator.rs:6449`

A generated burst is a Module submission. Its rejection is subject to the ordinary event-body bound even when emitted with its Action ID. After that bound, `events.delivered` can omit the refusal.

KL-59 should distinguish the event counter from the delivered body and reference KL-48 alongside KL-46.

### m3. A new mutation row exercises an unreachable generated Action

`crates/ezsdr-radio-uhd/src/provider/tx/tests/b2.rs:696–708`  
`plan/maintenance/tools/mutations.json:53960–53967`  
`crates/ezsdr-kernel/src/coordinator/admission.rs:136–139`

`N55B-114` relies on a generated burst using `RejectAtPlan`. Kernel admission explicitly refuses that combination for Module submissions.

Retarget the test and mutation to a reachable planned input burst and verify its overlap footprint is removed. The generated late-drop path already has separate coverage.

## Notes

- **Input-cache maintenance is quadratic for distinct live inputs.** `crates/ezsdr-radio-uhd/src/provider/control.rs:216–219` scans the entire weak-reference map on every cache miss. Consider amortising dead-entry collection. The lookup and decode correctly occur outside the streams lock.
- **Leftovers and duplication.** `crates/ezsdr-radio/src/records.rs:72–75` retains `Budget::limit()` after its last radio caller disappeared. The three dispatch refusal branches at `crates/ezsdr-radio-uhd/src/provider/tx.rs:1371–1405` repeat the same halt-check and record-drop operation. Consolidating that operation would reduce the risk of future precedence differences.

## Checks and limits

The shared admission calculation, channel weighting, ordinary Stop clipping, configuration copy-on-write, binding validation before device opening, Manifest section construction and Python source/namespace matching looked sound in the paths inspected.

I checked 1,866 static anchors across 1,841 mutation rows targeting changed files. Every anchor matched once in the current source. `git diff --check` passed.

This was a **read-only static review**. I did not build, execute tests, run mutation rows, measure memory or exercise hardware. The counterexamples are derived from the control flow and have not been executed. The checkout remains clean.