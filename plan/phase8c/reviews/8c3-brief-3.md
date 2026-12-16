# 8c-3 段 2c の measurement brief（2026-12-17）

前の段：[8c3-brief.md](8c3-brief.md)，[8c3-brief-2.md](8c3-brief-2.md)，記録 [12-14](../../../bench/2026-12-14-8c3/README.md)・[12-15](../../../bench/2026-12-15-8c3/README.md)．今日：①Q10 の直し（`144548bc`，[記録](8c3-q10-dispositions.md)）を再生中の模擬の断ちで確かめる，②12-15 の後に Replay と送信の道を変えた `main`（#151，#153，#155，#156，#157，#158）の回帰．押したら IF TIME から落とす．

## 0. 構成

```
#1 OBX slot A TX/RX ─[30 dB]─ splitter ─┬─► #1 slot A RX2
                                        └─► #2 CBX slot A RX2（監視，1.25 GHz）
#1 UBX slot B TX/RX ─[30 dB]─► #1 slot B RX2
#1 10 GbE SFP1 → enp1s0f1np1（192.168.40.36）   #2 10 GbE → enp1s0f0np0（192.168.47.37）
```

- 配線は 12-15 のまま．送信は gain 0 dB，振幅 ≤ 0.5．監視する送信（#1）は 1.25 GHz（envelope 1249〜1251 MHz．CBX は 1 GHz に合わない），他は 1 GHz．
- build：`main` の先頭（前夜 2026-12-16 20:52 に `5f7ef711` で build，server の sha256 `e3a51c2546925f83…`．朝にもう一度比べる）を `~/local_work/Ez-SDRv4-bench`（detached）で，hardware test と `ezsdr-server --features uhd` を volume `ezsdr-v4-cargo-target` へ（§3）．client は同じ checkout の `python/`，script は `~/local_work/Ez-SDRv4/plan/phase8c/tools/bench_8c3.py` と `server-cut.sh`．
- **script の 1 行（前夜，orchestrator）**：`cut` の行は `ends`（Replay の `end` 行）を出すが，burst の記録と切り離された thread を出さない．`cmd_cut` の `print(json.dumps({...}))` に次を足す（section 名は 12-15 の Manifest で確かめた）：
  `"bursts": section(manifest, "ezsdr.radio.uhd.bursts"), "detached": [r.get("thread") for r in section(manifest, "ezsdr.radio.uhd.rejected") if "detached" in str(r.get("reason"))],`
- 監視：12-15 と同じ `replay_probe2 monitor`（2 MS/s，10 ms 窓，container `ezsdr-mon`）．RF の停止は 12-15 の `rfstop.py`（前夜に `plan/phase8c/tools/rfstop.py` へ移した．監視の窓が断ちの 3 s 後まで続かない回は `rf_stop_after_cut_s: null`）．監視が有効 = `MONSUM` があり，断ちの前に tone が静かな中央値 + 10 dB を超え，窓が途切れない．
- host は共有：各項目の前後に `loadcheck`．load1 ≥ 2 か他の project の重い process が見えたら止めて owner に伝える（他の process は止めない）．
- 記録：生の log は `~/.cache/ezsdr-bench/2026-12-17/`，残すものは `bench/2026-12-17-8c3/`．

## 1. 手順

| # | 区分 | 項目 | 道具 | TX | owner の手 | 期待と判定 | 分 |
|---|---|---|---|---|---|---|---|
| 0 | MUST | 開始の確認と送信なしの smoke | 両台の `uhd_usrp_probe`（#1 = OBX＋UBX，#2 slot A = CBX），`bench-host.sh` 両 NIC，`loadcheck`，`ezsdr-cut-net` を作る．`hw_8c_replay_{open_info,info_matches_the_vocabulary,open_stop,connect,free}` と `hw_8c2b_arm_stop_free`（slot A），`cut --cut drop --slots A --rate 1e6` × 1（受信のみ，server と macvlan の確認） | なし | なし | 全て `test result: ok. 1 passed`．`cut` は `DEVICE_LOST`（UR-29 の受信停止，断ちの +1.26 s 前後）．一つでも FAIL なら止めて調べる | 20 |
| | | **owner が att（splitter の道を含む）を確かめる** | | | 確認 | | |
| 1 | MUST | Q10 の確認：再生中の模擬の断ち | 監視の門（`long --slots A --rate 10e6 --seconds 5 --freq 1.25e9`，監視つき）の後，`cut --cut drop --tx --slots A --rate R --freq 1.25e9`，R = 1e6，10e6，200e6 × 5，各回監視つき | あり | なし | 有効な回 = 開いて再生を始め，断ちの後に `DEVICE_LOST` を出した回．除くのは開く前か arm で失敗した回（KL-60）だけで，開いて失った回は `ends`・`bursts` を欠けば必ず FAIL と数える．断ちの前の喪失，`tc` の失敗（`record.error`），Manifest なし，監視が無効の回は INCONCLUSIVE として数え，除く（有効が 5 に満たない rate は 7 回まで足す）．**全ての有効な回**で `ends` が port 0 の 1 行（`cause: lost`，`radiated: true`，`end_kind: expected` か全 port 確認済みの `observed`）かつ `bursts` が 1 行．`detached` に `uhd-tx-s0` がある回の数を記録し，0 回なら閉じの道を通っていないので組を流し直す．RF の停止は lease の想定（≤ 約 2.7 s）の内側で，12-15（1.79〜1.88 s）と並べる．`end` 行か記録がない有効な回が一つでもあれば FAIL：Manifest と stderr を残し，その場で直さない | 30 |
| 2a | MUST | 回帰：slot A（既定の layout） | 断ちの後の最初の開き直しとして `hw_8c2b_arm_stop_free`（KL-60 で落ちたら 1 回だけ流し直す），`hw_8c2b_upload_only`，`_repeat_stop_repeat`，`_stop_bound_sweep`，`_issue_lead`，`_two_port_aligned`（`hw_b7_session_loopback` は PN の peak 0.566 が振幅 ≤ 0.5 を超えるので外す：Astra） | あり | なし | 全て `ok. 1 passed`．`repeat_stop_repeat` は `VERDICT … PASS`（INCONCLUSIVE も落ちる）．2 port の場面の `SKIPPED` は数える（12-14：upload 3，issue lead 3，sweep 50）．`hw_b7` は TIME_ERROR・TX_UNDERFLOW 0 の `VERDICT` | 25 |
| 2b | MUST | 回帰：OBX＋UBX の 2 port | `EZSDR_REPLAY_SELECTOR` で 12-14 段 2a と同じ 5 本：`arm_stop_free`，`two_port_aligned`，`upload_only`，`issue_lead`，`stop_bound_sweep` | あり（slot B も） | なし | 全て PASS，`SKIPPED` 0（12-14：sweep 847 s） | 25 |
| 3 | IF TIME | Q10 の 2 port と抜線 | `cut --cut drop --tx --slots AB --rate 10e6 --freq 1.25e9` × 3（監視は slot A だけ見る），owner がいれば `--cut pull` × 2 | あり | 抜線は SFP1 を抜いて 10 s 以上，挿す | #1 と同じ判定で `ends` が port ごとに 1 行 | 20 |
| 4 | IF TIME | #151・#156 の送信の道（Module で TIME_ERROR を出して読む） | `hw_c7_late_start`（≤ 15 分の bound） | あり | att と PN の確認（test の注記） | 失敗なし（INCONCLUSIVE も落ちる）．resume の行が drop ごとに 1 つ | 15 |
| 5 | IF TIME | UR-17 の受信要求長 | `hw_ur17_receive_call_duration`（raw，390 625 S/s〜50 MS/s × 2 000・65 536 sample） | なし | なし | 値の記録（判定なし）．200 MS/s は rate の表を変える code が要るので今日はしない | 10 |

MUST の合計 約 100 分．#4 は修正の brief が「bench 不要」とした範囲を実機でも見る念押し（§4 の 3）．

**今日は測らないもの（既存の道具と理由）**
- 受信 start lead の 200 MS/s：**12-07 に済み**（`hw_s5_rx_start_lead`，7.5・10 ms で 100/100，[bench-results](../../phase8/bench-results.md) 12-07）．handoff §3 の行が古い（orchestrator が直す）．
- `overflow_restart_gap_ns` 140 ms：`hw_s4_overflow_gap`（受信のみ）で 11-16・12-07 に測り済み（静かな host で中央値 約 67 ms，最大 69 ms）．残るのは 41 §8 の owner の判断で，測り直しは要らない．
- `tx_in_flight_ns` 10 ms：`hw_b8_raw_in_flight_window`（raw）は 0.25 ms まで underflow 0（済み）．Stop を使う測定は新しい code → 今日はしない．
- RECLAIM_WAIT 500 ms：同じ process が喪失した装置を開き直すときだけ働き，`cut` は process ごと終わるので測る道具がない → 新しい code，今日はしない．
- poll の負荷と refill の余裕 100 µs：道具なし（間接：12-14 の 200 MS/s × 300 s × 3 で starvation 0）→ 今日はしない．
- Replay の in-flight の下限（`s + W − ACK` の余裕）：`stop_bound_sweep` は失敗のときだけ数を出す．bench は要らず，12-15 の `stopwin` の Manifest（`end_tick`，ACK，`action_log` の Stop の受付）から机で読める → 今日はしない．
- submit の遅れ（`EZSDR_REPLAY_SUBMIT_LAG_MS` 既定 5 ms）：直接測る道具なし．12-14 の `repeat_stop_repeat` −3 ms の場面が全 PASS なので 3 ms より短い（INFERRED）→ 今日はしない．

## 2. 実行の形

```sh
set -o pipefail; DAY=2026-12-17; D=~/.cache/ezsdr-bench/$DAY; mkdir -p $D/py; export D; T=~/local_work/Ez-SDRv4/plan/phase8c/tools
loadcheck() { uptime; ps -eo pid,pcpu,etime,user,comm --sort=-pcpu | head -6; }
# hw は plan/phase8/bench.md:2761 の定義（EZSDR_ の変数を全部 container に渡す．HWTREE=~/local_work/Ez-SDRv4-bench HWVOL=ezsdr-v4-cargo-target）
export EZSDR_UHD_ARGS=addr=192.168.40.36 BOARD=36
for t in hw_8c_replay_open_info hw_8c_replay_info_matches_the_vocabulary hw_8c_replay_open_stop hw_8c_replay_connect hw_8c_replay_free hw_8c2b_arm_stop_free; do hw $t; done   # #0
docker network create -d macvlan --subnet 192.168.40.0/24 --ip-range 192.168.40.48/29 -o parent=enp1s0f1np1 -o com.docker.network.driver.mtu=9000 ezsdr-cut-net
# Python の env は subshell の中だけ（hw に EZSDR_SERVER などを渡さない）
py() { (export EZSDR_BENCH_DIR=$D/py PYTHONDONTWRITEBYTECODE=1 PYTHONPATH=$HOME/local_work/Ez-SDRv4-bench/python EZSDR_SERVER=${SRV:-$T/server-cut.sh}; cd $D/py && timeout 200 ~/.cache/ezsdr-venv/bin/python $T/bench_8c3.py "$@"); }
mon() { docker run -d --rm --name ezsdr-mon --network=host --user "$(id -u):$(id -g)" -v "$D:/out" ezsdr-v4-dev:uhd4.10 sh -c "/out/replay_probe2 monitor --args addr=192.168.47.37 --freq 1.25e9 --rx-rate 2e6 --window-ms 10 --rx-ant RX2 --seconds $1 > /out/mon.$2.log 2>&1" > /dev/null; sleep 6; }
monwait() { while docker ps --format '{{.Names}}' | grep -qx ezsdr-mon; do sleep 1; done; }
py cut --cut drop --slots A --rate 1e6 > $D/cut.rx.json 2> $D/cut.rx.err; sleep 10                                     # #0（受信のみ）
# ---- owner の att の確認の後 ----
mon 20 gate; SRV=$HOME/local_work/Ez-SDRv4-bench/plan/phase8/tools/server-in-image.sh py long --slots A --rate 10e6 --seconds 5 --freq 1.25e9 > $D/gate.json; monwait   # 監視の門
for R in 1e6 10e6 200e6; do for i in 1 2 3 4 5; do uptime >> $D/load.txt; mon 90 drop-$R-$i                                    # #1
  py cut --cut drop --tx --slots A --rate $R --freq 1.25e9 > $D/cut.drop-$R-$i.json 2>> $D/cut.drop-$R-$i.err; monwait
  python3 $T/rfstop.py $D/mon.drop-$R-$i.log "$(cat $D/cut.drop-$R-$i.json)" >> $D/rfstop.drop.jsonl; sleep 10
done; done
for t in hw_8c2b_arm_stop_free hw_8c2b_upload_only hw_8c2b_repeat_stop_repeat hw_8c2b_stop_bound_sweep hw_8c2b_issue_lead hw_8c2b_two_port_aligned; do loadcheck >> $D/load.txt; hw $t; done   # #2a
export EZSDR_REPLAY_SELECTOR='{"rx":["0:A:obx:0","0:B:ubx:0"],"tx":["0:A:obx:0","0:B:ubx:0"]}' BOARD=AB                     # #2b
for t in hw_8c2b_arm_stop_free hw_8c2b_two_port_aligned hw_8c2b_upload_only hw_8c2b_issue_lead hw_8c2b_stop_bound_sweep; do loadcheck >> $D/load.txt; hw $t; done; unset EZSDR_REPLAY_SELECTOR
docker network rm ezsdr-cut-net   # #3 の後，終わりに
```

## 3. 前夜の build と smoke（送信なし，orchestrator）

```sh
cd ~/local_work/Ez-SDRv4-bench && git checkout -q --detach "$(git -C ~/local_work/Ez-SDRv4 rev-parse main)" && git status --short   # 空であること
find . -path ./.git -prune -o -type f -exec touch {} +    # volume は別の tree の build を持つ：mtime を新しく（bench.md:1914）
B() { docker run --rm --user "$(id -u):$(id -g)" --tmpfs /tmp:rw,size=4g -v "$PWD:/work" -v ezsdr-v4-cargo-target:/cargo-target -w /work -e CARGO_HOME=/cargo-target/.cargo-home ezsdr-v4-dev:uhd4.10 "$@"; }
B cargo test -q --release -p ezsdr-radio-uhd --features uhd --test hardware --no-run
B cargo build -q --release -p ezsdr-server --features uhd    # /cargo-target/release/ezsdr-server（server-in-image.sh と server-cut.sh が使う）
D=~/.cache/ezsdr-bench/2026-12-17; mkdir -p $D/py; cp ~/.cache/ezsdr-bench/2026-12-15/replay_probe2 $D/   # rfstop.py: plan/phase8c/tools/rfstop.py
for a in 192.168.40.36 192.168.47.37; do docker run --rm --network=host ezsdr-v4-dev:uhd4.10 uhd_usrp_probe --args addr=$a > $D/probe-$a.log 2>&1; done
plan/phase8/tools/bench-host.sh --nic enp1s0f1np1 --subnet 40; plan/phase8/tools/bench-host.sh --nic enp1s0f0np0 --subnet 47; uptime
```

## 4. INFERRED と前提

1. Q10 の直しは FakeDevice の test で確かめただけ．12-15 の模擬の断ちでは有効 13 回のうち 12 回で `uhd-tx-s0` が切り離された（Manifest の `rejected` で数えた）（同じ割合で起きるとは限らない．0 回なら組を流し直す）．
2. 断ちの後の開き直しの不安定（KL-60：arm の失敗，途中の喪失，libuhd の segfault）は直っていない．除いた回の数を記録する．
3. #156 の時刻の読み（`point_root_tick`）は両方の domain を受ける（i156 brief で VERIFIED），#157 は複数装置の open の喪失の道だけ，#158 の link の保持はどの hardware test も見ない．これらの brief は「bench 不要」とした．#2 の回帰は Replay の道全体の確認で，個々の修正を実機で狙うものではない．#155（接続時の装置時刻の範囲）は直前の Run の後の時刻でも内側（2^62 tick は 200 MHz で約 730 年）．
4. `rfstop.py` の RF の停止の分解能は約 33 ms（2 MS/s の束），監視の時刻と host の時刻の差は見ていない．各 `hw` の所要は 12-14 の log から（sweep 11〜14 分），`hw_ur17` の時間は見積り．
5. 前夜の確認（Astra medium，2026-12-16，FAIL）の扱い：B7 の振幅 → #2a から外した；KL-60 で除く範囲 → 開く前・arm の失敗だけ，断ちの前の喪失・`tc` の失敗・監視の不足は INCONCLUSIVE；`rfstop.py` が窓のない回を 0.0 と読む → `null` に直し，監視を 90 s に；`$D/rfstop.py` → `$T/rfstop.py`．採らなかった指摘：送信ごとの att 確認（owner の決まり 2026-12-10：配線ごと・日ごとに 1 回，[bench-env.md](../../maintenance/bench-env.md)）．server の版は前夜の `git rev-parse` と `sha256sum` を記録し，朝にもう一度比べる．
