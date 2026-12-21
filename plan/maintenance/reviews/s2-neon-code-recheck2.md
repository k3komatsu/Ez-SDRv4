# Step S2 段末コードレビュー修正・第 2 回再確認

- **Model:** Gemini Neon (High)
- **対象:** `/tmp/s2-crfix2-neon/s/cr-fix2.diff`（対 `ec5ac3a9`）および `/tmp/s2-crfix2-neon/tree`（read-only・編集/ビルド/git 書込みなし）

## 確認結果（すべて処分どおり）

1. **本番コード無変更:** `cr-fix2.diff` の本番差分は第 1 回で PASS 済みの M4（`crates/ezsdr-mock-radio/src/lib.rs:1020-1021`）と m1（`crates/ezsdr-sim/src/channel.rs:820-821,1147-1170`）のみで，今回の追加変更なし．
2. **`design/11-simulation-channel.md`:** `71`（`bit for bit.` に復元），`72`（`t_n = origin(G_c) + n · period(G_c) + D_p`，hold は `n = m`），`74`（`the unweighted term is bit-for-bit` に限定），`97`（未宣言 receiver は `D_rx = 0` を追記），`105`（`has a label instant before now` に改稿，99 行と整合）の 5 箇所すべて処分どおり．
3. **`design/09-mock-radio.md`:** `196`（`evaluates no receive block` に修正，冒頭の MR-45 失敗時残存と整合），`273-275`（MR-45 段落途中の `*Test:*` を除去し末尾の Test 行 `275` へ `s2_x8` を移動；MR-27 側 `203` にも維持）．
4. **`KNOWN_LIMITATIONS.md`:** KL-17（`280` に `for ρ ≤ 1 (the same rate or a decimation)` を追記，`282` から `table.md` を削除し `the S2-0 table's (analytic, not measured by a Mock test)` に統一，`channel.rs:1562-1595` と一致），KL-19（`24,293,294` の速度条件を `by the faster rate and the delay` / `32 × the faster rate` に統一し矛盾解消，`K·R_r ≈ 32·max(R_c, R_r)` と一致），KL-19（`297`）と KL-63 (12)（`316`）の ring 見積りを `56 B a point for one tone, 24 B more per tone`（最悪 `K = 65 281` で約 `3.5 MiB`；`Vec<Tone>` 24 B＋`Tone` 24 B＋allocator 分と整合）で一致．
5. **`s2_x8`（`crates/ezsdr-mock-radio/tests/mock_channel/s2.rs:584-595`）:** `584` で `at 2500/1 (CH-15)` まで全文 `assert_eq!`，`590` で Stop 前の `horizon(&ext, 0)` が `Floor::From(_)`，`593` で Stop 後が `Floor::Never`（非恒真），`594` で `rx_stops_applied == 1`（`lib.rs:1928-1931` の segment 終了計数），`586,592,595` で `windows` 残存・再評価なし・未公開を確認．
6. **`s2_k0_edges_by_hand` とコメント（`crates/ezsdr-sim/src/channel.rs`）:** `1496-1497` が分母 `10^15`（`1500 ± 1e-15`，`d = 500`）に修正され，`d != 0` で fast path（`1001`）を外し `-1e-15` 側で `f64` 見積り `(4, 7)` から厳密解 `(5, 6)` へ `hi`/`lo` 両方の補正ループ（`1019-1024`）が回ることを検算確認．`1630` のコメントも `1 MS/s (period 1000 ticks) read at 2 MS/s (period 500 ticks)` に修正済み．
7. **C-48 / C-50 の panic 経路 test（`crates/ezsdr-mock-radio/tests/mock_channel/front_end.rs:791-858`，`plan/maintenance/tools/mutations.json:59057-59085`）:**
   - **C-48:** `front_end.rs:791-825` は ch0 stage 成功後に ch1 の 2 500 回目 `receive` で panic（`lib.rs:1021` の `Err` 腕を通らず unwind）．C-48（`lib.rs:1058` を `false` 化）では `user_code_failed` が落ちて固定 round `5_999_001` で再評価が走り `front_end.rs:820` で確実に失敗．`mutations.json:59063` の filter が同 test を指し anchor 一意．
   - **C-50:** `front_end.rs:827-858` は front end なしの読手 `y` で `x` の 2 500 回目 `radiate` が panic．C-50（`lib.rs:1004` を `mode.window > 0` 化）では `front_end == false` で印が立たず `6_500_000` で再評価が走り `front_end.rs:854` で確実に失敗．`mutations.json:59083` の filter が同 test を指し anchor 一意（tag `f1p`/`f1p-rx`/`f2p` も重複なし）．

## Findings

なし（Blocking 0 / Major 0 / Minor 0）．

## Verdict

**PASS**

未確認・リスク：read-only の静的確認のみで `cargo test` や mutation 実行は行っていないため，実機での pass/fail は実装者報告とコード読解に依存する．
