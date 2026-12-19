**保存について**：読み取り専用環境で指定先 `astra.md` への書き込み承認が `approval request failed` で拒否され、ファイルを作成できませんでした。以下にレビュー全文を残します。リポジトリの変更・ビルド・テスト実行はしていません。

# Simulation impairments と user model — step 0 adversarial review

- Reviewer：Astra / GPT-6 Codex
- 対象：`main b18171e0`、`36-sim-impairments.md` v1 と末尾の owner 決定 Q0–Q7
- 判定：**FAIL — Blocking 4 件、Major 9 件、Minor 3 件**
- 費用は caller が報告。
- VERIFIED は規則・実装・一次資料で確認した事実。INFERRED は設計からの帰結・反例・修正案。実測と実行による確認はしていない。
- 以下 `S/` = `crates/ezsdr-sim/src/`、`M/` = `crates/ezsdr-mock-radio/src/`、`K/` = `crates/ezsdr-kernel/src/`。`NN:行` は `design/NN-*.md`、`D:行` は草案。

**推奨**：案 A を維持する。S1a は独立して進められる。S1b の直後に入れる resampler の因果性、S5 の clock、実測遅延と RM-23 の関係、repeat の memory 契約を先に決める。Q5 の一文は有益だが、それで SCO が凍結後に実現できるとの結論はまだ出せない。

## 1. 草案本文を読む前に記録した反例

以下は INFERRED。草案の解決済みの点も含む。

1. TX 1 本を直接波・遅延波で同じ RX へ、さらに別 rate の RX へ渡す。同じ TX sample が再読・逆順に読まれる。呼出し毎に進む PA・乱数・統計では放射結果が受信者数で変わる（`S/channel.rs:369–404`、`M/channel.rs:223–240`）。
2. 最終確定 sample の補間に次点を使うと同じ round の Stop と競合する。過去 tap は現行 horizon で捨てられる。repeat の継ぎ目と新 burst の境界を同じ reset で扱えない（`11:92–106`、`M/channel.rs:114–161`、`02:254–260`）。
3. RX overflow で計算を飛ばす場合と、計算後に link が捨てる場合で、同じ長さの欠落後にも FIR・位相・雑音の状態は異なり得る。RX の DC を足すだけでも開始時の厳密なゼロが壊れる（`M/lib.rs:812–835`、KL-18）。
4. 1 GHz root、1 MS/s に +1 ppm を入れると比は `10^9/1000001`。登録できても lattice は 1 s。短い lead での同期失敗を隠す恐れがある（`K/time/domain.rs:440–456`、`K/coordinator/pipeline.rs:756–777`、`07:291`）。
5. loopback の複素比は送信・治具・受信の積。同じ応答を両端へ割り振ると二重になる。共通基準の差から絶対 ppm は分からない。外部 LO の移動を gate 後に置けば、本来受かる信号も消える。
6. 同一 id/hash の実装が process 内の乱数を再利用すれば同一 Manifest からの再生がずれる。AdmissionCheck の名前照合だけでは対象が radio とも限らない（`14:91`、`S/channel.rs:102–109`、KL-20）。

草案は TX の予約時処理、時間過程の純関数化、head の最後のゼロ化、loopback の識別限界でこの一部に答えている。

## 2. Blocking

### B1 — Q5 の根拠。登録できる比と Run が成立する比は異なる

**VERIFIED** `declare_sample_clock` は Provider の比を受ける。`declare` は比の項の上限と Root を検査し、`register_sample_clock` は `root_rate / ratio` を `nominal_rate` として記録する。Vocabulary の `sample_rate_hz` と比較するコードはこの経路にない（`K/time/domain.rs:427–456,473–508`）。

一方、現行 TM-13a は effective post-coercion rate、PrepareReport の rate、Provider の effective rate を三度要求する（`01:160`）。MR-7 は比を `R·N/200000000` と明記する（`09:110`）。TM-10 の nominal rate は比から一意に決まる（`01:151`）。Q5 の例外はこの三箇所に矛盾なく掛かる必要がある。

**最小列 A（INFERRED、算術は確定）**：1 GHz root、1 MS/s、−0.5 ppm。比 `2000000000/1999999` は登録できる。これを decimation 2 の component に通すと出力比は既約の `4000000000/1999999`。分子が `2^31` を超え、最初の出力 clock 宣言が `LimitExceeded` になる。

TM-3 は Derived すべてに適用、TM-13f は出力比を入力比×decimation とする（`01:135,168`、`K/time/domain.rs:436–456`、`crates/ezsdr-acceptance/src/stream_clock.rs:223–233`）。

**最小列 B**：同じ skewed TX clock で `SpecTime.offset_ticks=1`。SB-16 は非整数 root tick を切り上げ、SC-23a はその時刻をさらに次の TX sample に進める。指定 sample 1 が sample 2 に着く。`+0.5 ppm` の場合も `999.9995… ns → 1000 ns → index 2`。現行の整数比 X3xx simulation では見えない。

根拠 `03:189`、`02:250`、`K/coordinator/pipeline.rs:818–834`、`K/stream/burst.rs:32–43`。Python `next_at` にも同じ root 切り上げがある（`python/ezsdr/session.py:683–694`）。

**要求**：Q5 の例外は採る。ただし凍結前に、実際の Provider + coordinator + Manifest + decimator + scheduled TX の紙上適用と反例を残す。登録だけの test で「Kernel 変更不要」を確定しない。出力 clock の上限、sample-index 指定の意味に変更が必要なら今が判断点。

### B2 — 「T0 最大 2 s、0.5 Hz 刻み」の成立条件が欠ける

**VERIFIED** KC-15 の `L` は、T0 決定時の全 stream の既約分子の LCM。port clock は含まない。上限超過は arm 失敗（`06:251–253`、`K/coordinator/pipeline.rs:756–777`）。

`N=2·10^9`、比 `N/m` なら 1 GHz root に限り rate は `m/2 Hz`。0.5 Hz は正しい。最近傍丸めなら最大誤差は 0.25 Hz。全 stream の既約分子が N の約数なら追加の丸め待ちは **2 s 未満**。

**最小列（INFERRED）**：一台が `2000000000/1999999`、別の nominal X3xx が D=12、比 60。`LCM(2000000000,60)=6000000000`。`now=0`、既定 lead 2 s で T0=6 s、丸め待ち 4 s。D=12 は有効（`crates/ezsdr-radio/src/x3xx.rs:20,30–49`）。すべてを N/m に丸めれば nominal 16⅔ MS/s まで意図せず変える。

さらに単一の skewed clock でも `lead=1 ms` が 2 s に切り上がり、X3xx の同期前 start が nominal Run では拒否、skewed Run では受理になる (`M/lib.rs:3012–3023,3058–3069`、`x3xx.rs:440`)。実際の target が異なるため直ちに §59 違反とは言えないが、同じ script の試験条件が変わる。

**別の障害**：RM-25 の再開も分子の lattice。`stop → start_rx` が最大ほぼ 2 s 待つ (`crates/ezsdr-radio/src/timeline.rs:584–606`)。名目 lattice を使う D:287 は RM-25 と整合しない。`rx_head` も比から D を整数除算で逆算するため +0.5 ppm の D=200 が 199、head は 24 から 2 samples に変わる（`M/lib.rs:1736–1739`、`x3xx.rs:122–127`）。

**要求**：比は `R/[rate_nom·(1+ρ)]`。nominal D は保存し、実時刻の比と区別する。全 rate、restart、後段 decimation、複数 radio を含む許容集合を決める。D:286–287 の一般保証は撤回する。独立丸めで同じ radio 内の 2:1 の rate 関係が崩れる点も調べる。

### B3 — Q1 の前倒し resampler に CH-9 を満たす設計がない

**VERIFIED** `radiated` は任意時刻の ZOH 値と周波数しか返さない。送信 grid・有効範囲・境界は返さない (`S/channel.rs:216–240`)。既定 loopback の伝搬遅延は 0 (`crates/ezsdr-server/src/catalogue.rs:322–325`)。受信は `a < now` の時点で確定しなければならない（`09:133`、`11:92–101`）。

**最小列（INFERRED）**：D=0、送受異 rate、最後の RX sample が TX sample j と j+1 の間。対称 FIR の右側に j+1 が必要。j+1 は round `now` で Stop が切り得る。RX を先に step すると将来の予約を読み、TX を先に step するとその sample はない。

D:201 の `f≤D` は単一段なら十分条件になるが、0-delay のまま将来 tap を持つ補間は入らない。二段が各々 `f≤D` でも合成先読みは和になり得る。D:259 の prepare 拒否は Q1 の既定 loopback を解決しない。

**要求**：既定は因果的な有限 filter とし、群遅延を明示して実測遅延予算に含める。無断で timestamp を動かさない。未来 tap を許すなら全段合成の実際の最終入力時刻が必ず `< now` であることを示す。TX grid と有効区間を取る内部契約を決める。

CH-12 には全段合成の最古入力時刻を渡す。`From` の下限、`Unknown`、`Never`、丸め、overflow、Stop の瞬間、faulted round、自己 loopback、二受信者の順序交換を pin する。過去入力に異なる carrier が混ざる場合は各 tap の RF 基準も必要。

### B4 — 実測遅延の上書きは RM-23 の意味を変える

**VERIFIED** RM-23 は宣言した `n_tx` samples 後にアンテナへ出ると規定し、per-Run override は将来とする (`07:279`)。MR-32 も同じ値で `j` を算出する (`09:215–216`)。parity は `Equal` (`crates/ezsdr-radio/src/measurement.rs:323,357`)。

**最小列（INFERRED）**：1 MS/s、宣言 45、`tx_delay_samples=44`、伝搬遅延 0。利用者は capability に従って sample 45 を観測し、実際の先頭は 44。parity は 45 同士で PASS する。D:333 の「RM-23 変わらない」は誤り。

さらに loop 遅延 44 は TX 単体の測定ではない。同じ TX を別 RX に結ぶと元の RX と治具の遅延まで移植する。400k/500k の歴史的測定は現行 X3xx の TX 下限 1 MS/s から直接再現できない (`x3xx.rs:77–84`、`plan/phase8/bench-results.md:51`)。

**要求**：RM-23 に measured override の意味と適用対象を規定し、宣言値と適用値を区別して記録する。loop 全体の代用値には測定した両端・rate・治具の適用範囲を持たせる。`radiated`、`retire`、`fold`、filter 群遅延を同じ規則で計算する (`M/channel.rs:117–148,223`)。45−44 を負の伝搬遅延で埋める案は CH-9 を壊す。

## 3. Major

### M1 — repeat を二周期流して定常とする前提は偽

**最小列（INFERRED）**：長さ L の非ゼロ repeat、唯一の FIR tap が `2L` samples 前。ゼロ初期状態から二周期目を保存すると全ゼロを永久に送る。定常出力は入力そのもの。memory polynomial でも同じ。一般の IIR は有限周期数で定常になる保証がない (`D:188,227,235,252,258`、`02:260`)。

TX は有限 memory を宣言し、周期入力の必要な履歴を modulo L で与えるか、必要な全履歴を warm-up する。任意の stateful Rust stage に定常 repeat を約束しない。過渡を捨てる Ceiling は別に記載する。

`held → Stop で取消 → 次の burst`、隣接 switch、wrap、SOB/EOB、途中 cut、`TX_DISCONTINUITY` を区別する。予約時には `BurstTracker` の結果がまだない (`09:138,214–217`、`M/lib.rs:1260–1283,2392–2427`)。後の拒否で他 burst の状態や draws を変えない。通常の wrap は reset しない。EOB 後の尾なしは物理的な FIR の制限として KL に出す。

### M2 — 受信側の reset と欠落の規則不足

**VERIFIED** overrun だけが head を再設定する。sequence error は異なる flags。Full link は既に計算した block を捨てる (`M/lib.rs:850–899,943–968`)。

**最小列（INFERRED）**：単位 impulse、1 sample memory の FIR、直後に `rx_sequence_error`。次の存在 sample で以前の値を使えば時間の飛びを無視する。すべての `GAP_BEFORE` で reset すれば Full 後の連続した装置処理を壊す。

受信開始・停止再開・overrun・sequence error・Full・device loss ごとに状態遷移を決める。未計算の欠落区間は reset を明示できる。計算済みの Full は状態を保持する。欠落 sample を Stream に補わない。head 中の処理継続と最後の厳密なゼロは草案どおり。`cf32/sc16` 二 view で処理は一度。

rate 更新は現在 RM-21 と EA-16 が拒む (`07:271`、`python/ezsdr/session.py:649–654`)。将来の rate 変更は TM-13c の新 domain で再構築し、古い履歴の単位を流用しない。

### M3 — Q7 の周波数移動と Q1 の gate は現行 trait では合成できない

基本式は正しい。`ρ=reference_ppm·10^-6` とし、正の複素周波数を採ると、送信 `+φ_tx`、受信 `−φ_rx`、寄与は `exp(j2π[(f_s−f_r)t−f_sτ])`。同一基準・同一 carrier の CFO は 0。二台で 1 GHz、TX +1 ppm、RX −1 ppm なら +2 kHz。RX の位相増分は `2π·2000/F_rx`。TX rate を使わない。

**最小列（INFERRED）**：RX 1 MS/s、carrier 差 +600 kHz、外部変換 −200 kHz。本来 +400 kHz が通る。`Iq` だけを変える段の前に gate すれば無音。逆の shift では帯域外を通す。TX に時変 shift を予約時適用して一周期保存しても、`shift·L/F_tx` が非整数なら wrap 毎に位相が飛ぶ (`D:187–201,223–229,394`)。

周波数変換は carrier metadata と mixer の位相基準を更新する専用の組み込み処理にする。外部 LO が TX 側か RX 側か、path Doppler かによって遅延位相に使う周波数が違う。受信 antenna 時刻と ADC 時刻も区別する。長時間の絶対 tick を直接 f64 秒にして乗算せず、周期剰余と正確な grid で計算する。境界 ±`F_rx/2`、負 CFO、共有基準、二台、非整数 ns 相当を pin。

### M4 — resampler 単体では全 aliasing を解消できない

**最小列（INFERRED）**：1 MS/s、carrier 差 +400 kHz、TX tone +200 kHz。S1b の出力は −400 kHz に折り返す。差 +600 kHz、tone −200 kHz は物理的に +400 kHz だが中心周波数 gate がすでに全体を捨てる。後者は anti-alias FIR を足しても戻らない (`11:69–79,116`、`D:196,388`)。

また PA 非線形が TX sample grid で生んだ帯域外成分は、その時点で折り返す。後置の resampler で復元できない。複数 interferer による受信機の blocking も、個別 gate 後には評価不能。

中心周波数 gate の適用範囲、再構成・周波数変換・RX filter・間引きの順、遷移帯域と阻止量を定義する。Q1 は維持し「任意の帯域外成分まで正確」とは記載しない。S1b の結果で隣接チャネル除去、EVM、BER、PA のスペクトル再成長を評価する際の制約を KL-17 に書く。

### M5 — 測定から profile への写像が閉じていない

**最小列（INFERRED）**：TX gain 20 dB、RX gain 10 dB、実効結合 −40 dB。小信号の出入力比 −10 dB をそのまま coupling に書くと、Mock が両 gain を再適用し +20 dB になる。実測より 30 dB 高い (`D:114,186,304`、`09:221`、`python/examples/simulation_then_hardware.py:37–45,78–81`)。

小信号 coupling は基準点の gain を除き、外部 PA の固定利得をどこに含めるかを明記する。PA 表の入力は `D(Q(x))` 基準の dBFS か実際の PA 入力 dBm かを固定する。後者に必要な絶対電力換算は loopback 一つでは同定できない。複数 PA の圧縮点を前段 gain の影響なしに合成できない。

`noise_dbfs` は今は fragment 単位の一値、coupling gain も固定（`S/channel.rs:295–303,384–403`）。D:303–304 の周波数・gain sweep 全点を一つの profile で選ぶ手段がない。一点ごとに profile を出すか、選択できる残差表を設計する。DC と IQ の順でも `IQ(x+D) ≠ IQ(x)+D`。測定した出力 DC を先に足すなら変換が要る。

### M6 — 同じ script に対する binding の取り違え

**最小列（VERIFIED → INFERRED）**：slot B の UBX を測定し、D:119 の `profile()` に渡す。既定 server の TX/RX 0 は slot A、既定は UBX 二枚・一台。helper は environment の浅い merge だけで layout を更新しない (`python/examples/_common.py:46–70`、`crates/ezsdr-server/src/catalogue.rs:286–325`)。`measured.board` は記録だけなので違う RF パスを正しいものとして実行する。

さらに noise だけを測る profile で `couplings` を省くと既定の 0 dB 自己結合が残る。独立二台は既定 profile に二つの radio を生成できない。実機の一 Provider 複数台と模擬の独立二 radio は同じ形とも限らない。

`measured.chain` に対応する Mock の基礎 BindingProfile を選び、fragment、論理 channel、物理 board/slot、向き、rate を照合する。測定した `sim.channel` は必要なら明示的に置換する。実機切替で model は走らなくても、誤った profile を付けたままの Run を比較対象にしない。EA-18 の Python 例の境界を守る (`16:206`)。

### M7 — `lookup` と stats の意味が未確定

**最小列（INFERRED）**：測定点 `(1 GHz,0 dB)`, `(2 GHz,0 dB)`, `(1 GHz,10 dB)`。要求 `(1.5 GHz,5 dB)` の二次元 linear に必要な角がない。nearest にも Hz と dB の距離尺度がない。`179°` と `−179°` の中間を単純補間すると 0° になる (`D:267,390`)。

最初は矩形表を validate し、軸ごとの順・tie・片側一点・重複・欠損・端保持を定める。PA 内側の振幅表と frequency/gain の外側の表を区別し、位相の unwrap を定める。rate は適用 scope を明示する。`lookup` 必須の対象に固定 taps、表を持たない Rust model が入るか決める。

`impairment_held` は interpolation も数えるため名称が紛らわしい。TX の予約一回、RX の segment 選択一回、PA の振幅ごとの選択を区別する。再読、warm-up、block 分割、未放射の取消で値が変わる集計は比較に使えない。測定点内・補間・端保持を区別できると診断できる。

### M8 — 利用者の Rust stage の実行契約と組立てが不足

**VERIFIED** `StageImpl.make` は `Box<dyn Stage>` を返すが、D:235 の path は別の `PathStage`。`StageContext` は片側 channel しかなく、path の両端・両 rate・reach を渡せない。`ezsdr-sim` は Kernel、serde 系のみに依存する (`S/../Cargo.toml:10–14`、`05:141`)。

**最小列（INFERRED）**：`lab.fir` を coupling に指定。現行 factory は stateful `Stage` しか生成できず、過去窓の検査と horizon 計算ができない。`Medium::join` の最初の radio だけを根拠に構築すれば他端の有効な rate が揃わない場合がある。

登録表という一つの入口を維持し、device factory と pure path factory を型で分離する。`Config → run_process → assemble → Mock/Medium` を通し、重複 id、予約名、hash、許可位置、channel 範囲、両端解決を確認する (`crates/ezsdr-server/src/lib.rs:72–89`、`process.rs:45`、`catalogue.rs:156–205`、`crates/ezsdr-exec-native/src/lib.rs:254,415–426`)。

`sim.devices` check の登録・schema を追加する (`S/lib.rs:71–91,191–196`、`08:21`)。`sim` が `mock-radio` や具体的 Executor に依存する案は不可。利用者向け型は再公開し、WASM runtime は embedding 側に置ける構造にする。

### M9 — 決定性と数値破綻は `Send`、hash、分割比較では保証できない

**最小列（INFERRED）**：同じ stage が global counter を読み、二回目の Run の出力に足す。あるいは巨大な有限係数を連鎖させ `Inf−Inf` を作る。Rust の quantizer は NaN を 0 にし `saturates(NaN)` は false。見かけ上、無音で clip なしになる (`crates/ezsdr-hostmem/src/lib.rs:87–101`)。

CH-11 は同一 build/platform、同一入力での再現。hash は作者の label (`14:91`)。`Stage: Send` は純粋性を保証せず、native code は process 内で任意の動作ができる。`catch_unwind` は panic 以外の停止や無限 loop を扱えない (`06:394`)。

信頼済み native model に限定し、禁止事項、有限出力、状態量、reset、時刻依存性、失敗時の既存 ModuleError 経路を契約化する。測定点外の非拒否とモデル計算破綻を区別する。

`check` は別 instance、別 block 分割、同時刻再読、順不同 path、取消、repeat、overflow、seed 再生、別 process を試す。path の RNG 名が文書 index なら path 挿入で後続の fading が変わることも明記する。`PO-11` の静的検査だけでは外部 crate を覆えない。

## 4. Minor

### m1 — VERIFIED 表の精度と本文の同期

- `D:41,262` の「tune ごと」は広すぎる。MR-34 は初期 draw と `start_rx` の retune を定め、TX `open_held` は frequency/gain を適用する。TX burst ごとの再抽選は確認できない (`09:225–228`、`M/lib.rs:1262–1270,1341–1346,2925–2948`)。
- `D:49,173` の MA-29 は複数の governed roots 自体を許す。Simulation の `next_wakeup` が primary root を返す点、SB-16 の schedule が primary root を要求する点を区別する (`05:258`、`03:189`、`06:384`)。
- SB-27 は parsed content を記録する。提出 JSON の逐語保存ではない (`03:281`、`04:341`)。
- X3xx の tune grid は **1 Hz**。0.5 は gain の dB 刻み。SCO の 0.5 Hz は別の算術 (`crates/ezsdr-radio/src/x3xx.rs:170–185`)。
- D:82–107 の例は Q3 の `lookup` と Q6 の `chain` を反映していない。D:326,355–364 も Q1 の前倒しを反映する。S1b の `reference_ppm` は S1c より前に `sim.devices` reader/check が要る。

### m2 — 再現の識別情報

Q2 の既存結果変更と凍結前の版据置きは受け入れる。ただし `impl_hash` は現在 release 名の hash (`M/lib.rs:81`、`08:32`)。同じ binding と同じ version の二 build が別の RF 結果を出す。比較ツールには server の build 識別子と測定 script の revision を残す。新しい Kernel schema は不要。

### m3 — 過大設計と段の risk 分類

S1c は segment の state lifecycle、S2 は identity と factory、前倒し resampler は read floor、M2 は実機境界を扱う。AGENTS §9 の risky 条件に照らして再分類する。全モデルの実装を先に約束する必要はない。S1a、CFO、因果的 resampling、固定表、実測一経路の往復を先行する。

## 5. Block 評価と KL-19

**VERIFIED** 現在の hot path は sample ごとに Medium lock、sources `Vec`、noise `powf`、各 TX lock、segment の逆順探索、gain `powf`、`sin_cos` を行う (`S/channel.rs:369–404`、`M/channel.rs:213–240`、`M/lib.rs:818–835`)。block 化には合理性がある。

**最小列（INFERRED）**：一 block 内で TX の burst 境界、gain 切替、Stop が重なる。block 先頭の carrier/gain を全 sample にキャッシュすると境界後の値が違う。noise を head で省けば以後の乱数列もずれる。

- Medium lock 下で TX を呼ばず、TX lock 下で user code を実行しない。loopback の再入と lock 順を守る (`11:90`)。
- 時刻列を明示し、各 sample の path 和は文書順、AWGN は従来の channel 内順。chunk 間の加算順、f32 cast、Q の回数を維持する。
- 全 path×全 sample の一時配列を避ける。scratch を再利用し、長い delay、二受信者、短い burst 多数で保持メモリを測る。
- 1/10 MS/s、1/複数 path、AWGN 有無、FIR、64 tones、repeat、短い burst で wall time と peak memory を比較する。FIR は tap 数、表検索は点数、sum of sinusoids は本数依存。D:273 の「一定」は表のサイズを固定した場合に限る。
- S1a は既存 scalar 実装を独立 oracle とし bit 比較する。S1b 以降の新物理は別 oracle を使う。既存の `ch_04_the_field…` は 1 GHz の次の f64 を除外している (`crates/ezsdr-sim/tests/sim_channel.rs:189–204`)。

## 6. 測定、UHD 校正、忠実さ

### 測定の限界

**VERIFIED** [UHD 4.10 Device Calibration and Frontend Correction](https://files.ettus.com/manual/page_calibration.html) は RF board ごとの補正表、retune 時の自動適用、`ignore-cal-file`、RX DC の自動補正機能、補正係数と実際の IQ 誤差が異なることを説明する。補正ファイルをそのまま impairment 表に読み替えてはいけない。

`measured.uhd_cal: false` だけでは弱い。board serial、slot、UHD version、適用・無効・不明、確認できる file の識別子、測定 Run と配線を残す。UR-30 の `device.serial` は装置の serial。daughterboard の校正 identity をこれだけで保証できない (`18:607`)。RX DC 自動補正の当該装置での有効状態は未確認。

**INFERRED** loopback で同定できるのは、その設定・配線での合成応答。不平衡の複素係数は一般には単純加算にならない。共通 LO の位相雑音の差には相関による相殺がある。CW の残留 PSD は独立 TX と RX の PSD へ一意に分けられない。PA の AM/PM は同じ tune 内で基準を保ち、RX 線形性、clipping、他段の圧縮、DC、image を検査する。絶対 ppm、装置ごとの遅延、単独 PA 特性は追加の基準測定が必要。

chirp の繰返し相関は最初の L の範囲で peak を探す (`python/examples/timed_loopback.py:27–40`)。L を超える chain delay、強い反射、異 rate、CFO を無条件に同じ推定器へ通さない。

### 安全

**VERIFIED** bench TX 前は owner が loopback の **30 dB 以上の減衰器**を確認する。配線変更後と新しい日には再確認（`AGENTS.md:16`、`plan/maintenance/bench-env.md:5`）。外部 PA のある鎖では 30 dB だけで十分とは判断できない。M2 は鎖ごとの許容入力、減衰器の定格、最大出力、測定範囲を owner が確認するまで送信しない。UHD 校正 utility の自己校正手順と外部 loopback 測定は別に扱う。今回 bench は使用していない。

### §59 の判定

**VERIFIED** Vision §13 は RF と envelope を区別し、§59 は envelope の片側比較を要求する (`design/vision/03-simulation-mock-and-time.md:69–79`、`design/vision/10-implementation-path-and-testing.md:93–105`)。

通常の値変換だけなら admission は変わらない。ただし B2 の T0、B4 の delay、計算破綻、状態を持つ retry、誤った base profile は「型で保証」できない。同一 Action 列について stage 有無で coercion、短い lead、過大 rate、Stop、Replay、RF safety の判定・時刻・event が一致する試験を残す。受信結果に反応する Reactor の Action 列の差は別途扱う。

`P → simulation → P′` は読み書きと実装の整合確認。忠実さは別の日・別の振幅・別の波形・測定に使わなかった周波数で比較する。DC は複素 full-scale 誤差、IQ は image rejection と位相、delay は samples と時間、PA は AM/AM と AM/PM、位相雑音は offset ごとの PSD。D:315 の一律 dB 許容差は根拠不足。温度や配線を含む実測差を記録し、RF の bench 比較を CI gate にしない方針は妥当。

## 7. 将来の拡張を閉じないための最小条件

- **MIMO**：一 channel 一列の trait はそのまま使える。共有 LO や相関 fading は group ごとの seed と共通時刻から生成できる余地を残す。Provider 間の coherence は推論しない。異 rate の結合行列を今実装する必要はない。
- **KL-50**：一定の二台間 offset は oscillator の ppm と別の量。基準 PPS、装置別の符号付き offset、伝搬遅延を区別する。負の offset を CH-4 の負の伝搬遅延で表現しない。
- **WASM**：`Iq/Grid` の値を ABI に写す余地はある。`Box<dyn Stage>`、Rust closure、serde 型の ABI を固定しない。WASM の実装・resource 制限・file loader は凍結後でよい。
- **Radio generality**：`plan/maintenance/33-radio-generality.md:32,50–51,84,97–98,189` の timestamp なし、共有 LO、rate grid、可変遅延を考慮する。stage API に X3xx の 200 MHz、整数 Hz、単一 gain、必ず hardware timestamp があることを焼き込まない。Provider が解決した値を与える。
- **過大設計を避ける**：新しい Kernel role、専用 CalibrationArtifact 基盤、実行時 graph、汎用 plugin loader、GPU、高精度 oscillator random walk は当面不要。既存 environment、Provider sections、compile-in factory で研究目的の最初の往復に届く。

## 8. Verdict と owner の判断点

**FAIL。案 A の方向は維持する。** Q0、Q2、Q3、Q4、Q6、Q7 を取り消す根拠はない。Q1 の前倒しは因果性を満たす filter の設計付きで進める。Q5 は「一文で後の SCO を保証できる」という前提が B1・B2 の反例で崩れた。

owner に戻す判断は次の四つに絞る。

1. **Q5 の凍結条件** — 比の例外に加え、port clock 上限と sample-index 指定の丸めを凍結前に解決する範囲。
2. **実測遅延** — RM-23 の per-Run override を今認めるか。合成 loop 遅延の適用範囲と利用者に見せる値。
3. **resampler の遅延** — D=0 でも因果性を守るための群遅延と、測定した loop 遅延に対する扱い。
4. **TX memory の保証範囲** — 有限履歴の定常 repeat と、過渡・EOB 後の尾・任意の stateful user model に設ける Ceiling。

これらの決定後、S1a と最小の実測一経路を先行し、S3 のモデル群は必要な実験に合わせて増やすのが妥当。