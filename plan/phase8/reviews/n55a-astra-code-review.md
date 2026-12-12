# Verdict — FAIL

I found four major issues in `c2c8a197..c65459f5`. The shared budget and ordinary first-N behavior look sound. The blockers concern exact accounting, Manifest completeness, and the Python warning boundary.

## Major findings

### M1. UHD can lose a settled switch between the transmit thread and Manifest assembly

`crates/ezsdr-radio-uhd/src/provider/tx.rs:444–457`  
`crates/ezsdr-radio-uhd/src/provider/core.rs:1294–1316`  
`crates/ezsdr-radio-uhd/src/provider/mod.rs:542–570,584–591`

`take_settled()` removes outcomes under the streams lock. The owner releases that lock before transferring the outcomes into `rec`. UR-16 permits cleanup to proceed with a detached owner.

**Minimal sequence**

1. Start a repeat and accept a switch.
2. Device time reaches its boundary. The owner applies the switch and takes its settlement.
3. Suspend the owner after line 456, before `record_settled`.
4. Stop the Run. The transmit join expires and cleanup writes the Manifest.

**Wrong outcome:** The kept switch remains `pending`, with no corresponding applied count. An omitted switch loses its outcome entirely. The final drain cannot recover the settlement because the detached thread owns it.

Make the transfer atomic with respect to final settlement and snapshot assembly. Add a deterministic test that suspends the owner at this handoff.

### M2. A positive short first send escapes `stats.tx_bursts`

`crates/ezsdr-radio-uhd/src/provider/tx.rs:748–762,815–821,1196–1198`  
`crates/ezsdr-radio-uhd/src/provider/tx.rs:4690–4718`  
`design/18-uhd-radio.md:578,585`

The short-send branch returns through `abandon` before the burst counter and tracker receive the first block.

**Minimal sequence:** Send a 1,000-sample finite burst with `FakeFault::ShortSend(0)`, as in `ur_22_a_first_send_cut_short_keeps_the_reports_paired`.

**Wrong outcome:** The existing test establishes that 499 payload samples were transmitted. The burst contributes zero to `tx_bursts`, zero to `tx_samples`, and no burst record or omission.

This behavior predates the step, but the new UR-30 guarantee that `tx_bursts` counts every burst and KL-46's exact-counter workaround make it a contract issue here. Pin the known positive partial result separately from an exception whose accepted length is unknown.

### M3. UHD omits `record_bound` on failed preparation

`crates/ezsdr-radio-uhd/src/provider/mod.rs:387–390,712–724,954–968`  
`crates/ezsdr-radio-uhd/src/provider/core.rs:1332–1357`  
`crates/ezsdr-kernel/src/coordinator/ending.rs:55–64`  
`design/07-radio-model.md:416`

The constructor installs only `device` and `envelope`. The bounded records become reachable through `self.prepared` only after both directions configure successfully.

**Minimal sequence:** Set N = 1, configure two receive channels on the same stream, then fail a subsequent configuration or read-back during `prepare`.

**Wrong outcome:** The repeated stream-rate key can already have an omission. The local `Core` is discarded, cleanup returns immediately, and the Manifest contains neither those applied rows nor their omission count. Even a validation failure before `prepare` lacks the supposedly always-present `record_bound`.

Initialize the effective bound at construction and preserve the records accumulated before a preparation refusal. Extend the existing failed-Run tests in `tests/fake.rs:628–645`.

### M4. Python interprets unrelated Module sections as radio records

`python/ezsdr/session.py:65–70,1460,1614–1618`  
`design/04-run-and-session.md:307,314`

The suffix check accepts every namespace ending in `.record_bound`. RS-39 permits other Modules to supply opaque content under their own namespaces.

**Minimal sequence:** Finish a Session whose Manifest contains an unrelated section named `org.example.record_bound` with content `[1]`.

**Wrong outcome:** `Session.close()` raises `AttributeError` because the warning reader calls `.get()` on the list. With compatible-looking content, the client instead issues a false radio warning.

I reproduced both outcomes using the new Python test fixtures. Restrict interpretation to the two radio section names and test unrelated opaque content.

## Minor findings

| Finding | Evidence |
|---|---|
| **m1. Mock Stop counters are missing from the A3 implementation.** An applied transmit Stop passes through the Mock without incrementing `tx_stops_applied`. The brief explicitly requests the same Stop counters as A2. The amended Mock spec and KL-46 silently narrow that requirement. Reconcile the implementation and accepted contract with the brief. | `brief-A3.md:8`, `crates/ezsdr-mock-radio/src/lib.rs:1895–1918`, `design/09-mock-radio.md:192`, `KNOWN_LIMITATIONS.md:243` |
| **m2. Exception unwinding still emits the warning under ordinary warning filters.** `__exit__` suppresses a raised `RecordBoundWarning`, but an ordinary warning has already been emitted. I reproduced a propagated `ValueError` accompanied by one warning. EA-16 says the warning is dropped. | `python/ezsdr/session.py:1460–1472`, `design/16-easy-api.md:175`, `python/tests/test_record_bound.py:133–139` |
| **m3. Omitted switches incur a full retained-row scan on every settlement.** Once N is exhausted, `write_settled` searches every retained JSON row unsuccessfully. UHD now performs this on the transmit path while holding the shared records lock. At N = 100,000 this introduces potentially substantial work per subsequent switch. Track retained switch locations or skip lookup for known omitted outcomes. | `crates/ezsdr-radio/src/staging.rs:1710–1717`, `crates/ezsdr-radio-uhd/src/provider/core.rs:1307–1316`, `crates/ezsdr-mock-radio/src/lib.rs:2351–2352` |
| **m4. Several tests establish totals without establishing which rows survived.** The Mock two-stream test checks aggregate length and omission counts. Its UHD counterpart checks domains. Neither checks that the retained stream-0 targets are specifically the first two. The Replay test checks section lengths and omissions without checking `tx_bursts == 3`. | `crates/ezsdr-mock-radio/tests/mock_radio.rs:5223–5235`, `crates/ezsdr-radio-uhd/tests/fake.rs:8803–8828`, `crates/ezsdr-radio-uhd/src/provider/replay/owner_tests.rs:3744–3765` |
| **m5. The revised-switch test does not observe the intermediate applied state.** It checks cancellation and counters after loss, without asserting the earlier applied row and count immediately after Stop. The omitted-row switch test covers two ordinary applications separately. Add an N = 1 sequence where the omitted second switch is applied and subsequently cancelled by loss. | `crates/ezsdr-mock-radio/tests/mock_channel/replay.rs:1240–1263`, `crates/ezsdr-mock-radio/tests/mock_radio.rs:5238–5260` |

## Notes

- **Remaining per-Run growth.** UHD's `PendingReport.joined` appends a target for every Kernel burst continuing one device burst. A long uninterrupted chain of switches can retain those targets until correlation retirement. This is existing UR-28 operational state outside the Manifest lists, but it deserves separate tracking under note 55 §12. See `crates/ezsdr-radio-uhd/src/provider/tx.rs:105–106,387–392,415–428,812–813`. Simply truncating it would violate the late-report correlation rule.
- **Mutation maintenance.** N55A-47 and N55A-53 both effectively disable child warnings. N55A-53 does not implement its stated parent/child-sharing failure. Retarget it to exercise cross-Run warning ownership. See `plan/maintenance/tools/mutations.json:52972–52978,53020–53026`.

## Checks completed

- The supplied diff matches `git diff c2c8a197 c65459f5` byte for byte.
- All 50 `N55A-*` anchors matched exactly once through `anchor.find`.
- `rules.py --base c2c8a197 --renames …/renames-A2.txt` passed with zero problems.
- All 12 tests in `python/tests/test_record_bound.py` passed. The additional Python probes reproduced M4 and m2.
- I checked the parity guards, generated-waveform fixture, throughput selectors, C7 evidence readers, and Replay bench helpers. I found no additional demonstrated bench verdict regression in those paths.
- `git diff --check` passed. The checkout remains clean.

This was a read-only review. I did not run Rust builds, remote mutations, or hardware tests, and did not read other reviews.