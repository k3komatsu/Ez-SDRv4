モデルは GPT-6 ベースの Codex。`d295a1a0..bc20e98c` を独立に静的レビューした。編集・ビルド・Git 書き込みは行っていない。以下のパスは原則 `crates/ezsdr-radio-uhd/` 起点。

### Major 1 — reclaim の失敗後も同じ graph を再利用できる

**VERIFIED** `src/uhd.rs:782–789,1074–1080,1134–1140,4182–4196`

- Replay 使用中に loss → 次の open で時刻の取得は成功 → 新設の radio STOP が 47 で失敗。`KEPT` に戻すが、`reclaim` は失敗を返さず、直後に `uhd_usrp_make` を呼ぶ。
- UHD 4.10 の `lib/rfnoc/rfnoc_graph.cpp:1100–1117` と `lib/usrp/multi_usrp_rfnoc.cpp:2887–2907` は同じ device の生存中の graph と multi_usrp を返す。旧 streamer は依然その graph に接続されている。
- **INFERRED** 再取得した device が同一なら、新しい `UhdDevice` は旧役を知らず、`cpp/replay.cpp:715–717,738–739` で既接続 port に再接続する。UHD はこれを拒む（`lib/rfnoc/graph.cpp:179–197`）。TX 専用にも新たな失敗経路ができた。
- `rx3_d11` は reclaim を直接二度呼ぶため、その間に本番の open が進むことを検出しない。
- **修正** Replay の settle に失敗した reclaim は原因を返し、その open を make 前に拒否する。次の open で再試行する。make の呼出し回数も試験する。

### Major 2 — host streamer の close と Replay の排他に穴がある

**VERIFIED** `src/uhd.rs:446–457,660–666,1516–1528,1774–1779,2581–2593`

- `rx_recv` が streamer の `Arc` を保持 → `rx_close` が map から削除 → 同じ channel を指定して `replay_open`。
- 排他検査は空の map を見て通る。native streamer の free は最後の `Arc` が落ちるまで起きない。既存の `uhd_close_drops_its_map_reference_but_an_in_flight_arc_keeps_the_streamer` 自身がこの状態を実証している。
- **INFERRED** 旧 DDC 出力が接続中に Replay が同じ出力を取り、graph の変更途中で失敗する。TX の対称経路も同様。UR-3b が要求する native 到達前の拒否にならない。
- **修正** channel の占有を native streamer の解放完了まで残す。close 後も `Arc` を保持した状態で、Replay open が native 未到達で拒否され、解放後に成功する試験を両方向に足す。

### Major 3 — Fake の packet 設定で無限ループと無制限のメモリ消費

**VERIFIED** `src/fake_replay.rs:773–790,910–914`、`src/fake_replay_rx.rs:192–216,242–255,263–303`

- `rx_spp=0` で受信開始 → 開始時刻に到達。`end == sent` のまま同じ radio event を処理し続ける。
- `rx_recv_max=0` で正の長さを play → `samples=0` で時刻も送出数も進まず、空の packet を `ready` に積み続ける。`readout_bytes_per_s=0` は除算で panic する。
- native は `cpp/replay.cpp:752–765` で 0 と word 境界違反を拒む。Fake は奇数の spp も受け入れ、各 packet に末尾 sample を足し得る。
- **修正** `RxLine` が初めて進む前に進行不能な設定を検査する。受信役の open では native と同じ packet 条件を検査し、非 loss の拒否を試験する。`LeftRecording` のある初回 open も含める。

### Major 4 — 掃除の 1 秒上限を超過しても arm が成功する

**VERIFIED** `src/provider/replay/arm.rs:93–125,134–139`、`arm_tests.rs:1019–1041`、`design/18-uhd-radio.md:364–365`

- 空の port の最初の fullness は 0 → window を待つ → 二度目の fullness が 1 秒遅れて 0 を返す。`moving.is_empty()` で成功する。readout の最後の `Timeout` も期限検査を通らない。
- `dispositions.md` 3d Neon m1 の不採用理由は「どちらでも同じ文で refuse」。この列では **成功と拒否が逆転する**。既存試験は最初の読み取りの遅延と、空にならない port を扱う。
- **修正** 最後の観測を採用する前にも host deadline を検査する。manual clock で二度目だけ遅れる空 port と、期限後に Timeout を返す readout を固定する。同期 UHD 呼出し自体の超過とは区別する。

### Major 5 — rollback の全 radio STOP は最初の例外で残りを飛ばす

**VERIFIED** `src/provider/replay/arm.rs:314–334`、`cpp/replay.cpp:692–698,843–850`

- 2 台の Radio block がある device で arm が失敗 → rollback の `rx_stop(None)` → Radio#0 が非 loss の 47 を投げる。C++ の loop を抜けるので Radio#1 は STOP されない。
- Rust の `tried` はその後の Replay port を試すが、未実行の radio を知らない。3d の「全部を試し、最初の失敗を返す」という修正が native 境界で途切れている。
- **修正** rollback の全 radio 停止でも非 loss なら残りを試し、最初の失敗を保持する。loss では打ち切る。native substitute で最初の radio の失敗後に次の radio の STOP を観測する。

### Major 6 — hardware roundtrip が間引き過小と再 commit 後の破損を見逃す

**VERIFIED（試験の欠落）** `tests/common/replay_smoke.rs:157–168,202–235`

- 各 D で device を開き直し、rate は build 前にだけ設定する。record 領域は期待値ちょうどの `n*4`、終了条件は fullness がそこまで達すること、play も `n` 固定。
- **INFERRED** D=200 を要求して実効 D=100 なら、期待の倍の sample が出ても先頭 `n` で領域が埋まる。余剰によるエラーが観測時点までに届かなければ試験は通る。
- 別の smoke は host RX を開閉し TX rate を変えた後、`time_now` だけを見る。UHD の `lib/usrp/multi_usrp_rfnoc.cpp:385–405,493–516` は host streamer 作成時にも commit と rate 再設定を行う。RX Replay＋host TX の順も未観測。
- **修正** 余裕のある record 領域で終了・静穏後の正確な fullness を確認する。同じ handle で D=1→200→1、反対方向の host streamer 開閉を挟み、経路、記録数、stamp、EOB を再確認する。

### Major 7 — record poll の例外で、既に取り出した TX 報告を失う

**VERIFIED（substitute）** `src/uhd.rs:1045–1062,1760–1765,5311–5342`、`src/provider/replay/block.rs:163–177`

- TX の ACK または UNDERFLOW がある → play poll 成功 → `record_poll` が失敗。二度目の `?` で最初の報告も `full` 判定も消え、UR-28a の raw row と stash に届かない。TX 専用でも発生する経路。
- 二呼出しの間に loss が公表された場合は保存する実装だが、二呼出し目自身の失敗試験では play queue が空である。
- **INFERRED** 実機での発生頻度は低い。UHD `lib/rfnoc/replay_block_control.cpp:329–332` はローカル queue の pop である。
- **修正** 部分的に取得した報告と後続のエラーを同時に返せるようにし、取得済み報告を一度記録してから失敗を伝える。ACK 同居と play queue 満杯の二例を追加する。

### Minor 1 — Fake の全 radio STOP が host RX に効かない

**VERIFIED** `src/fake_replay.rs:879–892,925,943`、`src/device.rs:2214–2218,2260–2268,2310–2318`

- TX Replay を開く → 空いた host RX に未来の start → `replay_rx_stop(None)` または同じ役で再 open。Fake は `RxLine` だけを停止し、host 側の `next` と `orphans` を残す。
- native は `cpp/replay.cpp:692–698` で全 radio 出力に STOP を発行する。**INFERRED** 実機で取り消される開始を Fake では受信できる。
- **修正** host RX の停止遷移を共有し、全停止では保留中の開始も取り消す。停止前に生成済みの tail は残す。

### Minor 2 — `rx3_a13` の成功例が実機で成立しない

**VERIFIED** `src/uhd.rs:4756–4765`、`design/18-uhd-radio.md:669`

- `rx_open(0, &[0])` の直後に `rx_open(1, &[])` を成功扱いする。空リストも channel 0 なので同じ front end を二重に取得している。Fake 側ではその二度目を試していない。
- **修正** 一度 close してから空リストを試すか、独立した device で試す。native と Fake に同じ操作列を与える。

**FAIL**