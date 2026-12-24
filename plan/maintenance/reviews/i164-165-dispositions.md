# #164・#165 の採否（2026-12-24）

Opus と Neon はどちらも FAIL，major は同じ 1 件（`Termination` の表示に残った Debug）．

| 指摘 | 採否 |
|---|---|
| Opus 1，Neon 1：`StopCause` が Debug のまま | 採る．全 5 種を言葉にした |
| Opus 2：誤った `ezsdr.rf_path.path` が `Some(…)` と出る | 採る |
| Opus 3，Neon 5：KC-10 の port | 採る |
| Opus 4：Python の `Rejected` に key と頼んだ値がない | 採る．Run の理由と同じ形にした |
| Opus 5，Neon 6：試験の名を仕様に | 採る |
| Neon 2：key がなく頼んだ値だけの violation で値が落ちる | 採る |
| Neon 3：`prepare` の途中（root の後）で失敗した MockRadio の `stop` が動く | 採る．`prepared` を見る |
| Neon 4：空の集合が `one of ` で終わる | 採らない．空の集合は何も満たさず，理由の文は読める |
