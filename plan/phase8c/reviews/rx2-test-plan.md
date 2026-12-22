# RX-2：Radio Model と Mock の受信 Replay — test plan（v3：plan review〈Astra，Neon〉の処分を入れた）

brief：`rx2-brief.md`（同じ directory）．列の番号（S1〜S33）は brief §3．行番号は `origin/main` `d096f343`（`ezsdr-radio` の src と test は `a794469e` と同じ．Mock の `lib.rs` は brief §12）．
設計：`plan/phase8c/02-rx-replay.md` §14.2，§14.3（RX-2 の test plan に入れるもの：S1〜S8，S15，S16〜S16d，S18〜S20，S24 の Mock，port の refuse，tail の数と時刻，capability と stats，読み出しの時間の宣言，掃除の模型）．
書いた人：Opus（読むだけ），2026-12-19．v2（bench）と v3（`rx2-dispositions.md`）は 2026-12-21．指摘ごとの直し先は brief §13．Q-A（列は予約の順），Q-B（`Block` の `Full` は RM-38 の discard）は owner が 12-19 に決めた（書いたとおり）．新しい規則は MR-46（MR-44，MR-45 は plan 36 が使った）なので Mock の test の名は `mr_46_*`（番号が繰り下がれば名も）．

方針：
- 規則（`w_r`，`readout_ns`，列，ready，words，区間，tail）は**純粋関数**なので，性質の test（全数か乱数）を `ezsdr-radio/tests/replay.rs` に置く．状態機械は Mock の中だけなので，**小さい独立の参照 model `RefReplay`** を test の側に書き，Mock と**乱数の列で差分**を取る（AGENTS §9 step 2 の既定）．rig の test は配線，fault，Run の終わり，parity に絞る．
- 時刻の期待値は terms（`x3xx::replay_rx_terms` の値，`w_r`，L）から test が計算する．`U_r`，`C_r` の literal を test に書かない（Q-C や R3b で値が変わっても壊れない）．値を固定する test は `rp_29_the_x3xx_receive_replay_values`（T21）一つ（値が変われば一行直す）．bench の測った値を持つのは T21b 一つ（出所を comment に）．
- 観測は Mock が実際に出したもの（Delivery の block，event，Manifest の行〈`origin`，`ended_at`，`sequence`，`values`：`lib.rs:1644-1664`〉，stats，clock の record，`auth.next_due()`）だけ．plan も `MockRadio::line()`（private：`lib.rs:2281`）も読まない（RX-1 E4．Astra M4）．
- **rig**（Astra M5）：今の `run_to_due`（`mock_radio.rs:5874-5882`）は最後の wake までしか進まず，`step` を unwrap する．受信 Replay の test は新しい `run_due(harness, until) -> Vec<StepLog>` を使う：due の各 tick で `step` し，`{ tick, Result<StepOutcome, ModuleError>, その step で出た Delivery の block と event }` を記録して，最後に `until` まで一度 `step` する．期待はこの記録と比べる（どの step で出たか，`Err` の step はどれか）．

## 1. 参照 model

### 1.1 `RefLine::off`（`crates/ezsdr-radio/tests/generator/model.rs`）
- 今の `sweep`（model.rs:214-218）は T0 の segment から始める．`RefLine` に `initially_on: bool` を足し（`RefLine::new` は true，`RefLine::off` は false），`sweep` の `running` と `on` をそれで決める（`running: None`，`on: false`）．他の規則は変えない（受信 Replay の segment も RX-1 の有限の segment の規則のまま：brief §2 の「変えない所」）．
- これは `timeline::Line::off` と同じ一行の規則を独立に書くもので，code を写さない（model は今も `timeline.rs` を呼ばない）．

### 1.2 `RefReplay`（新しい `crates/ezsdr-radio/tests/generator/replay.rs`，Mock と Radio Model の外）
入力は**受信 Replay 用の型** `ReplaySequence { rounds: Vec<(i64, Vec<(u8 /* stream */, Op)>)>, faults: Vec<(i64, Fault)> /* stream を持たない：`FaultEntry` は stream を名指せない（`ezsdr-sim/src/lib.rs:48`）．re-check M-1 */, end: (i64, EndMode /* Orderly | Abort | Loss */), linked: Vec<bool> }`（今の `Op` と `Sequence`〈`mod.rs:35-57`，`104-111`〉は stream も終わり方も持たないので使い回さない．Astra M4）と，stream ごとの `RefLine`（off），terms（`w_r`，L，`readout_ns` の二つの値，channel 数，block_len，ratio）．出力：segment ごとの `{ origin, c, A, B, P, ready_next, read_start, read_end, blocks: Vec<(first, len, publish_at)>, tails, row }` と stats．
- **自分で書く式**（`ezsdr_radio::replay` を呼ばない．差分の意味を保つ）：
  - `w_r = ceil(2032 × 比) + allowance`（比は tick/sample，上限 100 ms）．
  - `readout = C_r + ceil(bytes × 10⁹ / U_r)` を ns → tick．
  - 列：linked な stream の segment を到着順（`by`）に並べ，`start = max(prev_end, cut_at + 2·w_r)`，`end = start + readout(B − A)`（空なら `readout(0)`）．linked でない stream の `start_rx` は何も作らない（MR-39）．
  - ready：その stream の直前の segment の読み出しの `end + w_r`（読み終えていても．prune で消さない）と受け取りの `now` の大きい方．
  - B：上限なら n，Stop／End なら c（奇数でも c），overrun なら `w = ⌈k_f/2⌉`，`B = min(c, w == 0 ? 0 : 2·(w − 1))`（**満杯の分岐を持たない**：`k_f` ＝ 0，1，2，n−1 で 0，0，0，n−2．Astra M2，Neon B1）．二発目の overrun と sequence error は B を変えない．A＝0（Mock は遅れない）．
  - block：録るときの区切り（`block_len`）を `[0, B)` で切り，block j を `read_start + readout(j の終わりまでの byte)` に．byte は channel 数 × 4．
  - P：Run の終わり T の前の最後の step（tick t_s ＜ T，または T で T の step が先に来た場合）で `publish_at ≤ t_s` の block の終わり．**`stop` は publish しない**（brief §1 の 25．Astra B1）．
  - tail：完全に読めたら overflow（`max(A,B) < c` のとき．空の読み出しでも．時刻は B ＝ 0 なら primary root の `O + B`），Run の終わりの orderly なら unread（`B > P` のとき）と overflow，abort と loss はなし．段の失敗の後も orderly なら unread（S32）．
- **fault を当てる stream**（re-check M-1，brief §1 の 24）：その時刻に録り中（始まっていて，論理の cut の前で，overrun で録りが止まっていない）の一番小さい番号の stream．無ければ当たらない（`applied: false, lost: 0`）．上限の時刻ちょうど（`k_f = n`）は録り中でない．model は Mock の `faulted_rx_stream` を写さず自分で書く．
- origin は 1.1 の `RefLine` に ready を入れて取る（model の start が ready を受ける：model.rs:153）．`RefReplay` の `RefLine::off` は host の call と allowance を足さない（`call = 0, allowance = 0`．brief §1 の 18．re-check m3）．`RefReplay` は RefLine の外の層で，二つを混ぜない．
- **単調の確かめ**：model は「B の予約のときの ready」と「A の実際の cut の後の列から計算した ready」を両方持ち，`actual ≤ booked` を各 step で assert する（brief §5 の最後．Q-A の決定の根拠）．
- **境界の表**（model 自身の unit test．Astra M2）：overrun の `k_f` ＝ 0，1，2，3，n−1，n（n＝1 000）の B，空の区間（B＝0，A＝B），設計 §6.3 の例（A＝100，B＝78，c＝1 000：head 100，published 0，unread 0，unrecorded 900）を手で書いた値と比べる．

## 2. generator（`crates/ezsdr-radio/tests/generator/mod.rs`）

- 新しい `replay(seed: u64) -> ReplaySequence`（`bounded`（426）の隣，salt を変える．型は 1.2）．`Op` の `StartRx` と `Stop` を使い，stream 番号を各 op に付ける．どの `StartRx` も `samples` を持ち，偶数，2〜`MAX_SMALL`（例 4 000）．`samples` のない start を 5 % 入れる（refuse の期待：S3）．奇数を 3 %（S4）．
- `at` は「なし」「過去」「前の segment の上限の前」「上限の後」「遠い先」を混ぜる（S5，S5b′，S24）．
- `Stop` を 20 %（record 中と読み出し中のどちらにも当たるよう時刻を散らす），`StopRx` の上限への揃いを含む．
- fault：`rx_overflow` を record 中に 10 %（`k_f` は 0〜`samples`．0，1，`samples − 1` を各 1 % 足す），同じ segment に二発目 3 %，`rx_sequence_error` 5 %，`device_lost` 2 %．fault は stream を名指さない（当たる stream は model が規則で決める）．2 本の列では「s0 が overrun で止まった後，s1 の録り中に二発目」を 5 % 入れる．
- Run の終わり：orderly 70 %，abort 20 %，loss 10 %．時刻は「record 中」「読み出しの列で待つ」「読み出し中」「全部読み終えた後」を当てるよう選ぶ（generator は model に聞いて選ぶ．RX-1 T6 と同じく HORIZON を越えない）．
- stream は 1 本か 2 本（2 本は別の channel．S25）．2 本のとき予約の順を stream 番号と逆にする列を 30 %（S16g），一本を linked でなくする列を 10 %．2 ch の stream（8 B/sample）を 20 %．
- `Terms` に `w_r`，`readout` の二つの値を足す（`Terms`（137）の隣．`ticks`（148）を使う）．
- RX-1 の `sequence`／`bounded` は変えない（既存の層の seed を保つ）．

## 3. 層 1：純粋関数（`crates/ezsdr-radio/tests/replay.rs`，`tests/channels.rs`，`tests/radio_model.rs`，`tests/timeline.rs`．sub-step 2a，2b）

名前は規則 ID を頭に置く．「捕まえる」は mutation の行（§8）と対にした．

### 3.1 2a：記述と Vocabulary

| # | test | assert | 捕まえる |
|---|---|---|---|
| T1 | `rm_28_rx_replay_is_a_radio_wide_bool`（channels.rs） | `rx_replay: true` を受ける．`1`，`"yes"`，`[true]` は ``the layout's `rx_replay` must be a Bool``．省くと false．`ideal` の Mock は知らない鍵で refuse（MR-2） | 型の確かめの抜け，鍵の名 |
| T2 | `rm_40_receive_ports_count_against_the_replay_block`（channels.rs） | 一台に 送信 2＋受信 1，送信 1＋受信 2 は brief §1 の 2 の文で refuse．送信 1＋受信 1，受信 2，送信 2 は受ける．二台で各 送信 2＋受信 0 と 送信 0＋受信 2 は受ける | `replay_values` の `filter_map(.ok())` が残る（今は黙って飛ばす：channels.rs:452） |
| T3 | `rm_40_the_receive_share_shrinks_the_transmit_share`（channels.rs） | 同じ device に送受 1 ずつで `repeat_max_samples == record_max_samples == 134_213_632`．受信だけ 1 ch で 268 427 264．受信 2 ch（一台）で 134 213 632．二台で受信が別の device のとき送信の値は変わらない | rx に 0 を渡したまま（今：channels.rs:452） |
| T4 | `rm_29_receive_replay_capabilities_only_on_a_receive_replay_radio`（channels.rs） | 四つの鍵は `rx_replay` が on で受信 channel があるときだけ `One`．`tx_replay` だけ，host，受信 channel なし（S29）では無い．`tx_replay` の五つは今のまま | 鍵の宣言の条件 |
| T5 | `rm_35_receive_replay_rules`（measurement.rs） | 四つの鍵の `rule` と `worst` | 規則の取り違え（`Multiple` と `UpperBound`） |
| T6 | `rm_20_the_envelope_carries_replay_rx`（radio_model.rs） | envelope の `replay` が `{ tx? , rx? }`．`rx` に四つ．`deny_unknown_fields` で知らない鍵の envelope を読めない．schema の file が生成と同じ（今の schema の確かめに乗る） | envelope の形，schema の生成忘れ |
| T7 | `rm_32_receive_replay_is_outside_the_link_sum`（channels.rs） | 1 GbE，2 ch × 200 MS/s：`rx_replay` で受ける，host で今の文で refuse．`tx_replay` と `rx_replay` の両方で両方向とも数えない（S18） | RM-32 の条件の向き |
| T8 | `rm_12_start_rx_on_a_receive_replay_radio`（radio_model.rs） | `start_rx_samples(params, Some(limits))`：鍵なし → 必須の文，0／−2／Bool → RX-1 の文，**max ちょうど → 受ける**，max＋2 → 上限の文，奇数 → align の文．知らない鍵と奇数 → 知らない鍵の文．`None` では今の RX-1 の振る舞い（`rx1` の test はそのまま通る） | 順の入れ替え，align の比較（`%` の向き），上限の `>` と `>=` |
| T9 | `rm_10_rx_unread_kind`（radio_model.rs） | `radio_event_kinds` に `radio.RX_UNREAD`，severity warning，reaction mark_artifact．payload の schema が生成と同じ | kind の表の抜け |
| T10 | `ur_5_the_uhd_module_refuses_rx_replay`（UHD `provider/mod.rs` の unit test） | `layout()` が `rx_replay: true` を brief §1 の 8 の文で refuse．false と省略は今のまま | 一時の refuse の抜け（S30） |
| T11 | `mr_2_rx_replay_is_refused_until_2c`（Mock．2c で `mr_46_…` に置き換える） | 2a の間 Mock も refuse | branch の途中で Mock だけが受ける |

### 3.2 2b：`replay.rs` の純粋関数と `Line::off`

| # | test | assert | 捕まえる |
|---|---|---|---|
| T12 | `rp_20_the_receive_window` | `rx_window_ticks` が 200 MS/s，1 MS/s，D＝2040 で brief §1 の 9 の値．上限 100 ms で頭打ち．関数は spp だけを取る（block_len の引数が無い）．Mock の呼び出しが 2 032 を渡すことは T26 と T28 の時刻で見る | 呼び出し側が spp の代わりに block_len（2 000）か `RX_PACKET_SAMPLES`（1 996）を渡す |
| T13 | `rp_21_readout_time` | `readout_ns(0) == C_r`，`readout_ns(U_r) == C_r + 10⁹`，切り上げ（`bytes = 1`），飽和（`u64::MAX`） | 切り上げの向き，飽和 |
| T14 | `rp_22_the_readout_queue_is_booking_ordered`（乱数 2 000 本） | `readout_schedule(free_at, …)` の出力：最初の start ≥ `free_at`，各 start ≥ その ready，各 start ≥ 前（order 順）の end，隙間は ready が作るときだけ．order が同じ入力の並べ替えで出力が同じ | `max` の抜け，並べる key の取り違え（`ready` で並べる） |
| T15 | `rp_23_the_readout_queue_is_monotone`（乱数 2 000 本） | 入力の一つの `ready` か `dur` を小さくすると，どの end も大きくならない．order が後の入力を足しても前の end は変わらない | 単調を破る形（終わった順） |
| T16 | `rp_24_the_next_ready_follows_the_last_readout` | `rx_ready(receipt, None, w) == receipt`，`rx_ready(r, Some(e), w) == max(r, e + w)` | 掃除の `w_r` の抜け |
| T17 | `rp_25_the_record_span_stays_inside_the_share` | `record_span` が `[base + 4·s_p, base + 4·samples)`．`samples` が分け前を越えると `None`．`s_p` 奇数は `None`（align 2） | 範囲の off-by-one（設計 §7.1 の守り (3)） |
| T18 | `rp_26_the_guaranteed_end`（全数：samples 2〜64 偶数，s_p 0〜samples 偶数，words 0〜上限，`overrun` の真偽） | `guaranteed_end` が brief §1 の 14．`overrun: false` で満杯なら `samples`，`true` は満杯でも `s_p + 2·(words − 1)`，`stop_words(0, n − 1, n)` の B ＝ n ≥ c（Stop が上限の近くでも偽の overflow なし），どれも `≤ samples` で負にならない．`overrun_words(s, k) * 2 ≥ k − s`，`k ≤ s` で 0．`stop_words` が `guaranteed_end ≥ c` の最小（`stop_words − 1` では `< c`：最小性．Astra m1）で上限を越えない．表：n＝1 000 の `k_f` ＝ 0，1，2，3，999 で B ＝ 0，0，0，2，998 | 満杯の時だけ最後の word を数える条件，overrun が満杯の分岐に入る（Neon B1），`stop_words` が一つ多い |
| T19 | `rp_27_the_intervals_partition_the_cut`（乱数 10 000 本．1〜2 port〈RM-39〉，s_p，words，P） | 四つの区間は重ならず，どれも長さ ≥ 0，和が c．`A ≤ P ≤ max(A, B)`．全 port が満杯で s_p＝0 なら `B == c`．設計 §6.3 の例（A＝100，B＝78，c＝1 000 → 100，0，0，900） | `min` と `max` の取り違え，P の抑え，`[P, B)` が負の長さ |
| T19b | `rp_27_one_short_port_shortens_both_views`（S20．Astra M6） | 2 port の words W＝(40, 500)，s_p＝0，c＝1 000：B＝78，`Delivered` の tail は `RX_OVERFLOW { lost: 922 }` の時刻 sample 78，両 view の長さ B − A ＝ 78．words を入れ替えても同じ | port ごとの `g_p` の `max`，片方の port だけ見る |
| T20 | `rp_28_tails_by_how_the_segment_ended` | `Delivered`：overflow だけ（c > B のとき，lost＝c − max(A,B)）．`RunEnd`：unread（lost＝B − P）と overflow．`Abort`：なし．`retries_exhausted` で B ＜ c なら cause は overrun，B＝c なら sequence | tail の条件の取り違え（設計 §6.3 の表） |
| T21 | `rp_29_the_x3xx_receive_replay_values` | `replay_rx_terms` の四つの値と `rx_readout_chunk_samples(10)`，`(1)`（`U_r`，`C_r`，chunk は owner の Q-C の値．推す仮の値は 10 GbE 400 000 000 B/s，5 000 000 ns，262 144 sample．1 GbE 80 000 000 B/s，15 000 000 ns，65 536 sample．R3b の後に変われば一行直す）．`record_align_samples == 2`．`U_r` ≤ `performance(link).rx_bytes_per_s`（設計 §4.1 の上限） | 値の取り違え，`U_r` が host の受信の宣言を越える |
| T21b | `rp_30_the_readout_chunk_is_never_early`（Astra M1） | test が持つ bench の表（一 port の一 chunk の最大：65 536 sample 0.656 ms，262 144 sample 1.630 ms，1 048 576 sample 5.241 ms．出所は `R3a-cells-r2.log` の `RXCHUNK attempt=0` と書く．10 GbE の値）で，**10 GbE の** chunk と p＝1，2 について (i) `p·t ≤ C_r`，(ii) `4·chunk·10⁹／t ≥ U_r`．加えて模擬：p＝1，2，chunk 数 1〜64，各 chunk の全 port の時間を `p·t` として `done_k ≤ E + C_r + (k の前の byte)／U_r ≤` Mock の chunk k の最初の block の時刻（`readout_ns`）．`chunk_issue_ns` が `C_r` を含まない．1 GbE は測った表がないので T21b に入れない（値は INFERRED と comment．1 GbE を測ったら行を足す） | 刻みに `C_r` を入れる，chunk を port 数で縮めない，`U_r` が chunk の率を越える |
| T22 | `rm_21_an_off_line_has_no_segment_before_its_first_start`（timeline.rs） | `Line::off`：`streaming()` false，`bound_end()` None，`segment(T0)` が無い，最初の start の origin が `lattice(max(at, now + L, ready + L))`（前の cut の項がない：S24） | `Line::new` と同じ（T0 の segment がある） |
| T23 | `rm_21_an_off_line_after_an_end_stays_off`（timeline.rs） | 有限の segment を End で切った後 `streaming()` false（RX-1 E8 の型が off の line でも） | `on` を戻す |
| T24 | 層 1 の乱数（`rm_26_the_timeline_against_the_model` の三つ目の loop，`replay(seed)` 0..300．2b に置く：Astra M7） | `Line::off` と `RefLine::off` が同じ plan | 1.1 の規則の違い |

`check()`（`timeline.rs:435` の不変条件）に足す：off の line では T0 の segment がない．

## 4. Mock の rig（`crates/ezsdr-mock-radio/tests/mock_radio.rs` の Harness，x3xx の `rx_replay`．sub-step 2c）

Harness は今の `MemLink`（policy，容量）と新しい `run_due`（§0．今の `run_to_due`〈5874〉の代わり）を使う．pattern は `ramp`（sample index が code に出る）で，届いた block の中身が index と一致することを全ての test で確かめる（sample の同一性）．数は terms から計算する．

### 4.1 2c：record と届け方

| # | 列 | test | assert（観測） | 捕まえる |
|---|---|---|---|---|
| T25 | S26 | `mr_46_a_receive_replay_stream_starts_off` | `start` の後 `run_due(T0 + 1 s)`：block 0，row 0，clock の登録 0，Stop で `rx_stops_applied` 0．cold の値を送り，次の start の snapshot に入る | T0 の Stop の予約（今の unlinked の道）を使う，`Line::new` |
| T26 | S1 | `mr_46_one_segment_is_recorded_then_read_out` | block の時刻が `origin + i`，中身が ramp，最初の block の publish 時刻 ＝ `instant(n) + 2·w_r + readout(block 0 の byte)`，block j ＝ `E + readout(j の終わりまでの byte)`（1 ch と 2 ch．2 ch は 8 B/sample）．`jitter` の profile で block の区切りが host の同じ seed の run と同じ．clock の end ＝ `instant(n)`（最後の block の後）．row の `ended_at` ＝ `instant(n)`．stats の `rx_record_samples == n`，`rx_blocks`，`rx_samples` | 届け方の時刻（publish で record する，`C_r` の抜け，byte を 1 ch で数える），clock を cut で終える，読み出しで区切りを引き直す |
| T26b | S8（B＝0） | `mr_46_an_empty_readout_completes`（Neon M1） | `k_f` ＝ 0 と 1：block 0，clock の登録 0，`RX_OVERFLOW { overrun, lost: n }` が primary root の `O` の時刻，読み出しの end ＝ cut＋`2·w_r`＋`C_r`．同じ stream の次の start の origin ＝ `lattice(max(e, end + w_r + L))` | 空の読み出しが終わらず次の segment が始まらない，tail の clock の取り違え |
| T27 | S2，S3，S4 | `mr_46_start_rx_refusals_on_a_receive_replay_radio` | 三つの文（`MR-29: ` の前置き），refuse の後 Manifest の rx の行も `auth.next_due()` も変わらない（公開の観測だけ．Astra M4），同じ radio の host でない stream はない（受信 Replay は radio 全体） | parse の `record` を渡さない，refuse で予約する |
| T27b | S16f | `mr_46_the_next_ready_survives_the_prune`（Astra B2，Neon B2） | A の読み出しの end＋1 tick で同じ stream に B を予約（A の最後の step で prune が走った後）．B の origin ＝ `lattice(max(e, A_end + w_r + L))`（model）．B を A の end＋`w_r` − 1 で予約しても同じ床 | 読み終えた segment の end を消す（ready が `now` に落ちる） |
| T27d | S16i | `mr_46_three_bookings_on_one_stream_queue_in_order`（re-check M-2） | 一つの stream に A（録り中），B，C を続けて予約：B.origin ≥ A の読み出しの end＋`w_r`＋L，C.origin ≥ B の読み出しの end＋`w_r`＋L（model）．C の録りが B の読み出しと重ならない | 列の (3) が `find` で一つしか入れない（C の ready が A から計算される） |
| T27c | S16g | `mr_46_booking_order_not_stream_order_and_unlinked`（Astra B2） | s1 に先に A，s0 に後で X：X の読み出しの start ＝ A の読み出しの end（等号．model）．linked でない s2 に先に `start_rx`：block も row も無く，A の読み出しの start は s2 が無い run と同じ | 列を stream 番号の順に作る，unlinked の予約が列を塞ぐ |
| T28 | S5 | `mr_46_a_start_inside_a_segment_waits_for_its_readout` | B の origin ＝ `lattice(max(e, A の読み出しの end + w_r + L, …))`（model が計算）．B の最初の sample の中身は ramp の続き（index は B の origin から） | ready に掃除の `w_r` がない，ready を `now` のまま |
| T28b | S16h | `mr_46_a_cut_at_sample_zero_does_not_add_the_host_call`（D＝2040．Neon B3） | Stop が origin の前（cut は sample 0）の後に次の `start_rx`：origin ＝ `lattice(max(e, ready + L))`（model），host の call 2 000 sample と allowance 3 ms を足した値より約 23 ms 早い | `line()` が受信 Replay にも `rx_call_samples` と allowance を渡す |
| T29 | S5b，S5b′ | `mr_46_a_stop_moves_the_readout_but_not_the_booked_ready` | A を Stop：A の読み出しが `c_at + 2·w_r` から．B を予約した後に Stop：B の実際の origin が「予約のときの ready」で決まる値（model．Manifest の row の `origin` で見る：`line()` は読まない）で，A の読み出しの end ＋ w_r ≤ B.origin − L | 予約のときの ready を書き換える（RX-1 E3 の型の逆），列が単調でない |
| T29b | rollback，cleanup | `mr_46_a_failed_start_and_cleanup_reset_the_readout`（Neon m2） | `schedule_wakeup` を失敗させる start（今の rollback の test の作り方）の後に正しい start で segment を一つ録って読む：ready の床と列が前の run の値を持たない．`cleanup` の後に `prepare`＋`start` しても同じ | rollback（`lib.rs:3577-3603`）か `cleanup`（3648-3676）が `last_readout_end`／`readout_free_at`／`Readout` を残す |
| T30 | S6，S8e | `mr_46_a_stop_delivers_to_the_cut`（1 MS/s と D＝2040．1 ch と 2 ch．c は偶数，奇数〈3 501〉，n − 1．Astra M6，Neon m2） | `[O, c)` が全部両 channel で届く，tail なし，`rx_record_samples == c`，読み出しの時刻は 8 B/sample | Stop の words が満杯（B＝n），偽の overflow，奇数の c を偶数に丸める |
| T31 | S24 | `mr_46_an_untimed_first_start_is_not_short`（D＝2040，`samples` 1 000） | `START_LEAD_SHORT` も `LATE_COMMAND` もない．origin ＝ `lattice(now + L)` | 前の cut の項（T0 の Stop） |
| T32 | S25 | `mr_46_readouts_are_one_at_a_time_in_booking_order` | s0 に長い A（先に予約），s1 に短い X．X の読み出しの start ＝ A の読み出しの end（**等号**．X の最初の block の publish の tick ＝ A_end ＋ `readout(X の block 0 の byte)`：`run_due` の記録で見る．Astra M5）．s1 の次の segment の origin は X の読み出しの end＋`w_r`＋L から | 列が stream ごと（並列），終わった順，二つ目の読み出しが一 tick ずれる |
| T33 | S27 | `mr_46_the_first_segment_uses_the_declared_clock` | 最初の segment の block の `ClockDomain` が prepare で宣言した id，二つ目は新しい id．schedule の `at` は宣言の clock で解ける（KC-16） | 新しい handle を作る（Spec の時刻が解けない） |
| T34 | S31 | `mr_35_receive_replay_codes_match_the_host`（mock_channel/replay.rs に置く） | channel mode の同じ送信の場面を host の radio と受信 Replay の radio で：sample index ごとに同じ code，head，`rx_clipped`．二つ目の場合として受信の `sim.radios` の段（状態を持つ組み込み，例 `fir` か `dc_notch`）と RF 前段（`mock_channel/front_end.rs` の test の前段 `test.fe`）を置き，二つの segment にわたって同じ code，同じ `impairment_*`．段の `begin` の回数と時刻（segment の最初の sample），段の呼び出しの数が cut の前（録るとき）に揃い，読み出しの間は増えないことを段の側の記録で見る（Astra M4，re-check Neon m3） | code の計算を二つにする，読み出しの時に計算する，段の `begin` を読み出しの時にする（二つ目の segment で状態がずれる） |
| T34b | S32 | `mr_46_a_stage_failure_while_recording_stops_the_readout_too` | 非有限を返す段（`mock_channel/radios.rs:536-569` の，決めた呼び出しで NaN を書く test の段）を受信 Replay の channel に置く．record 中に失敗：`run_due` の記録で失敗の step が MR-44 の文の `Err`，以後どの stream の block も publish されない（別の stream の読み出し中の segment も止まる）．`stop(Orderly)` は `RX_UNREAD`（録れて届いていない分）を出してから誤りを返し，`stop(Abort)` は tail を出さない（Neon M3） | 読み出しの wake が失敗の印を見ない（失敗の後に block が出る），失敗の後の orderly で unread を落とす |
| T35 | S19 | `mr_46_a_full_block_link_discards_during_readout` | `MemLink(Block, 容量 1)`：(a) block 0 の前に link を満たしておく（block 0 から `Full`．clock は登録され `LINK_BACKPRESSURE` の時刻が segment の clock で解ける．Neon M1），(b) 途中で一度 link を空け（受けた block を数えてから drain），次の block に `GAP_BEFORE` と lost，`LINK_BACKPRESSURE` は segment に一つ，`rx_link_discarded_samples`，(c) 読み出し中に orderly の終わり：unread ＝ c − P で，P は捨てた block を含む．受けた数は最後に link を drain して数える（Astra M5） | `Full` を無視して黙って捨てる，P を受けた block だけで数える，block 0 で clock を登録しない |
| T36 | drop-class | `mr_46_drop_class_links_count_their_own_drops` | `DropOldest` の link で link が数え，Radio の discard は 0 | 二重に数える |
| T37 | S28，S29 | `mr_46_stats_keys_only_on_a_receive_replay_radio` | `rx_record_samples`，`rx_readout_retries`（0），`rx_unread_samples` は受信 Replay radio の stats だけ．`stats` の JSON の今の十四の鍵（`impairment_*` を含む．`lib.rs:673`）は変わらない | 鍵を全 radio に足す（既存の Manifest の test が壊れる） |

### 4.2 2c：fault と終わり（v2 の 2d は 2c に入れた）

| # | 列 | test | assert | 捕まえる |
|---|---|---|---|---|
| T38 | S7 | `mr_46_abort_while_recording_leaves_nothing` | record 中の abort：block 0，row 0，tail 0，`rx_record_samples` 0 | `undelivered` を record で進める（cut が 0 でない：RX-1 E11） |
| T39 | S7 | `mr_46_abort_while_reading_keeps_what_was_published` | 読み出し中の abort：`stop` の前の step までに publish した block だけ（`stop` の中の publish 0），tail なし，clock の end ＝ `instant(c)` | abort で読み出しを続ける，tail を出す |
| T40 | S8 | `mr_46_an_overrun_stops_the_record` | `k_f` ＝ n（上限の時刻ちょうど）は当たらず `applied: false, lost: 0`，`[0, n)` が全部届く（re-check m-2）．`k_f` ＝ 2，3，途中の奇数と偶数，n − 1（n − 1 で B ＝ n − 2，`RX_OVERFLOW { lost: 2 }`．panic しない．Neon B1）．`k_f` ＝ 0，1 は T26b．`[0, B)` が届く（B は model），読み出しは上限の時刻＋`2·w_r` から，最後の block の後に `RX_OVERFLOW { overrun, lost: n − B }`（時刻は sample B），fault の行 `applied: true, lost: n − B`．`k_g` の再開がない．段の呼び出しの数が `k_f` の後に増えない | host の overrun の道（`k_g` で再開）を使う，最後の word の数え方，満杯の分岐，録りが止まった後も計算する |
| T41 | S8b | `mr_46_a_sequence_error_does_not_apply` | 行 `applied: false, lost: 0`，block と event は fault のない run と同じ | host の sequence error を当てる |
| T42 | S8c | `mr_46_device_lost_while_recording_and_while_reading` | record 中：row は loss の時刻で終わり，block 0，tail 0，step は `DeviceLost`．読み出し中：publish 済みだけ，tail 0 | loss で tail を出す，loss の後に publish |
| T43 | S8d | `mr_46_a_stop_after_an_overrun`（2 ch，n＝1 000，`k_f`＝79，二発目の overrun，sequence error，c＝501，End．Astra M3） | B＝78，届くのは `[0, 78)`．行は 922，`applied: false, lost: 0`，`applied: false, lost: 0`．tail は `RX_OVERFLOW { lost: 423 }`（sample 78） | Stop で words を満杯に戻す，二発目が B を動かす，sequence を当てる |
| T43b | S8d（2 stream） | `mr_46_a_fault_goes_to_the_lowest_stream_still_recording`（re-check M-1） | s0 と s1 が録り中に overrun → s0 に当たる（`applied: true`）．s0 の録りが止まって論理の cut を待つ間に二発目 → s1 に当たる（`applied: true`，s1 の B が縮む，s0 の B と行は変わらない）．s1 も止まった後（どちらも録り中でない）の三発目 → `applied: false, lost: 0` | 今の `rx_runs` のまま選ぶ（止まった s0 に当たり s1 が溢れない），止まった stream の B を取り直す |
| T44 | S16 | `mr_46_run_end_while_recording_reports_unread` | `RX_UNREAD { lost: B }`（P＝0），時刻は primary root の `O + 0`（録り中の segment には clock がまだ無い：brief §1 の 25．re-check m-3），clock の登録も end も無い，row は End の cut，`rx_unread_samples` | 読み出しを始める，tail の時刻の domain |
| T45 | S1b，S16b | `mr_46_run_end_while_reading_reports_the_rest`（Astra B1） | 三つの場合で P を見る：block j の期限が T より前で step 済み → 届く，期限 ＝ T で T の step の前に `stop` → 届かず unread，期限 ＝ T で T の step の後に `stop` → 届く．`stop` の中で publish 0（Delivery の数が `stop` の前後で同じ），`RX_UNREAD { lost: c − P }`（時刻は sample P，segment の clock），`stop` の後の `auth.next_due()` は高々 `Some(now)`（`stop_at(Orderly)` の MA-7 の drain の wake：`lib.rs:1866-1872`）で，`step(now)` が受信 Replay の block を出さず，その後は `None`（読み出しの wake がない．re-check Neon m2），clock の end ＝ `instant(c)` | `stop` の `advance(now)` が読み出しの block を出す（設計 §8.3 に反する），P を予定から数える（RX-1 E4），stop の後の wake |
| T46 | S16c | `mr_46_run_end_before_the_first_start` | 予約だけで終わる：何もない | 始まっていない segment に unread |
| T47 | S16d | `mr_46_run_end_while_queued` | s1 の X が A の後ろで待つ：`RX_UNREAD { lost: B_X }` | 列で待つ segment を落とす |
| T48 | S16e | `mr_46_run_end_after_an_overrun_reports_both` | unread と overflow の両方，lost の和 ＝ c − P | どちらかだけ |
| T49 | Run の終わり（全部読めた後） | `mr_46_run_end_after_the_readout_is_quiet` | tail なし，stats の unread 0 | 済んだ segment に unread |
| T53 | S33 | `mr_46_a_refused_start_keeps_the_staged_values`（Astra M8） | cold の値を送り，`samples` の無い `start_rx` を refuse させ，値を変えて正しい `start_rx`：row の `values` は二つ目の値．refuse は block も row も作らない | refuse で staged を消すか snapshot する |
| T50 | 終わりの判定 | `mr_46_the_end_is_read_from_the_stop_mode` | 読み出し中の同じ時刻（読み出しの block の期限でない tick）に，orderly と abort と loss で tail の有無だけが違い，clock の end と row は同じ | `losing`／`started` を別々に読む（RX-1 E5・E7） |

## 5. 乱数の層（sub-step 2d）

### 5.1 層 2：Mock 対 `RefReplay`（`mr_46_receive_replay_against_the_model`，Mock `tests/timeline.rs` の隣に `tests/rx_replay.rs`）
- `replay(seed)` を 0..500（1 本と 2 本の stream）．Mock に Action と fault を送り，`run_due(Run の終わり)` の後 `stop(mode)`（`stop` の前に Run の終わりの tick を step するかを seed で選ぶ：T45 の三つの場合）．
- 比べるもの：block ごとの `(stream, origin, first, len, publish_at, flags)`，中身は ramp の index と一致，event（kind，source，時刻，payload），Manifest の rx の行（`origin`，`ended_at`，`sequence`，`values`：`lib.rs:1644-1664`），stats の三つ，fault の行の `applied` と `lost`，`run_due` の各 step の `Ok`／`Err`．`line()` は private なので読まない（plan の一致は層 1 の T24 が持つ．Astra M4）．
- 単調の assert（1.2）は model の中で．
- coverage（Mock が出したもので数える）：上限で切れた segment ≥ 100，Stop で切れた ≥ 40，読み出しの列で待った（publish の start ＞ ready）≥ 30，2 本で読み出しが入れ替わらなかった（S25 の形）≥ 10，overrun ≥ 30，Run の終わりの unread ≥ 30（record 中 ≥ 10，列で待つ ≥ 5，読み出し中 ≥ 10），abort ≥ 20，loss ≥ 5，refuse（必須，align）≥ 20，空の読み出し（B＝0）≥ 5，`k_f = n − 1` ≥ 3，二発目の overrun ≥ 5，予約の順が stream 番号と逆 ≥ 10，unlinked の予約 ≥ 5，2 ch ≥ 20，読み終えた直後（掃除の中）の予約 ≥ 10，一つの stream に 3 個以上の予約 ≥ 10，止まった stream の後の録り中の stream に当たった fault ≥ 5．
- 捕まえる：Mock の配線（ready，列，届け方，tail，stats）が model と違うこと．乱数の層は `sim.radios` を使わない（段と RF 前段は T34，T34b）．層は 2d で書く（2c で Mock が受けた後）．failing-first は 2c の rig の test が持つ．
- 時間：1 本の列は virtual time なので短い（INFERRED．重ければ seed を 300 に）．

### 5.2 RX-1 の層への影響
- `rm_26_the_timeline_against_mockradio`（Mock `tests/timeline.rs:237`）と uhd の層は受信 Replay を使わないので変わらない．`replay(seed)` は RX-1 の generator の salt と別なので，既存の seed の列は同じ．
- RX-1 の generator の `Op`，`Terms` と `RefLine` は再利用できる（`RefLine::start` は ready を入力に取る：model.rs:153）．`Sequence` は stream と終わり方を持たないので受信 Replay は `ReplaySequence`（1.2）．RefLine に足すのは `initially_on`（1.1）だけ．`RefReplay` は新しい層で，RefLine の規則に口を出さない．

## 6. parity

- Mock ↔ UHD の parity は RX-4（UHD が `rx_replay` を受けるまで比べるものがない）．RX-2 では：
  - **T51** `parity_receive_replay_is_refused_by_uhd_until_rx4`（`ezsdr-acceptance/tests/parity.rs`）：同じ binding で Mock は受け，UHD は `UR-5` の文で refuse．RX-4 で本物の parity に置き換える印．
  - **T52** `parity_receive_replay_vocabulary`：`Description::capabilities` と envelope が両 Provider の共通の関数から出る（UHD 側は `rx_replay` false の今の値が変わらない）．
- 8c の parity（`tx_replay`）と RX-1 の parity は変わらない．

## 7. 変わる既存の test（全部 2a か，その行を壊す段の中で直す．Astra M7，Neon M2）

| test | 段 | 変わること | 理由 |
|---|---|---|---|
| `x3xx.rs`（acceptance）の selector の鍵の数 | 2a | 7 → 8 | `SELECTOR_KEYS` |
| `mr_02_from_binding_refusals`，`mr_38_keys_is_an_unknown_selector_key` | 2a | `rx_replay` の行 | MR-2 の表 |
| `rm_20` の schema の数（12 → 13）と envelope の golden | 2a | `rx_unread_payload`，`replay.rx` | schema |
| `ezsdr-radio/tests/channels.rs:243-248` `rm_28_the_layout_analysis_cases` | 2a | `Layout::X3xx` の分解に `rx_replay`（`..` は使わず field を足す） | `Layout::X3xx` の field |
| `ezsdr-radio/tests/radio_model.rs:85`，`:101`（kind の数 9 → 10），`:100`（鍵の数 36 → 40），`rm_04_the_key_table_is_exactly_the_declared_one`（106-），`rm_10_the_kinds_are_registered_under_radio_with_their_defaults`（166-） | 2a | 四つの鍵と `RX_UNREAD` の行 | RM-4，RM-10 |
| `ezsdr-radio/src/lib.rs:893-908` `rx1_start_rx_samples_parses_one_int_of_at_least_1`（v2 は所在を `radio_model.rs` と誤記） | 2a | 引数 `None` を足す | 署名 |
| `ezsdr-radio/src/channels.rs:515-517` `envelope` を使う test | 2a | `replay` が `{ tx, rx }` | RM-20 |
| `channels.rs` の `replay_values` の test | 2a | port の refuse の場合を足す | brief §1 の 2 |
| Mock の stats の golden（Manifest） | — | 変わらない（受信 Replay radio だけ鍵を足す）．変わったら誤り | T37 |
| `measurement.v1.json` | — | 変わらない（鍵を列挙しない） | Neon m2 |
| hardware test | — | 変わらない（brief §7） | — |

## 8. mutation の行

### 8.1 新しい行（`RX2-n`．anchor はちょうど一度，`remote_mutate.py` で回す．名前は規則 ID を持つ）

| 行 | file | mutant | 殺す test |
|---|---|---|---|
| RX2-1 | channels.rs | `rx_replay` の Bool の確かめを外す | T1 |
| RX2-2 | channels.rs | `plan_dram` に rx を 0 で渡す | T3 |
| RX2-3 | channels.rs | `PortsExceeded` を飛ばす（`.ok()` に戻す） | T2 |
| RX2-4 | channels.rs | 受信 Replay の capability の条件を `tx_replay` で読む | T4 |
| RX2-5 | channels.rs | RM-32 の受信の除外を外す | T7 |
| RX2-6 | measurement.rs | `record_align_samples` の rule を `UpperBound` に | T5 |
| RX2-7 | lib.rs | parse で必須の確かめを外す | T8，T27 |
| RX2-8 | lib.rs | 上限の `>` を `>=` に | T8（max ちょうどを受ける行．Astra m1） |
| RX2-9 | lib.rs | align の確かめを外す | T8 |
| RX2-10 | lib.rs | 知らない鍵と align の順を入れ替える | T8 |
| RX2-11 | provider/mod.rs | UHD の一時の refuse を外す | T10，T51（§6 の parity） |
| RX2-12 | Mock | `rx_window_ticks` の呼び出しに spp の代わりに `self.profile.block_len()` を渡す（関数は block_len を取らないので呼び出しを壊す．Astra m1） | T26，T28 |
| RX2-13 | replay.rs | `readout_ns` の切り上げを切り捨てに | T13 |
| RX2-14 | replay.rs | 列の `max(prev_end, ready)` を `ready` に | T14，T32 |
| RX2-15 | replay.rs | 列を `ready` で並べる（終わった順） | T15，T32 |
| RX2-16 | replay.rs | `rx_ready` の `+ w` を外す | T16，T28 |
| RX2-17 | replay.rs | `guaranteed_end` の満杯の条件を外す（常に最後の word を外す） | T18，T26 |
| RX2-18 | replay.rs | `stop_words` を上限に（満杯）．もう一行：`stop_words` に `+ 1` | T18（最小性．Astra m1），T30 |
| RX2-19 | replay.rs | 区間の `B = min(c, …)` の `min` を外す | T19 |
| RX2-20 | replay.rs | `RunEnd` の unread を外す | T20，T45 |
| RX2-21 | replay.rs | `Delivered` で unread を出す | T20，T49 |
| RX2-22 | timeline.rs | `Line::off` の `running` を T0 の segment に | T22，T25，T31 |
| RX2-23 | Mock | record で `undelivered` を進める | T38 |
| RX2-24 | Mock | 届け方の時刻から `C_r` を外す | T26，層 2 |
| RX2-25 | Mock | 読み出しの start の `2·w_r` を `w_r` に | T26，層 2 |
| RX2-26 | Mock | B の予約の ready を A の Stop で書き換える | T29 |
| RX2-27 | Mock | clock の end を cut の時に | T26 |
| RX2-28 | Mock | 最初の segment に新しい handle | T33 |
| RX2-29 | Mock | overrun で host の再開（`k_g`）を使う | T40 |
| RX2-30 | Mock | Run の終わりで abort にも unread を出す | T39，T50 |
| RX2-31 | Mock | stop の後に読み出しの wake を残す | T45（`step(now)` の後の `auth.next_due()` が `None`．Astra m1，Neon m2） |
| RX2-32 | Mock | `Full` を受けたとき discard を数えない | T35 |
| RX2-33 | Mock | stats の三つを全 radio に | T37 |
| RX2-34 | Mock | P を予定（列の end）から数える | T45，層 2 |
| RX2-35 | replay.rs | `guaranteed_end` の満杯の分岐を overrun にも当てる．もう一行：満杯の分岐を `!overrun` でなく「上限で切れた」だけにする（Stop の満杯を外す） | T18，T40（`k_f = n − 1`），T30（c ＝ n − 1） |
| RX2-36 | replay.rs | `chunk_issue_ns` に `C_r` を足す | T21b |
| RX2-37 | Mock | `stop` の `advance(now)` で読み出しの block を出す | T45，T39 |
| RX2-38 | Mock | `Readout` を消すとき `last_readout_end` を書かない | T27b，T26b |
| RX2-39 | Mock | 列に linked でない stream の plan を入れる | T27c |
| RX2-40 | Mock | 受信 Replay の `line()` に `rx_call_samples` と allowance を渡す | T28b |
| RX2-41 | Mock | 空の読み出しで `Readout` を消さない | T26b |
| RX2-42 | Mock | 録りが止まった後の二発目の overrun で B を取り直す | T43 |
| RX2-43 | Mock | `cleanup` で `readout_free_at` を初期化しない | T29b |
| RX2-44 | Mock | 読み出しの byte を channel 数で掛けない | T26（2 ch），T30 |
| RX2-45 | Mock | 段の失敗の後の orderly で `RX_UNREAD` を出さない | T34b |
| RX2-46 | replay.rs | `readout_schedule` が `free_at` を見ない | T14 |
| RX2-47 | Mock | 読み出しの block 0 の前に clock を登録しない（`Full` で登録を飛ばす） | T35 (a) |
| RX2-48 | Mock | refuse の `start_rx` で staged を snapshot する | T53 |
| RX2-49 | Mock | 受信 Replay の fault の stream を今の `rx_runs` のまま選ぶ（`recorded_to` を見ない） | T43b，層 2 |
| RX2-50 | Mock | 列の (3) を `find` で一つにする | T27d，層 2 |

### 8.2 既存の行の anchor（その段で直す．old／new の意味を保つ．`rules.py --base <段の始まり>` が 0 件）
- `replay_values`（channels.rs:445-461）の行（8c の `RP`／`RM-40` の行）：`plan_dram` の呼び出しの形が変わる．
- `throughput`（channels.rs:823-853）の RM-32 の行．
- `start_rx_samples`（lib.rs:48-58）の RX-1 の行（`RX1-n` の parse の行）：署名が変わる．
- Mock の `start_rx` の arm（2355-2384），`emit_rx_until`／`publish_rx`（885-1125．分ける），`rx_settle`（1915-1968），`stop`（3608-3644），`start`（3527-3607），`line`（2281-2297），`rx_runs`（1126-1136），`cleanup`（3648-3676）を anchor にする MR-27／MR-29／MR-43／RX1 の行と，plan 36 の S1a〜C の行（段，RF 前段，失敗の印，`impairment_*`）．
- `d096f343` で数えた anchor：RX-2 が触る Mock の関数に計 115 行（`publish_rx` 40，`emit_rx_until` 16，`from_binding` 13，`stop_at` 9，`start_rx` の arm 8，`rx_settle` 6，`apply_rx_fault` 6，`advance` 6，`stop` 5，`schedule_wakeup` 3，`rx_begin` 2，`start` 1）．v1 の「約 10」は plan 36 の前の見込みで誤り．`publish_rx` を分けても文字列が残る行は壊れないが，実装者が `rules.py` で壊れた行を一覧にして報告する．plan 36 の行（S1a〜C）が壊れたら，その行の意味（段の失敗の印，`begin` の理由，前段の窓）を保って直す．

## 9. gate

- 各 sub-step：`cargo fmt --all`，`cargo test --workspace --no-run`，**`cargo test --workspace`（既存の test が段の終わりに green．§7 の行はその段で直す．Astra M7）**，`rules.py --base <段の始まり>` 0 件．段の順：2a（記述，Vocabulary，既存の test の直し）→ 2b（`replay.rs`，`Line::off`，`RefLine::off`，T24 が使う `ReplaySequence` と `replay(seed)`，T12〜T24）→ 2c（Mock の全部，T25〜T53．`from_binding` の一時 refuse は 2c の最後の commit で消す）→ 2d（`RefReplay`，層 2，parity，spec の文）．
- 2d の後：`remote_mutate.py all` で RX2-n と直した行が全部殺されること（生き残りは test を足すか，等価なら理由を書いて行を消す）．
- `gate.py --mutation all --base <RX-2 の始まり>`．旧い条件「R2，R10 の結果の後」は満たされた（R2 PASS，R10 の chunk 読み 12/12 PASS．10 GbE，X300 #1：brief §7）．今の条件は **owner が Q-C（`U_r`，`C_r`，chunk）を決めた後**（T21 に値を入れ，T21b が通ってから）．R3b（RX-5）で値が変われば T21 を直し，その段で再 gate．
- 記録：brief，この test plan（直した版），処分（D／E），gate.json を `plan/phase8c/reviews/rx2-*` に．

## 10. RX-0 の bench（12-21）の結果と test

| bench | 結果（brief §7） | test |
|---|---|---|
| R1（始まりのずれ，head） | onset は D 12 値で一 sample 一致，head は host と同じ（VERIFIED） | 変わらない．T34 は時刻のずれの定数なし，T26 の中身の index は `origin + i` のまま |
| R1（tone，1 GbE） | D＝20〜2040 の 5 値で PASS．D＝1〜4 は host も同じ途切れ．D＝5，10，100 の tone と 1 GbE は未 | 変わらない（Mock は host と同じ code の関数．T34 が示す） |
| R3a（時刻の印，STOP の後） | VERIFIED（9/9） | RX-2 は変わらない（RX-4 の読み直しの test の前提） |
| R3a の fit（`C_r`，`U_r`） | `C_r` 1.854 ms＋命令ごと 0.2444 ms＋1.0429 ms/MB（Sink なし） | T21 の値だけ（Q-C）．他は terms から計算 |
| R3a の chunk ごとの行（`RXCHUNK attempt=0`） | 一 port の一 chunk の最大：256 KiB 0.656，1 MiB 1.630，4 MiB 5.241 ms | T21b の表（bench の値を test に書く唯一の所．出所を comment に） |
| R5，R9（掃除の後の中身） | R5 は VERIFIED（12/12）．R9 は回数と fullness だけ（雑音） | 変わらない．T28，T29，T32，層 2 の S5 の形は受ける期待のまま |
| R5，R9（掃除の時間） | Stop の後は `w_r` ＋ ≤ 0.8 ms．overrun の後は 2 回（時間は未） | 今は変わらない（code に `shortcut:`）．RX-4 で掃除の項を `2·w_r` にするなら `rx_ready` の引数と T16，T28，RX2-16 の mutant（期待は model と関数から出る） |
| R6（窓） | VERIFIED（18/18．F > 0 は `2·w_r` の 0.45 倍以下．短い record は最大 0.629 ms） | 変わらない．T12，T14，T26，T28，T29 と RX2-25 はそのまま |
| R2，R10（書きの帯域） | VERIFIED（R2 誤り 0，R10 の chunk 読み 12/12） | 変わらない．T7 は受ける期待のまま |
| R9（満杯の fullness） | 領域ちょうど | 変わらない（T18，T40） |
| R10（一命令 512 MB） | host の UDP rcvbuf で落ちる | RX-2 にはない（Mock は chunk を持たない）．RX-3／RX-4 の test plan に chunk の上限の test |

## 11. plan review の指摘と test（v3）

| 指摘 | test |
|---|---|
| Astra B1 | T39，T45（三つの場合と `stop` の中の publish 0），RX2-37 |
| Astra B2，Neon B2 | T27b，T27c，T29b，RX2-38，39，43 |
| Astra M1 | T21，T21b，RX2-36 |
| Astra M2 | §1.2 の境界の表，T18，T19，T26b，T40 |
| Astra M3，Neon B1 | T18，T40，T43，RX2-35，42 |
| Astra M4 | §1.2 の `ReplaySequence`，§0 の観測（`line()` を読まない），T27，T29，§5.1 |
| Astra M5 | §0 の `run_due`，T32（等号），T35（drain） |
| Astra M6 | T19b，T26（2 ch），T30（奇数 c，2 ch），RX2-44 |
| Astra M7，Neon M2 | §7（段と所在），§9（段ごとに `cargo test --workspace`），T24 を 2b に |
| Astra M8 | T53，RX2-48．範囲の文は brief §10 |
| Astra m1 | T8（max ちょうど），T12，T18（最小性），T45（`next_due`），RX2-8，12，18，31 |
| Astra m2 | §10 の表 |
| Neon B3 | T28b，RX2-40 |
| Neon M1 | T26b，T35 (a)，RX2-41，47 |
| Neon M3 | T34b，RX2-45．`C_r` は T21，T21b |
| Neon m2 | T29b，T30，§7 の `measurement.v1.json` |
| re-check M-1（Opus，Neon） | §1.2 の `faults` と当てる規則，§2，T43b，RX2-49 |
| re-check M-2（Opus，Neon） | T27d，§5.1 の coverage，RX2-50 |
| re-check の Minor | T21（関数），T21b（`p·t`），T34（`begin`），T40（`k_f = n`），T44（clock），T45 と RX2-31（drain の wake），T50，§1.2（`call = 0`），§9（2b の型） |
