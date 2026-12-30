# The port trial of 2026-12-30 and its repairs

Measurement programs written for v3 were rewritten for v4 by three readers who had only the public documents, and run on the simulator. The programs are not published; this file holds what they showed about v4.

## Repaired

| Found | Repair |
|---|---|
| `next_at` refused an instant older than the receive stream's last start | it counts back over the start (EA-16) |
| a capture whose `at` lay more than 1 s ahead always timed out | the default timeout counts from `at` (EA-17) |
| a Session dropped without `close` left its server, and its radio, running | it ends when it is collected or Python exits (EA-16) |
| a second `connect` of one Python took the USRP from the first | refused before the device is opened (EA-16, KL-56; owner 2026-12-30) |
| hardware profiles, several USRPs and `next_at` were not explained | `MIGRATING_FROM_V3.md`, README |

## Not repaired here

| Found | Where |
|---|---|
| the link budget adds up all USRPs | #130, after the bench of January 2027 |
| the simulator is slow at 200 MS/s and between rates | KL-19 |
| a vector modulator in the path cannot be simulated | out of scope of the channel model |

## Reviews (`port-review.md`)

First review: FAIL, one major (an interrupted `close` was not finished by the next one) and five minors; all repaired. Second review: FAIL, two majors (the check did not know `EZSDR_PROFILE`; the guide gave a daisy chain's clock settings for a distributor) and eight minors; all repaired. A test that injects an `OSError` while a Session is collected was not added: `_close_quietly` is the one place that swallows it, and the test of `close` covers it.
