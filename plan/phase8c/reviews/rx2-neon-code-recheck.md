# RX-2 step-end コードレビュー修正再確認

**モデル**: Gemini（Neon・高推論） / 読み取り専用レビュー（build・test・git 書き込み未実施）

## 1. M1 修正を壊し得る 6 操作列（`rx_replay_release` / `readout_floor` / `rx_readout_queue`）
1. **未 settle の録音を跨ぐ step での Stop（故障確認→Major 1）**: A(s0, order 1, cut 31ms, ready 41.064ms, end 57.064ms), B(s1, order 2, cut 21ms, ready 31.064ms). 25ms まで進めて B のみ settle させ、`step(65ms)` に Stop（TX や off の s1 等）を載せる。`handle_action` が `advance` より先に `rx_replay_release(65ms)` を呼ぶため B だけ 57.064ms に固定され、未 settle の A は固定されず `floor=65ms` で `[65, 81]` に押し出される。B が A より先に配信され、booking order と単一 link 直列化が破れる（A 単独でも開始済み readout が 41.064ms→65ms へ移動）。
2. **TX stream の Stop／拒否される TX Stop**: `lib.rs:2484` は `Direction::Tx` 分岐や `tx_stop_fits` 拒否の前に `rx_replay_release(now)` を無条件実行する。全 wakeup を踏む駆動では開始済み RX が既に `stream.readouts` にあるため無害だが、列 1 と組むと RX 無関係の Stop で RX readout が壊れる。
3. **先行録音を消去せず短縮する Stop**: A(order 1, 11–211ms) を 70ms の Stop で短縮。`A.ready = 70 + 2·w_r > 70`, `A.end > 70` のため後続 B は `A.end` 待ちとなり `floor=70` は影響しない（OK）。
4. **同時刻の 2 Stop と release 時刻の `start_rx`**: 100ms に `Stop(s0)`（A 消滅）＋`Stop(s1)`、および `Stop(s0)`＋`start_rx(s1)`（両順）。Mock と `ref_replay.rs` は一致し、B は 100ms 開始・次 start の ready も RM-25 通り（OK）。
5. **消滅予約の後ろに 3 readout＋第 1 readout 中の追撃 Stop**: B/C/D が `[100,117],[117,134],[134,151]` で直列化。105ms の次 Stop で B は 100ms に固定され、C/D は不変（OK）。
6. **不正 target の拒否 Stop**: `lib.rs:2481-2483` で `rx_replay_release` 前に早期 return するため無影響（OK）。

## 2. Findings

### Major 1 — `rx_replay_release` が未 settle segment を取りこぼし、無関係な Stop でも `readout_floor` を上げる
- **箇所**: `crates/ezsdr-mock-radio/src/lib.rs:2484, 3885-3890`, `crates/ezsdr-mock-radio/src/rx_replay.rs:161-175, 206, 306-321`
- **故障シナリオ**: 上記列 1・2。`step(u)` が `handle_action`→`advance(u)` の順で走るため、`u` より前に cut・ready を過ぎた未 settle segment A（`running`/`plan` 内）は `stream.readouts` ループ（`rx_replay.rs:312`）に現れず固定されない一方、後続の settle 済み B だけ `readout.start = Some(57.064ms)` に固定され、`floor = 65ms` が A を 65ms へ後ろ倒しする。結果、開始済み A が移動し、`rx_readout_due:206` が B の固定 start を直接読むため B が A より先に配信され単一 link 上で重複する（単一 `step` が cut と readout を跨ぐ契約は `tests/mock_layout/rx_replay.rs:995` でも前提）。
- **修正案**: (a) RX の `book_rx(Stop)` 前後で実際に queue から消えた（cut=0 になった）予約があるときだけ `readout_floor` を更新し、TX Stop／拒否 Stop／短縮のみでは触らない。(b) 固定した開始時刻は `stream.readouts` ではなく予約 `order` 単位の `BTreeMap<u64, i64>` 等に保存し（`rx_readout_queue` と `rx_replay_settle` で参照、完了時削除）、未 settle で既に開始していた segment も動かさない。列 1 の回帰テストを追加。

### Minor 1 — `ref_replay.rs` の `publish` doc コメントが旧仕様のまま偽
- **箇所**: `crates/ezsdr-radio/tests/generator/ref_replay.rs:271-273`
- **故障シナリオ**: `.max(now)` は `:294, 303` で削除済みだが、直前のコメントに「or at `now` when the queue changed under them and their due instant is past ... what was due by then goes out at that step」と残存し、M1 で禁止された旧挙動を仕様と誤認させる。
- **修正案**: `release` の下限と開始済み保持により各 block は本来の due 時刻に出る旨へ更新する。

### Minor 2 — `KL-XX` の Python `capture()` timeout 過大表現と staged 値・明示 `timeout` の欠落
- **箇所**: `KNOWN_LIMITATIONS.md:325, 333`（根拠 `python/ezsdr/session.py:660-671, 745-751`）
- **故障シナリオ**: `:325` の「`n / rate + 1` seconds by default, which is less than the record plus its readout takes」は短い録音（例: 1 MS/s・2,000 samples で計 ~27ms < 1.002s）では偽。また `Rx.start(frequency/gain/antenna)` が拒否されても先行送信値が staged のまま残る点（`Evidence:334` に `mr_46_a_refused_start_keeps_the_staged_values` を挙げながら本文未記載）と、明示 `timeout` の回避策が欠けている。
- **修正案**: 「which can be less than ... (for large records or queued readouts)」へ改め、`Rx.start()` 拒否時に先行送信値が staged に残る点と明示 `timeout` を追記する。

### Minor 3 — `design/09-mock-radio.md` MR-21 Test 列のカンマ欠落
- **箇所**: `design/09-mock-radio.md:171`
- **故障シナリオ**: 2 テスト名間のカンマ欠落。
- **修正案**: `` `mr_21_a_cut_at_the_faults_instant_comes_before_the_fault`, `mr_21_a_stop_in_a_later_round_does_not_revise_the_processed_fault` `` とカンマを補う。

## 3. 確認項目 (1)–(5) の結果
- **(1) M1**: 全 wakeup 駆動では下限・不移動が成立するが、未 settle 跨ぎ step で破綻（Major 1）。`ref_replay.rs:191-194,233,314-328` は `ezsdr_radio::replay` を呼ばず独立実装だが layer に M1 freed のカウンタ下限はない。新規テスト（`tests/mock_layout/rx_replay.rs:733-801`）の手計算は 1 GbE（80 MB/s, 15ms）・`W=5.032ms`・`L=10ms` で block1 `115.1ms`、block5 `115.5ms`、block20 `117.0ms`、次 origin `132.032ms`、開始済み維持 `76.164ms` とも正確。`RX2-63`/`RX2-64`（`mutations.json:60071-60089`）は各テストを落とす妥当な mutant。
- **(2) M2**: RM-25（`design/07-radio-model.md:302`）・MR-21（`design/09-mock-radio.md:170`）は `lib.rs:1271-1276, 3216-3224, 3885-3890` と一致。host（`tests/mock_layout.rs:1005-1021`）と Replay（`tests/mock_layout/rx_replay.rs:682-698`）はともに `step(f)` 後に `push(stop)`→`step(f)` で同一 `f` の後続 round を作り、s0 の fault が改定されないことを固定。
- **(3) M3 (`KL-XX`)**: Minor 2 を除き全記述がコード・設計と一致（UHD 拒否: `ezsdr-radio-uhd/src/provider/mod.rs:265`, `design/18-uhd-radio.md:199,212`／Python `params:{}` と `n/rate+1`: `python/ezsdr/session.py:669,751`／有限・alignment・T0 なし: `design/07-radio-model.md:155,301`, `x3xx.rs:472-475`／`2·w_r`＋`readout_ns`・予約順直列: `design/07-radio-model.md:439-440`, `rx_replay.rs:133,180`／staged 値: `timeline.rs:285-289`, `staging.rs:2521,2536`／`Block` discard と drop-class: `rx_replay.rs:234-235`, `tests/mock_layout/rx_replay.rs:945-991`／orderly end のみ `RX_UNREAD`・予約順: `rx_replay.rs:325-349`, `design/09-mock-radio.md:277`／`rx_readout_retries=0`・overrun 後 `w_r` INFERRED: `rx_replay.rs:189`, `against_model.rs:190`）。説明も明快。
- **(4) m1–m4**: m1（`rx_replay.rs:325-332`, `tests/mock_layout/rx_replay.rs:802-813`）は radio 全体の booking order で発行し sort せず検証、`RX2-65`（stream 順へ改変）も妥当。m2（`design/07-radio-model.md:439`）は `ezsdr-radio/tests/replay.rs:927-941` と向きが一致し retry・未測定を除外。m3（`rx_replay.rs:178-181`）は O(N log N) で `map_or(0)` を除去、`booked.sort_by_key` と `readout_schedule`（`replay.rs:429-431`）は共に安定ソートのため全ケースで 1 対 1 に対応。m4（`against_model.rs:115,124-134,174,180-184`, `ref_replay.rs:55-57,307,544,548`）は `DeviceLost`・`Overrun` cause・segment origin・row `values` を網羅。
- **(5) その他の偽な変更文**: `lib.rs:171` の `readout_floor` コメントは「a booking that held the queue was released」と書くが実装は全 Stop で更新（Major 1 の一因）。ほか RM-25/RM-40/MR-21/MR-46/Changes 行に虚偽なし。

**Blocking 0 / Major 1 / Minor 3 — FAIL**

*未確認事項*: 読み取り専用のため `cargo test`・mutation 実行・`rules.py` は未実施（報告と静的読解に基づく判定）。
