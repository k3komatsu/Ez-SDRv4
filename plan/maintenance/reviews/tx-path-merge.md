# Merging the two transmit paths — decided against (2026-12-25)

The item asked whether MockRadio and FakeDevice hold the transmit path twice (first written 2026-12-09 as an open question). Read-only comparison by Opus; the mismatch below checked in the code by the orchestrator.

- **MockRadio and FakeDevice share no transmit rule.** FakeDevice stands in for the device below the UHD Module (converter chain, radio, Replay block), with no bookings, late policy or burst records. Sharing code between it and the Module would stop it from catching the Module's mistakes.
- **The pure rules are already written once:** bookings, regions, switch, halt and late placement in `ezsdr-radio` (`staging.rs`, `replay.rs`), burst records and late policy in the Kernel.
- **What is written twice** is the order in which MockRadio (`lib.rs`) and the UHD Module (`provider/control.rs`) admit a burst, about 300 lines a side, and how they compose a Stop. `parity.rs` compares the two.
- **The freeze does not bind it:** `ezsdr-radio` is a Vocabulary, so a shared admission can be extracted later without a Kernel item, a Kernel schema or a Manifest changing.

Take it up when another disagreement in transmit admission appears, a third radio Provider is written, or RM-13 to RM-16 change next. Then extract the admission decision only, not the handlers.

**Mismatch found and fixed:** an untimed burst asked for before the device's start-up ends was placed at that end by MockRadio and refused by the UHD Module. RM-15 lets only an open repeat refuse an untimed burst, so the Module now places it too. A client of `ezsdr-server` never met it, because `connect` returns at T0, after the start-up.

## Review of the fix (Neon)

- The decision's premises hold.
- **Left as it was, on both sides:** such a burst that an open repeat leaves no room for is refused, as RM-15 says, but the reason names the start-up instead of the overlap. Changing the order was tried and withdrawn: it let MockRadio run a transmit stage for a burst that never gets a time (Neon's re-check), and the gain is the wording of a refusal that no client of `ezsdr-server` can meet.
- A start-up that overflows the clock is unreachable under UR-40.
