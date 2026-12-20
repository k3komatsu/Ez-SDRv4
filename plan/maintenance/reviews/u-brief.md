# U：利用者の Rust 段の口（server の表，`--list-stages`，`check`，`Iq` の演算）と例 `lab.*` — brief（v1）

**危険：なし（設計 §18 の「いいえ」を確かめた．理由は §0）**．test plan（`test-plan.md`）は書かない．各 test の assert と捕まえる故障は §6 に置く．
設計：`plan/maintenance/36-sim-impairments.md`（v6）§4.3，§4.4，§4.6，§7.1〜7.3，§15（NX-3，EA-10d，PO-11），§18 の U の行（:627）と「brief へ回した test」の U の行，末尾の owner の決定（P10，Q-R2′）．処分：`36-dispositions.md`（A-M8，F-m5，M3，minor：拒否，minor：mixer の例（`unit(0)`），まとめ-4）．
行番号は worktree `~/local_work/Ez-SDRv4-s1b`（`work/s1b`，`c9038786`．S1b は着地の直前で，U はその上に立つ）で読んだ．VERIFIED は読んだ，INFERRED は推論で確かめ方を添える．書いた人：Opus（読むだけ），2026-12-20．
略号：`S/`＝`crates/ezsdr-sim/src/`，`M/`＝`crates/ezsdr-mock-radio/src/`，`SV/`＝`crates/ezsdr-server/src/`，`A/`＝`crates/ezsdr-acceptance/`，`K/`＝`crates/ezsdr-kernel/src/`，`P/`＝`python/`．

## 0. risk の判断

AGENTS §9 step 1 の六つに照らした．
- **queue，deadline**：触らない．段は予約と publish の今の位置で呼ばれ（S1a），U はその呼び出しを変えない．
- **lifecycle**：触らない．段の instance の寿命（送信は burst ごと，受信は prepare で作り Run の間），失敗の印 `user_code_failed`，後始末，panic の扱いは S1a で入って review と mutation を通った（`M/lib.rs:146-149,884-885,997-1022,1806-1819,2176-2205,2734-2772,2953-2967`，MR-44 `design/09-mock-radio.md:259-266`．VERIFIED）．U は Mock の code を一行も変えない（`with_stages` を server が呼ぶだけ：`M/lib.rs:739-743`）．
- **identity**：新しい照合は一つ（環境の `hash` と server の表の `hash` の等しさ）．validate の純関数で，失敗は拒否として返るだけ．object や stream の identity には触れない．
- **FFI ownership**：なし．
- **fake/hardware の境**：UHD Provider，FakeDevice は変えない．`assemble` は UHD の Run も組むが，U が足すのは `RadiosCheck` の表と Mock への `with_stages` だけ（`SV/catalogue.rs:76-99,156-194`．VERIFIED）．
- **Kernel**：変えない（§17）．

よって risky でない．ただし二つ同じ形の取り違えがありうるので，§4 の規律と §6 の test で縛る：(i) validate の check と Mock が別の表を持つ（validate を通り prepare で `MR-7: CH-13: … is not in this server` になる），(ii) server の三つの `assemble` 呼び出し（`SV/lib.rs:356,451,528`）のどれかに表が届かない．

## 1. 何をするか（推す形一つ）

Kernel，UHD Provider，FakeDevice，MockRadio の code は変えない．

**(A) Vocabulary（`ezsdr-sim`）．純関数だけ**
1. **`Iq` の演算**（`S/stage.rs:13-20` の隣．依存は増やさない：`A/tests/governance.rs:95`）：`impl Add for Iq`，`impl Sum for Iq`（空は `ZERO`），`impl Mul for Iq`（複素：`(a.re·b.re − a.im·b.im, a.re·b.im + a.im·b.re)`，この順の式），`impl Mul<f64> for Iq`，`pub const ZERO`，`pub fn conj(self)`，`pub fn unit(self)`：`n = re.hypot(im)`，`n == 0.0` なら `ZERO`（`unit(0) = 0`．`36-dispositions.md:282`），ほかは `(re/n, im/n)`．`hypot` は subnormal の入力で 0 にならない（素朴な `sqrt(re²+im²)` は `(5e-324, 0)` で 0/0 = NaN）．有限でない入力の結果は決めない（段の出力の照合が MR-44 で止める）．`Sub`，`Neg`，`abs` は足さない（設計 §7.1 の一覧どおり．例は `hypot` を直に呼ぶ）．
2. **`hash` の照合**（`S/radios.rs:460-478` の `parse_stage`）：`Other` は **`hash` を必須の文字列**とし（owner Q1．推す (a)），表の `StageImpl.hash` と `==` で比べる．順は今の「`model` が表にない」の後．文（Q2 で owner．推す形）：
   - 表にない：`CH-13: <path>: model <m> is not in this server (see the server's --list-stages)`（今の文 `:475` に括弧を足す）
   - `hash` がない：`CH-13: <path>: hash is required for model <m> (this server's is "<h>")`
   - `hash` が文字列でない：`CH-13: <path>: hash must be a string`
   - 違う：`CH-13: <path>: model <m> has hash "<h>" in this server, not "<written>" (see the server's --list-stages)`
   `gain_table` の `hash` は今どおり未知の鍵（`S/radios.rs:27`．`ch_13_reader_refuses` が pin）．`Other` の `value` は今どおり元の object（`model`，`hash` を含む）を `make` に渡す．
3. **schema**：`StageSpec` の二つ目の枝（`S/radios.rs:268-276`）に `"hash": {"type": "string"}` と `"required": ["model", "hash"]`．`schemas/sim/radios.v1.json` は `EZSDR_UPDATE_SCHEMAS` で作り直す（`se_12_schema_freeze`）．
4. **表**：`ezsdr_sim::stage::table(extra: &[StageImpl]) -> Result<Vec<StageImpl>, String>`：`builtin()` の後に `extra` を並べ，同じ `id` が二度あれば（組み込みとの重なりも）`two stage implementations are registered as <id>`（NX-3 の `NativeExecutor::new` と同じ考え：`crates/ezsdr-exec-native/src/lib.rs:246-258`．VERIFIED）．`RadiosCheck::new(table: Vec<StageImpl>)`（`table` の結果をそのまま持つ），`RadiosCheck::builtin()` は `new(builtin())`（`S/radios.rs:594-603`）．`ezsdr_sim::register_with_stages(registry, checks, kinds, table: Vec<StageImpl>)`，`register` は `register_with_stages(…, builtin())`（`S/lib.rs:92-99`．呼び手 10 か所は変えない）．
5. **`ezsdr_sim::stage::check(implementation: &StageImpl, params: &serde_json::Value) -> Result<(), String>`**（設計 §7.3．作者が自分の test で呼ぶ道具．Mock は呼ばない）：
   - 入力：`SimRng::new(0, "sim.stage.check/input")` から 4 096 個の `Iq`（各成分 `[−1, 1)`）．`Begin`：`Why::Burst`，瞬間は `RootInstant::of_sample(0, 1000/1, 0)`，rate 1 MS/s，1 GHz，0 dB．`StageContext`：`Place::new("check", Tx, 0)`，`SimRng::new(0, "sim.stage.check/stage")`．
   - (1) instance A を作り（`make` の誤りはそのまま `Err`），`begin`，一回の `process` で全部 → 参照．各 sample が有限でなければ `Err("<id>: sample <n> is not finite")`．
   - (2) instance B と C を同じ context の clone で作り，`SimRng::new(0, "sim.stage.check/chunks")` から引いた 1〜257 の長さの chunk で，B と C を **交互に** 進める（C の chunk の列は B と別の引き方）．B と C の出力が参照と `to_bits` で等しくなければ `Err`（どちらか，最初の違う sample の番号，「分け方か instance の間の共有の状態で出力が変わった」）．
   - (3) `memory()` は照らさない（宣言の正しさは作者が自分の test で：§6 U-L2 の形）．
   - 書く：一つの instance の中の順の再実行（begin を二度）は照らさない（受信の段は start を越えて状態を保ってよい：§7.2）．
6. **spec**：CH-13 に `hash`，文，`table`，`RadiosCheck::new`，`Iq` の演算，`check`（§8）．SE-1 に `register_with_stages`．

**(B) server（`ezsdr-server`）と embedding**
1. `Config.stages: Vec<StageImpl>`（`SV/lib.rs:72-90`．`Config::new` は空）．doc：「`sim.radios` が名指せる段，組み込みの外（CH-13，MR-44）」．
2. `assemble(profile, inputs, implementations, open_device, find_device, store, stages: Vec<StageImpl>)`：**最後に**足す（EA-7b の「第四，第五，第六」の文を変えずに済む）．中で一度 `let table = ezsdr_sim::stage::table(&stages).map_err(|e| format!("EA-7: {e}"))?;`（Mock がいなくても照らす），`registries(table.clone())` が `register_with_stages` を呼び，`RADIO` の枝で `radio.with_stages(stages.clone()).with_medium(…)`（`SV/catalogue.rs:178-181`）．**validate の check と Mock の表は同じ `stages` の一つの値から作る**（§0 (i)）．
3. `Server` に `fn assemble(&self, profile, inputs, store) -> Result<Assembly, String>` を一つ置き，三つの呼び出し（`SV/lib.rs:356,451,528`）をそれにする（§0 (ii)：表を渡す所を一つにし，mutation の行も一つ）．
4. `run_process(program, args, implementations, stages: Vec<StageImpl>, fail_stop)`（`SV/process.rs:45`．`fail_stop` は最後のまま）．引数 **`--list-stages`**：`ezsdr_sim::stage::table(&stages)` の一覧を標準出力へ一行ずつ出して `ExitCode::SUCCESS`（形は Q3．推す (a)：`<id>\t<hash>\t<kind>`，組み込みは hash を `-`，kind は `stage`．C で `frontend` が増える）．表が重なれば標準エラーに文を出して status 2．usage と `--help` の一行に `[--list-stages]`．
5. 呼び手：`SV/main.rs:19`（`Vec::new()`），`A/src/bin/ezsdr-example-server.rs:18`（`ezsdr_acceptance::example_server::stages()`），`A/src/example_server.rs`（`pub fn stages() -> Vec<StageImpl> { crate::lab::stages() }`，`config` に `stages: stages()`），`A/src/rig.rs:203`（`crate::lab::stages()`），`A/src/rig.rs:246`，test の直の呼び出し `A/tests/uhd_component_actions.rs:362`，`uhd_d2.rs:67`，`hardware_reactor.rs:57`（**feature `uhd` でしか compile しない**：gate の `uhd-clippy` が拾う：`plan/maintenance/tools/gate.py:345,385`．U-2 の終わりに `rdev.py` で `cargo clippy -p ezsdr-acceptance --features uhd --test hardware_reactor`），`hold/mod.rs:49`，`reactor/mod.rs:155`（`vec![]`）．
6. spec：EA-7（`Config.stages`，`assemble` の第七引数，`register_with_stages`，表の重なりの拒否），EA-7 の段落 `design/16-easy-api.md:48`（`run_process` の引数と `--list-stages`，example server は lab の段も持つ）．

**(C) 例（`A/src/lab.rs`，新）と Python**
1. module の先頭：「例であって Vocabulary の約束ではない（id と param は変えてよい．像や spur の要望は受けない）．自分の段は自分の crate で `run_process` を呼ぶ server に入れる（`ezsdr-example-server` の `main` と同じ）」（設計 §4.3）．`pub fn stages() -> Vec<StageImpl>`（二つ）．`A/src/lib.rs` に `pub mod lab;`．po_11 は `src/` を走査する（`A/tests/governance.rs:191-207`）ので `HashMap`，壁時計，`rand::` を使わない．
2. **`lab.memory_polynomial`**（送信の PA．hash `"lab.memory_polynomial 1"`）：param `coefficients`（必須．K 行 × M 列の `[re, im]`，`1 ≤ K ≤ 16`，`1 ≤ M ≤ 1024`，行の長さは揃う．上限は Q4）．`y[n] = Σ_{k<K} Σ_{m<M} c[k][m] · x[n−m] · |x[n−m]|^k`（`|x|` は `hypot`，冪は `powi(k)`，burst の前は 0）．`memory() = M − 1`．`begin` で履歴を 0 にする（送信は burst ごとに新しい instance なので同じ）．状態は直前 `M − 1` 個の入力．`make` の拒否：鍵 `model`，`hash`，`coefficients` のほか（`unknown key <k>`），形と範囲（`coefficients must be 1 ..= 16 rows of 1 ..= 1024 [re, im] pairs, all rows the same length`）．
3. **`lab.phase_noise`**（受信の LO．hash `"lab.phase_noise 1"`）：param `linewidth_hz`（必須．`0 ≤ linewidth_hz ≤ 1e9`．上限は Q4）．Wiener の位相：sample ごとに `φ ← φ + σ·g`，`g` は `ezsdr_sim::channel::gaussian_pair(&mut rng).0`（一 sample に一組．`S/channel.rs:545-548`），`σ = sqrt(2π·linewidth_hz / rate)`（`rate` は `begin` の `Begin.rate` の `num/den`），`x ← x · (cos φ, sin φ)`．**`begin` は φ も乱数も戻さない**（segment の間で状態を保つ：設計 §4.3，§7.2）．doc に二つの Ceiling：欠落（overflow，sequence error）と止まっている間は φ が進まない，送信に置けば repeat の周期で繰り返す（P10）．
4. `example_server` の doc（`A/src/example_server.rs:1-3,10`）と `P/examples/README.md` の example server の行に「`lab.memory_polynomial`，`lab.phase_noise` の段も持つ（`--list-stages`）」．
5. **Python の一行**（EA-10d．`connect()` だけ．`run()` は結果を返すので足さない：`36-dispositions.md:293`）：`P/ezsdr/session.py:39-44` の隣に `STAGE_HINT`（文は Q5），`:1717` の条件の隣で，termination の reason に `"--list-stages"` を含めば同じ形で足す（NX-3 と両方なら両方）．`v58_10` の禁止語（`A/tests/v58.rs:107-123`）を書かない：`sim.`，`mock` などを含めない．docstring（`:1680-1684`）に一文．
6. **KL-18** に一行（Q6）．spec：EA-10d（`design/16-easy-api.md:100`），Changes の行．

## 2. 変える所

| # | 段 | file（行は `c9038786`） | 変えること | tag |
|---|---|---|---|---|
| 1 | U-1 | `S/stage.rs:13-20,104-129` | `Iq` の演算，`table`，`check` | VERIFIED |
| 2 | U-1 | `S/radios.rs:460-478`（`parse_stage`），`:268-276`（schema），`:594-603`（`RadiosCheck`） | `hash`，`RadiosCheck::new` | VERIFIED |
| 3 | U-1 | `S/lib.rs:91-99` | `register_with_stages` | VERIFIED |
| 4 | U-1 | `schemas/sim/radios.v1.json` | 生成し直す | — |
| 5 | U-1 | test：`crates/ezsdr-sim/tests/sim_radios.rs`（`:31` の `test.add` の環境に `hash`，`:405` の文），`crates/ezsdr-mock-radio/tests/mock_channel/radios.rs:585,602-614`（test の段の JSON に `"hash": "test"`．helper 五つと inline），`crates/ezsdr-sim/tests/sim_vocabulary.rs`（schema） | 既存の test の段に `hash` を足す（`hash` 必須の帰結） | VERIFIED（grep：`mock_channel/radios.rs` の helper 五つ（`:602-614`）と inline，`sim_radios.rs` の組み込みでない model 六か所） |
| 6 | U-2 | `SV/lib.rs:72-90,356,451,528`，`SV/catalogue.rs:76-99,156-194`，`SV/process.rs:45-63`，`SV/main.rs:19` | §1 (B) | VERIFIED |
| 7 | U-2 | `A/src/bin/ezsdr-example-server.rs:18`，`A/src/example_server.rs`，`A/src/rig.rs:199-204,244-247`，`A/tests/{uhd_component_actions.rs:362,uhd_d2.rs:67,hardware_reactor.rs:57,hold/mod.rs:49,reactor/mod.rs:155}` | 引数を足す（U-2 では `lab` はまだないので example server と rig は `Vec::new()`，U-3 で差し替え） | VERIFIED |
| 8 | U-3 | 新 `A/src/lab.rs`，`A/src/lib.rs:6-15`，`A/src/example_server.rs`，`A/src/rig.rs:203` | §1 (C) 1〜4 | — |
| 9 | U-3 | `P/ezsdr/session.py:39-44,1680-1684,1717-1719` | 一行と docstring | VERIFIED |
| 10 | U-1〜3 | `design/11-simulation-channel.md:107-131`（CH-13），`design/08-simulation.md`（SE-1），`design/16-easy-api.md:47-48,100`，Changes の表，`KNOWN_LIMITATIONS.md:285-290`（KL-18），`P/examples/README.md` | §8 | VERIFIED |
| 11 | U-1〜3 | `plan/maintenance/tools/mutations.json` | §7 の行 | — |

変えない所：`M/` 全部（段の呼び出し，印，後始末，`make` の拒否の文），Kernel，`ezsdr-radio`，`ezsdr-radio-uhd`，`exec-native`，`_common.py`．

## 3. 操作の列と期待

| # | 列 | 期待 | tag |
|---|---|---|---|
| E1 | example server に `connect`，profile の `sim.radios.radio.tx.0.stages = [{model: lab.memory_polynomial, hash: "lab.memory_polynomial 1", coefficients: [[[1,0]],[[0,0]],[[-0.4,0]]]}]`，定数 0.5 の repeat を送り，受信を capture | 段のない同じ Session に対し受信の振幅が 0.9 倍（`0.5 − 0.4·0.5·0.25 = 0.45`） | 道は VERIFIED（`M/lib.rs:2734-2772`），数は INFERRED（U-E1 で確かめる） |
| E2 | E1 の profile を shipped server に | `RunEnded`，stage `validate`，reason に `CH-13: sim.radios.radio.tx.0.stages[0]: model lab.memory_polynomial is not in this server (see the server's --list-stages)`，例外の文に STAGE_HINT | validate の道は VERIFIED（`K/coordinator/pipeline.rs:299-301`，`SV/catalogue.rs:82`）．Python の形は EA-10 |
| E3 | E1 で `hash: "lab.memory_polynomial 0"` | 同じく validate，「has hash … not …」，STAGE_HINT | — |
| E4 | E1 で `hash` を書かない | validate，「hash is required …」．STAGE_HINT は出ない（token がない） | — |
| E5 | E1 で `coefficients: []` | `RunEnded`，stage `prepare`，reason `KC-12: fragment radio: MR-44: sim.radios.radio.tx.0.stages[0] (lab.memory_polynomial): coefficients must be …`．STAGE_HINT は出ない | VERIFIED（`M/lib.rs:2176-2190`，KC-12 `design/06-kernel-coordinator.md:240`） |
| E6 | `ezsdr.run(spec, profile)` を shipped server で E2 の profile | 例外なし，result の termination が `failed`，stage `validate`，reason に CH-13 の文（run には一行を足さない） | KL-24 と同じ道（`P/tests/test_example_server.py:154-168` の前例） |
| E7 | `ezsdr-example-server --list-stages` | 三行（`gain_table	-	stage`，`lab.memory_polynomial	lab.memory_polynomial 1	stage`，`lab.phase_noise	lab.phase_noise 1	stage`），status 0，標準入力を読まない．shipped は一行 | — |
| E8 | `assemble` に同じ id の段を二つ（または `gain_table`） | `Err("EA-7: two stage implementations are registered as <id>")`．`connect` は `ServerError` `refused` | NX-3 の前例 VERIFIED |
| E9 | Spec Run（rig，Kernel 経由）で受信に `lab.phase_noise` `linewidth_hz: 1e4`，seed 7 を二回，seed 8 を一回 | 同じ seed の capture は byte で等しく，seed 8 と違う．Manifest の environment に `model` と `hash` が書いたまま残る（SB-27 `design/03-*.md:281`） | 決定性の道は VERIFIED（`M/lib.rs:2196` の rng の名） |
| E10 | test の段 `test.nan`（`make` は通り，`process` が NaN）と `test.panic`（`process` が panic）を `ezsdr_server::assemble(…, stages)` で Spec Run の送信と受信に | NaN：`Failed`，reason `KC-30: radio: MR-44: sim.radios.radio.<tx|rx>.0.stages[0] (test.nan) gave a non-finite sample`，cleanup failure 0．panic：`Failed`，reason `KC-30: radio: a Module panicked`（model を名指さない：Ceiling）．どちらも段は一度しか呼ばれない | KC-30 `06:394-396`，S1a の gap（`s1a-test-plan.md:150`） |
| E11 | `test.panic_make`（`make` が panic）を prepare で | `Failed`，stage `prepare`，reason `KC-12: fragment radio: a Module panicked`（Ceiling） | KC-12，KC-30 |

## 4. 規律と前の review から先に潰すもの

- **表は一つの値から**：`assemble` の中で `stages` を一度受け，`table(&stages)` を check に，同じ `stages` を Mock に．check と Mock の表を別々に作り直す道を作らない（`mech:radio-rule-implemented-twice` の配線版）．server の三つの呼び出しは `Server::assemble` 一つを通す．
- **規則は `ezsdr-sim` に一つ**：`hash` の照合は reader だけ（Mock の `MR-7: CH-13` と validate の CH-13 は同じ関数）．重なりの拒否は `stage::table` だけ（`--list-stages` も `assemble` もこれを呼ぶ）．
- **失敗を値に潰さない**（S1a C1，C2：`mech:failure-collapsed-into-value`）：`check` は有限でない出力を `Err` にし，0 にしない．`unit` は 0 のときだけ `ZERO` で，NaN を 0 にしない．lab の段は param の誤りを `make` の `Err` で返し，既定の値に落とさない．
- **溢れ**（S1a C4，C5，S1b Astra Major 1，2）：`|x|^k` と係数の積は大きな param で無限になりうる → MR-44 で止まる（拒否でなく実行中の停止．§6 U-L1 の (iv) が pin）．`memory_polynomial` の M と K，`phase_noise` の `linewidth_hz` に上限を置く（repeat は `⌈(M−1)/L⌉ + 1` 周期を流す：`M/lib.rs:2764-2766`．上限なしでは M = 10^9 で時間と memory が溢れる）．`unit` は `hypot`（素朴な二乗の和は subnormal で 0，大きな値で無限）．φ は丸めない（`rem_euclid` で畳まない．畳む利点は 10^6 rad を越える長い Run の 10^-10 程度の精度だけ）．
- **空振りの test**（S1a `s1a_b5b` (5)，S1b W5，S1B-26，S1b-2 の `segments`）：e2e は段が **実際に掛かった** ことを値で見る（E1 の 0.9 倍，E9 の seed 違い）．拒否の test は「その文がそこにある」ことを先に assert してから一行の有無を見る（E4，E5，E6 の否定は reason に CH-13 か MR-44 がある前提を assert）．`--list-stages` は行を完全一致で．重なりの test は重なりがなければ通る構成で．
- **failing-first は前で流す**：U-1 の各 test は今の code（`c9038786` に S1b を載せた木）で落ちることを，実装の前に流して示す（DeepSeek の task は落ちる行を引用）．mutant は checkout にも写しにも当てない．新しい行は step 6 の `remote_mutate.py` で回す（AGENTS §7，S1a #22，S1b D20）．
- **`/tmp` の写し**（Neon の review，比べのための別の木）：`rsync` の後に `.git` と `.cargo` を消す（S1a の手元の検証：`.cargo` が target dir を共有して古い binary が Fresh）．Python の test は木ごとに別の `CARGO_TARGET_DIR` で `ezsdr-server` と `ezsdr-example-server` を build し直し，その path を `EZSDR_SERVER`，`EZSDR_EXAMPLE_SERVER` に渡す（S1b E7）．
- **Python の時刻**（S1b-3 Neon Major 1）：untimed の repeat は Action の 5 ms 後に出る．capture の前に `sdr.sleep(0.006)`（`P/tests/test_example_server.py:50-53` の `listening`）．x3xx の head（KL-47）の sample は振幅の比から外す（最初の 1 000 sample を捨てる）．
- **feature で隠れた呼び手**：`hardware_reactor.rs` は既定の build に入らない．U-2 の終わりに `rdev.py` で `--features uhd` の clippy を流す．

## 5. 新しい拒否と EA-16，user spec

| 拒否 | いつ | Python に見える形 | 直し方 |
|---|---|---|---|
| `hash` がない，文字列でない，違う；model が表にない（文に `--list-stages`） | validate，CH-13 | `connect`：`RunEnded`（stage `validate`）＋ model が表にないか hash が違えば STAGE_HINT．`run`：failed の result | example server か自分の server を `EZSDR_SERVER` に．`--list-stages` で hash を見る |
| lab の段の `make` の拒否 | prepare，MR-44（S1a の道のまま） | `RunEnded`，stage `prepare`，`KC-12: fragment radio: MR-44: …` | `make` の文 |
| 同じ id の段が二つ（embedding の誤り） | `assemble`，EA-7 | `connect`：`ServerError`（`refused`） | embedding を直す |
| `--list-stages` で表が重なる | process の起動 | status 2 と標準エラー | 同じ |

EA-16 の例外の表（`design/16-easy-api.md:157`）に新しい型は要らない（`RunEnded`，`ServerError` のまま）．EA-10d の文だけ足す（§8）．EA-18（Python が節の名を書かない）は守る：STAGE_HINT は `sim.radios` を書かない．
拒否しないもの：`make` を通った段の誤った振る舞い（作者の責任．`check` で作者が見る），`hash` が同じで中身が違う段（hash は作者の label：KL-18）．

## 6. test の一覧（assert と捕まえる故障）

| id | test（名は規則から） | 段 | assert | 捕まえる故障 |
|---|---|---|---|---|
| U-I1 | `ch_13_iq_arithmetic_by_hand`（`sim_radios.rs`） | U-1 | `(1,2)·(3,4) = (−5,10)`，`(1,2)·2.0 = (2,4)`，`(1,2)+(3,4) = (4,6)`，空の `Sum` = `ZERO`，三つの `Sum` = 足し算，`conj(1,2) = (1,−2)`，`unit(3,4) = (0.6,0.8)`，`unit(ZERO) == ZERO`，`unit(−0.0, 0.0)` が `ZERO`，`unit(5e-324, 0) = (1,0)`，`unit(1e308,1e308)` が有限で `(1/√2, 1/√2)` から 1 ULP 以内 | 複素積の符号，`unit(0)` の NaN，素朴な二乗の和（subnormal で NaN，大きな値で 0） |
| U-H1 | `ch_13_reader_checks_the_stage_hash`（`sim_radios.rs`） | U-1 | 正しい hash で `Other` を元の object で返す．`hash` なし，数の `hash`，違う hash，表にない model の四つの文を完全一致で．`gain_table` に `hash` は未知の鍵のまま | 照合の向き（`==` と `!=`），必須の抜け，文の path |
| U-H2 | `ch_13_stage_schema_discriminates_by_model`（既存を広げる） | U-1 | `hash` のない `Other` を schema が拒み，ある `Other` と `hash` のない `gain_table` を通す（`jsonschema` で．S1a-1 の `oneOf` の誤りと同じ所） | schema の `required` の抜け，`oneOf` が両方に当たる |
| U-T1 | `ch_13_the_stage_table_refuses_a_second_id` | U-1 | `table(&[a, a'])`（同じ id）と `table(&[gain_table と同じ id])` が `Err("two stage implementations are registered as …")`，`table(&[a, b])` は `[gain_table, a, b]` | 重なりの見逃し（後の方が黙って隠れる：`stage_defs` は最初を取る `M/lib.rs:234-240`） |
| U-T2 | `ch_13_radios_check_takes_the_server_table` | U-1 | `RadiosCheck::new(table(&[test.add]))` は `test.add`（正しい hash）の文書に violation なし，`RadiosCheck::builtin()` は同じ文書に「not in this server」．`register_with_stages` が登録する check も同じ（`AdmissionCheckRegistry::run`） | check が組み込みの表しか持たない |
| U-C1 | `ch_13_check_accepts_a_sound_stage` | U-1 | 組み込み `gain_table`（−6 dB，30°）と `test.memory3`（因果，状態つき）で `Ok(())` | `check` が正しい段を誤って拒む（chunk の境の扱い） |
| U-C2 | `ch_13_check_refuses_what_breaks_determinism` | U-1 | 三つの悪い段が `Err`：process の呼び出しごとに乱数を一つ引く段（分け方で変わる），`static AtomicU64` を足す段（instance の間で共有），三つ目の sample で NaN を出す段（`sample 2 is not finite`）．`make` が拒む param は `make` の文のまま `Err` | `check` の比べの抜け（chunk，交互，有限） |
| U-S1 | `ea_07_the_stage_table_reaches_the_check_and_the_mock`（`ezsdr-server` の test．in-process の `Server`，`Config.stages = [test.scale]`） | U-2 | ideal の loopback で送信に `test.scale`（×0.5）を書いた `connect` が通り，受信の値が段のない Session の 0.5 倍（f32 の丸めの内で）．同じ環境を `Config.stages = []` の server に → `ended` で reason に `not in this server` | `assemble` が Mock か check の片方にしか表を渡さない，`Server::assemble` が表を落とす |
| U-S2 | `ea_07_two_stage_implementations_with_one_id_are_refused` | U-2 | `assemble(…, stages = [x, x])` と `[gain_table と同じ id]` が `Err` で文が完全一致．`[x, y]` は `Ok` | 重なりの拒否が `assemble` に届かない |
| U-S3 | `ea_07_list_stages_prints_the_table`（`ezsdr-server/tests` で `CARGO_BIN_EXE_ezsdr-server`，`A/tests/example_server.rs` で example） | U-2，U-3 | stdout の行が完全一致（E7），status 0，stdin を閉じずに渡しても終わる | 出力の抜け，`--list-stages` が serve に落ちる |
| U-L1 | `lab_memory_polynomial_by_hand`（`A/tests/lab.rs`，新） | U-3 | 係数 `[[(1,0),(0.5,0)],[(0,0),(0,0)],[(−0.1,0),(0,0)]]` と入力 `[1, 0, 0]` → `[0.9, 0.5, 0]`．複素係数の一例．(iv) `[[(1e300,0)]]` と入力 1e10 で出力が無限（Mock で MR-44 になる側） | 次数の冪のずれ（`|x|^(k+1)`），記憶の向き |
| U-L2 | `lab_memory_polynomial_declares_its_memory` | U-3 | M = 4 の係数（`c[0][3] ≠ 0`）に単位 impulse：出力は 3 で 0 でなく 4 以後 0，`memory() == 3`．`check` が `Ok` | `memory()` の宣言の誤り（repeat の定常が壊れる：`M/lib.rs:2764-2766`） |
| U-L3 | `lab_memory_polynomial_refuses_bad_parameters` | U-3 | 鍵なし，空，行の長さ違い，K = 17，M = 1025，`[re]`，未知の鍵が `make` の `Err` で文が完全一致 | param の誤りが既定の値に落ちる，上限の抜け |
| U-L4 | `lab_phase_noise_keeps_its_phase_across_begins` | U-3 | `begin(Start)`，100 sample，`begin(Start)`，100 sample ＝ `begin` 一回で 200 sample（`to_bits`）．`begin(Overrun)`，`begin(Gap)` も同じ | begin で φ か乱数を戻す |
| U-L5 | `lab_phase_noise_steps_by_its_linewidth` | U-3 | seed 固定，rate 1 MS/s，`linewidth_hz = 1e4`，単位の入力 20 000 sample：位相の差の分散が `2π·1e4/1e6` の ±10 %（seed を出す）．`linewidth_hz = 0` は恒等（値で）．`check` が `Ok`．`linewidth_hz` −1，1e9 超，文字列が `Err` | σ の式（2π，rate の向き），0 の扱い |
| U-K1 | `mr_44_a_user_stage_fails_the_run_through_the_kernel`（`A/tests/sim_stages.rs`） | U-3 | E10 の二つ（NaN：reason 完全一致，cleanup 0，段の呼び出し 1．panic：reason 完全一致）．送信と受信 | S1a の gap（`with_stages` の段が Kernel を通らない）．印の後に段がまた呼ばれる |
| U-K2 | `mr_44_a_stage_make_that_panics_at_prepare_fails_the_prepare` | U-3 | E11 の reason，stage `prepare` | prepare の panic が process を落とす（Ceiling の pin） |
| U-K3 | `ch_13_a_stage_run_is_reproduced_by_its_seed`（`A/tests/sim_stages.rs`） | U-3 | E9．Manifest の `profile.environment["sim.radios"]` が書いた object と等しい（`model`，`hash` を含む） | rng の名が seed に依らない，環境が記録されない |
| U-P1 | `test_a_stage_model_runs_on_the_example_server`（`P/tests/test_example_server.py`） | U-3 | E1．先に段のない Session の振幅 `a0` を測り，段つきの `a1/a0` が 0.9 ± 1e-3 | example server に表が届かない（bin → `run_process` → `Config` → `assemble`） |
| U-P2 | `test_run_ended_guidance_for_a_stage_on_the_shipped_server` | U-3 | E2，E3：stage `validate`，reason に `not in this server` と `--list-stages` があることを先に assert，例外の文に `EZSDR_SERVER`．E4：reason に `hash is required` を assert，一行なし．E5（example server）：stage `prepare`，reason に `MR-44` を assert，一行なし | 一行の条件が広すぎる・狭すぎる |
| U-P3 | `test_a_top_level_run_of_an_unknown_stage_returns_a_failed_manifest` | U-3 | E6：`failed`，stage `validate`，reason に `--list-stages`（前提），例外なし | `run()` に一行の道を足してしまう（EA-10d の範囲） |
| U-P4 | `test_stage_hint`（`P/tests/test_cancel.py` の NX-3 の隣，patched） | U-3 | reason に `--list-stages` を含む `RunEnded` に一行，含まないものに一行なし，NX-3 と両方なら両方 | 条件の取り違え（server なしで速く） |
| 既存 | `v58_10`（`A/tests/v58.rs:100-123`） | U-3 | STAGE_HINT が禁止語を含まない | EA-18 |
| 既存 | `ch_13_reader_refuses`（`:405` の文が変わる），`s1a_*`（test の段に `hash`），`po_11`（`lab.rs` を走査） | U-1，U-3 | 今どおり | — |

数：新しい test 約 20（Rust 16，Python 4）．Kernel を通す test（U-K1〜3）は既存の `failed_run`（`A/tests/sim_stages.rs:11-28`）を `stages` を取る形に広げて使う．

## 7. mutation の行の候補（`U-n`．anchor はちょうど一度，`remote_mutate.py` で回す）

| 行 | 段 | 変える所 | 殺す test |
|---|---|---|---|
| U-1 | U-1 | 複素積の虚部の `+` → `-` | U-I1 |
| U-2 | U-1 | `unit` の `n == 0.0` → `false` | U-I1 |
| U-3 | U-1 | `unit` の `re.hypot(im)` → `(re * re + im * im).sqrt()` | U-I1 |
| U-4 | U-1 | `Sum` の初めの `Iq::ZERO` → `Iq { re: 1.0, im: 0.0 }` | U-I1 |
| U-5 | U-1 | hash の比べ `!=` → `==` | U-H1 |
| U-6 | U-1 | `hash` がないときの `return Err(…)` を消す（`None` を通す） | U-H1 |
| U-7 | U-1 | `table` の重なりの判定 → `false` | U-T1，U-S2 |
| U-8 | U-1 | `RadiosCheck::new` が `table` でなく `builtin()` を持つ | U-T2 |
| U-9 | U-1 | `check` の chunk の比べを飛ばす | U-C2 |
| U-10 | U-1 | `check` の交互の instance の比べを飛ばす | U-C2 |
| U-11 | U-1 | `check` の有限の照合を飛ばす | U-C2 |
| U-12 | U-2 | `assemble` の `with_stages(stages.clone())` → `with_stages(Vec::new())` | U-S1，U-P1 |
| U-13 | U-2 | `registries` が `builtin()` で登録 | U-S1 |
| U-14 | U-2 | `Server::assemble` が `Vec::new()` を渡す | U-S1 |
| U-15 | U-2 | `--list-stages` の loop の本体を消す | U-S3 |
| U-16 | U-3 | `memory()` → `0` | U-L2 |
| U-17 | U-3 | `powi(k)` → `powi(k + 1)` | U-L1 |
| U-18 | U-3 | `phase_noise` の `begin` で φ を 0 に | U-L4 |
| U-19 | U-3 | σ の `2.0 * PI` → `PI` | U-L5 |
| U-20 | U-3 | `example_server::stages()` → `Vec::new()` | U-S3（example），U-P1 |
| U-21 | U-3 | Python の条件 `"--list-stages" in` → `"--list-stages" not in` | U-P4 |

Python の行（U-21）は既存の形に乗る（`mutations.json` に `python/ezsdr/session.py` の行が 216 ある．VERIFIED grep）．

## 8. spec と KL の文（DA-1．規則 ID は変えない）

- **11 CH-13**（U-1）：`Other { model, hash: string, ...params }`，`hash` は表の `StageImpl.hash` と等しい，四つの文，`stage::table` と重なりの文，`RadiosCheck::new(table)`，`builtin() = new(builtin())`，`Iq` の演算（`unit` の定義と `unit(0) = 0`），`check`（入力，三つの比べ，有限，返す文の形）．*Test:* U-I1，U-H1，U-H2，U-T1，U-T2，U-C1，U-C2．Changes に一行．
- **08 SE-1**（U-1）：`register_with_stages(…, table)`；`register` はその組み込みだけの形．
- **16 EA-7**（U-2）：`Config.stages`，`assemble` の第七引数，同じ表を check と Mock に，重なりは `EA-7: two stage implementations are registered as <id>`．`:48` の段落：`run_process(program, args, implementations, stages, fail_stop)`，`--list-stages`，`ezsdr-server` は表なし，`ezsdr-example-server` は squelch，responder と `lab.*`．*Test:* U-S1〜3．
- **16 EA-10d**（U-3）：「… and a `RunEnded` whose termination names a stage model or hash this server lacks (its reason points to `--list-stages`) gets a note that the server must compile the stage in.」*Test:* U-P2，U-P4．Changes に一行．
- **KL-18**（U-3．文は Q6）．
- **examples README**：example server の行に lab の段．

## 9. sub-step と実装者

| sub-step | 中身 | 実装者（workflow-ops §1） | review |
|---|---|---|---|
| **U-1** | §1 (A) 全部，§2 #1〜5，U-I1〜U-C2，CH-13・SE-1 の文，U-1〜U-11 の行 | **DeepSeek**（純関数で，何を，どこに，どの test でが決まっている） | Opus＋Neon（新しい拒否と `check` の契約） |
| **U-2** | §1 (B) 全部，§2 #6〜7，U-S1・U-S2・U-S3（shipped），EA-7 の文，U-12〜U-15 の行．終わりに `rdev.py` で `--features uhd` の clippy | **DeepSeek**（配線．場所と呼び手は §1 (B) 5 で全部挙げた） | Neon（振る舞いは配線だけ）．U-S1 が落ちる形を orchestrator が読む |
| **U-3** | §1 (C) 全部，lab の二つの段，Python の一行，U-L1〜U-P4，U-S3（example），EA-10d・KL-18・README，U-16〜U-21 の行 | **Sonnet**（数値の例の細部，Python の e2e の時刻と head，Kernel 経由の panic の test，一行の条件の判断が残る） | Opus＋Neon |

順は 1 → 2 → 3（2 は 1 の `table` と `RadiosCheck::new` に，3 は 2 の `Config.stages` に依る）．各 sub-step は `work/u` の局所 commit で，U は一度に squash して着地する．
各 sub-step の終わりに：`cargo fmt --all`，`cargo test --workspace --no-run`，その段の test と既存の regression（`sim_radios`，`sim_vocabulary`，`mock_channel`，`sim_stages`，`example_server`，server の `protocol`），U-3 では Python（§4 の別の target dir の binary で），`python3 plan/maintenance/tools/rules.py --base <段の始まり>` が 0 件．
規模の見込み：production 約 420（sim 150，server 70，lab 170，Python 30），test 約 600，spec と KL 約 40．計 約 1 060 で §18 の約 660 を越える（越えた分は `check` の悪い段の test，Kernel 経由の gap の三つ，`hash` の帰結の既存 test の書き換え）．

## 10. owner に聞くこと（一つずつ．推す答えと案）

- **Q1 利用者の段の `hash` を必須にするか**．**推す (a) 必須**：環境だけで「どの版の code で動いたか」が Manifest に残り（SB-27），違う server で黙って違う段が走らない．今の利用者の環境は壊れない（U の前はどの server も表を渡さないので，組み込みでない model はどこでも validate で拒まれる．`SV/catalogue.rs:82`，`S/lib.rs:97`．VERIFIED）．(b) 任意（書けば照らす．書かなければ Manifest に版が残らない）．(c) なし（設計 §4.4 の「違う hash」の拒否を捨てる）．
- **Q2 拒否の文の形**．**推す (a)**：§1 (A) 2 の四つ（path を先に，`--list-stages` を指す，hash の違いは両方の値を言う）．(b) NX-3 の形に寄せる：`CH-13: <path> names <m> with hash <w>, and this server's is <h>`．(c) 括弧の `--list-stages` を外す（Python の一行の目印を別に作る要がある）．
- **Q3 `--list-stages` の出力**．**推す (a)** 一行に `<id>\t<hash>\t<kind>`，組み込みを含め hash は `-`（書けない鍵だと分かる）．(b) JSON の配列 `[{"id", "hash", "kind"}]`（機械で読むなら）．(c) server に入れた段だけ（shipped は何も出さない）．
- **Q4 例の param と上限**．**推す (a)**：`lab.memory_polynomial` は `coefficients`（K × M の `[re, im]`，全次数，既定なし，K ≤ 16，M ≤ 1024），`lab.phase_noise` は `linewidth_hz`（Wiener，既定なし，0〜1e9）．hash は `"<id> 1"`．(b) memory polynomial を奇数次だけ（`c[k]` が次数 `2k+1`．PA の文献の慣例だが，偶数次を書けない）．(c) phase noise を dBc/Hz の一点で与える（実機の datasheet に近いが，一点では Wiener と同じで変換を一つ足すだけ）．
- **Q5 Python の一行**．**推す**：`"a stage model the profile names is not compiled into this server, or has another hash; use a server that compiles it in (a program built on ezsdr_server::run_process, as ezsdr-example-server) by naming it in EZSDR_SERVER or server=; its --list-stages lists what it has"`．案：NX3_HINT と一つの文にまとめる（「component or stage」）．
- **Q6 KL-18 の一行**．**推す**：「(c) a user stage (`sim.radios` with a model a server compiles in) is reproduced only by the same server binary: its `hash` is the author's label, not a hash of its code, and the simulation's checks against hash maps and wall clocks do not reach the author's crate (`ezsdr_sim::stage::check` is the author's own test); inserting a stage renames the random streams of the stages after it.」When と Workaround に一つずつ（同じ binary と seed で比べる）．

## 11. 自信の低い所

- Python の一行の目印を reason の文字列 `--list-stages` に置いた（NX-3 も rule ID の文字列で引く：`P/ezsdr/session.py:1717`）．作者の `make` の文がたまたま `--list-stages` を含めば誤って出る（無害）．
- E1 の 0.9 倍は x3xx の default profile の gain と head の扱いを読みで決めた（INFERRED）．U-P1 は比で見るので gain は消えるが，UBX の LO 位相が segment ごとに違えば振幅でなく位相だけが変わる（振幅の比は影響を受けない）．
- `check` の性質（交互の instance）は，`static` の状態を捕まえるが，`thread_local` で instance ごとに別の状態を持つ悪い段は捕まえない（同じ thread で交互に呼ぶので共有になる → 捕まる，と読んだ．INFERRED）．
- U-S1 の in-process の `Server` で ideal の loopback を組む rig が `ezsdr-server/tests` にあるかは見ていない（なければ `A/tests/example_server.rs` の `docs` と同じ形で acceptance 側に置く）．

## owner の決定（2026-12-20）
- Q1 利用者の段の `hash`：**必須**（orchestrator が決めた．NX-3 と同じく hash の一致を必須にし，設計 §4.4 の「違う hash」の拒否が前提．今の利用者の環境は壊れない．owner が覆せる）．
- Q4 例の param と上限：**(a)**（owner）．`lab.memory_polynomial` は `coefficients`（K × M の `[re, im]`，全次数，既定なし，K ≤ 16，M ≤ 1024），`lab.phase_noise` は `linewidth_hz`（Wiener，既定なし，0〜1e9）．hash は `"<id> 1"`．
- Q2 拒否の文，Q3 `--list-stages` の出力，Q5 Python の一行，Q6 KL-18：推す案で実装し，着地で owner に見せる．
