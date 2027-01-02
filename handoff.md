# Ez-SDR v4 — Handoff (2026-12-30)

次のセッション（人間・AI どちらでも）が最初に読む現状メモ．**今のことだけ**を書く：どこに何があるか，何が未解決か，owner の判断待ち，次に何をするか．終わった作業の記録はその置き場（`plan/phaseN/00-overview.md` か各計画ファイル）に書き，ここには 1 行の参照だけ残す（[AGENTS.md](AGENTS.md) §9．`rules.py` が 300 行・25,000 byte を超えると落ちる）．

恒常ルール：[AGENTS.md](AGENTS.md) ／ 運用手順・現行モデル割当（旧 §5）：[plan/maintenance/workflow-ops.md](plan/maintenance/workflow-ops.md) ／ 実機環境（旧 §6）：[plan/maintenance/bench-env.md](plan/maintenance/bench-env.md)．

## 1. 今の状態

- **公開の前に机の上でする見直しは終わった**．v4.0 の公開までに残る大きな作業は，**実機の確認**（2027-01-06 ごろから）と**公開の作業**（§4）．
- **v4.0 で Kernel を凍結しない**（owner 12-30．同じ日の「公開と同時に凍結」は取り消し）．4.0.x では壊さない．4.0 → 4.1 では Kernel も Python も壊してよく，変更点に直し方を書く．公開した書式を壊すときは番号を上げる（[00](design/00-documents-and-crates.md) OV-12d）．
- **配り方**（owner 12-30）：PyPI の wheel `ezsdr`（client と模擬用の server）と，UHD 入り server の image `ghcr.io/k3komatsu/ezsdr-server:<版>-uhd<UHD の版>`．Linux x86_64 と UHD 4.10 で始め，UHD の版は後から並べて足せる形にする（実機で確かめた版だけ出す）．名前の先取りはしない．版は wheel と image を `4.0.0` にそろえる．
- **Gate X 受理済み**：Phase 1〜7，Phase 8（[00-overview](plan/phase8/00-overview.md)），8c（送信 Replay，[01-replay](plan/phase8c/01-replay.md)），Phase 10（[00-overview](plan/phase10/00-overview.md)）．受信 Replay も着地（[02-rx-replay](plan/phase8c/02-rx-replay.md)）．8b（複数台）は実装済みで，KL-6 の bench が残る．
- **直近の着地（12-25〜30）**．中身は各記録と `git log`：

| いつ | 何が | 記録 |
|---|---|---|
| 12-25〜28 | 凍結前の見直し（Kernel・radio・模擬・Python の形と，黙って間違う動作） | [prefreeze-findings](plan/maintenance/reviews/prefreeze-findings.md) |
| 12-29 | **Python の呼び出しは効いてから戻る**（`wait=False` と `aligned` の中は予約だけ，過ぎた `at` は断る，`tx.send`） | [44](plan/maintenance/44-when-a-call-returns.md) |
| 12-29 | 受信の振り切れの警告，README の補強，`LICENSE`（MIT） | [readme-reader](plan/maintenance/reviews/readme-reader-dispositions.md) |
| 12-30 | Kernel の凍結レビューの直し（`d3a7e459`），Kernel の外の書式の見直し（`6a6dc57a`） | [freeze](plan/maintenance/reviews/freeze-dispositions.md)，[vocab](plan/maintenance/reviews/vocab-dispositions.md) |
| 12-30 | 時刻の比較・加算・差（`22b79457`） | [16](design/16-easy-api.md) EA-16 |
| 12-30 | v3 の実験を v4 で書き直して見つけた直しと，[MIGRATING_FROM_V3.md](MIGRATING_FROM_V3.md)（`5081cd96`） | [port](plan/maintenance/reviews/port-dispositions.md) |
| 12-30 | サイト https://k3komatsu.github.io/Ez-SDRv4/ を作り直して公開（`gh-pages` の `9ca397c0`） | `gh-pages` の `AGENTS.md`（誰に何を伝えるか，書き方） |

- **open issue**：**#130** 回線の上限を装置ごとに（2 台の実機で測ってから），**#133** `raw=True`（需要が出たら）．**#169〜#176** は公開を待たせない（#169 未確認の USRP・盤，#170 XG の 10 GbE 2 本，#171 LO の位相の再現，#172 DC 除去の設定，#174 大きな Replay の警告，#175 回線の速さの読み取り，#176 受信を止めずに gain を変える．#168・#173・#174・#177〜#182 は 2027-01-02 までに着地．#174 は始める前の警告ではなく，遅れの長さを文に入れて片付けた．残りは実機で測ってから）．

## 2. 次にすること

1. bench の手順と script は用意した：[45-bench-2027-01](plan/maintenance/45-bench-2027-01.md)（配線，項目ごとの道具と合否，順番）．新しい道具は模擬の radio と FakeDevice でだけ流した．当日に貼る command は [46-bench-runbook-2027-01](plan/maintenance/46-bench-runbook-2027-01.md) の 1 枚．
2. **実機で測る**．送信の前に，owner に 30 dB 以上の減衰器を確認してもらう（配線ごと，日ごと．[bench-env](plan/maintenance/bench-env.md)）．
3. **公開の作業**（§4）．始める前に owner に聞く．

待つ間にできること（どれも必須ではない．使い方に関わるものは owner に 1 件ずつ伺う）：rate が違う模擬や 200 MS/s の模擬が遅いこと（KL-19）の知らせ方，RF 前段の模型（`frontend`）のパラメータの一覧，意図した停止が Manifest に `client_disconnect` と出ること，[plan 36](plan/maintenance/36-sim-impairments.md) の S4（NF の段を含む．公開の前後どちらでもよい．S3 は 2027-01-01 に着地，M1 と M2 は実機が要る）．

**次の bench で測るもの**

| 測るもの | なぜ |
|---|---|
| `Stop` の終わりが 11.05 ms に入るか（20 回） | 「止まってから戻る」の待ち時間（note 44） |
| 周波数を変えてから LO が lock するまでと，1 回の読み取りの時間．受信の LO が遅い場合も | 待ちの上限 100 ms は推定（INFERRED） |
| `at` と，最初に聞こえる sample のずれ | `at` の約束 |
| 返事の壊れた Replay の play の後の STOP，未確認の port が接続し直しで黙るか，1 秒無音の規則，`bench_8c3.py` の組 | note 44 の UHD の段は実機で未確認 |
| 受信の振り切れの警告，12-30 に変えた radio の警告（遅れなど），`hw_b5_overflow`，予定で動かす例 `scheduled_run.py`，終わりより後に予定した送信の拒否 | 実機では未実行 |
| 2 台で同時に流せる量 | #130 |
| `tx_in_flight_ns`（今 10 ms），`overflow_restart_gap_ns`（今 140 ms．測った中央値は約 67 ms），受信要求の長さの上限（UR-17） | 値の見直し（owner） |
| 2 台の受信の時刻差（1 信号を分配して両方へ，減衰器付き），二台の Replay の揃い，1 GbE の受信 Replay | 8b・8c・受信 Replay の残り（KL-6，KL-64） |
| [計画32](plan/maintenance/32-test-line-sweep.md) の実機必須 4 件（A1・A2 は済み） | 試験のない条件 |
| `MIGRATING_FROM_V3.md` の X310 の設定例，Basic/LF と混在の基板（あれば） | 書式の確認まで．混在（BP4b）と XG（BP4c）は公開の条件ではない |

**試験を流すときの注意**：sim02・sim03 が別の計算で埋まっていると，実時間の試験が 6〜14 件落ちるので，先に負荷を見る．負荷のときまれに落ちる試験：`q10d_07_two_devices_each_stream_closes_once`．gate の変異試験で残る 1 行は `phase7/G09`（前から検出できないと分かっている）．

## 3. 未解決と owner の判断待ち（一覧はここだけ）

いま owner の返事を待っているものは無い．

| 項目 | 中身 | いつ・どこで |
|---|---|---|
| HackRF・bladeRF への対応 | 時刻なし模型の設計は済み（[37](plan/maintenance/37-untimed-devices.md)）．公開の後に段 H1・B1．N3xx・X4xx は手元にないが，公開するのでどの機種も対象（[33](plan/maintenance/33-radio-generality.md)） | 公開の後 |
| 時刻指定の retune | `SetParameter` に `at` はある．機能は公開の後（[38](plan/maintenance/38-timed-retune.md)）．時刻指定の gain も，必要になったら（owner 12-28） | 公開の後 |
| 仕様書 10・14・16 の書式 | 規則と経緯を分ける形への書き直し（11 を 08 へ統合する案は取りやめ．owner 12-29） | 公開の後，その spec を大きく変えるとき |
| 凍結レビューで残した 3 件 | 公開の形を変えずに直せる（[freeze-dispositions](plan/maintenance/reviews/freeze-dispositions.md)） | いつでも |
| 見直しで残した小さなもの | A31 開始をそろえるときの警告（任意．[prefreeze-queue](plan/maintenance/reviews/prefreeze-queue.md)），schema の道具が `*.v1.json` しか知らないこと，`Ran.path` の説明に「書けなかったときは無い」 | 任意 |
| Provider の id 名乗り重複 | 拒否時の id 付与が MockRadio・UHD に約 15 か所ずつ | 3 つ目の radio Provider のとき（52 §2d #8） |
| 後の phase へ | artifact store（frontend），Phase 2 test ceilings（[implementation-notes](plan/phase2/implementation-notes.md)），設定エディタ（[34](plan/maintenance/34-future-config-editor.md)） | Phase 11+ |

別の PC から使うときは ssh で server の標準入出力を運ぶ（owner 2026-10-30．listener は作らない）．

## 4. v4.0 の公開のチェックリスト（残り）

済んだ項目の記録：[24-prefreeze-audit](plan/maintenance/24-prefreeze-audit.md)，[32](plan/maintenance/32-test-line-sweep.md)（全規則の確認），[35-freeze-checks](plan/maintenance/35-freeze-checks.md)，[39](plan/maintenance/39-prefreeze-review.md)（凍結前の見直し），[freeze-dispositions](plan/maintenance/reviews/freeze-dispositions.md)（凍結レビュー），[spec-reading](plan/maintenance/reviews/spec-reading-dispositions.md)（仕様を見せない予想）．

- [ ] 実機の確認（§2 の表）．
- [x] 配る道具（12-30）：[dist.py](plan/maintenance/tools/dist.py)（`wheel`，`image --uhd`，`check`．公開はしない），[docker/server/Dockerfile](docker/server/Dockerfile)，起動用の command `ezsdr-server-usrp`（[_usrp.py](python/ezsdr/_usrp.py)）．image は模擬の radio と，装置が無いときの UHD の返事までしか試していない．
- [ ] bench で `ezsdr-server-usrp` から実機の送受信を 1 回通す．
- [ ] **#168 の実機確認（bench の 1 日目．通るまで v4.0 を公開しない，owner 2027-01-01）**：予約した受信を取り消し，その開始時刻が来る前に次の開始を送る．次の受信が，取り消した時刻の 15 ms 後でも 100 ms 後でも，指定した時刻どおりに始まること（受信だけなので減衰器は要らない）．通らなければ，公開の前に直す．
- [ ] 公開の日にすること：README に `pip install ezsdr` と image の入れ方（FPGA を 4.10 に合わせると，ほかの版の UHD からは戻すまで使えないこと，WSL2 の案内）を書く．下書き：`~/.cache/ezsdr-fixes/2026-12-30-distribution/readme-draft.md`．PyPI の project の説明文も．
- [x] PyPI の登録（trusted publisher：`release.yml`，environment `pypi`）は owner が 12-31 に済ませた（画面の値を確認：`ezsdr`・`k3komatsu/Ez-SDRv4`・`release.yml`・`pypi`）．GitHub の environment `pypi` は owner の承認を待つ．登録は名前の予約ではない：公開まで `ezsdr` を他人に取られうる．
- [ ] 公開：版を上げて gate を通し，GitHub で release `v<版>` を作る．[release.yml](.github/workflows/release.yml) が wheel と image を作って試し，image を ghcr に，wheel を release と（承認の後）PyPI に出す．初回は，ghcr の package を公開に切り替えてから PyPI を承認する（先に承認すると，USRP の人が image を引けない）．先に `v4.0.0rc1` で公開の段を予行できる．公開の段だけはまだ一度も動いていない（ほかは 12-30 に `trial/release` で通った）
- [ ] owner に公開の日を聞く．
- [ ] **書式の番号を守り始める**：公開した書式の形はもう書き換えない（暫定の `sim.radios` を除く 70 個．OV-12）．`schema::FROZEN`（`crates/ezsdr-kernel/src/schema/freeze.rs`）を `true` に，`schemas/SCHEMA_CHANGELOG.md` を公開後の形式に，crate と Python package の版を上げる（Kernel は今 `4.0.0-alpha.1`．それまで版は上げない）．
- [ ] v3 の README に v4 への案内を 1 行足す（v3 は `k3komatsu/Ez-SDR` で v3.1 を開発中なので，そちらの作業で）．
- [ ] UHD とつないだ実行ファイルや image は，全体として GPLv3 の条件に従う（README に記載）．
- [ ] サイトのバージョン表記（今は「v4.0 alpha」）．サイトは owner が頼んだときだけ変える．

その後：Phase 11+（Packet/PDU + TUN/TAP，WASM，GPU…）．

## 5. リポジトリと記録の索引

- **旧節番号の対応**（過去記録からの参照用）：旧 `handoff.md` §5（進め方・モデル・gate・道具）→ [plan/maintenance/workflow-ops.md](plan/maintenance/workflow-ops.md) ／ 旧 `handoff.md` §6（`usrp-lnx03`・NIC・Docker 実機環境）→ [plan/maintenance/bench-env.md](plan/maintenance/bench-env.md)．
- **ローカル worktree（`usrp-lnx03`）**：
  - `~/local_work/Ez-SDRv4`（`main`），`v3/`（v3 detached `4a474e99`，移動・削除禁止．確認：`[ "$(git -C v3 rev-parse HEAD)" = 4a474e995e2fbbf13fbf5b7d57350b718f6770c0 ]` および `grep -rhoE 'v3/[A-Za-z0-9_./-]+' design plan Ez-SDR_v4_ARCHITECTURE_VISION.md | sort -u | while read p; do test -e "$p" || echo "MISSING $p"; done`）．
  - その他：`Ez-SDRv4-bench`（bench build 用），`Ez-SDRv4-pages`（`gh-pages`）．`Ez-SDRv4-8c` と `Ez-SDRv4-bench-t0` は 12-30 に消した：中身は local の枝 `work/8c`（`replay_probe`）と `bench/n74-t0`（12-07 の T0 の試験）にあり，要れば `git worktree add` で戻す．片付けてよいもの：`work/call-model-3a`・`-4r`・`-5`・`work/envelope-closed` の 4 本（12-29 の `4de12074` へまとめて着地した途中の枝）と，その `/tmp` の worktree．ほかの枝（`work/8c`，`work/8c3`，`work/i146`，`bench/n74-t0`，`backup/*`，`*-presquash`）は残す．不要 worktree 削除時は対応 Docker volume（`ezsdr-v4-cargo-target-<hash>`）も削除．
- **記録の置き場**：
  - Phase 記録：`plan/phase1/`〜`plan/phase10/` の `00-overview.md`．
  - 失敗機構台帳：[plan/maintenance/failure-mechanisms.md](plan/maintenance/failure-mechanisms.md)．
  - 2026-12 の決定の作業メモ（この PC だけ）：`~/.cache/ezsdr-fixes/2026-12-30-handover/queue.md`．
  - 段階の永続記録：`plan/phaseN/reviews/<段階>-*`（生ログ・作業メモは `~/.cache/ezsdr-fixes/`）．
  - 2026-10-14 以前の旧 handoff：`git show c5bb58e:plan/handoff-archive.md`（移設先は `grep -rl "handoff からの記録" plan`）．
