# FakeDevice の idle ramp の式を一か所に（持ち越しの負債，危険でない）

tree：`~/local_work/Ez-SDRv4-ramp`（branch work/ramp，main `a794469e` から）．commit しない．

**負債**（Phase 10 の着地の Neon review，`plan/phase10/reviews/land-neon-review.md` の 4.）：FakeDevice の受信の idle ramp（UR-33：sample index を 65 536 で回した wrapping int16 を実部に，虚部 0）の式 `[(index).rem_euclid(65_536) as u16 as i16, 0]` が production と test に写されている．`FakeDevice::sample_at`（`crates/ezsdr-radio-uhd/src/device.rs`）が private なので test が写した．

**すること**：
- `device.rs` に公開の関数を一つ（例 `pub fn idle_ramp(index: i64) -> Iq`，UR-33 を名指す doc 一行）．device.rs の二か所（`sample_at` の末尾と 3262 行あたり）はそれを呼ぶ．
- 同じ式を写している test の所はそれを呼ぶ：`grep -rn "rem_euclid(65_536)" crates` で見つかる所のうち，**FakeDevice の受信の ramp そのもの**を言う所だけ（`crates/ezsdr-radio-uhd/tests/common/c7_rf.rs`，`tests/fake.rs`，`crates/ezsdr-acceptance/tests/reactor/mod.rs` の `fake_ramp_at` など）．sc16 の変換を挟む所は `sc16::g(idle_ramp(..)[0])` の形で．
- **別の式は触らない**：`views.rs` と `mock_layout.rs` の `(512 * channel)` の虚部を持つもの（Mock の模型），`rx.rs:1733` の 7 919 の式，`mt3.rs` の浮動小数の ramp．一つずつ読んで，FakeDevice の ramp でないものは残す（残したものを一覧で返す）．
- 式を test から消すと oracle が production と同じ関数になるので，**式そのものを literal で固定する test を一つ**：index 0，1，32 767，32 768（→ −32 768），65 535（→ −1），65 536（→ 0），−1（→ −1）で `idle_ramp` の値．device.rs の test module に．
- 振る舞いは変えない．mutation の行の anchor が変わる所は `plan/maintenance/tools/mutations.json` を直す（`rules.py` が anchor の一致を見る）．式を壊す mutant（`65_536` → `65_535` など）が新しい test で殺されることを /tmp の写しで確かめ，行を一つ足す．
- spec 18 の UR-33 の *Test:* 行に新しい test の名前（1 500 字に入るなら）．

終わったら：`cargo fmt --all`，`cargo test -p ezsdr-radio-uhd -p ezsdr-acceptance`，`cargo clippy --workspace --all-targets -- -D warnings`，`PYTHONDONTWRITEBYTECODE=1 python3 plan/maintenance/tools/rules.py --base main` 0 件．
