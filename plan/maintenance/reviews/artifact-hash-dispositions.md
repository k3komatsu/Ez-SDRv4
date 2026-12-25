# `ArtifactRef.hash` を省略可にした段の採否（2026-12-25）

owner 12-25：録ったデータの hash の欄を凍結前に省略可にする．今はどの生成元も計算して書く．「計算しない」選択肢は必要になったときに足す（12-08 の「証拠生成は利用者の選択」の枠）．

Opus は FAIL（major 1，minor 2），Neon は PASS（minor 4）．本体の code の欠陥はなし．

| 指摘 | 採否 |
|---|---|
| Opus major：変異 E03 が compile できない | 採る（`Some(bytes) if false`） |
| Opus 2・Neon 3：hash のある入力と同じ id の hash のない入力があると，正しい方が「別の入力も同じ名前」と責められる | 採る．hash のない入力は名前の比較から外す．試験を足した（E23・E29 の行も合わせた） |
| Opus 3・Neon 2：RS-45・OV-17・KC-9 の Ceiling が「必ず hash する」と読める | 採る |
| Neon 1：試験の比較が hash なし同士でも通る | `generated_waveforms.rs` は採る．`sink_capture.rs` の比較は，同じ file の別の試験が値そのものを確かめているので触らない |
| Neon 4：Python の `_identity` は hash のない capture どうしを見分けられない | 今は起きない（すべて計算する）．その場所に注意を書いた |
| Opus：`python/examples/sweep.py` は hash がないと `KeyError` | 触らない．例は既定の recorder を使い，hash は必ずある |
