# 2026-12-08: 8c probe 第 2 弾（item 1–10, 07b）— Replay の upload・zero close・forced starvation・issue lead・stop-before-at・seam

プローブ `replay_probe`（`work/8c` f1e7ce92）と `replay_probe2`（0aba2bc1: item 7 の 2 つの不具合の修正）。バイナリの sha256 と run ごとの使用バイナリは [conditions.json](conditions.json)（run ごとのバイナリはログに書かれておらず、時刻から推定したもの。INFERRED）。行は `results/*.jsonl`（`extract_8c_probe2.py` がログから作った。手で打った数値はない）。生ログ: [raw.txt](raw.txt)。手順: `plan/phase8c/tools/replay_probe/README.md` の "Bench order for 2026-12-09"（実際は 12-08 に実施）と `plan/phase8c/01-replay-decisions.md` の 2026-12-08 の項。前回: [2026-12-08-8c-b](../2026-12-08-8c-b/README.md)。

ボード: X300 #1（347D545, 192.168.40.36, slot A OBX, slot B UBX-160）、X300 #2（347D541, 192.168.47.37, RF ボードなし。item 4 の 2 ボード upload と B9 の 2 ボード ffi のみ）。10 GbE、UHD 4.10（image `ezsdr-v4-dev:uhd4.10`）。#1 の slot A と slot B のループバックに 30 dB のアッテネータ。owner の確認は 16:49:40（owner-confirm.txt）で item 6 より前。送信は item 6 以降のみ（1 GHz, tx gain 0）。item 1–5 は送信なし。受信モニタ（#2）は使っていない。

## item ごとの結果

| item | 内容 | 結果（`results/` から） |
|---|---|---|
| 1 | `info` #1・#2（B1） | 2 回とも `B1 PASS`（Replay#0, 2 ポート, 1 GiB, 8 B ワード, FFT なし）。REGIONS: zero 領域 8192 サンプル（zero_base 1073709056）、share 536854528 B |
| 2 | upload 2 ポート, share と 64M × 3, readback 検証 | share: 中央値 343.8 MB/s（336.1–344.1）、64M: 162.4（161.4–162.6）。ZERO_READBACK 4 行すべて nonzero_values=0（init 直後と、隣接領域への最大 record の後）、record_errors 0（flush each） |
| 3 | upload の速度、サイズ 64K–1G、`--flush each / open / none`、1 ポートと 2 ポート | 下表。全 B2 行 ok=1・verify=ok・tx_async_errors=0、B2rec の record_errors 合計 0 |
| 4 | 2 ボード upload（#1 + #2 `--all-mb`） | flush none: 512M の中央値 408.6 MB/s（ボードごと）、集計（B2agg）の当てはめ 814.4 MB/s。flush each: 512M 343.8。B2rec record_errors 0、全 B2 行 verify=ok |
| 5 | B10 rx-record（replay 1・2 ポート、host）200 MS/s 4194304 サンプル、B8 interference 30 s、B9 ffi 4 順序 × 1・2 ボード | B10 PASS（replay 1・2 ポート。送信なしなのでマーカーは n/a）、B8 PASS（rx_samples 6000017408, overflows 0, gaps 0, late 0, stop_confirmed 1）、B9 PASS 8/8 |
| 6 | stop-latency, lease + `--close-burst zero`, 5 レート × 10 | 下表（W(rate)）。全レートで exceed_bound=0、no_ack=0 |
| 7（初回）| `--then-timed 0.5`, 長さ 4096, lease | 10 MS/s と 1 MS/s の `--lease-s 1` と `--then-reupload`（各 10 試行）は B3 PASS、AFTER_END 10/10 が baseline 内（stop 由来）。forced starvation は 10 MS/s・1 MS/s とも 1 試行で NOFREE（exit 4）、200 MS/s の 3 コマンドは onset の受信が溢れて 6 秒前後で exit 1。いずれも probe の不具合 |
| 7b | replay_probe2 での再実行 | forced starvation 10 試行ずつ（10 MS/s, 1 MS/s, 200 MS/s）: lease_starvations 10、ended_by=starvation 10、stops_confirmed 10、zero_closes_ok 10、AFTER_END 各 10/10 が class=ok・baseline 内。200 MS/s の `--lease-s 1` と `--then-reupload` も 10/10（AFTER_END delta 1890–1910 ns、baseline 1890–1905）。LEASE_STARVATION の late_ms は 0.383–4.936 ms |
| 8 | issue-lead スイープ、4 レート × 4 lead × 10、1 ポートと 2 ポート | 下表（issue lead）。1 ポートは lead 0.5 ms まで late 0。2 ポートは 0.5 ms で late、1–2 ms 以上で late 0 |
| 9 | stop-before-at, lease, 1e6 / 10e6 / 200e6 × 10 | 30/30 で confirm=underflow、eob_ack=1、late 0、seq_error 0、radiated_after_at=1、rx_failed 0。`rf_last_minus_at_us` 最大: 70797（1 MS/s）、8562.5（10 MS/s）、1834.52（200 MS/s）。`zero_ack_minus_at_us` 最大: 78940.63、9377.2、1874.405（W: 84752 / 17475.2 / 10373.8 us の内側） |
| 10 | seam（`--check-rf`）: 30e6 サンプル @10 MS/s の `--part-s 1` あり・なし、full @200 MS/s の `--part-s 1`・0.5・なし | 5 run とも B3 FAIL（SEAMsum の over_threshold による。TX イベント・starvation・feeder 失敗は 0）。後述 |

### item 3: upload の中央値（MB/s、B2sum）

| flush | 1 ポート 64K / 4M / 64M / 512M / 1G | 2 ポート（同一ボード）64K / 4M / 64M / 512M |
|---|---|---|
| each | 0.3 / 16.0 / 162.7 / 346.6 / 378.5 | 0.3 / 16.0 / 161.5 / 341.4 |
| open | 41.7 / 364.8 / 406.5 / 408.9 / 409.3 | 未実施 |
| none | 41.9 / 362.5 / 407.8 / 407.9 / 409.4 | 41.7 / 365.9 / 413.2 / 414.8 |

`--flush each` は 1 回の upload に flush_s=0.250 s を足す（64K の total_s 0.253）。open と none は小サイズでほぼ同じ。

### item 10: seam の行

| run | 条件 | SEAMsum | `max_dev_rad_pm64`（各境界の前後 ±64 サンプル）の最大 |
|---|---|---|---|
| 0 | 10 MS/s, part-s 1, 3 部分 | over_threshold 11/12（control 3.1335, part 3.1405, period 3.1243 rad） | control 0.0112, part 0.0121, period 0.0101 |
| 1 | 10 MS/s, 1 部分 | 3/4（control 3.1137, period 3.1264） | control 0.0113, period 0.0113 |
| 2 | 200 MS/s, part-s 1 | 14/15（control 1.8502, part 1.8502, period 1.8635） | control 0.029, part 0.0258, period 0.0257 |
| 3 | 200 MS/s, part-s 0.5 | 21/22（control 1.8489, part 1.8542, period 1.8595） | control 0.0258, part 0.0304, period 0.0238 |
| 4 | 200 MS/s, 1 部分 | 7/8（control 1.8569, period 1.8596） | control 0.0217, period 0.025 |

全 5 run で gaps・overflows は 0、covered は ran と同数、underflow・late・seq_error は 0。窓全体の最大が閾値（0.5 rad）を超えた窓は、すべて `argmax_off_samples=-497`、`min_rel_power_db` は -160.2（10 MS/s）または -160.0（200 MS/s）。run 2 の LEASE_SUMMARY: min_slack_ms 339.351、run 3: 337.447（run 2 と 3 の part は 200 MS/s の full 長さ 268427264 サンプルを part-s 1 で割った最後の部分が 68427264 サンプル、0.342 s）。

## 解釈（いずれも orchestrator の読み）

- **item 7 の最初の実行が 2 つの probe の不具合に当たった。** (1) forced starvation の終了を確認する処理が足りず、NOFREE（exit 4）になった。(2) onset の受信が `--rx-rate` ではなく 200 MS/s の既定で行われ、200 MS/s のコマンドで受信が溢れた（exit 1）。どちらもプローブ側の誤りで、replay_probe2（0aba2bc1）で直して item07b で再実行した。再実行では starvation の終了が自分の UNDERFLOW で確認され、200 MS/s も 10/10 通った。item07.log の該当 run は無効として扱う（conditions.json の `invalid_logs`）。
- **item 10 の SEAMsum FAIL は窓全体の最大が原因で、継ぎ目の不連続ではないと読む。** 窓全体の最大（約 3.1 rad は 10 MS/s、約 1.85 rad は 200 MS/s）は、control（継ぎ目なしの窓）を含むすべての窓で同じ位置、受信の最初のサンプル付近（`argmax_off_samples=-497`、`min_rel_power_db` -160）で出ている。一方、各 part・period・control の境界の前後 ±64 サンプルでの偏差は、全 5 run で 0.031 rad 以下（最大 0.0304）。境界の位相は連続しており、seam は継ぎ目なしと読む。判定の指標を ±64 サンプル内の偏差に直す案は orchestrator の提案で、`SEAMsum` の over_threshold は今の定義のままでは常に FAIL になる。
- **200 MS/s、`--part-s 1` では最後の部分が 0.34 s になり、min_slack が約 0.34 s に落ちた**（339.351 ms と 337.447 ms）。full 長さ 268427264 サンプルは 200 MS/s で 1.342 s なので、1 s 区切りでは 1 s + 0.342 s に割れる。割り方は等分とすることが決まっている（orchestrator の読み: 等分なら最後の部分だけが短くなる問題は起きない）。

## 決定に使う値（owner が採る）

結果の行だけから出した値。測定条件: X300 #1（OBX slot A、30 dB ループバック）、UHD 4.10、10 GbE、試行数は表のとおり。

### W(rate)（item 6: stop → zero play → ACK の最大合計と W = `bound_us`）

| rate (S/s) | W `bound_us` (us) | 合計の最大 `total_max_us` (us) | 中央値 (us) | 超過 | n |
|---|---|---|---|---|---|
| 1e6 | 84752.0 | 79298.2 | 78567.4 | 0 | 10 |
| 5e6 | 24950.4 | 16953.9 | 16197.8 | 0 | 10 |
| 10e6 | 17475.2 | 9148.0 | 8679.8 | 0 | 10 |
| 50e6 | 11495.0 | 5213.1 | 3113.8 | 0 | 10 |
| 200e6 | 10373.8 | 4211.1 | 1926.9 | 0 | 10 |

`bound_us` はプローブが出す W（`results/item06.jsonl` の `B6sum_zero`）。合計の最大は W の 0.41（200 MS/s）〜0.94（1 MS/s）倍。10 試行で、各レート 1 条件。

### issue lead（item 8: late が 0 になる最小の lead、それより大きい lead でも late 0）

| ポート数 | 1e6 | 5e6 | 10e6 | 50e6 |
|---|---|---|---|---|
| 1 | 0.5 ms（掃引の最小） | 0.5 ms | 0.5 ms | 0.5 ms |
| 2 | 2.0 ms | 1.0 ms | 1.0 ms | 1.0 ms |

試した lead: 0.5, 1, 2, 5 ms、各 10 試行（2 ポートは 20 ＝ 2 ポート × 10 の late 合計）。2 ポートの late 件数: 1e6 は 0.5 ms で 711、1.0 ms で 65。5e6 は 0.5 ms で 383、10e6 は 200、50e6 は 44（いずれも 1.0 ms 以上は 0）。1 ポートは掃引の最小 0.5 ms でも late 0 で、これより小さい lead は試していない。2 ポートの 1e6 の 1.0 ms は late 65 だが、2.0 ms 以上は 0。

### upload の速度と 1 回あたりの固定費（`--flush none`）

方法: `--flush none` の各コマンドの B2 行（ok=1）から `total_s = 固定費 + bytes / 速度` を最小二乗で当てはめた（全サイズ、および 4 MiB 以上のみ）。2 ポート・2 ボードのコマンドは B2agg 行（`wall_s` 対 `completed_bytes`）の当てはめも出した。MB は 1e6 B。値は `results/derived.jsonl`。

| コマンド | 当てはめ | 固定費 | 速度 | 最大残差 | n |
|---|---|---|---|---|---|
| 1 ポート、64K–1G（item 3） | total_s（全サイズ） | 1.8 ms | 409.0 MB/s | 22.5 ms | 70 |
| 同上 | total_s（4 MiB 以上） | 2.1 ms | 409.0 MB/s | 22.4 ms | 40 |
| 2 ポート、同一ボード（item 3） | total_s（全サイズ） | 1.4 ms | 415.2 MB/s | 20.7 ms | 80 |
| 同上 | B2agg の wall_s | 3.4 ms | 415.2 MB/s | 22.5 ms | 40 |
| 2 ボード `--all-mb`（item 4） | total_s（ボードごと） | 1.0 ms | 409.2 MB/s | 23.9 ms | 80 |
| 同上 | B2agg の wall_s | 1.7 ms | 814.4 MB/s | 19.2 ms | 40 |

`--flush each` の B2 行は 1 回に 0.250 s の flush を含む（上の item 3 の表）。固定費の当てはめは 1 ms 台で、64K の中央値が 41.7–41.9 MB/s（total_s 約 1.6 ms）と合う。最大残差は 20 ms 台（原因は調べていない）。

## 読み取れなかった・確かでないこと

- run ごとのバイナリ（replay_probe か replay_probe2）はログに書かれていない。時刻（replay_probe2 のビルド 16:58:12、rp.sh の BIN 切替 16:59:38）からの推定で、item 8 の 2 ポートの run（16:58:21）は replay_probe とした。item 8 と item 9・10 は修正の対象外の経路なので、推定が外れても値は変わらないと思われる（orchestrator の読み、未確認）。
- 受信モニタがないので、RF の有無は B7 の `rx_after_at_dbfs`（自 #1 の RX2 ループバック）のみ。
- reference（OctoClock）と host の負荷は、B2 行の load1 以外はログにない。
