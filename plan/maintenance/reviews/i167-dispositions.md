# #167 の採否（2026-12-25）

owner 12-25：動作は変えず説明を直す．予約した区間を 1 つ取り消す `stop(タグ)` は凍結の後（#168）．code は不変（docstring を除いた構文木が `main` と同じ）．

Neon は FAIL（major 3，minor 1）．すべて文の指摘で，すべて採った．

| 指摘 | 採否 |
|---|---|
| major：KL-66 の理由は受信 Replay の Spec だけに当たる（host の radio は Spec で始め直せない，KL-35） | 採る |
| major：KL-35 の「`Stop` まで断られる」は，予約した start の時刻より前の `Stop` では外れる | 採る |
| major：EA-16 と `start()` の docstring の「呼んだ順に効く」は，時刻を付けた start で外れる | 採る．「時刻の順，同じ時刻なら呼んだ順」 |
| minor：「前に予約した」ではなく「後の時刻に予約した」．避け方は，防ぐのではなく切るもの | 採る |
| 範囲外：`staging.rs` の断りの文「send Stop first」 | 触らない．start の断りの文は既に「at or after that start's origin」と言う |
