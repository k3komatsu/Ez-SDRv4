# Dispositions: an environment section under a known prefix must be a known one (pre-freeze A3, 2026-12-26)

Reviews by Opus (PASS) and Neon (PASS), each without the other's result.

| Finding (all minor) | From | Disposition |
|---|---|---|
| The Vision's laboratory profile named a note `radio.clock_distribution`, now refused | Opus | fixed: `lab.clock_distribution` |
| A check could be registered under an `ezsdr.` name that every profile is refused for | Opus | fixed: `register` refuses every name under `ezsdr` (SB-29), with a test |
| A section the descriptor declares, whose check the build never registered, read like a misspelling | Opus | fixed: a text of its own |
| SB-39 and the test table did not name the new rule; plans 35 and 36 said the old one | Opus, Neon | fixed |
| `ezsdr.rf_path` and `ezsdr.arm_order` print an unknown member unescaped | Neon | not changed: the refusals of `ezsdr.time` and `ezsdr.events` print theirs the same way, and the text is the user's own profile |

Accepted: a typo in the prefix itself (`raido.rf_envelope`) cannot be told from a user's note and stays information. A profile without `radio.rf_envelope` is row B3 of [prefreeze-findings.md](prefreeze-findings.md).
