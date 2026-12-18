# RX-1：共有の `timeline` の有限の segment と `radio.rx.samples`（両 Provider の host の道）— brief（v2）

**危険：あり**．受理済みの状態機械 `ezsdr_radio::timeline`（RM-16/21/25）の規則を変え，uhd-rx の missed start（UR-17）と両 Provider の `start_rx` の受け取りを変える（AGENTS.md §9 step 1 の lifecycle と fake／実機の境）．test plan（`rx1-test-plan.md`）と plan review が要る．
設計：`plan/phase8c/02-rx-replay.md` §6.2，§6.4 の host の行，§4.3，§10，§14.1〜14.3，owner 決定 v2-2 と **v2-2′**（2026-12-18：後ろの start は床 `e` だけを予約のときに固定し，origin は RM-25 の式で計算し直す．Q6 は受信 Replay だけで host に効かない）．
前提：RX-1 の頭は main に着地した（`d2fe8b1e`：selector `tx_replay`，envelope `replay: { tx }`）．RX-1 は main（`6ab0fd96`）の上に乗る．行番号は `6ab0fd96` で読んだ（頭は下の file を一行ずつ置き換えただけで行はずれない：VERIFIED `git diff --stat 714bca5f 6ab0fd96`．`x3xx.rs` は 440 だけを引く）．
v2：plan review（Astra `rx1-plan-astra.md`，Neon `rx1-plan-neon.md`）の指摘ごとの処分は `rx1-dispositions.md`．書いた人：Opus（読むだけ），2026-12-18．

## 1. 何をするか（推す形一つ）

`start_rx` は param `radio.rx.samples = n`（Int，1 以上）を一つだけ取れる．その segment は sample `n` で終わる予定（**上限**）を持つ．上限は segment に属し，他の segment を切らない．規則は `timeline` に一度だけ書き，両 Provider はそれを読む（`mech:radio-rule-implemented-twice` の答え，spec 22 VH-7）．

型と規則（sub-step 1a．Provider はまだ上限を予約しないので，振る舞いは変わらない）：
1. `Kind::Start { bound: Option<i64> }`．`None` は上限なし．今の `Kind::Start` はすべて `{ bound: None }` にする．`Segment` に `bound: Option<i64>` を足す．これはその segment を始めた start の上限（segment の sample index）で，**まだ効いている間だけ** `Some`（3）．`Segment::ends_at_bound()` は `bound.is_some() && cut == bound`．
2. `State::replay`（`timeline.rs:439`）：受信の line で各 item の前に確かめる．走る segment（refuse された仮の segment も含む）に上限があり `instant(bound) ≤ item.e` なら，上限で切る：`cut = bound`（`bound` は残す），`previous = (instant(bound), config)`，`on = false`，`refused_running` を戻す．仮の segment は plan に入れない．同じ時刻では上限が Stop，End，Start，fault より先に効く．`over` と送信の `ended` の確かめは今のまま，その後に置く．
3. `State::cut`（488）：Stop，End，loss が上限より先に切った segment は `bound = None` にする（§6.2「上限は segment と一緒に消える」）．これで `ends_at_bound()` は「自分の上限で終わった」ことだけを言う．Stop の e が `(instant(n−1), instant(n))` にあって上限と同じ sample に丸まっても，その segment は Stop で終わった（`ends_at_bound()` は false．Neon B1）．上限の時刻ちょうどの Stop は 2 により何もしない（上限が先）．
4. `begin`（520）：上限つきの segment の `instant(bound)` を計算する．表せなければ `TimeError::Overflow` で，今の「line が表せない予約」の refuse（RM-25）に乗る．`samples = i64::MAX` はここで落ちる．
5. plan（`Line.plan`，`timeline::plan`：396）：走る上限つきの segment は `cut = Some(bound)`（予定の終わり）で見せる．`made(origin, config, t, seq)`（248）は「t までに起きたこと」のまま．上限が cut になるのは `instant(bound) ≤ t` のときだけ（同じ時刻の item と fault より先）．`replan`（264）と `finish`（474）に horizon（`Option<i64>`）を渡す．plan は horizon なし，`made` は `Some(t)` で呼ぶ．
6. `streaming()`（258）：replay の最後が on で，channel があり，走る segment（仮を含む）に上限が**ない**ときだけ true．
7. `Line::bound_end() -> Option<i64>` を足す．replay の最後が on で，走る segment（仮を含む）に上限があれば，その `instant(bound)` を返す．`command_instant`（274）は受信の line で `.max(bound_end)` をとる．これは**床 `e`** で，予約のときに item に固定される．origin は `begin` が replan のたびに RM-25 の式 `max(e, 前の cut＋L, ready′＋L)` で計算し直す．よって前の segment が後の Stop で早く切れると，origin は `e` の方へ最大 R＋L（X3xx で 15 ms）寄る．`e` より前には来ない（v2-2′）．
8. `prune`（223）は変えない．上限は次の item の前か plan の終わりで処理する（遅延）．prune の同値の test が守る（test plan T2）．
9. parser：`ezsdr_radio::start_rx_samples(params: &BTreeMap<Key, Value>) -> Result<Option<i64>, String>` と `RX_SAMPLES = "radio.rx.samples"` を `lib.rs` の `START_RX`（40）の隣に置く．vocabulary の key ではない（Command の params は key position でない：SB-2，VERIFIED）．先に知らない鍵，次に型を見る．文は §4.3 のとおり：`RM-12: start_rx takes no param <key>`，`RM-12: start_rx radio.rx.samples must be an Int of at least 1`．`i64::MAX` は parser では通り，4 で落ちる．Replay の三つ（必須，上限，align）は RX-2 が同じ関数に足す．`START_RX` の doc（「no params」）も直す．
   両 Provider の `start_rx` は **target の確かめ → parse → `at` の変換 → `Staging::start` → `command_instant` → 予約** の順にする（悪い `at` と悪い `samples` が一緒なら，両方とも RM-12 の文．Neon m1）．

退けた形：
- **上限を `Stop` の item として予約する**：後に予約した segment を切る（Astra B3．VERIFIED：`timeline.rs:451-466` は Stop を segment で区別しない）．
- **`Item.bound`（全 item に field）**：Stop や End にも上限を付けられてしまう（`mech:invariant-outside-type`）．`Kind::Start { bound }` は直す箇所が多い（§2 #4）が，compiler が全部拾う．test では `const START: Kind = Kind::Start { bound: None };` を置けば差分が小さい．
- **`made` でも上限を最初から cut として見せ，消費者が時刻を比べる**：Mock の `rx_runs`，UHD の `Streams::book` の `cuts`，abort の確かめ，Mock の層 2 の `active_rx` の四つが同じ比較を別々に書くことになる（`mech:planned-state-read-as-actual`，`mech:radio-rule-implemented-twice`）．
- **prune で過ぎた上限を先に切る**：返す segment と `start` の状態が変わるだけで，それを読む者がいない．
- **Mock が上限まで届けた時点（上限の時刻より前）で settle する**：`made` の「t までに起きたこと」と食い違い，fault が当たるかどうかの時刻とずれる．
- **`Segment.ended_by_bound: bool` を足す（Neon B1 の案）**：`bound` と二つの field が同じことを言い，食い違いうる（合成の状態）．3 の「先に切られたら上限を消す」だけで `ends_at_bound()` が正しくなる．
- **`timeline::cut` で delivered を `.min(bound)` に抑える（Neon m1）**：上限を越えた delivered は Provider の bug である（uhd-rx は chain の cut までしか読まない：`rx.rs:556-563`．Mock は cut で止める：`lib.rs:752-755`）．抑えるとその bug が隠れる．test の `check()` で `cut ≤ bound` を確かめる．

## 2. 変える所

| # | 段 | file：関数（`6ab0fd96` の行） | 変えること | tag |
|---|---|---|---|---|
| 1 | 1a | `crates/ezsdr-radio/src/timeline.rs`：`Kind`（102），`Segment`（140），`replay`（439），`finish`（474），`cut`（488），`begin`（520），`made`（248）と `replan`（264），`streaming`（258），新しい `bound_end`，`command_instant`（274），`plan`（396） | §1 の 1〜8．`streaming`，`made`，`Segment.bound` の doc | VERIFIED |
| 2 | 1a | `crates/ezsdr-radio/src/lib.rs`：`START_RX`（40）の doc，新しい `RX_SAMPLES` と `start_rx_samples` | §1 の 9 | VERIFIED |
| 3 | 1a | UHD `provider/core.rs:650` | `item.kind == Kind::Start` → `matches!(item.kind, Kind::Start { .. })`（compile のため） | VERIFIED |
| 4 | 1a | literal：`Kind::Start` 約 90 箇所，`Segment { .. }` 約 20，`Item { .. }` 22〜35（grep の条件で違う） | `Kind::Start { bound: None }`，`== Kind::Start` → `matches!`，`bound: None`．数は目安で，compiler が全部拾う | VERIFIED（grep） |
| 5 | 1a | generator の `Op::StartRx` の網羅の pattern：generator 自身の `schedule`（`Op::StartRx { at: Some(ns) }`），Mock `tests/timeline.rs:93`，UHD `provider/control/differential.rs:196` | `samples` を足すと compile しない．1a では `{ at, .. }` にする（`sequence` は常に `None`）．`{ .. }` の所（層 1 :936，:975，層 3 :92，:1215）はそのまま | VERIFIED（Neon B3，Astra M6） |
| 6 | 1a | 頭の再確認で残った旧鍵名の comment と `expect` の文：acceptance `tests/x3xx.rs:277,286-287`，`tests/parity.rs:19`，radio-uhd `tests/fake.rs:16124,16136`，radio `tests/measurement.rs:499`，`tests/channels.rs:1267` | selector の鍵を言う所を `tx_replay` に（`replay: true` → `tx_replay: true`，「takes `replay`」→「takes `tx_replay`」，「not `replay`」→「not `tx_replay`」）．envelope の object は `replay` のまま（中は `{ tx }`）．test の関数名と振る舞いは変えない | VERIFIED（各行を読んだ） |
| 7 | 1a，1b | `plan/maintenance/tools/mutations.json` の既存の行 | その段が変える行の anchor を，old／new の意味を保って直す（表は test plan §9.2） | VERIFIED（scan） |
| 8 | 1b | UHD `provider/control.rs`：`start_rx` の arm（531〜558） | guard の `&& params.is_empty()` を消す．順は §1 の 9（parse の refuse は `UR-26: {reason}`）．`Kind::Start { bound }` | VERIFIED |
| 9 | 1b | UHD `provider/core.rs`：`Streams::book` の abort の確かめ（643） | 前置きの `segment.cut.is_none() &&` を消す．`cuts`（637：`made` を e で読む）だけで足りる．plan に `cut = Some(bound)` で載る始まっていない有限の segment を落とさないため．上限なしの segment では同じ（UHD の Stop は予約の時刻に効くので，plan に `cut = Some` で載る segment は e でも切れている） | 穴は INFERRED（読んだ．U5 が示す） |
| 10 | 1b | UHD `provider/rx.rs`：`receive()` の `LateCommand`（589〜595） | §5 の述語にする：chain→streams の lock の中で `refresh_intent`（891）を呼んでから plan の segment を読み，`ends_at_bound() && streams.stop.is_none()` のときだけ missed start の道（623）へ．他は今の stop-late で，timing の `rx_stop_late` の `cut` は refresh の後の chain の cut | VERIFIED（今は refresh なしで `chain.cut().is_some()` だけを見る） |
| 11 | 1b | UHD `rx.rs`：missed start の arm（623〜653） | 10 で読んだ上限の時刻を使う．`T1 ≥ instant(bound)` なら restart の命令を出さない：`LATE_COMMAND { requested: O, applied: T1 }` を一つ，timing は今の `rx_stop_late`（cut＝上限の時刻．`stats.rx_stops_late` に自動で数える：`core/records.rs:11`），`request_end_now` と `try_end`（309）で終える．`RX_OVERFLOW` は出さない．`T1 < instant(bound)` なら今の restart で，上限は O＋n のまま．`T1 ≥ instant(bound)` は `i1 ≥ n` と同じ（T1 と O は lattice の上なので `T1 − O = m·num`，`i1 = m·den`） | VERIFIED（§6.4 の host の行） |
| 12 | 1c | Mock `crates/ezsdr-mock-radio/src/lib.rs`：`start_rx` の arm（2011〜2035） | target の確かめ（今の文）→ parse（`MR-29: {reason}`）→ `to_v(at)` → `Staging::start` → `command_instant` → `Kind::Start { bound }` | VERIFIED |
| 13 | 1c | Mock：`schedule_wakeup`（1003．受信の loop は 1018〜1037） | 走る segment が `rx.next >= cut && !rx.ended` なら，`time::v_of(origin, ratio, cut)`（`rx_settle` が clock を終える式）に起きる．`==` でなく `>=`：overrun の `kg` が上限を越えると `next > cut` になる（`lib.rs:958`） | VERIFIED（今は `rx.next < cut` の間しか起きない：1020） |
| 14 | 1c | Mock：`rx_settle`（1641），`rx_runs`（905），`rx_cut`（1607），`emit_rx_until`（734） | 変えない．`made` が時刻を見るので，上限の前の fault は当たり，上限の時刻の step で settle する | INFERRED（道を読んだ．M1，M4 が示す） |
| 15 | 1d | `crates/ezsdr-acceptance/tests/parity.rs` の helper と P1〜P5，層 2（Mock `tests/timeline.rs`），uhd-control の層（`provider/control/differential.rs`），層 3（`provider/rx/differential.rs`）の bounded の loop | test plan §6，§7 | — |
| 16 | 1b〜1d | spec 07，09，18 | §9 | — |

変えない所：UHD の `recv_len`（556），`recv_timeout`（570），`timeout`（666），`follow`（215），`planned_end`（405），`end_cut`（366），`refresh_intent`（891）の中身，RM-43 の `ended_at`（`core.rs` の `record_segments`），Mock の `rx_cut`．これらは plan の cut を読むだけで，上限は「予定の cut」として今の保留の cut の道に乗る（§6.2 の論理の cut）．VERIFIED：`ur_17_a_finite_segment_delivers_through_its_cut`（rx.rs:3035）が，手で書いた有限の plan で同じ道を通している．`Streams::changed`（core.rs:821-833）は RX の chain を動かさないので，uhd-rx は `follow` か `refresh_intent` を呼ぶまで新しい cut を知らない．これが 10 で refresh を呼ぶ理由．

## 3. 操作の列と期待

記号：L＝`rx_start_lead`，R＝`call·比＋allowance`（cut の後の ready），c＝A の上限の時刻．数は x3xx の terms（L＝10 ms，call 2 000 samples，allowance 3 ms，1 MS/s：R＋L＝15 ms）．

| # | 列 | 期待 | tag |
|---|---|---|---|
| S17 | Stop の後に `start(samples=n)`（n＝1，2，4 999） | O＋n で止まる．clock の終わりと RM-43 の行の `ended_at` は `instant(n)`．最後の block は n で終わる．`rx_stops_applied` が一つ増える（Mock は cut を数え，UHD は時刻なしの stop を数える）．次の start は Stop なしで受ける | 論理の cut の道は VERIFIED．実機の奇数の cut は INFERRED（Stop の cut と同じ道） |
| S5 | 10 ms で Stop，A＝`start(n=100 000)`（O_A＝25 ms，c＝125 ms），30 ms に `at`＝40 ms の B | B を受ける（A の間は streaming でない）．B の e＝c＝125 ms，origin＝`lattice(max(c, c＋L, max(ready, c＋R)＋L))`＝140 ms．A の上限は B を切らない．clock は二つ | VERIFIED（v2-2） |
| S5b | A＝[O_A, O_A＋1 s)，200 ms で Stop，300 ms に B（at なし）．その後 1 200 ms で Stop | A は 200 ms で切れ，上限も消える．B は `lattice(max(300, 200＋L, max(300, 200＋R)＋L))`＝310 ms から．A の古い上限の時刻は何も切らない．1 200 ms の Stop は B を切る | VERIFIED（§6.2 の例．Astra F2） |
| S5b′ | S5 の後，50 ms で Stop（A の間） | A は 50 ms で切れ（sample 25 000），上限は消える．B の e は 125 ms のまま（床）．origin は RM-25 で計算し直して `lattice(max(125, 50＋L, max(30, 50＋R)＋L))`＝125 ms（15 ms 寄る）．115 ms で Stop なら 130 ms．ideal（L＝R＝0）では前後とも origin＝e．どの場合も origin ≥ e | VERIFIED（v2-2′，`timeline.rs:520-533`） |
| S5c | A の間に cold の値（frequency） | 受けて staged にする．予約のときに装置の呼び出しはない．A の構成は変わらない．後に予約した B がその値を持ち，B の configure（origin の前．`rx.rs:463-495`）で装置に入る | VERIFIED（`staging.rs:2509-2530`，spec 18:331 の Configuring） |
| S5d | T0 の segment（上限なし）の間に `start(samples=n)` | refuse（`…: RM-21: … streaming`）．line は変わらない | VERIFIED（今の refuse） |
| S17b | Stop 10 ms，`start(n=20 001)` 15 ms（O＝25 ms，`instant(n)`＝45.001 ms）．`LateCommand` を now＝26 ms に | T1＝`lattice(now＋L)`＝36 ms．`LATE_COMMAND { requested: O, applied: T1 }` を一つ出し，T1 で restart．restart の後の最初の block は `GAP_BEFORE` で `lost`＝i1＝(T1−O)/200 tick＝11 000．上限は O＋n のまま．境：now＝35.000 ms（T1＝`instant(n−1)`）は restart して 1 sample，now＝35.001 ms（T1＝`instant(n)`）と 35.002 ms は restart しない | VERIFIED（UR-17 の今の missed start．数は rig の terms：`ur_25_a_refused_segment_is_booked_by_uhd_rx` の 25 ms） |
| S17c | 同じで n＝2（T1 ≥ `instant(2)`） | 命令を出さない．`LATE_COMMAND` を一つ（applied＝T1）．block も `RX_OVERFLOW` もない（missed start は loss でない：`loss_causes`）．`rx_stop_late` の行が一つ（cut＝`instant(2)`），`stats.rx_stops_late`＝1．B の clock は登録されない（最初の block で登録：`rx.rs:736-738`）．RM-43 の行の `ended_at` は `instant(2)` | §6.4 は VERIFIED．行の形は INFERRED（今の stop-late と同じ） |
| S17d | 有限の segment に `LateCommand` が来たとき，次のどれかが先にある：(a) `rx_recv` の間に予約された Stop（cut < 上限），(b) e が `(instant(n−1), instant(n))` の Stop（同じ sample に丸まる），(d) `Provider::stop` の End が上限の時刻以後に予約済みで Shutdown はまだ，(e) `Provider::stop` の End が上限の時刻より前 | どれも今どおり stop-late．`LATE_COMMAND` は出さず，restart もない．(a) の `rx_stop_late` の cut は Stop の cut（refresh の後）．(c) Stop がちょうど `instant(n)` なら上限が先なので S17c と同じ | VERIFIED（§6.4「cut（Stop，Run の終わり）が保留なら missed start でない」） |
| M1 | 上限の後に上限なしの start C | 受ける．C の e は `max(at, now, 上限の時刻)`．その後は streaming なので，次の start は Stop まで refuse | — |
| M2 | 上限なしの segment（Stop の後の start）の間に有限の start | refuse（streaming） | VERIFIED |
| M3 | A の間に有限の B と有限の C を続けて予約 | B は A の後，C は B の後に並ぶ（C の e は B の上限の時刻） | — |
| M4 | 有限の start A が構成を refuse される（UR-12．Fake の `WrongRate`） | A は自分の上限まで halt（仮の segment で，plan にも行にもない．A の `rx_start` は出ない：UR-37）．その間の B は受け，e＝A の仮の上限の時刻，origin は RM-25（仮の cut から R＋L）．UHD の rig で Stop 10 ms，A（n＝20 000）15 ms → O_A＝25 ms，仮の上限 45 ms，B（30 ms）の e＝45 ms，origin＝60 ms．`rx_start` は T0 と B だけ．上限なしの refuse は今どおり Stop まで halt | VERIFIED（§6.2，`rx.rs:436-470,540-552`） |
| E1 | 有限の segment の中で Run が終わる（orderly） | cut は End の時刻の最初の sample（< n），上限は消える．tail は今の規則 | VERIFIED（RM-16） |
| E2 | 中で abort | cut は，まだ届けていない最初の sample | VERIFIED |
| E3 | 上限の時刻の後に abort．UHD はまだ上限まで届けていない．(i) loss の報告が保留，(ii) 保留なし | plan の cut は上限のまま（上限が先．End は何も切らない）．uhd-rx の終わり方は今の Stop→abort の道と同じ：(i) 終わりは plan の cut（上限）で tail は上限−届けた数，(ii) 終わりは届けていない最初の sample で tail なし．Mock は上限の時刻の step で settle するので，Mock では起きない | VERIFIED（同じ道：`rx.rs:294-304,366-369,891-899`，test `ur_26_a_reached_stop_cut_survives_…`（6398），`ur_26_a_stop_cut_with_no_loss_report_…`（6460）） |
| E4 | 予約だけの B（origin の前か，UHD が始めていない）のまま abort か Run の終わり | B は sample 0 で切れ，plan にも行にもない（RM-43）．UHD で B の origin を過ぎたが始めていないときは，§2 #9 の直しで cut 0．A の delivered を B に使わない（`cuts` は e で A が上限で切れたと見る） | RM-43 は VERIFIED．UHD の穴は INFERRED |
| G1 | 有限の segment の中の overrun で，gap が上限をまたぐ | 上限で切れ，tail の `overrun` の lost は n−kf（Stop で切れたときと同じ）．Mock は `next > cut` でも上限の時刻に起きる（§2 #13） | VERIFIED（RM-17．Stop の parity test がある） |
| G2 | fault がちょうど上限の時刻 | 上限が先なので，その segment には当たらない．Mock は MR-20 のとおり fault の行を一つ書く（`applied: false, lost: 0`，`RX_OVERFLOW` なし）．別の stream が走っていれば，最も若い番号の走る stream に当たる | VERIFIED（`design/09-mock-radio.md:167`，Mock `lib.rs:916-938`） |
| G3 | 上限の前の最後の block が `Full` link で捨てられる（RM-38） | 捨てた数，`LINK_BACKPRESSURE` は今どおり．上限の後に block は出ない．clock は `instant(n)` で終わる．次の segment の最初の block は前の捨てた分の gap を持たない | INFERRED（Stop と同じ道：Mock `lib.rs:765-788`，UHD `rx.rs:411-425`） |
| R1 | rate | Run の中で rate は変わらない（RM-25．`Staging::set` が受けるのは frequency／gain／antenna だけ：VERIFIED `staging.rs:2510`）．分数の比（3 MS/s）では上限の時刻は MR-7 の切り上げ．境界は sample の index で決まる | VERIFIED |
| C2 | 2 channel の stream に有限の start | 両方の channel が同じ sample n で終わる（cut は segment に一つ） | VERIFIED（構成上） |
| C3 | 2 stream（s0 は有限，s1 は上限なし），device の Stop | line は stream ごと．s0 の上限は s1 に効かない．device の Stop は両方を切る | VERIFIED |
| X1 | Stop の後に `start(samples=i64::MAX)` | RM-25 の refuse（kind `command`，Action の id，理由は両 Provider とも `RM-25: <TimeError>`）．line は変わらず，UHD は `configs` を，Mock は `snapshots` を残さない | VERIFIED（`core.rs:650`，`control.rs:554-556`，Mock `lib.rs:2027-2031`） |
| X2 | 悪い `at` と `samples=0` を一緒に | 両 Provider とも `…: RM-12: start_rx radio.rx.samples must be an Int of at least 1`（parse が先） | — |

## 4. refuse と EA-16，user spec

- 新しい refuse：`RM-12: start_rx radio.rx.samples must be an Int of at least 1`（0，負，Bool，Num，Str）．Mock は `MR-29: ` を，UHD は `UR-26: ` を前に付ける（今の `Staging::start` の refuse と同じ付け方：VERIFIED，Mock `lib.rs:2023`，`control.rs:547`）．kind は `command`，Action の id，line は変わらない．
- 文が変わる refuse：受信 stream の node への param つきの start_rx は `RM-12: start_rx takes no param <key>` になる．今は `MR-29: Action `command` is not supported by MockRadio` と `UR-26: not supported by this Provider`．target が受信 stream でないものは今の文のまま（`ur_26_an_unserved_command_is_refused_under_its_own_action_name`，fake.rs:8505 は target が `usrp` なので通る：VERIFIED）．
- 表せない上限（`i64::MAX` など）：今の RM-25 の「line が表せない予約」の refuse（X1）．
- 緩む所：有限の segment の間の start を受ける（今は refuse）．owner 決定 v2-2．Mock と UHD は同じ branch で緩み，main には一度に着く．
- EA-16（`design/16-easy-api.md:141`：streaming の stream の start は refuse，だから `stop()` が先）：Python は `params: {}` しか送らない（`python/ezsdr/session.py:664`：VERIFIED）ので，Python から見える振る舞いは変わらない．`samples=` と EA-16／17 の文は RX-5．raw の protocol の Session の action は params をそのまま通す（Kernel `session.rs:398-400`：VERIFIED）ので，RX-1 から `radio.rx.samples` が届き，両 Provider が同じに扱う．user spec（EA，KL）に今書かれた振る舞いで変わるものはない．KL は変えない（§14.4 の KL は RX-2 と RX-5）．Manifest の行に上限の field は足さない（`ended_at` が上限の時刻を示す．schema は変えない）．

## 5. 状態機械の規律と禁止

- 規則は `timeline` に一つ（上限，上限が消えること，streaming，bound_end，made の horizon）．parser も `ezsdr_radio` に一つ．Provider に「上限つきか」の flag を足さない．uhd-rx の `Stream`／`RxChain` にも Mock の `rx` にも field を足さず，plan の `Segment` を読む（`mech:stream-lifecycle-scattered`）．
- 合成の状態を作らない．「上限つき」と「上限で終わった」は `Segment.bound` 一つで言う（`State` にも `Segment` にも bool を足さない）．
- 予定を今として読まない（`mech:planned-state-read-as-actual`）．plan の cut は予定，`made(t)` は t までの事実で，この二つを分ける．`made` を読む所に上限の時刻の比較を書かない．
- **UR-17 の除外の述語（1b）**：`LateCommand` を受けたら，chain→streams の順に lock し（`follow` と同じ順：rx.rs:215-224），`refresh_intent` を呼び，plan の segment（`line.segment(origin, config)`）を読む．missed start の道へ進むのは `segment.ends_at_bound() && streams.stop.is_none()` のときだけ．他は stop-late（timing の行の cut は refresh の後の chain の cut）．
  - 「自分の上限か」は `ends_at_bound()` だけで決める．uhd-rx が chain の cut の時刻と上限の時刻を比べてはいけない（`mech:radio-rule-implemented-twice`）．v1 §5 の「同じ sample に丸まる Stop は上限と見なす（害はない）」は誤りで，取り消す（Neon B1：丸まった Stop の後に missed start の `LATE_COMMAND` が出る）．§1 の 3 でその Stop は上限を消す．
  - `streams.stop` は `Provider::stop` が End を予約する前に置く（mod.rs:943-944）．Shutdown（mod.rs:963）は tx の join の後なので，その間は `chain.terminate()` が None のまま．§6.4「Run の終わりが保留なら missed start でない」をこの値で読む．
  - `chain.end_now()` と `chain.terminate()` は述語に入れない．`end_now` を置いた後は必ず `try_end` が stream を終える（rx.rs:309-364 は `finish_locked` まで行く）．`terminate` は `streams.stop` の後にしか来ない．channel が切れた道（rx.rs:206）は `command(Abort)` が `end_now` を置いて `try_end` する（303）．届かない状態の確かめは mutation で殺せない行を作るだけ．
  - 判定は一度で，lock の中で終える．その後に予約された Stop は今の UR-17 の窓（「no `Stop` … is promised read within `w`」）と同じで，restart の後の `follow` が切る．restart の admission（rx.rs:640-647，device の gate と loss の確かめ）は変えない．新しい窓は作らない．
- 前の誤りの型：Astra B3（上限を Stop として予約すると後の segment を切る）．#145（prune の後で `made` を前の時刻に聞かない：`Line::prune` の契約）．#150（sample 0 で切れた segment に行を作らない：E4）．#108（Mock と uhd-rx の cut の食い違いは層 3 の差分で見つける）．
- 共有の generator（`crates/ezsdr-radio/tests/generator/mod.rs`）の `sequence(seed)` の引きを変えない．層 3 の coverage の assert（`rx/differential.rs:163-166`）が今の列に依っている．上限は別の入口と別の salt で引き，列の上限の和を抑える（test plan §2）．

## 6. Mock と UHD

同じになるもの：plan，clock の終わり，行，`rx_stops_applied`，refuse の文（前置きを除く．RM-25 は前置きもない），S5〜S5d，S17，E1，E2，E4，G1〜G3，C2，C3，X1，X2．
違いのまま残るもの（今の Ceiling）：Mock は start を逃さない（MR-29 の never late）ので，S17b〜S17d は UHD（Fake）だけ．Mock は上限の時刻の step で settle し，UHD は上限まで読んだ後に時刻なしの stop をかける（clock の終わりの値は同じ）．E3 は UHD だけ（Mock は上限の時刻に終わっている）．
parity の示し方は test plan §7．

## 7. hardware test と bench

受信と Stop に関わる `#[ignore]` の test（`crates/ezsdr-radio-uhd/tests/hardware.rs`）：`hw_b8_raw_restart_lead`（434），`hw_67_stop_before_origin`（514），`hw_d9_p4_ddc_entry_after_an_early_stop`（1036），`hw_56_stop_between_starts`（2110），`hw_56_stop_lag`（2207），`hw_n47_rx_start_lead_group`（2568），`hw_iii_raw_rx_restart_fill`（3471），`hw_n47_rx_restart_with_new_values`（3497），`hw_s5_rx_start_lead`（4156），`hw_s9_restart_booked_after_an_overflow`（4210）．
どれも `samples` を送らない．上限なしの line は今と同じ plan と streaming になり（T1 が上限なしの列でも model と比べる），UR-17 の述語は上限なしの segment では今と同じ（`ends_at_bound()` が false なので，cut が保留なら stop-late）．よって**そのままで正しい**（INFERRED：道を読んだ．実装者が一つずつ確かめ，表に残す）．再実行は要らない．`hw_c7_late_start`（4280）と `hw_mt3_c5_two_channel_late_start`（1809）は送信の test で関係ない．
新しい hardware test は RX-1 に入れない．host の `samples` の実機の確かめは RX-5 の hardware test と S2 で行う．実機についての仮定（INFERRED）：上限の cut は Stop の保留の cut と同じく，`recv` の長さの切り詰めと時刻なしの stop で実現する．奇数や 1 sample でも同じ．

**bench（RX-0，12-21）への依存：なし**．RX-0 の R1〜R6，R9，R10 は受信 Replay の装置の事実で，host の論理の cut を使わない（`rx0-probe-brief.md` を読んだ）．RX-1 は 12-21 より前に始めてよい．

## 8. 実装者，sub-step，mutation

workflow-ops §1 に照らすと：
- **1a**（timeline，parser，参照 model，generator の `bounded`，層 1 の test，型と consumer の機械的な直し，旧鍵名の comment，既存の anchor）：何を，どこに，どの test で が brief と test plan で決まっている → **DeepSeek**．diff は二つの commit にして review に渡す：機械的な部分（§2 #3〜#7）と規則の部分（#1，#2，model，test）．
- **1b**（UHD：control の parse と予約，core の abort の確かめ，uhd-rx の UR-17 の述語と T1 ≥ 上限）：lock の順と lifecycle の判断が残る → **Sonnet**．
- **1c**（Mock：parse，予約，起きる時刻）：決まっている → **DeepSeek**．
- **1d**（parity の helper と P1〜P5，層 2・uhd-control の層・層 3 の bounded の loop，spec の仕上げ）：rig の時刻の判断（`mech:wall-clock-test-oracle`）が要る → **Sonnet**．

順は 1a → 1b（UHD）→ 1c（Mock）→ 1d．UHD を Mock より先にするのは，branch の途中でも Mock だけが `samples` を受ける状態を作らないため（§14.1 の理由を sub-step にも当てる）．
どの sub-step も green のまま進む．各 sub-step の終わりに：`cargo fmt --all`，`cargo test --workspace --no-run`（provider の中の test と，path で generator を読む三つの crate も compile する），その段の test，`python3 plan/maintenance/tools/rules.py --base <その段の始まり>` が 0 件（Astra M6）．
sub-step review：1a，1b，1c，1d とも **Opus＋Neon**（1c は受理の条件と起きる時刻を変えるので，v1 の Neon だけから上げる：Astra M6）．
各 sub-step は自分の mutation の行（test plan §9.1）と，壊した既存の anchor の直し（§9.2）を持つ．spec の文は §9 の段で入れる．
行の見込み：production 約 330，test 約 1 550（model 220，層 1 400，Mock と UHD の rig 500，層 2・uhd-control・層 3 と generator 230，parity 200），spec 約 50．計 約 1 900 で，§14.1 の約 1 500 を越える（越えた分は review で足した test）．
mutation の行：`RX1-n` を約 21（test plan §9.1）．既存の行の anchor の直しは約 12（§9.2）．

## 9. spec の文（DA-1．規則 ID は変えない）

- 07 RM-12：`start_rx` は params なしか，`radio.rx.samples`（Int，1 以上．segment の上限）だけを持つ．他は refuse（§4.3 の二つの文）．*Test:* に parser と refuse の test を足す．（1b）
- 07 RM-16：上限つきの segment は，それより早い cut がなければ sample n で終わる．上限は自分の segment だけを切り，同じ時刻の item と fault より先に効く．先に切られた segment の上限は消える．（1b）
- 07 RM-21：streaming は「最後が上限のない segment で on」．有限の間も start と cold を受ける．（1b）
- 07 RM-25：「a `start_rx` after a `Stop`」に「または上限の後」を足す．「A `start_rx` takes effect at its `at` or its receipt and never before the stream's start」に「and never before the bound of the segment the line ends on」を足し，その床は予約のときに決まり，origin は式で計算し直すこと（v2-2′）．refuse された有限の start は自分の上限まで halt し，その halt は streaming でない．（1b）
- 09 MR-29：start_rx の params は RM-12 のとおりで，`radio.rx.samples` を受ける．param の refuse は `MR-29: RM-12: …`．効く時刻の文（「takes effect at its `at` or its receipt if that is later, with a receive link never before T0」）に上限の床を足す．Mock は上限の時刻の step で settle する．（1c）
- 18 UR-17：「while a cut is pending」から segment 自身の上限を除く（Run の終わりが保留のときは除かない）．T1 ≥ 上限の時刻なら命令を出さず `LATE_COMMAND` と `rx_stop_late`．（1b）
- 18 UR-25（:482）：「`e` is `at`, or the booking when absent or past, and for a receive command with a receive link (RM-21) never before T0」に上限の床を足す（Astra m1）．（1b）
- 18 UR-26：param の refuse の文（`UR-26: RM-12: …`）．（1b）
- 07 の test 表（:503 附近の generated の行）と 18 の test 表（:994 附近の `rm_26_the_timeline_against_uhd_rx`）に bounded の列を一言足す．parity の P1〜P5 の名．（1d）
- 各 spec の `## Changes` に一行（日付は着地の日．「02-rx-replay.md §6.2，§6.4，v2-2，v2-2′，RX-1」）．（1d）
- 1a では spec を変えない（Provider がまだ上限を予約せず，user に見える振る舞いがない）．各段の *Test:* にはその段にある test だけを載せる（Neon の注意）．`rules.py --base <step start>` で 0 件．`SCHEMA_CHANGELOG.md` と版は触らない．

## 10. owner に聞くこと

なし．v2-2，v2-2′，§4.3 の文，§6.2（上限は segment と一緒に消える），§6.4（S17c の `applied: T1`，Run の終わりが保留なら missed start でない）で決まっている．`rx_stop_late` の行の流用，Mock の settle の時刻，`streams.stop` で Run の終わりを読むこと，行の見込みが §14.1 を越えることは，orchestrator が決めて記録すればよい．

## 再確認（Opus＋Neon，2026-12-18，どちらも PASS with minors）で直したこと（上の本文より優先）

- **§2 #10・§5 の LateCommand の述語（両者 m1）**：`self.stream.as_ref()` があるとき，lock の順 `chain`→`streams` で `refresh_intent` を呼んでから判定する．**`chain.cut().is_some()` かつ `!(segment.is_some_and(Segment::ends_at_bound) && streams.stop.is_none())`** のとき stop-late，それ以外は今の missed start（rx.rs:623）．上限なしで cut のない segment は今どおり missed start．
- **§7 の「上限なしは今と同じ」は不正確（Opus m2）**：LateCommand に `refresh_intent` を足すので，上限なしの segment でも「受信中に予約された，まだ読まれていない Stop」は restart ではなく stop-late になる．UR-17 の今の文に合う直しとして受け入れ，§7 の「変わるもの」に入れる．test は test plan の U4 (a′)．
- **E4 の追加（Opus m3，orchestrator の決定）**：uhd-rx が始めていない有限の segment で，上限の時刻 `instant(n)` を過ぎてから abort が来たときは，**segments の行を残し，clock は登録しない**（S17c と同じ形：頼まれた区間が届かなかったことを消さない）．origin を過ぎて上限の前の abort は今の §2 #9 のとおり sample 0（行なし）．Mock はこの列を作れない（上限の時刻に settle する）ので §6 の「違いのまま残るもの」に入れる．
- **`check()` の `cut <= bound`（Neon m3）**：`State::cut` で `bound` を消す直前に `debug_assert!(segment.bound.is_none_or(|b| cut <= b))` を置く．T1 でも item の `bound` と cut を比べる．
