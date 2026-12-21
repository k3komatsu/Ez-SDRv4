I'm Opus 5.5. Here is the analysis. I am the same model as the Opus reviewer and the orchestrator I'm assessing, so please read Opus's numbers with that in mind. I didn't edit the repo or write any files.

# レビュー体制の実績分析（RX-1, S1a, S1b, U, C, untimed-K, S2, RX-2 と step 0 の三件）

**出所と限界**：判定と重大度は主に dispositions.md の節見出しから取り、grep で判定を拾ったのは見出しに判定がない所だけ。
- plan と実装の dispositions が同じ file に入っている所は一度だけ数えた（s1a は `impl-dispositions.md`、c・untimed-k・s2・s1b は前半が plan 分）。
- `neon.md` と `neon-full.md` は一件として数えた。
- 費用（token、quota）は数えていない。
- まだ無いもの：rx2 の 2d の再確認、S2 の step-end の再確認。
- `rx2/recheck2-2c-opus.md` は file が無く、判定は dispositions の記述だけ。
- Minor の件数は概数。raw の review は spot-check だけ。

## 1. reviewer ごとの集計

| reviewer | 件数（段の内訳） | 判定 | Blocking＋Major（主な所） | 退けた／一部退けた（下限） | 後で誤りと分かった主張（下限） |
|---|---|---|---|---|---|
| Opus | 45：sub-step 23、fix 再確認 14、plan 再確認 7、step 0 の再確認 1 | FAIL 19／PASS with minors 26／PASS 0 | sub-step で FAIL 9 回 | 1（C-4 m12：Opus 自身が C-3 で VERIFIED とした事実と矛盾） | 3：rx2-2c、C-3 再確認 m5、S1a plan 再確認 R2 |
| Neon | 約 95：sub-step 26（うち単独 3）、fix 再確認 38、step-end 7、plan 7、plan 再確認 7、step 0 約 10 | sub-step FAIL 14／PWM 12。再確認 FAIL 8／PWM 19／PASS 11。step-end FAIL 3／PWM 4。plan 7 件すべて FAIL。plan 再確認 FAIL 5／PWM 2 | step-end の Major 計 6（rx1 2、s1a 3、s1b 1） | 約 12：rxreplay の M4・零の領域・m3、untimed の M1・B1・M6(a)・SigMF、RX-1 plan の D24、S1a plan の 3 件、rx1 E11、C の step-end m3、S2 plan B2 の方向 | 3：rx2-2b、rxreplay M4、rx1 E11 |
| Astra | 20：step-end 7、plan 7、step 0 5、RX-0 brief の確認 1 | 確認以外の 19 件すべて FAIL | step-end の Major 計 18（rx1 3、s1a 4、s1b 3、u 1、c 1、K 2、s2 4） | 約 8：S1a plan の M7a・m8b、S1b plan の M2（D7）、S1b step-end の m3、rxreplay 再確認の block_len、sim-impair の B3 候補と minor 2、K plan の 2 件は一部 | 2：S1b step-end M1 の反例の数値、D7（code が否定） |
| Fable | 10：step 0 の review 3、pre-owner check・案の検討 7 | rxreplay FAIL、sim-impair 条件つき PASS、untimed FAIL（狭い） | rxreplay B2・M7、sim-impair B2・M6 | 4：DropNewest、tail の順、untimed M1(a)、W の検査の形（O-16 に替えた） | 1：DropNewest（HD-5 と食い違う） |

- **採用率**：どの reviewer も 9 割以上が採用された（VERIFIED）。plan の例：S1a 27 行中 23 採用・2 一部・2 退ける、S1b 23 行中 20／2／1、K 18 行中 14／4／0。
- 採用されたことは正しさの証明ではない。orchestrator が code で照らした行が大半。
- 「誤りと分かった」は下限。区別して数えた：
  - Fable の表の wrong や REFUTED は Fable が draft に下した判定で、Fable 自身の誤りではない。
  - orchestrator の誤り（C-3 の K2 の処分、rx2-2d の規則 o≤f<c）と、実装者の誤り（S2-2 の c1/c0、S1b-2 の空振りの直し）は reviewer の誤りに入れていない。

## 2. 一人だけが見つけた重要な指摘

| # | 段 | reviewer | 中身（一行） | 見つけた stage | 抜けた前の stage |
|---|---|---|---|---|---|
| 1 | rx2-2c | Neon B1 | `advance` の候補の順のせいで、A の読み出しが B の segment の code と組になる（本体の lifecycle） | sub-step | plan（Astra＋Neon）。同じ段の Opus は「列は単調なので invariant は成り立つ」と書き、code で否定された |
| 2 | rx1-1b | Neon | 新しい guard のせいで、stream でない `start_rx` が UR-26 に届かなくなった（P1290 と J141 が死んだ。本体の後退） | sub-step | 同じ段の Opus は文の形だけを指摘 |
| 3 | S1a | Astra M2〜M4 | `unwrap_or` が TimeOverflow を捨てる。Stop の中の panic で後始末が飛ぶ。`nearest` が範囲外で端を返さない | step-end | S1a-1〜3（Opus＋Neon） |
| 4 | S2 | Astra M4 | RF 前段のない CH-15 の失敗で印が立たず、Stop が同じ block を評価し直して `stop_at` を飛ばす。S1a C1 と同じ仕組み | step-end | S2-1、S2-2 と再確認 3 回 |
| 5 | untimed-K | Astra M1 | 外側の record（`StreamWire`・`PortWire`）が JSON 配列を受ける。plan は内側の `ClockEstimate` だけ直した | step-end | K1、K2 |
| 6 | C | Astra M1（Neon は Minor） | RF 前段の有限の巨大値で和が非有限になり、黙って 0 になる（failure-collapsed-into-value）。owner が決めた | step-end | C-1〜C-4 |
| 7 | S1b | Astra M1 | 有理数の grid で i128 が溢れる。ただし Astra の反例は約分なしでも溢れず、行が生き残った | step-end | S1b-1・S1b-2（Opus＋Neon）、S1b-3（Neon） |
| 8 | rx2-2d | Opus M2 | `rx_runs` と `faulted_rx_stream` の begin の枝が二つの rate で誤る（本体） | sub-step | 2c |
| 9 | sim-impair 再確認 | Astra B3 | owner の決定 Q8（capability も適用値）は作れない。owner に戻した（Q-V5-1） | step 0 の再確認 | v1 の review と Fable の pre-owner check |
| 10 | sim-impair v1 | Neon N-B-4 | 外部 PA の鎖に 30 dB では足りない（安全）。`measure_device.py` を examples に置くと v58_10 が落ちる | step 0 | ― |
| 11 | rxreplay v1 | Astra B6 | `Radio#slot:0` 固定では front end 1 に誤って配線する（FPGA の yaml で VERIFIED） | step 0 | ― |
| 12 | untimed、sim-impair | Fable pre-owner | draft の前提の誤りを owner の前に止めた。untimed で 15 中 4 件（P7、P8、P9、P13）、sim-impair で P1（「実機ではずれない」は誤り） | pre-owner | ― |

- 傾向（VERIFIED）：本体の欠陥が sub-step を抜けて step-end で見つかったのは 7 段中 6 段。見つけたのはどれも Astra だった（rx1 の E6・E7 も Astra）。

## 3. 重なりと冗長さ（VERIFIED、数は小さい）

- **sub-step（Opus と Neon がそろった 23 回）**：
  - 二人とも FAIL：8 回。
  - Neon だけ FAIL：4 回（rx1-1b、rx1-1d、S2-1、rx2-2b）。
  - Opus だけ FAIL：1 回（C-2）。中身は compile しない mutation の行で、遠隔の mutation 実行も同じものを捕まえた。
  - 一人だけの本体の指摘は両方にある。Neon：rx1-1b、rx2-2c、C-2 m1。Opus：rx2-2d M2、U-1 m1、S2-2 の素通しの 8 倍の費用（Opus の minor から）。
  - 結論：sub-step ではどちらも冗長ではない。
- **fix 再確認（Opus と Neon がそろった 14 回）**：
  - Neon が持たない Major を Opus が出した回は 0。
  - Neon だけの指摘：S1b の cr 再確認 M1（本体）、C-3 再確認 M2（Opus の「逸脱として受ける」を根拠つきで覆した）、S1b 再確認 2 の m1。
  - 結論：再確認の Opus は冗長。
- **plan 再確認（7 回）**：Opus の FAIL 2 回、Neon の FAIL 5 回。Neon だけの Major は S1a R4、S1b E1・E2、C M1・M2。Opus だけの Major は 0。同じ指摘を Opus が Minor、Neon が Major とすることが多い（S2、S1b）。
- **step-end（Astra と Neon、7 回）**：
  - 同じ Major：rx1 E5、s1a C1 の 2 件。
  - Astra だけの本体の Major：9 件。Neon だけの本体の Major：1 件（rx1 E8）。
  - Astra が FAIL の 4 段で、Neon は PASS with minors（u、c、K、s2）。
  - Neon の残りの Major は文（S1b の `<landing date>`）や行・test の欠け。
  - 結論：step-end で冗長なのは Neon の側。
- **plan review（Astra medium＋Neon）**：重なるのは約 3 分の 1 の行。残りはどちらにも一人だけの Blocking や Major がある（例：RX-1 の Astra B1 と MR-20、K の Neon M1 と行の長さ、C の Neon B1 と `hear` の k>W）。冗長ではない。

## 4. fix の繰り返し

| 段 | 再確認の回数 | うち FAIL | 中身 |
|---|---|---|---|
| rx1 | 5 | 0 | ― |
| s1a | 4 | 1 | cr 後：`nearest` の片側の溢れ（本体の minor）と等価な行 |
| s1b | 6 | 1 | cr 後：本体（約分と checked）。Neon の再確認が Sonnet の空振りの直しも捕まえた |
| u | 5 | 1 | compile しない行だけ |
| c | 6 | 1 | test だけ。C-3 で 2-FAIL の上限に当たり、三回目は Neon 単独で PASS |
| untimed-K | 3 | 1 | 文だけ（Opus FAIL、Neon は同じ所を Minor） |
| s2 | 4（step-end の分はまだ） | 3 | S2-2：本体 → test → test（上限）→ 一文字の bug で FAIL → owner |
| rx2 | 5（2d の分はまだ） | 1 | 2c：同じ mech の本体で 2 回目の FAIL。上限で責任を分け、一回で閉じた |

- **上限に当たったのは 3 回**：
  - C-3：test だけ。決まった手順で閉じた。
  - rx2-2c：本体。設計を分けて閉じ、規則が効いた例。
  - S2-2：test だけ。3 回目も FAIL して owner へ。
- **繰り返しを増やした原因（INFERRED。行は VERIFIED）**：
  - 実装者が処分どおりにしなかった：C-3 の行 29 本の抜け、S1b-2 の空振り、S2 の c1/c0 と「Blackman の端の重みは 1 code 未満」という誤った報告、rx2-2c の作れない T29b。
  - orchestrator の前提の誤り：C-3 の K2、rx2-2d の o≤f<c。
  - 本当に新しい bug：rx2-2c の stop の道、S2-2 の非有限の tone、S1b の約分。
  - reviewer が要求を広げた：C-3 の R3、S2-2 の再確認ごとに増えた test の要求。
  - 中では、実装者と orchestrator が原因の回が多い。

## 5. reviewer 自身の失敗の型（例）

- **走らせずに主張した**：
  - Opus rx2-2c：時刻の単調さを loop の順と取り違えた。
  - Neon rx2-2b：「RX2-3 の anchor 破損」。`rules.py` は 0 件だった。
  - Astra S1b：溢れの反例の数値。約分なしでも溢れなかった。
- **重大度がそろわない**：
  - Neon は文の placeholder を Major にして step-end を FAIL にした（S1b）。
  - 逆に Neon は C の非有限の和を Minor にした。
  - Opus は S2-1 の ZOH の cache を Minor にした（Neon は Major）。
- **範囲の外、または過大**：
  - Astra S1a M7a：sub-step は push しないことを見落とした。
  - Neon untimed M1：coordinator の code を変える案。
  - Neon RX-1 m1：clamp の案で、Provider の bug を隠す。
  - Neon の SigMF の指摘。
- **自分と矛盾した**：Opus C-4 m12 が、自分の C-3 での確かめに反した。
- **後の stage で見つかったもの**：上の §2 の 3〜7。同じ仕組みの「失敗の印」が S1a の plan、S1a の step-end、S2 の step-end と三度出ている（`failure-collapsed-into-value` に近い）。
- **Fable**：対案は退けられることがあった（DropNewest、MA-20 の読み替え）。一方で前提の確認は当たりが多く、読んでいない所を自分で申告していた（P2-b、P2-c）。

## 6. 推奨（先頭が一番の推奨）

1. **step-end は Astra high を残し、Neon を外すか任意にする。**
   - 根拠（VERIFIED）：7 段中 6 段で、sub-step を抜けた本体の欠陥を Astra だけが見つけた（9 件）。Neon だけの本体の Major は 1 件で、Astra が FAIL の 4 段で Neon は PASS with minors。
   - 判断（INFERRED）：Gemini の quota は再確認に回すほうが得。
2. **fix 再確認は、lifecycle の直しでも Neon 単独＋orchestrator の code 読みにする。**
   - 根拠（VERIFIED、n=14）：Opus と Neon がそろった再確認で、Opus だけの Major は 0、Neon だけの指摘は 3。rx2-2c の lifecycle の穴も二人とも同じものを見た。
   - 費用が減る分は INFERRED。
3. **plan 再確認も Neon 単独にする。**
   - 根拠（VERIFIED、n=7）：Opus だけの Major は 0、Neon だけの Major は 5。
4. **sub-step は Opus＋Neon のまま残す。**
   - 根拠（VERIFIED）：どちらにも一人だけの本体の指摘がある（Neon：rx1-1b、rx2-2c。Opus：rx2-2d M2）。
   - Opus が一人で FAIL にした唯一の回（C-2）は mutation 実行も捕まえる種類だったので、mechanical な段の Opus を省く余地はある（INFERRED）。
5. **繰り返しを減らす手は、reviewer より上流にある（INFERRED）。**
   - 一回目の直しから、実装者に「名指した mutant で名指した assert が落ちる」ことを示させる。今は三回目だけの規則。
   - orchestrator が出す新しい規則の前提（C-3 の K2、rx2-2d）は、出す前に spec の行で照らす。
   - Fable の pre-owner check は前提の誤りを owner の前に止めているので残す（VERIFIED）。

見ていないもの：費用と token、rx2-2d と S2 の step-end の再確認（まだない）、2026-12-18 より前の step。ほとんどの raw review は読んでおらず、dispositions に頼った。
リスク：どの比べも数が少ない（n=7〜23）ので、推奨 2〜4 は数段 試してから決めるのがよい。

**owner の決定（2026-12-21）**：推奨 1（段の終わりは Astra だけ，Neon は任意）と 2（直しの再確認は Neon だけ，lifecycle などは orchestrator が直した code を読む）を試す．数段の後に見直す．
