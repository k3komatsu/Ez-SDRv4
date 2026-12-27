# Dispositions: a capture states its samples' contract, an input its channel count (pre-freeze A6 and D1, 2026-12-27)

Reviews by Opus (PASS, 7 minor) and Neon (FAIL, 5 major) of `92c20d8b`, each without the other's result.

| Finding | From | Disposition |
|---|---|---|
| A mutation row named a renamed test (`N74S4-RUN-OFFSET`) | Opus m1, Neon 2 | fixed |
| `run` says nothing when the radio refuses a scheduled burst; the Run ends `completed` | Opus m2, Neon 5 | stated in EA-16 and the two docstrings; what Python must say is the owner's question, row D3 of [prefreeze-findings.md](prefreeze-findings.md) |
| A component that transmits a declared input loses its `channels` | Opus m3 | not fixed: row D18 |
| KL-27's workaround could send an sc16 capture as cf32, and named `waveform(bytes)`, which refuses | Opus m4 | fixed |
| `Manifest.inputs` stated the first reference's count for bytes used with two | Opus m5, Neon 1 | fixed: it states none (KC-9, RS-44a), with a test and `CTR-12` |
| KC-9 omitted the refusal of `channels: 0`; HD-10's Test line and seam paragraph | Opus m7, Neon 4 | fixed |
| A Module's `channels: 0` is admitted and refused only by the radio | Neon 4 | not changed: the radio refuses it with a reason |
| `q53_capture_churn.py` called a removed method | Opus m6 | fixed |
| `samples()`, `waveform()`, `_width()` and `output()`'s refusals had no mutation row; no value check of `samples(sc16=None)` | Opus m7, Neon 7 | fixed: `CTR-11`, `CTR-13` to `CTR-15`, one assert |
| `N74S4-SNAPSHOT-FEEDS` survived: the test no longer told 4 bytes a sample from 8 | Neon 3 | fixed: one chunk of capture memory |
| The session_spec snapshot test asserted a private helper | Neon 6 | fixed: it asserts `output()` |
| A partial capture of an unknown contract raised `CaptureGap` pointing at a `pieces` that refuses it | Neon 8 | fixed: `Error` first (EA-17c), `CTR-16` to `CTR-18` |
| Rust capture helpers read any artifact as cf32 | Neon 9 | fixed: each asserts the contract |
| Test lines, one rule number in a doc comment, `contract` missing from the refused members' test | Neon 10 | fixed |

## Blind prediction

A reader predicted six programs before seeing the results.

| Program | Result |
|---|---|
| P1 one signal repeated on a two-channel stream | as predicted |
| P2 a scheduled one-channel waveform on a two-channel stream | wrong: a refusal was expected; the Run ends `completed` with only an event. Goes to D3 |
| P3 `pieces` of a capture a raw request wrote | as predicted |
| P4 `samples(sc16=False)` after `pieces` | right only after reading the docstrings |
| P5 another Session's artifact | as predicted |
| P6 two signals on a one-channel stream | as predicted |

From the reader's remarks, the docstrings of `Tx.repeat` (a 2-D array is `(channels, n)`; one signal is not copied), `Session.pieces` and `read` (a `mem:` capture is read once by either; `keep=True` gives a file) and `samples` (`sc16` says how the input is read) were changed.

## The input's `contract` (owner 2026-12-27)

Review by Neon (FAIL, no fault in the code):

| Finding | Disposition |
|---|---|
| RM-13's closing paragraph still said that bytes of another contract are never refused (major) | fixed |
| `beacon.rs` stamped cf32 on bytes it gets by hash only | fixed: it states none, as `responder.rs` (D18) |
| No test that an absent `contract` of an input is not written | fixed in `rs_44_an_artifact_and_an_input_state_their_contract_and_channels_only_when_they_have_one` |
| No test that the dispatched Action drops a declared contract | fixed in `test_ea_16_bytes_sent_with_an_action_state_no_channel_count` |
| KL-57 left `contract` out of the members to copy | fixed |
