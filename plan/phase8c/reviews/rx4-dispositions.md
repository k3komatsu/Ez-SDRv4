# RX-4 の処分

## plan review（2026-12-22．Astra medium FAIL：B4 M8 m1，Neon high FAIL：B3 M4 m1）

| 指摘 | 処分 |
|---|---|
| A-B1 満杯と半 word | 一部採用．食い違うのは overrun が `samples − 1` で起きた一点だけ（`n−2` 以下は満杯にならない）．fullness では数だけでは見分けられず（一 word 余分に録れば見分けられるが，上限が 2 sample 減る．owner は採らないと決めた，2026-12-22），port のない報告で補えば別 stream の overrun で正しい segment を削る（S23）．届くのは最後の一 sample が直前の写し．spec 18 と KL-64 に書き，parity から除く．Mock は厳しい側．step 0 には戻さない（§6.3 の規則「上限どおりなら最後まで」のまま） |
| A-B2，N-B1 宣言に実測 | 採用．`finish` は宣言の終わりだけ．静まる前（cut から約 `2·w_r`）の予約は plan の長さで引く＝Mock より遅い側．parity はその窓の予約を除く |
| A-B3 短い record，`Rechecking` の s | 採用 |
| A-B4 途中の Stop／loss／部分成功 | 採用．照合は最初の命令の前と最後の命令の後の二回（間に来たものは次の `pass` が plan を読んで止める） |
| N-B2 遷移の表，列の解放 | 採用 |
| N-B3 overrun の後の掃除 | 別の形で採用：`Sweep` は最初の restart の直後の数が 0 でなければ窓を待たずもう一度 restart する．残りは µs で書かれるので，窓は一つで済み宣言の `w_r` に収まる（INFERRED，bench で測る）．Mock は変えない |
| A-M1，N-4 抜けた変更箇所 | 採用（`ReplayCall`，`rx_place`，`rx_recv_max`，`Why`，code の名前，`stats`，handle）．分け前の越境は `record_span(share, …)` が検査 |
| A-M2，N-5 join | 採用 |
| A-M3 ledger の条件，release は book の前 | 採用 |
| A-M4 publish と終わりの境 | 採用 |
| A-M5 mark | 採用．mark は port ごとの counter 1，2，3（N-6a，A-minor） |
| A-M6 拒否，残件 | 採用．「host の overrun の再開中の全 radio STOP」は到達しない：全 radio の STOP は arm と rollback だけで，どちらも host の streamer を開く前（`provider/mod.rs:785-795`） |
| A-M7 F≠0 で unusable | 採用（掃除に戻る）．N-6b は「unusable で妥当」だが，掃除に戻す方は状態を増やさない |
| A-M7 lead 不足でも命令 | 設計変更として記録し，境界の試験を足す（N-6c は妥当） |
| N-6 `now ≥ O` | 採用（STOP と再確認を踏まない） |
| A-M8，N-7 model と試験，sub-step | 採用．4b で `start` につなぐ（selector の拒否が 4d まで残るので届かず，未使用の code もない） |
| N-削1 `Delivery` | 採用．状態のない `publish_views` だけ共有 |
| N-削2 record code の退避 | 採用（やめる）．どちらの queue も host の中で，失敗すれば error として見える |
| A-minor | `Settling`・`Dropped` を消す，unusable は block の記録だけ：採用 |

## 再確認（一度だけ．Opus FAIL：B1 M2 m4，Neon FAIL：B3 M4 m1）

全部採用し，brief と test-plan の v3 に入れた：F≠0 の戻りは一度まで，空の segment も先頭を待つ，読み出しの STOP の失敗と期限切れの道，clock の宣言は命令の前，すぐの restart は掃除一つに一度で読み直す，4a は今の呼び手がある整理だけ，`unconfirmed` の鍵も，`n−1`〜`n−3` の試験．Neon B3（最後の 1 sample）は owner が決めた（2026-12-22）：そのままにして KL-64 に書く．一 word 余分に録る案は採らない．三度目の plan review はしない（規則）：残りは failing-first の試験と sub-step review が見る．

## 4a の review（Neon FAIL：Major 1〈試験〉，Minor 2）

- Major `rx4_a02` の後の pass：採用（呼び出しの列と窓の数，`RX4-12`）．再確認 PASS．
- Minor `rx4_m02` の先読み：採用．Minor 空の port：採らない（呼び手がない）．

## 4b：実装者が挙げた「Fake が緩いかもしれない所」

- STOP は待っている時刻つきの命令を消すか：**VERIFIED**（UHD 4.10 FPGA `radio_rx_core.v:127,146-183,318,337,525`：STOP は命令の FIFO を空にし，時刻待ちの状態からも抜ける）．
- 遅れた命令は何も流さない：VERIFIED（bench R6 18/18）．
- 数の遅れ（`w_r`，`4·w_r` の窓）：bench で見る．

## 4b の review（Opus FAIL：M3 m6，Neon FAIL：B1 M4 m4）

| 指摘 | 処分 |
|---|---|
| O-M1 host clock に写した期限のずれ | 採用．**brief §2.1 の決め「期限は host clock で固定」を変える**：開始の確認と cut は装置の tick で判定し，host は `予定 + STALL_MARGIN` の上限だけ（arm の `wait_until` と同じ）．Run の終わりの後は margin 0．短い窓（`w_r`，`4·w_r`）は host のまま |
| O-M2 数の読みが失敗した port に STOP がない | 採用 |
| O-M3，N-M4-1 align の切り上げが試験に届かない | 採用 |
| O-m1 失敗した命令の port にも STOP | 採用（出し直しも） |
| N-B1，O-m2 出し直しに回数の上限がない | 採用：一 segment の一 port に一度だけ．二度目も F＝0 なら `Never`，event は足さない（設計 S9c「出し直しも遅れる → 共通区間は空」．§6.4 の「出し直しも同じ確認を受ける」はそのまま）．実際には cut で終わるので「無限」ではないが，`LATE_COMMAND` が最長 3 万回出る．`i128` は採らない（tick は溢れない） |
| N-M1(a) 自分の上限の後の orderly で `LATE_COMMAND` | 採用（終わった Run では外からの cut と同じに扱う） |
| N-M1(b) 時計が止まった後の Stop の待ち，`c ≤ s` | 採らない：O-M1 の上限（1 s）で終わる．`c ≤ s` の STOP は cut の時で，Stop の cut は受付の時刻なので同じ |
| N-M2，O-m4 word の byte 数 | 採用（`4 · align`） |
| N-M3(a) `started` の前の照合 | 採用（brief §2.2-5） |
| N-M3(b) 拒否の後に `started` の印が残る | 採用（`forget` をいつも呼ぶ．条件が減る） |
| N-M3(c) Stop が消した直後の abort の計上 | 採らない：1 ms の窓で数が一つ違うだけ．plan から消えた理由は区別できない |
| N-M4 試験（b08，b12，b09，b15，b07），O の表，O-m5，O-m6 | 採用 |
| N-m1 掃除の失敗の port 名 | 採らない（UHD の失敗はほぼ loss．文の port が違うだけ） |
| N-m2 `Lost` が一 pass 遅い | 採らない |
| N-m3 静まりの上限 | 採用（窓が上限を越えない） |
| N-m4 試験の細部 | 採用 |
| O-m3 abort が静まりの間に来たときの `rx_record_samples` | 4d の parity の比べない窓に足す |

## 4b の再確認（Neon FAIL：M3 m2）

- M1 故障や `Never` の後も出し直す：採用．出し直しを port ごとの表から出し，止まった port をまとめて読む一つの段にする（一つも欠けていないときだけ出し直す．止めた／命令していない port には呼び出しなしで `Never`）．
- M2 `RX4-65`：再確認の前に自分で見つけて直した（試験と行二つ）．
- M3 b07 が録音の前に止めていた：採用．
- m1 spec の文：採用．m2 終わりの後の margin 0 と時計のずれ：採用（終わりの後の margin は 100 ms．外からの cut があれば開始の確認をしない）．
- 自分で見つけた分：同じ確認で遅れた二つの port が別々に出し直されていた（STOP にかかる時間の差）．

## 4b の二度目の再確認（Neon FAIL：M1〈試験だけ〉 m1）

- M1 `!external` の条件を試験が見ていない：条件そのものを消した（終わりの後の 100 ms で足りる．差が出るのは 5 時間より先の予約の始まりから `2·w_r` の間に Run が終わるときの，読まなかった数だけ）．行 `RX4-68` も消した．b18 と行 49 は消した後に通った．
- m1 spec の margin：直した．
- 製品の code の Major は 0 なので 2-FAIL の規則には当たらない．

## 4c の review（Opus FAIL：M2 m6．Neon は待ち）

- M1（二乗の drain），M2（命令の時刻が来ても 1 ms 寝る），m1，m3，m4，m5，m6：採る（`fix-4c.md`）．
- m2（一 chunk が約 131 block の burst になり，64 block の `drop_oldest` の feed からこぼれうる）：4c では変えない．bench の R3b で測り，その前に owner に知らせる．
- bench に足す：1 MiB の chunk を続けて読むときの一 chunk の周期（`block_len` 2 000 と 256，1 port と 2 port）．

### Neon の 4c の review（FAIL：M2 m4）

- Major-1（読み直しの数が port をまたいで残る），Major-2（drain の `recv` の間に予約された終わりを見ない），m1，m3，m4：採る（`fix-4c.md` 9〜13）．
- m2（同じ mark が二つ目の packet にも付いたら拒む）：採らない．mark は命令ごとに違うので，同じ命令の packet である．数と EOB が決める．
- 製品の code の Major が Opus 2，Neon 2．これが 4c の一度目の FAIL．

## 4c の再確認（Neon PASS with minors：m2）

- m1 spec の `*Test:*` に新しい試験の名，m2 試験の file の先頭の文：直した（文だけ．試験は流し直していない）．

## 4d の review（Opus FAIL：M5 m12，製品の code の Major は 0．Neon は待ち）

- M1〜M5，m1〜m12：採る（`fix-4d.md`）．bench の試験は全部を流して印字し，最後にまとめて落とす．
- link のない stream で表せないほど先の `at`（Mock は拒否，UHD は捨てる）：host の道に前からある差．4d では変えない．

### Neon の 4d の review（FAIL：試験 4，文 1，m5．製品の code の Major は 0）

- すべて採る（`fix-4d.md` 6〜11．Opus と重なるものは一つにまとめた）．表せないほど先の `at` の差だけは変えない（上と同じ）．
- 二人とも製品の code に Major なし．FAIL は試験と文だけなので 2-FAIL の「製品の code」には数えない．

## 4d の直しの間に見つかったもの

- `rx4_m01` を強めたら，製品の誤りが一つ出た：二つの port の命令の間で開始の時刻を過ぎると，命令しなかった port だけ先に出し直し，`LATE_COMMAND` が二つ，出し直しの sample も別々になる（UR-17 は一つ）．全 port を見終わるまで出し直しを待つ形に直した（`rx4_b19`，行 `RX4-116`）．orchestrator が読んで確かめた．

## 4d の再確認（Neon FAIL：試験 M2，文 m1 → 直して狭い再確認 PASS）

- あふれの測定の量（960 kB 余らせる．実機は途中に最大 約 470 KiB ためる），`onset` の前段の区間，UR-39 の `<p>`：Neon の案どおり orchestrator が直した．あふれの試験は前の数値で落ちることを見た．
- 残る危険：実機の drain が restart に間に合わなければ「掃除 2 窓」で落ちる．それは bench の答えで，そのときは `Sweep` と `rx_ready` を `2·w_r` にする．

## 全 mutation（review の前，`79f7908d`）

- 6 770/6 772．`G09` は既知．`J154` は変異なしで落ちた：RX-4 の試験の四か所が，自分の clock の tick を印なしで読んでいた（TM-6 の走査は `ezsdr-kernel` の試験なので，sub-step の試験の組に入っていなかった）．印を足し，J154 は 1/1，workspace 全体の試験は 6 053 件すべて通った．

## 最後の code review（Astra，FAIL：B1 M6 m2．`code-review-astra.md`）

- B1（名の部分一致で送信の試験も走る），M1（配る直前の loss），M2（早く諦めた segment が元の上限で確定する），M4（UHD が timeout を ms に切り捨てる），M5・M6（marker の試験），m1（`finished` が増え続ける），m2（KL の文）：採る（`fix-end.md`）．M4 は owner でなく device の層で切り上げて直す．
- M3（期限を過ぎて戻った最後の `recv` の chunk を受ける）：code は変えない．印，数，EOB がそろった正しい chunk で，拒んでも読み直しが増えるだけ．超えるのは `recv` 一回分まで．spec にそう書く．
- 製品の code の Major が三つ（M1，M2，M4）．step の最後の review の一度目の FAIL．

### 直しの再確認（Neon PASS with minors：m3）と orchestrator の読み

- orchestrator：製品の code の差分（loss，cut を待つ settle，prune，timeout の切り上げ）を読んだ．問題なし．
- m1（drain の間の loss の後に `rx_readout_retries` が 1 増えうる），m2（lock の外の `is_lost` の直後に loss が出ると，行や event が一つ後に出うる）：採らない．loss が一瞬後に出た場合と区別できず，届く sample も device の呼び出しも変わらない．
- m3（Mock の `prune` の呼び出しに試験がない）：採らない．規則は共有の `ReadoutLedger` の試験が見る．外れても記録が増えるだけ．
- `plan/phase7/bench.md` の二つのコマンドに `--exact`：orchestrator が足した．

## bench 2026-12-23（X300 #1，両 slot，RF は未接続，受信だけ．`~/.cache/ezsdr-bench/2026-12-23-rx4/`）

- UHD Module の受信 Replay が実機で動いた：D＝1，200，2040 と 2 port で，数，clock，読み直し 0，chunk は全部 Mock の時刻より早い．STOP の後に数が動くのは 0.22〜0.48 ms（`w_r` 5 ms）．
- overrun の後の掃除：製品の形では毎回 2 窓．残り 44〜71 kB は record の約 0.2 ms 後に一度に着く．「すぐの restart」が早すぎた．1 ms 後に見る形へ（`fix-bench.md`）．宣言の `w_r` は変えない．
- link のこぼれ：feed の capacity 64 では D＝1・`block_len` 2 000 で 1 000 block 中 35〜42，`block_len` 256 で 7 813 中 2 358〜3 593（2 port 256 は 1 290）．capacity 4 096 では全 cell で 0．一 chunk（262 144 sample）が一度に出るため．扱いは owner に聞く．

### owner の決定（2026-12-23）

- 読み直しの上限は 3 回．
- chunk の burst による link のこぼれ：案 A．届け方は変えず，利用者が feed を長くする（目安 `2 × chunk / block_len`．KL-64 に書く）．RX-5 の Python は自動で十分な長さにする．却下：届ける側で間を空ける案（読み出しの余裕が減る）．
- 今の #1 は両 slot とも RF 未接続：受信だけ．`hw_8c_rx_replay_marker`（送信）は残件．

### bench 2026-12-23 の続き：送信あり（#1 slot A OBX，TX/RX → 30 dB → RX2．owner が同日に確認．code は `39454068`）

- `hw_8c_replay_roles`，`hw_8c_replay_rx_roundtrip`（RX-3 の残件）：どちらも合格．実際の配線，back edge，組んだ後の受信 rate の変更（D 1→200→1）．
- marker（Module の Replay 受信と host 受信の位置）：D＝200 は 3 回とも 1045／1045，D＝10 は 2 回とも 20047／20047，D＝1 は相互相関で 10 本とも lag 0（`marker-xcorr.txt`）．
- 試験の誤り三つ（製品は正しい）：D＝2040 は送信の rate の下限（RM-8，1 MS/s）で拒否；D＝1 の録音が burst の前で終わる；onset の等号は peak の揺れで 10 sample 動く．`fix-bench.md` の 8 で直す．

### bench の直し（`fix-bench.md`）の再確認（Neon，`recheck-bench-neon.md`：FAIL，M3 m2）

- M1（sample 0 の前の overrun の残りが出し直しの record に混ざる）：**製品は不採用**．残りが詰まるのは範囲が埋まって書けないとき（bench の測定も同じ形）で，空いた範囲なら書かれて count に出る．起きない状態を作っていたのは Fake の scripted fault．そこを直した（範囲が空のまま trip したら何も残さない．RX4-136）．
- M2（`shift` が ±64 しか見ず，65〜`allow` のずれを偶然通しうる）：採用．±`allow` を全部見る．130 sample のずれの試験．
- M3（Fake の `restart` が遅れを通らず後の record に漏れる，Fake の試験がない）：採用．`restart` へ移し，`rx4_a03` と RX4-135．
- m4（KL-64 の式），m5（UR-17 の窓，`rx3_d01` の窓の端）：採用．
- implementer が書いた「読み出す物のない segment の掃除は ready を 1 ms 超える」：不要．空でも宣言は `C_r`（5 ms）を含み（`readout_ns(0)`），次の開始は ready＋lead．
- sim02／sim03 の失敗（HEAD でも落ちる）：別の計算で 32 core が埋まっていた．空いた host で workspace 6 061／6 062，uhd 3 461／3 462．
- `rx3_d05` は device を作ってから時計を止めるまでの実時間で回数が 15／16 に揺れた（1 ms の最初の look で見えた）：`rig_of` が device より先に時計を止める．`kc_36_a_disconnect_signal_does_nothing…` は全体の試験で一度落ち，200 回の繰り返しでは 0（kernel は無変更，前からの揺れ．handoff に残す）．

### bench 2026-12-23（三回目）：直した版と，録音中の kill

- 直した版：受信だけの全 cell と掃除（D＝1，20，200）が合格（`fixed-module.log`），marker は D＝1，10，200 とも shift 0（`fixed-marker.log`）．
- kill の後（`kill-*.log`，`km-*.log`）：D＝1，D＝2040 の録音中と，読み出し中の kill（各 1〜2 回）の後は正常．掃除は 1 回で静か．
- **D＝200 の録音中の kill**（20 回）：次の open は 10 回 `ezsdr_replay_build: … OpTimeout: config_stream` で失敗（KL-60 の仲間．その次は開く）．開いた 10 回のうち 9 回は最初の record の**頭**が 4〜500 sample 欠け，marker がその分前へずれた（残る 1 回は正常）．Module は count が足りないので tail の `RX_OVERFLOW` と報告し，届いた sample の時刻は誤り．二本目からは数も位置も正しい（`km-p2`，`km-p4`）．
- 普通の Stop の後は起きない：一つの Run で Stop 25 回と全長の record 25 本，欠け 0（`stops.log`）．
- 決定：arm の掃除の後に，受信 port ごとに短い record を一度捨て，数が揃うまで確かめる（`fix-prime.md`）．却下：KL に書くだけ（時刻が黙って誤る），open し直す（録音中の kill の半分はそこで失敗する）．

### 対策（arm の短い record，`fix-prime.md`）の実機での確認（2026-12-23 20 時台，`km-q*.log`）

- D＝200 の録音中の kill 8 回：open は 2 回 `config_stream` で失敗．開いた 6 回は全部，一度目の record が 4 064 のうち 4 016〜4 042（欠け 22〜48），二度目で全長，marker は 1045／1045，shift 0．`prepare` の rate が graph の commit の後も効いていることも，count が揃ったので確かめられた（D＝200）．

### arm の短い record の review（Neon，`recheck-prime-neon.md`：A は FAIL M1 m4，B は PASS）

- M1（count が揃った時点で合格とし，命令の終わりを待たない）：採用．minor 四つも採用（m1 は D＝200 を測定済みと書く）．
- stream に属さない受信 channel は arm で確かめないが，RM-27 により Run の途中で stream に入れない．対応不要．
- KL-64 と KL-60 の内容：owner が承認（2026-12-23）．KL-60 の回数だけ最後の bench の後に直す（D＝200 は 28 回中 12 回．「0 of 6」は数え違いで，正しくは 4 回中 0）．
- 直しの再確認（Neon，`recheck-prime2-neon.md`）：`prove()` は指摘なし．FAIL は Fake の奇数の欠けの埋め方の M2 件だけ．直し方：奇数の欠けを真似るのをやめる（装置の数は word 単位でしか見えない．fault は word 単位だけを受け，`emit` は元の一行へ戻す．`rx3_c07b` と RX4-146 は消した）．
- 混んだ host（負荷 17〜21）での bench：chunk の遅れだけで FAIL（最大 62 ms），中身と位置は正しい，marker は合格．静かな host での通しは次に流す．
