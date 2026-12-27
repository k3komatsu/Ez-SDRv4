# Simulated noise by instant and the simulation's spellings (D16, B12, B13, B14, B18, KL-20): dispositions

Reviews of the code, 2026-12-28: Opus FAIL (1 major, 5 minor), Neon FAIL (5 major, 6 minor). Both read the code; neither ran the Rust tests or the mutation rows.

| Finding | Disposition |
|---|---|
| Opus 1, Neon 7.2: another stream's restart changes the receive LO phase, so the samples | taken: a tune's phase is draw `n` (the instant) of a stream per radio and channel (MR-34). The other draws of the Mock do not move with another stream: the phases of `prepare`, the block jitter per stream, the transmit stages named by their burst's start |
| Opus 2, Neon 7.1: lost samples shift a random receive stage's later draws | named in KL-18; changing the stage interface is not wanted |
| Neon 7.3: a fault moves the later block edges under `block_len_jitter` | named in KL-18: a draw by instant would not re-align the edges, and no sample value depends on them |
| Opus 3, Neon 2.1: `AdmissionCheck::reads_outputs` is public Kernel surface only one path honours | taken: removed, and `validate` gives every check the resources alone (SB-30). No shipped check reads an output's `params`, a Sink's own values are judged at `prepare`, and an opt-in method can be added later (the orchestrator) |
| Neon 2.2: a resource that is no radio is called one | taken: the refusals say `resource` |
| Opus 4, Neon 11: the reason of 2^53 is given for seeds it does not fit | taken: each bad seed has its own reason (SE-2) |
| Opus 5, Neon 3, 8: stale texts, the Vision example and KL-28 included | taken |
| Opus 6, Neon 5: a negative instant's value is not pinned; the modulus is unstated | taken: exact equality with `ezsdr_sim::draw`, and CH-5 states 2^64 |
| Neon 1: the lost-samples test lost none | taken: `rx_sequence_error`, with a gap asserted; it fails with a sequential generator |
| Neon 4: a lock and an allocation per noisy sample | taken: the stream is returned by the one lock and Box-Muller runs outside it |
| Neon 6: degenerate dot ids, an empty id, the order of the two refusals | taken (CH-13) |
| Neon 9: an `ideal` rate above the root rate shares noise between samples | taken: MockRadio refuses it (MR-7) |
| Neon 10: no `validate` test with the real checks and an output's name; UR-12 tested for `connect` alone | taken: both added |
| A review of another lane: the Mock's transmit LO phase survived a transmit value change that tunes the USRP (UR-26) | taken: a burst of another value generation takes an untimed tune (MR-34, KL-3, KL-16). KL-32 names both sides already |

Re-check, 2026-12-28 (Neon, on the change stacked on the radio claims): no fault in the code; one major and five minor text faults (SE-6's stream names, SB-30's test line, KL-20's archive entry, two table rows, three comments, four wordings), all taken.
