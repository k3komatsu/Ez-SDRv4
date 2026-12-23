モデル：Gemini Neon（read-only 静的レビューのみ。編集・ビルド・Git 操作なし）

### 観点 (1)–(7) の確認結果

- **(1) B1, M1, M2, M4, M5, M6, m1, m2**：全 8 件の修正を確認。B1 は `hw_8c_rx_replay_marker` への改名と `bench-env.md`・`bench.md` の `--exact` 追加、旧名の残存なし。
- **(2) M2（`past &&`）**：早期に全 port が `Settled`/`Never` になる経路（2 回 missed start、`i1 >= samples`、再発行時 F≠0、早期 unusable、`reread` で遅延到着、2 port 混在）はいずれも `cut` 通過まで block 呼び出しなしで待機し、短縮 `Stop`・`cut == 0` 除去（`give_up`）・orderly（`cut_due` 即時 clamp）・abort・loss・時計停止（`STALL_MARGIN` 上限）の全てで永久待機・二重登録・旧 `cut` 確定なし。宣言列（`release`/`ready`/`last_end`/`free_at`）は timeline と整合。overrun／早期 `Settled` segment は `cut` 時点で読み出し開始し宣言 `ready = cut + 2 w_r` より常に早いため宣言時刻を破らない。
- **(3) M1（`is_lost` と `device_lost_locked`）**：`device_lost_locked`（`core.rs`）は `streams` lock 内で `lost_at` → `streams.end` → `close_admission` → `lost.store(true, Release)` の順に実行してから unlock するため、`got()`（`rx.rs`）の `streams` 内 `is_lost()` 判定は loss 公表と直列化される。SampleClock 登録済みの全 loss 出口（`pass` 冒頭・`read` `Err`・`got`・`over`）で `end_clock` が呼ばれる。ただし下記の Minor 2 件の狭い窓が残る。
- **(4) `ReadoutLedger::prune`**：UHD の `booked`（`rx.rs`）および MockRadio の `rx_readout_planned`（`rx_replay.rs`）ともに全 stream の `line.plan` を走査する。`cut == 0` 除去・refuse 成功・prune 済みの order は二度と `planned` に戻らず、refuse 失敗（`TimeError`）や他 stream の未 prune 完了分は `planned` に残るため `prune` が保持し再計上しない。
- **(5) `replay_recv_secs`**：`uhd.rs` は 1 ms 以上へ整数 ms 切り上げ＋`secs * 1000.0 < ms` 時の 1 ULP 繰り上げ（29 ms 等）で切り捨て不足を防ぐ。D=2040（`w_r = 23.7264 ms` → `24 ms`）での `Reading` 終了は最大約 120 ms（`w_r = 100 ms` 上限でも 501 ms）で 1 s join 上限に十分収まり、`timeout == w` の静まり判定も安全側。
- **(6) bench helper と `hardware.rs` 名称**：`instants` は RX を root 格子、TX をそこから整数 sample 後に揃え、`arm` の TX 格子と一致し `admit_burst_target` が `Exact` になる。`marker` は onset 抽出直後に `drop(replay)` し、`Held` rehearsal（`fake.rs`）は全 cell・`measure`・`marker` を通して重複 open を拒否。`hardware.rs` の全 110 件の `#[test]` で部分一致するのは `hw_b9_unplug` ⊂ `hw_b9_unplug_transmit_only`（無送信）／`hw_b9_unplug_and_reopen`（受信のみ）のみで、送信 test の部分文字列となる test 名は他にない。
- **(7) 新 test・mutation 行・spec/KL**：`rx4_b20..b22`・`rx4_c14`・`rx4_c15`・`rp_31`、`rx4_b03`（`RX4-28` の先行 `rx_stop` 検証）、および `RX3-46`・`RX4-39`・`RX4-123..133` の全 anchor が各 1 箇所一致し主張する assert に到達する。spec 18（UR-2c, 3b, 17, 34）と KL-64（および spec 07 RM-40 との整合）は実装と一致。

### 指摘（Blocking 0 / Major 0 / Minor 3）

1. **Minor（production code）`Attempt::Draining` が他 owner の loss 公表後に `rx_readout_retries` を加算し得る**
   - 箇所：`rx.rs:897-907`
   - 列：2 device の Run で stream 0 が `Attempt::Draining` の `recv_local`（最大 `w_r`）待機中に他 owner が loss を公表（`lost = true`、`streams.stop = None`）。`recv_local` が `Packet { eob: true }` または `Timeout`（`timeout == w`）で返ると、898 行は `streams.stop` しか見ないため `r.retries < 3` で `rx_readout_retries` が 1 増える（次の `pass()` で `Lost` になり clock も閉じるため、block・event・device 呼び出しは出ない）。
   - 修正：898 行の `lock(&core.streams)` 内で `(core.is_lost(), streams.stop.map(|(_, mode)| mode))` を読み、`lost` なら `self.end_clock(&r.seg, r.c)` して `Ok(Some(State::Lost))` を返す。

2. **Minor（production code）`settle`/`refuse` の `is_lost()` が `streams` lock 外で判定され、`reread` の `LATE_COMMAND` が `is_lost()` を見ない**
   - 箇所：`rx.rs:483-492`, `rx.rs:667`, `rx.rs:730-756`
   - 列：`settle` が 730 行の `is_lost()` を抜けた直後に他 thread が `device_lost_locked`（`streams` → `rec` → `DEVICE_LOST`）を完了すると、`rx_stop` 行・stat と `rx_readouts.settle` が loss 後に書かれる。`refuse` も 483→489 行間の割り込みで `COMMAND_REJECTED` を出し得る。`reread` は `fullness_local` 中の loss 公表後に 667 行で `LATE_COMMAND` を出し得る。
   - 修正：`settle` は `streams` lock 内で `is_lost()` を確認し同区間内で `rec` を書く（`streams` → `rec` 順は `core.rs:724` に適合）；`refuse` は `streams` lock 内で `is_lost()` を再確認；`reread` は `emit` 前に `core.is_lost()` なら抜ける。

3. **Minor（test）MockRadio 側の `ledger.prune` 呼び出しに test／mutation 行がない**
   - 箇所：`rx_replay.rs:278`
   - 列：278 行を消しても `rp_31`・`rx4_b22`・既存 MockRadio test は落ちない。
   - 修正：必要なら MockRadio 側でも多数 segment 後の `ledger.finished_kept()` 上限を確認する test と mutation 行を 1 件追加する。

**PASS with minors**

*(省略・リスク：指示に従い read-only 静的確認のみでビルド・test・mutation 実行は未実施。実機での `hw_8c_rx_replay_module`／`marker` 挙動と `UhdDevice` の ms 切り上げは bench 実行で最終確認が必要。)*
