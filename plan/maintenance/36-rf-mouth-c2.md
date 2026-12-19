# 外部 RF 段の口 — 案 C2（過去を読む窓つき）の確認

| 欄 | 値 |
|---|---|
| 書いた者 | Fable 5.2（`claude-fable-5-2`），2026-12-19．repository は読むだけ（`main` の `bc45ac3c`）．code は走らせていない |
| 対象 | `36-rf-mouth-alternatives.md` の案 C と，owner の追加の要望（C2） |
| 略号 | `M/` = `crates/ezsdr-mock-radio/src/`，`S/` = `crates/ezsdr-sim/src/`，`NN:<line>` = `design/NN-*.md` |
| 結論（一行） | **C2 は成り立つ．ただし形を五つ直す**：(1) 過去は「時刻 t − k」ではなく「読む channel 自身の clock で k sample 前」で引く，(2) 保持を下げる所は Medium ではなく送信側の `retire`/`fold`，(3) 受信の窓は read floor を W だけ下げる，(4) 入力は不透明な型の method にする，(5) 先読み（k < 0）は作らない．Kernel は変えない．規模は案 C の約 1.5 倍 |

## 1. 前提の訂正（先に）

| # | orchestrator / owner の前提 | 判定 | 根拠 |
|---|---|---|---|
| F1 | Medium は保存された過去の sample を瞬間で引く | VERIFIED（ただし保存しているのは送信側） | `field` は `tx.radiated(tx_channel, at.minus_ticks(delay))` を呼ぶだけ（`S/channel.rs:389`）．sample は MockRadio の `TxPlan.segments` にあり（`M/channel.rs:61-81`），`radiated` は瞬間から label `j` を計算して引く（`M/channel.rs:214-240`）．Medium 自身は何も保存しない |
| F2 | Medium にはもう記憶がある（遅延，multipath，帯域制限の核） | 一部 | 今の code にあるのは遅延と，同じ両端の coupling を複数書くこと（C9 `11:121`）だけ．核は S2 の設計（`36-sim-impairments.md` §6.2）で，まだ code にない |
| F3 | `t − k ≤ t` を読むのは CH-9 に合う | VERIFIED | CH-9(1) は transmitter 全体について「変えるのは `now` 以後だけ」（`11:92-94`）．受信が読むのは `now` より前（CH-9(2)）．より前の瞬間は当然確定している．Stop の cut も switch も `now` 以後（`M/channel.rs:100-104`） |
| F4 | 時刻で `t − k` を引けばよい | **REFUTED** | sample 周期が root tick の整数倍でない clock がある（例：比 1000/3，`11:133`）．`minus_ticks` は整数 tick だけ（`S/channel.rs:148`）で，k 周期前を tick で引くと ZOH の境で一つずれる．label で `j − k` を引けば正確（`M/channel.rs:223` に `− k` を足す一行） |
| F5 | 保持は Medium の `horizon` の中だけで下げられる（案 C の P4） | **C2 では REFUTED** | Medium は channel の clock を知らない．W は sample 単位なので，`retire` の `read`（`M/channel.rs:147`）と `fold`（`:127`）で `− W` する．`reclaim_tx`（`M/lib.rs:2725-2731`）自体は変わらない |
| F6 | memo cache（`&self` の内側の可変）は，出力が t の純関数なら許せる | 条件つき | 呼ばれる順は単調でない：`publish_rx` は channel が外側の loop（`M/lib.rs:818-823`）なので，受信 2 channel が同じ port を聞けば同じ瞬間の列を二度なぞる．受信が複数あればさらに交互になる．「前回の値＋一歩」という cache は一台の受信でも壊れる．条件は §5 |
| F7 | front-end に Run の seed から作った seed を渡すべき | VERIFIED | SE-6「乱数は名のついた stream から」（`08:27`）．今 Medium には seed がある（`S/channel.rs:286,399`）．ただし CH-11「Medium の乱数は CH-5 の stream だけ」（`11:105`）に一文足す |

## 2. 保持（CH-12）と費用

- **今**：coupling のない channel の horizon は `Never`（`S/channel.rs:354`）で，`retire` は `Never` を「捨てる」と読む（`M/channel.rs:142`）．LO の repeat は最初の `reclaim_tx` で消える（VERIFIED）．
- **案 C の規則（変えない）**：front-end のある radio では，全送信 channel の horizon ＝「全 port の horizon と自分の受信 floor の最小」．誰も聞かない radio でも，自分の受信の mixer が LO を読むなら受信 floor が効く．
- **C2 で足すもの**：
  1. 送信側：`retire` と `fold` で `read − W`（各 channel の clock の sample）．`TxPlan` に `lookback: i64` を一つ．timeline（gain，位相，周波数）も label `j − k` の stamp で読むので，`fold` も同じだけ下げる．
  2. 受信側（`hear` の窓）：`read_floor(&cursors, u, delay + W)`（`M/lib.rs:2752`．`delay` は受信 clock の sample なので足すだけ）．floor が下がれば，相手の radio の horizon も自動で下がる（`S/channel.rs:340-354`）．`field` の `debug_assert`（`:375`）は下げた floor と比べるので，そのまま通る．
- **repeat**：`n = (j − start) % len`（`M/channel.rs:231`）なので，repeat の中を戻るのに追加の記憶は要らない．出しっぱなしの LO（定数の repeat）は 0 byte の追加．
- **費用（INFERRED．測っていない）**：`radiated` 一回は plan の lock，segment の逆順の走査，`powf`，`sin_cos`，timeline 三本（`M/channel.rs:214-240`）で，数十〜100 ns ほど．受信 1 sample あたり「path 数 × 成分数 × (W+1) × 読む channel 数」回．W = 64，2 channel で約 10 µs/sample．S2 の核が入るとさらに核の tap 数（〜45）倍．束で読む口（lock 一回で W 個）は Transmitter の内側だけで後から足せる（利用者の trait は変わらない）．
- **上限**：記憶は segment 単位で残るので，W が増やすのは「捨てるのが W sample 遅れる」だけ（1 channel あたり 8 byte × W）．縛るのは CPU と正気の範囲．**推す上限は 65 536 sample**（200 MS/s で 328 µs，1 MS/s で 65 ms．0.5 MB/channel）．LO の立ち上がりは全部を読まず，二分探索（16 回）で縁を探せる．

## 3. 窓と他の規則

| 相手 | 結果 | 判定 |
|---|---|---|
| CH-9 | k ≥ 0 なら無条件に合う（F3）．**k < 0（中心に置く FIR）は作らない**：先読みは S2 の核の予算 `W_p ≤ min_c(D_c·T_c) + τ_p + D_rx·T_rx` を食う | VERIFIED（式） |
| S2 の核 | 予算は案 C と同じ（front-end が読む channel の最小の `D·T`）．核は窓の中の各送信 sample で `radiate` を呼ぶので，戻る深さは「核の半幅 + W」．Medium の horizon を `W_p`（時間）下げる S2 の規則と，送信側の `− W`（sample）は足し算で独立 | INFERRED（S2 は紙の上） |
| burst の前，gap，EOB の後 | `tx(c, k)` は `None`（`M/channel.rs:224-229`．0 ではない．線形の filter なら利用者が 0 と読む）．**EOB の後でも k 個前が burst の中なら値が返る**ので，front-end が `out.push` すれば filter の尾が放射される（v3 §6.1 の「尾は切る」Ceiling が RF 側では消える）．MockRadio の burst の記録と event は尾を知らない | VERIFIED（lookup）／尾は INFERRED |
| clock が変わる restart | 定義を「各 segment の clock で `⌊at⌋ − D − k`」にする（lookup の loop のまま）．k sample 前は「その segment の周期で k 個前」 | INFERRED（brief で pin） |
| switch（MR-42） | 新 segment は旧を `start` で切る（`M/channel.rs:100-104`）．`j − k < start` なら loop が旧 segment へ進む（`:224`）ので，継ぎ目をまたぐ FIR は旧の値を読む．旧 repeat は `read − W ≥ end` まで残る | VERIFIED（lookup）／保持は新しい test |
| Stop の cut | cut より前の値は残る．cut の後から戻れば尾が読める | VERIFIED |
| 因果だけ | RF の filter は群遅延がそのまま loop の遅延に足される（Q8 の合計が増える．利用者が `delay_ns` で引くか受け入れる） | KL |

## 4. 受信側

- **呼ばれ方**：`field` は sample ごとに一回，channel ごとに sample の順（`S/channel.rs:366-369`，`M/lib.rs:818-823`）．一回なのは雑音を中で引くから（`:397-402`）．front-end は雑音の前に入る（案 C の P5）ので，`hear` は何度呼んでも雑音の列を変えない．
- **形**：`air.hear(f, k)` ＝ 周波数 f で聞こえる path の和の，**この受信 channel の clock で k sample 前**．Medium は受信の周期が要る．S1b で `field` が受信 rate を受け取る（`36-sim-impairments.md` §6.2）ので，`at − k·ratio` を `RootInstant` の上で正確に引ける（約 5 行）．W は送受で一つ．
- **何が増えるか（正直に）**：受信の mixer の LO の過渡は `rf.tx(lo, k)` で書ける（`hear` の窓は不要）．mixer の後の記憶は受信の段（状態を持てる，v3 §6.3）で書ける．`hear(f, k)` だけが書けるのは「mixer の前の，側帯ごとに違う filter や Volterra」．受信の start の直後も本当の過去を読むので，段の状態 0 からの過渡が出ない．
- **雑音**：受信の雑音は front-end の後に一度足す（CH-5 の入力換算）．front-end は雑音に色を付けられない（段ならできる）．

## 5. seed，cache，検査

- **seed**：登録の関数に `key: u64` を渡す．`key` ＝ SE-6 の stream `sim.frontend/<radio>` の初期状態（`seed XOR fnv1a64(name)`，`S/lib.rs:167-173`）．`<radio>` は `sim.channel` と同じ fragment の id（`S/channel.rs:399` と同じ流儀）．
- **random access**：SplitMix64 は状態が `γ` ずつ進むだけ（`S/lib.rs:177-182`）なので，n 番目の値は O(1) で出る．`ezsdr_sim::draw(key, n) -> u64`（約 6 行．`SimRng` の n 番目と同じ bit を test で pin）を足す．新しい乱数器ではない（S3 `08:54` に合う）．**順に引く `SimRng` は渡さない**（F6：呼ばれる順が単調でない）．
- **memo cache の条件**（trait の doc に書く．Ez-SDR は cache の枠を作らない）：
  1. 値は引数だけで決まる（引く順に依らない）．
  2. `Sync` が要る（`RefCell` は compile で落ちる．`Mutex` を使う）．
  3. **`rf.tx` / `air.hear` を呼ぶ間 lock を持たない**．loopback の coupling では `receive` → `hear` → 同じ instance の `radiate` と入れ子になる（CH-4 の対角．`S/channel.rs:383-389`）．std の `Mutex` は再入できず，黙って止まる（VERIFIED：構造．検出できない）．
  4. 大きさは作者が抑える（start からの和を全部覚えると Run の長さに比例する．節目だけ覚える）．
- **検査**：`ezsdr_sim::stage::check`（v3 §7.3）に「瞬間を乱な順で二度引いて bit が同じ」を足す．false memo（条件 1）はここで拾う．条件 3 は拾えない．
- **panic**：KC-30 で読んだ radio の step の失敗（案 C の P13 のまま）．instance は Run ごとに登録の関数が作る（表に入れるのは関数）ので，毒された `Mutex` は Run と一緒に消える（INFERRED：v3 §4.3 の `make` と同じ形にする前提）．
- **W の検査**：`window()` を prepare（join の前）で一度読む．上限を超えれば prepare の拒否（文は `sim.radios.<radio>.frontend: <model> の window N は上限 65536 を超える` の形．新しい拒否なので brief で EA-16 と照らす）．実行中に `k > W` を引いたら `None` を返し，案 C の「有限でない出力」と同じ仕組み（Medium が最初の一つを覚え，radio が次の step で名を言って止める）に載せる．黙って `None` にしない：捨てた後の値は reclaim の時期で変わる．

## 6. 直した trait

```rust
pub struct Tone { pub value: Iq, pub frequency_hz: f64 }
pub struct Rf<'a> { /* 非公開．method を後で足せる */ }
impl Rf<'_> {
    pub fn at(&self) -> RootInstant;                       // この瞬間（Run の root 時刻）
    /// 同じ radio の送信 channel c が，c の clock で k sample 前に放射していた値（0 ≤ k ≤ window）．
    /// burst の外は None．
    pub fn tx(&self, c: u16, k: u32) -> Option<Tone>;
}
pub struct Air<'a> { /* 非公開 */ }
impl Air<'_> {
    /// 周波数 f で聞こえる path の和（雑音の前）．この受信 channel の clock で k sample 前（0 ≤ k ≤ window）．
    pub fn hear(&self, f: f64, k: u32) -> Iq;
}
pub trait FrontEnd: Send + Sync {
    /// 読む過去の深さ（sample）．prepare で一度読む．既定 0 は案 C と同じ．
    fn window(&self) -> u32 { 0 }
    fn radiate(&self, port: u16, rf: &Rf, out: &mut Vec<Tone>);
    fn receive(&self, channel: u16, own_frequency_hz: f64, rf: &Rf, air: &Air) -> Iq;
}
// 登録：Make::FrontEnd(|params, key: u64| -> Result<Box<dyn FrontEnd>, String>)
// 乱数：ezsdr_sim::draw(key, n)（stream "sim.frontend/<radio>" の n 番目）
```

案 C からの違い：`Rf` と `hear` を公開の field / closure から不透明な型の method に変えた（closure の型は trait の署名に出るので，後で引数を足すと利用者の impl が全部壊れる）．`tx` と `hear` に `k`．`window()`．登録に `key`．CH-8 の `Transmitter::radiated` に `back` を足す（S1b が `Radiated` と `field` を変えるのと同じ種類の変更）．

## 7. Kernel，凍結，規模，塞ぐもの

- **Kernel**：変えない（VERIFIED：触るのは `ezsdr-sim`，`ezsdr-mock-radio`，登録の表）．規則の文は CH-8（`back`），CH-11（front-end の乱数），CH-12（floor は `hear` の窓も含む），SE-6（stream の名），MR-32/33/35 に一文ずつ．
- **凍結の前に要るか**：要らない．ただし v4.0 の後に入れるなら，`radiated` の署名を変える代わりに既定つきの method を足す（Vocabulary は足すだけ．INFERRED：凍結後の Vocabulary の縛りの強さは確かめていない）．
- **規模（見積もり）**：案 C 約 600 行 → **約 900〜950 行**．足す分：送信の `back` と保持 約 20，受信の窓と floor 約 25，`window` の検査と拒否と窓の外の読み 約 30，seed と `draw` 約 20，test 約 200（継ぎ目，gap，EOB の尾，switch，repeat，coupling のない LO が W だけ残って W で消える，floor，拒否，乱な順の純粋さ，seed の再現），例（mixer の後の FIR）約 40．**risky**（保持と lifecycle）．test plan は参照 model（「全部覚えている送信」と比べる）を一つ．受信の窓を後に分けると CH-12 の floor を二度触る．
- **塞ぐもの**：k の単位（読む channel の sample）が利用者の code に入る．時間で引く口は method を足せば入る．W は front-end に一つ（送受や channel で分けるのも足せる）．先読みはこの形では入らない．記憶のある block（案 D）は別の種類として残る．

## 8. 書けないまま残るもの（KL 新 E の中身）

1. 入力の無限の記憶（IIR，start からの積分，本当の feedback AGC，熱の履歴）：窓で打ち切った近似だけ．
2. 上限（65 536 sample）を超える記憶．
3. 中心に置く（非因果の）RF filter：因果だけで，群遅延は loop の遅延に足される．
4. 別の radio の送信を読むこと，port の数 > channel の数（案 C のまま）．
5. 受信の雑音を front-end で整形すること．
6. EOB の後の尾は電波には出るが，MockRadio の burst の記録には出ない．
7. 守れないもの：無限 loop，lock を持ったままの再入（止まる），cache の増えすぎ，利用者の crate の `HashMap` や壁時計（`po_11` の外）．panic の名は読んだ radio のもの．

書けるようになるもの：mixer の後の FIR（側帯ごとに違う形も），memory polynomial / Volterra（RF 側），LO の立ち上がりの過渡，時刻で変わる増幅器，t の純関数の random walk（repeat の周期で繰り返さない位相雑音）．

## 9. owner に聞くこと

| # | 問い | 推す | 他の案 |
|---|---|---|---|
| Q1 | 過去の引き方 | **読む channel 自身の sample で k 個前，W は front-end に一つ，k ≥ 0 だけ** | (a) 時間（ns）で引く：周期が tick の整数倍でない rate で一つずれる（F4）．(b) channel ごとに W を宣言：鍵が増える，必要が出てから．(c) 案 C のまま（窓なし）：LO の過渡と RF の FIR が書けない |
| Q2 | 受信の窓 | **`hear(f, k)` を今入れる（W は共通）**：floor を触るのを一度で済ます | (a) 受信は窓なし，mixer の後の記憶は受信の段で書く：約 60 行小さい．`Air` が不透明なので後で足せる．(b) 送受で別の W |
| Q3 | W の上限 | **65 536 sample**（既定 0） | (a) 1 024：filter だけ，LO の過渡は 200 MS/s で 5 µs まで．(b) 2^20：200 MS/s で 5 ms．1 channel 8 MB，読み方しだいで極端に遅い |
| Q4 | 乱数 | **`key` と `draw(key, n)`（SE-6 の同じ列を random access），memo cache は §5 の条件で可** | (a) 乱数なし（案 C）：雑音は LO channel の送信の段だけ，repeat の周期で繰り返す．(b) 順に引く `SimRng` を渡す：呼ぶ順で結果が変わる（F6）ので退ける |
| Q5 | 拒否と停止の見え方 | prepare：window が上限を超えれば拒否．実行中：窓の外を引けば model の名を言って Run を止める | (a) 窓の外は黙って `None`：reclaim の時期で値が変わる．(b) panic：名が読んだ radio になる |
| Q6 | KL 新 E の文 | §8 の 1〜7 | — |

orchestrator が決めてよいこと（覆せる）：`Rf` / `Air` を不透明な型にする．`Transmitter::radiated` に `back` を足すか method を足すか．保持を `retire`/`fold` で下げる．clock が変わる restart での k の定義．`draw` の名．`check` に乱な順の比べを足す．lock の決まりを trait の doc に書く．束で読む最適化は測ってから．

## 確かめていないこと

行数と費用は見積もり（測っていない）．S2 の核との組み合わせは紙の上だけ．`tx_booked_bytes`（RM-41）の予算が保持の遅れに影響するかは見ていない．凍結後の Vocabulary の変更の縛り．受信の周期を `field` が受け取るのは S1b の設計で，まだ code にない．
