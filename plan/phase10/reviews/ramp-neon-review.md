### レビュー結果（Ez-SDR v4 / FakeDevice `idle_ramp` リファクタ）

#### チェック項目 (1)〜(5)
1. **振る舞い不変**: [device.rs:25-27](../../../crates/ezsdr-radio-uhd/src/device.rs#L25-L27) の `idle_ramp(index: i64) -> Iq` は `[index.rem_euclid(65_536) as u16 as i16, 0]` で、負値・`i16` ラップ（`32_767 -> -32_768`, `65_535 -> -1`）含め全置換箇所と完全同値。
   - [device.rs:1771](../../../crates/ezsdr-radio-uhd/src/device.rs#L1771), [device.rs:3275](../../../crates/ezsdr-radio-uhd/src/device.rs#L3275): `t / rx_ratio`, `t / ratio` (`i64`) をそのまま渡し同値。
   - [c7_rf.rs:56](../../../crates/ezsdr-radio-uhd/tests/common/c7_rf.rs#L56), [c7_rf.rs:511](../../../crates/ezsdr-radio-uhd/tests/common/c7_rf.rs#L511): `sc16::g(idle_ramp(tick / per)[0])`（虚部 0）で旧式と同値。
   - [fake.rs:2420](../../../crates/ezsdr-radio-uhd/tests/fake.rs#L2420), [2441](../../../crates/ezsdr-radio-uhd/tests/fake.rs#L2441), [2678](../../../crates/ezsdr-radio-uhd/tests/fake.rs#L2678), [2823](../../../crates/ezsdr-radio-uhd/tests/fake.rs#L2823): いずれも `idle_ramp(..)[0]` と `sc16::g` / `SCALE` / `(code, 0)` の組み合わせが旧式と同値。
   - [reactor/mod.rs:353](../../../crates/ezsdr-acceptance/tests/ping_pong/mod.rs#L353): `cf32_from_iq(idle_ramp(count))` で実部・虚部 0 ともに旧式と同値。
2. **テスト独立性**: 問題なし。新設の [device.rs:2840-2845](../../../crates/ezsdr-radio-uhd/src/device.rs#L2840-L2845) `ur_33_the_idle_ramp_is_the_index_as_a_wrapping_int16` が 7 点 `(0,0),(1,1),(32_767,32_767),(32_768,-32_768),(65_535,-1),(65_536,0),(-1,-1)` と虚部 `0` をリテラル固定。[fake.rs:2441](../../../crates/ezsdr-radio-uhd/tests/fake.rs#L2441) の全点ループは `idle_ramp` を共有するが、直後の [fake.rs:2445-2450](../../../crates/ezsdr-radio-uhd/tests/fake.rs#L2445-L2450) が独立の `rem_euclid` 探索＋ビットリテラル（`0x3F80_0000`, `0xBF80_0100`, `0xB800_0100`, `0x0000_0000`）で両境界を実測検証しており実質的な独立性喪失はない。他の置換箇所はヘッド長・時刻整合・マスク処理の検証。
3. **残置式と漏れ確認**: 残置した 5 箇所はいずれも別物で妥当。FakeDevice idle ramp の置換漏れなし（`crates/`・`python/` 全検索済）。
   - [fake.rs:2445](../../../crates/ezsdr-radio-uhd/tests/fake.rs#L2445), [2449](../../../crates/ezsdr-radio-uhd/tests/fake.rs#L2449): 境界インデックス探索（リテラル検証の独立性維持に必須）。
   - [views.rs:25](../../../crates/ezsdr-acceptance/tests/views.rs#L25), [mock_layout.rs:1743](../../../crates/ezsdr-mock-radio/tests/mock_layout.rs#L1743): Mock radio（MR-13）の虚部 `512 * channel` 付きランプ。
   - [rx.rs:1733](../../../crates/ezsdr-radio-uhd/src/provider/rx.rs#L1733): テスト用疑似ランダム生成（`7_919`/`12_345`、虚部 `!re`）。
   - [mt3.rs:921](../../../crates/ezsdr-radio-uhd/tests/common/mt3.rs#L921): トーン検出器単体テスト用の浮動小数ランプ（`+ 0.1`）。
4. **Mutation 行** ([mutations.json:39354-39372](../../../plan/maintenance/tools/mutations.json#L39354-L39372)): `anchor.py` で両行とも [device.rs:26](../../../crates/ezsdr-radio-uhd/src/device.rs#L26) に 1 回のみ一致（他の全リスト・変更ファイルでもアンカー破損なし）。
   - `N74S3-RAMP` (`test_bin: "fake"`): `n74_s3_the_fake_delivers_its_idle_ramp_as_codes_and_the_view_is_their_dequantization` に到達。2441 行ループは通るが、`as i16 / 2` により 2446 行のリテラル検証（`32_767 -> 16_383`）で確実に失敗する。
   - `UR33-RAMP-WRAP` (`test_bin: "lib"`): `ur_33_the_idle_ramp_is_the_index_as_a_wrapping_int16` に到達。`65_535 -> 0`（期待 `-1`）等で確実に失敗する。
5. **UR-33 の `*Test:*` 行** ([18-uhd-radio.md:667](../../../design/18-uhd-radio.md#L667)): 434 文字（1,500 文字上限内）、テスト名は [device.rs:2840](../../../crates/ezsdr-radio-uhd/src/device.rs#L2840) と一致、履歴マーカー増加なし。

#### 指摘事項
- **Blocking**: なし
- **Major**: なし
- **Minor**:
  - [c7_rf.rs:49](../../../crates/ezsdr-radio-uhd/tests/common/c7_rf.rs#L49): doc コメントが ``(`device.rs`'s `ramp_at`)`` のまま（56 行で公開の `idle_ramp` を呼ぶようになり、[reactor/mod.rs:351](../../../crates/ezsdr-acceptance/tests/ping_pong/mod.rs#L351) は `idle_ramp` に更新済なので表記を揃えると親切）。

未検証・リスク: 読取専用制約のため `cargo test`/`clippy`/`mutate.py`/`rules.py` 本体の実行は行っておらず、コンパイル・実行時の挙動は静的精査と `anchor.py` 照合のみに基づきます。

**Verdict**: PASS with minors  
**Model**: Gemini Neon (High)

## 処分（orchestrator）

Minor（c7_rf.rs:49 の doc が `ramp_at` を名指す）：採る，`device::idle_ramp` に直した．mutation の行 N74S3-RAMP と UR33-RAMP-WRAP は remote で両方 killed．
