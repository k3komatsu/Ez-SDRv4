# RX-2 独立 step-end code review

**モデル** Codex（GPT-6 系。Astra の具体的なモデル ID はこのセッションでは確認できません）  
**対象** `work/rx2`、`537e83a3..d99fa096`、4 commits。読み取り専用の静的レビュー。build・test・git write は未実施。

## 1. 実装を読む前に固定した故障シナリオ

| # | 操作列 | 確認する結果 |
|---|---|---|
| S1 | 2 stream の bound、Stop、overrun が同時刻 | cut 後に録っている stream だけが fault を受ける |
| S2 | 長い readout の後ろに B、C を予約し、B を Stop | booking order と固定した ready を維持 |
| S3 | 最終 block の期限直前・同時・直後に orderly end | 配信済みと `RX_UNREAD` が重複しない |
| S4 | readout 途中の abort → cleanup | 後続 block、tail、wakeup が残らない |
| S5 | readout と別 segment の record 中に device loss | loss 以前の配信を保持し、以後は停止 |
| S6 | 同一 radio に host RX と Replay RX を混在させる | radio-wide selector の制約を維持 |
| S7 | 1/10 GbE、1/2 port、DRAM 上限と alignment の境界 | 実機の制約と宣言値が一致 |
| S8 | 長い record を Python の既定 timeout で待つ | 利用者が必要な操作と待ち時間を判断できる |

## 2. Findings

### M1 — Major — 先行予約の消滅で、後続 readout が過去に実行された扱いになる

`crates/ezsdr-mock-radio/src/rx_replay.rs:151–175, 201–220, 294–295`  
`crates/ezsdr-radio/tests/generator/ref_replay.rs:260–283`

**VERIFIED（コード追跡）** `rx_readout_queue` は現在の plan と最後に完了した `readout_free_at` から列を作り直す。先行予約が sample 0 の cut で消えた時刻は残らない。

具体例は 10 GbE、2 stream、時刻は T0 基準。

1. s0 の A を `at=100 ms` で先に予約。
2. s1 の B を後から予約。200 MS/s、4,000,000 samples、origin 10 ms、cut 30 ms。
3. B は A の後ろで待つ。B 単独なら E は約 36.020 ms、16 MB の readout は 45 ms、終了は約 81.020 ms。
4. 100 ms で A に Stop。A は sample 0 で plan から消える。
5. B の終了が約 81.020 ms に再計算され、100 ms の一回の `deliver_readouts` が **2,000 block 全部**を出す。`last_readout_end` も過去の値になる。

予約順を守る実機が 100 ms まで発行できなかった読み出しを、その時点で完了することはできない。後続 start の ready、link drop、Run end の unread も変わる。§59 に抵触する。

参照モデルも `max(now, start + readout(...))` で過去の期限を同じ時刻に集めるため、この誤りを検出できない。

**修正案** 先行予約が取り消されて初めて進める readout に、その解放時刻を開始の下限として残す。既に開始した readout は動かさない。RM-40 にこの条件を明記し、上記の列で最初の block、最終 block、次の ready、途中の orderly end を独立に検査する。

### M2 — Major — 同じ f の別 round では A′ の Stop 優先が成立しない

`crates/ezsdr-mock-radio/src/lib.rs:1268–1280, 3213–3223, 3856–3888`  
`crates/ezsdr-kernel/src/coordinator/stepping.rs:492–500`、`pipeline.rs:1130–1142`  
`design/07-radio-model.md:302`

**VERIFIED（コード追跡）** KC-21 では Session の各 submission が現在時刻で round を実行する。同じ tick に複数の round が存在できる。

- s0、s1 とも 1 MS/s、3,000 samples を録る。
- `advance_to(f)` で sample 1,000 の overrun が s0 に当たり、`resolved = true` になる。
- 時刻を進めず Session から s0 の Stop を送る。
- s0 は 998 samples と overflow 2、s1 は 3,000 samples となる。A′ の文面から期待する s0 の 1,000 samples、s1 の 998 samples とは異なる。

既存の `mock_layout/rx_replay.rs:661` は Stop を最初の `step(f)` より前に投入する。`against_model.rs:83–91` も同じ時刻の操作をまとめるので、別 round を検査しない。

**修正案** この反例を owner に戻す。A′ を同じ fault 処理までに受け取った Stop に限定するなら、RM-25、MR-21 にその境界を書き、両方の round 順を host と Replay で固定する。全 round に適用するなら fault 確定時点の設計が必要。既決の A′ をレビュー側で変更しない。

### M3 — Major — KL 草案が現在の Python 利用者に必要な制約を欠く

`KNOWN_LIMITATIONS.md:321–327`、`python/ezsdr/session.py:635–671, 746–751`  
`plan/phase8c/02-rx-replay.md:149–153, 492–505`、`brief.md:140–142`

**VERIFIED** `Rx.start()` は `params: {}` を送るため、現状の Python API では Replay の record を開始できない。先に送った gain 等は staged のまま残る。T0 からの自動受信もなく、`capture()` は既定の `n / rate + 1` 秒で timeout する。

KL 草案にはこの制約も、owner が Q-A、Q-B、Q5′、Q6 で指定した利用上の制約の大部分もない。また「Run ends で RX_UNREAD」は abort・loss まで含むように読める。

**修正案** RX-5 までの Python 制約、staged 値、有限 record と上限、record 後の配信、予約順の待ち、`Block` を含む discard、orderly end だけの unread、必要な `duration` と明示 timeout を記載する。raw protocol で利用可能な範囲を明記する。Python 実装自体は RX-5 のままでよい。

### m1 — Minor — orderly end の tail 順が MR-46 の文面と異なる

`crates/ezsdr-mock-radio/src/lib.rs:1990–1997`、`rx_replay.rs:301–305`  
`design/09-mock-radio.md:277`、`ref_replay.rs:495–500, 528–529`

s1 の A、s0 の B の順で予約し、どちらも未配信で orderly end。実装は s0 → s1 の順に `RX_UNREAD` を発行する。MR-46 は booking order と書く。参照モデルも stream 順に作り、比較前に sort する。

**修正案** radio 全体の booking order で各 queue の先頭を取り出す。意図が stream 内だけなら MR-46 の適用範囲を明記する。逆順予約の control event を sort せず検査する。

### m2 — Minor — RM-40 の実機と Mock の時間関係が逆

`design/07-radio-model.md:439`、`crates/ezsdr-radio/tests/replay.rs:927–938`

仕様末尾の “every real block no earlier than the Mock's” は、test の `done <= mock_first_block` および owner の Q-C と逆。例えば 1 MiB の実測 1.630 ms は Mock の固定費 5 ms より短い。

**修正案** 通常の成功時に、測定条件下で実機の chunk 完了が Mock の当該 block 期限以下だった、と書く。retry と未測定条件は分ける。

### m3 — Minor — readout queue の再構築が予約数に対して二次になる

`crates/ezsdr-mock-radio/src/rx_replay.rs:151–175, 196–218`

将来の予約が N 件あると、schedule の各要素に `booked.iter().find(...)` を実行するため O(N²)。長い readout の各 block と wakeup で繰り返す。

**修正案** `order → stream` の対応を一度作るか、schedule の結果と予約を order 順に対応付ける。`map_or(0, ...)` による不整合の s0 への帰属も除く。永続的な第二の queue は不要。

### m4 — Minor — randomized layer が一部の誤った観測結果を通す

`crates/ezsdr-mock-radio/tests/mock_layout/rx_replay/against_model.rs:111–123, 149–165`

`DeviceLost` を別種の `Err` に変えても `failed` は真になる。`RX_OVERFLOW` の cause を sequence に変えても `lost` だけの比較は通る。SampleClock の event は domain を落として sample index だけ比較するため、別 segment の同じ index も通る。

**修正案** `ModuleErrorKind::DeviceLost`、overflow cause、event の domain に対応する segment origin を比較対象に加える。test plan §5.1 の `values` も検査する。

## 3. その他の確認結果

- **VERIFIED** RM-12 の拒否順、port 数、TX 優先の share、alignment 2、radio-wide selector、UR-5 の早期拒否は整合。S6 の混在は selector で表現できない。
- **VERIFIED** `Readout` が segment を所有する分離、record 時の code 計算、overrun 後の停止、Full の P 更新、abort・loss の tail 抑止は妥当。2c の分離は維持してよい。
- **VERIFIED** RX-0 の再測定では spp 2,032、R3a 9/9、chunk 方式の R10 12/12。10 GbE の 400 MB/s、5 ms、1 MiB は採用値と一致する。
- **INFERRED** 1 GbE の 80 MB/s、15 ms、256 KiB、2 port の交互読み、overrun 後の sweep。既決の RX-4 確認事項として扱う。
- 参照モデルの算術と timeline は独立性がある。一方、M1 の時間の扱いと M2 の round のまとめ方は実装と共通の盲点になっている。

**Blocking 0 / Major 3 / Minor 4**

**FAIL**