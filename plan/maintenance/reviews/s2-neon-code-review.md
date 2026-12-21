# Step S2 独立コードレビュー（Plan 36: Band-Limiting Interpolation）

- **Model:** Gemini Neon (High)
- **対象:** cr.diff（`main` `537e83a3` → `work/s2`，S2-0 `2e89dfd6` / S2-1 `87c0a7c1` / S2-2 `ec5ac3a9`），`/tmp/s2-cr-neon/tree` の read-only 精査．

## 1. 失敗しうる具体シーケンスの検証

1. **分数 rate 比の receiver と Run 途中の retune / restart：** TX `1000/3`，RX `10^6/1001` で `Stop` → `UpdateParameter(frequency_hz)` → `start_rx`（新しい `SampleClock` origin と `f_r`）．`Window` は origin を cache せず（channel.rs:679-705），`Band::new` が毎 sample で exact な `edges.d` を再計算する．`Ring` の `Tone` は `f_r` に依存せず，`only_on(f_r)` は不一致で素通し近道を切る．**問題なし．**
2. **reader の窓が跨ぐ間の `TxGrid` 再開（RM-25）：** MockRadio の TX clock は `arm` 以降不変（MR-9/MR-32）．一般の `Transmitter` で `TxGrid`（origin 含む）が変わっても，`sum` は毎回 `tx.grid(tx_channel)` を引き，`Ring::cover` が `self.grid != Some(*grid)`（`RootInstant::eq` は値比較）で ring を破棄・再構築する（channel.rs:1084）．**問題なし．**
3. **片側・両側の front end と budget の `min`：** TX 側に front end があると `0..tx_channels` の全 `Some(grid)` と `port_grid` 上で `min_c (D_c·T_c)` を取る（channel.rs:694-699）．RX 側の `air.hear(f, k)` は `a' = a − k·T_r ≤ a < V` のため `s_n ≤ a' − τ_p + B_p < V + min_c τ_c` を保ち，`Rf` に `Air` がないため `sum` は入れ子にならない．**問題なし．**
4. **両端が同じ 2 つの coupling（`(tx, tx_ch) → (rx, rx_ch)`）：** `state.paths` / `windows` / `rings` は coupling `index` ごとに独立．`sum` は document 順で別々の ring を使い，`windows(rx)` も `coupling` ごとに行を出し，`horizon` は全 path の最小を取る．**問題なし．**
5. **aligned path で held 点以外（`n ≠ q`）に非有限 tone が ring に入る：** `Ring::count` が非有限 tone を `non_finite` に別計上し（channel.rs:1103-1105），`only_on` が `self.non_finite == 0` を要求するため近道が閉じ，`n` を訪問して MR-45 を latch し（channel.rs:846-851），`put_rings` をスキップして汚染 ring を捨てる（channel.rs:878）．**問題なし．**
6. **`horizon` / `windows` 照会の後に receiver が join：** `state.receives.get(&path.rx)` が `None`（channel.rs:686-690）または `tx.grid(port)` が `None` の間は cache せず `None` を返す．join・arm 後の次回照会で正しく `W_p` が計算・cache される．**問題なし．**
7. **窓が過去を読む間の `Stop`（Orderly / Abort）：** `stop_at`（lib.rs:1810-1895）は TX を `≥ now` で切るだけで retire せず，Orderly では `< now` の部分 RX block を出し切った後で `rx_finish` と `release(Floor::Never)` を実行するため，窓読み（label `< now`）は安全に完了する．**問題なし．**
8. **x3xx 200 MS/s TX → ~98 kS/s RX・大 `delay_ns`（memory/time）＋最遅 reader が最深窓：** `W_p = 16·T_r = 163 200` ticks，`K = 65 281`，保持増分 ~255 KiB/ch，ring ~4.5 MiB/path，時間 ~16 分/模擬秒（owner 承諾済み）．`horizon` は全 reader/path の `floor − τ_p − ⌈W_p⌉` の最小を取り，`s_{n_lo} ≥ x − W_p ≥ floor − τ_p − ⌈W_p⌉ ≥ h` より `retire`/`fold` が必要 segment・timeline を落とすことはない．ただし高間引きで点ごとに周波数が変わる custom `FrontEnd` では `Ring::on` に **Minor #1** あり．
9. **Python ユーザの Manifest 参照：** `ezsdr.radio.mock.windows` は既存 `delays` 等と同じく `sdr.manifest["sections"]` に格納され，`RM-42` `LISTS`（5 種）の対象外で欠落しない．`window_ticks` は約分済み `"num/den"`（ZOH は `"0/1"`），`kernel` は `"full"`/`"shrunk"`/`"zoh"`．**問題なし．**

## 2. 観点別チェック

- **Spec 適合（CH-4/6/8/9/12/14/15，MR-27/31/32/45）：** Blackman・`h=16`・全格子正規化 `S`・`n ≥ 0` 寄与・位相符号 `e^{+j2πcu}`・exact 有理数 `W_p ≤ B_p`（`i128` 溢れなし）・`Receive::Grids`/`ZeroOrderHold`・CH-15 非有限和の MR-45 文言・`windows` の 11 節化と初回 publish 一回書込みは spec と owner 決定（Q1/Q2/Q3/MR-45）に一致．`design/11` の見出し/Test 行に軽微な取り残しあり（#4）．
- **CH-9 budget と決定性（CH-11）：** label 時刻 `s_n − τ_{c'} ≤ L + min_c τ_c − τ_{c'} < V` が全 channel で成立．MR-15/MR-24 拒否腕は `debug_assert!(self.channel.is_none())` で保護．Ring は受信周波数非依存の `Vec<Tone>` を保持し latch 時に破棄するため，stepping 順・ring 再利用で bit 同一．
- **保持（`horizon`/`retire`/`fold`）：** `delay_ticks + ceiling(W_p)` の溢れは `Floor::Unknown` に倒れ，`retire`/`fold` の `W_x + e_c` と正しく合成される．
- **素通し近道と保守性：** 規則ごとに単一の置き場（`window`/`window_of`, `add_component`, `read_point`, 単一 overflow latch）を保持．近道（`d == 0 && T_c == T_r && only_on(f_r)`）は本体 ~45 行の複雑さで最頻 loopback を 1.26 → 0.44 µs/sample（約 3 倍高速化）し，`±0.0`・`q < 0`・非有限 tone を含め bit 等価．
- **Lock order：** `Medium.state` lock は `tx.grid`/`tx.radiated`/`radiate`/`receive` の前に必ず解放され，`reclaim_tx` も `TxPlan` lock 外で `medium.horizon` を呼ぶ（lib.rs:3152-3156）．lock 下でのユーザコード実行なし．
- **Mock vs hardware（§59）：** UHD Provider 無変更．admission / schema / envelope 規則の緩和はなく，Mock が通して X310 が拒む新規経路なし．
- **Test 品質：** 本番コードと独立な参照（`sim_channel.rs` の `R-K`，`radios.rs` の `ref_received_kernel`），解析的周波数応答テスト（`s2_k5`, `s2_k0_the_full_kernel_passes_and_stops`），CH-9 順序入替，CH-12 cold ring / front end 保持，mutation S2-01〜35 を備える．`s2_k0_edges_by_hand` に 1 点退行あり（#2）．
- **UX 文言（KL-17/19/63，MR-45）：** MR-45・KL-63 は実装・実測と一致．KL-19 の full 窓計算量式（補間側）と KL-17 の未コミットファイル参照に軽微な誤りあり（#3）．

## 3. 指摘一覧（Findings）

### Minor 1 — `T_c ≠ T_r` の非 aligned path でも `Ring::count` が線形探索 `self.on` を更新している
- **箇所:** channel.rs:1081-1116
- **失敗シナリオ:** `Ring::cover` は `tx_grid.period != rx_period`（`band.aligned` が Run 中つねに `false` で `only_on` が一度も呼ばれない）でも全 tone で `self.on.iter().position(...)` を線形探索する．高間引き（例: x3xx 200 MS/s → 98 kS/s，`K = 65 281`）で点ごとに異なる `frequency_hz` を返す custom `FrontEnd`（chirp / Doppler / VCO drift）を使うと `self.on` が `O(K)` に膨れ，ring 更新が `O(K^2)`（初回 ~2×10⁹ 比較，毎 RX sample ~2.6×10⁸ 比較）になり実質ハングする．
- **修正案:** `Ring::cover` に `track_on: bool`（`tx_grid.period == grid.period`．この条件では `K ≤ 33` で有界）を渡し，`!track_on` のときは `self.count` をスキップする．

### Minor 2 — `s2_k0_edges_by_hand` が `edges()` の `f64` 見積もり ±1 補正ループを通らなくなっている
- **箇所:** channel.rs:1495-1518（および channel.rs:975-982）
- **失敗シナリオ:** `f64` 見積もりの ±1 ずれを検証する 2 ケース（`W = 1000 ± 1e-15`，1498–1499 行）はいずれも `grid(0, 1000/1)` 上の `x = 5_000`（`d == 0`）であり，S2-2 で追加された `if d.num == 0` の整数近道（975–982 行）で早期 return する．残りの `d != 0` ケースには境界 `1e-15` 近傍のケースがないため，一般経路の `for _ in 0..8` 補正ループ（994–1007 行）を壊しても `s2_k0_edges_by_hand` が検出できない．
- **修正案:** `d != 0` の `± 1e-15` ケースを 2 件追加する（例: `(grid(0, 1000, 1, 0), at(5_500, 1), at(2_500_000_000_000_000_001, 1_000_000_000_000_000))` と `2_499_999_999_999_999_999 / 10^15`）．

### Minor 3 — KL-19 の full 窓計算量が補間側（`rate_rx > rate_tx`）で誤り，KL-17 が未コミットの `table.md` を参照している
- **箇所:** KNOWN_LIMITATIONS.md:282，KNOWN_LIMITATIONS.md:293
- **失敗シナリオ:** (a) KL-19 は full 窓の計算量を `"by the transmit rate and the delay, not the receive rate: with a full window, about 32 × the transmit rate in points per simulated second"` と書くが，補間側（`rate_rx > rate_tx`，例: 1 MS/s TX → 100 MS/s RX）では `W_p = 16·T_c`，`K = 33` のため模擬 1 秒あたり `33 × rate_rx`（すなわち `≈ 32 × max(rate_tx, rate_rx)`）となり，受信 rate に比例する記述と矛盾する．(b) KL-17 Evidence が参照する `plan 36 table.md` はリポジトリ内に存在しない．
- **修正案:** KL-19 を `about 32 × the faster of the transmit and receive rates`（`by the faster rate and the delay`）に改める．KL-17 の `plan 36 table.md` は削除し `S2-0's analytical sweep, not measured by a Mock test` 等に改める．

### Minor 4 — `design/11` の `Not in scope` に `band-limited interpolation` が残り，CH-15 `*Test:*` に S2-2 の 3 テストが未記載
- **箇所:** 11-simulation-channel.md:7，11-simulation-channel.md:155-157
- **失敗シナリオ:** 同一 spec 内で CH-15 / C3 / C4 と §8 `Deferred` が帯域制限補間を実装済みとした一方，冒頭 `Not in scope` に `band-limited interpolation` が残存する．また S2-2 で追加された近道・非有限テスト 3 本（`s2_m8_the_ring_knows_whether_its_tones_are_on_one_frequency`, `s2_p3_an_off_frequency_tone_entering_and_leaving_an_aligned_window`, `s2_p4_a_non_finite_on_frequency_tone_beside_the_held_point_fails_the_evaluation`）が CH-15 `*Test:*` から漏れている．
- **修正案:** 7 行目から `band-limited interpolation,` を削り，CH-15 `*Test:*` に上記 3 テスト名を追記する．

## Verdict

**PASS with minors**（Blocking 0 / Major 0 / Minor 4）
