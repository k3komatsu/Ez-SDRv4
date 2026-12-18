**モデル:** Gemini 4 Neon (High)（narrow re-check、read-only）

## 0. v2 精読前に立てた失敗シナリオ（v2 照合つき）

1. **共有 `timeline` の segment 所属 `bound`**：有限 A の後続 B 予約や Stop・refuse で `bound` が別 segment を切る／`streaming()` や `ready` と食い違う → 概ね解消（v2 §6.2）。
2. **残留掃除を含む record 開始手順**：`record_restart` の排出量・待ち時間が小 `samples` や初回/低 rate の開始 lead と衝突し、誤って port を壊すか `LATE_COMMAND` になる → **顕在化（Major N-1）**。
3. **2 ch の port 別区間・open 時配線・TX Replay との lock 分離**：同一 device の 2 stream 間で port なし async queue の報告を奪い合う／片側 late の境界欠落／host TX reopen との衝突 → **顕在化（Major N-2、Minor N-4a）**。
4. **chunk 読み出しの再試行**：timeout 後の残留 packet 混入や word 境界・奇数 cut → 解消（v2 §6.5：時刻印・長さ・EOB 照合と丸ごと retry）。
5. **Run 終了の無読み出しと Mock の record 時確定**：未読 segment の後始末・Simulation step 3 との干渉・read floor → 解消（v2 §8.3, §9.1）。

## 1. 第 1 回指摘（Blocking / Major）の処分確認

### 採る（解決の確認）
| 指摘 | 判定 | v2 の箇所と照合根拠 |
|---|---|---|
| Fable B1/B2 = Astra B1/B2 = Neon B1 | **解決** (VERIFIED) | Q5′ により Run 終了時は読み出さず何も publish しない（§8.3, §9.1, §13; `06:464-465`, `crates/ezsdr-kernel/src/coordinator/stepping.rs:379-440`）。Mock も wake を消して tail のみ出す。 |
| Astra B3 = Neon B2 | **解決** (VERIFIED) | Q6 で初期 off、`Start` に `bound` を所属させ予約時に `e` を確定、`cold` は booking 時の `Arc` snapshot を保持（§6.2; `crates/ezsdr-radio/src/timeline.rs:258-262`, `crates/ezsdr-radio/src/staging.rs:2509-2542`）。※`v2-2` の表記は §3 参照。 |
| Astra B4 = Fable M1-1〜5 = Neon B3 | **一部未解決** (VERIFIED) | §6.1, §6.3, §6.5 で反復 restart・`rx_wait_ticks`・非満了末尾 1 word 除外・`spp` 偶数化・Stop cut 上限を導入したが、§6.1 自体に **N-1** の欠陥あり。 |
| Astra B5 = Fable M6 = Neon M3 | **一部未解決** (VERIFIED) | §6.3, §6.4, §6.5 で port 別区間・共通範囲・`O+2w`・全 port 揃えての publish を規定したが、2 stream 間の報告奪い合いと境界条件に **N-2** の欠陥あり。 |
| Astra B6 | **解決** (VERIFIED) | `Radio#slot:fe → DDC#slot:fe → Replay:p` と同一対応の命令（§8.1; `design/07-radio-model.md:325-328`, `x3xx_radio_base.yml:38-59`）。 |
| Neon B4 = Astra M4, M6 | **概ね解決** (VERIFIED) | Q5′ で 4 s 消滅（§8.3; `crates/ezsdr-radio-uhd/src/provider/mod.rs:83`）、`recv` を port 別 lock に分離し `ReplayCall` 経由（§8.1; `crates/ezsdr-radio-uhd/src/uhd.rs:837-849`）。※`JOIN_BOUND` の中断条件は N-4b。 |
| Fable M2 = Neon M1 | **解決** (VERIFIED) | 必要 2 修正、`Block` 待機（RM-38）、実物 Sink で `U_r` 計測（R3b）、radio 全体で一度に 1 読み出し（§7.3; `design/07-radio-model.md:362`）、KL-61(e)。 |
| Fable M3 = Astra M3 | **解決** (VERIFIED) | 時刻印・長さ・EOB 照合、不一致時は STOP→排出→chunk 丸ごと retry（§6.5; `axis_replay.v:48-50`, `dram_helper.cpp:268-294`）。 |
| Fable M4 | **解決** (VERIFIED) | Q6 で初期 off、`connect` は T0 後と訂正（§4.2; `crates/ezsdr-server/src/lib.rs:372-377`）。 |
| Fable M5 = Astra M11 | **解決** (VERIFIED) | RX-1 で両 Provider の host 経路に実装、`radio.rx.samples`、UR-17 の自己上限除外（§6.2, §14.1; `crates/ezsdr-radio-uhd/src/provider/rx.rs:589-595`）。 |
| Fable M7 = Astra M1, M10 | **解決** (VERIFIED) | ±3 sample と 1 sample を分離、R1 を C API 経路化、R4/R10 を RX-0 へ前倒し（§11.1, §11.2）。 |
| Astra M2 | **解決** (VERIFIED) | 論理区間と word 整列転送区間を分離、非満了末尾 1 word 除外（§6.3, §6.5; `rfnoc_block_replay.v:242`）。 |
| Astra M5 = Neon M4 (owner) | **解決** (VERIFIED) | stream ごと `uhd-rx-s{k}`＋core の読み出し列（§8.2; `crates/ezsdr-radio-uhd/src/provider/mod.rs:120`）。 |
| Astra M7 = Neon M2 | **一部未解決** (VERIFIED) | 役表 open＋1 回 commit・掃除→零書込→接続 TX port のみ零再生（§8.1, §8.4; `crates/ezsdr-radio-uhd/src/provider/replay/arm.rs:182-235`, `crates/ezsdr-radio-uhd/cpp/replay.cpp:97-125`）。ただし host TX reopen の R4 脱落・arm 掃除の `record` 範囲・RX-only `check_rates` が抜け（N-1, N-4a, N-4c）。 |
| Astra M8 | **解決** (VERIFIED) | `radio.RX_UNREAD { lost }` 新設、RM-17 形式時刻、2 ch 共通範囲切断（§6.3, §6.5, §8.3）。 |
| Astra M9 | **解決** (VERIFIED) | record 時に通常 RX と同規則で sc16 確定・保持し read floor を維持（§9.1; `crates/ezsdr-mock-radio/src/lib.rs:801-834`, `crates/ezsdr-mock-radio/src/lib.rs:2712-2742`）。 |
| Astra M12 = Neon M4 (Q4) | **一部未解決** (VERIFIED) | `connected` に `envelope` 追加（N5/v2-5）、S11 を HD-10 準拠に修正（§14.2; `design/10-host-data-path.md:44`）。ただし `envelope.v1.json` (RM-20) の変更が未計上（**N-3**）。 |
| Astra M13 = Neon M4 (汎用性) | **解決** (VERIFIED) | block 単位 `plan_dram`・word 幅 register 読み・X4xx/N310/HackRF 整理（§12.7）。 |

### 退ける（理由と証拠の検証）
1. **Fable M2（`DropNewest` 再送）→ 妥当 (VERIFIED)**：HD-5（`design/10-host-data-path.md:31`）は refuse した block を即座に次 block の carry・drop 数に算入するため、同一 block の再送は配信済み sample を欠落扱いする矛盾を生む。
2. **Fable Minor（tail 時刻順）→ 妥当 (VERIFIED)**：RM-17（`design/07-radio-model.md:211`）が segment 末尾で過去の欠落開始 tick に tail を出す仕様であり、spec 04/06 に event 時刻の単調増加規約はない。
3. **Neon M4（RM-35 向き逆転の中身）→ 妥当 (VERIFIED)**：v1 §4.1 の「下限/上限」は物理の向きで RM-35（`design/07-radio-model.md:375-376`：`UpperBound` `p≤m`、`LowerBound` `p≥m`）と一致。名称も v2 §4.1 で統一済み。
4. **Neon M4（TX 無しで零領域を省く）→ 妥当 (VERIFIED)**：`crates/ezsdr-radio/src/replay.rs:68-77` で 32 KiB / 1 GiB (0.003%) であり不変条件を単一に保つ方が安い。
5. **Neon m3（Q2 改名の schema 波及）→ Q2 単体は妥当 (VERIFIED)**：`schemas/` に selector 鍵は無く `"replay"` は `schemas/radio/envelope.v1.json:172` のみ。ただし RX 4 項目追加自体は同 schema を変える（下の N-3）。

## 2. v2 が新たに導入・顕在化させた欠陥

### Major

- **[N-1] §6.1 の record 開始手順に 3 つの設計欠陥（VERIFIED）**
  1. **小 `samples` での排出不能**：§6.1(3) は `record(base_p, 4·samples)` の後に `record_restart` を繰り返すが、`axis_replay.v`（§2.2）は `rec_buffer_size` で満杯になると `tready` を落とす。残留が 1 packet（7 984 B）ある状態で `samples = 2`（8 B; R2 試験対象）を録ると 1 周 8 B しか排出できず上限回数で打ち切られ、正常な port を「再 open まで使用不可」にする。掃除は必ず port の分け前全体 `record(base_p, share_bytes)` で行い、静まった後に `record(base_p, 4·samples)` を呼ぶこと（§8.4(4) の arm 掃除も同様に事前に十分な範囲を `record()` すべき）。
  2. **初回・低 rate での必然的 `LATE_COMMAND`**：`crates/ezsdr-radio/src/x3xx.rs:416-441` で `rx_start_lead_ns = 10 ms`、`min_timed_command_lead_ns = 5 ms`、1 packet 待ち `w` は 200 MS/s で 3.01 ms、1 MS/s で 5.0 ms、98 kS/s (D=2040) で 23.36 ms。Q6 で初回 segment は `previous == None` のため `crates/ezsdr-radio/src/timeline.rs:520-533` は untimed `start_rx` の `origin` を `now + 10 ms` に置くが、命令発行前に §6.1(2)+(3) が最小 `2w` 待つため 200 MS/s でも残 lead `3.98 ms < 5 ms`（`START_LEAD_SHORT`）、1 MS/s 以下は必然的に `LATE_COMMAND` になる。§7.4 は `cut` 後の `ready` しか書いておらず、初回 segment の扱い（arm 掃除直後は省略するか、`ready` に初回掃除を含めるか、前 segment 読出直後に掃除を済ませておくか）が欠落している。
  3. **`rx_wait_ticks` に `block_len` を使う罠**：`x3xx::rx_wait_ticks`（`crates/ezsdr-radio/src/x3xx.rs:433-436`）は `block_len.min(packet_samples)` を使う。`UR-5`（`crates/ezsdr-radio-uhd/src/provider/mod.rs:314`）は `block_len = 64` を許すが、FPGA の CHDR packet（`spp = 1996`, `SIDEBAND_AT_END = 1`）は 98 kS/s で 20.36 ms 掛かる一方、`block_len = 64` だと `w = 3.65 ms`, `3w = 11.0 ms` となり、正常な受信が §6.4 で偽の `RX_OVERFLOW { sequence }` として殺される。Replay の `w` は `block_len` ではなく `spp` で計算すること。

- **[N-2] 2 stream 共存時の無帰属 `record_poll` 奪い合いと §6.4 境界の欠落（VERIFIED）**
  1. 1 device に 2 独立 RX stream（`s0`, `s1`）が動き（§8.2）、`s0` が §6.1(4) で直接 `ezsdr_replay_record_poll()` を呼ぶと、**port 帰属のない単一 queue**（`replay_block_control.cpp:778-787`）から `s1` の `ERR_RX_LATE_CMD` を吸って捨てる。結果、`s1` は `O + 2w` で `F == 0` かつ報告 0 となり §6.4 により致命的 `RX_OVERFLOW { sequence }` に誤分類される（device 単位の共有 drain と未消費 `LATE` カウンタ管理が要る）。
  2. §6.4 で片側 late かつ `T1 >= 上限` のとき、先行して録音中の port 0 を止める手順がなく、0 sample 配信のまま `RM-43` 行だけ書いて欠落 tail を出さない。また port 1 が `T1` でも 2 度目の late になる／`Stop` が `i1` より前で切ると、`[max a_p, min b_p)` が空で block 0 個のまま §6.3 の `lost = cut - min b = samples - i1` が先頭 `i1` sample を未計上にし、2 度目の late を `overrun` と誤分類する。

- **[N-3] `schemas/radio/envelope.v1.json` (RM-20) の変更漏れ（VERIFIED）**
  `schemas/radio/envelope.v1.json:49-89` の `ReplayTerms` は `"additionalProperties": false` かつ TX 5 項目すべて `"required"`（`design/07-radio-model.md:243`）。v2 §4.1/§4.5 は `envelope.replay` に RX 4 項目を足すが、§10 と §14.1 に RM-20 と schema 変更（`rm_20_schema_freeze`）が抜けている。RX 専用 Replay (`tx_replay: false, rx_replay: true`) は TX 5 項目を持たないため、TX/RX 項目を任意または sub-object に分ける構造を RX-2 前に決める必要がある。

### Minor

- **[N-4a] host TX reopen の R4 脱落（INFERRED）**：Astra M7 が求めた「RX Replay + host TX の RUN 中 `reopen_tx_streamer`（`crates/ezsdr-radio-uhd/src/provider/tx.rs:1056`, `crates/ezsdr-radio-uhd/src/uhd.rs:1443` の `graph->commit()`）」が v2 §11.2 R4 から落ちている。
- **[N-4b] `JOIN_BOUND` (1 s) と列待ち segment（VERIFIED）**：§6.1(3) の `record_restart` 反復と §8.3 の `w` 吸い出しループは停止フラグ＋総 deadline で切らないと 1 s を超えうる。また録り終えて readout 列待ちの segment の Run 終了も §8.3 の `RX_UNREAD` 対象に明記すべき。
- **[N-4c] RX 専用 Replay の `check_rates(Dir::Rx)` 漏れ（VERIFIED）**：`crates/ezsdr-radio-uhd/src/provider/mod.rs:783-789` は host RX streamer の open で `check_rates(Dir::Rx)` を呼ぶが、§8.4(6) は送信 port がある場合のみ rate 確認としており RX 専用 Replay で `rates_checked.rx` が `false` のままになる。

## 3. owner の決定の前提検証

**前提が偽と示せる決定はない（VERIFIED）。**
- v2 で `INFERRED` だった **v2-5 の前提「UHD の envelope は construction で決まる」は `VERIFIED` で真**：`UhdRadio::from_binding`（`crates/ezsdr-radio-uhd/src/provider/mod.rs:351`, `crates/ezsdr-radio-uhd/src/provider/mod.rs:403-404`）と `MockRadio::from_binding`（`crates/ezsdr-mock-radio/src/lib.rs:534`）の双方が construction 時に `sections["...envelope"]` を確定し、`Assembly.providers`（`crates/ezsdr-kernel/src/coordinator/mod.rs:483`）は `pub` なので Kernel・RunHandle 無変更で `connected` に載せられる。
- **文言・波及の要整理**：(1) `v2-2` 末尾表（`design.md:478`）の「`max(at, now, 前の上限)＋読み出しの待ち`」は未来の `at` にも読み出し待ちを足す誤記。§6.2/§7.4 の `e = max(at, now, 予定上限)`, `origin = max(e, cut+lead, ready+lead)` に揃えること。(2) `v2-5`/`v2-8` は `envelope.v1.json` (RM-20) の変更を伴う（N-3）。

## 判定

**FAIL**（owner の決定は維持でき RX-0 bench も R4 に host TX reopen を足して進行可だが、Major 3 件 **N-1, N-2, N-3** を v2 に反映するまで RX-1 に進んではならない）。

*未確認・リスク*: UHD 4.10 の C++ ソース実体（`/tmp` コピーに同梱なし）および `v3/cpp/uhd_usrp/looptx_rfnoc_replay_block.cpp` は本コピーに存在せず、v2 §2.2・第 1 回レビュー引用を照合した。実機の `ERR_RX_LATE_CMD` の record queue 配送と host TX `reopen_tx_streamer` の `graph->commit()` 影響は INFERRED のため RX-0（R4, R6）での実測が必須。
