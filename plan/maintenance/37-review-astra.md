# Step 0 adversarial review — Untimed devices / P+ v2

- **Reviewer:** Astra（Codex / GPT-6）
- **対象:** `main` `aa923cc9`、`design.md` v2、owner 決定 Q0・Q3・Q1・Q-A
- **判定:** **FAIL — Blocking 2、Major 6、Minor 3**
- **方法:** read-only。仕様・コード・先行レビュー・処分記録を照合。build、test、実機確認、外部 source の再取得はしていない。以下の VERIFIED は記載した資料・コードの確認、将来の Provider の挙動は INFERRED。

**推薦は P+ を維持し、凍結前の契約を補うこと。** H の通常経路について coordinator の変更を必須とする箇所は見つからなかった。ただし「同じ root なら変換できる」だけでは、推定の上限、実行順、B の TX clock の交換まで成立したことにならない。

## 1. 草案を読む前に立てた故障シナリオ

1. H の再開 origin が前の clock の末尾より早くなり、capture、mark、parameter timeline の順序が食い違う。
2. 旧 clock に置いた予約・Stop が残り、再開後の別の区間や rate の TX に作用する。
3. 再開直後の block が link で落ち、未知の欠落が既知の個数に見える。Processor の出力から推定の情報が消える。
4. H が Authority を取れば、他人の root を受け入れる Provider と混在できてしまう。
5. B の rate 変更で Authority が巻き戻る、または TX clock の登録に空白ができ、次の burst が拒否される。

1 は草案 `:74` の寄せで stream について解消する。3 の port への伝播は `:89,208,228` で対処済み。残りには以下の穴がある。

## 2. Findings

### B1 — Blocking — `ClockEstimate` が保証する有限の上限を H の TX で作れない

**VERIFIED:** `design.md:85-89,103-105,204-208,237`。TX clock は `arm` で一度だけ登録する。`uncertainty` はその後の全 burst の真の開始時刻の誤差を上から抑える。`TM-12`（`design/01:158`）、`time/domain.rs:403-419,473-489` では登録後にこの値を直せない。

**反例（INFERRED）:** 2 ms の幅を登録し、10 回目の burst の開始直前に host が 20 ms 停止する。あるいは USB の最初の 32 KiB が遅れる。装置には時刻指定開始がなく、`actual_start` も無い。事前の lead 判定に合格していても、Manifest の保証は偽となる。bench の最大値は上限の証明にならない。

**修正:** 凍結前に `estimate` の「推定」と「保証上限」を区別する。有限の上限を示せない場合も推定であることを表せる形を owner に戻す。例えば `estimate` 内の `uncertainty` を未知にできる形にし、欄全体の欠如は従来の意味に保つ。有限値を保証する場合には超過を防ぐ手段と観測方法を Provider の義務にする。TX の開始ごとの基準点も明記する。

`OV-12`（`plan/phase1/00-overview.md:153`）により、この表現の修正を H1 に送ると schema major が必要になり得る。

### B2 — Blocking — B の rate 変更後、TX clock をいつ交換するかが定まっていない

**VERIFIED:** `design.md:110-113,251` は TX の検証を B2 に送る。`TM-13e`（`design/01:164`）は radio の TX clock を終える cold key が無いと明記する。`UC-3`（`design/05:234`）は停止中の機能には値だけを適用する。`RM-21`（`design/07:271-272`）の現行方式は staging である。

**反例（INFERRED）:** TX を Stop → rate を変更 → 直後に `repeat(x, at=t)`。変更を次の burst の configure まで stage すると、KC-24 は旧 ratio で `t` を丸める。変更時に旧 clock だけ終えると `has no running transmit SampleClock` で拒否される。configure 後に新 clock を登録しても admission は終わっている。

`coordinator/admission.rs:143-149`、`state.rs:505-507`、`pipeline.rs:1270-1278`。さらに `pipeline.rs:350-367,389-398` では schedule 全体が `start` 前に admission 済みで、先行する rate update の実行を待たない。KC-21a の完了は将来の操作の booking でもよい（`design/05:177`）。

**修正:** K で B 型 fake を追加する。停止中の rate 更新を確定し、影響する TX clock を後続 admission より前に交換できる境界を定める。予約済み burst、同時の Module submission、変更失敗、旧 clock を指定した `at`、schedule の rate 更新を含める。予約のある状態での変更制限は owner が決める。

TM-13e の radio 固有の断定は凍結前に Vocabulary 参照へ整理し、停止中でも admission 用の TX clock を交換する条件と UC-3 の関係を明記する。「記述なので後で直せる」には根拠が足りない。

### M1 — Major — 推定時刻が host より進むと MA-20 と衝突する

**VERIFIED:** `design/05:215-217` は `step(until)` が `until` より後の出力を出すことを禁じる。`coordinator/paced.rs:108-123` は pass の冒頭で `now` を採る。`ezsdr-acceptance/src/stream_clock.rs:385-392` と `squelch.rs:78-92` は `_until` を無視して入力を消費・出力する。

**反例（INFERRED）:** H の sample clock が host より速く、連続受信後に block の先頭が pass の `until` より 1 ms 先になる。あるいは再開時の寄せで同じことが起きる。直ちに publish する草案 `:93` と参照 Processor の組合せは未来の出力を作る。`block_boundary` の更新と timer の発火順にも差が出る。device-paced drain は現在時刻で回す（`stepping.rs:400-405`）。

**修正:** H の publish 可能時刻、未来の block の保持・分割、Stop 時の処理を決める。実際に先行する block を T8・T11 に与え、MA-20 と整合することを確認する。先行の蓄積が無制限の buffering を要求しないことも示す。

### M2 — Major — B の primary root 自体の連続性が未設計

**VERIFIED:** `design.md:80,87,111`。`TM-3,12,16a1,18`（`design/01:135,158,198,213`）。`plan/maintenance/33-facts-bladerf.md:21-36,218` では方向ごとの counter、共通 clock、別 reset が確認され、counter の一致、再設定時の reset、方向間の rate 連動には未確認事項がある。

**反例（INFERRED）:** B の RX を停止して rate を変えたとき、TX が動作中で共通 clock が変わる。新しい RX clock にだけ `estimate` を付けても既存 TX は正確と記録されたままになる。生 counter を primary に使い続ければ `now()` の後退や進み方の変化が `schedule`、`wait_until`、UTC relation に及ぶ。

**修正:** 固定 rate の論理 root、変更境界の単調な接続、変更前後の relation の validity、影響方向の判定を設計する。影響する方向をすべて静止させる必要があれば制約として owner に示す。`drift_uncertainty_ppb=0` は接続後も同じ発振器から正確に進むことを条件にする。変更前の正確さも fake で検証する。

### M3 — Major — 共通の rate key を `cold` にすると X3xx の挙動が変わる

**VERIFIED:** `design.md:8,110,229`。`ezsdr-radio/src/lib.rs:210-223` の宣言は共通。`RS-52`（`design/04:276`）、`SB-16`（`design/03:189`）、`KC-27`（`design/06:358`）。

**反例:** 現在は X3xx の rate 更新が Kernel で拒否される。草案では admission 後に UHD が拒否する。`effective()` と後続 admission の configuration には拒否された値が残る。schedule の拒否段階も変わる。Mock も影響する。

**修正:** 既存 key の class を維持し、変更可能な装置向けに additive な操作を設計することを推す。共通 key を変えるなら X3xx の変更も owner 判断に戻す。Python も `session.py:503-504,653-654` が送信前に rate 設定を拒否するため、B2 に EA-16 の変更と回帰試験を明記する。

### M4 — Major — H の再開と有限 RX、Stop、backpressure の優先順がない

**VERIFIED:** `design.md:73-74,93-99,249`。`RM-16,25,38,43`（`design/07:194,292-295,405,438`）、`SC-20a`（`design/02:237`）。

**反例（INFERRED）:** `radio.rx.samples=1000` の 600 sample 後に欠落。新 segment が 1000 を取り直すと要求を超え、無期限で再開すると次の予約まで壊す。OFF 中の Stop と再開が競合すれば停止後に RX が復活する。新 clock の最初の block が `Full` なら未知の装置欠落と既知の discard が重なる。

**修正:** 自動再開が引き継ぐ有限長の意味、残量、予約・Stop・abort・loss の優先順、最初の block が一つも届かない場合、`Full` 時の flag と count を定める。RM-16・38 も H1 の対象に加え、少なくとも Q1 の適用範囲を K で固定する。`ended_at == origin` も許されるので `:96,258` の「必ず root 上に跳び」は訂正する。

### M5 — Major — H の TX underflow の位置は 32-bit wrap 後に一意でない

**VERIFIED:** `plan/maintenance/33-facts-hackrf.md:48-51,63,115`。`m0_count` は 32-bit byte counter で、20 MS/s なら約 107 秒で一周する。`design.md:104,120-121` は `m0_count / 2` を使う。

**反例:** 120 秒の repeat 後の shortfall を 1 周前の sample に記録し得る。同様に正常終了と underflow の識別も誤る。`ERROR_MISSED_DEADLINE` は通常の shortfall と同じ位置を保証していない。

**修正:** mode ごとの counter 拡張、wrap を見逃さない条件、送出済み量と padding の照合、読取失敗・位置不明時の扱いを H1 の明示的な要件にする。SC-25 の正確な位置を満たせない経路が残れば凍結前に owner へ戻す。Q3 の装置無報告の例外を観測済みの位置不明に流用しない。

### M6 — Major — 混在拒否の証明が Mock と複数 H を覆っていない

**VERIFIED:** UHD の epoch 一致確認は `ezsdr-radio-uhd/src/provider/mod.rs:651-659`。一方、`design.md:189` の「Mock と H は prepare では断られない」は誤り。Mock は `ezsdr-mock-radio/src/lib.rs:549,2821-2826` で stepped、Simulation 必須。device-paced では `coordinator/pipeline.rs:239-248` の KC-2a がさらに早く拒否する。

**反例（INFERRED）:** H 二台を一 binding に収容すれば同じ `set_by` を両方が受け入れられる。別 binding なら binding 固有の epoch の比較で拒否できる。owner Q0 は H＋timed を拒否したが、KL-新3 は H＋H も拒否する。Simulator が Authority の場合は H 自身の root・class 確認が要る。

**修正:** H＋UHD、H＋B、H＋Simulation Authority、H＋Mock、H＋H（同一・別 binding）の表を作る。H の epoch は binding と装置集合を一意に表す。二台と simulator の範囲を owner に確認し、server の事前拒否と直接 Assembly の拒否を別々に試験する。Kernel に radio の判定を入れる必要はない。

### m1 — Minor — Python の精度と例外の説明が強すぎる

**VERIFIED:** `python/ezsdr/session.py:669-694,741-746,1272-1308`、`design/16:88,113,139,145,157`。

`next_at` は最新 clock が生きていて `origin <= start` なら再開後も成功する。旧区間の `start` は拒否する。H の `next_pps` は `Error`。`aligned` と `next_at` は物理的な位相一致を保証できない。長い再開は `CaptureGap` より先に `CaptureTimeout` になり得る。

**修正:** KL と EA-16 の説明を条件付きにする。事前拒否は `ServerError(refused)`、失敗した `connect` は `RunEnded`、成立後の Spec Run の失敗は `RunResult.manifest` の `Failed`。草案 `:133-136` の拒否文には問題の binding を含め、複数 H の決定と揃える。

### m2 — Minor — `stats` と欠落 event の観測方法を決める

**VERIFIED:** `design/04:215,230`、`design/07:116-117,128,285,405`、`design/18:614-618`。event は省略され得る。`stats` は Provider の Manifest section である。

**反例:** 再開前に Stop、または event が配信上限を超えれば、capture に印が無く通常の `RX_OVERFLOW` 件数もゼロになり得る。

**修正:** 未計数の停止・再開成功・再開失敗の件数を H の `stats` に残し、失った sample 数とは分ける。新 kind の source、時刻、`mark_artifact`、末尾だけの欠落を定める。B の無報告はゼロ件と区別する。RM-24 の既存 9 byte は維持する。

### m3 — Minor — 規則文と schema の境界

**VERIFIED:** `design.md:207-228`、`design/02:212-216,507`、`time/domain.rs:174-224`。

TM-13b の例外条件は owner の対象を超えて一般化できる。SC-13 の「全 producer は timestamped」も H では紛らわしい。SC-12 の同一 rate 交換の参照は TM-13f だけである。

**修正:** 推定を許す条件は Vocabulary の明示的な宣言に結び、SC-12・13 の相互参照と §10 の説明を揃える。SC-25 は観測不能の例外が既存の event 義務のどこに掛かるかを明記する。`ClockEstimate` の未知欄拒否、負の幅、宣言先と異なる root、stream/port 両 wire を試す。

## 3. coordinator と時刻変換の照合

| 経路 | VERIFIED と結果 |
|---|---|
| TM-4・終了済み clock | `time/domain.rs:405-419,516-529`。`end` は domain を消さない。変換は `ended_at` を検査しない。旧 clock の未来の tick も算術上は有効で、再開先の同じ sample index を意味しない。 |
| KC-15・16 | `pipeline.rs:757-780,799-832`。T0 は宣言時の ratio による lattice。schedule は T0 基準。20 MS/s で origin が T0＋10,000 ns なら offset 1000 は新 clock の index 800 に相当する。 |
| KC-17・19・24 | `pipeline.rs:350-398,837-880`、`admission.rs:143-149`。timed は一括 admission、開始時 dispatch。`RejectAtPlan` は推定幅を加味せず lead 不足で `Failed { arm }`。TX は live clock に切上げ。 |
| RS-19 | `pipeline.rs:1253-1278`。stream は最新の生きた origin と `now+lead` の最大。交換中に live clock が無ければ origin の下限が消える。capture は output 宛なので別経路。 |
| start・TX lateness | UHD `provider/mod.rs:815-835` は `T0<S` を拒否する。H に自動継承されない。`design/07:150,171-173` の受信開始、送信の移動・drop・PlanViolation を host 基準でどう適用するかを H1 に置く。 |
| Stop・KC-29 | `stepping.rs:492-537,546-567,627-636`。agenda は root 時刻で発火。待機は切上げ、過去なら即時成功、終了すれば `Ended`。sample が届いたことは保証しない。 |
| ending・mark | `ending.rs:157,192-204,483-505`。最初の map の floor から最後の end の ceil まで。区間間の空白も含む。幅による拡張は無く、変換失敗なら全付与。 |
| HD-10 | `ezsdr-sink-capture/src/lib.rs:350-388,408-421,693-719,750-761`。開始前は各 block へ `at` を切上げて比較。開始後は再判定しない。新 clock の先頭から始める capture では leading gap が消える場合がある。 |
| SC-13・continuity | `stream/block.rs:239-247`、`continuity.rs:140-152,211-256`。Q-A の形は通る。carry があれば存在する `lost` の和を採る。常に未知のままとは限らない。 |
| NX-11・12 | `ezsdr-exec-native/src/instant.rs:13-32`、`lib.rs:333-338,443-479`。比較は nominal な有理数で厳密。終了済み clock の timer も残る。device-paced は `until` が到達した pass で発火する。 |

**結論:** 推定幅を比較に使わず nominal timeline を実行の基準とする P+ なら、これらの変換そのものは維持できる。B1・B2・M1 を解く前に coordinator 無変更を VERIFIED とするのは早い。

## 4. 凍結前の最小範囲と test plan

- `ClockEstimate`、stream/port 両 record、TM-13b/d、SC-13、SC-25 は前倒しに賛成。TM-13e と B1 の未知の幅を追加審議する。`TM-16b`、別 root、専用 flag、旧 hot payload の変更は不要。
- schema 3 本は妥当（`schemas/manifest.v1.json:2354`、`schemas/server/reply_frame.v1.json:3118`、`schemas/sample_clock_record.v1.json:224`）。未知の幅の決定後に shape を固定する。
- **T1–T2:** 比較用 stream に別の互いに素な分子を使い、H を LCM から外す誤りを捕捉する。T2 は dispatch 時刻と Action の `at` を区別する。
- **T3–T4:** 端数、origin 前、lead 境界、遅い `send` と `repeat`、live clock の空白、B の交換前後を追加。`requested_at` は timed かつ切上げた場合だけ。
- **T5–T6:** mark の開始・終了・空白・省略、旧 clock の horizon、予約 Stop と Run 終了を追加。WallAuthority の到達条件は `now >= target`。
- **T7・T12:** capture が再開をまたぐ場合、`at` が空白内・新 origin・旧 clock の場合、`Full`・DropCarry・末尾停止を分ける。T12 は builder の結果に加え Producer の header を直接検査する（OV-3）。
- **T8・T11:** MA-20 の未来出力、旧 timer、実際の parameter 値、decimation、二段伝播を検査する。拒否されないだけでは弱い。
- **T9–T10:** 推定値の round trip に加え実際の schema、status、Manifest、登録失敗後の registry、幅の未知、推定誤差の境界を検査する。
- H/B の混在、X3xx の class・拒否・effective 不変、Python の例外、長時間 TX wrap は別の試験群が必要。B の clock 交換を含める段は identity・lifecycle・deadline に触れるので risky とする。

**最終判定 — FAIL**