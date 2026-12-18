### 本番で壊れうる具体操作列（7 列）

1. **有限 segment の上限以降に device loss → `LateCommand`（X310 / UHD）**：`Stop` → `start_rx(samples=2)`（`O=25 ms`, `instant(2)=25.002 ms`）。`uhd-rx` が `rx_recv` で待機中に他 thread が `26 ms` で `device_lost` を発行し、その後 `rx_recv` が `LateCommand` を返す。→ **破損（Major #1）**。
2. **有限 segment 実行中の `End`（loss / `Provider::stop`）と in-flight `start_rx` / cold `UpdateParameter` の競合（UHD / 共有 `timeline`）**：`A(samples=100_000)` 実行中（`streaming()==false`）に `50 ms` で loss または `Provider::stop` が `Kind::End` を予約し、`Control` の loop 検査を通過済みの `start_rx` / cold 更新が `core.streams` を取る。→ **破損（Major #2）**。
3. **上限時刻ちょうどでの `Abort`（Mock / Simulation）**：`ratio=1`（または他 module が `instant(n)` の同 round 先頭で `Abort`）で `MockRadio::step(instant(n))` より前に `mock.stop(Abort)` が呼ばれ、`rx.undelivered < n` のまま `rx_settle` が走る。→ **軽微な乖離（Minor #3）**。
4. **refuse された有限 `A` の halt 中に `B` を武装 → 途中の `Stop` で `B` が前倒し（X310 / UHD, v2-2′）**：`A` が `WrongRate` で refuse され仮 halt `[25 ms, 125 ms)`、`B` が `140 ms` で `rx_start` 済み。`50 ms` の `Stop` で `B` が `125 ms` へ前倒し。→ `from_before` の巻き戻しで `B(140 ms)` 取消後に `B(125 ms)` を開始でき、OK。
5. **上限をまたぐ overrun と `Full` link の discard（X310 & Mock）**：`A(samples=25_000)` の `10_000` sample 目で overrun（gap が上限超え）または最終 block が `Full` で discard。→ 両 Provider とも上限で clock と `segments` を閉じ、overrun は `n - k_f` の tail 1 件、discard は `RX_OVERFLOW` なしで次 segment へ gap を持ち越さず OK。
6. **丸めで上限 sample に一致する `Stop` と上限ちょうどの `Stop`（X310 & Mock）**：`A(samples=2)` に対し `(instant(1), instant(2))` の `Stop` と `instant(2)` ちょうどの `Stop`。→ 前者は `State::cut` が `bound=None` に消し `ends_at_bound()==false`（UR-17 は stop-late）、後者は上限が先に効き `ends_at_bound()==true`（missed start 対象）で OK。
7. **2 ch / 2 stream + 不正 params（X310 & Mock）**：2 ch stream への `samples=4_999`、2 stream（`s0` 有限・`s1` 無限）への device `Stop`、`samples=0` / 未知鍵 / 不正 `at` 混在 / `i64::MAX`。→ 両 Provider の受理・拒否順と理由文（prefix 除く）が一致し OK。

---

### Findings

#### Major

1. **Major — 有限 segment の上限以降に published `device_lost` が起きると `LateCommand` が誤って `LATE_COMMAND` を出す（UR-17 / UR-29）**
   - 箇所：[rx.rs:593-595](../../../crates/ezsdr-radio-uhd/src/provider/rx.rs#L593-L595)（test 抜け：[rx.rs:6385-6406](../../../crates/ezsdr-radio-uhd/src/provider/rx.rs#L6385-L6406)）
   - 失敗シナリオ：`core.device_lost_locked`（[core.rs:1255-1257](../../../crates/ezsdr-radio-uhd/src/provider/core.rs#L1255-L1257)）は `streams.lost_at` と `streams.ended = true`（`streams.end`）を設定するが `streams.stop` は `None` のままにする（`streams.stop` は `Provider::stop` 専用：[mod.rs:943](../../../crates/ezsdr-radio-uhd/src/provider/mod.rs#L943)）。有限 segment（例：`n=2`, `instant(2)=25.002 ms`）の `rx_recv` 中に `26 ms` で `device_lost` が起きると、`instant(2) <= 26 ms` のため `timeline` 上で上限が `End` より先に効き `segment.ends_at_bound()` は `true` のまま残る。直後に `LateCommand` が返ると `ends_at_bound() && streams.stop.is_none()` が真になり stop-late 分岐（`rx.rs:602`）を外れ、loss 発行済みにもかかわらず `radio.LATE_COMMAND`（`rx.rs:651`）を誤発行する。既存 test `rx1_ur_17_a_loss_or_a_stop_of_the_run_during_a_receive_makes_a_late_command_a_stop_late` は上限なしの T0 segment でしか `loss` を踏んでいないため見逃している。
   - 修正：[rx.rs:594](../../../crates/ezsdr-radio-uhd/src/provider/rx.rs#L594) の `streams.stop.is_none()` を `!streams.ended` に変更（`Provider::stop`・`device_lost` とも `streams` lock 内で `streams.end` が `ended = true` にする）。`mutations.json` の `RX1-16` anchor を追従させ、`rx.rs:6385` に `bound = Some(2)`＋`26 ms` loss のケースを追加する。

2. **Major — 有限 segment を `Kind::End`（loss / `Provider::stop`）で切ると `Line::streaming()` が `false` → `true` に反転する（RM-21）**
   - 箇所：[timeline.rs:277](../../../crates/ezsdr-radio/src/timeline.rs#L277), [timeline.rs:502-505](../../../crates/ezsdr-radio/src/timeline.rs#L502-L505)（同一バグの鏡：[model.rs:128](../../../crates/ezsdr-radio/tests/generator/model.rs#L128), [model.rs:257-260](../../../crates/ezsdr-radio/tests/generator/model.rs#L257-L260)）
   - 失敗シナリオ：`Kind::End` が受信の有限 segment を上限前に切ると `self.cut(...)` が `self.running` を `None` にし `self.over = true` にするが **`self.on` を `true` のまま残す**。そのため `Line::streaming()` の `state.running.as_ref().is_none_or(|s| s.bound.is_none())` が `None` に対して `true` を返し、終了済みかつ元々非 streaming だった有限 segment が突然 `streaming() == true` になる。`Control::book` に到達した in-flight の `start_rx` / cold `UpdateParameter`（[control.rs:1175](../../../crates/ezsdr-radio-uhd/src/provider/control.rs#L1175) と同種の競合）が誤って `RM-21: stream 0 is streaming...; send Stop first` で拒否され、層 3（[rx/differential.rs:894](../../../crates/ezsdr-radio-uhd/src/provider/rx/differential.rs#L894)）でも `Ev::Stop` 直後の遅延 `Ev::Book(Start)` が `.expect("a start the oracle accepted")` で panic しうる。`RefLine::streaming()` も同じ `is_none_or` を持つため T1 で検出されなかった。
   - 修正：[timeline.rs:502-505](../../../crates/ezsdr-radio/src/timeline.rs#L502-L505) の `Kind::End { abort } if receive =>` で `self.on = false;` を追加（[model.rs:257-260](../../../crates/ezsdr-radio/tests/generator/model.rs#L257-L260) も同様）。`!self.stream.config.channels.is_empty()` はそのまま残るため既存 mutation `P469` / `N47S3-41` も壊さない。`rx1_the_timeline_cases` の `end_before` に `assert!(!end_before.streaming())` を追加する。

#### Minor

3. **Minor — `MockRadio::stop_at(Abort)` が `instant(n)` 到達済・未 settle の segment を `undelivered` ではなく `bound` で閉じる（RM-16 / Mock-UHD E3(ii) 差）**
   - 箇所：[lib.rs:1578-1586](../../../crates/ezsdr-mock-radio/src/lib.rs#L1578-L1586), [lib.rs:1659-1706](../../../crates/ezsdr-mock-radio/src/lib.rs#L1659-L1706)
   - 失敗シナリオ：`ratio=1`（`v_after(n-1) == instant(n)`）や他 module が `instant(n)` の同 round 先頭で `Abort` したケースでは、`rx.ended == false` かつ `rx.undelivered < n` の状態で `stop_at(Abort, now >= instant(n))` が呼ばれる。`rx_runs` は `made` の上限 cut を見て `false` を返し、`rx_settle` は未配信 sample を含んだ `instant(n)` で SampleClock を閉じる（UHD E3(ii) は未配信位置 `floor` で clock を閉じる）。
   - 修正：`stop_at` の `abort` 時に `!rx.ended && rx.undelivered < cut && rx.report.is_none()` なら clock 終了位置を `rx.undelivered` に揃える（または `Simulation` の round 順 ceiling として仕様に明記）。

4. **Minor — Test plan §6.1 / §6.2 の HORIZON 検査が両 Layer 2 に未実装**
   - 箇所：[mock-radio/tests/timeline.rs:244-287](../../../crates/ezsdr-mock-radio/tests/timeline.rs#L244-L287), [control/differential.rs:76-112](../../../crates/ezsdr-radio-uhd/src/provider/control/differential.rs#L76-L112)
   - 失敗シナリオ：`rx1-test-plan.md` §6.1・§6.2 は層 3（[rx/differential.rs:478](../../../crates/ezsdr-radio-uhd/src/provider/rx/differential.rs#L478)）と同様の horizon 超過 assert を要求しているが未実装。将来 `bounded` や `HORIZON` がずれた際に「horizon 超過」ではなく clock 不一致として誤診断される。
   - 修正：両ファイルの `is_bounded` ループで、計画された各 segment の `origin` と `cut` 時刻が `< HORIZON` であることを assert する。

5. **Minor — `Rx::finish_locked` の不要な二重 `core.streams` lock**
   - 箇所：[rx.rs:380-392](../../../crates/ezsdr-radio-uhd/src/provider/rx.rs#L380-L392)
   - 失敗シナリオ：deadlock ではないが、segment 終了のたびに `core.streams` を 380 行と 385 行で 2 回 lock している（`emit_tail` は `self.from` を参照しない）。
   - 修正：380–382 行の `self.from = self.from_before` 判定を 385 行の既存の `streams` lock 内に移動する。

---

### 観点別チェック結果

- **Spec 整合（07 RM-12/16/21/25, 09 MR-20/29, 18 UR-17/25/26）**：Major #1（UR-17/UR-29）・Major #2（RM-21）以外は `02-rx-replay.md` §6.2 / §6.4 / v2-2 / v2-2′ および brief 再確認と一致。`design/{07,09,18}` の追記と Changes 行も揃っている。
- **Mock vs UHD parity（§59）**：`start_rx` の判定順（target → `start_rx_samples` → `at` 変換 → `Staging::start` → `command_instant` → `book`）と拒否文（prefix 除く）は完全一致。Mock が UHD より緩い箇所はなし。
- **Lock order・lifecycle（`rx.rs` / `core.rs` / `control.rs`）**：全経路で `rx_chain` → `device_gate` → `streams` → `rec` の単調順を維持し、`emit` や device call 中に `streams` lock を保持していない。`from_before` の巻き戻しは帰納的に既開始 segment を再開始しない。
- **保守性**：parser（`ezsdr_radio::start_rx_samples`）と有限 segment 規則（`ezsdr_radio::timeline`）が `ezsdr-radio` に単一配置され、Provider 側の規則重複や合成状態（`ended_by_bound: bool` 等）はなし。
- **Test 品質・UX 文面**：新規 unit / parity / differential test と `RX1-1..31` の mutation 設計はいずれも誤実装で落ちる構成（Major #1 の有界 loss と Major #2 の `End` 後 `streaming` のみ未検証）。refusal 文面は `02-rx-replay.md` §4.3 どおり明快（`i64::MAX` の `"RM-25: tick arithmetic overflowed"` のみ `radio.rx.samples` 名を含まないが RM-25 既存書式どおり）。

---

**Verdict: FAIL**（Major #1・#2 の 2 点を修正し、各 1 件の回帰 test を追加後に再確認）
**Model:** Gemini Neon (High)

*Not checked:* read-only 指示のため `cargo test`・`rules.py`・`remote_mutate.py` は未実行（コード読解のみで検証）。残存リスクは実機 X310 での奇数 sample / 1 sample cut 時の UHD `rx_recv` 切り詰め挙動（RX-5 hardware test で確認予定）。
