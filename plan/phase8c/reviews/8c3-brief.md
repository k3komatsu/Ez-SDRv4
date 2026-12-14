# 8c-3 段 1 の measurement brief（2026-12-14）

8c-3（[01-replay.md](../01-replay.md) §10.1 の 8c-3 行，§7.2）のうち，**crate の code を変えずに今日の配線で測れるもの**．owner の決定（2026-12-14）：段 1 は既存の道具だけ，slot B 単独・OBX＋UBX の 2 port を hardware test で回す変更と RF 監視の要る項目は段 2．

## 0. 条件

- 装置：X300 #1（`347D545`，`addr=192.168.40.36`，10 GbE SFP1 → `enp1s0f1np1`），FPGA 39.3（HG），UHD 4.10（`ezsdr-v4-dev:uhd4.10`）．slot A = OBX（`3654040`），slot B = UBX-160 v2（`32BC76F`）．各 slot の TX/RX → 30 dB → 同じ slot の RX2（owner 2026-12-14，この配線の今日の att 確認を兼ねる）．#2 は盤なし（電源断）．`uhd_usrp_probe` は `~/ezsdr-bench/probe-2026-12-14.log`．
- host：`bench-host.sh` の確認は全項目 OK（MTU 9000，ASPM off，ring 8160，sysctl，NM unmanaged）．負荷は各項目の前後に `loadcheck`．
- build：`main` `398755a3` を `~/local_work/Ez-SDRv4-bench`（detached）で，hardware test と `ezsdr-server --features uhd` を volume `ezsdr-v4-cargo-target` に build 済み．
- 送信は 1 GHz，gain 0 dB，振幅 ≤ 0.5（bench の envelope 999–1001 MHz，max gain 0 dB）．
- 記録：生の log は `~/.cache/ezsdr-bench/2026-12-14/`，残すものは `bench/2026-12-14-8c3/`（conditions.json に commit，盤，att，配線）．

## 1. 何が測れて何が測れないか（VERIFIED は code を読んだもの）

- `hw_8c2b_*` は装置の slot A と同じ種類の板だけで layout を組む（`tests/common/mod.rs` `layout_of` の `take_while`．VERIFIED）．今日の配線では送信 1 channel（slot A の OBX）．2 port の場面は `SKIPPED` を出して数えられ，`two_port_aligned` と `upload_only`・`issue_lead` の 2 port は **skip しても PASS になる**（`Cells` を使わない．VERIFIED）．
- 本体は Manifest の行だけで判定し，値を出さない（`stop_bound_sweep` は失敗のときだけ数を出す）．段 1 の Module の項目は「決めた値（T = 10 ms，N = 74 752，issue lead 5 ms，C/U）が実機の Module で守られるか」の合否で，値を採り直すものではない．値は 12-08 の probe 第 2 弾で owner が決めた（[01-replay-decisions.md](../01-replay-decisions.md) 2026-12-08 の項）．
- slot B 単独と OBX＋UBX の 2 port は，Python client に手書きの BindingProfile を渡して Module を通す（`plan/phase8c/tools/bench_8c3.py`）．Module は混在 layout を受ける（`boards_compatible` は常に true，UR-5 は各 element の板だけを照合．VERIFIED）．実機の混在は初めて（KL の Ceiling，BP4b）．Python で Replay radio を実機に使うのも初めて．
- probe（`replay_probe`，`work/8c` `0aba2bc1`）の `stop-latency` は 1 port だけ，単独の port は slot A だけ（VERIFIED）．

## 2. 手順（順に．押したら落とす順は §4）

| # | 項目 | 道具 | TX | 期待と判定 | 見積り（分） |
|---|---|---|---|---|---|
| 1 | smoke | `hw_8c_replay_open_info`，`_info_matches_the_vocabulary`，`_open_stop`，`_connect`，`_free`，`hw_8c2b_arm_stop_free` | なし | 全て `test result: ok. 1 passed`．一つでも FAIL なら止めて調べる | 10 |
| 2 | upload（RM-40，U・C） | `hw_8c2b_upload_only` | **出うる**（予約を発行の縁より 1 分先に置き，その前に Stop する設計だが，driver が止まれば発行されうる．att 確認の後） | PASS（1 port の 3 長さ：観測の upload ≤ 宣言 `C + ⌈bytes/U⌉`）．2 port の 3 長さは `SKIPPED` 行が出て PASS に数えられる．待ちは量子化 200 MB/s を仮定（INFERRED）：`upload row(s)` の不足で落ちたら待ちの不足を疑う | 5 |
| 3 | Stop → 次の repeat（RM-16，RM-40，#142） | `hw_8c2b_repeat_stop_repeat` を 3 回 | あり | 各回 `VERDICT hw_8c2b_repeat_stop_repeat PASS`．−3 ms の Stop は submit の遅れ（`EZSDR_REPLAY_SUBMIT_LAG_MS`，既定 5 ms，INFERRED）が 3 ms 以上だと `INCONCLUSIVE`（test は落ちる．PASS ではない）．INCONCLUSIVE は Stop が `at` 以後に届いたという意味で，`EZSDR_REPLAY_SUBMIT_LAG_MS` を上げても Stop は早まらない（lag は予約の見積りだけを動かす：`replay_run.rs:539-572`）ので流し直さず，記録して段 2 へ．`VERDICT` 行が無い実行は FAIL | 15 |
| 4 | Stop の上限（W(rate)） | `hw_8c2b_stop_bound_sweep` | あり | `test result: ok`：1・5・10・50・200 MS/s × 10 回（1 port）．全ての port の end と零の再生の ACK ≤ `max(s, at) + W`，R5 の拒否なし．最初の失敗で止まり，数を出す | 20 |
| 5 | issue lead（RM-40） | `hw_8c2b_issue_lead` を 3 回 | あり | PASS：1・10・50 MS/s の 1 port で TIME_ERROR なし，発行され再生された（2 port は `SKIPPED`） | 10 |
| 6 | 長い再生（B3/B4 を Module で） | `bench_8c3.py long --rate 200e6 --seconds 300` を `--slots A`，`B`，`AB` で各 1 回 | あり | `event_kinds` に `radio.TX_UNDERFLOW`・`radio.TIME_ERROR`・`ezsdr.DEVICE_LOST` がない．`replay_rows` の `end` が port ごとに 1 行で，終わりが Stop（`cause` stop）で，その tick が始まりから約 300 s 後（`radiated` true は命令が受けられたことだけを言う）．混在の `AB` が arm で拒否されたら拒否文を記録して #7 の `AB` も落とす（段 2 へ） | 20 |
| 7 | 時刻つきの始まりと #142 の RF，2 port の揃い | `bench_8c3.py onset --trials 10` を `--rate 1e6` と `10e6` で：`--slots A`，`B`，`AB`，`AB --host` | あり | 各 session の最初に何も予約しない capture で channel ごとの静かな電力（`idle`）を取る．capture は `at` の 20 ms 前から（発行の `at` − 5 ms より前）．各 trial の `first` と `second`（Stop と零の再生の後の時刻つき repeat．#142 の RF での確認）の各 channel が `class` ok：最初の 5 ms が `idle` + 3 dB 以下（`loud_baseline` でない），`idle` + 10 dB を 8 sample 続けて超える最初の sample が `at` 以後（`early` でない），onset がある（`missing` でない）．`onset_samples` は同じ slot・rate の `--host` の値（host radio の path delay）と ±2 sample 以内．`AB` の channel 差 `onset[1] − onset[0]` を `AB --host`（host radio）の差と比べる（差は記録して owner が読む．板の違う path delay が入るので絶対値は判定しない）．`idle_db` と `baseline_db` は記録．tone は 1 GHz から最大 500 kHz（rate/64 以下）．`--host` は `A` と `B` も流す（path delay の基準） | 30 |
| 8 | lease の mode の B7（late） | `replay_probe2 edge --case late --mode lease --rate R --trials 1 --rx-ant RX2` を R = 1e6，10e6，200e6 で **各 10 回，毎回別の process**（lease の STOP の後は #142 の状態が残り，同じ process の 2 回目以降は条件が違う．INFERRED：時刻つきの packet が落ちて event と onset が変わりうる） | あり | 各回 `VERDICT B7 INFO`，`rx_covered=1`，`radiated` が `inconclusive` でない．`onset_vs_play_issue_ms` を continuous（12-07：発行の 0.39〜0.49 ms 後）と比べて記録．STOP の未確認・starvation は FAIL（exit 1），受信が窓を覆わなければ INCONCLUSIVE（exit 1） | 10 |
| 9 | issue lead の 200 MS/s（1 port，12-08 で未掃引） | `replay_probe edge --case issue-lead --rates 200e6 --issue-lead-ms 0.5,1,2,5 --trials 10 --close-burst zero --zero-samples 8192` | あり | 5 ms で late 0，かつ各 trial の RF の分類が clean で受信が窓を覆う（`INCONCLUSIVE` でない）．小さい lead の late 数は記録 | 10 |

合計 約 130 分．各項目の前後に `loadcheck`．

## 3. 実行の形

```sh
set -o pipefail   # tee の前の失敗を落とさない
cd ~/local_work/Ez-SDRv4-bench; DAY=2026-12-14; D=~/.cache/ezsdr-bench/$DAY; export D
HWTREE=~/local_work/Ez-SDRv4-bench HWVOL=ezsdr-v4-cargo-target
loadcheck() { uptime; ps -eo pid,pcpu,etime,user,comm --sort=-pcpu | head -6; }
board1() { export EZSDR_UHD_ARGS=addr=192.168.40.36 BOARD=36; }
# hw は plan/phase8/bench.md「共通（両日）」の定義（EZSDR_ の変数を全部 container に渡す）
# #6, #7：Python client（host の venv）→ server は image の中
export EZSDR_BENCH_DIR=$D/py EZSDR_SERVER=$HWTREE/plan/phase8/tools/server-in-image.sh PYTHONDONTWRITEBYTECODE=1 PYTHONPATH=$HWTREE/python
mkdir -p $EZSDR_BENCH_DIR; T=~/local_work/Ez-SDRv4/plan/phase8c/tools/bench_8c3.py
(cd $EZSDR_BENCH_DIR && ~/.cache/ezsdr-venv/bin/python $T long --slots A --rate 200e6 --seconds 300) | tee -a $D/b8c3.long.jsonl
# #8, #9：probe．binary は 12-08 第 2 弾の replay_probe2（work/8c 0aba2bc1，sha256 5a6ba2e2…）を $D へ写して使う
cp ~/.cache/ezsdr-bench/2026-12-08-8c-probe2/replay_probe2 $D/
rp() { docker run --rm --network=host --user "$(id -u):$(id -g)" -v "$D:/out" ezsdr-v4-dev:uhd4.10 /out/replay_probe2 "$@" 2>&1 | tee -a $D/rp.$1.$2.log; }
for r in 1e6 10e6 200e6; do for i in $(seq 10); do rp edge --case late --mode lease --rate $r --trials 1 --rx-ant RX2 --args addr=192.168.40.36 --poll-ms 1 --attenuator-confirmed; done; done
rp edge --case issue-lead --rates 200e6 --issue-lead-ms 0.5,1,2,5 --trials 10 --close-burst zero --zero-samples 8192 --rx-ant RX2 --args addr=192.168.40.36 --poll-ms 1 --attenuator-confirmed
```

`bench_8c3.py` は Mock で流れを確かめた（`onset` の `AB` で両 channel の onset 45 sample＝Mock の path delay，class ok，`long` は Manifest まで）．実機では未確認．

**Astra（medium）の確認**（2026-12-14，`~/.cache/ezsdr-fixes/8c3/astra-brief-check.md`）：#1，#4，#5 と §1 は OK．反映した CHANGE：#2 は電波が出うる，#3 の lag を上げる流し直しは無効なので削除，#6 の判定を port ごとの Stop の end と event 名に，#7 の基準を静かな基準・発行より前からの capture・連続した検出・host の path delay との比較に，#8 は 1 回ずつ別 process，#9 は RF の分類と受信の覆いも，`pipefail`，probe の受信は `--rx-ant RX2`，Python の tone を 500 kHz 以下に．

## 4. 押したら落とす順

① #7 の 10 MS/s，② #8 の 200 MS/s，③ #6 の `A`（12-08 の probe で 300 s × 3 済み）．

## 5. 段 2 に回すもの（今日は測らない）

hardware test で slot B 単独・OBX＋UBX の 2 port を選べるようにして Stop の上限・issue lead・upload を 2 port で，Module での kill とケーブル抜き（`DEVICE_LOST` までの時間．RF の外部監視が要る：#2 に盤がない），零の再生の間の RF（LO の漏れ），送信の値の設定時間（OBX・UBX，owner 2026-12-10），RECLAIM_WAIT と poll の負荷，KL-49 の複数装置の喪失．
