# Ez-SDR v4 — Handoff (2026-11-21)

次のセッション（人間・AI どちらでも）が最初に読む現状メモ．**今のことだけ**を書く：どこに何があるか，何が未解決か，owner の判断待ち，次に何をするか．終わった作業の記録はその置き場（`plan/phaseN/00-overview.md` か各計画ファイル）に書き，ここには1行の参照だけ残す（AGENTS.md §9．`rules.py` が 300 行・40 000 byte を超えると落ちる）．2026-10-14 までここにあった記録も同じ日に各置き場へ移した．

開発の恒常的なルールは [AGENTS.md](AGENTS.md)．

## 1. 今の状態

- **Phase 1〜7 は Gate X 受理済み**．Phase 7（UHD Provider `ezsdr.radio.uhd`）は 2026-10-01 に X300＋OBX で bench B0–B9 を通してクローズ（[plan/phase7/00-overview.md](plan/phase7/00-overview.md) §11，[bench-results.md](plan/phase7/bench-results.md)）．accepted specs の一覧は AGENTS.md §1・§2．
- **凍結前の改修（項目1〜8）は完了**（[plan/maintenance/24-prefreeze-audit.md](plan/maintenance/24-prefreeze-audit.md)）．最後の項目8（spec 01〜06 を DA-1 形式に）は 2026-10-14 に完了（[計画31](plan/maintenance/31-item8-kernel-specs.md) §10）．その前の保守の記録は各計画ファイル（Phase 7 クローズから spec 20 までは [audits-2026-10.md](plan/maintenance/audits-2026-10.md)）．
- **spec 22 の DA-3 手順2（spec 07・09・18 を DA-1 形式に）は 2026-10-15 に完了**（spec 22 の Status 行）．残る手順3・5 と文書監査の残りは §3．
- **Phase 8（Mock ↔ X310 parity）は Gate P 受理**（owner 2026-10-17）：計画 [plan/phase8/00-overview.md](plan/phase8/00-overview.md)（判断 P1〜P6，段階，bench BP0〜BP5，出口条件），設計 [33-channels-and-streams.md](plan/phase8/33-channels-and-streams.md)（channel と stream，混在 board，`x3xx`，Kernel の変更は `KeyDecl` の番号付き segment だけ）．レビューと調査は `plan/phase8/reviews/`・`research/`．
- **Phase 8 の段階 1（channel と stream，1a〜1b-7b），設計メモ 35〜43，段階 3（測定と実機の準備：3a〜3g，D9a，MA1，43a，TXP，3c-3b，TXS）は完了**（2026-10-17〜29）．各段階の記録は [計画](plan/phase8/00-overview.md) §8 の判断ログ，レビューは `plan/phase8/reviews/`，実機の結果は [bench-results.md](plan/phase8/bench-results.md)．
- 実装：13 crate（`crates/`），schema（`schemas/`），Python package（`python/ezsdr`）．確認の手順は §5．
- open issue（2026-11-21）：#73，#74 と，8b の頭に回した P3（#122．`phase:8b`）．#97（`read` が artifact を丸ごとメモリに載せる）は 2026-12-02 に済（[53](plan/phase8/53-capture-in-memory.md) S1：server は 64 KiB の buffer で流し，client は `size_bytes` の buffer を一度だけ確保．記録 `plan/phase8b/reviews/n97-*`）．#128（Run の event の一覧の上限）は 2026-12-01 に済（RS-34a・RS-34b，KL-48．記録 `plan/phase8b/reviews/n128-*`）．#124（計算した rate が格子点と 1 ulp ずれる）は 2026-12-01 に済（Kernel の `spec::close`，SB-6a．記録 `plan/phase8b/reviews/n124-*`）．#123（prepare の報告が予告した key を `effective` から落とすと通った）は 2026-11-21 に済（記録 `reviews/n123-*`）．#56 は 2026-11-20 に記録の証拠で閉じた．Mock が実機より緩い 3 件（[54](plan/phase8/54-mock-vs-x310.md) の L）は済：#125・#127（2026-11-20，`reviews/n125-*`），#126（2026-11-21，`reviews/n126-*`：満杯の Block link は捨てて gap に）．8b-1（止まった stop の join を段ごとに 1 s）は 2026-11-21 に済（`plan/phase8b/reviews/8b1-*`）．mutation の全リストは 16 shard × 2 CPU（2026-11-21）．揺れる試験 #107・#109 は 2026-11-19 に済（記録 `reviews/n107-*`）．規則の sweep のコード側 #102〜#105 は 2026-11-18 に済（記録 `reviews/n102-*`・`reviews/n103-*`・`reviews/n105-*`）．三振規則：`admission-per-origin` の設計メモは 2026-11-19 に済（記録 `reviews/sb9a-*`，SB-9a を撤回）．#112・#114 は 2026-11-19 に済（記録 `reviews/n112-*`）．#115・#116 は 2026-11-19 に済（記録 `reviews/n115-*`）．流れ 1 の道具の修正（S4・S5・C2）は 2026-11-19 に済（記録 `reviews/tools-*`）．#111・#119 は 2026-11-20 に済（記録 `reviews/n111-*`，三振 `supplied-callback-under-lock` の設計メモ `reviews/n111-note.md`）．#120・#121 は 2026-11-20 に済（記録 `reviews/n120-*`：KC-24a の規則をコーディネータの全 lock に広げた）．#117 は 2026-11-20 に済（記録 `reviews/n117-*`），#118 は 8b へ（`phase:8b`）．#110・#113 は 2026-11-20 に済（記録 `reviews/n110-*`）．Phase 8 の締めの振り返りは 2026-11-20 に owner が D1〜D7 を決定（[52](plan/phase8/52-phase8-end-review.md)：mutation は手書きの行を gate に残し生成器は凍結前の見渡し，テストは作り直さず 8b の終わりに測り直す，計画の紙の再確認は 1 回まで，負債 36 件の仕分け，④ は 8b の step 0 へ，stat `tx_close_past_record_front` を削除）．それ以前の経緯は各 issue と `plan/phase8/reviews/`．

## 2. 次にすること

0. **bench の 1 日目（2026-11-30・12-01）と 2 日目（2026-12-02）は済み**．結果と記録は [bench-results.md](plan/phase8/bench-results.md) の 2 つの節（`bench/2026-11-30-*`，`bench/2026-12-02-*`）．2 日目で決まるのを待つもの（owner）：65 536 の block の 1 MS/s が 140 ms を超えた件，H4 の下の S9 の FAIL，KL-5（B3），F1 の KL の文．8b-2・#124・#128・TXP B3′ は 2026-12-01 に着地（記録 `plan/phase8b/reviews/8b2-*`，`n124-*`，`n128-*`，`plan/phase8/reviews/txpb3-*`）．**8b-3 は 2026-12-02 に着地**（一つの PPS の縁で全装置の時刻を入れる．記録 `plan/phase8b/reviews/8b3-*`，gate `plan/phase8/reviews/8b3-gate.json`，決定の記録 [01-device-bundle](plan/phase8b/01-device-bundle.md) §10.1．D1 は実機で PASS，D2 は次の bench：bench.md の末尾）．**8b-4 は 2026-12-03 に着地**（一つの binding が N ≥ 2 台の X3xx を開く．記録 `plan/phase8b/reviews/8b4-*`，gate `plan/phase8/reviews/8b4-gate.json`．KL-49〜51 と KL-1/2/6/15．Sol の major〈喪失で全 handle に印〉は owner の F2 で却下．2 台の実機の試験と N = 2 の server connect は次の bench：bench.md の末尾）．**次**：流れ 2 で #73 S2〜S4，その後 overflow_restart の実装（設計は owner が決定済み，`~/.cache/ezsdr-fixes/2026-12-02-ovr/design.md`）；流れ 1 で 8b-5（MockRadio の複数台と RM-28 の timekeeper の拒否を外す，[01-device-bundle](plan/phase8b/01-device-bundle.md) §13）．orchestrator の作業メモ：`~/.cache/ezsdr-fixes/state-2026-12-02.md`．
1. **今の順番**（2026-11-09．それまでの順番と各段階の記録は [00-overview](plan/phase8/00-overview.md) の末尾の「handoff §2 の 1 の順番の記録」）：(1)〜(12)（段階 5 の実機から #89 まで，2026-11-09〜11）は済：[00-overview](plan/phase8/00-overview.md) の末尾の「handoff §2 の 1 の順番の記録」の 2026-11-12 の段落，(13)〜(24)（E2b から #98 まで，2026-11-12）は済：同じ記録の 2026-11-13 の段落，(25)〜(32)（note 51 段 2a から #75，段 2c まで，2026-11-13）は済：同じ記録の「2026-11-13 に handoff から移した（その 2）」の段落 → (33)〜(40)（#67 から保守表 3 の bench の道具まで，2026-11-13〜14）は済：同じ記録の「2026-11-17 に handoff から移した（その 3）」の段落 → (41) **11-15 の bench は 11-16 に両盤で済**（記録 [bench/2026-11-16-stage4](bench/2026-11-16-stage4/README.md)，KL-5．T200 は owner が調査を止め，200 MS/s の連続は 8c の Replay で）→ (42) **#106 は済**（2026-11-17，記録 `reviews/n106-*`：repeat は落ちるたびに再開する〈b′ をやめた〉，`stats` に `tx_resumes`・`tx_gap_samples`，Module の Run ごとの記録は種類ごとに最初の N 行〈selector `record_rows_per_kind`，既定 1000〉，残りは `record_bound` に数だけ，故障のない Run は全部残す．KL-46．Run の event の一覧の上限は §4）→ (43) **段階 4a は済**（2026-11-18，記録 `reviews/s4a-*`：command lead 5 ms を両 Provider，device lead 2 ms，受信 start lead 10 ms，10 GbE 1 本 8e8 B/s；受信の頭 2/13/18/24 個の 0 を Mock と Fake の全 start に〈KL-47〉；#75 (3) open flush は 3 回で確かめられなければ arm で拒否；probe の行の修正と受信だけの `hw_s5_rx_start_lead`．overflow と再開が重なると受信 start が遅れる件は #108〈KL-7，段階 4b〉） → (44) **11-18 の bench は済**（記録 [bench/2026-11-18-mt3](bench/2026-11-18-mt3/README.md)：受信 start lead 10 ms は両盤の 100 MS/s でも足りる，C1・C3・C4・C6 は両盤 PASS，C2 は道具の前提が外れて未決，C5 は #1 で split を観測 → RM-11 と KL-45 を直した〈owner〉．#106 の実機の確認は C7〈bt2〉で，D13 の記録の置き場は段階 4b の後〈4b が S4 の群を変えるため．orchestrator〉） → **今：段階 4b から Gate X まで．進め方（2 本の流れ，各段の難しさと実装役の分類，bench 1 回，owner の判断 2 つ）は [50-remaining-work.md](plan/phase8/50-remaining-work.md) §2**．流れ 1 の最初は段階 4b〈overflow の gap 140 ms，RM-17，#108．AGENTS §9 の step 0 の設計から〉，流れ 2 の最初は #105・#104 → **それまでの順の記録：[50-remaining-work.md](plan/phase8/50-remaining-work.md) §3 の仕分け**（並行の進め方は AGENTS §9 *Parallel lanes*）（2026-11-11．A の順：#96 → 試験の時刻の設計とその段〈#91 を含む，`~/.cache/ezsdr-fixes/2026-11-11-test-timing/`〉→ #92 → E2b → E3 → C2 → #75 → #67 が流れ 1〈main の作業ツリー〉，#90 → #95＋#94 → 受信の先頭の 0 が流れ 2〈worktree `~/local_work/Ez-SDRv4-n90`〉．変異行の全件と gate は二つの流れで重ねない．実機の項目〈#89 の後の確認と E9 → A1，(b) T1 の回帰，B1，#56，H1〜H5，段階 4〉は機材が使えるときに挟む）．
2. **その後**：TXP の B3（道具は 11-27 の記録を置いた後に作り，11-30 に流す），段階 4（4a・4b は済〈4b：2026-11-19，記録 `reviews/4b-*`〉．送信 1 channel 200 MS/s は host から送り続けると underflow する〈KL-5，8c の Replay で〉，`tx_in_flight_ns` 10 ms は INFERRED のまま．それを測る群は preemption に頼っていたので段階 5 で消えた．測るなら Stop を使う方法を実機の項目に足す），H3 は段階 4．**owner に（最初の bench の後）**：`overflow_restart_gap_ns` は `unmeasured` のままで，読み直しから再開までの推定を値とするか（基準は設計メモ 41 §8 の末尾）．**owner に（段階 4 の前後）**：今の UHD Module は流れていない chain にも時刻つきの周波数を渡しうり，DDC/DUC に残った設定が後の構成を上書きする（D9 で確認．設計メモ 39 §3 の推奨は `src/` の仕事，D9b と重なる所は D9b で）．**Phase 8 の終わり（8b の前）にコードとテストの組み立ての振り返り**（owner 2026-10-31．段階 1 の後の crate ごとの冗長の棚卸し〈owner 2026-10-19〉を広げたもの）：UHD の provider はテストが本体の約 5 倍（本体約 6 100 行，内のテスト約 18 700 行，`tests/` 約 11 800 行），手書きの mutation 行は約 2 000 行（Rust の字句で照合）．純粋な遷移のテストと操作の列の生成は設計メモ 45 の実験が答えるので，ここに残るのは mutant の自動生成（cargo-mutants など）と手書きの行の役割分担，テストの準備の共通化．まず過去の段階の増え方（変えた本体 1 行あたりのテスト行，振り直した test と row の数）を測り，設計メモで比べて owner に諮る．道具の選び方は v4.0 の凍結の前に決める．各段階のレビューで見つかった既存の保守の負債（AGENTS.md §9 Maintainability）はここへ集める．
   - **持ち越し**：[1b-4a の修正の報告](plan/phase8/reviews/1b4a-fix-reports.md) §9，[1b4e2-opus](plan/phase8/reviews/1b4e2-opus.md) §1（待ちが origin を越える場合，close の時点で読めない TX の report，`effective != e` の到達性），4d-3 の 1 件（plan の e2e は Manifest ファイルまで通さない．`rx_segment` の `channels` は 8b-2 で list にした）．
   - **進め方**：AGENTS.md §9．実装役とセルフレビューは §5．1 段階は本体とテストで約 1,500 行，テストの繰り返しは helper に，テスト計画は順序ごとに assert 1〜2 個．セルフレビューは 1 回，checklist 4 項目，`timeout 2400`，mutation を流さないと明記．指示書には「orchestrator のファイルは読むだけ，到達できる系列のテストを代わりなしで消さない，消した名前を `new` に持つ行と消したテストを `filter` に持つ行を grep する，実時間に頼るテストを足さない」を入れる．`mutation_watchdog.py` は削除の mutant と `new` がよくある語の行で誤報を出す．
3. **実機**（2026-10-29 の構成．2026-11-09 は att が三つの board とも 30 dB，#1 の `ref_locked` は false〈電源を入れ直しても変わらない〉，送信中の ssh 切断は #1 の TX/RX → 30 dB → splitter → #1 RX2 と #2 UBX RX2，[bench-results.md](plan/phase8/bench-results.md)）：#1 X300＋OBX（192.168.40.36，enp1s0f1np1，att 40 dB），#2 X300＋UBX（slot A）・CBX（slot B）（192.168.47.37，enp1s0f0np0，att 各 30 dB），#1 → #2 に PPS と 10 MHz（UHD の `test_pps_input` は成功．Module の外部 ref の道〈UR-7〉は未試験で 8b）．**送信の前に毎回 owner に att を確かめる**．CBX の 1.2〜6 GHz は raw probe の `SAFE_TX_HZ`（999.5〜1000.5 MHz）の外．残り：混在構成（BP4b），XG（BP4c），8b の 2 台の時刻差を測る RF 配線（1 つの信号を分配して両方の RX へ，減衰器付き）．8c は FPGA image に Replay・DDC/DUC（・FFT）の block があるかを `uhd_usrp_probe` で確かめる．
4. **その後の順番**（owner 2026-10-10，Vision §67，[28-forward-audit.md](plan/maintenance/28-forward-audit.md) 判断7）：8 → 8b（複数台：1 instance・1 root，判断1．`Session.aligned(at)`・`next_pps(k)`・`EpochRef::Pps` は実装済み，U12 は 8b）→ 8c（RFNoC：Replay，DDC/DUC．device FFT は FPGA image に block があるときだけ．UHD の RFNoC API は C++ のみなので UHD Module に薄い C++ 層が要る）→ **Radio Model と UHD Module の汎用性の点検**（owner 2026-10-24．設計メモ：A 別の SDR 系〈HackRF One・Pro，bladeRF 2.0．v3 の `v3/source/device/hackrf.d` が証拠〉，B X4xx・N3xx〈UHD 4.10 のソースを読むだけ〉．その後 HackRF One → bladeRF 2.0 の Module．Phase 8 の後・凍結前．紙の作業は段階 2 の合間に先にしてよい）→ 10（Processor/Reactor の実行エンジン，最小の PDU 経路）→ 全規則の確認 → 凍結レビュー → **v4.0 凍結** → 11+（Packet/PDU + TUN/TAP＝旧 Phase 9，WASM，GPU…）．

## 3. 未解決と owner の判断待ち（一覧はここだけ）

| 項目 | 中身 | いつ・どこで |
|---|---|---|
| 汎用性の点検の続き | 判断1〜4は決定（owner 2026-10-25）：1 instance ごとの宣言と新しい update class `untimed`，2 HackRF を受け入れ，時刻を持たない装置の模型は設計メモで（故障の時刻は厳密でなくてよい），3 bladeRF の Run の中の rate の変更は許し，変更の後の時刻は同じメモの模型で保証の外，4 UC-6 の command の格子を広げる．どれも Kernel に触れ，凍結前に amendment が要る | 凍結前（Phase 10 の前後，順番は owner と決める）．[33-radio-generality.md](plan/maintenance/33-radio-generality.md) §6 |
| H1〜H5 | H1：開始が遅れた複数 packet の burst．H2：burst 途中の Underflow（再開時刻，ずれ）．H3：TX の `max_num_samps`．H4：負荷下の uhd-tx・uhd-control の起床遅延．H5：保持した最後のサンプルの 2 ms 期限 | Phase 8 の bench |
| 受信の start lead | `rx_start_lead_ns` は 10 ms（段階 4a）．2026-11-18 に両盤の 10・100 MS/s で全 trial 成功（周波数を変える再開は 7.5 ms 要る．[bench/2026-11-18-mt3](bench/2026-11-18-mt3/README.md)）．200 MS/s は INFERRED．overflow と再開が重なると遅れる（#108，KL-7） | #108 は段階 4b |
| 測って決め直す値 | 受信の start lead の 200 MS/s（上の行），overflow の gap（`overflow_restart_gap_ns`，段階 4b），UR-17 の受信要求長の上限（残すと決定済み，実測で見直す） | 次の bench・段階 4b |
| 保守表の 3 の実機 | 実装は済（2026-11-14，`reviews/mt3-*`）．2026-11-18 に C1・C3・C4・C6 は両盤 PASS，C5 は #1 で split（RM-11・KL-45 を直した），C2 は 20/20 未決（[bench/2026-11-18-mt3](bench/2026-11-18-mt3/README.md)）．残り：C2 の道具の作り直し（100・200 MS/s では host が遅れを取り戻せないので「最後の chunk を期限前に渡す」前提が作れない），C7〈道具は bt2 で済 2026-11-20，記録 `reviews/bt2-*`，手順 [bench.md](plan/phase8/bench.md) C7：repeat の再開と m の掃引，#106 の実機の確認を兼ねる．2026-11-27 の bench で〉，C5 を別の盤で．保守表 4 は受け入れた（owner 2026-11-14，KL-13）．表は [audits-2026-10.md](plan/maintenance/audits-2026-10.md) | bt2 と C2 の道具は段階 4b の後 |
| spec 22 の残り | 手順3（DA-5 (b)：spec 11 を 08 へ統合）と手順5（spec 10・14・16）．受理済み（2026-10-07）で未実施，Phase 8 の後（手順3は取りやめも owner に確認）．手順2（spec 07・09・18 を DA-1 形式に．文書監査の D4・D5・D3 の spec 側・D11 を含む）は 2026-10-14〜15 に済み，記録は spec 22 の Status 行と各 spec の Changes 行 | 手順3の取りやめ（owner） |
| 文書監査の残り（2026-10-14） | D2（RX_OVERFLOW の `restart_gap_ns`・`lost`・件数が Mock と UHD で違う，#51 と同じ機構）・D10（値ごとの「緩い向き」）は Phase 8 の計画で（D12〜D14 は 2026-10-16 に済み：`rules.py` が OV/PO の ID を守る，AGENTS.md §2 に OV/PO の扱い，凍結チェックリストに PO，AGENTS.md と handoff の重複を削った） | Phase 8（D2 は段階2，D10 は P2 の比較テスト．D3 は段階1a で済み） |
| テストのない条件（2026-10-16） | Test 行の網羅調査（[計画32](plan/maintenance/32-test-line-sweep.md)）が `none named` に書いた 130 条件を仕分けた．A1（30 件，Kernel・Sink など）はテストを足し済み（2026-10-16，T01〜T33）．A2（14 件，RM/MR/UR）は 2026-10-25 に済み（T34〜T45，[reviews/a2-opus](plan/phase8/reviews/a2-opus.md)）．B（4 件，実機が要る）は Phase 8 の段階 4．C（82 件）は `none named` のまま | Phase 8 段階4（B） |
| Test 行の sweep（3 回目，2026-11-15） | 済み：全 spec を DeepSeek が確かめて直し，Sol がレビュー．SB-46・KC-30・KC-35 は本文をコードに合わせた（owner）．記録は [計画32](plan/maintenance/32-test-line-sweep.md) の Third sweep | なし |
| Provider の id を名乗る写し | 受け取り時の拒否で id を名乗る処理が MockRadio・UHD に約15か所ずつ（MR-18・UR-26 の一部は未固定）．1か所で id を渡す形にまとめると減る | 任意 |
| 規則ごとの確認への記録 | TM-21 の budget/block period 比較は未実装．TM-16c の既存テストは ManualTimeAuthority で paced Authority の規則を固定しない．SC-29 の SOB なし time jump の `requested_target` 不在と SOB 付き time jump の組合せは未固定．Authority の `now/schedule/cancel` の panic の扱いは規則との対応を要確認．RM-8 の `number()` は `Int` を `f64` に直すので，2^53 を超える整数の格子では別の値が coercion なしで適用されうる（今の格子では届かない．#124 の Terra） | 凍結前の全規則の確認（§4） |
| feature `uhd` の mutation | `uhd.rs` の規則は mutation の gate の外（image に libuhd がない）．Phase 8 の締めの振り返りで変異の道具の選び方と一緒に決める（orchestrator 2026-11-14，[50](plan/phase8/50-remaining-work.md) §2 D） | Phase 8 の締め |
| リモートからの利用 | owner 決定（2026-10-30）：ネットワークの listener は作らず，ssh で server の標準入出力を運ぶ（`EZSDR_SERVER` を `ssh -T <host> ezsdr-server` の wrapper に向ける．path は server 側のもの）．Phase 6 S9・Phase 7 §11 の「listener・server 所有の profile・認証は後の phase」を置き換える．送信中に ssh が切れたとき送信が止まることは 2026-11-09 の実機で確かめた（(i) の C1〜C3 PASS）．残り：ファイルを作らない capture（#73，既定をメモリに傾く．設計は 2026-11-20 に決定済の [53](plan/phase8/53-capture-in-memory.md)．S1 = #97 は 2026-12-02 に済，S2〜S4 は 8b-4 の後）と host の `sc16`（#74） | #73・#74 は Phase 8 の後・8b の前（owner 2026-10-30） |
| server の小さな文言 | `Ran.path` の doc と schema の説明に「書けなかったときは無い」を足せる（第6監査） | 任意 |
| 後の phase へ | Session replay と artifact store（frontend）．Phase 10 へ（Phase 5 から）：event edge，component parameter を適用する Executor（UC-2〜UC-6，MA-24），component の budget を仮想時間で課す，MA-30 の Action latency．Phase 2 の test ceilings は [implementation-notes.md](plan/phase2/implementation-notes.md) | 各 phase |
| GitHub Pages | https://k3komatsu.github.io/Ez-SDRv4/ の状態表示は 2026-10-11 時点の実装と 2026-10-01 の実機確認まで反映済み．更新は owner の依頼があるときだけ（AGENTS.md §1） | owner |
| v3 → v4 の残り | (1) ghcr の image 名 `ezsdr:latest` を v3 と取り合う：v4 の名前を変えるか v3 利用者を固定 tag へ．(2) v3 readme の `k3kaimu` と現 owner `k3komatsu` の不一致（未確認）．(3) v3 の readme に `Ez-SDRv4` への1行 | v4 リリース前（owner） |

## 4. v4.0 凍結のチェックリスト（残り，Phase 10 の後）

済んだ項目（項目1〜8，F19・F21）と根拠は [24-prefreeze-audit.md](plan/maintenance/24-prefreeze-audit.md)．凍結レビューは次の全項目が済んでから：

- [ ] 全 accepted spec の規則と OV・PO 規則を DeepSeek で1つずつ確認（spec 01〜06 と OV・PO の実装の確認は 2026-11-15 に先に済み：[計画32](plan/maintenance/32-test-line-sweep.md) の Kernel rule sweep，コード側は #102〜#105．凍結前に差分を流し直す）：3つの決まった問い，JSON，根拠必須．Claude は印の付いた行を検証し，残りを抜き取り（[28-forward-audit.md](plan/maintenance/28-forward-audit.md) 末尾）．Test 行の確認は [計画32](plan/maintenance/32-test-line-sweep.md) の `tools/sweep/` で流し直す．§3 の「規則ごとの確認への記録」もここで．
- [x] Run の event の一覧（`delivered`・`marks`）に（発生元・種類）ごとの上限をつけ，数は正確に保つ（owner 2026-11-17，#106 の Q1：途切れては再開する repeat で 1 回に約 1 件ずつ増える．RS-34/35，KC-29a/b，KC-31/42，Python の `events()` の番号）．2026-12-01 に #128 で済（`ezsdr.events.delivered_per_source_kind`，既定 1000，KL-48）．
- [ ] OV・PO 規則の置き場：今は `plan/phase1/00-overview.md`・`plan/phase2/00-overview.md` の経緯の中にあり，`rules.py` は ID だけを守る．`design/` へ移すかを凍結レビューで決める．
- [ ] MA-16a の公開 API 許可リスト（`kernel_surface_allow.txt`）の見直し．
- [ ] 文書の種類ごとに受け付ける版を設定する（今は共通の `SUPPORTED_VERSIONS`．項目5で凍結時に延期，[24-prefreeze-audit.md](plan/maintenance/24-prefreeze-audit.md) の 2026-10-09 item 5 の行）．
- [ ] Kernel API を 4.0.0 に，`SCHEMA_CHANGELOG.md` の見出しを凍結後の形式に．凍結までは版を上げず changelog も書かない（AGENTS.md §6）．
- [ ] 凍結後の OV-12 を道具で守る：`EZSDR_UPDATE_SCHEMAS=1` は形の変わった `*.v1.json` を書き換えず拒否する（説明文の修正だけ許す）．
- [ ] 生成器の見渡し：workspace 全体は流さない（D1 の試し 2026-11-20，`reviews/tools2-*`：約 14.7 時間で一晩に入らない．owner）．純粋な規則の crate（`ezsdr-radio` など）を crate ごとに `sweep_mutants.py`（`simq` の下）で流し，生き残りを仕分ける（テストを足す／同値と理由／受け入れる）．
- [ ] 将来の設定エディタ（GUI，[34-future-config-editor.md](plan/maintenance/34-future-config-editor.md)）のために Kernel の型を変える必要がないことを確かめる．

## 5. 進め方と道具

- **分担と方針**は AGENTS.md §9（分担・順番）と §6（owner の方針）．
- **実装役**（AGENTS §9 が名前を書くのはここだけ）：**2026-11-21 から既定は Claude Code の Sonnet の subagent 単独**（owner：Sonnet 単独と Sonnet＋DeepSeek を 11 段で比べ，質・Claude の使用量・時間に差が見えなかった．記録は `~/.cache/ezsdr-fixes/implementer-comparison.md`）．DeepSeek には，Sonnet が自分の判断で機械的な一括作業（大量の書き換え，test double の追加など）だけを渡す（2026-11-13 の形，文面 `~/.cache/ezsdr-fixes/tools/deepseek-offload.txt`．`opencode2 run --standalone -m opencode-go/deepseek-v4.1-flash#max --auto "<作業>"`，決まりは三つ：前面で 1 本ずつ，その間は木に触らない，任せたものを報告に書く．差分を読み試験を流してから受け取る）．比べる表は続けて付ける．それまでの実装役の移り変わり（2026-10-31〜11-21）は git の履歴（`git log -p -S"実装役" -- handoff.md`）．小段ごとのレビューは新しい Opus の subagent（effort high，読むだけ．owner 2026-11-11）．設計のレビューは Fable 5.2（AGENTS §9 step 0，owner 2026-11-11）：更新した Claude Code で開き直したセッションでは，まず subagent に自分のモデル ID だけを答えさせ，`model: fable` が `claude-fable-5-2` なら subagent で，違えば `claude -p --model claude-fable-5-2`（prompt は stdin）で走らせる．直しの後の再確認は Opus の subagent（effort high），独立レビューは Sol．独立レビューは Sol 6.2（Codex CLI：`codex exec -m gpt-6.2-sol -c model_reasoning_effort=high -s read-only`，effort high，owner 2026-11-18）．**起動**（owner 2026-10-31）：実装役は常駐サーバー経由（`--standalone` を付けない．逸脱したら `opencode2 run -s <id> -m <model> --auto "…"` で途中に指示を送れる）．常駐サーバーを再起動すると途中で止まったセッションが勝手に再開する（2026-10-31，10-26 の古いセッションが main tree を 12 分書き換えた）ので，段階を閉じたらその段階のセッションを `opencode2 session delete` で消し，再起動の前に `opencode2 session list` で作業中がないことを確かめる．Sol の残り枠は `python3 plan/maintenance/tools/codex_limits.py`．
- **実装役への指示書に毎回書くこと**：mutation は `remote_mutate.py` だけ（手元の `mutate.py` も作業ツリーへの mutant も禁止，実験はリポジトリ外のコピーで）．報告の前に `cargo fmt --all`（rustfmt.toml，2026-10-31 から）．手元（usrp-lnx03）で負荷をかけない．セルフレビューも gate や遠隔の mutation もフォアグラウンドで終わるまで待つ（裏に回したまま報告を終えると実行ごと止まる．2026-10-31 に Luna と Haiku で2回）．DeepSeek のツールは1コマンド120秒で打ち切るので，長い処理（`rules.py --sentences` 約5分など）は時間を延ばすよう書く．前の段階で出た誤りの型は禁止として列挙する（8g で効いた）．
- **このPCに build と test の負荷をかけない**（owner 2026-11-01）：cargo の build・test・clippy と Python の suite は `python3 plan/maintenance/tools/remote/rdev.py [--host sim03] -- cargo …` で sim02/sim03 の `ezsdr-v4-dev:uhd4.10`（両ホストに写した）の中で回す．手元は編集，git，`rules.py`，ssh・rsync だけ．
- **gate**（段階の最後）：`PYTHONDONTWRITEBYTECODE=1 python3 plan/maintenance/tools/gate.py --out ~/.cache/ezsdr-fixes/<日付>-<作業>/gate --mutation all [--base <変更前の commit>]`（build と test の段は既定で sim02 で rdev を通す〈`--remote local` で手元〉．遠隔で約 3 分＋mutation 約 21 分〈16 shard × 2 CPU，2026-11-21〉．1 shard だけが長く残る）．判定は `gate.json`（source の同一性，道具の版，各段の数，mutation の全行の勘定）．既知の生き残りは `plan/maintenance/tools/known-survivors.txt`（今は phase7/G09）．fix round は `--only` と `--mutation <lists> --ids <IDs>`．変異の行の結果は出力から決める（note 51 段階 M，2026-11-12）：上限の印・signal・timeout は `ERROR`（理由は行の `why`），上限でしか殺せない行は `"kill": "bound"` を宣言（今は phase7 G16 だけ），gate には `e2e` の段（`remote_mutate.py --e2e`）がある．shard × CPU は1ホスト32コア以内〈gate は 16 × 2〉．`rules.py --self-test` も gate に入っている．docker の Cargo target は checkout ごとの volume（`ezsdr-v4-cargo-target-<path の sha256 の先頭12桁>`）なので，worktree を消すときは `docker volume rm` も．
- **見張りと機械チェック**（モデルなし）：
  - `plan/maintenance/tools/mutation_watchdog.py`：Mac の `mutate.py`・作業ツリーに当たった mutant・親のいない／20分を超える test を見つけたら終了して知らせる．実装役を動かす間バックグラウンドで流し，gate を閉じたら止める．判定は実行中のスクリプト名で（文字列一致は誤検出した）．
  - 段階ごとの道具（`~/.cache/ezsdr-fixes/2026-10-13-item8/` の `check05.py`・`drive04.sh`・`watchdog-04.sh` が雛形）：指示書の機械で確かめられる項目を検査し，未達を新しい実装役セッションへ最大3回差し戻す．**起動前に `--calibrate` などで誤検出がないことを確かめる**（8f では誤検出3件で差し戻しが空回りした）．
  - セルフレビューのレビュー役が API 待ちで固まることがある（8g で約20分，CPU 0%，ログが進まない）：ログの更新時刻を見て，レビュー役だけを止める．
- **sim02/sim03**：`ssh sim02`．usrp-lnx03 からは直接つながる．
- **外部モデルの運用で分かったこと**：DeepSeek は有料の `opencode-go/deepseek-v4.1-flash`（無料版は並行で数分のうちに 429）．Sol は同時に起動すると全部 0 byte で固まる：1本ずつ，前のものが書き始めてから起動する．出力が約4分 0 byte なら止めてやり直す（2026-11-09：この repo では OpenCode が起動時に作業ツリーの snapshot を取るので最初の出力まで 4 分を超えることがある．止める前に `~/.local/share/opencode/log/opencode.log` の最後を見る）．DeepSeek は `Session interrupted: inactivity` で途中終了し古い報告の STATUS を残すことがある：報告だけでなくログを見る．

## 6. 実機環境と開発 PC（Phase 8 から．2026-10-16 に移行を決定）

手順の本体は [plan/phase7/bench.md](plan/phase7/bench.md)（B0–B9，RF 安全，合格条件）．結果は [bench-results.md](plan/phase7/bench-results.md)．

### 6.1 Mac からの移行（2026-10-16，残り2項目）

済み（2026-10-16）：`restore.sh`（メモリ・`.cargo/config.toml`・post-commit hook・`v3/` worktree．`v3/` の引用はすべて解決），venv（Python 3.14 + numpy），opencode2 の3モデル（Sol は応答も確認），`codex_limits.py`，ssh sim02/sim03，image `ezsdr-v4-dev:uhd4.10` の再 build．usrp-lnx03 で gate が通った：`cargo test --workspace`（1139 passed），clippy（host と image 内の `--features uhd`），Python suite（3.14 と 3.9 で 47 passed），`remote_mutate.py all` は 767/768（生き残りは既知の phase7/G09）．ホストの UHD に pkg-config が無いのは問題ない（`--features uhd` は image の中だけ）．

- [x] X300 をつなぎ，`uhd_usrp_probe` で見えることを確かめる（2026-10-20，2 台とも．[bench-results.md](plan/phase8/bench-results.md)）．
- [ ] ホスト側の NIC と sysctl の設定（下の 6.3）．`sudo` にパスワードが要るので owner が流す．2026-10-20 は tree の外の `~/ezsdr-bench/usrp-net.sh`（`set_addr.sh` を縮めたもの）で当てた．再起動で戻る．段階 3 でこのリポジトリの script にする．
- [ ] 2つとも済んだら，この 6.1 を消して1行の記録にする．

### 6.2 usrp-lnx03

| 項目 | 値 |
|---|---|
| サーバー | `usrp-lnx03`（学内に常設．`ssh sim02`・`ssh sim03`・`ssh ydev` は直接つながる．踏み台の設定は要らない） |
| Rust / UHD | ホストの Rust で普段の開発をする．標準の build は libuhd を使わない（UR-35）．ホストの UHD は 4.9 で，X300 の FPGA は UHD 4.10 の image（書き換えない）．互換番号が合わず，ホストの `uhd_usrp_probe` は弾かれる（別プロジェクトで確認済み）．そのため `--features uhd` の build・clippy と実機テストは，すべて Docker image `ezsdr-v4-dev:uhd4.10`（`docker/uhd4.10/Dockerfile`）の中で行う．build 出力は volume `ezsdr-v4-cargo-target` |
| NIC | 10 GbE × 4（X710，driver i40e）：`enp1s0f0np0`・`enp1s0f1np1`・`enp1s0f2np2`・`enp1s0f3np3`．X300 との対応は配線で決まり，NIC 名からは分からない．ホスト側の IP は `ip` で X300 の subnet に合わせる |
| 装置 | #1：USRP X300（serial 347D545）．FPGA は UHD 4.10 の HG image．slot A に OBX，slot B は空．`ARGS=addr=192.168.40.36`，`enp1s0f1np1`．#2：USRP X300（serial 347D541），`addr=192.168.47.37`，`enp1s0f0np0`（2026-10-29 から），UHD 4.10 の HG image（2026-10-20 に書き換え），slot A に UBX-160 v2，slot B に CBX，UBX の TX/RX → 30 dB → RX2．2 台は同時につながない（owner） |
| RF | OBX の TX/RX → 30 dB 減衰器 → RX2．利得 0 dB，振幅 ≤ 0.5，1 GHz（envelope 999–1001 MHz） |
| 既知の癖 | ref PLL の lock 失敗が open の約4%（UR-7 の1回の開き直しで救える）．X300 は受信の timed stop を無視する（F1，対処済み）．抜線すると UHD が static teardown で abort する（UR-29） |

### 6.3 200 Msps を落とさないホスト設定

ホスト側の設定はコンテナからは変えられない．別プロジェクト（v3 で X300 3台を 200 Msps）の `ibfd_sefdm/set_addr.sh` が実測で決めた．このスクリプトは Phase 8 の計画でこのリポジトリに移す（X300 のアドレスは `EZSDR_UHD_ARGS` か引数から読む）．どの設定も再起動で戻る．

- **NIC の PCIe ASPM を切る**．同じ物理リンクの全ファンクションで切る．これが受信の取りこぼしの本当の原因だった．2026-10-13 にパケット損失率が 4.0 % から 0.00 % に下がった．深い C-state ではなかった．
- **MTU 9000**．X300 の ICMP には FPGA の ZPU が答えるので，大きい ping は返らなくて正常．ジャンボが効いているかは UHD のログ `[X300] Maximum frame size: NNNN bytes.` で見る．8000 前後なら効いている．
- **sysctl**：`net.core.wmem_max` を 32 MiB，`rmem_max` を 50 MB，`netdev_max_backlog` を 30000 にする．恒久化は `/etc/sysctl.d/`．
- **NIC のリング**を上限まで上げる（`ethtool -G`）．
- **NetworkManager の管理から外す**．外さないと DHCP のつなぎ直しが手で付けた IP を消す．

実行の形（`-w /work` を忘れない）：

```sh
docker run --rm --network=host --cap-add=SYS_NICE --ulimit rtprio=99 --user "$(id -u):$(id -g)" \
  -v "$PWD:/work" -v "$HOME/ezsdr-bench:/bench" -v ezsdr-v4-cargo-target:/cargo-target -w /work \
  -e EZSDR_UHD_ARGS=addr=192.168.40.36 ezsdr-v4-dev:uhd4.10 \
  cargo test -q --release -p ezsdr-radio-uhd --features uhd --test hardware <test> -- --ignored --nocapture \
  > ~/ezsdr-bench/<test>.log 2>&1
```

装置の確認は `docker run --rm --network=host ezsdr-v4-dev:uhd4.10 uhd_usrp_probe --args addr=192.168.40.36` で行う．

- 長い出力はファイルに書いてから読む．
- リンクが上がった直後の `uhd_find_devices` は空振りすることがある．
- 実機で失敗したら，その場でコードを直さない．記録する → FakeDevice で再現するテストを書く → 修正する，の順にする．

## 7. リポジトリと記録の索引

- branch と remote は AGENTS.md §1．`origin` = `k3komatsu/Ez-SDRv4`（`main` に push）．v3 は `k3komatsu/Ez-SDR`．**`git push --tags`/`--all` をしない**．
- ローカル（usrp-lnx03）：`~/local_work/Ez-SDRv4`（`main`），`v3/`（`master` の git worktree，消さない．設計文書が `v3/...` を引用）．`gh-pages` の worktree はこの PC にない（要るときに `git worktree add`）．`v3/` を消したら `git worktree prune && git worktree add v3 master`，リンクが切れたら `git worktree repair v3`．引用の確認：

  ```bash
  grep -rhoE 'v3/[A-Za-z0-9_./-]+' design plan Ez-SDR_v4_ARCHITECTURE_VISION.md | sort -u | while read p; do test -e "$p" || echo "MISSING $p"; done
  ```

- 記録の置き場：
  - 各 Phase：`plan/phase1/` 〜 `plan/phase7/` の `00-overview.md`（決定ログと governance）．
  - 保守：`plan/maintenance/20-*.md` 〜 `31-*.md`（spec 20〜22 の修正，設計メモ 23・25，凍結前監査 24，spec 26・27，前向き監査 28，項目3 の 29，#60 の 30，項目8 の 31）．失敗機構の一覧は [failure-mechanisms.md](plan/maintenance/failure-mechanisms.md)．
  - UHD spike（branch `spike/uhd`，merge しない）：[plan/spikes/2026-09-26-uhd.md](plan/spikes/2026-09-26-uhd.md)．
  - 段階の最小の記録（指示書，テスト計画，指摘の扱い，`gate.json`）：`plan/phaseN/reviews/<段階>-*`（AGENTS §9，2026-10-31 から）．生のログと実装役の記録は `~/.cache/ezsdr-fixes/<日付>-<作業>/`（リポジトリ外，消えうる）．
  - Phase 7 クローズ（2026-10-01）から spec 20 までの保守と監査（#1〜#38）：[audits-2026-10.md](plan/maintenance/audits-2026-10.md)．
  - 2026-10-14 までの handoff の全文は git の履歴（`git show c5bb58e:plan/handoff-archive.md`）．そこから移した記録は，上の各ファイル（と Phase 7 の bench 手順 `plan/phase7/bench.md`）の末尾の節「handoff からの記録（2026-10-14 に移動）」にある（`grep -rl "handoff からの記録" plan`）．
