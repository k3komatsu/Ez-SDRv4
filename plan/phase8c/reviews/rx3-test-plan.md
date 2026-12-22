# RX-3：test plan（v3）

brief：`brief.md`（O1〜O14）．「観測」は assert が何を読むか，「捕まえる誤り」はその assert が落ちる実装．test の名は案．

## 1. 3a 役の表（native は `Recording`，Fake は log）

| test | 列と assert | 観測 | 捕まえる誤り |
|---|---|---|---|
| `rx3_a01_roles_are_checked_once_for_both_devices` | 表で回す：役が多すぎる（文も），無い channel，slot 違い，front end 違い，送信の slot の重なり，受信の (slot, fe) の重なり，**受信 fe 0 と 1 が同じ slot なら通る**．実機の道（selftest handle）と Fake の両方 | 答え，`lost == false`，native の log に `stream`・`connect` がない | 検査が片方だけ，検査の前につなぐ |
| `rx3_a02_build_commits_once_after_every_edge` | 送信 A＋受信 A，送信 B＋受信 A，受信 2，送信 2，`[]` | `Recording` の log の全文：`commit` がちょうど一つで最後の辺の後，streamer は connect の前，`Unused` に何もない | port ごとの commit，使わない port の streamer |
| `rx3_a03_the_edge_that_closes_a_cycle_is_a_back_edge` | 上の五つで → Replay の辺の旗．同じ slot だけ `back=1`．Radio → DDC の辺は常に 0 | log の `connect … back=` | 常に false（実機で open が throw），常に true，旗が違う辺 |
| `rx3_a04_ports_and_radios_are_stopped_before_the_first_edge` | log で全 port の `stop` と全 radio の `rx_stop` が最初の `stream`／`connect` より前，再生の `stop` は `commit` の後にもう一度 | log の順 | 前の process の再生を radio につなぐ |
| `rx3_a05_read_back_refuses_a_bad_spp_or_tick_rate` | `Recording` の spp 0，奇数，tick rate 0，tick rate 違い → loss でない refuse，handle は free 済み．送信だけなら tick rate 0 でも通る | code，`live` の数 | 読み返さない，送信だけの radio を落とす |
| `rx3_a06_every_build_failure_holds_what_it_made` | O4：受信＋送信の build の全呼び出し n を `fail n` で一度ずつ（loss の code と loss でない code）．**build の後の STOP の失敗も**．続けて同じ device を同じ役と別の役で open，`set_subdev_spec` | `selftest_streams`，`frees`，`KEPT`．loss でなければ free 一度で，再 open は half built の refuse（native に届かない），loss なら 0 で slot に残る．build の前の失敗の後の再 open は通る | 途中の streamer の漏れ，二度の free，loss での free |
| `rx3_a07_a_second_open` | 同じ役：radio の stop と全 port の STOP だけで同じ info．違う役：refuse，log に何も足さない．loss の後：loss | log，答え | 生きた graph のつなぎ直し |
| `rx3_a08_both_specs_are_fixed_while_a_role_is_held` | 受信だけの役で `set_subdev_spec(Rx)` と `(Tx)` が refuse，`[]` で開いたら通る．実機の道と Fake | 答え | 今の「送信だけ」のまま |
| `rx3_a09_a_send_needs_the_transmit_role` | 受信 port，`Unused`，疎な役の表 `[Rx, Tx]` で，空と空でない `send`．native と Fake | 43／refuse，log に `send` なし | null の streamer，port 番号だけの検査 |
| `rx3_a10_the_receive_spec_gives_slot_and_front_end` | spec `A:0 A:1`，`B:1` を代役の getter から | `check_roles` の答え | front end を 0 とみなす |
| `rp2_u05`，`rp2_u01`，`rp2_u03`（今ある） | 新しい関数を表に足す | 今のまま | 宣言の食い違い，guard の抜け |

`replay_connect` の今の test（`rp2_11`，`rp2_u22`，`u24`，`s12`，`u16`，`rp2b_a04`）は a01〜a08 と `rp2_u16` の open 版に置き換える．対応の表を実装者が報告に書く．

## 2. 3b native の受信

| test | 列と assert | 観測 | 捕まえる誤り |
|---|---|---|---|
| `rx3_b01_commands_reach_the_ports_own_radio` | 受信 port 1（slot B，fe 1）へ `rx_start(port, n, at)`：block，port，`DONE`，n，full＋frac．n＝0 と 2^48 は 43．`rx_stop(Some)` は一つ，`rx_stop(None)` は全 radio × 全 port | log の全文 | slot と fe の取り違え，時刻なし，`MORE` |
| `rx3_b02_a_port_without_the_receive_role_is_refused` | 送信 port，`Unused`，範囲外へ `rx_start`・`rx_stop(Some)`・`recv` | 43，`lost == false`，log に命令なし | 役を見ない |
| `rx3_b03_recv_translates_each_answer` | 表：packet（時刻あり，なし，EOB），timeout，sequence，overflow で sequence でない，ほかの誤り code，IO の throw（loss） | `ReplayRecv` の値と `lost` | 誤りを空の packet や timeout に潰す（`mech:failure-collapsed-into-value`） |
| `rx3_b04_recv_asks_for_one_packet_and_a_whole_buffer` | log の `one=1`，timeout（0.3 ms → 1 ms），`cap` 不足は 43 で `recv` を呼ばない | log | `one_packet=false`，timeout 0 で空回り |
| `rx3_b05_a_waiting_recv_blocks_no_other_call` | O8：port 0 の `recv` を gate で止め，`stop`・`play`・`fullness`・`rx_stop`・`send`・`poll`・port 1 の `recv` を別 thread から | 全部が gate を開ける前に返る（channel で待ち，上限 10 s の見張りだけ） | `recv` が `control` を取る |
| `rx3_b06_two_recvs_of_one_port_take_turns` | 一つを gate で止め，二つ目が mutex の直前の probe に着いた後も `blocked` は 1 | `selftest_blocked` | port の mutex の抜け |
| `rx3_b07_a_recv_queued_behind_a_recv_sees_the_loss` | b06 の形で，待つ間に loss．二つ目は `reached == false` で native に届かない．**一つ目は自分の答えを返し，その後の呼び出しも届かない（O9）．free は一つ目が返った後** | log の `recv` は一つ，free の順 | mutex の前だけで loss を見る |
| `rx3_b08_the_drain_reads_both_queues_and_waits_for_neither` | 再生 2，record 3 の報告 → `reports` 2，`record` 3．record の queue は再生の `full` を変えない．timeout 0．一つ目と二つ目の間の loss で二つ目は native に届かない | 答え，log | 混ぜる，待つ |
| `rx3_b09_free_order` | 受信＋送信の handle を free．loss の handle は free しない | `Recording` の破棄の log | block の後に streamer |
| `rx3_b10_bundle_routes_and_latches` | 今の `rp2b_md01`・`md02`・`rp2_16_*` の表に四つを足す | 今のまま | 別の leaf に行く，loss を印さない |

## 3. 3c Fake の受信（差分試験が主）

**参照 model**（test の中，約 60 行，`RxLine` の code を使わない）：port 一つの装置を閉じた式で書く．数は出る sample（`rx_start` には ×ratio で渡す）．入力は操作の列 `Record(off, len)`，`Restart`，`Start(at, n)`，`Stop`，`Advance(dt)` と spp，ratio，残りの word．model は「入口に着いた word の列（着いた時刻つき．奇数の端は直前の sample の写しで埋める）」と「**次に書く word の番号**」を別に持つ．word は，着いていて今の範囲に空きがあるときだけ書かれる．restart は書いた数を 0 にするだけで列は捨てない（満杯の間に着いた word は次の restart の後に入る）．fullness ＝ 書いた word × 8．一操作ごとに，**書かれた番地の集合**も比べる．

| test | 列と assert | 捕まえる誤り |
|---|---|---|
| `rx3_c01_record_matches_the_reference_model` | 固定の seed 200 本 × 操作 30．一操作ごとに fullness と書かれた番地，最後に DRAM の中身を比べる．生成は偏らせる：`at` が過去，n＝2，spp の倍数±2，範囲が n より短い，範囲を置かない restart，流れている間の restart，packet の途中の stop，奇数の端 | fullness が連続に増える，満ちた後の packet を捨てる，既定の範囲を置かない |
| `rx3_c02_named_sequences` | 未来の `at` の start → stop → 時刻を過ぎても 0，O11（報告も一つ），満ちて残る packet が restart で次に入る，1 packet の残り，overrun（index m，奇数の m）と報告一つ，port ごとの独立．期待値は手で書く | model と実装が同じ誤りを持つ |
| `rx3_c03_a_readout_is_packets_with_one_time_and_one_eob` | 1 packet，ちょうど 2 packet，端数．数，時刻，EOB，中身は DRAM と同じ | 毎 packet に時刻，EOB の抜け |
| `rx3_c04_after_a_stop_the_old_packets_arrive_and_end` | O12：残りを 3 に置いて STOP → ちょうど 3 packet，中身は DRAM のとおり，EOB は最後だけ → `Timeout` → 次の命令の最初の packet の時刻は新しい | STOP で即座に消える（実機より甘い） |
| `rx3_c05_scripted_read_faults` | sequence，timeout，時刻違い，lost を n 番目で一度ずつ | fault が当たらない，二度当たる |
| `rx3_c06_the_record_queue_drops_its_oldest` | 129 個 → 128 個，最初が消える | 上限なし |
| `rx3_c07_a_recorded_sample_is_the_host_paths_sample` | 同じ tick の `rx_recv` の値と一致（ratio 1 と 4） | 別の信号の式 |
| `rx3_c09_the_readout_takes_the_links_time` | 遅い link（95 MB/s）と 2 port の同時の読み出しで，packet の着く時刻の列 | link を port ごとに持つ（実機より速い） |
| `rx3_c10_roundtrip_rehearsal` | `hw_8c_replay_rx_roundtrip` の body を Fake で（4 packet ＝ `4 × 2 032 × D` radio sample） | body の誤り |
| `rx3_c08_a_waiting_recv_holds_no_state_lock` | manual clock で `recv` を待たせ，別 thread の `replay_stop` が返る | lock を持って待つ |

## 4. 3d arm と reclaim（`arm_tests.rs` の rig．受信の役の描写を足す）

| test | 列と assert | 観測 | 捕まえる誤り |
|---|---|---|---|
| `rx3_d01_old_words_do_not_reach_the_next_record` | O5：`left_input` が 1 packet／`left_recording` が流れたまま，二つを組にして，arm → `samples`＝2 と 3 packet の record．古い word が着くのは掃除の窓の途中と，窓の終わりの直前．前の読み出しの packet と，掃除中の報告と `Sequence` 一つも置き，arm の後の `recv` と `poll` が空 | DRAM の分け前の先頭が新しい sample，`recv` は `Timeout` | 一度だけの restart，窓なし，片側だけの 0，掃除後の drain の抜け |
| `rx3_d02_the_sweep_stays_in_the_used_shares` | 各役の組で，arm の前に DRAM 全体へ印を書く（test の直の道）．arm の後，使う分け前と零の領域の**外**の印が残る | `replay_dram` | 範囲を置かない restart，`Unused` の掃除 |
| `rx3_d03_every_restart_follows_a_record_of_its_port` | 全 arm と rollback の log：port の最初の `Restart` より前に同じ port の `Record` で，その範囲が**その port の分け前とちょうど同じ**（零の領域は，その device の先頭の送信 port だけ） | `replay_log` | 同上（DRAM に跡が残らない場合） |
| `rx3_d04_zeros_follow_the_sweep_and_play_on_transmit_ports_only` | O6：受信だけで arm → `reopened` で送信＋受信．log の順は 全 port の掃除 → 零の `Record` → `send` → `Play`，零の領域が全部 0，`Play` の port は送信だけ．受信だけの arm には `send` も `Play` もない | log，DRAM | 零の後の掃除，受信 port への再生 |
| `rx3_d05_a_port_that_never_quiets_refuses_the_arm` | O7：文の全文，回数はちょうど 8．8 回目で静まれば通る．fullness の呼び出しが遅ければ 1 s で refuse．残りの期限が窓より短い回は fullness 0 でも refuse．**装置の時計が止まった arm** は step 3，零の着地，零の再生，rollback のどこでも帰る．`Timeout` の来ない `recv` は読み出しの文で refuse（どれも manual clock），`rx_stop(None)` を含む rollback，前に arm した device も rollback | 答え，log | 無限の loop，rollback の抜け |
| `rx3_d06_rates_of_each_direction_in_use` | O14 の三つの組と受信だけ．Replay の向きだけ `rates` を arm が読み，普通の向きは今どおり streamer を開く．受信の表が違えば refuse．`rx_replay` の radio の host の `rx_open` は 0 回，host 送信の `tx_open` は 1 回，役と零の再生に host の channel が出ない | spy の log，`rates_checked` | 今の「送信だけ」 |
| `rx3_d07_the_plan_counts_both_directions` | 送信 1＋受信 1 の分け前は半分．device 0 が送信 1，device 1 が受信 2 の radio は通る．受信の宣言より小さい分け前，違う word，spp 2 034 は refuse，spp 1 996 は通る | 答え | 受信 0 のまま，spp を見ない |
| `rx3_d08_a_loss_at_every_call_of_the_arm` | O10：受信＋送信の arm の全呼び出し n で `Lost`．その後の native 呼び出し 0，`DEVICE_LOST` 一つ | spy の log | loss の後の rollback |
| `rx3_d09_a_refusal_at_every_call_of_the_arm` | 同じく loss でない失敗を全 n で．最後の状態：全 radio が止まり，全 port が止まり，送信の零の record は restart 済み | Fake の状態 | rollback の抜け |
| `rx3_d10_transmit_only_behaviour_is_kept` | 3a の後の `rp2b_*` の arm の test が全部通る．変えてよいのは，増えた掃除の行を数える assert だけ（変えた行を報告に列挙） | — | 送信の後退 |
| `rx3_d11_reclaim_stops_the_radios` | O13：`rp2_k01`，`k04` の log に `rx_stop` が STOP と待ちの間．`rx_stop` の失敗は `KEPT` のまま（`k02` の形） | `Recording` の log | 流れたままの free |

## 5. mutation rows

各 test に一行以上．必ず入れるもの：back edge の条件を false／true に固定，`commit` を辺ごとに，つなぐ前の stop の削除，`one_packet` の false，`recv` の lock を `control` に，lock の後の loss の見直しの削除，掃除の `record` の削除，restart の繰り返しを一度に，掃除の port を全 port に，掃除の後の `recv` の drain の削除，half built の旗の削除，`send` の役の検査の削除，host の streamer の条件を入れ替え，零の再生を全 port に，掃除と零の順の入れ替え，`check_rates(Rx)` の削除，spp の比較の向き，rollback の `rx_stop` の削除，reclaim の `rx_stop` の削除，Fake の満杯で packet を捨てる，遅れた命令を流す．
C++ の行は feature `uhd` の `replay_tests` で落ちること．

## 6. 流さないもの

実機は RX-4 の bench（brief §8 の 2 本）．それまで INFERRED のまま残るもの：O2 の配線，D > 1 と slot B の back edge，commit 前の radio の stop，別 thread の `recv` と STOP，process の kill の後の掃除の回数，block へ直に出す読み出しの命令，stop の効かない radio の形．
