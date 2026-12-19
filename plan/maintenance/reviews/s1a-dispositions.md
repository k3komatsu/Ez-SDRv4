# S1a plan review の処分（brief v2，test plan v2．再確認の後 v3）

review：`plan-review-astra.md`（Astra，FAIL），`plan-review-neon-full.md`（Neon，FAIL）．行番号は `main` の `aa923cc9`．
略号は brief と同じ（`S/`，`M/`，`R/`，`MT/`，`K/`＝`crates/ezsdr-kernel/src/`）．B＝brief v2，T＝test plan v2．書いた人：Opus（読むだけ），2026-12-19．

**数**：重なりをまとめて 27 行．**採る 23，一部採る 2，退ける 2**．

| # | 指摘 | 処分 | 理由と根拠（VERIFIED は読んだ） | 直した所 |
|---|---|---|---|---|
| 1 | **Astra B1 ≈ Neon B1**：受信の段が有限でない値で `step` を落とした後，`stop(Abort)` の `advance` が同じ block の publish をやり直して段を二度呼ぶ．`stop` が `CleanupFailure` で抜けて `rx_finish` と `release(Floor::Never)` を飛ばす．送信は予約の途中で抜けると book が半端に残る | **採る**．設計 §8.7 の印に揃える．**受信**：MockRadio に `rx_failed: bool`．`publish_rx` は段を呼ぶ前に立て，block の全段が通れば降ろす（panic でも残る）．立っていれば `emit_rx_until` は何も publish せず `Ok(false)` を返す（段もどの利用者の code も呼ばない）．`stop_at` の orderly の `emit_rx_until(…)?` は誤りを覚えて先へ進み，`rx_finish` と release の後で返す．**誤りを返すのは最初の失敗が起きた呼び出しだけ**：`step` で落ちた後の `stop(Abort)` は `Ok`（KC-30 がもう Run を `Failed { run }` にしている．二つ目の `CleanupFailure` を作らない），orderly の Stop の中で初めて落ちれば `stop` が誤りを返す（KC-30 の CleanupFailure．設計 §8.7 の 4 点目）．**送信**：段は book を変える前（`receive_switch`，`record.accept` の前）に掛け，有限でなければ何も変えずに `Err`．拒否された burst の出力は捨て，数えない | VERIFIED：cursor は publish が成功したときだけ進む（`M/lib.rs:761-762,775,786`）．`stop` は `advance(now)` の誤りを `other?` で返し `stop_at` に届かない（`M/lib.rs:3131-3137`）．`stop_at` の orderly は `emit_rx_until(k, now)?` で `rx_finish`（`:1605`）と release（`:1610`）より前に抜ける（`:1598-1601`）．Kernel は abort でも Provider の `stop` を呼び，誤りは `CleanupFailure`（`K/coordinator/ending.rs:409-431`，KC-30 `design/06-kernel-coordinator.md:394-396`）．送信の book は `receive_switch`（`M/lib.rs:2354`）と `record.accept`（`:2366-2376`）で変わり，segment（`:2397`）と held（`:2436`）はその後．その前の book の操作は `record.prune`（冪等）と読むだけの `place*` と `switch_boundary`（`:2276-2343`）．設計 §8.7，disposition の Astra M1 ≈ Neon M1（`36-dispositions.md:268`）．§8.7 の「誤りを返す」を「最初の失敗の呼び出しで」と読んだ（下の残る不確かさ） | B §1 (C)「失敗と後始末」，§2 #11，#12，#17，§3 B5，§5．T `s1a_b5_*` 三つ |
| 2 | Astra M2a ≈ Neon M4b：`i144_s13` は 3 MS/s ではない（999 999 997 Hz と 999 999 999 Hz） | **採る**．s13 は各 radio の実の rate を鍵に書き（`"999999997"`，`"999999999"`），両方の行の `applied` と `source` を assert．3 MS/s の fixture は作らない | VERIFIED `MT/mock_channel/segments.rs:1031-1043` | T `s1a_d5_*` |
| 3 | Astra M2b：D6 の「6 ms 先まで予約」と「burst の間で gain を変える」は両立しない（前の予約が終わるまで更新は拒まれる） | **採る**．D6 は一つずつ予約し，前の burst の終わりを過ぎてから gain を変えて次を予約する．更新の拒否が 0 件であることも assert．`fold` は既存 T1（600 burst，burst ごとに gain）を遅延つきで流して見る | VERIFIED：`handle_update` は stream の `record.until()` を渡して staging が busy を拒む（`M/lib.rs:2591-2596`，`R/staging.rs:1696-1700,2523-2525`，RM-21 `design/07-radio-model.md:271`）．T1 は `MT/mock_channel/segments.rs:1103-1139` | T `s1a_d5_*`，`s1a_d6_*` |
| 4 | Astra M3：pin との差分だけでは，捨てる瞬間が未読の区間に入る保証がなく，`retire`／`fold`／floor の読み違えを識別できない | **採る**．新しい `s1a_d5b_*`：ideal，送信 37，受信 5 で，宣言値（0）なら捨て，適用値なら残す瞬間を三つ（marker の末尾＝`retire`，gain の変わり目＝`fold`，受信の floor）組み，その round の保持数と timeline の変化の数，その後の受信の bit を assert．mutation は読む所ごとに一行（`path_delay_samples` → `0`）で，この test が殺す | VERIFIED 読む所：`M/channel.rs:125`（fold），`:147`（retire），`:223`（radiated），`M/lib.rs:822`（受信の antenna），`:2737`（受信の floor）．Outcome に `kept` と `changes` がある（`segments.rs:12-21`） | T `s1a_d5b_*`，§5 S1A-17〜19 |
| 5 | Astra M4a：設計は tune 後の周波数を 1 Hz の格子で比べる．v1 は生の f64 の一致 | **採る**．問いの周波数と表の `frequency_hz` を `f64::round` で整数 Hz にしてから比べ，補間も整数 Hz の上で．表の二点が丸めて同じなら重複で拒む | 設計 §10（`36-sim-impairments.md:489`）．ideal の周波数は連続（`R/channels.rs:874`） | B §1 (A) 4，T `ch_13_lookup_*` |
| 6 | Astra M4b ≈ Neon m2b：R1 は短い弧と分類を実装の式で写すだけ．手計算の例がない．±180° と範囲外の角度 | **採る**．手計算の表（周波数の端数，両軸の中間，片軸の外，差ちょうど 180°，−540°，一軸一点）を足す．R1 の乱数は残す（探索と分類の構造が独立） | — | T `ch_13_lookup_by_hand`，`ch_13_lookup_against_a_reference` |
| 7 | Astra M4c：設計は遅延を「stream ごとに数える」，v1 は channel ごと | **採る（読み）**．表は channel ごと（Q9），引くのは prepare で一度（RM-21 で rate と所属は Run の間変わらない）．宣言値に戻った **行一つにつき** `impairment_outside` 一つ．一つの stream の二 channel が両方戻れば 2．設計 §10 の「stream ごと」は「burst ごとでなく stream の rate で一度引く」の意と読む | VERIFIED：rate と所属の変更は Kernel が拒む（RM-21 `design/07-radio-model.md:271`），送信の rate は Run の間固定（`M/lib.rs:2866` の注） | B §1 (B)，T `s1a_w1_*` |
| 8 | Astra M5：論理 channel と fragment の配線を識別する test がない | **採る**．`s1a_w1_*` 一つ：ideal の `a`（c1 だけを stream に．block の位置 0 が論理 1）と `b` に別の係数と遅延．受信の値，行の `channel`，`Recorder` の `Place` を照らす．送信の二 stream が違う rate の場合も行で | VERIFIED 位置と論理番号は別（`M/lib.rs:818-833`），fragment と instance id は別（`MT/mock_channel.rs:193-201,263-266`） | T `s1a_w1_*` |
| 9 | Astra M6a：複素の乗算は可換なので段の逆順を検出できない | **採る**．test の段 `Add`（定数を足す）と `gain_table` の二段で順を見る | — | T `s1a_g1_g2_*` |
| 10 | Astra M6b：`Memory1` は begin で状態を 0 にするので instance の使い回しも通る | **採る**．`Recorder` は `make` ごとの番号を持つ．送信は burst ごとに別の番号，受信は Run の間一つ．`Memory1` は begin で 0 にしない（送信で前の寄与がなければ新しい instance） | — | T `s1a_b1_*`，`s1a_b4_*` |
| 11 | Astra M6c ≈ Neon m2a：R4 は header から Why を作るので，header と begin を一緒に誤る fault 処理を逃す．同じ gap で Overrun の後に Gap．再開後の `Begin` の周波数・gain・rate | **採る**．B4 の固定の場面は **入力（fault の予定と Action）から** 期待の列を直接書く（Overrun＋Gap の同じ gap → Overrun，head，discard の後の値と begin の数）．`Begin.{frequency_hz, gain_db, rate}` を retune の後の `start_rx` で．乱数の R4 は残す（seed 数は減らす） | VERIFIED 同じ gap の二つの fault は flags を OR で重ねる（`M/lib.rs:964-969`） | T `s1a_b4_*` |
| 12 | Astra M6（SE-6）：段の乱数の stream を一例 pin | **採る**．`Recorder` が最初の乱数を記録し，`SimRng::new(seed, "sim.stage/radio/tx/0/0")` の最初と等しい | 設計 §7.3 | T `s1a_b3_*` |
| 13 | Astra M6d ≈ Neon m2c：中間の段の NaN，f64 で有限でも f32 で無限，head の中の異常，repeat の warm-up の中の異常 | **採る**．一つの表の test にまとめる．どれも MR-44 で，名指す段は最初に有限でなくなった段（f32 では最後の段） | — | T `s1a_b5_a_non_finite_output_fails_the_step` |
| 14 | Astra M6e：送信は予約の直後，開始の前に段が呼ばれたことを見る | **採る**．`Recorder` を予約の round の直後に読む（G4 をここへ統合） | — | T `s1a_b3_*` |
| 15 | Astra M7a：S1a-1 で公開の reader・schema・check が入り，S1a-3 まで効かない鍵を受ける | **退ける**．sub-step は `work/<step>` の局所 commit で push しない．S1a は一度に squash して着地する（AGENTS §9 step 5，step 8）．利用者に「書いても効かない」期間は生じない．順（純関数 → 遅延 → 段）は依存の順で，各段の review の単位を小さく保つ | AGENTS.md §9 step 5 | — |
| 16 | Astra M7b：MR-32／35 の段の文が実装より先に入る | **採る**．S1a-2 は遅延の文だけ．段の文（MR-32 の `D(Q(x))` の後，MR-35 の gain の後，MR-36）は S1a-3 | — | B §8，§9 |
| 17 | Astra M7c：各段で既存の regression．P1 は同じ build の比較で event を見ない．既存の golden を使う | **採る**．各 sub-step の終わりに `mock_channel`，`mock_radio`，`sim_vocabulary`，`sim_channel` を流す．P1 は既存の golden（環境なしの bit が変わらない）＋`{"radio": {}}` と恒等の表の比較で event も見る | VERIFIED golden：`MT/mock_channel/segments.rs:1-5,1059-1060` | B §8，T `s1a_p1_*` |
| 18 | Astra m8a：「Mock がいなければ誰も読まない」は validate に当てはまらない | **採る**．validate の CH-13 は Mock の有無によらず走る（server は `sim` の check を登録：`crates/ezsdr-server/src/catalogue.rs:82`，Kernel は validate で check を回す：`K/plan/validation.rs:41`）．正しい文書が適用されない場合と，誤った文書を拒む場合を分けて書く | VERIFIED | B §4，§9 KL-20 |
| 19 | Astra m8b：D4 は直接 `prepare` を呼ぶ．Spec の validate も一例 | **退ける**．`coerce` の署名は環境を持たない（`K/module_api.rs:1268`）．validate と prepare（`M/lib.rs:2830`）は同じ `coerce` を呼ぶので，validate の test は D4 と同じ判定を見るだけ | VERIFIED | — |
| 20 | Astra m8c ≈ Neon M2c：`db=0, deg=0` で符号つきの 0 が bit で恒等にならない | **一部採る**．f64 の bit の恒等を主張しない．assert は値の `==` と wire の code の一致に定める（`quantize(-0.0) == quantize(0.0)`：`crates/ezsdr-hostmem/src/lib.rs:86-94`）．Neon の「恒等係数なら素通しの分岐」は足さない（code が一つ増え，観測できる差がない） | VERIFIED quantize | B §1 (A) 5，T `ch_13_a_gain_table_*`，`s1a_p1_*` |
| 21 | Astra m8d：mutation の数が brief（約 26）と test plan（33 行）で違う | **採る**．数は test plan §5 の一か所（v2 で 30 行）．brief は参照だけ | — | B §8 |
| 22 | Astra m8e：mutant の実証は `remote_mutate.py` だけ | **採る**．「`/tmp` の写しで確かめる」と「素朴な実装を一度見せる」を消す．failing-first は今の code で test が落ちることで示す（D4 も今の code で行がなく落ちる） | AGENTS.md 安全の核，§7 | B §8，T §3 |
| 23 | Neon M1：`with_stages` の test の段（任意の param）と `gain_table` の厳しい型の関係が未定義．配列が struct として読まれる | **採る**．`stages[i]` は object で文字列の `model` を持つ．`gain_table` は `deny_unknown_fields` の型で読む．表にあるほかの model は `{model, params: Value}` のまま `make` に渡す（`hash` の照合は U）．各階層（radio，向き，channel，`stages[i]`，`points[j]`）で `is_object()` | VERIFIED serde は struct を配列からも読む：`S/channel.rs:69-71` の注と照合 | B §1 (A) 1〜2，T `ch_13_reader_*` |
| 24 | Neon M2a：`frequency_hz` と `deg` に範囲がなく，`v1 − v0` が無限になって NaN | **一部採る**．危険は採り，範囲（owner が決める上限）は足さずに算術で閉じる．`deg` は各値を先に `[−180, 180)` に畳んでから差を取る（差は ±360 未満）．`linear` の `t` は問いを格子の端に抑えてから計算し，`frequency_hz` の差は丸めた後の整数 Hz で ≥ 1，問いの周波数はどの profile でも 0〜10^12（`R/channels.rs:874`）なので `t` は有限．新しい拒否も上限も作らない | VERIFIED ideal の範囲 | B §1 (A) 4 |
| 25 | Neon M2b：格子の `-0.0` と `+0.0` が重複の照合をすり抜け `0/0` | **採る**．重複は丸めた後の整数 Hz と `gain_db` の `==` で照らす（`-0.0 == 0.0`．`to_bits` や `total_cmp` は使わない） | — | B §1 (A) 2，T `ch_13_reader_refuses` |
| 26 | Neon M3：既存の mutation の anchor を見落とした | **採る**．変える関数の中の既存の anchor は 40 を越える（N55A-62，N74S5-TXCNT-HELD，P1400，N74S5-RXQ-F64，S4A-57 のほか，`stop_at`，`stop`，`prepare` の行）．brief §2 に関数ごとの一覧を置き，どれも文字どおり一度だけ残す．`publish_rx` は道を二つにしない（段のない channel も同じ二つの loop を通る：anchor が二度現れない） | VERIFIED：`mutations.json` を空白を潰して `M/lib.rs` と照合した（触る範囲に 80 件．うち変える行の近くを §2 に列挙） | B §2 #5，#7，#11，#12，#17 |
| 27 | Neon M4a，M4c，m1：D5 は遅延が効かなくても通る．規模の肥大．prepare の検査を `medium.join` の前に | **採る**．D5 に「最初に聞こえる sample が 37＋5 だけ遅れる」を直接 assert．driver は s1，s3，s4a，s13，T1 に絞る．S59 の乱数の生成器を消す．`sim.radios` の検査（reader，`sim.channel`，layout，`make`）は `medium.join`（`M/lib.rs:2957`）と section の書き換えの前．Neon の「3 MS/s の小さな loopback」は退ける（D1〜D3 と s13 が rate の鍵を見る） | VERIFIED `M/lib.rs:2903-2962` | B §1 (D)，T §2.2，§2.3，§7 |

## 規模（Astra，Neon とも肥大を指摘）

test は二種類に絞った：§18 末尾から回されたもの（44／45 の制約，測っていない rate，送受の rate 違い，parity，Manifest の行，遅延 −1 と 65 536，`i144_*` を適用値で，§59）と，故障の場面を一つずつ捕まえるもの．削った・まとめたもの（T §7 に一覧）：S59 の乱数の生成器，D5 の driver s4b・s8a・s8b，`s1a_d4b`（D4 へ），`s1a_g4`（B3 へ），`s1a_delay_rows_*`（W1 へ），`ch_07_has_joined`（D10 が見る），`ch_13_rate_key_*` と `ch_13_delay_resolution`（一つへ），D6 の seed 300 → 100，B4 の乱数の seed 200 → 100．足したもの：B5 の後始末（受信・送信・Kernel 経由），D5b，W1，lookup の手計算．見込み：test 約 1 000 → 約 850 行，production 約 800 → 約 840 行（印と後始末）．

## 残る不確かさ

- §8.7 の「印が立っていれば … 誤りを返す」を「最初の失敗が起きた呼び出しだけが返す」と読んだ．C も同じ読みで揃える（`step` で落ちた後の `stop(Abort)` は `Ok`）．逆に読めば abort の後始末に毎回 CleanupFailure が一つ増える．
- 送信の段を拒否の判定の後半（`switch`，`unplaced`，`accept`）の前に掛けるので，重なりや受けられない switch で拒否される burst にも段を一度掛ける（数えない，出力は捨てる）．その段が有限でない値を出せば，拒否でなく Run の失敗になる．壊れた段で止まるのは同じなので受けた．overflow と同期の拒否には段を掛けない（再確認 R3）．
- ~~送信の段の乱数は burst ごとに同じ列から始まる~~ → 下の orchestrator の決定で閉じた（名に burst の origin）．

## orchestrator の決定（v2 の後）
- 送信の段の乱数（Opus が返した設計の問い）：**origin は送信だけに付ける**．送信は `sim.stage/<radio>/tx/<c>/<i>/<origin>` で，`<origin>` は burst の最初の sample の送信 stream の label（`handle_tx_burst` の `start`．clock の `origin` ではない）．burst ごとに違う列になり，他の burst の拒否や取消（順番の数）に依らない（設計 §7.2「状態も乱数も burst の中だけ」と揃う）．**受信は今の名のまま** `sim.stage/<radio>/rx/<c>/<i>`：instance は Run の間一つで，乱数は `make` のとき一度だけ渡す（`Begin` に乱数を足さない．`S/stage.rs` の形は変わらない）．設計 36 §7.3 の文は S1a の着地で直す（再確認 R1）．

## 再確認（v2 → v3）

再確認：`recheck-opus.md`（Opus，FAIL：Major 1〜3，Minor 4〜7），`recheck-neon-full.md`（Neon，FAIL：M1〜M4，m1〜m2）．これで再確認は終わり（AGENTS §9 step 3）．残りは失敗を先に示す test と sub-step の review で確かめる．行番号は `aa923cc9`．書いた人：Opus（読むだけ），2026-12-19．
**数**：重なりをまとめて 11 行．**採る 9，一部採る 2，退ける 0**．

| # | 指摘 | 処分 | 理由と根拠（VERIFIED は読んだ） | 直した所 |
|---|---|---|---|---|
| R1 | **Opus Major 1 ≈ Neon M4**：orchestrator の乱数の名の決定が v2 にない．受信に origin を付けるには `Begin` か instance の形が変わる．送信の `<origin>` は clock の origin と紛れる | **採る**（orchestrator の決定）．送信だけ `sim.stage/<radio>/tx/<c>/<i>/<origin>`，`<origin>` は burst の最初の sample の label（`handle_tx_burst` の `start`．switch は予見した境．clock の `origin` ではない）．受信は今の名のまま．`S/stage.rs` の形は変わらないので S1a-1 に影響しない | VERIFIED：送信は burst ごとに `make`，`start` は (a) の時点で決まっている（switch は `debug_assert_eq!(start, accepted.boundary)`：`M/lib.rs:2343,2356`）．受信の乱数は `make` で一度（B §1 (A) 6） | B §1 (C) 送信・受信，§3 B3，§9 SE-6．T `s1a_b3_*`（二つの burst の乱数，間の拒否で変わらない），D 末尾の決定 |
| R2 | **Opus Major 2 ≈ Neon M1**：印の後も `advance` が受信の候補（fault，`RxBegin`，Tune）を処理する．`stop` の `advance(now)` の誤りは `other?` で `stop_at` を飛ばす | **採る**．`advance` は印が立てば受信の候補を積まない（候補を積む二つの `if self.started {` に `&& !self.user_code_failed`）．`stop` は印が立っていれば `advance(now)` の誤りを覚えて `stop_at` まで進み，その後で返す（F26，P565 は文字どおり）．**一部の期待は直した**：Opus の「失敗した segment の終わりは失敗した block の最初の sample」は，次の `start_rx` が先にある場面では成り立たない．`advance` の末尾の `rx_settle`（`:2697-2699`）が line の cut（次の segment の origin）で閉じるので，guard の有無によらず `ended_at` はその cut．guard で変わるのは，新しい segment が始まらない（`rx_stops_applied` がもう一つ増えない，clock を宣言しない）ことと，fault が適用されない（`applied: false, lost: 0`）こと．T (5) はこれを assert し，MR-44 に「`ended_at` は line の cut，そこまでの欠けは Run の失敗が告げる」と書く．Neon の「印が立てば `advance(now)` を丸ごと飛ばす」は採らない（送信の held burst は利用者の code を呼ばず，今どおり開いてよい．変えるのは受信の候補だけ） | VERIFIED：`advance` の候補（`:2607-2625`），emit の後の処理（`:2642-2689`），末尾の `rx_settle`（`:2690-2700`），`rx_begin` → `rx_finish`（`:1753-1754`），`rx_runs` が cut のある segment を false にし abort の End は `Some(0)`（`:905-911,1577-1585`），`apply_rx_fault`（`:929-976`），`record_pending_faults`（`:994-1001`），`stop` の `other?`（`:3131-3137`）．`ended_at` が line の cut になるのは INFERRED（読み）で，T (5) が確かめる | B §1 (C)「`advance`」「`stop`」「失敗した segment の終わり」，§2 #12，#17，§3 B5，§9 MR-44．T `s1a_b5b_*` (5)，(6)，§5 S1A-31，S1A-32 |
| R3 | **Opus Major 3 ≈ Neon M2**：送信の段の位置が §1 (C) と §2 #11 で食い違う．overflow の burst では `Begin.at` を作れない．switch の段の失敗と拒否される burst の段の呼び出しに test がない | **採る**．連鎖を (a) overflow と同期（純粋），(b) (a) が拒まなければ段，(c) `switch`／`unplaced`／`accept` に分ける．N74S5-TXCNT-EARLY，N95-07・08，N95-13，N47S5-116 の anchor は文字どおり一度．test：同期前の burst の `Bad(nan)` は MR-16 の拒否で段は 0 回，switch の `Bad(nan)` は `switches` が空，重なりと受けられない switch は段が一度呼ばれ数えない．**Neon の「`unplaced` の後に掛ける」は採らない**：`accept` の重なりは判定と予約が一つの呼び出しなので，拒否される burst に段が掛かるのは避けられない．`unplaced` を (a) へ移すと，`SendAsap` の switch で `unplaced` が立つ場合（`:2319-2323` は `switch` を見ない）に連鎖の順が変わる | VERIFIED `M/lib.rs:2349-2382`，anchor は `mutations.json` を空白を潰して照合（2349，2361，2382，2393） | B §1 (C) 送信，§2 #11，§3 B3，B5，§5．T `s1a_b3_*`，`s1a_b5_*`，§5 S1A-33 |
| R4 | **Neon M3**：S1a-2 の `s1a_w1` が段（`gain_table`）を見るので S1a-2 が green にならない | **採る**．`s1a_w1` は S1a-2 で遅延と行だけ．段と `Recorder` の `Place` は S1a-3 の新 `s1a_w1b` | B §8 | B §8，T §2.2 `s1a_w1_*`，§2.3 `s1a_w1b_*` |
| R5 | Opus Minor 4：orderly の Stop の最後の publish で落ちると `ended_at` は Stop の cut で最後の block が欠ける．誤りを返す位置 | **採る**．MR-44 と T (2)，(3) に「`ended_at` は Stop の cut，欠けは CleanupFailure（(2) は `step` の MR-44）が告げる」．誤りは `stop_at` の最後（release と，abort の `started = false` か orderly の drain の wakeup の後）で返す | VERIFIED End は `delivered: None` で emit の前に予約（`:1577-1601`），末尾（`:1607-1619`） | B §1 (C)，T `s1a_b5b_*` (2)，(3) |
| R6 | Opus Minor 5：`s1a_b5c` は送信だけを Kernel に通す．後始末の再入は受信 | **採る**．新しい rig は作らず，組み込みの `gain_table` +400 dB を受信に 17 段（1e20 の 17 乗で f64 を越える）．`with_stages` の段を Kernel に通す口は U なので，`Bad` と panic の Kernel の道は T §7 に gap として書く | f32 の無限は飽和（MR-36）なので，受信を落とすには f64 を溢れさせる | T `s1a_b5c_*`（名を `…_a_non_finite_stage_fails_the_run` に），§7 |
| R7 | Opus Minor 6：送信の失敗の後の `stop(Abort)` は受信の段を呼ぶ（§8.7 と字面がずれる） | **採る**．印を radio に一つ（`user_code_failed`）にし，送信の段の前でも立てる（S2 の `field` の失敗も同じ印に載る）．`rx_failed` の名はやめる | 設計 §8.7「止まった radio は利用者の code を二度と呼ばない」 | B §1 (C)，§2 #10，§5．T `s1a_b5_*`（送信の失敗の後），§5 S1A-29，S1A-34 |
| R8 | Opus Minor 7：受けられない switch を数えず出力も残らない行 | **採る**（段は一度呼ばれる） | `receive_switch` の Err は (c)：`:2354-2363` | T `s1a_b3_*` |
| R9 | Neon m1：`s1a_b5b` の最初の block と後の block（`rx_settle` の枝が違う），二 stream の orderly | **採る**．(1) を `call: 2`（行が閉じる），(1') `call: 1`（行なし，clock は origin で終わる），(3) を受信 stream 二つ（stream 1 の段は呼ばれない．印は radio に一つ） | VERIFIED `rx_settle` の `None` の枝（`:1667-1681`），行は最初の成功した publish で入る（`:780-785`） | T `s1a_b5b_*` |
| R10 | Neon m2a：D#4 の参照が S1A-12〜16 | **採る**（S1A-17〜19 に） | T §5 | D #4 |
| R11 | Neon m2b：±1e308 Hz に広がる表で `x1 − x0` が無限，`t` が 0 か NaN | **一部採る**．範囲の拒否は足さず，`t` を常に半分で引く（`(x/2 − x0/2)/(x1/2 − x0/2)`．2 の冪で割っても丸めは変わらないので普通の表では bit で同じ）．Neon の「有限でないときだけ半分」は分岐が増えるので採らない．手計算の (9) が見る | — | B §1 (A) 4，T `ch_13_lookup_by_hand` (9) |

**sub-step の green（v3）**：S1a-1 は R1 で形が変わらず green（`se_01` の数と `se_12` の schema だけが既存で変わる）．S1a-2 は R4 で green（段を見る test がない．`mock_radio.rs:755` の section の名は T §2.2 で直す）．S1a-3 は R2，R3，R7 の修正を入れて既存の regression と anchor の規則の下で green にできる（変える関数の anchor は B §2 #11，#12，#17．`rules.py --base` で一度だけを確かめる）．
**sub-step review で確かめる所**：R2 の `ended_at` の読み（T (5)），`stop` の誤りの腕が DeviceLost の道（MR-20，`mr_20_*`）を変えないこと，(a)〜(c) の分割の後も N74S5-TXCNT-EARLY の mutant が殺されること．

## owner の決定（2026-12-19）
- Q1 Mock の遅延の行：**(a) 新しい section `ezsdr.radio.mock.delays`**，`[{direction: "rx"|"tx", channel, rate_hz, declared, applied, source: "measured"|"declared"}]`，構築時から空，channel mode の prepare で stream を持つ channel ごとに一行（`sim.radios` を書かない Run でも）．MR-27 の section は九つから十に．

# 実装の review の処分（S1a-1〜3 と step-end code review）

書いた人：orchestrator（Opus 5.5），2026-12-20．行番号は `work/s1a` の各 commit．生の review は `~/.cache/ezsdr-fixes/s1a/`．

## sub-step review

| 段 | review | 結果 | 処分 |
|---|---|---|---|
| S1a-1 `8953edcf` | Opus，Neon | 二人とも FAIL：schema の `oneOf` が正しい `gain_table` を拒む（Opus M1 = Neon M1），`se_01` が `sim.radios` の登録を見ない（Neon M2） | 採る．DeepSeek が直し，Neon の再確認 PASS with minors．orchestrator が `jsonschema` で正の例と負の例（`gain_table`＋`hash`，`lookup: cubic`）を確かめた |
| S1a-2 `211926a9` | Opus，Neon | 二人とも PASS with minors | minor (a)〜(e) は S1a-3 に入れた |
| S1a-3 `4d32ecd4` | Opus，Neon | 二人とも FAIL：`s1a_b5b` (5) と `s1a_b5` (6) が空振り（fault の `at_ns` は Run の始めから数え，stop の前に届かない．遠隔で S1A-31，S1A-34 が生き残り 1142/1144），MR-44 の文の誤り | 採る．Sonnet が直し（fault を 50 ms に），再確認 Opus・Neon とも PASS with minors．minor も入れて S1A-25〜34 は 10/10，impact 1144/1144 |

## step-end code review（Astra，Neon）と二度の再確認

| # | 指摘 | 出所 | 処分 | 理由と直した所 |
|---|---|---|---|---|
| C1 | 失敗の印 `user_code_failed` を後の成功した送信の段が下ろす．test `b5` が `calls == 2` でそれを固定 | Astra M1 = Neon M1 | 採る | 印が立てば `step` は新しい Action を `MR-44: a stage failed earlier in this Run; the radio takes no more Actions` で拒み，段を呼ばない．下ろすのは `cleanup` だけ．`advance` は動かす（held の送信と Stop の後始末）．test は `calls == 1` と新しい Action の拒否．S1A-35 |
| C2 | `switch_boundary(...).unwrap_or(start)` が `TimeOverflow` を捨て，段の失敗が overflow の拒否より先に出る | Astra M2 | 採る | overflow は段の前の前半の拒否へ．後半の腕は `unreachable!`（preview と booking は同じ関数を同じ入力で呼ぶ．Opus の再確認 2 が残すことを推し，Neon の「害のない拒否に戻す」は退けた：死んだ腕は試せない．Provider の panic は KC-30 で分類される）．既存 N95-13 の anchor を前半へ移し，同じ mutant の S1A-37 は消した |
| C3 | Stop の中の段の panic で `rx_finish`，`release(Never)`，drain の予約が飛ぶ | Astra M3 | 採る | `stop` の `advance` と orderly の `emit_rx_until` を `catch_unwind` で包み，後始末の後に `resume_unwind`．再確認 1（Opus m2）：Mock 自身の panic まで抱える → 呼ぶ前の印 `was_failed` を見て，この呼び出しで印が立った段の panic だけ抱え，ほかはすぐ出す．誤りを返す前に抱えた panic を出す．S1A-38，S1A-44．Mock 自身の panic を外から起こす rig はないので，その枝は test でなく読んで確かめた |
| C4 | `nearest` が範囲外で端でない点を返す（小さい gain 軸） | Astra M4 | 採る | `bracket()`（`partition_point`）を `linear` と共有，範囲外と一致を先に返す．再確認 1（Opus m1 = Neon M1）：片側だけ溢れると半分の距離と比べて端を誤る → 再確認 2（Opus m1）で半分にする枝ごと消した（溢れる側は常に遠い側で，無限大との比較は正しい）．S1A-39（範囲外の返り値へ移した），手計算の test |
| C5 | `linear` の半分にする式が subnormal の軸で壊れる | Astra m5 | 採る | 差が有限なら素直に引き，溢れたときだけ半分 |
| C6 | 失敗した受信の始まりで数えた lookup が Manifest から消える | Astra m6 | 採る | Err を返す前に `add_stat`．S1A-43 |
| C7 | MR-44 の終わりの記録の説明が Kernel と食い違う | Astra m7 | 一部採る | Stop の末尾の失敗は `Failed` でなく cleanup failure，と書いた |
| C8 | test plan の項目が欠ける・弱い（R4 乱数，Memory1 の連続，`b5b` (6) Abort，`s1a_s59`） | Astra m8 = Neon M3 | 採る | 足した．R4 は 60 seed（100 seed で約 28 s），床は計画の 100 seed の値に比例（15/15/30），最初の block の前の fault の床 5（再確認 1 Opus m4，再確認 2 Neon m3 で 2 ms 前に絞った） |
| C9 | 送信の burst ごとに `gain_table` を JSON から読み直し，重複検査が O(N²) | Astra m9 = Neon M2 | 採る | `stage::from_gain_table(Arc<GainTable>)`，検査は `GainTable::new` の一か所，重複検査は O(N log N) |
| C10 | KL と拒否の文の条件があいまい | Astra m10，Neon m1 | 一部採る | KL-20 を二つの場合に分けた（再確認 1 Neon m1 で文を直した）．KL-16／KL-61 と `1.5 is not in 0 ..= 65535` の文は着地で owner が見る |
| C11 | `lookup` の NaN が届かない panic | Neon m2 | 採る | 有限でない入力で panic すると doc に書き，test |
| C12 | memory の和の飽和，受信の真ん中の段の test，CH-7 の *Test* 行 | Neon m3 | 採る | |
| C13 | mutation の行 S1A-36（届かない guard），S1A-39（等価） | 再確認 1 Opus M1 = Neon M2/M3 | 採る | S1A-36 は消して guard を `debug_assert`，S1A-39 は移した．生産 code の欠陥ではない |
| C14 | 既存の行 N95-13 が生き残る（遠隔，1196/1199） | orchestrator（mutation） | 採る | C2 で後半の腕が届かなくなった．anchor を前半へ |

**数**：step-end review は Astra（Major 4，Minor 6），Neon（Major 3，minor 3）．重なりをまとめて 12 行，採る 10，一部採る 2，退ける 0．再確認 1：Opus・Neon とも FAIL（生産 code は `nearest` の片側の溢れだけ．ほかは mutation の行と文）．再確認 2：Opus・Neon とも PASS with minors．2 回続けて生産 code の Major で FAIL したことはない（2-FAIL の上限に当たらない）．

**mech**（`failure-mechanisms.md`）：C2 は `failure-collapsed-into-value`（溢れの誤りを `unwrap_or` で値に潰した），C1 も同じ（失敗の印を後の成功が上書きした）．どちらもその機構の答え（失敗を表せる型と一つの決め所）の局所の当てはめ：印は radio に一つ，下ろすのは cleanup だけ．C3 は Stop の後始末が panic の道で飛んだ：`stream-lifecycle-scattered` に近いが，後始末は一つの `stop_at` に集まっており，飛んだのは unwind の道だけなので数えない（mech: none — panic の道の後始末）．C4，C5 は数値の端（mech: none）．C8，C13，C14 は test と行（数えない）．

**手元の検証**：`cargo test --workspace` で 1 本 `vh_8_bounded_streams_and_channels_are_alike` が落ちた（C3 の Stop が UHD の fake に 0.5 µs 以内に届く前提が負荷で崩れ，1 sample ずれた）．単独では 10/10 通る．RX-1 の test で S1a は触れていない（gate で再び落ちれば別の issue）．もう一つ，implementer の `/tmp` の写しに `.cargo` が残り，target dir を共有して古い binary が "Fresh" と見なされ sim の 3 本が落ちた．`cargo clean` で消え，記憶に足した．
