# An omitted event still marks its artifact (A32): design

| Field | Value |
|---|---|
| Status | direction accepted by the owner 2026-12-27; this mechanism is the orchestrator's, rewritten after the first reviews by Astra and Neon (both FAIL on the mechanism, §8); built |
| Findings | A32 in [prefreeze-findings.md](reviews/prefreeze-findings.md), KL-48 |
| Rules | RS-30, RS-34a, KC-31 |

## 1. What is wrong

A counter row delivers N bodies (1 000 by default) and omits the rest (RS-34a). An omitted `mark_artifact` event leaves no mark. So in a long Run a capture taken after the thousandth `TX_UNDERFLOW` looks as clean as one with no underflow. (A receive gap still shows in the capture's continuity; an underflow, a deadline miss and backpressure show nowhere else in the artifact.)

## 2. What the owner decided

- Past the bound, each artifact still gets the first mark of each kind that fell in it, if it has none of that kind.
- `ArtifactMark` gains `more: bool`, written only when true, on the artifact's last mark of a kind, when other events of that kind fell in the artifact and are not listed. Without `more`, the listed marks are all of that kind.
- No count per artifact. The Run's exact count stays in `events.counters`.
- The Manifest grows by at most one mark per kind and artifact.

## 3. The problem of memory

Marks are given to artifacts at the end of the Run (`record_marks`), because only then is every artifact's span known, and the Kernel does not know which captures are still open. So the instants of omitted events must be kept until then, and a Run may omit tens of thousands a second for hours.

## 4. Mechanism

**The store.** For each pair (kind, clock domain of the event's time) a `BTreeMap` of **buckets** keyed by `ticks >> shift`, `shift` starting at 0. A bucket holds the first and the last tick seen in it and their count. When a map holds more than 65 536 buckets, `shift` is raised at once to the least value for which the span of the map's first and last tick, computed in `i128`, needs at most half as many buckets, and the map is rebuilt; at `shift` 64 every tick has key 0, so any cap of 1 or more ends. Order of arrival does not matter, nothing is converted when an event is omitted, and every tick kept is that of a real event.

- One hook: `Verdict::Omit` in `Admission::one`, after the first-omission notice, with the reaction already computed there. It is the only place an omitted body reaches its reaction (both reviews). The store lives in `Delivered`, under the lock that is already held, and is taken out after the seal.
- Each kind is kept under its own name. Kinds the policy table does not hold could be without number, so past the 64th such kind further ones are kept together as `ezsdr.unforeseen`.
- Domains are as many as the clocks the Run made, which its registry keeps anyway.

**At the end.** `applies(time)` is the one test of KC-42, used for delivered and omitted marks alike, with its fallbacks unchanged: an artifact with no continuity map or an unconvertible span takes every mark; a time that cannot be converted applies to every artifact; the span is `[start, end)`. For an artifact and a bucket, with `first` and `last` converted then:

| Case | Events of the bucket that may lie in the artifact |
|---|---|
| both apply | `count` |
| one applies | `count - 1`, the one certain |
| neither, the span is not empty, `first < start` and `end <= last` | `count - 2`; none is certain |
| neither, otherwise | 0 |

- If the artifact has no delivered mark of the kind and the sum over all buckets is above 0, it gets one mark. Its time is the earliest `first` or `last` that applies; if none does (third case only, and only buckets with `count > 2`), the latest such `first`, a real event at most one bucket before the artifact. The order of instants: convertible ones before unconvertible ones, by the converted tick and its remainder, then by domain and tick.
- `more` is written when the sum exceeds what that mark accounts for. It goes on the last entry of the kind in the artifact's list, whatever the times.

Within one (kind, clock) pair the converted buckets are in order, so an artifact finds those that overlap it by binary search. Buckets with an end that cannot be converted are kept apart and visited by every artifact, and an artifact without a usable span visits all.

**The artifacts are taken once.** Today assembly marks `shared.artifacts` and clones it later; a Sink abandoned by the cleanup deadline can return its artifact in between, and it enters the Manifest unmarked. Assembly takes the collection once, marks it and writes that.

**What it guarantees** (RS-30 says this):

- Without `more`, the listed marks are all of that kind the Run took from the event ring (past 64 kinds that no Module registered, look at `ezsdr.unforeseen` as well). Events the ring itself dropped are counted in `events.counters` and told by `EVENTS_DROPPED`, stamped at the drain (KL-48): they mark no artifact by their own time, as today.
- With `more`, others of the kind lie in the artifact. While every (kind, clock) pair of the kind has at most 65 536 distinct omitted instants this is exact. Past that, "in the artifact" is known to one bucket: about 0.1 s for events spread over an hour.
- `more` says nothing about whether the others came before or after the listed one.

**Cost.** At most 65 536 entries of about 32 bytes, 2 to 3 MiB, per pair. An insertion is a map lookup. A rebuild visits 65 537 entries, at most once per 32 768 insertions, and may happen under the collector's locks during the cut. The assembly converts both ends of each bucket: about 14 MB more for a full pair, freed when it ends. An artifact without a span takes the result of the whole pair, found once.

## 5. Rejected

- **Keep every instant.** Unbounded; the bound exists to prevent it. Spilling to a file adds a failure to handle at the end of a Run.
- **Merge neighbouring instants into runs** (the first version of this note). Needs bridging, late insertions into a sorted vector and overflow care, and invented a time.
- **Stop at a cap and say so in the Manifest.** Captures after the cap look clean again, which is the finding.
- **Convert when the event is omitted.** A clock declared but not yet registered cannot be converted then and can be at the end.
- **Evidence for events the ring dropped.** A different defect with its own limit (KL-48); not widened here.
- **A count per artifact.** Can be added later as an optional member.

## 6. Tests (before the code)

A pure module (`coordinator/omitted_marks.rs`), the cap a constructor argument, against a reference that keeps every instant:

- below the cap: marks, times and `more` equal the reference exactly;
- above it: every artifact the reference marks is marked; `more` is present whenever the reference has it; a mark or a `more` beyond the reference appears only when a bucket of the kind has three or more events and either an unconvertible end or an artifact edge `e` with `first < e <= last`; every time written is that of a real event;
- the two histories `[0,3,6,10]` and `[0,4,8,10]` with a cap of 2, for the captures `[3,4)`, `[4,10)`, `[7,11)`, `[1,6)`, with expected results written out;
- two ticks that convert to one primary tick, below and above the cap; one tick several times; several clocks for one kind with overlapping buckets, one of them with `count == 2`; an instant and a bucket end that cannot be converted; an artifact without a usable span;
- the JSON omits `more` when it is false;
- any order of arrival gives the same store as ascending order, once the final `shift` is the same; ticks at both ends of `i64` and on both sides of 0 at caps 1 and 2; an instant on `start` (in) and on `end` (out); an empty span.

Through a Run: `kc_31_an_omitted_mark_artifact_leaves_no_mark` turns round (now `…_still_marks`); exactly N marks, no `more`; N+1, `more` on the last; a capture wholly past the bound with one and with several; an omission followed by a spared answer (RS-34b) and by a second source of the same kind: one `more`, on the last entry; a kind mapped to another reaction leaves nothing; 65 unforeseen kinds; an artifact without a map; a replaced clock; a body omitted at the cut, then a resumed step 6: counted once; a Sink that returns its artifact after assembly took the collection (it is absent, or present and marked, never present and unmarked).

## 7. After the freeze

`more` is an optional member and could be added later, but its absence would then mean nothing in older Manifests. That is why it comes before the freeze.

## 8. The first reviews (2026-12-28)

| Finding | Disposition |
|---|---|
| Astra 1, 7, 8; Neon F3, F7: merged runs invent times and make `more` a guess; the oracle would not notice | taken: buckets keep real ticks, the four cases, the exact oracle below the cap and the two histories above it. Exactness above the cap is given up knowingly, and said |
| Astra 2: a late Sink's artifact is unmarked | taken: one snapshot |
| Astra 3, Neon F2: artifacts without a usable span | taken: one `applies` for both kinds of marks |
| Neon F4: clocks not yet registered | taken: no conversion before the end |
| Neon F5, Astra 5: unforeseen kinds | taken: bounded |
| Astra 5, Neon F6: cost, overflow, cap 1 | taken: buckets |
| Astra 6: hook and locks | taken |
| Neon's re-check (FAIL: empty spans, ties, unconvertible ends, cap 1, unregistered kinds, one false test predicate) | taken into §4 and §6 above; the code review checks them |
| Astra 4, Neon F1: events the ring dropped | the guarantee is scoped, KL-48 names it |
