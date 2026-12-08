# 2026-12-08: 8c 1 GbE 測定 — upload・W(rate)・issue lead（X300 #1, SFP0 1 GbE）

owner の依頼: Replay を 1 GbE で拒否する代わりに、1 GbE の値を測る。probe2 と同じプローブ `replay_probe2`（`work/8c` 0aba2bc1、sha256 は [conditions.json](conditions.json)。probe2 の replay_probe2 と同一ファイル）を、ボードの 1 GbE ポートにつないで流した。行は `results/*.jsonl`（`extract_8c_1gbe.py` がログから作った。手で打った数値はない）。生ログ: [raw.txt](raw.txt)。前回（10 GbE）: [2026-12-08-8c-probe2](../2026-12-08-8c-probe2/README.md)。

ボード: X300 #1（347D545, FPGA イメージ HG, FPGA 39.3, UHD 4.10.0.0, slot A OBX, slot B UBX-160）。1 GbE は SFP0（192.168.10.36、1000BASE-T SFP）からホストの enp1s0f2np2（192.168.10.1/24、1000BASE-T SFP）へ。SFP1 の 10 GbE は今回のプローブでは使っていない。UHD のログは全 run で `Maximum frame size: 1472 bytes`。#1 の slot A と slot B のループバックに 30 dB のアッテネータ。owner の確認は 17:44:18（owner-confirm.txt）で g03 より前。送信は g03–g05 のみ（1 GHz, tx gain 0, rx gain 20）。g01・g02 は送信なし。image `ezsdr-v4-dev:uhd4.10`。

## run

| log | 内容 | exit |
|---|---|---|
| g01 | upload 1 ポート、64K–1G × 10、`--flush none`、readback 検証（`--zero-samples` なし） | 0 |
| g02 | upload 2 ポート（同一ボード）、64K・4M・64M・512M × 10、`--flush none`、readback 検証 | 0 |
| g03 | stop-latency、lease + `--close-burst zero`、1e6・5e6・10e6・50e6・200e6 × 10 | 0（VERDICT B6 INFO） |
| g04 | issue-lead 1 ポート、4 レート × lead 0.5・1・2・5・10 ms × 10 | 1（VERDICT B7 INCONCLUSIVE） |
| g05 | issue-lead 2 ポート、同上（セルあたり 20 件） | 1（VERDICT B7 INCONCLUSIVE） |

g01 と g02 の全 B2 行（150 行）は ok=1・verify=ok・tx_async_errors=0・record_errors=0。

## upload（g01・g02、`--flush none`）

MB は 1e6 B。B2sum の中央値（MB/s）。

| サイズ | 64K | 256K | 1M | 4M | 64M | 512M | 1G |
|---|---|---|---|---|---|---|---|
| 1 ポート | 30.4 | 64.9 | 101.0 | 102.1 | 106.4 | 106.5 | 106.7 |
| 2 ポート（ポートごとの B2 行） | 30.9 | — | — | 101.6 | 106.2 | 106.4 | — |

2 ポートの B2agg（2 ポートの合計バイト対 wall 時間）の agg_MBps は 4M で約 99、64M で約 106。10 GbE（probe2 item 3 の none）の中央値は 64K 41.9、4M 362.5、64M 407.8、512M 407.9、1G 409.4 MB/s。

当てはめ（`results/derived.jsonl`、total_s = 固定費 + bytes / 速度）:

| 当てはめ | 固定費 | 速度 | 最大残差 | n |
|---|---|---|---|---|
| 1 ポート total_s（全サイズ、g01） | 2.9 ms | 106.5 MB/s | 70.4 ms | 70 |
| 同 4 MiB 以上 | 5.3 ms | 106.6 MB/s | 69.5 ms | 40 |
| 2 ポート合計 B2agg の wall_s（g02） | 4.8 ms | 106.3 MB/s | 126.7 ms | 40 |

B2 の total_s と B2agg の wall_s は ms 単位（3 桁）。B2agg には `group_wall_s`（より細かい値）もあり、その当てはめは 4.8 ms + 106.3 MB/s。

### 宣言候補ごとの最悪 slack（宣言 − 実測）

宣言時間 = C + bytes / U。1 ポートは g01 の B2 の total_s（70 件）、2 ポート合計は g02 の B2agg の `group_wall_s` を `completed_bytes`（2 ポート分の合計）と比べた（40 件）。「超過」は宣言より実測が長かった件数。

| (C, U) | 1 ポート最悪 slack | 超過 | 2 ポート合計 最悪 slack | 超過 |
|---|---|---|---|---|
| 10 ms, 95 MB/s | 6.7 ms | 0 | 2.5 ms | 0 |
| 15 ms, 95 MB/s | 11.7 ms | 0 | 7.5 ms | 0 |
| 10 ms, 100 MB/s | 6.7 ms | 0 | 2.4 ms | 0 |

最悪はどの候補でも 64K（1 ポート）と 2 ポートの 64K × 2 の trial 0。サイズ別の最悪 slack（ms、10 ms, 95 MB/s）は 1 ポート: 64K 6.7、256K 8.8、1M 9.0、4M 12.2、64M 84.4、512M 549.3、1G 1207.5。2 ポート合計: 128K 分 2.5、8M 分 13.5、128M 分 150.1、1G 分 1084.3。10 ms, 100 MB/s では大きいサイズの slack が小さくなる（1 ポート 64M 49.1、512M 266.7、1G 642.4 ms。2 ポート 128M 分 79.5、1G 分 519.2 ms）。全サイズ別の値は `derived.jsonl` の `worst_slack_ms_by_bytes`。slack の分解能は 1 ポートで 1 ms（total_s が 3 桁）。

## W(rate)（g03、stop → zero play → ACK、`B6sum_zero`）

| rate (S/s) | W `bound_us` (us) | 合計の最大 `total_max_us` (us) | 中央値 (us) | 超過 | n |
|---|---|---|---|---|---|
| 1e6 | 84752.0 | 79782.0 | 73841.5 | 0 | 10 |
| 5e6 | 24950.4 | 16868.9 | 16174.5 | 0 | 10 |
| 10e6 | 17475.2 | 9412.9 | 8799.7 | 0 | 10 |
| 50e6 | 11495.0 | 4617.6 | 3016.4 | 0 | 10 |
| 200e6 | 10373.8 | 5218.6 | 3796.5 | 0 | 10 |

`bound_us` はプローブが出す W で、probe2（10 GbE）の item 6 と同じ値。合計の最大 / W は 0.94（1e6）、0.68、0.54、0.40、0.50（200e6）。10 GbE の最大（probe2）は 79298.2、16953.9、9148.0、5213.1、4211.1 us。misses 0、各レート 1 条件 × 10 試行。

## issue lead（g04・g05）

lead 0.5・1・2・5・10 ms の late イベント件数（`ISSUEsum` の late。括弧内は late_rf）。1 ポートは 10 試行、2 ポートは 20 件（2 ポート × 10）のセル。

| ポート数 | rate | 0.5 ms | 1 ms | 2 ms | 5 ms | 10 ms | late 0 の最小 lead |
|---|---|---|---|---|---|---|---|
| 1 | 1e6 | 0 (0) | 0 | 0 | 0 | 0 | 0.5 ms |
| 1 | 5e6 | 37 (1) | 0 | 0 | 0 | 0 | 1.0 ms |
| 1 | 10e6 | 0 (0) | 0 | 0 | 0 | 0 | 0.5 ms |
| 1 | 50e6 | 12（RF 不明） | 0 | 0 | 0 | 0 | 1.0 ms（件数のみ） |
| 2 | 1e6 | 603 (10) | 0 | 0 | 0 | 0 | 1.0 ms |
| 2 | 5e6 | 372 (10) | 0 | 0 | 0 | 0 | 1.0 ms |
| 2 | 10e6 | 220 (11) | 60 (3) | 0 | 0 | 0 | 2.0 ms |
| 2 | 50e6 | 40（RF 不明） | 4（RF 不明） | 0 | 0 | 0 | 2.0 ms（件数のみ） |

「最小 lead」は、その lead とそれより大きい lead がすべて late 0 で、RX モニタが覆うレートでは late_rf・missing_rf・early_rf も 0 のもの。50e6 は RX モニタが覆っていない（下記）ので late 件数だけで判定した。プローブ自身の `ISSUEmin` 行は g04 の 1e6 が 0.5、5e6 が 1.0、10e6 が 0.5、50e6 が -1（なし）、g05 は 1.0、1.0、2.0、-1。remaining_min_us（提出から `at` までの余り）の最小は、1 ポート 0.5 ms で 8.5 us（1e6）・-115.2 us（5e6）・32.0 us（10e6）・-82.0 us（50e6）、1 ms で 561.9・546.2・337.2・450.2 us。2 ポートは 1 ms で 157.4（1e6）・45.8（5e6）・-174.6（10e6）・-133.8 us（50e6）、2 ms で 1077.8・967.0・960.8・930.6 us。

## 読み取れなかった・確かでないこと

- **50 MS/s の RF の立ち上がり（onset）は 1 GbE で読めなかった。** g04 と g05 の 50e6 の全 ISSUE 行（50 件と 100 件）が `class=uncovered`（`onset_minus_at_ns=none`）で、ISSUEsum は ok=0・uncovered_or_unreferenced=n。50e6 の各 trial の直前に UHD の受信オーバーフロー印（`O` の連続）がログに出る（g04 は 50 行、g05 は 33 行）。`O` は 50e6 の RXCFG より後にしか出ていない。1e6・5e6・10e6 の行にはない。50 MS/s の sc16 受信は約 200 MB/s で、1 GbE の上限（約 125 MB/s）を超える。これが原因というのは INFERRED（ログは原因を書いていない）。そのため 50e6 は late イベント件数だけが読め、late_rf・missing_rf・RF 立ち上がりは読めない。
- **g04・g05 の exit 1（VERDICT B7 INCONCLUSIVE）の原因をログは名指ししない。** VERDICT 行の文言は「受信窓が clean でない、時刻の基準がない、イベントキューが満杯、のいずれか」。上の 50 MS/s の uncovered と整合するが、他の原因が混じっていないかは VERDICT からは読めない。late イベントのある lead（5e6 の 0.5 ms など）は class=late の行で、INCONCLUSIVE とは別に数えられている。
- 200 MS/s の issue-lead は掃引していない（probe2 の item 8 も 4 レートまで）。
- g01・g02 は `--zero-samples` なし（zero 領域 0）で、share は全メモリ（1 ポートで 268435456 サンプル）。g03–g05 は 8192 サンプル。
- `PKT` 行は g01・g02 が `max_packet_size=1472`（max_items_per_packet 364）、g03–g05 が 8144（2032）。UHD のログは全 run で `Maximum frame size: 1472 bytes`。違いの理由は調べていない。
- reference と host の負荷は B2 行の load1 以外はログにない。g01 と g02 の一部の B2 行の load1 は 1 台のホストで 1 前後（1.05、1.87）。
- 1 GbE の replay play（`--then-timed`、seam、stop-before-at）は測っていない。
