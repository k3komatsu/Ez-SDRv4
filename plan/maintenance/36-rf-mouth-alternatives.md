# 外部 RF 段の口 — 構成の比較（step 0，v3 §8 の代わりの案）

| 欄 | 値 |
|---|---|
| 書いた者 | Fable 5.2（`claude-fable-5-2`），2026-12-19．repository は読むだけ（`main` の `bc45ac3c`）．code は走らせていない |
| 対象 | `36-sim-impairments.md`（v3）§8 の carrier，orchestrator の素描，`36-preowner-check-v3.md` |
| 略号 | `M/` = `crates/ezsdr-mock-radio/src/`，`S/` = `crates/ezsdr-sim/src/`，`R/` = `crates/ezsdr-radio/src/`，`NN:<line>` = `design/NN-*.md` |
| 結論（一行） | **案 C：口を MockRadio の中ではなく Medium の節に置く**．radio ごとに一つの，記憶のない `FrontEnd`．送信は「port ごとの成分（値，周波数）の list」を返し，受信は「周波数 f で聞こえる path の和」を引く関数を受け取って値を一つ返す．素描（案 B）の送信側はそのまま採り，受信側と置き場を直した形 |

## 1. 比べた構成

| 案 | 形 | 置き場 |
|---|---|---|
| A | v3 の carrier：channel ごと，`(f_eff, k)` を一つ返す | `TxShared::radiated` の中（plan の lock の下）と `publish_rx`＋`field_through` |
| B | orchestrator の素描：radio の送信関数（全送信 channel → 成分の list），受信 channel ごとに「どの周波数をどの係数で足すか」 | 素描は置き場を言っていない（A と同じ所と読んだ） |
| **C** | **Medium の節**：radio ごとの純関数 `FrontEnd`．送信 `radiate(port, rf, out)`，受信 `receive(channel, own_f, rf, hear) -> Iq`．`rf` は瞬間と同じ radio の全送信 channel，`hear(f)` は f で聞こえる path の和 | `ezsdr-sim` の `Medium`（`field` と `horizon`）．MockRadio は join で渡すだけ |
| D | 記憶のある RF block：radio の RF の出入りを全部持つ streaming の block（`&mut self`，sample の列を順に処理） | Medium と radio の間の節＋出力の cache |
| E | passband の実信号（RF の rate の実数の波形）を共通の中間表現にする | Medium 全体の作り直し |

案 C の形（約 15 行．名は仮）：

```rust
pub struct Tone { pub value: Iq, pub frequency_hz: f64 }            // 今の Radiated と同じ中身
#[non_exhaustive] pub struct Rf<'a> { pub at: RootInstant, pub tx: &'a dyn Fn(u16) -> Option<Tone> }
pub trait FrontEnd: Send + Sync {
    /// port（= 送信 channel の番号）がこの瞬間に放射する成分．既定は素通し（rf.tx(port) を一つ）．
    fn radiate(&self, port: u16, rf: &Rf, out: &mut Vec<Tone>);
    /// 受信 channel の ADC が見る値（雑音の前）．hear(f) は f で聞こえる path の和．既定は hear(own_frequency_hz)．
    fn receive(&self, channel: u16, own_frequency_hz: f64, rf: &Rf, hear: &dyn Fn(f64) -> Iq) -> Iq;
}
```

- 環境の鍵は radio に一つ：`sim.radios.<radio>.frontend = {"model", "hash", …param}`（channel ごとの `carrier` をやめる）．登録は U の表に種類を一つ足す（v3 と同じ）．
- coupling の `tx_channel` は「port」を指す．port の番号は送信 channel の番号と同じ範囲にする（下の P6）．front-end のない radio は今と同じ bit．
- DSB の mixer は `radiate` の中で `out.push(iq·lo @ f_LO+f_IF)`，`out.push(conj(iq)·lo @ f_LO−f_IF)`，漏れは `out.push(leak·lo @ f_LO)` の三行．受信は `hear(f_LO+f)·k + conj(hear(f_LO−f))·k`．

## 2. 何が書けるか

| 利用者が書きたいもの | A | B | C | D | E |
|---|---|---|---|---|---|
| IQ mixer（周波数の移動），逓倍 LO，LO の強さで変わる利得 | ○ | ○ | ○ | ○ | ○ |
| DSB の両側帯（送信） | × | ○ | ○ | ○ | ○ |
| 像の受信（実 IF の受信で反対側が共役で入る） | × | **×**（係数だけでは共役が書けない） | ○ | ○ | ○ |
| LO 漏れ（IQ が止まっている間も） | ×（`dc_offset` は burst の中だけ） | ○ | ○ | ○ | ○ |
| spur（m·LO ± n·IF．記憶のない非線形） | × | ○ | ○ | ○ | ○ |
| channel をまたぐ combiner，乗算 | × | ○（送信）／△（受信） | ○ | ○ | ○ |
| splitter | coupling を二つ書く | 同じ | 同じ | 同じ | 同じ |
| 時刻の関数として変わるふるまい（切替器，掃引） | ×（瞬間を渡さない） | 素描にない | ○（`rf.at` の純関数） | ○ | ○ |
| 状態で変わるもの（mixer の過渡，random walk） | × | × | ×（LO の位相雑音は LO の channel の送信の段で書ける） | ○ | ○ |
| mixer の後の記憶のある filter | IQ の `fir` で等価（SSB だけ） | 成分ごとの係数＋IQ の `fir` | 同じ（側帯ごとに違う帯域内の形は ×） | ○ | ○ |
| 別の radio の LO | ×（CH-8） | × | 今は ×．塞がない（§5） | 同じ | ○ |

## 3. 不変条件との合い方，費用

| 項目 | A | B | C | D | E |
|---|---|---|---|---|---|
| CH-9（確定），MA-30 | ○ | ○ | ○：読むのは `at < V` の確定値だけ．純関数なので step の順に依らない | △：状態があるので決まった格子で順に計算して cache する．遅延評価の論証が新しく要る | 全部やり直し |
| CH-12（保持） | MockRadio の中に新しい規則（§8.6） | 同じ | `Medium::horizon` の中だけ：front-end のある radio の全送信 channel の horizon を「全 port の horizon と自分の受信の floor の最小」にする．`reclaim_tx` は変えない | cache と入力の両方の保持．repeat は今 O(1) の記憶だが，毎 sample 計算になる | — |
| S2 の核の予算 | 送信 channel の最小 | 同じ | 同じ（port c の格子と rate は channel c のもの：INFERRED，S2 の brief で決める） | 共通の格子への resample が要る（channel ごとに rate と origin が違う） | 核は不要になるが rate が GHz |
| 門と回転 | 一つの周波数 | 成分 × 聞く周波数の組ごと | 同じ | 同じ | 不要 |
| lock | 利用者の code を plan の lock の中で呼ぶ（R1-d） | 同じ | **lock なしで呼ぶ**（Medium は自分の lock を放してから送信側を呼ぶ） | 節が自分の lock を持つ | — |
| 測った profile の流れ | 変わらない | 変わらない | 変わらない（段は予約時のまま，front-end はその後） | 段と役が重なる（受信の記憶は段にもうある） | 段も作り直し |
| MockRadio の変更 | 大（`radiated`，`publish_rx`，`reclaim_tx`） | 大 | 小（join で渡す，失敗を step で拾う：約 40 行） | 中 | 全部 |
| 規模（見積もり） | 約 600 行 | 約 700 行 | 約 600 行（`ezsdr-sim` 約 200，登録と鍵 約 100，Mock 約 40，例と test 約 250） | 1,500〜2,500 行 | 数千行＋速さ 10³ 倍以上 |
| risky | はい | はい | はい（保持と確定．操作の列は v3 §18 の C と同じ＋両側帯） | はい（高い） | — |
| Kernel の変更，凍結の前に要るもの | なし，なし | なし，なし | なし，なし（足すだけ） | なし，なし | Simulation Vocabulary の model を全部変える |
| 後で塞ぐもの | 両側帯を足すと trait が壊れる | 共役を足すと受信の型が壊れる | port の数 > channel の数（MR-31 の検査を変えれば入る） | — | — |

## 4. 前提の確認

| # | 前提 | 判定 | 根拠 |
|---|---|---|---|
| P1 | Medium は自分の lock を放してから送信側を呼ぶ．だから Medium の節から同じ radio の複数の channel を引いても lock は入れ子にならない | VERIFIED | `S/channel.rs:370-386` で lock の中で `sources` を集め，`:388-389` で lock の外から `tx.radiated`．`radiated` は呼ぶたびに plan の lock を取って放す（`M/channel.rs:214-215`） |
| P2 | 同じ瞬間 `at < V` に読む別の channel の値も確定している（path delay が channel ごとに違っても） | VERIFIED | `j = ⌊at⌋ − D_tx`（`M/channel.rs:223`）．CH-9(1) は transmitter 全体の規則（`11:92-94`）．2 回目の確認の表と同じ |
| P3 | 受信側の front-end が自分の radio の送信を読める（送信 stream がなくても） | VERIFIED | channel mode の radio は必ず `TxShared` を作って join する（`M/lib.rs:2953-2957`）．Medium は fragment → transmitter の表を持つ（`S/channel.rs:259,382`） |
| P4 | 保持の規則を Medium に置けば `reclaim_tx` は変えなくてよい | VERIFIED | `reclaim_tx` は channel ごとに `medium.horizon` を聞くだけ（`M/lib.rs:2725-2731`）．path のない channel は今 `Never`（`S/channel.rs:340-355`）なので，規則がなければ LO はすぐ捨てられる |
| P5 | 雑音は path の和の後に一度だけ足す．受信の front-end をその間に入れられる | VERIFIED | `S/channel.rs:387-403`．v3 の `field_through` が要らなくなる（`field` の中で呼ぶ） |
| P6 | port = 送信 channel の番号なら coupling の検査は今のまま | VERIFIED | prepare は coupling の `tx_channel` を layout の送信 channel 数で検査する（`M/lib.rs:2911-2912`） |
| P7 | S1b の前（周波数の完全一致の門）でも両側帯が聞こえる | INFERRED | 送受が同じ式（`lo.f ± own`）を同じ値で計算すれば f64 は同じ bit．門は `==`（`S/channel.rs:390`）．test で pin する |
| P8 | 素描（B）の受信「周波数と係数の list」では像の受信が書けない | VERIFIED（式） | 実の mixer では `f_LO − f_IF` の入力は IF で共役になる（`Re{a·e^{j(ω_LO−ω_IF)t}}·cos ω_LO t → ½Re{a*·e^{jω_IF t}}`）．係数の掛け算では共役は出ない |
| P9 | 素描（B）の「radio 全体で成分の list 一つ」では，どの coupling がどの成分を運ぶか決まらない | VERIFIED | path は `(tx, tx_channel)` を指す（`S/channel.rs:243-250`，CH-4 `11:69-79`）．port の番号が要る |
| P10 | v3 の Ceiling「別の radio の LO は読めない（CH-8）」は口を `radiated` の中に置いたための制約 | VERIFIED | CH-8 が禁じるのは「transmitter が medium を呼ぶ」こと（`11:90`）．Medium の節は transmitter の lock の外にいる（P1）．ただし保持に依存の宣言が要る（§5） |
| P11 | Mock は LFTX/LFRX の実 mode（antenna A，B）を信号として表していない | INFERRED | antenna は名の list と既定値だけ（`R/x3xx.rs:312-333`）．Mock は値を stage するだけ（`M/lib.rs:1385-1392`．grep で見た範囲）．実 IF の両側帯は front-end が書く仕事になる |
| P12 | 記憶のある block（D）は共通の格子が要る | VERIFIED | segment ごとに `origin`，`ratio` を持ち，channel の clock は stream ごと（`M/channel.rs:105-108,223`）．repeat は一周期だけを持つ（`:231`） |
| P13 | 実行の途中で panic や無限 loop が起きたとき | 一部 | panic は読んだ radio の step の失敗（KC-30．v3 §8.8 と同じ）．有限でない出力は Medium が最初の一つを覚え，その radio が次の step で名を言って止める（新しい約 40 行）．無限 loop は守れない（lock を持たないので v3 よりは害が小さい） |

確かめていないこと：行数は見積もり．S2 の核と複数成分の組み合わせ（port の格子）は紙の上だけ．owner の外部 mixer の実物（IQ か実か，逓倍の有無）．LFTX/LFRX は実機で未確認（KL-6）．

## 5. 推す形と理由

**案 C**．理由：

1. **一般さ**：送信は「値と周波数の list」，受信は「聞いた値からの計算」なので，記憶のない RF 段（両側帯，像，漏れ，spur，combiner，乗算，逓倍）はすべて利用者が書ける．Ez-SDR が RF の式を足す理由が残らない（owner の「きりがない」に合う）．
2. **小ささ**：規模は v3 の C と同じ約 600 行．`field_through`，`publish_rx` の変更，MockRadio の保持の規則が消え，その分が Medium（418 行の crate）に入る．3,582 行の `M/lib.rs` はほぼ触らない．
3. **安全**：利用者の code を lock なしで呼ぶ（2 回目の確認の R1-d が消える）．確定の論証は v3 と同じ一文（`at < V` の値だけを読む純関数）．
4. **後へ開いている**：入力は `#[non_exhaustive]` の struct（R1-b）．別の radio の送信を読む口は欄を一つ足し，依存の宣言で horizon を下げれば入る．記憶のある block（D）は同じ差し込み口の二つ目の種類として後で足せる．

退けた案：

- **A（v3 の carrier）**：一つの周波数しか返せず，owner の指摘どおり特殊．両側帯を足す時に trait が壊れる．
- **B（素描のまま）**：送信側は正しい．受信の「周波数と係数」は共役が書けず（P8），成分と coupling の対応がなく（P9），置き場が MockRadio の中だと A の lock と保持の問題が残る．C は B の直し．
- **D（記憶のある block）**：共通の格子，cache，止まっている間の状態，repeat の毎 sample 計算が要り，規模は 3 倍前後．得るのは過渡と RF 側の filter の形だけで，後者の大半は「成分ごとの係数＋IQ の `fir`」で書ける．要望が出てから．
- **E（passband）**：1 GHz の root tick では GHz の搬送波を表せず，速さも合わない．

## 6. owner に聞くこと，聞き返されそうなこと

owner が決めること：

1. **Q-R1 を案 C に置き換えるか**（利用者に見える Rust の trait と，環境の鍵 `sim.radios.<radio>.frontend`．名も）．推す：はい．
2. **例**（Q-R2′ の続き）：example server に入れる例を「DSB＋LO 漏れの mixer」にするか「IQ mixer」にするか．owner の実物に合わせる．推す：実物を聞いてから一つだけ．
3. **KL 新 E の中身が変わる**：書けないのは「状態と記憶（過渡，側帯ごとに違う帯域内の形），別の radio の LO，port の数 > channel の数」になる．

聞き返されそうなこと：

- 「自分の mixer は IQ か実か，と聞くのはなぜ？」→ 口は変わらない．例と KL の文だけが変わる．
- 「mixer の後の filter は？」→ 側帯ごとの減衰は成分の係数，帯域内の形は IQ の channel の `fir` か利用者の段．側帯ごとに違う形は書けない（D が要る）．
- 「IQ を止めている間の LO 漏れは？」→ 書ける（v3 では書けなかった）．
- 「LO の位相雑音は？」→ LO の channel の送信の段（`lab.phase_noise`）に書けば，front-end が読む LO の値に入る．repeat の周期で繰り返す（v3 と同じ Ceiling）．
- 「別の USRP の LO は？」→ 今は二台を一つの radio にまとめる（v3 と同じ）．後で足せる形にしてある．
- 「実機へは同じ script か？」→ 同じ．front-end は `sim.radios` の中だけで，LO の channel には定数の波形の repeat を送る．
- 「速さは？」→ 読む sample ごとに，front-end が引く channel の数だけ `radiated` を呼ぶ（lock を取り直す分，A より少し遅い．測っていない）．
- 「段の順は？」→ 2 回目の確認の N1 のまま（S1a → S1b → U → C → …）．C は S1b の前でも動く（P7）．

orchestrator が決めてよいこと（覆せる）：port = 送信 channel の番号．入力に瞬間を渡し乱数は渡さない．保持は Medium の中で保つ側に倒す．S1b が門と回転の loop を「成分の list」で書いておく（C が後で model を変えずに済む）．
