# #74 — design (step 0): the brief, the draft with the owner's decisions, and Fable 5.2's review

Concatenated from the step's working files (`~/.cache/ezsdr-fixes/2026-12-04-n74/`), in step order; each part's own heading follows its file name.

---

<!-- brief-design.md -->

## #74 — step-0 design: sc16 on the host, a per-stream sample format for radio streams

You draft a design (AGENTS.md §9 step 0) for GitHub issue #74 (`gh issue view 74`), read only. Repository `~/local_work/Ez-SDRv4` (main a380f339). Write only `~/.cache/ezsdr-fixes/2026-12-04-n74/design.md`. No builds needed; if you build, `CARGO_TARGET_DIR=~/.cache/cargo-target/Ez-SDRv4-review CARGO_INCREMENTAL=0`.

## The need (issue #74)
Every radio stream is `fc32` on the host (RM-2's port contract `ezsdr.stream.cf32`; UR-3: `cpu_format` fc32, `otw_format` sc16; Phase 7 decision U11 deferred host sc16). 8 bytes per sample in host memory, on disk, in the protocol body; at 200 MS/s 1.6 GB/s, plus UHD's conversion CPU. sc16 halves these and skips the conversion — bearing on KL-5 (transmit and disk throughput) and on captures returned over the pipe (#73, landed 2026-12-04: memory captures by default). Already there: the Kernel DataContract `ezsdr.stream.sc16`; the capture Sink records sc16 as SigMF `ci16_le` (HD-10, HD-15). The issue's sketch: (1) a per-stream host-format key (e.g. `radio.rx.host_format` / `radio.tx.host_format`, cold) amending RM-2; (2) UHD `cpu_format` sc16 and HostPool slots at 4 bytes; (3) MockRadio quantizes on output with UHD's exact scale and saturation (the main parity risk); (4) Python: int16 pairs or complex64 on receive, accepted transmit formats. "When" is the owner's question.

## Constraints and settled principles
- AGENTS.md §3 (Kernel small; schema-first; Mock enforces the hardware envelope; intent vs binding — is the format intent (Spec) or binding?), §6 (lean; pre-release breaking changes allowed; no version bumps).
- Mock ↔ X310 parity (§59, invariant 35): the Mock must not be looser; quantization must match UHD's converter bit for bit or the difference must be declared.
- Python API and capture-in-memory as landed in #73 (design/16-easy-api.md EA-16/17, EA-17a–d; plan/phase8/53-capture-in-memory.md).

## The draft must give
1. The user-facing contract: how a user asks for sc16 (Spec key? connect/initial? Python argument?), what they get back in Python (dtype, scale), what a transmit waveform may be, what the Manifest and SigMF record, what is refused and how.
2. At least two alternatives (e.g. per-stream key vs per-radio key vs host-side conversion only in the client/server; sc16 on receive only first), each with reasons and costs (file pointers).
3. Principles that decide cases (who owns the scale, where conversion happens, what a Sink does with mixed formats, what a change of format means mid-Session).
4. A check against existing promises: RM-2, RM-13, UR-3, HD-10, HD-15, EA-17*, KL entries (KL-5 especially), schemas.
5. UHD evidence for the sc16 converter scale and saturation (fc32 ↔ sc16), VERIFIED from UHD source (v4.10.0.0 via `gh api repos/EttusResearch/uhd/contents/<path>?ref=v4.10.0.0`) or INFERRED; and what bench evidence the throughput gain needs (a sweep plan per AGENTS §9 "Hardware tests and bench values").
6. What the choice makes impossible later, and staging (sub-steps that leave the tree green), with risk per AGENTS §9.
7. The owner decisions, one per line, each with the recommendation — starting with "when" (now, after #122, or after 8c's Replay).

Keep it under ~350 lines. Report a 25-line summary when done.

---

<!-- design.md -->

## #74 — step-0 design: sc16 on the host, a per-stream sample format for radio streams

Draft by the design agent (AGENTS.md §9 step 0), 2026-12-04, on main a380f339, read only.

**Notation.**
- **[V …]** marks a VERIFIED claim and gives its evidence: `path:line` in this repository, `uhd:<path>:line` for UHD v4.10.0.0 (fetched with `gh api repos/EttusResearch/uhd/contents/<path>?ref=v4.10.0.0`), or a computation in the appendix.
- **[I …]** marks an INFERRED claim and gives the reason.
- `fl32(·)` rounds to the nearest f32; `rne` rounds half to even.

## 0. Recommendation

**Two host-format views per receive stream, one shared quantizer, and the sc16 wire modelled the same way on both Providers.**

1. **Receive.** The radio root keeps `rx<k>` (`ezsdr.stream.cf32`) and gains `rx<k>_sc16` (`ezsdr.stream.sc16`). These are two views of one stream: one SampleClock, and the same ticks, gaps, flags and valid mask. A user picks the format by naming the port in a Spec link or a binding feed. There is no format key. A Provider produces only the views that are linked.
2. **One quantizer.**
   - `Q(x) = clamp(rne(fl32(x · 32767)), −32768, 32767)`.
   - Its inverse is `D(q) = fl32(q · fl32(1/32767))`. `D` is UHD's own receive conversion, bit for bit on X300 data (§5).
   - `Q(D(q)) = q` for all 65 536 codes.
   - Both are written once, in `ezsdr-hostmem`, and both Providers call them.
3. **UHD runs sc16 inside.** The UHD Module opens its streamers with `cpu_format` sc16.
   - The sc16 view is the device's codes.
   - The cf32 view is `D` of those codes, the same bits as today.
   - A transmit waveform stays cf32 (RM-13). It is quantized once, at booking, by `Q`, instead of by UHD at every send.
4. **The Mock models the sc16 wire** (the owner's scope note on #74, 2026-10-30). Every received and transmitted component passes through `Q`, and MR-36's clip becomes `Q`'s saturation. Mock and X310 then share one quantization rule.
5. **Easy API.**
   - The default recorder feeds from `rx0_sc16`. That halves the bytes in the pipe, in capture memory, on disk and through the hash.
   - `capture()` still returns complex64, with today's hardware values.
   - `raw=True` returns int16 pairs.
6. **Deferred:** an sc16 upload format for waveforms, the sc8 host format, and any choice of wire format (generality list B).

**When.** S1 and S2 now, in lane 1, beside #122; S3, S4 and S5 after #122 lands. Nothing waits for 8c (§6, D1).

## 1. The user-facing contract

### 1.1 Receive
- **Ports.**
  - `rx<k>`: cf32, 8 B per sample, unchanged.
  - `rx<k>_sc16`: sc16, 4 B per sample. Each sample is I then Q as int16 little-endian, with channels interleaved as HD-3 writes them.
  - Both are declared on the root for every receive stream (RM-2, RM-29). `rx0_sc16` is a legal Ident [V `crates/ezsdr-kernel/src/spec.rs:15-24`]. Both contracts and their full scales already exist [V `crates/ezsdr-kernel/src/contract.rs:196-212`; `design/02-stream-contract.md:180` SC-4].
- **How a user asks.** By naming the port:
  - in a Spec, a `graph.links` entry from `radio.rx0_sc16` to a component port of contract sc16;
  - in a binding, an output's `feed.port: {component: radio, port: rx0_sc16}`.

  There is no Spec key, no binding key and no `connect` argument.
- **Both views at once.** A cf32 Processor and an sc16 recorder may share one stream under drop-class policies. A `Block` link must be its stream's only link, across both views (RM-38 extended, §4).
- **The relation.** For wire code `s[n]`, `rx<k>_sc16` carries `s[n]` and `rx<k>` carries `D(s[n])`. Stats and events stay per stream, from `<device>/rx/s<k>`.
- **Python.** `capture(n, at=None, timeout=None, *, keep=False, raw=False)` uses the one recorder whose feed is either view of `rx<k>`.
  - By default it returns complex64, shaped `(n,)` or `(channels, n)`. The values equal the cf32 view's bit for bit; on hardware they are today's values.
  - `raw=True` on an sc16 feed returns int16, shaped `(n, 2)` or `(channels, n, 2)`.
  - `result`, `samples`, `pieces` and `RunResult.capture` take the same `raw`.
  - An artifact's bytes per sample come from its own fields: `size_bytes` ÷ (the continuity's sample count × channels), which must be 4 or 8. No field is added.
  - The complex64 result is allocated before `read` is sent (EA-17) and filled chunk by chunk, so the client's peak memory stays at today's 8 B per sample. `raw=True` halves it.
- **Capture memory.** EA-17b's charge uses the feed view's bytes per sample: `⌈n × channels × 4 / 65 536⌉` chunks for the default recorder, so twice the samples fit.

### 1.2 Scale
- `D(q) = fl32(q · fl32(1/32767))` and `Q(x) = clamp(rne(fl32(x · 32767)), −32768, 32767)`.
- `D(−32768) = −1.0000305`, so a cf32 value just below −1 is legal. An X310 delivers it whenever its code is −32768 [I: no such code in E0's data, where |q| ≤ 3 266].
- `Q(D(q)) = q` for every code, and `Q(0.5) = 16384` [V appendix, `roundtrip.py`].
- SC-4 owns each contract's full scale: 1.0 and 32767. The Radio Model owns the mapping between its two views (RM-2) and the quantization of what is transmitted (RM-13).

### 1.3 Transmit
- A waveform stays cf32: RM-13's layout, 8 B per sample in `inputs`, every sample finite.
- Each component is sent as `Q(x)`: by the UHD Module from S3, by the Mock from S5.
- The Mock's `tx_clipped` counts `Q`'s saturations.
- Python's `waveform(x)` keeps taking complex arrays.
  - From S4 it also takes int16 arrays shaped `(n, 2)` or `(channels, n, 2)`, and sends their image `D(q)`, which `Q` returns to `q` exactly (D6).
  - Any other integer array raises `Error` (`EA-16: …`).
  - Today an int16 `(n, 2)` array is silently read as n channels of amplitudes by `astype("<c8")` [V `python/ezsdr/session.py:166-175`].

### 1.4 What the Manifest, SigMF and the protocol record
- **Manifest.**
  - `binding` names the feed port, `rx0_sc16` [V `crates/ezsdr-kernel/src/manifest.rs:287-288`].
  - A planned link declares its contract [V `crates/ezsdr-kernel/src/stream/link.rs:37-49`]. [I] A Sink feed is such a link, because SC-3 checks Sink contracts at plan time (`crates/ezsdr-kernel/src/plan/links.rs:125`).
  - `ArtifactRef` is unchanged; its size and continuity give 4 or 8 B per sample [V `manifest.rs:24-38`].
  - `PrepareReport.effective` is unchanged, since it holds configuration keys only and no format key exists [V `design/07-radio-model.md:80` RM-5].
- **SigMF** (`keep=True`): `core:datatype` is `ci16_le` for sc16 and `cf32_le` for cf32, as today [V `design/10-host-data-path.md:62` HD-15; `crates/ezsdr-sink-capture/src/lib.rs:34-35`].
- **Protocol and schemas:** no new frame, field, key or DataContract. `radio.perf.wire_bytes_per_sample` stays 4 [V `design/07-radio-model.md:61` RM-4].

### 1.5 What is refused, and how
- **A view linked to a port of the other contract.** `validate()` refuses the link through SC-3, and Python raises `Rejected` [V `crates/ezsdr-kernel/src/plan/links.rs:64, 125`].
- **A `Block` link on one view while the other view is also linked.** `prepare` returns `Rejected` with `RM-38: a Block link must be its receive stream's only link`.
- **Python errors, raised before anything is sent:**
  - `raw=True` on a cf32 feed;
  - two recorders on the views of one stream (EA-17's "the one binding");
  - an integer waveform that is not int16 `(…, 2)`;
  - an artifact whose bytes are neither 4 nor 8 per sample.

### 1.6 A format change during a Session
A view is chosen by a link, and links are fixed at prepare: there is no structural change during RUN (Vision §27).
- A Run's formats therefore never change.
- To change them, a Session reconnects with another profile.
- A child Run may link either view in its own graph.
- HD-10's rule stays as the Sink's defence against other producers: a block whose contract differs from the first block's ends the capture as partial [V `design/10-host-data-path.md:49`].

## 2. Alternatives

| | Shape | Why rejected | Pointers |
|---|---|---|---|
| A1 | A per-stream key sets `rx<k>`'s contract (issue sketch 1: `radio.rx.host_format`, `cold`) | A Provider's tree, with its port contracts, is fixed at construction and checked by `validate()` before any key applies. A key-dependent contract would mean dynamic ports, a Kernel change. | MA-10 [V `design/05-module-api.md:161`]; `instance()` [V `crates/ezsdr-kernel/src/module_api.rs:1083`]; checks [V `plan/links.rs:64, 125`] |
| A2 | A per-radio binding selector key (`rx_format: sc16`) builds `rx<k>` as sc16 | No Kernel change is needed, but the binding then decides whether a Spec validates: the responder's cf32 port linked to `rx0` fails under an sc16 binding (intent/binding separation, AGENTS §3). Each stream gets one format, so a cf32 Processor and an sc16 recorder cannot share it, and every profile must pick one. | tree [V `crates/ezsdr-radio/src/channels.rs:426-451`]; responder [V `crates/ezsdr-acceptance/src/experiments.rs:215, 226-231`] |
| A3 | Conversion only in the capture Sink (an output parameter `format: sc16`) | Halves disk, memory and pipe only. Blocks stay at 8 B, UHD keeps converting, and transmit is untouched. It also puts the radio's scale in a generic Sink, which records any contract it gets and knows no radio. | HD-10 [V `design/10-host-data-path.md:49`]; deps [V `crates/ezsdr-sink-capture/Cargo.toml` (kernel, sink, hostmem only)] |
| A4 | Radio ports sc16 only, with an explicit `Convert` Processor for cf32 (the end state in Vision §21) | No Convert Processor exists before the Phase 10 Processor engine. Until then every cf32 Spec, the responder and the Easy API break. | [V `design/vision/04-execution-model-and-data-contracts.md:207-209`] |
| A5 | sc16 transmit waveforms now (RM-13 accepts an sc16 input) | Exact codes are already reachable through the cf32 image once `Q` is ours (S3). The gain would be upload size alone, and no need for it is recorded. It would need a contract marker in a burst's params, which today are empty or the switch mark. | RM-12 [V `design/07-radio-model.md:142`]; [V `crates/ezsdr-radio/src/staging.rs:1708-1713`] |
| A6 | Inside this design: UHD streamers opened in each linked view's format | Two sample types would run through the `Device` trait and the FakeDevice, with two streamers per stream. One sc16 streamer plus `D` gives identical cf32 bits. | [V `crates/ezsdr-radio-uhd/src/device.rs:17, 212, 217`] |
| A7 | The Mock quantizes only its sc16 view, leaves cf32 unquantized, and declares it in KL-16 | Contradicts the owner's note ("MockRadio must model its quantization"). It leaves Mock cf32 values that an X310 never delivers, and two rules where one would do. | issue #74, comment of 2026-10-30 [V `gh issue view 74 --comments`] |

## 3. Principles that decide cases

1. **The host format is the port's contract, and the user chooses it by choosing the port.** No key sets a contract (MA-10, SC-3).
   - The owner's note asked for a host-format key that sets the contract. A key cannot do that without a Kernel change (A1), or without letting the binding decide whether a Spec is valid (A2).
   - The views keep the note's separation without the key: the host format is the port, and the wire format stays a Provider property (RM-4), never a contract (SC-5, Vision §21).
2. **Quantization belongs to the wire.** Every receive sample of every Provider is a wire code `s[n]` on the X310's sc16 wire, and each host view is a lossless image of it. A later wire format (sc8) would change the grid of `s`, not the ports.
3. **One quantizer.**
   - In Rust, `Q` and `D` exist once (`ezsdr-hostmem`, which both Providers already depend on [V `crates/ezsdr-radio-uhd/Cargo.toml:13`; `crates/ezsdr-mock-radio/Cargo.toml:14`]).
   - In Python, `D` and the int16 path exist once, pinned to Rust by a Mock Session that records both views and compares them bit for bit.
4. **Who owns the scale.** SC-4 owns the full scales. The Radio Model owns the mapping between views and the transmit quantization. A Sink never converts: it records its feed's contract (HD-10) and labels it (HD-15).
5. **Where conversion happens.** In the Provider: once per sample for each linked view, and once per waveform at booking. Never in a Sink, never in the Kernel, never implicitly on a link (Vision §21).
6. **Mixed formats in a Sink.** One Sink output has one feed (HD-8), so each artifact has one contract. Two outputs may record the two views of one stream. A radio port's contract cannot change within a feed; for any other producer, HD-10 ends the capture as partial.
7. **During a Session**, formats are fixed by the links at prepare (§1.6).
8. **Parity.** The Mock models the wire: `Q` in both directions, and `Q`'s saturation as its clip. Whatever still differs is declared in KL-16.

## 4. Check against existing promises

| Promise | Today | After | Step |
|---|---|---|---|
| RM-2, RM-29 (`design/07-radio-model.md:53, 318`) | One `rx<k>` port, cf32, per receive stream | Adds `rx<k>_sc16` (sc16) and principle 2's relation between the views | S2 |
| RM-38 (`:381`) | A `Block` link must be its port's only link | …its stream's only link, across both views; the discard, gap and event rules are unchanged | S2 |
| RM-13 (`:144`) | cf32 layout, size and finiteness refusals | Adds "each component is sent as `Q(x)`". No new refusal | S3 (UHD), S5 (Mock) |
| RM-4, RM-5, RM-7, RM-32 | Wire 4 B per sample; `effective` holds configuration keys; wire admission | Unchanged: admission is on wire bytes | — |
| UR-3 (`design/18-uhd-radio.md:126`) | "fc32 on the host and sc16 on the wire" | `cpu_format` sc16 inside; the host views as RM-2 says; the wire unchanged | S2 (sc16 view = `Q` of UHD's fc32), S3 |
| UR-12 (`:291`) | Only a link on this fragment's `rx` port may be attached | …on either view of a stream | S2 |
| U11 (`:639`) | Host sc16 deferred ("a conversion Processor would be needed") | Resolved by the views; the row points to #74 | S3 |
| MR-13 (`design/09-mock-radio.md:129`) | cf32 blocks of 8 B; ramp `re=(k mod 65 536)/65 536`, `im=c/64` | The sc16 view is `Q` of the cf32 value, in 4 B blocks (S2). The ramp moves onto the wire grid, `s_re = k mod 65 536` as a wrapping i16 and `s_im = 512·c`, so both views keep a unique tag per sample (S5) | S2, S5 |
| MR-32, MR-35, MR-36 (`:203, 215, 218`) | Decode cf32 and clip to [−1, 1]; `tx_clipped`, `rx_clipped` | `Q` on every component in both directions. The clip becomes `Q`'s saturation, so −32768 is reachable, as UHD's converter gives for x ≤ −32767.5/32767 [V §5]. The counters count saturations | S5 |
| HD-10, HD-15, HD-17 (`design/10-host-data-path.md:44-62, 72`) | 8 or 4 B per sample by the block's contract; `ci16_le`; 64 KiB chunks | Unchanged: they already serve sc16 | — |
| EA-9 (`design/16-easy-api.md:57`; [V `crates/ezsdr-server/src/catalogue.rs:285`]) | Recorder feed `radio.rx0` | `radio.rx0_sc16` (D3) | S4 |
| EA-16, EA-17, EA-17c, EA-17d (`:106, 159, 164, 166`) | cf32 bytes; the recorder whose `feed.port` is `rx<k>`; complex64 | Either view; complex64 through `D` by default; `raw`; int16 waveforms; bytes per sample read from the artifact | S4 |
| EA-17b (`:162`) | Charge × 8 | × the feed view's bytes per sample | S4 |
| EA-18 (`:168`) | The package names Vocabulary only | `rx<k>_sc16` is a Radio Model port name, so it is allowed | — |
| SC-4, SC-5, SC-10a (`design/02-stream-contract.md:180, 182, 202`) | Contracts; the wire is not a contract; bytes per sample from the producing port | Unchanged and relied on | — |
| Vision §21, invariant 35 (`design/vision/11-boundaries-invariants-and-roadmap.md:150`) | Explicit conversion; a Mock not looser than its hardware | Kept: nothing is inserted automatically, and the Mock models the wire | — |
| KL-5 (`KNOWN_LIMITATIONS.md:45`) | "`cf32` takes 8 bytes per sample on disk"; transmit at 200 MS/s is a Ceiling | The disk sentence names the default sc16 recorder (S4). The transmit Ceiling changes only on E1 or E3 evidence (D8) | S4, E1, E3 |
| KL-16 (`:263`) | No line on quantization | The Mock's cf32 values are off the X300's grid today, an undeclared difference that predates #74. S5 removes it, and nothing is left to declare | S5 |
| KL-52 (`:345`) | 64 KiB chunks, read once | The text notes the default recorder's half-size chunks | S4 |
| Schemas | — | No Kernel, Vocabulary or frame schema change; `schema_freeze` is unaffected [I: no type changes, only port names in documents] | — |

## 5. UHD and hardware evidence, and the bench plan

### UHD v4.10.0.0
- **Scale.**
  - Receive: `set_scalar(1/32767.0)` [V `uhd:host/lib/include/uhdlib/transport/rx_streamer_impl.hpp:380-406`].
  - Transmit: `set_scalar(32767.0)` [V `uhd:…/tx_streamer_impl.hpp:459-485`].
  - The DDC and DUC multiply in a residual (`dsp_gain·lround(2^15/dsp_gain)/2^15`, for example ≈1.0000170 at decimation 10), but only when the `scaling` property is valid [V `uhd:host/lib/rfnoc/ddc_block_control.cpp:364-366, 404-405, 609-638`; `duc_block_control.cpp:602-631`; invalid edges skipped at `node.cpp:518-523`; streamer resolvers `rfnoc_rx_streamer.cpp:249-256`, `rfnoc_tx_streamer.cpp:260-266`].
  - No X300 or `multi_usrp_rfnoc` source sets that property [I: not found in `radio_control_impl.cpp`, `usrp/x300/x300_radio_control.cpp` or `multi_usrp_rfnoc.cpp`]. E0 confirms it.
- **Converter choice.** The SSE2 converters, priority 3, beat the generic ones, priority 0 [V `uhd:host/lib/convert/convert_common.hpp:68-79`; `convert_impl.cpp:74-105`].
  - The AVX2 converters exist only when built with `ENABLE_AVX2` [V `uhd:host/lib/convert/CMakeLists.txt:37-69`].
  - Our image builds UHD with default CMake [V k3komatsu/libuhd_image@ce272dc214 `Dockerfile:23-28`]. [I] `ghcr.io/k3komatsu/uhd:v4.10` was built from that commit.
- **fc32 → sc16 (transmit today).** Bulk groups of four use `_mm_cvtps_epi32` (rne under the default MXCSR) and `_mm_packs_epi32` (saturating).
  - An input that is 8- but not 16-byte aligned converts one head sample through the scalar path, as does a tail of fewer than four samples.
  - The scalar path is `clamp<int16_t>(x*float(scale))` followed by `T(v)`, which **truncates toward zero** [V `uhd:host/lib/convert/sse2_fc32_to_sc16.cpp:124-175`; `convert_common.hpp:100-118, 140-158`].
  - So today the transmitted code depends on a sample's position in each converted chunk and on buffer alignment [V source; I how often it happens in practice].
  - [I: CVTPS2DQ returns 0x80000000 when out of range] A finite sample with |x| ≥ 65 538 becomes −32768 on the bulk path. `Q` saturates it correctly.
- **sc16 → fc32 (receive today).** `T(q)*T(scale)` in float, identical on the SIMD and tail paths [V `uhd:host/lib/convert/sse2_sc16_to_fc32.cpp:123-174`; `convert_common.hpp:163-169`]. This is `D`.
- **sc16 host format on a CHDR device.** A memcpy, with no scaling and no saturation [V `uhd:host/lib/convert/gen_convert_general.py:66-77, 245-256`].
- **sc8 and sc12 wire formats.** Converters were found only for item32 formats, none for CHDR [I: `convert_with_tables.cpp:263-294`, `convert_pack_sc12.cpp:153-166`], so they go to list B.
- **`benchmark_rate` defaults.** `rx_cpu` and `tx_cpu` default to fc32, and `rx_otw` and `tx_otw` to sc16 [V `uhd:host/examples/benchmark_rate.cpp:500-508`].

### Hardware and computation
- **E0 (done) [V appendix `grid.py`].** The data is `~/.cache/ezsdr-bench/2026-11-16/hw_rxzeros_sweep.{36,37}.log`: both X300s, 20 decimations from 1 to 255, including 3, 10, 25 and 255, whose residual is not 1. All 73 920 receive components (53 281 of them nonzero, |q| ≤ 3 266) equal `D(q)` for an integer q.
  - So the X300's fc32 values are exactly `D` of the wire codes, with no residual.
  - So `Q` of today's cf32 view recovers the codes losslessly.
- **Round trip [V appendix `roundtrip.py`].**
  - `Q(D(q)) = q` for all 65 536 codes.
  - Through UHD's truncating scalar path, 1 536 codes come back one LSB toward zero (−32 672 is the first).
  - `max|fl32(D(q)·32767) − q| = 0.00195`.
- **Throughput today.**
  - On 2026-11-16, bare-UHD transmit at 200 MS/s (`tx_repro`, fc32 [V `plan/phase8/tools/uhd-repro/tx_repro.cpp:227`]) underflowed 19–34 times per 300 s on both boards [V `bench/2026-11-16-stage4/README.md`; `KNOWN_LIMITATIONS.md:46`].
  - On 2026-10-29, `benchmark_rate` (fc32) held 200 MS/s for 300 s with 0 underruns at sends of about 2 000 and 10 000 samples [V `plan/phase8/bench-results.md:255-256`].
  - [I from these two results] The host format is not shown to cause KL-5. sc16's transmit gain is a hypothesis.
  - S3 stands on exactness, a half-size repeat buffer [V samples held as `Arc<Vec<Vec<Iq>>>`, `crates/ezsdr-radio-uhd/src/provider/tx.rs:34`] and a receive path that is a copy. KL-5 moves only on measurement.

### Bench sweep plan (AGENTS §9 "Hardware tests and bench values")
Every session records `conditions.json`: commit, boards, attenuation, wiring, UHD 4.10 image, rates, samples per send (1 996 [V `bench/2026-11-16-stage4/README.md`]), real-time priority, cpuset, and the host load before and during the run (KL-5: a loaded host fails every cell).

| Id | When | What | Cells and trials | Decides |
|---|---|---|---|---|
| E1 | Next bench with transmit, before S3's KL-5 text; owner's attenuator check | Bare UHD `tx_repro` with `stream_args("sc16","sc16")` against `("fc32","sc16")`. Needs a small tool change, a `--cpu` switch and an int16 buffer | 200 and 100 MS/s, one channel, both boards; 10 × 60 s per format per cell, formats interleaved trial by trial (ABAB) to cancel host drift; underflows per trial | KL-5's transmit text: it changes only if sc16 passes (0 underflows) in ≥ 8 of 10 on **both** boards where fc32 passes ≤ 2 of 10 (fc32's record: 0/10 and 2/10 through Ez-SDR) |
| E2 | Before S2 lands; no radio, on the bench host when quiet | Throughput of `Q` and `D` (slice forms) on one core | ≥ 1 G complex samples/s each, 5 × a 200 MS/s channel; recorded once in the step record, not as a test (wall-clock oracles are fragile) | Whether S2's interim UHD sc16 view (`Q` of UHD's fc32) is acceptable until S3 |
| E3 | After S3 | Ez-SDR receive at 200 MS/s with the cf32 view only, the sc16 view only, and both; transmit at 100 and 200 MS/s (attenuator check) | 10 × 60 s per cell, both boards. Receive must stay 10/10, as on 2026-11-16. One trial per rate with both views checked bit for bit (`cf32 == D(sc16)`) | S3's acceptance; KL-5 values |
| E4 | After S4 | Captures in memory and with `keep=True` (disk), cf32 against sc16 feed, locally and over ssh | 100 and 200 MS/s, one channel, 1 s captures, 10 per cell; `link_drop` gaps and wall time | KL-5's disk sentence and KL-52's figures |

## 6. What the choice makes impossible later, and the staging

**Impossible or harder later.**
- A per-stream format key stays impossible without dynamic port contracts (a Kernel change); the views make it unnecessary.
- Every further host format adds one port per stream (`rx<k>_sc8`). That is acceptable for UHD's small fixed set: fc64, fc32, sc16, sc8 [I: issue #74 scope note; v3's enum `v3/cpp/ezsdr_enums.hpp:49-61`].
- The UHD `Device` trait commits to sc16 samples, as UR-3 already commits the wire. A device whose wire is sc8 or sc12 would need the trait to carry the wire type.
- The Mock's values and the golden hashes of Mock Runs change once (S5). From then on, every exact Mock expectation goes through `Q`.
- A waveform upload stays at 8 B per sample until A5. Removing a view after the v4.0 freeze would break Specs, so the port set is a freeze item.

**Staging.** Each sub-step leaves the tree green. Lanes follow AGENTS §9. #122 edits `ezsdr-server`, `python/ezsdr/session.py`, `design/16`, KNOWN_LIMITATIONS and the Vision [V its design §8]. It also adds FakeDevice tests beside `uhd_59_*` [I: `crates/ezsdr-acceptance/tests/uhd.rs:197-274` or `crates/ezsdr-server/tests/protocol.rs`]. So S3, S4 and S5 queue behind it.

| Step | Content | Risk (AGENTS §9) | When |
|---|---|---|---|
| **S1 quantizer** | `Q`, `D` and their slice forms in `ezsdr-hostmem` (`f32::round_ties_even` is available at MSRV 1.85 [V `Cargo.toml:21`]; the bulk form must vectorize). Exhaustive tests: `Q(D(q))=q`; `D` equals UHD's formula; ties; saturation at ±2, ±1e30 and ±f32::MAX; −0.0. E2 | Not risky (pure) | Now, lane 1 |
| **S2 views** | RM-2, RM-29, RM-38, UR-3, UR-12, MR-13 text. The `ezsdr-radio` tree and `rx_link` refusal over a stream's views. Both Providers map `rx<k>` and `rx<k>_sc16` to stream k and a view [V today's lookups `crates/ezsdr-radio-uhd/src/provider/mod.rs:624-643`, `crates/ezsdr-mock-radio/src/lib.rs:2236-2237`], with one pool per view. The UHD sc16 view is `Q` of UHD's fc32 (lossless by E0). Tests: the views' headers equal except for the contract; `cf32 == D(sc16)` on the Mock and the FakeDevice; the RM-38 refusal on both Providers; an unlinked view produces nothing; the SC-3 refusal; equal gaps and flags across views under overflow (RM-17) and discard (RM-38); an `#[ignore]` X310 test with its FakeDevice rehearsal | **Risky**: a back-pressure rule and the fake/hardware boundary. Test plan and Sol review | Now, lane 1, in a new acceptance test file; the orchestrator checks the file list against #122's |
| **S3 UHD sc16 inside** | `Iq` becomes `[i16; 2]`: about 330 uses, 317 in `ezsdr-radio-uhd`, 13 in `ezsdr-acceptance`, none in `ezsdr-server` [V grep, appendix]. One definition pairs the `cpu_format` string with the element type (today fc32 is hard-coded [V `crates/ezsdr-radio-uhd/src/uhd.rs:533-536`]). Transmit is decoded through `Q` at booking; the receive cf32 view is `D`; the FakeDevice works in sc16. The hardware-test audit table (§9 step 1: `tests/common/tone.rs`, `bench1115.rs`, `hardware.rs` compute f32 expectations). UR-3, U11 and RM-13 | **Risky**: an element-size mismatch with the format string makes UHD write 8 B into 4 B slots, and the fake/hardware boundary moves. Test plan and Sol review | After #122; E1 before its KL-5 text, E3 after |
| **S4 Easy API** | `catalogue.rs:285` feed set to `rx0_sc16`. Python: the feed lookup (`python/ezsdr/session.py:953-959`), the bytes per sample read from the artifact, `D`, `raw`, int16 waveforms. EA-9, EA-16, EA-17, EA-17b, EA-17c, EA-17d. KL-5's disk sentence and KL-52. Python tolerances: half an LSB, 1.53e-5, exceeds `atol=1e-5` [V `python/tests/test_easy_api.py:50`] | Not risky (the API meaning is settled here) | After #122 and S3, so that the default switches when the hardware receive path is already a copy; E4 after |
| **S5 Mock models the wire** | `Q` after the receive gain (MR-35) and on every decoded transmit component (MR-32); the clip becomes `Q`'s saturation (MR-36); the ramp moves onto the grid (MR-13); fixtures and golden hashes; KL-16 | **Risky**: the fake/hardware boundary, and test oracles across crates | After S3, so the Mock models what the X310 then does bit for bit |

## 7. Owner decisions (one per line, recommendation first)

- **D1 When:** S1 and S2 now, in lane 1 beside #122. S3, S4 and S5 after #122, in that order. Not after 8c: Replay would upload the same booking-time sc16 samples [I: 8c is not designed yet], so waiting gains nothing. *Recommend now.*
- **D2 Direction:** two views per stream (port name `rx<k>_sc16`), one quantizer, and sc16 inside the UHD Module. This replaces the issue's host-format key and rejects a format key (A1, A2) and conversion in the Sink alone (A3). *Recommend yes.*
- **D3 Default recorder:** EA-9's recorder feeds from `rx0_sc16`, while `capture()` keeps returning complex64 with today's hardware values. *Recommend yes.*
- **D4 Raw samples in Python:** `raw=True` on `capture`, `result`, `samples`, `pieces` and `RunResult.capture` returns int16 shaped `(n, 2)` or `(channels, n, 2)`, for sc16 feeds only (`Error` on cf32). *Recommend yes.*
- **D5 The Mock models the sc16 wire:** `Q` in both directions on both views, per the owner's note. Mock values and golden hashes change once. *Recommend yes, as S5.*
- **D6 Transmit formats:** waveforms stay cf32 on the protocol. Python accepts int16 `(…, 2)` arrays and sends their exact image (exact codes once S3 lands); other integer arrays are refused; an sc16 upload format is deferred. *Recommend yes.*
- **D7 The Mock's clip:** it becomes `Q`'s saturation, so −32768 is reachable as on the X310, and `tx_clipped` and `rx_clipped` count saturations. *Recommend yes.*
- **D8 Bench:** E1 at the next bench session with transmit (attenuator check); E3 and E4 after S3 and S4. KL-5's Ceiling text changes only on E1 or E3 evidence that holds on both boards. *Recommend yes.*
- **D9 KNOWN_LIMITATIONS:** KL-5's disk sentence and KL-52 follow S4's default; KL-16 gains no quantization line, because S5 removes the difference. *Recommend yes.*

## Appendix: searches and commands run

- **UHD files** fetched with `gh api "repos/EttusResearch/uhd/contents/<path>?ref=v4.10.0.0" -H 'Accept: application/vnd.github.raw'`:
  - `host/lib/convert/`: `convert_common.hpp`, `convert_impl.cpp`, `CMakeLists.txt`, `sse2_fc32_to_sc16.cpp`, `sse2_sc16_to_fc32.cpp`, `avx2_fc32_to_sc16.cpp`, `sse2_sc16_to_sc16.cpp`, `gen_convert_general.py`, `convert_with_tables.cpp`, `convert_pack_sc12.cpp`;
  - `host/lib/include/uhdlib/transport/{rx,tx}_streamer_impl.hpp`;
  - `host/lib/rfnoc/`: `rfnoc_rx_streamer.cpp`, `rfnoc_tx_streamer.cpp`, `ddc_block_control.cpp`, `duc_block_control.cpp`, `node.cpp`, `radio_control_impl.cpp`;
  - `host/lib/usrp/x300/x300_radio_control.cpp`, `host/lib/usrp/multi_usrp_rfnoc.cpp` and `host/examples/benchmark_rate.cpp` (`grep -n "_cpu\|_otw"`).
  - GitHub code search for `ENABLE_AVX2` in EttusResearch/uhd: only `host/lib/convert/CMakeLists.txt`. `grep scaling` over the three files of the "no source" claim found no setter.
- **E0:** `~/.cache/ezsdr-venv/bin/python -I <scratchpad>/check/grid.py ~/.cache/ezsdr-bench/2026-11-16/hw_rxzeros_sweep.36.log …37.log`. It parses the RXZ trial `head` fc32 values and tests `x == fl32(round(x·32767)·fl32(1/32767))` per component.
- **Round trip:** `<scratchpad>/check/roundtrip.py` (numpy f32, all 65 536 codes; rne and truncating paths). The scratchpad is `/tmp/claude-1001/-home-komatsu-local-work-Ez-SDRv4/e59ba180-07c1-4c4a-b65a-d2828a6b3d0b/scratchpad`.
- **Sample-type uses:** `grep -rhoE "\bIq\b|\[f32; 2\]" crates/<c> | wc -l` gives 317 in ezsdr-radio-uhd, 0 in ezsdr-server and 13 in ezsdr-acceptance. The per-file counts come from `grep -c` (`provider/tx.rs` 42, `tests/common/bench1115.rs` 38, `tests/common/tone.rs` 35, `device.rs` 24, `tests/fake.rs` 21, `bundle.rs` 18, `tests/hardware.rs` 15).
- **Rule locations:** `grep -noP "^- \*\*<id>\*\*"` over `design/{02,05,07,09,10,16,18}-*.md`; KL headings by `grep -noP "^#+ KL-"`.
- **Port lookups:** `grep -rn "rx_port("`. Default feed: `grep -rn drop_oldest crates/ezsdr-server/src`. Issue: `gh issue view 74 --comments`. #122's files: `~/.cache/ezsdr-fixes/2026-12-04-n122/design.md` §8.

## Orchestrator log
- 2026-12-04: D2 decided by the owner — two views per receive stream, `rx<k>` (cf32) and `rx<k>_sc16` (sc16), chosen by port name (no format key; name `rx<k>_sc16` over `_raw`, `_ci16`, a prefix, or suffixing both); one quantizer `Q`/`D` in `ezsdr-hostmem`; sc16 inside the UHD Module; the Mock models the sc16 wire. Next: Fable 5.2 adversarial review (fable-review.md), then D1 and D3–D9 one at a time.
- 2026-12-04: D1 decided by the owner — S1 (quantizer) and S2 (views) now in lane 1 beside #122; S3 → S4 → S5 after #122 lands; not after 8c. S1 starts after Fable's review is adjudicated (it may touch Q/D).
- 2026-12-04: Fable review (fable-review.md) adjudicated by the orchestrator. D2 stands. Major 1 VERIFIED (Mock ramp re = k/65 536 at `crates/ezsdr-mock-radio/src/lib.rs:704-705`; Q(1/65 536) = 0, so `cf32 == D(sc16)` is false on the Mock until S5) → it refutes the premise of the owner's D1 ("S2 now"), so D1 goes back to the owner with the order S1 now → (#122) → S3 → S5 → S2 → S4, dropping S2's interim `Q`-of-fc32 path and E2. Major 2 (dtype sniffing) → D6 with `ezsdr.from_sc16(q)` or defer; Major 3 (S3 lands only after a receive smoke on both X300s + one TX loopback with the attenuator check; element size asserted in the pairing) → D8. Minors adopted into the briefs (decided by the orchestrator): S2 lists the existing tests it edits and SC-5's *Test* line; bytes per sample from the feed's port name, not from `size_bytes`; "values change once" restated per the new order; E3's vacuous view compare replaced; D3 says `keep=True` files become `ci16_le`; the TX DUC residual is a note. D4 Fable: defer `raw=True` (owner).
- 2026-12-04: D1 re-decided by the owner (after Fable Major 1) — S1 now in lane 1; after #122: S3 → S5 → S2 → S4. E2 and S2's interim `Q`-of-fc32 path are dropped. S1 is kept on `work/n74` and lands with S3, its first caller (decided by the orchestrator: no dead code on main).
- 2026-12-04: D3 decided by the owner — EA-9's default recorder feeds from `rx0_sc16` (S4, after S3 and S5); `capture()` still returns complex64 with today's values; `keep=True` files become SigMF `ci16_le`.
- Terra S1 review (terra-s1.md): Major (unequal lengths tested in one direction) adopted, fixed by the orchestrator (both directions for both slice forms); 6/6 N74S1 rows killed (mutate-s1.log).
- 2026-12-04: D4 decided by the owner — no `raw=True` now; int16 through `Session.read` + `np.frombuffer(…, "<i2")`; deferred, additive later.
- 2026-12-04: D5 decided by the owner — the Mock applies `Q` to every received (after the gain) and transmitted component; the ramp moves onto the grid (`s_re = k mod 65 536` wrapping, `s_im = 512·c`); Mock values and golden hashes change once (S5).
- 2026-12-04: D6 decided by the owner (after Fable Major 2) — no dtype sniffing: waveforms stay complex (cf32) only, integer arrays keep today's meaning; EA-16 gains one line: codes q are sent exactly as `q/32767` (checked for all 65 536 codes); no `from_sc16`, no sc16 upload format (A5 deferred).
- 2026-12-04: D7 decided by the owner — the Mock's clip becomes `Q`'s saturation (−32768 reachable, cf32 minimum D(−32768) = −1.0000305 stated in RM-2); `rx_clipped`/`tx_clipped` count saturations.
- 2026-12-04: D8 decided by the owner — S3 stays on its work branch until a hardware smoke passes (receive only, both X300s, 1 and 200 MS/s, values on the sc16 grid, no drops; then one TX loopback after the owner's attenuator check); E1 (bare UHD sc16 vs fc32 transmit, 200/100 MS/s, both boards, 10 × 60 s ABAB; KL-5's transmit text changes only if sc16 passes ≥ 8/10 on both boards where fc32 passes ≤ 2/10) at the next bench with transmit; E3 after S3 (no view compare); E4 after S4; E2 dropped.
- 2026-12-04: D9 decided by the owner — KL-5's disk sentence and KL-52 change at S4; KL-5's transmit Ceiling only on E1/E3 evidence on both boards; KL-16 gains no quantization line (S5 removes the difference before S2 exposes a view). English texts shown to the owner at S4/S5. All of #74's owner decisions are made.
- 2026-12-05: A3 decided by the owner — the RM-38 reason reads "RM-38: a Block link must be its receive stream's only link" (as implemented in S2a).
- 2026-12-05: S4-Q2 decided by the owner — alternative A: the default profile places only rx0_sc16 -> rec.in; a Spec Run (or a Session.run child) on the default profile that feeds radio.rx0 is refused at plan by SB-25; cf32 users pass a profile placing rx0. Rejected: B (server builds the placement from the Spec: profile derived from intent, §8/§10), C (Spec Runs keep rx0: two defaults).
- 2026-12-05: S4-Q3 decided by the owner — KL-5's disk sentence, KL-21's workaround and KL-52's chunk sentence and evidence condition as written in S4.

---

<!-- fable-review.md -->

## #74 step-0 adversarial design review — Fable 5.2 (`claude-fable-5-2`), 2026-12-04, main a380f339, read only

Marks: **[V …]** verified (path:line or UHD v4.10.0.0 path), **[I]** inferred. Cost: one session, about 15 tool calls (no token meter available to me).

## Verdict
**D2 stands; do not reopen it.** The views are justified by D3: a default sc16 recorder has to coexist with existing cf32 Specs on one stream, which a per-binding format (A2) cannot do. Making `Q`/`D` ours and running UHD in sc16 removes the real parity hazard: UHD's fc32→sc16 is rne in the SSE bulk and truncating at head and tail [V `host/lib/convert/sse2_fc32_to_sc16.cpp:124-175`, `convert_common.hpp:100-158`]. The draft's UHD claims hold where I checked them. What is wrong is the **staging** (S2 lands a relation that is false on the Mock and the FakeDevice until S3/S5), the **Python surface** (D4, D6 add scope and one silent reinterpretation), and **S3's hardware evidence** (it arrives after the push). Three majors, all fixable without touching D2.

## My failure scenarios (written before the draft's §2–§7)
| # | Sequence | Wrong outcome I expected | After reading |
|---|---|---|---|
| 1 | Mock quantizes "as UHD does"; UHD picks SSE, generic or AVX2 converter | Mock ≠ X310 by 1 LSB depending on host build and buffer alignment | Resolved: after S3 UHD converts nothing, `Q` is ours. Hazard confirmed in today's code [V above] |
| 2 | `D` written as `q / 32767.0` | cf32 view differs from today's UHD bits for some codes | Resolved: draft's `D = fl32(q·fl32(1/32767))` is UHD's `T(int16)*float(scale)` [V `convert_common.hpp:163-169`; `rfnoc_rx_streamer.cpp:249-256`] |
| 3 | `Block` link on `rx0`, drop link on `rx0_sc16`; consumer stalls | RM-38's per-port rule admits it; one view's discard starves or desynchronizes the other | Resolved: refusal extended to the stream. Today's rule is per port [V `crates/ezsdr-radio/src/rx_link.rs:10, 19-21`] |
| 4 | Link both views on the Mock before the Mock quantizes | `cf32 ≠ D(sc16)` | **Open → Major 1** |
| 5 | Add ports to the tree | Existing exact port-list tests and spec Test lines go false | Open → Minor 1 |
| 6 | Host `D` replaces UHD's SIMD converter for cf32 | cf32 receive slower at 200 MS/s | Not a regression [I]: today already writes sample by sample [V `crates/ezsdr-radio-uhd/src/provider/rx.rs:754`]; E3 measures it |
| 7 | X310 delivers code −32768 | cf32 below −1; Mock never produces it | Resolved (§1.2, D7) |
| 8 | Bytes of one format read as the other | Silent reinterpretation | Avoided on the protocol (TX stays cf32); **reappears in Python → Major 2** |
| 9 | Session wants a format per capture | Both views always linked, no saving | Avoided: one recorder, `D` in Python |
| 10 | `cpu_format` string and element type disagree | UHD writes 8 B into 4 B slots; no Fake test sees it | **Open → Major 3** |
| 11 | Python keeps a hard-coded 8 | Half-length or garbage arrays | S4 lists them [V `python/ezsdr/session.py:227, 250, 788, 982, 993`]; inference by division → Minor 2 |

## Major findings
1. **S2 lands a view relation that is false until S5 (Mock) and S3 (FakeDevice).** S2's Mock sc16 view is `Q` of an unquantized cf32 value (draft §4 MR-13 row), yet S2 writes RM-2's relation and tests `cf32 == D(sc16)` "on the Mock and the FakeDevice" (§6 S2).
   - Sequence: after S2, Mock `rx_test_pattern: ramp`, drop links on `rx0` and `rx0_sc16`, tick k=1. cf32 re = 1/65 536 = 1.5259e-5 [V `crates/ezsdr-mock-radio/src/lib.rs:703-705`]; sc16 = `Q` = rne(0.49998) = 0; `D(0) = 0 ≠ 1.5259e-5`. Either the test is red or the spec text is false for two steps. Adjacent ramp ticks also share one code, so the sc16 view has no unique tag until S5. The FakeDevice has the same problem for any off-grid fake sample.
   - Fix: reorder. **S1 now → (#122) → S3 → S5 → S2 → S4.** The Mock and the UHD Module hold codes first; S2 then only exposes them, and the relation is true from its first commit. This deletes S2's interim "`Q` of UHD's fc32" path and E2, whose only purpose is to judge that interim.
2. **D6's dtype sniffing reinterprets and refuses arrays that work today.**
   - Sequence A: `sdr.tx.repeat(np.array([1, 0, -1, 0]))` (int64). Today: sent as amplitudes ±1.0 [V `python/ezsdr/session.py:166-174`]. After S4: `Error` ("any other integer array").
   - Sequence B: `waveform(np.zeros((1, 2), dtype=np.int16))`. Today: 1 channel × 2 samples. After: 1 sample of (I, Q). The same shape means different things by dtype, silently.
   - Fix: no sniffing. Either defer (the draft itself records no need, A5) or one explicit function `ezsdr.from_sc16(q)` (= `D`, the same function `capture()` uses), whose complex64 result goes through the unchanged `waveform`.
3. **S3 reaches `main` on FakeDevice evidence only; E3 is "after S3".** S3 changes the element type across the FFI for every hardware user, and the FakeDevice cannot observe the format string it never parses [I].
   - Sequence: S3 pushed; on an X310 `capture(1000)`. If the string/type pairing or a buffer length in samples vs bytes is wrong, UHD writes past a 4 B slot: memory corruption, not a test failure.
   - Fix: S3 waits on its work branch for a receive-only hardware smoke (no attenuator needed): 1 and 200 MS/s, both boards, block length and E0's grid check on the sc16 view, then one TX loopback with the attenuator check. Precedent: handoff's landings held for the bench. Also assert `size_of::<Iq>()` against the format in the one pairing definition.

## Minor
1. S2 edits existing tests, not only "a new acceptance file": `crates/ezsdr-radio/tests/channels.rs:526`, `crates/ezsdr-mock-radio/tests/mock_layout.rs:442, 497`, `mock_radio.rs:683` [V]. SC-5's *Test* line cites `mr_02…` "for the Port contract being cf32" [V `design/02-stream-contract.md:183`]; the draft lists SC-5 as unchanged. None is in #122's file list [V its design §8].
2. Bytes per sample inferred from `size_bytes ÷ accounted samples` weakens today's strict check [V `session.py:982-987`]: a cf32 artifact whose continuity accounts for exactly half its bytes would be read as int16 instead of raising. Take the format from the feed port's name (the binding is in the profile and in a Run's Manifest) and keep the equality check.
3. "Mock values and golden hashes change once (S5)" is false under the draft's order: S4 already changes every default capture to `D(Q(x))` and halves sizes and hashes. With Major 1's order values change once (S5) and bytes once (S4).
4. E3's "both views bit for bit" trial is vacuous on hardware after S3: both come from the same codes through our own `D`. Keep it as a Fake/Mock test; on the bench use the grid check and a level comparison against a pre-S3 record.
5. D3 should tell the owner that `keep=True` files become `ci16_le`. External tools often scale by 32 768, we by 32 767 [I].
6. The TX-side claim (no DUC residual with fc32) has no hardware evidence; E0 is receive only. Worst case is a level change of about 1.7e-5 relative [I], so it needs a note, not a sweep.

## Alternatives
- **Recommended:** D2 as decided, with the order S1 → S3 → S5 → S2 → S4, no interim path, no E2, and a Python surface of one function (`from_sc16`) instead of `raw=` on five entry points plus sniffing.
- **Rejected — A2 (binding format key):** feasible without a Kernel change (the tree is already built from the binding), but one format per stream breaks every cf32 Spec once the default goes sc16.
- **Rejected — a `contract` field on `ArtifactRef`:** cleaner than inferring, but a schema change the port name makes unnecessary.
- **Rejected — keep S2 now with an honest interim text ("sc16 = Q(cf32) until S5"):** lands something beside #122, but writes, reviews and mutation-tests a rule and a code path that two later steps delete.

## Owner decisions
| D | Verdict | Reason |
|---|---|---|
| D1 When | **Change** | Only S1 now. S3, S5, S2, S4 after #122 in that order (Major 1); S5 and S4 edit `crates/ezsdr-server/tests/protocol.rs` and `session.py`, which lane 2 holds |
| D3 Default recorder sc16 | Agree | It is what justifies the views; switch after S5; state the `ci16_le` consequence |
| D4 `raw=True` | **Change: defer** | `Session.read()` already returns the bytes [V `session.py:972-974`]; `np.frombuffer(…, "<i2")` is the raw path. Five entry points for no recorded need |
| D5 Mock models the wire | Agree | One rule on both Providers; do it before the views |
| D6 int16 waveforms | **Change** | No dtype sniffing (Major 2); explicit `from_sc16` or defer |
| D7 Mock clip = `Q`'s saturation | Agree | UHD's bulk path saturates to −32768 too [V `_mm_packs_epi32`, `sse2_fc32_to_sc16.cpp`]; RM-2 must state the cf32 minimum `D(−32768)` |
| D8 Bench | **Change** | Drop E2; a hardware smoke gates S3's push (Major 3); replace E3's vacuous compare (Minor 4). E1's rule (≥ 8/10 vs ≤ 2/10, both boards, 10 trials, ABAB) is sound |
| D9 KL texts | Agree | With the new order KL-16 needs no interim line; under the draft's order it would, from S2 to S5 |

## Check of the draft's evidence (UHD v4.10.0.0, fetched with `gh api`)
- Receive scalar `1/32767.0`, graph scaling 1.0 when `scaling_in` is invalid: **V** `host/lib/rfnoc/rfnoc_rx_streamer.cpp:249-256`; `rx_streamer_impl.hpp:380, 406`.
- DDC sets `scaling_out` only if `scaling_in.is_valid()`; residual formula: **V** `ddc_block_control.cpp:364-366, 404-405, 619-638`.
- No `scaling` setter in `radio_control_impl.cpp`, `x300_radio_control.cpp`, `multi_usrp_rfnoc.cpp`: **V as a search** (`grep -n -i scaling` on each, 0 hits); other blocks not searched, so the conclusion stays **I** plus E0.
- fc32→sc16_chdr: bulk `_mm_cvtps_epi32` + `_mm_packs_epi32`; one scalar head sample at 8-byte alignment; scalar tail; scalar path `clamp<int16_t>` then `T(v)` (truncation): **V** `sse2_fc32_to_sc16.cpp:124-175`, `convert_common.hpp:100-106, 140-158`.
- sc16 ↔ sc16_chdr is a memcpy: **V** `gen_convert_general.py:66-77, 245-256`.
- TX streamer scaling `32767.0`: **V** `rfnoc_tx_streamer.cpp:260-263`.
- Repository claims spot-checked: tree and port contract **V** `crates/ezsdr-radio/src/channels.rs:442-448`; fc32 hard-coded **V** `crates/ezsdr-radio-uhd/src/uhd.rs:533-536, 1004, 1100`; sc16 contract **V** `crates/ezsdr-kernel/src/contract.rs:205-209`; Python lookups **V** `session.py:953-959`.

## Notes
- Python's `D` is a second implementation of the rule (failure-mechanism "a rule implemented twice"); the draft's Mock differential test is the right pin. Keep it exhaustive over all 65 536 codes.
- Ramp-indexed Python oracles are not at risk from a wider tolerance: the test ramp steps 5e-4 per sample [V `python/tests/test_easy_api.py:38-50`]. I withdrew that scenario.
- The port set is a v4.0 freeze item (draft §6); each new host format costs one port per stream. Acceptable for UHD's four formats.

## Not checked
- E0's `grid.py` and `roundtrip.py` were not rerun; the bench logs were not opened.
- The "about 330 uses of `Iq`" count, the libuhd image's CMake flags (AVX2 off), sc8/sc12 converter coverage, `benchmark_rate` defaults.
- `bundle.rs` (multi-device) port handling under two views; `ezsdr-server/src/catalogue.rs:285`; EA-17a–d texts line by line; KL-52.
- Whether any Manifest or plan hash covers the Provider tree (S2 blast radius beyond the four test sites above): searched only `sha256:` literals (`grep -rn "sha256:[0-9a-f]\{16\}" crates python schemas` → `crates/ezsdr-kernel/tests/hashing.rs`, `spec_binding.rs` only).
- No build or test was run.
