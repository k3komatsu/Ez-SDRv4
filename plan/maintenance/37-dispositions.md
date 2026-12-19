# Fable の pre-owner check（`preowner-check.md`）の処分 — draft v2

- 対象：`preowner-check.md`（Fable，v1 への check）．処分を書くのは draft v2（`design.md`）の作者（Opus，2026-12-19）．
- 処分の語：**採用**／**変えて採用**／**owner が決めた**（末尾の表の Q0・Q3・Q1）／**P+ で消えた**（U のための指摘で，P+ では要らない）／**凍結後の step へ**（H1・B1・B2 は `design.md` §9）／**退ける**．
- 根拠の行は `aa923cc9`．VERIFIED は今回 spec か code を読んで確かめたもの，INFERRED は推論．

## 1. 前提の確認（P1〜P15）

| # | Fable の判定（要旨） | 処分 | v2 の場所 | 根拠・メモ |
|---|---|---|---|---|
| P1 | holds：limit 1 なら最初の shortfall で必ず止まる | 採用 | §2.1 H5，§4.4 | Fable の読み（`sgpio_m0.s:355-410, 521-535`）．今回は読み直していない |
| P2 | holds with change：`error` 3 `ERROR_MISSED_DEADLINE` もある．停止は「IDLE かつ `error ≠ 0`」 | 採用 | §2.1 H5a，§4.4，§9 H1（`error` 1・2・3） | 同上 |
| P3 | holds：0x0106 は firmware v2022.09.1 から | 採用 | §2.1 H6，§4.8 の断りの文，§9 H1 | 同上．古い firmware を断るかは Q4（下）で H1 へ |
| P4 | holds（実機は INFERRED）：届いた sample は連続．残りの 16 384 byte 未満は届かず，bulk IN は黙る | 採用 | §2.1 H7，§4.1（届かなかった残りは欠落に入る），§4.4 | 実機は H1 の bench |
| P5 | holds：limit は mode の後に書くが実害なし | 採用（何もしない） | — | — |
| P6 | holds with change：送信は 32 KiB で始まり，libhackrf は 512 byte 境界まで 0 で埋める | 採用 | §2.1 H8，§4.5，§4.7，§9 H1（最小 burst，0 埋め，予定の終わりの見分けは bench） | 予定の終わりの見分けは INFERRED のまま |
| P7 | wrong（結果）：RS-19 の失敗は action の `Rejected` で，Run は落ちない | 採用．P+ で消えた | §5.1 RS-19 の行，§5.2 T4 | VERIFIED：`pipeline.rs:1053-1056` は `Ok(rejected(...))`．P+ では origin が primary root の上なので失敗しない（`pipeline.rs:1271-1277`） |
| P8 | wrong（漏れ）：「primary root の上」の仮定は SC-23b，KC-16，HD-10，NX-12 にもある | 採用．P+ では全部通る | §5.1 の表（8 行），§5.2 T1〜T8 | VERIFIED（読んで）：`admission.rs:139-152`，`pipeline.rs:741-780, 782-829, 1253-1279`，`ending.rs:191-200, 483-506`，`stepping.rs:444-453, 506-510, 546-549, 627-636`，`ezsdr-sink-capture/src/lib.rs:356-360, 692-702, 729-744`，`ezsdr-exec-native/src/instant.rs:13-32`，`lib.rs:452-456`．ほかの coordinator の file と plan・session・run・manifest・server は grep で該当なし．実行は段 K の偽の Provider の test |
| P9 | holds with change：schedule を断るのは `validate()` でなく `arm` | 採用．P+ で消えた | §5.1 KC-16 の行，§5.2 T2 | VERIFIED：`pipeline.rs:810-813`（`Stage::Arm`）．P+ では clock が primary root の上なので断らない |
| P10 | holds：hot path は cause 0・1 以外を断る．ただし凍結後に新しい event 名か payload v2 で足せる | 変えて採用：**新しい kind だけ**．payload v2 は退ける | §4.4（event），§11，§7.4 | VERIFIED：`ezsdr-radio/src/lib.rs:678-684` は長さの違う form も断る（`:679`）．payload v2 を v4.0 の読み手に渡すと断られるので，足せるのは新しい kind |
| P11 | holds：bladeRF は装置の側の TX underflow を知らせない．B6 は INFERRED | 採用 | §2.2 B3・B6，§4.5，§4.7，§7.1 SC-25，§8 KL-新4 | B6（HDL）は B1 で読み直す |
| P12 | holds：SoapyHackRF は装置の側の欠落を隠す | 採用 | §2.3 S2，§9 H1（libhackrf を直接） | owner も「libhackrf を直接」を H の Module の step へ（末尾の表 Q1） |
| P13 | wrong（言い過ぎ）：TM-13g が無くても root を足すことは許されている | 採用．P+ で消えた | §7.4（TM-13g を外した） | P+ は区間の root を作らない |
| P14 | holds with change：一文が要るのは新しい clock の最初の block に `GAP_BEFORE`＋`RESTARTED`（`lost` なし）を立てるときだけ | 採用．**owner の Q1 がその形を選んだので，一文が要る** | §4.4，§7.1 SC-13，§12，§13 Q-A | VERIFIED：SC-13 の最後の文（02:214）の例外は SC-13a（port clock，02:216）だけ．code は既に受ける（`block.rs:239-247`，`continuity.rs:140-152, 217-246`，`ezsdr-sink-capture/src/lib.rs:749-760`）．Q1 の「Kernel は変えない」の前提が崩れるので owner に戻す（AGENTS §9） |
| P15 | 未確認：limit 1 で実用になるか（shortfall の頻度，再開の時間） | 凍結後の step へ（H1 の bench）．条件つき | §2.1 H10，§9 H1 | owner は測る前に Q1 を決めた．H1 の bench で頻度が高ければ Q1 を owner に戻す（Fable の案 H と比べ直す） |

## 2. 案 U は最小か（§2）

| 項 | Fable の指摘（要旨） | 処分 | v2 の場所 |
|---|---|---|---|
| §2.1 | U には SC-23b・KC-24 手順 7・TM-13e・HD-10・KC-16 の変更も要り，大きさが読めない | owner が決めた（P+）．P+ で消えた | §11（U の行），§5.1 |
| §2.2 P+ | 推す．coordinator を変えず，schedule・`at`・TX・capture が X3xx と同じ Python で動く | owner が決めた（Q0） | §1，§4，§5 |
| §2.2 P+ の弱み | 同じ root の上の `Exact` は型の上だけで，実際は幅と ppm×経過時間だけずれる | 採用 | §1（型の上の Exact は算術），§7.1 TM-13b の一文が明記 |
| §2.2 P+ の「混ぜた Run は v4.0 で断る（Module だけでできる見込み：INFERRED）」 | 採用．VERIFIED に上げた | §6 | `PrepareContext` は `time` と `clocks` を渡す（`module_api.rs:1172-1190`），UHD は UR-6 で既に他人の root を断る（`provider/mod.rs:651-659`） |
| §2.2 B の rate の変更も P+ で | 採用 | §4.6 | 送信の rate の変更（TX clock の作り直しと TM-13e の記述の節）は Fable も v1 も見ていなかった所で，B2 へ（§4.6，INFERRED） |
| §2.2 P0 | 記録が正確と読める．欄は凍結後に足せない | owner が決めた（退ける）．同じ理由を送信の clock と port clock にも当てた | §4.3，§7.1 TM-13d，§11（「欄を受信の clock だけに」を退ける），§13 の最後 |
| §2.2 block の flag | 判断1 と逆向き | owner が決めた（退ける） | §11 |
| §2.2 U | 凍結前の作業が最大 | owner が決めた（退ける） | §11 |
| §2.3 Kernel・凍結前 | SC-25 の一文，TM-13b の一文，record の欄 | 変えて採用：加えて TM-13d の二文（欄の意味と，送信の clock・port clock への及び方），SC-13 の一節（Q-A） | §7.1 |
| §2.3 入れなくてよい | TM-13g，RS-19 の節と code，TM-16b | 採用 | §7.4 |
| §2.3 Vocabulary・凍結後 | SC-13b，`uncounted`，RM の H・B の節，KL | 採用．`uncounted` は新しい kind（P10）．「区間の終わりと次の origin の差を推定として書く道」は `lost` には書かない（Q-A 案 D．新しい kind の payload に推定として載せるかは H1） | §7.4，§4.4，§8，§9 |
| §2.3 SC-13 の最後の文 | 「続ける」を新しい clock で表すなら不要 | 変えて採用：印を立てないなら不要（Q-A 案 C）だが，owner の Q1 は印を選んだので要る | §13 Q-A |

## 3. owner への問い（§3）

| 問い | Fable の推し | 処分 | v2 の場所 |
|---|---|---|---|
| Q0 | P+ | owner が決めた（P+，2026-12-19） | 末尾の表，全体 |
| Q1 | 続ける（新しい clock，Kernel は変えない）．先に shortfall の頻度を測る | owner が決めた（続ける，新しい clock，`GAP_BEFORE`＋`RESTARTED`，`lost` なし，嵐で止める）．ただし印つきの形は SC-13 の一節が要り「Kernel は変えない」と食い違う → Q-A．測るのは H1 の bench（P15） | §4.4，§13 Q-A，§9 H1 |
| Q2 | 前提が wrong．P+ なら schedule も `at` も近似で受ける | owner が決めた（Q0 に吸い込み） | §4.8，§5 |
| Q2 の聞き返し「精度は `radio.hardware_time` と timing の key で Spec から要求でき，合わない装置は matcher が断る」 | — | 凍結後の step へ（H1 で確かめる．今回は読んでいない：INFERRED） | — |
| Q3 | holds．capability `radio.tx.underflow_reported: false` を足す | owner が決めた（SC-25 の一文．capability は凍結後） | §7.1 SC-25，§9 B1 |
| Q4 | holds．今は聞かず H の Module の step で | 採用（凍結後の step へ） | §4.8（断りの文の案），§9 H1，§10 |

## 4. 抜けている問い（§4）

| # | Fable の指摘 | 処分 | v2 の場所 |
|---|---|---|---|
| 1 | Q0 と，混ぜた Run を v4.0 で断ること | owner が決めた（Q0 の代償に含む）．断り方は Module だけ | §6，§10 の拒否の表，§8 KL-新3 |
| 2 | record の欄の名と単位（Manifest の schema は owner） | 採用：案を出す．着地で owner に見せる | §7.2 |
| 3 | SoapySDR か libhackrf を直接か | owner が決めた（libhackrf を直接．H の Module の step） | §9 H1 |
| 4 | 嵐の W・K，最小 burst と 0 埋め，H の KL の文 | 凍結後の step へ（H1）．KL の文の案は今書いた | §4.4，§4.5，§8，§9 H1 |
| 5 | 範囲：HackRF One に限る | 採用 | 冒頭の表（範囲），§9 H1 |

## 5. 聞く順（§5）

- Q0 → Q3 → Q1 の順は owner がそのとおり決めた．Q4・SoapySDR・嵐・KL は H の Module の step へ．
- 「U を選ぶなら SC-23b … を足す」は P+ で消えた．
- v2 で新しく残る問いは Q-A だけ（SC-13 の一節．§13）．

## 6. 確かめていないこと（§6）

| 項 | 処分 |
|---|---|
| 実機の挙動（P4，P6，P15），B6 の HDL，bladeRF の `sync.c`・`bladerf2.c` と SoapyBladeRF（B1，B2，B4，B5，S3） | 今回も読み直していない．H1・B1・B2 の step（§9） |
| P+ で coordinator の code が本当に無変更か | 一行ずつ読んで VERIFIED に上げた（§5.1）．実行は段 K の偽の untimed Provider の T1〜T8（§5.2）．どれかが coordinator を直さずに通らなければ owner に戻す |
| H の Module が Authority でない Run を `prepare` で断れるか | VERIFIED（読んで）：UR-6 が同じ確かめをしている（`provider/mod.rs:651-659`），`PrepareContext` の `time`・`clocks`（`module_api.rs:1183, 1186`） |

## 7. Fable が言っていないが v2 で足したもの（三者の review で見てほしい所）

- **TM-13d の二文**：`estimate` は受信の clock だけでなく，host の時計で burst を始める送信の clock と，入力が `estimate` を持つ port clock にも付く（§4.3，§7.1）．owner が P0 を退けた理由を同じく当てたもので，新しい判断ではないと見るが，producer の義務が component にも及ぶ．
- **欄の形**：`ClockEstimate { uncertainty: Duration (root), drift_uncertainty_ppb: u64 }`．浮動小数にしないのは record の `Eq`（`domain.rs:138`）と TM-14 の「浮動小数は drift と drift_uncertainty だけ」（01:186）を保つため（§7.2）．
- **TM-13e の記述の節**（01:164「no radio cold key ends or restarts a transmit stream's clock …」）が B2 の送信の rate の変更で古くなる（§4.6．INFERRED．凍結の review で扱いを確かめる）．
- **KL の番号**：KL-61 は受信 Replay が使う予定（`plan/phase8c/02-rx-replay.md:80, 115, 154`）なので，新しい KL は着地で KL-62 以後．v2 では「KL-新n」と仮に呼ぶ（§8）．

---

## 8. v2 review（三者）の処分 — draft v3

対象：`review-fable.md`（FAIL narrow），`review-astra-final.md`（FAIL），`review-neon.md`（FAIL）．処分の語：採用／変えて採用／owner へ（Q-B・Q-C・Q-D）／凍結後へ（H1・B1・B2）／退ける．行は `aa923cc9`（`NN:<line>` は `design/NN-*.md`，code は `crates/` から）．「v3」の欄は `design.md` の節．

### 8.1 三者が重なった所

| 束 | 指摘 | 処分 |
|---|---|---|
| drift | Fable M1，Astra M1，Neon M2 | owner へ（Q-B）．推す答え：受け入れて数を記録と KL に書く．TM-13b に「`now` が block の終わりに届いてから publish」の一節．再開で未 publish の分を捨てる |
| B の rate の変更 | Fable M2・m7・m8，Astra B2・M2・M3，Neon B2・M5 | owner へ（Q-D）．推す答え：凍結前は TM-13e の最後の文の差し替えと T16 だけ．変更そのものは B2（凍結後に足せることを §4.7 の表で一項ずつ確かめた） |
| 幅の意味 | Astra B1，Neon B1 | owner へ（Q-C）．推す答え：optional な符号なし整数二つ，書くなら保証 |
| 混ぜた Run | Astra M6，Neon M4，Fable m5・m6 | 採用（§6 の表）．v2 の Mock の主張を直した．二台の H は H1 で owner |
| 利用者の見え方 | Neon M6・m2，Astra m1，Fable m2・m4 | 大半を採用（§4.9，§10，KL）．Neon M6 (a) と m2 の SigMF は退ける |
| test | Fable M4，Neon M7 | 採用（T13〜T16，T1〜T3・T5〜T8・T10〜T12 を広げた） |

### 8.2 Fable

| # | 指摘（要約） | 処分 | v3 | 根拠 |
|---|---|---|---|---|
| M1 | 区間の中の時刻が drift で now より先・後へずれ，「ms 程度」が崩れる．MA-20，`at` つき capture，反応する送信 | owner へ（Q-B）．(a) の MA-20 の読み替えは退け（B-3），TM-13b の publish の一節に替える．(b) が推す答え．(c) は T13 | §4.4，§7.1 TM-13b，§13 Q-B，T13，KL-新1 | MA-20 05:215，`coordinator/paced.rs:108-109`，`ezsdr-acceptance/src/stream_clock.rs:385-392`（VERIFIED）．10〜20 ppm は GSG の blog（VERIFIED：vendor の言葉）．時間あたりの数は INFERRED |
| M2 | TM-13e の最後の節が B2 を塞ぐ | 採用（owner へ Q-D） | §4.7，§7.1 TM-13e，T16 | 01:164（VERIFIED）．今の Test 行が「none named」と言う所を T16 が埋める |
| M3 | SC-12 が H の再開の gap を否定する | 変えて採用．SC-12 に一節：component・再開・欠落の後の替わりを並べ，替わり自体は gap でなく，前の欠落は新しい clock の最初の block が言う（SC-13a と RM-25 の今の読み方を書くだけ） | §7.1 SC-12 | 02:212，02:214-216（VERIFIED） |
| M4 | T1〜T12 では失敗を捕まえない | 採用．T13〜T16 と拡張．段 K は risky に | §5.2，§9 | — |
| m1 | port clock の写しを producer の記憶に頼る | 変えて採用．写しの義務は TM-13f の一か所（Neon M3 と同じ）．`sample_clock_record(id)` を足す．自動の写しは作らない（今の follower-producer は acceptance の `follow` だけ） | §7.1 TM-13f，§7.3，T11 | `stream_clock.rs:226-236`，`time/domain.rs:296-300, 492-494`（VERIFIED） |
| m2 | `next_at` の文が再開に触れない | 採用（H1：文に「or it restarted after a loss」） | §4.9 | `python/ezsdr/session.py:683-694`（VERIFIED） |
| m3 | schedule の offset は H では sample の index でない | 採用．KL-新1 に一句，T2 を広げる，origin＝T0 の案は H1 で比べる | §4.2，§11，T2 | SB-16 03:189（VERIFIED） |
| m4 | `RX_OVERFLOW` を数える script は H で 0 | 採用（H1 の `stats` と文書，KL-新2） | §4.5，§4.9 | — |
| m5 | Mock の `untimed` profile と混ぜた Run | 変えて採用．Mock と H は KC-2a か MR-7 で一つの Run にならない．Mock の `untimed` profile 自身が別の radio を断る（§59．H1） | §6 | `ezsdr-mock-radio/src/lib.rs:549, 2821-2827`，`coordinator/pipeline.rs:237-247`（VERIFIED） |
| m6 | H 二台と simulator | 採用．`set_by` は binding を名指す（§4.2 と §6 を揃えた）．二台を許すかは H1 で owner | §4.2，§6 | UR-6 `ezsdr-radio-uhd/src/provider/mod.rs:651-659`（VERIFIED） |
| m7 | B の rate の変更で走っている他の stream | 採用（B2：装置のすべての stream が止まっているときだけ） | §4.7 の表 | `time/domain.rs:405-420`，`33-facts-bladerf.md:21-36`（VERIFIED．方向間の連動は INFERRED） |
| m8 | rate の key に `cold` で X3xx の断りの形が変わる | 採用．(a)（radio の key を `cold`）と (b)（B だけの key）を比べ，今の見立ては (b)．B2 で owner | §4.7，§13 Q-D | `module_api/registry.rs:223-225`，`spec.rs:1153-1157`，`binding.rs:422-438`（VERIFIED） |
| m9 | KL-新4 が underflow と late start を混ぜる | 採用（4a と 4b に分けた．4b は RM-14・B1） | §8 | — |
| m10 | 最小の burst を 0 で伸ばすのは SC-25 に反する | 採用（H1：16 384 sample 未満は `radio.COMMAND_REJECTED`） | §4.6 | SC-25 02:258（VERIFIED） |

### 8.3 Astra

| # | 指摘（要約） | 処分 | v3 | 根拠 |
|---|---|---|---|---|
| B1 | `ClockEstimate` の有限の上限を H の TX で作れない | owner へ（Q-C）．上限は optional，書くなら保証．TX の開始の定義を TM-13d に | §4.3，§7.1 TM-13d，§13 Q-C | TM-12 01:158，`time/domain.rs:405-420, 473-490`（VERIFIED）．host の停止の反例は INFERRED |
| B2 | B の rate 変更の後 TX clock をいつ替えるか | 変えて採用（owner へ Q-D）．TM-13e を一般の文に（受けた時に替え，Action を終える前に登録）．K の T16 で Session・schedule・古い clock の `at` を pin．予約済みの burst，Module の submit，変更の失敗は B2 の Vocabulary の規則 | §4.7，§7.1，T16 | KC-21a 06:280，MA-14b 05:177，`coordinator/state.rs:505-507`，`admission.rs:143-152`，`pipeline.rs:350-360`（VERIFIED） |
| M1 | 推定時刻が host より進むと MA-20 と衝突 | owner へ（Q-B）．publish を `now` まで待つ（TM-13b），再開で未 publish の分を捨てる，抱える量を見積もった | §4.4，T13 | 05:215，`paced.rs:108-109`（VERIFIED）．Provider は `PrepareContext.time` で `now` を読める（`module_api.rs:1183`） |
| M2 | B の primary root の連続性 | 変えて採用．固定 rate の論理の root に有理数の比で写す，relation は一つか `valid` の二つ，すべての stream が止まっていること．どれも Module と Vocabulary で，Kernel の型で足りる（B2） | §4.2，§4.7 | TM-3 01:135，TM-14，`coordinator/ending.rs:191-204`（VERIFIED）．二つの relation の TM-18 の読みは INFERRED |
| M3 | 共通の rate key を `cold` にすると X3xx が変わる | 採用．(a) では X3xx への rate の更新が dispatch で断られ，Spec の予定の変更は validate でなく Run の中で断られる（Vocabulary の check は section のある profile でしか走らない）．X3xx を変えない (b) を今の見立てに（Astra の推しと同じ）．Python の EA-16 も B2 | §4.7，§13 Q-D | `ezsdr-radio/src/lib.rs:211-212, 223`，RS-52 04:276，SB-30 03:289，`binding.rs:422-438`（VERIFIED） |
| M4 | 再開と有限 RX・Stop・backpressure の順 | 変えて採用．SC-13 の一節は「最初に publish する block」と discard を含める（K）．順（Stop が勝つ，残りを引き継ぐ，空の clock は origin で終える，嵐）は H1．「必ず跳び」を直した（`ended_at == origin` もある） | §4.1，§4.5，§7.1 SC-13 | SC-18 02:228，SC-20a 02:237，TM-13a 01:160（VERIFIED） |
| M5 | 32 bit の wrap で underflow の位置が一意でない | 採用（H1：host が渡した byte の数で解く．位置を解けない経路が残れば owner へ．Q3 の例外は流用しない） | §4.6 | `33-facts-hackrf.md:49-51`（VERIFIED）．一意性は INFERRED |
| M6 | 混在拒否が Mock と複数 H を覆わない | 採用（§6 の表．v2 の Mock の主張を直した．server と Assembly の拒否は別に試す：H1） | §6 | `pipeline.rs:237-247`，`ezsdr-mock-radio/src/lib.rs:2821-2827`（VERIFIED） |
| m1 | Python の説明が強すぎる | 採用（`next_at` の条件，`CaptureTimeout`，`ServerError(refused)`・`RunEnded`・`RunResult.manifest`，binding を名指す文） | §4.9，§10 | `session.py:669-694`，16:88，16:113，16:139，16:145，16:157（VERIFIED） |
| m2 | `stats` と欠落 event | 採用（H1：新しい kind，時刻は `ended_at`，`stats` に回数と成否．B の無報告はゼロ件と区別） | §4.5 | — |
| m3 | 規則文と schema の境界 | 採用．TM-13b は「Vocabulary が許すとき」，SC-12・SC-13 の相互参照，SC-25 の一文は無報告と自分の underflow を分ける，T10 の形の case．root の食い違いは型（record の root の tick）で起きない | §7.1，T10 | 02:212-216，`time/domain.rs:172-244`（VERIFIED） |

### 8.4 Neon

| # | 指摘（要約） | 処分 | v3 | 根拠 |
|---|---|---|---|---|
| B1 | record の decode が `ClockEstimate` を確かめない | 変えて採用．`try_from` でなく，符号なし整数で root の tick（domain を持たない）にして悪い値を表せなくする．`deny_unknown_fields` と T10 | §4.3，§7.2，T10 | `time/domain.rs:138-139, 226-244`，`time/relation.rs:57-71`（VERIFIED）．block の `lost` の前例 |
| B2 | TM-13e に radio の記述を残したまま凍結 | 採用（Q-D） | §7.1 TM-13e | 01:164（VERIFIED） |
| M1 | `record_marks` が幅を無視し mark を落とす | code の変更は退ける．mark と artifact は root の上の算術で比べ，H の event は `ended_at` で打つので capture と同じ数え方．host の `now` で打つ mark の端は KL-新1 に書き，T5 で pin（Neon の代案を取る） | §5.1，T5，KL-新1 | `coordinator/ending.rs:483-506`（VERIFIED） |
| M2 | lattice の丸めと正 drift の片道 | 変えて採用．(1) lattice は H1（rate を絞るか推定の origin を丸めない．KC-15 は変えない）．(2) 片道は Q-B の publish の規則と再開での捨てで起きない．遅い水晶で反応する送信が遅れる場面は，H では半二重と混在拒否でほぼ起きず，B は drift 0．KL-新1 に書く | §4.1，§4.4，T1 | `pipeline.rs:757-768`，RM-25 07:291（VERIFIED） |
| M3 | 全 record の clone と写しの責務の分散 | 採用（`sample_clock_record(id)`，写しは TM-13f） | §7.1，§7.3 | `time/domain.rs:296-300, 492-494`（VERIFIED） |
| M4 | 二台の H・Mock＋H・将来の時刻つき Provider | 採用（`set_by` は binding，§6 を直した，root の確かめを spec 07 の Producer obligation に：H1） | §6 | `pipeline.rs:237-247`，`provider/mod.rs:651-659`（VERIFIED） |
| M5 | B2 の送信 rate の変更が schedule で壊れ，K で未検証 | 採用．T16 (a)(b)(c)．B2 は Session だけの変更にし，予定・時刻つきの変更は RM-21 のまま断る（KL-新5．範囲は Q-D で owner が見る） | §4.7，T16，KL-新5 | `pipeline.rs:350-360`，RM-21 07:271（VERIFIED） |
| M6 (a) | `next_at` の誤成功・誤案内 | 退ける（成功は docstring どおり最新の clock の上で正しい．物理の位相は KL-新1）．文だけ H1 で直す | §4.9 | `session.py:683-694`（VERIFIED） |
| M6 (b) | 続けた `request()` の境で欠落が隠れる | 採用（狭い窓．H1 で capture Sink を直す．spec 10 は Module の spec） | §4.9 | `ezsdr-sink-capture/src/lib.rs:353-355, 750-762`（VERIFIED） |
| M7 | test plan が故障を捕まえない | 採用（T1 に互いに素の ratio，T5，T7，T10，T11，T13〜T16） | §5.2 | — |
| m1 | §4.2 の二重計上，TM-13d の TX の起点 | 採用（`uncertainty_ticks` は推定の誤差だけ．TM-13d で開始を書き分けた） | §4.2，§7.1 TM-13d | — |
| m2 | `RX_OVERFLOW` 0 件，SigMF，半二重の `aligned` | 変えて採用．`RX_OVERFLOW` と `aligned` は KL・H1．SigMF は退ける（絶対時刻を書かないので，推定を正確と読む所がない） | §4.9，KL-新1・新2 | `ezsdr-sink-capture/src/sigmf.rs:47, 97-106`（VERIFIED） |

### 8.5 退けたもの

- Neon M1 の `record_marks` を幅で広げる code：coordinator を変える．root の算術と `ended_at` の打刻で足り，端は KL に書く．
- Neon B1 の `try_from` と `Malformed`：同じ意味を型で表せる．record の今の欄（decode で確かめていない）の話に広がらない．
- Fable M1 (a) の MA-20 の読み替え：component の規則を弱め，先の時刻の入力が link に溜まる．Provider が `now` を待てば足りる．
- Neon M6 (a)：`next_at` は docstring どおり．文だけ直す．
- Neon m2 の SigMF の部分：SigMF は絶対時刻を持たない．

### 8.6 v2 の誤りで直したもの

- §6「Mock と H は `prepare` では断られない」：KC-2a と MR-7 で断られる（Astra M6，Neon M4）．
- §4.4・§10「再開は root の上で必ず跳ぶ」：`ended_at == origin` もある（Astra M4）．
- §4.2「T0 との差も幅に入る」：二重の計上（Neon m1）．
- §4.6「TM-13e は記述なので B2 で直せる見込み」：凍結する Kernel の文（Fable M2，Astra B2，Neon B2）．
- T10 の `Malformed` の拒否：符号なしの型では表せないので，知らない欄・負・小数の decode の拒否に替えた．
- 本文の行の直し：rate の key は `ezsdr-radio/src/lib.rs:223`（「a stream's rate stays classless」は `:211-212`），KC-2a は `pipeline.rs:237-247`，`record_positions` は `domain.rs:300`．

### 8.7 確かめていないこと

- HackRF One の水晶の datasheet の値と host の時計の誤差（Q-B の数は vendor の言葉と推論）．
- 因果の挟み（§4.3）と 32 bit の wrap の解き方（§4.6）は H1 の実装と bench まで INFERRED．
- `valid` で区切った二つの relation を TM-18 の文で読めるか，Extension の key に class を付けて引けるか（B2）．
- 凍結後に coordinator の code を直すときの版の扱い（patch か major か）は Vision §5 と OV-12a からの推論．T16 が通れば問わずに済む．
- 何も build も実行もしていない（§5 は読んだ限り）．

---

## 9. v3 → v4 — owner の決定（Q-B，Q-C，Q-D）と Fable の pre-owner check v3

対象：`preowner-check-v3.md`（Fable 5.2，v3 への check）と owner の決定（`design.md` 末尾の表，2026-12-20）．処分の語は §8 と同じ．行は `13e8cc9a`（v3 の `aa923cc9` から本文の Kernel の code と spec 01・02・04・05・06・16 は変わらない）．

### 9.1 Fable の pre-owner check v3

| 点 | Fable（要旨） | 処分 | v4 |
|---|---|---|---|
| Q-B 前提：ppm | 10〜20 ppm は vendor の例から割った典型で上限でない．HackRF Pro は約 1 ppm．CLKIN は送受信の開始の時だけ切り替わる | 採用 | §2.1 H11，§4.4，KL-新1 |
| Q-B 前提：「host を足して 0.15 s」 | 根拠がない（`WallAuthority` は `Instant`．同期しない host は数十 ppm） | 採用．消して「host 次第，値は H1 の bench」 | §1，§4.4，§8，§13 |
| Q-B 前提：MA-20 | Executor の義務．一節の価値は component が頼れること．無くても H は動く．行末は Producer obligation | 採用．加えて pass の競り合い（E14：`paced.rs:108-109, 123`）を書き，文の約束を「publish の後に始まる pass の `until`」に限った | §4.4，§7.1 K-3，T13 |
| Q-B 代償 | 遅れに上限なし，抱える量の上限は必須，遅い水晶，Stop，有限の受信，再開で捨てる，backpressure は同じ | 採用（上限と印つきの再開は owner が決めた） | §4.4，§4.5，§9 H1 |
| Q-B 他の案 | B-2 は上限の手，一律の待ち，`now` を押す案，Vocabulary に置く案 | B-2 は調整の手（owner）．ほかは退ける | §11 |
| Q-C | holds．三つの欄とも今要る（`deny_unknown_fields`）．TM-14 と並べる，40 ppm の例を外す．一欄に落とす案は退ける | 採用 | §7.2 |
| Q-C 因果の挟み | 最初の転送に古い sample が混ざらないことが条件（H4） | 採用（INFERRED，H1 の bench） | §4.3 |
| Q-D D-5 | 移すだけ，T16 は残す，key は (b) | owner は「やらない＋移すだけ」（T16 も B2 も作らない）．key の問いは消えた | §4.7，§7.0 |
| Q-D の抜け（KC-27 の rate が二つ，KC-21a の host budget） | B2 の点 | B2 が無くなり消えた | — |
| §4 一覧 | TM-13a・SC-12 は可，TM-13e は縮める，足りないものは無い | 採用．TM-13b・TM-13d の B の節も外した | §7.0，§7.4 |
| §5 抜けた問い | 上限と自動再開，典型と明記，key (b) | 前二つは owner が決めた（Q-B）．key は Q-D で消えた | — |
| §6 確かめていないこと | 水晶，source の読み直し，Extension の key，Manifest，T1〜T16 の実行 | 水晶と T1〜T15 の実行は残る INFERRED．key と Manifest の点は Q-D で消えた | §13，付録 |

### 9.2 design.md の v3 からの変更

- 頭の表：状態を v4 に．根拠を `13e8cc9a` に（Mock の行 E6 を直した．KL-61 は X310 の DC で使われたので，新しい KL の番号は着地で）．
- §1・§3：三つの決定を入れた．§13 の三つの問いの本文は消し，決定の反映の表と残る問い（なし）にした．
- §2：H11 を典型と直した．E3 を消し，E4 を B の rate の今の拒否に，E13 を取り消しに直し，E14（pass の瞬間）と E15（rate は Run の間変わらない）を足した．
- §4.2・§4.3：B の root は Session の rate のカウンタで，B の clock に `estimate` は無い．最初の H が書くもの（Q-C）．因果の挟みの条件．
- §4.4：典型，0.15 s を消した，一節の価値と pass の競り合い，抱える量の上限と印つきの再開，遅い水晶，Stop・有限の受信・backpressure．§4.5：上限の再開も同じ道と印，`stats`．
- §4.7：v3 の B2 の表を消し「やらない」に．33 §6 判断3 の取り消しの文と，あわせて直す所（33 の `:3`，`:94`，`handoff.md:43`）．
- §4.9・§10：B の rate の `Error` の文（`BENCH_RATE`，`session.py:484`）が X3xx の理由を言う → B1 で直す（owner）．EA-16 の照らしを行ごとに直した．
- §5：KC-17・KC-21a の行と T16 を消した．T12 の名，T13 に上限の再開と pass の競り合い．
- §7：§7.0 に最終の一覧（K-1〜K-10）．K-3（TM-13b）は原因を一つにし（B の節を外す），価値の文と Producer obligation．K-4（TM-13d）は開始の定義から B を外し，列挙を例に．K-5（TM-13e）は移すだけ，K-10 は RM-21 の文．K-8（SC-13）の頭を "A producer always knows `lost` except …" に，条件を「推定で置いた clock で欠落の後に再開」に．§7.2 の例から 40 ppm を外し，TM-14 との表を足した．
- §8：KL-新1・新5 の英語の文案．KL-新2 に上限の再開．v3 の KL-新5（B2 の後の挙動）は Ceiling の文に替えた．
- §9：B2 を消し，規模と K の二つの sub-step を書いた．

### 9.3 v4 で orchestrator が決めたこと（re-check で見てほしい所）

- K-3・K-4 を原因で書いた（"cannot know the root tick of a receive clock's first sample"，"instants are an estimate rather than its device's own count"）．v4.0 の働きは H だけの名指しと同じで，後で B の Run の中の変更を作るときに Kernel の文が塞がない（Q-D の理由）．
- K-8 の頭の書き換え："Every v4.0 producer is timestamped and therefore" は推定で置く Provider と同じ文で食い違う．`lost` の例外の中身は同じ．条件を「欠落の後の再開」にして，利用者の Stop と `start_rx` の後の clock に印を付けない（T12）．
- K-3 の約束を「publish の後に始まる pass の `until` 以前」に限った（E14）．pass の途中の publish が `until` を越えうるのは今の時刻つきの装置でも同じ形（X3xx の側は INFERRED）で，H が増やすものではない．
- 段 K を risky のままにした：TM-13e の lifecycle の変更は無くなったが，再開の終わり・登録・publish の順と `now` を待つ publish を偽の Provider で決め，coordinator が無変更である証拠は T1〜T15 だけ．

---

## 10. narrow re-check の処分 — v5（step 0 を閉じる）

対象：`recheck-opus.md`（Opus 5.5．FAIL：M1，M2，m1〜m5 と注一つ），`recheck-neon.md`（Gemini Neon high．FAIL：Major 2，Minor 3）．どちらも owner の決定を開いていない．Opus M1 と Neon Major 1 は同じ指摘なので一行にした．処分の語は §8 と同じ（採用／変えて採用／退ける）に「owner へ伝える」（orchestrator が伝える．設計は変えない）を足す．行は `13e8cc9a`（`NN:<line>` は `design/NN-*.md`，code は `crates/` から）．「直した所」は `design.md`（v5）の節．再確認はこれで終わり（AGENTS §9 step 0）．残る INFERRED は段 K の test plan と H1・B1 へ渡す．

### 10.1 処分の表

| # | 指摘 | 出所 | 処分 | 理由 | 直した所 |
|---|---|---|---|---|---|
| 1 | K-2（TM-13a）は推定で置いた受信の clock にしか `register_estimated_sample_clock` を開かない．`arm` で登録する H の送信の clock（K-4 で `{}`）と port clock（K-6）は TM-13a の文どおり `register_sample_clock` になり，record が正確と読める | Opus M1，Neon Major 1 | 採用 | VERIFIED：01:160 の登録の文は「when TM-13b or TM-13e fixes the origin」の `register_sample_clock` だけで，K-4 は送信と port clock にも `estimate` を求める．一文を「TM-13d が `estimate` を求める clock は，stream のものも port のものも `register_estimated_sample_clock`」にすれば K-4 の「exactly when」と揃う | §4.3（登録），§4.6，§7.0・§7.1 K-2・K-6，§5.2 T9（送信の clock）・T11，§12 |
| 2 | K-3 の約束は「publish の後に始まる pass の `until`」までで，owner の Q-B の記録の価値「component は入力が `until` 以前と頼れる」より弱い．component は自分がどの pass にいるか分からないので，MA-20 どおり先の入力を抱えることは残る．言い換えで済ませず owner に戻す | Opus M2 | 採用（本文を正確に）．owner へ伝える | VERIFIED：`coordinator/paced.rs:108-109, 123` は pass の始めに一度だけ `t = shared.now()` を取り，その `t` で全 instance を step する．行き過ぎはその pass が `now` を取ってから publish までの時間で一 pass 未満，次の pass からは `until` 以前なので溜まり続けない．決定の向き（受け入れて記録，`now` を待つ publish）も設計も変わらない．AGENTS §9（決定の前提を言い換えで済ませない）に従い，orchestrator が一行で owner に伝える | §1，§4.4（約束の形，価値），§10 MA-20，§12，§13 |
| 3 | SC-13a は port clock の最初の block が origin の先なら `lost`＝跳び（02:216，`GapAccumulator::header_fields`）で，v4 の K-8 の「跳びによらず `lost` なし」と食い違う．`Full` で最初の block を捨てた後や，gate が origin から閉じたとき，下流は数えない再開を数えた欠落に変える | Neon Major 2 | 変えて採用：食い違いは本当．直すのは SC-13a でなく K-8 で，SC-13a の一節は足さない | §10.2 | §4.5，§7.0・§7.1 K-8，§7.5，§10，§11，§13，§5.2 T12 |
| 4 | K-8 の「the first block a Provider publishes」は，RM-25 が `Full` で断られた block も publish に数え（07:291），RM-38 が次に受けた block に跳び全体の `lost` を与える（07:405）ので，どの block が何を持つか曖昧で，§4.5 の意図と逆に読める．H1 の RM-38 の H の節も同じことを言う | Opus m1 | 変えて採用：どの block が持つかは書き分け，`lost` は #3 のとおり RM-38 に合わせる | VERIFIED：07:291，07:405．v5 の K-8 では，origin から始まる最初の block が `GAP_BEFORE`＋`RESTARTED` を持ち `lost` なし．その block を `Block` link の `Full` で捨てたときは，link が受けた最初の block が同じ印と `lost`＝index を持つ（SC-18 の discard の文：02:228）．drop-class の link が落としたときは今どおり carry が言う．Opus の「SC-18 は UHD の overflow の規則で discard でない」は半分だけ当たる：02:228 の三文目が discard の見え方を持つので，引き続き引く．RM-38 の H の節（再開の印が link の受けた最初の block に乗る）は H1 | §4.5（最初の block，順の (5)），§7.1 K-8，§5.2 T12 |
| 5 | K-7（SC-12）の「after a loss (spec 01, TM-13b)」：新しい TM-13b の文は欠落を言わない．SC-13（K-8）を引く | Opus m2 | 採用 | K-3 の文は推定の origin と publish の規則で，欠落の後の再開は K-8（SC-13）にある | §7.0・§7.1 K-7，§7.5 |
| 6 | §4.1 の「推定の origin は丸めない（RM-25 の H の節）」は，RM-25 の「every SampleClock's origin is on its root's lattice … T0 is a sample instant of every stream」を凍結後に外すことで，足す変更でない．丸めて幅に入れる案だけを残す | Opus m3 | 採用 | VERIFIED：07:291．Vocabulary は足すだけ（AGENTS §3）なので，消費者が頼れる約束を H のために外すのは足す変更でない．rate を 20，10，8，2 MS/s に限れば，1 GHz の root で lattice は 50〜500 ns で，ms の幅に比べて小さい | §4.1，§7.0（凍結前に要らないもの：lattice への丸め），§9 H1，§11 |
| 7 | origin の doc comment「The root tick of sample zero (TM-13b, TM-13e)」（`time/domain.rs:150, 196, 217`）は，再生成した schema の文になる．K1 で「`estimate` があればその推定（TM-13d）」を足す | Opus m4 | 採用．あわせて stream の `ended_at` の doc と port の origin の引用も直す | VERIFIED：schema の description になるのは wire の `:196`・`:217`（`schemas/sample_clock_record.v1.json:59, 168`，`manifest.v1.json:1869, 2785`，`server/reply_frame.v1.json:2127, 3549`）．公の struct の `:150` は rustdoc で，同じ言葉に揃える．wire の `:198`「on a rate change (TM-13c)」（schema の `:160` ほか）は，今も cut（RM-25）で終わる stream の clock を言わず，H の欠落の後の終わりも言わない．port の origin は TM-13f のもの（01:160）．どれも同じ再生成の中の一行 | §7.3，§7.0 code の行，§9 K1 |
| 8 | Q0 の記録（`design.md` 末尾の表）に「bladeRF の rate の変更で新しい区間」が残る．Q-D で取り消されたと §13 に一言書く | Opus m5 | 採用 | 記録の表は変えない（task）．§13 に注を置いた | §13 |
| 9 | `ClockEstimate` の二つの欄の serde の属性が §7.3 に無い．無いと `ClockEstimate::default()` が `null` を書き，`{}` が decode できない．`deny_unknown_fields` と，両欄に `default` と `skip_serializing_if` を付ける．T10 に `"estimate": null`．schemars が `default` を出すなら `schema_accepts` に足す | Neon minor | 採用（属性と T10）．「`{}` が decode できない」は退ける．`schema_accepts` は変えない | serde は欠けた `Option` を `None` と読む（今の record の `ended_at` も schema の `required` に無い：`schemas/sample_clock_record.v1.json`）ので，`{}` は decode できる．ただ書き出しが `null` になり，`{}` と往復しない．schemars 1.2.2 は `default` と `skip_serializing_if` の組に `default` を出さない（同じ組の `delivered_per_source_kind`：`ezsdr-kernel/src/manifest.rs:209`，`schemas/manifest.v1.json:1154-1162`．VERIFIED）．`schema_accepts`（`ezsdr-kernel/tests/time_model.rs:767-775`）は知らない keyword で panic するので，出れば T10 が知らせる | §7.2，§7.3，§5.2 T10 |
| 10 | K-3 の「`now` has reached the block's end」：`root_ticks_per_tick` が整数でないと終わりが root の端数になり，floor で比べると `until`＝floor の pass が `until` を越える block を見る．「届く」は root の上の正確な順（ceil ≤ `now`）と書く．Simulation の round も pass と並べる（H1 の Mock の `untimed` profile） | Neon minor | 採用 | VERIFIED：TM-13f は端数の終わりを切り上げる（01:168）．MA-30（05:269-283）は Simulation の round と device-paced の pass を分けて書き，KC-22（06:282）は一つの瞬間の結果を round と呼ぶ．round の中で時刻は進まず Provider が先に step するので，同じ round の component にも越えない | §2.3 E14，§4.4，§7.0・§7.1 K-3，§5.2（偽の Provider に ratio 1000/3 の推定の clock）・T13 |
| 11 | Q-D の着地の直しの一覧に `handoff.md:34`（「bladeRF Run 中 rate 変更の設計メモ」）が無い | Neon minor | 採用 | VERIFIED：`handoff.md:34` は順の行（`:43` は表の行で，既に一覧にある） | §4.7，§9 段 0 |
| 12 | plan 36 S4 の `reference_ppm` の Mock は装置の数えで block に時刻を付けるので，K-4 どおり `estimate` は付かない．KL の文で「`estimate` が無い＝真の時刻」と書かせない | Opus の注（Checked, no finding） | 採用 | `plan/maintenance/36-sim-impairments.md:6, 93-94`．K-4 は装置の数えか推定かを言い，真の時刻との差は言わない | §4.3 |

数：12 件（重なった 1 件を一つに数えた）．採用 10（#9 は主張の一部を退けた），変えて採用 2（#3，#4），退ける 0．owner へ伝えるもの 1（#2）．

### 10.2 SC-13a の結論（Neon Major 2）

- **本当か（VERIFIED）．** SC-13a（02:216）の最後の節は「the first block of a new SampleClock (TM-13f) after any loss carries `GAP_BEFORE` even when its jump, counted from the clock's origin, is 0, with `lost` absent; a first block past the origin carries the jump as `lost`」．参照 producer の `GapAccumulator::header_fields`（`ezsdr-acceptance/src/stream_clock.rs:144-159`．Neon の引いた `:163-175` は `emitted`・`domain_changed` の所だが，中身は Neon の言うとおり）は，跳びが正なら `Some(jump)` を，跳び 0 で欠落を見ていれば `None` を返す．入力の最初の block が `lost` を持つかは見ない（`decide`，`:106-118`）．v4 の K-8 は，H の再開の最初の block を「跳びによらず `lost` なし」とした．`Full` で最初の block を捨てた後に H が index 2000 の block を `lost` なしで出すと，下流の decimator（係数 1）の port clock は同じ所に `lost`＝2000 を付ける．上流が数えないと言った所を下流が数えるので，食い違いは本当．
- **元は K-8 の側．** 新しい clock の最初の block の `lost` を origin から数えるのは，今の Kernel の決まりである．SC-13「on a first block its first sample's index」（02:214），RM-25 の遅れた開始「its first block carries `GAP_BEFORE` with `lost` its index」（07:291），SC-18 と RM-38 の discard「`lost` its whole time jump, the discarded samples included」（02:228，07:405），SC-13a の port clock，test `tm_13f_a_drop_carried_at_a_domain_change_is_reported_on_the_new_clock` の (d)（`ezsdr-acceptance/tests/stream_clock.rs:861-869`：`lost` なしの `RESTARTED` の後に gate が新しい clock の 0〜5 を閉じると，出力は `(5, 5, G | R, Some(5))`）が，どれもそう数える．再開の間に失った分は origin の前にあり，どの clock の数にもならない．`Full` で捨てた 2000 は新しい clock の上の数で，装置が渡した sample の正確な数である．この数を捨てていたのは v4 の K-8 だけで，それは v3 で Astra M4 に答えたときの orchestrator の選択であり，owner の決定ではない．
- **直し方．** K-8 を同じ数え方に揃える．origin から始まる最初の block は `GAP_BEFORE`＋`RESTARTED` で `lost` なし（SC-13a の port clock の跳び 0 の場合と同じ形）．その block を `Block` link の `Full` で捨てたときは，link が受けた最初の block が同じ印と `lost`＝その index を持つ（SC-18・RM-38 のまま）．これで H の block と下流の port clock は同じ数え方で言い，SC-13a も `GapAccumulator` も変えない．Neon の第二の場面（origin の block は `lost` なし，gate が 0〜100 を閉じる）で出力が `lost`＝100 になるのは，欠落を見た後の閉じた範囲を省略と言わず跳び全体を欠落と数える今の SC-13a の決まりで，(d) と同じ形である．数えているのは出力の grid の origin より後の 100 で，再開の間の分を数にしてはいない．
- **Neon の案（SC-13a に一節を足し `GapAccumulator` を直す）を退けた理由．** (1) 食い違いの元の K-8 が RM-38・SC-18 と食い違ったまま残る（Opus m1 の言う H の節も要る）．(2) 参照 producer の code を変え，Q-A の「凍結前，code は変えない」を崩す．(3) 引き金を header の形（`GAP_BEFORE` で `lost` の無い最初の block）で取ると，H でない鎖も変わる．欠落の後の port clock の最初の block（跳び 0，同じ形）を受けた次の gate の出力は，今は `lost`＝跳びを持つが，一節を足すと数を失う．record の `estimate` で引けば範囲は狭まるが，欠落の数え方が clock の record に依るようになる．
- **test．** T12 を二つに分けた．(a) 偽の Provider の header を直に見る．(b) 下流の gate と decimator（参照 producer のまま）の port clock を見て，origin なら `lost` なし，origin の先なら出力の grid の跳び，origin から閉じた gate なら跳び全体であることを確かめる．
- **owner．** Q-A の記録「最初の block に `GAP_BEFORE`＋`RESTARTED`，`lost` なし」は，origin から始まる最初の block の話としてそのまま成り立つ．Q-A が退けた D「推定の `lost`」も書かない．よって Q-A の範囲の orchestrator の判断とし，着地で見せる一覧に入れた（`design.md` §13）．

### 10.3 凍結前の Kernel の変更の一覧の差（v4 → v5）

- 項目は K-1〜K-10，code，schema 3 本，test のままで，足したものも外したものも無い（SC-13a の一節は足さない）．
- 文が変わったもの：K-2（TM-13d が `estimate` を求める clock はすべて `register_estimated_sample_clock`），K-3（終わりは root の上で切り上げ，pass と round），K-6（登録は TM-13a どおり），K-7（引用を SC-13 に），K-8（origin から始まる最初の block だけ `lost` なし．`Full` で捨てた後は link が受けた最初の block が index を持つ）．
- code：`ClockEstimate` の serde の属性，schema の文になる doc comment（origin，stream の `ended_at`，port の origin の引用）．`GapAccumulator` は変えない．
- 段の分け方（K1・K2，H1，B1）と規模は変えない．

### 10.4 design.md の v4 からの変更

- 頭：状態を v5（step 0 を閉じた版）に．§1：Q-B の約束の形，v5 の直しの一行，owner に伝えること．§2.3 E14：Simulation の round．
- §4.1：lattice に丸めて幅に入れる（丸めない案は退けた）．§4.3：登録の行，欄が無い＝装置の数え．§4.4：約束の形と価値を正確に．§4.5：K-8 の数え方，順の (5) RM-38 の H の節，continuity の見え方．§4.6：送信の clock の登録．§4.7：`handoff.md:34`．
- §5.2：偽の Provider（`Full` で捨てる block，ratio 1000/3 の推定の clock），T9〜T13．
- §7.0・§7.1：K-2，K-3，K-6，K-7，K-8 の文，code の行．§7.2：`{}` と `null`．§7.3：serde の属性，doc comment，`follow` の登録，`GapAccumulator` は変えない．§7.5（新）：v4 からの差．
- §9：段 0 と K1．§10：MA-20 の行と，SC-13a・SC-18・RM-38 の行．§11：K-8 を採った行，Neon の案と丸めない案を退けた行．§12：TM-13b と TM-13a．§13：owner に伝えること，Q-A の範囲の改め，Q0 の記録の古い節，着地で見せるもの．付録：v5 で読んだ所．
- 末尾の owner の決定の表は変えていない．

### 10.5 確かめていないこと

- 何も build も実行もしていない．serde と schemars の振る舞い（欠けた `Option`，`default` の出方）は，今の schema と code を読んだ限り（T10 が実行で確かめる）．
- pass の途中の publish が X3xx でも `until` を越えるか（E14．INFERRED のまま）．
- 偽の Provider の T1〜T15 の実行と，H1・B1 の実機の事実（§8.7，§9.1 の INFERRED のまま）．
