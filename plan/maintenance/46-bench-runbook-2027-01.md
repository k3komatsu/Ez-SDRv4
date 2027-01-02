# 公開前の bench の当日の手順（1 枚）

[45-bench-2027-01](45-bench-2027-01.md) の項目を，当日に上から貼って流す形にしたもの．**合否と理由は 45 が正**で，ここは command だけ．番号は 45 §2 の項目．
2027-01-02 に実機なしで確かめたこと：`hardware` の試験と server が UHD 4.10 の container で build できる．`bench_v40.py` の 9 通りは `--mock` で PASS．**実機で流した command はまだ 1 つもない**．

**1 つの枠ずつ貼り，結果を読んでから次の枠へ進む．** page 全体を一度に貼らない．

## 0. 送信の前の確認（owner が見る．配線ごと，日ごと）

送信する command は `tx` で始まる（LO だけが動くものも含む）．次が全部済んだら，`touch "$D/att.W1"`（W2，W3 も同じ）で印を付ける．**印が無い配線では `tx` は流さずに断る**．配線を触ったら `rm` して見直す．

- [ ] 配線が下の図のとおり．アンテナは付いていない
- [ ] TX/RX と RX2 の間に **30 dB 以上**の減衰器がある．W2 は枝ごとに 30 dB と，合成器の後に 30 dB
- [ ] 1 日目：#1 slot B の TX/RX は 50 Ω で終端
- [ ] W2 だけ：**#2 の CBX から 1.25 GHz で送信する**ことを了解した
- [ ] 送信 gain は 0 dB，振幅は 0.5 以下のまま（道具の既定）．**聞こえなくても上げない**
- [ ] `hw_c7_starved` の前（流し直すときも）：減衰器と，波形が **QPSK の PN，peak 0.495，1 と 10 MS/s，1 GHz** であることを了解した
- [ ] `EZSDR_TX2_ATTENUATOR_CONFIRMED=1` は `export` せず，その 1 行の頭にだけ付ける

| 状態 | 配線 |
|---|---|
| W1（1 日目） | #1 slot A TX/RX → 30 dB → #1 slot A RX2 |
| W2（2 日目） | #1・#2 の slot A TX/RX → それぞれ 30 dB → 合成器 → 30 dB → 分配器 → 両方の slot A RX2．10 MHz と PPS は OctoClock から両台へ |
| W3（2 日目の最後） | W1 に戻し，#1 の SFP0 を 1 GbE で `enp1s0f2np2` へ |

## 1. 朝の準備（両日．送信なし）

USRP の電源を入れ，cable をつないでから．**`--apply` は root が要る**ので owner が流す（再起動で設定が消える．2027-01-02 の点検では，ほとんどが未設定だった）．`missing:` が出ず，`ready` が出るまで先へ進まない．

```bash
cd ~/local_work/Ez-SDRv4-bench
sudo plan/phase8/tools/bench-host.sh --nic enp1s0f1np1 --subnet 40 --apply && echo ready    # #1
```

2 日目はこれも：

```bash
sudo plan/phase8/tools/bench-host.sh --nic enp1s0f0np0 --subnet 47 --apply && echo ready    # #2
```

次を，その日の**新しい bash** に 1 回貼る．log は全部 `$D` の下に残り，流し直しは番号が付く（上書きしない）．

```bash
cd ~/local_work/Ez-SDRv4-bench && git fetch -q && git checkout -q --detach origin/main && git status --short && git log --oneline -1
for v in $(compgen -e EZSDR_); do unset "$v"; done          # 前の日の確認や設定を持ち込まない
B=$PWD; D=~/.cache/ezsdr-bench/$(date +%F); mkdir -p "$D"; PY=~/.cache/ezsdr-venv/bin/python; W=W1
export PYTHONPATH=$B/python PYTHONDONTWRITEBYTECODE=1 EZSDR_SERVER=$B/plan/phase8/tools/server-in-image.sh
A1=addr=192.168.40.36; A2=addr=192.168.47.37
MIXED='{"rx":["0:A:obx:0","0:B:ubx:0"],"tx":["0:A:obx:0"],"link_gbps":[10]}'      # #1 の 2 枚の盤．Replay の試験は 2 channel 要る
board1() { export EZSDR_UHD_ARGS=$A1 BOARD=36; unset EZSDR_UHD_ARGS1 EZSDR_UHD_TOPOLOGY; }
board2() { export EZSDR_UHD_ARGS=$A2 BOARD=37; unset EZSDR_UHD_ARGS1 EZSDR_UHD_TOPOLOGY; }
both()   { export EZSDR_UHD_ARGS=$A2 EZSDR_UHD_ARGS1=$A1 EZSDR_UHD_TOPOLOGY=distributor BOARD=37+36; }   # CBX が 1 台目．逆だと必ず落ちる
DEAD='Control operation timed out waiting for space|Reference Clock PLL failed to lock|EZSDR-INFRA|did not join within 1 s|UR-7 retry 3'
ready() { # 止める条件が出た後は何も流さない．他の人の計算が重ければ知らせる
  [[ ! -e $D/STOP ]] || { echo "止まっている（§4）：$(cat "$D/STOP")"; return 1; }
  awk '$1 >= 2 { print "load " $1 "：自分の直前の測定のせいでなければ待つ（他の人の計算は止めない）" }' /proc/loadavg
}
judge() { # $1 = log，$2 = 終了 status
  if [[ -f $1 ]] && grep -Eq "$DEAD" "$1"; then grep -Em1 "$DEAD" "$1" >"$D/STOP"; echo "**STOP** §4 の電源の手順へ：$(cat "$D/STOP")"; return 1; fi
  if (($2 == 0)); then echo "ok      $1"; else echo "**NG**  $1"; fi; return "$2"
}
tx() { [[ -e $D/att.$W ]] || { echo "送信しない：$W の確認の印 $D/att.$W が無い（§0）"; return 1; }; "$@"; }
indocker() { docker run --rm --init --network=host --cap-add=SYS_NICE --ulimit rtprio=99 --user "$(id -u):$(id -g)" --tmpfs /tmp:rw,size=4g \
  -v "$B:/work" -v ezsdr-v4-cargo-target:/cargo-target -w /work -e CARGO_HOME=/cargo-target/.cargo-home \
  $(compgen -e EZSDR_ | grep -v '^EZSDR_SERVER$' | sed 's/^/-e /') ezsdr-v4-dev:uhd4.10 "$@"; }
hw() { # $1 = 試験名．EZSDR_* は全部 container に渡る．最後の log は $LOG
  ready || return 1; local n=1 s=0; LOG=$D/$1.$BOARD.log
  while [[ -e $LOG ]]; do n=$((n + 1)); LOG=$D/$1.$BOARD.$n.log; done
  indocker cargo test -q --release -p ezsdr-radio-uhd --features uhd --test hardware "$1" -- --exact --ignored --nocapture --test-threads=1 >"$LOG" 2>&1 || s=$?
  grep -h 'VERDICT\|test result\|panicked\|SKIPPED\|skipped\|RXREPLAY\|^B5 \|S4 decision\|UR-17\|B8 in-flight\|LOLOCK\|THROUGHPUT\|LOSTREPLY\|N168[: ]' "$LOG" | tail -40 | cut -c1-400
  ((s)) || grep -q '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$LOG" || s=1
  judge "$LOG" "$s"
}
py() { # $1 = 記録の名前，残り = script（$B から）と引数．例（python/examples）には #1 の profile を渡す
  ready || return 1; local name=$1 script=$2 n=1 s=0 d; shift 2; [[ $script == /* ]] || script=$B/$script; d=$D/$name; while [[ -e $d ]]; do n=$((n + 1)); d=$D/$name.$n; done
  mkdir -p "$d/capture" || return 1; LOG=$d/out.log
  ( cd "$d" || exit; export EZSDR_BENCH_DIR=$d
    if [[ $script == */examples/* ]]; then "$PY" "$B/plan/phase8/tools/bench_profile.py" --device $A1:obx --dir "$d/capture" >profile.json || exit; export EZSDR_PROFILE=$d/profile.json; fi
    set -o pipefail; "$PY" "$script" "$@" 2>&1 | tee "$LOG" ) || s=$?
  judge "$LOG" "$s"
}
v40() { py "v40-$1" plan/phase8/tools/bench_v40.py "$@"; }
thr() { # 項目 8．前後の byte 数を log の隣に残し，頼んだ cell が全部 PASS のときだけ成功
  ready || return 1; local s=0 c cells=('Rx 100000000' 'Rx 200000000'); [[ ${EZSDR_TX2_ATTENUATOR_CONFIRMED:-0} != 1 ]] || cells+=('Tx 100000000')
  grep . /sys/class/net/{enp1s0f0np0,enp1s0f1np1}/statistics/{rx,tx}_bytes >"$D/nic.before"
  hw hw_two_device_throughput || s=1
  grep . /sys/class/net/{enp1s0f0np0,enp1s0f1np1}/statistics/{rx,tx}_bytes >"$D/nic.after"
  paste -d: "$D/nic.before" "$D/nic.after" | awk -F: '{ printf "%s %.3f GB\n", $1, ($4 - $2) / 1e9 }' | tee "$LOG.nic"
  for c in "${cells[@]}"; do grep -q "VERDICT throughput $c PASS" "$LOG" || { echo "PASS が無い：$c"; s=1; }; done; return $s
}
probe() { # $1 = address，$2 = log の名前
  local p=$D/probe.$2.$(date +%H%M%S).log; if indocker uhd_usrp_probe --args "$1" >"$p" 2>&1; then grep -i 'serial\|frame size\|FPGA Version\|ID:' "$p"; else echo "**NG**  $p"; return 1; fi
}
( while sleep 60; do echo "$(date +%T) $(cat /proc/loadavg)"; done >>"$D/load.log" ) & LOADPID=$!
board1; uptime; ps -eo pid,pcpu,etime,user,comm --sort=-pcpu | head -6        # 他の人の計算で埋まっていたら始めない
```

```bash
indocker cargo test --release -p ezsdr-radio-uhd --features uhd --test hardware --no-run && indocker cargo build --release -p ezsdr-server --features uhd && echo built
probe $A1 36      # serial 347D545，OBX（A）と UBX（B）
```

## 2. 1 日目（W1，#1 だけ）

### 2.1 受信だけ（減衰器の確認の前でよい）

```bash
hw hw_b5_overflow                                                   # 6
grep -c 'B5 RX_OVERFLOW' "$LOG"; grep -c 'ended the device' "$LOG"   # 1 以上と 0（2 つ目は `DEVICE_LOST`．後の stall が通ると試験は合格になる）．途中の stall の panic が「no overflow」以外なら読む
EZSDR_RATE=200e6 py gaps python/examples/gaps.py                    # 6．`CaptureGap` と `the next capture: … whole` が出る．`no gap` なら判定なし
```

```bash
hw hw_168_start_behind_a_cancelled_one                              # 13
grep -c 'VERDICT n168' "$LOG"; grep 'N168 ' "$LOG"                  # 300 であること（150 なら slot B が開けていない＝やり直し）
v40 cancel --device $A1:obx                                         # 13
v40 cancel --device $A1:obx --rx-replay                             # 13
EZSDR_REPLAY_SELECTOR=$MIXED hw hw_8c_rx_replay_module              # 13（#181）
```

13 の **(i) の失敗は公開を止める．(ii) の失敗は KL-75 のままにするだけ**．(ii) が全部通ったら，KL-75 を外すか owner に聞く．

### 2.2 送信あり：§0 を owner が確認し，`touch "$D/att.W1"` してから

```bash
tx hw hw_lo_lock_time                                               # 1．LO だけ．lock_us の最大 > 50 ms なら owner へ
grep 'LOLOCK Rx 0' "$LOG"                                           # この行の slowest_hz を次の F2 に
```

```bash
F2=5.8e9                                                            # ← 上の slowest_hz に書き換える
v40 retune --device $A1:obx --freq 2.3e9 --freq2 $F2                # 4．送信なし
```

```bash
tx py onset-1M  plan/phase8c/tools/bench_8c3.py onset --host --slots A --rate 1e6  --trials 10     # 3．判定は出ない．45 の 3 と照らす
tx py onset-10M plan/phase8c/tools/bench_8c3.py onset --host --slots A --rate 10e6 --trials 10     # 3
tx v40 stop --device $A1:obx                                        # 2
EZSDR_REPLAY_SELECTOR=$MIXED tx hw hw_8c_replay_lost_reply          # 5．port は最長 約 1 s 鳴り続ける（INFERRED）．減衰器は終わるまで外さない
```

```bash
tx py sched     python/examples/scheduled_run.py                    # 7．2 つ目の capture が弱い（dB が正）
tx v40 late --device $A1:obx                                        # 7
tx py r-onset   plan/phase8c/tools/bench_8c3.py onset   --slots A --rate 1e6 --trials 10           # 7
tx py r-stopwin plan/phase8c/tools/bench_8c3.py stopwin --slots A --rate 1e6                       # 7．ACK が confirmed_until まで
tx py r-long    plan/phase8c/tools/bench_8c3.py long    --slots A --rate 1e6 --seconds 60          # 7．拒否・TIME_ERROR 0
```

`bench_8c3.py` は悪い結果でも `ok` になる．次が何も出さないことを見る：

```bash
grep -HE '"missing"|"early"|loud_baseline|"error":|"clipped": true|COMMAND_REJECTED|TIME_ERROR|TX_UNDERFLOW|DEVICE_LOST' "$D"/onset-*/out.log "$D"/r-*/out.log
```

```bash
tx v40 clip --device $A1:obx --rx-gain 30                           # 6．INCONCLUSIVE でも送信 gain は上げない
tx hw hw_b8_raw_in_flight_window                                    # 値の見直し
tx hw hw_ur17_receive_call_duration                                 # 値の見直し．測るのは受信だけだが，後始末が両 slot の送信の LO を 1 GHz に合わせる
```

```bash
tx hw hw_c7_starved                                                 # 計画 32．PN の確認（§0）をもう一度してから．最長 15 分
EZSDR_S4_BLOCK_LEN=65536 hw hw_s4_overflow_gap                      # 値の見直し．受信だけ．約 30 分（過去の見積り）．合否でなく `S4 decision` の行を読む
```

`MIGRATING_FROM_V3.md` の設定例が #1 でつながるか．盤と周波数だけを手元のものに変え，**波形は送らない**（送信の LO は 1 GHz に合う．slot B は終端のまま）：

```bash
cat >"$D/migrate.py" <<'PY'
import json, os, re, sys
import ezsdr
text = open(sys.argv[1], encoding="utf-8").read()
profile = json.loads(next(b for b in re.findall(r"```json\n(.*?)```", text, re.S) if "lf_tx" in b))
radio = profile["bindings"]["radio"]["selector"]
radio.update(args=[sys.argv[2]], tx=["0:A:obx:0#TX_A", "0:B:ubx:0#TX_LO"], rx=["0:A:obx:0#RX_A"])
profile["bindings"]["rec"]["selector"]["dir"] = os.path.join(os.environ["EZSDR_BENCH_DIR"], "capture")
profile["environment"]["radio.rf_envelope"]["allowed_bands"] = [{"lo_hz": 0.9e9, "hi_hz": 1.1e9}]
stream = lambda name, **more: ezsdr.Stream(name, sample_rate=200e6, frequency={name: 1e9}, **more)
with ezsdr.connect(profile, tx={n: stream(n, gain={n: 0}) for n in ("TX_A", "TX_LO")}, rx={"RX_A": stream("RX_A")}):
    print("VERDICT migrate PASS")
PY
tx py migrate "$D/migrate.py" "$B/MIGRATING_FROM_V3.md" $A1
```

## 3. 2 日目

### 3.1 W2，受信だけ

§1 を新しい bash でもう一度（#2 の NIC も）．それから：

```bash
W=W2; probe $A2 37      # serial 347D541，CBX（A）
both
hw hw_bundle_receive_two_devices                                    # 9
hw hw_time_set_one_device_with_an_external_pps                      # 9（D2）
hw hw_two_device_own_errors                                         # 9
```

D2 の合格が示すのは，**#1 が外から来た PPS（この配線では OctoClock）で時刻を合わせられること**だけ．#2 の REF・PPS 出力，daisy chain，2 台の揃いは示さない（2 台の揃いは 9 の 1 つ目と 10 で見る）．

```bash
EZSDR_TX2_ATTENUATOR_CONFIRMED=0 thr                                # 8．受信 100+100，200+200
```

1 台の受信は 15 s ずつなら 300 M sample/s × 15 s × 4 byte = **約 18 GB**（header の分だけ多い）．送信は 100 MS/s で約 6 GB．

### 3.2 W2，送信あり：§0 を owner が確認し（CBX の送信と 1.25 GHz も），`touch "$D/att.W2"` してから

```bash
board2; tx hw hw_lo_lock_time                                       # 1 の #2．LO だけ
```

```bash
TWO="--device $A1:obx --device $A2:cbx --freq 1.25e9 --rx-gain 20"
tx v40 two $TWO                                                     # 10．FAIL でも lags を残す．cable と盤の遅れを引くまで同期の失敗とは言わない
tx v40 two $TWO --tx-replay                                         # 11
tx v40 two $TWO --rx-replay                                         # 11
```

```bash
both; EZSDR_TX2_ATTENUATOR_CONFIRMED=1 tx thr && EZSDR_TX2_ATTENUATOR_CONFIRMED=1 EZSDR_THROUGHPUT_SECS=60 tx thr      # 8．3 cell とも 15 s が合ったときだけ 60 s
```

### 3.3 W3（配線を変えたので，marker の前に owner がもう一度確認）

```bash
sudo plan/phase8/tools/bench-host.sh --nic enp1s0f2np2 --subnet 10 --apply && echo ready
cat /sys/class/net/enp1s0f2np2/speed; ping -c 2 192.168.10.36       # 1000 と返事 2 つ
probe addr=192.168.10.36 36-1g
```

`carrier` だけが `missing:` なら，port の再起動の途中かもしれないので，数秒待って `--apply` なしで見直す．`bench-host.sh` は 1 GbE の port も MTU 9000 にする．前の 1 GbE の bench（2026-12-08）はこの script を使っておらず，**この組は試していない**．probe が通らなければ `sudo ip link set dev enp1s0f2np2 mtu 1500` にしてもう一度．

```bash
W=W3; board1; export EZSDR_UHD_ARGS=addr=192.168.10.36 BOARD=36-1g; MIXED1=${MIXED/\[10\]/[1]}
EZSDR_REPLAY_SELECTOR=$MIXED1 hw hw_8c_rx_replay_module             # 12
```

owner の確認と `touch "$D/att.W3"` の後：

```bash
EZSDR_REPLAY_SELECTOR=$MIXED1 EZSDR_MARKER_MIN_DECIMATION=10 tx hw hw_8c_rx_replay_marker      # 12
```

## 4. 止めるとき，終わるとき

- **`**STOP**` が出たら**（command buffer の timeout，PLL，`EZSDR-INFRA`，join，UR-7 の打ち切り）：流し直さない．log はそのまま残す．減衰器は外さない．owner がその USRP の電源を入れ直し，`probe $A1 36`（#2 は `probe $A2 37`）を通してから `rm "$D/STOP"`．
- **`**NG**` だけのとき**：その場で直さない．log を読み，同じ command をもう 1 回だけ流して，次の項目へ進む．直しは，再現する FakeDevice の試験を先に書いてから．
- **送信を止めたいとき**：Ctrl-C．次に `docker ps` で自分の `ezsdr-v4-dev:uhd4.10` の container を見て，残っていれば `docker stop <名前>`．**container が消えたことは，電波が止まった証拠ではない**．確かでなければ USRP の電源を切る．減衰器はそれまで外さない．
- **終わり**：`kill $LOADPID`．`$D` を `bench/<日付>-release/` にまとめる．`INCONCLUSIVE`・`no gap`・飛ばした cell は合格に数えない．
- **owner に持っていくもの**：1 の lock の最大，13 の (i) と (ii)，8 の 200+200 の結果，値の見直しの 3 つ（`hw_b8_raw_in_flight_window`，`hw_s4_overflow_gap` の 65536 block，`hw_ur17_receive_call_duration`）．
