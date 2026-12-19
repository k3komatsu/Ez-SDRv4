# Pre-owner check — draft v3（Q-B，Q-C，Q-D）

model：Fable 5.2（`claude-fable-5-2`）．2026-12-20．repo は `main` `aa923cc9` を読んだだけ．build も test も走らせていない．
印：VERIFIED＝この check で行か page を読んだ．INFERRED＝推論．

## 0. 結論

| 問い | 判定 | 直した推し（一行） |
|---|---|---|
| Q-B | **holds with change** | 受け入れる．ただし数は「典型」であって上限ではないと言い，抱える量に上限（超えたら印つきの自動再開）を H1 で必ず置くことを答えに含める |
| Q-C | **holds** | 二つの optional な符号なし整数，書くなら保証．欄は凍結後に足せないので今要る |
| Q-D | **holds with change** | 凍結前は TM-13e の後半（radio の事実）を RM-21 へ**移すだけ**．新しい順序の文は Kernel に足さず B2 の Vocabulary へ．T16 は pin の test として残す．key は (b) に決めて問いから外す |

聞く順は draft のまま Q-B → Q-C → Q-D でよい（Q-B だけが過去の owner 決定 Q0 の前提を崩している）．

## 1. Q-B（drift）

### 前提

- **HackRF One の ppm：数は合うが「VERIFIED」は強すぎる．** GSG の blog（2025-10-31）の文は "The received frequency as detected by HackRF One might be 10 or 20 kHz off."（1 GHz の話）で，10〜20 ppm は例示から割った値．仕様の上限ではない．HackRF Pro は "approximately 1 ppm"．`external_clock_interface` の page に ppm の文は無く，あるのは "HackRF One uses CLKIN instead of the internal crystal when a clock signal is detected on CLKIN." と "The switch to or from CLKIN only happens when a transmit or receive operation begins." だけ（VERIFIED：両 page を読んだ）．sample clock が同じ水晶からであることはどちらの page にも書いていない（INFERRED のまま）．一般の 25 MHz 水晶は ±20 ppm@25°C に温度で ±50 ppm が付く部品もある（HackRF の部品とは未確認）．
- **1 時間のずれ：算術は正しい．** 10 ppm×3600 s＝36 ms，20 ppm＝72 ms．「0.04〜0.07 s」は典型の値として可．
- **「host を足して 0.15 s 程度まで」は根拠が無い．** `WallAuthority` は `std::time::Instant`（`ezsdr-kernel/tests/support/paced.rs:163`．VERIFIED）で，NTP に合っていない PC の水晶は数十 ppm ありうる．同期していない host では 0.2〜0.4 s/h も普通（INFERRED）．KL-新1 と owner への文から「0.15 s まで」を外し「host 次第．値は H1 の bench」にする．§7.2 の例 `drift_uncertainty_ppb: 40000` は保証できない数なので例から外す（最初の H の Module は drift の欄を書かない見込み）．
- **MA-20 との折り合い：付く．ただし §12 の理由づけは違う．** MA-20 は Executor の義務（05:215．VERIFIED）で，device-paced では「取れる分だけ消費し，残りは link に残す」とある．つまり先の時刻の block を出しても Provider は MA-20 に反しない．困るのは下流：参照 component は `until` を見ない（E1）ので MA-20 を破る側に回り，drop-class の link では溜まって落ちる．Provider が待つのは正しい置き場．だが「この一節が無いと凍結後の Provider が MA-20 とぶつかる」は不正確で，一節が無くても Provider は自発的に待てる．Kernel に書く価値は「component は入力が `until` 以前だと頼れる」こと．
- `PrepareContext.time` で `now` を読める（`module_api.rs:1183`．VERIFIED）．device-paced の pass の `until` は `shared.now()`（`coordinator/paced.rs:109`．VERIFIED）．

### 代償（owner に言うべきもの）

| 項 | 中身 |
|---|---|
| 遅れ | 速い水晶のときだけ．(f_dev − f_host)×経過時間．20 ppm で 72 ms/h，**Run の長さに上限なし**（1 日で 1.7 s） |
| 抱える量 | 20 MS/s・20 ppm で 1.44 M sample/h（8 bit IQ で 2.9 MB/h，1 日 69 MB）．小さいが際限がない → **上限は必須**（draft は「問題になれば」）．上限に達したら印つきの自動再開 |
| drift の向き | 遅い水晶：待ちは 0．block が実時間より遅れた時刻で届き，再開で時刻が前へ跳ぶ（`lost` なしの gap）．`at` つき capture は drift の分だけ遅く揃う |
| Stop | 抱えた block は時刻が `now` より先なので捨てて矛盾しない（「Stop の瞬間まで」は clock の上で守られる） |
| 有限の受信 | N sample が揃うのが drift の分遅れるだけ |
| 再開 | 抱えた分（1 時間後で最大 0.07 s 程度）の良い sample を数えずに捨てる．代わりに流し切ると `ended_at > now` になり次の origin を寄せる片道が戻る．捨てる方が単純でよい |
| backpressure | 変わらない（抱えるのは Provider の中，link の policy は今のまま） |

### 他の案

- **N 秒ごとに新しい区間（B-2）**：装置を止めるなら毎回欠落．止めずに clock だけ替えても，速い水晶では新しい origin が `ended_at` より前になり（重なる分を捨てる），遅い水晶では欠落なしの時刻の跳びになり，capture は map が二つで `CaptureGap`．どちらも利用者に定期の印が見える．既定にしない判断は正しい．上限の手としてだけ使う．
- **最悪の drift の分だけ一律に待つ**：区間が長くなれば足りなくなる．今の「`now` が届くまで」がその最小形で，これ以上単純にならない．
- **Authority の `now` を sample の数えで前へ押す**（root＝max(host, 届いた sample の終わり)）：待ちは消えるが root が host からずれ，受信を止めた後もずれが残る．`WallAuthority` の形でなくなる．退ける．
- **もっと軽い置き場**：`now` を待つ一節を TM-13b でなく凍結後の RM-25 の H の節（Vocabulary）に置く．Kernel の変更が一節と T13 ぶん減る．失うのは component への Kernel の保証．T13 は偽の Provider 自身を試す test なので，Kernel に置くなら行末は *Producer obligation* が正しい．**推しは Kernel に残す**（凍結後は保証として足せないため）が，owner には「無くても H は動く」と言える．

### owner が聞き返しそうなこと

- 「Q0 で ms と聞いたが？」→ 区間の始まりは ms．途切れない区間の中で 1 時間に典型 0.04〜0.07 s 育つ（上限ではない）．再開ごとに戻る．
- 「X3xx は？」→ 何も変わらない．推定の clock だけの規則．
- 「精度が要るときは？」→ CLKIN に 10 MHz（切り替わるのは送受信の開始時だけ），host を NTP か PTP に，または受信を短く．
- 「上限に達したら？」→ 印つきの自動再開が一度入る．値は H1 で owner．

## 2. Q-C（`ClockEstimate`）

### 前提

- **凍結後に欄は足せない：VERIFIED．** wire の `StreamWire`・`PortWire` は `deny_unknown_fields`（`time/domain.rs:184, 206`）で，v4.0 の読み手は知らない欄を断る．OV-12 は凍結後の `*.v1.json` の shape を変えさせない（`plan/phase1/00-overview.md:153`）．`estimate` 自身も `deny_unknown_fields` にする案なので，中の欄も後から足せない．**`estimate`，`uncertainty_ticks`，`drift_uncertainty_ppb` の三つとも今要る．**
- 今の record に欄が無いこと，手で組む二か所があることは draft のとおり（`domain.rs:138-145, 226-244`．VERIFIED）．
- H の受信の因果の挟み `[t0, t1 − (N−1)/rate_max]` は論理として成り立つ．最初の転送に前の Run の古い sample が混ざらないことが条件（H4 に依存．INFERRED．H1 の bench）．

### 判定：holds

- 必須の上限（C-2）は H の送信で偽る．典型の値（C-3）は誰も頼れない．印だけ（C-4）にすると，数の欄は凍結後に足せない．optional が唯一，後で困らない形．
- 直し（小）：(1) `drift_uncertainty_ppb` は TM-14 の `drift_uncertainty`（浮動小数の比．01:186）と名が似て単位が違う．名に `_ppb` があるので可だが，着地で owner に見せる表に並べて書く．(2) §7.2 の例の 40 ppm を外す（§1）．
- もっと単純な案：`drift_uncertainty_ppb` を落として一欄にする．最初の H の Module は書かないので今は使い手がいない．だが後から足せず，無いと「始まりの幅」が区間全体の幅と読まれる．**残す．**

### owner が聞き返しそうなこと

- 「`{}` を見た利用者は何をする？」→ 「推定，幅は不明」と扱う．目安は KL-新1．
- 「最初の H で実際に書かれるのは？」→ 受信は `{uncertainty_ticks}`，送信は `{}`．drift は host と水晶の上限を保証できる構成（CLKIN＋PTP）まで書かない．

## 3. Q-D（bladeRF の Run の中の rate の変更）

### 前提

- **TM-13e の最後の文（01:164）は前半がすでに一般の文．** "A transmit stream re-created by a `cold` update (UC-3) takes as the origin of its new SampleClock, allocated when TM-13a says, the new origin its Vocabulary places; no radio cold key ends or restarts a transmit stream's clock (RM-21, RM-27), and RM-25 places no origin for a re-created radio transmit clock."（VERIFIED）．B2 が偽にするのは `;` より後の radio の事実だけ．clock の終わりと新しい clock は UC-3（05:234）と TM-13c がすでに言い，「burst の admit より前に登録」は TM-13e の第一文にある．
- **coordinator：読んだ限り変更は要らない．** 送信の admission は毎回 `running_clock`（その stream の，終わっていない最新の record：`coordinator/state.rs:505-507`）を引き，`admit_burst_target` に渡す（`admission.rs:143-146`）．coordinator が rate を持つのは `declared_sample_clocks()` の二か所（T0 と KC-16：`pipeline.rs:759, 799`）だけ（grep．VERIFIED）．ただし Run の中で**比の違う** clock を登録する道を端から端まで通した Provider は v4.0 に無い（X3xx も Mock も rate は固定）ので，T16 が初めての実行になる．T16 は要る．
- **Kernel の規則・型・schema：B2 に要るものは見つからない**（`estimate` は段 K）．§4.7 の表に抜けている点が二つ：
  - KC-27 の configuration は「admit したもの」を記録する（06:358）．(b) の B だけの key で rate を変えると，Kernel の configuration の `radio.*.rate` は古い値のままで，B の key に新しい値が載る．正しい rate は clock record の `nominal_rate`．Manifest に rate が二つ見える．B2 で書くこと（INFERRED：Manifest への出方は未確認）．
  - Provider は Action を終える前に新しい clock を登録するので，rate の変更と時刻の読み取りが KC-21a の host budget（5 s：`coordinator/mod.rs:448`）に収まる必要がある．超えると Run が `Failed`．B の変更にかかる時間は未測定（INFERRED．B2 の bench）．
- **rate の key を `cold` にしたときの X3xx：VERIFIED．** 今は class なし（`ezsdr-radio/src/lib.rs:211-212, 223`）で，Session の rate の変更は Kernel が admission で断り，Spec の予定は `validate()` が断る（RS-52 04:276，RM-21 07:271）．`cold` にすると両方とも Kernel を通り，X3xx と Mock の Provider が `radio.COMMAND_REJECTED` で断る code が要り，予定の変更は validate でなく Run の中で落ちる．RM-21 の「instant の無い `cold` の値は stage する」からも rate を除く文が要る．**owner の方針「X3xx は変えない」に反するので，(a) は B2 の owner の問いに残さず今 (b) に決めてよい．** (b) で Extension の key が class つきで radio の resource に引けるかは INFERRED のまま（B2）．
- bladeRF：カウンタは metadata が無効の間 reset に保たれ，rate の変更の間の値は不明（`33-facts-bladerf.md:21-36`．VERIFIED で読んだ．挙動は INFERRED）．実機なしに今 Kernel に順序を書くのは危うい，という draft の判断を支える．

### 判定：holds with change

- **もっと単純な案 D-5（推す）：移すだけ．** TM-13e の最後の文の `;` 以後を削り RM-21 の末尾へ移す（draft の RM-21 の一文のまま）．前半は今の文のまま．draft の新しい文（「その瞬間に登録，instant の無い更新は Action を終える前に（MA-14b）」）は Kernel に足さない．理由：
  - それは Provider の順序の義務で，凍結後に RM-25 の B の節（Vocabulary）として足せる．
  - B の実機の挙動（B5）が INFERRED のまま Kernel に lifecycle の文を凍結せずに済む．
  - Kernel の lifecycle の規則を変えないので，段 K が risky になる理由が一つ減る（T13 の順序が残るので risky の扱い自体は orchestrator が判断）．
  - T16 は残す．KC-24 と TM-13e の Test 行（今 "none named" の所）に足す pin の test で，落ちたら凍結前に coordinator を直せる．
- **v4.0 から外す案（D-4）との比べ：** 外しても凍結前に要るのは同じ「移すだけ」（TM-13e に radio の事実を残さない方が，どちらに転んでも安全）．違いは T16 を書くかだけ．T16 は偽の Provider の小さい拡張で，B2 の前提（coordinator を変えない）を凍結前に確かめる唯一の手．owner の判断3（Run の中の変更は許す）を取り消す理由にはならない．**D-5＋T16 を推す．** 時間が足りなければ T16 を落として D-5 だけ，が次善（そのとき「coordinator は変えない」は INFERRED のまま凍結する）．
- D-3（何もしない）は，B だけの key なら "no radio cold key…" は字面では真のままだが，"RM-25 places no origin for a re-created radio transmit clock" が B2 で偽になる．読み替えは Q-A で owner が退けた形．

### owner が聞き返しそうなこと

- 「B2 までは？」→ rate は Session ごと（X3xx と同じ．KL-7）．
- 「X3xx に影響は？」→ (b) なら無い．TM-13e から RM-21 へ移る一文は意味が同じ．
- 「T16 が落ちたら？」→ 凍結前に coordinator を直す（そのとき owner に戻す）．

## 4. 凍結前の Kernel の変更の一覧（§7）— 最小で足りているか

| 項 | 判定 | 注 |
|---|---|---|
| `ClockEstimate` と record の欄，schema 3 本 | 要る | 後から足せない（§2） |
| TM-13b：推定の origin | 要る | 今の文は "must be the root tick its first sample was scheduled for"（01:162） |
| TM-13b：`now` を待つ publish | 残す（任意） | Vocabulary でも動く．行末は *Producer obligation* に（§1） |
| TM-13d，TM-13f（写し） | 要る | Executor への義務は凍結後に足せない |
| TM-13a の一節（関数の名） | 可 | code と揃えるだけ．削っても害はない |
| TM-13e | **移すだけに縮める** | §3 の D-5 |
| SC-12 の一節 | 可 | 今の文は domain の替わりを rate の変更と TM-13f だけに限る（02:212）ので，Provider の再開を足す意味はある |
| SC-13，SC-25 | 要る | owner 決定済み（Q-A，Q3） |
| T1〜T16 | 要る | T16 は B2 の前提の pin |

- 足りないもの：見つからなかった．`radio.hardware_time` は Vocabulary に既にある（`ezsdr-radio/src/lib.rs:64`）．event の kind，lattice，混ぜた Run の断り，嵐の上限は Vocabulary と Module で凍結後に足せる，という draft の読みに反する行は見つからなかった．
- owner の方針との照合：約束を弱めるのは `estimate` のある clock（H，B の変更の後）と SC-25 の一文（B．Q3 で了承済み）だけ．X3xx と Mock は record の JSON も振る舞いも同じ（T9 が pin）．

## 5. 抜けている問い・言い方

1. **抱える量の上限と，達したときの印つき自動再開**（Q-B の答えの一部として今言う．値は H1）．利用者に見える挙動なので owner の範囲．
2. **KL-新1 の数は典型であって上限ではない**と明記する（owner は Q0 で「ms 程度」を上限として受け取った経緯がある）．
3. **rate の key は (b)** を Q-D の中で決めてしまう（「X3xx は変えない」から一意に決まる．B2 に残すのは (b) が技術的に引けるかの確かめだけ）．
4. 新しく owner に聞くべき独立の問いは無い．二台の H，嵐の W・K は draft どおり H1．

## 6. 確かめていないこと

- HackRF One の水晶の部品と datasheet の値，sample clock が同じ基準から出ること（公開の二 page に書いていない）．
- libhackrf・libbladeRF の source は今回読み直していない（v1 と repo の `33-facts-*.md` に依った）．
- (b) の Extension の key の引き方，Manifest に configuration がどう出るか，B の rate の変更にかかる時間．
- T1〜T16 は案のままで，coordinator が無変更で通るかは実行していない．
