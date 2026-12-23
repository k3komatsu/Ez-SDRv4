モデル：GPT-6（Codex）  
対象：`180b37ac..79f7908d`。静的レビューのみ。編集・ビルド・Git 書き込みなし。

以下、`P` は `crates/ezsdr-radio-uhd/src/provider`、`T` は `crates/ezsdr-radio-uhd/tests` を指します。

### B1 — Blocking（test）受信専用の bench 指定が送信も実行する【VERIFIED】

- `T/hardware.rs:4667,4674`、`plan/maintenance/bench-env.md:37`、`plan/phase7/bench.md:101`
- 手順どおり `cargo test ... hw_8c_rx_replay_module -- --ignored --nocapture` を実行すると、部分一致で `hw_8c_rx_replay_module_marker` も選ばれる。後者は実際に `send` する（`T/common/rx_replay.rs:161–165`）。
- 受信だけを先に測る手順で、減衰器の確認前に送信できる。並列実行なら同じ USRP も取り合う。
- **修正**：送信試験を `hw_8c_rx_replay_marker` 等の別名に変更し、bench 手順にも `--exact` を入れる。

### M1 — Major（production code）別 owner が公表した loss の後に chunk を配信する【VERIFIED】

- `P/core.rs:1310–1325`、`P/replay/rx.rs:282–287,939–961`
- 最終 packet を受けた直後、`rx_replay_before_delivery` で別 device の owner が loss を公表する。`device_lost_locked` は `lost_at` と `ended` を設定するが、`streams.stop` は設定しない。
- `got()` は `stop` しか見ず、chunk を publish し、最終 chunk なら `over()` から overflow tail まで出す。次の `pass()` の loss 判定では遅い。
- `rx_tests.rs:2362–2368` はこの injection point で明示的に `Finish::Loss` を除外している。
- **修正**：chunk の delivery を確定する lock section で `lost_at` を最優先し、登録済み clock だけ閉じて `Lost` へ。最終 chunk と途中の chunk の両方で、同じ probe から loss を入れる。

### M2 — Major（production code）早く `Never` になった segment が将来の cut を確定してしまう【VERIFIED】

- `P/replay/rx.rs:615–635,655,735–750,772–778`、`crates/ezsdr-radio/src/replay.rs:503–520`
- 1 秒の record で最初の命令も出し直しも遅れる。数十 ms で `Never` となり、owner は元の上限を `c` として `rx_stop` を書き、空の readout を `finish` する。
- 100 ms で利用者が `Stop` して次の `start_rx` を予約すると、timeline の前の cut は 100 ms に縮む。一方 `last_end` と `free_at` は元の約 1 秒のまま。`rx_stop.at` と `segments.ended_at` も食い違う。
- 既に確定した `free_at` は別 stream の予約にも残る。これは実測の readout が遅れた場合とは別の問題。
- **修正**：物理的に録音を諦めた後も論理上の cut まで plan を追い、そこで行と ledger を確定する。二度の missed start → 早い Stop → 再予約を追加する。

### M3 — Major（production code）最後の packet だけ readout の絶対期限を通り抜ける【VERIFIED】

- `P/replay/rx.rs:833,843–867`、`design/18-uhd-radio.md:421`
- 残り時間が 1 ms 未満でも `recv` は最低 1 ms 待つ。期限を過ぎて正しい長さの EOB が戻ると、`855–856` で `got()` に直行し、`865` の期限判定を通らない。
- `play_local` 自体が期限を越えて戻り、既に届いていた一 packet の chunk を読む場合も同じ。失敗すべき試行が成功し、retry 数も変わる。
- **修正**：`recv` 前と帰着後、成功分岐より先に絶対期限を検査する。正しい EOB を期限の直前・一致・直後に返す試験を加える。

### M4 — Major（production code）drain が実際には `w_r` 静まっていなくても成功する【VERIFIED / 実機への影響は INFERRED】

- `P/replay/rx.rs:870–891`、`src/uhd.rs:1693–1696`、UHD `lib/include/uhdlib/transport/rx_streamer_impl.hpp:154`
- D=2040 の `w_r` は 23.7264 ms。UHD は timeout を整数 ms に切り捨てるため、23 ms で Timeout が戻り得る。owner は経過時間を見ず `timeout == w` で静まりを認定する。
- `src/fake_replay.rs:1220–1226` は端数込みで待つため、この差を検出できない。また `recv` 中に `4 w_r` を越えて EOB が戻っても成功する。
- **修正**：最後に packet を見た host 時刻と絶対期限を保持し、帰着後の実経過で判定する。Fake に整数 ms の切り捨てと期限越えの EOB を入れる。

### M5 — Major（test）marker の比較時に Replay graph がまだ生きている【VERIFIED / 実機での拒否は INFERRED】

- `T/common/rx_replay.rs:118–123,263–266`、`src/uhd.rs:1181,1791–1796`
- `replay: Ran` が `Arc<Logged>` を保持したまま、同じ args で host 側を開く。`close_streams()` は Replay handle を解放しない。
- UHD `lib/rfnoc/rfnoc_graph.cpp:1101–1116` は同じ device の生きた graph を再利用する。Replay に接続済みの DDC 出力を host streamer に接続すると、`lib/rfnoc/graph.cpp:179–184` の再接続拒否に当たり得る。
- **修正**：Replay 側の onset を取り出した直後に `drop(replay)`。同じ device の前の handle が残っていれば二度目の open を拒む rehearsal を加える。

### M6 — Major（test）D=2040 の正常な marker が 1 sample 差で落ちる【VERIFIED】

- `T/common/rx_replay.rs:158–165,259–278`、`crates/ezsdr-radio/src/timeline.rs:615–621`、`crates/ezsdr-kernel/src/stream/burst.rs:38–41`
- RX と TX の要求時刻をそれぞれ格子へ切り上げる。1 ms は 200,000 ticks、D=2040 では `98 × 2040 + 80`。要求時刻の余りによって TX の開始は RX の 98 または 99 sample 後になる。
- Replay と host は別 Run で `after()` を取り直す。装置の遅延が完全に一致しても、絶対 index の一致判定は失敗し得る。RX-0 の対照は 512 sample 固定だった。
- **修正**：先に RX の `at` を格子へ揃え、TX はそこから整数 sample 後に指定する。

### m1 — Minor（production code）完了済み order が Run 中ずっと増える【VERIFIED】

- `crates/ezsdr-radio/src/replay.rs:474–481,514–528`
- `finish` と `forget` が `finished` に追加し続ける。timeline の prune 後も消えず、Mock と UHD の長時間 Session で過去の segment 数に比例して増える。
- **修正**：plan から消え、今後再出現しない order を prune 時に捨てる。多数の短い segment の後で保持件数を検査する。

### m2 — Minor（text）`RX_UNREAD` の全 stream 間の順序を保証し過ぎている【VERIFIED】

- `KNOWN_LIMITATIONS.md:328`、`P/replay/rx.rs:757–764,926–935`、`crates/ezsdr-acceptance/tests/parity.rs:6180–6186`
- 先に予約した s0 が drain 中、後の s1 が Queued なら、orderly end で s1 が先に `RX_UNREAD` を出せる。Mock は `rx_replay.rs:294–302` で予約順に整列する。parity は stream 別に調べており逆転を検出しない。
- **修正**：UHD でも予約順を保証するなら終了時に tail を集約する。保証対象が Mock だけなら KL-64 にその範囲を明記する。

**FAIL**