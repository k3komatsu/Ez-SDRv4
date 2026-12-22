モデル: Gemini Neon（read-only 静的確認．ビルド・テスト実行・git 操作は未実施）

### 確認結果
- **Major 1（コード・試験・UR-3b 仕様）**: 閉鎖．`may_be_loss`（`crates/ezsdr-radio-uhd/cpp/replay.cpp:693-696`）が `::error_from_uhd_exception(&e)` で IO/USB/OS/RUNTIME を一律即時 rethrow し，決定どおり全 caller 共通・継承非依存で `check_with` と整合．`UR-3b`（`design/18-uhd-radio.md:193`）も整合．`rx3_b10`（`crates/ezsdr-radio-uhd/src/uhd.rs:5131-5157`）は 47→43（全 radio STOP・先頭 47 返却）と `[30, 21, 31, 44]` の先頭／47 後（`device.lost`・`e.lost`・code・打切り位置）を検証し，対象 fault で確実に失敗する．
- **Major 2（コード・試験）**: 閉鎖．`ROUNDTRIP_DECIMATIONS` が `[1, 200, 1]`（`crates/ezsdr-radio-uhd/tests/common/replay_smoke.rs:173`）となり，`rx3_c10_roundtrip_rehearsal`（`crates/ezsdr-radio-uhd/tests/fake.rs:16076`）と `hw_8c_replay_rx_roundtrip`（`crates/ezsdr-radio-uhd/tests/hardware.rs:4556`）の双方で 1→200→1 が実行され，既存 fault 検証も壊れていない（仕様文のみ Minor 2）．
- **Minor 1（`rx3_c23`）**: 閉鎖．`crates/ezsdr-radio-uhd/src/fake_replay_rx.rs:1143-1144` で `0 < tail < 200`（実計算 `tail = 99`）と後続 `Timeout` を検証しており，tail 破棄（`tail = 0`）でも停止漏れ（`tail = 200`）でも失敗する．
- **Mutation 7 行（`RX3-194..198, 203, 204`）**: 全行が `crates/ezsdr-radio-uhd/cpp/replay.cpp` に一意一致し（JSON 妥当），各名前どおりの誤り（IO/USB/OS/RUNTIME 継続・失敗時打切り・失敗握り潰し・最後優先）を作り `rx3_b10` で検知される．

### Findings
- **Minor 1 — `stop_radios` から `catch (...)` が脱落した回帰**（`crates/ezsdr-radio-uhd/cpp/replay.cpp:705-712`）: 非 `uhd::exception`（`boost::exception` 60 / `std::exception` 70 / 不明 100；`EZSDR_GUARD`・`check_with` では非 loss）がループを即脱出し，残り radio の STOP を飛ばし先行 `failed` も上書きする（`UR-3b` 逸脱）．
  **修正**: `catch (const uhd::exception& e)` の直後に `} catch (...) { if (!failed) failed = std::current_exception(); }` を復元し（`RX3-204` の `old` 一意性を保つ），`rx3_b10` に `fail rx_stop 70` を追加する．
- **Minor 2 — `UR-34` 仕様文の decimation 記載が旧値のママ**（`design/18-uhd-radio.md:751`）: `hw_8c_replay_rx_roundtrip` の説明が `at decimation 1 and 200` のままで `1, 200 and 1 again` になっていない（Major 2 の仕様文未追従）．
  **修正**: `design/18-uhd-radio.md:751` を `at decimation 1, 200 and 1 again`（および `replay_smoke.rs:200` と整合する表記）に更新する．

未確認: read-only 指示のため実ビルド・`cargo test`・実機実行は未実施（静的読解のみ）．

PASS with minors
