**S2 段末コードレビュー修正の再確認（Opus 5.5 / claude-opus-5-5、読むだけ、ビルドとテストは走らせていない）**

**(1) M4 の印（`lib.rs:1021`）：本体に問題なし**
- 印は Err の腕でしか立たず、その腕は必ず Err を返す。Rejected を飲み込む呼び出し元もない（`stop` は `DeviceLost` だけ除外、`lib.rs:3662`）。失敗しない Run の bits や events は変わらない。
- 印を立てた後の状態は、front end ありの MR-45 失敗（`lib.rs:1006` で印は既に立っている）と同じになる。各経路を確かめた：
  - 次の step：`emit_rx_until` の先頭で何もしない（`lib.rs:890`）。`advance` は受信の仕事を積まない（`lib.rs:3036`、`3049`）。
  - Action：`STAGE_FAILED` で記録して拒否する（`lib.rs:3732`）。
  - Stop（orderly と abort）：`failed` の腕を通って `stop_at` まで進み、`rx_finish` と `release(Never)` を行う。Stop 自身の途中で失敗した場合は cleanup failure になり、MR-44 と同じ形。
  - 同じ block の 2 本目の channel：`break 'channels` で抜ける。
  - 他の radio に front end がある場合：印は既に立っているので、この修正は何もしない。
  - Mock の loopback：Mock からは届かない（INFERRED のまま）。届いても TX の段は Action 経由でしか呼ばれないので、上の拒否で止まる。
  - cleanup：印を消す（`lib.rs:3709`）。
- s2_x8 は修正前のコードで Stop の `expect` に落ちる（`s2.rs:590`）。S2-36 もこの assert で殺せる。
- [Minor] `s2.rs:584` は `" at "` の前で文を切っている。処分では全文を固定する約束。→ `at 2500/1 (CH-15)` まで含めて `assert_eq!` する。
- [Minor] segment が終わったことは `Never` から間接に分かるだけ。→ `segments` 行の `ended_at`、または `rx_stops_applied == 1` を assert する。
- [Nit・owner 向け] この失敗の後の Action は `STAGE_FAILED`（`lib.rs:47`）「a stage or front end failed」で拒否される。front end のない CH-15 の失敗には文が合わない。外部の Transmitter でしか届かないので、止める理由にはならない。

**(2) m1 の `track`（`channel.rs:821`）：同値は保たれている**
- `aligned` は周期が同じことを要求する（`channel.rs:1113`）。したがって aligned なら必ず `track` も真。
- `track` は ring の一生のあいだ変わらない：
  - ring は TxGrid が変わると捨てられる（`channel.rs:1150`）。
  - 受信の grid は join で宣言したものに固定される（`channel.rs:581`、二度目の join は拒否 `channel.rs:477`）。
  - ring は Run の最初の join で作り直される（`channel.rs:460`）。
- `on` と `non_finite` を読むのは `only_on` だけ。周期の違う path では `only_on` が呼ばれないので、近道に入る道はない。s2_m9 と S2-37 は妥当。
- [Nit] `channel.rs:1630` のコメント「1 kS/s read at 500 S/s」は誤り。実際は 1 MS/s を 2 MS/s で読む。
- 実装者の疑問への答え：`s2_m7_the_ring_counts_and_bounds` は `sim_channel.rs:3372` に実在する。CH-15 の Test 行はそのままでよい。

**(3) 処分どおりでない点（どれも文か test）**
- [M2・未了] `design/11:72` の式が `t_n = origin + m·period + D_p` のまま、括弧書きで補っただけ。→ 式を `origin + n·period + D_p`（hold では n = m）にする。
- [M2・未了] bit 同一の限定が 71 行（front end なしの同値の文）に入り、その文を濁している。Astra が指したのは 74 行「the term is bit-for-bit `A_p·v`」で、そこは変わっていない。→ 71 行の追加を戻し、74 行を「重みのない寄与は」に限る。
- [M1・未了] `design/11:105`「Every path's delay is at least 0, so every radiated value … before now」が残っている。窓が `D_c·T_c` だけ先を読むと、`s_n ≥ now` になりうるので偽。→ 「読む値の label の瞬間はすべて now より前（上記）」に直す。[Nit] 97 行の `D_rx` は、grid を宣言しない receiver では 0 と一言添える。
- [M3・修正で生まれた矛盾] `design/09:196` の末尾が「stays `[]` for an instance that publishes no receive block」のまま。s2_x8 は何も publish せずに行が残ることを固定している。→ 「evaluates no receive block」にする。
- [MR-45・Nit] `design/09:273` で `*Test:*` が段落の途中にある。→ s2_x8 を末尾の Test 行へ移す。
- [KL-17] `KNOWN_LIMITATIONS.md:282` がまだ `table.md` を引いている。このファイルは repo にない。→ 処分どおり「S2-0 の表（解析、Mock の test ではない）」にする。
  - ν/ρ の条件（`|ν|≤0.4`、`|ν+Δ|≥0.6ρ`）は、S2-0 の表の読み方 1〜2 と `channel.rs:1584` に合っている。
  - ただし表も test も ρ ≤ 1（同じ rate と間引き）しか測っていない。→ 「ρ ≤ 1 で」と範囲を付ける。
- [KL-19] 293 行に「not the receive rate」と「32 × max(transmit, receive rate)」が並んで矛盾している。→ 「by the faster rate and the delay」にする。
- [KL-19/63] 297 行と 316 行の「72 B a point for one tone」は S2-0 の表と合わない。表では 1 tone で 48〜56 B（約 3.5 MiB）、72 B は約 2 tone。→ 「1 tone で約 56 B（3.5 MiB）、tone ごとに 24 B 増える」にする。
- [Neon m2・未了] `channel.rs:1496-1497` は分母が 10^12 なので、ずれは 1e-15 ではなく 1e-12。python で確かめたところ、f64 の見積もりは両方とも正しく、補正ループは一度も回らない。→ `1_500_000_000_000_000_001` と `1_499_999_999_999_999_999` を分母 10^15 にする（− の側で lo と hi の両方の補正が回る）。
- 処分どおりにできている：level_shrunk（530 sample と HALF±0.05%）、Not in scope からの削除、CH-15 の Test 行への追加、MR-27 の文と s2_x8、KL-19 の When と表の行、KL-63 (12) の tone 比例。

**判定：FAIL（文と test のみ）。本体（M4、m1）は PASS**
- 理由は M2 の規範の式が実質変わっていないこと、M1 の 105 行が残っていること。
- 直すのは文と test だけなので、§9 のとおり再確認は Neon 単独で足りる。production の mech は数えない。

確かめていないこと：ビルドもテストも走らせていない。s2_x8、s2_m9、S2-36、S2-37 が落ちるかどうかは、実装者の報告とコードを読んだ結果に頼っている。