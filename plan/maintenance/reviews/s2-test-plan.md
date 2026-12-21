# S2 の test plan：帯域制限の核 — v2

- brief：同じ dir の `brief.md`（v2）．略号，土台 `main` `82ed0401`，sub-step S2-0〜S2-2 はそちらに従う．v1 は `test-plan.v1.md` に残した．
- 書いた人：Opus（読むだけ），2026-12-21．どの test も走らせていない．
- **規律**：
  - 期待の値は，brief §1.1〜§1.4 の規範の式と，下の参照の模型から書く．B 木の出力を写して golden にしない（S1b 処分 E8）．例外は「今と同じ」を縛る pin で，その値は A 木で同じ本体を走らせて取る．
  - **核の形は S2-0 の後に決まる**．test は `h` と窓の関数 `w` を引数に取り，test の側に `const H: i64`，`fn w(x: f64) -> f64`，`const S_MIN: f64` を一つずつ置いて，決まった値を入れる．阻止と ripple の閾値も Q1 の答えから入れる．
  - **空振りを防ぐ**：
    - 核の test は，本当に核の道を通ったことを assert する（行が `full`／`shrunk` で，ZOH の双子と test の中で計算した差以上に違う）．雑音は切る．
    - 保持の test は，pin の双子で比べ，本当に retire したことと，必要な物が生きていることを assert する．
    - ring の test は `radiate`／`radiated` の呼ばれた回数を数え，回数そのものを assert する．
    - CH-9 の test は，読んだ label の瞬間を記録して `< V` を assert し，右端まで本当に読んだことも assert する．
  - 交互を見る：受信は二 channel（channel が外側の loop），送信は二 stream，読む radio は二つ．
  - Run の終わり方は二つ見る：block の境と block の途中（c 処分 K2）．
  - 有理数：`1000/3` の格子，`10⁶/1001` の格子，約分されない `RootInstant`（`ch_04_q` の形）を必ず入れる．
  - temp は `/tmp`（tmpfs）．`python/tests` の server は，木ごとに別の `CARGO_TARGET_DIR` で build する（S1b 処分 E7）．
  - mutant は orchestrator の `remote_mutate.py` だけで流す．Sonnet は red を示すだけ．

## 0. 種類と A／B 木

- **red**：A 木で，名指した assert が落ちる（行を引いて報告する）．
- **compile**：A 木では compile しない（新しい API）．代わりに B 木で，表の mutation 行を当てると名指した assert で落ちることを示す．
- **pin**：A 木と B 木の両方で通り，表の mutation 行を当てると落ちる．

| sub-step | A 木 | B 木 |
|---|---|---|
| S2-0 | `82ed0401` | `#[ignore]` の bench 二つ |
| S2-1 | S2-0 | 純関数（test は `S/channel.rs` の `#[cfg(test)] mod`），`Receive`，三つの道，latch，horizon，ring，`windows` |
| S2-2 | S2-1 | Mock の `Grids` と節，拒否の腕の assert，既存 test の直し，文書 |

## 1. 参照の模型（実装と独立に，test の側に書く）

- **R-K（核の参照）**：`ST/sim_channel.rs` に置く．
  - 瞬間は exact な分数で扱う（test の側の小さな有理数型 `(i128, i128)`．毎回 gcd で約分し，積は `checked_mul`）．
  - `W` は brief §1.1 の式を分数で計算する（予算の三項，`min`，`H`）．
  - 窓の点 `L_p(a)` は，`n` を `q − ⌈W/T_c⌉ − 2 ..= q + ⌈W/T_c⌉ + 2` で走らせ，`|x − s_n| ≤ W` を分数で判定して列挙する．実装の「f64 の見積もりと ±1 の直し」とは独立．
  - `S` は `L_p` 全体で取り，寄与は `n ≥ 0` だけで足す．
  - 核は brief §1.4 の式を f64 で書く．窓の端の点の窓は `w(clamp(u/W_u, −1, 1))`（brief §1.4）．回転は R1（`ST/sim_channel.rs:675` の参照）の ψ をそのまま使う．
  - 比べ方：ZOH と素通しは bit．核は `|got − want| ≤ 1e-12 · Σ|項|`．
  - R-K は式を実装と共有するので，式そのものの誤りは解析の test（`s2_k5`）と手計算（`s2_k0_*`）で見る．
- **R-T（捨てない送信）**：pin の双子．受信 `z` を coupling に入れて step せず，floor を `Unknown` のままにして何も捨てさせない（`MT/mock_channel/segments.rs:1-5` の形）．
- **R-C（cache なし）**：毎回新しい `Medium` で一回だけ評価する双子．ring は一度も当たらない．

## 2. test

### 2.1 S2-0（bench）と S2-1 の純関数（`S/channel.rs` の `#[cfg(test)] mod`）

**周波数応答の定義**（bench の表，Q1，`s2_k0_the_full_kernel_passes_and_stops` で共通）．
- 単位は tx 周期あたりの cycle で，次の記号を使う．
  - `ν` は入力の tone（送信の baseband，`|ν| < ½`）．
  - `Δ` は brief §1.4 の offset．
  - 受信の帯域は `[−ρ/2, ρ/2]`．
  - 出力の真の周波数は `ν + Δ`．
- **通過域**：`|ν| ≤ 0.4` かつ `|ν + Δ| ≤ 0.4ρ`．`ν + Δ` に振幅 `1 ± ripple` で出る．
- **阻止域**：`|ν + Δ| ≥ 0.6ρ`．出力の全電力（どこに折り返しても）が阻止量以下になる．
- **遷移域**：その間で，判定しない．
- **offset**（ρ = 1）と **decimation**（Δ = 0，ρ ∈ {0.1, 1/2040}）は別の行にする．
- 例：
  - ρ = 1，Δ = 0.3，ν = 0.1 は通過（出力 0.4）．
  - ρ = 1，Δ = 0.3，ν = 0.35 は阻止（0.65）．
  - ρ = 1，Δ = 0.8，ν = 0 は阻止（0.8）．
  - v1 の「1.0·rate 以遠，ρ = 1」は DC の折り返しなので誤りだった．

| test | 種 | assert | 観測 | 捕まえる故障 |
|---|---|---|---|---|
| `s2_bench_field_cost`（`MT/mock_channel.rs`，`#[ignore]`） | — | なし | 受信 1 sample あたりの wall ns を `eprintln!` | — |
| `s2_bench_kernel_cost`（`S/channel.rs` の in-crate の mod，`#[ignore]`） | — | なし | 回転一回（非公開の `cycles`），候補の核一回の ns．S2-0 には核の code がないので，候補の式は bench の中に書く | — |
| `s2_bench_radiated_cost`（`M/channel.rs` の in-crate の mod，`#[ignore]`） | — | なし | 本物の `TxPlan` の `radiated` 一回の ns．`radiate`（`Probe`）の費用は `s2_bench_field_cost` の前段あり・なしの差から | — |
| `s2_k0_overlap_and_kernel_by_hand` | compile | 次の (1)〜(7) が成り立つ．(1) Δ = 0，ρ = 1 で `b = 1`，`c = 0`，`g(0) = 1`．(2) ρ = 0.1 で `b = 0.1`．(3) Δ = 0.3，ρ = 1 で `lo = −0.2`，`hi = 0.5`，`b = 0.7`，`c = 0.15`．(4) Δ = 0.8 で `b = 0.2`．(5) Δ = 1 − 2⁻⁵² で `b` は小さい正．(6) Δ = 1.0 で `b == 0.0`．(7) **Δ = 1.2 で `b == 0.0`**（負でない．NaN でない） | 関数の戻り値 | 重なりの式の誤り，`max(·, 0)` の欠落（S2-14），`c` の符号 |
| `s2_k0_window_by_hand` | compile | (1) `T_c = 1000`，`τ_p` ∈ {225, 999, 1000, 1001} で `(W, kernel)` が (`0`, Zoh)，(`0`, Zoh)，(`1000/1`, Shrunk)，(`1001/1`, Shrunk) になる．(2) `T_c = 1000/3`，`D_c = 1` で `1000/3` Shrunk．`τ_p = 333`，`D_c = 0` で Zoh．(3) `T_r = 1000/3`，`D_rx = 1`，`T_c = 1000`，`τ_p = 0` で Zoh（`B = 333⅓ < 1000`）．`τ_p = 700` で `3100/3` Shrunk．(4) RF 前段の channel の `τ` が {225, 45 000} なら min は 225．port が長い方の case でも 225．(5) `H ≤ B` で `W = H`，Full．`H = B` ちょうども Full．(6) obligation の端：`D = 2³²`，`T = (2³¹−1)/(2³⁰−1)`，受信 `T = (2³¹−3)/(2³⁰−3)`，`τ_p = 2⁶²` で溢れず，値は R-K の分数と等しい | 関数 | `⌊B⌋`（S2-04），`<=`（S2-05），min を port だけで取る（S2-01），`τ_rx`／`τ_p` の欠落，溢れ |
| `s2_k0_edges_by_hand` | compile | f64 の見積もりが一つずれる case で，端が R-K の分数の列挙と等しい．case：`W` の小数部が `1e-17` の端，点が `x ± W` にちょうど乗る，`10⁶/1001` と `1000/3` の格子，約分されない `x`，負の `n_lo` | 関数 | 見積もりの直しの欠落，`≤` を `<` にする（S2-25） |
| `s2_k0_the_normalizer_is_bounded` | compile | **手計算の点**：ρ = 1，`W_u = 1`，`r = ½` で `S = 2·sinc(½)·w(½)`（`1e-15` の内）．**性質**：ρ ∈ {10⁻³, 0.01, 0.1, 0.5, 1, 2, 10}，`W_u` は [1, H·max(1, 1/ρ)] の 50 点と {1, 1.25, 1.5, 2, 2.5}，`r` ∈ [0, 1) の 200 点で `S/b_0 ≥ S_MIN` で，有限．`S_MIN` は brief §1.4 の sweep の最小 × 0.9．sweep の最小は Hann 0.6366，Kaiser β=8 0.4698 | 関数 | 全整数点でない正規化（S2-26 は `s2_k7` で），下限の前提の誤り |
| `s2_k0_the_full_kernel_passes_and_stops` | compile | 上の定義で，full の核の通過域の ripple と阻止域の阻止量が，Q1 の値を満たす．入力は 4 096 点の tone で，点の和で直接計算する | 和 | 窓や `h` の取り違え，正規化の欠落 |

### 2.2 S2-1 の Medium（`ST/sim_channel.rs`．偽の transmitter と RF 前段）

共通の rig：`Lattice`（`ST/sim_channel.rs:86-120`）を使う．点 `m` に exact な値 `(1 + m mod 7, −0.5 − m mod 5)` を置き，読まれた点を `asked` に記録する．受信は `Receive::Grids` で join する．`Fixed` と `Silent` は今のまま．

| test | 種 | assert | 観測 | 捕まえる故障 |
|---|---|---|---|---|
| `s2_d1_a_zero_order_hold_receiver_keeps_its_bits` | pin | `ZeroOrderHold` で join した受信で，`delay_ns = 5 µs`，rate の違う配置の `field` と `horizon` が A 木と bit 同一．行はない | `field`，`horizon`，`windows` | `ZeroOrderHold` も核にする（S2-17） |
| `s2_d2_a_declared_grid_must_match_the_field` | compile | debug で，宣言と違う `grid` の `field`，宣言 `None` の channel への `field` が `CH-15:` の assert で止まる（`#[should_panic]`） | panic | 宣言を読まない実装 |
| `s2_b1_the_receive_delay_alone_opens_the_window`（D23） | compile | `τ_c = 0`，`τ_p = 0`，`D_rx = 1`，送受同じ rate `T = 1000` で，行は `Shrunk`，`window_ticks = 1000/1`．Δf = 0.25·rate，`Lattice` の値で，R-K と合う．ZOH の双子との差が，R-K で test の中に計算した差（≥ 0.05 の点を選ぶ）と `1e-12` の内で等しい | `windows`，`field` | `τ_rx` の欠落（S2-02） |
| `s2_b2_budgets_around_one_transmit_sample` | compile | `T_c = 1000`，`τ_p` = 225／999／1000／1001 で `Zoh`，`Zoh`，`Shrunk`，`Shrunk`．`T_c = 1000/3`，`D_c = 1`，`τ_p = 0`（`B = T_c` ちょうど）で `Shrunk`，`1000/3`．`τ_p = 333`，`D_c = 0` で `Zoh`．`Zoh` の値は A 木と bit 同一．`Shrunk` の値は R-K と合う | `windows`，`field` | `⌊B⌋`（S2-04），`<=`（S2-05），`τ_p` の欠落（S2-03） |
| `s2_k1_the_field_against_the_reference` | compile | 乱数で 2 000 配置（seed 固定）：rate（整数，`1000/3`，`10⁶/1001`），origin，`delay_ns`，Δf（門の中，外，端），送受の rate の比 0.1〜10，点ごとの成分の数 0〜3．どれも R-K と合う．網羅の下限を数えて assert：`Full`，`Shrunk`，`Zoh`，素通しの成分，門の外の成分がそれぞれ ≥ 200，分数の格子 ≥ 100，`x < o_c`（開始の端）≥ 100 | `field` | 正規化（S2-11），原型（S2-12），点と成分の結び方 |
| `s2_k2_the_window_reads_exactly_its_points` | compile | **評価ごとに新しい `Medium` を作り**（ring が当たると `asked` が差分だけになる：Opus m6），`Lattice.asked` の点の集合が，R-K の `N_p(a)`（`n ≥ 0`）と等しい．`1000/3` と `10⁶/1001`，約分されない `at`，**点がちょうど `x ± W` に乗る case**（`W = B` を整数の `τ_p` で作る）と乗らない case | `asked` | `n_hi + 1`（S2-06），`n_lo − 1`（S2-07），`≤` を `<` にする（S2-25）．重みが 0 の端でも，値でなく読んだ点で見る |
| `s2_k3_a_tone_at_the_band_edge` | compile | 送受同じ rate，Δf = ±0.45·rate で，振幅と位相が R-K と合い，正と負で共役になる | `field` | `c` の符号 |
| `s2_k4_the_gate_edge_is_finite` | compile | 門の端のすぐ内側の Δf（`ch_04_d` の Sterbenz の点）で，値が有限で `\|·\| < 1e-6` | `field` | 端の NaN |
| `s2_k5_an_offset_tone_lands_where_the_analysis_says` | compile | R-K に頼らない解析の test．送受同じ rate，full，`f − f_r = +0.3·rate`．送信の tone `ν = 0.1` が受信で `+0.4·rate` に振幅 `1 ± ripple` で出る（4 096 sample で相関を取る）．`ν = 0.35`（出力 0.65）は阻止量 ≥ Q1 の値．今は −0.35 に折り返って全振幅で聞こえる | `field` | 核の導出の誤り（`c` の符号 S2-13），R-K と実装が式を共有する盲点 |
| `s2_k6_the_sum_order_is_point_then_component` | pin（S2-1 で compile） | 二つの打ち消し．**(a) 成分の順**：RF 前段が点 `q` で `[−1e17, +1e17, 1]`（同じ周波数）を出す．値は「1 だけ」の双子と bit 同一で，逆順の算術なら 0 になる（`ST/sim_channel.rs:418-431` の型）．**(b) 点の順**：Δ = 0，`f = f_r`，ρ = 1，`r = ½`（格子が半分ずれる）で，点 `q` に `+X`，点 `q + 1` に `[−X, 1]`，ほかは空．前提として，単独の `+X` を点 `q` に置いた値と点 `q + 1` に置いた値が bit で等しい（対称な重み）ことを assert する．前提が崩れたら test は落ちる | `field` | 和の順の入れ替え（点の降順，成分の逆順） |
| `s2_k7_the_start_of_the_grid` | compile | `x < o_c` の評価：v1 の反例（Hann，`x = o_c − T_c`，`W_u = 1`．`x = o_c − 1.5T_c`，`W_u = 2`．Neon の `x = −10 000`，`W = 10 000`）で，値が有限で，全整数点の `S` の R-K と合う．`asked` に負の点がない．格子の始めの立ち上がりが核の形（R-K）と合う．**空の窓**：`x < o_c − W`（`n_hi < 0`）で `asked` は空，値は `(0, 0)`（Neon m1） | `field`，`asked` | `S` を `n ≥ 0` で取る（S2-26），負の点を読む |
| `s2_n1_a_kernel_sum_that_overflows_fails_the_evaluation` | compile | 前段のない path．配置：`Lattice` の値をどの点も `f64::MAX` にした偽物（`Fixed` は周期 1 tick で `r = 0` になり溢れないので使わない），`T_c = T_r = 1000`，`o_c = 0`，周波数は送受とも 0 Hz（回転は恒等），`gain_db = 0`，`delay_ns = 2 000`（`W = B = 2 000`，`W_u = 2`），`a = 2 500`（`x = 500`，`r = ½`）．`L_p = {−1, 0, 1, 2}`（`u = 1.5, 0.5, −0.5, −1.5`），`N_p = {0, 1, 2}`．Hann で `κ = (0.5303, 0.5303, −0.0303)`，`n = 1` の後の部分和は `1.0607·f64::MAX = inf`（Kaiser β=8 で 1.0362 倍）．**前提の assert**：R-K で各項 `κ_n·f64::MAX` は有限，部分和 `(κ_0 + κ_1)·f64::MAX` は有限でない．ZOH の双子（`delay_ns = 500`，`B < T_c`）は `Ok(f64::MAX)`．`field` は `Err` で，文は `sim.channel.couplings[0] (a -> b) gave a band-limited sum that is not finite at …(CH-15)`．前段の radio の path は C-97 の文のまま | 戻り値 | 前段のない path の latch の欠落（S2-29） |
| `s2_p1_pass_through_is_bit_for_bit` | pin | (a) 送受同じ rate，同じ周波数，格子がそろう（`τ_p` が `T` の倍数）：A 木と bit 同一．(b) そろわない（`τ_p = T/2`）：R-K（核）と合い，ZOH と違う．(c) **rate が違い**（`T_c = 500`，`T_r = 1000`．decimation なので隣の点の重みは約 0.32．逆の補間側では乗る点の隣が `sinc(整数) = 0` になり，mutant が許容の内に入る），周波数は同じで，受信点が送信の格子に乗る．`Lattice` の一定でない値で R-K（核）と合う | `field` | `d == 0` の欠落（S2-08），`T_c == T_r` の欠落（S2-09） |
| `s2_p2_a_pass_through_tone_beside_a_kernel_tone`（:671） | compile | RF 前段が点ごとに `[A（f = f_r）, B（f_r + Δ）]` を出す．A は `n = q` で 1，ほかの点で 1e6．値が「A の素通し + B の R-K」と `1e-12` の内で合う（A を核に通すと，sinc(k)·1e6 の漏れで落ちる）．A だけの Run は ZOH の A 木と bit 同一 | `field` | 素通しを path か点ごとに決める（S2-24） |
| `s2_c1_component_counts_differ_by_point`（:671） | compile | RF 前段が偶数の点で 1 成分，奇数の点で 3 成分（周波数はそれぞれ違い，一つは門の外）を出す．R-K と合う | `field` | list の位置で点をまたいで結ぶ実装 |
| `s2_c2_a_burst_boundary_inside_the_window`（:671） | compile | `n_b` で周波数が f₁ から f₂ に変わる．`n_b` の前の点が値なし（`None`）の case も入れる．R-K と合う | `field` | 窓で一つの周波数を使う実装 |
| `s2_f1_no_read_reaches_the_round` | compile | CH-9 の Medium 側．配置ごとに round `V` を置き，受信 label `< V` の最後の 8 sample で `field` を呼ぶ．`asked` の各点の label の瞬間 `s_m − τ_c < V` を assert する．配置は二つ．(a) 送信 1 MS/s，受信 `10⁶/1001`，`W = B = τ_p`，`V = 1 001 000`．(b) RF 前段の radio で port 1 MS/s，別の channel 200 MS/s（min は 225）．**右端まで読んだこと**（最大の label が R-K の右端の点）も assert する | `asked` | 予算を超える窓（S2-06，S2-04 の逆向き），min を port だけで取る |
| `s2_r1_the_horizon_less_the_window` | compile | 二つの path（RF 前段のない radio とある radio）で，`horizon = floor − τ_p − ⌈W⌉` が分数で exact に合う．`W = 1000/3` なら 334 を引く．ZOH は 0．`ZeroOrderHold` の受信は今の値．溢れは `Unknown` | `horizon` | `⌈W⌉` の欠落（S2-15），前段の radio だけ（S2-16），`⌊W⌋`（S2-30） |
| `s2_r2_the_horizon_before_the_first_field` | compile | join の後，`field` を一度も呼ばずに `release` した floor で，`horizon` が `⌈W⌉` を引いた値を返す（`Unknown` でない） | `horizon` | 最初の `field` で覚える実装 |
| `s2_r3_a_window_asked_before_arm_is_not_cached` | compile | 偽の transmitter の `grid` が最初は `None` で，後で `Some` になる（arm の模型）．`None` の間に `windows`，`field`，`horizon` を呼んでも，`Some` の後の行は `Shrunk`，正しい `window_ticks` で，horizon も `⌈W⌉` を引く | `windows`，`horizon` | `None` を 0 として cache する（S2-27） |
| `s2_m1_reuse_matches_fresh_evaluations` | compile | 二つの受信 channel を channel が外側の順で読む．同じ区間を二度，`hear(f, k)` の k ∈ {0, 3}，乱な順の (channel，瞬間，f) を 500 回．毎回 R-C と bit 同一 | 値 | 鍵の誤り，戻った区間の誤り |
| `s2_m2_two_couplings_with_the_same_ends_keep_their_own_reuse` | compile | 同じ端で遅延の違う二つの coupling（`\|τ₁ − τ₂\| > 2W`）：R-K と合う．`windows` に `coupling` 0 と 1 の二行がある．連続した 100 sample で，`asked` の数 ≤ `2·K + 2·100·⌈T_r/T_c⌉` | 値，`asked` の数，行 | ring を（送信 radio，port）で共有する（S2-18）：交互に作り直して数が `200·K` に近づく |
| `s2_m5_a_bounded_memo_cache_in_a_loopback`（:671） | compile | 自己 loopback の RF 前段が上限 8 の `Mutex<BTreeMap>` の memo を持つ（`radiate` は `(port, at)`，`receive` は `(channel, at, f)`）．`receive` は同じ瞬間を `hear(f₁)` と `hear(f₂)` で引く．memo なしの同じ前段と bit 同一．**二回目の `hear` で `radiate` の呼び出しが 0 回増える**ことを assert（ring の前提）．**区間を戻して ring を作り直す**呼び方を入れ，memo の hit ≥ 1 と追い出し ≥ 1 を assert | 値，memo と呼び出しの数 | S2 の呼び方（窓の各点，ring の作り直し，単調でない順）で純関数の契約が崩れる実装 |
| `s2_m6_a_failed_point_fails_every_evaluation` | compile | RF 前段が点 `n_f` でだけ窓の外を読む．`n_f` を窓に含む評価は二度目も `Err`，含まない評価は `Ok`．二つの受信 radio が同じ点を読み，読む順を入れ替えても，radio ごとの `Ok`／`Err` の列が同じ | 戻り値 | latch した `sum` の ring を戻す（S2-19） |
| `s2_m7_the_ring_counts_and_bounds` | compile | `Probe` 型の数える RF 前段で，連続した受信 sample を読む．(a) 最初の評価で `radiate` は `\|N_p\|` 回．(b) 次からは新しい点の数だけ（`⌈T_r/T_c⌉` 前後．R-K の端の差から正確な数を出す）．(c) 同じ瞬間の二回目は 0 回．(d) `T_c` 以上戻して `req_lo` が ring の下より前になると `\|N_p\|` 回（作り直し）．上の端だけが戻る小さな後退では 0 回で，値は R-C と同じ（要求の区間だけを読む）．(e) は `S/channel.rs` の in-crate の mod に置く（ring は非公開）：10⁵ sample の後も ring の大きさは `⌊2W/T_c⌋ + 1` 以下 | 呼び出しの数，ring の大きさ | 戻っても作り直さない（S2-20），pop の欠落（大きさが増える），`gather` で借りる実装（(c) が `\|N_p\|` になる） |
| `s2_w1_windows_rows` | compile | `windows(rx)` の行の `coupling`，端，`window_ticks`，`kernel` が手計算と等しい．case：`Full`／`Shrunk`／`Zoh`（`0/1`），RF 前段の min（port が長い case），grid のない port は行なし，`ZeroOrderHold` の受信は空，宣言 `None` の channel は行なし | 戻り値 | `full` と `shrunk` の入れ替え（S2-21），min を port だけで取る（S2-01），ZOH に `B` を書く（S2-28） |
| `ch_04_q`，`ch_04_o`，`ch_04_p` の核の版 | compile | 約分されない `at` は，約分した双子と同じ値になる．obligation を破る入力は，debug で `CH-4:` か `CH-15:` の assert で止まる | `field` | 約分しない積 |

### 2.3 S2-2（MockRadio．`MT/`）

| test | 種 | assert | 観測 | 捕まえる故障 |
|---|---|---|---|---|
| `s2_x1_an_x3xx_loopback_at_one_rate_is_unchanged` | pin | x3xx 自己 loopback，同じ rate，同じ周波数，`delay_ns = 0` で，受信の code が A 木と bit 同一．行は `full` | `received`，節 | 素通しが効かない |
| `s2_x2_an_offset_inside_the_band_goes_through_the_kernel` | red | 同じ配置で受信を 0.3·rate ずらし（sc16 で差が見える大きさ．1 kHz では 1 LSB 未満：Neon m2），`delay_ns` を送信の分数 sample（例 500 ns）にする．行は `full`．受信の値が R-K（test の中で同じ入力から計算）と code の 1 LSB の内で合い，ZOH の A 木の値と 10 LSB 以上違う．A 木では行がなく落ちる | `received`，節 | Mock が `ZeroOrderHold` を渡す（S2-22） |
| `s2_x3_an_out_of_band_offset_is_stopped` | red | 同じ rate で 0.8·rate ずらす（KL-17 の例）．A 木では全振幅で聞こえる（red）．B 木では阻止量 ≥ Q1 の値．M = 10 の x3xx では `shrunk`（`4500/1`）の行と，測った減衰（KL-17 の数字の出所） | `received`，節 | 核が効かない |
| `s2_x4_windows_are_written_once` | compile | 多くの block の後も，行の数は path の数．arm の直後は `[]`，最初の publish の後に行がある．一度も publish しない受信は `[]` のまま．節の名は十一個 | 節 | publish ごとに足す（S2-23），arm で書く |
| `ch_09_s2_a_window_at_the_budget_in_either_order` | compile | 前提の assert：受信が非空，予約は成功，境の marker は非零，二つの burst の周波数が違い，受信はどちらも門の中．各場面で stepping の順を入れ替えて bit 同一．**場面**：(a) brief §3 #11b．`ideal`，受信 1.001 MS/s，送信 1 MS/s，`delay_ns` で `W = B`．round `V = 1 001 000` で，lead 0 で start = `V` の burst を予約し，同じ round に Stop も置く．(b) #11c．送信 3 MS/s で start ∈ (`V`, `V + 1`)．(c) 送信の radio に記録する `Probe`（`own: true`．`radiate` が呼ばれた `rf.at()` を tag ごとに記録する）を付け，各 round の後で，記録した label の瞬間（`at − τ_c`）がどれも `< V` であることと，右端の点（`V − T_c` 以上）まで読んだことを assert | `received`，`Probe` の記録 | 予算を超える窓，`n_hi + 1`（S2-06），min の誤り |
| `ch_09_s2_a_front_end_reads_only_settled_lo` | compile | RF 前段の radio（`front_end.rs` の偽の mixer）．LO の burst が round `V` で始まり，順を入れ替えて bit 同一．行は次のとおり．LO 200 MS/s，IQ 1 MS/s なら `zoh`．LO 10 MS/s なら `shrunk`（`4500/1`）．**LO を IQ と同じ rate にすると `full`**（`45 ≥ h`．v1 の「shrunk」は誤り：Astra M4，Neon M3） | `received`，節 | 予算の min を port だけで取る（S2-01） |
| `ch_12_s2_a_marker_the_next_window_reads_is_kept` | compile | `segments.rs` の pin の双子．`ideal`，`delay_ns = 2 500`（`W = B = 2 500`．`T_c` の倍数でないので素通しにならない：Neon M1 (a)），送受 1 MS/s，同じ周波数．各 block の終わりに短い marker の burst（3 sample）を置き，次の block の窓の左端だけがそれを読むようにする．marker の直後に tune と gain を変える．assert は次の四つ．(1) pin なしと pin ありで受信が bit 同一．(2) marker を**読む直前の block** の release の直後に，marker の segment と，変更前の tune と gain の timeline が残っている．marker を**読む block** の release の後の step で segment は消え，timeline は fold される（`retained()`．Neon M1 (b)）．(3) 前提：この Run で retire が起きた（segment の数が減った）．(4) **cold ring**：同じ radio の二つ目の受信 channel（`rx_channel 1`）に，同じ送信 channel からの二つ目の coupling を置く．その stream を，marker を読む block の最初の sample で `start_rx` して始める．path ごとの ring はその path の最初の `sum` で空から作られるので，この path は marker を live の `TxPlan` から読むしかない．その受信が非零で，pin の双子と bit 同一であることを assert．選んだ理由：MT から Medium の中身に触れずに作れる（`start_rx` と coupling だけ）．Neon の「窓 2 の前段で `hear(f, 2)` から作り直させる」案は，前段の窓と ring の規則の両方に頼り，前段の保持（`W + e_c`）も混ざる | `received`，`retained()` | horizon の `⌈W⌉` の欠落（S2-15）．ring が値を隠す欠陥 |
| `ch_12_s2_a_front_end_at_its_full_window` | compile | RF 前段の radio（`Probe` の `reads` で `tx(c, W_fe)`，`hears` で `W_fe`．どちらも最大）と，`W_p > 0` の path．pin の双子と bit 同一．retire が起きた（segment の数が減った）．残っている最古の label が `W_p + W_fe + e_c` の式と合う | `received`，`retained()` | `W_p` と前段の窓の足し算の誤り |
| `s2_x5_a_run_that_ends_inside_a_block` | compile | `W > 0` で，Spec の Stop を block の途中に置く（orderly Stop）と，`end_session`．最後の部分 block の値が R-T の双子と同じ．cleanup failure は 0 | `received`，終わり | 前提「Run は block の境で終わる」（c 処分 K2） |
| `s2_x6_restart_and_overflow_keep_the_window_exact` | compile | RM-25 の再開（新しい origin）と overflow の後も，値が R-T と同じ．`windows` の行は変わらない．RF 前段の受信の `hear` の floor の assert が通る（debug） | `received`，節 | 新しい origin で窓の端がずれる |
| `s2_x7_two_receive_channels_and_two_readers` | compile | 二つの受信 channel，二つの読む radio，stepping の順の入れ替えで bit 同一 | `received` | ring の交互，読む radio の共有 |

- **拒否の腕の `debug_assert!`**（brief §1.11 の 3）：新しい test は作らない．S2-2 の A 木と B 木の全 suite（debug）が落ちないことで，その腕に届かないことを観測する．その腕に mutation の行は作らない．
- **`i144_l1_a_receive_path_delay_keeps_the_marker_the_next_block_still_reads`**（`M/lib.rs:4009`）：rx の遅延を環境から渡す形に直し，assert は変えない．

### 2.4 例と Python

- 新しい test は作らない．`A/tests/lab.rs` の像と LO 漏れ，`python/tests` の smoke は §4 の直しに入る．`cfo_estimate.py` の smoke の許容が成り立つことを，B 木で確かめる．

## 3. step 0 から渡された test（設計 §18 :660，:671 の S2 の行）

| 項目 | test |
|---|---|
| 点ごとに成分の数が違う list | `s2_c1` |
| 素通しの成分と核の成分が同じ点 | `s2_p2` |
| 予算 0.225，0.999，1.0，1.001·`T_c` | `s2_b2`，`s2_k0_window_by_hand` |
| 窓の中の burst の境 | `s2_c2`，`ch_09_s2_a_window_at_the_budget_in_either_order` |
| 上限のある memo cache を loopback に通し，同じ瞬間を違う周波数で引く | `s2_m5` |
| bench を最初に | S2-0 |
| `ch_09_*` を予算ちょうど，同じ round の Stop で | `ch_09_s2_a_window_at_the_budget_in_either_order`，`s2_f1` |
| `ch_12_*` を `W_p > 0` で | `s2_r1`，`s2_r2`，`s2_r3`，`ch_12_s2_a_marker_the_next_window_reads_is_kept`，`ch_12_s2_a_front_end_at_its_full_window` |
| RF 前段：窓の各点の `radiate`，min の予算，LO が IQ より高い rate の縮みと ZOH | `s2_c1`，`s2_m7`，`s2_f1`，`ch_09_s2_a_front_end_reads_only_settled_lo` |
| （S1b D23）`RxGrid.delay_samples` を最初の予算の test で | `s2_b1` |

## 4. 変わる既存の test

- **手順**：S2-2 の実装者が，A 木（S2-1）と B 木を別の target dir で全 suite（`cargo test --workspace` と `python/tests`）回し，落ちた test を一覧にする．一つずつ，(a) 独立な式（R-K の値か手計算）か，(b) setup を brief §5 の「変わらない」条件の中へ戻すか，どちらで直したかを書く．assert は弱めない（許容を広げるときは，理由と新しい値の出所を書く）．diff で確かめる．
- **S2-1 で変わるもの**：join の引数だけ．
  - 機械的な置き換えの先：`ST/` の 84 か所，`S/stage.rs`，`M/channel.rs`，`M/lib.rs`，`A/tests/lab.rs`．
  - 値は変わらない（全部 `ZeroOrderHold`）．一つでも変われば S2-1 の欠陥．
- **S2-2 で分かっているもの**：`MT/mock_radio.rs:755-756`（節の名），`M/lib.rs:4046-4048`（`i144_l1_*`），`segments.rs` の golden hash のうち (b) に当たらないもの，`Probe` の n 回目の引き金と呼び出しの数の assert（brief §5．bit が同じでも数が変わる）．

## 5. mutation

### 5.1 付け直し

- brief §8 の「崩れうる」anchor（helper にまとめる時の C-07 と C-97）．
- 手順：S2-1 の実装者は `rules.py --base 82ed0401` で一度を確かめ，崩れた行を報告する．orchestrator が付け直し，`remote_mutate.py` で流し直す．

### 5.2 新しい行（`S2-01`〜`S2-30`．S2-10 は取り下げ．brief §8 の表．一つの行に filter は一つ）

| 行 | filter |
|---|---|
| S2-01 | `s2_w1` |
| S2-02 | `s2_b1` |
| S2-03，S2-04，S2-05 | `s2_b2` |
| S2-06，S2-07，S2-25 | `s2_k2` |
| S2-08，S2-09 | `s2_p1` |
| S2-11，S2-12 | `s2_k1` |
| S2-13 | `s2_k5` |
| S2-14 | `s2_k0_overlap_and_kernel_by_hand` |
| S2-15，S2-16，S2-30 | `s2_r1` |
| S2-17 | `s2_d1` |
| S2-18 | `s2_m2` |
| S2-19 | `s2_m6` |
| S2-20 | `s2_m7` |
| S2-21，S2-28 | `s2_w1` |
| S2-22 | `s2_x2` |
| S2-23 | `s2_x4` |
| S2-24 | `s2_p2` |
| S2-26 | `s2_k7` |
| S2-27 | `s2_r3` |
| S2-29 | `s2_n1` |

- `s2_k0_*` は in-crate の test なので，filter は `ezsdr-sim` の lib の test にする．
- 各行は入れる前に，`old` が一度だけ一致すること，`new` が compile すること（型の決まらない literal を避ける：S1B-11 の型）を確かめる．
- **red を先に示す**：Sonnet は B 木で行を手で当てた写し（`/tmp`，`.git` と `.cargo` を消す）を作り，名指した assert で落ちることを行を引いて示す．orchestrator が `remote_mutate.py` で確かめる．

### 5.3 足さないもの

- `debug_assert!` だけの道：宣言の食い違い，計算できない窓，拒否の腕．
- 性質の test が塞ぐ `S` の小ささ（release の分岐はなく，latch は `s2_n1` が殺す）．
- bench（`#[ignore]`）．
- 等価な S2-10．

## 6. gate

- `rules.py` は各 sub-step の終わりにだけ走らせる．
- 着地の前に `gate.py --mutation all --base 82ed0401` を流す．
- `python/tests` は B 木の server で動かす（木ごとの target dir）．

## 7. 削ったもの

- 核の重みの表（多相の前計算）と，`r` ごとの `S` の cache：速さは S2-0 と S2-2 の測定の後に決める．
- RF 前段のない path を束で読む口（`Transmitter` の span）．
- Python の新しい test．
- 拒否の腕に届かせる新しい seam．

## 8. 指摘ごとの直し場所

| 指摘 | 直した所 |
|---|---|
| Astra B1＝Neon B1（`S` の下限） | §1 R-K（`L_p` 全体の `S`），`s2_k0_the_normalizer_is_bounded`（手計算の点と性質．INFERRED），`s2_k7`（v1 の反例），`s2_k1` の開始の端の下限，S2-26 |
| Astra B2＝Neon M3＝Neon M5 前半（CH-9） | `ch_09_s2_a_window_at_the_budget_in_either_order`（異 rate と分数周期，前提の assert，`Probe` の記録で `< V` と右端），`s2_f1`（Medium 側の `asked`），`ch_09_s2_a_front_end_reads_only_settled_lo`（同 rate は `full`，10 MS/s が `shrunk`），§2.3 の拒否の腕の注 |
| Neon B2 と Astra M1（`W` の式，溢れ，ZOH の値） | `s2_k0_window_by_hand`（exact な値，`1000/3`，obligation の端），`s2_k0_edges_by_hand`，`s2_b2`，`s2_r1`（`⌈W⌉`），`s2_w1`（`0/1`），S2-04，S2-28，S2-30 |
| Astra M2（保持） | `ch_12_s2_a_marker_the_next_window_reads_is_kept`，`ch_12_s2_a_front_end_at_its_full_window` |
| Astra M3＝Neon M1（ring と `hear`，cache） | `s2_m5`（二回目 0 回，作り直しの後の memo），`s2_m7`（回数と大きさ），`s2_r3`，S2-27 |
| Astra M4＝Neon M5 後半（数値） | §2.1 の周波数応答の定義，`s2_k0_the_full_kernel_passes_and_stops`，`ch_09_s2_a_front_end_reads_only_settled_lo` の `full` |
| Astra M5（lifecycle） | `s2_d1`，`s2_d2`，`s2_r2`，`s2_r3`，§2.3 の `i144_l1_*`，§4 |
| Neon M2（節の数，anchor） | `s2_x4`（十一個），§4，§5.1 |
| Astra M6＝Neon M4（mutation と参照の空振り） | S2-10 取り下げ（§5.3），`s2_p1` (c)，S2-14 を純関数に，`s2_m2` の回数，`s2_k6`（和の順），`s2_b1` の数値，R-K と `s2_k5` の役割（§1） |
| Neon m1，m2，m3 | `s2_m7` (e)，`s2_x2`，`s2_d2` |
| 処分の決定 1 と 2 | §1 R-K，§2.1，`s2_k7`，`s2_n1`，`s2_k0_window_by_hand` |
| 再確認 Neon M1＝Opus m5（marker の test） | `ch_12_s2_a_marker_the_next_window_reads_is_kept`（2 500 ns，読む直前と読む block，二つ目の受信 channel の cold ring） |
| 再確認 Neon M2＝Opus m1 | `s2_n1`（配置，部分和，前提の assert） |
| 再確認 Opus m3＝Neon m2，Neon m1，Opus m4，Opus m6 | `s2_m7` (d)，`s2_k7` の空の窓，R-K の clamp，`s2_k2` の新しい `Medium` |


## S2-0 の後の直し（orchestrator，2026-12-21．Neon S2-0 review m1）
- §2.1 の周波数のずれ（offset）の阻止域は `|ν+Δ| ≥ 0.6ρ` **かつ `|ν| ≤ 0.4`**（送信の Nyquist の近くは周期 1 で核の端に折り返り，どの候補も約 6 dB になる）．`s2_k0_the_full_kernel_passes_and_stops` はこの定義で書く．
- 核の既定は owner の Q1：h = 16，Blackman，K_max なし．
