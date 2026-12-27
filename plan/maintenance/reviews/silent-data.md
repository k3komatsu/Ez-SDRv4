# Slice 4: received data on its way to the user

Read-only, by reading code and specs; nothing was run. Paths are relative to the repository. Most harmful first.

## 1. SILENT: samples beyond full scale are clipped; the radio that transmits for real counts nothing at all

Scenario:

    sdr.tx.repeat(3 * ofdm)          # any component with |x| > 1
    rx = sdr.rx.capture(100_000)     # both return normally, no warning, no event

The waveform goes out saturated (distorted spectrum, wrong EVM/BER). On the Mock the received samples are saturated too.

Evidence
- Client checks finiteness only: python/ezsdr/session.py:289.
- RM-13 (design/07-radio-model.md:159) saturates and "adds no refusal"; Q is crates/ezsdr-hostmem/src/lib.rs:87-89.
- UHD: crates/ezsdr-radio-uhd/src/provider/control.rs:221 quantizes; its `stats` keys (provider/core/records.rs:95 on) hold no clip counter, and no `saturates` call exists in the crate.
- Mock: counts `tx_clipped` / `rx_clipped` (crates/ezsdr-mock-radio/src/lib.rs:2929, 1179) in the Manifest section `ezsdr.radio.mock.stats`, visible only after close(). No event (M14), no mark, no warning.
- UHD receive: no ADC overload indication is recorded (INFERRED that none is available through the calls used; not searched in UHD).

Documented: RM-13, MR-36, design 09 M14. Not in KNOWN_LIMITATIONS.md, not in the `repeat` docstring. A Mock/USRP difference as well: a script that checks `tx_clipped` in simulation finds no such key on hardware.
Status: VERIFIED for transmit on both radios and receive on the Mock.
Smallest correction: the UHD Module counts `tx_clipped` with `ezsdr_hostmem::saturates` at booking, and `close()` / `repeat()` warns when it is non-zero (the client can judge the transmit side itself before sending: `abs(re|im) > 1`).
After freeze: a counter and a warning are additive; refusing out-of-range waveforms would break users.

## 2. SILENT: a capture's marks are read by no reader, and the SigMF file never carries them

Scenario (Spec Run, or a Session loopback):

    r = ezsdr.run(spec, profile, inputs, duration=1.0)   # the burst is late: radio.TIME_ERROR, send_asap
    x = r.capture("rec")                                 # a plain array; no error, no warning

The Manifest's artifact carries `marks: [radio.TIME_ERROR ...]`, but the array and the `.sigmf-meta` look clean. The same holds for LATE_COMMAND, TX_UNDERFLOW, PROCESSOR_DEADLINE_MISS and COMMAND_REJECTED: none appears in the ContinuityMap.

Evidence
- Marks are added only when the Manifest is assembled: crates/ezsdr-kernel/src/coordinator/ending.rs:464 (record_marks), design/04:128.
- `_hides`, the one judgement of every Python reader, never looks at `marks`: python/ezsdr/session.py:316-340; RunResult.capture at :1075.
- `.sigmf-meta` is written at capture completion (crates/ezsdr-sink-capture/src/lib.rs:546) and `sigmf_meta` (sigmf.rs:18) has no marks member; nothing rewrites it.
- A Session's `CAPTURE_WRITTEN` artifact and `CaptureTimeout.artifact` therefore always say `marks: []`.
- `close()` warns only for the record bound (session.py:116).

Documented: RS-30 says marks appear in the ArtifactRef; EA-17 lists the reasons to refuse and marks are not one. No KL.
Status: VERIFIED (code path). The named scenario was not run.
Smallest correction: `RunResult.capture` warns when the artifact has marks; say in EA-17 and the docstrings that a Session's answer and the SigMF file carry none.
After freeze: a warning is additive; raising instead would break users.

## 3. SILENT: a channel invalid at the start of a capture has no SigMF annotation

Scenario: a component publishes a two-channel stream with channel 1 invalid; a capture begins while it is invalid and the channel returns later (or never). The `.sigmf-meta` has `annotations: []` for those samples; a standard SigMF reader sees valid data. Only the optional `ezsdr:valid` extension shows it. A break that begins inside the capture does get an "invalid channel" annotation, so the two look inconsistent.

Evidence
- Each capture has a fresh ContinuityBuilder (sink-capture lib.rs, push_continuity).
- A break is opened only if the channel was valid earlier in this map: crates/ezsdr-kernel/src/stream/continuity.rs:284 (SC-31c; pinned by sc_31c_a_channel_not_yet_valid_has_no_gap, tests/stream_contract.rs:1273, "not yet valid is not a gap").
- Annotations come from `channel_gaps` alone: sigmf.rs:77-95.
- Python is right: it reads `valid` (session.py `_hides`, `_Validity`).

"Never enabled is not a gap" holds for a stream's whole life, not for a map that is one capture cut out of it.
Reach: the shipped radios publish full masks only, so today this needs a user's component.
Documented: SC-31c, SC-32, HD-15.
Status: VERIFIED.
Smallest correction: `sigmf_meta` annotates the complement of `valid` (minus stream gaps), not `channel_gaps`.
After freeze: metadata content only; no user breakage expected.

## 4. SILENT: a capture request that had not started when the Run ends vanishes

Scenario: a Spec schedules two captures (or one behind a long one) and the Run's `duration` ends first. The first artifact is there (perhaps `partial`); the second has no artifact, no event, no rejection. The Manifest of a Spec Run has no line that says it was asked for and not served, and the termination is the normal one. The same applies to an output's own capture if no block ever reaches it.

Evidence
- Sink `stop` finishes the front only, then `self.queue.clear()`: crates/ezsdr-sink-capture/src/lib.rs:666-674; nothing is emitted for the rest.
- A targeted `Stop` for the same output does answer each discarded request with REQUEST_REJECTED (same file, handle_action), "so its client does not wait out its timeout". The Run's end does not.
- Pinned: HD-13 ("A request that never started produces no artifact"), hd_13_partial_on_abort_and_on_an_unfinished_capture.

Documented: HD-13 (the missing artifact); nothing about the missing answer. A scheduled request's absence is visible only by comparing the Spec with `artifacts`.
Status: VERIFIED for the Sink; INFERRED that the coordinator adds no record of its own (no code found that tracks unanswered requests).
Smallest correction: `stop` emits REQUEST_REJECTED for each queued request, as the targeted Stop does.
After freeze: adds an event; no breakage.

## 5. Lower: documented, but nothing is said at the moment

a. SILENT: `sdr.set(Target.component(c), key, v)` after a `Stop` of `c` is returned `admitted` and dropped with no count or event (crates/ezsdr-exec-native/src/lib.rs:446; NX-8; KNOWN_LIMITATIONS.md:368). `effective`/the action log then show a value no component holds. VERIFIED (dropping); the getter part INFERRED. Correction: count it, or refuse at admission. Refusing after freeze would break users.

b. SILENT: a file capture that spans a `stop()`/`start()` or a channel-count change keeps recording into one `.sigmf-data`: two SampleClocks (or two interleavings) concatenated, `partial: false`, no `.sigmf-meta`, no event (sink-capture lib.rs:546; HD-15; hd_15_a_capture_across_a_clock_change_has_no_metadata). Python's `result()` raises CaptureGap, so only a user of the file is exposed; the absent metadata file is the only sign. VERIFIED. Correction: end the capture `partial` at a new clock (breaks users after freeze), or emit a warning event (does not).

## None found
- ezsdr-link-host: carries follow their blocks through DropOldest, DropNewest and take_drop_carry; no lost count.
- ezsdr-hostmem: interleave refuses a short buffer (returns empty, which the Sink rejects).
- Server framing, `read` of file and memory captures (size checked by the client; an evicted or unheld capture is told), keeper.
- Sink file-write failure: the Run fails and the capture is not listed.
- Time rounding on the capture path (`at` rounded up, `next_at`, durations rounded up).

## Not read
crates/ezsdr-kernel/src/time/{domain,relation,authority,point,rational}.rs (only used through their callers); stream/burst.rs past line 200; most test files of the slice (grepped for pins only); python/tests and examples; server keeper tests and protocol tests; radio Providers' receive paths beyond the lines cited (other slices); design/14 and design/16 except the rules cited.
