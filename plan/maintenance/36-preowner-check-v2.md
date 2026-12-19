# owner に出す前の確認 — シミュレーションの劣化モデル step 0（v2）

| 欄 | 値 |
|---|---|
| 確認者 | Fable 5.2（`claude-fable-5-2`），2026-12-19．repository は読むだけ |
| 対象 | `36-sim-impairments.md`（v2），`36-dispositions.md`．根拠は `main` の `bc45ac3c` |
| 略号 | `M/` = `crates/ezsdr-mock-radio/src/`，`R/` = `crates/ezsdr-radio/src/`，`NN:<line>` = `design/NN-*.md`，`U/`・`F/` は UHD 4.10 の `host/lib/usrp/`・`fpga/usrp3/` |
| 結論 | 推す形（案 A，Q5′ の装置の時計）は成り立つ．ただし **owner に言うべき点が v2 の §18 の一つより多い**．前提が違っていたのは P1（「実機ではずれない」），P7（「強い decimation のとき」），P8 の出典，P5 の helper |

## 聞く順（推す順）

1. **P1**：ε ≠ 0 は一つの Run の実機に対応がない（S4 と `cfo_estimate.py` の位置づけ）
2. **P10**：段を絞る（§18-1）と，それで帯域内の周波数特性と fading が入らないこと
3. **P6＋P7**：門が Q1 の文から変わること，核が縮む条件の数字
4. **P8**：実機の DC 除去の KL（模擬と無関係に要る）
5. P3，P4，P5，P9 は orchestrator の決定としてまとめて一度に伝える（覆せる）

## P1．ε と offset の違う radio は，一つの Run の実機に対応がない — **v2 の説明が違う**

- v2 §11.4-2 は「実機では Kernel の今が装置 0 の時刻なのでこのずれはない」と書き，Session の今との差を「模擬だけの差」として KL にする．
- VERIFIED：server は一 Run に UHD binding 一つ（`crates/ezsdr-server/src/catalogue.rs:172-174`）．一つの radio の二台目以降は clock も PPS も `external` 必須で，文は「Devices that do not share them belong in separate Sessions」（UR-5c `18:231`）．Kernel の今は装置 0 の時計（UR-7 `18:254`）．
- だから実機の一つの Run では送受は必ず基準を共有し，CFO も SCO も 0．基準の違う二台は **別の Session（別の process，別の「今」）** でしか動かない．
- 帰結：(a) `reference_ppm` ≠ 0（S1b の LO，S4 の sample clock），`time_offset_ns`，`lo_offset_hz` を使う script は「(4) 実機へ，script は同じ」が成り立たない．`cfo_estimate.py` を実機で走らせると 0 Hz が出る．(b) 「Session の今との差」は模擬と実機の差ではない．一つの Run に時計を二つ入れれば必ず出る物理で，実機なら二つの Session の「今」の差に当たる．避ける方法はない（Kernel の今は一つ）．
- 直した推し：`reference_ppm` と `time_offset_ns` を **「Run の時計（Authority）に対する相対値」と定義**する（実機の装置 0 と同じ立場の radio が 0）．KL は「基準の違う radio を一つの Run に入れられるのは模擬だけ．実機では別の Session」と書く．
- owner に聞くこと：**S4（約 900 行，risky）をこの step に残すか**．推す：残すなら M2 の後の最後に置き，単独で gate する．理由：ほかの段は S4 に依らない．測る道具は ppm を書けない（P5）．「測って→模擬→実機」の流れの外にある．
- 聞き返し：「実機で二台の CFO を試すには？」→ 今は二つの process．同じ script にするには UHD binding 二つの Run が要る（別の設計）．「S1b の LO だけは？」→ 約 100 行分で安い．残してよいが模擬だけの機能と書く．

## P2．Q5′ の論証（装置の時計，label は名目，round ごとに上限二つ）— **成り立つ**

- VERIFIED（読んだ）：受信の publish は `v_after(origin, ratio, stop−1) ≤ until`，つまり「瞬間 < until」の正確な比較（`M/lib.rs:734-760`，`M/time.rs`）．`advance(u)` は効果と publish に同じ `u` を使う（`M/lib.rs:2602-2705`）．起床は `M/lib.rs:1003-1075`．送信の gain・周波数・位相の timeline は sample の label で引く（`M/channel.rs:234-239`）ので，label < 装置の今の値は確定している．
- 論証を追った：`n(V) = ⌈d(V)⌉`．publish は整数 label `L < n(V)` ⇔ `L < d(V)` ⇔ 真 `< V`．効果は `n(V) ≤ x ≤ n(V+1)−1` ⇔ 真 `∈ [V, V+1)`．起床 `⌊d⁻¹(x)⌋` はその round にちょうど当たる．遅い装置で効果の区間が空になる round も害がない．O-1（上限は `d(V+1)` 側）は正しい．
- 「上限なし」：算術は正確な有理数で，i128 に収まる範囲は実用上無限（INFERRED．§11.4-4 のまま．`horizon` は溢れると `Unknown` を返し送信の retire が止まる（CH-12）ので，S4 の test に長時間の `horizon` を一つ入れる）．
- 見つけたこと（test の oracle に使える）：**一つの radio の自己 loopback は ε と offset に対して bit が変わらない**．受信 label `L` の antenna の瞬間 `d⁻¹(L − D)` を同じ `d` で戻すと `L − D` になる．ε が効くのは radio の間だけ．一つの radio だけの Run で ε ≠ 0 と書いても信号は変わらず，Session の今だけがずれる（物理的な意味がない）．
- Session の今の差は本物（`python/ezsdr/session.py:669-694,1286-1293` は `status["now"]` を使う）．見え方：速い radio は `after(x)` の送信が `εt > lead` で LATE（1 ppm で 14 時間，100 ppm で 8 分）．capture の `at` が装置の過去なら最初に届いた block から（HD-10 `10:44`）．遅い radio は配達が `|ε|t` 遅れ，capture の既定 timeout（n/rate＋1 s）に 100 ppm で 2.8 時間後に当たる．
- 聞き返し：「LATE の文で原因が分かるか」→ 分からない（Session の今では未来）．MR-11 の文は変えず，KL に症状として書く．

## P3．`ideal` で ε と offset を拒む — **成り立つ（変更つき）**

- 正確な条件は profile ではなく「`root_ticks_per_tick` が整数」．`ideal` でも 1 MS/s なら整数．x3xx は 200 MHz/N で常に 5N ns（`R/x3xx.rs:20`，`M/profile.rs:100`）．VERIFIED．
- それでも profile で拒むのがよい：`ideal` は Session の途中で rate が変わりうるので，比で判定すると実行中の拒否になる．既定の profile も例も x3xx（`crates/ezsdr-server/src/catalogue.rs:301`．`python/` に `ideal` の使用なし）で，利用者の損は小さい．一般形（上限を有理数で渡す）は `advance` 全体の書き換え．
- 変更：**拒否は `reference_ppm` を読む最初の段（S1b）から入れる**．v2 のままだと S1b で通った `ideal` の Run が S4 で拒否に変わる．`lo_offset_hz` は `ideal` でも通す（CFO の test に使える）．文に「profile x3xx を使う」と直し方を入れる．
- 聞き返し：「`ideal` で SCO は？」→ できない．x3xx で試す．

## P4．`time_offset_ns` の範囲 — **owner が知るべき（v2 は §11.4-3 に一行だけ）**

- 正の offset が start lead（既定 2 s）− startup latency を越えると start が MR-11 で LATE．負で大きいと stream の始まりが真の時刻で `|o|` 遅れ，Session の待ちが timeout する．実用は `|o| ≪ 1 s`（模擬だけの制限．実機の別 Session は任意の差）．INFERRED（§11 の写像から）．
- 推す：prepare で `|time_offset_ns| ≥ start lead` を MR-44 で拒む（LATE の文では原因が分からない）．用途は sample 未満〜数 sample の時刻差（S2 の核があって初めて見える）．

## P5．ppm は相対値で書く — **成り立つ（言い方と helper を変える）**

- P1 の定義にする（規約ではなく意味）．
- helper の「二つの profile をまとめて `reference_ppm` を差に直す」は要らない：loopback は ppm を絶対値でも相対値でも測れず（§12），`measure_device.py` は常に 0.0 を書く．差に直す入力がない．`reference_ppm` は利用者が手で書く数．helper は channel を並べるだけにする．

## P6．門 `|f_s − f_r| < (rate_tx + rate_rx)/2` — **成り立つ．Q1 の文が変わるので owner に言う**

- 物理は正しい：送信は `f_s ± rate_tx/2`，受信は `f_r ± rate_rx/2` を占め，重なる条件がこの式．Q1 の `rate_rx/2` は広い送信の端が受信帯域に掛かる場合を無音にする（実機より静か）．CH-4 の今の門は `11:69-79`（VERIFIED）．
- S1b〜S2 の間：新しく通る範囲（差が `rate_rx/2` 以上）は ZOH の一点で回すので，帯域外の成分が折り返して聞こえる（実機より大きい）．「S1b は Q1 の門，S2 で広げる」も考えたが良くならない：rate_tx > rate_rx の折り返しは今もあり（KL-17），どちらも二つの landing の間だけ．
- ただし核が ZOH か縮んだ path では折り返しが残り続ける（P7）．
- 聞き返し：「実機は？」→ 受信の decimation filter が帯域外を落とす．「選べるか」→ 選ばせない．

## P7．核の先読みを loop の遅延の中から取る — **成り立つ．忠実さの代償の書き方が甘い**

- 予算の式 `W ≤ D_tx·T_tx + τ_p + D_rx·T_rx` は VERIFIED：送信の値は label で確定（P2），受信は `now` より前だけ読む（`M/lib.rs:821`），x3xx は送信 45・受信 0（`R/x3xx.rs:214-216`）．publish を遅らせる案を退ける理由（orderly の Stop）は読んでいない（INFERRED）．
- 代償：decimation 比 `M = rate_tx/rate_rx` のとき完全な核は約 `16·max(1, M)` 送信 sample（16 は仮の値）．予算は 45（実測の例では 36）なので，**完全なのは M ≤ 約 2.8（実測 36 なら 2.25）まで**．M = 10 で半幅は受信 4.5 sample，M ≥ 45 では受信 1 sample 未満で実質 filter なし．v2 の「強い decimation」は 3 倍から．補間側（rate_rx ≥ rate_tx）は常に入る．
- 既定の遅延 0：`ideal`（path delay 0，`R/channels.rs:880`）で `delay_ns` 0，または実測の適用値が 1 未満なら ZOH のまま．門だけ広がるので，その Run は帯域外が折り返す状態が続く．
- 変更：(a) KL に数字で書く．(b) **path ごとの適用した半幅を Manifest に出す**（Q8 の適用値の隣）．縮みを黙って行うのは Q3 の決定（黙って補わない，数える）と合わない．v2 は「数えない」．(c) 新しい鍵は足さない．
- 聞き返し：「予算を増やせるか」→ coupling の `delay_ns` を足せば増えるが loop 遅延が実測からずれる．勧めない．「遅延を足してでも完全な核は？」→ Q8 の合計が狂うので退けた．

## P8．受信は `dc_offset` でなく `dc_notch` — **成り立つ．出典が一つ違う**

- VERIFIED（UHD 4.10 を container で読んだ）：`DEFAULT_DC_OFFSET_ENABLE = true`（`U/cores/rx_frontend_core_3000.cpp:57`），X300 が各 channel に設定（`U/x300/x300_radio_control.cpp:209-212`），`ALPHA_SHIFT = 20`（`F/lib/dsp/rx_dcoffset.v:57`）．Ez-SDR の UHD Provider に `dc_offset` の呼び出しはない（`crates/ezsdr-radio-uhd`，`ezsdr-uhd-sys` を grep）．
- 違い：v2 が挙げる `KNOWN_LIMITATIONS.md:115` は KL-48 の Evidence の行で，DC の項ではない．`KNOWN_LIMITATIONS.md` に DC 除去の項は見つからない．**「X310 は受信の DC を約 5 ms で消す（定数の波形は消える）」は模擬と無関係な実機の制約で，KL が要る**（owner）．
- opt-in でよい：既定で入れると定数の波形を使う既存の test の bit が変わる．測る道具が必ず書く．`dc_notch` を書かない Mock は実機より DC が残る（v2 の KL のまま）．
- 細部（brief へ）：FPGA の積分器は stream が止まっていても動く．`begin(Start)` で状態を 0 に戻すと，DC を含む信号が続く中の再開で模擬だけ過渡が出る．
- 聞き返し：「同じ周波数の loopback で送信の LO 漏れは？」→ 受信で DC になり notch が消す（実機も模擬も）．測るときだけ受信を Δ ずらす．

## P9．PA は gain の後 — **成り立つ**

- gain は予約時に決まる（`held.values`，`M/lib.rs:1262-1270`．VERIFIED）．測った gain の点では `u = |x|` で前提なしに正確，点の間と外だけ「gain の後」の仮定で外挿する．
- UBX の中で減衰器が増幅器の前にあることは UHD の source からは確かめられない（INFERRED．v2 も未確認と書く）．M1 で二つの gain の曲線が `u` の上で重なるかを見れば確かめられる（測定を一つ足すだけ）．

## P10．段を絞る（§18-1）— **成り立つ．帰結を二つ添えて聞く**

- 推しは「はい」のまま（三人とも過大と言った．後で足せる）．Q0 の「三か所に同じ stage」と Q1 の「S3 に残す」が狭まる．
- 帰結 1（v2 の KL の一覧にない）：`fir` を作らないので，**測った装置の profile は帯域内の周波数特性（端の落ち，ripple）を持たない**．`gain_table` は tune ごとの平らな複素利得．これは chirp の loopback で測れる装置の特性で，広帯域（UBX-160）の実験に効く．KL に書き，「後」の先頭を `fir` にする．利用者の Rust 段（記憶 `m`）では今でも書ける．
- 帰結 2：時間で変わる fading は今はどの口でも正しく書けない．受信の利用者の段は雑音ごと fade する（雑音は field の中．`M/lib.rs:821-826`），送信の段は予約時に一度だけ．静的な多重路は coupling を並べれば書ける（CH-4）．
- 聞き返し：「fading を試したいときは？」→ 静的な多重路は今，時間変化は `PathStage` を足す段で．

## そのほか（成り立つ．owner には要約だけ）

- Q8：`loop_delay_samples` の鍵は送信 rate だけだが，受信側の遅延は受信 rate で変わる．送受の rate が違う Run の誤差は Q8 の KL に含める．
- §15：版を上げないので `sim` 1.1.0 が二つの model を指す期間がある（Q2 で受けた範囲の延長．凍結前）．
- 新しい拒否（CH-13，MR-44）の EA-16 との照合は brief で．

## 確かめていないこと

`M/lib.rs:1597-1620`（orderly の Stop）と §11.2 の表の 23 行すべては読んでいない（読んだのは #1，#11，#14，#17〜#20 に当たる code）．核の半幅 16 は v2 の仮の値．UBX の回路の順．DSP の tune による notch の位置．
