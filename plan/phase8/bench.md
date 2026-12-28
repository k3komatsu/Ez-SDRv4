# Phase 8 — 実機 bench 手順

Phase 8 の BP0〜BP5 を実行する手順．shake-out の観測は診断用で profile の値には使わない．完了した BP2/BP3 の測定記録は段階4の profile 判断の入力になり，`measurements/` に置いた記録を比較テストが読む（仕様 [41 §2, §4](41-measurement-records.md)）．実機で失敗しても bench 中にコードを直さず，log と `.partial.json` を保存して次の修正段階へ戻る．

## 機材と RF 安全

- 対象は X300 #1（serial `347D545`，slot A に OBX，`addr=192.168.40.36`）と #2（serial `347D541`，slot A に UBX 等，`addr=192.168.47.37`）．NIC はそれぞれ `enp1s0f1np1`・`enp1s0f0np0`．実際の配線と serial を probe で確認する．同時接続は同じ `/24` の経路が重なるため，必要な `/32` route を owner が用意していない限り一台ずつ使う．
- 送信する全ての段で，該当 board の **TX/RX → 30 dB 以上・18 GHz 定格の attenuator → 同じ board の RX2** を接続する．att は最大 TX 出力に対して十分な最大入力電力定格と余裕があることを銘板・仕様で確認し，型番と電力定格を記録する．アンテナはつながない．この日の装置では 40 dB attenuator を使用した．gain 0 dB，波形振幅 0.5 以下，通常の loopback は 1 GHz を使う．
- coercion の TX gain sweep は **streamer を開かず，LO を 1 GHz にした状態で最大 gain まで**試す．ただし CBX の下限は 1.2 GHz なので，CBX では「1 GHz」は 1.1〜1.2 GHz に clip される（UHD は error を出さない．#1 の未知の board の cleanup が 0.0 Hz を読んだ例が shake-out 4 にある）．coercion の TX frequency read-back は **全周波数範囲の格子**（OBX 10 MHz–8.4 GHz，UBX 10 MHz–6 GHz，CBX 1.2–6 GHz．gain 0，sample を送らない）を読む（`SAFE_TX_HZ` の範囲ではない）．古い試験（`pn`）が送る波形の振幅は 0.566 までで，0.5 以下なのは 3c-3a 以降の送信（`transmit_waveform`）．いずれの送信条件も上記 attenuator が必要で，RF safety の例外ではない（仕様 41 §8）．
- 送信を縛るのは bench の profile の `radio.rf_envelope` である．RM-19 は送信 channel が放射する範囲（中心 ± rate/2）を見る（owner 決定 2026-12-27）ので，band は channel ごとに中心 ± max(rate, 2 MS/s)/2 にする（1 GHz で 2 MS/s までは 999–1001 MHz）．これは誤った retune に対する自動の防護になる（bench の retune は最大 ±400 kHz）．cabled loopback 上では **200 MS/s まで**使ってよい（owner 決定，2026-11-10；raw probe の上限は `SAFE_TX_MAX_RATE`）．安全は配線で担保する：30 dB 以上の attenuator（同軸と attenuator は 18 GHz 定格），gain 0 dB，振幅 0.5 以下，送信の前に owner が attenuator の接続を確認すること．`SAFE_TX_HZ`（中心 999.5–1000.5 MHz）は変えない．B7 の拒否確認は，Rust 版が 1.5 GHz，Python 版（`python/examples/bench_loopback.py:40`）が 2.4 GHz への retune で，どちらも band の外にある（Rust 版は実行前にそれを確認する）．
- `run-record.sh` は各実行で接続を質問し，`yes` 以外なら Docker や装置を使わず停止する．確認を省略する option はない．

## BP1 → BP0：ホスト設定，その後に装置確認

1. 装置に接続した **一台の NIC だけ**を指定し，装置の発見・probe より先に read-only check を行う．再起動後など不足値がある場合に限り owner が `--apply` を実行し，check をもう一度通す．例：

   ```sh
   plan/phase8/tools/bench-host.sh --nic enp1s0f0np0 --subnet 40
   sudo plan/phase8/tools/bench-host.sh --nic enp1s0f0np0 --subnet 40 --apply
   ```

   確認だけの形が不足値を出した場合に限り，owner が `--apply` を実行する．`--apply` は root を要求し，明示した NIC の MTU/address/ring/NetworkManager state，その PCIe link の ASPM control，および host 全体の sysctl 3 値を変更・再確認する．別の NIC の address は自動で外さない．既定の check は設定を変更せず，不足があれば exit 1．設定は再起動で戻る．

2. **BP0**：host 設定の check が通った後に装置を発見し，serial，board，10 GbE link，配線を確認する．HG/XG image の変更は owner の許可なしにしない．UHD 4.10 image で probe し，`Mboard`，FPGA version/git hash，daughterboard，master clock 200 MHz，`ref_locked` を記録する．host UHD 4.9 は FPGA 4.10 image と互換でないため，host 側の UHD command は使わない．

   ```sh
   ARGS=addr=192.168.40.36  # #2 は addr=192.168.40.37
   docker run --rm --network=host ezsdr-v4-dev:uhd4.10 uhd_find_devices --args "$ARGS"
   docker run --rm --network=host ezsdr-v4-dev:uhd4.10 uhd_usrp_probe --args "$ARGS"
   ```

   host 設定後の UHD log で `Maximum frame size: 8000 bytes` 前後を確認する．X300 の背面 port 0 は HG image では 1 GbE，port 1 は 10 GbE；この測定では 10 GbE link を使う．

## 実行順（BP5 は BP2 より先）

1. **BP1**：上記の host 設定を確認する．以降の各 run も，選んだ NIC の read-only check が通らなければ進めない．
2. **BP0**：2台の probe，UBX の認識と短い loopback，FPGA image の版・種類を確認する．UHD image と互換性が合わない場合は止める．
3. **BP5**：新しい profile / Module で Phase 7 の B3〜B7 相当が動くことを先に確認する．Rust の hardware test 名は `hw_b3_receive_at_t0`，`hw_b4_capture_at_a_sample_index`，`hw_b5_overflow`，`hw_b6_txrx_and_repeat`，`hw_b7_session_loopback`（`hardware.rs`）．下の `run-record.sh` に追加 test 名を渡すと，その test を先に実行し，成功後に記録 suite を流す．B7 の Python example は別途同じ snapshot / UHD 4.10 image で実行し，log を同じ run directory に残す．
4. **BP2**：#1＋OBX で記録 suite を負荷なしで流し，次に `EZSDR_MEASUREMENT_LOAD=h4` を付けて同じ suite を流す．後者は `run-record.sh` が build・preflight の後，記録 suite の前に `h4-load.sh` を起動し，成功・失敗・TERM/INT のいずれでも PID を指定して止め，reap する．既定は `nproc` 個の CPU busy worker と2個の memory-copy worker（各 worker は32 MiB の source と target の2本を持ち，予算は一時分を含め3本/worker；推定常駐量の合計上限は1 GiB）．必要なら `EZSDR_MEASUREMENT_H4_CPU`，`EZSDR_MEASUREMENT_H4_MEM`，`EZSDR_MEASUREMENT_H4_DURATION` で指定する；duration は記録 suite 全体より長くする（先に切れると run は失敗）．`load=h4` は `hw_h4_dispatch` だけでなく記録 suite 全体が負荷下だったことを示す．
5. **BP3**：#2 に OBX 以外の board を載せ，motherboard 値を同じ手順で測る．#1 から切り替えるとき，旧 NIC `enp1s0f0np0` に host address `192.168.40.10/24` が残っていれば，その address だけを明示的に外してから #2 の NIC を確認・設定する（script は別 NIC を変更しない）．

   ```sh
   ip -4 -o addr show dev enp1s0f0np0
   # 上の出力に 192.168.40.10/24 が残っている場合だけ実行
   sudo ip addr del 192.168.40.10/24 dev enp1s0f0np0
   plan/phase8/tools/bench-host.sh --nic enp1s0f1np1 --subnet 40
   sudo plan/phase8/tools/bench-host.sh --nic enp1s0f1np1 --subnet 40 --apply
   ```

   2台の差が大きい場合だけ同じ board で個体差と board 差を切り分ける．
6. **BP4**：UBX が使える場合は UBX 固有値を測る．
7. **BP4b**：混在 board，channel ごとに異なる設定，rate の違う stream，aligned stream，同時運転を試す．単独 stream の測定で同時運転の性能を主張しない．段階 3c-3a の道具：`EZSDR_MEASUREMENT_SELECTOR`（layout の JSON．例 `'{"rx":["0:A:obx:0","0:B:cbx:0"],"tx":["0:A:obx:0","0:B:cbx:0"]}'`．key は `rx`，`tx`，`link_gbps` だけで，`rx` と `tx` は両方か，どちらも無し（片方だけだと残りを装置の layout から引き継ぎ，att の確認が送信する channel を覆わないので，装置を開く前に拒否する），`link_gbps` は 1 要素の list．layout が装置に合うかは Provider が UR-5・RM-28 で判定し，合わなければ最初の Run でその群の失敗になる）を渡し．throughput の値は，単独の条件と多 channel の条件だけで決める（同時運転の段は値にも段の列にも入れない）．両方の値が決まった後で，受信の値を持ちこたえた条件と送信の値を持ちこたえた条件を，それぞれの stream と channel と rate のまま同時に 1 組だけ `EZSDR_MEASURE_THROUGHPUT_SECS` の間流す（observation `provider_duplex_at_the_measured_limits`．値は作らない．これは 2 つの値の 1 回の確認で，admit される全部の組や長い運転の証拠ではない．落ちたら「2 つの値は同時には示せなかった」と書かれる．どちらかの値が `unmeasured` なら流さず，理由が書かれる）．lead と overflow の gap には，相手の向きを 10 MS/s で流した条件を，それぞれ別の群（値の key なし）として足す（observation だけで，値の行は決めない．失敗してもその群だけの失敗）．2 channel 以上の向きは 1 本の stream に全 channel，channel ごとに 1 本，rate を変えた channel ごとの 1 本（channel 0 は格子の高い方，channel 1 はその次に低い格子）の条件を流す．合計の bytes/s は，適用できる全部の条件で，その値以下のすべての段が成功した最大．record の raw probe は slot A（device channel 0，1 GHz）を動かすので，selector の rx・tx の channel 0 が slot A の UBX か OBX（または未指定）のときだけ走り，それ以外では各 probe が「この layout に当てはまらない」という observation になり，装置には触れない．`run-record.sh` の att の確認は，selector の `tx` の全 channel と，raw probe が走るとき，または preflight の `hw_*` を指定したときの slot A の board（preflight は selector を受けず slot A を動かす）を名指しし，1 回の `yes` で各 board の TX/RX → ≥30 dB att → 同じ board の RX2 を確かめる（Basic/LF の TX は繋いだ先の RX）．所要時間の目安：1 段 = `EZSDR_MEASURE_THROUGHPUT_SECS`（既定 60 s）と Run の準備（約 3.5 s）で約 63〜64 s．1 channel の向きは sweep の 7 段（約 7.5 分）．2 channel の向きは sweep 7 段＋(a) 7 段＋(b) 7 段＋(c) 6 段 = 27 段（2 channel × 200 MS/s は 1.6 GB/s で admission が拒むので，約 25 段が走る．約 26 分）で，RX と TX で 2 倍．同時運転の 1 組は 1 段（約 1 分）．
8. **BP4c**：XG image と 10 GbE 2本で throughput，再 open，同時 RX/TX を測る．FPGA image を書き換える前に owner の確認を得る．`EZSDR_UHD_ARGS` に `addr=…,second_addr=…`，`EZSDR_MEASUREMENT_SELECTOR` に `"link_gbps":[10]`，`EZSDR_MEASUREMENT_NICS` に使う NIC を空白区切りで渡す（各試行の前後で `/sys/class/net/<nic>/statistics/{rx,tx}_bytes` の差を observation に残す．stream の番号は物理の link ではない）．候補の天井は link 1 本分（10 GbE で 1 250 MB/s）で，2 本の合計より上は試さない（8c の範囲）．3c-3b の reopen は raw group の後，同一 process で latch が clear，lease が clean，lease 以外の `Arc` owner が無い場合だけ行う；残る owner を待ったり閉じたりしない．再測した RX throughput と RX/TX start lead は，それぞれ最小 throughput・最大 lead で base 値と合わせる．reopen を skip/失敗した値は `unmeasured` で，理由を記録する．別 process での再起動はこの reopen の代わりにならない．H4 は `hw_h4_dispatch` の observation-only probe で，timed RX gain update と TX repeat の同時測定から dispatch-delay proxy と nominal TX submission-headroom proxy を記録する（scheduler wake-up latency / RF execution time そのものではない）．

## 記録の流し方

`run-record.sh` は commit の snapshot を `$HOME/ezsdr-bench/<日付>/<commit>-<時刻>/src` に展開し，`tar -xm` で build より新しい mtime を付ける．同じ専用 Docker volume `ezsdr-v4-bench-target` を使う `run-record.sh` の実行は host 側の non-blocking `flock` で直列化する（lock file は `${XDG_CACHE_HOME:-$HOME/.cache}/ezsdr-bench/`）．tree 外の旧 `~/ezsdr-bench/run-bench.sh` もこの volume を使うため，それとは同時に実行しない（旧 script はこの lock を取らない）．main tree の `ezsdr-v4-cargo-target` とは共有しない．log と measurement は同じ run directory に置き，script は repo 内や `crates/ezsdr-radio/measurements/` には書かない．完了した記録は，その日の `bench/<日付>-<topic>/` を作った後に `python3 plan/phase8/tools/place_measurement.py <measurement.json> bench/<日付>-<topic>/conditions.json` で `crates/ezsdr-radio/measurements/<日付>-<serial>-<構成>.json`（`41-measurement-records.md` §2．比較テストが読む記録）へ置く．置くのは**段階 4 の closing commit の code で流した `load: none` の記録を (board の serial, layout) ごとに 1 つ**だけ（D13．置いた記録は profile を永久に縛る）：record が書かれた commit から HEAD までに，record の中身を決める file（record-suite の入口 `hardware.rs` と writer，`ezsdr-radio` の `lib.rs` と `measurement.rs`．これらに未 commit の変更があるときも script は断る）が変わった記録，`load: h4`，`observations` field を持たない記録，`bench_copy` 印のある記録（`bench_extract.py` の copy：**生の `measurement.json` を渡す**），`not_compared_*` 以外の observation を持つ記録（止まった梯子・blocker・失敗した trial．script は observation を全部印字する．読んで，きれいな記録を取り直すか，`--reviewed "<note>"` を付ける．その note をこの step の README に書く．`not_compared_*`（TX の持続 throughput の結果）は想定内で何もいらない．bench 側の copy（`bench_extract.py`）も observation を全部残す），同じ (board, layout) の置き済み（`--replace` で入れ替える）は script が断る．置く記録は，`selector.args` と `observations: []` 以外の数値・field を原文のまま（`values` を含め再整形しない），`selector.args` は `conditions.json` の board の `addr` から実際の UHD args に直され，一要素の list で書かれる（8b-2b．XG は `--args addr=…,second_addr=…`）．shake-out の記録，`.partial.json`，A/B/C/R2 は `bench/` に残して置かない．

Cargo の cache freshness は，Docker・実機なしで小さな binary crate により確認できる：同じ manifest と作業 directory で出力が `A` / `B` の二つの snapshot を用意し，同じ `CARGO_TARGET_DIR` で順に build・実行する．`tar -xf` 相当で B を古い mtime のまま展開したとき A が再利用され，`tar -xm` 相当で展開したとき B が出ることを確かめる例：

```sh
mkdir -p "$HOME/ezsdr-bench"
D=$(mktemp -d "$HOME/ezsdr-bench/cache-freshness.XXXXXX")
mkdir -p "$D/A/src" "$D/B/src" "$D/work"
for version in A B; do
  printf '[package]\nname = "cache-freshness"\nversion = "0.1.0"\nedition = "2021"\n' >"$D/$version/Cargo.toml"
  printf 'fn main() { println!("%s"); }\n' "$version" >"$D/$version/src/main.rs"
  tar --mtime='@1600000000' -cf "$D/$version.tar" -C "$D/$version" .
done
tar -xf "$D/A.tar" -C "$D/work"
cargo build --quiet --manifest-path "$D/work/Cargo.toml" --target-dir "$D/target"
test "$("$D/target/debug/cache-freshness")" = A
tar -xf "$D/B.tar" -C "$D/work"
cargo build --quiet --manifest-path "$D/work/Cargo.toml" --target-dir "$D/target"
test "$("$D/target/debug/cache-freshness")" = A
tar -xm -f "$D/B.tar" -C "$D/work"
cargo build --quiet --manifest-path "$D/work/Cargo.toml" --target-dir "$D/target"
test "$("$D/target/debug/cache-freshness")" = B
```

これは Cargo の mtime 問題を切り分ける check であり，UHD build / hardware test の代用ではない．

```sh
EZSDR_BENCH_NIC=enp1s0f0np0 EZSDR_BENCH_SUBNET=40 \
  plan/phase8/tools/run-record.sh <commit> addr=192.168.40.36 hw_b1_probe
```

必ず `hw_measurements_record` を実行する．任意の `hw_*` test はその前の preflight として実行され，失敗したら record suite は開始しない．8つの必須 metadata は，output（自動で `/bench/measurement.json`），mboard と FPGA image（probe から。probe できない値は `EZSDR_MEASUREMENT_MBOARD` / `EZSDR_MEASUREMENT_FPGA_IMAGE` で指定），host name（既定は `hostname -s`），settings script / version（bench-host の path と出力），load（既定 `none`，`none` または `h4`），commit（snapshot の完全 hash）で組み立てる．`EZSDR_UHD_ARGS` には指定した UHD args を渡す．試行回数等は `EZSDR_MEASURE_STEP_TRIALS`，`EZSDR_MEASURE_OVERFLOW_TRIALS`，`EZSDR_MEASURE_THROUGHPUT_SECS`，`EZSDR_MEASURE_LOOPBACK_TRIALS` で調整できる（既定値は measurement code を参照）．queue depth の測定は段階 S2a-i-α で削除した．

出力には `build.log`，`probe.log`，preflight test ごとの log，`hw_measurements_record.log`，および `measurement.json` がある．3c-2c の途中経過 `<OUTPUT>.partial.json` は診断専用で，比較テストは読まない．各 group 後に上書きされ，final record が書けた後に削除される．中断時に残った partial は削除・改名せず log と一緒に保管する（再開可能な record ではない）．3c-3b の reopen は既定計画で追加約9〜10分（RX throughput 7段を各約30秒，RX/TX lead は step trials を半分にして再測；INFERRED）．この追加を含む目安は，#1＋OBX（1 channel）で約60〜75分，#2 の2 channel（UBX＋CBX）で約1時間35分〜1時間55分（INFERRED）．`h4` run は記録 suite 全体を負荷下で行うため，wall time は負荷なしの目安を越えることがある．H4 自体は200 updatesを10 ms間隔で流す約2秒の窓に加え，Run の準備・停止がある（INFERRED）．内訳（基準 suite，分）：raw probe 8，command lead 0.7，in-flight window 0.8，receive-start lead 8.5，transmit-start lead 1.6，受信 throughput 7.5（2 channel では 26），overflow 6，送信 throughput 7.5（同 26），full duplex 1.3，companion 11，raw group（coercion のみ；時間は未計測），同時運転の 1 組 1．SIGKILL や host failure では trap が動かず worker が残り得るため，その場合は `h4-load.log` と記録された PID を確認してから次の run に進む．UR-7 の再試行は 1 回で約 31 秒，PLL が戻らなければ record の latch が止める（下）．log はファイルに書いてから必要箇所を確認する．

## 既知の失敗と結果の扱い

- **DDC command buffer の詰まり**：受信 sample が流れていない chain に timed frequency command を積むと，DDC は sample packet の time が command の時刻に達するまで timed FIFO から取り出さない．UHD log に `Control operation timed out waiting for space in command buffer` が繰り返し出るのが症状．この状態で再試行，frequency reset，coercion を続けない．partial と log を保存して止め，装置が反応しなければ X300 の電源を切って入れ直し，probe と `ref_locked` をやり直す（設計メモ [39 §1](39-dsp-timed-commands.md)）．再起動が必要になる場合がある．
- **UR-7 PLL lock**：`Reference Clock PLL failed to lock to internal source` が出たら，その open は測定として数えない．決められた retry を消費した後は log を残して停止し，owner が電源を入れ直してから `uhd_usrp_probe` と `ref_locked` を再確認する．2026-10-27 に電源 cycle 後 `ref_locked=true` を観測したが，それは将来の成功を保証しない．
- **`did not join within 1 s`**：log にこれが出たら，その Provider の thread は置き去りで streamer は leak され（`JOIN_BOUND` 1 s と `SEND_TIMEOUT` 1 s が同じ長さ．直すのは別の段階），record の latch が立つ．以後の群と raw group は `not run` になり，record は早く書かれる．log と partial を保存し，装置が反応しなければ電源 cycle を考える．
- **`UR-7 retry 3`**：PLL が 3 回の再試行でも locked にならないとき，record の latch が立つ（以後の probe と群は `not run`，record は早く書かれる）．owner が電源 cycle し，`uhd_usrp_probe` と `ref_locked` を確かめてから record を流し直す．raw probe の `set_sources` にも同じ再試行と latch がある．
- **`receive Run has no T0`**：throughput の Run が admission/prepare で拒否され T0 が無い場合は，その rate を成功値として扱わない．run の termination と理由を残す．shake-out 1 では profile に 10 GbE link の宣言がなく，受信 throughput が拒否された；`8f4f060` で link を宣言した．
- **失敗は記録**：2026-10-27 の手動 shake-out log は実際に `~/.cache/ezsdr-bench/2026-10-27/` にある．shake-out log / partial は比較 test が読む `measurements/` に入れない．`run-record.sh` を使う記録は上記の `$HOME/ezsdr-bench/<日付>/` に出力する．段階4は複数台・負荷あり・必要回数の記録から値を決め，測れない値は未測定 / INFERRED のままにする．

## 実機の日の手順書（段階 3e 以後）

`<COMMIT>` は D9a と 3c-3a と 3e が入った commit（orchestrator が決める）．書いていないことは「未確認」．出典：この文書の上，`tools/run-record.sh`，`tools/bench-host.sh`，[bench-results.md](bench-results.md)（2026-10-20，10-27），[42 §4](42-d9-production-fix.md)，[reviews/d9a-test-plan.md](reviews/d9a-test-plan.md) §7，[reviews/bench-dry-run-1027.md](reviews/bench-dry-run-1027.md)．

### 前提と持ち物

| | X300 #1 | X300 #2 |
|---|---|---|
| serial / addr | 347D545 / `addr=192.168.40.36` | 347D541 / `addr=192.168.47.37` |
| NIC | `enp1s0f1np1` | `enp1s0f0np0` |
| 盤 | slot A OBX，slot B 空 | slot A UBX-160 v2（32BC76F），slot B CBX（329AACB） |
| FPGA | UHD 4.10 HG（39.3，git d375d68） | 同じ（2026-10-20 に書き換え済み） |

- #1 から #2 へ替えるとき，旧 NIC に `192.168.40.10/24` が残っていたら `sudo ip addr del 192.168.40.10/24 dev enp1s0f0np0` で外してから #2 の NIC を check/apply（BP3）．
- attenuator：30 dB 以上・18 GHz 定格．10-27・10-28 は #1 で 40 dB，#2 で 30 dB を 2 つ（同軸）．定格の電力は記録しない（OBX・UBX・CBX の最大出力は +20 dBm 前後（INFERRED：data sheet の記憶）で，一般的な固定 attenuator の定格（1〜2 W）より小さい．owner，2026-10-28）．アンテナは付けない．gain 0，振幅 0.5 以下，loopback は 1 GHz．TX する board ごとに「TX/RX → att → 同じ board の RX2」を 1 組（#2 で 2 channel なら UBX 用と CBX 用の 2 組．10-27 時点で CBX は未配線）．
- 電源 cycle の規則：`Control operation timed out waiting for space in command buffer`（DDC 詰まり）か UR-7 `Reference Clock PLL failed to lock` が出たら，再試行・reset・coercion を続けず，log と `.partial.json` を保存して止め，X300 の電源を切って入れ直す．戻ったら `uhd_usrp_probe` と `ref_locked=true` を確かめ直す．HG/XG image の書き換えは owner の許可なしにしない．
- host UHD は 4.9 で FPGA 4.10 と合わない．UHD のコマンドは image `ezsdr-v4-dev:uhd4.10` の中で使う．
- 出力：`run-record.sh` は `~/ezsdr-bench/<日付>/<commit12>-<時刻>/` に書く（host の確認の出力 `bench-host.txt` も：CPU governor，C-state，NIC の割り込みの向き先を含む）．手で流すものの log は `~/.cache/ezsdr-bench/<日付>/` に置く．**最初に `mkdir -p ~/.cache/ezsdr-bench/$(date +%F)`**（`tee` と redirect は dir を作らない）．同じ volume を使う旧 `~/ezsdr-bench/run-bench.sh` と同時に流さない．

### (a) ホスト確認 BP1 と装置確認 BP0（送信なし，約 10 分，estimate）

```sh
cd /home/komatsu/local_work/Ez-SDRv4
mkdir -p ~/.cache/ezsdr-bench/$(date +%F)
plan/phase8/tools/bench-host.sh --nic enp1s0f0np0 --subnet 40            # read-only．不足があれば exit 1
sudo plan/phase8/tools/bench-host.sh --nic enp1s0f0np0 --subnet 40 --apply  # 不足時のみ owner が実行．再起動で戻る
plan/phase8/tools/bench-host.sh --nic enp1s0f0np0 --subnet 40            # もう一度通す
ARGS=addr=192.168.40.36
docker run --rm --network=host ezsdr-v4-dev:uhd4.10 uhd_find_devices --args "$ARGS"
docker run --rm --network=host ezsdr-v4-dev:uhd4.10 uhd_usrp_probe --args "$ARGS"
```
確認：serial，Mboard，FPGA 39.3 / d375d68，slot A の board，master clock 200 MHz，`ref_locked`，`Maximum frame size: 8000 bytes` 前後，10 GbE link．stop：NIC 不足が `--apply` 後も残る，find されない，ref_locked が false → 止めて owner へ．

### (b) #1＋OBX の記録 suite（BP2．TX する board = #1 slot A OBX．約 50〜65 分，estimate）

wiring：#1 OBX の TX/RX → att → OBX の RX2．先に owner が接続を確認する（`run-record.sh` が聞くので `yes`）．`ref_locked` は `probe.log` に値が出ないので，preflight に `hw_b1_probe`（"B1 ref_locked" を出す．送信しない）を付ける：

```sh
cd /home/komatsu/local_work/Ez-SDRv4
EZSDR_BENCH_NIC=enp1s0f0np0 EZSDR_BENCH_SUBNET=40 \
  plan/phase8/tools/run-record.sh <COMMIT> addr=192.168.40.36 hw_b1_probe \
  2>&1 | tee ~/.cache/ezsdr-bench/$(date +%F)/b-record.console.log
```
- 内容：3c-1（start lead，overflow gap，tx throughput），3c-2a（coercion），3c-2c（周波数の格子），3c-2b，既定の 1 channel の throughput，同時運転の 1 組，companion．
- 試行回数の既定（measurement.rs）：STEP 100，OVERFLOW 5，THROUGHPUT_SECS 60，LOOPBACK 20．変えるなら `EZSDR_MEASURE_STEP_TRIALS` 等を前置．
- BP5 を先に見たいとき（任意）：末尾に `hw_b3_receive_at_t0 hw_b4_capture_at_a_sample_index hw_b5_overflow hw_b6_txrx_and_repeat hw_b7_session_loopback` を足す（preflight．1 本でも失敗なら record は始まらない）．
- 確認（run directory）：`build.log`，`probe.log`，`bench-host.txt`，`hw_b1_probe.log`，`hw_measurements_record.log`，`measurement.json`（profile 比較の前に書かれるので，比較で落ちても残る）．`measurement.json.partial.json` が残っていたら final は書けていない．最後の profile 比較で落ちることがある（値が profile の 1000 MB/s に届かない）．これは段階 4 の材料で，bench 中に直さない．
- 見る点：coercion の格子，TX throughput の Underflow 位置，`provider_duplex_at_the_measured_limits`（`verdict`，`overlap`），overflow の「読み直しから再開まで」の最大と最小．
- stop：`Control operation timed out waiting for space in command buffer`，`Reference Clock PLL failed to lock`（`UR-7 retry 3` が出たら latch が立つ），`did not join within 1 s`，`receive Run has no T0`（その rate は成功にしない）．電源 cycle → probe → record を保存．

### (c) D9 probe P4〜P7 と MA-1 の位相の probe（#1＋OBX，TX あり．各 5〜10 分，estimate）

test 名（`hardware.rs`）：`hw_d9_p4_ddc_entry_after_an_early_stop`（A 対照 / B AUTO/AUTO / C close-reopen．最初の tone は 30 ms で，stop は device の時刻 e − 5 ms に出す．B は `dsp1 != dsp0` を作れないと INCONCLUSIVE），`hw_d9_p5_a_stale_timed_header_after_a_reopen`（case A 時刻つき終了（priming の burst は 400 ms 先．stale = burst の start＋長さ）/ case B 時刻なし終了 / case C 時刻つき終了のあと reopen 後に時刻なしの空 EOB．同一 process で再現しなければ別 process：`EZSDR_D9_P5_CASE=timed`，`untimed`，`reopen` で 1 case ずつ），`hw_d9_p6_every_chunk_timed`（各 case の前に時刻なしの空 EOB で F7 を消す．2 ms chunk 全部に時刻，e=start+20 ms と e の 3 ms 前，途中 starvation．starvation の判定は burst 自身の信号の大きさの半分を閾値にする），`hw_d9_p7_the_current_transmit_shape`（任意），`hw_ma1_phase_after_a_pre_start_tune`（MA-1，UR-24 の Ceiling．Session（T0 より前に設定）と Spec Run（`at` つきで設定し直す．Session の `set` には時刻が無い）を N 回（`EZSDR_MA1_SESSIONS`，既定 5）ずつ流し，T0 より前に受信と送信の周波数を設定した場合と，受信が流れている間に同じ instant で設定し直した場合の，loopback の位相のばらつきを出す．値は作らない．loopback は 2 つの LO の相対の位相しか測れず，N 回は観測であって保証の証明ではない．欠け・弱い tone・不安定な位相は INCONCLUSIVE と理由が出る）．

wiring は (b) と同じ．**送信するので owner が att を確認してから**．`run-record.sh` は record suite を必ず流すので，probe 単体は次の形で流す（main tree の target volume．`ezsdr-v4-bench-target` と混ぜず，同時に流さない．作業ツリーが他の agent に編集されていないことを確認）：

```sh
cd /home/komatsu/local_work/Ez-SDRv4   # <COMMIT> の tree
mkdir -p ~/.cache/ezsdr-bench/$(date +%F)
for t in hw_d9_p4_ddc_entry_after_an_early_stop hw_d9_p5_a_stale_timed_header_after_a_reopen \
         hw_d9_p6_every_chunk_timed hw_d9_p7_the_current_transmit_shape hw_ma1_phase_after_a_pre_start_tune; do
  docker run --rm --network=host --cap-add=SYS_NICE --ulimit rtprio=99 --user "$(id -u):$(id -g)" --tmpfs /tmp:rw,size=4g \
    -v "$PWD:/work" -v "$HOME/ezsdr-bench:/bench" -v ezsdr-v4-cargo-target:/cargo-target -w /work \
    -e CARGO_HOME=/cargo-target/.cargo-home -e EZSDR_UHD_ARGS=addr=192.168.40.36 ezsdr-v4-dev:uhd4.10 \
    cargo test -q --release -p ezsdr-radio-uhd --features uhd --test hardware $t -- --exact --ignored --nocapture \
    > ~/.cache/ezsdr-bench/$(date +%F)/$t.log 2>&1
done
```
見る点：音の判定は雑音の**電力**（`noise power`，閾値は床の 4 倍，coherence > 0.5 も要る）．`moves_at` が burst の最初の窓（約 −19 000 µs）なら「e より前に動いた」（F7）で欠けではない．P4 は各呼び出しの前後の device 時刻，`dsp0`/`dsp1`，最後の RX sample の tick，最初の stream の e−7〜e−5 ms の median，再開後の最初の sample の周波数（R2）．P5 は tone が動き始める µs（e 基準）を case A・B・C で（A で前に動けば F7 VERIFIED，B・C で e なら決め 5 の直しが効く．A の `header ≥ e` が false なら INCONCLUSIVE）．P6 は tone の移る位置，Underflow と継続 packet の drop（Underflow が出なければ回復は「未検証」，R4）．P7 は F3′．MA-1 は 2 通りの `phases_deg` と `spread_deg`，INCONCLUSIVE の数．stop：control timeout（P4 は sample の流れない chain に timed を積む）→ 電源 cycle．

### (d) UHD 付属の benchmark_rate（Module と切り分ける．送信の 200 MS/s を 3 通り，約 10 分，estimate）

PC と UHD の限界が Module のせいかを切り分ける（送信の throughput の調査：`~/.cache/ezsdr-fixes/2026-10-26-stage3/tx-throughput-report.md`）．`benchmark_rate` は gain と周波数を指定する option を持たず，装置の状態のまま送る（**未確認**：その gain と周波数）．**送信するので，他の送信の手順と同じに owner が att（TX/RX → ≥30 dB → RX2）を確認してから**．同じ container の形（`--network=host --cap-add=SYS_NICE --ulimit rtprio=99`）で，送信 200 MS/s を 60 s，3 通り：(1) 普通の優先度，(2) `--priority high`，(3) `--tx_spb 1000`．どれも出力の送信の packet の大きさ（"Setting TX samples per packet (spp)" の行）を記録する．100 MS/s と受信（`--rx_rate`）は任意の対照．

```sh
run() { # $1 = log name, rest = benchmark_rate options
  name=$1; shift
  docker run --rm --network=host --cap-add=SYS_NICE --ulimit rtprio=99 --user "$(id -u):$(id -g)" ezsdr-v4-dev:uhd4.10 \
    /usr/local/lib/uhd/examples/benchmark_rate --args addr=192.168.40.36 --channels 0 --duration 60 "$@" \
    > ~/.cache/ezsdr-bench/$(date +%F)/benchmark_rate-$name.log 2>&1
}
run tx200-normal --tx_rate 200e6
run tx200-high   --tx_rate 200e6 --priority high
run tx200-spb1000 --tx_rate 200e6 --tx_spb 1000
grep -H "samples per packet\|Num underruns\|Num transmitted\|Num sequence" ~/.cache/ezsdr-bench/$(date +%F)/benchmark_rate-tx200-*.log
```
見る点：各 log の `Benchmark rate summary`（送信した sample 数，underrun / sequence error / timeout の数）と spp．UHD 自身が underrun を出すなら PC か UHD の限界で，Module の直しの対象ではない（KL-5）；3 通りのうち高い優先度か小さい spb だけで出なくなるなら，Module の優先度か packet の大きさの問題．

X300 の送信 buffer の容量（262144 bytes の見込み）は，UHD 4.10 では TRACE の log にしか出ない（`chdr_tx_data_xport.cpp:231-232` の "Received strs initializing buffer capacity to N bytes"）．TRACE は `UHD_LOG_MIN_LEVEL` が 0 の build にしか入らない（`log.hpp:200-206` の `#if UHD_LOG_MIN_LEVEL < 1`）が，image の libuhd は `UHD_LOG_MIN_LEVEL=1`（2026-10-28 に確認）なので，`UHD_LOG_CONSOLE_LEVEL=trace` でも出ない．この日は log から読まず，UHD の source の既定値 262144 bytes を「実機では未確認」として記録する（読むには `UHD_LOG_MIN_LEVEL=0` で UHD を build した image が要る）．

200 MS/s の送信の run の burst の `blocks`：`measurement.json` の observation `provider_tx_throughput_200000000`（1 channel）の `burst_blocks`（その run の各 burst が device へ何回 send したか．1000 sample の send なら 200 MS/s・60 s で 12 000 000 回前後）を読んで記録する（`jq '.observations[] | select(.name=="provider_tx_throughput_200000000") | .result.burst_blocks'`）．2 channel の stage の observation `provider_tx_throughput_<stage id>` では `streams[].burst_blocks`．

host：C-state・governor・NIC の割り込みの向き先・coalescing（`ethtool -c`）は `bench-host.sh` が読むだけで出力し，`run-record.sh` が `bench-host.txt` に残す（設定は変えない）．

### (e) 3c-3a 2 channel（TX する board = UBX と CBX．約 1 時間 25 分〜1 時間 45 分，estimate）

構成：**#2（UBX slot A＋CBX slot B）**：addr=192.168.40.37，NIC `enp1s0f1np1`（bench-host の check/apply を #2 の NIC で，旧 NIC の address を外す）．配線は UBX 用と CBX 用の 2 組．CBX は 1.2 GHz 以上のみで既定 2.45 GHz．**未確認**：selector 内の CBX の中心周波数の決まり方（selector は rx, tx, image, links, link_gbps だけ）．#1 の slot B に CBX を移す場合は電源を落として盤を入れ替え，selector の `ubx` を `obx` に．

**先に owner が「slot A の盤（raw probe が動く）と slot B の CBX，それぞれの TX/RX → ≥30 dB att → 同じ board の RX2」を確認する**．`run-record.sh` は selector の tx の全 channel と slot A を名指しして 1 回 `yes` を求める．

```sh
cd /home/komatsu/local_work/Ez-SDRv4
EZSDR_BENCH_NIC=enp1s0f1np1 EZSDR_BENCH_SUBNET=40 \
EZSDR_MEASUREMENT_SELECTOR='{"rx":["0:A:ubx:0","0:B:cbx:0"],"tx":["0:A:ubx:0","0:B:cbx:0"]}' \
  plan/phase8/tools/run-record.sh <COMMIT> addr=192.168.40.37 hw_b1_probe \
  2>&1 | tee ~/.cache/ezsdr-bench/$(date +%F)/e-record.console.log
```
- `rx` と `tx` は両方か無しのどちらか（片方だけだと exit 2）．raw probe（slot A，1 GHz）は rx と tx の channel 0 が slot A の UBX/OBX のときだけ走る．
- 時間：2 channel の向きで 27 段（約 25 段が走る．約 26 分）× 2 向き，同時運転の 1 組，companion．
- 確認：`measurement.json` の 2 channel の throughput 条件（stream 全 channel 1 本 / channel ごと 1 本 / rate 違い），容量の行の condition（値を持ちこたえた条件）と `provider_*_throughput_capacity` の `blocker_condition`，同時運転の 1 組の `rx_limit_condition` と `tx_limit_condition`，`not run` の群（latch が立った印）．stop は (b) と同じ．XG と 10 GbE 2 本（BP4c）はこの日の範囲外．

### (f) 送信の実時間の優先度と窓の端の最小の send（段階 TXP の受け入れ B0〜B4．#1＋OBX，TX あり．約 30 分，estimate）

コードの段階は FakeDevice の試験までで，優先度が実機で効くかは**未確認（INFERRED）**．`tx_realtime` は「`uhd_set_thread_priority` が成功した」であって「実時間になった」ではない（UHD が `HAVE_THREAD_PRIO_DUMMY` で build されていると何もせず成功する）ので，policy は `/proc` で読む．**送信するので，他の送信の手順と同じに，owner が att（TX/RX → ≥30 dB → RX2）を確認してから**．毎回，記録するもの：Manifest の `stats`（`tx_realtime`，`tx_samples`，`tx_errors`），`rejected`，`events` の `TX_UNDERFLOW`／`TIME_ERROR`，`bursts[].blocks`；uhd-tx／uhd-rx／uhd-control の各 thread の `/proc/<pid>/task/<tid>/stat`（第 41 欄 policy，RR = 2；第 18 欄 priority）；`/proc/sys/kernel/sched_rt_runtime_us`・`sched_rt_period_us`（container の中と host）；uhd-rx の `rx_blocks`・overflow；timed 命令の `applied` の遅れ；Stop の完了までの時間．

- **B0 低い rate（窓が律速）**：1 MS/s と 5 MS/s，repeat の waveform **31 000 sample**，60 s．TX chunk は `min(20 000, window/4)` なのでこの rate では 2 500 / 12 500 sample（`DEFAULT_BLOCK_LEN = 2 000` は RX のまま）．**1 回ごとの send の大きさは Manifest に無い**（`bursts[].blocks` は block の数 u32 で，列ではない：`kernel stream/burst.rs`，`provider/tx.rs` の `record`）．大きさの分類は別の**有限の診断 run**（1 MS/s と 5 MS/s で各約 5 s）で，専用の `#[ignore]` 試験 `hw_txp_b0_send_sizes`（`tests/hardware.rs`）が device を `ProbeDevice` で包んで走らせ，31 000 sample の repeat（振幅 ≤ 0.5，gain 0 dB）の `tx_send` の行の `sample_counts[0]` を空の end-of-burst（0）を除いて `B0 sizes rate <hz>: …` と印字・検査する．**送信するので先に owner が att を確認してから**，(c) の probe と同じ形で：

```sh
docker run --rm --network=host --cap-add=SYS_NICE --ulimit rtprio=99 --user "$(id -u):$(id -g)" --tmpfs /tmp:rw,size=4g \
  -v "$PWD:/work" -v "$HOME/ezsdr-bench:/bench" -v ezsdr-v4-cargo-target:/cargo-target -w /work \
  -e CARGO_HOME=/cargo-target/.cargo-home -e EZSDR_UHD_ARGS=addr=192.168.40.36 ezsdr-v4-dev:uhd4.10 \
  cargo test -q --release -p ezsdr-radio-uhd --features uhd --test hardware hw_txp_b0_send_sizes -- --exact --ignored --nocapture \
  > ~/.cache/ezsdr-bench/$(date +%F)/hw_txp_b0_send_sizes.log 2>&1
```
その列を累積 offset で分類する：(i) 最初の timed SOB は利用できた window により短くてもよく，`1…chunk`；(ii) 後続 send は `min(chunk, 31 000 − offset)`（offset は直前までに渡した samples を waveform 長で割った余り）で，wrap で終わる send は残り，そのほかは chunk；(iii) chunk は 1 MS/s で 2 500，5 MS/s で 12 500．(ii) に違反があれば失敗．最初の SOB が chunk 全体なら各周期の列は `[2 500 × 12, 1 000]` / `[12 500, 12 500, 6 000]`．blocks/s は 60 s の run の Manifest の `bursts[].blocks` の総数（block 数）を 60 で割る（production に send ごとの保存は足さない）．基準の run（`d0a0e64` の build，同じ設定）と比べ，uhd-tx の `blocks`／s が `rate / chunk × 1.1` 以下に減り，uhd-tx の CPU 時間（`/proc/<tid>/stat` の utime + stime を 60 s で割る）と自発的でない context switch（`/proc/<tid>/status`）が基準より減ることを**記録**する（割合の閾値は INFERRED で gate にしない）．underrun 0．
- **B1 100 MS/s**・**B2 200 MS/s**：60 s，`--cap-add=SYS_NICE --ulimit rtprio=99` つき．`tx_realtime` = owner 数，uhd-tx の policy = 2．underrun を `benchmark_rate --priority high`（(d) の記録）と比べる．
- **B3 同時運転**（**2026-12-01：この文は note 47・48 の前の書き方．流れている間の更新と release 窓は無くなったので，B3′ に置き換えた：2 日目の (A2)**）：送信 100 MS/s + 受信 + timed の control 更新（frequency／gain）+ burst 途中の Stop．uhd-rx の overflow 0，timed 命令の遅れが release 窓内，Stop が 1 s 以内に完了．uhd-rx／uhd-control の runnable 待ちを `/proc/<tid>/schedstat` で記録（実時間の uhd-tx が同じ core の通常 thread を飢えさせる兆候）．
- **B4 cap 無し**：`--ulimit rtprio=0` で cap なし（と host の通常 user）：`rejected` に `set_thread_priority` の行が 1 本出て run が完走し，DEVICE_LOST にならない．

結果は bench-results.md へ（orchestrator）．KL-5（50 MS/s を超える送信の失敗）の書き換えは B1〜B3 の結果を見てから．

### 流した後

- repo へ置くのは**完了した最終の BP2/BP3 の `measurement.json` だけ**で，「記録の流し方」の末尾の `place_measurement.py` で置く：`crates/ezsdr-radio/measurements/<日付>-<serial>-<構成>.json`（41 §2）．shake-out，`.partial.json`，P4〜P7・MA-1・benchmark_rate の log は写さない．写す前に owner と確認．
- orchestrator に返すもの：commit hash，run directory の path，各ブロックの結果（完走 / 止まった場所と最後の log 行），`probe.log`（FPGA，serial）と `ref_locked`，att の型番・電力定格，電源 cycle の有無，P4〜P7 と MA-1 の出力，benchmark_rate の summary，`measurement.json` の観測の要約（overflow gap の最大・最小，coercion の格子，throughput の最大成功段，同時運転の 1 組の verdict）．bench-results.md への追記は orchestrator．
- 結果から出る owner の決め：overflow_restart_gap_ns と RM-17（最大と最小の差が最大の半分以下ならその最大を値に）；R4 の採否（P6）；R2 の要否（P4）；F7（P5）；MA-1（MockRadio の MR-34 をそろえる段階の前に，位相のばらつきの 2 通りの差）；受信・送信の throughput の値（profile 1000 MB/s）は 2 channel の結果を待って段階 4 で決める．

## 2026-11-01 の手順（D9b-1a・D9b-2・L1・L2 の実機確認，#70・#72）

**この節は 2026-11-05 の節に置き換えられた（履歴として残す）．**

`<COMMIT>` は D9b-1a・D9b-2・L1・L2 と本日の試験（`hardware.rs` の `hw_p72_…`・`hw_p70_…`・`hw_p4_…`・`hw_l1_…`・`hw_noise_floor_receive`，`hw_txp_b0_send_sizes` の修正，`hw_b9_transmit_only_session` の `EZSDR_B9_SECONDS`，`plan/phase8/tools/ssh-drop-tx.sh`）が入った commit（orchestrator が決める）．書いていないことは「未確認」．出典：この文書の上，[bench-results.md](bench-results.md)（2026-10-28，10-29），[39 §6](39-dsp-timed-commands.md)，[44 §3–§4](44-device-chain-state.md)，handoff §3（現在の構成）．

### 構成と順番

上の古い節のアドレスと NIC は 2026-10-29 より前の配線のもの．この節はこの表に従う．

| | 機材 | 接続 | att |
|---|---|---|---|
| #1 | X300＋OBX（slot A） | `addr=192.168.40.36`，NIC `enp1s0f1np1`，`--subnet 40` | 40 dB |
| #2 | X300＋UBX（slot A）・CBX（slot B） | `addr=192.168.47.37`，NIC `enp1s0f0np0`，`--subnet 47` | 各 30 dB |

- 機材の順は **#2（(a)・(b)・(c)・(e)）→ 盤を替えて #1（(a)・(b)・(c)・(d)・(f)）**．ブロックの番号は見出しの順で，実行は上の機材の順．
- 試験はすべて slot A（OBX／UBX）で行う．CBX（slot B）は 1.2 GHz 以上で `SAFE_TX_HZ`（999.5〜1000.5 MHz）の外なので，この日は流さない．
- 注意：上の表の address と NIC は handoff §3（2026-10-29 の構成）に合わせた．段階 3e の節の表も同じ値に直した．(a) で `bench-host.sh` と `uhd_usrp_probe` が通らなければ止めて owner へ．
- 基準は内部（`internal`）．#1 から #2 への PPS と 10 MHz は配線済みだが，この日の試験は使わない．
- 時間は表の下の合計に入れた estimate．初回の build（volume が冷たい）は数分から十数分の追加（estimate）．

### 共通の準備（送信しない）

```sh
cd <COMMIT の tree>                      # main tree で commit を checkout した状態．git status が clean であること
mkdir -p ~/.cache/ezsdr-bench/$(date +%F)
hw() { # $1 = 試験名．EZSDR_UHD_ARGS は呼ぶ前に機材ごとに export する．失敗なら非 0 を返す
  local log=~/.cache/ezsdr-bench/$(date +%F)/$1.log status=0
  docker run --rm --network=host --cap-add=SYS_NICE --ulimit rtprio=99 --user "$(id -u):$(id -g)" --tmpfs /tmp:rw,size=4g \
    -v "$PWD:/work" -v ezsdr-v4-cargo-target:/cargo-target -w /work \
    -e CARGO_HOME=/cargo-target/.cargo-home -e EZSDR_UHD_ARGS -e EZSDR_D9_P5_CASE -e EZSDR_B9_SECONDS -e EZSDR_TX200_LENGTHS -e EZSDR_TX200_SECONDS \
    ezsdr-v4-dev:uhd4.10 cargo test -q --release -p ezsdr-radio-uhd --features uhd --test hardware "$1" -- --exact --ignored --nocapture --test-threads=1 \
    >"$log" 2>&1 || status=$?
  grep -h 'VERDICT\|test result\|panicked' "$log"
  ((status == 0)) && [[ $(grep -c '^test result:' "$log") == 1 ]] && grep -q '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$log"
}
run_all() { for t in "$@"; do hw "$t" || return 1; done; } # 最初の失敗で止まる
```
`VERDICT <主張>: <PASS|FAIL|INCONCLUSIVE>: <内容>` の行を読む．`hw` は docker／cargo の終了 status と，`test result:` の行がちょうど 1 つで `ok. 1 passed; 0 failed; 0 ignored;` であることの両方を見る．失敗すると `run_all` は止まり，同じ機材の残りも次の機材も流さない．log の panic を読み，owner に報告してから再開する．

### (a) ホスト確認と装置確認（送信なし，#2 → #1，約 10 分，estimate）

```sh
plan/phase8/tools/bench-host.sh --nic enp1s0f0np0 --subnet 47            # #2．read-only．不足があれば exit 1
docker run --rm --network=host ezsdr-v4-dev:uhd4.10 uhd_usrp_probe --args addr=192.168.47.37
# 盤を替えて #1
plan/phase8/tools/bench-host.sh --nic enp1s0f1np1 --subnet 40
docker run --rm --network=host ezsdr-v4-dev:uhd4.10 uhd_usrp_probe --args addr=192.168.40.36
```
確認：serial（#2 は 347D541，#1 は 347D545），FPGA 39.3，slot A の board（UBX／OBX），master clock 200 MHz，`ref_locked` が true，10 GbE link．stop：NIC の不足が残る，find されない，ref_locked が false → 止めて owner へ．

### (b) raw probe で機構を再確認（#2 UBX → #1 OBX，TX あり，約 35 分，estimate）

**送信の前に owner に att を確認する（#1 OBX 40 dB，#2 各 30 dB）**

```sh
export EZSDR_UHD_ARGS=addr=192.168.47.37 && run_all hw_d9_p5_a_stale_timed_header_after_a_reopen hw_d9_p6_every_chunk_timed hw_d9_p7_the_current_transmit_shape \
  hw_d70_one_sample_burst_then_timed_burst hw_d9_p4_ddc_entry_after_an_early_stop                # #2 UBX slot A
export EZSDR_UHD_ARGS=addr=192.168.40.36 && run_all hw_d9_p5_a_stale_timed_header_after_a_reopen hw_d9_p6_every_chunk_timed hw_d9_p7_the_current_transmit_shape \
  hw_d70_one_sample_burst_then_timed_burst hw_d9_p4_ddc_entry_after_an_early_stop                # 盤を替えて #1 OBX（#2 が止まったら流さない）
```
- これは raw probe（`raw_uhd()`，Module を通さない）．目的は今日のイメージで前の結果が再現するかの確認．
- P5 は 3 case（A：時刻つきの前の burst が終わった後の stale header，B：時刻なし終了，C：reopen 後の 2 サンプル）．同じ process で再現しなければ `EZSDR_D9_P5_CASE=timed`・`untimed`・`reopen` で 1 case ずつ（`hw` が渡す）．
- 期待（bench-results 2026-10-28，10-29 の記録）：P5 C と P6 は DUC の移動が e＋25 µs；P7 は e＋40 ms まで動かない（F3′．本番の送信と同じ形を対照に残す）；D70 は 1 サンプルの burst の後の時刻つき burst が約 150 ms 早く出る（#70 の再現；2 サンプルの対照は時刻どおり）；P4 は止めた後の DDC の設定が reopen の最初の sample に残る（A，C），AUTO（B）は残らない．
- stop：`Control operation timed out waiting for space in command buffer`，`Reference Clock PLL failed to lock` → 電源を切って入れ直す（上の規則）．期待と違う（P6 が e より後，P7 が早く動く，D70 の対照が早い）→ (c) に進まず owner へ．

### (c) 本番の試験 4 本（#2 UBX → #1 OBX，TX あり，約 25 分，estimate）

**送信の前に owner に att を確認する（#1 OBX 40 dB，#2 各 30 dB）**

```sh
export EZSDR_UHD_ARGS=addr=192.168.47.37 && run_all hw_p72_timed_tx_chunks_are_timed_and_flushed hw_p70_one_sample_burst_then_timed_burst \
  hw_p4_rx_timed_tune_then_early_stop hw_l1_held_rx_tune_applies_when_its_segment_streams                # #2 UBX slot A
export EZSDR_UHD_ARGS=addr=192.168.40.36 && run_all hw_p72_timed_tx_chunks_are_timed_and_flushed hw_p70_one_sample_burst_then_timed_burst \
  hw_p4_rx_timed_tune_then_early_stop hw_l1_held_rx_tune_applies_when_its_segment_streams                # 盤を替えて #1 OBX（#2 が止まったら流さない）
```
期待される VERDICT（本番の Module を Session または Spec Run で通す）．各試験の log には T3 の証拠（`flush evidence:` または `#72 1a:` の行：送った flush と ACK の数）が出る．
- (c)1 `hw_p72_…`：`#72 1a`（T1：全 send に時刻，T2：closing send（0 sample の EOB を含む）が 2 sample 以上，T3：flush の ACK が 1 つ以上）は **PASS**．FAIL は止めて owner へ．INCONCLUSIVE（payload が 2 send 未満，closing send がない，flush がない，ACK が flush より少ない）は閉じる根拠に数えない．1b（DUC の tune）は取り除いた（P3）．
- (c)2 `hw_p70_…`：booking の 2 通り（最初と一緒に／最初を送った後）とも **PASS**（one-sample と 2 sample の対照の onset の差が 50 sample 以下，TIME_ERROR と TX_UNDERFLOW なし）．INCONCLUSIVE は連続性の gap か，onset がない理由が行に出る．
- (c)3 `hw_p4_…`：case ごとに次の VERDICT が出る（early＝cut 18 000，e より前；control＝cut 26 000，e の後）．
  - handover：timed receive change が stop の booking より前に device に返った → **PASS**（後なら INCONCLUSIVE）．
  - stop の effective cut：early は e より前，control は e 以降 → **PASS**．逆なら INCONCLUSIVE（「case に入っていない」）．
  - published sample が cut と一致 → **PASS**．rejected の rx_drain・rx_restore がない → **PASS**（あれば FAIL）．
  - device の sample（e の後を含む．publication の cut とは別に分類）で 100 kHz → 50 kHz → **PASS**．early で e の後の sample が保持されず分類できないときは **INCONCLUSIVE**（理由が出る）．この場合 P4 の early は閉じない．
  - 同じ device の次の Run（successor segment ではなく別の Run）が 100 kHz を受ける → **PASS**．
  - VERDICT ではなく印字だけ：「successor segment in the same Run: not exercised」，「restoration after Provider::stop: not observed」．
- (c)4 `hw_l1_…`：1 つの Spec Run に 2 segment を置く（rx を 40 ms で stop，50 ms で start_rx，150 ms で rx 周波数の変更．変更は Run の開始時に予約される）．2 行とも **PASS**：「L1 smoke: the first segment holds 100 kHz」，「L1 smoke: the second segment holds 100 kHz up to e and moves to 50 kHz at e」．held の経路（変更の e が次の segment の準備中に来る場合）は**未実行**と記録する（印字は出ない）．

閉じる規則は下の「#70・#72 の閉じ方」．

### (d) L2 regression：既存の Session・Spec の送信の試験（#1 OBX，TX あり，約 20 分，estimate）

**送信の前に owner に att を確認する（#1 OBX 40 dB，#2 各 30 dB）**

```sh
export EZSDR_UHD_ARGS=addr=192.168.40.36 && run_all hw_b6_txrx_and_repeat hw_b7_session_loopback hw_b8_burst_at_a_sent_burst_s_end hw_b8_burst_one_sample_after_a_burst \
  hw_b8_preemption hw_h5_held_last_sample hw_txp_b0_send_sizes && EZSDR_B9_SECONDS=60 hw hw_b9_transmit_only_session   # 最後は送信しない smoke（60 s）
```
- 期待：各 test が `test result: ok. 1 passed`．`hw_b6` は `B6 bursts:`，`hw_b7` は `B7 time errors: []`．`hw_txp_b0_send_sizes` は各 rate の `B0 sizes rate …` で，payload の大きさが窓の規則に合い，closing send が 2 sample 以上（T2）．
- 対象は Session か Spec Run のもの．raw（`raw()`，`raw_uhd()`）は含まない．
- optional（raw，機構の観測．L2 の判定には入れない）：`hw_h1_late_multi_packet_burst`，`hw_h2_underflow_mid_burst`．`hw <名前>` で流し，結果は L2 の表とは別に記録する（約 5 分）．

### (e) TX200：200 MS/s の送信（#2 UBX，1 channel，約 15 分，estimate）

**送信の前に owner に att を確認する（#1 OBX 40 dB，#2 各 30 dB）**．TX200 は PN（200 MS/s，帯域が広い）を送り，`SAFE_TX_HZ` の範囲に収まらない．**owner が att と広帯域の送信を確認してから流す**（2026-10-29 に owner の確認のもとで流した）．

```sh
export EZSDR_UHD_ARGS=addr=192.168.47.37                        # #2 UBX slot A（1 channel）
EZSDR_TX200_LENGTHS=1000,20000 EZSDR_TX200_SECONDS=300 hw hw_tx200_hot_path_probe
```
- 期待：`TX200 verdict: 2 of 2 trials succeeded`．各試行の行は `class=Success`，underflow 0（2026-10-29 TXS の記録と同じ：1 000 と 20 000 の両方が 300 s を通る）．1 試行でも `failed` が出たら，その試行の行（長さ・shape・class）を残して owner へ．
- 結果は 2026-10-29 TXS の記録と比べる．どちらも通れば TXS の結論（200 MS/s の 1 channel は 300 s を通る）を今日の commit で再確認したことになる．

### (f) 送信中の ssh 切断（#1 OBX，TX あり，約 8 分，estimate）

**送信の前に owner に att を確認する（#1 OBX 40 dB，#2 各 30 dB）**

前提：`ssh localhost` が鍵認証（`BatchMode`）で通ること．独立の受信機を owner に聞く（スペクトラムアナライザ，または #1 の TX を別の受信に配線）．**無いなら `EZSDR_DROP_RX_CHECK` を置かずに流す**：その場合 C2 は NOT DONE と記録され，(f) は閉じない（C1 と C3 の結果は記録する）．

```sh
cd <COMMIT の tree>
EZSDR_DROP_BOARD=obx EZSDR_BENCH_NIC=enp1s0f1np1 EZSDR_BENCH_SUBNET=40 EZSDR_UHD_ARGS=addr=192.168.40.36 \
EZSDR_DROP_RX_CHECK='<独立の受信機に tone か quiet を最後の行に出すコマンド（owner が決める）>' \
  plan/phase8/tools/ssh-drop-tx.sh <COMMIT> 2>&1 | tee ~/.cache/ezsdr-bench/$(date +%F)/f-ssh-drop.console.log
```
- Session は本番の経路：`ssh-drop-driver.py` が組む profile（UHD Module 0.4.0，profile x3xx 0.1.0，slot A の OBX，rx0 の feed，Attached の Lease（server の既定））で `ezsdr.connect()` し，`EZSDR_SERVER` の ssh wrapper（`ssh -T -o BatchMode=yes -o ControlMaster=no -o ControlPath=none localhost`）越しに `ezsdr-v4-dev:uhd4.10` の中の `ezsdr-server` を起動する．100 kHz の tone を 1 GHz・振幅 0.4 で repeat する．
- 順序：`tx-started` の後 5 s で **local の ssh client を PID で殺す**（wrapper が書いた pidfile）．drop の前に受信機を読めなければ（失敗・timeout），drop せずに止まる．drop の後は server の終了と受信機の quiet を，drop から 15 s の**一つの期限**で待つ（受信機の 1 回の読みは 10 s まで）．C1 と C2 の VERDICT を先に出し，**その後で**まだ動いている server を止める（後始末であって判定には使わない）．C3 は受信機の最後の読みが tone でなければ走る（読めないときも走る．その時点で送信は止まっている）．
- 確認（3 行の VERDICT）：C1 server が終了し，Manifest に `client_disconnect`（attached の Lease）．C2 期限より前に受信機が quiet を読めば PASS．期限まで tone が残れば FAIL．期限の後に初めて quiet を読んでも FAIL．読めなければ INCONCLUSIVE．受信機が無ければ NOT DONE．C3 `hw_noise_floor_receive`（同じ device を新しい Session で開き直し，coherent tone が 1 % 未満）．**exit 0 は C1・C2・C3 がすべて PASS のときだけ**．
- 注意：tone が止まったことは，clean な end of burst と FPGA の飢えを区別しない．RF の出力が 0 であることも示さない（LO の漏れが残りうる）．
- C1 FAIL（15 s 後も server が動いていた）は owner へ．後始末の後も `docker ps` に `ezsdr-drop-` の container が残るなら owner へ．

### #70・#72 の閉じ方

- **#70**：(c)2 `hw_p70_…` が **#2 UBX と #1 OBX の両方で PASS** で閉じる．
- **#72**：(c)1 の `#72 1a` が **両 board で PASS**，かつ (b) の raw P6 が **両 board で PASS** で閉じる．INCONCLUSIVE は閉じる根拠に数えない．
- **INCONCLUSIVE は閉じない**．
- 記録：[bench-results.md](bench-results.md) の `## 2026-11-01：…` 節（まだない．bench の後に orchestrator が書く）に判定を書く．

### 時間の合計（estimate）

| ブロック | 内容 | 機材 | 時間 |
|---|---|---|---|
| (a) | host と装置の確認（TX なし） | #2 → #1 | 約 10 分 |
| (b) | raw probe 5 本 | #2 UBX，#1 OBX | 約 35 分 |
| (c) | 本番の試験 4 本 | #2 UBX，#1 OBX | 約 25 分 |
| (d) | L2 regression 7 本＋ smoke 1 本（optional の raw 2 本は +5 分） | #1 OBX | 約 20 分 |
| (e) | TX200（2 長さ × 300 s） | #2 UBX | 約 15 分 |
| (f) | ssh 切断 | #1 OBX | 約 8 分 |
| **合計** | 盤の交換と電源 cycle，初回の build を含まない | | **約 113 分（約 2 時間）** |

### 流した後

- orchestrator に返すもの：commit，各ブロックの VERDICT 行（log の path），(b) の P5〜P4 の値，(c)1 の `#72 1a:` 行（flush の数と ACK の数），(c)3 の successor と restoration の印字，(c)4 の held 未実行の印，(e) の行，(f) の 3 行と使った受信機（または NOT DONE），電源 cycle の有無．
- repo へ写すのは，owner が確認したものだけ．log は `~/.cache/ezsdr-bench/<日付>/` に残す．

## 2026-11-05 の手順（note 47 段階 3 の後）

`<COMMIT>` は note 47 段階 3（`d27718a` 以降）と本日の試験（`hw_n47_*`，`plan/phase8/reviews/bench-n47-renames.txt`）が入った commit（orchestrator が決める）．書いていないことは「未確認」．出典：この文書の上，[bench-results.md](bench-results.md)（2026-10-28，10-29），[39 §1・§6](39-dsp-timed-commands.md)，[47 §1・§2.1・§4](47-no-change-while-streaming.md)，`KNOWN_LIMITATIONS.md` の KL-35，2026-11-01 の節（置き換えた履歴）．

### 構成と順番

| | 機材 | 接続 | att |
|---|---|---|---|
| #1 | X300＋OBX（slot A） | `addr=192.168.40.36`，NIC `enp1s0f1np1`，`--subnet 40` | 40 dB |
| #2 | X300＋UBX（slot A）・CBX（slot B） | `addr=192.168.47.37`，NIC `enp1s0f0np0`，`--subnet 47` | 各 30 dB |

- 順は **#2 → #1**．ブロック (g) の T4（受信・送信）・T5 と (h) の T3 は **両方の盤**で流す（T6 は #2 のみ）．T4 の受信は送信を伴う（同じ盤の送信を 1 MS/s の tone 源にする）．
- 試験はすべて slot A（OBX／UBX）．CBX（slot B）は 1.2 GHz 以上で `SAFE_TX_HZ`（999.5〜1000.5 MHz）の外なので流さない．
- 基準は内部（`internal`）．#1 → #2 の PPS と 10 MHz はこの日も使わない．
- 時間は各ブロックの estimate．初回の build（volume が冷たい）は数分から十数分の追加（estimate）．

### 共通の準備（送信しない）

```sh
cd <COMMIT の tree>                      # main tree で commit を checkout した状態．git status が clean であること
mkdir -p ~/.cache/ezsdr-bench/$(date +%F)
hw() { # $1 = 試験名．EZSDR_UHD_ARGS は呼ぶ前に機材ごとに export する．失敗なら非 0 を返す
  local log=~/.cache/ezsdr-bench/$(date +%F)/$1.log status=0
  docker run --rm --network=host --cap-add=SYS_NICE --ulimit rtprio=99 --user "$(id -u):$(id -g)" --tmpfs /tmp:rw,size=4g \
    -v "$PWD:/work" -v ezsdr-v4-cargo-target:/cargo-target -w /work \
    -e CARGO_HOME=/cargo-target/.cargo-home -e EZSDR_UHD_ARGS -e EZSDR_D9_P5_CASE -e EZSDR_B9_SECONDS -e EZSDR_TX200_LENGTHS -e EZSDR_TX200_SECONDS \
    -e EZSDR_N47_T5_CONTROL \
    ezsdr-v4-dev:uhd4.10 cargo test -q --release -p ezsdr-radio-uhd --features uhd --test hardware "$1" -- --exact --ignored --nocapture --test-threads=1 \
    >"$log" 2>&1 || status=$?
  grep -h 'VERDICT\|test result\|panicked' "$log"
  ((status == 0)) && [[ $(grep -c '^test result:' "$log") == 1 ]] && grep -q '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$log"
}
run_all() { for t in "$@"; do hw "$t" || return 1; done; } # 最初の失敗で止まる
```

`VERDICT <主張>: <PASS|FAIL|INCONCLUSIVE>: <内容>` の行を読む．`hw` は docker／cargo の終了 status と，`test result:` の行がちょうど 1 つで `ok. 1 passed; 0 failed; 0 ignored;` であることの両方を見る．`EZSDR_N47_T5_CONTROL=1` は (g) の T5 の **破壊的な対照**（m = −5 ms）を流すときだけ，owner の明示の承認のもとで置く．置かなければ m = −5 ms は流れない．

stop の規則：`Control operation timed out waiting for space in command buffer`，`Reference Clock PLL failed to lock`，装置が応答しない → **電源を切って入れ直す**．panic を読んで owner に報告してから再開する．`run_all` は最初の失敗で止まり，同じ盤の残りも次の盤も流さない．

### (a) ホスト確認と装置確認（送信なし，#2 → #1，約 10 分，estimate）

PC の再起動の後は，まず owner が `sudo bash ~/ezsdr-bench/usrp-net.sh`（tree の外．NIC ごとに subnet を一つだけ付け，各 X300 が自分の NIC で答えるかを確かめる．ケーブルが逆なら `CABLES SWAPPED` で exit 1）を流す．2026-11-05 は PC 側の 2 本のケーブルが逆で，両方の NIC に同じ subnet が付いていたため，ブロードキャストの `uhd_find_devices` だけが見え，`uhd_usrp_probe` は「No devices found」になった．

```sh
ping -c2 -W1 -I enp1s0f0np0 192.168.47.37 && ping -c2 -W1 -I enp1s0f1np1 192.168.40.36   # 各 X300 が自分の NIC で答える．答えなければ止める（ケーブルの取り違え）
plan/phase8/tools/bench-host.sh --nic enp1s0f0np0 --subnet 47            # #2．read-only．不足があれば exit 1
docker run --rm --network=host ezsdr-v4-dev:uhd4.10 uhd_usrp_probe --args addr=192.168.47.37
# 盤を替えて #1
plan/phase8/tools/bench-host.sh --nic enp1s0f1np1 --subnet 40
docker run --rm --network=host ezsdr-v4-dev:uhd4.10 uhd_usrp_probe --args addr=192.168.40.36
```

確認：serial（#2 は 347D541，#1 は 347D545），FPGA 39.3，slot A の board（UBX／OBX），master clock 200 MHz，`ref_locked` が true，10 GbE link．stop：NIC の不足が残る，find されない，`ref_locked` が false → 止めて owner へ．

### (b) raw probe で機構を再確認（#2 UBX → #1 OBX，TX あり，約 35 分，estimate）

**送信の前に owner に att を確認する（#1 OBX 40 dB，#2 各 30 dB）**

```sh
export EZSDR_UHD_ARGS=addr=192.168.47.37 && run_all hw_d9_p5_a_stale_timed_header_after_a_reopen hw_d9_p6_every_chunk_timed hw_d9_p7_the_current_transmit_shape \
  hw_d70_one_sample_burst_then_timed_burst hw_d9_p4_ddc_entry_after_an_early_stop                # #2 UBX slot A
export EZSDR_UHD_ARGS=addr=192.168.40.36 && run_all hw_d9_p5_a_stale_timed_header_after_a_reopen hw_d9_p6_every_chunk_timed hw_d9_p7_the_current_transmit_shape \
  hw_d70_one_sample_burst_then_timed_burst hw_d9_p4_ddc_entry_after_an_early_stop                # 盤を替えて #1 OBX（#2 が止まったら流さない）
```

- これは raw probe（`raw_uhd()`，Module を通さない）．目的は今日のイメージで前の結果が再現するかの確認．
- P5 は 3 case（A：時刻つきの前の burst が終わった後の stale header，B：時刻なし終了，C：reopen 後の 2 サンプル）．同じ process で再現しなければ `EZSDR_D9_P5_CASE=timed`・`untimed`・`reopen` で 1 case ずつ（`hw` が渡す）．
- 期待（bench-results 2026-10-28，10-29 の記録）：P5 C と P6 は DUC の移動が e＋25 µs；**P7 は historical device-shape control**：旧 production の時刻なしの続きの形で，DUC の移動が e＋40 ms まで起きないことを示す（#72 の再現．今の Module は時刻なしの続きを持たない）；D70 は 1 サンプルの burst の後の時刻つき burst が約 150 ms 早く出る（#70 の再現；2 サンプルの対照は時刻どおり）；P4 は止めた後の DDC の設定が reopen の最初の sample に残る（A，C），AUTO（B）は残らない．
- stop：`Control operation timed out waiting for space in command buffer`，`Reference Clock PLL failed to lock` → 電源を切って入れ直す．期待と違う（P6 が e より後，P7 が早く動く，D70 の対照が早い）→ (c) に進まず owner へ．

### (c) 本番の試験（#2 UBX → #1 OBX，TX あり，約 25 分，estimate）

**送信の前に owner に att を確認する（#1 OBX 40 dB，#2 各 30 dB）**

```sh
export EZSDR_UHD_ARGS=addr=192.168.47.37 && run_all hw_p72_timed_tx_chunks_are_timed_and_flushed hw_p70_one_sample_burst_then_timed_burst \
  hw_n47_rx_restart_with_new_values                                                              # #2 UBX slot A
export EZSDR_UHD_ARGS=addr=192.168.40.36 && run_all hw_p72_timed_tx_chunks_are_timed_and_flushed hw_p70_one_sample_burst_then_timed_burst \
  hw_n47_rx_restart_with_new_values                                                              # 盤を替えて #1 OBX（#2 が止まったら流さない）
```

- (c)1 `hw_p72_…`：`#72 1a`（T1：全 send に時刻，T2：closing send（0 sample の EOB を含む）が 2 sample 以上，T3：flush の ACK が 1 つ以上）は **PASS**．FAIL は止めて owner へ．INCONCLUSIVE（payload が 2 send 未満，closing send がない，flush がない，ACK が flush より少ない）は閉じる根拠に数えない．
- (c)2 `hw_p70_…`：booking の 2 通りとも **PASS**（one-sample と 2 sample の対照の onset の差が 50 sample 以下，TIME_ERROR と TX_UNDERFLOW なし）．INCONCLUSIVE は連続性の gap か，onset がない理由が行に出る．
- (c)3 `hw_n47_rx_restart_with_new_values`（T2，note 47 段階 3）：次の 4 群の VERDICT が出る．
  - (a) 最初の segment が 100 kHz → **PASS**．INCONCLUSIVE は最初の 1 ms に coherent な窓がないとき．
  - (b) 流れている間に受信の周波数を f1＋50 kHz にすると，Kernel は admit し，Provider がその Action の id を持つ `radio.COMMAND_REJECTED` を 1 つ返す → **PASS**．Kernel が拒んだ，id が一致しない，2 つ以上 → FAIL．続く「gap なし・100 kHz のまま」は最初の segment の block の連続と tone で判定する．
  - (c) `Stop`（`radio/rx/s0` だけ）→ 周波数と gain の設定 → 時刻つき `start_rx`：期待する origin は**予約した segment の時刻**（`start_rx` の `at`，root tick）で，装置の call からは取らない．装置の start と最初の published block がその origin にあり，`GAP_BEFORE` が無い（capture の continuity に leading gap が無い）→ **PASS**．最初の 1 ms は**開始から終わりまで**連続した窓で覆われ，各窓が 50 kHz（途中の窓だけ正しくても PASS にしない）→ **PASS**．noise の床は**送信の repeat を止めた後**の静かな窓から測る（受信を止めていた区間からは測らない）．`radio.LATE_COMMAND` があれば FAIL．`radio.START_LEAD_SHORT` は **数えて印字するだけ**（FAIL にしない．KL-35：profile の lead はまだ測り直していない）．INCONCLUSIVE は origin の行がない，block がない，静かな窓がないとき．
  - (d) 新しい周波数と gain の read-back：**configure 時**の read-back（Manifest の `applied` の `claimed`/`read_back`/`difference`）で，Run の後の装置の再測定ではない → **PASS**．行がなければ INCONCLUSIVE．
  - アンテナは「not exercised」と印字する（loopback が 1 つの port に配線されている）．
- stop：T2 の FAIL，`radio.START_LEAD_SHORT` が 0 でないこと自体は止めないが，(h) の結果と一緒に記録する．(b) が INCONCLUSIVE なら (c) は続けてよいが，段階 3 の証拠には数えない．

### (d) L2 regression：既存の Session・Spec の送信の試験（#1 OBX，TX あり，約 20 分，estimate）

**送信の前に owner に att を確認する（#1 OBX 40 dB，#2 各 30 dB）**

```sh
export EZSDR_UHD_ARGS=addr=192.168.40.36 && run_all hw_b6_txrx_and_repeat hw_b7_session_loopback hw_b8_burst_at_a_sent_burst_s_end hw_b8_burst_one_sample_after_a_burst \
  hw_b8_preemption hw_h5_held_last_sample hw_txp_b0_send_sizes && EZSDR_B9_SECONDS=60 hw hw_b9_transmit_only_session   # 最後は送信しない smoke（60 s）
```

- 期待：各 test が `test result: ok. 1 passed`．`hw_b6` は `B6 bursts:`，`hw_b7` は `B7 time errors: []`．`hw_txp_b0_send_sizes` は各 rate の `B0 sizes rate …` で，payload の大きさが窓の規則に合い，closing send が 2 sample 以上（T2）．
- 対象は Session か Spec Run のもの．raw（`raw()`，`raw_uhd()`）は含まない．
- optional（raw，機構の観測．L2 の判定には入れない）：`hw_h1_late_multi_packet_burst`，`hw_h2_underflow_mid_burst`．`hw <名前>` で流し，結果は L2 の表とは別に記録する（約 5 分）．

### (e) TX200：200 MS/s の送信（#2 UBX，1 channel，約 15 分，estimate）

**送信の前に owner に att を確認する（#1 OBX 40 dB，#2 各 30 dB）**．TX200 は PN（200 MS/s，帯域が広い）を送り，`SAFE_TX_HZ` の範囲に収まらない．**owner が att と広帯域の送信を確認してから流す**（2026-10-29 に owner の確認のもとで流した）．

```sh
export EZSDR_UHD_ARGS=addr=192.168.47.37                        # #2 UBX slot A（1 channel）
EZSDR_TX200_LENGTHS=1000,20000 EZSDR_TX200_SECONDS=300 hw hw_tx200_hot_path_probe
```

- 期待：`TX200 verdict: 2 of 2 trials succeeded`．各試行の行は `class=Success`，underflow 0（2026-10-29 TXS の記録と同じ：1 000 と 20 000 の両方が 300 s を通る）．1 試行でも `failed` が出たら，その試行の行（長さ・shape・class）を残して owner へ．
- 結果は 2026-10-29 TXS の記録と比べる．どちらも通れば TXS の結論（200 MS/s の 1 channel は 300 s を通る）を今日の commit で再確認したことになる．

### (f) 送信中の ssh 切断（#1 OBX，TX あり，約 8 分，estimate）

**送信の前に owner に att を確認する（#1 OBX 40 dB，#2 各 30 dB）**

前提：`ssh localhost` が鍵認証（`BatchMode`）で通ること．独立の受信機を owner に聞く（スペクトラムアナライザ，または #1 の TX を別の受信に配線）．**無いなら `EZSDR_DROP_RX_CHECK` を置かずに流す**：その場合 C2 は NOT DONE と記録され，(f) は閉じない（C1 と C3 の結果は記録する）．

```sh
cd <COMMIT の tree>
EZSDR_DROP_BOARD=obx EZSDR_BENCH_NIC=enp1s0f1np1 EZSDR_BENCH_SUBNET=40 EZSDR_UHD_ARGS=addr=192.168.40.36 \
EZSDR_DROP_RX_CHECK='<独立の受信機に tone か quiet を最後の行に出すコマンド（owner が決める）>' \
  plan/phase8/tools/ssh-drop-tx.sh <COMMIT> 2>&1 | tee ~/.cache/ezsdr-bench/$(date +%F)/f-ssh-drop.console.log
```

- Session は本番の経路：`ssh-drop-driver.py` が組む profile（UHD Module 0.4.0，profile x3xx 0.1.0，slot A の OBX，rx0 の feed，Attached の Lease（server の既定））で `ezsdr.connect()` し，`EZSDR_SERVER` の ssh wrapper 越しに `ezsdr-v4-dev:uhd4.10` の中の `ezsdr-server` を起動する．送信の channel は **connect の時**に組に入る（`.stream` を Run の中で変えない）．100 kHz の tone を 1 GHz・振幅 0.4 で repeat する．
- 順序：`tx-started` の後 5 s で local の ssh client を PID で殺す（wrapper が書いた pidfile）．drop の前に受信機を読めなければ（失敗・timeout），drop せずに止まる．drop の後は server の終了と受信機の quiet を，drop から 15 s の一つの期限で待つ（受信機の 1 回の読みは 10 s まで）．C1 と C2 の VERDICT を先に出し，**その後で**まだ動いている server を止める（後始末であって判定には使わない）．C3 は受信機の最後の読みが tone でなければ走る（読めないときも走る．その時点で送信は止まっている）．
- 確認（3 行の VERDICT）：C1 server が終了し，Manifest に `client_disconnect`（attached の Lease）．C2 期限より前に受信機が quiet を読めば PASS．期限まで tone が残れば FAIL．期限の後に初めて quiet を読んでも FAIL．読めなければ INCONCLUSIVE．受信機が無ければ NOT DONE．C3 `hw_noise_floor_receive`（同じ device を新しい Session で開き直し，coherent tone が 1 % 未満）．**exit 0 は C1・C2・C3 がすべて PASS のときだけ**．
- 注意：tone が止まったことは，clean な end of burst と FPGA の飢えを区別しない．RF の出力が 0 であることも示さない（LO の漏れが残りうる）．
- C1 FAIL（15 s 後も server が動いていた）は owner へ．後始末の後も `docker ps` に `ezsdr-drop-` の container が残るなら owner へ．

### (g) note 47 の生の probe（#2 UBX → #1 OBX，TX あり，約 50 分，estimate）

**送信の前に owner に att を確認する（#1 OBX 40 dB，#2 各 30 dB）**

```sh
export EZSDR_UHD_ARGS=addr=192.168.47.37
run_all hw_n47_raw_rx_rate_on_an_open_streamer hw_n47_raw_tx_rate_on_an_open_streamer hw_n47_raw_tx_setting_after_a_burst_end \
  hw_n47_raw_control_call_durations hw_n47_raw_rx_buffer_capacity                                # #2 UBX slot A
export EZSDR_UHD_ARGS=addr=192.168.40.36
run_all hw_n47_raw_rx_rate_on_an_open_streamer hw_n47_raw_tx_rate_on_an_open_streamer hw_n47_raw_tx_setting_after_a_burst_end
# T6 は #2 のみ（この行は #1 では流さない）
```

```sh
# m = −5 ms の破壊的な対照は **owner の明示の承認のもとでのみ**（盤を替えたら EZSDR_UHD_ARGS も替える）
export EZSDR_UHD_ARGS=addr=192.168.47.37
EZSDR_N47_T5_CONTROL=1 hw hw_n47_raw_tx_setting_after_a_burst_end
```

- **T4 受信** `hw_n47_raw_rx_rate_on_an_open_streamer`：レート 1 → 2 → 10 → 1 MS/s の各変化に 1 行の VERDICT．tone 源は固定 1 MS/s で試行ごとに送り直し，各試行の後にその burst の終わりを ACK で確かめてから次へ進む．古い stream の packet は静かな区間まで drain し，静かにならなければ**その rate は適用せず**その試行は INCONCLUSIVE（次の試行の前にまた drain する）．PASS の条件：`Applied.rate` が頼んだ値，最初の新しい block が計画の tick，連続する block の tick が sample 数×（200 MHz / rate）だけ進む，loopback の tone が新しい rate でもその Hz にある，`rx_open` が probe 全体で 1 回．FAIL は止めて owner へ．INCONCLUSIVE は新しい block がない，tone がない，または drain が静かにならないとき（loopback を疑う）．
- **T4 送信** `hw_n47_raw_tx_rate_on_an_open_streamer`：A の末尾の 1 ms が A の tone，A の burst ACK が A の排他的な終わり e の窓 `[e − 2 sample, e + 1 tick]` の中（駆動側は EOB sample を消費した時点で ACK するので最大 1 sample 早い），B がその tick（control burst で測った loopback の遅れを含む）に始まり B の tone が**100 kHz**（B が送る tone．搬送波は変えない），`Applied.rate == R2`，TIME_ERROR／underflow なし，A と B の窓にそれぞれ burst ACK が 1 つだけ（**すべて数える**ので重複は FAIL），`tx_open` が 1 回 → **PASS**．ACK の e からの差は必ず印字する．INCONCLUSIVE は A か B の ACK がない，ACK が窓の外（その burst の終わりは確認できない），tone がないとき．FAIL は止めて owner へ．
- **T5** `hw_n47_raw_tx_setting_after_a_burst_end`：m = 0，＋1，＋5，＋20 ms の各試行で，A の burst ACK が e の窓 `[e − 2 sample, e + 1 tick]` の中（外なら INCONCLUSIVE．差は印字する），A の末尾が f1 のまま（tone・電力・移動の有無．**capture の窓は control burst で測った loopback の遅れだけずらす**），B がその遅れを含む最初の窓から f2 → **PASS**．＋5 ms の gain の試行は gain を 0 dB から **＋6 dB** に上げ（att の確認はこの節の冒頭のとおり．owner は 2026-10-27 に，att を loopback に入れたまま送信 gain を最大まで許している），read-back を assert し，A の末尾の振幅が **1 dB 以内**（電力で 10^(±1/10)）で不変，B の最初の窓の振幅が A の定常より ＋6 dB ± 1.5 dB → **PASS**．m = −5 ms は `EZSDR_N47_T5_CONTROL=1` を **owner の承認のもとで**置いたときだけ流す **破壊的な対照**で，A の末尾が動く／切れる（hazard が見える）→ PASS，見えなければ INCONCLUSIVE（FAIL ではない）．この `apply` は A の ACK を待つ前に出す．各試行は `apply` の装置時刻の bracket（issue と return）で分類し，bracket が e より前に無い（issue か return が e 以降の）−5 ms の試行は **PASS にせず INCONCLUSIVE**；m ≥ 0 の試行も issue が e より前なら INCONCLUSIVE．m = −5 ms は production の操作ではない．各試行の bracket と，e からの margin を行に残す．試行の前に送信の周波数と gain 0 dB を戻し，終わりにも gain 0 dB に戻す．結果は**保証された最小 margin ではなく観測の集合**として段階 4 に渡す．
- **T6 呼び出しの時間** `hw_n47_raw_control_call_durations`：50 回ずつの min／median／p99／max を印字する（VERDICT ではない）．行の多くは setter＋read-back／enqueue の時間だが，**`rx_tune_auto_with_command_time` の行だけは** `UhdDevice::tune_auto` を命令の時刻つきで呼ぶ時間（受信の stream で命令の時刻を一つ先に置く）で，どの行も **RF の整定でも時刻つきの実行の遅れでもない**．その行の周波数変更は**受信だけ**を，その instant を覆う受信 sample がある間に行い，覆えなくなったら**そこで `rx_stop` して panic する**（timed の命令が装置の FIFO に残りうる．**次の試験の前に装置を電源で入れ直す**；それ以上の `apply` も受信の reopen もしない）．**送信の timed は測らない**：設計メモ 39 §1 と raw P7 のとおり，時刻なしの続きは DUC を drain しないので，timed の送信命令は FIFO に残って X300 を詰まらせうる（queue すること自体がこの probe のしてよい測定ではない）．送信の gain と rate の時間は**送信 sample を流さずに**測る（0 ↔ ＋1 dB，1 ↔ 2 MS/s）．gain の測定の後に送信 gain を **0 dB** に戻す．
- **T6 受信 buffer** `hw_n47_raw_rx_buffer_capacity`：1，10，50 MS/s で，まず連続性の基準を確かめ，100 ms と 5 s の間を（観測された bracket の中だけ）最大 8 試行で二分する．各試行は stall の前に「restart がその tick から 20 ms まで途切れずに流れた」ことを確かめ，overflow が無いときは drain した sample が stall の区間を覆っていることを確かめる．どちらも示せない試行は **incomplete** として記録し，二分には使わない（受信が止まっていたのを「余裕がある」と読まない）．最初に `Overflow` した stall と，しなかった最長の stall を記録する．overflow が 100 ms 未満なら「overflow below 100 ms」，5 s でも出なければ「none through 5 s」と記録する．50 MS/s は 2026-10-28 の記録が 200 MS/s で 800 MB/s を出しているので候補にするが，今日の盤の基準が通らなければ「測らない」と記録する．`net.core.rmem_max`／`rmem_default` と UHD の `recv_buff_size`（device args になければ既定，実際の socket の大きさは不明）を印字する．sysctl は変えない．timed の命令はこの probe に入れない．
- stop：T4・T5 の FAIL，装置の詰まり（`Control operation timed out…`），T6 の timed 受信で coverage を失った panic（`n47 control calls: the timed receive apply lost coverage`）→ **電源を切って入れ直す**（次の試験を同じ装置で流さない），owner へ．

### (h) T3：受信の start lead の群だけを流す（#2 UBX → #1 OBX，TX あり（companion），約 20 分，estimate）

**送信の前に owner に att を確認する（#1 OBX 40 dB，#2 各 30 dB）**．companion の群は PN を 10 MS/s で repeat する（広帯域の送信．owner の att の確認のもとで流す）．companion の送信 rate は connect の時に 10 MS/s を要求して clock の read-back を確かめ，条件の行には**実際に read-back した rate** を書く（profile がその rate を表せなければ既定の 1 MS/s で走らせ，log に理由を出す）．

```sh
export EZSDR_UHD_ARGS=addr=192.168.47.37 && hw hw_n47_rx_start_lead_group        # #2 UBX slot A
export EZSDR_UHD_ARGS=addr=192.168.40.36 && hw hw_n47_rx_start_lead_group        # 盤を替えて #1 OBX
```

- 条件は `restart-same`（値を変えずに `Stop` → `start_rx`）と `restart-retune`（1 GHz の調整経路の境界を毎回またぐ周波数．999.5 MHz と 1000.5 MHz）．候補は `radio.timing.rx_start_lead_ns` の階段（3，5，10，25，50，100 ms）．
- 各段階は，`radio.LATE_COMMAND` も `radio.START_LEAD_SHORT` もなく，装置の start と最初の published block が**Module が予約した origin**（その restart の SampleClock の origin）にあるときだけ成功．`GAP_BEFORE` はこの最初の block の位置で判定する（Sink は「最初の block が要求より後」にだけ印を付ける）．各 trial は warning の有無にかかわらず `lead_left_ns`（予約した origin − configure の完了時刻．configure の `applied` の行，warning の payload があればそれ）を記録する．**PASS** は最小の候補が全条件を満たすこと；**INCONCLUSIVE** はどの候補も満たさない（理由が値の行に出る）．FAIL はない（測れなかった理由を記録する）．
- 結果は「測った条件」として記録し，最悪の場合の保証とは書かない．profile の `rx_start_lead_ns` はこの場では変えない（段階 4 の材料）．`radio.timing.tx_start_lead_ns` は「未測定」のまま（段階 4）．fake の rehearsal が late・short・成功の 3 候補を覆う（`rx_start_lead_group_runs_on_the_fake`）．

### 閉じ方と記録

- **#70**：(c)2 の `hw_p70_…` が **#2 UBX と #1 OBX の両方で PASS** で閉じる．
- **#72**：(c)1 の `#72 1a` が **両 board で PASS**，かつ (b) の raw P6 が **両 board で PASS** で閉じる．INCONCLUSIVE は閉じる根拠に数えない．
- **受信の rate の受け入れ条件**（note 47 §1・§4 段階 3）：(c)3 の T2 と (g) の T4 受信が **両 board で PASS** のときだけ閉じる（新しい rate，旧 burst の末尾，時刻，最初の sample，read-back，streamer を作り直さないこと）．**送信の rate の受け入れ条件**（段階 4）：(g) の T4 送信が **両 board で PASS** のときだけ閉じる．
- **T5 の結果**は段階 4 が使う margin として [bench-results.md](bench-results.md) の 2026-11-05 の節（bench の後に orchestrator が書く）に，bracket と hazard の有無をそのまま残す．**T3 の結果**は測った lead と最小の `lead_left_ns` を残す．
- 2026-11-01 の節の P4・L1 の期待と閉じ方の欄はこの節が置き換える（P4・L1 は note 47 段階 2 で消えた振る舞いを測っていた）．raw P7 は historical device-shape control として残す．bench-results.md には 11-01 の見出しがなかったので，この日も見出しを足さない（bench の後に orchestrator が書く）．

### 時間の合計（estimate）

| ブロック | 内容 | 機材 | 時間 |
|---|---|---|---|
| (a) | host と装置の確認（TX なし） | #2 → #1 | 約 10 分 |
| (b) | raw probe 5 本 | #2 UBX，#1 OBX | 約 35 分 |
| (c) | 本番の試験 3 本（T2 を含む） | #2 UBX，#1 OBX | 約 25 分 |
| (d) | L2 regression 7 本＋ smoke 1 本（optional の raw 2 本は +5 分） | #1 OBX | 約 20 分 |
| (e) | TX200（2 長さ × 300 s） | #2 UBX | 約 15 分 |
| (f) | ssh 切断 | #1 OBX | 約 8 分 |
| (g) | T4（受信・送信）・T5・T6 | #2 UBX，#1 OBX（T6 は #2） | 約 50 分 |
| (h) | T3 の群（companion を含む） | #2 UBX，#1 OBX | 約 20 分 |
| **合計** | 盤の交換と電源 cycle，初回の build を含まない | | **約 183 分（約 3 時間）** |

### 流した後

- orchestrator に返すもの：commit，各ブロックの VERDICT 行（log の path），(b) の P5〜P4 の値と P7 の historical の行，(c)1 の `#72 1a:` 行，(c)3 の T2 の 4 群と `radio.START_LEAD_SHORT` の数，(e) の行，(f) の 3 行と使った受信機（または NOT DONE），(g) の T4 の各 rate の行，T5 の各 m の bracket と hazard，T6 の統計と buffer の bracket，(h) の最小 lead と最小 `lead_left_ns`，電源 cycle の有無．
- repo へ写すのは，owner が確認したものだけ．log は `~/.cache/ezsdr-bench/<日付>/` に残す．

## 2026-11-06 の手順（note 48 の後）

`<COMMIT>` は T1〜T5（テスト，`common/iii.rs`，runbook）が入った commit（2026-11-06 は `4f7e9e4`．結果は [bench-results.md](bench-results.md) §「2026-11-06」）．書いていないことは「未確認」．出典：この文書の上の 2026-11-05 の節，[bench-results.md](bench-results.md) の 2026-11-05 の節とその C++ の続き，[48 の棚卸し](48-simplification-inventory.md) S1，[design/18](../../design/18-uhd-radio.md) UR-21・UR-22・UR-23・UR-28．

### 構成と順番

| | 機材 | 接続 | att |
|---|---|---|---|
| #1 | X300＋OBX（slot A） | `addr=192.168.40.36`，NIC `enp1s0f1np1`，`--subnet 40`，`BOARD=36` | 30 dB |
| #2 | X300＋UBX（slot A）・CBX（slot B） | `addr=192.168.47.37`，NIC `enp1s0f0np0`，`--subnet 47`，`BOARD=37` | 各 30 dB |

- att は三つの board とも 30 dB（owner 2026-11-06．2026-11-05 の当日の値に合わせた）．
- 順は **#2 → #1**．
- 試験はすべて slot A（OBX／UBX）．CBX（slot B）は 1.2 GHz 以上で `SAFE_TX_HZ`（999.5〜1000.5 MHz）の外なので流さない．`iii::pin_to_slot_a` が，試験ごとに slot A だけの layout を組む（TX200・T4 は slot B を送信の channel にしない）．
- 基準は内部（`internal`）．PPS と 10 MHz はこの日も使わない．
- 時間は各ブロックの estimate．初回の build（volume が冷たい）は数分から十数分の追加（estimate）．

### 共通の準備（送信しない）

```sh
cd <COMMIT の tree>                      # main tree で commit を checkout した状態．git status が clean であること
mkdir -p ~/.cache/ezsdr-bench/$(date +%F)
hw() { # $1 = 試験名．EZSDR_UHD_ARGS，BOARD（36 か 37）と EZSDR_BENCH_NIC は呼ぶ前に機材ごとに export する．失敗なら非 0 を返す
  local dir=~/.cache/ezsdr-bench/$(date +%F) log status=0 n=1
  log="$dir/$1.$BOARD.log"
  while [[ -e $log ]]; do n=$((n + 1)); log="$dir/$1.$BOARD.$n.log"; done # 既存の log は上書きしない（.2，.3）
  docker run --rm --network=host --cap-add=SYS_NICE --ulimit rtprio=99 --user "$(id -u):$(id -g)" --tmpfs /tmp:rw,size=4g \
    -v "$PWD:/work" -v ezsdr-v4-cargo-target:/cargo-target -w /work \
    -e CARGO_HOME=/cargo-target/.cargo-home -e EZSDR_UHD_ARGS -e EZSDR_D9_P5_CASE -e EZSDR_B9_SECONDS -e EZSDR_TX200_LENGTHS -e EZSDR_TX200_SECONDS \
    -e EZSDR_N47_T5_CONTROL -e EZSDR_LOAD200_SECONDS -e EZSDR_LOAD200_STAGES -e EZSDR_BENCH_NIC \
    ezsdr-v4-dev:uhd4.10 cargo test -q --release -p ezsdr-radio-uhd --features uhd --test hardware "$1" -- --exact --ignored --nocapture --test-threads=1 \
    >"$log" 2>&1 || status=$?
  grep -h 'VERDICT\|test result\|panicked' "$log"
  ((status == 0)) && [[ $(grep -c '^test result:' "$log") == 1 ]] && grep -q '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$log"
}
run_all() { for t in "$@"; do hw "$t" || return 1; done; } # 最初の失敗で止まる
```

- log は `~/.cache/ezsdr-bench/<日付>/<試験名>.<BOARD>.log` に残る．同じ試験を同じ盤でもう一度流すと `.2.log`，`.3.log` になる．
- `hw` は docker／cargo の終了 status と，`test result:` の行がちょうど 1 つで `ok. 1 passed; 0 failed; 0 ignored;` であることの両方を見る．`VERDICT` は「合格」と同じではない．INCONCLUSIVE の行は閉じる根拠に数えない．
- `EZSDR_LOAD200_SECONDS`（既定 600）と `EZSDR_LOAD200_STAGES`（既定 `rx,tx,duplex`；`rx`，`tx`，`duplex` の部分集合．ほかの名前は試験が開く前に panic する）は (f) だけで使う．`EZSDR_BENCH_NIC` は盤の NIC（#2 `enp1s0f0np0`，#1 `enp1s0f1np1`）で，(f) の NIC の byte と error／drop のカウンタを `/sys/class/net/<nic>/statistics/` から読む．コンテナは `--network=host` なので，ホストの sysfs を読む（(a) で一度確かめる）．
- `run_all` は最初の失敗で止まる．(f) は `hw` を盤ごとに一つずつ呼ぶ（下の (f) を見る）．

stop の規則：`Control operation timed out waiting for space in command buffer`，`Reference Clock PLL failed to lock`，装置が応答しない → **電源を切って入れ直す**．panic を読んで owner に報告してから再開する．`run_200_stage` が `run_stage` の Err，「streamer を開いたまま」，または handle の latch（control timeout・device 喪失．`GuardedDevice::latched`）を返すと，その盤の以降の試行は流れない（`VERDICT` の行に「power-cycle the board」と出る）→ 電源を入れ直し，owner に伝える．

### (a) ホスト確認と装置確認（送信なし，#2 → #1，約 10 分，estimate）

PC の再起動の後は，まず owner が `sudo bash ~/ezsdr-bench/usrp-net.sh`（tree の外．NIC ごとに subnet を一つだけ付け，各 X300 が自分の NIC で答えるかを確かめる．ケーブルが逆なら `CABLES SWAPPED` で exit 1）を流す．

```sh
ping -c2 -W1 -I enp1s0f0np0 192.168.47.37 && ping -c2 -W1 -I enp1s0f1np1 192.168.40.36   # 各 X300 が自分の NIC で答える．答えなければ止める（ケーブルの取り違え）
plan/phase8/tools/bench-host.sh --nic enp1s0f0np0 --subnet 47            # #2．read-only．不足があれば exit 1
docker run --rm --network=host ezsdr-v4-dev:uhd4.10 uhd_usrp_probe --args addr=192.168.47.37
# 盤を替えて #1
plan/phase8/tools/bench-host.sh --nic enp1s0f1np1 --subnet 40
docker run --rm --network=host ezsdr-v4-dev:uhd4.10 uhd_usrp_probe --args addr=192.168.40.36
# NIC の counter が読めるか（(f) の EZSDR_BENCH_NIC が頼る）
cat /sys/class/net/enp1s0f0np0/statistics/rx_bytes /sys/class/net/enp1s0f1np1/statistics/rx_bytes
docker run --rm --network=host ezsdr-v4-dev:uhd4.10 sh -c 'cat /sys/class/net/enp1s0f0np0/statistics/rx_bytes'   # コンテナからも読めること
```

確認：serial（#2 は 347D541，#1 は 347D545），FPGA 39.3，slot A の board（UBX／OBX），master clock 200 MHz，`ref_locked` が true，10 GbE link，NIC の counter がコンテナから読める．stop：NIC の不足が残る，find されない，`ref_locked` が false，counter が読めない → 止めて owner へ．

### (b) #78 と #70：Module の送信の試験（#2 UBX → #1 OBX，TX あり，約 30 分，estimate）

**送信の前に owner に att を確認する（三つの board とも 30 dB）**．

```sh
export EZSDR_UHD_ARGS=addr=192.168.47.37 BOARD=37 EZSDR_BENCH_NIC=enp1s0f0np0 && run_all \
  hw_s1_short_first_sends hw_p70_one_sample_burst_then_timed_burst hw_p72_timed_tx_chunks_are_timed_and_flushed \
  hw_b6_txrx_and_repeat hw_b7_session_loopback hw_b8_burst_at_a_sent_burst_s_end hw_b8_burst_one_sample_after_a_burst \
  hw_b8_preemption hw_h5_held_last_sample hw_txp_b0_send_sizes                          # #2 UBX slot A
export EZSDR_UHD_ARGS=addr=192.168.40.36 BOARD=36 EZSDR_BENCH_NIC=enp1s0f1np1 && run_all \
  hw_s1_short_first_sends hw_p70_one_sample_burst_then_timed_burst hw_p72_timed_tx_chunks_are_timed_and_flushed \
  hw_b6_txrx_and_repeat hw_b7_session_loopback hw_b8_burst_at_a_sent_burst_s_end hw_b8_burst_one_sample_after_a_burst \
  hw_b8_preemption hw_h5_held_last_sample hw_txp_b0_send_sizes                          # 盤を替えて #1 OBX（#2 が止まったら流さない）
```

各試験の VERDICT と，その行が出す TIME_ERROR と TX_UNDERFLOW の数（`iii::faults_verdict`．`hw_b8_burst_one_sample_after_a_burst` は `iii::late_control_verdict`，`hw_b8_preemption` は `iii::preemption_verdict` で，どちらも TIME_ERROR の cause を見る）．期待する TIME_ERROR は case ごとに次のとおり．それ以外の `radio.TIME_ERROR` は**想定外**．

| 試験 | 期待する `radio.TIME_ERROR` | TX_UNDERFLOW | 根拠 |
|---|---|---|---|
| `hw_s1_short_first_sends`（1，2，3，4 サンプル） | 0（case ごとに 1 つずつ `BurstAck`） | 0 | UR-22（note 48 S1） |
| `hw_p70_…`（1 サンプルの burst と 4 サンプルの対照，booking の 2 通り） | 0（両方） | 0 | UR-22，UR-23 |
| `hw_p72_…` | 0 | 0 | UR-22，UR-28 |
| `hw_b6_txrx_and_repeat`（burst と repeat） | 0 | 0 | UR-22，UR-23 |
| `hw_b7_session_loopback` | 0 | 0 | UR-22 |
| `hw_b8_burst_at_a_sent_burst_s_end`（3 試行） | 0 | 0 | UR-23（B3） |
| `hw_b8_burst_one_sample_after_a_burst`（end + 1，end + 2，各 2 通り） | end + 1 は **1**（cause `late`），end + 2 は 0 | 0 | UR-22（最後の sample は閉じる送信に 1 sample の 0 を足して 2 sample に詰める．次の安全な開始は閉じる送信の排他的な終わり（詰め物を含む）＋1 sample＝payload の終わり＋2） |
| `hw_b8_preemption`（先行 burst の 20，10，5，3 ms） | 20 ms は 0，5 と 3 ms は 1，10 ms は 0 か 1（cause は `late`）．違えばその case は INCONCLUSIVE | 0 | UR-21（先頭の未引き渡し sample と device lead で判定．10 ms の境界は INFERRED） |
| `hw_h5_held_last_sample`（隣接・3 000 sample の間隔・締切の run） | 0 | 0 | UR-22 |
| `hw_txp_b0_send_sizes`（1 と 5 MS/s） | 0 | 0 | UR-22，TXP |

- **#78 が閉じるのは**：(b) の全試験が**両盤**で PASS のとき．PASS は表の「期待する `radio.TIME_ERROR`」と一致したときだけ．想定外の `radio.TIME_ERROR`（期待を超える，または cause が `late` でない．ただし `hw_b8_preemption` では 2 つ以上か cause が `late` でないときだけ FAIL で，lead ごとの期待との数の違いは INCONCLUSIVE），`radio.TX_UNDERFLOW`，device の async の fault は FAIL．期待する TIME_ERROR（`hw_b8_burst_one_sample_after_a_burst` の end + 1，`hw_b8_preemption` の 5 と 3 ms）は negative control であり，削らない．
- **#70 が閉じるのは**：`hw_p70_…` が**両盤**で PASS のとき．対照（4 サンプル）の障害も判定に入る．
- INCONCLUSIVE は閉じる根拠に数えない．FAIL は止めて owner へ．
- stop：想定外の `radio.TIME_ERROR` や `radio.TX_UNDERFLOW`，装置の詰まり → 電源を切って入れ直す（同じ盤で次の試験を流さない）．

### (c) 受信の restart：fill，start lead，raw の restart（#2 UBX → #1 OBX，TX あり（1 MS/s の tone 源と，companion の 10 MS/s），約 40 分，estimate）

**送信の前に owner に att を確認する（三つの board とも 30 dB）**．companion の群は PN を 10 MS/s で repeat する（広帯域の送信．owner の att の確認のもとで流す）．

```sh
export EZSDR_UHD_ARGS=addr=192.168.47.37 BOARD=37 EZSDR_BENCH_NIC=enp1s0f0np0 && run_all \
  hw_iii_raw_rx_restart_fill hw_n47_rx_restart_with_new_values hw_n47_rx_start_lead_group hw_b8_raw_restart_lead   # #2 UBX slot A
export EZSDR_UHD_ARGS=addr=192.168.40.36 BOARD=36 EZSDR_BENCH_NIC=enp1s0f1np1 && run_all \
  hw_iii_raw_rx_restart_fill hw_n47_rx_restart_with_new_values hw_n47_rx_start_lead_group hw_b8_raw_restart_lead   # 盤を替えて #1 OBX
```

- (c)1 `hw_iii_raw_rx_restart_fill`（T2）：8 つの受信 rate（1，2，5，10，25，50，100，200 MS/s）それぞれに 1 行の VERDICT と，「exact zeros in fc32」「90 % まで」の最小・中央値・最大（sample と ns）．fc32 は sc16 から変換した値で，全部 0 の sc16 は正確に 0.0 になる（その理由で「ワイヤの 0」と数える．直接の観測ではない）．PASS は三つ以上の完全な試行が計画の tick に最初の block を持つとき．**FAIL は最初の block が計画の tick にないときだけ**．INCONCLUSIVE は，試行が完全でない（rate の read-back が違う，span に穴，steady の tone がない，drain が静かにならない）ときで，理由が行に出る．最小・中央値・最大は完全な試行だけで取る．rate ごとの `III fill observation {…}` の行には全試行（計画の tick と最初の block，zeros，ramp10，ramp90，steady，tone，coverage，applied，complete と reason）が残る．log からその行を返す．
- (c)2 `hw_n47_rx_restart_with_new_values`：T2 の 4 群（note 47 段階 3）．
- (c)3 `hw_n47_rx_start_lead_group`：各候補の `lead_left_ns` と，最小の値．PASS は最小の候補が全条件を満たすとき．INCONCLUSIVE は満たす候補がない（理由が行に出る）．
- (c)4 `hw_b8_raw_restart_lead`：restart の lead（S2b-i 後）の観測．最小の `lead_left_ns` を残す．
- 受信の restart の結果の記録：(c)1 の rate ごとの fill と，(c)3・(c)4 の最小の `lead_left_ns`．
- stop：T2 の FAIL，装置の詰まり → 電源を切って入れ直す．(c)1 が INCONCLUSIVE でも (c)2 から先は続けてよい（記録する）．

### (d) 送信 rate の受け入れ：`hw_n47_raw_tx_rate_on_an_open_streamer`（#2 UBX → #1 OBX，TX あり，約 20 分，estimate）

**送信の前に owner に att を確認する（三つの board とも 30 dB）**

```sh
export EZSDR_UHD_ARGS=addr=192.168.47.37 BOARD=37 EZSDR_BENCH_NIC=enp1s0f0np0 && hw hw_n47_raw_tx_rate_on_an_open_streamer   # #2 UBX slot A
export EZSDR_UHD_ARGS=addr=192.168.40.36 BOARD=36 EZSDR_BENCH_NIC=enp1s0f1np1 && hw hw_n47_raw_tx_rate_on_an_open_streamer   # 盤を替えて #1 OBX
```

- 1 行の VERDICT（1 → 2 MS/s）．PASS の条件：A の末尾の 1 ms が A の tone，A の burst ACK が A の排他的な終わり e の窓（e − 2 sample から e + 1 tick），B の onset が「B の tick＋control で測った遅れ（2 MS/s の control の遅れ）」の 1 000 tick 以内（誤差の許容は変えない），B の最初の窓が 100 kHz，`Applied.rate == 2 MS/s`，TIME_ERROR と underflow なし，A と B の窓にそれぞれ ACK が 1 つだけ，`tx_open` が 1 回．
- **B の onset が 1 000 tick を外れると INCONCLUSIVE**（delta を印字する．2026-11-06 の T3 で，#1 の 2026-11-05 の +3 200 tick は INFERRED の DUC の立ち上がりであり，許容は広げない）．
- 両盤で **PASS** のときだけ，送信 rate の受け入れ条件（note 47 §1・段階 4）が閉じる．FAIL は止めて owner へ．

### (e) TX200：200 MS/s の送信（#2 UBX，slot A の 1 channel，約 15 分，estimate）

**送信の前に owner に att を確認する（三つの board とも 30 dB）**．TX200 は PN（200 MS/s，帯域が広い）を送り，`SAFE_TX_HZ` の範囲に収まらない．**owner が att と広帯域の送信を確認してから流す**．

```sh
export EZSDR_UHD_ARGS=addr=192.168.47.37 BOARD=37 EZSDR_BENCH_NIC=enp1s0f0np0          # #2 UBX slot A（1 channel）
EZSDR_TX200_LENGTHS=1000,20000 EZSDR_TX200_SECONDS=300 hw hw_tx200_hot_path_probe
```

- 期待：長さ（1 000，20 000）ごとに 1 行の `TX200 len=… shape=single rate=200000000 …` と VERDICT．PASS は class Success，送信 sample が受理された，async の失敗なし，underflow なし，**供給側（Module の feed）の drop が 0**．`link_drops` が読めない場合は INCONCLUSIVE ではなく FAIL（claim は「device への送信」まで）．
- 2026-10-29 TXS の記録（1 000 と 20 000 の両方が 300 s を通る）と比べる．
- 1 試行でも FAIL が出たら，その行（長さ・class・underflow）を残して owner へ．

### (f) 200 MS/s の受信・送信・両方：T4 の負荷試験（#2 → #1，TX あり（200 MS/s の PN），約 70 分，estimate）

**送信の前に owner に att を確認する（三つの board とも 30 dB）．owner は広帯域（200 MS/s の PN）の送信も確認する**．

```sh
export EZSDR_UHD_ARGS=addr=192.168.47.37 BOARD=37 EZSDR_BENCH_NIC=enp1s0f0np0          # #2 UBX slot A
hw hw_iii_load_200msps
export EZSDR_UHD_ARGS=addr=192.168.40.36 BOARD=36 EZSDR_BENCH_NIC=enp1s0f1np1          # #1 OBX slot A（#2 が止まったら流さない．流すかは owner が決める）
hw hw_iii_load_200msps
```

- 既定は 600 s の stage が三つ（`rx`，`tx`，`duplex`）．短く試すなら `EZSDR_LOAD200_SECONDS=60` を `hw` の前に export する．`EZSDR_LOAD200_STAGES=rx` のように部分集合を選べる．
- stage ごとに 1 行の `T4 <stage> at 200 MS/s for <秒> s: class …; streams …; rx_overflow …; tx_underflow_events …; link_drops …; nic …; left_open …` と，その VERDICT．PASS は class Success，受信の overflow なし，送信の underflow なし，async の失敗なし，**link の drop が全部 0**．link の drop が読めない（null）ときは FAIL．
- 結果の範囲：link の drop が 0 なら「device から host まで」の claim．Module の feed までの drop の数は `link_drops` が示す．NIC の byte と counter の差は `nic` の欄（200 MS/s は片方向 800 MB/s で，10 GbE の全二重の一方向の量）．
- stage が成功しなかっても，次の stage は流れる．ただし `run_stage` が Err を返す，streamer が開いたまま終わる，または handle が latch した（`GuardedDevice::latched`）ときは，その盤の以降は流れない（電源を切って入れ直す）．
- stop：`Control operation timed out…`，streamer が開いたまま，handle の latch，装置の詰まり → 電源を切って入れ直し，owner へ．#2 の stop で #1 を流さない（owner が決める）．

### (g) 送信中の ssh 切断（#1 OBX，TX あり，約 8 分，estimate）

**送信の前に owner に att を確認する（三つの board とも 30 dB）**

前提：`ssh localhost` が鍵認証（`BatchMode`）で通ること．独立の受信機を owner に聞く（スペクトラムアナライザ，または #1 の TX を別の受信に配線）．**無いなら `EZSDR_DROP_RX_CHECK` を置かずに流す**：その場合 C2 は NOT DONE と記録され，(g) は閉じない（C1 と C3 の結果は記録する）．

```sh
cd <COMMIT の tree>
EZSDR_DROP_BOARD=obx EZSDR_BENCH_NIC=enp1s0f1np1 EZSDR_BENCH_SUBNET=40 EZSDR_UHD_ARGS=addr=192.168.40.36 \
EZSDR_DROP_RX_CHECK='<独立の受信機に tone か quiet を最後の行に出すコマンド（owner が決める）>' \
  plan/phase8/tools/ssh-drop-tx.sh <COMMIT> 2>&1 | tee ~/.cache/ezsdr-bench/$(date +%F)/g-ssh-drop.console.log
```

- Session は本番の経路：`ssh-drop-driver.py` が組む profile（UHD Module 0.4.0，profile x3xx 0.1.0，slot A の OBX，rx0 の feed，Attached の Lease（server の既定））で `ezsdr.connect()` し，`EZSDR_SERVER` の ssh wrapper 越しに `ezsdr-v4-dev:uhd4.10` の中の `ezsdr-server` を起動する．送信の channel は **connect の時**に組に入る（`.stream` を Run の中で変えない）．100 kHz の tone を 1 GHz・振幅 0.4 で repeat する．
- 順序：`tx-started` の後 5 s で local の ssh client を PID で殺す（wrapper が書いた pidfile）．drop の前に受信機を読めなければ（失敗・timeout），drop せずに止まる．drop の後は server の終了と受信機の quiet を，drop から 15 s の一つの期限で待つ（受信機の 1 回の読みは 10 s まで）．C1 と C2 の VERDICT を先に出し，**その後で**まだ動いている server を止める（後始末であって判定には使わない）．C3 は受信機の最後の読みが tone でなければ走る（読めないときも走る．その時点で送信は止まっている）．
- 確認（3 行の VERDICT）：C1 server が終了し，Manifest に `client_disconnect`（attached の Lease）．C2 期限より前に受信機が quiet を読めば PASS．期限まで tone が残れば FAIL．期限の後に初めて quiet を読んでも FAIL．読めなければ INCONCLUSIVE．受信機が無ければ NOT DONE．C3 `hw_noise_floor_receive`（同じ device を新しい Session で開き直し，coherent tone が 1 % 未満）．**exit 0 は C1・C2・C3 がすべて PASS のときだけ**．
- 注意：tone が止まったことは，clean な end of burst と FPGA の飢えを区別しない．RF の出力が 0 であることも示さない（LO の漏れが残りうる）．
- C1 FAIL（15 s 後も server が動いていた）は owner へ．後始末の後も `docker ps` に `ezsdr-drop-` の container が残るなら owner へ．

### 閉じ方と記録

- **#78**：(b) の全試験が両盤で PASS，想定外の `radio.TIME_ERROR` 0，`radio.TX_UNDERFLOW` 0．
- **#70**：(b) の `hw_p70_…` が両盤で PASS．
- **受信の rate の受け入れ条件**（note 47 §1・§4 段階 3）：(c)1 の T2 の rate ごとの VERDICT が両盤で PASS（rate の行を全部）と，(c)2 の 4 群が両盤で PASS．
- **送信の rate の受け入れ条件**（段階 4）：(d) が両盤で PASS．
- **200 MS/s の受信・送信・両方**：(f) の stage の VERDICT が両盤で PASS（`link_drops` と NIC の欄を残す）．(e) の TX200 は 2026-10-29 TXS の結論の再確認．
- **ssh 切断**：(g) の C1・C2・C3 が PASS．受信機が無ければ NOT DONE（閉じない）．

### 時間の合計（estimate）

| ブロック | 内容 | 機材 | 時間 |
|---|---|---|---|
| (a) | host と装置の確認（TX なし） | #2 → #1 | 約 10 分 |
| (b) | #78 と #70（T1 の 10 試験） | #2 UBX，#1 OBX | 約 30 分 |
| (c) | 受信の restart（T2，start lead，raw の restart） | #2 UBX，#1 OBX | 約 40 分 |
| (d) | 送信 rate（T3） | #2 UBX，#1 OBX | 約 20 分 |
| (e) | TX200（2 長さ × 300 s） | #2 UBX | 約 15 分 |
| (f) | T4 の負荷試験（3 stage × 600 s，2 盤） | #2 UBX，#1 OBX | 約 70 分 |
| (g) | ssh 切断 | #1 OBX | 約 8 分 |
| **合計** | 盤の交換と電源 cycle，初回の build を含まない | | **約 193 分（約 3 時間 15 分）** |

### 流した後

- orchestrator に返すもの：commit，各ブロックの VERDICT 行（log の path），(b) の表の TIME_ERROR の数（case ごと），(c)1 の rate ごとの fill（最小・中央値・最大）と T2 の VERDICT と `III fill observation` の行，(c)3・(c)4 の最小の `lead_left_ns`，(d) の 1 行と ACK の e からの差，(e) の行，(f) の stage ごとの行（`link_drops`，NIC の byte と counter），(g) の 3 行と使った受信機（または NOT DONE），電源 cycle の有無．
- repo へ写すのは，owner が確認したものだけ．log は `~/.cache/ezsdr-bench/<日付>/` に残す．

## <DATE> の手順（note 47 段階 5 の後）

`<COMMIT>` は段階 5 の試験（`hardware.rs` の「note 47 stage 5」の節，`common/n47s5.rs`，`common/iii.rs`）が入った commit．結果は bench-results.md に書く（orchestrator）．書いていないことは「未確認」．出典：この文書の上の 2026-11-06 の節，[47 の段階 5](47-no-change-while-streaming.md) §4 の 5．[test plan](reviews/47s5-test-plan.md) §10 Q-4・§11 R5-m5，[design/07](../../design/07-radio-model.md) RM-15・RM-16・RM-37，[design/18](../../design/18-uhd-radio.md) UR-21・UR-22・UR-23・UR-38，`crates/ezsdr-radio/src/staging.rs`．

### 構成と順番

| | 機材 | 接続 | att |
|---|---|---|---|
| #1 | X300＋OBX（slot A） | `addr=192.168.40.36`，NIC `enp1s0f1np1`，`--subnet 40`，`BOARD=36` | 30 dB |
| #2 | X300＋UBX（slot A）・CBX（slot B） | `addr=192.168.47.37`，NIC `enp1s0f0np0`，`--subnet 47`，`BOARD=37` | 各 30 dB |

- att は三つの board とも 30 dB（2026-11-06 と同じ）．
- 二台は同時につないでよい（NIC ごとに subnet 一つ．owner 2026-11-08）．順は **#2 → #1**．(i) の ssh 切断は二台を同時に使う（#1 が送信，#2 が独立の受信機）．
- 試験はすべて slot A（OBX／UBX）．CBX（slot B）は流さない（`iii::pin_to_slot_a` が，試験ごとに slot A だけの layout を組む）．
- 基準は内部（`internal`）．PPS と 10 MHz は使わない．
- 時間は各ブロックの estimate．初回の build（volume が冷たい）は数分から十数分の追加（estimate）．

### 共通の準備（送信しない）

```sh
cd <COMMIT の tree>                      # main tree で commit を checkout した状態．git status が clean であること
mkdir -p ~/.cache/ezsdr-bench/$(date +%F)
hw() { # $1 = 試験名．EZSDR_UHD_ARGS と BOARD（36 か 37）と EZSDR_BENCH_NIC は呼ぶ前に機材ごとに export する．失敗なら非 0 を返す
  local dir=~/.cache/ezsdr-bench/$(date +%F) log status=0 n=1
  log="$dir/$1.$BOARD.log"
  while [[ -e $log ]]; do n=$((n + 1)); log="$dir/$1.$BOARD.$n.log"; done # 既存の log は上書きしない（.2，.3）
  docker run --rm --network=host --cap-add=SYS_NICE --ulimit rtprio=99 --user "$(id -u):$(id -g)" --tmpfs /tmp:rw,size=4g \
    -v "$PWD:/work" -v ezsdr-v4-cargo-target:/cargo-target -w /work \
    -e CARGO_HOME=/cargo-target/.cargo-home -e EZSDR_UHD_ARGS -e EZSDR_BENCH_NIC -e EZSDR_SLOT_B_ATTENUATOR_CONFIRMED -e EZSDR_OFS_TWO_CHANNEL_WAIVED \
    ezsdr-v4-dev:uhd4.10 cargo test -q --release -p ezsdr-radio-uhd --features uhd --test hardware "$1" -- --exact --ignored --nocapture --test-threads=1 \
    >"$log" 2>&1 || status=$?
  grep -h 'VERDICT\|test result\|panicked' "$log"
  ((status == 0)) && [[ $(grep -c '^test result:' "$log") == 1 ]] && grep -q '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$log"
}
run_all() { for t in "$@"; do hw "$t" || return 1; done; } # 最初の失敗で止まる
```

- log は `~/.cache/ezsdr-bench/<日付>/<試験名>.<BOARD>.log` に残る．同じ試験を同じ盤でもう一度流すと `.2.log`，`.3.log` になる．
- `hw` は docker／cargo の終了 status と，`test result:` の行がちょうど 1 つで `ok. 1 passed; 0 failed; 0 ignored;` であることの両方を見る．**`VERDICT` は読む．** 多くの試験は FAIL で panic して `hw` が非 0 を返すが，`hw_b8_stop_end`（(g)）は段階 5 から FAIL の試行で assert する．INCONCLUSIVE の行は閉じる根拠に数えない．
- この節の試験が読む環境変数は `EZSDR_UHD_ARGS`（盤）だけ．`hw` は 2026-11-06 と同じく `EZSDR_BENCH_NIC`（盤の NIC：#2 `enp1s0f0np0`，#1 `enp1s0f1np1`）も渡す．読むのは NIC の counter を取る試験（`iii::bench_nics`）で，この節にはない．計測の record（`EZSDR_MEASUREMENT_*`，`EZSDR_MEASURE_*`）は使わない．
- 2026-11-06 の節の (b) にあった試験のうち，段階 5c で削除されたもの（先行 burst の preemption の掃引）は今日の節にない（test plan Q-3）．
- `push_raw_observation` の結果は計測の record（`EZSDR_MEASUREMENT_*`）を指定したときだけファイルになる．この節は指定しない．raw の表は試験が出す行（`T2 raw …`）から読む．

stop の規則：`Control operation timed out waiting for space in command buffer`，`Reference Clock PLL failed to lock`，装置が応答しない → **電源を切って入れ直す**．panic を読んで owner に報告してから再開する．handle の latch（control timeout・device 喪失）が出た盤の以降の試行は流れない（`VERDICT` の行に「power-cycle the board」と出る）→ 電源を入れ直し，owner に伝える．

### (a) ホスト確認と装置確認（送信なし，#2 → #1，約 10 分，estimate）

PC の再起動の後は，まず owner が `sudo bash ~/ezsdr-bench/usrp-net.sh`（tree の外．NIC ごとに subnet を一つだけ付け，各 X300 が自分の NIC で答えるかを確かめる．ケーブルが逆なら `CABLES SWAPPED` で exit 1）を流す．

```sh
ping -c2 -W1 -I enp1s0f0np0 192.168.47.37 && ping -c2 -W1 -I enp1s0f1np1 192.168.40.36   # 各 X300 が自分の NIC で答える．答えなければ止める（ケーブルの取り違え）
plan/phase8/tools/bench-host.sh --nic enp1s0f0np0 --subnet 47            # #2．read-only．不足があれば exit 1
docker run --rm --network=host ezsdr-v4-dev:uhd4.10 uhd_usrp_probe --args addr=192.168.47.37
# 盤を替えて #1
plan/phase8/tools/bench-host.sh --nic enp1s0f1np1 --subnet 40
docker run --rm --network=host ezsdr-v4-dev:uhd4.10 uhd_usrp_probe --args addr=192.168.40.36
# NIC の counter が読めるか
cat /sys/class/net/enp1s0f0np0/statistics/rx_bytes /sys/class/net/enp1s0f1np1/statistics/rx_bytes
```

確認：serial（#2 は 347D541，#1 は 347D545），FPGA 39.3，slot A の board（UBX／OBX），master clock 200 MHz，`ref_locked` が true，10 GbE link．stop：NIC の不足が残る，find されない，`ref_locked` が false → 止めて owner へ．

### (b) 回帰：T1 の 9 試験（#2 UBX → #1 OBX，TX あり，約 40 分，estimate）

**送信の前に owner に att を確認する（三つの board とも 30 dB）**．

```sh
export EZSDR_UHD_ARGS=addr=192.168.47.37 BOARD=37 EZSDR_BENCH_NIC=enp1s0f0np0 && run_all \
  hw_s1_short_first_sends hw_p70_one_sample_burst_then_timed_burst hw_p72_timed_tx_chunks_are_timed_and_flushed \
  hw_b6_txrx_and_repeat hw_b7_session_loopback hw_b8_burst_at_a_sent_burst_s_end hw_b8_burst_one_sample_after_a_burst \
  hw_h5_held_last_sample hw_txp_b0_send_sizes                                           # #2 UBX slot A
export EZSDR_UHD_ARGS=addr=192.168.40.36 BOARD=36 EZSDR_BENCH_NIC=enp1s0f1np1 && run_all \
  hw_s1_short_first_sends hw_p70_one_sample_burst_then_timed_burst hw_p72_timed_tx_chunks_are_timed_and_flushed \
  hw_b6_txrx_and_repeat hw_b7_session_loopback hw_b8_burst_at_a_sent_burst_s_end hw_b8_burst_one_sample_after_a_burst \
  hw_h5_held_last_sample hw_txp_b0_send_sizes                                           # 盤を替えて #1 OBX（#2 が止まったら流さない）
```

各試験の VERDICT と，その行が出す TIME_ERROR と TX_UNDERFLOW の数（`iii::faults_verdict`，`hw_b8_burst_one_sample_after_a_burst` は `iii::late_control_verdict` と `iii::refusal_verdict`）．期待は次のとおり．それ以外の `radio.TIME_ERROR` は**想定外**．

| 試験 | 期待する `radio.TIME_ERROR` | TX_UNDERFLOW | 根拠 |
|---|---|---|---|
| `hw_s1_short_first_sends`（1，2，3，4 サンプル） | 0（case ごとに `BurstAck` が 1 つ） | 0 | UR-22（note 48 S1） |
| `hw_p70_…`（1 サンプルの burst と 4 サンプルの対照，booking の 2 通り） | 0（両方） | 0 | UR-22，UR-23 |
| `hw_p72_…` | 0 | 0 | UR-22，UR-28 |
| `hw_b6_txrx_and_repeat`（burst と repeat） | 0 | 0 | UR-22，UR-23 |
| `hw_b7_session_loopback` | 0 | 0 | UR-22 |
| `hw_b8_burst_at_a_sent_burst_s_end`（3 試行） | 0 | 0 | UR-23（B3） |
| `hw_b8_burst_one_sample_after_a_burst`（end + 1，end + 2，各 2 通り） | end + 1 は **0 で，booking は receipt で refuse される**（`radio.COMMAND_REJECTED` の理由 「UR-21: the burst overlaps an accepted booking」）．end + 2 は 0 で流れる | 0 | RM-15，staging.rs の `front`（長い burst の end の後の front は end + 2）．2026-11-06 では end + 1 が 1 の late だった |
| `hw_h5_held_last_sample`（隣接・3 000 sample の間隔・締切の run） | 0 | 0 | UR-22 |
| `hw_txp_b0_send_sizes`（1 と 5 MS/s） | 0 | 0 | UR-22，TXP |

- 「booking は refuse される」は 2026-11-06 と違う期待．refusal は `radio.COMMAND_REJECTED` のうち，その booking の Action を名指すものから判定する（`n47s5::refusals_of`）．それがなければ end + 1 の VERDICT は FAIL（`iii::refusal_verdict`）．
- **#78 と #70 は 2026-11-06 に閉じた**（handoff §1）．この節の (b) の FAIL は回帰である：止めて owner へ報告する．issue を開き直すのは orchestrator．この節は閉じる条件を持たない．
- stop：想定外の `radio.TIME_ERROR` や `radio.TX_UNDERFLOW`，装置の詰まり → 電源を切って入れ直す（同じ盤で次の試験を流さない）．

### (c) 送信の前線：T2（#2 UBX → #1 OBX，TX あり，約 25 分，estimate）

**送信の前に owner に att を確認する（三つの board とも 30 dB）**．

```sh
export EZSDR_UHD_ARGS=addr=192.168.47.37 BOARD=37 EZSDR_BENCH_NIC=enp1s0f0np0 && run_all \
  hw_n47s5_front_after_a_short_burst hw_n47s5_raw_front_gaps                             # #2 UBX slot A
export EZSDR_UHD_ARGS=addr=192.168.40.36 BOARD=36 EZSDR_BENCH_NIC=enp1s0f1np1 && run_all \
  hw_n47s5_front_after_a_short_burst hw_n47s5_raw_front_gaps                             # 盤を替えて #1 OBX
```

- (c)1 `hw_n47s5_front_after_a_short_burst`：n ∈ {1, 2, 3, 4, 10, 32} × 1 MS/s と 2 MS/s，12 行の VERDICT（行の text は「T2 front after a N-sample head at R S/s, booked at +K samples」）．K は `iii::head_front`（n ≤ 3 は 5，4 ≤ n ≤ 32 は n + 1）．PASS：admitted，TIME_ERROR と underflow なし，BurstAck が 3 つ（calibration，head，tone），tone の onset が booking から，その試行の遅れ（A の最初の burst の onset，S5）± 50 sample（S7）．INCONCLUSIVE：capture に onset がない，遅れが測れない，または BurstAck が 3 つでない．FAIL：refuse，TIME_ERROR，underflow，onset が許容の外．
- (c)2 `hw_n47s5_raw_front_gaps`：観測だけ（VERDICT の行はない）．2 rate × 6 n × 6 gap（0〜5）× 4 試行 = 288 行．開始時の flush の ACK は `raw_tx_ready` が別に印字し，各行の codes には入らない．各行は `T2 raw, <rate> S/s, <n> samples (transmitted <padded>), gap <g> from the device end: complete|incomplete`，late の数，accepted の数，codes．gap は device の排他的な終わりからの距離（一つ後の sample が gap 1，record の front と同じ）．
- stop：(c)1 の FAIL，TIME_ERROR，装置の詰まり → 電源を切って入れ直す．(c)2 が途中で止まったら owner へ．

### (d) 保留の尾と Stop の領域：T3（#2 UBX → #1 OBX，TX あり，約 20 分，estimate）

**送信の前に owner に att を確認する（三つの board とも 30 dB）**．

```sh
export EZSDR_UHD_ARGS=addr=192.168.47.37 BOARD=37 EZSDR_BENCH_NIC=enp1s0f0np0 && hw hw_n47s5_held_tail_and_stop   # #2 UBX slot A
export EZSDR_UHD_ARGS=addr=192.168.40.36 BOARD=36 EZSDR_BENCH_NIC=enp1s0f1np1 && hw hw_n47s5_held_tail_and_stop   # 盤を替えて #1 OBX
```

6 行の VERDICT（各盤）．

1. (f) C を e に，J(e) の前に booking：PASS は device の burst が 1 つ，end-of-burst はその終わり（C の末尾）に 1 つだけ（e には送らない），ACK も 1 つ，onset が，その試行の遅れ（A の最初の burst の onset，S5）± 50 sample．
2. (f) C を e + 2 に，J(e) の後に booking（J(e) = e − 5 ms）：submit は J(e) の後の最初の wait の step．PASS は device の burst が 2 つ（A の保留の尾が J(e) で閉じ，C は別の burst），EOB と ACK が各 2 つ，C の onset が，その試行の遅れ ± 50 sample．C が遅れて届いた（下の 3 の判定）なら INCONCLUSIVE．その場合，同じ盤の 3 が PASS（時刻どおりに届いて refuse）なら，遅れは owner の dispatch の疑いがある：流し直さず owner へ報告（owner 不具合の疑い）．
3. (f) C を e + 1 に，J(e) の後に booking．submit は J(e) の後の最初の wait の step，表示は submit − J(e) と遅れの量（late_by）．判定は次の順（最初に当たったもので決まる，`iii::late_arrival_verdict`，`n47s5::held_refused_verdict`）：(i) `COMMAND_REJECTED` が C を名指す → 時刻どおりに届いて refuse．PASS（reason 「UR-21: the burst overlaps an accepted booking」），A だけが流れる（EOB と ACK が各 1 つ）．(ii) C が受理され TIME_ERROR がない → 時刻どおりに届いたのに refuse されなかった：FAIL．(iii) C を target とする late の drop（`TIME_ERROR`，cause late，outcome drop）があり，C を名指す refuse がない → 受信か dispatch で遅れた（同じ `TIME_ERROR`）：INCONCLUSIVE「late at receipt or at dispatch」（host latency か owner の dispatch の遅れ）．(iv) それ以外の `TIME_ERROR` → FAIL．e + 1 は，時刻どおりに届けば J(e) の前でも後でも refuse される．refuse の窓は (J(e), e + off·1 µs − 2 ms]（off は C の e からの offset，サンプル単位，1 MS/s で +1 sample；J(e) = e − 5 ms なので約 (e − 5 ms, e − 2 ms]；`join_by`，`decide`）．窓の外へ出ると late として drop される（(iii)）．INCONCLUSIVE は試験を 1 回だけ流し直す．もう一度 INCONCLUSIVE なら owner へ．FAIL は遅れを測ってから owner へ．
4. (b) Session（観察．判定される geometry は 5 の raw の close）：次の burst を Stop の後の最初の sample に（`staging::stop_sample`，RM-16；表示名は「Session: next burst at the record's stop sample」）．repeat の最初の burst は時刻つき（開始の 15 ms 後）で，capture はその target − 2 ms を覆う（方法は時刻つき，30 ms 待って Stop）．PASS は admitted，faults なし，onset が，repeat の遅れ（その試行の onset，S5）± 50 sample．overlap の refuse だけなら INCONCLUSIVE（「refused at the Kernel's stop sample」）：Provider の bound は Stop の受信から決まり，Manifest に記録がないので host latency を示せない（`iii::stop_booking_verdict`，S3）．overlap 以外の理由の refuse，二つ以上の refuse，admitted でない，faults，onset の外れは FAIL．
5. (b) raw：two zeros で閉じた burst（cursor c）の後，次の burst を c+3 と c+4 に（c+2 は印字だけ，各 4 試行）．PASS は c+3 と c+4 の全試行で ACK が 2 つ，late も underflow もない．FAIL は c+3 か c+4 で TIME_ERROR か underflow．
6. (h) R5-m5 の raw 対（1–3 sample の頭を c − 1 に，c + 3 へ詰め，c + 3 に booking）：PASS は全試行で ACK が 2 つ，late も underflow もない．**これが記録が違っているかもしれない唯一の場合**．FAIL なら止めて owner へ．すべて print する．

- 注意：(h) は Session では組めない（Stop を sample 単位で置けない）．raw と timed で device の形を再現する．記録が c + 3 の booking を受け入れること自体は単体試験（`iii.rs` `a_booking_at_the_stop_is_admitted_after_a_head_the_stop_cuts`）で確かめた．
- stop：FAIL（(f)，(b)，(h) とも），TIME_ERROR，underflow，装置の詰まり → 電源を切って入れ直す．

### (e) 反復の切り替え：T4（#2 UBX → #1 OBX，TX あり，約 15 分，estimate）

**送信の前に owner に att を確認する（三つの board とも 30 dB）**．

```sh
export EZSDR_UHD_ARGS=addr=192.168.47.37 BOARD=37 EZSDR_BENCH_NIC=enp1s0f0np0 && hw hw_n47s5_repeat_switch   # #2 UBX slot A
export EZSDR_UHD_ARGS=addr=192.168.40.36 BOARD=36 EZSDR_BENCH_NIC=enp1s0f1np1 && hw hw_n47s5_repeat_switch   # 盤を替えて #1 OBX
```

- 2 行の VERDICT（untimed，timed：未来の境界）．100 kHz の repeat（1 100 sample）から 200 kHz の repeat（1 100 sample）へ切り替える．capture は switch の前に始める（S5）．
- 試験は `switches` の行（境界，state）と `T4 switch: …` の行（行，境界，seams，device の sends）を出す．
- PASS：row が `applied`，境界 b の前 5 ms から b − 500 µs まで 100 kHz，b + 500 µs から後の 5 ms まで 200 kHz（±10 kHz），b をまたぐ power が定常の 1/4 を超える，device の sends に切り替えの EOB と SOB がない（S4），TIME_ERROR と underflow なし．
- INCONCLUSIVE：境界の両側に tone がない．FAIL：row が applied でない，tone が境界の外で変わる，power が落ちる，seams が 1 以上，faults．
- 注意：loop の遅れは試行ごとに最初の repeat の onset から求める（遅れが測れなければ INCONCLUSIVE，S5）．margin 500 µs は INFERRED（loop の遅れの散らばりと DUC の立ち上がり）．
- stop：FAIL，TIME_ERROR，underflow → 電源を切って入れ直す．

### (f) 未指定の送信：T5（#2 UBX → #1 OBX，TX あり，約 10 分，estimate）

**送信の前に owner に att を確認する（三つの board とも 30 dB）**．

```sh
export EZSDR_UHD_ARGS=addr=192.168.47.37 BOARD=37 EZSDR_BENCH_NIC=enp1s0f0np0 && hw hw_n47s5_untimed   # #2 UBX slot A
export EZSDR_UHD_ARGS=addr=192.168.40.36 BOARD=36 EZSDR_BENCH_NIC=enp1s0f1np1 && hw hw_n47s5_untimed   # 盤を替えて #1 OBX
```

2 行の VERDICT（各盤）．

1. (1) untimed の repeat，Stop，untimed の repeat．二つ目は admitted で，200 kHz の tone が capture に出る．PASS：admitted，tone あり，faults なし．INCONCLUSIVE：admitted だが tone がない．FAIL：refuse．
2. (2) timed の 30 000 sample の burst A が流れている間（A の開始から 5 ms 後）に，untimed の 1 000 sample の burst．PASS：admitted，A の front（A の開始 + 30 002 sample）以降に配置，onset が applied target から，A の遅れ（A の最初の burst の onset，S5）± 50 sample．FAIL：refuse，front より前に配置，TIME_ERROR，underflow．

- stop：FAIL，TIME_ERROR，underflow → 電源を切って入れ直す．

### (g) Stop の終わり：T6（#2 UBX → #1 OBX，TX あり，約 10 分，estimate）

**送信の前に owner に att を確認する（三つの board とも 30 dB）**．

```sh
export EZSDR_UHD_ARGS=addr=192.168.47.37 BOARD=37 EZSDR_BENCH_NIC=enp1s0f0np0 && hw hw_b8_stop_end   # #2 UBX slot A
export EZSDR_UHD_ARGS=addr=192.168.40.36 BOARD=36 EZSDR_BENCH_NIC=enp1s0f1np1 && hw hw_b8_stop_end   # 盤を替えて #1 OBX
```

- 3 試行，各 1 行の VERDICT．repeat は 100 kHz の 1 000 sample，時刻つき（提出の 15 ms 後．capture は提出の 5 ms 後に始まるので，最初の burst の target − 2 ms は capture に入る），Stop は capture の開始の 70 ms 後．loop が聞かなくなった点（`heard_until`）は，repeat の最後の 100-sample window の終わりから，その試行の遅れ（最初の burst の onset，S5）を引いた root tick．edge の探索は最初の burst の onset + 1 ms から（その前の window は使わない）．edge は，最初の 20 window の平均 power の 1/4 を超える最後の window で，その後に 5 window（0.5 ms）の静かな区間が capture 内にあり，定常の power が雑音の 4 倍を超えるときだけ（雑音だけ，capture が信号で終わる，edge の前に穴がある，のときは edge なし）．PASS：repeat が admitted で refuse されず，`heard_until` が，repeat の記録上の終わり（`bursts` の行の target と sample 数）から (100 + 50) sample 以内．FAIL：refuse，または (100 + 50) sample の外（`hw_b8_stop_end` は assert して test が失敗する）．INCONCLUSIVE：edge がない，遅れが測れない，または記録上の終わりがない．FakeDevice の rehearsal は INCONCLUSIVE になる（fake の受信は平均 power が tone より大きい ramp を返すため，edge が立たない；`device.rs`）．
- 印字だけで判定しない行：submit から沈黙までの時間，`stop_bound_text`（in-flight 10 ms と記録上の終わりの比較．`radio.timing.tx_in_flight_ns` は profile の値で，INFERRED）．
- `hw` の戻り値は 0 のままでも，VERDICT の FAIL を読む．
- stop：FAIL の行は owner へ．装置の詰まり → 電源を切って入れ直す．

### (h) 送信の rate：`hw_n47_raw_tx_rate_on_an_open_streamer`（#2 UBX → #1 OBX，TX あり，約 20 分，estimate）

**送信の前に owner に att を確認する（三つの board とも 30 dB）**

```sh
export EZSDR_UHD_ARGS=addr=192.168.47.37 BOARD=37 EZSDR_BENCH_NIC=enp1s0f0np0 && hw hw_n47_raw_tx_rate_on_an_open_streamer   # #2 UBX slot A
export EZSDR_UHD_ARGS=addr=192.168.40.36 BOARD=36 EZSDR_BENCH_NIC=enp1s0f1np1 && hw hw_n47_raw_tx_rate_on_an_open_streamer   # 盤を替えて #1 OBX
```

- 盤ごとに 1 行の VERDICT（1 → 2 MS/s）．期待する PASS：A の末尾 1 ms が A の tone（100 kHz），A の burst ACK が A の排他的な終わり e の窓（e − 2 sample から e + 1 tick），B の onset が「B の tick ＋ 2 MS/s の control で測った遅れ」と同じ窓に入る（下の分解能の注意），B の最初の窓が 100 kHz，`Applied.rate == 2 MS/s`，TIME_ERROR と underflow なし，A と B の窓にそれぞれ ACK が 1 つだけ，`tx_open` が 1 回．
- B の onset は control と同じ窓の位相に置く（`n47::same_window_phase`，2026-11-08）．11-06 の #2 の INCONCLUSIVE（B の onset が −1 200，−2 200，＋2 200 tick）は，control と B の窓の位相の違いから出たと読む（INFERRED．この修正の実機の結果はまだない）．
- 分解能は窓 1 つ（25 sample，5 000 tick）．onset は窓の始まりで読むので，delta は 0 か ±5 000 tick になる．**PASS は B の onset が control の予測と同じ窓に入ったことを示す．1 000 tick の精度は示さない**（INFERRED．細かく測るには sample ごとの onset が要り，それは別の仕組み）．許容 1 000 tick は変えない．
- delta が 0 でないときは INCONCLUSIVE（delta を印字する）．許容は広げない．FAIL は止めて owner へ．
- **両盤で PASS のときだけ，送信 rate の受け入れ条件（note 47 §1）が閉じる．** 閉じるのはこの条件だけ．送信の rate を受け入れる機能そのものは別の設計段階で決める（note 47 §4 の 4：設定を拒まれた clock の扱い，再試行が Provider の booking に届く道）．owner の時間と予約の棚卸しの後で，この機能が消えることもある．

### (i) 送信中の ssh 切断：`plan/phase8/tools/ssh-drop-tx.sh`（#1 OBX が送信，#2 UBX が独立の受信機，TX あり，約 12 分，estimate）

**送信の前に owner に配線と att を確認する**（att は三つの board とも 30 dB 以上）：#1 OBX の TX/RX → att（30 dB 以上）→ splitter．splitter の一方は #1 の RX2（C3 の loop はそのまま），もう一方は #2 UBX slot A の RX2．att は splitter の前に 1 個で，両方の受信経路を覆う（#1 の RX2 にも #2 の RX2 にも 30 dB 以上）．#2 は ssh を通さず，`rx-monitor.sh` が直接受信する．

前提（この順で確かめる）：

- `ssh -o BatchMode=yes localhost true` が成功する（鍵認証．sshd は port 10022 で，owner が `~/.ssh/config` の `Host localhost` に `Port 10022` を置く．script はポートを書かない）．失敗なら止める．
- 独立の受信機は #2 の monitor（手順 2）．monitor が起動しない（最初の 1 秒の window の半分以上が drop の tone の形なら起動を拒む），quiet を読めない，または最初の 1 秒に tone が見えるなら，(i) を流さない．流すなら C2 は NOT DONE と記録し，(i) は閉じない（C1 と C3 の結果は記録する）．

手順：

1. build を温める．`hw_rx_tone_monitor` は monitor として走る試験なので，ここでは `--no-run` で image の Cargo target volume に build だけ入れる．状態ファイルの規則は device を使わずに確かめる．

```sh
cd <COMMIT の tree>                      # git status が clean であること
docker run --rm --network=host --cap-add=SYS_NICE --ulimit rtprio=99 --user "$(id -u):$(id -g)" --tmpfs /tmp:rw,size=4g \
  -v "$PWD:/work" -v ezsdr-v4-cargo-target:/cargo-target -w /work -e CARGO_HOME=/cargo-target/.cargo-home \
  ezsdr-v4-dev:uhd4.10 cargo test -q --release -p ezsdr-radio-uhd --features uhd --test hardware --no-run
plan/phase8/tools/rx-monitor-state.sh --self-check
```

2. #2 の NIC を確認する（(a) と同じ．`bench-host.sh --nic enp1s0f0np0 --subnet 47` が通ること）．#1 は silent のまま monitor を起動する．`EZSDR_MONITOR_SECONDS=3600` は，server の build が長くかかっても drop の前に monitor が終わらないため（stop file で協調的に止まるので，長くても費用はない）．

```sh
export EZSDR_UHD_ARGS=addr=192.168.47.37 EZSDR_MONITOR_SECONDS=3600
STATE=$(plan/phase8/tools/rx-monitor.sh start)   # 状態ファイルの path を出す．log は同じ場所の <state>.log
```

3. quiet を待つ（最大 60 s）．読めなければ 4 を流さず，5 で monitor を止めて log を読む．

```sh
for _ in $(seq 60); do [[ $(plan/phase8/tools/rx-monitor-state.sh "$STATE") == quiet ]] && break; sleep 1; done
```

4. ssh 切断を流す（#1 OBX．EZSDR_UHD_ARGS は #1 に戻して渡す．attenuator の確認は script が求める）．**直前に monitor が fresh な quiet を読んだときだけ走る**（`if`）．

```sh
if [[ $(plan/phase8/tools/rx-monitor-state.sh "$STATE") == quiet ]]; then
  EZSDR_DROP_BOARD=obx EZSDR_BENCH_NIC=enp1s0f1np1 EZSDR_BENCH_SUBNET=40 EZSDR_UHD_ARGS=addr=192.168.40.36 \
  EZSDR_DROP_RX_CHECK="$PWD/plan/phase8/tools/rx-monitor-state.sh $STATE" \
    plan/phase8/tools/ssh-drop-tx.sh <COMMIT> 2>&1 | tee ~/.cache/ezsdr-bench/$(date +%F)/i-ssh-drop.console.log
else
  echo 'monitor not quiet: (i) not run'
fi
```

5. monitor を止める（ssh 切断の後．C3 は #1 を開き直すので，#2 の monitor とは衝突しない）．`plan/phase8/tools/rx-monitor.sh stop`．stop file を置き，monitor が receive を止めて閉じるのを最大 10 s 待つ．終わらなければ container を名指しで止め，その旨を出す（receive が clean に閉じていない）．

- 期待する 3 行の VERDICT：
  - `VERDICT C1 the server ends the Session when the link drops: PASS: …`（server が 15 s 以内に終了し，Manifest に `client_disconnect`，attached の Lease）．
  - `VERDICT C2 the transmission stops when the link drops: PASS: …`（drop の前に monitor が tone を読み，期限より前に quiet を読む．`rx-check.log` に `rx_before_drop=tone`）．
  - `VERDICT C3 a Session after the drop sees no tone: PASS: …`（`hw_noise_floor_receive`：drop の tone の形（`is_drop_tone_window`：coherence 0.9 超，100 kHz ± 20 kHz）で，平均電力が 4 LSB の振幅を超える window が 1 % 未満．行に最大の tone の形の window の振幅（LSB）を出す）．
  - C3 は Session の既定の受信 gain 0 dB に頼る（`receive_spec` は gain を固定しない．INFERRED）．
- exit 0 は C1・C2・C3 がすべて PASS のときだけ．
- INCONCLUSIVE：C1 は server の終了時刻が読めないとき，drop の前に server が終わっていたとき，Manifest に attached の `client_disconnect` がないとき．C2 は drop の前に tone が読めないとき（配線と att を見直す），または monitor の state が読めなかったとき（`unavailable`）．C3 は受信機が tone を返すと走らない（NOT DONE）．
- 注意：tone が止まったことは，clean な end of burst と FPGA の飢えを区別しない．RF の出力が 0 であることも示さない（LO の漏れが残りうる）．monitor の判定（`common/tone.rs` の `carries_drop_tone`）は，window の coherence が 0.9 を超え，周波数が 100 kHz ± 20 kHz にあり（`is_drop_tone_window`．125 kHz の格子点は外れる），power が最初の 1 秒の noise floor の 4 倍を超えること．1 % 以上の window がそうなら，その 200 ms は tone．起動は，最初の 1 秒の window の半分以上が drop の tone の形なら拒む（疎らな coherent window では拒まない）．200 ms の block の最後の sample が，その行を書く時刻の device 時刻より 300 ms を超えて遅れていれば，その行は unknown．ordinary な noise と 0.5 LSB の量子化 noise は，この判定で tone にならない（`common/tone.rs` の試験）．0.3〜0.4 LSB の量子化 noise は，lattice の window（窓の lag 積がすべて 45°）が 125 kHz で coherence 1 を読む．周波数の幅が ±25 kHz だったときは shape の window が 800 のうち平均約 6 個になり，1 % の bar（8 個）を超える run が約 3 割出た．±20 kHz で 125 kHz は外れ，平均約 0.3 個になる（シミュレーション，INFERRED）．DDC の後の相関した noise や ±2 の値は別の角度を作るので，C3 だけは二重の守りとして，shape に加えて平均電力が 4 LSB の振幅を超える window だけを tone と数える（`quiet_check`，`QUIET_CHECK_MIN_POWER`）．loopback の tone は約 −49 dBFS（INFERRED：`bench-results.md:27-28` から）で，この床より約 30 dB 上．C3 の verdict は最大の tone の形の window の振幅（LSB）を出すので，bench で level が残る．**未確認**：bench の noise 床が 0.3〜0.4 LSB のときの C3 の実測（P5〜P7 は雑音の coherence が高く INCONCLUSIVE だった）．）
- stop：C1 FAIL（15 s 後も server が動いていた）は owner へ．後始末の後も `docker ps` に `ezsdr-drop-` の container が残るなら owner へ．monitor の container が残るなら `rx-monitor.sh stop`．PID でない kill はしない．
- `EZSDR_DROP_WAIT=sleep`（server が `advance` の中にいるときの切断）と `EZSDR_DROP_CUT=kill`（server の死）は，この節の下の「#89 の後」の節．

### 時間の合計（estimate）

| ブロック | 内容 | 機材 | 時間 |
|---|---|---|---|
| (a) | host と装置の確認（TX なし） | #2 → #1 | 約 10 分 |
| (b) | 回帰（T1 の 9 試験） | #2 UBX，#1 OBX | 約 40 分 |
| (c) | 前線（T2：front 12 行と raw 288 行） | #2 UBX，#1 OBX | 約 25 分 |
| (d) | 保留の尾と Stop の領域（T3，6 行） | #2 UBX，#1 OBX | 約 20 分 |
| (e) | 反復の切り替え（T4，2 行） | #2 UBX，#1 OBX | 約 15 分 |
| (f) | 未指定の送信（T5，2 行） | #2 UBX，#1 OBX | 約 10 分 |
| (g) | Stop の終わり（T6，3 行） | #2 UBX，#1 OBX | 約 10 分 |
| (h) | 送信の rate（開いたままの streamer，2 盤） | #2 UBX，#1 OBX | 約 20 分 |
| (i) | 送信中の ssh 切断（3 行の VERDICT，#2 の monitor を含む） | #1 OBX，#2 UBX（受信） | 約 12 分 |
| **合計** | 盤の交換と電源 cycle，初回の build を含まない | | **約 162 分（約 2 時間 42 分）** |

### 閉じ方と記録

- **#78 と #70**：2026-11-06 に閉じた（handoff §1）．この節の (b) の FAIL は回帰として owner へ報告する．issue の開き直しは orchestrator．
- **段階 5 の検証**：(c)，(d)，(e)，(f) の VERDICT と (g) の VERDICT は，この節の結果として記録する．閉じる判断は orchestrator．
- **送信の rate の受け入れ条件**（note 47 §1）：(h) が両盤で PASS．閉じるのはこの条件だけで，機能の設計（note 47 §4 の 4）は別．
- **ssh 切断**：(i) の C1・C2・C3 が PASS．monitor が起動しなければ NOT DONE（閉じない）．

### 流した後

- orchestrator に返すもの：commit，各ブロックの VERDICT 行（log の path），(b) の表の TIME_ERROR の数（case ごと），(c)1 の 12 行，(c)2 の raw 表（288 行，rate・n・gap・complete／incomplete・late の数），(d) の 6 行，(e) の 2 行と `switches` の行，(f) の 2 行，(g) の 3 行と `heard_until` − 記録上の終わり，(h) の 2 行と A の ACK の e からの差・B の onset の delta（tick），(i) の 3 行と `docker ps` の残り，#2 の monitor の state file と log，電源 cycle の有無．
- repo へ写すのは，owner が確認したものだけ．log は `~/.cache/ezsdr-bench/<日付>/` に残す．ただし (i) の script の記録（`drop.log`，`rx-check.log`，`driver.log`）は `~/ezsdr-bench/<日付>/ssh-drop-*/` に，monitor の state file・log と console の log は `~/.cache/ezsdr-bench/<日付>/` に残る．両方を報告に書く．

## <DATE> の手順（段階 F の後：時刻で決める前線と送信の rate の下限）

`<COMMIT>` は段階 F（`reviews/stepF-*`）が `main` に入った commit．結果は bench-results.md に書く（orchestrator）．書いていないことは「未確認」．出典：[bench-results.md](bench-results.md) の「2026-11-10」（UHD だけの掃引と owner の決定），[design/07](../../design/07-radio-model.md) RM-15・RM-16，[design/18](../../design/18-uhd-radio.md) UR-22・UR-23・UR-33，KL-36・KL-40．

規則（記録，uhd-tx，FakeDevice で同じ）：32 sample 以下の閉じた device burst（1〜3 は 4 に詰める）の後の次の安全な開始は，閉じた send の排他的な終わり＋g，g = max(3, ⌈15 µs × rate⌉)．ほかの閉じの後は＋3（長い頭・継ぎの前線は payload の終わり＋4，Stop の境は＋5）．送信の rate は 1 MS/s 以上．

| rate | 1 MS/s | 2 MS/s | 2.857 MS/s（N = 70） | 10 MS/s | 100 MS/s | 200 MS/s |
|---|---|---|---|---|---|---|
| g（sample） | 15 | 30 | 43 | 150 | 1500 | 3000 |

### 構成と順番

- 機材，接続，att は 2026-11-10 と同じ（#2 X300＋UBX slot A → #1 X300＋OBX slot A，ループバックの 30 dB，基準は内部）．試験は slot A だけ．
- **送信の前に owner に att を確認する**（毎回）．送信の rate は 200 MS/s まで（ケーブルのループバックに限る，owner 2026-11-10）．bench の envelope は送信の channel ごとに ±max(rate, 2 MS/s)/2（RM-19 は中心 ± rate/2 を見る，owner 2026-12-27）．
- 共通の準備（`hw` の関数，log の置き場，stop の規則）は「note 47 段階 5 の後」の節と同じ．
- 時間は estimate．tone が時間で決まる（10 ms）ので，(c)1 は前より長い．

### (a) host と装置の確認（送信なし）

「note 47 段階 5 の後」の (a) と同じ．`uhd_usrp_probe` の serial，FPGA 39.3，slot A の board，frame 8000．開くときの `Reference Clock PLL failed to lock` は一度だけ開き直し，続けて出たら電源を入れ直す（2026-11-10 は #2 で 3 回，#1 で 2 回）．

### (b) 回帰：T1 の 9 試験（TX あり）

「note 47 段階 5 の後」の (b) と同じ試験と同じ盤の順．期待の変わった所：
- `hw_b8_burst_one_sample_after_a_burst`：30 000 sample の burst の後，end＋3 は受付で拒否（`UR-21: the burst overlaps an accepted booking`），end＋4 は TIME_ERROR なしで鳴る（前は end＋1 と end＋2）．
- `hw_b7_session_loopback`：envelope の外への同調し直しは 1.5 GHz（すべての band の外であることを送信の前に assert）．
- ほかの 7 試験の期待は変わらない（段階 F で全 hardware 試験を点検した．B は頭や前の burst から十分離れているか，継ぎの規則で決まる）．

### (c) 前線（TX あり）

```sh
export EZSDR_UHD_ARGS=addr=192.168.47.37 BOARD=37 EZSDR_BENCH_NIC=enp1s0f0np0 && run_all \
  hw_n47s5_front_after_a_short_burst hw_n47s5_long_b_after_a_short_head_gap_below_and_at_the_front \
  hw_n47s5_a_long_close_at_100_and_200_msps hw_n47s5_raw_front_gaps                         # #2 UBX slot A
export EZSDR_UHD_ARGS=addr=192.168.40.36 BOARD=36 EZSDR_BENCH_NIC=enp1s0f1np1 && run_all \
  hw_n47s5_front_after_a_short_burst hw_n47s5_long_b_after_a_short_head_gap_below_and_at_the_front \
  hw_n47s5_a_long_close_at_100_and_200_msps hw_n47s5_raw_front_gaps                         # 盤を替えて #1 OBX
```

- (c)1 `hw_n47s5_front_after_a_short_burst`：n ∈ {1, 2, 3, 4, 10, 32} × 6 rate = 36 行．予約は頭の詰めた終わり＋g．PASS：admitted，TIME_ERROR と underflow なし，BurstAck が 3 つ，tone の onset が予約から遅れ ± 50 sample．
- N-H1 `hw_n47s5_long_b_after_a_short_head_gap_below_and_at_the_front`（raw，6 rate）：gap g で長い B が鳴る（BurstAck 2，late と underflow なし）．gap g − 1 は印字だけ．
- `hw_n47s5_a_long_close_at_100_and_200_msps`：20 000 sample の Session の burst の閉じ（保持した尾＋0）の 3 sample 後に次の burst．PASS は閉じの形どおりで両方の ACK，late と underflow なし．形が違えば INCONCLUSIVE．**200 MS/s の＋3 は測った最小（余裕 0）**．FAIL なら止めて owner へ（＋3 の値を諮り直す）．
- (c)2 `hw_n47s5_raw_front_gaps`：観測だけ（6 rate の表）．
- stop：(c)1 の FAIL，想定外の TIME_ERROR，装置の詰まり → 電源を入れ直し owner へ．

### (d) 保留の尾と Stop の領域：T3（TX あり）

```sh
export EZSDR_UHD_ARGS=addr=192.168.47.37 BOARD=37 EZSDR_BENCH_NIC=enp1s0f0np0 && hw hw_n47s5_held_tail_and_stop   # #2
export EZSDR_UHD_ARGS=addr=192.168.40.36 BOARD=36 EZSDR_BENCH_NIC=enp1s0f1np1 && hw hw_n47s5_held_tail_and_stop   # #1
```

- (f) の 3 行：J(e) の前の継ぎは一つの device burst．J(e) の後の C は e＋4（前は e＋2）で別の burst．e＋1 は受付で拒否．
- (b) raw：two zeros の閉じ（cursor c）の後は c＋5 で判定（c＋3・c＋4 は印字だけ）．
- (h) R5-m5：Stop が c − 1 で切った 1〜3 sample の頭（c＋3 まで詰める）の後，c＋3＋g に予約（rate ごと）．PASS は全試行で ACK 2，late と underflow なし．
- Session の行は INCONCLUSIVE のまま（Provider の境が記録にない，前と同じ）．

### 閉じ方と記録

- **#81**：(c)1 の 36 行と N-H1 が両盤で PASS なら閉じる．
- **#82**：(d) の R5-m5 が両盤の全 rate で PASS なら閉じる．
- **＋3 の余裕**：`hw_n47s5_a_long_close_at_100_and_200_msps` が両盤で PASS．FAIL なら owner に値を諮る．
- (b) の FAIL は回帰：止めて owner へ．

### 流した後

orchestrator に返すもの：commit，各試験の VERDICT 行と log の path，(c)1 の 36 行，N-H1 の行（gap g − 1 と g），長い閉じの行（形と ACK），(c)2 の表，(d) の行，電源の入れ直しの有無．log は `~/.cache/ezsdr-bench/<日付>/`．

## <DATE> の手順（#89 の後：client が去ったら，待っている request の中でも Session が終わる）

`<NEW>` は #89（S1〜S3）が `main` に入った commit．`<OLD>` は `8dd1016`（#89 の前）．結果は bench-results.md に書く（orchestrator）．書いていないことは「未確認」．出典：[design/16](../../design/16-easy-api.md) EA-15・EA-16，[design/06](../../design/06-kernel-coordinator.md) KC-36，[KNOWN_LIMITATIONS.md](../../KNOWN_LIMITATIONS.md) KL-43，この文書の (i)（2026-11-09 の ssh 切断，server が idle のとき）．

目的：ssh が切れたとき server が `advance`（`sdr.sleep`）の中にいても Session が終わり，送信が止まること．(i) は idle の server しか調べていなかった．もう一つ，server が cleanup なしで死んだ後 X300 がどう止まるか（E9：INFERRED．repeat は host から供給される（KL-5）ので，samples が尽きて止まるはず．記録はまだない）を測る．**測るだけで，E9 の値を規則にはしない**．server の fail-stop（入力が終わって N 秒で exit する．A1）を足すかどうかは，E9 の結果を見て orchestrator と owner が決める．

### 構成と順番

- (i) の配線と同じ（二台を同時につなぐ）：#1 OBX の TX/RX → att（30 dB 以上）→ splitter．splitter の一方は #1 の RX2（C3 の loop），もう一方は #2 UBX slot A の RX2．att は splitter の前に 1 個で，両方の受信経路を覆う．#2 は ssh を通さず，`rx-monitor.sh` が直接受信する．
- **送信の前に owner に配線と att を確認する**（毎回．script は `yes` を求め，答えがなければ docker にも device にも触れずに止まる）．三つの run は一つの session で続けて流す．順は (i-a) → (i-b) → (ii)．
- 前提と monitor の起動は (i) の手順 1〜3 と同じ（`ssh -o BatchMode=yes localhost true`，`rx-monitor.sh start`，quiet を待つ）．**新しい client は server を自分の session で起動する**（`start_new_session`）ので，ssh の wrapper は prompt を出してはいけない．wrapper は `ssh -T -o BatchMode=yes` のまま．
- どの run も，直前に monitor が fresh な quiet を読んだときだけ走る．run の間に `rx-monitor-state.sh "$STATE"` が quiet を返すのを待つ（最大 60 s）．
- server と Python の client は `<COMMIT>` の tree から（script が snapshot を取る）．driver と relay は，いま走らせている tree のもの．だから (i-a) は **旧い server と旧い client に新しい driver** を使う．これが比べたい組である．
- 試験の前に（送信しない）：`python3 plan/phase8/tools/ssh-drop-driver.py --self-check`，`python3 plan/phase8/tools/ssh-drop-relay.py --self-check`，`bash -n plan/phase8/tools/ssh-drop-tx.sh`，`bash plan/phase8/tools/ssh-drop-tx.sh --self-check`（E9 の判定を stub の docker・受信機・時計で調べる．装置も docker も ssh も要らず，数秒で終わる．`all cases pass` が出ること）．

### 変数の意味

- `EZSDR_DROP_WAIT=sleep`：driver が `sdr.sleep(hold)` で待つ．server は drop のとき一つの `advance` の中にいる．`time`（既定）は `time.sleep`：server は idle．
- **evidence**（relay）：ssh の前に relay（`ssh-drop-relay.py`）が置かれ，client が書く request の header ごとに時刻と op を `$OUT/to-server.log` に書く．`sleep` では，drop の直前の request が `advance` で，drop の 1 s 以上前に書かれ，driver の `wait-start` より後であるとき，server が `advance` の中にいたと見なす（INFERRED：idle の server は frame を µs で取る）．無ければ C1 と C2 は `INCONCLUSIVE: no evidence that the server was inside advance at the drop: …`（本来の判定は括弧に残る）．
- **hold の余裕**（F7）：drop の時に `sleep` の残りが 30 s 未満なら（15 s の期限に 15 s を足す）C1 と C2 は INCONCLUSIVE．既定の hold 120 s，settle 5 s なら残りは約 115 s．`EZSDR_DROP_HOLD` を変えるときは，settle と monitor の確認を足しても 30 s 以上残ること．
- `EZSDR_DROP_CUT=kill`：local の ssh client を殺す代わりに server の container を `docker kill` する（server が cleanup なしで死ぬ）．C1 と C2 の代わりに `VERDICT E9 …` を出す．`EZSDR_DROP_RX_CHECK` が要る．
- **E9 の起点**：container が止まった時刻．Docker の `State.FinishedAt`（daemon が記録した exit の時刻．プロセスの死より数 ms 遅れる，INFERRED）を使い，読めなければ container を止めた command（`docker kill` / `docker stop`）が返った時刻を使う（死より後なので，E9 を最大でその command の遅れだけ短く数える）．行にどちらかが書かれる．**起点を出すのは，`docker inspect` が `running=false` を読んだ container だけ**：動いている，または inspect できないときは起点がなく，E9 は測らない．誤差は，括弧つきの行では最後の tone の読みと最初の quiet の読みの間の幅（行が ms で書く．読めなかった読みが間にあれば，monitor の分解能 1 s より広い）．emergency stop の E9 は `docker stop -t 2` が返った後の時刻から数える（stop の待ちの最大 2 s は含まない）．
- `docker kill` と `docker stop` を container 名（`ezsdr-drop-…`，一つに決まる）に対して使うのは，「PID でない kill はしない」の唯一の例外である（既存の emergency stop と同じ）．名前の pattern による kill はしない．
- **E9 の保証**：測定の行は，container が止まったと確認できた後にだけ出て，次の二つのどちらかだけ（ほかは INCONCLUSIVE）：(1) 括弧つきの行（`ended after …`）は，止まった後に読んだ最後の tone と最初の quiet の時刻を書き，その幅を誤差として書く．(2) 上限の行（`ended by +N ms (upper bound: no tone was read after …; the last tone was read before it)`）は，止まった後の最初の読みがすでに quiet だったもので，tone の読みは死の前のものしかない．tone が死より前に止まっていたかもしれないので，E9 は N ms 以下，という上限だけを言う（A1 の判断には上限で足りる）．読めなかった読み（`unavailable`）は quiet に数えない．`was still on 60 s after` は，60 s の窓の最後の読みが tone のときだけ出る．それ以外はすべて `VERDICT E9 INCONCLUSIVE: …` で，測定ではなく，exit は 0 でない：kill の前に tone が読めなかった，`docker kill` が失敗した，**container が止まったと確認できなかった**（`the container was not confirmed stopped: state …`．server がまだ動き，装置がまだ送信しているかもしれない．stderr の警告を owner に伝える），tone を読んだ後で受信機が窓の終わりまで読めなかった（`the tone was last read at +N ms and the receiver was unreadable after it`），60 s の間一度も読めなかった．emergency stop の `docker stop` が失敗したときも stderr に出て，exit は 0 でない．

### (i-a) `<OLD>`（`8dd1016`）で `sleep`：FAIL が期待（#1 OBX が送信，#2 が受信，TX あり，約 12 分，estimate）

```sh
if [[ $(plan/phase8/tools/rx-monitor-state.sh "$STATE") == quiet ]]; then
  EZSDR_DROP_WAIT=sleep EZSDR_DROP_BOARD=obx EZSDR_BENCH_NIC=enp1s0f1np1 EZSDR_BENCH_SUBNET=40 EZSDR_UHD_ARGS=addr=192.168.40.36 \
  EZSDR_DROP_RX_CHECK="$PWD/plan/phase8/tools/rx-monitor-state.sh $STATE" \
    plan/phase8/tools/ssh-drop-tx.sh 8dd1016 2>&1 | tee ~/.cache/ezsdr-bench/$(date +%F)/89-ia.console.log
fi
```

- 期待：`VERDICT C1 …: FAIL: server container … still running 15 s after the link dropped`（server は `advance` の中で ssh の切断を知らない），`VERDICT C2 …: FAIL: the tone was still on the independent receiver at +… s, the last reading before the 15 s deadline`．C3 は受信機の最後の読みが tone でなければ走る．exit 1 になるのが正しい．
- INCONCLUSIVE になったら（evidence または hold の余裕）流し直す．FAIL でないなら，旧い commit で #89 の穴が再現しなかった：owner へ（設計の前提が崩れる）．
- **E9 の最初の data point**（追加の run なし）：C1 と C2 を出した後，script は動いている server を `docker stop -t 2` で止める（PID 1 は handler のない SIGTERM を無視するので，実際は最大 2 s 後の SIGKILL．INFERRED）．これは host の unclean な死そのものなので，C2 が tone のままだったとき，script は container が止まったと確認できた後にだけ受信機を読み続け，`VERDICT E9 the tone on the independent receiver ended after the emergency docker stop …, counted from …`（最後の tone と最初の quiet の時刻と幅，ms，stop から．最初の読みが quiet なら上限の行 `ended by +N ms (upper bound: …)`）か，60 s 後も tone のままという行（最後の読みが tone のとき），または INCONCLUSIVE の行を出す．止まったと確認できなければ測らない．誤差は行が書く幅．
- 60 s たっても tone が残るなら，device はまだ送信しているかもしれない：**owner に伝える**．host からは止められない（server は死んでいる）．止めるのは USRP の電源を入れ直すことで（その前に `docker ps` と monitor の log を残す），新しい UHD の session を開くのは owner の言葉があるときだけ．

### (i-b) `<NEW>` で `sleep`：PASS が期待（同じ配線，約 12 分，estimate）

```sh
if [[ $(plan/phase8/tools/rx-monitor-state.sh "$STATE") == quiet ]]; then
  EZSDR_DROP_WAIT=sleep EZSDR_DROP_BOARD=obx EZSDR_BENCH_NIC=enp1s0f1np1 EZSDR_BENCH_SUBNET=40 EZSDR_UHD_ARGS=addr=192.168.40.36 \
  EZSDR_DROP_RX_CHECK="$PWD/plan/phase8/tools/rx-monitor-state.sh $STATE" \
    plan/phase8/tools/ssh-drop-tx.sh <NEW> 2>&1 | tee ~/.cache/ezsdr-bench/$(date +%F)/89-ib.console.log
fi
```

- 期待：C1 PASS（server が 15 s 以内に終了し，Manifest に `client_disconnect`，attached の Lease．`termination.at` は sleep の終わりより前），C2 PASS（期限の前に quiet），C3 PASS．exit 0．
- 参考：(i)（2026-11-09，idle）では，切断から server の終了まで 1 s 未満，受信機は +0 s（1 s 単位）で quiet だった．`Provider::stop` は #1 で約 104 ms（同じ run の Manifest の `timing` の stop の行：at 1479191981，done 1500026409，200 MHz の root tick．VERIFIED，標本 1）．この run がそれと同程度なら，cut の待ちは stop の長さに足されていない．
- FAIL は owner へ（#89 の直しが効いていない）．INCONCLUSIVE なら流し直す．

### (ii) `<NEW>` で `kill`：E9 の測定（同じ配線，TX あり，約 12 分，estimate）

```sh
if [[ $(plan/phase8/tools/rx-monitor-state.sh "$STATE") == quiet ]]; then
  EZSDR_DROP_CUT=kill EZSDR_DROP_BOARD=obx EZSDR_BENCH_NIC=enp1s0f1np1 EZSDR_BENCH_SUBNET=40 EZSDR_UHD_ARGS=addr=192.168.40.36 \
  EZSDR_DROP_RX_CHECK="$PWD/plan/phase8/tools/rx-monitor-state.sh $STATE" \
    plan/phase8/tools/ssh-drop-tx.sh <NEW> 2>&1 | tee ~/.cache/ezsdr-bench/$(date +%F)/89-ii.console.log
fi
```

- repeat が鳴っている間に server の container を `docker kill`（SIGKILL）する．EOB も Manifest もない．出る行：`VERDICT E9 the tone on the independent receiver ended after the death of the server container by docker kill, counted from …: the last tone was read at +… ms, the first quiet reading at +… ms (the bracket is … ms wide: the error)`，または上限の行 `… ended by +N ms (upper bound: no tone was read after …; the last tone was read before it)`（止まった後の最初の読みが quiet．E9 は N ms 以下としか言えず，A1 の判断にはそれで足りる），または `… was still on 60 s after …`．C1 と C2 は出ない．C3 は quiet の後に走る．exit 0 は E9 が quiet を読み，C3 が PASS のとき．`VERDICT E9 INCONCLUSIVE: …`（上の「E9 の保証」の各場合）は測定ではない：配線か送信か受信機を直して流し直す（exit 1）．container が止まったと確認できないときは，装置が送信中かもしれないので先に owner に伝える．
- 読み方：E9 の終わりが (i-b) の C2 の時刻と同程度なら，ホストが死んでも装置は短い時間で止まる．数秒以上かかる，または 60 s 後も tone なら，KL-43 の (b) の「samples が尽きて止まる」は成り立たない：A1（server の fail-stop）の採否の材料になる．どちらでも，tone が止まったことは，clean な end of burst と FPGA の飢えを区別しない．RF の出力が 0 であることも示さない（LO の漏れが残りうる）．
- **E9 の条件を書く**（AGENTS §9 の bench の値）：rate は 1 MS/s，tone 100 kHz，1 GHz，振幅 0.4，#1 OBX，一回の run．ほかの rate や board に当てはめるには掃引の計画が先（境の近くで 1 セル 10 回以上）．
- 60 s たっても tone が残るなら，device はまだ送信しているかもしれない：**owner に伝える**．止めるのは USRP の電源を入れ直すことで，新しい UHD の session を開くのは owner の言葉があるときだけ．

### 閉じ方と記録

- **#89**：(i-a) が FAIL（旧い commit で穴が再現），(i-b) の C1・C2・C3 が PASS．monitor が起動しなければ NOT DONE（閉じない）．
- **E9**：(ii) の行と (i-a) の stop の後の行を bench-results.md に書く（条件つき）．A1 の採否と KL-43 の (b) の文は，その後に orchestrator と owner が決める．
- stop：(i-b) の C1 FAIL，後始末の後も `docker ps` に `ezsdr-drop-` の container が残る，E9 で 60 s 後も tone，または container が止まったと確認できない（`not confirmed stopped`，`emergency docker stop … failed`）→ owner へ．monitor の container が残るなら `rx-monitor.sh stop`．PID でない kill はしない（container 名への `docker kill` / `docker stop` は上の例外）．

### 流した後

orchestrator に返すもの：`<NEW>` の commit，(i-a)・(i-b)・(ii) の VERDICT 行（C1，C2，C3，E9）と log の path，`drop.log`（`entry evidence` の行を含む）と `to-server.log`，`rx-check.log`，`docker ps` の残り，#2 の monitor の state file と log，電源 cycle の有無．log は (i) と同じ場所（`~/ezsdr-bench/<日付>/ssh-drop-*/` と `~/.cache/ezsdr-bench/<日付>/`）．raw は bench/ の規則（AGENTS §9）で private repo の release へ．

## 2026-11-15 の項目：#67 の raw probe `hw_67_stop_before_origin`（origin より前の untimed stop と close，受信のみ，TX なし，約 5 分 / 台，estimate）

問い：[#67](https://github.com/k3komatsu/Ez-SDRv4/issues/67)。uhd-rx は，遠い origin に timed start を積んだ後 `Provider::stop` が来ても，spec 22 VH-6（#56）により origin を過ぎてから untimed stop するので，origin が 1 s より遠いと join に間に合わない。`Provider::stop` が始まったら origin を待たない修正は，**origin より前に untimed stop または close された streamer を X310 が安全に扱う**ときだけ成り立つ。既存の `hw_56_stop_between_starts` と `hw_56_stop_lag` はどちらも origin の後に止めるので，この問いに答えない（`~/.cache/ezsdr-fixes/2026-11-13-bench/procedure.md` §0-2）。

- **UHD 4.10 の読み（VERIFIED，v4.10.0.0 の source，Sol の code review）**：X310 の RX core は **STOP が acquisition-command FIFO を bypass して clear する**（origin を待っている timed start も消える）。よって `stop_before_origin` は **PASS するはず**（予想であって結果ではない）。「untimed の command は timed の command の後ろで待つ」という一般則は，この acquisition STOP には当てはまらない（[FIFO の扱い](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/fpga/usrp3/lib/rfnoc/blocks/rfnoc_block_radio/radio_rx_core.v#L163-L184)，[待ち状態での STOP](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/fpga/usrp3/lib/rfnoc/blocks/rfnoc_block_radio/radio_rx_core.v#L524-L550)）。**`close` は STOP を送らない**（streamer の destructor は graph の接続を外すだけ：[destructor](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/host/lib/rfnoc/rfnoc_rx_streamer.cpp#L109-L114)，[切断 callback](https://github.com/EttusResearch/uhd/blob/v4.10.0.0/host/lib/usrp/multi_usrp_rfnoc.cpp#L340-L354)）ので，`close_before_origin` の結果が**本当の問い**である。新しい streamer が静かでも，古い acquisition が取り消されたことの証拠にはならない：origin + 500 ms まで観測して初めて意味を持つ。

- **TX なし**：受信だけ（RX2，gain 0，1 GHz）で，`tx_open` も送信もしない。att の確認は要らない（配線は他の項目のままでよい）。
- 流し方（`hw` は上の節の定義。`BOARD` と NIC は機材ごと）：

  ```sh
  export EZSDR_UHD_ARGS=addr=192.168.47.37 BOARD=37 EZSDR_BENCH_NIC=enp1s0f0np0 && hw hw_67_stop_before_origin   # #2 UBX
  export EZSDR_UHD_ARGS=addr=192.168.40.36 BOARD=36 EZSDR_BENCH_NIC=enp1s0f1np1 && hw hw_67_stop_before_origin   # #1 OBX
  ```

  結果は単独で log に出る（記録 suite には入れていない）。`grep -h 'VERDICT\|N67 cell\|TRACE n67\|EZSDR-INFRA' <log>`（`EZSDR-INFRA` は 15 分の上限を越えた hang の印）。
- 構成：1 GHz，rate 1・10・100 MS/s，rate ごとに 3 つの cell × 10 trial（trial ごとに cell を順に回す），**計 90 trial**。1 trial は 1 本の streamer で次を行う。
  - `stop_before_origin`：`rx_start(at = now + 2 s)`，約 100 ms 読む（何も来ないはず），untimed `rx_stop`（呼び出しの入りと戻りの device 時刻を別々に記録する），origin + 500 ms まで読む，同じ streamer で新しい origin（100 ms 先）に `rx_start`，最初の block を見る。
  - `close_before_origin`：同じだが stop の代わりに `close_streams()` の後 `rx_open` し直し（新しい streamer は start しない），その streamer で origin + 500 ms まで読む。
  - `stop_after_origin`（control，VH-6 の今の道）：`rx_start(at = now + 300 ms)`，origin + 100 ms まで読み（block が来るはず），untimed `rx_stop`，origin + 500 ms まで読む，新しい start。
  - どの trial も最後に untimed `rx_stop` と drain（2 回続けて timeout で quiet）をして次へ。
- **VERDICT**（`VERDICT n67 <cell> <rate> MS/s trial <i>: …`，定義は `iii::cancel_trial_verdict`）：
  - PASS：遠い origin の cancel の呼び出しが **origin より前に戻り**，cancel の後に block が 1 つも来ず（control だけは停止した stream の尾として戻りの後 2 ms まで許す。取り消した start には尾の許容はない），観測が origin + 500 ms まで届き，新しい start の最初の block の tick が新しい origin とちょうど一致し，samples が有限で全 0 でない。cancel の latency（入りから戻りまで）は**全 trial の TRACE と PASS の行に出る**。
  - FAIL：呼び出しの失敗（`time_now` の失敗を含む），または samples と timeout 以外の `rx_recv` の結果（`LateCommand`，`Overflow` など），**遠い origin の cancel が origin の後に戻った（`cancel returned after the origin`）**，遠い origin の cancel の前に block が来た，cancel の後の block（遠い origin の 2 variant は 1 つでも，control は尾の 2 ms を過ぎたもの），新しい start の最初の block が origin と違う，samples が全 0 か非有限，cleanup の drain が 3 s で静かにならない。
  - INCONCLUSIVE：control が stop の前に block を出さなかった，観測が origin + 500 ms に届かなかった，または新しい start の block が 2 s 待っても来ない（stream が戻らない）。
  - この probe は streamer の leak を見ない：device は全 trial を通して 1 つで，`uhd_kept_count` は device の drop しか数えないので，trial ごとの streamer の leak の証拠にならない（検査から外した）。
  - **hang**：device の**一生全体**（開く・設定する・90 trial・destructor・失敗の unwind）が **15 min** を過ぎると `EZSDR-INFRA:` の行を書いて abort する（UHD の呼び出しは中断できない。期待は約 5 分）。trial ごとの bound はない。hang した trial の VERDICT 行はない。X310 が戻らなければ電源の入れ直しが要るかもしれない：owner へ。
- 最後に cell ごとの `N67 cell <cell> <rate> MS/s: n PASS, n FAIL, n INCONCLUSIVE of 10`。FAIL が 1 つでもあれば test は失敗する（exit 1）。INCONCLUSIVE だけなら `test result: ok` で終わるので，cell の行を必ず読む。`TRACE n67 {json}` は trial ごとの tick 列（origin，`cancel_entered`，`cancel_returned`，`cancel_latency_ms`，`observed_to`，late の最初と最後，新しい origin との差，errors）。
- #67 への読み方（**結果は bench-results.md に書く（orchestrator）。条件を超えて一般化しない：1 GHz，この 3 rate，origin 2 s，1 cell 10 trial，この board**）。まず **trial の FAIL と「cancel が安全でない」という証拠を分ける**：
  - `Overflow`，`LateCommand`，host の scheduling（`time_now` の失敗，100 MS/s で host が追いつかない）は観測を無効にする：#67 については INCONCLUSIVE として読む（test の VERDICT は厳しく FAIL のまま）。**証拠になるのは，取り消した start の位置から来た block と，位置のずれた次の start だけ**。「新しい block が来ない」は壊れた証拠ではない（INCONCLUSIVE）。`cancel returned after the origin` は cancel の呼び出し自体の証拠（stop や close が origin まで戻らないなら，#67 の join には役に立たない）だが，host が止まっていたのが原因でないか latency を見て確かめる。
  - control が通っていても，他の trial の一時的な overload を除外したことにはならない。cell の 10 trial を見て，FAIL の理由を VERDICT の行で確かめる。
  - `stop_before_origin` と `close_before_origin` が全 rate で 10/10 PASS：origin の前の untimed stop と close を X310 は安全に扱う。ただし close の PASS は「開き直した streamer が静かで，次の start が origin どおり」を示すだけで，古い start の出力がその streamer に届く場合にだけ取り消しの証拠になる（INFERRED，未確認）。`Provider::stop` の後に origin を待たない shutdown が許される（設計は orchestrator と owner が決める）。
  - `stop_before_origin` が FAIL（cancel の後 origin で block が来る）：積んだ start は untimed stop で消えない。VH-6 のとおり origin を待つしかない（または別の取り消し方が要る）。UHD の読みと食い違うので，source と照らして orchestrator へ。
  - `close_before_origin` だけが FAIL：close は安全でない。stop は安全。
  - どちらかで次の start が誤った位置（block がある）：origin 前の cancel が streamer か device の状態を壊した証拠。block が来ないだけなら INCONCLUSIVE で，再現を見る。
  - `stop_after_origin`（control）が FAIL か INCONCLUSIVE：条件が成り立っていない（100 MS/s で host が追いつかず `Overflow`，新しい start が origin からずれる，など）。同じ rate の他の cell を読まない。`TRACE` の `next_offset_ticks` が control でも 0 でないなら，それは #67 と関係がない。

## 2026-11-15 の手順（#67 の probe に加えて：受信 restart の zeros の掃引，#75 の probe，open-flush の掃引）

> stage 4 の値のための計測（S2・T200・S5・S4）は，この下の「2026-11-15 の手順（stage 4 の値のための計測…）」の節．

出典：`~/.cache/ezsdr-fixes/2026-11-13-rxzeros/options.md` §4（掃引の計画）と末尾の owner の決定（direction D），`~/.cache/ezsdr-fixes/2026-11-13-n75/options.md`（#75）§2.4 と owner の決定（(3) は下の open-flush の掃引の後に enable），`crates/ezsdr-radio-uhd/tests/common/bench1115.rs`（cell の表・summary・verdict・決定の規則はここ，非 device の試験は default の suite と FakeDevice の rehearsal）．**どれも結果は bench-results.md に書く（orchestrator）．書いていないことは「未確認」．** 4 つの試験は `hw` で単独に流せる（記録 suite には入れていない）．いずれも device の一生全体を 1 本の期限で囲み（`bounded`），過ぎると `EZSDR-INFRA:` の行を書いて abort する．hang の印なので電源を入れ直して owner へ．

- 構成・準備・`hw` の定義・stop の規則は「note 47 段階 5 の後」の節と同じ（#2 UBX slot A → #1 OBX slot A，30 dB，基準は内部，slot A だけ）．順は **#2 → #1**．
- **盤の移動（owner 2026-11-14：#2 の UBX を #1 の slot B へ，2 channel の cell のため）**：この節と下の stage 4 の節の **#2 の項目（任意の #2 の T200 を含む）をすべて先に**流す．次に両方の電源を落とし，UBX（32BC76F）を #2 の slot A から #1 の slot B へ移し，その UBX 用の loopback（TX/RX → ≥30 dB の att → 同じ UBX の RX2）を #1 に組む．移した後の #2 は slot A が空で，この日はもう使わない．#1 の (a) では probe で slot A の OBX と slot B の UBX を確かめる．#1 で 2 channel の cell が走る：(4) の 2 channel の cell（owner が slot B の att を確かめた後に `EZSDR_SLOT_B_ATTENUATOR_CONFIRMED=1` を付けた 1 回．`bench1115::two_channel_gate`）と，S5 の (3)（受信のみ）．stage 4 の項目は slot A にだけ送信する（`pin_to_slot_a`・`slot_a_guarded`）ので，slot B に盤が入っても変わらない．
- **送信するのは (2)(2b)(3)(4)**．#67（(1)）は受信だけで att は要らない．**(2)(2b)(3)(4) の 1 本ごとの前に owner が各 board の TX/RX → ≥30 dB の att → 同じ board の RX2 を確かめる**（毎回．4 本を 1 回の確認で続けて流さない）．
- **(2) は送信 gain を 0 dB から +10・+20 dB まで上げる**．att を loopback に入れたまま送信 gain を最大まで許す owner の決定（2026-10-27，T5 の +6 dB と同じ）に基づく．上限は `bench1115::MAX_TONE_GAIN_DB` = 20 dB で，これを超える cell は送信の前に panic する．試験の終わり・失敗・unwind で gain は 0 dB に戻る（FakeDevice の試験が確かめる）．波形の振幅は 0.4 のまま，周波数は 1 GHz（`SAFE_TX_HZ`），rate は 1 MS/s の tone 源（(3) は 1・200 MS/s と 1・10 MS/s，(4) は 1・2・10 MS/s の 4 byte の零）．
- **(2)(3)(4) は slot A の channel 0 にだけ送信する**（(4) の 2 channel の cell は上の slot B の確認を別に要る）。`EZSDR_D9_CHANNEL` が 0 以外なら device を呼ぶ前に panic する（`hw` はこの変数を container に渡さないので 0）。
- 起動の形（盤ごとに export し直す．送信する probe は 1 本ずつ，確認のあと 1 コマンドだけ．FAIL が事実の報告である (3) は `run_all` ではなく一つずつ）：

  ```sh
  export EZSDR_UHD_ARGS=addr=192.168.47.37 BOARD=37 EZSDR_BENCH_NIC=enp1s0f0np0   # #2 UBX．盤を替えて addr=192.168.40.36 BOARD=36 EZSDR_BENCH_NIC=enp1s0f1np1 が #1 OBX
  hw hw_67_stop_before_origin                                  # (1) 受信のみ．att 不要
  # --- owner が att（TX/RX → ≥30 dB → RX2）を確かめた．次の 1 本だけ ---
  hw hw_rxzeros_sweep                                          # (2) 送信
  # --- owner が att を確かめた．次の 1 本だけ ---
  hw hw_rxzeros_pn                                             # (2b) 送信（gain 0 dB の PN，受信 restart の zeros の相互相関）
  # --- owner が att を確かめた．次の 1 本だけ ---
  hw hw_75_t3_probes                                           # (3) 送信
  # --- owner が att を確かめた．次の 1 本だけ（2 channel の cell は走らない配線．slot B の att を owner が確かめて EZSDR_SLOT_B_ATTENUATOR_CONFIRMED=1 を付けない限り slot B には送信しない．owner が免除しない限り decision は INCONCLUSIVE，(4) 参照）---
  hw hw_75_open_flush_sweep                                    # (4) 送信（slot B には送信しない形）
  # --- slot B の att も owner が確かめた場合だけ．1 本の呼び出しに付ける（export しない：shell に残ると後の試験にも渡る）---
  EZSDR_SLOT_B_ATTENUATOR_CONFIRMED=1 hw hw_75_open_flush_sweep
  ```

### (1) `hw_67_stop_before_origin`（受信のみ，約 5 分 / 台，estimate）

詳細・VERDICT の読み方は上の「2026-11-15 の項目：#67」．決めること：origin より前の untimed stop と close を X310 が安全に扱うか（#67）．

### (2) `hw_rxzeros_sweep`（TX あり：tone 源，gain 0・+10・+20 dB，約 8 分 / 台，estimate．期限 30 分）

問い：受信 restart 直後の exact-zero の数は DDC の half-band 数 n_hb = min(v2(D), 3) の束の値か（owner の direction D：bound 0 / 4 / 11 / 15），そして (a) 毎回の start か restart だけか．

- **cell 35**（`bench1115::zeros_cells`）：rate cell 20（D = 1, 2, 3, 4, 6, 8, 10, 12, 20, 24, 25, 40, 50, 60, 100, 125, 200, 248, 250, 255．各 n_hb の束に 5 つ．rate は 0.784〜200 MS/s）× restart，10 trial（束の境の D = 3, 125, 255, 6, 10, 50, 250 は **15**）；start の種類 3 × level の rate 3（D = 200, 100, 2 = 1・2・100 MS/s）× 10 trial：fresh open（`rx_close`，rate，`rx_open`，`rx_start`），retune（受信周波数を搬送波 +50 kHz と搬送波で交互に），after_rate（companion の rate の segment の後に戻す）；level cell 6（同じ 3 つの D × gain +10・+20 dB，restart，10 trial）．各 cell は先頭に **warm-up の 1 trial**（dump はするが数えない）．trial は計 420．
- 1 trial は `hw_iii_raw_rx_restart_fill` と同じ形（`iii::restart_fill`）：tone 源が 20 ms 前から 60 ms の 100 kHz を送り，planned の 50 ms 前に start を積み，4 000 sample（最低 2 ms）を読む．数える条件は `iii::incomplete_reason`（rate の read-back，連続，100 kHz の tone，fill が測れた）．cell は計画した trial の **すべて**（10，15 の cell は 15）が complete のときだけ数える（80 % などの閾値は無い）．
- 出力：trial ごとに `RXZ trial {json}`（zeros，ramp10・ramp90，steady，precursor の peak，**先頭 40 sample の fc32（`head`）**，planned と first_tick，失敗した呼び出し）；cell ごとに `RXZ cell …` と `VERDICT rxz <cell>`；最後に `RXZ class n_hb <n>`（構造の範囲と候補の bound）・`RXZ observed`・`RXZ decision 1〜4`・`RXZ summary`。**決定の規則（`bench1115::RXZ_RULE`）は最初の行と summary の行に印字される**（結果が出る前に書いた）。
  ```sh
  grep -h 'RULE (\|RXZ cell\|RXZ class\|RXZ observed\|RXZ decision\|RXZ summary\|VERDICT\|EZSDR-INFRA' <log>     # 読む行
  grep -h 'RXZ trial' <log>                                                                             # 全 trial と先頭 40 sample
  ```
- VERDICT：FAIL は device の呼び出しの失敗か first block が planned tick と違う，INCONCLUSIVE は complete が計画した trial 数に足りない，PASS は数えた．**FAIL が 1 つでもあれば test は失敗する．INCONCLUSIVE だけなら `ok` で終わるので cell の行を必ず読む．**
- **決めること（規則，§4 の決定規則）**：**計画した 35 cell の全部が数えられる（各 cell の計画した trial がすべて complete で，呼び出しの失敗も first block のずれも無い）ときだけ** decision 1〜4 を出す．1 つでも欠けると 4 つとも `INCONCLUSIVE` で，欠けた cell の名前を書く（観測は `RXZ cell`・`RXZ class`・`RXZ observed` に残る）．D = 3, 6, 12, 24, 60 の cell も，解析 span を整数 sample かつ tone 解析の窓（25 sample）の整数倍に丸めてあるので complete になれる．
  | 行 | 結果 | 決まること |
  |---|---|---|
  | decision 1 | 4 つの束が全部 holds（gain 0・restart の rate cell の zeros の範囲が，束の前の範囲 13–15・9–11・3–4・0 の ±1 の中） | D：half-band 数の表が残る |
  | | 束が ±1 を超える | B：掃引した rate だけの表，他は `unmeasured` |
  | `RXZ class` の candidate bound | その束の**数えた全 cell（全 gain，全 start の種類）の zeros の max**．構造の比較（decision 1）とは別に出す．level の効果は bound を下げない．束の計画した cell に数えていないものがあると行に `(INCOMPLETE: …)` と `max over n of m planned` が出る：**その値は bound ではない** | 束の値 = **両 board の candidate bound の max**．束の値は `INCOMPLETE` の無い（計画した cell が全部数えられた）candidate bound からだけ作る |
  | decision 2 | fresh open が同じ D の restart の範囲の ±1 の外 | fill は measured の場合（restart）だけに掛ける．中なら**毎回の start**（(a) の答え） |
  | decision 3 | gain が範囲の端（min か max）を 2 より大きく動かす | KNOWN_LIMITATIONS：zero の数は述べた level に限る．Mock の値は bound のまま（候補の bound は全 level を含む） |
  | decision 4 | precursor の peak が steady の 5 % 以上（`head` の dump で確かめる） | fill は ramp が要る．コードの前に推薦を見直す |
- 条件を超えて一般化しない：1 GHz，1 MS/s の tone 源，gain 0・+10・+20 dB，rate 0.784〜200 MS/s の 20 点，各 10（15）trial，この 2 board，FPGA 39.3，UHD 4.10。**結果の「束の値」は 2 board の candidate bound の max を取ってから**（片方だけで決めない）。

### (2b) `hw_rxzeros_pn`（TX あり：PN，gain 0 dB のみ，約 3〜4 分 / 台，estimate．期限 20 分）

問い（owner，2026-11-13）：受信 restart の直後の zeros は **フィルタの群遅延**（restart で pipeline が空になり，信号は z sample 遅れて来るので zeros が先に出る）か，**別の fill で信号は時刻どおり**か．電力の閾値ではなく PN の相互相関で分ける．`hw_rxzeros_sweep`（(2)）の 1 phase にせず別の test にした：単独で流せる，送信 rate を受信 rate に合わせる（(2) の tone 源は 1 MS/s のまま），FAIL の意味が違う（PN が capture に無い）．

- **構成**（`bench1115::pn_sweep`，`pn_cells`）：rate 8（D = 200, 100, 40, 20, 8, 4, 2, 1 = 1, 2, 5, 10, 25, 50, 100, 200 MS/s．`hw_iii_raw_rx_restart_fill` の 8 rate）× 10 trial（先頭に warm-up 1，数えない）．slot A の channel 0 だけ，**送信 gain は 0 dB 固定**（振幅は 0.7 × 0.4 の QPSK PN = 大きさ 0.4，tone 源より低い電力．`tone_tx` が gain ≤ 20 dB と SAFE_TX_HZ を送信の前に assert，PN は大きさ ≤ 0.5 を assert）．各 cell で TX を閉じて**受信と同じ rate**で開き直す（PN の 1 sample = capture の 1 sample なので 1 sample のずれが相関に出る）．
- 1 trial：PN（周期 16 384 sample）を timed の `t0` から 1 本の burst として送り続ける（device の flow control に任せ，untimed の続きを送る．trial の終わりに EOB）．(a) 連続：受信を `ta`（t0 の 20 ms 前）から start し，**1 s 読んで捨ててから**（settled）PN 1 周期分（16 384 sample）を取る → `d_cont`（相関は先頭側）（PN を送った tick からの遅れ，sample 単位．1 MS/s で H1/H2 は 44）．(b) restart：stop，drain，PN の途中の `t1` に timed start，6 000 sample を取る → 先頭の exact zero を数え `z`，**zeros の後の sample** を PN に相互相関して `d_restart`．あわせて **sample 単位の残差**：zeros の後の先頭 256 sample を，(a) の連続 capture（同じ経路・同じ filter を通った実波形）の同じ PN 位相の sample（`res_gd`）と，`z` sample 前の位相の sample（`res_shift`）に，それぞれ最良の複素 gain で当てた相対 rms 誤差（理想 PN ではなく連続 capture と比べるので，filter による波形の変形は残差に入らない）．
- 出力：trial ごとに `RXZPN trial {json}`（z，d_cont，d_restart，delta，両方の相関の status（Found / Ambiguous / NoSignal = Absent）と peak/median，res_gd，res_shift，outcome，incomplete の理由，先頭 40 sample の `head`），rate ごとに `RXZPN cell …` と `VERDICT rxzpn <rate>`，最後に `RXZPN decision`・`RXZPN summary`．**決定の規則（`bench1115::PNZ_RULE`）は最初の行と summary に印字される**（結果の前に書いた）。
  ```sh
  grep -h 'RULE (\|RXZPN cell\|RXZPN decision\|RXZPN summary\|VERDICT\|EZSDR-INFRA' <log>     # 読む行
  grep -h 'RXZPN trial' <log>                                                                    # 全 trial
  ```
- **決めること**（trial ごと，`delta = d_restart - d_cont`，許容 ±1 sample）：
  | 結果 | 意味 |
  |---|---|
  | z < 3 | INSEPARABLE：2 つの読みの差が許容以内で分けられない（200 MS/s は z = 0 のはず）|
  | \|delta\| ≤ 1 かつ res_gd ≤ 0.35 | **zeros = 群遅延**：zeros は来るはずだった sample を置き換えるだけで，信号は時刻どおり（時間のずれ無し）|
  | \|delta − z\| ≤ 1 | **shifted**：信号が z sample 遅れて来る |
  | それ以外 | neither：trial の行を読む |
  rate の決定は 10 trial が全部 complete で一致したときだけ（割れたら MIXED，欠けたら INCONCLUSIVE）．全体は z ≥ 3 の rate が全部同じ読みのときにそれを言う．
- VERDICT：**FAIL は基盤だけ**（device 呼び出しの失敗，restart の first block が planned tick と違う，usable な capture で相関の peak が無い）．outcome 自体は事実で FAIL にしない．INCONCLUSIVE は complete が 10 に足りない（capture の gap，overflow，送信側の Underflow など，burst の ACK 無し）．**FAIL が 1 つでもあれば test は失敗する．INCONCLUSIVE だけなら `ok` で終わるので cell の行を必ず読む．**
- **INFERRED（bench で初めて確かめる）**：(i) 100・200 MS/s で host が送信（最大 1.6 GB/s の sc16）と受信を同時に続けられるか．できなければ該当 rate は Underflow / Overflow の INCONCLUSIVE になり，それは事実の報告（decision は INCONCLUSIVE）．(ii) 高い rate で PN が帯域制限され，隣の lag の相関が peak の 0.8 を超えると `Ambiguous` になり FAIL（相関の peak 無し）になる．そのとき FAIL は基盤の報告で，zeros の事実ではない．(iii) 探索範囲は ±2 048 sample：遅れがそれを超える rate は peak が出ない．
- 条件を超えて一般化しない：1 GHz，gain 0 dB，送信 rate = 受信 rate，8 rate，各 10 trial，この board，FPGA 39.3，UHD 4.10．

### (3) `hw_75_t3_probes`（TX あり：零と 1 ms の tone，gain 0，約 3 分 / 台，estimate．期限 15 分）

問い（#75，recovery の T3 flush）：(a) T3 を飛ばすと次の burst は変わるか（options.md §2.4），(b) 閉じた burst の ACK が新しい streamer に届くか（F1），(c) T3 の ACK を 150 ms 遅れて読んでも残っているか。**FAIL は device の事実の報告で，欠陥ではない**（test は FAIL で失敗するが，decision の行を読む）。

- (a)：rate 1・200 MS/s × 3 cell。skip の 2 cell は各 10 trial，control は **11 trial** で，control・open_then_skip・closed_then_skip・control・… の順に**交互に**走らせ，最後も control で終わる（各 skip の trial は前後の 2 つの control に挟まれる）。cell：`open_then_flush`（control：A を EOB なしで開いたまま，`tx_close`，`tx_open`，T3 を送り ACK を待つ），`open_then_skip`（同じで T3 を飛ばす），`closed_then_skip`（A を閉じて reopen，T3 を飛ばす）。そのあと B（1 ms の 100 kHz tone，200 MS/s は 0.1 ms）を 40 ms 先に timed で送り，同じ rate の RX で onset（容量の 90 % 分位の半分を最初に越えた sample）と長さと ACK を測る。ACK は **B の start 以後の tick** のものだけを B の ACK と数え（それより前の ACK は A の古い ACK として `old_acks` に出し，数えない．tick の無い ACK は INCONCLUSIVE）。receive の outcome が Timeout 以外（overflow など）か capture に gap（sample の tick が間隔どおりでない）がある trial は，onset と長さが B のものと言えないので **INCONCLUSIVE**（FAIL にも「T3 が要る」の根拠にもしない．`rx_other` と `contiguous` が trace に出る）。PASS：B が ACK され（ACK は `n47::burst_ack_holds`），onset が前後の 2 つの control の中点から **±400 tick（2 µs）** 以内で，長さが 400 tick 以内。**control の安定の規則**：1 つの rate の control の onset の offset が全部測れていて，max − min が **200 tick**（許容の半分）以下であること，かつ skip の trial を挟む 2 つの control の差も 200 tick 以下であること。満たさない control に対しては skip の trial を INCONCLUSIVE とし，T3 のせいにしない（`P75 a control stability` の行と claim）。`TRACE` は `P75 a trace …`（round，onset の offset，ACK の tick，report の列，位置ごとの ACK の数）。
- (b)：rate 1・10 MS/s × 2 cell × 10 trial。A は 1 ms の timed burst を EOB で閉じ，`a_ends_before_close`（A の ACK を読まずに `tx_close`，`tx_open`，すぐ T3）と `a_ends_after_reopen`（A が 120 ms 先で，閉じて開き直して T3）。新しい streamer の ACK を T3 の送信から A の終わり + 150 ms まで読み続け，**位置ごとの数と tick**（A の終わりとの差，T3 との差）を出す。PASS：ACK が 1 つで，tick が T3 の送信以後，かつ A の終わりではない（= **外来の ACK は観測されなかった**．ACK が streamer に属することの証明ではない：UHD は ACK を radio の graph の辺に載せる）。FAIL：2 つ以上，または唯一の ACK が A の終わり（= 古い burst の ACK が届いた）。device 呼び出しの失敗は `transport/setup failure`（FAIL の行，decision では INCONCLUSIVE）。INCONCLUSIVE：ACK なし，tick の無い ACK，T3 より前で A の終わりでもない ACK（誰のものか決められない）。
- (c)：rate 1・10 MS/s × 10 trial。T3 を送って **150 ms 読まず**，その後 100 ms 読む。PASS：ACK が 1 つ残っている（**保持を確認した**）。INCONCLUSIVE：ACK が無い（生成されなかった・見えなかった・期限切れ，のどれかは分からない：**欠けていることだけでは期限切れの証明にならない**），または tick の無い ACK・T3 の送信より前の tick の ACK（この T3 のものと決められない）。FAIL：ACK が 2 つ以上。device 呼び出しの失敗は `transport/setup failure`（FAIL の行，decision では INCONCLUSIVE）。
- `grep -h 'P75\|VERDICT\|EZSDR-INFRA' <log>`
- **決めること**：
  | 行 | 結果 | 決まること |
  |---|---|---|
  | `P75 a decision` | 計画した trial が揃っていない，control が清潔でない，control が不安定，device 呼び出しの失敗がある | INCONCLUSIVE（理由を書く）．T3 のせいにしない |
  | | open_then_skip の cell が FAIL（control は清潔で安定） | T3 は要る：#75 の option 2（確認された T3 だけが recovery を終える）の根拠が bench で確かめられた |
  | | closed_then_skip だけが FAIL | closed の burst の後でも skip で変わる：開いたままの A のせいではない．行を読む |
  | | 両 skip が全 PASS | 開いた burst の後でも次の burst は変わらない（この rate では hazard は見えない，INFERRED のまま）．#75 の規則を弱める根拠にはしない（条件：A は 1 000 sample の開いた burst，1・200 MS/s） |
  | `P75 b decision` | 計画した 40 trial が揃っていない，device 呼び出しの失敗，INCONCLUSIVE の trial | INCONCLUSIVE（推薦なし） |
  | | 全 PASS | **外来の ACK は観測されなかった**：F1 の ACK の routing の hazard はこの rate・A の終わり方では見えない（ACK が streamer に属することの証明ではない） |
  | | A の終わりの ACK が FAIL に出た（`ACK at A's end`） | F1 の routing は本物：flush は ACK を **tick** で照合する（数では不可） |
  | | FAIL はあるが A の終わりの ACK は無い（1 つの T3 に ACK が 2 つ以上） | 原因は観測していない：FAIL の行を読む（F1 の routing を示すものではない） |
  | `P75 c decision` | 計画した 20 trial が揃っていない，device 呼び出しの失敗，ACK の無い trial | INCONCLUSIVE：欠けた ACK は「失われた」と読まない．待ちを延ばす推薦もしない |
  | | 全 PASS | 保持を確認した：100 ms の窓を過ぎても ACK は残る（この rate では）．窓を過ぎたことは「report が失われた」ではない（再試行の待ちを延ばせる） |

### (4) `hw_75_open_flush_sweep`（TX あり：4 sample の零，gain 0，約 2 分 / 台，estimate．期限 15 分）

問い（#75 の (3)）：`arm` の open 時の T3（`core.rs` `open_tx_device_locked`）の ACK は，1・2・10 MS/s の 1 channel・2 channel の送信 streamer で 100 ms 以内に来るか。owner の決定：(3) は**この掃引の 1・2 channel の cell を見たあと**に enable し，ACK が 1 度でも欠けたら owner に諮り直す。

- 1 trial：`tx_close`，`tx_open`（所要の wall 時間 = `open_ms`），T3（4 つの零，untimed の SOB+EOB，100 ms の期限で送り，期限内に全 channel 位置の ACK を読む = `flush_ms`）。期限を過ぎても欠けた位置は 400 ms 余分に待って late かどうかを出す。cell は rate 3 × channel 数 2，各 10 trial（1 channel は 3 cell，2 channel は 3 cell）。
- **2 channel の cell は slot B にも送信する．slot B の board を入れ替えたあとは，owner が slot B の board の TX/RX → ≥30 dB の att → 同じ board の RX2 を確かめ，そのときだけ `EZSDR_SLOT_B_ATTENUATOR_CONFIRMED=1 hw hw_75_open_flush_sweep` の形で 1 本の呼び出しに付けて流す**（`export` はしない：shell に残ると次の試験にも渡る．この節の `hw` は `-e` で container に渡す．`EZSDR_OFS_TWO_CHANNEL_WAIVED` も同じ）。付けないと，board が OBX／UBX でも cell は `NOT RUNNABLE: slot B's attenuator is not confirmed …` と出て slot B には送信しない（INCONCLUSIVE，`hw` は 0）。
- **2 channel の cell は現在の配線では走らない**。2 channel の streamer は slot A と B の両方が **OBX か UBX** のときだけ（1 GHz に同調できる）。#1 は OBX＋空の slot B（UHD は第 2 channel を未知の board として報告する），#2 は UBX＋CBX（CBX は 1.2 GHz 以上で `SAFE_TX_HZ` の外）。この 2 台では cell が `OFS cell … NOT RUNNABLE: <理由>` と出て INCONCLUSIVE（`not runnable`）になり，test は失敗しない（`hw` は 0）。走らせるには盤の入れ替え（電源を落として #2 の slot B の CBX を OBX にする，各 board に att を loopback で付ける）が要る．owner の決定事項（CBX を 1.2 GHz 以上で零だけ送ることを許すなら，`two_channel_runnable` を 1 行変える）。**2 channel の cell が NOT RUNNABLE のあいだ，全体の `OFS decision` は INCONCLUSIVE のまま**．owner が 2 channel の cell を免除したときだけ `EZSDR_OFS_TWO_CHANNEL_WAIVED=1` を付けて流す（その decision の行に免除と書かれる）。
- 出力：`OFS trace …`（trial ごと：ACK の tick と送信時の device 時刻との差，位置ごとの ACK，open と flush の時間），`OFS cell …`（全位置 ACK の trial 数，tick の差・open・flush の min / median / max），`VERDICT n75 ofs …`，`OFS decision`。`grep -h 'OFS\|VERDICT\|EZSDR-INFRA' <log>`。
- VERDICT：PASS は T3 が 4 sample 通り全位置が期限内に ACK，FAIL は欠けた・短い send・呼び出しの失敗，INCONCLUSIVE は tick の無い ACK か送信より前の tick の ACK（この flush のものと決められない．decision は INCONCLUSIVE になり enable しない）。
- **決めること**：`OFS decision` が「enable (3)」→ open 時の flush も確認された ACK だけで終える（#75 の (3) を enable。計画した cell と trial が揃い，2 channel の cell が走ったか owner が免除したときだけ出る．条件：rate・channel 数・board を書く）。「ask the owner again」→ 欠けた cell と trial を添えて owner へ。`INCONCLUSIVE`（2 channel の cell が NOT RUNNABLE で免除なし，または計画した trial の欠け）→ enable しない．走らなかった 2 channel の cell は `unmeasured` のまま（結果に書く）。

### 時間の合計（estimate）

| ブロック | 1 台 | 備考 |
|---|---|---|
| (1) `hw_67_stop_before_origin` | 約 5 分 | 受信のみ |
| (2) `hw_rxzeros_sweep` | 約 8 分 | trial 420，各 約 0.6〜1 s |
| (3) `hw_75_t3_probes` | 約 3 分 | trial 62（(a) の control は 11）+ 40 + 20 |
| (4) `hw_75_open_flush_sweep` | 約 2 分 | 1 channel の 3 cell だけ走る |
| 合計 | 約 18 分 | |

2 台で約 36 分．そのほか：ホスト確認と装置確認（「note 47 段階 5 の後」の (a)）約 10 分，初回の build（volume が冷たい）数分から十数分，att の確認と盤の入れ替え。**全体で約 1 時間（estimate）**。stop：`EZSDR-INFRA`（期限超過 = hang），`Control operation timed out`，`Reference Clock PLL failed to lock`，装置が応答しない → 電源を入れ直して owner へ。

### 閉じ方と記録

log は `~/.cache/ezsdr-bench/<日付>/<試験名>.<BOARD>.log`。bench の記録は `bench/<日付>-<topic>/`（`conditions.json`，`results/`（log の `RXZ trial`・`P75 … trace`・`OFS trace` の行から機械的に），`README.md`，`raw.txt`）と private repo の release（AGENTS §9）。orchestrator に返すもの：commit，各 log の path，`RXZ class`・`RXZ decision` の行（両 board），`RXZ trial` の dump（`head`），`P75 a/b/c cell` と `decision` の行，`OFS cell` と `OFS decision` の行，電源の入れ直しの有無，att の型番（owner の確認）。

## 2026-11-15 の手順（stage 4 の値のための計測：S2 throughput の繰り返し，T200，S5 の lead の rung，S4 の overflow gap）

出典：stage 4 の owner の決定（2026-11-13，D0〜D13：`~/.cache/ezsdr-fixes/2026-11-13-stage4/decisions.md`），その提案（同じ dir の `proposal.md` §3・§4），T200 の追加（`~/.cache/ezsdr-fixes/2026-11-15-bench/additions.md`），`crates/ezsdr-radio-uhd/tests/common/s4bench.rs`（判定・決定の行はここ．非 device の部分の unit test と，FakeDevice の rehearsal は default の suite）．**結果は bench-results.md に書く（orchestrator）．書いていないことは「未確認」．** 決定の行は**観測した事実だけ**を言い，計画した証拠が揃わなければ `INCONCLUSIVE`．profile の値はこの日に変えない（4a は bench の後）．

### 流す項目と順（全体で約 4.5 時間の見込み，estimate．必須のあとに任意）

| # | 項目 | 1 台あたり | 要否 | TX |
|---|---|---|---|---|
| 0 | (a) host と装置の確認（「note 47 段階 5 の後」の (a)） | 約 10 分 | 必須 | なし |
| 1 | #67 の `hw_67_stop_before_origin`（下の CloseThenStop の cell を含む） | 約 5 分（cell が増えた分は未見積り） | 必須 | なし |
| 2 | S5 `hw_s5_lead_rungs` | 約 10〜15 分 | 必須 | あり（command lead の pass だけ） |
| 3 | S2 `hw_s2_throughput_repeats`（duplex 以外の 4 cell） | 約 45 分 | 必須 | あり |
| 3b | 同じ，duplex の 2 cell（5 回ずつ） | 約 10 分 | 任意 | あり |
| 4 | S4 `hw_s4_overflow_gap` | 約 30 分 | 必須 | なし |
| 5 | T200 の H0：bare UHD ×3，Module の probe ×3，record suite の形 ×3 | 約 50 分（9 run × 約 5.5 分） | #1 は必須，#2 は任意 | あり |
| 5b | T200 の H1（C-state を POLL/C1 に），H2（NIC の IRQ の向き先）：同じ 9 run | 各 約 50 分 | 任意（H1 は #1 で H0 に underrun が出たとき．H2 は H1 で差が無いとき） | あり |
| 5c | record suite の形を waveform 20 000 sample で ×3 | 約 17 分 | 任意 | あり |

- 必須だけの合計：(10 + 5 + 12 + 45 + 30) × 2 台 + T200 H0 の #1 50 分 + att の確認と盤の入れ替え約 15 分 ≒ **約 4.3 時間**．3b（+20 分）を足して約 4.6 時間．5b・5c と #2 の T200 は 5 時間に収まる範囲で．**owner 2026-11-14：8 時間まで流してよい → 任意も全部流す**：#2 で 0〜4・3b・T200 H0・5c，盤の移動，#1 で 0〜4・3b・T200 H0・H1・5c，H2 は H1 で差が無いときだけ（約 7.5〜8 時間）．時間は estimate で，初回の build（volume が冷たい，数分から十数分）は別．
- 順は **#2 → 盤の移動 → #1**（owner 2026-11-14 の盤の移動：上の節の「盤の移動」．#2 の T200（任意）は移す前に．#1 の T200 は移した後の slot A OBX）．board ごとに 0 → 1 → 2 → 3 → 4（S4 は TX なしなので，TX の待ち時間の合間に流してよい）．T200 は 3 のあと，host の設定（H0 → H1 → H2）ごとに board を固定して流す．
- **送信するのは 2・3・3b・5・5b・5c**．**送信する command ごとの前に owner が「その board の slot A の TX/RX → ≥30 dB の att → 同じ board の RX2」を確かめる**（毎回．command をまたいで続けて流さない．1 つの command の中の複数の run は，その command が最初に求める 1 回の `yes` で流す：`t200-bare-uhd.sh` の 3 run）．1・4 は受信だけで att は要らない．
- **slot B には送信しない**：どの項目も channel 0（slot A）にだけ送信し，周波数は 1 GHz（`SAFE_TX_HZ`），rate は 200 MS/s まで，gain は Provider の既定（0 dB）のまま触らない（`bench1115::MAX_TONE_GAIN_DB` = 20 dB の上限は，gain を変える probe の規則で，これらは gain を変えない）．`EZSDR_SLOT_B_ATTENUATOR_CONFIRMED` は**付けない**（S5 の 2 channel の pass は slot B で受信するだけ）．bare UHD は UHD 付属の `benchmark_rate` ではなく，`plan/phase8/tools/uhd-repro/tx_repro.cpp` の case `t200`（Ez-SDR のコードなし）で送る：自分で 1 GHz・gain 0 dB・slot A（`A:0`，`TX/RX`）を設定し，**送る直前に周波数と gain を読み戻して表示し，999.5〜1000.5 MHz の外か 20 dB 超なら送らず abort する**（`t200 RF read back: …` の行．`benchmark_rate` は周波数と gain の option を持たず，その値を確かめられなかったので替えた）．
- 各試験は device の一生全体を 1 本の期限で囲む（`bounded`．過ぎると `EZSDR-INFRA:` の行を書いて abort：hang の印．電源を入れ直して owner へ）．期限は計画した時間の 1.25 倍＋15 分（S5 は計画の見積り＋15 分，T200 の record の形は run 数 ×（T＋60 s）＋15 分）．
- **FAIL ではなく観測**：これらは device の失敗（overflow・underflow）を試験の失敗にしない．試験が失敗する（exit 1）のは，harness が続けられないとき（group の `Err`，handle の latch，streamer の取り残し：その盤は電源を入れ直し owner へ）だけ．`hw` の exit 0 は PASS ではない：**決定の行（`S2 decision`，`T200 decision`，`S5 decision`，`S4 decision`）を必ず読む**．

### 共通の準備（送信しない）

```sh
cd <COMMIT の tree>                      # git status が clean であること
mkdir -p ~/.cache/ezsdr-bench/$(date +%F)
hw() { # $1 = 試験名．EZSDR_UHD_ARGS と BOARD（36 か 37）と EZSDR_BENCH_NIC は呼ぶ前に機材ごとに export する．失敗なら非 0 を返す
  local dir=~/.cache/ezsdr-bench/$(date +%F) log status=0 n=1
  log="$dir/$1.$BOARD.log"
  while [[ -e $log ]]; do n=$((n + 1)); log="$dir/$1.$BOARD.$n.log"; done # 既存の log は上書きしない（.2，.3）
  docker run --rm --network=host --cap-add=SYS_NICE --ulimit rtprio=99 --user "$(id -u):$(id -g)" \
    --tmpfs /tmp:rw,size=${EZSDR_BENCH_TMPFS:-4g} ${EZSDR_BENCH_CPUSET:+--cpuset-cpus=$EZSDR_BENCH_CPUSET} \
    -v "$PWD:/work" -v ezsdr-v4-cargo-target:/cargo-target -w /work \
    -e CARGO_HOME=/cargo-target/.cargo-home -e EZSDR_UHD_ARGS -e EZSDR_BENCH_NIC \
    -e EZSDR_S2_TRIALS -e EZSDR_S2_DUPLEX_TRIALS -e EZSDR_S2_SECONDS -e EZSDR_S2_CELLS -e EZSDR_T200_RUNS \
    -e EZSDR_S4_TRIALS -e EZSDR_S4_STALL_RATE_HZ -e EZSDR_S4_STALLS_MS -e EZSDR_S4_BLOCK_LEN -e EZSDR_TX_WAVEFORM_SAMPLES -e EZSDR_TX200_LENGTHS -e EZSDR_TX200_SECONDS \
    -e EZSDR_S9_TRIALS -e EZSDR_S9_AFTER_MS \
    -e EZSDR_MEASURE_THROUGHPUT_SECS -e EZSDR_MEASURE_STEP_TRIALS -e EZSDR_MEASURE_TIMED_LEADS_NS -e EZSDR_MEASURE_TIMED_LEAD_TX_RATES_HZ \
    -e EZSDR_MEASURE_RX_START_LEADS_NS -e EZSDR_MEASURE_RX_START_RATES_HZ -e EZSDR_MEASURE_RX_START_CHANNELS -e EZSDR_MEASURE_OVERFLOW_AFTER_MS \
    ezsdr-v4-dev:uhd4.10 cargo test -q --release -p ezsdr-radio-uhd --features uhd --test hardware "$1" -- --exact --ignored --nocapture --test-threads=1 \
    >"$log" 2>&1 || status=$?
  grep -h 'VERDICT\|test result\|panicked\|EZSDR-INFRA' "$log"
  ((status == 0)) && [[ $(grep -c '^test result:' "$log") == 1 ]] && grep -q '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$log"
}
```

- 前の節の `hw` に足したもの：試験が読む環境変数（上の `-e`．**設定していない変数は渡らない**），`--tmpfs` の大きさ（既定 4 GB．S4 の証拠は capture の file ではなく，test 専用の記録 link を通した公表済み block header から読む gap（S9 と同じ形．Sink と同じ `ContinuityBuilder` で，Run 中に公表された header 全部を畳む．Sink の map と違い Run の終わりまで続き，link の drop は入らない）．Sink が書くのは 1 sample だけなので，どの rate でも大きい file は書かれず，既定の 4 GB は遥かに足りる．`EZSDR_BENCH_TMPFS=12g` は要らない），`--cpuset-cpus`（H2 だけ）．
- host の確認と NIC の export は「note 47 段階 5 の後」の (a) と同じ（#2 `addr=192.168.47.37 BOARD=37 EZSDR_BENCH_NIC=enp1s0f0np0`，#1 `addr=192.168.40.36 BOARD=36 EZSDR_BENCH_NIC=enp1s0f1np1`）．
- 追加の環境変数（`MeasurementPlan::ENV_NAMES`，既定は record suite の値のまま．record suite を流すときは使わない）：

| 変数 | 意味 | 既定 |
|---|---|---|
| `EZSDR_MEASURE_TIMED_LEADS_NS` | command lead の rung（昇順，ns） | record：0.5/1/1.5/2/3/5/10 ms．S5：3.5/4/4.5/5 ms |
| `EZSDR_MEASURE_TIMED_LEAD_TX_RATES_HZ` | command lead の送信の rate | record：1 MS/s．S5：1/10/100 MS/s |
| `EZSDR_MEASURE_RX_START_LEADS_NS` | 受信 start lead の rung | record：3/5/10/25/50/100 ms．S5：3/4/5/7.5/10 ms |
| `EZSDR_MEASURE_RX_START_RATES_HZ` | 受信 start lead の rate | record：1 MS/s．S5：10/100 MS/s |
| `EZSDR_MEASURE_RX_START_CHANNELS` | 受信 stream の channel 数（1 か 2） | 1（S5 は両方を流す） |
| `EZSDR_MEASURE_STEP_TRIALS` | rung ごとの trial | 100 |
| `EZSDR_MEASURE_OVERFLOW_AFTER_MS` | 最初の block から stall までの ms | 500 |
| `EZSDR_MEASURE_THROUGHPUT_SECS`，`EZSDR_TX_WAVEFORM_SAMPLES` | throughput の Run の秒，送信の波形の sample 数（record suite の形） | 60，1 000 |
| `EZSDR_S2_TRIALS`，`EZSDR_S2_DUPLEX_TRIALS`，`EZSDR_S2_SECONDS`，`EZSDR_S2_CELLS` | S2 の回数（10），duplex の回数（5），1 Run の秒（60），流す cell の id（コンマ区切り） | 左の括弧 |
| `EZSDR_T200_RUNS` | T200 の record の形の回数 | 3 |
| `EZSDR_S4_TRIALS`，`EZSDR_S4_STALL_RATE_HZ`，`EZSDR_S4_STALLS_MS` | S4 の trial（20），stall の掃引の rate（100 MS/s）と stall（100,500,2000 ms） | 左の括弧 |
| `EZSDR_S4_BLOCK_LEN` | S4 の receive の block 長（UR-5 の `block_len`；Module が 1…65 536 以外を Session の open で拒否する） | Module の既定（2 000） |
| `EZSDR_S9_TRIALS`，`EZSDR_S9_AFTER_MS` | S9 の trial（20）と最初の block から stall までの ms（100） | 左の括弧 |

### 1. #67 の CloseThenStop の cell（受信のみ，#67 の step で追加．この step では足さない）

`hw_67_stop_before_origin` が cell **CloseThenStop**（origin の先の start を積み，close し，開き直し，untimed の stop，古い origin + 500 ms まで静かか）を持つ：受信のみ，期待 PASS，**両 board**，1・10・100 MS/s × 10 trial．流し方と読み方は「2026-11-15 の項目：#67」．

```sh
export EZSDR_UHD_ARGS=addr=192.168.40.36 BOARD=36 EZSDR_BENCH_NIC=enp1s0f1np1 && hw hw_67_stop_before_origin   # #1 OBX
export EZSDR_UHD_ARGS=addr=192.168.47.37 BOARD=37 EZSDR_BENCH_NIC=enp1s0f0np0 && hw hw_67_stop_before_origin   # #2 UBX
```

### 2. S5 `hw_s5_lead_rungs`（D3・D4．TX あり：command lead の pass だけ．約 10〜15 分 / 台，estimate．期限は計画 + 15 分）

問い：D3（`min_timed_command_lead_ns` = 5 ms）は TX 1・10・100 MS/s で 100/100 か，D4（`rx_start_lead_ns` = 10 ms）は 10・100 MS/s と 2 channel で 100/100 か．record suite と同じ group（`measure_min_timed_command_lead`，`measure_rx_start_lead`）を，rung と rate を変えて 3 つの pass で流す：(1) command lead：rung 3.5/4/4.5/5 ms × TX 1・10・100 MS/s × 100 trial（1 channel，slot A）；(2) 受信 start lead：`restart-same`・`restart-retune`（1 GHz をまたぐ）× rate 10・100 MS/s × rung 3/4/5/7.5/10 ms × 100 trial（1 channel）；(3) (2) を 2 channel で（receive のみ，任意）：device 自身の受信 channel 0・1 の front end から selector を作り（受信は slot A と slot B，送信は slot A だけ．何も送らない），2026-11-16 の bench では slot A だけの layout を開いて `not runnable` になったのを直した．slot B が空・未知の board・CBX のときは `S5 decision rx-start-lead-2ch: INCONCLUSIVE: not runnable: …` の行を 1 本出して何も流さない（CBX は 1 GHz の retune を運べない）．

```sh
# --- owner が att を確かめた．次の 1 本だけ ---
hw hw_s5_lead_rungs
grep -h 'S5 decision\|S5 .* stage \|EZSDR-INFRA' ~/.cache/ezsdr-bench/$(date +%F)/hw_s5_lead_rungs.$BOARD.log   # 読む行（trial の行は `S5 <group> trial {json}`）
```

- 出力：trial ごとに `S5 command-lead trial {json}`・`S5 rx-start-lead-1ch trial {json}`・`S5 rx-start-lead-2ch trial {json}`（condition，rung_ns，class，late_command，start_lead_short，expected_origin，origin，first_tick，lead_left_ns…），stage ごとに `S5 <group> stage <condition> <rung> ms: k/n Success, …`，pass ごとに `S5 decision <group>`．
- 決定の行：各 condition で「その rung と，より大きい rung のすべてが全 trial Success の最小 rung」と，owner の決めた値（command lead 5 ms，受信 start lead 10 ms）が**全 condition で 100 %** か（そうでない condition の名前）．計画した stage か trial が欠ければ `INCONCLUSIVE`．
- 条件を超えて一般化しない：1 GHz，slot A，この 2 台（board ごとに別に読む），rate は上の 3 つと 2 つ，各 100 trial．`restart-retune` の stage は record の R1 で `START_LEAD_SHORT` の警告で fail した（proposal §0.1 #5）：fail の中身は trial の行の `late_command`・`start_lead_short` で見分ける．

### 3. S2 `hw_s2_throughput_repeats`（D1・D2．TX あり．約 45 分 / 台（duplex を除く 4 cell），estimate．期限は計画の 1.25 倍 + 15 分）

問い：D1（RX 200 MS/s が 1 本ごとに 60 s 通るか：1 台で 1 回でも落ちれば `rx_bytes_per_s` = 4e8），D2（TX 200 MS/s：「device が受け付けて鳴らす」を 10 s の窓で，「どれだけ保つか」を 60 s で，**両方を出す**）．record suite の `run_stage` で，1 channel の RX 100・200 MS/s，TX 100・200 MS/s を各 10 回 × 60 s，duplex（RX 200 + TX 100，RX 100 + TX 100）を各 5 回．cell の id は `rx-100msps`，`rx-200msps`，`tx-100msps`，`tx-200msps`，`duplex-rx200msps-tx100msps`，`duplex-rx100msps-tx100msps`．

```sh
# --- owner が att を確かめた．次の 1 本だけ（duplex を除く 4 cell）---
EZSDR_S2_CELLS=rx-100msps,rx-200msps,tx-100msps,tx-200msps hw hw_s2_throughput_repeats
# --- 任意（owner が att を確かめた．次の 1 本だけ）---
EZSDR_S2_CELLS=duplex-rx200msps-tx100msps,duplex-rx100msps-tx100msps hw hw_s2_throughput_repeats
grep -h 'S2 decision\|S2 stop\|EZSDR-INFRA' ~/.cache/ezsdr-bench/$(date +%F)/hw_s2_throughput_repeats.$BOARD.log
grep -h 'S2 trial' ~/.cache/ezsdr-bench/$(date +%F)/hw_s2_throughput_repeats.$BOARD.log                      # trial ごと
```

（変数を前置きした `hw` は，その 1 回だけに渡る．`export` しない．）

- trial の行（`S2 trial {json}`）：cell，trial，outcome（`Success`／`DeviceFailure`…），受信と送信の sample 数と期待，`rx_overflow_events` と最初の時刻（T0 から ns），`tx_underflow_events` と最初の時刻，async の失敗．
- 決定の行：cell ごとに Success・failed・inconclusive の数，RX の overflow の数と最初の時刻，TX の「最初の 10 s に TX_UNDERFLOW が無い trial の数」と「60 s の全体が Success の trial の数」と最初の underflow の時刻（**両方を出す**），200 MS/s の cell には owner の規則（D1：RX 200 MS/s が 1 台で 1 回でも落ちれば 4e8．D2：上の読み）が今回の盤で発火したか．計画した trial が揃っていない，Incomplete の trial がある，TX の 10 s の窓が言えない trial がある（Run が 10 s より短い，**device が時刻なしで報告した underflow が窓の後に読まれた**：Provider はその event を読んだ時刻で記録するので，窓の中で起きたかどうかが分からない）と `INCONCLUSIVE`．時刻なしの報告の数は行（`tx_underflow_untimed_reports`）と決定の行に出る．窓の中で読まれた時刻なしの報告は，真の時刻がそれより前なので，窓の中の underflow として数える．
- D1 の「両 board で 10/10」は，2 台の決定の行を並べて読む（片方だけで決めない）．2 channel の 200+100 MS/s（1.2e9）は CBX が戻るまで**測れない**（今日は流さない）．
- 条件を超えて一般化しない：1 GHz，slot A，waveform 1 000 sample（`EZSDR_TX_WAVEFORM_SAMPLES`．T200 は waveform 20 000 でも流す），60 s，各 10 回，host は H0（`bench-host.sh` の出力を残す）．

### 4. S4 `hw_s4_overflow_gap`（D5．受信のみ，att 不要．約 30 分 / 台，estimate．期限は計画の 1.25 倍 + 15 分）

問い：overflow からの再開後の時間（restart-after-resume：reader が再開した instant（Provider が stall の sleep の後に書く `rx_stall` の行の `resumed`）から，gap の次の最初の sample まで）は rate 1/10/25/50/100/200 MS/s で安定か（owner の基準 (max − min)/max ≤ 0.5），各 cell の最大はその cell 自身の D5 の bound（G = 140 ms に，その stream の receive wait w を足したもの：1 packet と 3 ms の allowance，100 ms まで．RM-17）を超えるか，stall の長さ（0.1/0.5/2 s，100 MS/s）に依存するか．各 cell は 20 trial．stall は record と同じ（1 MS/s 20 s，10 MS/s 2 s，25 MS/s 1 s，50・100・200 MS/s 0.5 s）．

```sh
hw hw_s4_overflow_gap
grep -h 'S4 decision\|S4 stop\|EZSDR-INFRA' ~/.cache/ezsdr-bench/$(date +%F)/hw_s4_overflow_gap.$BOARD.log
grep -h 'S4 trial' ~/.cache/ezsdr-bench/$(date +%F)/hw_s4_overflow_gap.$BOARD.log                            # trial ごと
```

- trial の行：rate，stall，outcome，overflow の数，gap（`gap_ns`：stall 中の損失も含む全体），`restart_after_resume_ns`（無ければ理由），`packet_samples` と `block_len`（その Run の `first_rx_block` の行が記録した値．cell の w はこの 2 つから作る．記録が無い trial は Incomplete）．
- 決定の行：cell ごとに min・median・max と (max − min)/max と基準を満たしたか；`D5 bound`（rate の cell 全体の最大と整数 ms への切り上げ，そして**各 trial をその cell 自身の bound（G + w）と比べて余裕が最も小さい cell**とその値（ns まで）：bound 以下か超えるか．最大の値が大きい cell が通っても，小さい値の cell が自分の bound を超えていれば `above`）；`D5 bound (sweep cells)`（stall の掃引の cell 全体，同じ判定．掃引の cell が incomplete なら `INCONCLUSIVE`）；`stall length at <sweep の rate> MS/s`（既定は 100 MS/s，`EZSDR_S4_STALL_RATE_HZ` で変えるとその rate．その rate の cell ごとの stall の median・max）．計画した 20 trial が complete（overflow がちょうど 1 回，gap が全部読めた，restart の時間がある）でない cell は `INCONCLUSIVE`．**100 MS/s の 0.1 s の stall は socket buffer（INFERRED で 50 MB）の fill 時間（約 125 ms）より短く，overflow しない（Incomplete → INCONCLUSIVE）かもしれない**：それ自体が結果で，stall の長さの行にそう出る．
- 証拠の読み方：S4 の gap は capture の file からではなく，test 専用の記録 link を通して公表済み block header から読む（S9 と同じ形．Sink と同じ kernel の `ContinuityBuilder` で，Run 中に公表された header 全部を畳む．Sink の map と違い，1 sample の capture が終わった後も Run の終わりまで続き，link の drop は入らない：Provider が公表したものを測るため）．Spec の Sink が書くのは 1 sample（`OVERFLOW_CAPTURE_SAMPLES`）だけなので，どの rate でも大きい file は書かれず，既定の 4 GB の `--tmpfs` は遥かに足りる（`EZSDR_BENCH_TMPFS=12g` は要らない）．
- trial が Incomplete（cell の決定の行は `INCONCLUSIVE`．failed の Run ではない）になるのは，Run の期限までに `overflow_restart` の gap が 1 つも公表されなかったとき，overrun の報告がちょうど 1 つでないとき，gap と報告が一致しないとき，または Run の `timing` に `rx_stall` の行（`resumed`）が無いか，その行や `first_rx_block` の行に必要な欄（`packet_samples`，`block_len`）が欠けているとき．`restart_after_resume_reason` に理由が出るのは restart-after-resume の推定そのものが作れなかったときだけで，それ以外は trial の `class`，`overflow_count`，`gaps` を読む．
- どの rate でも `EZSDR-INFRA: ... RS-8a` が出たら止める：盤の電源を入れ直し owner へ．2026-11-16 と 2026-11-18 の run では，2 回の RS-8a の timeout のあと process が SIGSEGV で終わった（観測）．kernel log は fault を libuhd の `multi_usrp_rfnoc.cpp` の 1 つの ip に置く（INFERRED：abandoned の step の後の UHD の exit 時の teardown の crash で，Sink や Module の欠陥ではない）．
- 条件を超えて一般化しない：1 channel，1 GHz，受信のみ，host は H0．**restart-after-resume は reader が再開した instant（記録された `rx_stall` の行）から測る**（以前は最初の sample から stall の長さを足して推定しており，block 長の分だけ高め側にずれた：2026-12-02 の bench の 157.8 ms などの値はその推定で，この runbook で取り直す）．RM-17 の bound は G + w（再開の後，最も遅くて）で，record の値は各 trial の restart-after-resume から**その cell の w を引いた**最大（0 で飽和）．140 ms は profile の `overflow_restart_gap_ns` = G で，bench の再実行まで provisional（KL-15）：owner Q4 により，自分の bound（G + w）を超えた cell は owner へ戻し，値を上げるか KL を書く．

### 5. T200：200 MS/s の送信，bare UHD と Module（D2・KL-5．TX あり．約 50 分 / 設定 / 台，estimate）

問い：bare UHD が 200 MS/s を 300 s underrun 0 で送り，Module（同じ設定）が underflow するなら，Ez-SDR v4 の欠陥（Module を直す．issue）．両方 underflow なら host（その設定を `bench-host.sh --apply` と KL-5 へ）．record suite の 60 s の stage が落ち，probe が 300 s 通った理由（10-29 と R1・R2）も探す．**#1（OBX，slot A）が先**，#2 は任意．att は送信する command ごとの前に owner が確かめる（script の 1 回の呼び出し = 1 回の `yes`．その中の 3 run は続けて流れる）．各設定で 9 run（それぞれ 300 s，約 5.5 分）：

| | 何を | 流し方 | 何回 |
|---|---|---|---|
| ① | bare UHD | `plan/phase8/tools/t200-bare-uhd.sh "$EZSDR_UHD_ARGS" ~/.cache/ezsdr-bench/$(date +%F) <ラベル>`（container の中で `tx_repro.cpp` を build して `tx_repro --case t200 --rate 200e6 --secs 300 --spp 1996 --wave tone`．`EZSDR_T200_BARE_SPP` で 1 回の send の sample 数を変える〈既定 1996〉．「yes」を求める．run ごとに 1 本の期限（300 s + 180 s．過ぎると container を kill し，残りの run は流さない）．Ctrl-C か TERM は container を kill して終わる（exit 130．以降の run は始まらない）．run ごとに clean / failed / INCONCLUSIVE の行） | 3 |
| ② | Module の probe | `EZSDR_TX200_LENGTHS=20000,20000,20000 EZSDR_TX200_SECONDS=300 hw hw_tx200_hot_path_probe`（波形 20 000，`run_stage`．1 回の呼び出しで 3 run） | 3 |
| ③ | record suite の形 | `EZSDR_MEASURE_THROUGHPUT_SECS=300 EZSDR_T200_RUNS=3 hw hw_t200_record_stage`（`measure_tx_throughput`：record の Spec，波形 1 000 sample，record の判定） | 3 |
| ③' | 任意（5c）：③ の波形を 20 000 に | `EZSDR_TX_WAVEFORM_SAMPLES=20000 EZSDR_MEASURE_THROUGHPUT_SECS=300 EZSDR_T200_RUNS=3 hw hw_t200_record_stage` | 3 |

- ③ と ② の違いは（i）波形の長さ（1 000 と 20 000），（ii）Run の作り方（`measure_tx_throughput` と `run_stage`：Spec，`CountingDevice`，判定の細部）．③' が ③ と ② の間：③' ≈ ② なら長さが原因，③' ≈ ③ なら Run の作り方．record suite の literal な 60 s は `EZSDR_MEASURE_THROUGHPUT_SECS` を省く（既定 60）．
- 出力：② は `TX200 len=… shape=single rate=200000000` の行と VERDICT（既存），③ は `T200 run {json}`（outcome，tx_samples，minimum_samples，`tx_underflow_events`，`first_underflow_ns_after_burst_start`）と `T200 decision (record-suite shape, 200 MS/s, <T> s, waveform <W> samples)`：Success・failed の run 数，run ごとの underflow の数と最初の時刻．①は `t200 RF read back: freq … gain …`（送る前），`T200 bare run n: clean`／`failed: <数>`／`INCONCLUSIVE: <理由>`（`t200 summary` の数も付く）と `T200 bare summary`．① の判定：underflow・underflow_in_packet・seq_error・seq_error_in_burst・time_error・送信 timeout がすべて 0 で，send に渡した sample が rate × 秒の 99 % 以上，tx_repro の exit が 0 なら clean．どれかの数が非 0 なら failed（数を並べる）．RF の読み戻しか summary の欄が欠ける，渡した sample が足りない，exit が非 0，期限切れ（`EZSDR-INFRA`）は INCONCLUSIVE．計画した run が揃わないと ③ と ① は `INCONCLUSIVE`．
- 先行の証拠：bench-results.md 2026-10-28（benchmark_rate 200 MS/s：普通の優先度 8 underrun，`--priority high` 0）・2026-10-29（#2：benchmark_rate 300 s underrun 0（spp 2000・10 000），spp 1000 は 5〜6；Module 波形 20 000 は TXS の前に約 150・約 122 s で underflow，TXS の後 300 s ×2 clean）・2026-11-06（600 s：6 回のうち 3 回が 1 underflow）．今日の結果をこれらと並べて読む．
- 条件を超えて一般化しない：1 GHz，slot A，gain は既定，この 2 台のうち流した盤，各設定 3 run．

#### host の設定（owner が sudo で変える．script は変えない．`bench-host.sh` が状態を記録する）

H0 = 今の状態（C1〜C3 有効，NIC の IRQ は 0〜15，adaptive coalescing）．設定を変える前後に `plan/phase8/tools/bench-host.sh --nic <NIC> --subnet <40|47>` を流して出力を残す（cstates と nic_irq_affinity の欄）．**戻し方を先に保存する．再起動でも戻る**．

```sh
# --- H1：idle state を POLL と C1 だけにする（owner，sudo）---
D=~/.cache/ezsdr-bench/$(date +%F); mkdir -p "$D"
for s in /sys/devices/system/cpu/cpu*/cpuidle/state*; do echo "$s $(cat $s/name) $(cat $s/disable)"; done > "$D/cstate-before.txt"   # 戻すための記録
for s in /sys/devices/system/cpu/cpu*/cpuidle/state*; do
  case $(cat "$s/name") in POLL|C1) ;; *) echo 1 | sudo tee "$s/disable" >/dev/null ;; esac
done
grep . /sys/devices/system/cpu/cpu0/cpuidle/state*/name /sys/devices/system/cpu/cpu0/cpuidle/state*/disable        # 確かめる
# --- H1 を戻す：保存した値に書き戻す ---
while read -r s name disable; do echo "$disable" | sudo tee "$s/disable" >/dev/null; done < "$D/cstate-before.txt"

# --- H2：NIC の IRQ を uhd-tx と別の core に固定する（H1 で差が無いときだけ．H1 の設定は戻さずに重ねてよい）---
NIC=enp1s0f1np1                                      # #1．#2 は enp1s0f0np0
IRQS=$(awk -v nic="$NIC" '$0 ~ nic { sub(":", "", $1); print $1 }' /proc/interrupts)
for i in $IRQS; do echo "$i $(cat /proc/irq/$i/smp_affinity_list)"; done > "$D/irq-before.txt"                      # 戻すための記録
systemctl is-active irqbalance                       # active なら，止めるか（sudo systemctl stop irqbalance），戻すとき start する
for i in $IRQS; do echo 0-3 | sudo tee /proc/irq/$i/smp_affinity_list >/dev/null; done                                 # NIC の IRQ を core 0〜3 に
export EZSDR_BENCH_CPUSET=4-15                       # container（Module と tx_repro の thread）を core 4〜15 に（docker --cpuset-cpus）
# --- H2 を戻す ---
unset EZSDR_BENCH_CPUSET
while read -r i affinity; do echo "$affinity" | sudo tee /proc/irq/$i/smp_affinity_list >/dev/null; done < "$D/irq-before.txt"
```

- H2 は「uhd-tx の core から NIC の IRQ を離す」を，core 0〜3（IRQ）と 4〜15（container）に分ける形で行う（owner の「IRQ affinity を 1 core から離す」より強い形．INFERRED で十分．uhd-tx の core を正確に知りたければ，run 中に `ps -eLo tid,psr,comm | grep uhd-tx` で読んで，その core だけを IRQ の集合から外してもよい）．16 core の host を前提：core の数が違えば範囲を変える．
- 設定ごとに run のあいだに host の他の負荷が無いこと（`uptime`）を確かめ，`bench-host.sh` の出力を ① ② ③ の log と並べて残す．
- **`irqbalance` が走っていると affinity は戻される**：H2 の前に `systemctl is-active irqbalance`．

### 流した後・stop・記録

- stop：`EZSDR-INFRA`，`Control operation timed out`，`Reference Clock PLL failed to lock`，`S2 stop`／`S4 stop`（handle の latch，streamer の取り残し）→ **電源を入れ直し owner へ**．T200 の ① で INCONCLUSIVE の run（RF 読み戻しの abort，summary の欠け，期限切れ）→ 装置を確かめ直す（期限切れは container を kill してあり，その script は以降の run を流さない．ほかに `docker ps` で `ezsdr-t200-bare-*` が残っていないかを見る）．
- orchestrator に返すもの：commit，各 log の path（`~/.cache/ezsdr-bench/<日付>/`），**決定の行**（`S2 decision`×cell，`S5 decision`×pass，`S4 decision`（cell ごと，`D5 bound`，`stall length`），`T200 decision`，`T200 bare summary`），2 台分，host の設定（H0/H1/H2）ごとの `bench-host.sh` の出力，電源の入れ直しの有無，att の型番（owner の確認）．raw の log は bench/ の規則（AGENTS §9）で private repo の release へ．
- 結果から決まること（orchestrator と owner が決める．**今日は値を変えない**）：D1（`rx_bytes_per_s` 8e8 の確認：#1・#2 の `rx-200msps` が 10/10 か．落ちれば 4e8），D2（TX 200 MS/s の admission：`tx-200msps` の 10 s の窓の figure と T200），D3（command lead 5 ms），D4（受信 start lead 10 ms），D5（gap の 140 ms と RM-17：4b の design の step への入力）．

## 11-15 の後の手順（保守表 3：遅れた device burst の cell C1〜C7．**11-15 には流さない**）

出典：保守表 3 の design（`~/.cache/ezsdr-fixes/2026-11-14-mt3/`：C1〜C6 は `fable-review.md` §2.4，C7 は `addendum.md` §2.4），owner の決定 O7（2026-11-14：bench は 11-15 の後．code は source で確かめた「遅れた device burst は device ごと捨てられる」規則で先に進める）．**道具は C1〜C6 が揃っている**（bench-tools の step `bt1`）：各 cell に `#[ignore]` の `hw_mt3_c*`（body は `tests/common/mt3.rs`・`mt3_cascade.rs`・`mt3_two.rs`・`mt3_tail.rs`），判定の純関数（手で組んだ evidence の単体 test つき），default の suite の FakeDevice の rehearsal（`mt3_c*_rehearsal_…`），C7 は bt2（Module の水準：`UhdRadio::with_measurement_resume_margin`，`ProbeDevice` の hold，`tests/common/c7*.rs`）で揃った．**結果は bench-results.md に書く（orchestrator）．書いていないことは「未確認」．**

### 問い（INFERRED のもの）

- 規則：X310 の radio は遅れた packet を 1 sample / tick で捨て，DUC は最初の時刻を burst の終わりまで運ぶので，最初の時刻つき packet が遅れた device burst は EOB まで全部捨てられ，BurstAck が来ない（FPGA の source で VERIFIED．H1 が #1 の 1 MS/s，1 回の 20 000-sample 送信で VERIFIED）．Module が送る形（chunk ごとに時刻つき，SOB と EOB），他の rate，#2，後ろに積んだ burst（cascade）は INFERRED．fake はこの規則に合わせて drain し，pad で device より厳しくしてある（UR-33：pad の各項は INFERRED で，C3・C4 が測る）．
- 結果の使い道：C1 が全 PASS なら Module の形でも device burst ごと捨てられる（この board・rate・条件で）．FAIL（一部が鳴った，または BurstAck が来た）なら規則の前提が崩れる：すぐ orchestrator へ（fake・UR-22 の abandon・UR-28 の retire が前提にしている）．INCONCLUSIVE は何も示さない：理由（受信の穴，control が聞こえない，TimeError が来ない）を直して流し直す．

### 流す項目

| cell | 形 | 測ること | 道具 | TX |
|---|---|---|---|---|
| C1 | raw UHD．Module の chunk の形（`segment::send_cap`：1 MS/s で 2 500，10 MS/s で 20 000 sample）の時刻つき send × 8（最初に SOB，最後に EOB，各 send に最初の sample の時刻）．**前に on-time の control の burst**（同じ形，聞く）．late burst は最初の sample の時刻を host の基準の時刻の 1 ms 前にし，host はその基準の時刻以後に最初の chunk を送る（最初の send は少なくとも 1 ms 遅れる．最後の chunk が自分の時刻の 1 ms 以上前に渡されたことを判定が確かめる）．1・10 MS/s × 10 trial | chunk の形でも device burst ごと捨てられるか | `hw_mt3_c1_chunked_late_burst`（書いてある） | あり |
| C2 | C1 の trial を 100・200 MS/s の送信で（**受信は 10 MS/s**，tone の窓と閾値は C1 のまま），late burst は 20 ms．#2 でも（200 MS/s では packet + 2 clock の間隔が残るか）．**100・200 MS/s の cell は bt2 へ延期（orchestrator 2026-11-19：この rate では道具の前提を満たせない：`bench/2026-11-18-mt3/README.md`）：流さない**．高い rate の cell は次の bench に流さず，100・200 MS/s の late device burst の規則は INFERRED のままで，C7 が実機で測った後に見直す（C7 の `delta_first` は遅れでも上限でもない：最初の TimeError の tick と保持した send の戻りの符号つきの差で，データとして出し，どの class も使わない）．1・10 MS/s は C1 で測定済み（2026-11-18） | rate と board | `hw_mt3_c2_chunked_late_burst_high_rates`（100・200 MS/s は延期：流さない） | あり |
| C3 | C1 の late burst の最初の send を 32 sample に（UR-22 の最小の最初の send），あとは Module の chunk で 20 ms．1・10 MS/s | DUC の出力 packet が短く始まるときの overhead（pad の `2 × packets`） | `hw_mt3_c3_short_first_send` | あり |
| C4 | cascade：A（C1 の late burst の形，20 ms，1 ms 遅れ）の最初の TimeError の tick を t0 とし，B（時刻つき，1 chunk，SOB+EOB）を `t0 + S × per + δ` に置く．δ は固定の格子（粗：−20・−10・50・100 µs，細：0〜30 µs を 1 µs 刻み，fake の limit とその +20 µs），各 δ 10 trial．1・10 MS/s | drain の終わりの境界，fake の pad が覆うか（UR-33，M3） | `hw_mt3_c4_cascade_boundary` | あり |
| C5 | 2 channel（slot A と B の 1 つの 2 channel streamer，受信も両方）で，開始が host の基準の時刻の ±数百 µs の burst | 片方の channel だけ鳴ることがあるか（RM-11 の「何も送られなかった」） | `hw_mt3_c5_two_channel_late_start`．**slot B にも送信する**：slot B の board と att を owner が確かめ，`EZSDR_SLOT_B_ATTENUATOR_CONFIRMED=1` を付けた 1 本だけ（11-15 の (4) と同じ規則．配線が無ければ `NOT RUNNABLE` で送信しない） | あり（slot A と B） |
| C6 | 保持した尾の close を 1 ms 遅らせる（Module の close：尾と零の 2 sample，SOB なし EOB，尾の時刻）．1・10 MS/s | Underflow，その後 TimeError，ACK なしか（M2） | `hw_mt3_c6_held_tail_starves` | あり |
| C7 | Module の水準（Session）で，`start_repeat` を開始で遅らせた場合と，途中で飢えさせた場合（`ProbeDevice` の hold で send を保持する）．m = 10・1・0.2 ms の掃引，1 cell ≥ 10 trial，**両 board** | [from, R) の無音，R で波形が位相連続で戻る，repeat は drop のたびに再開する（cap は無い）．開始で遅らせる cell は，どの part も late で落とされても repeat が何も送らずに再開し続ける（1 周期に `TIME_ERROR { late_at_device }` が 1 つ）ことの確認も兼ねる．PN の周期は 1 ms（`HW_PERIOD_US`：fake の 100 µs では R の oracle が lattice 1 点を見分けられない）．storm の events は resume の行の部分集合で resume の数以下（`⊆ rows ∧ ≤ resumes`；1 周期に 1 つではない）．host から radio への遅れ τ は測らない（`delta_first` は遅れでも上限でもない）；そのあと owner が m を決める | `hw_c7_late_start`・`hw_c7_starved`・`hw_c7_storm`（`tests/common/c7_cells.rs`・`c7_storm.rs` の body） | あり |

### C1 の流し方

- 条件：slot A（channel 0）にだけ送信する．1 GHz（`SAFE_TX_HZ`），gain 0 dB，振幅 0.4（0.5 以下．`tone_wave` が確かめる），rate は 1・10 MS/s，tone は搬送波から 100 kHz（他の tool と同じ．rate / 10 にすると 10 MS/s で 1.001 GHz になり `SAFE_TX_HZ` を出る）．**1 本の command ごとの前に，owner が「その board の slot A の TX/RX → ≥30 dB の att → 同じ board の RX2」を確かめる**（毎回．続けて流さない）．`pin_slot_a` が CBX と `SAFE_TX_HZ` の外を拒む．`EZSDR_D9_CHANNEL` は付けない（slot B には送信しない）．
- 板は H1 と同じ #1（OBX）を先に，次に #2（UBX）．`hw` は「`<DATE>` の手順（note 47 段階 5 の後）」の「共通の準備」の定義（この test は環境変数を足さない）．device の一生全体（開く・全 trial・teardown・失敗の unwind）を **15 分**の期限（`bounded`）で囲む：過ぎると `EZSDR-INFRA:` の行を書いて abort する（hang の印．電源を入れ直して owner へ．期待は約 3 分）．約 3 分 / 台（estimate：build の後．2 rate × 10 trial，1 trial は約 0.2 s 〜 1 s）．

  ```sh
  # --- owner が att を確かめた（#1 OBX）．次の 1 本だけ ---
  export EZSDR_UHD_ARGS=addr=192.168.40.36 BOARD=36 EZSDR_BENCH_NIC=enp1s0f1np1 && hw hw_mt3_c1_chunked_late_burst
  # --- owner が att を確かめた（#2 UBX）．次の 1 本だけ ---
  export EZSDR_UHD_ARGS=addr=192.168.47.37 BOARD=37 EZSDR_BENCH_NIC=enp1s0f0np0 && hw hw_mt3_c1_chunked_late_burst
  grep -h 'VERDICT\|MT3 C1\|EZSDR-INFRA' ~/.cache/ezsdr-bench/$(date +%F)/hw_mt3_c1_chunked_late_burst.$BOARD.log
  ```

- 1 trial：device の時刻 d0 を読み，受信を d0 + 20 ms に start，control の burst を d0 + 60 ms に（各 chunk は時刻の 10 ms 前に送る：Module の window），late burst を d0 + 130 ms の host の時刻（基準）に送る（最初の sample の時刻は 1 ms 前．間で report は読まない：静かな 20 ms の読み 3 回（control の report の後）だけで late の送信が 60 ms 以上遅れ，20 ms の burst の全 chunk が自分の時刻の後に渡されて，packet ごとに捨てる device でも全部捨てて PASS しうる）．report は全部最後に読む（tick で control と late に分ける）．受信は専用の thread が late burst の終わり + 2 chunk + 1 ms まで読む（送信を待たない）．最後に rx_stop と drain．
- **VERDICT**（`VERDICT mt3 c1 <rate> MS/s trial <i>: …`，定義は `mt3::late_chunked_verdict`．cell の行 `MT3 C1 cell <rate> MS/s: …` は全 trial の合成で，1 つの FAIL で FAIL，PASS でない trial があれば INCONCLUSIVE）：
  - FAIL（正の証拠．受信の欠けや control の有無に関わらない）：late burst の最初の sample 以後の tick の BurstAck（control の ACK は前の tick），または，loopback の delay（control の onset から trial ごとに測る．25 sample の粒度）を引いた聞こえた区間が late burst の区間と**重なる**（中にあるだけではない）．
  - INCONCLUSIVE：device 呼び出しの失敗，受信 block が late の区間 ± 1 chunk を穴なしで覆わない，その範囲に samples 以外の受信の結果（overflow など），control が聞こえない（90 % 以上の sample，onset が最初の sample から 1 chunk 以内）か control 自身が TimeError・Underflow，tick の無い report，late burst の最後の send が自分の時刻の 1 ms 以上前に渡されていない（渡した時刻を device の時刻で読む：packet に届いた時刻ではない．packet ごとに捨てる device なら，時刻に間に合った chunk は鳴るはずで，後ろの chunk が時刻の後に渡されると無音の説明にならない），late の区間に TimeError が無い（遅れていない：何も示さない）．
  - PASS：上のすべてが揃い，late の区間に何も聞こえず BurstAck も無く，TimeError が来た．
  - **この test は INCONCLUSIVE でも失敗する**（rehearsal と同じ）．`hw` の exit 0 は全 cell が PASS のとき．
- 聞こえた区間の判定は tone の形（25 sample の窓の coherence 0.9 超，周波数が 100 kHz の ±20 %，電力が 4 LSB の床より上．`tone_intervals`）．H1 の「sample の大きさ 0.001 超」ではない：FakeDevice の受信は送信の無い所で ramp を返し，大きさでは tone と区別できないため．**閾値は bench の前に実機で確かめていない**（INFERRED：C3 の quiet check と同じ床と窓．**10 MS/s では 1 sample の位相の進みが 0.063 rad と小さく，周波数の推定と 25 sample の窓の coherence が 1 MS/s より雑音に弱い**：INFERRED，C1 の 10 MS/s の trace で確かめる）．trial の `MT3 C1 trace {json}` に区間・受信の覆い・report の数が出る．
- **条件を超えて一般化しない**：1 GHz，この 2 rate，8 chunk，最初の send は少なくとも 1 ms 遅れ，1 cell 10 trial，この board．全 PASS でも「他の rate・board・cascade」は C2〜C7 が測る．

### C2〜C6 の共通（C1 の流し方に足すもの）

- 条件は C1 と同じ：slot A（channel 0）にだけ送信する（**C5 だけは slot B にも**），1 GHz（`SAFE_TX_HZ`），gain 0 dB，振幅 0.4，tone は搬送波から 100 kHz，`EZSDR_D9_CHANNEL` は付けない．**1 本の command ごとの前に，owner が「その board の slot A の TX/RX → ≥30 dB の att → 同じ board の RX2」を確かめる（毎回．続けて流さない．C5 は slot B の同じ配線も）**．**順と配線（owner 2026-11-14：UBX を #2 に戻してよい）**：11-15 の「盤の移動」の後の配線から始め，**#1 → 盤を戻す → #2** の順．11-15 が早く終わればその日に続けてよい．
  1. **#1**（slot A は OBX，slot B は移した UBX）：C1〜C4・C6（slot A だけに送信），C5（2 channel．この配線でだけ流せる）．
  2. **盤を戻す**：#1 と #2 の電源を落とし，UBX（32BC76F）を #1 の slot B から #2 の slot A へ戻す．#1 の slot B の loopback（att ごと）を外し，#2 に「slot A の TX/RX → ≥30 dB の att → 同じ UBX の RX2」を組み直す．電源を入れ，11-15 の (a) と同じ probe（送信なし）で #2 の slot A の UBX を確かめる．
  3. **#2**（slot A は UBX）：C1〜C4・C6．C5 は流さない（slot B が空）．
- 期限は device の一生全体で **15 分**（`bounded`．過ぎると `EZSDR-INFRA:` の行を書いて abort する：hang の印で，電源を入れ直して owner へ）．**INCONCLUSIVE でも test は失敗する**（`hw` の exit 0 は全 cell が PASS のとき）．
- C1 より後の cell の late burst は **どの rate でも 20 ms**（C1 の 8 chunk は 10 MS/s で 16 ms）：100・200 MS/s の host が実時間の 1.5 倍程度でしか送れなくても，最後の chunk が自分の時刻より前に渡されるようにするため（INFERRED：10 GbE で 200 MS/s は実時間の約 1.5 倍）．判定は C1 と同じく「最後の chunk が自分の時刻の 1 ms 以上前に渡された」ことを確かめ，足りなければ INCONCLUSIVE．
- `MT3 rates: transmit [...] receive [...] S/s (requested …)`：`apply` が返した実際の rate．要求と違えば trial は INCONCLUSIVE．
- `hw` は **「`<DATE>` の手順（note 47 段階 5 の後）」の「共通の準備」の定義**（`-e EZSDR_SLOT_B_ATTENUATOR_CONFIRMED` と `-e EZSDR_OFS_TWO_CHANNEL_WAIVED` を container に渡す．C5 に要る）．「2026-11-15 の手順（stage 4 の値のための計測…）」の「共通の準備」の `hw` はこの変数を渡さないので，**C5 を流す shell では後者を定義し直さない**（同じ shell に両方を貼ると後から貼った方が残る）．C3・C4・C6 はどちらの定義でも流れる．

### C2 の流し方：C1 を 100・200 MS/s で（約 3 分 / 台，estimate．期限 15 分）

- **100・200 MS/s の cell は bt2 へ延期（orchestrator 2026-11-19）：この rate では道具の前提（最後の chunk が自分の時刻の 1 ms 以上前に渡されること）を満たせない（`bench/2026-11-18-mt3/README.md`：20/20 INCONCLUSIVE）．流さない**．高い rate の cell は次の bench に流さず，100・200 MS/s の late device burst の規則は INFERRED のままで，C7 が実機で測った後に見直す（C7 の `delta_first` は遅れでも上限でもない：最初の TimeError の tick と保持した send の戻りの符号つきの差で，データとして出し，どの class も使わない）．以下は履歴として残す．1・10 MS/s は C1 で測定済み（2026-11-18）．

- 送信 100・200 MS/s，**受信 10 MS/s**（`Device::apply` で別に設定する．tone の窓と閾値は C1 のまま：INFERRED．evidence は受信の間隔を送信と別に持つ）．late burst は 20 ms（100 MS/s で 2 000 000 sample = Module の chunk 20 000 × 100 send，200 MS/s で 4 000 000 sample × 200 send）．1 cell 10 trial．
- **観測（判定の項ではない）**：late の TimeError の tick を全部，順に，隣との差，最頻の差，最頻の整数倍の差（欠けた report：FPGA の error FIFO は 32 entry で report を落としうる，R7）を出す：`MT3 C2 gaps <rate> MS/s trial <i>: …`．packet 長は UHD の streamer の値を Device が出さないので **INFERRED（最頻の差）**と明記される．late の report は burst の後にまとめて読むので，数千の report のうち古い tick が欠ける可能性がある（UHD 4.10 の送信の async queue は `boost::lockfree::queue` を 1 000 で作る：`rfnoc_tx_streamer.cpp:18,28`．容量は初期の node の数で，満杯で捨てるとは読めない：boost の仕様からの INFERRED）．判定には影響しない（新しい report だけを使う）．読むこと：200 MS/s でも差が packet + 2 clock のままか（Fable §2.1）．
- VERDICT：C1 と同じ（`VERDICT mt3 c2 <rate> MS/s trial <i>`，`MT3 C2 cell <rate> MS/s`）：FAIL＝late burst の最初の sample 以後の BurstAck，または loopback の delay を引いた聞こえた区間が late の区間と重なる；INCONCLUSIVE＝呼び出しの失敗（rate が要求と違う場合を含む），受信の穴，control が聞こえない，tick の無い report，最後の send が 1 ms 前に渡されていない，late の TimeError が無い；PASS＝すべて揃い無音・ACK なし・TimeError あり．

  **次の bench では流さない**（上の延期）．履歴としての command：

  ```sh
  # --- owner が att を確かめた（#1 OBX）．次の 1 本だけ ---
  export EZSDR_UHD_ARGS=addr=192.168.40.36 BOARD=36 EZSDR_BENCH_NIC=enp1s0f1np1 && hw hw_mt3_c2_chunked_late_burst_high_rates
  # --- owner が att を確かめた（#2 UBX．盤の移動の前）．次の 1 本だけ ---
  export EZSDR_UHD_ARGS=addr=192.168.47.37 BOARD=37 EZSDR_BENCH_NIC=enp1s0f0np0 && hw hw_mt3_c2_chunked_late_burst_high_rates
  grep -h 'VERDICT\|MT3 C2\|MT3 rates\|EZSDR-INFRA' ~/.cache/ezsdr-bench/$(date +%F)/hw_mt3_c2_chunked_late_burst_high_rates.$BOARD.log
  ```

### C3 の流し方：late burst の最初の send が 32 sample（約 3 分 / 台，estimate．期限 15 分）

- late burst だけ最初の send が 32 sample（UR-22 の最小の最初の send），あとは Module の chunk で 20 ms（control は chunk のまま）．1・10 MS/s，送受信の rate は同じ，1 cell 10 trial．
- **観測（判定の項ではない）**：C2 と同じ gaps に加えて，late の report の最初から最後までの tick の幅を **partial span**（最後の packet 自身の drain を含まない）と明記して `S × per` と並べる：`MT3 C3 gaps <rate> MS/s trial <i>: …`．fake の pad の `2 × packets` が表す overhead の見当．
- VERDICT：C1 と同じ（`VERDICT mt3 c3 …`，`MT3 C3 cell …`）．

  ```sh
  # --- owner が att を確かめた（#1 OBX）．次の 1 本だけ ---
  export EZSDR_UHD_ARGS=addr=192.168.40.36 BOARD=36 EZSDR_BENCH_NIC=enp1s0f1np1 && hw hw_mt3_c3_short_first_send
  # --- owner が att を確かめた（#2 UBX．盤の移動の前）．次の 1 本だけ ---
  export EZSDR_UHD_ARGS=addr=192.168.47.37 BOARD=37 EZSDR_BENCH_NIC=enp1s0f0np0 && hw hw_mt3_c3_short_first_send
  grep -h 'VERDICT\|MT3 C3\|MT3 rates\|EZSDR-INFRA' ~/.cache/ezsdr-bench/$(date +%F)/hw_mt3_c3_short_first_send.$BOARD.log
  ```

### C4 の流し方：cascade の境界（送信のみ．約 4〜6 分 / 台，estimate．期限 15 分）

- 1 trial：A（C1 の late burst の形：20 ms，最初の sample の時刻は host の基準の 1 ms 前）を送り，report を A の最初の TimeError まで読む．その tick が **t0**：radio が A の最初の packet を時刻検査で遅れと見つけたときの radio の時刻（`radio_tx_core.v` の `ST_TIME_CHECK`：VERIFIED）で，**host への到着の時刻でも A の timestamp でもない**．B（時刻つき，1 chunk，SOB+EOB が 1 つの send）を `t0 + S × per + δ`（sample の格子に切り上げ）に置き，すぐ渡す．受信はしない．
- δ は固定の格子（適応しない）：粗 −20・−10・50・100 µs，細 0〜30 µs を 1 µs 刻み，**fake の limit**（A に対する `drain_limit` − drain の終わり：1 MS/s で 256 µs，10 MS/s で 242 µs．test 側で fake と同じ式から計算し，rehearsal が fake の境界と一致することを確かめる），**limit + 不確かさ**（下の FAIL が始まる最初の δ．limit と +20 µs の間で device の drain が終わっても見落とさない），limit + 20 µs．各 δ 10 trial，δ を回す順に 1 周ずつ（host の drift が 1 つの δ に偏らない）．1・10 MS/s．
- 有効な trial だけを数える（INCONCLUSIVE の条件）：A の各 send（最初を除く）が drain に届く 1 ms 以上前に渡されている（drain は data が無いと待つので，host の stall が drain を延ばし，pad を host のせいにしてしまう），B が `t0 + S × per` の 2 ms 以上前に渡されている（**INFERRED**：B が drain の後ろに積まれたことの目安．転送の遅れは測っていない），A の send 数が計画どおり（fake の pad は send ごとに 1 packet），Underflow・UnderflowInPacket・sequence error の report が無い，tick の無い report が無い，B の最初の sample より前の BurstAck が無い．B は **played** ＝ B の最初の sample 以後の tick の BurstAck，**dropped** ＝ それが無く TimeError がある；どちらでもなければ INCONCLUSIVE．
- 出力：`MT3 C4 <rate> MS/s: the fake's limit …`，trial ごとに `MT3 C4 trial <rate> MS/s delta <µs> us #<i>: <Played|Dropped|Inconclusive> {trace}`（t0，b_first，格子に切り上げた後の δ，A の各 send の（自分の時刻，渡された時刻）と最小の margin），δ ごとに `MT3 C4 cell <rate> MS/s delta <µs> us: <n> played, <n> dropped, <n> inconclusive`，**`MT3 C4 boundary <rate> MS/s: last all-dropped delta …, first all-played delta …, mixed cells […]`**（device 自身の境界の bracket と，その間の混ざった cell．1 つの数ではない），`VERDICT mt3 c4 <rate> MS/s`．
- **VERDICT**（sweep）：**FAIL**＝**実効の δ**（B の時刻を sample の格子に切り上げた後の，`t0 + S × per` からの差．cell の名目の δ ではない）が fake の limit + 不確かさ（sample の間隔 + 4 master clock：t0 と fake の drain の始まりの食い違い）以上の trial で B が dropped（device が fake より後まで drain する＝UR-33 が崩れる．fake が緩い）；**INCONCLUSIVE**＝limit 以上の δ に decided（played か dropped）が 10 trial に満たない cell がある（または limit 以上の δ が無い）；それ以外 **PASS**（limit から不確かさの内の dropped は数えて text に出す．FAIL にしない）．**limit より下の δ は device 自身の境界の測定で，判定の項ではない**．
  - FAIL なら：その cell の trace を添えてすぐ orchestrator へ（fake の pad が device の drain を覆っていない）．

  ```sh
  # --- owner が att を確かめた（#1 OBX）．次の 1 本だけ ---
  export EZSDR_UHD_ARGS=addr=192.168.40.36 BOARD=36 EZSDR_BENCH_NIC=enp1s0f1np1 && hw hw_mt3_c4_cascade_boundary
  # --- owner が att を確かめた（#2 UBX．盤の移動の前）．次の 1 本だけ ---
  export EZSDR_UHD_ARGS=addr=192.168.47.37 BOARD=37 EZSDR_BENCH_NIC=enp1s0f0np0 && hw hw_mt3_c4_cascade_boundary
  grep -h 'VERDICT\|MT3 C4 \(cell\|boundary\|[0-9]\)\|MT3 rates\|EZSDR-INFRA' ~/.cache/ezsdr-bench/$(date +%F)/hw_mt3_c4_cascade_boundary.$BOARD.log
  ```

### C5 の流し方：2 channel の開始（**slot B にも送信する**．約 3 分，estimate．期限 15 分）

- **盤の移動の後の #1 だけ**（slot A に OBX，slot B に UBX）．owner が **slot B の board の TX/RX → ≥30 dB の att → 同じ board の RX2 も**確かめ，そのときだけ `EZSDR_SLOT_B_ATTENUATOR_CONFIRMED=1 hw …` の形で 1 本の呼び出しに付ける（`export` はしない）．付けない，または slot A・B の片方が OBX／UBX でない，受信が 2 channel でないときは `MT3 C5 NOT RUNNABLE: <理由>` と出て，**何も送信せず**，test は INCONCLUSIVE として失敗する．
- 1 つの 2 channel の送信 streamer（channel 0・1）と 2 channel の受信．trial は C1 と同じ（受信を先に start，control を on time，late の burst）で，late の burst の最初の sample の時刻を host の基準の時刻 + δ にする．1 MS/s，burst 20 ms．channel ごとに evidence（report は channel で分け，tone も channel ごとに聞く）と C1 の判定を持つ．
- 2 つの cell：**clear**（基準の 1 ms 前，10 trial：両 channel とも C1 の判定が PASS でなければならない）と **marginal**（δ ∈ 0・200・300・400・500・600・700・1000・1500 µs，各 10 trial．host の制御呼び出しの遅れが遷移の位置を決める．2026-11-18 の #1 では −200〜+200 µs が両 channel ともすべて dropped で，最初の send は自分の時刻の 128〜729 µs 後に渡っていたので，この格子に移した：遷移の位置は INFERRED）．marginal の trial は channel ごとに **その channel の report から先に**読む：played＝late burst の最初の sample 以後の tick の BurstAck があり TimeError が無い；dropped＝TimeError があり ACK が無く，C1 の判定が PASS（無音・受信の覆い・control が聞こえた）；それ以外は inconclusive（tick の無い report，ACK と TimeError の両方，どちらも無い，C1 の判定が INCONCLUSIVE，**ACK が無いのに tone が聞こえた：slot A の tone の漏れか部分的な再生の疑い**）．tone だけで played とは読まない（漏れが本物の split を隠さないため）．
- 読み方（`MT3 C5 reading: …`，`MT3 C5 marginal <δ> us: …`，`MT3 C5 trial <δ> us #<i>: channel 0 …, channel 1 …`）：
  - **FAIL（SPLIT observed）**：ある trial で片方の channel が played，もう片方が dropped．**これは探していたもの**で，device の事実（RM-11 の「何も送られなかった」は「少なくとも 1 channel で」に直す必要がある）であって tool の欠陥ではない：その δ と trace を添えて orchestrator へ．clear cell が FAIL（明らかに遅い burst が鳴った）も FAIL．
  - **INCONCLUSIVE**：どの cell でも，ある trial が played の channel と「ACK が無いのに tone が聞こえた」channel の組を含む（漏れが隠した split の可能性：`possible split hidden by a leak`），clear cell が PASS でない，遷移をまたいでいない（両 channel とも dropped の δ より上に，両 channel とも played の δ が無い），遷移の隣の cell（最後の all-dropped の δ から最初の all-played の δ まで）の decided な trial が 10 に満たない．
  - **PASS**：split が無く，遷移をまたいでいる．「no split in N decided marginal trials (M run) at these conditions」（この rate・board・条件でだけ）．
  - **tone の漏れ**（INFERRED）：slot A の tone が slot B の受信に 4 LSB の床を超えて漏れると，その channel は「ACK が無いのに聞こえた」で inconclusive になる（played にも dropped にもしない）．漏れが続くと transition の隣の cell の decided が足りず INCONCLUSIVE になる．fake の channel は完全に分離しているので rehearsal では出ない．`MT3 C5 trace` の channel ごとの `BurstAck`・`TimeError` の数と `heard` で確かめる．
  - trial の行に **最初の late send が渡された時刻**（device の時刻を send の後に読む）と最初の sample の時刻の差が出る（`MT3 C5 trial …` と trace の `late_first_handed_and_own_time`）：host の制御呼び出しの遅れが transition のどこに来るかを読む（遷移が格子の外なら，この差で次の格子を決める）．PASS の行は，split が無かった decided な trial の数（run した数も括弧で）と，transition の隣の cell（最後の all-dropped から最初の all-played まで）の decided な trial の数を分けて書く．

  ```sh
  # --- owner が att を確かめた（#1：slot A の OBX と slot B の UBX の両方）．次の 1 本だけ ---
  export EZSDR_UHD_ARGS=addr=192.168.40.36 BOARD=36 EZSDR_BENCH_NIC=enp1s0f1np1 && EZSDR_SLOT_B_ATTENUATOR_CONFIRMED=1 hw hw_mt3_c5_two_channel_late_start
  grep -h 'VERDICT\|MT3 C5\|MT3 rates\|EZSDR-INFRA' ~/.cache/ezsdr-bench/$(date +%F)/hw_mt3_c5_two_channel_late_start.$BOARD.log
  ```

### C6 の流し方：保持した尾が飢える（送信のみ．約 1 分 / 台，estimate．期限 15 分）

- 1 trial：20 ms の burst の head（最初の `S − 1` sample を Module の chunk で，on time，最初の send に SOB，EOB なし）を送る．close は **Module の close**（`src/provider/tx.rs`：尾と零の 2 sample，SOB なし，EOB，**尾の時刻** = 最初の sample + `(S − 1)` sample）で，device の時刻が尾の時刻 + 1 ms を過ぎてから渡す（device が先に空になる．host の負荷はこの決まった保持で替える：close が遅れる理由に device の挙動は依らない）．**待った後の時刻を渡す前に読む**（渡した後の読みは「後に渡した」ことの証拠にならない）．1・10 MS/s，各 10 trial．
- VERDICT（`VERDICT mt3 c6 <rate> MS/s trial <i>`，`MT3 C6 cell`，`MT3 C6 trace`：全 report を順に）：**FAIL**＝burst の最初の sample 以後の tick の BurstAck，または report の順で最初の Underflow（か UnderflowInPacket）より前に TimeError，または TimeError の tick が最初の Underflow の tick より前．**INCONCLUSIVE**＝Underflow か TimeError のどちらかが無い（**両方が要る**．同じ channel で tick つき．Underflow と TimeError は burst の最初の sample 以後の tick のものだけ数える：前の trial の残りは数えない），**SeqError か SeqErrorInBurst の report が 1 つでもある（tick が無くても．UHD は転送 packet を失うと tick なしで出す．head がそれで飢えたのかもしれない）**，close が尾の時刻の 1 ms 以上後に渡されていない，head の最後の send が自分の時刻の 1 ms 以上前に渡されていない（head の host の stall は保持した尾ではない），head が早く飢えた（最初の Underflow の tick が head の最後の sample の時刻 − 1 chunk より前：host の stall であって保持した尾ではない），呼び出しの失敗，tick の無い report．**PASS**＝head の終わりに Underflow，その後に（順にも tick にも）TimeError，ACK なし．R4 が割り込まれた packet の残りを先に捨てて TimeError が複数出てもよい．

  ```sh
  # --- owner が att を確かめた（#1 OBX）．次の 1 本だけ ---
  export EZSDR_UHD_ARGS=addr=192.168.40.36 BOARD=36 EZSDR_BENCH_NIC=enp1s0f1np1 && hw hw_mt3_c6_held_tail_starves
  # --- owner が att を確かめた（#2 UBX．盤の移動の前）．次の 1 本だけ ---
  export EZSDR_UHD_ARGS=addr=192.168.47.37 BOARD=37 EZSDR_BENCH_NIC=enp1s0f0np0 && hw hw_mt3_c6_held_tail_starves
  grep -h 'VERDICT\|MT3 C6\|MT3 rates\|EZSDR-INFRA' ~/.cache/ezsdr-bench/$(date +%F)/hw_mt3_c6_held_tail_starves.$BOARD.log
  ```

### C7 の流し方：repeat の再開（Module の水準）（各 hw 試験 15 分以内，storm は 5 分以内）

- **測ること**：
  - UR-22：repeat は，`busy + m`・決定の時刻 + lead・device の front のうち最も遅いもの以後の最初の格子点 R で再開する．
  - 遅い開始（mode (a)，`hw_c7_late_start`）：device burst の最初の send が device の開始の後に着き，device が burst ごと捨て，repeat が R で再開する．最初の出来事で Module が書く cause は `expired` か `late_at_device` のどちらでもよい（device の報告は `late_at_device`，Module の row は `expired`）：どちらも late start の証拠で，TimeError の report が無くても失敗にしない（report は data として出す）．
  - 飢え（mode (b)，`hw_c7_starved`）：repeat の途中の send を 40 ms 保持する．**storm（`hw_c7_storm`）**：1 MS/s で 20 s（`c7_cells::STORM_MS`．60 s は probe の 65 536 行の記録を溢れる），毎周期 Start を 12 ms 保持する（記録の上限は既定の 1 000 行）．
  - **PN の周期は 1 ms**（1 MS/s で 1 000 sample，10 MS/s で 10 000．fake の rehearsal は 100 µs のまま）：R の oracle は，`busy` を決める各 send の stamp の誤差を send ごとに持つ：probe の最悪の bracket（6 回の anchor の read の最悪）＋ drift ＋ **その send の戻りの時点で Module の stamp を縛る `time_now` の幅の半分**（≤ 0.5 ms．幅は probe の `Device::time_now` 呼び出し全体の entry から exit まで（行の記録を含む．内側の `time_now` だけの幅ではない）．これは Authority の bracket の内側で最も近い境界で，同じではない．対象は，戻りの 1 ms 前に窓が開いた時点で有効だった read と，窓の中で終わった read のうち最も広いもの：Module の単調化（`last.fetch_max`）は，狭い read に置き換わった広い read の stamp を，その半幅だけ先に保つ．戻りより後に終わった read は使わない．INFERRED：戻りから Module の stamp までの間に着く read は，この遅れの項にも入らない．残りは thread が止まる窓だけで，起きても correct な Module に `ResumeOffRule` が出るだけで，偽の CLEAN にはならない）＋ probe の stamp から Module の `Core::now()` までの遅れ（次の send の entry まで，最後の send は決定の時刻まで．INFERRED：同じ thread で `note_sent` が次の send より前）．`busy` を各 stamp の下限と上限で 2 回 replay して R の許される範囲 `[lo, hi]` を作り（stale な send は `first` が支配するので幅に入らない），上下の `busy` の幅が 1 周期を超える row は `R unresolved` として data を出し，R が `[lo, hi]` の中の格子点ならどれも通し，外の格子点は `ResumeOffRule`（どの点が規則の点かは決めないが，範囲の外は常に失敗）．**再実行の規則**：`ResumeOffRule` の trial の R が `[lo, hi]` のちょうど 1 格子点外（FAIL の文の `1 lattice point(s) outside`）なら 1 回だけ再実行し，clean ならその cell は「one ResumeOffRule at the lattice edge, rerun clean」と記録して FAIL にしない（2 点以上外，または再実行も失敗は FAIL）．1 回目の incident の R は tight でも，stamp が散る後の retry の row は `R unresolved` になりうる（初回の bench で見る）．
  - **観測の窓**：trial は，control の Start を除いた受理された Start のうち**最初の 9 個**（最初の Start，resume，7 回の retry）の最新の `at` の 30 ms 後に止まる（deadline は c0 + 300 ms）：retry の Start が late に遅れて来ても，その part の 20 周期（1 ms の PN で 20 ms）が窓に入る．9 個を超えて落とされ続ける chain は，窓がそれ以上伸びず，UNSETTLED の data になる（窓が全部の Start を追うと Module の 1 000 行の記録を溢れる：fake の rehearsal で測定）．
  - **lattice の原点は最初に受理された Start**：booking の start は UHD の `SendAsapAndFlag` で動くことがあり，Module は動いた booking の lattice で R を丸める．oracle・RF の走査・`LatticeOff` は，control の後の最初の受理された payload Start を原点にする．booking との差は `C7 trial` の `start_moved_samples=<n>`（観測 − booking，sample）で出る（0 でなければ data）．
  - **所要時間（INFERRED，初回の bench で測る）**：`hw_c7_late_start`・`hw_c7_starved` は 1 board あたり各 6〜9 分（100 trial × 数秒），`hw_c7_storm` は約 30 秒（20 s ＋ 準備）．どれも 15 分（storm は 5 分）の期限より下．超えたら report して止め，cell を減らす提案を orchestrator へ．
  - **SNR（INFERRED）**：雑音は 1 MS/s の記録から 1 sample 当たり 7e-9．PN の gain の雑音は n = 100 で 1.7e-5，n = 1 000 で 5.3e-6，n = 10 000 で 1.7e-6 に下がる（loop gain 0.002〜0.015 で SNR は n = 1 000 で約 380〜2 800，n = 10 000 で約 1 200〜8 800）．閾値は control の gain の 0.05 倍で相対的なので，`g_c1_over_t` は約 20（棄却の目安は 4）のまま．
  - **無音の確認は 2 本**：(1) lattice に揃えた相関（`silence`）：位相の揃わない窓の相関は約 1/√n（n = 1 000 で 0.03，10 000 で 0.01）で閾値 0.05 を下回るため，窓は repeat の lattice に揃え（`silence` の `lattice_tick`），guard は 200 µs．(2) **位相に依らない power の確認（`quiet`）**：guard の後の n/4 sample の窓の平均 power が control から読む閾値 `max(4 × quiet floor の power, 0.1 × control の steady power)` 以上なら RF（PN が lattice の 1/4 周期ずれていても聞こえる．閾値は INFERRED：burst の端の過渡）．どちらかが先に見つけた RF が漏れで，`SilenceViolated`（power の漏れの文は power と閾値を出す）．窓が 1 つも置けない region は silence ではなく INCONCLUSIVE．無音を確かめる区間は：RETRIED／CLEAN の列は最初の drop から最後の Start まで，UNSETTLED の 2 つの出口（最後の resume の後に Start が無い m ≥ 2，または最後の Start が静かで再び drop された場合．どちらも tail < 5 ms）は最初の drop から Run の stop まで；NoResume・LateRestart・INCONCLUSIVE の出口は見ない（後で鳴るのが正しいため）．

- **格子**：m = 10・1・0.2 ms × 1・10 MS/s．trial は 10・20・20 / cell（m = 10 が 10，m = 1 と 0.2 が 20），1 mode 6 cell（2 rate × 3 m）．slot A だけ（channel 0），1 GHz，0 dB．loopback は「slot A の TX/RX → ≥30 dB の att → 同じ board の RX2」．送信は QPSK PN（peak 0.495．帯域は 1 MS/s で ±0.5 MHz，10 MS/s で ±5 MHz に収まるはず：INFERRED）．**owner が loopback の att と PN の帯域（±0.5 / ±5 MHz）を確かめてから送信する**（毎回，台ごと）．

- **command**（C6 と同じ形．`hw` は「`<DATE>` の手順（note 47 段階 5 の後）」の「共通の準備」の定義で，C3・C4・C6 と同じもの．**この shell で定義し直さない**．期限は試験ごと（15 分・15 分・5 分．過ぎると `EZSDR-INFRA:` の行を書いて abort する：hang の印で，電源を入れ直して owner へ）．

  **送信する block は 6 つで，どれも送信は 1 invocation だけ**．各 block の直前に，その board の att と PN の確認を置く．owner がその board の確認をしてから，その block 1 つだけを貼る（block の最初の `#` の行は確認の印で，貼っても実行されない）．1 つの block に複数の送信を入れない（確認が最初の 1 本にしか効かず，失敗した `hw` の後も次が走るため）．

  **#1 OBX（BOARD=36）の `hw_c7_late_start`（期限 15 分）**：owner が #1 OBX の slot A の TX/RX → ≥30 dB の att → 同じ board の RX2 の loopback と，PN の帯域（1 MS/s で ±0.5 MHz，10 MS/s で ±5 MHz）を確かめた後に，次の 1 本だけ：

  ```sh
  # owner が #1 OBX（BOARD=36）の att（≥30 dB）と PN を確かめた後にだけ貼る．この block は送信が 1 本
  export EZSDR_UHD_ARGS=addr=192.168.40.36 BOARD=36 EZSDR_BENCH_NIC=enp1s0f1np1 && hw hw_c7_late_start
  ```

  **#1 OBX（BOARD=36）の `hw_c7_starved`（期限 15 分）**：owner が #1 OBX の slot A の TX/RX → ≥30 dB の att → 同じ board の RX2 の loopback と，PN の帯域（1 MS/s で ±0.5 MHz，10 MS/s で ±5 MHz）を確かめた後に，次の 1 本だけ：

  ```sh
  # owner が #1 OBX（BOARD=36）の att（≥30 dB）と PN を確かめた後にだけ貼る．この block は送信が 1 本
  export EZSDR_UHD_ARGS=addr=192.168.40.36 BOARD=36 EZSDR_BENCH_NIC=enp1s0f1np1 && hw hw_c7_starved
  ```

  **#1 OBX（BOARD=36）の `hw_c7_storm`（期限 5 分）**：owner が #1 OBX の slot A の TX/RX → ≥30 dB の att → 同じ board の RX2 の loopback と，PN の帯域（1 MS/s で ±0.5 MHz，10 MS/s で ±5 MHz）を確かめた後に，次の 1 本だけ：

  ```sh
  # owner が #1 OBX（BOARD=36）の att（≥30 dB）と PN を確かめた後にだけ貼る．この block は送信が 1 本
  export EZSDR_UHD_ARGS=addr=192.168.40.36 BOARD=36 EZSDR_BENCH_NIC=enp1s0f1np1 && hw hw_c7_storm
  ```

  **#1 OBX（BOARD=36）の結果の抜粋**（送信しない．同じ試験を流し直した `.2.log`・`.3.log` があれば，一番新しい log を読む）：

  ```sh
  BOARD=36; d=~/.cache/ezsdr-bench/$(date +%F)
  for t in hw_c7_late_start hw_c7_starved; do log=$(ls -t "$d"/$t.$BOARD*.log 2>/dev/null | head -1); [ -n "$log" ] && grep -h 'C7 cell\|VERDICT c7\|C7 trial\|C7 start\|C7 retry\|C7 r_unresolved\|EZSDR-INFRA' "$log"; done
  log=$(ls -t "$d"/hw_c7_storm.$BOARD*.log 2>/dev/null | head -1); [ -n "$log" ] && grep -h 'C7 storm\|VERDICT c7\|EZSDR-INFRA' "$log"
  ```

  **#2 UBX（BOARD=37）の `hw_c7_late_start`（期限 15 分）**：owner が #2 UBX の slot A の TX/RX → ≥30 dB の att → 同じ board の RX2 の loopback と，PN の帯域（1 MS/s で ±0.5 MHz，10 MS/s で ±5 MHz）を確かめた後に，次の 1 本だけ：

  ```sh
  # owner が #2 UBX（BOARD=37）の att（≥30 dB）と PN を確かめた後にだけ貼る．この block は送信が 1 本
  export EZSDR_UHD_ARGS=addr=192.168.47.37 BOARD=37 EZSDR_BENCH_NIC=enp1s0f0np0 && hw hw_c7_late_start
  ```

  **#2 UBX（BOARD=37）の `hw_c7_starved`（期限 15 分）**：owner が #2 UBX の slot A の TX/RX → ≥30 dB の att → 同じ board の RX2 の loopback と，PN の帯域（1 MS/s で ±0.5 MHz，10 MS/s で ±5 MHz）を確かめた後に，次の 1 本だけ：

  ```sh
  # owner が #2 UBX（BOARD=37）の att（≥30 dB）と PN を確かめた後にだけ貼る．この block は送信が 1 本
  export EZSDR_UHD_ARGS=addr=192.168.47.37 BOARD=37 EZSDR_BENCH_NIC=enp1s0f0np0 && hw hw_c7_starved
  ```

  **#2 UBX（BOARD=37）の `hw_c7_storm`（期限 5 分）**：owner が #2 UBX の slot A の TX/RX → ≥30 dB の att → 同じ board の RX2 の loopback と，PN の帯域（1 MS/s で ±0.5 MHz，10 MS/s で ±5 MHz）を確かめた後に，次の 1 本だけ：

  ```sh
  # owner が #2 UBX（BOARD=37）の att（≥30 dB）と PN を確かめた後にだけ貼る．この block は送信が 1 本
  export EZSDR_UHD_ARGS=addr=192.168.47.37 BOARD=37 EZSDR_BENCH_NIC=enp1s0f0np0 && hw hw_c7_storm
  ```

  **#2 UBX（BOARD=37）の結果の抜粋**（送信しない．同じ試験を流し直した `.2.log`・`.3.log` があれば，一番新しい log を読む）：

  ```sh
  BOARD=37; d=~/.cache/ezsdr-bench/$(date +%F)
  for t in hw_c7_late_start hw_c7_starved; do log=$(ls -t "$d"/$t.$BOARD*.log 2>/dev/null | head -1); [ -n "$log" ] && grep -h 'C7 cell\|VERDICT c7\|C7 trial\|C7 start\|C7 retry\|C7 r_unresolved\|EZSDR-INFRA' "$log"; done
  log=$(ls -t "$d"/hw_c7_storm.$BOARD*.log 2>/dev/null | head -1); [ -n "$log" ] && grep -h 'C7 storm\|VERDICT c7\|EZSDR-INFRA' "$log"
  ```

- **読み方（`C7 cell` の行）**：`C7 cell <board> <mode> <rate> pn=<µs>us m=<m>: n=… clean=… retried=… (retries total …; by r: …) unsettled=… inconclusive=… (<理由>: <数>) fail=… (<名前>: <数>); n1_full=…/n; m_bound=…/n; m_informative=…/n; allowed min/median/max=…; r_unresolved_rows=<行数> in <trial 数>/<n> trials; A_minus_Dbefore_us min/median/max over played starts=… (raw: reports may stop before the drain ends, F7); reports_after_a_played_start=…; r_minus_busy_us min/median/max=…（全 row を合わせる）; r_minus_busy_first_us min/median/max=…（最初の row だけ）; gap_us min/median/max=…; report_gap_us median=…; delta_first_us min/median/max=… (signed; no class uses it); phase_spread_deg=…`．trial の class は 5 つ（`c7_verdict::describe` の文）：
  - `CLEAN`：drop の後に再開し，最後の part が格子の上で位相連続．
  - `RETRIED(n): the repeat resumed after n retries; the last part is phase-continuous on the lattice (a datum, not a failure)`．
  - `UNSETTLED(n): n dropped resumed part(s), nothing heard from a part by the end of the trial (a datum, not a failure)`．
  - `INCONCLUSIVE: <理由を ; でつないだもの>`：読めない trial．capture の data link（Kernel の `drop_oldest`，C7 の Session では **1 024 block**：1 block は 2 000 sample で 10 MS/s なら 200 µs，200 ms 分．共有の profile の 64 block は 12.8 ms）が block を捨てた run は，Manifest の `links` の drop 数を読んで `the capture link dropped <n> blocks` を，穴の文のどれよりも前の理由として出す（負荷で capture の thread が止まったときの穴は，装置の隙間ではなくこれ）．メモリは最大 1 024 × 2 000 sample × 8 byte ≒ 16 MB．
  - `FAIL: <失敗の文>`：cell の行が名前を数える（`Counters`・`EventWithoutRow`・`ResumeOffRule`・`LatticeOff`・`StartedEarly`・`SilenceViolated`・`PhaseDiscontinuous`・`LateRestart`・`NoResume`・`DroppedNeverResumed`）．
- **RETRIED と UNSETTLED は test を失敗させない**；INCONCLUSIVE と FAIL は失敗させる（`hw` の exit 0 は全 cell が PASS のとき）．`VERDICT c7 <board> <mode> <rate> pn=<µs>us m=<m>` は，FAIL があれば `FAIL: <名前>: <数>`，無くて INCONCLUSIVE があれば `INCONCLUSIVE: <理由>: <数>`，どちらも無ければ `PASS (contract)`（RETRIED か UNSETTLED があれば `PASS (contract); retries in <n>/<n> trials, unsettled in <n>/<n> -- read the C7 retry lines`）．
- **`C7 trial` の行**（1 trial に 1 行）：class と生の数（`rows=… retries=… n1=… n1_full=… m_bound=… m_informative=… allowed=… r_unresolved=… gap_us=… r_minus_busy_first_us=… delta_first_us=… (t1 = …, r1 = … +- <tick>) return_minus_at_us=… +- <µs> held_ns=… start_moved_samples=… g_c1_over_t=… phase_vs_control_deg=… phase_vs_prestall_deg=…`）．`C7 start` の行は最初の開始の後の受理された Start ごと（全部．`A`・`returned`・`played`・`D_before`・`D_after`・`A_minus_Dbefore_us`・`Dafter_minus_A_us`），`C7 retry` の行は 2 番目以後の resume row（＝ retry）ごと（全部．`cause`・`from`・`resumes_at`・`at`・`close_returned`・その row が retry した Start の `dropped_start_A`・`dropped_start_returned`・`dropped_start_held_ns`・`D_before`・`D_after`・`A_minus_Dbefore_us`・`Dafter_minus_A_us`・`r_minus_busy_us`・`m_bound`）．`r_minus_busy_first_us` は**最初の incident の R − busy（µs）**：1 ms の格子では [m, m + 1 ms) に散るので，m の cell の名目値ではなく，この値と trial の class（RETRIED かどうか）を並べて読む．R の oracle が 1 点に決められない row は `C7 r_unresolved <prefix> row=<k>: R_act=… interval=[lo, hi] allowed=<n> uncertainty_us=<U> period_us=<period>` の行で出る（区間の中の格子点はどれも通り，外は `ResumeOffRule`．`R unresolved` 自体は data で失敗ではない）．
- **`delta_first_us`**：`t1 − r1`（µs，符号つき）で，`t1`（保持した send の時刻以後で，**最初の resume 点より前の**最初の `TimeError` の tick．最初の drop の report が無く retry の report だけがある trial は `-` で，後の incident の時刻を最初の incident に付けない）と `r1`（保持した呼び出しの戻りの tick）と，その `+-`（anchor の bracket．tick）とともに出る．どの class も読まない；遅れ（delivery delay）でも上限（bound）でもない．
- **drain の距離**：`C7 start` の `A_minus_Dbefore_us` と `Dafter_minus_A_us` は，A の最も近い前後の async report までの生の距離（`raw distances: reports may stop before the drain ends, F7`）．report は drain の終わりより前に止まりうる；drain が明けたと言う行は無い（`c7_cells_no_line_says_a_drain_cleared`）．
- **`r_minus_busy_us`・`gap_us`・`allowed`・`m_bound`・`m_informative`**：行ごとの R − busy（µs）（最初の row の値は `r_minus_busy_first_us` として trial の行に毎回出る）；最初の row の `from` から `resumes_at` までの gap（`gap_us`）；規則が許す格子点の数（`allowed`：`lo`〜`hi` の不確かさの間）；R が `busy + m` に縛られているか（`m_bound`：R − 決定の時刻が 1 周期以上）；m を lead と区別できるか（`m_informative`：最初の send が chunk いっぱい（`send_cap`）で，`m_bound`）．cell の行は trial の数と min/median/max で出す．
- **INFERRED の前提は上限として出さない**：verdict が使う OPEN の閾値 5 ms（`c7_verdict::OPEN_NS`），PN の検出器の閾値，control から読む loopback の遅れ．データとして出るのは `g_c1_over_t`（control の最初の周期の gain ÷ 閾値）と `+-` の bracket で，`delta_first_us` も上限ではない．
- **cell の retry の合計**は RETRIED と UNSETTLED の trial を合わせて数える（`retries total <r>; by r: <r>:<trial 数>`）．
- **cross-burst の位相（INFERRED）**：part をまたぐ位相の基準は，同じ repeat の control の周期とする前提で，hardware で成り立つかは初回の bench で出る（`phase_vs_control_deg`・`phase_vs_prestall_deg` はデータ）．
- **1 ms の格子では R − busy は [m, m + 1 ms) に散る**（R は `busy + m` 以後の最初の格子点）ので，m = 0.2 と 1 ms の cell は R − busy の分布が重なる；10 MS/s の m = 0.2 では `m_bound` はほとんど false（INFERRED：drain は 1 ms の格子より十分小さい）．**owner は m を，名目の cell だけでなく，trial ごとの `r_minus_busy_first_us`（最初の incident の実効の margin）と，その trial が retry したか（RETRIED／CLEAN）を並べて読む**（decisions の合意）．重なる cell は実効の margin で並べ直せる．
- **m は owner が読む**：材料は trial ごとの実効の margin（`r_minus_busy_first_us`）に対する retry の率で，tool は retry を m に帰さない（`C7 retry` の行は cause と時刻を出すだけ）．

- **storm の行**：`C7 storm <board>: resumes=… rows_kept=… omitted=… events=… held_starts=… probe_rows=<n> probe_dropped=<n> <class>`（`probe_rows` は 65 536 行の上限までの余裕を見るため；`probe_dropped` > 0 の run は INCONCLUSIVE）．記録の上限は tool が自分で持つ既定の 1 000 行（`c7_storm::DEFAULT_BOUND`：Manifest が宣言する `rows_per_kind` を信じない）：宣言された上限・`rows_kept`・`omitted` が 1 000・1 000・`resumes − 1 000` でなければ `BoundWrong`；残した行は**最初の行**でなければならない（残した行 i の resume 点が，control の後の受理された Start の i + 1 番目の Start 以前で，次の残した行の resume 点より前：満たさなければ `BoundWrong`）．**残した各行の R は，その行自身の incident の規則の範囲**（trial の row と同じ `expected_r` と `r_check`，その行の決定までの send から作る）**に入らなければならない**（外は `ResumeOffRule`）；その行の incident に規則が要るデータ（対になる close）が無い行は INCONCLUSIVE（順序だけでは通さない）．capture は予定の sample 数（`sink.capture_samples`，1 MS/s の 600 ms で 600 000）を，capture 自身の最初の sample から 1 本の連続した run で（1 sample の許容つき．control と最初の drop の間の穴も含む）持たなければならない：短い capture は INCONCLUSIVE（`the capture is shorter than the scheduled … samples`），穴は `hole in the capture`．最初の drop から予定の capture の終わりまで RF は無音で（鳴れば `StormRadiated`：lattice の相関と，位相に依らない power の確認の両方），保持した close は無い（`CloseHeld`）．残した行の最後の resume 点までの events は，残した行のどれかの resume 点でなければならない（`EventsOutsideRows`）；数は resume の数以下（`EventsExceedResumes`）．上限に届かない run は INCONCLUSIVE（`the storm did not reach the bound`）．`VERDICT c7 <board> storm` は `PASS (contract)`・`INCONCLUSIVE: <理由>`・`FAIL: <文>` のどれか．

- **orchestrator に返すもの**：commit，各 log の path，**両 board の全 cell の `C7 cell` と `VERDICT c7` の行**，RETRIED・UNSETTLED・FAIL の trial の `C7 retry` と `C7 start` の行，storm の `C7 storm` の行，電源の入れ直しの有無，att の型番と PN の確認（owner の）．raw の log は bench/ の規則（AGENTS §9）で private repo の release へ．stop の条件は「流した後・記録」の節と同じ（`EZSDR-INFRA`，`Control operation timed out`，`Reference Clock PLL failed to lock`，装置が応答しない）．

### 流した後・記録

- stop：`EZSDR-INFRA`，`Control operation timed out`，`Reference Clock PLL failed to lock`，装置が応答しない → 電源を入れ直して owner へ．
- orchestrator に返すもの：commit，各 log の path，`MT3 C1 cell` と `VERDICT mt3 c1` の行（2 台分），`MT3 C1 trace` の dump（`head`），C3〜C6 は各項の grep の行（C3 は `MT3 C* gaps` を全部，C4 は `MT3 C4 cell`・`MT3 C4 boundary`・`VERDICT mt3 c4`，C5 は `MT3 C5 reading` と marginal の行，C6 は `MT3 C6 trace`），電源の入れ直しの有無，att の型番（owner の確認）．raw の log は bench/ の規則（AGENTS §9）で private repo の release へ．C3〜C6 は下の各項（C2 は 100・200 MS/s を延期，C7 は上の節）．

## 受信 start lead だけの再測定（stage 4a の D：`hw_s5_rx_start_lead`．**送信なし・att 不要**．約 10〜15 分 / 台，estimate）

2026-11-16 の S5 で 100 MS/s の trial の約 88 % が `started:false` だったのは，ProbeDevice の行の上限（65 536）で行が黙って捨てられたため（test tool の不具合）．直した道具（trial ごとに `clear_rows`，lock の下で探索，行が捨てられたら trial を error に）で，10 ms の根拠になる 100 MS/s の rung を測り直す．

前提：上の「共通の準備（送信しない）」の `cd`・`mkdir`・`hw()` の定義（`BOARD` と `EZSDR_UHD_ARGS` と `EZSDR_BENCH_NIC` は board ごとに export する）．

```sh
# 送信しない．ホストの負荷を確かめてから（bench-host-load の規則）．board ごとに 1 本
export EZSDR_UHD_ARGS=addr=192.168.47.37 BOARD=37 EZSDR_BENCH_NIC=enp1s0f0np0 && hw hw_s5_rx_start_lead   # #2
export EZSDR_UHD_ARGS=addr=192.168.40.36 BOARD=36 EZSDR_BENCH_NIC=enp1s0f1np1 && hw hw_s5_rx_start_lead   # #1
# 読む行．再実行すると log は .2.log，.3.log になる（`hw` は上書きしない）ので * で全部
grep -h 'S5 decision\|S5 .* stage \|EZSDR-INFRA' ~/.cache/ezsdr-bench/$(date +%F)/hw_s5_rx_start_lead.$BOARD*.log
# lead_left_ns の最初の 10 trial と最後の 10 trial の中央値（condition・rung ごと）
python3 - ~/.cache/ezsdr-bench/$(date +%F)/hw_s5_rx_start_lead.$BOARD.log <<'PY'
import json, re, statistics, sys, collections
by = collections.defaultdict(list)
for line in open(sys.argv[1]):
    m = re.match(r'S5 rx-start-lead-1ch trial (\{.*\})', line)
    if m:
        row = json.loads(m.group(1)); by[(row['condition'], row['rung_ns'])].append(row['lead_left_ns'])
for key, v in sorted(by.items()):
    v = [x for x in v if x is not None]
    if len(v) >= 20: print(key, 'first10', statistics.median(v[:10]), 'last10', statistics.median(v[-10:]))
PY
```

- 流すもの：`hw_s5_lead_rungs` の (2) だけ（1 channel，`restart-same`・`restart-retune` × rate 10・100 MS/s × rung 3/4/5/7.5/10 ms × 100 trial）．値と env の名前（`EZSDR_MEASURE_RX_START_*`，`EZSDR_MEASURE_STEP_TRIALS`）は S5 と同じ．2 channel の pass は流さない．
- 読み方：決定の行 `S5 decision rx-start-lead-1ch`（10 ms が全 condition で 100 %）．trial の行は全部 `started:true`（probe が行を捨てると test が error で止まる．捨てずに始まらなかった trial は `Incomplete` で，決定の行と stage の行に出る）．`lead_left_ns` が 1 rung の 100 trial で下がり続けない（最初の 10 trial と最後の 10 trial の中央値を比べる）．下がり続けるなら probe の lock ではなく Module 側の原因（別の欠陥として起票）．
- 条件を超えて一般化しない：1 GHz，slot A，board ごと，この rate と rung．

## 4b の後の手順（#108 の S9：overflow の後に積んだ Stop と start．**送信なし・att 不要**）

前提：「2026-11-15 の手順」の「共通の準備（送信しない）」の `cd`・`mkdir`・`hw()` の定義（`BOARD` と `EZSDR_UHD_ARGS` と `EZSDR_BENCH_NIC` は board ごとに export する）．S4 の節と同じ 2 台で，H0 のあと H4 でも流す．

### 問い

overflow の後に積んだ receive の Stop + start は origin で始まるか．owner の M1：始まる．ただし Module が overflow の前に buffer された sample をまだ読んでいる間に積んだものは，報告される missed start（`LATE_COMMAND`．`START_LEAD_SHORT` の start は origin を保つ：RM-25）．INFERRED の確認：USRP で retune を含む restart が gap の中で 0〜2.5 ms の余裕で始まる，stop が UHD の restart の後に来る順は時間だけで成り立つ（フォールバック：cut の時点で stop する）．

### 試験 `hw_s9_restart_booked_after_an_overflow`

`crates/ezsdr-radio-uhd/tests/hardware.rs`．判定・分類は `tests/common/s9bench.rs`，非 device の部分の unit test と FakeDevice の rehearsal は default の suite．cell は rate × stall = 10 MS/s・2 s と 100 MS/s・0.5 s（S4 の rate cell と同じ stall）× 同じ値と retune（Session は 1 GHz から始まり，retune の先は 999.5 MHz：UBX・OBX とも 1 GHz の帯の境の下，帯が替わる）× 目標 A（overflow の結果を読んだ後に積む）・B（stall の後に Module が backlog を返している間に積む）．各 cell 20 trial．H0 のあと H4．環境変数は `EZSDR_S9_TRIALS`（20）・`EZSDR_S9_AFTER_MS`（100）．trial の行は結果の行の stamp（`result_before_ns`，`result_after_ns`）と `window_ns` も出す．

```sh
hw hw_s9_restart_booked_after_an_overflow
grep -h 'S9 decision\|S9 trial\|S9 stop\|EZSDR-INFRA' ~/.cache/ezsdr-bench/$(date +%F)/hw_s9_restart_booked_after_an_overflow.$BOARD.log
```

### 分類（trace から事後に）

probe の trace の `rx_recv` の行だけを見る．stall の長さ以上の隙間の直後の行が reader の再開，その後の最初の（`out_of_sequence` でない）overflow の行が結果．まず INCONCLUSIVE を決める：probe が行を落とした（`rows_complete()` が偽），host の stamp の無い `rx_recv` の行がある，`out_of_sequence` でない overflow の行が trace に 2 つ以上ある（stall 自身の overflow と負荷によるものを区別できない：S4 の規則．H4 の 100 MS/s でも起きる，`bench-results.md` の `h4` の行），stall の長さ以上の隙間が無い，その後の overflow の結果が無い——のどれかなら INCONCLUSIVE．A = Stop の submit の直前の時刻（pre-stamp）が結果の行の `host_after_ns` より厳密に後で，結果の後の `samples` の行で `host_before_ns` が `min(max(post-stamp, 物理的な stop の対の終わり), successor の rx_start の呼び出しの host_before_ns)` より前に始まるものが無い（積み終わる前に始まった call は restart の data を返したかもしれない．successor の `rx_start` 以降の行は successor 自身のもので，数えない：4b-3 fix round）．さらに，積むのが結果の呼び出しの窓の中で終わること：`post-stamp < 結果の host_before_ns + 窓`．窓 = UHD の restart の遅れ 50 ms（UHD 4.10 `radio_control_impl.cpp:48, 105-125`：restart は overflow を reader に返す時に積まれ，結果を返した `rx_recv` の呼び出しの開始から少なくとも 50 ms 後）− Module の受信の待ち 1 回（block 1 つ + 3 ms）− 2 ms（uhd-rx の受信の待ちは最低 1 ms で UHD が ms に切り捨てるので，結果を返した待ちは span を最大 1 ms 超える．残りの 1 ms は `rx_stop` の対と `get_time_now()` の遅れ）（100 MS/s・既定の block で約 44.98 ms）．これを超えると，cut で Module が stop するのが UHD 自身の restart の START の後になるかもしれず，その trial は INCONCLUSIVE（`booked within a receive wait of the device's own restart`）．A の前提はさらに物理的な stop の対そのもの（4b の Sol 修正）：pre-stamp 以後（successor の `rx_start` があればその前）に始まった `rx_stop` の行のうち最後のものの `host_after_ns` が，結果の `host_before_ns` + restart の遅れ 50 ms − 2 ms より前であること．そうでなければ INCONCLUSIVE（同じ理由：制御の lock や scheduling の遅れで UHD の restart が stop の対より先に走り，古い stream の packet が successor に届いたかもしれない）．その行が無い，または stamp が無ければ INCONCLUSIVE（`no rx_stop row with host stamps after the booking`）．対の行のどれかの `result` が null でなければ（stop が効いていない），その trial は INCONCLUSIVE（`a stop of the booking's pair failed`）：対の最後の行だけでなく全部の行を見る（先に失敗した stop の後の Ok も前提にしない）．pre-stamp より前に始まった行や successor の `rx_start` 以後の行は対ではないので数えない．B = start の submit の直後の時刻（post-stamp）が overflow の行の `host_before_ns` より厳密に前，かつ再開の後の `samples` の行で `host_after_ns` が Stop の直前の時刻より前のものがある（積んだ時に backlog を読んでいた）．それ以外（reader が眠っている間，stall の始まる直前，stamp が結果をまたぐ）は INCONCLUSIVE．

### 判定（trial ごと）

A：successor の最初の block が，Module が link に公表した header のとおり index 0 で `GAP_BEFORE` も `SEQ_DISCONTINUITY` も無い（trial の Assembly の link を test 専用の記録 link で包み，successor の SampleClock ごとに最初に公表された block の header を読む．probe の最初の生の tick からの導出ではない），期待した tail がちょうど 1 つ（`RX_OVERFLOW` の overrun．古い clock A = Manifest の最初の SampleClock の上にあり，A の最初の未配送の sample = probe の結果の前の最後の `samples` の行の終わりの tick にあり，`lost` = A の終わりの sample − その sample，A の終わりは最初の `rx_stop` の `applied` の cut に等しく，かつその cut は予約した Stop の Manifest の `action_log` の時刻（RS-15）以上であること：Provider は自分の `now` で Stop を予約するので下限だけを見て，遅い cut は cell A の窓の外では見ない．`applied` の行か booked の時刻が無ければ cut は未検証で INCONCLUSIVE（`the old clock's cut cannot be verified against the applied stop and the booked Stop`），検査を飛ばして PASS にしない．どれかが違えば FAIL，`S9 trial` の行の `tail_fault` にその理由が出る；event の時刻から clock を選ばない：successor の clock の上の tail を通さないため），`LATE_COMMAND` が無い（出たら FAIL：cut の時点で stop するフォールバックの根拠），`START_LEAD_SHORT` は数えて報告する．B：successor の最初の block が index 0 なら PASS（`START_LEAD_SHORT` は数えて報告する）；index > 0 なら `LATE_COMMAND` が要る（`START_LEAD_SHORT` だけで origin がずれていれば FAIL：RM-25 では `START_LEAD_SHORT` の start は origin を保つ）；tail，successor の sample（probe の行），link が見た successor の最初の published block は両方の cell で必須（link が successor の clock の block を 1 つも見なかった trial は INCONCLUSIVE（`the successor's first published block was not observed`）：見ていない検査を飛ばして PASS にしない）；第 3 の判定（cascade の race：successor の最初の block が `GAP_BEFORE | SEQ_DISCONTINUITY` を持つ＝sequence の `RX_OVERFLOW`——数えるのは successor の SampleClock の tick 0（その最初の block）の sequence の `RX_OVERFLOW` だけで，古い segment の clock（stall の前または backlog）の sequence の `RX_OVERFLOW` や successor の後の block のものは，Module が正しく報告した host の drop であって race ではない——，または `rx_before_origin` > 0＝古い stream の sample が successor の origin より前に届いた）は A でも B でも FAIL．`S9 trial` の行は `sequence_events`（Run の全部）と `sequence_overflows`（race の数）を持つので，bench は host が packet を落としたかも記録する．tail が 2 つ以上は今も FAIL だが，Run の中の 2 つ目の overflow は分類が先に INCONCLUSIVE にするので，この FAIL に出るのは 1 つの overflow からの 2 つの event だけ．P6 の第 2 の residual（A の単独の stop の後に届いた overrun が B の origin の前に来て B に回され，UHD が積んだ restart が stop を生き残る：INFERRED，UHD の source）はこの第 3 の判定に出る．

### 決定の行

`S9 decision <cell>`：trial 数，目標の cell に入った数（`target B reached n of 20`：B は reader と競争するので 20 に届かなくてよい．それは bench の発見であり失敗ではない），A・B・INCONCLUSIVE の数，PASS・FAIL・inconclusive の数，最初の FAIL の理由．`S9 trial` の行は結果の行の stamp（`result_before_ns`，`result_after_ns`）と `window_ns` を持つので，A・B・INCONCLUSIVE の分類を人がその行から確かめられる．`hw` の exit 0 は PASS ではない．

### FakeDevice の rehearsal

`s9_rehearses_on_the_fake_cell_a_and_the_inconclusive_path` が示すのは cell A（restart の gap の中に積む：積む前に stream が再開した，または UHD 自身の restart の近くまで積み終わらなかった trial は分類が INCONCLUSIVE になり，rehearsal は最大 3 回やり直す）と，probe の trace が不完全な trial が INCONCLUSIVE の verdict に届く経路だけ．`s9_run_rehearses_the_runner_the_decision_lines_and_the_target_b_exit_on_the_fake` は `s9_run`・決定の行・latch の stop の接尾辞と，FakeDevice には backlog が無いので目標 B の booking state に届かず `INCONCLUSIVE（the booking state was not reached）` で終わる経路を示す．reader が眠っている間・stall の直前に積む分類は，pure な unit test の分類の cell が示す．**cell B は FakeDevice では示せない**（backlog は USRP の device 側の drain：FakeDevice は overflow をすぐ報告する）．Module の B への応答は unit test `ur_17_a_restart_booked_while_the_backlog_is_read_is_a_reported_missed_start`．`s9_a_host_drop_before_the_stall_is_reported_and_is_not_the_cascade_race_on_the_fake` は，stall の前に Module が報告した sequence error が `sequence_events` に数えられても FAIL にならないことを示す（fake は `FakeFault::SequenceError` で script する）．

### 条件を超えて一般化しない

1 channel，受信のみ，host は H0・H4，rate は 10・100 MS/s，block 長は既定（2 000），`after_ms` 100．probe の行の上限（65 536）は 100 MS/s で 1 trial あたり約 3 万行（INFERRED）：行が落ちた trial は INCONCLUSIVE．stall 以外の overflow のある trial は分類が INCONCLUSIVE にするので，H4 の 100 MS/s では `target A reached` が 20 未満になりうる．

### 同じ bench で S4 の残りの cell

KL-15 の表の「次の bench」：200 MS/s と，100 MS/s の stall 0.1/0.5/2 s は `hw_s4_overflow_gap` の既定の cell に入っている；H4 の 1/10/25/50 MS/s × 20 trial は `hw_s4_overflow_gap` の既定（`EZSDR_S4_TRIALS` の既定が 20，rate の cell は固定）を H4 の host で流して読む；65 536 sample の block の cell は `EZSDR_S4_BLOCK_LEN=65536 hw hw_s4_overflow_gap` で流せる（全 rate の cell がその block 長で走る．1・10 MS/s の cell を読み，Module の既定の block 長の値と比べる．65 536 の block の `overflow_trial` を実機で流すのは初めて：INFERRED（FakeDevice では `s4_overflow_trial_with_a_65536_block_reaches_a_complete_trial_on_the_fake` が 1 trial を complete まで通す．実機は初めて））；2 channel の cell は `hw_s4_overflow_gap` が channel 数を取らないので今の tool では流せない（4b では作らない）．140 ms を超えた cell は owner へ．

### stop と記録

S4 の節と同じ（`EZSDR-INFRA`，`S9 stop`，電源の入れ直し→owner）．orchestrator に返すもの：commit，各 log の path，`S9 decision` の行（cell ごと，2 台分，H0/H4），最初の FAIL の理由と該当の `S9 trial` の行，電源の入れ直しの有無．raw の log は bench/ の規則（AGENTS §9）で private repo の release へ．

## 2026-11-27 と 2026-11-30 の手順（Phase 8 の測定記録，4b の S4・S9，C7，TXP B3，8b の同期確認）

出典：この文書の「機材と RF 安全」「記録の流し方」「2026-11-15 の手順」「11-15 の後の手順」の C7，「4b の後の手順」，[phase8b/01-device-bundle.md](../phase8b/01-device-bundle.md) §8.1・§8.2，[tools/sync_check/README.md](tools/sync_check/README.md)，[41](41-measurement-records.md)，[reviews/d13-brief.md](reviews/d13-brief.md)，owner の決定（2026-11-21，`~/.cache/ezsdr-fixes/2026-11-21-bench/decisions.md`：2 日に分ける）．コマンドの出典の行は `~/.cache/ezsdr-fixes/2026-11-21-bench/notes.md` の表．**「組み立て」と書いた block は新しく書いたもので，この日までに一度も実機で流していない**（一部は装置なしで流して確かめた：notes §5）．書いていないことは「未確認」．

- **1 日目 2026-11-27（終日）**：開始の確認，#2 と #1 の record・C7・S4・S9（負荷なし），8b の S0〜S5b，盤の移動と `tx_packet_probe`（2 channel），#1 の 2 channel の record．commit は `<COMMIT>`（8b-1 と #126 が入り，**1 日目の `hardware.rs` と record の writer の変更がすべて入った**最後の commit．orchestrator が決める）．
- **2 日目 `<DATE2>`（2026-12-02 以後，B3 の試験の後．半日強．1 日目は 2026-11-30・12-01 に流した）**：65 536 sample の block の S4（20 trial），#1 の B3a と B3 の試験 `hw_txp_b3_concurrent`，H4 の下の #1 の S4・S9，第 3 の X300 を信号源にした S6 を 2 つの形（OctoClock から両台へ，#2 → #1 の直結）で．commit は `<COMMIT2>`（`hw_txp_b3_concurrent` と `sync_check --star` が入った commit）．
- **1 日目の `<COMMIT>` の後は，records を置くまで `hardware.rs` などを変えてはならない**（[流した後（1 日目）](#流した後1-日目) の 1）．2 日目の records は置かない．
- 試験は `--features uhd` を付けた `cargo test --release -p ezsdr-radio-uhd --test hardware <名前> -- --exact --ignored --nocapture --test-threads=1`（`hw` と `run-record.sh` が付ける）．`sync_check` と `tx_packet_probe` は C の programme で cargo は使わない．

## 共通（両日）

### 前提と持ち物

| | X300 #1 | X300 #2 |
|---|---|---|
| serial / addr | 347D545 / `addr=192.168.40.36` | 347D541 / `addr=192.168.47.37` |
| host の NIC / subnet | `enp1s0f1np1` / 40（host は 192.168.40.10/24） | `enp1s0f0np0` / 47（host は 192.168.47.10/24） |
| slot A（状態 A） | OBX | UBX-160 v2（32BC76F） |
| slot B | 空（状態 B：UBX 32BC76F） | 空 |
| FPGA | UHD 4.10 HG（39.3，git d375d68） | 同じ |

- 2 台は**別の /24** なので，この日は両方の NIC に host の address を置いたまま 2 台を同時につなぐ（8b の `separate` は 2 台を 1 process で開く）．`bench-host.sh` は NIC ごとに 1 回ずつ（1 日目の (0)）．古い節の「#1 は `enp1s0f0np0`・subnet 40」「#2 は 192.168.40.37」は 2026-10-29 より前の配線で，**使わない**．
- **状態 A の配線（日の最初に owner が組む）**：#1 の OBX は TX/RX → att（≥30 dB，18 GHz 定格）→ 同じ OBX の RX2．#2 の UBX は TX/RX → att → 同じ UBX の RX2．#1 → #2 に 10 MHz と PPS（daisy chain．#1 の REF OUT → #2 の REF IN，#1 の PPS OUT → #2 の PPS IN：port の刻印は盤で確かめる．INFERRED）．10 GbE は各盤の 10 GbE port と上の NIC．アンテナは付けない．**att の型番，PPS・10 MHz の cable の種類と長さ，RF の cable の長さを記録する**（8b の F1：装置の間の tick の差は配線で決まる）．**実際の 1 日目は (3) の前に向きを入れ替えた**：#2 の REF OUT・PPS OUT → #1 の REF IN・PPS IN（#1 が源で `ref_locked=0` だったため．`bench/2026-11-30-8b0/conditions.json`）．2 日目の `A1`（源）は #2，`A2` は #1．
- 送信する step は gain 0 dB，振幅 0.5 以下，1 GHz（`SAFE_TX_HZ`），**slot B には `hw` では送信しない**（`EZSDR_SLOT_B_ATTENUATOR_CONFIRMED` は付けない）．slot B に送信するのは 1 日目 (5) の `run-record.sh` だけ．
- 電源 cycle の規則：`Control operation timed out waiting for space in command buffer`，`Reference Clock PLL failed to lock`（UR-7），`EZSDR-INFRA`，`did not join within 1 s`，`UR-7 retry 3` が出たら再試行も reset も coercion も続けず，log と `.partial.json` を保存して止め，その盤の電源を入れ直し，`uhd_usrp_probe` と `ref_locked` を確かめ直す．HG/XG image の書き換えは owner の許可なしにしない．
- host の UHD は 4.9 で FPGA 4.10 と合わない．UHD の command は image `ezsdr-v4-dev:uhd4.10` の中で使う．
- **host の負荷**（usrp-lnx03 は共有）：各 step の前に `loadcheck`．1 分平均が 2 以上，または他の project の重い process が見えたら**止めて owner に伝える．他の process は止めない**（kill しない）．chain の間は 1 分ごとの記録（1 日目の (0)）で見張る．**2 日目の H4 の step（B）は自分で負荷をかける**ので，その間の load の高さは期待どおりで止める理由にならない（H4 の worker が `nproc` 個）．

- **第 3 の X300**（2 日目の S6 だけ）：UBX を持つ（owner，2026-12-01）．**address は未確認**（`<ADDR3>`．owner が当日の前に知らせる）．#1・#2 の 10 MHz・PPS には**入れない**（`internal`．対と同期しない）．host の NIC は X710 の空いている port `enp1s0f2np2` か `enp1s0f3np3`（`<NIC3>`．今は address が無く DOWN）．50 MS/s の送信なので 10 GbE の port で（1 GbE では足りない）．**`<ADDR3>` の /24 は 40 と 47 以外**であること：HG の 10 GbE の工場出荷の address は 192.168.40.2（INFERRED）で #1 の subnet と重なる．重なれば当日つながず orchestrator と決める（host の /32 の route を owner が足すか，owner の許可で X300 の address を変える）．FPGA は UHD 4.10 の HG と合うこと（image の `uhd_usrp_probe` で確かめる．image の書き換えは owner の許可なし）．

### 前日の準備（送信なし・装置に触れない．2 日目の前日は `<COMMIT2>` で同じ）

1 日目：`<COMMIT>` の build を温め，C の tool を build する．**`ezsdr-v4-cargo-target` は過去に別の tree から `/work` として mount されており，cargo は mtime で fresh かを決める**ので，build の直前に timestamp を新しくする（AGENTS §7）．

```sh
cd ~/local_work/Ez-SDRv4-bench
git checkout --detach <COMMIT> && git status --short        # 空であること．git rev-parse HEAD が <COMMIT>
find . -path ./.git -prune -o -type f -exec touch {} +      # 組み立て（AGENTS §7 の「build の直前に touch」）
docker run --rm --user "$(id -u):$(id -g)" --tmpfs /tmp:rw,size=4g -v "$PWD:/work" -v ezsdr-v4-cargo-target:/cargo-target -w /work \
  -e CARGO_HOME=/cargo-target/.cargo-home ezsdr-v4-dev:uhd4.10 \
  cargo test -q --release -p ezsdr-radio-uhd --features uhd --test hardware --no-run          # 組み立て（run-record.sh:189-195 の形に --no-run）
# run-record.sh の volume（ezsdr-v4-bench-target）の依存の cache：snapshot は `tar -xm` で作られるので workspace の crate は当日も build し直される
T=$(mktemp -d /tmp/ezsdr-warm.XXXXXX); git archive <COMMIT> | tar -xm -C "$T"                  # 組み立て
docker run --rm --user "$(id -u):$(id -g)" --tmpfs /tmp:rw,size=4g -v "$T:/work" -v ezsdr-v4-bench-target:/cargo-target -w /work \
  -e CARGO_HOME=/cargo-target/.cargo-home ezsdr-v4-dev:uhd4.10 \
  cargo test -q --release -p ezsdr-radio-uhd --features uhd --test hardware --no-run
# C の tool（binary は tree の外）
S=$PWD/plan/phase8/tools/sync_check; L=~/.cache/ezsdr-bench/2026-11-27-8b0; mkdir -p "$L"
for p in sync_check tx_packet_probe; do
  docker run --rm --user "$(id -u):$(id -g)" -v "$S:/src:ro" -v "$L:/out" ezsdr-v4-dev:uhd4.10 \
    cc -std=c11 -Wall -Wextra -Werror -O2 /src/$p.c -I/usr/local/include -L/usr/local/lib -Wl,-rpath,/usr/local/lib -luhd -lpthread -lm -o /out/$p
done
docker run --rm --user "$(id -u):$(id -g)" -v "$L:/out" ezsdr-v4-dev:uhd4.10 /out/sync_check selftest   # `selftest ok`（装置なし）
```

2026-11-21 に image で 2 つの tool の build と `selftest ok` を確かめた（装置なし）．image に `cc` と libuhd の link の道があることも同じ日に確かめた（01-device-bundle.md:277 に記した）．

2 日目の前日（`<COMMIT2>`）：上の 2 つの warm-up を `<COMMIT2>` で繰り返す．**C の tool は `<COMMIT2>` で build し直す**（`sync_check` に `--star` が入った．1 日目の binary は使わない）：上の block の `S=…; L=…` の行を `S=$PWD/plan/phase8/tools/sync_check; L=~/.cache/ezsdr-bench/<DATE2>-8b0; mkdir -p "$L"` にして，`for p in …` と `selftest` を流す．

### 当日の共通の準備（送信しない．両日）

**この節の `hw` が，C7 の項目の「note 47 段階 5 の後の `hw`」と「2026-11-15 の手順の `hw`」の両方に代わる**（同じ shell に古い方を貼らない）．2026-11-15 の定義に，log の名前の `${LOADTAG}`（H4 の log を H0 と分ける）と `$D` を足した．

```sh
cd ~/local_work/Ez-SDRv4-bench           # <COMMIT>（2 日目は <COMMIT2>）の detached checkout．git status が空．hw はここから流す（main tree からは流さない）
DAY=$(date +%F); D=~/.cache/ezsdr-bench/$DAY; mkdir -p "$D"; export D     # その日の日付（1 日目は 2026-11-30・12-01，2 日目は <DATE2>）．hw の log．run-record.sh の出力は別：~/ezsdr-bench/<日付>/<commit12>-<時刻>/
loadcheck() { uptime; ps -eo pid,pcpu,etime,user,comm --sort=-pcpu | head -6; }              # 組み立て
board1() { export EZSDR_UHD_ARGS=addr=192.168.40.36 BOARD=36 EZSDR_BENCH_NIC=enp1s0f1np1 EZSDR_BENCH_SUBNET=40; }   # 組み立て（値は bench.md:1438）
board2() { export EZSDR_UHD_ARGS=addr=192.168.47.37 BOARD=37 EZSDR_BENCH_NIC=enp1s0f0np0 EZSDR_BENCH_SUBNET=47; }
hw() { # $1 = 試験名．board1／board2 を先に呼ぶ．失敗なら非 0．bench.md:1417-1434 のコピー＋ ${LOADTAG} と $D
  local dir=$D log status=0 n=1
  log="$dir/$1.$BOARD${LOADTAG:-}.log"
  while [[ -e $log ]]; do n=$((n + 1)); log="$dir/$1.$BOARD${LOADTAG:-}.$n.log"; done # 既存の log は上書きしない（.2，.3）
  docker run --rm --network=host --cap-add=SYS_NICE --ulimit rtprio=99 --user "$(id -u):$(id -g)" \
    --tmpfs /tmp:rw,size=${EZSDR_BENCH_TMPFS:-4g} ${EZSDR_BENCH_CPUSET:+--cpuset-cpus=$EZSDR_BENCH_CPUSET} \
    -v "$PWD:/work" -v ezsdr-v4-cargo-target:/cargo-target -w /work \
    -e CARGO_HOME=/cargo-target/.cargo-home -e EZSDR_UHD_ARGS -e EZSDR_BENCH_NIC \
    -e EZSDR_S2_TRIALS -e EZSDR_S2_DUPLEX_TRIALS -e EZSDR_S2_SECONDS -e EZSDR_S2_CELLS -e EZSDR_T200_RUNS \
    -e EZSDR_S4_TRIALS -e EZSDR_S4_STALL_RATE_HZ -e EZSDR_S4_STALLS_MS -e EZSDR_S4_BLOCK_LEN -e EZSDR_TX_WAVEFORM_SAMPLES -e EZSDR_TX200_LENGTHS -e EZSDR_TX200_SECONDS \
    -e EZSDR_S9_TRIALS -e EZSDR_S9_AFTER_MS -e EZSDR_B3_TRIALS -e EZSDR_B3_SECONDS -e EZSDR_B3_UPDATE_MS \
    -e EZSDR_MEASURE_THROUGHPUT_SECS -e EZSDR_MEASURE_STEP_TRIALS -e EZSDR_MEASURE_TIMED_LEADS_NS -e EZSDR_MEASURE_TIMED_LEAD_TX_RATES_HZ \
    -e EZSDR_MEASURE_RX_START_LEADS_NS -e EZSDR_MEASURE_RX_START_RATES_HZ -e EZSDR_MEASURE_RX_START_CHANNELS -e EZSDR_MEASURE_OVERFLOW_AFTER_MS \
    ezsdr-v4-dev:uhd4.10 cargo test -q --release -p ezsdr-radio-uhd --features uhd --test hardware "$1" -- --exact --ignored --nocapture --test-threads=1 \
    >"$log" 2>&1 || status=$?
  grep -h 'VERDICT\|test result\|panicked\|EZSDR-INFRA' "$log"
  ((status == 0)) && [[ $(grep -c '^test result:' "$log") == 1 ]] && grep -q '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$log"
}
L=~/.cache/ezsdr-bench/$DAY-8b0; mkdir -p "$L"; A1=addr=192.168.40.36; A2=addr=192.168.47.37                 # 8b の log と，参照の源（A1）・従（A2）
sc() { docker run --rm --network=host --user "$(id -u):$(id -g)" -v "$L:/out" ezsdr-v4-dev:uhd4.10 /out/sync_check "$@"; }   # sync_check/README.md:13
sv() { grep -ho 'verdict=[A-Z]*' "$1" | sort | uniq -c; }                                                   # 組み立て：段ごとの verdict の数
recchk() { # $1 = run-record の console log．組み立て：run directory，observation の名前，test の結果と止める印
  local out; out=$(sed -n 's/^output=//p' "$1" | tail -1); echo "$out"; ls "$out"
  jq -r '.observations[].name' "$out/measurement.json" | sort | uniq -c     # not_compared_* 以外が出たら，盤を動かす前に取り直すか --reviewed を決める
  grep -h '^test result\|panicked\|EZSDR-INFRA\|did not join within\|Reference Clock PLL failed\|timed out waiting for space\|UR-7 retry 3' "$out"/*.log
}
# 1 分ごとの load の記録（日の終わりに kill "$(cat "$D/load.pid")"）
( while :; do date +%T; uptime; sleep 60; done ) >>"$D/load.log" 2>&1 & echo $! >"$D/load.pid"        # 組み立て
```

**H4 の負荷の下で `hw` を流す wrapper（組み立て）**．`h4-load.sh` を起動していたのは `run-record.sh` だけ（`run-record.sh:269-281`）で，`hw` の試験を負荷の下で流す手順はどこにも書かれていなかった．ここの形は `run-record.sh` の起動・待ち・PID での停止を写した．worker は `nproc`（16）個の busy loop と 2 個の memory-copy（`h4-load.sh` の既定．2026-11-13 の R2 と同じ）．**`H4_READY` を待ち，PID で止め，log を残す．pkill は使わない**．

```sh
h4run() ( # $@ = hw の引数．H4_SECS は負荷の上限秒（既定 5400．先に切れると run は失敗：S4 の期限は約 64 分，S9 は約 45 分）
  local log="$D/h4-load.$BOARD.$(date +%H%M%S).log" pid status=0
  bash plan/phase8/tools/h4-load.sh --duration "${H4_SECS:-5400}" >"$log" 2>&1 &
  pid=$!
  trap 'kill -TERM "$pid" 2>/dev/null; wait "$pid" 2>/dev/null' EXIT                   # Ctrl-C でも止める
  until grep -q '^H4_READY' "$log"; do kill -0 "$pid" 2>/dev/null || { echo "h4 load did not start: $log"; exit 1; }; sleep 0.2; done
  LOADTAG=.h4 hw "$@" || status=$?
  kill -TERM "$pid" 2>/dev/null; wait "$pid" 2>/dev/null; trap - EXIT
  { grep -q '^H4_STOPPED reason=signal' "$log" && ! grep -Eq '^H4_WORKER_EXIT|reason=duration' "$log"; } || { echo "H4 helper ended early: $log"; status=1; }
  exit "$status"
)
```

## 1 日目 2026-11-27（`<COMMIT>`）

### 内容と順序

物理の状態は 2 つ．**状態 A**：UBX（32BC76F）が #2 の slot A．**状態 B**：UBX が #1 の slot B（盤の移動の後）．#2 の slot A に盤が要る項目は，すべて移動の前．移動の前の #1 は slot B が空．

| # | 項目 | 状態 | TX | 配線の変更 | 見積り（分） |
|---|---|---|---|---|---|
| 0 | 開始の確認：host，probe 2 台，`sync_check probe`，`tx_packet_probe` | A | なし | なし | 20 |
| 1 | #2 UBX：(a) record suite 1 channel，(b) C7，(c) S4（H0），(d) S9（H0） | A | (a)(b) あり | なし | 130 |
| 2 | #1 OBX：(a) record suite 1 channel，(b) C7，(c) S4（H0），(d) S9（H0） | A | (a)(b) あり | なし | 130 |
| 3 | 8b の同期確認 S0〜S5b | A | なし | #1→#2 の 10 MHz・PPS を確認 | 75 |
| 4 | **盤の移動**：UBX を #2 slot A → #1 slot B，#1 の loopback を 2 組に，probe，`tx_packet_probe`（2 channel） | A → B | なし | **あり（全面）** | 23 |
| 5 | #1 の 2 channel の record suite（OBX slot A + UBX slot B） | B | あり | なし | 105 |

合計 483 分（8.05 時間）．**余裕は無い**ので，下の時間の表の contingency と落とす順を先に読む．

### (0) 開始の確認（送信なし・att 不要．#1 と #2，約 20 分，estimate）

owner が状態 A の配線を組んだ後．**送信なし・att 不要**．

```sh
loadcheck                                                                      # 1 分平均 < 2．他の project の sim が無いこと
plan/phase8/tools/bench-host.sh --nic enp1s0f1np1 --subnet 40                  # #1．read-only．不足があれば exit 1
plan/phase8/tools/bench-host.sh --nic enp1s0f0np0 --subnet 47                  # #2．同上
# 不足があるときだけ owner：sudo plan/phase8/tools/bench-host.sh --nic <NIC> --subnet <40|47> --apply  → もう一度 read-only
plan/phase8/tools/bench-host.sh --nic enp1s0f1np1 --subnet 40 > "$D/bench-host.36.txt"; plan/phase8/tools/bench-host.sh --nic enp1s0f0np0 --subnet 47 > "$D/bench-host.37.txt"
docker run --rm --network=host ezsdr-v4-dev:uhd4.10 uhd_find_devices | tee "$D/find.log"
for A in addr=192.168.40.36 addr=192.168.47.37; do docker run --rm --network=host ezsdr-v4-dev:uhd4.10 uhd_usrp_probe --args "$A" >"$D/probe.$A.log" 2>&1; done
sc probe --run 1 "$A1" | tee -a "$L/s0-pre.log"; sc probe --run 1 "$A2" | tee -a "$L/s0-pre.log"       # serial，mcr，ref_locked
h3() { for r in 1e6 10e6 50e6 100e6 200e6; do docker run --rm --network=host --user "$(id -u):$(id -g)" -v "$L:/out" ezsdr-v4-dev:uhd4.10 /out/tx_packet_probe "$1" "$r" | tee -a "$L/h3.log"; done; }   # 組み立て：rate ごとに 1 回（ERROR が 1 つの rate で止めても他の rate の行が残る）
h3 "$A1"; h3 "$A2"                                                                                   # H3．送信しない（README:39-45）
```

- 確認：serial 347D545・347D541，Mboard，FPGA 39.3 / d375d68，slot A の board（#1 OBX，#2 UBX），master clock 200 MHz，`ref_locked`，`Maximum frame size: 8000 bytes` 前後，両方の NIC の carrier．
- `tx_packet_probe`（H3）：各 rate（1e6〜200e6）で `H3 rate= channels=1 … max_num_samps=`・`H3rx …`．**2 channel の行は何が出るか未確認**：空の slot B を UHD は第 2 channel（未知の board）として報告する（bench.md:1366，`tests/common/mod.rs:228`）ので，`skipped=` ではなく `channels=2` の行が出るか，未知の board の streamer を開けず `H3 verdict=ERROR error="…"`（exit 2）になりうる．**どちらも観測**として記録して続ける（ERROR は「未知の board の 2 channel の streamer は作れない」という結果）．`channels=2` の行は，この時点では OBX + 未知の board の値で，OBX + UBX の 2 channel の H3 は (5) の後．exit 0 以外は記録して続ける（観測だけ）．
- **止める**：NIC の不足が `--apply` の後も残る，find されない，`Maximum frame size` が約 8000 でない．**#1 の `ref_locked` が false** のときは，単独の step（(1)(2)）は `internal` なので続けてよい（2026-11-09 もそうだった．INFERRED）が，(3) の前に役の入れ替えを決める．

### (1) #2 UBX（状態 A．slot A のみ）

```sh
board2
```

#### (1a) #2 の record suite（TX あり．約 45 分，estimate）

問い：D13（stage 4 の closing commit の code で流した `load: none` の記録を (serial, layout) ごとに 1 つ）の #2 の記録，と profile の比較．**送信するので，owner が #2 UBX slot A の「TX/RX → ≥30 dB・18 GHz 定格の att → 同じ UBX の RX2」を確認してから**（`run-record.sh` が聞く．`yes` 以外は何もせず止まる）．**`EZSDR_MEASURE_*` は付けない**（既定の回数で流す．D13 の記録は既定）．`hw_b1_probe` は preflight（`ref_locked` を出す．送信しない）．

```sh
loadcheck
# --- owner が #2 UBX slot A の att を確認した．次の 1 本だけ ---
EZSDR_BENCH_NIC=enp1s0f0np0 EZSDR_BENCH_SUBNET=47 \
  plan/phase8/tools/run-record.sh <COMMIT> addr=192.168.47.37 hw_b1_probe 2>&1 | tee "$D/rec-2.console.log"
```

`run-record.sh` は att の確認を端末から読む（`yes`）．上の block を貼って `yes` と答え，run が終わってから次を貼る（同じ block に入れると次の行が確認の答えとして読まれる）：

```sh
recchk "$D/rec-2.console.log"
```

- 出力（run directory）：`build.log`，`probe.log`，`bench-host.txt`，`hw_b1_probe.log`，`hw_measurements_record.log`，`measurement.json`（profile の比較の前に書かれる）．`measurement.json.partial.json` が残っていれば final は書けていない．初回は build が数分〜十数分（前日に温めた volume でも workspace は build し直される）．
- 判定：**PASS**＝suite が最後まで走り，`measurement.json` があり，profile の比較も通る．**profile の比較で落ちる**（値が profile に届かない）のは，結果で，bench 中に直さない：`measurement.json` を保存し続ける（orchestrator が owner へ：profile の値か KL）．**INCONCLUSIVE／止まった**＝`measurement.json` が無い，または `.partial.json` だけ：その record は使えない．log を保存し，原因が上の電源 cycle の規則に当たれば電源を入れ直し，**状態 A のうちに** 1 回だけ取り直す（盤の移動の後は #2 に戻れない）．
- **observation の gate**：`not_compared_*`（送信の持続 throughput）は想定内．それ以外の名前（止まった梯子・blocker・失敗した trial）があれば，その record は `place_measurement.py` が断る．取り直すか，owner が読んで `--reviewed "<note>"` で置くと決める．
- 見る点：coercion の格子，TX throughput の Underflow 位置，`provider_duplex_at_the_measured_limits`，overflow の「読み直しから再開まで」の最大と最小．#2 の slot B は空（CBX は #2 に付いていない：11-18 の状態．**未確認**）．

#### (1b) #2 の C7：repeat の再開（TX あり．約 20 分，estimate．期限：late_start・starved は各 15 分，storm は 5 分）

問い：UR-22（repeat は `busy + m`・決定の時刻 + lead・device の front のうち最も遅いもの以後の最初の格子点で再開する）が実機で成り立つか．owner が m を決める材料．#106 の実機の確認も兼ねる．**送信するので，owner が #2 UBX slot A の att（≥30 dB）と PN の帯域（1 MS/s で ±0.5 MHz，10 MS/s で ±5 MHz）を確認してから，次の 1 本だけ**（block ごと．続けて貼らない）：

**block ごとに 1 本だけ貼る**（確認は最初の 1 本にしか効かず，失敗した `hw` の後も次が走るため，1 つの block に複数の送信を入れない．bench.md:1721）．

```sh
loadcheck
# --- owner が #2 UBX slot A の att（≥30 dB）と PN の帯域を確認した．この block は送信が 1 本．期限 15 分 ---
board2 && hw hw_c7_late_start
```

```sh
loadcheck
# --- owner が #2 UBX slot A の att（≥30 dB）と PN の帯域を確認した．この block は送信が 1 本．期限 15 分 ---
board2 && hw hw_c7_starved
```

```sh
loadcheck
# --- owner が #2 UBX slot A の att（≥30 dB）と PN の帯域を確認した．この block は送信が 1 本．期限 5 分 ---
board2 && hw hw_c7_storm
```

結果の抜粋（送信しない）：

```sh
d=$D; BOARD=37
for t in hw_c7_late_start hw_c7_starved; do log=$(ls -t "$d"/$t.$BOARD*.log 2>/dev/null | head -1); [ -n "$log" ] && grep -h 'C7 cell\|VERDICT c7\|C7 trial\|C7 start\|C7 retry\|C7 r_unresolved\|EZSDR-INFRA' "$log"; done
log=$(ls -t "$d"/hw_c7_storm.$BOARD*.log 2>/dev/null | head -1); [ -n "$log" ] && grep -h 'C7 storm\|VERDICT c7\|EZSDR-INFRA' "$log"
```

- 判定（`VERDICT c7 <board> <mode> <rate> pn=<µs>us m=<m>`）：**PASS (contract)**；**RETRIED**・**UNSETTLED** は data（test は失敗しない）．**FAIL**（`Counters`・`ResumeOffRule`・`LatticeOff`・`SilenceViolated`・`PhaseDiscontinuous`・`NoResume`・`StormRadiated` など）＝規則が実機で成り立たない：trace を添えて orchestrator へ．`ResumeOffRule` が格子点 1 つだけ外なら 1 回だけ再実行（`.2.log`）．**INCONCLUSIVE**＝`C7 cell` の理由（capture link の drop，受信の穴，R unresolved）を読み，ほかの負荷が無いことを確かめて 1 回だけ流し直す．storm は `PASS (contract)`・`INCONCLUSIVE`・`FAIL`．**`hw` の exit 0 は全 cell が PASS のとき**．
- m は owner が読む：材料は trial ごとの `r_minus_busy_first_us` に対する retry の率（`bench.md` の「C7 の流し方」の読み方）．
- 止める：`EZSDR-INFRA`，`Control operation timed out`，`Reference Clock PLL failed to lock`．

#### (1c) #2 の S4：overflow の後の再開の gap（H0．受信のみ・**送信なし・att 不要**．約 40 分，estimate）

問い：KL-15 の `overflow_restart_gap_ns` = 140 ms（provisional）．**期限（`bounded`）：device の一生全体で約 64 分（計画の 1.25 倍 + 900 s．過ぎると `EZSDR-INFRA:` を書いて abort：hang の印）**．rate 1/10/25/50/100/200 MS/s が安定か（(max − min)/max ≤ 0.5），最大が 140 ms を超えるか，stall の長さ（0.1/0.5/2 s，100 MS/s）に依るか．各 cell 20 trial．**cell は絞れない**（200 MS/s と stall の掃引も走る）．

```sh
loadcheck; board2
hw hw_s4_overflow_gap                 # 流し直した log は .2.log，.3.log になる（hw は上書きしない）：以下の grep は log の名前を読み替える
grep -h 'S4 decision\|S4 stop\|EZSDR-INFRA' "$D/hw_s4_overflow_gap.$BOARD.log"
grep -h 'S4 trial' "$D/hw_s4_overflow_gap.$BOARD.log"
```

- 判定：`S4 decision` の cell ごとに min・median・max・(max−min)/max と基準を満たしたか；`D5 bound`・`D5 bound (sweep cells)`（140 ms 以下か超えるか）；`stall length at 100 MS/s`．**140 ms を超えた cell は owner へ**（値を上げるか KL を書く：owner Q4）．**INCONCLUSIVE**＝cell の 20 trial が complete（overflow がちょうど 1 回，gap が全部読めた，restart の時間がある）でない：それ自体が結果で，直さない．100 MS/s の 0.1 s の stall は overflow しないかもしれない（stall の長さの行に出る）．`hw` の exit 0 は PASS ではない．
- **止める**：どの rate でも `EZSDR-INFRA: ... RS-8a`（200 MS/s の capture の後片付けは直したが，bench は初めて）→ 電源を入れ直し，owner へ．RS-8a の timeout の後は SIGSEGV で終わることがある（INFERRED：UHD の teardown）．200 MS/s で止まると stall の掃引は走らない（cell を飛ばす道は無い）．
- 条件：1 channel，1 GHz，slot A，受信のみ，H0（`bench-host.sh` の出力を残す），Module の既定の block 長．

#### (1d) #2 の S9：overflow の後に積んだ Stop と start（H0．**送信なし・att 不要**．約 25 分，estimate）

**期限（`bounded`）：約 45 分**（過ぎると `EZSDR-INFRA:` を書いて abort）．問い：owner の M1：overflow の後に積んだ receive の Stop + start は origin で始まるか（Module が overflow の前の sample をまだ読んでいる間に積んだものは報告される missed start）．8 cell（10 MS/s・2 s と 100 MS/s・0.5 s × 同じ値／retune（1 GHz → 999.5 MHz）× 目標 A／B）各 20 trial．

```sh
loadcheck; board2
hw hw_s9_restart_booked_after_an_overflow
grep -h 'S9 decision\|S9 trial\|S9 stop\|EZSDR-INFRA' "$D/hw_s9_restart_booked_after_an_overflow.$BOARD.log"
```

- 判定：`S9 decision <cell>`：trial 数，`target B reached n of 20`（20 に届かなくてよい：reader との競争で，bench の発見），A・B・INCONCLUSIVE の数，PASS・FAIL・inconclusive の数，最初の FAIL の理由．**FAIL**（A で `LATE_COMMAND`，tail の欠陥，cascade の race `GAP_BEFORE | SEQ_DISCONTINUITY` や `rx_before_origin` > 0）はすぐ orchestrator へ（cut の時点で stop するフォールバックの根拠）．**INCONCLUSIVE** は何も示さない（probe が行を落とした，overflow が 2 つ，積む時刻が窓の外など）．B の cell は FakeDevice で示せないので，これが初めての実機．`hw` の exit 0 は PASS ではない．
- 止める：`EZSDR-INFRA`，`S9 stop`．

### (2) #1 OBX（状態 A．slot A のみ，slot B は空）

```sh
board1
```

#### (2a) #1 の record suite（TX あり．約 45 分，estimate）

(1a) と同じ．**owner が #1 OBX slot A の att を確認してから**．layout は既定（`rx: ["0:A:obx:0"]`，`tx: ["0:A:obx:0"]`，`link_gbps: [10]`）．

```sh
loadcheck
# --- owner が #1 OBX slot A の att を確認した．次の 1 本だけ ---
EZSDR_BENCH_NIC=enp1s0f1np1 EZSDR_BENCH_SUBNET=40 \
  plan/phase8/tools/run-record.sh <COMMIT> addr=192.168.40.36 hw_b1_probe 2>&1 | tee "$D/rec-1a.console.log"
```

`run-record.sh` は att の確認を端末から読む（`yes`）．上の block を貼って `yes` と答え，run が終わってから次を貼る（同じ block に入れると次の行が確認の答えとして読まれる）：

```sh
recchk "$D/rec-1a.console.log"
```

判定・止める・observation の gate は (1a) と同じ．

#### (2b) #1 の C7（TX あり．約 20 分，estimate）

(1b) と同じ．**owner が #1 OBX slot A の att と PN の帯域を確認してから，block ごとに 1 本**：

```sh
loadcheck
# --- owner が #1 OBX slot A の att（≥30 dB）と PN の帯域を確認した．この block は送信が 1 本．期限 15 分 ---
board1 && hw hw_c7_late_start
```

```sh
loadcheck
# --- owner が #1 OBX slot A の att（≥30 dB）と PN の帯域を確認した．この block は送信が 1 本．期限 15 分 ---
board1 && hw hw_c7_starved
```

```sh
loadcheck
# --- owner が #1 OBX slot A の att（≥30 dB）と PN の帯域を確認した．この block は送信が 1 本．期限 5 分 ---
board1 && hw hw_c7_storm
```

結果の抜粋（送信しない）：

```sh
d=$D; BOARD=36
for t in hw_c7_late_start hw_c7_starved; do log=$(ls -t "$d"/$t.$BOARD*.log 2>/dev/null | head -1); [ -n "$log" ] && grep -h 'C7 cell\|VERDICT c7\|C7 trial\|C7 start\|C7 retry\|C7 r_unresolved\|EZSDR-INFRA' "$log"; done
log=$(ls -t "$d"/hw_c7_storm.$BOARD*.log 2>/dev/null | head -1); [ -n "$log" ] && grep -h 'C7 storm\|VERDICT c7\|EZSDR-INFRA' "$log"
```

#### (2c) #1 の S4（H0．**送信なし・att 不要**．約 40 分，estimate）

(1c) と同じ．

```sh
loadcheck; board1
hw hw_s4_overflow_gap
grep -h 'S4 decision\|S4 stop\|EZSDR-INFRA' "$D/hw_s4_overflow_gap.$BOARD.log"
grep -h 'S4 trial' "$D/hw_s4_overflow_gap.$BOARD.log"
```

#### (2d) #1 の S9（H0．**送信なし・att 不要**．約 25 分，estimate）

(1d) と同じ．

```sh
loadcheck; board1
hw hw_s9_restart_booked_after_an_overflow
grep -h 'S9 decision\|S9 trial\|S9 stop\|EZSDR-INFRA' "$D/hw_s9_restart_booked_after_an_overflow.$BOARD.log"
```

### (3) 8b：同期確認 S0〜S5b（状態 A．**送信なし・att 不要**．約 75 分，estimate）

問い：Module の手順（全部を `internal` で開き，源を先に切り替え，一つの PPS の縁で全 handle に時刻を入れ，handle 0 で挟んで確かめる）が lock し，秒が合うか（D-4，F3）．**この日に決まるのは「秒が合う」までで，装置の間の tick の揃えは 2 日目の S6 まで INFERRED（F1）**．11-27 は Module の code を一行も通らない（`sync_check` が手順を書き写す）ので，記録には「UHD の振る舞いを確認．Module の道は未試験」と書く．結果は 8b-3（時刻合わせ，item 6 を足すか）と 8b-4（source の規則，m3・m5 の KL）の入力．

配線：状態 A のまま（#1 → #2 の 10 MHz と PPS）．**送信なし・att 不要**（loopback の att は付けたままでよい）．各段 10 回，1 回が新しい process（新しい container）．`A1` が参照の源（#1）．

```sh
loadcheck
for i in $(seq 10); do sc probe --run $i "$A1"; sc probe --run $i "$A2"; done | tee "$L/s0.log"        # S0．01-device-bundle.md:292
```

**S0 の確認**：両方が開き，`mcr=200000000`，`ref_locked=1`．**#1 が `ref_locked=0` なら止め**，owner が cable を付け替えて #2 を源にする（#2 の REF OUT・PPS OUT → #1 の REF IN・PPS IN）．以後 `A1` と `A2` を入れ替える（`A1=addr=192.168.47.37; A2=addr=192.168.40.36`）．入れ替えた配線は記録する（conditions.json）．

```sh
for i in $(seq 10); do sc separate --run $i "$A1" "$A2"; done | tee "$L/s3.log"                         # S3（= S4a）．source out を呼ばない
sv "$L/s3.log"
# S3d（S3 が REFUSED のときだけ．行頭の # を外す）：
# for i in $(seq 10); do sc separate --run $i --pps-out on "$A1" "$A2"; done | tee "$L/s3d.log"
for i in $(seq 10); do sc separate --run $i --pps-out off "$A1" "$A2"; done | tee "$L/s4b.log"          # S4b：negative control
for i in $(seq 10); do sc separate --run $i --order 10 "$A1" "$A2"; done | tee "$L/s4c.log"             # S4c：#2 を先に開く
for i in $(seq 10); do sc reopen-source --run $i "$A1" "$A2"; done | tee "$L/s5a.log"                  # S5a
for i in $(seq 10); do sc outputs-off --run $i "$A1"; sc follower-first --run $i "$A2"; sc probe --run $i "$A1"; done | tee "$L/s5b.log"   # S5b（最後の probe が #1 の出力を戻す）
for f in s3 s3d s4b s4c s5a s5b; do [ -f "$L/$f.log" ] && { echo "== $f"; sv "$L/$f.log"; }; done
docker ps -q --filter ancestor=ezsdr-v4-dev:uhd4.10                                                     # 空であること
```

（コマンドの出典：`01-device-bundle.md:279-301`．）

| 段 | 期待 | PASS／FAIL／INCONCLUSIVE と次 |
|---|---|---|
| S3 | `verdict=PASS` 10/10，`attempts=1` が多い．`lock1_ms`，`last_pps`，`tnow_delta_ns`，`incr0`・`incr1`（幅は INFERRED．item 6 の材料） | PASS＝B の手順が lock し秒が合った．`REFUSED`＝S3d へ．`FAIL`＝記録して続け，orchestrator へ．`INCONCLUSIVE`（exit 3）＝縁が時刻の設定をまたいだ回：装置について何も言わない．流し直し |
| S3d | S3 が通らなかったときだけ．通れば M1 の読み（開き終えた X300 は PPS OUT を出す）が実機で外れた | Module に source out の呼び出しを足す根拠．S3d も外れれば配線か lock（S0）を疑う |
| S4b | `REFUSED` 10/10（#1 の PPS OUT を切ると，確認が欠けを捕まえる） | `PASS` が出たら確認が欠けを見逃した：手順を直す（orchestrator へ） |
| S4c | `PASS` 10/10（効くのは開く順ではなく切り替える順） | 外れたら「全部 `internal` で開く」の読みを見直す |
| S5a・S5b | `INFO` で記録だけ．S5a の `false_samples`・`first_false_ms`・`relock_ms`，S5b の `open`・`error`・`ref_locked` | m3・m5 の KL の根拠，v3 の失敗が出るかを読む |

- **KL-1 の lock の失敗**（open あたり約 4 %）が出た回（`verdict=ERROR`，`Reference Clock PLL failed to lock`）は数えず記録だけ残す．10 回に足りない段は，**その段の run 番号を 11，12 と足して補う**（組み立てた提案：手順に書いていない）．同じ段で 3 回続けて ERROR なら電源 cycle の規則．`error="timeout"`（watchdog，既定 300 s）が出たら装置が止まっている：電源 cycle．
- **役の入れ替え（contingency．約 10 分，時間の表に入れていない）**：S0 で #1 が `ref_locked=0` なら，上のとおり cable を付け替える．
- 任意（S1・S2：compound．約 30 分，後で G を足すときの記録．決定の範囲外）：`C=addr0=192.168.40.36,addr1=192.168.47.37; docker run --rm --network=host ezsdr-v4-dev:uhd4.10 uhd_usrp_probe --args "$C"` の後，`for v in "$C" "$C,clock_source1=external,time_source1=external" "$C,serialize_init"; do for i in $(seq 10); do sc compound --run $i "$v"; done; done | tee "$L/s12.log"`（`01-device-bundle.md:299`）．
- 止める：`Failed to claim device`（別の process が持っている：`docker ps` を見る），連続 ERROR，装置が応答しない．

### (4) 盤の移動：UBX を #2 slot A → #1 slot B（**送信なし・att 不要**．配線の変更あり．約 20 分 + `tx_packet_probe` 3 分，estimate）

owner（`bench.md` の 11-15 の「盤の移動」の手順）：

1. chain が止まっていること（`docker ps -q --filter ancestor=ezsdr-v4-dev:uhd4.10` が空）．
2. #1 と #2 の電源を落とす．UBX（32BC76F）を #2 の slot A から外し，#1 の slot B に入れる．#2 は slot A が空になり，1 日目はもう使わない（2 日目の前に戻す．RF の配線は外す）．10 MHz・PPS の cable はそのままでよい（基準は `internal`）．
3. #1 の配線を組む：slot A の OBX は TX/RX → ≥30 dB の att → 同じ OBX の RX2．**slot B の UBX は TX/RX → ≥30 dB の att → 同じ UBX の slot B の RX2**．
4. 電源を入れ，probe（送信なし）：

```sh
board1; loadcheck
plan/phase8/tools/bench-host.sh --nic enp1s0f1np1 --subnet 40
docker run --rm --network=host ezsdr-v4-dev:uhd4.10 uhd_usrp_probe --args "$EZSDR_UHD_ARGS" >"$D/probe.moved.36.log" 2>&1
sc probe --run 1 "$EZSDR_UHD_ARGS" | tee -a "$L/s0-moved.log"
h3 "$EZSDR_UHD_ARGS"                                                                                    # H3 を #1 でもう一度．今度は 2 channel の行が OBX + UBX の値
```

- 確認：slot A = OBX，slot B = UBX（serial 32BC76F），FPGA 39.3，`ref_locked`，`uhd_usrp_probe` の slot A = OBX・slot B = UBX が盤の移動の証拠（`tx_packet_probe` の `channels=2` の行は移動の前にも出うる）．`tx_packet_probe` の 2 channel の行（または `H3 verdict=ERROR`）は (0) の行と並べて記録する．
- **止める**：probe が通らない，slot B が見えない，`ref_locked` が false → 電源 cycle の規則．owner の確認がそろうまで次へ進まない．

### (5) #1 の 2 channel の record suite（TX あり：slot A の OBX と slot B の UBX．約 105 分（95〜115），estimate．INFERRED：2 channel の suite を最後まで流した記録は無い）

問い：D13 の #1・2 channel の記録（OBX + UBX の layout）と 2 channel の throughput の値．両 channel とも既定の中心周波数 1 GHz（OBX・UBX とも `default_frequency_hz` = 1 GHz：`x3xx.rs:201-207`）なので ±1 MHz の band に入る．**送信するので，owner が #1 の slot A（OBX）と slot B（UBX）の両方の「TX/RX → ≥30 dB の att → 同じ board の RX2」を確認してから**（`run-record.sh` は selector の tx の全 channel と slot A を名指して 1 回 `yes` を求める）．raw probe は slot A（1 GHz）だけ．

この selector（OBX＋UBX）は FakeDevice で parse・layout・UR-5・record の 8 group・profile の比較まで拒否なく通る（2026-11-21，使い捨ての試験．実機の front end 名と throughput は未確認）．`hw_b1_probe`（preflight）は selector を受けず slot A の OBX だけを動かす．

```sh
loadcheck
# --- owner が #1 の slot A（OBX）と slot B（UBX）の att を確認した．次の 1 本だけ ---
EZSDR_BENCH_NIC=enp1s0f1np1 EZSDR_BENCH_SUBNET=40 \
EZSDR_MEASUREMENT_SELECTOR='{"rx":["0:A:obx:0","0:B:ubx:0"],"tx":["0:A:obx:0","0:B:ubx:0"]}' \
  plan/phase8/tools/run-record.sh <COMMIT> addr=192.168.40.36 hw_b1_probe 2>&1 | tee "$D/rec-1b.console.log"       # bench.md:201-207 の形
```

`run-record.sh` は att の確認を端末から読む（`yes`）．上の block を貼って `yes` と答え，run が終わってから次を貼る（同じ block に入れると次の行が確認の答えとして読まれる）：

```sh
recchk "$D/rec-1b.console.log"
```

- 判定・止める・observation の gate は (1a) と同じ．確認する点：2 channel の throughput 条件（stream 全 channel 1 本／channel ごと 1 本／rate 違い），`provider_*_throughput_capacity` の `blocker_condition`，同時運転の 1 組の `rx_limit_condition`・`tx_limit_condition`，`not run` の群（latch が立った印）．2 channel × 200 MS/s は admission が拒むので約 25 段が走る．
- **profile の比較で落ちるかもしれない**（2 channel の throughput 値が profile の 800 MB/s に届かない．`tx_bytes_per_s` は比べない）：結果で，bench 中に直さない．
- 出力は (1a) と同じ形．stop は (1a) と同じ．

### 時間の表（1 日目）

| 項目 | 分 | 累積 | 落とすとき（上ほど先に落とす） | 落とした費用 |
|---|---|---|---|---|
| 0 開始の確認 | 20 | 20 | — | — |
| 1 #2：(a) record 45，(b) C7 20，(c) S4 40，(d) S9 25 | 130 | 150 | — | — |
| 2 #1：(a) record 45，(b) C7 20，(c) S4 40，(d) S9 25 | 130 | 280 | — | — |
| 3 8b の S0〜S5b | 75 | 355 | ① S4c・S5a・S5b（約 25）を 2 日目へ（状態 A で流せる：2 日目の盤の移動の後） | m3・m5 の KL の根拠と開く順の切り分けが 1 日遅れる．S3・S4b（8b-3 の入力）は 1 日目に残る |
| 4 盤の移動 + `tx_packet_probe`（2 channel） | 23 | 378 | ② (4)(5) を別の日へ（128） | 下の ② |
| 5 #1 の 2 channel の record | 105 | 483 | ② 同上 | D13 の 2 channel の記録が無い．2 channel の throughput の値が未測定のまま．別の日は盤の移動から |

- 合計 483 分（8.05 時間）．①だけなら 458 分（7.6 時間），①② なら 330 分（5.5 時間）．③ さらに足りなければ #1 か #2 の S9（各 25）：M1 の実機の証拠が 1 台になる．
- **contingency（合計に入れていない）**：役の入れ替え +10（(3) の前．#1 の `ref_locked=0`）；record の取り直し +45（状態 A の間に各盤 1 回まで，owner の取り直しの規則：`not_compared_*` 以外の observation か，止まった場合）；電源 cycle +10〜15（1 回ごと）；初回の build +10（run-record.sh の最初の呼び出し）；att の確認と配線の確認（各 TX の前）．**contingency が 1 つでも出れば ① を落とす**．
- 見積りの出どころ：(1a)(2a) は 2026-11-13 の実測（#1 OBX，R1 2154 s），(1c)(2c) は `s4_planned_seconds`（約 39 分），(1d)(2d) は S9 の式（約 24 分），(5) は INFERRED（2 channel の suite を最後まで流した記録が無い），そのほかは bench.md の見積りで INFERRED．

### 流した後（1 日目）

1. **placement が可能な条件**：`place_measurement.py` は record の `commit` が HEAD の履歴にあり，`crates/ezsdr-radio-uhd/tests/hardware.rs`・`tests/common/measurement.rs`・`tests/common/measurement/`・`crates/ezsdr-radio/src/lib.rs`・`src/measurement.rs` が `<COMMIT>` から HEAD まで同じで，それらに未 commit の変更が無いことを求める．**HEAD でこれらが `<COMMIT>` と違えば，置けず，別の bench の日になる**．**placement は orchestrator が 1 日目の直後に，これらが `<COMMIT>` と同じ checkout から，`hardware.rs` の次の変更（`hw_txp_b3_*`）の前にする**．
2. 置く（orchestrator．main tree，`PYTHONDONTWRITEBYTECODE=1`）：置くのは (1a)(2a)(5) の `load: none` の record の 3 つだけ．

```sh
cd ~/local_work/Ez-SDRv4
# conditions.json は bench/2026-11-27-records/ に先に作る（下）．<run> は ~/ezsdr-bench/2026-11-27/<commit12>-<時刻>/
for r in <run #2 1ch> <run #1 1ch> <run #1 2ch>; do
  PYTHONDONTWRITEBYTECODE=1 python3 plan/phase8/tools/place_measurement.py "$r/measurement.json" bench/2026-11-27-records/conditions.json
done                                       # not_compared_* 以外の observation があれば --reviewed "<note>"（note を README の step に）
PYTHONDONTWRITEBYTECODE=1 python3 plan/maintenance/tools/remote/rdev.py -- cargo test -p ezsdr-acceptance --test measurements   # 組み立て：置いた記録が Mock と UHD の Description に通るか
```

   置く記録は **raw の `measurement.json`**（`bench_extract.py` の copy は断られる）．`selector.args` は `conditions.json` の board の `addr` から作る．置き場は `crates/ezsdr-radio/measurements/<日付>-<serial>-<構成>.json`（今は dir が無い）．`h4` の run は置かない．**置いた記録が `measurements` の試験に落ちたら，記録は直さず，owner が profile の値か KL を決める**．
3. **記録**（AGENTS §9 の bench の記録）：`bench/2026-11-27-<topic>/` を 3 つ作る：**`records`**（3 つの record suite），**`4b`**（S4・S9・C7・host の load），**`8b0`**（`sync_check`・`tx_packet_probe`）．各 dir に `conditions.json`，`results/`（log から機械で作る），`README.md`（人の要約と，それが決めたこと），`raw.txt`．

```sh
DAY=2026-11-27; D=~/.cache/ezsdr-bench/$DAY; L=$D-8b0; cd ~/local_work/Ez-SDRv4                       # 2 日目は DAY=<DATE2>（records の行は無い）
P=~/.cache/ezsdr-bench/$DAY-pack; mkdir -p "$P/records" "$P/4b" "$P/8b0"                        # 組み立て
for r in <run #2 1ch> <run #1 1ch> <run #1 2ch>; do mkdir -p "$P/records/$(basename "$r")"; (cd "$r" && tar --exclude=./src -cf - .) | tar -xf - -C "$P/records/$(basename "$r")"; done
cp "$D"/hw_*.log "$D"/h4-load.*.log "$D"/load.log "$D"/rec-*.console.log "$D"/bench-host.*.txt "$D"/probe.*.log "$D"/find.*log "$D"/txp-*.log "$P/4b/" 2>/dev/null
cp "$L"/*.log "$P/8b0/"
for t in records 4b 8b0; do [ -n "$(ls -A "$P/$t")" ] && tar -C "$P" -cJf "$P/$DAY-$t.tar.xz" "$t" && sha256sum "$P/$DAY-$t.tar.xz"; done
# private repo の release（orchestrator／owner．raw.txt の形は bench/2026-11-18-mt3/raw.txt）：
# gh release create $DAY-records "$P/$DAY-records.tar.xz" -R k3komatsu/Ez-SDRv4-bench-raw --title 2026-11-27-records --notes "raw logs of the $DAY bench (records)"   # 4b，8b0 も同じ．確かめてから # を外して 1 行ずつ流す（private repo への公開）
# results（tree の中の bench/<session>/results/）
python3 plan/phase8/tools/bench_extract.py "$P/records" bench/$DAY-records/results       # 4b，8b0 も同じ形（8b0 の S 行は下の snippet）
mkdir -p bench/$DAY-8b0/results
python3 -I - "$L" >bench/$DAY-8b0/results/sync_check.jsonl <<'PY'                          # 組み立て：sync_check と H3 の行を JSONL に
import glob, json, re, shlex, sys
for f in sorted(glob.glob(sys.argv[1] + "/*.log")):
    for line in open(f):
        if re.match(r"(S\d[\w-]*|H3\w*) ", line):
            parts = shlex.split(line)
            print(json.dumps({"log": f.rsplit("/", 1)[-1], "stage": parts[0], **dict(p.split("=", 1) for p in parts[1:] if "=" in p)}))
PY
kill "$(cat "$D/load.pid")"
```

   `bench_extract.py` は `sync_check` の行を読まない（上の snippet が代わり）．H3 の行は `H3`・`H3rx`．
4. **`conditions.json`**（`bench/2026-11-18-mt3/conditions.json` の形）：`session`，`dates`，`commit`（`<COMMIT>`），`tools`，`image`（`ezsdr-v4-dev:uhd4.10`，UHD 4.10.0.0），`boards`（id，serial，fpga，slot_a，slot_b，addr，nic，状態 A/B の時間），`rf`（wiring，attenuation_db，att の型番，owner_confirmed の時刻，frequency_hz，tx_gain_db，PPS・10 MHz・RF の cable の種類と長さ），`reference`（internal．8b は external の daisy chain），`host`（usrp-lnx03，`bench-host.sh` の出力），`host_load`（`load.log` と `loadcheck` の要約），`power_cycles`，`invalid_logs`，`items`，`rates_hz`，`trials`．records の `boards` には `serial` と `addr`（`place_measurement.py` が読む）．
5. **orchestrator に返すもの**：`<COMMIT>`，各 log と run directory の path，(0) の probe と `ref_locked`・`tx_packet_probe` の行，各 record の `measurement.json` の observation の名前と profile の比較の結果，`C7 cell`・`VERDICT c7` の行（2 台分）と `C7 retry`・`C7 start`（RETRIED・UNSETTLED・FAIL の trial），`S4 decision`・`S9 decision`（cell ごと，2 台分，H0），8b の各段の verdict の数と `incr0`・`incr1`，電源 cycle の有無，att の型番（owner の確認），日の終わりの `loadcheck`．bench-results.md への追記は orchestrator．
6. **結果から決まること**（orchestrator と owner．**この日は値を変えない**）：`overflow_restart_gap_ns`（140 ms を超えた cell は owner へ：値を上げるか KL），M1 と S9 の FAIL（cut の時点で stop するフォールバック），C7 の m（owner），2 channel の throughput の値と profile の比較（失敗なら profile の値か KL：owner），8b-3（S3 の増分で item 6 を足すか）と 8b-4（S4b・S4c・S5a・S5b の結果），H3（`max_num_samps` を `Device` から読む道）．

## 2 日目 `<DATE2>`（`<COMMIT2>`．半日強）

### 内容と順序

2 日目の最初の状態は **状態 B**（UBX が #1 の slot B．#2 は slot A が空）．#1 の項目（C・A・B）は UBX の位置に依らないので，盤の戻しの前に流す．**`<COMMIT2>` は 8b-2（N = 1 の `Bundle`，list の `args`）が入った後の最初の実機の run**なので，送信しない (C) を最初に流し，Module の道が開けるかを att の確認の前に確かめる．**S6 は両台の slot A の RX（#1 の OBX と #2 の UBX）を要る**ので，D で UBX を #2 の slot A に戻す．

S6 は 10 MHz・PPS の 2 つの形で流す（owner，2026-12-01：実際の使い方は両方ある）．**E-1：OctoClock から #1 と #2 へ（分配器）**，S3 を 10 回の後に S6 を 10 回．**E-2：#2 → #1 の直結（1 日目と同じ daisy chain）**，S6 を 10 回．RF の道は E-1・E-2 で同じ：第 3 の X300 の TX/RX → ≥30 dB・18 GHz 定格の att → 2 分配の splitter → 等長の 2 本 → #1 OBX の RX2 と #2 UBX の RX2．第 3 の X300 は `internal`．引数の順は両方で **#2，#1**（`A1`，`A2`）にする（`lag_ticks` の符号を 2 つの形で比べるため）．

| # | 項目 | 状態 | TX | 配線の変更 | 見積り（分） |
|---|---|---|---|---|---|
| 0 | 開始の確認：host，#1 の probe | B | なし | なし | 10 |
| C | 65 536 sample の block の S4（#1，20 trial．`<COMMIT2>` の Module の道の最初の確認を兼ねる） | B | なし | なし | 40 |
| A | #1 の TXP B3：B3a（S2 の duplex 100+100 と sampler）と `hw_txp_b3_concurrent` | B | あり | なし（#1 の loopback は 1 日目のまま） | 30 |
| B | H4 の下の #1 の S4・S9 | B | なし | なし | 65 |
| D | **盤の戻し**（UBX を #1 slot B → #2 slot A），**OctoClock の配線**，**RF の配線**（第 3 の X300 → att → splitter → 両 RX2），probe 3 台 | B → A | なし | **あり（全面）** | 40 |
| E-1 | OctoClock の形：S3 ×10（送信なし），level の確認，S6 ×10 | A | **第 3 の X300 が送信** | なし | 35 |
| E-2 | 送信を止め，10 MHz・PPS を #2 → #1 の直結に付け替え，att の確認，S6 ×10 | A | **第 3 の X300 が送信** | **あり（10 MHz・PPS だけ）** | 25 |

合計 245 分（4.1 時間）．第 3 の X300 か OctoClock が使えないときは下の時間の表の ④ ⑤．

**owner に先に聞くこと**（当日の前）：第 3 の X300 の `<ADDR3>`（/24 が 40・47 と重ならないか），OctoClock の型（OctoClock か OctoClock-G か）と，その 10 MHz・PPS の源（G の内蔵の GPSDO か，外部の源か．OctoClock（G でない）は入力が無ければ何も出さない：INFERRED），att と splitter の型番，10 MHz・PPS・RF の cable の種類と長さ（OctoClock → #1 と → #2 を等長にできるか）．

**8b-2 の list の `args`**：2 日目のコマンドは変えなくてよい．`hw` の試験は `EZSDR_UHD_ARGS` を文字列のまま読み（`hardware.rs:26-28`），profile を作るところで一要素の list に包む（`common/mod.rs` の `profile`）．`sync_check` と UHD 付属の example は UHD の device string をそのまま使う．

### (0) 開始の確認（送信なし・att 不要．約 10 分，estimate）

状態 B の #1．1 日目の (0) と同じ手順を #1 だけに（#2 は D で確かめる）．**`A1`・`A2` を 1 日目の実際の向きに置き直す**（共通の準備の行は #1 が源のまま）：

```sh
A1=addr=192.168.47.37; A2=addr=192.168.40.36          # 2 日目：#2 が源（1 日目の (3) と同じ）．E-1・E-2 とも この順
loadcheck; board1
plan/phase8/tools/bench-host.sh --nic enp1s0f1np1 --subnet 40 > "$D/bench-host.36.txt"; cat "$D/bench-host.36.txt"     # 不足があれば 1 日目の (0) の --apply
docker run --rm --network=host ezsdr-v4-dev:uhd4.10 uhd_find_devices | tee "$D/find.log"
docker run --rm --network=host ezsdr-v4-dev:uhd4.10 uhd_usrp_probe --args "$EZSDR_UHD_ARGS" >"$D/probe.36.log" 2>&1
sc probe --run 1 "$EZSDR_UHD_ARGS" | tee -a "$L/s0-pre.log"
```

- 確認：slot A = OBX，slot B = UBX，`ref_locked`，FPGA 39.3，`Maximum frame size`．`uhd_find_devices` は 40.36 を出す．
- 止める：1 日目の (0) と同じ．

### (C) 65 536 sample の block の S4（#1，20 trial．受信のみ・**送信なし・att 不要**．約 40 分，estimate）

問い：KL-15 の「a 65 536-sample block at a low rate」（受信の待ちが cut 無しで overflow を遅く読む：INFERRED）．**全 rate の cell がその block 長で走る**．**1・10 MS/s の cell を読み，既定の block 長の値（1 日目の H0）と比べる**．65 536 の block の `overflow_trial` を実機で流すのは初めて（INFERRED）．H0（負荷なし）．**`<COMMIT2>` の Module の道（`Bundle`）を実機で通す最初の run** でもある：最初の trial の行が出るまで見る．

```sh
board1; loadcheck
EZSDR_S4_BLOCK_LEN=65536 hw hw_s4_overflow_gap
log=$(ls -t "$D"/hw_s4_overflow_gap.$BOARD.log "$D"/hw_s4_overflow_gap.$BOARD.[0-9]*.log 2>/dev/null | head -1); echo "$log"; grep -h 'S4 decision\|S4 stop\|EZSDR-INFRA' "$log"   # 最新の log（再実行は .2.log）．H4 の .h4.log は含めない
```

- 判定：`S4 decision` の cell ごと（20 trial）．log の先頭に `S4: … block_len Some(65536)` が出ていること．1 日目の H0 の既定の block 長の log は `~/.cache/ezsdr-bench/2026-11-30/hw_s4_overflow_gap.36.log`．**比べる 2 つは commit が違う**（1 日目は `2a1e3d78`，2 日目は `<COMMIT2>`．間に 8b-2・#124・#128 が入った）：conditions.json と README に書く．140 ms を超えた cell は owner へ．
- **最初の trial の前に開けない・`Bundle` の拒否・panic** が出たら，送信の項目（A）に進まずに止めて orchestrator へ（`<COMMIT2>` の道の不具合）．
- 止める：`EZSDR-INFRA`（RS-8a），`S4 stop` → 電源 cycle の規則．
- **C を落とすとき**（時間の表の ①）も，Module の道の確認に `EZSDR_S4_TRIALS=1 EZSDR_S4_BLOCK_LEN=65536 hw hw_s4_overflow_gap` を 1 本だけ流してから A へ（数分，INFERRED）．

### (A) TXP B3（#1，TX あり．約 30 分，estimate）

**B3 の受け入れは 2 つの部分に分かれる**：B3a（既存の試験と外からの sampler）と，B3b の `hw_txp_b3_concurrent`（受信の Stop → 値 → `start_rx` の繰り返しと送信の burst 途中の Stop．試験の中で `/proc/self/task` を読む）．**元の B3 の文（(f) の B3，bench.md の「段階 TXP の受け入れ」）の「流れている間の timed の control 更新」と「release 窓」は note 47・48 で無くなった**（流れている受信の周波数・gain は拒まれる RM-21，送信の repeat は Stop まで値を受けない，release window は envelope から消えた：`design/07-radio-model.md` の *Changes* の 2026-11-04〜11-06）．B3b はそれを今の使い方に置き換えた B3′（orchestrator，2026-12-01）．

#### (A1) B3a

- B3a が見るもの：送信 100 MS/s + 受信 100 MS/s の 60 s × 3 trial（`hw_s2_throughput_repeats` の duplex cell）で，**受信の overflow の数**（`rx_overflow_events`），送信の underflow，uhd-tx の policy（SCHED_RR = 2）と priority，uhd-rx／uhd-control の runnable 待ち（`/proc/<tid>/schedstat`）．
- B3a が**見ないもの**：送信を流したままの受信の Stop と開始，burst 途中の Stop，Stop の完了の時間．これらは B3b．先行の証拠は 11-16 の S5 の command lead（TX 100 MS/s で 3.5 ms も clean．この pass に受信が無いのは INFERRED）．
- sampler は uhd-tx／uhd-rx／uhd-control の thread を 2 s ごとに host の `/proc` から読む（組み立て．**実際の uhd-tx の thread に当てたことは無い：INFERRED**．ダミーの `uhd-*` thread の container では動いた）．thread の名前は `uhd-tx-s<k>`・`uhd-rx-s<k>`・`uhd-control`（`provider/mod.rs:1419`）．

```sh
txp_sample() { # $1 = 出力 file．組み立て．hw の container の test process（`hardware-*`）の uhd-* thread を 2 s ごとに読む
  local out=$1 cid pid t name
  : >"$out"
  while :; do
    cid=$(docker ps -q --filter ancestor=ezsdr-v4-dev:uhd4.10 | head -1)
    pid=${cid:+$(docker top "$cid" -eo pid,comm 2>/dev/null | awk '$2 ~ /^hardware-/ { print $1; exit }')}
    if [[ -n $pid ]]; then
      for t in /proc/$pid/task/*; do
        { read -r name <"$t/comm"; } 2>/dev/null || continue
        case $name in uhd-*) printf '%s %s %s policy_prio_utime_stime=%s schedstat=%s\n' "$(date +%T.%N)" "${t##*/}" "$name" \
          "$(sed 's/^.*) //' "$t/stat" | awk '{print $39","$16","$12","$13}')" "$(cat "$t/schedstat")" ;; esac
      done >>"$out"
    fi
    sleep 2
  done
}
```

```sh
loadcheck; board1
# --- 送信あり．owner が #1 OBX slot A の「TX/RX → ≥30 dB・18 GHz 定格の att → 同じ OBX の RX2」を確認した．次の 1 本だけ ---
txp_sample "$D/txp-b3a.$BOARD.sched.log" & SP=$!
EZSDR_S2_CELLS=duplex-rx100msps-tx100msps EZSDR_S2_DUPLEX_TRIALS=3 hw hw_s2_throughput_repeats
kill "$SP"; wait "$SP" 2>/dev/null
log=$(ls -t "$D"/hw_s2_throughput_repeats.$BOARD*.log | head -1); grep -h 'S2 decision\|S2 stop\|S2 trial\|EZSDR-INFRA' "$log"
awk '{ k=$2" "$3; if (!(k in w0)) { w0[k]=$6; p0[k]=$4 } p[k]=$4; w1[k]=$6 } END { for (k in w0) print k, "first:" p0[k], "last:" p[k], "wait_ns_delta=" (w1[k]-w0[k]) }' "$D/txp-b3a.$BOARD.sched.log"
```

- 判定：**受信の overflow が 3 trial とも 0**（11-16 の duplex は 100+100 で 4/5・3/5，失敗はすべて送信の underflow，受信の overflow は 0）．uhd-tx の `policy` = 2（`policy_prio_utime_stime=2,…`）なら RT で走っている（0 なら効いていない）．uhd-rx・uhd-control の `wait_ns_delta` は記録するだけ（大きさの基準は無い）．TX の underflow は数える（失敗にしない）．
- 止める：`EZSDR-INFRA`，`S2 stop`，`Control operation timed out`，`Reference Clock PLL failed to lock` → 電源 cycle の規則．

#### (A2) B3b：`hw_txp_b3_concurrent`

**送信あり**．B3′：送信 100 MS/s の repeat を流したまま，受信 100 MS/s を `EZSDR_B3_UPDATE_MS` ごとに Stop → 値（受信の gain 0・10 dB，受信の周波数 1 GHz・1 GHz + 0.5 MHz）→ `start_rx` と繰り返し，終わりの約 1 s 前に送信の repeat の途中で Stop．**送信の周波数と gain は変えない**（1 GHz，0 dB）．環境変数は `EZSDR_B3_TRIALS`（3），`EZSDR_B3_SECONDS`（30），`EZSDR_B3_UPDATE_MS`（1000）（`hw` が渡す）．

```sh
loadcheck; board1
# --- 送信あり．owner が #1 OBX slot A の att（≥30 dB）を確認した．次の 1 本だけ ---
hw hw_txp_b3_concurrent
log=$(ls -t "$D"/hw_txp_b3_concurrent.$BOARD*.log | head -1); grep -h '^B3 sched\|^B3 trial\|^B3 stop\|VERDICT b3\|EZSDR-INFRA' "$log"
```

- **判定は `VERDICT b3` の行**：PASS＝各 trial で `RX_OVERFLOW` 0（Stop と開始の cut の gap は設計どおりで数えない），`COMMAND_REJECTED`・`LATE_COMMAND`・`START_LEAD_SHORT`・`TIME_ERROR` が 0，繰り返しの答えがすべて Success，開き直した受信がどれも sample を出した（`silent=no`）かつ各間隔に rate × 間隔の 0.5 以上（`min_rx_fraction` ≥ 0.5．0.5 は INFERRED），送信の Stop から送信の終わりまで 1 s 以内，uhd-tx の policy = 2．FAIL＝その一つが外れた（TXP の効果の前提が崩れた印：log を保存して orchestrator へ．KL-5 の書き換えは B3 の結果を見てから）．INCONCLUSIVE は何も示さない：理由を読み，ほかの負荷が無いことを確かめて 1 回だけ流し直す．**`B3 stop` の行がある（run が止まった）ときは，流し直す前に電源 cycle の規則**．**exit 0 は PASS ではない**（PASS と FAIL はどちらも exit 0）．
- 記録する：`B3 trial` の行の `tx_underflow`（失敗にしない），受信の Stop の `issued − at`（実時間の uhd-tx の下での uhd-control の遅れ．判定しない），`rx_wait_ns`・`ctl_wait_ns`（uhd-rx・uhd-control の runnable 待ちの増分），`tx_realtime`．
- 行の形：最初に `B3 sched: rt_runtime_us=… rt_period_us=…`，trial ごとに `B3 trial <i>: rx_overflow=… tx_underflow=… cycles=… success=… refused=… rejected=… late=… start_lead_short=… time_error=… silent=yes|no min_rx_fraction=… issued_minus_at_max_ns=… issued_minus_at_median_ns=… stop_to_tx_end_ms=… stop_to_run_end_ms=… tx_policy=… tx_rtprio=… rx_wait_ns=… ctl_wait_ns=… tx_realtime=…`，止まったときだけ `B3 stop: …`，最後に必ず `VERDICT b3 …`．`tx_policy` は uhd-tx の thread ごと（`2/2` など．全部 2 で PASS）．`stop_to_tx_end_ms` は小数 6 桁．読めない値は `none`．
- 「Stop の完了」は，Stop を出した後に入った close の send（全部受け入れられ，その後に payload の send が続かないもの）が返った時（試験の probe の時計で）．開いている確認の後に送信の立て直し（`tx_resume`）か close の拒否を見た trial，Module の記録が上限で切れた trial は，Stop の時間が読めない（その部分だけ INCONCLUSIVE）．INCONCLUSIVE が毎 trial 同じ立て直しの理由で出るなら，確認の間だけ行を作る probe の負荷を疑う．
- 試験は送信の終わりを見るために device を probe で包む．繰り返しの間 probe は行を作らない（`quiet`）が，呼びごとの時刻の読みと mutex は残る．**B3b の受信の overflow は B3a（probe なしの同じ duplex）と並べて読む**：B3b だけで出たら probe の負荷を疑う．
- 時間：20 分と置いた（INFERRED．既定で 1 trial 約 35 s，3 trial で約 2 分＋ build と open．`bounded` は 1 087 s）．

### (B) H4 の負荷の下で #1 の S4・S9（受信のみ・**送信なし・att 不要**．約 65 分，estimate．組み立ての `h4run`）

問い：KL-15 の `overflow_restart_gap_ns` の H4 の cell（1/10/25/50 MS/s × 20 trial．KL-15 の表の H4 は #1 の 1〜50 MS/s，各 5 trial，最大 139.1 ms）と S9 の H4．**H4 は #1 だけ**（owner の決定）．**S4 の rate の cell は絞れないので，試験全体が負荷の下で走る**（100・200 MS/s は overflow が 2 つ以上になって INCONCLUSIVE になりうる：S4 の規則．2026-11-13 の R2 で受信が 50 MS/s までだった）．S9 の H4 では `target A reached` が 20 未満になりうる．**期限（`bounded`）：S4 約 64 分，S9 約 45 分**．**負荷の定義は `h4-load.sh` の既定**（`nproc` の busy + memory-copy 2．2026-11-13 の R2 と同じ）．この間の host の load の高さは期待どおりで，止める理由にならない．140 ms は owner が保った（2026-12-01，KL-15）：H4 の cell がそれを超えれば owner へ．

```sh
board1; loadcheck                     # h4run が始まる前に，他の project の負荷が無いこと
H4_SECS=5400 h4run hw_s4_overflow_gap && H4_SECS=3600 h4run hw_s9_restart_booked_after_an_overflow    # S4 が失敗（非 0）なら S9 は始まらない
log=$(ls -t "$D"/hw_s4_overflow_gap.$BOARD.h4*.log | head -1); echo "$log"; grep -h 'S4 decision\|S4 stop\|EZSDR-INFRA' "$log"     # 最新の H4 の log
log=$(ls -t "$D"/hw_s9_restart_booked_after_an_overflow.$BOARD.h4*.log | head -1); echo "$log"; grep -h 'S9 decision\|S9 trial\|S9 stop\|EZSDR-INFRA' "$log"
```

- 判定は 1 日目の (1c)(1d) と同じ．H4 の cell の最大が 140 ms を超えるか．`h4run` が `H4 helper ended early` と言えば，その run は負荷が途中で切れている：log は保存し，結果に数えない．
- 止める：`EZSDR-INFRA`（RS-8a），`S4 stop`，`S9 stop` → 電源 cycle の規則．

### (D) 盤の戻し，OctoClock と RF の配線（送信なし・att 不要．配線の変更あり．約 40 分，estimate）

**S6 を飛ばすなら，盤の戻しだけ（不要なら D も飛ばす）**．owner：

1. chain が止まっていること（`docker ps -q --filter ancestor=ezsdr-v4-dev:uhd4.10` が空）．
2. #1 と #2 の電源を落とす．UBX（32BC76F）を #1 の slot B から #2 の slot A に戻す．
3. **10 MHz・PPS（E-1 の形）**：1 日目の #2 → #1 の cable を外す．OctoClock の 10 MHz の出力 2 本 → #1 の REF IN と #2 の REF IN，PPS の出力 2 本 → #1 の PPS IN と #2 の PPS IN．**#1 と #2 への cable は 10 MHz どうし・PPS どうしで等長**にする（INFERRED：PPS の長さの差がそのまま tick の差になる．200 MHz の 1 tick は 5 ns，同軸で約 1 m）．OctoClock の入力（源）を owner が整える．
4. **RF**：#1 OBX の RX2 と #2 UBX の RX2 から 1 日目の loopback の att を外す．第 3 の X300 の TX/RX → **≥30 dB・18 GHz 定格の att** → 2 分配の splitter → 2 本の等長の cable → #1 OBX の RX2 と #2 UBX の RX2．**att は splitter の前に 1 つ**（splitter の後の各枝に足すかは level の確認で決める）．#1・#2 の TX/RX は何もつながない．第 3 の X300 は 10 MHz・PPS を入れない（`internal`）．アンテナは付けない．
5. 第 3 の X300 を `<NIC3>`（`enp1s0f2np2` か `enp1s0f3np3`）の 10 GbE につなぐ．
6. 電源を入れ（OctoClock を先に．出力が lock してから X300），probe（送信なし）：

```sh
loadcheck
plan/phase8/tools/bench-host.sh --nic enp1s0f0np0 --subnet 47 > "$D/bench-host.37.txt"; cat "$D/bench-host.37.txt"
NIC3='<NIC3>'; ADDR3='addr=<ADDR3>'; SUB3=$(echo "${ADDR3#addr=}" | cut -d. -f3); echo "subnet3=$SUB3"   # 40 か 47 なら止める（共通の「第 3 の X300」）
plan/phase8/tools/bench-host.sh --nic "$NIC3" --subnet "$SUB3" > "$D/bench-host.3.txt"; cat "$D/bench-host.3.txt"     # 不足があれば owner が --apply
docker run --rm --network=host ezsdr-v4-dev:uhd4.10 uhd_find_devices | tee "$D/find.d.log"
docker run --rm --network=host ezsdr-v4-dev:uhd4.10 uhd_usrp_probe --args "$A1" >"$D/probe.d.37.log" 2>&1
docker run --rm --network=host ezsdr-v4-dev:uhd4.10 uhd_usrp_probe --args "$A2" >"$D/probe.d.36.log" 2>&1
docker run --rm --network=host ezsdr-v4-dev:uhd4.10 uhd_usrp_probe --args "$ADDR3" >"$D/probe.d.3.log" 2>&1
sc probe --run 1 "$A1" | tee -a "$L/s0-d.log"; sc probe --run 1 "$A2" | tee -a "$L/s0-d.log"; sc probe --run 1 "$ADDR3" | tee -a "$L/s0-d.log"
```

- 確認：#1 slot A = OBX，#2 slot A = UBX（32BC76F），第 3 の X300 の serial・Mboard・FPGA（UHD 4.10 の HG と合うか）・daughterboard（UBX）・`Maximum frame size`，3 台の `uhd_find_devices`．`sc probe` は開いたまま（`internal`）の `ref_locked` で，ここでは OctoClock を見ない（E-1 の S3 が見る）．第 3 の X300 が見つからない，FPGA が合わない（image の書き換えは owner の許可なし），subnet が 40・47 → **S6 を飛ばす**（または orchestrator と決める）．
- 記録する：OctoClock の型と入力の源，att・splitter の型番，各 cable の種類と長さ（10 MHz・PPS は #1 と #2 の別に，RF は splitter の各枝）．
- **止める**：probe が通らない（電源 cycle の規則）．

### (E1) PN の file（送信しない．組み立て．D の間に作ってよい）

`tx_samples_from_file`（UHD 付属：`/usr/local/lib/uhd/examples/tx_samples_from_file`．2026-11-21 に image で `--help` を読んだ）は，**interleaved の I/Q** の raw binary を読む（`--type float` は fc32，I0 Q0 I1 Q1 …）．`--repeat` で file の終わりから最初に戻って送り続ける．読む単位 `--spb`（既定 10000）．

- **長さ**：4 200 000 sample（50 MS/s で 84 ms．`--spb` 10000 の整数倍で，繰り返しの継ぎ目が buffer の途中に来ない）．`sync_check align` の取り込み（200 MS/s の 65 536 sample = 0.33 ms，探索 ±64 sample）に比べて十分長く，継ぎ目に当たる確率は取り込み 1 回あたり約 0.4 %（0.33 ms / 84 ms）．file は約 33.6 MB．
- **波形**：Gaussian の雑音（実部・虚部とも標準偏差 0.10）で，**複素の大きさ |I + jQ| を 0.45 以下に抑える**（**振幅の peak は 0.5 以下**．成分ごとに clip すると大きさは 0.64 まで出るので使わない）．RMS は約 0.14．帯域は 50 MS/s の ±25 MHz，相関の peak の幅は 200 MS/s の受信で数 sample（INFERRED）．**送信の rate は 50 MS/s**：host から送り続けられる範囲（KL-5：100 MS/s まで）で，第 3 の X300 の 200 MHz の master clock の整数分の 1（200/4）．

```sh
python3 -I - "$L/pn50.fc32" <<'PY'                                        # 組み立て（numpy 2.3.5 が host と image にある）
import sys
import numpy as np
n = 4_200_000
x = np.random.default_rng(20261130).standard_normal((n, 2)).astype(np.float32) * 0.10
m = np.hypot(x[:, 0], x[:, 1])
x *= np.minimum(1.0, 0.45 / m)[:, None]                                   # |I + jQ| ≤ 0.45（成分ごとの clip では |.| が 0.64 まで出る）
x.reshape(-1).tofile(sys.argv[1])                                        # float32 の I, Q の交互 = complex64
print(n, "samples, peak |x| =", np.hypot(x[:, 0], x[:, 1]).max())
PY
ls -l "$L/pn50.fc32"                                                      # 33 600 000 byte
```

送信・level の道具（以下の E-1・E-2 で使う．組み立て）：

```sh
rxcap() { # $1 = addr 引数，$2 = file 名．RX2，1 GHz，50 MS/s，gain 0，20 ms，float（fc32．満点 1.0）
  docker run --rm --network=host --user "$(id -u):$(id -g)" -v "$L:/out" ezsdr-v4-dev:uhd4.10 \
    /usr/local/lib/uhd/examples/rx_samples_to_file --args "$1" --file "/out/$2" --type float --freq 1e9 --rate 50e6 --gain 0 --ant RX2 --duration 0.02 >"$L/$2.log" 2>&1
}
lvl() { python3 -I - "$L" "$1" <<'PY'                                     # $1 = file 名の glob（例 'lvl-e1-*'）．file ごとの RMS と peak（先頭 20 万 sample は settling で捨てる）
import glob, sys
import numpy as np
for f in sorted(glob.glob(sys.argv[1] + "/" + sys.argv[2] + ".fc32")):
    x = np.fromfile(f, dtype=np.complex64)[200000:]
    print(f.rsplit("/", 1)[1], "n=%d rms=%.5f peak=%.4f" % (len(x), np.sqrt(np.mean(np.abs(x) ** 2)), np.abs(x).max()))
PY
}
s6tx() { # $1 = log の名前．第 3 の X300 が 1 GHz，gain 0 dB，|x| ≤ 0.45 の PN を 50 MS/s で送り続ける（container 名 ezsdr-s6-tx）
  docker run --rm --name ezsdr-s6-tx --network=host --user "$(id -u):$(id -g)" -v "$L:/pn:ro" ezsdr-v4-dev:uhd4.10 \
    /usr/local/lib/uhd/examples/tx_samples_from_file --args "$ADDR3" --file /pn/pn50.fc32 --type float --rate 50e6 --freq 1e9 --gain 0 --ant TX/RX --spb 10000 --repeat \
    >"$L/$1" 2>&1 &
  sleep 8; head -20 "$L/$1"                  # `Actual TX Rate` 50 MHz，`Actual TX Freq` 1000 MHz，`Actual TX Gain` 0 dB を確認する．違えば s6stop して止める
}
s6stop() { # 第 3 の X300 の送信を止め，止まったことを確かめる．container 名で止める（pkill しない）
  local left
  docker kill --signal INT ezsdr-s6-tx >/dev/null 2>&1; sleep 5
  left=$(docker ps -q --filter name=ezsdr-s6-tx) || { echo "S6 TX STATE UNKNOWN: docker ps failed"; return 1; }
  [[ -z $left ]] || docker stop -t 5 ezsdr-s6-tx >/dev/null || { echo "S6 TX STATE UNKNOWN: docker stop failed"; return 1; }
  left=$(docker ps -q --filter name=ezsdr-s6-tx) || { echo "S6 TX STATE UNKNOWN: docker ps failed"; return 1; }
  [[ -z $left ]] && echo "S6 TX stopped" || { echo "S6 TX STATE UNKNOWN: ezsdr-s6-tx still runs"; return 1; }
}   # **`S6 TX stopped` が出るまで次へ進まない**（配線・att に触らない）．UNKNOWN なら owner が第 3 の X300 の電源を落とす
```

### (E-1) OctoClock の形：S3，level，S6（**第 3 の X300 が送信する**．#1・#2 は送信しない．約 35 分，estimate）

問い：分配器から両台に 10 MHz・PPS を入れたとき，Module の手順（全部を `internal` で開き，**装置 0 も** `external` に切り替え，一つの縁で時刻を入れ，挟んで確かめる：`01-device-bundle.md` §3.7）が lock し秒が合うか（S3），2 台の RX の間の tick の差（`lag_ticks`）は固定か，open をまたいで 20 tick 跳ぶか（S6．F1，M2）．`--star` は handle 0 を切り替えて lock を待ち（`lock0_ms`），その後で handle 1 を切り替える．

**S3（送信なし・att 不要）**：

```sh
loadcheck
for i in $(seq 10); do sc separate --star --run $i "$A1" "$A2"; done | tee "$L/s3-star.log"
sv "$L/s3-star.log"; grep -o 'source0=[a-z]* \|lock0_ms=[-0-9]*\|ref_locked=[0-9,]*' "$L/s3-star.log" | sort | uniq -c
```

- 期待：`verdict=PASS` 10/10，`source0=external`，`lock0_ms` ≥ 0，`ref_locked=1,1`（`--star` は縁を見た後に両方の lock を読み直し，1,1 でなければ `REFUSED`「a handle lost the external reference during the check」），`incr0`・`incr1` が 200000000 の並び．`REFUSED`（`handle 0 did not lock`）は OctoClock の出力か cable：owner が確かめて流し直す．10 回に足りない ERROR の補い方・止め方は 1 日目の (3) と同じ．

**level の確認（第 3 の X300 が送信する）**：**先に owner が「第 3 の X300 の TX/RX → ≥30 dB・18 GHz 定格の att → splitter → #1 OBX の RX2 と #2 UBX の RX2」が組まれ，att が splitter の前に入っていることを確認してから**．gain 0 dB，振幅 0.45 以下，1 GHz，アンテナなし．

```sh
loadcheck
rxcap "$A1" lvl-e1-floor-37.fc32; rxcap "$A2" lvl-e1-floor-36.fc32        # 第 3 の X300 は送信していない（床）
# --- 送信あり：第 3 の X300 が 1 GHz，gain 0 dB，振幅 ≤ 0.45 の PN を送る．owner が att（≥30 dB，splitter の前）と RX2 への接続を確認した．次の 1 本だけ ---
s6tx s6-tx-e1.log
rxcap "$A1" lvl-e1-sig-37.fc32; rxcap "$A2" lvl-e1-sig-36.fc32
lvl 'lvl-e1-*' | tee -a "$L/lvl.log"
```

- **owner が見る level**（基準は INFERRED．owner が決める）：(i) 信号の **peak が 0.5（満点の半分）未満**（飽和しない），(ii) 信号の RMS が床の RMS の **10 倍以上**（約 20 dB 以上の SNR），(iii) #1 と #2 の RMS が数 dB 以内．**盤の最大入力の定格は data sheet で owner が確かめる**（この文書に基準は無い：未確認）．足りなければ `s6stop` してから att を**足す**（高いとき）か splitter の後の枝の att を**外す**（低いとき．splitter の前の ≥30 dB は外さない）．配線を変えたら，もう一度この確認．

**S6（送信を続けたまま）**：

```sh
loadcheck
for i in $(seq 10); do sc align --star --run $i --freq 1e9 --rate 200e6 --samps 65536 --gain 0 "$A1" "$A2"; done | tee "$L/s6-star.log"
s6stop                                                                    # `S6 TX stopped` であること
sv "$L/s6-star.log"; grep -o 'lag_ticks=[-0-9]*' "$L/s6-star.log" | sort | uniq -c
```

- **送信を止めてから**次へ（`s6stop` が `S6 TX stopped` を出す）．
- 見る：`source0=external`，`ref_locked=1,1`，`lag_samples`・`lag_ticks`（`lag_samples` > 0 は 2 台目（#1）の copy が遅い），`peak_db`・`second_peak_db`（0 dB = 同じ）．10 回の分布で，固定の差と 20 tick の跳びの有無を読む．**記録だけ（`INFO`）**．`REFUSED` の行（S3 と同じ手順が通らなかった）は数えない．`peak_db` が低い（信号が無い，level 不足）run は読めない：level を直して流し直す．
- 止める：`verdict=ERROR`，信号が入らない，第 3 の X300 の `Underflow`（`s6-tx-e1.log` の `U`）が多い（雑音の連続性は相関に影響しない：INFERRED．記録する）．

### (E-2) #2 → #1 の直結：S6（**第 3 の X300 が送信する**．10 MHz・PPS の配線の変更あり．約 25 分，estimate）

問い：1 日目と同じ daisy chain（#2 が源で `internal` のまま REF OUT・PPS OUT を出す）での `lag_ticks`．E-1 との差は chain の遅れ（#2 の出力と cable．INFERRED）．S3 は 1 日目にこの形で 10/10 PASS なので流さない（`align` が同じ手順を通り，通らなければ `REFUSED` の行になる）．

1. 送信が止まっていること（E-1 の `s6stop` が `S6 TX stopped` を出した）．
2. owner：OctoClock の 4 本を外し，**#2 の REF OUT → #1 の REF IN，#2 の PPS OUT → #1 の PPS IN**（1 日目と同じ cable．種類と長さを記録）．#2 の REF IN・PPS IN は空．RF の配線は触らない．
3. **配線を変えたので att の確認をやり直す**（RF の道が E-1 のままであること）．

```sh
loadcheck
sc probe --run 2 "$A1" | tee -a "$L/s0-e2.log"; sc probe --run 2 "$A2" | tee -a "$L/s0-e2.log"     # 開けること（送信なし）
rxcap "$A1" lvl-e2-floor-37.fc32; rxcap "$A2" lvl-e2-floor-36.fc32        # 第 3 の X300 は送信していない（床．E-1 を飛ばしたときの基準にもなる）
# --- 送信あり：第 3 の X300 が 1 GHz，gain 0 dB，振幅 ≤ 0.45 の PN を送る．owner が 10 MHz・PPS の付け替えの後に att（≥30 dB，splitter の前）と RX2 への接続を確認した．次の 1 本だけ ---
s6tx s6-tx-e2.log
rxcap "$A1" lvl-e2-sig-37.fc32; rxcap "$A2" lvl-e2-sig-36.fc32
lvl 'lvl-e2-*' | tee -a "$L/lvl.log"                                      # E-1 の level の基準（peak < 0.5，床の 10 倍以上，2 台が数 dB 以内）をここでも見る．E-1 を流したなら信号はその値と同じくらい
for i in $(seq 10); do sc align --run $i --freq 1e9 --rate 200e6 --samps 65536 --gain 0 "$A1" "$A2"; done | tee "$L/s6-chain.log"
s6stop                                                                    # `S6 TX stopped` であること
sv "$L/s6-chain.log"; grep -o 'lag_ticks=[-0-9]*' "$L/s6-chain.log" | sort | uniq -c
```

- 見る：`source0=own`，`ref_locked=1,1`，`lag_ticks` の分布を E-1 と並べる．読み方・止め方は E-1 の S6 と同じ．
- 終わったら 10 MHz・PPS は E-2 のまま（次の bench で要るなら配線を記録から組む）．

### 時間の表（2 日目）

| 項目 | 分 | 累積 | 落とすとき（上ほど先に落とす） | 落とした費用 |
|---|---|---|---|---|
| 0 開始の確認 | 10 | 10 | — | — |
| C 65 536 の block の S4 | 40 | 50 | ① 最初に落とす（40 → 約 5．Module の道の確認の 1 trial は残す） | 65 536 の block の cell が未測定．KL-15 のその行は INFERRED のまま |
| A #1 の B3a 10，B3b 20（INFERRED） | 30 | 80 | ③ B3b（20） | TXP の B3 の受信の Stop と開始・送信の Stop の部分が未測定．B3a は残る |
| B H4 の下の #1 の S4・S9 | 65 | 145 | ② B（65）（1 日目の H0 の値だけになる） | KL-15 の H4 の 20 trial と S9 の H4 が未測定．140 ms は H4 の 5 trial の根拠のまま |
| D 盤の戻し，OctoClock と RF の配線 | 40 | 185 | ⑤ D〜E-2（100）（第 3 の X300 が無いときはここから飛ばす） | 装置の間の tick の差（F1）が INFERRED のまま．8b-3 は止まらない |
| E-1 OctoClock の形：S3，level，S6 | 35 | 220 | ⑤ 同上．OctoClock だけが無ければ E-1 を飛ばし，D の 3 を #2 → #1 の直結にする | 分配器の形の lock（`--star`）と `lag_ticks` が未測定 |
| E-2 #2 → #1 の直結：S6 | 25 | 245 | ④ E-2（25） | daisy chain の `lag_ticks` と E-1 との差が未測定 |

- 合計 245 分（4.1 時間）．**contingency（合計に入れていない）**：電源 cycle +10〜15 / 回；level の再調整（att の付け替え）+10〜20；第 3 の X300 の probe・NIC の設定 +10〜20（`<ADDR3>`・`<NIC3>` は未確認）；OctoClock の lock の待ち・cable の確かめ +10；初回の build（`<COMMIT2>`，数分〜十数分）．
- contingency が重なって長くなりそうなら ① → ② → ③ → ④ → ⑤ の順に落とす．

### 流した後（2 日目）

records は置かない（`place_measurement.py` は 1 日目だけ）．**記録**：`bench/<DATE2>-4b/`（65 536 の S4・B3a・B3b・H4 の S4・S9）と `bench/<DATE2>-8b0/`（S3 の star，S6 の star と chain：`s3-star.log`，`s6-star.log`，`s6-chain.log`，`s6-tx-e1.log`・`s6-tx-e2.log`，PN の file の作り方，`lvl.log`，`s0-*.log`）．**1 日目の `bench/2026-11-30-*` とは別の dir と release 名**（`<DATE2>-4b`・`<DATE2>-8b0`）．各 dir に `conditions.json`，`results/`，`README.md`，`raw.txt`．raw は topic ごとに 1 つの `.tar.xz`（`P=~/.cache/ezsdr-bench/<DATE2>-pack`．1 日目の「流した後」の 3 と同じ形．`pn50.fc32`（33.6 MB）と `lvl-*.fc32` は raw に入れず，作り方（python）だけ README に書く）．`sync_check.jsonl` の snippet は `S3`・`S6` の行をそのまま拾う．

- `conditions.json` に足すもの：`commit`（`<COMMIT2>`．(C) の比べる相手の 1 日目は `2a1e3d78`），**OctoClock の型と入力の源，E-1・E-2 の 10 MHz・PPS の配線と各 cable の種類と長さ，第 3 の X300 の serial・addr・FPGA・daughterboard，att・splitter の型番，RF の各枝の cable の長さ，level の値（床と信号の RMS と peak），送信の rate・振幅・gain**．
- **orchestrator に返すもの**：`<COMMIT2>`，各 log の path，65 536 の `S4 decision`（1・10 MS/s を 1 日目の H0 の既定の block 長と並べる），B3a の `S2 decision` と sampler の要約，`B3 trial` と `VERDICT b3` の行，H4 の `S4 decision`・`S9 decision`，第 3 の X300 の probe，`lvl` の出力，S3 の star の verdict の数と `lock0_ms`，`s6-star.log` と `s6-chain.log` の `lag_ticks` の分布，電源 cycle の有無，att の型番（owner の確認），日の終わりの `loadcheck`．
- **結果から決まること**（orchestrator と owner．**値は変えない**）：KL-5 の書き換え（B3 の結果）；140 ms を超えた H4 の cell は owner へ；65 536 の block の cell と KL-15 の行；8b の F1（`lag_ticks` の分布で装置の間の tick の差が固定か，2 つの形で違うか）と item 6；分配器の形の lock（8b-3 の Authority の切り替えの順）．

## 8b-3 の実機の試験（D1 は 2026-12-02 に済，D2 は次の bench．送信なし）

D1 の結果は [bench/2026-12-02-8b3](../../bench/2026-12-02-8b3/README.md)．次の bench では D2（N = 1 の外部 PPS）を流す．もう一つ，負荷のある host（H4）で受信の start lead が何 ms 要るかを S9 の target A の cell で測る（owner 2026-12-02：H4 の下では 10 ms の lead で同じ rate の再開が 20 回中 7〜9 回遅れた．KL-15）．overflow_restart の式（G + w，w は packet 一つ分＋3 ms．owner 2026-12-02，設計は `~/.cache/ezsdr-fixes/2026-12-02-ovr/design.md`，着地後に plan へ移す）が着地した後は，さらに二つ：(i) 記録した再開時刻から測る S4 で 65 536 の block の 1 MS/s の cell を一度測り直し（約 9 分），KL-15 の中央値をそれで置く；(ii) UHD の `recv_buff_size` を小さくした S4 の cell を一つ流し，遅れた overflow の読みが起きるか，起きたとき再開が G + w に収まるかを見る（送信なし）．D2 では `internal`/`internal` の時刻合わせで二つの縁が参照の上で 1 秒ずつ離れるかも見る（UR-7f の「X300 の内部 PPS は参照から作る」は INFERRED．8b-4a の review O-m2）．2026-12-02 は `work/8b3` の snapshot を別の cargo volume で build した（着地の後は bench tree の `hw` に `-e EZSDR_UHD_ARGS1 -e EZSDR_UHD_TOPOLOGY` を足せばよい）．

D1 and D2 are the first runs of the Module's FFI wrappers `uhd_usrp_set_time_now` and the PPS calls on hardware, and of the procedure itself. **Nothing transmits**, so no attenuator question arises; the PPS and 10 MHz cabling is the owner's (the owner confirms it before the run).

`hw` below is the session's runner for `cargo test -p ezsdr-radio-uhd --features uhd --test hardware -- --ignored --nocapture <test>` with `EZSDR_UHD_ARGS` and `EZSDR_UHD_ARGS1` set.

**D1, daisy chain** (device 0 `EZSDR_UHD_ARGS` is the source: its 10 MHz and PPS outputs feed device 1's inputs):

    EZSDR_UHD_ARGS=<addr0> EZSDR_UHD_ARGS1=<addr1> EZSDR_UHD_TOPOLOGY=chain hw hw_time_set_two_devices

**D1, distributor** (an external 10 MHz and PPS distributor feeds both devices):

    EZSDR_UHD_ARGS=<addr0> EZSDR_UHD_ARGS1=<addr1> EZSDR_UHD_TOPOLOGY=distributor hw hw_time_set_two_devices

**Before D2: the source's signals.** Opening device 0 does not by itself prove that its REF and PPS outputs reach device 1 (UHD has separate controls for them, `x300_mb_controller.cpp`; a probe reads only the source's own lock). So run `sync_check separate` (S3) on the same two devices and cabling immediately before D2: an S3 PASS shows device 1 locked to device 0's 10 MHz and seeing its PPS edges (S3 waits for the follower's own latch to change). D2 then prints `D2 source args=… ref_locked=… describe=…` first. A D2 FAIL or INCONCLUSIVE counts against the procedure only after an S3 PASS on that cabling; record both in the session's `conditions.json`.

**D2** (device 0 `EZSDR_UHD_ARGS` opened first and left idle as the source, its REF/PPS outputs on while open; device 1 alone is the device under test, run as `external`/`external` then `internal`/`external`):

    EZSDR_UHD_ARGS=<addr0> EZSDR_UHD_ARGS1=<addr1> hw hw_time_set_one_device_with_an_external_pps

Each prints one line per run, `key=value` fields and the verdict last: `D1 topology=… devices=2 serials=["…","…"] epoch=pps time_check=[…] edge_ns=[lo,hi] counts=[[ticks,expect_min,expect_max],…] compare_ticks=… tx_streams=0 VERDICT d1 PASS|FAIL <reason>|INCONCLUSIVE <reason>`; D2 lines are `D2 variant=<clock>_<time> devices=1 … incr=[…] … VERDICT d2 …`. `bench/<session>/results` rows are made from these lines by script. Run D1 (each topology) and D2 at least 10 times each (the PLL lock and the edge placement vary), recording the number of PASS, FAIL and INCONCLUSIVE; an INCONCLUSIVE (every attempt void: a bracket too wide or a read too late, or a device-call error) is repeated, never counted as a pass or a fail. `incr` is informational (later latches are inexact, S4c).

**Negative control (owner, by hand).** With D1 as above, unplug the PPS cable of device 1 (leave its 10 MHz) and run D1 once: expected `VERDICT d1 FAIL UR-7: the devices did not take one PPS edge after 3 attempts: device 1: …` with a reason `no PPS edge by the check` or `time_now differs from device 0's by … ticks` (the follower's preset count stays at 1000 s). A PASS here means the refusal rests on nothing and the procedure's premise (the follower's `time_now` is the reset evidence) is wrong: stop and report. Plug the cable back and run D1 again: PASS.

What the bench decides: the host-clock check of each device's fresh count against the time since the set edge's bracket (within 10 ms; the 10 ms is the procedure's own `BOUND`), the preset by `set_time_now(1000 s)` and its cancel of a pending arm on an X3xx, N = 1 with `internal`/`external` (epoch Arbitrary), and whether idle device 0 keeps its PPS output on (D2).

D1 first requires two distinct motherboard serials (the two addresses may reach one device through UHD's cache): the line prints both, and an `INCONCLUSIVE UR-5: \`args\` elements 0 and 1 name one device (serial …); each element names its own device` means the addresses must be fixed, not the procedure.

An INCONCLUSIVE `the set edge's bracket is … µs wide` or `device i's fresh time_now read took … µs` means a bracket wider than 10 ms (a slow control reply) made the count check unable to resolve 10 ms: repeat the run, and note the widths in the session record.

## 8b-4 の実機の試験（次の bench．送信なし）

8b-4 で一つの radio が N ≥ 2 台の X3xx を開けるようになった（UR-4，UR-5h，EA-7a〜d）．実機ではまだ一度も通っていないものが二つある．

- **`hw_bundle_receive_two_devices`**（`crates/ezsdr-radio-uhd/tests/hardware.rs`，`EZSDR_UHD_ARGS`，`EZSDR_UHD_ARGS1`，`EZSDR_UHD_TOPOLOGY` = `chain`（既定）か `distributor`）：二台を `identify` で確かめてから開き，各台の受信 channel を一本ずつ，一つの `start(T0)` から受ける．**送信 stream は開かない**．device 0 は 1 MS/s，device 1 は 2 MS/s（二つの格子で，取り違えた clock で読めば判定がずれる）．各台の行 `BUNDLE <topology> device=<i> serial=… subdev_spec=… sources=… rates_checked=… time_check=… t0=… step=… first_block=… tx_opens=…` と，最後に `VERDICT bundle PASS|FAIL <reason>|INCONCLUSIVE <reason>`．判定は `tests/common/bundle.rs` の `judge` だけにあり，FakeDevice の予行（`rehearsal_hw_bundle_*`）が同じ `judge` を通る．各 topology で 10 回．INCONCLUSIVE（装置の呼び出しの失敗，client の stop でも受信の沈黙でもない Run の終わり）は数えずに繰り返す．PASS が示すのは「各台が自分の clock で T0 の格子の一歩の中に最初の block を出した」ことで，二台の sample の揃え（KL-50）ではない．2 MS/s の timed start が X310 で T0 ちょうどに出ることは INFERRED（2 MS/s の bench 記録はまだ無い）．
- **N = 2 の server の connect**：Python client から `args` に二要素を与えて connect し，Manifest の `device` 行（serial，subdev_spec，sources，rates_checked，time_check）と，server が開く前に UHD の find で得た文字列（各要素の `uhd_find_devices --args <element>` の出力を並べて記録）を残す．server の N ≥ 2 の find の道と，見つけた serial と開いた serial の照合（UR-5h）は，FakeDevice と scripted find でしか通っていない（8b-4e O-m1）．connect 一回と Session の close で足りる（送信なし）．


## #122 S4 の実機の試験（次の bench．受信のみ，送信なし）

#122 で `ezsdr.run(spec, …)` が一つの Spec を自分の server process の top-level Run として流すようになった（EA-14a，EA-16）．実機ではまだ通っていない．

- **`sweep.py` を X310 で**：`EZSDR_PROFILE` に X310 の profile を置き（#74 S4 から `sweep.py` の recorder は `radio.rx0_sc16` から取るので，その profile の link の placement も `rx0_sc16` → `rec.in` にする．`rx0` のままだと SB-25 で plan のときに断られる），`python/examples/sweep.py` をそのまま流す（3 回の `ezsdr.run`，それぞれ装置を開く）．各 run の open・run・close の壁時計の時間を別々に記録し（後の「装置を開いたまま続けて流す」案 C の要否を数字で決める），KL-1 のロック失敗と自動の再オープンを数える．同じ Spec を Mock でも流し，`spec.hash` が等しく，capture が要求した位置から始まることを見る．
- **先に Session が装置を持っているとき**：`ezsdr.connect()` で Session を開いたまま，同じ装置に `ezsdr.run` → `refused`（UHD の claim の文と Python のヒント行），Session は乱されない（E8 の INFERRED を閉じる）．
- **結果を開いたまま次の run**：一つ目の `RunResult` を閉じずに二つ目の `ezsdr.run` → 二つ目が流れる（装置は返事の前に手放されている，Fable M1）．

送信はないので減衰器の確認は要らない．送信の Spec を足すときは，その前に owner が減衰器を確かめる．

## #74 S3 の実機の試験（次の bench．S3 の landing の条件，D8．受信のセルの後に送信のセル）

#74 S3 で UHD Module の host 側の形式が `sc16` になった（受信は `D(q)`，送信は予約のとき一度だけ `Q(x)`）．S3 は `work/n74` にあり，この試験が通るまで main に入れない．試験は `tests/hardware.rs` の `hw_n74_s3_sc16_receive_grid` と `hw_n74_s3_tx_loopback_level`（判定は `tests/common/n74smoke.rs`，Fake の予行は default suite）．`conditions.json` に両方の build の commit，board と serial，減衰と配線，UHD，rate，試行数，host の負荷を書く．

1. **R（受信のみ，送信なし，減衰器の確認は不要）**：S3 の build で両方の X300．`EZSDR_UHD_ARGS=<#1> EZSDR_UHD_ARGS1=<#2> cargo test -p ezsdr-radio-uhd --features uhd --test hardware hw_n74_s3_sc16_receive_grid -- --ignored --nocapture`．二つの serial が違うこと（同じなら測る前に止まる），1 と 200 MS/s の各セルで値が sc16 の格子にあり，落ちも gap もなく，capture が要求した位置から始まること．
   **D8 の 200 MS/s（owner，2026-12-07）**：12-07 の bench で 200 MS/s のセルは試験の capture が link drop で欠けて FAIL し，同じ欠けは S3 の前の build でも出た（`bench/2026-12-07-n74-8b` の追記）．そこで 200 MS/s のセルは link drop を許し（`sc16::drops_at`），gap がすべて `LinkDrop` であること，届いた block の値が格子にあること，二つの view が同じ受信の位置で bit まで一致することを見る（view ごとに link が別なので，欠ける位置も始まりもそれぞれ）．1 MS/s のセルは従来どおり gap なし．ただし S2 の 200 MS/s は，同じ日の再実行で二つの view の capture が重ならない（2 本目は 1 本目が終わるまで欠ける）とわかったので，各 capture の範囲（`N74 S2 SPAN`）を記録するだけで合否に使わない（owner，2026-12-07）．view の一致は 1 MS/s の cell，200 MS/s の格子は R が見る．
   続けて同じ build（S2 を含む `work/n74`）で `EZSDR_UHD_ARGS=<#1> cargo test -p ezsdr-radio-uhd --features uhd --test hardware hw_n74_s2_both_views -- --ignored --nocapture`（#74 S2，受信のみ，一台）．1 と 200 MS/s で `rx0` と `rx0_sc16` を同時に捕り，cf32 の各 bit が sc16 の符号の `D` に一致し，大きさが 8n と 4n，gap が両方で同じで，捕ったものが全部 0 ではないこと（`N74 S2 VIEWS` の行と VERDICT）．
2. **ここで止めて，owner が減衰器（≥ 30 dB）がループバックに入っていることを確かめる．**
3. **T0（S3 の前の基準，送信あり）**：main から bench の branch を切り，`tests/common/n74smoke.rs` を `work/n74` から持ってきて `common/mod.rs` に `pub mod n74smoke;` を一行足し，`hardware.rs` の末尾に `work/n74` の `n74_env_list` と `hw_n74_s3_tx_loopback_level` を写す（その commit を `conditions.json` に）．`EZSDR_N74_ATTENUATOR_CONFIRMED=1 EZSDR_UHD_ARGS=<board> EZSDR_N74_MODE=reference EZSDR_N74_LABEL=pre-s3 EZSDR_N74_TRIALS=10 cargo test -p ezsdr-radio-uhd --features uhd --test hardware hw_n74_s3_tx_loopback_level -- --ignored --nocapture`．`N74 LEVEL` の行から 10 個の `rms_db` を集める．
4. **T1（S3 の build，同じ session・同じ board と配線）**：同じ command を `EZSDR_N74_MODE=s3 EZSDR_N74_LABEL=s3 EZSDR_N74_REF_DB=<10 個の値をカンマ区切り>` で．各試行に自分の burst の ACK（終わりの −200〜+2 000 root tick．幅は 1 MS/s の推定なので，最初の ACK の tick をここで読む），fault なし，各試行のレベルが基準の平均から `max(0.5 dB, 3 × 基準の幅)` 以内．その許容が 3 dB を超えたら INCONCLUSIVE で，PASS ではない．
5. **B6（S3 の build）**：`hw_b6_txrx_and_repeat -- --ignored --nocapture`（格子と ACK の確認は rehearsal の中）．

送信の波形は振幅 0.495（`assert_bench_amplitude` が予約の前に確かめる）．B6 の `pn` は従来どおり 0.566（上の例外）．board ごとに R → T0 → T1 → B6 の順．

## 利用者向けの例の実機の試験（次の bench．#74 の後．受信のセルの後に送信のセル）

`python/examples/` の五本（`work/n74` の 5755c531 以後）を X310 でそのまま流す．`EZSDR_SERVER` は `--features uhd` で作った `ezsdr-server`，`EZSDR_PROFILE` はその日の board の profile（link の placement は `rx0_sc16` → `rec.in`）．手順と環境変数は `python/examples/README.md`．各本の出力と PNG を `bench/<日付>-…/results/` に残す．

1. **受信のみ（送信なし，減衰器の確認は不要）**：`gaps.py`（`EZSDR_RATE=100e6` で gap が出なければ 200e6．出た gap の pieces が出力どおりか），`sweep.py`（上の #122 S4 の項と同じ）．
2. **ここで止めて，owner が減衰器（≥ 30 dB）がループバックに入っていることを確かめる．**
3. **送信あり**：`timed_loopback.py`（10 回の peak index の幅が 0），`simulation_then_hardware.py`（`EZSDR_TX_GAINS` は owner がその場で決める．100 dB の拒否の文），`ofdm_ber.py`（`EZSDR_TX_GAINS` は owner が決める．BER が gain とともに下がり，"no frame found" が出ないこと）．送信の gain は環境変数で明示したものだけが使われる．

## 8c の probe B1〜B10（次の bench．owner の決定 D10，2026-12-05．Module の code の前）

設計と各項の意味は 8c の設計（`~/.cache/ezsdr-fixes/2026-12-05-8c/design.md` §8 の表．着地のとき `plan/phase8c/` へ移す）．probe の program は `work/8c` の `plan/phase8c/tools/replay_probe/`（C++，UHD 4.10，dev image の中で build）で，command と行の形はその README．Fable 5.2 のレビュー（2026-12-05）で足した項：B6 を 1・5・10・50・200 MS/s で各 10 回以上，B3/B4 で波形の長さ（2，64，510，4 096，分け前いっぱい）と両 port，連続再生と lease（区切りの再生をつなぐ，owner の決定 B1）の継ぎ目，B7 で at の前の Stop，再生中の process の kill とケーブル抜き（RF が止まるか，開き直して静かか），underrun の嵐，Stop の後の upload のし直し，再生中の受信 streamer の開始．順序：送信しない B1（Replay block と DRAM の大きさ），B2（upload の速さ．4 MB〜1 GiB を各 10 回，二台へ同時の upload も），B9（C API と C++ graph の開閉），B10（受信の record）→ **owner の減衰器の確認** → 送信する B5〜B8，B3（1 channel 200 MS/s を 300 s × 10，両盤），B4（2 channel × 200 MS/s を 300 s × 10）．B3・B4 で合わせて約 3 時間（estimate．準備と切り替えは含まない）．

## 2026-12-07・12-08 の手順（#74 の着地の条件，8b の残り，#122・#73 の実機，利用者向けの例，8c の probe）

出典：この文書の上の 6 節（8b-3，8b-4，#122 S4，#74 S3，利用者向けの例，8c の probe）と「2026-11-27 と 2026-11-30 の手順」の共通の節，`plan/phase8/53-capture-in-memory.md` の Q53，`replay_probe/README.md`（`work/8c`）．**この節で新しく書いた block は「組み立て」で，実機で一度も流していない**．書いていないことは未確認．

- **1 日目 12-07**：#74（受信 → 送信），8b の D2・2 台の受信・N = 2 の connect，S4 の測り直し 2 つ，受信 start lead の 2 つ（200 MS/s と H4），#122 S4，Q53，例の 5 本．build は `<N74>`（`work/n74` の先頭．#74 S1〜S5，例，この節の道具が入った commit．orchestrator が前日に決め，`git rev-parse` を conditions.json に）．T0 だけ `bench/n74-t0`（`origin/main` `bcc6e13c` に `n74smoke.rs` と二つの関数を写した local の branch．push しない．worktree `~/local_work/Ez-SDRv4-bench-t0`，cargo volume は `ezsdr-v4-bench-t0`）．
- **2 日目 12-08**：8c の probe B1〜B10 と kill．binary は `work/8c` の `c3e02518` で build した `~/.cache/ezsdr-bench/2026-12-05-8c-probe/replay_probe`（当日の `L` に写す）．
- **Phase 10 段 B の P10-B10**（1 日目の (8)．owner 2026-12-05 に追加．8c の probe の B10 とは別物）：Phase 5 の responder が #1 の loopback で PING に PONG を返す．build は `work/p10` の `1915b8b9`（段 B の終わり．local の commit で push しない．着地は rebase の後なので commit は変わるが，試験と responder の中身は同じ）．tree `~/local_work/Ez-SDRv4-bench-p10`（detached），cargo volume `ezsdr-v4-bench-p10`．項目の意味と判定は段 B の記録（着地のとき `plan/phase10/reviews/b-bench.md`）．
- **落とすもの**：D2 の `internal`/`internal` の縁の確認（8b-4a O-m2）は試験に variant が無い（`hw_time_set_one_device_with_an_external_pps` は `external`/`external` と `internal`/`external` だけ）ので流さない（orchestrator）．KL-15 の「H4 で要る lead」は S9 に lead の knob が無いので `hw_s5_rx_start_lead` の rung で測る（orchestrator）．

### 前日の準備（送信なし・装置に触れない．orchestrator）

```sh
# <N74> の bench checkout（detached，git status が空）．timestamp を新しくしてから build（AGENTS §7）
cd ~/local_work/Ez-SDRv4-bench && git fetch -q ~/local_work/Ez-SDRv4 work/n74 && git checkout -q --detach <N74> && git status --short
find . -path ./.git -prune -o -type f -exec touch {} +
B() { docker run --rm --user "$(id -u):$(id -g)" --tmpfs /tmp:rw,size=4g -v "$PWD:/work" -v "$1":/cargo-target -w /work -e CARGO_HOME=/cargo-target/.cargo-home ezsdr-v4-dev:uhd4.10 "${@:2}"; }
B ezsdr-v4-cargo-target cargo test -q --release -p ezsdr-radio-uhd --features uhd --test hardware --no-run
B ezsdr-v4-cargo-target cargo build -q --release -p ezsdr-server --features uhd          # /cargo-target/release/ezsdr-server（server-in-image.sh が使う）
# P10-B10 の build（別の tree，別の volume．work/p10 の 1915b8b9 を detached で）
[[ -e ~/local_work/Ez-SDRv4-bench-p10 ]] || git -C ~/local_work/Ez-SDRv4 worktree add -q --detach ~/local_work/Ez-SDRv4-bench-p10 1915b8b9
cd ~/local_work/Ez-SDRv4-bench-p10 && git checkout -q --detach 1915b8b9 && git status --short && find . -path ./.git -prune -o -type f -exec touch {} +
B ezsdr-v4-bench-p10 cargo test -q --release -p ezsdr-acceptance --features uhd --test hardware_reactor --no-run
# T0 の build（別の tree，別の volume）
cd ~/local_work/Ez-SDRv4-bench-t0 && B ezsdr-v4-bench-t0 cargo test -q --release -p ezsdr-radio-uhd --features uhd --test hardware --no-run
# C の tool（sync_check は <N74> で）．binary は tree の外
cd ~/local_work/Ez-SDRv4-bench; S=$PWD/plan/phase8/tools/sync_check; L=~/.cache/ezsdr-bench/2026-12-07-8b; mkdir -p "$L"
docker run --rm --user "$(id -u):$(id -g)" -v "$S:/src:ro" -v "$L:/out" ezsdr-v4-dev:uhd4.10 \
  cc -std=c11 -Wall -Wextra -Werror -O2 /src/sync_check.c -I/usr/local/include -L/usr/local/lib -Wl,-rpath,/usr/local/lib -luhd -lpthread -lm -o /out/sync_check
docker run --rm --user "$(id -u):$(id -g)" -v "$L:/out" ezsdr-v4-dev:uhd4.10 /out/sync_check selftest       # selftest ok
P=~/.cache/ezsdr-bench/2026-12-08-8c; mkdir -p "$P"; cp ~/.cache/ezsdr-bench/2026-12-05-8c-probe/replay_probe "$P/"
docker run --rm --user "$(id -u):$(id -g)" -v "$P:/out" ezsdr-v4-dev:uhd4.10 /out/replay_probe selftest   # selftest ok
# Python：host の venv（3.14，numpy）．PNG を残すなら matplotlib を venv に足す（tree の外）
~/.cache/ezsdr-venv/bin/python -m pip install -q matplotlib
```

### 共通（両日）

装置・NIC・RF 安全・電源 cycle の規則・host の負荷は「2026-11-27 と 2026-11-30 の手順」の「共通」のとおり（#1 = 347D545 OBX，`addr=192.168.40.36`，`enp1s0f1np1`；#2 = 347D541 UBX slot A，`addr=192.168.47.37`，`enp1s0f0np0`）．**送信する step の前に毎回，owner が減衰器（≥ 30 dB）が loopback に入っていることを確かめる**．`loadcheck`，`board1`，`board2`，`h4run`，load の記録はそこの定義をそのまま使う．`hw` は次の定義に替える（`EZSDR_UHD_ARGS1`，`EZSDR_UHD_TOPOLOGY`，`EZSDR_N74_*` を足し，tree と volume を選べるようにした）．

```sh
cd ~/local_work/Ez-SDRv4-bench; DAY=$(date +%F); D=~/.cache/ezsdr-bench/$DAY; mkdir -p "$D"; export D
HWTREE=~/local_work/Ez-SDRv4-bench HWVOL=ezsdr-v4-cargo-target          # T0 だけ HWTREE=~/local_work/Ez-SDRv4-bench-t0 HWVOL=ezsdr-v4-bench-t0
hw() { # 組み立て：11-27 の hw に env と tree・volume の選択を足した
  local log="$D/$1.$BOARD${LOADTAG:-}.log" status=0 n=1
  while [[ -e $log ]]; do n=$((n + 1)); log="$D/$1.$BOARD${LOADTAG:-}.$n.log"; done
  docker run --rm --network=host --cap-add=SYS_NICE --ulimit rtprio=99 --user "$(id -u):$(id -g)" --tmpfs /tmp:rw,size=${EZSDR_BENCH_TMPFS:-4g} \
    -v "$HWTREE:/work" -v "$HWVOL:/cargo-target" -w /work -e CARGO_HOME=/cargo-target/.cargo-home \
    $(env | sed -n 's/^\(EZSDR_[A-Z0-9_]*\)=.*/-e \1/p') \
    ezsdr-v4-dev:uhd4.10 cargo test -q --release -p ezsdr-radio-uhd --features uhd --test hardware "$1" -- --exact --ignored --nocapture --test-threads=1 >"$log" 2>&1 || status=$?
  grep -h 'VERDICT\|test result\|panicked\|EZSDR-INFRA' "$log"
  ((status == 0)) && [[ $(grep -c '^test result:' "$log") == 1 ]] && grep -q '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$log"
}
# Python の client は host で，server は image の中で（plan/phase8/tools/server-in-image.sh）
export EZSDR_BENCH_DIR=$D/py; mkdir -p "$EZSDR_BENCH_DIR/capture"
export EZSDR_SERVER=~/local_work/Ez-SDRv4-bench/plan/phase8/tools/server-in-image.sh PYTHONDONTWRITEBYTECODE=1 PYTHONPATH=~/local_work/Ez-SDRv4-bench/python
PY=~/.cache/ezsdr-venv/bin/python
prof() { # $1 = 名前，残り = bench_profile.py の引数．EZSDR_PROFILE を置く
  $PY ~/local_work/Ez-SDRv4-bench/plan/phase8/tools/bench_profile.py --dir "$EZSDR_BENCH_DIR/capture" "${@:2}" >"$EZSDR_BENCH_DIR/$1.json" && export EZSDR_PROFILE=$EZSDR_BENCH_DIR/$1.json; }
pyrun() { (cd "$EZSDR_BENCH_DIR" && $PY "$@") 2>&1 | tee -a "$D/py.$(basename "$1" .py).log"; }    # cwd が server の作業 directory と同じ
```

- `hw` は `EZSDR_` で始まる環境変数をすべて container に渡す（`EZSDR_UHD_ARGS` を step ごとに export し直す．前の step の `EZSDR_S4_*` などは `unset` してから次へ）．
- `server-in-image.sh` は `$EZSDR_BENCH_DIR` を同じ path で mount する．profile，runs，keep の capture はその下に置く．

## 1 日目 12-07（`<N74>`）

状態：#1 OBX slot A，#2 UBX slot A（slot B は両方とも空），各盤の TX/RX → att（≥ 30 dB）→ 同じ盤の RX2．10 MHz・PPS は **#2 → #1 の直結**（12-02 の E-2 のまま．`A1`＝#2 が源）．OctoClock-G は (2) で使う．

| # | 項目 | TX | 配線の変更 | 見積り（分） |
|---|---|---|---|---|
| 0 | 開始の確認：host，probe 2 台，`sync_check probe` | なし | なし | 20 |
| 1 | 8b（直結）：S3 ×10 → D2 ×10 → `hw_bundle_receive_two_devices` chain ×10 → N = 2 の server connect | なし | なし | 45 |
| 2 | 8b（分配）：OctoClock-G から両台へ付け替え，`hw_bundle_receive_two_devices` distributor ×10 | なし | **あり（10 MHz・PPS）** | 25 |
| 3 | #1 受信のみ：S4 の 65 536 block，S4 の小さな `recv_buff_size`，受信 start lead の 200 MS/s（H0）と H4 | なし | なし | 105 |
| 4 | #74 R：`hw_n74_s3_sc16_receive_grid`（2 台），`hw_n74_s2_both_views`（#1） | なし | なし | 20 |
| 5 | Python 受信のみ（#1）：#122 S4 の 3 項，`gaps.py`，Q53 | なし | なし | 75 |
| | **owner が両盤の減衰器を確かめる** | | | |
| 6 | #74 T0 → T1 → B6（#1，次に #2） | あり | なし | 60 |
| 7 | 例の送信 3 本（#1）：`timed_loopback.py`，`simulation_then_hardware.py`，`ofdm_ber.py` | あり | なし | 25 |
| 8 | P10-B10（#1）：responder の PING → PONG，turnaround 20・10・14・50 ms × 10 | あり | なし | 25 |

合計 400 分（6.7 時間）．押したら落とす順：① (5) の Q53 を 100 MS/s だけ，② (3) の H4 の lead を rate 100 MS/s だけ，③ (8) を 20 ms だけ，④ (2) の distributor を 5 回．

### (0) 開始の確認（送信なし，約 20 分）

11-27 の (0) の block から `h3` の 2 行を除いて流す（`L=~/.cache/ezsdr-bench/2026-12-07-8b; A1=addr=192.168.47.37; A2=addr=192.168.40.36`）．確認：serial，FPGA 39.3，slot A の board，`ref_locked`（#2 が源，#1 が #2 の 10 MHz に lock）．

### (1) 8b：直結（送信なし，約 45 分）

```sh
loadcheck
for i in $(seq 10); do sc separate --run $i "$A1" "$A2"; done | tee "$L/s3.log"; sv "$L/s3.log"          # D2 の前提（8b-3 の節）．PASS が 10 でなければ D2 の FAIL は手順の不具合に数えない
export EZSDR_UHD_ARGS=$A1 EZSDR_UHD_ARGS1=$A2 BOARD=pair
for i in $(seq 10); do hw hw_time_set_one_device_with_an_external_pps; done                             # D2 ×10
export EZSDR_UHD_TOPOLOGY=chain; for i in $(seq 10); do hw hw_bundle_receive_two_devices; done              # 8b-4 chain ×10
grep -h '^D2 \|VERDICT d2' "$D"/hw_time_set_one_device_with_an_external_pps.pair*.log | tee "$L/d2.txt"
grep -h '^BUNDLE \|VERDICT bundle' "$D"/hw_bundle_receive_two_devices.pair*.log | tee "$L/bundle-chain.txt"
# N = 2 の server の connect（組み立て）：connect と close だけ．find の文字列も残す
for A in "$A1" "$A2"; do docker run --rm --network=host ezsdr-v4-dev:uhd4.10 uhd_find_devices --args "$A"; done | tee "$L/find-n2.txt"
prof n2 --device "$A1:ubx" --device "$A2:obx"
pyrun -c 'import ezsdr, json; s = ezsdr.connect(); s.close(); print(json.dumps(s.manifest["device"] if "device" in (s.manifest or {}) else s.manifest, indent=1))'
unset EZSDR_UHD_ARGS1 EZSDR_UHD_TOPOLOGY EZSDR_PROFILE
```

- 判定と数え方は「8b-3 の実機の試験」「8b-4 の実機の試験」の節．INCONCLUSIVE は数えずに繰り返す．N = 2 の connect は Manifest の `device` 行（serial，subdev_spec，sources，rates_checked，time_check）が 2 台分あり，serial が find の出力と一致すること．**Manifest の key の名前は未確認**（上の 1 行は `device` を探し，無ければ Manifest 全体を出す）．
- 負の対照（PPS を抜く）は 12-02 の D1 で済んだので流さない．

### (2) 8b：分配（送信なし，約 25 分）

owner が 10 MHz・PPS を OctoClock-G から両台へ付け替える（12-02 の E-1 と同じ 50 cm の SMA）．`sc probe` で両台の `ref_locked=1` を見てから：

```sh
export EZSDR_UHD_ARGS=$A1 EZSDR_UHD_ARGS1=$A2 EZSDR_UHD_TOPOLOGY=distributor BOARD=pair
for i in $(seq 10); do hw hw_bundle_receive_two_devices; done
grep -h '^BUNDLE \|VERDICT bundle' "$D"/hw_bundle_receive_two_devices.pair*.log | tail -n +1 > "$L/bundle-all.txt"
unset EZSDR_UHD_ARGS1 EZSDR_UHD_TOPOLOGY
```

以後の日の終わりまで OctoClock のままでよい（単独の step は `internal`）．

### (3) #1 受信のみ：S4 と受信 start lead（送信なし，約 105 分）

```sh
board1; loadcheck
EZSDR_S4_BLOCK_LEN=65536 hw hw_s4_overflow_gap                                                         # (i) 約 40 分．全 cell が走る．読むのは 1 MS/s の cell
EZSDR_UHD_ARGS=addr=192.168.40.36,recv_buff_size=4000000 EZSDR_S4_TRIALS=10 BOARD=36rb hw hw_s4_overflow_gap   # (ii) 約 25 分
EZSDR_MEASURE_RX_START_RATES_HZ=200000000 hw hw_s5_rx_start_lead                                        # 200 MS/s，H0．rung 3/4/5/7.5/10 ms
EZSDR_MEASURE_RX_START_LEADS_NS=10000000,15000000,20000000,30000000,50000000 H4_SECS=3600 h4run hw_s5_rx_start_lead   # H4．10・100 MS/s
grep -h 'S4 decision\|S4 stop\|S5 decision\|S5 .* stage \|EZSDR-INFRA' "$D"/hw_s4_overflow_gap.36*.log "$D"/hw_s5_rx_start_lead.36*.log
```

- (i)：overflow_restart の着地（RM-17 = G + w）の後の tool で，再開の instant から測る．1 MS/s の cell の中央値と最大を KL-15 に置く（12-02 の 157.8 ms は測り方が違うので比べない）．bound G + w を超えた trial は owner へ．
- (ii)：`recv_buff_size` 4 MB（10 GbE の既定は約 25 MB．値は orchestrator が決めた．UHD がこの args を受けて socket を小さくするかは INFERRED：log の先頭の `n47 buffer` 行と UHD の警告を残す）．問い：遅れた overflow の読みが起きるか，起きたとき再開が G + w に収まるか．
- 200 MS/s：rung ごとの成功率．10 ms の rung が 100 % なら `rx_start_lead_ns` の 200 MS/s は VERIFIED に．
- H4：rung ごとの成功率（10 ms で 12-02 の S9 と同じく遅れるか，どの rung で 100 % になるか）．値を変えるかは owner（KL-15）．`H4 helper ended early` の run は数えない．

### (4) #74 R：sc16 の受信（送信なし，約 20 分）

「#74 S3 の実機の試験」の 1 のとおり．`EZSDR_UHD_ARGS=addr=192.168.40.36 EZSDR_UHD_ARGS1=addr=192.168.47.37 BOARD=pair hw hw_n74_s3_sc16_receive_grid`，続けて `board1; hw hw_n74_s2_both_views`．FAIL なら (6) に進まずに orchestrator へ．

### (5) Python 受信のみ（#1，送信なし，約 75 分）

```sh
board1; prof x1 --device addr=192.168.40.36:obx
EZSDR_RATE=100e6 pyrun ~/local_work/Ez-SDRv4-bench/python/examples/gaps.py                    # gap が出なければ EZSDR_RATE=200e6 でもう一度
time pyrun ~/local_work/Ez-SDRv4-bench/python/examples/sweep.py                             # #122 S4：3 回の ezsdr.run．各 run の open・run・close の時間は各 Run の Manifest の時刻から（bench の後に読む）
unset EZSDR_PROFILE; pyrun ~/local_work/Ez-SDRv4-bench/python/examples/sweep.py; export EZSDR_PROFILE=$EZSDR_BENCH_DIR/x1.json   # 同じ Spec を Mock で（spec.hash を比べる）
pyrun ~/local_work/Ez-SDRv4-bench/plan/phase8/tools/q53_capture_churn.py                         # Q53：200・100 MS/s × a・b × 10 回 × 60 s，約 45 分
```

- #122 S4 の 3 項（各 run の open・run・close の時間，KL-1 のロック失敗，`spec.hash` と capture の始まり；Session が装置を持っているときの `ezsdr.run` の拒否；結果を開いたままの次の run）は「#122 S4 の実機の試験」の節．2 と 3 は `ezsdr.connect()` と `ezsdr.run` を 1 本の script で組む（組み立て．当日 orchestrator が `$EZSDR_BENCH_DIR` に置く）．
- Q53 の判定は script の `VERDICT q53`（b の link drop が a を超えない．a が 0 なら b も 0）．`evictions=unknown` は server が数えを client に出さないため．

### (6) #74 T0 → T1 → B6（送信あり，約 60 分）

**ここで止めて，owner が #1 と #2 の減衰器（≥ 30 dB）が loopback に入っていることを確かめる．**「#74 S3 の実機の試験」の 3〜5 を #1 で，次に #2 で．T0 だけ `HWTREE=~/local_work/Ez-SDRv4-bench-t0 HWVOL=ezsdr-v4-bench-t0`，T1 と B6 は既定に戻す．

```sh
board1; export EZSDR_N74_ATTENUATOR_CONFIRMED=1 EZSDR_N74_TRIALS=10
HWTREE=~/local_work/Ez-SDRv4-bench-t0 HWVOL=ezsdr-v4-bench-t0 EZSDR_N74_MODE=reference EZSDR_N74_LABEL=pre-s3 hw hw_n74_s3_tx_loopback_level
REF=$(grep -ho 'rms_db=[-0-9.]*' "$D"/hw_n74_s3_tx_loopback_level.$BOARD.log | cut -d= -f2 | paste -sd,); echo "$REF"
EZSDR_N74_MODE=s3 EZSDR_N74_LABEL=s3 EZSDR_N74_REF_DB=$REF hw hw_n74_s3_tx_loopback_level
hw hw_b6_txrx_and_repeat
unset EZSDR_N74_ATTENUATOR_CONFIRMED EZSDR_N74_TRIALS          # #2 は board2 で同じ 4 行
```

`rms_db=` は `N74 LEVEL` の行（`hardware.rs` の `hw_n74_s3_tx_loopback_level`，`{:.4}`）．T1 が PASS，B6 が PASS で #74 の着地の条件（D8）がそろう．

### (7) 例の送信 3 本（#1，送信あり，約 25 分）

「利用者向けの例の実機の試験」の 3．`EZSDR_TX_GAINS` と profile の `--max-tx-gain-db` は owner がその場で決める（profile の既定は 0 dB で，それより大きい gain は RF の envelope で拒まれる）．

```sh
prof x1 --device addr=192.168.40.36:obx --max-tx-gain-db <owner>
pyrun ~/local_work/Ez-SDRv4-bench/python/examples/timed_loopback.py
EZSDR_TX_GAINS=<owner> pyrun ~/local_work/Ez-SDRv4-bench/python/examples/simulation_then_hardware.py
EZSDR_TX_GAINS=<owner> pyrun ~/local_work/Ez-SDRv4-bench/python/examples/ofdm_ber.py
```

### (8) P10-B10（#1，送信あり，約 25 分）

減衰器は (6) で確かめたまま（配線を変えていなければ）．試験は `EZSDR_B10_ATTENUATOR_CONFIRMED=1` と `EZSDR_B10_ATTENUATION_DB` が無いと流れない．#1 の att の値（dB）は owner がその場で言う．1 GHz，1 MS/s，TX gain 0 dB，PING 振幅 0.7．`hw` は名前の決まった test file しか流さないので，B10 は `hwb10` で（`hw` と同じく cargo の status を返す）．

```sh
board1; export EZSDR_B10_ATTENUATOR_CONFIRMED=1 EZSDR_B10_ATTENUATION_DB=<owner>
hwb10() { # $1 = turnaround（µs）．組み立て
  local log="$D/p10b10.$BOARD.$1.log" status=0 n=1
  while [[ -e $log ]]; do n=$((n + 1)); log="$D/p10b10.$BOARD.$1.$n.log"; done
  docker run --rm --network=host --cap-add=SYS_NICE --ulimit rtprio=99 --user "$(id -u):$(id -g)" --tmpfs /tmp:rw,size=4g \
    -v ~/local_work/Ez-SDRv4-bench-p10:/work -v ezsdr-v4-bench-p10:/cargo-target -w /work -e CARGO_HOME=/cargo-target/.cargo-home \
    -e EZSDR_UHD_ARGS -e EZSDR_B10_ATTENUATOR_CONFIRMED -e EZSDR_B10_ATTENUATION_DB -e EZSDR_B10_TURNAROUND_US="$1" -e EZSDR_B10_TRIALS=10 \
    ezsdr-v4-dev:uhd4.10 cargo test -q --release -p ezsdr-acceptance --features uhd --test hardware_reactor uhd_b10_the_responder_answers_a_ping_on_the_loopback -- --exact --ignored --nocapture --test-threads=1 >"$log" 2>&1 || status=$?
  grep -h 'B10 \|test result\|panicked\|INCONCLUSIVE' "$log"
  ((status == 0)) && [[ $(grep -c '^test result:' "$log") == 1 ]] && grep -q '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$log"
}
hwb10 20000; hwb10 10000; hwb10 14000; hwb10 50000
unset EZSDR_B10_ATTENUATOR_CONFIRMED EZSDR_B10_ATTENUATION_DB
```

- 20 ms（既定）は全 trial が on time，PONG の energy が target＋測った loopback の遅れから 4 sample 以内，`LATE_COMMAND`・`TIME_ERROR`・`START_LEAD_SHORT`・`PROCESSOR_DEADLINE_MISS` なしで PASS．10・14・50 ms は Run が終わり capture が読めれば通り，`booking=on_time|moved` と時刻の誤差を記録する（境目は結果で，assert しない）．
- `INCONCLUSIVE` は PASS でも FAIL でもない（PING か PONG が雑音と区別できない）．gate を緩めず，測った雑音と電力をそのまま報告する．
- 記録：`bench/2026-12-07-p10-b10/`（conditions.json に `1915b8b9`，#1，att，配線，10 MHz の源．results/ は `B10 trial=` の行から script で）．生の log は 1 日目の release に入れる．`REACTION_BOUND_NS`（10 ms）と `PONG_TOLERANCE_SAMPLES`（4）はこの結果で見直す（1 MS/s だけの値）．

### 流した後（1 日目）

load の記録を止め（`kill "$(cat "$D/load.pid")"`），`bench/2026-12-07-n74-8b/`（conditions.json，results/，README.md，raw.txt）を「記録の流し方」と 11-27 の「流した後」のとおりに．生の log は `k3komatsu/Ez-SDRv4-bench-raw` の release `2026-12-07-n74-8b`．

## 2 日目 12-08（8c の probe）

状態の始め：1 日目の終わりのまま（#1 OBX slot A，#2 UBX slot A，各盤の loopback に att）．`rp` は README の定義で `L=$P`（`~/.cache/ezsdr-bench/2026-12-08-8c`）．各 command の出力は `| tee -a "$P/<item>.log"`．

| # | 項目 | TX | 配線の変更 | 見積り（分） |
|---|---|---|---|---|
| 0 | 開始の確認，B1（`info` 2 台） | なし | なし | 15 |
| 1 | B2（upload：#1 で 1 port，2 port，2 port 同時；#2 で 1 port），B9 connect のみ（4 通り × 1 台・2 台の文字列），B10（replay・host，marker なし），B8 の基準 | なし | なし | 90 |
| | **owner が #1 の減衰器を確かめる** | | | |
| 2 | #1：B9 play，B5，B7（late，stop-before-at，policy），B10 marker，B6（連続と lease），B8 play・upload，B2 の port 1（port 0 の再生中） | あり | なし | 80 |
| 3 | #1：B3 の短い掃引（長さ 2，64，510，4096，full × 連続・lease，30 s × 3），lease の深さ（2〜5，`--lease-s 1` と `0.1`） | あり | なし | 90 |
| 4 | kill と cable 抜き：#1 の TX/RX → att → splitter → #1 RX2 と #2 UBX RX2（11-09 の ssh 切断の配線），`play-forever` → `docker kill --signal=KILL`，`monitor` を #2 で，`reopen-check`；cable 抜きも同じ | あり | **あり（RF）** | 30 |
| 5 | #1：B3 の長い run（300 s × 10，連続と lease は短い掃引で決めた長さで） | あり | 戻す | 60 |
| 6 | 盤の移動：UBX を #2 slot A → #1 slot B，slot B の loopback と att（owner）．#1：B7 two-port-lead，B10 `--ports 2`，B4 の短い掃引，B4 の長い run（300 s × 10） | あり | **あり（全面）** | 90 |

合計 455 分（7.6 時間）．押したら落とす順：① (6) の B4 の長い run を 3 回，② (3) の lease の深さを 2 と 3 だけ，③ (5) を 5 回．#2 の B3 の長い run は時間が残ったときだけ．

- **送信する command には毎回 `--attenuator-confirmed`**．付ける前に owner がその盤の減衰器を確かめる（(2)，(4) の配線の後，(6) の slot B）．
- `--tx-gain 0`，`--amp 0.5` 以下，`--freq 1e9`．`--burst-policy-poke --i-know-the-register`（B7 policy）は owner に一言ことわってから．
- 止める：`NOFREE`（exit 4）や `SIGNAL_TIMEOUT`（exit 3）が出たら，その盤の電源を切って入れ直し，`reopen-check` で再生が止まっていることを見てから続ける．
- lease の深さと U の値は bench の後に owner と決める（8c の設計の D5 と B2）．

### 流した後（2 日目）

`bench/2026-12-08-8c-probe/`（conditions.json に probe の commit `c3e02518` と binary の sha256）．README の Rows の形から results/ を script で作る（組み立て：変換の script は bench の後に作る）．

## 3 日目 12-08（#141 の測り直し，8c の probe の残り 4 と 6）

build：`main` `651f7dbf`（#141 の段階 1・2）を `~/local_work/Ez-SDRv4-bench` に detached で．`hw`，`prof`，`pyrun`，`board1`，`loadcheck` は「共通（両日）」の定義．8c の (4)・(6) は 2 日目の `~/.cache/ezsdr-bench/2026-12-08-8c-b/`（`env.sh`，`step04-kill.sh`，`step06.sh`，`replay_probe` は 79aac430）．状態の始め：12-07 の終わりのまま（#1 OBX slot A，#2 UBX slot A，各盤の loopback に att）．

| # | 項目 | TX | 配線の変更 | 見積り（分） |
|---|---|---|---|---|
| 0 | 開始の確認：host の負荷，probe 2 台 | なし | なし | 10 |
| 1 | #141：`hw_n74_s3_sc16_receive_grid`（#1，#2），`hw_n74_s2_both_views` ×4（#1），Q53 の 200 MS/s だけ（a・b × 10 回 × 60 s） | なし | なし | 45 |
| | **owner が #1 の減衰器を確かめる** | | | |
| 2 | 8c (4)：kill と cable 抜き（2 日目の表の 4） | あり | **あり（RF）** | 30 |
| 3 | 8c (6)：盤の移動（2 日目の表の 6）．**slot B の減衰器を owner が確かめる** | あり | **あり（全面）** | 90 |

```sh
board1; loadcheck
EZSDR_UHD_ARGS1=addr=192.168.47.37 BOARD=pair hw hw_n74_s3_sc16_receive_grid      # 2 台が要る（1 台だと開く前に panic）
for i in 1 2 3 4; do hw hw_n74_s2_both_views; done
prof x1 --device addr=192.168.40.36:obx
pyrun ~/local_work/Ez-SDRv4-bench/plan/phase8/tools/q53_capture_churn.py --rates 200e6      # 約 25 分
```

- 読み方（bench の前に決める．値の採否は owner）：12-07 の Q53 の 200 MS/s は capture の区間の中で 3.57 %（a）と 3.57 %（b）を落とした（`link_dropped_samples` を区間 `captures × n + link_dropped_samples` で割る．n = 0.4 C / 4 B = 107 374 182）．段階 1 の後の 1 block の仕事は sc16 で約 4 µs（INFERRED，持ち時間 10 µs）なので，予想は a・b とも区間の中の落ちが 0．S2 は cf32 と sc16 の二つの capture の区間が重なること（12-07 は重ならなかった）．二つで約 11.6 µs／block（INFERRED）なので落ちは残りうるが，両方に分かれる．
- S3 grid の 200 MS/s の cell は 12-07 に 282 と 204 の gap（#1・#2）．その数を比べる．

### 流した後（3 日目）

`bench/2026-12-08-n141/`（#141，release `2026-12-08-n141`）と `bench/2026-12-08-8c-b/`（8c の (4)・(6)，release `2026-12-08-8c-b`）．cable 抜きで抜いたのはホストの `enp1s0f1np1` と #1 の 10 GbE（`step04-cable.sh`：リンクの状態を 10 ms ごとに記録）．終わりの状態：#1 は slot A に OBX，slot B に UBX（#2 から移した），各 slot の loopback に 30 dB．#2 は盤なし．

## 次の bench（8c-2a の smoke，P10-B10 の再実行，TX2）

build：`main` `0399eef7`（8c-2a の着地）を `~/local_work/Ez-SDRv4-bench` に detached で（「前日の準備」の形：`git checkout --detach`，`touch`，`--no-run` で温める）．`hw`，`board1`，`board2`，`loadcheck` は 12-07 の「共通（両日）」の定義．状態の始め：12-08 の終わりのまま（#1 slot A OBX，slot B UBX 32BC76F，各 slot の TX/RX → 30 dB → RX2．#2 は盤なし．10 MHz・PPS は #2 → #1 の直結）．2 台とも 10 GbE（owner，2026-12-10）．**att の確認は配線ごと**（owner，2026-12-10）：配線を変えない間は一度の確認で続け，配線を変えたら・日が変わったら確かめ直す．

| # | 項目 | TX | 配線の変更 | 見積り（分） |
|---|---|---|---|---|
| 0 | 開始の確認：host の負荷，両台の電源と `uhd_usrp_probe` | なし | なし | 15 |
| 1 | 8c-2a の smoke（#1）：`hw_8c_replay_*` の 5 本 | なし | なし | 10 |
| | **owner が #1 の減衰器を確かめる** | | | |
| 2 | P10-B10（#1，main で再実行）：turnaround 20・10・14・50 ms × 10 | あり | なし | 25 |
| 3 | 盤の移動：両台の電源を切り，UBX を #1 slot B → #2 slot A．probe で #1 A = OBX，#1 B = 空，#2 A = UBX．8c-2a の smoke を #2 でも | なし | **あり（全面）** | 25 |
| 4 | TX2 の RF 配線（下の図）．部品の型番・長さを記録．**owner が確かめる** | — | **あり（RF）** | 15 |
| 5 | TX2 分配（OctoClock-G）：基準 5＋5，枝の測定（付け替え → 確認 → 5 → 戻す → 確認），判定 1 MS/s × 10・100 MS/s × 10 | あり | 10 MHz・PPS と枝 | 45 |
| 6 | TX2 直結（#2 → #1）：基準 5＋5，判定 1 MS/s × 10・100 MS/s × 10 | あり | 10 MHz・PPS | 25 |

合計 約 160 分．押したら落とす順：① (2) を 20 ms だけ，② (6)．leak の対照（設計 §3 の 4）は入れない（U_leak は INFERRED の 0.3 tick．owner が望めば (5) の後に 8 分）．

```sh
cd ~/local_work/Ez-SDRv4-bench; DAY=$(date +%F); D=~/.cache/ezsdr-bench/$DAY; mkdir -p "$D"; export D
HWTREE=~/local_work/Ez-SDRv4-bench HWVOL=ezsdr-v4-cargo-target
# (1) smoke（送信なし）
board1; loadcheck
for t in hw_8c_replay_open_info hw_8c_replay_info_matches_the_vocabulary hw_8c_replay_open_stop hw_8c_replay_connect hw_8c_replay_free; do hw $t; done
```

- (1) の読み方：open_info は block の register（memory，word，port 数），open_stop は open の STOP の後に空いている port が黙っていること（100 回の poll），connect は各 port が自分の slot の radio に届くこと（`replay_routes`），free は落とした装置が native の handle を残さず block がまた開くこと．どれかが FAIL なら 8c-2b の前に止めて調べる．

```sh
# (2) P10-B10（#1 の OBX slot A の loopback．att の値は owner がその場で言う）
board1; export EZSDR_B10_ATTENUATOR_CONFIRMED=1 EZSDR_B10_ATTENUATION_DB=<owner>
hwb10() { # 12-07 の (8) の hwb10 を main の tree と volume に
  local log="$D/p10b10.$BOARD.$1.log" status=0 n=1
  while [[ -e $log ]]; do n=$((n + 1)); log="$D/p10b10.$BOARD.$1.$n.log"; done
  docker run --rm --network=host --cap-add=SYS_NICE --ulimit rtprio=99 --user "$(id -u):$(id -g)" --tmpfs /tmp:rw,size=4g \
    -v "$HWTREE:/work" -v "$HWVOL:/cargo-target" -w /work -e CARGO_HOME=/cargo-target/.cargo-home \
    -e EZSDR_UHD_ARGS -e EZSDR_B10_ATTENUATOR_CONFIRMED -e EZSDR_B10_ATTENUATION_DB -e EZSDR_B10_TURNAROUND_US="$1" -e EZSDR_B10_TRIALS=10 \
    ezsdr-v4-dev:uhd4.10 cargo test -q --release -p ezsdr-acceptance --features uhd --test hardware_reactor uhd_b10_the_responder_answers_a_ping_on_the_loopback -- --exact --ignored --nocapture --test-threads=1 >"$log" 2>&1 || status=$?
  grep -h 'B10 \|test result\|panicked\|INCONCLUSIVE' "$log"
  ((status == 0)) && [[ $(grep -c '^test result:' "$log") == 1 ]] && grep -q '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$log"
}
hwb10 20000; hwb10 10000; hwb10 14000; hwb10 50000
unset EZSDR_B10_ATTENUATOR_CONFIRMED EZSDR_B10_ATTENUATION_DB
```

- (2) の読み方は 12-07 の (8) と同じ．Phase 10 の出口の項 4（`plan/phase10/reviews/g-exit-audit.md` の A2）はこの結果で閉じる．記録は `bench/<DAY>-p10-b10/` と `plan/phase10/reviews/b-bench.md`．

**(3) 盤の移動の後**：`board2; for t in hw_8c_replay_open_info hw_8c_replay_connect; do hw $t; done`（#2 の slot A だけ）．

**(4) TX2 の配線**（設計 [tx2-design §2](../phase8b/reviews/tx2-design.md)）：

```
#2 UBX slot A TX/RX ─ a ─[30 dB]─ a' ─► combiner in 1 ┐   （combiner = 12-02 の splitter を逆向きに）
#1 OBX slot A TX/RX ─ b ─[30 dB]─ b' ─► combiner in 2 ┤
                         combiner out ─ c ─[20 dB]─► #2 slot A RX2 だけ
#1 RX2 は開放，#1 slot B は空，アンテナはどこにも付けない
```

枝 a＋a′ と b＋b′ は同じ種類・同じ長さの cable．各部品の型番，cable の長さ，どちらの装置がどちらの枝かを記録する．

```sh
# (5)(6) TX2．device 0 = #2（受信と code A），device 1 = #1（code B）
export EZSDR_UHD_ARGS=addr=192.168.47.37 EZSDR_UHD_ARGS1=addr=192.168.40.36 BOARD=tx2 EZSDR_TX2_ATTENUATOR_CONFIRMED=1
export EZSDR_UHD_TOPOLOGY=distributor          # (6) では chain（#2 の REF・PPS OUT → #1 の IN）
for r in 1e6 100e6; do for i in 1 2 3 4 5; do EZSDR_TX2_RATE=$r hw hw_bundle_transmit_reference_loop; done; done
# 枝の測定（(5) だけ，100 MS/s × 5）：cable b の装置側を #1 TX/RX → #2 TX/RX に付け替え，cable a の空いた端を終端．owner が確かめてから
for i in 1 2 3 4 5; do EZSDR_TX2_RATE=100e6 hw hw_bundle_transmit_reference_loop; done
# 配線を戻して owner が確かめる．ref_A，h_A，branch，U_cal は orchestrator が TX2REF の行から計算して渡す（設計 §3 の 5）
for r in 1e6 100e6; do for i in $(seq 10); do EZSDR_TX2_RATE=$r EZSDR_TX2_REF_A=<> EZSDR_TX2_REF_SPREAD=<> EZSDR_TX2_BRANCH=<> EZSDR_TX2_U_CAL=<> hw hw_bundle_aligned_transmit_two_devices; done; done
unset EZSDR_TX2_ATTENUATOR_CONFIRMED EZSDR_UHD_ARGS1 EZSDR_UHD_TOPOLOGY
```

- TX2 は送信の前に両台の front end を読み，#1 A = OBX，#2 A = UBX でなければ INCONCLUSIVE で何も送らない．`VERDICT tx2 PASS|FAIL|INCONCLUSIVE` の読み方は設計 §4．最初の基準の測定で A の peak が雑音の相関の水準から 30 dB 未満なら，その topology の RX gain を上げるかを owner に聞く（`EZSDR_TX2_RX_GAIN_DB`）．
- 記録：`bench/<DAY>-8c2a-smoke/`，`bench/<DAY>-p10-b10/`，`bench/<DAY>-tx2/`（conditions.json に commit，盤，att，配線，部品，参照の topology）．生の log は日ごとの release．
