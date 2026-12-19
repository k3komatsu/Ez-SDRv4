# Adversarial Design Review: シミュレーション劣化モデル（`36-sim-impairments.md` v1）

- **Reviewer:** Gemini Neon (high effort) — read-only review of `/tmp/simimp-neon/tree` (`b18171e0` 相当) & `/tmp/simimp-neon/design.md`
- **Verdict:** **REVISE BEFORE IMPLEMENTATION（Blocking 4 件・Major 7 件・Minor 2 件）** — 案 A の骨格（environment 駆動＋stage 差し口＋実測 table＋compile-in Rust）は妥当だが、**Q5（凍結前 TM-13a の前提）**・**Q1（早期 resampler と CH-9）**・**Q7（TX 周波数シフト段と予約時一回評価）**・**M1/M2（`EA-18` 違反と外部 PA RF 安全）**に設計矛盾がある。

---

## 1. ドラフト閲覧前の独立した失敗シナリオと懸念

コード（`ezsdr-sim`, `ezsdr-mock-radio`, `ezsdr-kernel/src/{time,coordinator}`, `ezsdr-exec-native`, `ezsdr-server`）と spec 01/03/05/08/09/11/14/16・KL-16〜20/50・Vision §13/16/59/65/67 から先に導いた主要リスク：

1. **Skewed `SampleClock` 比 × `KC-15`/`TM-3`**: `RATIO_TERM_CAP = 2^31`（`time/domain.rs:17`）と `KC-15` の `L = lcm(ratio.num())`（`coordinator/pipeline.rs:758-775`）により、ずれた比が T0 の大幅遅延・`Arm` 溢れを誘発し、`rx_head` や `closed_short_gap`、`sigmf-meta` に波及する。
2. **Pull 型 `Medium` × 記憶付き stage（CH-9 / CH-11 / CH-12）**: 異 rate・異遅延の複数受信機から非単調に `radiated()` が呼ばれる構造では、先読み `f > 0` が CH-9（確定）を破り、遅延・記憶長を `read_floor`/`horizon` に足さないと CH-12 が必要 segment を早退させる。
3. **MockRadio 経路の挿入順（MR-32〜36, KL-47）**: `pa_table` を `gain_db` の前に置くと高 gain 側で圧縮が頭打ち（実機より線形）になり、RX stage を `head_until` ゼロ化の後や `Q` の後に置くと KL-47 / MR-36 を壊す。
4. **帯域門と異 rate 折り返し**: 中心周波数差 `< rate_rx / 2` のみの門は広帯域 TX の帯域内成分を落とし、逆に帯域内シフト後に `rate_rx/2` を超える成分が抗折り返しなし（またはシフト前濾波）で折り返す。
5. **実測プロファイルと RF 安全**: loopback 単体では送受の分離・基準 ppm・PA/RX どちらの圧縮かを見分けられず、外部 PA 接続時は従来の `>= 30 dB` 減衰では RX 入力を焼損しうる。
6. **将来項目の閉塞**: 1-path 単位の stage は MIMO 相関、fragment 単位の `sim.devices` は multi-device MockRadio の台別 offset（KL-50）や混載ボード（OBX+UBX 等）を直接表しにくい。

---

## 2. ドラフト内 `VERIFIED` / `INFERRED` 主張の検証

| ドラフトの主張 | 判定 | 実コード・spec による検証結果 |
|---|---|---|
| §11.2「Kernel のコードはすでにずれた比を受ける」(VERIFIED) | **部分的に偽（前提不足）** | `ClockRegistry::declare_sample_clock` は `RATIO_TERM_CAP` と `Root` のみ検査し `sample_rate_hz` を読まない（`time/domain.rs:427,440-457`, VERIFIED）。しかし Kernel の **`KC-15`（`coordinator/pipeline.rs:758-775`）** が全 stream の `ratio.num()` の最小公倍数を計算するため、凍結前に TM-13a だけ変えても SCO で `T0` 破綻・溢れが起きる（B-1）。 |
| §11.2「`N = 2·10^9` で T0 の遅れは最大 2 s、刻みは 0.5 Hz（1 MS/s で 0.5 ppm）」(INFERRED) | **反駁（偽）** | 無ずれの X3xx 奇数間引き（例 `D = 251`, `num = 1255`）と並存すると `lcm(2e9, 1255) = 502e9` tick = **502 s**（2 s ではない）。さらに X3xx 最小 rate `98.04 kS/s`（`D = 2040`）で 0.5 Hz は **5.1 ppm**、1 MS/s でも OCXO 級（0.1〜0.2 ppm）が 0 ppm に丸まる（B-1）。 |
| §6.2「1 GHz・整数 ns の今の test は位相 0 のまま」(INFERRED) | **概ね真・注意点あり** | `1e9 Hz * k ns = k`（整数周期）で 0 だが、`ch_04_the_field_sums_paths_with_gain_delay_and_the_frequency_gate`（`sim/tests/sim_channel.rs:193`）の 1 ULP ずらし局 `d` は門の変更で鳴るようになり要更新。`2.45 GHz` 等の非整数周期 test は Q2 了承済み。 |
| §2.2「UHD の `uhd_cal_*` は retune のたびに自動適用」(VERIFIED) | **真だが片手落ち** | `uhd_cal_*` に加え、X300/UBX は FPGA 側の自動 RX DC offset 補正が既定有効であり、DC・近 DC トーン測定に影響する（M-7, INFERRED）。 |
| §4.2–4.3 / §12「`python/examples/measure_device.py` を置き `_common.py` の `profile()` がそのまま合わせる」 | **反駁（偽）** | `python/examples/*.py` に `sim.channel`/`sim.devices`/`ezsdr.radio` を書くと **`v58_10_experiments_name_no_mock_type`（`acceptance/tests/v58.rs:103-114`）が即 FAIL**（B-4）。また `_common.py:57-61` は UBX 既定 profile への浅い `environment` merge のみで OBX/CBX/2 台構成を載せられない（M-5）。 |

---

## 3. 設計レビュー所見

### B-1 [Blocking] Q5/§11.2 の前提崩壊：skewed `SampleClock` 比が `KC-15` で T0 を数分〜`Arm` 溢れにする（VERIFIED）
- **最小手順**: 2 台（または 2 stream）の模擬 Run で、Radio A を X3xx 奇数間引き `D = 251`（`reference_ppm = 0` → `ratio = 1255/1`）、Radio B を `1 MS/s`・`reference_ppm = +0.5`（`ratio = 2_000_000_000 / 2_000_001`）にして `arm()` する。または奇数間引き 4–5 本（`D = 251, 249, 247, 241, 239`）＋ずれた 1 stream を組む。
- **観測される誤った結果**: `KC-15`（`crates/ezsdr-kernel/src/coordinator/pipeline.rs:758-775`）が `L = lcm(num)` を取り、前者では `L = 502_000_000_000` ticks で **`T0` が最大 502 秒（8.4 分）先へ飛ぶ**（`36-sim-impairments.md` §11.2 の「最大 2 s」に反する）。後者では `u64`/`i64` が溢れ **`Stage::Arm` が `KC-15: overflow` で失敗**する。1 台のみでも `start_lead_ns = 5 ms` で `T0` が 2.0 s へ跳び、`MockRadio::arm`（`mock-radio/src/lib.rs:3021`）の `timeline::lattice(now, ratio)`（`radio/src/timeline.rs:417`）も 2 s 単位に丸まる。
- **根拠**: `crates/ezsdr-kernel/src/coordinator/pipeline.rs:756-776`, `crates/ezsdr-kernel/src/time/domain.rs:17,441`, `design/06-kernel-coordinator.md:253` (`KC-15`), `36-sim-impairments.md` §11.2–11.3, Q5。
- **Q5 への影響と対策**: `KC-15` は **Kernel 凍結対象**。TM-13a に一文だけ足して `KC-15` を凍結すると、凍結後に SCO を実装しても複数 rate / 奇数間引きの Run が壊れ、Kernel を直せなくなる。対策は (a) 凍結前に `KC-15` の `L` を「名目比または非 skewed stream のみ」とするか上限付きにする、あるいは (b) SCO を `SampleClock` ではなく resampler 側の位相/時間ずれで扱う（§11.2 の却下理由「1 時間で 3.6 ms」は 1 MS/s で壁時計 10 分超かかる非現実的長時間であり、数十秒 Run なら `10 ppm × 10 s = 0.1 ms` で 2 ms lead に収まる）かを凍結前に決める必要がある。

### B-2 [Blocking] Q1 の早期帯域制限 resampler が `delay_ns = 0` で CH-9（`f <= D_p`）と破綻し、回転前濾波で折り返す（VERIFIED）
- **最小手順**:
  1. 既定 profile（`crates/ezsdr-server/src/catalogue.rs:324`）や `36-sim-impairments.md` §4.1 の実測例（`"delay_ns": 0`）で、Q1 決定の帯域制限 resampler を有効にする。
  2. `fs_tx = 10 MS/s`, `fs_rx = 1 MS/s`, `f_s - f_r = +300 kHz`（門 `< 500 kHz` を通過）で、TX ベースバンド `+300 kHz`（RX ベースバンド `+600 kHz`＝帯域外）と `-600 kHz`（RX ベースバンド `-300 kHz`＝帯域内）の 2 トーンを送る。
- **観測される誤った結果**:
  1. ゼロ位相・対称 sinc/Lagrange resampler は先読み `f > 0` を要するため `D_p = 0` で CH-9（`f <= D_p`, `design/11-simulation-channel.md:107`, `36-sim-impairments.md` §6.2/§8）を満たせず **prepare 拒否か CH-9 違反**になる。逆に因果フィルタ（群遅延 `G > 0`）にすると全 path に `G` sample の偽遅延が乗り、`timed_loopback.py`・既存 `mock_channel` test・`measure_device.py` の遅延往復一致（§13）がすべて壊れる。`delay_ns = 25 µs` でも `100 kS/s`（`T_tx = 10 µs`）で 16-tap 半幅（`160 µs`）なら同様に破綻。
  2. `36-sim-impairments.md` §6.2 の式 `e^{j2π(f_s − f_r)t} · [path stage](v)` の順で resampler が `v` を回転**前**に `±rate_rx/2` で濾波すると、`+300 kHz` 成分が通過後に `+600 kHz` へ移り **`-400 kHz` へ折り返す**一方、本来 `-300 kHz` で聞こえるべき `-600 kHz` 成分が消える。
- **根拠**: `crates/ezsdr-server/src/catalogue.rs:324`, `design/11-simulation-channel.md:107` (CH-9), `36-sim-impairments.md` §4.1, §6.2, §7, §8, Q1。
- **対策**: (1) resampler は「同 rate・整数 TX sample 遅延・`Δf = 0`」ではバイパス（遅延 0 維持）し、補間が必要な path には最小 `delay_ns >= f` を要求するか、因果遅延 `G` を明示計上する仕様を確定する。(2) 抗折り返し濾波は `e^{j2π(f_s − f_r)t}` 回転**後**（あるいは核を `Δf` 変調した帯域通過補間）で行い、門も `|f_s - f_r| < (rate_tx + rate_rx) / 2`（帯域重なり）へ改める。

### B-3 [Blocking] Q7（外部 LO の周波数シフト段）と §6.1（TX stage は予約時一回・時刻非依存）が矛盾（VERIFIED）
- **最小手順**: Q7 のとおり外部 RF ボードの LO ずれ `Δf = 100 Hz` を TX stage 列に入れ、`1 MS/s` で長さ `L = 1024` sample の `repeat` burst を送る（または `Δf = 600 kHz` を入れて RX `1 MS/s` で受ける）。
- **観測される誤った結果**: §6.1 は TX device stage を予約時に一度だけ流し（`repeat` は 2 周目の 1 周期を `segment.samples` に保存）、時刻非依存に限る（`36-sim-impairments.md` §6.1）。`e^{j2πΔf t}` は時刻依存のため、1 周期保存すると wrap ごとに位相が `2π · 100 · 1024 / 1e6 ≈ 0.643 rad` **不連続ジャンプ**する。また `Radiated.frequency_hz` が変わらないため、外部 LO オフセットが大きい場合に帯域門の判定が誤る。
- **根拠**: `crates/ezsdr-mock-radio/src/channel.rs:206-232` (`TxShared::radiated`), `36-sim-impairments.md` §6.1, §8, Q7。
- **対策**: 周波数シフト段（外部 LO オフセット）は `Stage` のサンプル変換に混ぜず、チャンネルの **実効搬送波周波数 `frequency_hz` へのオフセット（+Hz / +ppm）** として放射時（`Radiated.frequency_hz`）および受信時（`f_r`）に加算する。これにより `repeat` の位相連続性・帯域門・遅延位相 `-2π f_s τ_p` がすべて物理どおりになる。

### B-4 [Blocking] `measure_device.py` の配置が `EA-18` / `v58_10` に違反し、外部 PA 測定に 30 dB 減衰規則は危険（VERIFIED）
- **最小手順**: `36-sim-impairments.md` §12 どおり `python/examples/measure_device.py` を置き、`sim.devices`/`sim.channel` の書き出しと Manifest の `ezsdr.radio.uhd.device` 読み取りを実装してテストを実行する。また Q6 の外部 PA（例 +33 dBm = 2 W）を「30 dB 減衰器」経由で USRP RX へ繋ぐ。
- **観測される誤った結果**:
  1. `v58_10_experiments_name_no_mock_type`（`crates/ezsdr-acceptance/tests/v58.rs:103-114`）は `python/examples/*.py` 内の `"sim.channel"`, `"ezsdr.radio"` 等を禁じており **即 FAIL** する（`EA-18`, `design/16-easy-api.md:206`）。なお `sim.devices` も `EA-18` と `v58_10` の禁止語へ追加が必要。
  2. 外部 PA 出力 `+33〜+40 dBm` に対し 30 dB 減衰では USRP RX 入力が `+3〜+10 dBm` に達し、**RX フロントエンドの線形上限（約 -15 dBm）・定格上限を突破して破損しうる**（また小電力 SMA 減衰器自体が焼損する）。素の USRP の PA 圧縮測定（M2）でも RX を線形に保つには 30 dB では不足しうる（INFERRED: UBX TX 最大約 +20 dBm なら RX 線形維持に 40 dB 以上＋RX gain 変更による圧縮側切り分けが要る）。
- **根拠**: `crates/ezsdr-acceptance/tests/v58.rs:103-114`, `design/16-easy-api.md:206` (EA-18), `plan/maintenance/bench-env.md:5,13`, `36-sim-impairments.md` §12, Q6。
- **対策**: `measure_device.py` は `python/examples/` 外（例 `python/tools/`）に配置する。外部 PA / 圧縮測定の安全手順では「30 dB 固定」をやめ、`P_tx_max + G_ext_pa - Atten <= P_rx_linear_max`（かつ減衰器耐電力確認）の鎖別チェックと owner 確認を必須にする。

### M-1 [Major] Q3 の 2 次元 `lookup`（`frequency_hz` × `gain_db`）が非格子・`pa_table`・位相・計数単位で未定義（VERIFIED）
- **最小手順**: 周波数を `gain = 0 dB` で 3 点、gain を `1 GHz` で 3 点（L 字型、直交格子でない）測った `points` に `lookup: "linear"` や `"nearest"` を指定する。また `pa_table` で `in_dbfs` 列の異なる 2 点、あるいは `phase_deg` が `+179°` と `-179°` の 2 点を補間する。
- **観測される誤った結果**: 非格子点列に対する 2 次元線形補間は定義不能。`nearest` も単位の異なる Hz（`10^9`）と dB（`10`）の距離尺度が未定義で、単純ユークリッド距離では 1 Hz が 1 dB に勝つ。位相の線形補間は `+179°` と `-179°` の中点を **`0°`（180° 誤差）**にする。さらに「測った点ちょうど以外で動いた回数」が `begin` 単位か sample 単位か（10 s × 10 MS/s = `10^8`）未規定。
- **根拠**: `36-sim-impairments.md` §4.1, §4.5, §9, Q3。
- **対策**: `points` の補間規則を明文化する（例：直交格子のみ `linear` を validate で許可するか、各軸 1 次元補間＋欠損拒否；`nearest` は正規化または軸優先順を明記；位相は最短角 `unwrap` 補間；`pa_table` の `rows` 補間は共通 `in_dbfs` 格子に揃えるか出力側で 2 回評価して補間；stats は `begin` 時の `(freq, gain)` 補間/クランプと `pa_table` の振幅クランプを別カウンタにする）。

### M-2 [Major] §6.1 `pa_table` / `memory_polynomial` を `gain_db` 前に置くと高 gain 側で Mock が実機より緩くなる（§59 違反, VERIFIED）
- **最小手順**: 外部 PA（または内部 PA）を `tx_gain_db = 0, 10, 20 dB` で測定して `pa_table` を作り、実験スクリプトで `tx_gain_db = 28 dB` を要求する。
- **観測される誤った結果**: §6.1 は `pa_table` を `10^(g_tx/20)` の**前**に baseband `in_dbfs` で適用し、`g_tx = 28` は端の `20 dB` 表にクランプする（Q3）。結果、圧縮率は `20 dB` のまま出力が線形に `+8 dB` 増え、**実機 PA より +8 dB クリーン（緩い）信号**が出る。`memory_polynomial`（S3）も `|x|^2 x` が `g^3` で効くため `gain_db` 前に置くと gain 変化に追従できない。
- **根拠**: `crates/ezsdr-mock-radio/src/channel.rs:226-231`, `design/vision/10-implementation-path-and-testing.md:105` (§59), `36-sim-impairments.md` §6.1, §8, Q3。
- **対策**: 内部 TX の `gain_db` に連動する外部 PA / 終段 PA は、`10^(g_tx/20)` を掛けた後の電力（`in_dbfs + g_tx`）を入力とする「出力段（post-gain）PA」として評価する（基準電力 `ref_gain_db` を持つ 1 枚の AM/AM・AM/PM 表で任意 gain の圧縮が自然に出る）。

### M-3 [Major] 記憶付き stage の境界仕様の欠陥（EOB 尾・`repeat switch`・`RxSequenceError`・`Begin`）（VERIFIED）
- **最小手順**: (1) TX に 32-tap `fir` または `memory_polynomial` を入れ、8 sample の短 burst（`x3xx::PACKETS` の範囲）を送る／`repeat switch`（MR-42）を行う。(2) RX に 32-tap `fir` を入れ、`sim.faults` で `rx_sequence_error`（MR-22）を注入する。
- **観測される誤った結果**: (1) §6.1 の「EOB の後の尾なし」により短 burst の畳み込み尾が即切断され、`repeat switch` で新 segment ごとに `begin()` が記憶を捨てて継目に不連続が出る。(2) `apply_rx_fault`（`mock-radio/src/lib.rs:943`）は `RxSequenceError` を restart 扱いしないため `begin()` が呼ばれず、RX `fir` が **2000 sample 欠落の両端を直接畳み込む**。また `Begin` に `RootInstant` や起動理由（初回 / `start_rx` / overflow）がない。
- **根拠**: `crates/ezsdr-mock-radio/src/lib.rs:943-957,1274`, `crates/ezsdr-radio/src/x3xx.rs:76`, `36-sim-impairments.md` §6.1, §6.3, §7。
- **対策**: RX `RxSequenceError` 時も `begin()`（または `on_gap(lost)`）でフィルタ状態をリセットする。`Begin` に `at: RootInstant` と理由を持たせる。TX の EOB 尾打切りと `repeat` 過渡破棄・switch リセットは明示 Ceiling として KL-17 に記す（または EOB 尾長を `segment` 長へ含めて `retire` と整合させる）。

### M-4 [Major] S5 skewed ratio の実機非再現リークと MockRadio 内部への波及（VERIFIED）
- **最小手順**: S5 で `reference_ppm = +0.5` を設定した MockRadio で Run を動かし、CaptureSink に保存しつつ Python から `sdr.rx.next_at(...)` や `status["sample_clocks"]` を読む。さらに `rx_head` と `closed_short_gap` を確認する。
- **観測される誤った結果**:
  1. `SampleClockRecord.nominal_rate`（`time/domain.rs:486`）→ `sigmf-meta`（`sink-capture/src/lib.rs:537`）と `status["sample_clocks"]`（`server/src/lib.rs:266`）→ `Session.next_at`（`python/ezsdr/session.py:690`）が **真の skewed rate（`1_000_000.5 Hz`）を露出**する。実機 USRP は自己水晶の真の ppm を知らず `1_000_000 Hz` を報告するため、模擬だけスクリプトが真の SCO をカンニングできる。
  2. `MockRadio::rx_head`（`mock-radio/src/lib.rs:1736-1740`）が `ratio` を整数除算するため `D = 200` が `199`（奇数）になり **settling head が 24→2 zero に化ける**。`closed_short_gap`（`radio/src/staging.rs:259-262`, 呼出 `mock-radio/src/lib.rs:2867`）も `ceil(15 µs · 1_000_000.5) = 16`（名目 15）となり RM-15 envelope がズレる。
- **根拠**: 上記 6 箇所。`36-sim-impairments.md` §11.2 は `rx_head` だけ INFERRED 注記しているが、`closed_short_gap` と `sigmf-meta`/`next_at` リークを見落としている。
- **対策**: S5 を採る場合も MockRadio の全 envelope 計算（`rx_head`, `closed_short_gap`, `timeline::lattice`, `rx_wait_ticks`）を名目比に隔離し、oracle リークは KL に明記する（あるいは B-1 対策 (b) の resampler 方式で回避する）。

### M-5 [Major] `_common.py::profile()` と `tx_delay_samples` が混載ボード・複数台構成を表せない（VERIFIED）
- **最小手順**: 実 bench Device #1（`bench-env.md:13`: slot A = OBX, slot B = UBX-160 v2）または 2 台（#1 OBX + #2 CBX, `bench-env.md:14`）を測った profile を `_common.py::profile()` で読み込む。
- **観測される誤った結果**:
  1. `_common.py:57-61` は `catalogue::default_profile`（`catalogue.rs:300-325`, UBX×2 固定）の `environment` だけを浅く merge するため、OBX/CBX/2 台の `selector`（周波数範囲・レイアウト）が反映されず、CBX（1.2–6 GHz）や OBX（〜8.4 GHz）の profile が UBX 枠で動く／拒否される。
  2. `tx_delay_samples`（§4.1）が fragment 単位の単一 `{rate: samples}` マップのため、同一 radio 内で channel ごとにボード・遅延が異なる構成（OBX と UBX、または multi-device MockRadio の device 0 と device 1 の KL-50 オフセット）を書けない。
- **根拠**: `python/examples/_common.py:46-69`, `crates/ezsdr-server/src/catalogue.rs:300-325`, `plan/maintenance/bench-env.md:13-14`, `KNOWN_LIMITATIONS.md:87-92` (KL-50), `36-sim-impairments.md` §4.1–4.3。
- **対策**: `tx_delay_samples` は channel ごと（`tx.<c>.delay_samples` または channel 省略時全体既定）にし、実測 profile ファイルには任意で `selector` 上書き（または完全な BindingProfile 生成）を持てるようにする。

### M-6 [Major] 利用者 Rust stage の検証境界・決定性保証と `Medium::field_block` の lock / 帯域門（VERIFIED）
- **最小手順**: (1) 未登録の `model: "lab.cubic"` や壊れた独自 param `a3: "bad"` を書いた profile で `validate()` を通す。(2) 外部 crate の stage が `Instant::now()` や `HashMap` を使う。(3) `S1a` で `Medium::field_block` が `self.state` の Mutex を握ったまま `tx.radiated_block` を呼ぶ（loopback 経路）。
- **観測される誤った結果**:
  1. `ezsdr_sim::register`（`ezsdr-sim/src/lib.rs:78`）と `catalogue::registries()`（`catalogue.rs:76-95`）は引数なしで登録するため、`DevicesCheck` は compile-in 済み stage 一覧を知らず、未登録 id・hash 違い・param 不正が `validate()` を通り `prepare()` まで遅延する（`NX-3` と同じだが `36-sim-impairments.md` §4.5 の表に param 検証が `prepare` 側になる点が明示されていない）。
  2. `po_11_no_hashmap_and_no_wall_clock_in_simulation_code`（`acceptance/tests/governance.rs:191-235`）は workspace 内 crate しか検査しないため、外部 crate の非決定性は自動検知不能。`StageImpl.hash` も自己申告で、実装変更時の更新漏れを検知できない（`NX-3` と同じ Ceiling を明記すべき）。
  3. `Medium::field_block` で Mutex を解放せず `radiated_block` を呼ぶと loopback でデッドロックする（CH-8）。また S1a の現行コード（`ezsdr-sim/src/channel.rs:365-398`）は `rate_rx` を引数に持たないため、S1a でブロック API に `rate_rx` と `Grid` を最初から含めないと S1b で再破壊する。
- **根拠**: `crates/ezsdr-sim/src/lib.rs:78`, `crates/ezsdr-server/src/catalogue.rs:76-95`, `crates/ezsdr-acceptance/tests/governance.rs:191-235`, `crates/ezsdr-sim/src/channel.rs:365-398`。
- **対策**: `field_block` は `Medium` ロック解放後に `radiated_block` を呼ぶ契約を明文化し、S1a の署名に最初から `rate_rx` を載せる。外部 stage の `validate` vs `prepare` 境界と `po_11`/hash Ceiling を spec に明記する。

### M-7 [Major] UHD の FPGA 自動 RX DC offset 補正（既定 ON）の見落とし（INFERRED）
- **最小手順**: `measure_device.py`（M1）で X300/UBX の TX を止めて平均 IQ を測り `rx dc_offset` とする、あるいは直流付近のトーンで LO 漏れ・利得を測る。
- **観測される誤った結果**: UHD の X300 FPGA は既定で RX DC offset 自動追跡（`set_rx_dc_offset(true)`）が働く（INFERRED: UHD ソース未確認・draft 付録も未確認）。この状態で測った DC は追跡後の残差（ほぼ 0）になり、近 DC トーンもノッチで減衰し、実機と模擬の乖離要因になる。
- **根拠**: `36-sim-impairments.md` §12, 付録（「X300 の受信 DC の自動補正の既定」を未確認と記載）。
- **対策**: M1 実装前に実機 / UHD 4.10 ソースで RX DC / IQ 自動補正の既定状態を確認し、`measured` に記録する（LO 漏れ測定のオフセット `Δ` は自動 DC ノッチ帯域の外に十分離す）。

### m-1 [Minor] 長 Run の `f64` 位相精度・非 1 GHz root の `D_p` vs `τ_p`・1 MiB 複数節の header/Manifest 肥大（VERIFIED）
- `36-sim-impairments.md` §6.2 の `(f_s - f_r)·t` を素の `f64` 積で計算すると、`Δf = 50 MHz`・`t = 10^5 s` で `5e12` 周期となり `f64` 仮数部 53 bit の下位が落ち位相が劣化。`RootInstant` から 1 周期で剰余を取れば防げる。
- 非 1 GHz root（`ch_04_a_delay_rounds_up_to_a_root_tick`, 250 MHz）で `D_p = 4 ns` と `τ_p = 1 ns` がずれる点は `τ_p = D_p / R` に揃えるか明記すべき。
- `sim.devices` と `sim.channel` 各 1 MiB でも `BindingProfile` 全体が Manifest に逐語保存（`SB-27`）され、16 MiB header（`server/src/transport.rs:88`）を圧迫・canonical JSON hash を重くする。上限 1 MiB は妥当だが複数 radio・大表時の注意書きが要る。

### m-2 [Minor] 過剰設計の指摘（研究プロジェクトの釣合い / Ponytail）（VERIFIED）
- **S3 の組み込み 5 種（計 ~1,500 行、全体 ~7,700 行）は先取り過多**: S2 で 15 行の Rust `Stage` 差し口が入れば、利用者は自分の実験に要る `fading` / `memory_polynomial` / `gain_sequence` を即書ける。Vision §63（「GNU Radio の DSP ブロック群を再実装しない」）に沿い、S3 は**実際に実機検証で欲しくなった 1〜2 種（例 `phase_noise`）だけに絞り**、残りは S2 の利用者例へ逃がすべき。
- **「一つの差し口」と言いつつ `Stage` と `PathStage` の 2 trait に分裂（§1 vs §7）**: 帯域制限 resampler を `Medium` 組み込みへ前倒しするなら、`PathStage` の窓引き（`reach() -> (b, f)`）を S2 で一般公開する動機が薄い（`shift` も `fading` も点ごと・無窓で `Stage` 1 本で済む）。trait は 1 本に保つほうが保守と将来の WASM ABI 移行も軽い。

---

## 4. 将来項目の閉塞点検

| 将来項目 | 閉塞するか | 理由と条件 |
|---|---|---|
| **MIMO 相関** | 閉塞しない（条件つき） | 現行の 1-coupling 単位 stage では相関 fading を書けないが、`sim.channel` に後で optional `groups`（`N_tx × N_rx` 行列 stage）を足せる設計を保てば閉塞しない。 |
| **2 台の時刻差（KL-50）** | **一部閉塞リスク** | multi-device MockRadio（`devices: 2`）は 1 fragment。`sim.devices.<fragment>` に channel / timekeeper 別の offset 欄（または M-5 の channel 別遅延）を許さないと KL-50（`-10..+3` tick）を表せない。 |
| **WASM（Phase 11）** | 閉塞しない | `#[repr(C)] Iq { re: f64, im: f64 }` と値型 `Grid` の block 署名なら WASM 線形メモリへ素直に写せる。ただし `PathStage` の窓型を複雑化しないことが条件。 |
| **`33-radio-generality.md`** | 閉塞しない | `sim.devices` は `x3xx` 固有型に依存せず HackRF（`sc8`・半二重・多段 gain）/ bladeRF（Q11・周波数依存 gain）にも適用可。ただし `points` のスカラー `gain_db` は HackRF 多段 gain では合算値になる点は許容範囲。 |

---

## 5. 判定（Verdict）と owner が決めるべき項目

**判定: REVISE（差し戻し — 下記 4 点の修正・決定後に S1a から着手可）**

1. **Q5 / S5（SCO と凍結前 Kernel）**: `KC-15` の `L = lcm(num)` による T0 爆増・`Arm` 溢れをどうするか——**(a)** 凍結前に `KC-15` も改定（skewed clock を `L` から除外／上限化）して TM-13a と組にするか、**(b)** SCO は resampler 側で扱い Kernel は一切触らないか（推奨：**(b)** または **(a)** の明示決定。TM-13a 一文だけでは凍結後に詰む）。
2. **Q1 の帯域制限 resampler と `delay_ns = 0`（B-2）**: `delay_ns = 0` の loopback で **(a)** 同 rate・整数遅延・`Δf=0` はバイパスし、補間が必要な path だけ `delay_ns >= f` を要求するか、**(b)** 因果遅延 `G` を許容して既定遅延に足すか。あわせて抗折り返しを「周波数回転の**後**」に置くことの確定。
3. **Q7 の外部 LO オフセット（B-3）**: TX/RX のサンプル変換 stage ではなく、実効搬送波周波数 `frequency_hz` へのオフセット宣言（Hz / ppm）として `Radiated.frequency_hz` と受信 `f_r` に反映する形へ修正してよいか。
4. **M1/M2 の安全・配置・スコープ（B-4, M-1, M-2, m-2）**: (i) `measure_device.py` を `python/tools/` へ置くこと、(ii) 外部 PA 測定の減衰量を鎖ごとの電力計算で決めること、(iii) 2D `lookup`（格子要件・位相 unwrap・計数単位）と post-gain PA の順を確定すること、(iv) S3 を先取りせず S1a→S1b→resampler→S1c→M1→S2 までを主計画とし、`PathStage` を削って `Stage` 1 本に絞るか。
