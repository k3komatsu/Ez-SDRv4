# 指摘の処分 — シミュレーションの劣化モデル step 0（v1 → v2）

| 欄 | 値 |
|---|---|
| 対象 | `36-sim-impairments.md の前の版（記録外）`（v1）と owner の決定（`36-sim-impairments.md` 末尾の表） |
| review | Fable 5.2（`36-review-fable.md`，条件つき可），Astra（`36-review-astra.md`，FAIL），Neon（`36-review-neon.md`，REVISE） |
| 根拠 | `main` の `bc45ac3c`（code は `b18171e0` と同じ行）．略号は `36-sim-impairments.md` の頭の表と同じ（`M/`，`S/`，`R/`，`U/`，`F/`，`NN:<line>`） |
| 処分 | **採る**（v2 に入れた），**解消**（owner の決定か v2 の形で前提が消えた），**一部**，**退ける**，**後へ**，**owner**（§18 で owner に戻す） |

## Fable

| ID | 指摘 | 処分 | 根拠 | v2 |
|---|---|---|---|---|
| F-B1 | Q7 の「周波数をずらす段」は送信の段の規則（予約時一度，時刻に依らない）と矛盾し，repeat の継ぎ目で位相が跳び，門がずれを知らない | 解消（owner Q7′） | `M/channel.rs:214-240`（周波数は timeline から） | §4.1 `lo_offset_hz`，§6.2 の `f_s`，`f_r` |
| F-B2 | resampler の先読みと遅延 0（CH-9）．出口 (i) 送信 path delay，(ii) publish を遅らせる，(iii) ZOH＋計数．門は `(rate_tx+rate_rx)/2` | 採る（(i) を「loop の遅延の合計」に一般化．(ii) は退ける：orderly の Stop は同じ round で受信を出し切る．(iii) は予算 0 のときの戻りとして採る．数えない） | `M/channel.rs:223`，`11:92-104`，`M/lib.rs:1597-1600` | §6.2，§5 |
| F-M1 | ずれた比：KC-15 の L で T0 が 6〜998 s，RM-25 の格子，ρ の丸めで CFO と SCO が食い違う，`lib.rs:1738`，`session.py:746`，`TxPlan::admit` の重なり | 解消（Q5′．比は名目，LO と sample clock は同じ ppb の `p`） | `06:251`，`R/timeline.rs:417-420,584-610`，`M/lib.rs:1736-1739` | §11.1，§11.2 #2 #4 #9 |
| F-M2 | 門 `rate_rx/2` は部分的に重なる帯域を無音にする（実機より静か）．ZOH の像 | 採る | `11:69-79` | §1 の 2，§6.2，§17 の KL-17 |
| F-M3a | loopback の位相雑音は相関分が消えた下限 | 採る（KL．位相雑音は今は作らない） | 物理（INFERRED） | §12，§18 |
| F-M3b | IQ は受信を Δ ずらす tune で送受に分けられる | 採る | 物理（INFERRED．M1 の bench で確かめる） | §12 |
| F-M3c | X300 の受信 DC 自動補正（未確認） | 採る（UHD 4.10 の source で VERIFIED：既定 on，DC の notch．`dc_notch` を置き，受信の `dc_offset` を作らない） | `U/cores/rx_frontend_core_3000.cpp:57`，`U/x300/x300_radio_control.cpp:209-212`，`F/lib/dsp/rx_dcoffset.v:57,88-93`，`F/top/x300/x300_core.v:616-628` | §2，§6.3，§8，§12 |
| F-M3d | `measured.uhd_cal` は bool でなく当たった file | 採る（path と sha256，`ignore-cal-file`） | `U/x300/x300_radio_control.cpp:1866-1877` | §12 |
| F-M3e | PA の測定で受信が先に圧縮しうる．外部 PA は 30 dB の外 | 採る（受信 gain を 3 dB 下げて曲線が動かないこと，鎖ごとの見積り．値は owner） | `plan/maintenance/bench-env.md:5` | §12 |
| F-M4 | 「一つの stage を三か所に」は三つの仕組み．FIR の in-place の尾と群遅延 | 採る → owner（`PathStage` と `fir` を作らない） | — | §5，§7.1，§18 |
| F-M5 | 計数が常に鳴る（振幅の軸，f64 の周波数）．「間」と「外」に分ける．`rows` の格子 | 採る | — | §9 |
| F-M6 | `sim.devices` → `sim.radios`（device は radio の中の一台） | 解消（owner Q9） | KL-16，KL-50 | §4.1 |
| F-m1 | S1a（block 評価）の前に 20 行の bench で速さを測る | 採る（block 評価は S2 で要るときだけ） | `S/channel.rs:369-405` | §10，§17 S2 |
| F-m2 | 受信の評価は channel が外，sample が内．雑音は `(rx, c)` ごとなので block 化で bit を保てる | 採る（順を保つ） | `M/lib.rs:819-821` | §6.3 |
| F-m3 | path の乱数名が coupling の番号で，挿すと後ろが変わる | 解消（path の段を作らない）．装置の段の `i` にも同じ弱さ → Ceiling と書く | — | §7.3 |
| F-m4 | f64 の `Iq` を burst 全体に流すと一時 memory が 4 倍 | 採る（chunk） | `M/channel.rs:285-286` | §10 |
| F-m5 | `--list-stages` | 採る | — | §4.3 |
| F-m6 | `run_process` の署名を変える | 採る（凍結前） | `crates/ezsdr-server/src/process.rs:45` | §4.3，§17 U |
| F-m7 | Δf = 0 は回転を通さない分岐 | 採る（同じ rate，格子に乗る遅延も） | — | §6.2 |
| F-m8 | sum of sinusoids の位相雑音は線 spectrum | 後へ（位相雑音を今は作らない） | — | §18 |
| F-m9 | 1 MiB の表が Manifest を太らせる | 後へ（Q4 の file 参照） | SB-27 `03:281` | owner Q4 |

## Astra

| ID | 指摘 | 処分 | 根拠 | v2 |
|---|---|---|---|---|
| A-B1 | 登録できる比と Run が成り立つ比は違う（decimation の比の上限，sample index の丸め） | 解消（Q5′） | `crates/ezsdr-kernel/src/time/domain.rs:427` | §11 |
| A-B2 | 「T0 最大 2 s」が成り立たない．RM-25，`rx_head` の 24→2 | 解消（Q5′．名目の比） | `R/timeline.rs:584-610`，`M/lib.rs:1736-1739` | §11.2 #2 #4 #9 |
| A-B3 | resampler に CH-9 を満たす設計がない．因果的にして群遅延を実測の予算に含める．CH-12 に最古の入力．pin の一覧 | 採る（先読みを loop の遅延の合計の中に置く＝群遅延は合計に含め，足さない．因果にして足す形は退ける：Q8 の合計より遅れる）．pin は S2 の操作の列に | `M/channel.rs:214-240`，`crates/ezsdr-server/src/catalogue.rs:324`，`11:92-104` | §6.2，§5，§17 |
| A-B4 | 実測の遅延の上書きは RM-23 を変える．宣言値と適用値．他の RX へ移すと治具まで移る．400k/500k は再現できない．負の遅延は CH-9 を破る | 採る（owner Q8．RM-23・MR-32 の文，capability と Manifest に適用値，`radiated`・`retire`・`fold`・核の予算が同じ値．道具は 1 MS/s 以上） | `07:279`，`09:214-216`，`R/measurement.rs:323,357`，`R/x3xx.rs:79` | §4.1，§12，§14，§17 S1a |
| A-M1 | repeat を二周期流す定常は偽（tap が 2L 前）．held→Stop→次，switch，wrap，SOB/EOB，cut | 採る（組み込みは記憶なし．利用者は記憶 `m` を宣言し `⌈m/L⌉+1` 周期．境の表．EOB の尾なしは Ceiling） | `M/lib.rs:1262-1283,2392-2427` | §6.1，§7.2 |
| A-M2 | 受信の reset の規則（start，restart，overrun，sequence error，Full，loss）．rate の変更 | 採る（境の表．rate は Run の間一定なので扱わない） | `M/lib.rs:850-899,943-968`，RM-21 `07:271` | §7.2 |
| A-M3 | Q7 の shift と門は合成できない．carrier の metadata，正確な格子の位相 | 解消（Q7′）＋採る（位相は整数 Hz 部を整数演算） | — | §6.2 |
| A-M4 | resampler だけでは全部の折り返しは消えない（中心の門が帯域内を捨てる，PA の帯域外の成長，blocking） | 一部（門を帯域の重なりにして前者を消す．後二つは KL-17 の Ceiling） | `11:69-79` | §6.2，§17 KL |
| A-M5 | 測定から profile への写像（coupling は gain を除く，PA の入力の基準，雑音は radio に一つ，`IQ(x+D) ≠ IQ(x)+D`） | 採る（coupling は基準点の値−両 gain，`gain_table` は差，PA は `u` で基準の gain から，順は iq → dc，雑音は Ceiling） | `S/channel.rs:295-303,384-403`，`python/examples/simulation_then_hardware.py:78-81` | §4.1，§6.1，§12 |
| A-M6 | binding の取り違え（slot B を slot A で），noise だけの profile に既定の 0 dB 自己結合が残る，二台 | 採る（file に測った selector を `bindings` で写し `profile()` が重ねる．道具は coupling を必ず書く．二台は helper） | `python/examples/_common.py:46-70`，`crates/ezsdr-server/src/catalogue.rs:286-325` | §4.2，§12 |
| A-M7 | `lookup` の二次元，nearest の尺度，位相の wrap，`impairment_held` の名，数える単位 | 採る | — | §9 |
| A-M8 | 利用者の Rust 段の契約と組み立て（`StageImpl` と `PathStage`，`StageContext`，依存，Config→run_process→assemble，check の登録） | 採る（`PathStage` なし，`Config.stages` → `assemble` → validate の check と MockRadio，`ezsdr-sim` に置く） | `crates/ezsdr-server/src/lib.rs:72-89`，`…/process.rs:45`，`…/catalogue.rs:156-205`，`S/lib.rs:71-91`，`crates/ezsdr-sim/Cargo.toml:10-14` | §4.3，§7.1，§17 U |
| A-M9 | 決定性と数値の破綻（global counter，`Inf−Inf`，NaN が 0 になる），`catch_unwind` の限界 | 採る（有限でない出力で Run を止める，`check` の道具，無限 loop は Ceiling） | `crates/ezsdr-hostmem/src/lib.rs:87-101`，KC-30 `06:394` | §7.3 |
| A-m1 | VERIFIED 表の精度（MR-34 の tune の範囲，MA-29，SB-27 は解析したまま，tune は 1 Hz），例が Q3・Q6 を反映していない | 採る（「逐語」を「解析したまま」に，例を書き直し） | `03:281`，`R/x3xx.rs:171-179` | §2，§4.1，§4.5 |
| A-m2 | 再現の識別（`impl_hash` は release 名） | 採る（比べる道具が server の build と script の revision を記録） | `M/lib.rs:81` | §13 |
| A-m3 | 過大設計と risk の分類 | 採る（risky は S1a，S2，S4） | AGENTS §9 | §17 |
| A-§5 | block 評価の細目（lock の順，雑音の順，scratch，oracle）と KL-19．`ch_04` は次の f64 を除く | 採る（S2 で，前に bench．`ch_04` の 1 ULP の局は S1b で test を直す） | `crates/ezsdr-sim/tests/sim_channel.rs:189-200` | §10，§17 |
| A-§6a | 測定の限界（校正 file は impairment 表ではない，loopback は合成の応答，ppm の絶対値，peak は最初の L） | 採る | `python/examples/timed_loopback.py:38-39` | §12 |
| A-§6b | 安全：外部 PA の鎖は 30 dB で足りるとは言えない．鎖ごとに owner の確認 | 採る（手順の形だけ．値は owner） | `AGENTS.md`（safety core），`plan/maintenance/bench-env.md:5` | §12 |
| A-§6c | §59：段の有無で admission，時刻，event が同じことを試す | 採る | `design/vision/10-implementation-path-and-testing.md:105` | §13，§17 S1a |
| A-§7 | 将来（MIMO，KL-50，WASM，radio の一般性），過大設計を避ける | 採る（塞がない．KL-50 は §11.5．API に x3xx の値を焼かない） | `plan/maintenance/33-radio-generality.md`（未照合） | §11.5，§7.1，付録 |
| A-owner | owner へ：Q5 の凍結の範囲，実測の遅延，resampler の遅延，TX memory | 解消（Q5′，Q8）＋ v2 で答えた（§6.2，§6.1，§7.2） | — | — |

## Neon

| ID | 指摘 | 処分 | 根拠 | v2 |
|---|---|---|---|---|
| N-B-1 | ずれた比で KC-15 の L が爆発（502 s，溢れ）．代案 (b) resampler で SCO | 解消（Q5′．(b) は CH-9 で退けたまま：v1 §11.2） | `crates/ezsdr-kernel/src/coordinator/pipeline.rs:756-776` | §11 |
| N-B-2 | resampler と `delay_ns = 0` の CH-9．回転の前に濾波すると折り返す．門は帯域の重なり | 採る（予算，核は Δf で変調した帯域通過＝回転の後の濾波と同じ，門） | `crates/ezsdr-server/src/catalogue.rs:324`，`11:92-104` | §6.2 |
| N-B-3 | Q7 の shift の段は予約時一度の規則と矛盾 | 解消（owner Q7′） | `M/channel.rs:214-240` | §4.1，§6.2 |
| N-B-4 | `measure_device.py` を examples に置くと v58_10 が落ちる．外部 PA に 30 dB は危ない（`P_tx_max + G − Atten ≤ P_rx_max`） | 採る（`python/tools/`，`v58_10` の禁止語に `sim.radios`，鎖ごとの見積り．値は owner） | `crates/ezsdr-acceptance/tests/v58.rs:100-118`，EA-18 `16:206` | §12，§14 |
| N-M-1 | 二次元 `lookup` が非格子，`pa_table`，位相，数える単位で未定義 | 採る（矩形の格子，短い弧，`pa_table` は出力を補間，引くとき一回） | — | §9 |
| N-M-2 | PA を gain の前に置くと高 gain で実機より緩い（§59） | 採る（gain の後，`u = |x|·10^{(g−g_pt)/20}`） | `M/channel.rs:226-231` | §6.1 |
| N-M-3 | 記憶の境（EOB の尾，repeat の switch，sequence error で `begin` なし，`Begin` に時刻と理由がない） | 採る（`Begin.at`，`why`．sequence error で `begin(Gap)`．EOB と switch は Ceiling） | `M/lib.rs:943-957` | §7.1，§7.2 |
| N-M-4 | ずれた比が sigmf，`status["sample_clocks"]`，`next_at` に漏れる．`rx_head`，`closed_short_gap` | 解消（Q5′．外は名目） | `R/staging.rs:259-262`，`M/lib.rs:1736-1739` | §11.2 #9 #10 #22 #23 |
| N-M-5 | `_common.py` の浅い merge は混載 board や二台を表せない．遅延は channel ごとに | 採る（`bindings` を重ねる，遅延は送信 channel ごと） | `python/examples/_common.py:46-70` | §4.1，§4.2 |
| N-M-6 | 利用者の段の validate と prepare の境，`po_11` は外部 crate を見ない，`field_block` の lock，block の API に受信 rate | 採る（validate で id と hash を照合，`po_11` の外は Ceiling，lock の外で呼ぶ，`field` に受信 rate） | `S/lib.rs:78`，`crates/ezsdr-server/src/catalogue.rs:76-95`，`crates/ezsdr-acceptance/tests/governance.rs:191-205` | §4.4，§6.2，§7.3 |
| N-M-7 | UHD の FPGA の受信 DC 自動補正（INFERRED） | 採る（VERIFIED．F-M3c と同じ） | F-M3c と同じ | §2，§8，§12 |
| N-m-1 | 長い Run の f64 の位相，root が 1 GHz でないときの `D_p` と `τ_p`，1 MiB の節と 16 MiB の header | 採る（位相は整数演算，遅延の位相は `D_p/R`）．header は後へ（Q4） | `crates/ezsdr-server/src/transport.rs:86-90` | §6.2 |
| N-m-2 | 過大設計：S3 を 1〜2 種に，`PathStage` を削る | 採る → owner | — | §18 |
| N-§2 | `ch_04` の 1 ULP の局は門の変更で鳴る | 採る（S1b で test を直す） | `crates/ezsdr-sim/tests/sim_channel.rs:195-196` | §17 S1b |
| N-§4 | 将来：MIMO（後で `groups`），KL-50（channel か timekeeper ごとの offset），WASM，HackRF の多段 gain | 後へ（どれも塞がない．KL-50 は §11.5） | `KNOWN_LIMITATIONS.md:87-92` | §11.5，§15 |

## v2 で自分で見つけたこと（review にない）

| ID | 内容 | 処分 | 根拠 | v2 |
|---|---|---|---|---|
| O-1 | Q5′ で効果を当てる上限を `⌈d(V)⌉` にすると，真の `[V−1, V)` の変化を round `V` で当てうる（CH-9(1) 違反）．上限は `⌈d(V+1)⌉ − 1` | 採る | `M/lib.rs:2602-2705`（今は効果と publish が同じ `u`） | §11.1，§11.3 |
| O-2 | 今の `advance` は効果の候補の tick まで受信を出す．二つの上限では受信は `n(V)` 未満まで | 採る | `M/lib.rs:2602-2705` | §11.3 |
| O-3 | `ideal` は sample の瞬間が分数なので Q5′ の整数の上限が Stop の cut と食い違う | 採る（`ideal` で ε と offset を拒む） | `R/channels.rs:880`，`M/lib.rs:1563-1622` | §11.4 |
| O-4 | 伝搬路に `ε·t` の過去は要らない（Medium は真の時刻） | 採る（owner の Q5′ の一文より簡単） | §11.3 の論証 | §11.3 |
| O-5 | ε ≠ 0 の radio では Session の今と装置の今がずれる（実機の装置 0 ではずれない） | 採る（ppm は相対値，helper，KL） | UR-7 `18:254`，`python/ezsdr/session.py:640-760` | §11.4 |
| O-6 | 核の先読みは送信 path delay だけでなく受信 path delay と coupling 遅延も使える（loop の合計） | 採る | `M/lib.rs:821`，`M/channel.rs:223` | §6.2 |

## v2 → v3（Fable の pre-owner check）

| 欄 | 値 |
|---|---|
| 対象 | `36-sim-impairments.md の前の版（記録外）`（v2），`36-preowner-check-v2.md`（Fable 5.2 の owner の前の確認），owner の決定（`36-sim-impairments.md` 末尾の表の P1〜P9 と外部 RF 段の要件） |
| 根拠 | `main` の `bc45ac3c`．UHD 4.10 は container `ezsdr-v4-dev:uhd4.10`（読むだけ，`--network none`）．略号は `36-sim-impairments.md` の頭の表と同じ |
| 処分 | 上と同じ．owner の決定で済んだものは「採る（owner Pn）」 |

| ID | 指摘 | 処分 | 根拠 | v3 |
|---|---|---|---|---|
| P1 | ε と offset の radio は，一つの Run の実機に対応がない（v2 §11.4-2 の「実機ではずれない」は誤り） | 採る（owner P1）：模擬だけの機能，Run の時計に対する相対値，S4 は最後に単独で gate，`cfo_estimate.py` は tune をずらす | `crates/ezsdr-server/src/catalogue.rs:172-174`，UR-5c `18:231`，UR-7 `18:254` | §1-1，§3，§4.1，§12.4，§18 |
| P2-a | Q5′ の論証は成り立つ | 確認（v2 の論証のまま） | `M/lib.rs:734-760,2602-2705,1003-1073`，`M/time.rs` | §12.3 |
| P2-b | orderly の Stop（`M/lib.rs:1597-1620`）を読んでいない | v3 で読んだ．VERIFIED：`1597-1602` で受信を `now` まで出し切り，`1609-1611` で `Never`，`1612-1618` で drain の起床．publish を遅らせる案を退ける理由は成り立つ | `M/lib.rs:1597-1618` | §2，§5 |
| P2-c | §11.2 の 23 行すべては読んでいない | v3 で全行の出典を読んだ．VERIFIED．出典の行を直した：#13 `1539-1541` → `1540-1541`，#16 `1563-1622` → `1563-1620`，#17 `1003-1075` → `1003-1073`，#18 `821` → `822`，#23 `session.py:640-760` → `640-700,1286-1293` | 各行の出典 | §12.2 |
| P2-d | oracle：一つの radio の自己 loopback は ε と offset で bit が変わらない | 採る（`τ_p = 0` で送受の tune が等しいとき．S4 の test に） | §12.3 の写像 | §12.6，§18 S4 |
| P2-e | Session の今の差は本物．症状の時間（1 ppm で約 14 時間，100 ppm で約 8 分，timeout は約 2.8 時間） | 採る（KL 新 B に症状として．MR-11 の文は変えない） | `python/ezsdr/session.py:640-700,1286-1293`，HD-10 `10:44` | §12.4，§18 |
| P2-f | 長い Run の `horizon` の test | 採る | CH-12 `11:106` | §12.4-5，§18 S4 |
| P3 | `ideal` の拒否は S1b から，`lo_offset_hz` は通す，文に直し方 | 採る（owner P3）．`time_offset_ns` は S4 で schema に入るので，その拒否も S4 から | `R/x3xx.rs:20`，`M/profile.rs:100` | §4.4，§18 |
| P4 | `|time_offset_ns| ≥ start lead` を拒否 | 採る（owner P4．S4） | MR-11 `09:124` | §4.4，§12.4 |
| P5 | helper は channel を並べるだけ | 採る（owner P5） | loopback は ppm を測れない（§13） | §4.2，§13 |
| P6 | 門は帯域の重なり．Q1 の文が変わる | 採る（owner P6＋P7）．門は sample ごとに判定し，`Radiated` に送信 rate を足す（門の式に要る．v3 で見つけた） | `11:69-79`，`S/channel.rs:216-223` | §6.2 |
| P7 | 核の限界を数字で KL に，path ごとの半幅を Manifest に | 採る（owner P6＋P7）．数字は KL-17 の書き直し（S2），Manifest は受信する Mock の節に `{tx, tx_channel, rx_channel, half_width, full}` | `R/x3xx.rs:214-216`，`R/channels.rs:880` | §4.5，§6.2，§18 |
| P8-a | 実機の DC 除去の KL が要る | 採る（owner P8．S1a） | `U/cores/rx_frontend_core_3000.cpp:57`，`U/x300/x300_radio_control.cpp:209-212` | §2，§18 |
| P8-b | v2 の出典 `KNOWN_LIMITATIONS.md:115` は DC の項でない | 採る（出典を `bench/2026-12-07-p10-b10/README.md:25-27` に直した）．なお 115 行は KL-53 の Evidence の行（KL-48 を挙げている行で，KL-48 の項の行ではない） | `KNOWN_LIMITATIONS.md:108,115` | §1-8，§2 |
| P8-c | 積分器は stream が止まっていても動く．`begin(Start)` で 0 に戻すと模擬だけの過渡が出る | 確かめた．VERIFIED：ADC の strobe は常に 1，積分器が 0 に戻るのは reset と bit 30 の書き込みだけ，UHD が bit 30 を書くのは固定の値のときだけ，tune の補正は IQ だけ．採る：状態は Run の最初の segment で 0，その後は `begin` で戻さない．残る違いは KL 新 C．再開の前を読んで進める案は退けた（CH-12 の床より下を読み，雑音の引き方も変わる） | `F/lib/control/fe_control.v:68`，`F/lib/dsp/rx_dcoffset.v:83-92`，`U/cores/rx_frontend_core_3000.cpp:147-159`，`U/common/apply_corrections.cpp:159-167` | §2，§6.3，§7.2 |
| P8-d | `dc_notch` は opt-in でよい | 採る（owner P8） | — | §4.1，§9 |
| P9 | PA は gain の後．二つの gain の曲線で確かめる | 採る（owner P9．M1） | `M/lib.rs:1262-1270` | §13 |
| P10-1 | `fir` を作らないと，測った profile が帯域内の特性を持たない | 解消（owner P10：`fir` は組み込みに残す．送受，S3．測る道具が書く） | — | §6.1，§6.3，§9，§13 |
| P10-2 | 時間で変わる fading はどの口でも正しく書けない | 採る（owner P10：作らない．静的な多重路は coupling で書く） | `S/channel.rs:396-403`，CH-4 `11:79` | §5，§9，§16 |
| O-Q8 | 送受の rate が違う Run の誤差を KL に | 採る（KL-16 に．誤差は `τ_rx(r_r) − τ_rx(r_t)`，loopback で分けられない．数えない：受信 rate は表の軸ではない） | 物理（INFERRED） | §4.1，§18 |
| O-§15 | 版を上げないので `sim` 1.1.0 が二つの model を指す | 採る（§16 に注記，KL-28 に一行，C2 は凍結から） | C2 `11:114`，AGENTS §6，KL-28 `KNOWN_LIMITATIONS.md:378-383` | §15，§16，§18 |
| O-EA16 | 新しい拒否と EA-16 の照合 | 後へ（S1a の brief） | EA-16 `16:125` | §4.4，§15 |

### v3 で自分で見つけたこと

| ID | 内容 | 処分 | 根拠 | v3 |
|---|---|---|---|---|
| O-7 | 実機の notch は DDC の前（ADC の 0 Hz）にある．DDC が tune を全部受け持つ Basic/LF では出力の `−f_tune` にあり，tune した周波数の定数を消さない | 採る（帰結は INFERRED，FPGA の順は VERIFIED）．模擬の `dc_notch` は出力の DC だけを消し，測る道具は LO のある board にだけ書く．KL 新 A，新 C | `F/lib/rfnoc/blocks/rfnoc_block_radio/rx_frontend_gen3.v:34-38`，`F/top/x300/x300_core.v:307,627,728-731`，`R/x3xx.rs:285-298` | §6.3，§13，§18 |
| O-8 | S2 の窓の中の送信の周波数は，carrier がなくても burst の境の retune で変わる | 採る（窓の口は sample ごとの周波数を返す） | `M/lib.rs:1262-1270`，`M/channel.rs:234-239` | §6.2，§18 S2 |
| O-9 | carrier は同じ瞬間の別の channel を読むので，S2 の予算は radio の送信 channel の最小の path delay で取る | 採る | §6.2 の予算の論証 | §8.7 |
| O-10 | coupling のない LO の channel は horizon が `Never` で，今の `reclaim_tx` がすぐ捨てる | 採る（carrier のある radio は horizon を下げて渡す．CH-12 は捨てる許しなので文は変えない） | `S/channel.rs:354`，`M/lib.rs:2725-2731`，CH-12 `11:106` | §8.6 |
| O-11 | 受信の carrier の係数は雑音に掛けてはいけないが，今の `field` は雑音を足して返す | 採る（`field_through`．owner Q-R1） | `S/channel.rs:396-403` | §8.3，§19 |
| O-12 | `time_offset_ns` を S1a の schema に入れると，S4 まで書いても黙って効かない | 採る（鍵は実装する段で schema に入れる） | — | §4.1，§18 |
| O-13 | 受信の段は先を読めないので，受信の `fir` は因果だけ | 採る（`center` が 0 でなければ validate で拒否） | CH-9(2) `11:92-101` | §4.4，§6.3 |
| O-14 | carrier に乱数を渡すと，同じ瞬間を何度も読むので（path ごとに `radiated`）決定性が壊れる | 採る（`Place` を分け，carrier には乱数も瞬間も渡さない） | `S/channel.rs:369-405` | §7.1，§8.2 |
| O-15 | 送信 stream のない radio でも prepare は `TxShared` を作るので，受信の carrier はそれを読める | 採る（`ChannelMode` に一つ持たせる） | `M/lib.rs:2953-2961` | §8.3 |

### 確かめていないこと（v3）

code は読んだだけで走らせていない．核の半幅 16（S2 の bench），UBX の回路の順（M1），UBX の DSP の残りで notch がずれる量，`dc_notch` の α の写し（DDC を挟む近似），LFTX/LFRX と外部 mixer の構成（実機で未確認，KL-6），carrier の費用．

## v3 → v4（owner の決定と Fable の確認三つ）

| 欄 | 値 |
|---|---|
| 対象 | `36-sim-impairments.md の前の版（記録外）`（v3），owner の決定（`36-sim-impairments.md` 末尾の表の Q-R1′，Q-R1′-2〜5，N1＋N4，Q-R2′，N2），Fable の `36-preowner-check-v3.md`（R1-a〜d，N1〜N4，まとめて伝えること），`36-rf-mouth-alternatives.md`（案 A〜E，前提 P1〜P13），`36-rf-mouth-c2.md`（C2 の確認 F1〜F7，§2〜§8） |
| 根拠 | `main` の `bc45ac3c`（v3 と同じ commit なので，v3 の出典はそのまま成り立つ）．略号は `36-sim-impairments.md` の頭の表と同じ（`A/` は `crates/ezsdr-acceptance/`） |
| 処分 | 上と同じ．owner の決定で済んだものは「採る（owner …）」，C2 の形で前提が消えたものは「解消（C2）」 |

### owner の決定

| ID | 決定 | 処分 | 根拠 | v4 |
|---|---|---|---|---|
| Q-R1′ | 外部 RF 段の口は radio ごとの RF 前段（C2） | 採る（owner）．v3 の carrier，`Make::Carrier`，`field_through`，channel ごとの `carrier` の鍵，MockRadio の中の保持の規則を消した．RF 前段は `field` の中で lock を持たずに呼ぶ | `S/channel.rs:369-405`，`M/channel.rs:213-244`，`M/lib.rs:823` | §1-1，§8 |
| Q-R1′-2 | `hear(f, k)` を今入れる．W は送受で一つ | 採る（owner）．受信の floor は `read_floor(…, delay + W)`．`hear` の瞬間は `a − k·ratio`（受信 clock の比で正確．O-18） | `M/lib.rs:2752`，`M/channel.rs:185-198`，RM-21 `07:293` | §8.3，§8.4，§8.6 |
| Q-R1′-3 | W の上限 65 536．超えれば prepare で拒否 | 採る（owner）．拒否は MR-44（O-30） | — | §4.4，§4.6，§8.4 |
| Q-R1′-4 | `key` と `draw(key, n)`．memo cache は条件つき．`check` に乱な順 | 採る（owner） | SE-6 `08:27`，`S/lib.rs:167-183` | §8.5 |
| Q-R1′-5 | prepare で W を拒否．実行中は窓の外を読めば model を名指して止める | 採る（owner）．止める道は `field` の誤り（O-16）．文の最終は着地で owner | `M/lib.rs:801,823`，KC-30 `06:396` | §4.6，§8.7 |
| N1＋N4 | 順は S1a → S1b → U → C → S2 → S3 → M1 → M2 → S4．S1a〜S2 は凍結の前 | 採る（owner）．C は約 925 行，合計 約 6,700 行，risky 4 つ．「RF 前段のある radio の核の予算」は C から S2 へ移した | `handoff.md:33`，C2 `11:114` | §1-3，§18 |
| Q-R2′ | 例は既存の example server に `lab.*`．RF 前段の例は IQ mixer | 採る（owner）．`A/src/lab.rs` に `lab.memory_polynomial`，`lab.phase_noise`，`lab.iq_mixer`．crate，`main`，gate，一覧の変更は要らない | `A/src/example_server.rs:10-18`，`A/src/bin/ezsdr-example-server.rs:17-19`，`plan/maintenance/tools/gate.py:73,357`，`A/tests/governance.rs:92-143,191-205` | §4.3，§8.8 |
| N2 | LFRX の DC は実装を足さず KL に | 採る（owner）．KL 新 A，新 C．`lab.iq_mixer` の doc にも書く（O-32） | `U/x300/x300_radio_control.cpp:203-214`，`F/lib/rfnoc/blocks/rfnoc_block_radio/rx_frontend_gen3.v:34-38,162-175` | §6.3，§8.8，§18 |
| N3 | `fir` の点に `rate_hz`．合わない rate は素通しで数える | 採る（orchestrator の決定．Fable が「直す（orchestrator）」とした）．比べ方は O-22 | `R/x3xx.rs:20,79` | §1-5，§4.1，§9，§10，§13 |

### Fable：`36-preowner-check-v3.md`

| ID | 指摘 | 処分 | 根拠 | v4 |
|---|---|---|---|---|
| Q-R1 前提 | carrier の前提八つは成り立つ | 確認．C2 でも使うもの：CH-9(1) は transmitter 全体の規則，一つの `TxShared`，受信は antenna の瞬間，既定の coupling が残る，S2 の予算は送信 channel の最小．`field_through` と「`radiated` の中で同じ lock」は C2 で要らない | `11:92-94`，`M/lib.rs:2953-2960,822-823`，`crates/ezsdr-server/src/catalogue.rs:324`，`python/examples/_common.py:59-63`，`R/x3xx.rs:214` | §2，§8 |
| R1-a | KL 新 E の「書けない」が広すぎる | 解消（C2）．両側帯，像，spur，LO の過渡，IQ が止まっている間の LO 漏れ，IF の素通り，cable の遅延が「書ける」に移った．残る「書けない」は 11 項 | — | §8.9 |
| R1-b | 位置の引数は後から足せない | 解消（C2）．`Rf`，`Air` は不透明な型．`Tone`，`FrontEndContext`，段の入力の struct と `Make` は `#[non_exhaustive]`（O-20，O-21） | — | §7.1，§8.2 |
| R1-c | LO の rate が IQ の核を縮める | 採る（C2 でも残る）．「LO は IQ と同じ stream か IQ 以下の rate」を例と KL 新 E に．縮みは Manifest の `half_width` に出る | `R/x3xx.rs:214` | §6.2，§8.5，§8.8，§8.9 |
| R1-d | 利用者の code を plan の lock の中で呼ぶ | 解消（C2）．RF 前段はどの lock も持たずに呼び，`rf.tx` が一回ごとに plan の lock を取って放す．今も自己 loopback が `field` 経由で自分の plan を読むので，publish は plan の lock を持っていない | `S/channel.rs:370-389`，`M/channel.rs:214-215`，`M/lib.rs:823` | §8.3 |
| Q-R2′ | 例は今の example server へ | 採る（owner Q-R2′） | 上 | §4.3 |
| N1 | 段の順 | 採る（owner N1＋N4） | — | §18 |
| N2 | owner の LFRX での `dc_notch` と KL 新 A | 採る（owner N2） | 上 | §6.3，§18 |
| N3 | `fir` に rate の軸がない | 採る（orchestrator） | 上 | §10 |
| N4 | 凍結との前後 | 採る（owner N1＋N4） | C2 `11:114` | §18 |
| まとめ-1 | 送信側の `fir` に loop 全体を書く代償を KL-16 に | 採る | — | §18（KL-16） |
| まとめ-2 | KL 新 C は三つの話 | 採る（分けるかは着地で owner） | — | §18，§19 |
| まとめ-3 | KL-17 の「S1b から S2 の間」が長く残る | 採る（受ける．KL-17 に書く） | — | §18 |
| まとめ-4 | `po_11` と crate の名 | 解消（Q-R2′）．`ezsdr-acceptance` は `po_11` と `ma_03` の一覧にもう入っていて，`po_11` は `src/` を走査するので `lab.*` も検査される | `A/tests/governance.rs:92-143,191-205` | §4.3，§7.3，§15 |
| まとめ-5 | 既定の coupling の落とし穴 | 採る（拒否は足さない．例は `couplings` を必ず書く．KL 新 E の注） | `crates/ezsdr-server/src/catalogue.rs:324`，`python/examples/_common.py:59-63` | §8.1，§8.8，§8.9 |
| まとめ-6 | carrier の失敗で，Run が次の step の前に終わる場合 | 解消（O-16．誤りはその step の中で出る） | `M/lib.rs:801,823` | §8.7 |
| 聞き返し | 受信だけ外部 mixer のとき | 採る（`receive` だけを書く．`radiate` は既定の素通し：O-29） | — | §8.2 |

### Fable：`36-rf-mouth-alternatives.md`

| ID | 指摘 | 処分 | 根拠 | v4 |
|---|---|---|---|---|
| 案 C | 推す形：Medium の節で呼ぶ RF 前段 | 採る（owner Q-R1′．C2 として） | — | §8 |
| 案 A，B，D，E | 退ける理由 | 採る | P8，P9，P12 | §8.10 |
| P1〜P6，P8〜P10，P12 | VERIFIED の前提 | 確認．P1 を `S/channel.rs:370-389`，P3 を `M/lib.rs:2953-2957`，P4 を `M/lib.rs:2725-2731`，P6 を `M/lib.rs:2910-2914` で読み直した | 各行 | §2，§8.3，§8.6 |
| P7 | S1b の前（周波数の完全一致の門）でも両側帯が聞こえる（INFERRED） | 解消（順）．C は S1b の後なので，門は帯域の重なり | `S/channel.rs:390` | §18 |
| P11 | Mock は LFTX/LFRX の実 mode を信号で表さない（INFERRED） | 受ける．実 IF の両側帯は RF 前段が書く．確かめていない | `R/x3xx.rs:312-333` | §8.9，付録 |
| P13 | 実行の途中の失敗 | 一部を変えた（O-16）．panic と無限 loop は Fable のまま | KC-30 `06:396` | §8.7 |

### Fable：`36-rf-mouth-c2.md`

| ID | 指摘 | 処分 | 根拠 | v4 |
|---|---|---|---|---|
| F1 | Medium は保存された過去を引く（保存は送信側） | 確認 | `S/channel.rs:389`，`M/channel.rs:61-81` | §2 |
| F2 | Medium にはもう記憶がある（一部：核は S2 の設計で，code にない） | 確認 | C9 `11:121` | §6.2 |
| F3 | k ≥ 0 は CH-9 に合う | 採る | `11:92-94`，`M/channel.rs:100-104` | §8.5 |
| F4 | 時刻で `t − k` を引く（REFUTED） | 採る（label で `j − k`） | `S/channel.rs:148`，`11:133`，`M/channel.rs:223` | §8.4，§8.10 |
| F5 | 保持は Medium の `horizon` だけで下がる（C2 では REFUTED） | 採る（`retire`，`fold` で `− W`，floor に `+ W`．文は MR-32，33，35：O-30） | `M/channel.rs:125,147`，`M/lib.rs:2752` | §8.6，§15 |
| F6 | memo cache は条件つき | 採る（四つの条件を trait の doc に） | `M/lib.rs:818-823` | §8.5 |
| F7 | Run の seed から作った key を渡す．CH-11 に一文 | 採る | SE-6 `08:27`，CH-11 `11:105` | §8.5，§15 |
| §2 費用 | `radiated` 一回 数十〜100 ns，W = 64 と二 channel で受信 1 sample 約 10 µs（INFERRED）．上限 65 536 | 採る（費用は実装の後に測る．KL-19 の数字は S2） | `M/channel.rs:214-240` | §11 |
| §3 restart | clock が変わる restart での k の定義（INFERRED） | 解消．送信 stream の segment は Run の間一つの clock で，受信 stream の rate は Run の間一定なので，k は曖昧でない | MR-32 `09:215`，`M/channel.rs:107`，RM-21 `07:293` | §8.4 |
| §3 尾 | EOB の後の尾は電波に出るが，burst の記録に出ない | 採る（KL 新 E の 6） | `M/channel.rs:224-231` | §8.4，§8.9 |
| §3 S2 | 核と窓の深さは足し算で独立（INFERRED） | 採る（S2 の risky の操作に） | — | §18 |
| §4 受信 | `hear` は `field` の中，雑音は後で一回 | 採る．`field` に渡すのは受信 rate ではなく受信 clock の比（O-18） | `S/channel.rs:396-403`，`M/lib.rs:809` | §8.3 |
| §5 panic | 読んだ radio の step の失敗．毒された `Mutex` は Run と一緒に消える | 採る | KC-30 `06:396` | §8.7 |
| §5 W の検査 | 窓の外は None を返し，Medium が覚えて次の step で止める | 一部を変えた（O-16） | `M/lib.rs:801,823` | §8.7 |
| §6 trait | 直した trait | 採る．足したもの：素通しの既定（O-29），`FrontEndContext`（O-20），`Tone::new`（O-21） | — | §8.2 |
| §7 Kernel，凍結 | Kernel は変えない．凍結の前に要るものはない | 採る（順で C は凍結の前に入る．凍結の後の縛りは INFERRED のまま） | — | §8.11，§17 |
| §7 規模 | 約 900〜950 行，risky | 採る（合計には 925 行） | — | §18 |
| §7 規則 | CH-8，CH-11，CH-12，SE-6，MR-32/33/35 に一文ずつ | 採る．CH-4，CH-6 と新しい CH-14，MR-44，MR-45 も（O-30） | `09:221-234` | §8.11，§15 |
| §8 KL | 書けないまま残るもの 1〜7 | 採る（R1-c，成分の帯域，予約時の段の周波数，KL-6 を足して 11 項） | — | §8.9 |
| 確かめていないこと | RM-41 の `tx_booked_bytes` が保持の遅れに効くか | 確かめた（O-31） | `07:426`，`M/lib.rs:2725-2731,2868` | §8.6 |

### v4 で自分で見つけたこと

| ID | 内容 | 処分 | 根拠 | v4 |
|---|---|---|---|---|
| O-16 | RF 前段の失敗（窓の外，範囲外の channel，有限でない値か周波数）は，`field` が誤りとして読んだ radio に返すのがよい．`field` を呼ぶのは受信の publish だけで，publish は `Result` を返す．誤りは決まった sample で，その step の中で出る．Fable の形（Medium が覚え，RF 前段の radio が次の step で止める）より短く，Run がその前に終わる穴がない | 採る（MR-45．reason の fragment は読んだ radio，文は RF 前段の radio と model を名指す） | `M/lib.rs:801,823`（`crates/` を grep．ほかの呼び手は test），KC-30 `06:396` | §4.6，§8.7 |
| O-17 | 新しい crate なら `ma_03` の一覧も変える必要があった．`ezsdr-sim` の依存は固定なので，`Iq` の演算は手で書く | crate の話は解消（Q-R2′）．`Iq` の演算（`Sum`，実数倍を含む）は U で `ezsdr-sim` に約 25 行 | `A/tests/governance.rs:92-143,163`，`crates/ezsdr-sim/Cargo.toml:10-14` | §4.3，§7.1 |
| O-18 | S1b で `field` に足すのは受信 rate（f64）ではなく受信 clock の比（`Rational`）．門の rate と `hear` の `a − k·ratio` の両方に正確に使える．publish はもう比を持っている | 採る | `M/lib.rs:809,822` | §6.2，§8.3 |
| O-19 | S4 では `hear(f, k)` の瞬間を装置の label から求める（`a − k·ratio` ではない）．`rf.tx` は `d(at)` から label `j − k` | 採る（§12.2 に #24，#25．S4 の risky の操作に） | §12.1 の写像 | §12.2，§18 |
| O-20 | `make` に `FrontEndContext { key, tx_channels, rx_channels }` を渡す．範囲外の port の param を prepare で拒める | 採る | MR-31 `M/lib.rs:2910-2914` | §8.2，§8.3 |
| O-21 | `Tone`（`Tone::new`），`Begin`，`Place`（v3 の `tx_channels` は carrier と一緒に消す），`StageContext`，`FrontEndContext`，`Make` を `#[non_exhaustive]` に．struct は定義した crate の外で literal で作れない（MockRadio も外）ので，作る関数を `ezsdr-sim` に置く | 採る | Rust の `#[non_exhaustive]` の決まり | §7.1，§8.2 |
| O-22 | `fir` の `rate_hz` は stream の rate と整数 Hz に丸めて比べる（Q8 の鍵の丸め方と揃える）．x3xx の rate は 200 MHz/N で，送信 1 MS/s 以上では隣と約 5 kHz 以上離れる | 採る（ほかの radio は INFERRED） | `R/x3xx.rs:20,79` | §10 |
| O-23 | orderly の Stop の中の最後の publish で RF 前段が失敗すれば，KC-30 の stop の失敗（CleanupFailure） | 採る（C の risky の操作に） | `M/lib.rs:1597-1602`，KC-30 `06:396` | §8.7，§18 |
| O-24 | 知らない model の Python の一行は節の名を書けない（`v58_10` が `python/ezsdr` の `sim.*` の名を禁じ，`sim.radios` も足す） | 採る | `A/tests/v58.rs:100-118`，`python/ezsdr/session.py:39-43` | §4.6 |
| O-25 | 綴りを誤った節の名（`sim.radio`）は拒まれない | 受ける（今の `sim.*` の節と同じ Ceiling．§4.6 の表に書く）→ 2026-12-26 に置き換え：validate で拒む（pre-freeze review A3） | SB-31 `03:293` | §4.6 |
| O-26 | RF 前段の成分の帯域は port の rate とみなす．非線形で広がる spur も port の帯域で門を通る | 採る（INFERRED．S2 の brief で決める．KL 新 E の 7） | — | §8.9 |
| O-27 | v3 §8.6 の「CH-12 の文は変えない」は C2 では成り立たない（Medium の `horizon` の定義が変わり，floor が窓を含む） | 採る（CH-12 に一文） | CH-12 `11:106`，`S/channel.rs:340-355` | §8.6，§15 |
| O-28 | owner の文の「`receive` は ADC の値を返す」は，Mock の複素 baseband では「その channel が自分の周波数で見る値（RF 前段がないときの path の和と同じ意味，雑音の前）」．例の受信の式はこの意味で書いた（復調器の出力 `mu·E·conj(l) + nu·conj(E)·l` の +own の成分） | 採る（決定を変えない明確化） | `M/lib.rs:823-827`，MR-35 `09:230` | §8.2，§8.8 |
| O-29 | `radiate`，`receive` に素通しの既定を付ける．受信だけ，送信だけの RF 前段が片方を書かずに済み，既定は RF 前段がないときと同じ値 | 採る（test で pin） | — | §8.2 |
| O-30 | 規則の家：保持の文は MR-32（retire），MR-33（timeline の fold），MR-35（read floor）に一文ずつ．W の上限と `make` の拒否は MR-44，MR-45 は RF 前段の配線と実行中の停止 | 採る（一つの話題は一つの家：AGENTS §2） | `09:214-234` | §8.11，§15，§18 |
| O-31 | 保持の遅れは RM-41 の `tx_booked_bytes` に効かない：RM-41 は stream の未再生の予約を record で数え，`retire` を呼ぶのは `reclaim_tx` だけで `TxPlan` だけを触る | 確かめた（VERIFIED） | RM-41 `07:426`，`M/lib.rs:2725-2731,2868` | §8.6 |
| O-32 | 受信の外部 mixer の出力の DC（LO 漏れが自分の受信に入った分など）は LFRX の ADC の 0 Hz に来るので，実機では X300 の DC 補正が消す（出力では `−own`）．模擬では消えない | 採る（例の doc に．INFERRED：LF の実機は未確認．N2，KL 新 A） | `U/x300/x300_radio_control.cpp:203-214`，`rx_frontend_gen3.v:34-38` | §8.8 |

### 確かめていないこと（v4）

code は読んだだけで走らせていない．RF 前段の費用（受信 1 sample あたり約 10 µs は Fable の見積もり．実装の後に測る），S2 の核と RF 前段の組み合わせ（成分の帯域を port の rate とみなすこと：O-26，核と窓の深さが独立なこと）は紙の上．凍結の後の Vocabulary の Rust の署名の縛り．x3xx 以外の radio の rate の間隔（O-22）．LFTX/LFRX と外部 mixer の構成は実機で一度も走らせていない（KL-6）：LF の notch の位置（N2，O-32），LF の LO 位相（`random_unless_timed_tune`），Mock が LF の実 mode を表さないこと（P11）．`lab.iq_mixer` の式の向き（例の doc で決める）と，owner の実物の mixer の細目（LO の stream の rate，受信も外部 mixer か）は聞いていない．§12 の論証（S4 の参照 model で確かめる），核の半幅 16，UBX の中の gain と PA の順，`dc_notch` の α の写しは v3 のまま未確認．行数は見積もり．

## v4 再確認（Astra `36-recheck-astra.md`，Neon `36-recheck-neon.md`．どちらも FAIL）

| 欄 | 値 |
|---|---|
| 根拠 | `main` の `bc45ac3c`（v4 と同じ commit）．略号は `36-sim-impairments.md` の頭の表と同じ（`K/` は `crates/ezsdr-kernel/src/`） |
| 処分 | 採る：v5 の本文を直した．退ける：理由つき．brief へ：失敗を先に示す test を段の brief に回した（`36-sim-impairments.md` §18 の末尾の表）．owner へ：§19 の問い（本文は推す答えで書いた）．一つの指摘が複数に分かれるときは両方を書く |
| 数 | 22 行（重なる指摘は一行）．採る 20，owner へ 1（B3．ほかの三問は採った行から出た．問いは Q-V5-1〜4 の四つ），退ける 3（どれも行の一部），brief へ 15（採った行の失敗を先に示す test．重ねて数える），確認 1（v1 の監査） |
| 再確認 | step 0 の再確認はこれで終わり（AGENTS §9：狭い再確認は一回）．残りは段の brief と失敗を先に示す test，設計の問いは owner |

### 重なる指摘（一緒に処分）

| ID | 指摘 | 処分 | 根拠（VERIFIED） | v5 |
|---|---|---|---|---|
| Astra B1 ≈ Neon B2(a)，m3 | stream のない送信 channel と最初の burst の前に port の clock がない．予算の最小が空 | 採る．arm が送信 stream の clock を登録するとき，その stream の全 channel の格子を決める（`Transmitter::grid`）．点は segment の有無によらず arm から．予算の最小は stream のある送信 channel の上（coupling の port は stream が要るので空にならない）．stream のない port は owner へ（Q-V5-3 (1)）．brief へ（C）：最初の IQ burst の前の LO 漏れ，stream のない port の拒否，受信だけの RF 前段 | `M/channel.rs:91,100-109`，`M/lib.rs:2849-2870,3016-3027,2910-2914` | §1-3，§6.2，§8.2，§4.4，§19 Q-V5-3 |
| Astra B2 ≈ Neon B2(b)(c) | S2 の離散の和が決まっていない（成分の対応，素通し，予算 < 1 sample，丸め） | 採る．port の格子の点を exact な予算の中だけ数え（端は内へ丸める），(点，成分) ごとに自分の周波数で門，回転，核．list の位置で点をまたいで結ばない．素通しは成分ごと（核の exact な値：`a = t_n` で 1，ほかで 0）．`W_p < T_c` は因果な ZOH．正規化は Δf = 0 の原型の重みの和（式は S2 の brief）．`horizon` は `⌈W_p⌉` tick 下げる．brief へ（S2）：点ごとに違う list の長さ，素通しと核が同じ点，予算 0.225／0.999／1.0／1.001 `T_c`，窓の中の burst の境 | CH-9 `11:92-101`，`S/channel.rs:369-405` | §1-4，§6.2，§18 |
| Neon B1(1) | ε > 0 で名目の予算が CH-9 を破る | 採る．予算は真の遅延（`TxGrid.delay`，`RxGrid.delay`）で数える．Neon の案（`join` に遅延を渡す）は形を変えた：`join` は prepare（`M/lib.rs:2957`），stream の clock は arm（`M/lib.rs:3016-3027`）なので，格子は `Transmitter::grid(c)` で後から引く．brief へ（S4）：ε = +1000 ppm，`D_tx = 45`，受信 100 MS/s | `M/lib.rs:2957,3016-3027` | §6.2，§12.3 |
| Astra M4 ≈ Neon B1(2) | S4 が凍結の後に `field` の署名と `reference_ppm` の意味を変える | 採る（口）：S1b で `field` に `RxGrid { period, delay }`，`Transmitter::grid(c)` を真の root tick で足し，S4 は Mock の値だけを変える（`d` は affine なので格子は真の時刻でも等間隔．`Rational::new` は u128 で約分）．Astra の「不透明な写し」は要らない（affine なので period と delay で足りる）．owner へ（意味）：`reference_ppm` を S4 へ移す案を推す（Q-V5-2 (c)）．N4 の前提は S4 で崩れていた | `S/channel.rs:369-405`，`crates/ezsdr-kernel/src/time/rational.rs:47-66`，C2 `11:114`，`design/vision/01-purpose-and-core-boundary.md:196` | §1-2，§8.3，§8.11，§12.1，§19 Q-V5-2 |
| Astra M1 ≈ Neon M1 | cleanup で利用者の code をもう一度呼ぶ．`stop_at` の `?`．`hear` の NaN．`unit(0)`．空の taps．`out` を空にしない | 採る．`field` の評価ごとの latch を `Rf` と `Air`（入れ子も）で共有．`field` は latch が立てば誤り．Medium は `radiate` の前に `out.clear()`．`hear` の有限でない f は MR-45．MockRadio は publish の前に「受信が失敗した」印を立て成功で降ろす（panic でも残る）．印があれば `advance`，`stop`，`stop_at` は `field` を呼ばず `rx_finish` と `release(Floor::Never)` まで進む．`Iq::ZERO.unit() == Iq::ZERO`．`make` が空の taps を拒む．brief へ（C）：普通の失敗，abort，orderly の最後の publish，panic で利用者の code の呼ばれた回数，値を捨てる RF 前段 | `M/lib.rs:762,797-900,1598-1611,3127-3137`，`K/coordinator/ending.rs:409-430` | §1-5，§8.2，§8.7，§8.8 |
| Astra M2 ≈ Neon M1(3) | MA-30 は順に依らない失敗の名を約束しない | 採る．「順に依らない」を，確定した sample と読む radio ごとの失敗の評価に狭めた．終わりの名は MA-30 の最初．KL 新 E の 13．brief へ（C）：二つの読む radio と device loss | MA-30 `05:288`，`K/coordinator/stepping.rs:16-26,186-203` | §8.5，§8.7，§8.9 |

### Astra（ほか）

| ID | 指摘 | 処分 | 根拠（VERIFIED） | v5 |
|---|---|---|---|---|
| B3 | 実測の遅延と capability の admission が合わない | owner へ（Q-V5-1）．Q8 の「capability も適用値」は作れない（前提が崩れた）．推す (b)：capability は宣言値のまま，適用値は Manifest の Mock の節に channel と rate ごと．Astra の候補（宣言を集合にして prepare で狭める）は (a) として並べ，Mock が X310 より緩くなる（Spec の `== 44` が模擬で通り実機で拒まれる）ので推さない．brief へ（S1a）：44，45，測っていない rate，送受の rate 違い，parity，Manifest | `R/channels.rs:561,681-687,934-942,963-971`，`M/lib.rs:470,547,2834-2839`，`crates/ezsdr-server/src/catalogue.rs:193-194`，`K/plan/prepare.rs:12-29,210-244`，RM-30 `07:356`，MA-10 `05:165`，`R/measurement.rs:323,389`，`plan/phase8/54-mock-vs-x310-facts.md:110` | §1-1，§4.1，§4.5，§14，§19 Q-V5-1 |
| M3 | 保持は時間で決まる | 採る（式と例：x3xx の受信 約 98 kS/s で W = 65 536 なら 0.67 s，送信 200 MS/s で約 1 GiB．`ideal` で約 500 MiB）．W の上限は owner の Q-R1′-3 のまま．Q-R1′-3 は窓の長さで決めたので owner へ（Q-V5-4．推す：上限はそのまま，KL に書き C で測る）．brief へ（C）：速い送信と遅い受信，有限の burst，切り替えの繰り返し | `M/channel.rs:71,131-161`，`R/x3xx.rs:53-60`，`R/channels.rs:497-498` | §1-6，§8.6，§8.9，§18，§19 Q-V5-4 |
| M5 | 時計と遅延の定義域 | 採る．範囲は validate（CH-13）で，鍵が入る段で決める．値は owner へ（Q-V5-3 (2)．推す：ppm ±1000，遅延 0〜65 535，dB ±400，`lo_offset_hz` 10^9．算術の限界はその外で，広げるのは足すだけ）．S4 の算術の定義域を §12.4 の 5 に書いた．brief へ（S1a，S1b，S4）：端の値 | RM-23 `07:279`，`M/channel.rs:185-192`，CH-1 `11:50-57` | §1-7，§4.4，§4.6，§12.4，§19 Q-V5-3 |
| M6 | 中心の送信 FIR と repeat の warm-up | 採る．組み込みの `fir` は repeat で circular，有限の burst は 0 で延ばし，chunk は halo．利用者の段は因果のまま warm-up．brief へ（S3）：`center` > 0，taps > L，chunk の境 | `M/channel.rs:285`（chunk の注意） | §6.1，§7.2，§18 |
| M7 | 自己 loopback の oracle が広すぎる．#25 の式 | 採る．不変は「label の予定が固定，時刻に依らない model，Δf = 0，`τ_p = 0`」に狭めた．核は無次元の exact な比から計算する．#25 は `d⁻¹(s(L) − (k + D_rx)·T_rx) = a − k·T_r`．brief へ（S4）：時刻に依る RF 前段と独立に書いた `d⁻¹` | — | §12.2 #25，§12.6，§18 |
| M8 | 測る道具が DC の bin で正規化しうる | 採る（INFERRED）．off-DC（Δ）の bin で正規化し，DC の近くの bin は推定から除いて外から埋める（`fir` に notch を入れない）．KL 新 D に DC の近くの応答．brief へ（M1） | §6.3 の notch の位置（`U/x300/x300_radio_control.cpp:203-214`） | §13，§18 |
| minor：memo と再入 | cache の鍵，cache hit で誤りを保つ，本物の cache の test | 採る（doc）：鍵は操作，port か channel，`RootInstant` の値，`receive` の周波数．窓の外を読んだ評価の値は入れない．**退ける（一部）**：cache hit で誤りを保つ仕組みは作らない（Ez-SDR は cache の枠を作らない：owner Q-R1′-4．doc の規則と `check` の窓の端で拾う）．brief へ（S2）：上限のある cache を loopback に通す | CH-3 `11:65`，`S/channel.rs:125-205` | §8.5 |
| minor：mixer の例 | 違う搬送波の過去を一つの周波数で足す．`unit(0)` | 採る：一番新しい搬送波の sample だけを足し，`unit(0) = 0`．**退ける（一部）**：KL 新 E には書かない（例の簡略で，口の限界ではない．例の doc に書く） | — | §8.8 |
| minor：費用 | `radiate` は核の点ごと．式と bench．KL-19 の暫定 | 採る．式（`hear` の回数 × K × `rf.tx` の回数），使い回し，S2 の最初に bench，KL-19 に C で暫定の一行 | `M/channel.rs:214-244` | §11，§18 |
| minor：拒否 | `Make::Stage` の拒否，submit と次の要求を分ける，EA-18 | 採る．段の `make` の拒否は prepare の MR-44（U）．待っていた submit は `RunEnded`（EA-16 `16:157`），次の要求は `ended`（EA-5 `16:39`）．EA-18 はそのまま | `design/16-easy-api.md:39,157` | §4.4，§4.6 |
| minor：KL の文 | KL 新 A の回避策は LO のある board だけ．「補間側は常に完全」 | 採る．LFRX/BasicRX は信号の側をずらす．補間側は適用した遅延と一番速い送信 channel で条件をつけた | `U/x300/x300_radio_control.cpp:203-214` | §6.2，§18 |
| v1 の監査 | F-B1/N-B-3 closed，A-B1/A-B2/N-B-1 は元の仕組みで closed，F-B2/A-B3/N-B-2 と A-B4 は partial，N-B-4 closed | 確認．partial の三つは B1，B2 の処分で閉じる．A-B4 は Q-V5-1 で owner へ（v4 の P:43 は言い過ぎだった） | — | §6.2，§19 |

### Neon（ほか）

| ID | 指摘 | 処分 | 根拠（VERIFIED） | v5 |
|---|---|---|---|---|
| M2 | S2 × C2 の費用が §11 の見積もりの 10〜30 倍．例の割り当て | 採る．Medium が読む radio ごとに `radiate` の結果を（送信 radio，port，点）で使い回す（純関数で確定済み）．例は loop で足して割り当てなし．brief へ（S2）：bench を最初に | `M/channel.rs:214-244` | §8.8，§11 |
| M3 | KL-20，KL-18 がない．EA-16 ではなく EA-10d | 採る．KL-20 に `sim.radios`（S1a），KL-18 に利用者の段の再現（U）．知らない model の一行は EA-10d（`connect()` だけ．`run()` には出ない）．EA-18 はそのまま．brief へ（U）：`connect()` だけに一行 | `KNOWN_LIMITATIONS.md:278-297`，EA-10d `16:100`，`python/ezsdr/session.py:40-44,1715-1719` | §4.6，§15，§18 |
| m1 | `pa_table` の `in_dbfs` の列の一致は要らない | 採る．点の中で狭義に増える有限の列だけを求める | — | §4.4，§4.6，§10 |
| m2 | memo の `RootInstant` の鍵．`check` の範囲 | 採る．`BTreeMap<RootInstant, _>`（値の `Ord`）．`check` に `k = W`，`W + 1`，`c = tx_channels`，同じ instance の loopback | CH-3 `11:65`，`S/channel.rs:125-205` | §8.5 |
| B1，B2，m3，M1 | — | 上の「重なる指摘」 | — | — |

### 退けたもの（まとめ）

1. Astra B3 の候補（宣言を集合にして prepare で狭める）を推さない（Q-V5-1 の (a) として owner に並べた．Mock が X310 より緩い）．
2. cache hit で誤りを保つ仕組み（Astra minor）．doc の規則にとどめる．
3. mixer の例の簡略を KL 新 E に書くこと（Astra minor）．例の doc に書く．

### v5 で自分で見つけたこと

| ID | 中身 | 根拠 | v5 |
|---|---|---|---|
| O-33 | `field` は今は `Result` を返さない（`(f64, f64)`）．v4 の「publish は `Result` を返す」は publish の側の話で，`field` の誤りは C で足す | `M/lib.rs:823` | §8.7 |
| O-34 | 範囲は凍結の後に狭められないが広げるのは足すだけ．だから物理で要る狭い範囲から始める（Q-V5-3 の推す値の理由） | Vision `01-purpose-and-core-boundary.md:196` | §4.4，§19 |
| O-35 | stream のない port の拒否は，`couplings` を書かない env file（`_common.py` の既定 tx0→rx0）の受信だけの RF 前段に当たる．Q-V5-3 の見え方に書いた | `python/examples/_common.py:59-63`，`crates/ezsdr-server/src/catalogue.rs:324` | §19 Q-V5-3 |
| O-36 | 自己 loopback の不変は，核を無次元の exact な比から計算するときだけ bit で成り立つ（有理数の時刻を f64 にしてから比を取ると ε で最後の bit が変わりうる） | — | §12.6 |

### 確かめていないこと（v5）

code は読んだだけで走らせていない．S2 の核の正規化と縮めた核の周波数特性（S2 の brief），`radiate` の使い回しの効き目と §11 の数字（`rf.tx` 一回 50 ns は仮定），保持の量の式（C で測る），`TxGrid`／`RxGrid` を Mock の中で通す配線（`assemble` が profile 全体を持つことは VERIFIED：`crates/ezsdr-server/src/catalogue.rs:156-194`），off-DC の正規化の「±Δ の間で平ら」の近似（M1，M2），推す範囲の値の物理の妥当さ，§12 の論証（S4 の参照 model）．凍結の後の Vocabulary の Rust の署名の縛りは v4 から確かめていない（Q-V5-2 (c) なら S4 は署名に触れない）．

## v5 の後の owner の決定（Q-V5-1〜4．Fable `36-preowner-check-v5.md`）→ v6

v6 は本文を決定に合わせただけで，新しい設計はない．`36-sim-impairments.md` の末尾の表は byte 単位で v5 と同じ（`36-sim-impairments.md の前の版（記録外）` と比べた）．

| 決定 | 本文の扱い | v6 |
|---|---|---|
| Q-V5-1：capability は宣言値のまま，適用値は Manifest | 原則「装置が報告する値は名目，模擬が掛けた値は Manifest」を §4.1 に一文で．遅延は Mock の節の `applied`，`frequency_shift_hz`・`reference_ppm`・`time_offset_ns` は環境の逐語（SB-27）が記録．tune 後の実の周波数の報告は S1b の brief で確かめ名目に揃える．KL-16 の改訂に「先頭は `applied` を読む」（Fable）．後で CalibrationArtifact で両 Provider の宣言を変える道（RM-23 `07:279`）は塞がない，を §19 に（Fable (d)） | §4.1，§18，§19 |
| Q-V5-2：`reference_ppm` は S4 で LO と sample clock に一度に | Q7，P1，P3，N4 の読み替えを §19 にまとめ，§18（S4 の行，順の「S4 は凍結の後でもよい」），§8.11，§16，KL 新 B に入れた．§12.4 の 5 の ppm の値は「仮に」に | §8.11，§12.4，§16，§18，§19 |
| Q-V5-3(2)：`lo_offset_hz` → `frequency_shift_hz`，上限 10^11 Hz，平行移動だけ | 本文の名をすべて替えた（末尾の表は記録なので元の名）．式の `lo_tx`/`lo_rx` は `shift_tx`/`shift_rx`．反転・image・LO 漏れは RF 前段，を §4.4 と新しい KL 新 F（S1b）に．遅延 0〜65 535，dB ±400．ppm の範囲は「S4 の brief の前に決める」（§4.4，§19 の表，S4 の test）．「凍結の後は狭められない」を「狭めるには `sim` の major」に（Fable） | §1，§3，§4.1，§4.4，§4.6，§6，§9，§13，§18，§19 |
| Q-V5-3(1)：stream のない port の拒否は RF 前段のある radio だけ | ない radio は今のまま無音，理由（env の使い回しと既定 tx0→rx0）を §4.4 に．文に `sim.channel.couplings` と直し方（Fable） | §4.4，§19 |
| Q-V5-4：W の上限 65 536 sample のまま | 「1 GiB は上限ではない（`ideal` に上限なし）」「coupling の `delay_ns` も同じ仕組み」を §8.6，§8.9 の 12，KL-19，KL 新 E に（Fable） | §8.6，§8.9，§18 |
| 報告：P8 の一句，規模，Manifest の行 | P8 の「必ず書く」→「LO のある board にだけ」（N2 から）を §19 の記録の訂正に．規模 約 6,900 行・C 約 1,000 行を了承として §18，§19 に．Manifest の行の形を landing で owner が見る一覧に（§4.5，§19） | §4.5，§18，§19 |

- §19 は「owner の決定（v5 の後）と残る問い」に書き換えた．**owner に残る step 0 の問いはない**．段の brief で決めるものは二つ：`reference_ppm` の範囲（S4 の brief の前に owner），tune 後の実の周波数の報告の確認（S1b の brief．原則の中の確認）．
- §1 は v6 の変更だけにし，v4 → v5 の一覧は `36-sim-impairments.md の前の版（記録外）` §1 を指す．頭の表の状態は「step 0 を閉じた版（2026-12-19）」．
