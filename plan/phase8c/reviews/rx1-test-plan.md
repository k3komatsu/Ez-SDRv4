# RX-1 test plan（v2）：共有の `timeline` の上限と `radio.rx.samples`

brief は `rx1-brief.md`（v2．§1 の規則 1〜9，§3 の列の名前をここでも使う）．v1 からの変更の理由は `rx1-dispositions.md`．
方針：状態機械（`timeline`）は，小さな独立の参照 model と乱数の列の差分で確かめる．Provider の配線，lock，境界は rig で確かめる．Mock ↔ uhd-rx（Fake）は parity.rs と，層 2・uhd-control の層・層 3 の bounded の列で示す．
各 test には，その sub-step の前の code（1a の test は「型だけを入れて規則を入れない状態」）で落ちる所を書く．DeepSeek の task では，その行を引用して落ちることを示す．seed は固定し，落ちたら seed を出す（`EZSDR_TIMELINE_SEED`．`mech:unseeded-random-test-oracle`）．時刻は manual clock と Mock の virtual time だけで，wall clock を oracle にしない．
数の約束：層 1 は 1 GHz の root（1 MS/s で 1 sample＝1 000 tick，`MS`＝10⁶ tick）．uhd-rx の rig と uhd-control の層は 200 MHz の root（1 MS/s で 1 sample＝200 tick，`ms(n)`＝n·200 000 tick）．x3xx の terms は L＝10 ms，call 2 000 samples，allowance 3 ms（R＝5 ms，R＋L＝15 ms）．

## 1. 参照 model `RefLine`

置き場：`crates/ezsdr-radio/tests/generator/model.rs`．generator（`mod.rs`）から `mod model;` で読み，generator と同じく path で層 2・3 の crate にも入る（`#[path]` で入れた `mod.rs` の中の `mod` の解決は INFERRED．1a で三つの crate の test を compile して確かめる）．
使わない：`timeline` の `State`，`Line`，`plan`，`command_instant`，`lattice`，`Segment::instant`，`Segment::sample_at_or_after`．使ってよいのは型（`Stream`，`Item`，`Kind`，`Segment`，`Config`）だけ．

- 入力（arrival の順）：`Stop { now, delivered }`，`Start { now, at, bound }`，`End { now, abort, delivered }`，`Refuse { seq }`．Stop と End の e は now．
- 予約：`Start` のとき，それまでの item で sweep して（下の「止める所」まで）最後を読む．「上限のない segment で on，channel あり」なら refuse して item を足さない．でなければ `e = max(at.unwrap_or(now), now, T0, bound_end)` で固定する（`bound_end`：最後が on で，走る segment（仮を含む）に上限があればその時刻）．
- sweep：priority queue．item は `(e, 1, seq)` で入れる．segment（仮を含む）が始まったら，上限の event を `(instant(bound), 0, by)` で入れる（同じ時刻なら item と fault より先）．on／off，refuse された仮の segment，sample 0 で切れた受信の segment を plan から落とすこと，End の後は何も効かないこと，を queue の形で書く（`timeline` は item ごとに上限を確かめる形なので，書き方が違う）．
- **古い上限の event**（Neon M1）：pop したとき，走る segment の `by` が event の `by` と等しく，その segment がまだ上限を持つときだけ効かせる．Stop，End，loss が先に切った segment の上限は消え（`bound = None`），その event は捨てる．
- **止める所**（Neon M1）：予約の e，`streaming`，`bound_end` は，最後の item を処理した所で読む．その後ろの上限の event は消化しない．
- **出力のときだけ末尾の上限を当てる**：plan は，走る上限つきの segment を `cut = bound` で見せる（仮の segment は見せない）．`made(t, seq)` は `(e, seq′) < (t, seq)` の item と，`instant(bound) ≤ t` の上限の event だけを流した結果．
- origin は RM-25 の式を i128 の有理数で自分で書く：`ready′ = max(ready, c + ⌈call·num/den⌉ + allowance)`（前の cut があるとき），`origin = ⌈max(e, c + L, ready′ + L) / num⌉ · num`．cut の index は `max(0, ⌈(t − origin)·den/num⌉)`，Stop は delivered を下限に，abort は delivered そのもの（あれば），仮の segment の cut は delivered を見ない（RM-25）．時刻は `origin + ⌈k·num/den⌉`（MR-7）．
- 出力：segment の列（origin，cut，by，bound，上限の event で終わったか），`streaming`，`bound_end`，各 start の e と refuse，`prune(before)` の手渡し（`before` より前の最後の item までを流した所で切れていた segment．T2 が使う）．
- channel のない stream（層 2 の s1）は segment も上限も持たず，e に床もない．

## 2. generator（`crates/ezsdr-radio/tests/generator/mod.rs`）

- `Op::StartRx { at, samples: Option<i64> }` にする．`sequence(seed)` では常に `None` で，`Rng` を呼ぶ順も列も変えない．
- `pub fn bounded(seed) -> Sequence` を足す．`sequence(seed)` の列に，別の `Rng(seed ^ 0xB0_0D)` で StartRx のおよそ半分へ `samples` を付ける．値は 1，2，奇数（3〜9 999），10 000，50 000 から引く．**和の上限**：一つの列の `samples` の和が 100 000（1 MS/s で 100 ms）を越えるなら付けない．これで x3xx の terms で，どの origin と上限の時刻も T0＋0.9 s より前に収まる（ops は T0＋0.52 s まで，start は多くて 16，一つ毎に R＋L＝15 ms：0.52＋0.24＋0.1＝0.86 s．T6 が確かめる）．層 2 と uhd-control の層の HORIZON は T0＋1 s．
- bounded の列の `schedule`（e），`items`（`Kind::Start { bound }`），`staged`（streaming による refuse）は model から取る．上限なしの列は今の計算のまま．`staged` の doc の「`Staging` と `Line::streaming` から離して書く」を保つ（model は timeline を呼ばない）．
- `rx1_sequence_is_unchanged_by_bounds`（層 1）：`sequence(seed)` の 0..1000 の `schedule` と `items` を**数だけ**で hash する（e，seq，receipt／ready，kind を 0〜3，abort）．1a の前の code で一度計算した値と比べる．Debug の文字列は型の変更で変わるので使わない．層 3 の coverage の assert（`rx/differential.rs:163-166`）が依る列を守る．

## 3. 層 1（`crates/ezsdr-radio/tests/timeline.rs`，sub-step 1a）

| test | assertion | 観測 | 捕まえる失敗 | 1a の型だけで |
|---|---|---|---|---|
| T1 `rx1_the_timeline_against_the_reference_model` | `bounded(seed)` と `sequence(seed)` の 0..2000 を，terms は `oracle_terms()`（:901）と x3xx の値，rate は 1 MS/s と 3 MS/s で回す．**予約の順は Provider と同じ**：op は arrival の順，loss の End はその時刻に（それより前に受けた op の後）．loss の後に受けた op は予約しない．**層 1 だけの引き**（`Rng(seed ^ 0xB0_0E)`）：Stop と End の 1/3 に `delivered`（model がその `(e, seq)` で走らせる segment の `[0, min(bound, sample_at(e) + 3 000)]` から），列の 1/4 の終わりに `End { abort: true }`（`Provider::stop(Abort)`），受けた start の 1/5 を後の乱数の時点で refuse（model の `Refuse`）．refuse された有限の start の後の start はそのまま予約する（halt は streaming でないので仮の上限の後に並ぶ）．各予約と各 refuse の後で：(a) `command_instant(line, at, now)` が model の e，(b) `streaming()`，(c) `bound_end()`，(d) `line.plan`（`bound` を含む）と各 segment の `ends_at_bound()`，(e) `made(origin, config, t, MAX)` を各 segment の `instant(bound)−1`，`instant(bound)`，`+1` と乱数 3 点で，いずれも model と等しい．(f) §3.1 の `check()`．**coverage**（bounded の loop で数え，下回れば落とす）：上限で切れた segment ≥ 50，e がちょうど上限の時刻の start ≥ 20，上限の前の Stop で上限が消える ≥ 20，refuse された有限の halt ≥ 10，仮の上限の後に並んだ start ≥ 10，上限の時刻の後の End（loss か abort）≥ 5，delivered つきの abort ≥ 20，`delivered > sample_at(e)` の Stop ≥ 20，e が等しい item の組 ≥ 50，3 MS/s で上限の時刻が切り上がる ≥ 10 | `Line` を model と並べて予約する | 上限の比較の向き，同じ時刻の順，上限が他の segment を切る（B3），先に切られた上限が残る，streaming が上限を見ない，床がない，仮の segment の上限，made の horizon，cut の後の ready，abort と delivered | (d) が「A の cut が Some(n)／None」で，(a) が S5 で落ちる |
| T2 `rx1_a_pruned_bounded_line_plans_as_one_that_keeps_every_item` | 今の `rm_26_a_pruned_line_plans_as_one_that_keeps_every_item`（:267）を `bounded(seed)` でも回す．assertion は今のまま（plan，prefix，by，cut あり，`made` が同値）．bounded の列の `expected_handed` は model の手渡しから作る（refuse された仮の segment の上限を見られるように．Neon M1）．上限なしの列は今の `expected_handed`（:322）のまま | 同じ | prune の後の遅延の上限と `start` の状態 | prune を誤れば prefix の assert |
| T3 `rx1_the_timeline_cases`（数を固定．`rm_26_the_timeline_cases`（:139）の隣） | x3xx の terms，1 MS/s．**S5**：10 ms の Stop，10 ms の A（n＝100 000）→ O_A＝25 ms，c＝125 ms．30 ms に `at`＝40 ms の B → `command_instant`＝125 ms，B.origin＝140 ms．plan は [T0（cut 10 ms），A（cut 100 000，bound Some），B]．B の予約の前は `streaming()` false，`bound_end()`＝125 ms，後は true，None．**S5b′**（v2-2′）：S5 の後に 50 ms の Stop → A の cut 25 000，bound None．B の item の e は 125 ms のまま，B.origin＝125 ms．別の列で 115 ms の Stop → B.origin＝130 ms．ideal（L＝call＝allowance＝0）では A＝[10, 110)，B の e＝origin＝110 ms で Stop の前後とも同じ．どれも origin ≥ e．**S5b と Astra F2**：A（n＝1 000 000），200 ms の Stop，300 ms の B → A は 200 ms で切れ，B.origin＝310 ms，A の古い上限の時刻は何も切らない．1 200 ms の Stop が B を切る．**丸めと同じ時刻**（Neon B1）：A（n＝2，origin O）に O＋1 500 tick の Stop → cut 2，bound None，`ends_at_bound()` false．O＋2 000 tick（＝`instant(2)`）の Stop → 何もしない，cut 2，bound Some(2)，`ends_at_bound()` true．e がちょうど `instant(2)` の start は A の後に RM-25 の origin で始まる．**S5d**：T0 の間は `streaming()` true．**M2**：Stop の後の上限なしの start の間は true．**S17**：n＝1，2，4 999 で cut＝n，`ends_at_bound()` true．**M3**：C の e は B の上限の時刻．**M4**：有限の A を refuse → `streaming()` false，`bound_end()` は仮の上限の時刻，A は plan にない．halt の間の start は仮の cut から RM-25 の origin．**End**：上限の時刻＋1 ms の End は何も切らない．上限の前の End は End で切り，bound None．**X1**：`bound = i64::MAX` の `book` は `Err(Overflow)` で，items，plan，`streaming()` は変わらない．**R1**：3 MS/s で `instant(1)`，`instant(2)` が origin＋334，＋667 ns（切り上げ） | `plan`，`Line` | 各規則の境界（mutation の filter に使う） | 各 assert |
| T4 `rx1_the_staging_oracle_agrees_with_staging_when_bounded` | 今の `rm_26_the_staging_oracle_agrees_with_staging`（:950）を `bounded(seed)` でも回す．`staged()` の streaming は model から．S5c（有限の間の cold は受ける）を含める | `Staging::set`／`start` に `Line::streaming` を渡す | cold の値が有限の間に refuse される | streaming が true のままで S5c の値が refuse される |
| T5 `rx1_start_rx_samples_parses_one_int_of_at_least_1` | `{}`→`Ok(None)`．`1`，`i64::MAX`→`Some`（parser は通す．X1 は timeline が落とす）．`0`，`-1`，`Bool`，`Num(5.0)`，`Str`→`RM-12: start_rx radio.rx.samples must be an Int of at least 1`．`{radio.now}`→`RM-12: start_rx takes no param radio.now`．`{samples: 0, radio.now}`→知らない鍵の文（鍵が先） | 返り値 | 1 以上の境，型，順 | 関数がない（compile） |
| T6 `rx1_bounded_sequences_end_before_the_horizon` | `bounded(seed)` の 0..2000 を x3xx の terms，1 MS/s で model に流し，plan のどの origin と上限の時刻も T0＋0.9 s より前．`rx1_sequence_is_unchanged_by_bounds`（§2）もここに置く | model の plan | 層 2 と uhd-control の層で，上限が HORIZON を越えて期待と実際が食い違う（Neon B3(3)） | 通る（generator の約束を固定する test） |

### 3.1 `check()`（`timeline.rs:435`）に足す不変条件

上限つきの segment（`bound` が Some）の cut は None か `Some(bound)`．plan の走る上限つきの segment は `Some(bound)`．`cut ≤ bound`（Neon m1 の clamp の代わり）．

## 4. Mock の rig（`crates/ezsdr-mock-radio/tests/mock_radio.rs` の Harness，ideal と x3xx，sub-step 1c）

step は `auth.next_due()` の時刻だけで進める（MA-30 の loop．`mock_channel.rs:414` の `run_to` の形）．こうすれば起きる時刻の欠けが見える．

| test | 列 | assertion | 捕まえる失敗 | 1c の前で |
|---|---|---|---|---|
| M1 `rx1_mr_a_bounded_start_ends_at_its_bound` | S17（n＝1，2，4 999） | block の合計が n で，最後の block が n で終わる．`sample_clock_records` の `ended_at` と `segments` の行の `ended_at` が `instant(n)`．`stats.rx_stops_applied` が一つ増える．refuse なし．`instant(n)−1` まで進めた時点では clock は終わっていない．次の start（at なし）は Stop なしで受ける | 上限を予約しない，起きる時刻がない（clock が終わらない），settle が早すぎる | `MR-29: Action `command` is not supported by MockRadio` で refuse |
| M2 `rx1_mr_a_start_during_a_bounded_segment_queues_behind_it` | S5，S5b，S5b′，S5c，M1，M3（T3 の数．x3xx と ideal） | clock の origin と `ended_at` が T3 と同じ数．ideal では B.origin＝`instant(A, n)`（同じ step で A の settle と B の始まり）．S5c：A の行と block は値の前のまま，B の snapshot が新しい値を持つ（`rx_settings` か applied の行） | streaming の誤り，床，origin の計算し直し，cold | S5 の B が refuse |
| M3 `rx1_mr_start_rx_params_are_refused_by_rm_12` | `samples`＝0，Bool，`{radio.now}`，`{samples: 0, radio.now}`，悪い `at`（変換できない時刻）と `samples`＝0（X2），`i64::MAX`（X1），S5d | `COMMAND_REJECTED` の kind は `command`，Action の id，理由は `MR-29: RM-12: …`（X2 も），`MR-29: RM-21: …`（S5d），`RM-25: …`（X1）．line，clock，`snapshots` は変わらない．`mr_29_start_rx_is_the_one_command`（:3915）の第三の start の理由も assert する | 文，順，line の変化，snapshot の残り | 文が `MR-29: Action …` |
| M4 `rx1_mr_a_fault_inside_a_bounded_segment` | G1：overrun の gap が上限をまたぐ（`kg > n`）．G2：fault がちょうど `instant(n)`．一つの stream の列と，s1 が走る layout の列．G3：上限の前の最後の block で `Full` link（`mr_19_a_full_link_discards_and_the_next_block_carries_the_gap`（:2601）の形），その後に B | G1：上限で切れ，`RX_OVERFLOW` の tail は `lost = n − kf`，clock は `instant(n)` で終わる（`next > cut` でも起きる）．G2（一つの stream）：fault の行が一つで `applied: false, lost: 0`，`RX_OVERFLOW` はない（MR-20）．G2（s1 が走る）：fault は s1 に当たる（`applied: true`）．G3：捨てた数，`LINK_BACKPRESSURE` 一つ，捨てた分の `RX_OVERFLOW` はない，上限の後に block はない，B の最初の block は flags なし | `made` の horizon の誤り，起きる条件の `==`，fault の選び方 | refuse |
| M5 `rx1_mr_the_run_ends_inside_a_bounded_segment` | E1，E2，E3（上限の時刻の後の abort），E4（予約だけの B） | E1／E2 の cut は RM-16 のとおり．E3 の clock は `instant(n)` のまま，`rx_stops_applied` は上限の一つだけ．E4 の B は clock も行もない | End と上限の順 | refuse |
| M6 `rx1_mr_two_streams_and_two_channels` | C2，C3（layout の 2 stream と 2 channel） | 2 channel の block は両方の channel が n で終わる．s0 の上限が s1 の clock を切らない．device の Stop は両方を切る | stream の取り違え | refuse |

## 5. uhd-rx と uhd-control の rig（`provider/rx.rs` の unit rig，`provider/control.rs` の test，`tests/fake.rs`．sub-step 1b）

plan は手で書かず，`book`（rx.rs:1056）で Stop と `Kind::Start { bound }` を予約して作る（`bound` を本物の道で通すため）．`book` は e をそのまま使うので，上限の後ろの start の e は `timeline::command_instant` で求めて渡す．refuse の id が要る所は `book_start_of`（:1063）．基本の列：`rx(&core, 1)`，Stop を 10 ms，有限の start を 15 ms → O＝25 ms（`ur_25_a_refused_segment_is_booked_by_uhd_rx`（:5249）と同じ数．test は plan から O を読んで 25 ms を assert する），T0 の samples を 10 000 まで届けて `rx.begin()`．

| test | 列 | assertion | 捕まえる失敗 | 1b の前で |
|---|---|---|---|---|
| U1 `rx1_ur_17_a_bounded_segment_delivers_to_an_odd_cut` | S17（n＝4 999．samples を 4 000，1 000 の二つ） | 届いた合計 4 999．どの block も 4 999 を越えない．clock の終わりは `instant(4 999)`．最後の `rx_recv` の要求長は 999（`device.calls()`）．時刻なしの `rx_stop` が一つで，`rx_stops_applied` 1 | chain に上限の cut が入らない | 通る（uhd-rx は plan の cut を読むだけ）．brief §2 の「変えない所」を固定する |
| U2 `rx1_ur_17_a_late_bounded_start_restarts_and_keeps_its_bound` | S17b：n＝20 001，`instant(n)`＝45.001 ms．`LateCommand` を now＝26 ms に | **前提**：`LateCommand` の前に `rx_chain[0].cut() == Some(instant(n))` と `O < T1 < instant(n)` を assert する．`LATE_COMMAND` が一つで，requested は O，applied は T1＝36 ms（`lattice(now＋L)` を test が自分で計算）．timing の `rx_restart` があり `rx_stop_late` はない．`rx_start` は [0，O，T1]．restart の後に `samples(T1, …)` を渡すと，最初の block は `GAP_BEFORE` で `lost`＝i1＝(T1−O)/200＝11 000（除数は 1 sample の tick）．plan の cut は 20 001 のまま．**境の三行**：now＝35.000 ms → T1＝45.000 ms（`instant(n−1)`）で restart，i1＝20 000，1 sample だけ届いて終わる．now＝35.001 ms → T1＝`instant(n)` で restart しない（U3 の形）．now＝35.002 ms → restart しない | 自分の上限を保留の cut と見る，`>=` と `>` | rx.rs:589 で stop-late になり `LATE_COMMAND` が 0 |
| U3 `rx1_ur_17_a_late_bounded_start_past_its_bound_makes_no_restart` | S17c：n＝2，now＝26 ms | `LATE_COMMAND` が一つ（applied＝T1）．`rx_start` は [0，O] だけ．block も `RX_OVERFLOW` もない．timing の `rx_stop_late` が一つ（cut＝`instant(2)`），`stats.rx_stops_late`＝1．B の SampleClock は登録されない（`clocks(&core)` に B がない）．`segments` の行（`segment_rows_of`）に B があり `ended_at`＝`instant(2)`．stream は終わり（`rx.stream` が None） | T1 ≥ 上限でも restart する | stop-late になり `LATE_COMMAND` が 0 |
| U4 `rx1_ur_17_a_pending_end_makes_a_late_bounded_start_stop_late` | S17d の五行．(a) n＝20 001，最後の `poll` の後に 25.5 ms の Stop を予約し（`follow` を呼ばない），`LateCommand`．(b) n＝2，O＋300 tick（`instant(1)` と `instant(2)` の間）の Stop．(c) n＝2，ちょうど `instant(2)` の Stop．(d) n＝2，`Provider::stop` のとおり `streams.stop = Some((at, Orderly))` と `streams.end(core, at, false, false)` を at＝O＋1 ms（≥ `instant(2)`）に置き（mod.rs:943-944 と `ur_26_a_reached_stop_cut_…`（:6398）の形），Shutdown は送らない．(e) n＝20 001，同じく at＝25.5 ms | (a)，(b)，(d)，(e)：`LATE_COMMAND` 0，`rx_stop_late` 一つ，`rx_start` は [0，O]．(a) の `rx_stop_late` の cut は Stop の cut（`instant(500)`．refresh の後）で，上限の時刻ではない．(b) は plan の segment の `ends_at_bound()` が false．(c)：上限が先なので S17c（`LATE_COMMAND` 一つ，restart なし） | 除外が広すぎる（丸まった Stop，予約済みの Run の終わり），古い cut を書く，同じ時刻の順 | (a)〜(e) は通る．(c) は `LATE_COMMAND` 0 で落ちる |
| U5 `rx1_ur_26_an_abort_cuts_an_unstarted_bounded_segment_at_sample_0` | E4：n＝20 001 の B を予約し，uhd-rx に始めさせない．B の origin を過ぎた 30 ms に `Kind::End { abort: true }` を `Streams::book` する（`ur_26_an_end_takes_delivered_only_from_the_segment_it_cuts`（:4084）の形） | 前提：abort の前の plan で B の cut が `Some(20 001)`．abort の後，B は plan になく（sample 0），`segments` の行もない | core.rs:643 の前置きで B が落ちる | B の cut > 0 で行が出る |
| U6 `rx1_ur_26_start_rx_takes_radio_rx_samples`（`control.rs` の unit） | S17，S5，S5d，refuse，X1，X2 | Stop の後の `start_rx(samples=n)` で line の item は `Kind::Start { bound: Some(n) }`，configs も保たれる．`samples=0` は `UR-26: RM-12: …at least 1`．`{radio.now}` は `UR-26: RM-12: start_rx takes no param radio.now`．X2 も `UR-26: RM-12: …`．X1 は `RM-25: …`，kind `command`，Action の id，`configs` に seq がない．どれも line は変わらない．T0 の間の有限の start は `UR-26: RM-21:`．A の間の B は受けて，e＝A の上限の時刻 | parse と予約の配線，順 | `UR-26: not supported by this Provider` |
| U7 既存の `ur_26_an_unserved_command_is_refused_under_its_own_action_name`（fake.rs:8505） | target が `usrp` | 文は今のまま通る．comment の「`start_rx` with a parameter is none」を「`start_rx` on the device node」に直す | 確かめの順（target が先） | 通る |
| U8 `rx1_ur_26_an_abort_after_the_bound_ends_as_after_a_stop` | E3．abort は `streams.stop` と `streams.end` を置いて `command(Shutdown(Abort))`（:6398 の形）．(i) n＝6 000 の B（`instant(6 000)`＝31 ms），B の samples を 1 000 まで届け，`Overflow { out_of_sequence: true }` を報告させ，32 ms に abort．(ii) n＝1 000 の B（`instant(1 000)`＝26 ms），300 まで届け，報告なしで 27 ms に abort．(iii) F6：(ii) に，B の後ろに C（上限なし）を予約し（e は `command_instant` で 26 ms，origin＝41 ms），C を始めさせずに 42 ms に abort | (i)：届くのは 1 000 まで，tail は一つ（Sequence，lost 5 000），clock は `instant(6 000)` で終わり，`rx_stop` の行の at も同じ（:6398 の Stop を上限に置き換えた形）．(ii)：clock は `instant(300)` で終わり，tail なし（:6460 の (i) の形）．(iii)：B は (ii) と同じに終わり，C は plan にも行にもない（sample 0）．B の delivered は C に使われない | abort の床と予定の cut の分かれ目（rx.rs:294-304，366-369，891-899） | 予約が有限にならない（1b の前は control が params を受けないが，`book` で予約するので，振る舞いを固定する test） |
| U9 `rx1_ur_17_a_full_link_at_the_bound_discards_and_the_next_segment_starts_clean` | G3：`ur_17_a_full_block_link_discards_and_the_next_block_carries_the_gap`（:1951）の形で，上限の前の最後の block を `Full` にし，その後に B | 捨てた数，`LINK_BACKPRESSURE` 一つ，捨てた分の `RX_OVERFLOW` はない，上限の後に block はない，clock は `instant(n)` で終わる，B の最初の block は flags なし | 捨てた分が device の loss や次の segment の gap になる（rx.rs:411-425） | 振る舞いを固定する test |
| U10 `rx1_ur_25_a_refused_bounded_start_halts_to_its_bound` | M4：`WrongRate` の Fake（:5249 の形），Stop 10 ms，A（n＝20 000）を `book_start_of` で 15 ms，`rx.begin()` で A が refuse される．30 ms に B（上限なし）を，e を `timeline::command_instant(line, None, ms(30))` で求めて予約（`book` は e をそのまま使い床を付けないので） | A は refuse された印を持ち，plan にない．`COMMAND_REJECTED` は A の Action の id．B の e＝45 ms（A の仮の上限），B.origin＝60 ms（plan から読み，45＋R＋L を assert）．`rx.begin()` で B が始まり，`rx_start` は [0，60 ms]．行は [null，B の seq] | 仮の上限の halt，halt の間の予約，UR-37 | 振る舞いを固定する test（1b の前でも `book` で通る．1a の timeline の規則を owner の道で確かめる） |

## 6. 乱数の層（sub-step 1d）

どの層も，bounded の列は今の test 関数の中の二つ目の loop（`bounded(seed)` の 0..300）として回し，test の名前を増やさない．今の `sequence(seed)` の loop と coverage の assert はそのまま．

### 6.1 層 2：Mock（`rm_26_the_timeline_against_mockradio`，Mock `tests/timeline.rs:227`）
- `LayoutOp::StartRx { stream, at, samples }` にし，Mock に送る Action（:593）に `radio.rx.samples` を入れる．
- 期待の line の予約の e と refuse は，s0 は model から，s1（channel なし）は床なしで取る（model が同じに出す）．`layout_schedule`（:123）の e も同じ．
- 期待の作り方（`expect()`，:301）は変えない．上限の時刻が HORIZON を越えないことは generator が約束し（T6），この層でも層 3 の「the sequence reaches past the horizon」（`rx/differential.rs:424-425`）と同じ確かめを置く．
- coverage：上限で切れた segment ≥ 30，上限の後に並んだ start ≥ 10，有限の segment の中の fault ≥ 10．
- 捕まえる：Mock の配線（上限の予約，settle の時刻，fault が当たるか，tail，行）が timeline と違うこと．1c の前は Mock が params を refuse するので，`rejected` の数で落ちる．

### 6.2 uhd-control の層（`rm_26_the_timeline_against_uhd_control`，`provider/control/differential.rs`．Neon B3，Astra M5）
- `Op::StartRx { at, samples }` を本物の Action にし（:196），`params` に `radio.rx.samples` を入れる．
- 期待（`expect()`）は今のとおり `plan(&rx.stream, &sequence.items(&rx))` と `staged()`．bounded の列では generator が model から items と refuse を出す．
- idealized owner が上限の cut で clock を終えるので，HORIZON（T0＋1 s）の前に終わることを確かめる（6.1 と同じ確かめ）．
- coverage：上限で切れた segment ≥ 30，上限の後に並んだ start ≥ 10，streaming による有限の start の refuse ≥ 10．
- 捕まえる：uhd-control の parse，床，refuse，予約の誤り（層 3 は oracle の items を直接入れるので見えない：`rx/differential.rs:1190-1219`）．

### 6.3 層 3：uhd-rx（`rm_26_the_timeline_against_uhd_rx`，`provider/rx/differential.rs:126`）
- `Ev::Book` の item に bound を入れる．期待の plan は bounded の列の items（model の e）で作る．assertion は今のまま．役は owner の実行の差分に限る（control の差分は 6.2）．
- coverage：上限で切れた segment ≥ 30，上限の後に並んだ start ≥ 10，abort と上限 ≥ 3，有限の segment の中の overrun ≥ 10．
- 時間：今の 1 000 seed に 300 を足す（約 3 割増し）．重ければ `rdev.py` で回す．

## 7. Mock ↔ uhd-rx（Fake）の parity（`crates/ezsdr-acceptance/tests/parity.rs`，sub-step 1d）

層 2，uhd-control の層，層 3 が同じ列で同じ timeline に等しいこと（推移）に加えて，Manifest と event を直接比べる．

**helper を二つ足す**（Astra M4．今の `segment_rows`（:876），`clock_end_samples`（:1502），`assert_fault_rows`（:1134）は変えない）：
- `rx_clock(records, node, origin) -> (ratio, origin, end)`：node と origin で SampleClock を選び，root の tick で返す．sample への換算は呼ぶ側が ratio で行う（`rx_two` の s0 は 2 MS/s：:1947-1954）．
- `segment_end(instance, namespace, t0, stream, origin) -> Option<i64>`：`segments` の行を stream と origin（T0 から）で選び，`ended_at` を T0 からの tick で返す．
- tail は両 Provider の `RX_OVERFLOW` を直接読む（`overflow_output`（:1532）の形を Mock と UHD の両方に使う）．

| test | 列 | assertion（Mock と UHD で等しい） | 1d の前で |
|---|---|---|---|
| P1 `vh_8_a_bounded_start_ends_alike_on_both_providers` | S17（n＝4 999）．1 MS/s の rx/s0 の pair（`rx_fault_pair_at(&[], vec![], BTreeMap::new(), 1e6)` の形），10 ms に Stop，`start_rx(samples=4 999)` | 二つ目の segment の origin（T0 から．x3xx の terms なら 25 ms），`segment_end`＝origin＋4 999 sample，`rx_clock` の終わり，`shape(blocks)` の最後が 4 999 で終わる，`stat(.., "rx_stops_applied")` | 両方で refuse |
| P2 `vh_8_a_start_queued_behind_a_bound_is_alike` | S5，S5b′（50 ms の Stop），S5c（A の間の frequency） | 各 T0 からの B の e と origin（x3xx の terms なら S5 は 140 ms，S5b′ は 125 ms．rig の terms から計算して assert），行，clock の数．S5c：B の configure が新しい値を持ち（Mock は start の値，UHD は applied の行），A の分は持たない | 両方で refuse |
| P3 `vh_8_an_overrun_across_a_bound_tails_alike` | G1：有限の segment の中に overrun を置き，gap が上限をまたぐ．Mock は `rx_overflow` を tick で，Fake は `FakeFault::Overflow(Duration)` を装置の時刻で置く（device.rs:365，UR-33） | 両方の `RX_OVERFLOW` の数（一つ），cause，`lost`（n−kf），時刻（clock の上の index） | 両方で refuse |
| P4 `vh_8_a_bounded_start_is_refused_alike` | S5d，`samples=0`，`{radio.now}`，X2（悪い `at` と `samples=0`），X1（`i64::MAX`）．Action の送り方は `vh_8_a_channel_less_stream_is_the_same_on_both`（:789）の形，理由は `rejected_reasons`（:856） | 理由の `RM-12: …`／`RM-21: …` から後が同じ（前置き `MR-29: `／`UR-26: ` だけが違う）．X1 は前置きもなく `RM-25: …` が同じ．kind はどれも `command` | 文が違う（`MR-29: Action …` と `UR-26: not supported …`） |
| P5 `vh_8_bounded_streams_and_channels_are_alike` | C2：2 channel の rx/s0 に `start_rx(samples=4 999)`．C3：`rx_two`（s0 は 2 MS/s，s1 は 1 MS/s）で s0 を Stop して有限の start，s1 は上限なし，その後 device の Stop | C2：両方の channel の block が 4 999 で終わり，`rx_clock` の終わりが同じ．C3：s0 の有限の segment は上限で終わり，s1 の clock はその時刻で終わらない．device の Stop が両方を切る（`rx_clock` で stream ごとに） | 両方で refuse |

S17b〜S17d と E3 は UHD だけで確かめる（Mock は start を逃さず，上限の時刻に終わっている）．T0 の lattice は今の rig の 200 tick（1，2，4 MS/s）で，sample の数で決めた終わりは両方の格子で同じ sample になる．

## 8. 変わる既存の test

- `Kind::Start` → `Kind::Start { bound: None }`，`== Kind::Start` → `matches!`，`Segment { .. }` と `Item { .. }` に `bound: None`（brief §2 #4）．assertion は変えない（上限なしの振る舞いは同じ）．
- `Op::StartRx { at }` の網羅の pattern（brief §2 #5）．
- 旧鍵名の comment と `expect` の文（brief §2 #6）．
- `mr_29_start_rx_is_the_one_command`：第三の refuse の理由を足す（M3）．
- `ur_26_an_unserved_command_is_refused_under_its_own_action_name`：comment だけ（U7）．
- `check()`（timeline.rs:435）：§3.1．`expected_handed`（:322）：bounded の列は model から（T2）．
- spec の *Test:* 行に新しい test の名前を足す（brief §9 の段で．`rules.py`）．

## 9. mutation の行

### 9.1 新しい行（`RX1-n`．anchor はちょうど一度，`remote_mutate.py` で回す．行の名前は規則 ID を持つ）

| id | 段 | crate／test_bin | file | 変える（old → new の要旨） | filter |
|---|---|---|---|---|---|
| RX1-1 | 1a | ezsdr-radio／timeline | timeline.rs | replay の上限の比較 `<=` → `<` | `rx1_the_timeline_cases`（同じ時刻の Stop と start） |
| RX1-2 | 1a | 同 | timeline.rs | replay の上限で切る呼び出しを消す | `rx1_the_timeline_against_the_reference_model` |
| RX1-3 | 1a | 同 | timeline.rs | `streaming` の「上限なし」の条件を消す | `rx1_the_timeline_cases` |
| RX1-4 | 1a | 同 | timeline.rs | `command_instant` の `.max(bound_end)` を消す | `rx1_the_timeline_cases`（S5） |
| RX1-5 | 1a | 同 | timeline.rs | 上限の cut で `previous` を置かない | `rx1_the_timeline_cases`（S5 の 140 ms） |
| RX1-6 | 1a | 同 | timeline.rs | 仮の segment の上限の cut を plan に入れる | `rx1_the_timeline_cases`（M4） |
| RX1-7 | 1a | 同 | timeline.rs | `made` の horizon `instant(bound) <= t` → `true` | `rx1_the_timeline_against_the_reference_model` |
| RX1-8 | 1a | 同 | timeline.rs | `begin` で上限の時刻を計算しない（overflow を見逃す） | `rx1_the_timeline_cases`（X1） |
| RX1-19 | 1a | 同 | timeline.rs | `State::cut` で `bound = None` にしない | `rx1_the_timeline_cases`（丸まる Stop） |
| RX1-18（sanity） | 1a | 同 | timeline.rs | `begin` の lead を消す | `rx1_the_timeline_against_the_reference_model`（model が origin を比べることの確かめ） |
| RX1-9 | 1a | ezsdr-radio／lib の test | lib.rs | `n >= 1` → `n >= 0` | `rx1_start_rx_samples_parses_one_int_of_at_least_1` |
| RX1-10 | 1a | 同 | lib.rs | 知らない鍵の確かめを消す | 同 |
| RX1-13 | 1b | ezsdr-radio-uhd／lib | control.rs | 予約の `bound` を `None` に | `rx1_ur_26_start_rx_takes_radio_rx_samples` |
| RX1-14 | 1b | 同 | rx.rs | 述語の `ends_at_bound()` を `false` に（いつも stop-late） | `rx1_ur_17_a_late_bounded_start_restarts_and_keeps_its_bound` |
| RX1-14b | 1b | 同 | rx.rs | `LateCommand` の arm の `refresh_intent` を消す | `rx1_ur_17_a_pending_end_makes_a_late_bounded_start_stop_late`（(a) の cut） |
| RX1-15 | 1b | 同 | rx.rs | `restart >= bound_end` → `>` | `rx1_ur_17_a_late_bounded_start_restarts_and_keeps_its_bound`（境 T1＝`instant(n)`） |
| RX1-16 | 1b | 同 | rx.rs | 述語の `streams.stop.is_none()` → `true` | `rx1_ur_17_a_pending_end_makes_a_late_bounded_start_stop_late`（(d)：`ends_at_bound()` は真のまま） |
| RX1-17 | 1b | 同 | core.rs | abort の確かめに `segment.cut.is_none() &&` を戻す | `rx1_ur_26_an_abort_cuts_an_unstarted_bounded_segment_at_sample_0` |
| RX1-11 | 1c | ezsdr-mock-radio／mock_radio | lib.rs | 予約の `bound` を `None` に | `rx1_mr_a_bounded_start_ends_at_its_bound` |
| RX1-12 | 1c | 同 | lib.rs | cut の時刻に起きる所を消す | 同（clock が終わらない） |
| RX1-12b | 1c | 同 | lib.rs | 起きる条件 `rx.next >= cut` → `rx.next == cut` | `rx1_mr_a_fault_inside_a_bounded_segment`（G1：`next > cut`） |

### 9.2 既存の行の anchor（その段で直す．old／new の意味を保つ．`rules.py --base <段の始まり>` が 0 件）

| 段 | 行 | 今の anchor の場所 | 直す理由 |
|---|---|---|---|
| 1a | P357，I145-21 | control.rs:554 の `kind: Kind::Start }` | `Kind::Start { bound: None }` |
| 1a | N47S3-20，N47S3-38，N47S3-39 | core.rs:650 の `item.kind == Kind::Start` | `matches!` |
| 1a | P469，N47S3-41，N47S3-09 | timeline.rs:260-261 の `streaming` | 上限の条件を足す |
| 1a（変わるなら） | P1068，P1069，J06b（`finish` 475-481），J01，P1056，P1058，I150-5，P1064（`cut` 493-502），P93，N-05（`replay` 462-464），J06，N-01（`begin` 529），T38〜T40（`command_instant` 276） | 実装が同じ行を変えたときだけ．T38〜T40 は `.max(bound_end)` を後ろに足せば anchor の文字列はそのまま残る | — |
| 1b | P357，I145-21（もう一度） | control.rs の予約の行 | `{ bound: None }` → `{ bound }` |
| 1b | P1269 | rx.rs:589 の `LateCommand` の guard | 述語が変わる．new は今の意味（「cut を持つ遅れた命令でも restart しない」を壊す）を保つ |
| 1b | I145-26 | core.rs:643 | `segment.cut.is_none() && ` を消す．I145-30（`Some(segment.origin) != started &&`）の文字列は残る |
| 1c | なし（N47S3-18，-35，-42，-43 の行は変えない見込み） | Mock lib.rs:2021-2031 | 変えたら直す |

## 10. gate

- 各 sub-step：`cargo fmt --all`，`cargo test --workspace --no-run`，その段の test，`python3 plan/maintenance/tools/rules.py --base <段の始まり>` が 0 件．
- `cargo test -p ezsdr-radio --test timeline`．
- `cargo test -p ezsdr-mock-radio --test timeline --test mock_radio`．
- `cargo test -p ezsdr-radio-uhd --lib`（rx，control，両方の differential）と `--test fake`．
- `cargo test -p ezsdr-acceptance --test parity`．
- `cargo test --workspace`（重いものは `rdev.py`）．
- `PYTHONDONTWRITEBYTECODE=1` で Python の test（変わらないことの確かめ）．
- `remote_mutate.py` で RX1 の行と §9.2 で直した行，既存の J（timeline）の行，`rm_26`／`ur_17` を filter に持つ行を回す．step 6 で `remote_mutate.py all`．
- 最後に `gate.py --mutation all --base <step start>`．
- hardware test は回さない（brief §7）．

## 再確認（Opus＋Neon，2026-12-18）で足した行（上の本文より優先）

- **U4 (a′)**：上限**なし**の segment で，`rx_recv` 中に Stop を予約してから `LateCommand` → stop-late（restart の呼び出し 0，`rx_stops_late` 1）．上限なしで Stop のない `LateCommand` は今どおり missed start（既存の UR-17 の test が green のまま）．
- **U5 (b)**：E4 の後半．n＝2 の B を予約し，uhd-rx に始めさせず，`instant(2)` を過ぎてから `Kind::End { abort: true }`．期待：segments の行が一つ（`ended_at`＝`instant(2)`），clock は登録されない．(a)（origin 後・上限前）は今の U5 のとおり行なし．Mock 側の test はない（§6 の違い）．
- **U3・U10 の観測（Neon m4）**：`segment_rows_of` は `ended_at` を返さず，prune されていない末尾の segment は記録されていない．`lock(&core.streams).record(&core)` を呼んでから `lock(&core.rec).segments` の `ended_at`（U3）と行の一覧（U10）を見る．
- **§6.1 Mock 層 2（Neon m2）**：`mock-radio/tests/timeline.rs:109,309` の s0 の `rx_terms` を `Channels::first(1)` に（s1 は `Channels::first(0)` のまま）．でないと `RefLine` が空の channel で segment を作らず 1d で L2 が落ちる．
- **T1（Neon m3）**：item の `bound` と生成された cut を比べ `cut <= bound` を assert（`check()` は `bound` を消した後の segment しか見えないため）．
