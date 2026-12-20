# S1b plan review の処分（brief v2，test plan v2）

- 対象：`plan-review-astra.md`（Astra medium，FAIL：Blocking 1〜2，Major 1〜7，Minor 1〜2，§3 の注記），`plan-review-neon.md`（Neon，FAIL：Major 1〜4，Minor 1）．
- 行番号は `13e8cc9a`（main `f90f7f81` も code は同じ）．略は brief と同じ．B = `brief.md` v2，T = `test-plan.md` v2．
- 数：23 行（二人が同じことを言う所は一行）．**採る 20，一部採る 2，退ける 1**．

## owner の決定（2026-12-20，coordinator 経由）

- **Q4 = (b)**：`phase_deg` は −360..=360（両端を含む），既定 0．validate で拒み，文は S1a の形（path → 値 → 範囲），schema にも範囲を書く．度のまま畳んでから radian にする（−0.0 は +0.0）．brief と test plan は (b) だけで書き，(a) の枝は消した．
- **文の規則番号（owner に確かめる，B §10 Q5）**：owner の文は `CH-13: sim.channel.couplings[<i>].phase_deg: <v> is not in -360 ..= 360`．ただし `sim.channel` の拒否はすべて `CH-1: ` で始まる（S/channel.rs:73-83．ST/sim_channel.rs:105-106 は拒否の全行で `starts_with("CH-1: ")` を見る．規則は design/11:48 の CH-1）．CH-13 は `sim.radios` の規則（design/11:109）．このため brief と test plan は `CH-1: sim.channel.couplings[<i>].phase_deg: <v> is not in -360 ..= 360` で書いた（VERIFIED）．CH-13 に戻すなら，format の一語と test の期待三か所を替えるだけで済む．

## 処分

| # | 指摘 | 出所 | 処分 | 理由（file:line，VERIFIED/INFERRED） | 直した所 |
|---|---|---|---|---|---|
| D1 | W4 が tx の行に `segments.values` を求めている（MR-27 では rx だけ）．`PrepareReport.effective` の assert もない | Astra B1，Neon M3(2) | 採る | `layout_row` は `Direction::Rx` のときだけ `values` を作る（M/lib.rs:1618-1641）．design/09:194 MR-27 も同じ．`prepare` は `PrepareReport { effective: config, … }` で終わり，config は環境を読む前にできている（M/lib.rs:3176-3389）．VERIFIED | B §1 (D) 6．T §2.2 `s1b_w4`：tx の行には `values` がない，rx の行の `values`，両向きの `Begin`，`effective`，rig に PrepareReport を残す field を一つ足す |
| D2 | `clone_plan` の `ChannelModel` literal が漏れている | Astra B2，Neon m1(1) | 採る | `clone_plan` は M/channel.rs:438-470 で，literal は :463．VERIFIED | B §1 (D) 3，§2．T §4 |
| D3 | 「整数 cycle なら bit 不変」に反例がある | Astra M1，Neon の故障 5 | 一部採る | 反例を確かめた：f = f_r = 244 140.625 Hz，D_p = 7 999 995 904 では，f64 の `whole/R − ff·D_p/R` が −3.9999999999999996 になる（python3 で計算し直した．VERIFIED）．**採る**：本当に不変な条件を言い直す（f == f_r が bit で等しい，`phase_deg` が +0.0 に畳まれる，D_p = 0 か f が整数 Hz で f·D_p ≡ 0 (mod R)）．P1 を広げ，変わる既存 test は全 suite を流して決める．**退ける**：小数 Hz の組まで exact にすること．2^s·R（s ≤ 52）を法とする剰余積が要り，u128 に収めるには倍加の剰余積と分岐が要る．それで得られるのは，小数 Hz と整数 cycle の遅延が重なる組の bit だけ．owner Q2 は，周波数と遅延の組で既存の Run の値が変わることを受けている．x3xx の周波数は 1 Hz 刻みなので条件の中にある（R/x3xx.rs:171-180，289-302．VERIFIED） | B §1 (B)「bit の条件」，§2「既存の Run」．T R1 の P1，`ch_04_h`，`ch_04_k` (iii)，§4 の手順 |
| D4 | `cycles` の i128 が巨大な f で飽和し，溢れる | Neon M2(1)，Astra M6(3) | 採る | `fi as i128` は |fi| ≥ 2^127 で飽和する（Rust の `as`）．`fi − fri` の i128 は溢れうる．VERIFIED（言語の規則）．届くのは，公開の `field` に巨大な rate や周波数を渡す呼び手だけ（INFERRED）．直し方：整数部を f64 の `%`（exact）で R に落としてから cast する．こうすればどの有限値でも溢れない．精度の定義域も書いた | B §1 (B) の `cycles` と箇条．T `ch_04_k` (i)，S1B-32 |
| D5 | 負の周波数の test がない | Neon M2(2)，Astra M5（負の実周波数） | 採る | `ideal` は 0 Hz から（R/channels.rs:871-882），shift は −1e11 まで取れる．v1 の R1（`I_r ∈ [0, 3e9]`），R2，hand case に負の周波数はなかった．VERIFIED | T R1（負の `I_r`），R2（大きな shift の組），`ch_04_d`（−9.9e10），`ch_04_k` (i)(ii) |
| D6 | `phase_deg = 1e308` で NaN になる．Q4 | Astra M2，Neon M1 | 採る（owner Q4 = (b)） | `1e308 * PI` は ∞ になり，`sin_cos` は NaN を返す．VERIFIED（IEEE）．(b) の範囲の検査が有限性の検査を兼ねる．`fold_deg`（S/radios.rs:659）は −0.0 を +0.0 に，±360 を 0 に畳む（python3 で確かめた．VERIFIED） | B §1 (A) 4，§4，§9 CH-1，§10．T `ch_01_reader`，`ch_01_schema_pins_the_phase_range`，`ch_02_check`，`ch_04_h`，S1B-28〜30 |
| D7 | `gain_table` の同じ問題を別に記録する | Astra M2 | 退ける | `lookup` は必ず畳む．nearest は `fold_deg(point.deg)`（S/radios.rs:694），linear は `interpolate_deg`（:706）．段（S/stage.rs:148-151）は畳んだ値しか見ない．VERIFIED | — |
| D8 | W5 と S1B-26 が空振りする．stream が一つしかない．origin 0 の mutant を足さない理由が成り立たない | Astra M3，Neon M3(1)，Neon m1(4) | 採る | rig の時刻は 0 から始まる（MT/mock_channel.rs の `ManualTimeAuthority`）．`lattice(0, r) = 0`（R/timeline.rs:417-420）なので origin == now になる．VERIFIED．rate の違う二つの送信 stream は作れる（MT/mock_layout.rs:609-619．VERIFIED） | T `s1b_w5`（tick 17 で arm，二つの stream，前提の assert），§0 の空振りの手順，S1B-26，S1B-31 |
| D9 | restart，switch，複数の RX の列に assert がない | Astra M4，Neon M4(1) | 採る | 既存の restart は送受が同じ周波数（MT/mock_channel/segments.rs:1395-1401 の `rx_cycle`）．restart の helper は `pub(super)` で既にある（MT/mock_channel/s4a.rs:38，:42）．VERIFIED | T `s1b_w1`（repeat，switch，Stop と次の burst，rx の Stop・retune・start），`s1b_w6`（二つの radio），`s1b_w4`（restart の後も名目） |
| D10 | 帯域の辺のすぐ内側と最大の shift の試験が薄い | Astra M5，Neon m1(3) | 採る | v1 の内側の点は 0.999 MHz（v1 T:84），R2 の shift は 5 万 Hz まで．f_r ± B の隣の f64 は Sterbenz の補題で差が exact になる（1e9 で 1499999.9999998808．VERIFIED） | T `ch_04_d`，R2 |
| D11 | R1 の折り返しの域が空になる組がある．精度の前提が足りない | Astra M6(1)(2) | 採る | 域は rate_rx ≥ 9·rate_tx で空になる（代数．VERIFIED）．`delay_ns` は 2^62 まで取れる（S/channel.rs:22，:79．VERIFIED） | B §1 (B) の精度．T R1 |
| D12 | S1b-1 の緑と failing-first の手順が矛盾する | Astra M7 | 採る | `document_schemas`（S/lib.rs:198-205）と `se_12_schema_freeze`（ST/sim_vocabulary.rs:133-165）．VERIFIED | B §8．T §0（A の木で schema を再生成する．test ごとに種別を書く．CH-8 の arm の文と CH-13 の shift の意味は S1b-2 へ） |
| D13 | `delay_samples` を u64 にする | Neon M4(2)（Astra §3 の不変条件） | 採る | `Rational` は 0 を持てない（K/time/rational.rs:49-51），`delay_ns` は u64（S/channel.rs:53）．VERIFIED．Mock の値は S1a の範囲と profile の定数から来るので負にならない（R/x3xx.rs:214-216．VERIFIED） | B §1 (A) 1，(D) 2・4，§9 CH-8 |
| D14 | spec 11 に古い文が残っている．rustdoc も | Astra m1 | 採る | design/11:7，:25，:38，:162，:195，S/channel.rs:370-374．VERIFIED | B §9 |
| D15 | W3 の波形と数を決める | Astra m2 | 採る | `ramp()` は振幅が小さい（MT/mock_channel.rs:396．VERIFIED） | T `s1b_w3` |
| D16 | rational.rs の行番号 | Neon m1(2) | 採る | :48 は `fn reduce` で，0 の検査は :49-51．VERIFIED | B §1 (A) 1 |
| D17 | cfo の例で settling head を飛ばす | Neon m1(5) | 採る | KL-47（KNOWN_LIMITATIONS.md:260）．x3xx の head は M/profile.rs:106-111，`ideal` は 0．VERIFIED | B §1 (E) |
| D18 | `RadiosCheck` 経由の範囲外の拒否を一件固定する | Astra §3 EA-16 | 採る | `ch_13_check`（ST/sim_radios.rs:386-412）にある拒否は今，unknown field の一件だけ．VERIFIED | T `ch_13_check` |
| D19 | Python の getter と環境の記録を一件確かめる | Astra §3 Q-V5-1 | 一部採る | **採る**：`PrepareReport.effective` を W4 で見る．**退ける**：Python の test．getter は `session.effective` を読み（python/ezsdr/session.py:492-520．VERIFIED），S1b はこの道を変えない．環境を逐語で残すこと（SB-27）も変えない | T `s1b_w4` |
| D20 | mutant の確認は `remote_mutate.py` だけで行う | Astra §3 手順 | 採る | v1 T:157 は「`/tmp` の写しで確かめる」と書いていた．これは S1a #22（plan/maintenance/reviews/s1a-dispositions.md）に反する．VERIFIED | B §5 の 9，§8．T の冒頭，§0，§5 |
| D21 | 規模 | Astra §3，Neon §3 | 採る（言い直した） | — | B §8 |
| D22 | R2 の無音の sample は ±1 code を許さず，exact な 0 とする | Astra §3 | 採る | — | T R2 |
| D23 | `RxGrid.delay_samples` を S2 の最初の予算の test で固定する | Astra §3 | 採る（S2 の brief へ送る） | S1b にはこれを読む規則がない | B §8 の末尾，T §7 |

## 新しく足した状態と失敗の道（test plan に入れた）

- `read` の `phase_deg` の範囲の拒否（validate は `CH-2: CH-1: …`，prepare は `MR-7: CH-1: …`）：T `ch_01_reader`，`ch_02_check`，S1B-28，S1B-29．
- `u64::try_from(path_delay_samples).expect(…)`（MR-44 の不変条件．届かない）：test も行も作らない．理由は T §5.3．
- arm で格子を決めること（S1b-2）：T `s1b_w5`．

## 再確認（v2 → v3）

- 対象：`recheck-opus.md`（Opus，PASS with minors：Minor 1〜5，注記一つ），`recheck-neon.md`（Neon，FAIL：Major 1〜3，Minor 1〜2）．Neon M3 と Opus m1 は同じこと．B = `brief.md` v3，T = `test-plan.md` v3（v2 の控えは `*.v2.md`）．
- 数：10 行．**採る 10，退ける 0**．これで再確認は終わり（AGENTS §9 step 3）．残りは failing-first の test と sub-step の review で見る．
- **Q5 が決まった**：再確認の依頼（`recheck-prompt.md`）が owner の決定として「refused as `CH-1: ...` like every sim.channel refusal」と伝えた．Neon も settled と見た．B §10 Q5 と §1 (A) の注に記した．文は v2 のまま変えない．

| # | 指摘 | 出所 | 処分 | 理由（file:line，VERIFIED/INFERRED） | 直した所 |
|---|---|---|---|---|---|
| E1 | `ch_04_k` (i) の前提の assert が自分で落ちる | Neon M1 | 採る | 1e40 mod 10^9 = 666 890 752 なので，`delay_ns = 3` の ψ_ref は 0.999 327 744（+1e40）と 0.000 672 256（−1e40）になり，「0 から 10^-3 以上」が落ちる．`delay_ns = 1` なら 0.333 109 248 と 0.666 890 752 で，S1B-32 の飽和した値（0.115 894 273，0.884 105 728）とは 0.217 cycle 離れる（python3 で計算し直した．VERIFIED） | T `ch_04_k` (i)：`delay_ns = 1`，前提を円の上の距離 `psi_ref.min(1.0 − psi_ref) > 1e-3` に |
| E2 | `s1b_w1` が restart の後の二つ目の受信 segment を `received` と `clock_of` で観測できない | Neon M2 | 採る | `received` は domain を捨てて clock ごとの sample 番号だけを返す（MT/mock_channel.rs:289-310）．`clock_of` は最後の記録だけを返す（MT/mock_channel/radios.rs:633-638）．`s4a::blocks` は block ごとに自分の clock の origin と `first` を返す（MT/mock_channel/s4a.rs:54-68）．radios.rs は `s4a::` を既に使っている（:1104）．VERIFIED | T §2.1 の表の観測の欄，§2.1.1：`s4a::blocks` で最後に一度読み，`t_n = origin + 1000·(first + i)`．前提の assert（origin が二種類，比は 1000/1） |
| E3 | S1B-15 を `ch_04_e` が殺せない（origin 7/3，`a = 1 000 500` では origin があってもなくても `m = 1000`） | Neon M3，Opus m1 | 採る | ⌊(1 000 500 − 7/3)/1000⌋ = ⌊1 000 500/1000⌋ = 1000．`a = 1 000 001` では 999 と 1000 に分かれ，ψ が 2.5·10^-4 cycle ずれる（python3 の Fraction で確かめた．VERIFIED）．fake の `Lattice` は自分で `m` を出すので，`v` は変わらず `t_n` だけが変わる | T `ch_04_e`：origin 7/3，`a = 1 000 001` の点と前提の assert．§5.2 S1B-15 の殺す test と filter に `ch_04_j` も |
| E4 | R1 に，S1B-6 と S1B-9 が見える組（聞こえて Δ ≠ 0 かつ D_p > 0）の網羅の下限がない | Opus m2 | 採る | どちらの mutant も ψ を `Δ·D_p/R` だけずらすので，二つの条件が同時にそろう case でしか見えない（式の上で．VERIFIED）．v2 の下限は二つを別々に数えていた | T R1 の網羅の下限に「聞こえて Δ ≠ 0 かつ D_p > 0 ≥ 300」 |
| E5 | bit の条件と誤差の式は rh == R を前提にしている．R > 2^53 では崩れる | Opus m3，Neon m1 | 採る | `root_hz as f64` は 2^53 を越えると exact でない．R の検査は `== 0` の拒否だけ（S/channel.rs:290）．VERIFIED．D_p = 0 では `whole` も `ff·0` も 0 なので，条件が要るのは D_p > 0 の枝だけ | B §1 (B) の bit の条件 (3)，B §9 の CH-4 の文に「R ≤ 2^53」 |
| E6 | `cycles` の「NaN にならない」は門を通った後でだけ成り立つ（`fi − fri` が ∞ に溢れると `∞ · 0.0`） | Neon m1 | 採る | 門の中では `|f − f_r| < (rate_tx + rate_rx)/2 ≤ R` なので有限（式の上で．VERIFIED）．`field` は門を通らない成分で `cycles` を呼ばない（B §1 (B) の擬似 code）．guard は足さない | B §1 (B) の「全域」に一項 |
| E7 | A/B の比べ方で，`python/tests` が古い server を起動しうる | Opus m4 | 採る | `python/tests` は `EZSDR_SERVER` と `EZSDR_EXAMPLE_SERVER` の binary を起動する（python/ezsdr/_client.py:55-62，plan/maintenance/tools/gate.py:357，:389-390．build の command は gate.py:73 の `EXAMPLE_BUILD`）．VERIFIED．二つの木で target dir を共有すると古い binary が「Fresh」になる（workflow-ops.md:73 と同じ型．INFERRED） | B §2 の決め方 2，T §0 の全 suite の手順：木ごとに別の `CARGO_TARGET_DIR` で二つの binary を build し直し，path を渡す |
| E8 | 決め直す期待値の出所が書かれていない（B の出力を写すと golden が自分を参照する） | Opus m5 | 採る | B §2 の決め方 3 は「期待値を直させる」だけだった．VERIFIED（v2 の文） | B §2 の決め方 3，T §0，T §4 の末尾：(a) 独立な式（R1・R2 の ψ），(b) setup を条件の中へ戻す，のどちらかを行ごとに書く．今の表の行の出所も書いた |
| E9 | `rules.py` は A の木では通らない（`publish_rx` の呼び出しの行が変わり，P156 と N74S5-RXQ-PRE の anchor が B まで合わない） | Opus の注記 | 採る | anchor の張り直しは S1b-1 B（B §8，T §5.1）．VERIFIED（brief と test plan の上で） | B §8 の実装者の項，T §6：`rules.py` は sub-step の終わりにだけ |
| E10 | `s1b_w5` の rig は `s1a_w1` の二つの送信 stream の `ideal` の rig でよい．`clock_of` と `burst` は `tx/s0` を決め打ちしている | Neon m2 | 採る | 二つの stream の rig は MT/mock_channel/radios.rs:178-198（`profile: "ideal"`）．`clock_of`（radios.rs:633-638）と `burst`（MT/mock_channel.rs:343-345）は `s0` を決め打ち．VERIFIED | T §2.2.2：`x3xx` への切り替えを消し，stream を引数に取る局所の helper を書く |

## S1b-1 の sub-step review（Opus PASS with minors，Neon PASS with minors）
- 両者の minor 7 つ（C4 の `|`，`ch_04_the_field` の bit 一致の assert，`cycles` の doc，`s1b_w1` の継ぎ目と前提，`f64_mod`，CH-6 の `g_p`，S1B-19 の名）：採る．Sonnet が直し，Neon の fix re-check PASS．
- 遠隔の mutation：S1B-11 は COMPILE ERROR（`0.0` の型が決まらない）→ `0.0_f64`．phase3 の M50 は S1b で生き残った（stream のない送信 channel は grid がなく聞かれない）→ `mr_32_a_loopback` で channel 1 を自分の stream に入れ遅い burst で grid を持たせた．直した 31 行は 31/31．

## S1b-2 の sub-step review（Opus PASS with minors，Neon PASS with minors）
- Opus m1 = Neon m2（design/11 の Changes の行が「read but not yet applied」のまま）：採る．S1b 全体を書く一行に直した．
- Opus m2（MR-32 の言い回し）：採る．
- Opus m3 = Neon m1（`s1b_w5` が burst を受けたことを確かめない）：採る．Sonnet は `segments` section で確かめたが，Neon の fix re-check（PASS with minors）が「section は arm で作られるので空振り」と指摘．orchestrator が tx 1 も couple し，`retained().segments` を burst の前に 0，後に 2 と assert する形に直した（mock_channel 201 通過）．
- Opus m4（受信側の S1B-24 の双子）：採る．S1B-33．S1B の 33 行は 33/33．
- S1b-2 の遠隔の mutation（impact，base b8c80069）：1158/1158．

## S1b-3 の sub-step review（Neon FAIL：Major 1，Minor 2）
- Major 1（最初の capture が repeat の出始める前に始まる．untimed の送信は命令の先行時間 5 ms の後）：採る．orchestrator が `sdr.sleep(0.05)` を足した（他の例と同じ）．
- Minor 2（smoke test が applied の符号と set との一致を見ない．許容の注の式）：採る．
- Minor 3（env の about の理由が違う）：採る．
- fix re-check（Neon）：PASS．

## S1b の step-end code review（Astra high FAIL：Major 3，Minor 6．Neon FAIL：Major 1，Minor 2）
- Astra Major 1（有理数の grid で `point_at_or_before` の i128 の中間積が溢れる．今の Mock は整数 origin で起きないが CH-8 は有理数を許す）：採る．CH-3 と同じ有理数の演算に寄せ（積の前に約分，checked），溢れる場合の扱いを契約に書く．Astra の定数 transmitter の反例を regression test に．
- Astra Major 2 = Neon Minor 2（R > 2^53 で整数 Hz の剰余が丸めで狂う）：採る．orchestrator の判断：新しい拒否は足さず（拒否は owner の決定），仮数と指数から実の R に対する正確な剰余を求める（test の `f64_mod` と同じ考え）．境界前後の test．CH-4 の文はどの R でも exact と言える形に．
- Astra Major 3（例の `applied_hz` は Kernel の effective で装置の read-back ではない）：一部採る．X310 の DDC の分解能は約 0.05 Hz で許容 100 Hz より十分小さい．read-back を Manifest から引く仕組みは作らず，表の値が受け付けた周波数（effective）であることを明記し，README から実機の丸めを補正できるという主張を外す．
- Astra m1（shift を足した後の f64 の分解能が KL に無い）：採る．KL-62 に一文（文は着地で owner）．
- Astra m2（R1 の点番号の参照が production と同じ演算）：採る．独立に作った既知の点とその前後を問う test．
- Astra m3（捨てる 24 sample を smoke test が検出しない）：退ける．Mock では先頭はちょうど 0 で lag-1 の和に寄与しない．効くのは実機の過渡だけで smoke test では作れない．bench で見る．
- Astra m4（KL-17 の数値例は同じ rate のとき）：採る．文に条件を足す（着地で owner）．
- Astra m5 = Neon Major 1（KL-28 の `<landing date>`）：着地の日に置き換える（orchestrator）．
- Astra m6（複素 gain の変換式が二か所）：採る．crate 内の helper に一つ．bit は変えない．
- Neon Minor 3（`mr_32_a_loopback` の古い注と要らない late burst）：採る．S1b-2 で arm が grid を決めるので late burst を削り注を直す．M50 が殺されることは遠隔で確かめる．

## 直しの再確認（Opus FAIL：Major 2，Minor 3．Neon FAIL：Major 3，Minor 2）
- Opus Major A = Neon Major 3（S1B-34 が生き残る．Astra の反例は b と c の約分なしでも溢れない）：採る．約分がないと溢れる点を `ch_04_l` に足す（Opus：原点 0，周期 (2^62+1)/2^62，時刻 2^100/2^62．Neon：x = (2^100 − 1)/2^32，周期 (2^32+1)/2^32）．
- Opus Major B = Neon Major 2（表せない grid を黙って無音にするのは failure-collapsed-into-value）：採る．orchestrator の判断（Opus の推奨）：実の Run では届かない（送信は MockRadio だけ，origin は整数 tick，周期と受信 grid の分母は 10^9 以下〈TM-3 の上限 2^31〉，積は最悪 2^125）．CH-8 に producer の義務（分母と時刻の範囲）を書き，溢れたら `debug_assert!(false, "CH-4: …")`（CH-12 と同じ作法），release では `continue` を残す．join の拒否は採らない（grid は arm で決まり，溢れは時刻にもよるので join で判定できない．届かない道のために owner の判断の要る拒否を足さない）．`#[cfg(debug_assertions)] #[should_panic(expected = "CH-4")]` の test に S1B-40 を付ける．
- Neon Major 1（入力の `RootInstant` を約分しない，`gcd(a, c)` が無い，`at.minus_ticks(delay)` が unchecked）：採る．入力と (a, c) を約分し，`minus_ticks` を checked に（溢れは上と同じ debug_assert）．`arrival_instant` の origin と結果も約分．Neon の反例（x = (2^64+1)/2^64，origin = 1/2^64，period = (2^63+1)/(2^63+3)，m = 1）を test に．
- Opus Minor（「every fraction reduced」の言い過ぎ）：直した後の code に合う文にする．
- Opus Minor = Neon Minor 2（CH-4 の Test 行のカンマ）：採る．
- Opus Minor（gcd が sample・経路ごと）：実装者の計測（`s1a_d6` 0.05 s → 0.05 s）で受ける．直した後もう一度測る．
- Neon Minor 1（`integer_hz_mod` の shift < 0 の枝に test が無い）：採る．|f| < 2^52 の case と mutation の行．
- これは fix round の一回目の FAIL（production の Major）．次の round も production の Major で FAIL なら 2-FAIL cap（AGENTS.md §9 step 8）．

## 二回目の直しの再確認（Opus PASS with minors，Neon PASS with minors．Blocking・Major なし．2-FAIL cap に当たらない）
- 遠隔の mutation：S1B の行と影響する行 52/52（S1B-34 は gcd(b,c) を要する反例で kill）．
- Opus m1（CH-8 が `field` の `at` の分母を縛らない）：採る（orchestrator）．「a `field` call's `at` is a point of the receive grid」を足す．
- Opus m2（「terms at most 10^9」は分母だけ正しい）：採る（orchestrator）．「periods' denominators」に．
- Opus m3（arrival の assertion に test も行もない）：採る（orchestrator）．CH-4 の Test 行に「none named …，CH-8 の範囲で point が収まれば届かない」．
- Opus m4（`ch_04_p` の `expected = "CH-4: "` が緩い）：採る（orchestrator）．`"less a delay"` に．
- Neon Minor 1（`checked_minus_ticks` が `at` を約分せずに掛ける）：採る（orchestrator，一行）．test `ch_04_q`（tick 1 を 2^126/2^126 と書き 1000 tick の遅延：約分なしでは積 ≈ 2^136 で溢れ CH-4 の assertion で止まる，release では (0,0) で twin と違う）と行 S1B-45．最初の `ch_04_q`（5000·2^100/2^100）は約分なしでも溢れず S1B-45 が生き残った（mut-cr3）ので値を直し，約分を外して落ちること（channel.rs:439 の panic）を手元で確かめ，遠隔で S1B-44・45 が 2/2．
- 直しの再確認：Neon 単独（text・test・一行の分岐，AGENTS.md §9 step 8）．
