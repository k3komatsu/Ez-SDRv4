# #148 — the Replay owner reports bookings at a device loss as the host owner does (brief, orchestrator, 2026-12-12)

Tree: the main checkout `~/local_work/Ez-SDRv4`, branch `work/i148` (from main 038281b6). Issue: #148 (read it: `gh issue view 148 --comments`). Records go in `~/.cache/ezsdr-fixes/2026-12-12-i148/`.

**Owner decision (2026-12-12).** The UHD Module's Replay transmit owner reports the bookings it holds at a device loss as the host owner does. No step-0 design review: this restores UR-26's promise as written before note 55 step B narrowed it, with no new concept (decided by the orchestrator).

**Risk: risky** (AGENTS §9 step 1: the Replay owner's lifecycle at a loss and its link-queue entries). So: **first a test plan only, then stop**. Sol 6.2 and Neon review it; you implement in a second run.

## The rule (the expected results come from it)

Every Replay booking that was received and never issued is reported **exactly once** by a cancellation note (`rejected`, kind `tx_burst`: `UR-26: cancelled by Stop` or `UR-26: cancelled by Provider::stop`, through `provider/tx.rs::report_cancelled`), leaves the link queue (`streams.replay`), and its decoded copy is dropped by the owner's shutdown at the latest. Which note follows receipt order: a booking a Stop cancelled (received before the Stop) is cancelled by Stop, even when the loss is published before the owner reads the halt; any other never-issued booking is cancelled by `Provider::stop` at the owner's shutdown. After a loss the owner makes no device call (UR-29). The `replay` end row of a booking the owner had begun (uploading or held, `cancelled_rows`) has cause `cancelled` when a Stop cancelled it, else `lost` (as on main today). An issued booking (Issuing / Issued / Live / Settling) at a loss is unchanged: end row `lost`, no cancellation note.

Code: `crates/ezsdr-radio-uhd/src/provider/replay/tx.rs` — `shutdown` (~315), `pass` (~344: the loss branch runs `enter_lost` then `drain_lost`), `read_list` / `report_cancelled` / `drain_lost` (~388–428), `halt` (~437), `cancel_before_issue` (~663: its `?` on a lost restart returns before `halt` reports and before the last `leave_queue`), `enter_lost` (~1227). The host owner for comparison: `provider/tx.rs` `Tx::shutdown` (~1582), `stop_now` (~1419). Spec: `design/18-uhd-radio.md` UR-26 (line ~500, the sentence step B narrowed: "A loss published before the host owner reads a halt …" and the Replay clause after it) — restore it to cover both owners, DA-1 format, and check UR-29 and any other text the change makes false. Test rig: `replay/owner_tests.rs` (`own(...)`), FakeDevice call log for "no device call".

## Sequences (each with its expected result)

- **R1** Replay repeat booked; the owner begins it (Uploading); `Action::Stop` on the stream; `device_lost` before the owner's next pass; pass; `Provider::stop`. → one `cancelled by Stop` note; its end rows cause `cancelled`, `radiated: false`, no `lost` end row for it; link queue no longer holds its order; no device call after the loss; its decoded copy dropped (a `Weak`).
- **R2** As R1 with the booking Held (uploaded, before issue). → as R1.
- **R3** As R1 with the booking issued (Live) when the Stop arrives. → unchanged from main: end row `lost`, no cancellation note.
- **R4** Replay repeat booked, not begun; `device_lost`; `Provider::stop` (no Stop). → one `cancelled by Provider::stop` note; the held list empty after shutdown; link queue freed; decoded copy dropped; no device call.
- **R5** Replay repeat begun (Uploading or Held); `device_lost`; `Provider::stop`. → end row `lost` (as now) and one `cancelled by Provider::stop` note; link queue freed.
- **R6** An active begun booking B1 and a pending B2 received before a Stop, a B3 received after it; `device_lost` before the owner reads the halt; `Provider::stop`. → B1 and B2 `cancelled by Stop`, B3 `cancelled by Provider::stop`; three notes in all; every order left the link queue. (If B3 cannot be received after the Stop on that stream, say why and drop it.)
- **R7** No loss when the halt is read: the owner reads a Stop on a begun booking, and the FakeDevice answers the restart in `cancel_before_issue` with a loss. → the `cancelled by Stop` note is still written, the order leaves the link queue, end rows `cancelled`; the owner then enters the loss and makes no further call.
- **R8** Exactly once: no sequence above reports a booking twice (a note at the pass and again at shutdown, or a Stop note and a Provider::stop note).
- **R9** The host owner's existing tests stay as they are (the step changes the Replay owner only). MockRadio's Replay: report what Mock does under R1 and R4 (a device-loss fault on a Replay Run), and whether a parity test can book the same; if Mock differs, the plan says how it is aligned.

Hardware: none needed; the no-device-call-after-loss rule is UR-29 (accepted). Say VERIFIED/INFERRED for anything you rely on beyond the code.

## The test plan (write `test-plan.md` in the record directory, then stop)

First a few lines: where the fix goes (the loss branch of `pass`, `shutdown`, `cancel_before_issue`'s early return) and which `design/` text changes. Then for each sequence: the test (name, file), what it asserts, how it observes it (Manifest rows / `rejected` / link-queue state / FakeDevice call log / `Weak`, never timing), the wrong implementation it catches. Then the mutation rows you plan (ids `I148-*`, Rust token anchors, the smallest unique text; they come with the code). Tests are written failing-first in the implementation run. Compact: one line per assert.

Rules: read only, except `test-plan.md`; no code yet. Mutation only through `remote_mutate.py` (not in this run). Nothing on the bench. Do not commit. Your final reply: a short summary and the plan's path.

## Orchestrator's answers to the plan's open points (2026-12-12)
1. A refused upload whose restart answers lost (`refuse_upload`): the booking is reported exactly once, by its own refusal (`command_rejected`), loss or not — the same rule; add it as R7b (decided by the orchestrator: within the owner's "every never-issued booking reported once").
2. An issued booking's queue entry at `Provider::stop` after a loss: unchanged (freed at teardown; no report changes).
3. R6's B3: as the plan says.
