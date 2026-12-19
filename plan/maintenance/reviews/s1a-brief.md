# S1a：`sim.radios` の reader・check，段の口と `gain_table`，Q8 の遅延 — brief（v3）

**危険：あり**．送信の index（`radiated` の `j`）と CH-12 の保持（`retire`，`fold`，受信の read floor）が読む遅延を，宣言値から適用値に変える．送信の予約と受信の publish に段（利用者の code も入る口）を差し，予約と publish に新しい失敗の道（MR-44）と，失敗の後の後始末（設計 §8.7 の印）を足す（AGENTS §9 step 1：identity と lifecycle と fake の境）．test plan（`test-plan.md`）と plan review が要る．
設計：`plan/maintenance/36-sim-impairments.md`（v6，step 0 を閉じた版）§4.1，§4.4〜4.6，§6.1，§6.3，§7，§8.7（後始末），§9，§10，§18 の S1a の行と「brief へ回した test」の S1a の行，§19 と末尾の owner の決定（Q3，Q8，Q9，Q-V5-1，Q-V5-3(2)，P8，N2）．処分：`36-dispositions.md`（A-B4，A-§6c，B3，M5，M3，O-12，O-EA16，Astra M1 ≈ Neon M1）．plan review の処分：`dispositions.md`（v1 → v2，再確認 v2 → v3）．
行番号は `main` の `aa923cc9` で読んだ（VERIFIED は読んだ，INFERRED は推論で確かめ方を添える）．書いた人：Opus（読むだけ），2026-12-19．
略号：`S/`＝`crates/ezsdr-sim/src/`，`M/`＝`crates/ezsdr-mock-radio/src/`，`R/`＝`crates/ezsdr-radio/src/`，`MT/`＝`crates/ezsdr-mock-radio/tests/`，`K/`＝`crates/ezsdr-kernel/src/`．

**v1 から変わったこと**：段の失敗の後始末（受信の印，送信は book を変える前に段を掛ける），1 Hz の格子と角度の畳み，reader が組み込みでない段を param のまま通す，重複の照合は `==`，prepare の検査を `medium.join` の前に，遅延の数え方（行ごと），既存の mutation の anchor の一覧，段の spec の文を S1a-3 へ，`/tmp` の写しでの mutant の実証を消す，test の規模（test plan §7）．
**v2 から変わったこと（一回きりの再確認．`dispositions.md`「再確認」）**：送信の段の乱数の名に burst の origin，送信の段は拒否の判定の前半（overflow と同期）の後，失敗の印を radio 一つ（`user_code_failed`．送信の失敗でも立つ）にして `advance` で受信の候補を積まない，`stop` の `advance(now)` の誤りでも `stop_at` まで進む，失敗した segment の終わりの書き方，`linear` の `t` を半分で引く．

## 1. 何をするか（推す形一つ）

S1a は三つを入れる．Kernel，UHD Provider，FakeDevice，Python は変えない（`v58_10` の禁止語を一つ足すだけ）．

**(A) Vocabulary（`ezsdr-sim`）**：`sim.radios` の一つの reader と validate の check（新しい **CH-13**），段の口（`Stage`），組み込みの表（`gain_table` だけ），lookup（`nearest`／`linear` と三つの分類），遅延の解決と rate の鍵．すべて純関数．
1. 文書の形（S1a で schema に入る鍵だけ．ほかは知らない鍵として拒む）：
   ```text
   sim.radios = { <radio: Ident>: { chain?: [string], tx?: { "<c>": TxChannel }, rx?: { "<c>": RxChannel } } }
   TxChannel  = { loop_delay_samples?: Delays, tx_delay_samples?: Delays, stages?: [Stage] }   loop と tx は同じ channel で排他
   RxChannel  = { rx_delay_samples?: Delays, stages?: [Stage] }
   Delays     = { "<rate_hz>": int }            鍵は正の整数 Hz の正規の十進（"1000000"．"01000000"，"1e6"，"0" は拒否）．値は 0 ..= 65 535
   Stage      = GainTable | Other
   GainTable  = { model: "gain_table", lookup: "nearest"|"linear", source?: string,
                  points: [{ frequency_hz: num, gain_db: num, db: num, deg: num }] }   gain_db と db は −400 ..= 400
   Other      = { model: <この server の表にある組み込みでない id>, …その model の param }   param は reader が読まず make に渡す
   ```
   `<c>` は論理 channel の番号（u16 の正規の十進）．**`frequency_shift_hz` は S1a では知らない鍵として拒む**（§18「鍵は実装する段で schema に入れる」：書いても効かない期間を作らない）．`frontend`，`reference_ppm`，`time_offset_ns`，v3 の `carrier` も同じ．S1a の表の組み込みでない model は test の段だけ（`with_stages`．U で server の表）．
2. reader `ezsdr_sim::radios::read(environment, table: &[StageImpl]) -> Result<Option<RadiosSpec>, String>`．誤りは `"CH-13: "` で始まり，**節の path を持つ**：外側（radio，向き，channel，`stages[i]`，`points[j]`）は手で歩き，**各階層で `is_object()` を照らす**（serde の derive は struct を JSON の配列からも読む：`S/channel.rs:69-71` の注．VERIFIED）．`gain_table` と channel の object は `deny_unknown_fields` の serde の struct で読み，未知の鍵は serde の文に path を前置き．`Other` は `model` が文字列で表にあることだけを照らし，object のまま（`Value`）持つ．値の範囲と形は手で照らして path つきの文にする（`ezsdr-sim` の依存は Kernel，serde，serde_json，schemars に固定：`crates/ezsdr-sim/Cargo.toml:10-14`．`serde_path_to_error` は使えない）．照らす順は JSON object の鍵の順（`serde_json` は `preserve_order` を使わない：`crates/ezsdr-kernel/Cargo.toml:13`．VERIFIED）で，最初の誤り一つを返す．拒否するもの：どこかの階層が object でない，compact な JSON が 1 MiB（`1 << 20` byte）超，radio 名が Ident でない，未知の鍵，`<c>` や rate の鍵が正規でない，遅延の範囲外と非整数，`loop_delay_samples` と `tx_delay_samples` が同じ channel に両方，`model` が文字列でない，表にない `model`，`gain_table` の `lookup` がない，`points` が空，点の重複，点が矩形の格子でない（`|points| ≠ |F|·|G|`），dB の範囲外．**重複は 1 Hz に丸めた `frequency_hz` と `gain_db` を `==` で比べる**（`-0.0 == 0.0` が重複になる．`to_bits` や `total_cmp` は使わない）．JSON は NaN と無限を運べない（`serde_json::Value` は持てない）ので「有限でない値」は範囲の照合に含め，別の分岐を作らない．`frequency_hz` と `deg` に範囲は置かない（4 で算術を閉じる）．
3. `RadiosCheck`（section `sim.radios`，validate だけ）：reader の誤りは一つの violation で，reason は reader の文そのまま（`CH-13: …`．CH-2 の二重の前置きはしない）．通れば radio 名ごとに，per-fragment の構成の鍵にない名を `CH-13: <name> names no fragment of this Run` で（`S/channel.rs:102-110` と同じ形）．`register` は seed，faults，channel，radios の順に登録し，`vocabulary().checks` に `sim.radios` を足す（`S/lib.rs:80,85-91`）．check は組み込みの表だけを持つ（`RadiosCheck::builtin()`．U で server の表を渡す）．
4. lookup（`radios.rs` の純関数．`Class::{Exact, Interpolated, Outside}` と値）：軸は常に二つ（`frequency_hz`，`gain_db`）．**周波数は問いも表も `f64::round` で整数 Hz にしてから比べ，補間もその上で**（設計 §10「tune 後の 1 Hz の格子」．ideal の周波数は連続：`R/channels.rs:874`）．値が一つの軸では，その値ちょうどが Exact，ほかは Outside（端の値を使う）．軸ごとに：格子の値ちょうど→Exact，範囲の中→Between，外→Outside（端の点．外挿しない）．全体は Outside が一つでもあれば Outside，なければ Between が一つでもあれば Interpolated，ほかは Exact（`nearest` で点の間に落ちても Interpolated と数える：§10）．`nearest` は軸ごとに一番近い格子の値（等距離は小さい側）．`linear` は軸ごとに，問いを格子の端に抑えてから `t = (x/2 − x0/2)/(x1/2 − x0/2)`（`x1 − x0` は ±1e308 Hz に広がる表で無限になる．2 の冪で割っても丸めは変わらないので普通の表の `t` は `(x − x0)/(x1 − x0)` と bit で同じ），`db` は線形，`deg` は **各値を先に `w(v) = (v + 180).rem_euclid(360) − 180` で `[−180, 180)` に畳み**，`d = w(w(v1) − w(v0))`，`w(v0) + t·d`（差がちょうど 180 なら −180 の向き）．二軸は **周波数の軸を先に**（g0 と g1 の行それぞれ），次に gain の軸．算術：問いの周波数はどの profile でも 0〜10^12（`R/channels.rs:874`），丸めた周波数の隣の差は ≥ 1，gain の隣の差は ±400 の中の異なる f64 で > 0，`deg` の差は畳んだ後 ±360 未満，`t` は半分で引くので周波数の差が f64 を越えても有限．よって `t` と値は常に有限（範囲の拒否を足さない）．
5. `gain_table` の値：係数 `g = (10^(db/20)·cos(deg·π/180), 10^(db/20)·sin(deg·π/180))` を各 sample に `(x.re·g.re − x.im·g.im, x.re·g.im + x.im·g.re)` で掛ける（この式の順を参照 model と揃える）．db 0，deg 0 は値が `==` で恒等（符号つきの 0 は変わりうる．wire の code は同じ：`quantize(-0.0) == quantize(0.0)`，`crates/ezsdr-hostmem/src/lib.rs:86-94`．恒等の分岐は作らない）．
6. 段の口（`S/stage.rs`．§7.1 の形）：`Iq { re, im }`（演算は U），`Why { Burst, Start, Overrun, Gap }`，`#[non_exhaustive]` の `Begin { why, at: RootInstant, rate: Rational（sample/s），frequency_hz, gain_db }`，`Place { radio, direction（Kernel の `Direction`：`K/stream/block.rs:20`），channel }`，`StageContext { place, rng }`，それぞれ `::new`（crate の外で作るため），`trait Stage: Send { begin, process, memory() -> usize { 0 } }`，`#[non_exhaustive] enum Make { Stage(fn(&Value, StageContext) -> Result<Box<dyn Stage>, String>) }`（`FrontEnd` は C），`#[derive(Clone)] StageImpl { id, hash, make }`，`builtin() -> Vec<StageImpl>`（`gain_table`．hash は使わない．環境は組み込みに `hash` を書けない：未知の鍵）．`make` に渡す `Value` は `gain_table` では reader の型から作り直さず元の object，`Other` では元の object．
7. 遅延と rate の鍵：`rate_key(rate: Rational) -> u64` は `num/den` の四捨五入（半分は上）．`delay(table: Option<&Delays>, key, declared) -> (applied, Source::{Measured, Declared}, outside: bool)`：表があってその鍵があれば Measured，表があって鍵がなければ Declared と outside，表がなければ Declared．
8. `Medium::has_joined(&Ident) -> bool`（`S/channel.rs:357-362` の隣．CH-7 に一文）．
9. schema `schemas/sim/radios.v1.json`（`document_schemas` に `"radios"`：`S/lib.rs:192-197`．`EZSDR_UPDATE_SCHEMAS` で生成，`se_12_schema_freeze` が凍らせる）．`Stage` は `model` で分ける `oneOf`（`gain_table` は閉じた形，ほかは `model` を持つ開いた object）．

**(B) Q8 の遅延（MockRadio）**：capability（`path_delay_samples`）は宣言値のまま（owner Q-V5-1）．Mock は prepare で，stream を持つ各 channel の stream の rate の鍵で表を引き，**`ChannelModel.path_delay_samples`（送信）と `RxChannelModel.path_delay_samples`（受信）に適用値を入れる**．`radiated` の `j`（`M/channel.rs:223`），`retire`（`:147`），`fold`（`:125`），受信の antenna（`M/lib.rs:822`）と read floor（`M/lib.rs:2737`）はこの一つの field を読む（VERIFIED）ので，適用値が五か所に同じに効く．値を二か所に持たない．stream のない channel は宣言値（行も数えもない）．rate と channel の所属は Run の間変わらない（Kernel が Session の変更を拒む：RM-21 `design/07-radio-model.md:271`．送信は `M/lib.rs:2866` の注．VERIFIED）ので，prepare で一度引けば足りる．**表があって rate がなければ宣言値に戻し，その行一つにつき `impairment_outside` を一つ**（prepare で一度．一つの stream の二 channel が両方戻れば 2．設計 §10 の「遅延は stream ごと」は「burst ごとでなく stream の rate で一度」と読む）．`loop_delay_samples` は送信の適用値になり，受信は自分の宣言値（今のどの profile も受信 0：`R/x3xx.rs:216`，`R/channels.rs:880`）か `rx_delay_samples`．送受の rate が違う Run の `loop_delay_samples` の鍵は送信の rate（§4.1）．

**(C) 段の適用（MockRadio）**：
- **送信（予約時，§6.1）**：今の `let refusal = if … else if … else if switch { receive_switch } else if unplaced { … } else { accept }` の連鎖（`M/lib.rs:2349-2380`）は，先頭二つ（overflow：`:2349`，同期：`:2351`）が純粋な判定で，`receive_switch`（`:2354`）と `record.accept`（`:2366-2376`）が book を変える（VERIFIED）．**連鎖を二つに分ける**：(a) `let refusal = if start_v.is_none() || end.is_some_and(|end| end.is_none()) { overflow } else if <同期> { … } else { None };`（N74S5-TXCNT-EARLY の `let refusal = if start_v.is_none()` と N95-07・N95-08 の `if start_v.is_none() || end.is_some_and(|end| end.is_none()) {` は文字どおり一度），(b) **(a) が `None` のときだけ** 段を channel ごとに列の順で掛ける（overflow の burst は `start_v` がなく `Begin.at` を作れない．同期前の burst に段を掛けると，有限でない段が拒否を Run の失敗に変える），(c) (a) が `None` なら今の `switch`／`unplaced`／`accept` の判定（N95-13 の `Err(SwitchRefusal::TimeOverflow) => Some(overflow.into()),` はそのまま），続く `if let Some(reason) = refusal {`（N47S5-116）は一つ．(c) で拒まれる burst（受けられない switch，`unplaced`，重なり）にも段は一度掛かる（`accept` は判定と予約が一つの呼び出しなので前もって判定できない）が，出力は捨て，数えない（instance は burst ごとで外に残らない）．(a) より前の book の操作は冪等の `record.prune` と `settle_switches`，読むだけの `place*`／`switch_boundary`（`:2276-2343`．VERIFIED）．受けたら出力を segment に入れ（`let (samples, clipped) = decoded;` の `decoded` を段の出力で置き換える：`:2392-2394` の行は文字どおり残す），数える．**instance は burst ごとに `make` で作る**．`StageContext.rng` は `SimRng::new(seed, "sim.stage/<radio>/tx/<c>/<i>/<origin>")`（§7.3，SE-6）．**`<origin>` は burst の最初の sample の送信 stream の label**（`handle_tx_burst` の `start`：switch では予見した境．clock の `origin` ではない．i64 の十進）．burst ごとに違う列になり，間の burst の拒否や取消に依らない（設計 §7.2「状態も乱数も burst の中だけ」．36 §7.3 の文は landing で直す）．`begin(Burst)` の `at` は burst の最初の sample の瞬間（`start` の），`frequency_hz`・`gain_db` は予約時の staged の値（`M/lib.rs:2399-2412` の `values` の塊を段の前へ移す．MR-33：送信の値は予約で写す，`design/09-mock-radio.md:221`．その間に staging は変わらない：`receive_switch`，`accept`，`settle_switches` は book だけを触る，`:2463-2475`．VERIFIED）．入力は `D(Q(x))`（`tx_clipped` は段の前のまま），出力は f32 に丸めて segment に入れる．65 536 sample ずつ chunk で `process` を呼ぶ（送信の段は因果なので chunk は結果を変えない．f64 の写しを channel 全体で持たない）．repeat は列の記憶 `M = Σ memory()` から `P = ⌈M/L⌉ + 1` 周期を流して最後の一周期を保存する（§6.1．M = 0 なら一回）．段が一つもない channel は今の道（bit で同じ）．
- **受信（publish 時，§6.3）**：instance は (論理 channel，列の位置) ごとに prepare で一度作り，Run の間持つ．乱数は `make` で一度渡す `SimRng::new(seed, "sim.stage/<radio>/rx/<c>/<i>")`（origin を付けない：instance と列は Run の間一つで，`dc_notch` が start を越えて状態を保つ §7.2 と揃う．`Begin` に乱数を足さない）．`Rx` に **`begin: Option<Why>`** を足す：`rx_begin`（`M/lib.rs:1753-1790`）で `Some(Start)`，`apply_rx_fault` の `lost > 0`（`:960-972`）で Overrun（`RxOverflow`）か Gap（`RxSequenceError`）．強さは Start > Overrun > Gap で強い方を残す（同じ gap に二つの fault が重なれば flags は OR で重なる：`:964-969`）．`publish_rx` は begin が立っていれば，各 channel の段に `begin(why)`（`at` はその block の最初の sample の瞬間，`frequency_hz`・`gain_db` はその瞬間の受信の timeline，`rate` は segment の rate）を呼んでから降ろす．`BlockFlags` から Why を作らない（RM-38 の `GAP_FLAGS` は begin ではない：§5）．**`publish_rx`（`:812-836`）は channel ごとに二つの loop にする**：一つ目は今の式のまま「field → LO 位相 → gain」を block の分だけ `Vec<Iq>` に作り（head の sample も計算する），列の順に `process`，二つ目で「head の 0 → f32 → 飽和の数え → `Q`」．**段のない channel も同じ二つの loop を通る**（道を二つにすると anchor が二度現れる．head の sample は今も field を引いてから 0 にするので値は同じ：`:826-827`．VERIFIED）．RM-38 で捨てる block も計算してから捨てる（状態は進む）．
- **数える**：組み込みの段の lookup の分類を Mock が `ezsdr_sim` の同じ関数で得る（trait に数える口を足さない）．送信は受けた burst ごと×channel ごと×表の段ごとに一回（後で取り消されても戻さない．拒否された burst は数えない），受信は `begin(Start)` ごとに一回（Overrun と Gap では数えない）．Interpolated → `impairment_interpolated`，Outside → `impairment_outside`．
- **有限でない出力**：各段の `process` の後に出力を照らし，有限でなければ **最初に有限でなくなった段** を名指して ModuleError（`MR-44: sim.radios.<radio>.<tx|rx>.<c>.stages[<i>] (<model>) gave a non-finite sample`）．後ろの段が値を上書きしても見逃さない．送信は f32 に丸めた後も照らし，無限なら最後の段を名指す．head の sample と repeat の warm-up の周期の出力も照らす（0 にする前，捨てる前）．受信の f32 の無限は今どおり飽和として数える（Q が飽和させる．MR-36）．
- **失敗と後始末**（設計 §8.7 と揃える．Kernel は `step` の誤りで Run を `Failed { run }` にし，abort で Provider の `stop` を呼ぶ：`K/coordinator/ending.rs:409-431`，KC-30 `design/06-kernel-coordinator.md:394-396`）：
  - **印は radio に一つ**：MockRadio に `user_code_failed: bool`．段（送信も受信も）を呼ぶ前に立て，その burst か block の全 channel の段が通れば降ろす（panic でも残る．`catch_unwind` は要らない）．送信の失敗でも立つので，その後の後始末で同じ radio の受信の段も呼ばれない（設計 §8.7「止まった radio は利用者の code を二度と呼ばない」）．S2 の `field` の失敗（MR-45）も同じ印に載る．
  - 送信：段の誤りは book を何も変えずに `Err` で返る（上の (b)）．Action の行は書かない（Run が終わる．`reject_action_at(…)?` の `Err` と同じ扱い）．後始末で送信の段は呼ばれない（段は予約でしか呼ばない）．
  - 受信：**印が立っていれば `emit_rx_until` は先頭で `Ok(false)` を返し**（publish も段も呼ばない），失敗した block は publish されない．cursor は進まない（`:761-762`）ので abort の cut は失敗した block の最初の sample（`undelivered`：`:1581-1582`）．
  - **`advance`（`M/lib.rs:2602-2700`）**：印が立っていれば受信の候補（fault，`RxBegin`，Tune）を積まない（候補を積む二つの `if self.started {`（`:2607`，`:2620`）を `if self.started && !self.user_code_failed {` に．emit の `:2642` と末尾の `:2690` はそのまま）．積めば，publish が落ちた tick に残った候補が `stop(Abort)` の `advance` で処理され，新しい segment が始まり（clock の宣言，`rx_stops_applied` がもう一つ），fault の行が `applied: true` と `lost` で書かれる（`:929-976`，`:1753-1790`．VERIFIED）．積まなかった fault は `stop_at` の `record_pending_faults`（`:994-1002`）が `applied: false, lost: 0` で書く．device loss の fault も積まない（Run はもう失敗している．MR-20 の道は印のない Run で今のまま）．送信の held burst は今どおり開く（利用者の code を呼ばない）．anchor：N47S5-132（2602），N47S4-54（2631），F24（2635），P566（2669），I145-16（2700）．
  - **`stop`（`:3127-3148`）**：`advance(now)` の誤りが DeviceLost でなく印が立っていれば，誤りを覚えて先へ進み，`stop_at` を走らせてから覚えた誤りを返す（今は `other?` で `stop_at` に届かず，`stop_tx`，`rx_finish`，`release(Floor::Never)` を飛ばす：`:3131-3137`．VERIFIED）．印のない誤りは今どおり `other?`．F26（`self.refuse_actions(now);` と `return Ok(());`：3143）と P565（`self.stop_at(mode, now, "MR-25: cancelled by stop", seq, ezsdr_radio::CancelReason::ProviderStop)`：3147）は文字どおり残す（`let stopped = self.stop_at(…);` の形で）．
  - `stop_at` の orderly の `emit_rx_until(k, now)?`（`:1598-1601`）は最初の誤りを覚えて残りの stream を続け（印は radio に一つなので，残りの stream の段も呼ばない），**関数の最後**（`release(Floor::Never)`（`:1610`）と，abort の `started = false` か orderly の drain の wakeup（`:1612-1618`）の後）で返す．
  - **誤りを返すのは最初の失敗が起きた呼び出しだけ**：`step` で落ちた後の `stop(Abort)` は `advance` が何も publish しないので `Ok` で，`rx_finish` と release まで進む（KC-30 の Run の失敗に二つ目の `CleanupFailure` を足さない）．`stop` の `advance(now)` か orderly の Stop の最後の publish で初めて落ちれば `stop` が誤りを返し，KC-30 の CleanupFailure になる（設計 §8.7 の 4 点目）．
  - **失敗した segment の終わり**：その line の cut．abort の Stop の前に何も切らなければ失敗した block の最初の sample（`undelivered`），計画に次の `start_rx` などの cut が先にあればその cut（`advance` の末尾の `rx_settle`（`:2697-2699`）と `rx_finish` が line の cut で閉じる：`:1659-1715`），orderly の Stop なら Stop の cut（End を `delivered: None` で予約した後で emit が落ちる：`:1576-1601`）．失敗した block から cut までの sample は publish されず gap の印もない．それを告げるのは Run の失敗（MR-44，KC-30）で，MR-44 の文に書く．INFERRED（読みから）：test plan `s1a_b5b` の (2)，(3)，(5) が確かめる．
  - `cleanup` は印を降ろす（次の Run は新しい instance）．
- **表**：MockRadio は `stages: Vec<StageImpl>`（既定 `builtin()`）を持ち，`with_stages(Vec<StageImpl>)` で後ろに足す（`with_medium` の隣：`M/lib.rs:596-601`．U で server が使う．S1a は test の段を入れるのに使う）．prepare は reader に同じ表を渡し，設定された段を一度ずつ `make` して，拒めば `MR-44: <path> (<model>): <make の文>`（受信の instance はそのまま持ち，送信のは捨てる）．

**(D) prepare と arm の拒否（MR-44）と Manifest**：
- prepare：**`sim.radios` の検査はすべて，`medium.join`（`M/lib.rs:2957`）と section の書き換えより前**（拒否された prepare が medium に入ったまま残らない）．順：reader（誤りは `MR-7: ` ＋ reader の文．CH-1 と同じ扱い：`M/lib.rs:2903`）→ `sim.radios` が自分を名指し `sim.channel` がない → `MR-44: sim.radios.<radio> needs sim.channel, which this Run does not have`（`sim.channel` のない分岐 `:2904` でも読む）→ 自分の layout にない channel → `MR-44: sim.radios.<radio>.tx.3: the layout has 2 transmit channels` → 段の `make` → 遅延の解決と channel model → `medium.join` → `delays` の行と数え．
- arm（`M/lib.rs:3001-3007` の CH-7 の後）：channel mode の Mock は，`sim.radios` の名で medium に入っていないものを集め，あれば `MR-44: sim.radios names <names, comma-separated>, which did not join its medium`．
- Manifest（**推す (a) で書く．owner の答え待ち：§10 Q1**）：新しい section `ezsdr.radio.mock.delays`（構築時から `[]`．**channel mode の prepare で常に**，受信 0..n，送信 0..n の順に，stream を持つ channel ごとに一行 `{direction, channel, rate_hz, declared, applied, source}`．`sim.radios` の有無によらない）．`stats` に `impairment_interpolated`，`impairment_outside`（構築時から 0：`M/lib.rs:538`．`"tx_stops_applied": 0, "rx_stops_applied": 0}` の anchor を割らない位置に）．

## 2. 変える所

| # | 段 | file（行は `aa923cc9`） | 変えること | tag |
|---|---|---|---|---|
| 1 | 1 | `S/lib.rs`：`mod`（5），`vocabulary`（80），`register`（85-91），`document_schemas`（192-197），doc（84） | `pub mod radios; pub mod stage;`，checks に `sim.radios`，`RadiosCheck::builtin()` を四番目に，`"radios"` の schema | VERIFIED |
| 2 | 1 | 新 `S/radios.rs`，新 `S/stage.rs` | §1 (A) の 1〜7 | — |
| 3 | 1 | `S/channel.rs`：`missing`（357-362）の隣 | `has_joined` | VERIFIED |
| 4 | 1 | `schemas/sim/radios.v1.json` | 生成 | — |
| 5 | 2 | `M/lib.rs`：`sections`（533-542） | `delays` の section と二つの counter．anchor：N55A-62（538），N55B-106（541） | VERIFIED |
| 6 | 2 | `M/lib.rs`：`prepare` の stream の loop（2850-2870） | stream ごとの ratio を残す（遅延の rate の鍵に使う）．anchor：P485（2856），N49F-15〜17（2867），N55B-99（2868） | VERIFIED |
| 7 | 2 | `M/lib.rs`：`prepare` の channel mode（2903-2962） | §1 (D) の順．適用値を `RxChannelModel`／`ChannelModel` に（2929，2942 の行は文字どおり残し，その後で `delay` を影にする）．anchor：P162（2905），SM-1（2912），P160（2920），P158（2924），P171（2942），P164・P174（2957），P161（2958） | VERIFIED |
| 8 | 2 | `M/lib.rs`：`arm`（3001-3007），`ChannelMode`（167-176） | `sim.radios` の名を `ChannelMode` に持ち，arm で MR-44 | VERIFIED |
| 9 | 2 | `M/channel.rs`：`ChannelModel.path_delay_samples`（89），`RxChannelModel`（252）の doc | 「適用値（MR-44）」 | VERIFIED |
| 10 | 3 | `M/lib.rs`：MockRadio の struct と `with_stages`（596-601 の隣），`user_code_failed` | 表，印（radio に一つ） | VERIFIED |
| 11 | 3 | `M/lib.rs`：`handle_tx_burst`（2343-2412） | `values` の塊（2399-2412）を段の前へ，拒否の連鎖（2349-2380）を (a) overflow と同期，(b) 段（(a) が拒まなければ．印を立てて降ろす），(c) `switch`／`unplaced`／`accept` に分ける（§1 (C)），数え（受けた後），有限の確かめ．anchor：N47S5-33（2343），N74S5-TXCNT-EARLY・N95-07・N95-08（2349），N95-13（2361），N55B-101・103・116（2376），N47S5-116（2382），N74S5-TXCNT-HELD（2393-2394），PE-30・PE-34（2421），N47S4-47（2425），I162-10（2434），N47S4-18b・E1-K3（2436），N47S5-38（2440） | VERIFIED |
| 12 | 3 | `M/lib.rs`：`Rx`（192-221），`rx_begin`（1753-1790），`apply_rx_fault`（929-976），`emit_rx_until`（734-799），`publish_rx`（801-836），`advance`（2602-2700） | `begin: Option<Why>`，印の guard，publish の二つの loop，`advance` で印が立てば受信の候補を積まない（anchor：N47S5-132（2602），N47S4-54（2631），F24（2635），P566（2669），I145-16（2700））．anchor：P156・N74S5-RXQ-PRE（823），S4A-29（822），P1400（825），S4A-27・S4A-56（827），N74S5-RXQ-F64（829），N74S5-RXCNT（830），N74S5-RXQ・N74S5-RXQ-IM（833），J08（956），N108-34（958），S4A-57（961），S4A-40（962），F30（974），S4A-28・I150-1（1768-1769），`emit_rx_until` の N126-M01〜M12，N108-52・53，I150-2・8，N74S2-MOCK-ONCE（766-794） | VERIFIED（`mutations.json` を空白を潰して照合） |
| 13 | 3 | `M/lib.rs`：`ChannelMode` | 受信の instance（論理 channel ごとの `Vec<Box<dyn Stage>>`）と送信の段の記述 | — |
| 14 | 1〜3 | test：`crates/ezsdr-sim/tests/sim_vocabulary.rs:21`（`se_01_*` は四つの check に．名は変えない），新 `crates/ezsdr-sim/tests/sim_radios.rs`，`MT/mock_channel.rs` の `Options` に `stages`，新 `MT/mock_channel/radios.rs`，`MT/mock_channel/segments.rs` の driver s1，s3，s4a，s13，t1 に環境の引数，`MT/mock_radio.rs:756`（section の名に `delays`），`crates/ezsdr-acceptance/tests/x3xx.rs`（D4 の UHD 側），acceptance の Kernel 経由の test（B5c），`crates/ezsdr-acceptance/tests/v58.rs:110`（禁止語に `"sim.radios"`） | test plan | VERIFIED（場所） |
| 15 | 1〜3 | spec と KL | §9 | — |
| 16 | 1〜3 | `plan/maintenance/tools/mutations.json` | 新しい行 `S1A-n`（test plan §5） | — |
| 17 | 3 | `M/lib.rs`：`stop_at`（1563-1620），`stop`（3127-3148），`cleanup`（3150-3177） | orderly の `emit_rx_until` の誤りを覚えて関数の最後で返す，`stop` の `advance(now)` の誤りも印が立っていれば覚えて `stop_at` の後で返す，`cleanup` で印を降ろす．anchor：F27（1565），RX1-20（1581），N108-33（1582），P145（1587），F29（1588），N55A-66（1603），I144-24（1610），F26（3143），P565（3147） | VERIFIED |

**anchor の規則**：上の anchor は変える関数の中にある既存の行で，どれも文字どおり一度だけ残す（`rules.py` が照らす）．どうしても変えるなら同じ sub-step で行を直し，その行の filter の test が殺すことを `remote_mutate.py` で確かめる．各 sub-step の終わりに `rules.py --base <段の始まり>` が 0 件．
変えない所：`TxPlan::{admit, retire, fold}`，`radiated`，`read_floor`，`Medium::{field, horizon, release}`，capability の木（`R/channels.rs:561,685`），`coerce`，RM-41 の record．UHD Provider，FakeDevice，`ezsdr-server`（U で表を渡す），Python．

## 3. 操作の列と期待

数：1 GHz の root．x3xx の 1 MS/s は ratio 1 000，送信の宣言 45，受信 0（`R/x3xx.rs:213-216`）．ideal は宣言 0（`R/channels.rs:880`），LO 位相 0，head なし（MR-34，MR-35）．

| # | 列 | 期待 | tag |
|---|---|---|---|
| D1 | x3xx loopback 1 MS/s，`tx.0.loop_delay_samples {"1000000": 44}`，burst を一つ | 受信が送信 sample 0 を聞く sample は上書きなしより一つ早い（44）．`delays` に `{tx,0,1000000,45,44,measured}` と `{rx,0,1000000,0,0,declared}`．`impairment_outside` 0．capability `radio.tx.c0.path_delay_samples` は `One(45)` のまま | 道は VERIFIED（`M/channel.rs:223`）．実機の 44 は `plan/phase8/54-mock-vs-x310-facts.md:110` |
| D2 | D1 の表で送受 2 MS/s | 適用 45，source `declared`，`impairment_outside` が 1（prepare で一度．burst を何度送っても増えない） | — |
| D3 | 送信 2 MS/s，受信 1 MS/s，`{"2000000": 36, "1000000": 44}` | 送信の適用 36（鍵は送信の rate）．受信 rate の誤差は数えない（KL-16） | §4.1 |
| D4 | Spec の制約 `radio.tx.c0.path_delay_samples == 44`，上書き 44 | x3xx の Mock は `MR-7: rejected requests`（coerce は環境を持たない：`K/module_api.rs:1268`），`== 45` は受ける．UHD（Fake）の `coerce` も同じ答え．Description は上書きの有無で同じ | VERIFIED（`M/lib.rs:2830-2833`，`R/channels.rs:963-971`，Q-V5-1） |
| D5 | i144 の場面（短い burst の列，repeat と Stop，Stop の cut，分数の rate，600 burst の gain の変更）を，ideal の `tx_delay_samples` 37 と `rx_delay_samples` 5 で | 最初に聞こえる sample が 37＋5 遅れる．pin した Run（何も捨てない）と bit で同じ受信．保持の数は上限の中 | 仕組みは VERIFIED（`segments.rs:1-5`） |
| D5b | ideal，37 と 5 で，宣言値（0）なら捨て適用値なら残す瞬間：marker の末尾，gain の変わり目，受信の floor | その round の保持の数と timeline の変化の数が適用値の分を残す．その後の受信が正しい | `M/channel.rs:125,147`，`M/lib.rs:2737`（VERIFIED） |
| D6 | ideal，`tx_delay_samples` と `rx_delay_samples` を乱数で，有限の burst を一つずつ予約し，前の burst の終わりの後で送信 gain を変える | 受信 sample `k` ＝ 送信 label `⌊(a − o_t)/T⌋ − n_tx` の値（`a = o_r + kT − n_rx·T`）× gain（その burst の値）．更新の拒否は 0 | 式は MR-32，MR-35．更新の拒否は RM-21（VERIFIED `M/lib.rs:2591-2596`） |
| D7 | `loop` と `tx` を同じ channel に．遅延 −1，65 536，1.5，鍵 `"1e6"`，`"01000000"`，`"0"` | validate で CH-13（path と範囲を言う）．0 と 65 535 は通る | — |
| D8 | `sim.radios` が自分を名指し，`sim.channel` がない | prepare で MR-44 | §6.3 末尾 |
| D9 | `tx.3` を 2 channel の layout に | prepare で MR-44．medium に入らない | — |
| D10 | `sim.radios` が `ghost`（入っていない名）を名指す | 全 Mock が arm で MR-44．validate は `ghost` が fragment なら通す（KL-20） | CH-7 と同じ形 |
| W1 | `a`（c1 だけが stream の位置 0）と `b` に別の係数と遅延 | 各 radio・各論理 channel に自分の値．行の `channel` は論理番号 | `M/lib.rs:818-833`（VERIFIED） |
| G1 | 送信 `gain_table`（db −6，deg 30），段 `Add` と二段 | 受信が係数ちょうどで変わる．段の順を入れ替えると違う | — |
| G2 | 受信 `gain_table` | 同じ．雑音にも掛かる（gain の後） | MR-35 の順 |
| G3 | `linear` の表 g∈{0, 20}：gain 10，0，30 の burst | Interpolated 1，Exact（数えない），Outside 1．`nearest` も同じ分類 | §10 |
| B1 | 有限の burst を三つ（記憶 1 の段） | 各 burst の最初の sample に前の burst の寄与がない．instance の番号が burst ごとに違う | — |
| B2 | repeat L=4，記憶 5 の段 | 保存した一周期は，長い周期の配列に段を掛けた定常の一周期と bit で同じ | §6.1 |
| B3 | 重なりで拒否された burst，受けられない switch，同期前の burst，switch（MR-42），Stop で取り消された予約，空の stream で gain を変えた次の burst，二つの burst の乱数 | 重なりと受けられない switch は段が一度呼ばれるが数えず出力も残らない．同期前の burst は段が呼ばれない．switch は新しい burst で begin．取り消しは数えたまま．段は予約の round で呼ばれ，`gain_db` は予約の値．乱数の名は burst の origin を持ち，間に拒否された burst があっても次の burst の列は変わらない | MR-16，MR-42，note 47，§7.2 |
| B4 | 受信：start，Stop と再開，overflow，sequence error，同じ gap に overflow と sequence error，Full link の discard | begin は segment ごとに Start，overflow の後に Overrun（head も），sequence error の後に Gap，重なれば Overrun，discard では begin なしで状態が進む．instance は Run の間一つ | 道は VERIFIED（`M/lib.rs:765-789,957-972,1753-1790`） |
| B5 | 有限でない値を出す段（送信，受信，中間の段，f32 の無限，head，warm-up），同期前の burst の壊れた段，失敗の直後の瞬間に次の segment と overflow，`stop` の `advance` での最初の失敗 | 送信は book を変えずに `step` が MR-44，その後の後始末で受信の段も呼ばれない．同期前の burst は MR-16 の拒否のまま．受信は `step` が MR-44，その後の `stop(Abort)` は段を呼ばず `Ok` で `rx_finish` と release まで，新しい segment も適用された fault もない．`stop` の `advance` か orderly の Stop の中で初めて落ちれば `stop` が MR-44 で，`rx_finish` と release は済んでいる．panic でも同じ．Kernel 経由で `Failed { run }`，reason `KC-30: radio: MR-44: …`（送信と受信） | KC-30 `06:394-396`，§8.7 |
| P1 | `sim.radios: {"radio": {}}`，また恒等の `gain_table` | 受信の code，section（`delays` を除く），event が `sim.radios` なしと同じ．環境なしは既存の golden のまま | — |
| S59 | 同じ Action 列を，段と遅延の有無で | admission，`rejected`，`bursts`，`segments`，`switches`，`faults`，event，block の header が同じ（sample の値，`rx_clipped`，`impairment_*`，`delays` を除く） | §18 の S1a の列（Vision §59） |

## 4. 拒否と EA-16，user spec

- 新しい拒否はどれも今の `RunEnded` の道に乗る（`36-sim-impairments.md` §4.6 の照合．VERIFIED：validate の違反は `KC-7: not admitted: …`（`K/coordinator/pipeline.rs:299-301`），prepare は `KC-12: fragment <id>: …`（`design/06-kernel-coordinator.md:240`），arm と実行中は KC-30（`06:396`），Python は `RunEnded`（EA-10 `16:88`，EA-16 の例外の表 `16:157`，EA-5 `16:39`））．新しい例外の型，Python の行，EA の文の変更はない．知らない model の一行（EA-10d）は U．
- validate（CH-13）：§1 (A) 2 の形の拒否と名の照合．文は path → 何が悪いか → 許す値（`CH-13: sim.radios.radio.tx.0.loop_delay_samples.1000000: -3 is not in 0 ..= 65535`，`CH-13: sim.radios.radio.rx.0: unknown field "carrier", expected one of …`，`CH-13: sim.radios.radio.tx.0.stages[1]: lookup is required ("nearest" or "linear")`，`CH-13: sim.radios.radio.tx.0.stages[0]: model lab.cubic is not in this server`，`CH-13: sim.radios.radio.tx.0.stages[0].points[1]: must be an object`）．
- prepare（MR-44）：`sim.channel` がない，layout にない channel，段の `make` の拒否．arm（MR-44）：medium に入っていない名．実行中（MR-44）：有限でない出力．
- 拒否しないもの：点の外（数えるだけ．Q3），測っていない rate（宣言値に戻して数える．Q8），綴りを誤った節の名（SB-31）．**MockRadio のいない Run**（UHD だけ）：validate の CH-13 は Mock の有無によらず走る（server は `sim` の check を登録する：`crates/ezsdr-server/src/catalogue.rs:82`，Kernel は validate で check を回す：`K/plan/validation.rs:41`．VERIFIED）ので，形の誤りと fragment でない名は拒まれる．形の正しい文書は誰も適用しない（KL-20 に足す）．
- 変わる user に見えるもの：KL-16（遅延），KL-20（一行），新しい KL（X310 の DC 除去）．Manifest：`ezsdr.radio.mock.delays` と二つの counter（MR-27 の「九つの section」が十に）．capability と Spec の受け入れは変わらない（Q-V5-1）．

## 5. 状態機械の規律と禁止

- 遅延は channel model の一つの field に一つの値（適用値）．`retire`，`fold`，read floor に宣言値を読ませる別の道を作らない．宣言値は capability と `delays` の `declared` にだけ（`mech:fact-stated-twice-in-spec` の code 版）．
- 受信の begin は `Rx.begin` 一つで持つ．`BlockFlags`（`GAP_FLAGS` は RM-38 の discard でも立つ：`M/lib.rs:777`）や `head_until` から Why を作らない（合成の状態に二つ目の意味を載せない）．
- 利用者の code の失敗は `user_code_failed` 一つ（radio に一つ）で持つ．cursor や `running` を失敗の印に使わない（publish の成功と失敗を一つの値に重ねない）．印は段を呼ぶ前に立て成功で降ろす．後始末の道（`emit_rx_until` の guard，`advance` の受信の候補，`stop` と `stop_at` の続行）は印だけを見る．
- 送信の段は拒否の判定の純粋な前半（overflow，同期）の後，book を変える前に掛ける．段の誤りの後に半分だけ予約された book（record に受けた予約があり，segment も held もない）を作らない．
- lookup，分類，遅延の解決，rate の鍵は `ezsdr-sim` の純関数に一つ．Mock はそれを呼ぶだけで，同じ規則を書き直さない（`mech:radio-rule-implemented-twice`）．UHD は段を持たないので Provider 間で共有する規則はない．
- 組み込みの表は reader が作った型だけから使う．Mock が `serde_json::Value` から表を読み直す道を作らない（`mech:invariant-outside-type`）．
- 段はどの lock も持たずに呼ぶ：送信は `shared.plan()` を取る前に計算し，受信は `field` が返った後（Medium の lock の外．`S/channel.rs:370-386`）．
- 失敗を値に潰さない（`mech:failure-collapsed-into-value`）：段の有限でない出力を 0 や飽和にしない（quantizer は NaN を黙って 0 にする：`crates/ezsdr-hostmem/src/lib.rs:86-89`）．表の外と測っていない rate は数えて Manifest に出す．
- `delays` の行は layout の channel の数で抑えられる（`mech:per-run-list-unbounded` にならない）．RM-42 の数え上げには入れない．
- 前の誤りの型：#144（保持が path delay を読み違えると受信が変わる → D5 を pin の差分で，D5b を瞬間で），#74 S5（`Q` の位置 → 受信の段は gain の後，`Q` の前），stage 4a の head（head の数え方 → head の sample も段に流す）．
- 乱数の test は seed を固定し，落ちたら seed を出す（`EZSDR_S1A_SEED`．`mech:unseeded-random-test-oracle`）．壁時計を oracle にしない．

## 6. Mock と UHD

UHD Provider と FakeDevice は変えない．段と Q8 の適用値は `sim.radios` を書いた Mock の Run だけで動く．parity（Description と実測，`R/measurement.rs:323,389`）は capability が宣言値のままなので変わらない（test で pin）．Mock が X310 より緩くならない：Spec の `== 44` は両方で拒まれる（D4）．

## 7. hardware test と bench

なし．UHD Provider，FakeDevice，`crates/ezsdr-radio-uhd/tests/hardware.rs` の `#[ignore]` test が通る道は変わらない（変える file に `ezsdr-radio-uhd` がない：§2）．実機についての仮定は二つで，どちらも INFERRED のまま KL に書く：loop 遅延の実測値（44，36．KL-16 の既存の値），X310 の受信 DC 補正（§9 の KL 新 A）．bench は要らない．

## 8. 実装者，sub-step，mutation

| sub-step | 中身 | 実装者（workflow-ops §1） | review |
|---|---|---|---|
| **S1a-1** | §1 (A) 全部，CH-13・CH-7・CH-10・SE-1・SE-12 の文，test plan §2.1 | **DeepSeek**（純関数で，何を，どこに，どの test でが決まっている） | Opus＋Neon（新しい拒否） |
| **S1a-2** | §1 (B)，(D)，RM-23・MR-27 の文，MR-32・MR-35 の遅延の文，MR-44 の前半（遅延，prepare と arm の拒否），KL-16・KL-20，test plan §2.2（`s1a_w1` は遅延と行だけ．段の部分は S1a-3） | **DeepSeek**（production は約 120 行で場所が決まっている．risky な所は test plan の D5，D5b，D6 が見る） | Opus＋Neon |
| **S1a-3** | §1 (C)，MR-32・MR-35・MR-36 の段の文，MR-44 の後半（段，失敗と後始末），SE-6 の文，KL 新 A，`v58_10`，test plan §2.3 | **Sonnet**（publish の二つの loop で anchor と bit を保つこと，送信の段の位置，印と後始末，chunk と repeat，乱数の rig の判断が残る） | Opus＋Neon |

順は 1 → 2 → 3．2 と 3 は 1 に依り，3 は 2 に依らないが，`delays` の section を先に入れて MR-27 の section の数の変更を一度で済ませる．sub-step は `work/<step>` の局所 commit で，S1a は一度に squash して着地する（途中の「受けて効かない鍵」は利用者に届かない）．
各 sub-step の終わりに：`cargo fmt --all`，`cargo test --workspace --no-run`，その段の test と既存の regression（`ezsdr-sim` の `sim_vocabulary`・`sim_channel`，`ezsdr-mock-radio` の `mock_channel`・`mock_radio`），`python3 plan/maintenance/tools/rules.py --base <段の始まり>` が 0 件．新しい test が今の code で落ちることは test を先に書いて流して示す（DeepSeek の task は各 test が前の code で落ちる行を引用する）．mutant を checkout や写しに当てない：新しい行は step 6 の `remote_mutate.py` で回す（AGENTS §7）．
行の見込み：production 約 860（`ezsdr-sim` 450，Mock 410），test 約 920，spec と KL 約 85．計 約 1 865 で，§18 の約 900 を越える（越えた分は §18 末尾の回された test，D6 と B4 の参照，B5 の後始末．v3 で約 +95：`advance` と `stop` の後始末，連鎖の分割，その test）．削ったものは test plan §7．
mutation：test plan §5 の行（数はそこが一か所）．

## 9. spec と KL の文（DA-1．規則 ID は変えない）

- **11 CH-13（新，S1a-1）**：`sim.radios` の文書（§1 (A) 1），reader と前置き，照らす順と一つの誤り，check（validate だけ，名の照合），lookup（1 Hz の格子，角度の畳み）と分類，`gain_table` の式，`rate_key`，`delay` の解決，1 MiB．*Test:* `ch_13_*`．**CH-7** に `has_joined` の一文．**CH-10** に `radios.v1.json`．Changes に一行．
- **08 SE-1**：checks に `sim.radios`，register は四つ（S1a-1）．**SE-12**：`radios.v1.json`（S1a-1）．**SE-6**：段の stream は送信 `sim.stage/<radio>/tx/<c>/<i>/<origin>`（`<origin>` は burst の最初の sample の label），受信 `sim.stage/<radio>/rx/<c>/<i>`（S1a-3）．
- **07 RM-23（S1a-2）**：「A simulated radio may apply a measured delay in place of the declared one (spec 09 MR-44); the declared value, and every admission against it, stays the capability.」（Q-V5-1 の一文）．
- **09**：MR-27（十の section，`delays` の行の形と時期，`stats` の二つの counter．S1a-2），MR-32・MR-35 の遅延（`n_tx`，`n_rx` は MR-44 の適用値．S1a-2），MR-32 の段（予約で `D(Q(x))` の後に掛かり f32 に丸める．S1a-3），MR-35 の段（gain の後，head と `Q` の前．S1a-3），MR-36（`tx_clipped` は段の前，`rx_clipped` は段の後．S1a-3），**新 MR-44**（S1a-2 で遅延と prepare・arm の拒否，S1a-3 で段の instance の寿命と §7.2 の境，Why の規則，数え方，有限でない出力の停止，印は radio に一つで失敗の後に段を呼ばないことと後始末，失敗した segment の `ended_at` は line の cut で，そこまでの欠けは Run の失敗が告げること）．
- **KNOWN_LIMITATIONS.md**（文は landing で owner．案は §10 Q3）：KL-16（`KNOWN_LIMITATIONS.md:260-269`）の遅延の行，KL-20（`:292-297`）に一行，新 KL（X310 の受信の DC 除去．次の番号は KL-61：今の最大は 60，VERIFIED grep）と冒頭の表（`:15-26`）．KL-16 の「送信側の `fir` に loop 全体を書く代償」は `fir` が入る S3 で書く．

## 10. owner に聞くこと

一つずつ，推す答えと案．Q1 は答え待ちで，brief と test plan は推す (a) で書いた（変われば S1a-2 の前に直す）．Q2，Q3 は landing で見せる（§19 の「landing ごとに owner が見るもの」）．

- **Q1 Mock の遅延の行の形と置き場**（Manifest の schema は owner：AGENTS §9）．設計 §4.5 は「新しい節は作らない（Mock の Provider の節に足す）」と書いたが，Mock の今の section（`bursts`，`segments`，`stats` …）のどれにも合う形がないので，新しい section を推す．**推す (a)**：新しい section `ezsdr.radio.mock.delays`，`[{direction: "rx"|"tx", channel, rate_hz, declared, applied, source: "measured"|"declared"}]`，構築時から空，channel mode の prepare で stream を持つ channel ごとに一行（`sim.radios` を書かない Run でも．利用者は「先頭は `applied`」を一か所で読める：KL-16）．(b) 同じ行を `sim.radios` がその radio を名指すときだけ書く（channel mode の今の Manifest は行が増えないが，読む場所が Run で変わる）．(c) `segments` の行に `delay` を足す（segment ごとに同じ値を繰り返し，RM-42 で行が省かれると読めない）．
- **Q2 拒否の文の形**．**推す (a)** path を先に：`CH-13: sim.radios.radio.tx.0.loop_delay_samples.1000000: -3 is not in 0 ..= 65535`（§4 の例）．(b) 鍵を先に，場所を括弧に：`CH-13: loop_delay_samples -3 is not in 0 ..= 65535 (radio tx 0, 1000000 Hz)`．(c) serde の文だけ（path なし．code は短いが，どの channel か分からない）．
- **Q3 KL の文**．案は次のとおり（推す置き場：新 KL は「USRP X300/X310 and the host」．代わりに「UHD Module: receive」か KL-16 の Also に入れる案）．
  - 新 KL-61「The X310 removes DC from what it receives」：Symptom：a constant signal, or a transmitter's LO leakage, received at the receive centre frequency fades out within about 5 ms and is not seen. When：UHD's default DC correction is on for every receive channel of an X300/X310, whatever the board; it runs in the FPGA before the DDC, all the time, streaming or not, and removes about 30 Hz around the ADC's 0 Hz. On UBX, OBX and CBX that is near the output's DC; on LFRX and BasicRX it is at −(tune) in the output, so with tune 0 it removes the output's DC (INFERRED: not tried on an LF board). MockRadio does not remove it unless a `dc_notch` stage is written (S3). Workaround：on a board with an LO, tune the receiver slightly off; on LFRX/BasicRX move the signal away from 0 Hz. Ez-SDR has no setting that turns the correction off. Evidence：`bench/2026-12-07-p10-b10/README.md:25-27`，UHD 4.10 `rx_frontend_core_3000.cpp:57`，`x300_radio_control.cpp:203-214`．Status：device behaviour．
  - KL-16 の When の遅延：「loopback timing: MockRadio's transmit path delay is 45 samples at every rate unless `sim.radios.<radio>.tx.<c>.loop_delay_samples` gives the measured loop delay at the stream's rate (the X300's was 35, 44, 44 and 36 samples at 400 k, 500 k, 1 M and 2 MS/s). The capability `path_delay_samples` stays 45, as the USRP declares it; the delay MockRadio applied is `applied` in `ezsdr.radio.mock.delays`. The measured value is the whole loop and is put on the transmit side: between two devices the error is the difference of their receive delays, and a Run whose receive rate differs from the transmit rate is off by the receive delay's change with rate. An unmeasured rate uses 45 and counts `impairment_outside`.」Status の「the path delay is still to be levelled」を「levelled per measured rate by `sim.radios`」に．
  - KL-20 に：「a `sim.radios` key naming an output, or a radio that is not a MockRadio, passes `validate` and fails the Run at `arm` when a MockRadio is in channel mode; a Run with no MockRadio checks the section's shape and names at `validate` and applies none of it.」
