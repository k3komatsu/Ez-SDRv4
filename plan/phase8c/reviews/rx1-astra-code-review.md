# RX-1 独立 step-end code review

**Model:** GPT-6（Codex）  
**対象:** `work/rx1` の `git diff main` 全体、関連する既存コード、spec 07・09・18、brief・test plan の再確認事項。  
**方法:** 読み取り専用の静的レビュー。ビルド、テスト実行、mutation、Git 書き込みは行っていない。

## 1. 先に立てた故障シナリオ

| # | 操作列 | 期待 |
|---|---|---|
| F1 | 有限 A → cold 変更 → B 予約 → A を早期 Stop | B の床は固定、origin は再計算。cold は B だけに適用 |
| F2 | 上限直前で同じ sample に丸まる Stop／上限ちょうどの Stop → LateCommand | 前者は stop-late、後者は missed start |
| F3 | LateCommand → T1 が上限の直前・同時・直後 | 直前は残り 1 sample を受信。同時以降は再発行なし |
| F4 | 2 channel の A で overrun → gap が上限を横断 → B | tail は A の上限まで。B に gap を持ち越さない |
| F5 | 2 stream の一方が上限到達 → device loss → 受信中の LateCommand が戻る | loss 後の restart・誤った missed-start 通知なし |
| F6 | 未開始の有限 A → 上限前後で abort → Shutdown 到着前に owner が動く | 上限前は行なし、以後は行を保持。新規 start なし |
| F7 | orderly Run end → Shutdown 前に LateCommand | restart せず stop-late。clock と行が整合 |
| F8 | 不正な samples／構成拒否 → 有限 halt 中に B → Stop | 不正予約は無変更。構成拒否の halt と B の再計算が整合 |

## 2. Findings

### Major 1 — 上限到達後の device loss を missed start と誤判定する

`crates/ezsdr-radio-uhd/src/provider/rx.rs:591-595,645-662`  
`crates/ezsdr-radio-uhd/src/provider/core.rs:286-293,687,1255-1258`

**F5。VERIFIED（コード経路）。**

- A の `n=2`、origin 25 ms、上限 25.002 ms。`rx_recv` 中の 26 ms に別 thread が device loss を publish、その後 `LateCommand` が戻る。
- `Streams::end` は `ended=true` を置くが、`streams.stop` は `None` のまま。上限が先に効いた A は `ends_at_bound()` が true のまま。
- そのため `LATE_COMMAND` が発行される。UR-17 の「no end of the Run is booked」に反する。device gate が防ぐのは装置呼び出しだけ。

**修正:** `ends_at_bound() && !streams.ended` で判定する。`rx.rs:6385` の loss test に有限 A の上限直前・同時・直後を追加し、`LATE_COMMAND` 0、restart 0、`rx_stop_late` 1 を確認する。brief の `streams.stop` 指定ではこのケースを覆えない。

### Major 2 — missed start の再発行後、上限を越える長さを `rx_recv` に要求する

`crates/ezsdr-radio-uhd/src/provider/rx.rs:551-557,665-677,5437-5443`

**F3。VERIFIED（要求長）、実機での追加待ち時間は INFERRED。**

- U2 の `n=20_001`、origin 25 ms、T1 45 ms の場合、再発行位置は sample 20,000。残りは 1 sample。
- `restart_result` は `Armed { at: T1 }` を設定するが、`recv_len()` は `stream.read=0` から残量を計算する。従って rig では 2,000 samples を要求する。
- publish 時の切り詰めは正しいが、UR-17 の要求長制限に違反し、短い segment の終了と次の開始を遅らせ得る。
- U2 は `rx.receive(samples(restart, 1))` を直接注入するため影響を検出できない。

**修正:** 再発行後の要求開始位置に、既存の `Armed.at` から得た index と `read` の大きい方を使う。gap 計算用の `read`、`expected` は保持する。U2 の境界ケースで `recv_len()==1` と実際の device 要求長を assert する。

### Major 3 — abort 後に、未開始で上限を過ぎた segment を新たに開始できる

`crates/ezsdr-radio-uhd/src/provider/rx.rs:230-243,427-454,485,5541-5565`  
`crates/ezsdr-radio-uhd/src/provider/mod.rs:940-967`

**F6。VERIFIED（コード経路）。**

- U5(b) の未開始 A を上限後に abort。再確認の決定どおり A は plan に残る。
- `Provider::stop` は End を予約してから control・TX を join し、その後 RX に Shutdown を送る。
- この間に idle の RX owner が `turn()` を実行すると、`terminate` は未設定で `begin()` は残った A を選択する。configure と過去時刻への `rx_start` が可能。続く `follow` で止まっても装置呼び出しは済んでいる。
- configure が拒否された場合は `refuse_segment` が A を plan から除外し、保持すべき行も消し得る。
- U5 は `end_streams` の直後に `record` しており、owner を動かしていない。

**修正:** `begin()` が次の segment を選ぶ `streams` lock 内で、既に `Provider::stop(Abort)` が予約済みなら新規開始を禁止する。既に読んだ開始の UR-25 の窓は維持する。実際の `streams.stop` を設定し、Shutdown を遅らせた U5(b) で configure・start の増分 0、行保持、clock 未登録を確認する。

### Minor 1 — RM-21 に v2-2′ と矛盾する旧規則が残る

`design/07-radio-model.md:271-273,292`  
`crates/ezsdr-radio/src/staging.rs:126,2532-2534`

**F1。VERIFIED。** RM-21 に “a booked start is never revised to an earlier origin” が残る。A の早期 Stop で B が 140 ms から 125 ms に移る実装・RM-25・owner 決定と矛盾する。

**修正:** 固定されるのは予約時の effective instant `e` と明記し、origin の再計算は RM-25 を参照する。`staging` の doc も合わせる。

### Minor 2 — streaming 拒否の案内が、予約済みの後続 start に対して不十分

`crates/ezsdr-radio/src/staging.rs:142-143`  
`crates/ezsdr-acceptance/tests/parity.rs:5518-5539`

**F1 の派生。** 有限 A の後に上限なし B を予約し、さらに C を要求すると拒否される。案内どおり即座に Stop → C としても、Stop が A を切るだけで B は予約に残り、C は再び拒否される。

**修正:** 上限なしの予約済み start も streaming に含むことと、後続の予約が効く前の Stop では解消しないことを案内する。文面は owner 判断を経て parity の期待値も更新する。

### Minor 3 — parity P5 が s1 の実際の clock 終了を検証していない

`crates/ezsdr-acceptance/tests/parity.rs:5371,5612-5635`

**F5 の派生。** s0 の上限で誤って s1 の SampleClock を終了しても、s1 の `segments` 行が device Stop の 61 ms を示せば C3 は通る。さらに両 stream が同一 rate なので ratio の取り違えも検出できない。

**修正:** 両 Provider の s1 の登録 clock を直接調べ、終了が 61 ms であることを assert する。異なる rate のケースは各 Provider の実際の受付 tick から期待 sample を計算する。

### Minor 4 — `START_RX` の公開 doc が無効な target を案内する

`crates/ezsdr-radio/src/lib.rs:38-40`

**F8 の派生。** doc に従い `<device>/rx` を指定すると、両 Provider で拒否される。

**修正:** `<device>/rx/s<k>` に直し、Stop 後に加えて有限 segment の後にも予約できる旨を記す。

## 3. その他の確認結果

- **共有規則:** `bound` の所有、同時刻の優先順位、早期 cut での消滅、`made` の horizon、仮の halt、parser は `ezsdr-radio` に集約されている。Provider に上限の複合状態を追加していない。
- **Lock order:** 新しい LateCommand の `chain → streams` は既存の `follow` と一致。判定後に lock を解放してから event・device 操作へ進む。追加箇所に lock inversion は見当たらない。
- **Cursor 修正:** 成功した begin だけで cursor を進め、消えた start の終了時に復元する方針は妥当。拒否された有限 halt 中の再計画を unit test と seed 250 で固定している。
- **Mock parity:** 通常の有限 cut、Stop、cold snapshot、overrun tail、同時刻 fault の振り分け、パラメータ拒否で Mock だけが緩い受理条件は見当たらない。
- **Test quality:** 独立した bound event の処理、固定値ケース、prune 同値性、各 differential layer は有効。上記の lifecycle と device 要求長には観測の穴が残る。
- **実機:** 1 sample・奇数長の実機動作は INFERRED のまま。RX-5 の bench 対象とする段分けは妥当。

**集計:** Blocking 0、Major 3、Minor 4。

**FAIL**