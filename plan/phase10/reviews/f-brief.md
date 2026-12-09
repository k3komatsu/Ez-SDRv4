# Phase 10 stage F: the design brief (orchestrator, 2026-12-08)

# Phase 10 段 F — 設計の brief（AGENTS §9 step 0）：Session の graph（server と Python）

orchestrator，2026-12-08．この brief から，Opus（max）と Gemini 4 Carbon（high）がそれぞれ独立に設計の草稿を書く（owner 2026-12-08 の試し）．その後 Fable 5.2 が二つを比べ，決める点ごとにどちらが良いかを勧め，owner が決める．草稿は日本語でも英語でもよい．read-only：木を変えない，build しない，commit しない．

## 1. 目的

Kernel では段 C′（2026-12-07）で `session_spec`（RS-12，SB-22c）が入り，段 C″ で Session から component への `Command` と `Emit` が入った．段 F はこれを利用者に届ける：
- server の protocol と Python の `connect(profile, …, session_spec={graph, inputs, policies, extensions})`（owner P10-6 = B．`graph=` ではない）．
- component の出力（率を変える，間欠的に出す）を Session の capture で取る．gate で閉じた間は gap の cause `Omitted`（段 D2 で入った）．間欠出力の capture は timeout を付けて使い，timeout になった要求は取り消して，後ろの要求を詰まらせない（owner P10-5）．
- Session から component への Command・Emit・parameter の set が Python から使えるか（段 C″ の Kernel の部分が server と Python に出ているかを確かめ，出ていなければ範囲に入れるかを決める）．
- 例（`python/examples/`）：owner の使い方「受信で信号を待つとき，timeout 付きの要求を常に数個待たせ，終わるか切れるたびに足す．フレームが二つの capture にまたがったら piece の SampleClock の時刻でつなぐ」．

## 2. 決まっていること（覆さない．覆すべき証拠があれば，そう書いて owner に戻す）

- `plan/phase10/00-overview.md` §1 の P10-1〜P10-7 と F-1，§2 の orchestrator の決定．特に P10-5（間欠出力，`Omitted`，timeout と取り消し），P10-6（`session_spec` を Run の Spec に合流し hash に入れる；Python の外部 process の Executor Module は凍結の後），P10-7（PDU と component の結果は graph の中に留める），F-1（Session の component の Action が断られたら捨てて数え event を出し Session は続く）．
- `plan/phase10/01-design.md` §2.2・§2.3・Q10 は P10-6 = B で一部が古い（Session が component を持たないという前提）．§1 の owner の決定が優先する．
- 配布する `ezsdr-server` は component を一つも持たない（EA-7，KL-24）．component は Rust の embedding が供給する．だから配布の server での `session_spec` の graph は，component なしの graph（Sink・link だけ）か，embedding の server でのみ意味を持つ．これをどう利用者に見せるかは設計の問い．
- AGENTS §3 の settled な制約．§6：凍結の前なので後の互換より長期の良さ，version は上げない，schema は再生成して `schema_freeze` を green に．Python は 3.9 でも動く．

## 3. 草稿に書くもの（AGENTS §9 step 0）

1. 利用者から見た契約：Python と protocol で何ができ，何ができないか（Simulation と実機と，配布の server と embedding の server で）．エラーと拒否がどう見えるか（EA-16 の約束と照らす）．
2. 少なくとも二つの案と，退ける理由．少なくとも次の問いについて：
   - protocol の形：`connect` の frame に `session_spec` を足すか，別の request か．Session の途中で graph を変えられないこと（AGENTS §3：RUN 中に構造を変えない）をどう見せるか．
   - capture の timeout と取り消し：今の Python の `capture(n, at, timeout)` と `result(handle, timeout)`（`python/ezsdr/session.py:594-642`）と capture Sink の要求の列（`crates/ezsdr-sink-capture/`）で，timeout になった要求が後ろを詰まらせるか（[V]/[I] を付けて）．取り消しを Run 時間で決めるか host 時間で決めるか，取り消しが Manifest と capture の記録にどう残るか，Simulation の決定性（RS-42）を壊さないか．
   - component の出力を capture の対象にする名前の付け方（今の capture は何を名指すか）と，`Omitted` の gap が Python の `pieces` にどう出るか．
   - Session から component への Command・Emit・parameter の set を Python に出すか，出すならその形．
3. 判断を決める原則．
4. 既存の約束との照合：EA（`design/16-easy-api.md`），RS（`design/04-run-and-session.md`），SB（`design/03-spec-and-binding.md`），SC（Stream Contract），KL（`KNOWN_LIMITATIONS.md` の KL-24，KL-48，KL-54，KL-55，KL-57 ほか），Python の文書．
5. ハードウェアに関わる点があれば VERIFIED/INFERRED（主に実機の Session で component を動かすときの data thread と capture，KL-53）．
6. この選択で後からできなくなること．
7. owner に聞く問い：利用者に見えるものだけ，一つずつ，推奨を付けて．それ以外は orchestrator が決める点として推奨を付けて列挙．
8. 段 F を risky な sub-step に分けるなら，その案（各 sub-step の範囲と，試験の筋書きの主なもの）．

## 4. 証拠の場所

- 段の記録：`plan/phase10/00-overview.md`，`plan/phase10/01-design.md`（§4 Q8・Q10，§7，Orchestrator log），`plan/phase10/reviews/cp-*`（C′），`cpp-*`・`cpp2-*`（C″），`d2-*`（SampleClock の持ち主と `Omitted`），`e-*`（直前の段）．
- Kernel：`crates/ezsdr-kernel/src/session.rs`（SessionSpec，merge），`crates/ezsdr-kernel/src/coordinator/mod.rs:616-640`（`connect_session_spec`）．
- server：`crates/ezsdr-server/src/lib.rs`，`schemas/server/*.json`．
- Python：`python/ezsdr/session.py`，`python/ezsdr/_client.py`，`python/examples/`，`python/tests/`．
- capture：`crates/ezsdr-sink-capture/`．
- 試験：`crates/ezsdr-acceptance/tests/component_actions.rs`（Session の graph を Rust で使う例，`connect_session_spec`）．
- 仕様：`design/04-run-and-session.md`（RS-12，RS-13，RS-26，RS-42），`design/03-spec-and-binding.md`（SB-22c），`design/16-easy-api.md`（EA-*），`design/14-native-executor.md`（NX-6），Stream Contract の SC-* （`design/02-stream-contract.md`）．
- Vision の索引：`Ez-SDR_v4_ARCHITECTURE_VISION.md`．

主張には `path:line` を付け，確かめたものは [V]，推測は [I] と書く．

---

# Phase 10 stage F: the test-plan brief (orchestrator, 2026-12-08)

# Phase 10 段 F — brief（AGENTS §9 step 1–2：試験計画）(orchestrator, 2026-12-08)

worktree `the p10 worktree`，作業 branch `work/p10`（main `cdcfede6` の上．push しない．commit は orchestrator が sub-step ごとに）．この launch は **試験計画だけ**（コードも木の編集もしない）．

## 設計（決定済み）
- 草稿：`opus-draft.md`（基本）．比較と修正：`fable-compare.md`（§1 の各 D の「勧め」と §3 の orchestrator の 13 点を採る．decided by the orchestrator）．`carbon-draft.md` は参考のみ（Fable §4 の誤り 1〜5 に乗らない）．
- owner の決定：`owner-decisions.md` の Q1〜Q9（時間切れの要求は取り消す／継ぎ目は S1／時刻付きの `pieces` 呼び出し／`sdr.output(name)` と radio 以外で timeout 必須／例の server と README の例外と NX-3 の案内／取り消しは今の `REQUEST_REJECTED` のまま／公開の `cancel` なし／KL-24・53・48・21・22 を書き直す／`connect` の `session_spec` と `inputs` は `run` と同じ形で `version` 必須）．
- sub-step（Fable D8）：F1 Sink の取り消しと S1（継ぎ目），F2 server の `connect`（`session_spec`，`inputs`，parse の位置，`for_child_run`），F3 `run_process` を library に・例の server（`ezsdr-acceptance` の `[[bin]]`）と squelch，F4 Python（取り消し，`pieces` 呼び出し，`sdr.output`，案内），F5 例と記録（KL，EA，README）．

## risky（AGENTS §9 step 1）
F1・F2・F4 は risky（要求の列，期限，同一性，connect の流れ）．F3・F5 は risky でない．

## 試験計画に書くもの（AGENTS §9 step 2）
各 sequence ごとに：試験名，何を assert するか，その assert が振る舞いをどう観測するか，それを落とす誤った実装．Python と Rust の両方．Rust の mutation row は token anchor，他は exact substring（row はコードと一緒に出す．計画では行の案だけ）．
1. **最初に**：Session の profile の `feed` が `session_spec` の component の port を名指して validate を通るか（誰も試していない．Opus §11，Fable §5）．通らないなら設計への影響を書く（F2 の最初の試験）．
2. F1：Opus 草稿 §10 F2 の筋書き 1〜11 を土台に（Carbon の carry 引き継ぎの前提は使わない）．始まっていない要求の取り消し，partial で閉じた要求，列にない id の取り消し（§3 の 2），Stop との競合，S1 の継ぎ目（gap の cause，`Omitted` と損失が混ざるとき損失が優先，SampleClock が替わったら継ぎ目なしに戻る（§3 の 8）），Simulation の決定性（RS-42：同じ script で同じ root tick に取り消しが起き，byte 一致の capture と Manifest），取り消しの記録（action log と `REQUEST_REJECTED`）．
3. F2：`connect` の `session_spec` と `inputs`（`version` 必須，parse は lease の確かめの直後で `session_dir()` の前，誤りは装置を開く前に），`inputs` の大きさの誤りは `protocol`，配布の server で component を置いたときの `RunEnded`（NX-3），子の Run の既定 profile（`for_child_run`）．
4. F4：時間切れの取り消し（Q1：`CaptureTimeout(artifact=None)` と partial の `artifact`，handle が使えなくなる，既定 timeout は不変），取り消しの後に待たない（§3 の 3），`pieces` の呼び出し（Q3：1 個／gap で分かれる／空），`sdr.output(name)` と timeout 必須（Q4），NX-3 の案内（Q5），書き直す試験（§3 の 12），Python 3.9．
5. 実機に関わる点：data thread が塞がった間の取り消し（KL-53，KC-21a で `Failed`），radio から component への link を `drop_oldest`（§3 の 13）．VERIFIED/INFERRED を付ける．実機の試験は FakeDevice の rehearsal を伴う（AGENTS §9 Hardware tests）．
6. 各 sub-step の範囲，触る design/ の文（EA-17，EA-18，HD，SC，RS，NX の該当），KL の書き直し．
7. 計画が確かめていない点（INFERRED）．

`test-plan.md`（このディレクトリ）に書いて止まる．主張には `path:line`，確かめたものは [V]，推測は [I]．木は変えない．build が要るなら rdev（`plan/maintenance/tools/remote/rdev.py -- <command>`）．
