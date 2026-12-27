# A setting without effect is removed or refused (D14, B9, D12, D13): dispositions

Reviews of the code, 2026-12-28: Opus FAIL (2 major, 7 minor), Neon FAIL (7 major, 4 minor). None lost a default without notice, and none found a panic.

| Finding | Disposition |
|---|---|
| Opus M1, Neon 5: an Island's `affinity` and `rt_policy` do nothing in Simulation | taken: KC-2a refuses them in every class (row DS16). The fields stay, as the owner kept them on 2026-12-05 and 2026-12-16: a later version reads them |
| Opus M2, m1, m2, m3, m7, Neon 1, 2, 7: `sim.*` beside a real radio is judged late, by name, and not at all for `sim.seed`; a fault on an output | moved to the change of the simulation's spellings: a Run with a real radio refuses every `sim.*` section before a device opens, and a name that is no radio is refused |
| Opus m4, Neon 3, 8: refusals that do not say what to do | taken for `hardware_in_loop` (the class is also written as a profile writes it) and `ezsdr.capture`. Not taken for a resource's `extensions`: the refusal names the field and the two that exist |
| Opus m5, m6, Neon 6, 10: texts that still name what left; KL-14, KL-24, KL-67 | taken. The plural "device-paced classes" stays: the property is the pacing's |
| Neon 4: the native Executor's refusal lives in the server only | not taken: the server is what reads a binding for that Module; an embedding that builds the Executor itself passes no binding to it |
| Neon 9: a Replay switch whose direction has no channel | not taken: the 8c test plan chose it, and with no channel in the direction nothing can be asked that it would fail. `ComponentDescriptor.kind` is asked of the owner |
| Neon 11: the hint is tested for the X3xx profile only | taken (DS17) |
