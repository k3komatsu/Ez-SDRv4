# One word, Component (D22): dispositions

Owner 2026-12-28: `ComponentDescriptor.kind`, which nothing read, goes; the names Processor and Reactor leave the design and the code. Review of the code, 2026-12-28: Neon FAIL (1 major, 5 minor).

| Finding | Disposition |
|---|---|
| M1: `gate.py` still builds `hardware_reactor` | taken |
| m2: MA-36 cites SB-15 for an output | taken: SB-25 |
| m3: the test removes a member that must be absent; no row for the refusal | taken: asserted absent; CN01 |
| m4: a comment names the wrong test folder | taken: `ping_pong` |
| m5: "one active component" reads as a limit of one | taken |
| m6: a dated comment names a type that never had the new name | taken: the old names stay there |
