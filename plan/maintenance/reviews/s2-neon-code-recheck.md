# Step S2 コードレビュー修正の再確認

- **Model:** Gemini Neon (High)
- **対象:** `cr-fix.diff`（`ec5ac3a9` 上の未コミット修正），read-only 静的検証（編集・build・git 書き込みなし）．

## 1. 項目別確認結果

1. **M4（本体 `crates/ezsdr-mock-radio/src/lib.rs:1021`）:** **本体は妥当．** `field` の `Err` 腕でのみ `self.user_code_failed = true` を立てるため，失敗しない Run の bit・event・統計は不変．失敗後は `emit_rx_until` の早期 return，`advance` の Fault/RxBegin/Tune 抑止，`step` の Action 拒否，`stop(Orderly/Abort)` の再評価抑止と `stop_at`（`rx_finish` と `release(Floor::Never)`）完遂，`cleanup` での解除，同一 block 第 2 RX channel（`break 'channels` かつ `failure.is_some()` で維持），loopback，他 radio の front end 併存（`front_end == true` で冪等）の全てが MR-44 の stage 失敗と整合．`S2-36` の anchor は一意で `s2_x8` を落とす．**ただし `s2_x8` の検証に欠陥あり（Major 1）．**
2. **m1（`crates/ezsdr-sim/src/channel.rs:821,1147-1170`）:** **妥当．** `track = (tx_grid.period == grid.period)` により，`band.aligned`（`T_c == T_r && d == 0`）経路では常に集計が維持され等価，`T_c ≠ T_r` では `count` を完全にスキップする．`TxGrid` 変更時は `self.grid != Some(*grid)` で ring が初期化され，`RxGrid` は `join` で固定のため `false → true` 遷移の不整合は起きない．`s2_m9` と `S2-37`（一意）も妥当．
3. **その他の処分:** `level_shrunk`（530 点と `HALF ± 0.05%` 検証，ゼロ阻止時も通過），KL-17 の `|ν| ≤ 0.4`・`|ν+Δ| ≥ 0.6ρ`・入力 Nyquist 端約 6 dB（`channel.rs:1562-1584` と解析計算で一致），KL-63 (12)／KL-19 の tone 数比例と冒頭 near real time 条件，`design/11` の `Not in scope` 削除と CH-15 `*Test:*`（`s2_m7_*` は 2 本とも実在）は処分どおり．**CH-4・CH-9・`edges` test・MR-27・KL-17/19 に取り残しあり（Major 2，Minor 1〜3）．**

## 2. Findings（Blocking 0 / Major 2 / Minor 3）

### Major 1 — `s2_x8` が `Floor::Never` 解放・segment 終了・owner 指定の全文を検証できていない
- **箇所:** `crates/ezsdr-mock-radio/tests/mock_channel/s2.rs:584-592`
- **内容:** (a) 592 行が `horizon(&Ident::parse("radio")..., 0)` を確認しているが，coupling は `ext -> radio` で `"radio"` は送信 path を持たないため，`stop` 前から恒真に `Floor::Never` を返し解放漏れを検出できない．(b) `stop` が receive segment を終えたこと（`segments` の `ended_at` や `rx_stops_applied`／clock 終了）を未検証．(c) 584–585 行は `" at "` 前と `" (CH-15)"` のみを見て `<at>` を含む全文を未検証．
- **修正:** `horizon(&Ident::parse("ext")..., 0)` を `stop` 前に `Floor::From(_)`（非 `Never`），`stop` 後に `Floor::Never` と assert し，segment の終了（`segments` 行の `ended_at` または `rx_stops_applied == 1`）と `error.message == "MR-45: sim.channel.couplings[0] (ext -> radio) gave a band-limited sum that is not finite at 2500/1 (CH-15)"` を検証する．

### Major 2 — CH-4（Astra M2）の式が `m` のままで，bit 同一条件の限定箇所を取り違えている
- **箇所:** `design/11-simulation-channel.md:71-74`
- **内容:** (a) 72 行が依然 `t_n = origin(G_c) + m · period(G_c) + D_p` のまま．(b) 限定すべきだった 74 行（`When f = f_r ... the term is bit-for-bit A_p · v`）が未修正で異 rate の帯域制限項にも掛かる一方，CH-14 前段の有無を述べる 71 行に誤って `for the unweighted terms ...` が入り，前段なしでも帯域制限項が一致しない誤記になっている．
- **修正:** 71 行を `with a front end on neither side the sum is as below, bit for bit.` に戻し，72 行を `t_n = origin(G_c) + n · period(G_c) + D_p` に直し，74 行を無重みの寄与（hold または CH-15 の無重み成分）に限定する．

### Minor 1 — CH-9（Astra M1）の 105 行目が未修正
- **箇所:** `design/11-simulation-channel.md:105`
- **内容:** 99 行は label instant に直したが，105 行に `every radiated value a receiver reads at round now belongs to an instant before now` が残り `D_rx > 0`／`D_c > 0` で不成立．
- **修正:** 105 行も label instant（`s_n − D_c · T_c < now`）ベースに言い直す．

### Minor 2 — `s2_k0_edges_by_hand` の新 2 件が `1e-12` の桁誤りで補正ループを通らない
- **箇所:** `crates/ezsdr-sim/src/channel.rs:1496-1497`
- **内容:** 分母が `10^12`（`1500 ± 1e-12`）のため `1500.0` 付近の `f64` ULP（約 `2.27e-13`）より粗く，`hi_estimate`/`lo_estimate` が厳密値と一致し `for _ in 0..8` 補正ループが一度も動かない．
- **修正:** 分母を `1_000_000_000_000_000`（`10^15`），分子を `1_500_000_000_000_000_001` / `1_499_999_999_999_999_999` に直す．

### Minor 3 — MR-27・KL-17・KL-19 の文内矛盾と未コミット参照の残存
- **箇所:** `design/09-mock-radio.md:196`，`KNOWN_LIMITATIONS.md:282`，`KNOWN_LIMITATIONS.md:293`
- **内容:** (a) MR-27 末尾が `stays [] for an instance that publishes no receive block` のままで同段落冒頭（MR-45 失敗でも残す）と矛盾．(b) KL-17 に未コミットの `plan 36 table.md` 参照が残存．(c) KL-19 が `not the receive rate: with a full window, about 32 × max(transmit, receive rate)` と 1 文内で矛盾．
- **修正:** (a) `evaluates no receive block` に改める，(b) `plan 36 table.md` を削り `the S2-0 table (analytic, not measured by a Mock test)` に（280 行の `Δ`/`ρ` も CH-15 参照を添える），(c) コロン前を `by the faster of the transmit and receive rates and the delay` に改める．

## Verdict

**FAIL**（本番コード M4・m1 は問題なし；`s2_x8` の恒真 horizon 検証と CH-4 規範式の未修正を要修正）
