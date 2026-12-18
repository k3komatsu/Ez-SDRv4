# 受信側の Replay step 0 — adversarial review（Fable）

- reviewer：Fable 5.2（`claude-fable-5-2`）．read-only．対象は `design.md`（2026-12-18 17:15），`main` `447e56ec`．
- 読んだもの：AGENTS §2/§3/§6/§9，`plan/phase8c/01-replay.md`（§1〜§11），spec 04（RS-6/8a），06（KC-46/46a/46b），07（RM-12/16/17/25/32/38/43），10（HD-6〜13），18（UR-13d/17），`cpp/replay.{h,cpp}`，`ezsdr-radio/src/{replay,rx_link}.rs`，`ezsdr-kernel` の `run.rs`・`ending.rs`・`stream/link.rs`，`session.py:736-746`，`ezsdr-server/src/catalogue.rs:306`，KL-60，bench 12-18，probe `cmd_rx_record`（`~/local_work/Ez-SDRv4-8c`），UHD 4.10 の `axis_replay.v`・`rfnoc_block_replay.v`・`radio_rx_core.v`・`replay_block_control.cpp`・`ddc_block_control.cpp`・`axis_data_to_chdr.v`（`/tmp/uhd410-src` と `/tmp/uhd_*` の写し）．
- 読んでいないもの：`multi_usrp_rfnoc.cpp` の rx chain，`dram_helper.cpp`，`chdr_rx_data_xport.cpp`（flow control），spec 02/03/09/16 の全文，`fake_replay.rs`，`provider/replay/*.rs`，bench 12-07/12-08 の生の行．何も動かしていない．
- 印：VERIFIED＝この review で source／spec を読んだ．INFERRED＝推論（決める bench か確認先を書く）．

## 0. 結論（先に）

**FAIL（このままでは RX-1 の brief に進めない）．** 形（Q1〜Q4：binding の opt-in，`samples`，store-and-forward）は崩れない．崩れるのは **Run の終わりの届け方**（Q5 とその前提，B1・B2）で，ここは owner に戻す．ほかは test plan と bench で詰められる Major．RX-0 の bench は項目を足して先に進めてよい．

## 1. draft を読む前に書いた failure scenario（照合つき）

| # | scenario | draft |
|---|---|---|
| F1 | record に時刻がない．前の segment の残り（Stop の後に遅れて着く packet）が次の record の先頭に入り，全 sample が黙ってずれる | 触れていない → M1 |
| F2 | 奇数 sample の packet が 64 bit word に詰められ，埋め草の sample が DRAM に入る | 全体の偶数だけ．末尾の packet は触れていない → M1 |
| F3 | 読み出しの再試行で，止めた chunk の残りの packet が次の chunk の頭に混ざる | 「吸い出し」だけ．検証なし → M3 |
| F4 | DRAM にあるのに host 側（link の drop）で失う | 「生の受信と同じ gap」と書いている → M2 |
| F5 | Run の終わり：誰が何を要るかを radio は知らない．5 s．consumer が回っていない | Q5．→ B1，B2 |
| F6 | T0 の segment が分け前いっぱい：低い rate で最初の capture が何分も来ない | 例に `stop()` を足しただけ → M4 |
| F7 | 2 channel が別々の radio：片方だけ late／overrun．報告に port がない | 短い方に合わせる，だけ → M6 |
| F8 | `samples` を host radio も受ける：UHD の host radio の実装はどの段か | 段の表にない → M5 |
| F9 | kill の後：上限つきの命令は低い rate で数百秒続く．KL-60 は open 自体が落ちる | (a)〜(d) は open の後 → Minor |
| F10 | 送信 Replay と同居：制御の往復（lease の refill）が読み出しで遅れる | R4 が RX-4 → M7 |

## 2. Blocking

### B1 Q5 の規則「待っている capture が頼んだ分だけ」は radio Provider に実装できない（前提が偽）

- **証拠（VERIFIED）**：capture の request は Sink 宛ての `UpdateParameter` で，Sink が自分の `ctx.actions` から読む（HD-6 `design/10-host-data-path.md:35`，HD-10 `:44`，HD-11 `:65`）．radio Provider に届く道はない．draft 自身が案 B2「capture の request を Kernel が上流の Provider に回す」を「Kernel の変更．Module どうしは Kernel の契約でだけ話す」で退けている（`design.md:149`）．Q5 の規則は B2 と同じ情報を要る．
- **HD-10 の主張も足りない（VERIFIED）**：「頼まれていない sample は Sink がどのみち捨てる」は capture Sink だけの性質（HD-10「there is no record everything mode」）．radio の受信 stream は `Block` link で Executor にもつながる（RM-38 `design/07-radio-model.md:405`，Phase 10 の Processor）．その consumer は全部を要り，「capture が頼んだ分」という概念を持たない．
- **最小の列**：Session，`start(at=t, samples=N)`，`request(n, at=t + 遅い位置)`，すぐ `close`．期待（Q5）は「その n だけ 4 s で読む」．実際は Provider は n も位置も知らないので，origin から順に読むしかなく，4 s で届かない位置の capture は partial になる．または Provider が Sink の状態を覗く道を作ることになり §3（Module-to-Module 依存なし）を破る．
- **言い切る**：Q5 は「Kernel を変えない」ことと「頼まれた分だけ」を同時には満たせない．owner の選択は次のどれか（§6 の 1）．(a) 何も知らずに **origin から順に 4 s** 読み，残りは tail の event（最小．遅い位置の capture は届かないと KL-61 に書く）．(b) RS-8a の Forward obligation（「the first Provider whose cleanup cannot finish in the default declares one」`design/04-run-and-session.md:153`）を freeze の前に今果たす（案 I．Kernel の追加）．(c) B2 を採る．推奨は (a)．

### B2 Run の終わりに流した block が consumer に届く，という前提が二つの道で成り立たない

draft §8.3 と §2.1 は「data thread が step 3 まで Sink を回すので（KC-46），stop の中で流した block は capture に届く」とする．

- **Simulation（INFERRED，spec から）**：KC-46 は「In a device-paced class」だけの規則（`design/06-kernel-coordinator.md:457`）．Simulation では `Provider::stop` の間に Sink を step する者がいない．既定の feed は `drop_oldest`，capacity 64（`crates/ezsdr-server/src/catalogue.rs:306`）．Mock が stop の中で流した block は **最後の 64 個だけ**残る（古い方から evict）．
- **KC-46b（VERIFIED，文）**：data thread 自身が終わりを頼んだとき（reaction，escalation，Lease の失効，step の失敗），**data thread が step 2 を自分で行う**（`:464`）．その間は Sink を回さない．実機でも同じく最後の 64 block だけになる．
- **これが主経路になる理由**：Spec の Run では T0 の segment は「`record_max_samples` か Run の終わり」まで切れない（`design.md:16`）．だから Spec の受信は **ほぼ全部が `Provider::stop` の中で届く**．S1（「全部．Run の終わりの読み出しで届く」）は Simulation では n が 64 block を超えると通らない．`sweep.py` の 10 000 sample は小さいので通るだけ．
- **見える結果**：capture は partial で，ContinuityMap に大きな `link_dropped`．`stats.rx_record_samples` は全部録れたと言う．DRAM にあったものを link で捨てている．
- **帰結**：§13「Kernel への影響：ない」は未証明．選択は §6 の 2．Kernel を変えないなら「Run の終わりの読み出しは保証しない」を契約にし，S1 の期待を「schedule の `Stop` を置いたとき全部」（S16b の形）に替えるのが最小．

## 3. Major

### M1 「真実は fullness」だけでは，時刻の合った record だと言えない

record は timestamp を持たない（`rfnoc_block_replay.v:246`）ので，sample i の時刻 `origin + i` は毎回の推論になる．fullness＝N はその証明にならない．

1. **残りの sample と overrun の組（INFERRED）**：領域は N × 4 byte ちょうど．record の先頭に前の流れの残り s sample が入ると，radio の最後の s sample が入らず Replay は tready を下げ（`axis_replay.v:20-26`），radio は `ERR_RX_OVERRUN` で閉じる（`radio_rx_core.v:580-592`）．fullness は N．draft は「全部」と分類し，s だけずれた sample に `origin + i` をつけて届ける．報告は「async 行に数えるだけ」（`design.md:183`）．→ 規則：(a) `record()` の後，origin の前に fullness＝0 を読む．(b) segment の間に record の報告（port なし，VERIFIED `replay_block_control.cpp:778-787`）が一つでもあれば，その装置で録っていた segment は「全部」にしない．
2. **静まりの判定が rate に合っていない（INFERRED）**：helper の「1 ms おきに二度同じ」（`dram_helper.cpp:57-68`）は upload 用．受信は packet 単位で着く（`axis_data_to_chdr.v:66` `SIDEBAND_AT_END = 1`：packet の終わりまで溜める）．1 996 sample の packet は 1 MS/s で 2 ms．Stop の後に 1 ms 間隔で読むと，最後の packet の前に「静まった」と読む．→ m を小さく読み，Stop を「短い」（overrun の tail）と誤分類する．待ちは `packet/rate + 余裕` の関数にして `ezsdr_radio` に置く（`x3xx::rx_wait_ticks` が同じ形を持つ，RM-17）．
3. **末尾の埋め草（VERIFIED は source，結果は INFERRED）**：Replay は入口の `tkeep` を使わない（`rfnoc_block_replay.v:242` `.m_in_axis_tkeep ()`）．word の半分しかない packet でも 1 word を書く．Stop（`radio_rx_core.v:570` `cmd_stop` は任意の word で EOB）と overrun の最後の packet は奇数になりうる．fullness はその word を数えるので，§6.3 の `[origin, origin + m)` の最後の 1 sample はごみ．→ 短い record は最後の 1 word を捨てる．
4. **途中の packet の偶数性**：Replay の入口は `atomic_item_size`＝word を宣言する（VERIFIED `replay_block_control.cpp:559-590`）．DDC はこれを扱う code を持たない（`ddc_block_control.cpp` に `atomic` は 0 件）．既定の forwarding で radio まで届くかは INFERRED．D > 1 で途中の packet が奇数なら record 全体が壊れる．R1 は onset だけでなく **中身**（連続 tone の位相が record 全体で切れないこと）を見る．
5. **Stop で m ＜ cut − origin**（host の時刻の見積りが装置より進んでいた）：draft の三分類（全部・短い・0）では overrun になる．Stop の cut は `min(cut, 録れた所)` と決めるか，別の分類を置く．

### M2 読み出しが drop-class の link を通る：DRAM にある sample を host 側で失う

- §3 の必要 2 は「record は host に触れないので host の負荷によらず無欠」．§6.5 は「data thread が遅れれば生の受信と同じく DropCarry の gap」．二つは両立しない（VERIFIED，draft の文）．Sink の link は必ず drop-class（SC-21 `design/02-stream-contract.md:241`）で，既定は `drop_oldest`/64．n141 では capture 二つで落ちる（KL-5）．読み出しを予算 800 MB/s で流せば同じ所で落ちる．**必要 2 は未証明**．
- 直し方（Kernel は変えない）：
  - `Block` link：`Full` の間は**待つ**（RM-38 の「読み捨て」を読み出しに使わない．sample は DRAM にあるので捨てる理由がない）．
  - `DropNewest`：refuse された block を進めずに出し直す．
  - `DropOldest`：Provider から見えない．`rx_readout_bytes_per_s` を「実物の capture Sink（memory と file，capture 二つ）が落とさない速さ」として R3 で測る．probe の `recv` の速さではない．
- 束（8b）：draft は「装置ごとに予算以下，別の装置は並ぶ」（§7.3）．RM-32 は「one link's bytes per second whatever `links` names」（`design/07-radio-model.md:362`）で radio 全体の和．読み出しの和も radio 全体で予算以下にしないと，RM-32 が守っている host の上限を読み出しが破る．
- KL-61 に「読み出し中の host の落ち」がない．

### M3 読み出しの chunk の枠を確かめていない．終わりの deadline に再試行が入っていない

- **列**：chunk k が timeout（host が 1 s 止まった）→ STOP → 「吸い出し」→ 読み直し．装置の SEP と socket に残った chunk k の packet が，吸い出しの後に着くと，読み直した chunk の頭として受け取られる．timestamp がないので気づかない（`design.md:191` が自分で「置き場所が分からない」と書く）．**結果：重なった／ずれた sample が正しい時刻つきで届く**（INFERRED，R9）．
- **安い守り**：再生命令に時刻を載せられ，最初の packet に入る（VERIFIED `axis_replay.v:48-50`）．chunk ごとに `time = origin + k` を載せ，受けた最初の packet の時刻と最後の EOB を照らす．合わない chunk は捨てて読み直す．
- **4 s と 5 s**：再試行 10 回 × `recv` の timeout と吸い出しは 4 s に入っていない．`recv` の timeout を残り時間で切る．step が 5 s で abandon された後（RS-8a「abandoned … the sequence continues」）も owner の thread が native の handle で `recv` していると，step 4 の cleanup／free と重なる．abandon の後の handle の持ち主を test plan に書く（8c の `closing.rs` と同じ扱いにする）．

### M4 T0 の segment（`samples` を省くと分け前いっぱい）が Session を壊す

- **列 1**：`with connect(...) as sdr: x = sdr.rx.capture(1000)`（host radio で一番普通の形），1 MS/s，1 ch．T0 の segment は 268 427 264 sample＝**268 s** 録ってから読み出す．Q4 の既定 timeout はそれに合わせて 4 分半を超える．二つ目の `capture` は，segment が終わって stream が止まっているので `CaptureTimeout`．理由は利用者に見えない．§4.2 の「binding だけ替えて動く（§59）」は Spec の短い capture にしか成り立たない．
- **列 2（draft の最小の例，INFERRED）**：`connect` が T0 の後に返ると，`stop()` は `[T0, cut)` を録った segment を作る．2 ch × 200 MS/s で 50 ms なら 80 MB．その読み出しが `start(at=after(0.1))` の ready を後ろへ動かす（S5）．`start_rx` は「never late」で event を出さない（RM-12）．`capture(n, at=t)` は t から始まらない．loopback の marker を t に合わせた実験は黙ってずれる．
- owner が決める（§6 の 3）．案：受信 Replay radio の Session は止まった状態で始める（T0 の segment を作らない）．または省いた `samples` の既定を時間で切る．少なくとも KL-61 に列 1 を書く．

### M5 `samples` を「どの radio でも受ける」実装の段がない

RX-1 は Radio Model と MockRadio，RX-3 は受信 Replay の owner．**UHD の host radio が `samples` を受ける段がない**．RX-1 が着くと Mock は `start_rx { samples }` を受け，X310 の host radio は受けない（か無視する）：Mock が実機より緩い．S17 は Mock でしか閉じない．さらに §6.4 は UR-17 の missed start を host radio の区切った segment に広げ，「cut が保留なら missed start ではない」を変える．受理済みの `uhd-rx` の状態機械の変更なので，自分の test plan（参照 model と乱数の列）が要る．→ RX-1 に UHD の host radio を入れるか，段を足す．

### M6 channel ごとの部分的な失敗の列がない

stream 命令は radio ごとに別々に出る（`probe:3162-3168`）．2 ch（slot A と B，または束の二台）で **片方だけ late**：port 0 は fullness が増え，port 1 は 0．報告には port がない．§6.4 は一つの port の話しかしない．必要な列：始まった方を止める → 静まりを待つ（M1-2）→ 両方を T1 から録り直す → `GAP_BEFORE`．「片方だけ Stop が確かめられない」（§4.3 の UR-21 の文）も同じで，もう一方の channel と stream の扱いが書かれていない．SC-14（validity は channel ごと）を「後で」にするなら，両方を切る規則を RM に一文で書く．

### M7 約束を支える証拠が足りない所

- **C API との同居（受信）**：B10 の probe は C++ の graph だけで rate を設定している（`cmd_rx_record` の `config_rx`）．Module は `uhd_usrp_set_rx_rate` を使う．draft も「読んでいない」と書く（付録）．DDC の出口が Replay のとき C API の rate と周波数が効くことは **INFERRED**．R1 を C API の道で行わなければ R1 は D > 1 を決めない．
- **§11.1 の「同じ sample から始まる」**：VERIFIED なのは D＝1，開いた直後の 3 回，C++ だけ．Stop・late・読み直しの後の segment は未測．
- **R4 を RX-0 へ**：必要 3 と S14 は「送信 Replay の lease の鎖＋受信の record＋読み出し」に懸かる．8c §7.2 は「毎回の poll による制御 link の負荷と 100 µs の refill の余裕」を未測と残している．読み出しが装置 → host を埋めると制御の応答が遅れ，lease の starvation（repeat が終わる）になりうる（INFERRED）．RX-1 で RM-32 の外と `plan_dram(1,1)` を約束する前に測る．
- **§6.6**「別の port は読み出しの間も録れる」：書き 800 MB/s＋読み 800 MB/s の同時は未測（B4 は読みだけ，B8 は host の受信）．
- **Q4**：client は binding の中身も capability も segment の残りも読まない（`python/ezsdr/session.py:741-746`，EA-18）．「RX-4 で確かめる」では遅い．道（server が既定を答える，など）を RX-1 の brief で示せなければ owner に戻す．

## 4. Minor

- **FFI の一覧が足りない**：今の `setup` は**全 port** の入口に upload streamer をつないで commit し（`cpp/replay.cpp:97-111`），arm がもう一度 commit する．受信 port の入口は DDC なので，`ezsdr_replay_open` は役（port ごとの tx/rx と slot）を受ける形に変わる．「足す関数は四つ」に open の変更が入っていない．「commit は一度」は今も二度．
- **KL-60**：落ちるのは open 自体（`KNOWN_LIMITATIONS.md:45`）．arm の (a)〜(d) は open が通った後の話で，KL-60 を減らす根拠にならない．kill の後，radio は上限まで録り続ける（1 MS/s で 268 s）．R7 は低い rate で open の失敗率を数える．
- **`num_samps = samples × D`**：268 427 264 × 200＝5.4 × 10^10．radio の word 数の register の幅を読んでいない（私も）．RX-2 で確かめる．
- **tail の event の時刻**：読み出しの後に過去の tick で出る．event の順の規則と当たらないかは見ていない（INFERRED）．
- **汎用性**：`rx_replay` は radio 全体の Bool．受信 channel が Replay の port より多い装置（X440 の一部）は全部 refuse になり，channel ごとの選択は後から鍵の型を広げることになる．binding の鍵なので freeze は縛らない．HackRF／bladeRF は refuse で済み，`samples` は host の cut で実装できる．塞ぐものは見つからなかった．
- **word と spc**：X4xx は `record_align_samples` が 2 でない（register から読むので可）．radio の spc ＞ 1 では `num_samps` と origin が spc の倍数である要（`radio_rx_core.v:500-512` の `align_samples`）．`ezsdr_radio` の関数に引数で入れておく．

## 5. 問われた点への短い答え

| 点 | 答え |
|---|---|
| 最初の sample の時刻 | D＝1 で VERIFIED（条件つき，M7）．毎 segment の保証はなく，M1 の二つの確認（origin 前の fullness＝0，報告なし）が要る．整数 tick と ClockDomain は守られる（装置の timestamp を読まない） |
| 届く sample の時刻 | `origin + i`．chunk の枠の確認がない（M3） |
| overrun | 前の部分＋tail は正しい形．末尾 1 word（M1-3）と，port のない報告の扱い（M1-1）を直す |
| back-pressure／読み出しの落ち | network は読み直しでよい．host の link の落ちは未解決（M2） |
| late start | 一つの port は UR-17 でよい．片方だけは未定義（M6） |
| Stop（record 中） | radio は任意の word で止まる（VERIFIED）．静まりの判定（M1-2）と m ＜ cut（M1-5） |
| Stop（読み出し中），abort | 妥当．abort は読み出しの STOP と吸い出しを含めて 5 s に入れる |
| Run の終わり | B1，B2 |
| device loss | 妥当（R8） |
| kill と次の open | Minor（KL-60） |
| FFI の持ち主 | 読み出し streamer を setup で作り teardown で放す，は 8c と同じ形で妥当．abandon の後（M3）と open の引数（Minor） |
| UR-13d | 零の再生を送信 port だけにするのは正しい（受信 port の出口は host）．役の順「送信が先」は `plan_dram` と合う |
| Mock ↔ X310 | Mock は遅く届ける向きで緩くない．緩いのは M5（host radio の `samples`）と，Mock が表さない読み出しの host 落ち（M2） |
| 共有する規則（`ezsdr-radio`） | draft の三つ（上限・偶数・port，`readout_ns`／`readout_free_at`，区切りの cut）に足す：fullness からの分類，静まりの待ち，短い record の末尾の切り方，読み直しの位置，Run の終わりの読む範囲 |
| 送信 Replay との同居 | port と分け前は VERIFIED（`replay.rs:60-78`．数は draft と合う）．帯域と制御の遅れは未測（M7） |
| RM-32 の外 | record は妥当．読み出しの和は radio 全体で（M2） |
| Kernel への影響 | 「ない」は未証明（B1，B2）．`samples` と capability は Vocabulary で済む（同意） |
| host radio の `samples` | 形は妥当．段がない（M5） |
| Q5 と HD-10 | 前提が偽（B1） |

## 6. owner が決めること（一つずつ）

1. **Q5 の差し替え**（B1）：(a) origin から順に 4 s．(b) Provider が cleanup の deadline を宣言する道を freeze の前に作る．(c) capture の request を Provider に回す．推奨 (a)．
2. **Run の終わりの読み出しを約束するか**（B2）：約束しない（Spec は schedule の `Stop`＋`duration` を必須の使い方にし，Simulation と KC-46b では最後の capacity 分しか届かないと KL-61 に書く）か，Kernel が step 2 の間も consumer を回すか．推奨は前者．
3. **受信 Replay radio の Session の T0 の segment**（M4）：作らない／既定を時間で切る／今のまま KL に書く．
4. **読み出し中の host の落ちの扱い**（M2）：`Block` は待つ，`DropNewest` は出し直す，`DropOldest` は実物の Sink で測った U_r．KL-61 に書く．
5. **Q4 の道**（M7）：client が値を知る方法を RX-1 の brief で示す．示せなければ「`timeout` を渡せ」と文で言う方に戻す．

## 7. bench（INFERRED を決めるもの）

| 項目 | 変えること |
|---|---|
| R1 | rate を **C API**（Module と同じ道）で設定．D＝2，4，20，200．onset に加えて**中身**（連続 tone の位相の切れ目 0）．10 GbE と 1 GbE（packet 長が違う） |
| R2 | そのまま．record の報告 0 も見る |
| R3 | probe の `recv` に加え，**Module と実物の capture Sink**（memory，file，capture 二つ，`drop_oldest`/64）で落ちない速さ．U_r はこちら |
| R4 | **RX-0 に前倒し**．送信の lease の鎖 200 MS/s の間に，別 port の record と読み出し．starvation 0，lease の refill の余裕 |
| R5 | 1 MS/s と 200 MS/s．fullness が最後に動いてから静まるまでの時間，最後の packet の奇偶，m と cut の差 |
| R6 | 二つの radio の片方だけを late にする．報告と fullness |
| R7 | 1 MS/s の record 中と読み出し中に kill．次の open の失敗率（KL-60 と同じ数え方） |
| R8 | そのまま |
| **R9（新）** | Stop の直後に `record()` し，origin の前の fullness を読む（0 か）．止めた読み出しの後の chunk の最初の packet の時刻（M3 の守りが効くか） |
| **R10（新）** | port 0 の読み出し（800 MB/s）の間に port 1 の record 200 MS/s．fullness と報告 |

## 8. 見ていないこと

`multi_usrp_rfnoc.cpp`，`dram_helper.cpp`，RX の flow control は読んでいない．B2 の Simulation の振る舞いと M1-1・M3 の列は spec と source からの推論で，動かして確かめていない．
