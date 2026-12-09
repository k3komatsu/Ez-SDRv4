# Stage G fix round — re-check (Opus, read-only, 2026-12-09)

Tree: `~/local_work/Ez-SDRv4-p10`, `work/p10g`, uncommitted on `7fd4bd2a`; `g-fix.diff` equals `git diff 7fd4bd2a` of the tree. Read: brief, Sol's review, dispositions, fix report, failing-first log, the diff, and the connected code (`pdu_chain.rs`, `responder.rs`, `pdu_path.rs`, `exec-native/src/lib.rs`, `exec-native/tests/budget.rs`, spec 02 SC-10/SC-34, spec 04 RS-42, spec 05 MA-20, spec 14 NX-3/NX-9). Run here: `rules.py --base 7fd4bd2a` 0 problems; `git diff --check 7fd4bd2a` clean. Not run: cargo tests, mutation rows (running on the sim hosts).

**Verdict: PASS.** The three majors are closed. Four minors and one process note below; none needs a re-review.

## My scenarios (written before reading the fix report)

1. Reactor counts PDUs instead of reading `seq`: caught only if a PDU's `seq` differs from its arrival index.
2. Reactor ignores the class byte: caught only if one `seq` appears in both classes, with class-dependent length or content.
3. Reactor swaps class and `seq`: caught only if the encoding is asymmetric and the test uses class ≠ `seq`.
4. Malformed PDUs: zero octets (is it representable?), one octet (`bytes[1]` out of bounds), three octets (silently accepted?), class 2 (a 500-sample PONG?). Each needs a targeted refusal, not a panic and not a clean Run.
5. NX-13: (a) cross-host, the same binary or source on x86-64 and AArch64; (b) same host build, a component whose output depends on a std `HashMap` iteration order (per-process `RandomState`) or a wall clock: the native Executor admits the Run, and two Runs differ; (c) is the rule still a producer obligation that NX-9 shows the native Executor meets?
6. NX-14: one instance with two Islands, one `step` serving both; a `Stop` on Island A's only component, after which the instance steps B alone; separate instances still share the one data thread (KC-46), so they isolate no slow step.

## Majors

- **M1 closed.** `v58_09_a_generating_reactor_reads_the_pdu_s_own_octets` (`crates/ezsdr-acceptance/tests/pdu_path.rs:692`) feeds `[1,7]`, `[0,7]`, `[0,200]` through `PduSource` (`SOURCE_BYTES`, cleared in `guard()`) and compares each burst's `(waveform_len, waveform_hash)` with independently written bytes (`expected_pong`, `pdu_path.rs:629`).
  - Scenario 1, a counter: it would send seq 0, 1, 2, so the hashes differ. The failing-first log shows the failure at the assertion (`pdu_path.rs:707`, `assert_eq!(got, want)`).
  - Scenario 2, an ignored class: `[1,7]` would get the 100-sample class-0 length instead of 300, so the test fails.
  - Scenario 3, a swap: class 7 gives a length of 1500, so the test fails (reasoned; there is no row, but the test covers it).
  - Rows: P10G-07 (a static counter) and P10G-06 (class forced to 0) both target this test, and each is killed by the length or hash comparison (reasoned).
  - The encoding `(256·class + seq + 1)/1024` is injective over (class, seq), so no two PDUs share a magnitude.
- **M2 closed.** The generating branch refuses any PDU that is not two octets with class 0 or 1, before it indexes `bytes[1]` (`crates/ezsdr-acceptance/src/pdu_chain.rs:279`).
  - Zero octets cannot occur: SC-10 and SC-34 (`design/02-stream-contract.md:190`, test `sc_10_a_zero_length_pdu_is_unrepresentable`), so `bytes[0]` at `:275` is safe in both modes.
  - `v58_09_a_generating_reactor_refuses_a_pdu_that_is_not_class_and_seq` (`pdu_path.rs:711`) runs `[1]`, `[2,0]` and `[0,0,0]`, and asserts `Stage::Run` and the targeted reason. A panic ("a Module panicked") fails the reason assertion, and an accepted PDU fails at "the Run did not fail".
  - P10G-08: without the length check, `[1]` panics and `[0,0,0]` stops clean. P10G-09: with the class check widened, `[2,0]` stops clean. Both are killed (reasoned).
- **M3 closed.** NX-13 (`design/14-native-executor.md:134`) now names its scope:
  - what is reproduced: the implementations by their KC-45 ids and hashes, the prepared configuration, the inputs and the `until` sequence;
  - the host scope: the same host build, with a different host build promised nothing;
  - who is responsible for the component code: the implementation's author (NX-3).

  Sol's x86-64/AArch64 counterexample falls outside the promise. RS-42 (`design/04-run-and-session.md:320`) promises nothing across hosts, so the two specs agree. The rule keeps the DA-1 form with a `*Producer obligation*` line, and `rules.py` passes.

## Minors

1. **NX-13 leaves the component exemption implicit** (`design/14-native-executor.md:134`). The first sentence obliges the Executor without condition: "produces the same Actions … or refuses at prepare". Counterexample on one host build: a native component pushes its Actions in the iteration order of a std `HashMap` (per-process `RandomState`). The native Executor admits the Simulation Run, the two Runs submit different orders, and nothing refuses. The only sentence covering this case is "the loaded component code answers for its own behaviour", but its NX-3 reference is about a label that does not match the code, not about nondeterminism. With the exemption written out, the native Executor clearly meets the rule: NX-9 shows its own ordering is deterministic, but no rule covers the components. Suggested wording: "…provided each component's output is a function of its inputs, parameters, timers and `ctx.time`. A component that breaks this breaks the reproduction, and the Executor neither detects nor refuses it." "Same host build" could also say what it means: the same binary on the same kind of host.
2. **NX-14 and KL-53 could suggest that separate instances isolate a slow step** (`design/14-native-executor.md:136`, `KNOWN_LIMITATIONS.md:96`). "An Island that is to be stepped apart from another is bound to an Executor instance of its own" is true, but KC-46 still runs every instance on the one data thread. Binding Islands to separate instances therefore does not work around KL-53. Suggestion: add "(still on the one data thread, KC-46; it does not isolate a slow step)". The rest of NX-14 matches the code: `lib.rs:330` and `:365` filter out stopped slots, and `nx_10_two_islands_each_emit_through_their_own_view` (`crates/ezsdr-exec-native/tests/budget.rs:366`) steps two Islands with one call. The citation is right.
3. **Stale leftover from the fix** (`crates/ezsdr-acceptance/src/pdu_chain.rs:54`). "The test oracles call it too" is now false: the only use in a test is the doc comment at `pdu_path.rs:629`, because the oracle was made independent.
4. **Wrong bound in the same doc comment** (`pdu_chain.rs:54`). "below 0.5 for any `seq`": class 1 with `seq` 255 gives exactly 512/1024 = 0.5. This text predates the fix round. It should say "at most 0.5".

The other minors are closed:
- the hash oracle is independent (`expected_pong`), and the main test uses it too;
- NX-14 states the scheduling unit, cites the two-Island test and is qualified by `Stop`;
- the trait comment at `module_api.rs:1305` matches NX-14;
- P10G-05 now mutates the mode decision in `prepare` (`match None::<i64>`): the Reactor then chooses the declared inputs that `carrier` still supplies, so the generated-record assertions fail (reasoned);
- the blank line in `plan/phase10/00-overview.md`'s table is gone.

## Process note

The failing-first log was produced with "validation disabled and a counter in place of seq" (fix-report.md). That counter is P10G-07's mutation, put into the checkout and run through rdev. Supporting evidence: `pdu_chain.rs` mtime 15:56:38.713 is 3 ms after `fix-failing-first.log` (15:56:38.710), which fits a restore after the run. The conclusion is INFERRED from the report's wording and the timestamps.
- The brief says "no mutants even in a copy", and the disposition asked for "reasoned or a row".
- The tree is clean now: there is no `AtomicU8` or counter in `src/`, and the diff equals `g-fix.diff`. The mutation run's copy was taken after the restore: `simq` was waiting at 15:57:33.
- M2's logged failure is against that combined mutant (the Run stopped clean), not against the original panic. Against the pre-fix code, `[1]` panics and fails the reason assertion. This is reasoned, not logged; P10G-08 covers the row.
