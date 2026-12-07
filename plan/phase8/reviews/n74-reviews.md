# #74 — reviews: findings by source, severity and mechanism

The step (host `sc16`: S1 quantizer, S3 sc16 inside the UHD Module, S5 the Mock's sc16 wire, S2 two views per receive stream, S4 the Python client and the default recorder) ran 2026-12-04 to 2026-12-07 on `work/n74`. Design: [n74-design.md](n74-design.md) (the owner's D1–D9, Fable 5.2's review). Briefs: [n74-brief.md](n74-brief.md). Test plans: [n74-test-plan.md](n74-test-plan.md). Every finding's disposition: [n74-dispositions.md](n74-dispositions.md). Bench: `bench/2026-12-07-n74-8b` (T1, B6, R, S2; D8's rerun with link drops accepted at 200 MS/s, owner 2026-12-07). Reviewers: Sol 6.2 high (test plans and step code), Opus high and GPT-6.1 Terra high (sub-steps and re-checks; Terra alone on sub-steps that change no behaviour).

Counts per review round, as the dispositions number them (a finding two reviewers both raised is counted once, under the first). "Adopted" includes adopted in narrowed form; findings rejected with a reason are in the last column.

| Round | Reviewer | Major | Minor / note | Rejected or not changed |
|---|---|---|---|---|
| S1 sub-step | Terra | 1 | 0 | 0 |
| S2 test plan | Sol | 8 | 2 | 0 |
| S2 plan re-check | Opus | 2 | 6 | 0 |
| S2a sub-step | Opus, Terra | 1 | 8 | 1 (event-once row) |
| S2b sub-step | Terra, Opus | 3 | 6 | 1 (notes as debt) |
| S2c sub-step | Terra | 3 | 3 | 0 |
| S2 code | Sol | 0 | 5 | 1 (Abort before a queued start) |
| S3 test plan | Sol | 4 | 5 | 0 |
| S3 plan re-check | Opus, Terra | 0 | 6 | 0 |
| S3a sub-step | Terra | 1 | 1 | 0 |
| S3b sub-step | Opus, Terra (+ the orchestrator's clippy run) | 3 | 6 | 1 (inline Q in control.rs) |
| S3c sub-step | Terra | 5 | 1 | 1 (M5: the bench cherry-pick builds) |
| S3 code | Sol | 4 | 3 | 0 |
| S3 fix re-check | Terra, Opus | 1 | 4 | 0 |
| S4 sub-step | Opus, Terra | 4 | 9 | 0 |
| S4 re-check | Terra, Opus | 1 | 7 | 0 |
| S4 code | Sol | 1 | 4 | 0 |
| S4 fix re-check | Opus | 0 | 2 | 1 (RC-n1: an output with no feed writes no samples) |
| S5 test plan | Sol | 5 | 4 | 0 |
| S5a sub-step | Terra | 1 | 2 | 0 |
| S5b sub-step | Opus, Terra | 1 | 5 | 0 |
| S5c sub-step | Terra | 0 | 2 | 0 |
| S5 code | Sol | 1 | 3 | 0 |
| S5 fix re-check | Terra, Opus | 1 | 4 | 1 (CODE_SLACK boundary fixture) |
| **Total** | | **51** | **100** | **8** |

## Mechanisms (matched against `plan/maintenance/failure-mechanisms.md`)

Most majors were missing or weak tests (an oracle too loose, a vacuous loop, a fixture off the grid, a mutant its filter could not see) or a stale copy of a rule in a spec; by AGENTS §6 those count toward no mechanism. Three findings name one:

- **`mech:string-composed-identity`** — S4 Terra M2 (with Terra M3 and Opus m4, one cause): the Python reader took a capture's width from the output name inside the artifact's id or uri, so `rec` and `x_rec` (or `capture_<n>`) collide. Answered in the step by the design decision recorded at the head of S4's dispositions: a reader takes the width only from the artifact's owner (the Manifest's membership, or the recorder kept with the request), never from a name.
- **`mech:correlation-by-partial-key`** — S4 Sol 1 and the re-check's RC-m1: a capture's ownership matched by `(id, uri)` without its hash, then without its continuity, so a second Session's artifact with the same name was read with the wrong continuity and consumed. Answered in the step: ownership compares the whole recorded identity (id, uri, hash and continuity) before any read.

No issue was filed for these (found and fixed in review). #74 is a feature: `mech: none`. #139 (fixed on the same branch, `plan/phase8b/reviews/n139-*`) is `mech: none` too.
