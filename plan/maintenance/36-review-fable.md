# step 0 adversarial review — シミュレーションの劣化モデル（36-sim-impairments.md v1 ＋ owner の決定 Q0–Q7）

reviewer：Fable 5.2（`claude-fable-5-2`）．read-only．根拠は `main` `b18171e0`．`NN:<line>` は `design/NN-*.md`，「draft」は同じ folder の `36-sim-impairments.md`．
印：VERIFIED（読んだ・計算した）／INFERRED．build も test も走らせていない．

## 0. draft を読む前に書いた失敗の筋（code と spec から）

1. 先読みが要る段（帯域制限の補間，小数遅延，対称 FIR）は CH-9 (2)「受信は `now` より前だけ読む」とぶつかる．既定 profile の coupling は遅延 0（`crates/ezsdr-server/src/catalogue.rs:324`）．
2. 送信側の状態つきの段は，rate と遅延の違う二つの受信が stepping の順に依る順で `radiated` を呼ぶので，「呼ばれた順に進む状態」を持てない（CH-9，CH-11）．sample index の関数でなければならない．
3. 回転を入れると ZOH（C3）の像と折り返しが聞こえるようになる．C4 が回転を退けた理由そのもの（`11:105`）．
4. SampleClock の比をずらすと KC-15 の `L`（分子の最小公倍数）と RM-25 の格子が動く．実機では sample clock と装置時刻（root）は同じ発振器なので，「root に対してずれた SampleClock」は実機にない関係．
5. loopback は送受が同じ基準：CFO は 0，位相雑音の相関分は消える．測った profile は二台の link より「きれい」になる（V§13 の向き）．
6. 表の「範囲外」は周波数・gain（segment ごとに一定）と振幅（sample ごと）で意味が違う．
7. 利用者 crate の決定性は `po_11` の grep の外．

draft は 2 を「送信は予約時に一度／時間の過程は瞬間の純関数」で正しく避けている（draft §6.1，§7）．1，3，4，5 は下の所見になった．

## 1. Blocking

### B1　Q7 の「周波数をずらす段」は，draft の送信側の段の規則では書けない（決定の前提が食い違う）　VERIFIED（draft 内の矛盾）

- 列：外部 RF board の LO ずれを Q7 のとおり `tx` の段の列に「周波数をずらす段」として書く → 送信の段は「予約時に burst 全体へ一度」「時刻に依らないものに限る（repeat は一周期を保存するため）」（draft §6.1）→ `e^{j2πΔf·t}` は時刻に依る．repeat の一周期に焼くと周期の継ぎ目で位相が跳び，burst ごとの `begin` で位相が 0 に戻る．
- もう一つの害：門と回転は `Radiated.frequency_hz` で決まる（draft §6.2）．段でずらした分は門が知らないので，ずれが `rate_rx/2` を越えても「聞こえる」ままになり，折り返す．
- 直し方（最小）：段にしない．channel ごとの数 `lo_offset_hz`（か ppm）を `sim.devices.<f>.tx/rx.<c>` に置き，実の周波数 `f·(1+ρ)+Δ` に足すだけ．回転と門は Medium がすでに持つ．受信側も同じ数で済む．**owner に戻す点**（Q7 の後半の形）．

### B2　「折り返しの Ceiling は S1b 直後の resampler で消す」は，まだ設計がない（Q1 の条件）　VERIFIED（規則）＋INFERRED（解）

- draft の path stage の規則は「先読み `f ≤ D_p`」（§6.2，§14 CH-9）．既定 profile と examples の大半は `delay_ns` 0（`catalogue.rs:324`，`python/examples/env/sweep.json`）．対称な帯域制限 filter は半分の長さの先読みが要るので，この規則のままでは既定の loopback で resampler を **prepare で拒否する**ことになる（draft §8 の `fractional_delay`「遅延が先読み以上のときだけ」と同じ）．既定で動かない anti-alias は Ceiling を消さない．
- rate が違うとさらに悪い：受信が遅いとき filter の長さは受信 sample で数えるので，送信 sample では `rate_tx/rate_rx` 倍（2 MS/s → 400 kS/s，半長 8 なら送信 40 sample）．
- 出口の候補（INFERRED．どれも未検証）：(i) 先読みの予算に装置の送信 path delay（宣言 45，実測 35〜44．KL-16）を入れる．`radiated` は `j = k(a) − n_tx` を読む（`crates/ezsdr-mock-radio/src/channel.rs:228`）ので，`j+1…j+n_tx` は自分の瞬間が `a` 以前で，Stop の cut が「stop sample」（sample の index．MR-25 `09:182`）なら確定済み．実機の 45 sample も DUC/DDC の群遅延なので物理にも合う．ただし 35 < 40 の組が残る．(ii) 受信の publish を先読みの分だけ遅らせる（MR-14 が変わる．block の出る時刻は envelope 側）．(iii) 足りない組は ZOH のまま＋stats に数える．
- 求めること：resampler の段を始める前に，この一点（先読みの出どころ，遅延 0，rate 比，burst の端，CH-12 の `retire` が読む `path_delay_samples` への足し方）だけの短い step 0 を足す．S1a〜S1c はこれを待たずに進めてよい．
- 併せて：resampler が入った後の門は `|Δf| < rate_rx/2` ではなく「帯域が重なる」`|Δf| < (rate_tx + rate_rx)/2` になるはず．Q1 の決定文は S1b の一時の形だと書いておく（M2 参照）．

## 2. Major

### M1　Q5／S5：「Kernel はすでに受ける」は registry だけ正しい．T0 と 0.5 Hz の主張は成り立たない場合がある

- VERIFIED：`declare_sample_clock(stream, root, root_ticks_per_tick: Rational)` は比をそのまま受け，rate と照らさない（`crates/ezsdr-kernel/src/time/domain.rs:427`）．`nominal_rate` は root ÷ 比（同 `:498-511`）．TM-3 の上限 2^31 に `N = 2·10^9` は収まる．ここまでは draft どおり．
- VERIFIED（計算）：**「T0 の遅れは最大 2 s」は偽になりうる**．KC-15 の `L` は「主 root の上の全 stream の比の分子（既約）の最小公倍数」（`06:251`）．ずれていない x3xx の stream の比は `root·n/200e6 = 5n`（`crates/ezsdr-mock-radio/src/lib.rs:1940`）．decimation `n` が 2 と 5 以外の素因数を持つと `L = lcm(2·10^9/g, 5n)` は 2·10^9 を割らない：`n = 3` で 6 s，`n = 499` で約 998 s．`n` にどの値が通るかは未確認（INFERRED）．
- VERIFIED（規則）：遅れは T0 だけではない．RM-25 は「全 SampleClock の origin は比の分子の倍数」「後の受信 segment は実効の瞬間以降の最初の格子点から」（`07:291`）．分子 2·10^9 なら **`start_rx` のたびに最大 2 s 待つ**（sweep，有限の `radio.rx.samples`）．draft の逃げ「MockRadio の中の格子は名目の比のまま（INFERRED）」をとると，一つの装置の送信と受信の格子が sample の瞬間を共有しなくなり（origin の差が `N/m` の倍数でない），restart ごとに loopback の遅延が ±1 sample 揺れる．実機では送受は同じ clock で揃う．どちらも実機にない挙動．
- VERIFIED（計算）：刻み 0.5 Hz（= R/N）は 1 MS/s で 0.5 ppm，400 kS/s で 1.25 ppm．LO は ρ を正確に使い（§11.1），sample clock は丸めた ρ を使うので，**同じ `reference_ppm` から CFO と SCO の比が合わない**（ρ = 0.3 ppm，400 kS/s → SCO は 0 か 1.25 ppm）．「一つの発振器が両方を決める」（Q7 の理由）を使う受信機（CFO から SCO を引く OFDM）がシミュレーションでだけ外れる．直すなら LO にも丸めた ρ を使う．
- VERIFIED：名目の rate を使う所が残る．`decimation` を比から整数で出す `lib.rs:1738`，Python の `n / float(self._rx.sample_rate)`（`python/ezsdr/session.py:746`），PrepareReport（draft「名目のまま」）．時刻で並べた連続の burst（`start2 = start1 + N/fs`）は実機ではつながり，ずれた比では `N·ρ` sample の重なりか隙間になる（`TxPlan::admit` は前の segment を新しい start で切る．`channel.rs:104`）．
- 設計への異議（INFERRED，前提に触れる）：実機の root は装置時刻で，sample clock はそれに正確に従う．ずれは root と root の間（TM-5，TM-14 の drift）にある．「共有の root に対してずれた SampleClock」は一 root に収めるための近似で，上の副作用はその近似から出る．draft が (b) を退けた理由（SB-16・KC-16・KC-29・MA-29）は正しい．
- 判断：TM-13a の一文と test は害がない（挙動は変わらない）．ただし (1)「締められうる」という懸念は，Kernel が Vocabulary の `sample_rate_hz` を読めない（SB-26，OV-21 `03:279`）ので元々起きにくい．(2) **凍結前に本当に確かめるべきは TM-13a の文ではなく KC-15 の `L`**（Kernel の規則）と RM-25 がずれた比でどう振る舞うか．S5 が「ずれた clock を `L` に数えない」を要るなら，それは凍結後にできない Kernel の変更．一文を足すなら，S5 の紙の上の通し（KC-15，RM-25，KC-16，TM-21，SC-23a，client）を半日で済ませてからにする．「Kernel を変えずに後で SCO を足せる唯一の道」は今は未証明．

### M2　S1b の門 `|Δf| < rate_rx/2` は「実機より静か」な場合を作る　VERIFIED（式）

- 列：二台，どちらも 1 MS/s．B が `f + 600 kHz` で 1 MHz 幅の信号を送る．A の受信帯域 `[f − 500k, f + 500k]` と B の帯域 `[f + 100k, f + 1.1M]` は 400 kHz 重なる．実機：干渉が聞こえる．S1b：`600k ≥ 500k` で無音．draft は折り返し（うるさい側）だけを Ceiling に挙げ，この「静かな側」を挙げていない．draft 自身が「模擬のほうがきれいな不一致は重く読む」（§13）と書く向き．
- 逆側：受信 2 MS/s，送信 400 kS/s だと ZOH の像（±400k，±800k，約 −13 dB〜）が帯域の中に見える（C3 `11:104`）．今は同調時だけの話だが，回転が入ると「ずらして聞く」script（spectrum sensing）が偽の carrier を見る．
- 求めること：KL-17 の書き直しに両方を書く．門は S1b から `(rate_tx + rate_rx)/2` にしてもよい（ZOH のままでも「重なるなら聞こえる」の向きは実機に近い）．INFERRED：どちらが害が小さいかは owner の用途次第．

### M3　測った profile は二台の link より「きれい」になる．分けられるものを分けていない　INFERRED（物理）＋VERIFIED（draft）

- 位相雑音：一台の loopback では送受の LO が同じ基準から作られ，PLL の帯域の中の雑音は相関して消える．draft §12 は「loop の位相雑音 → rx `phase_noise`（送受の和）」とするが，測れるのは和ではなく**相関分が消えた残り**．その profile を二台の模擬に使うと位相雑音が実機より小さい．KL に「loopback の位相雑音は下限」と書くか，二台の bench を M2 に入れる．
- IQ 不平衡：draft は「送受の和しか見えない」とするが，送信 LO 漏れに使う手（受信を Δ ずらして tune．§12）で IQ も分かれる（送信の像は送信 LO の反対側，受信の像は受信 LO の反対側）．UHD の `uhd_cal_tx_iq_balance` も受信 LO をずらして測る（INFERRED：source 未読）．分けないと，CFO のある二台の link で像の出る場所が実機と違う．M1 の「受信側に置く」Ceiling は M2 で外せる．
- 受信 DC：X300 の受信 frontend は DC の自動補正が既定で有効のはず（INFERRED：UHD `rx_frontend_core_3000`．draft も未確認と書く）．有効なら実機の DC は「一定の offset」ではなく DC 近くの notch（高域通過）で，`dc_offset` の点では表せず，DC 近くの狭帯域信号が実機でだけ削れる．Ez-SDR の UHD Provider は補正に触れていない（`crates/ezsdr-radio-uhd/src` に `dc_offset`／`iq_balance` の呼び出しなし．VERIFIED）．M1 の前に UHD の source で確かめる（memory の hardware-brief pre-check）．
- UHD の校正 file：既定では file が無く何も当たらない（INFERRED）．`measured.uhd_cal` を bool でなく「どの file が当たったか」にする．
- PA の測定：30 dB は「壊さない」ための下限で，「受信を線形に保つ」には足りない場合がある（UBX は最大出力付近で受信側が先に圧縮しうる．INFERRED）．受信の圧縮が `pa_table` に混ざる．draft は INFERRED で認めている．M2 の brief で，gain ごとに減衰を変えて曲線が動かないことを確かめる手順を必須にする．外部 PA の鎖（Q6）は 30 dB の規則の外なので，送信前の owner 確認の文に鎖ごとの減衰量を入れる．

### M4　「一つの stage を三か所に」は実際には三つの仕組み　VERIFIED（draft）

- device stage（`Stage`．同じ長さの in-place，因果的，送信は時刻に依らない），path stage（別の trait `PathStage`．形は未定），組み込みだけの時間過程（送信の位相雑音，回転，`shift`）．利用者の Rust model が書けるのは最初の一つと，S2 で形が決まる二つ目だけ．
- 害は小さいが，Q0 の了解（「三か所に同じ stage」）と違うので owner に一行で伝える．また `Stage` は長さを変えられないので resampler は stage ではない（B2 の部品は Medium の中の特別な部品になる）．WASM の ABI も二つ要る．
- FIR の段：in-place で尾を捨てるので，対称 63 tap なら burst が 31 sample 遅れ，末尾 31 sample が欠ける．`tx_delay_samples`（測った loop 遅延）と二重に数えないよう，「段の群遅延は利用者のもの」と spec に書く．

### M5　Q3 の計数は，このままでは常に鳴る　VERIFIED（draft）＋INFERRED

- 「測った点ちょうど以外で動いた回数」：(a) `pa_table` の振幅軸は連続なので毎 sample「点の外」．周波数と gain の軸だけと書く．(b) coercion 後の周波数は f64 で点と一致しにくい（例 1e9 と 999 999 999.98）．完全一致で数えると常に増え，誰も見なくなる．
- 直し方：数を二つに分ける．`impairment_interpolated`（間．害が小さい）と `impairment_outside`（端の外で保持．外挿に当たる）．危ないのは後者だけ．`nearest` の「外も一番近い点」は実質は端の保持なので，「外挿なし」と言うなら後者に数える．
- gain の間を `linear` で引くとき，行の格子が違う二つの `rows` の補間の定義が要る（同じ `in_dbfs` の格子を validate で求めるのが最小）．

### M6　`sim.devices` は fragment（radio）で引くが，この repository の「device」は radio の中の一台　VERIFIED

- KL-16「the devices of one MockRadio share one clock」，KL-50「the devices of one radio」，MR-34 の `<device>`．二台の X310 を束ねた radio は serial が二つあり，`measured.serial` 一つでは書けない．KL-50（装置間の時刻差）を後で足す場所も「radio の下の device ごと」になる．
- 利用者に見える schema の名前なので今決める：`sim.radios`（fragment で引く）にし，後で中に `devices: [...]` を足せる形が素直．**owner の判断**．

## 3. Minor

- **S1a は測ってから**（over-design の疑い）：「数倍」は INFERRED（draft §10）．risky 600 行の前に，`field` の lock と `Vec` の確保（`crates/ezsdr-sim/src/channel.rs:369-383`）を外すだけの差を 20 行の bench で測る．B2 の部品が block の読み出しを要るなら，そのとき一緒に入れる．
- 受信の評価順は channel が外，sample が内（`lib.rs:818-821`）．雑音は `(rx, c)` ごとの stream なので block 化で bit は保てる（INFERRED：draft の主張に同意）．
- path の乱数名 `"sim.path/<k>/<i>"` は coupling の番号で引くので，coupling を一つ挿すと後ろの path の fading が全部変わる．`tx/tx_ch/rx/rx_ch/同端内の順` で引く．
- 送信の段を f64 の `Iq` で burst 全体に流すと，大きな waveform で一時 memory が 4 倍（`decode_waveform` は 2 GiB の一時確保を避けている．`channel.rs:270`）．「分け方に依らない」義務があるので chunk で流すと書くだけでよい．
- 利用者 stage の `hash`：profile に `sha256:…` を手で写す手間に対し，守るものは作者の label（NX-3 と同じ Ceiling）．Q0 で決まっているので蒸し返さないが，server が `--list-stages` で id と hash を出す一行を S2 に入れると UX の問い 1 に答えられる．
- `run_process` の今の署名は `(program, args, implementations, fail_stop)`（`crates/ezsdr-server/src/process.rs:45`）．draft の VERIFIED どおり．引数を足すと既存の埋め込み server が壊れるが凍結前なので可．
- Δf = 0 のときは回転の掛け算を通さない分岐にすると，既存 test の bit を保つ議論が要らない（draft Q2 の INFERRED が消える）．
- sum of sinusoids の位相雑音は線 spectrum で，長い平均では雑音に見えない．研究用の最初の形としては可．KL に一行．
- 1 MiB の表が Manifest に逐語で入る（SB-27）．Run を多数回す sweep で Manifest が太る．file 参照（Q4 の後半）を早める理由になる．

## 4. 問われた点への短い答え

| 問い | 答え |
|---|---|
| CH-9 の確定 | 送信（予約時に一度）と受信（過去だけ）は保てる（INFERRED：規則どおりなら）．保てないのは先読みのある path の部品（B2） |
| CH-12 の床 | 振り返り `b` を `retire` の `read`（`channel.rs:150`）と `fold` に足す必要．draft は S3 で扱うと書く．B2 の部品でも同じ |
| CH-11 と stepping の順 | 送信の時間過程を純関数にしたので保てる．利用者 stage は作者の義務（`po_11` の外）．`check` の道具で足りる |
| rate の変化 | Run の間一定（RM-21）なので段は見なくてよい．rate の違う送受は B2 |
| burst，`TX_DISCONTINUITY` | `TX_DISCONTINUITY` で `begin` するかは draft も INFERRED．送信は `TxBurst` 一つ＝ waveform 一つ（`lib.rs:2216`）なので「burst ごとに一度」は今の code に合う（VERIFIED） |
| 受信の gap・overflow | `begin` で状態を捨てる．FIR は gap の後に過渡が出る（実機の DDC も同じ向き）．可 |
| gain・LO 位相・飽和との順 | 送信：`D(Q)` → 段 → gain·位相．PA は gain ごとの表を `begin` で選ぶので順は合う．受信：回転 → 位相 → gain → 段 → `Q`．IQ 不平衡が混合の後，飽和が最後なので合う．MR-36 の `tx_clipped` は段の前の値のまま（段の後で 1 を越えても数えない）と書く |
| 回転の符号 | `e^{j2π[(f_s − f_r)t − f_s τ]}` は正しい（VERIFIED：式を追った）．同じ radio・同じ周波数は `f_s − f_r = 0` ちょうど |
| §59 | envelope は動かない（段は sample だけ）．「緩い」は RF の向きで M2 と M3 に出る |
| 利用者 Rust の登録 | NX-3 と同じ形で作れる（`Implementation { id, hash, make }`．`crates/ezsdr-exec-native/src/lib.rs:167-175` VERIFIED）．`ezsdr-sim` は Kernel に依存するので推移的に入る |
| 後を塞ぐか | MIMO 相関：塞がない（coupling の組を足せる）．KL-50：M6 の名前だけ．WASM：M4（ABI 二つ）．`33-radio-generality.md` との照合は**していない** |
| Kernel | S1〜S3 は無し（同意）．S5 は M1 |

## 5. 判定

**条件つきで進めてよい（PASS with conditions）．**
- S1a〜S1c と M1 は，B1（Q7 の形）と M5・M6（schema の名前と計数）を直せば始められる．案 A そのものの前提は崩れていない．
- resampler の段は B2 の短い step 0 の後．
- Q5 の一文は，M1 の紙の上の通しの後に（凍結前に済ませる）．

## 6. owner に決めてほしいこと（一つずつ）

1. **B1**：外部 LO のずれは「段」ではなく channel ごとの数（`lo_offset_hz` か ppm）にする．推す：はい．
2. **B2**：resampler の先読みをどこから出すか（装置の path delay に含める／受信の publish を遅らせる／足りない組は ZOH のまま数える）．推す：最初の案を短い step 0 で確かめる．
3. **M1**：TM-13a の一文の前に S5 の通し（KC-15 の `L`，RM-25）を済ませるか．推す：はい．結果次第で「SCO は凍結後に別の形」も答え．
4. **M2**：S1b の門を `rate_rx/2` のままにするか `(rate_tx + rate_rx)/2` にするか．推す：後者と KL-17 に両側を書く．
5. **M6**：節の名前 `sim.devices` → `sim.radios`．推す：変える．
6. **M5**：計数を「間」と「外」の二つに．推す：はい．
7. **M3**：loopback の位相雑音は下限と KL に書く．IQ の送受分離を M2 に入れる．M1 の前に UHD の DC 自動補正を source で確かめる．推す：三つとも．

## 7. 確かめていないこと

UHD の source（DC 自動補正の既定，校正 file の既定，`uhd_cal_*` の測り方）．Stop の cut が sample の index で決まること（B2 の出口 (i) の前提．MR-25 の文だけ読んだ）．x3xx の Mock が通す decimation の集合．`plan/maintenance/33-radio-generality.md`．draft §2.2 の外部資料．code は読んだだけで走らせていない．
