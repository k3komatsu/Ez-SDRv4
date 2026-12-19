# S1a test plan（v3）：`sim.radios`，段の口と `gain_table`，Q8 の遅延

brief は `brief.md`（v3．§1 の (A)〜(D)，§3 の列の名 D1〜D10，W1，G1〜G3，B1〜B5，P1，S59 をここでも使う）．処分は `dispositions.md`（v3 の変更は「再確認」の節）．
方針：純関数は独立の参照と手計算と乱数の表で（R1），保持が適用値を読むことは pin（R3）と瞬間を組んだ場面（D5b）と独立の loopback の式（R2）で，受信の begin は入力から書いた固定の列と header からの参照（R4）で，§59 は同じ Action 列の差分（R5）で，後始末は呼ばれた回数と Kernel の終わりで．rig の test は配線と境（prepare，arm，予約，後始末）だけ．
test は二種類に絞る：§18 末尾から回されたもの（§3）と，故障の場面を一つずつ捕まえるもの．削ったものは §7．
「先に落ちる所」は `aa923cc9` の code で（新しい module は compile）．乱数は seed を固定し，落ちたら seed を出す（`EZSDR_S1A_SEED`）．時刻は virtual time だけ．
数は brief §3．x3xx は LO 位相が乱数（UBX）なので値でなく「最初に 0 でない sample の位置」で見る．

## 1. 参照と test の段

- **R1 `RefLookup`**（`crates/ezsdr-sim/tests/sim_radios.rs` の中）：`ezsdr_sim::radios` の lookup を使わずに書く．周波数を整数 Hz に丸め，軸ごとに格子を並べ，`nearest` は全点との距離を比べて最小（等距離は小さい値），`linear` は区間を線形に探す．分類と弧は brief §1 (A) 4 の規則から書くので式は実装と同じ形になる．独立なのは探索と分類の組み立てだけで，式の誤りは **手計算の表**（`ch_13_lookup_by_hand`）が捕まえる．
- **R2 `RefLoop`**（`MT/mock_channel/radios.rs`）：ideal の自己 loopback（coupling 0 dB，`delay_ns` 0，noise なし）で，受信 sample `k` の値を Mock を使わずに計算する：`a = o_r + k·T − n_rx·T`，`j = ⌊(a − o_t)/T⌋ − n_tx`（有理数，i128），`j` を含む有限の burst があれば `Q(f32(10^(g/20)·x_j))` の code（`x_j = D(Q(waveform_j))`，`g` はその burst の送信 gain．ideal の位相 0 で回転は恒等），なければ 0．`o_r`，`o_t` は登録された clock の record から読む（`tx_root` と同じ：`MT/mock_channel.rs:964`）．
- **R3 pin**（既存 #144 の仕組み：`MT/mock_channel/segments.rs:1-5`）：受信しない radio `z` を全送信 channel に結んで floor を `Unknown` のままにし，何も捨てない Run を同じ build の参照にする．
- **R4 begin の参照**（`MT/mock_channel/radios.rs`，乱数の列だけ）：受け取った block の header を arrival の順に読み，SampleClock の domain が変わった最初の block は `Start`，そうでなく `RESTARTED` を持てば `Overrun`，`SEQ_DISCONTINUITY` を持てば `Gap`，ほか（`GAP_BEFORE` だけ）は begin なし．`at` は block の最初の sample の瞬間．header と begin を一緒に誤る fault 処理は捕まえないので，固定の場面（B4）は入力から期待を書く．
- **R5 §59 の差分**：同じ場面を (i) `sim.radios` なし，(ii) 送受の `gain_table`（db −3，deg 40，`linear`）と `tx_delay_samples`／`rx_delay_samples`（宣言と違う値）で流し，section（`rejected`，`bursts`，`segments`，`switches`，`faults`），event（kind，時刻，payload），block の header（時刻，長さ，flags，`lost`），`stats`（`rx_clipped`，`impairment_*` を除く）が等しい．

test の段（`MT/mock_channel/radios.rs` の中，`with_stages` で入れる．param は reader が `Other` として通す）：
- `Recorder`：`make` ごとに番号（global の `AtomicUsize`），begin の `(番号, why, at, frequency_hz, gain_db, rate, place)`，`process` の長さ，`make` の直後の `rng` の最初の一つを `Arc<Mutex<Vec<_>>>` に書く．`memory()` 0．出力は入力のまま．
- `Memory1`：`y[n] = x[n] + 0.5·x[n−1]`，`memory()` 1．**begin で状態を 0 にしない**（送信で前の寄与がないのは新しい instance だから，受信では状態が続く）．
- `Memory5`：5 sample 前を足す，`memory()` 5．
- `Add`：param の定数を足す（`gain_table` と順を入れ替えると値が変わる）．
- `Bad`：param `at`（何番目の sample），`what`（`"nan"`，`"inf"`，`"panic"`），`call`（何回目の `process` で）．数えた `process` の回数を共有の counter に書く．
- `Refuse`：`make` が `Err("a3 must be a number")`．

## 2. test

### 2.1 S1a-1（`ezsdr-sim`．新 `crates/ezsdr-sim/tests/sim_radios.rs`，既存 `sim_vocabulary.rs`）

| test | assertion | 観測 | 捕まえる故障 | 先に落ちる所 |
|---|---|---|---|---|
| `ch_13_reader_accepts_the_documented_shape` | 節がない → `Ok(None)`．`{}` → 空．二つの radio（送信に `loop_delay_samples` と `gain_table` 二つ，受信に `rx_delay_samples` と `gain_table`，`chain`，`source`）→ 型の値が文書どおり．表にある組み込みでない model（`test.add`，param `{"c": [1, 2]}`）は object のまま通る．境の値（遅延 0 と 65 535，db と gain_db の ±400，ちょうど 1 MiB の compact JSON：`chain` の文字列で詰める）は通る | `read` の返り値 | 境を狭く書く，`chain`・`source` を拒む，組み込みでない段の param を `gain_table` の型で読む | compile |
| `ch_13_reader_refuses` | 表で一件ずつ，文を**全文**で：配列の節，配列の radio・`tx`・channel・`stages[0]`・`points[0]`（`[1e9, 0, -6, 30]`），radio `"A b"`，radio の `frontend`・`reference_ppm`・`time_offset_ns`，`tx.0.frequency_shift_hz`，`rx.0.carrier`，`rx.0.loop_delay_samples`，channel の鍵 `"x"`・`"01"`・`"-1"`・`"65536"`，rate の鍵 `"1e6"`・`"01000000"`・`"0"`・`"-5"`，遅延 −1・65 536・1.5・`"3"`，同じ channel の `loop` と `tx`，`model` が数，`lookup` なし，`lookup: "cubic"`，`points: []`，同じ点二つ，`frequency_hz` が 0.0 と −0.0 の二点，1e9 と 1e9＋0.4 の二点（丸めて同じ），2×2 の三点，db ±400.0001，gain_db 401，`model: "lab.cubic"`，`gain_table` に `hash`，1 MiB＋1 byte．どれも `CH-13: sim.radios.<path>: …` で path が正しい | `read` の `Err` | 範囲の向き，path の誤り，照らし漏れ，配列を struct として読む，`to_bits` の重複の照合（各行が mutation の filter） | compile |
| `ch_13_check` | fragment `a`，`b`．`a` だけを名指す文書 → violation なし，stage は validate だけ，section `sim.radios`．`x`，`y` を名指す → 二つ（`CH-13: x names no fragment of this Run`，`y` の順），`key: None`．reader の誤り → violation 一つで reason は reader の文そのまま | `check` | 名の照合の漏れ，前置きの二重 | compile |
| `se_01_register_adds_the_descriptor_and_the_three_checks`（既存．名は変えない） | checks が `[sim.seed, sim.faults, sim.channel, sim.radios]` の順，四つ | registry | 登録の漏れと順 | 三つで落ちる |
| `se_12_schema_freeze`（既存） | `radios.v1.json` が生成と byte で等しい | file | schema の漂流 | file がない |
| `ch_13_lookup_by_hand` | 手で計算した表（値は test に数で書く）：(1) 周波数 1 000 000 000.4 Hz の問いが点 1e9 に Exact，1 000 000 000.6 Hz は 1e9 と 1e9＋10 の間で `t = 0.1`．(2) 2×2 の両軸の中間で双線形（周波数の軸を先に）．(3) 片軸だけ外 → Outside で端の値．(4) deg 170 と −170 の中点 → ±180（短い弧，長い弧なら 0）．(5) deg 0 と 180 の中点 → −90（ちょうど 180 は −180 の向き）．(6) deg −540 と 0 → −540 を −180 に畳んで中点 −90．(7) 一軸一点：その値で Exact，ほかで Outside．(8) `nearest` の等距離は小さい側．(9) 周波数 −1e308 と 1e308 の二点（db −10 と 10，gain は一値 0）に問い（0 Hz，0 dB）→ `t = 0.5`，Interpolated，db 0（`x1 − x0` が無限でも有限）．それぞれ分類と `(db, deg)` を 1e−12 で | 値 | 丸めなし，弧の向き，畳まずに差を取る，軸の順，外挿，等距離の向き，`x1 − x0` の溢れで NaN | compile |
| `ch_13_lookup_against_a_reference` | seed 0..1 000：格子（周波数 1〜4 値，gain 1〜3 値．値は小さな整数集合から引いて等距離を作る．周波数に端数を足す），db と deg（−720〜720，1/4 の表で隣の差 > 180°），問い（格子の値，中点，中の乱数，両側の外）．分類は R1 と等しく，db は 1e−12，deg は 360 の剰余で 1e−9 以内，値はすべて有限．**coverage**（下回れば落とす）：等距離 ≥ 50，両軸の外 ≥ 50，片軸の外 ≥ 50，Exact ≥ 50，短い弧が 180 を越えて回る ≥ 50，値一つの軸 ≥ 25 | R1 と並べる | 探索と分類の組み立ての誤り，NaN | compile |
| `ch_13_a_gain_table_scales_by_its_factor` | 組み込みを `make` して `begin` と `process`：値は brief §1 (A) 5 の式と bit で等しい．db 0，deg 0 は `[-0.0, x]` を含む入力で値が `==`，`quantize` の code が等しい（f64 の bit は主張しない） | 出力 | 掛け算の順，度と弧度 | compile |
| `ch_13_rate_key_and_delay_resolution` | `rate_key`：`1e6/1`→1 000 000，`200e6/3`→66 666 667，`5/2`→3，`3/2`→2，ratio 1e9/999 999 997 の rate → 999 999 997．`delay`：表なし→(宣言, Declared, false)，鍵あり→(値, Measured, false)，鍵なし→(宣言, Declared, true) | 値 | 切り捨て，丸めの向き，戻り先が 0，数えない | compile |

### 2.2 S1a-2（Mock の遅延．新 `MT/mock_channel/radios.rs`，`segments.rs`，`crates/ezsdr-acceptance/tests/x3xx.rs`）

| test | assertion | 観測 | 捕まえる故障 | 先に落ちる所 |
|---|---|---|---|---|
| `s1a_d1_a_measured_loop_delay_moves_the_loopback` | x3xx 1 MS/s，`{"1000000": 44}` と上書きなしを同じ burst で：最初に 0 でない受信 sample が上書きなしより一つ前．`delays` が `[{rx,0,1000000,0,0,declared},{tx,0,1000000,45,44,measured}]`（全文）．capability `radio.tx.c0.path_delay_samples` は `One(45)`．`impairment_outside` 0 | 受信，section，`instance().tree` | 適用値が `radiated` に届かない，capability を作り直す | 位置が 45 のまま，`delays` がない |
| `s1a_d2_an_unmeasured_rate_falls_back_and_is_counted_once` | 送受 2 MS/s，表は 1 MS/s だけ：位置は 45，行は `{tx,0,2000000,45,45,declared}`，burst 三つの後も `impairment_outside` は 1 | 同じ | 戻り先が 0，burst ごとに数える | counter がない |
| `s1a_d3_the_key_is_the_transmit_rate` | 送信 2 MS/s，受信 1 MS/s，`{"2000000": 36, "1000000": 44}`：送信の行は `rate_hz` 2 000 000，`applied` 36 | section | 受信の rate で引く | 行がない |
| `s1a_d4_a_spec_constraint_reads_the_declared_delay` | x3xx，上書き 44：`Options.constraints` に `radio.tx.c0.path_delay_samples == 44` → `prepare` が `Err` で `MR-7: rejected requests`，`== 45` → `Ok` で行の `applied` 44．上書きありとなしの `instance().tree`（capability 全部）が等しい | `prepare`，tree | 宣言を環境から作り直す（Mock が X310 より緩い），parity が見る Description が変わる | `== 45` の後の行で落ちる |
| `s1a_d4_the_uhd_provider_answers_the_path_delay_alike`（`x3xx.rs`） | UHD（Fake）と Mock の `coerce`：`== 44` は両方 rejected，`== 45` は両方 45 | `coerce` | 片方だけ緩い | 通る（pin） |
| `s1a_d5_i144_scenes_with_an_applied_delay`（`segments.rs`） | R3：driver s1，s3，s4a，t1 を ideal の `tx_delay_samples` 37 と `rx_delay_samples` 5 で，s13 を各 radio の実の rate を鍵（`"999999997"`，`"999999999"`）に 37 と 5 で，pin ありとなしで流す．受信の bit が等しく，保持の数は元の test と同じ上限．s1 で最初に 0 でない受信 sample が遅延なしより 42 後．s13 は両 radio の行が `measured` で `applied` 37／5 | 受信，`kept`，`changes`，section | `retire`／`fold`／floor が宣言値を読む（#144），遅延が効かないまま通る，s13 で鍵が合わず黙って宣言値 | 42 のずれと s13 の行で落ちる |
| `s1a_d5b_each_reader_keeps_what_the_applied_delay_still_needs` | ideal，37 と 5．三つの瞬間を組む：(1) 有限の burst の末尾 `e`：受信の floor が `e` を越え `e + 42` に届かない round で `kept` が 1（宣言値なら 0），その後に末尾の marker が聞こえ，次に 0．(2) burst の間の gain の変わり目 `g`：floor が `g` を越え `g + 42` に届かない round で送信の timeline の変化の数が 2（宣言値なら 1）．(3) 受信の floor：`rx_delay` 5 で floor が 5 sample 下がり，相手の送信の segment が floor を越えて 5 sample の間 残る | `kept`，`changes`，受信 | 五つの読む所のどれか一つだけが宣言値を読む | 37 と 5 が効かないので (1)〜(3) の数で落ちる |
| `s1a_d6_the_loopback_against_the_reference` | R2：seed 0..100．`n_tx` 0..300，`n_rx` 0..60，有限の burst 1〜6（長さ 1〜300）を **一つずつ** 予約し，前の burst の終わりを過ぎてから送信 gain ∈ {0, −6, +3} dB を変えて次を予約する．受信の code が R2 と全 sample で等しい．`update_parameter` の拒否が 0．**coverage**：`n_tx` が burst の間隔より長い ≥ 10，`n_rx > 0` ≥ 60，gain の変わり目が遅延の窓に入る ≥ 10 | 受信の code，`rejected` | 遅延の向き，`n_rx` の floor，`fold` の早すぎ | 遅延が効かない |
| `s1a_w1_the_delays_reach_their_own_radio_and_channel`（S1a-2 は遅延だけ．段は S1a-3 の `s1a_w1b`） | ideal 2×2 の `a`（c1 だけが受信 stream の位置 0，送信も c1），`b`（c0）に別の遅延（段なし）．最初に 0 でない受信 sample の位置がそれぞれの遅延，`delays` の行は `a` が rx 1 と tx 1，`b` が rx 0 と tx 0 の二つずつ（stream のない channel の行なし）．`sim.radios` なしの channel mode でも同じ行が `declared`．channel mode でない Mock は `[]`．送信の二 stream を違う rate にした `a'` で行の `rate_hz` が stream ごと，二 channel が両方戻れば `impairment_outside` 2 | 受信，section | block の位置と論理番号の取り違え，fragment の取り違え，行の有無が環境で変わる，行ごとに数えない | section がない |
| `s1a_d8_d9_prepare_refusals` | `sim.channel` なしで自分を名指す → `MR-44: sim.radios.radio needs sim.channel, which this Run does not have`．名指さない → 通る．`tx.2`（2 channel）→ `MR-44: sim.radios.radio.tx.2: the layout has 2 transmit channels`，`tx.1` は通る．`rx` も同じ．reader の誤り → `MR-7: CH-13: …`．拒んだ後，同じ medium の `Medium::has_joined("radio")` が false | `prepare` の `Err`，medium | 境の off-by-one，黙って効かない，拒否の前に medium に入る | 通ってしまう |
| `s1a_d10_a_name_that_did_not_join_is_refused_at_arm` | `sim.radios` に `ghost` → `arm` が `MR-44: sim.radios names ghost, which did not join its medium`．`z` が join していれば通る | `arm` | 綴りの誤りが黙って効かない | 通ってしまう |
| `mr_03_profile_values_reach_the_capabilities_and_the_envelope_section`（既存，`MT/mock_radio.rs:756`） | section の名に `delays`（十） | 名 | — | 九つで落ちる |

### 2.3 S1a-3（段．`MT/mock_channel/radios.rs`，acceptance，`crates/ezsdr-acceptance/tests/v58.rs`）

| test | assertion | 観測 | 捕まえる故障 | 先に落ちる所 |
|---|---|---|---|---|
| `s1a_g1_g2_gain_tables_scale_the_loopback` | ideal：送信だけ，受信だけ，両方の `gain_table`（db −6，deg 30 と db 2，deg −170）．受信の code が「送信は f32 に丸めた積，受信はその積」の式（brief §1 (A) 5）で全 sample 等しい．`[Add(0.25), gain_table]` と `[gain_table, Add(0.25)]` が送受それぞれ式どおりで互いに違う | 受信 | 段の順，f32 の丸めの位置，gain の前後 | 掛からない |
| `s1a_w1b_the_stages_reach_their_own_radio_and_channel` | `s1a_w1` の場面に別の `gain_table`（`a` の c1 と `b` の c0）と `Recorder` を足す：受信の値がそれぞれの係数と遅延，`Recorder` の `Place` が `a` は (`a`, rx/tx, 1)，`b` は (`b`, rx/tx, 0) | 受信，記録 | block の位置と論理番号の取り違え，fragment の取り違え（段の側） | 段がない |
| `s1a_g3_lookups_are_counted_once_per_burst_and_per_start` | `linear` の g∈{0, 20}，係数は g ごとに違う：gain 10，0，30 の burst → 受信の係数がそれぞれ中間・0 の点・20 の点で，interpolated 1，outside 1（同じ Run で値と数を一緒に）．二 channel の burst は二つ数える．拒否された burst は数えない．受信は start ごとに一回（block が三つでも一回，再開で一回，overflow の後は数えない）．`nearest` で同じ分類 | 受信，`stats` | block ごとに数える，Overrun で数える，係数と分類が別の lookup | counter がない |
| `s1a_b1_each_burst_begins_fresh` | `Memory1`（begin で 0 にしない）と `Recorder`：続く有限の burst 三つ．各 burst の最初の sample は `x[0]` だけ．`Recorder` の番号が三つとも違う | 受信，記録 | instance を burst の間で使い回す | 段がない |
| `s1a_b2_a_repeat_saves_the_steady_period` | repeat L＝4 に `Memory5`：受信の一周期が，長さ 40 の周期の配列に段を掛けた最後の一周期と bit で等しい．`Recorder` だけなら `process` を一回（M＝0）．L＝4，M＝5 で三周期（P＝⌈5/4⌉＋1） | 受信，記録 | warm-up なし，周期の数 | 段がない |
| `s1a_b3_refused_switched_and_cancelled_bursts` | `Recorder`：予約を受けた round の直後（burst の開始の前）に begin が記録されている．`at` は burst の最初の sample の瞬間（origin ではない），`gain_db` は予約の値（空の stream で 0 → 20 に変えた次の burst は 20）．**乱数**：label 1 000 と 3 000 で始まる二つの burst の最初の乱数がそれぞれ `SimRng::new(seed, "sim.stage/radio/tx/0/0/1000")`，`…/0/0/3000` の最初と等しく，互いに違う．同じ二つの間に重なりで拒否される burst を一つ挟んでも，label 3 000 の burst の最初の乱数は変わらない．重なりで拒否された burst と受けられない switch（playing の repeat がない）は段が一度呼ばれ（`Recorder` の番号が一つ増える），数えず，segment にも `switches` にも何も入らない．switch（MR-42）は新しい番号で begin（`at` は境の sample の瞬間）．Stop で取り消された予約は数えたまま | 記録，`stats`，受信 | 開く時に掛ける，`at` の誤り，拒否を数える，乱数の名（origin なし，clock の origin，順番の数） | 段がない |
| `s1a_b4_receive_begins_follow_the_blocks` | **固定の場面（x3xx）．期待は入力から書く**：start → `Start`，Stop と再開 → `Start`（retune の後の `start_rx` で `Begin.{frequency_hz, gain_db, rate}` が新しい値），overflow → `Overrun`（その block から head．head の sample も段に流れ受信は 0），sequence error → `Gap`，同じ gap に overflow と sequence error → `Overrun` 一つ，最初の block の前の overflow → `Start` だけ，Full link の discard（`s4a_a_discard_does_not_restart_the_head` の rig）→ begin なし，discard の後の最初の publish の sample は `Memory1` の状態が続いた値．`process` の長さの和＝publish と discard の sample の和．`Recorder` の番号は Run の間一つ．**乱数**：seed 0..100 で Stop，`start_rx`（`at` つき），`sim.faults` の overflow と sequence error を引き，R4 と等しい．coverage：Overrun ≥ 25，Gap ≥ 25，再開 ≥ 50，最初の block の前の fault ≥ 5 | 記録と header | Why の強さ，`flags` から begin を作る，head を飛ばす，fault 処理が header と begin を一緒に誤る，instance の作り直し | 段がない |
| `s1a_b5_a_non_finite_output_fails_the_step` | 表で一件ずつ，`step` が `Err` で文を全文：送信 `Bad(nan)`，送信の中間の段（`[Bad(nan), Add(0)]` で名は stages[0]），送信の二段 `gain_table` +400 dB（f64 で 1e40，f32 で無限．名は stages[1]），repeat の warm-up の周期だけの NaN（M＞0），受信 `Bad(nan)`，受信の head の中の NaN．送信では `Err` の後に `bursts` も `segments` も record の予約もない（同じ時刻の次の burst が重なりで拒まれない）．送信の switch（MR-42）に `Bad(nan)` → `step` が `Err`，`switches` は空，playing の repeat の segment は変わらない（`receive_switch` の前で落ちる）．**送信の失敗の後**：受信に `Recorder` を置き，時刻を一 block 進めて `stop(Abort)` → `Ok`，`Recorder` の `process` の回数が失敗の時から増えない．**同期前の burst**（start より前を狙う．`mr_16_an_untimed_switch_before_synchronization_is_refused_as_its_timed_twin` の形）に `Bad(nan)` → `step` は `Ok`，`rejected` に `MR-16: burst begins before synchronization`，`Bad` の `process` は 0 回 | `step`，section，回数 | 有限の確かめがない（quantizer が NaN を 0 にする），後ろの段が上書き，f32 の後を見ない，head で 0 にしてから照らす，半分の予約，送信の失敗で印を立てない，拒否の前半より先に段を掛ける | 段がない |
| `s1a_b5b_a_failed_receive_never_calls_the_stage_again` | 受信の `Bad`，七つ：(1) `step` で `nan`（`call: 2`）→ `stop(Abort)` が `Ok`，segment の行の `ended_at` は失敗した block の最初の sample．(1') 同じで `call: 1`（最初の block）→ `stop(Abort)` が `Ok`，segment の行はなく，clock は origin で終わる（`rx_settle` の `None` の枝：`M/lib.rs:1667-1681`）．(2) (1) と同じで `stop(Orderly)` → `Ok`，`ended_at` は Stop の cut．(3) **受信 stream 二つ**（x3xx の rx0 と rx1 を別の stream に）で，orderly の Stop の最後の publish で stream 0 が初めて `nan` → `stop` が MR-44 の `Err`，stream 1 の段は Stop の中で呼ばれない，両方の segment が閉じ `ended_at` は Stop の cut，`release(Floor::Never)` は済んでいる．(4) `step` で `panic`（`catch_unwind` で受ける）→ `stop(Abort)` が `Ok`．(5) 失敗した block の直後の瞬間に次の `start_rx` と overflow を置き，`step` で `nan` → `stop(Abort)` が `Ok`，新しい segment の行がなく，overflow の行は `applied: false, lost: 0`，失敗の後に増えた `rx_stops_applied` は 1，失敗した segment の `ended_at` は次の segment の origin（line の cut．brief §1 (C)「失敗した segment の終わり」）．(6) `step` は失敗した block の前で止め，時刻を進めて `stop(Abort)` → `stop` の `advance(now)` で初めて `nan`：`stop` が MR-44 の `Err`，segment の行の `ended_at` は失敗した block の最初の sample，相手の送信の segment は捨てられ，送信の held burst は取り消されている．どれも `Bad` の `process` の回数が失敗の一回から増えない，失敗した block は publish されない，`release(Floor::Never)` で相手の送信の segment が捨てられる（i144 s0 の観測），その後の `cleanup` が panic しない | 回数，`stop` の返り値，section（`segments`，`faults`，`stats`），相手の `kept` | 後始末で利用者の code を二度呼ぶ，`stop` が `rx_finish` と release を飛ばす，二つ目の誤り，失敗の後に受信の候補（`RxBegin`，fault）を処理する，`stop` の `advance` の誤りで `stop_at` を飛ばす | 二度呼ぶ（今は `stop` の `advance` が同じ block を出し直す） |
| `s1a_b5c_a_non_finite_stage_fails_the_run`（acceptance．Kernel 経由で Mock と `sim.channel` を回す既存の rig に置く） | 組み込みだけで二つ：(i) 送信に `gain_table` +400 dB を二段 → Run が `Failed { run }`，reason が `KC-30: radio: MR-44: sim.radios.radio.tx.0.stages[1] (gain_table) gave a non-finite sample`．(ii) 受信に +400 dB（一点の表）を 17 段，loopback の信号あり → 受信の f64 が無限（1e20 の 17 乗は 1e340 で，loopback の信号（約 0.5）なら f64 を越える）で `Failed { run }`，reason は `KC-30: radio: MR-44: sim.radios.radio.rx.0.stages[` で始まり `] (gain_table) gave a non-finite sample` で終わる（何段目かは信号の大きさで決まる）．どちらも termination の `cleanup_failures` が空 | `RunHandle` の終わり，Manifest | Kernel の道で別の終わりになる，後始末（Kernel の abort の `stop`）が二つ目の誤りを出す | 段がない |
| `s1a_b6_a_long_burst_is_processed_in_chunks_alike` | 150 000 sample の burst（chunk 65 536 を二度越える）に `Memory1`：受信が一本の配列で計算した値と bit で等しい | 受信 | chunk の境で状態を落とす | 段がない |
| `s1a_a_stage_make_refusal_is_mr_44_at_prepare` | `Refuse` を送信と受信に：`prepare` が `MR-44: sim.radios.radio.tx.0.stages[0] (test.refuse): a3 must be a number`．medium に入っていない | `prepare` | 予約時まで `make` を呼ばない，拒否の前に medium に入る | 通ってしまう |
| `s1a_p1_an_empty_section_and_an_identity_table_change_nothing` | `{"radio": {}}`，また db 0，deg 0 の `gain_table` を送受に：#144 の s1 の受信の code，section（`delays` と `impairment_*` を除く），event が `sim.radios` なしと等しい．環境なしの既存の golden（`GOLDEN_T2`，`GOLDEN_T2B` ほか）は変えずに通る | 受信，section，event，golden | 段の道（二つの loop）が式や順を変える | 通る（pin） |
| `s1a_s59_admission_time_and_events_do_not_depend_on_the_model` | R5 を driver s1，s3，s4a で（乱数の Action 列は作らない） | section，event，header | 段や遅延が admission，予約の位置，event を変える | 通る（pin） |
| `v58_10`（既存） | 禁止語に `sim.radios` | — | Python に節の名が漏れる | 足すまで通る |

## 3. §18 から回された test（S1a の行．全部）

44 と 45 の制約 → `s1a_d4_*` の二つ．測っていない rate → D2．送受の rate が違う → D3．parity の比べ → D4（tree）．Manifest の行 → D1，W1．遅延 −1 と 65 536 → `ch_13_reader_refuses`．列の `i144_*` を適用値 ≠ 宣言値で → D5，D5b，D6．列の §59 → S59，P1．

失敗を先に示す所：D1，D2，D3，D4（Mock 側の行），D5（42 のずれ，s13 の行），D5b，D6，W1，D8〜D10，`ch_13_reader_refuses`，`s1a_b5b_*`（今の code の `stop` の `advance` が同じ block を出し直す．(5) は `stop` の `advance` が残った `RxBegin` と overflow を処理する，(6) は `other?` で `stop_at` を飛ばす）は今の code で落ちる（段の test は段の口がないので compile で）．D4 の UHD 側，P1，S59 は pin で，今も通る．mutant は checkout にも写しにも当てない（`remote_mutate.py` で §5 を回す）．

## 4. 変わる既存の test

`se_01_register_adds_the_descriptor_and_the_three_checks`（四つ），`se_12_schema_freeze`（file が一つ増える），`mr_03_profile_values_reach_the_capabilities_and_the_envelope_section`（十の section），`v58_10`（禁止語に `sim.radios`）．`segments.rs` の driver s1，s3，s4a，t1 と s13 の closure は環境を引数に取る（既存の呼び出しは空の環境）．消す test はない．各 sub-step で既存の `mock_channel`，`mock_radio`，`sim_vocabulary`，`sim_channel` を流す．

## 5. mutation の行（`S1A-n`．anchor はちょうど一度，`remote_mutate.py` で回す．34 行）

| id | file | 変異 | 殺す test |
|---|---|---|---|
| S1A-1 | `S/radios.rs` | 遅延の上限 65 535 → 65 536 | `ch_13_reader_refuses` |
| S1A-2 | 同 | 遅延の下限の照合を消す | 同 |
| S1A-3 | 同 | dB の範囲 400 → 401 | 同 |
| S1A-4 | 同 | `lookup` がなければ `nearest` | 同 |
| S1A-5 | 同 | 矩形の照合を消す | 同 |
| S1A-6 | 同 | 重複の照合を `to_bits` に | 同 |
| S1A-7 | 同 | `is_object` の照合を `points[j]` で消す | 同 |
| S1A-8 | 同 | `loop` と `tx` の排他を消す | 同 |
| S1A-9 | 同 | 1 MiB の `>` → `>=` | `ch_13_reader_accepts_the_documented_shape` |
| S1A-10 | 同 | 問いの周波数を丸めない | `ch_13_lookup_by_hand` |
| S1A-11 | 同 | `nearest` の等距離を大きい側に | `ch_13_lookup_by_hand`，`ch_13_lookup_against_a_reference` |
| S1A-12 | 同 | 短い弧を消す（`d = v1 − v0`） | 同 |
| S1A-13 | 同 | 片軸が外でも Interpolated | 同 |
| S1A-14 | 同 | `rate_key` を切り捨てに | `ch_13_rate_key_and_delay_resolution` |
| S1A-15 | 同 | 鍵がないときの outside を false | 同，`s1a_d2_…` |
| S1A-16 | 同 | check の名の照合を消す | `ch_13_check` |
| S1A-17 | `M/channel.rs:147` | `retire` の `model.path_delay_samples` → `0` | `s1a_d5b_…` |
| S1A-18 | `M/channel.rs:125` | `fold` の `model.path_delay_samples` → `0` | `s1a_d5b_…` |
| S1A-19 | `M/lib.rs:2737` | 受信の floor の遅延 → `0` | `s1a_d5b_…` |
| S1A-20 | `M/lib.rs` | 送信の適用値を捨てて宣言値（prepare） | `s1a_d1_…`，`s1a_d5_…` |
| S1A-21 | 同 | 送信の鍵に受信の rate | `s1a_d3_…` |
| S1A-22 | 同 | 行の `source` を常に `measured` | `s1a_d2_…` |
| S1A-23 | 同 | layout の channel の照合 `>=` → `>` | `s1a_d8_d9_prepare_refusals` |
| S1A-24 | 同 | arm の拒否を消す | `s1a_d10_…` |
| S1A-25 | 同 | Why の強さを逆に（後から来た方を残す） | `s1a_b4_…` |
| S1A-26 | 同 | repeat の周期数 P を 1 に | `s1a_b2_…` |
| S1A-27 | 同 | 段ごとの有限の確かめを最後の段の後だけに | `s1a_b5_…` |
| S1A-28 | 同 | 送信の f32 の後の確かめを消す | `s1a_b5_…`，`s1a_b5c_…` |
| S1A-29 | 同 | `emit_rx_until` の印の guard を消す | `s1a_b5b_…` |
| S1A-30 | 同 | `stop_at` の orderly で誤りを `?` で返す（続行しない） | `s1a_b5b_…`（3） |
| S1A-31 | 同 | `advance` の受信の候補の `&& !self.user_code_failed` を消す | `s1a_b5b_…`（5） |
| S1A-32 | 同 | `stop` の「印が立っていれば覚えて進む」腕を消す（`other?` に戻る） | `s1a_b5b_…`（6） |
| S1A-33 | 同 | 送信の段の guard（(a) が `None` のときだけ）を消す | `s1a_b5_…`（同期前の burst） |
| S1A-34 | 同 | 送信の段の前で印を立てない | `s1a_b5_…`（送信の失敗の後） |

v1 から外した行：受信の段を head の後だけに流す（`s1a_b4` の head の値と P1 が見る．S1A-27 と同じ場所），overflow で Overrun を立てない（S1A-25 と同じ分岐），`impairment_outside` を足さない（S1A-15 と同じ値の道），`sim.channel` なしの拒否を消す（D8 の文の test が直接見る），送信の段を飛ばす・受信の Overrun でも数える・chunk ごとに新しい instance・送信の `Begin.at` に origin（それぞれ G1，G3，B6，B3 が直接 assert し，行が増えるだけ）．
step 4 で足した道は行と test をここへ足す．

## 6. gate

各 sub-step は brief §8 のとおり．step 6 で `remote_mutate.py all`，閉じるとき `gate.py --mutation all --base <S1a の始まり>`．

## 7. 削ったもの・まとめたもの（規模）

| v1 | v2 | 理由 |
|---|---|---|
| `s1a_s59` の乱数の Action 列の生成器 | 消す（driver s1，s3，s4a だけ） | §59 は同じ列の差分で足りる．乱数の rig は D6 と B4 に一つずつ |
| D5 の driver s4b，s8a，s8b | 消す（s1，s3，s4a，s13，t1） | Stop の cut は s4a，repeat は s3，`fold` は t1．三つは同じ読む所を見る |
| `s1a_d4b_the_description_is_unchanged` | D4 へ | 同じ rig |
| `s1a_g4_a_retuned_gain_is_looked_up_at_the_next_burst` | B3 へ | `Recorder` の `gain_db` で見る |
| `s1a_delay_rows_cover_every_channel_a_stream_holds` | W1 へ | 行の channel は配線の test が見る |
| `ch_07_has_joined` | 消す | D8 と D10 が使い道で見る |
| `ch_13_rate_key_rounds_half_up`，`ch_13_delay_resolution` | 一つへ | どちらも数行の純関数 |
| D6 の seed 300，B4 の乱数の seed 200，R1 の seed 2 000 | 100，100，1 000（coverage も比で下げる） | 失敗の型は coverage の下限で保つ |
| mutation 33 行 | 30 行（§5 の末尾），v3 で 34 行 | 同じ分岐を二度見る行を外し，読む所ごとの行と後始末の行を足した．v3 は後始末の二つの道（`advance`，`stop`），送信の段の位置，送信の印 |

足したもの：`ch_13_lookup_by_hand`，`s1a_d5b_*`，`s1a_w1_*`，`s1a_b5b_*`，`s1a_b5c_*`（後始末と Kernel の道，配線，瞬間を組んだ保持）．v3 で `s1a_w1b_*`（S1a-2 の `s1a_w1` から段の部分を分けた），`s1a_b5b` の (1')，(5)，(6) と二 stream の (3)，`s1a_b5` の二行，`s1a_b5c` の受信，`s1a_b3` の乱数と拒否の行，lookup の (9)．見込み：test 約 920 行（v1 は約 1 000，v2 は約 850）．

**残る gap**：`s1a_b5c` の受信は組み込みの `gain_table` を 17 段重ねて f64 を溢れさせる形で，`with_stages` の段（`Bad`，panic）は Kernel を通さない（server の表を Kernel の rig に渡す口は U）．
