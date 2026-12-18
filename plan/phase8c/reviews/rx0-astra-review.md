# 受信側 RFNoC Replay — Step 0 adversarial review

**Reviewer**　GPT-6（Codex）  
**対象**　`main` `447e56ec`、2026-12-18 `design.md`（以下 D）。末尾の owner 決定を優先した。  
**調査**　リポジトリ、8c の probe、指定の bench 記録、指定された開発 image 内の UHD v4.10.0.0 source を読み取り。変更・ビルド・試験・実機操作なし。  
**表記**　以下の `UHD/` は [EttusResearch/uhd v4.10.0.0](https://github.com/EttusResearch/uhd/tree/v4.10.0.0/) 以下。`radio/`、`uhd/`、`mock/`、`sink/`、`kernel/` はそれぞれ `crates/ezsdr-{radio,radio-uhd,mock-radio,sink-capture,kernel}/src/` 以下。

## 1. ドラフトを読む前に立てた失敗シナリオ

- 受信 command は正時に通ったが、前回の record の FIFO に残った sample が新しい領域の先頭に入る。fullness と要求数は一致する。
- 同じ stream の片方だけ開始が遅れる。共通の record error queue からはどの port か分からない。
- 自然終了を予約した A を早く Stop し B を開始する。A の古い終了予約が B を切る。
- 読み出しの packet を一つ落とし、retry の先頭に前の command の残りが届く。長さだけを検めると別の時刻の sample を正常として渡す。
- 受信のために Replay の mutex を保持したまま `recv` が待つ。送信の lease 補充、STOP、零の再生が間に合わない。
- Run の終了時に、Sink の未処理 Action、開始済みの capture、未消費 block、別の view、Processor の入力が同時に存在する。Provider は残りの必要量を知らない。
- Mock が record 時点の信号を読み出し時点で再計算する。計算に必要な送信履歴はすでに回収されている。
- process の kill 後、前回 RX だった port を次は TX にする。前の入力が新しい零の領域または送信波形に混ざる。

## 2. 判定の要点

**案 A の方向は維持できる。現ドラフトは FAIL。RX-0 の調査は進めてよいが、RX-1 の契約確定には早い。**

特に **Q5 の根拠は成立しない**。HD-10 は、Provider が capture の必要な区間を知れることも、その区間だけを送って同じ結果になることも保証していない。さらに KC-46b は D:38,253 の前提を明文で否定する。ここは owner に戻す必要がある。

ほかに、受信実データの時刻を保証する条件、RX の書込み終了、予約した cut の所属、送信と共有する native layer に実装前の決定が要る。

## 3. Blocking

### B1. Q5 の「待っている capture が頼んだ分だけ」は現契約から計算できない — VERIFIED

D:149,254,295,349–355,423。

**列**　同じ radio、同じ接続、同じ時刻までに同じ block を publish する二つの Run を考える。一方だけに Sink 宛ての capture request があり、まだ recording 中である。そこで orderly stop。

**結果**　Provider から観測できる状態は同じ。Q5 は一方に読み出しを要求し、もう一方には何も読み出さないことを要求する。現 API では区別できない。

- `kernel/module_api.rs:1172–1208` の `PrepareContext` にあるのはその instance の Action receiver、link など。Sink の queue や残数を読む handle はない。
- `kernel/stream/link.rs:119–136` の `DataLink` に需要、消費位置、capture の状態を問い合わせる機能はない。
- `design/10-host-data-path.md:43–48,65–67`、`sink/lib.rs:300–323,351–389,488–493`。own capture、順番、seam、`at`、cancel で必要区間が変わる。N は**到着した sample 数**である。
- `kernel/coordinator/ending.rs:299–321`。step 1 で未配達 Action は捨てられる。admitted の一覧からの復元も誤る。

さらに `at=1000, N=10` で最後の 10 sample だけが必要な場合、先頭の 10 sample を送っても capture は始まらない。1000 まで飛ばして送れば、今度は SC-13 の先頭 gap と、同じ port に接続した別の consumer の内容が変わる。

**推奨**　Kernel と Sink を変えない条件を維持し、orderly stop は **既に終了したものを含む未配達の連続 prefix を、stop 開始から 4 s の範囲で通常どおり送る**。残りの区間を記録する。DRAM 上限は維持する。

必要な区間だけを読むことを厳密に維持する場合、需要を受け渡す契約と複数 consumer の意味が必要になる。これは D の B2 を退けた理由に直接当たる。RX-1 での局所実装では閉じない。

### B2. Provider の stop 中に Sink が回るという VERIFIED の記述は誤り — VERIFIED

D:38,147,253–255,375,390–392。

**列**　先頭から 10 万 sample の capture。容量 1 の DropOldest link。record 中に Lease expiry または Policy `stop` を data thread が検出する。Provider が stop の中で 2,000 sample の block を 50 個流す。

**結果**　Sink はその間一度も動かない。少なくとも 49 block が落ちる。step 3 の drain では復元できない。4 s 内に device から全量読めても S1 は成立しない。

`design/06-kernel-coordinator.md:464–465`（KC-46b）はこの損失を明記している。`kernel/coordinator/paced.rs:159–168` が同じ thread で Provider を止める。`design/04-run-and-session.md:138–144` では Simulation も stop と drain が別 step。

通常の client 起点の終了でも SC-21 の drop-class に配達保証はない。`bench/2026-12-08-n141/README.md:10–20` は 200 MS/s で二つの view の欠落箇所が実際に異なることを示す。

**要求**　成功条件を DRAM record、正常な readout、link の受理、artifact の完全性に分ける。S1/S16 を終了原因別に書き直す。必要な保証が artifact 完成までなら、現在の cleanup 順序と link 方針も設計対象に入る。

### B3. 自然終了の予約を通常の Stop と同じ item にすると、別の segment を切る — VERIFIED

D:16,116,187,231,291,379–380。

**列**　A を `[100,1100)` として予約。200 で Stop、300 から B を 2000 sample 開始する。あるいは A の直後に、A の終了前を `at` とする B を予約する。

**結果**　1100 に A の終了 item が残れば B が途中で切れる。逆に `Line::streaming()` が予約した将来の終了まで再生して off を返せば、T0 の最初の segment が動作中でも `start_rx` と `cold` 更新が通る。D:116 と S5 の期待を一つの bool では満たせない。

現行は `radio/timeline.rs:253–264,432–467,488–533`、`radio/staging.rs:2532–2539`、`uhd/provider/control.rs:531–555`。`streaming` は予約済み全 item の最終状態で、自然終了と予約者の対応がない。

**要求**　上限を segment に属する sample index として持つ。`start` の予約 identity と上限、実際の cut、装置の占有、配達中の状態を分ける。自然終了はその segment にのみ作用する。T0、明示 Stop、早い後続 start、同時刻、設定拒否による halt、prune、abort を共有 `timeline` の一つの規則にする。

特に「T0 は Stop が要る」「有限 start は続けて予約できる」「その間に `cold` 値を受ける時点」の三つを明文化する。S5 の B を単に `at` 順に挿入してはならない。

### B4. fullness が示すのは書き込まれた word 数であり、正しい segment の有効 sample 数とは限らない — VERIFIED / INFERRED

D:46,54,164–166,174,183,187,248,263–264。

**列**　A の受信を途中で Stop。最後の packet または Replay 入力 FIFO の処理が残る。fullness が 1 ms 間隔で二度同じになる。B の `record()` で先頭から再開する。

**結果（INFERRED）**　残った A が B の先頭に入り、B の真正な後端が押し出される。fullness は予定量に到達し、D の判定では正常になる。B の時刻を付けた別の信号が得られる。

**VERIFIED**

- `UHD/fpga/usrp3/lib/rfnoc/blocks/rfnoc_block_replay/axis_replay.v:20–26,580–592,672–705`。restart は counter と address を初期化する。record FIFO の `clear` は `1'b0`。溢れた入力は back-pressure の下で残り得る。
- 同 `:648–665,749–757`。fullness の増加はメモリへの transaction の完了による。入力の終端を示すものではない。
- `UHD/host/lib/rfnoc/dram/dram_helper.cpp:57–68,211–221` の二度読みは **upload の進捗確認**に使われている。radio の停止・排出完了の証明ではない。
- `UHD/.../rfnoc_block_replay.v:241–250` では入力の `tkeep`、timestamp、length、EOB を使わない。

**要求**　通常満了、途中 Stop、overrun、missed start の再発行、前 process の残りについて、書込みを終了と判断する条件と、次の record へ安全に移れる条件を分ける。停止確認に失敗した port は再利用しない。R5/R7 は次の record の**内容**まで判定する。

### B5. 2 ch の片側だけが late のときに異なる時刻を揃った sample として配達できる — VERIFIED / INFERRED

D:52,183,187,193,248。

**列**　同一 stream の port 0 の command は間に合い、port 1 は遅れる。port 0 はすでに `[0,m)` を録った。port 1 は fullness 0。`T1` から port 1 を再発行する。

**結果**　単に両 port の短い方の長さを取れば、port 0 の index 0 と port 1 の index `i1` が同じ block の先頭になる。両方に同じ時刻を付けるのは誤り。両方を録り直す場合も、先行 port の停止・排出が必要。

`UHD/host/lib/rfnoc/replay_block_control.cpp:778–787` は `error_code` だけを共通 queue に入れる。`src.instance` はログだけ。`radio_rx_core.v:524–554` は late ならデータを出さないが、その逆「fullness 0 なら late」は成り立たない。D:248 の順では上限まで待ってから late を検出するため、`T1` は必ずその上限を過ぎる。

**要求**　開始確認に独立した時限を置く。port ごとに録れた区間 `[first_i,end_i)` を持ち、両方 valid として出せるのはその共通部分だけとする。片側の再発行か、グループ全体の再始動かを決める。未確定の 0、遅れて届く前の報告、二度の late、発行途中の失敗を別途扱う。故障を late と断定してはならない。

### B6. 受信の `Radio#slot:0` 固定は現行 layout の一部を誤配線する — VERIFIED

D:237,240。

**列**　`rx=["0:A:basic_rx:1"]` を選ぶ。または同じ slot の `basic_rx:0` と `basic_rx:1` を二つ選ぶ。

**結果**　指定していない front end 0 を録音するか、同じ出力を二度接続する。Mock は layout 上の正しい channel を出せるため parity も破れる。

- `design/07-radio-model.md:325–328` は BasicRX/LFRX の 0 と 1 を認める。
- `UHD/host/lib/usrp/x300/x300_radio_control.cpp:1086–1107,1588–1605` は RX front end を port に対応させ、二つを持つ。
- `UHD/host/lib/usrp/multi_usrp_rfnoc.cpp:1225–1245` は `get_chan_from_dboard_fe` の結果 `block_chan` を使う。
- `UHD/fpga/usrp3/top/x300/yaml_include/x3xx_radio_base.yml:38–59` は Radio、DDC とも 2 port。
- 8c probe `5aef2024:plan/phase8c/tools/replay_probe/replay_probe.cpp:858–863,3162–3168` は slot ごとの port 0 の実験である。

**要求**　装置、slot、front end、Radio port、DDC path、Replay port、論理 channel の対応を arm 前に確定する。command にも同じ対応を使う。TX 用 `ReplayLink` の slot だけの規則を RX に流用しない。

## 4. Major

### M1. B10 が確かめた精度を超えて first sample を VERIFIED としている — VERIFIED / INFERRED

D:67,165–167,317。

**列**　Replay の先頭が実は 1 sample ずれている。別々に open した host と Replay の marker onset を比較する。

**結果**　現在の測定幅の内側で PASS し得る。`bench/2026-12-18-b10/README.md:7–17,27–32` は A で 200367–200370、B で 200327–200329。`first_minus_T_ticks=0` は host の観測である。装置は X300 #1。X310 そのものの実測でもない。

最初の sample が同じだという推論は合理的だが、1 sample の同一性は **INFERRED** に下げる。`KNOWN_LIMITATIONS.md:253–258` の 20 rate は settling の測定で、全 rate の時刻一致の証明には使えない。

時刻の規則は `design/01-time-model.md:160–162`、`design/07-radio-model.md:291–297` に従い、root の origin を `O`、比を `p/q` として sample domain の tick `i` を `O+i·p/q` に対応させる。再生時刻、host の受信時刻、byte offset を origin にしない。X3xx は `p=D,q=1`。late で `i1` から始めても origin は変えない。

### M2. 奇数 cut と partial word の扱いがない — VERIFIED / INFERRED

D:16,174–175,183,191。

**列**　偶数長で開始し、Stop または Run end が index 101 で切る。あるいは overrun が奇数 sample の packet で終わる。

**結果**　404 B の `config_play` は拒否される。408 B を読めた場合でも 102 個目の有効性は fullness だけでは分からない。最後の不完全 word を正常な 2 sample として出す危険がある。

`UHD/.../axis_replay.v:83–92`、`UHD/host/lib/rfnoc/replay_block_control.cpp:480–485,698–708`。入力の `tkeep` は B4 の通り未使用。

論理区間と物理転送区間を分け、**確認できた** word の範囲だけ外側へ整列し、前後の余分を公開前に切る。最終 sample の実在を確認できない場合の tail を決める。読み出し開始位置だけを偶数に下げても不足する。

### M3. 読み直しには旧 command の排出と、再開位置の証明が要る — VERIFIED / INFERRED

D:48,53,191–194,242。

**列**　chunk の途中で packet loss、短い正常 return、次の `recv` で sequence error。STOP の後に残った packet が retry に到着する。

**結果**　`have` だけで再開すると、旧データを新しい区間へ入れるか、欠落・重複を正常として渡す。2 ch では片方だけ先へ進み得る。

`UHD/host/lib/include/uhdlib/transport/rx_streamer_impl.hpp:150–203` は途中の error を次回へ保存する。`dram_helper.cpp:127–169,268–295` は失敗した chunk を全体として再試行し、成功時だけ位置を進める。D の部分再開を検証した例ではない。`axis_replay.v:48–50` の timestamp も指定した場合だけで、record の timestamp ではない。

**推奨**　公開単位を bounded chunk とし、全 channel の必要数、metadata、終端が確定してから一度だけ publish する。失敗 chunk は全体を再試行する。旧 packet を排除できない場合は打ち切る。retry 回数の定義も独自に固定する。

### M4. 現行の 1 s join と 4 s readout は両立していない — VERIFIED

D:37,248–256,261,354,390。

**列**　1 GbE で 300 MB が残り、capture がそれを要求している。orderly stop。あるいは stop 直前に通常 readout の retry が始まる。

**結果**　現行の RX join は 1 s で owner を detach する。単純に RX join を 4 s にすると control 1 s、TX 1 s と合計 6 s。RS-8a が先に終了処理を放棄し得る。

`uhd/provider/mod.rs:83,549–593,928–996`、`kernel/run.rs:514–527,554–585`。RS-8a は超過した worker を停止しない。`dram_helper.cpp:143–159` の drain は timeout まで繰り返し、`recv` 自体の timeout も packet ごと。

**要求**　stop 入口で一つの host monotonic deadline を決め、既進行の readout、全 device、retry、排出、join に残時間を渡す。TX-before-RX を保つ。時限後に戻った detached owner が publish、clock 終了、tail、stats を二重に書けないよう所有権を確定する。既存の `segments` の試験だけでは D:261 の主張を支えない。

### M5. 同じ device の RX owner 一つでは、記載された直列の処理順が成立しない — VERIFIED / INFERRED

D:198–201,226–231,244–248。

**列**　別 stream A、B を同じ装置で同じ T0 に開始。A は低 rate で長く録り、B は短く録って読み出し、次の開始を予約する。

**結果**　A の上限まで owner が待てば B は開始できない。両方を先に開始しても B の readout 中に A の Stop、late 判定、次の configure を取りこぼす。`readout_free_at` 一つだけでは前の予約を Stop が短縮した場合の順序も定まらない。

`radio/timeline.rs:264–276,439–467`、`design/07-radio-model.md:291–297,416–418`。8c の upload でも取消しと後続予約を再計算する規則が必要だった。

**要求**　port ごとの record 状態、stream ごとの配達状態、device ごとの readout の順番を別に持つ。owner は次の期限までに戻る bounded な turn で駆動する。同時終了、早い Stop、予約後の拒否、実測が宣言より遅い場合の後続 origin を共有規則で定める。

### M6. `replay_readout` の一括 native call は TX の期限と loss 規則を破り得る — VERIFIED / INFERRED

D:239–244。

**列**　RX の `recv` が 100 ms 待つ間に同じ block の TX で issue または STOP が必要になる。待ちの途中で他 device の loss が発表される。

**結果**　handle の control mutex を保持していれば TX の 5 ms の issue lead を超える。解放するだけでは、native 内で loss 後に新たな STOP、drain、再発行を開始し得る。

`uhd/uhd.rs:837–853,1522–1593` は control、send、drain を別管理する。`uhd/provider/replay/call.rs:1–10,26–55`、`design/18-uhd-radio.md:187,601–604` が loss admission と lock の規則。D:244 の「今の device の lock で順に並ぶ」は事実と異なる。

**要求**　command 設定と発行の直列化、streamer ごとの `recv` 排他、非待機の record queue drain を分ける。readout の各操作の admission、停止可能な境界、buffer 容量と IQ 単位、戻り値の sample 数・metadata・失敗分類を ABI に書く。partial open の所有権、例外封じ、逆順解放、loss 時の保持と reclaim は UR-3b を継承する。

### M7. open の順番、TX の零領域、role 変更後の回収が未確定 — VERIFIED / INFERRED

D:35–36,218,237–244,263。

**列**　RX 専用で終了せず kill。次は TX+RX、または TX 専用で同じ device を開く。別の列では RX Replay + host TX の streamer が RUN 中に reopen する。

**結果**　現在の `setup` は全入力を upload 用に接続し commit、`connect` も毎回 commit する。既存呼出し順のまま RX を足せない。旧 RX の残りを除かず TX の零領域を書けば、零でないデータを零として再生する危険がある（INFERRED）。

- `crates/ezsdr-radio-uhd/cpp/replay.cpp:87–111,481–492,505–511`。
- `uhd/provider/replay/arm.rs:147–171,182–225` は TX port のみ数え、`ports[0]` を使う。RX-only の分岐が要る。
- `uhd/uhd.rs:932–945,969–1010` の reclaim は playback STOP と TX report drain。radio RX の停止を証明しない。
- `uhd/provider/tx.rs:1031–1057`、`UHD/host/lib/usrp/multi_usrp_rfnoc.cpp:493–505`。host TX の再 open には graph commit がある。

arm は role 表を先に決め、旧動作の停止、確認、role ごとの接続、Replay graph の一括 commit、適用 rate の再確認、TX がある場合だけの零書込み・再生・ACK、途中失敗の rollback の順を明記する。実際の順番は R4/R7 で検証する。

`UHD/host/lib/rfnoc/graph.cpp:287–298` は commit で topology と property を解決する。「commit は port を flush する」という D:237 の一般化は未確認。**一度**の範囲を Replay 自身の配線と UHD 内部の操作に分ける。

KL-60 は open 自体が失敗・segfault し得る（`KNOWN_LIMITATIONS.md:44–48`）。arm 後の処置では解決しない。新 process と同じ process 内の reclaim の両方が要る。

### M8. loss、tail、validity、link の損失を同じ overflow にまとめられない — VERIFIED

D:18,183,192–194,254,295,385。

**列**　record overrun で 1000 sample 欠け、その前の readout も 200 sample 残して失敗。あるいは全 record が正常で、要求のない末尾を Q5 で捨てる。

**結果**　全 1200 を `sequence` と呼ぶ、二重に lost を計上する、正常な意図的打切りを device overrun と呼ぶ、のいずれも原因を誤る。最後の block の後には gap を載せる block がない。

`design/07-radio-model.md:116,128–132,209–217,285,405`（RM-10/11/17/18/24/38）、`radio/lib.rs:618–665,693–698`、`radio/rx_link.rs:39–78`。現 RM-17 は再開を約束し、hot payload は 2 cause 固定。D:295 の「変えない」には収まらない。

- tail は終了時に発行し、時刻は最初の欠落 sample。clock 未登録なら対応する primary root。cut の時刻を event 時刻にしない。
- 2 ch の共通 prefix で切る選択は SC-14 と両立する。その場合、良い側も失われた長さと原因を明記する。片側を継続するなら validity の変化で block を割る。
- `Block` の `Full` に対して、保存済みで待てる Replay を「device が待てない」場合の例外に入れる根拠がない（`design/02-stream-contract.md:237`）。retry または停止と event を規定する。drop-class の `DropCarry` とは別である。
- Q5 の打切りは専用 event を推す。`design/04-run-and-session.md:226–232` の event body の欠落・省略を考えると、区間の永続記録まで約束するなら counter だけでは不足する。

### M9. Mock の「届ける時刻だけ遅らせる」では信号を保存できない — VERIFIED

D:270–283。

**列**　SimulationChannel で RX が A を記録。TX を Stop し、周波数や gain を変えて B を送る。A の readout が後で来る。または A の記録途中で orderly stop。

**結果**　A の sample を publish 時に計算する現在の方式では、既に回収した TX waveform や変更前の値を必要とする。停止後は `Floor::Never` を撤回できない。

`mock/lib.rs:801–834,1555–1602,2711–2741`、`design/09-mock-radio.md:221,230`、`design/11-simulation-channel.md:106`（CH-12）。

**推奨**　Mock も record 時に sc16 の内容を確定し、共有する二つの view はその内容から作る。保持上限は装置の分け前に対応させる。履歴を保持する案なら MR-32/33、CH-12、停止後の寿命に証明が要る。Simulation の orderly drain と 4 s の関係も決める。

### M10. RM-32 除外と U_r の宣言に、まだ実測と判定規則がない — VERIFIED / INFERRED

D:19,95,222–231,271,305。

**列**　2 stream が同時に読み出す。二台では別 link で同時。片方が retry し、同じ host で TX upload も進行する。

**結果**　各 readout が単独の U_r を満たしても、同時には次の origin に間に合わない。Mock だけが次の snapshot を正常に開始できる。

`design/07-radio-model.md:362,370–381`、`radio/channels.rs:445–458,827`、`radio/measurement.rs:368–383`。RM-35 の用語では宣言する速度は `UpperBound`（`p≤m`）、固定費は `LowerBound`（`p≥m`）、最大長は `UpperBound`、整列は `Multiple`。D:95 の物理的な上下限と rule 名を混同しない。

`bench/2026-12-07-8c-probe/README.md:24` の B8 は host RX と upload。`bench/2026-12-08-8c-b/README.md:34` の B4 は二つの再生。どちらも同一 DRAM の record と upload/readout の保証ではない。

**要求**　RM-32 の除外は定常の RF sample rate に限る。別に readout の実際の帯域制御、device 間の集計範囲、TX との競合、再試行費用、固定費を測る。R2/R3 だけでなく R4 も admission 値の確定前に行う。#130 の前提を暗黙に解決済みにしない。

### M11. `samples` の wire spelling と host radio の有限長動作を決める必要がある — VERIFIED

D:16,126–131,187,290,351,393。

**列**　Python が文字通り `params: {"samples": 101}` を送る。別の列で host の有限 segment が開始時に late となる。

**結果**　前者は Provider に届かない。後者は既存処理では「cut がある」で即終了する。

`kernel/session.rs:59,398–400`、`kernel/event.rs:1354,1451`、`kernel/spec.rs:80–91,124–127`。param の型は `BTreeMap<Key,Value>`。裸の `samples` は Key として不正。Python 引数は owner の `samples`、wire は例えば `radio.rx.samples` にする。

`mock/lib.rs:2011–2017`、`uhd/provider/control.rs:531–555`、`uhd/provider/rx.rs:589–595,623–650`。共有 parser で不正型、Bool、未知 key、0、負値、上限、整列、時刻積の overflow を拒否し、予約前に確定する。Python は `session.py:650–664` の channel 更新を送る前に検査する。

host の有限長は論理上の cut として実現できる。奇数・1 sample を認め、Replay の偶数制約を流用しない。有限 hardware command を使う場合は `UHD/host/lib/rfnoc/radio_control_impl.cpp:1083–1114` の 48 bit word 上限と SPC の切り上げ、`ddc_block_control.cpp:442–450` の D 倍を考慮する。host の overrun 再開の意味も維持する。

### M12. Q4 の timeout に必要な情報と S2/S11 の期待が合っていない — VERIFIED

D:100–117,137,303,376,385,407,422。

**列**　Session 接続直後に長い最初の segment を Stop、短い snapshot を予約。あるいは `request` を二つ出し、先の readout 中に次の `result` を呼ぶ。

**結果**　client の最後の `samples` だけでは、前の readout、実際の origin、T0 segment の長さ、読み出しの順番を知らない。小さい capture は正常でも timeout し得る。

`crates/ezsdr-server/src/lib.rs:372–376` は `connected` 前に T0 まで進める。Python の S2「T0 の前に stop」はできない。実機では既に録った prefix の readout が必要になり得る。`protocol.rs:241–265,310–323` の connected/status に新 capability や予約済みの時刻はない。`python/ezsdr/session.py:681–695,741–775,1127–1141` もそれを復元しない。

また `design/10-host-data-path.md:44–48,79` は capture が SampleClock を越えて続くことを認める。tail の後に block が来なければ通常は `CaptureTimeout`、Run end は partial または未開始。次の segment で満ちれば複数 map になり得る。S11 の `CaptureGap` 固定と KL-61(d) は誤り。`session.py:1196–1205` 参照。

**要求**　Q4 は維持し、必要な情報の提供方法を RX-1 前に指定する。EA-5/10 の reply と schema、`Output.result`、`pieces`、明示 timeout、予約拒否・早い Stop・queued request を含める。`next_at` は readout 前に登録済みの RX clock が存在しない場合がある。

### M13. 将来の Replay を「port 数と memory の差」だけで扱えない — VERIFIED

D:343–345。

**列**　X440 X4_400 で片側の Radio に channel を集中する。または X420 の 512 bit word に 2 sample の record を発行する。

**結果**　装置全体で port が余っていても経路がない。後者は 8 B しかなく、64 B word に足りない。

`UHD/CHANGELOG:26–31,498–502`、`UHD/fpga/usrp3/top/x400/x410_X4_400_rfnoc_image_core.yml:71–82`、同 `x420_X4_1000_rfnoc_image_core.yml:73–84`。複数 Replay block、bank ごとの memory、128/512 bit word がある。`plan/phase8/research/usrp-family-limits.md:141` では X440 に Replay のない image もある。N310 の既定 image は `UHD/fpga/usrp3/top/n3xx/n310_rfnoc_image_core.yml:83–88` で 4 port。

`plan_dram` は block 単位の計算として残せる。装置単位で一つ、`ids.front()`、一律 2 sample、TX 優先の物理 port 番号は X3xx の実装詳細に閉じる。読み出しと RF の timekeeper も独立に対応付ける。

HackRF/bladeRF では `samples` を論理上の有限受信長として受けられる余地を残す。`radio.hardware_time=false` で正確な絶対時刻と欠落位置を保証する問題は `plan/maintenance/33-radio-generality.md:83–89,112–118` の K2 に残る。メモリがないことだけでこの問題は解決しない。

## 5. Minor と記録上の訂正

- **Minor / VERIFIED**　D:79 の 1 GbE 200 MS/s「約 0.5 s」は Q5 採択後の値と不整合。1 ch は約 1.342 s、2 ch は約 0.671 s。1 ch 全量の転送は 100 MB/s の理想値でも約 10.74 s。
- **Minor / VERIFIED**　D:136 の 2 ch RX と同じ装置の TX Replay marker は計 3 port。2 ch の例では host TX または別装置を使う。
- **Minor / VERIFIED**　D:239–243 の新規関数は列挙上は三つ。role 表を渡す open/commit の ABI が不足している。
- **Minor / VERIFIED**　D:192 の「helper と同じ 10 回」は厳密には異なる。`dram_helper.cpp:288–294` は `>` を increment 前に判定する。
- **Minor / INFERRED**　D:151,343 の follow mode が契約を壊さないという断定は強すぎる。早い配達は Reactor の発火、capture の seam、cancel、Run end の結果を変える。
- **Minor / VERIFIED**　RX の最小 rate は TX の KL-40 と異なる。`radio/x3xx.rs:54–60,75–85` では D=2040 まであり、1 ch 全量の record は約 2738 s。kill の後の待ちを 268 s の例だけで判断しない。

## 6. 両 Provider の共有規則として先に固定するもの

1. `ezsdr-radio::channels` で selector の解析、方向別 capability、装置ごとの Replay channel 数と share、RM-32/35 の判定。旧 `replay` の扱いは両 Provider で同一にする。
2. `ezsdr-radio::timeline` で有限長の予約、cut の所属、同時刻順、後続 origin、halt、prune、abort、overflow の checked arithmetic。`staging` はこの結果だけを使う。
3. `ezsdr-radio::replay` で port の割当て、share 内の record/play 区間検査、device ごとの読み出し順、開始可能時刻と取消し後の再計算。零領域だけを検める `uhd/provider/replay/arm.rs:24–34` では隣の share を守れない。
4. `ezsdr-radio::rx_link` と共有する受信規則で、実在を確認できた区間、channel の共通範囲、late の先頭 gap、link discard、terminal loss の原因と時刻を決める。
5. FakeDevice は装置の状態と生の観測を返す。Provider の期待結果を先回りして返さない。Mock の合同試験とは別に、独立した参照 model で予約・故障・終了を検証する。

## 7. Bench と実装前の検証条件

| 項目 | 追加すべき判定 |
|---|---|
| **R1** | D=1 も再掲。D=3、25、255、2040 を追加。両 slot、非対称 rate、独立した非周期 marker、先頭・中間・末尾を比較。±数 sample の onset の一致と 1 sample の一致を別判定にする。 |
| **R2** | 1/2 port の全 share、短い 2/4 sample、packet・word・4 KiB 境界。fullness と報告に加えて全長の内容、順番、重複、欠落を確認する。 |
| **R3** | 1/10 GbE、単独・同時・二台、chunk サイズと間隔の sweep。先頭・途中・末尾の packet loss、short read、旧 packet、再試行後の内容一致。U_r/C_r を異なる長さで確定する。 |
| **R4** | RX record と TX upload、lease play、STOP、零再生、RX readout の各組合せ。TX の発行遅れ、停止確認時間、ACK、RX 内容を両方測る。RX Replay + host TX の reopen も含む。 |
| **R5** | origin 前後、奇数・偶数 cut、record 満了直前、readout 中の Stop。直後に異なる波形の B を開始し A の混入を検査。fullness の静止だけを合格条件にしない。 |
| **R6** | 一方だけ late、全 port late、command 発行途中の失敗、低 rate で正常なのに fullness 0 の期間。T1 の最初の index と各 channel の対応を確認。 |
| **R7** | record、readout、開始待ちで kill。次回は RX→RX、RX→TX、TX→RX、同一 process の reclaim。最初の open の失敗、所要時間、終了 status と次のデータを記録。 |
| **R8** | record、readout、retry、停止確認中の cable 抜き。二台の片方の loss、健全側への後続呼出し、再 open まで追跡。 |
| **R9（追加）** | 故意に小さい record 領域へ長い有限 command を送り、back-pressure と overrun を実測。片側だけの停止、最終 word、共通 queue、次の record の内容を確認。 |
| **R10（追加）** | 実 Module で orderly end の client 起点・Policy 起点・Lease expiry、容量 1 の link、遅い Sink、二つの view。4 s 打切り、5 s の内訳、artifact と tail を確認。 |

R9 は vendor の back-pressure 動作を利用する。D:334 の「起こせない」とする根拠はない。実機での再現性は INFERRED。RF を出す試験はすべて既定の owner による減衰器確認後に行う。

## 8. 最終 verdict と owner の決定事項

**VERDICT — FAIL / design revision required**

Q1〜Q4 の方向と Q5 の DRAM 上限維持に反対しない。Q5 の選択的 readout は前提が反証されたため、以下を決めてから RX-1 を始めることを推す。

1. **Q5 の修正**　Kernel 無変更を維持し、4 s 内の連続 prefix を通常の link に配達する案を採るか。選択的配達を必須とするなら需要を伝える契約を step 0 に戻す。
2. **配達保証と tail**　record 完了と artifact 完成を区別し、未配達の理由・区間をどの event と Manifest 項目で残すか。片側の故障時に共通 prefix で両側を終了するか。
3. **有限 segment の予約意味**　T0 の特例、後続 start の予約可能時点、`cold` 更新、Stop が後続予約に与える効果。
4. **API と測定値**　`samples` の wire key、Q4 の情報提供方法、拒否文、R1〜R6 を経た rate・整列・期限・retry の値。

最大の危険は、正常に見える block に別の時刻や別の channel の sample を載せることである。**一致を証明できない範囲は配達せず、欠落として観測可能にする**ことを、この段の受理条件に置くべきである。