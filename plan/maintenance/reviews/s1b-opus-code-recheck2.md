# S1b 二回目の修正の再確認（Opus）

モデル：Claude Opus 5.5。読み取りのみ（編集・build・test 実行・Git 書き込みなし）。対象：/home/komatsu/local_work/Ez-SDRv4-s1b の未 commit の差分（cr-fix2.diff）、mut-cr2.log（52/52 kill）。

## (1) grid の算術：PASS
- **VERIFIED** `point_at_or_before`（channel.rs:499）：入力を約分し、lcm の分母で差 a/c を作り、a↔c、a↔d、b↔c を約分してから掛ける（b↔d は Rational が既約）。除数 c·d > 0 なので `div_euclid` は ⌊·⌋ で exact。`arrival_instant`（:515）：m↔period.den、origin.den↔period_den の約分で lcm を作り、値は origin + m·period + delay、結果も約分する。`checked_minus_ticks`（:494）は exact。`?` で返る None は、どれも :439/:449/:453 の `debug_assert!(false, "CH-4: …")` を通ってから `continue` に行く。新しい拒否はない。`reduced` は num = 0 なら 0/1、i128::MIN でも g ≤ den なので正しい。
- **上限（VERIFIED）**：origin の分母が 1、x の分母 ≤ 2^30、|x|、|origin| が i64 に収まるなら、|x − origin| ≤ 2^64 − 1。よって |a| < 2^94、a·b < 2^124。c·d ≤ 2^30·2^64 なので、period の分子に上限がなくても収まる。arrival の分子は ≲ 2^93 + (2^94 + 2^64) + 2^93 < 2^96。TM-3 の上限 2^31 の分母でも a·b < 2^126 で収まる。
- **MockRadio は CH-8 を満たす（VERIFIED）**：origin は `timeline::lattice` の整数 tick（mock lib.rs:3431、channel.rs:252 `RootInstant::tick`）。ideal の period は `root/rate` で、rate は 1..=10^9（radio channels.rs:497、mock lib.rs:2212）なので分母 ≤ 10^9 < 2^30。受信の `at` は `of_sample(origin, ratio, ·)`（lib.rs:986–987）で、分母は ratio.den。

## (2) design/11 CH-4/CH-8：正しい（minor 2 件）
CH-4（:72）の「instants reduced, every product cross-reduced」と「contract violation … debug assertion … in release not heard」は code と合う。カンマも直っている。origin を整数 root tick と書く選択は、lattice が整数を返す事実と合う。

## (3) test：PASS
- ch_04_l の 2 件目（S1B-34）：x = (2^100+1)/2^63 は既約（奇数）。a = 2^100+1、b = c = 2^63、d = 2^63+1。gcd(a,c) = 1。gcd(a,d) = 1（Euclid で 2^37−1 → 2^26+1 → 2^11+1 → 17 → 1）。b↔c の約分がないと a·b = 2^163+2^63 で溢れ、debug では assertion で panic、release では (0,0) になり、どちらでも kill。約分すると m = 2^37 − 1、参照の 1000·t_num ≈ 2^110 も収まる。
- 3 件目（S1B-43）：D = 2^50·K ≈ 2^113.4、b ≈ 2^40 なので、a↔c の約分がないと a·b ≈ 2^153 で溢れる。約分すると a = K、c = s（gcd(K,s) = gcd(2,3^40) = 1）で収まり、m = 1。参照の t_n と ψ = 0.5·t_n は独立に計算されている。
- ch_04_o：i128::MAX/3 と origin 1/2^100 では、差の段で x.num·2^100 が溢れ、"CH-4: the point" に当たる。ch_04_p：i128::MIN+5 − 1000 が溢れる。どちらも `#[cfg(debug_assertions)]`、remote_mutate は debug なので S1B-40/44 は kill（mut-cr2.log）。ch_04_n の |f| < 2^52 の参照は `f as i128 % r` で、分解を共有しない（独立）。S1B-42 は kill。S1B-6/15/M10 は新しい行に付け替えたうえで kill。

## (4) 退行：なし
- f = f_r の Run：ψ の t_n 項は (fm−frm)=0 と (ff−frf)=0 で消えるので、t_n をどう表しても bit は同じ。
- R ≤ 2^53：`integer_hz_mod` の経路は変わっていない。
- 整数 Hz の shift：q は同じ。rem/den は分母 ≤ 2^30 の整数比で値が同じなので、correctly rounded で bit も同じ。
- 時間（item 4）は自分では測っていない。

## Findings
**Blocking / Major：なし。**

**Minor**
- m1 design/11:87 CH-8 の producer obligation は「受信 grid の period の分母」を縛るが、`field` に渡す `at` の分母は縛らない。`checked_minus_ticks` は約分前の `at` に掛けるので、文面どおりの入力（値は i64、分母 2^100 で未約分）でも溢れうる。修正：「`field` の antenna instant は受信 grid の点（分母はその period の分母）」と書き足す。
- m2 design/11:87「its periods have terms at most 10^9」：ideal の分子は root/gcd（mock lib.rs:2212）で、TM-3 の 2^31 までしか縛られない。修正：「its periods' denominators are at most 10^9」。
- m3 channel.rs:453 の arrival の assertion には test も row もない。CH-4 の Test 行（design/11:74）に「none named for an arrival instant that does not fit」を足す。
- m4 sim_channel.rs:1072 `expected = "CH-4: "` は緩い。`"less a delay"` に狭める（nit）。

**判定：PASS with minors**（production code の Major なし。2-FAIL cap には当たらない）。
