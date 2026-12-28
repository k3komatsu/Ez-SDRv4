# Growable types (A20/A33): review dispositions

Reviews of `bbbeae8d`: Astra (A1-A8) and Neon (N1-N8), both FAIL with three majors.

| Finding | Taken | What, or why not |
|---|---|---|
| A1 (major): a field of a growing struct can be removed or renamed unseen | yes | the shapes list records each public field of a struct that may grow, plain `non_exhaustive` ones included |
| A2 (major): variant-level `non_exhaustive`, conditional members | yes | refused whatever the list holds; negative fixtures |
| A3 (major): a change applied at `validate` with no coercion | yes, in part | refused at `validate` (SB-44). The omission of a non-`Eq` request from the prepare report (N3B) is not: the Kernel cannot tell a setting from a read-only capability |
| A4: `testing` on a normal dependency | yes | `ov_12c_no_shipped_build_enables_the_kernel_testing_feature`, which also refuses a forwarding `[features]` entry; OV-12c tells an outside crate to use `cargo check --lib` |
| A5: the SB-44 control changes the reason | in part | the control clones the preview's coercion. No test of full equality: `applied` and `requested` are checked (SB-44a, SB-46), the reason stays the producer's obligation (MA-12) |
| A6: the MA-12 disagreement test passes vacuously | yes | a fragment the double reads, equality first with the switch off |
| A7: an unknown waveform can reach decoding | no | OV-12a keeps such a variant from a Provider that did not declare it |
| A8: stale `UnknownKeyPrefix`, fallback rules invisible | yes | SB-2, RS-12; doc comments (schema descriptions change, no shape) |
| N1: `testing` can be stripped across the workspace | yes | as A4. Not added: a UHD `--lib` check of the server, which has no `uhd`-gated source |
| N2 (major): variant attributes, growing-struct fields | yes | as A1 and A2 |
| N3 (major): silent change at `validate` (A), non-`Eq` omission (B) | A yes, B no | B needs the Vocabulary to say which keys are settings (a `KeyDecl` field): `radio.rx.cN.stream` and the capability `radio.rx_block_len` declare the same today |
| N4: stale SB-2, RS-12, SB-44 *Test*, OV-12c wording | yes | |
| N5: `cfg_attr` on enums, `cfg` on fields and variants | yes | enums count as growing with the plain attribute only; conditions refused |
| N6: signatures, field types, generics, trait methods, derives unchecked | no | outside OV-12c's two guards; a comparison against the frozen release (such as `cargo-semver-checks`) is a freeze checklist item |
| N7: `Fidelity::new` swap, `UnknownKey` text untested | yes | |
| N8: RM-41 charge of a future host-bytes waveform | yes | comment at `generated_weight` |

Neon re-check of the fixes (2026-12-28): PASS, 2 minor. One key reported twice when a report is wrong in two ways: repaired. A renamed `ezsdr-kernel` dependency escapes the forwarding check: not built, no crate renames it, and a feature on the dependency itself is seen.
