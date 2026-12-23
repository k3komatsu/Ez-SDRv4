# RX-4：test plan（v3）

brief：`brief.md`．rig は Fake と manual clock（`clock_guard` を持つ）．端数を見せるため，番号は全部違う値にする（stream，port，slot，front end，layout の channel）．届かない場面は飛ばさず assert で落とす．乱数は固定の seed で，失敗時に印字する．

## 1. 参照 model と乱数の差分（主）

**model**（test の中．`ezsdr_radio::replay` と owner の code を呼ばない）．入力は**時刻つきの操作の列**（予約，Stop，Run の終わり，loss）と device の事実（port ごとの遅れ，overrun の index，chunk の失敗の数，link の `Full`）．1 tick ずつ進む素朴な列の模型（m02 と同じもの）が origin と順を出し，segment ごとに sample の札 `head | delivered | discarded | unread | unrecorded` の配列を作り，そこから block，`GAP_BEFORE` と lost，event（kind，clock の domain〈未登録なら primary root〉，時刻，lost，cause），行，`stats` を数える．

| test | 列と assert | 捕まえる誤り |
|---|---|---|
| `rx4_m01_random_segments_match_the_model` | seed 固定 300 本．1〜2 port，1〜2 stream，各 1〜3 segment，上の fault を混ぜる．block（index，len，flags，lost，中身＝Fake の信号の値），event の列（stream ごと），`segments`，`stats` を全部比べる | 区間の重なり，二重の tail，間違った cause，順の入れ替わり |
| `rx4_m02_ledger_matches_a_simulated_queue` | `ReadoutLedger` と素朴な模型を，予約，静まり（短い実長），終わり，Stop，拒否，prune の前後，空の区間の乱数の列で，ready と順の両方を比べる | 始まった読み出しが動く，過去に始まる，予約の順でない |
| `rx4_m03_mock_unchanged` | 今の Mock の受信 Replay の test が無変更で通る | 移したときの変化 |

## 2. 4a

`rx4_a01`：`publish_views` を通した host の道で今の UR-17〜20，RM-38 の test が無変更で通る．同じ内容の test は足さない．`rx4_a02`：`Sweep` を一歩ずつ回した device の呼び出しの列が，arm の今の列と同じ（`rx3_d01`〜`d05b` は無変更）．`record` の直後の数が 0 でないときだけ restart が窓の前に一つ増え，読み直しが 0 なら窓は一つ，0 でなくても二つ目のすぐの restart はない．`rx4_a03`：送信 stream 0 と受信 stream 0 が同時に unusable になり，片方を戻しても片方は残る（`unusable_port` と `unconfirmed` の両方）．

## 3. 4b（record．owner を直に回す）

| test | 列と assert | 捕まえる誤り |
|---|---|---|
| `rx4_b01_the_start_calls` | 2 port．Fake の log：record（自分の分け前，長さ），fullness，命令（samples·D，時刻 O）の順と値．streamer を開く呼び出しがない | 分け前の越境，時刻なし，D の抜け |
| `rx4_b02_one_late_port` | S9：port 1 だけ遅れる．D＝4 と，`i1` が奇数になる時刻．T1 は align の倍数の index，DRAM の `i1` の word は sample `i1`，`LATE_COMMAND` 一つ | index と時刻のずれ |
| `rx4_b03_fullness_decides` | S9b：報告だけある／報告なしで F＝0 | 報告で決める |
| `rx4_b04_no_common_interval` | S9c の三つ，T1，T8 | overrun と呼ぶ，event の重なり |
| `rx4_b05_stop_words` | S6：D＝1，200，2040．STOP の時刻は word が cut に届いた後か `cut + w_r`．偽の tail なし | cut ですぐ止める，止めない |
| `rx4_b06_begin_edges` | 命令の直前の時刻が O − lead の前・一致・後，O−1，O，O+1，2 port の間で O を越える．命令の数，`START_LEAD_SHORT`，`LATE_COMMAND`，DRAM の中身．O 以上なら STOP も出さない | 過去の命令，二重の event |
| `rx4_b11_short_records` | `samples·D < w_r`：正常，遅れ，再確認の間に遅着（s が残る） | 開始の確認の前に決める |
| `rx4_b12_a_gate_between_every_two_calls` | configure の中，二つの命令の間，最後の命令の直後，再確認の間に，別 thread から Stop／orderly／abort／loss．命令済みの port は必ず STOP，拒否と列の解放は一度，他の stream は進む | 消えた segment の命令，列の詰まり |
| `rx4_b13_configure_refused` | T7：拒否の文と id，RM-25 の halt，次の segment は録れる．clock の宣言の失敗でも命令は 0 | 後まで止まる |
| `rx4_b14_words_after_the_sweep` | record の直後に F≠0：掃除に戻って次に正しく録る．F≠0 が続けば record は二回，拒否一つ，他の stream の列は進む．出し直しでは `Never` | 古い word が先頭に入る |
| `rx4_b15_reissue_range` | 出し直しの範囲と長さ `(samples − i1)·D`．RX だけ，TX 1＋RX 1，装置 2 台で port，offset，番号 | 分け前の越境，port の取り違え |
| `rx4_b07_run_end_while_recording` | S16，S16c：orderly，abort．2 owner，D＝2040，device の時計が止まる場合も．実際の `join_stage` で detach 0，stop の後 `6·w_r` の中．呼び出しに play も掃除もない | 終わりに読む，1 s を超える |
| `rx4_b08_loss_and_failure_at_every_call` | record の道の全呼び出し n を loss と loss でない失敗で一度ずつ．loss の後に呼び出しなし，tail なし．失敗は brief §2.1 の表のとおり | 失敗を成功と読む，loss の後の呼び出し |
| `rx4_b09_a_port_that_never_quiets` | T6：録音の文（読み出しの文は 4c の `c02`），送信の repeat の拒否，送信の原因で受信の拒否，cleanup の `mark_lost`．数が動き続けても期限は延びない | 使い続ける，期限の延長 |
| `rx4_b10_first_clock_and_next_clocks` | 最初の segment は `prepare` の clock，次は新しい clock，何も届かなければ登録しない | 二重の登録 |

| `rx4_b16_overrun_near_the_end` | overrun が `n−1`，`n−2`，`n−3`．s＝0 と s＝i1，1 port と片側だけ．`n−1` は g＝n で tail なし（決めた例外．m01 の model も同じ），ほかは `s + 2·(W−1)` と tail | 例外が広がる |

b の test は届く block を見ない（4c から）．届くことは 4c で同じ列をもう一度見る．

## 4. 4c（読み出し）

| test | 列と assert | 捕まえる誤り |
|---|---|---|
| `rx4_c01_chunks_blocks_and_pacing` | chunk の境をまたぐ `block_len`（1，2 000，chunk＋1），2 port．block の列は Mock の格子，命令の時刻は `chunk_issue_ns` 以上，全 port がそろう前に publish しない | 境での欠けと重複 |
| `rx4_c02_every_read_fault_once` | S10：timeout，sequence，`Other`，`QueueFull`，時刻違い，mark の後の別の時刻，短い，EOB なし，多すぎ．STOP の失敗と吸う期限切れは unusable と tail 一つ．届く sample は全部，`rx_readout_retries` 1，他の port は読み直さない | 壊れた chunk を受ける |
| `rx4_c03_an_old_attempt_is_not_taken` | T2．古い packet が**新しい命令の後に**着いたことを Fake の log で assert し，その中身が届かないことを別に assert する（中身を読み直しの前に書き換える） | mark の使い回し |
| `rx4_c04_retries_run_out` | S11：R＋1 回．tail の first，lost，cause（B＝c は sequence，B < c は overrun）．次の segment は普通に届く | 無限の読み直し |
| `rx4_c05_the_queue_is_in_booking_order` | T3，T4．実際の play の順 | 終わった順 |
| `rx4_c06_run_end_while_reading_and_queued` | S16b，S16d，T9．2 owner，device の時計が止まる，実際の `join_stage`，detach 0．abort でも登録済みの clock は cut で終わる．空の segment は先頭を待つ．packet が遅れて多数着く Fake も．終わりの後の publish 0，`RX_UNREAD` の lost | 終わりの後に publish |
| `rx4_c07_full_block_link` | S19：RM-38 と同じ carry．列は止まらない | 待つ |
| `rx4_c08_loss_at_every_call_of_the_readout` | S13．publish 済みだけ | loss の後の呼び出し |
| `rx4_c09_the_next_record_is_clean` | overrun の後，Stop の後．次の block の中身に前の word がない．T5 で前の分け前に書かれない | 掃除なし，上書き |
| `rx4_c10_transmit_is_not_held` | S14：`recv` を gate で止めている間に送信の lease と STOP が進む | lock の共有 |

## 5. 4d（Module と parity）

- `rx4_d01`：`rx_replay: true` を受け，T0 では何も始まらない．T0 だけの Run の行と event は Mock と同じ．`rx4_d02`：RM-12 の五つの文（Action の id，予約と staging が変わらないことも）が Mock と prefix のほかは同じ．`rx4_d03`：予約の `ready` と origin が Mock と同じ tick（untimed，`at`，前の読み出しの間，Stop の後）．
- `rx4_d04`：record の報告は一度だけ行になる（S23）．`code` は名前で，`async_key` が `other` に落ちない．
- **parity**（`rp_r*`，Mock と `UhdRadio`＋Fake に同じ Action の列）：S1，S1b，S5，S5b，S5c，S6，S7，S8，S16，S16b，S16d，S19，S20，S24．比べるもの：block（index，len，flags，lost，clock），event（stream ごとの順），`segments`，`stats`，envelope．比べないもの：host に届く時刻，`async`．今の `ur_5` の parity test はこれに置き換える．除くもの：overrun が sample 0 と `samples − 1`（前者は始まっていないと読み，後者は満杯と読む），overrun の cut から静まりまでの間の予約．
- hardware（流すのは bench の日）：`hw_8c_rx_replay_module` 受信だけ：D＝1，200，2040 と 2 port で数，clock，`rx_readout_retries` 0，chunk の時刻が Mock の時刻以下．送信つき：marker の onset が host の受信と同じ index．

## 6. mutation

規則の条件，拒否，期限，lock の境に一行ずつ．触る関数の今の行は名指しでなく全部流し直す（RX-3 の `RP2A-S29` の教訓）．
