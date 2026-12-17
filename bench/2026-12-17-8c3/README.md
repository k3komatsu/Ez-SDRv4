# 8c-3 段 2c bench（2026-12-17）

brief：[8c3-brief-3.md](../../plan/phase8c/reviews/8c3-brief-3.md)（Astra medium で確認，指摘は §4 の 5 のとおり反映）．server は `main` `5f7ef711` の release `ezsdr-server --features uhd`（sha256 `e3a51c2546925f83…`，前夜 build，朝に同じことを確認），client は同じ checkout の `python/`，script は `plan/phase8c/tools/bench_8c3.py`（`cut` が `bursts` と `detached` を出す）と `rfstop.py`．host の負荷は全項目で load1 ≤ 0.13．

## 構成

12-15 と同じ（[12-15](../2026-12-15-8c3/README.md)）．X300 #1（`347D545`）：slot A OBX → 30 dB → splitter → #1 A RX2 と #2 CBX A RX2（監視，1.25 GHz，2 MS/s，10 ms 窓），slot B UBX → 30 dB → RX2．owner の確認（12:40）：配線は 12-15 のまま，att は両 slot，slot A は splitter の手前．C7 の前に owner が slot A の att と PN（peak 0.495）を改めて確認．監視する送信は 1.25 GHz，他は 1 GHz，gain 0 dB．

## 結果

| # | 項目 | 結果 |
|---|---|---|
| 0 | 送信なしの smoke：probe（#1 = OBX＋UBX，#2 = CBX），`hw_8c_replay_*` 5 本と `hw_8c2b_arm_stop_free`，受信のみの模擬の断ち | 全部 PASS．断ち：`DEVICE_LOST`（UR-29）+1.26 s |
| 1 | **Q10**：再生中の模擬の断ち（slot A，1.25 GHz，1・10・200 MS/s） | **有効 14 回すべて PASS**（1 MS/s 5，10 MS/s 4，200 MS/s 5）．どの回も `uhd-tx-s0` が切り離され，`end` 行が port 0 に 1 行（`cause: lost`，`radiated: true`，`end_kind: expected`），burst の記録が 1 行．RF の停止 **1.86〜1.89 s**，`DEVICE_LOST` +1.26〜1.28 s．流したのは 19 回，除いた 5 回はすべて断つ前の KL-60（arm の失敗で接続が終わった 2，10 MS/s で開いた後・断つ前の喪失 3）．断つ前に失った回の Manifest は `end` 行 `radiated: false` と burst の取り消し（UR-26）で Q10 と矛盾しない．10 MS/s は brief の上限 7 回で有効 4 回（owner：4 回で打ち切り） |
| 2a | 回帰：slot A（`hw_8c2b_*` 6 本） | 6/6 PASS．`repeat_stop_repeat` `VERDICT PASS`．2 port の場面の SKIPPED は 12-14 と同じ（upload 3，issue lead 3，sweep 50） |
| 2b | 回帰：OBX＋UBX の 2 port（5 本） | 5/5 PASS，SKIPPED 0．`stop_bound_sweep` は 1175 s（12-14：847 s） |
| 3 | Q10 の 2 port：模擬の断ち（10 MS/s）×3，抜線 ×2 | 模擬：有効 3 回 PASS（両 port に `end` 行 `cause: lost`，burst の記録 1 行），RF の停止 1.86〜1.88 s，除いた 2 回は断つ前の KL-60．抜線：有効 2 回 PASS，RF の停止 1.75 s・1.04 s，`DEVICE_LOST` +0.96〜0.97 s．抜線の 1 回は orchestrator の合図の誤り（前の回の合図のファイルが残り，再生の直後に抜かれた）で無効，その Manifest にも `end` 行と記録はある |
| 4 | `hw_c7_late_start`（#151・#156 の送信の道） | 6 cell すべて `PASS (contract)`（1・10 MS/s × 余裕 10・1・0.2 ms） |
| 5 | `hw_ur17_receive_call_duration` | PASS（値は log） |

RF の停止はすべて lease の想定（≤ 約 2.7 s）の内側．

## 見つけたこと

1. **Q10 の修正（`144548bc`）は実機で効く**：12-15 は有効 13 回中 12 回で `end` 行が欠けた．今日は切り離しの起きた有効 19 回（1 port 14，2 port 5）すべてで `end` 行と記録が残った．
2. **KL-60 は続く**：模擬の断ちの後の開き直しで，24 回中 7 回が断つ前に失敗した（受信の `socket closed`，arm の失敗）．どれも次の回は開けた．
3. **2 port の layout の `stop_bound_sweep` が約 4 割長い**（847 → 1175 s，100 回で 1 回あたり約 +3.3 s．合否に影響なし）．slot A だけの layout（50 回）は 666 → 671 s で変わらず，UHD の underflow の印の数も同じ（152・159）．1 回ごとの時間は log にないので，どの段（開く・再生・Stop・閉じる）で増えたかは分からない．12-14 からの code の候補は Q10 の修正（閉じる道），#157（複数台を開く道），#158（link を `freed` まで渡さない）．FakeDevice で `stop_once` 1 回の wall 時間を 12-14 の code（`66151c69`）と `main` で比べた（1・200 MS/s × 1・2 port × 4 回）：どちらも 2.84〜3.05 s で差は 10 ms 未満．FakeDevice の通る code の道では遅くなっていない．残る候補は実機だけで起きる待ち（UHD の呼び出しでふさがった thread の join，装置を開く時間）と，今日だけ同じ親 NIC にあった macvlan `ezsdr-cut-net`（ただし slot A の layout は同じ条件で遅くない）．次の bench で 2 port の layout の sweep を 1 回ごとの時間つきで流し直す．

## 生の記録

非公開の release `2026-12-17-8c3`（[raw.txt](raw.txt)），元は `~/.cache/ezsdr-bench/2026-12-17/`（`cut.*.json`，`rfstop.*.jsonl`，`mon.*.log`，`hw_*.log`，`step*.txt`，`owner.txt`）．
