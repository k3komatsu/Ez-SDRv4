# 段 K — test plan（v2）：推定で置く SampleClock，偽の untimed Provider，coordinator を変えないことの証拠

brief は `brief.md`（v2．§3 の列の名 S1〜S17 をここでも使う）．設計は `plan/maintenance/37-untimed-devices.md` §5.2 の T1〜T15．行番号は `f90f7f81`．
v2：plan review（Astra，Neon）の処分を入れた（`dispositions.md`）．

方針：
- 中心は「coordinator を変えない」ことである．coordinator が `estimate` を読み始めたら落ちる test を置く．
  - T1〜T6 と T14 は，決定的な Simulation（`SimAuthority`．`now` は手で決める）で書く．
  - 推定で登録した clock と，同じ数で普通に登録した clock の**双子**を走らせ，結果が等しいことと絶対値の両方を見る．
- `estimate` を運ぶ道（record，wire，schema，参照 producer）では，書いた値がそのまま往復することをバイト単位で見る（T9〜T11）．
- 推定の clock の Provider の義務は偽の Provider で示す（T12(a)，T13，(u)(p)(r)）．義務は，K-3 の待つ publish，K-8 の印，上限での再開，Stop が勝つこと．
- 段 K の test の多くは「変わらない」ことの pin なので，今の code でも通る．落ちることの証拠は，§4 の mutation の行で示す．行は sub-step の終わりに orchestrator が `remote_mutate.py` で回す（§5）．`/tmp` の写しは使わない．
- 壁時計で決まる assert は書かない．待つのは生存の上限（10 s）だけ．

## 0. 偽と道具（K2．K1 の分は §1）

### 0.1 `KT/support/untimed.rs`（新．`support/mod.rs` に `pub mod untimed;` を一行）

- **`pub fn samples_by(now: i64, origin: i64, ratio: Rational, ppm: i64) -> Result<i64, Overflow>`**：⌊max(0, now − origin)·(10^6 + ppm)·den / (10^6·num)⌋ を i128 で計算する．i64 に入らなければ `Err` を返し，wrap しない．
  - k(t)＝`samples_by(now, origin, ratio, 0)` は，root の上で時の来た sample の数である．block [first, first＋len) は first＋len ≤ k のとき，そのときだけ publish してよい．now − origin は整数なので，これは K-3 の「`now` ≥ 終わりの切り上げ」と同じ条件になる．
  - n(t)＝`samples_by(now, origin, ratio, ppm)` は，装置が渡した sample の数（drift つき）である．`now` から計算するので，sleep の正確さには頼らない．
- **`pub struct Span { pub domain, origin: i64, ratio: Rational, next: i64, accepted_until: i64, restart: bool }`**：区間の状態はこれ一つで持つ．
  - `Span::started(…)` は利用者の開始（`restart = false`），`Span::restarted(…)` は再開（`restart = true`）．どちらも `next = accepted_until = 0` で始める．
  - `header(len) -> (BlockFlags, Option<u64>)`：
    - `restart` なら `GAP_BEFORE|RESTARTED` を付け，`lost = (next > 0).then(|| next as u64)` とする．origin から始まる block は数を書かず，捨てた後なら index を書く（K-8）．
    - そうでなく `next > accepted_until` なら `GAP_BEFORE` を付け，`lost = Some(next − accepted_until)` とする．RM-38 の普通の discard で，`RESTARTED` は足さない．
    - それ以外は印なし．
  - `after_publish(len, outcome)`：
    - `next += len` は答えによらず進める（捨てた block も跳びに数える）．
    - 答えが `Full` でなければ，`accepted_until = next`，`restart = false` にする．`DroppedOldest` と `DroppedNewest` も link が受けたものとして扱う（欠落は link の carry が言う：SC-20b）．
  - header は `after_publish` の前に作る．
- **`pub struct UntimedFake`**：Provider．形は `ThreadedProvider`（`KT/support/paced.rs:389-760`）にならう．prepare で `radio/rx` の stream clock を ratio で declare し，`start` で worker を起こし，`stop` で止めて join する．
  - knob：
    - `ratio(num, den)`，`block_len(n)`，`ppm(p)`（±50 000＝±5 %），`hold_cap(n)`（sample で数える），`estimate(e)`．
    - `pause_before_decision(i)` と `pause_after_register(i)`：i 回目の再開で止まる門．どちらも lock の外に置く．
  - 状態は一つの `Mutex<State>` に入れる．中身は `stopping`，今の `Span`（再開の窓では `None`），`held_max`，数．
  - 最初の区間は，`start(T0)` で origin を T0 にして `register_estimated_sample_clock` で登録する（`Span::started`）．
  - worker の一回り（lock を取ってから行う）：
    1. `stopping` なら，今の区間があれば `ended_at = origin + ⌈next·num/den⌉` で `end` する（publish がなければ origin）．`fake:end:<domain>:<ended_at>` を記録し，lock を放して終わる．
    2. `now` を一度だけ読み，n と k を計算する．
    3. `next + len ≤ min(n, k)` の間，次をくり返す：header を作る，block を publish する，`fake:pub:<domain>:<first>:<len>:<flags>:<lost>:<outcome>:<now>` を記録する，`after_publish` する．
    4. 抱える量 `held = max(0, n − k)` を量り，`held_max` を更新する．backlog（時は来たがまだ publish していない分）は数えない．
    5. `held > cap` なら再開する．
       - `ended_at = origin + ⌈next·num/den⌉` で `end` する．
       - 捨てた数 `n − next` とともに `fake:restart:<domain>:<ended_at>:<discarded>` を記録する．
       - 今の区間を `None` にして lock を放す．
       - 門 `pause_before_decision` が i 回目なら，`fake:paused:before` を記録して待つ．
       - lock を取り直す．`stopping` なら `fake:restart_skipped` を記録し，lock を放して終わる．
       - そうでなければ `now` を読み直して origin とし，`register_estimated_sample_clock` で登録する（`Span::restarted`）．`fake:registered:<domain>:<origin>` を記録して lock を放す．
       - 門 `pause_after_register` が i 回目なら，`fake:paused:after` を記録して待つ．
    6. lock を放し，1 ms 待つ（`ThreadedProvider` と同じ間隔）．
    - 終わるとき `fake:held_max:<n>` を記録する．
  - `stop()`：lock を取り，`stopping = true` にして放す．両方の門を開け，worker を lock の外で join する（上限は `ThreadedProvider` と同じ）．
  - 勝ち負けは，5 で lock を取り直した時に決まる．Stop が先なら登録しない（S15）．登録が先なら，次の一回りの 1 で origin で終える（S17）．
  - lock の順は，lock → registry（`end` と登録）と lock → link（publish）だけで，逆はない．
  - 行の書き方：flags は `G` と `R` を並べた文字（なければ `-`），lost は数か `-`，outcome は `PublishOutcome` の名．

### 0.2 doubles（`KT/support/run_doubles.rs`）

- `SteppedProvider`（`:540-600`，`:700-760`）：
  - `registering_estimated_at_arm(stream, ClockEstimate)`：`registering_at_arm` と同じ道で，その stream だけ `register_estimated_sample_clock` を呼ぶ．
  - `registering_estimated_at_start(stream, delta, ClockEstimate)`：`start(T0)` で，origin `T0 + delta` に推定で登録する．
  - TxBurst を受けたとき，`burst_at` の行の隣に `burst_domain:<name>:<domain の id>` を記録する（brief 差 13）．`<name>:` で始めないので，その列を読む既存の test は変わらない．
  - 今ある knob と呼び手は変えない．
- `RecordingSink`：knob `returning_clock_maps(&[&[(usize, i64, i64)]])` を足す．artifact ごとに map の列を返し，map ごとに「宣言の順の index，first，end」を持つ．今の `returning_clock_spans`（`:1149`）は一つの artifact に一つの domain しか持てないので，新しく足す．今の呼び手は変えない．

### 0.3 その他

- `schema_accepts`（`KT/time_model.rs:769-815`）に `minimum` の評価を足す．整数の値と境は i128 で比べる（`as_i64` と `as_u64` を i128 に広げる）．小数の値は f64 で比べる．数でない値には当てない．
- acceptance の scripted source：`clock` の op に optional の `"estimate": {…}` を足す（K1．brief §1 の 2）．
- 使う既存の道具：
  - `KT/support/mod.rs:67-135` の `MemLink`（`Block` で `Full` を返す）．
  - `K/stream/continuity.rs:159, 196` の `ContinuityBuilder::new(domain, channels, lossless)` と `push`．
  - `KT/coordinator.rs` の `rig(pacing)`（`manual` を持つ），`add_schedule`，`tx_template`，`input_ref`，`output_docs`．
  - `KT/device_paced.rs:1162` の `armed_at` の形．
  - `KT/support/paced.rs` の `paced()` と `output_docs(capacity)`（`drop_oldest`．`:834`）．
  - `crates/ezsdr-sink-capture/tests/sink_capture.rs` の `Rig`，`ramp_block`，`request`．
  - `crates/ezsdr-exec-native/tests/` の `Harness`，`set_timer`，`update`，`reads`，`take_values`，`timer_calls`．

## 1. K1 の test（T9，T10，T11）

| T | test（file） | 入力 | assert | 観測 | 捕まえる故障（§4 の行） |
|---|---|---|---|---|---|
| T9 | `tm_13d_an_estimated_clock_is_recorded_with_its_bounds`（`KT/time_model.rs`） | 1 GHz の root に五つ登録する：rx（`radio/rx`，ratio 50，origin 1 000，`U={uncertainty_ticks: 2_000_000}`），tx（`radio/tx`，50，0，`{}`），plain（`radio/aux`，50，0，`register_sample_clock`），port（`g.out`，100，1 000，`P={2_000_000, drift 20_000}`），port2（`d.out`，200，1 000，plain） | (1) `estimate` の列が `[Some(U), Some(default), None, Some(P), None]`．(2) JSON の文字列：rx は `"estimate":{"uncertainty_ticks":2000000}` を，tx は `"estimate":{}` を，port は `"estimate":{"uncertainty_ticks":2000000,"drift_uncertainty_ppb":20000}` を含む．plain と port2 は `"estimate"` を含まない．五つとも decode すると元と等しい．(3) `sample_clock_record(id)` が五つそれぞれの record を返す．rx は最後の record ではない．宣言だけの id と root の id では `None`．(4) `end(rx, 9 000)` の後も `estimate` は `Some(U)` のままで，`ended_at` は 9 000．(5) rx の handle を推定でもう一度登録すると `Err(DuplicateDomain)` で，record の数は 5 のまま | registry と serde_json | K1-1（(1)），K1-2（(2) の rx），K1-3（(2) の port），K1-5b（(2) の port2），K1-7（(3)） |
| T10 | `tm_13d_an_estimate_s_shape_is_closed`（同） | stream と port の両方の owner の普通の record の JSON に，`estimate` を差し込む（`Value` の道）．加えて，文字列の道（`serde_json::from_str`）と，`ClockEstimate` を直に decode する道も試す | **受けるもの**：`{}` は `Some(default)` になり，書き戻すと `"estimate":{}`．`{"uncertainty_ticks":5}`．`{"drift_uncertainty_ppb":0}` は `Some`（0 は欄なしと別）．`uncertainty_ticks` が u64::MAX．`null` は `None` になり，書き戻すと鍵がない．`{"uncertainty_ticks":null}` は `Some(default)` になり，書き戻すと `{}`．**断るもの**：`[]`，`[5]`，`[5,20]`，`[null,null]`，知らない欄 `{"uncertainty":5}`，`-1`，`1.5`，`"5"`，2^64（`Value` では f64 になる），`estimate` が `5`．**decoder と schema**：上の `Value` の場合すべてで，両 owner で，`serde_json::from_value::<SampleClockRecord>` と `schema_accepts`（`schemas/sample_clock_record.v1.json`）の判定が等しい．**decoder だけ（文字列の道）**：`{"uncertainty_ticks":1,"uncertainty_ticks":2}` と `{"uncertainty_ticks":18446744073709551616}` を，record の中でも，`ClockEstimate` を直にでも断る（`Value` では重複を書けず，2^64 は f64 になるため）．**直に**：`from_str::<ClockEstimate>` は `[]` と `[5,20]` を断り，`{}` を受ける．**schema の形**：`$defs/ClockEstimate` は `type: object` と `additionalProperties: false` を持つ．二つの欄は `type: ["integer","null"]`，`format: "uint64"`，`minimum: 0` で，`maximum` と `default` がなく，`required` に入らない．二つの record（`StreamClockRecord`，`PortClockRecord`）は `properties.estimate` を持ち，`required` に `estimate` がない | decoder，評価器，schema の JSON | K1-4（`{}` の書き戻し），K1-6（知らない欄），K1-6b（重複），K1-6c（`[]`），K1-9（stream の `{}`），K1-9b（port の `{}`）．schema の再生成を忘れることと，評価器が `minimum` を見ないことは，今の code の順で示す（§5） |
| T11 | `tm_13f_a_port_clock_copies_its_input_estimate`（`A/tests/stream_clock.rs`） | `Shape` の rig（src → prod → tap．`A/tests/stream_clock.rs:70-120`）で，同じ script を二つの Run で走らせる（producer が "gate" の Run と，"decimator" の Run）．script：一つの step で，clock A（`{"uncertainty_ticks":7}`）を登録，block，A を end，clock B（`{}`）を登録，block．次の step で，B を end，clock C（`estimate` なし）を登録，block．source の clock は port clock なので（`declare_port_clock`），port から port へ写す道を通る | 各 Run で，prod の port record の `estimate` が順に `[Some({u:7}), Some({}), None]`．origin は今どおり入力の origin．**前提**：Manifest の record の順で，B の record が A を写した prod の record より前にある（prod が A の block を読んだとき，最後の record は B だった．NX-5 の順で `prod` は `src` より先に step する） | `port_records`，Manifest の record の順 | K1-7b（最後の record を写す），K1-8（`follow` が普通の登録を使う）．record の走査（O(N²)）は読む review で見る |

T11 の「二段」は削った（§7）．`RESTARTED` を通す項は T12(b) が持つ．

## 2. K2 の test

### 2.1 coordinator を変えないこと（決定的．`SimAuthority`．各行で推定と普通の双子を走らせる）

| T | test（file） | 入力 | assert | 観測 | 捕まえる故障（§4 の行） |
|---|---|---|---|---|---|
| T1 | `kc_15_an_estimated_stream_clock_counts_in_t0_s_lattice`（`KT/device_paced.rs`．`kc_15_a_component_clock_does_not_move_t0` の隣） | `now` は 7，`start_lead_ns` は 1．`radio/rx` は 50/1 を宣言するだけ．`radio/tx` は 64/1 で，`registering_estimated_at_arm(tx, {})`．`radio/timed` は 1000/3 | T0＝8 000（lcm(50, 64, 1000)＝8 000 の倍数で，8 以後の最初）．普通の登録の双子も 8 000．対照として，tx がなければ 1 000（tx が T0 を動かすことを示し，空振りを防ぐ）．**前提**：T0 の後の tx の record は `estimate == Some(default)` で，`root` は primary | `run.start_instant()` と registry | K2-1（KC-15 が推定の record を L から外すと 1 000） |
| T2 | `kc_16_a_schedule_entry_on_an_estimated_clock_resolves_on_the_primary_root`（`KT/coordinator.rs`．`kc_16_a_spec_time_resolves_on_the_target_stream` の形） | (a) `dev/tx` は 50/1 で，`registering_estimated_at_arm(tx, {})` と `with_arm_origin_after(5 000)`．schedule は offset 1 000 の `tx_template`（`"repeat": false`）．`run_until_end(root 100 000)`．双子は `registering_at_arm`．(b) `dev/rx` は 50/1 で，`registering_estimated_at_start(rx, 5 000, U)`．schedule は offset 1 000 の `stop`（target null） | (a) **前提**：T0＝0．tx の record は origin 5 000 で `estimate == Some(default)`．**届いた**：`p:action:TxBurst:dev/tx@<u>` がちょうど一つあり，u ≤ 50 000（時刻つきの entry は start で dispatch される：`pipeline.rs:353-392`）．**瞬間**：`burst_domain:p:<tx の id>`，`p:burst_at:900`，`p:burst_untimed:false`，`p:burst_requested:false`．**逆変換**：registry で tx:900 を root へ `convert` すると，Exact の 50 000（＝T0＋1 000·50）．双子で，u を含む行の組が等しい．(b) `termination.at` は root の 50 000．それを rx の clock へ `convert` すると Exact の 900．双子も同じ | probe，registry，Manifest | K2-3（offset を record の origin から数えると 1 000）．`at` を別の clock で数える誤りは domain の行で，dispatch を瞬間まで遅らせる誤りは u で見る |
| T3 | `kc_24_a_burst_with_and_without_at_lands_on_an_estimated_transmit_clock`（同．`kc_28` の Session の形） | Session．`TestProvider::with_min_command_lead(2 000 000)`．`radio/tx` は 64/1 で，arm で登録（推定 `{}` か普通）し，`with_arm_origin_after(5 000 000)` で origin を 5 000 000 にする．case ごとに新しい Session で `start_repeat` を一つ出す：(a) `at` なし，(b) root 5 000 640，(c) 5 000 643，(d) 4 999 936，(e) 1 999 999，(f) 2 000 000（now＋lead ちょうど），(g) 2 000 001 | すべて `Admitted`．(a) だけ coercion `ezsdr.action.at`＝5 000 000．各 case の（`burst_at`，`burst_untimed`，`burst_requested`）は次のとおり：(a)（0，true，false），(b)（10，false，false），(c)（11，false，true），(d)（−1，false，false），(e)（−46 875，false，true），(f)（−46 875，false，false），(g)（−46 874，false，true）．`burst_domain` はどれも tx の record の id．双子で組が等しい．普通の双子がこの値と違えば，止めて報告する（値を書き換えない） | `Outcome` と probe | K2-2（`running_clock` が推定の record を飛ばすと，(a) が「has no running transmit SampleClock」で断られる）．非 repeat の時刻つきは T2(a) が通す（admission は `repeat` を読まない：`admission.rs:135-152`） |
| T4 | `rs_19_an_action_without_at_waits_for_the_latest_span_origin`（同） | Session．lead 2 000 000．`now` は 0 のまま．`radio/rx` は 50/1 で，arm で登録（U か普通）し，origin 5 000 000．試験の thread から，rx0 を 6 000 000 で end し，rx1 を宣言して origin 7 000 000 で登録する．`sweep` が target 以外の理由で断られたら，止めて報告する（verb を黙って替えない） | `sweep`（target `radio/rx`，`at` なし）の coercion `ezsdr.action.at` が，rx0 の間は 5 000 000，rx1 の後は 7 000 000（max(2 000 000, 7 000 000)）．どちらも `Admitted`．双子も同じ | `Outcome::Admitted { coercions }` | K2-2b（`running_clock` が推定の record を飛ばすと，rx0 の間が 2 000 000） |
| T14 | `rs_19_a_restart_window_without_a_running_clock`（同） | Session（`rig(FreeRunning)` の `manual` を持つ）．lead 2 000 000．`radio/rx` は 50/1 で，arm で登録（U か普通）し，origin 5 000 000．Sink `rec` を Output に結ぶ（`rs_14_a_capture_reaches_the_output_it_names_with_two_sinks_bound` の形：`output_docs()` の profile に `bindings.rec.feed`）．順：(1) `now` 0 で `sweep`（target `radio/rx`，`at` なし）．(2) 試験の thread から，rx0 を root 6 000 000 で end し，rx1 を宣言だけする．`manual` を 6 500 000 へ進める．(3) `sweep`（`at` なし）．(4) `capture`（`Target::Output { rec }`，`test.capture`，`at` なし） | (1) coercion 5 000 000（**前提**：origin の項が効いている）．**前提**：(3)(4) のとき，registry に `radio/rx` の終わっていない record がない．(3) `Admitted`，coercion 8 500 000（＝now＋lead．origin の項がない）．(4) `Admitted`，coercion 6 500 000（＝now）．probe に `rec:action:output rec` があり，`p:action:` に capture がない．双子で coercion が等しい．(4) の 6 500 000 は T15 の `at` になる | `Outcome`，probe，registry | K2-4（running clock のない Provider の target を断る），K2-5（Provider でない target を断る） |
| T5 | `rs_30_a_mark_in_a_later_span_marks_only_the_capture_that_holds_it`（同．`kc_42_a_span_in_its_own_clock_bounds_the_marks` の形，`mark_artifact`） | X（`radio/rx`．50/1，U，arm で origin 0）を，試験の thread から 1 000 で end し，Y（50/1，U）を origin 1 500 で登録する．mark は root の 1 600 と 1 000（X の `ended_at`）．artifact は `returning_clock_maps` で三つ：A＝[X 0..20]（root [0, 1 000)），B＝[X 10..20，Y 0..10]（[500, 2 000)），C＝[Y 0..10]（[1 500, 2 000)） | A に mark はない．B は 1 000 と 1 600．C は 1 600 だけ | Manifest の `marks` | K2-6（終わりの瞬間の mark を含めると，A に 1 000 が付く）．区間をまたぐ capture の span の誤りや，終わった clock の変換の失敗が「すべてに付く」に化ける誤りも，B と C の組で見る |
| T6 | `kc_29_advance_to_an_instant_of_a_span_clock`（同） | T5 の X と Y | `advance_to(Y:10)` が `Ok` で，`now()` は root の 2 000．その後の `advance_to(X:50)`（root 2 500．X の終わりの先）も `Ok` で，`now()` は 2 500．`Result` は assert で見る（`unwrap` にしない） | `run.now()` | K2-7（変換が終わった clock を断る） |

### 2.2 capture Sink と native Executor（偽の Provider が出すのと同じ形を，直に与える）

| T | test（file） | 入力 | assert | 観測 | 捕まえる故障（§4 の行） |
|---|---|---|---|---|---|
| T7 | `hd_10_a_capture_across_an_uncounted_restart_has_two_maps`（`crates/ezsdr-sink-capture/tests/sink_capture.rs`） | `rig.env.clocks` に X′（ratio 1 000，origin 5 970 000，U）と Y′（1 000，origin 7 000 000，U）を置き，X′ を 6 000 000 で end する（T14 の数にそろえる）．(a) `sample_count(60)`：X′[0,30) は印なし，Y′[0,30) は G\|R で `lost` なし．(b) `with_link(DropOldest, 1)`：X′[0,30) を step する．Y′[0,30)（G\|R）を出し，Y′[30,60) が `DroppedOldest` で前を追い出す．step する | (a) map は二つ．map0 は X′ の [0,30) で gap なし．map1 は Y′ の [0,30) で，gap は (Y′:0，長さ 0，`lost` None，`OverflowRestart`) の一つだけ．(b) map は二つ．両方の map のすべての gap の `lost` が None．`link_dropped` の和は map ごとに 1（SC-30c：二つの map が一つの drop を二度数えうる．02:279） | `continuity` | K2-8（`RESTARTED` の分類を失う），K2-9（`lost` を数で埋める）．carry を片方の map に落とす誤りは (b) で見る |
| T15 | `hd_10_a_capture_at_between_spans_starts_at_the_new_origin`（同） | T7 の X′ と Y′．request は 30 sample で，`at`＝root 6 500 000（T14 の (4) の coercion．`ended_at` と次の origin の間）．(a) X′[0,30) と Y′[0,30)（G\|R，`lost` なし）．(b) X′[0,30) と Y′[10,40)（G\|R，`lost` 10．最初の block を捨てた後） | artifact は一つで，map は Y′ に一つ．(a) first は Y′:0，end は Y′:30，gap は (Y′:0，0，None，`OverflowRestart`)．(b) first は Y′:0，end は Y′:40，gap は (Y′:0，10，Some(10)，`OverflowRestart`)．X′ の sample は一つも入らない | 同上 | K2-10（`at` が origin の前のとき下限を 0 に詰めると，`clip_leading_gap` が印を消す）．区間の間の `at` を負の index で断る誤りと，X′ の後ろから始める誤りも，first と map の数で見る |
| T8 | `nx_12_a_timer_and_an_update_on_a_span_clock_are_due_by_their_root_instants`（`crates/ezsdr-exec-native/tests/timers.rs`） | `h.clocks` に X（`radio/rx`，50，origin 1 000，U）と Y（50，origin 50 000，U）を推定で登録し，X を root 20 000 で end する．component `c` は param `a`（`AtomicRealtime`）を持つ（`tests/apply.rs` の形）．timer 1 を Y:10（root 50 500）に，timer 2 を X:1 000（root 51 000．X の終わりの先）に置く．`update("c","a",1,AtomicRealtime,Some(Y:10))` も出す．各 step の前に `reads("c", &[("a", at(until))])` を設定する | **Simulation**：最初の step（until 100）の後，`next_due` は 50 500．その後 50 499，50 500，51 000 と進めると，timer は（なし），（[1]），（[1, 2]）．`take_values()` は `[0, 0, 1, 1]`．**device-paced**（HardwareInLoop と Hardware．`timers.rs:42-54` と同じ）：until を 100，50 499，50 500，51 000 と進めると，`timer_calls == [(1, 10, 50 500), (2, 1 000, 51 000)]` で，`take_values()` は `[0, 0, 1, 1]` | `timer_calls`，`take_values`，`next_due` | K2-11（`not_after` が origin の項を落とすと，50 499 で鳴る）．終わった clock の timer を断る誤りは timer 2 で見る |

設計の T8 の名（`nx_11_…`）は，NX-11 の Test 行（14:118，1 475 字）に足すと 1 500 字を超える．だから NX-12 に置き，名も替えた．

### 2.3 偽の Provider の義務（`KT/untimed.rs`．新しい test の binary）

| T | test | 入力 | assert | 観測 | 捕まえる故障（§4 の行） |
|---|---|---|---|---|---|
| T12(a) | `sc_13_a_clock_placed_by_estimate_after_a_loss_starts_with_a_restart_gap` | `Span`（ratio 50，長さ 8）と `MemLink` を直に使う．(i) 再開：`Block` の空き 2 に [0,8) と [8,16)．(ii) 再開：`Block` の空き 1 を，別の block で先に埋める．[0,8) が `Full`，[8,16) も `Full`．link を空けて（先に埋めた block は読み捨て，builder に通さない）[16,24)，[24,32)．(iii) 利用者の開始（Stop と `start_rx` の後）：[0,8)．(iv) 再開：`DropNewest` の空き 1 が満ちている所に [0,8)（`DroppedNewest`）．空けて [8,16)．(v) 利用者の開始：`Block` の空き 1 に [0,8)（`Accepted`）．空けずに [8,16) と [16,24)（どちらも `Full`）．空けて [24,32)，[32,40) | (i) [0,8) は G\|R で `lost` None．[8,16) は印なし．(ii) link が受けた [16,24) は G\|R で `lost` Some(16)．[24,32) は印なし（`Full` が二度続いても印は残る）．(iii) 最初の block に印なし．(iv) [8,16) に偽の印はない（欠落は link の carry が言う．消費の側で `dropped ≥ 1`）．(v) [24,32) は `G` だけで `lost` Some(16)．[32,40) は印なし．(ii) と (v) で，link が受けた header を `ContinuityBuilder::new(domain, 1, true)` に通すと，`push` がすべて `Ok` で，gap はそれぞれ (0，16，Some(16)，`OverflowRestart`) と (8，16，Some(16)，`Stream`) | link から読む header，builder の map | K2-15（`Full` で `restart` を消す），K2-16（`Full` で `accepted_until` を進める），K2-17（`Full` で `next` を進めない），K2-18（origin でも `lost` を書く） |
| T12(b) | `sc_13_a_port_clock_downstream_of_a_restart_tells_the_same_loss`（`A/tests/stream_clock.rs`） | scripted source：A（U）で [0,8) と [8,16) を出し，A を end して，B（U）を登録する．(i) B の [0,8) が `gap,restarted`（`lost` なし）．(ii) B の [12,20) が `gap,restarted` で `lost` 12（decimator の係数は 4）．(iii) origin から閉じた gate（今の `tm_13f_a_drop_carried_at_a_domain_change_is_reported_on_the_new_clock` の (d) と同じ script）．三つとも，普通の clock の双子（`clock` に `estimate` なし）も走らせる | (i) gate と decimator の新しい port clock の最初の block は G\|R で `lost` None．(ii) gate の最初の block は G\|R で `lost` Some(12)，decimator の最初の block は G\|R で `lost` Some(3)（出力の grid の跳び）．(iii) tap の head が `[(5, 5, G\|R, Some(5))]`．三つとも，port の header の列が双子と等しい | port の header | K2-12（(i)），K2-13（(ii) の decimator），K2-14（(iii)）．どの mutant も一つの case だけを変える（dispositions #9） |
| T13 | `tm_13b_an_estimated_block_is_published_only_once_its_end_has_come` | `paced()`（`WallAuthority`），`UntimedFake`（`estimate` は U），`RecordingSink` を `output_docs(capacity)` でつなぐ（drop-class：SC-21．`Full` は起きない）．Orderly で終える．(f) 速い：ratio 10^6（1 kS/s），長さ 10，+50 000 ppm，上限 20．再開が二つ以上あり，かつ区間 1 と区間 2 にそれぞれ `fake:pub` が一つ以上あるまで待つ（上限 10 s．待てたことを assert）．(i) 端数：(f) を ratio 10^6/3 で．再開が一つ以上あり，pub が 20 以上になるまで待つ．(s) 遅い：−50 000 ppm．pub が 30 になるまで待つ | **A1**：すべての pub の行で，判断の `now` ≥ record の origin＋⌈(first＋len)·num/den⌉．この終わりは test が Manifest の record から i128 で計算する（`samples_by` は使わない）．**A2**：区間ごとに，pub の `first` は 0 から始まり，次は前の `first＋len` と続く（持ち越しも飛びもない）．**A3**：区間 0 の pub は印なし．区間 i ≥ 1 の最初の pub は G\|R で `lost` なし，ほかは印なし．outcome は `Accepted` か `DroppedOldest`．**A4**：`fake:restart` の `discarded` はどれも 0 より大きく，`held_max` は 20 より大きい．**A5**：区間の数は `fake:registered` の数＋1．record はすべて `estimate == Some(U)` で，`root` は primary で，`ended_at` がある．区間 i の `ended_at` ＝ origin_i＋⌈next_i·num/den⌉（next_i は区間 i の最後の pub の `first＋len`．pub がなければ origin_i）．`ended_at_i ≤ origin_{i+1}`．`fake:restart` の `ended_at` は record と等しい．**A6**：relation はすべて source が primary root．cleanup の失敗がない．(f) は A1〜A6．(i) は A1〜A6 と，終わりが端数になる pub（(first＋len)·num mod den ≠ 0）が一つ以上あること．(s) は A1，A2，A5，A6 と，`held_max == 0`，`fake:restart` がないこと，すべての pub が印なしであること | probe と Manifest | K2-20（待たずに publish すると A1），K2-21（backlog と端数の block を抱える量に数えると (s) の `held_max`），K2-22（origin を `ended_at` の前に置くと A5）．floor と ceil の違いは (u) が見る（壁時計では `now` がちょうど floor に当たらない） |
| (u) | `untimed_fake_counts_due_samples_by_floor`（Test 行には引かない．brief 差 12） | `samples_by` に直に：(now，origin，ratio，ppm) が (3 333 333，0，10^6/3，0)，(3 333 334，…)，(999 999，…)，(1 000 000，…)，(1 000 000，0，10^6，+50 000)，(20 000 000，0，10^6，+50 000)，(19 000 000，0，10^6，−50 000)，(5，10，1/1，0)，(i64::MAX，i64::MIN，1/1，0) | 順に 9，10，2，3，1，21，18，0（origin の前），`Err`（i64 に入らない） | 戻り値 | K2-19（floor を ceil にすると 10） |
| (p) | `untimed_fake_stop_before_a_restart_registers_no_clock`（引かない） | (f) の knob に `pause_before_decision(1)` を足す．`fake:paused:before` を待ち（上限 10 s），Run を Orderly で終える | `fake:restart_skipped` がある．probe の順で，`fake:paused:before` の後に `fake:pub` も `fake:registered` もない．Manifest の record は一つ（区間 0）で，`ended_at` は `fake:restart` の `ended_at` と等しい．cleanup の失敗がない | probe と Manifest | K2-23（lock を取り直した後の `stopping` の確かめを消すと record が二つ） |
| (r) | `untimed_fake_stop_after_a_restart_ends_the_new_clock_at_its_origin`（引かない） | (f) の knob に `pause_after_register(1)` を足す．`fake:paused:after` を待ち（上限 10 s），Run を Orderly で終える | Manifest の record は二つ．record 1 は `ended_at == origin`（一つも publish しない）．record 1 の domain の `fake:pub` がない．`fake:end:<record 1 の domain>:<origin>` がある．すべての record に `ended_at` がある．cleanup の失敗がない | probe と Manifest | K2-24（Stop で区間を end しない） |

- **pass の `until` を別の assert にしない理由**：「publish の後に始まる pass の `until` は終わり以後」は，A1 と，Authority の `now` が単調であることから出る．消費の側でこれを見ようとすると，pass が `now` を取る時と publish の時が競る．どちらが先かは壁時計で決まるので，`until` の行で見ると偽の失敗か空振りになる．
- T13 と (p)(r) は sleep の長さを assert しない．再開の回数は待つ条件として使う．装置の sample の数は `now` から計算し，抱える量は backlog を含まないので，host が重くても flag と回数の判定は変わらない（遅れて追いつくだけ）．
- (p) と (r) の勝ち負けは門で決める．lock の中の原子性（判断と登録の間に Stop が入らないこと）は決定的に割り込ませる手がないので，K2 の review が code を読んで確かめる．

## 3. 変わる既存の test と表

- `KT/kernel_surface.rs:435-436`：`(128, 311)` → `(129, 312)`．注釈を一行足す（「129 of 312: plan 37 stage K added `time::ClockEstimate` (TM-13d), NEW:.」）．数が違えば止めて報告する（合わせて直さない）．`KT/kernel_surface_allow.txt:91` の後に一行足す．
- `tm_13d_a_provider_clock_record_serializes_as_before`（`KT/time_model.rs:746`）は**変えない**．`estimate` のない JSON が今と同じことの番人．
- `schema_accepts` に `minimum` の評価を足す．足した後も，それを使う今の test（`tm_13a_a_record_names_exactly_one_owner` ほか）がそのまま通ること（今の場合は u64 の欄に負を持たない．decoder と一致を assert しているので）．
- `SteppedProvider` の `burst_domain:` の行：`KT/` の全 test がそのまま通ること．`<name>:` の列や probe の全部を比べる既存の test が落ちたら，その行を knob で opt-in にする（期待値は直さない）．
- `crates/ezsdr-radio-uhd/tests/common/measurement.rs:4126`，`tests/fake.rs:14953`：`estimate: None` を足す．
- `mutations.json` の PD2-10：anchor を新しい `From` の行に直す（§4）．
- spec の test の表に T1〜T15 の行を足す（brief §2 #13）．Test 行に名を足す．(u)(p)(r) は足さない．

## 4. mutation の行（`plan/maintenance/tools/mutations.json`．anchor はちょうど一度合うこと．rustfmt の後の行で書く）

行の `filter` には殺す test の名を一つ書く．同じ mutant を別の test で示すときは，id を分けて行を二つにする（repo にも例がある）．

| 行 | file | mutant | filter | 落ちる assert |
|---|---|---|---|---|
| K1-1 | `K/time/domain.rs` | `register_estimated_sample_clock` の `Some(estimate)` → `None` | T9 | (1) の `estimate` の列 |
| K1-2 | 同 | `From`（record → wire）の stream の行：`…, nominal_rate, estimate })` → `…, nominal_rate, estimate: None })` | T9 | (2) の rx の文字列 |
| K1-3 | 同 | port の行で同じ（PD2-10 と同じ anchor） | T9 | (2) の port の文字列 |
| K1-4 | 同 | `uncertainty_ticks` の `#[serde(default, skip_serializing_if = …)]` → `#[serde(default)]`．anchor は欄の行まで含める | T10 | `{}` が `{}` のまま戻る |
| K1-5 | 同 | `StreamWire.estimate` の属性 → `#[serde(default)]`．anchor は閉じ括弧と次の port の doc の行まで含めて一意にする | `tm_13d_a_provider_clock_record_serializes_as_before` | バイトの比較 |
| K1-5b | 同 | `PortWire.estimate` で同じ．anchor は閉じ括弧と次の `impl From` まで含める | T9 | (2) の port2 が `"estimate"` を含まない |
| K1-6 | 同 | `_ => return Err(de::Error::unknown_field(&key, FIELDS)),` → `_ => { map.next_value::<de::IgnoredAny>()?; continue; }` | T10 | 知らない欄で decoder と schema が等しい |
| K1-6b | 同 | `if slot.is_some() {` → `if false && slot.is_some() {` | T10 | 重複の文字列を断る |
| K1-6c | 同 | `deserializer.deserialize_map(Fields)` → `deserializer.deserialize_any(Fields)`．old2/new2 で `fn visit_map` の行の前に `fn visit_seq<S: de::SeqAccess<'de>>(self, _: S) -> Result<ClockEstimate, S::Error> { Ok(ClockEstimate::default()) }` を足す（derive が配列を読むのと同じ形） | T10 | `[]` で decoder と schema が等しい |
| K1-7 | 同 | `sample_clock_record` の本体を `self.read().records.last().cloned()` に | T9 | (3) |
| K1-7b | 同 | K1-7 と同じ | T11 | gate の Run の列の最初が `Some({u:7})` |
| K1-8 | `A/src/stream_clock.rs` | `follow` の `Some(estimate) => …register_estimated_sample_clock(&handle, origin, estimate),` → `Some(_) => self.clocks.register_sample_clock(&handle, origin),` | T11 | 列が `[None, None, None]` になる |
| K1-9 | `K/time/domain.rs` | `From`（wire → record）の stream の腕：`…, nominal_rate, estimate }` → `…, nominal_rate, estimate: None }` | T10 | stream の `{}` → `Some(default)` |
| K1-9b | 同 | port の腕で同じ | T10 | port の `{}` → `Some(default)` |
| K2-1 | `K/coordinator/pipeline.rs` | PD2-12 と同じ anchor（`if clock.root() != self.shared.primary \|\| clock.stream().is_none() {`）に，`\|\| self.shared.ctx.clocks.sample_clock_record(clock.id()).is_some_and(\|r\| r.estimate.is_some())` を足す | T1 | `assert_eq!(t0, 8_000)`（1 000 になる） |
| K2-2 | `K/coordinator/state.rs` | PD2-14 の anchor（`record.stream() == Some(stream) && record.ended_at.is_none()`）に `&& record.estimate.is_none()` を足す | T3 | (a) の `Admitted` |
| K2-2b | 同 | K2-2 と同じ | T4 | rx0 の間の coercion 5 000 000（2 000 000 になる） |
| K2-3 | `K/coordinator/pipeline.rs` | `let Some(instant) = (t0 as i128).checked_add(rounded)` → `let Some(instant) = (self.shared.ctx.clocks.sample_clock_record(clock.id()).map_or(t0, \|r\| r.origin.ticks_in(r.root).unwrap_or(t0)) as i128).checked_add(rounded)` | T2 | (a) の `p:burst_at:900`（1 000 になる） |
| K2-4 | 同 | `session_earliest` の `        ticks = ticks.max(origin);\n    }\n    Ok(TimePoint::new(shared.primary, ticks))` に `else { return Err(violation("ezsdr.time", "no running clock")); }` を足す（running clock のない Provider の target を断る） | T14 | (3) の `Admitted` |
| K2-5 | 同 | `    let Ok((Some(stream), Inst::Provider(index), _)) = resolve_target(shared, target) else {\n        return Ok(now);` の `return Ok(now);` → `return Err(violation("ezsdr.time", "no target clock"));` | T14 | (4) の `Admitted` |
| K2-6 | `K/coordinator/ending.rs` | `at.try_cmp(*end).is_ok_and(\|o\| o.is_lt())` → `at.try_cmp(*end).is_ok_and(\|o\| o.is_le())`（終わりの瞬間の mark を含める．PB31b は条件ごと消す別の行） | T5 | A に mark がない |
| K2-7 | `K/time/domain.rs` | `conversion` の `if a.root_id() != b.root_id() {` → `if a.root_id() != b.root_id() \|\| a.ended_at.is_some() {` | T6 | `advance_to(X:50)` が `Ok` |
| K2-8 | `K/stream/continuity.rs` | `        GapCause::OverflowRestart {}` → `        GapCause::Unknown {}`（T07 の入れ替えでは T7(a) に差が出ない） | T7 | (a) の map1 の gap の cause |
| K2-9 | 同 | `(None, None) => None,` → `(None, None) => Some(0),` | T7 | (a) の map1 の gap の `lost` が None |
| K2-10 | `crates/ezsdr-sink-capture/src/lib.rs` | `first.saturating_sub(lower)` → `first.saturating_sub(lower.max(0))` | T15 | (a) の gap (Y′:0，0，None，`OverflowRestart`) |
| K2-11 | `crates/ezsdr-exec-native/src/instant.rs` | `.and_then(\|v\| v.checked_add(o.checked_mul(d)?))` → `.and_then(\|v\| v.checked_add(o.checked_mul(d)?).map(\|_\| v))` | T8 | Simulation で，50 499 の step では timer が鳴らない |
| K2-12 | `A/src/stream_clock.rs` | PD2-32 と同じ（`} else if first && self.loss {` → `} else if first && self.loss && jump > 0 {`） | T12(b) | (i) の最初の block の G\|R |
| K2-13 | 同 | PD2-16 と同じ（decimator の `lost` を入力の tick で数える） | T12(b) | (ii) の decimator の `lost` 3（12 になる） |
| K2-14 | 同 | PD2-28 と同じ（`self.acc.domain_changed();` → `self.acc.emitted();`） | T12(b) | (iii) の `(5, 5, G\|R, Some(5))`（`R` が消える） |
| K2-15 | `KT/support/untimed.rs` | `after_publish` で，答えが `Full` でも `restart = false` にする | T12(a) | (ii) の [16,24) の G\|R |
| K2-16 | 同 | `after_publish` で，答えが `Full` でも `accepted_until = next` にする | T12(a) | (v) の [24,32) の `G` と `lost` 16 |
| K2-17 | 同 | `next` を，答えが `Full` でないときだけ進める | T12(a) | (ii) で link が受けた block の `first` 16 |
| K2-18 | 同 | `header` で `lost = (next > 0).then(…)` → `Some(next as u64)` | T12(a) | (i) の `lost` None |
| K2-19 | 同 | `samples_by` の floor を ceil に | (u) | (3 333 333，…) が 9 |
| K2-20 | 同 | worker の publish の条件 `next + len ≤ min(n, k)` → `next + len ≤ n` | T13 | (f) の A1 |
| K2-21 | 同 | `held = max(0, n − k)` → `max(0, n − next)` | T13 | (s) の `held_max == 0` |
| K2-22 | 同 | 再開の origin を `now` から `ended_at − 1` に | T13 | (f) の A5 の `ended_at_i ≤ origin_{i+1}` |
| K2-23 | 同 | 再開で lock を取り直した後の `stopping` の確かめを消す（いつも登録する） | (p) | record が一つ |
| K2-24 | 同 | worker の一回りの 1 で `stopping` を見たとき，今の区間を `end` しない | (r) | record 1 の `ended_at == origin` |

- PD2-10：old を `…origin, ended_at, nominal_rate, estimate }),` の行に替える．new は `ended_at: None` のままで，filter も変えない．
- PD2-15（`self.clocks.register_sample_clock(&handle, origin)`）は，`follow` の `None` の腕に一度だけ残る．
- J153 と I152-1 の anchor は動かない（`register` と `end` は変えない）．
- K2-1〜K2-11 は合成の mutant で，「Kernel が推定の clock を別に扱い始める」退行や，新しい test が見ている値を表す．production の code に本物の分岐はない．K2-15〜K2-24 は test の support の偽にかける（repo には test の support の file にかける行が多くある）．
- K1 は 14 行，K2 は 25 行で，計 39 行．

## 5. 落ちることの証拠（S1a の型．`/tmp` の写しは使わない）

1. **今の code のまま落ちるもの**：実装の順で自然に起きる失敗を，sub-step の報告に，落ちた assert の行とともに引用する．
   - T10 の schema の側：K1 の code を入れて，**schema を再生成する前に** T10 を回す．今の schema は `estimate` を知らない欄として断るので，最初の受けるもの（`{}`）で decoder と schema が食い違って落ちる．
   - T10 の `-1`：`schema_accepts` に `minimum` を足す**前に** T10 を回すと，`-1` で落ちる（decoder は断り，評価器は受ける）．その後に評価を足す．
   - `kernel_surface` の `(129, 312)`：`ClockEstimate` を足す前は `(128, 311)` で落ちる．
2. **ほかの test**：§4 の行が証拠である．行は sub-step の終わりに orchestrator が回す．`impact_rows.py --base <sub-step の始め>` は，新しく足した行と，変わった crate に掛かる行を出す．それを `remote_mutate.py` で回し，すべて `killed` であること．
   - `SURVIVED` は test の空振りなので，test を直す．行を消したり，mutant を弱めたりしない．
   - `BASELINE FAILED` は，mutant なしで test が落ちている．壁時計の T13 なら，負荷を見てから一度だけ回し直し，また落ちれば止めて報告する．
3. **主張する assert で落ちたことの保ち方**．mutate.py は落ちた assert を言わないので，test の書き方で保つ．
   - (i) mutant は，その assert が見る値だけを変える．§4 の各行で，読んで確かめた（dispositions #9）．
   - (ii) 前提の assert（mutant に依らないもの）は先に置き，前提の失敗と区別できる message を付ける．
   - (iii) mutant が触る道に `unwrap` や `expect` を置かない．`Result` は `assert!(matches!(…), "…")` で見る．setup の `expect` は，mutant が触らない所にだけ置く．
   - (iv) 各 assert の message に case の名（`(ii)` など）を入れる．
   - (v) sub-step の review（Opus＋Neon）は行ごとに，mutant が変える値と落ちる assert の対応を読んで確かめ，表にする．
4. 新しい file は `chmod go+r` してから回す．

## 6. gate

- 各 sub-step の確かめは brief §8 のとおり（新しい test，`ov_22_schema_freeze` と `ea_06_schema_freeze` を変数なしで，`rules.py`，`impact_rows.py`＋`remote_mutate.py`）．
- 段の終わり：`PYTHONDONTWRITEBYTECODE=1 python3 plan/maintenance/tools/gate.py --out ~/.cache/ezsdr-fixes/gates/untimed-k --mutation all --base <段 K の始め>`．
- 補助として，壁時計に敏い binary を 20 回繰り返す：`for i in $(seq 20); do cargo test -p ezsdr-kernel --test untimed || break; done`（T12(a)，T13，(u)(p)(r)．並列のまま）．一度でも落ちれば，止めて報告する．これは証拠ではなく補助である（証拠は §5）．
- 空の差の確かめ（brief §2「変えない所」）は gate の前に行う．coordinator に差があれば owner に戻す．
- schema の確かめは brief §10 のとおり．

## 7. 削ったもの，まとめたもの

- T1 の「relation の source が primary root」：Simulation には relation がない（KA-16，`ending.rs:191-204`）ので，device-paced の T13 の A6 へ移した．
- T6 の device-paced の場合：`advance_to` の変換は class によらず同じ code（`stepping.rs:546-549`）なので，Simulation の一本にした．device-paced の Run は T13 が走らせる．
- T13 の「遅い：`at`＝now＋0.05 の capture と `SetTimer` が間に合う」：壁時計で決まる．root の上の算術は T15 と T8 で見る．遅い場合の T13 (s) は「抱えない」ことだけを見る．
- T11 の「二段」：同じ script を gate と decimator の二つの Run で走らせ，一つの step で二つの clock を登録する場合に替えた（v2）．最後でない record を引くので，K1-7 を統合でも捕まえる（K1-7b）．
- T5 の「drift があっても」：Kernel は drift を見ない（`estimate` で算術をしない）．drift は T13 の偽の中だけにある．
- （v2）T14 の capture：v1 では削っていたが，戻した．Kernel の rig（`rs_14_…`）で admission を見て，その数を T15 に与える．
- （v2）test の語彙に非 repeat の `send` を足さない．時刻つきの非 repeat は T2(a) が通し，`at` なしは T3(a) と同じ道である（admission は `repeat` を読まない）．
- （v2）sample に区間印を入れることはしない．偽は sample を持たず，持ち越しは A2（index の続き）と A3（`lost`）に出る．
- （v2）schema に `maximum` を足さない．上限は `format: uint64` の注釈で，repo のほかの u64 と同じ．T10 が構造で見る．
- acceptance の二つ目の偽の Provider と `WallAuthority` の写し：作らない（brief の差 5）．
- 規模（INFERRED．v2 で言い直した）：偽と道具が約 450 行，test が約 1 550 行（K1 約 350，K2 約 1 200），mutation が 39 行．
