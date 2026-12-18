# 8c step 0：RFNoC Replay による送信の繰り返し（Replay radio）— 決めた設計

| 欄 | 値 |
|---|---|
| 状態 | **受理**（Gate X，owner 2026-12-17．8c-0〜8c-3 と #162 は main に着地，最後は `11277318`．8c で測らず他の段に回したものは §7.2 の「決める bench」の欄）．以下は step 0 の記録：**decided**（AGENTS §9 step 0）．draft は 2026-12-05（Opus，effort max），owner の決定は 2026-12-05・12-07・12-08，Fable 5.2 の review は 2026-12-05，probe の bench は 2026-12-07・12-07 夜・12-08．決定の記録は [01-replay-decisions.md](01-replay-decisions.md)（後の行が前の行に勝つ）．段の brief（step 1）はまだない．開いているもの：bench から owner が採る値（§12）．末尾の 11 項は 2026-12-08 にすべて決めた |
| 決定の一覧 | **D1**（owner 12-05）Replay は radio ごとの binding の opt-in（selector `replay`，既定 off）．Spec と Python は変わらない．**D2**（owner 12-05）Replay radio が受けるのは repeat と Stop だけで，`send` と switch は refuse．**D3**（owner 12-05）始まり ≥ 判定の時刻＋device lead＋⌈byte/U⌉．U は宣言する `radio.perf.tx_upload_bytes_per_s`（RM-35 の `UpperBound`）．repeat を呼ぶたびに upload する．**D4**（owner 12-05）Replay radio の送信は RM-32 に数えない（受信は数える）．**D5**（owner 12-05，同日に細かくし，12-08 に値）repeat は再開せずに終わる．原因は DRAM の underflow と lease の starvation の二つで，別々に記録する．lease は 1 s，深さ 2．**D6**（owner 12-05）装置の FFT は落とす．**D7**（orchestrator 12-05）「DDC/DUC rates」は何も足さない．**D8**（orchestrator 12-05）項目 24 は 8c ではない．**D9**（owner 12-05）受信側の Replay は 8c の次の段で，自分の step 0 を持つ．分け前の関数は受信を最初から数える．**D10**（owner 12-05）Module の code の前に probe の bench（済み）．**D11**（owner 12-05）規則は spec 07/09/18 に，KL は新しい項と KL-5・13・41・42 の改めで，文は着地のとき．**B1**（owner 12-05）lease の鎖で再生する．open で全 Replay port を STOP し，free の前に STOP を確かめる．**M1〜M5**（orchestrator 12-05，Fable を採る）Stop の上限を rate に合わせて伸ばす，短い波形の tiling，queue の満杯，発行の後の Stop と遅れ，port を先に数える．**RC1**（orchestrator 12-05，再点検）lease の STOP は UNDERFLOW で確かめ，それを Stop の終わりとして記録する．**B7**（owner 12-07）遅れは発行の前に late policy で決め，発行の後に分かった遅れはすぐ STOP して記録する．再生の命令は `at` の直前まで持つ．発行から `at` までの Stop は電波が出るので，記録して KL に書く．BURST policy の poke は落とす（orchestrator）．**#142**（owner 12-07）lease の STOP の後は毎回，予約した零の領域を時刻なし・EOB つきで再生する．**draft で決めたこと**（orchestrator 12-05）：分け方，ContentHash の再利用なし，key の名前，C++ の build，`BurstTracker` を通る記録，SC-29 の一文（§12） |
| 根拠 | Ez-SDR は `main` の `a16aabda`（行番号はこの commit）．UHD は v4.10.0.0 の source で，image `ghcr.io/k3komatsu/uhd:v4.10` の `/root/tmp/uhd-4.10.0.0` を写して読んだ．`UHD/<path>:<line>` は `https://github.com/EttusResearch/uhd/blob/v4.10.0.0/<path>#L<line>` を指す．probe の source は branch `work/8c` の `adcc5b89`（`plan/phase8c/tools/replay_probe/replay_probe.cpp`．`main` にはないので，以下 `probe:<line>` と書く）．bench は [2026-12-07-8c-probe](../../bench/2026-12-07-8c-probe/README.md)，[2026-12-07-evening](../../bench/2026-12-07-evening/README.md)，[2026-12-08-8c-b](../../bench/2026-12-08-8c-b/README.md)．draft，Fable の review，orchestrator の log は repo の外の `~/.cache/ezsdr-fixes/2026-12-05-8c/` にある |
| 範囲 | X3xx（X300/X310）の送信の繰り返しを装置の DRAM から流す radio（draft の「device-memory radio」．以下 Replay radio）．MockRadio と UHD Module の両方．受信側の Replay は次の段に回す（D9，§11）．FFT と DDC/DUC は何も足さず（D6，D7），項目 24 は扱わない（D8） |
| 印 | VERIFIED：source，文書，bench の記録を読んで確かめた（出典つき．bench は条件つき）．INFERRED：推論で，どの bench で決まるかを書く |

## 1. 決まった形（要約）

1. **Replay は binding の選択**（D1）．selector の `replay: true` で，その radio（一台の X3xx か 8b の束）の送信の繰り返しを装置の DRAM から流す．既定は off．Spec と Python は変わらない．SC-26 は，host の loop と device memory のどちらを使うかを Provider の選択とし，その制約を capability としている（`design/02-stream-contract.md:257`）．
2. **受けるのは repeat と Stop だけ**（D2）．`send`（有限の burst）と switch は受付で refuse する．
3. **始まりに upload の時間を足す**（D3）．波形は repeat を受けたときに upload し，repeat を呼ぶたびに upload し直す．最早の始まりは「判定の時刻＋device lead＋⌈byte/U⌉」．ただし B2 の記録はこの形に合わない（問い 1）．
4. **再生は lease の鎖**（B1，D5 の値）．一つの命令は，周期の整数倍で約 1 s の長さを持つ，EOB のない有限の再生命令である．これを二つ queue に積み，Module が一つ終わるごとに一つ足す．host が死んでも link が切れても，電波は約 2 s で止まる（12-08：kill の 1.68 s 後，cable を抜いた 1.47 s 後）．lease のない連続の再生は出さない（連続の再生は kill の後 15.8 s，cable を抜いている間ずっと出続けた）．
5. **Stop の確かめ方と #142**（RC1，#142）．lease の STOP の最後の packet は EOB を持たないので，radio は UNDERFLOW を報告する．その tick を Stop の終わりとして記録する．続けて，予約した零の領域を時刻なし・EOB つきで再生し，radio の burst を閉じる．閉じないと，同じ graph の次の時刻つきの再生が時刻を待たずに出る（2026-12-07 夜 5c/5d）．
6. **Stop の上限は rate に合わせて伸びる**（M1）．STOP は DRAM の読みを止めるだけで，ep0 の ingress buffer と play FIFO にある約 66 560 sample は出てしまう．候補は W(rate)＝10 ms＋66 560/rate で，B6 のすべての cell を覆う．定数は owner が bench から採る．宣言の形は問い 9 に，零の再生の分は問い 11 に残る．
7. **遅れと発行**（B7）．装置は過去の時刻の再生をすぐに出し，発行してしまった再生は STOP で取り消せない（B7）．そこで Module は，再生の命令を `at` の直前（issue lead）まで発行せずに持つ．遅れは発行の前に late policy で決める．発行の後に遅れが分かったら，すぐ STOP して，出てしまった区間を記録する．発行から `at` までの間の Stop では `at` から上限まで電波が出るので，記録して KL に書く．
8. **二つの終わり方**（D5）．DRAM の underflow（故障）でも lease の starvation（host が約 1 s より長く止まる）でも，repeat は再開せずに終わる．二つは別々に記録する．
9. **短い波形は DRAM の中で tiling する**（M2）．周期の倍数で K word 以上に並べる．tiling しない 2 sample の波形は，装置を電源の入れ直しまで追い込んだ（B3，NOFREE）．K は 4096 word で試した．
10. **分け前**（draft，M5，D9，#142）．Replay の port（X300 は 2）を先に数え，次に DRAM を Replay を使う channel の数で等分する（受信も最初から数える．8c では 0）．零の領域はその分け前から取る．
11. **RM-32 から外す**（D4）．2 × 200 MS/s が入る．B4 では 2 port・200 MS/s で 30 s × 15 と 300 s × 3 が lease でも underflow なく通った．
12. **Kernel の code は変えない**．SC-29 に一文だけ足す（§9）．C++ の薄い層は Rust が持つ．
13. **KL**（D11）．新しい KL-57 を足し，KL-5，KL-13，KL-16，KL-41，KL-42 を改める．KL-2 は 8c-3 の bench の後に決める．文は着地のときに書く（§10.5）．

## 2. 事実

### 2.1 Ez-SDR の今（`main` `a16aabda`，VERIFIED）

- **送信の繰り返しは host から流している**．UR-9 の表は `4 294 967 295, 1` で，理由は「repeat is streamed from host memory (UR-22)」（`design/18-uhd-radio.md:276`）．決定 U3（`:634`），UR-22（`:374`），Not in scope（`:7`），Deferred（`:957-959`）．
- **MockRadio**：`x3xx` は `268 435 456, 2`（「INFERRED: Replay's size and its 2-sample alignment」，`design/09-mock-radio.md:55`），`ideal` は `4 294 967 295, 1`（`:72`）．acceptance の比較は今この組だけを除いている（`crates/ezsdr-acceptance/tests/x3xx.rs:248`）．
- **規則の場所**（`design/07-radio-model.md`）：RM-4 の repeat の二つの key は instance-wide（`:68-69`）．RM-6 の TimingEnvelope は五つの `radio.timing.*`（`:87`）．RM-7 の perf は三つ（`:90`）．RM-12（`:143`）で `start_repeat` は `send_asap_and_flag`．RM-13 の拒否（`:145`）．RM-14 の device lead と判定の時刻（`:161`）．RM-15 の region（`:165`）．RM-16 の Stop の上限は B＝`s + tx_in_flight_ns` 以後の最初の sample＋5（`:178`）．RM-32（`:342`）．RM-35 の比較の規則（`:350`，表 `:353-362`）．RM-37 の switch（`:369`）．schema は `schemas/radio/envelope.v1.json`（`tx_in_flight_ns` は `:73`）．
- **event**：`radio.TX_UNDERFLOW` の payload は `{ cause: "starved" | "lost" }` で，`starved` は「host が遅れたので装置の sample が尽きた」，`lost` は「host と装置の間で失われた」（`:131`）．`TIME_ERROR` の `late_at_device` は「その burst は少なくとも一つの channel で何も出なかった」の意味（`:135`）．MockRadio は `TX_UNDERFLOW` を出さない（`:120`）．
- **Stream Contract**：SC-26（`design/02-stream-contract.md:257`），SC-27（`:259`），SC-29（`:263`：「every Provider — Mock and UHD alike — routes its transmit blocks through it」），SC-29a（`:265`）．`BurstTracker::on_block`（`crates/ezsdr-kernel/src/stream/burst.rs:296`），`BlockHeader.len: u32`（`crates/ezsdr-kernel/src/stream/block.rs:146`）．
- **MemoryDomain**：`MemoryDomainId` は SampleBlock が住む場所（`crates/ezsdr-kernel/src/id.rs:90-99`）．SC-6（`design/02-stream-contract.md:192`）．node の `memory_domains`（`crates/ezsdr-kernel/src/module_api.rs:464-467`）．radio には送信の port がない（RM-29，`design/07-radio-model.md:319`）．
- **帳簿と格子**：`TxBook` は `ezsdr_radio` にあり，両方の Provider が使う（`crates/ezsdr-radio/src/staging.rs:724`）．rate の格子は DDC/DUC の間引きから作り（`crates/ezsdr-radio/src/x3xx.rs:28-58`），送信の格子は `:75-83`（KL-40：1 MS/s から）．
- **FFI**：UHD とは C API だけでつながっている（UR-3，`design/18-uhd-radio.md:127`）．`build.rs` は C++ を compile しない（UR-35，`:625`）．
- **Python**：repeat，switch，aligned，next_at，stop の行（`design/16-easy-api.md:125-129`，EA-16 は `:114`）．capability を読む API はない（付録の検索で 0 件）．利用者は refusal と Manifest で制約を知る．
- **動機**：KL-5（`KNOWN_LIMITATIONS.md:45-51`），KL-13（`:167-172`）．2026-11-16 の bench では，host からの送信の 200 MS/s は bare UHD でも underflow した．SEP の ingress buffer は 256 KiB で，200 MS/s なら 0.33 ms 分（`bench/2026-11-16-stage4/README.md:17-18,36`）．owner の決定は「200 MS/s の連続の繰り返しは 8c の Replay で」（`plan/phase8/bench-results.md:468`）．
- **他の文書**：汎用性の点検 G17（`plan/maintenance/33-radio-generality.md:52,99`）．項目 24（`plan/phase8/52-phase8-end-review.md:339`，`plan/phase8/reviews/4b-reviews.md:113`）．#71 と 8c（`plan/phase8/50-remaining-work.md:104,130`）．Vision §6 の Kernel に入れないものの一覧に「RFNoC graph construction」と「Replay DRAM management」がある（`design/vision/01-purpose-and-core-boundary.md:226-227`）．

### 2.2 UHD 4.10 と X300 の既定 image

| 事実 | 印 | 出典 |
|---|---|---|
| X300/X310 の HG と XG の既定 image に `replay0` がある．2 port，`MEM_DATA_W` 64，`MEM_ADDR_W` 30（1 GiB） | VERIFIED．B1 で両盤とも Replay#0，2 port，1 GiB，8 B word，FFT なし | `UHD/fpga/usrp3/top/x300/x300_HG_rfnoc_image_core.yml:38-45`（`:42` が NUM_PORTS．XG は `:11-12` だけ違う） |
| Replay の入出力は ep4/ep5（data だけの SEP）と DRAM にだけ static につながる | VERIFIED | 同 `:27-34,55-63` |
| radio，DDC，DUC は static な鎖（ep0→duc0→radio0，radio0→ddc0→ep0/ep1）．FFT はない．したがって Replay→radio は SEP の間の動的な経路（graph の変更）になる | VERIFIED | `UHD/fpga/usrp3/top/x300/yaml_include/x3xx_radio_base.yml:33-61,70-95`．`UHD/host/lib/usrp/multi_usrp_rfnoc.cpp:2756-2786`（`_connect_tx_chain_with_replay`），v3 `v3/cpp/uhd_usrp/looptx_rfnoc_replay_block.cpp:172` |
| ep0 の ingress buffer は 32768（`buff_size`）．単位は 64 bit の CHDR word と読める：256 KiB＝sc16 の 65 536 sample | 値は VERIFIED．単位は INFERRED（2026-11-16 の 256 KiB と B6 の 1 MS/s で約 66 ms が合う） | `x3xx_radio_base.yml:13-17`，`bench/2026-11-16-stage4/README.md:36` |
| Replay の play FIFO は 512 word（`PLAY_FIFO_ADDR_WIDTH = MEM_COUNT_W+1`，`MEM_COUNT_W` = 8） | VERIFIED | `UHD/fpga/usrp3/lib/rfnoc/blocks/rfnoc_block_replay/axis_replay.v:195-201`，`rfnoc_block_replay.v:41,332-333` |
| memory と word の大きさは block の register から読む | VERIFIED（B1：1 GiB，8 B） | `UHD/host/lib/rfnoc/replay_block_control.cpp:97-100` |
| offset と大きさは word の倍数でないと例外になる．sc16 は 4 B なので，1 channel あたり 2 sample の倍数 | VERIFIED | `replay_block_control.cpp:680-682`（record），`:687-709,772-775`（play） |
| `play()` は `config_play` に命令を一つ続ける．時刻は最初の packet の header に入るだけで，block 自身は待たない | VERIFIED | `replay_block_control.cpp:254-271`，`UHD/host/include/uhd/rfnoc/replay_block_control.hpp:219-224`，`axis_replay.v:48-50` |
| 命令の種類：`NUM_SAMPS_AND_DONE` と `NUM_SAMPS_AND_MORE` はどちらも FINITE，`START_CONTINUOUS` は CONTINUOUS．`AND_MORE` には no-EOB の flag が付き，`stream_now` でなければ timed の flag が付く | VERIFIED | `replay_block_control.cpp:440-449,488-492,504-506`，mask は `:65-72` |
| 命令の FIFO は，命令ごとに base，size，timed，no_eob，follow，cmd，num_words，time を持つ（命令ごとに buffer を替えられる）．space の register は 6 bit で，driver は残りが 0 のとき `op_failed` を投げる | VERIFIED．段数 32 は INFERRED（`axi_fifo_short` は写していない） | `axis_replay.v:550-564,280`，`replay_block_control.cpp:451-461,508-517` |
| 読みは buffer の端を越えない（端までの残りしか読まない）．だから 1 word の buffer は 1 word ずつの transaction になる | VERIFIED | `axis_replay.v:926-928,1021-1023` |
| EOB：最後の word の `eob` は `last_trans & cmd_eob` で，`cmd_eob` は `~cmd_no_eob`．したがって no-EOB の命令の終わりにも，その再生中の STOP にも EOB は付かない．header の説明「last packet will always have the EOB flag set」（`:52-56`）は no-EOB の flag より古い | VERIFIED | `axis_replay.v:883,963-965,1096-1103,1127-1131` |
| STOP は全再生を止めて queue を捨て，いま行っている memory の読みを最後にする | VERIFIED | `replay_block_control.hpp:519-522`，`axis_replay.v:960-965` |
| radio：時刻つきの packet はその時刻まで持ち，時刻なしの packet はすぐ通す．遅れた packet は `ERR_TX_LATE_DATA` を出して `ST_POLICY_WAIT` に入り，packet の終わりまで捨てる．underrun は `ERR_TX_UNDERRUN` を出し，packet の間なら `ST_IDLE`，packet の中なら `ST_POLICY_WAIT` に入る．EOB には ACK を返す．既定の policy は PACKET | VERIFIED | `UHD/fpga/usrp3/lib/rfnoc/blocks/rfnoc_block_radio/radio_tx_core.v:337-357,359-375,399-410,106,116` |
| radio の送信の event は Replay で止まる（action の forwarding は DROP）．event は tick つきで 128 段の queue に入り，満杯なら古いものから捨てる．読めるのは C++ の `get_play_async_metadata` だけ | VERIFIED | `replay_block_control.cpp:117-123,82-83,789-806`（`:805` が `push_with_pop_on_full`），`:835-838,378-382` |
| C API に RFNoC の関数はない | VERIFIED | 付録の grep（0 件） |
| `uhd::device::make` は address の hash（`claimed` と `skip_*` を除いた key）で装置を cache し，`make_rfnoc_graph` は装置ごとに graph を一つにする．したがって C++ の `rfnoc_graph::make(args)` は，C API の `uhd_usrp_make` が開いた graph を受け取る | code は VERIFIED．並べて動くことは B9 で VERIFIED（後述） | `UHD/host/lib/device.cpp:36-59,212-216,219-224,226-241`，`UHD/host/lib/rfnoc/rfnoc_graph.cpp:1100-1123,1129-1138` |
| graph を作るとき，各 port を flush して reset する | code は VERIFIED．それで再生が止まることは INFERRED（12-08 の開き直しで `moving=0`） | `rfnoc_graph.cpp:984-999` |
| 帯域：Replay の memory port は 64 bit × 300 MHz＝2.4 GB/s，MIG の AXI は 256 bit × 150 MHz＝4.8 GB/s，CHDR は 64 bit × 187.5 MHz＝1.5 GB/s．200 MS/s の sc16 は 800 MB/s | clock と幅は VERIFIED．足りることは B3/B4 で VERIFIED（後述） | `UHD/fpga/usrp3/top/x300/x300_core.v:149,174,250,413,453,493`，`x300.v:270,1138-1139,1215-1216`，yml `:9` |
| memory の分け方：multi_usrp は block の **port 数**で割る（`mem_per_block / num_ports`）．v3 は**使う channel 数**で割る．draft の「v3 と multi_usrp は同じ」は誤り | VERIFIED | `multi_usrp_rfnoc.cpp:1857-1927`（`:1914-1918`），v3 `looptx_rfnoc_replay_block.cpp:374-377` |
| `streamer=replay_buffered`：文書は「adds latency and will likely not work at the highest streaming rates」と書く．C API は stream の args をそのまま渡す | VERIFIED | `UHD/host/docs/driver_usage/general.dox:207-217`，`configuration.dox:231-234`，`UHD/host/lib/usrp/usrp_c.cpp:21-34,273-288`．`rfnoc_tx_streamer_replay_buffered.cpp:43-190` は draft の引用（今回は読み直していない） |
| X300 の master clock は 184.32〜200 MHz | VERIFIED | `UHD/host/lib/usrp/x300/x300_defaults.hpp:30-33` |
| 既定 image で FFT block を持つものはない．Replay は X3xx，N300/N310/N320，X410 と X420 の各 image，X440 の X4_400/X4_1600 にあり，X440 の X4_200 と CG，E31x/E320 にはない | VERIFIED（`block_desc` の一覧） | 付録 |
| 履歴：Replay を既定 image へ，Replay による TX の buffering，4.10 で DRAM の helper | VERIFIED | `UHD/CHANGELOG:4,14-15,26-31,1539,2485,2488`，`UHD/host/lib/rfnoc/dram/dram_helper.cpp:29,286-288` |

### 2.3 v3（VERIFIED）

- v3 は Replay を送信にだけ使った：device `USRP_TX_LoopDRAM`（`v3/docs/v3/usrp.md:75-78`），`v3/cpp/uhd_usrp/looptx_rfnoc_replay_block.cpp`．元は UHD の例で（`:1`），使う channel 数で memory を等分し（`:374-377`），record（`:562-563`），`record_restart` から 250 ms の待ちを繰り返して空にし（`:579-593`），送って（`:613`）fullness を待ち（`:624-627`），時刻と繰り返しつきの `play`（`:654-656`）と `stop`（`:662-667`）を出す．D の側は `v3/source/device/uhd_rfnoc.d:21-40,125-132`．受信の Replay は「未対応」（`v3/changelog/v3.0.17.md:59,85`）．
- v3 は word の倍数を検めていない（byte 数は sample 数 × 4，`:562-563`）．奇数長は UHD の例外になる（INFERRED，code から）．

### 2.4 probe の bench（2026-12-07〜12-08，VERIFIED，条件つき）

共通の条件：X300 #1（OBX，slot A．12-08 の step 6 から slot B に UBX）と #2（UBX），UHD 4.10，FPGA 39.3，10 GbE，30 dB の loopback，送信は 1 GHz・gain 0 dB・振幅 0.5．probe の binary は各 session の `conditions.json` にある．送信の前に毎回 owner が減衰器を確かめた．

| 項目 | 結果 | 出典 |
|---|---|---|
| B1 | 両盤で Replay#0，2 port，1 GiB，8 B word，FFT なし．盤の移動の後（B1b）も PASS | `bench/2026-12-07-8c-probe/README.md:9`，`bench/2026-12-08-8c-b/README.md:22` |
| B9 | C API と C++ graph の同居：開く順 2 × 放す順 2 × 一台と二台の args で 8/8．play つき（一台）で 4/4．play の rate は C API の `uhd_usrp_set_tx_rate` で設定した（`probe:1943`） | `README.md:10,15`（12-07），`results/b9.jsonl` |
| B2 | §4.3 の表．どの試行も約 0.25 s の flush を含む | `results/b2.jsonl` |
| B3 | tiling しない長さ 2 は **NOFREE**（30 s に underflow 365 409，128 段の queue の満杯を 2 827 回の poll で見た，STOP の EOB ACK が失われ，#1 の電源を入れ直した）．4096 word に tiling すると，長さ 2，64，510，4096，full で continuous 15/15，lease（1 s，深さ 2）15/15．300 s では continuous 5/5，lease 5/5（1 port，12-07 夜） | `README.md:26-28`（12-07），`bench/2026-12-07-evening/README.md:9-10` |
| B4 | 2 port，200 MS/s，同じ五つの長さ，30 s × 3：continuous 15/15，lease 15/15（full は 0.671 s の命令で slack 666 ms）．300 s × 3：3/3，3/3．STOP→ACK は 84 987〜144 734 tick | `bench/2026-12-08-8c-b/README.md:25-28` |
| lease の深さ | 1 s で深さ 2〜5：12/12，slack は約 1.0，2.0，3.0，4.0 s，足す間隔は最大 1.305 s．0.1 s で深さ 2〜4 は FAIL（同じ process の 2・3 回目），深さ 5 は PASS．原因は #142（5c/5d） | `README.md:29-31`（12-07），evening `README.md:7-8,18-39` |
| B5 | 時刻つきの始まり：10 MS/s × 10 で，Replay も host の burst も onset − 頼んだ tick が 720 tick（3.6 µs） | `README.md:16-17`（12-07） |
| B6 | §4.8 の表（STOP→確認，rate ごとに 10 回） | `results/b6.jsonl` |
| B7 | late（50 ms 過去の play）：`TIME_ERROR` が 20 個，**発行の 0.39〜0.49 ms 後に電波**が出て STOP まで続いた．stop-before-at（`at` の 200 ms 前の STOP）：**`at` から約 6.5 ms 電波**が出て，EOB ACK は `at` の 6.6〜7.0 ms 後．BURST policy を書いても同じ．どれも 10 MS/s，continuous，3 回 | `README.md:18-20`（12-07），`results/b7.jsonl`，`probe:1678,1694-1695`（rate の既定は 10 MS/s，mode の既定は continuous） |
| B7 two-port-lead | 二つの port を同じ `at` で：lead 50，20，10，5，2，1 ms × 3 で late の event なし（event だけ．RF は見ていない．10 MS/s，continuous） | `bench/2026-12-08-8c-b/README.md:23` |
| B8 | 200 MS/s の受信 30 s を再生，upload，その両方の横で：3/3 PASS（overflow 0，gap 0，その間に 64 MiB の upload が 72〜73 回終わった） | `README.md:24`（12-07） |
| B10 | 受信の record 200 MS/s，1 と 2 port：PASS（4 194 304 sample）．marker の onset は Replay 経由でも host でも 200 331〜200 332（12-07，slot A）．盤の移動の後，2 port で 200 342 と 200 306（3 回とも同じ） | `README.md:11,21`（12-07），`bench/2026-12-08-8c-b/README.md:24,36` |
| 5c/5d | lease を STOP で終えると，同じ graph の次の時刻つきの再生は時刻を待たない．graph を作り直す（R）か，STOP の後に時刻なし・EOB つきの短い再生をする（K，K1）と直る | evening `README.md:18-39` |
| step 4 | 10 MS/s，4096 に tiling：kill は continuous で 15.83 s，lease で 1.68 s．cable を抜くと continuous は 62.01 s（抜いていた 44.28 s＋挿し直してから 17.74 s），lease は 1.47 s．開き直すとどれも `moving=0`．host は link が切れても `alive … underflow=0` を出し続けた | `bench/2026-12-08-8c-b/README.md:9-16,32-38` |

## 3. 利用者に見える契約（8c の後）

### 3.1 Replay radio でできること

- **選び方**：BindingProfile の UHD の selector と，MockRadio `x3xx` の selector に `"replay": true` を書く．radio ごとで，既定は off．Spec と Python は変わらない（EA-18：package は binding の中身を名指さない）．
- **repeat**：`tx.repeat(x, at)` と Spec の `TxBurst { repeat: true }` は，受け取ったときに波形を channel の分け前へ upload する（短い波形は §4.11 の tiling をする）．`at`（なければ radio が許す最初の時刻）から，`target + w·L` の通りに切れ目なく流す（SC-26）．終わるのは Stop，Run の終わり，§4.9 の終わり方のどれか．再生中，host は lease の命令を足すほかは何も送らない．repeat を呼ぶたびに upload し直す（D3）．
- **最早の始まり**：判定の時刻＋device lead＋upload の時間（D3．U の形は問い 1）．それより早い `at` は late policy に従う．`repeat` は `send_asap` なので後ろへ動き，`TIME_ERROR { send_asap }` が出る．Spec の `drop` なら落ちる．`aligned(at)` の中で upload の長い stream だけが動けば揃わず，`TIME_ERROR` がそれを告げる．
- **二つの channel**（一つの stream）：二つの Replay port に同じ `at` で始める（B7 two-port-lead：10 MS/s で lead 1 ms まで late なし．二つの port の RF の揃いは測っていない，INFERRED）．
- **2 × 200 MS/s**：RM-32 に数えないので admission を通る（D4）．
- **Stop**：止まる．記録の終わりは，装置が報告した tick（lease の STOP では UNDERFLOW の tick，RC1）で，上限 B(rate) の内に入る（M1）．upload 中の Stop と，再生の命令を発行する前の Stop は，電波を出さずに取り消される（RM-16 の `rejected` に記録され，`COMMAND_REJECTED` は出ない）．

### 3.2 できないことと帰結

- **refuse**（`radio.COMMAND_REJECTED`，Python では `Rejected`，受付で）：`send`（有限の burst），switch，`repeat_max_samples` を超える長さ（分け前から零の領域を引いたもの，§4.4），2 の倍数でない長さ，流れている stream への二つ目の repeat（今と同じ）．
- **混ぜられない**：一つの radio の中で host の送信と Replay（radio ごとの選択）．
- **開くとき**：image に Replay がない装置は open（prepare か arm）で refuse する．
- **host が死ぬか link が切れたとき**：電波は約 2 s 出続けてから止まる（lease 1 s × 深さ 2）．lease のない連続の再生は提供しない（B1，D5 の値）．周期が 1 s より長い波形では，電波は最大で約 2 × 周期になり「約 2 s」が成り立たない（問い 2）．
- **host が止まったとき**：約 1 s（深さ −1 の lease 分．§4.5）より長く止まると repeat は終わる（starvation，D5）．
- **発行から `at` までの Stop**（issue lead の窓）：`at` から上限 B(rate) まで電波が出る（B7）．記録し，KL に書く．
- **Stop の後**：装置は最大 W(rate) の間電波を出す（候補の値で 1 MS/s なら約 77 ms，200 MS/s なら約 10.3 ms．M1）．
- **発行の後に遅れが分かったとき**：違う時刻に電波が出て（B7 late），Module がすぐ STOP するまで続く．その区間を記録する（B7）．

### 3.3 host radio（既定）

今のまま．繰り返しの制約は両方の Provider とも `4 294 967 295 / 1` に揃う．MockRadio の `x3xx` は `268 435 456 / 2` から緩むが，これは UHD の host の道に合わせるため．

### 3.4 Manifest

- profile に selector の `replay`．envelope に capability（`repeat_max`，`align`，U，Replay radio の in-flight の形）．
- repeat ごとに次を書く：波形の hash，tiling した後の byte 数，upload の時間（host monotonic），再生の命令の発行の時刻と tick，終わりの tick と理由（Stop，DRAM の underflow，starvation，発行の後の遅れ，喪失），Replay の queue の生の code．`BurstRecord` は `BurstTracker` から作る（SC-29，§9）．

### 3.5 DDC/DUC と FFT

DDC/DUC に新しいものはない．rate は今の格子のまま（RM-8，RM-29）．装置の FFT はない（D6）．FFT は host で行い（Phase 10 の Processor），FFT block を持つ自前の image は `extensions.uhd.rfnoc.*` の後の仕事とする（Vision §64）．

## 4. 決定と退けた案

### 4.1 D1：Replay を選ぶ場所（owner，2026-12-05）

| 案 | 判断 | 理由 |
|---|---|---|
| **A. binding，radio ごとの opt-in**（selector `replay`，既定 off） | **採る** | SC-26 がそう決めている．channel の送信の源は graph で決まり，Run の間は変えられない．radio ごとなら capability は instance-wide のままで，upload が同じ装置の host の送信 stream と link を取り合わない |
| B. Provider が burst ごとに自動で選ぶ | 退ける | 源を切り替えるには Run の途中で graph を繋ぎ直して commit し，streamer を作り直すことになる（UR-13 の lifecycle）．同じ Spec が波形の長さで振る舞いを変える．Mock も同じ規則を持たねばならない |
| C. 意図として Spec か Action に書く（`device_memory=True`） | 退ける | 仕組みは Provider のもの（SC-26，Vision §8，§10，§20）．Provider をまたぐと Spec が動かなくなる |
| D. channel ごとの opt-in | 8c では退ける | RM-4 の二つの key を channel ごとに移すことになる．同じ装置で upload と host の送信 stream が link を取り合う |
| E. X3xx の送信を全部 DRAM 経由にする | 8c では退ける | 有限の burst ごとに upload と再生の命令の費用がかかる．join には命令をつなぐ仕組みが要る．bench で確かめた KL-36〜45 の規則を，測っていない規則に替えることになる．長い目の単純化として見直す価値はある |
| F. `streamer=replay_buffered` を C API から使う | 退ける | 文書が最高の rate では動かないと書いている．event は C++ の queue にしか来ないので UR-28 の対応が消える．host から流し続けるので KL-13 も残る |
| G. 何もしない | 退ける | owner の 2026-11-16 の決定 |

### 4.2 D2：Replay radio が受けるもの（owner，2026-12-05）

| 案 | 判断 | 理由 |
|---|---|---|
| **A. repeat と Stop だけ．`send` と switch は refuse** | **採る** | 動機（連続の繰り返し）を最も少ない規則で満たす |
| B. 有限の burst も足す | 後で | 仕組みは VERIFIED（`NUM_SAMPS_AND_DONE`）．RM-15 の join の規則を radio の種類で分け，burst ごとの upload の項が要る |
| C. switch も足す | 後で | 命令ごとの base と size（`axis_replay.v:550-564`）で切れ目なく替えられる（lease の鎖がその土台になる）．旧と新の波形が同時に DRAM に要り，RM-37 の境界に upload の項が入る |

### 4.3 D3：upload と始まりの時刻（owner，2026-12-05）

**決定**：Replay radio の repeat は受け取ったときに upload する．始まり ≥ 判定の時刻＋device lead＋⌈byte/U⌉．U は宣言する `radio.perf.tx_upload_bytes_per_s` で，RM-35 では `UpperBound`（宣言 ≤ 測った値）．U は link の速さごとに宣言する（10 GbE / 1 GbE．RM-32 が `link_gbps` を読むのと同じ，orchestrator が足した）．repeat を呼ぶたびに upload し，一つの repeat の中では Stop まで DRAM の写しを流す．実際の upload が宣言より遅ければ，発行の時の遅れ（RM-14 の dispatch）として late policy で扱う（§4.7）．両方の Provider が `ezsdr_radio` の同じ純関数を呼ぶ．byte 数は装置に書く sc16 の byte で，tiling の後の値を channel について足す（§4.11．8c-1 の brief で決める）．

**B2 の記録**（#1，10 GbE，10 回ずつ．`bench/2026-12-07-8c-probe/results/b2.jsonl` の行から計算．MB は 10^6 B）：

| 大きさ | 1 port の中央値（全体） | flush を除いた中央値（最小） | 2 port 同時の port ごと（全体 / flush を除く） |
|---|---|---|---|
| 4 MiB | 16.0 MB/s | 381（350） | 16.0 / 350（最小 323） |
| 64 MiB | 161.8 | 408（402） | 155.8 / 372 |
| 512 MiB | 343.5 | 409（407） | 324.7 / 382 |
| 1 GiB | 373.4 | 409（409） | — |

- #2 も同じ（16.0，161.9，342.9，373.1 MB/s．flush を除くと 381〜409）．
- 2 port を順に行えば port ごとに同じ値．同時なら 512 MiB で合計約 645 MB/s．
- port 0 が 200 MS/s で再生している間の port 1 への 64 MiB の upload は 160.9 / 160.4 MB/s（flush を除くと約 400）で，port 0 に event は出なかった．
- **どの試行も，変換・送り・待ちの外で 0.249〜0.252 s を使っている**．これは probe の flush の輪（`probe:757-767`）で，`record_restart` の後，来ない fullness を 250 ms 待つ．v3 も同じ輪を持つ（`looptx_rfnoc_replay_block.cpp:579-593`）．probe の判定の規則「U は大きさと同時性をまたいだ最小の中央値」は 16.0 MB/s を与える．
- 測ったのは 10 GbE だけで，一度に一台だけ．orchestrator が足した「二台に同時に upload」と 1 GbE は測っていない．Module の道（変換，送り）を通した値も測っていない（Fable の minor：本物の道で測る）．

U をこの形のまま 16 MB/s と宣言すると，1 GiB は 67 s と宣言される（実測 2.9 s）．D3 の形と記録の食い違いは問い 1 に残す．

**退けた案**：B（先に積む verb `radio.load`．DRAM の lifecycle が Vocabulary に入る）．C（Mock は upload を無視．Mock が緩くなる）．D（ContentHash で DRAM の波形を再利用．8c ではしない．draft の決定）．

### 4.4 DRAM の分け前（draft の決定，M5，D9，#142）

**決定**：

1. **port を先に数える**（M5）．Replay を使う channel は一つずつ Replay の port を取る．装置の port 数（X300 は `NUM_PORTS` 2，`x300_HG_rfnoc_image_core.yml:42`）を超える layout は refuse する．8c では送信だけなので X300 では超えない（送信の channel は二つまで）．受信の段で効く（Fable の列 6）．
2. **byte は使う channel の数で等分する**（draft の決定）．数えるのは，その装置で Replay を使う channel（8c の送信では Replay radio の送信の channel 全部．D1 により一台の中で混ざらないので，draft の言う「layout の送信 channel 数」と同じ数になる）．受信は最初から数える（D9．8c では 0）．word に切り下げる．
3. **零の領域はその分け前から取る**（#142．大きさは問い 5）．
4. 値（8c，1 GiB）：1 channel で分け前 268 435 456 sample，2 channel で 134 217 728 sample．`repeat_max_samples` はそこから零の領域を引いた値になる（零の領域を 8192 sample とすると 268 427 264 と 134 209 536）．`repeat_align_samples` は 2．

**直したこと**：draft は「v3 と multi_usrp と同じ」と書いたが，multi_usrp は block の port 数で割る（`multi_usrp_rfnoc.cpp:1914-1918`．1 channel でも 512 MiB）．決めた数え方は v3 と同じで（`looptx_rfnoc_replay_block.cpp:374-377`），multi_usrp とは違う．

**退けた案**：selector で channel ごとに大きさを書く．Kernel の資源や `MemoryDomain` にする（§6 の禁止で，SampleBlock はそこに住まない）．

### 4.5 B1：lease の鎖（owner 2026-12-05，値は 2026-12-08）

**決定**：Replay radio の repeat を，EOB のない有限の再生命令（`NUM_SAMPS_AND_MORE`）の鎖で流す．

- 一つの命令の長さは，周期 L の整数倍で約 1 s．probe は `round(1 s × rate / L)` 回（最低 1 回）とした（`probe:111-116`）．命令の終わりと次の命令の始まりは周期の境に当たる（`probe:117`）ので，tiling した buffer の途中で次の命令が base から始まっても波形は続く（命令ごとの base は `axis_replay.v:885`．B3/B4 が見たのは underflow がないことで，境での波形の位相の続きは RF で見ていない：INFERRED）．
- 最初の命令だけが時刻つきで，残りは時刻なし．queue には二つを積む（深さ 2）．一つ終わるごとに Module が一つ足す．
- **open のときに全 Replay port を STOP する．free の前に STOP を確かめる**（確かめ方は §4.6 と問い 8）．
- **Mock は lease を model しない**．利用者の規則（切れ目のない再生，rate に合わせた Stop の上限）は同じ純関数から得る．host の負荷による underflow を今 model していないのと同じ扱い．
- **利用者に見える帰結**：host が死ぬか link が切れたとき，電波は約 2 s で止まる．host が止まってよい長さは約 1 s で，これを超えると starvation で repeat が終わる．slack，つまり足すときに queue に残る再生の時間は，深さを d として約 (d − 1) × lease（12-07：深さ 2〜5 で約 1，2，3，4 s，最小 994 ms）．host の死の後の電波は最大で約 d × lease（12-08：1.68 s，1.47 s）．

**証拠**（VERIFIED，条件つき）：

- 切れ目：1 s の lease で 200 MS/s の 30 s × 15 と 300 s × 5（1 port），30 s × 15 と 300 s × 3（2 port）に，underflow も starvation もなかった（§2.4 B3，B4）．
- 足す間隔は最大 1.305 s．
- host の死と link の喪失：§2.4 step 4（10 MS/s，各 1 回．host の負荷は記録していない）．
- link が切れたことに host は気づかなかった（`alive … underflow=0`）．p2 では link が落ちてから lease の命令が一つも足されず，電波は 1.47 s 後に止まった．

**退けた案**：

| 案 | 判断 | 理由 |
|---|---|---|
| B. 連続の再生（`START_CONTINUOUS`）＋KL＋open の STOP＋free の前の確認 | 退ける（owner 12-05．bench で裏づけた） | host が死ぬと止まらない．12-08：kill の後 15.8 s（次の process が開くまで），cable を抜いた 44.3 s の間ずっとと，挿し直してから 17.7 s．B1 にあった「B3 が境に切れ目を見せたら B に戻る」は，B3/B4 に切れ目がなかったので使わない |
| 0.1 s × 2 | 退ける（owner 12-08） | 長い試行を測っていない．先に cell ごと 10 回以上の sweep が要る．12-07 の 0.1 s の失敗は #142 だった（5c/5d） |
| 深さ 3 以上 | 退ける（owner 12-08） | 一段ごとに host の死の後の電波が 1 s 延びる |

### 4.6 Stop：lease の STOP，UNDERFLOW による確認，零の EOB 再生（RC1，#142）

**決定**：

1. **STOP**：Stop を受けたら，その stream の Replay port に STOP を出す．Replay は queue を捨て，いま行っている memory の読みを最後にする（`replay_block_control.hpp:519-522`，`axis_replay.v:960-965`）．lease の命令は no-EOB なので，最後の packet に EOB は付かない（`axis_replay.v:883,1102,1131`）．radio は underrun を報告する（`radio_tx_core.v:361-370`）．
2. **確認と記録**（RC1，orchestrator 12-05）：その channel の UNDERFLOW で，tick が STOP の前に読んだ装置の tick 以上のものを Stop の確認とし，その tick を Stop の終わりとして記録する．run の underflow の event にはしない．Manifest には生の code を残す．UNDERFLOW の tick は radio の sample が尽きた瞬間なので，電波の終わりと一致する（`radio_tx_core.v:361-367`．VERIFIED は source だけで，B6 は RF を見ていない）．
3. **零の EOB 再生**（#142，owner 12-07）：lease の STOP の後は毎回，その port の分け前に予約した零の小さな領域を，時刻なし・EOB つき（`NUM_SAMPS_AND_DONE`）で再生する．これで radio の burst が閉じ，後の時刻つきの再生が時刻を守る．FakeDevice と Mock の rehearsal でこの列を固める（Mock の範囲は問い 6）．次の bench では，STOP → 零の EOB 再生 → 時刻つきの再生が時刻どおりに始まることを確かめる．

**#142 の証拠**：

- 同じ graph で lease を STOP で終えると，次の再生の時刻つきの最初の命令は時刻を待たない．装置は最初の d 個の命令を発行の時から流し，queue は発行から d 命令の後に乾く（evening 5c/5d：C，W，G，D，L で再現．1 s の lease でも，`--start-in 2.0` で時刻を失った）．
- graph を作り直す（R）か，STOP の後に時刻なし・EOB つきの短い再生をする（K，K1）と直る．K/K1 の短い再生は，**零の領域ではなく今の波形の buffer の 8192 sample** だった．`config_play` を替えずに `issue_stream_cmd` を出し，STOP の確認と drain の後に出している（`probe:1034-1049,1484-1486`）．毎回 EOB ACK が一つ返った（VERIFIED，X300 #1，200 MS/s，同じ process で 3 回）．
- 仕組みは INFERRED．radio が packet の途中の underrun で `ST_POLICY_WAIT` に入り（`radio_tx_core.v:370`），次の再生の最初の packet（時刻を持つもの）を古い packet の残りとして捨て（`:399-410`），時刻のない後続をすぐ流す，と読む．ただし Replay 自身は STOP の最後の word に `tlast` を付ける（`axis_replay.v:1096-1103,1127-1131`）．packet の途中で切れるのは SEP か DUC の側と見る（読んでいない）．
- 零の領域でも同じに閉じることは INFERRED（FPGA は中身を見ない）．領域は一つの packet より長くなければならない．`ST_POLICY_WAIT` が最初の packet を tlast まで捨てるので，packet が一つだけだと EOB ごと捨てられうる（INFERRED．再生の packet の大きさの既定値は読んでいない）．

**退けた案**（owner 12-07）：

| 案 | 理由 |
|---|---|
| Stop ごとに graph を作り直す | 秒の単位でかかる（B2 の OPEN の `make_ms` は 2 185 ms，`results/b2.jsonl`） |
| 最後の lease 命令に EOB を付ける | Stop が最大で一つの lease 分遅れる |
| 連続の再生に戻す | host が死ぬと出続ける（§4.5） |

lease の鎖（B1＝A）は変えない．

### 4.7 遅れと発行の保留（B7，owner 2026-12-07）

**事実**（B7．10 MS/s，continuous，3 回ずつ）：

- 過去の時刻に頼んだ再生は拒まれず，発行の 0.39〜0.49 ms 後に電波が出た．時刻つきの最初の packet は捨てられ，時刻のない後続はすぐ出る（`radio_tx_core.v:341,348-355`）．
- 開始の前に出した STOP は時刻つきの再生を取り消さず，`at` から約 6.5 ms 電波が出た．buffer に入った分が出たと読める．
- BURST policy でも変わらない．

装置に遅れや取り消しを任せてはいけない．

**決定**：

1. **遅れ**：`at` − lead がもう過ぎた再生は，発行する前に late policy で決める（host の burst と同じ．`repeat` の `send_asap` は動かして `TIME_ERROR { send_asap }`，Spec の `drop` は落とす）．upload が宣言より遅かった場合（S13）もここに入る．発行の後に分かった遅れ（race）は，すぐ STOP して，出てしまった区間を Manifest に記録する．その event の意味は問い 10．
2. **発行の保留**：Module は再生の命令を `at` の直前まで持ち，issue lead（bench から決める内部の値）だけ前に発行する．
   - 発行の前の Stop は，host の中で取り消すだけで電波は出ない．
   - 発行から `at` までの Stop は，`at` から rate に合わせた Stop の上限まで電波が出る．記録し，KNOWN_LIMITATIONS に書く．
3. **BURST policy の poke（M4/A3）は落とす**（orchestrator 12-07）．bench で効かなかったので，radio の policy は UHD の既定の PACKET のままにする．

**issue lead の証拠**：二つの port を同じ `at` で始め，lead 1 ms まで late の event がなかった（12-08 B7 two-port-lead．10 MS/s，continuous，event だけ）．他の rate では測っていない．AGENTS §9 の bench の値の規則により，他の rate に使う前に sweep の計画が要る．device lead（2 ms）と W0（10 ms）との関係は問い 7．

**退けた案**：

- 受け取ったらすぐ発行する（draft）：発行の後の Stop は取り消せない．
- 遅れた再生を装置に任せる：過去の時刻の再生はすぐ出る．
- BURST policy の poke（M4/A3）：効かなかった．

### 4.8 Stop の上限（M1，orchestrator 2026-12-05．定数は owner）

**決定**（M1 を採る）：Replay radio の in-flight の窓は，装置に溜まる sample 数 ÷ rate の純関数とする．両方の Provider（Mock と UHD Module の Replay radio）が同じ関数を使う．host radio の W（`tx_in_flight_ns` 10 ms）は変えない．host radio では Module が先渡しを W までに抑えるからで，Replay は back-pressure の許す限り先に読む．

**理由**：STOP が止めるのは memory の読みだけで（`axis_replay.v:963-965`），ep0 の ingress buffer（65 536 sample）と play FIFO（512 word＝1 024 sample）の中身は出てしまう（§2.2）．これは draft の「上限 B はそのまま」（W＝10 ms）を覆す．1 MS/s では約 66 ms かかる．

**B6 の値**（#1，rate ごとに 10 回．STOP の前に読んだ装置の tick から確認の tick まで．continuous は EOB ACK，lease は UNDERFLOW．`results/b6.jsonl` の `B6sum`）：

| rate | continuous の中央値 / 最大（ms） | lease の中央値 / 最大（ms） | 最大を sample で | 候補 W＝10 ms＋66 560/rate |
|---|---|---|---|---|
| 1 MS/s | 66.0 / 66.6 | 66.4 / 69.2 | 69 175 | 76.6 ms |
| 5 MS/s | 13.8 / 14.1 | 13.7 / 14.0 | 70 357 | 23.3 ms |
| 10 MS/s | 7.05 / 7.30 | 6.95 / 7.14 | 72 955 | 16.7 ms |
| 50 MS/s | 1.52 / 1.61 | 1.45 / 1.50 | 80 460 | 11.3 ms |
| 200 MS/s | 0.575 / 0.642 | 0.455 / 0.500 | 128 340 | 10.3 ms |

- 候補は B6 のどの cell も覆う．余裕が最も小さいのは 1 MS/s の lease で 7.4 ms．
- 66 560 は 65 536＋1 024 から来ている．10 ms は今の W をそのまま残した値．
- rate 1〜5 MS/s の間と #2 は測っていない（関数が単調なので INFERRED）．
- 定数は bench から採る値なので owner が決める（§12）．
- **含まれていないもの**：#142 の零の再生と，host が UNDERFLOW を読むまでの時間（問い 11）．
- 宣言の形（新しい key か rate の関数か）は問い 9．

### 4.9 D5：repeat の終わり方（owner，2026-12-05．同日に細かくし，12-08 に値）

**決定**：Replay radio の repeat は次のどちらでも終わり，再開しない．二つは別々に記録する．

1. **DRAM の underflow**（故障）：Replay が sample を間に合わせられない．見分け方は，UNDERFLOW の tick が，積んだ最後の命令の終わりより前にあること．`TX_UNDERFLOW` を出し，再開せず，流れた区間を記録する（D5＝A）．Module は STOP と零の再生をする．payload の `cause` は問い 10．
2. **lease の starvation**：host が lease を足さなかった．見分け方は，UNDERFLOW の tick が，積んだ最後の命令の終わりの tick（前もって分かる）にあること（RC1）．repeat を終え，host の空白（最後に足してからの時間）と一緒に記録する．深さ（host の死の後の時間と，host の止まりへの耐性の釣り合い）は owner が bench の後に決めた（1 s × 2，§4.5）．

**ほかの終わり方**：

- Stop（§4.6）：UNDERFLOW は run の underflow の event にしない．
- 発行の後の遅れ（§4.7）．
- 喪失（S11）．
- 128 段の queue が満杯のとき（§4.12）．

**根拠**：命令の FIFO と 6 bit の space（`axis_replay.v:280,550-564`，`replay_block_control.cpp:451-461`）．DRAM から供給して underflow するのは故障の印で，再開しても繰り返すだけになる．

**退けた案**：B（STOP して格子の上の時刻つきの再生で再開する．できるが状態が増える）．host radio は UR-22 のまま（再開する）．

**言い方の食い違い**：owner の文「積んだ最後の命令の終わりの tick で **EOB つきで** 終わる」と，「深さ × lease より長く応えない host」．前者は RC1（UNDERFLOW）と，後者は slack の記録と合わない．本文は RC1 と記録に従った（問い 3）．

### 4.10 D4：RM-32（owner，2026-12-05）

**決定**：Replay radio の送信は RM-32 の link 予算に数えない．受信は数える．

**理由**：再生は link を使わない．upload は再生の前に同じ link の送信の向きを使うが，D1 により同じ radio に host の送信はなく，その時間は始まりに入る（D3）．受信はもう一方の向きを使う（B8 で干渉なし）．

**退けた案**：B（数える）．2 × 200 MS/s を refuse してしまう．

### 4.11 短い波形の tiling（M2，orchestrator 2026-12-05）

**決定**：周期 L の波形を DRAM の中で m 回並べる．m は m·L ≥ K word を満たす最小の数で，分け前に入る L の最大の倍数で頭を打つ（probe の `tile_samples`，`probe:102-110`）．upload の byte 数は tiling の後の値で，純関数がそれを使う．`BurstOpen.waveform_len` は L のままで，wraps も L から出る（SC-29，SC-29a）．

**理由**：読みは buffer の端を越えないので（`axis_replay.v:926-928`），短い buffer では transaction が細かくなりすぎる．tiling しない 2 sample の波形は，200 MS/s で 30 s に underflow 365 409，queue の満杯 2 827 回，STOP の EOB ACK の喪失，電源の入れ直しに至った（B3 NOFREE）．K＝4096 word では長さ 2〜full がすべて通った（B3/B4，200 MS/s）．

**K の値は未決**（候補 4096 word）．利用者に見えるのは upload の byte 数と，それによる始まりの遅れ（μs の単位）だけ．低い rate では帯域の要求が下がるので足りる（INFERRED）．

### 4.12 Replay の報告の queue（M3，orchestrator 2026-12-05）

**決定**：poll のときに 128 段の queue が満杯だった（古い報告が落ちたかもしれない）なら，有効な区間は最後のきれいな poll で終わる．FakeDevice の test は 128 を超えて満たす．

**根拠**：`replay_block_control.cpp:82-83,805`．B3 NOFREE では 2 827 回の poll が満杯を見て，STOP の確認が失われた．

### 4.13 D6，D7，D8

- **D6 装置の FFT は落とす**（owner）．UHD 4.10 のどの既定 image にもない．自前の image は Vision §64 の後の仕事．
- **D7「DDC/DUC rates」は何も足さない**（orchestrator）．格子は DDC/DUC の間引きから来ている（`x3xx.rs:28-58`）．時刻つきの DSP は note 47 で `cold` になった．184.32 MHz の master clock（`x300_defaults.hpp:30-33`）は RFNoC の外の話なので，必要が出たら扱う．
- **D8 項目 24 は 8c ではない**（orchestrator）．C API の stream mode で書け，RFNoC は要らない（`52-phase8-end-review.md:339`）．

### 4.14 C++ の層と FFI（draft の決定，Fable の minor）

- **graph の args**：C++ の `rfnoc_graph::make` には，C API の `uhd_usrp_make` と同じ args の文字列を渡す（8b の束も含む）．B9 は一台と二台の args で開く順 2 × 放す順 2 の 8/8 が PASS し，play つき（一台）も 4/4 が PASS した．
- **DUC の rate**：C API の `uhd_usrp_set_tx_rate` だけで決める．C++ に二つ目の rate の道を作らない．multi_usrp は streamer なしで DUC を持つ（`multi_usrp_rfnoc.cpp:1805`）．B9 の play はこの道を通った（`probe:1943`．RF の rate は見ていない）．
- **upload**：timeout と，v3 と同じ `record_restart` による掃除を持つ．host の負荷も記録する．
- **区間の記録**：確かめた始まりで開く．process が落ちても送信の記録が残るようにするため．
- **free の順**：C++ の handle を `uhd_usrp_free` の前に放す（draft の S12）．ただし B9 は両方の順で PASS したので，順の証拠は「どちらでも abort しない」まで．

## 5. 判断の原則

- P1 仕組みは binding のもの．Spec は意図を書き，要るなら capability を条件にする（SC-26，§8，§20）．
- P2 一つの channel の送信の源は Run の間一つ（graph が決める）．
- P3 装置ができないことは受付で refuse し，理由に capability を書く．host へ黙って戻さない．
- P4 Mock が先．判定を変える Replay の制約と時間は全部宣言した capability にし，一つの純関数から両方の Provider が得る（`mech:radio-rule-implemented-twice`）．
- P5 device memory は Provider の中に置き，Kernel の型にしない．容量は capability，占有は Provider の状態とする．
- P6 8c は動機（1〜2 channel，200 MS/s までの連続の繰り返し）だけを出す．有限の burst，switch，channel ごとの選択，受信の capture は利用者の必要を待つ．
- P7 FFI では C++ の例外を越えさせない．handle は Rust が持つ．失った装置の物は壊さず漏らす（UR-29）．
- P8 **装置は自分で止まる**（B1）．host なしで電波が出る時間に上限を置く（lease の分）．
- P9 **装置に取り消しを頼まない**（B7）．遅れた始まりや取り消した始まりについての約束は，装置が抑えてくれることに頼らずに成り立たせる．発行するまで host が持つ．
- P10 **EOB で閉じていない burst の後には，時刻つきの再生を出さない**（#142）．

## 6. 既存の約束との照合

| 規則 | 変わること | それに頼る利用者が見るもの |
|---|---|---|
| SC-26 | Replay radio で初めて本当になる（文は変えない） | なし |
| SC-29 | 装置が再生した区間を Provider が header（1 枚 ≤ u32）で tracker に通す，と一文 | なし（記録は同じ形） |
| RM-4，RM-7，RM-20，RM-29 | 値が profile と selector で決まる．`radio.perf.tx_upload_bytes_per_s` を足し（perf が四つになる），envelope の schema を作り直す（version は上げない）．RM-29 の「six `radio.timing.*`」は今の五つと合わない（8c の前からある食い違い） | Manifest の envelope に key が増える |
| RM-6，RM-16 | Replay radio の in-flight の窓を rate の関数にする（M1．形は問い 9） | Stop の後の電波と，次の予約の境が rate で変わる |
| RM-11 | Replay の終わり方の payload（問い 10） | event の `cause` や `outcome` |
| RM-13 | Replay radio で `send` と switch を refuse | その radio で `send` と `switch` が `Rejected` |
| RM-14，RM-15 | Replay radio の最早の始まりに upload の項．発行の時の遅れ（§4.7） | 大きな波形の `repeat` が後ろへ動き `TIME_ERROR { send_asap }` |
| RM-28，MR-2 | selector が `replay` を読む（`x3xx` だけ） | 新しい選択 |
| RM-32 | Replay radio の送信を数えない | 2 × 200 MS/s が入る |
| RM-35 | U に `UpperBound`．in-flight の新しい key には `LowerBound` | なし |
| RM-37，MR-42，UR-38 | Replay radio では switch を refuse | その radio で switch ができない |
| MR-3 | `x3xx` の繰り返しの値が binding に従う．host radio は 4 294 967 295 / 1，Replay radio は分け前から零を引いたもの / 2 | Mock の `x3xx` で奇数長と長い repeat が通る（UHD の host と同じ） |
| MR-16，MR-17，MR-25，MR-32 | Replay radio の拒否，upload の遅れ，rate に合わせた Stop の上限を Mock も持つ | Mock と X310 の判定が揃う |
| UR-2，UR-3，UR-35 | `Device` に Replay の操作を足す．C API の横に C++ の薄い層を置き，feature `uhd` のときに compile する | なし |
| UR-5，UR-9，UR-13，UR-14 | selector を読む．表の値が binding に従う．Replay radio の arm は経路と upload streamer を作り，C API の送信 streamer を開かない．lease の feeder と queue の読みの thread を決める | — |
| UR-21〜23 | Replay radio では使わない（host radio はそのまま） | — |
| UR-28 | Replay radio は Replay の queue から読む | なし |
| UR-29 | 失った装置の C++ の handle も解放しない | なし |
| UR-30 | upload，再生，終わりの行を足す | Manifest に行が増える |
| UR-33，UR-34 | FakeDevice に Replay の model を足す．hardware test とその rehearsal | なし |
| EA-16 | API は同じ．Replay radio では奇数長，長い波形，`switch`，`send` が `Rejected` になり，大きな波形の始まりが動く | 文で書く |
| EA-18 | 変わらない（flag は binding の中身） | — |
| KL | §10.5 | — |

## 7. 実機の証拠と残る bench の項目

### 7.1 決まったこと（VERIFIED，§2.4 の条件で）

- 200 MS/s で 1〜2 port，30 s と 300 s の DRAM からの再生は underflow しない．tiling が要る（B3，B4）．
- 1 s × 2 の lease に切れ目はない（B3，B4）．
- host の死と link の喪失の後の電波は lease なら約 2 s 以内（step 4）．
- 受信 200 MS/s は再生と upload の横できれい（B8）．
- 一つの port への upload は，別の port の再生を乱さない（B2）．
- 時刻つきの始まりの遅れは host の burst と同じ（B5，10 MS/s）．
- STOP → 確認は rate で伸びる（B6）．
- 過去の時刻の再生はすぐ出る．発行した再生は STOP で取り消せない（B7）．
- lease の STOP の後の時刻つきの再生は時刻を失う．EOB つきの短い再生で直る（5c/5d）．
- C API と C++ の graph は同居できる（B9）．

### 7.2 INFERRED と測っていないもの（どの bench で決まるか）

| 項目 | 今の印 | 決める bench |
|---|---|---|
| #142 の仕組み（`ST_POLICY_WAIT`．どこで packet の途中になるか） | INFERRED | 直し方は K/K1 で VERIFIED．仕組みは決めなくてよい |
| 零の領域での閉じ（K は波形の buffer で試した） | **VERIFIED**（8c-3，12-14：Stop の後の時刻つき repeat が Replay・host とも時刻どおり．slot A，B，A+B．#142 を閉じた） | — |
| 零の再生の間の RF（TX の状態．LO の漏れ） | **測った**（12-15：40/40 で idle と同じ，差 ≤ 0.6 dB） | — |
| 零の再生と host の読みを含めた Stop の上限 | **測った**（`hw_8c2b_stop_bound_sweep`：5 rate × 10 回，slot A・B・2 port とも `max(s, at) + W` の内側．12-14，12-17） | — |
| lease の mode での B7（late，`at` の前の STOP） | **測った**（12-14 probe：30/30．発行から電波まで 1 MS/s 2.2 ms，10 MS/s 0.4〜0.55 ms，200 MS/s 0.2〜0.35 ms） | — |
| issue lead（10 MS/s 以外） | **測った**（`hw_8c2b_issue_lead` を全 rate・1 と 2 port で PASS．200 MS/s は probe で lead 0.5 ms まで遅れ 0．12-14） | — |
| kill と cable 抜き（200 MS/s，他の rate，#2，Module を通して，各 1 回より多く） | **測った**（Module を通して．RF の停止：抜線 1.04〜1.78 s，模擬の断ち 1.79〜1.89 s〈1・10・200 MS/s〉，kill 1.94〜1.97 s．12-15，12-17．#2 はしていない） | — |
| link を失った Replay radio で Module が `DEVICE_LOST` を出すまでの時間 | **測った**（抜線 +0.96〜0.97 s，模擬 +1.26〜1.28 s．UR-29 の受信停止．12-15，12-17） | KL-2 の文は owner が決める |
| 開き直しで再生が止まること | INFERRED（時間の並びから） | 8c では決めない（KL-60 の開き直しと合わせて，必要になったとき） |
| U：Module の道，1 GbE，二台に同時 | Module の道の 10 GbE は**測った**（200 MS/s × 300 s，slot A・B・2 port で underflow 0．12-14）．1 GbE と二台に同時は測っていない | 二台は 8b の二台時刻差の bench |
| 二つの port の RF の揃い | **測った**（±1〜2 sample，host と同じ．12-14） | — |
| 8b の束（二台の Replay）での再生と揃い | connect だけ（B9） | 8b の二台時刻差の bench（Gate X で回した） |
| B10 の marker の位置：盤の移動の後に +10 と −26 sample ずれた（200 331〜200 332 → 200 342，200 306） | 12-18 に測り直し：slot ごとに Replay と host は重なる．ずれは slot（OBX と UBX）の差と日による loopback 共通のずれで，後者の理由は調べていない | 済み（[bench 12-18](../../bench/2026-12-18-b10/README.md)）．共通のずれは Replay に関わらない |
| 送信の値（周波数，gain）の設定にかかる時間（OBX，UBX）．Replay の予約が値を変えると upload の前に設定し，最も早い開始時刻はこれを数えない | 周波数は**測った**（12-15：予約の受付 → upload が約 0.2〜0.3 ms 増える．OBX・UBX 同じ．LO の lock までの時間ではない）．gain は bench の envelope の上限 0 dB のため測っていない | **片付いた**：#162（owner 2026-12-17）で Replay の予約すべてに宣言値 `radio.perf.tx_prepare_ns` 2 ms を足す（測った最大 1.45 ms）．LO の落ち着きと 2 channel は INFERRED |
| 8c-2b の残り：RECLAIM_WAIT 500 ms，毎回の poll による制御 link の負荷と 100 µs の refill の余裕，`tx_in_flight_ns` の下限（T = 0 の Fake では 1 MS/s で W を超えた），submit の遅れ（`EZSDR_REPLAY_SUBMIT_LAG_MS`，既定 5 ms は INFERRED） | 測っていない（測る道具がない．submit の遅れは `repeat_stop_repeat` −3 ms が全 PASS なので 3 ms より短い：INFERRED．starvation は 200 MS/s × 300 s × 3 で 0） | 道具を足すときに（[8c3-brief-3](reviews/8c3-brief-3.md) §1） |
| 8c-2c から：T は装置の遅れに owner の poll（200 µs）を足したものを覆う要（Fake で装置の遅れ＝T にすると零の再生の ACK が `s + W` を約 0.18 ms 越え，port が使えなくなる．[8c2c-dispositions](reviews/8c2c-dispositions.md)） | 測っていない（`stop_bound_sweep` は全 PASS で余裕は正） | 机で：12-15 の `stopwin` の Manifest（`end_tick`，ACK，Stop の受付）から読める |
| 8c-2c から：bench の道具の前提．`hw_8c2b_upload_only` の待ちは量子化 200 MB/s を仮定（INFERRED）．`hw_8c2b_repeat_stop_repeat` の −3 ms の Stop は submit の遅れが 3 ms 以上なら INCONCLUSIVE（`VERDICT` 行．−3 ms は code に固定）．2 port の場面は送信 2 channel の layout でしか判定されない（1 channel なら skip）．`VERDICT` 行が無い実行（途中の panic）は FAIL と読む | INFERRED／手順 | 8c-3 の brief に入れた（2 port は `EZSDR_REPLAY_SELECTOR`） |
| `ep0` の `buff_size` の単位（word） | INFERRED（B6 と合う） | 決めなくてよい（B6 が値を与える） |
| 命令の FIFO の段数 32 | INFERRED | 深さ 2 なので要らない |
| N3xx，X4xx の Replay | image に入っていることだけ VERIFIED | その機種の bench |

## 8. この決定で後からできなくなること

- Replay radio では，8c の間は有限の burst，switch，奇数長，分け前より長い repeat ができない．B と C（§4.2）は後で足せる．lease の鎖は switch の土台になる．
- lease のない連続の再生は提供しない．host が約 1 s より長く止まる環境では，Replay radio の repeat は終わる．
- 一台の X300 の中で，host の送信と Replay を一つの Run で混ぜられない．
- DRAM を受信の capture と分けるときは，分け前の関数が送受を数え（D9），port は 2 までになる（M5）．
- 汎用性：HackRF と bladeRF に装置の memory はなく，flag を refuse するだけで済む（`33-radio-generality.md:52,99`）．N3xx，X410，X420，X440 の多くの image に Replay があり，大きさは register から読む（X410 は 4 GiB，X420 と X440 は 8 GiB：`plan/phase8/research/usrp-family-limits.md:107,124,141`）．X440 の X4_200 と CG には Replay がないので，open で refuse する．
- upload の途中の取消し（owner O1：取り消した booking は取消しの時刻に link を空ける）は Mock が前提にする．UHD Module（8c-2b）が転送中の upload を実際に止められるかは INFERRED で，止められなければ Mock の寛さが実機を超えるので，8c-2b が止める道を作るか，Mock の規則を直す（Opus 1c-1 n1）．　→ 8c-2b で答えた（owner 2026-12-11）：取り消した upload は送った分が装置に書き終わったのを確かめてから port を使い直し，確かめられなければ radio の Replay を開き直すまで使えなくする．link は取消しから最大 chunk 1 個分まで空けない．Mock と UHD Module は同じ規則（RM-40，UR-28b）．
- Phase 10：Processor から流す送信を Replay radio に向けることはできない．後で FIFO の道を足すことは塞がない．
- 凍結：Kernel の型は変えないので，Replay のために凍らせるものはない．

## 9. Kernel への影響

**code はなし**（VERIFIED，次の照合から）：

- 波形は今の `ArtifactRef`（`crates/ezsdr-kernel/src/manifest.rs:24-46`）で，DRAM への upload は Provider の中にある．
- device memory は `MemoryDomain` にならない．`MemoryDomainId` は SampleBlock が住む場所で（`id.rs:90-99`），radio に送信の port はなく（RM-29），波形は SampleBlock ではない．
- 容量は capability，占有は Provider の状態，寿命は Run．DRAM を分け合うのは同じ UHD Module の中だけ．
- 記録：`BurstTracker::on_block` は header を受ける（`burst.rs:296`）．Replay radio は再生した区間 `[start, end)` を u32 以下の header に分ける．最初の header に `START_OF_BURST` と `BurstOpen { waveform_len: L, late }`，最後の header に `END_OF_BURST` を付けて通す．区間は確かめた始まりで開く．`wraps` は L から今の算術で出る．
- 遅れ：Kernel の admission は宣言の lead で決め（KC-28，SC-27），upload の分は Provider の RM-14 の判定で動かす．Kernel の判定より厳しくなるだけで矛盾しない．
- lease，零の領域，M1 の窓，issue lead はどれも Provider の中にあり，Kernel は知らない．

**文の一つ**（orchestrator が決めた）：SC-29（`design/02-stream-contract.md:263`）の「routes its transmit blocks through it」に，「device memory から再生する Provider は，装置が再生した区間を header で通す」を加える．凍結の前に，文が実装を縛らないようにするため．

## 10. 段の分け方

### 10.1 段の表

「危険」は AGENTS §9 step 1 の意味（queue，期限，identity，lifecycle，FFI をまたぐ所有，fake と装置の境）．

| 段 | 中身 | 危険 | 閉じるもの | 改める spec |
|---|---|---|---|---|
| 8c-0 | probe の bench（B1〜B10，5c/5d，kill と cable 抜き，盤の移動） | — | **済み**（2026-12-07，12-07 夜，12-08） | — |
| 8c-1 | Vocabulary と Mock．`ezsdr_radio` の純関数：分け前（port → byte，受信の数，零の領域），tiling，capability の値（binding ごと），upload を含む最早の始まり，Replay radio の in-flight の窓．selector の `replay`．RM-32 から外す．Replay radio の拒否（`send`，switch）．`radio.perf.tx_upload_bytes_per_s`（と問い 9 の key）．Mock の Replay radio（upload の遅れ，切れ目のない再生，lease はなし，rate に合わせた Stop の上限，拒否）．Mock の `x3xx` の host radio の繰り返しを 4 294 967 295 / 1 に．値は probe の bench の値を条件つきで仮に使う | **危険**（期限：始まりの upload の項と Stop の上限．Mock と装置の境） | **済み**（2026-12-09．記録：[reviews/8c1-dispositions.md](reviews/8c1-dispositions.md)，[brief](reviews/8c1-brief.md)，[test plan](reviews/8c1-test-plan.md)，Sol の review [plan](reviews/8c1-sol-plan-review.md)・[code](reviews/8c1-sol-code-review.md)）．純関数の test（分け前，tiling，最早の始まり，W(rate)，port の超過）．Mock の S1〜S8，F2，F3 の test．RM-35 の行．`schema_freeze`．parity の fixture（`crates/ezsdr-acceptance/tests/x3xx.rs:248` の「repeat の組だけ違う」が消える）．bench はなし | 07：RM-4（`:62`，`:68-69`），RM-6（`:87`），RM-7（`:90`），RM-11（`:122`，問い 10 しだい），RM-13（`:145`），RM-14（`:161`），RM-15（`:165`），RM-16（`:178`），RM-20（`:225`），RM-28（`:307`），RM-29（`:319`），RM-32（`:342`），RM-35（`:350`），RM-37（`:369`）．09：MR-2（`:30`），MR-3（`:49`，`:55`，`:72`），MR-16（`:139`），MR-17（`:147`），MR-25（`:175`），MR-32（`:203`），MR-42（`:230`）．16：EA-16（`:114`，表 `:125-129`）に一文．schema：`schemas/radio/envelope.v1.json`，`measurement.v1.json`，問い 10 なら payload の schema も作り直す（version は上げない，AGENTS §6）．KL-16 |
| 8c-2a | C++ の層と build（§10.3）．`Device` の Replay の操作．FakeDevice の Replay の model（§10.4） | **危険**（FFI をまたぐ所有．fake と装置の境） | FakeDevice の test（lease，STOP と UNDERFLOW，#142 の状態，遅れた再生，`at` の前の STOP，128 段の溢れ，`op_failed`，喪失）．feature `uhd` での C++ の compile（gate）．`#[ignore]` の hardware の smoke（open，info，open の STOP，connect，free）とその FakeDevice の rehearsal．**済み**（2026-12-10．記録：[reviews/8c2a-dispositions.md](reviews/8c2a-dispositions.md)．三振のメモで fake を事象で進む model に替えた：[reviews/8c2a-design-note.md](reviews/8c2a-design-note.md)） | 18：UR-2（`:72`），UR-3（`:127`），UR-33（`:516`），UR-35（`:625`） |
| 8c-2b | UHD Provider：arm の経路（C API の streamer より前に graph を変える．Replay radio は C API の送信 streamer を開かない）．open の STOP．upload の worker（掃除，timeout，`record_restart`，零の領域の書き込み）．発行の保留（issue lead）．lease の feeder（1 s × 2）．発行の時の遅れの判定．STOP，UNDERFLOW による確認，零の EOB 再生．Replay の queue の読み（UR-28，M3）．`BurstTracker` の header．Manifest の行．終わり方（Stop，発行から `at` までの Stop，発行の後の遅れ，DRAM の underflow，starvation，喪失）．free の順 | **危険**（queue，lifecycle，期限） | §10.2 の列ごとの Provider の test，mutation の行，gate．hardware test（`#[ignore]`）とその rehearsal．**済み**（2026-12-11．記録：[reviews/8c2b-dispositions.md](reviews/8c2b-dispositions.md)） | 18：Not in scope（`:7`），UR-5（`:163`），UR-9（`:270`，表 `:276`），UR-13（`:300`），UR-14（`:311`），UR-21（`:364`），UR-22（`:374`）と UR-23（`:401`）は host radio だけに，UR-28（`:469`），UR-29（`:478`），UR-30（`:496`），UR-38（`:442`），U3（`:634`），Deferred（`:957-959`）．02：SC-29（`:263`）に一文．KL-57（新），KL-5，KL-13，KL-41，KL-42 |
| 8c-2c | Mock と UHD（FakeDevice）の parity．hardware test とその rehearsal（AGENTS §9：規則から期待を計算する `#[ignore]` の test には，同じ境を両側で予約する FakeDevice の rehearsal を default の suite に置く） | — | S1〜S8，F2，F3，F5 の parity．rehearsal．8c-2b から持ち越した差：喪失のとき Mock は全装置をその時刻で止め，UHD Module は健全な装置が lease の分だけ放つ（KL-49）．喪失の後の呼び出しで Fake は `reached: true`，UhdDevice は `false`．**済み**（2026-12-11．記録：[reviews/8c2c-dispositions.md](reviews/8c2c-dispositions.md)，[brief](reviews/8c2c-brief.md)，Sol の review [code](reviews/8c2c-sol-code-review.md)） | 18：UR-34（`:560`） |
| 8c-3 | Module を通した bench：B3〜B6（両盤，両 slot，1 と 2 port，300 s），零の再生を含む B6（rate ごとに 10 回以上），#142 の RF での確かめ，零の再生の間の RF，lease の mode の B7，Module で再生中の kill と cable 抜き（RF，`DEVICE_LOST` の時間），issue lead の sweep（計画を先に review），Module の道での U（10 GbE．1 GbE と二台に同時はできれば）．owner が U，W の定数，issue lead，K，零の領域を採る | —（bench） | bench の記録（`bench/<date>-8c-…`）と owner の採用．**済み**（2026-12-14，12-15，12-17．記録 [bench/2026-12-14-8c3](../../bench/2026-12-14-8c3/README.md)，[2026-12-15-8c3](../../bench/2026-12-15-8c3/README.md)，[2026-12-17-8c3](../../bench/2026-12-17-8c3/README.md)．12-08 の値はどれも測った値の内側で変えない．bench の後の owner の判断：KL-2，#162） | 値の表（09 MR-3，18 UR-9）．KL の最後の文．KL-2 |

**危険な段**：8c-1，8c-2a，8c-2b．この三つは AGENTS §9 step 2〜3（test plan と Sol の review）を通る．

### 10.2 操作の列（brief に載せる．期待つき）

draft の S1〜S16 を決定に合わせて直し，Fable の列 1〜7 と新しい列 N1〜N6 を足した．「両方」は Mock と UHD（FakeDevice）．

| 列 | 期待 | 段 |
|---|---|---|
| S1 upload に足りる `at` の repeat | `at` に始まり切れ目がない．Stop で終わり，wraps が数わる | 8c-1，8c-2b |
| S2 早すぎる `at` | 最早の始まりへ動き `TIME_ERROR { send_asap }`．Spec の `drop` なら落ちる（両方） | 8c-1，8c-2b |
| S3 奇数長，S4 分け前から零を引いた値を超える，S5 `send`，S6 switch | 受付で refuse（両方） | 8c-1，8c-2b |
| S7 upload 中の Stop | 始まる前の取り消し（`rejected`），電波なし | 8c-1，8c-2b |
| S8 lease の再生中の Stop | STOP → UNDERFLOW（tick ≥ STOP の前の tick）が終わりの記録で，run の underflow にはしない → 零の EOB 再生 → EOB ACK．終わり ≤ B(rate)．`BurstTracker` の区間 | 8c-2b（Mock は上限まで） |
| S9 発行の後に遅れが分かる（race） | すぐ STOP し，出た区間を Manifest に記録（event は問い 10） | 8c-2b |
| S9b 発行の時に `at` − lead が過ぎている（upload の遅れ，host の止まり） | 発行しない．late policy（`send_asap` は動かして `TIME_ERROR`） | 8c-2b |
| S10 DRAM の underflow（tick が最後の命令の終わりより前） | repeat を終え，`TX_UNDERFLOW`，再開なし，区間を記録，STOP と零の再生 | 8c-2b |
| S10b lease の starvation（host が slack より長く止まる） | 最後の命令の終わりの tick で UNDERFLOW → starvation と分類し，host の空白と一緒に記録．零の再生は問い 4 | 8c-2b |
| S11 upload 中と再生中の喪失 | `DEVICE_LOST`．C++ を呼ばず，handle を漏らす．電波は lease で止まる | 8c-2b |
| S12 再生中の Run の停止 | STOP，確認，零の再生，EOB ACK，記録を閉じる．C++ の handle を `uhd_usrp_free` の前に放す | 8c-2b |
| S13 upload が宣言より遅い | 発行の時の遅れ → S9b | 8c-2b |
| S14 一つの stream の 2 channel | 二つの port を同じ `at` で発行し，揃う | 8c-2b |
| S15 Replay のない image | open で refuse（「the FPGA image has no Replay block」の意味） | 8c-2b |
| S16 再生の命令の `op_failed` | 始まらなかったとして終える（最初の命令），または starvation と同じ扱い（足すとき） | 8c-2b |
| F1 再生中の喪失や crash | lease が切れて電波が止まる．記録は最後の命令の終わりで閉じる（喪失のとき．送信の owner が切り離されても `Provider::stop` が書く．喪失のない wedged owner は掃き出しの後に進行中の configure だけ終えてよく，行は書かず stop の行が一度きり残る：8c-3，2026-12-15） | 8c-2b，8c-3 |
| F2 1 MS/s での Stop | rate に合わせた上限．古い B（s＋10 ms＋5）に置いた予約は両方で late か refuse | 8c-1，8c-2c |
| F3 200 MS/s での 2 sample の repeat | tiling される．両方で同じ判定 | 8c-1，8c-2c |
| F4 poll のときに queue が満杯 | 有効な区間は最後のきれいな poll で終わる | 8c-2a，8c-2b |
| F5 発行から `at` までの Stop | `[at, 確認)` を記録（≤ B）．KL | 8c-2b，8c-2c |
| F6 Replay の port を超える layout | arm で refuse（8c では分け前の関数の test．受信の段で本物になる） | 8c-1 |
| F7 確認のない free | 再生中は決して free しない（問い 8） | 8c-2b |
| N1 lease の補充 | 深さ 2 を保つ．命令は L の整数倍．境に切れ目がない | 8c-2a，8c-2b |
| N2 open の STOP | 何よりも先に全 Replay port を STOP する | 8c-2b |
| N3 #142 | lease の STOP → 零の EOB 再生 → 時刻つきの再生が `at` に始まる．零の再生がないと FakeDevice はすぐ流し，test が落ちる | 8c-2a，8c-2b |
| N4 発行の保留 | `at` が遠いとき，upload は早く終わり，命令は `at` − issue lead に出る．発行の前の Stop は電波なしで取り消す | 8c-2b |
| N5 周期が 1 s より長い波形 | 問い 2 の決定しだい | 8c-1，8c-2b |
| N6 Stop の直後の repeat | 最早の始まり ≥ max(B，判定＋lead＋upload)．装置はそれに間に合う（問い 11） | 8c-1，8c-2b |

### 10.3 C++ の層（8c-2a）

- **場所と build**：`crates/ezsdr-radio-uhd/cpp/` に置き，feature `uhd` のときだけ compile する．`cc` を optional な build-dependency にするか，`c++` を直接呼ぶかは段で決める（draft の決定）．
- **関数**：`extern "C"` で 8 つほど．
  - open：`rfnoc_graph::make(args)`．args は C API と同じ文字列．Replay block を探す．
  - info：memory，word，port の数．
  - connect：`connect_through_blocks` で Replay port → DUC → radio をつなぎ，commit する．DUC の rate は C API で決める．
  - upload：record，`record_restart` による掃除，upload streamer での送り，fullness の待ち，timeout．
  - play：`config_play` と，`NUM_SAMPS_AND_MORE` の時刻つきか時刻なしの命令．零の再生は `NUM_SAMPS_AND_DONE`．
  - stop．
  - async：`get_play_async_metadata`，queue の満杯の見分け．
  - free．
- **例外**：どの関数も本体を `try { } catch (...)` で包み，code と message を呼び手の buffer に返す．
- **handle**：graph，Replay の control，upload streamer の `shared_ptr` を持つ heap の物．Rust が持ち，装置が生きているときだけ free する．失った装置の handle は漏らす（UR-29 の理由と同じ）．
- **呼び出し**：一つの thread から，または装置の mutex の下で（UR-3）．Rust への callback と C++ の thread は作らない．lease の feeder と queue の読みは Replay stream の `uhd-tx-s<k>` に置くのが自然（host の sample を送らないので空いている．UR-14 の改めで決める，INFERRED）．
- **graph の変更**：経路と streamer の作り直しは，arm で C API の streamer を開く前に済ませる．

### 10.4 FakeDevice の Replay の model（8c-2a）

- **port ごとの memory**：大きさ，word，零の領域．
- **upload**：manual clock の上で，大きさ ÷ rate の時間をかける．
- **再生**：時刻つきの再生．no-EOB の有限の命令と 32 段の命令の FIFO（space あり）．
- **lease の STOP**：queue を捨て，EOB なしで止まり，UNDERFLOW を tick つきで出す．
- **#142 の状態**：EOB なしで止まった後は，次の時刻つきの再生をすぐ流す．EOB つきの再生がその状態を消す．
- **遅れ**：遅れた時刻つきの再生は最初の packet を落とし，残りをすぐ流す（B7）．
- **発行の後で `at` の前の STOP**：buffer の分（66 560 sample）を `at` から流す．
- **報告の queue**：128 段で，満杯なら古いものから捨てる．
- **注入できる故障**：upload の失敗と fullness の不足，`op_failed`，DRAM の underflow，starvation，upload 中と再生中の喪失．
- **時間**：全部 manual clock で（`mech:wall-clock-test-oracle` を避ける）．

### 10.5 KNOWN_LIMITATIONS（D11．文は着地のとき）

| 項 | 何をするか | 段 |
|---|---|---|
| **KL-58（新．KL-57 は stage E が取った）** Replay radio．8c-1 で着地した分：upload と issue lead が start lead を超える大きな repeat の遅れ（[KNOWN_LIMITATIONS.md の KL-58](../../KNOWN_LIMITATIONS.md)）．残りは 8c-2b： | repeat と Stop だけ（`send` と switch は refuse）．長さは分け前から零の領域を引いた値以下で，2 の倍数．始まりは upload の分遅れ，repeat ごとに upload し直す．host が死ぬか link が切れても約 2 s 電波が出る（lease 1 s × 2．lease のない連続の再生はない．周期が長いときは問い 2）．host が約 1 s より長く止まると repeat は終わる（starvation）．発行から `at` までの Stop は `at` から上限まで出る．Stop の後は最大 W(rate) 出る．発行の後の遅れは違う時刻に出て，すぐの STOP まで続く．一つの radio の中で host の送信と混ぜられない．Replay のない image は open で refuse．状態：Device behaviour（VERIFIED の部分）と Ceiling | 8c-2b（値は 8c-3） |
| KL-5 | 状態を「host から流す送信の上限．連続の繰り返しは Replay radio で」に．回避策の「Phase 8c: not yet available」を消す．B3/B4 の後は解決か回避策か | 8c-2b，8c-3 |
| KL-13 | 再開の部分は host radio だけ | 8c-2b |
| KL-16 | 繰り返しの値：host radio は両方で 4 294 967 295 / 1，Replay radio は両方で分け前 / 2．Mock が model しないもの（lease，starvation，DRAM の underflow，発行の後の遅れ，問い 6 の Stop） | 8c-1（値），8c-2b |
| KL-41，KL-42 | host radio だけ（Replay radio は switch を refuse） | 8c-2b |
| KL-40 | 変えない（1 MS/s から．Replay ならもっと下も出せるかもしれないが，測っていない） | — |
| KL-2 | Replay radio で link を失ったとき：約 2 s の電波と `DEVICE_LOST` までの時間 | 8c-3 の後に決める |
| KL-45 | 変えない（host の burst の話．Replay の遅れは逆で，すぐ出る：KL-57） | — |
| KL-49 | 束の Replay radio で一台を失ったとき，健全な装置の Replay は Module の STOP か lease で止まる（測っていない） | 8c-2b で文を決める |

## 11. 受信側の Replay（D9＝A′，owner 2026-12-05）

**step 0 は 2026-12-18 に済み：設計は [02-rx-replay.md](02-rx-replay.md)．** 以下は 8c のときの種．

- **段**：8c の次の段とし，8c が着いてから自分の step 0 を持つ．8c には入れない．分け前の関数は受信を最初から数え，Replay の port は送受で 2 つまで（M5）．
- **できること**（UHD 4.10，VERIFIED）：`record(offset, size, port)`，`record_restart`，`get_record_fullness`，`get_record_async_metadata`（`replay_block_control.hpp:66-79,186,333`，`replay_block_control.cpp:329-333,778-787`）．読み出しは 4.10 の DRAM の helper でできる（`dram_helper.cpp:29,286-288`），例は `UHD/host/examples/python/rfnoc_rx_replay_samples_to_file.py:217,277,281-291,307,323-331,376-385`．record には時刻がない．始まりは radio の時刻つきの命令で決まり（`radio_rx_core.v:524-550`），Replay の入口の timestamp はつながっていない（`rfnoc_block_replay.v:246-247`）．満杯は back-pressure と `ERR_RX_OVERRUN`（`replay_block_control.hpp:74-77`，`radio_rx_core.v:584-596`）．UHD の自動の再開は host の rx streamer の中だけにある（`UHD/host/lib/rfnoc/rfnoc_rx_streamer.cpp:313-327`）．
- **B10 の結果**：200 MS/s の record は 1 と 2 port で PASS．marker の onset は Replay 経由と host で同じ 200 331〜200 332 で，host の capture の最初の sample は頼んだ tick ちょうど（12-07，slot A）．盤の移動の後は 2 port で 200 342 と 200 306（12-08）．**12-18 に同じ session で両 slot を測り直した**：slot ごとに Replay 経由と host が重なる（slot A 200 367〜200 370，slot B 200 327〜200 329）．Replay の record は host の capture と同じ sample から始まる（VERIFIED，200 MS/s）．slot の差（約 40 sample）と日による共通のずれは Replay の外（[bench 12-18](../../bench/2026-12-18-b10/README.md)）．
- **draft の案の表**：
  - 「なし」は退けた．
  - 「後で」が D9＝A′ になった．owner は受信側も望むので，必要を待たずに次の段とする．
  - 「8c に入れる」は退けた．

## 12. 決定の記録と，bench から owner が採る値

- 決定の一行ずつの記録：[01-replay-decisions.md](01-replay-decisions.md)．
- **orchestrator が決めたこと**（owner は覆せる）：
  - D7，D8．
  - draft で決めたこと：分け方（使う channel の数．§4.4 で直した），ContentHash の再利用なし，selector の key は `replay`，C++ の build は段で決める，再生区間を header で `BurstTracker` に通す，SC-29 の一文．
  - M1〜M5 と Fable の minor，bench の穴，列 1〜7．
  - RC1（lease の STOP を UNDERFLOW で確かめる）．
  - BURST policy の poke を落とす．
- **draft の決定のうち，後の決定に替わったもの**：
  - 「Stop の上限 B と W は変えない」は M1 に替わった．
  - 「radio の error policy は B7 の後」は，poke を落として PACKET のままになった．
  - 「upload を受けたらすぐ再生の命令を出す」（draft の S1）は，B7 の発行の保留に替わった．
- **owner が決めたこと（2026-12-09，8c-1c の 2 回目の sitting）**：Replay radio の booking の upload は，booking を受けたときに始まる．decision instant は受けた instant で，clock の origin から lead を引いた instant に引き上げない．この規則は RM-14 と RM-40 に，両方の Provider が従う一般の規則として書く（8c-2b の UHD Module も合わせる）．Mock の clock は arm の時刻から存在し（origin は arm の次の lattice の点），booking はそれ以後にしか届かないので，Mock ではこの規則はすでに成り立っており，8c-1c は `decided_at` を使わないことを明示した．
  - **同日の午前の決定は，この決定に替わった（superseded）**：午前は，Spec の repeat が T0 にあるとき「既定の `ezsdr.time.start_lead_ns` 0 では，upload と issue lead の分だけ遅れる」ことを KL-58 とし，RM-14 と RM-40 に書く案だった．その前提は誤りだった．x3xx の Spec Run の start lead は 2 s 以上でなければならず（MR-11，UR-15），booking が transmit clock の origin より前に届くことはない（RM-25，UR-13）．したがって既定では，upload と 5 ms の issue lead の和が 2 s を超えない限り，T0 の repeat は間に合う．
  - **KL-58 は残し，範囲を狭める**：T0 の repeat が遅れるのは，その upload に 5 ms の issue lead と同じ device link 上の前の upload を足した時間が，start lead（x3xx では 2 s 以上）を超えるときだけである．回避は，その分だけ `ezsdr.time.start_lead_ns` を上げること．大きい波形（1 port で 10 GbE は約 754 MB = 約 1.9 億 sample，1 GbE は約 188 MB = 約 4 700 万 sample 以上）が当たる．RM-14 と RM-40 から T0 に限った文は外し，一般の規則だけを残す．KL-58 の下書きは `kl-58-draft.md` で，`KNOWN_LIMITATIONS.md` へは gate で入れる．
  - **テスト**：`mr_17_t0_…` は，試すものの名前（S1 の一変種：booking から lead 後を target とする repeat）に改めた．Spec Run で start lead 2 s を超える upload の波形を流す end-to-end のテストは，波形のバイト列が約 380 MB（1 GbE）から約 1.5 GB（10 GbE）になるので置かない．
- **bench から owner が採る値**（8c-3 の後．AGENTS §9 の owner の決めること）：
  - U（形は問い 1）．
  - W の定数（候補 10 ms と 66 560 sample．問い 9，11）．
  - issue lead（問い 7）．
  - K（候補 4096 word）．
  - 零の領域の大きさ（候補 8192 sample．問い 5）．
  - 値はどれも測った条件を書いて決める．条件の外へ広げる前に sweep の計画を立てる．

## 付録：調べ方

- **UHD の source**：`docker create ghcr.io/k3komatsu/uhd:v4.10` で作った container から，`/root/tmp/uhd-4.10.0.0` の必要な file を scratchpad に `docker cp` して読み，終わってから container と写しを消した．写した file は §2.2 に引いたもの．既定 image の block の一覧と，C API に RFNoC がないこと（`grep -l -i "rfnoc\|replay" host/include/uhd/*.h host/include/uhd/usrp/*.h host/include/uhd/types/*.h` が 0 件）は draft の付録の検索による．
- **Ez-SDR の行番号**：`main` の `a16aabda` で `grep -n`（例：`grep -n "^- \*\*RM-1[0-6]\*\*" design/07-radio-model.md`，`grep -n "^### KL-" KNOWN_LIMITATIONS.md`）．KL の最大の番号は KL-56 なので，新しい項は KL-57 から．
- **Python の capability**：`grep -n capabilit design/16-easy-api.md` と `git grep -n "repeat_max_samples\|repeat_align_samples" -- python crates/ezsdr-server` が，どちらも 0 件．
- **bench の数**：`bench/*/results/*.jsonl` から計算した．B2 は `total_s − conv_s − send_s − wait_s` を flush とし，`bytes / (conv_s + send_s + wait_s)` を flush を除いた rate とした．B6 は `B6sum` の `median_us` と `max_us` を使った．B7 と B7 two-port-lead の mode と rate は，行の `command` と `probe:1678,1694-1695` から読んだ．
- **probe の source**：`git -C ~/local_work/Ez-SDRv4-8c log -1` は `adcc5b89`．flush の輪は `probe:757-767`，tiling は `:102-110`，lease の長さは `:111-116`，close burst は `:1034-1049`（呼び出しは `:1484-1486`），B9 の C API の rate は `:1943`．
- **見ていないもの**：
  - `rfnoc_tx_streamer_replay_buffered.cpp:43-190`（写したが読み直していない．draft の引用）．
  - `axi_fifo_short` の段数（写していない）．
  - `duc_block_control` の時刻の扱い．
  - 再生の packet の大きさの既定値（`REG_PLAY_WORDS_PER_PKT_INIT` と host がそれを決める所）．
  - SEP と DUC の中の packet の切れ方（#142 の仕組み）．
  - N3xx の DRAM の大きさ．

## orchestrator への問い

二つの決定の間，または決定と bench の記録の間で食い違うものと，決定どうしが組み合わさる所の穴を並べる．どれも解いていない．

1. **U の形（D3）と B2 の記録**（決定と記録の食い違い）．**orchestrator が決めた**（2026-12-08）：flush は probe のもの．Module の道で次の bench に測り直し，定数の項が残れば owner へ．
   - D3 は始まりの upload の項を ⌈byte/U⌉，U を測った値以下の一つの rate とした．
   - B2 のどの試行も「0.249〜0.252 s の一定の時間（probe の flush の輪，`probe:757-767`．v3 も同じ，`looptx_rfnoc_replay_block.cpp:579-593`）＋323〜409 MB/s での送り」でできている（`bench/2026-12-07-8c-probe/results/b2.jsonl`）．
   - この形のままの `UpperBound` は U＝16 MB/s になり（probe の VERDICT の規則），1 GiB を 67 s と宣言する（実測 2.9 s）．
   - 道は三つ：定数の項を足す（D3 の式が変わる．owner），Module が upload ごとの flush をやめるか縮めて Module の道で測り直す，16 MB/s を宣言する．
   - 1 GbE と二台に同時は測っていない．
2. **「約 1 s の命令」と KL の「約 2 s」（B1，D5 の値）と，1 s より長い周期**（決定どうしの食い違い）．**解決**（owner 2026-12-08）：1 周期を約 1 s の部分の命令に分ける．部分の境は次の bench で確かめ，切れ目が出たら KL の「2 × max(1 s，周期)」に戻す．
   - 周期の整数倍の命令は一つの周期より短くできない（`probe:111-116`：最低 1 回）．
   - 1 channel の分け前は 200 MS/s で 1.34 s，1 MS/s で 268 s の周期を許す．B4 の `full` は 0.671 s の命令だった（`bench/2026-12-08-8c-b/README.md:26`）．
   - 周期が 1 s を超えると命令は一つの周期になり，host の死の後の電波は最大で約 2 × 周期になる（200 MS/s・1 channel の最長 1.34 s で約 2.7 s）．「約 2 s」は成り立たない．
   - 道は三つ：命令ごとの base と size（`axis_replay.v:550-564`）で一つの周期を約 1 s の部分に分ける（部分の境の切れ目は試していない），Replay radio で 1 s より長い周期を refuse する（利用者に見える制約），KL の文を「2 × max(1 s，周期)」にする．
3. **D5 を細かくした owner の言い方と記録**（決定と記録の食い違い）．**解決**（owner 2026-12-08）：記録に従う言い方に直した（ホストの停止に耐えるのは約 1 s，落ちた後の電波は最大約 2 s，starvation は EOB なしの UNDERFLOW）．
   - (a) starvation が「積んだ最後の命令の終わりの tick で **EOB つきで** 終わる」．lease の命令は no-EOB なので，終わりは EOB なしの UNDERFLOW になる（`axis_replay.v:883`，`replay_block_control.cpp:488-492`）．同じ日の RC1 もそう書いている．
   - (b) 「host が深さ × lease より長く応えない」とき．足すときの slack は約 (深さ − 1) × lease（12-07：深さ 2〜5 で約 1〜4 s，最小 994 ms）なので，止まってよい長さは最悪で約 1 s．深さ × lease（約 2 s）は host の死の後の電波の長さ．
   - 本文は RC1 と記録に従った．owner の決定の前提に当たるので，言い方の直しの確認が要る．
4. **#142 の範囲**（決定の穴）．**orchestrator が決めた**（2026-12-08）：EOB なしで終わるどの場合（lease の STOP，starvation，DRAM の underflow）の後にも零の再生をする．
   - #142 は「lease の STOP の後は毎回」とする．starvation と DRAM の underflow の終わりも EOB なしで，packet の途中の underrun は `ST_POLICY_WAIT` に入る（`radio_tx_core.v:361-370,399-410`）．同じ radio の次の repeat が #142 に当たりうる（INFERRED）．これらの後にも零の再生をするかは決まっていない．
   - bench の K/K1 で閉じたのは零の領域ではなく波形の buffer だった（`probe:1034-1049`）．
5. **零の領域と分け前**（決定と既存の値の食い違い）．**解決**（owner 2026-12-08）：装置ごとに一つ，8192 sample を二つの port で共有．開くたびに零を書き，分け前の関数が重ねず，Module が録音の命令を出す前に確かめる（orchestrator，決定記録）．
   - #142 は領域を「その port の DRAM」から取る．すると `repeat_max_samples` は 268 435 456 から下がる（8192 sample なら 268 427 264．2 channel なら 134 209 536）．
   - KL-16 と MR-3 の数（`design/09-mock-radio.md:55`）と draft の値が変わる．利用者に見える上限なので owner の項．
   - 二つの port が同じ零の領域を読めば（読みだけなので INFERRED で可），引く量は装置で一度になる．
   - 大きさは一つの packet より長くなければならない（INFERRED，§4.6）．
6. **Mock の範囲**（決定どうしの食い違い）．**解決**（owner 2026-12-08）：issue lead を宣言する値として共有の純関数に入れ，Mock も `[at，上限)` を記録する．#142 の rehearsal は FakeDevice だけ（orchestrator）．
   - #142 は「FakeDevice/Mock の rehearsal で固める」と言う．B1 は「Mock は lease を model しない」と言い，#142 の状態は lease の STOP からしか生じない．
   - B7 の発行から `at` までの Stop は，装置では `[at, 確認)` に電波を出す．Mock がそれを出すなら，issue lead を共有する純関数に入れることになる．出さないなら Mock が緩くなり（不変条件 35），KL-16 に違いとして書くことになる．どちらとも決まっていない．
7. **issue lead の制約**（値の前の穴）．**orchestrator が決めた**（2026-12-08）：D3 は max(device lead，issue lead)．他の rate の前に sweep の計画．
   - 測ったのは 10 MS/s，continuous，event だけ（1 ms まで late なし，`bench/2026-12-08-8c-b/README.md:23`）．他の rate に使う前に sweep の計画が要る（AGENTS §9）．
   - issue lead が device lead（2 ms）より長いと，最早の始まりに置いた repeat は発行の時にもう遅れている．upload は `at` − 2 ms に終わると宣言され，発行は `at` − issue lead に来る．このとき D3 の式は issue lead を使わねばならない．
   - 発行から `at` までの Stop の時刻 s は `at` − issue lead 以後なので，電波の終わり（`at`＋約 66 560 sample）が B(rate)＝s＋10 ms＋66 560/rate の内に入るのは，issue lead が W0（10 ms）より短いときだけ．
8. **free の前の確認**（決定と RC1 の食い違い）．**orchestrator が決めた**（2026-12-08）：確かめ（UNDERFLOW か零の再生の ACK）の後でだけ free．上限の内に来なければその port を使えないものとし，開き直すまで refuse．
   - B1 は「EOB ACK で確かめた STOP の後でだけ free」とする．lease の STOP は EOB ACK ではなく UNDERFLOW を返す（RC1）．EOB ACK があるのは #142 の零の再生のものだけ．
   - 確かめが来ないときの扱いが決まっていない．B3 NOFREE では queue の溢れで STOP の確認が失われ，電源を入れ直した（`bench/2026-12-07-8c-probe/README.md:26`）．Fable の列 7 は「refuse か retry．再生中は決して free しない」．
9. **M1 の宣言の形**（決定と既存の規則の穴）．**解決**（owner 2026-12-08）：W(rate)＝T＋N／rate，N は新しい key．仮に T＝10 ms，N＝74 752．値は次の bench の後に owner．RM-29 の誤記は 8c-1 で直す（orchestrator）．
   - RM-6 の TimingEnvelope は五つの `One(Int)` で，`tx_in_flight_ns` は一つの値（`design/07-radio-model.md:87`，`schemas/radio/envelope.v1.json:73`．RM-35 では `LowerBound`）．
   - rate に合わせた窓には，sample の項の新しい key（例：W＝`tx_in_flight_ns`＋sample 数／rate）か，rate の関数としての宣言が要る．格子の一番遅い rate の値（76.6 ms）を一つの定数として宣言する道もあり，key は増えないが，200 MS/s でも 77 ms を約束することになる．
   - 定数は owner の値．
   - RM-29（`:319`）は「six `radio.timing.*`」と書き，RM-6 と schema の五つと合わない（8c の前からある）．
10. **Replay の終わり方と event の意味**（決定と Vocabulary の食い違い）．**解決**（owner 2026-12-08）：`TX_UNDERFLOW` に `cause: "device"`，`TIME_ERROR` に `outcome: "late_radiated"` を足す．
    - `TX_UNDERFLOW` の `cause` は `starved`（host が遅れた）と `lost`（host と装置の間で失われた）だけ（`design/07-radio-model.md:131`）．lease の starvation は `starved` に合うが，DRAM の underflow はどちらでもない．D5 の「別々に記録」は payload の値の決定を要する．
    - B7 の「発行の後に分かった遅れ」では電波が違う時刻に出る（B7 late）．`TIME_ERROR` の `late_at_device` は「その burst は何も出なかった」の意味（`:135`）で，合わない．
    - どちらも利用者に見えるエラーの見え方なので owner の項．
11. **Stop の上限と零の再生と，Stop の直後の repeat**（決定どうしの組み合わせの穴）．**解決**（owner 2026-12-08）：N に零の再生を含め，次の bench で STOP → 零の再生 → ACK を rate ごとに測る．Stop の直後の repeat は上限＋upload を順に足す．
    - B6 が測ったのは STOP → 確認だけ．#142 はその後に，時刻なしの零の再生を加える（K では確認と drain の後に発行し，ACK を 0.2 s 待った，`probe:1036-1043`）．
    - 1 MS/s では，候補 W（76.6 ms）に対して，確認の最大 69.2 ms＋零の再生 8 192 sample（8.2 ms）＋host が UNDERFLOW を読むまでの時間がかかる．B で radio が空いているとは限らない．
    - また D3 では，Stop の直後の repeat は upload を待つ．装置での最早は「確認（≤ W）＋upload」，純関数では「max(B，判定＋lead＋upload)」で，装置の方が最大 W だけ遅い（Mock が緩い，不変条件 35）．
    - upload を STOP の直後から始めてよいかは INFERRED．Replay は最後の transaction の後は DRAM を読まない（`axis_replay.v:963-965`）．
    - 規則が要る．D3 の式を変えるなら owner．
