# A burst the end of the Run cancels: dispositions (2026-12-29)

Subject: RM-16, UR-26, EA-16c. Both radios refuse by name (`radio.COMMAND_REJECTED`, `RM-16: the Run ended before the burst began`) a booked burst that `Provider::stop` cancels before it began. An earlier try, in which Python guessed it from the instants, is in [spec-reading-dispositions](spec-reading-dispositions.md).

Reviewers of the first form: Opus (FAIL, 3 majors), Neon (FAIL, 4 majors).

| Finding | Disposition |
|---|---|
| a loss between the check and the event gives a refusal after `uncertain` (both; Opus by a probe), and a Replay restart that finds the loss does the same | fixed: decided in one section of the `streams` lock with `take_refusal`, on the Replay path before the restarts; `ur_26_a_start_and_a_loss_in_every_order`, row UEB-5 |
| two tests of `fake.rs` expect no refusal (both) | fixed: they expect it by its reason |
| spec 18 and MR-25 state the old behaviour (both) | fixed |
| the reaction to the refusal can make the clean-up of an ordinary end an abort; a partial capture can be marked (Neon, major) | kept: tried on the Mock with each reaction, the reason of the end does not change, and the reaction is the one the Spec gives. Said in RM-16 |
| Python warns of it besides a failure, and of a component's burst nobody asked for (Neon, major; Opus, minor) | fixed: told only of the caller's own burst in a Run that did not fail; rows UEB-6, UEB-7 |
| a stop that a policy asked for still raises for the bursts behind it (Neon) | kept: as a capture there does; the exception carries the result |
| the same reason is repeated for each burst (Opus) | fixed: once, with the count |
| a first send stalled for 1 s as the end waits leaves only a row (Opus) | kept, said in RM-16 |
| an owner thread left behind after 1 s tells nothing (Opus, inferred) | kept: the `rejected` section names the thread |
| after a loss the texts of the two radios' rows differ (Neon) | kept: the loss is told the same on both |
| a changed history row (Opus) | restored |

Re-check of the fixes (Neon): PASS; two minors taken (a test of the loss that a restart finds, row UEB-8; one test citation of RM-16).

Not checked: hardware.
