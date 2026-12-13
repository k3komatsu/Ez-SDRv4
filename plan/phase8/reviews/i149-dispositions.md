# #149 — dispositions (orchestrator, 2026-12-13)

`mech:wall-clock-test-oracle`. Test-only, not risky: `bench1115_t3_probes_rehearse_on_the_fake` (`crates/ezsdr-radio-uhd/tests/fake.rs`) asserted that every 1 MS/s and 200 MS/s trial's capture verdict is "burst B is not in the capture", assuming the FakeDevice's idle ramp (`device.rs` `sample_at`) always hides the looped-back tone. At 1 MS/s a B whose host-timed start lands near the ramp's zero crossing is seen exactly where it was sent, so the verdict became a Pass and the test failed under load.

Fix: every trial asserts its own invariants (no error, one report, a `BurstAck` at B's end + 1, a clean capture, and B either unseen or seen at its start with its sent length); 200 MS/s must hide B in every trial (its 100 000-sample capture holds fewer than 50 000 samples under the tone, so `burst_onset`'s floor rejects it whatever the phase); the capture verdicts are asserted per rate only where no trial saw B, with their counts.

Reviews (Gemini 4 Neon high; raw in `~/.cache/ezsdr-fixes/2026-12-13-i149/`): first review FAIL — Major 1 (skipping the 1 MS/s verdicts also hid an unclean capture, a non-`BurstAck` report and a misplaced onset) and Minors 1–2 (comment said "many periods"; vacuous filters): all adopted. Re-check (Neon): PASS, no findings (it derived that `clean()` holds at both rates and that a seen B at 1 MS/s is always at its start with its length).

Runs (sim03, rdev): the test alone 20/20 and the `fake` suite under nextest 3/3 (1 198 tests), before and after the fix round.
