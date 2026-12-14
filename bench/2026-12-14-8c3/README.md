# 2026-12-14：8c-3 段 1 — Replay radio を UHD Module を通して（slot A・slot B・OBX＋UBX の 2 port）

brief：[plan/phase8c/reviews/8c3-brief.md](../../plan/phase8c/reviews/8c3-brief.md)（Astra medium の確認つき）．条件：[conditions.json](conditions.json)．行：[results/](results)（hardware test の出力，`bench_8c3.py` の JSON 行，probe の要約行．生の log と Manifest は `~/.cache/ezsdr-bench/2026-12-14/`）．

装置：X300 #1（`347D545`，FPGA 39.3 HG，UHD 4.10，10 GbE），slot A = OBX，slot B = UBX-160 v2，各 slot の TX/RX → 30 dB → RX2．送信は 1 GHz，gain 0 dB，振幅 ≤ 0.5．owner の att 確認は最初の送信の前（`results/owner-confirm.txt`）．host の load1 は全体で 0.62 以下．build は `main` `398755a3`．

## 結果

| # | 項目 | 道具 | 結果 |
|---|---|---|---|
| 1 | smoke（送信なし） | `hw_8c_replay_*` 5 本，`hw_8c2b_arm_stop_free` | 6/6 PASS |
| 2 | upload（RM-40） | `hw_8c2b_upload_only` | PASS（1 port の 16 Ki，2 Mi，64 Mi frame：観測 ≤ 宣言 `C + ⌈bytes/U⌉`）．2 port の 3 つは skip |
| 3 | Stop → 次の repeat | `hw_8c2b_repeat_stop_repeat` × 3 | 3/3 `VERDICT PASS`（各回 6 場面：1・10・200 MS/s × Stop +20 ms と −3 ms，INCONCLUSIVE 0） |
| 4 | Stop の上限 W(rate) | `hw_8c2b_stop_bound_sweep` | PASS：1・5・10・50・200 MS/s × 10 回（1 port）．どの port の end も零の再生の ACK も `max(s, at) + W` の内側．2 port の 50 回は skip |
| 5 | issue lead | `hw_8c2b_issue_lead` × 3 | 3/3 PASS（1・10・50 MS/s，1 port，TIME_ERROR なし，発行され再生された） |
| 6 | 200 MS/s，300 s（B3/B4 を Module で） | `bench_8c3.py long` | `A`，`B`，`AB`（OBX＋UBX）とも：`radio.TX_UNDERFLOW`・`radio.TIME_ERROR`・`ezsdr.DEVICE_LOST` 0．`end` は port ごとに 1 行，`cause: stop`，`end_kind: observed`．upload・issue は port ごとに 1 行 |
| 7 | 時刻つきの始まり，#142 の RF，2 port の揃い | `bench_8c3.py onset`，10 trial × {1，10 MS/s} × {`A`，`B`，`AB`} × {Replay，host} | 12 run × 10 trial の全 channel が `class` ok（最初の 5 ms は idle + 3 dB 以下，onset は `at` の後）．onset は Replay も host も 40〜42 sample（1 MS/s），40〜41 sample（10 MS/s）．Stop と零の再生の後の 2 回目の repeat も同じ範囲．`AB` の channel 差は 1 MS/s で −2〜+2，10 MS/s で −1〜+1 sample で，host の `AB` と同じ |
| 8 | lease の mode の B7 late（50 ms 過去） | `replay_probe2 edge --case late --mode lease`，rate ごとに 10 回（毎回別の process） | 30/30 `VERDICT B7 INFO`，`rx_covered=1`，`radiated=1`，STOP は UNDERFLOW で確認．発行から電波まで：1 MS/s 2.18〜2.22 ms，10 MS/s 0.39〜0.55 ms，200 MS/s 0.21〜0.35 ms．late event：1 MS/s 63〜68，10 MS/s 20，200 MS/s 1 |
| 9 | issue lead 200 MS/s（1 port） | `replay_probe2 edge --case issue-lead` | lead 5，2，1，0.5 ms × 10 の全てで late 0，early・missing・late の RF 0，`ok=10`．submit は中央値 0.41〜0.42 ms，最大 0.62 ms |

## 読み（orchestrator）

- **VERIFIED**（上の条件で）：Module の Replay radio は，owner が 12-08 に決めた値（W：T = 10 ms，N = 74 752．issue lead 5 ms．C・U）を slot A の OBX，1 port の実機で守る（#2〜#5）．
- **VERIFIED**：OBX＋UBX の混在 layout は Module で動く．300 s の 2 port の再生，時刻つきの始まり，Stop の後の時刻つきの repeat（#142 の直し方：零の EOB 再生）を，Module を通して RF で確かめた（#6，#7）．混在構成の Run が実機で動いたのは初めて（KL の Ceiling と BP4b の一部．Basic/LF・CBX・XG は未確認）．
- **VERIFIED**：2 port の RF の揃いは，Replay でも host radio と同じ幅（検出の分解能 ±1〜2 sample の内）．板の違い（OBX と UBX）による差は検出の幅より小さい．
- **VERIFIED**：lease の mode で過去の時刻の play はすぐ電波になる（continuous の B7 と同じ形）．10 MS/s の 0.39〜0.55 ms は 12-07 の continuous（0.39〜0.49 ms）と同じ範囲．1 MS/s の 2.2 ms と 200 MS/s の 0.2〜0.35 ms は新しい値．
- **VERIFIED**：200 MS/s の 1 port では issue lead 0.5 ms でも late なし．決めた 5 ms に余裕がある（12-08 の 1〜50 MS/s と同じ傾向）．
- onset が 1 MS/s でも 10 MS/s でも約 41 sample なので，loopback の遅れは sample 数で決まる（DUC・DDC の filter の遅れ．INFERRED）．Mock の宣言（x3xx の path delay の和，Mock の実行で 45 sample）とは 3〜5 sample 違う．parity の判定は別の test の役目で，ここでは記録だけ．
- `UU`（UHD の underflow 表示）は repeat を Stop するたびに出る．lease の STOP の確認が UNDERFLOW で来る（RC1）ためで，Manifest の `radio.TX_UNDERFLOW` は 0（INFERRED：表示と確認の対応は時刻で見ていない）．

## 段 2 の最初の段：hardware test を slot B と 2 port に（同日 17:38〜18:07）

`work/8c3`（push しない）の `19b6682b` と `7246748b`：`hw_8c2b_*` が `EZSDR_REPLAY_SELECTOR`（`parse_selector` の形）の layout で走る．Neon の review（M1：rehearsal を OBX＋UBX の Fake にして binding した slot を確かめる，m1：名前のないときは前の test が残した override を消す，m2：list でない `rx`/`tx` を拒否）を `7246748b` で直し，Neon の再確認で全て CLOSED（nit 1 つを `66151c69` で直した）．同じ配線，同じ日の att 確認．

| layout | test | 結果 |
|---|---|---|
| `{"rx":["0:B:ubx:0"],"tx":["0:B:ubx:0"]}`（slot B の UBX 単独） | `arm_stop_free`，`upload_only`，`repeat_stop_repeat`，`issue_lead`，`stop_bound_sweep` | 全て PASS（`VERDICT hw_8c2b_repeat_stop_repeat PASS`）．2 port の場面は skip（3，3，50） |
| `{"rx":["0:A:obx:0","0:B:ubx:0"],"tx":[…同じ]}`（OBX＋UBX の 2 port） | `arm_stop_free`，`two_port_aligned`，`upload_only`，`issue_lead`，`stop_bound_sweep` | 全て PASS，skip 0．Stop の上限は 1・5・10・50・200 MS/s × 1 port と 2 port × 10 回 |

- **VERIFIED**：決めた W・issue lead 5 ms・C・U は，UBX（slot B）単独でも OBX＋UBX の 2 port でも，Module を通した実機で守られる（12-08 の決定の「2 port・UBX は未測定」を埋める）．
- 記録しておくこと：slot B の最初の 4 本は `19b6682b` で build した binary．その後に同じ tree の source を `7246748b` に変えたので，slot B の `stop_bound_sweep`（17:40〜17:50）はどちらの版か確かでない（INFERRED：開始の時刻から `19b6682b` か編集途中．env を渡したときの動きは両版で同じ），2 port の 5 本は `7246748b`．slot B の 4 本の間，手元の build で host の load1 が 1.87 まで上がった（`results/` の uptime．以後は 0.3 以下）．

## 通信断の模擬（送信なし，同日 19:05〜19:11，owner は不在）

実機のケーブル抜きの代わりになるかを見るため，server を docker の macvlan（`enp1s0f1np1` の上，`192.168.40.50`，MTU 9000）の network namespace で動かし，受信だけの Run（slot A，1 MS/s，RX2）の 8 s 後に sidecar がその namespace の通信を断った．sudo は使わない（docker group のみ）．道具は `~/.cache/ezsdr-fixes/8c3/cut/`（`server-cut.sh`，`rx_cut.py`．`tc` は host の iproute2 を library ごと mount：image の BusyBox の `tc` には netem がない）．log は `~/.cache/ezsdr-bench/2026-12-14-cut/`．network は終わりに削除した．

| 断ち方 | 回数 | `DEVICE_LOST` の理由 | 断ってから `DEVICE_LOST`（Manifest の tick から換算） | Run の終わり | 終了処理 |
|---|---|---|---|---|---|
| `drop`：egress に netem loss 100%，ingress に全 drop の filter（黙って捨てる） | 4（成功 4．別に開き直し 1 回が arm で失敗） | 4/4 `UR-29: the receive stream yielded nothing for 1 s` | +1.43〜1.45 s（3 つの `tc` は +0.18〜0.52 s で入る） | +4.10〜4.11 s | `x300 fw communication failure #1〜#3`，`fw poke32 - reply timed out`（12-08 の実機の抜線と同じ表示），abort なし，Manifest あり |
| `down`：`ip link set eth0 down` | 2 | 1 回は `uhd_usrp_get_time_now: … send error on socket: Network is unreachable`，1 回は UR-29 の受信停止 | +1.09〜1.10 s | +1.10 s | 2/2 `terminate called after throwing an instance of 'uhd::io_error'`（abort） |

- **読み（INFERRED）**：`drop` は実機の抜線に近い（送信が黙って消え，受信が止まって UR-29 で `DEVICE_LOST`，終了処理の表示も 12-08 と同じ）．`down` は送信がすぐ失敗する別の経路で，UHD が abort する．模擬は `drop` を使う．
- `drop` の 2 回目の後にすぐ開き直した Run が arm で失敗した（`UR-13: uhd_usrp_get_rx_stream: … socket closed`，その前に `RFNOC::GRAPH One or more blocks timed out during flush`）．次の開き直しは成功．通信を断たれた process は受信の stream を閉じられないので，X300 が古い宛先へ送り続けていた状態での open と読む（INFERRED．実機の抜線でも起こるかは未確認）．
- 残り：送信（Replay の再生）中の断ち（owner の att 確認の後），実機の抜線 1〜2 回との比較（同じ理由・同じ時間か），RF の停止（外部の受信機）．

## 測っていないもの（段 2）

Module での kill とケーブル抜き（`DEVICE_LOST` までの時間．#2 に盤がないので RF の外部監視がない），零の再生の間の RF（LO の漏れ），送信の値の設定時間（OBX・UBX，owner 2026-12-10），RECLAIM_WAIT と poll の負荷，KL-49（複数装置の喪失）．
