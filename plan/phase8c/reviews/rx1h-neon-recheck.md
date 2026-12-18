### 指摘 1–5 の再確認
1. **[Fixed]** `KNOWN_LIMITATIONS.md:19` (`:19, :38, :68, :71, :83, :267`) を `tx_replay` に、`KNOWN_LIMITATIONS.md#L247` を `replay.tx` に全 7 か所修正済み。
2. **[Fixed]** `crates/ezsdr-radio/src/lib.rs#L603` と `schemas/radio/envelope.v1.json#L199` の `description` を `` `tx`'s field names ... `` に一致更新済み（JSON 妥当）。
3. **[Fixed（#5 分の追記漏れあり）]** `design/07-radio-model.md#L638`（`RM-40` 追加）と `design/18-uhd-radio.md#L1306`（`UR-21` 追加）は反映済み。ただし下記「修正による新規問題」のとおり、#5 で変更した規則 ID が `:1306` に抜けている。
4. **[Fixed]** `design/09-mock-radio.md#L48` と `design/18-uhd-radio.md#L221` の `*Test:*` 説明文を `tx_replay` に更新（test 関数名は維持）。
5. **[Fixed]** `crates/ezsdr-radio-uhd/src/device.rs#L140`, `crates/ezsdr-radio-uhd/src/provider/replay/arm_tests.rs#L229`, `crates/ezsdr-radio-uhd/tests/fake.rs#L16452`, `design/18-uhd-radio.md#L129` / `design/18-uhd-radio.md#L349` / `design/18-uhd-radio.md#L469`（UR-2b/13d/39）、および `plan/maintenance/tools/mutations.json#L47877-L47878` / `plan/maintenance/tools/mutations.json#L51514`（RP2A-50, RP2B-234）まで `(selector tx_replay)` に統一済み。

### 鍵意味の `replay` 残存確認（`tree/` grep）
- **`KNOWN_LIMITATIONS.md` / `python/` / `schemas/`:** 0 件（残存は Manifest 節名・envelope 親名・一般語・test 名のみ）。
- **`design/`:** 現行規則本文は 0 件（残存は過去 `## Changes` 履歴行・今回の改名記録・`design/archive/` のみ）。
- **`crates/`:** 本番コード・旧鍵拒否 test は問題なし。test のコメント・`expect` 文言にのみ旧鍵名が残存（minor）:
  - `crates/ezsdr-acceptance/tests/x3xx.rs#L277`, `crates/ezsdr-acceptance/tests/x3xx.rs#L286-L287`（doc・`expect` 文言）
  - `crates/ezsdr-acceptance/tests/parity.rs#L19`, `crates/ezsdr-radio-uhd/tests/fake.rs#L16124` / `crates/ezsdr-radio-uhd/tests/fake.rs#L16136`, `crates/ezsdr-radio/tests/measurement.rs#L499`, `crates/ezsdr-radio/tests/channels.rs#L1267`（コメント; ほか `8c-2b-1..3` 履歴ヘッダ 3 件）

### 修正による新規問題・退行
- **[Minor]** #5 で変更した `UR-2b`, `UR-13d`, `UR-39` が `design/18-uhd-radio.md#L1306` の `## Changes` 列（現在 `UR-5, UR-21`）に未追記。
- その他退行なし：`rules.rows_exact_once` は 0 件、JSON 構文 OK、DA-1（link 切れ 0・修正行の 1500 字超過 0）、`no_replay()` 全呼出元に不整合なし。

**判定:** **PASS with minors**
**Model:** Gemini 4 Neon
*未実施・注意点:* read-only のため `cargo test`・`pytest`・`rules.py` の git base 比較は未実行（`tree/` に `.git` なし）。
