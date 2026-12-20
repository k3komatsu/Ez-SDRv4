# Step S1b Independent Code Review (plan 36)

Model: Gemini Neon (high effort)

## 1. 壊れうる操作列（7 列）

1. **異 rate・異周波数の 2 台受信共有 Medium**：tx `1 MS/s` を rx A（`1 MS/s`）と rx B（`2 MS/s`）が同じ Medium で受ける。`Δ = +1.4 MHz` では A は無音・B は折り返しを含め受信し、`+1.5 MHz`（辺ちょうど）は両方無音、`RxGrid.period` の取り違えや `<=` で壊れる（検証：`s1b_w6`、`ch_04_d`、S1B-1〜3/19）。
2. **Run 途中の受信 retune（Stop → SetParameter → start_rx）**：新しい `SampleClock` で `f_r` が切り替わった後も、回転位相が新 segment 先頭で 0 に戻らず絶対到達時刻 `t_n` で連続し、かつ `frequency_shift_hz` が落ちず、`effective` / `segments.values` / `Begin` は名目値のまま残るか（検証：`s1b_w1`、`s1b_w4`、S1B-23）。
3. **offset あり repeat の wrap・switch・Stop 後 burst**：周期境界や MR-42 の switch、Stop 後の次 burst で `cycles` が `t_n` のみの関数として連続し、位相跳びしないか（検証：`s1b_w1`、`s1b_w2`）。
4. **長時間 Run と長遅延の位相蓄積**：`t_n ~ 10^15` tick や `delay_ns = 2^40 / 2^52`、有理 origin（`den = 3`）で `Δ·t` や `f·D_p` が `f64` 精度劣化や `i128` 飽和を起こさないか、また `R > 2^53` のときの剰余法（検証：`ch_04_e/g/j/k`、S1B-10/32）。
5. **巨大周波数・負の実周波数と `|shift| = 1e11`**：`ideal` の 0 Hz〜1 THz 付近に `±1e11` の shift を足し負の実周波数になる組や `±1e40` の直接 `field` 呼出で、符号・門の ULP 境界・`fi % rh` が破綻しないか（検証：`ch_04_d/k`、`s1b_w2`）。
6. **`delay_ns` と `phase_deg` 併用の coupling**：`delay_ns` 切り上げ後の `D_p` による `e^{-j2πf D_p/R}` と `fold_deg(phase_deg)` の複素利得 `g_p` が干渉せず、`±360`/`-0.0` で `0` と bit 一致するか。また未送信・stream なし送信 channel（`grid == None`）で `radiated` が呼ばれず無音か（検証：`ch_04_f/h/i`、`s1b_w5`、S1B-6〜9/11〜14/25〜31）。
7. **既存 Run の bit 不変性と arm 後 rate 変更**：`sim.channel` なし・shift なし・`f == f_r`・`phase_deg == 0`・`D_p == 0` または `R ≤ 2^53` かつ整数 Hz 整数周期遅延で bit が変わらないか。また arm 後の `sample_rate_hz` 変更は RM-21（`staging.rs:2510`、classless 拒否）で塞がれており、`arm` で固定した `ChannelModel.clock` と食い違わない（`admit` の `debug_assert!` でも二重確認）。

## 2. 観点別チェック結果

- **Spec 適合性（design/11 CH-1/4/6/8/13、design/09 MR-9/32/33/35/44）**：
  - `Coupling.phase_deg`（`−360..=360`、既定 `0`、CH-1 拒否、`fold_deg` 後に `PI / 180`）、`TxChannel`/`RxChannel.frequency_shift_hz`（`−1e11..=1e11`、既定 `0`、CH-13 拒否、schema 再生成済み・版上げなし）は仕様どおり。
  - `MockRadio::arm`（`crates/ezsdr-mock-radio/src/lib.rs:3438-3443`）が送信 stream ごとに全 channel の `clock = Some((origin, ratio))` を設定し、`TxShared::grid` が `TxGrid` を返す。`frequency_shift_hz` は `TxShared::radiated`（`M/channel.rs:243`）と `publish_rx`（`M/lib.rs:988`）の Medium 境界 2 箇所のみに加算され、`PrepareReport.effective`・`segments` 行・送受 `Begin` は名目値のまま（Q-V5-1 適合）。
  - 仕様文面の軽微なズレ 1 件（Minor #2）。
- **位相算術の正確性（`crates/ezsdr-sim/src/channel.rs:486-501`）**：
  - 整数 Hz 部は `fi % rh`（IEEE 754 で厳密）と `u128` の `mul_mod` で `R` を法に exact に落とすため、整数 Hz（x3xx の 1 Hz 格子を含む）では任意長の Run で `f64` ドリフトしない。小数 Hz は `(ff - frf) * (t.num / t.den) / rh` の誤差が設計どおり `(|ff - frf|·t/R + |ff|·D_p/R + 2)·2^-51` に収まる。
  - 門判定を先に行うため `fi - fri` は有限、`NaN`/`±Inf` は門で落ち無音。`f == f_r` かつ `phase_deg → +0.0` かつ（`D_p = 0` または `R ≤ 2^53`・整数 Hz・`f·D_p ≡ 0 (mod R)`）で符号付き 0 を含め bit 一致することを確認。
- **決定性（CH-11、stepping 順）**：
  - `arm()` は全 fragment の `step()` 前に完了するため、他 radio の `TxGrid` は RUN 中不変。`Medium::field` は `state` lock 解放後に `tx.grid`・`tx.radiated` を呼ぶため loopback を含め deadlock しない（CH-8）。path 加算は文書順（`Vec<Path>`）、雑音 RNG は `(rx, channel)` 独立、wall clock や非決定 map なし。
- **Mock vs ハードウェア（Vision §59、`cfo_estimate.py`）**：
  - 帯域重なり門と遅延位相は物理に整合。門内かつ受信 Nyquist 外の折り返しは S2 までの既知 Ceiling として KL-17 に明記済み。
  - `python/examples/cfo_estimate.py` は `sim.*` や Mock 固有語を含まず（`v58_10` 適合）、`deltas`（±1 kHz〜±250 kHz）は X310 の ~30 Hz FPGA DC 除去（KL-61）を避け、`HEAD = 24` は `x3xx` 全 decimation の最大 settling head（KL-47）を覆う。`sdr.rx.stop()` は KC-21a で UHD control の `Kind::Stop` 予約完了を待つため、直後の `start()`・`capture()` の `T_cap >= T_stop` が成り立ち、旧 segment の残ブロックを跨ぐ `CaptureGap` は起きない。`applied` は `effective` の coerce 後周波数差を使い、X310 でも無改変で動く構成（ただし実機未計測と README に明記）。
- **保守性**：門・回転・遅延位相は `ezsdr-sim/src/channel.rs` に一元化され、MockRadio 側に重複計算なし。`fold_deg` も `radios.rs` の単一定義を共有。
- **テスト品質**：
  - R1（`ch_04_j`、2000 case、16 網羅下限、独立 `i128` 有理参照＋`f64_mod`）と R2（`s1b_w2`、100 seed、10 網羅下限、独立整数参照）はいずれも生産コードと独立で、`S1B-1..33` と更新済み `phase3` 行の設計も空振りしない構成。1 箇所だけ S1b-1 の古いコメント・余剰 burst あり（Minor #3）。
- **UX 明瞭性（CH-1/CH-13 拒否、KL-17/28/62）**：
  - CH-1/CH-13 の拒否文は `path: value is not in lo ..= hi` で統一され分かりやすい。KL-17・KL-62 も症状・条件・回避策が明快。ただし **KL-28 に未置換の `<landing date>` が残っている**（Major #1）。

## 3. 指摘事項

### Major

1. **KL-28 に未記入のプレースホルダ `<landing date>` が残っている** — `KNOWN_LIMITATIONS.md:394`
   - **失敗シナリオ**：このまま `main` へ着地すると、利用者向け制限一覧の KL-28 に文字通り `(the frequency gate, the rotation and the delay's carrier phase changed on <landing date>)` が公開され、`sim` 1.1.0 のモデル変更日を履歴やビルドと照合できない（`design/11-simulation-channel.md:209` と `design/09-mock-radio.md:542` には既に `2026-12-20` が入っている）。
   - **修正案**：`KNOWN_LIMITATIONS.md:394` の `<landing date>` を実際の着地日（例：`2026-12-20`）に置き換える。

### Minor

2. **CH-4 の exact modulo 文に `R ≤ 2^53` の条件が抜けている** — `design/11-simulation-channel.md:72`
   - **失敗シナリオ**：`Medium::join` は `root_rate_hz > 0` のみ検査するため（`crates/ezsdr-sim/src/channel.rs:326`）、公開 Vocabulary API に `R = (1 << 53) + 1`、`f = f_r = (1 << 53) + 2`、`D_p = 4.5e15` を渡すと、`cycles`（`crates/ezsdr-sim/src/channel.rs:487,490`）の `rh = root_hz as f64` が `2^53` に丸められ、`fi % rh` が `R` ではなく `2^53` を法に計算するため約 0.5 cycle の誤差が出る。`:73` の bit-for-bit 条件には `R ≤ 2^53` が明記されているが、`:72` の一般文には欠けている。
   - **修正案**：`design/11-simulation-channel.md:72` を `The integer-hertz part of ψ is reduced modulo R exactly for R ≤ 2^53.` に直し、`:73` および実装と一致させる。

3. **`mr_32_a_loopback_receives_what_it_transmits` に S1b-1 段階の古いコメントと余剰 `late` burst が残っている** — `crates/ezsdr-mock-radio/tests/mock_channel.rs:489-508`
   - **失敗シナリオ**：`:489` のコメントが `which gets a grid from a burst that starts after the Run's receive window` と述べているが、S1b-2 以降は `arm()` が `s1` の channel 1 に格子を設定する（`crates/ezsdr-mock-radio/src/lib.rs:3438-3443`）。MR-9 / CH-8 の仕様と食い違う説明がテストに残り、将来の保守者を誤認させる。
   - **修正案**：不要になった `late` burst（`:502-508`）を削り、`:489` のコメントを「channel 1 は `s1` に属し `arm` で格子を持つが、burst がなく `s0` の burst にも含まれないため無音のまま（M50 を検証）」に更新する。

## 4. 未確認事項・残リスク

- read-only レビューのためビルド・テスト・mutation・実機 X310 での `cfo_estimate.py` 実行は行っていない（`cfo_estimate.py` の X310 挙動はソース読解による INFERRED であり、実機 bench で誤差・settling head を要確認）。

## Verdict

**FAIL**（生産コードとテストの正しさに問題はないが、`KNOWN_LIMITATIONS.md:394` の未記入プレースホルダ `<landing date>` を埋めてから着地する必要がある）
