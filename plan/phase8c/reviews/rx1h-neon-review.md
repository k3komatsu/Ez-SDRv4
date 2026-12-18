### 確認結果サマリ (Checks 1–5)
- **(1) Brief 網羅・非変更対象:** code・test・`mutations.json` の変更対象は完了し、保持対象（Manifest `replay` section、`async` 行の `"replay": true`、`ReplayInfo`、`bench/`、`plan/phase8*/`、version・`SCHEMA_CHANGELOG.md`）は未変更。ただし `KNOWN_LIMITATIONS.md` に改名漏れあり（M1）。
- **(2) 振る舞い不変・旧鍵拒否 test:** `SELECTOR_KEYS` の置換と `envelope.replay` の `{ tx }` 化のみで振る舞い変化なし。旧鍵 `replay` は特別扱いなく未知鍵拒否に落ち、Mock（`crates/ezsdr-mock-radio/tests/mock_channel/replay.rs:741`）と UHD（`crates/ezsdr-radio-uhd/tests/fake.rs:16141`）の両経路で test 済み。
- **(3) 旧鍵 reader 残存 (`tree/` 全 grep):** Rust・Python（`examples/` 含む）・schemas・tools に旧 selector 鍵 `"replay"` や旧 flat `envelope["replay"]["tx_*"]` の reader なし。`mutations.json` 全 6 list で `rules.rows_exact_once` は 0 件。
- **(4) Schema と RM-20 / RM-40:** `schemas/radio/envelope.v1.json:49` は `RadioEnvelope`・`ReplayTerms`・`ReplayTxTerms` すべて `additionalProperties: false` を維持し、構造は RM-20 / RM-40 と一致。`replay` の `description` 文のみ旧構造のまま（m1）。
- **(5) Spec DA-1・規則 ID・Changes 行:** 規則 ID の変更・重複なし、DA-1（link 切れ・history marker・1500 字超の増加）問題なし、変更した 3 spec すべてに `2026-12-18` の `## Changes` 行あり。ただし一部規則 ID の記載漏れと Test 行の旧鍵表記あり（m2, m3）。

### 指摘事項

1. **[Major] `KNOWN_LIMITATIONS.md` に旧 selector 鍵 `` `replay` `` と旧 envelope 参照が 7 か所残存**
   - 箇所: `KNOWN_LIMITATIONS.md:19`, `KNOWN_LIMITATIONS.md#L38`, `KNOWN_LIMITATIONS.md#L68`, `KNOWN_LIMITATIONS.md#L71`, `KNOWN_LIMITATIONS.md#L83`, `KNOWN_LIMITATIONS.md#L247`, `KNOWN_LIMITATIONS.md#L267`
   - 問題: brief §4 が `` grep -rn "`replay`" design KNOWN_LIMITATIONS.md `` での洗い出しを指示しているが、KL-58 Symptom しか直っておらず、At a Glance・KL-2・KL-5・KL-49・KL-16 が拒否される旧鍵 `selector \`replay\``（L19 は `` use `replay` ``）を案内したまま。KL-58 Workaround（L247）も `object \`replay\`` のまま。
   - 修正: L19/38/68/71/83/267 の `` `replay` `` を `` `tx_replay` `` に、L247 の `` object `replay` `` を `` object `replay.tx` `` に修正する。

2. **[Minor] `RadioEnvelope::replay` と schema の `description` が旧 flat 構造のまま**
   - 箇所: `crates/ezsdr-radio/src/lib.rs#L603`, `schemas/radio/envelope.v1.json#L199`
   - 問題: `its field names are the key names without the ... prefix` は `replay` 直下に 5 項目があった旧構造の説明で、RM-20（`` `tx`'s members ``）および新 `ReplayTerms` と食い違う。
   - 修正: `lib.rs:603` を `tx` 側メンバーを指す文（例: ``The Replay terms (RM-40), written only for a Replay radio; `tx`'s field names are the key names without the `radio.perf.` / `radio.timing.` prefix.``）に更新し、`EZSDR_UPDATE_SCHEMAS=1` で `envelope.v1.json` を再生成する。

3. **[Minor] `## Changes` 行の規則 ID に変更済み規則が 2 件抜け**
   - 箇所: `design/07-radio-model.md#L638`（`design/07-radio-model.md#L411` を変更）, `design/18-uhd-radio.md#L1306`（`design/18-uhd-radio.md#L408` を変更）
   - 修正: `RM-20, RM-28, RM-29` → `RM-20, RM-28, RM-29, RM-40`、`UR-5` → `UR-5, UR-21` に追記する。

4. **[Minor] Spec の `*Test:*` 行の説明文に旧鍵名 `` `replay` `` が残存**
   - 箇所: `design/09-mock-radio.md#L48`, `design/18-uhd-radio.md#L221`
   - 修正: test 関数名は保ちつつ、説明語の `` `replay` ``（MR-2）と `` the selector `replay` ``（UR-5）を `` `tx_replay` `` に改める。

5. **[Minor] `UR-13` / `UR-39` R2 のエラー文が `(selector replay)` のまま**
   - 箇所: `crates/ezsdr-radio-uhd/src/device.rs#L140`, `crates/ezsdr-radio-uhd/src/provider/replay/arm_tests.rs#L229`, `crates/ezsdr-radio-uhd/tests/fake.rs#L16452`, `design/18-uhd-radio.md:129`（UR-2b/13d/39: L129, L349, L469）
   - 修正: RX-3/RX-4 で `rx_replay` を足す予定（`02-rx-replay.md` §4.3）だが、今 `tx_replay` で Replay block 無し FPGA を開くと廃止鍵名が出るため、ここで `(selector tx_replay)` に揃える（または RX-3/4 まで据え置く旨を明記）。

**判定:** **FAIL**（M1 の修正が必要）
**Model:** Gemini 4 Neon
*未実施・注意点:* read-only review のため `cargo test`・`pytest` は未実行、`tree/` に `.git` がないため `rules.py` は `rows_exact_once`・link・DA-1 検査のみ直接実行（git base 比較は未実行）。
