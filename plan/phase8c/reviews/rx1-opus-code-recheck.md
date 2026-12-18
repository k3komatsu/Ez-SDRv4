# RX-1 step-end code review の修正の再確認

**Model:** Claude Opus 5.5。読み取り専用で、ビルド・テスト・mutation は実行していない。対象は TREE `work/rx1` 082a6494 の `git diff HEAD~1`。この差分は fix-code-review.diff と一致する。

## 各 finding の状態

- **Astra M1 / Neon M1（上限後の loss を missed start と判定する）:** 修正済み。`rx.rs:604` の述語は `ends_at_bound() && streams.stop.is_none() && !streams.ended` になった。テスト `rx1_ur_17_a_loss_after_the_bound_makes_a_late_command_a_stop_late`（rx.rs:6445）と mutation RX1-32 を追加。
- **Astra M2（再発行後の要求長）:** 修正済み。`recv_len`（rx.rs:561-567）は `Armed{at}` のとき `max(read, at_or_after(at))` から数える。U2 で `recv_len` を assert し、RX1-33 を追加。UR-17 の本文も更新。
- **Astra M3（end 予約後の begin）:** 修正済み。`begin` の streams lock 内で `ended` を見て拒否する（rx.rs:436-440）。テスト `rx1_ur_26_no_segment_begins_after_the_end_of_the_run_is_booked`（abort と orderly）と RX1-34 を追加。
- **Neon M2（End 後に streaming が true へ反転する）:** 修正済み。timeline.rs:503-506 と model.rs:260-262 に同じ修正を入れ、`rx1_the_timeline_cases` に有限・無限の両ケースを追加。RX1-35 を追加。
- **Astra m1（RM-21 の文言）:** 修正済み（07:292、staging.rs:126、control.rs のコメント）。"earlier origin" は他に残っていない。
- **Astra m2（拒否文面の案内）:** **未対応。** staging.rs:142-143 の文面は元のまま。拒否文面は owner が決める事項なので、持ち越しか却下かの処置を記録すること。
- **Astra m3（P5 で s1 の clock を見ていない）:** 一部対応。s1 の登録 clock が 61 ms で終わることは assert した（parity.rs:5635-5637）。rate を変えたケースは入っていない。
- **Astra m4（START_RX の doc）:** 修正済み（lib.rs:38-39 は `<device>/rx/s<k>`、有限 segment の後も明記）。
- **Neon m3（Mock の abort が上限の瞬間に来る）:** 却下は妥当。`MockRadio::stop`（lib.rs:3127-3138）は `stop_at` の前に `advance(now)` を呼び、その時点までに届くべき block を配信する。このため上限の瞬間の abort でも `undelivered == n` で settle する。abort は `Provider::stop` からしか来ないので、Neon の言う「同 round の先頭」でもこの経路を通る。E5 は 1 tick/sample の境界を固定し、それを確かめている。
- **Neon m4（HORIZON の検査）:** 修正済み。mock tests/timeline.rs と control/differential.rs の両方に入った。
- **Neon m5（streams lock を 2 回取る）:** 修正済み（rx.rs:383-386）。`emit_tail` の後に判定しても、plan をより新しく読むだけで害はない。

## 指定された観点

1. **`ended` が立つ時点:** 本番で `ended` を立てる経路は `Streams::end` だけで、呼び出し元は `Provider::stop`（mod.rs:940-946）と `device_lost_locked`（core.rs:1246-1257）の 2 か所。どちらも streams lock の中で、`ended=true` と End item の予約を一つの区間で行う。LateCommand の判定も同じ lock の中、`refresh_intent` の後に `ended` を読む。このため判定は必ず「予約前」か「予約後」のどちらか一方の状態を見る。loss のときは `lost` の store も lock を放す前に済む。`stop` が立てば必ず `ended` も立つので、`stop.is_none()` は冗長だが害はない。
2. **`begin` の拒否:** 判定は `next` を選ぶのと同じ lock の中にある。既に `next` を読み終えた begin（UR-25 の窓。configure 中に stop が来る rx.rs:2860-2885 の既存テスト）はそのまま進む。shutdown は `stream.is_none()` なら Exit し、begin を必要としない。receive の End は `sample_at_or_after(at)` で切る。origin が at 以上の segment は cut 0 になって plan から外れるので、end 後に残る未開始の segment は origin < at、つまりどれも missed start になる。修正前も、それらは cut が pending なので stop-late で終わり、サンプルは届かなかった。orderly で変わるのは、無駄な configure、`rx_start`、`rx_stop_late` 行が消えることだけ。abort と orderly で差はない。
3. **`recv_len`:** restart は lattice の瞬間なので、`at_or_after(T1)` はちょうど再開点の sample になる。n=20 001 のとき残りは 1。`first_sample` が来ると `Streaming` に移って `read` を使い、その時点で `read` は再開点以上。cut が T1 以前なら clamp で要求は 1 になり、待ち時間は cut+quiet で抑えられる。`read`/`expected`/gap の計算は変わっていない。N126-U10 の anchor も意味を保ったまま追従している。
4. **timeline の `on &= !finite`:** 変わるのは `Kind::End` で receive の有限 segment が走っている場合だけ。`on` を読むのは `streaming()` だけ。無限の場合は `finite=false` で変化しない（新しい assert で確認）。transmit は `if receive` の外なので影響しない。reference model も同じ式。ただし oracle は独立した実装ではないので、この点を守っているのは unit case と RX1-35。
5. **弱めたテストや閾値:** なし。追加は assert とテストと mutation 行だけで、既存 mutation の変更は anchor の追従だけ（RX1-14、RX1-16、N126-U10）。修正の範囲を越えた挙動の変更は、2 の orderly で無駄な device 呼び出しが消える点だけで、サンプルの結果は変わらない。

## 残る Minor

- **m-a:** spec 18 の UR-25 と UR-26 の本文に、「Run の end が予約された後は segment を始めない（既に読んだ開始は除く）」という規則がない。Changes 行と Test 行にしか書かれていない。DA-1 に従い、UR-25 の ownership か UR-26 に一文足すこと。
- **m-b:** Astra m2 は未対応で、処置が記録されていない（owner 判断が必要）。Astra m3 の rate を変えたケースも未対応。
- **未確認:** テストを実行していない。layer 3 と parity は device の呼び出しログから期待値を作るので、begin が減っても通るはず（INFERRED）。gate で確認すること。

**判定: PASS with minors**（Blocking 0、Major 0、Minor 2）
