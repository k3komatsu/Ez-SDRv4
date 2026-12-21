# Ez-SDR v4 — Handoff (2026-12-17)

次のセッション（人間・AI どちらでも）が最初に読む現状メモ．**今のことだけ**を書く：どこに何があるか，何が未解決か，owner の判断待ち，次に何をするか．終わった作業の記録はその置き場（`plan/phaseN/00-overview.md` か各計画ファイル）に書き，ここには 1 行の参照だけ残す（[AGENTS.md](AGENTS.md) §9．`rules.py` が 300 行・25,000 byte を超えると落ちる）．

恒常ルール：[AGENTS.md](AGENTS.md) ／ 運用手順・現行モデル割当（旧 §5）：[plan/maintenance/workflow-ops.md](plan/maintenance/workflow-ops.md) ／ 実機環境（旧 §6）：[plan/maintenance/bench-env.md](plan/maintenance/bench-env.md)．

## 1. 今の状態

- **Gate X 受理済み**：Phase 1〜7（[plan/phase7/00-overview.md](plan/phase7/00-overview.md)），Phase 8（Mock ↔ X310 parity，2026-12-08，[plan/phase8/00-overview.md](plan/phase8/00-overview.md)），Phase 10（Processor/Reactor 実行エンジン，2026-12-11，B10 40/40 PASS，[plan/phase10/00-overview.md](plan/phase10/00-overview.md)）．
- **凍結前監査・文書整備**：項目 1〜8（[24-prefreeze-audit.md](plan/maintenance/24-prefreeze-audit.md)）および spec 22 DA-3 手順 2（spec 07・09・18）は完了．Phase 8 の締めの振り返りは [52-phase8-end-review.md](plan/phase8/52-phase8-end-review.md)（D1〜D7 決定済み，2026-11-20）．
- **直近の着地（12-16〜17）**：
  - **#151**（12-16，owner 決定：1 本の装置 burst が名指しするつながった burst は `record_rows_per_kind` 本まで，残りは `stats.tx_late_unnamed`）と **OV-12a**（凍結後に Kernel minor で外してよい拒否，owner 12-16）．
  - **規則の照合で見つかった code 側 6 件をすべて着地**（12-16，計画は Opus，実装は DeepSeek）：#156（UHD の radio event を stream の SampleClock で，`dd9810bb`）・#157（複数台接続中の喪失で開いた装置すべてに印を付けて保持，`cc8eda65`）・#158（Replay 取消後の link を `freed` まで待ちの列が保持，`d746f8c3`）・#159〜#161（MR-31 の文面，字句 3 件と `timedelta64`，`Rx.pieces`，`7a6bb1bd`）．記録は `plan/phase8/reviews/i15[6-8]-*`・`i159-160-161-dispositions.md`．
  - **全規則の確認の後半**（`1aee2b2a`：spec 07〜18 の 264 規則を code と照合し，49 規則の文を code に合わせた．振る舞いは不変．code 側 9 件は #156〜#161，[計画 32](plan/maintenance/32-test-line-sweep.md) 末尾）．
  - **#155**（`40345833`：接続時に装置の時刻が [−2,000,000, 2^62] tick の外なら拒否（UR-40，owner 12-16）．送信経路の範囲の読みは全箇所に収まる理由のコメント．計画 Opus・実装 DeepSeek，[記録](plan/phase8/reviews/i155-dispositions.md)）．
  - **8c-3 Q10**（`144548bc`：切り離された送信 owner が残した Replay の `end` 行と記録を `Provider::stop` の sweep が一度だけ書く．owner 12-15．実機で確認済み 12-17）．
  - それより前（#153，#154，#150，#152 の索引の半分，note 55 段 A・B，#144〜#149，8c-2c，運用ルールの変更）は各記録と [plan/phase8/00-overview.md](plan/phase8/00-overview.md)・`git log` を見る．
- **実装規模**：13 crate（`crates/`），schema（`schemas/`），Python package（`python/ezsdr`）．
- **open issue（2026-12-18）**：
  - **#130**：RM-32 を装置ごとに（先に 2 台の実機で測る）．
  - **#133**：`raw=True`（需要が出たら）．

## 2. 次にすること

0. **8c は受理**（Gate X，owner 2026-12-17．状態と段の記録は [01-replay.md](plan/phase8c/01-replay.md)，8c-3 の bench は [12-14](bench/2026-12-14-8c3/README.md)・[12-15](bench/2026-12-15-8c3/README.md)・[12-17](bench/2026-12-17-8c3/README.md)，生の log は `Ez-SDRv4-bench-raw` の release．最後の段 #162 は `11277318`）．
   - 8c で測らず他の段に回したもの（01-replay.md §7.2）：二台の束の Replay の再生と揃い，1 GbE の U と二台への同時 upload は 8b の二台時刻差の bench；B10 の marker のずれは 12-18 に測り直し済み；RECLAIM_WAIT，poll の負荷，submit の遅れ，gain の設定時間は道具を足すとき．KL-60 と KL-1 は続く．
1. **受信側の Replay（進行中）**：step 0 は 2026-12-18 に済み（[02-rx-replay.md](plan/phase8c/02-rx-replay.md)，決定は末尾の表，review と処分は `plan/phase8c/reviews/rx0-*`）．形：binding の `rx_replay`（8c の `replay` は `tx_replay` に改名），`start_rx` の `radio.rx.samples` で区切った segment を DRAM に録り，録り終えてから読み出して普通の block で届ける．T0 からは録らない，Run の終わりには読み出さない（`radio.RX_UNREAD`），判定は port ごとの fullness だけ．Kernel は変えない．
   - **RX-1 の頭**（`d2fe8b1e`）と **RX-1**（2026-12-19 着地）は済み：有限の segment（`radio.rx.samples`）を両 Provider の host の道に．記録は `plan/phase8c/reviews/rx1-*`（brief，test plan，処分 D1〜D31・E1〜E12，step-end の review）．RM-21 の start の拒否の文は owner が決めた（12-19）．実機（1 sample・奇数長の cut）は RX-5 の bench．
   - **RX-0 の bench 済み（2026-12-21）**：設計の前提（時刻の印で古い packet を捨てる，遅れた命令は走らない，Stop の後の次の record はきれい，読み出しと record の同時〈設計の chunk 読み〉）は実機で確かめた（道具を直した流し直しで R3a，R6，R5，R10，R4 が PASS）．崩れたのは spp だけ：Replay の道は 2 032（owner が直すと決め，設計と RX-2 の下書きを直した）．結果は [rx0-bench-2026-12-21.md](plan/phase8c/reviews/rx0-bench-2026-12-21.md)，道具の直しは work/8c `e4b6942d`（push しない）．例 `cfo_estimate.py` も X310 で流した（誤差 9〜129 Hz，README）．**次：RX-2 の brief と test plan に bench の値を入れて plan review**．以前の記録：（§11.2 の R1〜R6，R9，R10）．probe は用意済み：`work/8c` の `replay_probe`（ローカル commit `5aef2024`〜`ba0c00bc`，push しない．binary sha256 23f7ec57）．事前確認 Astra medium（Major 11 件すべて採用），実装 Sonnet，Neon レビュー FAIL→直し→再確認 PASS with minors．手順は `~/.cache/ezsdr-bench/2026-12-21-rx0/`：`pre.sh`（送信なし）→ `notx.sh`（送信なし，約 1.3 h：R9，R3a，R2，R6 start/late）→ owner の減衰器確認 → `tx.sh`（約 2 h：R1，R6 reissue，R5，R10，R4）．時間は見積り．全 command は装置なしで option が通ることを確認済み．**RX-1 の頭は着地**（2026-12-18：selector `replay` → `tx_replay`，envelope `replay: { tx }`．記録 `plan/phase8c/reviews/rx1h-*`）．**RX-1**（host の道の有限 segment）：brief と test plan（`~/.cache/ezsdr-fixes/2026-12-18-rxreplay/rx1-brief.md`，`rx1-test-plan.md`，Opus）の plan review は Astra・Neon とも FAIL（`rx1-plan-astra.md`，`rx1-plan-neon.md`）．owner への問い：区切りの途中で予約した B の始まりは「A の上限と `at` を床として固定し，実際の origin は RM-25 で A の Stop により最大 R+L 前へ寄りうる」でよいか（v2-2 の説明「繰り上がらない」の言い直し）．答えの後に Opus が brief と test plan を直す → 実装（1a〜1d）．その後 RX-2〜RX-5（§14.1）．
2. **シミュレーションの不完全性と利用者のモデル（step 0 済み，2026-12-19）**：[36-sim-impairments.md](plan/maintenance/36-sim-impairments.md)（決定は末尾の表，review・確認・処分は `plan/maintenance/36-*`）．owner の動機：実機を測り，その特性で模擬して試し，同じ script で実機へ．形：`sim.radios.<radio>` の channel ごとの段の列（組み込み：`gain_table`，`iq_imbalance`，`dc_offset`，`dc_notch`，`pa_table`，`fir`），帯域の重なりで回転する門と帯域制限の核，`frequency_shift_hz`，実測 profile（`python/tools/` の測る道具），利用者の Rust の段と radio ごとの RF 前段 `FrontEnd`（外部 mixer など．過去を窓 W ≤ 65 536 sample で読む純関数），装置の時計（SCO，`reference_ppm`）は最後の S4．Kernel は変えない．段は S1a → S1b → U → C → S2 → S3 → M1 → M2 → S4（約 6,900 行，risky 4）．**S1a〜S2 は凍結の前**，残りは前後どちらでも．受信 Replay（RX-2 以降）と交互に進める．**S1a 着地**（`sim.radios` の読み取りと `gain_table`，実測の遅延と `ezsdr.radio.mock.delays`，送受の段と失敗の印．記録 `plan/maintenance/reviews/s1a-*`）．**S1b 着地**（2026-12-20：帯域の重なりで決める門，到着の瞬間での回転と遅延の搬送波位相，`phase_deg`，`frequency_shift_hz`，送受の格子〈CH-8 の producer の義務〉，例 `cfo_estimate.py`〈X310 では未実行〉，KL-17・28・62．記録 `plan/maintenance/reviews/s1b-*`）．**段 U 着地**（2026-12-20：利用者の Rust の段，server の段の表〈`Config.stages`，重なりと制御文字は EA-7〉，必須の `hash`〈CH-13〉，`Iq` の演算と `stage::check`，`--list-stages`，例 `lab.memory_polynomial`・`lab.phase_noise`〈`ezsdr-example-server`〉，Python の注記〈EA-10d〉，KL-18．記録 `plan/maintenance/reviews/u-*`）．U で見つけた Phase 2 からの既存の欠陥二つ（validate・prepare の拒否の理由が Debug の形で Python に届く，prepare に失敗した MockRadio が後始末の Stop に `MR-25: not prepared` と答える）は issue #164，#165（owner 2026-12-20）．**段 C 着地**（2026-12-21：radio ごとの RF 前段 `sim.radios.<radio>.frontend`〈`FrontEnd` の `radiate`／`receive`，過去を窓 W ≤ 65 536 で読む〉，`check` の RF 前段版，Mock の配線と保持 `W + e_c`，失敗の印と MR-45，和が非有限になる Tone の失敗〈owner 2026-12-21〉，例 `lab.iq_mixer`，CH-14，KL-63．記録 `plan/maintenance/reviews/c-*`）．**S2 着地**（2026-12-22：帯域制限の補間〈窓つき sinc，Blackman，h = 16，点の上限なし，path ごとの ring と素通しの近道〉，窓 W_p ≤ CH-9 の予算〈full／shrunk／zoh〉，CH-15 と非有限の和の失敗，Manifest の `ezsdr.radio.mock.windows`，KL-17・19・63．記録 `plan/maintenance/reviews/s2-*`）．次は owner の指示を待つ（owner 2026-12-21：S2 と RX-2 は着地で止める）．S2 の後の候補：補間の速さの段〈係数の表と回転の漸化式．回転は bit が変わるので owner に聞く〉．
3. **次の候補**：
   - DeepSeek V4.1 Flash は実装者の候補（owner 12-16，[workflow-ops.md](plan/maintenance/workflow-ops.md) §1）：計画が決まった段は DeepSeek，設計判断が実装に残る段は Sonnet．
4. **v4.0 凍結までの残り順**（Vision §67，[28-forward-audit.md](plan/maintenance/28-forward-audit.md) 判断 7）：
   - 8c 受理（12-17）→ 受信側の Replay と，シミュレーションの不完全性の S1a〜S2（交互．[36](plan/maintenance/36-sim-impairments.md)）（**step 0 は 12-18 に済み**：[02-rx-replay.md](plan/phase8c/02-rx-replay.md)．次は RX-0 の bench）→ **Radio Model と UHD Module の汎用性の点検**（[33-radio-generality.md](plan/maintenance/33-radio-generality.md) §6：HackRF 時刻なし模型の設計メモ〈済み：[37](plan/maintenance/37-untimed-devices.md)．次は凍結前の段 K〉，X4xx/N3xx ソース調査，移管された BP4b 混在構成・BP4c XG）→ **全規則の確認** → **凍結前の見直し**（下の §4） → **凍結レビュー** → **v4.0 凍結** → Phase 11+（Packet/PDU + TUN/TAP，WASM，GPU…）．
5. **持ち越し負債・bench 前提**：
   - 過去の持ち越し参照：[1b4a-fix-reports](plan/phase8/reviews/1b4a-fix-reports.md) §9，[1b4e2-opus](plan/phase8/reviews/1b4e2-opus.md) §1（4d-3 の `plan` e2e Manifest 残りは 52 §2d #6 で捨てる判断済み）．
   - 残る bench 前提：8b の 2 台時刻差 RF 配線（1 信号を分配して両 RX へ，減衰器付き），8c の FPGA image ブロック確認（`uhd_usrp_probe`），BP4b（混在構成）と BP4c（XG）は汎用性の点検へ移管済み（owner 2026-12-05）．

## 3. 未解決と owner の判断待ち（一覧はここだけ）

| 項目 | 中身 | いつ・どこで |
|---|---|---|
| 汎用性の点検の続き | 判断 1（`untimed`）取下げ済み，判断 4（UC-6）Phase 10 段 A で済み．判断 2（HackRF の時刻なし模型）は step 0 済み（[37-untimed-devices.md](plan/maintenance/37-untimed-devices.md)，2026-12-20．区間ごとの推定の SampleClock〈P+〉，凍結前の段 K〈Kernel の文と記録の欄 `estimate`〉は 2026-12-20 に着地（[reviews/untimed-k-dispositions.md](plan/maintenance/reviews/untimed-k-dispositions.md)），凍結後に H1・B1）．record の内側の型（`TimePoint` など）の derive が JSON の配列も受けるのは K の前からで，`invariant-outside-type` の凍結前の対策（validating `Deserialize`）として凍結前の点検に回す．判断 3（bladeRF の Run 中 rate 変更）は取り消し（owner 2026-12-20） | 凍結前（[33-radio-generality.md](plan/maintenance/33-radio-generality.md) §6） |
| 未測定の実機値・owner 判断 | `overflow_restart_gap_ns`（140 ms．11-16・12-07 に測り済み〈中央値 約 67 ms〉，推定を値とするかだけ：設計メモ 41 §8 末尾）；`tx_in_flight_ns` 10 ms（Stop を使う測定を足す）；UR-17 受信要求長上限の実測見直し（12-17 に値を記録） | owner |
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
- [ ] **凍結前の見直し**（owner 2026-12-19．受信 Replay と汎用性の点検の後，凍結レビューの前）：簡単にできる・消せる仕様と機能，前提が崩れたかもしれない決定，凍結すると困る所を洗い出す．偏りを避けるため，レビュアーには orchestrator の要約（handoff，問いの文）を見せず一次の材料だけ（`design/01`〜`18`，Vision §65，code，各段の決定の表と退けた案の記録）．決定ごとに「選択肢に抜けがなかったか，前提は今も正しいか」も見る．4 領域（Kernel 01〜06＋§65／Radio と UHD 07・18／sim と Mock 08・09・11／data path・Executor・Python 10・14・16）× Fable・Astra ＋ Neon の横断 1 回．owner にはレビュアーの文をそのまま出し，orchestrator の見立ては別欄，見送る指摘も理由つきで一覧に残す．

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
