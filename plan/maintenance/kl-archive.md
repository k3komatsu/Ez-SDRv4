# Retired Known Limitations (Archive)

Historical entries moved out of [KNOWN_LIMITATIONS.md](../../KNOWN_LIMITATIONS.md) once their underlying code paths or defects were removed (`Status: Gone`). Kept here so retired `KL-N` numbers stay permanently reserved and cited evidence remains resolvable.

---

### KL-9 A receive DDC value can remain after bounded recovery (D9b R2′, L1)
- **Symptom:** the Run records `rejected` with `call: "rx_drain"`; a timed DDC value was not shown consumed by the normal drain or its one bounded flush and may still override a later receive configuration. L1 keeps the reported value in `left` on its stream chain until qualifying samples consume it. If the channel moves to another stream, that `left` stays on the old chain and can continue to block restoration. A failed `rx_restore` means the device's RX frequency may also differ from the value in force at `Provider::stop`.
- **When:** a handed timed receive frequency is not consumed by sample evidence before the drain deadline, the one bounded immediate-start/read/stop flush also fails to show consumption, or the device refuses the RX stop; restoration can independently fail. A moved channel may be physically consumed by its new stream while its software `left` remains on the old chain.
- **Workaround:** keep the channel on the same RX chain until a post-acceptance sample at or after the command instant consumes `left`; do not assume close/open clears the device's DDC. After a move, return the channel to the old chain for sample evidence or recover/power-cycle the device before trusting a later capture.
- **Evidence:** UR-24, UR-26 (`design/18-uhd-radio.md`); design note 39 §6.7 (`plan/phase8/39-dsp-timed-commands.md`); design note 44 §§3.4, 3.7 (`plan/phase8/44-device-chain-state.md`); FakeDevice P4 A/C (`ur_24_d9_p4_a_and_c_keep_a_pre_stop_ddc_entry_until_restart_samples`); L1 chain-reuse, restore, and move tests (ur_24_a_left_and_latest_survive_close_open_and_chain_reuse, ur_24_provider_stop_skips_restore_for_left_on_this_chain, ur_24_a_left_stays_on_the_old_chain_after_channel_move); hardware P4 A/C on UBX and OBX (`plan/phase8/bench-results.md`, 2026-10-29).
- **Status:** Gone in note 47 stage 2 (2026-11-04): no timed receive frequency is handed to the device, so no DDC value is left behind and no `rx_drain` or `rx_restore` runs (UR-24 is withdrawn). The FakeDevice DDC FIFO and the P4 A/C FIFO test named above went in note 48 S2a-i-β (2026-11-05). The entry stays for its number.

### KL-10 A transmit retune inside a burst or a repeat is half applied (D9 F3′)
- **Symptom:** the LO moves at the update's instant, but the DSP part of the tune (UHD's fine correction) keeps its old value until the next device burst, so the rest of the burst is off by the difference (its size depends on how UHD splits the tune; not measured).
- **When:** a timed `radio.tx.c<n>.frequency_hz` update whose instant falls after a burst's first send (an instant inside the first, time-stamped send is applied on time) (at most 2 000 samples by default and at most 2.5 ms): anywhere in a `repeat`, which is one device burst until it ends, and in bursts joined back to back into one device burst (KL-13).
- **Workaround:** none; every payload-bearing send is timed since D9b-1a, so a timed retune can take effect inside a burst.
- **Evidence:** UR-22, UR-23 (`design/18-uhd-radio.md`); design note 42 §1 F3′ (`plan/phase8/42-d9-production-fix.md`); `plan/phase8/bench-results.md:140–141` (a DUC value applies only with time-stamped samples).
- **Status:** Gone in note 47 stage 2 (2026-11-04): no transmit frequency is updated during a Run (RM-21), so none is half applied inside a burst. The entry stays for its number.

### KL-11 Transmit retunes between bursts: leftovers (D9 S2)
- **Symptom:** the first burst after a transmit channel re-joins its stream carries an older retune's DSP part instead of the latest one's.
- **When:** a timed transmit retune whose instant falls between bursts, after which, before any burst on that channel, the channel leaves its stream (`radio.tx.c<n>.stream`), is retuned while out, and re-joins.
- **Workaround:** let a burst run on the channel before it leaves, or retune only after it re-joins.
- **Evidence:** design note 42 §1–§2 (`plan/phase8/42-d9-production-fix.md`); `plan/phase8/bench-results.md:141` (a queued timed value overrides a later untimed one).
- **Status:** Gone in note 47 stage 2 (2026-11-04): no timed transmit retune exists, and a channel cannot leave or re-join a stream during a Run (RM-21). Stage 4 stages an untimed transmit value only after the channel's bursts end (RM-21, UR-26). The entry stays for its number.

### KL-12 The first timed transmit retune after opening can apply early (D9 F7)
- **Symptom:** a timed transmit retune takes effect early instead of at its instant: as soon as it is handed to the device, or at the start of the burst it falls in (about 19 ms early in the bench probes); a later one may then be early too.
- **When:** before the first burst after the device is opened (every Run or Session opens it and sets its time to zero), if the previous process's last transmit packet carried a timestamp later than the instant; visible only when the instant falls in the first ~3 ms of a burst.
- **Workaround:** none needed: the open-time flush that resets the stale header is confirmed (a whole send and a fresh acknowledgement, up to three attempts), and three unconfirmed attempts refuse Connect: the termination reason (`failed`, stage `arm`; Python raises `RunEnded`, its `termination["reason"]`) reads `KC-30: <radio>: UR-13: the open flush (UR-22) was not confirmed after 3 attempts: …`; connect again.
- **Evidence:** UR-7, UR-24 (`design/18-uhd-radio.md`); design note 42 §1–§2 (`plan/phase8/42-d9-production-fix.md`); `plan/phase8/bench-results.md:140` (P2: a DUC value given before the burst moved at the burst's start, about 19 ms early); bench 2026-10-28, probe P5 on X300 #2 with UBX: with a stale timed header the new value applied about 19 ms before its instant, without one it applied 25 µs after.
- **Status:** Gone in note 47 stage 2 (2026-11-04): no timed transmit retune is issued (RM-21); the open-time flush (UR-22) stays and, since stage 4a, refuses Connect when it is not confirmed (the check guards an unobserved hazard: no acknowledgement has been missed in 90 opens and about 240 recovery flushes; measured at 1, 2 and 10 MS/s, one channel on both boards and two on #1, 2026-11-16; other rates INFERRED). The entry stays for its number.

### KL-33 A receive frequency set while the channel does not receive can be lost after a refused change
- **Symptom:** a timed receive frequency (`radio.rx.c<n>.frequency_hz` with `at`) never reaches the device: the samples after its instant keep the old frequency, while the configuration of record shows the new one.
- **When:** the frequency's instant falls where no receive segment of the channel runs, and a `cold` change or start before it is then refused so that the next segment begins earlier than planned, before the frequency's instant (RM-25 then removed the refused segment and advanced later origins). It needs the refusal to be booked after the frequency's release, so it is rare (INFERRED).
- **Workaround:** set the frequency again with `at` after the receive stream has begun.
- **Evidence:** design note 43 (`plan/phase8/43-refusal-keeps-origins.md`); the code path was verified by review (`plan/phase8/reviews/ma1-opus.md` §4).
- **Status:** Gone in note 47 stage 2 (2026-11-04): no `cold` change or timed receive frequency exists during a Run (RM-21), so none can be refused or lost. The entry stays for its number.

### KL-34 A delayed RX frequency can hold later timed commands (L1)
- **Symptom:** a timed RX frequency remains held until its covering stream has begun; commands behind it in the instance's release order, including another stream's RX update or a TX update, are delayed too. When the head is finally handed after `e`, UHD applies the past-due timed command on arrival, and its physical LO phase is not guaranteed.
- **When:** the RX owner has not published the covering segment as running when the release window opens, or an earlier held command blocks the ordered release. A held value may wait until the segment begins or the plan changes or ends.
- **Workaround:** arrange for the RX owner to begin its segment before the release window for the timed frequency, and avoid depending on a later command reaching the device while an earlier RX frequency is held. Schedule a fresh timed tune after the stream is running if phase matters; a Session `set` has no time.
- **Evidence:** UR-24 (`design/18-uhd-radio.md`); design note 44 §3.8 (`plan/phase8/44-device-chain-state.md`); ur_24_a_blocked_rx_head_holds_later_rx_and_tx_updates, ur_24_a_held_frequency_is_handed_after_its_instant, ur_24_a_release_waits_until_begin_publishes_eligibility.
- **Status:** Gone in note 47 stage 2 (2026-11-04): no timed receive frequency is held or released (UR-24 is withdrawn). The entry stays for its number.

### KL-42 A switch read `applied` after a Stop although none of its waveform was sent
- **Symptom:** a `Stop` read after an accepted repeat switch whose boundary `b` is before the Stop's bound `B` left the switch's `switches` row `applied`, yet no sample of the new waveform was sent. On the UHD Module its payload was cancelled with a `UR-26: cancelled by Stop` note. MockRadio had the same defect for a `b` between its payload cut for the Stop (MR-25) and `B`: the row said `applied` and none of the new waveform was radiated.
- **When:** the Provider has not handed the sample at `b` when it reads the Stop: on UHD a host stall, or a `Stop` sent right after the switch; on MockRadio a Stop whose window edge is at or before `b`.
- **Workaround:** none needed.
- **Evidence:** UR-38 (`design/18-uhd-radio.md`), RM-37 (`design/07-radio-model.md`), MR-42 (`design/09-mock-radio.md`); `e2a_s11_a_stop_after_a_switch_whose_boundary_is_before_the_bound_cancels_it_and_its_payload`, `c2_s4_a_stop_before_the_boundary_send_cancels_the_switch`, `c2_mr_25_a_stop_settles_a_switch_by_the_payload_cut` and `c2_parity_a_stop_right_after_a_switch_cancels_it_alike`; design note 49 §5.4.5, the table row "Stop が b の操作の発行の前に来る".
- **Status:** Gone in note 49 stage C2: a switch's outcome follows whether the sample at its boundary was sent (`applied` only when it was, `cancelled` when a Stop, a loss or an abandon came before it, `uncertain` when the send that carried it ended in an exception). The entry stays for its number.

### KL-20 A simulation section naming an output is not caught at `validate`
- **Symptom:** a `sim.faults` entry whose `target` is an output id is accepted and never applied; a `sim.channel` coupling or `noise_dbfs` entry naming an output id passes `validate` and fails the Run at `arm`.
- **When:** the id names a Spec output instead of the radio's resource; a `sim.radios` key naming an output, or a radio that is not a MockRadio, passes `validate` and fails the Run at `arm` when a MockRadio is in channel mode; a MockRadio named by `sim.radios` that has no `sim.channel` is refused at `prepare` (MR-44); with no MockRadio in channel mode in the Run and no MockRadio named by `sim.radios`, `validate` checks the section's shape and that each name is a fragment, and nothing applies the section.
- **Workaround:** use the radio's Spec resource name in `target`, `tx`, `rx` and `noise_dbfs`; check the Manifest's events for each fault you planned.
- **Evidence:** SE-4, SE-5 (`design/08-simulation.md`); CH-2, CH-13 (`design/11-simulation-channel.md`); MR-44 (`design/09-mock-radio.md`).
- **Status:** Gone (2026-12-28): `validate` gives the check the resources alone, and a `sim.*` section that names an output, or stands on a real radio, is refused there (SB-30, SE-5, CH-2, CH-13, UR-12).

### KL-28 A Manifest does not identify the build
- **Symptom:** Manifests from different code revisions record the same Module versions and `impl_hash` values.
- **When:** always: `impl_hash` names the release (`ezsdr.radio.uhd 0.4.0`), not the build, and versions are not bumped before the v4.0 freeze, and until the freeze the `sim` 1.1.0 a Manifest records names more than one channel model (the frequency gate, the rotation and the delay's carrier phase changed on 2026-12-20), so a Run reproduces bit for bit only on the build that made it.
- **Workaround:** keep the git commit (`git rev-parse HEAD`) and the server binary you ran with each result.
- **Evidence:** SE-8 (`design/08-simulation.md`); NX-3 (`design/14-native-executor.md`); UR-1 (`design/18-uhd-radio.md`); `AGENTS.md` §6.
- **Status:** Gone (2026-12-28): `run.build` in the Manifest names the program, its version, the git commit it was built from and whether the sources had local changes (RS-38); a build with local changes, outside a checkout or by a Rust embedding that gives none is still not identified by it.
