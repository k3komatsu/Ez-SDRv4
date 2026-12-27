# A radio claims only what a user gets (B6, B7, B16, R04, B17): dispositions

Reviews of the code, 2026-12-28: Opus FAIL (4 major, 8 minor), Neon FAIL (3 major, 4 minor).

| Finding | Disposition |
|---|---|
| Opus m3, Neon 1: a coercible phase key lets a Provider report a weaker guarantee | taken: the key is not coercible again (row RC06) and the Provider's note is gone; the refusal is the Kernel's, and KL-32 quotes it. SB-7's text now states the declared capability. Not taken: Neon's new Provider method for a rejection note |
| Opus M4: MockRadio keeps its transmit phase over a transmit retune | the simulation's change makes MockRadio redraw it; KL-3, KL-16 and KL-32 are written for that end state |
| Opus M1, M2, m1, m2, Neon 2, 3, 7: rules, Vision, limitations, README and comments that still name what left | taken |
| Opus M3: KL-69 names a `block` feed, which is refused | taken |
| Opus m4: the `block` text says nothing is ever dropped | taken: `BackPressure::Block` says who drops; schemas regenerated |
| Opus m5: a timed setting to a stream is refused with an address that is refused too | taken: the instant is refused first, in both Providers (rows RC08, RC09) |
| Opus m6: no test holds KL-32 out of `ideal`'s refusal | gone with the note |
| Opus m7: renamed tests | given to `rules.py --renames` |
| Opus m8: derives, a doc citation and a comment left over | taken |
| Neon 4: archived records edited by hand | taken: restored byte for byte; the test drops the withdrawn rows when it loads them |
| Neon 5: MockRadio's resource name is empty before `prepare` | not taken: no Action reaches a radio before `prepare` |
| Neon 6: a debug print and test gaps | taken: the print, and the tree equality under a `sim.radios` override. Gone with the note: the `ideal` and coercion asserts. Not taken: a second radio name (rows RC03, RC04 already show the name is the Spec's and not the instance's) and a schedule's stream target (a schedule carries an instant, which is refused first) |
| Opus, seen outside the change: a transmit channel in no stream was called a receive channel | taken (RC10) |
