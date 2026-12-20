# S1b step-end code review — 修正の再確認（Opus）

モデル：Claude Opus 5.5。読み取りのみ（編集・build・Git 書き込みなし）。対象：/home/komatsu/local_work/Ez-SDRv4-s1b の未 commit の修正（cr-fix.diff）と mut-cr.log。

## (1) Major 1：有理 grid の算術と表せない場合の扱い
- **VERIFIED** `point_at_or_before`（channel.rs:479–489）は x − origin を lcm の分母で作り、(a/c)·(b/d) を a↔d、b↔c で約分してから checked で掛ける。`div_euclid` の除数は正（den > 0、period.num ≥ 1）なので、None でない限り ⌊·⌋ は exact。`arrival_instant`（:492–500）も m↔period.den、origin.den↔period.den の約分で exact。Astra の反例は m = 2^30 − 1 を正しく出す（手計算で確認）。
- **実 Run で None に届くか：届かない（VERIFIED、時刻 i64 tick の前提だけ INFERRED）。** Transmitter の実装は MockRadio だけ。origin は整数 tick（lib.rs:3431 `timeline::lattice`）、period = ratio は `ideal` で R/rate（rate は整数 1..=1e9、channels.rs:497）、`x3xx` で R·N/2e8 なので分母は ≤ 1e9 < 2^30。受信側の antenna instant も `of_sample` で分母 ≤ 2^30。|x − origin| ≤ 2^65 tick（i64 の時刻と i64 の D_p）。したがって |a| ≤ 2^95、a·b ≤ 2^125 < 2^127、c·d ≤ 2^30·2^64 = 2^94。arrival 側も num ≤ 2^93 程度。最悪ケース（ideal で rate 999 999 937 と 999 999 929 のような互いに素な 2 rate、i64 の端の時刻）でも 4 bit 余る。
- **判断：黙って無音にするのは `failure-collapsed-into-value` そのもの。** CH-4 の新しい文「contributes nothing, as a path without a grid does」は、失敗を正常値（grid なし＝無音）に畳むことを契約として書いている。届かないので §59（Mock が実機より緩い）には当たらない（緩むのは admission ではなく忠実度で、それも届かない）。ただし CH-8 は公開契約なので、将来の transmitter が分母の大きい grid を出すと、利用者には信号が消えたとしか見えない。
- **推奨（一つ）：debug assertion ＋ CH-8 の producer obligation。** join で拒否はしない。grid は arm で決まり、溢れるかどうかは時刻にも依存するので、join では判定できない。拒否を足すなら owner の決定が要るが、守る対象は届かない経路である。具体策：
  1. channel.rs:445–446 の `else { continue }` を `else { debug_assert!(false, "CH-8: a transmitter's grid does not fit i128 at {x:?}"); continue }` にする。同じ関数にある CH-12 の caller 違反（:418–419）と同じ作法。
  2. design/11 CH-8 に *Producer obligation* として「origin と period の分母（および受信 grid の分母）は 2^30 以下、時刻は i64 root tick に収まる。MockRadio の grid はこれを満たす」と書く。CH-4 の文は「満たさない grid は transmitter の誤りで、debug build では assertion で止まり、release build では聞こえない」に替える。
  3. ch_04_l の後半（sim_channel.rs の `huge` の行）を独立した `#[cfg(debug_assertions)] #[should_panic]` の test に移す。S1B-40（`unwrap_or(0)`）は assertion ごと消えるので、その test で殺せる。

## Findings
**Major A（gate を止める）— S1B-34 が SURVIVED**（mut-cr.log：`maintenance/S1B-34`）。ch_04_l の反例は b↔c を約分しなくても溢れない（a·b = 2^63·2^32 = 2^95）。後半の `huge` は差の段階で溢れるので、どちらでも None になる。
修正案：b↔c の約分がないと溢れる点を ch_04_l に足す。origin 0/1、period (2^62+1)/2^62、at = 2^100/2^62 とすると、約分なしでは a·b = 2^162 で None、約分ありでは m = 2^38 − 1、t_n = m(2^62+1)/2^62 になる。Δ は 1 kHz（f = 1.000001e9、f_r = 1e9）にして、参照の積 Δ·t_num ≈ 2^110 が i128 に収まるようにする。

**Major B（設計）— 上の (1)**。表せない点を無音に畳むことを CH-4 が契約にしている（channel.rs:444–446、design/11-simulation-channel.md:72 の新しい文）。修正は上の 1–3。

**Minor**
- m1 design/11-simulation-channel.md:72「every fraction reduced before it is multiplied」は事実と違う。a↔c（差と lcm 分母）は約分していない。channel.rs:491 の `arrival_instant` の doc「exact and reduced」も、結果は既約ではない。文を「cross-reduced」に直すか、a↔c も約分する。
- m2 design/11-simulation-channel.md:74 の Test 行：`ch_04_j_the_field_against_the_reference` と `ch_04_k_…` の間に「,」が抜けている（"and" を消したため）。
- m3 hot path：1 sample・1 path ごとに u128 の gcd が最大 4 回走る。owner が求めた `s1a_d6` の前後の時間を orchestrator が見ていなければ確認する。遅いなら、約分しない checked 積を先に試し、None のときだけ約分する（同じ値で exact）。

## (2) Major 2：PASS
`integer_hz_mod`（channel.rs:515–538）：R ≤ 2^53 は前と同じ式なので bit も同じ。R > 2^53 では mantissa·2^shift mod R を square-and-multiply で求める。`mul_mod` の因数は < R < 2^64 なので u128 に収まる。mantissa < 2^53 < R。負の shift は整数値の f64 なら 0 bit しか落とさない。0 と subnormal は 0。符号は `fi % rh` と同じく被除数に従い、後段の `rem_euclid` で吸収される。参照の `f64_mod`（sim_channel.rs:147）は分解の部分が同じ形だが、2^shift を倍加の繰り返しで求める別の算法なので、独立性は足りる（S1B-37/38/39 はすべて kill）。ch_04_n の参照の積 ≤ 2^108 も収まる。

## (3) Major 3：PASS
docstring と README は「Session が受け付けた（effective）差で、装置の read-back ではない」と書き、丸めを補正するという主張は消えている。X310 では未計測と明記している。docstring の「within a few tens of Hz」は実機では予想だが、README の「unmeasured」と矛盾はしない。

## (4) minors と行：PASS
`complex_gain` は coupling と stage の両方で演算順 `deg·PI/180`、`powf(db/20)` を保ち、bit も同じ。KL-17 の条件、KL-62 の 2^−12 Hz（1.1e12 での ulp）は正しい。`ch_04_m` の点 4 = 47/3、直前 73/6 は独立に計算されている。`mr_32_a` の整理後も M50 は kill。M09 と S1B-11/12/30 の付け替えは元の意味を保つ。S1B-35/36/37–41 は kill。shift なしの Run：整数 Hz なら `t_n` の表し方が変わっても q と rem/den（分母 ≤ 2^30 で exact に変換）は同じ値なので bit も同じ。f = f_r なら CH-4 の bit 条件は保たれる。

**判定：FAIL**（算術そのものは正しい。Major A は test 1 件、Major B は assertion・CH-8 の obligation・test の移動の小さな修正）。Major A の再確認は Neon だけで足りる。Major B は CH-4/CH-8 の文に関わるので Opus ＋ Neon。
