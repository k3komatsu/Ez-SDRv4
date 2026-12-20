# 時刻を持たない装置と，時刻のつながりを失う装置 — step 0 の設計（v5：P+）

| 欄 | 値 |
|---|---|
| 状態 | **v5：step 0 を閉じた版（2026-12-20）．** v4（owner の Q-B，Q-C，Q-D の決定を入れた版）に，一回きりの narrow re-check（`recheck-opus.md`，`recheck-neon.md`．どちらも FAIL で，決定の向きは開かない）の指摘を処分して入れた．再確認はこれで終わり（AGENTS §9 step 0）．次は着地（§9 の段 0）．owner には Q-B の約束の正確な形（§13）を orchestrator が伝える．処分は `dispositions.md` の §9（v3→v4）と §10（re-check），v4 からの差は §7.5 |
| 決まった形 | **P+**（Q0）．区間ごとの SampleClock を primary root（host の時計で進む root）に掛け，受信の origin は host の時計による推定，区間の中は sample 数．`estimate` の二つの幅は optional で，書くなら保証（Q-C）．区間の中の drift は受け入れて記録し，速い水晶では `now` が block の終わりに届いてから publish，抱える量に上限を置き超えたら印つきで再開（Q-B）．B の rate は Session ごとで，Run の中の変更は作らない（Q-D）．coordinator の code は変えない |
| 根拠 | `main` の `13e8cc9a`（読むだけ）．v3 の `aa923cc9` から，本文が引く Kernel の code と spec 01・02・04・05・06・16 は変わらず，spec 07 は RM-23 だけが変わった（本文の行は同じ）．変わった所（Mock の行，KL-61）は直した．`NN:<line>` は `design/NN-*.md` の行，code は `crates/` からの path．HackRF・bladeRF・SoapySDR の事実は v1 §2 と Fable の二つの pre-owner check |
| 範囲 | `radio.hardware_time: false` の装置（HackRF One．以下 H）と bladeRF（以下 B）．B の Run の中の rate の変更は作らない（Q-D）．X3xx と MockRadio の振る舞いと record は変えない．H の半二重（G10）は扱わない |
| 印 | VERIFIED：読んで確かめた（行つき）．INFERRED：推論（確かめ方を書く） |

## 1. 要約

- **模型は P+（owner Q0）．** H の受信は区間ごとに新しい SampleClock を primary root に掛ける．区間は RX を始めてから，最初の欠落か抱える量の上限で止まるまで．区間の始まりは host の時計で推定し，区間の中は始まり＋sample 数÷rate．送信と `at` は host の時計で狙う近似．Python は X3xx と同じ．
- **owner の決定（2026-12-20）を本文にした．**
  - **Q-B drift は受け入れて記録する（§4.4）．** H の水晶の誤差は典型で 10〜20 ppm，途切れない受信で時刻は host の時計から 1 時間に典型 0.04〜0.07 s ずれる．これは典型で上限ではなく，host の時計の誤差は host 次第（値は H1 の bench）．速い水晶では Provider が block の終わりまで `now` を待って publish する（TM-13b の一節．約束は「publish の後に始まる pass と round の `until` 以前」まで：component の側で入力が `until` を越えるのは一 pass までで，溜まり続けない．Q-B の記録の「`until` 以前と頼れる」の正確な形：§4.4，§13）．抱える量に上限を置き，超えたら印つきで自動再開する（H1）．定期の再開（B-2）は調整の手．
  - **Q-C 二つの幅は optional，書くなら保証（§4.3，§7.2）．** 最初の H は受信の始まりの幅だけを書き，送信は `{}`，drift は書かない．`drift_uncertainty_ppb` と TM-14 の `drift_uncertainty` の違いは着地の表（§7.2）．
  - **Q-D B の rate は Run の中で変えない（§4.7）．** Ceiling．凍結前は TM-13e の最後の文の `;` 以後（radio の事実）を RM-21 へ移すだけ．v3 の B2，T16，TM-13e の新しい文，TM-13b・TM-13d の B の節は消した．33 §6 の判断 3 を取り消す（文案は §4.7）．
- **凍結前の変更（段 K．§7.0 が最終の一覧）．** 01 §4 の `ClockEstimate` と record の欄，TM-13a・13b・13d・13f の文，TM-13e の節を RM-21 へ移す，SC-12・13・25 の文，`time/domain.rs`，schema 3 本，偽の untimed Provider と T1〜T15．coordinator の code は変えない．risky（§9）．v5 で K-2・K-3・K-6・K-7・K-8 の文と code の注記を直した（§7.5）．SC-13a は変えない（K-8 を SC-13a の数え方に揃えた：§4.5）．
- **凍結後（§9）．** H1（H の Module）と B1（B の Module）だけ．
- **owner に残る問い：なし（§13）．** 伝えること：Q-B の約束の正確な形（re-check Opus M2．orchestrator が一行で）．着地で見せるもの（record の欄の名，KL の文，33 の取り消しの文）と，H1・B1 で聞くもの（二台の H，嵐と抱える量の上限の値など）は §13 に並べた．

## 2. 事実

### 2.1 HackRF

v1 と Fable（P1〜P6）から変わらず：H1 転送に時刻の欄がない（`hackrf.h:963-976`）．H2 半二重．H3 shortfall で受信は捨て送信は 0 を出し，カウンタは進まない．統計は回数と最長だけ（`sgpio_m0.s:56-65`）．H4 モードを始めるたびにカウンタと `error` を 0 に．H5 limit 1 なら最初の shortfall で IDLE へ（`:355-410`）．`error` は 1 RX_TIMEOUT，2 TX_TIMEOUT，3 MISSED_DEADLINE．H6 limit の API は firmware v2022.09.1（USB API 0x0106）以上．H7 止まった後 buffer の残りは届かない（INFERRED）．H8 送信は 16 384 sample で始まり，最後の転送は 512 byte 境界まで 0 で埋まる（`hackrf.c:2143-2150`）．H9 時刻指定の開始はない．H10 shortfall の頻度と再開の時間は未測定．

- **H11（v4 で直した）** vendor の blog は「HackRF One が検出する周波数は 10 or 20 kHz ずれうる」（1 GHz の例．GSG「Receiving WWVB with HackRF Pro」2025-10-31）と言う．10〜20 ppm はこの例から割った**典型**で，仕様の上限ではない．HackRF Pro は約 1 ppm．CLKIN に 10 MHz が来ると内部の水晶の代わりに使い，切り替わるのは送受信を始める時だけ（hackrf.readthedocs.io の External Clock Interface）．文は Fable が読んだ（VERIFIED：pre-owner check v3 §1）．sample の clock が同じ水晶から出ること，部品の許容差と温度の幅は INFERRED（H1 の bench で測る）．
- **H12** `m0_count`・`m4_count` は 32 bit の byte のカウンタで，20 MS/s で約 107 秒で一周（`plan/maintenance/33-facts-hackrf.md:49-51`．VERIFIED）．

### 2.2 bladeRF・SoapySDR（v1．変わらず）

B1 timestamp は channel の rate で進む FPGA のカウンタ（`libbladeRF.h:2500-2505`）．B2 受信の overflow は数まで分かる．B3 underrun は報告されない（`libbladeRF.h:2377-2385`）．B4 `bladerf_get_timestamp` は粗い推定．B5 rate の変更の間のカウンタは INFERRED．B6 遅れた送信 buffer は印なしで出る（INFERRED）．S2 SoapyHackRF は装置の欠落を隠す．S3 SoapyBladeRF は変更の後の時刻を近似でつなぐ．B4・B5・S3 は Run の中の rate の変更のための事実で，Q-D の後は使わない．

### 2.3 Ez-SDR（`13e8cc9a`．VERIFIED）

v2 §2.4 の事実（record の欄 01:83-85，radio の clock は primary root，UR-6，`WallAuthority`，`lost` なしの `RESTARTED` を受ける continuity，`RX_OVERFLOW` の cause）は変わらない．v4 で使う事実（番号は v3 のまま．v3 の E3〈KC-17〉は B2 のためで消した）：

| # | 事実 | 行 |
|---|---|---|
| E1 | MA-20：`step(until)` は `until` より後に出さない．device-paced では取れる分だけ消費し，残りは link に残る．device-paced の `until` は pass の `now`．参照の component は `until` を見ない．block が `now` 以前と言う規則はない（01〜07 を grep） | 05:215，`coordinator/paced.rs:108-109`，`ezsdr-acceptance/src/stream_clock.rs:385-392` |
| E2 | 送信の admission は registry の最新の生きた clock を毎回読む | `coordinator/state.rs:505-507`，`admission.rs:143-152` |
| E4 | radio の rate の key は class を持たない．Kernel は Session の rate の変更を admission で，Spec の予定を validate で断る．Python の `sample_rate` の setter と `start(sample_rate=)` は `Error`（理由の文は X3xx の bench 待ち：`BENCH_RATE`） | `ezsdr-radio/src/lib.rs:211-212, 223`，RS-52（04:276），SB-16（03:189），RM-21（07:271），16:134，16:141，`python/ezsdr/session.py:484, 503-504, 653-654` |
| E5 | RM-25：origin は root の lattice（`root_ticks_per_tick` の分子の倍数）の上．1 GHz の root で 20 MS/s は 50 ns，2 000 001 Hz は 1 秒．後の clock をいつ割り当てるかは Vocabulary（TM-13a） | 07:291，01:160 |
| E6 | MockRadio は stepped で Simulation 以外を断る（MR-7）．device-paced の class は stepped の Provider を断る（KC-2a） | `ezsdr-mock-radio/src/lib.rs:683, 3181-3187`，`pipeline.rs:237-247` |
| E8 | carry の `lost` は「あった分の和」で，両方なしのときだけ無い．clock の替わり目で落ちた block の carry は両方の map に付く（SC-30c） | `stream/link.rs:77-82, 103-108`，`continuity.rs:211-214`，02:279 |
| E11 | Kernel は「frozen at v4.0, strict semver」．凍結後の `*.v1.json` の形は変えない（OV-12）．受け入れた Run を変えるのは major（OV-12a） | `design/vision/01-purpose-and-core-boundary.md:157`，`plan/phase1/00-overview.md:153-154`，`plan/maintenance/35-freeze-checks.md:67` |
| E13 | 33 §6 判断3（Run の中の rate の変更は許す）は owner が取り消した（Q-D，2026-12-20）．取り消しの文は着地で 33 に足す（§4.7） | `plan/maintenance/33-radio-generality.md:166-175` |
| E14 | device-paced の pass は始めに一度だけ `until` を取り（`let t = shared.now()`），その `t` で Executor と Sink を順に step する．参照の component は link の入力を `until` によらずすべて読む．よって pass の途中で publish された block はその pass で読まれうる．Simulation の round は一つの `until` で Provider，Executor，Sink の順に step し，round の中で時刻は進まない | `coordinator/paced.rs:108-109, 123`，`stream_clock.rs:385-392`，MA-30（05:269-283），KC-46（06:457） |
| E15 | stream の channel の組と rate は Run の間変わらない | 07:293（RM-25） |

## 3. 本当の必要

owner（33 §6 判断2）：「…単にちゃんと動けばよい，くらいでいい」．H で X3xx と同じ Python が動き，欠落に印が付き，記録が偽らないこと．H の故障の正確な時刻と数，他の装置との sample 単位の同期，長い受信の時刻の精度は要らない（Q-B：「HackRF はもともと時間指定できない端末だから多少は仕方ない」）．B は rate を Session ごとに決め，時刻は X3xx と同じ約束で，例外は報告されない送信 underflow だけ（Q3．Q-D：「bladeRF はこのソフトだと動けばいい，くらい」）．

## 4. 模型 P+

### 4.1 区間と SampleClock

- H の受信の区間ごとに SampleClock を一つ declare・register する（TM-13a）．区間は RX を始めてから，最初の欠落（§4.5）か抱える量の上限（§4.4）で止まるまで．root は primary root．
- origin は Provider の推定で，Kernel の文（TM-13b）は丸めを求めない．RM-25（Vocabulary）が origin を root の lattice に置くので，H1 は rate を分子の小さいもの（20，10，8，2 MS/s．1 GHz の root で lattice は 50〜500 ns）に限り，推定を lattice に丸め，丸めの分を `uncertainty_ticks` に入れる（分子の大きい rate では丸めが幅を壊す：E5，Neon M2）．推定の origin を丸めない案（RM-25 の H の節）は退けた：RM-25 の「T0 はどの stream の sample の瞬間」を凍結後に H だけ外すのは足す変更でない（re-check Opus m3）．
- 区間は最後に publish した sample の次で終える（`ClockRegistry::end`）．届かなかった残り（H7）と，§4.4 で抱えたまま publish しなかった分は欠落に入る．
- 次の origin は前の `ended_at` より前にしない（Vocabulary）．§4.4 の下では `ended_at ≤ now` なので推定は自然にその後になり，誤差で前に出たときだけ寄せて，寄せた分を幅に足す．`ended_at == origin` もありうる（Astra M4）．

### 4.2 primary root と T0

- H だけの Run：H の Authority が host の時計で進む 1 GHz の root を primary にし `Pacing::Device` を名乗る（`WallAuthority` の形：`ezsdr-kernel/tests/support/paced.rs:149-190`）．relation は TM-18 どおり．epoch は `Arbitrary { set_by }` で，`set_by` は H の binding を名指す（§6）．
- T0 は KC-15 のまま（H の clock も L に入る：`pipeline.rs:757-768`）．最初の origin は推定で T0 ではなく，`uncertainty_ticks` はその推定の誤差だけを持つ（Neon m1）．schedule の `offset_ticks` は宣言の ratio で T0 から数える（SB-16）ので，区間 0 の index とは `(origin − T0)/ratio` ずれる（KL-新1．Fable m3）．最初の origin を T0 に置く案は H1 で比べる（§11）．
- B だけの Run：B1 は Session の rate で進む B のカウンタを root にする見立て（送受信で rate が違うときの形は B1．UR-6 の形で他人の root を断る）．rate は Run の中で変わらない（E15，Q-D）ので，B の clock は装置の数えで正確で，`estimate` は付かない．混ぜた Run は v4.0 で断る（§6）．

### 4.3 `estimate`：書くなら保証（owner Q-C）

- record の optional な欄 `estimate { uncertainty_ticks?, drift_uncertainty_ppb? }`（§7.2）．**欄があること＝この clock の瞬間は装置の数えでなく推定．** X3xx・Mock・B の record には無い．欄が無い＝装置の数えで，真の時刻とは限らない（装置の水晶の誤差は別．plan 36 S4 の `reference_ppm` の Mock も欄なし：`plan/maintenance/36-sim-impairments.md:6, 93-94`）．KL の文で「欄なし＝真の時刻」と書かない（re-check Opus の注）．
- 開始の sample は，受信の clock の最初の sample と，送信の clock の各 burst の最初の sample．`uncertainty_ticks` は開始の sample の真の瞬間と clock の上の瞬間の差の上限（root の tick）．`drift_uncertainty_ppb` は，`d` を **clock の上の距離**（後の sample の clock の上の瞬間 − 開始の sample の clock の上の瞬間，root の tick）として，後の sample の真の瞬間からの差が開始の sample の差より `⌈d·ppb/10^9⌉` までしか大きくないことを言う．`uncertainty_ticks` もあれば合計の上限は `uncertainty_ticks + ⌈d·ppb/10^9⌉`（実際の経過ではなく reader が record だけで計算できる側．Astra Major 2，2026-12-20）．**Provider はその clock のすべての開始で成り立つ上限だけを書き，書かない＝分からない．** `{}` は「推定だが上限は分からない」．
- H の受信：開始を host の時刻で因果に挟める．RX の命令の前の時刻 `t0` と最初の転送の callback の時刻 `t1` から，最初の sample は `[t0, t1 − (N−1)/rate_max]` の中（N は最初の転送の sample 数，`rate_max` は公称に誤差の上限を足した rate）．中点を origin，半幅を上限にすれば host が止まっても幅が広がるだけ．条件は最初の転送に前の受信の古い sample が混ざらないこと（H4 に依る）．どちらも INFERRED（H1 の bench）．
- H の送信：host が止まるので burst の開始は前もって保証できない（Astra B1）．最初の H の Module は `uncertainty_ticks` を書かない．burst ごとの挟みは Manifest の H の節（RS-39）に書ける．
- 最初の H が書くもの（owner Q-C）：受信は `{ uncertainty_ticks }`，送信は `{}`．drift は，水晶と host の時計の上限を保証できる構成（CLKIN と PTP など）まで書かない．
- port clock（TM-13f）は入力の `estimate` を写す（送信の tap と component の出力が正確と読めないため）．
- 登録：TM-13d が `estimate` を求める clock（推定で置いた受信の clock，H の送信の clock，port clock）はどれも `register_estimated_sample_clock` で登録する（TM-13a の一文．K-2．re-check M1）．`register_sample_clock` の clock の record に欄は無い．
- 型は符号なし整数，単位は record の `root` の tick と 10^9 分の 1（block の `lost` と同じ形）．負も別の domain も表せないので decode で確かめるものがない（Neon B1）．

### 4.4 区間の中の drift（owner Q-B）

- **数（典型で，上限ではない）．** 区間の中の時刻と host の時計の rate の差は，H の水晶の誤差（典型 10〜20 ppm：H11）と host の時計の誤差の和．途切れない受信で 1 時間に典型 0.04〜0.07 s ずれる（10 ppm×3 600 s＝36 ms，20 ppm で 72 ms）．部品の許容差と温度，host の時計の誤差（`WallAuthority` は `std::time::Instant`：`ezsdr-kernel/tests/support/paced.rs:163`．NTP に合わせない host の水晶は数十 ppm もありうる）で大きくなる．host 次第の値は H1 の bench で測る（INFERRED）．再開ごとに origin を推し直すので，ずれは区間ごとに host へ戻る．
- **速い水晶では block の時刻が `now` より先になる．** 推定で置いた受信の clock の block は，Authority の `now` がその終わり（root の上．端数の出る終わりは切り上げ）以後になってから publish する（TM-13b の一節）．Provider は `PrepareContext.time`（`module_api.rs:1183`）で `now` を読める．遅い水晶では何もしない．
  - **約束の形（re-check Opus M2，Neon minor）．** pass は始めに一度だけ `now` を取って `until` にする（E14）ので，一節が約束するのは「publish の後に始まる pass と round の `until` 以前」まで（§7.1 の文もそう書く）．pass の途中で publish された block は，その pass の中で読まれれば `until` を越えうる．越える量は，その pass が `now` を取ってから publish までの root の時間で，一 pass 分より小さい．次の pass からは `until` 以前なので，**行き過ぎは一 pass までで溜まり続けない．component は MA-20 どおり先の時刻の入力を link に残す**（device-paced では取れる分だけ消費する：E1）．Simulation の round では Provider が先に step し round の中で時刻が進まないので，同じ round の component にも越えない．この形は時刻つきの装置の block でも起きうる（X3xx の block の終わりが読んだ pass の `until` を越えるかは INFERRED）ので，H が増やすものではない．owner の Q-B の記録（末尾の表）の「component は入力が `until` 以前と頼れる」は，この形のことである（§13）．
  - **価値（Fable）．** MA-20（05:215）は Executor の義務で，device-paced の component は取れる分だけ消費し残りを link に残せる（E1）．だから一節が無くても Provider は自ら待て，H は動く．一節が無いと，速い水晶の block は drift の分（1 時間に典型 36〜72 ms）`now` より先へずれ続け，MA-20 を守る component はその分の入力を link に抱え続けるか，drop-class の link で落とす．一節があれば先へ出る量は一 pass までで，ずれは Provider の中に溜まり（上限で再開），component の側には溜まらない．凍結後には保証として足せないので Kernel に置く（owner Q-B）．
- **抱える量に上限，超えたら印つきで再開（owner Q-B）．** 速い水晶で抱える量は 20 ppm×20 MS/s で 1 時間に約 1.44 M sample（8 bit IQ で約 2.9 MB，1 日で約 69 MB）で，Run の長さに上限がない．H1 は上限を置き，超えたら区間を最後に publish した sample の次で終え，抱えた分を捨て，RX を始め直して次の clock を推定で登録する（§4.5 と同じ道と印）．上限の値は H1 で owner．
- **遅い水晶．** 待ちも抱えもない．block の時刻は真の瞬間より早く付き，ずれは再開まで育つ．`at` つき capture は drift の分だけ遅く揃う．これを抑える定期の再開（B-2）は調整の手に残す（owner Q-B）．
- **寄せの片道を作らない（Neon M2）．** 再開のとき未 publish の分は捨てて欠落に入れる．区間は最後に publish した sample の次で終わるので `ended_at ≤ now`，次の origin の推定は `now` 以後で，ずれを次の区間へ持ち越さない．
- **Stop，有限の受信，backpressure（Fable）．** Stop は cut より後の sample を捨て，cut より前は `now` が届いてから publish する（H1）．抱えた block は時刻が `now` より先なので，捨てても「Stop の瞬間まで」は clock の上で守られる．有限の受信は N sample が揃うのが drift の分遅れるだけ．backpressure は変わらない（抱えるのは Provider の中で，link の policy は今のまま）．
- **比べ方は変えない．** capture の `at`，schedule，`SetTimer`，mark は root の上の算術．publish の規則の下では capture の `at` が過ぎた block に当たらない（Fable M1 の 2）．受信の時刻から送信の `at` を作る反応は，H では半二重と混ぜた Run の拒否のため一つの Run でほぼ起きない（Fable M1 の 3）．

### 4.5 受信の欠落と再開（owner Q1，Q-A，Q-B）

- 開くときに `hackrf_set_rx_overrun_limit(1)`．最初の shortfall で M0 は IDLE に戻り（H5），届いた sample はすべて連続．停止は `m0_state` の読み（IDLE かつ `error ≠ 0`）か callback の途絶で知る．
- Provider は区間の clock を終え，RX を始め直し，次の clock を `estimate` つきで登録する．**次の clock の最初の block** に `GAP_BEFORE | RESTARTED`，origin から始まるので `lost` なし（再開の間に失った分は origin の前で，どの clock の数にもならない．SC-13 の一節）．その block を `Block` link の `Full` で捨てた（RM-38．RM-25 は断られた block も publish に数える：07:291）ときは，link が受けた最初の block が同じ印を持ち，origin の先から始まるので `lost` はその index（origin からの跳び＝捨てた数．SC-18・RM-38 の「跳び全体」）．drop-class の link が落としたときは今どおり carry が言う（SC-20b）．新しい clock の最初の block の `lost` は origin から数える：SC-13 の最初の block（「its first sample's index」），RM-25 の遅れた開始，SC-13a の port clock と同じ数え方なので，下流の gate・decimator の port clock も同じ数え方で言う（origin なら数なし，origin の先なら出力の grid の跳び．re-check Neon Major 2，Opus m1．v3・v4 の「跳びによらず `lost` なし」は SC-13a と RM-38 に食い違ったので改めた）．抱える量の上限での再開（§4.4）も同じ道と同じ印：捨てた抱えた分は古い clock の終わりの後で，再開の間の分と同じく origin の前なので `lost` に入らない（数は `stats`．H1）．利用者の Stop と `start_rx` の後の clock には印を付けない．
- Kernel の受け方（VERIFIED）：continuity は origin からなら幅 0 の gap，discard の後なら origin からその block までの gap（どちらも `RESTARTED` で `OverflowRestart`：`stream/continuity.rs:140-152`），capture は二つの map，Python は `CaptureGap`．drop-class の link で次の clock の最初の block が落ちても `lost` は無いまま（E8）．
- 順（H1 の RM の H の節．Astra M4）：(1) Stop・abort・Run の終わりは再開に勝つ．(2) 有限の受信は残りの数を引き継ぐ．(3) 一つも publish しないまま止まった clock は origin で終え，印は次の clock の最初の block が持つ（いつ割り当てるかは Vocabulary：TM-13a）．(4) 嵐：W 秒に K 回を超えたら Run を止める（W・K は owner．上限での再開を数えるかも H1）．(5) RM-38 の H の節：再開は装置の報告として，その `RESTARTED` を新しい clock で link が受けた最初の block に乗せる（discard は印を足さない：RM-38．Opus m1）．
- event：数えられない欠落は凍結後に新しい kind で（`radio.RX_OVERFLOW` に cause を足すと v4.0 の読み手が断る：`ezsdr-radio/src/lib.rs:677-685`）．時刻は古い clock の `ended_at`（最初に失った sample の瞬間）．capture がちょうどそこで終われば印は付かない（KL-8 と同じ）．`stats` に止まった回数，上限での再開の回数，再開の成否（Astra m2，Fable m4）．

### 4.6 送信

- H：TX の clock は今どおり `arm` で一つ（TM-13e）．primary root の上なので KC-24 手順 7 と SC-23a がそのまま通る．burst ごとに host の時計で始め，`estimate` は `{}`（`arm` で `register_estimated_sample_clock` に `{}` を渡して登録する：K-2），`actual_start` も書かない（SC-28「供給できるとき」）．
- `hackrf_set_tx_underrun_limit(1)`：最初の shortfall で `TX_UNDERFLOW { cause: "starved" }` をその sample の時刻で出し burst を放棄する（SC-25．owner Q3）．位置は 32 bit の `m0_count`（H12）を host が渡した byte の数 `B` で解く：2^32 を法として等しく `[B − 飛行中, B]` に入る値は一つ（INFERRED．Astra M5）．
- 16 384 sample（H8）に満たない burst は 0 で伸ばさず `radio.COMMAND_REJECTED`（SC-25「sample を作らない」．Fable m10）．予定の終わりと underflow の見分けは H1 の bench．
- B：装置の側の underflow は報告されない（B3）．SC-25 の一文で宣言し，自分が切らしたときだけ `starved`．遅れた最初の buffer は late start で RM-14 の側（B1．Fable m9）．

### 4.7 B の rate：Run の中では変えない（owner Q-D）

- **B の rate は Session ごと（Ceiling）．** Session か Spec の Run を開くときに決め，Run の中では変わらない．これは今の radio の規則そのもの（E15，RM-21 07:271）で，X3xx と同じ．Python の setter と `start(sample_rate=)` は `Error`，`Session.set` の rate は Kernel が `Rejected`，Spec の予定は validate で断る（E4）．変えるなら別の Session（KL-新5）．selector で一つの rate に固定する（33 判断3 の暫定）かは B1 で決める（Module だけ）．
- **凍結前に要るもの：TM-13e の最後の文の `;` 以後を RM-21 へ移すだけ（§7.0 の K-5，K-10）．** 意味は同じで，X3xx と Mock の振る舞い・record・test は変わらない．後で Run の中の変更が欲しくなっても Kernel の文は塞がない：TM-13e は「Vocabulary が置く origin」と言うだけになり，TM-13b・TM-13d の推定は原因で書いてあり装置を名指さない（§7.1）．そのとき要るのは Vocabulary（RM-21 の移した文，rate の key の class）と Module と coordinator の確かめで，coordinator の code は読んだ限り要らない（送信の admission は毎回最新の clock を引く：E2．Fable の pre-owner check v3 §3．実行の確かめは無い：INFERRED）．
- **作らないもの．** v3 の B2（rate の key の class と X3xx への波及，送信の clock の交換と admission の順，論理の root と relation，submit との競り合い，Python）と T16．v3 の TM-13e の新しい文と，TM-13b・TM-13d の B の節（変更で root の数えを失った clock）も入れない．v3 §4.7 の表は記録として `design.v3-decided.md` に残る．
- **33 §6 判断3 の取り消し（着地で足す文の案）．** 判断3 の見出しの直後に：

  > **取り消し（owner 2026-12-20）：Run の中の rate の変更は作らない（Ceiling）．** B の rate は Session ごと（X3xx と同じ．変えるなら別の Session．KL-新5：番号は着地で）．凍結前の Kernel の変更は TM-13e の最後の文の `;` 以後（radio の事実）を spec 07 の RM-21 へ移すだけで，意味は変わらず X3xx と Mock も変わらない．後で Run の中の変更が要っても Kernel の文は塞がない．owner：「bladeRF はこのソフトだと動けばいい，くらい」．理由と退けた案は設計メモ（`<着地の path>`）の §4.7 と Q-D．下の決定（2026-10-25）は記録として残す．

  あわせて 33 の Status の行（`:3`）と G12 の行（`:94`）に「判断3 は取り消し（2026-12-20）」を足し，`handoff.md:43` の「判断 3 … の設計メモが凍結前に必要」を「設計メモ済み，次は段 K」にし，`handoff.md:34` の順の行の「HackRF 時刻なし模型・bladeRF Run 中 rate 変更の設計メモ」を「HackRF 時刻なし模型の設計メモ（済み．bladeRF の Run 中の rate 変更は取り消し）」にする（re-check Neon minor）．

### 4.8 時刻の分からない故障

H の受信の欠落は数が分からず，位置は区間の終わり（root の上は `estimate` の幅で）．H の送信の underflow は sample の位置まで分かる．B の受信の欠落は UHD と同じに正確．B の送信の underflow は Provider が切らしたときだけ `starved` で，装置の側は観測できない（B3，B6．KL-新4a）．気づいた時刻を起きた時刻の代わりに書く場面はない．観測できない故障は「観測できない」と宣言し，event の無いことを無かった証拠にしない．

### 4.9 利用者に見えるもの

- Python は X3xx と同じ行数で，違うのは `connect` に渡す profile だけ（owner Q0）．時刻は host の時計で狙う近似で，幅は Manifest の `clocks.sample_clocks[].estimate`（`{}` もありうるので `is not None` で調べる）．
- 今の code のままの見え方（Astra m1）：再開（上限での再開を含む）をまたぐ capture は `CaptureGap`（続くと先に `CaptureTimeout`）．`next_at` は最新の clock が生きていて `start` がその origin 以後なら再開の後も成功し，その clock の上で正しい（docstring どおり：`session.py:683-694`）．そうでなければ `Error` で，H1 で文に「or it restarted after a loss」を足す（Fable m2）．`next_pps` は H の root を断る．`aligned`・`next_at` は物理の位相を揃えない．`radio.RX_OVERFLOW` を数える script は H では 0 のまま．半二重なので `aligned` で送受信を同時に始める script は動かない（Neon m2）．SigMF は絶対時刻を持たない（`sigmf.rs:47, 97-106`）．速い水晶では配送が drift の分遅れる．
- pipelined の `request()`：二つ目が次の origin の後に admit され一つ目がまだ Sink の中にあると，seam は古い clock のもので使えず，二つ目の先頭の gap は開始より前として消える（`ezsdr-sink-capture/src/lib.rs:353-355, 750-762`）．間の欠落が見えない（Neon M6 (b)）．H1 で capture Sink を直す（spec 10 は Module の spec）．
- B：rate の setter の `Error` の文は X3xx の理由（「held-open streamer が bench で確かめられるまで」：`session.py:484`）を言い，B には当たらない．B1 で B にも当たる文に直す（EA-16 の文．owner に見せる）．
- 断る文は問題の binding を名指す（Astra m1）．例：`EA-7: <binding> is a HackRF, which keeps no device time, so it cannot share a Run with <other binding>; open each in a Session of its own`．古い firmware の文は v2 §4.8 のまま．
- UX の三つの問い：(1) 文だけで次が分かるか：何が・なぜ・次に何を，を binding つきで言う（B の rate の文は B1 で直す）．(2) Python は何行か：X3xx と同じ．(3) KL は本当の限界か：§8 の六つは実験の設計で避ける本当の限界．

## 5. coordinator の code を変えないことの確かめ

### 5.1 行ごと（読んだ限り VERIFIED．実行は §5.2）

H の clock はすべて primary root の上にあり，下の code は primary root へ写すか同じ root かを見るか registry を毎回読むだけなので通る．v2 の 8 行は Fable と Astra が読み直して同じ結論．v3 で足した KC-42 と SC-30c は残し，B2 のための KC-17 と KC-21a の行は Q-D で消した．

| 規則 | code | P+ で通る理由 | test |
|---|---|---|---|
| KC-15 | `coordinator/pipeline.rs:741-780`（`:757-768`） | H の clock も L に入る．断る道は overflow だけ | T1 |
| KC-16（SB-16） | `pipeline.rs:782-829`（`:810-813`） | 宣言の ratio で primary root へ．外の clock だけ `Failed { arm }` | T2 |
| KC-24 手順 7（SC-23，SC-23a，SC-23b） | `coordinator/admission.rs:139-152`，`stream/burst.rs:32-44`，`state.rs:505-507` | 同じ root なので `Exact` か次の sample へ進めた `Inexact` | T3 |
| RS-19（KC-28） | `pipeline.rs:1253-1279` | clock の無い窓では origin の項を飛ばすだけ | T4，T14 |
| RS-30，KC-42，TM-18 | `coordinator/ending.rs:483-506`，`:191-204` | 算術で付く．H の event は `ended_at` で打つので capture と同じ数え方．host の `now` で打つ mark は端で幅の分ずれうる（KL-新1）．幅で広げる code（Neon M1）は要らない | T5 |
| KC-29 | `stepping.rs:546-549, 627-636, 444-453, 506-510` | 終わった clock の先も算術で写る（`time/domain.rs:516-529` は `ended_at` を見ない） | T6 |
| HD-10，HD-14 | `ezsdr-sink-capture/src/lib.rs:353-357, 692-702, 730-744` | 写せる．再開をまたぐと map が二つ．別の clock の seam は H1 | T7，T15 |
| NX-11，NX-12 | `ezsdr-exec-native/src/instant.rs:13-32`，`lib.rs:443-458` | 同じ root．終わった clock の timer も鳴る | T8 |
| SC-30c | `stream/continuity.rs:196-201, 211-214` | 替わり目で落ちた block の carry は両方の map に，`lost` なし | T7 |

ほかの coordinator の file に stream の clock の root を見る所はない（v2 の grep）．`running_clock` は毎回すべての record を写す（`state.rs:505-507`）ので，再開の多い H では admission が重くなる（INFERRED．嵐の上限が抑え，凍結後の code だけの直しで足りる）．

### 5.2 偽の untimed Provider の test

偽の Provider `UntimedFake`（test 専用．Kernel の `tests/support/` と `ezsdr-acceptance`）：Authority は `WallAuthority`，RX と TX の clock は ratio 50（20 MS/s），`estimate` の無い時刻つきの偽の stream を ratio 1000/3 で一つ（L＝1000）．script で開始の遅れ δ，最初の欠落での停止，drift ±ε，抱える量の上限，再開の時間，`Full` で捨てる block を与え，速いときは `now` を待って publish し，再開で未 publish の分を捨てる．T13 の一つは推定の受信 clock を ratio 1000/3 で置く（block の終わりが root の端数になる）．

| # | test（案） | 確かめること |
|---|---|---|
| T1 | `kc_15_an_estimated_stream_clock_counts_in_t0_s_lattice` | T0 が lcm(50, 1000) の倍数（推定の clock を L から外す実装を捕まえる）．relation の source が primary root |
| T2 | `kc_16_a_schedule_entry_on_an_estimated_clock_resolves_on_the_primary_root` | `offset_ticks: 1000` が T0＋50 000 で dispatch．origin＝T0＋δ なら区間 0 の index `1000 − δ/50`（`at` と dispatch の瞬間を分けて見る） |
| T3 | `kc_24_a_burst_with_and_without_at_lands_on_an_estimated_transmit_clock` | `at` つき・なしの `send`・`repeat`，端数，origin の前，lead の境 |
| T4 | `rs_19_an_action_without_at_waits_for_the_latest_span_origin` | `at` が max(now＋lead，区間 1 の origin) |
| T5 | `rs_30_a_mark_in_a_later_span_marks_only_the_capture_that_holds_it` | 区間 1 の mark はそれを含む artifact だけ．`ended_at` の event は再開をまたぐ capture に付き，`ended_at` で終わる capture には付かない．drift があっても root の算術どおり |
| T6 | `kc_29_advance_to_an_instant_of_a_span_clock` | 区間 1 と，終わった区間 0 の先への `advance_to` |
| T7 | `hd_10_a_capture_across_an_uncounted_restart_has_two_maps` | 二つ目の map が幅 0 の gap（`OverflowRestart`，`lost` なし）で始まる．drop-class の link で区間 1 の最初の block が落ちても両方の map で `lost` なし |
| T8 | `nx_11_a_component_orders_a_timer_on_a_span_clock` | 区間 1 の `SetTimer` と `UpdateParameter`，終わった区間 0 の timer |
| T9 | `tm_13d_an_estimated_clock_is_recorded_with_its_bounds` | 区間の受信の clock の record は `{ uncertainty_ticks }`，`arm` で登録する送信の clock は `{}`（どちらも `register_estimated_sample_clock`．K-2，re-check M1），`register_sample_clock` の clock には無い．欄の無い JSON は今と同じ（既存 `tm_13d_a_provider_clock_record_serializes_as_before`，`ezsdr-kernel/tests/time_model.rs:746`） |
| T10 | `tm_13d_an_estimate_s_shape_is_closed` | 知らない欄・負・小数は decode で断られ，`{}` と欄なしを区別し，`{}` は `{}` のまま往復する．`"estimate": null` と中の欄の `null` は欄なしとして decoder も schema も受け，書き戻すと欄が消える（re-check Neon minor）．二つの wire と schema（`ov_22_schema_freeze`，`time_model.rs:767` の評価器） |
| T11 | `tm_13f_a_port_clock_copies_its_input_estimate` | gate・decimator が写し，`register_estimated_sample_clock` で登録する．二つ目の入力 clock，二段，`lost` なしの `RESTARTED` を通す（SC-13a） |
| T12 | `sc_13_a_clock_placed_by_estimate_after_a_loss_starts_with_a_restart_gap` | (a) 偽の Provider の block の header を直に（OV-3）：origin から始まる最初の block は `GAP_BEFORE \| RESTARTED`，`lost` なし．`Full` で最初の block を捨てた後に link が受けた最初の block は同じ印と `lost`＝その index．利用者の Stop と `start_rx` の後の clock には印が無い．(b) 下流の gate と decimator（参照 producer．code は変えない）の port clock の最初の block が同じ欠落を言う：origin なら `lost` なし，origin の先なら出力の grid の跳び．origin から閉じた gate では跳び全体（今の `tm_13f_a_drop_carried_at_a_domain_change_is_reported_on_the_new_clock` (d) と同じ形．re-check Neon Major 2） |
| T13 | `tm_13b_an_estimated_block_is_published_only_once_its_end_has_come` | 速い：publish の時の `now` はいつも block の終わり（root の上，端数は切り上げ．ratio 1000/3 の clock で floor と ceil が違う所）以後で，publish の後に始まる pass の `until` も終わり以後（pass の途中の publish は数えない：E14）．抱える量が上限に達すると区間を終え，抱えた分を捨てて印つきで再開．遅い：`at`＝now＋0.05 の capture と `SetTimer` が間に合う．再開で未 publish の分を捨て，次の origin が `ended_at` 以後 |
| T14 | `rs_19_a_restart_window_without_a_running_clock` | 区間 0 の終わりと区間 1 の登録の間の `at` なしの action と capture が断られず，capture は区間 1 から |
| T15 | `hd_10_a_capture_at_between_spans_starts_at_the_new_origin` | `at` が `ended_at` と次の origin の間：次の clock の sample 0 から，gap つき |

締め：`git diff --stat <段の始め> -- crates/ezsdr-kernel/src/coordinator` が空であることを gate の前に確かめる．T1〜T8，T13〜T15 のどれかが coordinator を直さずに通らなければ P+ の前提が崩れたので owner に戻す．mutation の行は五つほど（record への書き込み，二つの wire の写し，`sample_clock_record`，参照 producer の写し）．

## 6. 混ぜた Run（Module と既存の仕組みで断る）

| Run | 断る所 | 根拠 |
|---|---|---|
| H＋UHD（X3xx），H＋B | Authority でない方の `prepare`（primary root の epoch が自分のものでない） | UR-6（`ezsdr-radio-uhd/src/provider/mod.rs:651-659`，18:252）．H と B1 も同じ形 |
| H＋Simulation の Authority | H の `prepare`（class と epoch） | H1 |
| H＋Mock | H の Authority なら KC-2a，Simulation の Authority なら H の `prepare`．Mock は Simulation 以外を MR-7 で断る | E6 |
| H＋H | 別の binding なら `set_by` が binding を名指すので Authority でない方の `prepare`．一つの binding は一台だけ開く | H1 |
| Mock の `untimed` profile＋別の radio | Mock の profile も実機と同じに断る（§59） | H1（Fable m5） |

- 早く断る：server で装置を開く前に（前例 EA-7c，16:54），capability `radio.hardware_time: false` で引く（Mock の profile も同じ）．時刻を持つ radio の Provider の root の確かめは spec 07 の Producer obligation に（Neon M4 (3)．H1）．
- **二台の H を一つの Run に許すか**は Q0 の外．P+ では二台とも推定として正直に記録できる（Fable m6）ので範囲の線．H1 で owner に（推す答え：最初は一台．Module だけで後から緩められる）．
- Kernel の validate では断らない（Kernel が radio の capability を読む規則になり，緩めるのも Kernel の変更になる）．

## 7. 凍結前の Kernel の変更（段 K）

### 7.0 最終の一覧

| # | 所 | 変更 | 決定・理由 | test |
|---|---|---|---|---|
| K-1 | 01 §4 | `ClockEstimate` と `SampleClockRecord.estimate`（optional） | Q0，Q-C | T9，T10 |
| K-2 | TM-13a | 一文：TM-13d が `estimate` を求める clock（推定の受信，H の送信，port clock）は `register_estimated_sample_clock` で登録 | code と揃える，re-check M1 | T9（受信と送信），T11（port） |
| K-3 | TM-13b | 一文：推定の origin，`now` が block の終わり（root の上，端数は切り上げ）以後になってから publish，publish の後に始まる pass と round の `until`．Producer obligation | Q0，Q-B，Neon minor | T13（T1〜T8，T14，T15 は既存の規則の Test 行へ足す．それらの文は変えない） |
| K-4 | TM-13d | 二文：いつ `estimate` を持つか，二つの幅の意味（書くなら保証）．Producer obligation | Q-C | T9，T10 |
| K-5 | TM-13e | 最後の文の `;` 以後を削る（K-10 へ移す） | Q-D | 変わらない |
| K-6 | TM-13f | 一節：port clock の record は入力の `estimate` を写す（登録は K-2） | Neon M3，Fable m1 | T11 |
| K-7 | SC-12 | 一節：Provider の再開と欠落の後の clock の替わりは gap でない（欠落は SC-13 が言う） | Fable M3，Opus m2 | 今の test と T7 |
| K-8 | SC-13 | 最後の文：欠落の後に origin から始まる新しい clock の最初の block は `lost` なし（port clock：SC-13a，推定で置いた clock の再開：`RESTARTED` つき）．その block を `Block` link の `Full` で捨てたとき（RM-38）は，link が受けた最初の block が同じ印と `lost`＝その index を持つ | Q-A，Q-B，Neon Major 2，Opus m1 | T12 |
| K-9 | SC-25 | 一文：報告されない underflow の宣言，自分の underflow は報告．Producer obligation | Q3 | B1 |
| K-10 | RM-21（spec 07．Vocabulary） | K-5 の文を受ける（意味は同じ） | Q-D | none named（TM-13e から移る） |
| code | `time/domain.rs` ほか（serde の属性と，schema の文になる doc comment を含む） | §7.3 | Neon minor，Opus m4 | T9〜T11 |
| schema | `.v1.json` 3 本の再生成（版は上げない，`SCHEMA_CHANGELOG.md` は書かない） | §7.3 | OV-12 | T10（`ov_22_schema_freeze`） |
| test | 偽の untimed Provider と T1〜T15 | §5.2 | — | — |

凍結前に要らないもの（凍結後に Vocabulary と Module で足す）：RM-25・RM-38 ほかの H の節，H の event の kind，嵐と抱える量の上限の値，混ぜた Run の断り，lattice への丸め，capability `radio.tx.underflow_reported`，`next_at` の文，capture Sink の seam，B の rate の `Error` の文．SC-13a の一節（Neon Major 2 の案）も要らない：K-8 を SC-13a の数え方に揃えたので，参照 producer（`GapAccumulator`）もそのまま揃う（§4.5，§11）．

### 7.1 文（英語の案．DA-1 の形．理由は各 spec の `## Changes` の行へ）

- **K-1 01 §4 Types**：
  ```text
  SampleClockRecord   { …the fields of today…, nominal_rate: Rational,
                        estimate: optional ClockEstimate }                      TM-13d
  ClockEstimate       { uncertainty_ticks: optional unsigned 64-bit,            root ticks: the bound at each start's sample
                        drift_uncertainty_ppb: optional unsigned 64-bit }       its growth, per 10^9 of `d`, the distance on the clock from that sample
  ```
- **K-2 TM-13a**（一文．re-check M1）：「it registers the domain with `register_sample_clock` when TM-13b or TM-13e fixes the origin.」の後に *A clock whose record TM-13d requires to carry `estimate`, a stream's or a port's (TM-13f), is registered with `register_estimated_sample_clock` instead, which records the estimate with the origin.* *Test:* 今の行に T9（推定で置いた受信の clock と，`arm` で登録する H の送信の clock）と T11（port clock）を足す．
- **K-3 TM-13b**（二つ目の文の後に一文．Q0，Q-B）：*Where its Vocabulary lets it (radio: RM-25), a Provider that cannot know the root tick of a receive clock's first sample — as when its device cannot be told when to start — places the origin at its estimate of that tick instead and registers the clock with `estimate` (TM-13d); it publishes a block on such a clock only once the Authority's `now` is at or after the block's end on the root, an inexact end rounded up, so that the block ends at or before the `until` of every pass or round that begins after its publish (spec 05 MA-20, MA-30). Conversions on the root stay exact arithmetic (TM-4); only `estimate` says how far the clock's instants may lie from the device's.* *Producer obligation* for this sentence: a Provider that places a receive clock by estimate; no v4.0 Provider does. *Test:* 今の行に T13（偽の untimed Provider．device-paced）を足し，*none named for a Simulation round* と書く（推定で置く Simulation の Provider は H1 の Mock の `untimed` profile が最初）．
- **K-4 TM-13d**（二文と Producer obligation．Q-C）：*A record carries `estimate` exactly when its clock's instants are an estimate rather than its device's own count, as are those of a receive clock placed by estimate (TM-13b), of a transmit clock whose Provider starts each burst by its own reading of the root, and of a port clock whose input clock carries one (TM-13f). `uncertainty_ticks`, when present, bounds in root ticks how far the true instant of a start's sample lies from its instant on the clock — a start's sample being a receive clock's first sample or a burst's first sample on a transmit clock —, and `drift_uncertainty_ppb`, when present, bounds how much that distance grows for a later sample of the clock or burst: with `d` the distance on the clock, the later sample's instant on the clock minus the start's sample's instant on the clock, in root ticks, the later sample's distance from its true instant exceeds the start's sample's by at most `⌈d·ppb/10^9⌉` (with `uncertainty_ticks` also present, the total bound is `uncertainty_ticks + ⌈d·ppb/10^9⌉`); a Provider writes a bound only when it holds at every start on the clock, and an absent bound is unknown.* *Producer obligation:* a Provider that places a clock by estimate. *Test:* T9，T10．
- **K-5 TM-13e**（移すだけ．Q-D）：01:164 の最後の文から *; no radio cold key ends or restarts a transmit stream's clock (RM-21, RM-27), and RM-25 places no origin for a re-created radio transmit clock* を削り，文を *…the new origin its Vocabulary places.* で終える．Test 行は今のまま．
- **K-6 TM-13f**（一節．Neon M3，Fable m1）：「its ratio is the input's times the component's decimation」の後に *, and its record copies that input clock's `estimate` (TM-13d, registered as TM-13a says)*．Producer obligation は今の行（参照 producer）のまま．*Test:* T11 を足す．
- **K-7 SC-12**（一節の差し替え．Fable M3．今の SC-13a と RM-25 の読み方を書くだけ）：「A block whose domain differs from its predecessor's is a rate change (spec 01, TM-13c) or a SampleClock replaced at the same rate (TM-13f), not a gap.」を → *A block whose domain differs from its predecessor's is a rate change (spec 01, TM-13c) or a SampleClock replaced at the same rate — by a component (TM-13f), or by its Provider at a restart (RM-25) or after a loss (SC-13) —, and the change itself is not a gap; a loss before the new clock is told by its first block (SC-13, SC-13a).*（v5：欠落の後の引用を TM-13b から SC-13 に．Opus m2）
- **K-8 SC-13**（最後の文の差し替え．Q-A，Q-B．v5 で Neon Major 2 と Opus m1 を入れた）：「Every v4.0 producer is timestamped and therefore always knows `lost`, except where SC-13a lets the first block of a new SampleClock leave it absent.」を → *A producer always knows `lost` except on the first block of a new SampleClock that follows a loss and starts at the clock's origin, which carries `GAP_BEFORE` with `lost` absent: a port clock's (SC-13a), and that of a clock a Provider placed by estimate (spec 01, TM-13b) to resume a stream after a loss, which carries `RESTARTED` as well. Where the Provider discards that block because its `Block` link is full (RM-38), the first block the link accepts carries those flags and its first sample's index as `lost` (SC-18), as on any first block.* *Test:* T12 を足す（偽の Provider の header と，下流の gate・decimator の port clock が同じ欠落を言うこと）．
- **K-9 SC-25**（一文．owner Q3．v2 から同じ）：*A Provider whose device does not report an underflow states in its spec which underflows go unreported and records in its Manifest section that they were not observable, so the absence of `TX_UNDERFLOW` is no evidence that none occurred; it still reports an underflow it causes itself, by having nothing to send, at the first sample it could not hand over.* *Producer obligation:* such a Provider; no v4.0 Provider has such a device (the bladeRF Module is the first).
- **K-10 RM-21**（spec 07．最後の段落の「A transmit stream has a SampleClock while it holds a channel; a `Stop` ends its bursts, not its clock.」の後に一文）：*No radio `cold` key ends or restarts a transmit stream's clock (RM-27), and RM-25 places no origin for a re-created radio transmit clock (spec 01, TM-13e).* Test 行に *none named for no `cold` key ending a transmit stream's clock*．

### 7.2 record の欄の名と単位（Manifest の schema は owner：着地で見せる）

| 欄 | 型と単位 | 例（H，20 MS/s，1 GHz の root） |
|---|---|---|
| `estimate` | object．あれば推定．`deny_unknown_fields` | `{}`（H の送信：上限は分からない） |
| `estimate.uncertainty_ticks` | 符号なし整数，record の `root` の tick．無い＝分からない | `2000000`（2 ms．H の受信の始まりの例．値は H1 の bench） |
| `estimate.drift_uncertainty_ppb` | 符号なし整数，10^9 分の 1．無い＝分からない．0 は「伸びない」 | 最初の H は書かない（水晶と host の上限を保証できる構成で初めて書く） |

`estimate` の無い record の JSON は今と同じ（`skip_serializing_if`）．中の二欄も無ければ書かないので `{}` は `{}` のまま往復し，`null` は欄なしと読む（§7.3）．Python は dict を読むだけ．退けた形：v2 の `Duration`（負と別の domain を表せ decode の検証が要る：Neon B1），浮動小数（TM-14 の「浮動小数は drift と drift_uncertainty だけ」01:186，record の `Eq` `domain.rs:138`），平らな二欄（`{}` と欄なしを区別できない）．

着地で owner に見せる表（Q-C．名の似た二つ）：

| | `ClockRelation.drift_uncertainty`（TM-14．01:76，01:180） | `ClockEstimate.drift_uncertainty_ppb`（K-4 の案） |
|---|---|---|
| 何の量 | 二つの root の間の relation（source → target）の drift の誤差 | 一つの SampleClock の瞬間と装置の真の瞬間の差の伸び（同じ root の上） |
| 型と単位 | float64，無次元（target 秒／source 秒 の比の誤差） | 符号なし 64 bit 整数，10^9 分の 1（1 ppm＝1 000） |
| 起点 | relation の `measured_at` | 開始の sample（受信の最初の sample，送信の各 burst の最初の sample） |
| 使い方 | relation の `uncertainty` に「`delta_t` の絶対値×`drift_uncertainty`」を足し，0 から遠い向きに丸める | 後の sample の真の瞬間からの差は開始の sample の差より `⌈d·ppb/10^9⌉` までしか大きくない（切り上げ．`uncertainty_ticks` もあれば合計の上限は `uncertainty_ticks + ⌈d·ppb/10^9⌉`）．`d` は clock の上の距離（後の sample の clock の上の瞬間 − 開始の sample の clock の上の瞬間，root の tick）．水晶が 5% 遅いと真の距離は `d/0.95` なので ppb は 52 631 579 以上 |
| 無いとき・0 | 必須．0 は「drift を正確に知っている」 | optional．無い＝分からない．0 は「伸びない」 |
| 書き手 | Authority（MA-29）と，自分の timekeeper を持つ Provider（TM-18） | 推定で clock を置く Provider．port clock は写す（TM-13f） |
| 約束 | 上限（TM-14） | 書くなら保証：すべての開始で成り立つ上限だけを書く |

### 7.3 code と schema

- `crates/ezsdr-kernel/src/time/domain.rs`：`ClockEstimate`，record の欄（`Option`），二つの wire（`StreamWire`，`PortWire`）に `#[serde(default, skip_serializing_if = "Option::is_none")]` と `From` の二組，`register_estimated_sample_clock(handle, origin, estimate)`（`register_sample_clock` と約 30 の呼び手は変えない），`sample_clock_record(id)`（`record_positions` で引く：`domain.rs:296-300`．Neon M3）．
- `ClockEstimate` は `#[serde(deny_unknown_fields)]`，二つの欄に `#[serde(default, skip_serializing_if = "Option::is_none")]`（re-check Neon minor）．serde は欠けた `Option` を `None` と読むので属性が無くても `{}` は decode できるが，書き出しが `null` になり `{}` と往復しない．`null` は欄なしと読み，schema も `["integer", "null"]` で受ける．schemars 1.2.2 はこの属性の組に `default` を出さない（同じ組の `delivered_per_source_kind`：`schemas/manifest.v1.json:1154-1162`）ので，`schema_accepts` の keyword の表（`ezsdr-kernel/tests/time_model.rs:767-775`）は変えない（出れば評価器が panic で知らせる）．
- schema の文になる doc comment（re-check Opus m4）：origin の「The root tick of sample zero (TM-13b, TM-13e)」に「an estimate when `estimate` is present (TM-13d)」を足す．schema の description になるのは二つの wire の `:196`（stream）と `:217`（port．port clock の origin は TM-13f のものなので引用も直す）で，3 本の schema に入る（`schemas/sample_clock_record.v1.json:59, 168`，`manifest.v1.json:1869, 2785`，`server/reply_frame.v1.json:2127, 3549`）．公の struct の `:150` は rustdoc で，同じ言葉に揃える．stream の `ended_at` の「on a rate change (TM-13c)」（wire の `:198`→ schema の `:160` ほか，公の `:152`）は区間の終わり（cut：RM-25，欠落：SC-13）を言わないので同じ所で直す．`estimate` と `ClockEstimate` の doc は TM-13d の言葉で書く．
- `time/mod.rs:23` の `pub use` に `ClockEstimate`．`tests/kernel_surface_allow.txt` に `time::domain::ClockEstimate = NEW: …` 一行（OV-23b の数が一つ増える）．
- schema の再生成（版は上げない，`SCHEMA_CHANGELOG.md` は書かない）：`schemas/sample_clock_record.v1.json`，`schemas/manifest.v1.json`，`schemas/server/reply_frame.v1.json`．
- record を手で組む test の二か所に `estimate: None`（`ezsdr-radio-uhd/tests/common/measurement.rs:4126`，`tests/fake.rs:14953`）．
- `ezsdr-acceptance/src/stream_clock.rs:226-236`（`follow`）が入力の `estimate` を写し，あれば `register_estimated_sample_clock` で登録する（T11）．`GapAccumulator`（`:120-170`）は変えない（T12 (b)）．
- spec 07 の RM-21 に一文（code なし）．
- 変えないもの：`crates/ezsdr-kernel/src/coordinator/`，`ezsdr-server`，`python/`，MockRadio，UHD の Module，capture Sink．

### 7.4 v3 からの差

| 項 | v3 | v4 | 理由 |
|---|---|---|---|
| TM-13b | 推定の origin（H と，変更で root の数えを失った B の二つの原因）＋`now` を待つ publish | 原因を一つに（最初の sample の root の tick を知れない）．価値の文（publish の後に始まる pass の `until`）と Producer obligation | Q-D，Q-B（Fable），E14 |
| TM-13d | 開始の定義に「装置が sample を数える送信の clock の origin」（B） | 受信の最初の sample と送信の各 burst の最初の sample だけ．列挙は例（"as are"） | Q-D |
| TM-13e | 最後の文を新しい一般の文（受けた時に替え，Action を終える前に登録）に差し替え | `;` 以後を RM-21 へ移すだけ | Q-D |
| SC-13 | 「装置が数えない欠落の後」 | 「推定で置いた clock で欠落の後に再開」．頭の "Every v4.0 producer is timestamped and therefore" を外した | Q-B（上限の再開も同じ印），H と食い違う文 |
| 欄の例 | `drift_uncertainty_ppb: 40000` | 例から外し，TM-14 と並べた表を足した | Q-C（Fable） |
| test | T1〜T16 | T1〜T15（T16 を消し，T12 の名，T13 に上限の再開と pass の競り合い） | Q-D，Q-B |
| risk | risky（TM-13e は lifecycle，T13〜T16） | risky（再開の順と publish の順を偽の Provider で決める．TM-13e の lifecycle の変更は無くなった） | Q-D |

v1・v2 から外したもの（TM-13g，TM-16b の一文，RS-19 の節，MA-41 の文言，SC-13b，cause `uncounted`）は外したまま．

### 7.5 v4 からの差（narrow re-check．処分は `dispositions.md` §10）

| 項 | v4 | v5 | 理由 |
|---|---|---|---|
| K-2 TM-13a | 推定で置いた受信の clock だけ `register_estimated_sample_clock` | TM-13d が `estimate` を求める clock はすべて（受信，`arm` の H の送信，port clock）．Test に T9 の送信と T11 | Opus M1＝Neon Major 1 |
| K-3 TM-13b | `now` が block の終わりに届いて，publish の後に始まる pass の `until` | 終わりは root の上で端数を切り上げ，pass と round（MA-30） | Neon minor |
| K-6 TM-13f | 写す | 写して TM-13a どおり登録 | Neon Major 1 |
| K-7 SC-12 | after a loss (spec 01, TM-13b) | after a loss (SC-13) | Opus m2 |
| K-8 SC-13 | 最初に publish する block，origin からの跳びによらず `lost` なし，discard を含む | origin から始まる最初の block は `lost` なし．`Full` で捨てたとき（RM-38）は link が受けた最初の block が同じ印と `lost`＝index（SC-18）．port clock（SC-13a）と同じ数え方 | Neon Major 2，Opus m1 |
| SC-13a | （Neon の案：数えない欠落の後の port clock は `lost` を書かない一節） | 変えない | K-8 を揃えれば要らない（§11） |
| code | — | `ClockEstimate` の serde の属性，schema の文になる doc comment（origin，stream の `ended_at`） | Neon minor，Opus m4 |
| §4.1 | lattice に丸めるか，推定の origin を丸めない | 丸めて，丸めの分を幅に入れる | Opus m3 |
| §4.4 | 価値「component は入力が `until` より先でないと頼れる」 | 「行き過ぎは一 pass までで溜まり続けない．component は MA-20 どおり先の入力を link に残す」 | Opus M2 |
| test | — | T9 に送信，T10 に `null` と `{}` の往復，T12 に discard と下流の port clock，T13 に端数の終わり | 上の各行 |

段 K の一覧の項目（K-1〜K-10，code，schema 3 本，test）の数は変わらない．

## 8. KL の案（H・B の Module と一緒に land．番号は着地で：今の最大は KL-61〈X310 の DC．`13e8cc9a`〉で，受信 Replay の KL も番号を待つ．最終の文は着地で owner）

KL-新1 と KL-新5 は文案（英語．`KL-6x`・`KL-6y`・`KL-6z` は KL-新1・新2・新5 の仮の番号），ほかは要点．

**KL-新1**（H1 と一緒に）：

```markdown
### KL-6x A HackRF's times are its host clock's estimate
- **Symptom:** on a HackRF every time — a block's, a capture's start, a burst's, a schedule entry's and an `at` — is placed by the host's clock. A receive segment's start is the host clock's estimate of its first sample; within a segment a sample's time is that start plus its count at the nominal rate. The device's crystal is typically 10–20 ppm off, so over an unbroken receive the times move away from the host's clock by typically 0.04–0.07 s an hour, more with the host clock's own error; each restart estimates the start again. When the device runs fast, its blocks are delivered late by that drift (a block is handed over only once the host's clock has reached its end), and when what the Module holds reaches its cap it restarts the receive with a restart mark (KL-6y). The Manifest's `clocks.sample_clocks[].estimate` says that a clock is an estimate and holds the bounds the Module can guarantee: a receive start's `uncertainty_ticks`; a transmit clock's `estimate` is `{}` (bound unknown), and no drift bound is written. A schedule's `offset_ticks` counts from T0, not from the first sample received; `aligned` and `next_at` do not align phase, `next_pps` raises `Error`, and a mark at a capture's edge can fall within the start's bound.
- **When:** every HackRF binding (`radio.hardware_time: false`). USRPs, bladeRF and MockRadio's `x3xx` profile are not affected.
- **Workaround:** feed CLKIN a 10 MHz reference (it is taken when a receive or transmit next starts); keep the host's clock on NTP or PTP; capture in short pieces; for sample-accurate timing, phase or alignment across devices use a USRP. Test `estimate` with `is not None`: `{}` means estimated with no known bound.
- **Evidence:** TM-13b, TM-13d (`design/01-time-model.md`); Great Scott Gadgets, "Receiving WWVB with HackRF Pro" (2025-10-31); the HackRF documentation's External Clock Interface.
- **Status:** Ceiling. The drift figures are typical, not bounds, and INFERRED until the HackRF Module's bench.
```

- **KL-新2 HackRF の受信は欠落ごとに（と抱える量の上限で）再開し，失った数は分からない．** 新しい clock の最初の block に数のない gap，capture は `CaptureGap`（続くと `CaptureTimeout`），報告は H の event の kind と `stats`（`radio.RX_OVERFLOW` は 0 のまま），嵐の上限で Run が終わる．Workaround：rate を下げる，静かな host，短い capture．Ceiling．
- **KL-新3 HackRF は他の radio と一つの Run にできない**（H1 が決めない限り別の HackRF とも）．装置を開く前に両方の binding を名指して断る．別の Session で使い utc への relation で比べる．Module だけで緩められる．
- **KL-新4a bladeRF の装置の中の送信 underflow は観測できない**（SC-25，`libbladeRF.h:2377-2385`）．**KL-新4b 遅れた最初の送信 buffer は印なしに遅れて出る**（RM-14 の側．文は B1 で HDL を読み直してから）．

**KL-新5**（B1 と一緒に）：

```markdown
### KL-6z A bladeRF stream's sample rate is fixed for the Session
- **Symptom:** a bladeRF stream's rate cannot change during a Run: setting `sample_rate`, or passing it to `start()`, raises `Error`, `Session.set` of a rate raises `Rejected`, and a Spec that schedules one is refused at `validate`, as on a USRP.
- **When:** every bladeRF binding; the rate is chosen when the Session or Spec Run opens. The device's time counter runs at the sample rate, so a change during a Run would lose the device's time.
- **Workaround:** use one Session, or one Spec Run, per rate.
- **Evidence:** RM-21, RM-25 (`design/07-radio-model.md`: a stream's channel set and its rate are fixed for the Run); RS-52 (`design/04-run-and-session.md`), SB-16 (`design/03-spec-and-binding.md`); owner decision 2026-12-20 (`<design note>` Q-D).
- **Status:** Ceiling.
```

## 9. 段（凍結前と凍結後）

| 段 | 中身 | 凍結 | risk | 規模（INFERRED） |
|---|---|---|---|---|
| 0 | v4 → narrow re-check（Opus＋Neon．済み）→ この v5 → 着地：設計メモ（`plan/maintenance/` へ），33 §6 判断3 の取り消し（§4.7），`handoff.md:34, 43`．owner へ Q-B の約束の正確な形（orchestrator．§13） | — | — | 文書だけ |
| **K** | §7.0 の K-1〜K-10 と `## Changes` の行，§7.3 の code と schema，§5.2 の偽の Provider と T1〜T15，coordinator が無変更の確かめ．sub-step は二つ：**K1** 型・record・wire・schema（serde の属性と doc comment を含む），TM-13a・13d・13e（移す）・13f，RM-21，T9〜T11．**K2** 偽の untimed Provider，TM-13b，SC-12・13・25，T1〜T8，T12〜T15 | **前** | **risky**：再開の終わり・登録・publish の順と `now` を待つ publish を偽の Provider で決め，coordinator が無変更である証拠は T1〜T15 だけ．test plan と plan review．brief は Kernel の型と schema を変えることを名指す | production の code は百行ほど（`time/domain.rs` が主），spec 3 本で十か所，schema 3 本，test（偽の Provider と 15 本）は千〜千五百行，mutation 五行ほど |
| H1 | H の Module：libhackrf を直接（S2），HackRF One，firmware ≥ v2022.09.1（H6），limit 1，`m0_state`，因果の挟み，`now` を待つ publish，**抱える量の上限と印つきの再開（値は owner）**，**遅い水晶の調整の手（B-2）**，再開での捨て，lattice への丸め（丸めの分を幅に），再開の順，嵐の W・K（owner），event の kind（`ended_at`）と `stats`，送信の wrap，最小の burst，underflow と予定の終わりの見分け，H の Authority（NTP の slew，drift の上限），混ぜた Run の断り，二台の H（owner），root の確かめの Producer obligation，RM-4・14・16・17・25・38・43 の H の節，Mock の `untimed` profile，capture Sink の seam，`next_at` の文，bench（H10，H11．頻度が高すぎれば Q1 を owner に戻す），KL-新1〜新3 | 後 | risky（FFI，装置の境） | 大きい．UHD の Module の段（Phase 7）より小さいが，FFI，Authority，Vocabulary の節，Mock の profile，Sink，bench で数 sub-step |
| B1 | B の Module：HDL の読み直し（B6），SC-25 の宣言と `radio.tx.underflow_reported: false`（Q3），UR-6 の形の root の確かめ，**rate は Session ごと（Q-D．selector で一つに固定するかは B1）**，**rate の `Error` の文（`BENCH_RATE`．owner）**，late start（RM-14），KL-新4a・4b・**新5** | 後 | risky（FFI） | H1 より小さい（推定・再開・publish の待ちが無い） |

（太字は v4 で足したもの．v3 の B2 は Q-D で無くなった．v5 は段の分け方と規模を変えない）

## 10. 既存の約束との照合

| 規則 | 変わること | 利用者が見るもの |
|---|---|---|
| TM-13a，TM-13b，TM-13d，TM-13f，SC-12，SC-13，SC-25，01 §4 | §7.1 のとおり | Manifest の `estimate`，再開の gap（`OverflowRestart`．origin からなら数なし，discard の後なら捨てた数），B の Manifest の節．v4.0 の radio の振る舞いは変わらない |
| TM-13e，RM-21 | radio の事実が TM-13e から RM-21 へ移る（意味は同じ） | なし |
| §65 #32，#15，#33，TM-1〜TM-5 | なし．同じ root の上の `Exact` は算術（TM-13b が明記）．再開は root の上で跳ぶか `ended_at == origin` | — |
| MA-20 | なし．TM-13b の publish の規則で，推定の clock の入力は publish の後に始まる pass と round の `until` 以前．pass の途中の publish はその pass の `until` を一 pass 未満越えうる（今と同じ形：E14）ので，component は MA-20 どおり先の入力を link に残す．行き過ぎは溜まり続けない | 速い水晶で配送がずれの分遅れる |
| SC-13a，SC-18，RM-38 | なし．K-8 の推定の clock の最初の block は SC-13a の port clock と同じに origin から数え，discard の後は SC-18・RM-38 どおり跳び全体を `lost` に持つので，下流の参照 producer（`ezsdr-acceptance/src/stream_clock.rs:144-159`）もそのまま同じ欠落を言う（re-check Neon Major 2）．RM-38 の H の節（再開の印が link の受けた最初の block に乗る）は H1 | 再開の直後に捨てた数は `lost` に見え，再開の間の分は数なし |
| KC-15，KC-16，KC-24，RS-19，RS-30，KC-29，KC-42，HD-10，HD-14，NX-11，NX-12，SC-30c | 文も code も変えない（§5） | H で X3xx と同じ Python が動く（近似） |
| RS-38（Provider 固有の欄で Kernel を変えない．04:281） | `estimate` は推定で置いた clock のどれにも使う欄なので反しない | — |
| RM-21（07:271），RM-25（07:293），RS-52（04:276） | なし．B にもそのまま当たる（Q-D） | B の rate は Session ごと（KL-新5） |
| TM-13c，TM-14，TM-16a，TM-16b，TM-18，SC-28，SC-30，SC-31，MA-41，UR-6，UR-22，KL-7，KL-8，KL-31，KL-35，OV-12，OV-12a | なし | — |

新しい拒否と挙動を EA-16 と照らし直した（AGENTS §9 手順 1）：

| 新しい拒否・挙動 | 段 | Python に見える形 | 照らした規則 | 結果 |
|---|---|---|---|---|
| 混ぜた Run（server，装置を開く前） | H1 | `connect`・`run` が `ServerError`（kind `refused`），server は終わる | EA-5（16:39），EA-10c（16:111），前例 EA-7c（16:54） | 合う．spec 16 の EA-7 の節に規則を一つ（H1） |
| 混ぜた Run（`prepare`） | H1 | Session：`connect` が `RunEnded`（kind `ended`）．Spec の Run：`RunResult.termination` が `Failed`（`prepare`） | EA-10（16:88），EA-14a（16:113） | 合う |
| 古い firmware | H1 | 装置を開いた後に断り，装置を離してから `ServerError(refused)` | EA-10c（「checked after the open, and its refusal releases the device」） | 合う．Provider の `prepare` で断るなら `RunEnded`．server で断る方を推す（UHD の前例．INFERRED：H1） |
| 嵐の上限 | H1 | Run が終わり，次の呼び出しで `RunEnded` | EA-5（`ended`），EA-11（16:102） | 合う |
| 最小に満たない burst | H1 | `Rejected`（`radio.COMMAND_REJECTED` の event つき） | EA-16 の例外の行（16:157），EA-11 の `refused` | 合う |
| 再開・上限の再開をまたぐ capture | 今の code | `CaptureGap`（続くと先に `CaptureTimeout`） | EA-17c（16:194），EA-17f（16:201） | 合う |
| 再開の後の `next_at`，`next_pps` | 今の code | 条件つきの `Error`，`Error` | EA-16 の行（16:139，16:145） | 合う．`next_at` の文に「or it restarted after a loss」（H1） |
| B の rate の変更 | 今の code | setter と `start(sample_rate=)` は `Error`，`Session.set` は `Rejected`，Spec は validate で断る | EA-16（16:134，16:141，16:157），RS-52，RM-21 | 形は合う．`Error` の理由の文が X3xx の bench 待ちを言う（`session.py:484`）→ B1 で直す（owner） |

新しい Python の例外・verb・引数は無く，EA-16 の表に行は足さない．EA-16 の文を直すのは H1（`next_at`）と B1（B の rate の `Error`）．v3 の「予定・時刻つきの rate の変更を B2 で断る」行は Q-D で消えた（今の RS-52 と RM-21 が断る）．

## 11. 案と退けた案

| 案 | 判断 | 理由 |
|---|---|---|
| **P+** | **採った**（owner Q0） | coordinator を変えずに X3xx と同じ Python で動き，record が推定と言う |
| U（区間ごとの root），P0（欄なし），block の flag，欄を受信の clock だけに | 退けた（Q0，v2 §11） | 送信と区間の root が断られるか，送信の tap と component の出力が正確と読める |
| **drift を受け入れて記録，`now` を待つ publish，抱える量の上限と印つきの再開** | **採った**（owner Q-B） | 「多少は仕方ない」．component への保証が残り，抱える量に際限がない所を上限で閉じる |
| B-2 定期の再開を既定に | 調整の手に残す（owner Q-B） | capture に定期の印が入る |
| B-3 MA-20 の読み替え，B-4 区間ごとに rate を測って ratio に，root を sample の数えで前へ押す，一律に最悪の drift だけ待つ | 退けた | Kernel の規則を弱める／推定と lattice のずれが増える／root が host からずれ続ける／区間が長いと足りない（Fable） |
| **二つの幅を optional，書くなら保証** | **採った**（owner Q-C） | H の送信で偽らず，書いた幅は信じてよい．数の欄は凍結後に足せない |
| C-2 必須の上限，C-3 典型の値，C-4 印だけ，`drift_uncertainty_ppb` を落として一欄に | 退けた | H の送信で偽る／誰も頼れない／数の欄を後から足せない／始まりの幅が区間全体の幅と読まれる |
| **B の Run の中の rate の変更はやらない＋TM-13e の節を移すだけ** | **採った**（owner Q-D） | 「動けばいい，くらい」．凍結前の作業が一番少なく，Kernel の文は後の変更を塞がない |
| D-5＋T16＋B2，何も移さない，凍結前に変更まで | 退けた（owner Q-D） | 重すぎる／後で Kernel の変更が要る／B の実機なしに今決める |
| TM-13b・TM-13d を原因で書く（装置を名指さない） | 採った（orchestrator．v4） | v4.0 の働きは同じで，名指すと後の B の変更で Kernel の文が塞ぐ（Q-D の理由と同じ） |
| SC-13 の頭 "Every v4.0 producer is timestamped and therefore" を残す | 退けた（orchestrator．v4） | 推定で置く Provider と同じ文で食い違う．中身（`lost` の例外）は同じ |
| **K-8：再開の最初の block の `lost` は origin から数える（origin なら無し，discard の後なら index）** | **採った**（orchestrator．v5．Q-A の範囲） | SC-13 の最初の block，RM-25 の遅れた開始，SC-18・RM-38 の discard，SC-13a の port clock と同じ数え方で，下流の port clock が同じ欠落を言う．code も SC-13a も変えない．捨てた数は推定でなく装置が渡した sample の数で，Q-A が退けた「推定の `lost`」にあたらない |
| v4 の K-8（跳びによらず `lost` なし）＋SC-13a に一節（数えない欠落の後の入力から始まる port clock は `lost` を書かない．Neon Major 2 の案） | 退けた（v5） | v4 の K-8 自身が RM-38（discard の後は跳び全体）と SC-13a に食い違う．一節は参照 producer の `GapAccumulator` を変え（Q-A の「凍結前，code は変えない」を崩す），header の形で引くと H でない鎖（欠落の後の port clock の origin の block を受ける次の component）も今ある数を失う |
| H の推定の origin を lattice に丸めない（RM-25 の H の節） | 退けた（v5．Opus m3） | RM-25 の「T0 はどの stream の sample の瞬間」を凍結後に H だけ外すのは足す変更でない．丸めの分（50〜500 ns）は幅に入れれば足りる |
| `RX_OVERFLOW` に cause `uncounted`，SC-13b を Kernel に | 退けた | v4.0 の読み手が断る．Vocabulary で足りる |
| `record_marks` を幅で広げる（Neon M1），`try_from` で `estimate` を確かめる（Neon B1），混ぜた Run を Kernel の validate で断る | 退けた | coordinator か Kernel を変える．同じことを root の算術・型・Module で済ませられる |
| H の最初の origin を T0 に | H1 で比べる | index と offset が揃うが，幅に開始の遅れが全部入る |

## 12. 後からできなくなること

- `estimate` の名・単位・意味は凍結で固まる（着地で owner）．形を変えるなら `*.v2.json`（OV-12）．
- TM-13b の publish の規則：無くても H は動く（Provider が自ら待てる）が，凍結後に「推定の clock の入力が `until` を越えるのは一 pass までで溜まり続けない」を足すと component への新しい保証で，Kernel の変更になる．TM-13d・TM-13f が送信と port clock を覆わないと，その record は正確と読め，後から義務を足すのは Kernel の変更．TM-13a が `register_estimated_sample_clock` を送信と port clock に開かないと，その clock は欄なしで登録されるしかない（re-check M1）．
- SC-25 の一文が無いと B の送信は SC-25 に反し（Q3），SC-13 の一節が無いと H は再開の印を立てられない（Q-A）．P+ で凍結すると U へは移れない（Q0 で了承）．
- 何も閉じないもの：TM-13e の radio の事実は RM-21（Vocabulary）へ移るので，後で B の Run の中の変更を作る（owner が Q-D を戻す）ときも Kernel の文は塞がない．TM-13b・TM-13d も原因で書くので同じ．混ぜた Run の拒否，二台の H，event の kind，抱える量の上限，RM の H・B の節，capture Sink，Python の文は Module と Vocabulary のもの．

## 13. owner の決定の反映と，残る問い

| 決定 | 本文の所 |
|---|---|
| Q-B（2026-12-20） | §1，§4.4（v5：約束の形），§4.5，§7.1 K-3（約束の文と Producer obligation），K-8，T13，KL-新1・新2．数は典型と書き，「host を足して 0.15 s」を消した |
| Q-C（2026-12-20） | §4.3，§7.1 K-4，§7.2（40 ppm の例を外し，TM-14 と並べた表） |
| Q-D（2026-12-20） | §4.7（33 の取り消しの文），§7.1 K-5・K-10，§7.4，KL-新5．B2，T16，v3 の TM-13e の文と B の節を消した |

- **owner に残る問い：なし．** v4・v5 で orchestrator が決めたのは文の言い方（TM-13b・TM-13d を原因で書く，TM-13d の開始の定義，SC-13 の頭，K-8 の discard の場合の `lost`）と test の範囲で，決定の中にある（§11）．narrow re-check（Opus・Neon とも FAIL）は決定の向きを開かず，指摘は文と test で閉じた（`dispositions.md` §10）．
- **owner に伝えること（re-check Opus M2．orchestrator が一行で）．** Q-B の記録（末尾の表）の「component は入力が `until` 以前と頼れる」は，正確には「publish の後に始まる pass と round の `until` 以前」：pass は始めに一度だけ `now` を取る（`paced.rs:108-109, 123`）ので，pass の途中で publish された block はその pass の `until` を越えうる．行き過ぎは一 pass までで溜まり続けない．component は MA-20 どおり先の時刻の入力を link に残す．決定の向きと設計は変わらない（§4.4）．
- **Q-A の範囲で v5 が改めたこと．** v3・v4 は Astra M4 に答えて，再開の後 `Full` で最初の block を捨てたときも link が受けた最初の block の `lost` を書かないとしたが，RM-38（discard の後は跳び全体）と SC-13a（port clock の最初の block は origin からの跳び）に食い違い，下流の port clock が同じ欠落を数えた（Neon Major 2）．v5 は origin から始まる最初の block だけ `lost` を書かず，origin の先なら捨てた数を書く（§4.5，K-8）．Q-A の記録の「最初の block に…`lost` なし」は origin から始まる最初の block の話のままで，Q-A が退けた「推定の `lost`」は書かない．
- **記録の表の古い節（re-check Opus m5）．** Q0 の記録（末尾の表）の「bladeRF の rate の変更で新しい区間」は Q-D（2026-12-20）で取り消された：B の Run の中の rate の変更は作らず，B の clock は装置の数えで `estimate` を持たない（§4.2，§4.7）．記録の表は変えない．
- **着地で owner に見せるもの．** record の欄の名と単位（§7.2 の二つの表），KL の文（§8．H1・B1 の着地で），33 §6 判断3 の取り消しの文（§4.7），K-8 の discard の場合（上）．
- **H1・B1 で owner に聞くもの（凍結を縛らない）．** 二台の H を一つの Run に許すか（推し：最初は一台），嵐の W・K，抱える量の上限の値，遅い水晶の側の調整（B-2），`next_at` の文，最初の origin を T0 に置くか，B の rate を selector で一つに固定するか，B の rate の `Error` の文．shortfall が多すぎれば Q1 を戻す（H10）．

## 付録 調べ方

- Ez-SDR（`13e8cc9a`，読むだけ）：本文の行で引いた spec と code，Vision §5 と §65，`KNOWN_LIMITATIONS.md`（KL-7，KL-8，KL-31，KL-35，KL-61），`plan/phase1/00-overview.md:153-154`，`plan/maintenance/33-radio-generality.md:3, 94, 136-175`，`33-facts-hackrf.md:44-66`，`33-facts-bladerf.md:21-36`，`35-freeze-checks.md:67`，`handoff.md:43`．v4 で新しく読んだ所：`coordinator/paced.rs:80-140`，`design/16-easy-api.md` の EA-5・EA-10・EA-10c・EA-11・EA-14a・EA-16・EA-17c・EA-17f，`python/ezsdr/session.py:484-506, 650-656`，07:271-293，`git diff aa923cc9 13e8cc9a --stat`．v5 で読んだ所：01:150-176（TM-13a〜13f），02:206-279（SC-10〜SC-30c），07:291（RM-25 の登録の段），07:405（RM-38），05:213-217（MA-20），05:269-283（MA-30），06:278（KC-21），06:457-459（KC-46），`ezsdr-acceptance/src/stream_clock.rs:100-330`（`decide`，`GapAccumulator`，`follow`，`emit`），`ezsdr-acceptance/tests/stream_clock.rs:400-487, 820-870`（SC-13a の test と `tm_13f_a_drop_carried_at_a_domain_change_is_reported_on_the_new_clock` (d)），`ezsdr-kernel/src/time/domain.rs:130-250, 286-302, 466-500`，`ezsdr-kernel/tests/time_model.rs:735-890`，`schemas/sample_clock_record.v1.json`（`required`），`schemas/manifest.v1.json:1154-1162`，`ezsdr-kernel/src/manifest.rs:200-212`，`ezsdr-radio/src/rx_link.rs`，`handoff.md:34, 43`，`plan/maintenance/36-sim-impairments.md:6, 93-94`，record を手で組む所の grep（`measurement.rs:4126`，`fake.rs:14953` の二つだけ．VERIFIED）．
- 外：[GSG「Receiving WWVB with HackRF Pro」](https://greatscottgadgets.com/tags/hackrf/)（2025-10-31），[HackRF External Clock Interface](https://hackrf.readthedocs.io/en/latest/external_clock_interface.html)．文は Fable が pre-owner check v3 で読み直した．ほかの HackRF・bladeRF・SoapySDR の事実は v1 の付録と Fable の読み直しによる．
- 何も build も実行もしていない（§5 は読んだ限り）．

## owner の決定（記録）

| 問い | 決定 | 日付 |
|---|---|---|
| Q0 模型（Fable の pre-owner check：案 U は `coordinator/admission.rs:146`〈KC-24 手順 7，SC-23b〉が区間の root の送信を全部断り，`at` つき capture も失敗するので draft の規模で動かない） | **P+：区間ごとに新しい SampleClock を今の root（host の時計）に載せる**．区間の始まりは host の時計で推定し，不確かさの幅（ms 程度）を `SampleClockRecord` の任意の欄に書く．区間の中は始まり＋sample 数÷rate で正確．受信の欠落（HackRF は最初の欠落で止めて再開）と bladeRF の rate の変更で新しい区間．区間をまたぐ時刻差は ms 程度．送信と `at` は host の時計で狙う近似．schedule，`at`，送信，capture が X3xx と同じ Python で動く．凍結前の Kernel：TM-13b に一文，記録の欄，SC-25 に一文（coordinator の code は変えない：INFERRED，偽の Provider で確かめる）．代償：型の上では Exact のまま，v4.x で U へ移れない，HackRF と時刻を持つ装置を一つの Run に混ぜるのは v4.0 で断る（別の Session なら可）．退ける：U（Kernel の変更が大きい），P0（欄なし：記録が正確と読める，欄は凍結後に足せない），block の flag（判断1 に反する）．owner の理解：「開始のホストの時間＋サンプル数で数える」 | 2026-12-19 |
| Q3 bladeRF の装置の側の送信 underflow | **SC-25 に一文：装置が報告しない underflow は Provider が「観測できない」と宣言し，Manifest と KL に書く**（libbladeRF も FPGA も報告しない：`libbladeRF.h:2377-2385`．Provider 自身が送るものを切らしたときは報告）．時刻を持つ装置（B）で約束を弱める範囲が owner の方針の外に一つ出ることを了承．凍結後に capability `radio.tx.underflow_reported: false` を足し，報告の要る実験は validate で B を断れる．H は最初の欠落で止まるので今の文で満たす．X3xx は変わらない | 2026-12-19 |
| Q1 H の受信の欠落の後 | **自動で再開し新しい区間（新しい SampleClock）で続ける**（block に GAP_BEFORE と RESTARTED，失った数は書かない．再開の嵐は「W 秒に K 回」で Run を止める，W・K は凍結後の H の Module の step）．Kernel は変えない（KL-7 と同じ新しい clock）．頻度と再開の時間は未測定（INFERRED）．Q2 は Q0（P+）に吸収（schedule と `at` は host の時計で狙う近似，KL）．Q4（firmware ≥ v2022.09.1〈USB API 0x0106〉），SoapySDR でなく libhackrf 直接，HackRF One に限る，最小 burst と 0 埋めは凍結後の H の Module の step | 2026-12-19 |
| Q-A SC-13 の最後の文（Q1 の「Kernel は変えない」が崩れた：SC-13 は v4.0 の producer は常に `lost` を知る，例外は SC-13a の port clock だけ〈`design/02`:214，216〉） | **A：SC-13 の最後の文に一節を足す**（Provider が装置の数えない欠落の後に新しい clock を始めたとき，最初の block に `GAP_BEFORE`＋`RESTARTED`，`lost` なし．X3xx の overflow の再開と同じ印で `continuity.rs` は OverflowRestart と分類．凍結前，code は変えない）．退ける：C 印なし（再開が見えにくく X3xx と揃わない），D 推定の `lost`（記録が偽る），B 読み替え（文と挙動が食い違って凍結） | 2026-12-19 |
| Q-B 区間の中の drift | **受け入れて記録する**：速い水晶では Provider が block の時刻まで待って publish（TM-13b に一節：component は入力が `until` 以前と頼れる），抱える量に上限を置き超えたら印つきで自動再開（ずれは区間ごとに host へ戻る）．数は典型（10〜20 ppm で 1 時間 0.04〜0.07 s）で上限ではない，host 次第の値は H1 の bench．KL-新1 に回避策（CLKIN 10 MHz，host を NTP／PTP，受信を短く区切る）．定期の自動再開（B-2）は調整の手に残す．owner：「HackRF はもともと時間指定できない端末だから多少は仕方ない」 | 2026-12-20 |
| Q-C `estimate` の幅 | **二つの幅（`uncertainty_ticks`，`drift_uncertainty_ppb`）はどちらも optional．書くなら保証，できなければ書かない**．欄があること自体が推定を言う．最初の H：受信は始まりの幅を書く，送信は `{}`，drift は書かない．型は符号なし整数 | 2026-12-20 |
| Q-D bladeRF の Run の中の rate の変更 | **やらない（Ceiling）**：B の rate は Session ごと（X3xx と同じ，変えるなら別の Session．KL）．B2 も T16 も作らない．凍結前は TM-13e の最後の文の `;` 以後（radio の事実）を RM-21 へ**移すだけ**（意味は同じ，X3xx と Mock は変わらない．後で Run の中の変更が欲しくなっても Kernel の文が塞がない）．33 の判断 3（Run の中の変更を許す）を取り消す．owner：「bladeRF はこのソフトだと動けばいい，くらい」．退ける：D-5＋T16＋B2（重すぎる），何も移さない（後で Kernel の変更が要る） | 2026-12-20 |
