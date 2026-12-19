## S1a 独立 step-end code review

**Model: GPT-6 Codex**  
対象 `work/s1a`（`4d32ecd4`）、比較元 `main`（`aa923cc9`）。23 files、追加 4,573 行。  
読み取り専用の静的レビュー。編集、build、test 実行、Git 書き込みなし。以下の VERIFIED はコードと仕様の照合結果、INFERRED は実行結果の推論。

略記 `M` = `crates/ezsdr-mock-radio/src`、`S` = `crates/ezsdr-sim/src`、`T` = `crates/ezsdr-mock-radio/tests/mock_channel/radios.rs`。

## 1. 先に立てた故障シナリオ

| # | 操作列 | 期待 |
|---|---|---|
| 1 | 1 MS/s の実測値 44 を持つ radio を 2 MS/s で開始。Spec に 44／45 の制約 | 適用値 45、fallback は一回、制約は宣言値で判定 |
| 2 | `gain_table` の格子の中間、端、範囲外で送受信 | 指定された補間、分類、位相、飽和 |
| 3 | burst を予約 → overlap 拒否 → Stop で取消 → 再予約 | 拒否分は数えず、取消分は数え、後続の乱数は不変 |
| 4 | 短い repeat を複数回 wrap → switch → 時刻範囲外の switch | 定常周期、正しい境界、overflow は Action 拒否 |
| 5 | RX overflow → sequence error → Full link → Stop → 再開 | Why の優先順位、head、状態の継続 |
| 6 | TX／RX stage が失敗 → 後続 Action → Stop／abort → cleanup | 再呼出しなし、clock 終了、保持の解放 |
| 7 | 異なる delay の二台を共有 medium で逆順に step | 同一出力、未読 segment の保持 |
| 8 | `sim.channel` なし、別 fragment 名、未参加 radio 名 | MR-44 の所定の段階で拒否 |

## 2. Findings

### Major 1 — failure latch を後続の TX が解除できる

**VERIFIED** `M/lib.rs:2686–2708, 3529–3554`、`T:1232–1239`

- TX stage が失敗して `user_code_failed = true` のまま戻る。次の `step` は Action queue を通常どおり処理し、次の TX stage が成功すると印を降ろす。その後 RX も再開できる。
- **新設 test 自身がこの違反を要求している**。`b5-nan` は同じ instance で再予約し、`calls == 2` と segment の生成を assert する。
- 通常の Kernel は step failure で abort に進むため、通常経路での再入は限定される。ただし Provider 自身が MR-44 と設計 §8.7 の不変条件を守っていない。
- **修正** `step` の Action 処理を latch で止める。既存の held TX の処理と Stop の後始末は維持する。失敗時に予約が残らないことは内部の book／segment を直接検査し、再呼出しを成功させる test を置き換える。RX failure → TX Action も追加する。

### Major 2 — switch boundary の overflow が stage failure に化ける

**VERIFIED** `M/lib.rs:2558–2564, 2580–2602`、`crates/ezsdr-radio/src/staging.rs:1408–1410, 2457–2464`

- `switch_boundary(...).unwrap_or(start)` が `TimeOverflow` を捨てる。要求時刻自体が表せると、stage が先に走る。
- **INFERRED** `ideal`、1 GS/s、root 1 GHz、origin 0。ゼロの repeat を再生し、`i64::MAX` を指定して非ゼロの waveform に switch。TX に +400 dB の表を二段置く。境界は存在しないが要求時刻は表せるため、f32 overflow が先に Run を失敗させる。
- MR-16、MR-32 は overflow の拒否を先に要求する。既存の X3xx の境界 test は root への変換自体が溢れるため、この経路を捕まえない。
- **修正** preview の `SwitchRefusal::TimeOverflow` を前半の拒否に含める。`NoPlayingRepeat` 等は現行の後半に残す。上記の 1 GS/s で stage 呼出し 0、`COMMAND_REJECTED`、元の repeat 継続を pin する。

### Major 3 — Stop 自身の stage panic で後始末が途中終了する

**VERIFIED** `M/lib.rs:1781–1805, 3477–3496`、`T:1353–1360, 1414–1430`

- `stop(Orderly)` の最後の短い block で `process` が panic すると、`Err` を保存する分岐を通らず unwind する。`rx_finish`、`release(Never)`、drain の予約に届かない。Stop 内の `advance` でも同様。
- Kernel の `ending.rs:409–430` は Stop を実行済みにしてから panic を捕捉するため、Stop の再試行はない。
- S1a の標準 server で任意の stage を登録する経路はまだないが、公開された `with_stages` で再現可能。現在の panic test は `step` の panic だけを扱い、その後の Stop も検査していない。
- **修正** Stop 内の stage 実行を panic 時にも後始末できる境界で囲み、終了処理後に panic を再送出して KC-30 の分類を維持する。二台の保持 test に Stop 内の panic を追加する。

### Major 4 — `nearest` が範囲外で端点以外を返す

**VERIFIED** `S/radios.rs:628–639, 710–715`、`design/11-simulation-channel.md:128`

- 同一周波数、gain 軸 `[0, 1e-16]`、補正値 `[0, -20]` dB、問い合わせ 10 dB。両方の距離が f64 では `5.0` に丸まり、小さい側の 0 dB を選ぶ。CH-13 の答えは上端の −20 dB である。
- `Class::Outside` 自体は正しいため、Manifest の集計から誤った補正を見抜けない。
- **修正** 範囲外と完全一致を先に処理し、内部だけ隣接する二点の距離を比較する。`linear_axis` と区間探索を共有する。手計算の反例を追加する。

### Minor 5 — `linear` の半分にする式が subnormal の gain 軸で壊れる

**VERIFIED** `S/radios.rs:676–677`、`design/11-simulation-channel.md:128`

- gain 軸が `[-5e-324, 5e-324]`、問い合わせ 0。両端を半分にすると符号付きゼロになり、`t = 0/0`。有限な有効表から NaN が生じる。
- **修正** 差が有限な場合は通常の差で計算し、overflow する場合だけ半分にする。CH-13 の式も揃える。極大周波数と極小 gain の両方を pin する。

### Minor 6 — 失敗した RX start の lookup が Manifest から消える

**VERIFIED** `M/lib.rs:980–995, 1066–1068`

- 最初の block で `begin(Start)` の lookup が Outside を返し、その後の段で非有限になると、ローカルの counter を `stats` に加える前に戻る。既に実行した lookup が記録されない。
- **修正** MR-44 の `begin(Start)` ごとの計数を、その完了時に確定する。最初の block で失敗する Outside／Interpolated の表を追加する。

### Minor 7 — MR-44 の終了記録の説明が Kernel と一致しない

**VERIFIED** `design/09-mock-radio.md:261`、`design/06-kernel-coordinator.md:396`、`M/lib.rs:923, 1136, 1763–1766`

- orderly Stop の最後の publish で初めて失敗した場合は `CleanupFailure` に残る。MR-44 末尾の一律 `Failed` は誤り。
- overflow または discard の直後の abort では `undelivered` が失敗 block の先頭より前になりうる。最初の block が orderly Stop で失敗した場合も、正の cut があれば `rx_settle` は pending row を書く。
- **修正** step failure と Stop failure を分け、abort は RM-16 の「最初の未配達 sample」、row の有無は cut で説明する。Kernel 経由の orderly failure を一例追加する。

### Minor 8 — 合意済みの test plan に対して検出力が不足

**VERIFIED** `T:1126–1210, 1353–1360, 1423–1430, 1437–1482`

- B4 の randomized R4（100 seeds）がない。discard の test は処理個数だけで、`Memory1` の状態を捨てても通る。
- B5b (6) は計画の Abort が Orderly に変わっている。panic 後の `.ok()` は誤りを捨てる。
- S59 は `ideal` の一場面だけで、実測 delay、block header、fault、stats を比較しない。stage の前後で `tx_clipped`／`rx_clipped` の判定位置が変わっても、新規 test は直接検出しない。
- **修正** R4、Abort の (6)、非ゼロ入力での discard 後の最初の値、R5 の s1／s3／s4a 比較を復元する。MR-36 は stage が飽和を作る場合と解消する場合を各一例置く。

### Minor 9 — TX burst ごとに検証済みの表を二次時間で再構築する

**VERIFIED** `S/radios.rs:171–189, 489–498, 557–569, 614–625`、`S/stage.rs:131–144`、`M/lib.rs:2695–2699`

- 1 MiB に収まる 16,000 点の表で、重複照合だけで最大約 1.28 億組を burst ごとに比較する。さらに格子確認、軸の再構築、計数用 lookup がある。拒否される burst にも同じ費用がかかる。
- **修正** `GainTable` の構築と格子検証を一か所に集約し、検証済みの軸・点を共有する。burst ごとの新規 instance には可変状態だけを持たせる。

### Minor 10 — KL と拒否文の条件が曖昧

**VERIFIED** `KNOWN_LIMITATIONS.md:51–55, 269, 301–302`、`S/radios.rs:417–421`

- KL-16 は `tx_delay_samples` による上書きも可能。表自体がなければ未測定でも `impairment_outside` は増えない。
- KL-20 は `sim.channel` なしで自分を名指された Mock が prepare で拒否する条件を明記するとよい。
- KL-61 は ADC の DC と受信中心周波数の違いを Symptom にも反映する。LF board の INFERRED 表示は維持する。
- `1.5 is not in 0 ..= 65535` は範囲の説明として不正確。整数が必要と明記する。

## 3. 問題を認めなかった点

- **RM-23／§59** 宣言値と適用値の分離は妥当。44／45 の制約は Mock と UHD FakeDevice の両方で検査している。
- **CH-7／CH-10／SE-1／SE-12** join 確認、四つの check の登録、schema 生成への追加は整合している。
- **CH-11／SE-6** TX の burst label、RX の Run 単位の乱数名は dispositions R1 と一致。通常経路で stepping 順序への新しい依存は見当たらない。
- **CH-12／MR-32／MR-35** 放射、retire、fold、受信 antenna、read floor が適用値を共有する。D5b の境界検査は有効。
- **MR-27／MR-44** delay 行の順序、stream のない channel の除外、prepare 拒否と medium join の順序は owner 決定と一致する。

**Blocking 0、Major 4、Minor 6。** 特に Major 1 は実装と test が一緒に規則違反を固定しているため、landing 前に修正が必要。

**FAIL**