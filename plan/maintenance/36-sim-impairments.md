# シミュレーションの劣化モデル（測った装置で模擬する）— step 0 の設計（v6）

| 欄 | 値 |
|---|---|
| 状態 | **step 0 を閉じた版（2026-12-19）**．**着地した段：S1a，S1b，U，C，S2（2026-12-22），S3（2027-01-01．処分は [reviews/s3-dispositions.md](reviews/s3-dispositions.md)）**．S2 の核は Blackman，h = 16，点の上限なし．実測と限界は KL-17・KL-19，記録は [reviews/s2-dispositions.md](reviews/s2-dispositions.md)．残りは M1，M2（どちらも bench），S4．v5（`36-sim-impairments.md の前の版（記録外）`）の本文を，v5 の後の owner の決定 Q-V5-1〜4（末尾の表）に合わせた（Opus）．新しい設計はない．**owner に残る step 0 の問いはない**（§19）．処分は `36-dispositions.md` の「v5 の後の owner の決定」．次は段ごとの brief（S1a から．§18）．末尾の表の `§` は v2 の節の番号 |
| 形（一行） | **案 A のまま**．装置の劣化は `sim.radios.<radio>` の channel ごとの段の列で表す（送信は予約時，受信は publish 時）．伝搬路は Medium の組み込みだけ（帯域が重なれば周波数差で回転し，帯域制限の核で折り返しを消す）．外部の RF 段は利用者の Rust の **RF 前段 `FrontEnd`** が表す（radio に一つ．Medium が読む時に呼ぶ純関数で，同じ radio の送信 channel の過去を窓 W まで sample 単位で読み，送信では成分〈値，周波数〉の list を放射し，受信では周波数ごとに聞いた path の和から，その channel が自分の周波数で見る値（雑音の前）を作る）．送信 channel の格子と遅延は送信 stream の clock（arm から）．SCO と `reference_ppm` は MockRadio の中の装置の時計（Q5′）で，模擬だけの機能として最後に単独で入れる（S4．時計の口は S1b で真の時刻の形で作るので，S4 は値と新しい鍵だけを足す）．Kernel は変えない |
| 根拠 | `main` の `bc45ac3c`．`NN:<line>` は `design/NN-*.md`，`M/` は `crates/ezsdr-mock-radio/src/`，`S/` は `crates/ezsdr-sim/src/`，`R/` は `crates/ezsdr-radio/src/`，`K/` は `crates/ezsdr-kernel/src/`，`A/` は `crates/ezsdr-acceptance/`．UHD は container `ezsdr-v4-dev:uhd4.10` の `/root/tmp/uhd-4.10.0.0`（`U/` は `host/lib/usrp/`，`F/` は `fpga/usrp3/`） |
| 範囲 | `ezsdr-sim`，`ezsdr-mock-radio`，`ezsdr-radio`（RM-23 の一文．capability は変えない），`ezsdr-server`（段と RF 前段の登録），`ezsdr-acceptance`（例 `lab.*` と example server），`schemas/sim/`，`python/tools/`，`python/examples/`（`_common.py`，`cfo_estimate.py`），`python/ezsdr/session.py`（知らない model の一行．EA-10d）．UHD Provider と FakeDevice は変えない |
| 印 | VERIFIED：読んだ（出典つき）．INFERRED：推論（確かめ方を添える） |

## 1. v5 から変わったこと（v6）

本文を v5 の後の owner の決定（末尾の表の Q-V5-1〜4）に合わせただけで，新しい設計はない．

1. **Q-V5-1**：capability（`path_delay_samples`）は宣言値のまま，Mock が実際に遅らせた量は Manifest の Mock の節．原則を §4.1 に一文で置いた：装置が報告する値は名目，模擬が掛けた値は Manifest．tune 後の実の周波数を Mock がどう報告するかは S1b の brief で確かめる．KL-16 の改訂に「loopback の先頭は Mock の節の `applied` を読む」（§18）．
2. **Q-V5-2**：`reference_ppm` は S1b になく，S4 で LO と sample clock に一度に入る．Q7，P1，P3，N4 の読み替えを §19 に置き，§18 の段の表と順，KL 新 B に入れた．
3. **Q-V5-3**：`lo_offset_hz` を `frequency_shift_hz` に改名した（本文すべて．末尾の表は記録なので元の名のまま）．「ずれ」と「固定の外部 LO による変換」の両方に使い，上限は絶対値 10^11 Hz．スペクトルの平行移動だけで，下側注入の反転，image，LO 漏れは RF 前段（KL 新 F．S1b）．遅延 0〜65 535，dB ±400．ppm の範囲は S4 の brief の前に決める．stream のない port の拒否は RF 前段のある radio だけで，ない radio は今のまま無音（env の使い回し．§4.4）．範囲の「凍結の後は狭められない」を「狭めるには `sim` の major」に直した（Fable）．
4. **Q-V5-4**：W の上限は 65 536 sample のまま．保持は KL に式と例で（x3xx の最悪で 1 channel あたり約 1 GiB，`ideal` に上限なし，coupling の `delay_ns` も同じ仕組み．§8.6，§8.9，§18）．
5. **記録**：P8 の一句の訂正（`dc_notch` は LO のある board にだけ），規模（約 6,900 行，C 約 1,000 行），Manifest の行の形を landing で owner が見る一覧に（§19）．
6. **§19** を「決まったこと」に書き換えた．

v4 → v5 の変更は `36-sim-impairments.md の前の版（記録外）` §1 と `36-dispositions.md` の「v4 再確認」に，v3 → v4 の変更は `36-sim-impairments.md の前の版（記録外）` §1 と `36-dispositions.md` の「v3 → v4」にある．

## 2. 事実（VERIFIED）

| 事実 | 出典 |
|---|---|
| CH-4：path は周波数が完全に等しいときだけ数える（1 ULP の差で無音になることを test が pin）．`field` は受信 rate を受け取らず，path の和に雑音を足して返す | `11:69-79`，`S/channel.rs:369-405`（門 `:390`，雑音 `:396-403`），`crates/ezsdr-sim/tests/sim_channel.rs:189-200` |
| Medium は sample を保存しない．`field` は自分の lock の中で path を集めて放し，lock の外で `radiated` を呼び，path の和の後に雑音を一回足す．`radiated` は呼ぶたびに plan の lock を取って放す | `S/channel.rs:370-389,396-403`，`M/channel.rs:61-81,214-215` |
| `field` を呼ぶのは受信の publish だけで（`crates/` を grep した．ほかは test），publish は `Result` を返す | `M/lib.rs:801,823` |
| CH-8：`radiated` は ZOH の値と周波数だけを返し，label `j = ⌊(at − origin)/ratio⌋ − path_delay_samples` を読む．`j < start` なら古い segment へ進み，`j ≥ end` なら None，repeat は `(j − start) % len`．timeline は sample の瞬間で引く．送信の lock の下で読み，medium を呼ばない | `11:90`，MR-32 `09:215`，`M/channel.rs:213-244`（`j` は `:223`，境は `:224-231`，timeline は `:234-239`） |
| 一つの送信 stream の segment は Run の間一つの clock で，受信 stream の rate は Run の間一定．比が tick の整数倍でない clock がある（1000/3）．`minus_ticks` は整数 tick だけを引く | MR-32 `09:215`（`M/channel.rs:107`），RM-21 `07:293`，`11:133`，`S/channel.rs:148` |
| 一つの MockRadio の送信 channel は，送信 stream がなくても，すべて一つの `TxShared`（一つの lock）に入り，Medium に join する | `M/lib.rs:2953-2961` |
| CH-9：送信は `now` 以後だけを変え，受信は `now` より前だけを読む．path の遅延 ≥ 0 なので，読む値は確定済み | `11:92-101` |
| CH-12：`horizon` は channel を運ぶ path がなければ `Never`．Mock の `retire`，`fold` は channel ごとの horizon で送信の segment と timeline を捨て，`reclaim_tx` は horizon を聞くだけ．受信の floor は `read_floor(…, delay)` | `S/channel.rs:340-355`，`M/channel.rs:117-161,185-198`，`M/lib.rs:2725-2731,2752` |
| `SimRng` は状態 `seed XOR fnv1a64(stream)` の SplitMix64 で，一回ごとに状態へ定数を足すだけ | SE-6 `08:27`，`S/lib.rs:167-183` |
| 送信の sample は予約時に plan に入る．周波数と gain の timeline は，burst を開く round に burst の初めへ置く．送信の値は空の stream にだけ変わり，次の burst から効く（burst の途中の retune はない） | `M/lib.rs:2397`，`M/lib.rs:1262-1270`，`plan/phase8/47-no-change-while-streaming.md:18` |
| 送信の LO 位相は prepare で一度引くだけで，受信は segment ごとに引き直す | MR-34 `09:225-227`，`M/lib.rs:2915-2925,1346` |
| 受信は channel が外側の loop で，sample ごとに `field`，gain，LO 位相，head の 0，f32，`Q` の順に処理する | `M/lib.rs:812-835`（loop は `:818-820`） |
| orderly の Stop は受信を `now` まで出し切り（`:1597-1602`），`Floor::Never` を出し（`:1609-1611`），drain の起床を置く（`:1612-1618`） | `M/lib.rs:1597-1618` |
| MockRadio の時刻の入口は `time.now(root)` と `step(until)`，出口は `time.schedule` と Medium（antenna の瞬間，`release`，`horizon`）だけ | `M/lib.rs:1007,1070,1617,3011,3053,3129,3184,2725-2765` |
| x3xx：送信 path delay 45（rate によらず sample で），受信 0，送信 rate は 1 MS/s から，tune は 1 Hz 刻み．`ideal` は path delay 0 | `R/x3xx.rs:79,171-179,214-216`，`R/channels.rs:880` |
| LFTX/LFRX は LO を持たず，DUC/DDC だけで 0〜32 MHz を tune する．LFRX の front end は 0 と 1，antenna は A/B/AB/BA（既定 AB）．位相は `random_unless_timed_tune` と宣言．実機では一度も試していない | `R/x3xx.rs:276-298,316,331,341`，KL-6 `KNOWN_LIMITATIONS.md:73-78` |
| Kernel は block や event の時刻を「今」と比べない．KC-19 は Kernel の今で lead を比べる | `crates/ezsdr-kernel/src/event.rs:1140-1200`，`…/coordinator/pipeline.rs:852-865` |
| X300 の受信の DC 補正は UHD の既定で on になる（初期化で値 0 を書いてから自動にする．board によらず全受信 frontend で）．FPGA は ADC の sample の上の積分器で（`ALPHA_SHIFT = 20`：時定数は 2^20 / 200 MHz ≈ 5.2 ms，幅は約 30 Hz），strobe が常に 1 なので **stream と無関係に毎 clock 動く**．積分器が 0 に戻るのは reset のときか bit 30 を書いたときだけで，UHD が bit 30 を書くのは固定の値を設定するときだけ．tune のたびの補正は IQ だけで，DC に触れない．DC 補正は DDC より前にある．Ez-SDR の UHD Provider は DC 補正に触らない．bench の B10 は定数の波形でこれに当たった（時定数 約 5 ms で減衰） | `U/cores/rx_frontend_core_3000.cpp:57,147-159`，`U/x300/x300_radio_control.cpp:203-214`，`U/common/apply_corrections.cpp:159-167`，`F/lib/dsp/rx_dcoffset.v:57,83-92`，`F/lib/control/fe_control.v:68`，`F/lib/rfnoc/blocks/rfnoc_block_radio/rx_frontend_gen3.v:34-38,162-175`，`F/top/x300/x300_core.v:307,614-628,728-731`，`bench/2026-12-07-p10-b10/README.md:25-27` |
| UHD は tune のたびに校正 file の補正を当てる（`ignore-cal-file` で外れる．置き場は `UHD_CAL_DATA_PATH`） | `U/x300/x300_radio_control.cpp:1864-1877`，`host/lib/utils/paths.cpp:37,292` |
| native Executor は `{id, hash}` の表で照合する．server は一つの Run に UHD binding を一つだけ持つ．`v58_10` は `python/ezsdr` と `python/examples` の `.py` だけを走査し，`sim.channel` などの名を禁じる | NX-3 `14:91`，`crates/ezsdr-exec-native/src/lib.rs:249-258,414-428`，`crates/ezsdr-server/src/catalogue.rs:172-174`，`A/tests/v58.rs:100-118` |
| `profile()` は環境の節を member ごとに重ねる．env file が `couplings` を書けば既定の list を置き換え，書かなければ既定の radio tx0→rx0 0 dB が残る | `python/examples/_common.py:59-63`，`crates/ezsdr-server/src/catalogue.rs:324` |
| 例の server がもうある：`ezsdr-example-server` は squelch と responder を `run_process` に渡す（`main` は 19 行）．gate が build し，Python の test を `EZSDR_EXAMPLE_SERVER` で流す．`ezsdr-acceptance` は `po_11` と `ma_03` の crate の一覧にある．新しい crate は `ma_03` の一覧に足さないと test が落ち，`ezsdr-sim` の依存は Kernel，serde，serde_json，schemars に固定．Python は NX-3 の拒否に一行を足して example server を指す | `A/src/example_server.rs:10-18`，`A/src/bin/ezsdr-example-server.rs:17-19`，`plan/maintenance/tools/gate.py:73,357`，`A/tests/governance.rs:92-143,163,191-205`，`python/ezsdr/session.py:39-43` |
| validate の違反は Run を `Failed { validate }`（reason `KC-7: not admitted: …`）にし，prepare の拒否は `KC-12: fragment <id>: …` になる．`connect` ではどちらも server が `ended` を返し，Python は `RunEnded`（termination の stage と reason）を上げる．check のない環境の節は記録されるだけで拒まれない | `crates/ezsdr-kernel/src/coordinator/pipeline.rs:299-301`，KC-12 `06:240`，EA-10 `16:88`，`python/tests/test_cancel.py:597-611`，SB-31 `03:293` |
| capability の木は MockRadio を作るとき（prepare の前）に selector と profile から作られ，Run の間変わらない．`from_binding` は environment を受け取らない．`path_delay_samples` は `One` で宣言し，`coerce` も profile の値で照らす．`effective` は構成の鍵だけ（RM-30）．MA-12 は宣言を広げる `effective` を拒み，Spec の制約を `effective` と照らし直す | `M/lib.rs:470,547,2834-2839`，`crates/ezsdr-server/src/catalogue.rs:193-194`，`R/channels.rs:561,681-687,934-942,963-971`，RM-30 `07:356`，MA-10 `05:165`，MA-12 `05:169`，`K/plan/prepare.rs:12-29,210-244` |
| parity は profile の記述（Description）と実測を比べ，`path_delay_samples` は等しさで比べる．実機の X300 の loop 遅延は 1 MS/s で 44，2 MS/s で 36 で，宣言は 45（UHD Provider も同じ値） | `R/measurement.rs:323,357,389`，`plan/phase8/54-mock-vs-x310-facts.md:110`，KL-16 |
| 送信 stream は channel を持つときだけ SampleClock を宣言し（prepare），arm が `lattice(now)` を origin にして登録する．`ChannelModel.clock` は最初の segment の admit で知るので，最初の burst の前と stream のない channel では None．segment の origin はその stream の clock | `M/lib.rs:2849-2870,3016-3027,2397`，`M/channel.rs:91,100-109` |
| 一つの round の step の失敗は step の順（pass，role，instance id）に記録され，最初の終わりが残る．受信の cursor は publish が成功したときだけ進み，cleanup の `stop` は `advance` で同じ block をもう一度出そうとする．`stop_at` の orderly の `emit_rx_until(…)?` は `rx_finish` と `Floor::Never` の release より前にある | MA-30 `05:288`，`K/coordinator/stepping.rs:16-26,186-203`，`K/coordinator/ending.rs:409-430`，`M/lib.rs:762,3127-3137,1598-1611` |
| `RootInstant` は約分されず，比べるのは値（`Ord`，`Eq`）．Kernel の `Rational::new` は u128 で約分し，u64 に収まれば作れる | CH-3 `11:65`，`S/channel.rs:125-205`，`crates/ezsdr-kernel/src/time/rational.rs:47-66` |
| Vocabulary は足すだけで変わり，壊す変更はその crate の major．`sim` の model の変更は `sim` の新しい版（C2） | `design/vision/01-purpose-and-core-boundary.md:196`，`11:114` |
| NX-3 の一行は `connect()` だけが足す（EA-10d）．待っている submit は Run が終わると `RunEnded` を上げる | `python/ezsdr/session.py:40-44,1715-1719`，EA-10d `16:100`，EA-16 `16:157` |
| CH-1 の範囲：`gain_db` は −400〜400，`delay_ns` は 0〜2^62．`ideal` の rate は 1 Hz〜1 GHz，x3xx の受信は約 98 kS/s から，送信は 200 MS/s まで | `11:50-57`，`R/channels.rs:497-498`，`R/x3xx.rs:53-60,79`（受信は 200 MHz / 2040 から） |

## 3. 使い方

```text
(1) 実機で測る    python/tools/measure_device.py（減衰器の確認の後）→ x300-347D545-ubx-b.json
(2) 模擬で試す    自分の script ＋ profile("x300-347D545-ubx-b")（_common.py）
(3) 忠実さを見る  python/tools/compare.py が (1) と，同じ測り方を模擬で走らせた結果を比べる（M2）
(4) 実機へ        EZSDR_PROFILE を USRP の profile に．script は同じで，劣化の model は走らない
```

- (4) が成り立たないのは，模擬だけの機能（`reference_ppm`，`time_offset_ns`）を使う script だけ（P1）．実機の一つの Run では送受が基準を共有するので，CFO を試す script は tune をずらす（`cfo_estimate.py`）．`frequency_shift_hz` は channel の実の周波数をずらす値で，外部の board の LO のずれか，固定の外部 LO による変換を表す．実機ではそのずれと変換を外部の board と LO がする（script は同じ）．試験の CFO を作るためだけに使えば実機では 0 になる．
- 外部の RF 段（外部 mixer）は (2) で利用者の RF 前段（§8）が表す．(1) の測る道具は外部の段を測らない（範囲外）．LFTX/LFRX と外部 mixer の構成は実機で一度も走らせていない（KL-6）．

## 4. 利用者に見える契約

### 4.1 BindingProfile（例）

```json
"sim.channel": {"couplings": [{"tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0,
                               "gain_db": -61.2, "phase_deg": 12.0, "delay_ns": 0}], "noise_dbfs": {"radio": -78.5}},
"sim.radios": {"radio": {
  "chain": ["X310 347D545", "UBX-160 v2 slot B", "SMA 減衰器 30 dB 2 W"],
  "tx": {"0": {"frequency_shift_hz": 0.0, "loop_delay_samples": {"1000000": 44, "2000000": 36},
               "stages": [{"model": "fir", "lookup": "linear", "center": 8, "source": "measured 347D545 2026-12-22",
                           "points": [{"rate_hz": 1.0e6, "frequency_hz": 1.0e9, "taps": [[0.0012, -0.0003], [-0.0041, 0.0009], …]}]},
                          {"model": "gain_table", "lookup": "linear", "source": "measured 347D545 2026-12-22",
                           "points": [{"frequency_hz": 1.0e9, "gain_db": 0, "db": 0.0, "deg": 0.0},
                                      {"frequency_hz": 1.0e9, "gain_db": 20, "db": -0.4, "deg": 3.1}]},
                          {"model": "pa_table", "lookup": "nearest", "source": "measured 347D545 2026-12-22",
                           "points": [{"frequency_hz": 1.0e9, "gain_db": 20,
                                       "rows": [[-30.0, 0.0, 0.0], [-6.0, -0.3, 1.2], [-1.0, -2.1, 4.5]]}]}]}},
  "rx": {"0": {"frequency_shift_hz": 0.0, "stages": [{"model": "dc_notch", "source": "UHD 4.10 default"}]}}}}
```

- `taps` は 17 個の `[re, im]`（例では略した）．鍵は radio（fragment）の名で，中は向きと論理 channel（Q9）．`reference_ppm`（S4）は radio に一つ（一つの MockRadio の装置は clock を共有する：KL-16）．`chain` と `source` は Mock が読まない記録（Q6）．
- **相対値（P1）**：`reference_ppm` と `time_offset_ns`（どちらも S4 から．§19 Q-V5-2）は，Run の時計（実機の装置 0 と同じ立場の radio が 0）に対する差．script が時刻を合わせる radio を 0 にする．測る道具はどちらも書かない（loopback では測れない．§13．S4 の前の Mock では知らない鍵として拒まれる）．
- coupling の `gain_db`，`phase_deg` は，基準点の loop の値から両側の gain を引いたもの．`gain_table` はそこからの差（基準点で 0 dB，0°）．`fir` は中心周波数で 1（0 dB，0°）に正規化した帯域内の形だけを持つ．平らな利得と遅延を二重に数えないため．
- **`fir` の点は `rate_hz` を持つ**（N3）：taps は sample 単位なので，1 MS/s で測った taps を 10 MS/s で使うと周波数特性が 10 倍に伸びる．stream の rate に合う点がなければ素通しにして `impairment_outside` に数える（§10）．測る道具は rate ごとに chirp を測るので data はもうある（§13）．
- 遅延（Q8）：`loop_delay_samples` は loop の合計を送信側に置く（受信は 0）．任意で `tx_delay_samples`／`rx_delay_samples`．測っていない rate では宣言値（x3xx は 45）に戻し，`impairment_outside` に数える．値は 0〜65 535 の整数（§4.4．長い経路は `sim.channel` の `delay_ns`）．
- **capability は宣言値のまま**（owner Q-V5-1）：上書きは Mock が実際に遅らせる量（適用値）だけを変え，`path_delay_samples` の capability（`R/channels.rs:561`）と Spec の制約の照合（`R/channels.rs:963-971`）は宣言値のまま．実機の UHD Provider も 45 を宣言し，1 MS/s の loop は 44 で遅れる（KL-16，`plan/phase8/54-mock-vs-x310-facts.md:110`）ので，Spec の受け入れは実機と同じになる．適用値は Manifest の Mock の節に，channel と rate ごとに `{declared, applied, source}`（`source` は `measured` か `declared`）で残る（§4.5）．利用者は loopback の先頭を Manifest か環境の `expect`（`python/examples/env/*.json` と同じ）から読む．
- **原則**（owner Q-V5-1）：**装置が報告する値は実機と同じく名目（宣言値）で，模擬が実際に掛けた値は Manifest に残す**．遅延は宣言値へ戻る場合があるので Mock の節に `applied` の行を足し，`frequency_shift_hz`，`reference_ppm`，`time_offset_ns` は書いた値がそのまま掛かるので環境の逐語（SB-27）が記録になる．tune 後の実の周波数を Mock がどう報告するか（`frequency_shift_hz` を足した値を出さないか）は S1b の brief で確かめ，名目に揃える．
- **送受の rate が違う Run**（Fable）：鍵は送信 rate で，値は送受を同じ rate にして測った合計．受信が別の rate `r_r` なら，誤差は `τ_rx(r_r) − τ_rx(r_t)`（受信の DDC の遅れは rate で変わる）．loopback では分けられない．大きさは二つの rate の loop の合計の大きい方を越えない程度（INFERRED：受信の遅れは合計の一部なので．M1 で二つの rate の合計を測れば幅が分かる）．数えない（受信 rate は表の軸ではない．Q3 の計数は表の軸だけ）．KL-16 に書く．

### 4.2 測った装置の file と Python

形は `python/examples/env/*.json` と同じ（`about`，`environment`，`expect`）で，測った Run の radio の selector を写す `bindings` を足す．`_common.py` の `profile()` は `bindings` を，鍵の名を書かずに重ねる（中身は JSON の側にあるので EA-18 を守る）．二つの radio の profile は `python/tools/` の helper で一つにまとめる．helper は **channel を並べるだけ**（P5）．`reference_ppm` は loopback で測れず，道具は常に 0.0 を書くので，差に直す入力がない．ppm は利用者が手で書く．script の側に新しい API はない．

### 4.3 Rust の利用者の段と RF 前段

```rust
struct Cubic { a3: f64 }
impl Stage for Cubic {
    fn begin(&mut self, _: &Begin) {}
    fn process(&mut self, x: &mut [Iq]) { for s in x { let g = 1.0 - self.a3 * (s.re * s.re + s.im * s.im); s.re *= g; s.im *= g; } }
}
pub fn cubic() -> StageImpl {
    StageImpl { id: "lab.cubic".into(), hash: "lab.cubic 1".into(),
                make: Make::Stage(|p, _| Ok(Box::new(Cubic { a3: p["a3"].as_f64().ok_or("a3 must be a number")? }))) }
}
```

server は `Config.stages`（`implementations` の隣．`crates/ezsdr-server/src/lib.rs:72-84`）で表を受け取り，`assemble` が validate の check と MockRadio に渡す．埋め込みの server は `run_process` に引数を一つ足して呼ぶ（`crates/ezsdr-server/src/process.rs:45`）．`--list-stages` が id，hash，種類（段か RF 前段）を出す．環境には `{"model": "lab.cubic", "hash": "lab.cubic 1", "a3": 0.1}` と書く．RF 前段も同じ表に入る（`Make::FrontEnd`，§8.2）．`Iq` に足し算（`Sum` も），掛け算（実数倍も），`conj`，`unit`，`ZERO` を付ける（約 25 行．`ezsdr-sim` の依存は固定なので手で書く：§2）．

**例**は既存の `ezsdr-example-server` に足す（owner Q-R2′）．module `A/src/lab.rs` に `lab.memory_polynomial`（送信の PA．記憶 `m` を宣言する），`lab.phase_noise`（受信の LO．状態を segment の間で保つ），`lab.iq_mixer`（RF 前段，§8.8）を置き，`example_server` の表（`A/src/example_server.rs:10-18`）と bin の `run_process`（`A/src/bin/ezsdr-example-server.rs:18`）に渡す．gate は example server を build し（`gate.py:73`），Python の test をそれで流す（`gate.py:357`）．`ezsdr-acceptance` は `po_11` と `ma_03` の一覧にもう入っている（`A/tests/governance.rs:92-143,195`）ので，crate，`main`，gate，一覧の変更は要らない．module の先頭に「例であって Vocabulary の約束ではない（id と param は変えてよい．像や spur の要望は受けない）」と書く．自分の model は自分の crate で `run_process` を呼ぶ server に入れる（example server の `main` と同じ 19 行）．

### 4.4 拒否

| いつ | 文（案） |
|---|---|
| validate（`sim` の check．新しい CH-13） | `CH-13: sim.radios.radio.tx.0.stages[1]: lookup is required ("nearest" or "linear")`．同じ形で：矩形でない格子，点の重複，有限でない値，`pa_table` の点の中で `in_dbfs` が狭義に増えない，`fir` の tap の数か `center` が同じ rate の点で違う，`rate_hz` が正でない，受信の `fir` の `center` が 0 でない，1 MiB 超，知らない鍵，この server にない `model`，違う `hash`，`stages` に RF 前段の model・`frontend` に段の model．**範囲**（owner Q-V5-3）：遅延の鍵は 0〜65 535 の整数，dB の値（`gain_table` と `pa_table` の `db`，`in_dbfs`，点の `gain_db`）は −400〜400（CH-1 の `gain_db` と同じ），`frequency_shift_hz` は絶対値 10^11 以下，`reference_ppm` は S4 の brief の前に決める．範囲は鍵が入る段で入れる（凍結の後に狭めるのは `sim` の major．広げるのは足すだけ） |
| prepare（MockRadio．新しい MR-44） | `MR-44: sim.radios.radio: reference_ppm needs samples on whole root ticks; this radio is ideal (use profile x3xx)`（S4．P3）．`time_offset_ns` も同じ（S4）．`MR-44: sim.radios.radio: time_offset_ns -2500000000 is not inside the start lead 2000000000 (ezsdr.time.start_lead_ns)`（S4．P4）．`sim.channel` のない Run，layout にない論理 channel（S1a），段の `make` が拒んだ param（U），RF 前段の `make` が拒んだ param（範囲外の port，空の taps など），`window()` が 65 536 を超える，**RF 前段のある radio の coupling の `tx_channel` がどの送信 stream にもない**（C．§19 Q-V5-3．`MR-44: sim.radios.radio.frontend: transmit channel 1 is coupled to the medium (sim.channel.couplings) but is in no transmit stream; put it in a stream or write couplings without it`） |
| arm | `MR-44: sim.radios names <names>, which did not join its medium`（CH-7 と同じ形） |
| 実行中 | 拒否しない．点の外は数える（Q3）．段の出力が有限でなければ（MR-44），RF 前段が窓の外か範囲外の channel を読むか，有限でない値を返すか，有限でない周波数を `hear` に渡せば（MR-45），model を名指して Run を止める（§7.3，§8.7） |

- `frequency_shift_hz` は `ideal` でも通す（回転だけで時刻に触れない．CFO の test と固定の外部 LO の変換に使える）．**スペクトルの平行移動だけ**：反転（下側注入の LO − IF は共役），image，LO 漏れは作らない（RF 前段で書く．KL 新 F）．
- 範囲の理由（Astra M5）：算術の限界は，`reference_ppm` が傾き `(G + p)/G` を正にし `G + p < 2^31` で S4 の算術（§12.4 の 5）を閉じる −10^6 < ppm < 10^6，遅延が `read_floor` の `delay·ratio.num`（`M/channel.rs:185-192`．i128 で checked）と S4 の分母を抑える 2^32 未満，`frequency_shift_hz` が整数 Hz 部を exact に保つ 2^53．dB は `10^(dB/20)` を有限にする．決めた値はその内側の物理で要る範囲（typo を拒める）．凍結の後に validate の範囲を狭めるのは `sim` の major（通っていた環境を拒む：Vision `01-purpose-and-core-boundary.md:196`）で，広げるのは足すだけなので，狭い方から始める．
- coupling の port の理由（Astra B1）：RF 前段の出力は port の格子（その channel の送信 stream の clock）の上にしかない（§6.2）．stream のない channel には格子がない．黙って何も出さないと，LO 漏れだけを出すつもりの利用者が無音の理由を知らない．RF 前段のない radio の stream のない coupling は今のまま（segment がないので何も出ない．env を実験の間で使い回し，`_common.py` の既定 tx0→rx0 もあるので，既存の env と script を拒否に変えない：owner Q-V5-3(1)）．
- `ideal` を profile で拒む理由：条件の本体は `root_ticks_per_tick` が整数であること．しかし `ideal` は Session の途中で rate が変わりうるので，比で判定すると実行中の拒否になる（Fable P3．x3xx は 200 MHz/N で常に整数：`R/x3xx.rs:20`，`M/profile.rs:100`．VERIFIED）．
- P4 の理由：正の offset が start lead − startup latency を越えると start が MR-11 で LATE になり，負で大きいと Session の待ちが timeout する．どちらも LATE の文では原因が分からない．用途は sample 未満から数 sample の時刻差．
- 実行中の停止は Q3（点の外では止めない）と別の話：model の誤りだけを止める．

UX：(1) 文は節の path と直し方を言う（§4.6．文面は landing ごとの review で直す）．(2) Python の新しい API は 0 で，`profile()` 一行．Rust は段 15 行と `main` 19 行，RF 前段は 25 行ほど（§8.8）．(3) 新しい KL（§18）はどれも，利用者が結果を読み違えうる制約．

### 4.5 Manifest

新しい節は作らない．環境は解析したまま Manifest に残る（SB-27）．Mock の Provider の節に足すのは次の三つ：**Q8 の遅延，channel と送信 rate ごとに `{direction, channel, rate_hz, declared, applied, source}`**（`source` は `measured` か `declared`．capability は宣言値のままなので，Mock が実際に遅らせた量はここにしかない．§4.1，§19 Q-V5-1）．**path ごとの核の適用値 `{tx, tx_channel, rx_channel, window_ticks, full}`**（P7．受信する Mock の節に書く．`window_ticks` は真の root tick での窓の半幅 `W_p`（有理数を文字列で），`full` は予算が足りて縮めなかったか，ZOH に落ちたら `zoh: true`．§6.2）．`ezsdr.radio.mock.stats`（`M/lib.rs:538`）の `impairment_interpolated`，`impairment_outside`．利用者が書く新しい鍵はない．行の形は landing で owner が見る（§19）．

### 4.6 EA-16 との照合

今の道（VERIFIED，§2）：validate の違反は Run を `Failed { validate }` にし（reason `KC-7: not admitted: …`），prepare の拒否は `KC-12: fragment <id>: …`，arm の拒否は `Failed { arm }`（KC-30 `06:396`）．どれも `connect` では server が `ended` を返し，Python は `RunEnded`（termination に stage と reason）を上げる（EA-10 `16:88`．NX-3 の前例 `python/tests/test_cancel.py:597-611`）．実行中の step の誤りは Run を `Failed { run }` にし（reason `KC-30: <fragment>: …`：`06:396`），そのとき待っていた submit は `RunEnded` を上げ（EA-16 `16:157`．EA-11），次の要求は `ended` の誤りになって（EA-5 `16:39`）Python は `RunEnded` を上げる．`ezsdr.run` は失敗の Manifest を返す（KL-24 と同じ）．**新しい例外の型は要らない**．文の最終は段の着地で owner が決める．

| 拒否 | いつ（段） | Python に見える形 | 文（案） | 直し方 |
|---|---|---|---|---|
| `sim.radios` の形（lookup，格子，重複，有限でない値，`pa_table` の `in_dbfs`，`fir` の tap・`center`・`rate_hz`，受信の `fir` の `center`，1 MiB） | validate，CH-13（S1a，S3） | `RunEnded`，stage `validate` | `CH-13: sim.radios.radio.tx.0.stages[1]: lookup is required ("nearest" or "linear")` | path と許す値 |
| 範囲の外（`reference_ppm`，遅延，dB，`frequency_shift_hz`．§4.4） | validate，CH-13（鍵が入る段：S1a，S1b，S3，S4） | 同じ | `CH-13: sim.radios.radio.tx.0.loop_delay_samples.1000000: -3 is not in 0 ..= 65535` | 範囲を言う |
| 知らない鍵（v3 の `carrier`，S4 の前の `time_offset_ns`，綴りの誤り） | validate，CH-13（`deny_unknown_fields`．CH-1 と同じ：`S/channel.rs:26,75`） | 同じ | `CH-13: sim.radios.radio.rx.0: unknown field "carrier", expected one of …`（serde の文） | 許す鍵 |
| この server にない `model`，違う `hash`，種類の違い | validate，CH-13（U，C） | 同じ．`connect()` の `RunEnded` に Python が NX-3 と同じ形で一行足す（EA-10d `16:100`．`session.py:40-44,1715-1719` の隣で，`run()` には足さない．U）．`v58_10` が `python/ezsdr` に `sim.*` の名を禁じるので，一行は節の名を書かない | `CH-13: sim.radios.radio.frontend: model lab.iq_mixer is not in this server (ezsdr-server --list-stages)` | example server か自分の server を `EZSDR_SERVER` に |
| `sim.channel` のない Run，layout にない論理 channel | prepare，MR-44（S1a） | `RunEnded`，stage `prepare`（`KC-12: fragment radio: MR-44: …`） | `MR-44: sim.radios.radio.tx.3: the layout has 2 transmit channels` | 数を言う |
| 段の `make` が拒んだ param | prepare，MR-44（U） | 同じ | `MR-44: sim.radios.radio.tx.0.stages[2] (lab.cubic): a3 must be a number` | `make` の文をそのまま |
| `ideal` の `reference_ppm` ≠ 0 | prepare，MR-44（S4） | 同じ | §4.4 の文 | profile x3xx |
| `ideal` の `time_offset_ns` ≠ 0，`time_offset_ns` の絶対値 ≥ start lead | prepare，MR-44（S4） | 同じ | §4.4 の文 | 鍵と上限 |
| RF 前段の `make` の拒否，`window()` > 65 536 | prepare，MR-44（C） | 同じ | `MR-44: sim.radios.radio.frontend: lab.iq_mixer asks for window 70000, above 65536` | 上限 |
| RF 前段のある radio の coupling の port が送信 stream にない | prepare，MR-44（C） | 同じ | §4.4 の文 | stream に入れるか coupling を消す |
| `sim.radios` の radio が medium に入っていない | arm，MR-44（S1a） | `RunEnded`，stage `arm` | `MR-44: sim.radios names <names>, which did not join its medium` | CH-7 と同じ |
| 段の出力が有限でない | 実行中，MR-44（S1a，U，S3） | Run が `Failed { run }`．待っていた submit と次の呼び出しが `RunEnded` | `MR-44: sim.radios.radio.tx.0.stages[2] (lab.memory_polynomial) gave a non-finite sample` | model を名指す |
| RF 前段の窓の外，範囲外の channel，有限でない値か周波数（返す `Tone` と `hear` に渡す f） | 実行中，MR-45（C）．読んだ radio の publish | 同じ（reason の fragment は読んだ radio） | `MR-45: sim.radios.radio.frontend (lab.iq_mixer) read tx(0, 70000), beyond its window 4096` | model と radio を名指す |
| 綴りを誤った節の名（`sim.radio`） | 拒否しない（SB-31：check のない節は記録だけ） | 何も起きない | — | 今の `sim.*` の節と同じ Ceiling |

- validate の違反は reason の中に `Violation` の Debug の形で入る（`pipeline.rs:300`）．CH-2 と同じで，新しくはない．
- 2026-12-26：上の表の「綴りを誤った節の名」の Ceiling は置き換えた．登録された Vocabulary の接頭辞と `ezsdr` の下の知らない節は validate で拒む（SB-31．pre-freeze review A3，owner）．

## 5. 退けた案

| 案 | 理由 |
|---|---|
| `sim.channel` だけを広げる（B），段を native Executor の component にする（C），装置ごとに Kernel の root を持つ（E） | v1 のまま．装置側に口がない／環境が Spec に入り，実機で PA が二重になる／SB-16，KC-16，MA-29 が主 root 以外を拒む |
| ずれた比の SampleClock（Q5） | owner が取り下げた（Q5′）．KC-15 の L で T0 が飛ぶ，RM-25 の格子，真の rate が外に漏れる |
| 伝搬路の利用者の段（`PathStage`），組み込みの fading | P10．二つ目の trait と窓の契約が要る．受信の段で fading を書くと雑音ごと fade する（雑音は `field` の中：`S/channel.rs:396-403`）．静的な多重路は coupling を並べれば書ける（CH-4 `11:79`） |
| 核の先読みを，受信の publish を遅らせて払う（Fable B2 (ii)） | orderly の Stop は同じ round で受信を `now` まで出し切る（`M/lib.rs:1597-1602`．v3 で読んだ）ので，尾が確定しない |
| 核を因果的にして群遅延を足す（Astra B3），coupling の `delay_ns` を足して核を完全にする | 測った合計（Q8）より遅れる（owner P6＋P7） |
| 外部 RF 段の口のほかの形（v3 の carrier，素描，記憶のある block，passband），予約時の段に同じ radio の別の channel を読ませる | §8.10 |

## 6. 信号の順序と差す場所

### 6.1 送信側（burst の予約時）

```text
waveform → D(Q(x))（MR-32．tx_clipped はここ）→ [段．測る道具の順：fir → iq_imbalance → dc_offset → gain_table → pa_table] → segment
読む時：v = 値 × 10^(g/20)·e^{jφ}（MR-33，MR-34），周波数 f_tx(1+ε)+shift_tx（`frequency_shift_hz`）．path delay は適用値（Q8）
        RF 前段のある radio では，Medium が port の格子の点ごとに radiate を呼び，返った成分の list を放射する（§6.2，§8）
```

- `fir`：`y[n] = Σ_i h[i]·x[n + center − i]`．送信は burst 全体が分かるので中心に置いてよい（`center` は非因果の分）．有限の burst は前と後を 0 で延ばす．出力の長さは入力と同じで，EOB の後の尾は切る（Ceiling．RF 前段の FIR なら尾が出る：§8.4）．**repeat の waveform（周期 L）は添字を L で回して（circular）評価する**：warm-up なしで正確な周期の定常になり，`center` > 0 でも taps > L でも同じ（Astra M6．v4 の「`⌈m/L⌉ + 1` 回流す」は過去しか埋めず，中心の FIR の先の `center` sample を 0 にしていた）．大きな waveform を chunk で流すときは，chunk の前に `taps − 1 − center`，後ろに `center` sample の halo を付けて計算する（chunk の境で値が変わらない）．
- `pa_table` は gain の後の PA：入力 `u = |x|·10^{(g − g_pt)/20}`（`g_pt` は表を測った gain）で行を引き，`x·G(u)·e^{jΦ(u)}` を返す（gain は放射で掛ける）．gain を上げれば圧縮が強まる．
- 組み込みで記憶を持つのは `fir` だけ．利用者の送信の段は因果で（`process` は前から順に呼ばれる），記憶 `m` を宣言する．repeat では利用者の段だけ，一周期を `⌈m/L⌉ + 1` 回流して最後を保存する（記憶が有限なら正確な定常）．S3 の test：`center` > 0，taps > L，chunk の境をまたぐ `fir` が，一つの長い配列で計算した値と bit で等しい．
- CH-9：段の値は予約時に決まり，burst の初め（≥ 装置の今）より前に決まっている．RF 前段は読む時に計算する（§8.5）．

### 6.2 伝搬路（Medium．組み込みだけ）

時刻はすべて真の root tick（S4 の前は装置の時刻と同じ）．受信 antenna の瞬間を `a`，読む受信 channel の格子を `RxGrid { period: T_r, delay: τ_rx }` とする（`field` の引数．§8.3）．送信 channel `c` の格子は `Transmitter::grid(c) = Some(TxGrid { origin: o_c, period: T_c, delay: τ_c })`（送信 stream の clock．arm で決まる．stream のない channel は `None`）．path `p`（coupling）の port は `tx_channel` で，その点 `n` が送信 antenna を出る瞬間は `s_n = o_c + n·T_c + τ_c`，受信 antenna に届くのは `t_n = s_n + τ_p`．点 `n` の成分 `comp(n)` は，RF 前段がなければ一つ（gain と LO 位相を掛けたその sample の値と，実の周波数 `f_tx + shift_tx`．S4 から LO は `×(1 + p/G)`．segment がなければ空），RF 前段があれば `s_n` で呼んだ `radiate` の `Tone` の list．受信の実の周波数 `f_r` は `f_rx + shift_rx`（S4 から同じく），RF 前段のある受信では `hear(f, k)` の f．

```text
寄与 = A_p·e^{jθ_p} · Σ_{n ∈ N_p(a)} Σ_{(x, f) ∈ comp(n)} x·e^{−j2π f τ_p}·e^{j2π(f − f_r)·t_n}·h_p(f; a − t_n)          （S2）
N_p(a) = { n ≥ 0 : a − W_p ≤ t_n ≤ a + W_p }（exact に数える．端の丸めは内へ）
門：|f − f_r| < (1/T_c + 1/T_r)/2（成分ごと，点ごと）
h_p(f; Δ)：送信の帯域 f ± 1/(2T_c) と受信の帯域 f_r ± 1/(2T_r) の重なりを通す複素の帯域通過を，点の間隔 T_c で標本化した核．中心に置き，半幅 W_p
S1b：Σ の代わりに ZOH の一点（t_n ≤ a の最後の n．今の `sample_at_or_before` と同じ）．門と回転は成分ごと
```

- **門（P6）**：送信は `f ± 1/(2T_c)`，受信は `f_r ± 1/(2T_r)` を占め，重なる条件がこの式になる．Q1 の `rate_rx/2` を置き換え，広い送信の端を聞き逃さない．送信の周波数は burst の境（`M/lib.rs:1262-1270`）と RF 前段の成分で変わるので，門は成分ごと，点ごとに判定する．rate は格子の period から取る（`Radiated` に rate は足さない）．S1b で `Transmitter::grid` と `field` の `RxGrid` を足し（§8.3），門と回転の loop を「点ごとの成分の list」で書く（C が model を変えずに入る）．
- **port の格子**（Astra B1，Neon B2(a)）：`ChannelModel.clock`（`M/channel.rs:91`）は今は最初の segment の admit で知る（`M/channel.rs:100-109`）ので，最初の burst の前は格子がない．v5 では arm が送信 stream の clock を登録するとき（`M/lib.rs:3016-3027`）に，その stream の全 channel の格子を決める．点は segment があるかどうかによらず arm から数える（最初の burst の前の LO 漏れも出る）．RF 前段のある radio の coupling の port は送信 stream が要る（prepare で拒否．§4.4）．RF 前段のない radio の stream のない coupling は今のまま何も出さない．
- **点と成分の和**（Astra B2，Neon B2(b)）：寄与は (点 `n`，成分) の組ごとに独立で，組ごとに自分の周波数で門，回転，核を掛ける．点をまたいで list の位置で成分を結ばない（成分の数は点ごとに違ってよく，線形なので組ごとに足せば正しい）．
- **CH-9 の予算**（Neon B1(1)）：round `V` で受信が読む `a` は `a < V − τ_rx`．送信がまだ変えうる sample は label ≥ 装置の今で，その antenna の瞬間は `≥ V + τ_c`．RF 前段は radio のどの channel でも読む（§8.5）ので，`B_p = min_c τ_c + τ_p + τ_rx`（min は RF 前段のある radio では stream のある送信 channel の上，ほかは port だけ）として **`W_p ≤ B_p` なら読む値はすべて確定済み**（`t_n ≤ a + W_p < V + min_c τ_c + τ_p`）．`τ` はどれも格子の真の遅延（S4 の装置では名目の `D·T` より `G/(G+p)` 倍短い．名目で数えると ε > 0 で CH-9 を破る）．CH-9 にこの一文を足す．
- **窓の決め方**（Neon B2(c)）：`W_p = min(H_p, B_p)`．`H_p` は完全な核の半幅（約 `16·max(T_c, T_r)`．16 は S2 の bench で決める仮の値）．`W_p` は exact な有理数で，`N_p(a)` の端は `⌈(a − W_p − t_0)/T_c⌉` と `⌊(a + W_p − t_0)/T_c⌋`（外へは丸めない）．`W_p < T_c` なら核を使わず因果な ZOH（`t_n ≤ a` の最後の点に重み 1．今と同じ）．縮めた核は Δf = 0 の原型の重みの和で正規化する（DC で 1．形と正規化の式は S2 の brief）．
- **素通し**（成分ごと）：`f = f_r` が正確に等しく，`T_c = T_r` で，`a − t_n` が `T_c` の整数倍（受信の点が送信の格子に乗る）とき，核の値は exact に「`a = t_n` の点で 1，ほかの点で 0」になるので，計算せずその値を使う．すべての成分が素通しなら今と同じ bit（pin する）．ほかの成分が核を通っても，素通しの成分の bit は変わらない．
- **核の限界（P7）**：`H_p ≤ B_p` なら完全．x3xx の送信 45（実測の例では 36），受信 0 なら，RF 前段のない path は `16·max(T_c, T_r) ≤ 45·T_c`，すなわち **M = rate_tx/rate_rx ≲ 2.8（実測 36 なら 2.25）まで完全**．M = 10 で半幅は受信 4.5 sample，**M ≥ 45 では半幅が受信 1 sample 以下で，核は主葉の中の粗い平均（実質 filter なし）**．`W_p < T_c` の ZOH になるのは予算が送信 1 sample 未満のとき（`ideal` で `delay_ns` が小さい path など）．補間側（rate_rx ≥ rate_tx）は，適用した遅延が 16 sample 以上で，RF 前段のある radio では一番速い（`τ_c` の一番短い）送信 channel の遅延が port の 16 sample 以上のときだけ完全（Astra）．`ideal`（path delay 0，`R/channels.rs:880`）で `delay_ns` が 0 なら予算 0 で ZOH のまま．縮んだ path と ZOH の path では帯域外が折り返す（実機は受信の decimation filter が落とすので，模擬だけの差）．数字は KL-17 に書き，path ごとの適用値は Manifest に出す（§4.5）．遅延を足して核を完全にする道は作らない（Q8 の合計が狂う）．
- **Q8 との関係**：群遅延は 0．先読みは測った合計の中から出すので，合計は変わらない．
- **CH-12**：`horizon` を `⌈W_p⌉` tick だけ下げる（多く残す側）．遅延の位相の `τ_p` は実際に掛かる `D_p/R`．
- 位相 `(f − f_r)·t_n` は `RootInstant` の上で，周波数の整数 Hz 部を整数演算で一周期ずつ落とし，残りだけを f64 にする．
- CH-8 に「区間の点を瞬間と成分つきで返す」口を足す．RF 前段がなくても，窓が burst の境をまたげば送信の周波数は窓の中で変わる（v3 で見つけた）．RF 前段のある radio では窓の各点で `radiate` を呼ぶ．Medium の lock を持ったまま送信の lock を取らない（`11:90`）．
- S2 の test（brief へ）：点ごとに成分の数が違う list，素通しの成分と核を通る成分が同じ点にある，予算が `0.225·T_c`，`0.999·T_c`，`T_c`，`1.001·T_c`，窓の中で burst の境が周波数を変える．S4 の test：ε = +1000 ppm，`D_tx = 45`，受信 100 MS/s で，名目の予算なら未確定の sample を読む配置（真の予算で読まないことを，送信の label と装置の今で確かめる）．

### 6.3 受信側（block の publish 時）

```text
field（RF 前段があれば receive が hear で path の和を引いて組み合わせる．§8．真の時刻で）＋ 雑音（CH-5．一回）
  → × e^{−jφ_rx}（MR-34）→ × 10^(g/20) → [段：gain_table → iq_imbalance → fir → dc_notch] → head の 0（MR-35）→ f32 → Q（飽和はここ．MR-36）
```

- 段は Medium の lock の外で，channel ごとに sample の順に呼ぶ（`M/lib.rs:819-833` の順のまま）．
- **受信の `fir` は因果だけ**（`center` = 0）：受信は `now` より前だけを読み（CH-9(2)），block の後ろの sample はまだ確定していないので，先を読めない．測る道具は loop の `fir` を送信側に書く（§13）．
- **`dc_notch`（P8，opt-in）**：`y = x − s`，`s ← s + α·y`，`α = 1/(τ·rate)`，`τ = 2^20 / 200 MHz ≈ 5.24 ms`（`α = D·2^−20` と同じ．D は decimation．INFERRED：notch は DDC の前にあり，DC の周りの線形の操作なので，順を入れ替えても幅は同じという近似）．**状態は Run の最初の segment で 0 から始め，`begin(Start)`，`begin(Overrun)`，`begin(Gap)` では 0 に戻さない**．FPGA の積分器は ADC の strobe（常に 1）で毎 clock 動き，0 に戻るのは reset か固定の値の書き込みのときだけ（§2．VERIFIED）なので，実機は再開の前から DC を追っている．状態を保てば，DC が続く中の再開（RM-25 の restart，overflow の後）で模擬だけの過渡が出ない．残る違い（Ceiling．KL 新 C）：最初の start より前からある DC と，止まっている間に変わった DC は，実機では消えているのに，模擬では約 5 ms の過渡が出る．再開の前を読んで積分器を進める案は退けた．受信の read floor（CH-12）より下を読むことになり，雑音の引き方も変わるため．
- **notch の位置**（FPGA の順は VERIFIED，帰結は INFERRED）：X300 は board によらず全受信 channel で DC 補正を on にし（`U/x300/x300_radio_control.cpp:203-214`），補正は ADC の直後，DDC の前にある（`F/lib/rfnoc/blocks/rfnoc_block_radio/rx_frontend_gen3.v:34-38,162-175`）．だから実機の notch は ADC の 0 Hz にあり，出力では DDC の tune の分だけ DC からずれる．UBX/OBX/CBX は LO が tune を受け持つので，出力の DC の近く（DSP の残りの分だけずれる．量は未確認）．LFRX/BasicRX は DDC が tune を全部受け持つので，出力の `−f_tune` にある．**tune 0（外部の IQ mixer から baseband を受ける owner の構成）ではちょうど出力の DC を消し，tune ≠ 0 では tune した周波数の定数を消さない**．模擬の `dc_notch` は出力の DC だけを消す．測る道具は LO のある board にだけ書く（§13）．LFRX/BasicRX の利用者は tune 0 のとき手で書き，tune ≠ 0 では書かない（N2．tune に追う notch は作らない．LF の実機は未確認なので，いつかの bench で確かめる）．
- `sim.channel` のない Run の `sim.radios` は prepare で拒否する（黙って効かないより良い）．

## 7. 段の型と境

### 7.1 型

```rust
pub struct Iq { pub re: f64, pub im: f64 }                    // 足し算（Sum も），掛け算（実数倍も），conj，unit，ZERO を付ける（U）
pub enum Why { Burst, Start, Overrun, Gap }
#[non_exhaustive] pub struct Begin { pub why: Why, pub at: RootInstant, pub rate: Rational, pub frequency_hz: f64, pub gain_db: f64 }
#[non_exhaustive] pub struct Place { pub radio: Ident, pub direction: Direction, pub channel: u16 }
#[non_exhaustive] pub struct StageContext { pub place: Place, pub rng: SimRng }
pub trait Stage: Send { fn begin(&mut self, b: &Begin); fn process(&mut self, x: &mut [Iq]); fn memory(&self) -> usize { 0 } }
#[non_exhaustive] pub enum Make { Stage(fn(&serde_json::Value, StageContext) -> Result<Box<dyn Stage>, String>),
                                  FrontEnd(fn(&serde_json::Value, &FrontEndContext) -> Result<Box<dyn FrontEnd>, String>) }
pub struct StageImpl { pub id: String, pub hash: String, pub make: Make }
```

一つの trait（`Stage`）を，送信（予約時）と受信（publish 時）に差す．段は長さを変えない．置き場は `ezsdr-sim`（依存は Kernel と serde だけ：`crates/ezsdr-sim/Cargo.toml:10-14`）．RF 前段（§8.2）は別の trait で，同じ表に入る．Ezsdr が作って利用者が読む struct と `Make` は `#[non_exhaustive]` にする（後で欄と種類を足せる．Fable R1-b の考えを段にも当てた）．`#[non_exhaustive]` の struct は定義した crate の外では literal で作れない（MockRadio も外）ので，作る関数を `ezsdr-sim` に置く．enum の `Make` は利用者がそのまま作れる．

### 7.2 境

| 境 | 送信 | 受信 |
|---|---|---|
| 初め | burst ごとに `begin(Burst)`．状態も乱数も burst の中だけ（他の burst の拒否や取消で変わらない） | `start_rx` と RM-25 の再開で `begin(Start)`．`dc_notch` は状態を保つ（§6.3） |
| repeat の継ぎ目 | 定常の一周期を保存する（§6.1．`fir` も）．継ぎ目で reset しない | — |
| switch（MR-42），続く burst | 新しい burst は `begin`．前の記憶は引き継がない（Ceiling：`m` sample の過渡．`fir` も） | — |
| Stop の cut，EOB | 保存した出力を切るだけ．EOB の後の尾はない（Ceiling．`fir` の尾も） | Stop で終わる |
| overflow（RM-17） | — | 計算しない欠落の後に `begin(Overrun)`（head も戻る．今どおり）．`dc_notch` は保つ |
| sequence error（RM-18） | — | 計算しない一 block の後に `begin(Gap)`．状態を保つかは段が決める（`dc_notch` は保つ） |
| link が満ちて捨てる（RM-38） | — | 計算してから捨てるので，状態はそのまま |
| head（MR-35） | — | 段は head の間も流し，出力を 0 にする |
| RF 前段 | 境はない：過去は Medium が保存された送信を引く（burst の外は None，EOB の後も窓の中なら値．§8.4） | 同じ（`hear` の窓） |

### 7.3 決定性と失敗

- 段の乱数は `StageContext.rng` だけ：`SimRng::new(seed, "sim.stage/<radio>/tx/<c>/<i>/<origin>")`（送信．`origin` は burst の最初の sample の label）と `"sim.stage/<radio>/rx/<c>/<i>"`（受信）（SE-6．S1a で決めた）．`i` は列の位置（段を挿すと後ろの名が変わる．Ceiling）．RF 前段は `key` と `draw`（§8.5）．
- 段の出力が有限でなければ，ModuleError で Run を止める．quantizer は NaN を黙って 0 にし，飽和にも数えないため（`crates/ezsdr-hostmem/src/lib.rs:87-101`）．panic は KC-30（`06:394`）で Run の失敗になる．無限 loop は守れない（Ceiling）．
- 段は lock の外で呼ぶ．利用者の crate は `po_11` の外にある（`A/tests/governance.rs:191-205` は workspace の crate を名で並べる．例の `lab.*` は `ezsdr-acceptance` の中なので入る）．守るのは作者で，`ezsdr_sim::stage::check(impl, params)` が二つの instance，乱な分け方，同じ入力の再実行を比べる（RF 前段には §8.5 の乱な順の比べ）．hash は作者の label（NX-3 と同じ Ceiling）．

## 8. 外部 RF 段の口（RF 前段，C2）

### 8.1 要件と答え

owner の構成：LFTX/LFRX で，USRP の一つの channel が外部 mixer の LO を出し（別の stream で出しっぱなし），別の channel が IQ を出す（burst が来ては去る）．Ez-SDR は外部の RF 段の模擬を作らない（きりがない）．代わりに利用者が Rust で radio の RF 前段を書ける口を作る．owner は v3 の carrier（channel ごとに一つの周波数）を特化と見て一般化を求め，Medium が保存された過去を読むことで記憶を持つ点から窓を求め，信号の積分（start からの記憶）は諦めた（RF 段の模擬では使わない）．

| 要件 | 答え |
|---|---|
| 同じ radio の別の channel の状態（送信中か，値，周波数）を読む | `rf.tx(c, k)`：送信 channel c の値（gain と LO 位相を掛けた値）と実の周波数．burst の外は None．tune は空の stream でだけ変わり，次の burst の初めから効く（note 47）ので，None から値への変わり目が burst の始まりと tune の変更 |
| 記憶（mixer の後の FIR，memory polynomial，LO の立ち上がり） | 窓 W：c 自身の clock で k sample 前（0 ≤ k ≤ W）．Medium と同じく状態を持たず，保存された過去を読む |
| 時間で変わるふるまい（利得，予定した切り替え，random walk） | `rf.at()`（Run の root の瞬間）の関数．乱数は `draw(key, n)` で t の純関数にできる |
| 両側帯，像，LO 漏れ，spur，逓倍 | `radiate` が port ごとに成分〈値，周波数〉の list を返す |
| 受信の外部 mixer（像は共役で入る．LFRX の雑音は mixer の後） | `receive` が `air.hear(f, k)`（周波数 f で聞こえる path の和）を組み合わせて，その channel が自分の周波数で見る値を返す（RF 前段がないときの path の和と同じ意味）．雑音は今どおりその後に一回 |
| 決定的 | 確定した値（CH-9）だけを読む純関数．呼ぶ順と回数に依らない（§8.5） |
| LO の channel 自身は coupling を書かなければ放射しない | 成り立つ（CH-4：path は coupling だけ）．ただし `couplings` を書かない env file では既定の radio tx0→rx0 0 dB が残る（§2）ので，例は必ず書く |
| 組み込みは最小 | trait 一つと入力の型二つ，環境の鍵一つ（`frontend`），登録の種類一つ，保持の規則一つ．組み込みの RF model はない（例は `lab.iq_mixer`） |

### 8.2 形

```rust
/// 一つの成分：複素の baseband の値と，その搬送波の実の周波数（`Radiated` と同じ中身）．
#[non_exhaustive] #[derive(Clone, Copy)] pub struct Tone { pub value: Iq, pub frequency_hz: f64 }
impl Tone { pub fn new(value: Iq, frequency_hz: f64) -> Tone }
/// 同じ radio の送信 channel を読む口（中身は非公開．method は後で足せる）．
pub struct Rf<'a> { /* … */ }
impl Rf<'_> {
    pub fn at(&self) -> RootInstant;                              // 読む瞬間（Run の root 時刻）
    /// 送信 channel c が c 自身の clock で k sample 前（0 ≤ k ≤ window）に放射していた値．burst の外は None．
    pub fn tx(&self, c: u16, k: u32) -> Option<Tone>;
}
/// 受信 channel の前の空中（中身は非公開）．
pub struct Air<'a> { /* … */ }
impl Air<'_> {
    /// 周波数 f の受信機が聞く path の和（雑音の前．門と回転は Medium）の，この受信 channel の clock で k sample 前．
    /// f が有限でなければ，この評価は失敗する（MR-45．値は Iq::ZERO）．
    pub fn hear(&self, f: f64, k: u32) -> Iq;
}
pub trait FrontEnd: Send + Sync {
    /// 読む過去の深さ（sample）．送受で一つ．prepare で一度読む．上限 65 536．
    fn window(&self) -> u32 { 0 }
    /// port（送信 channel の番号）の出口が rf.at()（port の格子の点）に放射する成分．out は空で渡る．既定は素通し．
    fn radiate(&self, port: u16, rf: &Rf, out: &mut Vec<Tone>) { out.extend(rf.tx(port, 0)); }
    /// 受信 channel が rf.at()（antenna の瞬間）に自分の周波数で見る値（path の和と同じ意味．雑音の前）．既定は素通し．
    fn receive(&self, channel: u16, own_frequency_hz: f64, rf: &Rf, air: &Air) -> Iq { air.hear(own_frequency_hz, 0) }
}
#[non_exhaustive] pub struct FrontEndContext { pub key: u64, pub tx_channels: u16, pub rx_channels: u16 }
// 登録：StageImpl { id, hash, make: Make::FrontEnd(…) }（§7.1）
// 乱数：ezsdr_sim::draw(key, n) は SimRng::new(seed, "sim.frontend/<radio>") の n 番目（0 から）と同じ bit
```

- 環境：`sim.radios.<radio>.frontend = {"model", "hash", …param}`．radio に一つ（channel ごとの鍵はない）．鍵は C で schema に入る．
- `port` は coupling の `tx_channel`（送信 channel の番号．MR-31 の検査のまま：`M/lib.rs:2910-2914`）．RF 前段のある radio の port は送信 stream が要る（prepare の MR-44．§4.4）．`radiate` は port の格子の点ごとに呼ぶ（§6.2）．RF 前段のない radio は今と同じ bit．
- Medium は `radiate` を呼ぶ前に `out` を空にする（前の呼び出しの成分が混ざらない．Neon M1）．`Iq::ZERO.unit()` は `Iq::ZERO`（0 で割らない．`unit` の doc と test で pin）．
- `Rf`，`Air` を不透明な型にするのは，closure や公開の欄は trait の署名に出て，後で足すと利用者の impl が全部壊れるため（R1-b）．利用者が作る `Tone` は `Tone::new` で作る（`#[non_exhaustive]`）．
- `make` は radio の channel の数を受け取るので，範囲外の port の param を prepare で拒める．
- `radiate` と `receive` には既定（素通し）を付けた．受信だけ，送信だけの RF 前段は片方を書かない．既定は RF 前段がないときと同じ値（test で pin）．

### 8.3 どこで呼ぶか

- **Medium の `field` の中**．Medium は自分の lock の中で，受信 channel に入る path，送信の radio の RF 前段，受信の radio の RF 前段と transmitter，雑音の σ を集めて放す（今の `S/channel.rs:370-386` と同じ形）．RF 前段はどの lock も持たずに呼ぶ．`rf.tx` は呼ぶたびに plan の lock を取って放す（`M/channel.rs:214-215`）．利用者の code が Mock の lock の中で走ることはない（R1-d は消える）．
- **送信**：path ごとに，送信の radio に RF 前段があれば port の格子の点 `n` ごとに `radiate(port, rf, out)`（`rf.at() = s_n`．S1b は `t_n ≤ a` の最後の点，S2 は窓 `N_p(a)` の点．§6.2）を呼び，成分ごとに門と回転（S2 は核も）を通して和に足す．なければ今の `radiated`．
- **受信**：受信の radio に RF 前段があれば，`receive(c, f, rf, air)`（`rf.at() = a`）の値を path の和の代わりに使う．`air.hear(f′, k)` は同じ path の和を周波数 f′，瞬間 `a − k·T_r`（`RxGrid.period`）で求める．どちらの場合も雑音は後で一回引く（CH-5 の列は RF 前段の有無で変わらない）．
- **入れ子**：`receive → hear → radiate`（同じ radio の loopback では同じ instance）．深さは二まで．Medium の lock は入れ子にならない．
- **登録と join**：MockRadio が prepare で `make(params, &FrontEndContext { key, tx_channels, rx_channels })` を呼び，`window()` を読み（65 536 を超えれば MR-44），`join` に RF 前段を渡す（CH-6）．channel mode の radio は送信 stream がなくても `TxShared` を作って join する（`M/lib.rs:2953-2957`）ので，受信だけの RF 前段も自分の送信 channel を読める．instance は Run ごとに `make` が作る．
- **時計の口**（Astra M4，Neon B1(2)）：S1b で `field` に `RxGrid { period, delay }` を，`Transmitter` に `grid(c) -> Option<TxGrid { origin, period, delay }>` を足す．どれも真の root tick の有理数（`RootInstant` と Kernel の `Rational`）．門の rate，`hear` の `a − k·T_r`，S2 の点と予算に使う．Mock は S4 の前は名目の値（`period` は stream の比，`delay` は `D·比`．publish はもう比を持っている：`M/lib.rs:809`）を，S4 では装置の時計を写した真の値（`T·G/(G+p)`．`d` は affine なので真の時刻でも等間隔：§12.1）を渡す．**`field` と `Transmitter` の署名は S4 で変わらない**．S4 が変えるのは Mock が渡す値だけ．

### 8.4 過去（窓）

- `rf.tx(c, k)` は `radiated(c, at, k)`：c 自身の clock の label `j = ⌊(at − origin)/ratio⌋ − D_c − k`（`M/channel.rs:223` に `− k`）．一つの送信 stream の segment は Run の間一つの clock（MR-32 `09:215`）なので，k は曖昧でない．時間では引かない：`minus_ticks` は整数 tick だけで（`S/channel.rs:148`），周期が tick の整数倍でない clock（`11:133` の 1000/3）では ZOH の境が一つずれる．
- 境は今の lookup のまま（`M/channel.rs:224-231`）：burst の前と gap は None．**EOB の後も `j − k` が burst の中なら値**なので，FIR の尾が RF に出る．switch（MR-42）をまたげば古い segment へ進む．Stop の cut の前の値は残る．repeat は `(j − k − start) % len`．
- `air.hear(f, k)` は antenna の瞬間 `a − k·T_r`（`RxGrid.period`．受信 stream の rate は Run の間一定：RM-21 `07:293`．S4 でも真の period なので正確：§12.2 #25）．
- k は 0 から W まで．k < 0（先読み）は作らない（S2 の予算を食う）．k > W と範囲外の c は Run を止める（§8.7）．黙って None にしない：捨てた後の値は reclaim の時期で変わる．
- W は送受で一つ（`window()`．既定 0，上限 65 536．200 MS/s で 328 µs，1 MS/s で 65 ms）．

### 8.5 確定，決定性，乱数

- **確定（CH-9）**：ZOH（S1b）では，RF 前段の `radiate` は port の格子の点 `s_m` で呼ばれ，`s_m ≤ x = a − δ_p ≤ a < now`（δ_p = 0 なら `x = a`）．`rf.tx(c, k)` の label は `⌊(s_m − o_c)/T_c⌋ − D_c − k`（k ≥ 0）なので，どの channel でも読む値は `now` より前に放射された値で，確定している（CH-9(1) は transmitter 全体の規則で，burst の開始，Stop の cut，switch はどれも `now` 以後：`11:92-94`．switch は新しい segment の start で古い segment を終える：`M/channel.rs:100-104`．一つの transmitter が radio の全 channel を持つ：`M/lib.rs:2953-2957`）．`hear(f, k)` の瞬間は `a − k·T_r ≤ a < now`（k = 0 で等号）．C の plan review で直した（2026-12-20）．
- **S2 の先読み**：予算 `B_p = min_c τ_c + τ_p + τ_rx`（§6.2．真の時刻）の min は，RF 前段のある radio では stream のある送信 channel の上．**LO を IQ より高い rate で流すと IQ の核が縮む**（R1-c．x3xx の送信 path delay は rate によらず 45 sample：`R/x3xx.rs:213`．LO が 200 MS/s なら 225 ns で，IQ 1 MS/s では送信 1 sample 未満なので ZOH）．LO は定数の波形でよいので，IQ と同じ stream か IQ 以下の rate で流す（例と KL 新 E に書く．Manifest の `window_ticks` と `zoh` に出るので黙ってはいない）．
- **純関数**：`radiate` は path ごと，点ごと，受信 channel ごと，`hear` ごとに何度も呼ばれ，呼ばれる順は単調でない（受信は channel が外側の loop：`M/lib.rs:818-820`）．読むのは確定した値だけなので，**確定した sample の値と，読む radio ごとにどの評価が失敗するか**は呼ぶ順と step の順に依らない．Run の終わりの名（どの radio の失敗か）は step の順の最初（MA-30 `05:288`．§8.7）．
- **乱数**：`key` は `SimRng::new(seed, "sim.frontend/<radio>")` の初期状態（`seed XOR fnv1a64(name)`：`S/lib.rs:167-174`）．`<radio>` は `sim.channel` の noise と同じ fragment の id．`draw(key, n)` はその stream の n 番目の値で，SplitMix64 は状態が定数ずつ進むだけなので O(1)（`:177-183`．`SimRng` の列と同じ bit を test で pin）．新しい乱数器ではない（S3 `08:54`）．順に引く `SimRng` は渡さない（呼ぶ順が単調でない）．random walk は n を `rf.at()` から決めれば t の純関数になる．
- **memo cache**（条件つきで可．trait の doc に書く．Ez-SDR は cache の枠を作らない）：(1) 値は引数だけで決まる，(2) `Mutex` を使う（`Sync` が要るので `RefCell` は compile で落ちる），(3) `tx`/`hear` を呼ぶ間 lock を持たない，(4) 大きさは作者が抑える，(5) 鍵は操作（`radiate`／`receive`），port か channel，瞬間，`receive` では周波数．瞬間は `RootInstant` の値で比べる（約分されないので `(num, den)` を鍵にすると同じ瞬間が別の鍵になる：CH-3 `11:65`．`Ord` で `BTreeMap` の鍵にする），(6) 窓の外か範囲外を読んだ評価の値は入れない（二度目は読まずに返り，誤りが消える．§8.7 の latch は読んだときだけ立つ）．
- **lock の注意**（trait の doc）：loopback の coupling では `receive → hear → radiate` が同じ instance で入れ子になる．利用者が自分の `Mutex` を持ったまま `tx`/`hear` を呼ぶと，std の `Mutex` は再入しないので黙って止まる．検出できない．
- **検査**：`ezsdr_sim::stage::check`（§7.3）が RF 前段に，瞬間を乱な順で二度引いて bit が同じこと，出力が有限であること，窓を守ること（`k = W` は通り，`k = W + 1` と `c = tx_channels` は落ちる）を見て，同じ instance で `receive → hear → radiate` の loopback を一回呼ぶ（(3) を破る自己 deadlock は check が返らないことで見える）．(1) を破る偽の memo はここで拾う．S2 の test は，上限のある本物の memo cache を loopback に通し，同じ瞬間を違う周波数で引いても値が混ざらないことを見る．

### 8.6 保持（CH-12）

- **Medium の `horizon`**：RF 前段のある radio X では，送信 channel の horizon を channel によらず「X のすべての port から出る path の（受信の floor − 遅延）」と「X 自身の受信の floor」の最小にする（`Unknown` は保つ側）．coupling のない LO も，IQ が聞かれている間と X の受信が読む間は残る．`reclaim_tx` は horizon を聞くだけなので変えない（`M/lib.rs:2725-2731`）．RF 前段のない radio は今と同じ量を捨てる（test で pin）．
- **送信の窓**：`retire` と `fold` で channel c の読む label から `W + e_c` を引く（`TxPlan` に `lookback`．`M/channel.rs:125,147`）．`e_c = ⌈T_max/T_c⌉`，`T_max` は X の送信 clock の比の最大（arm で全 stream の clock が決まる：`M/lib.rs:3426-3443`），`T_c` は c の比．`radiate(q, …)` は port q の格子の点 `s_m` で呼ばれ，`h − T_q < s_m ≤ x`（h は horizon）なので，`rf.tx(c, k)` の label は `⌊(h − o_c)/T_c⌋ − D_c − W − ⌈T_q/T_c⌉` まで下がる（C の plan review で見つけ，Astra が独立に導出．2026-12-20）．計算は比の交差積を u128 で，`i64` に入らなければ飽和（全部を保つ側），`W + e_c` は i64 の飽和加算で u32 に狭めない．timeline も label `j − k` の瞬間で読むので，fold も同じだけ下げる．
- **受信の窓**：`read_floor(…, delay + W)`（`M/lib.rs:2752`）．floor が下がれば相手の radio の horizon も下がる（`S/channel.rs:340-355`）．`field` の CH-12 の assert（`:375`）はそのまま通り，`hear` の瞬間にも同じ assert を置く．
- **出しっぱなしの LO**：repeat は一周期だけを持つ（`M/channel.rs:231`）ので，窓の追加の記憶はない．有限の burst は end の後 W sample 長く残る．
- **保持の量は時間で決まる**（Astra M3．§19 Q-V5-4）：送信 channel が持つのは，最も遅れた読み手の floor から今までの時間 `(now − floor) + W_r·T_r + τ_p + τ_c + (W_x + e_c)·T_c + W_p` に当たる sample（`floor` は最も遅れた読み手が窓を引く前の read の cursor で，読み手が公開する floor（MR-35）は `W_r·T_r` だけ低い（窓を二度数えない）．`W_r` は最も遅れた読み手の窓で，RF 前段のない読み手は 0．`W_x` は送信の radio X の窓で，RF 前段のない X は `W_x = e_c = 0`．`e_c·T_c < T_max + T_c`：port の一周期と一 sample．`W_p` は S2 の核の半幅で C では 0） と，segment を丸ごとしか捨てない分（`M/channel.rs:131-161`）．W を受信の sample で数えるので，**遅い受信 × 速い送信で大きくなる**：x3xx の受信の最低 rate（200 MHz / 2040 ≈ 98 kS/s：`R/x3xx.rs:53-60`）で W = 65 536 なら 0.67 s で，その間の送信 200 MS/s は 1 channel あたり約 1 GiB（`f32` の組で 8 byte：`M/channel.rs:71`）．`ideal` の受信 1 kS/s と送信 1 MS/s では 65 s で約 500 MiB．**1 GiB は上限ではない**：`ideal` の受信は 1 Hz から（`R/channels.rs:497-498`）なので窓の時間に上限はない．coupling の `delay_ns`（2^62 まで）も同じ仕組み（`read_floor(…, delay)`）で同じ量を今すでに持つ．W の上限は 65 536 sample のまま（owner Q-R1′-3，Q-V5-4）で，時間では縛らない．KL 新 E と KL-19 に式と例（x3xx の最悪で 1 channel あたり約 1 GiB，`ideal` に上限なし）を書き，C で測る（速い送信と遅い受信，有限の burst，切り替えの繰り返し）．memory が尽きれば process が落ちる（今の長い `delay_ns` と同じ）．
- **RM-41 には効かない**：RM-41 は stream の未再生の予約を record で数え（`07:426`，`M/lib.rs:2868`），`retire` を呼ぶのは `reclaim_tx` だけで，`TxPlan` だけを触る（`M/lib.rs:2725-2731`）．保持の遅れは記憶を W sample 分増やすだけで，`tx_booked_bytes` の拒否は変わらない．
- CH-12 の文に一文足す（RF 前段のある radio では horizon の定義が変わり，floor は窓を含む）．v3 §8.6 の「CH-12 の文は変えない」は，規則を MockRadio の中に置いた v3 だけの話．

### 8.7 失敗

- **何が失敗か**：窓の外（k > W），範囲外の channel，有限でない値か周波数（返した `Tone`，`receive` の値，`hear` に渡した f），有限の `Tone` でも足した直後に受信の和が有限でなくなること（その `Tone` を返した RF 前段に latch する．owner 2026-12-21．RF 前段のない Run は変えない．文は `MR-45: sim.radios.<radio>.frontend (<model>) gave a tone at port <q> that makes the received sum not finite`）．`Rf` と `Air` は誤りを返さず（`tx` は None，`hear` は `Iq::ZERO`），**`field` の一回の評価に一つの latch** に最初の誤りを書く．その評価の中で作る `Rf` と `Air` は，入れ子（`receive → hear → radiate`）も含めて同じ latch を共有する．利用者が値を捨てても latch は消えない（Neon M1，Astra M1）．`field` は latch が立てば誤りを返し，読んだ radio の受信の publish が ModuleError で Run を止める（MR-45．文は RF 前段の radio と model を名指す）．`field` を呼ぶのは受信の publish だけで，publish は `Result` を返す（`M/lib.rs:797-900`）．Fable の案（Medium が覚え，RF 前段の radio が次の step で止める）より短く，Run がその前に終わる穴がない．
- **止まった radio は利用者の code を二度と呼ばない**：受信の cursor は publish が成功したときだけ進み（`M/lib.rs:762`），cleanup の `stop` は `advance` で同じ block をもう一度出そうとする（`M/lib.rs:3127-3137`）．そのままでは同じ評価がもう一度走り，panic なら二度目の panic になる．MockRadio は「受信が失敗した」印を publish の前に立てて成功で降ろし（panic でも印は残る．`catch_unwind` は要らない），印が立っていれば `advance`，`stop`，`stop_at` は `field` を呼ばずに受信を止め，`rx_finish` と `release(Floor::Never)` まで進んで誤りを返す（今の `stop_at` は `emit_rx_until(…)?` で `rx_finish` と release より前に抜ける：`M/lib.rs:1598-1611`）．
- **誰の名で終わるか**（Astra M2）：確定した sample と，読む radio ごとにどの評価が失敗するかは step の順に依らない（§8.5）．同じ round で二つの読む radio が MR-45 で失敗すれば（または別の radio の普通の step の失敗と重なれば），Run の終わりの名は step の順（pass，role，instance id）で最初に失敗した radio で，RF 前段の失敗なら名指されるのは読む radio（MA-30 `05:288`，`K/coordinator/stepping.rs:16-26,186-203`）．同じ round の別の radio の device loss は名を奪わない（KC-32 の帰結．Mock の規則ではない）：`apply_faults` は device loss を event にするだけで，Policy はその後の drain で反応する（`stepping.rs:178-203`，`pipeline.rs:1390-1404`）．MR-45 は `Failed` をその場で求め，KC-32 は最初の終わりを保つので，Run は step の順によらず `Failed { KC-30: <読んだ radio>: MR-45: … }` で終わり，`DEVICE_LOST` の event は Manifest に残る（Policy の Stop は `also` に）．前の版の「device loss も含めて順の最初」は誤り（C の plan review，Astra B1，Neon M2．owner 2026-12-20 に前提の訂正として了承）．v4 の「step の順に依らない」は言い過ぎだった．KL 新 E に Ceiling として書く．Kernel は変えない．
- orderly の Stop の中の最後の publish（`M/lib.rs:1598-1602`）で起きれば，KC-30 の stop の失敗（CleanupFailure）になる．Manifest には残る．
- panic：KC-30 で読んだ radio の step の失敗（名は読んだ radio．Ceiling）．instance は Run ごとに作るので，毒された `Mutex` は Run と一緒に消える．
- prepare：`make` の拒否，`window()` > 65 536，stream のない port は MR-44（§4.6）．
- C の test（brief へ）：普通の失敗，abort，orderly の最後の publish での失敗，panic の四つで，利用者の code が失敗の後に呼ばれないこと（呼ばれた回数を数える），`rx_finish` と release が走ること．値を捨てる RF 前段（`let _ = rf.tx(9, 0)`）でも止まること．二つの読む radio の MR-45 で終わりの名が MA-30 の順の最初であること．同じ round の device loss では順によらず MR-45 が勝ち，`DEVICE_LOST` の event が Manifest に残ること．

### 8.8 例：`lab.iq_mixer`（`ezsdr-example-server`）

```rust
/// 外部の IQ mixer（例であって約束ではない）．LO の channel が放射している間，IQ の channel を LO＋IQ の周波数に載せる．
/// IQ の不整合が像（LO−IQ）を，LO 漏れが LO の周波数の成分を作る．mixer の後の filter は載せた側帯に掛ける因果な FIR
/// （IQ の channel の clock，baseband 等価の taps）．LO は窓の中で一定とみなす（出しっぱなしの DC の repeat）．
/// make は lo ≠ iq，どちらも tx_channels 未満，taps は 1 個以上の有限の [re, im] でなければ Err（prepare の MR-44）．
struct IqMixer { lo: u16, iq: u16, g: f64, mu: Iq, nu: Iq, leak: Iq, taps: Vec<Iq> }
impl FrontEnd for IqMixer {
    fn window(&self) -> u32 { self.taps.len() as u32 - 1 }
    fn radiate(&self, port: u16, rf: &Rf, out: &mut Vec<Tone>) {
        if port != self.iq { return; }                                   // RF の出口は IQ の port（LO の port に coupling は書かない）
        let Some(lo) = rf.tx(self.lo, 0) else { return };                // LO が OFF：何も出ない
        let l = lo.value.unit() * self.g;                                 // LO の位相と変換利得
        out.push(Tone::new(self.leak * l, lo.frequency_hz));             // LO 漏れ（IQ が止まっていても）
        let (mut f, mut y, mut x0) = (None, Iq::ZERO, None);              // 割り当てなし（点ごとに呼ばれる）
        for (k, h) in self.taps.iter().enumerate() {
            let Some(t) = rf.tx(self.iq, k as u32) else { continue };
            if k == 0 { x0 = Some(t.value); }
            if *f.get_or_insert(t.frequency_hz) == t.frequency_hz { y = y + *h * t.value; }  // 一番新しい搬送波の sample だけ（tune の境の前は足さない）
        }
        let Some(f) = f else { return };                                  // 窓の中に IQ がない
        out.push(Tone::new(self.mu * y * l, lo.frequency_hz + f));       // 載せた側帯（EOB の後は FIR の尾）
        if let Some(x) = x0 { out.push(Tone::new(self.nu * x.conj() * l, lo.frequency_hz - f)); }  // 像
    }
    fn receive(&self, _: u16, own: f64, rf: &Rf, air: &Air) -> Iq {     // 同じ LO で下げる IQ demodulator
        let Some(lo) = rf.tx(self.lo, 0) else { return Iq::ZERO };       // LO が OFF：雑音だけ
        let l = lo.value.unit() * self.g;
        self.mu * l.conj() * air.hear(lo.frequency_hz + own, 0) + self.nu * l * air.hear(lo.frequency_hz - own, 0).conj()
    }
}
```

```json
"sim.channel": {"couplings": [{"tx": "radio", "tx_channel": 1, "rx": "radio", "rx_channel": 0, "gain_db": -40.0}]},
"sim.radios": {"radio": {"frontend": {"model": "lab.iq_mixer", "hash": "lab.iq_mixer 1", "lo_channel": 0, "iq_channel": 1,
  "gain_db": -6.0, "imbalance_db": 0.2, "imbalance_deg": 1.5, "lo_leak_dbc": -35.0, "taps": [[1.0, 0.0], [0.04, -0.01]]}}}
```

- tx0 は LO（DC の repeat を別の stream で出しっぱなし．tune は LO の周波数．coupling なし），tx1 は IQ の burst で `f_LO + f_IQ` に上がる．tx1 は coupling の port なので送信 stream に入れる（§4.4）．その格子は arm からあるので，最初の IQ burst の前も LO 漏れが出る（§6.2）．rx0 は同じ LO で下げる外部 mixer の後の LFRX で，`f_LO + f_rx0` を聞く．`f_IQ = f_rx0` なら Δf = 0 で，LO の位相は送受で打ち消し合う（共有の LO の loopback．実機と同じ形）．`couplings` は必ず書く（書かないと既定の tx0→rx0 0 dB で LO が受信に入る）．LO の stream は IQ と同じか低い rate で流す（§8.5）．
- 受信の復調器の出力の DC（LO 漏れが自分の受信に入った分など）は LFRX の ADC の 0 Hz に来るので，実機では X300 の DC 補正が消す（出力では `−own`）．模擬では消えない（tune 0 なら `dc_notch` を手で書く．N2，KL 新 A．INFERRED：LF の実機は未確認）．例の doc に書く．
- FIR は一番新しい IQ の sample と同じ搬送波の sample だけを足す（窓の中で IQ の tune が変わると，古い搬送波の分は落ちる．例の簡略で，doc に書く）．
- `mu = (1 + a·e^{jφ})/2`，`nu = (1 − a·e^{jφ})/2`（Q の枝を `−a·Q·sin(ωt + φ)` とした変調器から出る．不整合がなければ mu = 1，nu = 0．像の比は `|nu/mu|²`）．向きは例の doc に書く．受信の不整合は送信と同じ param を使い，FIR は載せた側帯だけに掛ける（像には掛けない）．どちらも例の簡略で，分けたければ param を足す．`receive` が返すのは LFRX が自分の周波数（DDC の tune）で見る値：復調器の出力 `mu·E·conj(l) + nu·conj(E)·l`（E は f_LO の周りの RF の包絡）のうち，+own の成分．
- test（`ezsdr-acceptance` の中）：LO が OFF なら受信は雑音だけ，ON なら IQ が聞こえる．IQ が止まっている間も，最初の IQ burst の前も LO 漏れが聞こえる．受信だけの RF 前段（`radiate` を書かない）．`make` が空の taps，`lo = iq`，範囲外の channel を拒む．像の強さが `|nu/mu|²`（RF 前段のない受信機を `f_LO − f_IQ` に置く）．EOB の後 W sample まで尾が聞こえ，その後は消える．LO の repeat を多くの round の後でも読める（保持）．stepping の順を入れ替えても同じ bit．`check` が通る．Python の test を `python/tests/test_example_server.py` に一つ（env は test の中で書く．新しい Python の例は作らない）．

### 8.9 書けるもの，書けないもの（KL 新 E）

書けるもの：
- 記憶のない RF 段：IQ と DSB の mixer（両側帯），像（送信は IQ の不整合，受信は共役），LO 漏れ（IQ が止まっていても），LO が OFF のときの IF の素通り，spur（m·LO ± n·IF），逓倍 LO（N·f_LO と位相の N 乗），LO の強さで変わる利得，同じ radio の channel をまたぐ合成と乗算．
- 窓 W までの記憶：mixer の後の FIR（側帯ごとに違う形も），RF 側の memory polynomial と Volterra，LO の立ち上がりの過渡（LO の channel を振り返る），整数 sample の遅延（USRP と mixer の間の cable）．
- 時間：`rf.at()` の関数で変わる利得と予定した切り替え，`draw` による t の純関数の random walk（repeat の周期で繰り返さない位相雑音，送信の mixer の雑音）．

書けないもの（KL 新 E）：
1. 入力の無限の記憶（IIR，start からの積分，本当の feedback AGC，熱の履歴）．窓で打ち切った近似だけ（owner は信号の積分を諦めた）．
2. 上限 65 536 sample を超える記憶．
3. 非因果（中心に置く）の RF filter．群遅延は loop の遅延に足される（測った loop 遅延は外部の段を含まない：§13）．
4. 別の radio の送信を読むこと（二台を一つの radio にまとめる：KL-16，KL-50）．port の数が送信 channel の数を超えること（MR-31 の検査を変えれば入る）．
5. 受信の雑音の整形（雑音は `receive` の後に一回．色は受信の段で付ける）．
6. EOB の後の RF の尾は電波に出るが，MockRadio の burst の記録と event には出ない．
7. 成分の帯域は port の rate とみなす（門と核）．非線形で広がる spur も port の帯域で門を通る（INFERRED．S2 の brief で決める）．
8. LO を IQ より高い rate で流すと IQ の帯域制限の核が縮む（§8.5．Manifest の `window_ticks` と `zoh`）．
9. 予約時の段（`gain_table`，`fir`，`pa_table`）は自分の channel の tune で引き，RF の周波数では引かない．RF の周波数で変わる特性は RF 前段の param で書く．
10. 守れないもの：無限 loop，lock を持ったままの再入（止まる），cache の増えすぎ，利用者の crate の `HashMap` や壁時計（`po_11` の外．`lab.*` は中）．panic の名は読んだ radio．
11. 外部 mixer の構成と LFTX/LFRX は実機で一度も走らせていない（KL-6）．Mock の送信の LO 位相は Run の間一定（MR-34）で，実機の LF の位相（`random_unless_timed_tune`：`R/x3xx.rs:341`）は確かめていない．
12. 保持は時間で決まる：送信 channel は最も遅れた読み手の，窓を引く前の read の cursor から今までの送信 sample に，読み手の窓 `W_r` 受信 sample（読み手に RF 前段がなければ 0），自分の窓 `W_x` 送信 sample と port の一周期（自分に RF 前段がなければ 0），path の遅延を足した分を，segment の単位で持つ（§8.6 の式）．x3xx の最悪（受信 約 98 kS/s，W = 65 536，送信 200 MS/s）で 1 channel あたり約 1 GiB．これは上限ではない：`ideal` に上限はない．coupling の `delay_ns` も同じ仕組み．
13. 同じ round で二つの読む radio が RF 前段で失敗すれば（または別の radio の普通の step の失敗と重なれば），Run の終わりの名は step の順（role，fragment 名）で最初に失敗した radio で，RF 前段の失敗なら名指されるのは読む radio であって RF 前段の radio ではない（MA-30．§8.7）．別の radio が同じ round に報告した device loss は名を奪わない（KC-32 の帰結：Run は MR-45 で `Failed`，`DEVICE_LOST` は event に残る）．失敗する読み手自身の device loss は，その失敗の round では配られない（step が先に失敗し，失敗の印がその後の fault の処理を止める）．確定した値と，読む radio ごとの失敗は順に依らない．
14. coupling の port は送信 stream が要る（§4.4）．stream に入れない channel から LO 漏れだけを出すことはできない．放射するのは mixer の IQ の channel の port だけなので，その coupling を書く（例：`iq_channel` が 1 なら TX1 → RX0）．LO の channel からの coupling は何も運ばない．
- 注：標準の server の Profile の coupling は TX0 → RX0 の 0 dB を明示したもので（`catalogue.rs:330`），`sim.channel: {}` の `couplings` は空（Profile の継承，空の `couplings`，mixer の出力の port を区別する）．足りない coupling や無用な coupling に拒否は足さない．例に書く．

### 8.10 退けた案

| 案 | 理由 |
|---|---|
| v3 の carrier（channel ごとに `(f_eff, k)` を一つ） | 一つの周波数しか返せず（両側帯，像，IQ が止まっている間の LO 漏れが書けない），owner が特化と見た．口を `radiated` の中に置くので利用者の code を plan の lock の中で呼び（R1-d），受信に `field_through` が要った |
| 素描（radio の送信関数と，受信 channel ごとの「周波数と係数」） | 送信側は採った．受信の係数では共役（像）が書けず，成分と coupling の対応（port）がない（`36-rf-mouth-alternatives.md` P8，P9） |
| 記憶のある RF block（状態を持つ streaming の block．案 D） | 共通の格子，cache，止まっている間の状態，repeat の毎 sample の計算が要り，規模は 3 倍前後．得るのは無限の記憶だけで，owner は諦めた．後で二つ目の種類として足せる |
| passband の実信号（案 E） | 1 GHz の root tick で GHz の搬送波を表せず，速さも合わない |
| 過去を時間（ns）で引く | 周期が tick の整数倍でない clock で ZOH の境が一つずれる（§8.4） |
| channel ごとの W，受信だけの窓 | 鍵が増える．要るときに足せる．受信の窓を後にすると CH-12 の floor を二度触る（owner Q-R1′-2） |
| 先読み（k < 0） | S2 の予算を食う．中心に置く filter は Ceiling |
| 窓の外は黙って None | 捨てた後の値は reclaim の時期で変わる（決定性が壊れる） |
| 順に引く `SimRng` を渡す | 呼ぶ順が単調でないので，結果が順で変わる |
| 失敗を Medium が覚え，RF 前段の radio が次の step で止める（Fable の案 C，C2） | `field` の誤りを読んだ radio に返すほうが短く，決まった sample で出て，Run が先に終わる穴がない（§8.7） |
| `Rf::tx`，`Air::hear` が `Result` を返す | 利用者が値ごと捨てれば誤りが消える．latch は捨てられず，trait の署名も軽い（§8.7） |
| 送信 channel の格子を最初の segment で知るまま（今の `ChannelModel.clock`） | 最初の burst の前に格子がなく，LO 漏れの点も S2 の予算も決まらない（Astra B1．§6.2） |
| 予約時の段に別の channel を読ませる，周波数の列を予約時に宣言する，組み込みの宣言的な mixer，`PathStage` で mixer を書く | v3 のまま（予約時には LO のその後の予約，Stop の cut，loss が決まっていない．Vocabulary に式を約束する．P10） |

### 8.11 Kernel，Medium，凍結

- Kernel：変えない．
- Simulation Vocabulary の crate（`ezsdr-sim`）：`FrontEnd`，`Rf`，`Air`，`Tone`，`FrontEndContext`，`draw`，`join` に RF 前段，`field` に `RxGrid` と誤り（評価ごとの latch），`Transmitter::grid`，`horizon` の最小，`Transmitter::radiated` に `back`．規則は新しい CH-14 と，CH-4，CH-6，CH-8，CH-11，CH-12，SE-6 に一文ずつ．MockRadio は新しい MR-45（`make` を呼んで `join` に渡す，`field` の誤りを ModuleError に）と，保持の一文を規則の家ごとに：MR-32（retire の `− W`），MR-33（timeline の fold の `− W`），MR-35（read floor の `+ W`）．W の上限と `make` の拒否は MR-44．
- 凍結：C と S2 は順（N1＋N4）で凍結の前に入る．時計の口（`RxGrid`，`Transmitter::grid`）は S1b で真の時刻の形で入るので，S4 は Mock が渡す値と新しい鍵だけを足す（owner Q-V5-2）．v4 では S4 が `field` の引数の意味（名目の比 → 写し）と `reference_ppm` の意味（LO だけ → LO と sample clock）を変えていたので，N4 の「残りは足すだけ」は S4 で崩れていた（`sim` の model の変更は新しい版：C2 `11:114`．Vocabulary を壊す変更は major：Vision `01-purpose-and-core-boundary.md:196`）．
- Fable の R1-a〜d：a は §8.9 で多くが書けるになった．b は不透明な `Rf`/`Air` で消えた．d は §8.3 で消えた．c だけが残る（§8.5）．

## 9. 組み込みと data

| model | 側 | data | 段 |
|---|---|---|---|
| 回転，門，遅延の位相，`phase_deg`，`frequency_shift_hz`（ずれと固定の外部 LO の変換．平行移動だけ），時計の口（`RxGrid`，`Transmitter::grid`．名目の値） | path，装置の LO | 数 | S1b |
| 帯域制限の核 | path | なし（半幅の既定は S2 の bench で決める） | S2 |
| `loop_delay_samples`，`tx_delay_samples`，`rx_delay_samples`，`gain_table`（`points[{frequency_hz, gain_db, db, deg}]`） | 装置 | 表 | S1a |
| `iq_imbalance`（`amplitude_db`，`phase_deg`．MATLAB `iqimbal` の向き），`dc_offset`（tx だけ．LO 漏れ，gain の前，`[re, im]`），`pa_table`（tx，gain の後．`rows: [[in_dbfs, gain_db, phase_deg]]`．点の `gain_db` が `u` の基準），`dc_notch`（rx．数なし．opt-in），`fir`（送受．`{lookup, center, points[{rate_hz, frequency_hz, taps: [[re, im], …]}]}`．受信は `center` 0） | 装置 | 表 | S3 |
| `frontend` の口（組み込みの RF model はない） | radio | 利用者 | C |
| `reference_ppm`（LO と sample clock に同時に），`time_offset_ns` | radio | 数 | S4 |
| 例（`ezsdr-example-server`）：`lab.memory_polynomial`，`lab.phase_noise`，`lab.iq_mixer` | 利用者の段と RF 前段の例 | param | U，C |

受信の `dc_offset` は作らない（X310 は既定で DC を消すので測れず，入れれば実機より汚くなる）．LO 位相を周波数の表にはしない（tune は untimed で，位相は tune ごとに乱数：KL-3，MR-34）．fading は作らない（静的な多重路は coupling を並べて書く）．

## 10. lookup と数え方

- `points` を持つ組み込みは `lookup` が必須（Q3）．利用者の段と RF 前段の param はその model のもので，数えない．
- 点は，使う軸（`frequency_hz`，`gain_db` の一つか二つ）の**矩形の格子**でなければ validate で拒否する．
- **`fir` は rate ごとに別の表**（N3）：`rate_hz` は完全に一致する点だけを使い（stream の rate と `rate_hz` をどちらも整数 Hz に丸めて比べる．Q8 の `loop_delay_samples` の鍵も整数 Hz の文字列なので，丸め方を揃える．x3xx の rate は 200 MHz/N で，送信 1 MS/s 以上では隣の rate と約 5 kHz 以上離れる：`R/x3xx.rs:20,79`．ほかの radio は INFERRED），補間しない．その rate の点の中で `frequency_hz` を `lookup` で引く．tap の数と `center` は同じ rate の点で同じ．合う rate がなければ段を飛ばして（素通し）`impairment_outside` に数える．
- `nearest`：軸ごとに一番近い点（等距離なら小さい側）．`linear`：軸ごとに線形（二軸は双線形）．度は短い弧で，`[re, im]` は成分で補間する．`fir` は tap ごとに複素の線形補間（周波数応答の線形補間と同じ）．`pa_table` は隣の点の表をそれぞれの `u` で引いて出力を補間する（点ごとの `in_dbfs` の列は違ってよい．点の中では狭義に増える．Neon m1）．外はその軸の端の点（外挿しない）．
- 数える（`ezsdr.radio.mock.stats`）：`impairment_interpolated`（どこかの軸で点の間にあり，外はない）と `impairment_outside`（どこかの軸で外，または `fir` に合う rate がない）．数えるのは引くときに一回：送信は burst ごと，受信は segment の初めごと，遅延は stream ごと．`pa_table` の振幅の軸は曲線そのものなので数えない（端の行の保持は飽和）．周波数は tune 後の 1 Hz の格子で比べ，測る道具は実際に tune した値を書く．

## 11. 速さ

S2 の最初の commit で，今の sample ごとの費用（lock，`Vec`，`powf`．`S/channel.rs:369-405`）を 20 行の bench で測る．費用の式（受信 1 sample，path 一つあたり．Neon M2）：

- RF 前段がない：窓の点の数 `K ≈ 2W_p/T_c + 1` 回の `radiated` と積（x3xx の予算 45 送信 sample では K ≤ 91）．
- 送信の radio に RF 前段：`hear` の回数（受信の radio に RF 前段がなければ 1）× K ×（`radiate` の中の `rf.tx` の回数）回の `rf.tx`．`lab.iq_mixer` は `hear` 二回，`rf.tx` は W + 2 回．`rf.tx` は一回ごとに plan の lock，segment の逆順の走査，`powf`，`sin_cos`，timeline 三本を払う（`M/channel.rs:214-244`）．
- **使い回し**（S2）：Medium は読む radio ごとに `radiate` の結果を（送信 radio，port，点 n）の鍵で持ち，`hear` の二回目と，隣の受信 sample と重なる窓の点では呼ばない（純関数で確定済みなので値は同じ．大きさは窓の点の数）．使い回せば `radiate` は受信 1 sample あたり約 `max(1, M)` 回（M は decimation の比）．
- 例（INFERRED）：`rf.tx` 一回 50 ns，W = 64，M = 10，x3xx の予算なら，使い回しなしで受信 1 sample あたり約 0.6 ms，使い回しで約 33 µs（1 MS/s の受信で実時間の約 33 倍）．

送信の段は予約時に一度だけ計算し，大きな waveform は chunk で流す（halo．§6.1．`M/channel.rs:285` の 2 GiB の注意と同じ）．束で読む口（lock 一回で W 個）は `Rf` の中だけで後から足せる（trait は変わらない）．KL-19 には C で式と例の暫定の一行を書き，S2 で測った数字に直す．費用は実装の後に測る（owner Q-R1′-3）．

## 12. 装置の時計（Q5′）の検証

### 12.1 形

`d(V) = V·(G + p)/G + o`．`V` は Engine の真の時刻（1 GHz の tick），`G = 10^9`，`p` は `reference_ppm` を ppb に丸めた整数，`o = time_offset_ns`（整数 tick）．`p` と `o` は Run の時計に対する相対値（P1）．`d` と `d⁻¹` は正確な有理数（CH-3）．LO も同じ `p` から `f·(1 + p/G)` とする（CFO と SCO が同じ ε になる）．装置の中の判定は名目の比のまま装置の時刻で行い，外へは装置の label をそのまま出す．

Medium へ渡す時計の口（§8.3）は真の時刻：`d` は affine なので，名目の period `T` の装置の格子は真の時刻でも等間隔で，`TxGrid { origin: d⁻¹(origin), period: T·G/(G+p), delay: D·T·G/(G+p) }`，`RxGrid` も同じ形（`Rational` に収まる：分子と分母は u64 の中．§12.4 の 5）．S4 が変えるのはこの値だけで，`field` と `Transmitter` の署名は変わらない．

round `V` で装置に渡すものは二つ：**装置の今** `n(V) = ⌈d(V)⌉`（判定，置く所，切る所）と，**効果の上限** `n(V+1) − 1`（自分が予定した効果を当てる最後の label）．受信の publish は常に `n(V)` 未満まで．ずれがなければ両方 `V` で，今の `advance(u)` と同じ bit になる（pin する）．

### 12.2 判定と計算の一覧

v3 で全 23 行の出典を読んだ（VERIFIED）．#13，#16，#17，#18，#23 の出典の行を直した．v4 で RF 前段の二行（#24，#25）を足した．v5 で #25 の式を直した（v4 は label と時刻を混ぜていた．Astra M7）．

| # | 判定・計算 | code／spec | 時計 | Kernel から見えるもの | CH-9／CH-12 |
|---|---|---|---|---|---|
| 1 | 今の読み（`time.now(root)`，`step(until)`） | `M/lib.rs:1007,3011,3053,3129,3184` | 境：真の `V` から `n(V)`，`n(V+1)−1` | なし | §12.3 |
| 2 | arm の送信 origin（`lattice`，MR-9） | `M/lib.rs:3021-3026`，`R/timeline.rs:417-420` | 装置，名目の比 | origin は label．比が名目なので KC-15 の L は今のまま | 影響なし |
| 3 | start の LATE_COMMAND（MR-11） | `M/lib.rs:3046-3125`，`09:124` | 装置（`sync_end = n(V_arm) + startup_latency`） | requested，applied は label | 影響なし |
| 4 | RM-25 の再開（cut＋lead，ready＋lead，分子の倍数） | `R/timeline.rs:584-610` | 装置，名目の比 | 名目の origin | 影響なし |
| 5 | 送信の lead，window，issue，`ordinary_k`，`sync_k`，`place_untimed` | `M/lib.rs:1828-1847,2159-2300` | 装置（`n(V)`） | 予約の瞬間は label | 置く所 ≥ `n(V)+lead` ≥ `d(V)`：真 ≥ `V` |
| 6 | TIME_ERROR，send-asap の遅れ | `M/lib.rs:1297,2297-2302` | 装置 | `late_by` は装置の時間 | 影響なし |
| 7 | RS-19 の untimed（`at = V_now + lead`） | `04:184-186`，RM-15 `07:177` | Kernel が真の今で作り，装置は label として読む | 速い装置では過去になり RM-15 が ordinary に置く．遅い装置では ε の絶対値 × t だけ後に出る | 影響なし |
| 8 | KC-19 の plan 時の lead | `…/coordinator/pipeline.rs:852-865` | Kernel（真） | 速い装置では通っても装置で遅れうる（§12.4） | 影響なし |
| 9 | `rx_head`（比から decimation） | `M/lib.rs:1736-1739` | 名目の比 | 今のまま（ずれた比の 24→2 は起きない） | 影響なし |
| 10 | `closed_short_gap`，`rx_wait_ticks` | `R/staging.rs:259-262`（`M/lib.rs:2867`），`M/lib.rs:949` | 名目の比 | 今のまま | 影響なし |
| 11 | 受信の publish（MR-14） | `M/lib.rs:734-901`，`09:133` | label `< n(V)` ⇔（label は整数）`< d(V)` ⇔ 真 `< V` | 遅い装置の遅れは `εt` で増える（実機どおり） | CH-9(2) を保つ |
| 12 | 受信の fault（overflow，sequence error，`T0 + at_ns`） | `M/lib.rs:929-977`，MR-20 `09:167` | 装置．効果の上限で当てる | label | 当てる所 ≥ `d(V)` |
| 13 | device_lost と送信の cut | `M/lib.rs:1540-1541`，MR-20 | 装置 | label | 切る所 ≥ `n(V)` |
| 14 | held burst を開く（timeline を burst の初めに） | `M/lib.rs:2602-2705,1262-1270` | 装置．`start ≤ n(V+1)−1` の round で開く | なし | その round で `start ≥ n(V)`：受信はまだ読んでいない（今の「`v_floor(start)` に起きる」の一般形） |
| 15 | tune の timeline と LO 位相（MR-34） | `M/lib.rs:1315-1351` | 装置 | なし | 14 と同じ |
| 16 | Stop（送信の cut，受信を今まで，drain の起床） | `M/lib.rs:1563-1620` | 装置の今 `n(V)`．受信は `n(V)` 未満を出し `n(V)` で切る（整数 label なので間に sample はない） | `ended_at` は label | 保つ．drain の起床は真の `V` |
| 17 | 起床（`schedule_wakeup`） | `M/lib.rs:1003-1073` | 境：効果 `x` は真の `⌊d⁻¹(x)⌋`，label `L` の publish は `⌊d⁻¹(L)⌋+1` | なし | どちらも `> V`（InPast にならない） |
| 18 | 受信 antenna の瞬間 | `M/lib.rs:822` | 境：`d⁻¹(label − D_rx·T)` | なし | Medium は真の時刻 |
| 19 | 送信の `radiated(at)`（`j`，timeline は label で） | `M/channel.rs:213-244` | 境：`d(at)` から `j` | なし | 送信の変化は antenna で ≥ `V + D_tx·T` |
| 20 | 床（`read_floor` → `release`，`horizon` → `retire`，`fold`） | `M/lib.rs:2725-2765`，`M/channel.rs:117-161,185-198` | 境：`release` は `d⁻¹`，`retire`，`fold` は `d` | なし | 単調なので床は上がるだけ（CH-12） |
| 21 | Replay の link（`link_free_at`，`replay_floor`，`replay_unissued`）と lease | `M/lib.rs:1848,2096-2128`，MR-43 `09:251` | 装置．Mock は lease を持たない | なし | 影響なし |
| 22 | SC-23a の変換 | `02:250`，TM-4 `01:137` | 名目の比で正確 | 名目 | 影響なし |
| 23 | capture の `at`，`next_at`，capture の timeout | HD-10 `10:44`，`python/ezsdr/session.py:640-700,1286-1293` | capture は label で比べる．`next_at` と timeout は Kernel の真の今 | ε の radio では Session の今と装置の今が `εt` ずれる（§12.4） | 影響なし |
| 24 | RF 前段の `rf.tx(c, k)` | `M/channel.rs:223`（`− k` を足す） | 境：`d(at)` から label `j − k` | なし | k ≥ 0 なので #19 と同じく確定 |
| 25 | RF 前段の `air.hear(f, k)` の瞬間 | §8.4 | 境：受信 label `L − k` の antenna の瞬間は `d⁻¹(s(L) − (k + D_rx)·T_rx) = a − k·T_r`（`s(L)` は label `L` の装置の瞬間，`T_r = RxGrid.period = T_rx·G/(G+p)`．`d` は affine なので exact） | なし | floor は label で W 下げてから `d⁻¹`（#20） |

### 12.3 CH-9 と CH-12 の論証

- **受信**：round `V` で出す label `L` は `L < n(V)`．`L` は整数なので `L < d(V)`，真の瞬間は `d⁻¹(L) < V`．
- **効果**：round `V` で新しく当てる効果は `n(V) ≤ x ≤ n(V+1) − 1 < d(V+1)` なので，真の瞬間は `[V, V+1)`．置く所と切る所は `≥ n(V) ≥ d(V)`．
- **起床**：効果 `x` には `x < d(V+1)` となる最初の round（真の `⌊d⁻¹(x)⌋`），publish には `⌊d⁻¹(L)⌋ + 1`．
- **落とし穴が二つ**：今の `advance` は効果の候補の tick まで受信を出す（`M/lib.rs:2602-2705`）が，二つの上限では受信は常に `n(V)` 未満まで．また「`⌈d(V)⌉ ≥ x` の最初の round で当てる」形は，真の `[V−1, V)` の変化を round `V` で当てうる（CH-9(1) 違反）．効果の上限には `d(V+1)` を使う．
- **S2 の核**：予算 `B_p` は真の遅延（`TxGrid.delay`，`RxGrid.delay`）で数える（§6.2）．名目の `D·T` で数えると，ε > 0 の装置では真の遅延が `G/(G+p)` 倍短いので `W_p` が真の予算を超え，未確定の sample を読む（Neon B1(1)）．
- **CH-12**：`release` の床は装置の床を `d⁻¹` で，`horizon` から送信の sample へは `d` で写す．単調なので約束は上がるだけ．RF 前段の保持（§8.6．送信は label で `− W`，受信の floor は label で `+ W`）も同じ写しで成り立つ．
- **Medium は真の時刻**：遅い装置の受信も真の `V` の直前を読むので，伝搬路に `ε·t` の過去は要らない．

### 12.4 条件と見え方

1. **`ideal` では成り立たない**：sample の瞬間が分数なので `[d(V), ⌈d(V)⌉)` に label が入り，Stop の cut と publish の上限が食い違う．→ `ideal` で `reference_ppm` ≠ 0，`time_offset_ns` ≠ 0 は prepare で拒否する（どちらも S4 から．MR-44．P3）．
2. **実機に対応がない（P1）**：実機の一つの Run では送受が基準を共有する（v3 の §1 の 1）．`reference_ppm` と `time_offset_ns` は，Run の時計（Authority．実機の装置 0 と同じ立場の radio が 0）に対する相対値と定義する．基準の違う二台は，実機では別の Session（別の process，別の「今」）でしか動かない．KL 新 B に「模擬だけ」と書く．
3. **Session の今との差は物理**：Kernel の今は Engine の真の時刻で，一つしかない．ε ≠ 0 の radio では `next_at`，`after()`，capture の timeout，RS-19，KC-19 が装置の今と `εt` ずれる（`python/ezsdr/session.py:640-700,1286-1293` は `status["now"]` を使う）．一つの Run に時計を二つ入れれば必ず出る差で，実機なら二つの Session の今の差に当たる．見え方（Fable P2）：速い radio では，`after(x)` の送信が `εt > lead` で LATE になる（`next_at` の 50 ms の余裕では，1 ppm で約 14 時間後，100 ppm で約 8 分後）．capture の `at` が装置の過去なら，最初に届いた block から始まる（HD-10 `10:44`）．遅い radio では配達が `|ε|t` 遅れ，capture の既定の timeout（n/rate＋1 s）に 100 ppm で約 2.8 時間後に当たる．LATE の文では原因が分からないので，MR-11 の文は変えず，KL 新 B に症状として書く（S4）．
4. **offset と start（P4）**：`|time_offset_ns| ≥ start lead` は prepare で拒否する．それ未満でも，正の offset が start lead − startup latency を越えると MR-11 で LATE になる（物理どおり）．
5. **算術**：定義域（§4.4）の中で考える：範囲（S4 の brief の前に決める）を仮に |ppm| ≤ 1000 とすれば `|p| ≤ 10^6`（算術の限界 −10^6 < ppm < 10^6 でも `|p| < 10^9` で `G + p` は 1 以上 2^31 未満．傾きは正），遅延は 65 535 以下（限界 2^32 未満）．分母は最大で約 2^60（受信の真の瞬間を送信の装置の瞬間へ二度写す），i128 の分子は Run の長さ約 2^67 tick まで足りる（INFERRED．checked で越えれば ModuleError）．格子の period `T·G/(G+p)` は Kernel の `Rational`（u64 の分子と分母．u128 で約分：`crates/ezsdr-kernel/src/time/rational.rs:47-66`）に収まる．`horizon` は溢れると `Unknown` を返して送信の retire が止まる（CH-12）ので，S4 の test に長い Run の `horizon` を一つ入れる．

### 12.5 KL-50 と二台

二つの radio は別の ε と offset を持てる（Q7）．一つの radio の装置は基準と clock を共有するので一つ（KL-16）．KL-50 の一定の時刻差は，同じ写像の `o` を装置ごとに持てば表せる：stream は一つの timekeeper に住む（RM-39 `07:408`）ので，判定は stream の装置の時計で閉じる．ただし `advance` は全 stream に一つの上限を使っているので，装置ごとの上限に分ける作業が要る．今は鍵を作らない（後へ）．基準の違う装置（配線の誤り）は装置ごとの ε が要るので表さない．

### 12.6 test の oracle（Fable P2）

一つの radio の自己 loopback は，次の四つがそろえば ε と offset に対して bit が変わらない（Astra M7 で狭めた）：(1) 送受の label の予定（burst，tune，Stop，fault）が固定，(2) model が時刻に依らない（`rf.at()` や，時刻から n を決める `draw` を使う RF 前段を含まない），(3) 送受の実の周波数が等しい（Δf = 0），(4) `τ_p = 0`．受信 label `L` の antenna の瞬間 `d⁻¹(s(L) − D_rx·T)` を同じ `d` で戻すと，送信 label は `L − D_rx − D_tx` になり，S2 の核は無次元の exact な比 `(a − t_n)/T_c` と `T_c/T_r` から計算するので ε で変わらない．ε が効くのは radio の間，`τ_p` の位相，時刻に依る model，Δf ≠ 0 の回転だけ．S4 の参照 model の test に使う．S4 の test にもう一つ：時刻に依る RF 前段（`rf.at()` で利得を変える）では bit が変わり，その値が別に計算した真の瞬間（`d⁻¹` を独立に書いた参照）と合う．

## 13. 測る側（`python/tools/measure_device.py`）

`simulation_then_hardware.py` と `timed_loopback.py` を土台に，測った Run の Manifest の `device` 行（UR-30 `18:607`）から serial を写して profile を書く．`python/examples` には置かない（EA-18 `16:206`，`v58_10`）．**書くのは組み込みの段だけ**（標準の server で読めるように．P10）．`reference_ppm`，`time_offset_ns`，`frequency_shift_hz` は書かない（loopback で測れない．P5．S4 の前の Mock は前の二つを知らない鍵として拒む）．

| 特性 | 測り方 | 書く所 |
|---|---|---|
| loop 遅延（rate ごと．送受は同じ rate） | chirp の相関．peak は一周期の中で探すので，周期を遅延より長くする（`python/examples/timed_loopback.py:38-39`）．送信は 1 MS/s から（`R/x3xx.rs:79`）なので，400k/500k の昔の値は測り直せない | `loop_delay_samples` |
| 帯域内の形（端の落ち，ripple） | 同じ chirp の相関から loop の応答を取る．peak（loop 遅延）を `center` に置き，0 Hz で 1 に正規化した taps にする．**正規化の値は DC の bin で取らない**：受信の DC 補正が約 30 Hz の幅を消す（§6.3）ので，DC から Δ（小信号の tone と同じ Δ．≫ 30 Hz）離れた bin の応答で割り，DC の近くの bin は応答の推定から除いて外の bin から埋める．だから `fir` に notch は入らず，notch は `dc_notch` で一度だけ数える（Astra M8．INFERRED：帯域内の形は ±Δ の間で平らとみなす．M2 で別の capture と比べる）．rate ごとに測り，点に `rate_hz` を書く（N3） | 送信の `fir`（loop 全体．遅延と平らな利得を二重に数えない） |
| 小信号の複素利得（周波数，送信 gain，受信 gain） | 小振幅の tone．基準点の値から両 gain を引いて coupling へ，基準からの差を送受の `gain_table` へ（片方を振る間はもう片方を固定） | coupling，`gain_table` |
| 送信の LO 漏れ，送受の IQ | 受信を Δ ずらして tune する（Δ は notch の幅 約 30 Hz より十分大きく）．送信の像は送信 LO の反対側に，受信の像は受信 LO の反対側に出て分かれる | tx `dc_offset`，`iq_imbalance` |
| 受信の DC 補正 | 測らない（UHD の既定 on を記録する） | `dc_notch`（LO のある board だけ．LFRX/BasicRX は利用者が tune 0 のとき手で書く：N2．§6.3） |
| 受信の雑音 | 送信なしの分散を入力に換算する | `noise_dbfs`（radio に一つ．Ceiling） |
| PA の AM/AM，AM/PM | 振幅を段々に上げた tone ÷ 小信号．受信 gain を 3 dB 下げても曲線が動かない（受信の圧縮でない）ことを確かめる．**送信 gain を二つにして測り，`u` の上で曲線が重なるかを見る**（PA が gain の後にあるかの確認．P9．重ならなければ記録し，点ごとの表はそのまま正しい） | `pa_table` |
| 記録 | UHD の version，校正 file（path と sha256）と `ignore-cal-file`，受信 DC 補正（既定 on），装置と board の serial と slot，測った Run の selector | `source`，`chain`，`bindings` |

- **loopback では測れない**（KL 新 D）：DC の近く（notch の幅）の loop の応答，基準のずれの絶対値（GPSDO か別の装置が要る），遅延と filter の送受の分け方（Q8．受信 rate が違う Run の誤差も．§4.1），位相雑音（送受の LO が基準を共有するので相関分が消え，下限になる），受信の DC（notch が消す），周波数ごとの LO 位相（KL-3），温度，帯域外の spur．外部の RF 段（外部 mixer）も測らない（範囲外．§8）．
- **RF の安全（手順の形だけ．値は owner）**：裸の USRP の loopback は今の規則どおり（送信の前に owner が ≥ 30 dB を確かめる．配線ごと，日ごと）．外部 PA の鎖は，道具が鎖の宣言（鎖の最大出力，減衰量，減衰器の定格）を読み，`最大出力 − 減衰 ≤ 受信の上限` かつ `最大出力 ≤ 定格` でなければ送信しない．受信の上限は bench の値として owner が M1 の brief で決め，鎖ごとに確かめてから送信する．

## 14. 忠実さの比べ方（§59 との関係）

- 指標：遅延（sample で一致），小信号の複素利得（測定に使わなかった周波数と gain で，dB と度），帯域内の形，像と LO 漏れ（dBc），PA（AM/AM と AM/PM の振幅にわたる RMS），雑音（入力換算の dBFS），利用者の script（EVM，BER，同期の誤差）．
- 別の日，別の振幅，別の波形で比べる．許容差は bench の値（M2 で owner が決める）．CI の gate にはしない．「模擬のほうがきれい」な不一致は重く読む．道具は server の build と測る script の revision を記録する．
- §59 は envelope の片側比較で，RF は envelope ではない（V§13 規則 3）．段と RF 前段は sample の値と周波数だけを変える．Q8 の適用値と Q5′ の時計は `sim.radios` を書いた Run だけで動き，parity の test はそれを書かないので変わらない．capability は宣言値のまま（§4.1）なので，Description と実測を比べる parity（`R/measurement.rs:323,389`）も変わらない．

## 15. 既存の約束との照合

| 規則 | どう |
|---|---|
| CH-4，C3，C4，C10，KL-17 | 門は帯域の重なりで成分ごと，sample ごとに判定，回転，遅延の位相，`phase_deg`（S1b），帯域制限の核（S2），RF 前段の成分と `hear`（C．CH-4 に一文） |
| CH-6，CH-8，CH-9，CH-12 | `Transmitter::grid`（arm からの格子．S1b），`join` が RF 前段を受け取る，`radiated(channel, at, back)`（C）．区間の点を成分つきで返す口，核の予算（真の遅延．RF 前段のある radio は stream のある送信 channel の最小），`horizon` を `⌈W_p⌉` tick 下げる（S2）．RF 前段の保持：`horizon` は RF 前段のある radio で全 port と自分の受信 floor の最小，floor は窓を含む（C．CH-12 に一文）．装置の時計の二つの上限と床の写し（S4） |
| CH-10，CH-11，SE-1，SE-6，C2 | `channel.v1.json` を変え，`radios.v1.json` を足す．check に `sim.radios`（CH-13）．段の乱数の名と `sim.frontend/<radio>`（SE-6），RF 前段の乱数（CH-11 に一文）．版は上げない（AGENTS §6）．C2（model の変更は `sim` の新しい版：`11:114`）は凍結から効く．凍結前の変更は spec 11 の Changes の表に書き，KL-28 に一行足す（§16） |
| 新しい CH-14 | RF 前段（§8）：Medium が呼ぶ所，窓，確定，乱数，失敗，lock の注意 |
| RM-23，RM-30，MA-10〜12，MR-32，MR-33，MR-35 | 模擬の上書きは Mock が遅らせる量だけを変え，capability は宣言値のまま（RM-23 に一文．RM-30，MA-10〜12 は変えない．§19 Q-V5-1），Manifest に適用値（Q8）．RF 前段の保持：MR-32 の retire と MR-33 の fold に `− W`，MR-35 の read floor に `+ W`（C） |
| MR-11，MR-14，MR-20，RM-25 | 文はそのまま．装置の時刻で読むことを MR-44 に書く（S4） |
| MR-32〜36，新しい MR-44，MR-45 | 段の順，飽和は段の後，`tx_clipped` は段の前．MR-44 は `sim.radios` の prepare と arm の拒否と段の停止．MR-44 に段の `make` の拒否（U），RF 前段の prepare の拒否（W の上限，`make`，stream のない port．C）．範囲は CH-13（validate）．MR-45 は MockRadio の RF 前段の側（`make` を呼んで `join` に渡す，`field` の誤りを ModuleError に，失敗した radio は利用者の code を二度と呼ばず `rx_finish` と release まで進む） |
| MA-30，KC-32 | 同じ round の二つの失敗では終わりの名は step の順の最初（今の規則のまま．KL 新 E に書く．§8.7） |
| NX-3，KC-30，EA-18 | 段と RF 前段の表で照合し，失敗の道は同じ．道具は `python/tools/`．`v58_10` の禁止語に `sim.radios` を足す |
| EA-10，EA-10d，EA-16 | 新しい拒否は今の `RunEnded` の形で上がる（§4.6）．知らない model に NX-3 と同じ形の一行（`connect()` だけ．EA-10d `16:100`．文は着地で owner） |
| PO-11，MA-3（`po_11`，`ma_03`） | 例は `ezsdr-acceptance` の中なので一覧は変えない（`A/tests/governance.rs:92-143,195`） |
| KC-15，TM-13a，V§59 | 変わらない |

## 16. 後からできなくなること

実行中に劣化を変えること（V§65 #38）．時刻で変わる予約時の段（repeat は一周期を保存するので，送信の段の位相雑音は周期で繰り返す．時刻で変わるものは RF 前段に t の関数として書く）．一つの radio の中で装置ごとに違う ε，random walk の drift，周波数と gain で変わる雑音．RF 前段で塞ぐもの：k の単位（読む channel の sample）が利用者の code に入る（時間で引く口は method を足せば入る），W は RF 前段に一つ（分けるのは足せる），先読み（k < 0）はこの形では入らない，無限の記憶（案 D の記憶のある block は別の種類として後で足せる）．伝搬路の利用者 model（`PathStage`）と fading は後で足せる（今の形は塞がない）．`sim.radios` の鍵の範囲（§4.4）は鍵を入れる段で入れる（凍結の後に狭めるのは `sim` の major：通っていた環境を拒む）．`reference_ppm` の意味（LO と sample clock の両方）は S4 で一度だけ入る（owner Q-V5-2）．

**版の注記**（Fable）：C2（`11:114`）は model の変更を `sim` の新しい版にするが，AGENTS §6 は凍結前に版を上げない．だから凍結までは `sim` 1.1.0 が二つ以上の model を指す（Q2 の遅延の位相，門の変更，核，RF 前段）．古い Manifest の bit で再現するには，git の commit と server の binary が要る（KL-28 の Workaround と同じ）．KL-28 の When に一行足す（S1b．model が最初に変わる landing）．版は凍結のときに一度決める．

## 17. Kernel への影響

なし．装置の時計は MockRadio の中で閉じ（§12），KC-15 と TM-13a は変えない（Q5′）．環境は Kernel に不透明で（SB-26），解析したまま Manifest に残る（SB-27）．段と RF 前段の登録は server と `ezsdr-sim` だけ．Medium の RF 前段，`field` の `RxGrid` と誤り，`Transmitter::grid`，`radiated` の `back` は Simulation Vocabulary の crate の中．Q8 の適用値は Mock の中で閉じ，capability，RM-30，MA-12 は変えない（§19 Q-V5-1）．

## 18. 段の分け方

| 段 | 中身 | 規模 | risky |
|---|---|---|---|
| S1a | `sim.radios` の reader・schema・check（CH-13．遅延と dB の範囲），段の trait と組み込みの表，送信・受信への適用と境（§7.2），lookup と二つの計数，`gain_table`，Q8 の遅延（RM-23・MR-32 の文，Manifest の `{declared, applied, source}`，capability は宣言値のまま，`radiated`・`retire`・`fold` が同じ値を読む）．KL 新 A，KL-16 の改訂，KL-20 に `sim.radios` | 約 900 行 | はい（送信の index と retire） |
| S1b | 門（帯域の重なり，成分ごと，点ごと．loop は点ごとの成分の list で書く），回転（`frequency_shift_hz`），遅延の位相，`phase_deg`，時計の口（`field` の `RxGrid`，`Transmitter::grid`．arm で全 channel の格子を決める．名目の値），`frequency_shift_hz` の範囲（絶対値 10^11）．CH-4・C4・C10．KL-17（前半），KL-28 の一行，KL 新 F．`ch_04_*` の 1 ULP の局の test を直す．例 `cfo_estimate.py`（tune をずらす） | 約 670 行 | いいえ |
| U | 利用者の Rust 段：`Config.stages`，`run_process`，validate の照合，`--list-stages`，`check`，`Iq` の演算（`unit(0) = 0`），段の `make` の拒否（MR-44），例 `lab.memory_polynomial` と `lab.phase_noise`（`A/src/lab.rs`，example server に登録），知らない model の Python の一行（EA-10d．`connect()` だけ）．KL-18 に利用者の段の再現 | 約 660 行 | いいえ |
| C | RF 前段（C2）：`FrontEnd`，`Rf`，`Air`，`Tone`，`FrontEndContext`，`Make::FrontEnd`，`draw`，`frontend` の鍵，Medium の `field`（`radiate` は port の格子の点で，`out` を空にして．`receive`，`hear`．雑音は後で一回），評価ごとの latch，失敗した radio の cleanup（利用者の code を二度と呼ばない），`join`，`horizon` の最小，`radiated` の `back`，`retire`・`fold` の `− W`，floor の `+ W`，W の上限と stream のない port の拒否，CH-14，MR-45，CH-4・6・8・11・12，SE-6，MR-32・33・35 の一文，`check`（乱な順，窓の端，loopback），例 `lab.iq_mixer` と test．KL 新 E，KL-19 の暫定の一行 | 約 1,000 行 | はい（保持と確定，lifecycle） |
| S2 | 帯域制限の核：最初に 20 行の bench，CH-8 の窓の口（点ごとの成分．RF 前段のある radio は窓の各点で `radiate`），点と成分ごとの核と素通し，exact な窓と内への丸め，ZOH への戻り，正規化，予算（CH-9．真の遅延．RF 前段のある radio は stream のある送信 channel の最小），`horizon`（CH-12），`radiate` の使い回し，path ごとの `window_ticks` と `zoh` を Manifest に．KL-17（数字），KL-19（数字） | 約 950 行 | はい（床と確定） |
| S3 | `iq_imbalance`，`dc_offset`，`pa_table`（gain の後．点の中で `in_dbfs` が増える），`dc_notch`（opt-in，状態を保つ），`fir`（送受．点に `rate_hz`：N3．repeat は circular，chunk は halo）．KL 新 C | 約 760 行 | いいえ |
| M1 | `measure_device.py`（`fir` を rate ごとに書き，DC の bin で正規化しない，`dc_notch` は LO のある board だけ，PA は二つの gain で），channel を並べる helper，`_common.py` の `bindings`，RF の安全の手順．KL 新 D．bench | 約 660 行 | いいえ（bench は owner の確認） |
| M2 | `compare.py`，忠実さの指標，実機の鎖の記述（`bench.setup`）．bench | 約 400 行 | いいえ |
| S4 | 装置の時計（Q5′）：`reference_ppm`（LO と sample clock に同時に．範囲は S4 の brief の前に owner），`time_offset_ns`，`ideal` と P4 の拒否（MR-44），二つの上限，境の写し，Mock が渡す `RxGrid`・`TxGrid` を真の値に（§12.1），#25，KL 新 B（模擬だけ，Session の今の症状）．**最後に置き，単独で gate**（P1） | 約 920 行 | はい（時刻と確定） |
| 後 | fading と `PathStage`，file 参照（Q4），KL-50 の装置ごとの offset，WASM，別の radio の送信を読む RF 前段，記憶のある RF block（案 D），束で読む口 | — | — |

- **合計 約 6,900 行**（owner 了承．Q-V5-4 の行．v4 の約 6,700 行に対して，C に latch と cleanup と port の拒否 ＋100，S2 に点と成分の和と使い回し ＋50，S1b に時計の口 ＋20，S3 に circular と halo ＋30，ほか ＋0〜10）．9 landing，risky 4 つ．凍結の前の五つ（S1a〜S2）は約 4,180 行．
- **順**（owner N1＋N4）：S1a → S1b → U → C → S2 → S3 → M1 → M2 → S4．C は S1a（reader），S1b（成分ごとの門と回転，格子），U（登録の表）の後．外部 mixer の構成は 4 番目で使える．S2 は C の後なので，核は RF 前段の成分を最初から扱う．S4 はほかの段に依らないので，最後に単独で gate する（P1）．**S1a〜S2（U と C を含む五つ）は凍結の前**（CH-4 の model，`field` と `Transmitter` の署名を変えるので）．S3，M1，M2 は前後どちらでも．**S4 は新しい鍵と Mock の値だけなので凍結の後でもよい**（owner Q-V5-2．N4 の読み替え）．受信 Replay（RX-2 以降）と交互に進め，handoff の凍結までの順に載せる（orchestrator）．
- **鍵は実装する段で schema に入れる**（`frontend` は C，`fir` の `rate_hz` は S3，`reference_ppm` と `time_offset_ns` は S4）．書いても効かない期間を作らないため．範囲も同じ段で入れる．

**KL**（文は landing ごとに owner が決める．番号は landing のときに振る）：

| KL | 中身 | 段 |
|---|---|---|
| 新 A：X310 の受信の DC 除去（実機．P8，N2） | UHD 既定の FPGA の DC 補正が，ADC の 0 Hz の周りの約 30 Hz の幅（時定数 約 5.2 ms）を消す．board によらず全受信 channel で on，DDC の前にあり，stream と無関係に動き続ける．定数の波形や LO 漏れの DC は受信で見えない（B10）．LFRX/BasicRX では出力の `−f_tune` にあり，tune 0 なら出力の DC を消す（INFERRED：LF の実機は未確認）．Workaround：LO のある board（UBX など）では受信の tune を少しずらす．LFRX/BasicRX では受信の tune をずらしても ADC の 0 Hz は動かないので戻らず，信号の側を 0 Hz からずらす（Astra）．Ez-SDR から切る設定はない | S1a |
| KL-16 の改訂 | `loop_delay_samples` の適用値．capability（`path_delay_samples`）は宣言値のまま（実機と同じ）で，適用値は Manifest（Q-V5-1）．loopback の先頭は Mock の節の `applied` を読む（木の値は宣言）．二台の間の誤差は受信遅延の差，受信 rate が違う Run の誤差は `τ_rx(r_r) − τ_rx(r_t)`（§4.1）．送信側の `fir` に loop 全体を書く代償（受信側の周波数特性が PA の前に入る，二台の間では A の受信の形が入る，送受の rate が違う Run では受信の分がずれる） | S1a |
| KL-20 に一行 | `sim.radios` の鍵が output の id なら validate を通り arm で止まる（今の `sim.channel` と同じ） | S1a |
| 新 B：基準のずれと時刻差は模擬だけ（P1） | `reference_ppm` は LO と sample clock に同時に効き，S4 までは鍵がない（Q-V5-2），相対値の定義，実機では別の Session，`ideal` の拒否，Session の今の症状（§12.4 の 3），offset の範囲 | S4 |
| KL-17 の書き直し | 門は帯域の重なり，回転と遅延の位相．S1b から S2 までの間の折り返し（間に U と C が入るので長く残る）．S2 で核の限界の数字（§6.2．補間側の条件も）．PA の帯域外の成長は送信の格子で折り返す．複数の干渉による blocking は表さない | S1b，S2 |
| KL-18 に一行 | 利用者の段と RF 前段の再現は作者が守る（hash は作者の label，利用者の crate の `HashMap` と壁時計は `po_11` の外），段を挿すと後ろの段の乱数の名が変わる | U |
| KL-19 | 速さ：C で式と例の暫定の一行（§11），S2 で測った数字．保持の量（§8.6 の式と例：x3xx の最悪で 1 channel あたり約 1 GiB，`ideal` は上限なし，coupling の `delay_ns` も同じ仕組み．Q-V5-4）も | C，S2 |
| KL-28 に一行 | 凍結までは `sim` 1.1.0 が一つの model を指さない（§16） | S1b |
| 新 F：`frequency_shift_hz` は平行移動だけ（Q-V5-3） | channel の実の周波数に足すだけで，ずれにも固定の外部 LO の変換（例：LFTX 10 MHz＋外部 LO 2.39 GHz）にも使える．スペクトルの反転（下側注入の LO − IF は共役），image，LO 漏れは作らない（RF 前段で書く：§8）．装置が報告する周波数は名目のまま，足した値は環境として Manifest に残る．絶対値 10^11 Hz まで | S1b |
| 新 C：模擬の DC と段の境 | `dc_notch` を書かない Mock は，実機が消す DC を残す（測る道具は LO のある board にだけ書く．LFRX/BasicRX で tune 0 なら手で書き，tune ≠ 0 では書かない：N2）．書いた Mock の notch は出力の DC にあり，Run の最初の segment で 0 から始まる（start の前からある DC と，止まっている間に変わった DC には約 5 ms の模擬だけの過渡）．送信の利用者の段は EOB の後の尾がなく，続く burst の継ぎ目で記憶の長さの過渡が出る（組み込みの `fir` も尾と継ぎ目は同じ）．三つの話を分けるかは着地で owner | S3 |
| 新 D：loopback で測れない量 | §13（DC の近くの応答を含む） | M1 |
| 新 E：外部 RF 段の口（RF 前段） | §8.9（保持の量の式と例，終わりの名，port の stream を含む） | C |

**risky な段の操作の列**：
- S1a：`i144_*` を適用値 ≠ 宣言値で走らせる（Stop の cut と retire が同じ値を読む）．段の有無で，同じ Action 列の admission，時刻，event が一致する（§59）．Spec の `path_delay_samples` の制約は宣言値で照らされる（Q-V5-1）．
- C：(1) 出しっぱなしの LO（別の stream の repeat，coupling なし）と，来ては去る IQ の burst：受信は両方が ON の間だけ `f_LO + f_IQ` を聞き，LO 漏れは LO が ON の間ずっと（最初の IQ burst の前も），像は不整合の大きさで，stepping の順を入れ替えても同じ bit．(2) 保持：coupling のない LO の repeat を多くの round の後でも読める．RF 前段のない radio は今と同じ量を捨てる．W > 0 では有限の burst を end の後 W sample まで読め，その後に捨てる．参照 model は「全部を覚えている送信」（捨てない Transmitter）で，同じ bit になる．保持の量を速い送信と遅い受信で測る．(3) `tx(c, k)` の境：burst の前は None，EOB の後は窓の中なら値，switch（MR-42）をまたげば古い repeat，Stop の cut の前の値，repeat の折り返し．(4) `hear(f, k)`：floor を W 下げても CH-12 の assert が通る（`hear` の瞬間も），RM-25 の再開と overflow の後も．雑音の列は RF 前段の有無で同じ．(5) 失敗：k > W，範囲外の c，有限でない値と周波数で読んだ radio の publish が止まり，文が model と radio を名指す．値を捨てても止まる．止まった後に利用者の code が呼ばれない．prepare の W > 65 536，`make` の拒否，stream のない port．orderly の Stop の中なら CleanupFailure．(6) `check` の乱な順と窓の端．loopback で `receive → hear → radiate` が同じ instance で止まらない（cache のない RF 前段）．
- S2：`ch_09_*` の順の入れ替えを，先読み＝予算ちょうど・同じ round の Stop で．`ch_12_*` を `W_p > 0` で．窓が burst の境（周波数の変わり目）をまたぐ場合．RF 前段のある radio：窓の各点の `radiate`，予算＝stream のある送信 channel の最小で，LO の path delay（時間）が IQ より短いときも確定した値だけを読む，LO が IQ より高い rate のときの縮みと ZOH（Manifest の `window_ticks`，`zoh`）．
- S4：独立な参照 model（真の round の列と装置の label を別に計算する）に対し，ε ∈ {−100, 0, +100} ppm，offset ≠ 0，乱な step の順で受信の bit を比べる．ε = 0 で今の bit と一致する．自己 loopback は §12.6 の四つの条件の下で ε と offset で bit が変わらない．offset による MR-11 の LATE．P4 の拒否．長い Run の `horizon`．RF 前段の `hear(f, k)` の瞬間が装置の label から求まる（#25）．

**段の brief へ回した点と，失敗を先に示す test**（step 0 の再確認はこれで終わり．AGENTS §9．どれも test を先に書いて今の code か素朴な実装で落ちることを見せてから直す）：

| 段 | 失敗を先に示す test | もとの指摘 |
|---|---|---|
| S1a | Spec に `path_delay_samples` = 44 と 45 の制約を書いた Run（上書き 44）が x3xx の実機と同じ受け入れになる．測っていない rate で宣言値に戻り `impairment_outside` が一つ増える．送受の rate が違う Run で鍵が送信 rate．parity の比べが変わらない．Manifest の行．遅延 −1 と 65 536 の拒否 | Astra B3，M5 |
| S1b | 最初の burst の前に `Transmitter::grid` が Some（今は `ChannelModel.clock` が None：`M/channel.rs:91`）．`frequency_shift_hz` の NaN と 10^11 超の拒否 | Astra B1，M5 |
| U | 段の `make` の拒否が MR-44 で prepare に出る．`connect()` の `RunEnded` だけに一行（`run()` には出ない） | Astra（minor），Neon M3 |
| C | 最初の IQ burst の前の LO 漏れ．stream のない port の拒否．受信だけの RF 前段．値を捨てる RF 前段（`let _ = rf.tx(9, 0)`）で止まる．`radiate` の前の `out` が空．`hear(NaN)` で止まる．普通の失敗，abort，orderly の最後の publish，panic で利用者の code が二度呼ばれない（今は `stop` の `advance` が同じ block を出し直す：`M/lib.rs:3127-3137`）．`rx_finish` と release まで進む（今の `stop_at` は `?` で抜ける：`M/lib.rs:1598-1611`）．二つの読む radio の MR-45 で終わりの名が MA-30 の最初，同じ round の device loss では MR-45 が勝つ．速い送信と遅い受信の保持の量．`check` の `k = W`，`W + 1`，`c = tx_channels`，loopback | Astra B1，M1，M2，M3，Neon M1，m2 |
| S2 | 点ごとに成分の数が違う list．素通しの成分と核の成分が同じ点．予算 `0.225`，`0.999`，`1.0`，`1.001`·`T_c`．窓の中の burst の境．上限のある memo cache を loopback に通し，同じ瞬間を違う周波数で引く．bench を最初に | Astra B2，Neon B2(b)(c)，M2，m2 |
| S3 | `center` > 0 と taps > L の repeat が circular で一つの長い配列と bit で等しい（v4 の warm-up では先の `center` sample が 0）．chunk の境．`pa_table` の点ごとに違う `in_dbfs` | Astra M6，Neon m1 |
| M1 | DC の bin で正規化した taps と，off-DC で正規化した taps の差を，notch つきの模擬の loop で見せる | Astra M8 |
| S4 | ε = +1000 ppm，`D_tx = 45`，受信 100 MS/s で名目の予算なら未確定の sample を読む配置．時刻に依る RF 前段で bit が変わり，独立に書いた `d⁻¹` の参照と合う．#25 の式（`a − k·T_r`）．`reference_ppm` の範囲（S4 の brief の前に owner が決める）の端の内は通り外は拒否 | Neon B1(1)，Astra M5，M7 |

## 19. owner の決定（v5 の後）と残る問い

v5 で戻した四つは owner が決めた（末尾の表の Q-V5-1〜4）．本文はその答えで書いてある．**owner に残る step 0 の問いはない**．

- **Q-V5-1（決まった）**：capability は宣言値のまま．適用値は Manifest の Mock の節 `{direction, channel, rate_hz, declared, applied, source}`．RM-23 に「模擬の上書きは Mock が遅らせる量を変え，宣言は変えない」の一文．原則は §4.1．退けた：環境から宣言を作り直す（Spec の `== 44` が模擬だけで通る＝Mock が X310 より緩い），rate ごとの宣言（新しい Radio の鍵）．後で両 Provider が CalibrationArtifact から宣言を変える道（RM-23 `07:279`）は塞がない（Fable）．
- **Q-V5-2（決まった）**：`reference_ppm` は S4 で LO と sample clock に一度に入る．先の決定の読み替え：
  - Q7：radio ごとの `reference_ppm` は S4 で LO と sample clock に同時に入り，S4 までは鍵がない（Q7 の「S1b は LO だけ，S5 で sample clock にも」は取り下げ．外部 LO のずれは Q7′ のまま）．
  - P1：模擬だけの機能（`reference_ppm`，`time_offset_ns`）は S4 にまとめ，最後に単独で gate．「LO の ppm（S1b の一部）は残し」は取り下げ．相対値の定義，KL，`cfo_estimate.py` は tune，はそのまま．
  - P3：`ideal` の拒否は S4 から（文は同じ．`reference_ppm` を読む最初の段が S4 になった）．
  - N4：S4 は新しい鍵と Mock の値だけなので，凍結の後でも足すだけで入る．凍結の前は S1a〜S2 の五つ．
  - CFO は S1b から tune をずらす（実機と同じ script）か `frequency_shift_hz`（模擬だけ）で試す．
- **Q-V5-3(1)（決まった）**：RF 前段のある radio で，coupling の送信 channel がどの送信 stream にもなければ prepare で拒否（MR-44．文は §4.4．最終は着地で owner）．RF 前段のない radio は今のまま無音（env を実験の間で使い回し，`_common.py` の既定 tx0→rx0 もあるので，既存の env と script を拒否に変えない）．
- **Q-V5-3(2)（決まった）**：`lo_offset_hz` は `frequency_shift_hz` に改名し，ずれと固定の外部 LO の変換の両方に使う（平行移動だけ．KL 新 F）．範囲は下の表．範囲を狭めるのは凍結の後は `sim` の major で，広げるのは足すだけ．

| 鍵 | 範囲 | 算術の限界（ここまでは広げられる） |
|---|---|---|
| `reference_ppm`（S4） | S4 の brief の前に決める（鍵は S4 まで無い） | −10^6 < ppm < 10^6（傾き正，`G + p < 2^31`） |
| `loop_delay_samples`，`tx_delay_samples`，`rx_delay_samples`（S1a） | 0〜65 535 の整数（長い経路は `sim.channel` の `delay_ns`） | 0〜2^32 − 1 |
| dB の値（`gain_table`，`pa_table`．S1a，S3） | −400〜400（CH-1 の `gain_db` と同じ） | 有限 |
| `frequency_shift_hz`（S1b） | 絶対値 10^11 以下 | 絶対値 2^53 以下（整数 Hz 部が exact） |

- **Q-V5-4（決まった）**：W の上限は 65 536 sample のまま．保持の量は KL 新 E と KL-19 に式と例で（§8.6）．memory が尽きれば process が落ちる（今の長い `delay_ns` と同じ）．C で測る．退けた：保持の見積もりで拒否（正しい構成も拒む），W を時間で縛る（遅い受信で普通の FIR を拒み，同じ仕組みの `delay_ns` と揃わない）．

**段の brief で決めるもの**（step 0 の問いではない）：`reference_ppm` の範囲（S4 の brief の前に owner）．tune 後の実の周波数を Mock がどう報告するか（S1b の brief で確かめ，名目に揃える．Q-V5-1 の原則の中の確認）．

**landing ごとに owner が見るもの**（今は決めない）：新しい拒否と停止の文と知らない model の一行（§4.6），KL の文（§18．新 C を分けるか），bench の値（M1，M2），**Manifest の行の形**（Mock の節の遅延 `{direction, channel, rate_hz, declared, applied, source}`（S1a），path の核 `{tx, tx_channel, rx_channel, window_ticks, full, zoh}`（S2）．Manifest の schema は owner が決める：AGENTS §9）．

**報告して了承を得た記録の訂正**（Q-V5-4 の行）：
- P8 の「測る道具は `dc_notch` を必ず書く」は，N2（LFRX/BasicRX は tune 0 のとき手で書く）から「LO のある board にだけ書く」になった（§6.3，§13）．
- 規模：N1＋N4 の約 6,700 行は約 6,900 行に，Q-R1′ の C の約 900〜950 行は約 1,000 行になった（§18）．

ほかは orchestrator の決定として記録する（owner が覆せる）：
- v3 からのもの：`dc_notch` の状態を segment の間で保つ（§6.3）．測る道具は LO のある board にだけ `dc_notch` を書く（§13．P8 の記録の訂正：上）．loop の `fir` を送信側に書き，受信の `fir` は因果だけにする（§6.3，§13）．Q8 の rate 違いは数えずに KL に書く（§4.1）．鍵は実装する段で schema に入れる（§18）．
- N3：`fir` の点に `rate_hz`，合わない rate は素通しで数える．rate は整数 Hz に丸めて比べる（§10）．
- RF 前段の細目：失敗は `field` が読んだ radio に返す（§8.7）．`make` に radio の channel の数（`FrontEndContext`）．`Tone`，`Begin`，`Place`，`StageContext`，`FrontEndContext`，`Make` は `#[non_exhaustive]`．保持は Medium の `horizon` の最小と送信側の `− W`（§8.6）．時間で引く口，channel ごとの W，束で読む口は作らない（後で足せる）．`Iq` の演算は `ezsdr-sim` に手で書く．
- v5 で決めたもの：時計の口は真の時刻（`RxGrid`，`Transmitter::grid`．S1b．§8.3）．送信 channel の格子は arm から（§6.2）．S2 の和は点と成分ごとで，素通しも成分ごと，予算は真の遅延，窓は exact で内へ丸め，予算が送信 1 sample 未満なら ZOH（§6.2）．失敗は評価ごとの latch で，失敗した radio は利用者の code を二度と呼ばない（§8.7）．`radiate` の結果を読む radio ごとに使い回す（§11）．`fir` は repeat で circular，chunk で halo（§6.1）．測る道具は DC の bin で正規化しない（§13）．`pa_table` の点ごとの `in_dbfs` は揃えなくてよい（§10）．
- 例の中身：`lab.iq_mixer` は送受の両方（受信は同じ LO で下げる IQ demodulator，不整合の param は共通）．LO は窓の中で一定とみなす．Python の例は作らず，test を一つ（§8.8）．

## 付録：確かめていないこと

code は読んだだけで走らせていない．§12 の論証は紙の上（S4 の参照 model で確かめる）．核の半幅 16 は仮の値（S2 の bench で決める）で，阻止量，速さ，位相の精度，i128 の上限も未確認．v5 で足した INFERRED：S2 の核の正規化（Δf = 0 の原型の重みの和）と，縮めた核の周波数特性（S2 の brief）．`radiate` の使い回しで費用が `max(1, M)` 回に落ちることと §11 の数字（`rf.tx` 一回 50 ns は仮定）．保持の量の式（§8.6．C で測る）．`TxGrid`，`RxGrid` を Mock の中で通す配線（`assemble` が `sim.radios` と medium を MockRadio に渡す形．`crates/ezsdr-server/src/catalogue.rs:156-194` が profile 全体を持つことは VERIFIED）．`fir` を off-DC の bin で正規化するときの「±Δ の間で平ら」の近似（M1，M2 で確かめる）．決めた範囲の値の物理の妥当さ（Q-V5-3）．UBX の中の gain と PA の順（M1 で二つの gain を見る）．DSP の tune で notch がずれる量（UBX は DSP の残りの分，LF は INFERRED）．`dc_notch` の α の写し（DDC を挟む近似）．受信の上限などの bench の値（M1 で owner が決める）．LFTX/LFRX と外部 mixer の構成は実機で一度も走らせていない（KL-6）．RF 前段の費用（§11 の式．実装の後に測る）．S2 の核と RF 前段の成分（port の rate を成分の帯域とみなす）は紙の上．`lab.iq_mixer` の式の向き（例の doc で決める）．owner の実物の mixer の細目（LO の stream の rate，受信も外部 mixer か）は聞いていない．凍結の後の Vocabulary の Rust の署名の縛り．`plan/maintenance/33-radio-generality.md` との照合（段と RF 前段の API に x3xx の値を焼き込まないことで条件を満たす：INFERRED）．

## owner の決定（記録）

| 問い | 決定 | 日付 |
|---|---|---|
| Q0 形 | **案 A で進める**（三か所に同じ stage，`sim.devices`，測った装置 profile，Rust の利用者 model は compile-in，Kernel は最初の段で変えない）．owner の動機：実機の特性を先に測り，それで模擬して試し，最後に実機へ | 2026-12-19 |
| Q1 周波数の門 | **受信帯域の中（差 < rate_rx/2）なら差で回転して聞かせる**．折り返し（帯域外を濾波しない）は一時の Ceiling：帯域制限の resampler（送受の rate 違い，小数の遅延，受信の anti-alias を一つの部品で）を S3 から前へ出して S1b の直後の段に置き，そこで解消する（orchestrator の段の並べ替え，owner 了承．位相雑音・fading・memory polynomial は S3 に残す） | 2026-12-19 |
| Q2 遅延の搬送波位相と `phase_deg` | **常に入れる**（切り替えなし．周波数と遅延の組によって既存の Run の結果が変わるのは凍結前なので受ける） | 2026-12-19 |
| Q3 測った点の外 | **段ごとに `lookup` を必須で書く：`"nearest"`（間も外も一番近い測った点）か `"linear"`（間は線形補間，外は端の点．外挿なし）**．既定なし（書いていない profile は validate で拒否），測定の script が書き出す．周波数と gain に同じ `lookup`．測った点ちょうど以外で動いた回数を `ezsdr.radio.mock.stats` に数える．実行中には拒否しない（Mock だけ止まると同じ script が壊れる）．「かけない（exact）」は owner が不要とした．draft の「黙って周波数は線形・gain は最近傍」は取り下げ | 2026-12-19 |
| Q4 data の置き方 | **最初は JSON に直書き（`sim.devices`・`sim.channel` それぞれ 1 MiB まで）．hash つきの file 参照（`connect(inputs=…)`）は大きな tap 列が要るとき（S3 の fading と一緒に前倒しもありうる）** | 2026-12-19 |
| Q5 凍結前の TM-13a | **一文と Kernel の test 一つを凍結前に足す**（「比は Provider が決める．模擬の装置は root の時間でずれた rate の比を宣言してよく，Kernel はそれを Vocabulary の rate と照らさない」．test：名目と違う比を宣言・登録でき，Manifest の rate が root ÷ 比）．「Kernel のコードはすでに受ける」は review で確かめる | 2026-12-19 |
| Q6 装置 profile の形と記録 | **env JSON と同じ一ファイル．`measured` は「測った RF の鎖」：`chain`（usrp，外部 PA，外部 RF board，減衰器などの自由記述の一覧．Mock は読まない）．段ごとに任意の `source`（何から作ったか：実測，datasheet，Rust model）を書けて，USRP 単体の段の後に外部 PA の段を足す組み方ができる．実機の BindingProfile にも任意で同じ形の鎖の記述（例 `bench.setup`）を書け，比べる道具（M2）が照らす．Manifest は今のまま（environment の逐語）**．owner の指摘：外部 PA・外部 RF board を付けることがある．外部 PA の鎖を測るときの減衰量は M2 の手順で鎖ごとに書く | 2026-12-19 |
| Q7 基準のずれの鍵 | **radio ごとに `reference_ppm` 一つ**（S1b は LO だけ，S5 で sample clock にも）．外部の RF board が自分の LO を持つときのずれは `reference_ppm` に入れず，送受の段の列に「周波数をずらす段」（Hz か ppm）を一つ足して表す（Q6 の鎖の考え方）．loopback では ppm の絶対値は測れない（KL） | 2026-12-19 |
| Q5′ SCO（Q5 の決め直し．Astra B1/B2，Fable M1，Neon B-1/M-4：ずれた比の SampleClock は KC-15 の LCM で T0 が数百秒飛ぶ・arm が溢れる，RM-25 の格子，後段 decimation の分子上限，sample index の丸め，さらに真の rate が sigmf・`next_at` に漏れて実機より「答え」が見える） | **装置ごとに自分の時計（本当の時刻 ×(1+ε)＋offset）を MockRadio の中に持たせ，外へのラベルは名目のまま（実機と同じ見え方）．装置の判定（予約の遅れ，lead）は装置の時計で行うので，間に合った送信は必ず予約の後に放射され CH-9 を破らない．時計の遅れた装置の受信は真の時刻を待って届ける（遅れは ppm×時間で増え，実機どおり）．伝搬路は ε·t 分の過去を保つ．上限なしでずれ続ける．Kernel は変えない，TM-13a の一文は足さない**．成り立つかは INFERRED：Mock の中の判定（lead，再開の格子，head，gap の閉じ方，stepping の起き時刻）をどちらの時計で計算するかを v2 で全部洗い出す．owner の途中の問い「Run の長さの制限？」「実機では超えたらどうなる？」から，上限つきの信号側案は取り下げ | 2026-12-19 |
| Q8 実測の遅延と RM-23（Astra B4） | **上書きを認める**．profile の値は loopback の合計として正直に持つ（例 `loop_delay_samples`，rate ごと）：模擬では合計を送信側に全部置き受信側 0（同じ装置の loopback は実機と一致）．二台の間（A→B）は A の送信＋A の受信になり，誤差は A と B の受信遅延の差（同じ種類の board なら小さい，INFERRED．KL）．外部の基準（PPS で trigger したオシロ，PPS 同期の信号発生器）で分けて測った人向けに任意の `tx_delay`／`rx_delay` の欄．上書きした Run では capability も適用した値を報告し，Manifest に宣言値と適用値．測った rate 以外は宣言値に戻して数える（Q3 と同じ）．負の経路遅延で埋める案は CH-9 を破るので退ける．owner の指摘：loopback では送受を切り分けられない（Ez-SDR の中だけでは二台でも式が一本足りない） | 2026-12-19 |
| Q7′ 外部 LO のずれ（Q7 後半の決め直し．Fable B1，Neon B-3，Astra M3：段にすると repeat の継ぎ目で位相が跳び，門がずらした周波数を知らない） | **段ではなく channel ごとの数 `lo_offset_hz`（または ppm）を `sim.devices` に置き**，送受それぞれその channel の実の周波数に足す．門と回転の計算の中で扱うので位相は時間で連続に回り，門はずらした後の周波数で判定する．外部 board の周波数変換の鎖は変換後の周波数で門を判定 | 2026-12-19 |
| Q9 節の名と引き方（Fable M6，Neon M-5） | **`sim.radios.<radio（fragment）の名>`，中は論理 channel の番号で引く**（channel ごとに段の列，`lo_offset_hz`，遅延．二台にまたがる radio も channel ごとに別の値）．`reference_ppm` は radio に一つ（基準を共有）．どの装置で測ったかは段ごとの `source` に serial．実測 profile は一装置一ファイルのまま，二台の radio では channel の番号で並べて一つの項目に（Python の小さな helper） | 2026-12-19 |
| P1 ε と offset は一つの Run の実機に対応がない（Fable の pre-owner check：一 Run に UHD binding 一つ `catalogue.rs:172`，二台目以降は基準と PPS の共有が必須 UR-5c．よって実機の一つの Run では ppm も SCO も 0） | **LO の ppm（S1b の一部）は残し，S4（装置の時計，SCO）はこの step の最後に単独で置いて単独で gate．どちらも「模擬だけの機能」と KL に明記**．ppm と時刻差は「Run の時計（実機の装置 0 と同じ立場の radio が 0）に対する相対値」と定義．KL：基準の違う radio を一つの Run に入れられるのは模擬だけ，実機では別の Session．Session の今と装置の時計の差は一つの Run に時計を二つ入れれば必ず出る物理．例 `cfo_estimate.py` は ppm でなく tune をずらして CFO を作る（実機でも同じ script） | 2026-12-19 |
| P10 段を絞る（§18-1） | **絞る．ただし `fir`（送受）は組み込みに残す**（同梱の測る道具〈`python/tools/`〉が書き出す段はすべて組み込み：標準の server で実測 profile を読めるように）．**memory polynomial と位相雑音は利用者の Rust 段の例として例の crate に入れる**（workspace に入れ gate で build と test．Vocabulary の約束にはしない）．送信側の位相雑音は repeat で周期的に繰り返すことを例に注記．**fading は path の口ができるまで作らない**（受信の段では雑音ごと fade する）．`PathStage` も今は作らない | 2026-12-19 |
| 要件：外部 RF 段（owner） | **USRP の channel で外部 mixer に LO と IQ を入れる構成（LFTX/LFRX，普通に使う）を，利用者の Rust 段で書けること．外部の RF 段そのものの模擬は作らない**（owner：何でも模擬し始めるときりがない）．owner の例：模擬では LO の channel が ON の間，IQ を LO の周波数に載せる Rust block を利用者が書ければよい．段に要る力の見立て（未確認）：同じ radio の別の channel の状態（送信中か，tune）を読むだけで見られる，自分の channel の実効の RF 周波数を宣言でき門と回転がそれを使う．LO の channel は coupling を書かなければ放射しない．v3 で段の形を設計し，Fable の pre-owner check を通してから owner に出す | 2026-12-19 |
| P6＋P7 門と核の限界 | **門は帯域の重なり `|f_s − f_r| < (rate_tx + rate_rx)/2`（Q1 の `rate_rx/2` を置き換え．広い送信の端を聞き逃さない）．核の先読みは loop 遅延の中から取り，完全なのは rate_tx/rate_rx ≲ 2.8（実測 36 sample なら 2.25）まで，それを越えると縮み，比 ≥ 45 と `ideal`（遅延 0）では実質 filter なしで帯域外が折り返す（模擬だけ．実機は受信の decimation filter が落とす）．限界は KL に数字で書き，path ごとに適用した半幅を Manifest に出す（黙って縮めない．Q3 と同じ）．遅延を足して核を完全にする道は作らない（Q8 の合計が狂う）** | 2026-12-19 |
| P8 実機の受信 DC 除去の KL | **新しい KL を足す**：X300/X310 の受信は FPGA の DC 補正（UHD 既定 on，`rx_frontend_core_3000.cpp:57`，`x300_radio_control.cpp:209-212`，時定数 約 5 ms）で DC 成分を消す．定数の信号や LO 漏れの DC は受信で見えない．Workaround：受信の tune を少しずらす．文面は段の着地で owner が最終確認．模擬の `dc_notch` は opt-in（既存 test の bit を守る），測る道具は必ず書く，書かない Mock は実機より DC が残る（KL）．DC 補正を off にする設定は作らない（範囲外，要望が出たら別に） | 2026-12-19 |
| P3 `ideal` で ε と offset を拒む | **prepare で拒否（MR-44 の系，文に「profile x3xx を使う」）．S1b（`reference_ppm` を読む最初の段）から入れる．`lo_offset_hz` は `ideal` でも通す**．条件の本体は `root_ticks_per_tick` が整数だが，`ideal` は途中で rate が変わりうるので profile で判定 | 2026-12-19 |
| P4 `time_offset_ns` の範囲 | **`|time_offset_ns| ≥ start lead` を prepare で拒否**（LATE の文では原因が分からない）．用途は sample 未満〜数 sample | 2026-12-19 |
| P5，P9 | P5：ppm は loopback で測れず測る道具は常に 0.0，`reference_ppm` は利用者が手で書く．helper は channel を並べるだけ．P9：PA は gain の後（UBX の回路の順は INFERRED，M1 で二つの gain の曲線が `u` の上で重なるかを見る） | 2026-12-19 |
| Q-R1′ 外部 RF 段の口（v3 の carrier〈Q-R1〉を置き換え．`36-rf-mouth-alternatives.md` 案 C＋`36-rf-mouth-c2.md` の C2） | **radio ごとに利用者の Rust の RF 前段 `sim.radios.<radio>.frontend`**：送信 `radiate`（時刻 t と同じ radio の全送信 channel の値と周波数 → 出口ごとの成分〈値，周波数〉の一覧），受信 `receive`（周波数 f で聞こえる信号を引き ADC の値を返す．雑音は今どおり後で一回）．過去は sample 単位 `tx(c, k)`（c 自身の clock で k 個前，k ≥ 0．時間で引くと境で一つずれる），窓 W は front-end に一つ（既定 0）．burst の外は「値なし」（EOB の後も k 個前が burst の中なら値．filter の尾を放射できる）．出しっぱなしの LO（repeat）は追加の記憶なし．書けないもの（KL）：無限の記憶（IIR，start からの積分），上限を超える記憶，非因果，別の radio の送信，尾が BurstRecord に出ないこと．lock を握ったままの入れ子（loopback で receive→hear→radiate）は検出できず trait の doc に書く．Kernel 変更なし，凍結前に要るものなし．約 900〜950 行，risky．owner の経緯：特化（channel ごとの carrier）より一般化を求め，Medium が過去を読むことで記憶を持つ点から窓を求め，信号の積分は諦めた（RF 段の模擬では使わない）．LO は別の stream で出しっぱなし | 2026-12-19 |
| Q-R1′-2 受信の窓 | **`hear(f, k)` を今入れる（W は送受で一つ）**：受信の read floor を W 下げる（CH-12 の保持に触るのを一度で済ます，約 60 行） | 2026-12-19 |
| Q-R1′-3 W の上限 | **65 536 sample**（既定 0．200 MS/s で 328 µs．超えれば prepare で拒否．費用は実装後に測る） | 2026-12-19 |
| Q-R1′-4 乱数と cache | **登録の関数に `key`（SE-6 の stream `sim.frontend/<radio>` の初期状態）を渡し，`ezsdr_sim::draw(key, n)`（SimRng の n 番目と同じ bit，O(1)）で引く．順に引く `SimRng` は渡さない．memo cache は条件つきで可**（値は引数だけで決まる，`Mutex`，`tx`/`hear` を呼ぶ間 lock を持たない，大きさは作者が抑える．trait の doc に書き，`stage::check` に「乱な順で二度引いて bit が同じ」を足す） | 2026-12-19 |
| Q-R1′-5 拒否と停止 | **prepare：`window()` が上限 65 536 を超えれば拒否（文は着地で owner が確認）．実行中：k > W を引けば model を名指して Run を止める**（「有限でない出力」と同じ仕組み．黙って None にしない：捨てる時期で値が変わる．panic は名が読んだ radio になる） | 2026-12-19 |
| N1＋N4 段の順と凍結 | **S1a → S1b → U → C（RF 前段，C2）→ S2 → S3 → M1 → M2 → S4**（外部 mixer の構成が 4 番目で使える．合計 約 6,700 行，9 landing，risky 4 つ）．**S1a〜S2 は凍結の前**（CH-4 の model，`field` の署名，`Radiated` を変えるので），残りは前後どちらでも．受信 Replay（RX-2 以降）と交互に進める．handoff の凍結までの順に載せる | 2026-12-19 |
| Q-R2′ 例の置き場と中身 | **新しい crate は作らず，既存の `ezsdr-example-server`（`crates/ezsdr-acceptance`，gate が build し Python の test と例を流す）に `lab.*` として足す**（P10 の「例の crate」を置き換え）．段の例 `lab.memory_polynomial`（送信の PA），`lab.phase_noise`（受信の LO）．RF 前段の例は owner の実物に合わせて **IQ mixer**（片側波帯．image は IQ の不整合で，LO 漏れ，mixer の後の FIR を含める） | 2026-12-19 |
| N2 LFRX の DC | **実装は足さず KL に書く**：X300 の DC 補正は board によらず全受信 channel で on，ADC の直後・DDC の前（`x300_radio_control.cpp:203-212`，`rx_frontend_gen3.v`）．LFRX/BasicRX で tune 0 なら出力の DC を消すので `dc_notch` を手で書く，tune ≠ 0 では書かない（notch は出力の −f_tune．INFERRED，LF の実機は未確認．いつかの bench で確かめる） | 2026-12-19 |
| Q-V5-1 Q8 の決め直し（Astra B3：capability の木は環境なしで作られ Run の間変わらない，validate は宣言値 `One(45)` で照らす，MA-12） | **capability（`path_delay_samples`）は宣言値のまま，Mock が実際に遅らせた量は Manifest の Mock の節 `{direction, channel, rate_hz, declared, applied, source}` に残す**（実機の UHD も 45 を宣言し 1 MS/s で 44 遅れるので受け付けが実機と同じ．KL-16 に「先頭は Mock の節の `applied` を読む」）．Q8 の「capability も適用値を報告」は取り下げ．全体の原則：**装置が報告する値は実機と同じく名目（宣言値），模擬が実際に掛けた値は Manifest**（遅延，時計のずれ Q5′，`lo_offset_hz`・ppm も同じ）．tune 後の実の周波数を Mock がどう報告するかは S1b の brief で確かめ，名目に揃える．退ける：環境から宣言を作り直す（`== 44` が模擬だけ通り Mock が X310 より緩い），rate ごとの宣言（新しい Radio の鍵） | 2026-12-19 |
| Q-V5-2 `reference_ppm` の段（N4 の前提が S4 で崩れた：S1b で LO だけ，S4 で sample clock にも，だと S4 で既存の Run の bit が変わり凍結後は `sim` の major） | **`reference_ppm` は S1b から外し，S4 で LO と sample clock に一度に入れる**（S4 は鍵を足すだけになり凍結の後でも入る）．CFO は S1b から tune をずらす（`cfo_estimate.py`，実機と同じ script）か channel ごとの `lo_offset_hz`（模擬だけ）．書き直し：Q7＝radio ごとの `reference_ppm` は S4 で LO と sample clock に同時に入り S4 までは鍵がない（外部 LO は Q7′ のまま）．P1＝模擬だけの機能（`reference_ppm`，`time_offset_ns`）は S4 にまとめ最後に単独で gate．P3＝`ideal` の拒否は S4 から．N4＝S4 は凍結の後でも足すだけ．退ける：LO だけの ppm を残し S4 で別鍵（`lo_offset_hz` と重複），意味だけ今決め S4 まで拒む（効かない鍵），S4 を凍結前（約 920 行 risky で凍結が遅れる） | 2026-12-19 |
| Q-V5-3(2) 値の範囲と `lo_offset_hz` | **`lo_offset_hz` を `frequency_shift_hz` に改名し，「ずれ」と「固定の外部 LO による変換」（例：LFTX 10 MHz＋外部 LO 2.39 GHz を Rust なしで）の両方に使う．上限 10^11 Hz**（code は同じ：channel の実の周波数に足すだけ．算術は 2^53 の内側）．スペクトルを平行移動するだけで，反転（下側注入 LO − IF は共役）・image・LO 漏れは RF 前段で書く（KL）．装置が報告する周波数は名目のまま，足した値は Manifest．**遅延 0〜65 535 sample，dB ±400**（CH-1 の `gain_db` と同じ）．ppm の範囲は S4 の brief の前に決める | 2026-12-19 |
| Q-V5-3(1) stream のない port | **RF 前段のある radio では，送信 stream に入っていない送信 channel が coupling にあれば prepare で拒否**（MR-44．文に `sim.channel.couplings` と直し方．最終の文は着地で owner）．RF 前段のない radio は今のまま黙って無音（env を実験の間で使い回すため，既定の tx0→rx0 もある．既存の env と script を拒否に変えない）．owner：使っていないのだから拒否が妥当では → RF 前段のない radio では無害で使い回しを壊すので残す，で了承 | 2026-12-19 |
| Q-V5-4 W の上限と保持 | **65 536 sample のまま**．保持の量は KL に式で（x3xx の最悪〈約 98 kS/s の受信×200 MS/s の送信〉で 0.67 s・送信 1 channel あたり約 1 GiB，`ideal` は上限なし．今の coupling の `delay_ns` も同じ仕組みで同じ量を持つので W だけ時間で縛らない）．memory が尽きれば process が落ちる（今の長い `delay_ns` と同じ）．C で測る．報告（了承）：P8 の「測る道具は `dc_notch` を必ず書く」は N2 から「LO のある board にだけ書く」へ記録を直す．規模は約 6,900 行・C 約 1,000 行．Manifest の行の形（遅延の `{declared, applied, …}`，path の核の幅）は着地で owner が見る | 2026-12-19 |
