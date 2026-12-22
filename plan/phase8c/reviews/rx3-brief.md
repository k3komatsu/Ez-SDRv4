# RX-3：native の層と FakeDevice の受信 Replay — brief（v3：plan review と再確認の処分 `dispositions.md` を入れた）

**危険：あり**．FFI の持ち主（読み出しの streamer，port ごとの `recv`），lock の分け方，fake と実機の境（record と読み出しの Fake），lifecycle（open の commit が一度になる，arm の掃除，reclaim）を変える．test plan（`rx3-test-plan.md`）と plan review が要る．
設計：`plan/phase8c/02-rx-replay.md`（以下「設計」）§6.1，§7.1，§8.1，§8.4，§9.2，§12，§14.1〜14.3（S21，S22）．bench：`plan/phase8c/reviews/rx0-bench-2026-12-21.md`，生の log `~/.cache/ezsdr-bench/2026-12-21-rx0/`．始まりは `main` `d295a1a0`．
書いた人：Opus 5.6，2026-12-22．行番号は `d295a1a0`，UHD は 4.10.0 の `host/`．

## 1. 何をするか

RX-4 の owner が使う道具だけを作る．**Module は RX-4 まで `rx_replay: true` を refuse する**（`provider/mod.rs:264`，test `ur_5_the_uhd_module_refuses_rx_replay` はそのまま）．使う人に見える変化はない．送信 Replay の radio だけは arm に掃除が入る（§5）．

### 1.1 役の表と一度の commit

```rust
pub enum ReplayRole {
    Unused,
    Tx { slot: usize, tx_channel: usize },
    Rx { slot: usize, frontend: usize, rx_channel: usize },
}
fn replay_open(&self, roles: &[ReplayRole]) -> Result<ReplayInfo, DeviceError>;   // roles[p] は port p．短ければ残りは Unused
```

- `replay_connect` と `ReplayLink` を**消す**（trait，Bundle，`ReplayCall`，`UhdDevice`，`FakeDevice`，native の `ezsdr_replay_connect`）．graph の仕事は open の中だけになる．
- `ReplayInfo` に二つ足す（どちらも受信 port がなければ `None`）：`rx_packet: Option<u32>`＝受信 port の radio の spp の最大（`w_r` は大きい spp で長くなるので安全側）と，`rx_recv_max: Option<usize>`＝読み出しの streamer の一 packet の最大（全 port の最大）．bench では 2 032 と 1 996 で，**別の値**．
- 役の検査は Rust の純粋関数一つ `replay::check_roles(info, roles, tx_spec, rx_spec)`．実機と Fake の両方が呼ぶ（`mech:radio-rule-implemented-twice`）．refuse するもの：port の数より多い役（文は今の arm の `UR-13: the layout needs <n> Replay ports and the device's block has <m>` のまま），channel が subdev spec に無い・slot か front end が違う，送信の役が一つの slot に二つ，受信の役が一つの (slot, front end) に二つ．
- 生きている device への二度目の open：役が同じなら今どおり全 port を STOP し直して最初の info を返す．**役が違えば loss でない refuse**（UHD の port は二度つなげず（違う先への connect は throw，全く同じ辺は黙って無視：`graph.cpp:153-198`），`UhdDevice` は Session ごとに作り直すので要らない：`catalogue.rs:50`）．
- **build を呼んでから open が終わるまで（build の後の STOP を含む）に loss でなく失敗した device は，その後の `replay_open` を refuse する**：`UR-3b: the Replay graph was left half built; open the device again`．streamer を放しても block 間の辺は，multi_usrp と共有の graph（`rfnoc_graph.cpp:1100-1125`）に残るため．印は native の build を呼ぶ直前に立て，handle を slot に置けたときだけ消す．印がある間は `set_subdev_spec` も refuse．build の前の失敗（block がない，役の検査）は何も変えていないので，もう一度開ける．
- 役の検査に受信の spec が要る：`uhd_usrp_get_rx_subdev_spec` の宣言と test の代役（`uhd.rs:228-231,2493`）を足し，`replay::spec_slot` を (slot, front end) を返す形にする．
- `replay_send` は空の send でも**送信の役の port だけ**を受ける（`Rx` と `Unused` に upload streamer はない：`cpp/replay.cpp` の `uploads_.at(port)`）．native は 43，Fake も同じ．
- `set_subdev_spec` は，役のある port が一つでもあれば **両方の向き**を refuse（今は送信だけ：`uhd.rs:1147`）．
- 役の `tx_channel` と `rx_channel` は**その device の** channel 番号（subdev spec の中の順）．layout の番号ではない．

**native は二段に分ける**（設計 §8.1 は open が表を受ける．検査を Rust に一つだけ置くための変更で，commit は一度のまま）：
1. `ezsdr_replay_open(args, &h)`：graph と block を取る．続けて全 port の再生の STOP と，全 radio の全受信 port に時刻なしの stop（**つなぐ前に止める**．前の process が残した再生を radio につながない）．再生の STOP は probe の `halt_all("pre-commit")` で実機で流した（VERIFIED）．radio の受信の stop を commit の前に出すことは source だけ（INFERRED）．
2. `ezsdr_replay_info`（今のまま）→ Rust の `check_roles`．
3. `ezsdr_replay_build(h, roles, n, *rx_packet, *rx_recv_max)`：下の順でつなぎ，**最後に一度だけ** `commit()`，読み返し．二度目の build は 43 で refuse．
4. Rust が全 port を STOP（今の `replay_read_and_stop`．UR-2b の「open は全 port を STOP して返る」と `s` の起点を保つ）．

二度目の open（同じ役）は radio の受信の stop と全 port の STOP を出し直す．

build の中身：
- `Tx`：upload の tx streamer → `Replay:p`（今の `setup` の形．作った streamer は**つなぐ前に**持つ）と，`Replay:p` → `Radio#slot:0`（`connect_through_blocks`）．
- `Rx`：`get_block_chain(graph, Radio#slot, frontend, true)` の SEP より前の辺をそのまま connect し，最後の block の出口 → `Replay:p` を**明示して** connect．続けて rx streamer（`sc16`／`sc16`，1 ch）を作って持ち，`Replay:p` → streamer．
- `Unused`：何も作らない（今は使わない port にも upload streamer を作っている．それをやめる）．
- **back edge**：送信の役が同じ slot にあるとき，その受信の「→ `Replay:p`」の辺だけ `is_back_edge = true`．

back edge が要る理由（設計の穴．2026-12-22 に見つけた）：送信と受信が同じ slot だと Replay → DUC → Radio → DDC → Replay が block の単位で輪になり，`graph.cpp` の `connect` が `Adding edge without disabling is_forward_edge will lead to unresolvable graph!` を throw する．VERIFIED：source と，bench の `R4-*-r2.log`（この文で落ちた）．back edge にした `R4-*-r3.log` は spp 2 032，`replay_in_mtu` 8 192 で，輪のない R1 と同じ．tick rate の欄は probe の session の値で block の値ではない（block が 200 MHz を持つことは，R4 の読み出しの完了からの INFERRED）．**D＝1 だけ**で，D > 1 と slot B の back edge は INFERRED．`connect_through_blocks` の最後の引数を使う形は採らない：旗が最初の SEP でない辺（Radio → DDC）に付き，測った形と違う（`graph_utils.cpp` の `skip_pp`）．

build の後の読み返し（違えば `runtime_error`．open なので loss ではない）：
- 受信 port の radio の `spp` が 1 以上で word の倍数．**値は設定しない**：輪がなければ UHD の resolver が MTU と word に合わせる（`radio_control_impl.cpp:218-262`）．back edge があると Replay の atomic item は radio まで届かず（property は forward と back の二段で別々に伝わる：`graph.cpp:425-430,820-845`），既定の spp がそのまま出る．なのでこの読み返しが保証になる．
- 受信 port があれば block の `get_tick_rate()`（public，`noc_block_base.hpp:134`）が radio の tick rate と同じ．0 のままだと読み出しの時刻が全部 0 になる（bench R3a の一回目の時刻 0 の説明．tick rate 0 そのものは INFERRED）．

### 1.2 受信の関数

| Rust（`Device`．既定の本体は今の Replay と同じ refuse） | native | lock |
|---|---|---|
| `replay_rx_start(port, radio_samples: u64, at: i64)` | `ezsdr_replay_rx_start(h, port, num, full, frac)`：port の役の radio へ `NUM_SAMPS_AND_DONE`，時刻つき | `UhdDevice.control` → `handle.control` |
| `replay_rx_stop(port: Option<usize>)`：`None` は全 radio の全受信 port | `ezsdr_replay_rx_stop(h, port, all)`：時刻なしの `STOP_CONTINUOUS` | 同上 |
| `replay_recv(port, &mut [Iq], timeout) -> Result<ReplayRecv, DeviceError>` | `ezsdr_replay_recv(h, port, buf, cap, timeout, *out)`：`one_packet = true` で一回 | **受信 port ごとの mutex だけ** |
| `replay_poll` の答えに `record: Vec<i32>`（誤りの code だけ．UHD は時刻も port も入れない：`replay_block_control.cpp:778-787`） | `ezsdr_replay_record_poll(h, out, cap, *n)`：timeout 0 | 今の `drain` |

- **読み出しの命令は今の `replay_play` を使う**（設計の `ezsdr_replay_play_rx` は作らない）：`ReplayPlay { offset, buffer = 4·n, num_samps = n, at: Some(刻印), eob: true }` は `config_play`＋`NUM_SAMPS_AND_DONE` の時刻つき命令そのもの．bench の probe は streamer の `issue_stream_cmd` から出したが，action が届く先は同じ block の `issue_stream_cmd`（`replay_block_control.cpp` の `ACTION_KEY_STREAM_CMD`）．同じ register の書きになることは source で VERIFIED，直に呼ぶ形の読み出しは INFERRED（§8 の hardware test が最初に見る）．`check_connected` は「役が `Unused` でない」になる．
  Replay は受信の event を自分の queue に入れ下流へ流さないので，録り中の overrun が streamer の再開処理を起こすことはない．
- `rx_start` は 0 sample と 48 bit を超える数を 43 で refuse（UHD は 0 を警告だけで捨てる：`radio_control_impl.cpp:1083-1105`）．
- `poll` は二つの native 呼び出しになる．二つ目の前にも loss を見直す．
- port から radio を引くのは native の役の表だけ．呼ぶ側は slot と front end を渡さない（渡せると食い違う）．役が受信でない port への `rx_start`／`recv`／port 指定の `rx_stop` は 43（loss でない）．
- `ReplayRecv`：`Packet { samples, tick: Option<i64>, eob }`，`Timeout`，`Sequence`（`out_of_sequence`），`Other(i32)`（ほかの metadata の誤り）．native は `cap` が streamer の `get_max_num_samps()` より小さければ 43（分割された packet を作らせない）．
- timeout は UHD が整数 ms に切り捨てる．Rust は 1 ms 未満を 1 ms に上げる（0 での空回りを避ける．絶対の期限を超えるのは高々 1 ms）．
- `recv` の loss は streaming の呼び出しとして `check_with` で分類（UR-29）．mutex を取った後に loss を見直す（`mech:loss-checked-apart-from-call`）．
- `rx_start` の時刻つき命令は同じ radio の control の FIFO に先に入った時刻つきの設定（`set_command_time`）の後ろに並ぶ．host の `rx_start` と同じ条件（INFERRED．RX-4 が順を守る）．

### 1.3 持ち主

- 読み出しの streamer は build で作り，handle が持ち，`free` で放す．放す順：読み出しの streamer（逆順）→ upload（逆順）→ block と radio → graph．loss では今どおり handle ごと漏らすか `KEPT` に置く．
- build の途中の失敗：handle は作ったものを全部持ったまま呼ぶ側に残る．loss なら slot に残し，それ以外は free（今の `PartialOpen` の道に入れる）．
- `recv` の buffer は呼び出しの間だけ Rust の持ち物．

## 2. FakeDevice（`fake_replay.rs`）

**装置の状態と生の観測だけ**を返し，Provider の期待を先回りしない．

- record の入口（port ごと）：範囲 `offset, bytes`（初めは 0 と全メモリ），書いた byte．**範囲を置かない restart はその範囲に書く**．満ちたら入口は止まり，来た packet は入口に残る（`input`）．record と restart は数を 0 に戻し，残りは**その場で**次に入る（次の呼び出しを待たない）．
- 受信の radio（役の (slot, frontend) ごと）：`rx_start` の命令一つ．`radio_samples` は**間引く前**の数で，出る sample は `radio_samples / ratio`（ratio はその受信 channel の今の rate から．割り切れない端数は出ない：INFERRED）．以下の数は出る sample で言う．流れている間や待っている間の二つ目の `rx_start` は error（Module は出さない）．`at` が今より後なら待ち，過ぎていれば**流さない**（fullness 0 のまま．bench R6：VERIFIED）．流れている間は spp sample ごとの packet を，その最後の sample の時刻に入口へ入れる（端数の最後の packet は短い）．時刻なしの stop は**待っている命令も消す**（`radio_rx_core.v`）．stop と overrun は**packet の途中で切れ**，切れた packet がその長さで着く（数は word に切り上げ，余った半分の word は直前の sample の写し．設計 §2 と §6.3）．中身は host の受信と同じ `sample_at`（`device.rs`）を使う．
- 遅れた `rx_start` は record の報告（`LATE_COMMAND`）を一つ出す（bench `R6-late-*`：VERIFIED）．
- spp（`rx_spp`，既定 2 032）と読み出しの packet（`rx_recv_max`，既定 1 996）は別の config．
- 時刻つきの進みは今の `Line::advance` と同じく，呼び出しの頭で host clock まで進める．
- 読み出し：受信の役の port への `replay_play` は radio でなく**読み出しの packet の列**になる．最初の packet だけ時刻，最後だけ EOB．packet は link の速さ（`readout_bytes_per_s`，既定 800 MB/s）で着く．STOP の後は config の数（`read_after_stop`，既定 16．bench で見た一例で，上限ではない）だけ着き，最後だけ EOB．受信 port の `replay_play` は送信の終わりの帳簿（UR-33d の `unconf`）に入れない（`BurstAck` は来ない）．`replay_recv` は一つ取り出し，なければ timeout まで待って `Timeout`．
- 前の process の残り（open より前の状態）を config で置く：`left_recording: Vec<LeftRecording { slot, frontend, ratio }>`（まだ流れている radio），`left_input: Vec<(port, due, Vec<Iq>)>`（`due` に入口へ着く古い word．open からの時間）．test だけの道を二つ：`FakeDevice::reopened(&old)`（DRAM，record の範囲，入口，流れている radio を引き継ぎ，役と handle だけ新しい device＝次の process）と，DRAM を直に埋める関数．
- fault：`ReplayRecordOverrun(port, m)`（index m で radio が止まり，報告を一つ），`ReplayRadioStopIgnored(slot, frontend)`，`ReplayRecvSequence(n)`，`ReplayRecvTimeout(n)`，`ReplayRecvWrongTime(n)`，`ReplayRecvLost(n)`．record の報告の queue は device に一つで 128 を超えると古いものを捨てる．
- log（test の証人）：`Open { roles }`，`RadioStart`，`RadioStop`，`Recv` を足し，`Connect` を消す．

`fake_replay.rs` は今 3 997 行．受信の側は新しい file `fake_replay_rx.rs`（状態と `advance` は純粋な struct `RxLine`，device の lock も clock も持たない）に置き，差分試験（test plan §3）がそれを直に回す．

## 3. `ReplayCall` と port の対応

- 一台の port は送信が先，受信が後（設計 §7.1）．受信 channel の local port は「その device の送信 port の数（`tx_replay` のときだけ）＋受信の順番」．この対応は `Core::replay_roles(device) -> Vec<ReplayRole>` 一つが作り，open も arm もそれを使う．`rx_place` は RX-4 で要るときに作る．`tx_ports_of` は `description.replay` が `None` なら空を返す（今は送信 channel を全部返すので，host 送信＋受信 Replay で host の channel を Replay の port と取り違える）．
- `ReplayCall`：3a で `open(roles)`．3d で，arm の掃除が使う `record_local`，`restart_local`，`fullness_local`（`stop_local` の隣），`rx_stop(None)`，`recv_local`．`rx_start` は RX-4（呼ぶ所がまだない）．どれも同じ `run` を通す（`rp2b_s11a` の「Replay の method を呼ぶ file は `call.rs` だけ」の表に足す）．

## 4. Bundle

`replay_open`，`replay_rx_start`，`replay_rx_stop`，`replay_recv` と `*_of(i, …)`．admission と loss の印は今の `replay_call`．`replay_recv` は待つので，admission の lock を持ったまま待たない（今の `replay_send_of` と同じ形）．

## 5. arm の掃除（送信でも受信でも，Replay radio は毎回）

順（一台ごと．`steps`）．(1)(2) は open の中，つなぐ前に済み，build の後に再生の STOP をもう一度：

1. `s = now`．
2. DRAM の計画：`plan_dram(mem, word, tx の数, rx の数, ports)`．送信の比較は**その device に** Replay の送信 port があるときだけ，受信の比較は**その device に**受信 port があるときだけ（宣言の最小は向きごとに，port のある device だけで取る：`channels.rs:487-496`）．受信は `share ≥ record_max_samples·4` と `word == record_align_samples·4` を足す（文は今の文の形）．`rx_packet` は `x3xx::RX_REPLAY_PACKET_SAMPLES`（2 032．Mock の `profile.rs:18` の私的な定数をここへ移す）**以下**でなければ refuse：大きいと Mock の `w_r` が実機より短くなる．
3. `max(s + W, s + RX_WAIT_MAX_NS)` まで待ち，報告を吸う（`W` は送信 Replay の stream がなければ 0）．**今ある装置の時計の待ち三つ（`wait_until`，`landed`，`zero_close`）に host の時計の期限を足す**：待つはずの長さ＋1 s．切れたら loss でない refuse `UR-13: the device's time did not advance`．rollback も同じ関数なので帰る．
4. **掃除**：使う全 port に `record(base_p, share_p)`（restart を含む）を置く．一回＝「全 port の fullness を読む（f1）→ 窓だけ待つ → もう一度読む（f2）」．port は f1 も f2 も 0 なら済み．済んでいない port だけ restart して次の回へ．残りの期限が窓より短ければ，窓を縮めずにその場で refuse．窓は `rx_window_ticks(2 032, 2040, …)` ＝ 23.73 ms（前の process の rate は分からないので一番遅い rate．受信 port がなくても `x3xx::RX_REPLAY_PACKET_SAMPLES` を使う）．上限は **8 回，かつ 1 s（owner 決定 2026-12-22．bench の掃除の行 505 件はどれも 2 回以下）**で，定数二つに置く．窓と期限は **host の時計**で測る（装置の時計が止まっても帰る）．超えたら refuse（複数 device なら今の規則で `device <i>: ` が付く） `UR-13: Replay port <p> did not stop recording; the radio is not usable until the device is opened again`．
   続けて受信 port ごとに `recv`（timeout 1 ms）を `Timeout` が返るまで呼び，`Packet`，`Sequence`，`Other` は捨てる．`Err` は今の失敗の道．自分の 1 s の期限を超えたら refuse `UR-13: Replay port <p> did not stop reading out; the radio is not usable until the device is opened again`．最後に報告をもう一度吸う（設計 §8.4 (5)）．
5. 送信 port があるときだけ：零の書き込み（今のまま）．
6. `check_rates`：送信 port があれば `Dir::Tx`，受信 port があれば `Dir::Rx`．
7. 送信 port だけに零の再生．

- **禁止**：`record` で範囲を置いていない port への restart（既定の範囲は 0・全メモリで，他の分け前を壊す）．`Unused` の port への record と restart．受信 port への零の再生．
- 対象の device：送信か受信の Replay port がある device（今は送信だけ）．`provider/mod.rs:783` の `replay` は二つの役を兼ねているので分ける：arm を呼ぶのは送信か受信の Replay があるとき，host の**受信** streamer を開かないのは `rx_replay` のとき（789），host の**送信** streamer を開かないのは `tx_replay` のとき（796）．1000 行の `cleanup` の条件は両方の OR．`check_rates` には layout の channel 番号を渡す（`core.rs:1294`）．
- rollback：全 port の STOP に `rx_stop(None)` を足す．受信だけの device は零の再生なし．
- reclaim の `settle_with`：再生の STOP に全 radio の受信の stop を足す（掃除は次の arm）．
- 送信だけの Replay radio の arm は `max(W, 100 ms) − W` ＋掃除 24 ms だけ長くなる（掃除が毎回：設計 §8.4）．

## 6. 操作の列

| # | 列 | 期待 | 前提 |
|---|---|---|---|
| O1 | 送信 A＋受信 A で open | commit 一度，→ Replay の辺だけ back edge，spp 2 032，tick rate 一致 | VERIFIED（R4 r3，slot 0，D＝1）．D > 1 と slot B は INFERRED |
| O2 | 送信 B＋受信 A で open | back edge なし | INFERRED（R1，R3a は送信なし） |
| O3 | 受信だけ 2 port | upload streamer なし，零なし | VERIFIED（R1，R9） |
| O4 | build が n 番目の呼び出しで失敗 | 作ったものだけを一度ずつ放し，同じ device の再 open は refuse．loss なら漏らす | source |
| O5 | open の前に radio が流れ，入口に古い word（S21） | 掃除の後の record の先頭が新しい sample．1 packet の残りでも，`samples`＝2 でも | overrun の後の 2 回は VERIFIED（R9）．前の process の kill，1 packet の残り，2 sample は INFERRED（RX-4 の bench） |
| O6 | 受信だけの後，新しい device で送信＋受信（S22） | 零は掃除の後，掃除は使う port の分け前だけ，零の再生は送信 port だけ | source |
| O7 | stop の効かない radio | 上限で refuse，rollback，他の port に書かない | INFERRED |
| O8 | `recv` が待つ間に `stop`，`play`，`fullness`，別 port の `recv` | 待たされない | INFERRED（bench の STOP は `recv` の後の同じ thread から．UHD は `_last_stream_cmd` を lock なしで書く） |
| O9 | `recv` が待つ間に loss が publish される | その `recv` は一 packet の timeout で返り，次の呼び出しは native に届かない | source |
| O10 | 掃除の途中の loss | その後の呼び出しなし，rollback なし，publish 一度 | 今の規則 |
| O11 | 遅れた `rx_start` | fullness 0 のまま | VERIFIED（R6） |
| O12 | STOP の後の古い packet | EOB まで吸うと次の命令の packet だけになる | VERIFIED（R3） |
| O13 | reclaim | 再生の STOP，radio の stop，待ち，drain，free の順．radio の stop が失敗したら `KEPT` のまま | source |
| O14 | host 送信＋受信 Replay，送信 Replay＋host 受信，device ごとに向きが違う | 普通の側の streamer は今どおり開き，Replay の側だけが役を持つ | source |

`EA-16` との突き合わせ：新しい refuse は arm の二つ（掃除，spp）と役の検査で，どれも Module が `rx_replay` を refuse する間は受信からは出ない．spp の refuse の文：`UR-13: the device's receive Replay packet of <n> samples is longer than the <m> the profile declares`．送信 Replay の使う人に新しく見えうるのは掃除の refuse だけ（今の `UR-13:` の形で，`arm` が失敗する）．Python の名前と引数は変わらない．`no_replay()` の文（`tx_replay` だけを名指す）は RX-4 で直す（受信だけの radio は RX-4 まで作れない）．

## 7. specs（実装と同じ sub-step で）

UR-2 と UR-34 の列挙，UR-3 の関数の表（`uhd_usrp_get_rx_subdev_spec`），UR-2b（method の表：`replay_connect` を消し四つを変える・足す），UR-2c（`ReplayRole`，`ReplayInfo`，`ReplayRecv`），UR-3b（native の関数の表，二段の open，back edge，lock，放す順），UR-13b・13c（受信の Replay も streamer なしで比べる），UR-13d（掃除，零は送信だけ），UR-29a（新しい呼び出し），UR-33b〜e（Fake）．`KNOWN_LIMITATIONS.md` は変えない（使う人に見えない）．UR-28a の record の報告の行は RX-4：`block::drain` は今は `record` を読んで捨てる．

## 8. sub-step（どれも単独で緑）

- **3a 役の表**：`ReplayRole`，`check_roles`，native の open/build，`replay_connect` の削除，Fake の役，arm は送信だけのまま open に役を渡す．back edge と受信の配線も build に入り，`ReplayInfo` の二つの欄もここで足す．二度目の open が使う `ezsdr_replay_rx_stop` と `replay_rx_stop`，Fake の `RadioStop` の log と config の `rx_spp`・`rx_recv_max` も 3a．**`connect` の移行を全部ここで済ませる**：`provider/test_support.rs:1845-1882`（`ReplaySpy`），`bundle.rs` の表（909-943，2301-2380），`arm_tests.rs`（164，242〈同じ役で開く〉，249-260，325-367，411，443，460，578，676-701），`tests/fake.rs:16028-16067`，`tests/common/replay_smoke.rs`，`rp2_u03` の関数の数，mutation の行（`mutations.json` の `connect` を含むもの）．約 600 行．
- **3b native の受信**（`Recording` の上だけ．Fake の `rx_start` と `recv` は既定の refuse，`replay_poll` は空の `record`）：`rx_start`，`recv`，`record_poll` と Rust・Bundle．`poll_raw` が変わるので `rp2_k01`・`k03`・`k04` の log もここで直す．約 300 行．
- **3c Fake の受信**：`fake_replay_rx.rs` と fault．約 500 行．
- **3d arm と reclaim**：掃除，rollback，`check_rates(Rx)`，受信だけの device．約 350 行．

hardware test：`hw_8c_replay_connect` は役の表の `hw_8c_replay_roles` に置き換え（body は `tests/common/replay_smoke.rs`，Fake で予行）．`hw_8c_replay_rx_roundtrip` を 3c で足す：送信 A＋受信 A と送信 B＋受信 B，rate は D＝1 と D＝200 で開き，何も再生せず 4 packet を録り，読み出して数・時刻・EOB を見る（送信しない）．読み出しの途中で STOP して読み直す列も一つ．RX-4 の bench に回す未測定：録り中の process の kill の後の掃除の回数，別 thread の `recv` と STOP．`hw_8c_replay_open_info`，`_open_stop`，`_free`，`_info_matches_the_vocabulary` は役を渡す形に直す．流すのは RX-4 の bench（attenuator の確認が要るのは送信する test だけ）．

## 9. 実装者への注意

- 1 sub-step の終わりに `cargo fmt --all`．mutation は `remote_mutate.py` だけ．commit しない．`design/` の規則番号を変えない．版と `SCHEMA_CHANGELOG.md` に触らない．
- 消す名前（`replay_connect`，`ReplayLink`）を `plan/maintenance/tools/mutations.json` の `old`・`new`・`filter` で grep し，届く列の test は置き換えなしに消さない．
- wall clock に頼る test を足さない．乱数の test は seed を固定して失敗のとき印字する．
- 新しい状態や失敗の道を足したら，test plan に行を足して報告する．
