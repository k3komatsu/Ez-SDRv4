# Phase 10 設計案 — Processor/Reactor の実行エンジンと最小の PDU 経路（AGENTS.md §9 step 0 の草稿）

作成：設計の起草役（Claude Opus，読むだけ），2026-12-05．入力：`design-brief.md`（同じディレクトリ）．
対象の木：`/home/komatsu/local_work/Ez-SDRv4`（`work/n74` を checkout した状態）．

**凡例．** [V …] は VERIFIED で，根拠の `path:line` か，打ち直せる検索コマンドを付ける．[I] は INFERRED（確かめていない推論）．
`§N` は Vision の節．規則の id（RS-*，UC-*，MA-*，KC-*，NX-*，SC-*，TM-*，RM-*，EA-*，KL-*）は accepted spec の番号．

---

## 0. 最初に：owner の判断1（`untimed`）の前提は，もう成り立たない

owner は 2026-12-05 に，汎用性の点検の判断1（`untimed`）と判断4（UC-6 の格子）を Phase 10 の最初の段に入れると決めた（brief）．
読み直したところ，**判断1 の前提は note 47 で消えている**．AGENTS §9 の「review が owner の判断の前提を崩したら owner に戻す」に当たるので，最初に書く．

- **判断1 の前提．** 「radio の周波数と gain は `hardware_timed`（RM-27）で，UC-6 は装置が effective instant にちょうど適用することを Provider に課す．…N1・H・X410・X440 は周波数を設定するだけで UC-6 を破る」[V plan/maintenance/33-radio-generality.md:109]．判断1 の (c) は，この `hardware_timed` を instance ごとに `untimed` へ狭める案だった [V 同:128-134]．
- **note 47 による変更（owner 2026-11-04）．**
  - RM-27 の `frequency_hz`・`gain_db` を `hardware_timed` から `cold` に変えた [V plan/phase8/47-no-change-while-streaming.md:29]．
  - 「**`hardware_timed` の radio の key はなくなる**」[V 同:41]．
  - 値は流れていない stream にだけ変わる [V 同:16-17]．利用者向けには KL-35 になっている [V KNOWN_LIMITATIONS.md:331-337]．
- **今の規則とコード．**
  - RM-21：「A channel's `frequency_hz`, `gain_db` and `antenna` have the update class `cold` … no other radio key has one」[V design/07-radio-model.md:253]．表は [V 同:292-302]，stream と rate に class がないことは [V 同:304]．
  - コードも同じ [V crates/ezsdr-radio/src/lib.rs:176-184]．
- **製品のコードには `hardware_timed` を宣言する key が一つもない．** `atomic_realtime` もない．
  - 検索：`grep -rn "UpdateClass::\(HardwareTimed\|AtomicRealtime\|BlockBoundary\|Cold\)" crates --include=*.rs`．
  - 当たったもの [V]：radio の `cold`（上），sink の `block_boundary`（crates/ezsdr-sink/src/lib.rs:55），一覧の定数（crates/ezsdr-kernel/src/module_api.rs:310）．残りは `tests/` の下か test module の中だけ．`#[cfg(test)]` の位置は crates/ezsdr-kernel/src/session.rs:511，crates/ezsdr-radio-uhd/src/provider/control.rs:742（`control/differential.rs` も :742-743 の `#[cfg(test)] mod differential;`），crates/ezsdr-radio-uhd/src/provider/tx.rs:1506．
- **handoff の記載が古い．** handoff の行はまだ「判断1〜4は…どれも Kernel に触れ，凍結前に amendment が要る」と書いている [V handoff.md:31]．note 47 の後に直されていない．

**結論．** (c) が狭める相手はもうない．このまま入れると，`untimed` は宣言する者のいない Kernel の class になる．判断1 のもう一つの動機は「retune で stream を切らない」ことだった [V 33:144-148]．しかしこれは note 47 の owner の規則（流れている stream の値は変えない）と逆向きで，認めるなら note 47 を開き直すことになる．
→ **推奨：判断1 を取り下げ，update class は今の4つのままにする**（§8 の判断1）．

**判断4 は変えない．** UC-6 の文言を一度だけ直すという決定は，そのまま最初の段で行う．文言だけの変更で，Kernel の型は変わらない [V 33:176-185]．
ただ，今 UC-6 に従う key は一つもない．動機だった X440 の 16 ns の格子は，timed tune がなくなった今では，burst の開始と `start_rx` の時刻の話になる．これは RM-25，SC-23a，SC-29a の `actual_start` の領域で，X4xx の Module の段で扱う [I]．X440 の格子の値は Sol の記録からの孫引きで，UHD の資料は読んでいない [I：plan/maintenance/33-sol-review.md:84 の URL]．

---

## 1. 要旨（10 行）

1. 判断1（`untimed`）は取り下げを推奨する．note 47 で radio の `hardware_timed` の key がなくなり，狭める相手がない．UC-6 の格子（判断4）は文言だけ直す．
2. Kernel に新しい概念は足さない．
   - component への制御は既存の Action（`UpdateParameter`，`SetTimer`，`Stop`）で行う．
   - component の間のデータは既存の DataLink で運ぶ．
   - PDU は，SC-33 が許す非 stream の contract を一つ（`ezsdr.pdu.bytes`）足して表す．
3. native Executor が Action を適用する．
   - parameter の timeline は Executor が持つので，UC-2 の順序は型が守る．
   - 適用する class は `block_boundary` と `atomic_realtime`．`cold` と `hardware_timed` は prepare で断る．
   - `Command` と `Emit` は今と同じく step を失敗させる．
4. native Executor を device-paced の class でも動かす（KC-46 の data thread）．Island ごとの thread，affinity，rt_policy と RealtimeEmulation は v4.0 に入れない．
5. budget は実機の実行時にだけ確かめる．component の step ごとに host.monotonic で測り，超えたら `PROCESSOR_DEADLINE_MISS` を出す．simulation で処理時間を課す案（R4）と，admission での budget の算術（MA-39）は取り下げる．
6. 動的な送信内容は，component が作った waveform を client の waveform と同じく Run の input に取り込む（RS-44a）方法で賄う．両 Provider は変わらない．link-fed TX は凍結の後へ回す．
7. 率を変える Processor のために，SampleClock の持ち主を型で表す（Provider の stream か，component の out port か）．凍結の後に決めると schema の v2 になるので，今決める．
8. MA-22 を「graph link の循環はすべて拒む．Action は graph の辺ではない」に直し，使われていない `EdgeKind::{Event, Action}` を消す．MA-30 の Action latency は足さない．同じ瞬間の Action の循環は STEP_LIVELOCK で終わる．
9. Python，server，Session は変えない．component は Rust の embedding が供給し，Spec Run で動く．owner の言う「#74 を待つ段」（server か python に触る段）はない．ただし共有ファイルの重なりはある（§7）．
10. 段階は5つ：A 文言 → B 実機 → C Action の適用 → D PDU と Processor → E 動的な waveform．B から E は risky で，B は bench が要る．

---

## 2. 利用者から見た契約（Phase 10 の後）

### 2.1 Spec Run でできること・できないこと

**できること**（Simulation でも USRP の上でも，同じ Spec で）：

- Processor と Reactor を graph に置き，DataLink でつなぐ．つなげるのは radio の受信 port から component へ，component から component へ，component から Sink へ．
- component の間で PDU を送る．contract は `ezsdr.pdu.bytes`，1 block が 1 PDU．
- schedule から component の parameter を変える（`update_parameter`）．Reactor から別の component の parameter を変えることもできる．
- Reactor が自分の作った waveform で timed TxBurst を出す（§8 判断3）．
- 率を変える Processor の出力を capture する（§8 判断5）．
- component に budget を書くと，実機で超えたときに `ezsdr.PROCESSOR_DEADLINE_MISS` が出る（§8 判断4）．

**できないこと**（v4.0 の Ceiling．KL に書く）：

- component の出力 stream を radio の送信 port に直接つなぐ（link-fed TX）．
- Session の中で component を動かす（RS-12 の implicit Spec は component を持たない [V design/04-run-and-session.md:164]）．
- component に `Command` か `Emit` を送る（Run が失敗する）．
- PDU を Sink や Python に出す．
- component が自分の event の種類を出す．
- Island ごとの thread，affinity，rt_policy．
- RealtimeEmulation．

**例（形は例示．key の名前と budget の書き方は実装で決まる）：** 受信から PING を見つけ，それに応じた内容の PONG を返す．

```json
"graph": {
  "components": {
    "detect": { "id": "detect", "kind": "processor",
      "ports": [{ "name": "rx", "direction": "in", "contract": "ezsdr.stream.cf32" },
                { "name": "frames", "direction": "out", "contract": "ezsdr.pdu.bytes" }],
      "params": [{ "key": "ext.lab.detect.threshold", "schema": {}, "update_class": "block_boundary", "default": 0.02 }],
      "timing": { "budget": "<500 µs in host.monotonic>" },
      "requires": { "executor_kind": "ezsdr.exec.native" },
      "impl": { "kind": "ezsdr.impl.native", "id": "lab.detect", "hash": "…" } },
    "answer": { "id": "answer", "kind": "reactor",
      "ports": [{ "name": "frames", "direction": "in", "contract": "ezsdr.pdu.bytes" }],
      "params": [{ "key": "ext.lab.answer.turnaround_ns", "schema": {}, "default": 7000000 }],
      "timing": {}, "requires": { "executor_kind": "ezsdr.exec.native" },
      "impl": { "kind": "ezsdr.impl.native", "id": "lab.answer", "hash": "…" } }
  },
  "links": [
    { "from": { "component": "radio", "port": "rx0" }, "to": { "component": "detect", "port": "rx" },
      "policy": "drop_oldest", "capacity": 64 },
    { "from": { "component": "detect", "port": "frames" }, "to": { "component": "answer", "port": "frames" },
      "policy": "block", "capacity": 16 }
  ]
},
"schedule": [{ "at": { "clock": "radio", "offset_ticks": 1000000 },
  "action": { "kind": "update_parameter", "target": { "kind": "component", "component": "detect" },
              "key": "ext.lab.detect.threshold", "value": 0.05 } }]
```

placement は今と同じく BindingProfile の `placements.islands` に書く [V crates/ezsdr-acceptance/src/rig.rs:185-190]．Spec の形は Phase 5 の `ping_pong` と同じ [V crates/ezsdr-acceptance/src/experiments.rs:183-256]．新しいのは PDU の port と，component を target にする schedule だけ．

### 2.2 Session（変わらない）

Session は component を持たない．これは今と同じ [V design/04-run-and-session.md:164]．
Session から component を動かす方法は二つある．Simulation では子の Run を使う（`sdr.run(spec, …)`，KC-37a）．実機では `ezsdr.run(spec, …)` で Spec Run を開く（EA-16）．KL-24 の Session の半分は残る．

```python
with ezsdr.connect(profile=sim_profile) as sdr:      # Simulation の Session
    child = sdr.run(spec, inputs=[(ping_ref, ping)])  # 子の Run の中で detect と answer が動く（KC-37a）
```

### 2.3 Python（API は変わらない）

```python
import ezsdr
result = ezsdr.run(spec, profile, inputs=[(ping_ref, ping_bytes)], duration=2.0,
                   server="/opt/lab/bin/lab-ezsdr-server")   # component を組み込んだ server（EA-7）
print(result.termination())                               # 実機でも NX-4 では止まらない
```

`run` の署名は今のまま [V python/ezsdr/session.py:1332-1340]．server は `server=` か `EZSDR_SERVER` で選ぶ [V python/ezsdr/_client.py:56-57]．
配布する `ezsdr-server` は component を一つも持たない．これも今のまま [V design/16-easy-api.md:46 "the binary supplies none"]．

### 2.4 Rust で component を書く人（native Executor の ABI．名前は案）

```rust
impl Component for Answer {
    fn step(&mut self, until: TimePoint, out: &mut Vec<Action>) -> Result<StepOutcome, ModuleError> {
        // "frames" の PDU を読み，応答の sample を作る
        let reply = self.waveforms.ingest(&samples)?;            // 判断3：client の waveform と同じく input になる
        out.push(Action::TxBurst { target, waveform: reply, at, late_policy, .. });
        // 自分の parameter は Executor の timeline から読む：self.params.at(key, block_time)
    }
    fn on_timer(&mut self, token: u64, out: &mut Vec<Action>) -> Result<(), ModuleError> { /* ARQ の timeout */ }
}
// server：ezsdr_server::Config { implementations: vec![Implementation { id: "lab.answer".into(), hash, make }], ..Config::new(dir) }
```

`Config.implementations` は今もある [V crates/ezsdr-server/src/lib.rs:65-66]．native Executor はすべての class で組まれている [V crates/ezsdr-server/src/catalogue.rs:201]．したがって server の変更は要らない [I：catalogue.rs に class の分岐がないことを `grep -n "Simulation\|class" crates/ezsdr-server/src/catalogue.rs` で見た．当たりは 275，319 行の注釈と環境の値だけ]．

---

## 3. 棚卸し

### 3.1 持ち越された項目

状態：open（まだ），done（済み），obsolete（もう当てはまらない）．

| # | 項目（出典） | 状態 | 根拠 | Phase 10 での扱い |
|---|---|---|---|---|
| 1 | component が Action を適用する（spec 14 Not in scope，Deferred；handoff「後の phase へ」） | open | NX-7 [V design/14-native-executor.md:97]，コードは [V crates/ezsdr-exec-native/src/lib.rs:198-208]．in-scope は [V design/14:7, :147]，handoff は [V handoff.md:45] | 段 C |
| 2 | component parameter を UC-2…UC-6 で適用する Executor（MA-24） | open（1 と同じもの） | MA-24 [V design/05-module-api.md:220]，UC [V 同:225-237] | 段 C．適用するのは UC-4 と UC-5．UC-3 と UC-6 は prepare で断る（§5.4） |
| 3 | 実機の class での実行（spec 14，KC-2） | open．止めているのは NX-4 だけ | NX-4 の理由は古い（Review L NONBLOCKING 15）[V plan/phase7/reviews/review-l.md:115]．KC-46 は Executor を data thread で step する [V design/06-kernel-coordinator.md:439]．拒否は [V crates/ezsdr-exec-native/src/lib.rs:152-158] | 段 B |
| 4 | Island ごとの thread，affinity，rt_policy | open | KC-2a [V design/06:208]，[V plan/phase7/00-overview.md:110, :217]．Vision は「Islands run on real threads with their declared affinity and RT policy」と書く [V design/vision/06-performance-islands-and-radio-backends.md:85, design/vision/03-simulation-mock-and-time.md:151] | v4.0 に入れない．Vision の文を直す（段 A） |
| 5 | RealtimeEmulation（wall-paced の Engine） | open | KC-2「(Phase 10)」[V design/06:206]，[V plan/phase7/00-overview.md:102]，SE の範囲外 [V design/08-simulation.md:7] | v4.0 に入れない（段 A で文を直す） |
| 6 | component の処理時間を仮想時間で課す（R4） | open | [V plan/phase5/00-overview.md:74, :92, :183]，[V design/14:7] | 取り下げ（判断4） |
| 7 | event edge（Endpoint の EventIn/EventOut と `ezsdr.event.<schema>`） | 元の形は obsolete | EventIn/EventOut は消えた [V design/05:434 の Changes 行，design/05:102-104]．`ezsdr.event.<schema-id>` も外れた [V Ez-SDR_v4_ARCHITECTURE_VISION.md:159]．Phase 5 の行は [V plan/phase5/00-overview.md:71] | 機能（detector → Reactor）は PDU link で賄う（段 D） |
| 8 | MA-30 の Action latency | 足さない | MA-30 の Ceiling は「re-marked to the first Executor that applies Actions」[V design/05:286] | 同じ瞬間の Action の循環は STEP_LIVELOCK で終わる，と書き直す（段 A） |
| 9 | §58 #12 の Processor | open | [V plan/phase2/00-overview.md:187]，[V plan/phase3/00-overview.md:137]，[V plan/phase5/00-overview.md:140] | 段 D |
| 10 | §58 #9 の残り半分：detector からの message で動く Reactor | open | [V plan/phase5/00-overview.md:137]．§66 の reactive packet radio は [V design/vision/11-boundaries-invariants-and-roadmap.md:187-196] | 段 D と E |
| 11 | MA-23（1 対 1 の写像は flag を受け渡す）の前方の義務 | open | [V plan/phase1/exit-review/05-module-api.md:38]，MA-23 は [V design/05:218] | 段 D（gap を受け継ぐ Processor） |
| 12 | MA-39 の budget の算術 | 実装できない | port の rate がない（SC-1 [V design/02-stream-contract.md:174]）．block の長さは実行時に変わる（MR-12 は最大 4 000 sample [V design/09-mock-radio.md:127]）．出典は [V design/05:309, :426]，[V plan/phase2/00-overview.md:85, :246]，handoff の「TM-21 の budget/block period 比較は未実装」[V handoff.md:41] | 取り下げ（判断4．段 A） |
| 13 | link-fed TX と TX port（Phase 2/3/4/7 からの持ち越し） | open | [V plan/phase2/00-overview.md:78, :103, :190]，[V plan/phase3/00-overview.md:74]，[V plan/phase7/00-overview.md:111]，R9 と Deferred [V design/07-radio-model.md:400, :470]，[V design/09:7, :402]，[V design/18-uhd-radio.md:7]．SC-24a には producer がいない [V design/02:248-249] | 凍結の後へ（判断3） |
| 14 | 送信が干上がる fault，deadline miss の fault | open | [V plan/phase4/00-overview.md:63] | 13 と一緒に後へ．実機の deadline miss は段 B で出る |
| 15 | P2-3（cold の `radio.tx.channels`） | obsolete | その key はもうない．channel の組は Run の間変わらず，`stream` に class はない [V design/07:296-304]，[V crates/ezsdr-radio/src/lib.rs:183]．出典は [V plan/phase4/00-overview.md:73, :184] | 記録だけ閉じる（段 A） |
| 16 | MA-34（component の parameter の key） | done | [V design/05:296]（最後の文）．F29 | なし |
| 17 | Executor 自身の Manifest section | open（要る場面がない） | [V plan/phase5/00-overview.md:77]，[V design/14:147] | 作らない |
| 18 | native Executor に `step(until)` を強いる性能の損 | 今は当てはまる | [V design/archive/v4-vision-rereview.md:252]．data thread は pass ごとに step する [V design/06:439] | data thread が 1 本という Ceiling として KL に書く |
| 19 | Phase 5 の responder | あり | [V crates/ezsdr-acceptance/src/responder.rs]，ping_pong [V crates/ezsdr-acceptance/src/experiments.rs:183-256] | 段 B の実機の試験にそのまま使う．段 D で detector と Reactor に分けた版を作る |
| 20 | Module の Action への答えを行ごとの上限に入れる | done（#128） | [V plan/phase8b/reviews/n128-fable.md:52-75]，KL-48 | なし．Reactor の拒否は上限の中で数えられる |
| 21 | note 49 の X5（遅い継ぎ）を Reactor の lead が分かったら見直す | open | [V plan/phase8/49-time-and-booking-inventory.md:512, :579] | 段 B の bench で responder の lead を記録してから |
| 22 | n89 の N2（WallPaced での wake の条件） | moot | [V plan/phase8/reviews/n89-fable-design.md:148] | RealtimeEmulation を入れなければ要らない |

### 3.2 一覧になく，凍結の前に要るもの

- **M1 動的な送信内容．**
  - Phase 5 は「実行時に作る内容は link-fed TX」と決めていた [V plan/phase5/00-overview.md:75]．
  - しかし Kernel はすでに client の waveform を実行時に取り込んでいる．RS-44a [V design/04:315]，コードは [V crates/ezsdr-kernel/src/coordinator/pipeline.rs:989-1004]．
  - Module の burst の waveform が input でなければ admission が断る．KE-2 [V plan/phase5/15-amendments.md:56]，KC-24 の手順7 [V design/06:285]．
  - したがって今の Reactor は，Spec が宣言した waveform しか送れない．→ 判断3．
- **M2 burst と waveform の対応が Manifest にない．**
  - BurstRecord に waveform の欄がない [V `python3 -c` で schemas/burst_record.v1.json の properties を見た：actual_start, blocks, end, late_by, requested_target, samples, target, wraps]．
  - radio の section にもない [V `grep -rln waveform schemas/radio/` は何も返さない]．
  - action log は Session の Action しか記録しない [V design/04:174]．
  - したがって Reactor が動的な内容を送るようになると，どの burst がどの waveform だったかを Manifest から辿れない．→ 判断3 に含める．
- **M3 SampleClock の持ち主は Provider だけ．**
  - TM-13a は Provider だけを持ち主にしている [V design/01-time-model.md:159]．API も `ResourceId` を取る [V crates/ezsdr-kernel/src/time/domain.rs:292]．
  - 率を変える Processor（間引き）は，出力に時刻を付けられない．
  - `"<component>/<port>"` を ResourceId に詰めると，文字列を合成した識別子になる．これは 4 件の bug がある故障の仕組み `mech:string-composed-identity` に当たる [V plan/maintenance/failure-mechanisms.md:14]．
  - 型で表すなら schema の形が変わる．凍結の後では v2 になる（OV-12 [V plan/phase1/00-overview.md:153]）．→ 判断5．
- **M4 `PROCESSOR_DEADLINE_MISS` は登録されているが，出す者も payload の schema もない．** [V `grep -rn "PROCESSOR_DEADLINE_MISS" crates --include=*.rs`：当たりは定義（crates/ezsdr-kernel/src/event.rs:60, :90）と既定の反応（crates/ezsdr-kernel/src/policy.rs:79）だけ]．payload の schema は Kernel の文書なので，凍結の前に決める．→ 段 B．
- **M5 使われていない update class が二つある．** `atomic_realtime` と `hardware_timed`（§0 の検索）．`atomic_realtime` は段 C で component の parameter に使う．`hardware_timed` は凍結の時点で使う者がいない．残す理由は二つ：key のない class は害がない，消すと schema が変わる．凍結レビューに記録する．
- **M6 `EdgeKind::{Event, Action}` は一度も作られない．** 作られるのは `Stream` だけ [V crates/ezsdr-kernel/src/plan/islands.rs:99]．定義は [V crates/ezsdr-kernel/src/plan.rs:180-188]，除外は [V crates/ezsdr-kernel/src/plan/graph.rs:56-68]．→ 段 A で消す．
- **M7 `ezsdr.control {}` は意味のないまま登録されている．** 届かない fallback にも使われている [V crates/ezsdr-kernel/src/contract.rs:210]，[V crates/ezsdr-kernel/src/plan/links.rs:104]，[V crates/ezsdr-kernel/src/plan/compile.rs:282]．→ Phase 10 ではなく凍結レビューの項目にする．
- **M8 component が別の component の parameter を変えるには，相手の class を書く必要がある**（RS-52 [V design/04:266]）．
  - ところが component に見える descriptor は自分のものだけ [V design/14:44-53]．Executor に渡るのも自分の Island の分だけ（MA-19a [V design/05:207]）．
  - 両方を同じ作者が書くなら使える [I]．spec 14 の Ceiling として書く．
- **M9 配布の embedding では，component が自分の event の種類を持てない．**
  - `Implementation` は id，hash，make だけ [V design/14:56-60]．
  - event の種類を登録できるのは組み立ての時だけ（KC-6 [V design/06:216]）．
  - native Executor は Vocabulary を持たない（NX-1 [V design/14:75]）．
  - → 判断7．

### 3.3 brief の引用の誤り（小さい）

- 「§26 (inputs)」：§26 は Calibration [V design/vision/05-coherence-calibration-and-runtime-semantics.md:49-120]．`inputs` は SB-20a [V design/03-spec-and-binding.md:198]．
- 「§21–§22 … cycles only across Island boundaries」：循環の規則は §19 にある [V design/vision/04-execution-model-and-data-contracts.md:104-106]．§32 にも [V design/vision/06:89]．

---

## 4. 設計の問い

### 4.0 判断を決める原則

- **P1 凍結するものは，凍結の前に Module で使う．** Phase 10 が頼る Kernel の型，Action，規則は，v4.0 の前にどれかの Module が実際に使う．使う者のいない新しい概念は足さない．根拠：Vision §67 の凍結の段落「once the phases that exercise it have run on it」[V design/vision/11:339]．
- **P2 既存の概念で運べるものに，新しい概念を足さない．** 使うのは Action，DataLink，SC-33 の非 stream contract，RS-44a の取り込み．根拠：§5「Core small」[V design/vision/01-purpose-and-core-boundary.md:211]，invariant 30 [V design/vision/11:145]．
- **P3 凍結の後でも足せるものは後へ回す．** Module や Vocabulary の仕事，拒否を許可に変えること，は後でよい．凍結の後に変えると `*.v2.json` になるもの（OV-12）だけを今決める．
- **P4 一つの規則は一か所で．**
  - update class の適用は Executor の一か所でする．component ごとには実装しない．
  - Executor のコードはすべての class で同じにする．class で変わるのは，誰が `step` を呼ぶかと，`until` が何かだけ．
  - 根拠：故障の仕組み radio-rule-implemented-twice（16 件）[V failure-mechanisms.md:10]．
- **P5 Mock と実機を揃える（invariant 35）．** Phase 10 は radio の規則を足さない．MockRadio が受けて UHD Module が断るものを作らない [V design/vision/11:150]．
- **P6 wall clock で判定する試験を作らない．** device-paced の試験は手動の host clock で動かす．budget の試験は，component の中で clock を進めて作る．根拠：wall-clock-test-oracle（10 件）[V failure-mechanisms.md:20]．
- **P7 lean．** まず一番小さい完全な案を出す（owner の memory「research project: stay proportionate」）．

### Q1 update class（`untimed` と UC-6）

詳しくは §5．推奨：`untimed` を取り下げ，UC-6 の文言だけ直す．

### Q2 component に届いた Action をどうするか

**推奨．** native Executor が `UpdateParameter`，`SetTimer`，`Stop`（`{component}` が target のもの）を適用する．
- parameter の timeline は Executor が持つ．
  - 同じ key の更新は effective instant の順，同じ瞬間なら届いた順に並ぶ．UC-2 を型が守る．
  - component は「ある瞬間に効いている値」を尋ねる．
  - `block_boundary`（UC-4）は block の最初の sample の瞬間で尋ねる．
  - `atomic_realtime`（UC-5）は，受け取った後の step の瞬間で尋ねる．
- `SetTimer` は，`until ≥ at` になった最初の step で `on_timer(token)` を component に渡す．
  - Simulation では Executor が `ctx.time.schedule(at, …)` で `at` に空の callback を予約する（TM-16c [V design/01-time-model.md:119, :201]．Phase 5 の component もこの方法で自分を起こす [V plan/phase5/00-overview.md:73]）．
  - device-paced では data thread の pass がその役をする．
  - token で区別し，取り消しはしない．古い token は component が無視する．
- `Stop` は，component の `stop(Orderly)` を呼び，以後 step しない．`cleanup` は今どおり最後に呼ぶ．
- `Command` と `Emit` は今の NX-7 と同じく step を失敗させる．
- `cold` と `hardware_timed` を宣言した component の parameter は，`prepare` で断る．
  - component には止めて始め直す「機能」がない．装置もない．
  - MA-24 は「宣言した class どおりに適用する」か「何も適用しないので断る」の二つしか書いていない [V design/05:220]．適用する Executor が一部の class を prepare で断ることは，MA-24 に一文を足して決める．
  - これは新しい拒否なので，§9 に書く．

**退けた案．**
- (a) NX-7 のまま何も適用しない．UC-2〜UC-5 と `SetTimer` を使う Module がないまま凍結になり，P1 に反する．KL-24 も残る．
- (b) すべての Action を component に渡し，class の規則は component ごとに実装させる．同じ規則を component の数だけ書くことになり，P4 に反する．radio-rule-implemented-twice と同じ形をしている．
- (c) `Command` と `Emit` も component に渡す．component の verb を宣言する場所がない．admission は verb を確かめない（KC-24 の手順に verb の段はない [V design/06:285-302]）．だから綴りの誤りは実行時に初めて分かる．Module の仕事なので，凍結の後でも足せる（P3）．

**後でできなくなること．** なし．どれも Module（`ezsdr.exec.native`）の範囲にある．

### Q3 event edge：component の間で何がデータを運ぶか

**推奨．** データは graph に宣言した DataLink（どの contract でも）で運ぶ．制御は Action で行う．Kernel の event queue（MA-28 の「Event and Action queues between Islands are Kernel handles」[V design/05:249]）は新しく作らない．
- §19 の「Executors interoperate through DataLinks … and through Event/Action queues」[V design/vision/04:102] は「…and through Actions」に直す．
- spec 05 §4 の `Endpoint` の注記「an event queue's end joins it with its handle when it is designed」[V design/05:102-104] は消す．

**退けた案．**
- (a) `EventIn` と `EventOut` の Endpoint と Kernel の event queue を戻す．DataLink の queue（policy，capacity，drop の数）と同じことを Kernel の中にもう一つ作ることになる（P2）．一度消したものでもある（F28）．
- (b) `Emit` の Action を detector → Reactor のデータに使う．
  - message ごとに admission の lock を取る（KC-24a [V design/06:330]）．
  - payload は JSON の Value で，back-pressure がない．
  - graph に現れないので，plan の検査も Manifest の `links` も効かない．
  - まれな制御には向くが，packet のデータには向かない．

**後でできなくなること．** DataLink とは別の，Kernel が型を決める Island 間の event queue．作るなら Kernel の major になる．P2 により受け入れる．

### Q4 最小の PDU contract

**推奨．**
- `ezsdr.pdu.bytes { bytes_per_sample: 1 }` を SC-4 の一覧に足す（spec 02 と `standard_contracts()` [V crates/ezsdr-kernel/src/contract.rs:196-212]）．
- 新しい規則 SC-34 で，SC-33 が contract の Vocabulary に委ねる3つの意味を決める [V design/02:184]：
  - **1 block が 1 PDU．**
  - `len` は octet の数（1 以上．SC-10 [V design/02:200]）．
  - `channels` は 1．
  - `first_sample_time` は，その PDU が指す瞬間．domain は Run の Authority が治めるどれでもよい（TM-16a）．受信から復号した PDU なら，その SampleClock の上の最初の sample の瞬間．
  - `direction` は，受信から得たものが `Rx`，送信へ向かうものが `Tx`．
  - gap の flag も burst の flag も付けない（SC-33）．
- link は既存の host link をそのまま使う．LinkDescriptor は contract を問わない [V design/05:78-79]．

**退けた案．**
- (a) Vocabulary の crate が組み立ての時に登録する．`VocabularyDescriptor` には contract の欄がない [V design/05:58-61]．登録の道を新しく作ることになる．
- (b) 1 block に複数の PDU を長さの前置きで詰める．framing の規則が要る（§21 はそれを Executor か plugin のものとしている [V design/vision/04:160]）．link の drop が PDU の途中で切れる．
- (c) `ezsdr.control` を使い回す．意味が決まっていないので，「control」と「PDU」が混ざる．

**後でできなくなること．**
- 長さ 0 の PDU は表せない（SC-10）．
- 時刻のほかの PDU ごとの metadata（RSSI など）は byte の中に入れる．別の contract として後から足すことはできる（加えるだけなので P3）．

### Q5 component を実機で動かすか

**推奨．** NX-4 の class の拒否を外し，native Executor を device-paced の class で KC-46 の data thread に載せる．
- `until` は pass が取った瞬間になる（MA-20 の device-paced の節 [V design/05:211]）．
- Action は MA-14b どおり step の最初に読み切る [V design/05:173]．
- Island の affinity と rt_policy は v4.0 でも断る（KC-2a の文から「before Phase 10」を外す）．

**退けた案．**
- (a) Simulation だけのままにする．P1 に反する．Executor が data thread から Action を出す道を，実際の Executor が一度も通らないまま凍結になる．今その道を通るのは Kernel の double だけ（`kc_24a_start_the_data_threads_first_submission_follows_the_batch` [V design/06 KC-24a の Test 行]）．
- (b) Island ごとの thread を今作る．Phase 7 の T5 は，instance の間の順序が競走になるという理由でこれを退けた [V plan/phase7/00-overview.md:141]．wall clock の危険もある（P6）．拒否を許可に変えるだけなので，凍結の後でも足せる（P3）．

**後でできなくなること．** なし．ただし v4.0 では，遅い component が同じ data thread の Sink まで遅らせる．これは Ceiling として KL に書く [I：実機で測っていない]．

### Q6 budget の意味

**推奨．**
- 実機での実行時の検査だけにする．Executor が component の step ごとに `ctx.time.now(host.monotonic)` の差を測り，budget を超えたら `ezsdr.PROCESSOR_DEADLINE_MISS` を出す（既定の反応は mark_artifact [V design/04:207]）．
- payload は Kernel の schema `{ component, budget, elapsed }` にする（M4）．
- 測り方はすべての class で同じ（P4）．Simulation では host.monotonic が仮想時間なので（TM-16a1 [V design/01:195]），差は常に 0 で，event は決して出ない．決定性も保たれる．
- 「block ごと，到着から」という Vision の言い方 [V design/vision/04:108-112] は，「Executor が決める処理の単位ごと（native では step）」に直す．
- 取り下げるもの：
  - MA-39 の算術 [V design/05:309, :426]．
  - TM-15 の該当の文 [V design/01:185]．
  - §19 の「Admission compares budgets with block periods」[V design/vision/04:110]．
  - R4 の上積みの案 [V plan/phase5/00-overview.md:92]．

**退けた案．**
- (a) Simulation で宣言した budget を仮想の遅れとして課す（R4 の upgrade）．
  - 最悪値なので悲観的になる．
  - simulation の応答時刻が，コードではなく宣言した数で決まる．
  - radio の lead の判定（MR-14 [V design/09:131]）の横に，Executor の時間の模型がもう一つできる（P4）．
- (b) budget を全部消す（`timing.budget`，`RelativeBudget`，`PROCESSOR_DEADLINE_MISS`）．今なら schema を変えられる．しかし実機で「どの component が遅いか」を言えなくなり，§19 と §29 の約束も消える．残すほうが安い．
- (c) admission の算術を予定として残す．port の rate がなく，block の長さは実行時に変わる（3.1 の 12）．守れない約束になる．

**後でできなくなること．** Simulation だけで遅すぎる component を見つけること．見つけられるのは実機か，後の RealtimeEmulation だけになる．

### Q7 動的な送信内容

**推奨．** component が作った waveform を，client の waveform と同じく Run の input として取り込む（RS-44a）．
- Kernel の取り込みは一つの関数にまとめ，Session の道 [V pipeline.rs:989-1004] と Module の道が両方それを呼ぶ．
  - 内容の hash で重複を省く．
  - `Manifest.inputs` に載せる．schema の説明はすでに「a client waveform is ingested here」と書いている [V `python3 -c` で schemas/manifest.v1.json の `inputs.description` を読んだ]．
  - Run の終わりまで store に残す．
- KE-2 の admission の検査はそのまま [V plan/phase5/15-amendments.md:56]．
- 両 Provider は waveform を `inputs.get(hash)` で読む [V crates/ezsdr-mock-radio/src/lib.rs:1754]，[V crates/ezsdr-radio-uhd/src/provider/control.rs:493]．だから変わらない．
- あわせて BurstRecord に waveform の hash を足す（M2）．
  - `BurstOpen` で受け渡す [V crates/ezsdr-kernel/src/stream/burst.rs:131-141]．
  - tracker は一つで，両 Provider がそこを通る（SC-29 [V design/02:258]）．
  - Session の burst も Module の burst も同じ規則になる．
- §66 の reactive packet radio（受信 → 検出 → 復号 → Reactor → 動的な TxBurst → timed TX）が，link-fed TX なしで揃う [V design/vision/11:187-196]．
- §22 の「A Processor or Reactor must be able to generate a burst dynamically … carrying a waveform by reference」の字義どおりでもある [V design/vision/04:223-225]．

**退けた案．**
- (a) link-fed TX（TX port）を Phase 10 で作る．
  - MockRadio と UHD の両方に送信 port，back-pressure，underflow，booking の規則が要る（note 49 [V plan/phase8/49-time-and-booking-inventory.md:501]）．bench も要る．
  - Mock だけで作ると，Mock が受けて実機が断ることになり，P5 と §59 に反する．
  - Kernel の schema は変わらないので，凍結の後でも足せる（P3）．
- (b) TxBurst に sample を直接載せる．Action の schema が変わる．RS-44「Large data is always by reference」にも反する [V design/04:313]．
- (c) v4.0 では動的な内容を持たない（宣言した waveform の中から選ぶだけ）．ACK の番号のような内容を変えられない．§22 と invariant 14 を半分しか満たさない．

**後でできなくなること．**
- 送る内容は burst を出す時点で丸ごと memory にある．連続した変調の stream は link-fed TX（後）を待つ．
- Run の間に作った waveform は Run の終わりまで memory に残る．Ceiling として KL に書く．上限を付けるなら環境の節として後から足せる [I]．

### Q8 率を変える Processor と SampleClock の持ち主

**推奨．**
- SampleClock の持ち主を型にする．`Stream(ResourceId)`（Provider の stream）と `Port { component, port }`（component の out port．その Executor が宣言する）の二つ．
- TM-13a を広げる．
- Provider の API（`declare_sample_clock(stream: ResourceId, …)`）は変えない．Executor 用の宣言を一つ足す．
- Manifest の `SampleClockRecord` は，Provider の clock では今の `stream` の欄をそのまま残し，component の clock では `port` を持つ．
  - 型としては enum．
  - JSON では Provider の側が変わらないので，Python の `c["stream"]["path"]` [V python/ezsdr/session.py:564] は Session（component がない）で影響を受けない [I]．
- 段 D で，試験用の 1/2 の間引き Processor から capture Sink へ流して確かめる．
- KC-24 の手順7 は，TxBurst の target について `stream` の clock の記録だけを見る [V design/06-kernel-coordinator.md:293]．component の clock は TxBurst の target にならないので，この検査は変わらない．

**退けた案．**
- (a) `"decim/out"` という ResourceId で表す．ResourceId の文法には通る [V crates/ezsdr-kernel/src/id.rs:205-216]．しかし文字列を合成した識別子で，Manifest を読む側は Provider の node と区別できない．mech:string-composed-identity の再発になる [V failure-mechanisms.md:14]．
- (b) v4.0 では率の同じ Processor だけを許す．凍結の後で型にすると Manifest の schema の v2 になる．文字列にするなら (a) になる．v4.x では，ソフトウェアで間引くには device の DDC（8c）か，capture の後に Python で行うしかなくなる．
- (c) 決めずに凍結する．(b) と同じことになる．

**後でできなくなること．** (b) を取った場合には，上のとおり．推奨案なら，なし．

### Q9 循環（MA-22）と Action の遅延（MA-30）

**推奨．**
- MA-22：「Plan admission は graph link の循環を，contract を問わずすべて拒む．Action は graph の辺ではない（target は admission で解く，KC-23）．だから Action を通る feedback は構造の循環にならない」．
  - これは今のコードと同じ動作 [V crates/ezsdr-kernel/src/plan/islands.rs:90-101]．
  - 作られない `EdgeKind::{Event, Action}` と graph.rs の除外を消す（M6）．
  - resource は今どおり一つの node として残す．その Ceiling を書く：radio の受信 port から component を経て同じ radio の送信 port へ戻る線は，循環として断られる [V crates/ezsdr-kernel/src/plan/islands.rs:92：node は components と resources]．TX port を作るとき（後）に port の粒度へ緩める．緩めるのは拒否を許可に変えることなので，凍結の後でもよい（P3）．
- MA-30 の Ceiling：
  - 同じ瞬間に閉じた Action の循環は，round の上限で STEP_LIVELOCK になる．これを「設計どおり」と書く．
  - 遅れは足さない．
  - 「re-marked to the first Executor that applies Actions」を消す [V design/05:286]．
  - device-paced の data thread には上限がない（KC-46）．そこでは循環が pass ごとに回る忙しい loop になる．
- §19 [V design/vision/04:104-106] と §32 [V design/vision/06:89] の「Event/Action edges を通る循環だけを許す」を，「Action を通る feedback だけ」に直す．

**退けた案．**
- (a) 非 stream の link が Island をまたぐなら循環を許す（今の MA-22 の文の読み方）．MAC と PHY の往復は書きやすくなる．しかし同じ瞬間の往復が上限に当たる．Block の link では，二つの component が互いに full を待って止まりうる．今は使う者がおらず，拒否を許可に変えるだけなので後でもよい（P3）．
- (b) Island をまたぐ Action に遅れを足す（MA-30 の upgrade の案）．時刻の模型を一つ足すことになる．遅れの値に根拠もない．

**後でできなくなること．** なし（緩めることはすべて加えるだけ）．

### Q10 利用者にどこまで出すか

**推奨．** Python，配布の server，Session には何も足さない．
- component は Rust の embedding が供給する（EA-7）．
- PDU と component の結果は graph の中に留める．
- 利用者が見るのは，その効果：capture，BurstRecord，radio の event，`PROCESSOR_DEADLINE_MISS`．

**退けた案．**
- (a) 配布の server に参考の component（detector，responder，PDU の道具）を入れる．component の parameter が製品の API になり，保守する部品の集まりができる．Module と server の仕事なので，凍結の後でも足せる（P3）．
- (b) PDU の Sink（capture Sink が `ezsdr.pdu.bytes` を受ける）．新しい artifact の形式を設計することになる（SigMF には合わない）．
- (c) component が宣言する event の種類（`Implementation.event_kinds` を組み立ての時に登録する）．小さく便利だが server の `Config` に触る．#74 を待つ必要があり，凍結の後でも足せる．
- (d) Session の中で component を動かす．RS-12 と SB-22c と Session の protocol が変わり，Python にも及ぶ．大きい．

**後でできなくなること．** なし．どれも凍結の後に Module か server の仕事として足せる [I]．

---

## 5. update class の設計（`untimed` と UC-6 を合わせて）

### 5.1 今の状態 [V]

| class | 規則 | 製品で宣言する key | 使う者 |
|---|---|---|---|
| `cold` | UC-3 | radio の `c<n>.{frequency_hz, gain_db, antenna}`（crates/ezsdr-radio/src/lib.rs:180-184） | MockRadio と UHD |
| `block_boundary` | UC-4 | sink の `capture_samples` と `capture_in_memory_samples`（crates/ezsdr-sink/src/lib.rs:47-56） | capture Sink |
| `atomic_realtime` | UC-5 | なし | なし（段 C で component の parameter に使う） |
| `hardware_timed` | UC-6 | なし（note 47 の後） | なし（凍結の時点でも使う者はない．M5） |

規則の文は UC-1〜UC-6 [V design/05:225-237]，型は [V crates/ezsdr-kernel/src/module_api.rs:292-310]．
enum を持つ schema：`schemas/action.v1.json`，`component_descriptor.v1.json`，`experiment_spec.v1.json`，`dispatched.v1.json`，`vocabulary_descriptor.v1.json` [V `grep -rn "hardware_timed" schemas/`]．

### 5.2 推奨（判断1 を取り下げた場合）に触る規則

- **UC-6 の文言（判断4）．** 「a device that applies commands only on a sample grid advances it to the next sample instant」を，「a device that applies commands only on a grid of instants advances it to the next instant of that grid, which its Provider declares」に直す．Kernel の文だけを変える．格子の宣言（capability）と RM-21 は X4xx の Module の段で決める [V 33:179-182]．
- **MA-24 の文．** 適用しない Executor の例として `ezsdr.exec.native` 1.0.0 を挙げる部分を外す [V design/05:220]．native は適用する側になる．あわせて「適用する Executor は，自分が適用しない class を宣言した component を prepare で断る」を足す．UC-1 は「適用しない Executor」という種類を名指すだけなので変えない [V design/05:225]．
- **NX-7 を置き換える．** 新しい NX 規則で，適用する Action，断る class（`cold`，`hardware_timed`），断る Action（`Command`，`Emit`）を決める．
- **記録．**
  - note 33 §6 の判断1 に「note 47 により前提がなくなり取り下げ（owner の日付）」を足す．
  - handoff:31 の行を直す．
  - 判断3（bladeRF の Run の中の rate）も前提が同じ形で消えている．rate は class を持たない [V design/07:304]．判断2 のメモ（時刻を持たない装置）に含めたままでよい．
- **変わらないもの．** RS-52，RS-17，SB-16，KC-17，KC-24 の手順5，`declared_class`，schema，`ProviderInstance`，Vision §27．

### 5.3 判断1 を維持する場合に触るもの（比較のため）

note 33 が挙げた一覧 [V 33:131]：RS-52，RS-17，UC-1，MA-24，SB-16，KC-17，KC-24 の手順5，Vision §27，共有の `declared_class`，`UpdateClass` と `UPDATE_CLASSES`，5 つの schema の再生成，`ProviderInstance` とその schema，宣言の検査，新しい UC 規則（幅のある適用），RM-21 の順序の規則．

- **Mock と実機．** MockRadio の既定（幅の終わりで適用する [V 33:133]）と UHD の実装の二か所に，同じ「適用の幅」の規則が要る．これは radio-rule-implemented-twice の形になる [I]．
- **P1 に反する．** 宣言する key がないので，作っても試験は double だけになる．
- 規模は M〜L で，risky（「both Providers call」）．

### 5.4 component の parameter での class の扱い（段 C）

| class | native Executor | 確かめ方 |
|---|---|---|
| `block_boundary` | timeline を block の最初の sample の瞬間で引く．effective instant より前の block は古い値のまま | 試験：effective instant をまたぐ block の列．jitter あり |
| `atomic_realtime` | 受け取った後の step で，`until ≥ effective` なら新しい値．処理の順で効く | 試験：古い時刻の block が残っている間に届いた更新 |
| `cold` | `prepare` で断る（止めて始め直す「機能」がない） | 試験：断られ，理由に NX 規則の名前が出る |
| `hardware_timed` | `prepare` で断る（装置がない） | 同上 |

UC-2（順序）は timeline の型が守る．同じ瞬間なら届いた順．
遅れて届いた更新（`at` がもう過ぎた）は，それ以後の値として効く．さかのぼって適用はしない．これは UC-2 の「前には効かない」と矛盾しない．

### 5.5 Mock と実機の対称（invariant 35）

- radio の key と規則は一つも変えない．MockRadio と UHD Module に新しい分岐はできない．
- component の側では，「Mock と実機」は同じ Executor の Simulation と device-paced の違いになる．
  - class によって違うコードは「起こし方」の一か所だけ．Simulation は timer の瞬間に callback を予約し，device-paced は pass に任せる．
  - 値の決め方（timeline と timer の発火の条件 `until ≥ at`）は同じ関数を通す（P4）．

---

## 6. 既存の約束との照合

### 6.1 EA・RM・KL・Stream Contract

- **EA-7**（配布の binary は component を持たない [V design/16:46]）：変わらない．
- **EA-14 と EA-14a**（`run_child`，`run`）：変わらない．
- **EA-16**（Python の API）：変わらない．
- **RM**：規則は変わらない．R9 と Deferred の「TX port (Phase 10)」[V design/07:400, :470]，spec 09 [V :7, :402]，spec 18 [V :7] は「凍結の後」に付け替える．
- **KL-24** [V KNOWN_LIMITATIONS.md:324-329]：書き直す．
  - 実機の半分（NX-4）は解ける．
  - Session の半分と，`Command` や `Emit` を送ると失敗することは残る．
  - 状態は「Ceiling（Session の中の component，child Run の実機）」になる．
- **KL-35**：変わらない．`untimed` を取り下げる根拠でもある．
- **新しい KL（owner が文を決める）．**
  - (i) component と Sink は 1 本の data thread を共有する．速さと遅れの Ceiling．
  - (ii) simulation は component の処理時間を課さない．遅い Reactor は実機で初めて late になる．
  - (iii) Run の間に作った waveform は Run の終わりまで memory に残り，`inputs` に載る．
  - (iv) PDU と component の結果は Python に出ない．
- **Stream Contract．**
  - SC-33 を初めて使う．新しく SC-34 を立てる．
  - SC-17 と MA-23 の前方の義務は段 D で満たす．
  - SC-24a には link-fed TX まで producer がいないまま [V design/02:249]．
  - SC-28 の BurstRecord に waveform が加わる（判断3）．

### 6.2 42 の invariant（関係するもの）[V design/vision/11:116-157]

- **#9，#10（compile してから RUN，実時間の道で JSON を parse しない）．** component の parameter の値は JSON の Value のまま timeline に入る．Executor が値を parse するのは受け取った時の一度だけで，component は型にしたものを読む．**注意**：parameter の `schema` は今も検査しない（KC-24 の手順6 [V design/06:285]）．
- **#11（Core は sample ごとの loop を持たない）．** loop は Executor にある．満たす．
- **#13，#14（反応と動的な TxBurst）．** 判断3 で内容まで動的になる．満たす．
- **#17（IQ 以外の port）．** PDU で満たす．
- **#19（deadline を明示する）．** 判断4 で，実機では満たす．simulation は Ceiling．
- **#21（event の報告が sample の道を止めない）．** `PROCESSOR_DEADLINE_MISS` は data thread から出す．payload が 32 byte を超えるなら control path の emit になる（RS-32 [V design/04:216]）．**要確認**：data thread からの control path の emit が許されるか．段 B の test plan で確かめる．
- **#25（決定的な simulation）．** NX-9 を保つ．timeline と timer は順序のある型で持つ．取り込んだ waveform の id も step の順なので決定的 [I]．
- **#35（Mock の envelope）．** radio は変わらない．満たす．
- **#39（schema-first）．** 新しい schema：deadline の payload，`SampleClockRecord` の持ち主，`BurstRecord.waveform`．どれも凍結の前に作り，`schema_freeze` で固定する．
- **#40（RUN 中に構造を変えない）．** `Stop {component}` は graph を変えない．link は残る．満たす [I]．
- **#41（placement は検証するだけ）．** 変わらない．

### 6.3 故障の仕組み（failure-mechanisms.md）

| 仕組み | Phase 10 が育てうる場所 | 対策 |
|---|---|---|
| wall-clock-test-oracle（10）[V :20] | device-paced の Reactor の試験，deadline の試験 | 手動の host clock（spec 18 の UR-33 [V design/18-uhd-radio.md:102]）で動かす．判定は event を待って行い，「N ms 以内」は書かない．deadline は component の中で clock を進めて作る |
| supplied-callback-under-lock（7）[V :19] | data thread から，Executor の slot lock を持ったまま admission と取り込みの store へ入る | lock の順は slot → admission → store．store は葉の lock．KC-24a の sweep の試験に「component が step から submit して取り込む」場面を足す |
| radio-rule-implemented-twice（16）[V :10] | 判断1 を維持した場合の幅のある適用．BurstOpen の waveform | radio の規則は足さない．waveform は tracker の一か所（SC-29） |
| admission-per-origin（5）[V :18] | Module の取り込みだけの検査 | 取り込みは Session と Module で一つの関数にする．KE-2 の検査は origin を問わず admission にある |
| string-composed-identity（4）[V :14] | component の clock の持ち主 | 型にする（判断5） |
| planned-state-read-as-actual（18）[V :9] | component の parameter の「記録上の値」（KC-25）と「効いている値」 | 記録上の値は admission の値（KL-23 と同じ意味）．効いている値は timeline だけが持つ．二つの場所に「今」を書かない |
| invariant-outside-type（6）[V :12] | PDU の block に gap の flag を付ける誤り（SC-33 は producer の欠陥と呼ぶだけ） | test plan で，drop 型の link と PDU の組み合わせが時刻の計算をしないことを確かめる（`end_time()` は `len` を tick として足す [V crates/ezsdr-kernel/src/stream/block.rs:160-162]） |
| correlation-by-partial-key（9）[V :15] | timer の token | key は（component, token）．Executor を横断して token を共有しない |
| stream-lifecycle-scattered（9）[V :11] | component の Running / Stopped / Failed | Executor の component の表の一つの enum に持つ |
| fact-stated-twice-in-spec（4）[V :17] | spec 14 で UC を書き直す | spec 14 は UC を引くだけで，言い直さない |

---

## 7. 段階

各段は木を green のまま残す．Phase 10 は lane 2（worktree）で行う．

| 段 | 中身 | risky（§9 step 1） | server と python（#74 待ち） | 実機 | 規模（目安） | #74 と重なるファイル |
|---|---|---|---|---|---|---|
| **A** 文言と小さな整理（owner が指定した最初の段） | 判断1 の取り下げの記録（維持なら 5.3 の実装）．UC-6 の文言．MA-22 の文と `EdgeKind` の削除．MA-28 と §19，§32，§15 の文．MA-30 の Ceiling．KC-2，KC-2a，MA-30 の表の「Phase 10」を「v4.0 にない」へ．MA-39，TM-15，§19 の budget の算術の取り下げ．spec 14 の範囲外の節．持ち越しの行の付け替え（P2-3 を閉じる）．`plan/phase10/00-overview.md` を作る | いいえ（判断1 を維持するなら M で risky） | いいえ | いいえ | S．spec の文が約 250 行．コードは約 −30 行で，MA-22 の mutation 行を付け替える | `design/vision/04`（n74 は §23 を変える．こちらは §19），spec 07・09・18 の一行の付け替え，`mutations.json` |
| **B** 実機の class での native Executor と `PROCESSOR_DEADLINE_MISS` | NX-4 を外す．step ごとの測定．Kernel の payload の型と schema．FakeDevice と手動の clock での Reactor の rehearsal（既定の suite）．`#[ignore]` の実機の試験：Phase 5 の responder が X310 の loopback で PING に PONG を返す．KL-24 と新しい KL (i) | はい（thread，fake と実機の境） | いいえ | はい．bench で，送信の前に owner が attenuator を確かめる | M．本体約 120 行，試験約 450 行 | `KNOWN_LIMITATIONS.md`，`mutations.json`．試験は新しいファイルに置き，`tests/reactive.rs` と `tests/uhd.rs` には触れない |
| **C** Executor が Action を適用する | 5.4 と Q2 のとおり．spec 14 の NX-5〜NX-8 を書き直す．MA-24 の文（5.2）．Simulation と device-paced の両方で試す（B の harness）．同じ瞬間の Action の循環が STEP_LIVELOCK になる試験 | はい（queue，lifecycle，timer の期限） | いいえ | いいえ（B の bench に相乗りしてよい） | M．本体約 300 行，試験約 500 行 | `KNOWN_LIMITATIONS.md`，`mutations.json` |
| **D** PDU と Processor | `ezsdr.pdu.bytes` と SC-34．SampleClock の持ち主の型（TM-13a，Manifest の schema．Provider の API は変えない）．試験用の component（受験側の crate の中で，配らない）：detector（cf32 → PDU），PDU で動く Reactor，gap を受け継ぐ素通しの Processor から capture Sink（§58 #12，MA-23），1/2 の間引きから capture Sink（Executor が持つ clock）．§58 #9 の残り | はい（clock の識別） | いいえ [I：Provider の clock の JSON の形は変えない] | いいえ | M〜L．Kernel 約 150 行，試験用の component 約 400 行，試験約 400 行 | `design/02`（n74 は SC-5 と Changes の表），`mutations.json` |
| **E** 動的な waveform | 取り込みの関数を一つに（Session と Module）．Executor への handle（`PrepareContext` は non_exhaustive）．`BurstOpen` と `BurstRecord` の waveform（schema）と，製品のコードで `BurstOpen` を作る 4 か所（crates/ezsdr-mock-radio/src/lib.rs:1931，crates/ezsdr-radio-uhd/src/provider/control.rs:649，tx.rs:791，:797）[V `grep -rn "BurstOpen {" crates --include=*.rs` の 7 行から，定義（burst.rs:131）と tx.rs の test module（:1506 より後の :1643，:4471）を除いた]．RS-44a，MA-5a，SC-28，SC-29a の文．PING の番号を返す PONG を，Simulation と FakeDevice で試す．新しい KL (iii) | はい（Kernel の共有の状態，input の識別） | いいえ．ただし両 Provider の crate に触れるので **#74 の landing の後** | いいえ（bench は任意） | M．Kernel 約 120 行，Provider 約 20 行，試験約 300 行 | `crates/ezsdr-mock-radio`，`crates/ezsdr-radio-uhd`（n74 が大きく変えている），`design/02` |

- **順序．** A → B → C → D → E．
  - B と C は同じ crate（exec-native）を変えるので，順に行う．
  - B を先にするのは，bench の日程（owner）を早く押さえるため．
  - D と E は Kernel の型と schema を変えるので，凍結のレビューの前に終える．
- **Phase 10 の出口（案）．**
  - §58 #9 の全部：detector → PDU → Reactor → 内容の変わる timed PONG を，Simulation と FakeDevice で．
  - §58 #12（Processor が jitter に依存しない）．
  - §66 の reactive packet radio を simulation で．
  - B の実機の試験を bench で．
  - 新しい schema が `schema_freeze` に入っていること．

---

## 8. owner の判断（利用者に見えるものだけ．一つずつ）

1. **判断1（`untimed`）を取り下げる．**
   - 推奨：取り下げる．update class は4つのまま．HackRF や bladeRF の retune も note 47 の規則（止めて，値を変えて，始める）に従う．
   - 退けた案：
     - 決めたとおり入れる．狭める key がなく，使う者のいない Kernel の class になる（§0，§5.3）．
     - 流れたまま retune できる class として入れ直す．note 47 の「流れている stream の値は変えない」（KL-35）を開き直すことになり，別の問いになる．
   - 判断4（UC-6 の文言）はそのまま行う（新しい判断は要らない）．
2. **Processor と Reactor を USRP の上でも動かす．**
   - 推奨：native Executor を device-paced の class で KC-46 の 1 本の data thread に載せる．KL-24 の実機の半分が解ける．Island ごとの thread，affinity，rt_policy は v4.0 では断ったまま．
   - 退けた案：
     - Simulation だけのまま．Reactor が実機で動かず，§59 が満たされない．
     - Island ごとの thread を今作る．順序が競走になり，wall clock の危険がある．
3. **動的な送信内容は waveform の取り込みで賄う．**
   - 推奨：component が作った waveform を，client のと同じく Run の input に取り込み，`Manifest.inputs` に載せ，Run の終わりまで memory に置く．あわせて BurstRecord に waveform の hash を記録する．link-fed TX（TX port）は凍結の後へ回す．
   - 退けた案：
     - link-fed TX を Phase 10 で作る．両 Provider と bench が要り，大きい．
     - TxBurst に sample を直接載せる．schema が変わり，RS-44 に反する．
     - 動的な内容を持たない．ACK の番号のような内容を変えられない．
4. **budget は実機での実行時の検査だけにする．**
   - 推奨：component の step ごとに host 時間で測り，超えたら `PROCESSOR_DEADLINE_MISS`．simulation では処理時間を課さない（R4 は取り下げ）．admission での budget と block 周期の算術（MA-39，§19）も取り下げる．
   - 退けた案：
     - simulation で宣言した budget を仮想の遅れとして課す．悲観的で，時間の模型が二つになる．
     - budget を全部消す．実機で遅い component を名指せなくなる．
     - 算術を予定として残す．port の rate がなく，守れない．
5. **率を変える Processor を v4.0 で許す．**
   - 推奨：SampleClock の持ち主を型にする（Provider の stream か component の out port か）．Manifest の clock の記録に component の port が現れる．Provider の記録の形は変えない．
   - 退けた案：
     - 率の同じ Processor だけにする．凍結の後で許すと Manifest の schema の v2 になる．
     - `"component/port"` の文字列で表す．4 件の bug がある故障の仕組みを再び招く．
6. **Python，配布の server，Session は変えない．**
   - 推奨：component は Rust の embedding（`Config.implementations`，EA-7）が供給し，Spec Run（`ezsdr.run`）で動く．Session は component を持たないまま（KL-24 の Session の半分は残る）．
   - 退けた案：
     - 配布の server に参考の component を入れる．parameter が製品の API になる．
     - Session の中で component を動かす．protocol と Python が変わり，大きい．
7. **PDU と component の結果は graph の中に留める．**
   - 推奨：v4.0 では PDU の Sink も Python への受け渡しも，component が宣言する event の種類も作らない．利用者は capture，BurstRecord，radio の event で結果を見る．最初の外への出口は Phase 11 の TUN/TAP．
   - 退けた案：
     - capture Sink が PDU を受ける．新しい artifact の形式が要る．
     - component の event の種類を組み立ての時に登録する．server に触れるので #74 を待つ．凍結の後でも足せる．

KL の文（§6.1 の KL-24 の書き直しと，新しい (i)〜(iv)）は，各段の landing で owner が決める．

---

## 9. orchestrator が決めるもの（提案．owner はどれでも覆せる）

- O1：MA-22 の文と `EdgeKind::{Event, Action}` の削除．resource は一つの node のまま（Ceiling を書く）．
- O2：MA-30 の Ceiling を書き直す（遅れは足さない．同じ瞬間の循環は STEP_LIVELOCK）．
- O3：MA-28 と spec 05 §4 の `Endpoint` の注記，Vision §19，§32，§15 の文を一つの data thread と Action に合わせる．
- O4：RealtimeEmulation は v4.0 に作らない（KC-2 の「(Phase 10)」を直す）．MA-30 の表の行は，その class の契約として残す．
- O5：KC-2a の「before Phase 10」を「v4.0 では」にする．
- O6：native Executor の ABI の形．
  - 名前と型は test plan で決める．
  - parameter の timeline を引く口，`on_timer`，`Stop`，取り込みの handle，Executor が持つ clock の宣言．
  - `cold` と `hardware_timed` の parameter を prepare で断る（新しい拒否）．
  - `Command` と `Emit` は step の失敗（NX-7 の文を狭める）．
- O7：PDU の contract の id（`ezsdr.pdu.bytes`）．置き場所は SC-4 と新しい SC-34．1 block が 1 PDU．
- O8：`PROCESSOR_DEADLINE_MISS` の payload `{ component, budget, elapsed }` を Kernel の schema にする．step の開始から host.monotonic で測る．
- O9：Executor の Manifest section は作らない．`PrepareReport.effective` は空のまま（N5 [V design/14:112]）．
- O10：M7（`ezsdr.control`）と M5（使われない `hardware_timed`）は凍結レビューの一覧（handoff §4）へ．
- O11：Phase 2，3，4，7 の持ち越しの行，spec 07 の R9 と Deferred，spec 09，spec 18 の「Phase 10」を付け替える．P2-3 は obsolete として閉じる．
- O12：試験用の component は `crates/ezsdr-acceptance` の中に置き，配らない（EA-7 と同じ扱い）．
- O13：段 B と C の試験は新しいファイルに置き，#74 が変えている `tests/reactive.rs` と `tests/uhd.rs` を避ける．

---

## 10. 確信の低い点（上から順に）

1. **判断1 の取り下げが，owner の 12-05 の意図と合っているか．** §0 の事実は VERIFIED．ただし owner が `untimed` を，radio の retune ではなく将来の装置（HackRF の untimed な設定一般）のために残したかった可能性がある．その場合でも，宣言する key がない class を今入れるのは P1 に反する．しかし owner の動機を推し量っているのは私である．
2. **SampleClock の持ち主を型にすることの実際の大きさ．**
   - Provider の API と JSON の形を変えずに済むか．
   - capture Sink と SigMF の書き手が Executor の持つ clock をそのまま扱えるか．
   - 入力の SampleClock が `start_rx` で替わったとき，Executor が自分の出力の clock を閉じて新しく始める手順．
   - どれも INFERRED で，試していない．
3. **実機の data thread の性能と取り込みの memory．**
   - 1 本の data thread に component と capture Sink を載せて，bench の rate で間に合うか．
   - x3xx の lead の中で PONG を返せるか．
   - 作った waveform を Run の終わりまで持つ方針が，長い Run で許容できるか．
   - 測った値はない．段 B と E の bench と試験で確かめる．

## Orchestrator log
- 2026-12-05 owner — P10-1 = A: generality decision 1 (`untimed`) is withdrawn; its premise ended with note 47 (every radio key is `cold`, design/07-radio-model.md:253, plan/phase8/47-no-change-while-streaming.md:29,41). Update classes stay four; generality decision 4 (UC-6 wording) goes into Phase 10 stage A.
- 2026-12-05 owner — P10-2 = A: the native Executor runs in device-paced classes on the one KC-46 data thread; NX-4 removed; per-Island threads, affinity, rt_policy stay refused in v4.0. Owner asked whether the data thread's load makes streaming drop.
- 2026-12-05 owner — P10-3 = A: a component's generated waveform is ingested as a Run input like a client's (RS-44a), listed in Manifest.inputs and held to the Run's end; BurstRecord gains the waveform hash; link-fed TX after the freeze. Orchestrator answer to the data-thread concern recorded: uhd-rx threads and the non-blocking HostPool keep device reads independent of the data thread (design/18:47,149; hostmem lib.rs:29-48); a slow data thread shows as link drops (gaps) and late PONGs; CPU contention with uhd-rx is the INFERRED risk, measured in stage B with host load; KL Ceiling text.
- 2026-12-05 owner — P10-4 = A: budget is a run-time check on hardware only (per step, host.monotonic, PROCESSOR_DEADLINE_MISS {component, budget, elapsed}); no simulated processing time (R4 withdrawn); MA-39 arithmetic withdrawn. Orchestrator detail: first miss as an event, then rate-limited counted events, totals and max in Manifest stats; default reaction record-and-continue (to verify). Owner confirmed: a few misses are fine as long as no receive sample overflows; data loss is judged by gaps and late bursts, not by misses.
- 2026-12-05 owner — P10-5 = A extended: (1) rate-changing Processors allowed in v4.0, SampleClock owner typed (Provider stream or component out port); (2) intermittent output allowed (e.g. a power-gated pass-through), represented as gaps on the same SampleClock (time jump + GAP_BEFORE); (3) a new GapCause for samples a component deliberately did not emit (name e.g. Omitted), so gating and loss stay distinct (§23). Evidence: GapCause variants crates/ezsdr-kernel/src/stream/continuity.rs:23-37; HD-10 counts delivered samples across gaps; EA-17d pieces. Clock-change interaction (restart) to stage D test plan.
- 2026-12-05 owner — P10-6 = B (reverses the draft's A): a Session accepts a component graph at connect (Python e.g. connect(profile, graph=...)); captures from component outputs and Session set on component parameters; the Kernel part (RS-12 implicit Spec may carry a graph; RS-13 Session actions to components) lands before the freeze; protocol/server/Python as Phase 10 stage F after #74 lands; KL-24 Session half resolved. Unchanged: the shipped ezsdr-server carries no component. Recorded as post-freeze item: an external-process (e.g. Python) Executor Module; Phase 10 exit checks that the frozen Module API does not preclude it. Owner: "かなり有用".
- 2026-12-05 owner — P10-7 = A: PDUs and component results stay inside the graph in v4.0 (no PDU Sink, no Python PDU path, no component-declared event kinds); users see results through captures (incl. Processor outputs from a Session, P10-5/6), BurstRecords (P10-3) and radio events; the first exit is Phase 11 TUN/TAP; a PDU Sink can be added later as a Module (stage D checks the contract admits it).
- 2026-12-05 orchestrator — all seven owner decisions taken; next: Fable 5.2 adversarial review of the chosen direction (P10-1..7 with B for 6 and the extended 5), then the plan file plan/phase10/00-overview.md.

### Fable 5.2 review (2026-12-05, fable-review.md; 206k tokens, 24 tool uses, 5.9 min) — orchestrator's dispositions
- Adopted, decided by the orchestrator: B2's loss-dominates rule for OMITTED (flag bit, SC-10/13/20b/30/31 text; loss is overstated, never hidden); M2 (EA-14's default child profile strips the parent's Islands); M5 (component SampleClock rules: origin = image of the input's, a new input domain ends the output clock, `lost` in output ticks); M4's EventSource::Component and no Executor-side limiter (RS-34a already bounds); the minors; the 8 pre-freeze must-haves; staging A, B, C, C′, D1, D2, E, F (D and E touch the server's reply schema, so they wait for #74 too); the 11 test sequences go to the stage briefs.
- To the owner, one at a time: (1) B1 NX-6 — a refused component Action is dropped and counted with an event instead of failing the Session; (2) B3 — generated waveforms go to a bounded transient store with the hash in BurstRecord and a count in the Manifest, not to `inputs` (revises P10-3); (3) M3 — `connect(profile, …, session_spec={graph, inputs, policies, extensions})` instead of `graph=`; (4) B2's user-visible half — whether a capture whose only gaps are `Omitted` raises CaptureGap, and `capture(n)` on a closed gate; (5) M4 — P10-4's "max in Manifest stats" dropped or moved into the event payload; M1's KL text (the 5 s abort) comes with stage B.
- Owner 2026-12-05 (1/5, B1): **A** — a refused component Action is dropped, counted and reported with an event; the Session goes on; only an Executor-internal error fails the step (NX-6 amended in stage C′).
- Owner 2026-12-05 (2/5, B3): **A** — generated waveforms go to a bounded transient store, hash in BurstRecord, count in the Manifest; not `inputs`. Owner asked for a switch to keep them; orchestrator proposed (INFERRED, not reviewed): a Spec/session_spec policy `generated_waveforms.keep` (default off); on: written as artifacts off the data thread, deduplicated by hash, with a byte cap; at the cap keeping stops and is counted, TX never waits. Pending the owner's word.
- Owner 2026-12-05 (2/5 follow-up): wants a count-only mode ("what is a hash alone for?"). Orchestrator proposal: one policy `generated_waveforms: count | hash | keep`, default `count` (no hashing on the data thread); `hash` puts the hash in BurstRecord (for comparing Runs and NX-9 determinism checks); `keep` = hash + artifacts deduplicated, byte cap, counted when over. Pending the owner's word.
- Owner 2026-12-05 (2/5 settled): `generated_waveforms: count | hash | keep`, default `count`. Revises P10-3 (no `inputs`, no hash by default). `keep`'s byte cap and dedup go to stage E's design (Fable review before code).
- Owner 2026-12-05 (2/5 addendum): record the waveform's length with the hash. Orchestrator: BurstRecord has `samples` (sent) and `wraps` but no waveform length (crates/ezsdr-kernel/src/stream/burst.rs:161-177); `samples` differs after a Stop or a repeat. Proposed: `waveform_len` in BurstRecord in every mode (8 bytes, no hashing). Pending the owner's word.
- Owner 2026-12-05 (3/5, M3): **A** — `connect(profile, …, session_spec={graph, inputs, policies, extensions})`, merged into the Run's Spec and hash; replaces `graph=`.
- Owner 2026-12-05 (2/5 addendum settled): `waveform_len` in BurstRecord in every mode.
- Owner 2026-12-05 (4/5, B2 user-visible): (a) **A** — an all-`Omitted` capture still raises CaptureGap (text names Omitted, points to pieces; an example for gated output); (b) **A** — a capture on gated output is used with a timeout, and a timed-out request is cancelled so it does not block later ones. Owner's use case for stage D's brief: a receiver waiting for a burst keeps several requests outstanding (re-issue as each completes or times out) so no frame is missed; a frame split across two captures is stitched by the pieces' SampleClock ticks. Test sequence to add.
- Owner 2026-12-05 (5/5, M4): **A** — `EventSource::Component`, the existing RS-34a bound (first N per row, every event counted), `elapsed` in a 16-byte payload, no Executor stats section; the exact maximum beyond N is not kept. Revises P10-4.
- Stage D1 (2026-12-06): Sol's stage code review (2 majors: the PDU tests did not judge the requested Action; feed loss was not separated from a verdict) and the re-checks by Opus and Gemini Neon are fixed in a527fd88 (records `~/.cache/ezsdr-fixes/2026-12-06-p10d1/`; they move to `reviews/` at the gate). D1's spec and KL text waits for #74's landing (lane 1 owns design/02, the Vision and KNOWN_LIMITATIONS).
- Owner 2026-12-06 (D2, OD6): a component output clock's recorded end is the input clock's `ended_at` when set, otherwise the last consumed input sample's end rounded **up** to an integer root tick; the old clock is ended and the new one registered on the first input block of the new domain, even if it emits nothing; a same-rate replacement counts as a domain change. The clock is also ended when the component stops, by the same rule, so every clock is closed in the Manifest when the Run ends.
- Owner 2026-12-06 (D2, OD14): a drop carried to a component's input domain change is reported on the new clock's first block as a zero-extent gap with the carried qualifiers; a drop after the last block at stop cannot be represented in the capture — stated in TM-13f and a KNOWN_LIMITATIONS entry, with `links[].drops` as the record.
- Owner 2026-12-06 (D2, OD7): CaptureGap's text is `<reason> (every gap is Omitted: samples a component left out on purpose; Session.pieces() returns the delivered pieces)`, appended to every refusal reason only when every gap is Omitted with no channel gap or invalid stretch; `Piece` unchanged. D2's test plan is final (revision 3, reviewed by Sol and Neon, re-checked by Opus and Neon; `~/.cache/ezsdr-fixes/2026-12-06-p10d2/`); its code waits for #74.
- Owner 2026-12-06 (stage E design, Opus draft + Fable 5.2 review; `~/.cache/ezsdr-fixes/2026-12-06-p10e/owner-decisions.md`): (Q1) a component submits generated bytes with each burst; a refused one is counted and reported (NX-6), not returned. (Q2) generated bytes not yet taken by their Provider are bounded at 1 GiB (Kernel constant); over it the burst is refused with check `ezsdr.generated`. (Q3, renamed by F-Q2) the Manifest always carries `generated_waveforms { admitted, kept, not_kept }`; BurstRecord carries `waveform_len` always and `waveform_hash` under hash/keep. (Q4) an input waveform's hash goes into its BurstRecord in every mode. (Q5, the owner's proposal, revises the draft's D6) `keep` spills to disk during the Run through the keeper's writer thread: 256 MiB unwritten and 4 GiB written, fixed caps; the transmit never waits. (Q6) kept waveforms are raw cf32 `generated-<n>.cf32`, the bytes handed over, so the file's hash is `waveform_hash`; sc16 rejected (lossy, breaks the hash↔file link).
- Owner 2026-12-06 (stage E, after Fable): (F-Q1) under `keep` a Simulation Run waits for the writer at 256 MiB unwritten (NX-9); a device-paced Run never waits. (F-Q2) `kept` lists complete files only (written in place under the final name, never renamed: see S3b); `not_kept` counts every admitted generated burst not kept; the first write failure stops keeping and is one cleanup failure. (F-Q3) at most 4096 kept waveforms per Run. (F-Q4) RS-8a's 5 s stays; a KL entry says up to the last 256 MiB may be missing on a slow disk, counted in `not_kept`. (F-Q5) the frozen signatures take an opaque Kernel `Waveform` (cheap clone, hash memoised) instead of `Arc<[u8]>`. (F-Q6) stage E does not bound booked-but-unsent bursts or BurstRecords: a KL entry, and issues #137 and #138. Still the orchestrator's before E's brief: Fable A1 (bytes in a field of `Dispatched` instead of a store) and the 9 minors.
- Stage E, decisions after the design (2026-12-08; the full records are `reviews/e-*` at landing; the design text is `~/.cache/ezsdr-fixes/2026-12-06-p10e/design.md` with its section 12): (D-a) the keeper's `unwritten` counts bytes offered and not yet answered; a stepped submission waits for the keeper only after admission, with no coordinator lock held, and two waiting submitters cannot deadlock a healthy writer. (D-b, orchestrator) the server never joins `ezsdr-keeper`; `finish`, `disconnect` and a Spec Run's end close its channel. (D-c, orchestrator) bytes with any Action but a `TxBurst` (an `Abort` included) are refused `ezsdr.input` at KC-24 step 7. (OQ1, owner) an end request releases a stepped wait; the released waveform counts in `not_kept`. (OQ1', owner, after Opus S3a M2/M3 showed that no client stop reaches a wait on the control thread) each stepped wait is bounded at 5 s (RS-8a's value, a Kernel constant): past it keeping stops for the Run and one cleanup failure names the keeper's silence; a Policy reaction of the same turn does not release a wait. (OQ2, owner) the keeper's `m` advances at every attempt; a name is never reused; numbers may have holes; `kept` lists the valid files. (S3b, orchestrator, after Opus and Neon found that `rename` overwrote a foreign `generated-<m>.cf32`; replaced in the stage's code-review fix round 1, Sol M3) the keeper creates `generated-<m>.cf32` with `create_new` and writes the bytes through that handle in place, then answers `written`; a failure removes the path only while it is still the file the attempt created (same device and inode as the handle it keeps open), so a foreign file at the name is left alone and the attempt fails. Earlier designs (a reservation plus `.part` and rename; a `hard_link` publish) were dropped: the rename could replace a file put at the reservation, and the hard link failed on a filesystem without hard links.
