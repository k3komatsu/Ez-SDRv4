# Plan 37 Step K Independent Step-End Code Review

Model: Gemini Neon (high effort)

## 1. 壊れ得る具体列（7 列）とコード確認

1. **X3xx / Mock Run の record・Manifest byte 変化**: `StreamWire.estimate` / `PortWire.estimate` (`crates/ezsdr-kernel/src/time/domain.rs:249-250, 273-274`) は `#[serde(default, skip_serializing_if = "Option::is_none")]` を持ち、`register_sample_clock` は `None` を渡す。既存 `tm_13d_a_provider_clock_record_serializes_as_before`（K1-5）と T9（K1-5b）が `"estimate"` 鍵不在と byte 一致を固定しており、Manifest 本文・hash ともに不変。
2. **旧／厳格な reader による `estimate` 付き record の decode**: `StreamWire` / `PortWire` は `#[serde(deny_unknown_fields)]` (`additionalProperties: false`)。Step K 前の reader は `"estimate"` 付き record を拒否する（`estimate: None` は鍵なしで通る）。これこそ v4.0 凍結前（OV-12）に型・schema を入れる理由であり、凍結後の読手は `ClockEstimate::deserialize`（手書き `deserialize_map`）と schema の両方で未知鍵・重複鍵・配列・負数・小数・`2^64` を一致して拒否する。
3. **`{}` vs 鍵なし vs `null`**: 鍵なし・`"estimate": null` は `None` に decode され書戻しで鍵が消える。`{}` は `Some(ClockEstimate::default())` になり `"estimate":{}` として往復。`{"uncertainty_ticks":null}` も `Some(default)`→`{}`、`{"drift_uncertainty_ppb":0}` は `Some(0)` を保持（T10）。ただし重複 `null` 鍵のみテスト未網羅（Minor 2）。
4. **再開 span 下流の port clock**: `Producer::follow` (`crates/ezsdr-acceptance/src/stream_clock.rs:233-237`) は `sample_clock_record(input)`（`record_positions` による O(log N) 参照）で `estimate` を複写し `register_estimated_sample_clock` で登録する（T11：B が末尾 record の状態で A を読む前提を明示、K1-7b/K1-8）。`GapAccumulator` 無変更のまま origin 開始は `G|R, lost=None`、discard 後は出力格子での跳び（gate 12 / decimator 3）、閉 gate 跨ぎも維持（T12(b), K2-12〜14）。
5. **HackRF 再開（`lost` なし）を跨ぐ capture と区間間 `at`**: `ContinuityBuilder` が `DomainChanged` を返し 2 map 目先頭が `(0, 0, None, OverflowRestart)` となる。`DropOldest` による先頭 block 追い出し時も SC-30c で両 map に `lost=None`, `link_dropped=1`（T7, K2-8/9）。区間間 `at`（`ended_at < at < next_origin`）は Session admission が Output 向け capture を `now` で通し（T14, K2-4/5）、`CaptureSink` が負の `lower` をそのまま `leading_gap_inside` に渡して先頭 gap を保つ（T15, K2-10）。
6. **`now` 待ち publish 中の `Stop` 到着**: `UntimedFake` (`crates/ezsdr-kernel/tests/support/untimed.rs:175-256, 417-426`) は `stopping` 判定・publish・restart `end`・再取得後 `stopping` 判定と登録を単一 `Mutex<State>` で直列化し、`stop()` は `stopping = true` 後に門を開いてロック外で `join` する。再開窓の `Stop` は登録を抑止し（`(p)`, K2-23）、登録直後の `Stop` は publish ゼロで `origin` 終端する（`(r)`, K2-24）。`lock -> clocks | link` の一方向順序で deadlock なし。
7. **`schema_freeze` と未対応 version 拒否**: 変更 schema は `SampleClockRecord` を含む 3 本（`sample_clock_record.v1.json`, `manifest.v1.json`, `server/reply_frame.v1.json`）のみ、version bump と `SCHEMA_CHANGELOG.md` 記載なし（AGENTS §6）。`Manifest::from_json` (`crates/ezsdr-kernel/src/manifest.rs:394`) は `check_version(doc)?` を `from_value` より先に呼ぶため未対応 version 拒否は不変。schema には private `Wire` 名・`default`・`maximum`・禁止語なし。

## 2. 観点別チェック

- **Spec 整合性 (`design/01, 02, 04, 06, 07, 10, 14`)**: K-1〜K-10 の規範文は `plan/maintenance/37-untimed-devices.md` §7.1 と owner 決定（Q0, Q-A〜D, Q3）に一致。`coordinator/`, `stream/`, `sink-capture/src/`, `exec-native/src/`, `server/src/`, `mock-radio/`, `radio/`, `radio-uhd/src/`, `python/`, `KNOWN_LIMITATIONS.md` に差分ゼロ（`step.diff` 確認済み）。
- **時刻付き装置の Kernel 約束**: 弱化なし。TM-13b 第 1 文（scheduled root tick 必須）は不変、推定 origin は Vocabulary 許可かつ `estimate` 必須に限定。SC-13 の `lost` 省略例外は port clock（SC-13a）と推定再開の origin 開始 block のみ。SC-25 の未報告 underflow 例外も spec・Manifest 明記と Provider 起因 underflow 報告を義務付け。
- **v4.0 凍結影響**: `SampleClockRecord.estimate`（struct literal 破壊 + 閉 schema 形状）、`ClockEstimate` の 2 任意 `u64` 欄、`register_estimated_sample_clock` / `sample_clock_record`、および TM-13a/b/d/e/f・SC-12/13/25 は凍結後変更が重い最小集合として妥当。`ClockEstimate` は `additionalProperties: false` かつ非 `#[non_exhaustive]` だが、第 3 欄追加はどちらにせよ v2 破壊なので整合的。radio 固有 `cold` 節の TM-13e → RM-21 移設により、将来 bladeRF rate 変更を再検討しても Kernel spec が塞がない。
- **負荷下の決定性**: `UntimedFake` は `n`・`k` をともに `WallAuthority::now()` から算出し、`held = (n - k).max(0)` が backlog を除外、step 3 の publish 後に step 5 で `held > cap` を判定するため、OS スケジューリング遅延でも A1〜A6 は崩れない。`(p)`/`(r)` は `Condvar` 門で競合を排している（ただし `(i)` の待ち条件に Minor 1）。
- **テスト品質と mutation 行**: 全 40 行（PD2-10, K1-1〜K1-9b, K2-1〜K2-24）の anchor が対象ファイルに厳密 1 回一致（`rules.rows_exact_once` で 0 件確認）。K2 テストは双子比較と絶対値・前提 assert を備え、合成 mutant K2-1〜K2-11 と fake mutant K2-15〜K2-24 はいずれも指定 filter の意図した assert を踏んで殺す構成になっている。
- **保守性 (DA-1 / 1 ルール 1 ホーム) と UX 明瞭性**: 変更行はすべて 1,500 字以内、引用テスト名はすべて木に存在、history marker 増加・壊れリンクなし。TM-13b の「publish 後に始まる pass/round の `until` 以前」、TM-13d の「start's sample」「書くなら保証・不在は不明」、SC-13 の origin 開始と `Block` link `Full` discard の書き分けはいずれも明瞭。配置の細かい点のみ Minor 3。

## 3. 指摘事項

### Minor 1 — T13 `(i)` が `registered` を待たず、A4 の `discarded > 0` も未検証
- **箇所**: `crates/ezsdr-kernel/tests/untimed.rs:285-290`
- **失敗シナリオ**: `(i)`（3 kS/s の端数比）は `count(lines, "restart") >= 1 && parse_pubs(lines).len() >= 20` で待ちを終える。`fake:restart` は lock 解放前に記録され `fake:registered` は再取得後に記録されるため、`finish_checked()` の `Stop` がその窓で先に lock を取ると `restart_skipped` で record が 1 本のまま終了し、端数 `ended_at` に対する `ended_at_0 <= origin_1`（A5）が検査されない。また `test-plan.md` §2.3 T13 が `(i)` に求める A4 の `discarded > 0` 検査（`(f)` の 283 行目相当）が抜けている。
- **修正案**: 待ち条件を `count(lines, "registered") >= 1 && parse_pubs(lines).len() >= 20` にし、`(f)` と同じ `assert!(fields(&lines, "restart").iter().all(|f| f[2].parse::<i64>().unwrap() > 0), "(i) A4: ...")` を追加する。

### Minor 2 — `ClockEstimate::deserialize` の重複 `null` 鍵拒否が T10 で未検証
- **箇所**: `crates/ezsdr-kernel/tests/time_model.rs:895-903`（対象実装: `crates/ezsdr-kernel/src/time/domain.rs:159-168`）
- **失敗シナリオ**: `ClockEstimate::deserialize` は `brief.md` §1 の意図どおり `ticks`/`drift` を `Option<Option<u64>>` にして `{"uncertainty_ticks":null,"uncertainty_ticks":1}` の重複を拒否している。しかし T10 の `raw` 文字列検査は `{"uncertainty_ticks":1,"uncertainty_ticks":2}` のみのため、将来 `Option<u64>` に単純化して `null` 後の重複を見逃す退行が入っても T10 が通る。
- **修正案**: `time_model.rs:899` の `raw` 配列に `r#"{"uncertainty_ticks":null,"uncertainty_ticks":1}"#`（および `r#"{"drift_uncertainty_ppb":1,"drift_uncertainty_ppb":2}"#`）を追加する。

### Minor 3 — Spec のテスト引用位置・binary 名表記の不揃い
- **箇所**: `design/10-host-data-path.md:50`、`design/01-time-model.md:327-328`、`design/04-run-and-session.md:406-407, 420`
- **失敗シナリオ**: `design/10-host-data-path.md:50` は **The seam** 節専用の `*Test:*` 行だが、seam を使わない T7・T15 がここに追加されており、HD-10 本体の rollover / leading-gap テスト群（`:62-66`）から離れている。また `design/01-time-model.md:327-328` と `design/04-run-and-session.md:406-407, 420` の §8 表は別ファイルのテスト（`stream_clock.rs`, `untimed.rs`, `coordinator.rs`）にファイル名を添えておらず、同表の他行（`04:387-395`, `02:410-411`）と不揃いで探索性を落とす。
- **修正案**: T7・T15 の引用を `design/10-host-data-path.md:64`（`hd_10_a_drop_at_a_clock_replacement_is_charged_to_both_maps_and_never_omitted` の隣、1,500 字以内）へ移し、spec 01・04 の §8 表に (`stream_clock.rs`) / (`untimed.rs`) / (`coordinator.rs`) を補う。

## 判定

**PASS with minors**（Blocking 0 / Major 0 / Minor 3）
- Model: Gemini Neon (high effort)
