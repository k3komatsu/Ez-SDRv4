# 8b-2 — briefs (step brief, then the sub-step briefs 2a, 2b, 2c)

---- brief.md

# 8b-2 — N = 1 through a `Bundle` (lane 2) — phase A: test plan only

Design (decided; owner D-1…D-6, F1…F3): `plan/phase8b/01-device-bundle.md` (main), §1, §3.1, §3.2, §3.4 (naming), §3.9, §3.10, §4, §10, §13 (this is 8b-2). Decisions log `plan/phase8b/01-device-bundle-decisions.md`. 8b-1 (staged joins) is on main (a78e68e4).

Checkout: the worktree `<worktree>/` (a gate may be running on it: **read only**, and read `git show origin/main:<path>` for main's files). Never touch `<main tree>/` (lane 1). Work dir `~/.cache/ezsdr-fixes/2026-11-21-8b2/`.

**Risk: risky** (ownership across the FFI — the leaf `Device` trait gains two methods implemented on `UhdDevice` over the C API; the boundary between the FakeDevice and the hardware; a Manifest shape and a binding format users see). AGENTS §9 steps 2–3: phase A writes the test plan only; Sol reviews; phase B implements.

**Landing constraint**: 8b-2 lands **after the bench of 2026-11-30** — it changes the binding `args` form and the hardware tests' profiles, and `place_measurement.py` needs `hardware.rs` and four other paths unchanged between the bench commit and placement. Develop on a branch; nothing here blocks the bench.

## Scope of 8b-2 (N = 1 only; no N ≥ 2 opening, no source rules, no time-setting procedure — those are 8b-3/8b-4)
1. Binding `args`: a list of UHD device strings, one per device; N = 1 is a one-entry list; today's string form is refused with a reason that shows the list form (D-1). `clock_source`/`time_source` inside an element are refused (§3.1). Every profile, test binding, fixture, Python helper and bench configuration that uses the string form changes (list them all: grep `args` in crates/, python/, plan/phase8/tools/, bench scripts).
2. Leaf `Device` trait (UR-2): `time_last_pps()` and `set_time_next_pps(ticks)` with default bodies returning a "not on this device" `DeviceError`; `UhdDevice` implements them over `uhd_usrp_get_time_last_pps` / `uhd_usrp_set_time_next_pps` (`usrp.h` in UHD 4.10 — cite lines), FakeDevice implements them on its manual clock (§3.7's fake requirements: `set_time_next_pps` takes effect at the next whole second of the shared clock; faults "this handle's arm is one second late" and "no PPS on this handle" — may land here or in 8b-3; the plan says which).
3. `Bundle` (concrete type, §3.1 m0 (b)) implementing `Device`, passed concretely to `from_binding`, the Authority and `Core`; channel methods map an instance channel to (handle, channel); stream methods go to the stream's handle; per-device facts as `Bundle` methods (`serial(i)`, `time_now(i)`, `ref_locked(i)`, …) not leaked into the trait; the singular methods' meaning (m2: `master_clock_rate` equal on all handles else refused, `time_now` = handle 0, `describe` a list, `fidelity` the weakest, `host` one clock, `mark_lost`/`close_streams` to all). N = 1 goes through a one-element `Bundle` (M4: one path).
4. Manifest (D-5, debt #5): the `device` section becomes a list of per-device rows (serial, subdev spec, sources, rate check, time check); `DEVICE_LOST`'s message and the loss and `CLOCK_LOST` `timing` rows name the device (`unknown` when not known — §3.4: the four call sites that know the device; `Bundle` remembers the handle that last returned `lost: true`; a panic is `unknown`); `rx_segment`'s `channels` becomes a list (debt #5, `plan/phase8/52-phase8-end-review.md` row 5). Schemas regenerated, `schema_freeze` green; Python client readers of these sections updated.
5. N = 1 behaviour unchanged otherwise: §3.10 — today's tests and the `impl Device` wrappers pass; the differential rig (VH-8) runs the `Bundle`-wrapped N = 1 against today's expectations.

## Sequences the plan must cover (expected results)
- A binding with a string `args` → refused at connect with the list-form reason; `[ "addr=…" ]` → connects as today.
- An element with `clock_source=` inside → refused (reason names the selector's per-timekeeper list).
- `Bundle` of one: every hot-path call reaches handle 0 with the same arguments as today (table test over the trait's methods); `master_clock_rate`, `describe`, `fidelity`, `host` as m2 says.
- Loss at each of the ten `device_lost` call sites (§2.1: control.rs ×3, rx.rs ×2, tx.rs, core.rs ×3, mod.rs panic) → one `DEVICE_LOST`, message naming device 0 where the site knows it or via `Bundle`'s last-lost handle, `unknown` for the panic; the `timing` row likewise.
- `CLOCK_LOST` names the device.
- Manifest: `device` is a one-row list with the fields D-5 lists; `rx_segment.channels` is a list; old Manifest readers (Python, acceptance tests) updated; a Manifest of the old shape is refused or migrated per invariant 39 (say which, cite the rule).
- `time_last_pps`/`set_time_next_pps` on FakeDevice: the set takes effect at the next whole second of the manual clock; on UhdDevice: an FFI test of the call shapes (error handling, the handle's mutex) — `#[ignore]` hardware tests get a FakeDevice rehearsal per AGENTS §9 "Hardware tests and bench values".
- An audit table (AGENTS §9 step 1) of hardware tests whose expectations come from the binding or the Manifest shape.

## Deliverable
`~/.cache/ezsdr-fixes/2026-11-21-8b2/test-plan.md`: a proposed split into sub-steps that each leave the tree green (e.g. 8b-2a trait + Bundle of one, no visible change; 8b-2b binding list form; 8b-2c Manifest rows + naming + debt #5), and per sub-step: each sequence's test (new/changed), rig, assertion, observation, the wrong behaviour that fails it, timing dependence, mutation rows planned (Rust token anchors, smallest unique text); every spec sentence to change (design/18 UR-2, UR-5, UR-6, UR-29, UR-30 and the device section's rules; design/16 for the binding if it states it; design/07 RM-28 if touched; schemas) with draft text in rule format (AGENTS §2); VERIFIED/INFERRED for each UHD fact with sources; KNOWN_LIMITATIONS impact (the KL texts in §10 are for 8b-4, not here unless one applies at N = 1). Read only. If you build to check a fact: `CARGO_TARGET_DIR=~/.cache/cargo-target/Ez-SDRv4-review CARGO_INCREMENTAL=0`, temp files on /tmp.

Report (Japanese, short): the plan's path, the sub-step split, sequences added, open questions (user-visible ones flagged for the owner).

---- brief-2a.md

# 8b-2a — the leaf PPS methods and the `Bundle` (no user-visible change) — Sonnet writes production, DeepSeek writes tests

Worktree `<worktree>/`, branch `work/8b2` (from main 9317e99e). Do not commit, stash, push, reset or switch branch. Never touch `<main tree>/` (lane 1). Work dir `~/.cache/ezsdr-fixes/2026-11-21-8b2/`. 8b-2 lands after the 2026-11-30 bench; this sub-step ends with a local commit by the orchestrator.

Read, in order: `brief.md`, `plan-decisions.md`, `test-plan.md` (v2; **sub-step 2a only**), `sol.md`, `recheck-dispositions.md` (binding amendments: M1 `..e`, M2 `publish_loss` structure, Q7 exact assertion, m1, m2, m5, m6, m7, m8, Terra's minors). 2b and 2c wait for owner decisions; do none of them.

## Division of work (owner 2026-11-20)
1. **You (Sonnet) write the production code and spec text yourself**: the two leaf trait methods with default bodies (UR-2), `UhdDevice` over the C API with the control mutex held through the call and the error-text read, FakeDevice's PPS on its manual clock (m2's rules), the concrete `Bundle` (N = 1 `Bundle::one`; two-leaf construction for unit tests only), its routing and aggregates (A12/A13; m7's singular methods error on a two-handle bundle), `DeviceError.device` stamping and the `..e` rule (M1), `publish_loss` as the single reader of `error.device` (M2; only the three explicit-index sites), control's per-handle `ref_locked(i)` (m1), passing `Bundle` concretely to `from_binding`, the Authority and `Core`; `describe_of(0)` keeps the Manifest unchanged. Spec drafts for UR-2 (and any 2a rule the plan lists) in rule format. `cargo check --workspace --all-targets` and the `--features uhd` check (rdev) green before step 2.
2. **Then Go DeepSeek writes the tests** of 2a from the plan (A1–A18 with the amendments; the mechanical updates of the ~40 test-only `device_lost` callers and the `DeviceError` literals), the mutation rows (Rust token anchors, smallest unique text, maintenance list), and runs the checks. One DeepSeek task at a time; you never edit the tree while it runs. Tasks `ds-<n>-task.md`, logs `ds-<n>.log` in the work dir; a task file must not start with `---`. Launch: `cd <worktree>/ && setsid nohup opencode2 run --standalone -m "opencode-go/deepseek-v4.1-flash#max" --auto "$(cat <task file>)" > <log> 2>&1 < /dev/null &`; real PID via `pgrep -n -f 'deepseek-v4.1-flash#max'` and check `/proc/<PID>/cwd` is the n111 worktree (lane 1 may run its own DeepSeek in the main tree — never wait on or kill that one); wait with `timeout 590 tail --pid=<PID> -f /dev/null` (Bash tool timeout 600000), repeat until it exits.
3. **You review DeepSeek's tests** with `~/.cache/ezsdr-fixes/tools/sonnet-review-adversarial.md`; send back at most twice; fix small things yourself.
4. Failing-first for the tests the plan says fail on the old code (key line per test).

## Checks before reporting
`cargo fmt --all`; `cargo clippy --workspace --all-targets -- -D warnings`; `plan/maintenance/tools/remote/rdev.py -- cargo clippy -p ezsdr-radio-uhd --features uhd --all-targets -- -D warnings`; the ffi/uhd tests (A6–A9, A18) via rdev with `--features uhd`; `cargo test --workspace`; timing-dependent tests 20 times; `python3 plan/maintenance/tools/rules.py --base 9317e99e`; every new/touched row via `REMOTE_SSH="ssh -o BatchMode=yes" PYTHONDONTWRITEBYTECODE=1 ~/.cache/ezsdr-fixes/tools/simq python3 plan/maintenance/tools/remote/remote_mutate.py maintenance sim02:2,sim03:2 <ids>` (simq may wait on lane 1). All rows killed.

Rules: mutation rows only via `remote_mutate.py` under `simq`; never `mutate.py` locally; build output never in the tree; temp files on /tmp; **kill by PID only, never `pkill -f`**; chmod 644 new files. Do not touch `plan/maintenance/failure-mechanisms.md` or `KNOWN_LIMITATIONS.md`.

Report (Japanese, short): diff stat; production lines you wrote vs test/row lines DeepSeek wrote; DeepSeek rounds and send-backs; failing-first lines; rows and outcomes; spec rules changed; deviations; open questions.

---- brief-2b.md

# 8b-2b — the binding's device lists (user-visible) — Sonnet writes production, DeepSeek writes tests

Worktree `<worktree>/`, branch `work/8b2` (8b-2a committed locally as 265f5cba on 9317e99e). Do not commit, stash, push, reset or switch branch. Never touch `<main tree>/` (main tree). Work dir `~/.cache/ezsdr-fixes/2026-11-21-8b2/`. 8b-2 lands after the 2026-11-30 bench.

Read: `brief.md`, `test-plan.md` (v2; **sub-step 2b**: B1–B9), `plan-decisions.md` (**the owner's decisions of 2026-11-21 at its end bind**), `recheck-dispositions.md` (m3, m4 for 2b), `for-later-steps.md` (the 8b-2b item: the ~24 forwarding test doubles must forward the PPS methods).

## Scope (owner decisions 2 and 4; D-1, D-4)
1. The UHD binding's selector: `args`, `clock_source` and `time_source` are lists, one element per device (N = 1: one-element lists). A string in any of the three is refused with a reason that names the key and shows the list form; an `args` element holding `clock_source=`/`time_source=` (split on `,`, split on `=`, trim, exact key) is refused naming the key and pointing to the per-device lists; an empty list, a non-string element, or more than one element is refused ("one device for now" until 8b-4); all before any device is opened (pure `args_list`/`args_one`-style checks on the server path and in `from_binding`); the `clock_source`/`time_source` lists must have the same length as `args`. EA-7's "one USRP per Run" text unchanged.
2. Every place that writes or reads these selector values changes: in-module selectors, test bindings (`fake.rs` ~70, `common/mod.rs`, `x3xx.rs`, `parity.rs`, `rig.rs`, `protocol.rs`), Python helpers/examples/tests, `plan/phase8/tools/*` bench scripts and profiles, `place_measurement.py` if it reads the selector, design/16 EA-7 and design/18 UR-3/4/5/6/7 text, schemas if the selector is schema'd (regenerate; `schema_freeze` green). Grep all three keys across crates/, python/, plan/phase8/tools/, bench/ scripts.
3. The Authority (`authority.rs` ~338–360) takes the sources from the one-element lists (N = 1 behaviour unchanged: `epoch`, `set_sources`, the lock-failure text).
4. `mod.rs` ~341: the Manifest section keeps today's shape until 2c (write the element string, not the list) — m4.
5. One `Bundle` per open shared by the Provider and the Authority (`Arc::ptr_eq` in B2).
6. The ~24 forwarding test doubles forward `time_last_pps`/`set_time_next_pps` (for-later-steps).

## Division of work
You write production, spec and the Python/tool changes yourself; then Go DeepSeek writes the tests B1–B9 (plus the source-list cases: string `clock_source`, length mismatch) and the mechanical binding edits in tests, and the mutation rows; you review its tests with `~/.cache/ezsdr-fixes/tools/sonnet-review-adversarial.md` (≤ 2 send-backs). DeepSeek launch/wait exactly as brief-2a.md says (PID-checked, cwd the n111 worktree; never touch lane 1's process).

## Checks
`cargo fmt --all`; clippy (normal + rdev `--features uhd`); `cargo test --workspace`; the Python suite (`PYTHONDONTWRITEBYTECODE=1`, venv `~/.cache/ezsdr-venv`, `EZSDR_SERVER` from this tree) since bindings and texts change; `rules.py --base 9317e99e`; new/touched rows via simq + remote_mutate.py. Kill by PID only. chmod 644 new files. Do not touch failure-mechanisms.md or KNOWN_LIMITATIONS.md.

Report (Japanese, short): diff stat; your lines vs DeepSeek's; DeepSeek rounds/send-backs; the exact new refusal texts (the owner sees them); every file changed outside crates/ (Python, tools, bench); rows; deviations; open questions.

---- brief-2c.md

# 8b-2c — the Manifest's per-device rows and the device name in loss reports — Sonnet alone (no DeepSeek)

Worktree `<worktree>/`, branch `work/8b2` (8b-2a = 265f5cba, 8b-2b = b7cef962, both local commits). Do not commit, stash, push, reset or switch branch. Never touch `<main tree>/` (main tree). Work dir `~/.cache/ezsdr-fixes/2026-11-21-8b2/`. 8b-2 lands after the 2026-11-30 bench; touching `hardware.rs` on this branch is fine.

**Implementer mode for this sub-step (owner 2026-11-21, a comparison): you write production, spec AND tests and mutation rows yourself. Do not launch DeepSeek or any other model.** No self-review round (the orchestrator's Terra + Opus review follows).

Read: `brief.md`, `test-plan.md` (v2; **§6 sub-step 2c: C1–C9, the P-C* rows, the audit rows for `hardware.rs` in §7**), `plan-decisions.md` (**the owner's decisions of 2026-11-21 at its end bind and override the test plan where they differ**), `recheck-dispositions.md`, `for-later-steps.md` (the 8b-2c item: end-to-end naming tests per explicit loss site and per `publish_loss` class), plan/phase8b/01-device-bundle.md §13.

## Scope
1. The Manifest `device` section becomes a list of per-device rows from `Bundle::describe()` (N = 1: one row), each row keeps every field of the leaf's describe and adds `sources {clock_source, time_source}` (the values actually set) and `time_check: null` (owner decision 3: key present, null until 8b-3). `rates_checked` is written into row 0 at cleanup (C2: `as_object_mut()` silently skips on an array — assert the key exists).
2. `rx_segment` timing rows: `channels` becomes the list of instance channel indices (owner decision 1), not a count.
3. `DEVICE_LOST`: the message begins `device <i>: ` when the loss carries an index, `device unknown: ` otherwise (panic). The `device_lost` timing row's `device` is the index, or **`null` when unknown** (owner decision 3 — this overrides C4a's `"unknown"`). C4: one test per explicit loss site and per `publish_loss` class, end to end (event + row + message), N = 1; C4a the panic; C4b the two-leaf late publication.
4. `CLOCK_LOST`: one `clock_lost` timing row `{what, device, at}` per transition (C6), bounded like `device_lost` (C7). Event payload unchanged.
5. C8 re-pins; C9: the hardware tests that read `rx_segment` or print DEVICE_LOST (`hardware.rs`, per test-plan §7) change to the new shape, each with its FakeDevice rehearsal booking the same boundary.
6. Spec text: design/18 UR-27/29/30 (and any other rule the shapes make false), indented `*Test:*` lines naming real tests; *Changes* row. The Python client or any tool that reads `rx_segment.channels`, the `device` section or the DEVICE_LOST text: grep crates/, python/, plan/phase8/tools/, plan/maintenance/tools/ and fix every reader (bench tools that copy rows included). Schemas if the Manifest section is schema'd (regenerate; `schema_freeze` green).
7. Mutation rows for P-C1…P-C9 (Rust token anchors; smallest unique text), killer test named in each row.

## Test quality (use ~/.cache/ezsdr-fixes/tools/sonnet-review-adversarial.md on your own tests)
Per test: the smallest wrong change it must catch, failing on the named assertion (not a timeout); the assertion proving it reached the named site. No new wall-clock-dependent tests (manual clock).

## Checks
`cargo fmt --all`; clippy (normal + `python3 plan/maintenance/tools/remote/rdev.py -- cargo clippy … --features uhd` for the uhd crate); `cargo test --workspace` locally; the Python suite (`PYTHONDONTWRITEBYTECODE=1`, venv `~/.cache/ezsdr-venv`, `EZSDR_SERVER` from this tree); `rules.py --base 9317e99e`; new/touched rows via `REMOTE_SSH="ssh -o BatchMode=yes" PYTHONDONTWRITEBYTECODE=1 ~/.cache/ezsdr-fixes/tools/simq python3 plan/maintenance/tools/remote/remote_mutate.py <lists> sim02:4,sim03:4 <ids>` (foreground, wait). Never `mutate.py` locally. Kill by PID only, never `pkill -f`. Temp files on /tmp. chmod 644 new files. Do not touch failure-mechanisms.md or KNOWN_LIMITATIONS.md.

Report (Japanese, short): diff stat (prod / test / spec lines separately); every user-visible shape change with an example (Manifest device row JSON, rx_segment row, DEVICE_LOST message, clock_lost row); every reader outside crates/ changed; rows and result; deviations from the plan; open questions.
