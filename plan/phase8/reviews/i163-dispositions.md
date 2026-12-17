# #163 — dispositions (orchestrator, 2026-12-17)

`mech:unseeded-random-test-oracle` (1st, new). Not risky (test only). Found in the #162 gate: `index_depth_is_logarithmic`'s unseeded case bounded worst query reads at 6·log2 n on priorities from the process's random state and failed in about 3.5% of runs (7 of 200 measured), with no seed printed.

Fix: a `#[cfg(test)]` `Index::seed()` (asserting an empty tree); the unseeded case prints its drawn seed and a replay hint and keeps only the depth bound; the query-read bound and the growth check run on the fixed seed 1. 0 failures in 300 runs; unseeded max depth over 1 800 seeds 27/32/42 against 60/66/90; seed 1 reads 52/60/78 against 60/66/90; row I146-26 (constant priority) still killed at n = 512.

| Round | Reviewer | Finding | Disposition |
|---|---|---|---|
| code | Neon (PASS) | minor: `seed()` does not assert an empty tree like `reseed()` | Added by the orchestrator |

Implementer: DeepSeek V4.1 Flash from the issue's proposed fix.
