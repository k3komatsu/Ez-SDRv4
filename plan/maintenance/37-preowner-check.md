# Pre-owner check — 時刻を持たない装置の step 0 draft v1

- 確認者：Fable 5.2（`claude-fable-5-2`），2026-12-19．読むだけ（repo は `aa923cc9`）．
- 読んだ公開 source：hackrf `v2026.01.3`（`sgpio_m0.s`，`usb_api_transceiver.c`，`hackrf.{h,c}`，`m0_state.h`，`usb_descriptor.c`．後者は `v2021.03.1`〜`v2024.02.1` も），SoapyHackRF `soapy-hackrf-0.3.6`，bladeRF `2025.10`（`libbladeRF.h`）．URL は `https://raw.githubusercontent.com/<org>/<repo>/<tag>/<path>`．
- 印：VERIFIED＝今回 source／code を読んだ．INFERRED＝推論．

## 0. 結論（先に）

1. **案 U は draft の書く大きさでは動かない．** Kernel の code で「stream clock は primary root の上」を仮定する所は RS-19 の一か所ではない．特に **`coordinator/admission.rs:146`（KC-24 step 7，SC-23b）が，区間の root に掛かる TX clock への `TxBurst` をすべて `SC-23b: … different roots` で断る**（`at` のない burst も RS-19 で primary root の instant になるので同じ）．U のままでは H の送信と，rate を変えた後の B の送信が一切できない．draft は SC-23・TM-13e・KC-24 step 7 に触れていない．
2. **owner の方針に対して U は最小ではない．** より軽い案 P+（一つの root，origin は推定，その不確かさを record に書く）は coordinator の code を変えず，schedule・`at`・TX・時刻つき capture が X3xx と同じ Python で近似として動く．**P+ を推す**（§2）．
3. 問いは Q0（U か P+ か）を先頭に足し，Q3 → Q1 の順．Q2 は Q0 で消える．Q4 は凍結後の H の Module の step へ回す（§3，§5）．

## 1. 前提の確認

| # | 前提 | 判定 | 証拠 | 直し |
|---|---|---|---|---|
| P1 | H の limit：shortfall が limit 以上で M0 は IDLE に戻り `error` を記す．長さは 32 ずつ増える．limit 0 は無制限 | **holds**（VERIFIED） | `sgpio_m0.s:355-410` | limit の比較は「今の shortfall が最長以上」のときだけ走る（`cmp length, longest; blt loop` が先）．モード開始で最長は 0 に戻る（`:521-535`）ので limit 1 なら最初の shortfall で必ず止まる |
| P2 | `error` は 1（RX）か 2（TX） | **holds with change** | `sgpio_m0.s:233-236, 291, 668` | **3 = `ERROR_MISSED_DEADLINE`** がある（M0 自身が SGPIO の交換を逃すと，どのモードでも IDLE に戻る．`m0_state.h` の enum には無い）．Provider は「IDLE かつ `error ≠ 0`」を停止として扱う．届いた sample が連続であることは変わらない |
| P3 | limit の API は USB API 0x0106 以上 | **holds**（VERIFIED） | `hackrf.c:1442, 1466`（`USB_API_REQUIRED(device, 0x0106)`），`hackrf.h:1395-1421` | **0x0106 は firmware `v2022.09.1` から**（`usb_descriptor.c:40`：v2021.03.1 は 0x0104，v2022.09.1 は 0x0106，v2023.01.1 は 0x0107，v2024.02.1 は 0x0108，v2026.01.3 は 0x0110）．draft §7.2 の「release notes を読む」は済み |
| P4 | 止まった後 host に届いた sample はすべて連続 | **holds**（code から．実機は INFERRED） | `sgpio_m0.s` の `rx_loop`（空きが無ければ書かずに shortfall へ），`usb_api_transceiver.c` の `rx_mode`（`m0_count - usb_count >= 0x4000` のときだけ転送を出す） | 止まった後，buffer に残る 16384 byte 未満は**届かない**．bulk IN は誤りなく黙るだけなので，気づく手段は `m0_state` の定期の読みか callback の途絶だけ．M4 は RX モードのまま（host が OFF を送るまで） |
| P5 | limit は M4 がモード開始時に M0 へ渡す | **holds** | `usb_api_transceiver.c:366, 372` | `m0_set_mode` の**後**に書くので数命令の窓があるが実害なし |
| P6 | H の TX：`m0_count` は出した data の byte 数．予定の終わりも limit で IDLE＋`error 2` | **holds with change**（INFERRED が残る） | `sgpio_m0.s` の `tx_loop`・`tx_zeros`，`usb_api_transceiver.c` の `tx_mode` | **送信は `m4_count == 0x8000`（32768 byte）ちょうどになるまで始まらない**．libhackrf は最後の転送を 512 byte 境界まで 0 で埋める（`hackrf.c:2143-2150`）．よって 16384 sample 未満の burst は埋めないと出ず，「`m0_count` ＝ 渡した byte 数」の判定は埋めた分を含める．Module の step の bench 項目に足す |
| P7 | RS-19：`at` のない action で区間の root の clock だと変換が失敗し **Run が落ちる** | **wrong（結果の部分）** | `coordinator/pipeline.rs:1253-1278, 1055-1058`；`time/domain.rs:519-522` | 変換は `Unrelated` で失敗するが，`session_earliest` の `Err` は **その action を `Rejected` で log に残すだけ**で Run は続く．直す必要は同じ（H の stream への `at` なしの操作がすべて断られる） |
| P8 | Kernel の code の「primary root の上」の仮定は `pipeline.rs:1272` と `ending.rs:486-501`（安全側），`stepping.rs:549, 635` | **wrong（漏れ）** | `coordinator/admission.rs:143-152`（SC-23b．TX をすべて断る），`coordinator/pipeline.rs:809-812`（KC-16），`ezsdr-sink-capture/src/lib.rs:698, 740`（HD-10：`at` つき capture は block の clock へ変換．`Unrelated` で失敗），`ezsdr-exec-native/src/lib.rs:472`（NX-12） | U の「code は RS-19 の一か所」は成り立たない．TX は KC-24 step 7 が「登録済みで終わっていない TX SampleClock」を admission の時点で求め（`admission.rs:143`），TM-13e は origin を `arm` で決めるので，「送信の tick 0 は最初の data」（draft §4.1）とも合わない |
| P9 | Spec の schedule は SB-16 が `validate()` で断る | **holds with change** | `pipeline.rs:809-812` | 断るのは **`arm`（`Stage::Arm`）**で，文は `KC-16: entry i: the stream clock is not on the primary root`．clock は `prepare` で declare されるので `validate()` では分からない．draft §4.7 の SB-16 の文案は Kernel の文の変更になる |
| P10 | hot path は cause 0・1 以外を断る | **holds**（VERIFIED） | `ezsdr-radio/src/lib.rs:680-683`，07 RM-24 | ただし「凍結後に足すと壊す」は言い過ぎ．Vocabulary は additive なので，凍結後に**新しい event 名か payload の v2** で足せる（§2.3） |
| P11 | bladeRF は装置の側の TX underflow を知らせない | **holds**（VERIFIED） | `libbladeRF.h:2377-2385`（"libbladeRF does not report this status"） | B6（HDL が遅れた buffer を印なしで出す）は今回も読み直していない（path が 404）．INFERRED のまま |
| P12 | SoapyHackRF は装置の側の欠落を隠す | **holds**（VERIFIED） | `HackRF_Streaming.cpp:44-58`（host の ring が満ちると最古を捨て flag だけ），`:65-70`（TX は 0 を詰める），`m0_state`・limit の呼び出しは全 file に無い | — |
| P13 | TM-13g を入れないと区間の root は Kernel を変えずに足せない | **wrong（言い過ぎ）** | 01 TM-13a（「hang off する先は `Root`」．primary とは書いていない），TM-12，TM-18，test `tm_16b_ungoverned_root_is_not_answered` | Provider が root を登録して clock を掛けること自体は今も許されている．足りないのは TM-16b の語（進んでいる counter を NotGoverned と呼ぶ矛盾）と，P7・P8 の code．TM-13g の本体は radio の Vocabulary の規則で足りる |
| P14 | SC-13 の一文が無いと自動で続ける形は凍結後に足せない | **holds with change** | KL-7（再開は gap でなく新しい clock），02 SC-13a，`continuity.rs:140-152` | 「区間を終える＋tail の event＋新しい clock」は今の規則で表せる．一文が要るのは新しい clock の最初の block に `GAP_BEFORE`＋`RESTARTED`（`lost` なし）を立てたいときだけ．その場合 `OverflowRestart` になるのは VERIFIED |
| P15 | limit 1 で「ちゃんと動く」 | **未確認（Q1 の土台）** | `usb_api_transceiver.c:50`（転送 16 KB），buffer 32 KB | 20 Msps では 16 KB は約 410 µs 分．shortfall の頻度と，停止から再開までの時間は誰も測っていない．頻度が高ければ「最初の欠落で止める」は実用にならない |

## 2. 案 U は最小か

### 2.1 U を成り立たせるのに本当に要る Kernel の変更（凍結前）

draft の一覧（TM-13g，TM-16b，SC-13，SC-13b，SC-25，RS-19）に加えて：SC-23b と KC-24 step 7（別の root の TX clock への target をどう置くか．`BurstRecord` の `target` は admission の時点で区間の clock では書けない），TM-13e（TX の origin を `arm` でなく最初の data にする），HD-10（`at` つき capture），KC-16 の文．どれも時刻の domain と identity に触れる risky な変更で，凍結の直前に偽の untimed Provider を作って洗い出す作業（draft §10 段 K）の大きさが読めない．

### 2.2 軽い案との比較

| 案 | 中身 | 凍結前の Kernel | 利用者 | 凍結後に閉じるもの |
|---|---|---|---|---|
| **P+（推す）** | 区間ごとに新しい SampleClock（今の KL-7 と同じ）を **primary root に掛け**，origin は Provider の推定（host の時計）．推定の幅と水晶の許容差を `SampleClockRecord` の optional な欄に書く．H だけの Run の primary root は host で進む root（U と同じ）．最初の欠落で止めるのは U と同じ | TM-13b に一文（時刻を指定して始められない装置の origin は推定で，record がその幅を持つ），`SampleClockRecord` に optional な欄一つ，SC-25 の一文（Q3）．**coordinator の code は変えない** | schedule，`at`，TX，`at` つき capture がすべて X3xx と同じ Python で動く（ms 程度の近似）．KL は「H の時刻は ± 幅」の一つにまとまる | 型が不確かさを強いる形（U）へは v4.x で移れない．H と時刻を持つ装置を混ぜた Run は，H の sample と X3xx の sample が「正確に」変換できてしまうので **v4.0 では断る**（H の Module が Authority でないと `prepare` で断る．INFERRED：Module だけでできる見込み） |
| P0 | P+ から record の欄を除き，幅は Provider の Manifest の節と KL にだけ書く | SC-25 の一文だけ | P+ と同じ | Kernel の record は正確と読める（「記録の不偽証は Kernel 保証」〈handoff §4，owner 2026-12-08〉に対して弱い）．欄は凍結後に足せない |
| block の flag（一つの root，untimed の印） | 区間の block に Kernel の flag を足す | `BlockFlags` の bit と schema，読む側すべて | P+ と同じ | 判断1（K1）の「block flag は増やさない」と逆向き．区間ごとの事実を block ごとに運ぶ無駄．P+ の record の欄に劣る |
| U | 区間ごとの root | §2.1 の全部 | schedule は `arm` で断られる．TX と `at` つき capture は追加の Kernel 変更が入るまで動かない．mark は多めに付く | 何も閉じないが，凍結前の作業が最大 |

- P+ の弱み（正直に）：同じ root の上の変換が型の上では `Exact` で，実際は推定の幅と ppm × 経過時間だけずれる（20 ppm で 100 s に 2 ms．INFERRED）．draft はこれを「記録が偽る」として退けた．しかし owner の方針は「`radio.hardware_time: false` の装置に限って時刻の約束を弱める」ことを明示して認めており，幅を Kernel の record 自体に書けば record は偽らない．U でも読み手が relation の幅を見落とせば同じである．違いは「見落としたとき U は変換が失敗し，P+ は ms ずれる」だけで，その差のために H の送信と schedule を失うのは方針と釣り合わない．
- B の rate の変更も P+ で同じに扱える：変更の後の新しい SampleClock を B の root に掛け，origin は `bladerf_get_timestamp` を host の時刻で挟んだ推定．SoapyBladeRF が実際にこの形（draft S3）．U では変更の後の B の TX が SC-23b で断られる．

### 2.3 凍結前に要るもの／Vocabulary で足りるもの

- **Kernel・凍結前（P+ のとき）**：SC-25 の一文（Sol S4 のとおり Provider の spec では免除できない），TM-13b の一文と `SampleClockRecord` の欄．
- **入れなくてよい**：TM-13g（P13），RS-19 の節と code，TM-16b の一文（P+ では区間の root が無い）．
- **Vocabulary・凍結後でよい**：SC-13b（radio の Provider だけを縛るので RM の規則で足りる．Kernel の SC-13 の「producer が知る限り」は変えない），`uncounted`（新しい event 名か payload v2 で additive に足す．P+ では区間の終わりと次の origin の差を「推定」として書く道もある），RM-4・RM-25・RM-21 の H と B の節，KL．
- SC-13 の最後の文：P+ でも「続ける」を新しい clock で表すなら不要（P14）．

## 3. owner への問い

**Q0（新．最初に聞く）— 区間の root（U）か，一つの root で origin を推定とするか（P+）．**
推す答え：**P+**．聞き返しと答え：「記録は偽らないか」→ 幅を Kernel の record に書く．正確と言うのは一つの SampleClock の中の sample の数だけ．「X3xx は変わるか」→ 変わらない（欄は optional で，時刻を持つ装置は書かない）．「後で U にできるか」→ v4.x ではできない．「H と X310 を一緒に使えるか」→ v4.0 では断る（sample 単位の同期は H に元々ない．H10）．

**Q1 — 欠落の後，続けるか止めるか．** 判定：**holds with change**．
- 推す答えは draft と同じ「続ける」．ただし理由のうち「凍結前に SC-13 の一文が要る」は外す（P14）．続ける形は KL-7 と同じ「新しい clock」で，Kernel は変えない．
- 先に測る（H が手元にあれば 30 分）：limit 0 のまま 2・8・20 Msps で 10 分受信し `num_shortfalls` を読む．停止から再開までの時間も測る．頻度が高ければ「止めずに `m0_state` の読みで確かめた所まで抱える」（draft の案 H）と比べ直す．測れないなら INFERRED と明示して聞く．
- 聞き返し：「一回の欠落で何 ms 失うか」→ 未測定（mode の切り替えと USB の control 転送．数十 ms の見込み，INFERRED）．「嵐になったら」→ W 秒に K 回で止める．値は owner が決める（H の Module の step）．「数が分からないのに `lost` は」→ 書かない．

**Q2 — schedule は断り `at` は近似で受ける．** 判定：**wrong（前提）**．
- U では `at` を受けられるのは Provider が自分で解釈する action（start，stop，tune）だけで，`TxBurst` は `at` の有無によらず断られ（P8），`at` つき capture は失敗する．「Python は X3xx と同じ」（draft §4.7）も成り立たない．断る場所は `validate()` でなく `arm`（P9）．
- 直した推奨：P+ なら**両方とも近似で受ける**（Kernel の変更なし．draft が「SB-16 の変更が要る」として退けた答えは，P+ では変更が要らない）．問いは Q0 に吸収され，KL の一文（「H では schedule と `at` は host の時計で狙う．幅は Manifest」）の確認だけが残る．
- 聞き返し：「同じ Spec の意味が binding で変わるのでは」→ 変わるのは精度だけで，精度は capability `radio.hardware_time` と timing の key で Spec から要求できる（合わない装置は matcher が断る）．

**Q3 — B の装置の側の TX underflow は「観測できない」と書く（SC-25 に一文）．** 判定：**holds**．
- 本当に Kernel・凍結前（Sol S4）．時刻の約束を弱める範囲が owner の方針（`hardware_time: false` と rate 変更後の B）の外へ一つ出ることを，draft のとおり問いの中で明示する．
- 足す：capability（例 `radio.tx.underflow_reported: false`．Vocabulary，凍結後）を置けば，underflow の報告が要る実験は `validate()` で B を断れる．
- 聞き返し：「H は」→ limit で止まるので位置が分かり，SC-25 は今の文で満たす．「X3xx は」→ 変わらない．「遅れた buffer は」→ 印なしで遅れて出る（B6．HDL は未再読）．

**Q4 — USB API 0x0106 より古い firmware を断る．** 判定：**holds**．ただし**今は聞かない**．
- 0x0106 は firmware 2022.09.1 以降（P3）．断るのが最小．凍結に関わらないので H の Module の step で聞く．文案の `(SC-13b)` は規則の置き場（§2.3）に合わせる．

## 4. 抜けている問い

1. **Q0（U か P+ か）**と，P+ のときの「H と時刻を持つ装置を混ぜた Run を v4.0 で断る」（§2.2）．
2. **`SampleClockRecord` の欄**（Manifest の schema は owner が決める）：名前と単位．Q0 と一緒に．
3. **H を SoapySDR 経由で支えるか**：draft は S2 から「libhackrf を直接」と決めているが owner に聞いていない．推す答えは直接（P12．Soapy では最初の欠落で止められず，欠落が見えない）．native の依存が一つ増えるので，H の Module の step で一言確かめる．
4. **再開の嵐の上限 W・K**，**H の送信の最小の burst 長と末尾の 0 埋め**（P6），**H の KL の文**：すべて H の Module の step（凍結後）．
5. **範囲**：v2026.01.3 は HackRF Pro も含む．`m0_count / 2` が sample 数になるのは 8 bit I/Q の HackRF One の前提（INFERRED）．Module は HackRF One に限ると書く．

## 5. 聞く順

1. **Q0**（U／P+．混ぜた Run の断りと record の欄を含む）— Q2 が消え，Q1 の Kernel への依存が消える．
2. **Q3**（SC-25．Q0 と独立で，唯一どの案でも凍結前に要る）．
3. **Q1**（続ける／止める．可能なら shortfall の頻度を測ってから）．
4. 凍結後の H の Module の step：Q4，SoapySDR，嵐の上限，KL の文．

owner が Q0 で U を選ぶなら，三者の review の前に draft へ SC-23b・KC-24 step 7・TM-13e・HD-10・KC-16 の扱いを足し，Q2 を「TX と capture の `at` をどうするか」に書き直す．

## 6. 確かめていないこと

- 実機の挙動（P4，P6，P15）と B6 の HDL．bladeRF の `sync.c`・`bladerf2.c` と SoapyBladeRF（B1，B2，B4，B5，S3）は読み直していない．
- P+ で coordinator の code が本当に無変更で済むかは，読んだ変換の箇所（P8 の一覧）がすべて同じ root なら通ることからの推論で，偽の Provider では試していない．H の Module が Authority でない Run を `prepare` で断れるかも INFERRED．
