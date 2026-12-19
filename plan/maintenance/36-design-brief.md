# シミュレーションの不完全性と，利用者が入れるモデル — step 0 の design brief（AGENTS §9 step 0）

あなたは設計の起草者（Opus，effort max）．リポジトリ `~/local_work/Ez-SDRv4`（`main`，`b18171e0` 以降）は **読むだけ**．
出力は `~/.cache/ezsdr-fixes/2026-12-19-sim-impair/design.md` だけ（日本語，`plan/phase8c/02-rx-replay.md` と同じ書き方）．build・test・tree の編集・mutation の道具は使わない．外の文献（PA model，位相雑音，fading の標準的な model）は web で読んでよく，URL を書く．主張にはすべて VERIFIED（読んだ，出典つき）か INFERRED を付ける．

## 目的
Ez-SDR v4 の強みは「同じ script を binding だけ替えてシミュレーションと実機で動かせる」こと．ところが今のシミュレーションは伝搬路も装置の不完全性もほとんど模擬していない（KL-16，KL-17，KL-19；spec 11 の Not in scope；Vision §16）．とくに送受の周波数が 1 Hz でもずれると何も聞こえず，同期や CFO 推定のアルゴリズムをシミュレーションで試せない．
owner の要求（2026-12-19）：
- 不完全性を模擬する：送信側（PA の非線形，IQ imbalance，DAC …），伝搬路（CFO，複素の経路利得，遅延の搬送波の位相，小数の遅延，fading，Doppler，multipath …），受信側（位相雑音，IQ imbalance，DC offset，LO の周波数誤差，ADC …），装置ごとのクロックのずれ．
- **利用者が自分のモデルを入れられる**こと．例：送信の前に実機の PA を模擬したモデルに通す．入れる道は二つで十分（owner 決定）：
  1. **組み込みのモデルに自分の値とデータを渡す**（Python で作った表，係数，FIR，タップ列のファイル．hash つきで Manifest に残る，KC-9）．
  2. **Rust で書いて server と一緒に build する**（今の native Executor の component と同じ `impl` の名で登録する形，spec 14 を確かめる）．任意の code，native の速さ．
  WASM（build し直さずに入れる）は凍結の後（Phase 11）．同じ差し込み口に入るようにしておく．Run の最中に Python の関数を呼ぶ形は退けた（遅さ，CH-9 の finality，CH-11 の決定性）．
- どのモデルを通すかは **BindingProfile（environment）** に書き，Spec と script には書かない（intent と binding の分離，§3）．同じ script を実機の binding に替えると模擬を通らない．

## 決まっていること（蒸し返さない）
- AGENTS.md §3 の全部．Kernel は小さく保つ：不完全性のモデルは Kernel に入れない（Simulation Engine，`ezsdr-sim`，MockRadio の側）．Kernel は凍結前；**Kernel を変える必要が本当にあるなら，凍結の前に入れる最小のものとその理由を書く**（とくに装置ごとに drift する root：時間の模型 spec 01，ClockDomain，SampleClock に触れるか．Vision §65 の不変条件「Kernel を作り直さずに足せること」）．
- spec 11 の約束：exact な瞬間（CH-3），finality（CH-9），決定性と seed（CH-11，CH-5），read floors（CH-12），stepping の順に依らないこと．spec 09 の MockRadio の約束（MR-31 の channel mode，MR-34 の LO 位相，MR-36 の飽和，loopback）．Mock は hardware の envelope より緩くならない（§59）— ただし不完全性の模擬は envelope の話とは別の軸なので，その関係を整理する．
- 研究用：釣り合いを保つ．「やらない」「後で」も答え．枠組みを作り込むより最小の差し込み口．

## まず読む
- Vision §16（`design/vision/03-simulation-mock-and-time.md`），§13，§59，§65，§67；`design/08-simulation.md`，`design/09-mock-radio.md`，`design/11-simulation-channel.md`（決定 C3，C4，C6，C9，C10，C11 と Not in scope），`design/01-time-model.md`，`design/14-native-executor.md`（component の ABI と登録），`design/03-spec-and-binding.md`（environment の section）．
- `KNOWN_LIMITATIONS.md` の KL-16〜KL-20．
- code：`crates/ezsdr-sim/src/{lib.rs,channel.rs}`，`crates/ezsdr-mock-radio/src/lib.rs`（channel mode と loopback の sample の作り方，MR-34，MR-36），`crates/ezsdr-sim-engine/src/lib.rs`，`crates/ezsdr-exec-native/src/`（`impl` の登録），`schemas/sim/`．
- `plan/phase3/` の SimulationChannel の記録（12-amendments の VB-3〜VB-8 など）．

## draft が出すもの
1. **利用者に見える契約**：BindingProfile の書き方（最小の例），Python で何行か（`python/examples/` に例を足すか），Rust のモデルの書き方（trait と登録，最小の例），Manifest に残るもの．UX の 3 問（規則 ID を知らない人が次にすることを分かるか，Python で何行か，新しい KL は本当に利用者の限界か）．
2. **2 つ以上の案と退ける理由**，その上で推す 1 案．少なくとも：(a) 送信・伝搬路・受信の三つの差し込み口に同じ一つの段の trait を置く案，(b) 伝搬路（SimulationChannel）だけを広げ，装置側は MockRadio の固定の param にする案，(c) 段を Kernel の component（native Executor）として graph に置く案．
3. **段の trait**：入出力（block か sample か，exact な瞬間との関係），状態と memory，乱数の stream（seed から，CH-11），rate と周波数の変化，送信の burst の境（SOB/EOB，gap）と受信の gap・overflow との関係，multi-channel（MIMO，IQ の相関），CH-9 の finality と CH-12 の read floors を守れるか．
4. **差し込み口の位置**：送信側の段（MockRadio の送信 → medium の間），伝搬路（coupling ごと），受信側の段（medium → MockRadio の受信の間）．loopback mode（channel なし）でも通すか．MockRadio の今の gain，LO 位相，飽和との順番．
5. **組み込みのモデルの最初の一揃え**と，その param・データの形：CFO と LO の周波数誤差，複素の経路利得と遅延の搬送波の位相，小数の遅延（補間の方式），PA（AM/AM・AM/PM の表，memory polynomial），IQ imbalance，DC offset，位相雑音，fading（tap 列のデータ，Rayleigh/Rician の生成）．どれを最初の段に入れ，どれを後にするか．
6. **利用者のデータ**：ファイルの形（npy か json か），大きさの上限，時間方向の補間，Manifest と hash，validate での確かめ．
7. **Rust の利用者モデル**：spec 14 の `impl` の登録と同じ形で作れるか（VERIFIED で），crate の依存（Kernel を引かずに `ezsdr-sim` だけで書けるか），決定性の約束をどう守らせるか（test の道具）．
8. **速さ**：KL-19（1 sample ずつで 1 MS/s がほぼ実時間）．block 単位の計算に移る必要と，その時に CH-9／CH-12 の約束をどう保つか．
9. **既存の約束との照合**（CH，MR，SM，KC，§65）：ぶつかる規則を ID で．spec 11 の `sim` の版（`sim` 1.1.0）と schema `schemas/sim/channel.v1.json` をどう変えるか（凍結前なので版上げはしない）．
10. **後からできなくなること**，**Kernel への影響**（無いなら無いと根拠つきで；drift する root は特に）．
11. **段の分け方**（risky かどうか，1 段 ~1,500 行の目安）と，owner に聞くべき判断を 1 つずつ（推す答えつき）．

長さの目安：`plan/phase8c/02-rx-replay.md` の半分以下．事実には出典，判断には理由．
