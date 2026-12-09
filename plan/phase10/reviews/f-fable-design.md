# Phase 10 段 F — 二つの設計草稿の比較（Fable 5.2）

2026-12-08．model ID：`claude-fable-5-2`．read-only（木は変えていない，build も test も走らせていない）．
木：`the p10 worktree`（`work/p10`，`cdcfede6`）．行番号はこの木のもの．
比べたもの：`opus-draft.md`（Opus），`carbon-draft.md`（Carbon），依頼は `design-brief.md`．

凡例：**[V]** コードか仕様の行を読んで確かめた．**[I]** 読んだ行からの推論（走らせていない）．

---

## 0. 結論

| 決める点 | 勧め | 一行の理由 |
|---|---|---|
| D1 protocol の形 | 両案同じ（`connect` に `session_spec?` と `inputs?`＋body）．parse の位置は Carbon（`session_dir()` の前） | 争点なし |
| D2 timeout と取り消し | Opus の形（要求ごとに自分の id へ答えが一つ）．Run 時間．radio にも当てる | Carbon の形は始まっていない要求に答えが出ず，既存の HD-11 の約束と食い違う |
| D3 部分で切れた要求 | 両案同じ（partial で閉じ，`CaptureTimeout.artifact`） | 争点なし |
| D4 capture の継ぎ目 | Opus の S1 を採る | Carbon の「carry は次の要求に引き継がれる」は誤り [V]．S1 なしでは取り消しのたびに gap の記録が消える |
| D5 出力の名指し | 両案同じ（`sdr.output(name)`）．timeout は Opus（radio は今の既定，それ以外は必須） | Carbon の既定 5.0 s は今の `n/rate+1` を黙って変える |
| D6 Command・Emit・set | 両案同じ（新しい API なし） | 争点なし |
| D7 component の届け方と例 | Opus（例の server，`run_process`）．ただし README の約束の例外を owner に聞く | Carbon の「配布の server でも動く例」は，radio の stream では timeout が起きないので成り立たない [I] |
| D8 sub-step | 順は Carbon（Sink が先），中身は Opus（継ぎ目を含む）．Opus の F1 は二つに割る | Sink が最も risky で，他に依存しない |
| 追加（どちらも書いていない） | 丸ごと取れた capture の開始時刻を Python が返さない | owner の例「piece の時刻でつなぐ」が今の `result` では書けない [V] |

誤りの数（確かめた範囲）：Opus 0 件（抜けが 4 つ），Carbon 4 件＋引用の誤り 2 件．詳しくは §4．

---

## 1. 決める点ごとの比較

### D1 protocol の形

- **Opus**：`connect { …, session_spec?, inputs? }`，入力のバイトは body．装置を開く前に `SessionSpec::from_json`．別の request は作らない．
- **Carbon**：同じ．加えて `session_spec` の `"version": 1` を必須と明記し，parse を `session_dir()` の前に置く．

確かめた事実：
- `Connect` は今 `{profile, lease, initial, capture_memory_bytes}` で body を取らない [V `crates/ezsdr-server/src/protocol.rs:120-134`，`lib.rs:223`]．
- server は `coordinator::connect` を呼び，入力は空 [V `lib.rs:336,346`]．
- `connect_session_spec` の `None` は今と 1 byte も違わない Spec [V `crates/ezsdr-kernel/src/coordinator/mod.rs:615-622`]．
- `SessionSpec.version` は既定値を持たないので必須 [V `crates/ezsdr-kernel/src/session.rs:520-522`]．
- 大きさの和が body と合わないときは `ErrorKind::Protocol` [V `lib.rs:778-781`]．**Carbon は `Refused` と書いていて誤り**（§1.4 の表，F2 の筋書き 1）．Opus は `protocol` で正しい．

攻め：
- Spec の hash：`session_spec` を省けば変わらない [V]．Python が `None` のとき鍵そのものを送らないことを試験で固める（両案とも F の筋書きにある）．
- sink の Vocabulary に verb を足すと既存の Run の hash が変わるか：Spec の `requirements` は id と major だけなので変わらない [I]．`schema_freeze` と hash の試験で確かめる．
- 実機：component のない server に component を送ると，装置を開いてから NX-3 で断る（数秒）．Opus は承知の上で NX-3 に任せる（O-3）．規則を二か所に置かないので妥当．

勧め：両案の共通部分．parse は Carbon の位置（lease の確かめの直後，directory を作る前）．大きさの誤りは今の `protocol` のまま．

### D2 timeout と取り消し

- **Opus**：Run 時間．切れたら Python が verb `sink.cancel`（`Command`，param `sink.request`）を一度送る．始まっていない要求にはその要求の id へ `REQUEST_REJECTED`，始まった要求は partial の `CAPTURE_WRITTEN`．取り消しが成功したら取り消し自身には答えない．列にない id は取り消しの id へ `REQUEST_REJECTED`．公開の `cancel()` は作らない．
- **Carbon**：Run 時間．verb `cancel_capture`，鍵 `sink.capture_action` を KeyDecl として宣言，新しい event `sink.CAPTURE_CANCELLED` を取り消しの id へ必ず出す．公開の `cancel(handle)` を足す．`result` と `capture` の既定 timeout は 5.0 s．

確かめた事実：
- **Opus の誤り 1（timeout になった要求が後ろを詰まらせる）は正しい [V]**．
  - `Rx.result` は時間切れで例外を上げるだけで何も送らない [V `python/ezsdr/session.py:641-642`]．
  - Sink は列の先頭だけを満たす [V `crates/ezsdr-sink-capture/src/lib.rs:281-283`]．
  - 仕様もそう約束している：「the request it left is served first」[V `design/16-easy-api.md:177`]．
  - radio でも起きる：`test_ea_16_rx_stop_then_start` は止めた stream で timeout させた後 `start()` して `capture(1000)` の長さだけを見る [V `python/tests/test_easy_api.py:1054-1058`]．取り残された要求が最初の 1000 サンプルを取っている [I]．
- `Command` は output を target にして受け付けを通る．class も値の種類も確かめない [V `crates/ezsdr-kernel/src/coordinator/admission.rs:85-90,98-130`]．だから Carbon の KeyDecl は要らない．
- `at` のない Vocabulary の action は `untimed` の印が付き，`Command` には `at = earliest` が入る [V `session.rs:349-364,398-400`；`module_api.rs:1075-1077`]．Opus の「時刻付きの取り消しを断る」は `Dispatched.untimed` で見分けられる．
- **取り消しの submit が返る時には答えが出ている**：device-paced では `wait_finished` の後に `round`（＝drain）を呼ぶ [V `coordinator/pipeline.rs:1130-1141`，`paced.rs:225-254`，`stepping.rs:147-150`]．Carbon はこれを [V] とし，Opus は [I] として有限の待ちを足した．Carbon が正しく，待ちは要らない [I：`wait_finished_for` の中は読んでいない]．
- Stop で捨てた要求には，その要求の id へ答える前例がある：「so its client does not wait out its timeout」[V `lib.rs:249-255`]．

攻め（Opus の形に対して）：
1. **`result` が handle を殺す**．`request(n, at=未来)` を短い timeout で繰り返し待つ書き方は，最初の時間切れで予約を消す．今は残る．どちらの草稿も書いていない．owner に聞く（§2 Q1）．
2. **読むだけの呼び出しが Run を落とせるようになる**．実機で data thread が 5 s 塞がっている間に `result` が時間切れになると，取り消しの submit が KC-21a で Run を `Failed` にする [V `paced.rs:238-247`]．今の `result` は何も送らないので落とさない．両案とも触れているが，KL-53 の文に入れるべき変化．
3. **Manifest が Warning で埋まる**．owner の使い方では時間切れが常の場合で，そのたびに `REQUEST_REJECTED`（severity Warning [V `crates/ezsdr-sink/src/lib.rs:36`]）が一つ残る．答えは省かれない（KL-48 [V `KNOWN_LIMITATIONS.md:427`]）ので，50 ms の timeout で空振りを続けると 1 時間に約 7 万件，約 3.7 KB ずつで約 270 MB になる [I：KL-48 の見積もりから]．これは Carbon だけが指摘した．どちらの形でも起きる．
4. 決定性（RS-42）：Simulation では期限も取り消しも Run 時間で決まり，Sink は Action を block より先に処理する [V `lib.rs:545-551`]．壊れない [I]．
5. 実機の競争（期限と取り消しの間に満ちる，始まる）：両案とも三つの結果を返事で見分ける．同じ．

攻め（Carbon の形に対して）：
- 始まっていない要求を取り消すと，その要求の id には何も答えが出ない．後から `result(h)` を呼ぶと timeout いっぱい待つ．生の `wait_for` で待つ client も同じ．上の前例と食い違う．
- 新しい event の種類と payload の schema と KeyDecl が増える．得るものは「取り消しが Warning でない」ことだけ．
- 既定の 5.0 s は今の `n / rate + 1`（[V `session.py:634-635`]）を変える．取り消しと合わせると，5 s より長い capture が既定で切られる．owner の問いにもなっていない．**誤り**．

より良い案はあるか：
- 始まっていない要求への答えを新しい Info の種類にする（Opus の「要求ごとに答え一つ」＋ Carbon の「Warning にしない」）．schema が一つ増える．owner が Manifest の Warning を気にするなら採る（§2 Q6）．既定の勧めは前例どおり `REQUEST_REJECTED`．

勧め：Opus の形．待ちは省く．既定の timeout は今のまま．

### D3 部分まで取った要求が取り消されたとき

- **Opus**：`partial: true` で閉じ，link の carry を取らず，block も捨てない．`CaptureTimeout(artifact=部分)`．
- **Carbon**：同じ（`finish_front(true, DropCarry::default())`）．`CaptureGap` にする案を退けている．

確かめた事実：`finish_front` は書いた分だけを artifact にし，`CAPTURE_WRITTEN` を出す [V `lib.rs:398-455`]．`Stop` は carry を取って block を最大 `capacity` 個捨てる [V `lib.rs:236-247`]ので，取り消しには使えない．

攻め：部分の capture を読まなければ memory に残り，追い出しを待つ（HD-17a1）．今の `CaptureGap` と同じ扱いで，新しい害はない [I]．

勧め：両案の共通部分．なお Opus の予備の案（S1 を採らないなら carry を取るが block は捨てない，O-5）は，`lib.rs:239` の注（carry を取った後の block は捨てる）と合わない．S1 を採るので使わない．

### D4 続けて頼んだ capture の継ぎ目

- **Opus**：今は継ぎ目の gap がどちらの capture にも残らない．列に並んでいた要求は，前の capture の終わりを下限にして先頭の gap を記録する（S1）．列が空になったら継ぎ目を捨てる．
- **Carbon**：問いにしていない．逆に「次の要求は carry を欠損なく引き継ぐ」と書く（P4，D4-A，§3 の failure mechanisms の行，F1 の筋書き 3）．

確かめた事実：
- **Opus の誤り 2 は正しい [V]**．`at` のない要求が block の先頭で始まると：
  - `starting = (None, false)` になり [V `lib.rs:297-299`]，`carry_pending &= before_block` で carry が捨てられ [V `lib.rs:320-322`]，
  - `clip_leading_gap(…, None)` が `GAP_BEFORE`，`OMITTED` ほかの flag と `lost` を消す [V `lib.rs:655-667`]．
  - 前の capture は空の carry で閉じている [V `lib.rs:352-354`]．
  - 仕様もそう書く：「any other carry … for a block in which an untimed capture starts … is discarded」[V `design/10-host-data-path.md` HD-10]．
- **だから Carbon の「引き継ぐ」は誤り**．Carbon の形のままだと，取り消しで閉じた capture の後の drop と `Omitted` はどこにも記録されない．取り消しは必ず block の境で起きるので，これは稀ではなく毎回になる [I]．
- HD-10 の文は既に「each starts at … `max(at, the end of the capture before it)`」と書いている [V HD-10]．S1 は，サンプルの選び方に使っている下限を gap の切り詰めにも使うだけで，仕様の言葉に実装を合わせる変更と言える．

攻め（S1 に対して）：
1. **利用者に見える変化が大きい**．gate のある出力で要求を並べておくと，閉じた区間の後の capture はほぼ毎回 `CaptureGap`（`Omitted` の句付き）になる．owner の例の常の流れが例外になる．§2 Q2 と Q3．
2. **並べ方で結果が変わる**．`capture()` を一つずつ呼ぶ（列が空になる）と継ぎ目は記録されず，並べると記録される．実機では，前の capture が閉じた時に次の要求が届いていたかどうか（host の時間）で変わる．Simulation では決定的 [I]．規則としては正しい（暇な時の要求は「今から」）が，文書に書く．
3. SampleClock が変わった後の継ぎ目（`rx.stop()`／`start()` をまたぐ）：変換できないので継ぎ目なしに戻す（Opus §11）．要求を断ってはいけない．試験が要る．
4. 二重に数えないか：block と一緒に来る carry はその block の前の drop なので，前の capture の終わりより後．後ろの capture の先頭に付けて正しい [I]．

より良い案はあるか：`Omitted` だけの継ぎ目は記録しない，という案を考えたが退ける．記録がないことから「意図した省略だった」と読ませることになり，損失との区別が暗黙になる．

勧め：S1．

### D5 component の出力の名指し

- **Opus**：`sdr.output(name)`（profile の Sink の binding の名前）．幅は port の contract から．radio の受信 stream でない出力では `timeout` 必須．
- **Carbon**：`sdr.output(name)`．幅は contract から．既定 timeout 5.0 s．`cancel` を持つ．

確かめた事実：
- 今の幅は port の名前の末尾だけで決めている [V `session.py:232-234`]．component の sc16 の port だと誤る．両案とも正しく指摘．
- `Port.contract` は Spec にある [V `crates/ezsdr-kernel/src/contract.rs:105-112`]．
- Session の profile の `feed` が `session_spec` の component の port を名指して validate を通るかは，どちらも試していない．Opus は [I] と明記し F1 で必ず試すとした．Carbon は書いていない．

**どちらも書いていない点**：`result` は配列だけを返し，開始時刻を返さない [V `session.py:652-654`]．memory の capture は一度しか読めないので，後から `pieces` も呼べない．owner の例は「piece の SampleClock の時刻でつなぐ」なので，丸ごと取れた capture（フレームが `n` より長ければ普通に起きる）の時刻が要る．今できるのは，生の `wait_for` で event を取り `sdr.pieces(artifact)` を呼ぶ道だけで [V `python/tests/test_capture_memory.py:306-311`]，それでは `result` の timeout と取り消しを通らない．§2 Q3．

勧め：Opus（timeout の扱い）．加えて Q3．

### D6 Session から component への Command・Emit・set

両案同じ：新しい API なし．`sdr.set(Target.component(c), …)` と `sdr.stop(…)` は今もある [V `session.py:96,1113-1121`]．Session の `Command`・`Emit` は受け付けで断る [V `admission.rs:85-90`；`plan/phase10/00-overview.md:40`]．brief の「Command と Emit が入った」は「断る規則が入った」の意味だと，両案とも正しく読んでいる．

勧め：そのまま．例の server で `set` が効くことを試験する（両案にある）．

### D7 component の届け方と例

- **Opus**：木に例の embedding の server（電力の squelch）．`main.rs` の中身を library の `run_process` に移す．例と Python の試験はそれを使う．配布の server で NX-3 になったら Python が案内を足す．
- **Carbon**：例 `pipelined_capture.py` は配布の server でそのまま動き，`EZSDR_SESSION_SPEC` と `EZSDR_OUTPUT` があれば gate の出力にも使う．試験用の embedding の binary を別に置く．

確かめた事実：
- 配布の binary は実装を渡さない [V `lib.rs:86-87`，`main.rs:72`]．
- `main.rs` は環境変数と fail-stop を自分で持つ [V `crates/ezsdr-server/src/main.rs:72-76`]．写すと二か所になる（Opus の指摘どおり）．Carbon の「stdio ループを回す小さな binary」はこの写しに触れていない．
- README は「Each example … runs unchanged on the **Mock** (… the default) and on an **X310**」と約束している [V `python/examples/README.md:3`]．EA-19 が名指すのは `minimal.py` と `sweep.py` だけ [V `design/16-easy-api.md:188`]．Carbon の「EA-19 を破る」は言い過ぎだが，README の約束は実在する．Opus はこの約束の例外になることを owner の問いにしていない（抜け）．

攻め（Carbon の例に対して）：radio の受信 stream は信号がなくてもサンプルを出し続ける（`test_ea_16_rx_stop_then_start` は送信なしで `capture(1000)` が返る [V `test_easy_api.py:1057-1058`]）．だから配布の server では「信号のない区間で時間切れ」は起きない．timeout を `n/rate` より短くする作為が要り，owner の使い方を見せない [I]．環境変数を二つ足すのも範囲の外．

攻め（Opus に対して）：電力の squelch は新しい DSP のコード．D2 の gate は決まった型で閉じるだけ [I `crates/ezsdr-acceptance/src/stream_clock.rs:400`] なので「信号を待つ」例には足りない．数十行で済むなら範囲の内と見る．parameter は製品の API でないと README に書く（Opus にある）．

勧め：Opus．README の最初の文に例外を足すことを owner に聞く（§2 Q5）．

### D8 sub-step

- **Opus**：F1 server（＋`run_process`，例の server，squelch，`for_child_run`）→ F2 Sink（取り消しと継ぎ目）→ F3 Python → F4 例．
- **Carbon**：F1 Sink → F2 server → F3 Python（＋試験用 binary）→ F4 例．

勧め：
- F1 = Sink の取り消しと S1（最も risky で，何にも依存しない．Carbon の順）．筋書きは Opus の F2 の 1〜11．Carbon の F1 の筋書き 3（carry の引き継ぎ）は誤った前提なので使わない．
- F2 = server の `connect`（`session_spec`，`inputs`，parse，`for_child_run`）．
- F3 = `run_process` と例の server と squelch（Opus の F1 から分ける．risky でない）．
- F4 = Python．F5 = 例と記録．

---

## 2. owner に聞く問い（利用者に見えるものだけ，一つずつ）

**Q1 timeout で要求を取り消す（radio の capture にも）**
- 時間切れで，その要求だけを取り消す．始まっていなければ `CaptureTimeout(artifact=None)`，始まっていれば部分を `e.artifact` に．実機で間に合って満ちたものはそのまま返す．
- 伴う変化：(a) 今の「切れた要求は後で満たされ `pieces` で読める」はなくなる．(b) 時間切れの後，その handle は使えない．予約した capture（`at=`）を短い timeout で繰り返し待つ書き方はできなくなる（待つなら `wait_for`）．(c) 既定の timeout は今のまま（radio は `n/rate+1`）．
- 勧め：はい．(b) を docstring と EA-17 に書く．

**Q2 継ぎ目の gap を後ろの capture の先頭に記録する（S1）**
- 伴う変化：gate のある出力で要求を並べると，閉じた区間の後の capture は `CaptureGap`（`Omitted` の句）になる．一つずつ `capture()` を呼ぶ場合は今のまま．
- 勧め：はい．今は損失か省略かがどこにも残らない．

**Q3 capture を時刻付きで受け取る道（どちらの草稿にもない）**
- 今の `result` は配列だけを返す．owner の例は時刻でつなぐので，丸ごと取れた capture の開始時刻が要る．
- 勧め：`result` と同じ待ち方（timeout と取り消しを含む）で `Piece` の列を返す呼び出しを一つ足す（仮に `out.pieces(handle, timeout)`．丸ごとなら 1 個，gap があれば分かれ，何も取れなければ空）．例の流れが例外を使わずに書ける．
- 退けた案：例を生の `wait_for` と `submit` で書く．Easy API の timeout と取り消しを例が使わないことになる．

**Q4 出力の名指し**
- `sdr.output("<recorder>")` の `request`／`result`／`capture`．radio の受信 stream でない出力では `timeout` が必須（なければ何も送らず `Error`）．
- 勧め：はい（両案同じ．必須にする点は Opus）．

**Q5 例と component の届け方**
- 木に例の server（squelch）を置き，新しい例はそれを要る．README の「どの例も既定の Mock でそのまま動く」に例外を一つ足す．配布の server で component を置いたら `RunEnded`（NX-3）に Python が案内を足す．
- 勧め：はい．
- 退けた案：配布の server でも動く二通りの例（Carbon）．radio の stream では時間切れが起きない．

**Q6 取り消しが Manifest にどう残るか**
- 取り消しの entry が action log に，始まっていない要求には `sink.REQUEST_REJECTED`（Warning）が event に残る．owner の使い方では時間切れのたびに一件．
- 勧め：そのまま（Stop で捨てた要求と同じ扱い，schema は増えない）．Warning が邪魔なら Info の新しい種類にできるが，schema が一つ増える．

**Q7 公開の `cancel(handle)`**
- 勧め：作らない．並べたまま残った要求は `sdr.stop(Target.output(name))` で全部捨てられる [V `lib.rs:236-256`]．例の終わりでそれを呼ぶ．後から足せる．

**Q8 KL の文面**
- KL-24（Session の半分が閉じた），KL-53（`result` の時間切れが submit を送るので，data thread が 5 s 塞がると Run が落ちる），KL-48（短い timeout で長く空振りすると event と log が増え続ける），KL-21・KL-22（partial の理由，継ぎ目）．
- 勧め：この四つを段 F の commit で直す．KL-48 の一行は Carbon の指摘．

**Q9（確かめるだけ）`connect(…, session_spec={"version": 1, …}, inputs=[(ref, bytes)…])`**
- `run` と同じ形．`version` は必須で，Python は補わない．
- 勧め：はい（両案同じ）．

---

## 3. orchestrator が決める点（勧め付き）

1. verb と param の名前：`sink.cancel`，param `sink.request`（Opus）．KeyDecl は足さない．EA-18 の名前の一覧に verb を足す（Opus の照合表に抜け）．
2. 列にない id の取り消し：取り消しの id へ `REQUEST_REJECTED`（Opus）．Python は理由を問わず受け流す．
3. Python は取り消しの後に待たない．submit の返事までの event を読む（KC-21a と `round` [V]）．F1 の FakeDevice の試験で固める．
4. parse の位置：lease の確かめの直後，`session_dir()` の前（Carbon）．`inputs` の大きさの誤りは `protocol` のまま．
5. `for_child_run` を `run_child` に採る（両案）．`run` の既定も同じにして `without_feeds` を消すか（Opus O-7）は，二つの規則が一致する試験があるので採ってよい．
6. `run_process` を library に移す（Opus）．環境変数を読む例外を EA-7 に一文．
7. 例の server の置き場所：`ezsdr-acceptance` の `[[bin]]`（Opus O-8）．gate.py に `EZSDR_EXAMPLE_SERVER`．
8. S1 の実装：継ぎ目が次の block の SampleClock に変換できなければ継ぎ目なしに戻す．contract の変化と clock の入れ替えの carry の規則は変えない（今の試験を残す）．
9. 幅を contract から決める関数を一つにし，Session と `RunResult` で使う（両案）．
10. NX-3 を server で先に確かめない（Opus O-3）．
11. sub-step は §1 D8 の五つ．
12. 書き直す試験：`test_ea_17_a_timed_out_capture_has_no_handle_and_is_still_held`，`…_read_by_pieces_when_its_late_event_comes`，`test_ea_17_a_capture_keeps_its_first_deadline`，`test_ea_16_rx_stop_then_start`（`start()` の後の capture が最初のサンプルを取ることを見る）．
13. Carbon の hardware §4.3（実機では radio から component への link を `drop_oldest` に）は例の profile に入れる．

---

## 4. どちらの草稿が役に立ったか

**Opus の方が役に立った．**

- 今のコードの誤りを二つ見つけ，どちらも行を読んで確かめられた（D2，D4）．二つめ（継ぎ目）は Carbon が逆のことを書いた箇所で，設計の中心に効く．
- 確かめていない点を [I] と書き分けている（Session の feed が component を名指せるか，drain の順）．
- 確かめた範囲で事実の誤りは 0 件．抜けは 4 つ：(1) `result` が時刻を返さない，(2) handle が死ぬことを問いにしていない，(3) README の約束の例外を問いにしていない，(4) event と log が増え続けること．加えて予備の案 S4 が `lib.rs:239` の注と合わない．

**Carbon**：事実と設計の誤りが 4 件，引用の誤りが 2 件．
1. 「部分で閉じた後，次の要求が carry を引き継ぐ」— 誤り [V `lib.rs:320-322,655-667`]．P4 と failure mechanisms の照合と F1 の筋書き 3 がこれに乗っている．
2. 既定の timeout を 5.0 s に — 今の `n/rate+1` を黙って変える [V `session.py:634-635`]．
3. `inputs` の大きさの誤りが `Refused` — 実際は `Protocol` [V `lib.rs:780`]．
4. 配布の server で「信号のない区間の時間切れ」を見せる例 — radio の stream では起きない [I]．
5. 引用：Vocabulary の規則を HD-8 としている（HD-6 [V `design/10-host-data-path.md:35`]）．「P10-1..P10-9」（あるのは P10-1〜7 と F-1 [V `plan/phase10/00-overview.md:12-21`]）．

Carbon が Opus より良かった点は 3 つ：submit が返る時に答えが出ていることを行で示した，event と log の増え方を見積もった，README の約束と公開の `cancel` を問いに上げた．

二つの草稿の結論は D1，D3，D5 の名指し，D6 で一致している．独立に書いて一致した部分は，そのまま進めてよい．

---

## 5. 確かめていないこと

- 何も走らせていない．誤り 1 と 2 の再現は行を読んだ結果．
- `wait_finished_for` の中，`merge_session_spec` と hash の計算，`CaptureStore::arm` の後始末は読んでいない．
- Mock の受信が送信なしでも続くことは，試験の一つからの推論．
- 実機の競争の窓の大きさは両案とも [I] のまま．
