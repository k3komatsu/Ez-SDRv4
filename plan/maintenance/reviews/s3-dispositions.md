# S3 の review の処分（orchestrator，2027-01-01）

brief は [s3-brief.md](s3-brief.md)．実装 Sonnet，review は Opus（PASS，Minor 6），Neon（FAIL，Major 2，Minor 3 → 再確認 PASS），Astra（FAIL，Major 4，Minor 1）．

## brief で決めた，設計 §9・§10 が書いていなかったこと
- `pa_table` の最後の行より上は，利得でなく**出力の振幅**を保つ（飽和）．行は 2 つ以上．
- `fir` の tap は 1024 個まで（予約の時間）．合う `rate_hz` がなければ素通しで `impairment_outside`．
- 送信の `fir` は burst 全体を一度に畳み込む（設計の chunk と halo は要らない）．列は `fir` で分け，間の段は前と同じに chunk で流す．

## 指摘ごと
| 指摘 | 処分 |
|---|---|
| Opus 4：`pa_table` の行の位相が ±180° をまたぐと符号が反転する | 採る．短い弧で補間（`gain_table` と同じ）．S3-43 |
| Neon 1＝Opus 5：巨大な有限の sample が飽和でなく 0 | 採る．`Iq::unit` から出す．S3-25 |
| Neon 2：補間の差の溢れ | 採る．S3-44 |
| Astra 2：行の巨大な度で端が NaN | 採る．読むときに畳む．S3-45 |
| Neon 3，Neon 再確認，Astra 5 の一部：`rate_hz` の上限と schema の食い違い | 採る．読む側も schema も `0.5 ..= 1e12` |
| Neon 4：`dc_notch` の rate の変更を見る test がない | 採る |
| Opus 2，3，6：KL-74 の過渡（時定数 5.2 ms，1 % まで約 24 ms），burst の両端，長い `fir` の時間 | 前の二つは採る．時間は書かない（200 万 sample × 1024 tap で 2.6 秒，release．実測） |
| Opus 1＝Astra 1：`repeat` の warm-up の周期だけが f32 で溢れるとき，前は拒んだが今は拒まない | 保つ．放射しない値であり，MR-44 に書いた．非有限の段の検査は全周期で前と同じ |
| Astra 3：`iq_imbalance` の位相を [−180°，180°) に畳むと MATLAB の式と 360° で符号が違う | 保つ．一周のずれはずれなしと同じ．CH-13 に書いてある |
| Astra 4：`from_built_in` に `center` > 0 の `fir` を渡すと `process` で panic | 保つ．doc に書いてあり，Mock は通らず，`make` は拒む |
| Astra 5 の残り：schema が向きと `center: 1.0` を区別しない | 保つ．読む側が path を名指して拒む |
