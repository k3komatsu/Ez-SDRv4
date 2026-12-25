# The Kernel's public surface before the freeze — decisions and dispositions

Owner, 2026-12-25: 40 items that only the Kernel and tests use leave the public surface (313 listed names become 272, with `GeneratedLimits`, which was already `testing`-only).

## Before the code: the recommendation, checked by Fable, Astra and Neon with one prompt

The first list had 39 items. All three said: right direction, wrong list.

| Point | Fable | Astra | Neon | Decision |
|---|---|---|---|---|
| `CleanupStep` (in the Manifest's schema) | keep | keep | keep | kept public |
| `plan`, `validate`, `CompileInputs` | hide all three | keep all three | hide all three | hidden: frozen, a new compile input would be a Kernel major. A dry run from outside is a later, additive entry point (`35-freeze-checks.md`) |
| `canonical_json` | hide | keep | keep | kept: OV-15 fixes its output anyway |
| `RATIO_TERM_CAP`, `DRAIN_WAKEUP_CAP` | hide | keep | hide | kept: limits the specs name |
| `GENERATED_*`, `EVENT_RING_DEPTH`, other constants | not judged | keep | hide most | kept: spec 06 names them |
| `RunStateMachine`, `SessionLog` | hide | keep for now | hide | hidden: no public item hands one out, so a caller could use only one it made itself |
| `PrepareError`, `SteppedRef`, `SteppedInstance` | first only | hide | hide | hidden with the functions they serve |
| `UPDATE_CLASSES`, `release_order` | delete | hide | hide | deleted: no production use |
| Builds always enable `testing` | seen | seen | seen | `gate.py`'s clippy steps also build `--lib --bins` |
| RS-20 has no production code | gap | gap | gap | open: an owner question of its own |

## Code review (Astra, high)

| Finding | Severity | Disposition |
|---|---|---|
| The scan ignores a re-export inside an inline module | major | fixed, with a fixture |
| A module also declared public under another `cfg` still counts as private | major | fixed, with a fixture |
| A raw identifier escapes the name comparison | major | fixed, with a fixture |
| SB-42's test row names `release_order` | minor | fixed |
| Deleting `rs_08_reverse_dependency_order` loses a two-edge chain | minor | `rs_08_cleanup_reverses_a_dependency_chain` runs one on a Run |
| Spec 04's model says `validate()` calls `admit()` | minor | fixed |
| `35-freeze-checks.md` cites old lines | minor | fixed |

Added by the orchestrator: `lib.rs` warns on `unnameable_types` in the default build, so a shipped signature cannot name a hidden type; shown to fail on a planted `pub fn leak() -> CleanupOutcome`.

## Code review (Neon, on the same first version)

| Finding | Severity | Disposition |
|---|---|---|
| Inline modules; a module public under another `cfg` | major | as Astra's, fixed |
| `pub use b as c;` or `pub use b::{self};` ships a whole private module | major | fixed, with fixtures: a module any other `pub use` names keeps its items on the surface |
| A private `use … as` followed by `pub use` | major | no change: `src/` may hold no `use … as` outside the gate's list (D100, the rename test in `kernel_surface.rs`) |
| SB-42's test row names `release_order` and RS-8 | major | fixed |
| A public doc comment links to `admit_burst_target` | minor | fixed |
| Stale paths in spec 00 PO-11 and `35-freeze-checks.md` | minor | fixed |
