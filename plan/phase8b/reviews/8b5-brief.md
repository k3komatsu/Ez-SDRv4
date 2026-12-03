# 8b-5 — briefs (phase A test plan, phase B 8b-5a, 8b-5b), verbatim except local paths

---- brief.md

# 8b-5 — MockRadio over several devices — phase A: test plan only

Main tree `~/local_work/Ez-SDRv4` at `main` (7d84bd95). **Phase A is read only**: write nothing in any tree; never touch `~/local_work/Ez-SDRv4-n73` (lane 2) or `v3/`. Work dir ``; write `test-plan.md` there. If you build to check a fact, use `python3 plan/maintenance/tools/remote/rdev.py -- cargo …` or `CARGO_TARGET_DIR=~/.cache/cargo-target/Ez-SDRv4-review CARGO_INCREMENTAL=0`, temp files on /tmp. No commits.

**Risk: risky** (AGENTS §9 step 1: it moves the boundary between the Mock and the hardware it stands for). Steps 2–3 apply: you write the test plan, Sol reviews it, then phase B implements 8b-5a and 8b-5b as two sub-steps of one step, landed as one squashed commit.

## Read first
- `design.md` (whole) — the decided design, option C. Its "Owner decisions" Q1–Q5 are settled; do not reopen them.
- `fable-review.md` and `fable-dispositions.md` — adopted: m1 (UHD side sets `clock_source`/`time_source` `["internal","external"]`), m2 (sequences trimmed), m3 (new S12), m5 (MR-2's spec text names `devices`; refusal texts unchanged).
- Code: `crates/ezsdr-radio/src/channels.rs` (`from_selector_with`, `Description::violations`, `:149` comment, `:619-624`), `crates/ezsdr-mock-radio/src/` (selector parsing, `mock_radio.rs:449-452`), `crates/ezsdr-radio/tests/channels.rs`, `crates/ezsdr-acceptance/tests/x3xx.rs` (`:70-77`), `crates/ezsdr-radio-uhd/src/bundle.rs` (`Bundle::new`), `crates/ezsdr-radio-uhd/src/provider/devices.rs:88-111` (D-4), `crates/ezsdr-radio-uhd/tests/fake.rs:6834-6902`, `crates/ezsdr-server/tests/protocol.rs:2497-2507` (EA-7d).
- Spec: `design/09-mock-radio.md` (MR-2, M1, §8), `design/07-radio-model.md` RM-28/31/32/39, the SB-23 rule, `design/16-easy-api.md` EA-7d, KNOWN_LIMITATIONS KL-14/15/16. Rule format: AGENTS §2.

## Sequences (8b-5a)
S1, S2, S3, S4, S5 and S6 as `design.md` §8 states them, plus:
- **S12** `devices: 2`, `rx: ["1:A:ubx:0"]` only (device 0 named by no element): admitted, as the UHD Module admits it (`fake.rs:6902`).
S7–S11 are dropped (Fable m2: they pass on a one-device layout or repeat shared `channels.rs` tests); say in one line per dropped sequence which existing test covers it.

## 8b-5b (tests only)
The N = 2 differential Mock vs `UhdRadio::from_binding(…, Bundle::new([fake, fake]))` in `crates/ezsdr-acceptance/tests/x3xx.rs`, per design §8 and m1; and the Mock twin of EA-7d. Check by reading (or a read-only build) that the two-fake `from_binding` needs no Authority; if it does, say so.

## The plan must give
For each sequence: the test (file, name), what it asserts, how it observes it, and the wrong implementation that fails it. Mutation rows (design §8's three plus any you add) with Rust token anchors (`old`, optional `old2`, matching once through `plan/maintenance/tools/anchor.py`) and their killing test. The `design/` and KNOWN_LIMITATIONS text the step makes false (design §8 list: RM-28, MR-2, M1, spec 09 §8, SB-23, the `channels.rs:149` comment; KL-16 and KL-14 lines are the orchestrator's, from the owner — list only what they must say). Report in under 30 lines; open questions at the end.

---- brief-b-5a.md

# 8b-5 — phase B, sub-step 8b-5a (the `devices` key, the parser call, the Mock tests, the spec text)

Main tree `~/local_work/Ez-SDRv4`, branch `work/8b5` (from main `7d84bd95`). You may edit only this tree. Never touch `~/local_work/Ez-SDRv4-n73` (lane 2 is implementing there), `v3/`, or `.cargo/`. Build output already goes outside the tree. Temp files on /tmp. Kill by PID only. No commits (the orchestrator commits after the sub-step review). Run `cargo fmt --all` before you report.

## Read first (in ``)
`design.md` (with Owner decisions Q1–Q5, m4, m6 — settled), `brief.md` (phase A), `test-plan.md` (v2), `plan-dispositions.md`, `recheck-dispositions.md` (R1–R3: fold into the plan, v3, top table), `fable-dispositions.md`.

## Do (8b-5a only; 8b-5b's differential, Session test and EA-7d reference are the next sub-step)
1. Fold R1–R3 into the plan (R1 belongs to 8b-5b; record it there).
2. Write the 8b-5a tests from the plan; see the new ones fail on today's code for the stated reason (S2, S3, S4, S12, S5, S6, S3b, `devices: 1` equivalence, the same-device pair, the S10/S11 strengthenings).
3. Implement: the `devices` selector key on the Mock `x3xx` binding (1..=64, default 1, refused under `ideal`), passed to `channels::from_selector_with`; nothing else in the Mock learns about devices.
4. Spec text in rule format (AGENTS §2): RM-28, MR-2 (names the key; fix its closing sentence), MR-6 item 4, M1, spec 09 §8, SB-23, the `channels.rs:149` and `mock_radio.rs:449` comments; *Changes* rows. KNOWN_LIMITATIONS: add to KL-16 the two owner-approved lines (design.md Q3 draft and m4) and to KL-14 the owner-approved sentence (Q5 draft) with the workaround as m6 states it and a Status naming issue #130. Copy the owner texts verbatim.
5. Mutation rows N8B5-1…6 in `plan/maintenance/tools/mutations.json`; each `old`/`old2` matches once through `plan/maintenance/tools/anchor.py` after formatting; P16 still matches. Do not run them.
6. `python3 plan/maintenance/tools/rules.py --base 7d84bd95` passes; `cargo test -p ezsdr-radio -p ezsdr-mock-radio -p ezsdr-acceptance`, then `cargo clippy --workspace --all-targets` and `cargo test --workspace` once at the end (prefer `python3 plan/maintenance/tools/remote/rdev.py -- <cmd>` to keep the shared host quiet).

Self-review waived (orchestrator: the Opus + Terra sub-step review follows).

## Report (Japanese, under 30 lines)
Files changed; tests (name → plan id) and their results with counts; rows; spec and KL edits; deviations from the plan with reasons; open questions.

---- brief-b-5b.md

# 8b-5 — phase B, sub-step 8b-5b (tests only + EA-7d reference)

Same tree, branch and rules as brief-b-5a.md (main tree, branch work/8b5, 8b-5a committed as 76618f07; no commits; fmt; never touch Ez-SDRv4-n73).

Do, from test-plan.md v3's 8b-5b part (with recheck-dispositions R1 folded in):
1. The N = 2 differential in `crates/ezsdr-acceptance/tests/x3xx.rs`: Mock `devices: 2` vs `UhdRadio::from_binding(…, FakeDevice::bundle_on(…))` with `clock_source`/`time_source` `["internal","external"]`; expected keys/reasons and applied values (not only equality), presence of every compared capability, RM-31 on device 1 slot A, the CBX-on-device-1 numbering case, S12 with a fresh device-1 UBX fake (R1), `link_gbps` `[1,10]` and `[10,1]` with the 100000000 cap, UHD refusing `devices`.
2. The positive N = 2 Session test (Arbitrary root `sim.run_start`, the count and layout in `manifest.binding.body`, no Mock `device` section).
3. The Mock twin of EA-7d in `crates/ezsdr-server/tests/protocol.rs` (the four optional list keys removed; exact Validate-stage RM-39 assertions); the EA-7d *Test:* reference in `design/16-easy-api.md`.
4. Mutation rows only if the plan names any for 8b-5b; a new test that should kill an 8b-5a row is noted in the report.
5. `cargo test -p ezsdr-acceptance -p ezsdr-server`, clippy, `cargo fmt --all --check`, `rules.py --base 7d84bd95`, then `cargo test --workspace` once — **save its full output to /tmp/8b5b-workspace.txt** so a failure can be named.

Report (under 20 lines): tests (name → plan id) and results with counts; any fixture that correct code refused and how you resolved it; deviations; open questions.
