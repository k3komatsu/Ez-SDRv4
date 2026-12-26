# 受信側の Replay — step 0 の設計（v3）

| 欄 | 値 |
|---|---|
| 状態 | **RX-1〜RX-5 は着地（2026-12-24）**．本文は着地の前の設計で，変えた点は §14.1 の後の「RX-2〜RX-5 の着地」が正．**step 0 で決めた設計（v3）**（AGENTS §9 step 0．Opus，effort max，2026-12-18）．v1 への review（Fable・Astra・Neon，三つとも FAIL：[reviews/rx0-fable-review.md](reviews/rx0-fable-review.md)，[rx0-astra-review.md](reviews/rx0-astra-review.md)，[rx0-neon-review.md](reviews/rx0-neon-review.md)）で v2，v2 への再確認（[Astra](reviews/rx0-astra-recheck.md)，[Neon](reviews/rx0-neon-recheck.md)，ともに FAIL）と owner の再確認-A・B で v3．決定は末尾の表，処分は [rx0-dispositions.md](reviews/rx0-dispositions.md)（v3 は「再確認（v3）」）．起草の依頼は [rx0-design-brief.md](reviews/rx0-design-brief.md)．v1・v2 の本文は `~/.cache/ezsdr-fixes/2026-12-18-rxreplay/` にだけある．新しい問いはない（§15） |
| 推す形（一行） | **案 A**：binding の opt-in（selector `rx_replay`．8c の `replay` は `tx_replay` に改名）．`start_rx` の `samples` で区切った segment を装置の DRAM に録り，**録り終えてから**読み出し，時刻つきの普通の block として届ける．録れた区間は **port ごとの fullness だけ**で決める（再確認-A）．`rx_replay` の stream は T0 から録らない（Q6）．Run の終わりには読み出さない（Q5′）．`samples` はどの radio でも受ける．Kernel は変えない |
| 根拠 | Ez-SDR は `main` の `447e56ec`（行番号はこの commit．`NN:<line>` は `design/NN-*.md`）．UHD は v4.10.0.0 の source（image `ezsdr-v4-dev:uhd4.10` の `/root/tmp/uhd-4.10.0.0`，`UHD/<path>:<line>`）．probe は `work/8c` の `plan/phase8c/tools/replay_probe/replay_probe.cpp`（`probe:<line>`）．bench は `bench/2026-12-07-8c-probe`，`2026-12-08-8c-b`，`2026-12-08-8c-1gbe`，`2026-12-08-n141`，`2026-12-18-b10` |
| 範囲 | X3xx の受信を装置の DRAM に録る radio（以下 **受信 Replay radio**）と，すべての radio の `samples`．MockRadio と UHD Module．8c の送信の Replay の振る舞いは変えない（open の配線を役ごとにし，arm の掃除に受信を足す．§8）．DDC/DUC と FFT は足さない（D6，D7） |
| 印 | VERIFIED：読んだ・測った（出典つき．bench は条件つき）．INFERRED：推論で，決める bench を §11.2 に書く |

---

## 1. 推す形（要約）

1. **選び方**（Q2）：selector に `rx_replay`（Bool，radio 全体，省くと false，MockRadio では `x3xx` だけ）．true なら受信 channel はどれも装置の Replay の port を一つずつ取り，DDC の出力を DRAM に録る．8c の `replay` は `tx_replay` に改名する（鍵だけ．最初の commit で振る舞いを変えずに）．二つは独立．一つの radio の中で受信の host と Replay は混ざらない．
2. **区切り**（Q3，Q6）：`start_rx` に param `radio.rx.samples`（wire の鍵．v2-1．Python は `samples=`）．segment は `[origin, origin + samples)` で，**上限はその segment に属する**（別の Stop の item ではない．§6.2）．どの radio でも受け，host radio では論理の cut．受信 Replay radio では必須で，`record_max_samples` 以下，`record_align_samples` の倍数．`rx_replay` の stream は T0 では止まっていて，`samples` つきの `start_rx` が頼んだ分だけ録る．
3. **届け方**：record が終わると（上限，Stop，overrun），radio が止まり入口が静まったのを `w_r`（装置の packet 一つ＋余裕．§6.1）で確かめ，**port ごとの fullness だけ**で録れた区間を決めて（§6.3．record の報告は async 行に残すだけ），DRAM を chunk ごとに読み出す．chunk は一 packet ずつの `recv` を Rust でつなぎ，再生命令の時刻の印，数，EOB で確かめ，stream の全 channel がそろってから一度だけ publish する．sample i の時刻は `origin + i`（比を掛ける）．生の受信と同じ link と二つの view（RM-2）．読み出しは radio 全体で一度に一つ，速さは宣言の `U_r` 以下．
4. **失敗の見え方**：segment の `[0, cut)` を重ならない区間に分ける（§6.3）：先頭の欠け（port ごとの開始の遅れ．UR-17 の missed start），届く区間，録れなかった末尾（tail の `radio.RX_OVERFLOW { cause: overrun }`），Run の終わりに届いていない区間（新しい tail `radio.RX_UNREAD { lost }`）．読み直しが尽きたら tail の `RX_OVERFLOW { cause: sequence }`．link の落ちは link が数える．
5. **資源**：port は送受で 2 まで（M5）．受信 Replay の RF の速さは RM-32 の和に入れず，読み出しは予算以下．よって 10 GbE で 2 ch × 200 MS/s，1 GbE で 200 MS/s．
6. **Run の終わり**（Q5′）：読み出さない．録っていれば radio を止め，読み出し中なら止めて吸い出し，届いていない区間を tail にする．stop は `JOIN_BOUND`（1 s）の中で返る．Spec は schedule の `start_rx`（`samples` つき）と，読み出しまで含む `duration` で書く．
7. **作らないもの**：ring，録りながら読む，Replay だけの verb，置き場所としての DRAM，Run の終わりの読み出し（§5）．

## 2. 事実

### 2.1 Ez-SDR の今（`447e56ec`，VERIFIED）

| 事実 | 出典 |
|---|---|
| `replay` は radio 全体の Bool の selector の鍵．schema の `replay` は envelope の object で，`ReplayTerms` は送信の五つが必須，ほかの項は refuse（`additionalProperties: false`） | RM-28 `07:326`，RM-20 `07:243`，`crates/ezsdr-radio/src/x3xx.rs:23`，`schemas/radio/envelope.v1.json:49-89,172` |
| RM-17 の受信の待ち `w` は block_len と packet（1 996）の短い方＋3 ms，100 ms まで．block_len は 1〜65 536（既定 2 000）．`rx_start_lead_ns` 10 ms，`min_timed_command_lead_ns` 5 ms | RM-17 `07:209`，`crates/ezsdr-radio/src/x3xx.rs:416-440`，`crates/ezsdr-radio-uhd/src/provider/mod.rs:312-316`，`src/profile.rs:18` |
| `plan_dram` は受信を数え port を byte より先に見る（1 GiB で 1 ch 268 427 264，2 ch 134 213 632 sample）．RM-32 は radio 全体で一本の link の予算（10 GbE 800 MB/s，1 GbE 100 MB/s） | RM-40 `07:412`，`crates/ezsdr-radio/src/replay.rs:58-78`，RM-32 `07:362` |
| `start_rx` は param を持たず，Mock は param があれば refuse．Python は `params: {}`．capture の既定の timeout は `n / rate + 1` s | RM-12 `07:150`，`crates/ezsdr-mock-radio/src/lib.rs:2008-2013`，`python/ezsdr/session.py:658-665,741-746` |
| Command の param は鍵の位置ではない．`Key` は二段以上（裸の `samples` は鍵にならない） | SB-2 `03:147`，`crates/ezsdr-kernel/src/spec.rs:80-91` |
| Provider は schedule を見ない（`PrepareContext` にない）．validate は target の役と update class だけ．schedule の Command は arm で Kernel の検査（SB-30 は鍵と値だけ）を通り，start で届く | `crates/ezsdr-kernel/src/module_api.rs:1168-1206`，SB-16 `03:189`，SB-30 `03:289`，KC-17/18 `06:256-258` |
| schedule の時刻は stream の**宣言した** SampleClock の rate で数える．channel のある stream は clock を宣言する | KC-16 `crates/ezsdr-kernel/src/coordinator/pipeline.rs:795-825`，RM-3 `07:57` |
| timeline の item は `Start`，`Stop`，`End`．`streaming()` は最後の状態が on か．受信は T0 から on．上限の置き場所はない | `crates/ezsdr-radio/src/timeline.rs:102-114,253-264,432-436`，RM-21 `07:271` |
| 後の segment の origin は `max(at, 前の cut＋lead, ready＋lead)`．missed start は `LATE_COMMAND` と `GAP_BEFORE`．「cut が保留なら missed start でなく時刻なしで止める」 | RM-25 `07:291`，UR-17 `18:372` |
| tail の `RX_OVERFLOW` は segment の終わりに出て，最初の欠けた sample の時刻．cause は 2 値，hot の形は 0 か 1 | RM-17 `07:209-215`，RM-22 `07:248`，RM-24 `07:285` |
| `connect` は T0 まで進めてから返る．`connected` に capability も envelope もない．ProviderInstance は `tree` と `sections` を持つ | `crates/ezsdr-server/src/lib.rs:365-377`，`protocol.rs:238-266`，`module_api.rs:496-523` |
| native の `setup` は Replay の入口の全部に upload の streamer をつないで commit し，`connect` も commit する．`ReplayHandle` は `control`，`send`，`drain` の mutex で，device の lock はない．`ReplayCall` は先に loss を見て lock を持ち越さない．報告の drain は device に一つで，報告を raw の async 行に一度書く | `crates/ezsdr-radio-uhd/cpp/replay.cpp:97-125,505-511`，`src/uhd.rs:837-849`，UR-28a `18:546`，UR-29a `18:601` |
| arm の零の再生は接続した送信 port だけ（UR-13d の文は「全 port」）．rate の確認は送信だけ（`check_rates(Dir::Tx)`）．`check_record` は零の領域しか見ない．reclaim は再生の STOP と報告の吸い出しだけで，radio の受信を止めない．host の送信の reopen は `uhd_usrp_get_tx_stream` を呼ぶ | `src/provider/replay/arm.rs:24-34,182-235`，`18:347`，`src/uhd.rs:930-945,1438-1450`，`src/provider/tx.rs:1056` |
| stop は control → tx → rx を各 1 s（`JOIN_BOUND`）で join．owner の thread は stream ごと | `src/provider/mod.rs:83,117-124,928-968` |
| RS-8a は各 step 5 000 ms．data thread が始めた終わりでは step 2 の間 Sink を回さない（KC-46b）．Simulation は step 2 の後に Provider の wake と Sink を回す | `04:138,153`，`06:464-465` |
| Sink の link は drop-class，既定 `drop_oldest`/64．DropNewest が refuse した block は次の carry に数える．`Block` の `Full` は次の turn で出し直す．生の受信は Full の間読み捨てる．link の空きは Provider に見えない | SC-21 `02:241`，`crates/ezsdr-server/src/catalogue.rs:306`，HD-5 `10:31`，SC-20a `02:237`，RM-38 `07:405`，`crates/ezsdr-kernel/src/stream/link.rs:119-136` |
| capture は届いた sample を gap と SampleClock をまたいで数える．Mock は sample を publish のときに計算し，wake を予約できる | HD-10 `10:44`，`crates/ezsdr-mock-radio/src/lib.rs:801-834,1003-1030` |
| spec 18 の表の「Not in scope」にまだ RFNoC Replay | `18:5` |

### 2.2 UHD 4.10 と X300（source．VERIFIED）

| 事実 | 出典 |
|---|---|
| `record` は範囲を置いて restart．構築の既定の範囲は offset 0・全メモリ（restart はしない）で，`record_restart` は最後に置いた範囲を使う．満ちると tready を下げる．FIFO は消えず（`.clear (1'b0)`），restart は数と番地だけを戻す．fullness はメモリに書き終えた byte（256 word の burst か，31 clock 待った残り）．入口の `tkeep`，timestamp，EOB は使わない | `UHD/host/lib/rfnoc/replay_block_control.cpp:184-190,223-239,549-550`，`UHD/fpga/usrp3/lib/rfnoc/blocks/rfnoc_block_replay/axis_replay.v:16-26,200-210,577-592,626,679-705,749-757`，`rfnoc_block_replay.v:241-250` |
| vendor：同じ領域は record を終えてから再生する | `axis_replay.v:58-79` |
| 再生は命令の時刻を最初の packet にだけ載せ，最後に EOB．時刻の入力はなく待たない．offset と長さは word（8 B）の倍数 | `axis_replay.v:47-50,83-92,1067-1070`，`replay_block_control.cpp:480-485,698-708` |
| record の報告は誤りの code だけ（handler は入力 port を log に出すだけ）．queue は block に一つで，読むと消え，満ちると古いものを捨てる | `replay_block_control.cpp:148-157,329-333,778-787` |
| radio の stop は待つ命令と進む受信を止め，命令の FIFO を消す．止まっている radio への stop は何も流さない．遅れた命令は `ERR_RX_LATE_CMD` で流さない．stop は任意の word で EOB．overrun は EOB と誤りで止まる．命令の word 数は 48 bit | `UHD/fpga/usrp3/lib/rfnoc/blocks/rfnoc_block_radio/radio_rx_core.v:19-20,172-183,486-489,530-538,563-569,579-604`，`rfnoc_block_radio_regs.vh:105` |
| radio の spp は atomic item の倍数に直る．Replay の入口は atomic item を word とする．DDC は atomic を扱わず，上流への命令の数を decimation 倍する．**DDC の出力の packet は入力と同じ長さ**（最後だけ短い）なので，出力の rate で spp sample ごとに一つ | `UHD/host/lib/rfnoc/radio_control_impl.cpp:236-251`，`replay_block_control.cpp:559-590`，`ddc_block_control.cpp:77-79,430-450`，`UHD/fpga/usrp3/lib/rfnoc/axi_rate_change.v:24-25`，`blocks/rfnoc_block_ddc/rfnoc_block_ddc.v:332-355` |
| `commit` は topology の確認と property の解決で，flush ではない．multi_usrp の `get_tx_stream` も commit する．rx streamer は最初の packet の metadata を返し，EOB で止まり，誤りを次に残す．`one_packet=false` は packet ごとに timeout を繰り返す | `UHD/host/lib/rfnoc/graph.cpp:286-298`，`UHD/host/lib/usrp/multi_usrp_rfnoc.cpp:410-421,493-495`，`UHD/host/lib/include/uhdlib/transport/rx_streamer_impl.hpp:150-203` |
| helper `dram::download` は失敗した chunk を丸ごと読み直す．例は port ごとの領域，`num_samps × rate_ratio`，時刻つき開始，fullness 待ち，`throttle` 0.25，NIC の落ちの注意 | `UHD/host/lib/rfnoc/dram/dram_helper.cpp:268-294`，`UHD/host/examples/python/rfnoc_rx_replay_samples_to_file.py:20-28,164-170,248-300,378` |
| X300：radio と DDC は 2 port，`replay0` は 2 port（ep4/ep5），1 GiB，64 bit．X410 X4_400 は 2 port の block が二つで 128 bit，X420 X4_1000 は 1 port が二つで 512 bit，N310 は 4 port で 64 bit．X4_400 は replay N と radio N だけ | `UHD/fpga/usrp3/top/x300/yaml_include/x3xx_radio_base.yml:38-59`，`x310_XG_rfnoc_image_core.yml:56-59`，`x400/x410_X4_400_rfnoc_image_core.yml:71-82`，`x420_X4_1000_rfnoc_image_core.yml:73-84`，`n3xx/n310_rfnoc_image_core.yml:83-88`，`UHD/CHANGELOG:26-31` |

### 2.3 v3（VERIFIED）

record は送信の upload にだけ使う．upload の前に「入口に溜まったものを流す」ため，`record_restart` と 250 ms の fullness の見張りを 0 になるまで繰り返す（`v3/cpp/uhd_usrp/looptx_rfnoc_replay_block.cpp:578-593`）．受信 Replay の振る舞いの要求はない（`v3/changelog/v3.0.17.md:59,85`）．

### 2.4 bench（VERIFIED，条件つき）

| 項目 | 結果 | 条件 |
|---|---|---|
| B10（12-18） | slot ごとに Replay と host の marker の onset の範囲が重なる（A：200 367〜200 370 と 200 367〜200 369，B：どちらも 200 327〜200 329）．record の誤り 0，fullness＝N．host の最初の sample は頼んだ tick ちょうど | X300 #1，10 GbE，200 MS/s（D＝1），N＝4 194 304，1 と 2 port，rate は C++ の graph で．幅は ±3 sample で，一 sample の一致は示さない |
| B4，B8（8c） | 2 port の再生 1.6 GB/s を 300 s．再生・upload の横で host の受信 200 MS/s は gap 0 | `bench/2026-12-08-8c-b`，`2026-12-07-8c-probe` |
| upload | 10 GbE 343〜373 MB/s，1 GbE 106.4〜106.7 MB/s（1 port） | `plan/phase8/bench-results.md`，`bench/2026-12-08-8c-1gbe/README.md:25` |
| n141 | 1 ch 200 MS/s の memory capture は静かな host で 19/20 が無欠．capture 二つでは落ちる（KL-5） | `bench/2026-12-08-n141/README.md` |

## 3. 本当の必要（数で分ける）

| 必要 | 今 | 受信 Replay で | 判定 |
|---|---|---|---|
| 1. link が運べない rate | 10 GbE で 2 ch × 200 MS/s は RM-32 が refuse．2 台も和で refuse（KL-14，#130）．1 GbE は 25 MS/s まで | 200 MS/s で 1 segment は 1 ch 1.342 s，2 ch 0.671 s（分け前は link によらない）．1 ch の分け前の読み出しは 10 GbE 約 1.3 s，1 GbE 約 10.7 s | **本物**．今は UHD の例を外で使うしかない |
| 2. host の落ち | 1 ch 200 MS/s は静かな host で 19/20．capture 二つ，disk，負荷では落ちる（KL-5） | record は host に触れず DRAM に切れ目なく入る．届けるのは宣言の `U_r`（実物の capture Sink が落とさない速さ，R3b）で，それより重い host では drop-class の link で落ちうる（KL-61 (e)） | **本物**．「無欠」は DRAM までで，届くのは `U_r` の受信と同じ確かさ |
| 3. 装置の中で送って受ける | Replay の送信＋host の受信 200 MS/s はできる（B8） | 送信 1＋受信 1 の Replay で，生の速さのものは link を渡らない | 本物．1＋1 まで |
| 4. 長い連続受信，ring，trigger 前 | host radio（KL-5 の範囲） | できない（`axis_replay.v:16-26`） | 作らない（Q1） |
| 5. 録りながら届く低い遅れ | host radio で足りる | — | 要らない |

**共通の形**：「時刻 t から n sample（n ≤ 分け前）を，後で届ける」区切った snapshot．これだけを作る．

## 4. 利用者に見える契約

### 4.1 binding と capability

- selector `rx_replay`：Bool，radio 全体，省くと false．true で，受信 channel のある装置ごとに受信 channel の数だけ分け前を取る（送信が先）．
- 受信 Replay radio だけの capability（RM-29）と RM-35 の規則：

| key | 値 | RM-35 |
|---|---|---|
| `radio.rx.record_max_samples` | 装置の中で一番小さい分け前（sample） | `UpperBound` |
| `radio.rx.record_align_samples` | word の sample 数（X300 は 2） | `Multiple` |
| `radio.perf.rx_readout_bytes_per_s` | `U_r`（R3b．`radio.perf.rx_bytes_per_s` 以下） | `UpperBound`（宣言 ≤ 測った速さ） |
| `radio.perf.rx_readout_fixed_ns` | `C_r`（R3a） | `LowerBound`（宣言 ≥ 測った費用） |

  `readout_ns = C_r + ceil(bytes × 10^9 / U_r)`（D3 の upload の項と同じ形）．宣言は遅い側なので，Mock は実機より早く届けない（§65 の 35）．
- **envelope**（再確認-B）：`replay: { tx?, rx? }`（その向きの Replay を使うときだけ）．`rx` は上の四つ（名は鍵の最後の段：`record_max_samples` など），`tx` は 8c の五つ（今の `replay` の中身）．RM-20 と `schemas/radio/envelope.v1.json` の `ReplayTerms`（今は送信の五つが必須で他を refuse）を改める．凍結前なので版は上げない．

### 4.2 Spec，Session，Python

- **Spec**（Q5′，Q6）：T0 からは何も録らない．schedule に `samples` つきの `start_rx` を置き，`duration` を「その時刻＋samples/rate＋`readout_ns`＋余裕」以上にする．schedule の時刻は stream の宣言した clock の rate で数える（KC-16．受信 Replay の stream も今どおり prepare で clock を宣言し，最初の segment の最初の block で origin が決まる）．

```python
spec["schedule"] = [{"at": {"clock": "radio", "offset_ticks": 0},
    "action": {"kind": "command", "ns": "radio", "target": {"kind": "resource", "resource": "radio", "path": "rx/s0"},
               "verb": "start_rx", "params": {"radio.rx.samples": 20_000_000}}}]
manifest = ezsdr.run(spec, profile, duration=1.0)  # 0.1 s of record, 160 MB of readout, margin
```

- **validate でも arm でも refuse できない**：Provider は schedule を見ず，Command の param は鍵の位置でなく，SB-30 は鍵と値だけを見る（§2.1）．schedule の `start_rx` は start のときに Provider に届き，そこで受け取りの refuse（`radio.COMMAND_REJECTED`，Manifest に残る）．`duration` の不足は前に分からず，Run の終わりの tail で見える（KL-61 (d)）．
- **Session**（`with` の中は 4 行）：

```python
import ezsdr
profile = ...  # a USRP binding whose selector has "rx_replay": true and "link_gbps": [10]
with ezsdr.connect(profile, rx={0: ezsdr.Stream([0, 1], sample_rate=200e6)}) as sdr:
    sdr.rx.stop()                              # a host radio ends its T0 segment; rx_replay is already stopped
    t = sdr.after(0.1)
    sdr.rx.start(at=t, samples=20_000_000)     # 0.1 s on two channels, into the device memory
    x = sdr.rx.capture(20_000_000, at=t)       # answered once the record has been read out
```

  `stop()` は host radio と同じ script にするため（受信 Replay では止まった stream の Stop で何もしない）．`connect` は T0 の後に返る（`lib.rs:372-377`）ので，v1 の「T0 の前の `stop()`」は誤りだった．2 ch × 200 MS/s は host radio では RM-32 が refuse し，1 ch なら同じ script が両方で動く（§59）．
- **Python**：`Rx.start(at=None, *, samples=None, frequency=..., gain=..., antenna=..., sample_rate=None)`．`samples` は何も送る前に確かめ（`int`，`bool` でない，1 以上），`params: {"radio.rx.samples": n}` で送る．docstring に「有限の segment は stream を streaming にしない」（§6.2）．
- **遅れ**：capture の答えは segment の終わり＋`readout_ns` の後（上の例で 0.1 s＋160 MB の読み出し）．
- **既定の timeout**（Q4）：受信 Replay radio の capture は「client が予約した最後の segment の終わりまで＋その `readout_ns`＋1 s」．client は `samples`，`at`，rate を知り，`U_r`，`C_r` は `connected` に足す envelope の `replay.rx` で知る（v2-5．今の `connected` に capability はない）．client の知らない待ち（Spec の schedule，前の読み出しの列）は含めず，明示の `timeout=` が優先．
- `next_at` は走っている SampleClock が要るので，読み出しの前の受信 Replay では `Error`（`session.py:668-694`）．snapshot には使わない．

### 4.3 refuse とその文（v2-6）

| いつ | 文 |
|---|---|
| construction | ``the layout's `rx_replay` must be a Bool``，``the layout's `tx_replay` must be a Bool``（旧鍵 `replay` は今の知らない鍵の refuse） |
| construction（port） | `RM-40: device 0 needs 3 Replay ports (2 transmit, 1 receive channel); its Replay block has 2` |
| UHD の arm（block がない） | UR-39 の R2 の文に `rx_replay` を入れる |
| 受け取り | `RM-12: start_rx on a receive Replay radio needs radio.rx.samples, the samples to record` |
| 同 | `RM-12: start_rx radio.rx.samples must be an Int of at least 1` |
| 同 | `RM-12: start_rx radio.rx.samples <n> is more than the <m> samples the device memory holds per channel of this stream (radio.rx.record_max_samples)` |
| 同 | `RM-12: start_rx radio.rx.samples <n> is not a multiple of <a> (radio.rx.record_align_samples)` |
| 同 | `RM-12: start_rx takes no param <key>` |
| UHD（止まらない port） | `UR-<n>: Replay port <p> did not stop recording; the radio is not usable until the device is opened again`（8c の R5 の形，`18:472`） |

受け取りの refuse は `radio.COMMAND_REJECTED` で何も予約しない（RM-13 と同じ）．parser は `ezsdr_radio` に一つ．

### 4.4 UX の三つの問い

1. **規則の ID を知らなくても次が分かるか**：どの文も値，上限，capability の key を名指す．弱いのは Spec の `duration` の不足で，Run の終わりの tail でしか見えない → KL-61 (d) と例に書く．
2. **Python は何行か**：snapshot 一つに 4 行．例 `python/examples/replay_capture.py`（2 ch × 200 MS/s．marker は同じ装置の **host の送信**から．送信 Replay を足すと 3 port で refuse．約 50 行，EA-19）．
3. **新しい KL は本当に利用者の限界か**：はい，KL-61 一つ（v2-7）．(a) segment は録り終えて読み出してから届く，(b) 1 segment は `record_max_samples` まで，ring も trigger 前もなく，segment の間は読み出しの分空く，(c) `samples` つきの `start_rx` が頼んだ分しか録らず，T0 に頼る script には何も届かない，(d) Run の終わりには読み出さず，読めていない区間は tail になる（Workaround：Spec は `duration` を最後の segment の終わり＋`readout_ns`＋余裕に，Session は capture を待ってから閉じる），(e) 読み出しは drop-class の link を通るので，重い host では DRAM にあった sample も落ちる（`link_dropped`），(f) Reactor の生の loop には使えない．KL にしないもの：settling の head（KL-47），SampleClock の増え方（KL-7 の Also）．KL-5，KL-14 の Workaround に一行，KL-58 は鍵の名だけ．

### 4.5 Manifest（v2-8）

`segments` の行は今のまま（RM-43，UR-30）．`stats` に `rx_record_samples`，`rx_readout_retries`，`rx_unread_samples`（event の本体が RS-34a で省かれても数は残る）．record の報告は UR-28a の drain が raw の `async` 行（`replay: true`，`channel: null`）に一度書くだけで，区間の判定に使わない（再確認-A）．envelope は `replay.tx`（8c の五つ）と `replay.rx`（§4.1 の四つ．RM-20，`envelope.v1.json`）．新しい event の kind は `radio.RX_UNREAD`（v2-3）．

## 5. 案と退けた案

| 案 | 中身 | 判断 | 理由 |
|---|---|---|---|
| **A** | 受信 Replay radio＋`samples` で区切った segment＋録り終えてからの読み出し | **推す**（Q1） | §3 の 1〜3 を満たす最小の形．Stream Contract，capture Sink，Kernel は変わらない．B10 が同じ順を示し，vendor の指示の内側 |
| B1 | DRAM を capture の置き場所（`MemoryDomain`）に | 退ける | Vision §6 は DRAM 管理を Core から出す．record には時刻も block もない（HD-7） |
| B2 | capture の request を Kernel が Provider に回す | 退ける | Kernel の変更．Module は契約でだけ話す（§65 の 12）．v1 の Q5 はこれを裏で要していた |
| B3 | UHD Module が Sink の役も持つ | 退ける | HD-10 の seam，carry，store を二重に持つ |
| C | follow mode で録りながら読む | 後で | 未測で制約が多い（`axis_replay.v:58-79`）．足すと届く時刻が早まり，Reactor の発火，seam，cancel の時刻は変わる．block と gap の形は変わらない |
| D | 区切らない | 退ける | Stop は届いた時刻に効くので n で切れない |
| E | 受信 Replay だけの verb | 退ける | host radio が refuse する verb は §59 を壊す |
| F | ring，trigger 前の記録 | できない | 満ちると止まり，restart は先頭から |
| G | 作らない | 退ける | D9＝A′ |
| H | `replay` の型を `"tx" \| "rx" \| "both"` に | 退ける（Q2） | 改名と `rx_replay` を採った |
| I | Run の終わりの読み出しに Provider の deadline を宣言 | 退ける | Q5′ で読み出さない |
| I′ | `record_max_samples` を 4 s × `U_r` で切る | 退ける（Q5） | 1 GbE の全員を縛る |
| J | Run の終わりに未配達の先頭から 4 s 読む（Astra B1，Neon B1） | 退ける（Q5′） | stop の中の block は Simulation と KC-46b で届かない |
| K | `rx_replay` も T0 から録る | 退ける（Q6） | Session の最初の capture が分け前いっぱいを待つ（1 MS/s で 268 s） |
| L | DropNewest が refuse した block を出し直す | 退ける | link は次の carry に落ちたと数える（HD-5）．後で同じ sample を届けると食い違う |
| M | 装置ごとに一つの受信 Replay の owner | 退ける | 一つの読み出しが他の stream の Stop と開始を止める（§8.2） |
| N | 読み出しを一つの native 呼び出しにして device の lock で並べる | 退ける | その lock はなく，`recv` の待ちが送信の lease と STOP を止める（§8.1） |
| O | record の報告で遅れと overrun を分け，cut を決める | 退ける（再確認-A） | queue は block に一つで port も時刻もなく（`replay_block_control.cpp:778-787`），同じ装置の別の stream が吸う．帰属できない |

## 6. 時刻，gap，満杯

### 6.1 始まりと sample の時刻（安全な record の始め方）

- origin は RM-25 のとおり（ready は §7.4）．sample i は root の `O + i·p/q`（X3xx は p＝D，q＝1）．device の timestamp は読まず，遅れて `i1` から録っても O は動かない．
- **窓 `w_r`**（静まりと開始の確認．`ezsdr_radio` の一つの関数，Mock も同じ値）：装置の packet 一つ＋3 ms．packet は Replay の道の radio の spp（open が word の倍数に決めて読み返す．X300 は 2 032：radio の出口が Replay へ 8 192 B．host の道の 1 996〈8 000 B〉とは違う．RX-0 の bench 2026-12-21 の `RXFACTS`）で，DDC は出力の packet を入力と同じ長さにする（`axi_rate_change.v:24-25`）．`x3xx::rx_wait_ticks(spp, spp, …)` で，**block_len を渡さない**：RM-17 の `w` は block_len＝1（`provider/mod.rs:313-315`），D＝2040（98.04 kS/s）で 3.01 ms だが packet は 20.73 ms かかり，正常な record を「始まらない」，動く radio を「静か」と誤る．`w_r` は 200 MS/s で 3.01 ms，1 MS/s で 5.03 ms，D＝2040 で 23.73 ms（100 ms の上限の下）．DRAM への書きは µs の桁（256 word の burst か 31 clock 待ち：`axis_replay.v:200-210,693-705`）．
- **掃除**（port ごと．入口の残りを捨てる）：`record(base_p, 分け前_p)` で**分け前全体**を範囲にしてから restart し，fullness が `w_r` の両端で 0 になるまで繰り返す（`v3/` の code の形，§2.3．回数と絶対の期限に上限，超えたら port は使えない，§4.3）．`4·samples` の範囲では満ちて止まり（`axis_replay.v:693`），8 B の record で 1 packet（8 128 B）の残りに約千回の restart が要る．掃除は arm（§8.4）と各 segment の**読み出しの後**（§7.4）．その後 radio は止まり命令もないので，入口に来るものはない（INFERRED．R5，R9 で次の record の**中身**を見る）．
- **record の始め**（port ごと．窓を待たない）：(1) radio の channel が止まり port が掃除済み，(2) `record(base_p + 4·s_p, 4·(samples − s_p))`（`s_p` は §6.3．初めは 0），(3) fullness 0 を一度読む（でなければ掃除から．間に合わなければ §6.4），(4) radio に `NUM_SAMPS_AND_DONE`，`num_samps = (samples − s_p) × D`，時刻 `O + s_p·D`（`Radio#slot` の port fe，§8.1）．control の呼び出し数回（1 ms 以下と INFERRED．R6）なので，arm の後の最初の segment も D＝2040 も untimed の lead 10 ms が命令の lead 5 ms を割らない（`x3xx.rs:439-440`．v2 は窓を二つ待って割った）．
- **なぜ要るか**：FIFO は消えず，restart は数を戻すだけで，範囲は最後に置いたもの（既定は offset 0・全メモリ：`replay_block_control.cpp:184-190,549-550`，`axis_replay.v:577-592,679-690`）．残りは領域が満ちて入力が待ったときと，Stop や kill で packet が途中のときに生じる．
- 中身：DDC が atomic item を渡すかは INFERRED で，R1 は onset だけでなく中身（tone の位相の切れ目 0）を見る．
- **最初の sample が O であること**：D＝1 で ±3 sample の中で一致（B10）．一 sample の一致と D > 1 は INFERRED（R1）．settling の head（KL-47）も同じ（R1）．

### 6.2 終わりと，上限の属し方

- **上限は segment に属する**（共有の `timeline`，両 Provider）：`Start` の item は `bound`（省くと上限なし）を持ち，効くと segment は `origin + bound·比` で終わる予定になる．それより早く Stop，End，loss が切ればそこで終わり，上限は segment と一緒に消える．**他の segment を切らない**．
- `streaming()`＝予約済みの item を再生した最後が**上限のない** segment で on．有限の segment の間は streaming でないので，`start_rx` を受け，cold の値は staged になって後に予約した start に移る（前に予約した segment は予約のときの値のまま．RM-21）．
- 有限の segment の後ろの start は，予約のときに効く時刻 `e = max(at, now, その時点で予定された上限の時刻)` を決め，origin は RM-25 の `max(e, 前の cut＋lead, ready＋lead)`．床 `e` は後の Stop で動かない．origin は RM-25 の式で計算し直すので，前が早く切れると `e` の方へ最大 R＋L（X3xx で約 15 ms）寄りうる（v2-2′）．例（Astra B3）：A＝`[100, 1100)`，200 で Stop，300 から B → A は 200 で切れ，B は 300＋lead（と ready）から，1100 は何も切らない．A の終わりの前を `at` にした B は 1100 の後に並ぶ．
- refuse された有限の start（RM-25 の halt）は自分の上限まで止める．
- **host radio**：T0 の segment は上限なしのまま（Stop までは start を refuse）．有限の segment の cut は論理の cut で，uhd-rx は今の保留の cut の道で cut まで届けて時刻なしで止める（奇数と 1 sample も可）．UR-17 の「cut が保留なら missed start ではない」から **segment 自身の上限を除く**．
- **受信 Replay radio**：初めは off（Q6）．どの segment も有限．

| 何で終わるか | cut | 届くもの |
|---|---|---|
| 上限 | `O + samples` | `[O, cut)` のうち録れた所（§6.3） |
| `Stop` | RM-16 の「扱った後の最初の sample」（扱うときに読んだ装置の時刻）．radio は port ごとに，その時の fullness で `g_p`（§6.3）が cut に届いたら，届かないまま cut の時刻＋`w_r` を過ぎたらその時に時刻なしで止める（UR-17 の保留の cut の形．`c ≤ s_p` ならすぐ．報告は見ない） | `[A, cut)`（早く止まった port があれば §6.3 の tail）．cut の後は捨てる |
| Run の終わり | 録っていれば Stop と同じ | Run の途中に読み出した分．残りは tail（§8.3） |
| `abort` | RM-16 の「まだ届けていない最初の sample」 | もう何も届かず，tail もない |
| device loss | loss の時刻 | publish 済みの block |

Stop は終わった segment の読み出しを止めない（その sample は cut の前にある）．

### 6.3 区間と分け方（port ごとの fullness だけ．再確認-A）

判定は port ごとの fullness と自分の Stop だけ．record の報告（port も時刻もない）は UR-28a の drain が async 行に一度書くだけで，出し直し，cut，分類に使わないので，同じ装置の別の stream が吸っても判定は変わらない（S23）．overrun は EOB，`ERR_RX_OVERRUN`，停止で，再開しない．

- **物理**：port p の開始 index `s_p`（命令の時刻の index．初めは 0，出し直しは §6.4 の `i1`，cut まで始まらなければ c）と，静まって（fullness が `w_r` の両端で同じ．上限どおりなら一度で．絶対の期限つき）から読んだ word 数 `W_p`（fullness ÷ 8 B）．
- **port の保証の終わり** `g_p`：上限どおり（`2·W_p = samples − s_p`）なら `s_p + 2·W_p`．それ以外は半分の word を見分けられない（`tkeep` を使わない）ので最後の word を外して `s_p + 2·(W_p − 1)`（`W_p`＝0 なら `s_p`）．2 は X300 の align．
- **論理の cut** c：§6.2（上限なら samples）．
- **共通の保証区間** `[A, B)`：`A = max s_p`，`B = min(c, min g_p)`．A ≥ B なら空．1 ch も同じ式．
- **publish 済みの位置** P：link が受けたか落とした最後の block の終わり（`Full` で捨てた block も含む．Q-B）．読み出しの前は A．chunk の途中にもある．

`[0, c)` を重ならない区間に分ける（長さの和は c）：

| 区間 | 見え方 |
|---|---|
| `[0, A)` 先頭の欠け | 出し直しがあれば `LATE_COMMAND`（§6.4）．届く最初の block に `GAP_BEFORE`，`lost`＝A（SC-13，UR-17）．共通区間が空なら block がないので，`LATE_COMMAND`（あれば）と行（RM-43）だけ（host radio と同じ） |
| `[A, P)` publish 済み | block．drop-class の link が落とした分は link が数える（`link_dropped`，HD-5）．`RX_UNREAD` にも tail にも入れない |
| `[P, B)` 録れて届いていない | 読み出しが続けば block．Run の終わりなら `RX_UNREAD { lost: B − P }`，時刻は sample P（§8.3）．読み直しが尽きたら tail に入る（§6.5） |
| `[max(A, B), c)` 録れなかった末尾 | segment の終わり（読み出しの後）に tail の `RX_OVERFLOW { overrun, lost: c − max(A, B) }`，時刻は sample `max(A, B)`（RM-17 の形）．Stop のない短い record は overrun とみなす（装置が自分で早く止まるのは overrun だけ） |

- 2 ch は SC-14 のまま両方を `[A, B)` で切り，良い側の余りは捨てる．segment の中では再開しない（MR-21 と違い，装置に合わせる）．
- 例（Astra M4，Neon N-2）：samples＝1 000，s＝(0, 100)，port 0 が 79 で overrun（W＝40，g＝78）→ A＝100，B＝78 で空．`[0, 100)` は `LATE_COMMAND`，`[100, 1 000)` は tail（overrun，lost 900）．Stop が 100 の前なら `s_1`＝c で `[0, c)` 全体が先頭の欠け（二度目の遅れも同じ．overrun と呼ばない）．

### 6.4 開始の遅れ（port ごと，fullness だけ）

- **確認**：命令の時刻 T（初めは O）＋`2·w_r` に port の fullness を読む．F > 0 なら始まった（`samples − s_p` < spp でも最後の packet が `w_r` の中に着く）．報告は見ない．
- **F＝0**（遅れた命令を radio は流さない：`radio_rx_core.v:530-538`．理由は問わない）：その radio に時刻なしの stop（命令の FIFO も消す．止まった radio には何も起きない：`radio_rx_core.v:183,486-489`），`w_r` 後にもう一度読む．F > 0 なら遅く着いただけの短い record（§6.3．起きないはず：INFERRED，R6）．F＝0 なら：
  - cut（Stop，Run の終わり）が保留なら missed start でない（UR-17）：`s_p`＝c．
  - でなければ出し直す：`i1`＝`⌈(now + rx_start_lead − O)/比⌉` を align に上げ，**時刻も `T1 = O + i1·比` に揃える**（揃えないと奇数の index で DRAM の `i1` に sample `i1 − 1` が入る．RM-25，SC-13）．`T1` が上限の時刻以上なら命令を出さず `s_p`＝c（host radio と同じ），未満なら `s_p`＝`i1` で §6.1 の (2)〜(4)（radio は何も流していないので掃除は要らない）．どちらも `LATE_COMMAND { requested: O, applied: T1 }` を一つ（同じ確認で遅れた port は同じ T1）．出し直しも同じ確認を受ける．
- 始まった port は録り続ける．共通区間が空と決まったら（ある `s_p`＝c），残りの port もその時に止める．
- host radio の有限の segment は一つの port の同じ規則（UR-17 の missed start から自分の上限を除く．§6.2）．

### 6.5 読み出し

- 論理の区間 `[A, B)` を転送では word の境へ外に広げ（`config_play` は word の倍数でないと refuse），publish の前に切る．A は align の倍数で，奇数の B もそのまま届く（`B ≤ g_p` なので最後の word は完全）．
- port ごとの chunk k：`config_play(base_p + off_k, len_k)` と，chunk の最初の sample の時刻を載せた `NUM_SAMPS_AND_DONE`（時刻は印だけ）．FFI は一つの port の**一 packet**（`one_packet=true`）で，chunk は Rust がつなぐ．呼び出しの timeout は `min(w_r, 期限 − now)`，chunk の**絶対の期限**は命令＋`readout_ns(len_k)`＋`w_r`．packet の間で Run の終わり，abort，loss を見る（Session の Stop は終わった segment の読み出しを止めない）．受けるのは，最初の packet の時刻が合い，数が `len_k`，最後に EOB，誤りなしの chunk だけ．全 port の chunk k を受けてから，両 channel の block を順に publish する（P は block ごとに進む）．
- 失敗（期限切れ，短い，sequence，時刻違い，EOB なし）：その port を STOP し，packet の来ない `w_r` か EOB まで吸い（絶対の期限つき．超えれば止まらない port，§4.3），chunk k を丸ごと読み直す．古い命令の packet は先頭の時刻が違うかないので捨てる．chunk ごとの上限 R（値は R3a の後に owner）を超えたら残りは届けず，segment の終わりに tail 一つ：`[P, c)`，cause は B < c なら overrun，でなければ sequence（RM-17 の優先）．続く失敗はたいてい link の loss で，その後は loss の道（UR-29）．
- **link**：`Block`（Executor，Processor）も host の受信と同じ RM-38：`Full` の間の block は捨て，次に受けた block に `GAP_BEFORE` と lost，`LINK_BACKPRESSURE` を segment に一つ（owner 決定 Q-B．待つと遅い受け手一つが radio 全体の列と次の segment を遅らせ，予約のときに決めた ready が守れない）．drop-class（Sink）は空きが見えないので `U_r` で流し，落ちた分は link が数える（出し直さない．HD-5）．
- 速さ：chunk k の命令は「始まり＋k の前の byte／`U_r`」より前に出さない（host で刻む．`throttle` に頼らない．`C_r` は足さない）．chunk の大きさは link ごとに，port の数 p で「p × 一 chunk を読む時間 ≤ `C_r`」と「chunk の byte ÷ 読む時間 ≥ `U_r`」を満たすよう選ぶ．こうするとどの block も Mock（§9.1：始まり＋`C_r`＋前の byte／`U_r`）より早く届かない（owner 決定 Q-C）．

### 6.6 読み出し中の受信，restart，続けての record

- 別の stream（別の port）は読み出しの間も録れる（別の領域．同時の書きと読みは R10）．
- 同じ stream の次の segment は前の読み出しと掃除（§6.1）が終わるまで録らない（同じ領域）．宣言より遅れたら命令を出さずに待ち，UR-17 の missed start になる．上書きしない．
- 続けての record は segment の列で，間は読み出しの分空く．

### 6.7 SampleClock（KL-7 の Also）

一つの segment に一つ（RM-25）．宣言した clock（RM-3）は最初の segment のもの．読み直しと missed start では増えない．snapshot を繰り返すと Run あたりの数は増えやすい（KL-7 の Also）．

## 7. 資源と並行

### 7.1 port と分け前（M5）

| layout（一台） | port | 分け前（1 GiB） |
|---|---|---|
| 受信 1 | 1 | 268 427 264 |
| 受信 2（1 stream でも 2 stream でも） | 2 | 134 213 632 ずつ |
| `tx_replay` の送信 1＋`rx_replay` の受信 1 | 2 | 134 213 632 ずつ（送信が先） |
| 送信 2＋受信 1，送信 1＋受信 2 | 3 | refuse |

零の領域の守り：(1) 零は送信 port があるときだけ書く，(2) 分け前は零に重ならない（`rp_02`），(3) **record と再生の範囲は毎回その port の分け前の中**（`ezsdr_radio::replay` の一つの関数．今の `check_record` は零しか見ず，隣の分け前を守らない）．

### 7.2 DRAM の帯域

2 port の record は書き 1.6 GB/s，record＋再生と record＋読み出しは 1.6 GB/s，record＋upload は 1.2 GB/s 以下で，memory port 2.4 GB/s の中．読みは B4 で VERIFIED．書きと同時は INFERRED（R2，R4，R10）．

### 7.3 link と RM-32

- RM-32：受信 Replay の RF の速さは和に入れない（一文）．その radio の受信の向きに乗るのは読み出しだけ．
- 読み出しは **radio 全体で一度に一つ**，segment を**予約した順**（radio ごとの `readout_free_at`．8c の link の予定と同じ形．owner 決定 Q-A）．よって装置と link がいくつでも和は一本の予算の下（#130 は触らない）．link ごとの並びは後で．
- upload は逆の向き．送信の lease の鎖と読み出しの同時は R4．

### 7.4 次の segment の ready

`ready = max(cut の時刻 + 2·w_r, 列が空く時刻) + readout_ns(その segment の byte) + w_r`（静まり，列，読み出し，掃除）．最初の segment は arm の終わり（掃除を含む．T0 の前）で，record の始めは窓を待たないので untimed の start も D＝2040 で間に合う．掃除の終わりが origin − 命令の lead を越えたら命令を出さず UR-17 の missed start（上書きしない．掃除が ready をわずかに越えるのは普通：RX-0 の bench で 0.3〜0.8 ms．RX-2 の brief）．次の origin は RM-25．関数は `ezsdr_radio::replay`，Mock と UHD が同じものを呼ぶ．

## 8. lifecycle と FFI

### 8.1 C++ の層（`cpp/replay.{h,cpp}`）

- **open に役の表**：port ごとに「送信（slot）」「受信（slot，front end）」「使わない」．open は graph と block を取り，送信 port にだけ upload の streamer を作る．送信は streamer → `Replay:p`，`Replay:p` → DUC → radio．受信は `Radio#slot:fe → DDC#slot:fe → Replay:p`（`connect_through_blocks`）と `Replay:p` → 読み出しの rx streamer．**最後に一度 commit**．Run の中では切りつなぎも commit もしない（今の `setup` と port ごとの `connect` の commit を置き換える）．fe は layout の front end の radio port（`basic_rx`/`lf_rx` の 0 と 1，RM-28）で，命令も同じ対応．受信 port の radio の spp を word の倍数に決めて commit の後に読み返す（§6.1 の `w_r`）．v1 の「commit は flush する」は取り下げ．
- **関数**（UR-3b の表）：`ezsdr_replay_open`（役の表を受け，受信 port の spp を返す形に），`ezsdr_radio_rx_cmd(slot, fe, mode, nsamps, at_ticks)`（radio の block の `issue_stream_cmd`．C API には RFNoC の radio がない），`ezsdr_replay_record_poll`（報告を待たずに吸う．UR-28a の drain だけが呼ぶ），`ezsdr_replay_play_rx(port, offset, nsamps, at_ticks)`（`config_play` と時刻つき命令），`ezsdr_replay_recv(port, buf, max, timeout)`（**一つの port の一 packet**，`one_packet=true`．数，metadata，失敗の種類．`false` は packet ごとに timeout を繰り返し一回の上限にならない：`rx_streamer_impl.hpp:161-195`）．`record`，`restart`，`fullness`，`stop` は今ある．
- **lock**：register の呼び出しは `control`（短い），`recv` は受信 port ごとの lock，`send` と `drain` は今どおり．`recv` の待ちは送信の lease の発行と STOP を止めない（形は VERIFIED．UHD が register と `recv` の同時を許すことは INFERRED，R4）．
- **loss と持ち主**：どの呼び出しも `ReplayCall` を通る（UR-29a）．`recv` は一 packet で timeout は `w_r` 以下なので，loss と Run の終わりは packet の間で見える．読み出しの streamer は open で作り teardown で放し，loss では今の UR-3b のとおり漏らす（一度だけ）．`recv` の buffer は呼び出しの間だけ Rust の持ち物．
- **rate**：Module は C API の `uhd_usrp_set_rx_rate` で決め，multi_usrp の chain の DDC が受ける（`multi_usrp_rfnoc.cpp:1314-1325`）．DDC の出口が Replay でも効くことは INFERRED で，R1 は同じ道で rate を決める．

### 8.2 owner の thread

- 今どおり stream ごとに一つ（`uhd-rx-s{k}`）．受信 Replay の stream では host の受信の代わりに Replay の道を走らせ，port ごとの record の状態を持つ．別の stream は止め合わず，判定も他の stream に左右されない（§6.3）．radio 全体の読み出しの列は core に置く（mutex と condvar）．record の報告は UR-28a の drain（device に一つ．受信 Replay の owner も turn で呼ぶ）が行に書き，どの owner にも渡さない．
- turn は次の時刻（開始の確認，上限＋`w_r`，読み出しの番，次の start）を期限に待ち，control（Stop，End，予約）で起きる．segment ごとに：record の始め（§6.1）→ 開始の確認（§6.4）→ 上限か Stop まで（Stop は §6.2 の形で止める）→ 静まりと区間（§6.3）→ 列の番 → chunk（§6.5）→ tail，行，`stats` → 掃除（§6.1）．

### 8.3 Stop，abort，Run の終わり（Q5′）

- Session の Stop：録っている segment を切る（§6.2）．終わった segment の読み出しは続く．
- **Run の終わり**（`Provider::stop(Orderly)`）：**読み出さず，掃除もしない**（途中の掃除も restart の間でやめる．次の arm がする）．segment ごとに：録り中なら §6.2 の Stop の形で radio を止め，静まって fullness を一度読む．出し直しの待つ命令は消す．列で待つ segment はそのまま．読み出し中ならその port を STOP し，`w_r` か EOB まで吸う（絶対の期限つき）．何も publish しない．tail は §6.3 の分け方：`[P, B)` は `RX_UNREAD { lost: B − P }`（列で待つ・録り中の segment は P＝A．link の落ちは入れない），`[max(A, B), c)` は `RX_OVERFLOW { overrun }`．時刻はその最初の sample（block がなければ primary root．RM-17 の形）．clock は cut で終え，行と `stats` を書く．
- Run の途中に publish した chunk は link に渡っている（Q5′ の読み方，v2-4．drop-class の link の落ちは KL-61 (e) で `RX_UNREAD` ではない）．
- 時間：呼び出しは短く（`recv` は一 packet で `w_r` ≤ 23.73 ms，register は数回），待ちはどれも絶対の期限つきなので，rx の段は D＝2040 でも約 4·`w_r`（95 ms）で `JOIN_BOUND` 1 s の中に返り，三つの段で 3 s 以下（RS-8a の 5 s の中）．deadline の宣言は要らない．呼び出しが止まれば今どおり detach し UR-3b のとおり漏らす．stop の中で何も publish しないので，KC-46b と Simulation の step の順は関係しない．
- abort は読み出さず tail もない（RM-16 の abort の cut）．

### 8.4 device loss と KL-60

- record 中の loss：その segment は何も届かない（`DEVICE_LOST`，行は loss で終わる．UR-30）．読み出し中の loss：publish した block だけ．test を一つ足す．
- kill：上限つきの命令は上限まで録り続ける（一番低い rate，D＝2040 で 1 ch の分け前は約 2 738 s．`x3xx.rs:54-59`）．次の arm の掃除が止める．
- **arm の掃除**（送信でも受信でも Replay radio は毎回）：(1) 装置の全 `Radio#slot:fe` の受信に時刻なしの stop，(2) 全 port の再生を STOP（今どおり），(3) `x3xx::RX_WAIT_MAX_NS`（100 ms．前の process の rate は分からないが，D＝2040 の `w_r` 23.73 ms を覆う）待つ，(4) 役の表で**使う port ごとに** `record(base_p, 分け前_p)` を置いてから restart を静まるまで（§6.1．範囲を置かない restart は既定の offset 0・全メモリに書き，他の分け前と零を壊す：`replay_block_control.cpp:184-190,549-550`．使わない port は restart しない），(5) 読み出しの streamer と報告を吸う，(6) 送信 port があるときだけ零の書き込みと**接続した送信 port** の零の再生（UR-13d の文を `arm.rs:219` に合わせる）．rate の確認は向きごと：`check_rates(Dir::Tx)` と，受信 port があれば `check_rates(Dir::Rx)`（受信だけの Replay でも．今は送信だけ：`arm.rs:218`）．rollback は全 port の STOP と radio の受信の stop．reclaim の settle（`uhd.rs:930-945`）は (1) だけ（record の掃除は次の arm が自分の範囲で）．零は (1)〜(4) の後に書くので古い record に上書きされない．役が変わった再 open も同じ順．
- KL-60：落ちるのは open 自体（`KNOWN_LIMITATIONS.md:44-50`）で，掃除は次の record の中身を守るだけ．KL-60 は変えない．R7 で長い record 中の kill の後の open を数える．
- 止まらない port（fullness が繰り返しの後も動く）は再 open まで使えない（§4.3）．

## 9. Mock と FakeDevice

### 9.1 MockRadio（`x3xx` の `rx_replay`）

- **record**：生の受信と同じ時に同じ規則（read floor，channel，fault，head）で sc16 を計算し，publish する代わりに**貯める**（上限は分け前）．MR-35 の floor は変わらず，送信の履歴を長く持たない．
- **読み出し**：読み出しの始め E（`max(cut の時刻 + 2·w_r, 列が空く時刻)`，§7.4）から block j を `E + C_r + ceil(j までの byte × 10^9 / U_r)` に `schedule_wakeup` で一つずつ publish（radio の `readout_free_at` に並ぶ）．Simulation でも決定的．宣言は遅い側なので実機より早く届けない．
- **Run の終わり**：読み出しの wake を消して §8.3 の tail を出す（step 3 の drain には何も残らない）．
- fault：record 中の `rx_overflow` は radio が `k_f` で止まったとして `W`＝`⌈(k_f − s_p)/2⌉` を §6.3 の関数に渡し（UHD と同じ保証の終わり），その区間を届けて tail，再開しない．`rx_sequence_error` は受信 Replay では `applied: false`．`device_lost` は publish 済みだけ．新しい MR 規則を一つ，MR-2/3/20/21/27 に一文ずつ．

### 9.2 FakeDevice（`fake_replay.rs` に足す）

装置の状態と生の観測だけを返し，Provider の期待を先回りしない：record の範囲（既定は offset 0・全メモリ．範囲を置かない restart はそこに書く），範囲が満ちると止まる入口，時刻つき命令から出力の packet（spp sample）ごとに増える fullness（最初の packet まで 0），遅れ（0 のまま），stop，index m の overrun，port ごとの違い，port のない報告の queue（device に一つ，読むと消え，満ちると古いものを捨てる），restart を繰り返さないと次の record の先頭に入る古い word．読み出しは一 packet ずつで，最初の packet にだけ時刻のある packet と EOB，sequence の誤り，timeout，遅れて着く多数の packet，STOP の後に着く古い packet，違う時刻．stop が効かない port．

### 9.3 parity

Mock と FakeDevice に同じ Session の列（§14.2）を流し，届く block（index，時刻，flag），event，行，`stats` が同じ（届く host の時刻は比べない）．Mock の受信 Replay と Mock の host radio で同じ `start(samples)`＋`capture` が同じ sample を返す．実機では B10 を test にする（onset が同じ index，rate ごと）．

## 10. 既存の約束との照合

| 規則 | 変わること | 利用者が見るもの |
|---|---|---|
| RM-3 | 変えない（受信 Replay の stream も clock を宣言し，最初の segment が使う） | schedule の時刻が数えられる |
| RM-10，RM-11 | 新しい kind（N3）．`RX_OVERFLOW` の cause と hot の形（RM-22，RM-24）は変えない | Run の終わりの tail |
| RM-12 | `radio.rx.samples`（両 radio）．受信 Replay では必須 | `start(samples=)`，§4.3 |
| RM-16，RM-17 | 上限は segment の cut．Stop は port の保証の終わりが cut に届いてから止める（報告は見ない）．受信 Replay は segment の中で再開しない．受信 Replay の窓は `w_r`（packet で，block_len を見ない．RM-17 に一文） | — |
| RM-21，RM-25 | `streaming` は「最後が上限のない segment」．有限の間も start と cold を受け，後ろの start の効く時刻を予約で決める．受信 Replay は初め off．ready に読み出しと掃除（§7.4） | Stop なしで次の `start` |
| RM-20，RM-28，RM-29，RM-35 | 改名，`rx_replay`，四つの capability と規則名．envelope は `replay: { tx?, rx? }`（`envelope.v1.json` の `ReplayTerms` と schema の test．版は上げない） | binding の鍵，Manifest と `connected` の envelope |
| RM-32，RM-38，RM-40 | RF の速さは和に入れない．読み出しは radio 全体で一つずつ予約の順，`Full` は捨てて gap（Q-A，Q-B）．`readout_ns`，分け前の範囲，掃除の範囲と手順 | 2 ch × 200 MS/s |
| **変えない** | RM-43，SC-6・12・13・14・18・20・20a・20b・21，HD-5・10・11，RS-8a・13a・19・34a・48，KC-46・46b，KL-7・8・21・22・47 | gap は生の受信と同じ形 |
| MR-2/3/20/21/27，新しい MR | record の時の計算，遅れた届け方，Run の終わり | Simulation でも遅れて届く |
| UR-2b/2c/3b，UR-13d | 役の表の open，一度の commit，spp，関数（`recv` は一 packet），`recv` の lock．掃除の範囲．零の再生は接続した送信 port だけ（文を code に）．受信の `check_rates` | — |
| UR-17，UR-28a，UR-29，UR-30 | missed start を有限の segment と port ごとに（fullness で決め，T1 を index に揃える．自分の上限は保留の cut でない），record の報告は drain が行に書くだけ，掃除に radio の受信の stop，`stats` 三つ | `LATE_COMMAND`，async 行 |
| UR-33b〜e，UR-34，UR-39，spec 18 の表 | FakeDevice，hardware test，文，「Not in scope」から Replay を消す | — |
| EA-10，EA-16，EA-17，EA-19 | `connected` の envelope（N5），`samples`，既定の timeout，例 | §4.2 |
| D1〜D5，D9，M5，零の守り，Q8，Q10 | 同じ形（binding の opt-in，区切りと Stop，`C＋⌈byte/U⌉`，RM-32 に入れない，上限つきの命令が自分で止まるので lease は要らない，port は 2 まで）．守りの (3) を分け前の範囲に．Q8 は止まらない port に．Q10 の受信版は要らない | 送信 2＋受信 1 は refuse |
| KL | KL-5・14 の Workaround，KL-47 の When，KL-58 の鍵の名，KL-61．KL-60 は変えない．KL-8 は来ない（device の timestamp を読まない） | — |
| §65 | 4・31，6・38・41，7・35，8，12，18，32，33，34，40（v1 と同じ） | — |

## 11. 実機の証拠

### 11.1 VERIFIED

- Replay の record と host の capture の onset の範囲が ±3 sample の中で重なる：200 MS/s，D＝1，X300 #1 の両 slot，1 と 2 port，rate は C++ の graph（B10）．
- 4 194 304 sample の record と読み出しは誤り 0 で，fullness と数が合う（B10）．
- 2 port の DRAM の読み 1.6 GB/s を 300 s（B4）．再生・upload の横の host の受信 200 MS/s（B8）．UHD の振る舞い（§2.2）．

### 11.2 INFERRED と測るもの

| bench | 推論 | 測り方 | 段 |
|---|---|---|---|
| **R1** | D によらず始まり，数，中身が合う | D＝1，2，3，4，20，25，200，255，2040，両 slot，rate は Module と同じ multi_usrp の道．非周期の marker で一 sample の一致，tone で位相の切れ目 0，fullness＝samples．10 GbE と 1 GbE | RX-0 |
| **R2** | 分け前いっぱいの 2 port が書ける | 200 MS/s，134 213 632 sample を 5 回．報告 0，全長の中身 | RX-0 |
| **R3a** | 時刻の印で古い packet を捨てられる | 1 GiB を両 link で．一 packet の `recv` で chunk の大きさを振り，`C_r`，落ち，読み直しの後の中身，STOP の後の packet，遅れて着く多数の packet（呼び出しが `w_r` で返るか） | RX-0 |
| **R3b** | 実物の Sink で落ちない速さがある | Module と capture Sink（memory，file，capture 二つ，`drop_oldest`/64）で `link_dropped` 0 の `U_r`．owner が値を採る | RX-5 |
| **R4** | lock を分ければ送信を止めない．host の送信の reopen が record を乱さない | port 0 の送信 repeat 200 MS/s の間に port 1 の record と読み出し．starvation 0，STOP の上限，lease の余裕．host の送信の reopen（`get_tx_stream` が commit する：`multi_usrp_rfnoc.cpp:493-495`）を record と読み出しの間に | RX-0 |
| **R5** | 分け前の範囲の掃除で次の record がきれい | 200 MS/s，1 MS/s，D＝2040 で Stop．静まるまで，最後の word，m と cut の差，掃除の回数と時間．直後に別の波形の B，A が入らない（`samples`＝2 の B も） | RX-0 |
| **R6** | 遅れは fullness 0 で分かり，正常な start は `2·w_r` の中で F > 0 | 片方の port，両方，同じ装置の 2 stream．F > 0 までの時間（D＝2040，`samples` < spp，block_len＝1 も），record の始めの時間，報告の数（判定に使わない），揃えた T1 | RX-0 |
| R7 | arm の掃除で次がきれい | 低い rate の record 中，読み出し中に kill．次の open の失敗を KL-60 と同じに数える．RX→RX，RX→TX，TX→RX | RX-5 |
| R8 | 今の loss の検出が効く | record，読み出し，読み直しの間に cable を抜く | RX-5 |
| **R9** | 背圧と overrun を起こせる | 小さい領域に長い命令．overrun，残り，次の中身 | RX-0 |
| **R10** | 書きと読みの同時は帯域の中 | port 0 の読み出しの間に port 1 の 200 MS/s の record | RX-0 |

送信は marker と R4 だけ．その日の配線ごとに owner が 30 dB 以上の減衰器を確かめてから送る．

## 12. この決定で後からできなくなること

1. 鍵 `tx_replay` と `rx_replay`（Q2）．freeze の後に一つにまとめるのは破壊的．
2. 全 radio の `samples` と wire の鍵（N1），新しい event の kind（N3），envelope の `replay: { tx, rx }`（再確認-B）は freeze の後に消せない．
3. 受信 Replay の stream は T0 で止まっている（Q6）．後で変えると script の意味が変わる．
4. RM-32 から外すと 2 ch × 200 MS/s が約束になる．書きが足りなければ capability で絞るので，R2，R10 を RX-2 の着地の前に測る．
5. 後で follow mode にすると届く時刻が早まり，Reactor の発火，seam，cancel の時刻が変わる（block と gap の形は変わらない）．
6. 受信 Replay は Reactor の生の loop に使えない（KL-61 (f)）．`connected` の envelope（N5）は protocol の約束になる．
7. **塞がないもの**：`plan_dram` は block ごとの計算として残す．装置に Replay の block が複数（X410 は 2 port × 2，X420 は 1 port × 2，N310 は 4 port × 1），word は 8，16，64 B（align は 2，4，16．register から読む）．X4_400 の「replay N と radio N だけ」は Provider の port の選び方で受ける．装置ごとに一つ，送信が先という port の番号は X3xx の実装に閉じる．channel ごとの選択は後で鍵の型を広げる（binding の鍵で freeze は縛らない）．HackRF・bladeRF は `rx_replay` を refuse し `samples` は論理の cut で受ける．`radio.hardware_time=false` の時刻は K2 のまま（`plan/maintenance/33-radio-generality.md:83-89,112-118`）．G17 に一行．

## 13. Kernel への影響

**ない．** Q5′ で Run の終わりに読み出さないので，v1 に残った RS-8a と join の問題は消える．

- `samples` は radio Vocabulary の `start_rx` の param（RS-13a：verb の一覧は開いている）．Command の param は鍵の位置でなく KeyDecl も要らない（SB-2）．wire の鍵は二段以上の `Key`．受け取りの検査は Provider の仕事（RM-13 の形）で，schedule を Provider が arm で見る道は作らない．
- selector，capability，`stats`，async 行，新しい kind は Provider と Vocabulary のもの（kind の行は RS-33 のとおり plan から）．block は今までどおり `HOST_MEMORY`（SC-6）．遅れて届くことを禁じる規則はない（spec 02・06 を `latency`，`real time` で探した範囲で．INFERRED）．
- Run の終わりの stop は何も publish せず短い呼び出しだけなので，KC-46b，Simulation の step の順，RS-8a の deadline の宣言はどれも要らない．
- `connected` の envelope（N5）は server と EA のもの．server は assemble で ProviderInstance の `sections` を読める（envelope は両 Provider とも construction で入る：VERIFIED，`crates/ezsdr-radio-uhd/src/provider/mod.rs:403-404`，`crates/ezsdr-mock-radio/src/lib.rs:534`）．RunHandle は変えない．
- RS-19 の時刻なしの action は，読み出しの前で clock がないときも今の代わりの道（今の時刻＋`min_command_lead`）が効く．

## 14. 段の分け方

### 14.1 段の表

| 段 | 中身 | 危険 | 閉じるもの | 改める spec | 行（目安） |
|---|---|---|---|---|---|
| RX-0（bench） | probe に時刻の印，読み直し，multi_usrp の rate，中身の比較を足して R1〜R6，R9，R10 | — | D の始まり，`C_r`，残り，遅れ，同時 | — | probe 約 200 |
| RX-1 の頭（Q2，再確認-B） | 改名と envelope の移しだけ．最初の commit（code，test，mutation の行，RM-20/28，MR-2/UR，KL-58 の文，`envelope.v1.json` の `replay` を `{ tx }` に．bench の記録は変えない）．`rules.py` | 危険でない | 鍵の名，envelope の形 | 07，09，18，KL | 約 250 |
| RX-1 | 共有の `timeline` の有限の segment と `samples` の parser を**両 Provider の host の道**に（Mock，uhd-rx の論理の cut，UR-17 の除外） | **危険**（受理済みの状態機械） | S5〜S5d，S17，S17b | 07（RM-12/16/21/25），09，18（UR-17） | 約 1 500 |
| RX-2 | Radio Model と Mock の受信 Replay：selector，capability，`replay.rx`，Q6，refuse，共有の関数（`w_r`，分け前の範囲，ready と列，区間の分け方，tail），RM-32/38，新しい kind，Mock の record と届け方，fault，Run の終わり | **危険**（fake と実機の境の宣言，lifecycle） | S1〜S8，S15，S16〜S16d，S18〜S20，S24 を Mock で | 07，09 | 約 1 500 |
| RX-3 | native の層と FakeDevice：役の表の open，一度の commit，spp，関数（一 packet の `recv`），lock，arm の掃除（範囲）と reclaim，零の再生の範囲，受信の `check_rates`，Fake の record と読み出し | **危険**（FFI の持ち主，fake と実機の境） | S21，S22，lock，部分的な open を Fake で | 18（UR-2b/2c/3b/13d/29/33b〜e） | 約 1 500 |
| RX-4 | UHD Module の受信 Replay の owner：始め方と掃除，port ごとの遅れ，Stop，Run の終わり，loss，chunk の組み立てと読み直し，`Block` の待ち，報告の drain，Manifest，Mock との parity | **危険**（queue，deadline，lifecycle） | S9〜S14，S16〜S16d，S19〜S24 を Fake で | 18（UR-17/25/28a/30/39，表） | 約 1 500 |
| RX-5 | Python の `samples`，`connected` の envelope（N5），既定の timeout，例，KL，hardware test，R3b，R7，R8 | 危険でない（protocol は owner） | S2 を端から端まで，実機の B10 test | 16（EA-10/16/17/19），KL | 約 700 |

RX-1 を先に置くのは，Mock だけが `samples` を受ける間（Mock が実機より緩い）を作らないため．

**着地**：RX-1 の頭（2026-12-18），RX-1（2026-12-19），RX-0 の bench（2026-12-21），RX-2（2026-12-22）．

**RX-2 の着地**（記録 [reviews/rx2-dispositions.md](reviews/rx2-dispositions.md)）．本文の「KL-61」は受信 Replay の項を指し，着地した番号は **KL-64**．

- 読み出しは録った segment を所有し，stream ごとの列に予約順で並ぶ．radio 全体で予約順に一本ずつ読む（RM-40，MR-46）．
- 先の予約が Stop で消えて進めるようになった読み出しは，その Stop の時刻より前には始まらず，始まった読み出しは動かない（RM-40）．RX-4 の owner も同じ規則で作る．
- 同じ時刻の順は RM-25（Mock が注入する fault だけに効く）：上限と Stop Action の cut は，fault を処理する時点までに届いていれば fault より先．処理が済んだ fault は変えない．
- 後の段へ送ったもの：
  - RX-3・RX-4：overrun の後の掃除が `w_r` か `2·w_r` か（R9 は二度掃いた．Mock は `w_r`，INFERRED）．1 GbE の 80 MB/s・15 ms・256 KiB（INFERRED），2 port の交互の読み，録音や送信 Replay との重なり．読み直しは宣言より遅れうる（KL）．
  - RX-4・RX-5 の bench：R3b（実物の Sink を通した読み出し）の後に `U_r` と `C_r` を採り直す．
  - RX-5：Python の `samples`，既定の timeout（Q4），`connected` の envelope（v2-5）．
  - 段の失敗で cut より短く止まった録音の `[next, c)` は，`RX_UNREAD` にも overflow にも出さない（`rx_replay.rs` の `shortcut:`）．

**RX-3 の着地**（記録 [reviews/rx3-dispositions.md](reviews/rx3-dispositions.md)，brief [reviews/rx3-brief.md](reviews/rx3-brief.md)）．実機では何も流していない．

- 本文から変えた点：back edge は，同じ slot の送信の役が輪を作るときの Replay への辺だけ（輪のまま組むと UHD が拒む）．native の open は「block を取る」「役の表どおりに組んで一度だけ commit」の二段で，役の検査は Rust に一つ．読み出しの命令は専用の関数を作らず今の `replay_play`．
- 送信だけの Replay radio も arm で掃除をするので，arm が約 0.12 s 長い（見積もり）．
- RX-4 の bench で確かめる（どれも INFERRED）：実際の配線と back edge（D＞1，slot B．`hw_8c_replay_roles`，`hw_8c_replay_rx_roundtrip`），組んだ後の受信 rate の変更，commit の前の radio の STOP，別の thread からの `recv` と STOP の同時，録り中の process の kill の後の掃除の回数，radio があふれるまでの入口の深さ，block へ直に出す `replay_play` の読み出し．
- RX-4 の code に送ったもの：`start` が受信 Replay radio でも host の受信 owner を作る（今は UR-5 の拒否で届かない）；record の code は，続く送信の報告の読みが失敗すると失う；host の受信が overrun の再開の途中のときの全 radio の STOP；`no_replay()` の文と分け前の越境の検査（受信だけの radio）．

**RX-4 の着地**（記録 [reviews/rx4-dispositions.md](reviews/rx4-dispositions.md)，brief [reviews/rx4-brief.md](reviews/rx4-brief.md)，実機 [reviews/rx4-bench-2026-12-23.md](reviews/rx4-bench-2026-12-23.md)）．UHD Module が `rx_replay: true` を受ける．上の「RX-4 の bench で確かめる」のうち，配線，rate の変更，kill の後の掃除は済んだ．

- 本文から変えた点：
  - 読み出しの時刻の印は chunk の先頭の時刻でなく，命令ごとに増える番号（同じ chunk の読み直しを見分ける）．
  - 始まりの前なら余裕が足りなくても命令を出して警告する（host の受信と同じ）．録音の直前に残りが見つかった port は，一度だけ掃除に戻し，二度目は使えないものとして断る．
  - 遅れた port の出し直しは一つの segment に一度，全 port を見てから同じ sample でそろえる．
  - 時刻は装置の時計で決め，host の時計は上限だけ（1 s，Run の終わりの後は 100 ms）．
  - 掃除は record の 1 ms 後に見る（overrun の残りは約 0.2 ms 後に着く）．窓は `w_r` のまま．
  - arm は掃除の後に，受信 port ごとに 2 packet の record を捨てる（kill の後の最初の record は頭が欠ける）．arm が D＝1 で約 11 ms，200 で約 15 ms，2040 で約 52 ms 長い（計算）．
- 値：読み直しは 3 回（owner 2026-12-23）．`U_r`，`C_r`，chunk は今の値で足りた（静かな host）．
- chunk は一度に届くので，drop の link は `2 × ⌈chunk / block_len⌉` の capacity が要る（KL-64）．届け方は変えない（owner 2026-12-23）．**RX-5 の Python は，受信 Replay の capture の feed をこの長さに自動でする**．
- RX-5 へ：静かな host で `hw_8c_rx_replay_module` の通し（最後の版は混んだ host でしか流していない），1 GbE の値（INFERRED），R7 の残り（RX→TX，TX→RX），R8（loss），Python からの実機の test，混んだ host では読み出しが宣言より遅れること（最大 62 ms を見た）を既定の timeout の余裕に入れるか．

**RX-5 の着地**（記録 [reviews/rx5-dispositions.md](reviews/rx5-dispositions.md)，brief [reviews/rx5-brief.md](reviews/rx5-brief.md)，実機 [reviews/rx5-bench-2026-12-23.md](reviews/rx5-bench-2026-12-23.md)）．Python から `Rx.start(samples=…)` で録れる．受信側の Replay の段はこれで終わり．

- 本文から変えた点：
  - feed を伸ばすのは Python でなく server の `connect`（EA-10e）：chunk と `block_len` は server の側にあり，raw protocol の client にも効く．Spec の出力と graph の link は利用者が決める．
  - 既定の timeout（EA-17h）は Q4 の式に，同じ client が先に予約した録音と読み出しを足し，segment ごとに 0.1 s（`3·w_r`＋lead）を足す．Q4 の式より短くはならない．
- 混んだ host での読み出しの遅れ（RX-4 で最大 62 ms）は，今の余裕 1 s の中なので足さない．`U_r`，`C_r` は宣言どおりに間に合うので採り直さない．
- 残り：1 GbE の値（INFERRED．RX-0 の配線がある日に），二台（8b の bench と一緒に）．

### 14.2 操作の列（期待つき．brief に載せる）

| # | 列 | 期待 |
|---|---|---|
| S1 | Spec：schedule の `start_rx`（x に n），`duration` ≥ x＋n/rate＋`readout_ns`＋余裕 | 全部，x から．Run の途中に届く |
| S1b | S1 で `duration` が読み出しの途中で切れる | 読めた chunk まで．残りは `RX_UNREAD`．capture は partial |
| S1c | Spec：`start_rx` なし（T0 に頼る） | 何も録らず，capture は空のまま終わる |
| S2 | Session：`stop()`，`after(0.1)`，`start(at=t, samples=n)`，`capture(n, at=t)` | 全部，t から．答えは t＋n/rate＋`readout_ns` の後 |
| S3 | 受信 Replay で `samples` のない `start_rx` | refuse（文），何も予約しない |
| S4 | `samples` が上限超え，align 違い，Int でない，0 以下，知らない param | refuse |
| S5 | 有限の A の終わりの前を `at` にした B | B は A の上限の後に並び，A の上限は B を切らない．capture は二つの clock をまたぐ |
| S5b | A＝`[100, 1100)`，200 で Stop，300 から B | A は 200 で切れ，B は 300＋lead（と ready）から．1100 は何も切らない |
| S5c | A の record 中に cold の値 | staged．A は変わらず，後に予約した B に効く |
| S5d | host radio の T0 の segment の間に `start(samples=)` | refuse（streaming） |
| S6 | record 中に Stop（D＝1 と D＝2040） | `[O, cut)`．radio は記録が cut に届いてから止まり，偽の tail はない．読み出しは続く |
| S7 | record 中・読み出し中に abort | もう何も届かず，tail もない |
| S8 | record 中の overrun（fault） | 前の部分．cut で tail の `overrun`．再開しない |
| S9 | 2 ch で port 1 だけ遅れる（Fake．T1 の index が奇数になる時刻も） | port 1 を `T1 = O + i1·比` で出し直し（DRAM の `i1` は sample `i1`），両 channel を `i1` から，`GAP_BEFORE` lost＝`i1`，`LATE_COMMAND` 一つ |
| S9b | 報告なしの fullness 0／報告つきの fullness > 0（Fake） | fullness で決まる：前者は S9 の missed start，後者は正常．報告は行だけ |
| S9c | 片側が遅れ T1 が上限以上／出し直しも遅れる／Stop が `i1` の前（Fake） | 共通区間は空で何も届かず，`LATE_COMMAND` と行．overrun と呼ばず，先頭の欠けと tail が重ならない |
| S10 | chunk が一度落ちる，STOP の後に古い packet | chunk を丸ごと読み直して全部．重なりもずれもない．`rx_readout_retries` 1 |
| S11 | chunk が R＋1 回落ちる | tail の `sequence`．capture は既定の timeout で `CaptureTimeout`（partial），後の segment があればそこで満ちて map は二つ（HD-10） |
| S12 | record 中の loss | `DEVICE_LOST`，その segment は何も届かない |
| S13 | 読み出し中の loss | publish した block だけ |
| S14 | 送信 Replay の repeat（port 0）と受信 Replay（port 1） | 両方動く．lease の発行と STOP は `recv` の待ちで遅れない．marker が期待の index |
| S15 | 送信 2＋受信 1，送信 1＋受信 2 | construction で refuse |
| S16 | record 中に Run が終わる | 読み出さない．`RX_UNREAD`．stop は 1 s の中 |
| S16b | 読み出し中に Run が終わる（packet が遅れて多数着く Fake も） | publish 済みの block は link に渡る．`[P, B)` は `RX_UNREAD`．呼び出しは `w_r` で返り，stop は 1 s の中 |
| S16c | 予約だけで始まっていない segment のまま終わる | 何もない |
| S16d | 読み出しの列で待つ segment のまま Run が終わる | `RX_UNREAD { lost: B − A }` |
| S17 | host radio で `start(samples=n)`（n は奇数も） | `O + n` で止まり，Stop なしで次の start |
| S17b | host radio の有限の start が遅れる | missed start（`LATE_COMMAND`），上限は `O + n` のまま |
| S18 | 1 GbE，200 MS/s，`rx_replay` | 受け入れる（RM-32 の外） |
| S19 | `Block` link が読み出しの間 `Full` | RM-38 のとおり捨てて gap（Q-B） |
| S20 | 2 ch で片方だけ短い（overrun） | 両 channel を B で切り，tail の `overrun`（lost＝c − B） |
| S21 | 前の process が record を残した後の arm（古い word を入れる） | 掃除の後の record に古い word がない |
| S22 | 受信だけの後に送信＋受信で開く | 零は掃除の後に書かれ，掃除は使う port の分け前だけ，零の再生は送信 port だけ |
| S23 | 同じ装置の 2 stream（s0 は port 0，s1 は port 1）．s0 の開始の確認の間に s1 が record を始め報告を吸う．s1 の overrun の間に s0 を Stop（Fake） | どちらも自分の port の fullness だけで決まる．報告の行は一度ずつ（`channel: null`） |
| S24 | D＝2040 で最初の segment を untimed の start，`samples` < spp | `START_LEAD_SHORT` も `LATE_COMMAND` もなく，F > 0 は `O + 2·w_r` の中 |

### 14.3 危険な段の brief と test plan

| 段 | brief に載せる | test plan に載せる |
|---|---|---|
| RX-1 | §6.2 の規則（上限の所属，`streaming`，後ろの start の e，halt，cold），UR-17 の除外，S5〜S5d，S17，S17b．影響する hardware test：Stop のある受信 | line の小さな参照 model（`Start{bound}`，`Stop`，`End`，refuse）から segment と `streaming` を出し，乱数の列で `timeline::plan` と比べる．uhd-rx の rig：奇数の cut，遅れた有限の start |
| RX-2 | S1〜S8，S15，S16〜S16d，S18〜S20，S24 の Mock の期待，§4.3 の文，Q6，tail の形，RM-35 の規則名，`w_r` の値（D＝2040 で 23.73 ms，block_len によらない） | 届く時刻の参照 model（record の終わり，列，`readout_ns`，掃除の `w_r`）と区間の分け方の参照 model（`s_p`，`W_p`，c，P の乱数の列で，四つの区間が重ならず和が c）．Mock の受信 Replay と host radio の同じ sample．fault の乱数の列 |
| RX-3 | 掃除の順と範囲，役の表，ABI（一 packet，数，metadata，失敗の種類），持ち主，lock の分け方．VERIFIED の source の行と INFERRED（同時の呼び出し，R4） | Fake の rig：部分的な open と rollback，一度だけ放す，古い word が消える（1 packet の残りと `samples`＝2 も），範囲を置かない restart がない（Fake の既定の範囲で他の分け前に書けば失敗），零の再生は送信 port だけ，受信だけの Replay の `rates_checked`，呼び出し中の loss |
| RX-4 | S9〜S14，S16〜S16d，S19〜S24，port ごとの遅れ，揃えた T1，chunk の組み立て，`Block` の待ち，`JOIN_BOUND` | owner の参照 model（segment → 区間，event，行，`stats`）と Fake の fault の乱数の列（port ごとの遅れ，二度目の遅れ，奇数の T1，overrun，短い record，古い packet，遅れる多数の packet，読み直し，Stop，Run の終わり，loss，2 stream の交差）の比較．Mock との parity |

### 14.4 KNOWN_LIMITATIONS（文は着地のとき．D11 と同じ）

新しい KL（この文書の KL-61．KL-61〜63 は plan 36 が先に使ったので着地のときの次の空き番号，今は KL-64．§4.4 の (a)〜(f)．Status は Ceiling：(b) は装置，(a)・(c)・(d) は決めた設計，(e) は host）．KL-5，KL-14 の Workaround に一行．KL-47 の When に「受信 Replay の segment の始まりも」（R1 で INFERRED を消す）．KL-58 の鍵の名．

## 15. owner への問い（一つずつ．推奨つき）

Q1〜Q6，v2 の N1〜N8（表の v2-1〜v2-8），再確認-A・B は決まった（末尾の表）．v3 で新しく owner に聞くものは**ない**：v3 の直しは決まった形（port ごとの fullness だけの判定，`replay: { tx, rx }`）と今の規則（UR-17 の missed start と保留の cut，RM-17 の tail，RM-25 の ready，UR-28a の drain）の中に収まる．

値（`U_r`，`C_r`，読み直しの数 R，chunk の大きさ，掃除の繰り返しの上限）は R3a，R3b，R5 の後に owner が採る（8c §12 と同じ）．

## 付録：調べ方

- UHD は `docker run --rm ezsdr-v4-dev:uhd4.10 tar c -C /root/tmp/uhd-4.10.0.0 <paths>` で写して読んだ（§2.2 の file，`multi_usrp_rfnoc.cpp`，X4xx と N310 の yml．v3 で `axi_rate_change.v`，`rfnoc_block_ddc.v`，`rx_streamer_impl.hpp` を足した）．Ez-SDR は §2.1 と §10 の spec，code，KL．v3 は `looptx_rfnoc_replay_block.cpp`．review は `fable.md`，`astra.md`，`neon.md`，`recheck-astra.md`，`recheck-neon.md`．
- 読んでいないもの：radio の spp を port ごとに決める API の細部（RX-3），DDC が Stop の端数（D に満たない入力）を次の record に残さないか（R5），UHD の `throttle` の実装，probe の今の source（`work/8c`）．

## owner の決定（記録）

| 問い | 決定 | 日付 |
|---|---|---|
| Q1 形 | **案 A で進める**．owner：「これ以上のことをするなら RFNoC を自分で書け」— ring，録りながら読む，trigger 前の記録などは標準の Replay block の外で，利用者が自分の RFNoC block（`extensions.uhd.rfnoc.*`）として書くもの | 2026-12-18 |
| Q2 鍵 | **`replay` を `tx_replay` に改名し，`rx_replay` を足す**（owner が見直し：`replay` だけで送信を指すのは分かりにくい．改名は selector の鍵だけ〈code・test 約 30 か所，mutation 2 行，spec RM-28/MR-2/MR-43，KL-58 など〉で，Manifest の `replay` 節・envelope の `replay` object・async 行の `replay` は Replay block の記録なので変えない．RX-1 の頭の振る舞いを変えない置き換えとして入れる．最初の推奨「`replay` のまま」は取り下げ） | 2026-12-18 |
| Q3 `samples` | **どの radio でも受ける**（推奨どおり．受けない理由がない） | 2026-12-18 |
| Q4 既定の timeout | **受信 Replay radio では「区切りの残りを録る時間＋`readout_ns`＋1 s」**（推奨どおり．+1 s は今の `n/rate + 1` と同じ余裕〈始まりまでの待ち，届くまでの遅れ〉で読み出しは別に足す．明示の `timeout=` が優先．client が読み出しの速さを知る道は RX-4 で確かめる） | 2026-12-18 |
| Q5 Run の終わりの読み出し（**Q5′ で置き換え**） | **上限は切らない**（1 GbE でも分け前いっぱい）．**Run の終わり（orderly）には，待っている capture が頼んだ分だけを，4 s で読める所まで読み出して届ける**．残りは届かなかった区間として tail の event に記録し，埋めない．KL-61 の Workaround：Spec は schedule の `Stop`（SB-16）で早めに録りを止めて `duration` を読み出しの分だけ延ばす，Session は capture を待ってから閉じる．Spec の validate での拒否は作らない．Kernel は変えない（owner：最初の推奨「`record_max_samples` を 4 s × U_r で切る」は 1 GbE の利用者全員を稀な場面のために縛るので取り下げ） | 2026-12-18 |
| Q5′ Run の終わり（Q5 の決め直し） | **Run の終わりには読み出さない**．届くのは Run の途中で録り終えて読み出しも済んだ区切りだけ．残った区間は tail の event に記録（埋めない）．Spec は `samples` か schedule の `Stop` で区切り，`duration` を読み出しの分だけ延ばす．Kernel は変えない．（Q5 は step 0 review で前提が偽と分かった：radio は capture の request を知らない〈HD-6/10/11〉，Provider の stop の間 Sink は回らない〈Simulation，KC-46b〉．Fable B1/B2，Astra B1/B2，Neon B1） | 2026-12-18 |
| Q6 T0 | **`rx_replay` の stream は T0 から自動で録らない**．`samples` 付きの `start_rx` で頼んだ分だけ録る（Session も Spec の schedule も）．`rx_replay` で `samples` のない `start_rx` は拒否．T0 の自動受信に頼る script は `rx_replay` では何も届かない（KL-61）．（Fable M4，Neon B2：T0 の segment が分け前いっぱいで Session の最初の capture が 1 MS/s で 268 s，connect の後の stop が余計な読み出しを生む） | 2026-12-18 |
| v2-2 有限の segment の間の start | **受けて後ろに並べる**（効く時刻は予約のときに `max(at, now, 前の上限)`．origin は RM-25 の `max(効く時刻, 前の cut＋lead, ready＋lead)` で，読み出しの待ちは ready に入る〈未来の `at` には足さない〉．後の Stop で前へ動かない．cold の値は後に予約した start に効く．上限のない host の segment の間は今どおり refuse）〈orchestrator が書き方を直した 12-18：決定の中身は §6.2，§7.4 のまま．Neon 再確認 §3〉 | 2026-12-18 |
| v2-3 Run の終わりの tail | **新しい kind `radio.RX_UNREAD { lost }`**（録れて読めていない sample の数，時刻はその最初の sample，RM-17 の形） | 2026-12-18 |
| v2-4 Q5′ の読み方 | **Run の終わりの前に publish した chunk は届き，残りが `RX_UNREAD`**（capture は partial） | 2026-12-18 |
| v2-5 Q4 の道 | **`connected` に radio ごとの envelope（Manifest と同じもの）を足す**（protocol EA-10 の変更．Kernel・RunHandle は変えない．UHD の envelope が construction で決まることは段の brief で確かめる） | 2026-12-18 |
| v2-1 wire の鍵 | **`radio.rx.samples`**（Python は `samples=`） | 2026-12-18 |
| v2-6〜8 文面と項目 | **§4.3 の refuse の文の形，KL-61 の (a)〜(f)，`stats` の 3 項目と envelope の 4 項目**でよい（最終の文は段の着地のとき） | 2026-12-18 |
| 再確認-A 1 台に rx_replay の stream 1 本まで | **制限しない**（owner の問いを取り下げ．制約は Replay block の報告の queue に port がないことだけで，UHD・FPGA は port ごとに独立に録れる．判定は port ごとの fullness だけで行い，record の報告は数えて async 行に残すだけ．orchestrator 12-18） | 2026-12-18 |
| 再確認-B envelope の形 | **`replay: { tx: {...}, rx: {...} }`**，`tx`・`rx` はその向きの Replay を使うときだけ（`schemas/radio/envelope.v1.json` の `ReplayTerms` を改める．凍結前なので版上げなし） | 2026-12-18 |
| v2-2′ 予約した B の始まり（RX-1 の plan review，Astra M1・Neon B2） | **床 `e = max(at, now, A の上限)` だけを予約のときに固定**し，origin は RM-25 の `max(e, 前の cut＋L, ready＋L)` で計算し直す．A を早く Stop すると B は `e` の方へ最大 R＋L 前へ寄るが，`e` より前には来ない（v2-2 の説明「繰り上がらない」の言い直し．退けた案：予約のときの origin を固定する〈共有 timeline に例外の状態が要り，装置が空いている間を録らない〉） | 2026-12-18 |
| Q-A 読み出しの列の順（RX-2 の brief） | **予約した順に一本ずつ**（後の予約が前の読み出しを遅らせないので，各 start の ready は予約のときに決まり動かない．予約済みの start を遅らせる道を作らない．代わりに，同じ装置の二本の `rx_replay` の stream では先に予約した長い segment の後ろで後から予約した短い segment も待つ：KL-61 に一項．stream 一本ならどちらの順も同じ．退けた案：§7.3 の字面「終わった順」，遅れた start の道が両 Provider に要る〈約 300 行〉） | 2026-12-19 |
| Q-B 読み出しの間の `Block` link の `Full`（RX-2 の brief） | **host と同じ RM-38：捨てて gap**（`GAP_BEFORE` と lost，`LINK_BACKPRESSURE` を segment に一つ．遅い受け手一つが列と次の segment を遅らせない．KL-61 (e) を `Block` の link にも広げる：DRAM にあった sample も遅い受け手には落ちうる．退けた案：§6.5 の「待って出し直す」，予約済みの start を遅らせる道が要り Q-A と食い違う） | 2026-12-19 |
| RX-0 の bench の値 spp（2026-12-21） | **Replay の道の spp は 2 032**（測った値．radio の出口が Replay へ 8 192 B．§6.1 の 1 996 は host の道の値だった）．受信 Replay の Mock は 2 032 を宣言し（host の道の Mock は 1 996 のまま），UHD Module は open で読み返す．`w_r` は D＝2040 で 23.73 ms，決定の表は変わらない．結果は [reviews/rx0-bench-2026-12-21.md](reviews/rx0-bench-2026-12-21.md) | 2026-12-21 |
| Q-C 読み出しの値と届け方（RX-2 の plan review，Astra M1：今の §6.5 の刻みでは Mock の block が実機より 0.6〜9.9 ms 早い） | **10 GbE：`U_r` 400 MB/s，`C_r` 5 ms，chunk 1 MiB／port．1 GbE：80 MB/s，15 ms，256 KiB（INFERRED）**．Module の chunk の刻みから `C_r` を外し，chunk の大きさで `C_r` と `U_r` を満たす（§6.5）．RX-0 の bench（R3a の chunk ごとの時間）で Mock はどの block も実機より 2 ms 以上遅く，合計は 42 回すべて宣言以下．R3b（実物の Sink）の後に採り直す仮の値．退けた：§6.5 のまま，800 MB/s・4 MiB・12 ms（余裕 0.04 %，KL-5），500〜600 MB/s，4 MiB・15 ms | 2026-12-21 |
| RX-2 同じ時刻の Stop と溢れ（A′） | **今の code の順を規則にする**：上限か Stop Action による f での cut は同じ f の fault より先，`Provider::stop` は受けた順（RM-25）．効くのは Mock が注入する fault だけで，UHD は stream ごとに自分の overflow を出す．退けた案：RM-25 の元の文どおり fault を先に（寿命の順の code をもう一度開き，host と Replay の Mock が分かれる） | 2026-12-21 |
| RX-2 fault の処理の後に届いた Stop | **処理が済んだ fault は変えない**．A′ は fault を処理する時点までに届いた Stop Action に限る（同じ時刻に round が何度も回る Session のため）．退けた案：後から届いた Stop に合わせて付け直す（済んだ記録が変わる） | 2026-12-22 |
| RX-3 掃除の繰り返しの上限（§6.1，§8.4） | **8 回，かつ全体で 1 s**．超えたら arm を refuse（その port は開き直すまで使えない）．RX-0 の bench の掃除の行 505 件はどれも 2 回以下．録り中の process の kill の後の回数は RX-4 の bench で測る | 2026-12-22 |
