# #122 — step-0 design draft: a declared Spec run on hardware from Python

Design agent (AGENTS.md §9 step 0), read only, 2026-12-04. Base: main `a283d22f`. The server and Kernel code is identical on `work/n129` and `main`
(`git diff HEAD main --stat -- crates/ezsdr-server crates/ezsdr-kernel` is empty); Python, spec 16 and KNOWN_LIMITATIONS are cited from `main:` where
they differ. Not yet reviewed. Every evidence claim is VERIFIED (path:line or URL) or INFERRED.

## 0. Recommendation

**(B) A top-level Spec Run in a server process of its own.** Python gains `ezsdr.run(spec, profile=None, inputs=(), duration=None, *, server=None,
runs_dir=None) -> RunResult`. The protocol gains one request, `run`, which a server accepts *instead of* `connect`. The server runs the Spec through the
Kernel's existing `start_spec_run`, owns the device for that Run only, answers `ran { manifest, path }`, serves `read` of the Run's artifacts, and exits at
`finish` or at the end of its input. No Kernel, Vocabulary or Module change. `Session.run` (child Runs) stays Simulation-only: KC-37a and KG-12 are
unchanged. The hand-over (A) and a device kept open across serial Runs (C) stay later options, and (B) blocks neither.

## 1. What exists

- The Kernel already runs top-level Spec Runs in the device-paced classes: `start_spec_run` (`crates/ezsdr-kernel/src/coordinator/mod.rs:457-459`, Lease
  `attached`, KC-35). It is pinned by `kg_05_a_device_paced_spec_run_runs_to_its_horizon` and `…_ends_at_its_scheduled_stop`
  (`crates/ezsdr-kernel/tests/device_paced.rs:1214, 1226`). On the FakeDevice it is pinned by `uhd_59_*`, and `uhd_59_one_spec_mock_and_uhd_profiles`
  (`crates/ezsdr-acceptance/tests/uhd.rs:197-214`) runs one Spec document, byte for byte, under the Mock and the UHD profile. On an X310 it ran at Phase 7
  bench B3 and B4 (`crates/ezsdr-radio-uhd/tests/hardware.rs:111-131`), which passed (`plan/phase7/00-overview.md:368`). VERIFIED.
- No frontend reaches it. `grep -rn start_spec_run crates/ezsdr-server` finds 0 lines, and `grep -n '^def run' python/ezsdr/*.py` finds 0. VERIFIED.
- The server serves one Session per process, and every request except `hello` and `connect` needs that Session (`crates/ezsdr-server/src/lib.rs:194-254`).
  In a device-paced Session, `run_child` hands the Kernel `catalogue::empty_assembly()` (`lib.rs:388-393`), and the Kernel refuses the child with KC-37a's
  reason (`crates/ezsdr-kernel/src/coordinator/pipeline.rs:1165-1167`). VERIFIED.
- Python's `connect()` spawns one server per Session (`python/ezsdr/_client.py:65-76`; through `EZSDR_SERVER` it can be an ssh wrapper, `handoff.md:43`).
  `RunResult` reads its artifacts through the Session that made it (`main:python/ezsdr/session.py:692-712`). VERIFIED.

## 2. The user-facing contract (B)

```python
import ezsdr
spec = build_experiment(gain_db=10.0)              # a declared ExperimentSpec: Vocabulary keys only (EA-18)
with ezsdr.run(spec, duration=0.02) as result:     # the server's default profile: MockRadio, or EZSDR_PROFILE's X310
    y = result.capture("rec")                      # numpy, as Rx.capture returns (EA-17, EA-17c)
    print(result.termination, result.path)         # the Run's own Manifest, kind "spec", no parent
```
The same lines run on MockRadio and on an X310. Only the profile differs: `EZSDR_PROFILE` on the server's host (EA-9), or `profile=` naming a
document without `feed` (SB-22g). That is §59's claim: change the binding, not the application logic. A sweep is a Python loop of `ezsdr.run`. Passing
`runs_dir=` to each call puts its Runs under one directory.

- **Arguments** are those of `Session.run`, plus `connect`'s `server=` and `runs_dir=`. `duration` is read as in EA-16 *Seconds* and counted from the
  Run's T0. The server needs `duration` or a scheduled `Stop {}` (EA-14's rule, shared). Without `profile`, the server uses its default profile (EA-9:
  `Config.default_profile`, or the built-in one) with every `feed` removed, which is EA-14/S6's derivation (`without_feeds`, `lib.rs:652-662`).
- **What comes back** is a `RunResult` with these members:
  - `manifest`, the dict, and `path`, the server-host path `<runs_dir>/session-<pid>-<n>/manifest.json`;
  - `termination`;
  - `entry`, which is `None` because there is no parent log;
  - `capture(output)`, the output's own capture (HD-10; `CaptureGap` per EA-17c);
  - `read(artifact) -> bytes` and `pieces(artifact)`.

  The result owns its server until `close()` or the end of the `with` block. `close()` sends `finish`, then waits for the exit (killing the server after
  30 s), so that the next `ezsdr.run` can claim the device. `close()` never raises, because the Manifest is already in hand.
- **Captures are files** in the profile's Sink `dir`, read through `read`. The server holds no capture memory for this Run, as for a child
  (EA-7e; note 53 D9, `plan/phase8/53-capture-in-memory.md:17, 110`). They therefore work over ssh unchanged.
- **What the user cannot do:**
  - steer a running Spec Run: there are no Session verbs, because `submit` on a Spec Run is `NotSession` (KC-28, `design/06-kernel-coordinator.md:346-347`). It ends only at its horizon, at its
    scheduled `Stop {}`, by its Policy, or when its client leaves (Ctrl-C ends it orderly as `Stopped { client_disconnect }`);
  - run it on a device that another server process holds, a Session's or another run's (§6 E1);
  - share a device time base with an earlier Session or an earlier run: each open sets the device time again (UR-7), and Runs relate only through
    their UTC relations (KL-31);
  - use `Session.run` on hardware, which is still `Rejected` with KC-37a's reason;
  - use in-memory captures;
  - give a PPS-absolute start: a Spec's schedule is made of offsets from T0 (KL-26).
- **How errors and refusals appear:**

| Situation | Appears as |
|---|---|
| A bad argument (a negative or non-finite duration, a wrong type) | `ValueError` or `TypeError` before the server is spawned (EA-16 *Seconds*) |
| No server binary | `Error` naming `cargo build -p ezsdr-server` (A8, `main:design/16-easy-api.md:280`) |
| No Run can exist: a document that does not parse; an unknown Module; no `duration` and no `Stop {}`; an oversize duration; the device does not open (claimed by another process, two failed reference locks, a UR-5 selector refusal) | `ServerError` of kind `refused`, with the Kernel's, EA-7's or UHD's text. No `RunResult` and no Manifest; `ezsdr.run` closes its server before it raises (the server itself would accept another `run`, principle 2) |
| Input sizes that do not add up | `ProtocolError` (EA-14's rule) |
| The Run existed and failed at validate, plan, prepare or arm, or its Policy ended it (`DEVICE_LOST`, …) | A `RunResult` whose `termination` says how; the Manifest is written. Nothing is raised, as with `Session.run`; `capture()` raises `Error` naming the termination when the output wrote nothing |
| Ctrl-C or another exception while the Run is awaited | The Run ends `Stopped { client_disconnect }`, its Manifest is written on the server's host, and the exception propagates (EA-16 *An interrupted call*); there is no `RunResult` |

## 3. Alternatives

| | What | Cost (Kernel / Vocabulary and Module / server / Python) | Verdict |
|---|---|---|---|
| **A** | Hand the parent's device to the child: quiesce the parent's streams, run the child on the same open device, give it back (`plan/phase7/00-overview.md:68, 150`) | **Kernel:** KC-37a's class check goes (`pipeline.rs:1165-1167`). KC-37a's "the parent's time does not advance while the child runs" (`design/06-kernel-coordinator.md:412`) is false when the parent's root is the device's clock. The parent's data thread keeps stepping its Sinks, draining its Policy and checking its Lease during the child (KC-46), so the parent needs a suspended state (RS-2) or rules that freeze it. A Provider has no call to give a device up and take it back within one Run (MA-7's lifecycle runs once, `design/05-module-api.md:149`): a role-trait change before the freeze. **Module:** UR-5's serial registry refuses a second live instance (`crates/ezsdr-radio-uhd/src/provider/mod.rs:154-183`). `DeviceAuthority::new` sets the device time (UR-7, `design/18-uhd-radio.md:217`), which would move the parent's root under its booked Actions and SampleClocks, so it needs a constructor that adopts the running time. The parent's resume reopens its streamers and re-applies its values (UR-12, UR-25), and a rate change on a held streamer is not bench-confirmed (EA-16's `sample_rate` row: "it waits for the bench", `main:design/16-easy-api.md:122`). **Mock:** whatever the hand-over refuses (a parent stream still running, say), MockRadio must refuse too (§65 #35), so simulation children change. **Server:** it builds the child on the parent's `Bundle` (`catalogue.rs:132`, `lib.rs:388-393`). **Python:** none | Rejected now. Every §9 risk trigger applies: a lifecycle, ownership across the FFI, and fake against hardware. It needs a Kernel concept for a need that B meets with none. Its practical gain, no reopen per run, is also reachable through C without a Kernel concept. Keep it as the later answer if users need Spec children and Session actions on one device time base |
| **B** | A top-level Spec Run, one per server process (§0, §2) | **Kernel:** 0. **Server:** `protocol.rs`: `Request::Run`, and `Response::Ran.entry` becomes optional (schemas regenerated, EA-6). `lib.rs`: a `Server::run` that shares `run_child`'s body split, its duration and Stop checks and its drive (`lib.rs:369-425, 647-662`); readable artifacts from the Manifest as at `lib.rs:430-438`; `finish` after `ran`; the Spec Run's handle kept in the server while it runs, so that `Drop for Server` writes its Manifest (`lib.rs:500-506`). The catalogue is unchanged (`assemble(…, None)`, EA-7e). **Python:** `run()`; a `RunResult` that may own its connection; the artifact readers (`read`, `_read_into`, `_read_capture`, `pieces`, `main:python/ezsdr/session.py:750-790, 970-990`) moved into one base that Session and the result share, with no copy | **Chosen.** It reuses a Kernel entry already tested on an X310 (§1). Each Run owns its device for its whole life, which is the owner's rule for separate devices (`plan/phase8b/01-device-bundle.md:408-423`) and keeps a device lost in one run out of the next (§6 E7) |
| **C** | One server runs several Spec Runs one after another and keeps the device open between them (`ezsdr.runner()`) | **Kernel:** 0. **Server:** `run` becomes repeatable. A device cache sits across Runs around `Config.open_device` (`lib.rs:59-73`). Every later run must be refused after a loss: a kept device (UR-29) stays in UHD's per-process cache, so a re-open in the same process would hand the lost device back (§6 E2, E7). Each Run still sets the time and the sources (UR-7). **Python:** a runner object | Deferred. It optimises B, and its need is the per-run open cost (§6 E5). S4 measures that cost first |
| **D** | Spec-in-Session: admit the Spec's schedule into the Session's log as timed Actions | Not a Run: no Manifest of its own (§50). The Spec's resources, outputs and values are structure and start values that a live Session cannot take (RS-4, KL-35) | Rejected |
| **E** | On hardware, `Session.run` closes the Session, runs B in the same process, and reconnects | The Session ends without its client leaving (RS-23), its repeats stop, every child costs two opens, and the Session's id changes | Rejected |
| **F** | A "Spec Session" (a Session whose Spec is declared), or deleting child Runs in favour of B | A new Run kind, or a Kernel verb removed (`RunChild`, Vision §3): a Kernel change for nothing that B lacks. Deleting children loses RS-25a's per-child Manifests and seeds in simulation, which the brief forbids | Rejected |

Shapes rejected inside B: (B2) a server CLI mode `ezsdr-server --spec f.json`. Over ssh the Spec and profile would have to be files on the server's
host, and artifacts come back through the protocol anyway. (B3) Reusing `run_child` before `connect` to mean a top-level Run. That gives one request two
meanings that differ in Lease, RS-25a's checks, the log entry and `run.parent`.

## 4. Principles that decide the cases

1. **One device, one owning process.** A device belongs to one Run's server process for that Run's whole life. Across processes, UHD's claim refuses a
   second owner (E1). Within one process, UR-5's serial registry does (E3). Nothing hands a live device from one Run to another: refusal over hand-over.
2. **One server, one top-level Run.** A server runs one Session, with its Simulation children, or one Spec Run, never both and never two. `connect` and
   `run` are each valid after `hello` until one of them succeeds. A `refused` request may be retried, and every other request after `ran` is `protocol`,
   except `read` and `finish`.
3. **Manifest identity.** A top-level Spec Run's Manifest is its own: `run.kind` is `spec`, `parent` is `None`, the Lease is `attached` (KC-35, KC-45),
   and the file is `manifest.json` in the server's directory. Children keep `run.parent` and appear in their parent's `run.children` (KC-37a). The same
   Spec document under two profiles has one `spec.hash`, so Mock and X310 Runs are comparable (RS-45, §50).
4. **Child or top-level.** A child is a Session's simulated sub-Run, judged by its parent's runtime checks and under its parent's Lease (RS-25,
   RS-25a). A top-level Run is the portable form, judged by its own profile's checks, `radio.rf_envelope` among them (RS-17's one check set,
   `design/04-run-and-session.md:176`). The envelope comes from the same default profile that `connect` uses, so it is no weaker than a Session's.
   `profile=` lets a client choose an envelope, as `connect(profile=)` already does (EA-4).
5. **Stop and Lease.** A Spec Run ends only at its horizon, at a scheduled `Stop {}`, by its Policy, or when its client leaves (EA-15's watch:
   the disconnect signal, KC-36). If its handle is dropped while it is live, its radios still stop (KC-46c, `coordinator/mod.rs:635-643`).
6. **An open interactive Session is never touched.** `ezsdr.run` on the device a Session holds is refused at the claim, before any register write
   (E8). On other devices both run, under KL-51's caveat for daisy-chained references. In simulation both always run, independently.
7. **Everything crosses the protocol.** The Spec travels in the frame, the inputs in the body, and the artifacts come back through `read`, so ssh
   carrying stdio works unchanged (E10).

## 5. Check against existing promises

| Promise | Effect of B |
|---|---|
| EA-1 | "drives one Session" becomes "drives one Session or one Spec Run" |
| EA-4 | The table gains `run { spec, profile?, inputs, duration_ns? }` → `ran { manifest, path }`, and `ran.entry` becomes optional. The order rule is principle 2 |
| EA-5 | `refused` also covers a `run` refused before a Run exists |
| EA-6 | `request_frame.v1.json` and `reply_frame.v1.json` are regenerated (a shape change, pre-freeze) |
| EA-7e | `run` also passes no store |
| EA-8 | The same directory, `session-<pid>-<n>`; the Spec Run's Manifest is `manifest.json` (D6) |
| EA-9 | `run` without a profile uses the default profile with its feeds removed |
| EA-13 | `read` also serves the artifacts of the Spec Run's Manifest |
| EA-14 | Unchanged in behaviour. Its body split, its duration and Stop checks and its drive are shared with `run` |
| EA-15 | An input that ends during a `run` ends the Run (`client_disconnect`) and writes its Manifest; `finish` after `ran` replies `finished` and exits; `Drop` writes a live Spec Run's Manifest |
| EA-16 | `ezsdr.run`; `RunResult.read`, `pieces` and `close`, and the context manager |
| EA-17c | Applies to `RunResult.capture` unchanged |
| EA-18 | Unchanged: `ezsdr.run` names no Module |
| EA-19 | Unchanged unless D7 |
| KC-1, KC-35, KC-37, KC-37a (its Ceiling included), KC-45, KC-46c | Unchanged. KG-12 and T14 (`plan/phase7/00-overview.md:150`) are unchanged; the hand-over is still deferred, now with B recorded as the hardware path |
| RS-1, RS-12, RS-23, RS-25, RS-25a, RS-45 | Unchanged. RS-25a's simulation children do not regress: `ea_14_*`, `v58_09_a_reactor_runs_in_a_child_run_of_a_session` and `test_v54_a_sweep_of_child_runs` pin them |
| Vision §65 #37 ("is a Run (a Session) with a Manifest and an action log", `design/vision/11-boundaries-invariants-and-roadmap.md:152`) | Read literally, an Easy API Spec Run has no action log. RS-1 (`design/04-run-and-session.md:105`) already gives the action log to Sessions only; D2 aligns #37 with it |
| Vision §3, §54 (`sdr.run(spec)` opens a child Run, `09-provenance-validation-and-ownership.md:156`) | Still true. §54 gains one sentence for `ezsdr.run` (D2) |
| KL-24 | Rewritten. Child Runs stay Simulation-only; the workaround becomes `ezsdr.run`, with its costs (one device open per run, refused while another process holds the device). The NX-4 and NX-7 parts are unchanged |
| KL-1 | *When* adds `ezsdr.run`: each run opens the device, and UR-5i's reopen applies |
| KL-51 | *When* adds Spec Runs: each `ezsdr.run` on a daisy-chain source disturbs another Session's followers, once per run |
| KL-2, KL-49 | Unchanged. A lost device stays claimed until its server exits, and the next `ezsdr.run` waits for that |
| KL-43 | Applies unchanged. Case (d) also covers an interrupted `ezsdr.run`, whose Manifest is only on the server's host |
| KL-52 | Unchanged: a Spec Run holds no capture memory |

## 6. Hardware and UHD evidence

| # | Claim | Status and source |
|---|---|---|
| E1 | Another process cannot open a device that one process holds. The X300 claim is keyed by the process hash; `try_to_claim` waits 2 s, then `"Failed to claim device"`; the destructor releases the claim | VERIFIED, UHD v4.10.0.0: `host/lib/usrp/x300/x300_claim.hpp:20`, `x300_claim.cpp:26-51, 60-76`, `x300_impl.cpp:254-256, 410-420`, read through `gh api repos/EttusResearch/uhd/contents/…?ref=v4.10.0.0`. Also `plan/phase8b/01-device-bundle.md` §2.2 |
| E2 | Within one process, UHD's `device::make` returns the existing device for the same address while a reference to it lives. A child that opened the parent's `args` would get the parent's object, with no refusal, so T14's "UHD refuses or the two fight" resolves to the fight | VERIFIED, v4.10.0.0 `host/lib/device.cpp:185-241` (`hash_to_device`, `:225-233`) |
| E3 | The UHD Module refuses a second live instance on one serial in a process | VERIFIED: `crates/ezsdr-radio-uhd/src/provider/mod.rs:154-183`; UR-5's test `ur_05_a_second_binding_of_one_serial_is_refused` (`crates/ezsdr-radio-uhd/tests/fake.rs:6917`) |
| E4 | Each Authority construction sets the device's sources and its time: an `internal` time source at once, an external PPS at one edge in up to 3 attempts. Each Run therefore gets a new root and epoch | VERIFIED: UR-7 and UR-7a–UR-7f (`design/18-uhd-radio.md:217-257`). The edge setting passed 10 of 10 on two X300s (KL-6, `KNOWN_LIMITATIONS.md:58`; `bench/2026-12-02-8b3`) |
| E5 | An open costs seconds and sometimes fails to lock: whole short bench tests took 4.5–24.6 s, and about 4 % of opens on the internal reference fail, which UR-5i's single reopen covers | VERIFIED as recorded in KL-1 (`KNOWN_LIMITATIONS.md:18-19`; `plan/phase7/bench-results.md:803, 1244, 1505`). A sweep's total, N × the open, is INFERRED arithmetic. That a reopen *in one process* locks is INFERRED (KL-1 *Status*) |
| E6 | Top-level device-paced Spec Runs work on an X310 | VERIFIED: bench B3 and B4 passed (`plan/phase7/00-overview.md:368`; `hardware.rs:111-131`) |
| E7 | A lost device is never freed and is kept until the process exits; a process that exits with a kept, unreachable device aborts after its Manifests are written; every device stays claimed until then | VERIFIED: UR-29 (`design/18-uhd-radio.md:480-481`), KL-2, KL-49. INFERRED: how soon the next process can claim after such an abort (the firmware's claim expiry was not read) |
| E8 | A failed claim happens before the second process writes the clock and PPS registers, so the holder is not disturbed | The order is VERIFIED: the claim is at `x300_impl.cpp:252-256`, the mb controller at `:363` (it writes the register defaults, device-bundle §2.2) and `init_prop_tree` at `:374`. Non-disturbance is INFERRED: the transport set-up before the claim was not read, and two concurrent Sessions have never run (device-bundle, appendix) |
| E9 | A device closed cleanly can be opened again in the same process (only C needs this) | VERIFIED: B5 opens three times in one process (`hardware.rs:135-139`, `usrp()` at `:30-37`) and passed. INFERRED: that each earlier device had been freed, rather than handed back from UHD's cache (E2) |
| E10 | Remote use: `EZSDR_SERVER` names an `ssh -T` wrapper, and a dropped ssh ends the transmit | VERIFIED: `handoff.md:43` (bench of 2026-11-09, C1–C3 PASS); `_client.py:65-76` |
| E11 | A clean Run's end releases the device in the server: the handle owns the Provider and the Authority, and a thread that `stop` could not join is left detached (UR-16, `design/18-uhd-radio.md:320-321`) and keeps its reference | INFERRED from the ownership. In B, the server's exit at `close()` settles it either way |

## 7. What the choice makes impossible or harder later

- **Irreversible:** nothing. There is no Kernel or Kernel-schema change; one protocol request and one Python function are added, pre-freeze.
- **Committed meanings:**
  - "One top-level Run per server process". C widens it later; `ezsdr.run` keeps one server per call, so user code does not change.
  - "A `RunResult` may own a server".
  - "`run` replaces `connect`, never follows it".
- **Lost while only B exists:**
  - A hardware sweep is N independent Runs: N Manifests with no parent record, N device opens (E5), and N chances to disturb daisy-chained Sessions
    (KL-51).
  - Runs share no device time base, with each other or with a Session (E4; only UTC, KL-31).
  - An interactive set-up, such as a calibration done in a Session, cannot be followed by Spec Runs on the same open device.
  - Code written as `with connect() as sdr: sdr.run(spec)` does not port to hardware. `ezsdr.run` is the portable form.
- **Not made harder:**
  - A still needs exactly what it needs today, and KC-37a's Ceiling stays true.
  - C reuses `run` and `RunResult`.
  - A later capture memory for top-level Runs, if remote users want file-less Spec captures, is additive (an argument to `run`, `assemble(…, Some(store))`).

## 8. Staging (one step, `#122`, risky: it adds a server-level Run lifecycle and its departure path)

| Sub-step | Content | Tests (the brief's sequences; existing tests stay green) |
|---|---|---|
| **S1 server** | `Request::Run` and `Ran.entry: Option`, with schemas regenerated. `Server::run`, with the helpers shared with `run_child`; the order rule of principle 2; readable artifacts; `finish` after `ran`; the watch during the Run; `Drop` writes a live Spec Run's Manifest. Spec 16: EA-1, EA-4, EA-5, EA-7e, EA-8, EA-9, EA-13, EA-14, EA-15 | (1) `hello → run` on the default profile (Mock) → `ran`: kind `spec`, no parent, the binding without feeds → `read` of the capture → `finish` → the same Manifest, exit 0. (2) The same Spec on the FakeDevice → `HardwareInLoop`, equal `spec.hash`, the capture at the requested index (as `uhd_59_receive_capture_starts_at_the_requested_index`). (3) `connect`→`run`, `run`→`connect`, `run`→`run`, `submit` after `ran` → each `protocol`. (4) No duration and no `Stop {}` → `refused`, and the opener is never called. (5) An opener that fails ("Failed to claim device") → `refused` naming it, no Manifest, retry allowed. (6) The input ends mid-run (`serve_watched`) → `client_disconnect` Manifest written, `EndOfInput`. (7) `ea_14_a_child_of_a_device_paced_session_opens_no_device` and every `ea_14_*` stay unchanged. The server's 28 mutation rows in `lib.rs` must still match exactly once after the helpers move |
| **S2 Python** | `ezsdr.run`; the owning `RunResult` (`close`, `with`, `read`, `pieces`); the shared artifact readers; the export. Spec 16: EA-16 | Mocked connection: the request's shape, `duration_ns` as `Session.run` rounds it, `close` sends `finish` and waits for the exit, `refused` → `ServerError` with the process exited. Real server: a Spec run on the default profile and its capture; `KeyboardInterrupt` → the server exits and a `client_disconnect` Manifest is on disk. `test_v54_a_sweep_of_child_runs` stays unchanged |
| **S3 records** | KL-24, KL-1, KL-51 (D8). Vision #37 and §54 (D2; a row in the index's revision table). `sweep.py` and EA-19 (D7). Handoff. The landing names #122 with `mech: none — a missing entry point (enhancement), not a defect` (AGENTS §6) | `rules.py`; `test_ea_19_the_examples_run` |
| **S4 bench** (owner-scheduled) | Through the binary with `EZSDR_PROFILE`: one receive-only `ezsdr.run` on an X310 and the same Spec on Mock (equal `spec.hash`, the capture at its index, the run's wall time recorded for C); and `ezsdr.run` while a Session holds the device → `refused` with UHD's claim text, the Session unaffected (closes E8's INFERRED). There is no transmit, so no attenuator step is needed; a TX Spec added later needs the owner's attenuator check | `bench/<date>-n122/` per AGENTS §9 |

S1 and S2 each leave the tree green: S1 is server-only, and the Python client does not send `run` until S2.

## 9. Owner decisions (one per line, recommendation first)

- **D1 Direction:** B (`ezsdr.run`, a top-level Spec Run in its own server process), with child Runs Simulation-only as today, and A and C recorded as later options. *Recommend B.*
- **D2 Vision wording:** #37 becomes "Every interaction with the runtime is a Run with a Manifest — a Spec Run, or a Session (the Easy API's interactive form), whose Manifest also carries its action log" (as RS-1 already says), and §54 gains "`ezsdr.run(spec)` runs a Spec as a Run of its own, on MockRadio or a USRP alike". *Recommend yes.*
- **D3 Python form:** `ezsdr.run(spec, profile=None, inputs=(), duration=None, *, server=None, runs_dir=None) -> RunResult`, where the result owns its server until `close()` or `with`, and gains `read` and `pieces`. *Recommend yes.*
- **D4 Errors:** no Run → `ServerError` (`refused`, or `protocol` for the sizes) and no result. A Run that ended badly → a `RunResult` with its termination, never raised, as with `Session.run`. Ctrl-C → `client_disconnect`, Manifest on the server's host only. *Recommend yes.*
- **D5 Captures:** a top-level Spec Run's captures are files read through `read` (no capture memory), as a child's are (note 53 D9). *Recommend yes; memory for Spec Runs is additive later.*
- **D6 Directory:** keep `session-<pid>-<n>` for a Spec Run too (`run.kind` tells the kind), rather than a second naming rule `run-<pid>-<n>`. *Recommend keep.*
- **D7 Example:** `python/examples/sweep.py` uses `ezsdr.run`, so it runs on an X310 through `EZSDR_PROFILE`; the child form stays pinned by `test_v54_a_sweep_of_child_runs`; EA-19 follows. *Recommend yes.*
- **D8 KNOWN_LIMITATIONS:** rewrite KL-24 (child Runs Simulation-only; on hardware use `ezsdr.run`, at one device open per run, refused while another process holds the device) and extend KL-1's and KL-51's *When*. *Recommend yes.*

## Appendix: searches run

- `grep -rn start_spec_run crates/ezsdr-server` finds 0 lines. `grep -n '^def run' python/ezsdr/*.py` finds 0. `grep -rn "start_spec_run" crates/ | grep -v ezsdr-kernel/src`:
  files `crates/ezsdr-acceptance/tests/{governance,reactive,v58}.rs` and `tests/support/mod.rs`, `crates/ezsdr-kernel/tests/{coordinator,device_paced}.rs` and `kernel_surface_allow.txt`, `crates/ezsdr-radio-uhd/tests/common/run.rs` and `tests/README.md` (`grep -rln`).
- UHD v4.10.0.0 files fetched with `gh api "repos/EttusResearch/uhd/contents/<path>?ref=v4.10.0.0" -H 'Accept: application/vnd.github.raw'`:
  `host/lib/device.cpp`, `host/lib/usrp/x300/{x300_claim.cpp,x300_claim.hpp,x300_impl.cpp}`. The three `.cpp` files are byte-identical to the 8b-4 copies
  in `/tmp/uhd8b4`.
- Not read: the X300 firmware's claim expiry (E7), and `eth_manager`'s set-up before the claim (E8).

## Orchestrator log
- 2026-12-04: D1 decided by the owner — direction B (`ezsdr.run`, a top-level Spec Run in its own server process; child Runs Simulation-only; A and C recorded as later options). Next: Fable 5.2 adversarial review of B (fable-review.md), then D2–D8 with the owner one at a time.
- 2026-12-04: Fable review (fable-review.md) adjudicated by the orchestrator. Adopted (internal, "decided by the orchestrator"): X1 — a refused `run` exits its server and both documents are parsed before the device opens (M2); the device's release before `ran` is pinned by a FakeDevice test, `RunResult` gets a `weakref.finalize`, and a claim refusal gets one Python hint line (M1); every exception path waits for the server's exit (m2); a `Stop {}`-only device-paced Run is a required S1 test and the top-level drive does not discard its result (m3); no `finish` after `ran` — `close()` is `Connection.close()` (m4); no handle kept in `Server` (m5); a response of its own instead of an optional `Ran.entry` (m6); S4 records open/run/close wall times separately (n5); X2 (`open_run`) recorded beside A and C. The pre-existing `connect` retry hole (M2's last line) gets an issue. Owner points remaining, one at a time, with Fable's changes folded in: D2 (§54 only, #37 untouched), D3 (ownership text), D4 (+refused ends the server, interrupt results only on the server host, `duration` end is `Stopped { client }`), D5, D6, D7 (S4 runs `sweep.py` itself), D8 (no lost-device-claim sentence; KL-43 gains the interrupt case).
- 2026-12-04: D2 decided by the owner — §54 gains one sentence ("`ezsdr.run(spec)` is the Experiment API's entry from Python: it runs a Spec as a Run of its own, on MockRadio or a USRP alike"); invariant #37 is not touched in this step.
- 2026-12-04: D3 decided by the owner — `ezsdr.run(spec, profile=None, inputs=(), duration=None, *, server=None, runs_dir=None) -> RunResult`; the result holds its server connection (not the device: released before `ran`, pinned by a test), gains `read`, `pieces`, `close` and `with`, a `weakref.finalize`, a claim-refusal hint line; examples use `with`; EA-16 says a `duration` end is `Stopped { client }`.
- 2026-12-04: D4 decided by the owner — the error table as put (argument errors before spawn; no Run → `ServerError` `refused` and the server exits; a Run that ended badly → `RunResult` with its termination, not raised; Ctrl-C → `client_disconnect`, Python waits for the server's exit before re-raising, results only on the server host, said in EA-16 and KL-43 (d)); X2 `open_run` recorded as a later option.
- 2026-12-04: D5 decided by the owner — a top-level Spec Run's captures are files in the profile's Sink `dir`, read through `read`; no capture memory (memory later is additive).
- 2026-12-04: D6 decided by the owner — keep `session-<pid>-<n>` for a Spec Run too (`run.kind` tells the kind).
- 2026-12-04: D7 decided by the owner — `python/examples/sweep.py` uses `ezsdr.run`; EA-19 follows; S4 runs `sweep.py` itself on the X310 (receive only; three opens, lock failures recorded).
- 2026-12-04: D8 decided by the owner — KL-24 (Symptom: a Session's `run(spec, …)`, drop "sweep.py cannot run there"; Workaround leads with `ezsdr.run`: one device open per call, KL-1, refused while another process holds the device, captures as files in the Sink's `dir`), KL-1 When (each `ezsdr.run` opens the device), KL-51 When (each `ezsdr.run` on a chain counts as one Session), KL-43 (d) + When (an interrupted `ezsdr.run` returns no RunResult; Manifest and captures stay under `runs_dir`; `duration` bounds a long Run). No sentence on a lost device blocking the next run (unverified, Fable m7).
- 2026-12-04: owner — a `run` profile with a `feed` is refused before the open (SB-22g checked pre-open for top-level runs only).
- 2026-12-04: owner — a child `RunResult` (Session.run) also has `read`, `pieces`, `close` and `with`; its `close()` does nothing (the server is the Session's); EA-16 says so in one sentence.
- 2026-12-04: owner ok — KL-24 text as in s3-kl-drafts.md.
- 2026-12-04: owner ok — KL-1 When sentence as in s3-kl-drafts.md.
- 2026-12-04: owner ok — KL-51 When sentence as in s3-kl-drafts.md.
- 2026-12-04: owner ok — KL-43 (d), When (d) and the ssh Workaround sentence as in s3-kl-drafts.md.
- 2026-12-04: owner — after Sol M2 (a lost device is kept until the process exits, UR-29), D3's promise is qualified in EA-16: the device is released before the reply unless it was lost during the Run; closing the result ends its server and frees it. No behaviour change.
