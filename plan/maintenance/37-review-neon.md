# Adversarial Design Review — 時刻を持たない装置・時刻のつながりを失う装置（draft v2：P+）

- レビュー担当：Gemini (Neon, High)，2026-12-19．対象：`/tmp/untimed-neon/review/design.md`（repo `aa923cc9`，read-only）．
- 結論：**FAIL**（Blocking 2，Major 7，Minor 2）．凍結前に閉じるべき Kernel 型・規範の穴（B1・B2）と，「coordinator 無変更で範囲 mark や近似が成立する」という前提の破れ（M1・M2・M5），混ぜた Run の判定漏れ（M4），test plan の盲点（M7）を直す必要がある．

---

## Blocking

### B1. `SampleClockRecord` の deserialization が `ClockEstimate` の形を検証しない（観点 2）
- **根拠（VERIFIED）**：`crates/ezsdr-kernel/src/time/domain.rs:144` は `#[serde(from = "wire::SampleClockRecord")]`（無失敗 `From`）で，`TryFrom` ではない．一方 `ClockRelation`（TM-14，`time/relation.rs:71-73`）と `RelativeBudget`（TM-15，`time/point.rs:231-240`）は deserialization でも constructor と同じ検査を通す．draft §7.3 は `register_estimated_sample_clock` の検査しか書かず，§5.2 T10 も JSON 復元の検証が抜けている．
- **故障シナリオ**：負の `uncertainty` や `uncertainty.domain != record.root` を持つ壊れた `SampleClockRecord`（Manifest JSON）が `serde_json::from_str` で `Ok` になる．v4.0 凍結後に `Deserialize` を厳格化すると破壊的変更になる（AGENTS §3，TM-14 方針違反）．
- **修正**：`ClockEstimate::new(uncertainty, drift_uncertainty_ppb)`（`ticks >= 0` 検証）を置き，`SampleClockRecord` を `#[serde(try_from = "wire::SampleClockRecord")]` に変えて `estimate.uncertainty.domain == root` と `ticks >= 0` を登録時・復元時の両方で `Malformed { field }` 拒否する．T10 に round-trip 以外の不正 JSON 復元 test を追加する．

### B2. `TM-13e` に Radio Vocabulary 固有の記述を残したまま v4.0 凍結しようとしている（観点 2・5）
- **根拠（VERIFIED）**：`design/01-time-model.md:164`（TM-13e）末尾に `"no radio cold key ends or restarts a transmit stream's clock (RM-21, RM-27), and RM-25 places no origin for a re-created radio transmit clock."` がある．draft §4.6 はこれを「記述なので B2（凍結後）で直せる見込み（INFERRED）」と先送りしている．
- **故障シナリオ**：`design/01` は v4.0 で凍結する Kernel 規範（AGENTS §2・§3）であり，owner 判断 3（bladeRF の Run 中 rate 変更，`33-radio-generality.md` §6）で B2 が送信 rate 変更を入れると，凍結済み Kernel 規範と Vocabulary が正面から矛盾する．
- **修正**：段 K（凍結前）で TM-13e の当該一節を削除し（一般則「the new origin its Vocabulary places」だけを残す），radio 側の現行制約は spec 07（RM-25/RM-27）に置く（One home per topic，AGENTS §2）．

---

## Major

### M1. 「coordinator 無変更」が `KC-42`（`record_marks`）で破れ，`mark_artifact` を黙って取りこぼす（観点 1）
- **根拠（VERIFIED）**：draft §5.1（RS-30 行）は「写せるので範囲で正しく付く」と主張するが，`crates/ezsdr-kernel/src/coordinator/ending.rs:483-506` は `start <= at && at < end` を `estimate` を無視して点比較する．
- **故障シナリオ**：(a) H が 40 ppm（§7.2 例）で 100〜600 s 連続受信すると，SampleClock の root 射影は host `now` から 4〜24 ms ずれる．その間の 10 ms capture に対し，`now`（primary root）で打刻された `mark_artifact` event が `[start, end)` の外に出て `artifact.marks` に付かない．(b) H の欠落で区間 0 を `ended_at` で終え，event を `ended_at` または検知時の `now`（`m0_state` poll 遅延後）で打刻すると，半開区間 `[start, end)` から外れ，§3 の「欠落が起きたら capture に印が付く」と RS-30 に反する．
- **修正**：`ending.rs:record_marks` で `first`/`last`（および派生 clock の `time`）に `estimate` があるときだけ `[start - bound, end + bound]` へ広げて判定する（`estimate: None` の X3xx は無変更で完全一致）．どうしても coordinator を触らないなら，KC-42 と KL-新1 に「推定 clock では誤差幅内の mark を取りこぼしうる」と明記し，owner の了承を取り直す（§3 要件との整合確認が必要）．

### M2. 1 GHz root の lattice 丸め（`KC-15`・§4.1）と正 drift の `origin >= ended_at` 固定が時刻を壊す（観点 1）
- **根拠（VERIFIED）**：`coordinator/pipeline.rs:757-774`（KC-15）は `L = lcm(root_ticks_per_tick.num())` で T0 を切り上げ，draft §4.1 も全区間の origin を RM-25 の lattice へ丸め，さらに `ended_at` 以上へ寄せる．`pipeline.rs:1271-1277`（RS-19），`ezsdr-sink-capture/src/lib.rs:353-385`（HD-10），`ezsdr-exec-native/src/instant.rs:13-32`（NX-11/12），`stream/burst.rs:95-115`（SC-27）はすべて変換後の root 値を `now` と直接比較する．
- **故障シナリオ**：
  1. **Lattice 肥大**：HackRF（任意整数 Hz 分数合成）や bladeRF（2 Hz 刻み，520 834 Hz，`33-radio-generality.md` G12）で 10 と互いに素な rate（例 `2_000_001` Hz）を 1 GHz root に載せると `num = 10^9`（1 秒）．`KC-15` で `connect()` が最大 1 秒待ち，§4.1 の lattice 丸めで再開のたびに `origin` が次の 1 秒境界へ飛び，`estimate.uncertainty` が無意味に最大 1 000 ms 膨らむ．
  2. **正 drift の片道ラチェット**：H の水晶が host より +40 ppm 速く 1 000 s 走ると `ended_at = host_now + 40 ms`．§4.1 で次区間の `origin` を `ended_at` に寄せると clock が恒久的に未来へ張り付き，`RS-19` の untimed action が +40 ms 先へ送られ，`capture(N, at=after(0.02))` は `lower < 0` で待機せず即開始し，`SetTimer(block_time)` が 40 ms 遅延する．逆に -40 ppm 遅いと Reactor の `TxBurst(block_time + 10ms)` が毎回 `host_now` より過去になり `SC-27` で全件 `TIME_ERROR` になる．
- **修正**：(1) H の RM-25 節では host 推定 origin の lattice 丸めを課さない（H1 で rate 格子を `10^9 / rate` の分子が小さい値に絞るか，1 秒上限を明記）．(2) 正負 drift と `origin >= ended_at` 寄せの副作用（未来張り付き・reactive TX 遅着）を設計と KL-新1 に明記し，T1〜T8 に非零 drift と端数 rate を入れる．

### M3. `ClockRegistry` の O(log N) 参照欠如と `TM-13f`/`TM-13d` の責務分散（観点 2）
- **根拠（VERIFIED）**：`time/domain.rs:265` は既に `record_positions: BTreeMap<ClockDomainId, usize>` を持つが，draft §7.3 は `TM-13f` component に `sample_clock_records()`（`domain.rs:492-494`，Run 全体の全 record の `Vec` clone）を読ませる．また §10 は `TM-13f`（`design/01:168`）を変更せず port clock の `estimate` 引き継ぎを `TM-13d` にだけ置く．
- **故障シナリオ**：再開の多い H の Run で component が domain 変更のたびに全 `SampleClockRecord` を data thread 上で clone・線形走査する（SC-9・#152 の趣旨に反する）．さらに `TM-13f` だけを読んで component を書く実装者が `estimate` の複写を見落とす（AGENTS §2「One home per topic」違反）．
- **修正**：段 K で `ClockRegistry::sample_clock_record(&self, id: ClockDomainId) -> Option<SampleClockRecord>`（`record_positions` を使う 3 行）を追加し，port clock の `estimate` 複写義務は `TM-13f` に置いて `TM-13d` から参照する．

### M4. 「Module だけで混ぜた Run を断れる」は 2 台の H・Mock+H・将来の時刻つき Provider で綻びがある（観点 3）
- **根拠（VERIFIED）**：draft §4.2 は「epoch の `set_by` で H の **binding** を名指す」，§6 は「自分の **Module** の host の root」と記述が食い違う．また §6 は「MockRadio は root を確かめない（`ezsdr-mock-radio/src/lib.rs:2843`）ので Mock と H は `prepare` では断られない」と書くが，`coordinator/pipeline.rs:239-248`（KC-2a）は device-paced class で stepped Provider（MockRadio）を `plan()` で既に断る．
- **故障シナリオ**：(a) §6 どおり `set_by` が Module 名だけなら，2 台の HackRF（独立水晶・独立 USB）が同じ primary root で `prepare` を通り，`TM-4` が両者の sample を「正確変換」してしまう．(b) `UR-6` 型のチェック（`ezsdr-radio-uhd/src/provider/mod.rs:651-659`，`authority.rs:361-368`）を Radio Model の共通義務にしない限り，将来の時刻つき Provider が H の Authority 下で無検査に通る．
- **修正**：(1) H の `set_by` に必ず instance 識別子（serial/args，UR-7 と同形）を含め，2 台の H も `prepare` で断るよう §4.2・§6 を統一する．(2) Mock+H は `SimEngine` 側なら H の `prepare`，H Authority 側なら `KC-2a` で既に断られる事実へ §6 を訂正する．(3) 時刻つき radio Provider の primary root 検証を spec 07 の Producer obligation として明記する．

### M5. bladeRF B2 の送信 rate 変更：`Spec.schedule` で壊れ，段 K で送信 clock 置換も未検証（観点 5）
- **根拠（VERIFIED）**：`coordinator/pipeline.rs:782-907`（KC-16・KC-17）と `coordinator/admission.rs:143-152`（KC-24 step 7，`state.rs:505-507`）は，`spec.schedule` の全 timed entry を **`arm` 時点で** `prepare` 宣言済みの TX clock へ変換・固定する．また `33-radio-generality.md` G11 は bladeRF の RX/TX rate 連動（INFERRED）を指摘するが，draft §4.6 は「coordinator が TX clock の作り直しを通すかは B2 で確かめる」と凍結後へ回している．
- **故障シナリオ**：`Spec.schedule` に「`T0+1s` で `sample_rate_hz` の `cold` 変更 → `T0+2s` で `TxBurst`」を書くと，`arm` で後者の `at` が旧 rate の `tx_clock_0` に固定され，変更後に `tx_clock_0` が終了した状態で Provider に届き `BurstTracker` が `DomainMismatch` で失敗する．また Session でも Provider が rate 変更完了（`KC-21a`）前に新 TX clock を登録しなければ，次の `TxBurst` が `SC-23: has no running transmit SampleClock` で拒否される．
- **修正**：(1) 段 K の test に Session での TX clock 置換（`end(tx_0)` → `declare` → `register_estimated_sample_clock(tx_1)` → `TxBurst` admission）を追加して coordinator 経路を凍結前に実証する．(2) `Spec.schedule` 内の `cold` rate 変更後の `TxBurst` は `KC-17` の構造上不可である Ceiling を明記し，判断 3 の約束（Session のみか Spec schedule も含むか）を owner に確認する．

### M6. 利用者に見える挙動：`next_at` の誤案内・誤成功と，連続 `request()` 間の欠落隠蔽（観点 4）
- **根拠（VERIFIED）**：
  - `python/ezsdr/session.py:686-690`（`next_at`）：`if clock["ended_at"] is not None or origin > start["ticks"]` のみ判定し，エラー文は `"(stopped, or its rate changed since)"`．
  - `crates/ezsdr-sink-capture/src/lib.rs:353-355, 750-762`（HD-10）：`seam` は同一 `SampleClock` 内のみ保持され，`seam` が切れた状態で `at >= origin_1`（または `at: None`）だと `clip_leading_gap` が `GAP_BEFORE | RESTARTED` を消去する．
- **故障シナリオ**：(a) `start = sdr.after(0.5)` の直後に H が欠落・再開し `origin_1 <= start` になると，`next_at(start, period)` がエラーにならず誤った位相を返す；逆に `origin_1 > start` のエラー文は欠落再開に一切触れず利用者を迷わせる（§4.8 UX 問い 1 に反する）．(b) `req1 = rx.request(N); req2 = rx.request(N)` のちょうど境目で H が欠落・再開すると（X3xx では同一 clock のため `req2` が `CaptureGap` を出す），H では clock が変わり `seam` が消え，条件次第で `clip_leading_gap` が `RESTARTED` を剥がし，`req1`・`req2` とも正常配列を返して欠落が隠れる．
- **修正**：`next_at` の挙動（`estimate` 付き clock を拒否するか近似として許容し，エラー文に欠落再開を含めるか）と，pipelined `request()` 境界での `seam` 断絶を §4.8・KL-新1/新2 に明記する（必要なら H1 で `session.py` 文言更新）．

### M7. 偽 Provider の test plan（T1〜T12）が上記故障を検出できない（観点 6）
- **根拠（VERIFIED）**：draft §5.2 の `UntimedFake` は 1 GHz root に対し割り切れる ratio 50（20 MS/s）・drift 0 のみで，TX clock 置換も JSON 復元も境界条件も無い．
- **故障シナリオ**：M1（drift 下の `record_marks` 取りこぼし），M2（端数 rate の `L` 肥大，正負 drift での `origin > now` / `block_end < now`），B1（不正 `estimate` の JSON 復元），M5（TX clock 置換），M6（seam 境界の欠落再開），および `stream_clock.rs`（gate/decimator が `GAP_BEFORE | RESTARTED, lost: None` を受けて伝搬する経路）のいずれも T1〜T12 を素通りする．
- **修正**：T1 に非約数 rate（例 `2_000_001` Hz 等），T3 に TX clock 置換（B2 模擬），T5 に drift/誤差下の mark 境界，T7 に「再開直前・直後の連続 `request()`」と「`at < origin_1` で再開 block から始まる capture」，T10 に不正 JSON の `SampleClockRecord` 復元，T11 に gate/decimator へ `GAP_BEFORE | RESTARTED, lost: None` を流す検証を追加する．

---

## Minor

### m1. §4.2 の初回 `origin` と `uncertainty` の二重計上・`TM-13d` TX 起点の曖昧さ（観点 1・2）
- **根拠（VERIFIED）**：draft §4.2 は初回区間の `origin` を推定値（§5.2 では `T0 + δ`）としつつ「T0 との差も幅に入る」と書くが，§4.3・§7.1（TM-13d）は `uncertainty` を「clock 上の瞬間（`origin`）と真の最初の sample との差」と定義している．また `origin = T0 + δ` で `GAP_BEFORE` 無しだと，`Spec.schedule` の `offset_ticks: 0` capture が無警告で `T0 + δ` から始まる（`ezsdr-sink-capture/src/lib.rs:365-405`）．さらに TM-13d は TX の「start」を burst 先頭とするが，bladeRF の rate 変更後 TX は装置時刻付きのため起点は clock の `origin` になる．
- **修正**：§4.2 から「T0 との差も幅に入る」を削除して §4.3/§7.1 に揃え（`origin = T0` とするなら §4.3 側を合わせる），TM-13d で「host 開始の burst は各 burst 先頭，装置時刻つき clock は `origin`」と書き分ける．

### m2. X3xx 既存 script との差分・`SigMF` と `RX_OVERFLOW` の扱い（観点 4）
- **根拠（VERIFIED）**：§4.4 は H の欠落を新 event kind にするため，X3xx 向けに `wait_for(["radio.RX_OVERFLOW"])` や `stats.rx_overflows` を見る script は H で 0 件のままになる．また `ezsdr-sink-capture/src/sigmf.rs:95-108` は `estimate` を `.sigmf-meta` に書かないため，SigMF 単体では推定時刻と判別できない．さらに H は半二重（G10）のため `aligned` で TX+RX を同時開始する X3xx script は動かない．
- **修正**：§4.8 と KL-新1/新2 に (1) `RX_OVERFLOW` ではなく新 kind で通知されること，(2) `.sigmf-meta` は `estimate` を持たないため Manifest を読むこと，(3) 半二重による `aligned(tx+rx)` 不可を各 1 行で補う．

---

**総合判定：FAIL**（B1・B2・M1〜M7 を設計へ反映後に再レビュー）．
