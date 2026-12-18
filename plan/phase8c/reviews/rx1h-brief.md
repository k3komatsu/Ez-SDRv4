# RX-1 の頭：`replay` → `tx_replay` の改名と envelope の `replay: { tx }`（brief）

**危険：なし**（振る舞いを変えない置き換え．AGENTS.md §9 の非 risky の段：test plan と plan review はなし，sub-step review は Neon だけ）．
設計：`plan/phase8c/02-rx-replay.md` の §14.1「RX-1 の頭」，§4（行 102 の envelope，行 138 の refuse の文），末尾の owner 決定の Q2 と再確認-B．作業 tree：`~/local_work/Ez-SDRv4`（branch `work/rx1-head`，main から切った．commit と push は orchestrator）．

## 変えるもの
1. **selector／binding の鍵 `replay` を `tx_replay` に**（意味は今の「送信を Replay で」そのまま）：
   - `crates/ezsdr-radio/src/channels.rs:212` の読み取りと refuse の文（`the layout's `tx_replay` must be a Bool`），`crates/ezsdr-radio/src/x3xx.rs:23` の `SELECTOR_KEYS`，`crates/ezsdr-radio/src/measurement.rs:695`．
   - UHD binding の鍵（`ezsdr-radio-uhd` の `from_binding`，UR-5 の refuse の文）．Mock の MR-2 の文．
   - 旧鍵 `replay` は今の「知らない鍵」の refuse に落ちること（新しい特別扱いは作らない）．その test を一つ（Mock と UHD のどちらの道でも，旧鍵が知らない鍵として refuse されること）．
   - test と fixture の selector／binding の `"replay": true`（`grep -rn '"replay"' crates python` で拾う．Python `python/tests/test_easy_api.py:269`，bench の `tests/common/replay_run.rs` も）．
2. **envelope の `replay` object を `replay: { tx: {...} }` に**：今の送信の五つの項目（`tx_issue_lead_ns` など）は `replay.tx` の中へ．`rx` はまだ足さない（RX-2）．`schemas/radio/envelope.v1.json` の `ReplayTerms` を `{ tx: ReplayTxTerms }`（`tx` は省けるが，今は送信の Replay radio だけが object を書くので実際は常にある．`additionalProperties: false` は保つ）に．schema が Rust から生成されるなら生成元を直して `plan/maintenance/tools/` の生成の手順（`build_file_schema` か README）で作り直す．版は上げない，`SCHEMA_CHANGELOG.md` は触らない．`schema_freeze` の test が通ること．
3. **変えないもの**：Manifest の `replay` 節の名前，async の行の `replay: true`，`ReplayInfo` など Replay block の記録を指す名前，bench の記録（`bench/`，`plan/phase8*/` の過去の記録）．
4. **spec と KL の文**：selector の鍵を名指す所だけ `tx_replay` に（`design/07-radio-model.md` RM-20 の envelope と RM-28，`design/09-*.md` の MR-2 と MR-43，`design/18-uhd-radio.md` の UR の鍵，`KNOWN_LIMITATIONS.md` KL-58 など．`grep -rn "\`replay\`" design KNOWN_LIMITATIONS.md` で拾い，鍵を指すものだけ直す）．各 spec の `## Changes` 表に一行（日付 2026-12-18，「selector の `replay` を `tx_replay` に改名，envelope の `replay` を `{ tx }` に〈02-rx-replay.md Q2，再確認-B〉」）．規則 ID は変えない．DA-1 の形を保つ．
5. **mutation の行**：`plan/maintenance/tools/mutations.json` で旧鍵の文字列を anchor や置き換えに持つ行を新しい鍵に．`python3 plan/maintenance/tools/rules.py` が 0 件（anchor はちょうど一度）．

## 確かめること
- `cargo fmt --all`，`cargo test --workspace`（build output は tree の外：`.cargo/config.toml` のとおり．重い test は `workflow-ops.md` §4 の `rdev.py` を使ってよい），Python の test（`PYTHONDONTWRITEBYTECODE=1`），`rules.py` 0 件．
- `grep -rn '"replay"' crates python` の残りが，Manifest の節，async の行，envelope の外側の object 名，記録を指すものだけであること（残りを一覧で返す）．

## 返すもの（日本語，60 行以内）
変えたファイルの一覧と要点，旧鍵の refuse の test，残した `"replay"` の一覧と理由，test と rules.py の結果，spec で直した規則 ID．commit はしない．
