モデル：GPT-6（Codex）  
対象：`work/s1b` の `git diff origin/main` 全体。独立 step-end review。  
読み取り専用で実施。編集、build、test 実行、Git 書き込み、実機操作なし。

## 1. 先に立てた故障シナリオ

| # | 操作列 | 期待 |
|---|---|---|
| 1 | 同一 Medium に TX 1 MS/s、RX 1・2 MS/s。Δを ±1.5 MHz の内外へ動かす | 各受信機の帯域で独立に判定し、境界は無音 |
| 2 | RX を Stop → retune → start。古い block を遅れて publish | 各 sample の時刻の周波数を使う |
| 3 | 1013 Hz offset で repeat → wrap → switch → Stop → 再送 | 位相は絶対到着時刻から決まり、継ぎ目で戻らない |
| 4 | 長時間経過後、`R = 2^53` の前後で carrier phase を評価 | 整数 Hz の剰余が正しい |
| 5 | `ideal` の 1 THz に上限近くの異なる小数 Hz shift を加える | 小さな周波数差が保存され、報告値は名目のまま |
| 6 | 非整数 sample delay、非零 offset、`phase_deg` を併用 | 到着時刻の回転と負の carrier phase が重なる |
| 7 | burst のない stream、stream のない channel、shift 省略、`sim.channel` なし | 無音・grid の有無・従来の bit を各条件どおり維持 |
| 8 | tick 17 で異なる rate の TX を arm し、rate 変更を試みる | RM-21 が変更を拒否し、arm 時の grid が残る |

## 2. Findings

**Blocking 0、Major 3、Minor 6。**

### Major 1 — 有理数の grid で `i128` の中間積が溢れる

`crates/ezsdr-sim/src/channel.rs:473–483`、`design/11-simulation-channel.md:66,71,86`

**VERIFIED（整数演算による反例）**。公開 `TxGrid` に以下を与える。

- `origin = 1/2^33`、`period = (2^32 + 1)/2^32`
- `x = (2^63 + 1)/2^33`、delay 0、常に非零を返す transmitter
- 正しい `m = 1,073,741,823`

`point_at_or_before` の分子はちょうど `2^128`。overflow check 有効時は panic、無効時は 0 に wrap して `m = 0` になる。R = 1 GHz、Δ = 100 MHz なら正しい位相は約 0.325 cycle、現実装ではほぼ 0。

現行 Mock の整数 origin はこの反例に該当しない。ただし CH-8 の公開契約は有理 origin を許し、CH-4 は exact な点を要求する。

**修正**　CH-3 と共通の有理数演算に寄せ、積の前の約分と checked arithmetic を使う。表現できる範囲も契約に明記する。上記の定数 transmitter による regression test を追加する。

### Major 2 — `R > 2^53` で整数 Hz の carrier phase が半周期ずれる

`crates/ezsdr-sim/src/channel.rs:326,488–494`、`design/11-simulation-channel.md:72–73`

**VERIFIED**。`R = 2^53 + 1`、`f = f_r = 2^53 Hz`、`delay_ns = 500,000,000` とする。

`D_p = 4,503,599,627,370,497`。正しい位相は `D_p/R ≈ 0.5 cycle`。`rh = root_hz as f64` が `2^53` に丸まり、`fi % rh = 0` となるため実装は 0 cycle を返す。

dispositions E5 の `R ≤ 2^53` は bit 不変条件に入ったが、CH-4 の整数 Hz 剰余の exact 保証には入っていない。CH-6 はこの root を受理する。

**修正**　`R > 2^53` では仮数と指数から実際の整数 R に対する剰余を求める。`sim_channel.rs:147` の独立参照が利用できる。境界前後の test を追加する。現行 Mock の 1 GHz root への影響はない。

### Major 3 — CFO 例の `applied_hz` が実機の read-back を表していない

`python/examples/cfo_estimate.py:5–6,43–48`、`python/examples/README.md:41–42`

**VERIFIED**。channel getter は `python/ezsdr/session.py:497,517–520,1267–1269` から KC-27 の `effective` を読む。UHD の実際の周波数は `crates/ezsdr-radio-uhd/src/provider/core.rs:1381–1389` の `applied.read_back` に別途記録される。

例えば RX の retune が装置で丸められても、表の `applied` と error は Kernel が受け付けた周波数を基準にする。UR-12 は周波数の read-back 差を許している。現在の smoke test では識別できない。

**修正**　Session 終了後の Manifest から該当する TX/RX の read-back を対応付けて比較する。取得できない場合は `effective_hz` と明示し、実機の丸めを補正できるという説明を外す。claim と read-back が異なる fixture を追加する。

## 3. Minor findings

**m1 — shift 加算時の精度が KL に現れない**  
`crates/ezsdr-mock-radio/src/channel.rs:243`、`src/lib.rs:988`、`KNOWN_LIMITATIONS.md:307–309`  
**VERIFIED**。`ideal` で両端 1 THz、TX shift `1e11 − 2^-14`、RX shift `1e11` は、加算後どちらも `1.1e12` に丸まる。入力値の差なら 8192 秒で半周期になる。CH-4 の f64 周波数を前提にする場合も、KL-62 に合成後の周波数分解能を明記し、この境界を pin する。

**m2 — R1 の点番号と到着時刻の参照が production と同じ演算**  
`crates/ezsdr-sim/tests/sim_channel.rs:109–111,816–819`  
Major 1 の入力では fake 自身も溢れる。ψ の整数参照は独立しているが、`m` と `t_n` の共通故障を検出できない。独立に構成した既知の点と、その直前・直後を問い合わせる test を足す。

**m3 — Python smoke test は settling head の除去を検出しない**  
`python/tests/test_examples.py:94–102`、`python/examples/cfo_estimate.py:41`  
先頭の exact zero を残しても lag-1 の積への寄与はゼロで、推定値は許容内に残りうる。test-plan §2.3 の検出対象を満たさない。先頭 24 点だけ異なる強い回転を持つ合成入力で、除去後の推定を確認する。

**m4 — KL-17 の alias の数値例に同一 rate の条件がない**  
`KNOWN_LIMITATIONS.md:280`  
TX 0.8 MS/s、RX 1 MS/s、Δ 0.8 MHz の定数波は門を通るが、送信点ごとの回転はちょうど一周期なので DC になる。記載の −0.2 MHz は同一 rate の例と明記する。異 rate では ZOH の影響も受ける。

**m5 — KL-28 に未置換の日付が残る**  
`KNOWN_LIMITATIONS.md:394`  
`<landing date>` が公開文面に残っている。landing 時に実日付へ置換し、変更前後を識別できるようにする。

**m6 — 複素 gain の変換式が二か所にある**  
`crates/ezsdr-sim/src/channel.rs:332–339`、`crates/ezsdr-sim/src/stage.rs:148–151`  
片方だけ `to_radians()` 等へ変更すると丸めが分岐する。fold 済みの度数と dB を受け取る crate 内 helper に変換式を集約する。既存の bit test を維持する。

## 4. 問題を認めなかった箇所

- **VERIFIED**　CH-1・CH-13 の範囲、両端、既定値、schema、範囲外の path 付き拒否は owner 決定と一致する。
- **VERIFIED**　通常の Mock の格子では、strict な門、到着時刻、delay の符号、複素 gain、TX/RX の shift 適用位置が CH-4・MR-32・33・35・44 と一致する。
- **VERIFIED**　MR-9 の arm 時 grid、burst 前の `Some`、stream なしの `None`、複数 stream の識別は W5 が確認する。Run 中の rate 変更は RM-21 が拒否する。
- **VERIFIED**　和は document order、乱数は従来どおり和の後。Medium の lock を解放してから transmitter を呼び、回転は絶対時刻の関数。stepping order に新しい依存は見つからない。
- **VERIFIED**　R2、W1、W3–W6 は主要な wiring と lifecycle の誤りを識別できる。shift が admission envelope を緩める経路も見つからない。
- **INFERRED**　X310 での repeat 中の RX restart、RF settling、推定精度。例は共通 Easy API を使用しているが、実機動作は未確認。KL-35 の既存制限も残る。

Major 1・2 は公開 Vocabulary の算術契約、Major 3 は実機との比較結果の意味に関わる。landing 前の修正を推奨する。

**FAIL**