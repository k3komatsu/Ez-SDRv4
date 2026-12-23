Reviewed `git diff f2b18fbc HEAD`, covering all three commits through `e8f3ab9b`. Read-only review, with no builds, tests, mutations or file writes.

## Findings

### 1. Major — Feed adjustment can panic the server

**`crates/ezsdr-server/src/lib.rs:197`**

**Sequence:** Take the default profile, enable receive Replay, and represent the recorder's feed as a positional JSON array:

```json
[{"component":"radio","port":"rx0_sc16"},"drop_oldest",64]
```

`BindingProfile::from_json` accepts this because `SinkFeed` derives `Deserialize` (`crates/ezsdr-kernel/src/spec.rs:698`). The new code determines that the capacity must increase to 264, then indexes the original array with `"capacity"`. Mutable string indexing of a JSON array panics.

The same problem exists if the enclosing `Binding` is represented positionally. A malformed profile can terminate the server during `connect`.

**Smallest fix:** Use checked mutable traversal of the original document and return `Refused` when the binding or feed lacks the required object shape. Add regression cases for both positional representations and verify that the server remains usable.

### 2. Major — A caller can accidentally shorten a booked capture's timeout

**`python/ezsdr/session.py:788`, `1130`, `1334`**

**Sequence:** On the Mock, with a 1 GHz primary root and a receive Replay stream, retain the stream object and prepare another timestamp while a request is outstanding.

```python
rx = sdr.rx
t = sdr.after(3)
rx.start(at=t, samples=2_000)
handle = rx.request(2_000, at=t)

future = sdr.now
future["ticks"] += 10_000_000_000

y = rx.result(handle)
```

`Session.now` returns the same mutable dictionary that `_call` stores in `_now`. Editing `future` therefore advances the client's cached time by ten seconds without advancing the Run. `_timeout` discards the booked wait because it appears to have elapsed. The approximately one-second fallback expires before the scheduled start, cancelling a valid capture.

The cache can also be stale on a device-paced Session when time passes between `request` and `result`.

**Smallest fix:** Read the current Run instant through `self._session.now` when calculating the remaining booked wait. Add the sequence above as a regression test, retaining `rx` so another property lookup does not inadvertently refresh the cache.

### 3. Minor — An admitted start can raise a Python exception before its booking is recorded

**`python/ezsdr/session.py:694`, `1183`**

**Sequence:** Pass `at=[t["domain"], t["ticks"]]` with a valid finite segment. The server's derived `TimePoint` deserializer accepts the positional representation. After admission, `_book_receive_segment` calls `.get()` on the original list and raises `AttributeError`.

The radio has already accepted the recording. A caller retrying the apparently failed operation books another segment.

**Smallest fix:** Use the normalized `entry["action"]["at"]` returned by the server for bookkeeping. Alternatively, reject unsupported timestamp shapes before sending any parameter updates.

### 4. Minor — The two-stream test does not distinguish the streams' record rates

**`python/tests/test_easy_api.py:2172–2179`**

**Sequence:** Change the booking calculation to always read stream 0's sample rate. The two-stream assertion still passes. Stream 1 finishes recording well before stream 0's booked readout ends, so the `max` hides either record duration. The integration test's short second segment has the same property.

The different rates in the fixtures give an impression of coverage that the assertions do not establish.

**Smallest fix:** Add a case where stream 1's recording ends after stream 0's readout. Assert its exact timeout. Also test stream 1 with no earlier booking to isolate its own rate.

### 5. Minor — The start documentation contradicts the finite-segment behavior

**`python/ezsdr/session.py:661–674`; `design/16-easy-api.md:145`**

**Sequence:** Book two finite segments with the same future `at`. The second is accepted and begins later, after the first segment's readout and the applicable start lead. The docstring says a finite segment begins at `at`, then describes a stream with a booked start as rejecting another start. It also lists `samples` unconditionally among arguments that raise `Error`.

The actual distinction is explicit in `crates/ezsdr-radio/src/timeline.rs:285–288` and `604–619`.

**Smallest fix:** Say that `at` is the earliest requested start, finite starts can queue, and only an unbounded running or booked start requires a preceding `stop()`. Specify that **invalid** `samples` values raise `Error`.

### 6. Minor — The example can report a marker where none was detected

**`python/examples/replay_capture.py:38–39`; `python/examples/README.md:39–45`**

**Sequence:** Supply a capture whose first 2,047 samples on channel 0 are zero, or contain only noise. `argmax` still returns an index, and the example prints a marker location. A delayed marker beyond the searched interval presents the same problem. The repeated chirp also makes the measured position ambiguous modulo 1,024 samples.

**Smallest fix:** Describe the search interval and periodic ambiguity, check correlation strength before claiming detection, and add a missing-marker test. The existing positive Mock test should remain.

### 7. Minor — An oversized integer can bypass the promised exception type

**`python/ezsdr/session.py:225`**

**Sequence:** On Python with the default integer-to-decimal conversion limit, call `rx.start(samples=10**5000)`. The range check correctly rejects it, but formatting `{value!r}` raises `ValueError` while constructing the intended `ezsdr.Error`.

**Smallest fix:** Omit the value representation for oversized integers or use a bounded diagnostic. Add this case to the existing validation test.

## Maintainability and brief fidelity

- `catalogue::channel_counts` at `crates/ezsdr-server/src/catalogue.rs:151` now constructs a count map that its remaining caller immediately discards (`lib.rs:547`). `connect` independently constructs the same map at `lib.rs:381`. Calling `descriptions(&parsed).map(drop)` for the validation-only path removes the redundant conversion and helper.
- The lookup of Replay terms, effective rate and channel count is duplicated between `Output._timeout` and `Session._book_receive_segment`. A shared helper would keep those calculations consistent.
- The additional 0.1-second allowance per booking is justified by the Provider timing rules and the many-segment test. The revised EA-17h records it.
- The example no longer prints readout duration as originally requested in the brief. The final commit explicitly removed a misleading measurement. That is reasonable, though the brief should record the adjustment.

The ordinary feed-sizing arithmetic, envelope construction, admission-before-booking order, shared readout ordering, explicit timeout precedence and KL-64 updates otherwise agree with the reviewed contracts.

**FAIL — two Major findings.**