## Step C 独立コードレビュー

**Model: Codex（GPT-6）**  
対象 `984ad397..090dcc1f`。指定の設計、brief、test plan、owner decisions Q1–Q7 と照合した。静的レビューのみ。編集、build、test 実行、Git への書き込みは行っていない。

### 先に立てた失敗シナリオ

| # | 操作列 | 判定 |
|---|---|---|
| 1 | 自局の `receive → hear → radiate → tx` で lock を再取得 | 実装 OK |
| 2 | 前段付き二局が同一 round で互いを聞き、step 順を交換 | 実装 OK、試験に不足 |
| 3 | TX 200 MS/s、低速 RX、W = 65,536 で最古の入力を読む | 保持計算 OK、KL に誤記 |
| 4 | retune または rate 変更をまたいで過去の sample を読む | retune は timeline 参照、rate 変更は RM-21 で拒否 |
| 5 | repeat switch を挟む窓から旧 burst を読む | 実装 OK |
| 6 | orderly Stop の tail で相手局の `radiate` が panic | 実装 OK、試験に不足 |
| 7 | `sim.channel` なしで前段を指定 | Mock の MR-44 拒否 OK |
| 8 | 同じ Spec と前段付き Profile を UHD に切り替える | CH-13 の検査は残り、UHD は適用しない |
| 9 | Python から標準 server に未知の model を指定、または stage と前段を逆に指定 | 拒否と hint の区別 OK |

### Findings

**Major 1 — 有限の Tone から非有限の field が生じ、正常な無音として記録され得る**

`crates/ezsdr-sim/src/channel.rs:613–619,652–654,491–504`  
`crates/ezsdr-mock-radio/src/lib.rs:1003–1006,1038–1045`

TX 前段が同一周波数の `Iq { re: 1e308, im: 1e308 }` を一つ返す。coupling は +20 dB、位相・遅延 0、受信側は前段も stage もない deterministic な `ideal` とする。

Tone は有限なので検査を通る。path gain 後は両成分が `Inf` になり、受信側の位相 0 の演算で `Inf * 0` が入り両成分が `NaN` になる。`quantize(NaN)` は 0、`saturates(NaN)` は false（`crates/ezsdr-hostmem/src/lib.rs:87–100`）。MR-45 も `rx_clipped` もなく無音になる。

**修正**　`add_component` の回転・gain・加算後の非有限を検出し、該当する送信前段を evaluation latch に記録する。受信 gain 後の `f64` overflow も扱う。有限の `f64` が `f32` への cast で飽和する既存の MR-36 は維持する。新しい拒否条件と文面は owner 決定が必要。上記のケースを前段なしの reader で固定する。

**Minor 1 — `stage::check` が `radiate` を一度も検査せず成功できる**

`crates/ezsdr-sim/src/stage.rs:394–405`、`crates/ezsdr-sim/src/frontend.rs:104–105`

`receive` が常に `Iq::ZERO` を返し、`radiate` が必ず `rf.tx(4, 0)` を読むモデルを登録する。自己 loopback の `field` は `receive` だけで完結し、二つの順列とも成功する。別の reader が聞く実際の Run では必ず MR-45 になる。

**修正**　現在の loopback に加え、前段なしの検査用 reader から四つの TX port を観測する。`receive` が `hear` を呼ばない場合の範囲外 read、非有限 Tone、順序依存を拒否する試験を追加する。

**Minor 2 — KL-63(14) の既定 coupling と LO の説明が実装と異なる**

`KNOWN_LIMITATIONS.md:316`、`crates/ezsdr-acceptance/src/lab.rs:142,205–211`

`sim.channel: {}` の `couplings` は空配列になる（`crates/ezsdr-sim/src/channel.rs:34–35`）。標準 Profile の 0 dB は `crates/ezsdr-server/src/catalogue.rs:330` が明示した TX0 → RX0 である。

さらに `lab.iq_mixer` で `lo_channel=0, iq_channel=1` とすると、継承した TX0 → RX0 でも LO は届かない。漏れを含めて IQ port だけが放射する。

**修正**　owner Q4 の前提を訂正し、Profile の継承、空の coupling、mixer の出力 port を区別する。例には TX1 → RX0 を明記する。設計 §8.9 の注記も同様。

**Minor 3 — KL-19 と KL-63(12) の保持式が受信窓を二重計上する**

`KNOWN_LIMITATIONS.md:297,316`、`crates/ezsdr-mock-radio/src/lib.rs:3139–3155`

MR-35 の公開済み read floor は既に `W_r*T_r` だけ下がっている。現行の式はその floor にもう一度窓を加える。

例として `front_end.rs:509–510` の条件では、2.5 ms 時点の floor は 1.992 ms。保持時間は segment 丸め前で 508 µs だが、KL の式では 516 µs になる。

**修正**　式の `floor` を窓適用前の受信 cursor と明記するか、CH-12 の `horizon` を使い `now − horizon + τ_c + (W_x + e_c)T_c` とする。約 1 GiB という受信窓単体の概算は妥当。

**Minor 4 — KL-63(13) の DEVICE_LOST の保証範囲が広すぎる**

`KNOWN_LIMITATIONS.md:316`、`crates/ezsdr-mock-radio/src/lib.rs:3009–3010,3044–3047,3063–3072`

失敗する reader 自身に、最初の block の publish と同じ tick の `device_lost` を置く。fault 適用前の `emit_rx_until` が MR-45 を返し、失敗印によって後続の fault 処理も抑止される。`DEVICE_LOST` event は発生しない。

F5（`crates/ezsdr-acceptance/tests/sim_stages.rs:322–324,360–385`）が確認しているのは第三の radio の device loss である。

**修正**　KL の保証を別の radio が同じ round に報告した device loss に限定する。同じ reader に fault を置く対照試験を追加する。

**Minor 5 — MR-32/33 に前段導入前の保持条件が残っている**

`design/09-mock-radio.md:218,223–224`

MR-32 は `W + e_c` を説明した後、drop 判定を従来の `j` のまま記述している。MR-33 の「coupling のない channel は完全に fold」も、別 port の前段から読む LO channel には成立しない。

**修正**　CH-12 に従う最古の label を MR-32 で一度定義し、retire と MR-33 の fold が同じ label を参照する。完全な fold の条件は `horizon == Never` に統一する。

**Minor 6 — MR-45 の lifecycle 試験が二度目の error を見逃す**

`crates/ezsdr-mock-radio/tests/mock_channel/front_end.rs:680–697,748–773`

`error.get_or_insert` が step と Stop の error をまとめ、Stop 直前の step の結果も捨てている。失敗済みの step に続く orderly Stop が再び MR-45 を返す変更でも F1 は通り得る。

**修正**　呼び出し別に結果を保存し、最初の失敗以降の step と Stop の `Ok`、Stop 自身が失敗する場合の `Err` を個別に assert する。前段なしの reader が orderly tail で相手の `radiate` panic を受けるケースも加える。

**Minor 7 — step 順交換の F4 が相互受信と同一 round の境界を検証していない**

`crates/ezsdr-mock-radio/tests/mock_channel/front_end.rs:894–977`

coupling は A → B のみで A は `unlinked`。追加 burst と Stop は B の最初の block publish より前に完了する。両局が同じ round で相手を読む際の順序依存は検出できない。手計算との許容差 `1e-3` も ramp の先頭付近の差を隠す。

**修正**　逆方向の coupling と A の受信 link を加え、publish と送信変更を同じ round に置く。両方向の出力を順序間で bit 比較し、境界 sample は独立に量子化した期待値と比較する。

**Minor 8 — CH-11 の順序非依存の記述が noise にも読める**

`design/11-simulation-channel.md:110`、`crates/ezsdr-sim/src/channel.rs:496–503`

同じ RX channel の二時点の `field` を逆順で評価すれば、CH-5 の逐次 RNG の値が逆に割り当てられる。`draw(key,n)` の順序非依存とは条件が異なる。

**修正**　前段の noise 加算前の値について順序非依存と書き、field 全体には同じ BindingProfile と CH-5 の channel 内 sample 順を条件として残す。

### その他の確認結果

- **VERIFIED**　Medium の lock は `gather` で解放され、`radiated` と `grid` の plan lock は user code をまたがない。自己再入の lock 順は妥当。
- **VERIFIED**　`extra_labels` は `u128` の積と剰余による正確な ceil、飽和加算を使用する。retire と fold は同じ計算を共有し、全 port と自局受信の horizon を考慮する。
- **VERIFIED**　SE-6 の `draw`、二つの独立した permutation、評価単位の first-error latch、失敗後の Action 拒否と cleanup の印解除は設計に沿う。
- **VERIFIED**　kind → hash の検査順、`--list-stages` の `frontend`、Python の hint、mixer の parameter 拒否は Q1–Q7 と整合する。KL-62 の前段への案内も妥当。
- **試験上の留保**　`sim_channel.rs:1107–1198` の noise を含む bit 固定値は CH-11 の platform ceiling の影響を受ける。また `front_end.rs:514` の `.take(2_100)` は先に出力長を assert すると、第二 block の欠落も検出できる。

**Blocking 0、Major 1、Minor 8。** 有限値から生じる非有限の field が無音として成功する経路は、着地前に解消すべきと判断する。

**FAIL**