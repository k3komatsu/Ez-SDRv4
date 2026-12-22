# RX-2 step-end コードレビュー第2回修正再確認

**モデル**: Gemini（Neon・高推論） / 読み取り専用レビュー（build・test・git 書き込み未実施）

## 確認結果 (1)–(4)
1. **Major 1（`readout_starts`・`readout_floor`・回帰テスト・`RX2-66`）**: 解消を確認。
   - `Readout.start` を廃止し booking order 鍵の単一表 `readout_starts` へ統一（`lib.rs:174, 810, 3855`）。`rx_replay_release`（`rx_replay.rs:311-319`）が `start <= now` の全項目（settled / recording / booked）を登録し、`rx_readout_queue`（`:157-177`）が3状態すべてで同じ表を参照、`rx_readout_finish`（`:300`）で削除、`cleanup`（`lib.rs:3855`）で全消去する。
   - 境界検証：(a) start 保持後の再 cut は `instant(cut) < ready = instant(cut) + 2·w_r <= start <= now`（`x3xx` で `w_r >= 3 ms`）より不可能。(b) 空 readout は `rx_readout_step`→`rx_readout_finish` で即削除。(c) abort / loss / Run 終了は `rx_replay_end` が全 `readouts` を排出し（loss は `device_lost_reported` で以降 `step`/`stop` 早期 return、abort は `started = false`、orderly 後の drain は `readouts.is_empty()` で `rx_readout_due = None`）、`cleanup` で消去されるため古い要素は参照されない。(d) 同時刻の2回目 `Stop` は既保持項目を `or_insert` で維持し、1回目で解放され `start == now` となった項目のみ `now` で固定（再 cut 不可）し整合。(e) 何も消さない `Stop` は `start <= now` を固定し `start > now` は `max(start, now) == start` で不変、以降の `start_rx` や短縮 `Stop` も `ready > now` のため無影響（(2) の粗い step 例外を除く）。
   - 新規テスト `mr_46_one_step_spanning_a_cut_and_its_readout_start_is_not_moved_by_an_unrelated_stop`（`tests/mock_layout/rx_replay.rs:802-824`）は列1と同一 step 内の後続 `start_rx(s0, 10_000)` を固定。手計算で正常系 A2 先頭 block `2_110_164_000` に対し `RX2-66`（`mutations.json:60101-60109`）は `floored` の表参照を落とすため A が `[65, 81] ms` 扱いとなり A2 先頭が `2_131_196_000` へずれて確実に落ちる。
2. **`shortcut:` 限界の Kernel 到達性**: Kernel 経由の Run では到達不能（真）。`MockRadio::prepare`（`lib.rs:3416`）は `ExecutionClass::Simulation` 専用で、`SimEngine::next_wakeup`（`ezsdr-sim-engine/src/lib.rs:172`）と KC-20（`stepping.rs:456-500`）が常に最小時刻の wakeup を踏む。`schedule_wakeup` は未解決 fault（`lib.rs:1361`）と overrun 済み録音の論理 cut（`lib.rs:1399-1402`）の両方を登録するため、overrun 適用と settle が後続 readout や `Stop` より前に必ず完了する（なお粗い step では overrun 後の cut 単独跨ぎでも同じ現象が起きるが、これも Kernel Run では到達しない）。
3. **Minors 1–3 と `freed` カウンタ**: Minor 1（`ref_replay.rs:274-276`）・Minor 2（`KNOWN_LIMITATIONS.md:325`：`can be less than ...`・`timeout=`・拒否時 staged 値保持、`session.py:704, 751` と一致）・Minor 3（`design/09-mock-radio.md:171` のカンマ）すべて修正済み。`Counts.freed` と下限 `>= 100`（`against_model.rs:241`）も追加済み（下記 Minor 1 のみ）。
4. **今ラウンドの新規偽文**: なし（`lib.rs:171-174`・`rx_replay.rs:306-310`・`KNOWN_LIMITATIONS.md:325`・`ref_replay.rs:274-276`・`mutations.json:60070-60109` すべてコードと一致）。

## Findings

### Minor 1 — `ref_replay.rs` の `counts.freed` が同一時刻 `t` の新規 `StartRx` を「後ろで待っていた予約」と誤算する
- **箇所**: `crates/ezsdr-radio/tests/generator/ref_replay.rs:366-370`
- **故障シナリオ**: `book(t, ops)` は同一時刻 `t` の `Stop` と `StartRx` を1バッチに束ねる（`:455`）。`Stop` が予約 `gone` を消した際に同じ `ops` 内の新規 `StartRx` が `after` に入ると、`entry.by > gone && !self.started.contains_key(&entry.by)` を満たし、`Stop` 時点で後ろに予約が無くても `counts.freed` が加算される。
- **修正案**: `:369` の `after.iter().any(...)` に `before.contains(&entry.by) &&` を加える。

**Blocking 0 / Major 0 / Minor 1 — PASS with minors**

*未確認事項*: 読み取り専用のため `cargo test`・mutation 実行・`rules.py` は未実施（報告と静的読解に基づく判定）。
