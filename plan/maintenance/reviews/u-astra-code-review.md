# Step U — Independent step-end code review

**Model: GPT-6（Codex）**  
対象は `work/u`、`9849c88b` からの全差分。read-only で確認し、編集・build・test・Git 書き込みは行っていない。

## 1. 先に立てた失敗シナリオ

| # | 操作の列 | 照合結果 |
|---|---|---|
| 1 | `gain_table` と同じ ID を登録 → assemble / list | 両方で拒否。EA-7 に合う |
| 2 | 異なる table の server を順に使う → Session → child Run | server ごとに独立。child も同じ `Server::assemble` を通る |
| 3 | validate と prepare の間に hash が変わる | 現在の所有関係では変わらない。登録時の値を clone している |
| 4 | `static` に状態を持つ stage → `check` | 現行実装は交互に処理する。test に抜けあり（m2） |
| 5 | chunk 途中に相当する時刻で新 burst → repeat → switch | burst ごとの instance、`begin`、履歴の扱いは MR-44 と整合 |
| 6 | 二度目の burst だけ NaN | 既存の `b5-switch` が失敗、旧 segment 保持、switch 行なしを確認 |
| 7 | Python で未知の stage と component を同時指定 | validate の CH-13 が先。両 token を持つ reason には両 note が付く |
| 8 | UHD binding に user stage を指定 | validate は照合する。UHD は stage を実行しない。KL-20 の既存 Ceiling と整合 |

## 2. Findings

**Blocking 0 / Major 1 / Minor 5**

### Major 1 — U-K3 は stage が seed を無視しても通る

`crates/ezsdr-acceptance/tests/sim_stages.rs:26,133–146`  
`crates/ezsdr-mock-radio/src/lib.rs:3311–3321`  
`crates/ezsdr-radio/src/x3xx.rs:194–200`

**VERIFIED.** `manifest_of` は `x3xx`、UBX の loopback を使う。送受の LO 初期位相も `sim.seed` から引かれる。

`lab.phase_noise` が誤って `context.rng` を捨て、常に固定の `SimRng` を使う場合を考える。同じ seed の capture は一致し、異なる seed の capture は LO 位相だけで異なる。現在の三つの assert はすべて通る。

SE-6 の式で `mock/lo` を独立に計算すると、TX0−RX0 は seed 7 で約 1.4921 rad、seed 8 で約 3.5242 rad になる。差の原因が実際に存在する。

**修正案**　U-K3 に限り LO が deterministic な `ideal` を使う。段なしで seed 7 と 8 の capture が一致することを先に確認し、段ありで同一 seed の一致と異なる seed の不一致を確認する。`context.rng` を固定 stream に置き換える mutation 行も追加する。

production の `lab.rs:113,123–125` は正しく `context.rng` を使用している。Major とした理由は、brief E9 / U-K3 が明示的に捕まえるとした決定性の回帰を、現在の test が識別できないため。

### Minor 1 — `Iq::unit` の極小の対角入力が単位長にならない

`crates/ezsdr-sim/src/stage.rs:34–44`  
`crates/ezsdr-sim/tests/sim_radios.rs:1174–1178`  
`design/11-simulation-channel.md:132`

**VERIFIED.** `d = f64::from_bits(1)` とすると、`hypot(d,d)` は丸めにより `d`。`unit(d,d)` は `(1,1)` となり、長さは √2。既存の subnormal test は片側が 0 なので通る。

CH-13 に書いた式には従っているが、公開 doc の「unit magnitude」と食い違う。次段 C の LO 正規化にも関係する。

**修正案**　`n.is_subnormal()` なら両成分を同じ 2 の冪で拡大して正規化する。CH-13 の式にも例外を記し、最小 subnormal の正負の対角入力を test に追加する。

### Minor 2 — `check` の交互実行を test が固定していない

`crates/ezsdr-sim/tests/sim_radios.rs:140–165,1238–1244`  
`crates/ezsdr-sim/src/stage.rs:247–265`

**VERIFIED.** `SharedCounter` は最初の `process` だけで共有 counter を変更する。B と C を両方 `begin` した後、B を最後まで処理してから C を処理する誤実装でも、C の sample 0 が 1 増えるため現行 test は通る。

**修正案**　B の二回目以降の `process` が C の進行を観測したときだけ出力が変わる test stage を追加する。B 全体→C 全体に変更する mutation で検出を確認する。

### Minor 3 — `--list-stages` の行形式を任意の登録文字列が壊せる

`crates/ezsdr-sim/src/stage.rs:173–179,188–197`  
`crates/ezsdr-server/src/process.rs:78–81`

**VERIFIED.** `StageImpl.id` と `hash` は任意の `String`。例えば hash が `"lab.x\t1\nnext"` でも登録と照合を通り、一覧は三列一行という EA-7 の約束を破る。user stage の hash `"-"` も組み込みの印と区別できない。

**修正案**　登録文字列の TAB・CR・LF と予約表示 `"-"` の扱いを owner に確認し、`stage::table` に規則を一元化する。assemble と list の両方で同じ制約を test する。

### Minor 4 — `--list-stages` が built-in 一覧を再構築する

`crates/ezsdr-server/src/process.rs:71–81`

**VERIFIED.** `table(&stages)` が `builtin()` を構築した直後、表示の判定用にもう一度 `builtin()` を呼び、ID の `Vec<String>` を作っている。現在は結果が一致するが、組み込み追加時にも不要な構築と探索が残る。

**修正案**　CH-13 が順序を固定しているので、`table.len() - stages.len()` を組み込みの件数とし、`enumerate()` で表示を分ける。

### Minor 5 — Python の stage note が無関係な parameter refusal にも付く

`python/ezsdr/session.py:1722–1726`  
`crates/ezsdr-acceptance/src/lab.rs:27–31`

**VERIFIED.** 登録済みの `lab.phase_noise` に正しい hash と未知の鍵 `"--list-stages"` を渡すと、prepare の `unknown key --list-stages` に「未登録または hash 違い」の案内が付く。自作 stage の `make` が同じ文字列を含む場合にも起きる。brief §11 が認識していた弱点で、同梱の例だけでも再現条件が成立する。

**修正案**　CH-13 の案内文 `(see the server's --list-stages)` を照合する。NX-3 の独立判定は残す。上記 parameter refusal には note が付かない test を追加する。

## 3. その他の照合結果

- **CH-13 / SE-1**　未知 model → hash 必須 → 型 → 一致の順、元 object の保持、`gain_table` の閉じた形、schema の二枝は整合。拒否文は path と訂正に必要な値を示している。
- **EA-7**　重複検査は `stage::table` 一か所。validate と各 Mock は同じ `stages` の値から構成される。`MockRadio::with_stages` は既存の組み込みへ追加する API なので、完成済み table をそのまま渡すと逆に重複する。現行配線は brief に合う。
- **CH-11 / SE-6 / MR-44**　送信は burst 起点、受信は Run 内の channel・段位置で stream が決まる。`PhaseNoise::begin` は位相と RNG を維持し、`MemoryPolynomial::begin` は履歴を消す。係数、次数、tap 数、linewidth の境界と拒否は owner Q4 に合う。
- **§59**　UHD の envelope や admission を緩める変更はない。UHD のみの Run で登録済み stage が適用されないのは KL-20 に記載済み。
- **UX / KL-18**　両 binary の通常の一覧出力、hash 欠落・不一致、重複 ID、lab の parameter refusal は明瞭。KL-18(c) は作者の label、外部 crate の検査範囲、段挿入による stream 名変更を説明している。

**判定の根拠は Major 1 の test の識別力。production の seed 配線に欠陥は確認していない。**

**FAIL**