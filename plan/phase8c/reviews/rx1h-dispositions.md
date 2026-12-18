# RX-1 の頭（`replay` → `tx_replay`，envelope `replay: { tx }`）の処分（2026-12-18）

非 risky の段（振る舞いを変えない置き換え）．brief：[rx1h-brief.md](rx1h-brief.md)．実装 Sonnet，sub-step review Neon（[rx1h-neon-review.md](rx1h-neon-review.md)，FAIL）→ 直し → 再確認（[rx1h-neon-recheck.md](rx1h-neon-recheck.md)，PASS with minors）．gate は `rx1h-gate.json`．

| 指摘 | 処分 |
|---|---|
| 1（Major）KL の 7 か所に旧鍵 | 直した |
| 2 envelope の説明文 | 直した（schema を作り直し） |
| 3 Changes 行の RM-40，UR-21 | 直した |
| 4 `*Test:*` 行の旧鍵 | 直した |
| 5 拒否の文 `(selector replay)` | `(selector tx_replay)` に直した（mutation の行 RP2A-50，RP2B-234 も） |
| 再確認 minor：18 の Changes 行に UR-2b，UR-13d，UR-39 | orchestrator が直した（文だけ） |
| 再確認 minor：test の comment と `expect` の文言に旧鍵名（acceptance `x3xx.rs`，`parity.rs:19`，`fake.rs`，`measurement.rs`，`channels.rs`） | RX-1 へ回す（RX-1 が同じ test を触る．ここで直すと gate のやり直しになり，振る舞いには関わらない） |
