# S2 独立 step-end code review

**Model:** GPT-6（Codex）  
**対象:** `537e83a3..ec5ac3a9`（20 files）  
**方法:** read-only の静的レビュー。編集、build、test 実行、Git 書き込みなし。測定値は既存の記録と照合した。

## 1. 先に立てた故障シナリオ

| # | 操作列 | 検証結果 |
|---|---|---|
| 1 | 分数 rate 比で受信中に retune → 同じ区間を cold ring で再評価 | 成分ごとの周波数と到着時刻を使う実装は妥当。CH-4 の式に問題あり |
| 2 | TX の Stop → 再送 → 境界をまたぐ窓 | Mock の TX clock は Run 中固定。RX restart の原点変更と TX burst 境界を別々に確認 |
| 3 | TX/RX 両側の FrontEnd → 最速の別 TX channel が予算を制約 | 実装の min は妥当。CH-9 の前提が不足 |
| 4 | 同じ両端に異なる delay の coupling → Python から Manifest を確認 | coupling index で分離。初回 publish 失敗時に問題あり |
| 5 | held 点の隣に NaN → 次の窓で脱落 | FrontEnd の非有限値を shortcut は隠さない |
| 6 | horizon 照会 → RX join → arm → 初回受信 | 未確定の window を cache しない |
| 7 | 過去を読む途中で orderly Stop / abort → failure cleanup | 通常経路は妥当。CH-15 failure 後に問題あり |
| 8 | 200 MS/s → 約 98 kS/s、十分な delay、点ごとに周波数が変わる FrontEnd | shortcut の管理コストが二乗になる |
| 9 | 最も遅い reader が最も深い窓を持ち、別の reader が先行 → retire / fold | path ごとの horizon の最小値を使う実装は妥当 |

## 2. Findings

**Blocking 0、Major 4、Minor 3。**

### Major 1 — CH-9 の規範だけでは未確定の label を読める

`design/11-simulation-channel.md:95-105`  
`crates/ezsdr-mock-radio/src/lib.rs:916-920,1014-1017`

CH-9 は `a < now` から `s_n − D_c·T_c < now` を導いている。この含意は `D_rx > 0` で成立しない。

例として周期 1 tick、`D_tx = 0`、`D_rx = 3`、path delay 0、`V = 100`、`a = 99` とする。`W = B = 3` なので label 100、101 が窓に入る。周波数をずらせば寄与も生じる。CH-9 の現行文を守った別の receiver が stepping 順に依存しうる。

**修正:** CH-9(2) を受信 label の瞬間 `L = a + D_rx·T_r < V` とし、`s_n ≤ L + min τ_c` から証明する。105 行目の「radiated value の瞬間も必ず過去」という記述も直す。Mock 自身は MR-14 により強い条件を満たす。

### Major 2 — CH-4 の回転時刻が全点で held 点になる

`design/11-simulation-channel.md:70-74,158`  
`crates/ezsdr-sim/src/channel.rs:857-865,932-938`

規範は `m = floor((x−origin)/period)` として `t_n = origin + m·period + D_p` を定義したまま。窓内の各 `n` に同じ回転が掛かる式になっている。

例えば同一 rate、offset が rate の 1/4 のとき、隣接点の回転差は π/2。CH-4 をそのまま実装した独立モデルは異なる受信値を返す。現実装と R-K は正しく `n` を使っている。

**修正:** `t_n = origin + n·period + D_p` とし、hold の場合だけ `n = m` とする。74 行目の bit 同一条件も、無重みの寄与に限定する。異 rate の同周波数成分には `κ_n` が掛かる。

### Major 3 — MR-27 の `windows` が一度も publish しなかった Run に残る

`crates/ezsdr-mock-radio/src/lib.rs:985-1002,1017-1022,1079-1081,1122-1131`  
`design/09-mock-radio.md:196`

最初の block の第7 sample で FrontEnd が不正な `rf.tx` を呼ぶ。既存の `front_end.rs:999` がこの配置を持つ。`windows` は field の評価前に追加済みで、MR-45 により block は publish されない。Python 利用者には受信実績がないのに行が見える。

**修正:** 最初の成功した publish に合わせて行を確定する。少なくとも field / stage failure より後に移し、全 link が拒否した場合の扱いも MR-27 と合わせる。初回 MR-44、MR-45 failure で `windows == []`、一度成功した後の failure では既存行維持を assert する。

### Major 4 — FrontEnd のない CH-15 failure で Stop の後始末を飛ばす

`crates/ezsdr-mock-radio/src/lib.rs:1004-1007,1017-1022,3649-3675`  
`crates/ezsdr-sim/tests/sim_channel.rs:2864-2893`

`Max` 相当の合法な外部 Transmitter を Mock receiver と同じ Medium に join させ、最初の block で CH-15 overflow を起こす。FrontEnd がないため `user_code_failed` は false のまま。Stop の `advance(now)` が同じ未完了 block を再評価し、`other?` で戻るため `stop_at` に到達しない。segment の終了、`Floor::Never` の release も飛ばしうる。

Mock 同士だけでは到達困難という INFERRED は妥当。ただし MR-45 が明示的に対象にした外部 Transmitter では到達する。brief §1.6 に記された再失敗の懸念が cleanup にも及ぶ。

**修正:** CH-15 の field error も継続禁止の latch に入れ、Stop は既存の MR-44 failure と同様に完遂する。Mock receiver ＋ `Max` の integration test で再評価なし、終了済み segment、`Never`、owner 指定の全文を確認する。

### Minor 1 — shortcut の周波数集計が異 rate でも二乗時間になる

`crates/ezsdr-sim/src/channel.rs:818-829,1146-1189`

`Ring::count` は異なる周波数を `Vec` で線形探索する。純関数の FrontEnd が `rf.at()` ごとに異なる周波数を一つ返すと、65,281 点の cold ring 構築で約 **21億回**の周波数比較になる。異 rate では `band.aligned` が必ず false なので、この集計を使う機会もない。

**修正:** 周期が一致する path にだけ shortcut 用集計を持たせる。多成分についても、周波数の種類が増えたら通常 loop に戻す方法が簡潔。owner 決定の点数上限なし、全 path の ring は維持できる。

### Minor 2 — KL-17 / KL-19 / KL-63 の数値に適用範囲が足りない

`KNOWN_LIMITATIONS.md:24,280-282,292-297,316`  
`crates/ezsdr-sim/src/channel.rs:1554-1587`

- KL-17 の阻止量は入力 `|ν| ≤ 0.4`、出力 `|ν+Δ| ≥ 0.6ρ` の条件付き。S2-0 表にも入力 Nyquist 端近くで約 6 dB しか落ちない例がある。
- KL-19 の「full なら毎秒約 32 × TX rate」は decimation 側の式。1 → 10 MS/s では約 32 × RX rate 点を処理する。
- KL-63 の ring 約 4.5 MiB は tone 数に依存する見積もり。FrontEnd の各点が任意数の tone を返せるので上限にはならない。

**修正:** 測定帯域、`32 × max(rate_tx, rate_rx)` の概算、想定 tone 数を明記する。冒頭の near real time も hold / pass-through の条件を付ける。16 分の外挿値自体は記録と整合する。

### Minor 3 — shrunk の阻止試験が空の観測や一定の減衰を見逃す

`crates/ezsdr-mock-radio/tests/mock_channel/s2.rs:174-201`

`level_shrunk` は `middle.len()` を確認せず、pass の判定も最大値と最小値の比だけ。空なら `stopped_db = +∞`、`ripple_db = −∞` で通る。通過域が一律半振幅でも ripple は 0 dB になる。

**修正:** full 側と同じく 530 samples を要求し、pass の絶対振幅を `HALF` に対して検査する。stop のみゼロでも成立するようにする。

## 3. その他の確認結果

- **VERIFIED:** window、budget、端点の内向き補正、負の lattice を含む正規化と `n ≥ 0` の寄与の分離は設計と一致する。
- **VERIFIED:** ring は coupling index ごとに独立。全点の finite 判定、周波数一致、aligned の組み合わせは shortcut の意味を保存する。0.44 µs 対 1.26 µs の改善には維持する価値がある。
- **VERIFIED:** `grid`、`radiated`、FrontEnd 呼び出しは Medium lock の外。`reclaim_tx` も horizon 取得中に TxPlan lock を保持しない。
- **VERIFIED:** R-K の有理数による点列挙と回転、fresh Medium の双子、retention の pin 双子は独立した検証として有用。
- **§59:** UHD、rate admission、予約、hardware envelope に変更はなく、S2 によって X310 が拒否する操作を新たに Mock が許す例は見つからなかった。RF 応答の差は KL-17 の範囲。
- MR-45 の新しい文そのものは owner 決定と一致する。`s2_n1` は時刻部分も含む全文一致に強めたい。

**判定:** Major 1〜4 の修正と再確認が必要。核の選択、常時適用、点数上限なし、Manifest の行形式について再設計を求める理由はない。

**FAIL**