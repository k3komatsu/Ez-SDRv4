## Step C Code-Review Fix 再確認（Neon 単独）

Model: Gemini Neon（静的確認のみ。編集・build・test 実行・git 書き込みなし）

### 確認結果（dispositions 全件・未変更確認）
- **Overflow latch** (`crates/ezsdr-sim/src/channel.rs:618-624`): `was_finite && !finite(&total)` で有限→非有限遷移時のみ発火し、該当 Tone の front end・port を owner 指定の厳密文で latch。front end なしの Run (`front_end == None`) は完全に未変更・bit 同一。
- **`stage::check`** (`crates/ezsdr-sim/src/stage.rs:375-416`, `crates/ezsdr-sim/tests/sim_channel.rs:2061-2130`): plain receiver が 4 transmit port を両順 (`order-a`/`order-b`)・2 周波数で観測。`silent_tx_beyond_channels`・`silent_nan_tone`・`silent_counting` いずれも想定理由で拒否。
- **Schema / reader** (`crates/ezsdr-sim/src/radios.rs:119,516-546`, `schemas/sim/radios.v1.json:24-26`, `crates/ezsdr-sim/tests/sim_radios.rs:471`): `FrontEnd.model` の `"not": {"const": "gain_table"}` は reader の kind 拒否と一致。
- **Spec / KL / 設計文**: KL-19・KL-63 (12)(13)(14)・`lab.rs:142`・設計 §8.6/§8.7/§8.9・MR-32・MR-45・CH-11・CH-13・CH-14 (`stage::check`) は実装と一致し未実装の主張なし（下記 Minor 1・2 を除く）。Neon m3（却下）は未変更。
- **Tests**: F4 (`front_end.rs:1016-1117`) の双方向・同一 round (`3_999_001`) の 6 000 sample 全点を独立検算し `dequantize(quantize(sum))` と bit 一致（diff 0）。`sim_stages.rs:394-403`（自局 `DEVICE_LOST` 対照）、`front_end.rs:530`（`.take(2_100)` 長さ検査）、`front_end.rs:865-895`・`sim_channel.rs:1864-1893`（overflow）は誤結果で失敗。
- **Mutations** (`plan/maintenance/tools/mutations.json`): `C-97`・`C-98` ともに literal 1 件一致・型整合・指定 assert で killed。変更ファイルおよび全 `C-*` の既存 anchor も 1 件一致を維持。

### Findings（Minor 3 件）
1. **Minor — MR-33 が `n_tx` を二重減算している** (`design/09-mock-radio.md:224`): MR-32 (`:218`) で `ℓ = j − (W + e_c)`（`j` は `n_tx` を減算済み）と定義したのに、MR-33 は `its oldest label ℓ (MR-32; the horizon is CH-12's), less the channel's n_tx` と重ねて引いている。実装 `TxPlan::fold` (`crates/ezsdr-mock-radio/src/channel.rs:141-143`) は `n_tx` を 1 回だけ引く。
   **修正**: `, less the channel's n_tx` を削り `its oldest label ℓ (MR-32; n_tx is already in ℓ; the horizon is CH-12's)` にする。
2. **Minor — CH-14 の新文に `sim.radios.` 接頭辞が欠落** (`design/11-simulation-channel.md:152`): `<radio>.frontend (<model>) gave a tone...` となっているが、`Evaluation::fail` (`crates/ezsdr-sim/src/channel.rs:547`)・CH-14 (`:151`)・MR-45 (`design/09-mock-radio.md:271`) は `sim.radios.<radio>.frontend (<model>) ...` を返す。
   **修正**: `:152` の `<radio>.frontend` の前に `sim.radios.` を補う。
3. **Minor — F1 の `late_step` panic 許容と orderly-tail 試験の `release` 未検証** (`crates/ezsdr-mock-radio/tests/mock_channel/front_end.rs:820,855-860`): `:820` の `late_step.as_ref().is_none_or(|r| r.is_ok())` は `step_before_stop == true` で `late_step` が panic し `None` になった場合も通す。また `:855-860`（`mr_45_a_panic_of_the_senders_radiate_in_an_orderly_tail`）は doc (`:831`) で `release` と後続 round 不呼出を述べるが `horizon == Floor::Never` と後続 step を assert していない（`rx_finish` の `ended_at` と `radiated() == 4_001` は検証済み）。
   **修正**: `:820` を `assert_eq!(failed.late_step, (name != "abort-due").then_some(Ok(())))` にし、`:859` 付近に `assert_eq!(world.medium.horizon(&Ident::parse("x").unwrap(), 0), Floor::Never);` を足す。

*(省略・リスク: 指示どおり build・test・remote_mutate は未実行。`C-97`/`C-98` の compile と kill は静的確認のみ。)*

**PASS with minors**
