# Narrow re-check of design v4 (untimed devices) — Opus

Model: Claude Opus 5.5. Read-only; repo at `13e8cc9a`. Nothing built or run.

## Failure scenarios tried first
- S1 H transmit clock registered at `arm` (TM-13e) must carry `estimate: {}` (K-4): which TM-13a registration sentence allows it? -> none (M1).
- S2 A component reads a block from H in the same pass in which H published it: is the end <= `until`? -> no; only the next pass (M2).
- S3 H's first block on a restarted clock is refused under `Full` (RM-38); the next accepted block gets `lost` = its jump or nothing? -> K-8 wording is ambiguous (m1).
- S4 X3xx/Mock caught by the cause-worded K-3/K-4? UHD moves an untimed head onto device time and sends it timed (`ezsdr-radio-uhd/src/provider/tx.rs:1408-1440`), Mock counts exactly -> not caught. OK.
- S5 Coordinator path assuming an exact or T0 origin: only `pipeline.rs:758-778` (T0 lattice from ratios), `pipeline.rs:1270-1276` (RS-19, `ceil_convert`), `state.rs:505-507` (registry read each time); `register_sample_clock` checks no lattice (`time/domain.rs:473-489`). Capture Sink: an `at` before the new origin keeps an absent-`lost` gap (`ezsdr-sink-capture/src/lib.rs:723-727, 750-762`). Claim holds as read.
- S6 Pass race: `paced.rs:108-109, 123` take `t = shared.now()` once; `now_ticks` reads the same Authority the Provider gets as `PrepareContext.time` (`state.rs:439-445`, `module_api.rs:1183`). E14 is right.

## Major
- **M1 K-2 (TM-13a) does not allow the estimated registrations K-4 and K-6 require.** K-2 adds `register_estimated_sample_clock` only "where TM-13b lets it place the origin by estimate" (a receive clock). The H transmit clock (origin fixed by TM-13e at `arm`, record `{}` per K-4/§4.6) and port clocks (K-6) would be registered with `register_sample_clock` per TM-13a's own words, and their records would read as exact. This breaks K-4's "exactly when". Fix: K-2 becomes *"…, or with `register_estimated_sample_clock` when its record carries `estimate` (TM-13d)"*. Add T9's transmit-clock case to TM-13a's Test line.
- **M2 (process) K-3 delivers less than the value recorded in the owner's Q-B decision.** The owner decided on the value "component は入力が `until` 以前と頼れる" (design.md:399). K-3 only promises this for passes that begin after the publish (E14). A component cannot tell which pass it is in, so it still has to keep input past `until` (MA-20). What remains true is that the overshoot is bounded by one pass and does not accumulate. Write-up §4.4:85-86 is correct, but this is a decision premise that was worded around. AGENTS §9 says to bring it back. Fix: one line to the owner before landing ("guarantee = at most one pass late, never accumulating; components still apply MA-20"). No design change is expected.

## Minor
- **m1 K-8 (SC-13).** The wording is "the first block a Provider publishes … a discard (SC-18, SC-20a) included". RM-25 counts a block refused under `Full` as published (07:291, "a block a `Block` link refused counts as published, RM-38"), and RM-38 gives the next accepted block `lost` equal to its whole jump. That is the opposite of §4.5/Astra M4. SC-18 is the UHD overflow rule, not a discard. Fix: *"…on the first block of such a clock that a link accepts, blocks refused before it (SC-20a, RM-38) included, which carries `GAP_BEFORE` and `RESTARTED` with `lost` absent…"*. H1's RM-38 H clause must say the same.
- **m2 K-7 (SC-12).** "after a loss (spec 01, TM-13b)": the new TM-13b sentence says nothing about loss. Cite SC-13 (K-8) instead.
- **m3 §4.1:61 "or do not round the estimated origin (RM-25's H clause)".** RM-25 (07:291) says *every* SampleClock origin is on the lattice and "T0 is a sample instant of every stream". A post-freeze H exception removes that guarantee, so it is not additive. Fix: keep only the first option (H1 limits rates to small numerators and rounds, folding the rounding into `uncertainty_ticks`). Drop "do not round".
- **m4 doc comments become schema text.** `time/domain.rs:150, 196, 217` ("The root tick of sample zero (TM-13b, TM-13e)") end up in the regenerated schemas. In K1, add "(the Provider's estimate when `estimate` is present, TM-13d)".
- **m5 Q0 record (design.md:395) still says "bladeRF の rate の変更で新しい区間".** Add one parenthetical in §13 saying Q-D superseded that clause, so later readers do not take it as live.

## Checked, no finding
- (1) Q-B, Q-C and Q-D are stated faithfully, apart from M2. No B2/T16/KC-17/KC-21a remains except as "not built" records. K-5/K-10 move the text verbatim. No other spec or code cites TM-13e for the radio fact (grep: 09:120, 18:338 and domain.rs cite TM-13e only for the origin at `arm`).
- (2) The list is sufficient with M1. Nothing is unnecessary: K-7 fixes a list that is already stale for RM-25 segments. Post-freeze items (event kind, capability, RM clauses) are additive Vocabulary.
- (3) Dropping "Every v4.0 producer is timestamped" weakens nothing for X3xx or Mock: the exception set only grows by the H case, and continuity/the Sink already handle a first block whose `lost` is absent (SC-13a port case). 02:507 (Vision issue 2) already reserved "the absent case for a future producer". No conflict with MA-20, SC-13a, TM-13a/c/e or KC-24.
- Plan 36 S4 (`reference_ppm` Mock) labels blocks with the device count, so K-4 correctly gives it no `estimate`. Do not let KL text say "no `estimate` = true time".

Verdict: **FAIL** (narrow: M1 is a one-clause text fix and M2 is a one-line owner note. No design point reopens. Once both are applied: PASS with minors.)
