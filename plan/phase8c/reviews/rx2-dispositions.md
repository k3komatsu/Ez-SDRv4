# RX-2 の plan review の処分（orchestrator，2026-12-21）

review：`rx2-plan-astra.md`（Astra medium：FAIL，Blocking 2，Major 8，Minor 2），`rx2-plan-neon.md`（Neon：FAIL，Blocking 3，Major 3，Minor 2）．step 0 に戻すものはない（どちらも brief と test plan の直しで足りると読む）．

| 指摘 | 処分 |
|---|---|
| Astra B1（Run の終わりの publish が Q5′ と衝突） | 採る．P は終わりの処理に入る前の実績で固定（Q5′，設計 :176，:308-309，:494，:498）．期限の直前，同じ tick で未 step，同じ tick で step 済みを分けて T39/T45/T50 と model を直す |
| Astra B2＝Neon B2（readout の消去で予約の順と掃除の床を失う） | 採る．stream ごとの `last_readout_end`，radio の `readout_free_at`（または後続の ready へ畳み込む），完了済みの識別，未実体化の unlinked stream を列に入れない（MR-39）．完了直後 `end+1 tick` の予約，prune の前後，先行の unlinked，予約の順と stream 番号が逆の case |
| Neon B1＝Astra M2（`k_f = n−1` の overrun で B＝n，二発目の overrun） | 採る．overrun は満杯の分岐に入れない（最後の word を落とす）．0 words，満杯，途中を別に書き，空区間の長さは 0．二発目以降は `applied: false, lost: 0`．T18–20/T40 に `k_f = 0,1,2,n−1` と `A=100,B=78,c=1000` |
| Neon B3（`MockRadio::line()` と `Profile` が変更表にない．host の call と allowance が受信 Replay の timeline に漏れる） | 採る．`rx_replay` では `call: 0, allowance: 0`．D＝2040 で Stop-before-origin → 次の start の test |
| Astra M1（block ごとの parity：Mock の最初の block が実機より早い） | 採る．**RX-2 で §6.5 の刻みを決める**（RX-4 に送らない）：block j の Mock の時刻が，chunk を読み終えてから block を出す実機の時刻を全 prefix で下回らない規則を書き，test にする．port の数で chunk を縮める条件も．Q-C の値はこの規則の上で計算し直す |
| Neon M3（`C_r` 12 ms は 2 port の最悪 chunk 12.34 ms に足りない．R9 の掃除．S32） | 採る．値は Astra M1 の規則で計算し直す（Neon の 15 ms は候補の一つ）．overrun の後の掃除は RX-2 では `w_r` のまま `shortcut:` と RX-4 の確認に固定（測るまで）．S32 は MR-44 どおり Orderly は `RX_UNREAD`，Abort は出さない，を brief で固定 |
| Astra M3（overrun の後の lifecycle と fault の先） | 採る．録音の停止位置と論理の cut を分け，二度目の overrun，sequence error，別の stream の fault，Stop，End の順を固定．T43 |
| Astra M4（reference model の入力型，private な `line()`，Manifest の欄） | 採る．Replay 専用の入力型，integration test は公開の観測だけ，内部 item は unit test |
| Astra M5（rig が期限・gap・終わりを観測しきれない） | 採る．各 step の root tick と Delivery を記録，Result を返す helper，T32/T35 の直し |
| Astra M6（S20 と多 channel の配達） | 採る．port 別の words から B と両 view と tail，2 ch で 8 byte/sample，奇数 Stop |
| Astra M7＝Neon M2（sub-step の green） | 採る．既存 test（`channels.rs:244`，`radio_model.rs` の鍵と kind の表，`lib.rs:895-907` の parser test，`channels.rs:516` の envelope）を 2a に．RefLine と T24 の入力を 2b に．2c と 2d を一つにするか 2d まで construction を閉じる |
| Astra M8（拒否と既存 spec の例外，staged の値） | 採る．RX-5 までの制約と staged の値の扱いを KL に，拒否の後の正常な start の test，RM-17/MR-22/MR-12 の適用範囲．拒否の文と event の severity は着地で owner |
| Neon M1（0 block の完了，block 0 から `Full`） | 採る |
| Astra m1（mutation 行が殺せない），m2（VERIFIED の範囲） | 採る |
| Neon m1（R1p の log と RM-39 に反する「2 台 4 port」），m2（rollback と cleanup の初期化，schema の再生成なし，奇数 c の Stop） | 採る（R1p の log は bench の directory にある：`~/.cache/ezsdr-bench/2026-12-21-rx0/R1p-*`） |
| Q-C（読み出しの値） | 規則（Astra M1）の上で計算し直し，推す値と退けた案を owner の問いとして書き直す．総時間の検算（Astra：400 MB/s＋12 ms は 42/42，800 MB/s＋5 ms は 19/42）は根拠に使える |

## 狭い再確認の処分（orchestrator，2026-12-21）
re-check：`rx2-recheck-opus.md`（Opus：FAIL 狭い，Major 2，Minor 7），`rx2-recheck-neon.md`（Neon：FAIL，Major 2，Minor 4）．二人の Major は同じ二つ．前回の Blocking と Major は全部直ったと二人とも確かめた．§9 step 3 の再確認は一回まで：残りは brief と test plan に入れ，2a〜2c の failing-first の test と sub-step review で閉じる（もう一度の再確認はしない）．

| 指摘 | 処分 |
|---|---|
| M-1＝Neon M1（fault は stream を名指せない．止まって cut を待つ stream に二発目が当たる） | 採る．**orchestrator の決定**：受信 Replay で MR-21 が選ぶのは「録り中（`rx_runs` が真で `recorded_to` が無い）の一番小さい番号の stream」．録りの止まった stream は溢れようがないので MR-21 の「走っている stream」の意図に合う．録り中が無ければ当たらない（`applied: false`）．`ReplaySequence.faults` から stream を外し RefReplay が同じ規則を自分で書く．s0 が overrun で止まった後 s1 が録り中の二発目の test．MR-46 か MR-21 の一文（着地で owner が文を見る） |
| M-2＝Neon M2（列の (3) が `find` で一つ） | 採る．filter で全部．一つの stream に三つの予約の test，coverage ≥ 10 |
| Opus m-1〜m-7，Neon m1〜m4 | 採る．m-6/m4（退けた 800 MB/s の案）は公平な形（800 MB/s，4 MiB，12 ms）に書き直し，退ける理由は (ii) の余裕 0.04 % と host の受信（KL-5）．m-7：Q-C の問いの文に「この値を採ると設計 §6.5 の刻みの規則が変わる」を明記 |
- Q-C（owner 2026-12-21）：推す値と §6.5 の新しい規則で ok．

## 2a の sub-step review（2026-12-21）
- Opus：PASS with minors（m1〜m5，nit）．Neon：PASS with minors（1〜4）．全部採り，DeepSeek が直した（`report-2a-fix.md`）．test plan §7 の「選択子の鍵の数の test」の行は古い（型 `[&str; 8]` が固定する）ので消す（orchestrator）．
- 直しの Neon 再確認：PASS with minors．Minor 一つ（RX2-3 の `new` を空にすると新しい `unreachable!` の panic で死に，「port 超過を拒否しない」意味を失う）→ orchestrator が `new` を `Err(replay::DramRefusal::PortsExceeded { .. }) => {}` に直した．RX2-3 は mutation を流し直す．

## 2b の sub-step review（2026-12-21）
- Opus：PASS with minors（Minor 8，2d への申し送り 2）．Neon：FAIL（Major 1：`replay(seed)` の窓の見積もりが lead と読み出しの待ちを見ず，fault と End が録りに当たらない．2 stream の続けての overrun がほぼ作られない．Minor 4）．全部採る．Neon Major 1 は Opus の 2d への申し送りと同じ所で，2b の中で直す（generator は 2b の物）．
- RX2-35 の二行目（上限だけ／Stop の満杯の分岐）は 2c の行として足す（Opus）．`n47s5_front_rehearsal_on_the_fake` の一度の失敗は 2b と無関係（host の遅れを外して作りどおりに落ちる test，並列の負荷）．
- Neon の「RX2-3 の anchor 破損」は誤り：`rules.py` 0 件，RX2-3 は 2a の流し直しで killed．
- 2b の直しの Neon 再確認：PASS with minors（Minor 3）．1（RM-17 の `device` の欠落）と 3（counter の閾値を mid_overrun ≥ 50，End の二つ ≥ 25 に）は orchestrator が直した．2（generator の `replay_layout` が device の Stop を一つの stream にしか当てない）は窓の見積もりが少しずれるだけで counter は足りているので **2d に送る**（層 2 で Mock と比べるとき，device の Stop は linked な全 stream を止める）．

## 2c の sub-step review（2026-12-21）
- Opus：FAIL（狭い．Major 1＝RX2-41 は mutate.py では timeout が ERROR）．Neon：FAIL（Blocking 1，Major 3，Minor 3）．mutation：1261/1263（N126-M12 compile error，RX2-41 test timeout）．
- **Neon B1 を採る（orchestrator が code で確かめた）**：`advance` の candidates は fault，RxBegin，tune，held burst だけで，cut と読み出しの due は入らない．だから一つの `advance(u)` が A の cut，A の読み出し，B の origin を跨ぐと，`deliver_readouts(tick)` は A の settle の前に空振りし，`emit_rx_until` が A を settle した直後に `rx_begin(B)` が `running` を B に替え，A の読み出しが B の code と組になる．Opus の「列は単調だから invariant が成り立つ」は時刻の話で，loop の順の話ではない．直し：各 candidate で先に `emit_rx_until`（settle），次に `deliver_readouts(tick)`，それから kind．`rx_begin` に `debug_assert!(readout.is_none())`，`deliver_readouts` に進んだかの `debug_assert`．一つの step が A→B と A→DeviceLost を跨ぐ test を足す（今の code で落ちることを示す）．
- Neon M1 を採る：`rx_replay_fault_tick` に DeviceLost も入れ，block の倍数でない時刻の device loss で `rx_record_samples` が block の区切りに依らないことを T42 で見る．
- RX2-41（両者）：Opus の案で anchor を移す（`rx_readout_due` で空の読み出しを `continue`），hang しない．N126-M12：`planned` が scope の外になった．同じ意味で付け直す．
- RX2-43／T29b（両者）：`cleanup` → 同じ Mock を `prepare` → `start` で残った `readout_free_at` が効かないことを見る T29b を作り，RX2-43 を戻す．start の rollback の初期化は死んだ code なので消す（Opus）．
- `stopping` を `cleanup` で戻す（両者）．`rx_readout_finish` の `running = None`（Neon m1）：`rx_finish` の comment と揃える．
- perf（Opus 4）：host の block では元の closure に戻す．fault の解決は block の loop の外で一度．
- test（Opus 5，Neon M3，m3）：T40 に recorder の段で `processed` が `k_f` で止まること，`k_f = 2`；T26 に jitter の profile；T34 は `Trace.begins` を `pub(super)` にして状態を持つ段で二つの segment と `begin`，RF 前段の `test.fe` も；T26／T30 に D = 2040（`w_r` 23.726 ms）と二つの view（`rx0_sc16`）；T34b で `RX_UNREAD` の `lost` と時刻；T25 の off での Stop，T53 の拒否の後の cold 変更と `COMMAND_REJECTED`．
- test の literal（Neon m2）：`C_r`／`U_r` は envelope か `x3xx::replay_rx_terms` から読む．
- 文（Opus 6，Neon m3）：MR-3 で Vocabulary の値を Mock だけの値と読める場所から出す，MR-46 を DA-1 に縮める，誤字．段の失敗で止まった録りの尾が報告されないことは comment に一行（Opus 7）．
- 直しの再確認：B1 は lifecycle の順なので Opus＋Neon．
- 2c の直し（Sonnet）：B1 は直す前の code で panic（`rx_replay.rs:50` の slice の範囲外）と A→DeviceLost の欠けを示し，順を直した．T29b／RX2-43：作れない（MR-7 は cleanup の後の二度目の prepare を拒む．orchestrator が `mock_radio.rs:945` で確かめた）．`cleanup` の `readout_free_at` の初期化は見えない守りとして残す．T40 の recorder の段と T34 の状態を持つ段は Sonnet に追加で頼んだ．

## 2c の直しの再確認（2026-12-21）
- Opus：FAIL（狭い，Blocking 1）．Neon：FAIL（Blocking 1）．同じ穴：`stop` は `stopping` を立ててから `advance(now)` を呼び，`deliver_readouts` は何もしないまま B の RxBegin が走る．A の読み出しが B と組になる（debug は assert で panic，release は A の `RX_UNREAD` と clock の終わりが消える）．
- **2-FAIL の上限（AGENTS §9）**：同じ仕組み（`mech:readout-shares-segment-slot`：読み出しが stream の `running` の code を参照し，次の segment の開始で上書きされる）で二度 FAIL．局所の guard（Opus 案：stopping の間は RxBegin を候補にしない）は重ねず，**責任を分ける**（orchestrator の決定）：
  - 読み出しは settle の時に segment の code と clock と区切りを自分で持つ（`running` から move）．stream は読み出しの列（到着順）を持ち，届けるのは先頭だけ．`running` と読み出しは独立．
  - `stop` の中で B が origin に達すれば B は始まり，録った分は B 自身の `RX_UNREAD` になる（装置は B を録る．届かないのは host への publish だけ：Q5′）．A の残りは A の `RX_UNREAD`．行は segment の順．
  - `rx_begin` の `debug_assert!(readout.is_none())` は外し，「列は到着順で，先頭だけが届く」の assert に替える．
  - test：A と B を予約し，A の読み出しの途中まで進め，`advance_auth(o_B + 1)` と `o_B + 500 µs` の後に `end_run(Orderly)` と `end_run(Abort)`：panic しない，Orderly は A と B の `RX_UNREAD` を segment の順に正しい `lost` と時刻で，Abort は何も出さない．今の code で落ちることを先に示す．
- 残りの Minor は全部採る：T34b の `lost` と時刻を厳密に（時刻は sample P，segment の clock），T34 を `test.memory5` と head が 2 になる奇数の D で（x3xx の rx で通らなければ言う），各 begin の `at` が segment の origin，mutation 行（`deliver_readouts` を emit の前に戻す行，`DeviceLost ||` を外す行，新しい列の行），MR-46 で消えた normative な三つ（`RX_UNREAD` は sample P，`RX_OVERFLOW` は sample B，fault の行の `lost` は n − B）を戻し `*Test:*` に新しい test，T30 に D=2040，`code_run` の死んだ分岐と `lib.rs:982` の古い comment．
- 次の再確認：Opus＋Neon．ここでまた production の FAIL なら owner に持っていく．
- 二度目の直しの再確認：Opus PASS with minors，Neon PASS with minors（production の Blocking なし．分けた作りは成り立つ）．Minor は全部採る：T34 の D=2001 は x3xx の格子にない（奇数は 1..=255）ので 2000 に丸められ，head 24 に持ち越しが隠れている．「段の記憶は segment ごとに作り直す」という comment と B が全部 0 の assert は誤り（`rx_code` は段を持ち越す）→ D=125（head 2）で B の [2,5) が 0 でない持ち越しを host と bit で比べる．両 test で各 begin の `at` を segment の origin と一致させる．`lib.rs:442` の古い comment，`with_readout` に `debug_assert!(aside.is_none())`，MR-46 の `*Test:*` に 3 本，T30 に D=2040 の case．直しの再確認は Neon だけ（test と文）．
- RX2-55（test の fixture `Memory5` を変える行）は orchestrator が消した：mutation の行は production の code を変えるもの．段の状態を持ち越さない Mock は instance を作り直すしかなく，それは instance の assert が見る．

## 2d：Mock と参照モデルの同時刻の食い違い（2026-12-21，orchestrator の決定．owner が覆せる．着地で見せる）
- 規則を一つにする：**stream が時刻 f に「録っている」のは，その segment の `o ≤ f < c` のとき**（半開区間．RM-25 の「segment の始まりは同じ時刻の fault より先」と同じ）．MR-21 の M-1（録っている stream のうち番号の小さいもの）はこの意味で読む．MR-21 か MR-46 に一文足す．
- seed 50102（fault が低い stream の segment の始まりと同時刻）：低い stream は f で録っている → fault は低い stream に当たる．Mock の `rx_replay_fault_tick` が同じ tick の RxBegin の前に予測して高い stream を切るのは Mock の誤り → Mock を直す．
- seed 74006（overrun と，cut がちょうどその時刻の Stop が同時刻）：cut の stream は f = c で録っていない → fault はもう一方の stream．Mock は正しく，参照モデルを直す．
- 二つの seed を除外せず，同時刻の場合を layer で数えて下限を assert する．KL の「同時刻は Mock の順で決まる」は消す（規則がある）．

## 2d の sub-step review（2026-12-21．Opus：FAIL〈M1 規則が RM-25 と矛盾，M2 二つの rate〉．Neon：FAIL〈M1 同じ，M2 行の重複，M3 層の比べ方〉）
- **前の orchestrator の決定「o ≤ f < c，受け取った順によらず」は前提が誤り**（RM-25，07:302：同じ時刻は受けた順，fault は Run の始まりに受けたもの．処分が引いた「segment の始まりは fault より先」は 07 にも 09 にもない）．Opus が前提を調べた：host の Mock も settle（3204-3207）と `rx.ended`（1237）で cut を先にしている．UHD は stream ごとに自分の overflow を出し，順が効くのは Mock の注入 fault だけ．
- **owner の決定（2026-12-21）：A′**．RM-25 に一文「上限か Stop Action による f での cut は同じ f の fault より先．`Provider::stop` は受けた順」．MR-21 はそれを引き「whatever the arrival order」を消す．code は変えない．07 と 09 に Changes の行．host の Mock で（二つの stream，s0 の Stop を f に受け，同じ f に overrun → s1 に当たる）を確かめる rig test を足す．code が違えば owner に戻す．
- Opus M2（採る，本体）：`rx_runs` と `faulted_rx_stream` の begin の枝を `segment.origin <= f` に．二つの rate の rig test を先に今の code で落とす．（二つの rate を Replay が受けるかも確かめる．受けないなら test は書けない理由を記録し枝の直しだけ．）
- Neon M2＝Opus m2/m3（採る）：RX2-57 は RX2-25 と同じ → 消し，RX2-25 の filter に層 2 を足す．RX2-58 は RX2-35b と同じ → 消す．
- Opus m4（採る）：RX2-55 は RX2-61 に番号を替える（消した RX2-55 と混ざらない）．
- Neon M3＋Opus m1/m7/m8（採る，test）：層 2 で Mock の `COMMAND_REJECTED` の件数，`rx_readout_retries == 0`，block の flags と clock（domain の origin），row の `sequence` を比べる．counter：`second` は `stopped && target.is_none()`，`begin_at_fault` と `cut_at_fault` は二つの stream が競う場合だけ数える，S25（予約の順と cut の順が逆）の counter に下限．列 1（s0 の Stop を f，同じ f に overrun，s1 が録る）と列 3（s0 が f で始まる）を決定的な rig test にし RX2-59／60 の filter に．ref_replay.rs に `actual ≤ booked` の assert と境界の表の `#[test]`．
- Neon m1＝Opus m5（採る，KL）：「at `prepare`」→「at `layout`（binding を作るとき，device を開く前）」，Evidence に design/07 と design/18．
- Neon m2（採る）：`stop_at` の `delivered` を `.or(Some(0))` で頑丈に．
- Opus m6（採る）：MR-21 の Test 行に新しい rig test，09 の Changes に 2d の行．
- 再確認：本体（M2 の枝）と寿命の順に近いので Opus＋Neon．

## 2d の直しの再確認（2026-12-21．試行の体制で Neon 単独：FAIL〈M1 文，M2 test，Minor 2〉）
- 2d の二度目の FAIL．どちらも文と test（本体の欠陥ではない）なので mech に数えない．AGENTS §9 の test だけの規則：三度目は reviewer の具体の直しどおり，名指しの mutant で落ちることを見せ，Neon 単独の再確認．
- **M1（採る，文）**：実装者が RM-25／MR-21 に足した「a segment that begins at `f` runs at `f`」は host の Mock には偽（timed `start_rx(at = f)` は fault の後に数える：`rx_runs` は host では fault の `seq` を使う）．A′（code は変えない）に従い，その句を **receive Replay だけ**に限る（Replay は `seq` を `u64::MAX` にするので f で始まる segment が f で走る）．07:670 の「what both Mocks already do」も直す．`lib.rs:1233` のコメントの「whatever the fault's arrival order」を A′ に合わせる（Replay は同じ f の begin と Stop Action の cut を先に数える，`Provider::stop` は `advance(now)` の後）．着地で owner に見せる：同じ時刻に始まる segment は Replay と host で扱いが分かれる（Mock が注入する fault だけ）．
- **M2（採る，test）**：二つの rate の test は列 4 を作っていない．`book(&mut h, "mock/rx/s0", 4_000, B0 + 999_500)` にし，`origin == f`（または枝なし）で `lens("rx1") == [1_000, 2_000]` になって落ち，`<=` で `[2_000, 1_000]`，`lens("rx0") == []`，`fault_rows == [(true, 4_000)]` になることを見せる．`<=` → `==` の mutant を行にする．コメントを直す．
- Minor 1（採る）：KL の Evidence を `RM-25, RM-40 (design/07-radio-model.md), MR-46 (design/09-mock-radio.md), UR-5 (design/18-uhd-radio.md)` に．
- Minor 2（採る）：`cut_at_fault` は target より小さい番号の stream が f で cut されたときだけ数える．`rx_readout_retries` は `.as_u64().expect(...)`．ref_replay.rs:547-548 の定数だけの計算は消すか，model を呼ぶ形に．

## 2d の三度目の再確認（2026-12-22．Neon 単独：PASS with minors）
- Minor 1，2（文）は orchestrator が直した：07 の Changes 行（Replay の f 以前の始まりは 2d の変更），09 の Changes 行と `rx_runs` の comment を「begins at or before `f`」に．
- 残す：`cut_at_fault` は seeds 0..2000 で床 5 にちょうど（余裕 0）．seed は決まっているので今は通る．generator の乱数の使い方を変えた段で床を見直す（決定的な rig test が同じ形を別に固定している）．

## RX-2 の段の終わりのコードレビュー（2026-12-22．Astra high 単独〈試行の体制〉：FAIL，Major 3，Minor 4．全体の mutation 6410/6411，残りは既知の G09）
review：`cr-astra.md`．
- **M1（採る，本体）**：先の予約が sample 0 の cut で plan から消えると，後ろの readout の時刻が過去へ計算し直され，一回の `deliver_readouts` で全部出る（§59）．先の予約が消えて初めて進める readout は，その解放の時刻より前に始まらない．既に始まった readout は動かさない．RM-40 に条件を書く．Astra の列（A を 100 ms に予約，B は origin 10 ms・cut 30 ms，100 ms に A を Stop）で，最初と最後の block，次の ready，途中の orderly end を手計算の値と比べる test を先に書き，今の code で落ちることを見せる．参照モデルも独立に直す（過去の期限を now に集める式をやめる）．mutation の行を足す．
- **M2（owner の決定 2026-12-22：推奨どおり）**：A′ は，**障害を処理する時点までに届いた Stop Action に限る**．処理が済んだ障害は変えない．この点の code は変えない．RM-25 と MR-21 に限りを書き，Stop が先に届く順と，同じ f の別の round で後に届く順を，host と Replay の両方の test で固定する．
- **M3（採る，KL の文）**：RX-5 までの Python の制約（`Rx.start()` は `radio.rx.samples` を送れない，`capture()` の既定の timeout），staged の値，有限の record と上限，record の後の配信，予約順の待ち，`Block` を含む discard，orderly end だけの `RX_UNREAD`，raw protocol で使える範囲．どの文も code か設計の行と照らす．着地で owner に見せる．
- m1（採る，本体）：orderly end の `RX_UNREAD` を radio 全体の予約順に出す（MR-46 の文どおり）．逆順の予約の test を sort せずに比べ，先に落ちることを見せる．
- m2（採る，文）：RM-40 の実機と Mock の時間の向き（測った条件で，通常の成功時に，実機の chunk の完了が Mock の block の期限以下）．retry と未測定の条件は分ける．
- m3（採る，本体）：schedule と予約の対応付けを O(N²) から直す．`map_or(0, …)` の s0 への帰属も除く．第二の永続 queue は作らない．
- m4（採る，test）：`ModuleErrorKind::DeviceLost`，overflow の cause，event の domain に対応する segment の origin，row の `values` を比べる．
- 再確認：Neon 単独＋orchestrator が M1，m1，m3 の code を読む．
- 直しの後（2026-12-22）：orchestrator が M1，m1，m3 の production code を読んだ：欠陥なし（Stop の前に列を見て，始まっている readout の start を固定し，残りに床を置く．何も消えない Stop は何も変えない．Replay でない radio は最初に戻る）．Neon の再確認（`recheck-cr-neon-out.md`）と mutation（`mut-cr-fix.log`）は切り離して走らせている（`*.done` で終わりが分かる）．次：再確認の処分 → commit → S2 が入った main へ rebase（Mock の `publish_rx` と mutation の行が当たる見込み）→ 全体の test → 記録 → gate → owner の文の確認 → 着地で止める．

## 段の終わりの直しの再確認（2026-12-22．Neon 単独：FAIL〈Major 1，Minor 3〉．review：`recheck-cr-neon.md`．直しの最初の FAIL）
- **Major 1（採る，本体）**：一回の `step(u)` が cut と readout の始まりを跨ぎ，その step に Stop が載ると，まだ settle していない segment A（既に読み出しが始まっているはず）が固定されず床で後ろへ動き，後ろの B が先に出る．Kernel は wakeup ごとに step するので普通の Run では起きないが，粗い step は既存の test（`mr_46_one_step_spanning_…`）が前提にしている．orchestrator の読みはこの場合を「起きない」として落としていた．
  - 直し：Neon の (b)．始まった読み出しの start を予約の `order` ごとの表に持ち（release のとき列の `start <= now` の全項目を入れる），`rx_readout_queue` は settle 済み・録音中・未開始の三つとも同じ表から start を引く．終わった予約は表から消し，cleanup で空にする．二つの記録を持たないよう，`Readout.start` はこの表に置き換えられるなら置き換える．(a)（消えたときだけ床を上げる）は要らない：始まったものが全部固定されれば，床は何も消えない Stop では何も変えない．そう comment に書く．
  - test：Neon の列 1（A order 1 cut 31 ms，B order 2 cut 21 ms，25 ms まで進めて `step(65 ms)` に無関係な stream の Stop）で，Stop のない run と block の列と時刻が同じことを，今の code で落ちることを見せてから．行を足す．
- Minor 1（採る，文）：`ref_replay.rs` の `publish` の comment．Minor 2（採る，KL）：「can be less than … for a large record or a queued readout」，拒否された `Rx.start()` の前に送った値が staged に残ること，明示の `timeout=`．Minor 3（採る）：MR-21 の Test 行のカンマ．
- 層（m4 の残り）：M1 の場合（先の予約が Stop で消え，後ろの読み出しが解放される）の counter に下限を付ける．
- 次の再確認：Neon 単独．本体の Major で再び FAIL なら 2-FAIL の上限（分けるか step 0）．
- 二度目の直しの後（orchestrator が code を読んだ）：始まった読み出しの start は予約の `order` ごとの表一つになり，三つの状態が同じ表を引く．残す限界：一回の step が overrun，それで短くなる録音の後ろの読み出し，Stop の三つを跨ぐと，後ろの読み出しは長い録音の後ろのまま．Kernel は wakeup ごとに step する（KC-20）ので Run では起きない．`shortcut:` の comment を足した．
- 二度目の再確認（Neon 単独，2026-12-22）：PASS with minors．残す限界が Kernel の Run で届かないことも確かめた（`next_wakeup` と KC-20，fault と cut の両方が wakeup を登録する）．Minor 1（`freed` が同じ時刻の新しい start を数える）は orchestrator が直し，下限 100 のまま通る．

## 着地の前（2026-12-22）
- S2（`1dc9a1c7`）の入った main へ rebase．当たったのは design/09（MR-27 の二つの段落，Changes）と mutation の行だけで，両方を残した．field を評価する所は RX-2 の `rx_code`（録るとき）にあり，S2 の `windows` の行と CH-15 の失敗の印もそこに入った．
- KL の番号は KL-64．文書（handoff，02-rx-replay.md，36，workflow-ops，failure-mechanisms）を最新にした（owner 2026-12-22：次は新しいセッションで始める）．
- **owner ok（2026-12-22）**：KL-64，新しい拒否の文（RM-12 の三つと RM-40 と UR-5），`radio.RX_UNREAD { lost }`（Warning，MarkArtifact），同じ時刻に始まる録音の扱いが Replay と host で分かれること，段の失敗で録れなかった残りを event に出さないこと．gate が通れば着地してよい．
- gate（2026-12-22）：PASS（test 5958，UHD 1619，Python 298 × 2）．gate の後に変えたのは KL の仮番号の行を消したことと記録だけ．
