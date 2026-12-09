# 8c-2a — three-strikes design note and decision (2026-12-09)

## 8c-2a: three-strikes design note on the FakeDevice Replay model (AGENTS §6)

Opus, 2026-12-09, from `design-note-brief.md`. I worked read-only on `work/8c-2a` (2a-1 is `084927e3`; 2a-2 and its two fix rounds are uncommitted). I did not build anything and made no probe copy. Every claim below comes from the source, the reviews or the bench rows, each cited. VERIFIED here means one of two things: I read a line of the UHD v4.10.0.0 source myself (`axis_replay.v`, `radio_tx_core.v`, `replay_block_control.cpp`), or the claim is a number I computed from a bench JSONL row. A bench session outside the brief's two is named where it is used.

## 0. Answer

- **Recommendation: replace 2a-2's closed-form timeline with an event-stepped model, one per port.** The model has three parts: the command FIFO, the block's read-ahead counted as a sample budget, and the radio's TX state (`Idle`, `PolicyWait`, `Waiting`, `Dropping`, `Tx`). Every host call first advances that state event by event up to `now`, and only then acts. A poll does nothing but drain the queue. UR-33b already describes this state machine ("decides a command at the tick it reaches the radio"; "if the radio is in `PolicyWait`"; "leaves the radio idle"). The code instead decides each command when it is issued.
- **Cost:**
  - Code: about 240 lines of `fake_replay.rs` production code are replaced by about 250–320.
  - Mutation rows: of the 108 RP2A rows, about 62 are retired or rewritten and 30–40 new ones are added, one per transition guard.
  - Tests: about 30 timeline tests keep their expected values as the oracle, and the roughly 20 tests that read no timeline are untouched. Three to five tests move by one tick, and the helpers that read spans move to a resolved view.
  - One new table test (about 20 rows) runs twice per row, with and without inserted polls.
  - Process: one sub-step and its review round, before Sol's review of the whole step.
- **Risks:** a rewrite after four review rounds, a few conventions chosen again, and an advance loop that must terminate (§10). The three-strikes rule says to ask the question, not to rewrite by default. §3 explains why I still recommend the rewrite: patching has not converged, and the spec already has this shape.

## 1. The mechanism (paragraph for `failure-mechanisms.md`)

> Review findings in step 8c-2a (2026-12-09; not issues): twelve majors over four review rounds, all of one mechanism, in `FakeDevice`'s Replay model (`fake_replay.rs`).
>
> At `replay_play`, the model computed each command's whole future in closed form from its predecessor's *planned* end: when it dequeues, starts and ends, whether it chains, whether it is late or dropped whole, and when it reports. The results were stored as per-command fields and flags (`dequeue`, `start`, `end`, `late_at`, `chained`, `done`, `cut`, `dram`, `stale_after`, `skip`). Anything that happened between the issue and those instants (a STOP, a poll, a successor, a drop) then had to be reconciled in `materialise` and `stop_port` by amending the stored values. So one device decision was taken twice, once at issue and once at its instant, by two formulas. Each fix aligned one pair and exposed the next. The findings, in order:
> - a timed command behind a running one;
> - polls deciding a running command (twice);
> - the threshold for chaining against the threshold for starvation;
> - a STOP purging a successor the block had already read;
> - a play after a STOP chaining while the STOP's UNDERFLOW still came;
> - TimeError, then UNDERFLOW, arriving before the predecessor's ACK;
> - the STOP depth counted in time;
> - in the second re-check, three more: a short command's starvation decided by a poll again, a command chaining behind one dropped whole, and a STOP that did not purge a command dropped whole.
>
> Those last three sit in rules the previous fix rounds had added: the `start + 1` clamp of fix round 2 and the dropped-whole command of fix round 1 (`2a2-fix-report.md:11,26`).
>
> The label is `planned-state-read-as-actual`: a lateness verdict or a nominal playback position decided ahead of its instant and reused as the present. The structure is that of `stream-lifecycle-scattered`: the radio's lifecycle is held as flags that each handler amends. Design note: `8c-2a design note` (this file). The answer is the one VH-1/VH-2 gave those mechanisms: one explicit state per port, decided at the instant, recorded when it happens.

## 2. What the device does (the facts every option rests on)

| # | Fact | Mark | Source |
|---|---|---|---|
| F1 | Each port has a command FIFO. A STOP clears it and makes the memory transaction being set up the last one, so at most that transaction is still read | VERIFIED | `axis_replay.v:494-504, 550-564, 962-965` |
| F2 | The block dequeues the next command as soon as the previous one's reads complete, so it reads ahead. Only the play FIFO's space (`play_fifo_space >= MEM_BURST_LEN`) and the buffering downstream limit it | VERIFIED | `axis_replay.v:880-913, 933, 1034-1050` |
| F3 | Only a playback's first packet carries the time; EOB rides on its last packet; every command starts a new packet. A STOP's last word keeps `tlast`, and `eob = last_trans & cmd_eob`, so a command cut by a STOP keeps its EOB | VERIFIED | `axis_replay.v:1067-1070, 1096-1103, 1120-1122, 1127-1131, 1141-1148` |
| F4 | Radio: IDLE goes to TIME_CHECK when a packet arrives. Untimed or due goes to TRANSMIT. Timed and past (`time_past` is `>=`) raises LATE_DATA and goes to POLICY_WAIT | VERIFIED | `radio_tx_core.v:284, 299-305, 337-357` |
| F5 | TRANSMIT never checks time again, so a timed command chained behind a running burst streams at once | VERIFIED | `radio_tx_core.v:359-384` |
| F6 | An underrun between packets goes to IDLE; one inside a packet goes to POLICY_WAIT. EOB gives an ACK and IDLE. POLICY_WAIT drops data up to `tlast`, one word per clock (`tready` unconditional), then goes to IDLE under PACKET. Outside TRANSMIT the radio outputs `reg_idle_value` | VERIFIED | `radio_tx_core.v:370, 374, 399-410, 418-426` |
| F7 | An error carries the radio time. The error FIFO ignores new errors when full. UHD's playback queue holds 128 and pops the oldest when full | VERIFIED | `radio_tx_core.v:432-464`; `replay_block_control.cpp:83, 805, 835-836` |
| F8 | The ACK comes one tick after the end, and a STOPped EOB command still acknowledges. B7 stop-before-at (10 MS/s, 6 trials including BURST policy): ACK − `at` = 1 310 721 or 1 392 641 ticks, i.e. 65 536·20+1 or 69 632·20+1 | VERIFIED (bench 2026-12-07 `b7.jsonl`, outside the brief's two sessions) | |
| F9 | The STOP depth is a range, not a constant. Lease STOP to UNDERFLOW: 64 136–70 100 samples at 1 MS/s (item06, 10 trials) and 64 181–69 948 on 1 GbE (g03, 10 trials); 65 012–70 177 at 5 MS/s. STOP before `at`: UNDERFLOW 63 479–70 104 samples after `at` at 1 and 10 MS/s (item09, 20 trials). The fake's 66 560 lies inside the range, below its top | VERIFIED | probe2 `item06`, `item09`; 1gbe `g03` |
| F10 | A starvation's UNDERFLOW comes `early` before the computed end: 814 ticks ×10 at 10 MS/s, 1 342 ×10 at 1 MS/s, 1 198 ×10 at 200 MS/s (lease 0.2 s, length 4096) | VERIFIED | probe2 `item07b` |
| F11 | A STOP after a starvation adds no report; the starvation's own UNDERFLOW confirms it (`stop_to_confirm_ticks` −346 514) | VERIFIED | probe2 `item07b` B3_STOP |
| F12 | After a lease STOP, the next timed play loses its start at 200 MS/s unless an EOB play closes the burst first (#142) | behaviour VERIFIED (2026-12-07 evening); mechanism INFERRED (F3 says the Replay ends the stream with `tlast`, so the mid-packet cut must happen downstream, `01-replay.md:228`) | |
| F13 | A late play at 10 MS/s produces 20 TimeErrors 2 034 ticks apart, and RF begins 41 251–41 265 ticks after the first of them. One 2 032-sample input packet lasts 40 640 ticks, so dropping it takes device time | numbers VERIFIED (bench 2026-12-07 `b7.jsonl`, 3 trials, continuous; test plan U15 cites it). The reading that each TimeError is one 2 032-word radio packet dropped at one word per clock plus 2 state ticks (F6) is INFERRED | |

## 3. Alternatives

| | (A) event-stepped per port | (B) closed form, instants from one function | (C) narrow: refuse commands of ≤ 1 packet | (D) scripted report lists | (E) one radio model shared with host streaming |
|---|---|---|---|---|---|
| Makes impossible | §4.1: a poll changing an outcome; two thresholds for one decision; a report out of device order; a STOP acting on a planned future; a command decided against a plan rather than the state its predecessor left; a budget counted in time | Two formulas for one instant | The short-command corner where the three open majors and Minor 1 sit | Nothing: the test author writes what the device does | Two copies of `radio_tx_core.v` disagreeing |
| Code / rows / tests | ~240 lines replaced by ~250–320; ~62 rows out, 30–40 in; about 30 timeline tests kept as the oracle; helpers rewritten | (i) ~50 lines; ~10 rows re-anchored. (ii) a forward pass over the operation log on every call, which is (A) without keeping its state | ~10 lines of fake-only refusal; ~8 rows out; about 20 tests rewritten, because they use plays of 2–1 024 samples (rp2_05–07, 08b, 09b–09f, 09h, 09i, 10–13, 17, 19, …) | A script per test | Months of work; the host model is packet-driven by real sends (`device.rs:785-860`) |
| 8c-2b needs (§10.2: S1, S8–S12, S14, S16, F1, F4, F5, F7, N1–N4, N6; refill/STOP/poll at dry, end and the seam; a refill sent in [dry, end); a play during a STOP's tail; a DRAM cut then STOP then the zero play; a STOP after a starvation) | All of them, each the result of the transitions | All of them, via amendments | All of them; the Provider never sends a command of ≤ 1 packet (commands of about 1 s, `01-replay.md:195`; tiling to ≥ 4 096 words, §4.11; zero region longer than a packet, `:229`) | Only interleavings someone has foreseen | All of them |
| Facts | F1–F13 as transitions | the same, as terms | the same | none | F4–F7, plus an explanation nobody has yet for B7 against UR-33's host result |

Why each alternative other than (A) is rejected:

- **(B)** has two forms, and neither helps. The minimal form (i) unifies the formulas, which fixes M1's clamp-versus-floor split. But it keeps the decisions taken at issue and the flags that carry them: `done` set at issue is M2-Neon, and chaining against a dropped-whole predecessor's planned end is M2-Opus. The complete form (ii) recomputes every port from the log each time, and a forward pass in time order *is* (A).
- **(C) is the strongest rival, and the cheap path.** Opus calls both of its majors one-term fixes (`opus-2a2-fix2-review.md:5`). All three open majors and Minor 1 use 1 000-sample commands. 2 032 samples exceed `early` at all three measured rates, so a fake-only refusal of commands of ≤ 1 packet makes every open finding unreachable. I still reject it, for three reasons:
  1. It fences off the corner where the last round's majors landed, not the mechanism. Nine of the twelve majors had nothing to do with short commands; they were interleavings of STOP, refill, poll and report order, and each was fixed by another amendment of the same kind. 8c-2b's Provider tests are made of exactly those interleavings.
  2. It is not as cheap as it looks: about 20 tests change their plays and ticks anyway.
  3. Every 8c-3 fidelity change that is coming (§8) adds a term and a flag to a closed form, but is one transition in (A).

  If the orchestrator takes (C) anyway, the table and the poll-insertion property of §7 must run against the closed form, and the next major of this mechanism triggers (A).
- **(D)** is rejected because UR-33's FakeDevice exists so that the Provider's assumptions are checked against the device's rules, not restated by the person who writes the test. RC1 classifies by what is queued at the report, and only a model produces that.
- **(E)** is rejected for now. It is the literal answer to "is a rule implemented twice", since the fake models `radio_tx_core.v` for host streaming (UR-33) and again for the Replay (UR-33b). But:
  - the two feeds never share a channel (D2: a Replay radio refuses `send`);
  - the bench shows them differing exactly where the copies differ, and nothing yet explains why. A late host burst is dropped whole (UR-33, VERIFIED at 1 MS/s, 2026-11-13), while a late Replay play loses only its first input packet (F13, 10 MS/s). The cause could be the rate, or the DUC timestamping the host's later packets (INFERRED). One model would have to encode a guess;
  - a 1 s command at 200 MS/s is about 10⁵ packets for a packet-driven model.

  The duplication is recorded with a cross-check list (§8, item 5).

## 4. The model (A)

**State, per port:**
- `fifo: VecDeque<Cmd>` holds commands issued but not yet at the radio. A `Cmd` keeps only what is known at issue: issue tick, offset, buffer, `num`, `at`, `eob`, `ratio`, `id`.
- `radio` is one of:
  - `Idle { since }`;
  - `PolicyWait { since }`;
  - `Waiting { cmd, at }`;
  - `Dropping { cmd, until, rest }`;
  - `Tx { cmd, start, end, dry }`.

**Shared by the block:** the report queue (128 entries, drop-oldest), the log and the DRAM.

**Advance(now)** repeats until done: find the earliest pending event over all ports (ties broken by port, then transition order), and apply it if its tick is ≤ `now`. Every `Device` call (`replay_play`, `replay_stop`, `replay_poll`, `replay_open`, and the test accessors) advances first. A report is an event at its own tick: an ACK at `end + 1`, an UNDERFLOW at `dry`, a TimeError at its check. So the queue fills in device order without any sorting.

**Transitions**, with today's conventions unless marked:

1. **Arrival at the radio.** The FIFO front reaches the radio at `c = max(issue, the radio's free tick)`. That free tick is: the `since` of `Idle` or `PolicyWait`; the predecessor's `end` behind an EOB predecessor; the predecessor's `end` when chained (rule 5); the end of the drop for a command dropped whole.
2. **From `Idle`:**
   - Untimed: `Tx` from `c`. Behind an EOB predecessor it starts at `end + 1`, after the ACK. *Change:* today it starts at `end` (Minor 1).
   - Timed with `at > c`: `Waiting`.
   - Timed with `at ≤ c`: late. TimeError at `c` (at `end + 1` behind an EOB predecessor), then `Dropping` (today's rp2_27 and rp2_27b stay as they are).
3. **From `PolicyWait`:** `at` is ignored, there is no TimeError, and the radio enters `Dropping`.
4. **`Dropping`** consumes `skip = min(num, packet_samples)` samples. It lasts 0 ticks (today), or `skip·ratio` once F13 is adopted (§8). Then:
   - `Tx` with the rest;
   - or, for a command of ≤ 1 packet, the whole command is gone, its EOB with it (no ACK), and the radio is `Idle` (`01-replay.md:229`, INFERRED).
5. **`Tx` of a no-EOB command, at `dry = max(end − early, start + 1)`.** This is the one threshold. *Change:* today the report floors at `start` while the chain clamps at `start + 1` (M1).
   - A successor issued before `dry` chains: it takes over at `end` with its `at` ignored (F5), and the radio stays in `Tx`.
   - Otherwise UNDERFLOW at `dry` with `queued_after` set to the FIFO's length, and at `end` the radio goes to `PolicyWait`. That is UR-33b's convention; the source says `Idle` (§8, item 3).
6. **`Tx` of an EOB command:** ACK at `end + 1`; the radio becomes `Idle { end + 1 }` (F8).
7. **`Waiting`:** at `at`, the radio goes to `Tx` from `at`.
8. **STOP at `s`** (after advancing):
   - A budget of D samples is spent from the radio's position: from `s` in `Tx`; from the first sample in `Waiting`; in `Dropping`, the dropped packet's remainder is charged (*change*: Minor 4). The walk then continues through the FIFO in order.
   - The command where the budget ends is cut there if `left ≥ budget` (cut-inclusive, UR-33c; *change*: Minor 2), and it keeps its EOB (F3).
     - A cut EOB command gives an ACK at `cut + 1` and `Idle`.
     - A cut no-EOB command gives an UNDERFLOW at the cut and `PolicyWait`.
   - Everything behind the cut is purged.
   - With nothing in flight, the STOP adds no report (F11).
9. **DRAM fault** (on the port's first no-EOB command, after `after`): an UNDERFLOW at the cut that no successor cancels, then `PolicyWait`, and the queued successor arrives under rule 3. The `FakeFault` doc already says this (`device.rs:479-481`); today's code chains the successor seamlessly instead, and no test pins either.
10. **A left-playing port** starts in `Tx` with a no-EOB command ending at `i64::MAX/4`; the STOP at open cuts it under rule 8.

**FIFO count (U3):** the count stays the FIFO's length. That is conservative by at most one command against the device, which dequeues as soon as its reads are done (F2). With commands of about 1 s and D far smaller, this is harmless, and it errs on the strict side.

**Log and predictions:** `ReplayEvent::Play` records only what is known at issue. New `Start` and `End` events are logged when they happen. A test accessor clones the state and advances the clone to a horizon, giving every command's resolved span on the assumption that nothing else is issued. This replaces reading `start` and `end` from `Play` right after `replay_play` (about 40 `matches!` patterns).

### 4.1 What (A) makes impossible, and what it does not

It makes these impossible:
- an outcome that depends on whether or when the host polled: a poll only drains, and the property in §7 checks this;
- two thresholds for one decision: chain or starve is one event, at `dry`;
- a report out of device order: reports are events;
- a STOP acting on a command's planned future: it sees the radio state and the FIFO as they are at `s`;
- a command decided against its predecessor's plan: it meets the state its predecessor actually left;
- a budget counted in time: the walk counts samples.

It does not make the *conventions* right. Every row of §4.2 needs its own test, and the INFERRED ones need an 8c-3 cell.

### 4.2 Conventions (one table row each in §7)

| Convention | Swap (2a-3) | Mark |
|---|---|---|
| ACK tick | `end + 1` (same as today) | VERIFIED F8 |
| One threshold: `dry = max(end − early, start + 1)`; a successor chains if issued before `dry` | changed (floor `start` → `start + 1`) | `early` VERIFIED F10; the floor is the model's choice |
| Late iff `at ≤ c`; behind an EOB predecessor the TimeError and the first sample come at `end + 1` | same | `>=` VERIFIED F4; the tick is INFERRED |
| An untimed command behind an EOB predecessor starts at `end + 1` | changed (from `end`) | INFERRED (IDLE → TIME_CHECK → TRANSMIT takes two or more strobes, `radio_tx_core.v:299-357`) |
| A cut is cut-inclusive (`left ≥ budget`) | changed (from `>`) | the model's choice: D is a range (F9) |
| A dropped packet counts against the STOP budget | changed | INFERRED (the block read it) |
| After a starvation: `PolicyWait` | same | INFERRED; the source says `Idle` (§8) |
| After a DRAM cut: `PolicyWait`, the successor drops its first packet | changed (from seamless) | INFERRED; matches the fault's doc |
| D = 66 560 | same | inside F9's range |
| A command of ≤ 1 packet at the radio is consumed whole, its EOB too | same | INFERRED |

## 5. How each open finding lands

The examples below are at 200 MS/s (ratio 1, `early` 1 198, packet 2 032) unless stated. Ticks are relative to `t`; U is an UNDERFLOW, A an ACK, TE a TimeError.

- **M1 (Opus and Neon): a poll decides the chain.** Sequence: `P(1 000)` at 0, a poll at 0 (or none), then `P(1 000)` at 0.
  - The first command's `dry` is `max(−198, 1) = 1`. The second is issued at 0, before `dry`, so it chains.
  - The poll at 0 returns `[]`, and the reports are `[U@1 001]` with or without that poll. Today: `[U@0]` with the poll, `[U@1 000]` without.
  - Table row T3; rp2_09d moves by one tick.
- **M2 (Opus): a command chains behind one dropped whole.**
  - A = `P(1 000, at=20 000)` runs [20 000, 21 000) with `dry` 20 001.
  - B is issued at 20 400, after `dry`, so `[U@20 001]`. B reaches `PolicyWait` at 21 000 and is dropped whole, and the radio is `Idle`.
  - C = `P(4 000, at=10 021 000)` therefore waits and runs [10 021 000, 10 025 000) with `time_ignored = false`: `[U@20 001, U@10 023 802]`.
  - Row T4. The outcome follows the convention after a starvation: if it were `Idle`, B would stream and C would chain behind it. The row pins whichever convention is chosen.
- **M2 (Neon): a STOP does not purge a dropped-whole command.** At 1 MS/s:
  - A = `P(1 000 000, EOB)` runs at the radio, and the late `P(1 000)` sits in the FIFO.
  - The STOP at 200 000 cuts A at 13 512 000, which keeps its EOB, and purges B: `[A@13 512 001]` and no TimeError.
  - Row T5.
- **Minor 1 (Opus and Neon): UNDERFLOW before ACK.** The zero play `P(8 192, EOB)` at 0, then `P(1 000)` at 0. B starts at 8 193 with `dry = max(7 995, 8 194)`: `[A@8 193, U@8 194]`. Row T6.
- **Minor 2: the budget at exactly D.** The STOP leaves D−1, D or D+1 samples of a 200 000-sample command: `[U@198 802]`, `[U@200 000]`, `[U@199 999]`. Row T10.
  - The step between D−1 and D is today's convention, that a cut reports at its end. §8, item 4 gives an option that removes it.
- **Minor 3 (Opus) and Neon minor 2: three held commands, and the end of the budget.** `P(1 000)`, `P(30 000)`, `P(1 000 000)`, all at 0, then a STOP at 0: the third is cut at 66 560, giving `[U@66 560]`. Row T11.
- **Minor 4: a dropped packet is not charged to the budget.** A stale long command, with the STOP in the same tick as its drop: the cut lands 2 032 samples earlier than without the charge. Row T19.
- **Neon minor 3 (the stale comment at `:276`):** it goes away with the code.

## 6. Staging

- **Keep 2a-1 unchanged:**
  - the nine `Device` Replay calls, `FakeReplayConfig`, `LeftPlaying` and the faults;
  - the DRAM, records, uploads and fullness;
  - `check_play` and `check_record`;
  - the 128-entry queue and the drop check (UR-33d);
  - the tests that read no play timeline.
- **First, commit 2a-2 as it stands** (with the open findings recorded as superseded) on `work/8c-2a`. That way the swap's diff shows only the model, and the oracle is a committed state. This is the orchestrator's call.
- **Sub-step 2a-3, the swap:**
  1. The conventions of §4.2 and the table of §7 go into the test plan as rev 4. The plan has had its one re-check (§9 step 3), so the failing-first run and the sub-step review check them.
  2. Failing-first: write the table and the poll-insertion property, then run them against today's model. They should fail on T3–T6, T10, T11 (if it uses a short command) and T19. That run is the evidence.
  3. Replace `Cmd`/`report` (`:70-117`), the left-playing setup (`:181-206`), `stop_port`/`stale_at`/`pending`/`materialise` (`:210-304`), the `rp_play` decision (`:459-532`) and the accessors (`:569-592`). Move the helpers (`plays`, `span`, `last_play`, `time_ignored`) to the resolved view.
  4. Rows: retire RP2A-10–22, 39, 40, 42–44, 55, 56, 58–76, 80, 83, 85–93, 96–98, 101–106 and 108–110, re-anchoring any whose behaviour remains reachable. Add one row per guard (§7). Rows 41 and 100 (`replay_emitted`) are probably only re-anchored. The other rows stay: 01–09, 23–35, 38, 45–54, 57, 77–79, 81, 82, 84, 94, 95, 99 and 107, which include the rows in `replay.rs`, `device.rs` and `bundle.rs`.
  5. Rewrite UR-33b as the state machine it already describes, plus the §4.2 table.
- **Oracle:** these tests keep their expected values: rp2_08, 08b, 08c; rp2_09, 09b, 09c, 09e, 09f, 09h, 09i, 09j; rp2_19, 20, 20b, 21, 22, 23, 24, 24b, 25, 26, 26b; rp2_27, 27b, 27c, 27d, 28, 28b, 29, 32, 32b, 33; and every test that reads no timeline.
  - Expected to change: rp2_09d (the floor) and any test that pins an untimed start behind an EOB command. rp2_26 does not pin what follows a DRAM cut (it says so at `fake_replay.rs:1684`), so it stays. The failing-first run names the tests that change.
- **Sub-step 2a-4, fidelity:** the §8 items 1, 2 and 4 the orchestrator adopts. Each is one transition with its expectation changes listed. It stays inside 8c-2a so that 8c-2b starts on the final fake.

## 7. Tests that pin the rules

- **The table**: one test, whose rows give the rate, the timed operations (play / STOP / poll / advance), the expected report list `[(code, tick, port)]`, and the resolved spans with `dropped_first` and `time_ignored`. Rows:

  | Row | Case | Tests it replaces |
  |---|---|---|
  | T1 | chain abuts | rp2_08 |
  | T2 | refill at dry−1, dry, dry+1 | rp2_09, 09h, 09i |
  | T3 | M1 | |
  | T4 | M2-Opus | |
  | T5 | M2-Neon | |
  | T6 | Minor 1 | |
  | T7 | late on an idle radio at `at` = now, now+1 | rp2_27 |
  | T8 | late behind EOB at `at` = end, end+1 | rp2_27b |
  | T9 | STOP inside a long command, with and without EOB | rp2_21, 22 |
  | T10 | budget at D−1, D, D+1 | |
  | T11 | three held commands | |
  | T12 | STOP while waiting, with and without EOB | rp2_28, F8 |
  | T13 | STOP after a starvation | F11 |
  | T14 | play during a STOP's tail | rp2_32 |
  | T15 | #142 with and without the zero play | rp2_23, 24, 24b, 25 |
  | T16 | DRAM cut with a successor queued | rp2_26 |
  | T17 | two ports, reports at the same tick | rp2_19, 12b |
  | T18 | the queue overflows | rp2_12 |
  | T19 | the dropped packet charged | |
  | T20 | left playing at open | rp2_01 |

- **Poll insertion**: every row runs once as written and once with a poll after every operation and at every tick of its expected list, ±1. The concatenated poll results must be identical. T18 is exempt, because a poll changes what an overflowing queue drops, on the device too.
- **Rows**: one per transition guard.
  - The chain test `issue < dry`; the floor `start + 1`; `at <= c`; the ACK at `end + 1`; the start `end + 1` behind an EOB predecessor.
  - A command of ≤ 1 packet ends in `Idle`; `PolicyWait` is entered on a no-EOB end and left on an EOB end.
  - The STOP purge; cut-inclusive; the dropped packet's charge; the DRAM report surviving a successor.
  - Drop-oldest; ordering by tick then port.
  - The advance in each of the five entry points (killed by the property).
- **AGENTS §9 rehearsal**: for the 8c-3 hardware tests that compute their expectations from these conventions, this table is the FakeDevice rehearsal.

## 8. Found while checking (not in the reviews)

1. **The drop takes device time, and one late play gives 20 TimeErrors (F13).** This affects both models.
   - Today's fake streams a late or stale command's remainder from the TimeError tick and sends one TimeError (test plan U15 records both as model choices). Against B7, its start, end and an EOB command's ACK are therefore one packet early. S9's "record the radiated span" would be tested against a span that is shifted.
   - A Provider that must survive TimeErrors 2–20 of one late play (not STOP twice, not retire the next command) cannot be tested against one TimeError.
   - Recommendation for 2a-4: `Dropping` lasts `skip·ratio`, and it emits one TimeError per 2 032 master ticks of the dropped packet (20 at 10 MS/s, 1 at 200 MS/s). The per-tick count is INFERRED: the DUC is read as splitting an input packet into `ratio` radio packets.
   - At 1 MS/s that rule gives 200 TimeErrors, which would push older reports out of UHD's 128-entry queue (F7). This is INFERRED and needs an 8c-3 cell.
2. **D is a range (F9).** The fake's 66 560 sits inside it, so a Provider deadline test against the fake never meets the top (about 70 100 at 1 MS/s). Either make D settable in `FakeReplayConfig` for that test or take the top. Orchestrator's call.
3. **After a starvation, UR-33b puts the radio in `PolicyWait`; the source says `Idle`.** The Replay ends every command's last packet with `tlast` (F3), so a starvation underruns between packets (F6, `:370`). No bench row separates the two, because the zero close resets either way. Keep UR-33b's choice, which is the strict side for #142, until 8c-3 runs a timed play straight after a starvation, at 200 MS/s and one lower rate.
4. **A cut could report `early` like a starvation** (one formula for every no-EOB end). That would remove Minor 2's step: D−1, D and D+1 would give 198 802, 198 802 and 198 801, which is monotone.
   - Evidence: in item09 the two trials nearest 69 632 samples (the 4 096 grid B7 showed) reported 5.5 samples short at 1 MS/s and 35.9 samples short at 10 MS/s, against an `early` of 6.7 and 40.7 samples. The other trials are off the grid, so D and `early` cannot be separated there.
   - INFERRED. A 2a-4 candidate, with about five tests moving by `early`.
5. **(E)'s cross-check list.** The host radio (UR-33) and the Replay radio (UR-33b) both state three rules: the ACK at `end + 1`, late iff `>=`, and `PolicyWait` dropping through `tlast`. A bench finding on one is checked against the other. Add this to the 8c-3 checklist.

## 9. What stays INFERRED for the 8c-3 bench

- #142's mechanism (where the mid-packet cut comes from); whether a starvation or a DRAM cut leaves `PolicyWait` or `Idle`; what follows a DRAM cut.
- The true chaining margin. `early` was measured only at lease 0.2 s, length 4096 and three rates; other leases and rates use the nearest rate.
- Whether a play during a STOP's tail chains and cancels the STOP's UNDERFLOW (rp2_32).
- STOP depth:
  - whether a dropped packet uses the STOP budget;
  - D's distribution (the 4 096 grid in B7's continuous mode, off the grid in item09's lease mode);
  - whether a cut's UNDERFLOW comes `early` (§8, item 4).
- The radio's timing around an EOB:
  - the time check and the untimed start one tick after the ACK;
  - that a 1-packet EOB command dropped whole loses its ACK.
- The drop's device time, and the TimeError count, at rates other than 10 MS/s; whether 200 TimeErrors at 1 MS/s overflow the 128-entry queue.
- `ep0`'s buffer unit (65 536 samples).
- Why a late host burst is dropped whole while a late Replay play loses one packet (E).
- item09: the RX saw RF 0.47–1.55 ms after the STOP's UNDERFLOW at every rate, constant in time rather than in samples, about when the zero play is issued. The radio outputs its idle value outside TRANSMIT (F6), so what radiates there is unexplained. It bears on S8's record end, which is that UNDERFLOW.

## 10. Risks

- **A rewrite after four review rounds** puts code in front of reviewers that they have not seen. Mitigations: the swap keeps the oracle's expected values; the table and the poll-insertion property; and transitions that can be reviewed one at a time against `radio_tx_core.v`'s states.
- **Termination:** each event consumes a command or moves its port to a later instant. The left-playing end (`i64::MAX/4`) is never reached by a finite `now`. A debug assertion bounds the iterations per advance.
- **Helper churn** (about 40 `matches!` on `ReplayEvent::Play`), and **one more review round** ahead of 8c-2b.
- **Who decides:** all the conventions are internal, so the orchestrator decides them. The TimeError count and the top of D feed 8c-2b's Provider behaviour, so the orchestrator should list them at landing.

## 8c-2a — the three-strikes decision (orchestrator, 2026-12-09; owner told: internal design, no Fable — owner "ok" to the plan of Opus note → orchestrator decides → Sol/Neon review the test plan)

- Adopted: design-note.md's (A) — the FakeDevice Replay model becomes event-stepped per port (command FIFO, read-ahead as a sample budget, the radio's TX state), advanced event by event to `now` before every host call; a poll only drains. Rejected: (B), (C), (D), (E) for the note's reasons (§3).
- Mechanism: `planned-state-read-as-actual` (twelve review majors in 8c-2a, not issues); recorded in `plan/maintenance/failure-mechanisms.md` at the landing, with this note as its design note.
- Staging (note §6): 2a-2 committed as is (`bf12baeb`); **2a-3** the model swap (2a-2's timeline tests kept as the oracle except where the note's four convention changes move them, each named); **2a-4** the bench-fit items: discovery 1 (a late play drops packet by packet in device time, one TimeError per dropped packet — modelled in the `Dropping` state) and discovery 2 (the STOP depth D a range: the fake's depth configurable, a test at the measured top 70 177 for 8c-2b's deadline tests; the default stays 66 560); **2a-5** the C++ layer (formerly 2a-3).
- Discovery 3 (state after a starvation): follow the FPGA source (F6: between packets → Idle, inside a packet → PolicyWait), UR-33b corrected; on the 8c-3 bench list. Discoveries 4 (a STOP cut reported `early` before) and 5 (RF up to 1.55 ms after the STOP's UNDERFLOW): bench list only, no model change.
- Risky (§9): the boundary between the fake and the hardware. The implementer writes a test-plan delta for 2a-3 and 2a-4 (the transition table with expected report lists, run with and without inserted polls; the oracle tests kept and the ones that move; the rows retired, rewritten and new); Sol and Neon review it before code.
