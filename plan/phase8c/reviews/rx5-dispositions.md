# RX-5 の処分の記録

2026-12-23 23:0x owner: the wiring stays as it is tomorrow too (#1 slot A OBX TX/RX -> 30 dB -> RX2, slot B open): counts as the confirmation for 2026-12-24

## Review（Opus PASS，Neon FAIL．2026-12-23）

- 並べた segment の timeout が短い（Opus 1，Neon 3）：採用．segment ごとに 0.1 s を足す（`3·w_r`＋lead は最大 81 ms．client に profile の定数を持たせない）．100 kS/s の 16 本で試験．
- `capacity: 0` が受かる（Opus 2，Neon 1）：採用．0 は伸ばさず SB-17 に任せる．`policy: block` の失敗した Manifest の capacity が伸びて残る：採らない（plan が断り，Run は始まらない）．
- 別の clock の `at`（Opus 3）：採用（docstring，EA-17h，KL-64，試験，行）．
- 二つの radio（Opus 4）：試験に足した．
- `numpy.timedelta64`（Neon 2）：採用．
- 二本の stream の試験が予約の計算なしでも通る（Neon 4）：採用．本数と rate を変え，遅れて届いたことを assert する．
- 例の時間の表示と長い相関（Neon 5）：表示を消し，要る所だけ相関する．
- 1 GbE の固定費 15 ms（Neon 6）：文を直した．
- orchestrator：`CaptureTimeout` の文に分数が出る → float．重い試験の録音を 1 回に．例に gain．

## 最終 review（Astra FAIL：Major 2）と Neon の再確認（PASS）

- Astra 1（配列で書いた binding・feed で server が panic）：採用．伸ばせないときは `EA-10e:` で断る．
- Astra 2（`sdr.now` の戻り値の書き換えや古い時刻で timeout が短くなる）：採用．予約があるときは今の時刻を聞き直す．
- Astra 3（配列の `at` で，受理の後に例外）：採用．記帳は server が返した Action の `at` で行う．
- Astra 4（二本目の rate が試験で区別されない）：採用．
- Astra 5（start の説明の矛盾）：採用（docstring，spec 16）．
- Astra 6（例は marker がなくても位置を出す）：検出の判定は足さない（他の例と同じ形）．周期 1 024 の曖昧さは docstring に書いた．
- Astra 7（5 000 桁の整数で例外の型が違う）：採らない（送る前に止まる．`capture_memory` と同じ書き方）．
- 整理の二件（`channel_counts` の削除，端末の値の読みの共有）：採用．

## owner の返事

- 2026-12-23 23 時台：配線は明日も変えない（12-24 の減衰器の確認として扱う）．

## Neon の二度目の再確認（PASS）と全 mutation

- 全 mutation（review の直しの前の版）は 6 807/6 810．`G09` のほかに `N106-35` と `N122-26` が生き残った：RX-5 で UHD の binding の検査の入口が二つ（`check_binding`，`description`）になり，片方の誤りをもう片方が隠した．製品の動きは正しい．入口を `check_binding` 一つに戻した（関係する 53 行は全部合格．この変更は再確認の後なので review は受けていない）．
- KL-64 と KL-60 の変更：owner が承認（2026-12-23）．
