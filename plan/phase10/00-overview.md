# Phase 10 — Processor/Reactor の実行エンジンと最小の PDU 経路

| 状態 | 設計の決定は済み（owner 2026-12-05，P10-1〜P10-7 と Fable のレビューの後の 5 点）．段 A は済（2026-12-05，記録 `reviews/a-*`，gate `reviews/p10a-gate.json`）．段 B〜D1 は 2026-12-07 に #74 の後へ rebase して一つの commit で着地（記録 `reviews/{b,c,cp,cpp,cpp2,d1,land}-*`，gate `reviews/p10bd1-gate.json`）．D2 は 2026-12-08 に着地（記録 `reviews/d2-*`，gate `reviews/d2-gate.json`）．E は 2026-12-08 に済．F は 2026-12-09 に着地（記録 `reviews/f-*`）．G（出口の残り）は 2026-12-09 に着地（記録 `reviews/g-*`），出口の B10 は 2026-12-10 の bench で 40/40 PASS．**Gate X 受理**（owner 2026-12-11「Phase 10 は ok です」．出口は B10 を含めて済み）．Phase 8 と並行し，lane 2（worktree `~/local_work/Ez-SDRv4-p10`，branch `work/p10`）で進める（owner 2026-12-05） |
|---|---|

- 設計の草稿（AGENTS §9 step 0，Opus）：[01-design.md](01-design.md)．§8 の推奨のうち，P10-3，P10-4，P10-6 は下の表のとおり改めた．草稿の本文は直していない．決定はこの表と草稿の末尾の Orchestrator log．
- 設計の依頼文：[reviews/design-brief.md](reviews/design-brief.md)．Fable 5.2 の反論のレビュー：[reviews/fable-design.md](reviews/fable-design.md)（206k token，5.9 分）．
- Vision §67 の順：Phase 10 の後に全規則の確認，凍結のレビュー，v4.0 の凍結．Phase 10 は凍結の前に Kernel の型と schema を決める．

## 1. owner の決定（2026-12-05）

| # | 問い | 決定 |
|---|---|---|
| P10-1 | 汎用性の点検の判断1（update class `untimed`） | **取り下げ**．note 47 で radio の key はすべて `cold` になり，狭める key が無い．class は 4 つのまま．判断4（UC-6 の文言）は段 A で |
| P10-2 | Processor/Reactor を USRP の上で動かすか | **動かす**．native Executor を device-paced の class で KC-46 の 1 本の data thread に載せる（NX-4 を外す）．uhd-rx の thread と non-blocking の HostPool が装置の読みを独立に保つ．遅い data thread は link の gap と遅れた burst に現れる |
| P10-3 | 動的な送信内容（改めた） | component が作った waveform は上限のある一時の置き場に入れ，Provider が予約したら手放す．`inputs` には入れない．記録は policy `generated_waveforms: count \| hash \| keep`（既定 `count`：回数だけ．`hash`：BurstRecord に hash．`keep`：hash と artifact，hash で重複を除き，バイト数の上限，超えたら数える．送信は待たせない）．`waveform_len` は全 mode で BurstRecord に．link-fed TX は凍結の後 |
| P10-4 | budget（改めた） | 実機での実行時の検査だけ．step ごとに host 時間で測り，超えたら `PROCESSOR_DEADLINE_MISS`．simulation では課さない（R4，MA-39 の算術は取り下げ）．数え方は RS-34a のまま（行ごとに先頭 N 件，全件を数える）で，`EventSource::Component` を足す．payload は 16 byte に `elapsed`．Executor の Manifest の stats は作らない（N を超えた分の最大は残らない）．owner：受信が溢れなければ数回の miss は構わない |
| P10-5 | 率を変える Processor と間欠的な出力 | **許す**．SampleClock の持ち主を型に（Provider の stream か component の out port か）．gate で閉じた間は同じ SampleClock の gap で，新しい cause `Omitted`（OMITTED の flag．損失が優先：取りこぼしが混ざった gap は損失として報告し，隠さない）．`Omitted` だけの capture も `CaptureGap`（文で `Omitted` と `pieces` を案内し，間欠出力の取り方の例を足す）．間欠出力の capture は timeout を付けて使い，timeout の要求は取り消して後ろを詰まらせない |
| P10-6 | Session で component を動かすか（改めた） | **動かす**（B）．`connect(profile, …, session_spec={graph, inputs, policies, extensions})`：Spec の断片を Run の Spec に合流し hash に入れる（`graph=` ではない）．Kernel の部分（RS-12，RS-13，SB-22c）は凍結の前．Python の外部 process の Executor Module は凍結の後で，Phase 10 の出口で Module API がそれを妨げないことを確かめる |
| P10-7 | PDU と component の結果 | graph の中に留める．PDU の Sink，Python への受け渡し，component が宣言する event の種類は作らない．最初の外への出口は Phase 11 の TUN/TAP |
| F-1 | Session の component の Action が断られたとき（Fable B1） | **捨てて数え，event を出し，Session は続く**（NX-6 を改める）．step を失敗させるのは Executor の内部の誤りだけ |

owner の使い方の例（段 D の試験の筋書きに）：受信で信号を待つとき，timeout 付きの要求を常に数個待たせ，終わるか切れるたびに足す．フレームが二つの capture にまたがったら piece の SampleClock の時刻でつなぐ．

## 2. orchestrator が決めたもの（owner はどれでも覆せる）

- 草稿 §9 の O1〜O13．ただし O8 の payload は 16 byte（P10-4），O9 は P10-4 のとおり．
- Fable の指摘で採ったもの：B2 の損失優先の規則（OMITTED の flag，SC-10/13/20b/30/31 の文）；M1（data thread の先頭の詰まりは 5 s で Run を `Failed` にする：KL の文は段 B で owner に）；M2（EA-14 の子の既定の profile は親の Island を外す）；M5（component の SampleClock の規則：出力の origin は入力の origin の像，入力の domain が替われば出力の clock を閉じて新しく始める，入力の gap の後の `lost` は出力の tick で）；minor のすべて；凍結の前に要るもの 8 点（[reviews/fable-design.md](reviews/fable-design.md) の Pre-freeze must-haves）；試験の筋書き 11 本は各段の brief へ．

## 3. 段

各段は木を green のまま残す．risky な段は AGENTS §9 の手順 1〜8（試験計画を Sol）．

| 段 | 中身 | risky | #74 の着地を待つ |
|---|---|---|---|
| **A** 文言と小さな整理（**済** 2026-12-05） | P10-1 の取り下げの記録，UC-6 の文言，MA-22 の文と `EdgeKind::{Event, Action}` の削除，MA-28・Vision §15・§19・§32 の文，MA-30 の Ceiling，KC-2・KC-2a の「Phase 10」，MA-39・TM-15・§19 の budget の算術の取り下げ，spec 14 の範囲外の節，持ち越しの行の付け替え（P2-3 を閉じる），凍結の定義に「Kernel major なしで外せる拒否」の一覧（Fable must-have 6） | いいえ | いいえ |
| **B** 実機の class の native Executor と `PROCESSOR_DEADLINE_MISS`（**済** 2026-12-07） | NX-4 を外す，step ごとの測定，`EventSource::Component`，payload と schema，FakeDevice と手動の clock の rehearsal，`#[ignore]` の実機の試験（Phase 5 の responder が X310 の loopback で PING に PONG），遅い component の下の `submit`（Fable），KL-24 と新しい KL | はい | いいえ |
| **C** Executor が Action を適用する（**済** 2026-12-07） | 草稿 5.4 と Q2，NX-5〜NX-8，MA-24．C-4 で #135（Simulation の後始末の drain が consumer の起床で Run 時刻を進める）：coordinator が Executor と Sink の起床を持ち，RS-6 の手順 1 で取り消す（orchestrator 2026-12-05） | はい | いいえ |
| **C′** Session の component（Kernel）（**済** 2026-12-07） | RS-12・SB-22c の `session_spec`，NX-6 の改め（F-1），EA-14 の子の既定（M2）．`RunHandle` だけで試す | はい | いいえ |
| **C″** component 宛ての Session の Command と Emit（**済** 2026-12-07，C″-2 を含む） | Session から component への `Command`・`Emit` は受け付けで断り，Session は続く（NX-7 の改め．owner 2026-12-05） | いいえ | いいえ |
| **D1** PDU（**済** 2026-12-07．spec と KL の文は着地の時に） | `ezsdr.pdu.bytes`，SC-34，PDU の block に SC-12 の時刻の算術を当てない，`DropCarry.blocks` | はい | いいえ（D1 の型はどれも `schemas/server/` に届かない．`Gap.link_dropped` の説明文を変えるときだけ届く．orchestrator 2026-12-05，Haiku の下調べ） |
| **D2** SampleClock の持ち主と OMITTED（試験の計画は確定 2026-12-06，owner の OD6・OD14・OD7 は 01-design の log） | 型（TM-13a），M5 の規則，OMITTED の flag と SC の文，Python の `pieces` が新しい cause を受ける | はい | **はい**（`schemas/server/reply_frame.v1.json` が変わる） |
| **E** 動的な waveform（**済** 2026-12-08，記録 [reviews/e-dispositions.md](reviews/e-dispositions.md)．設計の方向は決定 2026-12-06：owner の Q1〜Q6・F-Q1〜F-Q6・E-Q1/E-Q2・OQ1/OQ2/OQ1′ は 01-design の log．sub-step S1〜S4 は branch `work/p10` に一つずつ commit） | component が作った waveform は `Dispatched` の文書の外の欄でバイトのまま運ぶ（D-c：他の Action に付けて来たら `ezsdr.input` で断る）．Kernel の上限は 1 GiB の一つの counter（RS-44b）．policy `generated_waveforms: count \| hash \| keep`（既定 `count`）と Manifest の `generated_waveforms { admitted, kept, not_kept }`，`BurstRecord.waveform_len`（全 mode）と `waveform_hash`（hash/keep と入力の waveform），両 Provider の `BurstOpen`（RS-44c）．`keep`（RS-44d）：Kernel の keep record（4096 個・4 GiB・256 MiB 未書き込み）と server の keeper の thread（`ezsdr-keeper`）．最終名 `generated-<m>.cf32` を `create_new` で作ってその場で書く（rename も `.part` もない．`m` は試行ごとに進み，欠番があり，既存の file は上書きせず，失敗時は自分が作った file だけを dev・inode で確かめて消す．OQ2）．Simulation の Run は書き手を待つが 1 回の待ちは 5 s まで（OQ1′）で，それを過ぎると keep をその Run では止める．end が要求された後は，待っていた submission は offer されずに解かれ，数は `not_kept` と step 5 の件数行に入る（client の disconnect と別 thread の end も待ちを解く．handle を取る client の呼び出しと Policy の反応は control thread の待ちを解かず，5 s の上限が解く）．server の keeper が Run をまたいで持つ未回答のバイトは 256 MiB まで（超えた offer は断る）．device-paced の Run は待たない．step 5 が最初の仕事（書き手の返事を待つ）を持つ．D-b：server は keeper の thread を join しない．文言は RS-44a〜RS-44d，MA-14/14a，KC-24/24a，EA-8a/13b/15，PO-11 ほか．KL-57（owner の文面，2026-12-08） | はい | **はい** |
| **F** Session の graph（server と Python）（**済** 2026-12-09，記録 [reviews/f-dispositions.md](reviews/f-dispositions.md)．sub-step F1〜F5 は branch `work/p10` に一つずつ commit．owner の Q1〜Q9 は dispositions に） | protocol と Python の `session_spec`，間欠出力の capture の timeout と取り消し，例 | はい | **はい** |
| **G** 出口の残り（**済** 2026-12-09．[監査](reviews/g-exit-audit.md)，[記録](reviews/g-dispositions.md)，P10-6 の[点検](reviews/g-p10-6-note.md)：凍結前の blocker なし） | A1 受け入れ試験の Reactor が PDU から PONG を生成する mode と Simulation の試験，A4 spec 14 の producer obligation，A5 データ thread の単位の規則と凍結の外せる拒否の一覧，A7 出口の確定，MA-20 の doc comment | いいえ | いいえ |

順：A → B → C → C′ → C″ → D1 → D2 → E → F → G．B と C は同じ crate（exec-native）なので順に．D2・E・F は #74 の着地の後．

**出口**（2026-12-09 に確定，owner の A7：下の六つと Fable の must-have 8 点を書いたとおりに採る）：§58 #9 の全部（detector → PDU → Reactor → 内容の変わる timed PONG を Simulation と FakeDevice で），§58 #12，§66 の reactive packet radio を simulation で，B の実機の試験，新しい schema が `schema_freeze` に入っていること，Module API が外部 process の Executor を妨げないことの確認（P10-6），Fable の must-have 8 点．

出口の B の実機の試験（P10-B10）は 2026-12-10 の bench で 40/40 PASS（[bench/2026-12-10-p10-b10](../../bench/2026-12-10-p10-b10/README.md)）．
- A1（owner）：「内容の変わる PONG」（#9，§66）は，Reactor が PDU から waveform を生成すること（E の経路）で，宣言した入力の選択だけでは足りない．受け入れ試験の Reactor に生成 mode と Simulation の試験を足す（段 G）．
- A2（owner）：B の実機の試験は，次の実機の日（8c-3 と同じ日）に，減衰器の確認の後で，着地した main で流し直す．それまで 4 点目は「実機待ち」．
- A3（orchestrator）：P10-6 の確認は，Opus の subagent が見直す書面の walk-through の note．
- A4（orchestrator）：Executor の決定性は spec 14 の producer obligation（Simulation の Run を受ける Executor は再現するか，prepare で断る）．descriptor に field を足さない（段 G）．
- A5（orchestrator）：Fable の must-have 2 は一つ目の案（データ thread の単位は Executor の instance という規則）．Island ごとの thread は凍結の外せる拒否の一覧に足す（段 G）．
- A6（orchestrator）：FakeDevice の #9 は，Action の deadline と，booking された位置の capture で足りる（時刻どおりの booking は単一 component の responder で検査済み）．
- Gate X（owner 2026-12-11）：Phase 10 を受理．段 A〜G は main に着地（G は `a3bb23b4`），出口の B10 は 2026-12-10 の bench で 40/40 PASS（[bench/2026-12-10-p10-b10](../../bench/2026-12-10-p10-b10/README.md)）．
