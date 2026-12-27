# Slice 2: documents (ExperimentSpec, SessionSpec, BindingProfile)

Read-only source reading. Nothing was built or run; "VERIFIED" means traced in code, not executed.
Most harmful first. Known prefreeze items (tables A, B) are not repeated.

## F1. GUESS / SILENT: a Spec waveform loses its channel count; the radio re-cuts the bytes by the stream's count

`waveform()` returns an `ArtifactRef` without the channel count. A Provider only checks that the size divides by `8 * channels`.

Scenario: `radio.tx.c0.stream: 0, radio.tx.c1.stream: 0` (2 channels), and
`ref, data = ezsdr.waveform(tone)` with `tone` 1-D of even length, scheduled as a `tx_burst`, `ezsdr.run(spec, inputs=[(ref, data)])`.
Back: a normal Run. Channel 0 sends the even samples and channel 1 the odd ones, each half as long, the tone at twice the normalised frequency.
The reverse also works: a `(2, n)` array on a one-channel stream sends `2n` samples that alternate between the two rows.

Evidence: `python/ezsdr/session.py:266-281` (`_cf32(x)[1]` drops the count), `:284` (interleave);
`crates/ezsdr-mock-radio/src/lib.rs:2694-2710` (`size_bytes % unit`, `waveform_len = size_bytes / unit`);
`crates/ezsdr-radio-uhd/src/provider/control.rs:657-659` (same rule).
The Session API does check (`session.py:862, 896`, `_check_channels`), so only Spec inputs/schedule (and a raw `submit`) are open.
Documented: EA-17 states the interleaving; nothing says a mismatch is accepted. KL-27 is about other ArtifactRef members (relative of A5).
VERIFIED (code). Not executed.
Smallest correction: carry `channels` in the input document (in A5's `InputRef`) and refuse a mismatch with the target stream.
After freeze: yes, breaking (a new required member of a wire document). Decide with A5.

## F2. SILENT: `policies.coercion: warn` (the Session default) warns nobody; a Python user cannot tell it from `accept`

Scenario: `connect(rx=ezsdr.Stream(sample_rate=19.5e6))`, or a Spec with `eq` 19.5e6 and `"policies": {"coercion": {"radio.rx.s0.sample_rate_hz": "warn"}}`.
Back: the Run goes on at another rate. No Python warning, no event. The pieces are the `warnings` strings and `coercions` in the Manifest / log entry.

Evidence: `crates/ezsdr-kernel/src/plan/coercion.rs:56-63` (resolution); `plan/prepare.rs:215`, `session/admission.rs:86` (applied);
`design/03` SB-46 ("applied, recorded and warned"; `warn` and `accept` differ only by the recorded string);
`python/ezsdr/session.py` has no handling of `coercion` (the only client warning is `RecordBoundWarning`, `:120`); `ezsdr-server/src/lib.rs` has none either.
Visible only if the user reads `sdr.rx.sample_rate` or the Manifest (`python/examples/bench_loopback.py:33` does it by hand).
Documented: SB-46. Coercion "only logged" is what the brief asks for.
VERIFIED.
Smallest correction: the client raises a `CoercionWarning` for `warn` coercions from connect, run and set replies.
After freeze: no (client only), unless the wire reply has to carry more.

## F3. SILENT: `sim.faults` aimed at a UHD radio passes validate and is never applied

Scenario: a fault test profile moved to hardware: `bindings.radio.module = ezsdr.radio.uhd`, `"sim.faults": [{"target": "radio", "kind": "device_lost", "at_ns": 100000000}]`.
Back: a clean, completed Run. The loss-handling path under test never ran. `sim.channel` and `sim.radios` naming that radio are ignored the same way.

Evidence: `design/08` SE-4 ("the Provider bound to its target ... reads sim.faults"), SE-5 (checks only that the target is a fragment);
`crates/ezsdr-sim/src/lib.rs:154-173` (`FaultsCheck`); `crates/ezsdr-radio-uhd/src` never reads `environment` (grep: no hit for `.environment` or `sim.`).
Documented: no (SE-4's Ceiling is about outputs, KL-20 about a different `sim` case).
VERIFIED (by grep for the absent reader).
Smallest correction: the UHD Provider refuses at `prepare` a `sim.faults` entry for its fragment (and `sim.radios`/`sim.channel` naming it, if the owner does not want profiles to be reusable).
After freeze: would refuse profiles that run today; low harm, but cheaper now.

## F4. DEAD: the reserved section `ezsdr.capture` is accepted and nothing produces the capture

Scenario: `"environment": {"ezsdr.capture": {"host": true}}` to record the host environment.
Back: admitted; no `sections["ezsdr.capture"]` in the Manifest, no message.

Evidence: `design/03` SB-26 ("for the optional environment capture"), `design/04` RS-43 ("written by the Module that produces it"), line 310;
`crates/ezsdr-kernel/src/binding.rs:132` (reserved name, so SB-31 passes it); no Module reads or writes it (grep over `crates/`).
Documented: the rules describe it as if it worked; RS-43's test line says "none named".
VERIFIED. PAPERED as well: a Kernel name reserved for a feature that does not exist.
Smallest correction: refuse it until a Module claims it (drop from `KERNEL_SECTIONS`).
After freeze: yes, refusing it then breaks documents that carry it.

## F5. SILENT: a real radio without `ezsdr.rf_path` is recorded as `hardware_in_loop`

Scenario: a UHD profile with antennas connected and no `ezsdr.rf_path` section.
Back: the Manifest's execution class says hardware-in-the-loop with a simulated RF path. A reader takes the data as not radiated.

Evidence: `crates/ezsdr-kernel/src/plan/compile.rs:222-233` (absent means `RfPath::Simulated`), `module_api.rs:173-186` (device pacing + simulated = HIL).
Documented: the absent default is in code; a misspelt section name is now refused (SB-31), an omitted one cannot be.
VERIFIED.
Smallest correction: with a device-paced radio, require `ezsdr.rf_path` (refuse at plan).
After freeze: yes, breaking for hardware profiles without it.

## F6. DEAD: an Executor binding's `selector` and `profile` are accepted and ignored

Scenario: `"bindings": {"native": {"module": "ezsdr.exec.native", "selector": {"threads": 4}, "profile": {...}}}`.
Back: admitted, no effect.

Evidence: `crates/ezsdr-server/src/catalogue.rs:179-182` (`NativeExecutor::new` never sees the binding); the Kernel reads them only for the SB-3 description (`plan/validation.rs:510-513`).
The Sink and sim-engine factories refuse the same members, so this one is an omission.
Documented: no. VERIFIED.
Smallest correction: refuse non-empty `selector`/`profile` in that arm.
After freeze: yes, breaks documents that wrote them.

## F7. SILENT: extra `params` of a `capture` / `capture_in_memory` verb are dropped

Scenario: `sdr.submit({... "verb": "capture", "params": {"sink.capture_samples": 1000, "sink.decimate": 4}})`.
Back: admitted; a full-rate capture. (A misspelling of the required key itself is refused.)

Evidence: `crates/ezsdr-kernel/src/session.rs:244-262` (`params.get(key)` only). `start_rx` refuses unknown params (`ezsdr-radio/src/lib.rs:63-65`), so the two verbs differ.
Documented: RS-14 names the one value, not what happens to others. VERIFIED.
The Easy API builds these params itself, so only raw `submit` reaches it.
Smallest correction: refuse any other param in the `UpdateParameter` compile arm.
After freeze: yes (tightening).

## F8. DEAD: `resources.<name>.extensions` reaches no Module

Scenario: `"resources": {"radio": {"kind": "radio", "extensions": {"ext.ezsdr.radio.uhd.tuning": {"lo_offset_hz": 1e6}}}}`.
Back: admitted, recorded with the Spec, no Provider can see it, not even its owner.

Evidence: `crates/ezsdr-kernel/src/spec.rs:686-700` (member); `plan/compile.rs:18-27` (`provider_content` passes selector and requested only). No other reader found.
Documented: SB-20 treats Spec-level `extensions` as opaque record content; resource-level ones read the same. No namespace check found.
VERIFIED for the Provider fragment.
Smallest correction: remove the resource-level member (or refuse non-empty).
After freeze: yes, breaking.

## Smaller, told only in a rule

- SILENT (documented, RM-12/D14): a Session action's target stream is not compared with its key. `sdr.set("radio/rx/s1", "radio.tx.c0.gain_db", 3)` changes TX c0 (`ezsdr-mock-radio/src/lib.rs:3170-3181`). Refusing later would break scripts.

## Members and alternatives nobody acts on

| Member | What happens | Status |
|---|---|---|
| `resources.*.extensions` | recorded with the Spec only | F8 |
| `ExperimentSpec.extensions`, `SessionSpec.extensions` | copied to the Manifest (SB-20) | by design |
| `environment["ezsdr.capture"]` | nothing | F4 |
| Executor binding `selector`, `profile` | nothing | F6 |
| `sim.*` for a non-Mock fragment | nothing | F3 |
| `sim.radios.<r>.chain` | free-text note (CH-13) | by design |
| `policies.coercion` `warn` vs `accept` | same for the user | F2 |
| `policies.coercion` for a key never coerced | nothing | minor |
| `ParamDecl.schema` | no value or default is checked against it (`ezsdr-exec-native/src/params.rs`) | relative of known DP-12 |
| `ComponentTiming.budget` | used only in device-paced classes (`ezsdr-exec-native/src/lib.rs:405`) | by class |
| placement `affinity`, `rt_policy` | refused if device-paced, ignored in Simulation | known (A28) |
| `needs`; `image`, `links`, `master_clock_hz`; dangling `arm_after` | | known (A9, B9, A19) |

Looked at and dropped: unknown names in `ezsdr.arm_order` are refused (`plan/graph.rs`); a timed radio set is refused, not applied; unknown `start_rx` params are refused; UHD refuses Mock-only selector keys; `radio.rf_envelope` covering TX only is what RM-19 describes (rule heading only read).

## Not read

`coordinator/` `keep.rs`, `record.rs`, `state.rs`, `ending.rs`, `paced.rs`, `consumer_time.rs` (mostly); `session/log.rs`;
`ezsdr-radio` `device.rs` (beyond numeric coercion), `replay.rs`, `timeline.rs`, `measurement.rs`, `x3xx.rs`, `staging.rs` (beyond `set`);
`ezsdr-sim` stage checks and front ends (partly); `ezsdr-link-host`; `schemas/*.json` (the Rust types were read instead);
`python/ezsdr/session.py` (partly). `requirements.vocabularies` version handling was not traced. `lengthen_feeds` (EA-10e) rewriting a feed capacity was seen, not reported: it shows in the returned profile.
