<!-- Fable 5.2 (claude-fable-5-2), 2026-12-06 -->
# Phase 10 stage E design review (AGENTS §9 step 0)

Read-only on `~/local_work/Ez-SDRv4-p10` (work/p10, a527fd88). Nothing was built or run. Paths are relative to that checkout. "Draft" is `design.md`; "Q1–Q6" are `owner-decisions.md`.

**Verdict.** The Kernel leg (D1–D5: fused submit, per-Action bytes, release when the Provider has them, refusal at 1 GiB) is sound: I found no sequence in which it loses bytes or races Stop, repeat, a late move or a lost device. The trouble is in what Q5 did to D6: the draft's D6 text, its keeper trait, its P5/P6 principles and its sequences 11–14 were all written for "write at the end", and none of them survives a writer thread unchanged. Two blocking findings are there. Separately, the store itself can be removed (alternative A1), and one premise the owner accepted with Q1 is false under `hash`/`keep` (M1).

Counts: 2 blocking, 5 major, 9 minor.

## Blocking

**B1. Q5 makes a `deterministic` Run's Manifest depend on disk speed.** VERIFIED from the rules; owner's (it revises Q5).
- KC-45 writes `run.deterministic: true` for every Simulation Run (`design/06-kernel-coordinator.md:436`), RS-42 ties the claim to the class (`design/04-run-and-session.md:317`), and the draft's P5 and sequence 14 require `generated_waveforms` to be identical across two runs.
- Under Q5 a waveform is not kept when 256 MiB are "not yet written". That quantity is the writer thread's progress, which no rule of the Run determines. The draft rejected the writer thread for exactly this reason (D6 rejected 1).
- Sequence: Simulation, `keep`, a Reactor that pushes 400 distinct 1 MiB waveforms in one step (virtual time costs nothing, so the pushes are back to back). Run 1 on an idle SSD: all 400 kept. Run 2 with the disk busy: the queue reaches 256 MiB after about 256 pushes, `kept` has about 260 entries, `over_cap` about 140. Same Spec, profile, seed and inputs; both Manifests say `deterministic: true`; `generated_waveforms` differs.
- Fix (one branch, no new concept): in a stepped class the hand-over **waits** for room in the not-yet-written queue (after the admission lock is released); in a device-paced class it never waits (Q5 as decided). "TX never waits" is about host time, and in Simulation no transmit is delayed by a wait. The 4 GiB cap is then counted at acceptance, not at write completion, so in Simulation the kept set is again a function of admission order. A write failure stays environmental, as a capture file's is.
- If the owner prefers one behaviour in every class, the alternative is to state in RS-42/KL-53 that `generated_waveforms.kept` and `over_cap` are outside the determinism claim. That weakens what `deterministic` means; I do not recommend it.

**B2. Q5 has no end-of-Run protocol, so `kept` can name bytes that do not exist, and a failed or unfinished write is invisible.** VERIFIED against the draft and the code; the shape is the owner's, the protocol is internal.
- The draft's only keeper interface is the synchronous `keep(n, hash, bytes) -> Result<uri>` called at RS-6 step 5 (D6, §6). Q5 replaces when writes happen but not this interface, nor when an `ArtifactRef` enters `kept`, nor what the dedup set means after a failure. Three sequences:
  1. *A name without its bytes.* `keep`; 200 MiB are queued; `finish`. Step 5 runs under RS-8a's 5 s deadline and is abandoned when it exceeds it (`crates/ezsdr-kernel/src/run.rs:543-569`); 200 MiB in 5 s needs 40 MB/s sustained. The Manifest is then assembled without the step's result. If `kept` was filled at hand-over (the natural reading of "dedup by hash stays"), it names files that are absent or half written. In a Session the server exits right after the `finished` reply (`crates/ezsdr-server/src/lib.rs:510-518`, `.exiting()`), which kills the writer mid-file. The file is raw cf32 with no header, so a truncated `generated-<n>.cf32` looks whole, and its hash is not the `ArtifactRef`'s. This breaks the draft's P6 and Q6's "the file's hash is the BurstRecord's hash".
  2. *A failure nobody can see.* Burst 1 carries H and is queued; burst 2 carries H and is deduplicated; the write of H fails (disk full). Both `BurstRecord`s carry H; `kept` lacks H; `over_cap` is 0. "Counted and reported at the end" has no field: `over_cap` means the caps, and the draft's `CleanupFailure` was per waveform at step 5.
  3. *After the first failure.* The disk is full; every later distinct waveform is queued, fails, and is reported one by one, or not at all.
- Minimal rules:
  - `kept` lists exactly the waveforms whose file was complete when step 5 ended or was abandoned. The writer writes `generated-<n>.cf32.part` and renames it; the list is state the writer appends to after the rename, not the step's return value.
  - One count for everything not kept: rename `over_cap` to **`not_kept`** = admitted generated bursts whose waveform was not accepted for keeping (either cap), plus the bursts of waveforms accepted and then not written (failed, or unfinished at the cut). It needs a per-hash burst count only for waveforms accepted and not yet complete, which the 256 MiB cap bounds.
  - The first write failure stops keeping for the rest of the Run and is one `CleanupFailure { finalise_artifacts }` naming the waveform and the error; an unfinished queue at the cut is one more ("RS-44c: <k> kept waveforms were not written within <n> ms").
  - Both caps and the dedup set stay in the Kernel (constants and counters; the not-yet-written count falls when the keeper drops a guard). The runtime's keeper only writes. Otherwise each runtime re-implements the caps and `not_kept` means something different per runtime (the `radio-rule-implemented-twice` mechanism, one level up).

## Major

**M1. Q1's premise "reuse costs nothing in-process (a shared `Arc`)" is false under `hash` and `keep`.** VERIFIED from the draft (§10 question 1 against D5); owner premise.
- D5 hashes inside every `submit_generated`. The Kernel cannot know that two pushes carry the same `Arc`, so a component that repeats one 8 MiB response 100 times a second pays about 3 ms × 100 on the KC-46 data thread: a third of it. Under `count` the claim holds.
- A later Provider that uploads a waveform once and plays it by reference (an RFNoC Replay block in 8c; INFERRED, 8c is not designed) has the same problem in every mode: with no identity across Actions it re-uploads per burst unless it is promised the submitter's own `Arc` to compare by pointer.
- Fix: alternative A2 (an opaque Kernel waveform type that memoises its hash). It keeps Q1 exactly as decided, and makes its premise true.

**M2. The 1 GiB bound covers only the Kernel's leg; what the Provider booked is unbounded and holds a second copy.** VERIFIED for UHD, INFERRED for the size of the effect.
- UHD decodes every burst at receipt into its own `Vec<Vec<Iq>>` (`crates/ezsdr-radio-uhd/src/provider/control.rs:493-502, 653`) and keeps it until sent. I found no bound on bookings (search `MAX_BOOK|max_booked|bookings.len()|booked.*limit` over `crates/ezsdr-radio/src/staging.rs` and `design/07-radio-model.md`: no hit).
- Sequence: a Reactor answers 2 000 frames/s with a 16 kB waveform timed 60 s ahead. The control thread drains every 1 ms, so the store shows almost nothing in flight and never refuses; the Provider holds 60 s × 32 MB/s ≈ 1.9 GB. B3's "bounded" is met only for bursts near now.
- Not stage E's to fix (a booking bound is a radio rule, Vocabulary tier, possible after the freeze), but KL-53 must not say "bounded" without this, and D4's "steady state is about one waveform per queue" should be read as the Kernel's share only. File an issue for an RM bound on booked, unsent samples per stream, shared by both Providers.

**M3. Per-burst records are unbounded, and stage E leans on them harder.** VERIFIED for UHD (`design/18-uhd-radio.md:500`, and the 2026-11-17 Changes row: "a booked burst's record … never bounded"); INFERRED for Mock.
- Until Phase 10 bursts came from a schedule or an RPC client. A Reactor makes 7.2 M `BurstRecord`s an hour, each held as a `serde_json::Value` until the end and sent in the `finished` reply. This is the growth B3 removed from `inputs`, still present one section over. Q4 and `hash` add about 90 bytes to each record, and `hash` mode's whole value lives in that list.
- Outside E's scope, and it does not block the freeze (UR-30's bound is the Provider spec's). But the owner should know that `count` mode's "only a count" is true of `generated_waveforms` and not of the Manifest. Recommendation: an issue for a first-N bound on burst records (as UR-30 already has for intermediate parts), decided before a long hardware Run with a Reactor.

**M4. `keep` has a byte cap but no count cap: one file and one `ArtifactRef` per distinct waveform.** VERIFIED arithmetic; owner's (a limit).
- Phase 10's own exit case (a sequence-numbered PONG, every waveform distinct) at 16 kB and 2 000/s fills 4 GiB in about two minutes: 262 144 files in the Session directory, as many entries in `kept` (about 65 MB of Manifest JSON, pretty-printed by `write_manifest`, `crates/ezsdr-server/src/lib.rs:557-563`) and in the Kernel's dedup set. Shorter waveforms scale it up: at 800 bytes, 5.4 M files.
- Fix: a third constant, the number of kept waveforms (recommend 4 096; a constant can be raised after the freeze, the schema does not change). Rejected: one pack file with an index (it breaks Q6's "the file is the waveform, usable as an input").

**M5. Step 5's wait and the 256 MiB cap are coupled through RS-8a, and nothing says so.** VERIFIED (`run.rs:543-569`, 5 000 ms).
- Whatever is queued at the cut must reach the disk in 5 s or it is not kept (B2 rule 1). On a 40 MB/s disk a full queue always loses its tail, in every Run that ends while a Reactor is active. Either state it in KL-53 ("up to 256 MiB of the last kept waveforms may be missing; `not_kept` counts them"), or give step 5 its own deadline through the hook RS-8a already names (`CleanupOps::deadline_millis`). Recommend the KL text: lean, and the count is exact.

## Minor

1. **`InputStore::generated`** puts non-inputs behind the handle named for inputs, against the draft's own P1, and MA-5a's "read-only, keyed by content hash" stops describing it. A1 removes it.
2. **`BurstOpen` loses `Copy`** and the uhd-tx thread clones a 71-byte `String` per burst part. Carry the digest as `[u8; 32]` (a `Copy` type beside `ContentHash`) and build the string where the record is serialised (`crates/ezsdr-radio-uhd/src/provider/tx.rs:832-849`, which already allocates). `..burst_open` at `tx.rs:791` then keeps working, and site `tx.rs:797` is the only one that can forget the field; sequence 9 pins it.
3. **`size_bytes` on a generated reference is redundant** with the bytes, and a mismatch is a refusal the component can never see (N2). Let the Kernel set it as it sets `hash`; one refusal row fewer in KC-24.
4. **The hash is computed before step 1's frozen check**, so a Reactor that keeps answering during the orderly drain hashes waveforms that are refused. Check `frozen` first (no lock needed; the real check still runs under it).
5. **D8's "serialised only when not `count`"** would be the first skipped member in the Spec (`crates/ezsdr-kernel/src/spec.rs:767-776` has none), and RS-45 already gives one hash "whatever optional members its author spelled". Serialising it always makes the Manifest's `spec.body` state the mode in force, which D7 relies on ("the mode is in `spec`'s body"). The cost is that every existing Spec hash changes once; AGENTS §6 says that is no reason. Orchestrator's call.
6. **Q2's "a Policy may map it to abort"** maps the kind, not the check (RS-28, `design/04-run-and-session.md:211`). A Spec that aborts on a full store also aborts on the benign race F-1 was decided to survive (the clock ended a moment earlier, `ezsdr.target`). Say so in KL-53, or drop the sentence.
7. **The in-flight count charges a shared `Arc` once per push.** Eleven pushes of one 100 MiB `Arc` to a stalled Provider are refused at "1 GiB" while 100 MiB are held. Conservative; one line in RS-44b.
8. **A kept file does not say its channel count.** A reader derives it from a `BurstRecord` with the same hash (`size_bytes / (8 · waveform_len)`). One line in EA-13's text.
9. **A waveform a Provider refuses at receipt** (a non-finite sample, RM-13: `crates/ezsdr-radio/src/staging.rs:1717-1724`) is still kept and still counted in `admitted`. The draft says `kept` describes what was admitted; the KL should say it too, since "send it again as an input" will be refused again.

## Checked and found sound

- **Release against Stop, repeat, late moves, resumes, a lost device.** Both Providers read the bytes inside the handling of the Action, before their next `recv()`: UHD `control.rs:279-283` (the loop), `:493` (the read), `:653` (`Held.samples`, its own copy); Mock `crates/ezsdr-mock-radio/src/lib.rs:2554` (the loop), `:1703` (the read). Neither defers a `TxBurst`. A lost device drains and drops (`control.rs:280`, Mock `lib.rs:913`), which releases. Everything after receipt uses the Provider's copy.
- **The bound has no race**: check and insert are under the admission lock (`crates/ezsdr-kernel/src/coordinator/pipeline.rs:1275-1291`), releases only lower the count.
- **Simulation determinism of D3–D5**: ids, refusals at the bound and hashes depend only on the order of steps in a round.
- **Draft's counts**: 27 signatures in 13 files, 317 `.finish()` sites, four production `BurstOpen` sites (Mock `lib.rs:1878`; UHD `control.rs:649`, `tx.rs:791, 797`), E6 (`tx.rs:787, 832-849`), E8 (`crates/ezsdr-exec-native/src/lib.rs:296-310`), E9 (`coordinator/state.rs:72-80`). All as stated.
- **Python and Spec JSON** do not change: the schedule's template keeps `ArtifactRef`, and Python builds only that (`python/ezsdr/session.py:151`).
- **`session_spec` carries the policy**: `spec.policies = fragment.policies.clone()` (`crates/ezsdr-kernel/src/session.rs:554`).

## Better alternatives

**A1. No store: the bytes ride beside the Action in `Dispatched`.** Internal (orchestrator), but it changes MA-5a/MA-46 text before the freeze.
- `Dispatched` is `#[non_exhaustive]` (`crates/ezsdr-kernel/src/module_api.rs:916`). Add a field that is not part of the document (`#[serde(skip)]`): the generated waveform, present only for a generated `TxBurst`. A Provider uses it, or reads `inputs.get(hash)` for an input.
- What disappears: the map keyed by `ActionId`, the `held` slot in `Queue`, the store lock and its order, `InputStore::generated`/`waveform`, release paths (a), (b) and (c), the rule "copy before your next `recv()`", and sequences 2, 18 and half of 3. The bound becomes one counter: up at `push`, down when `recv` pops or `clear` drains. That is literally Q1's "releases at the Provider's receipt" and Q2's "not yet taken by their Provider".
- Plugin mapping: the inbound action stream's frame carries a body, as the submitter's request now does. With the draft's store, a proxy that reads ahead on the stream would release bytes before the remote Provider fetched them, so it would have to hold them anyway.
- Cost: `Dispatched` is no longer only a document (a round trip through JSON drops the bytes), and its derived `Debug` would print them; A2's type solves the second. It makes nothing impossible that the draft allows: in both, a Provider that wants the bytes later keeps the `Arc`.
- The draft rejected "bytes inside the Action" (RS-44, clones) and did not consider the envelope. RS-44 stays true: the Action and every schema are as in D1.

**A2. An opaque Kernel type for a generated waveform instead of `Arc<[u8]>` in the frozen signatures.** Orchestrator's; it changes what a component author writes, so list it at landing.
- `Waveform` (name open): cheap to clone, holds the bytes and a hash computed at most once (`OnceLock`), with a terse `Debug` and a pointer-identity test. `Out::push_generated(burst, &waveform)`, `ActionSubmitter::submit_generated(action, Waveform)`, A1's field.
- It fixes M1 (a reused waveform is hashed once), removes D1's "whatever hash the submitter wrote is replaced" (nobody but the Kernel can write it), gives a later Provider identity for upload-once, and leaves room behind the type for pooled storage without a signature change after the freeze (`Arc<[u8]>` forces one heap allocation per burst and can never come from HD-2's pool).
- Cost: one small type and its tests. A kept-alive memo is not a cache the Kernel owns: the component owns the value, so nothing is held past the component's own reference.

**A3. Stepped classes wait for the keeper** (B1's fix). Cost: a Simulation Run under `keep` runs at disk speed. It makes nothing impossible.

**A4. `not_kept` instead of `over_cap`** (B2's fix). Cost: the name no longer says why; the reason is in `cleanup_failures` when it is not a cap. It keeps the member at three fields.

Not better, considered: hashing on the writer thread under `keep` (the record would be written before its hash exists; the draft's D5 rejected 2 is right); a pack file (M4); moving the policy to the BindingProfile, where the other recording knobs live (`record_rows_per_kind`, RS-43's `ezsdr.capture`). The last is P10-3, decided; I note only that a debug rerun with `keep` has another Spec hash than the Run it repeats.

## What the choice makes impossible or costly after the freeze

- A generated waveform named by two Actions (decided, Q1). With A2 the cost of not having it is nil in-process; a Plugin Executor resends the bytes per burst.
- A component that learns its burst was refused (N2, unchanged). The refusal's cause is visible only as a count per check.
- Phase 11's PDU-to-waveform modulator works through this path at one admission, one heap allocation and (under `hash`) one hash per packet. The allocation-free path is link-fed TX, as planned.
- An external-process Executor (P10-6) is not blocked: its submit is a request with a body, and the hash is computed in the host.
- `generated_waveforms`' member names freeze. Decide `over_cap` or `not_kept` now.

## Owner questions (one at a time, in this order)

1. **Simulation under `keep` (B1).** Should a stepped Run wait for the writer, so that what is kept does not depend on the disk? *Recommendation: yes.* Otherwise `deterministic: true` Manifests differ in `kept`.
2. **What is not kept, and how a write failure shows (B2).** One count `not_kept` (renamed from `over_cap`) for the caps, failed writes and writes unfinished at the end; `kept` lists only complete files; the first failure stops keeping and is one cleanup failure in the Manifest. *Recommendation: yes.*
3. **A count cap on kept waveforms (M4).** At most 4 096 distinct waveforms, beside the two byte caps. *Recommendation: yes.* Without it two minutes of short answers leave 262 144 files and a 65 MB Manifest.
4. **The end of the Run under `keep` (M5).** Kept waveforms still queued when the Run ends have 5 s to reach the disk; the rest count in `not_kept`. *Recommendation: accept and say it in KL-53.* The alternative is a longer `finish`.
5. **Q1's premise (M1).** Reuse of one waveform is free only under `count`; under `hash`/`keep` each push is hashed again unless the API takes a waveform object that remembers its hash (A2). *Recommendation: A2; Q1 itself stands.*
6. **KL-53's wording on memory (M2, M3).** The 1 GiB bound is the Kernel's share; bursts a Provider has booked and the per-burst records are not bounded by this stage. *Recommendation: say so in KL-53 and file two issues; no change to stage E.*

Internal (the orchestrator's): A1; the digest type in `BurstOpen`; where the caps are counted; `.part` and rename; minors 1–5 and 7–9.

## Not checked

- Nothing was compiled or run; the `sha2` crate's speed is the draft's inference.
- Mock's burst records being unbounded (M3) and the absence of a booking bound in Mock (M2): inferred from UHD and the shared staging code.
- The hot payload's room for `ezsdr.generated`, the schema regeneration against #74, spec 18's prose on resumed parts, Python docs that list Manifest members.
- UHD's own send path (the draft's E1): not re-read; E2 and E3 were.
- Whether `Dispatched` is compared or round-tripped through JSON anywhere that A1's skipped field would surprise (six construction sites outside `module_api.rs`; not read one by one).

Model ID: claude-fable-5-2
