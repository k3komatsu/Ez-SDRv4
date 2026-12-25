# Per-document versions and the freeze guard: review dispositions (Neon, 2026-12-25)

Audit 24 item 5 (lean, owner 2026-10-09). Steps: SB-47 per type, OV-12's guard, and Rust 1.85.

| Finding | Severity | Disposition |
|---|---|---|
| After the freeze an unreadable committed schema was overwritten | major | fixed: only a missing file counts as absent |
| After the freeze an update passed over a renamed or dropped document | major | fixed: the scan for ungenerated files runs then too (SVF-8) |
| A file deleted by hand is written again as a new document | major (part) | not guarded; OV-12 says so, and the diff shows it. A check against the base commit is not worth its code |
| The changelog's header promised a migration and cited SB-48 | minor | fixed |
| No mutation row for the Manifest's version | minor | SVF-7; the tests assert the supported set |
| The gate's local route ran no Rust 1.85 check | major | fixed, with a self-test on both routes |

The clean-environment run found that the shipped code had not built on the stated Rust 1.85 since 2026-11-04 (let chains). The code was rewritten rather than
the requirement raised: some Linux distributions ship 1.85. `cargo +1.85.0 check` covers what ships, not the tests, which use newer std items.
