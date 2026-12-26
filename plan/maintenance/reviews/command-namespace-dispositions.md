# Dispositions: a command carries the namespace of its Vocabulary (pre-freeze A2, 2026-12-26)

Reviews of the change by Opus (PASS) and Neon (FAIL on one test), each without the other's result.

| Finding | From | Disposition |
|---|---|---|
| The template half of `rs_49_a_command_without_its_namespace_is_refused` was refused for its `at`, not for the missing `ns` | Neon (major), Opus (minor) | fixed: no `at` in the document, and the assert asks for "missing field `ns`" |
| The example schedule in `plan/phase8c/02-rx-replay.md` had no `ns` | Opus | fixed |
| RS-14 named the `Command` rule among the Kernel's own compilations | Neon (minor) | fixed: moved to the Vocabulary's sentence |
| RS-49a cited one test twice; HD-11 did not cite its new test | Neon (minor) | fixed |
| The doc comment of `CompileRule::Command` named only the verb | Neon (minor) | fixed, schema regenerated (description only) |

The corrections are the reviewers' own wording, so there was no further re-check. Rows CNS-1 to CNS-4: all killed.
The last re-check of A1 (OV-12b) left one doc comment, `SpecSection`, naming the wrong exception; it is corrected with A3.
