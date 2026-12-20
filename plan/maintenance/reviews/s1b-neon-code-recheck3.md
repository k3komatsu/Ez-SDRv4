# S1b Round-3 Fix Re-check (plan 36)

Model: Gemini Neon (high effort) — read-only review of `round3-delta.txt` against `recheck2-opus.md` (m1–m4) and `recheck2-neon.md` (Minor 1).

## Checks
- **`crates/ezsdr-sim/src/channel.rs:494-496` (`checked_minus_ticks`):** `let at = reduced(at);` reduces `at` before `ticks * at.den`; exact for all `den > 0` (including `num = 0`, `i128::MIN`), keeps the result in lowest terms, and closes Neon Minor 1 / Opus m1.
- **`crates/ezsdr-sim/tests/sim_channel.rs:1072` (`ch_04_p`):** Narrowing `expected = "less a delay"` uniquely pins `channel.rs:439` (neither `:449` nor `:453` contains it); closes Opus m4.
- **`crates/ezsdr-sim/tests/sim_channel.rs:1079-1088` (`ch_04_q`) & `plan/maintenance/tools/mutations.json` (`S1B-45`):** With `reduced(at)`, `2^126/2^126` reduces to `1/1` and matches `twin == (1.0, 0.0) != (0.0, 0.0)`. Without it (`S1B-45`), `1000 * 2^126 ≈ 2^136` overflows `i128`: **debug builds** panic at `channel.rs:439` (`CH-4: ... less a delay ...`), and **release builds** skip the path (`continue`), giving `huge == (0.0, 0.0)` which fails `assert_eq!(huge, twin)`. `S1B-45` is valid JSON, unique ID, exact single-match anchor in `channel.rs`, and `filter: "ch_04_q"` uniquely matches `ch_04_q`.
- **`design/11-simulation-channel.md:74,87` (CH-4, CH-8):** CH-4 cites `ch_04_q_an_unreduced_instant_less_a_delay_is_heard_like_its_reduced_twin` (all 18 cited `ch_04*` tests verified present) and notes the arrival-instant assertion as untested (unreachable under CH-8's bounds; closes Opus m3). CH-8 adds "a `field` call's `at` is a point of the receive grid" and changes terms to "its periods' denominators are at most 10^9" (closes Opus m1–m2).
- **Delta integrity:** SHA-1 blob hashes of all four touched files match `round3-delta.txt` (`17d9304b`, `b4421298`, `9a2ccd63`, `49aa0854`); nothing else changed.

## Findings
None.

Skipped: read-only review — no builds, tests, `rules.py` (no `.git` in `/tmp` copy), or `remote_mutate.py` executed. Risk: confirm `S1B-45` and `gate.py --mutation all` pass in the gate run.

**PASS**
