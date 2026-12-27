# Dispositions: the record's numbers, instants and names (A16, A22, A25)

Reviews of 2026-12-27 and 28: Opus (FAIL) and Neon (FAIL) on the change, Neon on the fixes (PASS). No hardware run.

| Finding | Disposition |
|---|---|
| Opus (major): after A25 both event paths deliver the same object, so no test told UHD's hot path from its control path | taken: the UHD test taps the sink's routes; the mutant that takes the control path is killed |
| Neon: a decoder could be registered for a kind another Module owns | taken: refused (RS-32d) |
| Both: rules, KL entries and a tool that described the byte arrays | taken |
| Neon's re-check (minor): the refusal of a foreign decoder is worded as a namespace refusal | left: it refuses rightly and only a Module's author sees it |
