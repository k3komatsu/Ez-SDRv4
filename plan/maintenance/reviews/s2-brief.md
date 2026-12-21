# S2 の brief：帯域制限の核 — v2

- **段**：plan 36 の S2．設計は `plan/maintenance/36-sim-impairments.md` の §6.2（:196-216），§8.5，§8.6，§8.9 の 7・8・12，§11（:494-503），§18 の S2 の行（:629），brief へ回した test（:660，:671）．owner の決定は Q1（折り返しは一時の Ceiling），P6＋P7（門は帯域の重なり．限界は Manifest に出し，黙って縮めない．遅延を足して核を完全にしない），Q2（凍結前の bit の変化は受ける）．処分は `36-dispositions.md` の A-B3，O-8，O-9，O-26，§3 S2 と，S1b 処分 D23．
- **v2 の元**：plan review（`plan-astra.md`，`plan-neon.md`．ともに FAIL）と，orchestrator の処分 `dispositions.md`．処分の決定は二つ．(1) 正規化の和は送信の格子の全整数点で取り，寄与と `radiate` は `n ≥ 0` だけにする．(2) `W_p` は設計どおり exact な有理数で持ち，算術は溢れない形にする．ZOH の `window_ticks` は 0．指摘ごとの直し場所は §11．v1 は `brief.v1.md` に残した．
- **risky**：はい．触るのは，確定（CH-9 の先読みの予算），保持（CH-12 の horizon を窓の分だけ下げる），Medium に入る状態（窓の cache と path ごとの ring），Medium の評価の道（ZOH，素通し，核の三つ），新しい評価の失敗（§1.6）．
- **土台**：`main` `82ed0401`．`d096f343` との差は `plan/phase8c/02-rx-replay.md` の文書だけなので，code の行番号は `d096f343` と同じ．build と test は走らせていない（Opus が読むだけで書いた．2026-12-21）．
- **略号**：
  - `S/`＝`crates/ezsdr-sim/src/`，`ST/`＝`crates/ezsdr-sim/tests/`
  - `M/`＝`crates/ezsdr-mock-radio/src/`，`MT/`＝`crates/ezsdr-mock-radio/tests/`
  - `R/`＝`crates/ezsdr-radio/src/`，`K/`＝`crates/ezsdr-kernel/src/`，`A/`＝`crates/ezsdr-acceptance/`
  - 設計＝`36-sim-impairments.md`，11＝`design/11-simulation-channel.md`，09＝`design/09-mock-radio.md`，T＝同じ dir の `test-plan.md`
- **先に潰す欠陥の型**：
  - 失敗を値に潰す．`mech:failure-collapsed-into-value` は 9 回で design note 済み（`plan/maintenance/failure-mechanisms.md:13`）．S2 の失敗の道は，どれも §6 で行き先を名指す．
  - 有理数の溢れ．
  - 空振りの test．
  - compile しない mutation 行と，等価な mutation 行．
  - anchor の二重一致と破損．
  - 文書と code の食い違い．
  - 前提の誤り．v1 では次の三つだった．`n ≥ 0` での正規化，CH-9 の拒否の道，ring と `hear` の矛盾．

## 1. 何をするか

### 1.1 窓と予算（規範の式．ここと CH-15，R-K，test で同じ一本）

- **記号**：
  - 送信 channel `c` の `TxGrid { origin o_c, period T_c, delay_samples D_c }`（`S/channel.rs:251`）．
  - 受信の `RxGrid { period T_r, delay_samples D_rx }`（`:263`）．
  - path の遅延 `τ_p = delay_ticks`（整数 tick．`:372`）．
  - `τ_c = D_c·T_c`，`τ_rx = D_rx·T_r`．
  - port は `p.tx_channel`．
- **予算** `B_p = min_c τ_c + τ_p + τ_rx`（exact な有理数）．`min` の範囲は次のとおり（設計 §6.2，処分 O-9）．
  - 送信の radio に RF 前段があるとき：その radio の，`grid(c)` が `Some` の送信 channel すべて．
  - ないとき：port だけ．
- **完全な半幅** `H_p = h·max(T_c, T_r)`．`T_c` は port の周期．`h` は S2-0 の後に決める整数（仮に 16．`1 ≤ h ≤ 64`）．
- **窓** `W_p = min(H_p, B_p)`（exact）．
  - **ZOH** になるのは `W_p < T_c` のとき．`H_p ≥ T_c` なので `B_p < T_c` と同じ．このときは今の道を通り，`window_ticks = 0`，horizon から引く量も 0．
  - `W_p ≥ T_c` のときは核を使う．`H_p ≤ B_p` なら **Full**（`W_p = H_p`），それ以外は **Shrunk**（`W_p = B_p`）．
  - 例：`T_c = 1000/3`，`D_c = 1`，`τ_p = τ_rx = 0` なら `B_p = T_c` で Shrunk（窓は `1000/3`）．`τ_p = 333`，`D_c = 0` なら `B_p < T_c` で ZOH．v1 の整数 tick の崖（333 で ZOH に落ちる）はなくなる．
- **窓の点**（全整数点）：`L_p(a) = { n ∈ ℤ : |x − s_n| ≤ W_p }`．`x = a − τ_p`，`s_n = o_c + n·T_c`．端を含み，exact に判定する．
- **寄与を足す点**：`N_p(a) = L_p(a) ∩ { n ≥ 0 }`．
- **受信 grid**：受信は join で grid を宣言する（§1.7）．`Receive::ZeroOrderHold` で join した受信への path は，全部 ZOH．
- 送信 grid が `None` の port の path は，今どおり何も聞こえない（`S/channel.rs:585-587`）．

### 1.2 算術（溢れない形．演算ごとの上限）

CH-8 の producer obligation（`11:90`）は次のとおり．
- grid の origin は整数 tick．
- 周期の分母は ≤ 2^30（TM-3 で分子は ≤ 2^31）．
- 瞬間は `|·| ≤ 2^63`．

これに一項を足す：**`delay_samples ≤ 2^32`**．MockRadio は次の値で満たす（VERIFIED）．
- `sim.radios` の表は ≤ 65 535（`S/radios.rs:22`）．
- x3xx は送信 45，受信 0（`R/x3xx.rs:213-215`）．
- `ideal` は 0．

型が `u64` なので，obligation で縛る．

| 演算 | 形 | 上限 |
|---|---|---|
| `τ_c` | `RootInstant { num: D·T.num, den: T.den }` | num ≤ 2^63 |
| `min_c τ_c`，`min(H, B)`，`W < T_c`，`H ≤ B` | `RootInstant::cmp`（`S/channel.rs:185-210`．商を比べた後，連分数で比べる） | 溢れない（積を作らない） |
| `B` | 共通分母 `den(T*)·den(T_r)` ≤ 2^60 の上で三項の和を i128 で計算し，最後に約分する | 項は < 2^93, 2^123, 2^93．和は < 2^124 |
| `H` | `h·T` | num < 2^37 |
| 端の候補 `n` の `s_n − x` | `x` は約分した `a − τ_p`（分母 ≤ 2^30：`a` は受信 grid の点）．`s_n` は今の `arrival_instant(n, o_c, T_c, 0)`（分母 ≤ 2^30）．差は共通分母 ≤ 2^60 | 途中の積も含めて < 2^125 |
| 端の判定 `\|s_n − x\| ≤ W` | `cmp` | 溢れない |
| horizon の `⌈W⌉` | `num.div_euclid(den)` に，割り切れなければ 1 を足す．`τ_p + ⌈W⌉` は i128 で計算し，その後は今の `checked_mul(floor.den)` を通す | `⌈W⌉ < 2^65`．積の溢れは今どおり `Unknown` |
| 核の f64 | `r = (x − s_q)/T_c`，`W_u = W/T_c`．num と den を **f64 にしてから**割る | exact でなくてよい |

- **計算できないとき**：obligation を破った入力では，上の checked 演算が `None` を返す．この場合，`window_of` は path を「計算できない」として cache する．三つの読み手は同じ結果を見る．
  - `field`：その path は聞こえない（CH-4 の既存の規則 `11:73` と同じ）．
  - `horizon`：`Unknown`（捨てない側）．
  - `windows`：行を書かない．
  - debug では `CH-15: …` の assert で止める．
  - CH-9 の側から見ても（何も読まない），CH-12 の側から見ても（何も捨てない）安全な側に倒れる．
- **規範の値は一つ**：`field`，`horizon`，`windows` は同じ cache（§1.7）を読む．

### 1.3 窓の端（exact）

1. `q = point_of(x, grid)` を求める．今の関数そのままで，S1B-15 と S1B-40 の anchor を保つ．
2. `d = x − s_q` を exact に作る（`0 ≤ d < T_c`）．
3. f64 で端を見積もる：`n̂_hi = q + ⌊(W + d)/T_c⌋_f64`，`n̂_lo = q − ⌊(W − d)/T_c⌋_f64`．
4. 候補ごとに `|s_n − x| ≤ W` を `cmp` で確かめ，±1 ずつ直す．端ごとに「中の点で真，一つ外の点で偽」になるまで続ける．比べるのは端ごとに 2 回以上．
- 中の点は単調なので比べない．
- `L_p(a)` の下の端は `n̂_lo`（負でもよい）で，正規化に使う．`N_p(a)` の下の端は `max(n_lo, 0)`．
- `u_n = (q − n) + r`（tx 周期の単位で `x − s_n`）．`r = d/T_c` は一回だけ f64 にする．大きな `a − t_n` を f64 で引かない．

### 1.4 核の値と正規化

- tx 周期の単位で書く．
  - `Δ = (f − f_r)·T_c/R`，`ρ = T_c/T_r`．
  - 重なり：`lo = max(Δ − ½, −ρ/2)`，`hi = min(Δ + ½, ρ/2)`，`b = max(hi − lo, 0)`，`c = (lo + hi)/2`．
  - 原型の核 `g_Δ(u) = b·e^{j2πcu}·sinc(bu)`（`sinc(0) = 1`）．
  - 窓 `w(u/W_u)` は `[−1, 1]` で非負，その外では 0．`h` と `w` は Q1 で決める．
  - exact の判定（§1.3）で窓に入れた点では `w(clamp(u/W_u, −1, 1))` を使う．f64 の `u/W_u` が 1 をわずかに超えても，Kaiser の端の重み（約 `1/I0(β)`）を 0 にしない（Opus m4）．R-K も同じにする．
- **成分の帯域は port の rate とみなす**（KL-63 (7)．処分 O-26 を決定にする）．
- **正規化（決定 1）**：`S = Σ_{n ∈ L_p(a)} b_0·sinc(b_0·u_n)·w(u_n/W_u)`．`b_0 = min(1, ρ)` で，`Δ = 0` の原型の重みの和を**全整数点**で取る．`S` は `ρ`，`W_u`，`r` だけで決まり，送信の開始や burst の有無によらない．重みは `κ_n = g_Δ(u_n)·w(u_n/W_u) / S`．
- **寄与**：`g_p·(v·e^{j2πψ_n})·κ_n` を `n ∈ N_p(a)` で足す．`ψ_n` は今の `cycles`（`:731`）．`n < 0` は存在しない sample なので無音で，寄与はなく，`radiate` も呼ばない．
- **開始の端の応答**：格子の始め（`n = 0`）と burst の始め（segment のない点は成分が空）では，受信は核の形のままの立ち上がりになる．`s_0 + τ_p` より最大 `W_p` 前から前ぶれの ringing が出る．
  - これは帯域制限した信号を「`n < 0` で 0」とみなした応答で，物理として正しい．群遅延 0 の核の先読みは測った遅延の中から出す（設計 §6.2「Q8 との関係」）．
  - 窓は予算の中なので，確定は破らない．
- **`S` の下限**：全整数点では，`W_u ≥ 1` なら窓に `r` と `r − 1` の二点が必ず入る．
  - 最小は `ρ = 1`，`W_u = 1`，`r = ½` で，`S = 2·sinc(½)·w(½/1)` になる（Hann なら `4/π·½ = 0.6366`）．
  - orchestrator 側の python の sweep（`ρ` ∈ [10⁻³, 10]，`W_u` ∈ [1, 16·max(1, 1/ρ)]，`r` は 200 点）で，`S/b_0` の最小は次のとおりで，どれもこの点だった：Hann 0.6366，Blackman 0.4329，Kaiser β=6 0.6149，β=8 0.4698，β=10 0.3591．Neon の検算と一致する．
  - 有限個の sweep なので **INFERRED**．性質の test（T の `s2_k0_the_normalizer_is_bounded`）で pin し，手計算の点 `S = 2·sinc(½)·w(½)` を横に置く．
  - 窓が決まったら `S_MIN` を「sweep の最小 × 0.9」に置く．
  - v1 の反例は全整数点では起きない：Hann の `x = o_c − T_c`，`W_u = 1` で `S = 0`．`x = o_c − 1.5T_c`，`W_u = 2` で負の `S`．Neon の `x = −10 000`．
- release で `S` の値を直接は確かめない．`S` が 0 や NaN になれば重みが非有限になり，§1.6 の latch が捕まえる．小さすぎる正の `S` は性質の test が塞ぐ．

### 1.5 三つの道，和の順，code の形（anchor を壊さない）

- **ZOH**（`W_p < T_c`，または `ZeroOrderHold` の受信）：今の `sum` の本体（`S/channel.rs:579-628`）をそのまま通す．**bit 同一**（pin）．
- **素通し**（成分ごと）：次の三つがそろうとき，その成分は `n = q` の点だけで今の `add_component` を重みなしで呼ぶ．ほかの点では何も足さない（`+0.0` も足さない）．
  - `f == f_r`（IEEE の `==`．`±0` は等しいとみなす．値は同じ `f` と `f_r` の `add_component` なので，ZOH と bit 同一）．
  - `T_c == T_r`（`Rational` の等号）．
  - `d == 0`．
- **核**：`add_component` の門（S1B-1〜3 の一か所）を通った成分にだけ重みを掛ける．
  - 形：`add_component` に「門の後で呼ぶ重みの closure」を足す．`None` なら今の式のまま（ZOH と素通し）．
  - 重みを掛けるのは回転の後，gain の前．`(1, 0)` を掛けて「重みなし」にしない（`−0.0` の bit が変わる）．
- **和の順**（規範）：path は文書の順，path の中は `n` の昇順，点の中は成分の list の順．素通しの成分も核の成分も，同じ順の中で足す．
- 点ごとに成分の数が違ってよい．点をまたいで，list の位置で成分を結ばない．
- **anchor を一か所に保つ**（Neon M2）：
  - `radiate` の呼び出し `at: s_m }, &mut out);`（C-06，C-60．変数名は `s_m` のまま），`out.clear();`（C-10），有限の tone の検査（C-16），`if was_finite && !finite(&total) {`（C-97），`if m < 0 {…}`（C-07．ZOH の枝）は，「点 `n` の成分の list を作る」helper 一つと，成分を足す loop 一つにまとめる．ZOH と核の二つの枝に同じ文を書かない．
  - `window_of` では `let Some(tx_grid) = tx.grid(tx_channel) else { continue; };`（S1B-13，S1B-14）と同じ文を書かない．
  - `sum` と `gather` の signature と，`hear` の中の `let (re, im) = self.sum(sources, f, a, root_hz);`（C-19），`let Gathered { sources, root_hz, .. } = self.medium.gather(…);`（C-59）は変えない．
  - horizon の `floor.num.checked_sub(delay)`（I144-02）は変えない．その前で `delay` に `⌈W⌉` を足した i128 を入れる．

### 1.6 評価の新しい失敗（決定 1 の「release でも黙って通さない」）

- **条件**：核の道で成分を足す前は和が有限で，足した後に有限でない．原因は，非有限の重み（`S` が 0 や NaN）か，巨大な値の溢れ．
- **形**：C-97 と同じ「足した直後」の latch．置き場所は §1.5 の一つの loop．
  - RF 前段の radio の path なら，今の C-97 の文で RF 前段を名指す．
  - RF 前段のない path は名指せる entry がない．`Evaluation` に path を名指す `fail_path` を足し，次の文を latch に入れる：`sim.channel.couplings[<i>] (<tx> -> <rx>) gave a band-limited sum that is not finite at <at> (CH-15)`．
  - Mock は今どおり `MR-45: <reason>` で reader の step を失敗にし，Run は `Failed { KC-30: <reader>: MR-45: … }` で終わる（`M/lib.rs:996-1001`，`09:270`）．
- **届くか**：偽の transmitter で届く（T の `s2_n1`）．配置は，周期 1000 tick の格子，値はどの点も `f64::MAX`，`W_u = 2`，`r = ½`，開始の端（`n = −1` は `S` にだけ入る）．Hann なら `κ = (0.5303, 0.5303, −0.0303)`（`n = 0, 1, 2`）で，`n = 1` を足した部分和が `1.0607·f64::MAX` になり inf になる．Kaiser β=8 でも `1.0362·f64::MAX`．各項は有限で，ZOH の双子の値（`f64::MAX`）も有限．`Fixed`（周期 1 tick）では `r = 0` で中心以外の重みが 0 になり溢れない（v2 の誤り：Opus m1，Neon M2）．ZOH の道と前段のない今の Run は変えない．MockRadio の前段のない path では届かない（INFERRED：上限の積．(3) が INFERRED の `S_MIN` に頼る）．根拠は次の三つ．(1) segment の値は段の後に f32 へ丸めた有限値で，非有限は MR-44 の失敗になる（`M/lib.rs:255-276`）．(2) 送信の gain は `ideal` で ±200 dB（`R/channels.rs:875`），coupling の gain は ±400 dB（`S/channel.rs:85`）．(3) 重みは `|κ| ≤ b/(b_0·S_MIN) ≤ 1/S_MIN`（`b ≤ b_0`）．一成分は ≤ 3.4e38·1e10·1e20·2.2 ≈ 7.5e68 で，点の数（≤ 65 281）と path の数を掛けても f64 の上限 1.8e308 に遠い．RF 前段の成分は利用者の値で上限がないが，それは C-97 の道で，前段のある Run は MR-44 の印が立つ．
- **前段のない Run での止まり方**：MR-44 の印は前段のある Run でしか立たない（`M/lib.rs:983-986`）．だから，もし届けば，その後の Stop の `advance` が同じ block を出し直して，もう一度失敗しうる（C の処分の型）．上の上限で Mock からは届かないので，code は足さない．
- **利用者に見える文**：MR-45 の「a Run without a front end is unchanged」（`09:271`）に一文が足りなくなる．**新しい失敗の文なので owner に見せる**（§4，§10 の後の注）．

### 1.7 受信の宣言と窓の cache（処分 3：join で渡す）

- **join の新しい引数**：`Medium::join(…, transmitter, receive: Receive)` と `join_with_front_end(…, transmitter, front_end, receive)`．
  - `pub enum Receive { Grids(Vec<Option<RxGrid>>), ZeroOrderHold }`．
  - `Grids` は論理受信 channel ごとの grid で，stream のない channel は `None`．
  - `ZeroOrderHold` は「この受信への path は帯域を制限しない」と明示する．
- **呼び手と渡すもの**（VERIFIED：Medium の join を呼ぶのはこの五か所だけ）：
  - `M/lib.rs:3423` と `:3425`：S2-1 では `ZeroOrderHold`，S2-2 で `Grids`．
  - `S/stage.rs:401` と `:403`（`check_front_end`．本番の code）：`ZeroOrderHold`．check の document は delay が全部 0 で，予算 0 なのでどちらでも同じ（Neon m3 が確かめた）．
  - `M/channel.rs:782-783`（test）：`ZeroOrderHold`．
  - `A/tests/lab.rs`（2 か所）：`ZeroOrderHold`．
  - `ST/sim_channel.rs`（84 か所）：`Receive::ZeroOrderHold` を各 call にそのまま書く．一語の variant なので helper は作らない（処分 3 の「共通の helper」の代わり．明示であることは同じ）．
- **期間**：宣言は join の一回だけで，遅い宣言はない．暗黙の「未宣言は ZOH」もない（Astra M5）．`Grids` の長さは受信 channel の数（`rx_max`）．
- **`field` との一致**：`field` の `grid` が宣言と違えば `debug_assert!`（producer の契約違反．CH-12 の floor の assert と同じ形）．release では宣言の値を使う．宣言 `None` の channel への `field` も同じく assert．
- **`window_of(path)`**：Medium の lock の外で `grid` を呼び，lock の下で cache（`State` に path ごとの `Option<Result<Window, ()>>`）へ書く．cache するのは次の場合だけ（Astra M5，Neon M1(c)）．
  - (a) 受信が `ZeroOrderHold`，または宣言で `None` の channel：ZOH．
  - (b) 受信が `Some(grid)` で，**port の `grid` が `Some`** のとき．RF 前段の radio では，`Some` の channel だけで min を取る．
  - (c) §1.2 の「計算できない」．
  - port の `grid` が `None` のときは cache しない（arm の前と stream のない port を区別できないため）．その path は今どおり何も聞こえないので，`W` は使われない．
- **(b) が安定な理由**（VERIFIED）：
  - arm は radio のすべての送信 stream の channel に `clock` を一つの call の中で入れる（`M/lib.rs:3490-3506`）．admit は同じ clock だけを入れ（`M/channel.rs:127-130` の assert），`grid` は arm の後 Run の終わりまで `Some`（CH-8）．
  - Kernel は全 fragment を prepare した後で全部を arm し，それから step に入る（`K/coordinator/pipeline.rs:712-738`）．
  - `W` は周期と遅延だけで決まり，origin によらない．周期は RM-21 で Run の間一定，遅延は prepare で決まる（`M/lib.rs:3389-3412`）．RM-25 の再開で origin が変わっても `W` は同じ．
- `window_of` を呼ぶのは `field`（`sum` の前），`horizon`（lock を取る前），`windows(rx)` の三つの入口すべて（Neon M1(b)）．

### 1.8 horizon（CH-12）

- path ごとに `From(floor) − τ_p − ⌈W_p⌉` を取る．ZOH なら `⌈W_p⌉ = 0`．`delay` の値を変えるだけで，I144-01，02，04 の文は保つ．溢れは今どおり `Unknown`．
- 呼ぶのは送信の radio 自身の `reclaim_tx`（`M/lib.rs:3127-3132`）で，arm の後に呼ぶ．
- `retire`／`fold` の `− (W + e_c)`（C．`M/channel.rs:105-117`）はそのまま足し算で効く．RF 前段の radio は horizon が全 port で共通なので（CH-12），**各 port はその radio の path の中で一番深い窓まで残す**．

### 1.9 使い回しの ring（設計 §11．Astra M3，Neon M1(a)）

- **置き場**：`State` に path ごとの `Ring { lo: n, VecDeque<Vec<Tone>> }`（連続した区間）を置く．点 `n` の list は次のとおりで，周波数によらない．
  - RF 前段があれば `radiate(port, s_n)` の結果．
  - なければ `radiated(port, s_n, 0)` の一成分．
- **借り方**：**`sum` の始めに**，lock の下でその sum の path の ring を取り出し，lock の外で使い，`sum` の終わりに lock の下で戻す．
  - `gather` では取り出さない（`field` の外側の `gather` が取ると，`receive → hear` の内側から見えない）．
  - 自分の RF 前段の `receive` が `hear(f₁)` と `hear(f₂)` を続けて呼んでも，二回目の `sum` は一回目が戻した ring を使う．
  - `sum` は入れ子にならない（`radiate` が受け取るのは `Rf` だけで，`Air` は受け取らない）．
- **更新**：要求の区間 `[req_lo, req_hi] = [max(n_lo, 0), n_hi]` について．
  - `n_hi < 0`（空の窓．`x < o_c − W_p`）：何も読まず，ring に触れずに返す（Neon m1）．
  - ring が空，`req_lo` が ring の下より前，または間が空く：作り直す．
  - それ以外：`req_lo` より前の点を pop し，ring の上より上の点を push する．上の端だけが戻る（`req_hi` < ring の上）場合は作り直さない．
  - `sum` は ring を index で引き，**要求の区間 `req_lo..=req_hi` だけ**を読む．ring 全体は走らない（Opus m3，Neon m2）．
  - 大きさは常に窓の点の数，すなわち `⌊2W_p/T_c⌋ + 1` 以下（Neon m1 の上限．pop が先なので `T_r` の項は要らない）．
- **latch**：`sum` の終わりに latch が `Some` なら ring を戻さずに捨てる．latch した評価で作った list も，latch の後に作った list も ring に残らない（設計 §8.5 (6)）．
- ring は path ごとに持ち，読む radio をまたいで共有しない．同じ port から出る二つの path（C9）は ring を二つ持つ．値は同じで，費用だけが違う．
- `hear(f, k > 0)` は，`req_lo` が ring の下より前に戻る時だけ作り直しになる．`lab.iq_mixer` は `k = 0` だけ（`A/src/lab.rs`）．
- RF 前段のない path にも ring を使うかは S2-0 で決める．既定は「使う」で，道は一つになる．

### 1.10 Manifest の行

- `Medium::windows(rx) -> Vec<PathWindow>`．形は `#[non_exhaustive] pub struct PathWindow { coupling: usize, tx: Ident, tx_channel: u16, rx_channel: u16, window_ticks: RootInstant, kernel: Kernel }`，`enum Kernel { Full, Shrunk, Zoh }`．
  - `window_ticks` は exact な root tick の長さ（瞬間ではない）．ZOH は `0/1`．
  - 行を書くのは，受信 channel が `Some(grid)` で宣言され，port の `grid` が `Some` の path だけ．
  - 計算できない path（§1.2）は行なし．
- Mock は新しい節 `ezsdr.radio.mock.windows` を持つ．
  - 作る時は `[]`（ほかの節と同じ：`M/lib.rs:669-678`）．
  - **最初の `publish_rx` で一度**書く．そのときは全 radio が arm 済み．
  - 一度も publish しない受信は `[]` のまま．
  - 文字列の形は §10 Q3．MR-27 の節は十から十一になる．

### 1.11 MockRadio（`M/lib.rs`）

1. prepare：受信 stream の loop（`:3277-3288`）で，channel ごとの `ratio` を残す．`rx_channels`（`:3386-3400`）の後で `Receive::Grids` を作り，`join`（`:3421-3425`）に渡す．grid は `:989` と**違う文**で作る（S1B-19 の anchor を二重に一致させない）．
2. 最初の `publish_rx` で `windows` を書く．`self` に一回の印を置く．
3. MR-15 と MR-24 の拒否の二つの腕（`:2940-2949`，`:2951-2970`）に `debug_assert!(false, "CH-9: …")` を足す．理由は §2 の 1 行目．
4. 既存の文書と test を直す．
   - `M/lib.rs:3226` の doc（「ten」）．
   - `MT/mock_radio.rs:755-756` の節の名の完全一致（十一個に）．
   - `09:194`，`:198`，`:342` の「ten」．
   - `M/lib.rs:4046-4048` の `i144_l1_a_receive_path_delay_keeps_the_marker_the_next_block_still_reads`：prepare の後に `rx_channels[0].path_delay_samples = 5` と書き換えているが，これは宣言と食い違う．環境の `sim.radios` の `rx_delay_samples` で prepare の前に 5 を置く形に直す．
5. ほかは変えない：`field` の呼び方（`:989-996`），`read_floor`，`retire`／`fold`．

## 2. 確かめたこと（task の五項目）

| 項目 | 結論 | 根拠 |
|---|---|---|
| 窓が予算を超えない，超える path は ZOH，Manifest | `W_p ≤ B_p` は exact（§1.1）．`B_p < T_c` なら ZOH で `window_ticks = 0`．行は §1.10．**読む値の確定**：round `V` の受信 label `L < V`（`M/lib.rs:912-917`，`:993-996`，`M/time.rs:30-31`），antenna `a = L − τ_rx`．読む点は `s_n ≤ x + W_p ≤ a − τ_p + B_p = L + min_c τ_c < V + min_c τ_c`，だから **label の瞬間 `s_n − τ_c < V`**（RF 前段の `rf.tx(c, k ≥ 0)` も min が全 stream channel なので同じ）．**round `V` の plan の変更**：(a) 予約：admit は start ≥ now．Replay も同じ `admit` を通る（`:2569-2588`，`:2754`）．held burst は `v_floor(start)` の round で開く（`:3030-3034`，`:3075-3078`）．step は Action を `advance` の前に処理する（`:3702-3709`）．(b) Stop の cut ≥ now（`:1736-1766`，`cut_segments` `:1380`）．(c) device loss：`stop_at(Abort, tick)` の cut は fault の tick 以後（`:3071`）．Mock は fault の tick に起床を置き（`:1236`），Simulation の Kernel は一番早い起床へ進む（`K/coordinator/stepping.rs:418-428`，CH-9 の「every due wakeup」）ので `tick = V`．(d) **拒否の cut**：`emit_tx_until(k, u)` は最後の sample が `≤ u` の block を出す（`:2908-2911`）．その block を tracker か装置が拒めば，`next`（block の最初．`< V` もありうる）で切る（`:2942`，`:2962`）．v1 の「≥ V」は**誤り**（Astra B2，Neon M5）．届くか：装置が拒むのは開いている間の START だけ（`M/device.rs:22-33`）．END はどれも装置を閉じ（`:2977-2979`），END のない終わりもどれも閉じる（`:1504`，`:1778`，`:2946`，`:2966`）．tracker が拒むのは domain の違い，START と `BurstOpen` の不一致，START のない始まりだけ（`K/stream/burst.rs:306-322`）．`:316` の `h.end_time()?` も拒みうるが，`next + len = stop ≤ i64::MAX` なので届かない．Mock は START を `first` のときだけ立て，`first.then_some(open)` を渡し（`:2918`，`:2929`），途中の終わりで `tracker.stop()` を呼ぶ．だから**正常な予約列では届かない**．この拒否の穴は今の ZOH にもある（ZOH が読むのは label < `V − B_p`）．S2 はその範囲を label < `V` まで広げる．S2-2 は二つの腕に `debug_assert!` を置き，MT の全 suite（debug）で届かないことを観測する．拒否の値の道は変えない | (a)(b) VERIFIED．(c) INFERRED（Kernel の起床の規則）．(d) の到達不能は INFERRED．`09:219` は今も「none named」 |
| horizon と保持（KL-19，KL-63 (12)） | 今の 0 が `⌈W_p⌉ ≤ ⌈min(h·max(T_c, T_r), B_p)⌉` になる．`delay_ns` のない x3xx では送信 45 sample（1 channel あたり 360 B）．上限は受信 `h` sample の時間：x3xx の最悪（送信 200 MS/s，受信 約 98 kS/s，M = 2040，`h = 16`）で 163 µs，32 640 sample，**約 255 KiB／channel**（Astra が確かめた）．これは**窓の分の追加だけ**で，ほかに次の三つが重なる．(i) segment は丸ごと残る（今の規則）．(ii) RF 前段の radio の全 port が一番深い窓まで残る（§1.8）．(iii) ring：path ごとに窓の点の数の `Vec<Tone>`．x3xx の最悪で 65 281 点 × 約 72 B ≈ **4.5 MiB／path**（INFERRED）．`ideal` は上限なし（今と同じ） | 式は §1.1，§1.8，§1.9．数字は計算（INFERRED：`h` は S2-0 の後） |
| 点ごとに成分の数が違う list，素通しと核が同じ点，`radiate` の使い回しと memo の上限 | §1.5（(点，成分) の和，素通しは成分ごと），§1.9（ring は `sum` で借り，latch した結果は入れず，大きさは窓の点の数）．利用者の memo cache は CH-14 の doc の規則のまま（`S/frontend.rs:96-99`）．ring があるので memo が当たるのは ring を作り直した後の再訪だけで，T の `s2_m5` はその形で見る | 設計 §8.5，§11 |
| 既存の Run の bit が変わる範囲 | §5 | `R/timeline.rs:417`（origin は比の分子の倍数） |
| 新しい拒否と Manifest の行（EA-16） | 拒否は足さない．**評価の失敗の文が一つ増える**（§1.6．MR-45 の道）．Manifest の節が一つ増える | §4 |

## 3. 操作の列と期待

| # | 列 | 期待 | 印 |
|---|---|---|---|
| 1 | x3xx 自己 loopback，送受同じ rate，同じ周波数，`delay_ns = 0` | 素通しで今と bit 同一．`h ≤ 45` なので行は `full` | VERIFIED（`R/timeline.rs:417`，`R/x3xx.rs:213`） |
| 2 | 同じ配置で，受信を 1 kHz ずらす | 核．帯域内の tone は振幅 1 ± ripple．ただし sc16 では ZOH との差が 1 LSB 未満（Neon m2）なので，T では違いを分数の `delay_ns` と burst の端で見る | INFERRED |
| 3 | 同じ rate で，受信を 0.8·rate ずらす（KL-17 の例） | 今は −0.2·rate に折り返って全振幅で聞こえる．full なら阻止量の分だけ落ちる | INFERRED．S2-0 の後 |
| 4 | 送信 10 MS/s → 受信 1 MS/s（M = 10），x3xx | `W = 45·T_c = 4500`（`shrunk`） | 式 |
| 5 | `ideal`，`delay_ns = 0` | 予算 0 で ZOH．bit 同一，行は `zoh`，`0/1` | VERIFIED（`R/channels.rs:880`） |
| 6 | `ideal`，1 MS/s（`T_c = 1000`），`delay_ns` = 225／999／1000／1001 | `zoh`，`zoh`，`shrunk`（`1000/1`），`shrunk`（`1001/1`） | 式 |
| 6b | 送信 3 MS/s（`T_c = 1000/3`），`D_c = 1`，`τ_p = τ_rx = 0` | `B = T_c` ちょうどで `shrunk`，`1000/3`．`τ_p = 333`，`D_c = 0` なら `zoh` | 式（v1 の崖は消える） |
| 7 | `ideal`，`delay_ns = 0`，同じ rate で `rx_delay_samples = 1` | 予算 `τ_rx = T` で核（D23） | 式 |
| 8 | 窓の中で burst の境（前後で tune が違う） | 点ごとに自分の周波数で門，回転，核を掛ける | 設計 O-8 |
| 9 | RF 前段の radio，LO 200 MS/s，IQ 1 MS/s | `B = 225 + τ_p + 0 < 1000`（受信の遅延は 0：`R/x3xx.rs:215`）で ZOH，行は `zoh` | VERIFIED |
| 9b | 同じで LO 10 MS/s | `B = 4500`，`shrunk`（`4500/1`） | 式 |
| 9c | 同じで LO を IQ と同じ rate | `B = 45 000 ≥ 16 000` で `full`（Astra M4） | 式 |
| 10 | 9 で，LO の burst が round `V` で始まる | 順を入れ替えても bit 同一．RF 前段が読む label はどれも `< V` | §2 |
| 11 | 予算ちょうど，同じ round に Stop | 同上 | §2 |
| 11b | `ideal`（lead 0）．受信 1.001 MS/s（`T_r = 10⁶/1001`），送信 1 MS/s（`T_c = 1000`），`τ_p = W = B`．round `V = 1 001 000` で，start が `V` の burst を予約する（前の burst と違う周波数）．受信の最後の label は `V − 0.999` | 同じ round で開く．順を入れ替えて bit 同一．読む label は `< V` で，窓の右端の点の label は `V − 1000` | VERIFIED（§2 (a)）．数値は Neon M3 から |
| 11c | 送信 3 MS/s（`T_c = 1000/3`）で，start ∈ (`V`, `V + 1`) の burst（`v_floor` が `V`） | 同上 | 同上 |
| 12 | Run を block の途中で終える（orderly Stop，`end_session`） | 最後の部分 block も参照と同じ（c 処分 K2） | INFERRED |
| 13 | 長い Run で送信が retire する（`W > 0`） | pin の双子と bit 同一．次の窓だけが読む marker と，tune／gain の変更が残る | §1.8 |
| 14 | 二つの受信 channel（channel が外側の loop） | ring は path ごと．参照と同じ | §1.9 |
| 15 | `receive` が `hear(f₁)` と `hear(f₂)` を同じ瞬間で引く | 二回目の `radiate` の呼び出しは 0 回．値は参照と同じ | §1.9 |
| 16 | RF 前段が窓の点の一つで失敗する | その点を読む評価はどれも失敗（二度目も）．読む radio ごとに順によらない | §1.9 |
| 17 | RM-25 の再開，overflow の後 | 新しい origin でも窓の端は exact．`W` は同じ | §1.7 |
| 18 | 格子の始め（`x < o_c`）と burst の始め | 全整数点の `S` で有限，正規化は R-K と同じ．前ぶれは核の形 | §1.4 |

- **実機の test**：なし．UHD Provider と FakeDevice は変えない．§59 の parity の test は envelope（時刻と拒否）を比べ，受信の値は比べない（INFERRED．S2-2 の全 suite で確かめる）．

## 4. 新しい拒否，失敗，Manifest（EA-16 と利用者の spec に照らす）

- **拒否は足さない**．縮んだ核と ZOH は Run を止めず，`windows` の行に出る（P7）．
- **新しい評価の失敗の文**が一つ増える（§1.6）：`MR-45: sim.channel.couplings[<i>] (<tx> -> <rx>) gave a band-limited sum that is not finite at <at> (CH-15)`．
  - 道は今の MR-45（`Failed { KC-30: <reader>: MR-45: … }`）．`RunEnded` に新しい理由は作らず，Python の例外も新しくない．
  - 文を見せる相手は owner．
  - 前段のない Run は今まで MR-45 で失敗しなかったので，`09:271` の文を直す．
- 実行中の拒否の道は変わらない．
- 利用者に見えるもの：
  - 受信の値（§5）．
  - Manifest の節 `ezsdr.radio.mock.windows`．
  - 失敗の文．
  - KL-17，KL-19，KL-63 の文．
- 変わらないもの：Python の API，環境の鍵，`schemas/sim/*.json`（`se_12_schema_freeze` は動かない）．
- `Medium::join` の引数は Rust の内部の口で，利用者は触れない．

## 5. 既存の Run の bit が変わる範囲（Q2 の材料）

- **変わらない**：
  - (a) 予算 < 1 送信 sample の path．
  - (b) 素通しの成分．同じ rate，同じ周波数で，格子がそろうとき（同じ rate なら `τ_p` が `T` の倍数でそろう）．
  - (c) `ZeroOrderHold` の受信（`ST/` の偽物すべてと，`check_front_end`）．
  - (d) 雑音の列．
- **変わる**：予算 ≥ 1 送信 sample で，次の (i)〜(iv) のどれかに当たる path．x3xx は予算が常に 45 送信 sample あるので，(i)〜(iv) の Run はすべて変わる．
  - (i) 周波数が違う（門の中）．
  - (ii) rate が違う．
  - (iii) `delay_ns` が送信 sample の倍数でない．
  - (iv) RF 前段の成分が受信の周波数と違う．
- **既存の test**（INFERRED．S2-2 で A 木と B 木の全 suite を回して確定する）：
  - `MT/`：門の中の case を持つ `mr_33_a_receiver_hears_only_its_own_frequency`，`s1b_w*` の shift の case，`front_end.rs` の像と LO 漏れ，`segments.rs` の `ideal` の golden hash（「変更前の木で取った」：`segments.rs:3-5`）のうち (b) に当たらないもの．
  - `A/tests/lab.rs`．
  - `python/examples/env/cfo_estimate.json` と `python/tests` の smoke．
  - `delay_ns > 0` の env：`receiver.json`，`ofdm_ber.json`，`cfo_estimate.json`，`timed_loopback.json` と，`A/tests` の 6 file．
- **値でなく回数と瞬間が変わるもの**：予算 ≥ `T_c` の RF 前段の path は，成分が全部素通しで bit は同じでも，`radiate` を窓の各点で呼ぶ．呼ぶ回数と `rf.at()`（`x` より後の点もある．label はどれも `< V`）が変わる．`S/frontend.rs` に `rf.at()` と antenna の瞬間を結ぶ assert はない（VERIFIED）．`Probe` の「n 回目で失敗する」引き金（`fail_receive`，`panic_radiate`）と呼び出しの数の assert（`MT/mock_channel/front_end.rs` で 23 か所）は，x3xx の前段の test で数がずれうる．S2-2 で一つずつ，ZOH の配置（`delay_ns`，rate）へ戻すか，数を R-K の `N_p` から書き直す．
- **期待値の直し方**（S1b 処分 E8）：(a) 独立な式で直すか，(b) setup を「変わらない」条件の中へ戻すか，test ごとに書く．B 木の出力を写さない．

## 6. 失敗の道（collapse 型の名指し）

| 道 | 行き先 |
|---|---|
| `W_p` と端の算術 | §1.2 の上限の中では溢れない．obligation を破れば「計算できない」で，`field` は聞こえない，`horizon` は `Unknown`，行なし，debug では assert |
| `S` が 0，NaN，または小さすぎる | 0 と NaN は §1.6 の latch（release でも `Err`）．小さすぎる正の値は性質の test（`S/b_0 ≥ S_MIN`） |
| 重なり `b` | `max(hi − lo, 0)`．門の中で `b = 0` なら足さない |
| 核の和の溢れ | §1.6 の latch（前段の radio は C-97，ほかは CH-15 の文） |
| ring に latch した結果 | 戻さずに捨てる（§1.9） |
| `field` の grid と宣言の食い違い，`None` の channel への `field` | `debug_assert!`（producer の契約違反） |
| port の `grid` が `None` | cache しない．聞こえない（今と同じ） |
| 拒否の cut（`next < V`） | §2 の 1 行目．正常な予約列では届かない（INFERRED）．`debug_assert!` |

## 7. sub-step と実装者

| sub-step | 中身 | 実装者 | A 木 → B 木 |
|---|---|---|---|
| **S2-0 bench**（最初．20 行） | `#[ignore]` の test を二つ置く．**(a)** `MT/mock_channel.rs`：x3xx 自己 loopback で受信 1 MS/s，送信 1／10 MS/s．RF 前段なしの場合と，`front_end.rs` の `Probe`（`hear` 二回）の場合で，受信 1 sample あたりの wall ns を測る．**(b)** `S/channel.rs` の `#[cfg(test)] mod`（非公開の `cycles` を呼ぶため）：回転一回（`cycles` と `sin_cos`），候補の核（sinc，窓，`e^{j2πcu}`）一回．**(c)** `M/channel.rs` の `#[cfg(test)] mod`（`:782` の近く．本物の `TxPlan`）：`radiated` 一回．`radiate`（`Probe`）一回の費用は (a) の前段あり・なしの差から出す．release で，`rdev.py` の sim02 で流す．orchestrator は別に，`/tmp` の python3 で候補（`h` ∈ {8, 16, 32}，窓 ∈ {Hann，Blackman，Kaiser β 6／8／10}）の**表**を作る．表の中身：(1) 周波数応答．通過域と阻止域は T §2.1 の定義．**offset**（ρ = 1 で Δ を動かす）と **decimation**（Δ = 0 で ρ ∈ {1, 0.1, 1/2040}）を分ける．(2) 点の数 `K = ⌊2W/T_c⌋ + 1` と受信 1 sample あたりの費用 = `K × (核 + 回転) + 新しい点 × radiated`．x3xx の M ∈ {1, 10, 2040} を入れる．最悪は M = 2040，予算 ≥ `H` で `K = 65 281`．(3) ring の memory（最悪 約 4.5 MiB／path），保持（255 KiB／channel） | DeepSeek（何をどこに書くかが決まっている） | 変わらない（`#[ignore]` だけ） |
| （owner） | 表を見て Q1 を決める．決まるまで S2-1 は始めない | — | — |
| **S2-1 Medium** | `S/channel.rs`：非公開の純関数（窓と予算，端，重なり，核，正規化，sinc，窓の関数．性質と手計算の test は同じ file の `#[cfg(test)] mod` に置く），`Receive`，join の引数（五つの呼び手．Mock は `ZeroOrderHold`），`window_of` と cache，`sum` の三つの道と §1.5 の形，§1.6 の latch，horizon，ring，`PathWindow`，`Kernel`，`windows(rx)`．文書は CH-4，CH-6，CH-8，CH-9，CH-12，CH-14 と新しい CH-15（§9） | Sonnet（lock，cache，確定の判断が実装の中に残る） | `ZeroOrderHold` の受信は今と同じ bit．`Grids` なら核 |
| **S2-2 Mock と文書** | §1.11，Mock の test（T §2.3），既存 test の直し（§5），実装後の費用の再測定（S2-0 の bench を流し直して KL-19 の数字に），KL-17／KL-19／KL-63 の案，09 の MR-27，MR-31，MR-32，MR-45 の文 | Sonnet | Mock の受信が核を通る |

- 純関数を別の sub-step（DeepSeek）にしない．非公開なので `ST/` から呼べず，呼び手のない間は dead code になる．
- ST の 84 か所に `Receive::ZeroOrderHold` を足す作業は機械的なので，Sonnet が sed で一度にやり，diff で確かめる．
- 実装者の仕事：
  - `cargo fmt --all` を走らせる．
  - 新しい test が A 木で落ちる所（または compile しない所）を，行を引いて示す．
  - mutation は red を示すだけで，`remote_mutate.py` は orchestrator が流す（S1b 処分 D20）．
- sub-step review：S2-0 は Neon だけ．S2-1，S2-2 は Opus＋Neon．
- 規模（INFERRED）：S2-0 約 40 行，S2-1 約 650 行（test 込み 1 200），S2-2 約 200 行＋既存 test の直し．

## 8. 既存の anchor と mutation の行の候補

**anchor**（`plan/maintenance/tools/mutations.json`．`rules.py --base 82ed0401` で一度を確かめる）．
- **文字どおり一度に保つ**（§1.5 の形で）：
  - 門と回転：S1B-1〜7，S1B-10，C-62．
  - `x` の `debug_assert!` と `point_of`：S1B-44，S1B-15，S1B-40．
  - grid：S1B-13，S1B-14（`window_of` に同じ文を書かない）．
  - 前段の成分の helper：C-06／C-60（同じ文），C-07，C-10，C-16，C-97．
  - `hear`：C-19，C-59（`sum` と `gather` の signature を保つ），C-09，C-13〜15，C-66．
  - horizon：I144-01，02，04，C-20，C-23，C-24．
  - Mock：`M/lib.rs` の S1B-19（`:989`．prepare の宣言は違う文で書く）．
- **崩れうる**：上の helper にまとめる時の C-07 と C-97 の文（実装者は `rules.py` で確かめ，壊れたら T §5.1 の手順で付け直す）．

**新しい行の候補**（`S2-NN`．殺す test は T §5．orchestrator が文字どおりの `old`／`new` を書く）：

| # | 所 | 変更 | 殺す |
|---|---|---|---|
| S2-01 | 予算の min | RF 前段の radio で，min を port だけで取る | `s2_w1`（port の `τ` が別の channel より長い行） |
| S2-02 | 予算 | `τ_rx` を落とす | `s2_b1`（D23） |
| S2-03 | 予算 | `τ_p` を落とす | `s2_b2` |
| S2-04 | `W` | exact な `B` を `⌊B⌋` tick に | `s2_b2`（`1000/3` が `shrunk`） |
| S2-05 | 道 | `W < T_c` を `<=` に | `s2_b2`（`B = T_c` ちょうど） |
| S2-06 | 上の端 | `+ 1` | `s2_k2`（`s2_f1` も落ちる） |
| S2-07 | 下の端 | `− 1` | `s2_k2` |
| S2-08 | 素通し | `d == 0` の条件を落とす | `s2_p1` |
| S2-09 | 素通し | `T_c == T_r` を落とす | `s2_p1`（rate が違い，揃い，値が一定でない case） |
| S2-10 | — | **取り下げ**（等価：`(+0, +0)` からの有限の加算で `−0` は作れない．Neon M4） | — |
| S2-11 | 正規化 | `S` を 1 に | `s2_k1` |
| S2-12 | 原型 | `b_0 = min(1, ρ)` を 1 に | `s2_k1`（ρ < 1） |
| S2-13 | 核 | `c` の符号 | `s2_k5` |
| S2-14 | 核 | `b = max(hi − lo, 0)` を `hi − lo` に | `s2_k0_overlap_and_kernel_by_hand`（Δ = 1.2 で `b == 0.0`） |
| S2-15 | horizon | `⌈W⌉` を足さない | `s2_r1` |
| S2-16 | horizon | RF 前段の radio にだけ `⌈W⌉` を足す | `s2_r1` |
| S2-17 | 宣言 | `ZeroOrderHold` も `Grids` と同じに扱う（核） | `s2_d1` |
| S2-18 | ring | 鍵を path でなく（送信 radio，port）に | `s2_m2`（`\|τ₁ − τ₂\| > 2W` で `radiate` の回数に上限） |
| S2-19 | ring | latch した `sum` の ring も戻す | `s2_m6` |
| S2-20 | ring | 区間が戻っても作り直さない | `s2_m7` |
| S2-21 | 行 | `full` と `shrunk` を入れ替える | `s2_w1` |
| S2-22 | Mock | `Grids` の代わりに `ZeroOrderHold` を渡す | `s2_x2` |
| S2-23 | Mock | 行を publish ごとに足す | `s2_x4` |
| S2-24 | 和 | 素通しの成分も核に通す | `s2_p2` |
| S2-25 | 端 | `≤ W` を `< W` に | `s2_k2`（点がちょうど端に乗る case） |
| S2-26 | 正規化 | `S` を `n ≥ 0` だけで取る | `s2_k7` |
| S2-27 | cache | port の `grid` が `None` でも cache する | `s2_r3` |
| S2-28 | 行 | ZOH の `window_ticks` に `B` を書く | `s2_w1` |
| S2-29 | latch | 前段のない path の latch を落とす | `s2_n1` |
| S2-30 | horizon | `⌈W⌉` を `⌊W⌋` に | `s2_r1`（分数の `W`） |

## 9. spec と KL の文（S2-1，S2-2 の commit で．KL の英文は着地で owner が見る）

- **新しい CH-15「帯域制限の path」**（DA-1 の一話題）．中身：§1.1 の規範の式（予算，窓，三つの道，`L_p` と `N_p`），核と全整数点の正規化，開始の端，和の順，`Receive`，cache の条件，ring（規範は「ring は値を変えない」だけにし，形は書かない：Astra §3），`windows`，§1.6 の latch．*Test:* T の名．
- **CH-4**（`11:70-75`）：
  - 単一点の文（「the component … at `x = a − D_p`」，`m = ⌊…⌋`）を「ZOH の path では」に限る．
  - 「radiates nothing at `a − D_p` contributes nothing」を窓の点に直す．
  - 「A path is not band-limited …」を CH-15 への参照に替える．
  - bit の条件に素通しを足す．
- **CH-6**：join の `receive`．
- **CH-8**：「No rule reads `delay_samples` yet」（`:91`）を消し，obligation に `delay_samples ≤ 2^32` を足す．
- **CH-9**（`:94-100`）：「`radiate` is called at the port point `s_m ≤ x ≤ a < now`」を「読む label の瞬間は `< now`（`W_p ≤ B_p`）」に直す．予算の一文と，拒否の cut の注（§2）を足す．
- **CH-12**：horizon は path ごとに `− τ_p − ⌈W_p⌉`．
- **CH-14**：`radiate` は窓の各点で呼ぶ．
- C3（`:161`）と C4（`:162`）を Changes の表に一行で決め直す．
- **09**：
  - MR-27：十一節と `windows` の行，最初の publish で一度，未 publish は `[]`．
  - MR-31（`:212-213`）：join の `receive`．
  - MR-32（`:219`）：拒否の cut の注．
  - MR-45（`:270-271`）：CH-15 の失敗の文．
- **KL**：
  - KL-17 を書き直す．中身：限界の数字，`ideal` の遅延 0 は ZOH，縮んだ path と ZOH の path では折り返す，行は `windows`．
  - KL-19：S2-2 で測った費用．
  - KL-63：(7) を決定に．(8) に数字を入れる．(12) を「`≤ ⌈h·max(T_c, T_r)⌉`，予算の中＋ring」に．

## 10. owner に聞くこと（一度に一つ．Q1 は S2-0 の後）

| # | 問い | 推す答え | 退けた案 |
|---|---|---|---|
| Q1（S2-0 の表の後） | 核の既定：`h`，窓の関数，点の上限 `K_max`，RF 前段のない path の ring | **決め方**：offset と decimation の両方で，通過域 ripple ≤ 0.01 dB，阻止 ≥ 60 dB（帯域は T §2.1 の定義）を満たす中で一番安い組．`K_max` は，表の最悪（x3xx M = 2040 で `K = 65 281`）が受信 1 sample あたり実時間の何倍かで決める．許せる倍率なら作らず，超えるなら足して `shrunk` に出す．値は表の前には推さない（Astra：今の `h = 16`，β = 8，上限なしには根拠が足りない） | (b) 上限なしで固定：`ideal` と x3xx の大きな decimation で KL-19 が大きく崩れうる．(c) `h = 8`：速いが阻止が浅い |
| Q2 | 核を常に入れるか | **常に入れる（切り替えの鍵なし）**．Q1（折り返しは S2 で解く），Q2（凍結前の bit の変化は受ける），P7 のとおり．前提：ZOH と素通しは bit 同一（pin），正規化と予算は v2 で直した．変わる範囲は §5．古い bit は commit と server の binary で再現する（KL-28）．両 review とも賛成 | (b) `sim.channel` に opt-in の鍵：既定の Run が折り返したまま残り，Q1 の解消にならない．凍結後も消せない鍵が一つ増える．(c) opt-out の鍵：誤りと分かっている model を残す鍵が Vocabulary に入る．(d) profile で分ける（x3xx だけ核）：`ideal` で `delay_ns ≥ T_c` の path が折り返したまま残り，同じ coupling の意味が profile で変わる |
| Q3 | Manifest の行の形と `window_ticks` の書き方 | 新しい節 `ezsdr.radio.mock.windows`．行は `{coupling, tx, tx_channel, rx_channel, window_ticks, kernel}`．**`window_ticks` は既約の有理数の文字列 `"num/den"`**（root tick の長さ．Kernel の `Rational` の `Display` と同じ形：`K/time/rational.rs:119-122`．例：`"1000/3"`，`"45000/1"`．ZOH は `"0/1"`）．`kernel` は `"full"`／`"shrunk"`／`"zoh"`．最初の `publish_rx` で一度だけ書き，それまでと，一度も publish しない受信は `[]`．MR-27 は十一節 | (b) `window_ticks` を `{num, den}` の object：Manifest の Kernel の `Rational`（`schemas/manifest.v1.json:2033-2053`）と同じ形だが，あの型は正で `u64` なので，ZOH の 0 が書けず，分母 ≤ 2^60 の既約の分子が `u64` を超えうる．0 だけ別の形にすると形が二つになる．(c) 整数の `⌈W⌉` tick（horizon が引く量）：exact でなくなる．`1000/3` が 334 と出て予算 333⅓ を超えて見え，`W ≤ B` を読み手が確かめられない．(d) 設計の形 `{…, full, zoh}` の二つの bool：両方 true の矛盾が書け，同じ端の二つの coupling（C9）も区別できない．(e) `delays` の行に入れる：`delays` は channel ごと，こちらは path ごとで，単位が違う |

- **Q と別に owner が見るもの**：§1.6 の新しい失敗の文（`MR-45: sim.channel.couplings[<i>] … (CH-15)`）．KL-17，KL-19，KL-63 の英文（着地で）．

## 自信の低い所

- `S/b_0` の下限（§1.4）は sweep で INFERRED．窓が決まった後の性質の test で pin する．
- 費用（§2，§7）．`K = 65 281` の最悪は表で見る．
- ring の memory 約 4.5 MiB／path は，`Vec<Tone>` の大きさからの見積もり．
- 拒否の cut の到達不能（§2）は，code を読んだ論証と debug の assert で，証明ではない．
- device loss の `tick = V`（§2 (c)）は，Kernel の起床の規則に頼る．
- §5 の既存 test の一覧は grep の推定．

## 11. 指摘ごとの直し場所

| 指摘 | 直した所 |
|---|---|
| Astra B1＝Neon B1（`S` の下限の反例） | §1.1（`L_p` と `N_p`），§1.4（全整数点の `S`，開始の端，INFERRED と手計算の点），§1.6，§6．T：`s2_k0_the_normalizer_is_bounded`，`s2_k7`，S2-26 |
| Astra B2 前半＝Neon M5 前半（CH-9 の VERIFIED が強すぎる） | §2 の 1 行目 (d)（拒否の cut は `< V` もありうる．到達不能は INFERRED と論証），§1.11 の 3，§6，§9 の CH-9 と MR-32 |
| Astra B2 後半＝Neon M3（CH-9 の test の配置，`s2_m3`，同じ rate の前段は Full） | §3 の #9b，9c，11b，11c．T：`ch_09_s2_*` を異 rate と分数周期に．label の記録（`s2_f1` と `Probe` の記録）．S2-01 の付け替え |
| Neon B2（`W` の式の矛盾，溢れ，ZOH の `window_ticks`） | §1.1（式は一本，ZOH は 0），§1.2（演算ごとの上限，obligation の一項，計算できない時の一つの行き先），§1.10 |
| Astra M1（整数の `W` は設計の意味を変える） | §1.1（exact に戻す，`1000/3` は `shrunk`），§3 #6b，S2-04 と S2-30 |
| Astra M2（保持の test が早すぎる解放を見逃す） | T：`ch_12_s2_*`（pin の双子，marker，tune と gain，生存の期限，cold ring，前段の最大の窓） |
| Astra M3＝Neon M1（ring と `hear`，`windows(rx)`，空いた channel） | §1.7（cache の条件，三つの入口），§1.9（`sum` で借りる）．T：`s2_m5`，`s2_m7`，`s2_r3` |
| Astra M4＝Neon M5 後半（費用，阻止域，`ρ = 1`） | §2 の 2 行目（K の最悪，保持の内訳，ring），§7 の S2-0（表の中身，offset と decimation，実装後の再測定），§10 Q1．T §2.1 の帯域の定義 |
| Astra M5（変更箇所と宣言の lifecycle） | §1.7（join で渡す，五つの呼び手，期間，cache の確定），§1.11 の 4（`i144_l1_*`），§9（CH-4 の文，CH-9，MR-31） |
| Neon M2（節の数，anchor の二重一致と破損） | §1.5 の anchor の段，§1.11 の 1 と 4，§8 |
| Astra M6＝Neon M4（mutation と参照の空振り，S2-10） | §8（S2-10 取り下げ，S2-09，S2-14，S2-18 の付け替え）．T：`s2_k6`（和の順の打ち消し），`s2_b1` の数値，`s2_p1` の異 rate の case |
| Neon m1（ring の上限） | §1.9（`⌊2W_p/T_c⌋ + 1`） |
| Neon m2（1 kHz は sc16 で潰れる，`f == f_r`） | §1.5（IEEE の `==`），§3 #2．T：`s2_x2` |
| Neon m3（宣言の境界） | §1.7（join で渡すので join の前はない．`None` の channel は assert） |
| 処分の決定 1 | §1.1，§1.4，§1.6 |
| 処分の決定 2 | §1.1，§1.2，§10 Q3 |
| 処分 3 と 4 | §1.7，§9（CH-15） |
| Q1〜Q3 | §10 |
| 再確認 Neon M2＝Opus m1（`s2_n1` が溢れない） | §1.6 の「届くか」（配置と部分和） |
| 再確認 Opus m2 | §1.6（INFERRED） |
| 再確認 Opus m3＝Neon m2，Neon m1 | §1.9 の更新（要求の区間だけを読む，空の窓） |
| 再確認 Opus m4 | §1.4（端の clamp） |
| 再確認 Neon m3 | §1.2 の上限，§2 (d) の `:316`，§1.11 の 4 の `09:198` |
| 再確認の Q2，Q3，MR-45 の文 | 最後の節「owner への問い」 |

## owner への問い（そのまま渡せる形）

### Q2：帯域制限の核を，いつも使うか

**問い**：受信が送信の信号を帯域に合わせて受ける計算（核）を，すべての Run で使いますか．それとも鍵で切り替えますか．

**推す答え**：いつも使い，切り替えの鍵は作らない．
- 理由：折り返しは S2 で直すと決めてあり（Q1），凍結前に結果の bit が変わることは受けると決めてある（Q2）．
- 遅延が送信 1 sample に満たない path と，周波数も rate も同じで格子がそろう path は，今と bit まで同じ結果になる．

**退けた案**：
- 使う時だけ鍵で入れる：既定の Run が折り返したまま残り，凍結後も消せない鍵が一つ増える．
- 使わない時だけ鍵で外す：誤りと分かっている計算を残すための鍵が，ずっと残る．
- 装置の種類で分ける（x3xx だけ使う）：`ideal` の遅延のある path が折り返したまま残り，同じ設定の意味が装置で変わる．

### Q3：記録（Manifest）に，path ごとの窓をどう書くか

**問い**：path ごとに「どれだけの幅で帯域を制限したか」を記録に書きます．その節と行の形，窓の幅の書き方をどうしますか．

**推す答え**：新しい節 `ezsdr.radio.mock.windows` に，path ごとに一行 `{coupling, tx, tx_channel, rx_channel, window_ticks, kernel}` を書く．
- 窓の幅 `window_ticks` は，約分した分数の文字列 `"分子/分母"` で書く（例 `"1000/3"`）．制限しない path（`kernel` が `"zoh"`）は `"0/1"`．
- `kernel` は `"full"`（完全），`"shrunk"`（遅延が足りず縮めた），`"zoh"`（制限なし）の三つ．
- 最初の受信の時に一度だけ書き，それまでは空．
- 理由：幅は正確な分数なので，文字列なら丸めずに書け，0 も書ける．書き方は Kernel の分数の表示と同じ形．

**退けた案**：
- `{num, den}` の組で書く：記録の既存の分数の型は正の数だけで，0 が書けず，大きな分子が入らない．
- 切り上げた整数の tick で書く：`1000/3` が 334 と出て，予算の 333⅓ を超えて見え，正しいか確かめられない．
- 設計の形（`full` と `zoh` の二つの真偽値）：両方 true の矛盾が書け，同じ端の二つの coupling も区別できない．
- 既存の `delays` の行に入れる：`delays` は channel ごと，こちらは path ごとで，行の単位が違う．

### 新しい失敗の文（MR-45）

**文**：`MR-45: sim.channel.couplings[<i>] (<tx> -> <rx>) gave a band-limited sum that is not finite at <at> (CH-15)`

**問い**：RF 前段のない path で，帯域制限した受信の値が有限でなくなった時に，Run をこの文で失敗させてよいですか．

**推す答え**：はい．Run は今の MR-45 と同じ形（`Failed { KC-30: <受信の radio>: MR-45: … }`）で終わる．
- 理由：有限でない値を黙って 0 や最大値に丸めると，誤りが値の中に隠れる．名指すのは，原因の coupling の番号と両端．
- MockRadio だけの Run では，値の上限から，この文に届かない見込み（INFERRED）．届くのは，自作の送信の偽物が巨大な値を出す時．

**退けた案**：
- 黙って値を通す（今の ZOH と同じ）：誤りが受信の値に溶け，後で原因を探せない．
- 受信の radio だけを名指す：どの coupling が原因か分からない．
