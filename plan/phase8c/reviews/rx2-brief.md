# RX-2：Radio Model と Mock の受信 Replay — brief（v3：plan review〈Astra，Neon〉の処分を入れた）

**危険：あり**．fake と実機の境の宣言（Mock が受信 Replay radio を演じる：録る時刻，届く時刻，`readout_ns`，`w_r`，分け前）と lifecycle（segment が record → 静まり → 読み出しの列 → 読み出し → 掃除と進み，Run の終わり・abort・loss でどこからでも切れる）を新しく作る（AGENTS.md §9 step 1）．test plan（`rx2-test-plan.md`）と plan review が要る．
設計：`plan/phase8c/02-rx-replay.md`（以下「設計」）§4.1〜4.5，§6.1〜6.7，§7.1〜7.4，§8.3，§9.1，§10，§12，§14.1〜14.3，末尾の owner の決定（Q1〜Q6，v2-1〜v2-8，v2-2′，再確認-A・B）．
前提：RX-1 は main `a794469e` に着地（`Kind::Start { bound }`，`start_rx_samples`，`Line::bound_end`，有限の segment は streaming でない，RM-21 の拒否の文は owner 12-19）．RX-2 の始まりは今の `origin/main`（`d096f343`．RX-1 の後に plan 36 の S1a・S1b・U・C と plan 37 の K が着地）．`ezsdr-radio`，UHD の `provider/`・`control.rs`・`tests/hardware.rs`，`schemas/radio`，Kernel の `pipeline.rs` は `a794469e` から変わっていない（`git diff --stat` で VERIFIED）ので，その行番号はそのまま．Mock の `lib.rs`（plan 36 で約 600 行増）と Kernel の `domain.rs`，`python/ezsdr/session.py` は読み直した行に直した（§12）．
RX-0 の bench（12-21，午前と流し直し．記録 `plan/phase8c/reviews/rx0-bench-2026-12-21.md`，生の log `~/.cache/ezsdr-bench/2026-12-21-rx0/`）の結果は §7，§8 に入れた．owner の決定 Q-A（読み出しは予約の順に一本ずつ），Q-B（`Full` は RM-38 で捨てる）は 12-19，spp 2 032 は 12-21（設計の末尾の表）．
書いた人：Opus（読むだけ），2026-12-19．v2（bench）と v3（plan review の処分 `rx2-dispositions.md`）は 2026-12-21．指摘ごとの直し先は §13．

## 1. 何をするか（推す形一つ）

受信 Replay radio を Radio Model（`ezsdr-radio`）と MockRadio に入れる．規則（分け前，`w_r`，読み出しの時間と列，次の segment の ready，区間の分け方，tail）は `ezsdr_radio` に一度だけ書き，Mock はそれを呼ぶ（RX-4 の UHD も同じ関数を呼ぶ．`mech:radio-rule-implemented-twice` の答え）．Mock は「録るときに計算して貯め，cut の後に宣言の速さで届ける」．UHD Module は RX-4 まで `rx_replay: true` を refuse する．

**A. Radio Model（`ezsdr-radio`）**
1. **selector**：`rx_replay`（Bool，radio 全体，省くと false）を `channels::from_selector_with` で読み（`tx_replay` の隣，`channels.rs:212-216` と同じ形の文 ``the layout's `rx_replay` must be a Bool``），`Layout::X3xx` に `rx_replay: bool` を足す．`x3xx::SELECTOR_KEYS`（`x3xx.rs:23`）に足す（8 個）．`ideal` は今どおり知らない鍵で refuse（Mock `lib.rs:618-626`：x3xx の鍵は `x3xx` だけ）．
2. **分け前と port**：`replay_values`（`channels.rs:445-461`）を「device ごとに `plan_dram(mem, word, tx_replay ? tx_p : 0, rx_replay ? rx_p : 0, ports)`」にする（今は rx に 0 を渡す）．`PortsExceeded` は今の `filter_map(.ok())` で飛ばさず（その shortcut の前提「2 slot では届かない」は受信を数えると崩れる），`check_layout` の後で construction の refuse：`RM-40: device <d> needs <n> Replay ports (<t> transmit, <r> receive channel(s)); its Replay block has 2`（設計 §4.3 の文．複数形の扱いは実装者が文を一つに決め test で固定）．送信の `repeat_max_samples` は送信 port のある device の，受信の `record_max_samples` は受信 port のある device の，一番小さい分け前（同じ device に送受があれば両方 134 213 632）．
3. **terms と envelope**：`x3xx::ReplayRxTerms { record_max_samples, record_align_samples, rx_readout_bytes_per_s, rx_readout_fixed_ns }`（`#[serde(deny_unknown_fields)]`，`ReplayTxTerms`（`x3xx.rs:454`）と同じ形）．`ReplayTerms`（470）に `rx: Option<ReplayRxTerms>` を足す（`tx` と同じく省けば書かない）．`Description` に `rx_replay: Option<ReplayRxTerms>`：`rx_replay` が on で受信 channel のある device があるときだけ `Some`（`tx_replay` の `None` terms と同じ扱い：`channels.rs:443-444`）．`envelope()`（515）は `replay: { tx?, rx? }`．`schemas/radio/envelope.v1.json` を生成し直す．値は `x3xx::replay_rx_terms(link_gbps, dram)`（`U_r`，`C_r` の値は owner の問い Q-C：§11）．
4. **capability**（RM-29）：受信 Replay radio だけが `radio.rx.record_max_samples`，`radio.rx.record_align_samples`，`radio.perf.rx_readout_bytes_per_s`，`radio.perf.rx_readout_fixed_ns` を `One` で宣言する（`capabilities()` の送信 Replay の五つ（`channels.rs:584-597`）の隣）．`keys` に四つ，`radio_keys()`（`lib.rs:186`）に `Int, false, Reject, None` の `KeyDecl` 四つ（RM-4 の表）．三段の鍵なので `concrete`（`lib.rs:377-396`，四段だけを読む）に当たらない（VERIFIED）．RM-35 の規則（`measurement::rule`，`measurement.rs:294`）：`UpperBound`，`Multiple`，`UpperBound`，`LowerBound`．`worst`（379-383 の隣）は `description.rx_replay?` から．
5. **RM-32**：`throughput`（`channels.rs:823-853`）で `direction == Rx && self.rx_replay.is_some()` なら和を取らない（送信 Replay の 827 と同じ形）．
6. **parser**：`start_rx_samples(params, record: Option<RecordLimits>)`（`lib.rs:48`）．`RecordLimits { max_samples, align_samples }` は `Description.rx_replay` から．順は **知らない鍵 → （`record` があり鍵がない）必須 → Int ≥ 1 → 上限 → align**．文は設計 §4.3 のとおり：`RM-12: start_rx on a receive Replay radio needs radio.rx.samples, the samples to record`，`RM-12: start_rx radio.rx.samples <n> is more than the <m> samples the device memory holds per channel of this stream (radio.rx.record_max_samples)`，`RM-12: start_rx radio.rx.samples <n> is not a multiple of <a> (radio.rx.record_align_samples)`．UHD の呼び出し（`control.rs:535`）は `None` を渡す（UHD は RX-4 まで `rx_replay` を refuse する：8）．
7. **新しい kind**：`kinds::RX_UNREAD = "radio.RX_UNREAD"`，severity warning，reaction mark_artifact（v2-3 の「RM-17 の形」を `RX_OVERFLOW` と同じ表の値と読む．orchestrator が記録），control 道（`emit_control`），source は stream の node（RM-11 の `RX_OVERFLOW` と同じ），時刻は最初の届いていない sample（clock がなければ primary root）．`payloads::RxUnreadPayload { lost: u64 }`，schema `schemas/radio/rx_unread_payload.v1.json`（`lib.rs:859-873` の表に一行．RM-20 の「twelve files」は十三に）．
8. **UHD の一時の refuse**：`ezsdr_radio_uhd::layout`（`provider/mod.rs:261-263`，server が device を開く前に呼ぶ）で `rx_replay` が true なら `UR-5: rx_replay is not available on the UHD Module yet` で refuse（RX-4 で消す）．Mock だけが受ける間は「Mock が実機より緩い」のではなく「UHD Module が実機より狭い」（X300 は録れる：B10）．

**B. 純粋な規則（`ezsdr_radio::replay`，状態も時計もない．RM-40 の箇条に足す）**
9. `rx_window_ticks(spp, ratio, allowance, cap) = x3xx::rx_wait_ticks(spp, spp, ratio, allowance, cap)`：`w_r`．block_len を渡さない（設計 §6.1．RM-17 の `w` と違う）．Mock は Replay の道の spp（2 032．host の道の `x3xx::RX_PACKET_SAMPLES` 1 996 とは別の定数．owner 2026-12-21，RX-0 の bench）．値：200 MS/s 3.010 ms，1 MS/s 5.032 ms，D＝2040 23.726 ms（bench の `RXFACTS w_r_ms` と一致．2 032 × 刻み＋3 ms，上限 100 ms の下）．
10. `readout_ns(terms, bytes) = C_r + ceil(bytes × 10⁹ / U_r)`（`upload_ns`，`replay.rs:96-99` と同じ形．飽和）．
10b. **読み出しの刻みと chunk（RX-2 で決める．設計 §6.5 の刻みの直し．Astra M1）**．規則は「**どの block も，Mock の時刻が実機の時刻より早くない**（全ての prefix で）」．実機（RX-4 の Module）は chunk を stream の全 port で読み終えてから，その chunk の block を出す．
   - Mock（と宣言）：block j は `E + C_r + ceil(j の終わりまでの byte × 10⁹ / U_r)`（設計 §9.1 のまま．byte は全 channel）．
   - Module の刻み：chunk k（全 port）の命令は `E + ceil(k の前の byte × 10⁹ / U_r)` より前に出さない．**設計 §6.5 の「始まり＋`C_r`＋…」から `C_r` を外す**（`C_r` を刻みに入れると，chunk ごとに Mock の最初の block が一 chunk の読みの分だけ早くなり，`C_r` の値では直らない：§11 の退けた案 (a)）．
   - chunk の条件：port ごとの chunk を s sample，一 port で一 chunk を読む最悪の時間を `t(s)`，stream の port 数を p として，(i) `p · t(s) ≤ C_r`，(ii) `4·s ／ t(s) ≥ U_r`．(i) を満たさなければ s を小さくする（**port 数で chunk を縮める**）．`t(s)` は bench の値（test だけが持つ表．宣言しない．R3a の `RXCHUNK` の最大：65 536 sample 0.656 ms，262 144 sample 1.630 ms，1 048 576 sample 5.241 ms．`R3a-cells-r2.log`，`R3a-1pkt-r2.log`）．
   - なぜ成り立つか（帰納）：chunk k の終わり `done_k = max(issue_k, done_{k−1}) + p·t(s)`．(i) で `done_0 ≤ E + C_r`，(i) と (ii) で `done_k ≤ E + C_r + (k の前の byte)／U_r`，それは chunk k の最初の block の Mock の時刻より前．最後の短い chunk は t が小さいのでそのまま．
   - 置き場（一番小さい形）：x3xx の stream は高々 2 port（RM-39：stream は一台の上，一台は 2 port）なので，port 数で縮めた結果を**定数で宣言する**：`x3xx::rx_readout_chunk_samples(link_gbps)`（link ごと．10 GbE 262 144，1 GbE 65 536：Q-C．定数一つでは link ごとに書けないので関数：re-check m-3．`replay_tx_terms` の `link_gbps >= 10` の分け方〈`x3xx.rs:478`〉と同じ）．(i)(ii) を p＝1，2 で満たすことは test（T21b）が bench の `t(s)` の値で確かめる．関数は `chunk_issue_ns(terms, bytes_before) = ceil(bytes_before × 10⁹ / U_r)` 一つ（`ezsdr_radio::replay`）．Mock は block の式だけを使い chunk を持たない．RX-4 の Module が定数と関数を使う．port の多い Provider（X4xx）が来たら，そのとき chunk を p で選ぶ関数にする（今は作らない）．
   - 守らない場合：読み直し（RX-4，R3a で 1 回 ≈ `w_r` ＋ chunk）の後の block は宣言より遅れる．Mock は読み直さない（§6 の違い）．新しい KL の一項（文は着地で owner）．
11. **読み出しの列**：`readout_schedule(&[Readout { order, ready, dur }]) -> Vec<(order, start, end)>`．**予約の順（`order`＝segment を始めた `start_rx` の到着順）に一本ずつ**：`start = max(前の end, ready)`，`end = start + dur`（`link_schedule`，`replay.rs:151-166` と同じ fold．owner への問い Q-A）．`ready = cut の時刻 + 2·w_r`（静まり），`dur = ticks(readout_ns(bytes))`，`bytes = 届ける sample 数 × channel 数 × 4`．引数に `free_at`（radio の最後に終わった読み出しの end．無ければ −∞）を取り，最初の start は `max(free_at, ready)`．どの入力が小さくなっても，どの end も大きくならない（単調．後の予約は前の end を動かさない）．
12. **次の segment の ready**：`rx_ready(receipt, last_end, w_r) = max(receipt, last_end + w_r)`．`last_end` はその stream の列の最後の end，列に無ければ終わった読み出しの end（stream の `last_readout_end`．どちらも無ければ `None`）．Provider は予約のときにこれを `Item.ready` に書く（RM-25 の「Provider の spec が ready を言う」．item に固定され，origin は RM-25 の式で計算し直される：v2-2′）．
13. **分け前の範囲**：`record_span(share: Span, s_p, samples) -> Option<Span>`：`base + 4·s_p` から `4·(samples − s_p)` byte，分け前の外なら `None`（設計 §7.1 の守り (3)．Mock は DRAM の番地を持たないので純粋関数と test だけ．RX-3 が使う）．
14. **保証の終わり**：`guaranteed_end(s_p, words, samples, overrun: bool)`．**overrun は満杯の分岐に入らない**（Neon B1）：`!overrun` かつ `2·words == samples − s_p` なら `samples`（上限まで録れた場合も，Stop が上限の近く〈c ＝ n − 1 など〉で満杯の words になった場合も）．それ以外は `s_p + 2·(words − 1)`，`words == 0` なら `s_p`（三つの場合を別々に書く．負にならない）．`overrun_words(s_p, k_f) = ⌈(k_f − s_p)/2⌉`（`k_f ≤ s_p` なら 0）．例：n＝1 000，`k_f` ＝ 0，1，2，999 で B ＝ 0，0，0，998（`k_f = n − 1` でも B ＜ n なので `RX_OVERFLOW { lost: 2 }` が出て，code の配列の外を読まない）．UHD（RX-4）は fullness だけで判定するので満杯なら `overrun: false` を渡す．Mock は fault の overrun で必ず `true` を渡すので，`k_f = n − 1` では実機より一 word 保守的（INFERRED．RX-4 の Fake で比べる）．`stop_words(s_p, c, samples)`：`guaranteed_end ≥ c` となる最小の words（上限の words を超えない）＝ radio を止めてよい fullness（設計 §6.2 の Stop の行．RX-4 の UHD が止める条件に使い，Mock は Stop で切れた segment の words に使う）．align 2 は X300 の値で，引数で受ける（X4xx の 4，16：設計 §12.7）．
15. **区間**：`intervals(starts: &[i64], ends: &[i64], c, published) -> RxIntervals { a, b, p }` と，`[0, c)` を重ならない四つに分ける `head = [0, A)`，`published = [A, P)`，`unread = [P, max(A, B))`，`unrecorded = [max(A, B), c)`（`A = max s_p`，`B = min(c, min g_p)`，P は `A ≤ P ≤ max(A, B)` に抑える．空の区間の長さは 0 で，負の長さを作らない．長さの和は c．設計 §6.3 の例 A＝100，B＝78，c＝1 000 は head 100，published 0，unread 0，unrecorded 900）．port ごとの words から B を作るので，片方の port だけ短い場合（S20）は純粋関数の test で閉じる．
16. **tail**：`rx_tails(intervals, end: SegmentEnd) -> RxTails { unread: Option<(first, lost)>, overflow: Option<(first, lost, cause)> }`．`SegmentEnd` は `Delivered`（読み出しが終わった）／`RunEnd`（orderly）／`Abort`（abort と loss）．`Delivered`：`unrecorded` が空でなければ overflow（`overrun`）．`RunEnd`：`unread` と overflow の両方．`Abort`：どちらもない．読み直しの尽き（cause `sequence`）は RX-4 の UHD だけで，関数は `retries_exhausted: bool` を受けて RM-17 の優先（B < c なら overrun）を一度だけ書く．

**C. timeline**
17. `Line::off(stream) -> Line`：初めは off（T0 の segment も cut もない）．`State` は `running: None, on: false, previous: None`．`streaming()` は false，`bound_end()` は None，`command_instant` の床は今どおり `stream.origin`（T0）．`Line::new` は変えない（受信 Replay だけが `off` を使う．Q6）．`Item.ready` の doc に「受信 Replay では前の読み出しと掃除の終わり（RM-40）」を足す．

**D. MockRadio（`x3xx` の `rx_replay`）**
18. **start**（`lib.rs:3527-`）：受信 Replay radio の受信 stream は linked でも `Line::off` を入れ，`rx_begin` しない（今の unlinked の道 3558-3565 は T0 に Stop を予約するが，受信 Replay では使わない：理由は §1 の退けた形）．**line の項**（Neon B3）：`MockRadio::line`（`lib.rs:2281-2297`）は今 `Line::new` と `call: self.profile.rx_call_samples()`（x3xx で 2 000，`profile.rs:134-139`），`allowance` 3 ms（`profile.rs:151-156`）を渡す．受信 Replay の stream では `Line::off` と `call: 0, allowance: 0` にする（cut の後の ready は読み出しと掃除の `Item.ready` が持つ．host の受信の呼び出しは無い．`timeline.rs:589-599` の `begin` は `previous` があると call と allowance を足すので，sample 0 で切れた segment〈Stop が origin の前〉の後の start が D＝2040 で約 23 ms 遅れるのを防ぐ）．受信 Replay の stream で linked でないもの（MR-39，`lib.rs:1999-2004`：segment を作らない）は `Line::off` のまま何も予約せず，**読み出しの列に入れない**（Astra B2）．
19. **`start_rx`**（2355-2384）：target の確かめ → `start_rx_samples(params, record)` → `at` の変換 → `Staging::start` → `command_instant` → **ready** ＝ `rx_ready(now, その stream の最後の読み出しの end, w_r)`（11，12．列の作り方は 21）→ `Kind::Start { bound }` を `ready` つきで予約．refuse された `start_rx` は `Staging::start` の前に返るので，staged の値は staged のまま次に受けた start に移る（`staging.rs:2535-2541` は snapshot だけ．Astra M8．test で固定）．
20. **record**：受信 Replay の segment は `emit_rx_until`（885）の今の block の区切りと時刻（`after > until` まで待つ）のまま，`publish_rx`（956）の中の code の計算（channel model，RF 前段，`sim.radios` の段，head，`rx_clipped`，`impairment_*`）を同じ時に行い，**publish する代わりに貯める**（`Vec<(i16, i16)>`，channel ごと，sc16 の code＝装置の DRAM と同じ 4 B/sample．2 ch の stream は 8 B/sample）．録るときの block の区切り（MR-12：`block_len`，`block_len_jitter` なら stream の generator から block の順に引く）を貯め，読み出しはその区切りを `[A, B)` で切って使う（host と同じ引き方で，読み出しで新しく引かない．Astra M8）．`next` は進め，`undelivered` は進めない（abort の cut は「まだ届けていない最初の sample」＝0：RM-16，RX-1 E11 の型）．row は今の pending のまま cut で書く（MR-27 の「cut が先」の道）．`publish_rx` を「code を作る」と「二つの view に publish する」に分け，host と Replay が同じ code の関数を通る（MR-35，RM-2）．plan 36 が足したものは code の側に残る：段の `begin`（`Why::Start`，segment の最初の block の最初の sample の時刻）は**録るとき**に一度，`impairment_interpolated`／`_outside` も録るときに数える，段や RF 前段の失敗（`user_code_failed`，MR-44・MR-45）は録るときに起き，その後は**読み出しの block も publish しない**（MR-44 の「nothing more is published」．読み出しの wake でも印を見る）．受信 Replay は録りで再開しないので `Why::Overrun`，`Why::Gap` は起きない．`Full` で読み出しの block を捨てても段の状態は変わらない（もう計算済み：MR-35 の段の段落の「computed and discarded」と同じ）．read floor（MR-35）は録り中の stream の `next` で今どおり下がり，cut の後は録る計算がないので floor を止めない．
21. **settle と列**：segment が cut されたら（今の `rx_settle`，1915-1968．上限・Stop・End・loss）：`rx_stops_applied` と row は今どおり．words を決める（上限なら満杯，Stop と End なら `stop_words`〈どちらも `overrun: false`〉，overrun で録りが止まっていれば `overrun_words` で `overrun: true`），`B` を 14・15 で，`stats.rx_record_samples += max(A, B) − A`．code を stream の **`Readout`**（stream に高々一つ：次の segment は前の読み出しと掃除の後にしか始まらない）に移す．
   **読み出しの状態は三つの値だけ**（Astra B2，Neon B2）：stream の `Readout`（settle して読み終えていない），stream の `last_readout_end: Option<i64>`（読み終えた最後の end．`Readout` を消すときに書く），radio の `readout_free_at: i64`（最後に終わった読み出しの end）．列は貯めず，その都度 `readout_schedule(free_at, …)` に，(1) 各 stream の `Readout`（始まったものは start を固定），(2) 録り中の segment（`running`．`dur` は plan の上限か cut から），(3) その stream の plan で `origin ≥ rx[k].from` の始まっていない segment を**全部**（filter．`rx_next_segment`〈`lib.rs:1999-2004`〉は `find` で一つしか返さないので使わない：re-check M-2．同じ stream に A 録り中，B，C の予約があれば B と C の両方．linked な受信 Replay の stream だけ）を入れて作る．一つの segment は `by` で一度だけ，一番実際の所から入れる（`Readout` ＞ `running` ＞ plan）．読み終えた segment は (1)〜(3) のどれにも無い（plan の prune〈`lib.rs:3112-3122`，`timeline.rs:236-246`〉の前でも，始まった segment は (3) に入らない）．`by` は instance で一意な到着順（`mech:correlation-by-partial-key` を避ける）．`start` の rollback（`lib.rs:3574-3602`）と `cleanup`（3648-3676）で三つとも初期化する（Neon m2）．
22. **届け方**：`Readout` の start E は列の start．block j（`[A, B)` を録るときの区切りで切る）を `E + ticks(readout_ns(j の終わりまでの byte))` に publish（10b．`schedule_wakeup`（1228）に足す）．segment の clock は最初の読み出しの block を出す前に登録する（捨てられる block でも．host の `publish_rx` が頭で `rx_register` するのと同じ：`lib.rs:957`．block 0 から `Full` でも `LINK_BACKPRESSURE` に domain がある．Neon M1）．**空の読み出し**（`max(A, B) == A`，block なし．Neon M1，Astra M2）：`E + ticks(readout_ns(0)) = E + C_r` で終わったとし，overflow の tail を primary root の `O + max(A, B)` の時刻で出し（clock を登録しない），`Readout` を消して `last_readout_end` と `readout_free_at` を書く．時刻は `origin + i`，flags は最初の block に `GAP_BEFORE`／`lost = A`（Mock では A＝0 なので出ない），二つの view は今の header の作り方．link が `DroppedNewest`／`DroppedOldest` なら link が数える．**`Block` link の `Full`** は owner の決定 Q-B（12-19）のとおり host と同じ RM-38 の discard（`ezsdr_radio::rx_link` をそのまま使う）．P は受けたか落とした最後の block の終わり．最後の block の後：overflow の tail（16 の `Delivered`），clock を `instant(c)` で終える，`Readout` を消し `last_readout_end` と `readout_free_at` にその end を書く．
23. **clock**：segment の clock は最初の読み出しの block で登録する（RM-25．origin は segment の origin）．**最初に始まる segment は prepare で宣言した handle を使う**（RM-3，設計 §6.7．今の `start` は T0 の segment に `self.rx[k].clock.clone()` を渡す：3569）．以後の segment は今どおり新しく宣言．終わりは 22 か 25．
24. **fault**（Astra M3，Neon B1）．`Rx` に **録りの止まった位置** `recorded_to: Option<i64>` を足し，論理の cut（上限，Stop，End，loss）と分ける．overrun で録りが止まっても segment は論理の cut まで settle しない（Stop のない短い record は上限の時刻で settle．UHD が上限の時刻＋`w_r` で fullness を読むのと同じ）．録りが止まった後は code を計算せず，計算の wake も作らない．**fault を当てる stream**（re-check M-1．orchestrator の決定）：fault は stream を名指せない（`FaultEntry` は時刻，種類，target だけ：`ezsdr-sim/src/lib.rs:48`）．今の `faulted_rx_stream`（`lib.rs:1137-1145`）は `rx_runs` が真の一番小さい番号の stream を選ぶ．受信 Replay の radio では **録り中（`rx_runs` が真で `recorded_to` が無い）の一番小さい番号の stream** を選ぶ（録りの止まった stream は溢れようがない）．録り中の stream が無ければ fault は当たらない（`applied: false, lost: 0`）．MR-21 に受信 Replay の一文を足す（文は着地で owner）．上限の時刻ちょうどの fault（`k_f = n`）は `rx_runs` が偽なので当たらない．当たった録り中の stream で，`rx_overflow` は record を `k_f` で止め（再開しない，`k_g` も head も作らない），fault の行は `applied: true, lost: bound − guaranteed_end(0, overrun_words(0, k_f), bound, true)`（その時点の segment の上限に対する損失．後の Stop が切っても行は直さない：VH-5．event は cut で切った値）．`rx_sequence_error` は `applied: false, lost: 0`（record に sequence はない．設計 §9.1．MR-22 は受信 Replay に当たらない）．録りの止まった stream は選ばれないので，その B も行も変わらない．s0 が overrun で止まった後に s1 が録り中なら，二発目の overrun は s1 に当たる．録り中が s0 だけで止まった後の二発目は，どこにも当たらず `applied: false, lost: 0`．順の例：overrun（`k_f`＝79，n＝1 000，2 ch）→ 二発目の overrun → sequence error → Stop（c＝501）→ End：B＝78，届くのは `[0, 78)`，fault の行は 922，二発目と sequence は 0，tail は `RX_OVERFLOW { lost: 423 }`．RM-17 の再開（overrun の後の restart）は受信 Replay に当たらない．`device_lost` は MR-20 のまま（record 中の segment は loss の時刻で切れ row はそこで終わり，何も届かない．読み出し中は publish 済みだけ）．読み出し中の segment に fault は当たらない（`rx_runs` は cut の後は偽）．
25. **Run の終わり**（`stop`，3608-3644．Astra B1）：**受信 Replay の読み出しの block は `stop` の中で一つも publish しない**（設計 §8.3「何も publish しない」，Q5′，v2-4．今の `stop` は頭で `advance(now)` を `catch_unwind` の中で呼び host の期限の来た block を出す：3617．受信 Replay では `advance` の中の録りの計算〈cut まで〉は行い，読み出しの wake は出さない）．P は `stop` に入る前の最後の `step` までに publish した所で決まる：期限が now より前で step 済みの block は届く，期限が now ちょうどでも step がまだなら届かず unread，同じ tick で step 済みなら届く．その後，受信 Replay の stream ごとに，`StopMode::Orderly` なら End の cut で settle し（21），`rx_tails(…, RunEnd)` の `RX_UNREAD { lost: B − P }`（時刻は sample P）と overflow を出し，`stats.rx_unread_samples += lost`，clock が登録済み（読み出しが始まった segment）なら `instant(c)` で終え（録り中と列で待つ segment には clock が無いので何もしない：re-check m-3），`Readout` と読み出しの wake を消す．`stop_at(Orderly)` が now に置く MA-7 の drain の wake（`lib.rs:1866-1872`）は残ってよいが，その step で受信 Replay の block は出ない．`Abort` と loss は tail を出さず，登録済みの clock を終えるだけ．判定は `stop` の mode 一つで行い，`losing` や `started` から読み直さない（RX-1 E5・E7 の型）．stop の後に読み出しの block を publish せず，読み出しの wake も残さない（`auth.next_due()` で見える）．段の失敗（S32）の後の stop も同じ判定：`Orderly` は `RX_UNREAD` を出し，`Abort` と loss は出さない（MR-44 の「Stop はやり終える」．Neon M3）．
26. **stats**（受信 Replay radio だけ．RM-29 の「Replay の鍵は Replay radio だけ」と同じ）：`rx_record_samples`，`rx_readout_retries`（Mock は 0），`rx_unread_samples`．`rx_blocks`／`rx_samples` は publish で今どおり数える．

退けた形：
- **Q6 を今の unlinked の形（T0 に Stop を予約）で作る**：T0 の cut が `previous` に入り，最初の segment の ready に host の「受信の呼び出し一つ＋allowance」（`timeline.rs:593-599`．D＝2040 で約 23 ms）が足される．受信 Replay は T0 に何も受けていないので嘘の待ちになり，S24（untimed の lead が命令の lead を割らない）の数が変わる．到着順も一つ使う．`Line::off` は timeline に一行の規則で，受信 Replay の line の初めの状態だけを変える．
- **`timeline::Stream` に `off` の field を足す**：Stream を作る全ての所（test を含む）が変わる．変えたいのは line の初めの状態だけ．
- **列を Provider が状態として貯め，予約・cut・落ちた segment・読み終わりで直す**：直す所が四つになる（`mech:stream-lifecycle-scattered`）．予約の順の fold は単調なので，その都度 plan と settle 済みの事実から作れる（11）．
- **列を「segment の終わった順」にする（設計 §7.3 の旧い字面）**：後に予約した短い segment が前に入ると，前に予約した segment の読み出しが遅れ，それを床にした次の segment の ready（item に固定）が破れる．Mock にも遅れた start（missed start）の道が要る．owner が Q-A（12-19）で退けた．
- **「終わった順」の代わりに時間の枠を予約する（隙間に入れる）**：UX は良いが，枠を動かさない約束を状態で持つ必要があり，plan からその都度作ると単調でない（前の枠が早まると後の枠を塞ぐ）．Q-A で退けた．
- **Mock が録らずに読み出しの時に code を計算する**：channel mode の medium は送信の履歴を read floor まで捨てる（MR-35，`release_and_retire`：3137）ので，後では計算できない．段の状態（MR-44）も時刻の順に一度ずつ進むので，後で計算すると host の道と違う順で進む．`zero`／`ramp` だけ後で計算する二つ目の道は作らない（一つの道）．
- **`Readout` を radio 全体の queue に置く**：stream に高々一つなので stream に置けば十分．radio に置くのは数一つ（`readout_free_at`）．
- **読み終えた segment を `Readout` として残す（終わった印の flag を足す）**：v2 は消していたので ready の床と列の床が消えた（Astra B2）．状態を増やす代わりに end の数を二つ残す（§1 の 21）．
- **overrun の fault の行の `lost` を 0 にする**：行と event が食い違う．host の行（`k_g − k_f`，event は cut で切る：MR-27）と同じ読み方にする．

## 2. 変える所

| # | 段 | file：関数（行は `origin/main` `d096f343`（v3 の時点の `82ed0401` は設計の文だけの差で，crates は同じ）．`ezsdr-radio` と UHD は `a794469e` と同じ） | 変えること | tag |
|---|---|---|---|---|
| 1 | 2a | `ezsdr-radio/src/channels.rs`：`Layout::X3xx`（45-57），`from_selector_with`（171-221），`check_layout`（382），`replay_values`（445-461），`Description`（106-134），`build`（474-512），`envelope`（515-517），`capabilities`（545-599），`throughput`（823-853） | §1 の 1〜5 | VERIFIED |
| 2 | 2a | `ezsdr-radio/src/x3xx.rs`：`SELECTOR_KEYS`（23），`ReplayTerms`（470），新しい `ReplayRxTerms`，`replay_rx_terms` | §1 の 1，3．値は Q-C（§11） | VERIFIED |
| 3 | 2a | `ezsdr-radio/src/lib.rs`：`keys`（60-117），`radio_keys`（186），`kinds`（119-138），`radio_event_kinds`（228），`start_rx_samples`（48-58），`payloads`，schema の表（859-873），`RadioEnvelope` の doc（613-624） | §1 の 4，6，7 | VERIFIED |
| 4 | 2a | `ezsdr-radio/src/measurement.rs`：`rule`（294-323），`profile_value`（342-385．送信 Replay の腕 379-383 の隣．v2 は関数名を `worst` と誤記：Astra m2） | §1 の 4 | VERIFIED |
| 5 | 2a | `schemas/radio/envelope.v1.json`，新しい `rx_unread_payload.v1.json`．`measurement.v1.json` は鍵を列挙しない（`tx_upload` が 0 件）ので作り直さない（Neon m2） | 生成．版は上げない（AGENTS §6） | VERIFIED |
| 6 | 2a | UHD `provider/mod.rs`：`layout`（261）．`control.rs:535` の呼び出し | §1 の 8，6（`None`） | VERIFIED |
| 7 | 2a | Mock `lib.rs:2359` の呼び出し | 2a では `None` を渡し，`from_binding` で `rx_replay: true` を一時 refuse（`MR-2: rx_replay is not available yet`．2c の最後の commit で消す） | VERIFIED |
| 7b | 2a | 既存の test（Astra M7，Neon M2）：`ezsdr-radio/tests/channels.rs:243-248`（`Layout::X3xx` を全 field で分ける），`tests/radio_model.rs:85`，`:101`（kind の数 9 → 10），`:100`（鍵の数 36 → 40），`rm_04`（106-）と `rm_10`（166-）の鍵と kind の表，`src/lib.rs:893-908` の `rx1_start_rx_samples_*`（署名．v2 の test plan は所在を `radio_model.rs` と誤記），`src/channels.rs:515-517` の `envelope`（`replay` か `rx_replay` のどちらかが `Some` なら `Some(ReplayTerms { tx, rx })`） | 2a の中で直す（2a の終わりに green） | VERIFIED |
| 8 | 2b | `ezsdr-radio/src/replay.rs`，`x3xx.rs` の `rx_readout_chunk_samples` | §1 の 9〜16（10b を含む） | — |
| 9 | 2b | `ezsdr-radio/src/timeline.rs`：`Line::new`（197）の隣に `Line::off`，`Item.ready` の doc（126-129）．test 側の `RefLine::off` と T24 の入力（`replay(seed)` の generator）も 2b に（Astra M7） | §1 の 17 | VERIFIED |
| 10 | 2c | Mock `lib.rs`：`from_binding`（605-735）の一時 refuse を 2c の最後に消す，`line`（2281-2297．受信 Replay は `Line::off` と call・allowance 0），`profile.rs`（`rx_call_samples` 134-139，`delivery_allowance_ns` 151-156 は host の道のまま．受信 Replay の値を足す），`rx_next_segment`（1999-2004），`prune_rx`（3112-3122），`start` の rollback（3577-3603），`cleanup`（3648-3676），`start`（3527-3607），`start_rx`（2355-2384），`emit_rx_until`（885-955），`publish_rx`（956-1125）の分割（段，RF 前段，失敗の印は code の側），`rx_settle`（1915-1968），`rx_begin`（2009-2055），`schedule_wakeup`（1228-1301），`advance`（3003-3111），stats の初期値（673），新しい `Readout` | §1 の 18〜26 | 関数の位置は VERIFIED（`d096f343` で読み直した）．`publish_rx` の中身は読んだ |
| 11 | 2c | Mock：`apply_rx_fault`（1150-1203），`rx_runs`（1126-1136），`stop`（3608-3644），`stop_at`（1788-1880），`rx_tail`（1969-1981） | §1 の 24，25．2c と 2d を一つにした（Astra M7：selector を開けた後に fault と終わりが未対応の commit を作らない） | 関数の位置と `stop`，`rx_runs` の中身は `d096f343` で読んだ．`apply_rx_fault`，`stop_at` の中身は `a794469e` で読んだ |
| 12 | 2d | test：参照 model，generator，層の test，parity（test plan §1〜§6）．spec 07，09，18 の文，`KNOWN_LIMITATIONS.md` の新しい KL（次の空き番号．今は KL-64） | §10 | — |
| 13 | 2a〜2d | `plan/maintenance/tools/mutations.json` | 新しい行と壊した anchor（test plan §8） | VERIFIED（scan は実装者） |

変えない所：`timeline` の `State::replay`／`cut`／`begin`／`finish`（受信 Replay も RX-1 の有限の segment の規則のまま．ready は item から入る），`Staging`（有限の間の start と cold：RX-1），`rx_link`（Q-B の決定どおり RM-38 をそのまま），Kernel（設計 §13）．Python（`samples=`，既定の timeout，`connected` の envelope）は RX-5．

## 3. 操作の列と期待（Mock．x3xx，1 MS/s は D＝200）

記号：L＝`rx_start_lead`（10 ms），`w_r`（§1 の 9），R(n)＝`ticks(readout_ns(n × ch × 4))`，`O`＝origin，c＝cut．数は terms から test が計算する（`U_r`，`C_r` の値は Q-C で決まるので literal にしない）．

| # | 列 | 期待 | tag |
|---|---|---|---|
| S26 | 受信 Replay radio で `start` だけ | T0 の segment も row も clock の登録もない．`streaming()` false．Stop は何もしない（`rx_stops_applied` 0）．cold の値は staged（最初の start に移る） | 規則は VERIFIED（`Line::off` の設計），Mock の道は INFERRED |
| S1 | Spec：`start_rx(at=x, samples=n)`，`duration` 十分 | segment `[O, O+n)`，`O = lattice(max(x, now) … + L)` の RM-25．cut の後 `c_時刻 + 2·w_r` から読み出し，block j は `E + ticks(readout_ns(j までの byte))`．最後の block の後 clock は `instant(n)` で終わる．row は cut で `ended_at = instant(n)`．`rx_record_samples = n` | 設計 VERIFIED．`w_r` の値は bench で VERIFIED（spp 2 032），`U_r`，`C_r` の値は Q-C |
| S1b | S1 で Run が読み出しの途中で終わる | `stop` に入る前の最後の step までに publish した block だけ（`stop` の中では publish しない．期限が now ちょうどで step がまだの block は届かない：§1 の 25）．`RX_UNREAD { lost: n − P }`（時刻は sample P，segment の clock）．`rx_unread_samples`．clock は `instant(n)` で終わる．それ以後 publish しない | 設計 VERIFIED（v2-4，§8.3） |
| S1c | Spec：`start_rx` なし | 何も録らず，row も event もない | 設計 VERIFIED（Q6） |
| S2 | Session の列（Action で）：Stop，`start_rx(at=t, n)` | S1 と同じ．Stop は何もしない．capture の答えは t＋n/rate＋2·w_r＋R(n) の後 | 設計 VERIFIED |
| S3 | `samples` のない `start_rx` | `COMMAND_REJECTED`（kind `command`，Action の id），理由 `MR-29: RM-12: start_rx on a receive Replay radio needs radio.rx.samples, the samples to record`．line，snapshot は変わらない | 設計 VERIFIED（§4.3） |
| S4 | `samples` が record_max＋2，奇数，0，Bool，知らない鍵，知らない鍵と奇数 | §1 の 6 の文と順．知らない鍵が先 | 設計 VERIFIED |
| S5 | A＝`start_rx(n=100 000)`（O_A），A の間に `at` が A の終わりより前の B | B の e＝A の上限の時刻（RX-1），B の ready＝A の列の end＋w_r＝`instant_A(n) + 2·w_r + R(n) + w_r`，B.origin＝`lattice(max(e, ready_B + L, …))`．B の record は A の読み出しと掃除の後．clock は二つ | 規則は VERIFIED（RM-25，設計 §7.4） |
| S5b | A を途中で Stop（c＜n），その後に B | A の列は実際の cut から（`ready = c_時刻 + 2·w_r`，`dur = R(c)`）．B の ready はそれから | 設計 VERIFIED |
| S5b′ | B を予約した後で A を Stop | B の `Item.ready` は予約のときの値のまま（床として固定）で，origin は RM-25 で計算し直す（`c + L` の項だけ動く）．A の実際の読み出しは早まる．どちらの場合も A の読み出しの end＋w_r ≤ B.origin − L | VERIFIED（v2-2′ と item の ready）．単調は INFERRED（test plan T3 が示す） |
| S5c | A の record 中に cold の値 | staged，A は変わらず，B の snapshot が新しい値 | VERIFIED（RX-1） |
| S6 | record 中に Stop（1 MS/s と D＝2040） | `[O, c)` が届く（`stop_words` で B＝c）．偽の tail はない．読み出しは c の時刻＋2·w_r から | 設計 VERIFIED |
| S7 | record 中に abort／読み出し中に abort | record 中：cut 0，plan にも row にもない，何も届かない，tail なし．読み出し中：`stop` の前に publish した block まで，tail なし，clock は `instant(c)` で終わる | VERIFIED（RM-16，RM-43） |
| S8 | record 中の overrun（`k_f` ＝ 0，1，2，3，n−1 と途中） | record は `k_f` で止まり再開しない．segment は上限の時刻で settle．B＝`guaranteed_end(0, ⌈k_f/2⌉, n, true)`（0，0，0，2，n−2）．B＝0 は空の読み出し（`E + C_r` で終わり，tail は primary root）．`[0, B)` を届け，最後の block の後 `RX_OVERFLOW { overrun, lost: c − B }`（時刻は sample B）．fault の行は `applied: true, lost: n − B` | 設計 VERIFIED（§9.1，§6.3） |
| S8b | record 中の `rx_sequence_error` | `applied: false, lost: 0`．何も変わらない | 設計 VERIFIED |
| S8c | record 中の `device_lost`／読み出し中の `device_lost` | record 中：row は loss の時刻で終わり，何も届かない．読み出し中：publish 済みだけ．どちらも tail なし．step は `DeviceLost` | 設計 VERIFIED（§8.4，MR-20） |
| S8d | overrun の後に二発目の overrun，sequence error，Stop（c＜n），End（2 ch，n＝1 000，`k_f`＝79，c＝501） | B＝78 のまま．届くのは `[0, 78)`．行は一発目 `applied: true, lost: 922`，二発目と sequence は `applied: false, lost: 0`．tail は `RX_OVERFLOW { lost: 423 }`（時刻は sample 78）．段の呼び出しは `k_f` の後に増えない | INFERRED（VH-5 の読み方．§1 の 24） |
| S8f | 2 stream：s0 と s1 が録り中に overrun，s0 の録りが止まった後に二発目，両方止まった後に三発目 | 一発目は s0，二発目は s1（録り中の一番小さい番号），三発目はどこにも当たらず `applied: false, lost: 0` | orchestrator の決定（re-check M-1） |
| S8e | 2 ch の stream で奇数の c で Stop（D＝2040，n＝10 000，c＝3 501） | `[0, 3 501)` を両 channel で届ける（`stop_words` で B ≥ c．奇数の B もそのまま）．読み出しの byte は 8 B/sample．二つの view の code と clock が同じ | 設計 VERIFIED（§6.5 の奇数 B） |
| S15 | 一台に 送信 2＋受信 1，送信 1＋受信 2，受信 3（`basic_rx` 2 front end×…） | construction の refuse（§1 の 2 の文） | VERIFIED（`plan_dram` の `PortsExceeded`：`replay.rs:66-68`） |
| S16 | record 中に Run が終わる（orderly） | 読み出さない．`RX_UNREAD { lost: B }`（P＝A＝0，時刻は primary root の `O + 0`），row は End の cut で終わる | 設計 VERIFIED |
| S16f | A の読み出しの end＋1 tick（掃除の中）に同じ stream で B を予約．end の直後の step で prune が走った後にも | B の ready ＝ A の end＋`w_r`（`last_readout_end` から．`None` にならない），B.origin ≥ ready＋L | 設計 VERIFIED（§7.4．Astra B2，Neon B2） |
| S16g | 予約の順と stream の番号が逆（s1 に先に A，s0 に後で X）．linked でない受信 Replay の stream に先に `start_rx` | 列は予約の順（s1 の A が先）．linked でない stream の予約は列に入らず，後の segment を塞がない | 設計 VERIFIED（Q-A，MR-39） |
| S16h | D＝2040 で Stop が origin の前（sample 0 の cut）の後に次の start | 次の origin は `lattice(max(e, ready + L))` で，host の受信の呼び出し（2 000 sample ＝ 約 20.4 ms）と allowance 3 ms が足されない | 設計 VERIFIED（Neon B3．§1 の 18） |
| S16i | 一つの stream に A（録り中），B，C を続けて予約 | B と C の両方が列に入る．C の ready は B の読み出しの end＋`w_r`．C の録りは B の読み出しと重ならない | 設計 VERIFIED（§7.4．re-check M-2） |
| S16b | 読み出し中に Run が終わる | S1b | 設計 VERIFIED |
| S16c | 予約だけで始まっていない segment のまま終わる | 何もない（sample 0 の cut） | VERIFIED（RM-43） |
| S16d | 読み出しの列で待つ segment のまま終わる（S25 の s1） | `RX_UNREAD { lost: B − A }` | 設計 VERIFIED |
| S16e | overrun の segment が読まれないまま終わる | `RX_UNREAD { lost: B − P }` と `RX_OVERFLOW { overrun, lost: c − B }` の両方 | 設計 VERIFIED（§6.3 の表） |
| S18 | 1 GbE，200 MS/s，2 ch，`rx_replay` | 受ける（RM-32 の外）．同じ構成の host radio は今どおり RM-32 が refuse | 規則 VERIFIED．書きと同時の読みの帯域も VERIFIED（R2，R10 の chunk 読み．10 GbE，X300 #1．DRAM は装置の中なので 1 GbE でも同じと INFERRED） |
| S19 | 読み出しの間に `Block` link が `Full`（block 0 からと途中から．一度空けて受け，もう一度 `Full` のまま orderly の終わり） | owner の決定 Q-B：host と同じ RM-38（捨てる，次に受けた block に `GAP_BEFORE` と lost，`LINK_BACKPRESSURE` を segment に一つ，`rx_link_discarded_samples`）．P は捨てた block も含む．block 0 から `Full` でも clock は登録済み．終わりの `RX_UNREAD` に捨てた sample を数えない | 設計 VERIFIED（Q-B） |
| S20 | 2 ch で片方の port だけ短い | Mock の fault は stream に当たるので Mock では作れない．純粋関数の test で port ごとの words（例 W＝(40, 500)）から B，tail の lost と時刻，両 view の長さ（B − A）を一度に確かめる（Astra M6）．Mock は両 port 同じ（S8e）．Fake の実物の port 差は RX-4 | 純粋関数で VERIFIED（test が示す） |
| S24 | D＝2040 で最初の segment を untimed，`samples` ＜ spp | O＝`lattice(now + L)`（`Line::off` なので前の cut の項がない）．`START_LEAD_SHORT` も `LATE_COMMAND` もない | VERIFIED（`timeline.rs:589-611`） |
| S33 | 必須の `samples` が無く refuse された `start_rx` の後に，cold の値を変えて正しい `start_rx` | refuse は何も予約せず，staged の値は二つ目の start の segment に入る（row の `values`） | VERIFIED（`staging.rs:2535-2541`．Astra M8） |
| S25 | 2 stream（s0，s1 は別の channel）．s0 に長い A（予約 1 番目），s1 に短い X（予約 2 番目，先に終わる） | X の読み出しは A の読み出しの後（予約の順．Q-A）．X の stream の次の ready はそれから | 設計 VERIFIED（Q-A） |
| S27 | 二つの segment | 最初の segment の clock は prepare で宣言した handle（domain の id が同じ），二つ目は新しい | 設計 VERIFIED（§6.7）．Kernel への影響は INFERRED（§9 の自信の低い所） |
| S28 | 同じ device に `tx_replay` の送信 1 と `rx_replay` の受信 1 | `radio.tx.repeat_max_samples` と `radio.rx.record_max_samples` がどちらも 134 213 632 | VERIFIED（RM-40 の数） |
| S29 | `rx_replay: true` で受信 channel がない | terms なし，capability も envelope の `rx` もない，受け入れる | VERIFIED（`tx_replay` と同じ扱い） |
| S30 | UHD の binding に `rx_replay: true` | `UR-5: rx_replay is not available on the UHD Module yet`（server は device を開かない） | VERIFIED（`layout` は device を開かない：mod.rs:260） |
| S31 | channel mode の同じ場面を受信 Replay と host radio（`start_rx(samples=n)`）で．`sim.radios` の受信の段（例 `dc_offset`）と RF 前段のある場合も | sample index ごとに同じ code，同じ head（MR-35），同じ `impairment_*`．届く時刻だけが違う（設計 §9.3） | INFERRED（同じ code の関数を通すことが根拠．test が示す） |
| S32 | 受信 Replay の record 中に段（または RF 前段）が失敗する．別の segment の読み出し中に失敗する | record 中：その step が段の失敗を返し，以後どの stream の block も publish しない（読み出しも）．読み出し中の segment はそこで止まる．その後の `stop`：`Orderly` は録れて届いていない分を `RX_UNREAD` で出し，`Abort` と loss は出さない（§1 の 25．MR-44：失敗しても Stop はやり終えてから誤りを返す．Neon M3） | INFERRED（MR-44 の印を読み出しにも当てる読み方．orchestrator が決めて MR-46 に書く） |

## 4. refuse と EA-16，user spec

- 新しい refuse：construction の `rx_replay` の型（MR-2 の `from_selector_with` の refuse に乗る），port の数（§1 の 2），`start_rx` の三つ（§1 の 6．Mock は `MR-29: ` を前に付ける：Mock `lib.rs:2361`），UHD の一時の `UR-5`（§1 の 8）．どれも何も予約しない（RM-13 と同じ）．
- 文が変わらない refuse：受信 Replay でない radio での `start_rx` は今のまま（`record` が `None`）．
- 緩む所：RM-32 が受信 Replay radio の受信の向きを数えない（S18）．
- **EA-16**（`design/16-easy-api.md`）：Python の `Rx.start` は `params: {}` しか送らない（`python/ezsdr/session.py:669`，`Rx.start`：RX-1 で VERIFIED，`d096f343` で行を読み直した）．受信 Replay の Mock では `sdr.rx.start()` が S3 の文で refuse され，T0 から何も録らないので capture は既定の timeout で終わる．Python から受信 Replay を使えるのは RX-5（`samples=`）から．RX-2 から RX-5 までの間は raw の protocol の Session だけが使える．user spec の文は変えないが，受信 Replay の radio では EA-16（`design/16-easy-api.md:143`）の `Rx.start` が値を先に送ってから `start_rx` を空の params で送る（`session.py:661-671`）ので，`start_rx` は S3 の文で refuse され，送った値は staged のまま残る（次に受けた `start_rx` の segment に入る：S33）．これを RX-5 までの制約として新しい KL に書く（Astra M8）．
- **既存の規則の受信 Replay での範囲**（Astra M8．spec の文で一文ずつ）：RM-17 の overrun の後の restart は当たらない（録りは再開しない），MR-22 の sequence error は当たらない（`applied: false`），MR-12 の `block_len` と `block_len_jitter` は録るときの区切りに当たり，読み出しはその区切りを使う（§1 の 20）．
- KL：設計の「KL-61」は main ではもう別の項（KL-61 は X310 の DC 除去，plan 36 S1a．KL-62，KL-63 も使用済み）．受信 Replay の項は**着地のときの次の空き番号**（今は KL-64．plan 36 の S2 以後が先に取れば繰り下がる）で，設計 §4.4 の (a)〜(f)（(e) は Q-B の決定で「drop-class でも `Block` でも」）と Q-A の決定の「(g) 二本以上の受信 Replay stream は読み出しを予約の順に一本ずつ」を RX-2 で入れる（Mock で利用者に見える Ceiling になるため．文は着地のときに owner：v2-6〜8）．足す項：(h) RX-5 まで Python の `Rx.start` は受信 Replay で refuse され値は staged のまま，(i) 読み直し（実機，RX-4）の後の block は宣言より遅れうる（§1 の 10b）．新しい refuse の文と `RX_UNREAD` の severity・reaction も着地のときに owner が見る（AGENTS §9）．KL-5，KL-14 の Workaround と KL-47 の When は実機の段（RX-4，RX-5）．

## 5. 状態機械の規律と禁止

- 規則は `ezsdr_radio` に一つ：`w_r`，`readout_ns`，列，ready，分け方，words，tail，parser．Mock はそれを呼ぶだけで，同じ比較や式を自分で書かない（RX-4 の UHD が同じ関数を呼べる形：`mech:radio-rule-implemented-twice`）．
- segment の lifecycle は **Mock の中で二つの値だけ**：`Rx`（record 中：今の struct，code と `recorded_to` を足す）と `Readout`（cut の後：stream に高々一つ）．終わった読み出しは end の数（stream の `last_readout_end`，radio の `readout_free_at`）だけを残す（v3．状態ではなく床）．「読み出し待ち」「読み出し中」「掃除中」は `Readout` の start／P と列から決まる時刻で，flag を足さない（`mech:stream-lifecycle-scattered`．合成の状態を作らない）．
- **予定を今として読まない**（`mech:planned-state-read-as-actual`）：
  - 列の入力は「settle した segment は `Readout` の事実（実際の cut，実際の B，始まっていれば実際の start）」と「settle していない segment は plan の予定（上限か plan の cut）」に分け，`by` で重ならないようにする．plan の予定を settle 済みの segment に使わない．
  - B の `Item.ready` は予約のときの値で固定（床）．後で A が早く終わっても書き換えない（単調なので安全）．Mock の実際の読み出しの start はその都度の列から取る．
  - 「始まったか」を予定の origin で読まない（RX-1 E3 の型）．Mock の `rx[k].from` と `running`／`Readout` で読む．
- **終わりは一つの値から読む**（RX-1 E5・E7 の型）：Run の終わりの tail は `stop` の `StopMode` と cancel の理由から一度だけ `SegmentEnd` を決めて 16 に渡す．`losing`，`started`，`device_lost_reported` を別々に読んで tail を決めない．
- **`undelivered` は publish でだけ進む**（RX-1 E11 の型）．record では進めない．abort の cut は 0 になる（S7）．
- **有限の segment を End が切った後に streaming に戻らない**（RX-1 E8）：`Line::off` の line でも `on &= !finite` が効くことを test で示す（受信 Replay の segment はどれも有限）．
- **target の確かめが先**（RX-1 E1）：`start_rx` の arm は今の target の確かめのまま，その後に parse．
- **coverage は観測から数える**（RX-1 E4）：乱数の層の coverage は Mock が出した event と block から数え，plan から数えない．
- **読み出しの長さは区間から**（RX-1 E6 の型）：block の区切りは `[A, B)` の index から作り，origin や plan の cut から作らない．
- **拒否の文は次の手を言う**（RX-1 E10）：S3 の文は「`radio.rx.samples` が要る」と鍵の名を言う．上限と align の文は capability の鍵を言う．
- **一つの関数で単調を約束する**：`readout_schedule` は「入力が小さくなれば出力も小さくなる」．後の予約は前の end を動かさない．Mock はこの性質に頼って B の ready を固定するので，test plan の T15 で性質として確かめる．

## 6. Mock と UHD

同じになるもの（RX-4 で parity にする）：parser と文（前置きを除く），capability，envelope，`w_r`，列，ready，区間，tail の形と数，row，stats の名．
違いのまま残るもの：Mock は start を逃さないので A＝0（先頭の欠けと `LATE_COMMAND` は UHD だけ）．Mock の fault は stream に当たるので port ごとの違い（S20）はない．Mock は読み直さない（`rx_readout_retries` 0，cause `sequence` の tail はない）．届く時刻は Mock では宣言の値ちょうど，UHD は宣言より早いか同じ（宣言が遅い側：設計 §4.1）．ただしこれは chunk の終わりの block で言えることで，chunk の中の早い block は，Mock が block ごとに，UHD が chunk ごとに出すので，§1 の 10b の規則（刻みに `C_r` を入れない，`p·t(s) ≤ C_r`，`4s/t(s) ≥ U_r`）で成り立たせる（Mock は block ごと，Module は chunk ごと．§11 の Q-C）．読み直しの後は UHD が宣言より遅れうる（Mock は読み直さない．KL の一項）．
RX-2 から RX-4 の間：UHD は `rx_replay: true` を refuse する（S30）．Mock だけが受ける間は「Mock が実機より緩い」ではなく「Module が実機より狭い」（§65 の 35 に反しない）．

## 7. hardware test と bench

- **hardware test**：`rx_replay` は既定で off で，そのとき `replay_values` は今と同じ値（rx に 0），RM-32 も同じ．8c の hardware test（`crates/ezsdr-radio-uhd/tests/hardware.rs:4532-4640`，`common/replay_run.rs` が `tx_replay` を使う）と `hw_8c_replay_info_matches_the_vocabulary`（4560）は変わらない（INFERRED：道を読んだ．`hardware.rs` は `a794469e` から変わっていない．実装者が `rx_replay` を読まない道を一つずつ確かめる）．再実行は要らない．新しい hardware test は RX-2 に入れない（RX-5）．
- **RX-0 の bench（12-21）の結果**（X300 #1，10 GbE．午前の run と 11:00〜11:26 の流し直し．数は記録と生の log から）：
  1. **始まりのずれ D（R1）**：**VERIFIED**．pn の marker で Replay と host の onset が一 sample 一致（spread 0）：D＝1，2，3，4，5，10，100，200，2040（両 slot，`ddc` と `multi_usrp` の両道，各 5 trial）と D＝20，25，255（流し直しの `~/.cache/ezsdr-bench/2026-12-21-rx0/R1p-d{20,25,255}-{ddc,multi_usrp}-{rA,hA,hB}.log`：rA と hA・hB の `onset_index` が 553／520／516 で同じ．Neon m1）．head（`zero_run`）は host と同じ分布．よって Mock の record の時刻にずれの定数は足さず，head は MR-35 のまま．
     **まだ決まらない**：tone の中身（DDC が atomic item を渡すか）は D＝20，25，200，255，2040 で PASS（`tone_breaks=0`）．D＝1〜4 は Replay で `tone_breaks` 1〜4 だが，host の行（hA，hB）も同じ数を出す（log の行で VERIFIED）ので Replay 固有ではなく測り方の感度．D＝5，10，100 の tone は流していない．1 GbE は全く測っていない．どれも Mock の record の計算（host と同じ関数）を変えない．
  2. **読み出しの速さ `U_r` と固定時間 `C_r`（R3a）**：時刻の印（下の 3）が直った後の fit は `RXFIT C_r_ms=1.854 per_cmd_ms=0.2444 per_MB_ms=1.0429 U_r_MBps=958.9`（6 cell，誤差 ≤ 2.8 %，probe が C++ で直に読み Sink はなし，`one_packet=0`）．式は三つの項（固定，命令ごと，byte ごと）で，capability は二つ（`C_r`，`U_r`）なので，chunk の大きさを決めると命令の項が `U_r` に入る（4 MiB で約 908 MB/s，256 KiB で約 506 MB/s）．**chunk ごとの行（`RXCHUNK`，`attempt=0`）**：読み出しの合計は chunk の時間の和にほぼ等しく，chunk 0 に余分な固定の遅れは見えない（1.854 ms の切片は回帰の形から来る）．一 port で一 chunk を読む時間（平均／最大）：256 KiB 0.519〜0.532／0.643〜0.656 ms（`R3a-cells-r2.log` の 256 KiB の cell と `R3a-1pkt-r2.log`），1 MiB 1.332／1.630 ms（cell 1，1 024 chunk），4 MiB 4.649／5.241 ms（cell 2，256 chunk）．実機は chunk を全 port で読み終えてから block を出すので，Mock の刻みは §1 の 10b の規則で決め，値は owner の問い Q-C（§11）．`U_r` の上限は R3b（Sink を通す，RX-5）が決める．
  3. **時刻の印（R3a）**：**VERIFIED**（流し直し 9/9 PASS．`Radio#1 → DDC#1 → Replay:1` で tick rate が伝わり，先頭の packet の時刻が命令の時刻と一致）．STOP の後に着く packet は chunk の残り（最大 16）で EOB で終わり，`w_r` の drain は 0 packet，読み直しの中身は 0 mismatch（STOP を注入した 6 run がどれも 1 回の読み直しで戻った）．RX-2 の Mock は読み直さないので変わらない（RX-4 の前提）．
  4. **Stop の後の残りと掃除（R5，R9）**：**VERIFIED**（流し直し R5・R5c 12/12 PASS：D＝1，200，2040 × slot 0，1 × 3 trial で次の record に前の残りがない．R9：overrun の後に掃除が 2 回かかり，その後の fullness は正しい．ただし R9 は雑音だけを録ったので，次の record の中身が前の残りでないことは R9 では確かめていない：R5 の 12/12 だけが中身の根拠．Astra m2）．Mock の「読み出しの後 `w_r` で次を録れる」の模型は保つ．
     **時間はまだ INFERRED**：Stop の後の掃除は 1 回で `w_r` ＋ 0.3〜0.8 ms（D＝1：3.29〜3.82 ms，D＝200：5.30〜5.74 ms，D＝2040：23.97〜24.48 ms．`R5SWEEP`）．`rx_ready` の掃除の項 `w_r` を 0.8 ms まで越えるが，次の origin は ready ＋ L（10 ms）の後なので命令の lead 5 ms は残る（INFERRED）．overrun の後の掃除は R9 で 2 回（4/4．時間は row にない）で，`2·w_r` 近くかかるなら D≥200 で ready ＋ L を越えうる（§8 の行，§9 の自信の低い所）．
  5. **遅れの判定の窓（R6）**：**VERIFIED**（流し直し 18/18 PASS，各 3 trial）．正常な start は F > 0 まで「packet 2 032 × D／200 MHz ＋ 0.35〜0.6 ms」で，`2·w_r` の 0.45 倍以下．`samples` < spp でも最大 0.629 ms（`R6-start2-d2040-r2.log:22`．v2 の「0.6 ms 以内」は誤り．Astra m2）．時刻が正の遅れた命令は走らず，揃えた T1 の出し直しは対照と同じ onset．ready の `2·w_r`（静まり）はそのまま．
  6. **Mock が宣言する値**：`spp` 2 032（owner 12-21，`w_r` は 200 MS/s 3.010 ms，1 MS/s 5.032 ms，D＝2040 23.726 ms：bench の `RXFACTS w_r_ms` と一致）．`U_r`，`C_r` は Q-C．読み直しの上限 R は Mock が宣言しない（Mock は読み直さない）ので RX-2 の値ではない（RX-4 で owner：§11 の Q-D）．**chunk は RX-2 で決める**（§1 の 10b．Mock は chunk を持たず，block を録るときの区切りで届けるが，Q-C の値は chunk と組でしか成り立たない）．
  7. **書きの帯域（R2，R10）**：**VERIFIED**．R2：2 port × 134 213 632 sample × 5 trial，誤り 0（書き 2 × 800 MB/s）．R10：設計の chunk 読み（1 048 576 sample＝4 MiB と 65 536 sample＝256 KiB）で，port 1 の 200 MS/s の record と重ねた読み出し（6 相．`--no-record` の対照を含む）× 2 chunk の 12 run（各 3 trial）がすべて PASS（失敗 0，読み直し 0．重ねた相の速さは 4 MiB で 955〜970 MB/s，256 KiB で 448〜458 MB/s）．よって RM-32 の除外（S18）は保たれる．DRAM の書きと読みは装置の中なので link によらず，1 GbE では読みが遅い分だけ軽い（INFERRED）．
     **RX-3／RX-4 へ回す一文**：「512 MB（134 217 728 sample）を一命令で読むと，record の有無によらず host の UDP rcvbuf errors が増えて sequence が抜ける（R10 の午前と `--no-record` の対照）．Module は一命令の大きさに上限を置き，chunk で読む（設計 §6.5 の chunk．R10 で 4 MiB と 256 KiB は PASS）．chunk の上限は Module の読み方の制約で，RX-3 の FFI（一 packet の `recv`）と RX-4 の chunk の組み立ての brief に書く．」
- **RX-2 の gate の条件（旧 §7 の 6）**：「R2 と R10 の結果の後」は**満たされた**（上の 7．10 GbE，X300 #1，chunk 読み）．代わりの条件：**owner が Q-C の値を決めた後**に `x3xx::replay_rx_terms` と chunk を固定する test（T21，T21b）を入れて gate する．実装（2a〜2d）は Q-C の前に始めてよい（他の test は terms から計算する）．
- 送信を伴う bench はない（RX-2 は Mock）．

## 8. bench の後に残る前提と，崩れたら変わる所

| 前提 | bench の結果 | 残り | 崩れたら変わる所 |
|---|---|---|---|
| 掃除の後の record はきれい（残りが次に入らない） | R5 12/12 で VERIFIED（R9 4/4 は回数と fullness だけ．中身は雑音で確かめていない） | arm の掃除（kill の後）は R7（RX-5） | — （RX-5 で R7 が崩せば KL に一項，ready に項） |
| Stop の後の掃除の時間は ready ＋ L に収まる | 1 回で `w_r` ＋ ≤ 0.8 ms（R5） | lead 5 ms が残ることは INFERRED（Module の record の始め 0.1〜0.2 ms：R6）．**設計 §7.4 の「掃除が ready を越えたら missed start」は字面では毎回当たる**（掃除は ready を 0.3〜0.8 ms 越える）．「掃除の終わりが origin − 命令の lead を越えたら」に直す（`82ed0401` で設計を直した．RX-4 の規則） | `rx_ready` の掃除の項の倍数（関数一つ） |
| overrun の後の掃除も ready ＋ L に収まる | R9 で 2 回（時間は row にない） | **INFERRED**．2 回で約 `2·w_r` なら D≥200 で ready ＋ L を越え，UHD は設計 §7.4 の missed start，Mock は fault の overrun の後も遅れない（Mock が実機より緩い）．ただし R9 は「領域が満ちて入口が詰まった」場合で，Module の overrun（radio の overflow，領域は満ちていない）で残りが出るかは別（INFERRED） | 掃除の項を `2·w_r` にする（`rx_ready` の引数一つと RX2-16 の mutant）．RX-2 は `w_r` のまま，code に `shortcut: overrun の後の掃除は w_r と置いた，R9 は 2 回．RX-4 の Fake で時間を測って倍数を決める` を書く（Astra，Neon M3 の処分）．RX-4 の Fake の掃除の模型と合わせて決める |
| 正常な start は `2·w_r` の中で F > 0，遅れは F＝0 で分かる | R6 18/18 で VERIFIED（最大 0.45 倍） | — | — |
| D によらず始まりと中身が合う（一 sample） | onset は D 12 値で VERIFIED．tone は D＝20〜2040 の 5 値で PASS | D＝1〜4 の tone（host も同じ途切れ），D＝5，10，100 の tone，1 GbE | Mock の record の時刻の定数と head．S31 の期待 |
| 分け前いっぱいの 2 port の書き，書きと読みの同時が帯域の中 | R2，R10（chunk 読み）で VERIFIED | 1 GbE（INFERRED：装置の中の帯域） | RM-32 の除外（S18） |
| `U_r` の読み出しで実物の Sink が落とさない | R3a は Sink なしの値だけ | R3b（RX-5） | `U_r` の値だけ（式は変わらない．T21 の一行） |
| 古い packet を時刻の印で捨てられる | R3a 9/9 で VERIFIED | — | RX-4 の読み直し．RX-2 の Mock は変わらない |
| overrun の後の fullness は書き終えた word | R9：満杯で領域ちょうど | 満杯でない overrun は起こせていない | `guaranteed_end` がさらに保守的になる（関数一つ．Mock も同じ値を渡すので parity は保たれる） |
| 2 ch（2 port）の読み出しも同じ速さ | 一 port だけ測った．Q-C は一 port の chunk の行を 2 つ続けた和（最大 3.016 ms＠1 MiB）で 2 port を作った | INFERRED（2 port の交互の読みは測っていない．stream は一台の上：RM-39，`channels.rs:800-`．v2 の「2 台 4 port」は無い形） | §1 の 10b の (i) で chunk を縮める（関数一つ．宣言は変わらない） |
| 他の stream の record と重なっても chunk の時間が延びない | R10 で 256 KiB は約 10 % 延びる，4 MiB はほぼ 0 %．1 MiB は測っていない | INFERRED．1 MiB が 10 % 延びても 2 port 3.59 ms ≤ `C_r` 5 ms，率 584 MB/s ≥ 400 | Q-C の余裕（§11） |
| chunk を読み終えてから publish するまでの host の処理（2 MiB の変換と約 260 block の publish）が余裕に入る | 測っていない（R3a の `RXCHUNK` は読みの時間だけ） | INFERRED．2 port の余裕 ＋2.02 ms を食う．RX-4 で測る（re-check m-1） | Q-C の `C_r` |
| 同じ device の送信 Replay の再生と受信の読み出しが DRAM を取り合っても chunk の時間が延びない（S28） | 測っていない | INFERRED（re-check m-4） | Q-C の余裕，KL の一項 |
| 読み直しが無い | R3a で STOP を注入しない run は `attempt=0` だけ | 読み直すと実機の block は宣言より遅れる（Mock は読み直さない） | KL の一項（§4 の (i)） |

## 9. 実装者，sub-step，mutation

workflow-ops §1 に照らすと：
- **2a**（Radio Model の記述と Vocabulary：selector，分け前と port，terms，capability，KeyDecl，RM-35，envelope と schema，RM-32，parser，新しい kind と payload，UHD と Mock の一時の refuse）：何を，どこに，どの test でが §1，§2，test plan §3 で決まっている → **DeepSeek**．review は **Opus＋Neon**（共有の規則の振る舞いを変える：RM-32，分け前）．
- **2b**（`replay.rs` の純粋関数と `Line::off`）：式と test が決まっている → **DeepSeek**．review **Opus＋Neon**（新しい規則）．
- **2c**（Mock の record，settle，列，届け方，clock，stats，`publish_rx` の分割と plan 36 の段・RF 前段・失敗の印の置き場，**fault，Run の終わり，abort，loss**．v2 の 2c と 2d を一つにした．Astra M7：`from_binding` の一時 refuse は 2c の最後の commit で消し，それまで受信 Replay の Mock は作れない）：lifecycle と wake の判断が残る → **Sonnet**．review **Opus＋Neon**．
- **2d**（参照 model の Mock の層と乱数の層，parity，spec の文，新しい KL の文案．`RefLine::off` と T24 は 2b に移した）：rig の時刻の判断（`mech:wall-clock-test-oracle` は Mock の virtual time なので当たらないが，step の進め方）→ **Sonnet**．review **Opus＋Neon**．

順は 2a → 2b → 2c → 2d．2a の中で既存の test（§2 の 7b）を直す．2a の後は両 Provider が `rx_replay: true` を refuse するので，branch の途中でも Mock だけが受ける状態はない．各 sub-step の終わりに：`cargo fmt --all`，`cargo test --workspace --no-run`，その段の test，`python3 plan/maintenance/tools/rules.py --base <その段の始まり>` が 0 件．
行の見込み：production 約 750（radio 350，Mock 400），test 約 1 700（model と generator 400，純粋 300，Mock の rig 600，乱数の層 200，parity 200），spec 約 100．計 約 2 550 で，設計 §14.1 の約 1 500 を越える（越えた分は test）．
mutation の行：`RX2-n` を約 30（test plan §8.1）．既存の anchor：RX-2 が触る Mock の関数に `mutations.json` の行が計 115（`publish_rx` 40，`emit_rx_until` 16，`from_binding` 13，`stop_at` 9，`start_rx` の arm 8，ほか．`d096f343` で数えた．v1 の「約 10」は plan 36 の前の見込み）．`publish_rx` の分割で code を動かすだけなら anchor の文字列は残るが，壊れる行は実装者が `rules.py` で数え直して報告する（§8.2）．

**自信の低い所**（review で見てほしい）：
- S27：最初の segment に宣言した handle を使い，その domain を T0 でない origin で登録する．KC-16（`pipeline.rs:795-830`）は宣言の rate だけを使い T0 から数えるので矛盾しないと読んだが，宣言の clock を「T0 が origin」と読む他の所（Python の `next_at`，capture の `at`）は読んでいない．
- clock を cut の後（読み出しの最初の block）に登録し，最後の block の後に過去の時刻 `instant(c)` で終える．Kernel の `end`（`domain.rs:472-487`．plan 37 K で行が動いた）は root の一致と二度目の end だけを検査し時刻を検査しないと読んだ（`d096f343` で VERIFIED）．plan 37 の `SampleClockRecord.estimate` は Mock が `register_sample_clock`（推定でない方）で登録するので `None` のまま（VERIFIED）．capture Sink（HD-10）が「終わった clock の後の block」をどう扱うかは読んでいない．
- Mock の code の保存は分け前の大きさまで（1 ch 200 MS/s で 1 GiB）．大きい `samples` の test や例は memory を食う．
- 列を plan と `Readout` から毎回作る．`by` が一意で，settle の前後で同じ segment を二度入れないことは test でしか守れない．
- **overrun の後の掃除の時間**（§8 の三行目）：Mock は fault の overrun の後も次の segment を遅らせない．実機で掃除が 2 回（約 `2·w_r`）かかるなら D≥200 で Mock が実機より緩い．R9 は「領域が満ちて入口が詰まった」場合で Module の overrun と同じかは INFERRED．RX-2 では `w_r` のまま作り，RX-4 の brief（Fake の掃除の模型）で倍数を決める．plan review の処分で `w_r` のまま（code に `shortcut:`）と決まった．
- **plan 36 との交互**：plan 36 の S2（帯域制限の経路）も `publish_rx` の受信の計算を触る見込み（handoff）．RX-2 より先に着地したら §1 の 20 と §2 の行を読み直す．
- **block の粒**（v3 で決めた：§1 の 10b）：Mock は block ごとに `E + C_r + bytes／U_r`（設計 §9.1 のまま），Module の刻みから `C_r` を外し，chunk を port 数で縮める．prefix の検算は bench の一 port の行から作った模擬で，2 port の交互の読みと 1 MiB の重なりは INFERRED（§8）．設計 §6.5 の刻みの文は orchestrator の設計の直し．
- **overrun で録りが止まった後の settle の時刻**：Mock は上限（か Stop）の時刻で settle する（§1 の 24）．UHD は上限＋`w_r` で fullness を読み，Stop なら Stop＋`w_r`．同じ時刻と読んだが，UHD が overflow の report（`ERROR_CODE_OVERFLOW`）で早く settle するかは RX-4（INFERRED）．早く settle するなら Mock の読み出しが実機より遅く，緩くはない．
- **段の `begin` の時刻**：MR-44 は「start の後に**publish した**最初の block で begin」と書く．受信 Replay では録るときに begin するので，MR-44 の文に受信 Replay の一文が要る（§10）．host と Replay で段の状態が同じ順に進むことは S31 の test だけが示す．

## 10. spec の文（DA-1．規則 ID は変えない）

- 07 **RM-4**：四つの鍵の行．（2a）
- 07 **RM-10，RM-11，RM-22**：`radio.RX_UNREAD`（warning，mark_artifact，Run の終わりに録れて読めていない sample があった），control 道，source は stream の node，payload `{ lost }`．RM-20 の schema の数．（2a）
- 07 **RM-12**：受信 Replay radio の `start_rx` は `radio.rx.samples` が必須，`record_max_samples` 以下，`record_align_samples` の倍数，三つの文と順．（2a）
- 07 **RM-17**：受信 Replay radio の窓は `w_r`（packet で block_len を見ない）を一文．受信 Replay の録りは overrun の後に再開しない（restart の文は当たらない）を一文．（2b）
- 07 **RM-20**：envelope の `replay: { tx?, rx? }` と `rx` の四つ．（2a）
- 07 **RM-21**：受信 Replay radio の受信 stream は Run の始まりから off で，`start_rx` で on になる．（2b）
- 07 **RM-25**：「The first receive segment starts at T0」に受信 Replay の例外．受信 Replay の ready は前の読み出しと掃除の終わり（RM-40）．（2b）
- 07 **RM-28，RM-29**：`rx_replay`，四つの capability は受信 Replay radio だけ．（2a）
- 07 **RM-32**：受信 Replay radio の受信の向きは和に入れない．（2a）
- 07 **RM-35**：四つの規則．（2a）
- 07 **RM-38**：Q-B の決定どおり「受信 Replay の読み出しも同じ」の一文．（2c）
- 07 **RM-40**：`plan_dram` が受信を数えること，port の文，`readout_ns`，読み出しの列（予約の順，radio の `free_at`），`rx_ready`，`record_span`，words と `guaranteed_end`（三つの終わり方），区間と tail の箇条，**読み出しの刻み**（block の時刻は `readout_ns`，Provider は chunk を `chunk_issue_ns` より前に出さず，chunk は `p·t(s) ≤ C_r` と `4s/t(s) ≥ U_r` を満たす：§1 の 10b）．*Test:* に純粋の test．（2b）
- 07 **RM-43**：受信 Replay の segment の row は cut で書く（`ended_at` は cut の時刻）．（2c）
- 09 **MR-2**：`rx_replay` の行（表の 42 行の隣）．**MR-3**：受信 Replay の値（`spp`，`U_r`，`C_r`，分け前）．**MR-11**：受信 Replay の stream は T0 に始まらない．**MR-12**：受信 Replay は録るときの区切りで届ける．**MR-22**：受信 Replay には当たらない（`applied: false`）．**MR-39**：linked でない受信 Replay の stream は読み出しの列に入らない．**MR-20，MR-21**：受信 Replay の record 中の fault．MR-21 の当てる stream は受信 Replay では「録り中の一番小さい番号」，無ければ当たらない（§1 の 24）．**MR-27**：row は cut で．**MR-29**：parse の `record`．**MR-35**（段の段落）と **MR-44**：受信 Replay では段の `begin` と計算は録るときで，読み出しで捨てた block も段の状態を変えない，失敗の印は読み出しも止める（一文ずつ）．新しい **MR-46**（次の空き．MR-44，MR-45 は plan 36 が使った．plan 36 の後の段が先に取れば繰り下がる）：record（録る時の計算と貯め方），届け方（`E + readout_ns`），clock，Run の終わり，stats．MR-23 の stats の列挙に三つ（受信 Replay radio だけ）．（2c，2d）
- 18 **UR-5**：`rx_replay: true` の一時の refuse（RX-4 で消す）．（2a）
- 各 spec の `## Changes` に一行（日付は着地の日．「02-rx-replay.md §4〜§9，RX-2」）．`rules.py --base <step start>` 0 件．`SCHEMA_CHANGELOG.md` と版は触らない．

## 11. owner に聞くこと（一つずつ．推す答えつき）

Q-A（予約の順に一本ずつ）と Q-B（`Full` は RM-38 で捨てる）は owner が 12-19 に決めた（設計の末尾の表）．spp 2 032 は 12-21．残りは bench の値だけ．

**Q-C（今聞く．RX-2 の gate に要る）受信 Replay の読み出しの宣言 `U_r`（`radio.perf.rx_readout_bytes_per_s`），`C_r`（`radio.perf.rx_readout_fixed_ns`）と Module の chunk（§1 の 10b の規則の上で決める）．**この値を採ると，受け入れ済みの設計 §6.5 の届け方の規則（chunk の刻みに `C_r` を入れる）が変わる**（re-check m-7）**
- **推す値（仮．R3b〈RX-5〉の後に owner が採り直す）**：10 GbE は `U_r` ＝ **400 000 000 B/s**，`C_r` ＝ **5 000 000 ns**，chunk ＝ port ごと **262 144 sample（1 MiB）**．1 GbE は `U_r` ＝ **80 000 000 B/s**，`C_r` ＝ **15 000 000 ns**，chunk ＝ **65 536 sample（256 KiB）**（1 GbE は何も測っていない．INFERRED：一 chunk 約 2.7 ms と見て 2 port 5.4 ms ≤ 15 ms，率 約 97 MB/s ≥ 80．15 ms は送信の `tx_upload_fixed_ns` の 1 GbE の値〈`x3xx.rs:478`〉と同じで，2 port 5.4 ms の約 2.8 倍の余裕：re-check m-5）．
- **宣言の向き**：`U_r` は `UpperBound`，`C_r` は `LowerBound`（Mock が実機より早く届けない：§65 の 35）．`U_r` ≤ `radio.perf.rx_bytes_per_s`（10 GbE で 800 MB/s．設計 §3 の 2，§4.1）．
- **規則の上の確かめ（10 GbE．bench の行から）**：
  - (i) `p · t(s) ≤ C_r`：1 MiB の chunk の最大は一 port 1.630 ms（`R3a-cells-r2.log` cell 1，`RXCHUNK attempt=0` の 1 024 行），続く 2 行の和の最大 3.016 ms（2 port の模擬）．2 × 1.630 ＝ 3.26 ms ≤ 5 ms．
  - (ii) `4·s／t(s) ≥ U_r`：1 048 576 B／1.630 ms ＝ 643 MB/s ≥ 400 MB/s．
  - **prefix の模擬**（`RXCHUNK` の行を順に，`done_k = max(issue_k, done_{k−1}) + g_k`，`issue_k = E + (k の前の byte)／U_r` と，Mock の chunk k の最初の block の時刻 `E + C_r + (k の前の byte ＋ 一 block の byte)／U_r` を比べた最小の余裕）：1 MiB で 1 port ＋3.39 ms，2 port ＋2.02 ms．256 KiB でも 1 port ＋4.38，2 port ＋3.81 ms（`R3a-1pkt-r2.log` ＋4.36／＋3.82，`R3a-odd` ＋4.42／＋3.91，`R3a-stop-mid-chunk-same` ＋4.51／＋4.10）．
  - **合計**（宣言 `C_r ＋ bytes／U_r` ≥ 測った `RXREADOUT total_ms`）：R3a の 6 cell（1 GiB：256 KiB 2 143.4，1 MiB 1 369.3，4 MiB 1 191.6 ≤ 2 689.4 ms．256 MiB 536.2 ≤ 676.1，64 MiB 137.1 ≤ 172.8，16 MiB 34.4 ≤ 46.9）と R10 の 36 回（536.9 MB．4 MiB 546.8〜562.0，256 KiB 1 054.9〜1 197.7 ≤ 1 347.2 ms）が全部成り立つ（Astra の表の 42 cell）．
- **`U_r` の理由**：800 MB/s は host の受信が落ちる速さ（1 ch 200 MS/s で静かな host でも 19/20：設計 §3 の 2．capture 二つで落ちる：KL-5 の Workaround）なので，R3b の前の仮の値は遅い側に置く．400 MB/s は 1 MiB の chunk で (ii) を満たし（643 MB/s），合計は全 cell で満たす．256 KiB の chunk では (ii) がちょうど境（262 144 B／0.656 ms ＝ 399.6 MB/s）で満たさないので，chunk は 1 MiB にする（模擬の余裕は 256 KiB でも正だが，`C_r` の余りで救われているだけ）．値は `x3xx::replay_rx_terms` と T21 の一行で，R3b の後に動かしても他の test は壊れない．
- **`C_r` の理由**：v3 の規則で `C_r` は「一 chunk を全 port で読む時間」を覆えばよい（v2 の 12 ms は設計 §6.5 の刻みのまま 4 MiB を覆う値だった）．1 MiB の 2 port 3.26 ms に余裕を足して 5 ms．短い segment を続ける使い方で毎回待つ時間が 12 ms から 5 ms になる．
- **退けた案**：
  - (a) **設計 §6.5 の刻みのまま**（chunk k を `E + C_r + …` で出す）で `C_r` を何 ms にしても：模擬の余裕は 256 KiB 1 port −0.62，2 port −1.19，1 MiB −1.61／−2.98，4 MiB −5.22／−9.89 ms（400 MB/s で．`C_r` は両辺に入って消える）．chunk ごとに Mock が実機より早い．
  - (b) `U_r` ＝ 800 MB/s，chunk 4 MiB，`C_r` ＝ 12 ms（刻みは v3．800 MB/s を採るなら一番公平な形：re-check m-6）：(i) 2 × 5.241 ＝ 10.48 ms ≤ 12 ms，模擬の余裕は 1 port ＋6.77，2 port ＋2.09 ms で，bench の行の上では成り立つ．退ける理由は二つ．(ii) の余裕が 0.04 %（4 MiB の最悪 5.241 ms で 800.3 MB/s）しかなく，重なりや Sink で少し遅れるだけで崩れる．800 MB/s は host の受信が落ちる速さそのもの（設計 §3 の 2，KL-5）．（v2 で並べた「800 MB/s，5 ms」は 1 MiB と 256 KiB で (ii) が崩れ〈模擬 −23，−777.6 ms〉，4 MiB でも (i) が崩れる〈−0.23／−4.91 ms〉ので，比べる相手にならない．）
  - (b′) `U_r` ＝ 500〜600 MB/s，chunk 1 MiB：(ii) は 643 MB/s で満たすが余裕が 7〜29 % で，R10 で 256 KiB の chunk が record と重なって約 10 % 延びたこと，1 MiB の重なりと R3b（Sink）を測っていないことから，R3b の前に上げる根拠がない．R3b の後に上げる．
  - (c) chunk 4 MiB，`C_r` ＝ 15 ms：成り立つ（2 port の余裕 ＋5.11 ms）が，segment ごとに 10 ms 多く待つ．4 MiB の利点（命令の費用 5 % 以下）は宣言の `U_r` 400 MB/s では使わない．
  - (d) chunk 4 MiB，`C_r` ＝ 10 ms：(i) が 2 × 5.241 ＝ 10.48 ms ＞ 10 ms で崩れる（続く 2 行の和の最大 9.932 ms で模擬の余裕は ＋0.11 ms だけ）．
  - (e) Mock が chunk ごとに届ける（chunk を宣言の項にする）：capability が一つ増え，Mock が chunk を知る．宣言二つと定数で足りる．
- **代わりに失うもの**：宣言が遅い（1 GiB の分け前の読み出しは 10 GbE で約 2.7 s．800 MB/s なら 1.35 s）．
- **残る INFERRED**：2 port は一 port の行を二つ足した模擬（交互の読みは測っていない），1 MiB の chunk と record の重なり（R10 は 256 KiB で約 10 % 延び，4 MiB でほぼ 0 %．1 MiB が 10 % 延びても 2 port 3.59 ms ≤ 5 ms，率 584 MB/s ≥ 400），Sink を通した速さ（R3b），chunk を読み終えてから publish するまでの host の処理（余裕 ＋2.02 ms を食う．RX-4 で測る），同じ device の送信 Replay の再生との DRAM の取り合い（S28），一 packet の FFI（`R3a-1pkt` 1 run），1 GbE の全部，読み直しの後（Mock は読み直さない．KL の一項）．

**Q-D（RX-4 の brief で聞く．RX-2 には要らない）読み直しの上限 R**
- **推す値**：R ＝ 3（chunk ごと）．
- 理由：STOP を注入した 6 run がどれも 1 回の読み直しで戻り，自然な失敗は 0（R3a の 6 720 chunk，R10 の 12 run）．R3a は `retries=3` で流した．
- 退けた案：R ＝ 1（同じ chunk の中の二度目の一時の失敗で segment が終わる．読み直し一回は約 `w_r` ＋ 一 chunk で安い），R の上限なし（link が死ぬと Run の終わりまで回る．設計は tail と loss の道を求める）．
- 残る INFERRED：自然な失敗の率（0 しか見ていない）．

KL の文，新しい refuse の文，`RX_UNREAD` の severity と reaction は着地のときに owner が見る（v2-6〜8，AGENTS §9．Astra M8）．overrun の行の `lost` の読み方，Q6 を `Line::off` で作ること，S32 の扱い（Orderly は `RX_UNREAD`），新しい MR と KL の番号，overrun の後の掃除を `w_r` に置くこと（`shortcut:`）は orchestrator が決めて記録した（`rx2-dispositions.md`）．**設計の直し**（orchestrator）：§6.5 の刻み（`02-rx-replay.md:251` の「始まり＋`C_r`＋k の前の byte／`U_r`」）から `C_r` を外し，chunk の二つの条件を足す（§1 の 10b）．§7.4 の missed start の文と KL の番号は `82ed0401` で直った．

**Q-C（owner への問い．このまま渡す）**

問い：受信 Replay の読み出しで Mock が宣言する速さ `U_r`，固定の時間 `C_r`，Module が一度に読む大きさ（chunk）を，link ごとに次の値にしてよいか．この値を採ると，受け入れ済みの設計 §6.5 の届け方の規則が変わる．今の規則は chunk を出す時刻に `C_r` を足すが，そのままだと Mock の block が実機より早く届く．新しい規則では chunk の時刻に `C_r` を足さず，「二 port で一 chunk を読む時間 ≤ `C_r`」と「chunk の大きさ ÷ 読む時間 ≥ `U_r`」を満たすよう chunk を選ぶ．

推す値（R3b の後に採り直す仮の値）：
- 10 GbE：`U_r` 400 MB/s，`C_r` 5 ms，chunk 1 MiB（port ごと）．根拠：RX-0 の bench（`R3a-cells-r2.log`）で 1 MiB の chunk は最悪 1.630 ms，二 port でも 3.26 ms で 5 ms に入り，速さは 643 MB/s で 400 を上回る．bench の行を順に流した模擬で，Mock はどの block も実機より 2 ms 以上遅い．読み出しの合計時間も測った 42 回すべてで宣言以下．
- 1 GbE：`U_r` 80 MB/s，`C_r` 15 ms，chunk 256 KiB．根拠：測っていない（INFERRED）．一 chunk 約 2.7 ms と見て二 port 5.4 ms．15 ms は送信 Replay の 1 GbE の固定時間と同じ値．

退けた案：
- 設計 §6.5 の規則のまま（`C_r` を何 ms にしても）：chunk ごとに Mock が実機より 0.6〜9.9 ms 早く届く．
- 800 MB/s，chunk 4 MiB，`C_r` 12 ms：bench の上では成り立つが，速さの余裕が 0.04 % しかなく，800 MB/s は host の受信が落ちる速さそのもの（KL-5）．
- 500〜600 MB/s：Sink を通した速さと record との重なりを測るまで，上げる根拠がない．
- chunk 4 MiB，`C_r` 15 ms：成り立つが，segment ごとに 10 ms 多く待つ．
- chunk 4 MiB，`C_r` 10 ms：二 port で 10.48 ms かかり 10 ms に入らない．

INFERRED のまま残るもの：
- 二 port は一 port の測定を二つ足した模擬（交互の読みは測っていない）．
- 1 MiB の chunk と他の record の重なり，送信 Replay との DRAM の取り合い．
- 読み終えてから publish するまでの host の処理時間（RX-4 で測る）．
- 実物の capture Sink を通した速さ（R3b，RX-5）．
- 1 GbE の全部．
- 読み直しの後は実機が宣言より遅れうる（Mock は読み直さない．KL に一項）．

## 12. 古い前提と直した所（v1 → v2，v2 → v3．`d096f343` で読んで確かめた所だけ）

| v1 の前提 | 今の main | 直した所 |
|---|---|---|
| 行番号は `a794469e` | `ezsdr-radio`，UHD の `provider/`・`control.rs`・`tests/hardware.rs`，`schemas/radio`，Kernel の `pipeline.rs` は変わらず．Mock の `lib.rs` は plan 36 で約 600 行増（関数は +135〜+481 行）．`domain.rs` の `end` は 405 → 472．`session.py` の `Rx.start` の `params` は 664 → 669．Mock の test の `run_to_due`（5874）と `tests/timeline.rs:237` は同じ | §1 の 1，18〜25，§2 の 7，10，11，§4，§9 |
| `publish_rx` は channel model と head と `rx_clipped` だけ | plan 36 が受信の段（`sim.radios`，`begin`／`Why`），RF 前段（CH-14，窓 W と read floor），失敗の印 `user_code_failed`（MR-44，MR-45），`impairment_interpolated`／`_outside` を足した | §1 の 20 と退けた形，S31，S32（新），§9，§10（MR-35，MR-44） |
| 新しい規則は MR-44 | MR-44（Simulation impairments），MR-45（RF front end）は使用済み | 新しい規則は MR-46（次の空き）．test の名は test plan で `mr_46_*` |
| 新しい KL は KL-61 | KL-61（X310 の DC 除去），KL-62，KL-63 は使用済み | 着地のときの次の空き（今は KL-64）．設計 `02-rx-replay.md` は `82ed0401` で「着地のときの次の空き」に直った |
| Q-A，Q-B は owner への問い | owner が 12-19 に決めた（推した答えどおり） | §1 の 22，退けた形，S19，S25，§4，§10 の RM-38，§11 |
| stats の初期値は 538 行，鍵は十二 | 673 行，`impairment_interpolated`，`impairment_outside` が増えた．Manifest の節に `delays` | §2 の 10．test plan の T37 |
| 既存の mutation の anchor の直しは約 10 | 触る Mock の関数に 115 行 | §9，test plan §8.2 |
| 【bench】：D，`U_r`，`C_r`，残り，窓，R2・R10 | §7 のとおり | §3 の S1，S18，§7，§8，§11 |

v2 → v3（plan review の処分）で直した前提：

| v2 の前提 | 本当は | 直した所 |
|---|---|---|
| Run の終わりの `stop` は `advance(now)` で期限の来た block を出してから tail | `stop`（3608-3644）は頭で `advance(now)` を呼ぶ．設計 §8.3 は `stop` の中で何も publish しない | §1 の 25，S1b，S7 |
| `Readout` を消せば次の ready と列は plan から作れる | 読み終えた segment の end が無くなり，prune（`timeline.rs:236-246`）の後に ready の床が消える．unlinked の stream も plan に残る | §1 の 12，18，21，S16f，S16g |
| 設計 §6.5 の刻み（`C_r` を含む）で Mock は実機より早くない | chunk ごとに Mock が早い（R3a の模擬で −0.6〜−9.9 ms） | §1 の 10b，§11 の Q-C |
| `guaranteed_end` の満杯の分岐は overrun にも当たる | `k_f = n − 1` で B ＝ n になり配列の外 | §1 の 14，S8 |
| `line()` は受信 Replay でも同じ | host の call 2 000 sample と allowance 3 ms が `begin` に入る | §1 の 18，S16h |
| 2 台 4 port の stream | RM-39 で stream は一台（高々 2 port） | §8，§11 |
| `measurement.rs` の関数は `worst` | `profile_value`（342-385） | §2 の 4 |
| R6 の短い record は 0.6 ms 以内，R9 は中身も確かめた | 最大 0.629 ms．R9 は雑音だけ | §7 の 4，5，§8 |
| 既存の test は `radio_model.rs` の parser test | parser の test は `src/lib.rs:893-908`．他に `tests/channels.rs:243`，`radio_model.rs:100` など | §2 の 7b |

## 13. plan review の指摘と直した所（v3）

| 指摘 | 直した所（brief／test plan） |
|---|---|
| Astra B1（Run の終わりの publish と Q5′） | brief §1 の 25，S1b，S7．test plan T39，T45 |
| Astra B2，Neon B2（`Readout` を消すと予約の順と掃除の床が消える，unlinked） | brief §1 の 11，12，18，21，S16f，S16g．test plan T27b，T27c，T29b |
| Astra M1（block の粒） | brief §1 の 10b，§7 の 2，§9，§11 の Q-C．test plan T21，T21b |
| Astra M2（参照 model の境界：`k_f` ＝ 0，n − 1，空の区間，設計の例） | brief §1 の 14，15，S8．test plan §1.2 の境界の表，T18，T19，T26b，T40 |
| Astra M3，Neon B1（overrun の lifecycle，二発目，満杯の分岐） | brief §1 の 14，24，S8，S8d．test plan T18，T40，T43 |
| Astra M4（model の入力に stream と終わり方が無い，`line()` は private，row の field） | test plan §0（観測），§1.2 の `ReplaySequence`，T27，T29，§5.1 |
| Astra M5（`run_to_due`，T32 と T35） | test plan §0 の `run_due`，T32，T35 |
| Astra M6（S20，2 ch，奇数の Stop） | brief S8e，S20．test plan T19b，T26，T30 |
| Astra M7，Neon M2（sub-step の green，既存の test） | brief §2 の 7，7b，9，10，11，§9．test plan §7，§9 |
| Astra M8（EA-16 と staged，RM-17／MR-22／MR-12 の範囲，文と severity は owner） | brief §1 の 19，20，§4，§10，§11，S33．test plan T53 |
| Astra m1（mutation の行） | test plan T8，T12，T18，T45 と §8.1 の RX2-8，12，18，31 |
| Astra m2（R6，R9，`profile_value`，T15） | brief §2 の 4，§7 の 4，5，§8．test plan §10 |
| Neon B3（`line()` と `Profile` の call・allowance） | brief §1 の 18，§2 の 10，S16h．test plan T28b |
| Neon M1（B ＝ 0 の完了，block 0 から `Full`） | brief §1 の 22，S8，S19．test plan T26b，T35 (a) |
| Neon M3（`C_r` 12 ms が 2 port の最悪に届かない，掃除の `shortcut:`，S32） | brief §11 の Q-C（規則が変わり 5 ms で 2 port 3.26 ms を覆う），§8，§1 の 25，S32．test plan T34b |
| Neon m1（R1p の log，RM-39） | brief §7 の 1，§8 |
| Neon m2（rollback と cleanup の初期化，`measurement.v1.json`，T30 の奇数 c） | brief §1 の 21，§2 の 5，10．test plan T29，T30 |
| re-check M-1（fault は stream を名指せない，止まった stream に二発目が当たる） | brief §1 の 24，S8f．test plan §1.2，§2，T43b |
| re-check M-2（列の (3) が一つ） | brief §1 の 21，S16i．test plan T27d，§5.1 |
| re-check の Minor（Opus m-1〜m-7，Neon m1〜m4） | brief §1 の 10b（関数），24（`true`，`k_f = n`），25（clock，drain の wake），§8（host の処理，DRAM の取り合い），§11（(b) と (b′)，(d)，1 GbE の 15 ms，§6.5 が変わる旨，独立の Q-C）．test plan §11 |
