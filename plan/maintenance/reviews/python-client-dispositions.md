# Dispositions: the Python client (B5, B10, B19, B20, D7, D8, D21)

Reviews of 2026-12-28: Opus (FAIL, two majors) and Neon (FAIL, four majors) on the change, Neon on the fixes. A blind prediction of six programs. No hardware run.

| Finding | Disposition |
|---|---|
| Both (major): names of a radio other than `radio=` raised `KeyError`, and a bare one lost its shape | taken: the owning radio is looked up; the test's table no longer knows every name |
| Both (major): `wait_for` with a kind that never occurs read every returned event again (200 events: 20 301 requests, 16 s) | taken: every kind waited for advances |
| Neon (major): names out of order were refused after devices opened | taken: the server judges the order, before the Session directory is made; the client's check is gone |
| Neon (major), Opus m1: assignments that set nothing still passed on the lists, `Radio`, `Session`, `Output`, `RunResult`, `CaptureRequest` | taken; assigning an item of a list stays possible |
| Neon 5: `unittest.mock.patch.object` on a public method is refused | left: it is an assignment, and the rule is the owner's |
| Opus m2 to m6, Neon 6 to 9: texts, fixtures, rows | taken |
| Neon's re-check: the order test used the Mock, which opens no device; one stale fixture | taken: a UHD profile on the tracked opener |
| Blind prediction: `connect` did not say that a bare channel is allowed, nor that receive runs when it returns; `wait_for` did not say that a string is refused | taken in the docstrings |
| Gate of 2026-12-28: the rows of the identity's hash and continuity survived, because a `mem:` URI now names its Run and refuses alone | taken: each part is tested alone; both stay for files that two Sessions write in one directory |
