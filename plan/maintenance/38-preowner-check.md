# 38 — owner に聞く前の確認（Fable，2026-12-24）

対象は [38-timed-retune.md](38-timed-retune.md) の v1．読むだけの確認．要点と採否．

| 指摘 | 採否 |
|---|---|
| 問い 1：radio の予約だけが断っている，送信の hop は必ず枠と照らす，は正しい | 確認 |
| 問い 1：「案 B は Kernel を変えずに足せる」は一部誤り．構成と検査は resource と key だけで値を持ち，二つの stream の hop が同じ所を上書きする．`coerce` も対象の stream を受け取らない | 採る（`resolve_target` と admission の手順 12 を orchestrator が読んで確認）．§1，§8 K-0 |
| 問い 2：`SetParameter` の `at` は今足すべき．radio の key はすべて番号つきなので専用の命令では代えられない | 採る．推奨を逆にした．「v4.0 でも component の値に使える」は，配布の server に component がない（KL-24）ことを添えて owner に示す |
| 問い 3，4 は orchestrator が決められる | 採る |
| UC-6 に「断って event を出す」を足す | 採る（K-4） |
| 登録した検査に引数を渡すことを，後で minor にできると OV-12a に書く | 採らない．検査が増えると受け入れていた命令を断りうる．送信の予定表は予定した burst の列で代えられる |
| K-3 は黙った丸めを固定するので owner に見せる | 採る．凍結前の見直しへ |
| DDC だけの hop では，すき間の sample は無駄ではない．「信号処理で動かせ」は link が足りないと成り立たない | 採る．§7，KL の案 |
| 「誰も示せない」は誤り．X3xx で DDC だけの hop を示せる | 採る |
| LO を動かす hop の使える時間は A も B も同じ（0.3 ms なら毎秒 100 回で 97 %，1,000 回で 70 %，10,000 回で 0 %）．A の損は記録と命令の数 | 記録 |
| 毎秒 10,000 回は，A でも B でも host からの命令では届かない見込み（command FIFO は radio 512 語，DDC 64 語．INFERRED）．続く速い hop には受信の予定表（案 D）が要る | 記録 |

確かめていないこと：整定時間，UHD の命令の速さ，HBX・ZBX・FBX・N310 の行番号，component からの時刻つき更新の通し．
