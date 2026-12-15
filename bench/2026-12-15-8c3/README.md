# 8c-3 段 2b bench（2026-12-15）

brief：[8c3-brief-2.md](../../plan/phase8c/reviews/8c3-brief-2.md)（Astra medium で確認，CHANGE は全部反映）．server は `main` `398755a3` の release `ezsdr-server --features uhd`，client は `python/`（`main` と同じ），script は `plan/phase8c/tools/bench_8c3.py`（`cut`，`stopwin`，`config`）と `server-cut.sh`．host の負荷は全 run で load1 ≤ 0.05（`results/load.txt`）．

## 構成

X300 #1（`347D545`，FPGA 39.3）：slot A OBX，slot B UBX．#2：slot A CBX（監視），slot B 空．owner の確認（12:17）：30 dB の att を splitter の手前に．

```
#1 OBX A TX/RX ─[30 dB]─ splitter ─┬─► #1 A RX2
                                   └─► #2 CBX A RX2（監視，1.25 GHz，2 MS/s，10 ms 窓）
#1 UBX B TX/RX ─[30 dB]─► #1 B RX2
```

監視する送信（#2，#3，#6）は 1.25 GHz（envelope 1249〜1251 MHz），他は 1 GHz．送信の門：監視は 10 MS/s の 5 s の tone を −34.3 dBFS（静か −81.1）で途切れなく見た．通信断は server を macvlan（`ezsdr-cut-net`，`192.168.40.50`）の namespace で動かし，`drop` = 3 つの `tc`（egress netem loss 100% → ingress → 全 drop filter），断ち = 最初の `tc` の返り．抜線は host の NIC の carrier が落ちた時刻．

## 結果

| # | 項目 | 結果 |
|---|---|---|
| 1 | 受信のみの断ち：抜線 ×2，模擬 ×3（1 MS/s） | 抜線：`DEVICE_LOST`（UR-29 の受信停止）+0.96〜0.97 s，Run の終わり +1.97 s．模擬：+1.26〜1.27 s，+3.92〜3.94 s．終了処理の表示（`x300 fw communication failure #1〜#3`）は同じ，abort なし．どちらも受信が止まってから約 1 s で喪失．模擬は Run の終わりが約 2 s 長い |
| 2 | 再生中の抜線 ×2（10 MS/s，1.25 GHz） | RF の停止：抜線の **1.50 s，1.78 s** 後．`DEVICE_LOST` +0.96 s．**`end` 行なし**（下の「見つけたこと 1」） |
| 3 | 再生中の模擬の断ち（1，10，200 MS/s × 5） | 13 回有効（2 回は開き直しの失敗：「見つけたこと 2」）．RF の停止 **1.79〜1.88 s**，`DEVICE_LOST` +1.26〜1.27 s，rate によらない．`end` 行は 13 回中 1 回だけ（200 MS/s：`cause: lost`，`end_kind: expected`，burst の記録あり） |
| 4 | 零の再生の間の RF（slot A，B × 1，10 MS/s × 10） | 40/40．零の再生（ACK の前の 8192 sample）の平均は idle と同じ（差 ≤ 0.6 dB，64 sample の最大で idle + 5 dB 以内），ACK の後も idle．波形は idle + 32〜43 dB．`end_tick` から ACK まで 8.48〜8.93 ms（1 MS/s），1.08〜1.59 ms（10 MS/s）．波形の終わりと零の再生の間（gap）は 10 MS/s で最大 idle + 17 dB（波形の尾が窓に入ったと読む．INFERRED） |
| 5 | 送信の値（周波数 ±0.5 MHz）の設定時間（slot A，B × 1，10 MS/s，各 20 予約） | 予約の受付 → upload の開始の中央値：周波数を変える 1.31〜1.34 ms（範囲 1.13〜1.45），変えない 1.02〜1.18 ms（範囲 0.20〜1.37）．差の中央値 約 0.2〜0.3 ms．OBX と UBX で差なし |
| 6 | kill（SIGKILL，10 MS/s，1.25 GHz） | 有効 3 回：RF の停止 **1.94〜1.97 s**．Manifest なし．2 回は無効（開き直しが遅く監視の外，断つ前の喪失：「見つけたこと 2」）．最後の kill の後の開き直しは成功 |

RF の停止はすべて lease の想定（≤ 約 2.7 s：1 s の命令 2 つ）の内側．

## 見つけたこと

1. **喪失のときの `end` 行がない（再生中の断ち 14/15）．** 送信の owner thread（`uhd-tx-s0`）は，切れた線への UHD の呼び出し（`get_time_now` など，1 回 約 1 s の control timeout が続く）の中にいて，`Provider::stop` の join（1 s，UR-16）に間に合わず切り離される（`rejected`：`did not join within 1 s; left detached`，`uhd-control` も）．そのため Q10（owner 2026-12-10：喪失でも最後の命令の想定の終わりを `end` 行に書く）の行も burst の記録も書かれない．`issue` 行，`DEVICE_LOST`，`rejected` は残る．owner が喪失を間に合って見た 1 回だけ Q10 どおりの行が出た．仕様（UR-16）どおりだが，Q10 の前提（owner が喪失を見る）が実機の断ちでは成り立たない．
2. **断たれた process の後の最初の開き直しが不安定．** 断ちや kill の後（受信の stream を閉じずに終わった process の後），`RFNOC::GRAPH One or more blocks timed out during flush` の警告とともに：arm の失敗（`UR-13: uhd_usrp_get_rx_stream: … socket closed`）2 回，Run の途中の喪失（`uhd_rx_streamer_recv: … socket closed`）2 回，開くのに約 40 s，**server の segfault 1 回**（`libuhd.so.4.10.0` の中，`results/segfault.txt`）．次の開き直しは全部成功．12-14 の模擬でも 1 回．X300 が古い宛先へ受信を送り続けている状態での open と読む（INFERRED）．
3. 抜線の後，Run が終わるまでは模擬の方が約 2 s 長い（終了処理の UHD の待ちの違い．INFERRED）．断ちから喪失・RF の停止までは同じ形なので，断ちの繰り返しは模擬でよい．

## 記録

`results/`：`cut-*.jsonl`（`cut` の行），`rfstop-*.jsonl`（監視から読んだ RF の停止），`stopwin.jsonl`，`config.jsonl`，`probe-boards.txt`，`load.txt`，`owner-confirm.txt`，`segfault.txt`，stderr の抜粋 2 つ．生の log，Manifest，npz は `~/.cache/ezsdr-bench/2026-12-15/`．
