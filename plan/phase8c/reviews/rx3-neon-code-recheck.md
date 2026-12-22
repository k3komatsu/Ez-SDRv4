モデル: Gemini Neon（read-only 静的再確認．編集・ビルド・git 書き込みなし．パスは原則 `crates/ezsdr-radio-uhd/` 起点）

### 確認サマリ
- **クローズ確認**: Major 1（`reclaim_with`/`rx3_d12`；leak や再 open 不能なし），Major 2（`hosted` 集合/`rx3_a17`；製品・hardware test の open 順を拒否せず），Major 3（`ReplayState::new`/奇数 `rx_spp`/`rx3_c21..22`），Major 4（不採用・`UR-13d` 明記確認），Major 7（`poll_raw` 順入替/`rx3_b08`/`rp2_s17`/`rp2_k01..04`），Minor 2（`rx3_a13`）はコード・試験・仕様で閉鎖．
- **Mutation 32 行**（`RP2B-67,69`, `RX3-55,65..68,72,77`, `RX3-180..202`）: 全行が対象ファイルに一意一致し，名前どおりの誤りを作ることを確認．既存行の破損なし．

### Major 1 — `stop_radios` の loss 判定が Rust の `check_with` と不一致（`UHD_ERROR_RUNTIME` 44 を握り潰し得る）
- `cpp/replay.cpp:693-715`, `src/uhd.rs:364,1719,3839-3848,5130-5152`, `design/18-uhd-radio.md:193`
- `UhdDevice::replay_rx_stop(None)` は `streaming = true` で呼ぶため，Rust の `check_with` は `UHD_ERROR_RUNTIME` (44) を **loss** と分類する（`rp2_u11` が検証）．しかし `stop_radios` は `io_error`/`usb_error`/`os_error` のみ即 rethrow し，44 を `catch (...)` で非 loss 扱いする．
- 結果: (a) 最初の radio が 44 を投げても残り radio に STOP を出し続ける，(b) Radio#0:0 が非 loss (47)，Radio#0:1 が 44 (loss) のとき `if (!failed)` により 44 が捨てられ 47（`lost: false`）が返り `device.lost` が立たない．
- また `rx3_b10`（`src/uhd.rs:5130-5152`）は 44 未検証かつ 1 発の `fail rx_stop 47` のみで，2 連続非 loss（47→43 で先頭の 47 が返ること）や非 loss→loss（47→30/44 で loss が勝つこと）を検証していない．
- **修正**: `stop_radios(Backend&, bool runtime_is_loss)` とし，`catch (const uhd::exception& e)` で `::error_from_uhd_exception(&e)` を判定（`op_failed` 等の継承に依存しない）して IO/USB/OS または `runtime_is_loss && RUNTIME` を即 rethrow する．`replay_rx_stop(None)` 経由は `true`，`open`/`settle`/2 回目 `replay_open` は `false`．`UR-3b` を合わせ，`rx3_b10` と mutation 行に 44・47→43・47→30/44 を追加する．

### Major 2 — `smoke_rx_roundtrip` が D = 1→200→1 の「1 への復帰」を実行していない
- `tests/common/replay_smoke.rs:173,200-221`
- `fix-astra.md` 項目 6 および関数コメント（`replay_smoke.rs:200`, "runs at decimation 1, 200 and 1 again"）に反し，`ROUNDTRIP_DECIMATIONS` が `[1, 200]` のまま．同一 handle 上で host TX streamer 開閉を挟んで D=200 から D=1 へ戻す遷移が実機・Fake とも未実行．
- **修正**: `tests/common/replay_smoke.rs:173` を `const ROUNDTRIP_DECIMATIONS: [u64; 3] = [1, 200, 1];` に変更する．

### Minor 1 — `rx3_c23` が STOP 後の tail 保持を検証していない
- `src/fake_replay_rx.rs:1142-1146`
- コメントは `"keeps its tail"` と述べるが `for _ in 0..200 { recv(); }` が戻り値を捨てているため，STOP 時に tail を全破棄しても試験が通る．
- **修正**: `stop()` 後に `Timeout` へ至る前に `RxRecv::Samples` が 1 回以上返ることを assert する．

### Minor 2 — `poll_raw` 2 回目失敗時の record report 破棄は RX-3 限定の前提
- `src/uhd.rs:1048`
- `record_poll` を先に呼ぶため 2 回目（`ezsdr_replay_poll`）の非 loss 失敗や 2 呼出し間の loss 時に取得済み record code は失われる．UHD 実機では両 queue ともローカル pop（`uhd/host/lib/rfnoc/replay_block_control.cpp:329-332,376-380`）で，RX-3 に `poll.record` の本番消費者はないため実害はないが，コメントの「誰の役にも立たない」は RX-4 で崩れ得る．
- **修正**: `src/uhd.rs:1048` に `shortcut:` コメントで「RX-4 で `poll.record` を本番消費する際は非 loss 失敗時の保持を見直す」旨を明記する．

### Minor 3 — Fake の全 radio STOP と X310 の overrun 再起動・`hosted` の spec 変更境界
- `src/fake_replay.rs:896-900`, `src/device.rs:742-753,1901`（UHD: `rfnoc_rx_streamer.cpp:140-141,180-187,300-335`, `radio_control_impl.cpp:105-128`）
- X310 の `stop_radios` は `radio_control->issue_stream_cmd(STOP_CONTINUOUS)` を直接叩き `rfnoc_rx_streamer` を経由しないため，`_last_stream_cmd_stop` が `false` のまま残り，overrun 処理中の host RX stream は `_handle_overrun()`→`RX_RESTART_REQ` で再起動し得る（Fake の `stop_streamer` は `restart = false` で完全停止）．また `hosted` は channel 番号集合のため，host streamer 開閉後に `set_subdev_spec` で slot 割当を入れ替えてから `replay_open` する列では旧 front end との競合を防げない．現行製品の `arm` 順では到達しない．
- **修正**: `UR-33e`/`UR-3b` に overrun 中の直接 radio STOP 差分と `hosted` が channel 番号基準である前提を注記する（必要なら `hosted` を `(slot, frontend)` 基準にする）．

FAIL
