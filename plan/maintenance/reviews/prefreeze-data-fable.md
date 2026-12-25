# Pre-freeze review — data path, Executor and Python (specs 10, 14, 16)

Reviewer: Fable. Read-only; nothing was built or run. Every `file:line` is in the copy `pf/src`.
VERIFIED = I read the code or schema that decides it. INFERRED = derived from text, reason given.

Failure scenarios I wrote before reading the specs' defences, and what became of them:

| Scenario | Outcome |
|---|---|
| A timed capture that is late returns samples from another instant, no error | holds: DP-3 |
| An artifact cannot be decoded without knowing who wrote it | holds: DP-2 |
| The wire cannot gain a field without a new protocol | holds: DP-1 |
| A helper that returns "what there is" hides a timeout | holds: DP-4 |
| Code written for two channels breaks at one | holds: DP-5 |
| A getter returns a value the radio does not use | holds: DP-9 (known as KL-23) |
| A gap is filled or hidden in one array | refuted: `CaptureGap` before any byte is read (sound) |
| An evicted in-memory capture reads as silence | refuted: `not_held` with the cause (sound) |
| A killed server leaves a Replay radio radiating | refuted: device lease, measured about 2 s (KL-2) |

---

## Findings

### DP-1 The frames cannot grow: every additive change is a new protocol integer
- **Question:** 3. **When:** before the freeze (it is the rule that decides what "after the freeze" costs).
- **Evidence (VERIFIED):** OV-12 (`design/00-documents-and-crates.md:25`): a frozen `*.v1.json` is immutable in shape, a change of shape is `v2`, the older major is refused. EA-6 (`design/16-easy-api.md:43`): a breaking frame change is a new file major and a new protocol. Every level is `deny_unknown_fields` (decision A2), so an optional member is a change of shape. `SUPPORTED: [u32; 1] = [2]` (`crates/ezsdr-server/src/protocol.rs:16`), and a `hello` of another integer ends the server (`lib.rs:238-246`). `reply_frame.v1.json` (4108 lines) holds the Manifest, LogEntry, Event and SessionAction by value, so any Kernel document change is also a frame change. `StreamInit` is closed with exactly `sample_rate`, `frequency`, `gain`, `antenna` (`protocol.rs:62-85`).
- **Scenario:** the Radio Model gains a per-channel `bandwidth_hz` for a B210 or an N310 (additive in the Vocabulary). `connect(rx=Stream(..., bandwidth=...))` needs a `StreamInit` member, which is `request_frame.v2.json`, which is protocol 3. A lab's server on the radio host (over ssh) and the laptops' Python packages must then be upgraded together, for one optional field. The same holds for a `connected.execution_class` (DP-12), a ninth `ErrorKind`, or an `ArtifactRef.contract` (DP-2).
- **What already works:** the Python client reads replies as dicts and ignores unknown members; an unknown error kind falls to `ServerError` (`_client.py:35-41`); an unknown request or member costs only that request (EA-5), which is feature detection for free. Only the rule text and the freeze test forbid growth.
- **Smallest change:** (a) EA-3/EA-6: within one protocol integer the frames may gain optional request members, reply members, requests and error kinds; a client must ignore reply members and kinds it does not know; the integer changes only for a removal or a change of meaning. (b) Exempt `schemas/server/*` from OV-12's shape immutability (an additive diff with a changelog entry). (c) `StreamInit`: replace the three value maps by one `values: { <leaf>: { <channel>: scalar } }` so a new Radio Model leaf needs no frame change.
- **Cost:** spec text in EA-2/3/6 and OV-12, `ea_06_schema_freeze` must tell additive from breaking, and `initial.rs` reads a map instead of three fields (about 30 lines). OV-12 itself is outside my area: the brief says a schema "can only gain what is additive", OV-12 as written lets it gain nothing; the owner should settle which is meant before `schema::FROZEN` is set.
- **Sure:** VERIFIED for the mechanics; the cost to remote users is INFERRED (no listener exists yet, ssh is the stated remote path).

### DP-2 A capture artifact does not say what its bytes are
- **Question:** 3 (and 1: it removes code). **When:** before the freeze: `ArtifactRef` is a Kernel document (`additionalProperties: false`), and `capture_written_payload.v1.json` freezes with it.
- **Evidence (VERIFIED):** `ArtifactRef` has `id, kind, uri, hash, size_bytes, partial, marks, continuity` and no sample format (`schemas/sink/capture_written_payload.v1.json`, `$defs.ArtifactRef`); both cf32 and sc16 captures have kind `sink.capture` (`crates/ezsdr-sink/src/lib.rs`, `CAPTURE_ARTIFACT_KIND`). The Sink knows the contract when it writes (`crates/ezsdr-sink-capture/src/lib.rs:67-78`, `Capture.contract`) and drops it. Python rebuilds it: from the port's name suffix `_sc16` (`python/ezsdr/session.py:342-345`), from the `session_spec` graph (`:347-363`), from the Spec inside a child's Manifest (`:365-395`), and by remembering which output each Action was sent to and matching artifacts by `(id, uri, hash, continuity)` (`:371-376`, `:1127-1147`, `:1440-1452`). EA-17 states the consequence: "`Session.pieces` of an artifact no such request or child Run of the Session produced raises `Error`".
- **Scenario:** a frontend that replays or inspects a recorded Session holds the Manifest and a `.sigmf-data` file whose capture spans a restart (two maps: no `.sigmf-meta`, HD-15). Nothing in the artifact says 4 or 8 bytes a sample; it must find the output, the binding's feed and parse a port name. A Reactor's or a schedule's capture in a live Session cannot be read with `pieces` at all. `_owners` and `_issued` grow by one entry per capture for the life of a Session and are never pruned.
- **Smallest change:** `ArtifactRef` gains `contract: DataContractId | null` (the Kernel already has the type); the capture Sink fills it. Python then reads the width from the artifact and loses `_issued`, `_owners`, `_identity`, `_port_contract`, `_port_width`, `_spec_widths`, `_feed_bps`, `_recorder_bps`, `_output_of`, `_manifest_bytes_per_sample` and the `sc16=` flag of `samples()` (about 90 lines and half of EA-17's text).
- **Cost:** one Kernel schema member before the freeze (schemas regenerate, Manifest fixtures change); a user loses nothing.
- **Sure:** VERIFIED.

### DP-3 `at=` is a lower bound, not a start, and a late call says nothing
- **Question:** 4. **When:** before v4.0 has users: scripts will come to depend on "late is silent", and making it an error afterwards breaks them.
- **Evidence (VERIFIED):** `sample_at_or_after` returns the current sample when `at` is already behind the block (`crates/ezsdr-sink-capture/src/lib.rs:704-721`); with no seam no gap is recorded for the missed stretch (`:370-376`, `clip_leading_gap` `:750-762`), so `_hides` finds a whole capture (`session.py:316-339`) and `capture()` returns a bare array. EA-17 says so ("otherwise at the first sample it receives after the request"), and KL-22 lists it as a Ceiling whose workaround is to fetch the artifact from the event and call `pieces`. On the transmit side `start_repeat` compiles with `late_policy: send_asap_and_flag` (RM-12, `design/07-radio-model.md:156`): a late `tx.repeat(x, at=t)` transmits as soon as it can and only a `radio.TIME_ERROR` event tells; Python raises nothing (`session.py:843-867`).
- **Scenario:** the researcher's timed experiment, `t = sdr.after(0.05); tx.repeat(x, at=t); y = rx.capture(n, at=t)` (the shape of `python/examples/timed_loopback.py:39-41`). It is exact in simulation every time. On a shared bench host one iteration takes 60 ms to reach the recorder: `y` starts some milliseconds after `t`, the correlation peak moves, and the script reports a changed delay. No exception, no warning; the passing simulation says the script is right.
- **Smallest change:** in `Session._result`, when the request carried an `at` on the primary root, compare the first map's `first` with `at` converted onto that SampleClock (the arithmetic `next_at` already does, `session.py:711-736`) and raise `CaptureGap` ("starts k samples after at") with the artifact; `pieces` stays the way to take it anyway. For transmit: warn once from `repeat(at=...)` when a `radio.TIME_ERROR` of that stream with that `target` is among the events the submit delivered.
- **Rejected:** recording the missed stretch as a leading gap in the Sink (the seam's `known_start` path, `lib.rs:384-386`): cleaner for every frontend, but it changes HD-10 and its mutation rows, and a `start(at=t)` followed by `capture(at=t)` would then always be a gap because the segment begins the start lead later.
- **Cost:** about 15 lines of Python and one `status` per timed capture; scripts that today silently accept a late capture get an exception.
- **Sure:** VERIFIED for receive. For transmit the event's payload has no `action` member (`07-radio-model.md:139`), so the match by stream and `target` is INFERRED to be sufficient.

### DP-4 `pieces(handle)` turns a timeout into an empty or short list
- **Question:** 4. **When:** can follow, but cheapest now (it is a user-visible return value).
- **Evidence (VERIFIED):** `_pieces_of` discards the timed-out flag and returns `[]` or the partial pieces (`session.py:1294-1296`); `_cancel` has by then cancelled the request and killed the handle (`:1252-1281`). EA-17g states it as intended.
- **Scenario:** a gated-frames loop `for p in rx.pieces(h): decode(p)` on a stream that was never started, or with a too-short timeout: zero iterations, no exception, the request cancelled and the handle dead. The same call through `result` raises `CaptureTimeout`. The user counts zero frames and concludes nothing was on the air.
- **Smallest change:** `pieces(handle)` raises `CaptureTimeout` as `result` does (its `artifact` already carries the partial capture for `sdr.pieces(e.artifact)`).
- **Cost:** two lines; EA-17g's last sentence and two tests change.
- **Sure:** VERIFIED.

### DP-5 A capture's shape depends on the channel count
- **Question:** 2 and 4. **When:** before v4.0 has users (every script indexes the result).
- **Decision:** A6 (`design/16-easy-api.md:349`): `(n,)` for one channel, `(channels, n)` otherwise. **Premise:** Vision §3's snippet "reads as a vector". **Rejected then:** always 2-D; `(n, channels)`.
- **What contradicts it:** the same API now has `Stream(channels=[...])`, named channels, multi-device radios and `Piece.invalid[c]` indexed by channel (`session.py:168-176`): multi-channel is the normal case of the timed experiment, and the channel list is a variable. Evidence of the switch: `samples()` `:451-457`, `_pieces` `:1021`.
- **Scenario:** a script written for `rx={0: [0, 1]}` computes `np.vdot(y[0], y[1])`. Run with `rx={0: [0]}` to debug one antenna, `y[0]` is the first sample, `len(y)` is `n`, and `for ch in y` iterates samples. numpy broadcasts; nothing raises.
- **Missing option:** the shape follows what the caller wrote, not what the stream is: a stream asked for with a list is always `(channels, n)`; only the bare `sdr.rx` of the default one-channel form squeezes. Or simply always 2-D and `minimal.py` writes `y[0]`.
- **Smallest change:** always `(channels, n)`; Vision §3's snippet gains `[0]`.
- **Cost:** every example and test that reads a one-channel capture; one line of Vision rationale.
- **Sure:** VERIFIED for the behaviour; the judgement that always-2-D is better is mine.

### DP-6 `lease=` and the Detached Lease are in the API and the frame, and only one value is accepted
- **Question:** 1. **When:** before the freeze for the frame (a member can be added later, never removed).
- **Evidence (VERIFIED):** `connect(lease=)` (`session.py:1753`, `:1792`); the server refuses anything but Attached (EA-10, `design/16-easy-api.md:91`); the request frame carries the whole `Lease` with `mode`, `adoptions`, `released`, `holder`, `token`, `expires_at_host` and `LeaseMode.detached { ttl_ms, renewable }`, and `SessionAction` carries `release`, `adopt`, `renew` (`schemas/server/request_frame.v1.json`).
- **What a user loses:** nothing: the only accepted value is the default.
- **Smallest change:** drop `lease` from `connect()` and from the `connect` request; a listener phase adds it back when something can adopt a Session.
- **Cost:** `ea_10_a_detached_lease_is_refused` and one schema regeneration. Whether the Kernel should freeze Detached, `adopt` and `renew` with no frontend able to reach them is the Kernel reviewer's question; from this area there is no evidence they work end to end.
- **Sure:** VERIFIED.

### DP-7 One act, two verbs and two keys: `sink.capture` and `sink.capture_in_memory`
- **Question:** 2. **When:** before v4.0 has Spec authors (a verb's shape is what a schedule and a raw `submit` write).
- **Decision:** D2 of `plan/phase8/53-capture-in-memory.md:70-79`: a second verb and key for the destination. **Premise:** `capture` compiles to `UpdateParameter { key }` (HD-6, a Phase 2 choice), a rule that carries one key, so an option cannot ride on it; recompiling it to `Command {}` was rejected for the rework ("the owner is still the only user").
- **What contradicts it:** the same Vocabulary's `cancel` is a `Command {}` with params (`crates/ezsdr-sink/src/lib.rs`, `verbs`), and so is `radio.start_rx` with `radio.rx.samples` (RM-12). H8 (`design/10-host-data-path.md:116`) already plans "a later additive key such as `sink.capture_all`", and Vision §30 lists decimation and a maximum rate: each next option is another verb-and-key pair or a product of them.
- **Missing option, now the cheaper one:** `capture` as `Command {}` with params `{ sink.samples, sink.memory? }`, the output's own capture keeping its `params` key.
- **Smallest change:** do it once, before users write schedules; or record explicitly that every capture option will be a new verb.
- **Cost:** HD-6, HD-10, HD-11, HD-14a and RS-14's timed-update wording; the Sink's `handle_action`; schedules in fixtures. Python hides the verb, so its users see nothing.
- **Sure:** VERIFIED for the shapes; the size of the rework is INFERRED from note 53's own estimate.

### DP-8 `impl.hash` is a hash of a version label, and the spec promises more
- **Question:** 3 (a promise nobody keeps) and 4 (the Processor author). **When:** the wording before the freeze; the tool can follow.
- **Evidence (VERIFIED):** every implementation's hash is `ContentHash::of_bytes(b"<id> 1.0.0")` (`crates/ezsdr-acceptance/src/squelch.rs:24-26`, `responder.rs:37`, `generator.rs:25`), as are the Modules' `impl_hash` (`crates/ezsdr-link-host/src/lib.rs:27`). NX-3 (`design/14-native-executor.md:91`): "a Run whose Spec names one version of a component cannot run another". The Spec author must write the 64 hex digits (`python/examples/env/squelch.json`). Stage implementations in the same server use a plain string (`"lab.phase_noise 1"`, `crates/ezsdr-acceptance/src/lab.rs:28-29`) and `--list-stages` prints them; nothing lists component implementations.
- **Scenario:** an author fixes a bug in their detector and rebuilds the server without editing the label. Two Manifests with the same `impl.hash` hold different behaviour, and the provenance record says they are the same component. The other way round, an author who does bump it must recompute a SHA-256 by hand and paste it into every Spec.
- **Smallest change:** NX-3 and KC-45 say what it is: an identity the author declares, equal to a content hash only where an Executor loads bytes (WASM). Later: `--list-implementations` beside `--list-stages`, so a Spec author copies it.
- **Cost:** two sentences now; about 20 lines in `process.rs` later.
- **Sure:** VERIFIED.

### DP-9 The getters and `effective` hold refused values (KL-23), and the name says otherwise
- **Question:** 4. **When:** the name before the freeze if it is to change at all (`status.effective`, `connected.effective` and `RunHandle::effective()` freeze); the feedback itself can follow.
- **Evidence (VERIFIED):** KC-27 (`design/06-kernel-coordinator.md:359`): the configuration records what the Kernel admitted, and keeps a value the Provider refused; `_param` reads it (`session.py:521-542`); KL-23 and KL-35 list it.
- **Scenario:** a sweep sets `ch.frequency = f` in a loop, catches `Rejected` on one step (the stream was still streaming), and writes `ch.frequency` into its results table. The table holds a frequency the radio never used. KL-35's workaround is "read what the stream uses from the capture".
- **Smallest change (one recommendation):** since the Provider's refusal is known when `submit` returns (EA-11, KC-21a), the Kernel restores the previous value when an admitted `UpdateParameter` is refused inside the booking gate. If that is not wanted before the freeze, the docstring alone is not enough: a `Rejected` raised with a Provider event should at least say in its text that the getter now reads the refused value.
- **Cost:** a Kernel change in KC-25/KC-27 (outside my area; I did not read the coordinator code), or one sentence in the exception.
- **Sure:** VERIFIED for the behaviour; the restore being small is INFERRED.

### DP-10 The record-bound warning disappears when a section gains a member
- **Question:** 3. **When:** can follow, but it is a trap set for the first additive change.
- **Evidence (VERIFIED):** `_omitted_of` requires `set(content) == {"omitted"}` and `_limits_rows` requires exactly `{record_rows_per_kind, tx_booked_bytes}` (`session.py:69-88`); any other content "reads as nothing".
- **Scenario:** the Radio Model adds `rx_booked_bytes` to its `limits` section, or a `first_omitted_at` to `record_bound` (both additive). An older Python package against the newer server stops warning that Manifest rows were left out: the one signal KL-46 relies on is gone, silently.
- **Smallest change:** require the members it reads, ignore the others (`"omitted" in content`).
- **Cost:** two conditions and EA-16's "exactly".
- **Sure:** VERIFIED.

### DP-11 Ctrl-C during any wait ends the Session and releases the device
- **Question:** 4. **When:** can follow (client only).
- **Evidence (VERIFIED):** `Connection.call` abandons the exchange on any `BaseException` (`_client.py:108-110`, `_abandon` `:115-125`); EA-16 "An interrupted call".
- **Scenario:** in a notebook the student interrupts a `sdr.sleep(60)` or a `capture` whose stream was not started. The Session is gone; reconnecting reopens the USRP (seconds, and KL-1's lock failures, KL-60's first-connect failures).
- **Smallest change:** on `KeyboardInterrupt` inside an exchange, finish reading the reply in hand and then re-raise, and send long waits as a series of `wait_for { until }` / `advance` of at most a fraction of a second (the server already keeps the first deadline, EA-12), so the interrupt is served within that fraction and the Session stays.
- **Cost:** about 20 lines in `_client.py`; INFERRED that a chunked `advance` reaches the same state as one `advance` in Simulation (I did not read the stepping code; if it does not, chunk only in the device-paced classes).
- **Sure:** VERIFIED for today's behaviour; I did not read the decision note behind it (#89), so the option may have been weighed.

### DP-12 The first loopback cannot tell simulation from hardware
- **Question:** 4. **When:** the reply member is cheap before DP-1 is settled, additive after it.
- **Evidence (VERIFIED):** `connect()` with no profile runs the built-in Mock profile unless the server's `EZSDR_PROFILE` is set (EA-9; `python/examples/_common.py:1-10`); `connected` and `status` carry no execution class or fidelity (`reply_frame.v1.json`, `Response` variants 1 and 6); only the Manifest does, after `close()`.
- **Scenario:** a student with a USRP on the desk builds the server with `--features uhd`, forgets `EZSDR_PROFILE`, runs `minimal.py` and gets 100 000 clean samples at 0 dB coupling. They believe the radio works.
- **Smallest change:** `connected` carries the Run's `execution_class`; `Session.execution_class` exposes it and `minimal.py` prints it.
- **Cost:** one reply member, three lines of Python.
- **Sure:** VERIFIED.

### DP-13 Small things that can go
- **Question:** 1. **When:** before v4.0 has users (signatures); none blocks the freeze.
- (a) `Rx.start(sample_rate=)` and the `sample_rate` setter exist only to raise (`session.py:669`, `:691-692`, `:529-530`). Remove the parameter; add it when the bench confirms a rate change. A user loses an error message.
- (b) `frequency=`, `gain=`, `antenna=` on `start()` and `repeat()` are N separate `UpdateParameter`s with no rollback (`session.py:693-695`, `:858-860`), beside the channel setters, `Stream(...)` at connect and `Session.set`: four ways to say one thing, and the keyword form looks atomic and is not (a refused second value leaves the first staged for a later start). Keep the setters and `Stream`; drop the keywords. A user loses one line per value.
- (c) EA-17h's client-side model of the receive Replay readout queue (`_owed`, `_book_receive_segment`, `_readout_seconds`, the fixed 0.1 s; `session.py:239-241`, `:1184-1211`, `:786-800`) exists because a default timeout that is too short cancels a valid booked capture (EA-17f). It does not know raw submits, schedules or another clock's `at`. Simpler: on a receive Replay radio with a segment booked, `timeout` is required, as it already is for a component's output. A user loses a default on one radio kind; about 50 lines and a spec rule go. INFERRED that no example depends on the default.
- (d) `status` returns the whole effective configuration and every SampleClock ever registered (`lib.rs:284-292`; `ClockRegistry::sample_clock_records` clones the list, `crates/ezsdr-kernel/src/time/domain.rs:576`), and one `sdr.rx.capture()` asks for it three times (`radios()`, `Radio()`, `_request`). A sweep of 10 000 stop/start steps pays quadratically. Cache the stream layout at connect (it cannot change during a Run, EA-16) and take the event count from the `submitted` reply, which already carries it.
- **Sure:** VERIFIED for (a), (b), (d); (c) as marked.

### DP-14 A stream-producing Processor's rules live in the test crate
- **Question:** 4 (the author). **When:** can follow.
- **Evidence (VERIFIED):** the squelch is 106 lines because it reuses `stream_clock::Producer` (`crates/ezsdr-acceptance/src/squelch.rs:1-4`), 676 lines in a `publish = false` crate whose header says a product component "reads these for the clock and gap rules only" (`stream_clock.rs:1-3`).
- **Scenario:** an author writes a decimator. They must register a port clock, end it at an input domain change and at stop (TM-13f), and report omissions with loss dominating (SC-13). A mistake is a capture whose ContinuityMap is wrong, with no error.
- **Smallest change:** when the first outside author appears, move `Producer` and `GapAccumulator` (with a pooled buffer) into `ezsdr-exec-native` or a small helper crate. Not before: no second user exists.
- **Sure:** VERIFIED that the helper is not shipped; the author's risk is INFERRED.

---

## The three I would do first

1. **DP-1** — settle how a frame (and, by OV-12, any schema) grows. Every other finding that adds a member is either free or a new major depending on this answer.
2. **DP-2** — `ArtifactRef.contract`. It is the only Kernel shape change this area asks for, it is impossible to add under OV-12 as written, and it deletes more code than it adds.
3. **DP-3** — a late timed capture must not look like an on-time one. It is the one place where a correct-in-simulation script gives a wrong number on hardware with no signal at all.

## Looked at and found sound

- **Gaps are never hidden:** `_hides` judges before `read`, a capture in memory is not consumed by the refusal, `pieces` marks invalid stretches without changing values (`session.py:316-339`, `:996-1021`; `lib.rs:328-448`).
- **Capture memory:** bounded, charged by bytes written, eviction oldest first, `not_held` says which of three causes and what to do (HD-17a to HD-17d, EA-5a). The design note (`plan/phase8/53-capture-in-memory.md`) lists and answers the alternatives I would have raised (tmpfs, a discard op, range read). I did not find a stale premise in it apart from DP-7.
- **`read` serves only what the Runs reported** (`lib.rs:447-473`, decision A4) and streams through a fixed buffer.
- **The native Executor is small and its boundary is right:** 518 lines, no thread, the ABI is the Executor's own (a GPU or WASM Executor is a new Module with its own `Component` trait and memory domain, nothing in spec 14 has to change), refusals of a component's Actions are answers, not failures (NX-6).
- **Departure handling:** the watch thread, the fail-stop timer and the Replay lease cover a client or server that dies (EA-15, KL-43, KL-2).
- **Seconds to ticks:** exact rationals, shortest-decimal floats, `ceil` (`session.py:206-229`).
- **Futures tested and passing:** cancelling one booked receive segment by tag is additive (`start()` already returns the entry with its `dispatched` id, and `sink.cancel` shows the pattern); a timed frequency change needs no new shape (`SetParameter.at` exists; the Provider refuses it today); an unhashed capture for 100 GbE rates is representable (`ArtifactRef.hash` is nullable); JSON header plus raw body (A1) holds at any rate a pipe carries.

## Not read

- `crates/ezsdr-sink-capture/src/store.rs`, `store/seam.rs`, `store/refill.rs`, `sigmf.rs` (rules read, code not); `crates/ezsdr-server/src/{transport,watch,process,keeper,catalogue,initial}.rs` beyond greps; `crates/ezsdr-exec-native/src/lib.rs` body (spec 14 and the trait only); `crates/ezsdr-hostmem/src/lib.rs`.
- All tests, in Rust and Python; `python/examples/` except `minimal.py`, `timed_loopback.py`, `_common.py` and two `env/` files.
- Spec 16 §5 (test table) and its Changes table; spec 16's EA-12 tail, EA-18, EA-19; spec 10 §7; spec 14 §6 to §9.
- Decision tables of phases 2, 5, 7, 8, 8b, 8c and 10 other than spec 10 §6, spec 14 §5, spec 16 §6, `plan/phase6/00-overview.md` §4 and the head of `plan/phase8/53-capture-in-memory.md`. In particular the notes behind the interrupted call (#89), "no change while streaming" (note 47) and Phase 10's design were not read, so DP-11 and DP-13(c) may repeat a weighed option.
- Kernel code behind KC-27, OV-12's `schema::FROZEN` and the stepping loop: DP-9 and DP-11 rest on spec text there.
- Nothing was run: every claim about behaviour is from reading.
