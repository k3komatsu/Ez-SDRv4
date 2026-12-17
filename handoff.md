# Ez-SDR v4 — Handoff (2026-12-16)

次のセッション（人間・AI どちらでも）が最初に読む現状メモ．**今のことだけ**を書く：どこに何があるか，何が未解決か，owner の判断待ち，次に何をするか．終わった作業の記録はその置き場（`plan/phaseN/00-overview.md` か各計画ファイル）に書き，ここには 1 行の参照だけ残す（[AGENTS.md](AGENTS.md) §9．`rules.py` が 300 行・25,000 byte を超えると落ちる）．

恒常ルール：[AGENTS.md](AGENTS.md) ／ 運用手順・現行モデル割当（旧 §5）：[plan/maintenance/workflow-ops.md](plan/maintenance/workflow-ops.md) ／ 実機環境（旧 §6）：[plan/maintenance/bench-env.md](plan/maintenance/bench-env.md)．

## 1. 今の状態

- **Gate X 受理済み**：Phase 1〜7（[plan/phase7/00-overview.md](plan/phase7/00-overview.md)），Phase 8（Mock ↔ X310 parity，2026-12-08，[plan/phase8/00-overview.md](plan/phase8/00-overview.md)），Phase 10（Processor/Reactor 実行エンジン，2026-12-11，B10 40/40 PASS，[plan/phase10/00-overview.md](plan/phase10/00-overview.md)）．
- **凍結前監査・文書整備**：項目 1〜8（[24-prefreeze-audit.md](plan/maintenance/24-prefreeze-audit.md)）および spec 22 DA-3 手順 2（spec 07・09・18）は完了．Phase 8 の締めの振り返りは [52-phase8-end-review.md](plan/phase8/52-phase8-end-review.md)（D1〜D7 決定済み，2026-11-20）．
- **直近の着地（`main` = `84db8ce3`）**：
  - **#151**（12-16，owner 決定：1 本の装置 burst が名指しするつながった burst は `record_rows_per_kind` 本まで，残りは `stats.tx_late_unnamed`）と **OV-12a**（凍結後に Kernel minor で外してよい拒否，owner 12-16）．
  - **規則の照合で見つかった code 側 6 件をすべて着地**（12-16，計画は Opus，実装は DeepSeek）：#156（UHD の radio event を stream の SampleClock で，`dd9810bb`）・#157（複数台接続中の喪失で開いた装置すべてに印を付けて保持，`cc8eda65`）・#158（Replay 取消後の link を `freed` まで待ちの列が保持，`d746f8c3`）・#159〜#161（MR-31 の文面，字句 3 件と `timedelta64`，`Rx.pieces`，`7a6bb1bd`）．記録は `plan/phase8/reviews/i15[6-8]-*`・`i159-160-161-dispositions.md`．
  - **全規則の確認の後半**（`1aee2b2a`：spec 07〜18 の 264 規則を code と照合し，49 規則の文を code に合わせた．振る舞いは不変．code 側 9 件は #156〜#161，[計画 32](plan/maintenance/32-test-line-sweep.md) 末尾）．
  - **#155**（`40345833`：接続時に装置の時刻が [−2,000,000, 2^62] tick の外なら拒否（UR-40，owner 12-16）．送信経路の範囲の読みは全箇所に収まる理由のコメント．計画 Opus・実装 DeepSeek，[記録](plan/phase8/reviews/i155-dispositions.md)）．
  - **#153**（`3beba345`：配送時の移動で終わりが clock を超える送信 burst を予約前に拒否し panic しない．文面 `UR-21: the burst time overflows the transmit clock: the moved end is root tick <T>`（owner 12-16）．DeepSeek が薄い brief から設計メモ→実装した 4 件目．計画 review と再確認は FAIL（細部），code review は Opus・Neon とも 1 回目 PASS，[設計](plan/phase8/reviews/i153-design.md)・[記録](plan/phase8/reviews/i153-dispositions.md)，gate PASS：test 5,561，mutation 5999/6000）．残りの確かめていない箇所は #155．
  - **#154**（`e93c2a11`：fake の二つの view の rehearsal が host の時間に左右されない．DeepSeek に薄い brief で任せた 3 件目，Neon FAIL 2 回の後 PASS，[記録](plan/phase8/reviews/i154-dispositions.md)）．
  - **#150**（`3618d74d`：試料を届けなかった受信区間は MockRadio でも `segments` 行を持たない．RM-43 の例外 3 つと MR-27 の T0 前 restart の行 0 を削除．DeepSeek 実装の 2 件目，[記録](plan/phase8/reviews/i150-dispositions.md)．1 回目の gate は無関係な fake テストが負荷で FAIL → #154）．
  - **8c-3 Q10**（`144548bc`：切り離された送信 owner が残した Replay の `end` 行と記録を `Provider::stop` の sweep が一度だけ書く．固まった owner（喪失なし）は進行中の設定を終えてよい（owner 12-15）．段 2a の layout 指定も同梱．[記録](plan/phase8c/reviews/8c3-q10-dispositions.md)，gate 8c3-q10 PASS：test 5,540，mutation 5,980/5,981，既知の `phase7/G09` のみ）．
  - **#152 の索引の半分**（`74c4c9db`：`ClockRegistry::end` が全記録を走査しない．DeepSeek V4.1 Flash の実装者としての試し，[記録](plan/phase8/reviews/i152-dispositions.md)）．記録の増加の半分は open のまま．
  - note 55（[55-provider-memory-bounds.md](plan/phase8/55-provider-memory-bounds.md)）段 A（#138，RM-42，[記録](plan/phase8/reviews/n55a-dispositions.md)）と段 B（#137，RM-41，`<ns>.limits`，KL-59，[記録](plan/phase8/reviews/n55b-dispositions.md)），#144，#148（[記録](plan/phase8/reviews/i148-dispositions.md)），8c-2c（Replay parity，[記録](plan/phase8c/reviews/8c2c-dispositions.md)）が着地済み．
  - **#147 段 A**（Stop が予約の列を終わらせる．[設計 56](plan/phase8/56-halt-ends-chains.md)，owner 2026-12-13，[記録](plan/phase8/reviews/i147-dispositions.md)）が `main`（`733c75b8`）に着地済み．gate i147 PASS（test 5,410，mutation 5,853/5,854，既知の `phase7/G09` のみ）．作業メモ：`~/.cache/ezsdr-fixes/state-2026-12-13.md`．
  - **#149**（`721d48ed`），**#145**（`88b0fa0d`：受信 line は未完の仕事だけを持つ，UHD の `segments` 行は RM-42 で上限．[設計 57](plan/phase8/57-receive-segment-history.md)，[記録](plan/phase8/reviews/i145-dispositions.md)，gate i145 PASS：test 5,447，mutation 5,878/5,879，既知の `phase7/G09` のみ．1 回目の gate は `maintenance/S4B-48` が負荷下で ERROR，単独 3 回 killed，再 gate で PASS）が着地済み．
  - **#146**（`1669a13b`：予約記録を拡張 treap の索引に載せ，重なり・つなぎ先・配置・halt が全予約を走査しない．答えは #147 段 A の記録と全段で一致（shadow・differential は着地時に削除）．[設計 58](plan/phase8/58-booking-record-index.md)，[記録](plan/phase8/reviews/i146-dispositions.md)，gate i146 PASS：test 5,518，mutation 5,950/5,951，既知の `phase7/G09` のみ）が着地済み．線形のまま残るもの（短い隙間の横断，halt，終わり際の有限放棄）は 58 §3.7．
  - 運用ルール：2-FAIL cap をテストだけの FAIL では設計に戻さない形に（`5b90e039`），計画レビューは Sol をやめ Astra medium（`07a28a82`）．
- **実装規模**：13 crate（`crates/`），schema（`schemas/`），Python package（`python/ezsdr`）．
- **open issue（2026-12-14）**：
  - **#130**：RM-32 を装置ごとに（先に 2 台の実機で測る）．
  - **#133**：`raw=True`（需要が出たら）．
  - **#142**：lease STOP 後の時刻つき Replay 再生が時刻を守らない（FakeDevice は 8c-2a で模倣済み．RF 確認は 8c-3）．
  - **#152** の残り半分：Kernel の clock registry の記録の増加（走査は索引化済み，`mech:per-run-list-unbounded`）．

## 2. 次にすること

0. **8c-3 段 2c bench（2026-12-17）済み**：[記録](bench/2026-12-17-8c3/README.md)．Q10 の修正は実機で効く（有効 19 回すべて `end` 行と記録あり），`main` `5f7ef711` の回帰なし（`hw_8c2b_*` slot A・2 port，C7，UR-17 PASS）．KL-60 は続く．2 port の layout の `stop_bound_sweep` が 1 回あたり約 +3.3 s 遅い件は FakeDevice では差なし → 次の bench で 1 回ごとの時間つきで流し直す．
0. **8c-3**（配線：#1 = slot A OBX＋slot B UBX，slot A は TX/RX → 30 dB → splitter → #1 A RX2 と #2 CBX A RX2，slot B は TX/RX → 30 dB → RX2．#2 = slot A CBX（監視））：
   - **段 1 済み（2026-12-14）**：Module を通して決めた値（W，issue lead 5 ms，C・U）が slot A の OBX で守られる．Python client から slot B 単独と OBX＋UBX の 2 port（混在構成の初の実機 Run）で 300 s の再生，時刻つきの始まり，#142 の RF，2 port の揃い（host と同じ ±1〜2 sample），probe で lease の B7 late と 200 MS/s の issue lead．全て PASS（[記録](bench/2026-12-14-8c3/README.md)，[brief](plan/phase8c/reviews/8c3-brief.md)）．
   - **段 2a 済み（同日）**：`hw_8c2b_*` が `EZSDR_REPLAY_SELECTOR` の layout で走る（`144548bc` に同梱）．slot B 単独と OBX＋UBX の 2 port で Stop の上限・issue lead・upload・2 port の揃いが全て PASS（同じ記録）．
   - **段 2b 済み（2026-12-15）**：通信断（実機の抜線と macvlan＋`tc` の模擬，受信のみと再生中），kill，零の再生の間の RF，送信の周波数の設定時間．RF の停止は抜線 1.50〜1.78 s，模擬 1.79〜1.88 s，kill 1.94〜1.97 s（lease の想定の内側）．零の再生の RF は idle と同じ．周波数の設定は予約の受付から upload まで約 0.2〜0.3 ms 増える（[記録](bench/2026-12-15-8c3/README.md)，[brief](plan/phase8c/reviews/8c3-brief-2.md)，道具は `plan/phase8c/tools/bench_8c3.py` `cut`/`stopwin`/`config` と `server-cut.sh`，未 commit 分あり）．
   - **見つけたこと（2026-12-15）**：①再生中の断ちの 14/15 で `end` 行がない（送信の owner が切れた線への UHD 呼び出しの中で UR-16 の join に間に合わず切り離される．Q10 の前提が実機で成り立たない）．②断たれた process の後の最初の開き直しが不安定（arm 失敗，途中の喪失，libuhd の segfault 1 回）．→ ①は owner が Q10 を保つと決定（12-15，[decisions](plan/phase8c/01-replay-decisions.md)），修正は `144548bc` で着地．**次の bench で修正を確かめる**：模擬の断ち（`bench_8c3.py cut --tx drop`）を再生中に 1・10・200 MS/s × 5 回，全回で `end` 行と記録があること（送信あり，その日の att 確認が要る）．②は KL-60 に記した（code は変えない，owner 12-15）．
   - **段 2 の残り**：RECLAIM_WAIT と poll の負荷，KL-49，送信の値の宣言値（owner が 12-15 の測定から採る）．
   - 二台同時の再生（U の二台，8b の束での再生）は 8b の二台時刻差の bench でまとめて測る．
   - W・issue lead・C・U・零の領域 8192 は 12-08 に owner が決定済み（[01-replay-decisions.md](plan/phase8c/01-replay-decisions.md)）．8c-3 はその確認と残りの項目．
1. **次の候補**：
   - DeepSeek V4.1 Flash は実装者の候補（owner 12-16，[workflow-ops.md](plan/maintenance/workflow-ops.md) §1）：計画が決まった段は DeepSeek，設計判断が実装に残る段は Sonnet．
2. **v4.0 凍結までの残り順**（Vision §67，[28-forward-audit.md](plan/maintenance/28-forward-audit.md) 判断 7）：
   - 8c 完了（Replay bench＋受信 Replay 判断）→ **Radio Model と UHD Module の汎用性の点検**（[33-radio-generality.md](plan/maintenance/33-radio-generality.md) §6：HackRF 時刻なし模型・bladeRF Run 中 rate 変更の設計メモ，X4xx/N3xx ソース調査，移管された BP4b 混在構成・BP4c XG）→ **全規則の確認** → **凍結レビュー** → **v4.0 凍結** → Phase 11+（Packet/PDU + TUN/TAP，WASM，GPU…）．
3. **持ち越し負債・bench 前提**：
   - Phase 10 Neon 指摘：FakeDevice の idle ramp 式が 9 か所に重複（`device.rs` の `sample_at` を公開して 1 か所にまとめる）．
   - 過去の持ち越し参照：[1b4a-fix-reports](plan/phase8/reviews/1b4a-fix-reports.md) §9，[1b4e2-opus](plan/phase8/reviews/1b4e2-opus.md) §1（4d-3 の `plan` e2e Manifest 残りは 52 §2d #6 で捨てる判断済み）．
   - 残る bench 前提：8b の 2 台時刻差 RF 配線（1 信号を分配して両 RX へ，減衰器付き），8c の FPGA image ブロック確認（`uhd_usrp_probe`），BP4b（混在構成）と BP4c（XG）は汎用性の点検へ移管済み（owner 2026-12-05）．

## 3. 未解決と owner の判断待ち（一覧はここだけ）

| 項目 | 中身 | いつ・どこで |
|---|---|---|
| 汎用性の点検の続き | 判断 1（`untimed`）取下げ済み，判断 4（UC-6）Phase 10 段 A で済み．残る判断 2（HackRF の時刻なし模型）・判断 3（bladeRF の Run 中 rate 変更）の設計メモが凍結前に必要 | 凍結前（[33-radio-generality.md](plan/maintenance/33-radio-generality.md) §6） |
| 未測定の実機値・owner 判断 | `overflow_restart_gap_ns`（140 ms，読み直しから再開までの推定を値とするか：設計メモ 41 §8 末尾）；`tx_in_flight_ns` 10 ms（Stop を使う測定を足す）；UR-17 受信要求長上限の実測見直し | 次の bench 機会（owner） |
| リモートからの利用（決定済み） | owner 決定（2026-10-30）：ネットワークの listener は作らず ssh で server の標準入出力を運ぶ（`EZSDR_SERVER` を `ssh -T <host> ezsdr-server` wrapper に向ける．Phase 6 S9・Phase 7 §11 の listener 構想を置換；送信中 ssh 切断テスト済み；#73・#74 着地済み） | 完了（参照保持） |
| spec 22 の残り | DA-3 手順 3（spec 11 を 08 へ統合：取りやめ可否を owner に確認）と手順 5（spec 10・14・16 の DA-1 形式化） | 凍結前（owner 判断） |
| テストのない条件（B） | [計画32](plan/maintenance/32-test-line-sweep.md) の実機必須 4 件（A1/A2 は完了，C 82 件は `none named` のまま） | 次の実機機会 |
| Provider の id 名乗り重複 | 拒否時の id 付与が MockRadio・UHD に約 15 か所ずつ | 3 つ目の radio Provider 実装時（52 §2d #8） |
| 規則ごとの確認への記録 | TM-21 budget/block period 比較未実装；TM-16c paced Authority 未固定；SC-29 SOB なし/あり time jump 未固定；Authority panic 扱い；RM-8 `number()` の 2^53 超整数（#124 Terra）；`RunStateMachine` の HostClock 呼び出し箇所（KC-24a）；KC-24 手順 10/12 文言差 | 凍結前の全規則確認（§4） |
| server の小さな文言 | `Ran.path` doc/schema に「書けなかったときは無い」を追記可（第 6 監査） | 任意 |
| 後の phase へ | Session replay・artifact store（frontend）；Phase 2 test ceilings（[implementation-notes.md](plan/phase2/implementation-notes.md)）；#130 装置ごとの RM-32 | Phase 11+ |
| GitHub Pages | https://k3komatsu.github.io/Ez-SDRv4/ の更新は owner 依頼時のみ（[AGENTS.md](AGENTS.md) §1） | owner |
| v3 → v4 の残り | (1) ghcr の `ezsdr:latest` 名の衝突解決；(2) v3 README の `k3kaimu`/`k3komatsu` 確認；(3) v3 README に `Ez-SDRv4` への 1 行追加 | v4 リリース前（owner） |

## 4. v4.0 凍結のチェックリスト（残り）

済んだ項目（項目 1〜8，F19・F21，#128 イベント上限）は [24-prefreeze-audit.md](plan/maintenance/24-prefreeze-audit.md)．凍結レビューは以下すべて完了後：

- [x] 全 accepted spec の規則と OV・PO 規則を DeepSeek で 1 つずつ差分再確認：spec 01〜06・OV・PO（2026-11-15）と spec 07〜18（2026-12-16）とも済み（[計画32](plan/maintenance/32-test-line-sweep.md)）．
- [ ] Kernel の約束を厳密さ 3 分類へ整理（owner 2026-12-08：1 実行安全・2 記録の不偽証は Kernel 保証，3 証拠生成〈capture の SHA-256 等，KL-5〉は利用者選択＋未選択記録）．3 なのに必須の項目を洗い出すメモを作成．
- [ ] OV・PO 規則（`plan/phase1/00-overview.md`・`plan/phase2/00-overview.md`）を `design/` へ移すか決定．
- [ ] MA-16a の公開 API 許可リスト（`kernel_surface_allow.txt`）と `Admitter::admit` 表面の見直し．
- [ ] 文書種別ごとの対応版設定（現状の共通 `SUPPORTED_VERSIONS` から移行）．
- [ ] Kernel API を `4.0.0` に，`schemas/SCHEMA_CHANGELOG.md` を凍結後形式へ（凍結まで版上げ禁止）．
- [ ] 凍結後 OV-12 の機械ガード：`EZSDR_UPDATE_SCHEMAS=1` が構造変化した `*.v1.json` の書き換えを拒否．
- [ ] 生成器見渡し：純粋規則 crate（`ezsdr-radio` 等）を crate ごとに `sweep_mutants.py`（`simq` 下）で流し生き残りを仕分け（workspace 全体は 14.7 h のため流さない，52 D1）．
- [x] 凍結定義に「Kernel major なしで凍結後に外してよい拒否」一覧を明記（少なくとも 9 件：`cross_process: true` Link [MA-28]，Island `affinity`/`rt_policy` [KC-2a]，`RealtimeEmulation` [KC-2]，装置律速の子 Run [KC-37a]，MA-22 resource 単位循環，Simulation Authority の主 root 外 `next_wakeup` [MA-29/KC-30]，Island ごと data thread [NX-14]，NX-13 `prepare` 拒否，data thread 外 Executor）． → 済み：OV-12a（owner 12-16，[35-freeze-checks](plan/maintenance/35-freeze-checks.md)）．
- [x] 独自伝搬路モデル（`ezsdr-sim` trait）の出所（id＋実装 hash）を Kernel 無変更で Manifest に残せることを確認． → 済み：変更不要（Provider 節 RS-39 に model＋impl hash，[35](plan/maintenance/35-freeze-checks.md)）．
- [ ] MockRadio と FakeDevice の送信経路二重実装を `ezsdr-radio` へ統合するか判断（8c-3 bench 後）．
- [x] 将来の設定エディタ（[34-future-config-editor.md](plan/maintenance/34-future-config-editor.md)）のために Kernel 型変更が不要であることを確認． → 済み：凍結前の Kernel 型変更は不要（[35](plan/maintenance/35-freeze-checks.md)）．
- [ ] クリーン環境（個人 venv なし）での `README.md` クイックスタート＋全 `python/examples/` 実行確認．

## 5. リポジトリと記録の索引

- **旧節番号の対応**（過去記録からの参照用）：旧 `handoff.md` §5（進め方・モデル・gate・道具）→ [plan/maintenance/workflow-ops.md](plan/maintenance/workflow-ops.md) ／ 旧 `handoff.md` §6（`usrp-lnx03`・NIC・Docker 実機環境）→ [plan/maintenance/bench-env.md](plan/maintenance/bench-env.md)．
- **ローカル worktree（`usrp-lnx03`）**：
  - `~/local_work/Ez-SDRv4`（`main`），`v3/`（v3 detached `4a474e99`，移動・削除禁止．確認：`[ "$(git -C v3 rev-parse HEAD)" = 4a474e995e2fbbf13fbf5b7d57350b718f6770c0 ]` および `grep -rhoE 'v3/[A-Za-z0-9_./-]+' design plan Ez-SDR_v4_ARCHITECTURE_VISION.md | sort -u | while read p; do test -e "$p" || echo "MISSING $p"; done`）．
  - その他：`Ez-SDRv4-8c`（`work/8c`，8c-3 用 `replay_probe`），`Ez-SDRv4-bench` / `-bench-p10` / `-bench-t0`（bench build 用），`Ez-SDRv4-pages`（`gh-pages`）．不要 worktree 削除時は対応 Docker volume（`ezsdr-v4-cargo-target-<hash>`）も削除．
- **記録の置き場**：
  - Phase 記録：`plan/phase1/`〜`plan/phase10/` の `00-overview.md`．
  - 失敗機構台帳：[plan/maintenance/failure-mechanisms.md](plan/maintenance/failure-mechanisms.md)．
  - 段階の永続記録：`plan/phaseN/reviews/<段階>-*`（生ログ・作業メモは `~/.cache/ezsdr-fixes/`）．
  - 2026-10-14 以前の旧 handoff：`git show c5bb58e:plan/handoff-archive.md`（移設先は `grep -rl "handoff からの記録" plan`）．
