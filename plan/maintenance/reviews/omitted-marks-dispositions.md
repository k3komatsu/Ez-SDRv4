# Dispositions: an omitted event still marks its artifact (A32)

Design reviews of 2026-12-27 and 28 are in [41-omitted-marks.md](../41-omitted-marks.md) §8. Code reviews of 2026-12-28: Opus PASS with five minor findings, Neon FAIL with three major and four minor ones. Neither found a wrong count or a lost mark; Opus drove the module with 60 000 random histories. No hardware run.

| Finding | Disposition |
|---|---|
| Neon 1 (major): row `N128-27` filters the renamed test | taken |
| Neon 2 (major), Opus 3: cost at the end with many artifacts and full buckets | taken: an artifact without a span is judged once per kind, the buckets with no convertible end are one entry, delivered marks are converted once. Left: many artifacts whose spans each hold most of 65 536 buckets, which no Sink makes |
| Neon 3 (major), Opus 2: the test above the cap did not bound the named instant | taken: exact equality without a wide bucket; an end inside is named first; with a delivered mark too; row OM-23 |
| Neon 4: two tests short of their claim | taken: the rebuild across 0 happens; the cut test claims only what it checks and names the test of the resumed step 6 |
| Neon 5: `ezsdr.unforeseen` took one of the 64 places | taken |
| Neon 6: a clock registered between two conversions of one instant | taken: one conversion |
| Neon 7, Opus 1, 4, 5: texts, the record sketch, the replacement of G09 | taken |
