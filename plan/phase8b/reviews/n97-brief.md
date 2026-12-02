# #97 (note 53 S1) — `read` streams a file through a 64 KiB buffer; the client allocates once

Worktree `~/local_work/Ez-SDRv4-n97`, branch `work/n97` (base main `df2db852`). Edit this worktree only; do not commit, stash, push, reset or switch branch (the orchestrator commits). Never touch `~/local_work/Ez-SDRv4` (the main tree), `~/local_work/Ez-SDRv4-8b4` (another lane works there) or `~/local_work/Ez-SDRv4-bench`. Work dir `~/.cache/ezsdr-fixes/2026-12-02-n97/`. The worktree builds into `~/.cache/cargo-target/Ez-SDRv4-n97` (its `.cargo/config.toml`).

**Risk: not risky** (note 53 §6: no queue, deadline, identity, lifecycle, FFI or fake boundary changes; a failure midway takes the existing EA-15 path). No test plan step. **Implementer mode**: you write production, tests, spec text and mutation rows yourself; self-review waived; the orchestrator reviews, then Sol.

## Binding inputs (decided by the owner 2026-11-20; do not relitigate)
- `plan/phase8/53-capture-in-memory.md` §3 (d) (the decision D8 and what it rejects), §4 **S1** (Q1–Q9: each sequence and its expected result), §5 rows for EA-13, EA-15, EA-16, EA-17 marked S1, §6 the S1 row (files and test names) and the mutation-row intents for S1 (the copy length, the allocation order). `plan/phase8/reviews/n73-decisions.md` D8, and Fable's m4/m5 in `plan/phase8/reviews/n73-fable.md`.
- The refresh of note 53 against today's main: `~/.cache/ezsdr-fixes/2026-12-02-n73/design.md` §3.1 and the S1 row of its sketch (line numbers moved since 11-20; it notes `count()` was already removed by #128 — not S1's concern).
- Only S1. S2–S4 (the in-memory store, `mem:`, `capture_memory`, `CaptureGap`, `pieces`, `keep=`) are NOT in this step.

## Scope
1. Server: `Handled`'s body becomes bytes or (file, length); `read` opens the file and takes `metadata().len()` (failure → error `io`, frame intact); `write_reply` writes the header with `body_bytes = len`, then copies exactly `len` bytes through one 64 KiB buffer; a file shorter than `len` or unreadable midway returns `Err` (the server then ends through `Drop for Server`, writing the Manifest — EA-15). The frame format does not change.
2. Client (`python/ezsdr/_client.py`, `session.py`): `result()` allocates a `bytearray` of the artifact's `size_bytes` **before** sending `read`, and `readinto`s the body when `body_bytes` matches; on a mismatch it reads the whole body into a new buffer and raises `Error` (the Session continues). One channel is returned with `np.frombuffer` (no copy); several channels keep today's one transpose copy. The public `Session.read` still returns `bytes`.
3. Tests: Q1–Q9 with the names note 53 §6 gives (Q3 in its own test binary so that no other test raises the process's `VmHWM`; Q3's 3 GiB file is sparse and must live on /tmp, never on the SSD — if /tmp cannot hold the sparse file's metadata, say so). Every existing test that reads `handled.body` moves (`tests/protocol.rs` helper).
4. Spec: EA-13, EA-16, EA-17 in rule format (AGENTS §2; `design/16` is not yet DA-1 rewritten, so only do not grow markers and long lines), EA-15 checked unchanged; the *Changes* row. KNOWN_LIMITATIONS: no entry needed unless you find one the change makes false (KL-21, KL-27: check and list).
5. Mutation rows (Rust token anchors, other files exact substrings, smallest unique text, killer named) for the copy length, the allocation before send, the size-mismatch check and the one-channel no-copy.

## Checks before reporting (foreground, wait for each)
`cargo fmt --all`; `cargo clippy --workspace --all-targets -- -D warnings`; `cargo test --workspace` (run locally, the host has 16 cores — keep `-j` modest, another lane is running); the Python suite (`PYTHONDONTWRITEBYTECODE=1`, venv `~/.cache/ezsdr-venv`, `EZSDR_SERVER` = this worktree's built `ezsdr-server`); Python 3.9 as handoff §5 says if you touch syntax that 3.9 might not have; `PYTHONDONTWRITEBYTECODE=1 python3 plan/maintenance/tools/rules.py --base df2db852` (allow 10 minutes); new rows via `REMOTE_SSH="ssh -o BatchMode=yes" PYTHONDONTWRITEBYTECODE=1 ~/.cache/ezsdr-fixes/tools/simq python3 plan/maintenance/tools/remote/remote_mutate.py <list> sim02:4,sim03:4 <ids>`, all killed. Failing-first: for each new test that fails on the old code, the key failing line.

## Rules
Mutation rows only via `remote_mutate.py` (never `mutate.py` locally, never a mutant in a tree). Build output never in the tree. Temp files on /tmp. Kill by PID only, never `pkill -f`. `chmod 644` new files. Do not touch `plan/maintenance/failure-mechanisms.md`, `KNOWN_LIMITATIONS.md`, `handoff.md`, `AGENTS.md`. Errors seen in earlier steps: no new mechanism the note does not need; no helper hiding a test's sequence; no wall-clock oracle.

Report (Japanese, short): diff stat (prod / test / spec / rows separately); tests added with failing-first lines; rows and outcomes; spec rules changed; KL entries checked; deviations from note 53; open questions.
