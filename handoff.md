# Ez-SDR v4 — Handoff (2026-12-29)

次のセッション（人間・AI どちらでも）が最初に読む現状メモ．**今のことだけ**を書く：どこに何があるか，何が未解決か，owner の判断待ち，次に何をするか．終わった作業の記録はその置き場（`plan/phaseN/00-overview.md` か各計画ファイル）に書き，ここには 1 行の参照だけ残す（[AGENTS.md](AGENTS.md) §9．`rules.py` が 300 行・25,000 byte を超えると落ちる）．

恒常ルール：[AGENTS.md](AGENTS.md) ／ 運用手順・現行モデル割当（旧 §5）：[plan/maintenance/workflow-ops.md](plan/maintenance/workflow-ops.md) ／ 実機環境（旧 §6）：[plan/maintenance/bench-env.md](plan/maintenance/bench-env.md)．

## 1. 今の状態

- **Gate X 受理済み**：Phase 1〜7（[plan/phase7/00-overview.md](plan/phase7/00-overview.md)），Phase 8（Mock ↔ X310 parity，2026-12-08，[plan/phase8/00-overview.md](plan/phase8/00-overview.md)），Phase 10（Component 実行エンジン，2026-12-11，B10 40/40 PASS，[plan/phase10/00-overview.md](plan/phase10/00-overview.md)）．
- **凍結前監査・文書整備**：項目 1〜8（[24-prefreeze-audit.md](plan/maintenance/24-prefreeze-audit.md)）および spec 22 DA-3 手順 2（spec 07・09・18）は完了．Phase 8 の締めの振り返りは [52-phase8-end-review.md](plan/phase8/52-phase8-end-review.md)（D1〜D7 決定済み，2026-11-20）．
- **直近の着地（12-25〜28，凍結前の見直し）**：Kernel（表 A）と利用者向け（表 B・D）の指摘を直した．`fc14e007`（実機の送信の安全），`ad96f9a2`（受信開始の遅れ，Component への統一），その後に A20（後から欄を足せる型，[43](plan/maintenance/43-growable-types.md)），**12-29：Python の呼び出しは効いてから戻る**（`wait=False` と `aligned` の中は予約だけ，過ぎた `at` は断る，`tx.send`，radio は開始ごとに `radio.START_RESULT` で 1 回答える．設計と owner の決定は [44](plan/maintenance/44-when-a-call-returns.md)，レビューは `reviews/44-*`）．中身と commit は [prefreeze-findings](plan/maintenance/reviews/prefreeze-findings.md) の各行．
- **それより前の着地（12-16〜24）**：
  - **12-18〜24**：受信 Replay の RX-1〜RX-5，plan 36 の S1a・S1b・U・C・S2，[plan 37](plan/maintenance/37-untimed-devices.md) の段 K（`1a5daff2`）．中身は §2．レビュー体制の試行（段の終わりは Astra だけ，直しの再確認は Neon だけ．owner 12-21，[分析](plan/maintenance/reviews/2026-12-21-reviewer-analysis.md)，経過は [workflow-ops.md](plan/maintenance/workflow-ops.md) §1）．
  - **#151**（12-16，owner 決定：1 本の装置 burst が名指しするつながった burst は `record_rows_per_kind` 本まで，残りは `stats.tx_late_unnamed`）と **OV-12a**（凍結後に Kernel minor で外してよい拒否，owner 12-16）．
  - それより前（#155〜#161，8c-3 Q10，全規則の確認の後半，#153，#154，#150，#152 の索引の半分，note 55 段 A・B，#144〜#149，8c-2c，運用ルールの変更）は各記録と [plan/phase8/00-overview.md](plan/phase8/00-overview.md)・`git log` を見る．
- **実装規模**：13 crate（`crates/`），schema（`schemas/`），Python package（`python/ezsdr`）．
- **open issue（2026-12-29）**：
  - **#130**：RM-32 を装置ごとに（先に 2 台の実機で測る）．
  - **#133**：`raw=True`（需要が出たら）．
  - **#168**：`rx.start()` の返す記録をタグにして，予約した受信区間を 1 つ取り消す（凍結の後．owner 12-25）．
  - **#169**：UHD からは操作できる未対応の USRP・盤を，範囲を先に読み出して「未確認」として使う（凍結の後．owner 12-25）．
  - 凍結の後（owner 12-27）：**#170** XG の 10 GbE 2 本，**#171** LO の位相の再現，**#172** DC 除去の設定，**#173** SigMF の周波数と日時，**#174** 大きな Replay の準備時間の警告，**#175** 回線の速さの読み取り，**#176** 受信を止めずに gain を変える（先に実機で測る．owner 12-28），**#177** 模擬の伝搬路の窓が大きすぎるときに断る，**#178** 部品のパラメータの型を設定時に確かめる．

## 2. 次にすること

0. **8c は受理**（Gate X，owner 2026-12-17．状態と段の記録は [01-replay.md](plan/phase8c/01-replay.md)，8c-3 の bench は [12-14](bench/2026-12-14-8c3/README.md)・[12-15](bench/2026-12-15-8c3/README.md)・[12-17](bench/2026-12-17-8c3/README.md)，生の log は `Ez-SDRv4-bench-raw` の release．最後の段 #162 は `11277318`）．
   - 8c で測らず他の段に回したもの（01-replay.md §7.2）：二台の束の Replay の再生と揃い，1 GbE の U と二台への同時 upload は 8b の二台時刻差の bench；B10 の marker のずれは 12-18 に測り直し済み；RECLAIM_WAIT，poll の負荷，submit の遅れ，gain の設定時間は道具を足すとき．KL-60 と KL-1 は続く．
1. **受信側の Replay は着地**（RX-1〜RX-5，最後は `74546774`，2026-12-24）：binding の `rx_replay: true` で，区切った長さを装置の DRAM に録り，録り終えてから届ける．Python（`Rx.start(samples=…)`，例 `replay_capture.py`），Spec の schedule，raw protocol から使える．MockRadio と X300 の 10 GbE（200 MS/s × 2 ch）で確認．設計と段ごとの記録は [02-rx-replay.md](plan/phase8c/02-rx-replay.md)（変えた点は「RX-N の着地」），review と bench は `plan/phase8c/reviews/rx*`，限界は KL-64・KL-60．
   - **残り**：1 GbE の値（INFERRED）と二台の確認（8b の bench と一緒に）．RX-5 の最後の直し（timeout の計算，profile の拒否，binding の検査の入口）は試験だけで，実機では流していない．probe の道具は `work/8c`（`e4b6942d`，push しない）．
2. **シミュレーションの不完全性と利用者のモデル（S2 まで着地）**：設計は [36-sim-impairments.md](plan/maintenance/36-sim-impairments.md)（決定は末尾の表，段の表は §18）．owner の動機：実機を測り，その特性で模擬して試し，同じ script で実機へ．
   - **着地**：S1a（`sim.radios`，送受の段），S1b（帯域の重なりの門，回転，`frequency_shift_hz`，例 `cfo_estimate.py`〈X310 で誤差 9〜129 Hz〉），U（利用者の Rust の段，`--list-stages`），C（radio ごとの RF 前段 `frontend`，例 `lab.iq_mixer`，KL-63），**S2**（`1dc9a1c7`，2026-12-22：帯域制限の補間，CH-15，Manifest の `ezsdr.radio.mock.windows`，KL-17・19）．記録は `plan/maintenance/reviews/{s1a,s1b,u,c,s2}-*`．
   - 凍結の前に要る段（S1a〜S2）は終わった．残りは S3 → M1 → M2 → S4 で，凍結の前後どちらでもよい．
   - 別の小さな段の候補：**補間を速くする**（係数の表と回転の漸化式．今は 1 点 約 0.15 µs，最悪で模擬 1 秒に約 16 分〈推定〉．回転の漸化式は受信の bit が変わるので owner に聞く）．
3. **次の段は Radio Model と UHD Module の汎用性の点検の残り**（(a) は済み：[33-recheck-2026-12-24.md](plan/maintenance/33-recheck-2026-12-24.md)．F1 の時刻指定 retune も済み：[38-timed-retune.md](plan/maintenance/38-timed-retune.md)．Session の `SetParameter` に `at` を足し，機能は凍結の後．この点検は終わり）．**次は全規則の確認の残りと凍結前の見直し**（下の 4 と §4）．ほかの候補：補間を速くする段，plan 36 の S3．
   - 並べて進めるときは，どちらも Mock の受信（`rx_code`，`publish_rx`）に触れる段を同時に走らせない（S2 と RX-2 は後の方を rebase した）．
   - RX-3 の実装は Sonnet 5.6（`sonnet`）で行った．試験は review なしでは通せない：作業指示に「番号は全部違う値に」「飛ばさず assert」「試験の時計を止める」を書く．brief で変える所と試験が決まる段は DeepSeek（RX-5：約 50 分，Blocking 0，review の Major は timeout と拒否の端の場合と試験）．
   - 揺れる試験（この段では直していない．負荷のときまれに落ちる）：`q10d_07_two_devices_each_stream_closes_once`（負荷つき 200 回に 1 回），`kc_36_a_disconnect_signal_does_nothing_for_an_ended_run`（全体の試験で 1 回，200 回の繰り返しでは 0），`vh_8_an_overrun_across_a_bound_tails_alike`（CPU を埋めた 400 回で 13 回，すべて試験自身の T0 のずれの確認．「UHD の始まりが 1 sample 遅い」は試験の T0 と poll の位相が原因で，2026-12-27 に直した）．sim02・sim03 が別の計算で埋まっていると，実時間の試験が 6〜14 件落ちる：流す前に負荷を見る．
   - 次の作業：時刻（instant）どうしの比較と加算の案を owner に伺う．その後は実機の確認（§2 の「次の bench」）．[prefreeze-queue](plan/maintenance/reviews/prefreeze-queue.md) の残りは凍結の後でよい．
   - note 44 で実機で測っていないもの（次の bench）：`Stop` の終わりが 11.05 ms に入るか（20 回），周波数を変えた後の LO の lock までの時間（待ちの上限 100 ms は推定），返事の壊れた Replay の play の後の STOP，未確認の port が接続し直しで黙るか，1 秒無音の規則，`bench_8c3.py` の組．
4. **v4.0 凍結までの残り順**（Vision §67，[28-forward-audit.md](plan/maintenance/28-forward-audit.md) 判断 7）：
   - 受信側の Replay（済み．上の 1）→ **Radio Model と UHD Module の汎用性の点検**（[33-radio-generality.md](plan/maintenance/33-radio-generality.md) §6：紙の調査は済み：HackRF・bladeRF・N3xx/X4xx の事実と当てはめ〈2026-10-25〉，時刻なし模型〈[37](plan/maintenance/37-untimed-devices.md)，段 K も着地〉．残り：(a) は 2026-12-24 に済み：Kernel は Spec の予定時刻の丸めだけを直した〈SB-16，切り下げ〉．残った点：F1 時刻指定 retune は `SetParameter` の `at` を足せば凍結の後に作れる〈[38](plan/maintenance/38-timed-retune.md)，owner 12-24〉，F2 安全枠の欄は凍結後に別の section で足す〈owner 決定 12-24〉，F8 T0 の格子が大きくなりすぎる rate の組は KL-65 に書いた〈owner 12-24〉．N3xx・X4xx は手元にないが，公開するのでどの機種も対象〈owner 2026-12-24〉．(b) BP4b 混在構成と BP4c XG は凍結の条件から外し，KL-6 に未確認のまま残す〈owner 12-24〉．**点検は済み**）→ **全規則の確認** → **凍結前の見直し**（下の §4） → **凍結レビュー** → **v4.0 凍結** → Phase 11+（Packet/PDU + TUN/TAP，WASM，GPU…）．
5. **持ち越し負債・bench 前提**：
   - 過去の持ち越し参照：[1b4a-fix-reports](plan/phase8/reviews/1b4a-fix-reports.md) §9，[1b4e2-opus](plan/phase8/reviews/1b4e2-opus.md) §1（4d-3 の `plan` e2e Manifest 残りは 52 §2d #6 で捨てる判断済み）．
   - 残る bench 前提：8b の 2 台時刻差 RF 配線（1 信号を分配して両 RX へ，減衰器付き），8c の FPGA image ブロック確認（`uhd_usrp_probe`），BP4b（混在構成）と BP4c（XG）は凍結の条件から外した（owner 2026-12-24）．

## 3. 未解決と owner の判断待ち（一覧はここだけ）

| 項目 | 中身 | いつ・どこで |
|---|---|---|
| 汎用性の点検の続き | 判断 1（`untimed`）取下げ済み，判断 4（UC-6）Phase 10 段 A で済み．判断 2（HackRF の時刻なし模型）は step 0 済み（[37-untimed-devices.md](plan/maintenance/37-untimed-devices.md)，2026-12-20．区間ごとの推定の SampleClock〈P+〉，凍結前の段 K〈Kernel の文と記録の欄 `estimate`〉は 2026-12-20 に着地（[reviews/untimed-k-dispositions.md](plan/maintenance/reviews/untimed-k-dispositions.md)），凍結後に H1・B1）．record の内側の型（`TimePoint` など）の derive が JSON の配列も受けるのは K の前からで，`invariant-outside-type` の凍結前の対策（validating `Deserialize`）として凍結前の点検に回す．判断 3（bladeRF の Run 中 rate 変更）は取り消し（owner 2026-12-20） | 凍結前（[33-radio-generality.md](plan/maintenance/33-radio-generality.md) §6） |
| 未測定の実機値・owner 判断 | `overflow_restart_gap_ns`（140 ms．11-16・12-07 に測り済み〈中央値 約 67 ms〉，推定を値とするかだけ：設計メモ 41 §8 末尾）；`tx_in_flight_ns` 10 ms（Stop を使う測定を足す）；UR-17 受信要求長上限の実測見直し（12-17 に値を記録） | owner |
| リモートからの利用（決定済み） | owner 決定（2026-10-30）：ネットワークの listener は作らず ssh で server の標準入出力を運ぶ（`EZSDR_SERVER` を `ssh -T <host> ezsdr-server` wrapper に向ける．Phase 6 S9・Phase 7 §11 の listener 構想を置換；送信中 ssh 切断テスト済み；#73・#74 着地済み） | 完了（参照保持） |
| spec 22 の残り | spec 10・14・16 の DA-1 形式化だけ（11 を 08 へ統合する案は取りやめ）．owner 決定 2026-12-29 | 凍結の後，その spec を大きく変えるとき |
| テストのない条件（B） | [計画32](plan/maintenance/32-test-line-sweep.md) の実機必須 4 件（A1/A2 は完了，C 82 件は `none named` のまま） | 次の実機機会 |
| Provider の id 名乗り重複 | 拒否時の id 付与が MockRadio・UHD に約 15 か所ずつ | 3 つ目の radio Provider 実装時（52 §2d #8） |
| server の小さな文言 | `Ran.path` doc/schema に「書けなかったときは無い」を追記可（第 6 監査） | 任意 |
| 後の phase へ | artifact store（frontend）；Phase 2 test ceilings（[implementation-notes.md](plan/phase2/implementation-notes.md)）；#130 装置ごとの RM-32 | Phase 11+ |
| GitHub Pages | https://k3komatsu.github.io/Ez-SDRv4/ の更新は owner 依頼時のみ（[AGENTS.md](AGENTS.md) §1） | owner |
| v3 → v4 の残り | v3 の README に `Ez-SDRv4` への案内を 1 行足す（v3 は `k3komatsu/Ez-SDR` で v3.1 を開発中なので，そちらの作業で）．`ghcr.io/k3komatsu/ezsdr` は v3 の image のまま使い，v4 で image を配るときは別の名にする（2026-12-29） | v4 リリース前（owner） |
| 使い方の点検（v3 の実験の移植） | v3 の測定の script を v4 で書き直して見つけた不具合を直した（[port-dispositions.md](plan/maintenance/reviews/port-dispositions.md)）．v3 から移る人の説明は [MIGRATING_FROM_V3.md](MIGRATING_FROM_V3.md)．次の実機は 2027-01-06 ごろ | 公開まで |

## 4. v4.0 凍結のチェックリスト（残り）

済んだ項目（項目 1〜8，F19・F21，#128 イベント上限）は [24-prefreeze-audit.md](plan/maintenance/24-prefreeze-audit.md)．凍結レビューは以下すべて完了後：

- [x] 全 accepted spec の規則と OV・PO 規則を DeepSeek で 1 つずつ差分再確認：spec 01〜06・OV・PO（2026-11-15）と spec 07〜18（2026-12-16）とも済み（[計画32](plan/maintenance/32-test-line-sweep.md)）．
- [x] Kernel の約束を厳密さ 3 分類へ整理（owner 2026-12-08）． → 済み：証拠生成なのに必須だったのは capture の hash だけで，省略可にした（owner 12-25．[35](plan/maintenance/35-freeze-checks.md) Item 4）．
- [x] OV・PO 規則を `design/` へ移すか決定． → 済み（12-25）：公開後も効くものを番号を変えずに [design/00](design/00-documents-and-crates.md) へ移した．phase の進め方だけの規則（OV-5〜7，PO-1・9・10・12）は計画書に残す．
- [x] MA-16a の公開 API 許可リスト（`kernel_surface_allow.txt`）と `Admitter::admit` 表面の見直し． → 済み（12-25）：Kernel 内部の 40 個を公開から外し，試験には `testing` で見せる（許可リストは 272 個）．
- [x] RS-20（Session の再実行）． → 済み（12-25）：約束は残し，再実行を作る側（Kernel の外）の義務にした（12-27 に約束ごと取り下げ）．使われていない処理と `RunError` の 2 つを消した．操作の記録に波形の hash（`waveform`）を足した．
- [x] 文書種別ごとの対応版設定． → 済み（12-25）：Spec，BindingProfile，session_spec，Manifest がそれぞれ自分の版の組で確かめる（SB-47）．
- [x] **凍結レビュー**（Kernel だけ．owner 12-29）． → 済み：Fable・Astra・Neon が別々に読み，指摘を直した．残した 3 件は凍結の後でも形を変えずに直せる（[記録](plan/maintenance/reviews/freeze-dispositions.md)）．公開する型と関数の全文は `kernel_surface_signatures.txt` が守る（OV-12c）．
- [ ] **凍結は v4.0 の公開と同時に，書式 71 個のうち，暫定の `sim.radios` を除く 70 個をまとめて行う**（owner 12-30）．それまで Kernel は，見つかった誤りの直しだけ（理由を commit に書く．機能は足さない）．公開の前に：Kernel の外の書式 20 個の見直し（済み 12-30，`plan/maintenance/reviews/vocab-dispositions.md`），実機の確認（§2 の「次の bench」）．
- [ ] Kernel API を `4.0.0` に，`schema::FROZEN`（`schema/freeze.rs`）を `true` に，`schemas/SCHEMA_CHANGELOG.md` を凍結後形式へ（凍結まで版上げ禁止）．（公開の直前に）
- [x] 凍結後 OV-12 の機械ガード． → 済み（12-25）：`EZSDR_UPDATE_SCHEMAS=1` は，凍結後は形の変わる書き換えを断る．
- [x] 生成器見渡し：純粋規則 crate（`ezsdr-radio` 等）を crate ごとに `sweep_mutants.py`（`simq` 下）で流し生き残りを仕分け（workspace 全体は 14.7 h のため流さない，52 D1）． → 済み（12-25）：`ezsdr-sim`・`ezsdr-radio`．製品の不具合 2 件を直した（[記録](plan/maintenance/reviews/sweep-2026-12.md)）．
- [x] 凍結定義に「Kernel major なしで凍結後に外してよい拒否」一覧を明記（少なくとも 9 件：`cross_process: true` Link [MA-28]，Island `affinity`/`rt_policy` [KC-2a]，`RealtimeEmulation` [KC-2]，装置律速の子 Run [KC-37a]，MA-22 resource 単位循環，Simulation Authority の主 root 外 `next_wakeup` [MA-29/KC-30]，Island ごと data thread [NX-14]，NX-13 `prepare` 拒否，data thread 外 Executor）． → 済み：OV-12a（12-16 の一覧を，12-27 に条件へ置き換え．[35-freeze-checks](plan/maintenance/35-freeze-checks.md)）．
- [x] 独自伝搬路モデル（`ezsdr-sim` trait）の出所（id＋実装 hash）を Kernel 無変更で Manifest に残せることを確認． → 済み：変更不要（Provider 節 RS-39 に model＋impl hash，[35](plan/maintenance/35-freeze-checks.md)）．
- [x] MockRadio と FakeDevice の送信経路二重実装． → まとめない（12-25，[理由](plan/maintenance/reviews/tx-path-merge.md)）：両者に同じ規則の二重実装はなく，残る重なり（MockRadio と UHD Module の送信受付，片側約 300 行）は Kernel の外なので凍結後でもまとめられる．
- [x] 将来の設定エディタ（[34-future-config-editor.md](plan/maintenance/34-future-config-editor.md)）のために Kernel 型変更が不要であることを確認． → 済み：凍結前の Kernel 型変更は不要（[35](plan/maintenance/35-freeze-checks.md)）．
- [x] クリーン環境での `README.md` クイックスタート＋全 `python/examples/` 実行確認． → 済み（12-25）：README の「Rust 1.85 以上」が build できなくなっていたのを直し，gate の `clippy` に 1.85 の `cargo check` を足した．
- [x] **仕様を見せない予想の確認**（owner 12-27．手順：workflow-ops の step 0「Blind prediction」）． → 済み（12-28 に 35 本，12-29 に 14 本）：呼び出しがいつ戻るか（note 44），予定で頼んだ録音の取り出しを直した，終わりより後に予定した送信は radio が拒否として知らせる（RM-16）（[記録](plan/maintenance/reviews/spec-reading-dispositions.md)）．直した後の README は新しい読み手に試させ，説明とエラー文を直し，受信の振り切れを警告するようにした（owner 12-29，[記録](plan/maintenance/reviews/readme-reader-dispositions.md)）．
- [ ] **凍結前の見直し** — 9 本の報告は済み（12-25）．指摘の一覧と見立て：[prefreeze-findings](plan/maintenance/reviews/prefreeze-findings.md)．A1〜A6 は決定（owner 12-26・12-27）．表 A の owner への質問は A33 の名前を残して済み（12-27）．A1〜A7 と文だけの決定（A13・A14・A23・A24・A28・A35）は着地済み．決めたが作っていないもの：[prefreeze-queue](plan/maintenance/reviews/prefreeze-queue.md)．表 B・D の質問も済み（12-28）．B1・B2 は修正済み（[記録](plan/maintenance/reviews/prefreeze-fixes-dispositions.md)）．（依頼文と進め方：[計画39](plan/maintenance/39-prefreeze-review.md)．owner 2026-12-19．受信 Replay と汎用性の点検の後，凍結レビューの前）：簡単にできる・消せる仕様と機能，前提が崩れたかもしれない決定，凍結すると困る所を洗い出す．偏りを避けるため，レビュアーには orchestrator の要約（handoff，問いの文）を見せず一次の材料だけ（`design/01`〜`18`，Vision §65，code，各段の決定の表と退けた案の記録）．決定ごとに「選択肢に抜けがなかったか，前提は今も正しいか」も見る．4 領域（Kernel 01〜06＋§65／Radio と UHD 07・18／sim と Mock 08・09・11／data path・Executor・Python 10・14・16）× Fable・Astra ＋ Neon の横断 1 回．owner にはレビュアーの文をそのまま出し，orchestrator の見立ては別欄，見送る指摘も理由つきで一覧に残す．#168・#169 の形を Kernel が妨げないことも確かめる（owner 12-25）．

## 5. リポジトリと記録の索引

- **旧節番号の対応**（過去記録からの参照用）：旧 `handoff.md` §5（進め方・モデル・gate・道具）→ [plan/maintenance/workflow-ops.md](plan/maintenance/workflow-ops.md) ／ 旧 `handoff.md` §6（`usrp-lnx03`・NIC・Docker 実機環境）→ [plan/maintenance/bench-env.md](plan/maintenance/bench-env.md)．
- **ローカル worktree（`usrp-lnx03`）**：
  - `~/local_work/Ez-SDRv4`（`main`），`v3/`（v3 detached `4a474e99`，移動・削除禁止．確認：`[ "$(git -C v3 rev-parse HEAD)" = 4a474e995e2fbbf13fbf5b7d57350b718f6770c0 ]` および `grep -rhoE 'v3/[A-Za-z0-9_./-]+' design plan Ez-SDR_v4_ARCHITECTURE_VISION.md | sort -u | while read p; do test -e "$p" || echo "MISSING $p"; done`）．
  - その他：`Ez-SDRv4-8c`（`work/8c`，8c-3 用 `replay_probe`），`Ez-SDRv4-bench` / `-bench-t0`（bench build 用），`Ez-SDRv4-pages`（`gh-pages`）．不要 worktree 削除時は対応 Docker volume（`ezsdr-v4-cargo-target-<hash>`）も削除．
- **記録の置き場**：
  - Phase 記録：`plan/phase1/`〜`plan/phase10/` の `00-overview.md`．
  - 失敗機構台帳：[plan/maintenance/failure-mechanisms.md](plan/maintenance/failure-mechanisms.md)．
  - 段階の永続記録：`plan/phaseN/reviews/<段階>-*`（生ログ・作業メモは `~/.cache/ezsdr-fixes/`）．
  - 2026-10-14 以前の旧 handoff：`git show c5bb58e:plan/handoff-archive.md`（移設先は `grep -rl "handoff からの記録" plan`）．
