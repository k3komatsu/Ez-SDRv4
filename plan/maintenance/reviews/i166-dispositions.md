# #166 の採否（2026-12-24）

Opus は PASS（minor 3），Neon は FAIL（major 2，minor 2）．Neon の再確認の前に，major 2 件は全体の試験でも落ちて直してあった．

| 指摘 | 採否 |
|---|---|
| Neon major 1：server の `reply_frame` の schema が古い | 採る |
| Neon major 2：Kernel の公開型の数（313）が古い | 採る |
| Neon minor 1：`coercions` だけ既定値がない | 採る．ほかの記録とそろえた |
| Opus 2，Neon minor 2：batch が断られたとき空であることの試験がない | 採る |
| Opus 1：「装置へ送った値」ではない（送る前に終わった分も載る） | 採る．文を直した |
| Opus 3：KC-17 ではなく KC-45 を引く | 採る |
| Opus（範囲外）：`coerce` がほかの key について返した変更を Kernel は見ない | 今回は触らない．前からの動作 |
