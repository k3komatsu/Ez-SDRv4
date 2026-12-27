# Silent behaviour: the Run's record and the simulation (slice 5)

Read-only trace of the tree of branch work/sink-stop. Nothing was built or run.
K = crates/ezsdr-kernel/src/coordinator. Most harmful first.

## 1. SILENT: a Run whose cleanup failed reports `completed`, and the Python client says nothing

Claim: a Provider or Sink `stop`/`cleanup` that fails (or is abandoned at its 5 s deadline) is written only to `manifest.termination.cleanup_failures`; `termination.reason` is unchanged and there is no exception, warning or event.

Scenario:
```python
r = ezsdr.run(spec, profile, duration=1.0)
r.termination          # {"kind": "completed"}
r.manifest["termination"]["cleanup_failures"]   # non-empty; nothing points the user here
```
Ways in: a `sim.radios` receive stage that returns a non-finite sample only in the blocks delivered by the orderly stop (MR-44); a Sink whose final write fails (its artifact is then not listed); a radio's `stop` failing; `Session.close()` likewise returns the Manifest quietly.

Evidence:
- K/ending.rs:394 (StopProviders) returns `guard.stop(mode)`'s error to `run_cleanup`; only a DeviceLost also becomes an event (K/pipeline.rs:1406).
- K/ending.rs:42-45: the termination is the first end request's, independent of `outcome.failures`.
- crates/ezsdr-mock-radio/src/lib.rs:1976 and :3855: a stage failure during the stop is held and returned as the stop's error.
- crates/ezsdr-sink-capture/src/lib.rs:666-674: the final capture's write failure goes into `StopOutcome.failure`.
- python/ezsdr/: no occurrence of `cleanup_failures`; the only end-of-Run warning (session.py:91-119) covers omitted rows and events.

Documented: RS-6/RS-8a say it is recorded. KL entries mention the field for particular causes (KL-57, the data-thread entry). No rule says the client stays quiet.
VERIFIED for the path (not run). Partly loud: `result.capture()` of an unlisted artifact raises "the Run wrote no artifact", without the reason.
Smallest correction: the client issues one warning at Run end when `cleanup_failures` is not empty (beside `_warn_left_out`).
After freeze: client behaviour only; a warning breaks only callers running with `-W error`. Not a freeze item.

## 2. SILENT / DEAD: `sim.faults`, `sim.channel`, `sim.seed` with a USRP profile are accepted, recorded, and applied by nobody

Scenario: a simulation profile is turned into a hardware one by swapping the radio binding and authority; the environment stays.
```json
"environment": {
  "sim.faults":  [{"at_ns": 250000000, "fault": "rx_overflow", "target": "radio"}],
  "sim.channel": {"noise_dbfs": {"radio": -40}}
}
```
`validate` passes, the Run completes, `binding.body.environment` in the Manifest shows the fault and the noise as part of the Run; no fault fired, no `faults` section, no event. A recovery test "passes" because nothing was injected.

Evidence:
- crates/ezsdr-server/src/catalogue.rs:83 registers the `sim` Vocabulary for every server, so the four checks run (crates/ezsdr-sim/src/lib.rs:100-108) and only test shape and fragment names.
- No reader in crates/ezsdr-radio-uhd or crates/ezsdr-radio (grep for `sim.` finds nothing); only MockRadio reads them (mock-radio lib.rs, `prepare`).
- SB-31 (design/03:293) refuses only unknown names under the prefix.

Documented: KL-20 says "nothing applies the section" for a `sim.radios` key with no channel-mode Mock. Nothing says it for `sim.faults`/`sim.channel`/`sim.seed` on a USRP.
VERIFIED.
Smallest correction: the UHD Module's `prepare` refuses an environment that has `sim.faults`, `sim.channel` or `sim.radios` (or the Kernel refuses a `sim` section outside the Simulation class).
After freeze: YES, refusing then would break profiles that were accepted. Freeze item.

## 3. SILENT: a transmit waveform beyond full scale is clipped; on the USRP nothing counts it, on the Mock only a Manifest counter

Scenario: `sdr.tx(2.0 * wave)` (or an OFDM frame whose peaks exceed 1). The radiated signal is clipped; BER/EVM numbers are of a clipped signal. No exception, warning, event or mark.

Evidence:
- USRP: crates/ezsdr-radio-uhd/src/provider/control.rs:214-222 calls `ezsdr_hostmem::quantize`, which clips; `saturates` is never called in that crate and it writes no `tx_clipped`.
- Mock: `stats.tx_clipped` / `rx_clipped` (mock-radio lib.rs:2929 and `rx_code`); no event is emitted.
- python/ezsdr/session.py has no amplitude check, no "full scale" text and never reads `stats`.

Documented: MR-36 (the Mock's counter), RM-13 (the wire rule). No KL entry. Mock/USRP parity also differs: hardware records nothing.
VERIFIED that nothing counts or reports it in the UHD crate and in Python.
Smallest correction: count `tx_clipped` in the UHD decode as the Mock does, and have the client warn when it is non-zero (or check the array in `tx`).
After freeze: additive (a counter, a warning); refusing |x| > 1 would break users.

## 4. SILENT: a random or time-varying transmit stage on a `repeat` burst becomes periodic

Scenario: a transmit stage with noise or drift (a user's or server's model, such as LO phase noise on the transmit side) under `sdr.tx(frame, repeat=True)`. The stage runs `ceil(M/L)+1` periods once and the last period is replayed for the rest of the Run: the "noise" repeats every L samples (a line spectrum, and averaging over repeats does not reduce it). `memory() == 0` gives exactly one realisation.

Evidence:
- crates/ezsdr-mock-radio/src/lib.rs:2999-3002 (`periods`, "the last one is kept") and `run_chain`; the segment then repeats those samples (channel.rs `radiated`, `(j - start) % len`).
- crates/ezsdr-sim/src/stage.rs:158-168: the `Stage` trait, which a stage author reads, does not say it; `stage::check` does not test it.

Documented: MR-44 ("a repeat saves its steady period"). No KL entry. Shipped example stages: `lab.phase_noise` is meant for receive, where it is not affected.
VERIFIED.
Smallest correction: say it in the `Stage` docs and a KL entry, or refuse a stage that declares itself random on a repeat. Receive stages are the workaround.
After freeze: making repeats evolve changes simulated numbers; the trait text is free. B12 (stages provisional) would cover it.

## 5. PAPERED (small): `noise_dbfs` is not dBFS at the receiver's output when the receive gain is not 0 dB

`sim.channel.noise_dbfs: {"radio": -60}` with receive gain 30 dB gives noise at -30 dBFS in the captured samples. The field's description (and schemas/sim/channel*.json:82) says "Receiver noise power in dB relative to full scale"; only CH-5/MR-35 say it is referred to the receiver's input and scaled by the gain.
Evidence: crates/ezsdr-sim/src/channel.rs:36-39; noise added in `Medium::field`; gain applied to that sum in mock-radio `rx_code` (`amplitude * field`).
VERIFIED. Correction: fix the description ("at 0 dB receive gain; input-referred"). Renaming after freeze would break profiles; the text fix does not.

## Checked, nothing further to report
- Manifest fidelity is read after `prepare`, so channel mode's `impairment_model` is recorded.
- Faults that hit no running stream are recorded `applied: false`; unsupported Actions to the Mock emit `radio.COMMAND_REJECTED`.
- A downgraded `STEP_LIVELOCK` still fails the Run (KC-22, documented). Omitted bodies and missing marks are KL-48 / A32. `deterministic` unconditional is A29.
- Unknown members in `sim.channel`, `sim.faults`, `sim.radios` are refused. `loop_delay_samples`/`tx_delay_samples` being one delay is B13.
- `sim-engine`: nothing found.

## Not read
- Kernel: most of event.rs (registration, hot path), coordinator/{keep,paced,state,stepping,mod,consumer_time}.rs beyond the parts cited, record.rs, pipeline.rs beyond schedule, target and DeviceLost code.
- Sim: the CH-15 kernel/window/ring code (channel.rs about 900-1739), the radios.rs parsers for stages, front ends and gain tables beyond the lookup, lab.rs.
- Mock: rx_replay.rs, the transmit booking/Stop/loss code in lib.rs, profile.rs coercion, all test modules. No tests were opened to confirm which pin the findings.
