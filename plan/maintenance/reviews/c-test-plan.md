# C の test plan：RF 前段（C2）— v3

- brief：同じ dir の `brief.md`（v2．略号，行番号の土台 `main` `984ad397`〈＝ `work/u` の `3cfb077f`〉，sub-step C-1〜C-4 は brief §8 の切り直した形）．v1 は `test-plan.v1.md`，v2 は `test-plan.v2.md`（v3 の変更は brief の末尾）．
- 書いた人：Opus（読むだけ），2026-12-20．どの test も走らせていない．
- **規律**：
  - 期待の値は brief §3 の式と手計算から書く．B 木（実装の後）の出力を写して golden にしない（S1b の処分）．**例外は「今と同じ」を縛る pin で，値は A 木（その sub-step の前の木）で同じ本体を走らせて取る**（H1a）．
  - 乱数の test は「生成器が本当に変えている」ことを assert する（seed を無視しても通る test を作らない．U-K3）．
  - 「二度呼ばない」は**読む radio ごと**の数で assert する．
  - 保持の test は「この Run で本当に捨てた」「双子は本当に何も捨てていない」「marker を本当に聞いた」を assert する（どちらも捨てる・どちらも聞かない実装で通る test を作らない）．
  - pin は mutation 行で殺せることを示す（殺せない pin は書かない）．どの test も assert，捕まえる故障，失敗を先に示す方法（red の行か mutation 行）を持つ．
  - temp は `/tmp`（tmpfs）．`python/tests` の server は木ごとに別の `CARGO_TARGET_DIR` で build する（S1b の処分）．
  - mutant は `remote_mutate.py` だけ（orchestrator）．DeepSeek（C-1）は `/tmp` の写し（`.git`，`.cargo` を消す）で新しい行の compile と kill を確かめる．Sonnet（C-2〜C-4）は red を示すだけで mutant を当てない（Neon m3）．

## 0. 種類と A／B 木

- **red**：A 木で claimed の assert が落ちる．implementer は落ちる行を引いて報告する．
- **compile**：A 木では compile しない（新しい API）．red の代わりに，B 木で表に名を書いた mutation 行が claimed の assert で落ちることを示す．
- **mutant**：A 木では claimed の assert より前で落ちる（配線がまだない）．B 木で表に名を書いた mutation 行が claimed の assert で落ちることを示す．
- **pin**：A 木と B 木の両方で通る．表に名を書いた mutation 行で落ちる．

| sub-step | A 木 | B 木 | 環境から見えること |
|---|---|---|---|
| C-1 | `main` `984ad397` | `mix`，`draw`，`FrontEndContext`，`radiated(…, back)`，`field` の `Result` と MR-45 の写し | 変わらない |
| C-2 | C-1 | trait と型，`Make::FrontEnd`，`check` の RF 前段版，段の側の種類の拒否，`--list-stages` の種類，Medium の front end の道，latch，`hear`，`horizon` | 段の場所の RF 前段は CH-13．`frontend` は今の unknown field |
| C-3 | C-2 | reader の `frontend`，Mock の配線，保持，印，`STAGE_FAILED` | `frontend` が効く |
| C-4 | C-3 | 例，文書，Python | 例が使える |

## 1. 参照の模型（実装と独立に書く．v1 の R1〜R4 を「模型」と改名した：§2.3 の test 名 R1〜R9 と混ざらないように）

- **模型1 忘れない双子**：同じ Run に受信だけの radio Z を足し，X のすべての送信 channel から Z へ coupling を書く（**前提：X のすべての送信 channel が送信 stream にある**．ない channel への coupling は X に RF 前段があるので MR-44 (a) で拒まれる．Neon M3）．Z は prepare（join）だけして step しない．`release_and_retire` は `started` でなければ何もしない（VERIFIED `M/lib.rs:3083`）ので Z の floor は `Unknown`．**双子の Run で assert すること**（Astra M3）：X のどの channel も `medium.horizon(X, c) == Floor::Unknown`（毎 round），投入した segment の数（`retained().segments`）が投入した burst の数と同じ，未 fold の timeline の変更の数（`tx_changes`）が入れた tune の数と同じ．双子と本番で読む radio Y の受信の bit が同じ，本番の `retained()` が双子より小さい round が一つ以上，Y が marker（RF 前段が窓の底から読む非零の値）を非零で聞いた sample が一つ以上．雑音は off．
- **模型2 手計算の field**：ideal（整数の比），`Probe` という RF 前段が `(port, rf.at(), rf.tx(c, k) の値)` を記録する．期待は brief §3 #2，#3 の label の式を test の中で整数で書いたもの（`m = ⌊(x − o)/T⌋`，`label = ⌊(s_m − o_c)/T_c⌋ − D_c − k`）．
- **模型3 隠れた順の状態**：`AtomicU64` の呼び出し回数を出力に混ぜる RF 前段．正直な RF 前段（同じ式で回数を混ぜない）．偽の memo（`receive` の memo を周波数なしで鍵にする）．
- **模型4 乱な列の差分**：SimRng で burst の予定（channel，開始，長さ，repeat か，**repeat の switch の繰り返し**），tune の変わり目（**前の burst の終わりの後に置き，`rejected == 0` と `tx_changes` が fold で減ることを assert**：S1a #3 の空振りを避ける．Neon M3），W ∈ {0, 1, 3, 17}，送信 channel の比（違う周期を二つ以上），読む round の列を作り，模型1 の双子と bit で比べる．RF 前段は窓の底を読む：`radiate` は X のどの channel も `rf.tx(c, W)` と `rf.tx(c, 0)` を足し，`receive` は `hear(own, W)` と `hear(own, 0)` を足す．seed 100 個．生成器が効いていることを「seed ごとの予定が 100 個とも違う」「捨てた seed が 50 個以上」で assert．

## 2. test

### 2.1 C-1（`draw`，`back`，`field` の `Result`）

| 名 | 種類 | 何を | assert | 捕まえる故障（先に示す方法） |
|---|---|---|---|---|
| `se_06_draw_is_the_n_th_value_of_its_stream` | compile | `draw(key, n)` | seed {0, 0xDEADBEEF}，radio {`radio`，`b`}，n ∈ {0, 1, 2, 999} で `FrontEndContext::new(seed, radio, 2, 2).key` の `draw` と `SimRng::new(seed, "sim.frontend/<radio>")` の n+1 回目の `next_u64` が一致．二つの radio の `draw(key, 0)` は違う．**`n = u64::MAX`** で panic せず（debug の溢れなし）`draw(key, u64::MAX) == draw(key.wrapping_sub(γ), 0)`（列の 2^64 番目）．`ezsdr_sim::draw` で呼ぶ（re-export） | `n + 1` を `n`（C-21），名の綴り，`mix` の二重化，`n + 1` の溢れ（C-22） |
| `ch_08_back_reads_an_older_label`（`M/channel.rs` の unit） | compile | `TxShared::radiated(c, at, back)` | 一つの burst で `back = 0, 1, len` の値が `samples[j]`，`[j − 1]`，None．switch をまたいで古い segment の値．repeat で `(j − back − start) % len`．timeline（gain の変わり目）は `j − back` の瞬間で読む．i64 の下端の近くで None | `back` を無視（C-01），segment の判定の後で引く（C-02），timeline を `j` で読む（C-03） |
| H1a `ch_14_field_without_front_end_is_pinned` | pin | 既存の Run の bit（Astra M7） | ST で fake transmitter 二つ，path 三本（gain，phase，delay，周波数の違い），雑音 on，64 sample の `field` の bit を定数と比べる．**`x < origin`（arm の前）の sample を含める**（`Constant` は origin の前でも放射する．`m < 0` を飛ばすのは RF 前段の道だけ：Opus m7）．**定数は C-1 の A 木（`field` が `(f64, f64)` の木）で同じ本体を走らせて取る**（B 木の出力を写さない） | 和の順・丸め・雑音の消費が変わる（C-62．DeepSeek が `/tmp` の写しで落ちることを示す） |
| 既存 `MT/…` `n74_s5_a_sub_lsb_field_is_quantized_only_after_the_receive_gain` | pin | N74S5-RXQ-PRE の付け直し | 今のまま | 付け直した行（T §5.1）で落ちる |

### 2.2 C-2（型，`check`，種類，Medium の道）

ST に置く（`ST/sim_channel.rs` の fake を使う．新しい fake は `Probe`，`Reads { c, k }`，`Hears { f, k }`，`Drops`，`NanTone { f }`，`NanFreq`，`HearNan`，`Counts`，`Silent0`〈`receive` が `Iq::ZERO`〉，`HearTwice`）．

| 名 | 種類 | 何を | assert | 捕まえる故障（先に示す方法） |
|---|---|---|---|---|
| H1b `ch_14_the_default_front_end_is_no_front_end` | compile | 既定の `radiate`／`receive` | H1a と同じ場面で RF 前段なしと既定だけの RF 前段の `field` が 2 000 回 bit で同じ | 既定の道の丸めの違い（C-04） |
| H1c `ch_14_noise_is_drawn_once_per_sample` | compile | 雑音は一回（Astra M7） | 雑音 on，path なし．`Silent0` に `hear` を二度呼ぶ版と一度も呼ばない版．どちらの 2 000 sample も RF 前段なしの path のない受信（雑音だけ）と bit で同じ | `hear` の中で雑音を引く，`receive` の前と後で二度引く（C-05） |
| H2 `ch_14_radiate_is_called_at_the_port_point` | compile | 模型2 | `Probe` の記録が模型2 の `(port, s_m)` と一致．`m < 0`（arm の前の x）では呼ばれない．T_q = 1000/3 の比で境が一つずれない | `s_m` を x で呼ぶ（C-06），`m < 0` を呼ぶ（C-07） |
| H3 `ch_14_rf_tx_reads_the_label_k_back` | compile | 模型2 | 二つの channel（比 3 と 7，origin 違い）の `rf.tx(c, k)` が模型2 の label の値（k = 0，1，W） | 他の channel の label を port の比で数える（C-08） |
| H4 `ch_14_hear_reads_k_receive_samples_back` | compile | `hear(f, k)`，`minus_periods` | `hear(f, k)` の値が `field(at = a − k·T_r)` を RF 前段なしで求めた値と bit で同じ（`T_r` は 1000/3，`a` の分母は 3 と 7）．i128 を溢れる `at` で `field` が brief §4 の溢れの文（`MR-45` の前の部分：`sim.radios.<radio>.frontend (<model>) asked hear(<f>, <k>) at an instant that does not fit i128 root ticks (CH-4)`）と完全一致の `Err`（Opus m10） | 瞬間を時間で引く，溢れを 0 にする（C-09） |
| H4b `ch_14_hear_below_the_floor_is_a_contract_violation` | compile | `hear` の CH-12 の assert（v1 の H4 にあった．v2 で戻す） | `#[cfg(debug_assertions)]` と `#[should_panic(expected = "CH-12")]`（既存の CH-12 の test と同じ．Opus m11）：W = 4，k = 3 ≤ W．Y の floor を `a − 2·T_r` に release（`a − 3·T_r` より上）してから `hear(f, 3)` を読む `field`．debug で CH-12 の assert が鳴る（窓の中なので MR-45 ではない） | `hear` から floor の assert を外す（C-59） |
| H5 `ch_14_out_is_empty_before_radiate` | compile | `out.clear()`（Astra M4） | **一つの評価に path 二本と `hear` 二回**．入口で `out.is_empty()` でなければ数え，毎回 Tone を二つ push する RF 前段．500 回で数は 0，`radiate` の呼ばれた数は 500 × 4（path 二本 × 直接と `hear` 経由） | clear の忘れ（C-10） |
| H6 `ch_14_a_failure_is_latched_for_the_evaluation` | compile | latch と境（Astra M4，Neon B1，M4） | 2 channel，W = 4：`Reads { 2, 0 }` → `Err`（`beyond its 2 transmit channels`），`Reads { 1, 4 }` → `Ok`，`Reads { 0, 5 }` → `Err`（`beyond its window 4`），`Hears { f, 4 }` → `Ok`，`Hears { f, 5 }` → `Err`（`asked hear(<f>, 5), beyond its window 4`）．**`Hears { f, 5 }` は floor を `a − 4·T_r` に release した後でも debug で panic せず同じ `Err`**．`NanTone { f }` を受信の帯域の中と外の二通り，`NanFreq`，`HearNan`（`hear(NaN, 0)`），`receive` が NaN．`Drops`：`let _ = rf.tx(9, 0)` と `let _ = air.hear(f, 5)` の二つの API で値を捨てても `Err`．誤りが二つ起きる RF 前段は最初の文．どれも文は brief §4 と完全一致 | `c >= tx_channels` を `>`（C-11），`k > W` を `>=`（`tx`：C-12，`hear`：C-13），`hear` の `k > W` を floor の assert の後に（C-14），`hear` の f の検査を消す（C-15），有限の検査を門の後に（C-16），`receive` の値の検査を消す（C-17），latch を最後で上書き（C-18） |
| H7 `ch_14_the_latch_is_shared_by_the_nested_calls` | compile | 入れ子 | Y の `receive` が `hear` を呼び，X の `radiate` が `rf.tx(9, 0)` を読む → Y の `field` が `Err` で文は X の名．`receive` が `hear` の値を捨てても同じ | 入れ子ごとに別の latch（C-19） |
| H8 `ch_14_the_lock_is_not_held_in_user_code` | compile | lock，入れ子の回数（Astra M7） | 自己 loopback（同じ instance で `receive → hear → radiate`）が返る（thread と timeout 5 s）．RF 前段の中で同じ `Medium` の `has_joined` を呼んでも止まらない．**一回の `field` で `receive` 1 回，`radiate` は path の数だけ，`radiate` の中の `rf.tx(c, 0)` の値が模型2 の値** | lock の中で利用者の code を呼ぶ（timeout で落ちる．mutant は作らない：止まる mutant は gate を止める），入れ子の回数と値の違い（C-60） |
| H9 `ch_12_the_horizon_of_a_front_end_radio` | compile | `horizon` の最小（Astra M4：floor は上がるだけ，`S/channel.rs:364-372`） | X（RF 前段，port 1 だけ coupling X:1 → Y，LO は channel 0）．(iii) を**最初に，別の `Medium` で**（release は上がるだけなので後からは作れない．Neon m4）：X が release していない：`Unknown`．(i) X の受信の floor を**低く**，Y の floor を高く release：`horizon(X, 0)` と `horizon(X, 1)` は X の floor．(ii) X の floor を Y − δ より上に上げる：最小が path 側（Y の floor − δ）へ移る．(iv) Y と X が `Never`：`Never`．RF 前段のない radio の `horizon` は今と同じ（既存の `ch_12_the_horizon_is_the_least_floor_minus_each_path_delay` が通る） | 自分の受信の floor を外す（C-20），channel ごとの式のまま（C-23），`Unknown` を数えない（C-24） |
| H10 `stage_check_a_front_end` | compile | `check` の RF 前段版（Astra M6，Neon B1，M4） | 正直な RF 前段は `Ok`．模型3 の数える RF 前段は `Err`（順の違い）．**偽の memo（周波数なしの鍵）は `Err`**（同じ瞬間を二周波数で引くので）．`window() = 4` で `k = 4` を読むものは `Ok`，`tx(c, 5)` と `hear(f, 5)` は `Err`，`c = 4` は `Err`．`window() = 65_537` は `Err`，`65_536` は `Ok`．NaN は `Err`．`make` の誤りはそのまま．**記録で**：二 instance の順列が違う（評価の列の記録が違う），同じ瞬間に二つの周波数が評価された，自己 loopback（`receive → hear → radiate`）が少なくとも一回走った | 二度目を同じ順に（C-25），同じ瞬間の二周波数を一つに（C-26），`window` の上限の検査を消す（C-27），loopback の coupling を消す（C-28） |
| H12 `ch_14_receive_is_called_without_paths` | compile | path のない受信（Neon M4） | Y に RF 前段，Y へ coupling なし．`receive` が定数 `(0.25, 0)` を返す RF 前段で `field` が `(0.25, 0)`．呼ばれた数が 1 | `sources.is_empty()` で抜ける（C-29） |
| `ch_13_reader_refuses_a_front_end_in_stages` | compile | 段の側の種類（Astra Q1，Neon M4） | 表に `test.fe`（`Make::FrontEnd`）．`tx.0.stages[0]` と `rx.0.stages[0]` に `test.fe` → brief §4 の二つ目の文と完全一致．**`(see the server's --list-stages)` を含まない**．hash を書かない・違う hash でも同じ種類の文（順 id → 種類 → hash） | 種類の拒否を消す（C-30），hash を種類より先に（C-31） |
| `ch_13_reader_checks_the_stage_hash`（既存） | pin | U-6 の付け直し | 今のまま | 付け直した U-6 で落ちる |
| `ea_07_list_stages_prints_a_built_in_with_a_dash_and_a_user_stage_with_its_hash`（`V/process.rs:153`，既存＋） | red | 種類の列 | entry に `Make::FrontEnd` の `lab.z` を足し，行 `lab.z\tlab.z 1\tfrontend`．A 木は `stage` と書くので落ちる | 付け直した U-15，種類を常に `stage`（C-32） |
| `ch_13_check_refuses_what_breaks_determinism`（既存） | pin | `Make::Stage` の `check` | 今のまま | U-9，U-10，U-11，U-29 が今のまま落ちる |

### 2.3 C-3（reader の `frontend`，Mock の配線と保持，Kernel の上の終わり方）

reader の test は `ST/sim_radios.rs`，Mock の test は MT，Kernel の上の K1〜K3，F5 は `A/tests/sim_stages.rs` に置く（test の中の RF 前段で．`manifest_of`〈`:17-29`〉の環境を広げ〈RF 前段，二つ目の読む radio，`sim.faults`〉，`failed_with`〈`:36-40`〉を使う．配線は C-3 なので C-3 の木で通り，C-4 では red にならない）．Mock の test（`MT/mock_channel.rs` の `World`，`prepare`，`step`，`two`，`ordered`，`MT/mock_channel/segments.rs:53-107` の pin と round の driver，`MT/mock_channel/radios.rs:1400-1423` の Stop の観測を使う．大きな simulator を新しく作らない）．

| 名 | 種類 | 何を | assert | 捕まえる故障（先に示す方法） |
|---|---|---|---|---|
| `ch_13_reader_reads_a_front_end` | compile（`Radio.frontend` は C-2 にない） | `frontend` を読む | `Radio.frontend == Some({model: "test.fe", value})`，hash の照合は段と同じ（違う hash，hash なし，表にない，それぞれ今の段の文で path が `sim.radios.radio.frontend`．この三つには `(see the server's --list-stages)` が付く） | 照合の共有の漏れ，`"frontend"` の腕を消す（C-57） |
| `ch_13_reader_refuses_a_stage_in_frontend` | red | `frontend` の側の種類 | `frontend` に `lab.memory_polynomial` 型の段，`frontend` に `gain_table` → brief §4 の一つ目の文と完全一致，印を含まない．`"frontend": {"model": "gain_table"}`（hash なし）も種類の文（Neon M4 の順） | 種類の検査を片方だけ，hash を先に（C-31 と同じ行で両方の側） |
| `ch_13_reader_refuses`（既存を直す） | red | 未知の鍵の一覧 | `:557` の `frontend: {}` を「未知の鍵」から外し，`frontend: {}` は `CH-13: sim.radios.radio.frontend: model is required`，別の未知の鍵（`reference_ppm`）の一覧に `frontend` が入った文 | — |
| `ch_13_radios_check_…`（既存 `:727-732` を直す） | red | validate の同じ例 | `{"a": {"frontend": {}}}` を `{"a": {"bogus": {}}}` に替え，`frontend` の欠けた model は別の assert で | — |
| R1 `c_retention_matches_a_twin_that_keeps_everything` | mutant（C-58） | 模型4 | 100 seed で Y の受信が双子と bit で同じ．模型1 の双子の assert（horizon が `Unknown`，segment と `tx_changes` の数，marker を非零で聞いた）．捨てた seed ≥ 50．予定は 100 個とも違う | 乱な場面の全体（決定的な R2，R6〜R8 が個々の項を，R1 は広い網として C-58〈retire と fold の W を消す〉を落とす） |
| R2 `c_retention_keeps_one_port_period_more` | mutant | brief §5 の 1 | ideal，X の port 1 は比 1000，LO の channel 0 は比 5（別の stream）．RF 前段は `rf.tx(0, 0)` を読む．channel 0 の有限の burst（label `[0, 300)`）．Y の floor を tick 1999 に．**手計算**：次の読み `a = 1999` で `s_m = 1000`，label `200` の値（burst の `samples[200]`）を聞く．その round の `retained().segments` が 1 | `e_c` を消す（C-33．**設計 §8.6 の式のままなら落ちる**） |
| R2b `c_fold_keeps_one_port_period_more` | mutant | brief §5 の 1 の fold（Opus m3） | R2 と同じ比．channel 0 に burst 二つ（label `[0, 240)` と `[260, 400)`）．gain の変わり目は label 250（**burst の外**）で，二つ目の burst を予約する前に出す．`rejected == 0`．Y の floor を tick 1999 に：fold の後の `tx_changes` が 1（変わり目を残す），`a = 1999` で label 200 の値が**前の gain**（手計算）．retire の `e_c` は残るので一つ目の burst は残る | fold の `e_c` だけを消す（C-65） |
| R3 `c_retention_of_a_fast_transmitter_and_a_slow_receiver` | mutant | 量（Q-V5-4） | ideal，送信 1 MS/s の一 channel（shadow のない stream），受信 1 kS/s，W = 100．短い burst を 200 個と，**repeat の burst を switch で 50 回繰り返す版**．各 round の `retained().segments` が test の中の式と一致：「`end > read`」の burst の数（半開区間．`M/channel.rs:151` は `read >= end` で捨てる），`read = ⌊(h − o)/T_c⌋ − D_c − W − e_c`，h は**実際に publish した floor**（Y の floor と X の自受信の floor の小さい方，path の遅延を引く）．**`end == read` の burst を一つ置き，捨てたこと**．W = 0 の同じ Run より多い．repeat の版で segments が 2 以下のまま（古い repeat が溜まらない） | W が保持に効かない（C-34），`>` を `>=`，repeat の蓄積 |
| R4 `c_a_repeat_lo_stays_readable` | mutant（A 木 C-2 には配線がない．Opus m2） | repeat | 出しっぱなしの LO（repeat）を 300 round 後も `rf.tx(0, k)`（k ≤ W）で読め，`segments` が 1 のまま | repeat を捨てる．先に示す：C-35（retire で repeat の `natural_end` を `start + len` に） |
| R5 `c_no_front_end_retains_as_before` | pin | 量の pin | RF 前段のない Run で `s1a_d5b` と同じ場面の `retained()` が今の数 | `lookback` が None で効く（C-36：`extra` を `None` でも 1） |
| R6 `c_retire_keeps_a_burst_end_inside_the_window` | mutant | 決まった場面 | W = 4，c の有限の burst の end が horizon の label より 2 下．その round の `segments` が 1，次の読みの `rf.tx(c, 4)` が burst の値（手計算） | retire の W（C-37） |
| R7 `c_fold_keeps_a_tune_change_inside_the_window` | mutant | 決まった場面 | W = 4，c の gain の変わり目が horizon の label より 2 下（前の burst の終わりの後で tune し，`rejected == 0`）．`tx_changes` が fold の後も 1，`rf.tx(c, 4)` が前の gain の値（手計算） | fold の W（C-38） |
| R8 `c_the_floor_is_lowered_by_the_window` | mutant | 決まった場面 | Y（RF 前段，W = 8）の `receive` が `hear(own, 8)` を読み，別の radio V の終わった burst を聞く．debug：CH-12 の assert は**鳴らない**（floor が下がっているので）．bit：聞いた値が V の burst の値（手計算）．保持の数：V の `retained().segments` が 1 | floor の +W（C-39．debug では CH-12 の assert で，release では bit と保持の数で落ちる．Astra Minor 1） |
| R9 `c_extra_saturates`（`M/channel.rs` の unit） | compile（helper は新しい） | `e_c` の型（Neon M3） | helper（`Rational` を受ける．`Rational::new` は u64 の項をそのまま受ける：`K/time/rational.rs` の `reduce`）に `T_max = u64::MAX/1`，`T_c = 1/u64::MAX` で `i64::MAX`（積 `u64::MAX²` は u128 に入る），`W = 65_536` と足して `i64::MAX`（溢れない）．`T_max = 1000/1`，`T_c = 5/1` で 200．`T_max = 1000/3`，`T_c = 7/2` で `⌈2000/21⌉ = 96` | u64 の積で溢れる，飽和でなく wrap（C-40），`⌈⌉` を `⌊⌋`（C-41） |
| P1 `mr_44_front_end_prepare_refusals` | red | prepare の三つ（Astra M8：fixture を分ける） | 別々の fixture で (a) stream のない port，(b) `make` の拒否，(c) `window() = 70_000`（`make` は通る）．文は brief §4 と完全一致．三つとも満たす env では (a) の文．拒否の後 `has_joined` が false | 順の入れ替え，join の後の拒否（C-42〜C-44：三つを消す） |
| P2 `mr_44_a_radio_without_a_front_end_keeps_its_silent_port` | pin | Q-V5-3(1) | RF 前段のない radio の stream のない coupling は拒否されず無音 | 拒否を全 radio に（C-45：(a) の条件から RF 前段の有無を外す） |
| P3 `mr_45_a_front_end_failure_names_its_radio_and_model` | mutant | MR-45 と止まる所（Astra M4） | `step` が `Err`，文 `MR-45: sim.radios.x.frontend (test.reads) read tx(9, 0), beyond its 2 transmit channels`．Y の channel 0 の sample n で失敗する RF 前段：**`receive` の呼ばれた sample は n まで（n + 1 はない），channel 1 の `receive` は 0 回，channel 0 の受信の段（数える段）は 0 回** | `break` しない（C-46），接頭辞 |
| F1 `mr_45_a_failed_reader_never_calls_user_code_again` | mutant | 五つの場所（Astra M5） | どれも**成功した block を一つ出してから**失敗を注入し，`Counts` を読む radio ごと・port ごとに数える．(1) 普通の `step`：失敗の後 `stop(Abort)` と cleanup で数は 1 のまま．(2) Abort 自身の due work：失敗の瞬間を `stop(Abort)` の `advance`（`M/lib.rs:3543-3579`）が出す block に置く．(3) Orderly の tail：失敗の瞬間を Stop の最後の block に置き，`stop(Orderly)` が `Err`（`:1808-1858`）．(4) panic：`catch_unwind` の後 `stop(Abort)` で数は 1，orderly の版では panic が `rx_finish` の後に上がる．(5) channel 0 に受信の段（成功），channel 1 の `receive` が失敗．**どの場合も**：数は 1，受信 segment の cut と終わりの行，同じ radio の別の受信 stream の終わりの行，`Never` を **V → Y の一本の path の `medium.horizon(V, ch) == Never`** で（V は RF 前段なし） | 印を立てない（C-47），段の後で降ろす（C-48：(5) で数が 2），`'channels` の後に降ろさない（逆向き：F1b） |
| F1b `mr_45_a_front_end_run_without_failure_takes_actions` | mutant | 印の降ろし（Astra M5 の逆向き） | RF 前段のある Run で失敗なく publish した後の tune の Action が受け入れられる（`rejected` が空） | `'channels` の後で降ろさない（C-49） |
| F2 `mr_45_a_reader_without_a_front_end_latches_too` | mutant | brief §5 の 2 | Y に RF 前段がなく，X の `radiate` が失敗．Y の数は F1 (1) と同じ | 印を読む radio の RF 前段の有無で立てる（C-50） |
| F3 `mr_45_actions_after_a_front_end_failure` | mutant | Q2 | 失敗の後の Action が owner の文で拒まれる | 文を前の文に戻す（C-51） |
| F4 `ch_09_a_front_end_does_not_depend_on_the_stepping_order` | mutant（A 木 C-2 には配線がない．Opus m2） | 順（Astra M6，Neon M3） | `ch_09_a_burst_starting_between_rounds_survives_a_stop_in_either_order`（`MT/mock_channel.rs:1373-1395`）の Stop の境の場面に RF 前段を足す．X の channel 0 と 1 は違う周期（比 3 と 7），RF 前段は `rf.tx(c, 0)`，`rf.tx(c, W)`，`hear(f, 0)`，`hear(f, W)` を読む．**全ての due wakeup を踏む**．`ordered(…, a_first)` の二つで Y の受信が bit で同じ．**`now` の境に始まる burst** を一つ置き，境の前後の手計算の値（境の前の sample は 0，後は burst の値） | `back` の符号の反転（`j + back`：C-52），`hear` の瞬間 `a + k·T_r`（C-53）．どちらも未来の値を読み，順で bit が割れるか手計算の値と違う |
| S1 `c_the_key_changes_the_front_end` | mutant | 乱数（U-K3 の型を避ける） | ideal，雑音 off．`draw(key, n(at))` で位相を回す RF 前段：seed 1 と 2 で受信が違う．**対照**：RF 前段なしでは seed 1 と 2 で同じ．radio 名 `a` と `b` で違う | `key` を 0 に（C-54） |
| B1 `c_a_receive_only_front_end` | mutant | `radiate` を書かない | 受信だけ（`receive` は `hear(own, 0) * g`）．受信が RF 前段なしの g 倍（bit：手計算の g を掛けた値） | 受信の RF 前段の道がない（C-55） |
| 既存 `MT/mock_channel/radios.rs:1249,1592` | red | Q2 の文 | 新しい文と完全一致 | — |
| K1 `mr_45_a_front_end_failure_fails_the_run` | mutant | Kernel | `failed_with` で `KC-30: radio: MR-45: …` と完全一致，cleanup の失敗 0．Manifest の環境に `sim.radios.radio.frontend` の model，hash，param が残る（owner Q6） | MR-45 の接頭辞を消す（C-56） |
| K2 `mr_45_the_orderly_stop_reports_a_cleanup_failure` | mutant | KC-30 | orderly の最後の publish で失敗 → Run の終わりは Stop の後，cleanup の失敗に MR-45 が一つ（文は完全一致），その受信 segment の終わりの行が Manifest にある | MR-45 の文を消す（C-64．v2 の C-63〈印を立てない〉は今の `stop_at` で生き残るので外した：`stop_at` は `catch_unwind` と `failed.get_or_insert` で印を見ない，`M/lib.rs:1810-1824`．印の欠落は F1 の C-47 が殺す．Neon M2） |
| K3 `mr_45_a_panic_names_the_reader` | Kernel の前提（A 木 C-2 では動かない．C の行では殺せない） | panic（Astra M5） | RF 前段の panic で `KC-30: <読んだ radio>: …`（読んだ radio の名）．通常の MR-45 では読んだ radio と RF 前段の model の両方が文にある | C の行では殺せない（KC-30 の名は Kernel の規則．C は Kernel を変えない）．規律の例外として置く：Kernel の前提を縛る |
| F5 `mr_45_two_readers_and_a_device_loss` | Kernel の前提（A 木 C-2 では動かない．C の行では殺せない） | MA-30 と device loss（Blocking） | (i) 読む radio `b`，`c`（X の port 0 → b，port 1 → c）が同じ round で MR-45：reason は step の順の最初（instance id の名を入れ替えた二つの Run で入れ替わる）．port ごとの数は各 1．(ii) 別の radio の `device_lost`（`kd_01_a_faulted_round_does_not_depend_on_fragment_names` の `at_ns` の形）を同じ round に．名を入れ替えて device loss の radio が先の Run と後の Run の両方で：`Failed { reason: "KC-30: <MR-45 の読んだ radio>: MR-45: …" }`，`manifest.events.delivered` に `DEVICE_LOST` が一つ（source は失った radio），`manifest.termination.also` に `Stopped { Policy { DEVICE_LOST } }`．**同じ round の証拠**（Neon M1．MR-45 で落ちる round の block は `rx_blocks` に数えない：`M/lib.rs:914,947`）：読む radio の `rx_blocks` で `device_loss_only == mr45_only + 1` かつ `combined == mr45_only`，`combined` の `DEVICE_LOST` の event の `time` が失敗の round の時刻（先の round なら `Stopped { Policy }` で終わり，後の round なら event が出ない）．**cleanup の失敗の数は assert しない**（#165 と，失敗していない radio の abort が初めて RF 前段を呼びうる：brief §3 #15） | C の行では殺せない（勝ち負けは Kernel の `apply_faults` と KC-32）．規律の例外として置く：brief §3 #15 の前提（v1 の誤り）を縛る．§18 :670 が求める test |

### 2.4 C-4（例）

`lab.iq_mixer` の test は `A/tests/lab.rs`．

| 名 | 種類 | 何を | assert | 捕まえる故障 |
|---|---|---|---|---|
| E1 `lab_iq_mixer_lo_off_and_on` | red | LO | **`mu = 1, nu = 0`**（不整合なし，`imbalance_* = 0`），taps `[[1, 0]]`．LO の stream が止まっていれば受信は 0（雑音 off），流れれば IQ が `g²·G·x`（G は coupling の gain．手計算）で聞こえる | LO を見ない |
| E1b `lab_iq_mixer_with_imbalance` | red | 一般の不整合（Neon m1） | `imbalance_db`，`imbalance_deg` を非零にし，複素の IQ（非零の位相）で受信が `g²·(G·μ²·x + conj(G)·|ν|²·x)`（G が実数なら `(μ² + |ν|²)·g²·G·x`．`μ = (1 + a·e^{jφ})/2`，`ν = (1 − a·e^{jφ})/2`．手計算）．**帯域分離の条件**：`f_IQ ≥ rate_tx + rate_rx`（本体 `f_LO + f_IQ`，像 `f_LO − f_IQ`，漏れ `f_LO` が互いの門の外．`f_IQ = 0` では交差項が乗り式が合わない．Neon m3） | 共役の位置，`ν` の符号 |
| E2 `lab_iq_mixer_leaks_before_the_first_iq_burst` | red | §6.2 | `mu = 1, nu = 0` で最初の IQ burst の前の round に `leak·g²·G` の DC．一般の版：own = 0 で `g²·(G·μ·leak + conj(G)·ν·conj(leak))` | 漏れが IQ に縛られる |
| E3a `lab_iq_mixer_image_ratio_before_quantization` | red | 像（Astra M8） | Medium と偽の transmitter の上で（`A/tests/lab.rs` から `ezsdr_sim::channel::Medium` を直に），RF 前段のない受信機を `f_LO + f_IQ` と `f_LO − f_IQ` に置き，**量子化の前の `field`** の電力比が `|ν/μ|²`（1e−9 以内）．帯域の条件：`f_IQ ≥ rate_tx + rate_rx`（像と本体と漏れが互いの門の外）．複素の IQ と非零の位相で像の値そのものが `ν·conj(x)·l` | 像の比，共役 |
| E3b `lab_iq_mixer_image_on_the_mock` | red | 像（Mock） | 同じ場面を Mock で：受信の値が量子化の後の期待値（手計算の値を f32 にして `quantize`）と一致 | — |
| E4 `lab_iq_mixer_tail_after_eob` | red | 窓 | taps 3 個：EOB の後 2 sample まで尾（手計算），その後 0 | — |
| E5 `lab_iq_mixer_refuses` | red | `make`（Astra M8） | 空の taps，`lo = iq`，`lo` か `iq` が `tx_channels` 以上，`lo_channel` か `iq_channel` がない，dB の境（`±400` は通り，`400.0001`，NaN，文字列は落ちる），tap の形（`[1]`，`[1, 0, 0]`，`["1", 0]`），taps 65 538 個，未知の鍵（``unknown field `foo` ``）：それぞれ文が完全一致．**taps 65 537 個（W = 65 536）は `make` で `Ok`**（reader の 1 MiB の制限とは別．短い数字 `[1,0]` なら reader も通る：約 0.4 MB） | — |
| E6 `lab_iq_mixer_passes_check` | red | `check` | `stage::check(lab の entry, §8.8 の param)` が `Ok`．`check` の偽の transmitter は channel 0〜3 すべてに非零の送信（FIR と像が通る） | — |
| `ea_07_list_stages_prints_the_table`（`A/tests/example_server.rs:419`，既存を直す） | red | 種類の列 | `:444` の完全一致に `lab.iq_mixer\tlab.iq_mixer 1\tfrontend` の行 | — |
| Y1 `test_a_front_end_runs_on_the_example_server`（`P/tests/test_example_server.py`） | red | Python | example server で `lab.iq_mixer`（LO 漏れが受信に出る）．shipped server では `CH-13: … not in this server (see the server's --list-stages)` と EA-10d の一行．**種類違い（`frontend` に段）では CH-13 の種類の文で，EA-10d の一行は付かない**（owner Q1） | 注記を種類違いに付ける |

## 3. step 0 から渡された test（設計 §18 :670 の C の行．§9.1 の 8 で直す文）

| 項目 | test |
|---|---|
| 最初の IQ burst の前の LO 漏れ | E2 |
| stream のない port の拒否 | P1 (a)，P2 |
| 受信だけの RF 前段 | B1 |
| 値を捨てる RF 前段（`let _ = rf.tx(9, 0)`）で止まる | H6（`Drops`，二つの API），P3 |
| `radiate` の前の `out` が空 | H5 |
| `hear(NaN)` で止まる | H6（`HearNan`） |
| 普通の失敗，abort，orderly の最後の publish，panic で二度呼ばれない | F1 (1)〜(5)，F2，K2，K3（C-3） |
| `rx_finish` と release まで進む | F1（行と `Never`） |
| 二つの読む radio の MR-45 で終わりの名が MA-30 の最初，同じ round の device loss では MR-45 が勝つ | F5（C-3） |
| 速い送信と遅い受信の保持の量 | R3（＋R1，R2，R2b，R9） |
| `check` の `k = W`，`W + 1`，`c = tx_channels`，loopback | H10，H8 |

設計 §8.8 の test の一覧（LO の on/off，漏れ，受信だけ，`make` の拒否，像，尾，repeat の保持，順の入れ替え，`check`，Python）は E1〜E6，B1，R4，F4，Y1．

## 4. 変わる既存の test（sub-step ごと．どれも「期待が変わるだけ」で assert を弱めない．diff で確かめる）

- **C-1**：`ST/sim_channel.rs` の `field` の 28 の呼び手に `.unwrap()`．fake 五つ（`Ramp` `:45`，`Silent` `:59`，`Fixed` `:73`，`Lattice` `:102`，`Constant` `:999`）の `radiated` に `back`（label を引く．`unimplemented!` にしない）．`join` の 53 の呼び手は変えない．`M/channel.rs` の unit test：`.radiated` の `:408`，`:411`，`:497` に `, 0`，`medium.field` の `:724` に `.unwrap()`．
- **C-2**：`V/process.rs:153` の unit test（RF 前段の entry を足す）．
- **C-3**：`ST/sim_radios.rs:557`（`frontend: {}` は未知の鍵でなくなる），`:727-732`（validate の同じ例），schema の golden（生成物を作り直す）．`M/channel.rs:406,439,458` と `M/lib.rs:3685` の `TxPlan` の literal に `lookback: None`（`clone_plan` は写す）．`MT/mock_channel/radios.rs:1249,1592`（`STAGE_FAILED`）．`MT/mock_channel/radios.rs:342` の `s1a_d8_d9_prepare_refusals` の一覧が変わるなら直す（implementer が A 木で確かめる）．
- **C-4**：`A/tests/example_server.rs:444`．

## 5. mutation

### 5.1 付け直す（壊れる三つ．ほかの anchor は brief §2 の書き方で文字どおり残す．`rules.py --base` で一度を確かめる）

| id | sub-step | 新しい old（案） | 新しい new | filter |
|---|---|---|---|---|
| N74S5-RXQ-PRE | C-1 | `Ok((fr, fi)) => (fr, fi),`（`field` の `match` の腕．形は implementer が決め，token 列で一度） | `Ok((fr, fi)) => (f64::from(channel::on_wire(fr as f32).0), f64::from(channel::on_wire(fi as f32).0)),` | 今と同じ |
| U-6 | C-2 | `implementation_of` の中の hash がないときの三行（今の `old` と同じ文） | `let Some(hash_value) = object.get("hash") else { return Ok(implementation); };` | 今と同じ（`ch_13_reader_checks_the_stage_hash`） |
| U-15 | C-2 | 種類を書く `writeln!` の行 | `let _ = (&implementation.id, hash, kind);`（未使用の警告を出さない．Neon m4） | 今と同じ |

文字どおり残すもの（brief §2）：P155，P156，P160，P162，P164，P169，P171，P174，P1400，S4A-27/29/56，N74S5-RXQ 系，S1A-1/17〜21/23/29/35/43，S1B-1〜7/10〜15/19〜24/30/33/40/44/45，SM-1，O1-M7a/b，RP1-31，I144-01〜06/09〜23/25〜33/36/37，U-5/7/9〜11/23/27〜32．

### 5.2 新しい行（`C-01`〜`C-62`，`C-64`，`C-65`．C-63 は欠番〈v3 で外した〉．一つの行に filter は一つ：同じ変更を別の test で殺すときは別の行．各行の filter は §2 の表で名指した test．C-1 の行は DeepSeek が `/tmp` の写しで compile と kill を確かめ，C-2〜C-4 の行は orchestrator が `remote_mutate.py` で確かめる）

| id | 変える所 | filter |
|---|---|---|
| C-01〜03 | `back` を無視，segment の判定の後で引く，timeline を `j` で | `ch_08_back_reads_an_older_label` |
| C-04 | 既定の `radiate` の label を `rf.tx(q, 1)` に | H1b |
| C-05 | `receive` の前にも雑音を引く | H1c |
| C-06，C-07 | `radiate` を `x` で呼ぶ，`m < 0` の skip を消す | H2 |
| C-08 | `rf.tx` が `c` の代わりに port を読む（`radiated(port, at, k)`．`Rf::tx` は比を持たない．Neon m4） | H3 |
| C-09 | `minus_periods` の `None` を `a` に | H4 |
| C-10 | `out.clear()` を消す | H5 |
| C-11〜C-18 | `>=` を `>`（c），`>` を `>=`（`tx` の k，`hear` の k），`hear` の窓の検査を floor の assert の後に，f の検査を消す，有限の検査を門の後に，`receive` の値の検査を消す，latch を最後で上書き | H6 |
| C-19 | 入れ子で latch を新しく | H7 |
| C-20，C-23，C-24 | `horizon` から自分の受信の floor を外す，port の path だけに，自分の floor の `Unknown` を数えない | H9 |
| C-21，C-22 | `draw` の `n + 1` を `n`，`wrapping_add` を `+` | `se_06_draw_is_the_n_th_value_of_its_stream` |
| C-25〜C-28 | `check` の二度目を同じ順に，二周波数を一つに，`window` の上限を消す，loopback の coupling を消す | H10 |
| C-29 | path がなければ `receive` を呼ばない | H12 |
| C-30，C-31 | 種類の拒否を消す，hash を種類より先に | `ch_13_reader_refuses_a_front_end_in_stages`（`frontend` の側は C-61） |
| C-32 | `--list-stages` の種類を常に `stage` | `ea_07_list_stages_prints_a_built_in_with_a_dash_and_a_user_stage_with_its_hash` |
| C-33 | `e_c` を消す（retire と fold） | R2 |
| C-34 | `W` を保持から消す（retire と fold を同時に） | R3 |
| C-35 | repeat の `natural_end` を有限に | R4 |
| C-36 | `lookback` が `None` でも `extra = 1` | R5 |
| C-37 | retire の `W` を消す | R6 |
| C-38 | fold の `W` を消す | R7 |
| C-39 | floor の `+ W` を消す | R8 |
| C-40，C-41 | `e_c` を wrap に，`⌈⌉` を `⌊⌋` | R9 |
| C-42〜C-44 | prepare の (a)，(b)，(c) を消す | P1 |
| C-45 | (a) の条件から RF 前段の有無を外す | P2 |
| C-46 | MR-45 で `break` しない | P3 |
| C-56 | `format!("MR-45: {reason}")` を `reason` に | K1 |
| C-47，C-48 | 印を立てない，段の後で降ろす | F1 |
| C-49 | `'channels` の後で降ろさない | F1b |
| C-50 | 印を読む radio の RF 前段の有無で立てる | F2 |
| C-51 | `STAGE_FAILED` の文を前の文に | F3 |
| C-52，C-53 | `j + back`，`a + k·T_r` | F4 |
| C-54 | `key` を 0 に | S1 |
| C-55 | 受信の RF 前段の道を通らない | B1 |
| C-57 | `parse_radio` の `"frontend"` の腕を消す | `ch_13_reader_reads_a_front_end` |
| C-58 | retire と fold の W を消す（C-34 と同じ変更） | R1 |
| C-59 | `hear` から CH-12 の floor の assert を外す | H4b |
| C-60 | `radiate` を `x` で呼ぶ（C-06 と同じ変更） | H8 |
| C-61 | hash を種類より先に（C-31 と同じ変更．`frontend` の側） | `ch_13_reader_refuses_a_stage_in_frontend` |
| C-62 | 回転の式（S1B-4 と同じ変更） | H1a |
| C-64 | MR-45 の文を消す（C-56 と同じ変更） | K2 |
| C-65 | fold の `e_c` だけを消す（retire は残す） | R2b |

- 止まる mutant（lock の中で利用者の code を呼ぶ）は作らない（gate を止める）．H8 は timeout で落ちることを Sonnet が手元で一度示す（mutant を当てずに，lock を持つ fake の RF 前段で）．
- pin の kill：H1a は C-62，R5 は C-36，P2 は C-45（R4，F4 は v3 で mutant に），既存の pin は付け直した行．K3，F5 は C の行で殺せない Kernel の前提の test（§2.3 に理由）．

### 5.3 足さないもの

- 自己 deadlock の検出（検出できない．trait の doc）．
- 雑音の列の mutant の別の行（H1c の C-05 と既存の CH-5 の行で足りる）．

## 6. gate

- `gate.py --mutation all --base <C の始まり>`．records（brief，最終の test plan，dispositions）を先に置き，gate の間は木を触らない．
- `python/tests` の server は B 木ごとに別の `CARGO_TARGET_DIR` で build（S1b）．

## 7. 削ったもの

- 費用の bench（S2 の最初．KL-19 は暫定の一行）．
- 上限のある本物の memo cache を loopback に通す test（S2：設計 §8.5）．
- S2 の核と RF 前段の組み合わせ（S2）．
- `lab.iq_mixer` の向き（mu と nu の符号）の実機との照合（KL-6．例の doc に INFERRED と書く）．
