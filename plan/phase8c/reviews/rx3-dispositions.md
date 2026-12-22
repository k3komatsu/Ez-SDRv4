# RX-3：指摘の処分

## Plan review（2026-12-22，Astra medium FAIL，Neon high FAIL）

| 指摘 | 処分 |
|---|---|
| Astra B1，Neon M1：build の失敗の後，共有 graph に辺が残る | 採用．失敗した device の再 open を refuse（brief §1.1，a06） |
| Astra B2，Neon B1：host 送信＋受信 Replay で送信が開かない，`tx_ports_of` の取り違え，terms の `expect` | 採用．条件を向きごとに分ける（§3，§5，O14，d06） |
| Astra B3：掃除の後の読み出しと報告の drain がない | 採用（§5 の 4，d01） |
| Neon B2，Astra M7：`send` の役の検査，受信の spec の getter | 採用（§1.1，a09，a10） |
| Neon B3，Astra M5・M6：満杯で待つ packet，途中の stop，奇数の端，spp と読み出しの packet，参照 model | 採用（§2，test plan §3） |
| Astra M1，Neon §2：VERIFIED の書きすぎ（commit 前の radio の stop，O8，tick rate，R9） | 採用．INFERRED に下げ，RX-4 の bench に回す |
| Astra M2，Neon M1：back edge では atomic item が radio に届かない，D > 1 は未測定 | 採用．読み返しが保証．hardware test に D＝200 と slot B |
| Astra M3：poll の二つ目の前の loss，test の同期点 | 採用（§1.2，b05〜b08） |
| Astra M4：上限は owner の値，送信だけの spp，時計の止まった装置 | 採用．owner 決定 2026-12-22：8 回，かつ全体で 1 s．「同じ handle の再 arm も refuse」は不採用：arm は Session に一度で，次の Session は device を開き直す |
| Neon M2：O9 と reclaim の失敗の test | 採用（b07，d11） |
| Astra M8，Neon m1：`connect` の移行の一覧，`ReplayInfo` を一度で変える | 採用（§8 の 3a） |
| Astra m1〜m4 | 採用．ただし 1 ms への切り上げは残す（0 ms の空回りを避ける．超過は高々 1 ms と書いた） |
| Neon m1：`no_replay()` の文，分け前の越境の検査 | RX-4（受信だけの radio はまだ作れない．RX-3 の record は掃除と零だけで，範囲は d03 が見る） |
| 削る：`RecordReport.tick`，`Core::rx_place` | 採用 |
| 削る：build の後の二度目の STOP（Neon） | 不採用．UR-2b の約束と `s` の起点なので残す（理由を書いた） |

## 再確認（2026-12-22，Opus FAIL〈Blocking 0〉，Neon FAIL〈Blocking 2〉．文の直しだけで，orchestrator が v3 で確かめた）

| 指摘 | 処分 |
|---|---|
| Opus M2，Neon B1：装置の時計の待ちが step 3 と rollback に残る，窓を縮めた誤認 | 採用（三つの待ちに host の期限．期限が窓より短ければ refuse） |
| Neon B2：Fake の `radio_samples` に間引きがない | 採用（§2，c01，c10） |
| Neon M1：分け前の比較を device ごと・向きごとに | 採用（§5 の 2，d07） |
| Opus M4，Neon M2：build の後の STOP の失敗が half built から漏れる | 採用（印を build の直前に．a06） |
| Neon M3，Opus m1：掃除の後の `recv` の drain の契約 | 採用（別の文と期限） |
| Opus M1：Fake で d01・d02・d04・d05 を作れない | 採用（`due`，`reopened`，DRAM の直の道） |
| Opus M3，Neon M4：3a・3b が単独で緑にならない | 採用（`rx_stop` を 3a，`ReplayCall` の受信を 3d，`rx_start` を RX-4，`poll_raw` の test を 3b） |
| Opus m2〜m5，Neon m1 | 採用 |

## 3a の review（2026-12-22，Opus FAIL〈Major 1〉，Neon FAIL〈Major 2〉）

| 指摘 | 処分 |
|---|---|
| Opus M1，Neon M1：役のある channel を host の streamer で開ける（実機は throw し受信の chain も切れる．Fake は通す） | 採用．規則一つを実機と Fake が使う．送信側の同じ穴も塞ぐ．smoke は空いた channel を開き，役のある channel の refuse も見る |
| Neon M2：a01 が検査の前の build を見ていない | 採用 |
| Opus m1・m2：front end 1，radio の二つ目の port，受信が先の役の表 | 採用（試験と mutation の行） |
| Neon m4：C の build の失敗の後に役が残る，未知の kind | 採用 |
| Neon m5：`set_subdev_spec` が loss より先に half built を答える | 採用 |
| Opus m3・m4，Neon m3：仕様とコメントの文 | 採用 |
| 実装者の報告：`rp2b_fx2_a_stop_confirmation_…` が 60 回に 5〜6 回落ちる（`main` でも） | RX-3 の中で直す．推定の原因は，log の行が STOP の実行より先に見えること．必ず落ちる形で確かめてから直す |

3a の再確認（2026-12-22，Neon）：PASS with minors．Minor 2 件（`rx3_a13` の方向の取り違えと native 未到達の観測，役を持つ lost の device の答え）は 3b で直す．役のある channel の逆の順（host streamer が開いている channel を名指す `replay_open`）も 3b で両方の device が拒む．

3a の mutation（2026-12-22，19c77754，`sim03:16`，影響する行）：4030/4030 passed．

## 3b の review（2026-12-22，Opus FAIL〈Major 1，試験だけ〉，Neon FAIL〈Major 1，同じもの〉）

| 指摘 | 処分 |
|---|---|
| Opus M1，Neon 1：b01（と a11，RX3-38）が slot・front end・port の取り違えを見ない | 採用（全部違う値の表．変異を名前どおりに） |
| Opus m1：二つの drain の間の loss で，読み終えた再生の報告を捨てる | 採用（読んだ分を返し，二つ目は呼ばない．`rp2_s17` は元の期待に戻す）．Neon は許容と見たが，返す方が単純で失うものがない |
| Opus m2：誤りも sample も EOB もない packet を `Timeout` と読む | 採用（`NONE` は全部 `Packet`） |
| Opus m3：逆の順の refuse の文 | 採用 |
| Opus m4：b07 に「free は一つ目の後」がない | 採用（loss のない形で足す） |
| Opus m5，Neon 5：仕様とコメントの文 | 採用 |
| Opus m6：0 と 48 bit と短い buffer の規則を Rust の純粋関数一つに | 採用．3c で Fake と一緒に |
| Neon 2：`release` の例外を握りつぶす／範囲検査 | 不採用．`uploads_`・`readouts_` は同じ block の port 数で作り，数を読むまで `info.ports` は 0．UHD の destructor の throw は前から terminate で，隠す方が悪い |
| Neon 3：`rx_max` が 0 なら build の失敗，`samples <= buf.len()` の assert | 採用 |
| Neon 3 (b)：C の null 出力 | 不採用．呼ぶのは Rust だけで null を渡さない |
| Neon 4：b09 が upload の逆順を見ない | 採用 |

3b の再確認（2026-12-22，Neon）：PASS with minors．Minor 2 件（UR-3b のカンマ，RX3-50 の変異）は orchestrator が直し，RX3-50 は killed．
3b の mutation（ee2c4c12，`sim03:16`，影響する行）：全部 passed（mut-3b.log）．

## 3c の review（2026-12-22，Opus FAIL〈Major 2〉，Neon FAIL〈Blocking 1，Major 3〉）

| 指摘 | 処分 |
|---|---|
| Neon B1，Opus M2：一つの port に record の書き手が二つ | 採用．入口と書く位置を一つに（送信の upload も同じ入口）．範囲のない port の fullness も答える |
| Opus M1：読み出しの中身を `recv` の時の DRAM から読む | 採用．packet が着いた時の中身を持つ |
| Neon M1：受信 port の `play` の `eob: false` を無視 | 採用 |
| Neon M2：open が radio を止める前に配線を変える．前の process の radio に port がない | 採用．止めてから配線．`LeftRecording` に port |
| Neon M3：`recv` の待ちが 1 ms ごとの見直しで，通知で起きない | 一部採用．取りこぼしはない（Opus も確認）ので通知は作らない．ほかの port の遅い packet がある時も 1 ms を超えて眠らないようにする |
| Opus m1：満杯の入口で radio があふれない | 採用（Neon は許容）．実機は R9 で `OVERFLOW` 一つと停止．入口の深さは config，既定は radio の packet 一つ（厳しい側．INFERRED） |
| Opus m2〜m8，Neon m1・m2 | 採用 |

3c の再確認（2026-12-22，Neon）：PASS with minors．Minor 5 件は 3d の最初に直す（impl-3d.md）．
3c の mutation（d2a0d3e0，`sim03:16`，影響する行）：全部 passed（mut-3c.log）．

## 3d の review（2026-12-22，Opus FAIL〈Major 1，試験だけ〉，Neon FAIL〈Major 2，試験だけ〉）

| 指摘 | 処分 |
|---|---|
| Opus M1，Neon 1：d01・d05 が実時間に左右される | 採用（test の thread を manual clock の参加者にする） |
| Neon 2，Opus m2・m3：d08・d09 が `restart` を通らず，届かない場面を飛ばす．`landed` の中の失敗を見ない | 採用（古い word を置く．飛ばしを assert に．log の位置で判定） |
| Opus m1：`max(W, 100 ms)` の W の側に試験がない | 採用 |
| Opus m4：packet の長さの refuse に device の名がない | 採用 |
| Opus m5：rollback の途中の失敗で `rx_stop` に届かない | 採用（最初に移す） |
| Neon m1：期限を過ぎた後に restart と fullness を一往復余分に呼ぶ | 不採用．どちらでも同じ文で refuse し，続く rollback の方が長い．検査を二か所に置くほどの差でない |
| Neon m2〜m4：layout と local の番号，UR-30 の文，静的な走査 | 採用 |

3d の再確認（2026-12-22，Neon）：PASS with minors．Minor 1（後始末の一つ目の失敗で残りの停止を飛ばす）は orchestrator が直した（全部を試し，最初の失敗を返す．d09，RX3-166・178 killed，radio-uhd 2778 passed）．Minor 2 は文だけ直した（試験の結果は時計に左右されない．実時間の数秒は残る）．

RX-3 全体の mutation（bc20e98c，全 list，sim02・sim03）：6626/6627．残りは known-survivors の phase7/G09 だけ．

## Step-end code review（2026-12-22，Astra high，bc20e98c，FAIL〈Major 7，Minor 2〉）

| 指摘 | 処分 |
|---|---|
| Major 1：reclaim の後始末が失敗しても同じ args の make に進む | 採用．前からある道だが，radio の STOP で失敗の口が増えた．settle の失敗は open の refuse にし，make しない |
| Major 2：close した host streamer が呼び出し中の Arc で生きている間に Replay が channel を取れる | 採用．製品は Replay を先に開くので届かないが，規則に穴．一度でも host streamer を開いた channel は，その device では Replay の役を取れない（占有の寿命を追うより単純） |
| Major 3：Fake の packet 0 で無限 loop，奇数の spp を受ける | 採用 |
| Major 4：掃除の 1 s を過ぎて静かと分かった port が通る | 不採用．上限は「静まらない port で諦める」ためのもの（owner 2026-12-22）で，窓の両端で 0 と読めた port は静か．refuse すると「録り止まらない」という偽の文になる．次の窓を始める前に期限を見ることを UR-13d に明記する |
| Major 5：native の全 radio の STOP が一つ目の例外で残りを飛ばす | 採用 |
| Major 6：hardware roundtrip が間引きの誤りと再 commit の後を見ない | 採用（RX-4 の bench で流す試験） |
| Major 7：record poll の失敗で，読み終えた送信の報告を失う | 採用．順を入れ替え，record を先に読む．失って困る送信の報告は最後に読む |
| Minor 1：Fake の全 radio の STOP が host の受信に効かない | 採用 |
| Minor 2：a13 の成功の例が実機では成り立たない | 採用 |

直しの再確認（2026-12-22，Neon，FAIL〈Major 2，Minor 3〉）

| 指摘 | 処分 |
|---|---|
| Major 1：C++ の STOP の loop が RUNTIME を loss と数えず，先に別の失敗があると loss が消える | 採用．RUNTIME でもその場で終えて，それを答えにする．どの呼び手でも同じ一つの規則（引数で分けない：open と settle はどちらにしても失敗する）．b10 を 4 つの loss × 前の失敗の有無に広げた．RX3-194〜198，203，204 |
| Major 2：hardware roundtrip の間引きが `[1, 200]` のまま（実装者の報告は「1，200，1」） | 採用 |
| Minor 1：c23 が tail を見ない | 採用 |
| Minor 2：送信の報告の読みが失敗すると，先に読んだ record の code を失う | RX-4 へ（RX-3 に code を使う所がない．RX-4 では async 行に残す） |
| Minor 3：host の受信が overrun の再開の途中のとき，radio への直接の STOP の後に UHD が再開しうる（INFERRED）．`hosted` は channel の番号で，subdev spec を変えると front end とずれる | RX-4 へ（製品は Replay を host の受信より先に開き，spec もその前に決める） |

二度目の再確認（2026-12-22，Neon）：PASS with minors．Minor 2 件（UHD のものでない例外でも残りの STOP を試す，UR-34 の間引きの文）は orchestrator が直した（b10，RX3-205）．

件数：step-end は Astra Major 7・Minor 2（Major 6 件と Minor 2 件を採用，Major 1 件を不採用）．その直しに Neon が Major 2・Minor 3，次に Minor 2．機構は [failure-mechanisms.md](../../maintenance/failure-mechanisms.md) の RX-3 の段落．

一度目の gate（2026-12-22，1694b2bf）：FAIL．RP2A-S29 が生き残った．報告を読む順を入れ替えたので，待った後に loss を見ない変異は `record_poll` だけを余分に呼ぶようになり，`poll` だけを数える `rp2_s17` が見逃した．両方の呼び出しを固定した．
