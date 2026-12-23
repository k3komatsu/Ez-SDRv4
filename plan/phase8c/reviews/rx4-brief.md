# RX-4：UHD Module の受信 Replay の owner — brief（v3：plan review と再確認の処分 `dispositions.md` を入れた）

**危険：あり**．queue（読み出しの列），deadline（開始の確認，静まり，chunk，Run の終わり），lifecycle（segment の一生，掃除，loss），fake と実機の境（Mock との parity）を変える．test plan（`test-plan.md`）と plan review が要る．
設計：`plan/phase8c/02-rx-replay.md`（「設計」）§6〜§8，§9.3，§14.2（S9〜S14，S16〜S16d，S19〜S24）．規則：RM-40，RM-16/17/25/38，MR-46，UR-17/25/28a/29/30/39．bench：`plan/phase8c/reviews/rx0-bench-2026-12-21.md`（「流し直し」が最後の結果）．始まりは `main` `180b37ac`．行番号も同じ．

## 1. 何をするか

UHD Module が `rx_replay: true` を受け，`start_rx`（`radio.rx.samples` つき）ごとに DRAM へ録り，読み出して今の link に流す．UR-5 の拒否（`provider/mod.rs:264`）を外す．届く block，event，行，`stats` は Mock（MR-46）と同じ．Python は RX-5．

使う道具は RX-2，RX-3 で全部ある：`ezsdr_radio::replay` の純関数，`ReplayCall`，`block::drain`，arm の掃除．FFI と C++ は変えない．足りないのは `ReplayCall` の `rx_start_local` と `play_local`，`Core::rx_place(channel) → (device, local port)`，arm が読んだ `rx_recv_max` を `ReplayBlock` に置くこと．

## 2. 作り

### 2.1 新しい file `provider/replay/rx.rs`：`ReplayRx`

stream ごとに thread `uhd-rx-s{k}` が一つ．`RxCmd` を受け，`run` は `pass()` を回し，何もなければ 1 ms 以下で寝る（次の期限が近ければそこまで）．`pass()` は `recv` の待ち（`w_r` 以下）と configure のほかに待たない．`RxChain` は使わない（Off のまま）．

segment の状態は一つの enum（`mech:stream-lifecycle-scattered`）．**どの出口でも自分の order を列から外す**（外し忘れると他の stream が永久に待つ）．「plan から消えた」は「Run の終わり」より先に見る（origin の前に終わった Run：STOP だけで，`rx_stop` の行も tail もない）．

| 状態 | 進む | Stop（Action） | orderly の終わり | abort の終わり | plan から消えた | loss でない失敗 |
|---|---|---|---|---|---|---|
| `Idle`（掃除済み） | 次があれば始め → `Recording` | — | 何もしない | 何もしない | — | configure：拒否，`Idle`．record の後の F≠0：一度目は `Sweeping`，同じ segment の二度目は port を unusable にして拒否 |
| `Recording`（port ごとの `PortRec`） | 全 port が決まれば区間 → `Queued` | §2.4 の Stop | 同じ形で止め，静まりを見て tail | すぐ STOP して終わり．tail なし | STOP → `Sweeping`（Run の終わりなら掃除しない） | 命令の前：命令済みの port を STOP，segment を拒否，掃除．後：その port は unusable，`g = s`，ほかの port も STOP |
| `Queued`（A，B，c） | 列の先頭 → `Reading`．空でも列の先頭を待ち，読まずに `finish`（先に終えると前の order の宣言が壊れる） | 変わらない | tail | 何もしない | 起きない（cut 済み） | — |
| `Reading`（chunk，試行，port） | 全 chunk → tail，`Sweeping` | 変わらない | STOP，吸う，tail | STOP，吸う | 起きない | 命令，`recv`，`QueueFull`：試行の失敗．STOP の失敗と吸う期限切れ：読み直さず unusable，tail（retries_exhausted），clock，`finish`，`Idle` |
| `Sweeping` | `Idle`．上限を超えたら port が unusable | 変わらない | やめる | やめる | — | unusable，`Idle` |

loss はどの状態からも `Lost`（以後の device 呼び出しなし，tail なし）．終わりの後は `Ended` で Shutdown を待つ．unusable かどうかは `ReplayBlock` の記録だけに置き，`Idle` が次の start を拒否する．

`PortRec`（一 port の一 segment）も enum：`Armed { s, check_at }`，`Rechecking { s, until }`（F＝0 で radio を止めた），`Recording { s }`，`Stopped { s, words, window_from, deadline }`，`Settled { s, g }`，`Never`（s＝c）．期限は host clock で固定し，数が動いても延ばさない．

### 2.2 segment の始め

1. 次の segment は plan から選ぶ．host の `Rx::begin` の「選ぶ＋prune」を `Streams::next_segment` に出し，両方が呼ぶ（`mech:radio-rule-implemented-twice`）．`ended` なら始めない．
2. `core.unusable_port()` があれば拒否（§4）．
3. 設定：`Core::owner_configure` は streamer を開く道を持つので使えない．`Streams` の claim と「configure だけ」の道を共有の形で分け，Replay は開かない．設定の失敗は host の `refuse_segment` と同じ拒否．
4. port ごとに `record(record_span(share, 0, samples))` → fullness が 0 → `replay_rx_start(port, samples·D, O)`．順は「全 port の record と fullness」→「全 port の命令」．fullness が 0 でなければ命令を出さず `Sweeping` へ戻り，`Idle` からもう一度始める．戻るのは一 segment に一度だけで，二度目は表のとおり拒否する（Stop や時刻の判定は F＝0 の後にしか来ないので，回数で切らないと終わらない）．出し直しで 0 でなければその port は `Never`（他の port は録っているので掃除に戻れない）．
5. 最初の命令の前に，streams の lock の中で segment（`by`，origin，cut），`ended`，loss をもう一度照合する（configure の間に変わりうる）．最後の命令の後にも照合して `started` を書く．間に来た Stop や End は次の `pass` が plan を読んで止める．一つの port の命令が失敗したら，出した port を STOP して segment を拒否する．
   命令の前に読んだ時刻が O 以上なら命令も STOP も出さず，§2.3 の「cut の確認 → T1」へ直に進む．O より前で lead が足りなければ host と同じ `START_LEAD_SHORT` を出して命令する（設計 §6.6 の「origin − 命令の lead を越えたら命令を出さない」から変える：host の規則 UR-17 と同じにし，遅れなら装置が流さず §2.3 が拾う）．
6. `declare_sample_clock` は最初の命令の**前**（失敗すれば何も出さずに拒否できる）．最初に始まる segment は `prepare` の handle を使う（RM-3，Mock の `begun` と同じ）．`streams.started`．

### 2.3 開始の確認と出し直し（設計 §6.4）

- `T + 2·w_r` に fullness を読む（`w_r` は `rx_window_ticks`，spp は arm が読んだ値でなく profile の 2 032：Mock と同じ値．arm は長い packet を拒否済み）．F > 0 → `Recording`．
- F＝0 → その port の radio を STOP，`w_r` 後にもう一度．F > 0 なら短い record として `Stopped`．F＝0 なら：
  - cut が自分の上限でない（Stop か End）→ `Never`．event なし．
  - でなければ `i1 = ceil((now + rx_start_lead − O)/D)` を align に上げ，`T1 = O + i1·D`．同じ `pass` で遅れた port は同じ `T1`．`i1 ≥ samples` なら `Never`，未満なら `s_p = i1` で `record(record_span(share, i1, samples))` → fullness → `replay_rx_start(port, (samples − i1)·D, T1)`，`check_at = T1 + 2·w_r`．どちらも `LATE_COMMAND { requested: O, applied: T1 }` を一つ．
- どれかの port が `Never` → 残りの port も STOP．
- 順：満杯の確認が先（短い record はそれで終わる），次に外からの cut（Stop，End），次に開始の確認．`Armed`・`Rechecking` の port を「上限に届かなかった」と決めるのは開始の確認の後だけ（`samples·D < w_r` では上限の期限が開始の確認より先に来る）．

### 2.4 終わり，区間，列

- 毎 turn，streams の lock の中で plan の segment を読む．消えていれば（abort，refuse）radio を STOP して掃除へ．何も出さない．
- 上限のとき：cut の時刻まで寝て，fullness が満杯になれば `Settled`．`cut + w_r` で満杯でなければ STOP して静まりを待つ．
- Stop のとき：cut の後，port ごとに fullness ≥ `stop_words(s, c, …)` か `cut + w_r` で STOP．`c ≤ s` ならすぐ．
- 静まり：`w_r` の両端で同じ．`4·w_r` で静まらなければその port は unusable で，保証は `g = s`．全 port を並べて待つ．
- `s := min(s, c)`．word 0 の port は `s = c`（始まっていない）．`g = guaranteed_end(s, W, samples, false, align)`．overrun が `samples − 1` で起きると満杯と同じ数になり，最後の一 sample が直前の写しになる（Mock は落とす．owner 決定 2026-12-22：そのままにし，spec 18 と KL-64 に書く）．`intervals(…)`．
- この時に一度：`rx_stop` の行，`rx_stops_applied`，`rx_record_samples`，`streams.finished`，`block::drain`（record の報告を行に書く．判定には使わない）．
- **列**：RM-40 の列は**宣言の予定**．Mock の `rx_readout_queue`・`rx_replay_ready`・`rx_replay_release` の規則を `ezsdr_radio::replay::ReadoutLedger` に移し，両 Provider が呼ぶ．持つものは free_at，floor，始まった読み出しの始まり，静まった segment の本当の長さ，読み終えた order，stream ごとの最後の終わり．**実測の時刻は入れない**：`finish(order)` は宣言の終わりを書く（早く終わっても，遅れても）．
  - 入力は plan の全 stream の segment（cut > 0）．plan は読み終えた segment も prune まで持つので，ledger が読み終えた order を除き，静まったものは本当の長さで置き換える．一つの order は一度だけ数える．`last_end` は prune の後も残る．
  - Control は `start_rx` で同じ streams の lock の中で `ready` を引いて `Item.ready` に入れる．receive の Stop の `book` と `refuse` の**直前**に `release(now)`（Mock と同じ順）．後では消えた予約の影響が分からない．
  - overrun で短くなったことは UHD では静まるまで分からない．その窓（約 `2·w_r`）の予約は長い方で引く＝Mock より遅い側．
- 読み始めてよいのは，自分の order が読み終えていない最小で，静まっているとき（物理の占有）．宣言の始まりは待たない．
- 実際が宣言より遅れたら（読み直し）owner が引き受ける：次の segment は遅れて始まり `LATE_COMMAND` と先頭の欠けになる．上書きしない．

### 2.5 読み出しと掃除

- `[A, B)` を word の境へ広げ，`rx_readout_chunk_samples(link)` ごとに分ける．chunk k は「読み始め＋`chunk_issue_ns(前の全 port の byte)`」より前に出さない．
- port ごとに `play_local { offset, len, num, at: Some(mark), eob: true }`．**mark は port ごとの counter（1，2，3，…）**で，試行ごとに違う．設計の「chunk の最初の sample の時刻」では，同じ chunk の読み直しで古い packet を見分けられない．Replay は時刻を最初の packet の header に写すだけで，待たず，拒否もしない（VERIFIED：UHD 4.10 `axis_replay.v:48-50,1067-1068,1144-1145`，`replay_block_control.cpp:488-506`）．
- 受けるのは，mark の時刻の packet から始まり，数が len，最後だけ EOB，誤りなしの chunk だけ．mark の前の packet は捨てる（EOB も）．mark の後に別の時刻の packet が来たら失敗．`Sequence`，`Other`，多すぎ，早い EOB，期限切れ（命令＋`readout_ns(len)`＋`w_r`）は失敗．
- 失敗：その port を STOP，EOB か packet のない `w_r` まで吸う（上限 `4·w_r`．超えたら unusable），`rx_readout_retries` を一つ足して chunk k のその port だけ読み直す．一 chunk で R 回まで（**R＝3**，owner の値．probe と同じ．仮）．尽きたら `rx_tails(…, Delivered, true)`．
- 全 port の chunk k がそろってから publish．block は Mock と同じ `block_len` の格子（sample 0 から）を `[A, B)` で切ったもの．chunk をまたぐ block は次の chunk まで持つ．
- host の `Rx::samples` から，二つの view の block を作って publish する状態のない部分を `publish_views` に出して共有する．P，次の block の gap，`rx_link::Discards` は owner が持つ．先頭の欠け A は host の missed start と同じ `GAP_BEFORE` だけ（`SEQ_DISCONTINUITY` なし）．host の delivery floor（`streams.delivered`，`undeliver`）は使わない．
- 終わり：tail，clock を cut で終える（登録済みのとき），`finish`，掃除．
- **掃除**は arm の `sweep` を `Sweep` という一歩ずつの形にし，arm は寝ながら回し，owner は `pass` ごとに一歩進める．窓は owner では stream の `w_r`，上限（8 回，1 s）は同じ．`Sweep` は，`record` の直後の数が 0 でなければ一度だけすぐ restart して数を**読み直し**，それを窓の始めの値にする（掃除一つに一度．読み直しも 0 でなければそのまま窓を待つ．回数に数える）：overrun の残り（bench R9 で二度要った）は µs で書かれるので，窓は一つで済み，宣言の `w_r` に収まる（INFERRED．bench で record の直後の数，窓の後の数，窓の数を測る．窓が二つ要るなら Mock と `rx_ready` を `2·w_r` にする）．Mock は変えない．

### 2.6 Run の終わり，abort，loss

- owner は Shutdown を待たず，`streams.stop` を見たら読み出しをやめる（packet の間と，chunk を publish する直前に streams の lock の中で見る．その時に終わっていなければその chunk は届いたもの．publish は lock の外）．読んでいた port は STOP して §2.5 の形で吸う．録り中なら §2.4 の Stop の形．列で待つものはそのまま．掃除はしない（次の arm がする）．
- orderly：`rx_tails(…, RunEnd, false)` の `RX_UNREAD`（`rx_unread_samples`）と `RX_OVERFLOW`．abort：何も出さない．どちらも登録済みの clock は cut で終える．
- 時間：abort は `cut + w_r` を待たずに STOP．どの待ちも寝ずに `pass` で見る絶対の期限．`recv` の timeout は `min(w_r, 期限 − now)`（下限 1 ms）．D＝2040 で約 `5·w_r`＝119 ms，二つの owner は並んで動く．
- lock：streams を持って device の呼び出し，drain，publish，join をしない．drain の gate → block → rec の順で，block の lock の中で streams を取らない．
- loss：どの呼び出しも `ReplayCall`．失った答えは `publish_loss`，状態は `Lost`．tail なし．loss でない失敗は §2.1 の表．
- 止まったと確かめられない port は `set_unusable`．鍵は stream の番号だけなので送信と受信がぶつかる → `unusable` と `unconfirmed` の両方の鍵を `(Dir, k)` にし，`Why` に受信の二つ（録音，読み出し）を足す．文は原因の側のもので，送信の原因で受信を拒否するときも送信の文．

## 3. ほかに変わる所

- `provider/mod.rs`：UR-5 の拒否を消す．`start` は受信 Replay なら T0 の segment も `rx_start` もなしで `ReplayRx` を spawn．`stats` の三つを受信 Replay の radio だけ 0 から置く．`prepare` の clock の handle を渡す．
- `control.rs`：`Line::off`（call 0，allowance 0），`RecordLimits`，`ready`，Stop の `release`．
- `block.rs`：drain が `poll.record` を `async` 行に書く（`code` は名前の文字列：`async_key` が文字列を読む．`tick: null`，`channel: null`，`device`，`replay: true`，`record: true`，`drain`）．
- `no_replay()` の文に `rx_replay` を足す（設計 §4.3．`rp2b_e11`，`rp2_u11`，`tests/fake.rs` の写しも）．RX-3 が送った残件「全 radio の STOP と host の overrun の再開」は到達しない（STOP は host の streamer を開く前だけ）．
- spec 18（UR-5，17，25，28a，30，39，33 の表），spec 07 RM-40 の「(RX-4)」，KL-64，`02-rx-replay.md` の着地，parity の `ur_5` の test，`provider/mod.rs:1190` の `ur_5_the_uhd_module_refuses_rx_replay`，`arm_tests.rs:250`．
- 影響する hardware test：`hw_8c_replay_roles`，`hw_8c_replay_rx_roundtrip`（まだ流していない），新しい `hw_8c_rx_replay_module`（Module を通す．受信だけの部分は送信なし）．

## 4. 拒否の文

`UR-17: Replay port <p> did not stop recording; the radio is not usable until the device is opened again`（設計 §4.3 の形）．`COMMAND_REJECTED`，Action の id つき，始める時に判定．読み出しが止まらない port も同じ形で `did not stop reading out`（arm と同じ語）．`RM-12` の文は Mock と同じ parser（五種類）．

## 5. 操作の列

設計 §14.2 の S9，S9b，S9c，S10，S11，S12，S13，S14，S16，S16b，S16c，S16d，S19，S20，S23，S24 と，S1，S5，S5b，S5c，S6，S7，S8（Mock と同じ期待）．足すもの：

| # | 列 | 期待 |
|---|---|---|
| T1 | 出し直しの待ちの間に Stop | `Never`．`LATE_COMMAND` は出し直した分だけ |
| T2 | 同じ chunk の一度目の packet が，二度目の命令の後に着く | mark が違うので捨てる．重複なし |
| T3 | s0 の読み直しが続く間に，s1 の segment が静まる | s1 は待つ．順は予約の順 |
| T4 | 先に予約した s0 の segment がまだ始まっていない．後の s1 が静まった | s1 は待つ（Q-A）．s0 が Stop で消えたら s1 が読む |
| T5 | 読み直しで掃除の終わりが次の origin を越えた | 次の segment は `LATE_COMMAND` と先頭の欠け．前の DRAM は上書きされない |
| T6 | 静まらない port，止まらない読み出し | unusable，次の start と送信の repeat を拒否，cleanup で device を残す |
| T7 | configure の失敗 | 拒否，RM-25 の halt，次の segment は動く |
| T8 | 出し直しの `check_at` の前に Run が終わる | event なし，行だけ，1 s の中 |
| T9 | orderly の終わりの後に，まだ publish していない chunk がそろう | publish しない．`RX_UNREAD` に入る |

## 6. VERIFIED と INFERRED

VERIFIED（bench 2026-12-21）：F > 0 は `2·w_r` の中，遅れた命令は走らない，T1 をそろえた出し直しの onset，読み出しの先頭の時刻＝命令の時刻，STOP の後に残りが着いて EOB，chunk 読みは record と同時で失敗 0，掃除は 1 回（Stop）と 2 回（overrun）．
INFERRED（RX-4 の bench で見る）：Module の道での rate の変更，別 thread の `recv` と STOP の同時，kill の後の掃除の回数，overrun の後の掃除の窓の数，入口の深さ，1 GbE の値，2 port の交互の読み，実機の chunk が Mock の時刻より遅くないこと．

## 7. sub-step（どれも単独で緑）

| | 中身 | review |
|---|---|---|
| 4a | 今の呼び手がある整理だけ：`ReadoutLedger`（Mock が使う），`publish_views`，`Streams::next_segment`，`Sweep`（すぐの restart だけ振る舞いが変わる），`(Dir, k)` の鍵 | Neon |
| 4b | `ReplayRx` の record（始め，確認，出し直し，Stop，静まり，区間，Run の終わり，loss）と owner の掃除，configure の分け，`rx_start_local`，`rx_place`，`Why` の録音，`start` の spawn，Control の `Line::off`・`ready`・`release`，`stats`．selector の拒否は残るので利用者には届かない．`Queued` は先頭を待って読まずに `finish` | Opus＋Neon |
| 4c | 読み出し，読み直し，publish，tail，2 stream，`play_local`，`rx_recv_max`，`Why` の読み出し | Opus＋Neon |
| 4d | 拒否を外す，record の報告の行，parity，乱数の差分，spec，KL，hardware test | Opus＋Neon |

4d の後に全 mutation，Astra の code review，bench（受信だけを先に．送信は owner が減衰器を確かめてから），gate，着地．

## 8. しないこと

Python の `samples` と `connected`（RX-5），読み出しの速さの採り直し（R3b の後），link ごとの列，record の報告を判定に使うこと，Run の終わりの読み出し，owner が panic したときの tail の代筆（送信の `closing` の受信版）．
