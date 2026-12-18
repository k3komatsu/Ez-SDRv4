# 2026-12-18：B10 の測り直し（受信側の Replay の step 0 の前）

目的：12-08 に B10 の marker の位置が 12-07 から動いた（slot A 200 331〜200 332 → 2 port で 200 342，slot B 200 306）件を，同じ session で両 slot を `--via replay` と `--via host` で比べて確かめる（[01-replay.md](../../plan/phase8c/01-replay.md) §11，§7.2）．probe は `work/8c` `5aef2024`（`rx-record --host-port` を足した：host の受信を slot B でも），条件は [conditions.json](conditions.json)，行は [results/b10.tsv](results/b10.tsv)（`extract_b10.py` が log から作る），生の log は [raw.txt](raw.txt)．

## 構成

X300 #1：slot A OBX TX/RX → 30 dB → splitter → #1 A RX2（もう一方は電源を切った #2），slot B UBX TX/RX → 30 dB → RX2．owner の確認 15:25（最初の送信の前）．1 GHz，200 MS/s，4 194 304 sample，送信 gain 0 dB，受信 gain 20 dB，marker は T + 1000 µs（200 000 sample）の 1024 sample の tone（振幅 0.5）．5 通りを 2 巡，各 3 回．各 run で装置を開き直す．

## 結果

| slot | `--via replay` | `--via host` | 回数（各） |
|---|---|---|---|
| A（OBX） | 200 367〜200 370 | 200 367〜200 369 | 12（1 port 6，2 port 6） |
| B（UBX） | 200 327〜200 329 | 200 327〜200 329 | 6 |

- 全 run で記録の誤り 0，取り出しは全 sample，host の受信は最初の sample が頼んだ tick ちょうど（`first_minus_T_ticks=0`），overflow 0．Replay の verdict は 4 run とも PASS．
- 同じ trial の 2 port の Replay（`c1/c2-replay-p2`）で A − B は 40〜42 sample．

これまでの値（marker onset，同じ marker delay 200 000）：

| 日 | slot A | slot B | A − B |
|---|---|---|---|
| 12-07（slot A だけ，replay と host） | 200 331〜200 332 | — | — |
| 12-08（2 port，replay） | 200 342 | 200 306 | 36 |
| 12-18（replay と host） | 200 367〜200 370 | 200 327〜200 329 | 40〜42 |

## 読み

- VERIFIED（X300 #1，UHD 4.10，200 MS/s，この配線）：**Replay の record は host の capture と同じ sample から始まる**．同じ session，同じ slot で両経路の onset の範囲は重なり（slot A：replay 200 367〜200 370，host 200 367〜200 369；slot B：両方 200 327〜200 329），違いは回ごとのばらつき（幅 3 sample 以内）に収まる．record の始まりは radio の時刻つきの命令で決まるという §11 の読みと合う．
- INFERRED：slot の差（A − B ≈ 36〜42 sample，180〜210 ns）は OBX と UBX の経路の違い（daughterboard の遅れ）で，Replay とは関係しない．
- 説明できていない：日による両 slot 共通のずれ（12-07 → 12-08 → 12-18 で slot A は 200 331 → 200 342 → 200 368）．どちらの経路でも同じだけ動くので受信側の Replay の設計には関わらない．送信 → 受信の loopback の遅れが開くたび・配線のたびに動くかは調べていない（同じ日の開き直し 10 回の中では ±2 sample）．
- 測っていない：200 MS/s 以外の rate，1 port で slot B だけ（`--ports 2` で開いて片方だけ受けた），#2．

## これが送る決定

- 受信側の Replay の step 0：Replay の受信は host の受信と同じ時刻の約束（頼んだ tick の sample から）を持てる前提で設計してよい．slot と日による loopback の遅れは Replay の問題ではない．
