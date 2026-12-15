# 8c-3 段 2b の measurement brief（2026-12-15）

前の段：[8c3-brief.md](8c3-brief.md)，記録 [bench/2026-12-14-8c3](../../../bench/2026-12-14-8c3/README.md)．今日：Module を通した通信断（実機の抜線と模擬），kill，零の再生の間の RF，送信の値の設定時間．owner の決定（2026-12-15）：#2 の slot A に CBX を入れて RF の外部監視に使う．CBX は 1.2〜6 GHz なので，**監視する送信だけ 1.25 GHz**（envelope 1249〜1251 MHz），他は 1 GHz．gain の上限は 0 dB のまま（gain の設定時間は測らない）．

## 0. 構成

```
#1 OBX slot A TX/RX ─[30 dB]─ splitter ─┬─► #1 slot A RX2
                                        └─► #2 CBX slot A RX2
#1 UBX slot B TX/RX ─[30 dB]─► #1 slot B RX2
#1 10 GbE SFP1 → enp1s0f1np1（192.168.40.36）   #2 10 GbE → enp1s0f0np0（192.168.47.37）
```

- build：`work/8c3` は使わない（今日は Python と probe だけ）．server は `main` `398755a3` の `ezsdr-server --features uhd`（volume `ezsdr-v4-cargo-target`，12-14 に build）．client は `~/local_work/Ez-SDRv4-bench/python`（`work/8c3`：`python/` は `main` と同じ）．
- script：`plan/phase8c/tools/bench_8c3.py`（`cut`，`stopwin`，`config` を今日足した．Mock で `stopwin`・`config` の流れだけ確かめた．`cut` は 12-14 の `rx_cut.py` を移したもの）と `server-cut.sh`（server を macvlan `ezsdr-cut-net` の namespace で，`192.168.40.50`）．
- 監視：`replay_probe2 monitor --args addr=192.168.47.37 --freq 1.25e9 --rx-rate 2e6 --window-ms 10 --rx-ant RX2 --seconds S`（12-08 step 4 と同じ形．`MON epoch_ms= dbfs=`．2 MS/s：200 MS/s の tone は +488 kHz で 1 MS/s の Nyquist に近い）．container 名 `ezsdr-mon`．監視の各 run は測る run より先に始め，後に終える（抜線は owner を待つので，その run は監視を長く取り，終わったら `docker stop ezsdr-mon`）．監視が有効 = `MONSUM` があり，断ちの前に tone が「送信前の静かな中央値 + 10 dB」を超え，窓が途切れない．RF の停止 = 断ちの後でその閾値を超えた最後の窓の終わり．`MON epoch_ms` は最大 65 536 sample の束の処理時刻なので，分解能は約 33 ms（2 MS/s）．
- 送信の門：owner の att の確認（splitter の道を含む）と，#0 で監視が tone を見えること（`stopwin` は使わず，#2 の前に 10 MS/s の repeat を 5 s，監視で確かめる）．
- 記録：生の log は `~/.cache/ezsdr-bench/2026-12-15/`，残すものは `bench/2026-12-15-8c3/`．

## 1. 手順

| # | 項目 | 道具 | TX | 期待と判定 | 分 |
|---|---|---|---|---|---|
| 0 | 開始の確認 | 両台の `uhd_usrp_probe`（#2 slot A = CBX），`bench-host.sh` 両 NIC，`loadcheck`，`docker network create … ezsdr-cut-net` | なし | 盤と NIC が §0 のとおり | 15 |
| 1 | 抜線と模擬の比べ（受信のみ） | `cut --cut pull --slots A --rate 1e6` × 2（owner が抜いて 10 s 以上抜いたままにし，挿す．抜く前に carrier があることを script が確かめ，抜けた時刻と挿した時刻を carrier で記録），`cut --cut drop` × 3 | なし | 抜線と模擬で `DEVICE_LOST` の理由（12-14 の模擬：UR-29 の受信停止）と時間（模擬：断ちの +1.43〜1.45 s）が同じ形，終了処理の表示（`x300 fw communication failure`）が同じ，abort の有無を記録．run の間は 10 s 空ける（12-14：断ちの直後の開き直しが 1/4 で arm に失敗） | 20 |
| | **owner が att（splitter の道を含む）を確かめる** | | | | |
| 2 | 再生中の抜線 | 監視を始めて `cut --cut pull --tx --slots A --rate 10e6 --freq 1.25e9` × 2 | あり | `DEVICE_LOST`（時間と理由），`end` 行（喪失のとき：全 port の停止が確かめられていなければ最後に発行した命令の想定の終わり，owner 2026-12-10 Q10），RF の停止 ≤ 断ちの約 2.7 s 後（lease の命令は 2/3〜4/3 s，最大 2 つ．INFERRED） | 15 |
| 3 | 再生中の模擬の断ち | 監視つきで `cut --cut drop --tx --slots A --rate R --freq 1.25e9`，R = 1e6，10e6，200e6 × 5 | あり | #2 と同じ判定．抜線（#2）と同じ形なら，以後の断ちの繰り返しは模擬でよい | 25 |
| 4 | 零の再生の間の RF | `stopwin --slots A` と `--slots B`，`--rate 1e6` と `10e6`，`--trials 10`（1 GHz，自分の loopback） | あり | 零の再生 = その channel の `end_tick` の後の最初の Replay `BurstAck` から 8192 sample 前まで（loopback の遅れ 41 sample を足す）．`zero_db`（零の再生）・`gap_db`（波形の終わりから零の再生まで）・`after_db`（ACK の後）を `idle_db` と `wave_db` と並べて記録．`end` 行の数が trial × port でなければ `stopwin_error`．power の列を npz に残す．判定はしない（測っていない量．owner が読む）．`end` 行が trial ごとに揃わなければ `error` | 20 |
| 5 | 送信の値の設定時間 | `config --slots A` と `--slots B`，`--rate 1e6` と `10e6`，`--trials 10` | あり | `receipt_to_upload_ms` の `change`（周波数を ±0.5 MHz 変える予約）と `none` の差が設定時間．両方の分布を記録し，owner が `radio.perf` の宣言値を採る（2026-12-10 の決定） | 20 |
| 6 | kill | 監視つきで `cut --cut kill --tx --slots A --rate 10e6 --freq 1.25e9` × 3 | あり | RF の停止 ≤ kill の約 2.7 s 後（12-08 の probe の lease：1.68 s）．`docker kill` の失敗はその場で止める．Manifest は書かれない．最後の kill の後にも，次の run（`stopwin --trials 1`）が開けること | 15 |

合計 約 130 分．押したら落とす順：① #3 の 200 MS/s，② #4 の 10 MS/s，③ #6．

## 2. 実行の形

```sh
set -o pipefail; DAY=2026-12-15; D=~/.cache/ezsdr-bench/$DAY; mkdir -p $D/py; T=~/local_work/Ez-SDRv4/plan/phase8c/tools
docker network create -d macvlan --subnet 192.168.40.0/24 --ip-range 192.168.40.48/29 -o parent=enp1s0f1np1 -o com.docker.network.driver.mtu=9000 ezsdr-cut-net
export EZSDR_BENCH_DIR=$D/py PYTHONDONTWRITEBYTECODE=1 PYTHONPATH=$HOME/local_work/Ez-SDRv4-bench/python
PY=~/.cache/ezsdr-venv/bin/python
cutrun() { (cd $D/py && EZSDR_SERVER=$T/server-cut.sh $PY $T/bench_8c3.py cut "$@") >> $D/cut.jsonl 2>> $D/cut.err; sleep 10; }
mon() { docker run --rm --name ezsdr-mon --network=host --user "$(id -u):$(id -g)" -v "$D:/out" ezsdr-v4-dev:uhd4.10 /out/replay_probe2 monitor --args addr=192.168.47.37 --freq 1.25e9 --rx-rate 2e6 --window-ms 10 --rx-ant RX2 --seconds $1 >> $D/mon.$2.log 2>&1; }
# 例：#3 の 1 回
mon 45 drop-1e6-1 & M=$!; sleep 6; cutrun --cut drop --tx --slots A --rate 1e6 --freq 1.25e9; wait $M
# #4, #5（host の network の server）
(cd $D/py && EZSDR_SERVER=$HOME/local_work/Ez-SDRv4-bench/plan/phase8/tools/server-in-image.sh $PY $T/bench_8c3.py stopwin --slots A --rate 1e6 --trials 10) >> $D/stopwin.jsonl
```

終わりに `docker network rm ezsdr-cut-net`．

## 3. Astra の確認（2026-12-15，medium）と反映

全文は `~/.cache/ezsdr-fixes/8c3/astra-brief2-check.md`．全項目 CHANGE，反映済み：

1. **#4 の窓（決定的）**：`confirmed_until` は最後の clean な poll で，零の再生の ACK ではない（`tx.rs:1244–1275,1478–1498`）．→ その channel の `end_tick` の後の最初の Replay `BurstAck`（async 節，同じ device 時刻：12-14 の Manifest で `end_tick` = Underflow の tick を確かめた）を零の再生の終わりとし，その前 8192 sample を窓にする．1 ms の guard は 10 MS/s の零の再生（0.82 ms）より長かったので 64 sample に．
2. **送信の門**：att の確認（splitter の道を含む）と監視が tone を見えることを #2 の前に．kill の失敗はその場で止める．
3. **断ちの時刻**：`drop` は 3 つの `tc` の各々の前後を記録し，断ち = 最初（egress）の返り．抜線は始めの carrier を確かめ，抜けた時刻と挿した時刻を記録．監視は抜線を待つ間も途切れない長さで，`MONSUM` と断ちの前の tone を要る．200 MS/s の tone のため監視を 2 MS/s に．
4. **組の完全さ**：`config` は予約・upload・種類の数が揃わなければ差を出さない．最後の kill の後にも開き直しを確かめる．

確かめられた点（VERIFIED）：1.25 GHz は envelope と両 Stream に効き，Module の 1 GHz は既定値にすぎない．`DEVICE_LOST` の時間の計算（終了の host 時刻と Run の tick，200 MHz の root は喪失の後も host の経過時間で進む）．Q10 の喪失の読み．`frequency=` の予約は別の `set_parameter` で，受付の列には予約だけが入る．Stop の +150 ms は発行（−5 ms）より十分後．
