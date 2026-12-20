# 段 U の処分

## U-1 の sub-step review（Opus PASS with minors，Neon PASS with minors．Blocking・Major なし）
- Opus m1（`unit` が f64::MAX 近くの有限の sample を (0, 0) にする．spec の「large inputs finite」は偽）：採る（orchestrator）．`hypot` が inf で両成分が有限なら半分にしてやり直す（半分は正確で向きを保つ）．spec の文を直す．test：`unit(1.5e308, −1.5e308)` が対角線から 1 ULP 以内（直す前は (0, −0) で落ちるのを確かめた）．行 U-22．U-2 の anchor を新しい形に付け替え．
- Opus m2 = Neon Minor 1（CH-13 が SE-1 の `register_with_stages` の文を繰り返す）：採る．CH-13 は `RadiosCheck::new`・`builtin` だけを言い，登録は SE-1 を指す．
- Opus m3 = Neon Minor 3（`test.per_call` の assert が前置きだけ）：採る．`instance B sample …` と「differs from the whole-array output」を見る．
- Opus m4（`unit(−0.0, 0.0)` の比べが `ZERO` と入力をそのまま返すのを見分けない）：採る．`to_bits` で比べる．
- Neon Minor 2（`register_with_stages` の後の `checks.run` が正しい doc だけ）：採る．hash の違う doc で一件，文の中身を見る．
- 直しの再確認：Neon 単独（test・text・一つの分岐）．

## U-2 の sub-step review（Neon FAIL：Major 1，Minor 3）
- Major 1（既存の行 P10F2-7 の `new` が `live` を指し，U-2 で `run_child` の変数が `session_profile` に変わったので mutant が compile しない）：採る（orchestrator）．`without_feeds(&session_profile)` に．production の欠陥ではなく行の直し．
- Minor 1（`--list-stages` の重なりの分岐に test がない）：採る（orchestrator）．`ea_07_list_stages_refuses_a_repeated_id`（`run_process` を直に呼び，重なりで 2，一つなら 0）と行 U-23．
- Minor 2（U-S1 が unscaled の capture が 0 でないことを確かめない）：採る．assert を一つ．
- Minor 3（EA-7 の文：`<program>: ` の前置きが抜け，`lab.*` は U-3 の先取り，EA-7b の `assemble` の引数が六つのまま）：採る．
- 直しの再確認：Neon 単独（mutation 行・test・text）．
- Neon 再確認 PASS with minors：Changes の行（EA-7b を足し，lab.* を外す）を orchestrator が直した．

## U-3 の sub-step review（Opus PASS with minors，Neon PASS with minors．Blocking・Major なし）
- 遠隔の mutation：U-3 の影響する行と P10F2-7・U-23 で 534/534．
- Opus M1 = Neon Minor 2（`MemoryPolynomial::begin` が履歴を消すことを test が見ない）：採る（orchestrator）．`lab_memory_polynomial_by_hand` に「impulse の後に begin，0 を流して 0」を足し，行 U-24（消去を外すと lab.rs:49 で落ちるのを手元で確かめた）．
- Opus M2（validate・prepare の拒否の理由が Debug の形で Python に届き引用符が `\"` になる．`pipeline.rs:300` KC-7，`:700` KC-12，`:907` KC-17，Phase 2 から）：U の外．Kernel の文の変更で U の brief（Kernel を変えない）の外．別の issue にするかを owner に聞く．U の test は部分文字列で見る（正しい）．
- Opus M3 = Neon Minor 1（U-K1 の tx の「一度だけ」は二度目の呼び出しを試さない）：採る．注に書く（rx が再呼び出しのなさを示し，tx の後の送信は `s1a_b5b_a_transmit_action_after_a_receive_failure_calls_no_stage`）．Neon の「U-K2 で cleanup_failures が空」を足したら落ちた：MockRadio は prepare に失敗した後の cleanup の Stop に `MR-25: not prepared` と答え，cleanup failure が一件残る（`test.refuse_make` の Err でも同じ．`lib.rs:3544`，Phase 2 から）．U の外の既存の欠陥なので assert はせず注に書き，owner に issue を聞く．
- Opus M4（`unknown key order` が CH-13 の `unknown field` の形と違う）：brief の文．着地で owner に見せる．
- Opus M5 = Neon Minor 3（KL-18 の Evidence に CH-13 がない）：採る．CH-13 と MR-44．
- Neon Minor 4（Python の test：要らない `\'`，hash なしの stage が validate であること，U-P3 に STAGE_HINT がないこと）：採る．
- 直しの再確認：Neon 単独（test・text・行）．

## 段 U の step-end code review（Astra high FAIL：Major 1，Minor 5．Neon PASS with minors：Minor 4）
- Astra Major 1（U-K3 は段が seed を無視しても通る．x3xx の LO の初期位相も seed で変わるので，異なる seed の capture は段なしでも違う）：採る．U-K3 を LO が決定的な `ideal` で：先に段なしで seed 7 と 8 の capture が同じことを確かめ，段ありで同じ seed は一致，違う seed は不一致．`lab.rs` の `context.rng` を固定の `SimRng` に置き換える行を足す．production の欠陥ではない（test の識別力）．
- Astra Minor 1（`unit` が最小の subnormal の対角 (d, d) で長さ √2 の (1, 1) を返す：`hypot(d, d)` が丸めで d）：採る．`n` が subnormal（または 0 でない入力で n が成分より小さくない）なら両成分を同じ 2 の冪で拡大してから正規化する．CH-13 の文と test（最小 subnormal の正負の対角）．
- Astra Minor 2（`check` の交互実行を test が固定しない：B を全部の後で C を処理する誤実装でも `SharedCounter` が捕まる）：採る．B の二回目以降の `process` が C の進みを観測したときだけ出力が変わる test の段と，交互をやめる mutant の行．
- Astra Minor 3（id・hash に TAB・CR・LF，hash `-` で `--list-stages` の一行三列が壊れる・組み込みと見分けがつかない）：採る（orchestrator の判断）．`stage::table` で id と hash の制御文字（TAB・CR・LF を含む）と hash `-` を EA-7 として拒む（文は着地で owner）．assemble と `--list-stages` の両方で test．
- Astra Minor 4 = Neon Minor 3（`--list-stages` が `builtin()` を作り直す）：採る．`table.len() − stages.len()` で組み込みの数を出す．
- Astra Minor 5（Python の注記が `--list-stages` を含む無関係な拒否にも付く）：採る．CH-13 の案内文 `(see the server's --list-stages)` で照らす．NX-3 は別のまま．lab の引数の拒否に注記が付かない test．
- Neon Minor 1（memory polynomial の test が k > 0 かつ m > 0 の係数を踏まない）：採る．`c[2][1]` を入れ `y[1]` が `|x[0]|^2` に比例することを見る．
- Neon Minor 2（`--list-stages` の重なりの test が stderr の文と stdout が空を見ない）：採る．`run_process` の出力を test できる形で（stdout/stderr を書く先を引数に取る内部 helper など，最小の形で）文の完全一致と stdout が空，`gain_table` の影も一件．
- Neon Minor 4（CH-13 の `RadiosCheck` の文が 125 行と 132 行で重複，Changes の行に `register_with_stages` が残る）：採る．
- 直しの再確認：Neon 単独（test と一つずつの分岐と文．並行・lock・lifecycle・設計に触れない）．
- 直しの再確認（Neon FAIL：Major 1，Minor 2）：Major 1（付け替えた行 U-15 の `new` が `&StageImpl` から `id` を move し compile しない．行の欠陥で production は健全）：採る（orchestrator）．`(&implementation.id, hash)`．Minor 1（EA-7 の `assemble` の文，`*Test:*`，二つの doc comment が新しい拒否を言わない）：採る．Minor 2（CH-13 の「control characters escaped」は `escape_debug` と違う）：採る．これは fix round の一回目の FAIL（行と text だけ）．次の再確認：Neon 単独．

## 着地の前の owner の決定（2026-12-20）
- 問い 1 拒否の文（CH-13 の三つ，EA-7 の重なりと制御文字，`--list-stages` の `<program>: EA-7:` と exit 2，例の段の引数）：この形．例の段の `unknown key <k>` は CH-13 の形 `` unknown field `<k>` `` に揃える（orchestrator の推し．gate の後に直して gate をやり直す）．
- 問い 2 `--list-stages` の出力（`<id>\t<hash>\t<kind>`，組み込みは `-`）と Python の注記 STAGE_HINT：この形．
- 問い 3 KL-18 (c)：この文．
- 問い 4 既存の欠陥二つ：issue にする（owner）．#164（拒否の理由が Debug の形），#165（prepare に失敗した MockRadio の `MR-25: not prepared`）．handoff と ledger の文は gate の後に issue 番号へ直す．
