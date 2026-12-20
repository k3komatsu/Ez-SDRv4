# 段 K：時刻を持たない装置のための凍結前の Kernel の変更 — brief（v2）

**危険：あり**（名：Kernel の型と schema の凍結前の変更／推定で置く SampleClock の lifecycle／偽と実機の境）．
- identity：Kernel の公の型（`SampleClockRecord.estimate`，新しい `ClockEstimate`，`ClockRegistry` の二つの fn）と schema 3 本を，凍結の前に変える．
- lifecycle：推定で置く clock の登録，`now` を待つ publish，欠落と上限での再開の規則を spec に書く．
- fake と hardware の境：その手本を偽の untimed Provider で決め，H1 の Module はそれに従う．
coordinator の code は変えない．その証拠は T1〜T8 と T12〜T15 だけで示す．test plan（`test-plan.md`）と plan review が要る（AGENTS §9 step 1〜3）．
**v2**：plan review（Astra，Neon）を処分した（`dispositions.md`．18 行：採る 14，一部採る 4，退ける 0）．

設計：`plan/maintenance/37-untimed-devices.md`（v5．step 0 を閉じた版）．使う所は §4.3〜4.5，§5，§7（K-1〜K-10，§7.2 の表，§7.3），§9 の K の行，§10，§13 と，末尾の owner の決定（Q0，Q-A，Q-B，Q-C，Q-D，Q3）．処分は `37-dispositions.md` §10，再確認は `37-recheck-opus.md` と `37-recheck-neon.md`．
行番号は `main` の `f90f7f81` で読んだ（`13e8cc9a` から code と spec は変わっていない）．VERIFIED は読んだもの，INFERRED は推論で，確かめ方を添える．書いた人：Opus（読むだけ），2026-12-20．
略号：`K/`＝`crates/ezsdr-kernel/src/`，`KT/`＝`crates/ezsdr-kernel/tests/`，`A/`＝`crates/ezsdr-acceptance/`，`NN:L`＝`design/NN-*.md` の L 行．

**設計からの差**（brief で決めた．owner に戻すものはない）：
1. TM-13f（01:168）は今 1 487 字で，K-6 を足すと 1 576 字になる．このままでは `rules.py` の「lines over 1 500 characters grew」で落ちる．「…in the order end, declare and register, publish.」の後で行を分け，残りを二字下げの続きの行にする（01:186 と同じ形）．
2. T1 の ratio：設計の RX 50，TX 50，時刻つき 1000/3 では lcm が 1 000 になり，推定の clock を L から外しても T0 は変わらない（空振り）．TX を 64 にし（lcm(50, 64, 1000)＝8 000），`now` を手で決める SimAuthority で T0＝8 000 を正確に見る．
3. T8 を NX-11 の Test 行（14:118，1 475 字）に足すと 1 500 字を超える．名を `nx_12_a_timer_and_an_update_on_a_span_clock_are_due_by_their_root_instants` に変え，NX-12 の Test 行（14:120，1 331 字．足すと約 1 447 字）に足す．
4. T12 は (a) と (b) で crate が違うので，名を二つにする．
5. 偽の Provider は一つだけ作る（`KT/support/untimed.rs`）．Kernel の test からは capture Sink も native Executor も使えない（`crates/ezsdr-kernel/Cargo.toml` の dev-dependencies は自分自身と `syn` だけ）．そこで，偽の Provider が出すのと同じ clock と block の形を，それぞれの crate の rig に直に与える．T7 と T15 は capture Sink の test の `Rig`，T8 は native Executor の `Harness`，T11 と T12(b) は acceptance の scripted source に置く．acceptance に二つ目の偽や `WallAuthority` の写しは作らない．
6. T13 の遅い水晶の場合にある「`at`＝now＋0.05 の capture と `SetTimer` が間に合う」は，壁時計で決まるので workflow-ops §3 に反する．そこで順の assert に替える（publish の判断をした時の `now` が block の終わり以後であること，抱えないこと）．`at` の側は T15 と T8 の算術で見る．端数の切り上げは壁時計では確かめられない（`now` がちょうど floor に当たる確率はほぼ 0）．そこで，数を出す所を純関数 `samples_by`（floor）にして，境を unit で見る．
7. `schema_accepts`（`KT/time_model.rs:769-815`）は `minimum` を keyword として知っているが，評価しない．このままでは T10 の「schema が負を断る」が空振りになるので，評価を足す（整数は i128 で比べる．test だけの変更）．
8. 既存の mutation 行 PD2-10 は，`From` の port の行を anchor にしている．K1 で `estimate` が入って文字が変わるので，K1 で anchor を直す（mutant は同じ `ended_at: None`）．
9. T11 の「二段」は削る（acceptance の `Shape` は src → prod → tap で，producer は一つ）．同じ script を gate と decimator の二つの Run で走らせる．一つの step で clock を二つ登録し，producer が最後でない record を引く場合を入れる（NX-5 の順で `prod` が `src` より先に step する）．
10. **（v2）`ClockEstimate` の `Deserialize` は手で書く**（B1）．derive の Deserialize は配列も受けてしまう（serde_derive の `visit_seq`．`default` の欄が足りない要素を埋める）．`Serialize` と `JsonSchema` は derive のままにする．
11. **（v2）T3 は KC-24 の step 7 の続きの行（06:340）に引く**．06:339 の Test 行は 1 490 字あり，足すと 1 500 字を超える．
12. **（v2）偽の Stop と再開の順を見る test 二つ（(p)，(r)）は，spec の Test 行に名を引かない**．K の規範の文に Stop と再開の順はない（RM-25 の H の節は凍結の後：設計 §7.0）．この二つは偽の正しさの証拠で，H1 が従う手本である．publish の判断の unit（(u)）も同じ扱いにする．
13. **（v2）`SteppedProvider` が TxBurst を受けたとき，`burst_domain:<name>:<domain>` の行を一つ足して記録する**（T2，T3 で burst の domain を見るため）．`<name>:` で始めないので，`<name>:` の行の列を読む既存の test は変わらない（`id:` と `waveform:` の行と同じ扱い）．
14. **（v2）T7 と T15 の数を，T14 の窓の `at`（root 6 500 000）にそろえる**．T14 が admission で出した数を，そのまま T15 で Sink に与える．

## 1. 何をするか

K-1〜K-10 を設計 §7.1 の英文のまま入れる（違いは差 1 だけ）．code を変えるのは `K/time/domain.rs`，`K/time/mod.rs`，参照 producer（`A/src/stream_clock.rs`）の三つだけ．

1. **型**（K1．`K/time/domain.rs`）：
   ```rust
   #[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, schemars::JsonSchema)]
   #[serde(deny_unknown_fields)]
   pub struct ClockEstimate {
       #[serde(default, skip_serializing_if = "Option::is_none")]
       pub uncertainty_ticks: Option<u64>,
       #[serde(default, skip_serializing_if = "Option::is_none")]
       pub drift_uncertainty_ppb: Option<u64>,
   }

   // derive の Deserialize は配列も struct として読む（serde_derive の visit_seq）．object だけを受け，知らない欄と重複を断る．
   impl<'de> Deserialize<'de> for ClockEstimate {
       fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
           const FIELDS: &[&str] = &["uncertainty_ticks", "drift_uncertainty_ppb"];
           struct Fields;
           impl<'de> de::Visitor<'de> for Fields {
               type Value = ClockEstimate;
               fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                   f.write_str("an object of uncertainty_ticks and drift_uncertainty_ppb (TM-13d)")
               }
               fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<ClockEstimate, A::Error> {
                   let (mut ticks, mut drift) = (None, None);
                   while let Some(key) = map.next_key::<String>()? {
                       let (name, slot) = match key.as_str() {
                           "uncertainty_ticks" => (FIELDS[0], &mut ticks),
                           "drift_uncertainty_ppb" => (FIELDS[1], &mut drift),
                           _ => return Err(de::Error::unknown_field(&key, FIELDS)),
                       };
                       if slot.is_some() {
                           return Err(de::Error::duplicate_field(name));
                       }
                       *slot = Some(map.next_value::<Option<u64>>()?);
                   }
                   Ok(ClockEstimate { uncertainty_ticks: ticks.flatten(), drift_uncertainty_ppb: drift.flatten() })
               }
           }
           deserializer.deserialize_map(Fields)
       }
   }
   // SampleClockRecord の最後の欄：pub estimate: Option<ClockEstimate>
   // StreamWire と PortWire の最後の欄：#[serde(default, skip_serializing_if = "Option::is_none")] estimate: Option<ClockEstimate>
   ```
   - 手書きにする理由と，それで足りる理由：
     - VERIFIED：serde_derive 1.0.229 は名前のある struct に `visit_seq` も作る（`de/struct_.rs:70-92`）．`default` の欄では，足りない要素を既定値で埋める（`de.rs:808-833`）．untagged の wire の中でも `Content::Seq` が struct に渡る（serde `private/de.rs:2349-2362`）．
     - `deserialize_map` は，serde_json の `Value` と文字列の道でも，untagged の `ContentRefDeserializer` でも，object でなければ `invalid_type` を返す．
     - 値の `null` は `Option<u64>` が `None` にする．欄が `null` の場合も鍵があるので重複の判定に数える．
     - schema は derive の `JsonSchema` が serde の属性から作るので，形は v1 と同じになる（§10 の 4 で確かめる）．
     - 行は rustfmt の後の形で anchor にする（test plan §4 の K1-6〜K1-6c）．
   - `From` の二組（`:225-247`）は，分解と組み立ての最後に `estimate` を足す．
   - `register_sample_clock`（`:473-489`）の本体を，私的な `register_record(&self, handle, origin, estimate: Option<ClockEstimate>)` へ移す．順（register → nominal_rate → write lock → push → position）と誤りの扱いは，そのまま運ぶ．`register_sample_clock` は `None` を渡す．新しい `pub fn register_estimated_sample_clock(&self, handle: &SampleClockHandle, origin: i64, estimate: ClockEstimate) -> Result<ClockDomainId, TimeError>` は `Some(estimate)` を渡す．約 30 ある呼び手は変えない．
   - `pub fn sample_clock_record(&self, id: ClockDomainId) -> Option<SampleClockRecord>` は `record_positions`（`:296-302`）で引き，走査しない．
   - doc は schema の description になる．banned token（`KT/banned_tokens.txt`．`hackrf` を含む）を書かず，装置を名指さず，規則 ID を引く（OV-23）．文案：
     - `ClockEstimate`：「How far a SampleClock's instants may lie from its device's: a record carries it exactly when the clock's instants are an estimate rather than its device's own count; a Provider writes a bound only when it holds at every start on the clock, and an absent bound is unknown (TM-13d).」
     - `uncertainty_ticks`：「In root ticks, how far the true instant of a start's sample lies from its instant on the clock (TM-13d).」
     - `drift_uncertainty_ppb`：「How much that distance grows for a later sample, in parts per 10^9 of the root time since the start's sample, rounded up (TM-13d).」
     - `estimate`（record と二つの wire）：「Present exactly when the clock's instants are an estimate (TM-13b, TM-13d, TM-13f).」
     - origin（`:150`，`:196`）：「The root tick of sample zero (TM-13b, TM-13e); an estimate when `estimate` is present (TM-13d).」．port の `:217` は「The root tick of sample zero, its input clock's origin (TM-13f); …」とする．
     - stream の ended_at（wire の `:198`）：「The root tick at which the clock stopped: on a rate change (TM-13c), or where its Provider ended it to restart the stream (RM-25) or after a loss (SC-13).」．公の `:152` は同じ言葉にし，「or, for a port clock, …(TM-13f)」という今の節を残す（区間の終わりを含める．設計 §7.3）．
     - 二つの fn：`register_estimated_sample_clock` は「Registers a declared SampleClock whose instants are an estimate, recording `estimate` with its origin (TM-13a, TM-13d).」，`sample_clock_record` は「The record of one registered SampleClock, by its domain's id (TM-13d).」（OV-23：公の item の doc は規則 ID を引く）．
   - `K/time/mod.rs:23` の `pub use` に `ClockEstimate` を足す．
2. **参照 producer**（K1）：
   - `follow`（`A/src/stream_clock.rs:226-236`）：`self.clocks.sample_clock_record(input).and_then(|r| r.estimate)` が `Some` なら，`register_estimated_sample_clock` で登録する．`None` なら，今の `self.clocks.register_sample_clock(&handle, origin)` を使う．これは PD2-15 の anchor なので，この文字のまま一度だけ残す．
   - scripted source の `clock` の op（doc は `:433`，code は `:472-475`）に，optional の `"estimate": {…}` を足す．読むのは `op.get("estimate")` で，鍵がないか `null` なら普通に登録する．object なら `ClockEstimate` として decode し，推定で登録する．decode の誤りは，ほかの op の形の誤りと同じに扱う．
   - `GapAccumulator`（`:120-170`）は変えない．
3. **spec**：K1 は K-1，K-2，K-4，K-5，K-6，K-10．K2 は K-3，K-7，K-8，K-9 と，既存の規則の Test 行（§9）．
4. **偽の untimed Provider と test**（K2）：test plan §0．

## 2. 変える所

| # | sub-step | file:line | 変更 |
|---|---|---|---|
| 1 | K1 | `K/time/domain.rs:132-156`，`:183-247`，`:471-494` | §1 の 1（型，手書きの `Deserialize`，wire，`register_record`，二つの fn）．VERIFIED |
| 2 | K1 | `K/time/mod.rs:23` | `pub use` |
| 3 | K1 | `A/src/stream_clock.rs:226-236, 433, 472-475` | §1 の 2 |
| 4 | K1 | `schemas/sample_clock_record.v1.json`，`schemas/manifest.v1.json`，`schemas/server/reply_frame.v1.json` | 再生成（§10）．`StreamClockRecord` を持つのはこの三つだけ（VERIFIED） |
| 5 | K1 | `KT/kernel_surface_allow.txt:91` の後，`KT/kernel_surface.rs:435-436` | `time::domain::ClockEstimate = NEW: …` を一行足す．`(128, 311)` を `(129, 312)` にし，注釈を一行足す |
| 6 | K1 | `KT/time_model.rs:769-815`，同じ file の末尾，`A/tests/stream_clock.rs` | `schema_accepts` が `minimum` を評価する（差 7）．T9 と T10（`time_model.rs`），T11（acceptance） |
| 7 | K1 | `crates/ezsdr-radio-uhd/tests/common/measurement.rs:4126`，`tests/fake.rs:14953` | `estimate: None`．record を struct literal で組む所はこの二つだけ（VERIFIED．`measurement.rs:4400` は struct update なので要らない） |
| 8 | K1 | `plan/maintenance/tools/mutations.json` | PD2-10 の anchor（差 8）と，K1 の行（test plan §4） |
| 9 | K1 | 01:83-86（§4），01:160-161（TM-13a と Test 行），01:164（TM-13e），01:168-169（TM-13f．行を分ける），01:170-171（TM-13d），01 §8 の表（:320 付近）に T9〜T11 の行，01 `## Changes` | K-1，K-2，K-4，K-5，K-6 |
| 10 | K1 | 07:273（RM-21．`a Stop ends its bursts, not its clock.` の後），07:274（Test 行），07 `## Changes` | K-10 |
| 11 | K2 | 01:162-163（TM-13b と Test 行），01 §8 に T13 の行 | K-3 |
| 12 | K2 | 02:212-213（SC-12），02:214-215（SC-13），02:258-259（SC-25），02 `## Changes` | K-7，K-8，K-9．SC-12 の Test 行に T7，SC-13 の Test 行に T12(a)(b) |
| 13 | K2 | Test 行：06:253（KC-15），06:255（KC-16），**06:340（KC-24．step 7 の続きの行）**，06:386（KC-29），04:186（RS-19），04:216（RS-30），10:50（HD-10），14:120（NX-12）．各 spec の test の表（01:264，02:384，04:367，06:495，10:128，14:155）に一行ずつ，`## Changes` | T1〜T8，T14，T15 の名を足す．規則の文は変えない．v2 で数え直した（Python の `len`）．足した後の見積もりで最長は 14:120 の約 1 447 字，次が 04:186 の約 1 349 字（今 1 184 字．T4 と T14）．KC-24 の Test 行 06:339 は 1 490 字なので足さず，06:340（387 字 → 約 519 字）に足す．どれかが 1 500 字を超えるなら，その節を続きの行に分ける（01:186，06:340 の形）．表の行は今の形（`` | `name` (binary) | input | expected | rules | ``，06:515）．K1 の T9〜T11 も同じく表に行を足す |
| 14 | K2 | `KT/support/untimed.rs`（新），`KT/support/mod.rs`（一行），`KT/support/run_doubles.rs`（`SteppedProvider` の knob 二つと `burst_domain:` の行，`RecordingSink` の knob） | 偽の Provider と道具（test plan §0） |
| 15 | K2 | `KT/device_paced.rs`（T1），`KT/coordinator.rs`（T2〜T6，T14），`KT/untimed.rs`（新．T12(a)，T13，(u)(p)(r)），`crates/ezsdr-sink-capture/tests/sink_capture.rs`（T7，T15），`crates/ezsdr-exec-native/tests/timers.rs`（T8），`A/tests/stream_clock.rs`（T11 は K1，T12(b) は K2） | test |

**変えない所**：gate の前に `git diff --stat <段の始め> -- <path>` が空であることを確かめる．対象は `K/coordinator/`，`K/stream/`，`crates/ezsdr-sink-capture/src`，`crates/ezsdr-exec-native/src`，`crates/ezsdr-server/src`，`crates/ezsdr-mock-radio`，`crates/ezsdr-radio`，`crates/ezsdr-radio-uhd/src`，`python/`，`KNOWN_LIMITATIONS.md`，`schemas/SCHEMA_CHANGELOG.md`．`K/` の中で差があってよいのは `time/domain.rs` と `time/mod.rs` だけ．

## 3. 操作の列と期待

| # | 列 | 期待 | 根拠 |
|---|---|---|---|
| S1 | 推定の受信 clock を prepare で declare し，TX を `arm` で `register_estimated_sample_clock(tx, o, {})` で登録する．その後 T0 を決める | T0 は，宣言したすべての stream clock（推定のものも）の ratio の分子の lcm の倍数のうち，`now + lead` 以後の最初 | `K/coordinator/pipeline.rs:757-768`．`declared_sample_clocks()` を root と owner だけで選ぶ．`arm_instances()` が `set_start_instant()` より先に走る（`:350`）．VERIFIED |
| S2 | schedule の `offset_ticks` を推定の clock で数える | 瞬間（Action の deadline）は T0＋offset·ratio．dispatch はその瞬間を待たず，start のときに行う．区間 0 の index は `offset − (origin − T0)/ratio` | `pipeline.rs:353-392`（start で admission と dispatch），`:782-829`（宣言の ratio で T0 から数える）．VERIFIED |
| S3 | 推定の TX clock へ，`at` のある burst とない burst を出す．origin の前，端数，lead の境も | 時刻つきの clock と同じ admission になる．`at` なしは max(now＋lead, origin)．時刻つきは now＋lead の前でも断らない．Inexact は次の sample へ進め，`requested_at` を残す．負の index も断らない | `K/coordinator/admission.rs:135-152`（class も `repeat` も見ない），`K/stream/burst.rs:32-45`，`state.rs:505-507`．VERIFIED |
| S4 | 区間 0 を end し，区間 1 を declare して，登録の前に `at` のない Session action を出す | 断られない．Provider の target は `at`＝now＋lead（origin の項はない）．Output の target（capture）は `at`＝now | `pipeline.rs:1253-1279`．`running_clock` が None なら origin を飛ばし，Output なら `now` を返す．`K/session.rs:368-384`．VERIFIED |
| S5 | 区間 1 を origin o1 > now＋lead で登録し，`at` のない action を出す | `at`＝o1 | 同上．VERIFIED |
| S6 | 区間 1 の瞬間の mark と，区間 0 の `ended_at` の mark | その瞬間に開いていた artifact だけに付く．`ended_at` で終わる artifact には付かない | `ending.rs:483-506`．root の算術で [start, end) を見る．VERIFIED |
| S7 | `advance_to` を区間 1 の瞬間へ，また終わった区間 0 の先の瞬間へ | どちらも root へ写して進む | `stepping.rs:546-549`．`domain.rs:516-527` の変換は `ended_at` を見ない．VERIFIED |
| S8 | 速い水晶：block の sample がそろっても，`now` が block の終わりの前 | 終わり（端数は切り上げ）まで待ってから publish する．publish の後に始まる pass の `until` は終わり以後 | K-3．pass は始めに一度だけ `now` を取る（`K/coordinator/paced.rs:108` の `pass`）．VERIFIED |
| S9 | 抱える量が上限を越える．抱える量は max(0, n − k) で，n は装置が渡した sample の数，k は root の上で時の来た数（backlog は含まない） | publish できる block をすべて publish してから量る．越えたら，最後に publish した sample の次で end し，抱えた分を捨て，次の clock を推定で登録する（origin ≥ `ended_at`）．その最初の block は `G\|R` で `lost` なし．worker が遅れても再開しない | K-8，設計 §4.4．偽の Provider の義務．INFERRED：T13 |
| S10 | 新しい clock の最初の block を，`Block` link が `Full` で断る | Provider が捨てる．link が受けた最初の block が，`G\|R` と `lost`＝その index を持つ | K-8，RM-38（07:405）．INFERRED：T12(a) |
| S11 | drop-class の link が，新しい clock の最初の block を落とす | 偽の印は消え，link の carry が欠落を言う．capture は両方の map で `lost` なし | SC-20b，SC-30c（`K/stream/continuity.rs:196-216`．二つの map が一つの drop を二度数えうる：02:279）．VERIFIED（読んだ） |
| S12 | 下流の gate と decimator が推定の clock を読む | port clock の record は入力の `estimate` を写す．最初の block の欠落は，origin から始まれば数なし，origin の先なら出力の grid での跳び | K-6，K-8，`A/src/stream_clock.rs:144-159`．VERIFIED（読んだ） |
| S13 | capture の `at` が区間の間にある（`ended_at` < at < 次の origin．T14 の窓の coercion と同じ数） | 次の clock の sample 0 から始まり，幅 0 の `OverflowRestart` の gap を持つ．最初の block を捨てた後なら，[0, k) の gap で `lost` は k | `crates/ezsdr-sink-capture/src/lib.rs:350-391, 723-761, 781-805`．INFERRED：読んだが走らせていない（T15） |
| S14 | timer と `UpdateParameter` の瞬間が区間 1 にある，または終わった区間 0 の先にある | root の瞬間で鳴り，効く | `crates/ezsdr-exec-native/src/instant.rs:13-32`．origin と ratio だけで比べる．VERIFIED |
| S15 | 再開の窓（区間を end して捨てた後，次を登録する前）で Stop が始まる | 新しい clock を登録しない．すべての clock が終わっている．Stop の後に publish しない | 設計 §4.5 (1)．偽は判断と登録を一つの lock の中で行う．INFERRED：T13 (p) |
| S16 | 再開の印のない区間で，`Block` link の `Full` が続く | 捨てた block の分も index を進める．link が受けた次の block が `G` と `lost`＝跳び全体を持つ（`RESTARTED` は足さない） | RM-38（07:405）．INFERRED：T12(a) (v) |
| S17 | 再開で新しい clock を登録した直後に Stop が始まる | その clock は一つも publish せず，origin で終わる | 設計 §4.5 (3)．INFERRED：T13 (r) |

hardware の振る舞いに頼る列はない（H の事実は H1 で扱う）．

## 4. 拒否と EA-16

- Python に見える新しい拒否はなく，EA-16 に行を足さない（設計 §10）．Python は record を dict で読む（`python/ezsdr/session.py:683-690`．VERIFIED）ので，欄が増えても動きは変わらない．
- Rust の decode と schema は，形の閉じていない `estimate` を断る．断るのは，知らない欄，重複した欄，負，小数，u64 を超える値，配列，object でないもの．これは OV-12（形の合わない文書は断る）と同じ側の拒否で，利用者向けの文は出ない．
  - schema が上限を言うのは `format: uint64` の注釈で，repo のほかの u64 と同じ（`maximum` は書かない）．2^64 を断るのは decoder の範囲の検査である．
- `register_estimated_sample_clock` が返す誤りは `register_sample_clock` と同じ `TimeError` で，Provider はそれを `ModuleError` にする．利用者からは，今と同じ EA の道（`RunEnded`，`Failed`）で見える．
- 既存の EA-16 の行（`next_at`，`CaptureGap` ほか）は今の code のままで，K で直す文はない（H1 と B1 で直す．設計 §10）．
- 段 K の前からある食い違いで，K では直さないもの：record の中の derive の struct（`TimePoint`：`K/time/point.rs:21-23`，`PortRef`，`Rational` の `Parts`：`K/time/rational.rs:25-33`）も配列を受ける（INFERRED．読んだ）．orchestrator が別の issue にするかを決める．

## 5. 状態機械の規律と禁止

- production の状態機械は足さないし，変えない．registry に足すのは record の欄と二つの fn だけで，状態は増えない．coordinator には `estimate` を読ませない．読ませないと通らない test があれば，P+ の前提が崩れたことになるので，owner に戻す（設計 §5.2 の締め）．
- 偽の Provider：
  - 区間は一つの `Span`（domain，origin，ratio，`next`，`accepted_until`，`restart`）で持つ．`restart` は，再開の印をまだ link に受けさせていないこと．`accepted_until` は，link が受けた最後の sample の次の index．
  - `ThreadedProvider` に knob を足して作らない（一つの状態に二つの意味を重ねない）．
  - worker は一つの `Mutex` を持って判断する（`now` を読む，publish する，量る，再開で `stopping` を見て登録する）．`stop()` も同じ lock を持って `stopping` を書く．再開では end と捨てた後に一度 lock を放し（試験の門のため），取り直してから `stopping` を見て登録する．勝ち負けはこの取り直しの順で決まる（test plan §0.1）．
  - Stop は再開に勝つ（`stopping` を見たら登録しない）．Stop で終わるときも，今の区間を end する．一つも publish しなかった区間は origin で終える（設計 §4.5 (1)(3)）．
  - lock の順は，lock → registry と lock → link だけで，逆はない．join は lock の外で行う．試験の門も lock の外に置く．
- Provider の規則を `ezsdr-radio` の純関数で共有する件：K に radio の code はないので当たらない．publish の判断を今 `ezsdr-radio` に置くことはしない（H1 の brief で決める）．
- 禁止（前の段で出た欠陥の型）：
  1. **latch**（S1a では，後の成功で印が消え，呼んだ後に読んでいた）：`restart` と `accepted_until` は，その block の publish の答えが `Full` 以外のときだけ進める（消す）．`next` は答えによらず進める（RM-38：捨てた block も跳びに数える）．header は publish の前に作る．`Full` が二度続いても印は残る．
  2. **溢れ**：偽が root の上の数と終わりを計算するときは i128 を使い，数え方を一つの関数（`samples_by`）にまとめる．i64 に入らなければ `Err` を返す．`as` で切り捨てない．Kernel は `estimate` で算術をしない（欄を運ぶだけ）．`register_record` は今の順と誤りの扱いをそのまま運ぶ．
  3. **空振り**：各 test に，仕組みが働いたことを示す前提の assert を入れる．例：抱えた，捨てた，再開した，T0 が lcm で動いた，o1 > now＋lead，窓の中で running clock がない，A を読むとき最後の record が B．落ちることの証拠は test plan §5 の手順で示す（今の code で落ちた assert の引用か，§4 の行が `killed`）．mutant が触る道に `unwrap` や `expect` を置かない．
  4. **mutant を checkout にも写しにも当てない**（S1a の処分 #22）．示すのは，test plan §4 の行を sub-step の終わりに orchestrator が `remote_mutate.py` で回すことだけ．`SURVIVED` の行は test の空振りとみなし，test を直す（行を消したり mutant を弱めたりしない）．
  5. **O(N²)**：`follow` は `sample_clock_record`（map）で引き，`sample_clock_records()` を走査しない．偽も block ごとに record を走査しない．
  6. **壁時計**：時間の長さで決まる assert を書かない．待つのは `Probe::wait_until` の生存の上限（10 s．`KT/device_paced.rs` と同じ）だけ．
  7. 計画した mode で走らせる（S1a では Abort の予定を Orderly で走らせた）．T13 は Orderly で終える．
  8. 期待値が合わないときは，期待値を書き換えて合わせない．止めて報告する（P+ の前提の確かめになる）．
  9. 新しい file は `chmod go+r` してから `remote_mutate.py` を回す．

## 6. Mock と UHD

変えない．Mock，UHD，B の record に `estimate` はなく，JSON は今と同じ（`skip_serializing_if`．`tm_13d_a_provider_clock_record_serializes_as_before` がバイト単位で固定する）．UHD の test の二か所（§2 #7）は，コンパイルを通すための `estimate: None` だけ．

## 7. hardware test と bench

影響する hardware test はなく，bench もない．実装者が監査の表を埋める：

| test | 期待 | 判定 |
|---|---|---|
| `crates/ezsdr-radio-uhd/tests/hardware.rs:164`（record を印字する） | 型で読むので，欄が増えても同じ | still right |
| `hardware.rs:1425`（送信の running clock を `stream` と `ended_at` で探す） | 同じ | still right |
| `hardware.rs:3555-3560`（`sample_clocks()` の数） | 同じ | still right |

## 8. 実装者，sub-step，mutation

lane 2 で進める（worktree `~/local_work/Ez-SDRv4-untimed`，branch `work/untimed-k`）．lane 1 は main の tree で S1b を進める．

| sub-step | 中身 | 実装者 | review |
|---|---|---|---|
| **K1** | §2 #1〜#10．T9，T10，T11．schema の再生成（§10） | **DeepSeek**．何を・どこで・どの test で，を brief と test plan が決めた機械的な作業（workflow-ops §1）．手書きの `Deserialize` も §1 の code のまま | Opus＋Neon（Kernel の型と schema を変える） |
| **K2** | §2 #11〜#15．偽の untimed Provider（lock と門を含む），T1〜T8，T12〜T15，(u)(p)(r) | **Sonnet**．worker thread，`now` を待つ publish，再開の順，latch，lock と，並行と lifecycle の判断が残る．Test 行と `## Changes` の行は DeepSeek に下ろしてよい | Opus＋Neon（規範の文と並行する偽．lock の原子性は読んで確かめる） |

- **規模**（INFERRED．v2 で言い直した）：
  - K1：production 約 140 行（手書きの Deserialize 約 40 行を含む），test 約 350 行，spec 約 10 か所，schema 3 本，mutation 14 行（ほかに PD2-10 の anchor）．
  - K2：偽と道具が約 450 行，test 約 1 200 行，spec 約 15 か所，mutation 25 行（計 39 行）．
  - 設計 §9 の見積もり（test 1 000〜1 500 行，mutation 5 行ほど）を超える．assert ごとに落ちる証拠を付けたため（S1a の型）で，production の code の量は変わらない．
- K1 の新しい test は古い code ではコンパイルできない．「先に落ちる」ことは，test plan §5 の手順で示す：実装の順で今の code のまま落ちる assert を引用するか，§4 の行を回す．`/tmp` の写しは使わない．
- 実装者は，各 sub-step の終わりに次を行う．
  - `cargo fmt --all` をかける．
  - その段の新しい test を回す．
  - `ov_22_schema_freeze`（`-p ezsdr-kernel --test schema_freeze`）と `ea_06_schema_freeze`（`-p ezsdr-server --test protocol`）を，変数なしで回す．
  - `time_model` の全部を回す．K2 では，触った test の binary の全部も回す．
  - `python3 plan/maintenance/tools/rules.py --base <sub-step の始め>` が 0 件であることを確かめる．
  - 新しい file に `chmod go+r` をかける．
- orchestrator は，各 sub-step の終わりに次を行う．
  - `plan/maintenance/tools/impact_rows.py --base <sub-step の始め>` が出す行を，`remote_mutate.py` で回す．すべて `killed` であること．
  - 各行が，主張する assert で落ちることを review で確かめる（test plan §5）．
- mutation の行（`K1-n`，`K2-n`．anchor はちょうど一度だけ合うこと．`rules.py` が確かめる）は test plan §4 にある．K1 の行は K1 で，K2 の行は K2 で足す．

## 9. spec の文（DA-1．規則 ID は変えない．理由と経緯は `## Changes` の行にだけ書く）

- 文は設計 §7.1 の英文のまま入れる．本文に `(owner, 2026…)`，`(Phase N…)`，`#NNN` を書かない（`rules.py` の history markers）．
- TM-13f は K-6 を入れたうえで二行に分ける（差 1）．
- Test 行に名を足して 1 500 字を超えそうなら，その節を続きの行に分ける（§2 #13）．
- 引く test の名は，同じ sub-step の中で `#[test] fn` として在ること（`rules.py` は，test らしい名が木にないと落ちる）．
  - K1 が引くのは T9〜T11 だけ．T13（K-3）と T12（K-8）は K2 で引く．
  - K1 の間だけ，TM-13d が TM-13b の推定の文（K2 で入る）を先に引くことになる．sub-step は main に出ず，着地は squash なので残らない．
  - (u)(p)(r) は引かない（差 12）．
- `## Changes` に行を足す spec：01，02，07（K1 と K2），04，06，10，14（K2．Test 行だけ）．record の欄は `[plan 37](../plan/maintenance/37-untimed-devices.md)`．
- K-3 の約束の正確な形（publish の後に始まる pass と round の `until` 以前まで．行き過ぎは一 pass までで溜まらない）は，設計 §13 のとおり orchestrator が owner に一行で伝える（問いではない）．

## 10. schema の再生成と `schema_freeze`

1. K1 の code が入った後，lane 2 の worktree で次を回す（自分の `.cargo/config.toml` の target を使う．usrp-lnx03 の負荷を先に見る）：
   ```sh
   EZSDR_UPDATE_SCHEMAS=1 cargo test -p ezsdr-kernel --test schema_freeze ov_22_schema_freeze
   EZSDR_UPDATE_SCHEMAS=1 cargo test -p ezsdr-server --test protocol ea_06_schema_freeze
   ```
   `rdev.py` で回すときは，remote の写しで再生成した JSON を，次の `rdev.py` の前に手元へ戻す（`rdev.py` は手元から `--delete` で写すので，戻さないと消える）．
2. `git status --short schemas/` がちょうど三つであることを確かめる（`sample_clock_record.v1.json`，`manifest.v1.json`，`server/reply_frame.v1.json`）．ほかが変わっていれば止める．workspace 全体に `EZSDR_UPDATE_SCHEMAS` を付けて走らせない（lane 1 の `schemas/sim/*.v1.json` を書き換えないため．lane 1 は `se_12_schema_freeze` にだけ付ける）．
3. 変数なしで二つの test が通ること．`tm_13a_the_published_schemas_name_no_private_wire_type` と T10 も通ること．
4. schema の差を読む．
   - `$defs/ClockEstimate` が `type: object` と `additionalProperties: false` を持つ．
   - 二つの欄が `["integer","null"]`，`format: uint64`，`minimum: 0` で，`maximum` がない．
   - 二つの record の `estimate` が optional である（`required` に入らない）．
   - `default` の keyword が出ていない．出れば `schema_accepts` が panic で知らせる（設計 §7.3）．
   - description に装置の名がない．
   - 手書きの `Deserialize` にしても，`JsonSchema` は derive のまま serde の属性を読むので，これらは変わらないはず（INFERRED）．T10 が構造で assert する．
5. 版は上げない．`schemas/SCHEMA_CHANGELOG.md` に書かない（AGENTS §6）．

## 11. lane 1（plan 36 S1b）との重なり

S1b が触る file は，`~/.cache/ezsdr-fixes/2026-12-20-sim-s1b/brief.md`（v3）の §2 の表で読んだ（VERIFIED）．
- `crates/ezsdr-sim/src/{channel.rs,radios.rs}` と `crates/ezsdr-sim/tests/{sim_channel.rs,sim_radios.rs}`
- `schemas/sim/channel.v1.json` と `radios.v1.json`
- `crates/ezsdr-mock-radio/src/{channel.rs,lib.rs}` と `crates/ezsdr-mock-radio/tests/{mock_channel.rs,mock_channel/radios.rs}`
- spec の `design/09` と `design/11`
- `plan/phase3/tools/mutations.json` と `plan/maintenance/tools/mutations.json`
- `python/examples/cfo_estimate.py`，`env/cfo_estimate.json`，`python/examples/README.md`，`python/tests/test_examples.py`
- `KNOWN_LIMITATIONS.md`
Kernel は読むだけ（`K/time/rational.rs`，`K/coordinator/pipeline.rs:299-301`）で，acceptance も読むだけ（`tests/v58.rs:109-125` の禁止語）．
段 K が触るのは次の file：spec 01・02・04・06・07・10・14，`K/time/`，schema 3 本，`KT/`，`A/src/stream_clock.rs` と `A/tests/stream_clock.rs`，sink-capture と exec-native の test，UHD の test 二か所，`plan/maintenance/tools/mutations.json`．

| 所 | 重なり | 扱い |
|---|---|---|
| `plan/maintenance/tools/mutations.json` | **ある**．両方が末尾に行を足す．anchor を直す行は別（K は PD2-10，S1b は P156 と N74S5-RXQ-PRE） | 後に着地する方が，rebase で末尾をつなぎ直し，`rules.py`（anchor がちょうど一度）と自分の行を回し直す．id の頭（`K1-`，`K2-`，`S1B-`）は重ならない |
| schema | file は別（K は 3 本，S1b は `schemas/sim/` の 2 本）．どちらも，名を指した freeze test にだけ `EZSDR_UPDATE_SCHEMAS` を付けて再生成する（K は `ov_22_schema_freeze` と `ea_06_schema_freeze`，S1b は `se_12_schema_freeze`） | §10 の 2．workspace 全体には付けない |
| spec | なし（K は 01・02・04・06・07・10・14，S1b は 09・11） | — |
| `KNOWN_LIMITATIONS.md`，`python/`，`env/`，`plan/phase3/tools/mutations.json` | S1b だけが触る．K は触らない（§2「変えない所」） | — |
| `crates/ezsdr-mock-radio` | K は触らない．S1b は `M/lib.rs:3424` の `register_sample_clock` の呼び出しの直後の code を変えるが，K はその API を変えない．lane 1 の brief と test plan に，`SampleClockRecord` を struct literal で組む所はない（grep） | 後に着地する方が，新しく出た literal に `estimate: None` を足す |
| `A/tests/stream_clock.rs` の rig | MockRadio の受信 stream を引き金に使う（一つの受信 block で script を一歩進める．file の頭の注記）．S1b が変えるのは channel の field（回転，位相，gain）と送信の格子を決める時で，受信の block の時刻と stream の lifecycle は変えない（S1b brief §1） | INFERRED：影響なし．影響があれば既存の test が先に落ちる |
| `Cargo.toml`，`Cargo.lock` | どちらも依存を足さない | — |
| simq（sim02，sim03），usrp-lnx03 の負荷 | 計算機を取り合う（file の重なりではない） | `simq` の順に従う |

## 12. owner に聞くこと

**なし**．record の欄の名と単位は Q-C で決まっている（設計の owner の決定，§13）．着地のとき，次を見せる．
- 三つの schema の差．
- 設計 §7.2 の二つの表（欄の表と，TM-14 との比べる表）．
- K-8 の discard の場合（設計 §13）．
K-3 の約束の形は，問いではなく一行で伝える（§9）．
