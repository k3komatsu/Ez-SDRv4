# Decided and not yet built (pre-freeze review)

Working notes of the orchestrator. The findings are in [prefreeze-findings.md](prefreeze-findings.md); an entry goes when its change lands.

- **A31**: a warning may follow (optional).
- **C**: Issues for SA SIM-07 and DA DP-12, if they still hold.
- **Blind prediction** (35 programs, 2026-12-28, two readers): an untimed `tx.repeat`, `tx.stop` or `tx.switch` returns 5 to 12 ms before its effect, and a short capture after it silently holds the state before. Design: the three calls wait for the effect, and the UHD Module tells an untimed start it had to move (`radio.TIME_ERROR`); **with the owner**. Texts to repair: what to call when a value is refused on a running stream or a second `repeat` is refused; a capture on a stopped stream says so; use after `close`; `manifest` inside the Session; the default simulated channel; how long a start takes; exception types. Still to predict: a capture a Spec schedules.
- **RF envelope**: the radio's check at `prepare` skips a transmit channel whose frequency, stream or gain the report leaves out (`ezsdr-radio/src/lib.rs`); it should refuse.
- **At the freeze**: a comparison of the public Rust API with the frozen one (field types, signatures, trait methods, generics, derives), which no test covers.
- **Bench**: how long an LO takes to lock and how long one read of it takes (the bound of 100 ms is INFERRED).
