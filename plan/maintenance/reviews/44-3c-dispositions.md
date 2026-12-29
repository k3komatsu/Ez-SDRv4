# Dispositions: sub-step 3c, a repeat played from the device's memory is answered

Reviews of 2026-12-29 on `db101320`, which also holds the refusal of a burst booked after the Run's stop: Opus PASS (3 minors; 3,298 random scripts and 8,218 runs with a loss, a `Stop` or the Run's end at a random lock, no breach while the Run lives), Neon PASS (5 minors, all of tests). Nothing was sent or played after the Run's stop that was not already claimed.

| # | Finding | Decision |
|---|---|---|
| 1 | Opus 1: a `Stop` after which the port reported its own end, but the close failed, is told as "may still be transmitting" | Accepted: that part is said only when the port gave no sign of an end. The other text says that the port went silent but could not be closed, and that the radio is not usable until the device is opened again. Tests: both ways, also a STOP call that fails; a row for the choice |
| 2 | Opus 2: when `Provider::stop` gives up on an owner after 1 s in the middle of an issue, its start gets no answer | No code change: the Run is over, and RM-44 promises an answer while it lives. The sentence in `44-3b-dispositions.md` that a second look has nothing to find holds for an owner that is joined; corrected there |
| 3 | Opus 3: `stop_told` is not needed | Accepted: `unconfirmed` is taken when it is told |
| 4 | Neon 1: no test in which a confirmed `Stop` comes before a settlement of another cause that fails; two causes missing | Accepted, with a row for the flag that is not cleared, and the two causes |
| 5 | Neon 2, 3, 4: a loose assert in the partly issued repeat; the lateness that cannot be told for want of a floor; a full queue and a failed time read as reasons of a refused play | Accepted; the floor with a row, if a rig can reach it, else say so |
| 6 | Neon 5: the random lane books one repeat per rig | Not changed: row 4's test holds the state that outlives a booking, and Opus's scripts booked several |
