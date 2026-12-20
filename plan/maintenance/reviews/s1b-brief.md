# S1b brief（v3）：周波数の門，回転，遅延の位相，`phase_deg`，`frequency_shift_hz`，時計の口（plan 36）

- **v2**：plan review（Astra medium，Neon）を処分した結果は，同じ folder の `dispositions.md` にある．Q4 は owner が 2026-12-20 に (b) と決めた（§10）．
- **v3**：plan の再確認（Opus：PASS with minors，Neon：FAIL）の残りを入れた．処分は `dispositions.md` の「再確認（v2 → v3）」．再確認はこれで終わり（AGENTS §9 step 3）．Q5 も決まった（§10）．
- **危険：risky（はい）**．理由は三つある．(1) **lifecycle**：送信 channel の格子（`ChannelModel.clock`，M/channel.rs:91）を決める時を，「最初の segment の admit」（M/channel.rs:101-113）から「arm」へ移す．Medium と MR-33 の `fold` がこの格子を読む．(2) **fake/hardware の境**：CH-4 の model が変わり，MockRadio が聞くものが変わる．帯域が重なれば，周波数のずれを回転として聞く．S2 までは帯域の外を折り返して聞く（KL-17）．(3) **Vocabulary の署名**（`Medium::field`，`Transmitter`）が変わる．queue，deadline，identity，FFI の持ち主は変えない．設計 §18 の表は「risky いいえ」としていたが，(1) と (2) を数えていなかった．
- **設計**：`plan/maintenance/36-sim-impairments.md` の §6.2（伝搬路），§8.3（時計の口），§4.4（`frequency_shift_hz` の範囲と意味），§16（版の注記），§18（S1b の行，KL の表，末尾の回された test），§19 の owner 決定（Q2，Q-V5-1，Q-V5-2，Q-V5-3(2)，Q7′）．owner Q4 は 2026-12-20 に決まった．処分は `36-dispositions.md` の Astra B1，M5，N-§2，A-§5，まとめ-3，O-18，Q-V5-1．
- **行番号**は `13e8cc9a` で数えた（main `f90f7f81` も code は同じ）．略：S/ = `crates/ezsdr-sim/src/`，ST/ = `crates/ezsdr-sim/tests/`，M/ = `crates/ezsdr-mock-radio/src/`，MT/ = `crates/ezsdr-mock-radio/tests/`，K/ = `crates/ezsdr-kernel/src/`，R/ = `crates/ezsdr-radio/src/`，`11`/`09` = `design/11-simulation-channel.md`/`design/09-mock-radio.md`，KL = `KNOWN_LIMITATIONS.md`．
- **S1a の review で出た型を先に潰す**（`plan/maintenance/reviews/s1a-dispositions.md`）．型は五つある：失敗を値に潰すこと（C2，`mech:failure-collapsed-into-value`），溢れ，空振りの test（fault の `at_ns` は Run の始めから数える．arm の時刻が 0 だと origin と now が同じになる），`/tmp` の写しに残った `.git` と `.cargo`，mutant を `remote_mutate.py` の外で示すこと（#22）．どれも §5 の禁止に入れた．
- test plan は同じ folder の `test-plan.md`．owner に聞くことは §10．

## 1. 何をするか（推す形一つ）

### (A) 時計の口（S/channel.rs．Vocabulary）

1. 型を二つ足す（`#[derive(Clone, Copy, PartialEq, Debug)]`，field は pub）：
   ```rust
   /// A transmit channel's grid in true root ticks: point `m` leaves the antenna at `origin + m·period` and is sample `m − delay_samples` of its stream (CH-8).
   pub struct TxGrid { pub origin: RootInstant, pub period: Rational, pub delay_samples: u64 }
   /// The grid of the receive channel a field is asked for: its sample `n` holds the antenna point `n − delay_samples` (CH-4, MR-35).
   pub struct RxGrid { pub period: Rational, pub delay_samples: u64 }
   ```
   `period` は stream の比（root tick / sample）である．`delay_samples` は適用した path delay（MR-44）で，`period` と同じ格子の sample で数える．受信の対応は S4A-29 の `sample.saturating_sub(model.path_delay_samples)`（M/lib.rs:979）と同じ．S1b では，どちらの `delay_samples` も Medium は読まない．最初に読むのは S2 の予算 CH-9 で，S2 は凍結の前に来る．
   **設計から変えた所**（orchestrator が記録して進める）は二つある．
   - §8.3 は `delay` を root tick の有理数とした．しかし Kernel の `Rational` は 0 を持てない（`K/time/rational.rs:49-51`，VERIFIED）．一方，`ideal` の path delay は 0 である（R/channels.rs:880）．計画した値はどれも `D·period` の形なので（S4 の `D·T·G/(G+p)` も `D·period`：§12.1），sample 数で持てば exact で，全域を表せる．
   - 型は **`u64`** にする．負の遅延には意味がないので，型で塞ぐ（CH-1 の `delay_ns: u64` と同じ．Neon M4）．S2 で和をとるときは i128 に広げる．
   退けた案：`delay: RootInstant`（0 は持てるが，instant の型で長さを表すことになる．S2 の和の i128 も増える）．`Option<Rational>`（0 を `None` で表すので，意味が二重になる）．`i64`（負を型で塞げない）．
2. `Transmitter` に method を一つ足す．必須にし，default の body は書かない：
   ```rust
   /// Channel `channel`'s grid: `Some` from `arm` for the rest of the Run for a channel of a transmit stream, `None` for a channel in no stream (CH-8).
   fn grid(&self, channel: u16) -> Option<TxGrid>;
   ```
   default を `None` にすると，書き忘れた実装が黙って無音になる．必須にすれば，compile がすべての実装（`TxShared` と ST/sim_channel.rs の fake 三つ）を指してくれる．
3. 署名を `Medium::field(&self, rx: &Ident, channel: u16, frequency_hz: f64, grid: RxGrid, at: RootInstant) -> (f64, f64)` にする（S/channel.rs:375）．`frequency_hz` は受信の実の周波数 `f_r` である．MockRadio では，tune した値に shift を足したものになる．
4. **`phase_deg`**（CH-1．owner Q4 = (b)）：
   - `Coupling`（S/channel.rs:41-54）の `delay_ns` の後に `phase_deg: f64` を足す．`#[serde(default)]` を付け，schemars の範囲 −360..=360 と default 0 を書く．
   - `read`（S/channel.rs:66）で，gain の検査（:76-78，M05）の次に範囲を見る：
     ```rust
     if let Some((i, c)) = spec.couplings.iter().enumerate().find(|(_, c)| !(-360.0..=360.0).contains(&c.phase_deg)) {
         return Err(format!("CH-1: sim.channel.couplings[{i}].phase_deg: {} is not in -360 ..= 360", c.phase_deg));
     }
     ```
     この範囲の検査が有限性の検査を兼ねる．NaN と ±∞ は範囲に入らないし，JSON はそもそもどちらも運べない．validate では `ChannelCheck` が `CH-2: CH-1: …` にし（S/channel.rs:106），prepare では `MR-7: CH-1: …` になる（M/lib.rs:3276）．文の規則番号は §10 Q5 で決まった（`CH-1:`）．
   - `Path.amplitude: f64`（:248，:301）を `gain: (f64, f64)` に替える．`Medium::join` では次のように計算する：`let amplitude = 10f64.powf(coupling.gain_db / 20.0);`（M09 の anchor），`let angle = radios::fold_deg(coupling.phase_deg) * std::f64::consts::PI / 180.0;`，`gain: (amplitude * angle.cos(), amplitude * angle.sin())`．
   - `fold_deg`（S/radios.rs:659．今は private）を `pub(crate)` にして使う．度のまま [−180, 180) に畳むので，±360 は 0 に，−0.0 は +0.0 になる．`gain_table` の段も同じように畳み（S/radios.rs:694，:706），同じ式を使う（S/stage.rs:148-151）．`to_radians()` は使わない（`deg * (PI / 180)` なので丸めが違う）．
   - join は範囲を見直さない．read を通った spec を受けるという前提で，`gain_db` と同じ扱いにする．

### (B) model（S/channel.rs:375-411 の `field`）

lock の中で `sources` を集めるときに，`root_rate_hz` も写す．lock の外で，path ごとに文書の順で次を計算する：

```text
G_c = tx.grid(c)；None なら何も足さず，radiated も聞かない
x   = a − D_p
for (v, f) in radiated(c, x)                       // 点 m の成分の list．S1b では Option（C で list になる）
  門：(f − f_r).abs() < 0.5 * (rate(G_c.period) + rate(G_r.period))，rate(T) = R as f64 * T.den as f64 / T.num as f64
  m   = ⌊(x − G_c.origin) / G_c.period⌋           // CH-3 の式を有理の origin に広げたもの．origin.den = 1 なら今の sample_at_or_before と同じ値
  t_n = G_c.origin + m·G_c.period + D_p           // RootInstant（exact）
  ψ   = cycles(f, f_r, t_n, D_p, R)               // [0, 1]
  (s, c) = (TAU·ψ).sin_cos()；y = (v.re·c − v.im·s, v.re·s + v.im·c)
  re += g.re·y.re − g.im·y.im；im += g.re·y.im + g.im·y.re
```

`cycles` の整数 Hz の部分は，R を法として exact に落とす．`Δf·t` を f64 で掛けることはしない．v1 からの違いは，cast の前に f64 の `%` で R に落とすことで（Neon M2），これでどの有限値でも溢れず，飽和もしない：

```rust
fn cycles(f: f64, f_r: f64, t: RootInstant, d: i64, root_hz: u64) -> f64 {
    let (r, rh) = (i128::from(root_hz), root_hz as f64);
    let (fi, fri) = (f.trunc(), f_r.trunc());
    let (ff, frf) = (f - fi, f_r - fri); // exact
    let (fm, frm) = ((fi % rh) as i128, (fri % rh) as i128); // `%` is exact; |fm|, |frm| < R
    let (q, rem) = (t.num.div_euclid(t.den), t.num.rem_euclid(t.den));
    let whole = (mul_mod(fm - frm, q, r) - mul_mod(fm, i128::from(d), r)).rem_euclid(r);
    let x = whole as f64 / rh + (fi - fri) * (rem as f64 / t.den as f64) / rh + (ff - frf) * (t.num as f64 / t.den as f64) / rh - ff * d as f64 / rh;
    x.rem_euclid(1.0)
}
/// `a·b mod m` in `[0, m)` for `0 < m < 2^64`: both factors are reduced first, so the product fits `u128`.
fn mul_mod(a: i128, b: i128, m: i128) -> i128 {
    ((a.rem_euclid(m) as u128 * b.rem_euclid(m) as u128) % m as u128) as i128
}
```

- **全域**：有限の `f` と `f_r`，`u64` のどの R ≥ 1，D_p ≥ 0，どの `RootInstant` でも，溢れず，飽和せず，panic しない．`fm − frm` は (−2R, 2R) に入り，`mul_mod` の積は 2^128 未満になる．Vocabulary が呼び手に求める前提は「有限」だけである．
  - ψ が有限で [0, 1] に入るのは，門を通った後で呼ぶからである（門の中では `|f − f_r| < (rate_tx + rate_rx)/2 ≤ R` なので `fi − fri` は有限）．`cycles` を単独で呼び，`fi − fri` が ∞ に溢れると（例：f = 1.7e308，f_r = −1.7e308），`∞ · 0.0` か `∞ − ∞` で NaN を返しうる．`field` は門を通らない成分で `cycles` を呼ばない（Neon 再確認 m1）．
- **精度**：R ≤ 2^53 のとき，ψ の誤差はおよそ `(|ff − frf|·t_n/R + |ff|·D_p/R + 2)·2^-51` cycle 以下になる．
  - test の定義域（|f|, |f_r| ≤ 1.2·10^12，t_n/R ≤ 10^6 s，D_p/R ≤ 10^6 s，rate ≤ R）では 10^-9 cycle 以下．
  - MockRadio で届く値：|f| ≤ 1.1·10^12（`ideal` の上限 10^12 に shift の 10^11 を足した値，R/channels.rs:871-882），R は profile の root（2^53 以下）．x3xx の周波数は 1 Hz 刻みなので（R/x3xx.rs:171-180，289-302），`ff = 0` になり遅延の項は exact になる．
  - 定義域の外では誤差が線形に増える．長い Run（t_n/R > 10^6 s）や，小数 Hz の周波数に長い遅延が付く場合（`delay_ns` は 2^62 まで取れる．2^62 ns では約 10^-6 cycle）がそうである．
- **門を先に見る**：NaN と無限は門で落ちて無音になる（`NaN < x` は偽，`∞ − ∞` は NaN）．
- **bit の条件**（v1 の主張を言い直した．Astra M1）：path の寄与が今の `amplitude * sample` と bit で同じになるのは，次の三つがそろうときである．
  - (1) `f == f_r`（bit で等しい）．
  - (2) `phase_deg` が +0.0 に畳まれる（0，±360，−0.0）．
  - (3) D_p = 0，または R ≤ 2^53 で，f が整数 Hz で `f·D_p ≡ 0 (mod R)`．R > 2^53 では `root_hz as f64` が R と等しくならないことがあり，`fi % rh` が R と違う法で落ちるので，ψ が 0 にならない（Opus 再確認 m3，Neon 再確認 m1．R は `> 0` のほかに上限がない：S/channel.rs:290）．MockRadio の profile の root はどれも 2^53 以下である．

  このとき `x` は ±0.0，ψ は ±0.0，`(s, c) = (±0.0, 1.0)`，`g = (A, +0.0)` になる．項は `A·v` と符号つきの 0 の分しか違わず，その違いは +0.0 から始まる累算が吸う．f が整数 Hz でなく D_p > 0 のときは，`f·D_p/R` が整数でも，f64 の二つの項の丸めで ψ が 0 から 2^-50 cycle ほどずれる（Astra の反例：f = 244 140.625 Hz，D_p = 7 999 995 904）．この組は bit で同じにはしない．exact にするには 2^s·R を法とする剰余積が要り，得るものに見合わない．owner Q2 は，周波数と遅延の組で既存の Run の値が変わることを受けている（`dispositions.md` D3）．
- **変わる既存 test は推測で決めない**．§2 の手順で全 suite を流して決める．
- `m` と `t_n` の i128 は CH-3 と同じ扱いにする（exact で，検査はしない）．S1b で MockRadio が渡す origin はいつも `den = 1` で，桁は `radiated` が同じ瞬間に計算する `sample_at_or_before`（M/channel.rs:224）と同じになる．S4 で有理の origin が来るときの定義域は，S4 の brief で決める（§12.4 の 5）．

### (C) `frequency_shift_hz`（11 CH-13，S/radios.rs）

- `TxChannel`（:97-111）と `RxChannel`（:114-123）に `frequency_shift_hz: f64` を足す．default は 0 で，`#[serde(default)]` と schemars の範囲 ±1e11 を付ける．置き場は delay の後，`stages` の前．
- **S1b-1 の A**では，struct の field と schema だけを足し，手書きの reader（`parse_tx_channel` :383，`parse_rx_channel` :402）は literal に `0.0` を入れるだけにする．**B**で `TX_CHANNEL_FIELDS` と `RX_CHANNEL_FIELDS`（:25-26，同じ順）と match に鍵を足し，次の順で読む．
  - まず `parse_number`（:545）を使う．数でなければ `CH-13: <path>.frequency_shift_hz: must be a number`．
  - 次に `(-1e11..=1e11).contains(&x)` を見る．外なら `CH-13: <path>.frequency_shift_hz: <x> is not in -1e11 ..= 1e11` で拒む．形は `parse_db`（:549）と同じで，文は §10 Q1．
- JSON には NaN も無限もない（serde_json はどちらも読まない）．Rust で `json!(f64::NAN)` と書くと `null` になり，「must be a number」で拒まれる．§18 で回された「NaN の拒否」は，この道で確かめる．
- 11 CH-13（:124）の「No other key is in this shape: …」から `frequency_shift_hz` を除く．`schemas/sim/radios.v1.json` と `channel.v1.json` は再生成する（`EZSDR_UPDATE_SCHEMAS=1` で `se_12_schema_freeze` を流す）．版も `SCHEMA_CHANGELOG.md` も触らない（AGENTS §6）．

### (D) MockRadio

1. **格子は arm で決める**（MR-9．S1b-2）．
   - `arm` の送信 stream の loop（M/lib.rs:3416-3440）の頭にある `let (_, rate) = self.stream_set(Direction::Tx, k, &self.config);` を `let (channels, rate) = …` にする．この行は anchor ではない．
   - `register_sample_clock`（:3424）が成功した後，`self.tx[k].plan` が `Some`（channel mode）なら plan の lock を一度だけ取り，`channels` のすべての channel に `channel_models[n].clock = Some((origin, ratio))` を入れる．
   - admit（M/channel.rs:108-109）の set と `debug_assert!` は残す．同じ値を入れるだけの no-op になるが，segment が arm の clock の上にあることを確かめ続ける．
   - `ChannelModel.clock` の doc（:91）も直す．
2. `impl Transmitter for TxShared`（M/channel.rs:214）に `grid` を書く．plan の lock を取り，`channel_models.get(c)?.clock?` から次を返す：`TxGrid { origin: RootInstant::tick(origin), period: ratio, delay_samples: u64::try_from(model.path_delay_samples).expect("MR-44: an applied path delay is not negative") }`．S1b-1 では今の `clock` を読む．
3. **shift**（S1b-2）．
   - `ChannelModel` と `RxChannelModel`（M/channel.rs:84-93，:248-255）に `frequency_shift_hz: f64` を足す．値は prepare（M/lib.rs:3313-3345）で `radio_spec` のその channel から取り，なければ 0.0 にする．
   - literal は四か所ある．prepare の `ChannelModel`（:3336-3343）では，field を `clock: None,` の**後**に置く．S1A-20 の anchor は `path_delay_samples: applied,` と `clock: None,` の二行なので，その間に入れない．ほかは prepare の `RxChannelModel`（:3321），`clone_plan`（M/channel.rs:463．`frequency_shift_hz: m.frequency_shift_hz`），unit test（:394，:416）．
   - **shift を足すのは，Medium に周波数を渡す二か所だけ**：`radiated` の `frequency_hz: frequency + model.frequency_shift_hz`（M/channel.rs:241）と，`publish_rx` の `f_r`（M/lib.rs:980）．
4. `publish_rx`（M/lib.rs:973-981．S1b-1）．
   - channel の loop の中，sample の loop の前に `let receive = RxGrid { period: ratio, delay_samples: u64::try_from(model.path_delay_samples).expect("MR-44: an applied path delay is not negative") };` を置く．
   - sample の loop の中では `let f_r = model.frequency_hz.at(stamp) + model.frequency_shift_hz;` とする（S1b-1 では `+ …` を書かない）．呼び出しは `mode.medium.field(&mode.fragment, logical as u16, f_r, receive, antenna)` にする．
   - この呼び出しの一行は S1b-1 で決め，S1b-2 では変えない（P156 と N74S5-RXQ-PRE の anchor．§8）．
5. **test の hook**（S1b-2 の A）：`#[doc(hidden)] pub fn tx_grid(&self, channel: u16) -> Option<TxGrid>`．`retained()`（M/lib.rs:747-762）と同じく契約のない hook で，channel mode でなければ `None` を返す．
6. **Q-V5-1 の確認（VERIFIED）**．MockRadio が周波数を報告する所は三つある．
   - (i) `PrepareReport.effective`：`prepare` の config で，環境を読む前にできている（M/lib.rs:3176-3389）．`coerce(&self, device, request)`（R/channels.rs:634）は環境を受け取らない．ここから Kernel の `applied` と Python の getter（`python/ezsdr/session.py:492-520`）に出る．
   - (ii) **受信の** `segments` の行の `values`（M/lib.rs:1586-1599，:1618-1641．送信の行は `values` を持たない：09 MR-27 :194）．
   - (iii) 段の `Begin`：受信は timeline から（M/lib.rs:994），送信は staged value から（:2753）作る．

   event，block header，SigMF は周波数を持たない（KL-30）．Medium に周波数を渡すのは (3) の二か所だけなので，shift をそこでだけ足せば，報告はすべて名目のまま残り，原則どおりになる．shift そのものは環境の逐語（SB-27）として Manifest に残る．段の `Begin` を名目にするのは，`gain_table` が tune した周波数で測った表だからである（外部 LO で変換していても，radio の表は radio の周波数で引く）．

### (E) 例：`python/examples/cfo_estimate.py`（設計 §1-2 (4)，§18．S1b-3）

- CFO は tune をずらして作る．`frequency_shift_hz` は模擬だけの鍵なので使わない（EA-18）．
  - 送信 channel 0 を `f`，受信 channel 0 を `f − Δ` に tune し，送信は定数を repeat する．
  - 受信を capture し，各 capture の**先頭 24 sample を捨てて**から（KL-47 の settling head．x3xx の 1 MS/s で 24．M/profile.rs:106-111），`Δ̂ = angle(Σ y[n+1]·conj(y[n]))·rate/(2π)` を求める．lag は 1 で，範囲は ±rate/2．
  - Δ ごとに `set`，`estimate`，`error` を表にして出す．
  - 次の Δ へは，受信の stream を止めて `start(frequency=…)` で移る（`test_ea_16_rx_start_retunes_a_stopped_stream` と同じ道）．
- Δ は受信の帯域の中に置く（|Δ| ≤ 0.3·rate）．実機の DDC の通過域に入り，KL-17 の折り返しも避けられる．
  - 模擬では 1 MS/s，`f = 1 GHz`，Δ ∈ {−250 kHz, −1 kHz, +1 kHz, +50 kHz, +250 kHz}．quick では −250 kHz と +1 kHz で，符号を両方見る．
  - 比べる相手は頼んだ Δ ではなく，報告された tx と rx の周波数の差にする．x3xx の格子で丸められても，実機でも，同じ式で比べられる．
- 形は他の例に合わせる．
  - `main(quick, runs_dir, figures)` が `{"rows": [{"set_hz", "applied_hz", "estimate_hz"}, …]}` を返し，`_common.profile("cfo_estimate", …)` を使う．
  - `env/cfo_estimate.json` には，`sim.channel` の coupling と雑音と `expect` を置く．coupling の `delay_ns` は µs の倍数でない値にして，遅延の位相が入っても推定が変わらないことを見せる．
  - 図は任意．
- `.py` には `v58_10` の禁止語を書かない（`mock`，`Mock`，`x310`，`ideal`，`sim.channel`，`sim.seed`，`sim.faults`，`sim.radios`，`ezsdr.radio` など：`crates/ezsdr-acceptance/tests/v58.rs:109-125`）．
- `python/examples/README.md` に一段を足し，smoke test は `python/tests/test_examples.py` に置く．
- 実機（X310 の loopback．送受は同じ基準を使う）では，推定は報告された二つの周波数の差に Hz の桁で合うはず（INFERRED．§7，§10 Q3）．

## 2. 変える所

| file | 何 | sub-step |
|---|---|---|
| S/channel.rs | `TxGrid`，`RxGrid`，`Transmitter::grid`，`Coupling.phase_deg`，`field` の署名（1 A）．`read` の `phase_deg` の範囲，`Path.gain`，model，`cycles`・`mul_mod`・点の helper（private），`field` の rustdoc（:370-374）（1 B） | 1 |
| S/radios.rs | `frequency_shift_hz` の field（1 A），鍵の list・match・範囲（1 B），`fold_deg` を `pub(crate)` に（1 B） | 1 |
| `schemas/sim/channel.v1.json`，`radios.v1.json` | 再生成（1 A） | 1 |
| ST/sim_channel.rs | fake 三つに `grid`，`coupling()`（:20-21）に `phase_deg`，`field` のすべての呼び出しに `RxGrid`（1 A）．`ch_04_the_field…` の書き直し，新しい `ch_04_d`〜`ch_04_k`，`ch_01_reader` の行，`ch_01_schema_pins_the_phase_range`，`ch_02_check` の行（1 B） | 1 |
| ST/sim_radios.rs | `ch_13_reader_refuses` の行（:279-281），新しい reader の test，`ch_13_check` の行，schema の pin（:217-231）（1 B） | 1 |
| M/channel.rs | `TxShared::grid`，unit test（:677-702 の `i144_u4_…`）（1）．shift の field と `radiated`，`clone_plan`（:463），unit test（:394，:416），`clock` の doc（2） | 1，2 |
| M/lib.rs | `publish_rx` の `RxGrid` と `f_r` の行（1）．arm の格子，prepare の shift，hook（2） | 1，2 |
| MT/mock_channel.rs | `mr_33_a_receiver…` の注（:928）（1）．rig の `prepare()`（:213-271）が `PrepareReport` を捨てずに持つ field を一つ（2） | 1，2 |
| MT/mock_channel/radios.rs（S1a の module．`random_component`，`stage_rig`，`staged`，`clock_of`，`switch_burst`，Recorder をそのまま使い，restart には `s4a.rs:38,42` の `start_rx`・`update` を使う） | `s1b_w1`，`s1b_w6`，`s1b_w9`（1）．`s1b_w2`〜`s1b_w5` と参照 R2（2）．`s1a_d8_d9_prepare_refusals` の文（:366）（1） | 1，2 |
| `design/11` | CH-1，CH-4，CH-8，CH-13，C4，C10，:7，:25，:38，:162，:195，Changes（§9） | 1，2 |
| `design/09` | MR-9，MR-32，MR-33，MR-35，MR-44，Changes | 2 |
| `plan/phase3/tools/mutations.json` | M09，M10，M29，M73，M77 の anchor | 1 |
| `plan/maintenance/tools/mutations.json` | P156，N74S5-RXQ-PRE の anchor（1），新しい `S1B-*`（1，2） | 1，2 |
| `python/examples/cfo_estimate.py`，`env/cfo_estimate.json`，`README.md`，`python/tests/test_examples.py` | 例と smoke test | 3 |
| KL | 冒頭の表（:24），KL-17（:278-283），KL-28（:385-390），新しい KL-62 | 3 |

**既存の Run で結果が変わる所**：

- **言い直した条件**（§1 (B) の bit の条件）の外にある path だけ，値が変わる．変わるのは，門の中で `f ≠ f_r` の path，`f·D_p/R` が整数でない path，`phase_deg` が 0 に畳まれない path，小数 Hz で D_p > 0 の path．
- **手がかり（決め手ではない）**：
  - repo の test と例で 0 でない `delay_ns` は，1（`ch_04_a`．root 250 MHz で 1 tick，1 GHz），100（`ch_04_b`．1 GHz），1 000（acceptance．1 GHz），25 000 と 40 000（例．1 GHz），6·10^6，1.2·10^7，2·10^7（MT/segments．1 GHz と 1.001 GHz）だけだった．どれも整数 Hz で `f·D_p/R` は整数になる（v1 で grep した）．
  - 門のちょうど上にいる既存の test が二つある：`i144_t1_…`（MT/mock_channel/segments.rs:1290．1 MHz のずれで，送受とも 1 MS/s）と，`ch_04_the_field…` の `c`．どちらも狭義の `<` なので無音のまま．前者は変えずに残す（`<=` の mutant を殺す）．
  - 門の中に入る既存の組は `ch_04_the_field…` の `d`（+1 ULP）だけ．
- **決め方**（Astra M1．推測で期待値を直さない）．
  1. S1b-1 の A の木で全 suite（`cargo test --workspace`．acceptance を含む．それと `python/tests`）が緑であることを確かめる．
  2. B の木でも全 suite を流す．実装者は落ちた test を全部，落ちた assert の行といっしょに報告する．直してよい期待値は test plan §4 の表にあるものだけ．
     - **`python/tests` は，流す木で build した server で流す**（Opus 再確認 m4）．`python/tests` は `EZSDR_SERVER` と `EZSDR_EXAMPLE_SERVER` の binary を起動する（python/ezsdr/_client.py:55-62，plan/maintenance/tools/gate.py:357，:389-390）．A と B のそれぞれで，流す直前にその木で `cargo build -p ezsdr-server -p ezsdr-acceptance --bin ezsdr-server --bin ezsdr-example-server`（gate.py:73 の `EXAMPLE_BUILD`）を行い，その build の二つの path を `EZSDR_SERVER` と `EZSDR_EXAMPLE_SERVER` に渡す（gate の py314 と同じ形）．二つの木は別の `CARGO_TARGET_DIR` で build する．同じ target dir を共有すると，もう一方の木の binary を「Fresh」として使うことがある．
  3. orchestrator が，落ちた test を一つずつ言い直した条件と照らして分ける．
     - 条件の外の path による変化なら，期待した変化として test plan §4 に理由を書き足し，実装者に期待値を直させる．
       **新しい期待値は B の出力から写さない**（写すと golden が自分自身を参照する．Opus 再確認 m5）．test plan §4 の行ごとに，新しい値の出所として次のどちらかを書く．(a) 実装と独立な式（R1 か R2 の ψ と同じ計算．test の中の参照の helper で出す）．(b) setup を変えて，その test を bit の条件の中へ戻すこと（例：遅延を整数 cycle にする，`f_r` を `f` にそろえる）．このときは期待値を変えない．golden hash のように式で出せない値は (b) にする．
     - 条件の中の path の変化なら不具合として扱う．
  4. S1b-2 も同じ手順で進める．shift のない Run の値は S1b-1 の B と bit で同じはず．

## 3. 操作の列と期待

| # | 列 | 期待 | 根拠 |
|---|---|---|---|
| 1 | 今の Run（shift なし，Δf = 0 か帯域の外，`phase_deg` なし，遅延は 0 か，整数 Hz で整数 cycle） | sample は bit で今と同じ | §1 (B) の bit の条件（VERIFIED：式の上で） |
| 2 | loopback で tx `f`，rx `f − Δ`，`|Δ| < (r_tx + r_rx)/2` | 聞こえ，`e^{+j2πΔt_n}` で回る | CH-4．実機も通過域の中では同じ（INFERRED：同じ基準の LO） |
| 3 | `|Δ| ≥ (r_tx + r_rx)/2`（ちょうど辺を含む）．辺の 1 ULP 内側 | 辺とその外は無音，1 ULP 内側は聞こえる | 実機では filter で落ちる（INFERRED） |
| 4 | `r_rx/2 ≤ |Δ|` で門の中 | 模擬は折り返して聞く．実機は DDC が弱める | KL-17 の Ceiling（S2 まで．まとめ-3） |
| 5 | `delay_ns` で `f·τ_p` が整数でない | `e^{−j2πf·D_p/R}`．`D_p` は切り上げた tick | owner Q2．実機では cable の位相（INFERRED） |
| 6 | `phase_deg = θ`（−360..=360） | 一定の `e^{jθ}`．±360 と −0.0 は 0 と bit で同じ | CH-1，owner Q4 |
| 7 | `phase_deg` が範囲の外（例 400，360 の 1 ULP 上） | validate が `CH-2: CH-1: sim.channel.couplings[<i>].phase_deg: …` で拒む（KC-7）．prepare では `MR-7: CH-1: …` | owner Q4，§4 |
| 8 | tx（または rx）の channel に `frequency_shift_hz = s` | `f + s` で門と回転を判定する．報告は名目のまま（`effective`，受信の `values`，`Begin`） | §1 (D) 6（VERIFIED） |
| 9 | shift が範囲の外か，数でない | validate が CH-13 で拒み（KC-7），prepare では MR-7 | §4 |
| 10 | `sim.channel` のない Run に shift | prepare で MR-44（今の文のまま） | 09 MR-44 |
| 11 | `ideal` で shift | 通す | 設計 §4.4 |
| 12 | 格子の上にない tick（17）で arm．rate の違う二つの送信 stream | どちらの stream の channel も，最初の burst の前から `grid = Some { origin = lattice(now, 比)（now ではない）, period = 比, delay_samples = 適用した n_tx }`．stream のない channel と arm の前は `None` | B1．hook で見る |
| 13 | burst の間で tx の周波数を変える（RM-21） | 門も回転も，その点の sample の瞬間の周波数＋shift で判定する（点ごと） | MR-32，MR-33 |
| 14 | repeat の wrap，switch（MR-42），tx の Stop と次の burst | 回転は `t_n` だけの関数なので，どの境でも戻らない | Q7′ |
| 15 | 受信を止め，別の周波数で start する | 新しい segment から新しい `f_r` で回る．位相は `t_n` で決まり，0 から始まらない．報告は新しい名目の周波数（shift は足さない） | MR-33，MR-34 |
| 16 | 一つの送信を，rate の違う二つの radio の受信が聞く | 門はそれぞれの `RxGrid.period` で判定する（同じ Δ で片方は無音，片方は聞こえる） | O-18 |
| 17 | stream のない送信 channel への coupling | 無音（今と同じ）．`radiated` は聞かれない | 設計 §6.2，owner Q-V5-3(1) |
| 18 | 二つの radio が Medium を共有する | b の受信は a の arm で決まった格子を読む．arm はすべて RUN の前に終わる | INFERRED（Kernel は arm を終えてから step する） |
| 19 | MockRadio のいない Run（UHD だけ）に `sim.radios` の shift か `phase_deg` | validate は形と範囲を見る．適用するものはない | KL-20（今の文） |

hardware の前提で VERIFIED のものはない．2〜5 の実機の振る舞いは INFERRED で，確かめるなら例の bench（§7）で行う．

## 4. 拒否と EA-16，user spec

- 新しい拒否は二つある．どちらも S1a で確かめた今の `RunEnded` の道を通る（`K/coordinator/pipeline.rs:299-301`，`design/06-kernel-coordinator.md:240`．Python は EA-10 と，EA-16 の例外の表 `design/16-easy-api.md:157`）．新しい例外の型，Python の行，EA の文はない．
  - CH-13：`frequency_shift_hz` が範囲の外．validate では `RadiosCheck` の違反が `KC-7: not admitted: …` になり，prepare では `MR-7: CH-13: …` になる．数でない値は今の `parse_number` の文で拒む．
  - CH-1：`phase_deg` が −360..=360 の外（owner Q4）．validate では `ChannelCheck` の `CH-2: CH-1: …`，prepare では `MR-7: CH-1: …` になる．
- 拒否しないもの：`ideal` での shift，帯域の外のずれ（無音になる．実機と同じ），受信の Nyquist の外で門の中にあるずれ（折り返して聞く：KL-17）．
- user spec：`frequency_shift_hz` と `phase_deg` は BindingProfile の環境にあり，Spec には現れない（§3 の「Intent と binding は別」）．例はどちらも書かない（EA-18，`v58_10`）．

## 5. 状態機械の規律と禁止

- (a) 合成の状態に二つ目の意味を載せない．格子は `ChannelModel.clock` 一つで持ち，意味は「その channel の stream が arm で登録した clock」だけにする．書くのは arm だけで，admit は値が等しいことを確かめる．shift は channel ごとの定数で，timeline も update class も持たない（RM-21 は触らない）．
- (b) 門，回転，遅延の位相は `ezsdr-sim`（Medium）にだけ書く．MockRadio は周波数と格子を渡すだけで，自分では回さない（`mech:radio-rule-implemented-twice`）．UHD Module は Medium を持たないので変わらない．`ezsdr-radio` に移す共有規則はない．

**禁止**（S1a の review と ledger から）：
1. 実行中に新しい失敗の道を作らない．`field` は失敗しないままにする（失敗の口は C の MR-45）．算術は全域で定義する（整数部は exact な剰余，残りは f64）．新しい code では，`unwrap_or`，`saturating_*`，`as u64` で溢れや負を隠さない（`mech:failure-collapsed-into-value`）．saturation は CH-3 に書かれた点の添字の一つだけ．`delay_samples` の u64 への変換は `expect` にする（MR-44 の不変条件：値は S1a の範囲（u16）と profile の定数から来るので負にならない．R/x3xx.rs:214-216）．
2. `Transmitter::grid` に default の body を書かない．
3. shift を timeline，設定，`segments` の行，`Begin`，event，Manifest の device の節に入れない．Manifest に残るのは環境（SB-27）としてだけ．
4. 回転には点の絶対の瞬間 `t_n` を使う．burst，segment，block の始めからの時間や，評価の回数を使わない．
5. `Δf·t` と `f·D_p` を f64 で掛けない．整数部を R に落とす前に i128 へ cast しない．
6. Medium で格子を cache しない．`grid` と `radiated` の呼び出しをまたいで lock を持たない（CH-8）．
7. 式は CH-4 にだけ書く．MR-33 と MR-35 は CH-4 を引くだけにする（`mech:fact-stated-twice-in-spec`）．shift の範囲は CH-13 に，`phase_deg` の範囲は CH-1 にだけ書く．
8. test の規律．
   - 「無音」を確かめる test には，同じ rig で帯域の中なら聞こえることを確かめる陽性の対照を置く．「聞こえる」は値が 0 でないことまで確かめる．「無音」は exact な 0 で確かめる．
   - 乱数の test は固定の seed（`SimRng`）を使い，落ちたら seed を出し，網羅の下限を assert する（`mech:unseeded-random-test-oracle`）．wall clock は使わない．
   - 空振りを防ぐ：mutant が変える量（arm の時刻と origin，遅延，stream の数など）は test の中で前提として assert する（例：`assert_ne!(now, origin)`）．fault を使う test では，`at_ns` が Run の始めから数えられることに注意し，届かせたい sample より後に置く．
9. mutant は実装者が当てない（checkout にも `/tmp` の写しにも当てない）．mutant を流すのは orchestrator だけで，`remote_mutate.py` を使う（AGENTS §7，S1a #22）．test を `/tmp` の写しで流すときは，先に `.git` と `.cargo` を消す（共有の target dir が古い「Fresh」の binary を返す）．
10. `python/examples/*.py` に `v58_10` の禁止語を書かない．
11. 新しい行は既存の mutation の anchor の文字列を写さない（`rules.py` はどの anchor も一度だけ一致することを確かめる）．近くにある anchor は次のとおり．
    - S/channel.rs：M05，M06，M11，M17，M19，M20，M12，M13，M23，I144-01〜08．
    - M/channel.rs：P169，M34，O1-M7a/b，RP1-31，M62，M53，M48，P155，M50，I144-16，I144-17，I144-41，I144-36（`let Some((origin, ratio)) = model.clock else { continue };`．`grid` で写さない）．
    - M/lib.rs：S4A-29，P1400，M55，S1A-20，S1A-21，S1A-24，P171，P158，P160，M33，M59，P164，P174，M71，M75，V05，P136，N47S4-42，M40（arm の格子で V05，P136，N47S4-42 の行を写さない）．
    - S/radios.rs：S1A-1〜16，39，41，42．

## 6. Mock と UHD

- UHD Module は変わらない．Medium を持たず，周波数の報告も今のまま（KL-30）．
- parity．
  - 帯域の中のずれは，実機と同じように聞こえるようになる（今の「1 Hz で無音」は実機より厳しかった．C4）．
  - 受信の帯域の外で門の中にあるずれは，実機より緩い（S2 まで．KL-17．設計で受けた：まとめ-3）．
  - 遅延の位相は cable の位相に当たる（INFERRED）．
  - `frequency_shift_hz` は模擬だけの鍵で，実機では外部の board と LO が同じことをする（KL-62）．

## 7. hardware test と bench

- 影響を受ける既存の hardware test はない（VERIFIED：`#[ignore]` の test は `crates/ezsdr-radio-uhd/tests/hardware.rs` などにあるが，どれも Medium にも `sim.*` にも触れない．grep で確かめた）．実装者の監査表は「なし」でよい．
- 新しい bench は任意で一回行う：`cfo_estimate.py` を X310 の loopback で流す（§10 Q3）．送信の前に owner が 30 dB 以上の減衰器を確かめ，bench の host の負荷も見る（`plan/maintenance/bench-env.md`）．

## 8. 実装者，sub-step，mutation

| sub-step | A（土台．振る舞いは今のまま．全 suite が緑） | B（本体） | 実装者（workflow-ops §1） | review |
|---|---|---|---|---|
| **S1b-1** | §1 (A) の型，`grid`，署名，`Coupling.phase_deg` の field，shift の struct の field，schema の再生成．fake と `TxShared::grid`（今の `clock` を読む），`publish_rx` の新しい行（shift なし），呼び出しと literal の手当て．model は今のまま（門は等号，回転なし，`gain` は振幅だけ，`grid` は聞かない） | test plan §2.1 を A の木で落とす → §1 (B)，`phase_deg` の範囲と畳み，shift の reader → §2 の手順で全 suite．11 の S1b-1 の文（§9），phase3 の行と P156・N74S5-RXQ-PRE の anchor，`S1B-*` の行 | **DeepSeek**（純関数で，code と test と場所を brief と test plan が決めている） | Opus＋Neon（model を変える） |
| **S1b-2** | channel model の shift の field（prepare ではまだ読まず 0.0），`clone_plan` と unit test の literal，hook `tx_grid`（`clock` を読む），rig の `PrepareReport` の field | test plan §2.2 を A の木で落とす → prepare の読み込み，二か所の足し算，arm の格子 → 全 suite．09 の文，CH-8 の「arm から Some」の文と CH-13 の shift の意味の文（§9） | **DeepSeek**（arm の場所，lock を一度取ること，shift を足す二か所，literal の置き場を決めてある） | Opus＋Neon |
| **S1b-3** | — | smoke test を先に書く → §1 (E)，KL（§9） | **Sonnet**（推定器と実機の道は，実装者に任せる判断が残る） | Neon（production の code を変えない） |

- 順は 1 → 2 → 3 で，どの段の終わりでも緑にする．sub-step は `work/<step>` の局所 commit にし，squash して一度に着地する．途中で「受けるが効かない鍵」（S1b-1 の shift）ができるが，利用者には届かない．
- **各 sub-step の終わりにやること**．
  - 実装者：`cargo fmt --all`，`cargo test --workspace --no-run`，その段の test，§2 の手順の全 suite（S1b-3 では `python/tests` も），`python3 plan/maintenance/tools/rules.py --base 13e8cc9a` が 0 件．`rules.py` は各 sub-step の終わり（B の後）にだけ求め，A の木では求めない．S1b-1 の A は `publish_rx` の呼び出しの行を変えるので，P156 と N74S5-RXQ-PRE の anchor は B で張り直すまで一致しない（Opus 再確認の注記）．新しい test は test plan の種別のとおりに書く．「赤」の test は A の木で落とし，落ちた assert の行を引用する（DeepSeek の task の決まり）．
  - orchestrator：review の前に，その段の行（`impact_rows.py --base <sub-step の始まり>`）を `remote_mutate.py` で流す．生き残りは 0 でなければならない．生き残った行は test の空振りとして test を直す（行を消して済ませない．S1a では S1A-31 と 34 の空振りが landing の直前に見つかった）．step 6 では `remote_mutate.py all` を流す．
- 消した test の名は，`mutations.json` の `new` と `filter` で grep する．今は消す test はない．書き直す `ch_04_the_field…` は名を残す．
- **行の見込み**（v1 の約 1 250 を言い直す）：約 1 650．
  - 内訳：production 約 250（`ezsdr-sim` 約 165，MockRadio 約 85），test 約 1 150，例と Python 約 140，spec と KL 約 110．
  - sub-step ごと：S1b-1 が約 1 100，S1b-2 が約 380，S1b-3 が約 200．どれも 1 段 1 500 の目安の中にある．
  - §18 の約 670 を越える理由：二つの参照 model，例，plan review で足した境・restart・二つの stream と radio の test．
- mutation の行は test plan §5 に置く（数はそこにだけ書く）．
- 費用：path と sample ごとに，lock が一つ，i128 の除算が四つ，`sin_cos` が一つ増える．`cargo test --release -p ezsdr-mock-radio --test mock_channel s1a_d6` の wall time を前後で一度ずつ測り，gate の記録に残す（閾値は置かない．KL-19 の数字は S2 で書く）．
- **S2 へ送ること**：S2 の最初の予算の test で `RxGrid.delay_samples` を固定する（Astra §3）．

## 9. spec と KL の文（DA-1．規則 ID は変えない）

- **11 CH-1**（S1b-1）：`Coupling` の形に `phase_deg: num in −360..=360, default 0` を足す．reader の拒否に「`phase_deg` が範囲の外」を足す．CH-4 の `A_p` を `g_p = 10^(gain_db/20)·(cos θ, sin θ)` とし，`θ` は「`phase_deg` を度のまま [−180, 180) に畳んでから radian にしたもの」とする．*Checked by* に `ch_01_reader`，`ch_01_schema_pins_the_phase_range`，`ch_04_h_…` を足す．
- **11 CH-4**（S1b-1）：式は §1 (B) のとおり．文は次の要点だけにする．
  - `f_r` は受信の周波数，`G_r` はその格子．
  - `t` は点が受信に届く瞬間で，回転はその瞬間だけで決まる（burst，repeat の wrap，switch，受信の restart で戻らない）．
  - 門は二つの帯域が重なること（f64，狭義）．門，回転，遅延の位相は成分ごと，点ごとに判定する．
  - ψ の整数 Hz の部分は R を法として exact に落とす．
  - path は帯域で制限されないので，門の中で受信の帯域の外にあるものは折り返して聞こえる（C4，KL-17）．
  - 格子のない channel と，`a − D_p` で何も出していない channel は何も足さない．和は f64 で文書の順．
  - 「`f = f_r`，θ = +0.0，D_p = 0 か，R ≤ 2^53 で f が整数 Hz で `f·D_p ≡ 0 (mod R)` なら，項は bit で `A_p·v`」．
  - 「frequency offsets are not modelled (decision C4)」の文は除く．
  - *Checked by* に `ch_04_d`〜`ch_04_k` を足す．
- **11 CH-8**．
  - S1b-1：`grid(channel) -> Option<TxGrid>` を足す．`TxGrid` の意味は，「点 `m` は `origin + m·period` に antenna を出て，stream の sample `m − delay_samples` である．`delay_samples` は適用した path delay で，`period` と同じ格子の sample で数え，負にならない．`radiated(channel, at)` は点 `⌊(at − origin)/period⌋` の成分を返す」．`RxGrid` は「受信の sample `n` は antenna の点 `n − delay_samples`」．`delay_samples` を読む規則はまだない（帯域制限の path のための口）．lock の規則は `radiated` と同じ．`Radiated.frequency_hz` は放射の実の周波数．
  - S1b-2：「`Some` になるのは arm からで，Run の残りの間変わらない．stream のない channel は `None`」と，「MockRadio では channel の周波数に `frequency_shift_hz` を足したもの（MR-33）」を足す．
- **11 CH-13**．
  - S1b-1：`TxChannel` と `RxChannel` に `frequency_shift_hz?: num in −1e11..=1e11（default 0）` を足し，範囲の拒否を足す．「No other key …」から除く．*Test* に `ch_13_reader_reads_and_bounds_frequency_shift_hz` を足す．
  - S1b-2：意味を一文で書く．「無線が Medium と会う所で channel の周波数に足すだけで，スペクトルを平行移動し，ほかは何もしない（反転，image，漏れはない．KL-62）．radio の報告は tune した値のまま」．
- **11 の古い文**（S1b-1．Astra m1）．
  - :7 の Not in scope から「Carrier frequency offset」と「the carrier phase of a propagation delay」を除く．
  - :25 は「…would be the same false confidence; hence CH-4's gate on overlapping bands (decision C4)」にする．
  - :38 の図は `field(rx, channel, frequency, grid, at)` と `grid(channel)` にする．
  - :162 の `ch_04_the_field…` の行は，書き直した test の内容（受信の格子 1000 tick，`d` は聞こえる，`c` は聞こえない）にする．
  - :195 の Deferred から「CFO」と「Complex path gains (C10)」を除く．
  - S/channel.rs:370-374 の rustdoc も新しい署名と model に合わせる．
- **11 C4**：`| C4 | Centre frequency | A component counts when the two bands overlap, |f − f_r| < (rate_tx + rate_rx)/2, rotated by e^{j2π(f − f_r)t} at the instant its point arrives (CH-4) | Exact equality (a 1 Hz offset was silence: stricter than hardware); the receiver's band alone (misses a wide transmitter's edge); ignoring frequency (hears other bands) | Not band-limited: what falls inside the gate but outside the receiver's band is folded into it, which hardware's decimation filter removes (KL-17) |`．
- **11 C10**：`| C10 | The carrier phase of a delay | Modelled, always: e^{−j2π f D_p / R} per path, the delay rounded up to root ticks (CH-4); a coupling may add phase_deg in −360..=360 (CH-1) | Not modelled (a delayed copy with a real gain); a switch | none |`．
- **11 Changes** に一行足す（CH-1，CH-4，CH-8，CH-13，C4，C10．plan 36 S1b．`sim` 1.1.0 が指す model が変わる．版は上げない：KL-28）．
- **09**（S1b-2）．
  - **MR-9** に「in channel mode, fixes the transmit grid (CH-8) of every channel of that stream: its origin, ratio and applied transmit path delay (MR-44)」を足す．
  - **MR-32** の値の文に「radiated on channel n's frequency at the sample's own instant plus its `frequency_shift_hz` (MR-44)」を足す．
  - **MR-33** の「A frequency is what spec 11's CH-4 gate compares.」を「A channel's frequency plus its `frequency_shift_hz` (MR-44) is what CH-4 gates and rotates by; every frequency the radio reports — its configuration, MR-27's receive `values` and a stage's `Begin` — is the tuned one.」に替える．
  - **MR-35** の field の引数を `f_rx,n + s_rx,n` と `RxGrid { ratio, n_rx }` にする．
  - **MR-44** に「each logical channel's `frequency_shift_hz` (CH-13; default 0) is read at `prepare` and held for the Run; MR-32 and MR-35 use it, and `ideal` takes it too」を足す．
  - *Test* に `s1b_w*` を足し，Changes に一行足す．
- **KNOWN_LIMITATIONS.md**（S1b-3．文は landing のときに owner が見る．案は §10 Q2）：冒頭の表の Mock & Simulator の行，KL-17，KL-28，新しい KL-62 を直す．KL-62 の置き場は「## MockRadio and simulation」の KL-20 の後．次の番号は KL-62（今の最大は 61．`KNOWN_LIMITATIONS.md` と `plan/maintenance/kl-archive.md` を grep して VERIFIED）．`phase_deg` の範囲は限界ではないので，KL には書かない．

## 10. owner に聞くこと

一つずつ，推す答えと案を並べる．答え待ちで止まる問いはない．brief と test plan は推す答えで書いた．Q4 と Q5 は決まった．Q1 と Q2 は landing のときに見せる．Q3 は bench の話．**Manifest の行の形**：S1b は Manifest に行を足さない（shift と `phase_deg` は環境の逐語として残る．SB-27）ので，聞くことはない．

- **Q4 `phase_deg` の範囲と既定**：**決まった**（owner 2026-12-20）．(b) −360..=360（両端を含む），既定 0．validate で拒み，文は S1a の形，schema にも範囲を書く．度のまま畳んでから radian にする（−0.0 は +0.0）．
- **Q5 Q4 の文の規則番号**：**決まった**（owner．再確認の依頼 `recheck-prompt.md` が「refused as `CH-1: ...` like every sim.channel refusal」と伝えた）．(a) の `CH-1:` で書く．以下は決める前の記録．owner の文は `CH-13: sim.channel.couplings[<i>].phase_deg: <v> is not in -360 ..= 360`．**推す (a)**：`CH-1: sim.channel.couplings[<i>].phase_deg: <v> is not in -360 ..= 360`．`sim.channel` の拒否はすべて `CH-1: ` で始まり（S/channel.rs:73-83．ST/sim_channel.rs:105-106 は拒否の全行で `starts_with("CH-1: ")` を見る），規則も CH-1（design/11:48）にある．CH-13 は `sim.radios` の規則（design/11:109）で，引いても `phase_deg` は出てこない．validate で利用者が見るのは `CH-2: CH-1: …` になる．(b) `CH-13:` のまま（S1a の文と同じ番号になるが，規則を引くと別の section に着く）．
- **Q1 shift の拒否の文の形**．**推す (a)**：`CH-13: sim.radios.radio.tx.0.frequency_shift_hz: 200000000000 is not in -1e11 ..= 1e11`．S1a で landing のときに見せた形（path → 値 → 範囲）と同じで，Q4 の文とも同じ形になる．値は Rust の表示（指数を使わない）．(b) 範囲も数字で書く：`… is not in -100000000000 ..= 100000000000`（表記はそろうが読みにくい）．(c) `… : |200000000000| exceeds 1e11`（S1a の他の範囲の文と形が違ってしまう）．
- **Q2 KL の文**．
  - KL-17 の When：「a receiver hears a transmitter whenever their bands overlap, |f_tx − f_rx| < (rate_tx + rate_rx)/2, rotated by the offset; nothing filters the path, so an offset, or a transmitted signal, that reaches outside the receiver's band (|f| ≥ rate_rx/2 at the receiver) is heard folded into it — an offset of 0.8 × rate_rx is heard at −0.2 × rate_rx — where hardware's decimation filter removes it; between different sample rates, or for a delay that is not a whole number of transmit samples, the signal is held from one transmit sample to the next (zero-order hold), not interpolated; noise is one power per receiving radio, the same on each of its channels.」Workaround：「keep the offset plus the signal's half-bandwidth inside rate_rx/2 (better, inside the receiver's passband); for exact results use one shared rate and whole-sample delays.」Evidence から C10 を除く．Status：「Ceiling (a band-limited path is planned, plan 36 S2; the user-stage and RF front-end steps come first, so this stays for a while).」
  - KL-28 の When の末尾に：「and until the freeze the `sim` 1.1.0 a Manifest records names more than one channel model (the frequency gate, the rotation and the delay's carrier phase changed on <landing の日>), so a Run reproduces bit for bit only on the build that made it.」
  - 新しい KL-62「`frequency_shift_hz` only moves the spectrum」：Symptom：「a channel given `sim.radios.<radio>.<tx|rx>.<c>.frequency_shift_hz` radiates and hears at its tuned frequency plus the shift, and nothing else changes: no spectral inversion (a low-side conversion, LO − IF, conjugates the signal on hardware), no image and no LO leakage; the radio still reports its tuned frequency.」When：「the shift stands for an offset of an external board's LO or for a fixed external conversion (for example an LFTX at 10 MHz followed by an external 2.39 GHz LO); |shift| ≤ 1e11 Hz; MockRadio only, and the Manifest records the shift in its environment, not in the radio's values.」Workaround：「conjugate the samples in your processing for a low-side conversion; add images and leakage yourself (RF front-end stages are planned, plan 36).」Evidence：CH-4，CH-13，MR-33，MR-44．Status：Ceiling．
  - 冒頭の表：Mock & Simulator の Entries に KL-62 を足し，takeaway に「a receiver hears a transmitter whose band overlaps its own, rotated by the offset, but nothing filters outside its band (KL-17)」を足す．
  - 案：(a) 上の文（推す）．(b) KL-62 を作らず，KL-17 の When に一行足す（数は増えないが，shift は channel の model の限界ではなく鍵の意味の限界なので，探しにくい）．(c) KL-62 を「USRP X300/X310 and the host」に置く（外部 LO の話だが，症状は模擬にしか出ない）．
- **Q3 例の bench**．**推す (a)**：S1b-3 の後，landing の前に `cfo_estimate.py` を X310 の loopback で一回流す．その日に 30 dB 以上の減衰器を owner が確かめ，README に測った誤差を書く（送信は約 1 分）．(b) bench を待たずに着地し，README には「X310 ではまだ流していない」と書いて，次の bench でやる．(c) README は実機について何も言わない（他の例の README と形がずれる）．
