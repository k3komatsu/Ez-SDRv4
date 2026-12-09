# Phase 10 段 F — 試験計画 rev 3（implementer, 2026-12-09）

rev 2 は `test-plan-rev2.md`．rev 3 は rev 2 に「Re-check of rev 2」（`plan-open-dispositions.md` 最終節，`opus-plan-recheck.md` NOT READY：major 3，minor 12）を反映した．**rev 3 の本節が rev 2 の本文と食い違うときは本節が優先する**．以降の plan review はしない（AGENTS §9 step 3）．残りは failing-first の試験と F1 の sub-step review で扱う．

## R3. rev 3 の修正と対応表（re-check finding → rev 3 の答え）

| finding | rev 3 の答え（rev 2 の該当行を置き換える） |
|---|---|
| M1 D-A | **再決定**：`untimed`（`Dispatched.untimed`，または `at` なし）の要求は，**継ぎ目があれば継ぎ目だけを下限**にし（`at = now` を使わない），継ぎ目がなければ今のまま（`at = now`）．時刻付きの要求は `max(at, seam)`．列が空のときの単独の `capture()` は今のまま（F1-0 の golden）．F1-1b に「後続を前の capture の終わりより後の Run 時刻で投げ，前の capture が閉じる前に並べる」列を足す：後続は `[seam, …)` から取る．row ⑪ は「untimed で継ぎ目があっても `at` を下限に加える」 |
| M2 | 既知の開始 = その要求自身の開始の下限（時刻付き：`max(at の切り上げ tick, seam)`，untimed：seam）．F1-12 は gap の `start`，`len`，`lost`，cause を厳密に assert（R1 end 10，R2 `at=20`，first 30，`GAP_BEFORE｜OMITTED`，lost 20 → `start=20, len=10, lost=10, Omitted`）．row：既知の開始に seam を使う |
| M3 | S1 は Spec Run の列に並んだ要求にも効く（Sink は区別できない）．F1-10b は**その正の試験**：Spec Run 相当（`at` なし，own capture の後に schedule の要求が並ぶ）で全区間の gap が付く．§C に，要求を並べる Spec Run の既存試験（`stream_clock.rs`，`v58.rs`，`v61.rs`，`rs6_drain.rs`，`spec_run.rs`，`read_stream.rs` ほか，grep）と，gap の map から期待を計算する `#[ignore]` の実機試験（`sc16.rs:98-123`，`uhd_d2.rs:89-93`，`common/mod.rs:1039,1078`，`measurement.rs:2748`，`c7_storm.rs:411`，`c7_verdict.rs:1026`）とその FakeDevice の rehearsal を足す（F1 report の監査表） |
| m1 | F1-12b の oracle：`max(at, seam) = 100 = first` のとき carry は**付かない**（`max < first` のときだけ受ける）．OR の mutant が生き残らないよう，付かないことを assert |
| m2 | F1-10 の cause を計画で決める：① `Omitted`，② `LinkDrop`（`link_dropped = d` は数），③ `Stream`（carry があるので `Omitted` にも `Mixed` にもならない），④ `OverflowRestart` |
| m3 | SC-30，SC-30b，SC-13 の文を書き足す（既知の開始の場合）．`ContinuityBuilder` に既知の開始を渡す API は Kernel の公開面：`kernel_surface_allow.txt` の差分を F1 の確かめに入れる |
| m4 | Python：取り消し自身の id に「列にない」が付いたら，R はその前に列を出ており，R の先の答えが本当の結果．付かないなら R の `REQUEST_REJECTED` は取り消しの結果（`CaptureTimeout(None)`）．台本の試験 P-3d を足す（F4） |
| m5 | P-4：完了した handle は今のまま（`keep=True` の file は再読できる）．dead にするのは**時間切れ**の handle だけ．完了後の再読の挙動を試験で固定 |
| m6 | P-2 の oracle：次の `capture(100)` は `max(partial の終わり, now を切り上げた tick)` から |
| m7 | D-C，D-D は landing の報告に一行ずつ．P-8d に「切れたことを知る方法（samples の和が `n` 未満）」を doc に書き assert する |
| m8 | F1-17b：host の停止は timeout 以上．比べ方は Python から Rust の projection を呼べないので，Rust の harness が Python を回すか，Python で同じ projection を書く（F4 で決める）．cancel の tick を絶対値（要求の instant + timeout）でも assert |
| m9 | 「FakeDevice」は誤称：`executor_data_thread.rs` の fixture は `ThreadedProvider` と `FakeHostClock`．F1-19，F1-21，§7 の呼び名を直し，「AGENTS §9 の rehearsal を兼ねる」を削る（新しい `#[ignore]` の実機試験はない） |
| m10 | row ⑮：「同じ root の継ぎ目を変換して使う」（F1-15a が殺す） |
| m11 | F1-8c の Stop の規則を文にする：**Stop は先頭の状態によらず link の carry を取り，queued block を `capacity` 個まで捨てる**（先頭が開始済みなら先に partial で閉じる）．既存の Stop の試験（`hd_11_a_stop_then_a_request_with_a_backlog_starts_after_the_queued_blocks`，`hd_11_a_targeted_stop_leaves_no_queued_block_without_its_carry`，`hd_11_a_stop_discards_unstarted_requests_and_later_ones_are_served` ほか）を §C に入れる |
| m12 | F1-17 の script に継ぎ目を通る並べ方（R1 満ちる，R2 を cancel，R3 が継ぎ目を受け継ぐ）を一つ |

実装上の規則（F1 の実装が従う）：
- 継ぎ目 = 前の capture の終わりの `TimePoint`（SampleClock 付き）．**閉じたときに列に後続があるときだけ**持つ．完了，cancel，Stop，HD-14 の `pop` で列が空になったら捨てる．**contract の変更で閉じた場合は継ぎ目を持たない**（outgoing の capture が carry を持つ．二重に数えない）．
- 継ぎ目は次の block が**同じ SampleClock id**のときだけ使う（D-B）．
- verb `sink.cancel`（`Command`，param `sink.request` = Int ≥ 0）．`untimed` でないもの（`at` 付き）は HD-14 で断る．

---

# Phase 10 段 F — 試験計画 rev 2（implementer, 2026-12-09）

rev 1 は `test-plan-rev1.md`．rev 2 は `plan-open-dispositions.md`（両節），`sol-plan-review.md`（FAIL，major 7，minor 3 束），`neon-plan-review.md`（FAIL，major 7，minor 7）を反映した．
木は変えていない（plan only）．[V] は行を読んだか走らせて確かめた，[I] は推測．mutation row は案だけ（Rust は token anchor，他は exact substring）．走らせるのは `remote_mutate.py` のみ．
設計は brief どおり（`opus-draft.md` 基本，`fable-compare.md` の勧めと §3，`owner-decisions.md` Q1〜Q9）．ただし orchestrator の本節の決定（下記 §A，§B）が優先．

---

## A. rev 1 の §8 の開いた点の決定の反映（plan-open-dispositions.md 第 1 節）

| # | 決定 | rev 2 の答え |
|---|---|---|
| 1 | 取り消しの答えが遅れたら：Python は取り消しの submit の返事までの event を読み，満ちた印があればその capture を返す．待ち足しなし | P-3，P-6，P-6b，F1-21．**`wait_finished_for` の確認は済んだ [V]**：Sol（`sol-plan-review.md` 冒頭）と Neon（§2A）が独立に，device-paced では Sink の `step` が答えを積んでから次の `recv()` で `finished` が進み，`submit` はその後に `round`（drain）を回してから返る，Simulation では `submit` の中で quiescence まで step して drain する，と読んだ（`sink-capture/src/lib.rs:542-558`，`state.rs:76-98`，`paced.rs:225-254`，`pipeline.rs:1130-1141`，`stepping.rs:142-152,222-242`，`server/src/lib.rs:652-679`）．`Submitted` が返ったときは答えが `delivered` に入っている．KC-21a の期限切れや Run の終わりは `ended`．rev 1 の「答えが `submit` の後に遅れる」台本は到達不能なので**削除**（Neon M3）．残る競争は「待ち（`wait_for`）が空で返った後，cancel の RPC を server が受ける前」に満ちる場合で，P-3 が扱う |
| 2 | S1 が HD-10 を改める | HD-10 の書き直しを F1 の `design/` の文に入れる（§F1 末）．KL-21/22 に一行（実機では後ろの要求が届いていたかで継ぎ目の記録が変わりうる，Simulation は決定的）— F5-2 |
| 3 | `pieces` の空：時間切れで何も取れなければ空の列（例外にしない），`result` は `CaptureTimeout` | P-8 を直した（rev 1 の「空でなく例外」の提案を**捨てた**） |
| 4 | Warning `REQUEST_REJECTED` が例と gate を失敗にしない | F5-5 を足した |
| 5 | F1-15 のとおり | F1-15a/15b/15c に直した（§B-3） |

## B. 二つのレビューの対応表（finding → rev 2 の答え，または rejected + 理由）

「全 Sol major/minor を採る．Neon は owner-decisions に反しないものを採る」に従う．rejected は 0 件，**修正して採る**ものに注記．

| finding | 内容（一行） | rev 2 の答え |
|---|---|---|
| Sol M1 | 満ちた capture が wait と cancel RPC の間に消える | P-3（完了を server の submit snapshot の**前**に置く），P-6b（走査の始点は未解決の要求の走査 cursor `start`，submit の watermark まで，原本の ActionId で照合），F1-21（device-paced で fill / partial / unstarted を同期して作る．blocked は `ended`），F1-19 を capture Sink で作り直す |
| Sol M2 | 先頭 header の clip では区間 [10,30) が残らない | F1-10 を全区間（start，len，lost，link_dropped，cause の厳密値）で書き直し．**continuity builder に既知の start を渡す規則**を F1-10b に．F1-10 ④の刺激（`OMITTED + lost>0`）を実際の carry/loss の qualifier に替えた |
| Sol M3 | F1-15 が「SampleClock が替わる」と「変換失敗」を混ぜる | F1-15a（同じ root の別 clock），F1-15b（無関係な root＋有効な `at`），F1-15c（呼び手の `at` の変換失敗は HD-14 の断りのまま）．規則は §B-3 |
| Sol M4 | cancel → Stop → request で Stop 前のサンプルが見える | F1-8c（開始済み先頭＋cancel＋Stop＋R3），F1-11b（最後の後続を cancel して継ぎ目を捨てる） |
| Sol M5 | P-8 が古い／handle に Session 同一性がない | P-8a〜e，P-4b（二つの Session で A の handle を B に渡す） |
| Sol M6 | F2-9 が top-level `run()` の後退を通す | F2-9 を書き直し．`for_child_run` は `run_child` だけ．top-level `run()` は graph の placement を残す（Island 付きの既定 profile，`run(spec_with_c)`） |
| Sol M7 | RS-42 の試験が cancel の instant を自分で与えている | F1-17b（本物の Python の timeout の script を host の停止を変えて二回，無関係な答えを期限前に挟む．`rig::determinism_projection`），対照は取り込みの先頭／後続の開始が変わること |
| Sol minor 1 | connect の oracle | F2-6/F2-6b（長さ違いの二つの payload，各 ref，正しい長さで違う中身は KC-9，0 長は許す），P-12（連結した body を厳密に，spawn 前の符号化の失敗），F2-10（空でない graph） |
| Sol minor 2 | 出力と例の網羅 | P-9（既知の符号付き I/Q，`_sc16` を名前に持たない component port），P-10b（不明な出力名，timeout なしを I/O の前に），F3-3b（`sdr.set(Target.component)` を例の binary 経由で），F5-6（二つの Python 3.9 の gate 経路で例の試験が実行されること） |
| Sol minor 3 | 書き直しと mutation row | P-13（四つに加え，first-deadline で他人の答えの刺激を保つ），§mutation の追加行（RPC 始点の走査，clock をまたぐ継ぎ目を全部捨てる），T24 / N122-11 の再 anchor，Python の row は scripted connection か配布の server |
| Neon M1 | Session の untimed capture は `at: Some(now)` で届く | **F1-0**（特性試験を最初に），F1-1b．規則の決定は §B-1（orchestrator に聞く） |
| Neon M2 | 同じ root の SampleClock の変換は成功して負の tick を返し，既存の `hd_10_contract_changes…` を壊す | §B-3．継ぎ目は**同じ SampleClock の id でだけ**使い，別 clock は（同じ root でも）捨てる．F1-15a/b，F1-16 は変更なしで通る |
| Neon M3 | FakeDevice の三つの結果の試験がない | F1-21 |
| Neon M4 | `out.pieces`，走査 cursor，gap 付きの競争で満ちた capture，`RunEnded` | P-8a〜e，P-6b，P-3b（gap 付きで満ちた→`CaptureGap`，`read` の前），P-3c（cancel の途中の `RunEnded`） |
| Neon M5 | 継ぎ目の掃除と境界 | F1-11b/c（cancel，Stop，HD-14 の `pop` で列が空），F1-12b（`at < seam == block.first` で carry，端数の `at`），F1-5b（`sink.request` の不正，own capture） |
| Neon M6 | F1-20 と F3-2 が事実と逆 | F1-20 を直した（Kernel は resource 宛ての `Command` を受け，Provider が非同期に断る）．F3-2 を直した（`OMITTED` を付けるのは squelch component） |
| Neon M7 | 壊れる既存試験が一覧にない | §C の一覧（Python 3 本＋`test_ea_17_each_capture_gets_its_own_samples`，Rust 7 箇所，`hd_06_vocabulary`） |
| Neon minor 1 | `sdr.output` の検証，`aligned`，`timeout=None` の三方法 | P-10b |
| Neon minor 2 | dead handle の組み合わせ，例外の型 | P-4（四通り＋正常完了の後）．例外は `CaptureTimeout` でなく**普通の `Error`**（採る：`CaptureTimeout` を捕まえて回す利用者を欺かないため）|
| Neon minor 3 | `connect` の spawn 前の検証 | P-12 |
| Neon minor 4 | `split_inputs` が `session_dir()` の前 | F2-3/F2-6（`runs_dir` が空のまま） |
| Neon minor 5 | F2-12 は F3 の話 | F3-1b に移した |
| Neon minor 6 | Python 経由の RS-42 | F1-17b（Sol M7 と同じ） |
| Neon minor 7 | mutation row の誤りと追加 | §mutation．F1 の旧 #9 は Sink の `carry_pending` に付け替え（`continuity.rs` の優先規則は Kernel） |

### B-1. orchestrator に確認が要る決定（rev 2 が置いた仮定）

- **D-A（Neon M1，最重要）**：Session の untimed capture（Python の `capture(n)`，`at=None`）は `session::compile` が `at = Some(earliest)`，`Dispatched.untimed = true` にして Sink に届く [V `session.rs:349-385`]．Sink は `untimed` を見ない [V `sink-capture/src/lib.rs:223-231` ほか，`grep untimed` は Sink に 0 件]．つまり今の Python の untimed capture は **Sink から見て時刻付き**（開始時刻 = 要求を受け付けた instant）で，rev 1 と Opus の草稿（HD-10 の `at: None` の経路）は Session の経路を取り違えていた．
  - 仮定：S1 の規則は「`Dispatched.untimed` の要求は，継ぎ目があるとき継ぎ目を下限にし，**列が空のときは今の挙動**」．今の挙動は F1-0 の特性試験で**変更前に測る**（単独の `capture()` の先頭の gap が今どうなるか）．S1 は「単独の capture は今のまま」（owner Q2）を F1-0 の golden で守る．
  - 決めてほしい：Sink が `untimed` を `at: None` と読み替えるのか（HD-10 の「untimed は carry を捨てる」が Session でも効く），`at = Some(earliest)` のまま継ぎ目を `max(at, seam)` に加えるのか．計画はどちらでも通る oracle（F1-0 の golden と F1-1b）で書いた．
- **D-B（Sol M3 と Neon M2 の食い違い）**：Sol は「同じ root の別 clock は変換できるから継ぎ目を捨ててはならない」，Neon は「変換は成功して負の tick を返し，既存の `hd_10_contract_changes_keep_drop_carry_on_the_outgoing_capture`（`sink_capture.rs:1794-1844`，行 1838 で `artifacts[1]` の gap が空）が落ちる」．rev 2 の置いた規則：**継ぎ目は継ぎ目の SampleClock と次の block の SampleClock が同じ id のときだけ使う．別 id は同じ root でも継ぎ目なし，carry の規則は今のまま．**既存試験は変更なしで通る．Sol の心配（clock の id が替わったときに silently 失う）は，F1-15a が「継ぎ目なしであること」を明示の期待として固定し，F1-15b が無関係な root でも有効な `at` が効くことを固定する．代案（変換して使う）は既存試験の書き直しと負の tick の gap start の規則を要する．orchestrator が確認する．
- **D-C**：`out.pieces(h, timeout)` が**開始済みの時間切れ**のとき，partial の pieces を返す（例外なし）．owner Q3 の「例外を使わずに書ける」に沿う（Neon M4）．`result` は `CaptureTimeout(artifact=partial)` のまま．
- **D-D**：dead handle は普通の `Error`（上表）．

### B-3. 継ぎ目（S1）の規則（rev 2 が置いたもの）

- 継ぎ目 = 前の capture が閉じた位置（SampleClock 付きの tick）．閉じたとき列に後続があれば持つ．列が空になったら（完了，`cancel`，`Stop`，HD-14 の `pop`）捨てる．
- 次の要求が始まる block が同じ SampleClock id なら，その要求の下限 = `max(at, seam)`．
- **全区間**（Sol M2，owner Q2）：先頭の gap は `[seam, first)` の一つの記録として後ろの capture の頭に付ける．start = seam，len = first − seam，`lost`，`link_dropped`（block と一緒に来る carry の drop 数），cause は SC-31 の既存の優先（損失があれば損失，なければ `Omitted`）．これは continuity builder に「既知の開始」を渡す規則を要する [V：今の builder は最初の block の `GAP_BEFORE` を零幅で置く `continuity.rs:192-212`，SC-30b `design/02:275`]．
- `at` が継ぎ目より後なら `at` が下限．carry を受けるかは `max(at, seam) < first` で決める（`at_precedes || seam_precedes` ではない）．

---

## C. 壊れる既存試験（Neon M7）の監査表

各行：試験，期待，still right / fixed / cannot tell．実装者はこの表を報告に付ける．

| 試験 | 場所 | 何が変わるか | 扱い |
|---|---|---|---|
| `test_ea_16_a_refused_value_stops_the_start_and_keeps_the_staged_ones` | `python/tests/test_easy_api.py:1384-1401` | 行 1396 の `rx.capture(1000, timeout=0.2)` が `sink.cancel` を log に足し，行 1400 の `startswith("capture")` の絞りが `cancel` を拾って `log[-4:]` が崩れる | fixed（絞りを `cancel` を除く／期待に取り消しを入れる） |
| `test_ea_16_durations_go_as_root_durations` | `test_easy_api.py:1615-1656` | `dispatched: []` の `CaptureRequest` と `assert_called_once()` が取り消しの submit で崩れる | fixed（`dispatched` を入れ，呼び出しの列を期待にする） |
| `test_capture_waits_again_with_the_first_horizon` | `test_easy_api.py:1777-1793` | `side_effect` が `wait_for` 二つだけ．時間切れの後の `sink.cancel` と event 読みで `StopIteration` | fixed（台本に submit と event 読みを足し，最初の horizon を保つことは残す） |
| `test_ea_17_each_capture_gets_its_own_samples` | `test_easy_api.py:744-752` | 行 752 の注釈／意図 | fixed（注釈） |
| `test_ea_17_a_timed_out_capture_has_no_handle_and_is_still_held` | `test_capture_memory.py:297-304` | 逆の意味に | fixed（P-1/P-2/P-4） |
| `test_ea_17_a_capture_that_timed_out_is_read_by_pieces_when_its_late_event_comes` | `test_capture_memory.py:306-312` | 逆の意味に | fixed（`e.artifact`） |
| `test_ea_17_a_capture_keeps_its_first_deadline` | `test_easy_api.py:772` ほか | 部分の `CAPTURE_WRITTEN` が一つ増える．**他人の答えの刺激を保ち**，cancel の tick と partial の先頭を assert | fixed（Sol minor 3） |
| `test_ea_16_rx_stop_then_start` | `test_easy_api.py:1048-1073` | `start()` の後の capture が**最初の** 1000 sample を取ることを値で見る（今は長さだけ） | fixed |
| `test_ea_17_requests_made_ahead_capture_contiguous_samples` | `test_easy_api.py:792-806` | gap のない場合だけ．継ぎ目に損失があると `CaptureGap` | still right（損失のある並べ方を追加） |
| `hd_06_vocabulary` | `crates/ezsdr-sink/tests/sink_vocabulary.rs:54` | `descriptor.verbs.len()` が 2 → 3 | fixed |
| `hd_10_contract_changes_keep_drop_carry_on_the_outgoing_capture` | `sink_capture.rs:1794-1844` | D-B の規則（別 clock id は継ぎ目なし）なら**変更なしで通る**．D-B の代案なら書き直し | still right（D-B 次第） |
| `ea_14_a_child_with_the_stale_link_placement_fails_at_sb_25`，`…_whose_island_places_a_component_the_spec_lacks_fails_at_ma_39`，`ea_14_the_two_default_profile_rules_agree_where_both_apply` | `crates/ezsdr-acceptance/tests/component_actions.rs:990,998,1016-1027` | `run_child` の既定 profile が `for_child_run` になる．`run()` は feed だけを落とす規則のまま（Sol M6）なので，「二つの規則が一致する」試験は**一致の範囲を狭めて残す**（Island のない profile）か，退役の理由を記録して消す | fixed または retired（理由つき） |
| `without_feeds` の呼び出し | `crates/ezsdr-server/tests/protocol.rs:1014,1419`，`tests/protocol/spec_run.rs:97,693` | `run_child` の期待だけ `for_child_run` に．`run` の期待は変えない | fixed |
| `ea_15_*`（fail-stop） | server tests | `run_process` の移動後も変更なし | still right |
| T24，N122-11 | `plan/maintenance/tools/mutations.json:3474,39052` | carry の述語が動くなら T24 を再 anchor．top-level `run()` の feed 削除の呼び出しが動くなら N122-11 | 再 anchor（`rules.py` で一度ずつ一致） |

---

## 0. 最初の確認：Session の profile の `feed` は `session_spec` の component の port を名指して validate を通るか（rev 1 のまま）

**通る [V，走らせた]．** `/tmp` の写しで使い捨ての試験を `rdev.py` で走らせ，`PROBE-OK state=Running`（`session_docs()` の component `c1` の port を `out`(cf32) にし，profile の `feed`／`placements.links[0].from` を `{c1,out}` にした）．経路は `session.rs:464-471`（feed の port を見ない），`plan/links.rs:93-139`（`merge_session_spec` の後に `endpoint_port` が graph の port を引く），`plan/islands.rs:25-46,97-114`（feed の link に placement と Island の domain が要る）．
影響：profile は component 名を `feed`，`placements.links`，`placements.islands` の三か所に持つ必要があり，ずれると `ended`（MA-39 / SB-25）．幅の情報源が二つ（component の port の contract，radio の port 名の接尾辞）になる．データが流れることは未確認 → F2-1，F3-3．

---

## 1. sub-step の一覧

| sub-step | 範囲 | risky | 筋書き数 |
|---|---|---|---|
| F1 | Sink の取り消し（verb `cancel`）と S1（継ぎ目） | risky | 32 |
| F2 | server の `connect`（`session_spec`，`inputs`，parse の位置，`for_child_run`） | risky | 15 |
| F3 | `run_process` の library 化，例の server，squelch | risky でない | 8 |
| F4 | Python | risky | 27 |
| F5 | 例，README，KL，EA，記録 | risky でない | 6 |

順は F1 → F5．各 sub-step の終わりに自己レビュー一回，orchestrator が commit．実機の筋書きは §7．

---

## 2. F1 Sink の取り消しと S1

置き場：`crates/ezsdr-sink-capture/tests/sink_capture.rs`（Sink を直に回す），`crates/ezsdr-sink/tests/sink_vocabulary.rs`，`crates/ezsdr-kernel/tests/`（Session を通す，device-paced），`crates/ezsdr-acceptance/tests/`（Simulation）．
取り消し（案）：verb `sink.cancel`（`Command`），param `sink.request`（Int，ActionId）．始まっていない要求は列から外し**その要求の id**へ `REQUEST_REJECTED`；始まった要求は `partial: true` で閉じる（carry は取らず block は捨てない）；列にない id は**取り消し自身の id**へ `REQUEST_REJECTED`；`at` 付きは HD-14 で断る．

| # | 試験名（案） | assert | 観測 | 落とす誤った実装 |
|---|---|---|---|---|
| F1-0 | `characterization_a_session_capture_on_an_empty_queue_today` | **変更前の木で先に測って golden にする**．Session（`connect_session_spec` ＋ `sink.capture` の verb を `session::compile` 経由で）の単独の `capture(n)` が，gate の閉じた区間を先頭に持つとき今どうなるか（先頭の gap の有無，flags，`lost`，carry）．Sink 直の `at: None` の試験と**違う**ことを示す | Simulation の Session で squelch 相当の component（F3 の前は gate をかける test executor）．golden を試験に書く | S1 が単独の `capture()` の結果を黙って変える（owner Q2 の「単独は今のまま」）；Sink 直の試験だけを書いて Session の経路を見逃す（Neon M1） |
| F1-1 | `hd_11_cancel_of_an_unstarted_front_answers_its_own_id` | 先頭が始まっていない．`cancel(R1)` → `REQUEST_REJECTED{action:R1}`，`CAPTURE_WRITTEN` なし．R2 が先頭になり次の block の最初から取る | R1,R2 を並べ block 0 個で step → cancel → block を入れて step．R2 の first sample | 取り消しの id に答える；R1 が残る；R2 が 1 block 捨てる |
| F1-1b | `hd_10_a_session_capture_queue_through_compile_keeps_the_seam` | F1-0 と同じ Session 経路で要求を二つ並べると，後ろの capture の頭に継ぎ目（D-A の規則どおり）．列が空のとき単独は F1-0 の golden のまま | Session 経路で二通り | `untimed` を見ずに Sink 直の経路だけで S1 を作る |
| F1-2 | `hd_11_cancel_of_a_queued_non_front_request_leaves_the_front_alone` | R1 が始まり R2,R3 が並ぶ．`cancel(R3)` → R3 の id に答え．R1，R2 は順に満ちる，R1 の artifact は変わらない | 取り消しなしの対照とバイト比較 | 先頭だけを見る；全部捨てる |
| F1-3 | `hd_11_cancel_of_a_started_front_closes_it_partial_and_keeps_the_queued_blocks` | k 個取った所で `cancel(R1)` → `partial: true`，size = k，末尾に零幅 gap なし；列の block は残る；R2 は R1 の最後の次から | R1 の長さと gap 数，R2 の first sample | `take_drop_carry` を呼ぶ；列の block を `capacity` 個捨てる；`partial: false` で閉じる |
| F1-4 | `hd_17_cancel_of_an_in_memory_request_…` | `capture_in_memory`：partial はメモリに残り `read` できる；始まっていない方は store に何も残らない．`store.arm()` は戻らないが害なし [I `store.rs:349-361`] | store の stats と `read` | 始まっていない要求が枠を取ったまま |
| F1-5 | `hd_14_cancel_of_an_id_not_in_the_queue_answers_the_cancel_and_changes_nothing` | ①答え済み ②知らない数 ③別の output の要求 ④capture でない Action の id ⑤二度目 ⑥取り消し自身の id ⑦**own capture**（`request: None` の要求が先頭）→ いずれも取り消しの id へ `REQUEST_REJECTED`，列と進行中の capture は変わらない | 前後で列の長さ，front の `written` | 要求の id に答える；own capture を取り消す |
| F1-5b | `hd_14_a_malformed_cancel_is_refused_on_its_own_id` | `sink.request` が無い／整数でない／負／`"1"`／余分な param → HD-14 の `REQUEST_REJECTED`（取り消しの id），panic も Run の失敗もなし | 不正な param の Action を Sink に直接 | 不正で panic／Run が `Failed`；`0` が own capture に当たる |
| F1-6 | `hd_14_a_timed_cancel_is_refused` | `at` 付きの `Command{cancel}` は断る．`Dispatched.untimed` のものだけ受ける | `at: Some` で渡し，Kernel 経由なら `submit` の entry の `untimed` も | `at` を無視して受ける |
| F1-7 | `hd_11_cancel_in_the_step_that_would_fill_the_front_wins_and_the_one_after_loses` | 同じ step に取り消しと満ちる block：Action が先で partial．逆順は F1-5① | 一つの `step` の中の順を作る（Action は block より先 [V `sink-capture/src/lib.rs:544-558`]） | Action を block の後に処理する |
| F1-8 | `hd_11_stop_and_cancel_answer_each_request_exactly_once` | ①Stop → `cancel(Rn)` ②`cancel(R2)` → Stop ③Stop が partial で閉じた後の取り消し．各 id に答えがちょうど一つ | `REQUEST_REJECTED`＋`CAPTURE_WRITTEN` の数を id ごとに数える | 二重に答える |
| F1-8c | `hd_11_cancel_then_stop_then_request_starts_on_a_post_stop_block` | 開始済み R1，R2 が並び，block が link に入っている状態で `[cancel(R1), Stop(output), request(R3)]` を一回の step で．**R3 は Stop の後の最初の block から取る**（HD-11），Stop 前の block は取らない | link に既に block を入れておき，R3 の artifact の first sample と中身 | cancel が block を残し，Stop は先頭が始まっているときだけ link を drain するため，R3 が Stop 前の block を取る（Sol M4） |
| F1-9 | `hd_11_cancelling_one_request_twice_…` | 二度目は二度目の id に答え | F1-5 と同じ | 例外 |
| F1-10 | `hd_10_a_queued_capture_records_the_whole_seam_interval` (S1，Sol M2) | R1 が tick 10 で満ち，R2 が列に並ぶ．次の block の first = 30 で： ①純粋な omission（`GAP_BEFORE｜OMITTED`，jump 20，`lost`=20，carry なし）→ R2 の頭に gap `start=10, len=20, lost=20`，cause `Omitted` ②link の drop（carry d，flags なし）→ `start=10, len=20`，`link_dropped=d`，cause `link_dropped` ③omission 10 ＋ link の drop（carry d，`GAP_BEFORE｜OMITTED`，jump の一部）→ 全区間 `start=10,len=20`，`link_dropped=d`，cause は**損失**（`Omitted` でない）④`OVERFLOW` → `OverflowRestart` ⑤gap なし（first = 10）→ 記録なし．数値は SC-30b/31（`design/02:275-279`）から実装者が導き，この試験に書く | R2 の artifact の gap map（`start`，`len`，`lost`，`link_dropped`，cause）を `hd_10_*` の読み方で厳密に | 零幅の gap を first に置く（今の builder，区間が消える）；cause が `Omitted` に勝つ；`link_dropped` を捨てる／二重に数える |
| F1-10b | `continuity_builder_accepts_a_known_start` | `ContinuityBuilder` に既知の開始 tick を渡す規則の単体：最初の block の `expected = seam` になり `[seam, first)` が一つの gap．既知の開始なしの今の動作（零幅）は変えない | `crates/ezsdr-kernel/src/stream/continuity.rs` の試験 | 既知の開始を渡すと他の経路（Spec Run の capture）の gap が変わる |
| F1-11 | `hd_10_the_seam_is_dropped_when_the_queue_empties_by_completion` | R1 が満ちて列が空；後で gap の block の後に R2 → R2 に継ぎ目なし | 列を空にしてから R2 | 列が空でも継ぎ目を残す |
| F1-11b | `hd_10_the_seam_is_dropped_when_cancel_stop_or_a_refusal_empties_the_queue` | 列 `[R1,R2]`，R1 が tick 100 で満ち継ぎ目=100．①`cancel(R2)` ②`Stop(output)` ③R2 の `at` が HD-14 で `pop` される → 列が空．[100,5000) の静寂の後の独立した R3 は `[5000,6000)` を取り，**先頭の gap は R3 の自分の `GAP_BEFORE｜OMITTED` だけ**（4900 の継ぎ目の gap が付かない） | 三通りそれぞれで R3 の gap map | `finish_front` でしか継ぎ目を消さず，`cancel`／`Stop`／`pop` で残る（Neon M5） |
| F1-11c | `hd_10_cancelling_the_last_queued_successor_clears_the_seam` | 最後の後続を cancel → その後の R3 は継ぎ目なし（F1-11b ①の変種で，R1 が partial の場合も） | R3 の gap map | 同上 |
| F1-12 | `hd_10_at_and_the_seam_take_the_later` | `at` が継ぎ目より後 → `at` が勝つ；前 → 継ぎ目 | `hd_10_a_timed_capture_*` と同じ形 | `max` でなく `min`；両方 gap に足す |
| F1-12b | `hd_10_carry_precedence_at_the_seam_boundary` | R1 の終わり seam=100，R2 の `at`=50（< seam），次の block の first = 100 で carry を持つ → carry は R2 に付く（`max(at, seam) = 100 = first` で「前でない」）．端数の `at`（99.5 tick 相当）でも同じ．`at` が first より後なら carry は受けない | 三通りで R2 の carry の有無 | `at_precedes ‖ seam_precedes` で OR にする（seam の前の drop を付ける） |
| F1-13 | `hd_10_a_cancelled_unstarted_request_passes_the_seam_to_the_next` | R1 満ちる，R2,R3 並ぶ，R2 を cancel → R3 に R1 の end からの継ぎ目 | R3 の gap map | 取り消しが継ぎ目を捨てる |
| F1-14 | `hd_10_after_a_partial_cancel_the_next_request_carries_the_drop_once` | R1 を partial で cancel，次の block が carry（d）と `GAP_BEFORE` → R2 の先頭に d が一度だけ．R1 の末尾の零幅 gap に載らない | R1 と R2 の gap の drop 合計 = d | carry が R1 の尻と R2 の両方（二重），R2 で捨てる |
| F1-15a | `hd_10_the_seam_is_not_carried_to_another_sample_clock_of_the_same_root` | R1 が clock X で閉じ R2 が列に並び，次の block が clock Y（X と同じ root，rate 違い）．**継ぎ目なし**，R2 は断られず取り始める，carry の規則は今のまま．期待は D-B の規則による | 既存の `sample_clock` → `changed_clock` の fixture（`sink_capture.rs:248-256`） | clock id が替わったのに継ぎ目を変換して負の tick の gap を作る |
| F1-15b | `hd_10_the_seam_with_an_unrelated_root_is_dropped_and_a_valid_at_still_governs` | 次の block の clock が無関係な root．R2 に有効な `at` を与える → `at` が下限として効き，継ぎ目は捨てる | `unrelated_root` の fixture | 継ぎ目の変換失敗で R2 を断る |
| F1-15c | `hd_14_an_at_that_cannot_be_converted_is_still_refused` | 呼び手の `at` の変換失敗は今の HD-14 の断り（`REQUEST_REJECTED`）のまま | 無関係な root の `at` | 継ぎ目の失敗の扱いと `at` の失敗の扱いが一つの経路に混ざる |
| F1-16 | `hd_10_existing_carry_tests_unchanged` | 既存の `hd_10_contract_changes_keep_drop_carry_on_the_outgoing_capture`，`hd_10_a_rollover_onto_a_flagless_block_charges_the_carry_to_both_maps`，`hd_10_a_timed_capture_keeps_a_carry_that_can_lie_inside_its_window` が変更なしで通る．§C の監査表 | 既存試験 | S1 が timed の carry 規則を壊す |
| F1-17 | `rs_42_a_scripted_cancel_is_byte_identical_twice` | Rust の script（gate component，K 個の要求，同じ root tick の `sink.cancel`）二回で `rig::determinism_projection`（`rig.rs:250`）が一致．取り消しの tick を一つずらした対照は**取り込みの先頭か後続の開始が変わる**（log の timestamp だけの違いでは足りない） | Simulation で二回 | 取り消しの時刻に host 時計；ActionId が hash 順 |
| F1-17b | `rs_42_the_python_timeout_script_is_deterministic_across_host_pauses` | **本物の Python の timeout の script**（要求，期限前に無関係な答え，timeout，cancel）を host の停止（sleep）を変えて二回：cancel の tick，原本の ActionId，partial と後続のバイト，`determinism_projection` が等しい．期限は Run 時間で数えるので，無関係な答えで deadline が延びない | Python（server に配布の binary か例の server，Simulation）→ Manifest を Rust 側の projection で比べる．生の Manifest は Run id，host UTC，file URI で揺れる | deadline を無関係な event で数え直す；host の速さで cancel の tick が変わる（Sol M7） |
| F1-18 | `hd_16_the_cancel_is_in_the_action_log_and_the_rejection_is_a_warning` | ①`actions` に取り消しの entry（admitted，dispatched の id，at の解決後）②始まっていない要求 → `sink.REQUEST_REJECTED`（Warning [V `ezsdr-sink/src/lib.rs:36`]，payload の `action`=要求の id，理由に HD-11）③始まっていた → `CAPTURE_WRITTEN{partial:true}` ④新しい event kind なし，既存 Run の golden hash が変わらない（Spec の `requirements` は id と major だけ [I]） | Manifest，`schema_freeze` | log に出ない；severity を Info；新しい kind |
| F1-19 | `kc_21a_a_blocked_data_thread_fails_a_capture_cancel_submit` | 既存 `kc_21a_…`（`executor_data_thread.rs:706`）は `RecordingSink` と `test.sweep` を使うので verb を替えるだけでは取り消しを通せない．**capture Sink を持つ fixture を作り直し**（`CaptureSink` を assembly に），`sink.cancel` の submit が `ended`（KC-21a）を返し，Run が `Failed{run}`，hang しない．server 経由では `RunEnded` | 新しい fixture，`finish_checked` の `Termination` | cancel が KC-21a の待ちに入らず hang |
| F1-20 | `sink_vocabulary_cancel_compiles_to_a_command` | verb `cancel` が `CompileRule::Command{}` に compile．target の扱い（**rev 1 を訂正**，Neon M6）：`Target::Component` は `ezsdr.target`（NX-7，`admission.rs:85-90`），不明な output は `ezsdr.target`（KC-23），**`Target::Resource("radio")` は Kernel が受け付け** `Provider` が非同期に `radio.COMMAND_REJECTED`（MR-29 / UR-26）で断る，別の Sink の output も Kernel は受け Sink が断る．`schema_freeze` を作り直す．Vocabulary の version は上げない | 各 target で `submit` の outcome と後続の event | Kernel が resource 宛てを `ezsdr.target` で断ると仮定した試験（誤り）；`UpdateParameter` に compile |
| F1-21 | `kc_21a_device_paced_cancel_outcomes_and_the_answer_is_visible_when_submit_returns` | **device-paced（FakeDevice，capture Sink）で同期した三つの結果**：(a) block が満ちてから cancel → `CAPTURE_WRITTEN{partial:false}` と取り消しの id への `REQUEST_REJECTED` (b) partial の後 cancel → `partial:true` (c) block なしで cancel → 要求の id への `REQUEST_REJECTED`．いずれも **`submit` が `Submitted` を返した直後の `run.events(from)` に答えが入っている**（追加の advance／wait なし）．Simulation でも同じ（`submit` の直後に見える）．blocked の場合は `ended` | `executor_data_thread.rs` の `GatedExecutor` と手で進める時計で作る | `submit` が `round` を飛ばす／`step` が最後の `recv()` に届かない → 答えが drain 前に返る（Neon M3，Sol M1） |

mutation row 案（F1，token anchor）：①取り消しが先頭だけを見る ②始まった要求の cancel で `take_drop_carry` ③同じ cancel で link の `receive()` の捨てループ ④始まっていない要求の答えを取り消しの id に付ける ⑤列にない id で答えない ⑥列が空でも継ぎ目を残す ⑦継ぎ目を `max` でなく上書き ⑧継ぎ目の変換失敗で要求を断る ⑨seam の gap で `carry_pending` を捨てる（旧 #9 の付け替え）⑩`at` 付きの取り消しを受ける ⑪`dispatched.untimed` を無視 ⑫`cancel`／`Stop`／`pop` で継ぎ目を消さない ⑬`at_precedes ‖ seam_precedes` ⑭開始済みの cancel を `partial:false` で閉じる ⑮clock id が違う継ぎ目を全部捨てる／全部変換する（F1-15a/b の逆）⑯builder の既知の開始を無視．

触る `design/`：HD-6（verb），**HD-10（書き直し：Session の untimed，継ぎ目，全区間，carry の受け方，clock id の規則）**，HD-11（取り消し，Stop との順），HD-14（`at` 付き，列にない id，不正な param），HD-16（答え），SC-30b（既知の開始の一文があれば）．`rules.py --base cdcfede6` を通す．

---

## 3. F2 server の `connect`

server の手順（案）：lease の確かめ → **`SessionSpec::from_json` と `split_inputs`**（`session_dir()` と `assemble` の前）→ `assemble`（装置を開く）→ `connect_session_spec`．今は `assemble` が先に装置を開く [V `lib.rs:336`]．

| # | 試験名（案） | assert | 観測 | 落とす誤った実装 |
|---|---|---|---|---|
| F2-1 | `session_feed_names_a_session_spec_component_port_and_the_samples_reach_the_sink` | §0 の probe を試験にし，component が cf32 の block を出すと Sink の artifact にそのバイトが入る | `executor_data_thread.rs` の `session_docs` を拡張 | radio 以外の port を断る |
| F2-2 | `connect_without_session_spec_is_byte_identical_to_today` | Manifest の spec section と hash が段 F 前と 1 byte も違わない | `cdcfede6` で取った golden | `session_spec: null`／`inputs: []` を既定で入れて hash が変わる |
| F2-3 | `connect_with_a_broken_session_spec_is_refused_before_any_device_is_opened` | 壊れた `session_spec`（version なし，未知の鍵，`outputs`，placement）→ `refused`，装置を開いた回数 0，**`runs_dir` が空のまま**，server は終わる | `Config.open_device` に数える closure，`runs_dir` を数える | parse が `assemble` の後／`session_dir()` の後 |
| F2-4 | `a_bad_lease_is_answered_before_a_bad_session_spec` | 順 | 両方壊す | 順が逆 |
| F2-5 | `connect_with_a_session_spec_the_validator_refuses_ends_with_a_manifest` | 名前の衝突（SB-22a），Island と graph の不一致（MA-39），バイトのない入力宣言（KC-9），stale な placement（SB-25）→ `ended`＋`manifest.json` | 各ケース | validate の誤りを `refused` にする |
| F2-6 | `connect_inputs_framing` | 大きさの和 ≠ body → `ErrorKind::Protocol`（`Refused` でない），**`runs_dir` が空のまま**（`split_inputs` は `session_dir()` の前）；桁あふれ；`inputs` だけで body なし．**0 長の slice は和が合えば許す**（`split_inputs` は受ける [V `lib.rs:777-789`]） | 手組みの frame | `Refused`；桁あふれで panic；0 長を誤りにする |
| F2-6b | `connect_inputs_two_unequal_payloads_and_a_wrong_payload` | 長さの違う二つの payload を宣言した positive の `connect`：Manifest で**二つの ref が各々の payload の hash で引ける**；正しい長さで中身が違う payload は KC-9 の `ended`（F2-5 と別に assert） | Manifest の `inputs`，`ended` | 先頭の payload だけ使う／長さで分ける順を誤る |
| F2-7 | `connect_needs_a_body_only_when_it_declares_inputs` | body なし・`inputs` なしは今どおり．body があって `inputs` がない → `protocol` | `lib.rs:223` の三通り | `Connect` が body なしを断る |
| F2-8 | `a_component_with_the_shipped_server_ends_as_nx3_and_with_the_example_server_connects` | 配布の構成で component → `ended`，理由 NX-3（`design/14:91`）；例の構成なら `connected`；装置を開いてから断る（開く回数 1）を事実として書く | `reactive.rs:450` の形の `Config` | server が先に断る（規則が二か所） |
| F2-9 | `a_child_run_uses_for_child_run_and_a_top_level_run_keeps_the_graph_placements` | **`for_child_run` は `run_child` にだけ**：①component のある Session の子の Run が `for_child_run` の profile で受け付けられる ②**Island と executor 束縛と component の link placement を持つ既定 profile を設定し，top-level `run(spec_with_c)` を profile なしで呼ぶ → 成功**（`for_child_run` を `run` にも使うと Island と placement が消えて失敗する）．EA-14a：`run` の既定 profile は feed だけ落とす | server 経由，Island のある既定 profile | top-level `run` に `for_child_run` を使う（Sol M6）．一致の試験（Island なし）は retired／範囲を狭めて残す（§C） |
| F2-10 | `connect_with_a_session_spec_records_graph_policies_and_extensions_in_manifest_and_hash` | **空でない graph**，`policies`，`extensions` が Manifest の Spec と hash に入る；同じ `session_spec` で hash が一致，`policies` を一つ変えると変わる | Manifest | graph（空でないもの）を merge で落とす（空の graph では見えない） |
| F2-11 | `ea_06_schema_freeze_and_protocol_schema` | `Connect` の schema に `session_spec`，`inputs`；未知の鍵は `protocol`（`deny_unknown_fields`）；`schemas/` を作り直す | 差分 | 未知の鍵を許す |
| F2-12 | `connect_feed_from_a_component_port_in_a_profile_that_misnames_the_component_ends` | profile の `feed`／placement／Island が `session_spec` にない component 名を名指す → `ended`（Run は `Failed`） | §0 の影響 | 名前のずれが validate を通る |
| F2-13 | `connect_inputs_with_session_spec_absent_is_refused` | `inputs` が宣言されたが `session_spec` の `inputs` にない ref → 今の KC-9／SB の規則で断る | 手組み | バイトが孤児で残る |
| F2-14 | `connect_does_not_change_the_response_shape` | `connected` の返事は今のまま（Python が `session_spec` を自分で持つ） | 既存の `connected` の schema | 返事に新しい鍵 |

mutation row 案（F2）：parse を `assemble` の後；`split_inputs` を `session_dir()` の後；`Connect` を `needs_body` から外す；大きさの誤りを `Refused`；`session_spec` を渡さず `None`；`inputs` の body を無視；`run_child` に `without_feeds` を残す；top-level `run` に `for_child_run`．
触る `design/`：EA-4，EA-7，EA-10，EA-10c，EA-14，EA-14a，EA-16 の表，RS-12a，RS-25a．`schemas/` を再生成（`SCHEMA_CHANGELOG` は書かない，AGENTS §6）．

---

## 4. F3 `run_process`，例の server，squelch（risky でない）

| # | 試験 | assert / 観測 | 誤った実装 |
|---|---|---|---|
| F3-1 | `run_process` の library 化 | library の `run_process` を in-process で回して，配布の binary と同じ frame の列で同じ応答．環境変数を読む例外を EA-7 に一文 | binary と library の差 |
| F3-1b | `ea_15_fail_stop_unchanged_with_the_library_run_process`（F2-12 から移動，Neon minor 5） | 入力が閉じる，stdout が閉じる，panic の EA-15 の試験が変更なし | fail-stop の経路を落とす |
| F3-2 | squelch の単体 | 雑音だけ → 出力なし；バースト → 出力．**`OMITTED` を付けるのは squelch component**：閉じた区間の後の最初の block に `GAP_BEFORE｜OMITTED` と正確な `lost`．**入力に carry／損失があった直後は `OMITTED` を外す**（SC-31，損失が優先）．`GapAcc`（`stream_clock.rs:252-298`）と同じ作法．閾値の `set`（block_boundary）で区間が変わる．決定的 | component を直に step | `OMITTED` を付けない／入力の損失を `OMITTED` で隠す（rev 1 は逆に書いていた，Neon M6）；閾値が一つずれる |
| F3-3 | 通し：例の server を protocol 越しに `connect`（squelch の `session_spec`，feed が squelch の port の profile，Simulation の channel，`drop_oldest`）．バースト → capture が届き，雑音の区間は gap `Omitted` | server の応答と artifact | component のデータが途切れる |
| F3-3b | `sdr_set_on_the_example_binary_changes_the_captured_interval` | **`sdr.set(Target.component("sq"), threshold, v)` を例の binary 経由で送る**と captured の区間が変わる（F3-2 は component を直に叩くだけ） | 例の binary＋Python | `set` が component に届かない（Sol minor 2） |
| F3-4 | `[[bin]]` を足しても依存の向きと `kernel_surface` が変わらない；`cargo build -p ezsdr-acceptance --bins`；`gate.py` の `EZSDR_EXAMPLE_SERVER` | build と `kernel_surface` | target を木の中に作る |
| F3-5 | squelch の parameter は製品の API でない旨を README に | 文を読む | — |
| F3-6 | 例の binary が配布の `Config` と同じ fail-stop（EA-15）を持つ（`run_process` を使うので差が出ない） | F3-1b と同じ試験を例の binary でも | 例だけ fail-stop を欠く |

---

## 5. F4 Python

置き場：`python/tests/`．競争（期限の後に満ちる）は Mock では作れないので，`Session._call` を差し替える**台本つきの偽 connection**（`ops_sent`，`failing_once` と同じ流儀 [V `test_capture_memory.py:44-60`]）．Python の mutation row の対象は scripted connection か配布の server（mutation runner は `ezsdr-server` だけを build して渡す [V `mutate.py:167`]）．
**取り消しの答えの読み方（案）**：期限で `wait_for` が `index=None` を返したら，未解決の要求の走査 cursor（`start` = 最後に読んだ event の次）から，`sink.cancel` を一度 submit し，**その submit の返事の watermark まで**を `start` から読む（1 回の `wait_for` でなく，foreign event を飛ばして watermark まで走査）．原本の ActionId の答えを**先に**探す：`CAPTURE_WRITTEN`（満ちた／partial）→ 原本の `REQUEST_REJECTED` → 取り消し自身の id の `REQUEST_REJECTED`（列にない）．待ち足しはしない．

| # | 試験名（案） | assert | 観測 | 落とす誤った実装 |
|---|---|---|---|---|
| P-1 | `ea_17_a_timed_out_request_that_never_started_is_cancelled_and_has_no_artifact` | `at` を未来にした要求が時間切れ → `CaptureTimeout`，`artifact is None`；送った op は `wait_for`，`submit`（`sink.cancel`，param=要求の id）の順に**一度**；Manifest に取り消しの entry と `REQUEST_REJECTED(action=要求の id)` | `ops_sent`，`events()`，Manifest | 取り消さない；二度送る；取り消しの id の答えを探す |
| P-2 | `ea_17_a_timed_out_request_that_had_started_returns_the_partial_in_the_exception` | Mock の rx で大きな n，短い timeout → `CaptureTimeout`，`e.artifact` が partial（`partial: true`，size < n）で `sdr.pieces(e.artifact)` が読める；次の `capture(100)` は partial の**次**の sample から | `pieces` の `start` の連続 | `artifact=None`；次が重なる |
| P-3 | `ea_17_a_request_filled_between_the_wait_and_the_cancel_returns_its_samples` | 偽 connection：期限の `wait_for` は `index=None`，**完了の `CAPTURE_WRITTEN{partial:false}` を server の submit snapshot の前**（`start` 以降）に置く．submit の返事に取り消しの `REQUEST_REJECTED`（列にない）．`result` は**そのサンプルのバイト**を返し，例外なし，**cancel の後の advancing wait なし**（`wait_for` の `within` が増えない） | 台本つき connection，`ops_sent`，返った配列 | submit 中に追加された event だけを読んで完了を見逃し `CaptureTimeout`／`[]`（Sol M1） |
| P-3b | `ea_17_a_capture_filled_in_the_race_with_a_gap_raises_capture_gap_before_read` | 競争で満ちた capture が gap を持つ → `CaptureGap(artifact=…)` を `read` の**前**に上げる（in memory の capture は一度しか読めない） | 台本つき，`read` が呼ばれないこと | `_whole_capture` を飛ばして壊れた単一配列を返し in-memory を消費する（Neon M4） |
| P-3c | `ea_17_run_ended_during_the_cancel_propagates` | cancel の submit が `ended`（KC-21a）→ `RunEnded`（`ServerError`）が出る．`CaptureTimeout` に化けない | 台本つき | `RunEnded` を飲んで `CaptureTimeout` |
| P-4 | `ea_17_a_handle_is_dead_after_its_timeout` | 時間切れ後の `result(h)`／`pieces(h)`／`pieces` → `result` の四通り＋**正常完了の後**：何も送らず（`ops_sent` に `submit` なし）**普通の `Error`**（`CaptureTimeout` でない，D-D）で「handle は使えない．待つなら `wait_for`」．`wait_for([CAPTURE_WRITTEN])` は今どおり | `ops_sent`，例外の型と文 | 二度目の取り消し；handle の再開；`CaptureTimeout` を再度投げて利用者のループが回り続ける |
| P-4b | `ea_17_a_handle_of_another_session_is_refused_before_waiting_or_cancelling` | **二つの Session** A，B を開き，各々 `rec` に最初の保留の capture．A の handle を B の timed wait に渡す → Session の所有を**待つ前・submit する前**に検査して断り，B の自分の要求は取り消されず後で満ちる（Run 内の ID が同じでも） | 二つの Session | handle が Session の同一性を持たず ID の一致で B が自分の要求を取り消す（Sol M5） |
| P-5 | `ea_17_the_default_timeout_is_still_n_over_rate_plus_one` | `timeout=None` で `wait_for` の `within` が `n/rate+1` | `_duration` の引数 | 既定を 5.0 s に |
| P-6 | `ea_17_after_a_cancel_python_does_not_wait_again` | 取り消しの submit の後に `timeout` を待ち直さない；`wait_for` の呼び出しは待ち時間ゼロか `until=horizon`．wall の経過が短い | 呼び出しの引数，wall 時間 | 取り消しの後に timeout いっぱい待つ |
| P-6b | `ea_17_the_post_cancel_scan_starts_at_the_outstanding_cursor_and_skips_foreign_events` | 原本の答えの**前**に foreign event（別の要求の答え）があっても見つける．走査の始点は `start`（RPC の前の位置ではない） | 台本に foreign event を挟む | 走査が `before_cancel` から（完了を見逃す）；1 回の `wait_for` だけで foreign event で止まる |
| P-7 | `ea_17_a_rejected_request_after_stop_stays_rejected` | `sdr.stop(Target.output(name))` が捨てた要求を待つ → すぐ `Rejected`，取り消しは送らない | `ops_sent` | 時間切れの経路で `CaptureTimeout` |
| P-8a | `out_pieces_a_whole_capture_is_one_piece_with_its_time` | 丸ごと → 1 個，`Piece.start` が要求の最初の sample の SampleClock の時刻 | 台本／Mock | 時刻を持たない |
| P-8b | `out_pieces_splits_at_gaps` | gap（`Omitted`）で分かれ，各 `start` が gap の後 | 同上 | gap で分けない |
| P-8c | `out_pieces_an_unstarted_timeout_cancels_once_returns_empty_and_kills_the_handle` | `out.pieces(h, timeout)` が始まっていない要求で時間切れ → `sink.cancel` を**一度**，**`[]`**，以後 `pieces`／`result` の両方が P-4 の `Error`（Sol M5，disposition 3） | `ops_sent`，返値，再使用 | 例外を上げる（rev 1 の提案）；handle が生きたまま |
| P-8d | `out_pieces_a_started_timeout_returns_the_partial_pieces` | 開始済みで時間切れ → partial の pieces を返す（例外なし，D-C） | 台本 | `CaptureTimeout` を上げる |
| P-8e | `out_pieces_rejections_not_held_and_aligned` | `Stop` が捨てた要求（時間切れの前の `REQUEST_REJECTED`）→ **`Rejected`**（`[]` にしない）；evicted → `not_held`；`with sdr.aligned(t):` の中の `out.pieces`／`out.capture` は断る（`out.request` は `aligned` の `at` を使う） | 台本 | 任意の `REQUEST_REJECTED` を `[]` にする（Neon M4） |
| P-9 | `sdr_output_decodes_by_the_ports_contract` | `sdr.output("sq")`：feed が component の port で **`_sc16` を名前に持たない** sc16 port → 既知の符号付き I/Q のコード（例 `(+1, −2)`，`(−32768, 32767)`）が**値として**正しく復号される；cf32 → 8 bytes；radio の rx（`rx0_sc16`，`rx0`）は今のまま；未知の幅（PDU）→ 何も送らず `Error` | 返った配列の**値** | 接尾辞だけで決める；dtype と長さだけ見る試験は通ってしまう（Sol minor 2） |
| P-10 | `sdr_output_requires_a_timeout_unless_it_is_a_radio_receive_stream` | component の出力に `timeout=None` → 何も送らず `Error`；`Rx` は今の既定；`timeout=0.5` なら通る | `ops_sent` | 既定を component にも当てる |
| P-10b | `sdr_output_validates_before_any_io` | `sdr.output("unknown")`，`sdr.output("radio")`（`feed` のない binding）→ `Error` を I/O 前に；`timeout=None` は `capture`／`result`／`pieces` の**三つとも**で I/O の前に | `ops_sent` が空 | 一つの方法だけ検査 |
| P-11 | `run_ended_guidance_for_a_component_on_the_shipped_server` | 配布の server に component → `RunEnded`，NX-3 の rule id で判定して案内を付ける；NX-3 以外には付けない | 例外の文 | 案内がどの `RunEnded` にも付く；文字列一致が脆い |
| P-12 | `connect_session_spec_and_inputs_have_the_shape_of_run` | frame に `session_spec`，`inputs` の大きさが出る；body は**連結バイトと厳密に一致**；`session_spec=None`／`inputs=()` なら鍵が**ない**；`version` を欠くと server が `refused`（Python は補わない）；**spawn の前に**符号化の失敗（非 JSON，lone surrogate，不正な `inputs` の組）が出て server を起動しない（`run()` と同じ，`session.py:1365`） | 偽 connection，spawn の呼び出し回数 | `version` を補う；`null` を送る；spawn 後に失敗して server が残る |
| P-13 | 書き直しの監査（§C） | §C の Python の行 | 各試験の旧い期待と新しい期待 | 旧い期待のままで通る |
| P-14 | `ea_17_queued_captures_python_gap_seam` (S1) | 例の server で要求を並べる：後ろの capture の `result` が `CaptureGap`（`Omitted` の句，EA-17e），`pieces` が分ける；一つずつの `capture()` は今のまま（F1-0 の golden と同じ） | 例の server | S1 が Python で落ちる；単独呼びも `CaptureGap` |
| P-15 | `ea_17_repeated_timeouts_leave_one_rejection_each` | 50 ms の timeout の空振りを N 回 → `REQUEST_REJECTED`（Warning）が N 件；`sdr.stop(Target.output(name))` で各要求に答え一つ | event 数 | 取り消しの答えを省く |
| P-16 | `a_keyboard_interrupt_while_waiting_does_not_send_a_cancel_into_a_closing_session` | `KeyboardInterrupt` は今どおり Session を終え，取り消しを出さない | 偽 connection | 終わりかけの Session に submit |
| P-17 | Python 3.9 | `python:3.9-slim` で全部．**gate の二つの 3.9 経路で例の server を使う試験が実行される**（skip でなく）：`EZSDR_EXAMPLE_SERVER` を渡す（今の command は `EZSDR_SERVER` だけ [V `gate.py:333`]）．3.10 以降の構文なし | gate の出力で skip 数 0 | 例の試験が環境変数の欠落で skip され緑に見える |
| P-18 | `ea_17_a_stale_foreign_answer_before_the_deadline_does_not_extend_it` | 期限前に無関係な答えが来ても最初の期限を保つ（`first deadline` を壊さず，P-13 の書き直し後の `test_ea_17_a_capture_keeps_its_first_deadline` を保つ） | 台本 | 無関係な event で期限を数え直す |

mutation row 案（Python）：timeout で取り消しを送らない；取り消しの後に `within` を足して待つ；原本の答えより取り消しの Warning を優先；`artifact=` を渡さない；timeout 必須を外す；幅を接尾辞だけ；handle を死なせない；**走査を取り消しの RPC の位置から始める**；`_whole_capture` を飛ばす；`pieces` が未開始の timeout で例外／`Rejected` を `[]` に；`version` を補う／`session_spec: null`；NX-3 の案内を全 `RunEnded` に；Session の所有を検査しない．

触る `design/`：EA-16（表：`CaptureTimeout` に `artifact`），EA-17（時間切れの取り消し，handle が死ぬ，handle の Session 所有），EA-17a（「carries no handle」を直す），EA-17c（partial の理由に timeout の取り消し），EA-17e，EA-18（verb 一覧に `sink.cancel`，`out.pieces`），EA-19／README の例外．

---

## 6. F5 例と記録（risky でない）

| # | 内容 |
|---|---|
| F5-1 | owner の例を Mock で走らせる（`test_examples`，`EZSDR_EXAMPLE_SERVER`）：送ったフレーム数が見つかる，二つの capture にまたがるフレームが一つ以上，時間切れと取り消しが一つ以上，継ぎ目の cause が `Omitted`．seed を決めるので数は決まる [I：走らせて決める] |
| F5-2 | KL-24，KL-53，KL-48，KL-21/22 の書き直し（owner Q8）．KL-53：読むだけの `result` の時間切れが submit を送るので data thread が 5 s 塞がると Run が `Failed`（F1-19 が証拠）．KL-48：短い timeout の空振りで event と log が増える．**KL-21/22 に一行**：実機では継ぎ目の記録が後ろの要求が届いていたか（host の時間）で変わりうる，Simulation は決定的（disposition 2） |
| F5-3 | README の最初の文の例外（例の server が要る例を除く），squelch は製品の API でない，名前を二つの文書（profile と `session_spec`）で揃える |
| F5-4 | `plan/phase10/00-overview.md` の段 F の行，handoff（現在だけ），`rules.py --base cdcfede6` と `--self-test` |
| F5-5 | `examples_and_gate_do_not_fail_on_a_warning_rejected_request` (disposition 4)：満ちた後に届いた取り消しの `REQUEST_REJECTED`（Warning）が Manifest に残る Run で，例（`test_examples`）と `gate.py` の確かめが失敗にしない．Warning を失敗扱いする箇所を `grep "Warning"` で洗い，あれば直す（[I]：rev 2 では洗っていない） |
| F5-6 | gate の二つの Python 3.9 経路に `EZSDR_EXAMPLE_SERVER` を渡し，例の試験が実行される（P-17） |

---

## 7. 実機に関わる点

| 点 | VERIFIED / INFERRED | 試験 |
|---|---|---|
| component と Sink は一本の data thread を共有（KC-46；KL-53） | [V `KNOWN_LIMITATIONS.md:88-98`] | — |
| data thread が 5 s 塞がる間の submit は KC-21a で `Failed`；cancel も同じ | [V `kc_21a_…` `executor_data_thread.rs:706`，`design/06:280`] | F1-19（capture Sink の fixture，FakeDevice）＝AGENTS §9 の rehearsal を兼ねる |
| 取り消しの答えは `Submitted` が返った時点で `delivered` に入っている | **[V]**（Sol と Neon が `sink-capture/src/lib.rs:542-558`，`state.rs:76-98`，`paced.rs:225-254`，`pipeline.rs:1130-1141`，`stepping.rs:142-152,222-242`，`server/src/lib.rs:652-679` を読んだ）．rev 1 の [I] を解消 | F1-21（同期した三結果＋「submit の直後に見える」），Simulation でも同じ |
| 期限から cancel RPC までに満ちる競争（wait が空で返った後，server が cancel を受ける前） | 窓の大きさは [I]（pass の周期は実機で測っていない，KL-53 :89）．ただし**起きたときの正しさは [V]**：完了の event は submit snapshot の前に積まれる | P-3，P-3b，P-6b，F1-21．実機の `#[ignore]` の試験は作らない（窓の値を決めない） |
| 取り消しが満ちたものを partial にしない／満ちた後の取り消しは「列にない」 | [V] Action を block より先に処理 | F1-7 |
| radio→component の link は `drop_oldest`；遅い component は link の drop，capture では `lost` つきの gap（損失が優先，`Omitted` でない） | [V KL-53 :89，SC-31 `design/02:279`，SC-21 `links.rs:97-110`] | F3-3，F1-10 ③ |
| X310 での例の実行 | 送信を伴う | gate に入れない．走らせる前に owner が減衰器（30 dB 以上）を確かめる |

---

## 8. 計画が確かめていないこと（[I]）と設計の注意

- 走らせたのは §0 の probe だけ．以降は設計と行を読んだ上の計画．
- **D-A，D-B，D-C，D-D（§B-1）は orchestrator の確認が要る**．D-A は設計の前提そのもの（Session の untimed の経路）で，F1-0 の特性試験を実装の**最初**にやる．
- 既存 Run の hash が `sink.cancel` の追加で変わらないこと（F1-18，F2-2 で確かめる）；`CaptureStore::arm` の後始末；`merge_session_spec` の hash への影響．
- Warning を失敗にする箇所があるか（F5-5 で洗う）．
- 実機の競争の窓の大きさ．
- continuity builder に既知の開始を渡す規則（F1-10b）が Spec Run の capture の gap に影響しないこと．
- probe の `/tmp` の写しは消した．sim02 の `the per-checkout copy on the lab server` に写しが残る（rdev の仕様）．
