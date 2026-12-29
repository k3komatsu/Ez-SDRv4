# Decided and not yet built (pre-freeze review)

Working notes of the orchestrator. The findings are in [prefreeze-findings.md](prefreeze-findings.md); an entry goes when its change lands.

- **A31**: a warning may follow (optional).
- **Blind prediction** (35 programs, 2026-12-28, two readers): an untimed `tx.repeat`, `tx.stop` or `tx.switch` returns 5 to 12 ms before its effect, and a short capture after it silently holds the state before. **Built** (2026-12-29, [note 44](../44-when-a-call-returns.md)): every ordinary call returns once it has taken effect. Texts to repair: what to call when a value is refused on a running stream or a second `repeat` is refused; a capture on a stopped stream says so; use after `close`; `manifest` inside the Session; the default simulated channel; how long a start takes; exception types. The rest (14 programs on a Spec's schedule and the simulated channel, 2026-12-29, two readers): `RunResult.capture` denied a capture the schedule had asked for, and no text showed a schedule: both repaired.
- **Work scheduled past the end of its Run**: a burst there is told by nobody, while a capture there raises (HD-13). By the rule of EA-16c it raises. The radio must tell what it cancelled at the end: a first try that compared the instants in Python was wrong at the end itself (a burst within the in-flight window goes out) and on real Manifests ([review](spec-reading-dispositions.md)). Before the freeze, since a Run that succeeded today would raise after it.
- **At the freeze**: a comparison of the public Rust API with the frozen one (field types, signatures, trait methods, generics, derives), which no test covers.
- **Bench**: how long an LO takes to lock and how long one read of it takes (the bound of 100 ms is INFERRED).
