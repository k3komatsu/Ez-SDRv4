# 段 C の plan review の処分（orchestrator，2026-12-20）

review：Astra medium FAIL（Blocking 1，Major 8，Minor 1．`plan-review-astra.md`），Neon high FAIL（Blocking 1，Major 4，Minor 4．`plan-review-neon.md`）．step 0 に戻すものはない（どちらも設計の形を支持）．

## 保持の式
- 足りない項 `e_c = ⌈T_max/T_c⌉`（brief §5 の 1）：Astra が独立に導出して支持．採る．設計 §8.6 の式を直す（orchestrator．owner の決定 Q-V5-4〈上限は sample 数のまま，量は KL に式で〉の範囲の訂正）．計算は有理数の交差積を i128/u128 で，`W + e_c` を u32 に狭めない，`i64::try_from` の失敗は飽和（Astra §2，Neon M3）．KL の保持量の式も直す．CH-9 の不等式は `s_m ≤ x ≤ a < now`（Astra §2）．

## Blocking
- Astra B1 = Neon M2（同じ round の device loss）：採る．device loss は event で後の Policy が処理する（`K/coordinator/stepping.rs:178-203`，`pipeline.rs:1390-1404`）ので，同じ round の MR-45 は step の順によらず勝つ（`Failed { KC-30: <読んだ radio>: MR-45 … }`，`DEVICE_LOST` の event は Manifest に残る）．二つの読む radio の MR-45 同士だけが MA-30 の順の最初．brief §3 #15，T の F5，設計 §8.7「誰の名で終わるか」，KL-63 の文をこれに直す．Kernel は変えない．KL の文は着地で owner に見せる（前提の訂正として説明する）．
- Neon B1（`hear(f, k > W)` が仕様・文・test・mutant から抜けている）：採る．拒否の文（MR-45 の `asked hear(<f>, <k>), beyond its window <W>`），`Air::hear` の検査の順（k > W → f が有限 → `minus_periods` → CH-12 の floor の assert），H6・H10 と §5.2 の行．

## Major
- Astra M1 = Neon M1（変更の一覧と既存の mutation の anchor の漏れ・誤り）：採る．両者の列挙を全部 brief §2 と T §4/§5 に．anchor を壊す書き方は避ける（`M/lib.rs:3084` の delay は次の行で足す，`join` は残して分岐，`U-6` の付け替え，`I144-01/02/06/25/29`，`S1A-19`，`S1B-*`，`U-9..11,29`，`P164/P174`，`S4A-29` の所在の誤記）．各 sub-step で流す test に Mock の `--lib`，`ezsdr-server --lib`，acceptance の `example_server` を足す．
- Astra M2（C-1/C-2 で `frontend` を受けて黙って無視する隙間）：採る．どの sub-step の終わりにも「`frontend` を受けて効かない」green の状態を作らない．reader が `frontend` を受けるのは Mock の配線（C-3）と同じ sub-step にするか，それまでは reader が拒む．`check` の公開と実装も同じ sub-step に．
- Astra M3 = Neon M3（保持の test の空振り）：採る．双子の horizon が `Unknown`，投入した segment と未 fold の変更の数，marker を非ゼロで聞いたことを assert．R2 は手計算の label と旧 gain．R3 は半開区間で `end > read`，`end == read` の場合を置く．Q-V5-4 の測定に繰り返す switch．R4 は tune の完了を待ち `rejected == 0` と `tx_changes` の減少．双子の前提（X の全送信 channel が stream にある）を明記．floor・retire・fold の mutant の filter は決定的な R6/R7/R8 に．
- Astra M4（H9 は実行できない，H6・H5・P3 に生き残る mutant）：採る．Astra の直し方どおり．
- Astra M5（F1/F2 の失敗の場所と観測）：採る．通常の step，Abort 自身の due work，Orderly の tail，panic を別々に注入．呼び出しを数え，cut・終わりの行・他の stream の終わり・`Never` を確かめる．channel 0 の段の成功の後に channel 1 の前段が失敗する例．
- Astra M6（H10 の順と F4 の確定）：採る．二つの instance に違う順列，同じ瞬間・違う周波数，loopback．F4 は Stop の境，違う周期の channel，`tx(c, 0/W)`，`hear(f, 0/W)`，now の境の burst，`back` の符号反転の mutant（Neon M3 も）．
- Astra M7（既存の Run の bit）：採る．前段なしの複数 path・位相・雑音の短い列を A 木で固定．`hear` を二度呼ぶ前段と呼ばない前段で雑音が sample ごとに一回だけ進むこと．H8 は入れ子の回数と `tx` の値．
- Astra M8 = Neon m1（IQ mixer の oracle）：採る．E1/E2 は `mu=1, nu=0` を明記，一般の不整合は `(μ²+|ν|²)·g²` など Neon の式．E3 は量子化前の `field` で比，Mock では量子化後の期待値．共役と符号を非零の位相で．E5 に dB の境，必須の鍵，tap の形，W=65536 の成功．E3 の帯域の条件を明記．
- Neon M4（種類の検査の順，`radiate` の有限の検査の順，`check` の RF 前段版）：採る．`id` → 種類 → `hash` の順．`Tone` の有限の検査は門の前（帯域外の NaN も落とす），`rx_fe` があれば `sources` が空でも `receive` を呼ぶ．`check` の RF 前段版の設計（二 instance 逆順，二周波数，ch 0..4 の非零の偽 transmitter，自己 loopback，`window() > 65_536` の拒否）を brief に．

## Minor
- Astra Minor 1，Neon m2，m4：採る（anchor，filter と R6〜R8 の対応，`draw` の re-export，`se_06` に `n = u64::MAX`，test 名の分け方，`S4A-29` の所在）．
- Neon m3（mutant の確かめ方）：採る．DeepSeek は `/tmp` の写し（workflow-ops §1），Sonnet は失敗を先に示す手元の確かめだけで，行は orchestrator が `remote_mutate.py` で流す．

## owner への問い（review の判断）
- Q1：Astra の指摘を採る：種類違い（段の名を `frontend` に，RF 前段を段の列に）に今の STAGE_HINT（「入っていないか hash 違い」）を付けると誤った案内になる．種類違いは専用の文（CH-13）にし，Python の注記はそれに付けない（EA-10d と合わせる）．それから owner に出す．
- Q2，Q3，Q5，Q6：推す答えのまま（両者賛成）．Q5 は 1 MiB の既存の制限が tap 数と別に効くことを明記，`lo != iq` と `< tx_channels`．
- Q4：KL の文を直す（最も遅い読み手の floor，送受の W，port の周期，path の遅延，segment の単位．約 1 GiB は上限ではない．同じ round の勝ち負けは上の Blocking のとおり）．
- Q7：4/4 は `check` の試験の条件で，実機の channel 数への適合を保証しないことを doc（CH-14）に．

## v2 の後（orchestrator）
- Opus が処分の外で変えたもの：H11 を削る（H10・F4 と重なり殺す行が書けない）：認める．K1〜K3 と F5 を C-3 へ：認める．C-1 の review を Neon だけ：**認めない**．C-1 は `back` の新しい分岐（振る舞いの変更）を含むので Opus＋Neon（§9 step 5）．
- 再確認（一度だけ，狭く）：Opus＋Neon．

## 再確認（Opus PASS with minors：Minor 11．Neon FAIL：Major 2，Minor 4）
再確認は一度きり（§9 step 3）．残りは brief と test plan に入れ，失敗を先に示す test と sub-step review で押さえる．すべて採る：
- Neon M1（F5 の同じ round の証拠：MR-45 で落ちる round では `rx_blocks` が 1 少ない．`M/lib.rs:914,947`）：`device_loss_only.rx_blocks == mr45_only.rx_blocks + 1`，`combined.rx_blocks == mr45_only.rx_blocks`，`DEVICE_LOST` の event の時刻が失敗の round．
- Neon M2（C-63 は今の `stop_at`〈S1a の `catch_unwind` と `failed.get_or_insert`，`M/lib.rs:1810-1824`〉で生き残る）：C-63 を外し（印の欠落は C-47 が殺す），K2 は Neon の直し方で．
- Opus m1 = Neon m1（C-1 の review を Opus＋Neon に．brief の三か所）．
- Opus m2（R4，F4 は A 木で pin にならない → mutant．K3 と F5 も種類の欄に）．
- Opus m3（R2 の fold の版：label 250 が burst の中で RM-21 に拒まれうる → `rejected == 0` と `tx_changes`，fold の `e_c` だけを殺す行）．
- Opus m4（保持の式の W を読み手の W_r と X の W_x に分ける，RF 前段のない読み手は W_r = 0）．Q4 の 12 も．
- Opus m5（「二つの radio が RF 前段で失敗」→ 名指されるのは読む radio．同じ round の別の普通の step の失敗も step の順）．Q4 の 13 も．
- Opus m6（device loss に勝つのは KC-32 の帰結：MR-45 の規範文から外し，KL-63 と設計 §8.7 に）．
- Opus m7（RF 前段のない path は今の順のまま：S1B-15/40 の token を持つ小さな private fn．`m < 0` を飛ばすのは RF 前段の道だけ．H1a に `x < origin`）．
- Opus m8（変えない局所の名の一覧に `at`，`x`，`root_hz`，`tx`，`tx_channel`）．Neon m2（`I144-04` の二重一致の罠）．
- Opus m9（Q1 (1b) を採るなら EA-10d の本文も）．
- Opus m10（`minus_periods` の溢れの latch の全文を §4 の表に）．Opus m11（H4b に `#[cfg(debug_assertions)]`）．
- Neon m3（E1b の帯域分離の条件），Neon m4（H9 の順，U-15 の `new` は `let _ = (&implementation.id, hash, kind);`，C-08 の mutant）．

## owner の決定（2026-12-20）
- Q1 拒否の文：(1) 種類違いは専用の文（`(see the server's --list-stages)` を含めず Python の注記は付かない），ほかは brief §4 の表のとおり．(1b) `STAGE_HINT` と EA-10d の本文を「a stage or front-end model」に．
- Q2 失敗の後の Action の拒否：`MR-44: a stage or front end failed earlier in this Run; the radio takes no more Actions`（印は一つ）．
- Q3 `--list-stages` の種類の語：`frontend`．
- Q4 KL-63（題，§8.9 の 1〜14，12 は直した保持の式，13 は直した勝ち負け〈前提の訂正：device loss は名を奪わない〉）と KL-19 の式：この形．英語の本文は着地で見せる．
- Q5 `lab.iq_mixer` の param：必須は `lo_channel`，`iq_channel`（別，`< tx_channels`），ほかは省略で恒等（`gain_db` 0，`imbalance_db` 0，`imbalance_deg` 0，`lo_leak_dbc` 省略で漏れなし，`taps` 省略で `[[1, 0]]`）．dB は有限で ±400，deg は有限，taps は 1〜65 537 個の有限の `[re, im]`，未知の鍵は ``unknown field `<key>` ``．1 MiB の既存の制限は別に効く．
- Q6 Manifest の行：足さない（環境に model，hash，param が残る．K1 で確かめる）．
- Q7 `check` の RF 前段：入口は `check(implementation, params)` 一つ，RF 前段には tx 4 / rx 4．CH-14 の doc に「試験の条件で実機の channel 数への適合を保証しない．2 専用・5 以上が要る model は検査できない」．

## C-1 の sub-step review（Opus PASS with minors：Minor 4．Neon PASS with minors：Minor 2）
- Opus M1 = Neon m1（`#[allow(clippy::question_mark)]`，`M/channel.rs:227`）：採る．`let j = j.checked_sub(i64::from(back))?;`，C-01 と C-02 の old/new を合わせる（行を遠隔で流し直す）．
- Opus M2（`Transmitter::radiated` の doc が `back` を時間とも読める）：採る．Opus の文．
- Opus M3（CH-14 は C-4 まで design/11 にない；`frontend.rs` の `use` の形）：CH-14 は C-4 で入れる（記録）．`use` の形は直さない（nit）．
- Opus M4（`FrontEndContext` の `Copy, PartialEq, Eq` は `#[non_exhaustive]` の公開型を縛る）：採る．`StageContext` に合わせて `Clone, Debug`．
- Neon m2（test の fake `Ramp::radiated` の unchecked な引き算）：採る．`checked_sub(...)?`．
- 直しは orchestrator（行，doc，derive，test の fake）．再確認は Neon 単独．

## C-2 の sub-step review（Opus FAIL：Major 1，Minor 5，Nit．Neon PASS with minors：Minor 2）
遠隔の mutation：1316/1317，S1B-5 が COMPILE ERROR（Opus M1 と同じ）．
- Opus M1（`add_component` に `at` がなく S1B-5 が compile しない）：採る．`Reach` に `at: RootInstant` を足し，到着の `debug_assert!` の文で使う（`(read at {at:?})`）．S1B-5 は文字どおり残す．S1B-1〜15，S1B-40，S1B-44 を遠隔で流し直す．
- Opus m1（H1b の「must carry signal」の guard が雑音で空振り）：採る．coupling を外した雑音だけの Run と違うことを assert．
- Opus m2（既定の `window()` = 0 を見る test がない）：採る．ST に `assert_eq!(Plain.window(), 0)` と行一つ．
- Opus m3（`check_front_end` の 16 の coupling が同じなので受信 channel を鍵に入れない memo を拾えない）：採る（orchestrator．brief §1 (A) 10 の設計の補強）．coupling ごとに違う `phase_deg`，H10 に channel のない memo の mode と `Err` の assert，「位相を 0 に戻す」行．
- Opus m4（`base` が `windows[0]` だけ）：採る．`windows.iter().max()`．
- Opus m5（既定の前段と前段なしの bit が `D_c ≠ 0` で固定されていない）：C-3 へ申し送り（Mock の test で `tx_delay_samples ≠ 0` の bit 比較）．
- Opus Nit：受け入れ（`radios.rs:486`，`hear` の費用は S2 の bench，C-28 の kill，`too_many_arguments`，`first_difference`）．
- Neon m1（`minus_periods` が約分せずに掛け，大きい分母の有理の格子で偽の溢れ．H4 の溢れの入力が偶然に落ちている）：採る．既存の交差約分の `arrival_instant(-i128::from(k), at, period, 0)` に置き換え（C-09 の anchor は保つ），H4 の溢れの入力を真に i128 を超える値に．
- Neon m2（`pub enum Kind` に `#[non_exhaustive]` がない）：採る．
- 直しは C-2 の実装者（Sonnet）．再確認は Neon 単独（行・test・一つの分岐・check の試験の条件．並行・lock・lifecycle に触れない）．

## C-3 の実装の報告への処置（orchestrator，2026-12-21）
- K2（orderly の Stop の publish で失敗 → cleanup failure に MR-45）：test plan の前提が Kernel では起きない（実装者の走査：受信の index 1000〜22000 のどれで失敗しても `Failed{stage: Run}`，cleanup failure 0．Kernel は終わりの瞬間まで round で publish してから Stop するので Stop の publish に新しい sample がない．U の既存の test `sim_stages.rs:106` と同じ形）．owner の判断ではなく test plan の誤り．K2 を「最後の受信の index での失敗は Run の失敗（reason に MR-45，cleanup failure 0）」に書き直し，C-64 はそれで殺す．Mock の Stop の道は F1 の tail が持つ．
- F5（二つの読む radio と device loss）：Blocking（owner の Q4 で決めた KL-63 の 13 の前提）なので省けない．`A/tests/v58.rs:967` の `kd_01_a_faulted_round_does_not_depend_on_fragment_names` の rig の形で書く．
- F1 (5)：`recorder` を test の共有の mod へ移して書く．
- failing-first のない test：計画に行のあるもの（R4，R5〈C-36〉，F4 の mutant，K1，K3，m5）は名指した mutant で落ちることを示す．
- floor の `+ W` の mutant が CH-12 の debug assert の panic で落ちるのは C-14 と同じ扱いで受ける．

## C-3 の sub-step review（Opus FAIL：Major 2，Minor 9，Nit 1．Neon FAIL：Blocking 2，Major 5，Minor 1）
production code（保持，floor，lock，印，prepare，reader）は両者とも正しいと判断．FAIL は test，行，records．
- **orchestrator の K2 の処分を取り消す**（Opus M2，Neon B2．前提「Kernel は終わりの瞬間まで round で publish してから Stop する」は終わりの瞬間が Mock の block の wakeup のときだけ正しい．`run_until_end` は horizon を予約しない〈`K/coordinator/stepping.rs:627-638`〉が，`advance_to` は target を予約し〈`:549-551`〉，Session の `end_session` や Spec の Stop を block の途中に置けば Orderly Stop の `stop_at` が途中の block を publish する〈`M/lib.rs:1806-1840`〉）．元の K2（block の途中で終わる Run：cleanup failure に MR-45 が一つ，文は走らせて確かめた形で完全一致，受信 segment の終わりの行，Run は Failed でない）を書き，今の test は K2b として残す．C-64 は K2 で殺す．
- Neon B1（C-3 の行 C-33〜C-58，C-61，C-64，C-65 の 29 本がない）：採る．test plan §5.2/§5.3 のとおり足す．`extra_labels` が W と e_c をまとめたので C-37，C-38，C-65 は呼び手の側で書く（Opus の例）．各行を手で当てて落ちることを示す．
- Opus M1，Neon M1（F1 (5) が別の stream で C-48 が生き残る）：採る．ch 0 と ch 1 を一つの stream に，C-48 で落ちることを示す．P3 も同じ rig で `break 'channels` を見る（Opus m8 の「channel 0 の段は 0 回」も）．
- Opus m1，Neon M3（F1 の (2) Abort 自身の due work，(4) Stop の publish の中の panic，別の受信 stream の終わりの行）：採る．
- Opus m1b，Neon M4（R3 の repeat switch 50 回，R1 の `min(W,8)`・tune・二つの周期・読み手の前段）：採る（R1 は少なくとも `min` を外して W を読む，tune と二つの周期と読み手の前段を足す）．
- Opus m2，Neon M2（F5：読み手の名の入れ替え，c の回数，`mem::forget`）：採る．`["b","c"]` と `["d","c"]`（または c を link の主）の両方，両方の回数，`(Manifest, TempDir)` を返す．
- Opus m6，Neon M5（schema が `"frontend": null` を許す）：採る．`#[schemars(with = "FrontEndSpec")]`，schema を作り直し，`null` の拒否の test．
- Opus m3（K3 が loopback で読み手と前段の radio が同じ）：採る．二つの radio の形に．
- Opus m4，Neon m1（F4 の doc の Stop と late_label，P3，B1）：採る．F4 に Stop を足すか doc を直す（足す方），late_label を oracle の範囲に．B1 は既定の `radiate` を使う型に．
- Opus m7（m5 の test は Probe で既定ではない）：採る．既定を使う前段に．
- Opus Nit（`make_front_end` の届かない文）：comment を一言．
- 直しは C-3 の実装者（Sonnet）．C-3 の初回の FAIL（2-FAIL の数え始め）．再確認は Opus＋Neon（K2 の処分の取り消しと lifecycle の test を含むので）．

## C-3 の直しの再確認（Opus FAIL：Major 1，Minor 6．Neon は待ち）
C-3 の二回目の FAIL．どちらの FAIL も production code は正しく（前回の production の直しは schema の属性と型が決まる一行だけ），指摘は test・行・records なので，§9 step 8 の 2-FAIL の規則のとおり三回目の直しは reviewer の具体の直しに従い，mutant で落ちることを示し，Neon 単独で一度だけ再確認する．さらに FAIL なら owner へ．
- Opus M1（F1 (2) `abort-due` が Abort 自身の due work を通らず，assert が Mock の約束〈Abort は Stop を終えて due work の失敗を Err で返す，`M/lib.rs:3612-3640`〉と逆）：採る．Stop の前に step しない rig，`error == Some(FAILED_TEXT)`，数 2 500，行と `Never`，文と doc．
- Opus m1（K3 は読み手の自分の receive の panic）：採る．`a` の radiate の panic を `b` が読む形．
- Opus m2（K2 の cleanup の step）：採る．`CleanupStep::StopProviders` を assert．
- Opus m3（F5 の doc と ids）：採る．doc を「the first coupling and link」，二つ目の case の ids を名と逆の並び．
- Opus m4（取り消した K2 の前提が印なしで残る）：採る（orchestrator，この節の上の「C-3 の実装の報告への処置」の K2 は「C-3 の sub-step review」で取り消し）．
- Opus m5（R1 の repeat と switch，R3 の遅い読み手と switch）：R1 は安い足し方（port に長さ 2〜6 の repeat と switch を一つずつ）で足す．R3 の組み合わせは別の code の道がない（rate は `read` の計算だけ）ので計画からの逸脱として records に残す（受け入れ）．
- Opus m6（B1 の使わない引数）：採る．
Neon の再確認：FAIL（Major 2，Minor 3）．M1 は Opus M1 と同じ．m1〜m3 は Opus m2，m1，m3 と同じ．
- Neon M2（R3 の遅い読み手×repeat switch，R1 の repeat＋switch）：採る．Opus m5 の「R3 は逸脱として受ける」を取り下げる：Neon が round の膨張の原因を `ramp(4)`（`tx_block` が `min(BLOCK_LEN, waveform.len)` で切るので 4 µs ごとの wakeup，`M/lib.rs:2137-2142`）と特定し，`ramp(2_000)` 級の repeat なら受信 100 kS/s・`W=100`・5 ms ごと 50 回の switch が約 130 round で回る．R3 をその形にし，各 round の数の式と最後の `<= 2`（遅い読み手で成り立たなければ R3 と同じ式で数を比べる）を assert．R1 は一部の seed で LO に repeat＋switch（10 kS/s，長さ 20）を入れ，switch の境を跨ぐ `rf.tx(0, W)` を双子と bit で比べる．

## C-3 の三回目の直しの再確認（Neon 単独：PASS with minors）
遠隔：C の行 70/70 killed（C-70，C-71，R1 の C-58 を含む）．C-37 の網羅は R6 と R3 の有限の版で十分と Neon が判断．
- Neon m1（`abort-due` の `rounds_end = 0` で二本目の受信 stream の行の確認が抜けた）：採る．C-4 の頭で入れ（`rounds_end = 3_000_000`，Stop の前に step しないまま，特例を消して二本の終わりの行），step-end review で確かめる．
- Neon m2（R3 の switch 版の `starts` が丸め前の要求の境）：採る．同じく C-4 の頭で丸めた境を積む．

## C-4 の sub-step review（Opus FAIL：Major 2，Minor 12．Neon FAIL：Major 5，Minor 4）
code，test，行，Python は両者とも良好．FAIL は spec と KL の文（と test の穴）．
- 採る（文）：Opus M1＝Neon M3（MR-44 の引用を owner Q2 の文に，`:260` の条件句，stage → stage or front end），Opus M2（KL-63 の Workaround：「a model that needs a longer memory can declare a window up to 65 536 (`lab.iq_mixer`: taps − 1); a shorter window keeps less (item 12)」），Neon M1（CH-12 の front end のある radio の horizon を code どおり：全送信 port の path の `floor − delay` と自分の受信 floor の最小），Neon M2＝Opus m8（CH-4 を Opus m8 の文で），Neon M4（CH-14 の `rf.tx` と `air.hear` の検査順を分け，latch の条件〈i128 溢れ，非有限の周波数，門の前の有限の検査，先勝ち〉，`m < 0`，`out` の clear を書き，「(CH-13's table)」を消す；CH-8 を三引数に，above → below，受信の瞬間の言い方），Neon M5＋Opus m7（KL-63 の (8) は今の Manifest にない鍵を言わず「ZOH．帯域制限の核は S2 の予定」に，(9) は今ある `gain_table` と利用者の段だけ〈`fir`，`pa_table` は S3 の予定〉，(12) と KL-19 の記号を括弧で一度ずつ説明，`W_p` は C では 0），Opus m5（＝Neon M5 の (9)），Opus m6（KL-63 の頭を「refused at prepare (MR-44) or fails the Run while it runs (MR-45)」に），Opus m4（CH-8，session.py の docstring），Opus m9（CH-9，CH-13 の挿した位置），Opus m10＝Neon Minor 1〜3（MR-32 の重複，MR-35 の `(n_rx + W)` と「noise still added after it」，MR-45 の終わり方，SE-6 と CH-13 の文法の塊と path の例，EA-10d の model と *Test:*，KL-63 (10) の言い方，KL-62 の「planned」を今の C に），Opus m11＝Neon Minor 4（lab.rs の doc）．
- 採る（test）：Opus m1（LO を (0.3, 0.4) にして `unit()` を見る，行 C-93，C-94），m2（E3a で LO OFF の radiate が 0），m3（E4 に不整合の版：像は FIR を通らず EOB の直後に 0，行一つ）．
- 退ける：Opus m12（item 13 の「role, fragment name」）．C-3 の review で Opus 自身が step の順＝`(step_rank, id)`，`id` は `first_fragment`（`K/coordinator/stepping.rs:168-174`）と VERIFIED．利用者の言葉では fragment 名で正しい．
- KL の文（8，9，12，Workaround，頭）の直しは owner Q4 の範囲（§8.9 の内容を今の事実に合わせる）．着地で owner に英文を見せるときに直した所を示す．
- 直しは C-4 の実装者．文と test だけなので再確認は Neon 単独（Opus M1，M2 の判断どおり）．

## C-4 の直しの再確認（Neon 単独：PASS with minors）
遠隔：C-72〜C-96 は 25/25 killed．Neon m1（EA-10d の *Checked by* と *Test:* が並ぶ）と m2（`IqMixer` の doc に LO の振幅を使わないこと）は orchestrator が直した（文だけ）．

## 段 C の step-end code review（Astra high：FAIL，Major 1，Minor 8．Neon：PASS with minors，Minor 5）
全体の mutation：6349/6351（G09 は既知，J317 は基準の一時的な失敗で単独の再走で killed）．
- Astra M1＝Neon m2（RF 前段の有限の巨大な値で受信の和が非有限になり，黙って 0〈`quantize(NaN)`〉）：**owner の決定（2026-12-21）**：その成分を足した直後に和が有限でなくなったら，その値を返した RF 前段の失敗として latch し MR-45 で止める．文 `MR-45: sim.radios.<radio>.frontend (<model>) gave a tone at port <q> that makes the received sum not finite`．RF 前段のない Run は変えない．test と行を足す．CH-14 と MR-45 の文に一文．
- Astra m1＝Neon m4（`check` が `radiate` を見ない）：採る．`check_front_end` に RF 前段のない受信 radio を一つ join し，四つの送信 port を同じ二つの順で観測．`receive` が `hear` を呼ばない model の範囲外 read，非有限の Tone，順の依存を拒む test．
- Astra m2（KL-63 (14) の既定の coupling と mixer の出力 port）：採る（文）．Profile の継承（`catalogue.rs:330` の TX0 → RX0），空の couplings，mixer の出力は `iq_channel` の port だけを区別し，例に TX1 → RX0 を書く．設計 §8.9 の注記も．
- Astra m3＝Neon m1（保持の式が受信の窓を二重に数える）：採る（文）．式の floor を「窓を引く前の読み手の cursor」と定義（KL-19，KL-63 (12)，設計 §8.6）．
- Astra m4（KL-63 (13) の DEVICE_LOST の保証が広すぎる）：採る．「別の radio が同じ round に報告した device loss」に限り，失敗する読み手自身に fault を置く対照の test を足す．
- Astra m5（MR-32/33 の古い条件）：採る（文）．最古の label を MR-32 で一度定義し MR-33 が参照，完全な fold は `horizon == Never`．
- Astra m6（F1 が二度目の error を見逃す）：採る．呼び出しごとに結果を保存し，最初の失敗の後の step と Stop の `Ok`，Stop 自身が失敗するときの `Err` を個別に assert．前段のない読み手が orderly の tail で相手の `radiate` の panic を受ける case．
- Astra m7（F4 が相互の受信と同じ round の境を見ない）：採る．逆向きの coupling と A の受信 link，publish と送信の変更を同じ round に，両向きを順の間で bit 比較，境の sample は独立に量子化した期待値．
- Astra m8（CH-11 の順の非依存が雑音にも読める）：採る（文）．
- Astra の留保（`front_end.rs:514` の `.take(2_100)`）：採る．先に長さを assert．
- Neon m3（RF 前段のある受信で使わない `sources` を毎 sample 作る）：退ける（費用は S2 の bench で見る．C-2 の Opus Nit と同じ扱い）．
- Neon m5（CH-13 の要約の文と FrontEnd の schema の `not gain_table`）：採る．
- 直しは Sonnet．production の変更は latch の一分岐と `check` の試験の条件だけなので，再確認は Neon 単独（§9 step 8）．

## 段 C の code review の直しの再確認（Neon 単独：PASS with minors，Minor 3）
- m1（MR-33 が `n_tx` を二度引くと読める．`ℓ` は MR-32 で `n_tx` を含む）：orchestrator が直した（文）．
- m2（CH-14 の新しい文に `sim.radios.` がない）：orchestrator が直した（文）．
- m3（F1 の遅い step の panic を `None` として通す，orderly の tail の test が release を見ない）：orchestrator が直した（panic を `Err` として残す，tail の test に `horizon == Never`）．`front_end` の 24 test が通る．

## 失敗の仕組み（ledger）
- Astra M1（有限の Tone の和が非有限になり，受信の `quantize(NaN)` が黙って 0）は `failure-collapsed-into-value`．答えはこの仕組みの答え（一つの所が決める）：評価ごとの latch がその Tone を返した RF 前段の失敗として持つ．
- ほかは mech: none：orchestrator の K2 の処分の前提の誤り（Run が block の境で終わる場合だけを見た），実装者が足し忘れた mutation の行 29 本，F1 (5) の rig が二つの stream で C-48 が生き残った，test の場面の狭さ（R1，R3，F4），spec と KL の文の食い違い，compile しない行（S1B-5，S1A-19/I144-25）．
- 着地の前（2026-12-21）：KL-63 の (12)〜(14) の直し，KL-19，MR-44／MR-45 の文（window，stream のない port，`lab.iq_mixer` の param，MR-45 の五つ）：owner ok．
