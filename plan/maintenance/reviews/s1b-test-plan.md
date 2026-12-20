# S1b test plan（v3．plan 36．brief は同じ folder の `brief.md`）

- **v2**：plan review の処分は `dispositions.md` にある．`phase_deg` は owner Q4 = (b)（−360..=360）で書いた．
- **v3**：plan の再確認（Opus，Neon）の残りを入れた（`dispositions.md` の「再確認（v2 → v3）」）．`ch_04_e` の点，`ch_04_k` (i) の遅延，`s1b_w1` の観測，`s1b_w5` の rig，R1 の網羅の下限，§0 の `python/tests` の server，§4 の新しい期待値の出所．
- 行番号は `13e8cc9a` で数えた．略は brief と同じ（S/，ST/，M/，MT/，R1，R2，W*）．
- **規律**：
  - test は先に書く．§0 の種別が「赤」の test は，A の木で表の assert のとおりに落ちることを見せてから直し，落ちた assert の行を報告に引用する（DeepSeek の task の決まり）．
  - mutant は実装者が当てない（checkout にも `/tmp` の写しにも当てない）．mutant を流すのは orchestrator だけで，`remote_mutate.py` を使う（AGENTS §7，S1a #22）．
  - 乱数は `SimRng::new(seed, "<名>")` で seed を固定し，落ちたら seed とその case の値を全部出す．網羅の下限は test の終わりで assert する（`mech:unseeded-random-test-oracle`）．
  - wall clock は使わない．S1b の test は fault を使わない．
  - 一時 file は `/tmp` に置く（Python は `tempfile`）．`/tmp` の写しで test を流すときは，先に `.git` と `.cargo` を消す．
- **「無音」と空振り**：
  - 無音は exact な `(0.0, 0.0)`，または code 0 で見る．無音を見る assert には，同じ rig で聞こえることを見る陽性の対照を一つ置く．「聞こえる」は 0 でないことまで見る．
  - mutant が変える量（arm の時刻と origin，遅延，stream の数，境の位相）は，test の中で前提として assert する．

## 0. 先に落とす手順

**種別**（§2 の表の最後の列）：
- **赤**：A の木で，書いた assert で落ちる．
- **pin**：A の木では通る．書いた mutant を `remote_mutate.py` で流すと落ちる．一行の mutant が作れないものは，その理由を書く．
- **compile**：新しい形で compile が通ることだけを見る．

| sub-step | A（土台．振る舞いは今のまま．**全 suite が緑**） | B（本体） |
|---|---|---|
| S1b-1 | 型（`TxGrid`，`RxGrid`．`delay_samples: u64`），`Transmitter::grid`，`field` の新しい署名，`Coupling.phase_deg`（serde default，schemars の範囲），`TxChannel`・`RxChannel` の `frequency_shift_hz`（struct と schemars だけ．手書きの reader は 0.0 を入れる），**schema の再生成**（channel，radios）．中身は今の計算のまま（門は等号，回転なし，`Path` は `amplitude` のまま，θ は捨て，`grid` は聞かない）．fake 三つ，Mock の `TxShared::grid`（`clock` を読む），`publish_rx` の新しい行（shift なし），すべての呼び出しと literal の手当て | §2.1 の test を書き，赤の test が A の木で落ちることを見せる → brief §1 (B)，`phase_deg` の範囲と畳み，`Path.gain`，shift の reader → §4 の手順で全 suite |
| S1b-2 | channel model の `frequency_shift_hz`（prepare ではまだ読まず 0.0），`clone_plan`（M/channel.rs:463）と unit test（:394，:416）の literal，hook `tx_grid`（`clock` を読む），rig の `prepare()` が `PrepareReport` を持つ field | §2.2 の test を書いて落とす → prepare の読み込み，二か所の足し算，arm の格子 → 全 suite |
| S1b-3 | — | smoke test を先に書く（`ModuleNotFoundError` で落ちる）→ 例，env，README |

- **全 suite の手順**（brief §2）．
  - A の木では，全 suite（`cargo test --workspace`，`python/tests`）が緑．
  - `python/tests` は，流す木で build した `ezsdr-server` と `ezsdr-example-server` を `EZSDR_SERVER` と `EZSDR_EXAMPLE_SERVER` で渡して流す．A と B の木はそれぞれ別の `CARGO_TARGET_DIR` で，流す直前に build し直す（brief §2 の決め方 2．gate の py314 と同じ形）．
  - B の木では，実装者が落ちた test を全部報告する．直してよい期待値は §4 の表にあるものだけ．
  - orchestrator は，落ちた test を brief §1 (B) の bit の条件と照らして分ける．条件の外による変化なら，§4 に理由と新しい値の出所（§4 の末尾の (a) か (b)）を書き足して期待値を直させる．条件の中なら不具合．
- **mutation の手順**．
  - 各 sub-step の終わり，review の前に，orchestrator が `impact_rows.py --base <sub-step の始まり>` の行を `remote_mutate.py` で流す．
  - 生き残りは 0 でなければならない．生き残った行は test の空振りとして扱い，test を直す（行は消さない）．
  - step 6 では `remote_mutate.py all` を流す．
- **空振りを先に潰す（S1a の型．W5，S1B-26 など）**：誤った結果で assert が必ず落ちることを，次の三つで示す．
  1. 古い code（A の木）で赤になる assert．
  2. test の中の前提の assert（例：`assert_ne!(now, origin)`）．
  3. 表の mutant が `remote_mutate.py` で落ちること（殺した test の名が表と合う）．

## 1. 参照 model

### R1：`ch_04_j_the_field_against_the_reference`（ST/sim_channel.rs．exact な有理数）

実装と独立に，同じ量を i128 の有理数で計算し，`Medium::field` の戻り値と比べる．

- **fake `Lattice`**（test の code）：channel ごとに `Option<TxGrid>` と周波数 `F` を持つ．
  - `radiated(c, x)`：`m = ⌊(x − o)/T⌋` を自分で exact に計算する（`(x.num·o.den − o.num·x.den)·T.den` を `x.den·o.den·T.num` で `div_euclid`）．`m < 0` なら None を返す．そうでなければ `Radiated { re: 1.0 + (m % 7) as f64, im: −0.5 − (m % 5) as f64, frequency_hz: F }` を返し，`(c, m)` を記録する．
  - `grid(c)`：持っている値を返す．
- **case の作り方**（case `i` は `SimRng::new(i, "s1b-r1")`，`i ∈ 0..2000`）：
  - `R ∈ {10^9, 2.5·10^8, 2·10^8}`．
  - 送信の格子：origin `o = on/od`（`od ∈ {1, 3}`，`on ∈ [0, 2^40]`），周期 `T_c = n1/d1`（`d1 ∈ {1, 2, 3, 7}`，`n1 ∈ [d1, 5000]`）．受信の周期 `T_r = n2/d2` も同じ範囲から選ぶ．周期は `Rational::new` で約分されるので，参照も約分後の `num()`，`den()` を使う．どの rate も R 以下になる．
  - `delay_ns ∈ [0, 10^6]`．`D_p = ⌈delay_ns·R/10^9⌉` は参照が自分で計算する．
  - 評価の瞬間 `a = an/ad`（`ad ∈ {1, T_r.den}`）．`x = a − D_p ≥ o` で，`a ≤ 2^44` になるように選ぶ．
  - 周波数は 1/1024 Hz の dyadic にする：`f_r = I_r + k_r/1024`（`k_r ∈ [0, 1023]`），`f = f_r + ΔF/1024`．`I_r ∈ [−1.2·10^11, 1.2·10^12]` で，25% は負（`I_r ∈ [−1.2·10^11, −1]`）．
  - `ΔF` は帯域 `B = (rate_tx + rate_rx)/2` に対して，次の組から選ぶ．
    - 0（20%）．
    - `|Δ| ≤ 0.9·rate_rx/2`（40%）．
    - **折り返しの域** `rate_rx/2 ≤ |Δ| ≤ 0.9·B`（15%）．`rate_rx ≤ 4·rate_tx` の周期の組でだけ作り，それ以外なら周期を引き直す（`rate_rx ≥ 9·rate_tx` では域が空になる）．
    - **外** `1.1·B ≤ |Δ| ≤ 3·B`（15%）．
    - **ちょうど辺** `|Δ| = B`（10%）．`n1, n2 ∈ {40, 50, 100, 125, 250, 500, 1000}`，`d = 1` から選ぶ（帯域が f64 でも dyadic でもちょうど表せる）．辺以外は辺から 10% 離すので，f64 の門と exact の門は食い違わない．
  - `phase_deg`：0（40%）．残りは `{90, −45, 30.5, 360, −360, −359.75, 180, −180}` から選ぶ．`gain_db ∈ {0, −6, 20}`．
  - **P1（bit の pin．8%）**．`ΔF = 0` で，`phase_deg ∈ {0, 360, −360, −0.0}`（どれも +0.0 に畳まれる）．
    - **P1a**（4%）：整数の `F = k·10^6`（`k ≠ 0`，|F| ≤ 1.2·10^12，符号は両方）．`D_p = j·R/gcd(F, R)`（`j ∈ {1, 2, 3}`．10^6 の倍数なので `R/gcd ≤ 1000`）．`delay_ns = D_p·10^9/R`（exact）．
    - **P1b**（4%）：小数の `F`（`k_r ≠ 0`）で，`delay_ns = 0`．
- **期待値**：
  - 門：`2|ΔF|·n1·n2 < 1024·R·(d1·n2 + d2·n1)`（i128）．偽なら，戻り値は `(0.0, 0.0)` そのもの（雑音はない）．
  - 真なら，`m_ref = ⌊(x − o)/T_c⌋`，`t_n = o + m_ref·T_c + D_p = tn/td`（`td = od·d1`）．`N = ΔF·tn − F_tot·D_p·td`（`F_tot = f·1024`．負でもよい），`Dn = 1024·td·R`，`ψ_ref = N.rem_euclid(Dn) as f64 / Dn as f64`．
  - 値：`g = A·(cos θ, sin θ)`．θ は畳まずに `phase_deg·π/180` とする（±360 の差 2.4·10^-16 は許す幅の中に入る）．`y = v·(cos 2πψ, sin 2πψ)`，`exp = g·y`．
  - fake が記録した `m` は `m_ref` と等しい（Medium は `a − D_p` を聞く）．
  - 桁：|F_tot| ≤ 1.3·10^15，`D_p ≤ 10^6`，`td ≤ 21` で，`|F_tot·D_p·td| ≤ 3·10^22`．`|ΔF| ≤ 3·1024·10^9`，`tn ≤ 2^44·21` で，`|ΔF·tn| ≤ 2·10^27`．どちらも i128 に収まる．精度の定義域（brief §1 (B)：t_n/R ≤ 9·10^4 s）の中にある．
- **assert**：
  - 聞こえる case：`|out − exp| ≤ 1e-8·A·|v|`（ψ の誤差 1.6·10^-9 cycle に当たる）．
  - 無音の case：`out == (0.0, 0.0)`．
  - P1：`out.to_bits() == ((0.0 + A·v.re).to_bits(), (0.0 + A·v.im).to_bits())`．
- **網羅の下限**（2000 case に対して）：
  - 聞こえる ≥ 1000，無音 ≥ 300，辺 ≥ 50（全部無音），折り返しの域で聞こえる ≥ 150．
  - 聞こえて `Δ ≠ 0` ≥ 600，聞こえて `D_p > 0` ≥ 800，聞こえて `θ ≠ 0` ≥ 400，負の `f_r` で聞こえる ≥ 200．
  - **聞こえて `Δ ≠ 0` かつ `D_p > 0` ≥ 300**．S1B-6（`t_n` に `D_p` がない）と S1B-9（遅延の位相が `f_r` で回る）は，どちらも ψ を `Δ·D_p/R` だけずらすので，この組でしか見えない（Opus 再確認 m2）．
  - `od = 3` ≥ 400，`ad > 1` ≥ 300，`k_r ≠ 0` ≥ 1000，`R ≠ 10^9` ≥ 800．
  - P1a ≥ 30，P1b ≥ 30，P1 で `phase_deg.to_bits() != 0`（±360 と −0.0）≥ 20．
- **捕まえる故障**：門の形（片側の rate，`<=`，半分なし，逆数），回転の符号，`a` での評価，`t_n` に `D_p` がない，origin がない，遅延の位相が `f_r` で回る，整数部を f64 で掛ける（`Δ·t/R` が 10^13 cycle 級で誤差 10^-3），負の周波数での剰余の符号，θ の無視・弧度・畳みの欠落（P1 の ±360），`m` の i128 の誤り．
- **種別**：赤（S1b-1 A．Δ ≠ 0 の最初の聞こえる case が「`|out − exp|`」の assert で落ちる．今の門は等号なので無音になる）．

### R2：`s1b_w2_the_loopback_against_the_rotating_reference`（MT/mock_channel/radios.rs．S1a の D6 を広げる）

`s1a_d6_the_loopback_against_the_reference`（:246）の形（seed 0..100，burst 1〜6，`ref_received`）をそのまま使い，周波数，shift，遅延，θ を足す．

- **seed ごと**（`SimRng::new(seed, "s1b-w2")`）：
  - `n_tx ∈ [0, 300]`，`n_rx ∈ [0, 60]`，`delay_ns ∈ [0, 3000]`（root 1 GHz なので `D_p = delay_ns` tick），`gain_db ∈ {0, −6}`，`phase_deg ∈ {0, 37.5, −90, −359.75}`．
  - `s_tx`，`s_rx` は次の三つから選ぶ．
    - どちらも 0（40%）．
    - それぞれ `[−50 000, 50 000]` の整数（40%）．
    - **大きな組**（20%）：`s_tx = σ·10^11`（`σ = ±1`），`s_rx = σ·(10^11 − u)`（`u ∈ [0, 50 000]`．範囲の中）．`σ = −1` なら実の周波数は負（約 −9.9·10^10）になる．
  - 受信は 1e9 に固定する（制約）．
  - burst `b` の送信の周波数は `1e9 + o_b`．`o_b` は `[−400 000, 400 000]`（80%）か，`±[1 200 000, 1 300 000]`（20%．shift の差を足しても帯域 1 MHz の外）．最初の burst は制約で決める．二つ目からは，前の burst が終わってから Cold の `UpdateParameter` で決める（D6 の gain と同じ手順．RM-21）．
- **参照**（受信の sample `k` ごと，exact な整数で計算する）：
  - `a·rd = rx_origin·rd + (k − n_rx)·rn`，`x = a − D_p`．
  - `m = ⌊(x − tx_origin)/T⌋`，`j = m − n_tx`．`j` が入る burst を探し，なければ `(0, 0)`．
  - `t_n = tx_origin + m·T + D_p`（整数 tick），`F = f_b + s_tx`，`F_r = 1e9 + s_rx`（i128），`Δ = F − F_r`．
  - 門：`|Δ| < 1 000 000`．偽なら `(0, 0)`．
  - `ψ = ((Δ·t_n − F·D_p).rem_euclid(10^9)) as f64 / 1e9`．
  - 値：`v = dequantize(quantize(w))`（送信の量子化．送信の gain は 0 dB）．`y = v·rot(ψ)`，`out = g·y`．式の順は実装と同じにし，`g = A·(cos θ, sin θ)`，`θ = fold(phase_deg)·PI/180`．
  - 期待する code は `quantize(out.re as f32)` と `quantize(out.im as f32)`．origin と比は clock の記録（`clock_of`）から取る．
- **assert**：
  - 参照が聞こえる sample では，各成分で `|code − code_ref| ≤ 1`．ずれた code は seed ごとに `max(1, 聞こえた数/100)` 以下．差が出るのは，ψ の最後の bit で量子化の境をまたぐときだけ．
  - 参照が `(0, 0)` の sample では，code は exact に 0．
  - 帯域の中の burst がある seed では，聞こえた数が 0 でない．
- **網羅の下限**：
  - `Δ ≠ 0` で聞こえる burst のある seed ≥ 60，外の burst のある seed ≥ 15．
  - `s_tx ≠ 0` ≥ 45，`s_rx ≠ 0` ≥ 45．大きな組の seed ≥ 12（そのうち `Δ ≠ 0` で聞こえる ≥ 8，`σ = −1` ≥ 4）．
  - `delay_ns % 1000 ≠ 0` ≥ 80，`phase_deg ≠ 0` ≥ 50，`n_tx` が burst の間隔より長い ≥ 10（D6 と同じ）．
- **捕まえる故障**：Mock の shift の欠落と符号，送信の周波数の取り違え（burst の間の変化），大きな shift と負の実周波数の算術，Medium の故障が Mock を通して現れること，遅延の ZOH．
- **種別**：赤（S1b-2 A．`s_tx ≠ 0` の最初の seed が code の assert で落ちる）．

## 2. test の一覧

### 2.1 S1b-1（ST/sim_channel.rs，ST/sim_radios.rs，MT/mock_channel/radios.rs）

hand case の fake は `Lattice`（R1 と同じ）を使う．受信の格子は `RxGrid { period, delay_samples: 0 }`．許す誤差は，書いていなければ `1e-12·|v|`．

| test | assert | 観測 | 捕まえる故障 | 種別（A の木） |
|---|---|---|---|---|
| `ch_04_the_field_sums_paths_with_gain_delay_and_the_frequency_gate`（書き直し） | 受信の周期を 1000 tick（帯域 500.5 MHz）にする．1 GHz の 1 ULP 上の `d` は聞こえる（tick 1000 で re = 90 + 1001 + 1000，im = −90 − 1000 − 1000．tick 50 の `before` は 51 + 50 = 101）．2 GHz の `c` は聞こえない．2 GHz に tune すれば `c` だけが聞こえる．比べる誤差は 1e-6（`d` の回転が tick 1000 で 7.5·10^-13 rad 残る） | `field` の戻り値 | 門の等号への戻り（N-§2） | 赤：`d` を足した期待値の assert |
| `ch_04_d_the_gate_is_the_overlap_of_the_two_bands` | 送信 1 MS/s，受信 2 MS/s（B = 1.5 MHz），`f_r = 1e9`：Δ = ±1.4 MHz は聞こえ，±1.5 MHz と +1.6 MHz は `(0, 0)`．**辺の ULP**：`f_r ∈ {1e9, 1.01e11, −9.9e10}` のそれぞれで，`next_down(f_r + B)` と `next_up(f_r − B)` は聞こえ，`f_r ± B` ちょうどと，その一つ外の f64 は `(0, 0)`（差は Sterbenz の補題で exact．1e9 では 1 499 999.999 999 880 8）．受信も 1 MS/s なら，0.999 MHz は聞こえ，1.0 MHz は `(0, 0)`．聞こえるものは `||out| − |v|| ≤ 1e-12·|v|` で，0 でない | 戻り値 | 片側の rate，`<=`，半分なし，逆数，幅の丸め，大きな周波数と負の周波数での門 | 赤：+1.4 MHz の「聞こえる」 |
| `ch_04_e_an_offset_rotates_at_the_point_instant` | Δ = 250 Hz，周期 1000，遅延 0．origin 0，`a = 1 000 500`（`t_n = 10^6`）で `out = j·v`．origin 7/3，`a = 1 000 500` では `ψ = 0.25 + 250·(7/3)/10^9`．**origin 7/3，`a = 1 000 001`**：前提として `⌊(a − 7/3)/1000⌋ = 999` と `⌊a/1000⌋ = 1000` が違うことを assert し，`ψ = 250·(7/3 + 999 000)/10^9`（≈ 0.249 750 583）を見る（origin を落とした点の添字では `m = 1000` で，ψ が 2.5·10^-4 cycle ずれる．S1B-15） | 戻り値 | 符号，`a` で回す，origin を落とす（点の添字と `t_n` の両方） | 赤：`out = j·v` |
| `ch_04_f_a_delay_turns_the_carrier` | R = 250 MHz，`delay_ns = 6`（`D_p = 2` tick），`f = f_r = 31.25` MHz，周期 1 tick，`a = 100` で `out = −j·v`．聞かれた `m = 98` | 戻り値，fake の記録 | 遅延の位相の欠落と符号，丸める前の `delay_ns`（6 tick なら `+j·v`），物理の 6 ns（0.1875 cycle） | 赤：`out = −j·v` |
| `ch_04_g_long_times_and_long_delays_keep_their_phase` | (i) `f = 1e9 + 1e6 + 0.25`，`f_r = 1e9`，周期 100 の格子，origin 1，`t_n = 10^15 + 1`，`a = t_n + 50` で `ψ = 0.00100000025`．(ii) `f = f_r = 2.45e9 + 0.25`，`delay_ns = 2^40`（R = 1 GHz），周期 1000，`a = 2^40 + 5000` で `ψ = 0.922093056`．(i)(ii) は `|out − v·rot(ψ)| ≤ 1e-9·|v|`．(iii) **長い小数 Hz の遅延**：`f = f_r = 1e9 + 0.25`，`delay_ns = 2^52`，周期 1000，`a = 2^52 + 5000` で `ψ = 0.093157376`，`≤ 1e-8·|v|`（D_p/R は定義域の外．brief §1 (B) の誤差の式で 5·10^-10 cycle） | 戻り値 | `Δ·t` と `f·D_p` を f64 で掛ける（誤差はそれぞれ約 10^-4 と 2·10^-4 cycle） | 赤：(i) が無音 |
| `ch_04_h_phase_deg_turns_the_path` | `phase_deg = 90`，0 dB で `j·v`．`−45`，−6 dB で `A·e^{−jπ/4}·v`．`0` なら bit で `(0.0 + v.re, 0.0 + v.im)`．`v = (1.0, −0.5)` で，`360`，`−360`，`−0.0` は `0` と bit で同じ（畳まないと `sin(2π) = −2.4·10^-16` で im の bit が変わる） | 戻り値 | θ の無視，弧度のまま，畳みの欠落，`0` で bit が変わる | 赤：`j·v`．±360 の行は pin ← S1B-30 |
| `ch_04_i_a_channel_without_a_grid_is_not_heard` | channel 0 は格子あり，1 は None．両方から b0 へ結合し，`field` は v0 の寄与だけ．channel 1 の `radiated` は一度も聞かれない．v0 は 0 でない | 戻り値，fake の記録 | None を無視する，別の channel の格子を引く | 赤：「channel 1 は聞かれない」 |
| `ch_04_j_the_field_against_the_reference` | R1 | R1 | R1 | 赤（R1） |
| `ch_04_k_extreme_frequencies_stay_exact_and_finite` | (i) `f = f_r = ±1e40`，R = 10^9，`delay_ns = 1`（`D_p = 1`）：`ψ_ref = (−(f mod R)).rem_euclid(R)/R`．`f mod R` は test の helper で exact に出す（`to_bits` で仮数と指数に分け，倍加で R を法として落とす．1e40 mod 10^9 = 666 890 752）．`ψ_ref` は +1e40 で 0.333 109 248，−1e40 で 0.666 890 752．前提として，円の上で 0 から離れていること `psi_ref.min(1.0 − psi_ref) > 1e-3` を assert し（v2 の `delay_ns = 3` では 0.999 327 744 と 0.000 672 256 で，この前提が落ちた．Neon 再確認 M1．S1B-32 の飽和した値との差は 0.217 cycle），`|out − v·rot(ψ_ref)| ≤ 1e-12·|v|` を見る．(ii) `f = −1e11 + 0.75`，`f_r = −1e11 − 1000.5`（Δ = 1001.25 Hz），周期 1000，origin 0，`D_p = 3`：`ψ_ref = N.rem_euclid(4R)/(4R)`，`N = 4005·t_n + (4·10^11 − 3)·3`（i128）で，`≤ 1e-9·|v|`．(iii) `f = f_r = 244 140.625`，`delay_ns = 7 999 995 904`：`|out − v| ≤ 1e-12·|v|`（真の位相は 1 953 124 cycle．bit では同じにならない．brief §1 (B) を comment で引く） | 戻り値 | i128 の飽和（v1 の cast），負の周波数の整数部と小数部の符号 | 赤：(i)（A では回らない）．(i) は pin ← S1B-32．(iii) は pin（言い直した条件の境を記録する．mutant はない） |
| `ch_01_reader`（行を足す） | `phase_deg` がなければ 0.0，12.5 は 12.5，`360` と `−360` は読める．`couplings[0]` の `360.00000000000006` は `CH-1: sim.channel.couplings[0].phase_deg: 360.00000000000006 is not in -360 ..= 360`．`couplings[1]` の `−400` は `CH-1: sim.channel.couplings[1].phase_deg: -400 is not in -360 ..= 360`（添字を見る）．`"x"` は `CH-1: ` で拒否（今の `for bad` の list に足す） | reader | 範囲の欠落・端の扱い・添字の誤り，field の取り違え | 赤：二つの範囲の文．読める行は pin ← S1B-29（360） |
| `ch_01_schema_pins_the_phase_range`（新しい．`committed_radios_schema`（ST/sim_radios.rs:39-43）と同じ形で channel の schema を読む） | `$defs.Coupling.properties.phase_deg` の minimum −360，maximum 360，default 0 | 置いた schema | schema と reader の食い違い | pin（A で再生成する．`se_12_schema_freeze` が守る） |
| `ch_02_check`（行を足す） | `phase_deg: 400` の coupling（名は effective にある）で，違反は一つ：`CH-2: CH-1: sim.channel.couplings[0].phase_deg: 400 is not in -360 ..= 360` | `ChannelCheck.check` | validate の道の欠落 | 赤 |
| `ch_13_reader_reads_and_bounds_frequency_shift_hz` | tx.0 の `1e11` と rx.1 の `−1e11` は読める．ないと 0.0．整数の `100000000000` も読める．`1e11` の 1 ULP 上は `CH-13: sim.radios.radio.tx.0.frequency_shift_hz: 100000000000.00002 is not in -1e11 ..= 1e11`．rx の `−(1e11 + 1 ULP)` と `2e11` も同じ形．`json!(f64::NAN)`（null）と `"1e3"` は `…frequency_shift_hz: must be a number`（M5 の NaN） | `radios::read` の戻り値 | 範囲の欠落・広がり，境の `<`，値の捨て | 赤：最初の行（今は unknown field） |
| `ch_13_check`（行を足す） | `{"a": {"tx": {"0": {"frequency_shift_hz": 2e11}}}}` で違反は一つ．reason は `CH-13: sim.radios.a.tx.0.frequency_shift_hz: 200000000000 is not in -1e11 ..= 1e11` | `RadiosCheck.check` | validate の道の欠落 | 赤（今は unknown field の文） |
| `ch_13_schema_pins_key_patterns_and_db_ranges`（足す） | `TxChannel` と `RxChannel` の `frequency_shift_hz` の minimum −1e11，maximum 1e11 | 置いた schema | schema と reader の食い違い | pin（同上） |
| `s1b_w1_a_tuned_offset_keeps_turning_across_every_boundary` | §2.1.1 | `s4a::blocks`（block ごとの origin と `first`），`clock_of`（比だけ） | Mock が `f_r` や `RxGrid` を渡し損ねる，回転が wrap・switch・burst・restart の境で戻る（F-B1），restart の後に古い `f_r` を使う | 赤：最初の burst の窓の `first_nonzero`（今は無音） |
| `s1b_w6_the_gate_takes_each_receivers_rate` | §2.1.2 | `received` | `RxGrid` の周期の取り違え（送信の比，固定値），受信の rate を二度使う | 赤：b の +1.4 MHz の窓 |
| `s1b_w9_a_shift_out_of_range_is_refused_at_prepare` | tx.0 に `2e11` なら `MR-7: CH-13: sim.radios.radio.tx.0.frequency_shift_hz: 200000000000 is not in -1e11 ..= 1e11` で，Medium に join していない．`x3xx` で `1e11` は prepare を通る | prepare の `Err`，`has_joined` | MR-7 の道の欠落 | 赤：message の assert（今は unknown field） |

#### 2.1.1 `s1b_w1`（`ideal`，1 MS/s，root 1 GHz）

- 組：tx c0 を `1e9 + 1013`，rx c0 を `1e9` に tune する（Δ = 1013 Hz．どの境も整数 cycle に当たらない）．coupling は 0 dB で遅延 0．`ideal` は path delay 0，受信の head も 0（M/profile.rs:106-111）なので，受信の sample の点の瞬間は `t_n = origin + 1000·(first + i)` になる．
- **観測**（Neon 再確認 M2）：受信は `s4a::blocks(&radio, &world)`（MT/mock_channel/s4a.rs:54．`pub(super)` なので radios.rs から `super::s4a::blocks` で呼べる）で，列の最後に一度だけ読む．`blocks` は block ごとに，その block の SampleClock の origin（clock の記録を domain で引く）と，その clock での `first` を返す．`received(0)` は使わない．`received` は domain を捨てて sample 番号だけを返し（MT/mock_channel.rs:289-310），`clock_of` は最後の記録しか返さない（MT/mock_channel/radios.rs:633-638）ので，step 5 の restart で sample 番号が 0 から数え直されると，最初の segment の `t_n` を誤る．
  - 前提の assert：block の origin がちょうど二種類あり（restart の前と後），後の方が大きい．どちらの segment の比も 1000/1（rate は変えない．`clock_of(&world, "mock", "rx").1` で見る）．`Δ_k` は block の origin で segment を決めて選ぶ（前は 1013 Hz，後は 713 Hz）．
- 列：
  1. rx を start する．
  2. tx：`(0.5, 0)` の定数 100 sample の repeat を sample 100 から流し，二回 wrap させる．
  3. 次の wrap の境で，`(0.25, 0)` の定数 100 sample に switch する（`switch_burst`，MR-42）．一回 wrap させる．
  4. tx を Stop し，200 sample 空けて，`(0.5, 0)` の定数 100 sample の burst を流す．
  5. rx を Stop し，Cold の `update("radio.rx.c0.frequency_hz", 1e9 + 300)` と `start_rx` を行う（MT/mock_channel/s4a.rs:38，:42）．Δ は 713 Hz になる．
  6. tx：`(0.5, 0)` の定数 100 sample の burst を流す．
- assert：
  - 全 sample で，code は参照と ±1 以内．参照は `v = dequantize(quantize(w))`，`ψ_k = (Δ_k·t_n mod 10^9)/10^9`，`quantize((v·cos 2πψ_k) as f32)` と sin で，`Δ_k` はその受信 segment の周波数で決まる．参照が無音の sample は exact に 0．
  - 各 burst の窓で，0 でない sample の数は窓の長さ（陽性の対照）．
  - 境ごと（wrap 二回，switch，Stop の後の burst，restart の後の burst）に，前提の assert を置く：境の後の最初の 0 でない sample の参照 code と，「境で ψ を 0 に戻した」code の差が 2 code より大きい（境が空振りしないことの自己検査）．

#### 2.1.2 `s1b_w6`（S1a の `s1a_w1` の二つの radio の rig．MT/mock_channel/radios.rs:131）

- 組：radio a は tx0 と rx0 を 1 MS/s，radio b は rx0 を 2 MS/s にする．`a.tx0 → a.rx0` と `a.tx0 → b.rx0` を 0 dB，遅延 0 で結合する．受信はどちらも 1e9．
- `(0.5, 0)` の定数 50 sample の burst を三つ流す．周波数は，前の burst が終わってから stage する．
- assert：
  - +1.4 MHz：a の窓は全部 exact な 0，b の窓は 0 でない sample が 100．
  - +1.5 MHz：両方の窓が exact な 0．
  - 0 Hz：a は 50，b は 100（陽性の対照）．

### 2.2 S1b-2（MT/mock_channel/radios.rs）

| test | assert | 観測 | 捕まえる故障 | 種別（A の木） |
|---|---|---|---|---|
| `s1b_w2_the_loopback_against_the_rotating_reference` | R2 | R2 | R2 | 赤（R2） |
| `s1b_w3_the_shifts_reach_their_own_radio_and_channel` | S1a の `s1a_w1`（:131）の二つの radio を，`ideal` で使う（`ideal` が shift を受けることも見る）．a は tx.1 = +2000，rx.1 = −500．stream のない tx.0 = +7000 と rx.0 = +9000 は囮．b は rx.0 = +3000．送信は `(0.5, 0)` の定数．a.rx1 と b.rx0 のそれぞれで，続けて 0 でない sample の組が 100 以上あることを見る．角の差 `arg(y[k+1]·conj(y[k]))` は a が `2π·2.5·10^-3`，b が `−2π·3·10^-3`（誤差 5·10^-4 rad） | `received`（a は block の位置 0 が論理 channel 1） | 別の radio・channel・向きの shift，block の位置で引く，rx の符号 | 赤：a の角の差（A では 0） |
| `s1b_w4_reported_frequencies_stay_tuned` | §2.2.1 | `PrepareReport`，`section("segments")`，`trace(tag).begins`，`received` | shift が報告に入る（Q-V5-1），restart の後に shift を落とす | 赤：陽性の対照（A では回らない）．名目の assert は pin（§2.2.1） |
| `s1b_w5_arm_fixes_each_transmit_grid` | §2.2.2 | hook `tx_grid`，`clock_of` | 格子を arm で決めない（B1），origin が `now` や 0，stream 0 の格子を他の stream に使う，宣言の遅延や 0，stream のない channel に格子 | 赤：arm の後の `Some`（今は最初の burst の admit まで None：M/channel.rs:91）．pin ← S1B-25，26，27，31 |

#### 2.2.1 `s1b_w4`

- rig：`staged(vec![recorder("s1b-w4-tx")], vec![recorder("s1b-w4-rx")])` に shift（tx.0 = +2000，rx.0 = −500）を足す．rig は prepare の `PrepareReport` を持つ（§4）．
- assert：
  - `PrepareReport.effective` の tx c0 と rx c0 の周波数が 1e9．pin：一行の mutant は作れない（`coerce` は環境を受けない）．
  - `segments`：tx の行があり，`values` の鍵を持たない．rx の行の `values.c0.frequency_hz == 1e9`．pin：`rx_values`（M/lib.rs:1586-1599）の手元に channel model がないので，一行の mutant は作れない．
  - `Begin.frequency_hz == 1e9` が，tx と rx で一つ以上ずつ．rx は pin ← S1B-23．tx は pin で，一行の mutant は作れない（M/lib.rs:2753 は staged value から作る）．
  - 陽性の対照：受信が 2500 Hz で回る（続く sample の角の差が `2π·2.5·10^-3 ± 5·10^-4` rad）．
  - restart：rx を Stop し，Cold の update で `1e9 + 1000` にして `start_rx` する．二つ目の rx の行の `values.c0.frequency_hz == 1e9 + 1000` で，その `Begin` も `1e9 + 1000`．回転は 1500 Hz（A では −1000 Hz なので赤）．

#### 2.2.2 `s1b_w5`

- rig：二つの送信 stream を作る．c0 は stream 0（2 MS/s，比 500），c1 は stream 1（1 MS/s，比 1000）（root 1 GHz）．
  - constraint は `s1a_w1` の二つの送信 stream の rig（MT/mock_channel/radios.rs:178-198．`mock_channel::prepare` の `ideal`）と同じ形にし，rate だけを上の値にする．`x3xx` の形には替えない（Neon 再確認 m2）．
  - 既存の `clock_of`（radios.rs:633）と `burst`（MT/mock_channel.rs:343-345）は `tx/s0` を決め打ちしている．stream 1 の記録と burst には，stream を引数に取る局所の helper をこの test の近くに書く（既存の helper は変えない）．
  - `sim.radios` の `tx_delay_samples` は c0 = `{"2000000": 37}`，c1 = `{"1000000": 11}`．channel mode にするため，`sim.channel` の coupling を一つ置く．
- 列：`world.auth` を tick 17 に進める → arm → 最初の burst の前に読む → c0 と c1 に burst を一つずつ流して step する → また読む．
- assert：
  - 前提（test の中で）：arm の時の now が 17 であること．`17 ≠ 500`，`17 ≠ 1000`．二つの origin が違うこと．二つの遅延が 0 でなく，互いに違うこと．
  - arm の前は `tx_grid(0) == None`，`tx_grid(1) == None`．
  - arm の後，最初の burst の前に，`tx_grid(0) == Some(TxGrid { origin: tick(500), period: 500/1, delay_samples: 37 })`，`tx_grid(1) == Some(TxGrid { origin: tick(1000), period: 1000/1, delay_samples: 11 })`．値は literal で書き，stream ごとの clock の記録（stream 0 は `clock_of`，stream 1 は局所の helper）とも等しいことを見る．
  - burst と step の後も同じ値．
  - c1 が stream −1 の layout では，arm の後も `tx_grid(1) == None`．`sim.channel` のない Mock では `tx_grid(0) == None`．

### 2.3 S1b-3（python/tests/test_examples.py）

| test | assert | 観測 | 捕まえる故障 | 種別 |
|---|---|---|---|---|
| `test_cfo_estimate_finds_the_tuned_offset` | `r = example("cfo_estimate")`．行は 2 以上で，正と負の Δ を含む．どの行も `|estimate_hz − applied_hz| ≤ 100`（`applied_hz` は報告された tx と rx の周波数の差）．許す幅の根拠を comment に書く：lag-1 の推定の標準偏差は約 `rate/(2π)/√(N·SNR)` で，N = 10 000，SNR 40 dB なら約 16 Hz．100 Hz は約 6σ | `main` の dict | 符号の誤り，rate の取り違え，回転のない模擬，settling head の 0 を数える | 赤：`ModuleNotFoundError` |
| `v58_10_experiments_name_no_mock_type`（既存） | 新しい `.py` に禁止語がない | 既存 | 例が模擬の鍵を書く | — |

## 3. step 0 と plan review から回された test

| もとの指摘 | test |
|---|---|
| 最初の burst の前に `Transmitter::grid` が Some（Astra B1） | `s1b_w5` |
| `frequency_shift_hz` の NaN と 10^11 超の拒否（Astra M5） | `ch_13_reader_reads_and_bounds…`（reader），`ch_13_check`（validate），`s1b_w9`（prepare） |
| `ch_04_*` の 1 ULP の局（Neon N-§2） | `ch_04_the_field…` の書き直し，`ch_04_d` の辺の ULP |
| 遅延の位相はいつも入る（owner Q2） | `ch_04_f`，`ch_04_g`，R1（`D_p > 0` の下限） |
| 折り返しは S2 まで残る（まとめ-3） | R1 の「折り返しの域で聞こえる」の下限（模擬がそう振る舞うことの pin）．文は KL-17 |
| 回転は絶対時刻で続く（Q7′，F-B1） | `s1b_w1`（wrap，switch，Stop，restart），R2（burst をまたぐ） |
| 報告は名目（Q-V5-1） | `s1b_w4` |
| `phase_deg` の範囲と畳み（owner Q4，plan review D6） | `ch_01_reader`，`ch_01_schema_pins_the_phase_range`，`ch_02_check`，`ch_04_h` |
| 言い直した bit の条件（D3） | R1 の P1a・P1b，`ch_04_h`，`ch_04_k` (iii)，§4 の手順 |
| 巨大な周波数と負の周波数（D4，D5） | `ch_04_k`，R1，R2，`ch_04_d` |
| 二つの stream，二つの radio，restart（D8，D9） | `s1b_w5`，`s1b_w6`，`s1b_w1`，`s1b_w4` |

## 4. 変わる既存の test

| test | 変わる所 | sub-step | 理由 |
|---|---|---|---|
| ST `ch_04_the_field…` | 受信の格子と期待値（`d` が聞こえる） | 1 B | C4 |
| ST `ch_13_reader_refuses`（:279-281） | :279 の鍵を `frequency_offset_hz`（綴りの近い誤りで，いつまでも unknown）にする．期待の list は，tx が ``one of `loop_delay_samples`, `tx_delay_samples`, `frequency_shift_hz`, `stages` ``，rx（:280-281）が ``one of `rx_delay_samples`, `frequency_shift_hz`, `stages` `` | 1 B | 鍵の追加 |
| MT `s1a_d8_d9_prepare_refusals`（radios.rs:366） | 期待の list を rx と同じにする | 1 B | 同上 |
| ST `se_12_schema_freeze` | `EZSDR_UPDATE_SCHEMAS=1` で再生成する（channel，radios） | 1 A | 形の追加 |
| ST の `field` の呼び出し 14 か所，fake 三つ，`coupling()` | `RxGrid { period: 1000/1, delay_samples: 0 }`，`grid`（`Ramp` と `Fixed` は origin 0，周期 1．`Silent` は None），`phase_deg: 0.0` | 1 A | compile |
| M の unit test `i144_u4_…`（M/channel.rs:677） | literal に `phase_deg: 0.0`，`field` に `RxGrid { period: one, delay_samples: 5 }`（A）．join の前に `plan.plan().channel_models[0].clock = Some((0, one))` を置く（B．admit を通らない plan なので） | 1 A，B | 格子のない channel は聞こえない |
| M の unit test（:394，:416）と `clone_plan`（:463） | `ChannelModel` の literal に `frequency_shift_hz`（unit test は 0.0，`clone_plan` は `m.frequency_shift_hz`） | 2 A | compile．写すときに 0 を入れると別の model になる |
| MT rig の `prepare()`（MT/mock_channel.rs:213-271） | `mock.prepare(…)?` の `PrepareReport` を `Radio` の field に持つ | 2 A | `s1b_w4` |
| MT `mr_33_a_receiver_hears_only_its_own_frequency`（:927） | 注だけを「帯域が重ならない」にする．値は変えない（1 GHz 差，1 MS/s） | 1 B | C4 |
| **変えずに通るべきもの** | ST `ch_04_a`〜`ch_04_c`，`ch_05_*`，`ch_12_*`（周波数が等しく，`f·D_p/R` は整数），MT `i144_t1_…`（門の辺で，狭義の `<` だから無音），`i144_t2_…`（golden hash．各 cycle で Δ = 0，遅延 0），`s1a_d6`，`mock_layout` の `mr_33_layout…`，acceptance と `python/tests` の全部 | — | 推測による一覧で，決め手ではない．落ちたら §0 の全 suite の手順で分け，実装者は期待値を直さない |

`radio_with_reservations`（M/lib.rs の in-crate test）は `channel_models: Vec::new()` なので変わらない．B の木の全 suite で，ここにない test が落ちたら，§0 の手順で分ける．期待した変化として受けたものは，この表に理由といっしょに足す．

**新しい期待値の出所**（Opus 再確認 m5）：値を変える行には，次のどちらかを書く．B の木の出力を写して期待値にすることはしない（golden が自分自身を参照する）．
- (a) 実装と独立な式：R1 か R2 と同じ計算で ψ を出し，test の中の参照の helper で期待値を作る．表の「理由」の欄に式を書く．
- (b) setup を変えて，その test を brief §1 (B) の bit の条件の中へ戻す（遅延を整数 cycle にする，`f_r` を `f` にそろえる，`phase_deg` を 0 にする）．期待値は変えない．golden hash のように式で出せない値は (b) にする．

上の表で値を変える行の出所：`ch_04_the_field…` は (a)（`d` の値は門の中の手計算で，回転の残りを 1e-6 で許す）．`i144_u4_…` は (b)（`clock` を置いて格子のある channel にするだけで，値は変えない）．ほかの行は文か compile の変更で，値を変えない．

## 5. mutation の行

### 5.1 張り直す既存の行（S1b-1．名は変えず，`old` と `new` を新しい行へ移す）

| id | 新しい `old` → `new` | filter |
|---|---|---|
| M09 | `let amplitude = 10f64.powf(coupling.gain_db / 20.0);` → `let amplitude = 1.0;` | `ch_04` |
| M10 | `let x = at.minus_ticks(delay);` → `…(0 * delay)` | `ch_04` |
| M29 | 門の行 → `true \|\| …` | `mr_33_a_receiver`（Mock） |
| M73，M77 | 門の幅 → `+ 1.0e3`，`+ 0.5` | `ch_04_d` |
| P156 | `mode.medium.field(&mode.fragment, logical as u16, f_r, receive, antenna)` → `position as u16` | 今のまま |
| N74S5-RXQ-PRE | `let (fr, fi) = mode.medium.field(&mode.fragment, logical as u16, f_r, receive, antenna);` に今の量子化を足す | 今のまま |

### 5.2 新しい行（`S1B-n`，`plan/maintenance/tools/mutations.json`）

`old` の文字列は，実装の行から実装者が書く．どれも file の中で一度だけ一致させる（`rules.py`）．名の test が落ちることは，§0 の手順で orchestrator が `remote_mutate.py` で確かめる．

| id | 故障 | 殺す test | sub-step |
|---|---|---|---|
| S1B-1 | 門が受信の rate を二度使う | `ch_04_d`，`s1b_w6` | 1 |
| S1B-2 | 門が `<=` | `ch_04_d`（MT の `i144_t1` も落ちる） | 1 |
| S1B-3 | 門に半分がない | `ch_04_d` | 1 |
| S1B-4 | 回転の符号 | `ch_04_e` | 1 |
| S1B-5 | 回転を評価の瞬間 `a` で計算する | `ch_04_e` | 1 |
| S1B-6 | `t_n` に `D_p` がない | `ch_04_j` | 1 |
| S1B-7 | 遅延の位相がない（`cycles` に 0 を渡す） | `ch_04_f` | 1 |
| S1B-8 | 遅延の位相の整数部の符号 | `ch_04_f` | 1 |
| S1B-9 | 遅延の位相が `f_r` で回る | `ch_04_j` | 1 |
| S1B-10 | `ψ` を f64 の積一つで計算する | `ch_04_g` | 1 |
| S1B-11 | `phase_deg` を捨てる | `ch_04_h` | 1 |
| S1B-12 | `phase_deg` を弧度として読む | `ch_04_h` | 1 |
| S1B-13 | 別の channel の格子（`grid(0)`） | `ch_04_i` | 1 |
| S1B-14 | 格子のない channel に既定の格子 | `ch_04_i` | 1 |
| S1B-15 | 点の添字に origin がない | `ch_04_e`（origin 7/3，`a = 1 000 001` の点），`ch_04_j`．filter は `ch_04_e` と `ch_04_j` | 1 |
| S1B-16 | shift の範囲が 1e12 | `ch_13_reader_reads_and_bounds…` | 1 |
| S1B-17 | shift の範囲の検査がない | 同上 | 1 |
| S1B-18 | rx の reader が shift を捨てる | 同上 | 1 |
| S1B-19 | `RxGrid` の周期が固定（`1000/1`） | `s1b_w6` | 1 |
| S1B-28 | `phase_deg` の範囲の検査がない | `ch_01_reader` | 1 |
| S1B-29 | 範囲の上端を含まない（`..=` → `..`） | `ch_01_reader`（360 を読む行） | 1 |
| S1B-30 | `phase_deg` を畳まない（`fold_deg(…)` を外す） | `ch_04_h`（±360 の bit） | 1 |
| S1B-32 | 整数部を R に落とさずに cast する（`(fi % rh) as i128` → `fi as i128`） | `ch_04_k`（±1e40） | 1 |
| S1B-20 | tx の shift を放射しない | `s1b_w3` | 2 |
| S1B-21 | rx の shift を足さない | `s1b_w3` | 2 |
| S1B-22 | rx の shift の符号 | `s1b_w3` | 2 |
| S1B-23 | 受信の `Begin` に shift を足す | `s1b_w4` | 2 |
| S1B-24 | prepare が channel 0 の shift を全 channel に使う | `s1b_w3` | 2 |
| S1B-25 | arm が格子を決めない（格子を入れる行を消す） | `s1b_w5` | 2 |
| S1B-26 | arm の格子の行の origin が `now`（V05 の行ではなく，新しく格子を入れる行） | `s1b_w5` | 2 |
| S1B-27 | `TxGrid.delay_samples` が 0 | `s1b_w5` | 2 |
| S1B-31 | `TxShared::grid` の origin が 0（`RootInstant::tick(0)`） | `s1b_w5` | 2 |

M73，M77，S1B-1〜3 は，名の test のほかに R1 でも落ちる．

### 5.3 足さない行（等価か，届かないか，一行にならない）

- `mul_mod` の約分の入れ替え．定義域では値が同じ．
- 範囲の検査を `contains` から `abs() >` にする．有限の値では同じで，NaN は JSON から来ない．
- `u64::try_from(…).expect(…)`．MR-44 の不変条件で届かない（値は S1a の u16 の範囲と profile の定数から来る）．
- 送信の `Begin`，受信の `values`，`effective` に shift を足すこと．どこにも channel model が手元にないので，一行の mutant にならない．`s1b_w4` の名目の assert が pin になる．
- arm が stream 0 の格子を全 stream に使うこと．channel の list は，rate と同じ `stream_set` の呼び出しから来るので，一行の mutant にすると rate も変わって無関係に落ちる．`s1b_w5` の stream ごとの literal が pin になる．

## 6. gate と記録

- 各 sub-step：`cargo fmt --all`，その段の test，§0 の全 suite の手順，`rules.py --base 13e8cc9a`（sub-step の終わりにだけ．A の木では P156 と N74S5-RXQ-PRE の anchor が B まで一致しないので求めない）．review の前に，orchestrator がその段の行を `remote_mutate.py` で流す（§0）．review は brief §8 の表のとおり．
- step 6：orchestrator が `remote_mutate.py all` を流し，壊れた行を code review の前に片付ける．
- 閉じる：`gate.py --mutation all --base <step の始まり>`．記録は `plan/maintenance/reviews/s1b-{brief,test-plan,dispositions}.md` と `gate.json`（記録が先で，gate は後）．
- 費用は一度だけ測る（brief §8．閾値なし）．

## 7. 削ったもの

- 繰り返しの継ぎ目の test（旧 W7）は `s1b_w1` に入れた．`ideal` が shift を受けること（旧 W8）は `s1b_w3` に入れた．
- `RxGrid.delay_samples` の test はない．S1b には読む規則がなく，S2 の最初の予算の test で固定する（brief §8）．`TxGrid.delay_samples` は hook で見る（`s1b_w5`）．
- 二つの radio で，b の受信が a の最初の burst より前に a の格子を読む test はない．最初の burst の前は何も放射されないので，`field` からは見えない．値は `s1b_w5` で見る．
- Medium が `grid` を自分の lock の外で呼ぶことは test にせず，review で見る．
- Δ = 0 の速い道は作らないので，その test もない（等価な mutant になる）．
- `phase_deg` の範囲の拒否を prepare（`MR-7: CH-1: …`）で見る test はない．prepare は同じ `read` を呼ぶ（M/lib.rs:3276）．validate の道は `ch_02_check` で見る．
- `phase_deg = 1e308` の test はない．範囲の外なので，400 と同じ道で拒まれる．
- 例の Python test は `frequency_shift_hz` を使わない（模擬だけの鍵なので，実機で同じ script が流れなくなる）．shift の意味は KL-62 と `s1b_w3` で見る．
