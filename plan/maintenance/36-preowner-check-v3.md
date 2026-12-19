# owner に出す前の確認（2 回目）— シミュレーションの劣化モデル step 0（v3）

| 欄 | 値 |
|---|---|
| 確認者 | Fable 5.2（`claude-fable-5-2`），2026-12-19．repository は読むだけ（`main` の `bc45ac3c`）．UHD 4.10 は container `ezsdr-v4-dev:uhd4.10` で読んだ |
| 対象 | `36-sim-impairments.md`（v3）の §8，§19 の Q-R1・Q-R2，v3 が owner に上げていない点 |
| 略号 | `M/` = `crates/ezsdr-mock-radio/src/`，`S/` = `crates/ezsdr-sim/src/`，`R/` = `crates/ezsdr-radio/src/`，`NN:<line>` = `design/NN-*.md`，`U/`・`F/` は UHD の `host/lib/usrp/`・`fpga/usrp3/` |
| 結論 | Q-R1 の口（carrier）は成り立つ（前提 8 つはすべて VERIFIED）．直す所は 4 つ．**Q-R2 は推しを変える**：新しい crate を作らず，すでにある `ezsdr-example-server` に入れる．v3 が上げていない点で owner に言うべきものは 4 つ（N1〜N4） |

## 聞く順（推す順）

1. **Q-R1**（口の形．R1-a〜d の直しを入れてから）
2. **Q-R2′**（例の置き場：新しい crate ではなく今の example server．P10 の決定の言い方が変わる）
3. **N1**（段の順：U → C を S1b の直後へ前倒しするか．合計 約 6,350 行・9 landing・risky 4 つも，ここで伝える）
4. **N2**（owner の普通の board〈LFRX〉での `dc_notch` と KL 新 A の書き方）
5. N3，N4 と下の「まとめて伝える」は orchestrator の決定として一度に伝える（覆せる）

## Q-R1．carrier の口 — **成り立つ（変更つき）**

前提の確認（すべて VERIFIED．読んだ行を添える）：

| 前提 | 判定 | 根拠 |
|---|---|---|
| CH-9 で確定した値だけを読む | 成り立つ | `radiated` は `j = ⌊at⌋ − D_tx`（`M/channel.rs:223`）．CH-9(1) は transmitter 全体（全 channel）の規則（`11:92-94`）．IQ の読み `at < V` と同じ `at` で LO を読むので LO の label も `V` 未満．Stop の cut も loss の cut も label ≥ 今 |
| retune は burst の間だけ | 成り立つ | `open_held` が burst の初めの瞬間に timeline を置く（`M/lib.rs:1262-1270`）．note 47 §1「空の送信の stream にだけ変えられ，次の burst から効く」（`plan/phase8/47-…md:18`）．注：条件は **stream ごと**．LO と IQ を一つの stream に入れると ON/OFF は必ず同時になる（一番簡単な使い方） |
| `radiated` の中，同じ lock | 成り立つ | 一つの MockRadio の全送信 channel は一つの `TxShared`（`M/lib.rs:2953-2960`）．medium は自分の lock を持たずに呼ぶ（`S/channel.rs:387-390`）．実装の注意：closure は取った `plan` を使う（`self.plan()` を呼び直すと std の Mutex は deadlock する） |
| 受信は antenna の瞬間 | 成り立つ | `M/lib.rs:822-823`．`a < V − D_rx·T` なので LO の label は確定済み．自己 loopback が今 `field` 経由で自分の plan を読むのと同じ道 |
| coupling のない LO は捨てられる | 成り立つ（規則が要る） | `horizon` は path がなければ `Never`（`S/channel.rs:340-355`），`retire` は `Never` で即 dead，`fold` は `fold_all`（`M/channel.rs:117-161`）．最小を取る規則は，同じ `at` を LO 自身の clock と path delay で引くので正しい．CH-12 は「捨ててよい」なので文は変えなくてよい |
| 既定の coupling が残る | 成り立つ | 既定は radio tx0→rx0 0 dB（`crates/ezsdr-server/src/catalogue.rs:324`）．`profile()` は object の member を `update` する（`python/examples/_common.py:59-63`）ので，`couplings` を書かない env file では残る |
| S2 の予算は送信 channel の最小 | 成り立つ | x3xx の送信 path delay は rate によらず 45 **sample**（`R/x3xx.rs:214`）．時間では rate に反比例する．下の R1-c |
| `field_through` は path の和だけ | 成り立つ | `field` は path の和の後に雑音を一度足す（`S/channel.rs:387-403`）．`Some(1)` で掛け算を飛ばせば今と同じ bit．`None` でも雑音は一度引く（CH-5 の列が変わらない） |

最小か：**ほぼ最小**．もっと小さい形（周波数だけ返す `Option<f64>`．`Emitted.value` と係数なし）も考えたが推さない．受信の「LO が OFF なら雑音だけ」に結局 Medium の口が要り，LO を baseband の tone（tune からずらした tone）で作る使い方の周波数が合わなくなり，節約は掛け算一つ分しかない．

直す所：

- **R1-a（KL 新 E の「書けない」が広すぎる）**：carrier は周波数の移動なので，IQ channel の予約時の段は RF 側の等価な段になる．**IQ mixer の像は IQ channel の `iq_imbalance`，LO 漏れは送信の `dc_offset`（LO が ON の間だけ `f_eff` に出る．carrier の係数が掛かるため），mixer の後の filter と PA は `fir`・`pa_table`・利用者の段で書ける**．逓倍 LO（LFTX は 32 MHz まで：`R/x3xx.rs:295`．実機の mixer が ×N なら）も carrier が `N·f_LO` と位相の N 乗を返せば書ける．LO の強さで変わる変換利得も書ける（`Emitted.value` に振幅がある）．本当に書けないのは：実の IF の DSB のもう一方の側帯，高調波と spur（m·LO ± n·IF），過渡，RF の周波数で引く表，IQ が止まっている間の LO 漏れ（`dc_offset` は burst の中だけ），LO が OFF のときの IF の素通り，送信側の mixer の雑音，USRP と mixer の間の cable の遅延．これらは owner の方針どおり利用者の仕事（または「やらない」）．§8.10 と §19 の聞き返しを直す．
- **R1-b（後から欄を足せる，は今の署名では偽）**：§8.11 は「`since` や瞬間は後で struct に欄を足せば入る」と言うが，`at(&self, own_frequency_hz, tx)` は引数が並びなので，足すと利用者の crate が壊れる．凍結の後の Vocabulary は足すだけ（AGENTS §3．Rust の署名に当てはめるのは INFERRED）．**入力を一つの `#[non_exhaustive]` の struct にする**（`CarrierInput { own_frequency_hz, tx }`）．行数は変わらない．
- **R1-c（LO の rate が IQ の核を縮める）**：予算は時間で測る最小なので，LO を IQ より高い rate で流すと IQ の核が縮む（LO 200 MS/s なら 225 ns で，IQ 1 MS/s では実質 ZOH）．LO は定数の波形でよいので **「LO は IQ と同じ stream か，IQ 以下の rate で流す」** を例と KL 新 E に書く．Manifest の `half_width` に出るので黙ってはいない．
- **R1-d（利用者の code を plan の lock の中で呼ぶ）**：§7.3 の「段は lock の外で呼ぶ」と食い違う．panic は `plan()` が poison を受け流す（`M/channel.rs:208-210`）ので害はないが，無限 loop は Run 全体を止める．brief で「lock の中で呼ぶ（記憶なし，短い関数）」と明記するか，全 channel の `Emitted` を slice に取って lock の外で呼ぶ．orchestrator の決定でよい（推す：今の形のまま明記．channel 数だけの余分な `powf` を避ける）．

Kernel と凍結：**Kernel は変えない，は成り立つ**．`field_through` は足すだけ．ただし「凍結の前に要るものなし」は C だけの話で，S1b の `field` の署名（受信 rate），`Radiated` の欄，CH-4 の門と回転は **足す形ではない**（N4）．

聞き返し：「LO を Python でどう出す？」→ LO の channel に定数の波形の repeat を送り，tune を LO の周波数にする（実機と同じ script）．「別の radio の LO は？」→ 読めない．二台を一つの radio にまとめる（v3 のまま）．「実機と合うか？」→ LFTX/LFRX は v4 で一度も実機に掛けていない（KL-6 `KNOWN_LIMITATIONS.md:73-78`）．口の実機側は未確認（N2 と一緒に伝える）．「受信だけ外部 mixer のときは？」→ 受信 channel にだけ `carrier` を書く．

## Q-R2．例の置き場 — **推しを変える**

- v3 は新しい crate `crates/ezsdr-sim-lab`（server の `main`，`po_11` の一覧に追加，gate の build に追加）を作る．
- VERIFIED：**同じ役の物がすでにある**．`ezsdr-example-server`（`crates/ezsdr-acceptance/src/bin/ezsdr-example-server.rs`，`…/src/example_server.rs:11-13`．squelch と responder を `run_process` に渡す）．gate が build し（`plan/maintenance/tools/gate.py:73`），Python の test が `EZSDR_EXAMPLE_SERVER` で使い，`python/examples/gated_frames.py` がこれで走り，README と `python/ezsdr/session.py:42-43` が名を挙げている．`ezsdr-acceptance` は `po_11` の一覧にもう入っている（`crates/ezsdr-acceptance/tests/governance.rs:195`）．v3 はこれに一度も触れていない．
- **直した推し：`lab.external_mixer`（と P10 の `lab.memory_polynomial`，`lab.phase_noise`）は `ezsdr-acceptance` の module として足し，`example_server` の表に入れる**．新しい crate，二つ目の例の server，gate と `po_11` の変更が要らない．`gated_frames.py` と同じ形で Python の例（模擬だけ，example server が要る）も置けるので，UX の問い 2（Python から何行か，動く例）に答えられる．v3 には carrier の Python の例がない．
- P10 の決定の文（「例の crate に入れる．workspace に入れ gate で build と test」）の中身は満たすが，言い方が変わるので owner に一言要る．
- 入れること自体は成り立つ（口の使い手が repo の中にいる．約 60 行）．「外部の段は模擬しない」との線引きとして，**例であって約束ではなく，像や spur の要望は受けない**と例の先頭に書く．
- 拒否の文（UX の問い 1）：標準の server にない `model` の CH-13 の文は，NX-3 の注（`session.py:42-43`）と同じく「example server か自分の server を `EZSDR_SERVER` に」と直し方を言う．
- 聞き返し：「自分の mixer はどこに書く？」→ 自分の crate で `run_process` を呼ぶ（example server の `main` は 19 行）．

## v3 が上げていない点

- **N1 段の順と規模 — owner に聞く**．合計 約 6,350 行，9 landing，risky 4 つ（S1a，S2，C，S4）．owner の普通の構成（外部 mixer）は 7 番目に来る．VERIFIED：C が要るのは `sim.radios` の reader（S1a）と登録の表（U）だけ．`f_eff` が送受で完全に等しければ今の CH-4 の門でも聞こえるので，S1b も S2 も要らない（S2 の「予算の最小」は S2 か C の後の方へ移すだけ）．**推す：S1a → S1b → U → C → S2 → S3 → M1 → M2 → S4**．owner の普通の構成が 4 番目で使える．退ける：v3 の順（測った装置〈UBX〉の忠実さを先に仕上げる．LF の利用者には後半まで何も届かない）．Q-R2′ を採れば U と C はそれぞれ少し減る（crate，`main`，gate の分）．
- **N2 owner の普通の board での DC — owner に言う**．VERIFIED：X300 は board によらず全受信 channel で DC 補正を on にする（`U/x300/x300_radio_control.cpp:203-212`）．補正は ADC の直後で DDC の前（`F/lib/rfnoc/blocks/rfnoc_block_radio/rx_frontend_gen3.v:34-38,162-175`）．だから LFRX では notch は出力の `−f_tune` にあり，**tune 0（外部の IQ mixer から baseband を受ける，owner の構成でありそうな形）ではちょうど出力の DC を消す**（INFERRED：実機の LF は未確認）．v3 は測る道具が LO のある board にだけ `dc_notch` を書くので，LF の profile は何もしなければ「実機が消す DC を模擬が残す」側になる．推す：実装は足さない（tune に追う notch は約 10 行だが，実機で確かめていない物の模擬になる）．**KL 新 A と新 C に「LFRX/BasicRX で tune 0 なら `dc_notch` を手で書く．tune ≠ 0 では書かない」と書く**．聞き返し：「外部 mixer の loopback で定数の波形は？」→ 実機では約 5 ms で消える．模擬は `dc_notch` を書けば同じ．
- **N3 `fir` に rate の軸がない — 直す（orchestrator）**．`fir` の点は `frequency_hz` だけ（§4.1，§9，§10）．taps は sample 単位なので，1 MS/s で測った 17 taps を 10 MS/s で使うと周波数特性が 10 倍に伸びる．端の落ちは DUC/DDC の filter のもので rate ごとに違うのに，**黙って当たり，数えもしない**（Q3 の決定に反する）．直し：`loop_delay_samples` と同じく rate を鍵にする（`points` に `rate_hz`．合わない rate では素通しにして `impairment_outside` に数える）．測る道具は rate ごとに chirp を測るので data はもうある．
- **N4 凍結との前後 — owner に言う**．この step は handoff の凍結までの順（`handoff.md:33`）にまだ載っていない．S1b と S2 は CH-4 の model，`field` の署名，`Radiated` を変える．凍結の後だと model の変更ごとに `sim` の版が上がる（C2 `11:114`）．U，C，S3，M1，M2，S4 は足すだけ．推す：**S1a〜S1b（できれば S2）は凍結の前，残りは前後どちらでも**．どこに入れるかは owner が決める（N1 と一緒に聞いてよい）．

## まとめて伝える（成り立つ．orchestrator の決定，覆せる）

- **送信側の `fir` に loop 全体を書く**：成り立つ．代償を KL-16 に一行：受信側の周波数特性が PA の前に入る（圧縮の近くの広帯域の信号で順が違う），二台の間では A の受信の形が B の代わりに入る（Q8 と同じ種類），送受の rate が違う Run では受信の分がずれる．
- **KL**：新 A〜E と KL-16／17／19／28 の改訂は，中身は成り立つ．文は landing ごとに owner（v3 のまま）．KL 新 E は R1-a と R1-c で直す．KL 新 C は三つの話（`dc_notch` なし，notch の位置と始まり，送信の段の境）が一つになっているので，landing で分けるかを owner に見せる．KL-17 の「S1b から S2 の間」の文は，N1 の順だと間に U と C が入るので長く残る（受ける）．
- **`po_11` と crate 名**：Q-R2′ で消える．v3 のまま新しい crate にするなら名は owner（`lab` は id の接頭辞にも使う）．
- **既定の coupling**：外部 mixer の profile が `couplings` を書き忘れると LO の channel（tx0）が rx0 に 0 dB で届く．S1b の後は帯域が重なれば聞こえるので踏みやすい．拒否は足さない．例と KL 新 E に書く（v3 のまま）．
- **carrier の失敗（§8.8）**：有限でない出力で plan に印を付け次の step で止める形は成り立つ．Run がその前に終わる場合の扱いを brief で決める．

## 確かめていないこと

code は読んだだけで走らせていない．§12（装置の時計）は 1 回目の確認と v3 の表を信じ，読み直していない．S2 の核の式そのもの（§6.2）と半幅 16．LFTX/LFRX の実機のふるまいすべて（KL-6）：tune 0 の可否，real mode の LO，二枚の LFTX の位相の関係．owner の実際の外部 mixer の形（IQ か DSB か，逓倍の有無）は聞いていない．凍結の後の Vocabulary の Rust の署名の扱い（INFERRED）．行数の見積もり．
