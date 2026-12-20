# C の brief：RF 前段（C2）— v3

- **段**：plan 36 の C（設計 `plan/maintenance/36-sim-impairments.md` §8 全体，§4.3〜§4.5，§6.2，§7，§18 の C の行 :628 と「brief へ渡す test」の C の行 :670．owner の決定 Q-R1′〜Q-R1′-5，Q-V5-3(1)，Q-V5-4，Q-R2′）．
- **risky**：はい．保持（CH-12），確定（CH-9），lifecycle（失敗した radio の後始末），Medium の lock の順（`receive → hear → radiate` の入れ子），利用者の code の panic．
- **土台**：U は `main` に着地した（`984ad397`．crate と python の中身は `work/u` の `3cfb077f` と同じ：`git diff 3cfb077f 984ad397 -- crates python` は空）．**行番号は `3cfb077f` で引き直し，`984ad397` と同じ**．`6c43d2c0`（v1 の土台）からの crate の差は `A/src/lab.rs:30` と `A/tests/lab.rs` の文だけで（U の unknown key の文が ``unknown field `<key>` `` に決まった），行はずれない．C の作業木は `main` から切る．
- **略号**：`S/`＝`crates/ezsdr-sim/src/`，`ST/`＝`crates/ezsdr-sim/tests/`，`M/`＝`crates/ezsdr-mock-radio/src/`，`MT/`＝`crates/ezsdr-mock-radio/tests/`，`A/`＝`crates/ezsdr-acceptance/`，`V/`＝`crates/ezsdr-server/src/`，`K/`＝`crates/ezsdr-kernel/src/`，`P/`＝`python/`，設計＝`36-sim-impairments.md`，T＝同じ dir の `test-plan.md`．
- **先に潰す欠陥の型**（s1a，s1b，u の処分から）：失敗を値に潰す（溢れを黙って飛ばす），有理数の溢れと約分，seed や交互を無視しても通る test，compile しない mutation 行，`/tmp` の写しに `.git` と `.cargo` が残る，test を走らせる前に結論を書く．**v2 で足した型**：既存の mutation の anchor を新しい code が二重に一致させる・崩す（anchor は Rust の token 列で空白を無視して一致：`plan/maintenance/tools/anchor.py:242`），「受けて黙って効かない」中間の green．
- 書いた人：Opus（読むだけ），2026-12-20．v2 は plan review（Astra，Neon）の処分 `dispositions.md` を入れた版．build も test も走らせていない．v1 は `brief.v1.md`，v2 は `brief.v2.md`．v3 は再確認（Opus，Neon）の処分を入れた版．

## 1. 何をするか

### (A) Simulation Vocabulary（`S/`）

1. **C-1** 新しい module `S/frontend.rs` に `#[non_exhaustive] FrontEndContext { key, tx_channels, rx_channels }` と `FrontEndContext::new(seed, radio, tx_channels, rx_channels)`（`key` を作るのはここだけ．名 `sim.frontend/<radio>` の家），`draw(key, n)`．`ezsdr_sim::draw` を crate の根から re-export（設計 §8.2）．
2. **C-1** `SimRng`（`S/lib.rs:172-201`）：混ぜる式を private な `fn mix(z: u64) -> u64` に出し，`next_u64` と `draw` が同じ式を使う．`draw(key, n) = mix(key.wrapping_add(n.wrapping_add(1).wrapping_mul(γ)))`（n = u64::MAX で `n + 1` は 0 に wrap し，値は `mix(key)`＝列の 2^64 番目と同じ）．この範囲に mutation の anchor はない（VERIFIED）．
3. **C-2** `S/frontend.rs` に `FrontEnd`（`window`，`radiate`，`receive`．既定は設計 §8.2 の素通し），不透明な `Rf<'a>`（`at`，`tx(c, k)`），`Air<'a>`（`hear(f, k)`），`#[non_exhaustive] Tone { value: Iq, frequency_hz }` と `Tone::new`．trait の doc に設計 §8.5 の memo の六条件と lock の注意（再入する，自分の `Mutex` を持ったまま `tx`/`hear` を呼ばない，検出できない），`check` の条件（4/4 channel は試験の条件で，実機の channel 数への適合を保証しない．2 channel 専用や 5 channel 以上が要る model は検査できない．owner Q7）．
4. **C-2** `Make::FrontEnd(fn(&Value, &FrontEndContext) -> Result<Box<dyn FrontEnd>, String>)` を `S/stage.rs:172-177` に足す（表は一つ．`--list-stages` も hash の照合も一つ）．`make_stage`（`:224-228`）は `Make::FrontEnd` を受けない（`check` が種類で分けるので届かない．届けば `Err`）．`check`（`:239`）は `match implementation.make` で分け，`Make::Stage` は今の本体，`Make::FrontEnd` は新しい `check_front_end`（§1 (A) 10）．**`Make::FrontEnd` と `check` の RF 前段版は同じ sub-step**（Astra M2）．
5. **C-2** reader の種類の検査（段の側）：`parse_stage`（`S/radios.rs:461-488`）の「表で引く＋hash の照合」を `fn implementation_of(path, object, model, table, kind) -> Result<&StageImpl, String>` に出し，順は **id で引く → 種類 → hash**（Neon M4：hash を先にすると `"frontend": {"model": "gain_table"}` が「hash が要る」に化ける）．`parse_stage` は `kind = 段` で呼ぶ（段の場所に RF 前段の model → CH-13 の種類の文．§4）．U-6 はこの抽出で `new` が compile しなくなるので付け直す（T §5.1）．
6. **C-3** reader（`frontend` の鍵）：`RADIO_FIELDS`（`S/radios.rs:24`）に `frontend`，`Radio`（`:81`）に `frontend: Option<FrontEndSpec { model, value }>`，`parse_radio` の dispatch（`:345-350`）に `"frontend"`．`parse_frontend` は `implementation_of(…, kind = RF 前段)` を使う（`gain_table` は表の中の段なので種類の文で落ちる）．`StageSpec` の手書きの JsonSchema（`:244`）と同じ形で `frontend` を schema に足し，生成物を作り直す．**C-2 の終わりまで `frontend` は今の「unknown field」で拒まれる**（受けて黙って効かない green を作らない．Astra M2）．
7. **C-1** `Transmitter::radiated(channel, at, back: u32)`（`S/channel.rs:268-271`）：label `j − back`．`back = 0` は今と同じ値．
8. **C-2** `Medium::join_with_front_end(run, fragment, spec, seed, root_rate_hz, transmitter, front_end: Joined)`，`Joined { model: String, front_end: Arc<dyn FrontEnd>, window: u32, tx_channels: u16 }`．`join`（`:322-361`）の本体は文字を変えずに共通の private fn に移し，`join` と `join_with_front_end` がそれを呼ぶ（S1B-11/12/30 の `gain: radios::complex_gain(…)` は一度のまま）．ST の 53 の `join` の呼び手は変えない．
9. **C-1／C-2** `Medium::field(…) -> Result<(f64, f64), String>`（`:413-472`）．C-1 は署名だけ（`Ok` を返す．ST の 28 の呼び手は機械的に `.unwrap()`，`M/channel.rs:724` も）．C-2 で front end の道（§3）と評価ごとの latch．**和の本体は一つの private fn**（`field` と `hear` が共に呼ぶ．S1B-1〜15，S1B-40，S1B-44 の token 列を一度だけに保つ．写しを作らない．局所の名 `at`，`x`，`tx`，`tx_channel`，`tx_grid`，`delay`，`f`，`frequency_hz`，`root_hz`，`sample`，`m`，`t_n`，`rx_rate` を変えない．Neon M1，Opus m8）．**`point_at_or_before` の呼び出しと debug assert（S1B-15，S1B-40 の token）は `Option<i128>` を返す小さな private fn 一つに置き**，RF 前段のない path は**今の順のまま**（`radiated` → 門 → その fn で点），RF 前段の path は `radiate` の前にその fn を呼ぶ（Opus m7．今の Run で帯域外の path に約分を足さず，debug の assert が鳴る条件も変えない）．`m < 0` を飛ばすのは**RF 前段の道だけ**（ST の `Constant` は origin の前でも放射する．RF 前段のない道は今のまま）．CH-12 の floor の assert も一つの fn にして `field` と `hear` が呼ぶ（I144-06 の `debug_assert!(at >= *floor,` は一度）．
10. **C-2** `check_front_end(implementation, make, params)`（Neon M4）：`FrontEndContext::new(0, "check", 4, 4)` で instance を二つ作る（`make` の `Err` はそのまま返す）．`window() > 65_536` は `Err`．instance ごとに本物の `Medium` を一つ（`join_with_front_end`），自己 loopback の coupling（`check` の送信 0..4 → `check` の受信 0..4，gain 0 dB，遅延 0）と偽の transmitter（4 channel，channel ごとに違う周期〈1，3，7，1000/3 tick〉，違う周波数，label から `draw` で決めた非零の値，格子は 0 から）．入力は 256 の瞬間 × 受信 channel {0, 1} × 二つの周波数（同じ瞬間に違う周波数）．instance A と B に**違う順列**（`SimRng` の名 `sim.stage.check/order-a`，`…/order-b`）で `field` を呼び，入力ごとに bit で比べる（違えば `Err`：`<id>: the value at <instant> on receive channel <c> at <f> Hz depends on the order of evaluation`）．`field` の `Err`（latch）は `<id>: <latch の文>` で返す．floor は release しないので `Unknown`（CH-12 の assert は効かない）．`U-9` の `first_difference` は呼ぶだけで，U-10，U-11，U-29 の token 列は写さない．
11. **C-2** `horizon(tx, channel)`（`:376-391`）：tx に RF 前段があれば，path の filter を `path.tx == *tx && (front_end || path.tx_channel == channel)` にして**同じ loop** で全 port の path を数え（I144-01，I144-02，I144-04 の token 列は一度のまま），loop の後に tx 自身の受信の floor を別の文で合わせる（`Unknown` は `Unknown`，`Never` は数えない．I144-01 の `least = Some(least.map_or(…))` も I144-04 の `Floor::Unknown => return Floor::Unknown,` も写さない：自分の floor の `match` は `Floor::Unknown => return own,` などの別の token 列で．Neon m2）．ない radio は今の式．
12. **C-2** `Medium::has_front_end() -> bool`（一つでも RF 前段が join していれば true）．

### (B) 窓と保持（`M/channel.rs`）

1. **C-1** `TxShared::radiated(channel, at, back)`（`:216-246`）：`j` を出した後 `let Some(j) = j.checked_sub(i64::from(back)) else { return None };` を segment の判定の前に．`j − back < start` は古い segment へ進む（switch をまたぐ），repeat は `(j − back − start) % len`（O1-M7a/b，RP1-31 の `let n = usize::try_from((j - segment.start) % segment.len).ok()?;` は `j` を上書きすれば文字どおり残る），timeline は `of_sample(origin, ratio, j − back)` で読む．`M/channel.rs` の unit test の `.radiated` の呼び手（`:408`，`:411`，`:497`）に `, 0`．
2. **C-3** `TxPlan` に `lookback: Option<u32>`（W．RF 前段のある radio だけ `Some`）．literal は `M/channel.rs:406,439,458`（`clone_plan` は `lookback` を写す），`M/lib.rs:3357,3685`．`retire`（`:137-164`）と `fold`（`:120-132`）は，`lookback` が `Some(W)` なら channel c の読む label から `extra_c = W + e_c` を引く．`e_c = ⌈T_max / T_c⌉`（§5 の 1）．
   - retire：`let read = sample.saturating_sub(model.path_delay_samples);`（I144-10，S1A-17．直前の `else { return false };` と合わせて I144-29）の**次の行**に `let read = read.saturating_sub(extra);`．
   - fold：`model.fold_to(…)`（S1A-18，I144-31）の**前の行**に `let sample = sample.saturating_sub(extra);`．
   - `lookback` が `None` なら `extra = 0` で今と同じ値（pin）．
3. **C-3** 受信の floor：`release_and_retire`（`M/lib.rs:3082-3112`）の `let delay = …;`（`:3084`．I144-25，S1A-19 の全文）は変えず，**次の行**に `let delay = delay.saturating_add(i64::from(w));`（RF 前段のある radio だけ．`W = 0` なら今と同じ値）．`:3099` の `release` の行（I144-22，I144-27）も変えない．

### (C) MockRadio（`M/lib.rs`）— C-3

1. prepare（`:3282-3365`）：`make_stages`（`:3302`）と MR-31 の coupling の範囲（`:3307-3310`）の後，join（`:3361`）の前に，RF 前段のある radio で順に (a) coupling の `tx_channel` がどの送信 stream にもない → MR-44，(b) `make` の拒否 → MR-44，(c) `window()` > 65 536 → MR-44．どれも join と section の書き換えの前（S1a #27 と同じ）．stream の所属は Run の間変わらない（RM-21 `design/07-radio-model.md:271`，S1a 処分 #7 で VERIFIED）．
2. join：`medium.join(…)?;`（P164，P174 の anchor．`?;` で終わる文）は**文のまま残し**，`if let Some(joined) = front_end { medium.join_with_front_end(…)?; } else { medium.join(…)?; }` と分ける（match の腕の式にしない）．`TxPlan.lookback = Some(W)`．
3. `publish_rx`（`:954-1105`）：`let front_end = mode.medium.has_front_end();` を `'channels`（`:980`）の前に置き，`front_end` なら `self.user_code_failed = true`．段の後の降ろし（`:1022`）は `front_end` でないときだけ．`'channels` を失敗なく抜けたら `front_end` のとき降ろす．`field` の `Err(reason)` は C-1 から `failure = Some(ModuleError::rejected(format!("MR-45: {reason}")))` と `break 'channels`．`let (fr, fi) = …;`（N74S5-RXQ-PRE の全文）は `match` になるので付け直す（T §5.1）．`mode.medium.field(&mode.fragment, logical as u16, f_r, receive, antenna)`（P156），`:987` の `antenna` の行（S4A-29．**`M/lib.rs` にある**．v1 の `M/channel.rs` は誤記），`:988`（S1B-21/22），`:991`（P1400）は文字どおり残す．
4. ほかの lifecycle は S1a のまま：印が立てば `emit_rx_until` は `Ok(false)`（`:885`），`advance` は受信の候補を積まない（`:2954`，`:2967`），`stop`／`stop_at` は誤りと panic を抱えて `rx_finish` と `release(Floor::Never)` まで進む（`:1808-1858`，`:3550-3580`），`step` は Action を STAGE_FAILED で拒む（`:3631`）．VERIFIED（読んだ）．
5. `STAGE_FAILED`（`:47`）の文を owner Q2 の文に．完全一致の既存 test `MT/mock_channel/radios.rs:1249,1592` を直す．

### (D) 例・server・文書

1. **C-2** `V/process.rs:42-56`：`--list-stages` の三列目を `Make` の種類から（`stage`／`frontend`．owner Q3）．U-15（`:55`）は付け直す（T §5.1）．`list_stage_table` の doc（`:41`）．unit test `ea_07_list_stages_prints_a_built_in_with_a_dash_and_a_user_stage_with_its_hash`（`:153`）に RF 前段の entry を一つ足す．
2. **C-4** `A/src/lab.rs`：`lab.iq_mixer`（設計 §8.8 の code．param は owner Q5）．`lab::stages()` に足す．`A/src/example_server.rs:3,17` の説明に RF 前段．`A/tests/example_server.rs:444`（`ea_07_list_stages_prints_the_table`）の完全一致に `lab.iq_mixer\tlab.iq_mixer 1\tfrontend` の行．
3. **C-4** 規則の文（§9），KL-63（KL 新 E）と KL-19 の暫定の一行（owner Q4）．設計の直し（§9.1 の文案）は orchestrator が tree に入れる．
4. **C-4** `P/tests/test_example_server.py` に test 一つ（env は test の中．新しい Python の例は作らない）．`P/ezsdr/session.py` の `STAGE_HINT`（`:45-48`）の語は owner Q1 (1b) の答えで．

## 2. 変える所と既存の anchor（file:line は `3cfb077f`．anchor は token 列で一致．`rules.py --base` で一度を確かめる）

| # | sub-step | 所 | 変更 | 既存の anchor：保つ（どう）／付け直す |
|---|---|---|---|---|
| 1 | C-1 | `S/lib.rs:172-201` | `mix`，`draw`，re-export | なし |
| 2 | C-1，C-2 | `S/frontend.rs`（新） | C-1：`FrontEndContext`，`draw`．C-2：trait と型 | — |
| 3 | C-2 | `S/stage.rs:172-177,224-228,239-` | `Make::FrontEnd`，`check` の分け，`check_front_end` | U-7，U-27，U-28（`table`）は触らない．U-9（`first_difference` の本体）は呼ぶだけ．U-10，U-11，U-29 は `Make::Stage` の腕の中に文字どおり残し，RF 前段版に写さない |
| 4 | C-2 | `S/radios.rs:461-488` | `implementation_of`（id → 種類 → hash），段の側の種類の拒否 | U-5（`if hash != implementation.hash {`）は移しても一度．**U-6 は付け直す**（`new` の `return Ok(StageSpec::Other {…})` が新しい fn の型に合わない） |
| 5 | C-3 | `S/radios.rs:24,81,227-260,337-350` | `frontend`，`FrontEndSpec`，dispatch，schema | S1A-1（`:22`）は触らない |
| 6 | C-1 | `S/channel.rs:268-271` | `radiated(…, back)` | なし |
| 7 | C-2 | `S/channel.rs:322-361` | `join` の本体を共通の fn に，`join_with_front_end` | S1B-11/12/30（`gain: radios::complex_gain(…)`）は移しても一度 |
| 8 | C-2 | `S/channel.rs:376-391` | `horizon` の最小 | I144-01，I144-02，I144-04 は同じ loop の中で一度（filter を広げるだけ）．I144-03，I144-05（`release`，`:364-372`）は触らない |
| 9 | C-1，C-2 | `S/channel.rs:413-472` | C-1：`Result`．C-2：front end の道，latch，`hear`，floor の assert の fn | I144-06（floor の assert は一つの fn），S1B-1〜7，S1B-10，S1B-13〜15，S1B-40，S1B-44 は和の本体を一つの fn にして一度．S1B-45（`checked_minus_ticks`，`:495`）は触らない |
| 10 | C-1 | `M/channel.rs:216-246` | `back` | P155（`:220`），P169（`:219`），O1-M7a/b，RP1-31（`:234`），S1B-20（`:243`）は残る（`j` を上書きする行を足すだけ） |
| 11 | C-1 | `M/channel.rs:408,411,497,724` | 呼び手に `, 0` と `.unwrap()` | — |
| 12 | C-3 | `M/channel.rs:120-164` | `lookback`，`extra_c` | I144-09〜15，I144-28，I144-29，S1A-17（retire），I144-30〜32，I144-36，S1A-18（fold）は文字どおり．引く行は §1 (B) 2 の位置に |
| 13 | C-3 | `M/channel.rs:406,439,458`，`M/lib.rs:3357,3685` | `TxPlan` の literal に `lookback` | なし |
| 14 | C-3 | `M/lib.rs:3084` の次の行 | floor の `+ W` | I144-25，S1A-19（`:3084` 全文），I144-22，I144-27（`:3099`），I144-21（`:3092`），I144-26（`:3089`），I144-33（`:3107`）は変えない |
| 15 | C-1，C-3 | `M/lib.rs:980-1042` | C-1：`field` の `Err` → MR-45．C-3：印 | P156，S4A-29（`:987`），S1B-19（`:982`），S1B-21/22（`:988`），P1400（`:991`），S1B-23（`:1000`），S1A-29（`:885`），S1A-43（`:1039`），S4A-27/56（`:1027`），N74S5-RXQ 系（`:1028-1032`）は残る．**N74S5-RXQ-PRE は付け直す** |
| 16 | C-3 | `M/lib.rs:3282-3365` | prepare の三つの拒否，join の分け | P162（`:3292`），S1A-23（`:3295`），SM-1（`:3308`），P160（`:3316`），S1B-33（`:3336`），P171（`:3343`），S1A-21（`:3345`），S1A-20（`:3351`），S1B-24（`:3353`）は触らない．P164，P174 は `medium.join(…)?;` を文のまま else に（§1 (C) 2） |
| 17 | C-3 | `M/lib.rs:47` | `STAGE_FAILED` の文 | S1A-35（`} else if self.user_code_failed {`）は残る |
| 18 | C-2 | `V/process.rs:41-56` | 種類の列 | **U-15 は付け直す**．U-23，U-32（`:47`），U-30（`:54`），U-31（`:52`）は触らない |
| 19 | C-4 | `A/src/lab.rs`，`A/src/example_server.rs:3,17` | `lab.iq_mixer`，説明 | U の `only_keys`（`:27-33`）を使う |
| 20 | C-4 | 規則の文，KL，設計 | §9 | — |

既存の test で期待が変わる所（T §4 に sub-step ごと）：`ST/sim_channel.rs` の `field` 28 か所と fake 五つ（C-1），`M/channel.rs:408,411,497,724`（C-1），`V/process.rs:153`（C-2），`ST/sim_radios.rs:557`（`frontend: {}` を未知の鍵としている行）と `:727-732`（validate の同じ例）（C-3），`MT/mock_channel/radios.rs:1249,1592`（C-3），`A/tests/example_server.rs:444`（C-4）．

## 3. 操作の順と期待（INFERRED は設計の上の帰結．VERIFIED は code を読んだ）

記号：受信 antenna の瞬間 `a`，受信の格子 `RxGrid { period: T_r, delay_samples: D_r }`，送信 channel c の格子 `TxGrid { origin: o_c, period: T_c, delay_samples: D_c }`（**着地した形では `o_c + m·T_c` がもう antenna を出る瞬間で，`D_c` は label の側にある**：`S/channel.rs:244-256`），path p の遅延 `δ_p`（root tick），round の瞬間 `now`．

| # | 操作 | 期待 |
|---|---|---|
| 1 | RF 前段のない Run | `field` は今と同じ bit（雑音の列も．A 木で取った値で pin：T の H1a）．`horizon`，`retire`，`fold`，floor は今と同じ量 |
| 2 | 送信の radio X に RF 前段，path p（port q）を読む | `x = a − δ_p`，`m = point_at_or_before(x, o_q, T_q)`（`None` は S1B の debug assert と `continue` のまま）．`m < 0`（arm の前）は何も足さない（RF 前段の道だけ）．`s_m = o_q + m·T_q` で `out.clear(); radiate(q, rf(at = s_m), out)`．**各 Tone の値と周波数の有限の検査を門の前に**（帯域外の NaN も latch．Neon M4）．それから Tone ごとに門（`|f − f_r| < (rate_q + rate_r)/2`），`t_m = s_m + δ_p` で回転，gain を掛けて和に足す．RF 前段のない path は今の順（`radiated(q, x, 0)` → 門 → 点 → 到着 → 回転．点は §1 (A) 9 の小さな fn）．既定の `radiate` は `rf.tx(q, 0)` ＝ `radiated(q, s_m, 0)` で，label `m − D_q` ＝ 今の `radiated(q, x)` と同じ label（VERIFIED：`M/channel.rs:225`）．だから既定は bit で同じ |
| 3 | `rf.tx(c, k)` | `c ≥ tx_channels` か `k > W` なら latch に誤りを書いて `None`．ほかは `radiated(c, rf.at(), k)`．Tone の周波数は `Radiated.frequency_hz`（shift を含む） |
| 4 | 受信の radio Y に RF 前段 | **Y に RF 前段があれば path が一つもなくても `receive` を呼ぶ**（Neon M4．`sources.is_empty()` で抜けない）．`receive(c, f_r, rf(at = a), air)` の値を path の和の代わりに．`air.hear(f′, k)` の検査の順：**`k > W` → `f′` が有限 → `minus_periods(a, k, T_r)`（`None` は latch に §4 の溢れの文）→ CH-12 の floor の assert（`field` と同じ fn）→ 周波数 f′ の path の和**（#2 と同じ本体．入れ子の `radiate` を含む）．前の三つで落ちれば latch に書いて `Iq::ZERO`．`k > W` を floor の assert より前に置くので，窓の外は debug でも panic でなく MR-45（Neon B1） |
| 5 | 雑音 | `receive` の後に一回（CH-5 の列は RF 前段の有無と `hear` の回数で変わらない） |
| 6 | 出力の検査 | `radiate` の各 Tone（値と周波数，門の前），`receive` の値が有限でなければ latch．`field` は latch が立てば `Err`（最初の誤り）．利用者が値を捨てても消えない |
| 7 | lock | Medium は自分の lock の中で path，transmitter，RF 前段（`Arc`），σ を集めて放す（今の `:414-431` と同じ形）．RF 前段と `radiated` は lock の外．`rf.tx` は一回ごとに plan の lock を取って放す（VERIFIED `M/channel.rs:217`）．`hear` は Medium の lock を取り直して path を集め，放してから和を求める．雑音で lock をもう一度取る（今と同じ）．入れ子は `receive → hear → radiate` の深さ二まで．`Rf` に `hear` はないので三段目はない |
| 8 | 確定（CH-9） | **`s_m ≤ x ≤ a < now`**（δ_p = 0 で `x = a`），`hear` の瞬間 `a − k·T_r ≤ a`（k = 0 で等号），`rf.tx` の label は `− k`（k ≥ 0）．読む値はどれも `now` より前に放射された値で CH-9 の内（INFERRED．`design/11-simulation-channel.md:91-96`．Astra §2 の訂正．設計 §8.5 の文案は §9.1） |
| 9 | CH-8 の producer obligation（S1b） | Medium は受信の origin を知らない．知るのは `a` と `T_r` だけで，新しい checked の helper `minus_periods(at, k, period) -> Option<RootInstant>`（`reduced` `:488` と同じ i128 の checked 演算で約分）が `a − k·T_r` を出す．Mock の `a` は受信の格子の点なので（`M/lib.rs:987`），結果も格子の点．k ≤ 65 536 で i64 に入る．`s_m` は送信の格子の点．どちらも obligation の内（INFERRED）．`minus_periods` の `None` は latch に §4 の溢れの文（黙って 0 にしない） |
| 10 | 保持（CH-12） | X の horizon は X の全 port の path と X の受信の floor の最小．`retire`／`fold` は label を `W + e_c` 下げる．受信の floor は `delay + W`．repeat は一周期だけを持つので，出しっぱなしの LO は追加の記憶なしに何 round 後でも読める（VERIFIED：`M/channel.rs:146,234`） |
| 11 | prepare | 順：(a) stream のない port，(b) `make`，(c) `window()`．どれも MR-44，join の前 |
| 12 | 実行中の失敗 | 読んだ radio の `publish_rx` が `Err(MR-45: …)`．Run は `Failed { KC-30: <読んだ radio>: MR-45: sim.radios.<RF 前段の radio>.frontend (<model>) … }` で終わる（KC-30 の形は `A/tests/sim_stages.rs:51` で VERIFIED） |
| 13 | 失敗の後 | 読んだ radio は印が立ったまま．`stop`（abort），`stop_at`（orderly の最後の publish），cleanup は `field` を呼ばず `rx_finish` と `release(Never)` まで進む．orderly の最後の publish で失敗すれば CleanupFailure（KC-30） |
| 14 | panic | `radiate`／`receive` の panic は印が立った中で起きるので「抱える」側（`:1819`，`:3554`）．Kernel が KC-30 で読んだ radio の失敗にする．同じ instance は Run ごとに作るので毒された `Mutex` は Run と消える |
| 15 | 同じ round の二つの失敗 | 「二度と呼ばない」は**読む radio ごと**．別の radio（失敗していない）の abort の `advance` は同じ RF 前段をもう一度呼びうる（その radio の初めての評価）．**二つの読む radio の MR-45 同士**（または同じ round の別の radio の普通の step の失敗．例：MR-44 の段の NaN）なら名は MA-30 の step の順で最初に失敗した radio（RF 前段の失敗なら読む radio．`K/coordinator/stepping.rs:186-203`）．**別の radio の device loss と同じ round なら，step の順によらず MR-45 が勝つ**：`apply_faults`（`stepping.rs:190-203`）は `DeviceLost` を event にするだけ（`pipeline.rs:1390-1404`）で，MR-45 は `Failed` をその場で求める．Policy はその後の `drain_and_react`（`stepping.rs:183`）で反応し，`Admission::one`（`stepping.rs`，`admit_and_react` の中）は event を Manifest の列に入れ（bound が `Deliver` のとき），終わりがもう決まっているので `ending::request` を呼び，`record_request`（`K/coordinator/ending.rs:257-273`）は先の `Failed` を保って Policy の Stop を `also` に積む．Run は `Failed { KC-30: <読んだ radio>: MR-45: … }`，`DEVICE_LOST` の event は Manifest に残る（VERIFIED：code を読んだ．Opus と Neon の再確認も同じ．`Omit` のときも request する：`stepping.rs:353-355`．これは KC-32 の帰結で Mock の義務ではない．T の F5 が確かめる．Kernel は変えない） |

## 4. 新しい拒否（EA-16，利用者の spec と照らす）

| 拒否 | いつ | 見え方 | 文（案．owner Q1） |
|---|---|---|---|
| 種類が違う（段の場所に RF 前段，`frontend` に段か `gain_table`） | validate（CH-13，`RadiosCheck`）．段の側は C-2，`frontend` の側は C-3 | `connect()`／`run()` の violation．**`(see the server's --list-stages)` を含めない**ので EA-10d の注記（`P/ezsdr/session.py:1724` は文の中のこの印で付ける）は付かない（Astra Q1：「入っていないか hash 違い」は誤った案内） | `CH-13: sim.radios.radio.frontend: model lab.memory_polynomial is a stage, not a front end; put it in a channel's stages`／`CH-13: sim.radios.radio.tx.0.stages[0]: model lab.iq_mixer is a front end, not a stage; put it in sim.radios.radio.frontend` |
| 表にない，hash が違う，hash がない | validate | 今の段と同じ文（path が `…frontend`）．EA-10d の注記が付く | 今の文のまま |
| stream のない port | prepare，MR-44 | `RunEnded`，stage `prepare`（`KC-12: fragment radio: MR-44: …`） | 設計 §4.4：`MR-44: sim.radios.radio.frontend: transmit channel 1 is coupled to the medium (sim.channel.couplings) but is in no transmit stream; put it in a stream or write couplings without it` |
| `make` の拒否 | prepare，MR-44 | 同じ | `MR-44: sim.radios.radio.frontend (lab.iq_mixer): <make の文>`（未知の鍵は U の ``unknown field `<key>` ``） |
| `window()` > 65 536 | prepare，MR-44 | 同じ | `MR-44: sim.radios.radio.frontend: lab.iq_mixer asks for window 70000, above 65536` |
| 窓の外，範囲外の channel，有限でない値・周波数 | 実行中，MR-45 | Run が `Failed`．待っていた submit と次の呼び出しが `RunEnded`（EA-16 `design/16-easy-api.md:157`，EA-5 `:39`） | `MR-45: sim.radios.radio.frontend (lab.iq_mixer) read tx(0, 70000), beyond its window 4096`／`… read tx(9, 0), beyond its 2 transmit channels`／**`… asked hear(1000000000, 70000), beyond its window 4096`**（Neon B1）／`… asked hear(NaN, 0)`／**`… asked hear(1000000000, 3) at an instant that does not fit i128 root ticks (CH-4)`**（`minus_periods` の溢れ．Opus m10）／`… gave a non-finite tone at port 1`／`… gave a non-finite value on receive channel 0` |

- EA-16 の例外の型は増えない（どれも `RunEnded` か validate の violation）．EA-18 はそのまま．Python は新しい拒否を作らない．
- Manifest：C は行を足さない（`sim.radios` は BindingProfile の環境として Manifest に残り，model，hash，param が読める．owner Q6．K1 で確かめる）．

## 5. 状態の規律と禁止

1. **port の周期の項 `e_c`**（設計 §8.6 にない．Astra §2 が独立に導出して支持）：`radiate` は `s_m ≤ x` で呼ばれ，`h ≤ x < s_m + T_q` なので `s_m > h − T_q`．`rf.tx(c′, k)` の label は `⌊(s_m − o′)/T′⌋ − D′ − k ≥ ⌊(h − o′)/T′⌋ − D′ − W − ⌈T_q/T′⌉`．`W` だけ引くと，c′ の有限の burst の終わりや timeline の変わり目が `s_m` と `h` の間にあるとき，`retire` が segment を，`fold` が値を先に捨てる（結果は None か後の tune の値で，**黙って**違う）．だから `e_c = ⌈T_max/T_c⌉` を足す（例：origin はどれも 0，`D = 0`，`δ_p = 0`，`T_q = 1000`，`T_c′ = 5`，`W = 0`，c′ の burst は label `[0, 300)`，Y の floor が tick 1999．retire は c′ の label `⌊1999/5⌋ = 399 ≥ 300` で捨てる．次の読み `a = 1999` は `m = 1`，`s_m = 1000` で label `200` を読むが segment はもうない．`e_c′ = 200` なら読む label は `199 < 300` で残る．Astra が確かめた）．
   - `T_max` は plan の clock を持つ channel の比の最大．arm で全送信 stream の clock が一つの loop で決まる（VERIFIED：`M/lib.rs:3426-3443`）ので arm の後は変わらない．arm の前は segment がない．
   - **計算の型**（Astra §2，Neon M3）：`e_c = ⌈(n_max·d_c)/(d_max·n_c)⌉` を u128 の交差積で（切り上げは `a / b + u128::from(a % b != 0)`．`(a + b − 1) / b` は u128 で溢れうる）（`Rational` の項は u64：`K/time/rational.rs:75,80`．積は u128 に入る）．`i64::try_from` の失敗は `i64::MAX` に飽和（全部を保つ側）．`extra_c = i64::from(W).saturating_add(e_c)`．**u32 に狭めない**．TM-3 が比の項を 2^31 で抑えるので Mock では `e_c ≤ 2^62` で飽和に届かないが，helper の unit test で端を見る（T の R9）．
   - orchestrator の決定（保持が一 port 周期ぶん増えるだけ）．設計 §8.6 と KL の式の直しは §9.1．
2. **印は一つ**（S1a の `user_code_failed`）．立てる条件は `medium.has_front_end()`（Run 全体）．読む radio に RF 前段がなくても，相手の `radiate` が自分の publish の中で走るので，読む radio で立てる．RF 前段のある Run では段の後で降ろさず（`:1022`），`'channels` を失敗なく抜けたときに降ろす（channel 0 の段の成功の後の channel 1 の RF 前段の失敗で印が下がっていない．T の F1 (5)）．代わり：RF 前段のある Run では loop 1 の中の Mock 自身の panic も「抱える」側になる．
3. **失敗を値に潰さない**：利用者が制御する量（c，k，f，返り値）の誤りと，`hear` の瞬間の溢れは latch に．S1b の producer obligation の外の溢れ（`point_at_or_before`，`arrival_instant`）だけは S1b の型（`debug_assert!(false, "CH-4: …")` と `continue`）のまま．
4. `back` の `checked_sub` が `None` を返すのは「i64 の下端より前」で，答え（segment の前で None）と同じ値．`retire` の `saturating_sub(extra)` も「下端まで保つ」で正しい側（T で端の値を一つ pin）．
5. **評価ごとの latch**：`field` の一回が `RefCell<Option<String>>` を一つ作り，その評価の `Rf` と `Air`（入れ子も）が共有．最初の誤りが勝つ．Medium は `radiate` の前に `out.clear()`．
6. **合成の状態を作らない**：RF 前段の有無は `Option<Joined>` で表し，「RF 前段はあるが無効」の状態を作らない．`lookback: Option<u32>` も同じ．**中間の sub-step でも，`frontend` を受けて効かない状態を作らない**（§1 (A) 6）．
7. **anchor を壊さない書き方**：新しい code は既存の anchor の token 列を写さない（二重一致）．既存の行に項を足すときは次の行か前の行に（§1 (B) 2，3）．壊れる行は T §5.1 で付け直す（U-6，U-15，N74S5-RXQ-PRE の三つ）．
8. **共有の規則**：Provider の規則ではない．UhdRadio は Medium を使わない（VERIFIED：`crates/ezsdr-radio-uhd/src` に `ezsdr_sim::` の参照はない）．
9. 禁止：`mutate.py` を手で走らせない（`remote_mutate.py` だけ）．checkout に mutant を当てない．`/tmp` の写しで git を走らせない（`.git` と `.cargo` を消す）．tree の中に build しない．`v3/` を add しない．version と `SCHEMA_CHANGELOG.md` に触れない．

## 6. Mock と UHD

- Mock が X310 より緩くなる所はない：RF 前段は sim だけの模擬で，X310 の envelope（rate，channel，予約）の検査を通った後の信号の上にある．`window()` の上限は模擬の資源の上限．
- UhdRadio：触らない．`sim.radios.<radio>.frontend` を書いた BindingProfile を UHD で走らせたときは，今の `sim.radios` と同じく読まれない（MR-44 は Mock の規則．KL-20 のまま）．

## 7. 実機の test

なし（Mock と sim だけ．bench の送信なし．減衰器の確認は要らない）．

## 8. 実装者，sub-step，mutation

各 sub-step の終わりに `cargo fmt --all`，`-p ezsdr-sim` の `sim_vocabulary`，`sim_channel`，`sim_radios` と `--lib`，`-p ezsdr-mock-radio` の `--lib`，`mock_channel`，`mock_radio`，`mock_layout`，`-p ezsdr-server --lib` と `protocol`，`-p ezsdr-acceptance` の `sim_stages`，`lab`，`example_server` を流す（Neon M1，m2）．test の数と mutation の数は test plan だけに書く．

| sub-step | 中身 | 環境から見えること | 実装者 | review |
|---|---|---|---|---|
| C-1 | (A) 1，2，7，9 の署名，(B) 1，(C) 3 の `Err` → MR-45：`mix`，`draw`，`FrontEndContext`，`radiated(…, back)`（fake 五つは label を引くだけ），`field` の `Result` と呼び手，N74S5-RXQ-PRE の付け直し | 変わらない（`field` は `Err` を返さない） | **DeepSeek**（test plan が test と変更を固定する．機械的） | Opus＋Neon（`back` の新しい分岐がある．orchestrator の決定） |
| C-2 | (A) 3〜5，8〜12，(D) 1：trait と型，`Make::FrontEnd` と `check` の RF 前段版，段の側の種類の拒否と `implementation_of`（U-6），`--list-stages` の種類（U-15），`join_with_front_end`，front end の道，latch，`hear`，`horizon`，`has_front_end` | 段の場所に RF 前段の model を書けば CH-13 の種類の文．`frontend` は今の unknown field のまま | **Sonnet**（lock，入れ子，latch，`check` の設計） | Opus＋Neon |
| C-3 | (A) 6，(B) 2〜3，(C)：reader の `frontend` と schema，`frontend` の側の種類の拒否，`lookback` と `extra_c`，floor の `+ W`，prepare の三つの拒否，join の分け，印，`STAGE_FAILED`．Kernel の上の test（T の K1〜K3，F5．test の中の RF 前段で） | `frontend` が効く（受けて効かない段はない） | **Sonnet**（lifecycle と保持） | Opus＋Neon |
| C-4 | (D) 2〜4：`lab.iq_mixer`，`lab` の test，Python の test，規則の文，KL-63，KL-19，設計の直し（orchestrator） | 例が使える | Sonnet（文は orchestrator が owner の答えを渡す） | Opus＋Neon |

- **mutant の確かめ方**（Neon m3，workflow-ops §1）：DeepSeek（C-1）は `/tmp` の写し（`.git`，`.cargo` を消す）で新しい行の compile と kill を確かめてから足す．Sonnet（C-2〜C-4）は失敗を先に示す手元の確かめ（A 木の red，claimed の assert の行を引く）だけで，mutant を当てない．行は orchestrator が `remote_mutate.py` で流す．
- mutation の候補は T §5.2（行ごとに filter の test を名指す）．

## 9. spec と KL の文（着地の commit で）

- **CH-14**（新，`design/11-simulation-channel.md`）：`FrontEnd`，`Rf`，`Air`，`Tone`，`FrontEndContext`，`draw`，`Make::FrontEnd`，`join_with_front_end`，`field` の front end の道（§3 #2〜#7．`receive` は path がなくても呼ぶ．`hear` の検査の順），評価ごとの latch，W の上限 65 536，純関数の要求と memo の条件，再入と lock の注意，`check` の条件（4/4 は試験の条件で実機への適合を保証しない．owner Q7）．*Test:* T §2 の名．
- 一文ずつ：**CH-4**（RF 前段があれば和は `radiate` の成分と `receive` の値），**CH-6**（`join_with_front_end`），**CH-8**（`radiated(c, at, back)` の label `j − back`，obligation に `a − W·T_r`），**CH-9**（`s_m ≤ x ≤ a < now`，`hear` は `a − k·T_r ≤ a`），**CH-11**（純関数なら決定的．`draw`），**CH-12**（RF 前段のある radio の horizon の定義，floor は窓を含む，`retire`／`fold` は `W + e_c`），**CH-13**（`frontend` の鍵，種類の拒否と順 id → 種類 → hash），**SE-6**（`design/08-simulation.md:27`：`sim.frontend/<radio>` の stream と `draw`）．
- **MR-45**（新，`design/09-mock-radio.md`）：prepare で `make` を呼び `window()` を読んで join に渡す．`field` の誤りを MR-45 の `ModuleError` に．失敗した radio は利用者の code を二度と呼ばず `rx_finish` と release まで進む．（同じ round の device loss に勝つことは KC-32 の帰結なので MR-45 に書かず，KL-63 と設計 §8.7 に置く．Opus m6）
- MR-44：三つの prepare の拒否と，印が RF 前段の失敗でも立つこと（`:262` の段落）．MR-32（retire の `W + e_c`），MR-33（fold の同じ），MR-35（floor の `+ W`）に一文ずつ．
- EA-7（`design/16-easy-api.md:47-50`）：`--list-stages` の種類の列と `lab.iq_mixer`．EA-10d：注記は「表にない／hash 違い」だけに付き，種類違いには付かない．(1b) を採れば本文の「(a stage model or hash this server lacks)」（`design/16-easy-api.md:102`）を「(a stage or front-end model, or a hash, this server lacks)」に（owner Q1．Opus m9）．
- `KNOWN_LIMITATIONS.md`：**KL-63**（KL 新 E．設計 §8.9 の 1〜14 を利用者の文に．12 と 13 は §9.1 の直しの後の文．owner Q4）．KL-19 に暫定の一行と保持の式と例．`Mock & Simulator` の索引の行（`:24`）に KL-63．**KL の文は着地で owner に見せる**（13 は前提の訂正として説明する）．

### 9.1 設計の直しの文案（orchestrator が tree に入れる．owner の決定 Q-V5-4〈上限は sample 数のまま，量は KL に式で〉の範囲の訂正）

1. **§8.5 の「確定（CH-9）」の一文目**（v1 の brief は「§8.6・§8.7」と書いたが，CH-9 の不等式は §8.5 にある）：今の「ZOH（S1b）では Medium が送信を読む瞬間は `a − D_p < V`．…受信も `a < V` で同じ．`hear` は `a − k·ratio < a`．」を次に：
   > ZOH（S1b）では，RF 前段の `radiate` は port の格子の点 `s_m` で呼ばれ，`s_m ≤ x = a − δ_p ≤ a < now`（δ_p = 0 なら `x = a`）．`rf.tx(c, k)` の label は `⌊(s_m − o_c)/T_c⌋ − D_c − k`（k ≥ 0）なので，どの channel でも読む値は `now` より前に放射された値で，確定している（以下，CH-9(1) の根拠は今の文のまま）．`hear(f, k)` の瞬間は `a − k·T_r ≤ a < now`（k = 0 で等号）．
2. **§8.6 の「送信の窓」**を次に：
   > **送信の窓**：`retire` と `fold` で channel c の読む label から `W + e_c` を引く（`TxPlan` に `lookback`）．`e_c = ⌈T_max/T_c⌉`，`T_max` は X の送信 clock の比の最大（arm で全 stream の clock が決まる：`M/lib.rs:3426-3443`），`T_c` は c の比．`radiate(q, …)` は port q の格子の点 `s_m` で呼ばれ，`h − T_q < s_m ≤ x`（h は horizon）なので，`rf.tx(c, k)` の label は `⌊(h − o_c)/T_c⌋ − D_c − W − ⌈T_q/T_c⌉` まで下がる（C の plan review，Astra が独立に導出）．計算は比の交差積を u128 で，`i64` に入らなければ飽和（全部を保つ側），`W + e_c` は i64 の飽和加算で u32 に狭めない．timeline も label `j − k` の瞬間で読むので，fold も同じだけ下げる．
3. **§8.6 の「保持の量は時間で決まる」の式**：`(now − floor) + W·T_r + τ_p + τ_c + W·T_c + W_p` を次に（Opus m4：W を読み手と X に分ける）：
   > `(now − floor) + W_r·T_r + τ_p + τ_c + (W_x + e_c)·T_c + W_p`（`W_r` は最も遅れた読み手の窓で，RF 前段のない読み手は `W_r = 0`．`W_x` は送信の radio X の窓で，RF 前段のない X は `W_x = e_c = 0`．`e_c·T_c < T_max + T_c`：port の一周期と一 sample．`W_p` は S2 の核の半幅で，C では 0）

   段落の残り（約 1 GiB は上限ではない，`ideal` に上限なし，`delay_ns` も同じ仕組み）はそのまま．「KL 新 E と KL-19 に式と例」の式はこの式．
4. **§8.7 の「誰の名で終わるか」**を次に：
   > **誰の名で終わるか**：確定した sample と，読む radio ごとにどの評価が失敗するかは step の順に依らない（§8.5）．同じ round で二つの読む radio が MR-45 で失敗すれば（または別の radio の普通の step の失敗と重なれば），Run の終わりの名は step の順（pass，role，instance id）で最初に失敗した radio で，RF 前段の失敗なら名指されるのは読む radio（MA-30 `05:288`，`K/coordinator/stepping.rs:16-26,186-203`）．同じ round の別の radio の device loss は名を奪わない（KC-32 の帰結．Mock の規則ではない）：`apply_faults` は device loss を event にするだけで，Policy はその後の drain で反応する（`stepping.rs:178-203`，`pipeline.rs:1390-1404`）．MR-45 は `Failed` をその場で求め，KC-32 は最初の終わりを保つので，Run は step の順によらず `Failed { KC-30: <読んだ radio>: MR-45: … }` で終わり，`DEVICE_LOST` の event は Manifest に残る（Policy の Stop は `also` に）．前の版の「device loss も含めて順の最初」は誤り（C の plan review，Astra B1，Neon M2）．KL 新 E に Ceiling として書く．Kernel は変えない．
5. **§8.7 の末尾の test の箇条**の「二つの読む radio と同じ round の device loss で，終わりの名が MA-30 の順の最初であること」を次に：
   > 二つの読む radio の MR-45 で終わりの名が MA-30 の順の最初であること．同じ round の device loss では順によらず MR-45 が勝ち，`DEVICE_LOST` の event が Manifest に残ること．
6. **§8.9 の 12** を次に：
   > 12. 保持は時間で決まる：送信 channel は最も遅れた読み手の floor から今までの送信 sample に，読み手の窓 `W_r` 受信 sample（読み手に RF 前段がなければ 0），自分の窓 `W_x` 送信 sample と port の一周期（自分に RF 前段がなければ 0），path の遅延を足した分を，segment の単位で持つ（§8.6 の式）．x3xx の最悪（受信 約 98 kS/s，W = 65 536，送信 200 MS/s）で 1 channel あたり約 1 GiB．これは上限ではない：`ideal` に上限はない．coupling の `delay_ns` も同じ仕組み．
7. **§8.9 の 13** を次に：
   > 13. 同じ round で二つの読む radio が RF 前段で失敗すれば（または別の radio の普通の step の失敗と重なれば），Run の終わりの名は step の順（role，fragment 名）で最初に失敗した radio で，RF 前段の失敗なら名指されるのは読む radio であって RF 前段の radio ではない（MA-30．§8.7）．同じ round の device loss は名を奪わない（KC-32 の帰結：Run は MR-45 で `Failed`，`DEVICE_LOST` は event に残る）．確定した値と，読む radio ごとの失敗は順に依らない．
8. **§18 の「brief へ回した test」の C の行（:670）**の「二つの読む radio と device loss で終わりの名が MA-30 の最初」を「二つの読む radio の MR-45 で終わりの名が MA-30 の最初，同じ round の device loss では MR-45 が勝つ」に．

## 10. owner に聞くこと

それぞれ推す案を先に置く．Q2，Q3，Q5，Q6 は二人の reviewer が推す答えに賛成した．

- **Q1 拒否の文**（§4 の表）：(1) **推す：種類違いは専用の文**（`… is a stage, not a front end; put it in a channel's stages`／`… is a front end, not a stage; put it in sim.radios.<radio>.frontend`）で，`(see the server's --list-stages)` を含めないので Python の EA-10d の注記は付かない（今の注記は「入っていないか hash 違い」と案内し，種類違いでは誤る：Astra）．ほかの文は §4 のまま（path を先に，model を括弧，直し方か上限を文に，rule ID を頭に．U の段の文と同じ形．`hear` の窓の外の文を足した）．退けた案：(b) 種類違いにも印を付け，注記の文を三つの原因に広げる（注記が長くなり，直し方が置き場所なのに server を替えるよう読める）．(c) 置き場所を書かない短い文（直し方が文にない）．(1b) **推す：`STAGE_HINT`（`P/ezsdr/session.py:45-48`）の「a stage model」を「a stage or front-end model」に，EA-10d の本文（`design/16-easy-api.md:102`）の「(a stage model or hash this server lacks)」を「(a stage or front-end model, or a hash, this server lacks)」に**（`frontend` の model が server にないときも同じ注記が付くため．§9）．(b) 変えない（RF 前段でも「stage」と言い，少し誤る）．
- **Q2 失敗の後の Action の拒否の文**（`M/lib.rs:47`）：**推す：`MR-44: a stage or front end failed earlier in this Run; the radio takes no more Actions`**（印は一つのまま．既存の完全一致の test 二つを直す）．(b) 原因ごとに文を分ける（印に原因を持たせる状態が増える）．(c) 変えない（RF 前段の失敗で「stage」と言い，誤る）．
- **Q3 `--list-stages` の種類の語**：**推す：`frontend`**（環境の鍵と同じ語）．(b) `front_end`．(c) `rf`．
- **Q4 KL-63 と KL-19 の文**：**推す**：KL-63 の題「A front end (`sim.radios.<radio>.frontend`) has a bounded memory and runs only in the Mock」，本文は設計 §8.9 の 1〜14．**12 は直した式**（§9.1 の 6 の文：最も遅い読み手の floor から今まで＋読み手の窓 `W_r` 受信 sample〈RF 前段のない読み手は 0〉＋自分の窓 `W_x` 送信 sample と port の一周期〈RF 前段のない radio は 0〉＋path の遅延，segment の単位．x3xx の最悪で 1 channel あたり約 1 GiB は**上限ではない**，`ideal` に上限なし，`delay_ns` も同じ仕組み）．**13 は直した勝ち負け**（§9.1 の 7 の文：二つの読む radio の MR-45 か別の radio の普通の step の失敗では step の順で最初に失敗した radio，RF 前段の失敗なら名指されるのは読む radio．同じ round の device loss は KC-32 の帰結で名を奪わず，`DEVICE_LOST` は event に残る）．回避策は「二台を一つの radio に（KL-16，KL-50）」「記憶が要れば window を増やす（上限 65 536）」．KL-19 に同じ式と例．(b) 14 項を KL に全部書かず例の doc に回す．(c) KL を二つ（記憶と保持）に分ける．
- **Q5 `lab.iq_mixer` の param**：**推す**：`lo_channel`，`iq_channel` は必須で，`lo_channel != iq_channel`，どちらも `< tx_channels`．ほかは省略で恒等：`gain_db` 0，`imbalance_db` 0，`imbalance_deg` 0，`lo_leak_dbc` 省略で漏れなし，`taps` 省略で `[[1, 0]]`．範囲：dB は有限で ±400，deg は有限，taps は 1〜65 537 個の有限の `[re, im]`（W = len − 1 ≤ 65 536），未知の鍵は U の ``unknown field `<key>` ``．**`sim.radios` の 1 MiB の既存の制限（`S/radios.rs:313-316`）は tap の数と別に効く**（65 537 個は `[1,0]` の短い数字なら約 0.4 MB で入るが，長い数字では W の上限より先に 1 MiB で落ちる）．(b) すべて必須．(c) 既定を設計の例の値に（物理を黙って入れる）．
- **Q6 Manifest の行**：**推す：足さない**（`sim.radios` は環境として残り，model，hash，param が読める）．(b) Mock の新しい節 `ezsdr.radio.mock.frontend`．(c) stats に `frontend_window`．
- **Q7 `check` の RF 前段の channel の数**：**推す：`check(implementation, params)` のまま一つの入口で，RF 前段には `tx_channels = rx_channels = 4`．CH-14 の doc に「4/4 は check の試験の条件で，実機の channel 数への適合を保証しない．2 channel 専用や 5 channel 以上が要る model は検査できない」と書く**．(b) `check_front_end(implementation, params, tx_channels, rx_channels)` を足す（API が二つ）．(c) X310 と同じ 2．

## 自信の低い所

1. §5 の 1（`e_c`）．Astra が独立に導出して支持したが，code で示すのは T の R2（「`e_c` を消す」mutant が claimed の bit の assert で落ちる）まで．
2. 印を Run 全体の `has_front_end()` で立てること（Mock 自身の panic の扱いが RF 前段のある Run で変わる）．
3. `check_front_end` の作り（本物の Medium と偽の transmitter，二 instance の違う順列）．偽の memo を拾えるかは H10 の R3 型の fake で確かめるまで INFERRED．
4. 和の本体を一つの fn にして S1B の anchor を一度に保つこと．局所の名を一つでも変えれば行が外れる．C-2 の review で `rules.py --base` を先に流す．
5. F5 と K3 は C の行で殺せない（Kernel の振る舞い）．規律の例外として置いた．F5 で失敗と device loss を同じ round に揃えること：`kd_01_a_faulted_round_does_not_depend_on_fragment_names`（`A/tests/v58.rs`）の `at_ns: 1_999_001` の形を使い，同じ round は `rx_blocks` で示す：MR-45 で落ちる round の block は `rx_blocks` に数えられない（`M/lib.rs:914,947`）ので，`device_loss_only.rx_blocks == mr45_only.rx_blocks + 1` かつ `combined.rx_blocks == mr45_only.rx_blocks`，`DEVICE_LOST` の event の時刻が失敗の round（T の F5．Neon M1．v2 の「同じ数」は一 round ずれていた）．`DEVICE_LOST` が Manifest に残ることと `also` は VERIFIED（`Omit` でも request する：`stepping.rs:353-355`．Opus の再確認）．

## v2 の変更（処分の項目ごと）

数え方：処分の本文の 14 項（保持の式，Blocking 2，Major 9，Minor 2．同じ指摘を二人が出したものは一つ）と owner への問いの 4 行．**全部採った（18）**．ほかに土台の行番号の引き直し．

| 処分の項目 | どこをどう直したか |
|---|---|
| 土台（v2-task） | 頭の「土台」：HEAD `3cfb077f` で引き直し，`6c43d2c0` からの差は `lab.rs` の文だけで行はずれないと書いた．U の unknown key の文を ``unknown field `<key>` `` に（§4，Q5） |
| 保持の式（`e_c`，型，KL，CH-9） | §1 (B) 2 に `extra_c` と行の位置．§5 の 1 に Astra の支持，`T_max` の決まる所（VERIFIED `M/lib.rs:3426-3443`），u128 の交差積，飽和，u32 に狭めない．§3 #8 の不等式を `s_m ≤ x ≤ a < now` に．§9.1 の 1〜3 に設計 §8.5，§8.6 の文案（`W_p` は S2 の項と分けて名指し）．§9 の CH-9，CH-12 の一文．Q4 の KL の式 |
| Blocking：Astra B1 = Neon M2（同じ round の device loss） | §3 #15 を書き直し（MR-45 同士は順の最初，device loss には MR-45 が勝つ，`DEVICE_LOST` は Manifest に，Policy の Stop は `also` に．`ending.rs:257-273` を読んで VERIFIED）．§9 の MR-45，§9.1 の 4，5，7，8（設計 §8.7，§8.9 の 13，§18 :670）．Q4 の 13．自信の低い所 5．KL は着地で owner に見せる（§9） |
| Blocking：Neon B1（`hear(f, k > W)`） | §4 に `asked hear(<f>, <k>), beyond its window <W>`．§3 #4 に検査の順（`k > W` → f が有限 → `minus_periods` → floor の assert）．T の H6，H10，§5.2 |
| Major：Astra M1 = Neon M1（変更の一覧と anchor） | §2 の表を作り直し：sub-step の列，触る範囲の全 anchor を token 一致で引き直し（`anchor.py`），保つ方法か付け直しを行ごとに．`M/channel.rs:408,411,497,724`，`TxPlan` の literal 五つ，`ST/sim_radios.rs:557,727-732`，`MT/mock_channel/radios.rs:1249,1592`，`A/tests/example_server.rs:444`，`A/src/example_server.rs:3,17`，`S/radios.rs:345-350` の dispatch．`:3084` の W は次の行（§1 (B) 3），fold の項は前の行，retire は `let read` の次の行（I144-29），`join` は文のまま分岐（P164/P174），U-6 の付け直し，I144-01/02/06，S1B-*，U-9〜11，29．S4A-29 は `M/lib.rs:987`．§8 の毎回の test に Mock の `--lib`，`ezsdr-server --lib`，`example_server` |
| Major：Astra M2（受けて黙って効かない隙間） | sub-step を切り直した（§8 の表に「環境から見えること」の列）：`frontend` の鍵は C-3（Mock の配線と同じ）まで今の unknown field のまま．`Make::FrontEnd` と `check` の RF 前段版は同じ C-2．§1 の各項に sub-step．§5 の 6 |
| Major：Astra M3 = Neon M3（保持の test の空振り） | T の 模型1，R1〜R4，R6〜R8 と §5.2 の filter（brief は §5 の 1 の型だけ） |
| Major：Astra M4（H9，H6，H5，P3） | T の H9（floor は上がるだけ：`S/channel.rs:364-372`），H6，H5，P3 |
| Major：Astra M5（F1/F2） | T の F1 (1)〜(5)，F2．brief §5 の 2 に「段の後で降ろさない」 |
| Major：Astra M6（H10，F4） | §1 (A) 10 の `check_front_end`（二 instance に違う順列，同じ瞬間に二周波数，loopback）．T の H10，F4（Stop の境，違う周期，`tx`/`hear` の 0 と W，`now` の境の burst，C-52，C-53）．v1 の H11（順の入れ替え）は H10 と F4 に重なり，殺す行が書けないので削った |
| Major：Astra M7（既存の Run の bit） | §3 #1，#5．T の H1a（A 木で取った値），H1c（雑音は一回），H8 |
| Major：Astra M8 = Neon m1（IQ mixer の oracle） | T の E1〜E5（`mu=1, nu=0`，一般の式，量子化の前後，共役と符号，帯域の条件，E5 の境），P1 の fixture を分けた |
| Major：Neon M4（検査の順，`radiate` の有限，`check`） | §1 (A) 5（id → 種類 → hash），§3 #2（門の前に有限の検査），#4（`receive` は path がなくても），§1 (A) 10（`check` の RF 前段版の設計と `window() > 65_536` の拒否）．T の H6，H12，H10 |
| Minor：Astra Minor 1，Neon m2，m4 | §2 の anchor（I144-25，S1A-19，S4A-29 の所在），§1 (A) 1 の `draw` の re-export，T の se_06（`n = u64::MAX`），ea_07 の test 名の分け（`V/process.rs:153` の unit と `A/tests/example_server.rs:419`），§5.2 の filter と R6〜R8，K1/K2/F5 は `A/tests/sim_stages.rs:17-29` の環境を広げる |
| Minor：Neon m3（mutant の確かめ方） | §8 の「mutant の確かめ方」：DeepSeek は `/tmp` の写し，Sonnet は失敗を先に示すだけ，行は orchestrator が `remote_mutate.py` で．T §5.2 も |
| owner Q1 | §4 の一行目（専用の文，印を含めない）．§10 の Q1 を書き直し（(1b) `STAGE_HINT` の語を足した）．§9 の EA-10d．T の ch_13 の種類の test と Y1 |
| owner Q2，Q3，Q5，Q6 | §10：推す答えのまま．Q5 に 1 MiB の制限が tap の数と別に効くこと，`lo != iq`，`< tx_channels`．Q2 に既存の完全一致二つ．Q6 は K1 で環境の model・hash・param を見る |
| owner Q4 | §10 の Q4 の 12 と 13 を直した文に．§9.1 の 6，7 |
| owner Q7 | §1 (A) 3 と §9 の CH-14 に「4/4 は試験の条件」．§10 の Q7 |

### 処分の外で足したもの（v2 を書く中で見つけた）

- 土台を `main` `984ad397` に（U の着地．行は `3cfb077f` と同じ）．
- T の H11（順の入れ替え）を削った：H10 と F4 に重なり，殺す行が書けない．
- owner Q1 に (1b)：`STAGE_HINT` の「a stage model」を「a stage or front-end model」に．
- `point_at_or_before` の扱い（v3 で Opus m7 に従い，小さな fn にして今の順を保つ形に直した）．
- T：K1〜K3，F5 を C-3 へ（配線が C-3 なので C-4 では red にならない），K3 と F5 は C の行で殺せない Kernel の前提の test と明記．H4b（`hear` の CH-12 の assert．v1 の H4 にあり v2 の最初の稿で抜けた）と C-59．一つの行に filter は一つにして C-56〜C-63 を足した．R9 の `Rational::new` は u64 の項を受ける（構成できる）ことを確かめ，切り上げの式を指定．

## v3 の変更（再確認の処分の項目ごと．すべて採った：14 項）

| 処分の項目 | どこをどう直したか |
|---|---|
| Neon M1（F5 の同じ round の証拠） | 自信の低い所 5 と T の F5：`device_loss_only.rx_blocks == mr45_only.rx_blocks + 1`，`combined.rx_blocks == mr45_only.rx_blocks`，`DEVICE_LOST` の event の時刻が失敗の round（`M/lib.rs:914,947` で確かめた） |
| Neon M2（C-63 は生き残る） | T：C-63 を外した（印の欠落は C-47 が殺す．`stop_at` は `catch_unwind` と `failed.get_or_insert` で印を見ない：`M/lib.rs:1810-1824`）．K2 は segment の終わりの行も assert し，MR-45 の文を殺す行（C-64）で |
| Opus m1 = Neon m1（C-1 の review） | §8 の表を Opus＋Neon に．v2 の変更の M2 の行と「処分の外」の行から「Neon だけ」を消した |
| Opus m2（R4，F4，K3，F5 の種類） | T：R4，F4 を mutant に（A 木の C-2 では配線がない）．K3，F5 の種類の欄を「Kernel の前提．A 木では動かない」に |
| Opus m3（R2 の fold の版の空振り） | T：R2b に分け，tune は burst を予約する前に出す（burst の外）．`rejected == 0` と fold の後の `tx_changes` を assert．fold の `e_c` だけを消す行 C-65 |
| Opus m4（W を `W_r` と `W_x` に） | §9.1 の 3（設計 §8.6 の式）と 6（§8.9 の 12），§10 の Q4 |
| Opus m5（名指されるのは読む radio，普通の失敗も順） | §3 #15，§9.1 の 4（§8.7）と 7（§8.9 の 13），§10 の Q4 |
| Opus m6（device loss に勝つのは KC-32 の帰結） | §9 の MR-45 から外し，§3 #15，§9.1 の 4，7 に「KC-32 の帰結」 |
| Opus m7（RF 前段のない path は今の順） | §1 (A) 9：S1B-15/40 の token を持つ小さな private fn，RF 前段のない path は今の順，`m < 0` を飛ばすのは RF 前段の道だけ．§3 #2．T の H1a に `x < origin` の sample |
| Opus m8，Neon m2（局所の名，I144-04） | §1 (A) 9 の名の一覧に `at`，`x`，`root_hz`，`tx`，`tx_channel`．§1 (A) 11 に I144-04 の token を写さない書き方 |
| Opus m9（EA-10d の本文） | §9 の EA-10d と §10 の Q1 (1b) に本文の直しの文 |
| Opus m10，m11（溢れの文，H4b） | §4 に `minus_periods` の溢れの全文．§3 #4，#9 はそれを指す．T の H4 の assert，H4b に `#[cfg(debug_assertions)]` |
| Neon m3（E1b の帯域） | T の E1b に帯域分離の条件 |
| Neon m4（H9 の順，U-15 の new，C-08） | T：H9 の (iii) を別の Medium で最初に．U-15 の new を `let _ = (&implementation.id, hash, kind);` に．C-08 を「`rf.tx` が `c` の代わりに port を読む」に |
