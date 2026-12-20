モデル：GPT-6（Codex）  
対象：`work/untimed-k`、`origin/main..c97a12d5`（K1・K2）  
独立した read-only review。編集、build、test、mutation、Git 書き込みは行っていない。

## 1. 先に置いた失敗シナリオ

| # | 操作列 | 検出したい故障 |
|---|---|---|
| S1 | X3xx／Mock の RX・TX を登録 → end → Manifest を serialize | `estimate:null` の追加による既存 JSON・hash の変化 |
| S2 | 推定時計の record を旧 reader、現行 reader、schema validator に渡す | 不正な形の受理、推定情報の黙殺 |
| S3 | absent、`null`、`{}`、配列、重複鍵、2^64 を両 owner で往復 | 推定と通常時計の混同、decoder と schema の不一致 |
| S4 | A を publish → end → B を登録 → 遅れて A を gate／decimator が消費 | 最新 record の誤参照、estimate の取り違え |
| S5 | HackRF の欠落 → 再開 → `Full` または drop → capture | `lost` の捏造、restart の消失、map の誤結合 |
| S6 | 速い水晶で publish 待ち → 再開判断の前後で Stop | Stop 後の登録、未終了 clock、終了待ちの停止 |
| S7 | 3 schema の再生成 → 未対応版 Manifest／protocol を入力 | freeze 対象の漏れ、旧版としての誤読 |

## 2. Findings

### Major 1 — 外側の record が新しい8要素の配列を受理する

`crates/ezsdr-kernel/src/time/domain.rs:222–250,254–274`  
`crates/ezsdr-kernel/tests/time_model.rs:871–908`

有効な stream record の各値を宣言順に並べ、最後に `{}` を置いた次の JSON 配列を渡す。

```text
[stream, domain, root, ratio, origin, ended_at, nominal_rate, {}]
```

`ClockEstimate` 自体の `deserialize_map` は正しい。しかし `StreamWire` と `PortWire` は通常の named struct の derive であり、`visit_seq` を持つ。外側の untagged enum は newtype variant なので、その Deserialize を呼ぶ。

固定版 serde_derive の `de/struct_.rs:70–92` と serde の `private/de.rs:2349–2362` で経路を確認した。従来の7要素問題に加え、今回初めて8要素の配列が有効になる。schema は object を要求し、この入力を拒否する。T10 は `estimate` の値だけを置換するため検出できない。

**修正**：record の外側も `deserialize_map` に限定する。`MapAccessDeserializer` から既存 wire に委譲すれば、重複鍵の検出を維持できる。両 owner の7要素・8要素配列を拒否する test と mutation row を追加する。既存の `TimePoint` 等の内部表現の問題とは切り分けられる。

### Major 2 — drift の保証で経過時間の基準が曖昧で、遅い fake が保証を超える

`design/01-time-model.md:174`  
`crates/ezsdr-kernel/tests/untimed.rs:19–20,285–290`  
`crates/ezsdr-kernel/tests/support/untimed.rs:25–29`

T13(s) は公称 1 kS/s、実効 950 S/s で、`drift_uncertainty_ppb = 50_000_000` を記録する。

sample 190 の SampleClock 上の経過は 190 ms、実際の経過は 200 ms。差は 10 ms になる。reader が record から計算できる公称経過時間を `d` とすると、保証幅は `0.05 ms + 190 ms × 0.05 = 9.55 ms` しかない。

実際の経過時間を分母にすれば成立するが、TM-13d の現在の文ではこの二つの解釈を区別できない。Q-C の「書くなら保証」に関わる凍結事項である。

**修正**：TM-13d に `d` の定義と `uncertainty_ticks + ceil(d × ppb / 10^9)` を明記する。SampleClock の root 上の経過を使うなら、−5% の fake は少なくとも `52_631_579 ppb` とするか drift 欄を省略する。非対称な正負の rate 誤差を純粋な算術 test で固定する。

### Minor 1 — T10 の仕様表が schema の上限検査を過大に述べている

`design/01-time-model.md:326`  
`crates/ezsdr-kernel/tests/time_model.rs:880,894–905,964–969`

2^64 の整数 literal を、任意精度整数を扱う validator に渡す。schema に `maximum` がなく、`format: uint64` を annotation として扱えば受理される。現在の evaluator は `is_i64() || is_u64()` で拒否している。

dispositions #2 の判断は妥当だが、仕様表の「too-large integers ... refused by both decoder and schema」はその判断と一致しない。

**修正**：上限拒否は decoder の assertion、schema は `format` と `minimum` の構造検査、と表に明記する。今回だけ `maximum` を追加する必要はない。

### Minor 2 — K2-21 の検出が worker の起床時刻に依存する

`crates/ezsdr-kernel/tests/support/untimed.rs:209`  
`crates/ezsdr-kernel/tests/untimed.rs:284–290`  
`plan/maintenance/tools/mutations.json:57662–57669`

K2-21 は `n-k` を `n-span.next` に変える。遅い水晶で端数の sample を観測すれば殺せる。一方、負荷で worker の初回処理が約316 msまで遅れ、`n=300` で30 block をまとめて publish した直後に Stop が勝つと、mutant も `held_max=0` になり得る。速い側の assertion は再開が早過ぎても通る。

**修正**：保持量の計算を純関数に切り出し、例えば `n=18, k=19, next=10` で 0 を要求する決定的な test に K2-21 を付ける。T13 は配線と再開の確認に残す。

### Minor 3 — T13 は実際に link に publish したことを保証しない

`crates/ezsdr-kernel/tests/support/untimed.rs:199–206,368–375`  
`crates/ezsdr-kernel/tests/untimed.rs:137–148,233–240`

`StreamOut` の抽出が壊れて links が空になっても、初期値 `Accepted` で `fake:pub` が記録される。T13 の A1〜A6 は Sink の受信を一度も要求しないため通り得る。

**修正**：この rig の出力 link が一本であることを prepare で検査し、T13 の待機条件に `rec:block:` の受信を最低一件加える。全 block の受信を要求する必要はない。

### Minor 4 — 実際の HackRF TX が使う `{}` を admission の双子で試していない

`crates/ezsdr-kernel/tests/coordinator.rs:636–637,674,798`

T2(a)・T3 の計画は `{}`。実装は `uncertainty_ticks: Some(7)` を使う。将来、開始幅がない推定時計だけを拒否する変更が入ると、現在の schedule／burst test は通ってしまう。

**修正**：TX の双子は `ClockEstimate::default()` を使い、登録 record が `Some(default)` であることも assert する。RX の幅付きの例は維持する。

## 3. その他の確認結果

- **VERIFIED — timed devices**：両 wire の `skip_serializing_if` と既存 field 順を維持。通常登録は `None` を渡す。既存の stream record の byte 比較も有効。X3xx／Mock の production 経路に変更はない。
- **VERIFIED — reader**：旧 strict reader は新しい `estimate` を unknown field として拒否する。現行の `null` は absent、`{}` は `Some(default)`。inner object の未知鍵・重複鍵の拒否も正しい。
- **VERIFIED — freeze**：3 schema の `ClockEstimate` 定義は同一。新欄と関連 description を除く構造は `origin/main` と一致した。`Manifest::from_json` の版検査、server の protocol 拒否、両 `schema_freeze` の対象は維持されている。
- **VERIFIED — coordinator**：KC-15 の lattice、KC-16 の T0 基準、KC-24 の admission、RS-19 の再開窓、RS-30 の半開区間、KC-29 の終了済み時計の変換に `estimate` 分岐は不要と判断する。
- **VERIFIED — stream**：port は domain id で入力 record を引く。SC-13 の origin での `lost` 省略、`Full` 後の既知の跳び、drop carry、HD-10 の二つの map は整合する。
- **VERIFIED — Stop**：再開判断と登録は同一 lock 内。両 gate と join は lock 外。停止側が先なら登録しない。登録側が先なら未 publish の clock を origin で終了する。
- **VERIFIED — mutation**：新規39行と PD2-10 の anchor、追加 anchor、対象 test 名の一意性を確認した。K2-21 以外は対応する誤動作を assertion で検出できると静的に判断する。実際の kill 結果は未確認。
- **DA-1／UX**：radio の cold update の事実を RM-21 に移した判断は適切。SC-25 の観測不能な underflow の例外も自己原因の報告義務を残している。TM-13b の publish 後に始まる pass という限定も正しい。

Blocking 0、Major 2、Minor 4。特に wire の受理範囲と drift の保証の意味は v4.0 freeze 前に閉じたい。coordinator の変更が必要という証拠は見つからなかった。

**FAIL**