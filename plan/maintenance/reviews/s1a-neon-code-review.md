# S1a Step-End Code Review (`sim.radios`, `gain_table`, Q8 delay, MR-44)

Reviewer model: Gemini Neon (high effort)

## 1. 本番で壊れうる操作列（7本）と照合結果

1. **段の失敗/panic の後に `step()` へ `TxBurst` が届く（latch の解除と再呼出）**: RX または TX 段が `NaN`/panic で失敗して `user_code_failed = true` になった後、`step()` が `TxBurst` を受けると `apply_tx_stages` が latch を確認せず段を再呼出し、成功すると `user_code_failed = false` に戻して RX 段まで復活させる → **M1（再現）**。
2. **1 MiB 級の `gain_table`（~2万点）で多数の TX burst を送る**: `apply_tx_stages` が burst ごとに `(def.make)(&def.value, ...)` で JSON を再パースし `parse_gain_table` の $O(N^2)$ 重複走査を毎回回す → **M2（再現）**。
3. **未測定 rate の遅延 / `gain_table` 点間・点外 / Spec の `path_delay_samples` 制約**: `apply_delay` は `declared` にフォールバックし `impairment_outside` を prepare で1回計上；`lookup` は 1 Hz 丸め・周波数優先双線形・`[-180, 180)` 短弧・半分引き `t`；capability は宣言値 `One(45)` のままで Mock/UHD とも `== 44` を拒否（§59 適合）。
4. **TX burst の拒否・取消・repeat wrap・switch**: overflow/同期前拒否は段未呼出；book 拒否（重なり・無効 switch）は1回呼出かつ未計上・book 不変；取消は計上維持；repeat は `ceil(M/L)+1` 周期で定常保存；RNG は `sim.stage/<radio>/tx/<c>/<i>/<origin>` で間の拒否に非依存。
5. **RX の overrun 後再開・sequence error・`Block` link discard**: `Rx.begin_with` の強さ（Start > Overrun > Gap）と head 前段実行は実装一致だが、discard 後の状態継続値検証と R4 乱数テストが欠落 → **M3**。
6. **`stop(Abort)` の `advance(now)` で初めて RX 段が失敗し held TX burst を抱える**: `stop()` が `failed` を保持して `stop_at`（TX 取消・`rx_finish`・`release(Never)`）まで完走する実装は妥当だが、テスト (6) が `Orderly` しか踏んでいない → **M3**。
7. **2台共有 medium / `sim.channel` なしの Run**: `sim.radios` が自 fragment を名指し `sim.channel` なしなら prepare で MR-44 拒否（medium 未 join）、別名のみなら通過；arm で未 join 名を MR-44 拒否。ただし KL-20 の記述が「`sim.channel` なしの Mock でも何も適用しない」と誤解を招く → **m1**。

## 2. 観点別チェック要約

- **仕様適合**: CH-7 (`has_joined`), CH-10 (`radios.v1.json`), CH-13, SE-1, SE-6, SE-12, RM-23, MR-27（10 section + `delays` + 2 counter）, MR-32, MR-35, MR-36, MR-44 は M1/M2/m1/m3 を除き実装と整合。
- **決定性 (CH-11 / SE-6)**: `BTreeMap` のみ使用、wall clock / `HashMap` なし。TX は予約時・RX は publish 時に lock 外で段を実行し stepping 順非依存。RNG 名は TX `.../tx/<c>/<i>/<origin>`・RX `.../rx/<c>/<i>` で SE-6 一致。
- **保持 (CH-12)**: `ChannelModel` / `RxChannelModel` の単一フィールド `path_delay_samples` に適用値を入れ、`radiated`・`retire`・`fold`・RX antenna・`read_floor` の全5箇所が参照（`s1a_d5`/`d5b`/`d6`・`S1A-17..20` で固定）。
- **Mock vs Hardware (§59)**: capability `path_delay_samples` は宣言値維持で `s1a_d4` が Mock/UHD の同一拒否理由を固定。Mock が X310 より緩い箇所なし。
- **保守性**: 遅延・begin・latch の状態分離は良好。ただし `GainTable` 検証が `GainTable::new` と `parse_gain_table` で二重化しており、Mock も既パース済み `table` を使わず `value` を再パースしている（M2）。
- **UX**: CH-13 / MR-44 の拒否文は path・違反値・許容範囲が明快。KL-16・KL-61 は明瞭、KL-20 に不正確な一節あり（m1）。

## 3. Findings

### Major

- **[M1] `user_code_failed` latch が `step()` / `apply_tx_stages()` で守られず、成功時に解除される**
  - **場所**: `crates/ezsdr-mock-radio/src/lib.rs:2676-2716`, `crates/ezsdr-mock-radio/src/lib.rs:3530-3558`, `crates/ezsdr-mock-radio/tests/mock_channel/radios.rs:2061-2068`
  - **失敗シナリオ**: RX または TX 段が非有限値や panic で失敗して `user_code_failed = true` になった後、`step()` が `TxBurst` を処理すると `apply_tx_stages` が latch を見ずに TX 段を再呼出し（MR-44「while it is set ... no stage is called again」違反）、さらに成功すると `:2714` で `self.user_code_failed = false` に上書きして latch を解除し、以後の `advance` / `emit_rx_until` で壊れた RX 段まで再実行される。実際に `s1a_b5` (1) が失敗後の再予約で `trace("b5-nan").calls == 2` を期待しており MR-44 と矛盾している。
  - **修正案**: `step()` で `self.user_code_failed` が真なら `self.refuse_actions(u); self.reclaim_tx(); return Ok(StepOutcome { progressed: false });` として新規 action を処理せず、`apply_tx_stages` 先頭でも `if self.user_code_failed` を guard する（latch は `cleanup()` でのみ解除）。`s1a_b5` (1) は再予約の代わりに `retained().segments == 0`、`bursts` 空、`stop(Abort)` 後に `MR-25` 取消行が増えないことで未予約を検証し、失敗後の `TxBurst` で段が呼ばれず latch が解除されないテストを追加する。

- **[M2] `apply_tx_stages` が毎 burst `gain_table` の JSON を $O(N^2)$ 重複検査つきで再パースする**
  - **場所**: `crates/ezsdr-mock-radio/src/lib.rs:2694-2696`, `crates/ezsdr-sim/src/stage.rs:131-134`, `crates/ezsdr-sim/src/radios.rs:455-462`
  - **失敗シナリオ**: CH-13 が許す 1 MiB 近い `gain_table`（約 2.3 万点）で TX burst を多数送ると、`StageDef.table` に既パース済み `GainTable` があるにもかかわらず、毎 burst `(def.make)(&def.value, ...)` → `gain_table_from_value` → `parse_gain_table` が走り、約 $2.7 \times 10^8$ 回の重複走査を burst 数だけ繰り返して Run が事実上ハングする。brief §5「組み込みの表は reader が作った型だけから使う」にも反し、`GainTable::new` と `parse_gain_table` の検証規則も重複している。
  - **修正案**: `ezsdr_sim::stage` に既パース済み `GainTable` から段を作る関数（例: `stage::from_gain_table(table: GainTable) -> Box<dyn Stage>`）を置き、Mock の `make_stages`・`apply_tx_stages` は `def.table` がある場合に JSON を再パースせずそれを使う。また `parse_gain_table` / `GainTable::new` の重複検査を正規化 `-0.0 -> 0.0` 後の `BTreeSet` による $O(N \log N)$ に置き換える（さらに `GainTable` 内にソート済み軸を持てば `lookup` ごとの再ソートも消せる）。

- **[M3] `test-plan.md` の主要検証が未実装・弱体化している**
  - **場所**: `crates/ezsdr-mock-radio/tests/mock_channel/radios.rs:2038-2049`, `crates/ezsdr-mock-radio/tests/mock_channel/radios.rs:2404-2409`, `crates/ezsdr-mock-radio/tests/mock_channel/radios.rs:2447-2455`
  - **失敗シナリオ**: (1) `s1a_b4` の discard 検証は信号・雑音ゼロで `Memory1` の出力値を見ないため、discard 時に状態が初期化されるバグを逃す；また `test-plan.md` §2.3 の R4 乱数テスト（seed 0..100 + coverage 下限）が丸ごと抜けている。(2) `s1a_b5b` (6) は `StopMode::Abort` ではなく `Orderly` を呼んでおり、`stop()` 内 `advance(now)` での初回失敗時に `ended_at` が失敗 block 先頭になることと held TX burst が取消されることが未検証。(3) `s1a_s59` は `tx_delay_samples`/`rx_delay_samples` 上書きを入れず `stats`・block header も比較しておらず、`s1`/`s3`/`s4a` も通していない。
  - **修正案**: (1) discard テストに送信信号または雑音を入れて discard 直後 sample が `Memory1` 継続値と一致することを assert し、R4 乱数テスト（seed 0..100・coverage 下限）を追加する。(2) `s1a_b5b` (6) に `StopMode::Abort` ＋ held TX burst 取消 ＋ `ended_at == 2_000_000` のケースを追加する。(3) `s1a_s59` に遅延上書き（宣言値と異なる値）・`stats`（`rx_clipped`/`impairment_*` 除外）・block header 比較と `s1`/`s3`/`s4a`（または同等の fault/repeat/stop 含む列）を追加する。

### Minor

- **[m1] `KNOWN_LIMITATIONS.md` KL-20 が「`sim.channel` なしの Mock でも何も適用しない」と不正確に記述**
  - **場所**: `KNOWN_LIMITATIONS.md:301`
  - **失敗シナリオ**: `sim.radios` が `sim.channel` なしの MockRadio を名指す場合、`prepare` は MR-44 で拒否する（`M/lib.rs:3222-3227`）。現行文面「with no MockRadio in channel mode in the Run (none at all, or one without `sim.channel`), ... nothing applies the section」は `sim.channel` を書き忘れた利用者に無音通過と誤解させる。
  - **修正案**: 「`sim.channel` なしの MockRadio を `sim.radios` が名指せば `prepare` で MR-44 拒否；Run に channel mode の MockRadio がなく、かつ `sim.radios` がどの MockRadio も名指さない場合（UHD のみ等）は `validate` のみ走り適用されない」と書き分ける。

- **[m2] 公開関数 `ezsdr_sim::radios::lookup` が `NaN` 入力で `unreachable!` panic する**
  - **場所**: `crates/ezsdr-sim/src/radios.rs:685-706`
  - **失敗シナリオ**: `MockRadio` からは有限値のみ渡るが、`ezsdr-sim` の公開 API `lookup` に将来 `NaN` が渡ると `linear_axis` の全比較が false になり `unreachable!` で panic する。
  - **修正案**: `lookup` 入口で `assert!(frequency_hz.is_finite() && gain_db.is_finite(), ...)` を明示し doc に前提を書くか、非有限を安全に扱う。

- **[m3] `apply_tx_stages` の `memory()` 合計オーバーフロー・RX 中間段失敗テスト未記載・CH-7 テスト行の古い注記**
  - **場所**: `crates/ezsdr-mock-radio/src/lib.rs:2703-2704`, `crates/ezsdr-mock-radio/tests/mock_channel/radios.rs:2071`, `design/11-simulation-channel.md:88`
  - **失敗シナリオ**: 利用者段が極端な `memory()` を返すと `.sum()` / `+ 1` が `usize` 溢れする；また RX 側 `[Bad(nan), Add(0)]` の中間段名指しはテスト・mutation 行（`S1A-27` は TX のみ）ともに未カバー；CH-7 の `none named ... and for has_joined` は `s1a_d8_d9` / `s1a_d10` 導入後に古くなっている。
  - **修正案**: `fold(0usize, |a, s| a.saturating_add(s.memory()))` と `saturating_add(1)` を使い、RX 2段目の非有限テスト1件を追加し、CH-7 の Test 行に `has_joined` のテストを記載する。

## 4. 判定

**FAIL**

確認を省略した点: 読み取り専用レビューのためビルド・テスト・`rules.py`・`remote_mutate.py` は未実行であり、既存 mutation anchor の一意性および全テストの実行結果はコード読解のみで確認した。
