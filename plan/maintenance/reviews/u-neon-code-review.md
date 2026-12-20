# Step U Independent Step-End Code Review

Model: Gemini (Neon, high effort)

## 1. 壊れうる具体シーケンスと検証結果（8件）

1. **組み込み id（`gain_table`）を覆う stage を持つ server**：`ezsdr_server::assemble`（`catalogue.rs:171`）と `--list-stages`（`process.rs:71`）の双方が `ezsdr_sim::stage::table(&stages)` を通り、`EA-7: two stage implementations are registered as gain_table` で拒否（`Refused` / status 2）される．OK．
2. **異なる stage table を持つ 2 つの server での Run**：model 欠落・`hash` 不一致はいずれも `validate`（`RadiosCheck`）で CH-13 拒否される．同じ `hash` で中身が異なる場合は author の label に依存するため再現せず，KL-18 (c) に明記済み．OK．
3. **child Run（`Server::run_child`）**：`BindingProfile::for_child_run()` が `environment` を保ち，`Server::assemble`（`crates/ezsdr-server/src/lib.rs:297,457`）が `self.config.stages.clone()` を渡すため，親 Session と同じ table が `RadiosCheck` と `MockRadio` の双方に届く（device-paced は `empty_assembly()` で KC-37a 拒否）．OK．
4. **`validate` と `prepare` の間で `hash` が変わる**：`assemble` は 1 つの `stages` から `table` を作り `registries(table)` と `MockRadio::with_stages(stages.clone())` へ渡すため server 経由では乖離しない．独自 harness で別 table を渡しても `MockRadio::prepare` が同一の `radios::read` を呼ぶため `MR-7: CH-13: ...` で拒否される．OK．
5. **`static` に状態を持つ user stage**：`ezsdr_sim::stage::check`（`stage.rs:228-273`）は 4096 sample 一括の参照の後，instance B/C を 1..=257 sample の別 chunk 列で交互に実行し `to_bits` 比較する．`begin` で `static` を戻す stage も C の sample 0 で捕捉される（`sim_radios.rs:148-165,1242-1244`）．OK．
6. **chunk の途中で始まる burst / chunk 境界を跨ぐ記憶**：`MemoryPolynomial` は sample ごとに `window` を回転（`begin` で 0 クリア，`memory() = M - 1` で repeat の warm-up 周回数を宣言），`PhaseNoise` は 1 sample あたり `gaussian_pair().0` を 1 回引き `begin` で位相・RNG を保持するため chunk 分割に依存しない．OK．
7. **2 回目の burst だけ NaN を返す stage**：`stage::check` は 1 instance の再 `begin` を検証しない（CH-13 明記）．実行時は `MockRadio::apply_tx_stages` が burst ごとに `user_code_failed` を立て，`run_chain` が NaN を捕捉して 2 回目の burst を予約せず `KC-30: radio: MR-44: ... gave a non-finite sample` で cleanup 0 件のまま終了する．OK．
8. **stage 欠落と component 欠落を同時に含む Python `connect()`，および各 binary の `--list-stages`**：`validate`（CH-13）が `prepare`（NX-3）より先に走るため初回は `STAGE_HINT` だけが付き，stage を持つ server へ移ると `NX3_HINT` が出る（1 つの reason に両方含めば `session.py:1724` が両方付与）．`--list-stages` は stdin を読まずに `ezsdr-server` が 1 行，`ezsdr-example-server` が 3 行を出して status 0 で終了する．OK．

## 2. 観点別チェック結果

- **仕様整合（CH-13, SE-1, MR-44, EA-7, EA-10d）**：`parse_stage` の 4 拒否文・schema `required: ["model", "hash"]`・`Iq` 演算（`unit` の 0 / subnormal / overflow 半減含む）・`stage::table`・`stage::check`・`register_with_stages`・`assemble` 第 7 引数・`run_process` `--list-stages`・`STAGE_HINT`（`connect` のみ，`run` には付けない）はいずれも実装と一致．
- **決定性（CH-11, PO-11）**：新規コードに `HashMap`/壁時計/`rand::` なし．`only_keys` は `serde_json::Map`（BTreeMap）順で決定的．`ch_13_a_stage_run_is_reproduced_by_its_seed` で同 seed 一致・異 seed 不一致と Manifest 記録を確認済み．
- **Mock vs hardware（§59）**：UHD binding の BindingProfile に `sim.radios` の user stage を書いた場合，server に無ければ `validate`（`RadiosCheck`）で Mock と同じく拒否され，あれば `UhdRadio` は無視する（KL-20 既定）．Mock が実機より緩くなる箇所はない．
- **保守性**：`hash` 照合は `radios::read`，重複 id 拒否は `stage::table`，server の assembly 組立は `Server::assemble` の各 1 か所に集約．ただし `process.rs:78` の `builtin()` 再構築と `design/11` の小重複がある（下記 Minor 3, 4）．
- **Test 品質・Mutation**：U-1〜U-24 と更新 6 行の anchor はすべて一意に一致し，参照値も手計算で production から独立．ただし `lab_memory_polynomial` の高次遅延項と `--list-stages` 重複拒否の出力検証に小さな穴がある（下記 Minor 1, 2）．
- **UX 明瞭性**：CH-13 の 4 拒否文（特に `hash` 欠落時に server 側の期待値を示す点），`EA-7` 重複拒否，`lab.*` の param 拒否，`--list-stages` の TSV 形式，`STAGE_HINT`（`v58_10` 禁止語なし），KL-18 (c) いずれも明快．

## 3. Findings

### Minor 1: `lab.memory_polynomial` の test が `k > 0` かつ `m > 0` の非ゼロ係数を踏んでいない
- **Location:** `crates/ezsdr-acceptance/tests/lab.rs:54-64`（対象: `crates/ezsdr-acceptance/src/lab.rs:84-87`）
- **Failure scenario:** `MemoryPolynomial::process` が `magnitude` を各 tap の `x`（`x[n-m]`）ではなく現在 sample `self.window[0]`（`x[n]`）から誤計算しても，`lab_memory_polynomial_by_hand` の `m > 0` 係数は `k = 0`（`|x|^0 = 1`）のみで，`complex` は `M = 1`，`declares_its_memory` は `K = 1` のため，全 test が通過してしまう．
- **Fix:** `lab_memory_polynomial_by_hand` に `k > 0` かつ `m > 0` の非ゼロ係数（例：`c[2][1] = [0.25, 0]`）と `[2.0, 0.0, 0.0]` のような入力で `y[1]` が `|x[0]|^2 = 4` に比例することを検証するケースを 1 つ足す．

### Minor 2: `--list-stages` 重複 id 拒否の test が stderr 文面と stdout 空を検証していない
- **Location:** `crates/ezsdr-server/tests/protocol.rs:1599-1607`
- **Failure scenario:** `ea_07_list_stages_refuses_a_repeated_id` は `run_process` を in-process 呼び出しし `ExitCode`（2 vs 0）だけを比較しているため，EA-7 が定める `<program>: EA-7: two stage implementations are registered as <id>` の形式崩れ（例：`<program>:` や `EA-7:` の欠落）や，拒否前に stdout へ出力してしまう回帰を検出できない．
- **Fix:** `process.rs` 内に `Write` 受け口の小 helper を切り出すか，重複 id を返す検証経路で stderr の完全一致と stdout が空であることを assert する（`gain_table` の shadowing も 1 ケース足すとよい）．

### Minor 3: `--list-stages` が `stage::table` の直後に `stage::builtin()` を再構築・線形探索している
- **Location:** `crates/ezsdr-server/src/process.rs:71-81`
- **Failure scenario:** 機能上の不具合ではないが，CH-13 が `stage::table(&stages)` の先頭を `builtin()`，後続を `stages` と保証しているにもかかわらず，`builtin()` を再度呼んで `Vec<String>` を作り各要素を `.contains` で照合しており，将来の組み込み追加時にテーブル構築が二重になっている．
- **Fix:** `let builtin_len = table.len() - stages.len();` として `for (index, implementation) in table.iter().enumerate()` で `if index < builtin_len { "-" } else { implementation.hash.as_str() }` とする．

### Minor 4: `design/11-simulation-channel.md` の CH-13 本文の重複と Changes 表の古い記述
- **Location:** `design/11-simulation-channel.md:125,132,215`
- **Failure scenario:** 125 行目と 132 行目の双方で `RadiosCheck::new(table)` と `RadiosCheck::builtin()` の定義が重複しており，215 行目の Changes 表には SE-1 へ移されたはずの `register_with_stages` が「CH-13 で指定された」と残っているため，仕様読者が定義元を取り違えうる．
- **Fix:** 132 行目の `RadiosCheck::new` / `builtin` 重複文を削って「the server's registration is SE-1's.」のみとし，215 行目から `and register_with_stages` を削除する（SE-1 側の Changes 表には記載済み）．

## 4. Verdict

**PASS with minors**
