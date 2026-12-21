# S2 の plan review の処分（orchestrator，2026-12-21）

review：`plan-astra.md`（Astra medium：FAIL，Blocking 2，Major 6），`plan-neon.md`（Neon：FAIL，Blocking 2，Major 5，Minor 3）．step 0 に戻すものはない．owner の決定（Q1，P6＋P7）の範囲の中の技術の選択として orchestrator が決める（下の 1，2）．

## orchestrator の決定
1. **正規化（Astra B1＝Neon B1）**：正規化の和 `S` は送信の格子の**全整数点**（`n < 0` も．原型の核の重みの和）で取り，実際に足す寄与と `radiate` の呼び出しだけを `n ≥ 0`（存在する sample）に限る．`n < 0` は無音なので物理として正しく，`S` の下限は窓と核の形だけで決まる（Neon の検算：Hann ≥ 0.636，Kaiser β=8 ≥ 0.469．brief で検算し直して書く．有限個の sweep で VERIFIED にしない：式で下限を示すか，INFERRED と書いて性質の test にする）．開始端をまたぐ点の応答（立ち上がりは核の形のまま）を明記．非有限の値が release でも黙って通らない（C の MR-45 の非有限の latch と同じ道）．設計 §6.2 の文を直すのは S2-2 の文書の sub-step．
2. **窓 `W_p` の表し方（Astra M1 と Neon B2 が対立）**：**設計どおり exact な有理数を保つ**（Astra．整数 tick にすると小数の周期の clock で核が ZOH に落ちる崖ができ，設計の意味が変わる）．予算，full の判定，端の比較は約分と交差約分，積は u128 と上限つき（Neon B2 の溢れの指摘はこれで受ける），`horizon` だけ切り上げ．規範の式は一本（brief，CH-15，R-K，test で同じ）．ZOH のとき Manifest の `window_ticks` は 0（Neon 推し），`horizon` から引く値も 0．Manifest の `window_ticks` の表し方（有理数の文字列か，root tick の切り上げの整数か）は owner の問い Q3 に含める．
3. `Medium::declare_receive`：採る（両者）．ただし Astra M5 の条件：宣言できる期間と cache を確定する条件（arm の前の照会で 0 を cache しない，遅い宣言，stream なし），join で受信の grid を渡す形を推す．既存の fake は共通の helper で明示的に legacy ZOH．
4. CH-15：採る（両者）．

## 指摘ごと
| 指摘 | 処分 |
|---|---|
| Astra B2＝Neon M5 前半（CH-9 の VERIFIED が強すぎる．`end_open_segment` の拒否の道） | 採る．正常な予約列で拒否の道に届かないことを示すか，届くなら不変条件を守る形を書く．VERIFIED の文を直す |
| Astra B2 後半＝Neon M3（CH-9 の test の配置が整列と両立しない，`s2_m3` がない，同 rate の前段は Full） | 採る．異 rate と分数周期で時刻を具体化し，全 due を踏み，各 `radiated` の label instant `< V` を記録して assert |
| Astra M2（保持の test が早すぎる解放を見逃す） | 採る．pin の双子（`MT/mock_channel/segments.rs`）で，次の窓だけが要る marker と tune/gain の変更 |
| Astra M3＝Neon M1（ring と `hear` の矛盾，`windows(rx)`，空き channel） | 採る．`sum` する時点で ring を借りる／`Evaluation` が持って全 `hear` で共有，呼び出し回数の assert を直す，cache は宣言済みかつ grid が `Some` のときだけ |
| Astra M4＝Neon M5 後半（費用と阻止域の数値の誤り，`ρ=1`） | 採る．周波数応答の定義（各入力の Nyquist の中，通過・阻止・遷移），K の上限と最悪の点数（`2h·M`）を S2-0 の表に，S2-2 で実装後の費用を測り直す |
| Astra M5（変更箇所と宣言の lifecycle の不足） | 採る（`i144_l1_*`，design/11 の文，MR-31 の join） |
| Neon M2（`mock_radio.rs:755` の節の数，`mutations.json` の anchor の二重一致と破損） | 採る |
| Astra M6＝Neon M4（mutation と reference の空振り，等価 mutant S2-10） | 採る．S2-10 は外す |
| Neon m1〜m3 | 採る |
| Q1〜Q3 | Q1 は S2-0 の bench の後（`2h·M` の最悪の費用と memory を表に）．Q2 は両者賛成．Q3 は `window_ticks` の表し方を含めて推す答えを書き直す |

## 狭い再確認の処分（orchestrator，2026-12-21）
re-check：`recheck-opus.md`（Opus：PASS with minors，Minor 6），`recheck-neon.md`（Neon：FAIL，Major 2，Minor 3）．前回の Blocking と Major は二人とも直ったと確かめた．Neon の Major 二つは test の組み方の誤り（Opus の m1，m5 と同じ所）．§9 step 3 の再確認は一回まで：残りは brief と test plan に入れ，failing-first の test と sub-step review で閉じる．

| 指摘 | 処分 |
|---|---|
| Neon M1＝Opus m5（`ch_12_s2_a_marker…`：素通しの条件，assert の block が一つずれ，cold ring の双子が MT で作れない） | 採る．素通しを外す遅延（例 2 500 ns）か Δf≠0，「読む直前の block の release の直後に残り，読む block の release の後に消える」，cold ring は MT で作れる具体の機構（Opus：同じ端の二つ目の coupling，Neon：窓 2 の極小の前段）を一つ選んで書く |
| Neon M2＝Opus m1（`s2_n1` が溢れない） | 採る．`T_c ≠ 1` の grid で Opus の再計算の配置（Hann，ρ=1，`W_u=2`，`r=½`，開始端．部分和 1.0607·v）か Neon の配置（`W_u ≥ 8`）に固定し，前提の assert（各項は有限，ZOH の双子は有限） |
| Opus m2（「届かない」は INFERRED） | 採る |
| Opus m3＝Neon m2（ring の後退：要求区間だけを読む） | 採る |
| Opus m4（窓の端の f64 と exact の食い違い：clamp） | 採る |
| Opus m6（`asked` と ring） | 採る |
| Neon m1（空窓），m3（記述の細部） | 採る |

## owner の決定（2026-12-21）
- Q2 核（帯域制限の補間フィルタ）：**常に使い，切り替えの設定項目は作らない**（推す答えどおり）．
- Q3 Manifest：**新しい節 `ezsdr.radio.mock.windows`，path ごとに一行 `{coupling, tx, tx_channel, rx_channel, window_ticks, kernel}`，`window_ticks` は約分した分数の文字列（ZOH は "0/1"），`kernel` は full/shrunk/zoh，最初の受信で一度**（推す答えどおり．MR-27 の節は 10 → 11）．
- MR-45 の新しい文 `MR-45: sim.channel.couplings[<i>] (<tx> -> <rx>) gave a band-limited sum that is not finite at <at> (CH-15)`：この文で失敗させる（推す答えどおり）．

## S2-0（2026-12-21）
- Neon の review：PASS with minors．m1（test plan §2.1 の offset の阻止域は `|ν+Δ| ≥ 0.6ρ` かつ `|ν| ≤ 0.4`）は test plan を直す（orchestrator）．m2（費用の式は `min(K, max(1,M))·rad`，Δ=0 では回転を括り出せる）は Q1 の数字に入れた．m3（表の本文の Hann の行）と m4（Probe の差は radiate 一回でない）は注記．
- **owner の決定 Q1（2026-12-21）：h = 16，窓は Blackman，点の上限 K_max は置かない，RF 前段のない path も ring を使う**（推す答えどおり）．費用（模擬 1 秒あたり）：同じ rate で周波数のずれ ~3 s，間引き 10 で 7〜26 s，x3xx の既定 1〜8 s，間引き 2040 で窓が完全なとき 2〜9 分．KL-19 に書く．回転の括り出し（Δ=0）は S2-1 で素直な形を先に作り，速くするのは任意（bit を変えないこと）．

## S2-1 の sub-step review（2026-12-21）
- Opus：PASS with minors（Minor 9）．Neon：FAIL（Major 1＝Opus Minor 1：rx の join の前の照会で ZOH を cache する．Minor 4）．全部採る．
- **orchestrator の決定**：公開の Rust の型 `Kernel` は `Interpolation`（`Full`，`Shrunk`，`Zoh`）に改名（AGENTS §3：「Kernel」は Core tier だけ）．Manifest の鍵 `kernel` と値は owner の Q3 なので変えない．
- anchor のために本番の code を曲げない（Opus 7）：`out` を素直に渡し，C-06/C-60 の `old` を付け直す．
- `<at>` を `num/den`（例 `2500/1`）で出す件は着地で owner に見せる．
- S2-1 の直しの Neon 再確認：PASS with minors（Minor 2，文だけ）．orchestrator が直した：CH-15 の *Test:* から test でない helper 16 個を消す，CH-12 に「窓がまだ分からない path は 0，計算できなければ `Unknown`」と `s2_r3_…receiver_joined…` を足す，`window_of` の doc に未 join の受信を足す．
- owner（2026-12-21）：実測で最悪の費用が「模擬 1 秒に約 16 分」（送信 200 MS/s で窓が最大．Q1 で見せた 2〜9 分を直した）に変わっても，点の上限は置かない（推す答えどおり）．FFT は効かない（間引きで掛け算は送信 1 sample に約 32 回，1 点の手間が重い）．速くする段（係数の表，回転の漸化式）は S2 の着地の後に別の小さな段で．KL-19 は「送信の rate と遅延」で書く．

## S2-2 の sub-step review（2026-12-21）
- Opus：FAIL（Major 3，Minor 8．code の欠陥はない）．Neon：FAIL（Blocking 1，Major 2，Minor 3）．全部採る（M3 の費用の前提は owner に戻して決まった：上限なし）．
- **素通しの費用（Opus m2 から orchestrator が追加）**：同じ rate・同じ周波数・整数の遅延の x3xx（いちばん多い形）が hold の 0.15 µs から 1.26 µs／受信 sample に約 8 倍遅くなった（bit は同じ）．素通し（`band.aligned`）は窓の点を集めず一点だけ読む．bit は同じまま（s2_d1 と既存の golden），費用を測り直して hold と並ぶことを確かめる．
- test：`ch_09_s2_a_front_end_reads_only_settled_lo`（LO 200／10 MS/s／同じ rate で zoh／shrunk 4500／full の三行と stepping 順の入れ替え）と `ch_12_s2_a_front_end_at_its_full_window`（pin の双子と bit 同一，retire が起きたこと）を必ず．`ch_09_s2_a_window_at_the_budget_in_either_order` と `ch_12_s2_a_marker_the_next_window_reads_is_kept` も test plan どおり書く（Neon B1）．design/09 の *Test:* に足す．
- s2_x3：`eprintln!` を消し，`stop_max == 0.0` を assert，M=10 の x3xx shrunk の減衰も測る．s2_x5：`Provider::stop(Orderly)` の case．s2_x6：再開後の sample を `ref_received_kernel` と比べ，RF 前段の case．s2_x1：S2-1 の出力の bit の pin（できれば）．
- KL-17：核の数字は「ripple 0.01 dB 以下（約 0.003），stop 60 dB 以上（試験），細かい格子の最悪は約 69 dB」．shrunk の具体（x3xx 10→1 MS/s で stop 約 15〜19 dB，ripple 約 1〜1.7 dB，2040 倍では filter なし）と `delay_ns` で full にできること，予算の式に RF 前段の min（KL-63 (8)）への参照．
- KL-19：費用は「送信の rate と遅延」で書く（窓が最大なら受信の rate によらず模擬 1 秒に約 32 × 送信の rate 点）．素通し・同じ rate で周波数をずらした核（33 点）・10 MS/s→1 MS/s の shrunk（91 点）を実測で書き分ける．最悪（送信 200 MS/s，窓が最大）は約 16 分で INFERRED．memory の行は同じ rate で 16 sample（128 B），shrunk で 45（360 B）．
- KL-63 (7) を決定として書き直し，Status の INFERRED から 7 を外す（O-26）．
- MR-45 の「Mock では届かない」に INFERRED．design/09 の Changes の行の MR-35 を消し，表の順を直す．`debug_assert!(false)` は channel mode に限る（任意，採る）．i144_s7 の閾値と comment を受信 sample で（48 に）．
- 直しの再確認：素通しの code の変更があるので Opus＋Neon．
- S2-2 の直しの後：phase3 の M56／M60／M62（filter が空で mock_channel を丸ごと流し 180 s の timeout に近い）は orchestrator が filter を `mr_31`／`mr_17`／`mr_32` にした．三行とも sim で殺せた（3/3）．だから既存の test を時間のために削る理由はない：S2 で遅くならなかった test を削った分は戻す（再確認で判断）．

## S2-2 の直しの再確認（2026-12-21）
- Opus：FAIL（M1 本体，M2／M3 test，Minor 7）．Neon：FAIL（B1＝Opus M1，Major 2，Minor 2）．mutation 1412/1412．全部採る．
- **本体（両者）**：素通しの近道が，RF 前段の値が非有限で周波数が受信と同じ n≠q の tone を訪れず，CH-14 の MR-45 の latch が遅れるか起きない．`Ring` で非有限の値の tone を別に数え（Opus は NaN の key，Neon は `non_finite` の数．どちらでも），`only_on` を偽にする．test：s2_p2 の形で n≠q に NaN の値の on-frequency tone，最初の評価が `…gave a non-finite tone…` で失敗．`on` の数が 0 の項目は `swap_remove`（S2-32 を付け直す）．`edges` の整数の近道が溢れたら一般の loop に戻る．ring を使い回す増分を値で見る `s2_p3`（off-frequency の tone が aligned の窓に出入り，R-K と比べる）．
- **§2.3 の test（両者）**：`ch_09_s2_*` は受信の publish の tick に burst と Stop を合わせて同じ round で競わせる．`ch_09_s2_a_window_at_the_budget_in_either_order` は一つ目を `wave(800)` にし `rejected == []` と TIME_ERROR 0，二つ目だけが覆う範囲で音，plan の (b) 3 MS/s と (c) Probe で label `< V`．`ch_12_s2_a_marker…` は marker を 3 995（end 3 996）へ，cold ring（二つ目の受信 channel を途中で `start_rx`）と timeline の fold．`ch_12_s2_a_front_end…` は素通しを外し（Δf ≠ 0 か delay 500 ns），最古の label が `W_p+W_fe+e_c` と合うこと．
- **削った既存の test**：`c_retention` は 100 seeds と閾値 50 に戻す．`s1a_b4` は 60 seeds と閾値 15/15/30/30/5 に戻す（step 32 のまま）．s4a の D=2 と 40→17 ms は削ったまま，D=1 は戻すか s2_x6 に 16 000 ns の case．replay の `QUIET`：一本ずつ S2-1 と今の時間を測り，送受の rate が違って S2 で遅くなったものだけ channel なしにし，ほかは戻す．`QUIET` は thread_local を戻さない漏れがあるので，使うなら rig の引数で渡す．mock_channel の全体の時間は filter を付けたので 180 s に縛られない．
- Minor：s2_x3 の後半の doc と KL-17 の Evidence に S2-0 の表，帯域のすぐ外の阻止を測る case（できれば）．s2_x6 に RF 前段の case．s2_x1 は S2-1 の出力の sha を golden に（LO の位相が seed で決まるなら）．KL-19 の 0.15 s → 0.26 s，「near the hold's」→「1.7 × the hold's」．KL-17 の 2 040 倍の理由は「核が受信の一周期よりずっと短い」に．
- 直しの再確認：本体の変更があるので Opus＋Neon．

## S2-2 の二度目の直しの再確認（2026-12-21）
- Opus：FAIL（本体は問題なし，test F1〜F3）．Neon：FAIL（本体 PASS，test M1・M2，Minor 2）．mutation 1413/1413．
- **2-FAIL の上限（AGENTS §9）**：二度目は test だけの FAIL．三度目は**レビュアーの具体の直しどおり**に入れ，名指しの mutant を当てて名指しの assert で落ちることを見せ，Neon 一人の再確認．また FAIL なら owner へ．
  - F1／Neon M1（`ch_09_s2_a_window_at_the_budget_in_either_order`）：push を一回目の `ordered(v)` の前へ，二回目を消す，a の TIME_ERROR 0 を assert，doc を直す．S2-06 で `first == second` が落ちること．
  - F2／Neon M1（`ch_09_s2_a_front_end_reads_only_settled_lo`）：V を b の publish round（3 999 001），予約してから一度だけ `ordered(V)`．S2-06 で落ちること．
  - F3／Neon M2（`ch_12_s2_a_marker…`）：Opus 案（delay 2 900，marker 3 993..3 995 と 9 993..9 995，y も 2 900）か Neon 案（delay 3 500，1 sample の marker 3 994）．S2-34 で `kept` か y と X の bit 比較が落ちること．
  - Neon M2（`ch_12_s2_a_front_end…`）：burst の終わりを `2000·i − 60` にし `unpinned != pinned` で S2-34 が落ちること．
  - s2_x6 に RF 前段（`hears: [0, 4]`）の case（両者が本当の隙間と認めた）．`ch_09_s2_a_window…` に 3 MS/s の case を一つ（安い）．

## S2-2 の三度目の Neon 再確認（2026-12-21）：FAIL → owner へ（2-FAIL の上限）
- 本体 PASS．三本（ch_09 二本，ch_12 marker）と s2_x6 の RF 前段の case は妥当．FAIL は `ch_12_s2_a_front_end_at_its_full_window` の一文字：`radio.tx.c1.frequency_hz` をずらしたが放射は `tx.c0` なので素通しのまま．実装者の「Blackman の端の重みが 1 code 未満」は誤り．
- orchestrator が使い捨ての copy で確かめた：`c1` → `c0` にすると mutant なしで通り，S2-34 を当て segment 数と horizon の assert を外すと `:1385`（`Y hears the same with or without the pin`）で落ちる．
- Minor：m1（timeline の早期の fold を見ていない），m2（s2_x6 の repeat と `delayed_rig` の doc の budget の数字）．
- **owner の決定（2026-12-21）**：推す案どおり閉じる．orchestrator が `c1` → `c0` と `delayed_rig` の doc の budget（+ 500 ns，45 500）を直した．m1（timeline の早期の fold）と s2_x6 の repeat（retire を見ない）は残す隙間として受け入れ，段の終わりのレビューで見る．

## S2 の段の終わりのコードレビュー（2026-12-21．Astra high：Major 4，Minor 3．Neon：PASS with minors，Minor 4．全体の mutation は走行中）
- **Astra M1（採る，文）**：CH-9 (2) と下の段落は `D_rx > 0` で成り立たない．(2) を「receiver は受信 label の瞬間 `L = a + D_rx·T_r < now` の field だけを評価する（MR-14）」にし，`s_n ≤ x + W_p ≤ a − D_p + B_p` から label `s_n − D_c·T_c < now` を導き直す．「every radiated value … belongs to an instant before now」の文も label の瞬間で言い直す．code は変えない（Mock は MR-14 で満たす）．
- **Astra M2（採る，文）**：CH-4 の `t_n` を `origin + n·period + D_p`（hold では n = m）にし，最後の bit 同一の文を「無重みの寄与」に限る．
- **Astra M3（採る，文で．orchestrator の決定）**：`windows` の行は最初の受信の評価で書き，その評価が MR-45 で失敗しても残す（その窓で評価したので）．MR-27 にそう書き，初回の失敗で行が残ることを test で固定する．行を成功した publish まで遅らせる案は退ける（失敗した Run の原因を調べる手がかりが消える）．着地で owner に見せる．
- **Astra M4（採る，本体）**：RF 前段のない CH-15 の失敗（外部の Transmitter で到達）で `user_code_failed` が立たず，Stop の `advance` が同じ block を評価し直して `other?` で `stop_at` を飛ばす（`lib.rs:1017-1020`，`3649-3665` を orchestrator が読んで確かめた）．field の Err で印を立てる．Mock の受信＋`Max` の外部 Transmitter の test（失敗の後に評価し直さない，Stop が segment を終え，`Floor::Never` を release，文の全文）を直す前に落ちることを見せる．行を足す．
- **Astra m1＝Neon m1（採る）**：周期が違う path では `Ring::count` を飛ばす（`only_on` は aligned のときしか使わない）．test：周期の違う path で毎点違う周波数を返しても `on` が空のまま．
- **Astra m2＋Neon m3（採る，文）**：KL-17 の阻止量は入力 `|ν| ≤ 0.4` と出力 `≥ 0.6ρ` の条件つき，「plan 36 table.md」の参照は「S2-0 の表（解析，Mock の test ではない）」に．KL-19 は「32 × max(送信, 受信の rate)」．KL-63 の ring 4.5 MiB は tone の数に比例する見積もりと書く．冒頭の near real time に hold／素通しの条件．
- **Astra m3（採る，test）**：`level_shrunk` は 530 sample を要求し，pass の絶対振幅を `HALF` と比べる．
- **Neon m2（採る，test）**：`s2_k0_edges_by_hand` に `d ≠ 0` の ±1e-15 の 2 件．
- **Neon m4（採る，文）**：design/11 の冒頭 Not in scope から band-limited interpolation を消し，CH-15 の Test に s2_m8，s2_p3，s2_p4 を足す．
- 再確認：M4 が本体（lifecycle）なので Opus＋Neon．

## 段の終わりの直しの再確認（2026-12-21．Opus：FAIL〈文と test だけ，本体 M4・m1 は PASS〉．Neon：FAIL〈同じ所＋s2_x8〉）
- 本体は二人とも PASS．FAIL は処分どおりにできていない文と test（一度目の FAIL，test と文だけなので mech に数えない）．次の再確認は Neon 単独（試行の体制）．
- 直すもの（二人の具体の直しどおり）：
  - design/11：72 行の式を `t_n = origin(G_c) + n · period(G_c) + D_p`（hold では n = m）に．71 行に入れた「for the unweighted terms …」を戻し，74 行の「the term is bit-for-bit `A_p · v`」を重みのない寄与に限る．105 行を label の瞬間で言い直す．97 行の `D_rx` は grid を宣言しない receiver では 0 と一言．
  - design/09：196 行の末尾「publishes no receive block」→「evaluates no receive block」．MR-45 の段落の途中の `*Test:*` を末尾の Test 行へ．
  - KL-17：`table.md` を消し「S2-0 の表（解析，Mock の test ではない）」，ν/ρ の条件に「ρ ≤ 1 で（同じ rate と間引き）」．KL-19：「by the faster rate and the delay」．KL-19/63：「1 tone で約 56 B（3.5 MiB），tone ごとに 24 B 増える」．
  - test：`s2_x8` は ext の horizon を Stop の前に `From(_)`，後に `Never`．segment の終わり（`ended_at` か `rx_stops_applied == 1`）．文は `at 2500/1 (CH-15)` まで `assert_eq!`．`s2_k0_edges_by_hand` の新しい 2 件を分母 10^15 に．`channel.rs:1630` のコメント（1 MS/s を 2 MS/s で読む）．
- 着地で owner に見せる：front end のない CH-15 の失敗の後の Action も「MR-44: a stage or front end failed earlier in this Run …」で拒否される（外部の Transmitter でしか届かない）．

## gate（2026-12-22）：PASS（test 5869，UHD 1617，Python 298 × 2，mutation 6388/6389，残りは既知の G09）．着地は owner の文の確認待ち．
- 着地の前（2026-12-22）：KL-17／19／63 の文，`windows` の行を失敗した最初の受信でも残すこと，MR-45 の `<at>` の分数，RF 前段のない失敗の後も STAGE_FAILED の文で拒否すること：owner ok．
