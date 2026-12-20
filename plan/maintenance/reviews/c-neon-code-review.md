# Step C (RF front end C2) Step-End Code Review

## 1. 失敗しうる具体的な操作列（9 件）と検証結果

1. **自己 loopback（`receive` が自身の `radiate` を `hear` する）**: `Medium::field` (`S/channel.rs:477`) は `gather` 内で lock を解放してから `receive` を呼び，`hear` も `gather` 後に lock を解放して `radiate` を呼ぶ．`Rf::tx` の `TxShared::radiated` は都度 plan lock を取って解放する．単一 `Evaluation.latch` を入れ子全体で共有し，最初の誤りが勝ち，値を捨てても消えない（`H6`, `H7`, `H8`）．**OK**
2. **2 台が双方 front end を持ち同一 round で相互に聞く（A ↔ B）**: `Radiate` は `Air` を持たないため再帰は深さ 2（`receive → hear → radiate`）で止まる．両者とも `s_m ≤ x ≤ a < now`, `a - k·T_r ≤ a < now`, `j - back`（`back ≥ 0`）で確定値のみ読み（CH-9），`horizon` が相手の未更新 floor を保つため step 順に依らず同一 bit になる．**OK**
3. **W = 65 536，200 MS/s 送信 × 遅い受信（x3xx ~98 kS/s / ideal 1 Hz）**: `release_and_retire` の `delay` は `i64::from(mode.window).saturating_add(delay)`，`read_floor` は `i128` checked 演算，`extra_labels` は `u128` 交差積＋`i64` 飽和加算で溢れなし．`T0 = 0` 付近の負の `a - W·T_r` も `m < 0` で安全にスキップ．保持量は ~1 GiB/ch（x3xx 最悪）で KL-19/KL-63 と一致．**OK**
4. **Run 途中の retune / rate 変更中に front end が W sample 遡る**: rate 変更は RM-21 で Kernel 拒否（`T_max`, `e_c` は `arm` 後不変）．TX retune（`frequency_hz`/`gain_db`）は `TxPlan::fold` が `W + e_c` だけ下げて保持し `radiated` は `j - back` の瞬間で timeline を引く（`R2b`, `R7`）．RX 再開（`stop_rx` → retune → `start_rx`）は停止中 `next_read = u` から `n_rx + W` 下げた floor を保つため `origin - (D_r + W)·T_r ≥ floor` が成立．**OK**
5. **reader の窓が repeat switch を跨ぐ**: `admit` が旧 repeat の `end` を新 repeat の `start` に切り，`retire` は `read ≥ end`（`W + e_c` 減算後）まで旧 segment を保持．`TxShared::radiated` は `j - back < segment.start` で旧 segment へ降り `(j - back - start) % len` で読む（`ch_08_back_reads_an_older_label`, `R1`, `c_a_switched_repeat_is_retained_by_the_slow_readers_floor`）．**OK**
6. **orderly `Stop` 中に `radiate` が panic する**: `publish_rx` は `mode.medium.has_front_end()` で `self.user_code_failed = true` を立てるため，reader 自身に front end がなくても `stop` (`M/lib.rs:3616`) / `stop_at` (`:1824`) の `catch_unwind` が panic を保持し，以降の受信 stream で user code を呼ばず `rx_finish` と `release(Never)` を完了してから再送出する（Kernel は `StopProviders` の cleanup failure として reader 名で記録）．**OK**
7. **`sim.channel` のない radio に `frontend` を書く**: `MockRadio::prepare` (`M/lib.rs:3338`) で `radio_spec.is_some()` が真となり，`make_front_end` や `join` の前に `MR-44: sim.radios.<radio> needs sim.channel, which this Run does not have` で拒否．**OK**
8. **同一 Spec / `frontend` 付き Profile を UHD binding で動かす（§59）**: 同一 Spec は `sim.radios` を持たないためそのまま動作．`frontend` 付き Profile は `assemble` が常に `RadiosCheck` を登録するため，shipped server では `validate` で未登録 model 拒否，example server では `validate` を通り `UhdRadio` が `sim.radios` を無視する（KL-20, KL-63 と一致）．Mock は X310 envelope の内側でのみ front end を呼ぶため緩くならない．**OK**
9. **`frontend` に stage，`stages` に front end，および shipped server の Python 利用者**: `implementation_of` (`S/radios.rs:527`) が `id → kind → hash` の順で判定し，kind 不一致は `(see the server's --list-stages)` を含まない専用文で拒否されるため Python `STAGE_HINT` は付かない．shipped server 上の未登録 `lab.iq_mixer` は `connect()` の `RunEnded` に `STAGE_HINT` が付き，`run()` には付かない（`test_example_server.py`）．**OK**

## 2. 項目別チェック結果

- **Spec 適合性**: CH-4/6/8/9/12/13/14，SE-6，MR-32/33/35/44/45，EA-7/10d すべて実装と整合．owner 決定 Q1–Q7 も文言・挙動とも一致．
- **決定性（CH-11）**: `draw(key, n)` は `SimRng::next_u64` と同じ `mix` を共有し `n = u64::MAX` で wrapping．`stage::check` の front-end 版は 2 instance × 2 順列（`order-a`/`order-b`）× 256 瞬間 × 2 rx ch × 2 周波数を bit 比較し，window 65 536 でも全 port 非零・負 label 回避の `base` を確保．
- **Lock 順・再入**: `Medium::state` lock は `gather`・`horizon`・`has_front_end`・noise 抽選時のみで即解放され，user code や `TxShared` lock と入れ子にならない．`reclaim_tx` も `horizon` 収集後に `TxShared::plan` lock を取得．
- **保持（CH-12）**: `e_c = ceil(T_max / T_c)` は `u128` 交差積（最大 `(2^64-1)^2 < u128::MAX`）と余り加算で溢れなく，`i64` 飽和加算で `retire`/`fold` 双方に適用．`floor(u) - floor(v) ≤ ceil(T_q / T_c) ≤ e_c` も厳密に成立．
- **Lifecycle**: 単一 `user_code_failed` 印が `has_front_end()` で `publish_rx` 全体を覆い，channel 0 の rx stage 成功後も `self.user_code_failed = front_end` で維持され，全 channel 成功時のみ降ろされる．失敗後は `emit_rx_until` / `advance` / `step` / `stop` / `stop_at` が二度と user code を呼ばず，`cleanup` で初期化．
- **保守性**: 各規則の家が一つ（`mix`, `FrontEndContext::new`, `implementation_of`, `add_component`, `point_of`, `gather`, `extra_labels`, `make_front_end`, `Kind::name`）に収まり，既存 mutation anchor も重複なく維持・付け直し済み．
- **Test 品質**: 独立した手計算・oracle（`SimRng`, `hears`, `mu_nu`, 忘れない双子 `Z`, plain `Medium`）で検証し，空振り防止（信号非零・退避発生・全 seed 相違・同一 round 証拠）も入っている．`C-01`–`C-96` の mutation 行も細粒度．
- **UX・KL**: 各拒否文（kind 不一致，prepare 3 種，MR-45 各種，`lab.iq_mixer` param 各種）は path・model・直し方を明示し明瞭．KL-63 / KL-19 / KL-62 は未実装の S2/S3 を "planned (not built)" と明記し実装と齟齬なし（下記 Minor 1 の用語の曖昧さのみ）．

## 3. 指摘（Findings）

### Minor 1: KL-19 / KL-63 item 12 の保持式における `floor` の語義が MR-35 の read floor と二重計上に見える
- **場所**: `KNOWN_LIMITATIONS.md:297`, `KNOWN_LIMITATIONS.md:316`
- **シナリオ**: 式 `(now - floor) + W_r*T_r + tau_p + tau_c + (W_x + e_c)*T_c + W_p` の注釈で `floor` を `the slowest reader's read floor` と定義しているが，MR-35 (`design/09-mock-radio.md:240-241`) および `M/lib.rs:3139-3152` の read floor は既に `(n_rx + W_r) * T_r` を差し引いた値．仕様を読む利用者が `W_r*T_r` を二重に足すか `tau_rx` の扱いに迷う恐れがある（x3xx 最悪 ~1 GiB の数値自体は正確）．
- **修正案**: 注釈の `floor` を `the slowest reader's read cursor before its window`（あるいは `un-windowed read floor`）のように一語補う（owner 確認済みの KL 文なので最小の補足に留める）．

### Minor 2: `add_component` での `f64` オーバーフローによる `NaN` が plain receiver で黙って 0 になる
- **場所**: `crates/ezsdr-sim/src/channel.rs:614-618`, `crates/ezsdr-sim/src/channel.rs:652-654`
- **シナリオ**: front end の `radiate` が有限だが巨大な `Tone`（例: `(1e308, 1e308)`）を返し，coupling の `gain_db`（最大 400 dB = `1e20`）と回転の積和 `gain.0 * y.0 - gain.1 * y.1` が `Inf - Inf = NaN` になった場合，受信側に front end も rx stage もなければ `field` は `Ok((NaN, ...))` を返し，`MockRadio::publish_rx` の `quantize(f32::NAN)` がエラーも `rx_clipped` も出さず静かに `0` に丸める（受信側に front end があると誤って受信側が MR-45 で名指される）．
- **修正案**: `Evaluation::sum` の front-end 経路で `add_component` 後に `!(total.0.is_finite() && total.1.is_finite())` なら `self.fail(&entry, ...)` で latch するか（通常経路の挙動は変えない），CH-14 の Ceiling として明記する．

### Minor 3: front end 付き受信での `Medium::field` が未使用の `sources` を毎 sample 確保・解放している
- **場所**: `crates/ezsdr-sim/src/channel.rs:478`, `crates/ezsdr-sim/src/channel.rs:508-525`
- **シナリオ**: 受信 radio に front end がある（`own.is_some()`）場合，`field` 冒頭の `self.gather` が lock 内で全 path の `Vec<Source>` と `Arc` clone を構築するが，`match &evaluation.own { Some(own) => ... }` で `sources` を一切使わず即 drop し，`air.hear` 側で再び `gather` する．機能バグではないが毎 sample の hot path で無駄な heap allocation と atomic refcount 更新が走る．
- **修正案**: `gather` に `collect_sources: bool`（または `own.is_none()` のときだけ `sources` を詰める分岐）を持たせ，`field` では `own` があれば floor 検査と `sigma` / `own` 取得だけに留める（CH-12 の `debug_assert!` は 1 か所のまま維持）．

### Minor 4: `stage::check` の front-end 版は `receive` が `air.hear` を呼ばない model の `radiate` を検査しない
- **場所**: `crates/ezsdr-sim/src/stage.rs:397-408`
- **シナリオ**: 送信専用のつもりで `receive` を `Iq::ZERO` で明示オーバーライドした（既定実装を使わなかった）front end や，与えた `params` で `receive` が `hear` を呼ばない front end を `stage::check` に渡すと，`radiate` が一度も呼ばれず，`radiate` 内の `rf.tx(9, 0)`・`NaN`・隠れた可変状態が `Ok(())` を通過する．
- **修正案**: `check_front_end` の Medium に front end なしの補助受信 radio を 1 台 join して同じ 2 順列で `field` を評価するか，`FrontEnd` / `stage::check` の doc に「`radiate` は `receive` の `hear` 経由でのみ呼ばれる」旨を一文添える．

### Minor 5: CH-13 要約文と `FrontEnd` schema の軽微な非対称
- **場所**: `design/11-simulation-channel.md:134`, `crates/ezsdr-sim/src/radios.rs:117-123` (`schemas/sim/radios.v1.json:23`)
- **シナリオ**: (a) CH-13 134 行目の列挙文が `a missing, non-string or wrong hash on an Other stage` のままで `frontend` と kind 不一致を含んでいない（130 行目の本文には記載あり）．(b) `FrontEnd` の JSON Schema は `model: {"type": "string"}` で，`Stage` の `Other` 側にある `"not": {"const": "gain_table"}` がない（reader 自体は kind 検査で拒否する）．
- **修正案**: 134 行目に `or FrontEnd, or a model of the wrong kind` を補い，必要なら `FrontEnd` schema の `model` にも `"not": {"const": "gain_table"}` を揃える．

## 4. 判定

**PASS with minors**

Model: Gemini Neon
