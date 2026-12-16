# #151 brief — one device burst names at most its first N joined Kernel bursts (UR-28) (2026-12-16)

Base `0c8d1880` (`work/i151`; design note `i151-design.md`, option C). Owner decision 2026-12-16 (issue #151): a device burst's reports name at most the first N joined Kernel bursts, N = the binding's `record_rows_per_kind` (default 1000); joins past N are not named and are counted in the new `stats.tx_late_unnamed`. Rejected: "+k joined" in one event. `mech:per-run-list-unbounded` (already counted; no new strike). Test plan: `i151-test-plan.md`. A patch checked against the plan: `~/.cache/ezsdr-fixes/i151/verified-sketch.patch` (all `ezsdr-radio-uhd` tests pass with it).

## Risk: not risky (AGENTS §9 step 1)
The `unacked` queue keeps its order and membership; `remember_part`, `retire`'s matching, `told`, `resumes_at`, `part`, the abandon and the resume paths stay as they are. The change only limits what one entry keeps and adds a counter. No deadline, identity, lifecycle, FFI or fake/hardware boundary changes. VERIFIED against the sketch's diff. Steps 2–3 may be skipped; the test plan is written anyway for the implementer.

## Sites (`crates/ezsdr-radio-uhd/src/provider/tx.rs`, line numbers at base)
- `PendingReport` `:144-158`: `joined: Vec<TimePoint>` `:148` now keeps at most N. Add `unnamed: i64`, the joins past N.
- `Reached` `:170-175`: add `unnamed: i64`.
- `remember_part` `:441-449`: the literal at `:448` gets `unnamed: 0`. It is the only place that builds an entry.
- `join_burst` `:451-458`, the only writer of `joined`: read `let limit = lock(&self.core.rec).rows_per_kind;` before `back_mut()`, then push while `joined.len() < limit`, else `unnamed += 1`. `part = false` stays on both branches. Callers `:849`, `:865`, `:907` hold no lock there (the `stat` calls next to them take `rec` alone), so this is a leaf lock. One lock per joined Kernel burst, the same cost as the `tx_bursts` stat.
- `retire` `:462-500`, the only reader: `:486` builds `targets` from head + `joined` (now at most N+1). Copy `unnamed: pending.unnamed` into `Reached`.
- `report`, `TimeError` arm `:1644-1675`: after the `for target in reached.targets` loop (`:1665-1667`), still inside the `tell` branch, add `self.core.stat("tx_late_unnamed", reached.unnamed);`. The `Underflow` arm (`:1619-1642`) and the `BurstAck` arm stay as they are: they never count.
- Not touched: `timeline_expired` `:1131` (sets `resumes_at` only), `:1546` (`unacked.clear()` on a reopen), the `debug_assert` at `:832`.

## How N reaches uhd-tx
`parse_binding` (`provider/mod.rs:317`) → `UhdRadio.record_rows` → `Core::new(.., record_rows, ..)` (`core.rs:947`) → `Records::with_limit(record_rows)` (`core.rs:996`). Add `pub rows_per_kind: usize` to `Records` (`provider/core/records.rs:72-84`), set in `with_limit` (`:93-136`). uhd-tx reads it through the `Arc<Core>` it already holds. Why `Records` and not a new `Core` field: unit tests set the bound with `*lock(&core.rec) = Records::with_limit(n)` (`mod.rs:2160`, `control.rs:1100,1226`), and the cap must follow it. No production path replaces `Records` (grep: no `Records::default`/`mem::take` outside tests).

## `stats.tx_late_unnamed` and the Manifest
- Declare it in `Records::with_limit`'s zero-initialised list (`records.rs:94-118`, after `"tx_gap_samples"`), so it is present at 0 from the start (owner decision 10, 2026-12-12). `Core::stat` (`core.rs:1148`) adds to it, and `Records::written` writes `stats` as it does today.
- Test snapshots: the `stats` snapshots in `tx/tests/e2b.rs` and `e3.rs` list every key, so each gains `tx_late_unnamed` at 0 (test plan, sed lines).
- Schema: none. Provider sections are free-form JSON under `ezsdr.radio.uhd.*`: no `schemas/*.json` names `stats` or any counter (grep), and `schema_freeze` is unaffected. No version bump, no `SCHEMA_CHANGELOG.md` entry. Python: `python/ezsdr/session.py` names only `tx_switches_*`/`tx_bursts`, so nothing to change.

## Operation sequences (expected outcomes)
1. Late start, k ≤ N joined: one `TIME_ERROR { late_at_device }` per Kernel burst (k+1), all with the same `late_by_ns`/`resumes_at`, exactly as today. `tx_late_unnamed` += 0. VERIFIED (unchanged path).
2. Late start, k > N: events for the head + first N joined, in send order. `tx_late_unnamed` += k−N. The abandon/resume and the `rejected` note are as today. Reachable only via (3) in practice (design note F5: a real late start names only bursts handed within ~`late_by + 10 ms`). INFERRED.
3. On-time long chain, ACK lost, then a later `TimeError` reaching it (F6): the played chain's head + first N are named late (KL-45 already allows naming a played burst), and the rest is counted. Entries kept during the chain: ≤ N. VERIFIED in unit form.
4. Underflow mid-chain: retires the entry silently (`told`), and nothing is counted. The resumed part / new device burst is a new entry whose joins start from 0. A later `TimeError` names nothing of the retired burst.
5. Several device bursts: each entry has its own N. One report that reaches two entries tells each and counts each one's rest.
6. Two channels: the second channel's `TimeError` finds `told` set and neither names nor counts. The counter moves once per device burst.
7. ACK: retires the entry and counts nothing.

## MockRadio parity
Mock emits no `late_at_device` and never underflows (`design/09-mock-radio.md:148`, `KNOWN_LIMITATIONS.md:267`; no emitter in `crates/ezsdr-mock-radio/src/lib.rs`). No parity test compares `stats` key sets (`crates/ezsdr-acceptance/tests/parity.rs` compares `segments` rows). Mock's `stats` already lacks UHD-only counters (`tx_resumes`, `tx_errors`, `tx_gap_samples`; `lib.rs:538`). So the counter is UHD-only and Mock is unchanged. VERIFIED (grep).

## Spec edits (`design/18-uhd-radio.md`, DA-1, no renumbering)
- UR-28 `:538`: after "one `TIME_ERROR { late_at_device }` for each Kernel burst it carries (the burst that started it and each burst that joined it, RM-15)", add: "of the bursts that joined it, the first N (`record_rows_per_kind`, UR-5) are named and the rest are counted in `stats.tx_late_unnamed`, so one device burst keeps at most N joined entries". `:539`'s "each that joined it" becomes "each joined one it names". The `*Test:*` list `:541-543` adds the five `i151_*` unit tests and the FakeDevice one.
- UR-30 `:612`: add `tx_late_unnamed` to the exact counters "present from the start at 0", with a gloss: "the Kernel bursts a late device burst carried past UR-28's N, not named". `:616`: "a drop the device reports is told by its event" gains "(past UR-28's N joined bursts, counted in `tx_late_unnamed`)". The test list `:620` `ur_30_the_sections_are_written` names the key.
- RM-11 (`design/07-radio-model.md:140`) is unchanged: it defines what `late_at_device` means and does not promise one event per dropped burst.
- Changes row: `| 2026-12-16 | UR-28, UR-30 | #151 (owner): a device burst's late report names its first Kernel burst and at most the first N (`record_rows_per_kind`) that joined it; the rest are counted in the new `stats.tx_late_unnamed` (present at 0); an entry keeps at most N joined bursts | [#151](…/issues/151), [i151-design](../plan/phase8/reviews/i151-design.md) |`.
- `rules.py --base 0c8d1880` must pass. No new rule ID.

## KNOWN_LIMITATIONS (same commit)
- KL-45 Symptom: after "names it once per Kernel burst it carried", add "(past `record_rows_per_kind` joined bursts, only the first N are named and the rest counted in `stats.tx_late_unnamed`)". Add the `i151_*` tests to Evidence.
- KL-46 Workaround: add `tx_late_unnamed` to the UHD Module's exact counters. No new KL entry; no Ceiling changes.

## Landing
Commit names #151 → `mech:per-run-list-unbounded` + ledger line (`plan/maintenance/failure-mechanisms.md:25`, #151 resolved by this note) (`land.sh`). Mutation rows I151-1…7 (test plan). Hardware tests: none affected (bench never joins past N).
