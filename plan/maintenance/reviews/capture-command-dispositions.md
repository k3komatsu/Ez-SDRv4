# A capture is a command, not a setting (B11): dispositions

Reviews of the code, 2026-12-28: Opus FAIL (2 major, 5 minor), Neon FAIL (1 major, 6 minor).

| Finding | Disposition |
|---|---|
| Opus 1: a schedule's command of a Vocabulary the Spec does not require | taken: `validate()` refuses it, SB-11 and SB-16 say it (row CAP-8) |
| Opus 2, Neon 1: a refused update does not show the command at admission | taken: one helper writes the text for `validate()` and KC-24 step 5, for an output target (rows CAP-4, CAP-9) |
| Opus 3, Neon 5: RS-13a's refusal does not list the verbs | taken: all of the namespace's verbs (row CAP-10). Not taken: the refused old key keeps MA-34's text (pre-release), and the hint lists `cancel` beside `capture` for a count |
| Opus 4: a capture aimed at a radio now marks artifacts | stated in the Changes rows of HD-6 and SB-16; no refusal by target role is added |
| Opus 5: a bad count in a schedule is found when served | stated in the same rows: the receiver judges a command's `params` |
| Opus 6, Neon 2, 3, 6, 7: stale texts | taken |
| Opus 7: NX-7 reads as if every component Command fails the step | taken: the clause names KC-24 step 3b |
| Neon 4: nothing tests the namespace of `is_capture` | taken (row CAP-11) |
