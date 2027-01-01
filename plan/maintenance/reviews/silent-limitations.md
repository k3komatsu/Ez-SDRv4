# Slice 6: every KNOWN_LIMITATIONS.md entry, sorted by cause

H = hardware, UHD or physics. T = deliberate trade-off, recorded decision whose reason still holds. D = our own design lacks something. U = not tried or not measured.
An entry with several parts has one class per part. Read-only; nothing was built or run.
"A/B n" = row of plan/maintenance/reviews/prefreeze-findings.md (already known; listed here only because every entry had to be classed).
KL-9..12, 33, 34, 42 are retired (kl-archive.md) and have no heading. The closing section "Device behaviour the UHD Module already handles" has no KL heading.

## Table (59 entries)

| KL | Parts and class | Note where the entry's own framing needs care |
|---|---|---|
| 1 | PLL does not lock: H | |
| 2 | loss latency, abort at exit: H; which UHD errors mean a loss: U | |
| 60 | stale stream breaks next open: H; no automatic reopen: T | |
| 61 | DC correction in the FPGA: H; no setting to turn it off, Mock does not model it: D | "Device behaviour" covers only the default |
| 3 | random LO phase: H; timed tune not built: T (plan 38); capability word promises one: D | |
| 4 | host and UHD setup: H | |
| 5 | host TX at 200 MS/s underflows: H; two captures on one hash thread: T (#141); disk captures: U; admission accepts the rate: D | |
| 6 | untried configurations, Basic/LF bounds: U | |
| 49 | any loss ends the radio: T (D-2); healthy Replay devices radiate their lease: T (owner 12-10) | 8b note 01 §3.4 says a Replay stage must add a STOP to healthy handles before publishing the loss; 8c did not. The recorded rejection is only of stopping refills while a call hangs |
| 50 | offset set by wiring: H; no check at connect: T (12-02); offsets beyond bench topologies: U | a wrong reference is silent |
| 51 | X300 resets outputs at open: H | |
| 56 | UHD takes no lock: H; we take none: T (12-07) | the second process succeeds with no word |
| 53 | one data thread for all components and Sinks: D | "Ceiling until a per-Island thread exists" is a missing design, not a limit |
| 7 | restart pause: H; lead at 200 MS/s, 2 ch: U; clocks list grows: T (note 55 §12) | |
| 8 | off-lattice restart, rounding: H; tail overflow leaves capture unmarked: D; previous-stream report charged to the next: T | |
| 32 | untimed tune (no sample passes the DDC): H; no phase form: T | same root as KL-3 |
| 13 | gap-0 drop, in-flight samples: H; one-shot abandoned after underflow: T (11-14) | |
| 36 | short burst closed as its own device burst: H (send floor) + T (note 48 D1) | |
| 37 | no insert before a possibly handed burst: T | |
| 38 | refused configure leaves short head closed: T | |
| 39 | abandoned burst keeps its region: T (owner twice; C6 only relaxes) | |
| 40 | underflow below 0.4 MS/s: H; 0.5-1 MS/s not swept: U | |
| 41 | switch before first send refused: T (11-10) | |
| 44 | stream ends after 3 unconfirmed flushes: T; never seen: U | |
| 45 | late burst dropped whole, reports uncountable: H; 100/200 MS/s: U | |
| 46 | first N Manifest rows: T (warned by RecordBoundWarning) | |
| 14 | hg assumed 1 GbE: T; link never read from the device: D; one-link limit for the sum over devices: D (#130) | |
| 15 | timing values from a quiet host, one channel: U; loaded host late at any lead: H | |
| 58 | upload takes time: H; booking only at Run start and no warning that the lead is short: D; Stop limits (a)-(d): H | |
| 47 | DDC settling zeros: H | |
| 16 | path delay, inter-device offset: H; no TX fault, late, underflow, lease or START_LEAD_SHORT model: D; phase constant: T (MR-34) | AGENTS §3 calls a looser Mock a bug |
| 17 | zoh and shrunk paths, one noise power: T | a zoh path folds an out-of-band signal in with no event; only the `windows` row says so |
| 18 | noise drawn in evaluation order: D; platform libm: H; user stage hash is a label: T | |
| 19 | real-time cost and memory: T (block-wise evaluation is the upgrade) | |
| 20 | a section naming an output is accepted and unused: D | "Ceiling" with no stated reason |
| 62 | shift only moves the spectrum: T | |
| 63 | bounded Mock-only front end: T; external mixer never on hardware: U | |
| 64 | record then read: T; last-sample overrun undetected (word granularity): H + T (12-22); segment that never starts has no loss event, short drop-class feeds drop: D | |
| 21 | capture refuses a gap: T | |
| 22 | late start with no error: D (B4) | |
| 23 | getters show the admitted value: D (A11) | |
| 24 | no child Run on hardware: D; cold params and Command refused: T; actions after a component Stop dropped: D; no timer cancel, updates kept: T; server ships no component: T | |
| 35 | values only on a stopped stream: T (note 47); rate change awaits bench: U; Spec schedule accepted by validate and refused at run: D | |
| 43 | silent partition: H; no heartbeat or signal handler: T (11-11) | |
| 52 | read once, 64 KiB chunks: T | |
| 25 | greedy matching, refuses loudly: T (SB-34) | matching later only accepts more |
| 26 | no absolute time in a Spec: T (B4 of spec 03); schedule entry cannot name a stream clock: D (A12) | |
| 27 | a recorded capture is not a valid input: D (A5) | |
| 28 | Manifest does not identify the build: D | |
| 29 | order by path, dropped hot event leaves no mark: T | |
| 30 | SigMF lacks frequency and datetime: D | |
| 31 | host clock and drift: H; one relation only: T | |
| 48 | first N bodies: T; no body means no capture mark: D (A32) | |
| 54 | PDU cannot leave the graph: T (P10-7) | |
| 55 | loss pending at stop not in the continuity map: T (OD14) | the artifact looks whole; only links[].drops tells |
| 57 | generated waveforms recorded per policy: T | |
| 59 | admission threshold, not a memory limit: T (12-12, #137) | the component is not told |
| 65 | common start over all stream periods: T (12-24); no message naming the cause: D (A31) | |
| 66 | rx.stop cancels no booked segment: T (12-25, #168); stop() says nothing about what stays booked: D | the reason holds because the whole Spec schedule is handed over at start (same root as KL-35) |

Parts per class: H 26, T 45, D 24, U 11. Entries with at least one part of the class: H 25, T 41, D 22, U 11 (of 59).

## D parts, most harmful first

"Freeze" = must happen before v4.0 because users would depend on the present shape or behaviour.

### 1. KL-20: a fault or channel entry aimed at the wrong name does nothing (SILENT)
- Missing: the admission check asks only that the target is some fragment id; an output is one. `crates/ezsdr-sim/src/lib.rs:166-170`. MockRadio applies only entries naming itself, so an experiment "with an overflow fault" runs without it.
- Told: no for `sim.faults` (accepted, never applied). A channel entry fails at arm (told).
- Fix: at validate, require the target to be a radio resource (the check needs each fragment's role, which it is not given now). About 20-40 lines and a test.
- Freeze: yes. It turns accepted documents into refused ones.

### 2. KL-23: getters and later checks use a value the device refused (SILENT on read; the refusal itself is told) (A11)
- Missing: feedback of the applied value, or a restore on refusal (KC-27).
- Told: the refused `start()` raises or emits COMMAND_REJECTED; a later `sdr.rx_channels[0].frequency` returns the refused value with no sign.
- Fix: rename or mark the getter (small); restore on refusal (design note).
- Freeze: yes.

### 3. KL-22: `capture(n, at=t)` returns later samples (SILENT) (B4)
- Missing: a refusal when `at` can no longer be met. `python/ezsdr/session.py:748-756` returns a bare array; the queue is served at `crates/ezsdr-sink-capture/src/lib.rs:347`.
- Fix: raise when the first sample is after `at` (the client has the piece's start). About 15 lines.
- Freeze: yes.

### 4. KL-48: past N events of a row, captures carry no mark (A32)
- Missing: marking is tied to body delivery (`design/04-run-and-session.md:216`, RS-30).
- Told: one EVENTS_OMITTED event and counters; the artifact alone looks clean (SILENT there).
- Fix: mark on the counted event whether or not its body is kept. About 20 lines plus RS-30 text.
- Freeze: preferably yes (what an unmarked artifact means).

### 5. KL-16: MockRadio is looser than the device (SILENT)
- Missing: models of TX underflow, late_at_device, late_radiated, repeat pause/resume, Replay lease and starvation, START_LEAD_SHORT. A script that passes on the Mock has never had to handle them.
- Fix: fault kinds in `sim.faults` for TX underflow and late drop, reusing the shared `ezsdr-radio` repeat-resume rules; START_LEAD_SHORT from a configure cost. 200-400 lines.
- Freeze: no (new fault kinds are additive).

### 6. KL-61: the received DC is removed and nothing can turn it off; the Mock keeps it (SILENT)
- Missing: a selector or channel setting for UHD's RX DC correction (no `dc_offset` call anywhere under `crates/`), and the Mock stage. UHD's C API has `uhd_usrp_set_rx_dc_offset_enabled` (`usrp.h`, UHD 4.10; checked 2026-12-28).
- Told: no.
- Fix: one optional selector key and one device call; record it in `applied`; Mock notch later. About 50 lines plus bench check.
- Freeze: decide the default now (users' measurements depend on it); the key itself is additive.

### 7. KL-66: `rx.stop()` returns success while booked segments still begin (SILENT)
- Missing: the reply does not say what remains booked (`python/ezsdr/session.py:630-637`; only the docstring).
- Fix: the Provider reports the remaining booked starts (event or reply member), about 30 lines; cancelling one is #168.
- Freeze: no for an added member; yes if `stop()` should ever cancel by default.

Since 2027-01-01: `sdr.rx.stop(b)` ends one booked start ([#168](https://github.com/k3komatsu/Ez-SDRv4/issues/168), RM-46, KL-75); plain `stop()` is unchanged.

### 8. KL-35: a Spec `schedule` that stops and restarts a receive stream (or retunes it) passes validate and is refused at run time (TOLD only by event)
- Missing: the whole schedule reaches the radio at Run start while a Stop takes effect at its instant, and validate does not know this (SB-16). `ezsdr.run` neither raises nor warns for the COMMAND_REJECTED (it warns only for record bounds, `python/ezsdr/session.py:1747`), so the script gets data at the old settings (relative: A21).
- Fix: refuse the scheduled `start_rx`/retune of a host radio at validate, about 30 lines; hand-over at the instant is larger.
- Freeze: yes for the refusal.

### 9. KL-14: the link speed is believed, never read; the limit is one link for all devices
- Missing: a read of the negotiated link at prepare (`crates/ezsdr-radio/src/channels.rs:193-195` takes the selector), and a per-device sum (#130).
- Told: the refusal is told; a false `link_gbps: 10` shows only as overflows that do not name the cause.
- Fix: refuse a declaration above what the device reports (needs a shim call, INFERRED available); per-device sum about 30 lines. Freeze: no.

### 10. KL-58: a large Replay repeat is late or dropped because nothing raises or checks the start lead
- Missing: the Kernel books the Spec's repeat at Run start and `start_lead_ns` is not compared with the radio's upload terms.
- Told: TIME_ERROR event and `rejected` row; a Spec Run still completes, with nothing transmitted under `drop_and_flag`.
- Fix: a `validate`/Session check that warns or refuses with the needed lead. About 30 lines. Freeze: no for a warning.

### 11. KL-64: parts of receive Replay lose data with a weak or no signal
- A radio that does not run the second start delivers nothing; the only event is the earlier LATE_COMMAND (`crates/ezsdr-radio-uhd/src/provider/replay/rx.rs:655-675`; that no loss event follows is from the KL text, INFERRED for the later path). Near-SILENT.
- A drop-class feed shorter than a readout chunk drops blocks; only the Session recorder's feed is lengthened (told only in link drop counts).
- Fix: emit RX_OVERFLOW (or RX_UNREAD) for the never-run segment, about 10 lines; refuse or lengthen short feeds at validate, about 20. Freeze: no.

### 12. KL-3 (and 32): the radio declares `random_unless_timed_tune` and no timed tune exists (SILENT) (B7)
- `crates/ezsdr-radio/src/x3xx.rs:193, 336`. A user selecting on this capability expects a way to get a repeatable phase.
- Fix: declare `random`, two lines and the pinned tests. Freeze: yes.

### 13. KL-5: admission accepts a host transmit the host cannot feed (B8)
- `crates/ezsdr-radio/src/x3xx.rs:437` (800 MB/s is the link figure; 200 MS/s underflowed in every bench trial set).
- Told: TX_UNDERFLOW at run time.
- Fix: a lower host-TX figure, or a warning above it. A few lines. Freeze: yes if it becomes a refusal.

### 14. KL-53: a slow component or Sink delays all others
- Missing: a thread per Executor instance or Island.
- Told: PROCESSOR_DEADLINE_MISS only for a component that declares a budget, not in Simulation; otherwise gaps and late bursts name no culprit.
- Fix: large (threading, KC-46). Freeze: no (not a document shape); OV-12a already concerns it (X-10).

### 15. KL-18(a): a sample-losing fault changes all later noise (SILENT)
- Missing: noise indexed by sample instant; it is drawn in evaluation order (`crates/ezsdr-sim/src/channel.rs:603`, CH-5). `SimRng::draw(key, n)` already serves front ends (SE-6). Related: B14.
- Fix: key the two draws by sample index, about 15 lines; every pinned noisy value changes.
- Freeze: yes, preferably (same Spec and seed give other numbers afterwards).

### 16. KL-24: child Runs on hardware, and actions to a stopped component
- Child Run: told plainly (KC-37a refusal). Additive later.
- UpdateParameter, SetTimer or Stop to a stopped component are dropped with no event or count (SILENT, `crates/ezsdr-exec-native/src/lib.rs:445-446`, NX-8). Fix: count and report it as a refused action, about 10 lines. Freeze: no.

### 17. KL-8: a Stop-cut segment's tail overflow leaves its capture unmarked
- The event is stamped at the capture's exclusive end (RS-30 marks only open artifacts). Told by a Manifest event only; SILENT in the artifact (which is `partial`).
- Fix: mark when the stamp equals the end, about 10 lines. Freeze: no.

### 18. KL-65: a start delayed by unrelated rates gives no reason (SILENT) (A31)
- `crates/ezsdr-kernel/src/coordinator/pipeline.rs:757-782`; the failure says only `KC-15: overflow`.
- Fix: one warning event naming the periods when `L` exceeds the lead, about 10 lines. Freeze: no.

### 19. KL-28: no build identity in the Manifest (SILENT)
- `impl_hash` hashes the release string (`crates/ezsdr-radio-uhd/src/lib.rs:61`).
- Fix: an optional build/commit member, about 15 lines plus build script. Freeze: no (OV-12b).

### 20. KL-30: SigMF files lack `core:frequency` and `core:datetime` (SILENT)
- `crates/ezsdr-sink-capture/src/sigmf.rs:18` is not given either fact. A SigMF tool reads nothing rather than a wrong value.
- Fix: pass the admitted frequency and the clock relation to the Sink, about 40 lines. Freeze: no (additive).

### 21. KL-27: a capture's record is refused as an input (TOLD, KC-9) (A5)
- Missing: a separate input reference type. About 40 lines and the schema. Freeze: yes.

### 22. KL-26(b): a scheduled capture with differing rates is refused (TOLD, KC-16, `pipeline.rs:794-810`) (A12)
- Missing: a way for a schedule entry to name the stream clock. Optional member. Freeze: no.

## Not read or not checked
- Bench records, mutation lists and tests named as evidence in the entries were not opened; measured figures (H and U parts) are taken from the entries.
- Most T parts rest on the decision cited in the entry; I opened the plan text only for KL-49 (8b D-2, 8c 12-10), KL-3 (plan 38) and the D parts above. Whether each older T reason still holds was judged from the entry and the rule text, not re-verified in code (KL-36 to 39, 41, 44, 52, 54, 57, 59 in particular).
- UHD source was not read; the H classes for UHD behaviour are the entries' own.
