# Pre-owner check v5（Q-V5-1〜4）

model：Fable 5.2（`claude-fable-5-2`）．根拠は `main` の `bc45ac3c`．code は読んだだけで走らせていない．略号は `36-sim-impairments.md` の頭の表と同じ．VERIFIED は自分で読んだもの．

総評：四問とも推す答えは成り立つ（holds 2，holds with change 2）．前提の誤りはない．直すのは，言い方二つ（「凍結の後は壊せない」の中身，保持の量の「上限」）と，owner に聞く点一つの追加（`lo_offset_hz` の意味と範囲）．

## Q-V5-1　capability は宣言値のまま（b）— **holds**

前提（すべて VERIFIED）：
- 木は `from_binding` で作られ環境を受け取らない：`M/lib.rs:470`（引数は `&Binding` だけ），`:547`（`tree: profile.tree(..)`），`crates/ezsdr-server/src/catalogue.rs:193`．
- `path_delay_samples` は `One`：`R/channels.rs:561`．`coerce` も profile の値：`:685`．`coerce_capability` は `satisfies` で落とす：`:963-971`．`effective` は構成の鍵だけ：`is_configuration` `:934-942`，`M/lib.rs:2834-2839`．
- MA-12 は広げる `effective` を拒む：`K/plan/prepare.rs:12-29`．
- UHD Provider も同じ 45：`x3xx::path_delay_samples`（`R/x3xx.rs:354-356`）を両 Provider が共有（`crates/ezsdr-radio-uhd/src/profile.rs:22`）．実機の loop は 1 MS/s で 44，2 MS/s で 36：`plan/phase8/54-mock-vs-x310-facts.md:110`，KL-16（`KNOWN_LIMITATIONS.md:262`）．
- Python は capability を読まない：`python/` で `path_delay` は例の `expect["radio_path_delay_samples"]` だけ（`timed_loopback.py:47`，`simulation_then_hardware.py:78`）．

「(a) では Spec `== 44` が模擬だけで通る＝Mock が X310 より緩い」は正しい．正確には両向きにずれる：`== 44` は模擬で通り実機で拒否（緩い），`== 45` は模擬の prepare で拒否され実機で通る（厳しい）．どちらも「同じ Spec が片方でだけ通る」で，§3 に反するのは前者．

見え方の比較：

| | capability（Manifest の木） | Spec の `== N` | Manifest の Mock の節 | parity（`R/measurement.rs:323`） |
|---|---|---|---|---|
| (a) | 適用値（44） | 模擬と実機で逆になる | 宣言値と適用値 | 記述が Run ごとに変わる |
| **(b)** | 45（実機と同じ） | 実機と同じ | `{declared, applied, source}` | 変わらない |
| (c) | rate ごとの新しい鍵 | 実機と同じ（両 Provider を変える） | — | 鍵が増える |

draft が挙げていない案：(d) 測った値を実機の宣言にも入れる（RM-23 `07:279` の「CalibrationArtifact による Run ごとの上書きは後の仕事」）．正直さでは一番だが UHD Provider を変えるので範囲外．**(b) はこの道を塞がない**（後で両 Provider が同じ artifact を読んで宣言を変えるのは足すだけ）．これを RM-23 の一文に添えるとよい．

直すところ（小）：Manifest には木の 45 と Mock の節の 44 が並ぶ．KL-16 の改訂に「loopback の先頭は Mock の節の `applied` を読む．木の値は宣言」と一行．

owner が聞きそうなこと：
- 「Q8 のどこが変わる？」→「capability も適用値を報告」の一句だけ．上書き，合計を送信側，Manifest に両方，測っていない rate は宣言値，は全部そのまま．
- 「利用者は困る？」→ Spec に `path_delay_samples == N` を書く人だけが関係し，その人には実機と同じ答えが返る．Python と例は影響なし．
- 「嘘の capability でよいのか？」→ 実機が今すでに同じ嘘（45 と言って 44）．直すなら両方一緒に（(d)，後で）．

## Q-V5-2　`reference_ppm` を S4 へ移す（c）— **holds**

前提：正しい．ただし言い方を一つ直す．
- S1b で LO だけ，S4 で sample clock にも効かせると，`reference_ppm ≠ 0` の Run の sample が S4 で変わる．これは `sim` の model の変更（C2 `11:114`．VERIFIED）．
- 「凍結の後は壊す変更」の中身：凍結するのは Kernel で，`sim` は Vocabulary（`schemas/sim/`）．Vocabulary は足すだけで，壊す変更はその crate の major（`design/vision/01-purpose-and-core-boundary.md:196`．VERIFIED）．つまり「できない」ではなく「`sim` の major が要り，古い Manifest は古い binary でしか再現しない」．避ける価値はあるので結論は同じ．owner にはこの言い方で．
- N4 の「残りは前後どちらでも」が S4 で崩れていた，も正しい（口の方は v5 が S1b で直した）．

代案の評価：
- 「LO だけのまま残し，S4 で別の鍵」（draft の d）：退けてよい．さらに理由が一つある：**LO だけのずれは `lo_offset_hz`（S1b，channel ごと，`ideal` でも通る）がもう表せる**．LO だけの ppm は二つ目の同じ機能になる．
- 「意味を今ぜんぶ決め，clock の分は S4 まで 0 以外を拒む」：利用者に見えるのは (c) と同じ（S4 まで ppm は使えない）で，違いは拒否の文だけ（知らない鍵 ⇄ 「まだ使えない」）．効かない鍵を schema に先に入れる分だけ損（draft §18「書いても効かない期間を作らない」）．(c) でよい．
- 「S4 を凍結の前に」（a）：約 920 行の risky で凍結が遅れる．owner の P1（S4 は最後に単独で）にも反する．

CFO を今試したい利用者：S1b から二つの道がある．(1) tune をずらす（`cfo_estimate.py`．実機でも同じ script）．(2) `lo_offset_hz`（模擬だけ，Hz で書く．ppm で考えたいときは `f × ppm × 1e-6` を自分で計算）．失うのは「radio に一つ書けば全 channel が周波数に比例してずれる」便利さだけで，S4 で戻る．

P1 と Q7 の書き直し（案）：
- Q7：「radio ごとに `reference_ppm` 一つ．**S4 で LO と sample clock に同時に入る．S4 までは鍵がない**」（後半の「外部 LO のずれは別」は Q7′ のまま）．
- P1：「**模擬だけの機能（`reference_ppm`，`time_offset_ns`）は S4 にまとめ**，最後に単独で gate」．相対値の定義，KL，`cfo_estimate.py` は tune，はそのまま．
- P3：文は同じで，始まる段が S1b → S4．N4：「S4 は凍結の後でも足すだけ」が確定する．

owner が聞きそうなこと：
- 「S1b で ppm が消えて困る test は？」→ ない（`cfo_estimate.py` はもともと tune）．
- 「S4 が凍結の後になったら？」→ 新しい鍵二つを足すだけ．鍵のない Run は今の bit（pin）．

## Q-V5-3　新しい拒否 — **holds with change**

(1) stream のない port を prepare で拒否：holds．
- `stream` の所属は update class なし（`R/lib.rs:218` の `None`．VERIFIED）なので prepare の後に変わらず，prepare の検査で足りる．
- 既定の coupling が残る件も VERIFIED（`python/examples/_common.py:59-63`）：受信だけの RF 前段を既定の env で使う人は，**自分で書いていない coupling** で拒否される．文に直し方を入れる（landing で owner）：`… transmit channel 0 is coupled to the medium (sim.channel.couplings) but is in no transmit stream; put it in a stream or write couplings without it`．
- RF 前段のない radio は今のまま無音，という非対称は受けてよい（既存の Run の bit を守る）．

(2) 範囲：「凍結の後は狭められない」は Q-V5-2 と同じ言い直し（狭めるには `sim` の major．`sim.radios` は Kernel ではない）．「狭く始める」の向きは正しい．値：

| 鍵 | 推す範囲 | 物理の見立て | 判定 |
|---|---|---|---|
| `reference_ppm` | ±1000 | TCXO 2.5，安い水晶 50〜100，802.11 の許容 20〜25．1000 を越える SDR の基準はない．ppb の書き違い（2500）を拒める | holds．**今は決めなくてよい**（(c) なら鍵は S4．S4 の brief の前に） |
| 遅延 | 0〜65 535 | 装置の中は 45．200 MS/s でも 328 µs（cable なら約 65 km 分）．外部 PA や SAW を含む loop の合計でも桁が余る．CH-1 の `tx_channel` と同じ幅 | holds |
| dB | ±400 | CH-1 の `gain_db` と同じ（`11:59`．VERIFIED）．物理の検査ではなく有限さの検査だが，揃えるのが一番単純 | holds |
| `lo_offset_hz` | ≤ 10^9 | 「ずれ」としては十分すぎる（60 GHz の 100 ppm で 6 MHz）．**「周波数変換そのもの」としては足りない** | 下の問い |

**owner に一つ聞く（§19 にない）：`lo_offset_hz` は「ずれ」だけか，自前の LO を持つ外部 board の変換（例：LFTX の 10 MHz ＋ 外部 LO 2.39 GHz）を Rust なしで書く口でもあるか**．Q7′ の末尾「外部 board の周波数変換の鎖は変換後の周波数で門を判定」は後者にも読める．後者なら 10^9 は 2.4 GHz も 28 GHz も拒む．推す：**「ずれ」だけと決めて 10^9 のまま**（変換は RF 前段の仕事．広げるのは後で足すだけ）．owner が後者を望むなら 10^11（算術の限界 2^53 の内側．code は同じ）．

## Q-V5-4　W の上限は 65 536 sample のまま（a）— **holds with change**

算術（計算し直した）：200 MHz / 2040 = 98 039 S/s，65 536 / 98 039 = 0.668 s，× 200 MS/s × 8 byte = 0.996 GiB．`ideal` の 1 kS/s × 1 MS/s は 65.5 s で 500 MiB．どちらも正しい．1 sample 8 byte は `Arc<[f32]>` の組（`M/channel.rs:71`．VERIFIED）で，予約ごとの写しなので本当に持つ．repeat は一周期だけ．

直すところ：
- **1 GiB は上限ではない**．`ideal` は 1 Hz〜1 GHz（`R/channels.rs:497-498`．VERIFIED）なので，受信 1 S/s なら窓は 18 時間で，上限は事実上ない．KL には「約 1 GiB」ではなく式と「x3xx の最悪で約 1 GiB／channel，`ideal` に上限なし」と書く．
- **同じ種類の保持は今もある**：coupling の `delay_ns`（2^62 まで，上限なし）は同じ仕組みで送信を残す（`read_floor(…, delay)`）．0.67 s の `delay_ns` と 200 MS/s の送信で今日でも同じ 1 GiB．W だけに時間の上限を付けると不揃いになる．これが (a) を推す一番強い理由で，owner への説明に足す．

時間の上限（c）は良くない：W は利用者にとって「何 tap 覚えるか」で sample の数．10 ms にすると 98 kS/s で 980 sample しか取れず，遅い受信で普通の FIR を拒む．(b) の byte の見積もりは相手の radio の送信 rate に依り，正しい構成も拒む．どちらも新しい拒否と文が要る．(a) でよい．

owner が聞きそうなこと：
- 「memory が足りなくなったら？」→ process が落ちる（今の長い `delay_ns` と同じ）．KL に式．C で測る．
- 「普通の構成では？」→ W が数十 tap，送受が同じ桁の rate なら数 KiB〜数 MiB．

## §19 にない，owner が見る点

1. **`lo_offset_hz` の意味と範囲**（上．Q-V5-3 と一緒に聞く）．
2. **P8 の一句が変わっている**：P8 は「測る道具は `dc_notch` を必ず書く」，v5 は「LO のある board にだけ書く」（§13，§18）．後の N2（LFRX は手で書く）から出る帰結で中身は妥当だが，owner の決定の文なので記録を直す旨を一行で伝える（問いにしなくてよい）．
3. **規模**：owner が了承したのは約 6,700 行／C 約 900〜950 行．v5 は約 6,900 行／C 約 1,000 行．報告だけ．
4. **landing で owner が見る一覧に Manifest の行の形を足す**（遅延の `{direction, channel, rate_hz, declared, applied, source}`，path の `{…, window_ticks, full, zoh}`）．Manifest の schema は owner の決めること（AGENTS §9）で，§19 の一覧は拒否の文，KL，bench の値だけを挙げている．

ほかの「orchestrator の決定」の列は，利用者に見える API や拒否の種類を変えないので owner に戻さなくてよい．

## 聞く順（一度に一つ）

1. **Q-V5-1**（S1a の brief の前．Q8 の一句を変える）
2. **Q-V5-2**（S1b の brief の前．P1 と Q7 を変える．答えで ppm の範囲を今聞くかが決まる）
3. **Q-V5-3 (2)**：遅延と dB（S1a），`lo_offset_hz` の意味と範囲（S1b）．ppm は S4 の brief まで待つ
4. **Q-V5-3 (1)**（C の brief の前）
5. **Q-V5-4**（C の brief の前）
最後に報告だけ：P8 の一句，規模，Manifest の行を landing の一覧に足すこと．

## 確かめていないこと

ppm の算術の限界（`G + p < 2^31`）と S4 の論証，RM-23 の一文をどの spec に置くか，(a) の行数の見積もり，実機の LFTX/LFRX と外部 mixer（KL-6 のとおり未実施）．
