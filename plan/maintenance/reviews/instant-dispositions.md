# The client's instants (EA-16j): dispositions of the review

Review: [Neon](instant-neon.md), 2026-12-30, on the first commit. FAIL with three majors.

| Finding | Disposition |
|---|---|
| Major 1: an instant whose `domain` is changed in place counts on its old clock | repaired: it raises `Error`; rows ITM-9 |
| Major 2: a document less an instant raises `TypeError` | repaired: `__rsub__`; row ITM-10 |
| Major 3: a SampleClock on a root that is not the primary one has no rate | repaired: the rate is the record's `nominal_rate`, which the Kernel derives exactly (TM-10); a difference takes the rate from whichever side knows it |
| Minor 4: `status` is asked before the arrays are allocated, and once per run of an unlisted clock | the order is repaired; the repeat is left: a server lists every clock of its Run |
| Minor 5: a document whose `ticks` is a bool or a string compares | left: no document the server or a Spec writes has one |
| Minor 6: `t.copy()` is a plain dict | repaired |
| Minor 7: a start instant on another clock than `now` fails in the constructor | left: both are on the primary root (EA-10) |

[Re-check](instant-recheck-neon.md): PASS, two minors. A document less an equal instant was `-0.0`: repaired. An instant whose `domain` was deleted raises `KeyError`: left, it says what is missing.

Checked beside the review: comparison and difference on 20,000 random sets of clocks agree with exact fractions.
