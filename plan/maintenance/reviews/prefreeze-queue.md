# Decided and not yet built (pre-freeze review)

Working notes of the orchestrator. The findings are in [prefreeze-findings.md](prefreeze-findings.md); an entry goes when its change lands.

- **A20** (owner 2026-12-27): `#[non_exhaustive]` and `new(required)` on the types a Module builds that can grow: `ProviderInstance`, `Resource`, the Executor, Sink, Link, Authority, Module and Vocabulary descriptors, `KeyDecl`, `EventKindDecl`, `VerbDecl`, `CompileRule`, `CoerceReport`, `PrepareReport`; look one by one at the others (`StopOutcome`, `StepOutcome`, `Event`, `Fidelity`, `BlockHeader`, `DataLinkDecl`, `SampleClockRecord`, `ComponentDescriptor`). `PortRef` and other closed shapes stay. Last, since it touches every Module. The owner is told the final list.
- **A33**: the name `UnknownKeyPrefix` goes to the owner with A20's list.
- **A31**: a warning may follow (optional).
- **C**: Issues for SA SIM-07 and DA DP-12, if they still hold.
- **Blind prediction**: about 30 programs, once, after the rows above; include a capture a Spec schedules and the spellings of the simulation.
- **Bench**: how long an LO takes to lock and how long one read of it takes (the bound of 100 ms is INFERRED).
