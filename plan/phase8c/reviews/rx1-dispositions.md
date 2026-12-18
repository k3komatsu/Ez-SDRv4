# RX-1 plan review の処分（brief v2，test plan v2）

対象：`rx1-plan-astra.md`（Astra medium，FAIL：B1，B2，M1〜M6，m1），`rx1-plan-neon.md`（Neon，FAIL：B1〜B3，M1，M2，m1）．依頼の前提の変化（頭の着地 `d2fe8b1e`，owner 決定 v2-2′ `6ab0fd96`）も行にした．
確かめは main `6ab0fd96` の tree を読んで行った（build と test は走らせていない）．二人が同じことを言う所は一つの行にまとめた．処分は 採る／退ける／後へ．「採る（直し方は変える）」は，指摘の問題は認め，直し方だけを変えたもの．

| # | 指摘 | 出所 | 処分 | 確かめ（file:line）と理由 | 直した所 |
|---|---|---|---|---|---|
| D1 | `ends_at_bound()`（`cut == bound`）は，上限と同じ sample に丸まる Stop／`Provider::stop` を自分の上限と誤る．`rx.rs:589` は refresh せずに古い cut を読み，`rx_recv` 中の Stop の `rx_stop_late` に古い上限を書く．v1 §5 の「害はない」は誤り | Neon B1，Astra M2 | 採る（直し方は変える） | 確かめた：`sample_at_or_after` は `(instant(n−1), instant(n)]` を n にする（timeline.rs:154-158），v1 の `cut()` は上限を消さない（timeline.rs:488-506），`rx.rs:589-590` は `chain.cut()` だけを読む，`Streams::changed` は RX の chain を動かさない（core.rs:821-833），`Provider::stop` は `streams.stop` を置いて（mod.rs:943）から tx を join し，Shutdown（mod.rs:963）はその後．Neon の `Segment.ended_by_bound: bool` は `bound` と二重になり食い違いうる（合成の状態）ので採らず，`State::cut` で `bound = None` にする（§6.2「上限は segment と一緒に消える」）．述語は refresh の後の `ends_at_bound() && streams.stop.is_none()`．Neon の案の `!end_now && terminate.is_none()` は入れない：`try_end` は必ず stream を終える（rx.rs:309-364），`terminate` は `streams.stop` の後にしか来ない，channel が切れた道は `command(Abort)` が `end_now` を置いて `try_end` する（rx.rs:206，303）．届かない状態の確かめは殺せない mutation を作るだけ | brief §1.3，§2 #10，§5，§3 S17d．test plan T3（丸めと同じ時刻），U4，RX1-14／14b／16／19 |
| D2 | U4 に「recv 中の Stop」「End は記録済みで Shutdown はまだ」「同じ sample に丸まる Stop」を足し，device の restart の呼び出しの数まで見る | Astra M2，Neon B1 | 採る | D1 と同じ | U4 (a)〜(e)（`rx_start` の呼び出しを assert） |
| D3 | `LateCommand` の判定の lock の順，最新の plan，restart の admission の判定点を brief に書く | Astra M2 | 採る | 判定は一度，chain→streams（`follow` と同じ：rx.rs:215-224）．その後の Stop は今の UR-17 の窓（spec 18 UR-17「no `Stop` … is promised read within `w`」）と同じで，次の `follow` が切る．admission（rx.rs:640-647）は変えない | brief §5 |
| D4 | S5b′ が e と origin を混同している（VERIFIED は誤り）．x3xx では origin が最大 15 ms 前へ寄る | Astra M1，Neon B2 | 採る | `begin`（timeline.rs:520-533）は replan のたびに前の cut から origin を作る．owner 決定 v2-2′（02-rx-replay.md §6.2）がこの読みに決めた | brief §1.7，§3 S5／S5b′．test plan T3（数を固定），M2，P2 |
| D5 | M4／G2 の「fault の行も event もない」は MR-20 と矛盾 | Astra B1 | 採る | `design/09-mock-radio.md:167`（MR-20），Mock `lib.rs:929-938`（当たらない fault も `record_fault(index, 0)`），`lib.rs:916-925`（最も若い番号の走る stream に当たる）．production を v1 の期待に合わせない | brief §3 G2．test plan M4 |
| D6 | U2 の n＝4 999 は lead 10 ms では成り立たず，いつも S17c になる | Astra B2，Neon M2(1) | 採る | `x3xx.rs:440`（`rx_start_lead_ns` 10 ms），`rx.rs:623-626`（T1＝`lattice(now＋lead)`）．rig の数は `ur_25_a_refused_segment_is_booked_by_uhd_rx`（rx.rs:5249：Stop 10 ms，start 15 ms → origin 25 ms） | U2：n＝20 001，O＝25 ms，now＝26 ms，T1＝36 ms，i1＝11 000．`O < T1 < instant(n)` を前提として assert．境の三行（T1＝`instant(n−1)`，`instant(n)`，その次） |
| D7 | `lost` の除数は bound でなく 1 sample の tick | Astra B2 | 採る | v1 の `(T1−O)/n` は n を上限と読める書き方だった | U2 |
| D8 | U3 に `segments` の行の `ended_at`，clock がないこと，`stats.rx_stops_late` を足す | Neon M2(2) | 採る | `core/records.rs:11`（`rx_stop_late` を自動で数える），clock は最初の block で登録（rx.rs:736-738） | U3 |
| D9 | `Op::StartRx` に field を足すと網羅の pattern が 1a で compile しない | Neon B3(1)，Astra M6 | 採る | Mock `tests/timeline.rs:93` と `control/differential.rs:196` は `Op::StartRx { at }`．generator 自身の `schedule` の `Op::StartRx { at: Some(ns) }` も．他の consumer（層 1 :936，:975，層 3 :92，:1215）は `{ .. }` で通る | brief §2 #5 |
| D10 | 1a／1b が既存の mutation の anchor を壊す | Astra M6 | 採る | `mutations.json` を scan した：P357，I145-21（control.rs:554），N47S3-20／38／39（core.rs:650），P469，N47S3-41，N47S3-09（timeline.rs:260-261），P1269（rx.rs:589），I145-26（core.rs:643）．他は実装が同じ行を変えたときだけ | brief §2 #7．test plan §9.2 |
| D11 | 各 sub-step で `rules.py --base` と workspace の compile と test | Astra M6 | 採る | path で generator を読む crate が三つある | brief §8．test plan §10 |
| D12 | 1c は受理の条件と起きる時刻を変えるので，review は Opus＋Neon | Astra M6 | 採る | AGENTS.md §9 step 5（振る舞いを変える sub-step） | brief §8 |
| D13 | uhd-control の層（`control/differential.rs`）が test plan にない．層 3 は oracle の items を直接入れるので，control の parse，床，refuse の誤りが見えない | Neon B3(2)，Astra M5 | 採る | `rx/differential.rs:1190-1219`（`Ev::Book` で items を入れ，refuse された start を先に除く） | test plan §6.2．層 3 の役は owner の実行に限る（§6.3） |
| D14 | 層 2 の `expect()` は plan の cut をそのまま clock の終わりにするので，上限の時刻が HORIZON（T0＋1 s）を越えると落ちる | Neon B3(3) | 採る（直し方は変える） | 確かめた：`expect()` は `clocks()`（Mock tests/timeline.rs:449）に plan の segment を渡す．Neon の案（`made(HORIZON)` で作る）は期待の式に時刻の比較を入れる．代わりに generator が列の上限の和を抑え（T0＋0.9 s に収める），T6 で確かめ，層 2 と uhd-control の層に層 3 と同じ「horizon を越える列」の確かめ（`rx/differential.rs:424-425`）を置く．期待の式は変えない | test plan §2，T6，§6.1，§6.2 |
| D15 | 参照 model：最後の item の後ろの上限まで消化すると `bound_end()` が None になる．Stop で切られた segment の上限の event が残る．T2 の `expected_handed` は refuse された仮の segment の上限を見られない | Neon M1 | 採る | 今の `expected_handed`（tests/timeline.rs:322-352）は `full.plan` だけを読む | test plan §1（止める所，古い event，出力のときだけ当てる），T2 |
| D16 | 生成に `delivered`，abort，同じ時刻の seq，refuse の後の再予約がなく，T1 の abort の差分が保証されない．coverage の下限を置く | Astra M5 | 採る（層 1 で） | generator の `items()` は `delivered: None`（generator/mod.rs:196），End は loss の `abort: false`（:188）．層 2・3 では delivered は Provider が出し，abort は層 3 の `Provider::stop(Abort)` がある．よって層 1 の T1 だけで別の `Rng` から引く | test plan T1（引きと coverage） |
| D17 | E3，G3，有限の configure の refuse（M4）を UHD の rig で確かめる | Astra M3，Neon M2(3) | 採る | E3：rx.rs:294-304，366-369，891-899（abort の床と予定の cut），G3：Mock lib.rs:765-788，UHD rx.rs:411-425，M4：rx.rs:436-470，540-552 | test plan U8（loss の報告あり／なし，F6），U9，U10．Mock は M4（G3），M5（E3） |
| D18 | `i64::MAX` を Mock，UHD，parity で（kind は `command`，snapshot を残さない） | Neon M2(3)，Astra（EA-16 の段） | 採る | UHD `core.rs:650`（kind），`control.rs:554-556`（予約されたときだけ configs），Mock `lib.rs:2027-2031`（予約の後だけ snapshot） | brief §3 X1．test plan T3，U6，M3，P4 |
| D19 | parity の helper では宣言した parity を測れない（`ended_at` がない，`rx/s0` と比 200 に固定，fault の行は Mock だけ）．P3 は両方の event を直接比べ，C2／C3／S5c に UHD の側を足す | Astra M4，Neon M2(3) | 採る | parity.rs:876-891（`segment_rows`），1502-1507（`clock_end_samples`），1134-1140（`assert_fault_rows`），1947-1954（`rx_two` の s0 は 2 MS/s） | test plan §7（helper 二つ，P1〜P5．S5b′ と S5c は P2，C2 と C3 は P5） |
| D20 | U4 の作り方では `RX1-16`（`end_now`／`terminate` の確かめを消す）が生き残る | Neon M2(4) | 採る | D1 で述語を `streams.stop` に替えた．`ends_at_bound()` が真のまま `streams.stop` だけが効く U4 (d) で殺す | test plan §9.1 RX1-16 |
| D21 | spec の更新先：UR-25（18:482）に今の e の式がある．MR-29 の効く時刻の文も | Astra m1 | 採る | `design/18-uhd-radio.md:482`，`design/09-mock-radio.md:204`．RM-25 の効く時刻の文（07:291）も同じ | brief §9 |
| D22 | S5c の「装置は B の始まりまで触らない」は強すぎる | Astra m1 | 採る | `rx.rs:463-495` は origin の前に configure する | brief §3 S5c（予約のときに装置の呼び出しはない，A は変わらない，B の configure で入る） |
| D23 | Mock の `schedule_wakeup` は `rx.next >= cut && !rx.ended` で，`v_of(origin, ratio, cut)` に起きる | Neon m1 | 採る | 今は `rx.next < cut` の間しか起きない（lib.rs:1020）．overrun で `rx.next = kg`（lib.rs:958）が cut を越える | brief §2 #13．test plan M4 G1，RX1-12b |
| D24 | `timeline::cut` で delivered を `.min(bound)` に抑え，`cut ≤ bound` を型で守る | Neon m1 | 退ける | 上限を越えた delivered は Provider の bug：uhd-rx は chain の cut までしか読まない（rx.rs:556-563），Mock は cut で止める（lib.rs:752-755）．抑えると bug が隠れる．不変条件は test の `check()` で確かめる | brief §1 退けた形．test plan §3.1 |
| D25 | `start_rx_samples` の parse を `ceil_root(at)`／`time::to_v(at)` の前に置き，両 Provider の refuse の順を揃える | Neon m1 | 採る | control.rs:535-538，Mock lib.rs:2015-2018 は今 `at` を先に変換する | brief §1.9，§2 #8，#12，§3 X2．test plan U6，M3，P4 |
| D26 | `Item` の literal の数は 23 でなく 35 | Neon m1 | 採る（数は目安） | grep の条件で 22〜35 になる．compiler が全部拾うので数は作業量の目安だけ | brief §2 #4 |
| D27 | 1a の spec の更新では *Test:* にその段の test だけを載せる | Neon（sub-step の green） | 採る | 1a では spec を変えない（Provider がまだ上限を予約しない）．各段の *Test:* はその段にある test だけ | brief §9 |
| D28 | 旧上限の時刻を過ぎた後の明示的な Stop を足す | Astra F2 | 採る | — | brief §3 S5b．test plan T3 |
| D29 | UHD の 2 channel と stream ごとの Stop が足りない | Astra F5 | 採る | — | test plan P5 |
| D30 | 頭の再確認で残った旧鍵名の comment と `expect` の文を 1a で直す | 依頼 | 採る | 各行を読んだ．selector の鍵を言う所だけを `tx_replay` に．envelope の object は `replay` のまま | brief §2 #6 |
| D31 | owner 決定 v2-2′ に S5b′，T3，M2 などを揃える | 依頼（owner） | 採る | `6ab0fd96` の §6.2 と決定の表 | D4 と同じ |

後へ：なし．

## 変わった割り当て

- sub-step は 1a → 1b → 1c → 1d のまま．実装者も同じ（1a DeepSeek，1b Sonnet，1c DeepSeek，1d Sonnet）．
- 1c の review を Neon だけから Opus＋Neon に上げた（D12）．
- 1a の中身が増えた（model の直し，generator の `bounded` と和の上限，consumer の pattern，既存の anchor，旧鍵名）．review のために機械的な部分と規則の部分を別の commit にする．1d に uhd-control の層と parity の helper が入った．
- 行の見込みは約 1 900 で，§14.1 の約 1 500 を越える．

## 実装の段の review と step-end の code review（orchestrator，2026-12-19）

各 sub-step は Opus＋Neon が review し（1a，1b，1c，1d），指摘は直したうえで一度だけ狭く再確認した（1a・1b は Neon，1c・1d は Opus＋Neon）．本文はこの step の cache（`~/.cache/ezsdr-fixes/rx1/`）にあり，tree には step-end の code review と再確認を残す．

| # | 指摘 | 出所 | 処分 | 根拠と直し |
|---|---|---|---|---|
| E1 | 1b：`start_rx` の新しい guard で，stream でない target への `start_rx` が「UR-26: not supported」に届かなくなり，P1290・J141 が死んだ | 1b Neon（FAIL） | 採る | guard を `START_RX && Addressed::Stream{Rx}` に絞る．`rx_recv` 中の loss・`Provider::stop` は stop-late（UR-17 の振る舞いの変化として記録） |
| E2 | 1c：Mock の abort が未開始の有限 B を plan に残す（E4），有限 B で debug_assert が panic しうる | 1c Opus・Neon（FAIL） | 採る | `stop_at` は `rx_runs(k, now, seq)` のときだけ `undelivered` を渡す（UHD と同じ規則） |
| E3 | 1d：halt 中に arm された start の origin が後の Stop で前へ寄ると，begin の cursor が越えていて二度と始まらない（層 3 の seed 250） | 1d 実装者 | 採る（`mech:planned-state-read-as-actual`） | 予定の origin を「begin 済み」の印に使っていた．取り消した start の cursor を戻す（`from_before`）．parity は Mock に装置の refuse がないので置かない（parity.rs に一行） |
| E4 | 1d：層 3 の overrun の coverage が plan から数える．拒否された begin が cursor を進める | 1d Neon（FAIL） | 採る | 観測した overrun だけ数える．cursor は begin が通ったときだけ進める（RX-1 より前からの順序） |
| E5 | 上限の後の loss で `LATE_COMMAND` を出す | Astra M1・Neon M1（code review） | 採る（`mech:stream-lifecycle-scattered`，VH の一つの状態の局所適用） | 述語は予約された end（loss も stop も）を `streams.ended` で読む |
| E6 | missed start の再発行の後，上限を越える長さを `rx_recv` に求める | Astra M2 | 採る | 要求の始まりを Armed の時刻の index から数える |
| E7 | abort の後，Shutdown の前に上限を過ぎた未開始の segment を begin しうる | Astra M3 | 採る（同上） | `begin()` は segment を選ぶ lock の中で `streams.ended` なら始めない．UR-25 の本文に一文 |
| E8 | finite を `Kind::End` で切ると `streaming()` が真に戻る | Neon M2 | 採る（同上） | `on &= !finite`（timeline.rs と参照 model） |
| E9 | RM-21 の「予約済みの start は前へ改訂されない」が v2-2′ と矛盾 | Astra m1 | 採る | 固定は効く時刻 e，origin は RM-25 |
| E10 | RM-21 の拒否の文：上限なしの start が予約済みだと，案内どおり Stop しても解けない | Astra m2 | 採る（owner 2026-12-19） | 文を `RM-21: stream {n} has a start without radio.rx.samples running or booked; send Stop at or after that start's origin, then start_rx` に．文に依存した test 10 か所を新しい語で確かめる |
| E11 | Mock の abort が上限の瞬間に未配信の sample を残して clock を上限で閉じる | Neon m3 | 退ける | Mock の `stop` は先に `advance(now)` で期限の来た block を配る．E5（ratio 1）で固定 |
| E12 | P5 が s1 の clock の終わりを見ない／START_RX の doc の target／層 2 の HORIZON／`finish_locked` の二重 lock | Astra m3・m4，Neon m4・m5 | 採る | 各 test と doc．Astra m3 の rate の異なる場合は置かない（P5 の 2 stream は同じ rate のまま） |

mutation の行：RX1-1〜35（RX1-22〜35 は 1d 以降）．全数の実行（step-end の前）は既知の survivor `phase7/G09` だけを残した．
