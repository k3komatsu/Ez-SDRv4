**モデル:** Gemini 4 Neon (High)

## 0. ドラフト精読前に独立に抽出した失敗シナリオ・設計上の懸念

1. **UHD `replay_block_control.cpp:780-788` の RX event 情報欠落**：`_handle_rx_event_action` が `src.instance`（port）も時刻も破棄して `error_code` のみを全 port 共通 128 段 queue に積む。2 port 構成で overrun/late の帰属 port も発生 sample も特定不能。
2. **`axis_replay.v:580-596` の `rec_axi_fifo` 非クリア（`.clear(1'b0)`）**：`record_restart` は FIFO を空にしないため、途中停止・満杯・KL-60 後の残留 word が次 segment の先頭に混入し全 sample 時刻を無警告でずらす。
3. **読み出しバーストによる `HostLink` (`DropOldest`, `capacity=64`) 溢れ**：Replay は CHDR 速度で送出する一方、単一 data thread の `CaptureSink`（KL-5/53）は 2 capture 同時や disk 書き出しで追いつかず、DRAM 無欠記録が host 側 `link_drop` で蒸発する。
4. **Q5「待っている capture が頼んだ分だけ」×「Kernel 非変更」のアーキテクチャ矛盾**：Radio Provider は `StreamOut` (`DataLink`) しか持たず `CaptureSink::queue` を見えない（Vision §65 #12）。
5. **RS-6 終了順序の破綻**：`UhdRadio::stop()` の `JOIN_BOUND = 1 s` と 4 s 読み出しの衝突、および Simulation で Step 2 (`Provider::stop`) が Step 3 (`Sink::step`) より先に完了する点。
6. **FFI lock 競合**：TX Replay の 1 s lease 補充と RX Replay の blocking `recv` が同一 Replay lock を奪い合うと TX starvation が起きる。
7. **`start_rx(samples)` の RM-21 `Line::streaming()` 意味論と `connect()` の T0 進行**：Session `connect()` は T0 後に返るため「T0 前の `stop()`」は存在しない。

---

## 1. ドラフト（`_review/design.md`）への敵対的レビュー

### Blocking（設計前提の破綻・実装不能）

#### [B1] Q5「待っている capture が頼んだ分だけ読み出す」＋「Kernel は変えない」は現行契約で実現不能（VERIFIED）
- **最小手順と誤った結果**:
  1. Spec Run または Session で `rx_replay: true` を開き、`capture(n, at=t)` または `OutputReq.params.sink.capture_samples = n` を出し、record 中に Run が orderly 終了する（`S1`, `S16`, `S16c`）。
  2. RS-6 Step 2 が `Provider::stop(&mut self, mode: StopMode)` を呼ぶ（`crates/ezsdr-kernel/src/module_api.rs:1279`, `crates/ezsdr-kernel/src/coordinator/ending.rs:425`）。
  3. **誤った結果**: Radio Provider は `StopMode` と `StreamOut` (`DataLink`) しか持たず、`CaptureSink::queue`（`crates/ezsdr-sink-capture/src/lib.rs:159,246-326`）にある pending request の有無・残り sample 数・`at`・`sink.cancel` を**一切参照できない**（Vision §65 #12 違反なしには取得不能）。さらに HD-10 の前提（§8.3「頼まれていない sample は Sink が捨てる」）も、(a) Phase 10 `Processor` が間に挟まるグラフ、(b) timed capture `at = T + Δ` が `[origin, origin+n)` ではなく `[at, at+n)` を要求する点（`design/10-host-data-path.md:46`, `crates/ezsdr-sink-capture/src/lib.rs:356-386`）、(c) 1 stream に `rx0` と `rx0_sc16` の 2 Sink がぶら下がる点で崩れる。
  4. **Simulation (`MockRadio`) でのさらなる破綻**: Simulation には data thread がなく、Step 2 (`Provider::stop(Orderly)`) が完了してから Step 3 (`drain_cleanup`, `crates/ezsdr-kernel/src/coordinator/stepping.rs:379-440`) が Sink を回す。`HostLink` は `DropOldest`・既定 `capacity: 64`（`crates/ezsdr-server/src/catalogue.rs:306`＝2000 sample/block で 128 000 sample）なので、Step 2 で `MockRadio` が 1 segment を publish すると 128 000 sample を超える `S1` は Step 3 到達前に先頭が全 evict され `CaptureGap` になる。
- **帰結**: **Q5 の前提（Kernel 非変更で「頼んだ分だけ」を知る）は偽**。Q5 は (i) Run 終わりは pending に関係なく「4 s で読める先頭分を読む（無条件）」に簡略化するか、(ii) Kernel 契約（`Provider`/`Sink` 間の終了時需要通知または RS-8a deadline 宣言）を明示的に拡張するか、再決定が必要。Mock/Simulation は Step 2 で直接一括 publish せず、`Step 3` の `drain_cleanup` の wakeup で段階配信する設計（`stepping.rs:412-439` の `wakes_cancelled` との整合を含む）を定義しなければならない。

#### [B2] `start_rx(samples=N)` と RM-21 `Line::streaming()` の自己矛盾、および `connect()` 後の T0 自動記録（VERIFIED）
- **最小手順と誤った結果**:
  1. §1.2 (line 16) は「終わりは start と一緒に予約した cut になり、その後は Stop の後と同じく止まっていて `start_rx` を Stop なしで続けられる」とし、§4.2 (line 116) は「T0 の segment は `record_max_samples` まで録るので、それが続く間の `start` は今の規則で `Rejected`（streaming）」とする。**両文は直接矛盾**する。現行 `Line::streaming()`（`crates/ezsdr-radio/src/timeline.rs:258-262`, `design/07-radio-model.md:271`）は予約済み全 item を再生した最終 `state.on` のみを返す。
  2. 予約 cut で `state.on = false` にすると、(a) T0 中も `streaming() == false` になり `start_rx` が拒否されず 1.34 s + 読み出し後に静かに遅延予約され、(b) `S5` のように第 1 segment の `cut` より前の `at` で第 2 `start_rx` を送ると `sorted(items)` が第 1 segment 途中に割り込ませ、(c) 記録中に `UpdateParameter` が受理される。逆に `now < cut` で `streaming` を判定すると `S5`（先読み予約）が拒否される。
  3. **最小例（§4.2 lines 107-111, `S2`）の破綻**: `crates/ezsdr-server/src/lib.rs:372-377` は `Response::Connected` を返す**前に** `run.advance_to(t0)` を実行する。よって Session の `sdr.rx.stop()` は**常に T0 の後**に届き、「T0 の前の `stop()` は何も録らない」（line 116）は誤り。`connect()` 直後に 200 MS/s × 2 ch の T0 記録が始まり、`stop()` までの数十 ms 分（数十〜百 MB）が不要に読み出されて `readout_free_at` を塞ぎ、直後の `t = sdr.after(0.1); sdr.rx.start(at=t, ...)` を後ろへ押し出す。
- **帰結**: `Line` の bounded segment 規則（`streaming` の定義、先読み `start_rx` の `at` 下限・順序、`UpdateParameter` 受付境界）を `ezsdr-radio/src/timeline.rs` の単一仕様として再定義し、さらに `rx_replay` の T0 segment を「Session では最初停止（または `stop()` 時に未要求 T0 分を読み出さない／`connect` で初期停止を選べる）」としない限り 4 行の最小例が壊れる。

#### [B3] `axis_replay.v` の `rec_axi_fifo` 非クリアによる次 segment 先頭汚染と時刻ずれ（VERIFIED）
- **最小手順と誤った結果**:
  1. 記録中に `Stop`（`S6`）・満杯・KL-60 (kill) のいずれかが起き、DDC/SEP/`rec_axi_fifo` に未書き込み word が残る。
  2. 次の segment で §6.6 (line 200) / §8.4 (line 263) のとおり `record()` / `record_restart()` だけを実行して radio を開始する。
  3. **誤った結果**: `UHD/fpga/usrp3/lib/rfnoc/blocks/rfnoc_block_replay/axis_replay.v:580-596` で `rec_axi_fifo` は `.clear(1'b0)` であり、`rec_restart`（`:697-705`）は `rec_buffer_used` と `rec_addr` しか戻さない。残留 word が即座に新 segment の offset 0 に書かれ、**全 sample の付与時刻 `origin + i` が無警告でシフトする**（v3 `v3/cpp/uhd_usrp/looptx_rfnoc_replay_block.cpp:579-593` が 250 ms ポーリングで drain せざるを得なかったのと同一原因）。
- **帰結**: `Stop` 後および `arm` 時の掃除手順に「radio stop → `record_restart` を fullness が増えなくなるまで繰り返す（または残量を読み捨てて定常化確認）」を必須とし、その所要時間を `ready` / `arm` 設計に織り込むこと。

#### [B4] `UhdRadio::stop()` の `JOIN_BOUND = 1 s` と RS-8a 5 s の破綻、および単一 Replay lock による TX Replay 餓死（VERIFIED）
- **最小手順と誤った結果**:
  1. **(a) Run 終了**: `crates/ezsdr-radio-uhd/src/provider/mod.rs:83,949-968` は `uhd-control` / `uhd-tx` / `uhd-rx` を順に各 `JOIN_BOUND = 1 s` で join する。4 s 読み出し（§8.3）をそのまま走らせると 1 s で `uhd-rx` が detach され、`cleanup()` が `device.mark_lost()`（`mod.rs:987-998`）し streamer を漏らす。逆に `rx` の join を 4 s に伸ばすと、`control(≤1 s) + tx(≤1 s, TX Replay Stop+zero_close) + rx(≤4 s) = 6 s > 5 s (RS-8a)` で Step 2 が abandon され、`providers[i].object` mutex を握ったまま Step 4 `RestoreBaseline` (`KC-39`) と Manifest 組立 (`KC-44`, `ending.rs:58-59,379-380`) が失敗し Radio Manifest 全体が失われる。
  2. **(b) TX+RX Replay 共存（`S14`）**: §8.1 (line 242, 244) は `replay_readout` に `config_play + stream_cmd + recv + 失敗時 stop/drain` を 1 native 関数にまとめ、「Replay の呼び出しは今の device の lock で順に並ぶ」とする。`recv` や retry が数百 ms〜1 s 以上 lock を握ると、同装置 port 0 の TX Replay owner の 1 s lease 補充・`poll`・`STOP` がブロックされ、**TX Replay が starvation で停止するか Stop 上限 W(rate) を破る**（`crates/ezsdr-radio-uhd/src/uhd.rs:1544` が `h.send` を分離したのと同じ問題）。
- **帰結**: (a) Run 終了の読み出し予算は `stop()` 開始時刻からの**総残り時間**（例：`deadline = stop_start + 3.5 s`、`control + tx` 消費後を上限にし、残余 ≤ 0 なら即打ち切り）で制御し、`join_stage` の上限と整合させる。(b) native 層は `config_play + issue_stream_cmd`（短時間、Replay control lock）と `rx_streamer->recv`（長時間、port ごとの `recv` lock）を分離すること。

---

### Major（契約・パリティ・実機挙動の重大な欠陥）

#### [M1] 読み出し速度制御と `HostLink` (`DropOldest`) 背圧の欠落が §3 の動機を潰す（VERIFIED / 一部 INFERRED）
- **最小手順と誤った結果**: 10 GbE で `rx_replay: true`、2 ch × 200 MS/s の 0.5 s segment（800 MB）を `keep=True`（disk）または `rx0`+`rx0_sc16` 2 view 同時 capture で読み出す。
- **根拠**: Replay 出力は CHDR 速度（最大 1.5 GB/s）で送出するため `rfnoc_rx_replay_samples_to_file.py:21-29,378` は `throttle` 引数で絞る。仮に §1.3 のとおり 800 MB/s（`rx_bytes_per_s`）に抑えても、`CaptureSink::step` は単一 data thread で 1 pass 最大 `step_blocks_for(64) = 16` block（`crates/ezsdr-sink-capture/src/lib.rs:172,645`）ずつ処理・SHA-256 計算（KL-5/53、`bench/2026-12-08-n141` で 2 capture 同時は 200 MS/s で 147–196 gaps）するため、**`DropOldest` `HostLink` が即座に溢れて `link_drop` (`CaptureGap`) が発生**し、§3 動機 2（負荷 host・2 capture・disk の無欠化）が成立しない。
- **対策**: 読み出し pacing の具体的実装（UHD `rx_streamer` の `throttle` 引数 + host 側 chunk 間 pacing、および `Block` link 選択時や `rx_readout_bytes_per_s` の保守的上限）を明記し、R3 で `CaptureSink` 経由（2 view / disk 込み）の無欠上限を測ること。

#### [M2] open 時配線・commit 回数・`UR-13d` との整合、および `radio_rx_cmd` × DDC の未検証箇所（VERIFIED / INFERRED）
- **最小手順と誤った結果**:
  1. 現行 `UhdBackend::setup`（`crates/ezsdr-radio-uhd/cpp/replay.cpp:105-111`）は全入力 port に TX upload streamer を接続して `commit()` し、`ezsdr_replay_connect`（`:505-511`）が TX port ごとに再度 `commit()` する。一方 `arm.rs:150-216` は `open()` → `info()` → `plan_dram` 検証 → `connect()` の順。受信 port に upload streamer を繋ぐと `Radio -> DDC -> Replay:p` と衝突する。open 時に port 役割（TX/RX・slot）を渡して 1 回だけ配線・1 回だけ `commit()` する API に改めるか、open（graph+block 取得のみ）と `wire_and_commit(tx_slots, rx_slots)` に分離し、`arm` 時の roll back と `UR-13d` の検証順序を確定する必要がある（VERIFIED）。
  2. §6.1 (line 164) / §8.1 (line 240) は `Radio` に直接 `num_samps = samples * D` を送るが、(a) `D > 1` で DDC フィルタの群遅延・終端処理により DRAM 到着 sample 数が厳密に `samples` と一致するか未検証（B10 は `D = 1` のみ、`bench/2026-12-18-b10`；`ddc_block_control.cpp:441` は単純に `* _decim` する。INFERRED）、(b) C API `uhd_usrp_set_rx_rate`（`multi_usrp_rfnoc.cpp:1314-1325`）が `Radio -> DDC -> Replay` 接続後にも正しく DDC rate を設定・維持するか未確認（ドラフト付録 line 413 自体が未読と明記）。なお `REG_RX_CMD_NUM_WORDS` は 48 bit（`UHD/fpga/.../rfnoc_block_radio_regs.vh:105`, VERIFIED）で X300 (`268M * 200 < 2^48`) は溢れないが、X4xx の 8 GiB・高間引きでは境界検査が要る。

#### [M3] `get_record_async_metadata` の無帰属・overrun 誤分類・2ch readout の原子性欠落（VERIFIED）
- **最小手順と誤った結果**:
  1. 2 stream（port 0, port 1）同時運用時に port 0 が `Stop` または `D > 1` 端数で予定より短い fullness になり、同時に port 1 で `ERR_RX_OVERRUN` が発生。`replay_block_control.cpp:780-788` は port も時刻も捨てるため、`async` 行から原因 port を特定できず、fullness 判定（§6.3 line 183）も「正常 Stop による短縮」と「overrun による短縮」を区別できない（`Stop` 後の cut 計算が実機到達時刻より大きいと誤って overrun tail が出る）。
  2. 2 ch 同一 stream の読み出し（§6.5 line 193）：port 0 と port 1 を chunk 交互に読み、port 0 の chunk k を block publish した後に port 1 の chunk k が R 回連続失敗すると、**既に ch0 だけ送ったのか両 ch 揃えてから送るのか**が未規定。必ず「両 port の同一 sample 区間 `[k, k+len)` が揃ってから 1 つの `SampleBlock` を構築・publish する」規約にしないと Stream Contract の全 ch 整合性が壊れる。
  3. §6.4 (line 187) の missed start と host radio `samples` (`S17`) の意味論：missed start（`i1` 遅れ）や overrun 後に「残区間 `[T1, origin+samples)`」のみ録ると、直後の `capture(samples, at=origin)` はサンプル不足で永遠に満ちず `CaptureTimeout` になる（`S2` の期待と衝突）。`samples` は clock 区間幅 `[origin, origin+samples)` であることを RM-12/EA-16 に明記し、欠損・遅れ時の `capture` 挙動を KL-61 に含めるべき。

#### [M4] RM-35 境界方向の逆転、Q4 の `Connected` プロトコル欠如、owner 単位と汎用性の穴（VERIFIED）
- **RM-35 用語逆転**: §4.1 (line 95) は `rx_readout_bytes_per_s` を「下限」、`rx_readout_fixed_ns` を「上限」と書くが、RM-35 (`design/07-radio-model.md:375-376`) では `p ≤ m` が **`UpperBound`**（`tx_upload_bytes_per_s`）、`p ≥ m` が **`LowerBound`**（`tx_upload_fixed_ns`）。このまま実装すると比較方向が反転し Mock が実機より緩くなる（VERIFIED）。
- **Q4（既定 timeout）の未記載依存**: `Response::Connected`（`crates/ezsdr-server/src/lib.rs:384-399`, `python/ezsdr/session.py:1044-1068`）は `effective` のみ返し **envelope / capabilities を返さない**（VERIFIED）。Q4 には `Connected` スキーマ拡張（EA-10 変更）または server 側計算が必要であり、RX-4 を「危険でない」（§14.1 line 367）とした評価は過小。
- **owner 単位（1 device vs 1 stream）**: §8.2 (line 248) は「装置ごとに 1 つの受信 Replay owner」とするが、現行 `UhdRadio`（`mod.rs:120,961`）は stream ごとスレッド。1 装置に 2 つの独立 RX stream（`s0`, `s1`）がある場合、1 owner が `s0` を読み出している間に `s1` の `start_rx` / `Stop` / fullness 監視が遅れる設計上の衝突を解消すべき。
- **汎用性（X4xx/N3xx, HackRF/bladeRF）**: `crates/ezsdr-radio/src/replay.rs:68,86` は `REPLAY_ZERO_SAMPLES` (8192) と `REPLAY_WORD_BYTES` (8) を固定参照し、ドラフト §1.2/§4.1/§4.3 も「偶数（2 sample）」と 8 B 固定で記述している。X4xx の word 幅（16/32 B 構成の可能性）や port 制約（X4_400 の `replay N ↔ radio N`）に対し、`record_align_samples = word_bytes / 4` と `plan_dram`（`tx == 0` 時に零領域を予約しない選択を含む）を一般化すべき。HackRF/bladeRF は `rx_replay` 拒否かつ `start_rx(samples)` 受容で支障なし。

---

### Minor（記述不備・VERIFIED 印の誤り）

- **[m1] VERIFIED 記述のズレ（§2.1 line 36）**: 「UR-13d は零の再生を**全 port** にする」とあるが、実コード `crates/ezsdr-radio-uhd/src/provider/replay/arm.rs:219` は `&done.connected`（接続済み TX port のみ）に対して `zero_close` を呼んでいる（全 `info.ports` を叩くのは `rollback` の `stop_local` のみ、`:227-229`）。実障害は `cpp/replay.cpp:105-110` が全入力 port に upload streamer を接続する点（VERIFIED）。
- **[m2] 出典の誤り（§2.4 line 70）**: 1 GbE upload「約 106 MB/s」の出典を `plan/phase8/bench-results.md` としているが、実測記録は `bench/2026-12-08-8c-1gbe/`。
- **[m3] `tx_replay` 改名による既存テスト・文書波及**: Q2 の `replay` → `tx_replay` 改名は `schemas/`・`RM-28`/`MR-2`/`UR-5`・KL-2/5/49/58・acceptance/measurement fixtures にも波及するため、RX-1 冒頭で独立コミット＋`rules.py` 確認が望ましい。

---

## 2. 判定（Verdict）

**REVISE（step 0 の設計改訂が必要 — 現状のまま RX-1 へ進めてはならない）**

案 A の大枠（Q1〜Q3）は妥当だが、**B1（Q5×Kernel 非変更の破綻および Simulation Step 2/3 のリンク溢れ）**、**B2（`start_rx(samples)` の RM-21 自己矛盾と `connect()` 後 T0 問題）**、**B3（`rec_axi_fifo` 非クリア）**、**B4（`JOIN_BOUND` / RS-8a 5 s 超過と FFI lock による TX starvation）**の 4 件の Blocking が未解決のままでは、実装段階で設計の手戻りまたは三振が必至である。

---

## 3. INFERRED 項目を確定させる bench 項目（R1–R8＋追加）

- **R1（拡張）**: `D > 1`（100, 50, 10, 1 MS/s）で `num_samps = samples * D` を送ったときの **exact な fullness 一致**（端数・DDC フィルタ遅延で不足/超過しないか）、onset 一致、KL-47 settling head、および C API `uhd_usrp_set_rx_rate` の有効性。
- **R2**: 2 port × 200 MS/s × 分け前満杯（134 213 632 sample）× 5 回（DRAM 書き帯域と error 0 確認）。
- **R3（拡張）**: 10 GbE / 1 GbE での `U_r`, `C_r`・`throttle` 有無による packet drop・retry 挙動に加え、**`CaptureSink`（1 view, 2 view, `keep=True` disk）経由で `HostLink` `link_drop` が 0 になる読み出し上限速度**。
- **R4**: port 0 TX Replay（upload＋200 MS/s 再生）と port 1 RX Replay（200 MS/s 記録＋読み出し）の同時実行（**lock 分離後の TX starvation 0・Stop 上限内**を確認）。
- **R5（拡張）**: record 中の `Stop` 後、`rec_axi_fifo` / DDC 残留が **`record_restart` のみで次 segment 先頭に混入するか**、および drain ループで完全に消えるか（B3 の検証）。
- **R6**: 過去時刻 start による `ERR_RX_LATE_CMD`（fullness 0 と `get_record_async_metadata` の挙動）。
- **R7**: record 中・readout 中の `SIGKILL` 後の再 open（KL-60）と、arm の掃除手順（`record_restart`＋drain ループ）の有効性。
- **R8**: readout 中の 10 GbE 抜線（`DEVICE_LOST` までの時間、detach 回避）。
- **R9（新規）**: **2 ch 同時 record 中の 1 port 異常（または短 buffer による意図的 overrun）**で、`radio_rx_core` 停止後に FIFO 内 sample が欠けず Replay に流れ切るか・両 port fullness 差の挙動。

---

## 4. owner に判断を求める事項（短表）

1. **Q5 の再決定（B1）**: Kernel を変えない前提を守るなら、(a) **Run 終わり（orderly）は pending capture の有無を問わず最大 3.5 s（RS-8a 5 s 内）分を先頭から読み出す**案に単純化するか、(b) **Kernel 契約を拡張**して pending 需要または Provider cleanup deadline（RS-8a Forward obligation）を導入するか。
2. **`rx_replay` の T0 挙動と `start_rx(samples)` の `streaming` 規則（B2）**: Session の 4 行例（§4.2）で T0 自動記録が `connect()` 直後に不要な読み出しを起こす問題に対し、(a) `rx_replay` は **T0 で自動開始せず初期停止**（Spec で T0 開始したい場合は `start_rx` か明示設定）とするか、(b) T0 開始を維持し、**`Stop` で打ち切った T0 segment は未要求でも読み出す**（最小例から `after(0.1)` の即時開始を諦める）か。また bounded segment の予約中に次の `start_rx` と `UpdateParameter` を許すか（`S5` 優先 vs RM-21 単純性）。
3. **読み出し速度の上限方針（M1）**: `radio.perf.rx_readout_bytes_per_s` を NIC 限界（800 MB/s）近くまで許し 2 capture/disk は `link_drop`（KL-5）とするか、単一 data thread で無欠になる保守値（R3 実測）まで落とすか。
4. **Q4 の `Connected` プロトコル拡張（M4）**: Python の既定 timeout 計算のため `ezsdr-server` の `Response::Connected`（EA-10）に読み出し能力（`record_max_samples`, `rx_readout_*`）を載せることを承認するか。

---
*未確認・スキップ*: `ezsdr-radio-uhd/src/provider/rx.rs` 全文（6 805 行中冒頭 250 行と関連箇所のみ確認）および `work/8c` の `replay_probe.cpp` 実体（コピーに git 履歴がないため未読）。リスク：実機の `D > 1` DDC 挙動と `rec_axi_fifo` 残留量はソース読解からの推論を含むため、RX-0（R1/R5）で必ず実測すること。
