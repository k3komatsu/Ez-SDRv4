# 流れている stream の周波数を時刻どおりに変える（時刻指定の retune）— step 0 の設計（v3）

| 欄 | 値 |
|---|---|
| 状態 | **v2：draft（2026-12-24）．** Fable の確認（[38-preowner-check.md](38-preowner-check.md)）で問い 2 の推奨を逆にし，案 B の限界を足した．**K-0（時刻の欄を足す）は owner が決めた（2026-12-24「ok」）．** 3 者の設計レビュー（Fable・Astra・Neon，どれも FAIL，中心の結論は支持）を反映した版（§13）．K-0 と文の直しは実装した．機能そのものは凍結の前には作らない |
| 問い | 凍結の後に Kernel major なしで足せるか．足せないなら，今 Kernel で変える一番小さいものは何か（[33-recheck-2026-12-24.md](33-recheck-2026-12-24.md) の F1） |
| 答え | **足せる．ただし Session の「値を一つ書く」命令（`SetParameter`）に，時刻の欄を凍結の前に足しておくことを勧める．** 足さないと，channel ごとの値を時刻つきで Python から書く道が凍結で閉じる．ほかは spec の文だけ（§8） |
| 推奨 | **案 A：周波数は，受信の区間の境と，送信の burst の間で変える．** 流れている最中には変えない |
| 範囲 | 時刻どおりに retune できる装置（N320・N321・X420 など）のための，凍結の後の段．X3xx の決定（[note 47](../phase8/47-no-change-while-streaming.md)，KL-35）は変えない |
| 根拠 | `main` の `c62c6130` と UHD v4.10.0.0 の source．読んだだけで，build も実行もしていない |
| 読み方 | `NN:<line>` は `design/NN-*.md` の行．`admission.rs`・`pipeline.rs` は `crates/ezsdr-kernel/src/coordinator/`，`session.rs`・`module_api.rs`・`manifest.rs` は `crates/ezsdr-kernel/src/`，`validation.rs` は `crates/ezsdr-kernel/src/plan/`，`staging.rs`・`timeline.rs`・`lib.rs` は `crates/ezsdr-radio/src/` の下．UHD の path は `host/lib/` から |
| 印 | V（VERIFIED）：読んで確かめた．I（INFERRED）：推論 |

この文書の言葉：**hop** は周波数を一度変えること．**区間**は，長さを決めて始める受信（`rx.start(samples=n)`）の一つ．**すき間**は，隣り合う区間（burst）の間の時間．

## 1. 要約

- **Kernel は足りている．** 時刻つきの値の変更は，Spec の予定でも Session の命令でも，検査から Provider への引き渡しまで今の Kernel を通る（§3）．断っているのは radio の Provider の予約の段だけで，その規則（RM-21）は語彙にあり，凍結の後に緩められる．
- **推奨は案 A．** 受信は区間を並べ，送信は burst を並べ，周波数はその境で変える．装置の時刻つき tune は，すき間を短くする手段として使う．今の `rx.start(samples=…, frequency=…)` がそのまま伸びる．
- **案 A を推す理由．** (1) LO が動いている間に送信しない．(2) 一つの区間は一組の値だけを持つので，どの sample がどの周波数かが必ず決まる．(3) Kernel が検査した値の組と，装置に入る値の組が一致する（§4 の (b)）．
- **弱い所．** hop ごとに記録が一区切り増える．毎秒 1,000 回の hop を何分も続ける実験には重い（§7）．それが要るときの案 B（流れている受信の中で変える key）も，Kernel を変えずに後から足せる．
- **v1 の誤り（Fable，code で確かめた）．** v1 は「案 B も Kernel を変えずに後から足せる」とした．成り立つのは，一つの resource で一つの stream だけが，全 channel 同じ値で hop するとき．構成の記録と検査は resource の名と key だけで値を持ち（`pipeline.rs:1367-1372`，`admission.rs` の手順 12），stream や channel を区別しない．区別には番号つきの key が要るが，それを Session から時刻つきで書く道がない（`session.rs` の `compile`）．`SetParameter` に時刻の欄があれば，案 A・B・C のどれも，Spec・Session・component の三つから凍結の後に作れる．**よって A か B かは，凍結の前に決めなくてよい．**

## 2. 事実

### 2.1 装置（表はすべて V．実機では確かめていない）

| 装置 | 命令の時刻に従うもの | 従わないもの |
|---|---|---|
| N320・N321 | LO，gain，switch，DDC/DUC（`usrp/dboard/rhodium/rhodium_radio_control_init.cpp:143-145`） | `highband_spur_reduction` を有効にして 450 MHz をまたぐとき．UHD が警告する（`rhodium_radio_control.cpp:224-233, 276-284`） |
| X420（500 MHz より上） | LO | 信号経路と IQ の入れ替え（`usrp/dboard/hbx/hbx_expert.cpp:467, 509, 512`） |
| X410・X440，X420（500 MHz 以下） | 残りの部分（機種と image による） | 変換器の中の NCO．時刻を渡さない RPC で変える（X410：`usrp/dboard/zbx/zbx_expert.cpp:482-501`，X420：`usrp/dboard/hbx/hbx_expert.cpp:362-371`，X440：`usrp/dboard/fbx/fbx_expert.cpp:119-132`）．警告なし |
| N310 | switch，DSA，DDC/DUC | AD9371 の周波数と gain．警告なし．同じ盤の 2 channel が一緒に変わる（`usrp/dboard/magnesium/magnesium_ad9371_iface.cpp:54-65`） |
| DDC/DUC だけで動かす（X3xx も同じ道） | DDC/DUC の周波数（`rfnoc/ddc_block_control.cpp:648-662`，`duc_block_control.cpp:652`） | — |

- 命令の列は RFNoC の block ごとに一つで，届いた順に実行される．時刻の付いた命令は，その時刻まで後ろの命令を待たせる．早い時刻の命令を後から入れても並べ替えず，遅れた命令はすぐ実行する（`host/docs/driver_usage/timed_cmd.dox:94-111`．V）．停止の命令も待たされるので，Module は近い hop だけを装置に渡す必要がある（I）．
- 時刻つきの tune では，UHD は LO の lock を待たない（N320：`usrp/common/lmx2592.cpp:275-293`．X420：`usrp/dboard/hbx/hbx_lo_ctrl.cpp:64-77`．X420 は時刻なしのときだけ待つ．V）．落ち着くまでの時間を，文書は「機種と設定で変わる」としか書かず（`host/docs/driver_usage/general.dox:92-100`），値は見つからなかった．N320 の retune の後の位相も書かれていない（[33-facts-n3xx.md](33-facts-n3xx.md) G15）．
- 受信の開始の命令と LO の tune は，同じ radio block の列に入る（`rfnoc/radio_control_impl.cpp:1066`，`fpga/usrp3/lib/rfnoc/blocks/rfnoc_block_radio/radio_rx_core.v:171-183`．V）．よって「区間 k の開始，その終わりでの tune，区間 k+1 の開始」を先に積んでおけば，host を待たずに次の区間を始められる（I）．

### 2.2 今日できること

| 道 | 受信 | 送信 |
|---|---|---|
| Python の Session | **できる．** 区間を，一つずつ違う周波数で並べられる．X3xx ではすき間が約 15 ms（KL-7．1 MS/s での計算値） | 前に予約した burst がすべて終わってから，次の周波数を渡せる．先に並べておくことはできない（`staging.rs:2524-2527`） |
| Spec の予定 | **できない．** 時刻つきの値は断られる（`staging.rs:2513-2515`）．予定した `start_rx` も必ず断られる（下） | できない．値に時刻が付くから |
| component | できる．`Stop`，値，`start_rx` の順に出す | 前の burst の後なら，値を渡せる |

予定した `start_rx` が host の radio で必ず断られる理由：受信は Run の始めから終わりを決めずに流れている（07:280）．予定は Run の始めにまとめて渡され（`pipeline.rs:383-393`），予定した `Stop` だけはその時刻まで出ない（`pipeline.rs:869-886`）．だから開始は，いつも流れている stream に届く（`timeline.rs:285-289`）．読んで分かったことで，test はない（V）．受信 Replay の radio は止まった状態から始まるので，当てはまらない．

## 3. 一つの hop を端から端まで追う

流れ続ける stream への hop を，今の code で追った．**Kernel はどの段も通す．止めるのは段 9 だけ．**

| 段 | Spec の予定 | Session の命令 | 今の Kernel |
|---|---|---|---|
| 1 書く | 時刻，対象，key，値を 1 件ずつ書く．class は書かない（04:270） | `SetParameter` は時刻を持てない（`session.rs:37-44`）．時刻を持てるのは verb で（`:46-60`），`UpdateParameter` に変わる verb なら値と時刻の両方を運ぶ（`:368-385`） | 通す（V） |
| 2 validate | 時計の名，対象，key が class を持つことを見る（`validation.rs:340-368`）．値を装置の能力や安全枠とは比べない | `connect` で済んでいる | 通す（V） |
| 3 時刻 | 対象の stream の時計で数え，root の tick へ切り捨てる（`pipeline.rs:799-829`） | verb の `at`．なければ今＋装置の lead（`:1250-1276`） | 通す（V） |
| 4 admission：class と型 | `admission.rs:96-130`．`cold` でも `hardware_timed` でも扱いは同じ | 同じ関数 | 通す（V） |
| 5 装置の値に丸める | Provider の `coerce` を，今の構成の値全部と一緒に呼ぶ（`:221-295`）．値は数か文字の一つ（`:242-244`） | 同じ．component の値だけは丸めない（`:200-204`） | 通す（V） |
| 6 安全枠 | 1 件ごとに，それより前の予定を当てた構成で見る（`pipeline.rs:892-912`，`admission.rs:205-210`） | 1 件ごとに見る（`pipeline.rs:1092-1125`） | 通す（V）．`Command` の引数は検査に渡らない |
| 7 引き渡し | Run の始めに，時刻の順で全部渡す（`:383-393`） | すぐ渡す（`:1127`） | 通す（V） |
| 8 構成の記録（KC-27） | 引き渡しのときに書く（`admission.rs:314-316`）．Run の始めに，最後の予定の値になる | 引き渡しのときに書く | 通す（V） |
| 9 **Provider の予約** | 受信も送信も断る：値に時刻が付いている（`staging.rs:2513-2515`） | 受信は流れているので断る（`:2521-2523`）．送信は burst が予約されているので断る（`:2524-2527`） | **ここで止まる．語彙の RM-21（V）** |
| 10 Manifest | 求めた値は `spec`，使った値は Provider の section．丸めたことは Kernel のどこにも残らない（付録 B の 1） | log の 1 行に，求めた値，丸め，警告，Action の番号（`pipeline.rs:1132`） | 通す（V） |
| 11 event | `radio.COMMAND_REJECTED`．既定では Run は続き，録った結果に印が付く（07:128） | 同じ event．Python では `Rejected` | 通す（V） |

- 受信と送信の違いは二つだけ．段 6 で周波数と gain の枠を見るのは送信だけ（`lib.rs:499-560`）．段 9 の断る理由が違う．
- 予約の段は UHD（`crates/ezsdr-radio-uhd/src/provider/control.rs:439-459`）と Mock（`crates/ezsdr-mock-radio/src/lib.rs:3169-3180`）が同じ関数を呼ぶ．緩める所は 1 か所で済む．
- `coordinator/` と `plan/` に，class の名で処理を分ける所はない（V）．

## 4. 開いた問い

**(a) 同じ瞬間に複数の channel を変える — Kernel：足りる．**
区間も burst も，予約のときに全 channel の値を一組で写す（`staging.rs:2540-2548`，07:281-282）．途中の「片方だけ新しい」状態は装置に出ない．

- LO を共有する channel の値が食い違えば，Provider が区間の予約を断る．`coerce` では見ない．channel を一つずつ書き換える途中の食い違いまで断ってしまうから（`admission.rs:231-238`）．
- LO を共有する channel が別の stream にあれば，その stream が動いている間は断る．別の radio（Provider）との共有は認めない．相手の周波数が変わったことを，検査が知りえないから．
- Kernel を通った値を Provider が受け取ったときに断ると，その key の構成は前の値に戻る（[note 40](40-refused-setting.md)）．それでも，先に受け付けられた c0 の値は残る．このとき次の開始を受けると，c0 だけ新しい区間が始まる．そこで，**断った値の key に受け付けられた値が入るまで，同じ stream の次の開始も断る**（§5 の 4）．

**(b) 実際の送信周波数を枠と照らす — Kernel：足りる．ただし値を `UpdateParameter` で運ぶときだけ．**

- 検査は最後の hop だけでなく，1 件ごとに走る（§3 の段 6）．
- key の値は LO と DSP の和，つまり実際の中心周波数にする．差分だけの key は作らない．検査は受け取った順に値の組を見るが，装置は時刻の順に変わる．「古い LO と新しい差分」の組が，誰にも見られずに送信されうる．
- 案 A では，装置に入る組も，Kernel が検査する組も，受け取った順の写しなので一致する（§5 の 2〜4 が条件）．周波数と gain を組で縛る上限を後で別の section に足しても（33 の F2），正しいままでいられる．流れている最中に変える案では，ここが崩れる．
- 枠が見るのは中心周波数だけで，信号の帯域は今も見ない．LO を動かさず DUC だけで hop する装置では，LO の漏れが別の周波数に出る．その装置を足す段で，LO の周波数も枠と照らす（語彙の規則）．
- verb の引数と burst の metadata は検査に渡らない（`admission.rs:205-208`）．送信の周波数をそこに載せない．

**(c) 順序の前後した予約と，要らなくなった hop — Kernel：足りる．**

- 予約は Provider が時刻の順に持ち，近いものだけを装置に渡す．装置の列が並べ替えないことは，これで避けられる．受信と送信が一つの列を使う装置では，両方を合わせて時刻の順にする（Module の仕事）．
- 送信：前後の burst と重なれば断る（07:184）．すき間が足りないときも断る（新しい規則．前と後の両方を見る）．**値を替えた後の burst を，替える前に予約した burst より前に置くことも断る．** 許すと，後で渡した値が先に効く．一つの key の変更は時刻の順に効くという Kernel の決まり（UC-2，05:232）に反し，(b) の「検査した順」も崩れる．値が同じ burst なら，今のとおり順不同で置ける．`Stop` は，まだ出ていない burst を取り消す（07:202）．
- 受信：前の区間が終わる前を指す開始は，今は黙って後ろへずれる（`timeline.rs:316`）．hop では断る（§5 の 5）．
- **受信の `Stop` は，並べた後の区間を取り消さない．** 今の区間を切るだけで，後の区間は始まる（`timeline.rs:525-535`．test `mr_18_a_stop_after_a_booked_future_start_does_not_make_the_stream_stopped`）．並べた hop をまとめて捨てる手段がないので，取り消しの verb を足す（§5 の 6）．
- `cold` の変更が，予約した hop を古くすることはない．変更は，後から予約するものだけに効く．

**(d) block や burst の途中の hop と，その記録 — Kernel：足りる．**
案 A では途中の hop がない．受信の区間は一つずつ自分の SampleClock を持ち（07:301），block は一つの時計だけに属す（02:212）．どの sample がどの周波数かは，時計で決まる．落ち着くまでの sample はすき間に入り，出てこない．

- 周波数が残るのは Provider の section だけで，録ったファイルには今も入らない．Mock の `segments` 行には区間ごとの値がある（09:194）．UHD の行にはないので足す（18:652）．
- 行は種類ごとに初めの 1,000 行まで（07:458，KL-46）．長い hop では binding の `record_rows_per_kind` を上げる（最大 100,000）．

**(e) 後の開始が使う周波数 — Kernel：足りる．**
key は `frequency_hz` の一つだけなので，最後に受け付けた値を使う．案 B では key が二つになるので，「hop の後の開始は `frequency_hz` に戻る」と決める必要がある．

**(f) できない装置・channel・移動 — Kernel：足りる．**
channel ごとに数を一つ宣言する：`radio.<d>.c<n>.retune_gap_ns`（名は仮）．許す移動の中で一番長いすき間を書く．宣言のない装置は今のまま動く．断る所は三つ．

1. validate：Spec が `requires` で「0.1 ms 以下」を求め，装置の値がそれより大きいか，宣言がない（`crates/ezsdr-kernel/src/plan/matching.rs:78-102`）．
2. admission：周波数が範囲の外（Provider の `coerce`）．
3. Provider の予約：できない移動（N320 の設定によっては 450 MHz をまたぐもの，など）と，足りないすき間．

3 は，Spec でも Run が始まってから分かる．Provider は `prepare` で予定を見ないし，`coerce` にはその key の前の値が渡らない（`admission.rs:231-245`．V）．既定では Run は続き，結果に印が付く．弱い所だが，受け入れる．登録した検査（RM-19 と同じ仕組み）には前と後の値が両方渡る（`session.rs:222-231`）ので，できない移動だけは，後で検査を足せば始まる前に断れる．

**(g) rate の違う stream での時刻 — Kernel：足りる．**
対象に stream（`rx/s0`）を書けば，その stream の時計で数える（03:189，`pipeline.rs:800`）．対象に装置を書くと，rate の違う stream があれば `arm` が `ambiguous` で失敗する．どちらの Provider も，channel の値の対象に stream を書くことを受け付ける．

**(h) Mock が装置より緩くならないために — Kernel の話ではなく，語彙の義務．**
できる移動と要るすき間の判定を `ezsdr-radio` の一つの関数にし，両方の Provider が呼ぶ．Mock の `x3xx` は宣言しない．宣言した Mock は，足りないすき間とできない移動を断り，LO の位相を区間ごとに引き直す（09:229）．UHD の偽の装置（FakeDevice）は，命令を届いた順に，遅れた命令はすぐ実行する．

## 5. 推奨の形（凍結の後に作るもの）

1. **宣言．** (f) の key．値は装置の profile か，測った人の binding に置く．
2. **送信．** 宣言した channel では，burst が予約されていても値を受ける．その値は，後から予約する burst に使う．その burst は，前の値で予約した burst より後にしか置けない．burst ごとの写しと世代番号（07:281，18:547）は今のまま．
3. **時刻つきの値．** その時刻以後に始まる最初の区間（burst）から使う．一つの stream の値と開始を通して，受け取った順と時刻の順が食い違えば断る（時刻のない値の時刻は，受け取った今）．
4. **値を断った後．** その key に受け付けられた値が入るまで，同じ stream の次の開始も断る．
   予約した値がその時刻に装置で失敗したときは，イベントで知らせて印を付けるだけで，Kernel の構成の値は元に戻さない（v4.0 の KC-27 の Ceiling．[note 40](40-refused-setting.md)）．
5. **間に合わない開始．** 後ろへずらさずに断る．
6. **受信を止めたまま Run を始める key と，並べた区間を取り消す verb．** 前者がないと，Spec では受信の hop を書けない（§2.2）．
7. **記録．** UHD の `segments` 行に値を足す．送信は burst ごとの値を Provider の section に書く（`BurstRecord` の形は凍結される）．

2〜5 は，宣言した channel だけに効く．v4.0 に宣言する装置はないので，受け入れ済みの Run は変わらない．

```python
# 今日でも通るはずの形（X3xx ではすき間が約 15 ms）．読んで組み立てたもので，動かしていない
sdr.rx.stop()
h = sdr.rx.request(n * len(freqs))
for f in freqs:
    sdr.rx.start(samples=n, frequency={0: f})
parts = sdr.rx.pieces(h, timeout=60)         # 区間ごとに一つ，始まりの時刻つき．既定の待ち時間はすき間の分を数えない

# 凍結の後：受信は同じ形に at を付ける．送信は send を足す（verb は今もある：lib.rs:295）
for k, f in enumerate(freqs):
    at = {**t0, "ticks": t0["ticks"] + k * period}
    sdr.rx.start(at, samples=n, frequency={0: f})
    sdr.tx.send(x, at=at, frequency={0: f})
```

| 段 | 中身 | 規模（I） |
|---|---|---|
| 後 1 | 語彙と Mock の 1〜7，Python の `send`，例．host から tune する | 小〜中 |
| 後 2 | N3xx・X4xx の Module．その装置のすき間で，host から tune する | 装置の段に含む |
| 後 3 | 装置の時刻で tune する．測った装置だけが短いすき間を宣言する | 装置ごとに中 |

## 6. 実験で試す

| 実験 | 今日 | 案 A で | 残る限界 |
|---|---|---|---|
| 周波数を跳ぶ通信（FHSS）の送受信 | 受信は約 15 ms のすき間．送信は前の burst が終わるのを待つ | すき間が装置の値まで縮む．送受とも先に並べられる | hop ごとに時計が一つ増える．毎秒 1,000 回を長く続けるのは重い |
| 広い帯域を段に分けて測る | Session なら 5 行．Spec では書けない | Spec でも書ける | 1,000 段を超えたら，記録の行数を上げる |
| 跳ぶ信号を component が追う | できる．`Stop`，値，開始の順 | 区間の切り替えが縮む | 命令の余裕（X3xx で 5 ms）は残る．それより速い hop は，取り込んだ帯域の中なら信号処理で追う．配布している server に component はない（KL-24） |
| N321 の 2×2 で，位相を揃えて跳ぶ | 2 channel を一組で変えられる．位相は hop ごとに変わる | 同じ．測って揃った構成だけが「揃う」と宣言する | LO を共有する key がまだない．retune の後の位相は文書にない |
| 帯域の端の近くで送信が跳ぶ | 値も burst も，一つずつ枠と照らす | 同じ．LO は送信していない間に動く | 枠は中心周波数だけを見る．端では，枠を信号の帯域の半分だけ狭く書く |
| 受信を流したまま，帯域の中だけ DDC で跳ぶ | できない．信号処理なら同じことができる | すき間のある区間としてできる | 途切れないことが要るなら案 B |

## 7. 案の比較

| 案 | Kernel の変更 | RF の安全 | 一部だけ変わる失敗 | Python | 費用（I） | 凍結で閉じるもの |
|---|---|---|---|---|---|---|
| **A 区間と burst の境で変える（推奨）** | なし（UC-3 の文） | 今の検査のまま．LO が動く間は送信しない | 起きない（§5 の 4 が条件） | 受信は今の 1 行，送信は `send` 1 行 | 小〜中．装置ごとに中 | なし |
| B 流れている受信の中で変える．新しい key は一つだけで（番号を付けず，対象に stream を書く），class は `hardware_timed` | なし | 受信なら関係ない．送信では LO が動く間も出る．burst の間に限れば A と同じ | 起きない．代わりに，channel ごとに別の周波数を書けない | 新しい verb で 1 行 | 中〜大．時刻の順に待たせる列，取り消し，途中の欠落の印 | なし |
| C 同じことを，channel ごと（または LO の組ごと）の key で（33 の F1 の候補） | Spec と component からはなし．**Session からは要る**（下） | 新しい key も検査するように広げる．組で縛る上限とは合わない（§4 の (b)） | 起きる．c0 が動き，c1 が断られる．組ごとの key なら起きないが，Spec が LO のつなぎ方に縛られる | channel ごとに 1 行 | 大 | Session から時刻つきで書く形 |
| D hop の予定表を，開始の verb の引数に持たせる | 受信はなし．**送信は要る**（引数を検査に渡す） | 送信は，今のままでは枠を通らない | 起きない．全部を一度に見る | 1 行 | 中 | 送信の形 |
| E `frequency_hz` の class を装置ごとに変える | **要る**．class は key に一つ（04:276） | 今の検査は効く．LO が動く間も出る | C と同じ | 今の setter で 1 行 | 大．33 の判断 1 で一度設計し，note 47 で要らなくなった | 全部 |
| F 何も足さない | なし（UC-3 の文は今の規則のためにも要る） | 今のまま | 今のまま | 今のまま | なし | なし |

- **C を Session から時刻つきで書く道は，今はない．** `SetParameter` に時刻がなく，`UpdateParameter` に変わる verb は，語彙が名指しした key を一つだけ書く（`session.rs:368-385`）．番号の付いた key には，channel の数だけ verb を並べるか，Kernel を変えるしかない．
- **D の受信は，後で A の上に足せる．** `start_rx` に周波数の list を渡す形で，1 hop に二つ以上の命令が要らなくなる．送信では，予定した burst の列（Spec の `schedule`）がそのまま，始める前に全部を検査する予定表になる．D の送信の検査を Provider に任せることもできる（環境の全部を受け取る：`pipeline.rs:658`）が，安全を Provider ごとに預けることになるので採らない．
- **B を後で足すときに決めること**：待たせる列と `Stop` での取り消し，落ち着くまでの sample を出さず `OMITTED` の欠落とすること（02:214．印はもうある），(e) の決まり．遅れた hop は UC-6 のとおり遅れて変え，event で知らせる．

**A への一番強い反論．** 「これは流れている stream の retune ではない．UHD や GNU Radio の利用者が期待するのは，受信を流したまま周波数だけが動く形だ．A は hop ごとに時計を一つ，命令を二つ以上増やす．毎秒 1,000 回なら，Manifest は 1 分で 60〜120 MB になる（見積り．時計の 1 行が約 340 byte，全部で 1〜2 KB と見た）．しかも短いすき間を持つ装置は手元にない．良さを誰も示せないまま，遠回りの API だけが残るかもしれない」（最後の点は言い過ぎ：DDC だけの hop は X3xx も同じ道なので，手元の X310 で示せる）

**答え．** 前半は正しい．それでも A を先にする．(1) 落とすものが少ない．LO が落ち着くまでの sample はどのみち使えない．例外は LO を動かさない DDC だけの hop で，**ここでは A は性能を落とす**：200〜250 MS/s の帯域は sc16 で 1 channel あたり 6.4〜8 Gb/s なので，全部を host へ送って信号処理で動かせるとは限らない．この使い方のために B を足す道を残す（§8 の K-0）．(2) 間違えても戻れる．B は後から足せる．先に B を作ると，note 47 で消した仕組み（本体 約 2,700 行，test 約 320 本）の一部を，動かせる装置なしで作り直すことになる．「示せない」という指摘は残る．問い 4 の測る script で小さくする．

## 8. 凍結の前に直すもの

K-0 だけが Kernel の型と schema の形を変える．ほかは文だけ．

| # | 要否 | 所 | 直すこと | 理由 |
|---|---|---|---|---|
| **K-0** | **勧める（owner）** | `SetParameter`（`session.rs`），RS-19，Python の値を書く method | 省ける欄 `at` を足す．省けば今のまま．`compile` で `PendingUpdate.at` へ渡すだけ．schema は `log_entry`，`manifest`，`server/request_frame`，`server/reply_frame` を作り直す | OV-12 で凍結の後は足せない．radio の周波数と gain の key はすべて番号つきなので，「値の種類ごとに専用の命令を足す」では代えられない．v4.0 で効くのは component の値（NX-11 は `at` を既に扱う）．配っている server には component がない（KL-24）ので，標準の Python の利用者には v4.0 では使い道がない．radio は今ある RM-21 の文で断る |
| K-1 | **必要** | UC-3（05:234） | "A Vocabulary may instead refuse the change while the function runs, or keep the value for the function's next start; the value then takes effect at that start, never before its effective instant, and a refusal is reported by the Vocabulary's event (radio: RM-21)." | UC-3 は「止めて，値を入れて，また始める」と書く．radio は note 47 から断るか次の開始まで待たせていて，今も食い違う．§5 の 3 はさらに離れる．Kernel の約束を弱める変更なので，凍結の後では major と言われうる（I）．今の動きは `rm_21_*` と `mr_18_*` が踏んでいる．同じ説明が `module_api.rs:299-301` と，そこから作る 6 つの schema の description にもある．形ではないので後でも直せるが，一緒に直すとよい |
| K-2 | 勧める | OV-12a（`plan/phase1/00-overview.md:154`） | "'Refusal' here means the Kernel's own; a refusal that a Vocabulary or a Module makes is lifted under that crate's version." | 「ほかの拒否を外すのは Kernel major」が，RM-21 の拒否にも読める．この文書は Kernel の拒否だけの話と読んだ（I） |
| K-3 | 勧める | SB-46（03:334） | "A schedule entry's coercion under `warn` or `accept` is applied but is in no Kernel record: the Manifest holds the requested value in its Spec and the applied one in the Provider's section." | 今の文は「丸めたら Manifest に載る」と約束するが，予定の値は載らない（付録 B の 1）．hop を予定に書けるようになると，gain の丸めで表に出る |

K-3 は，文ではなく Kernel の code で記録する直し方もある．そのときも凍結の前にする（後だと，受け入れ済みの Run の Manifest が変わる）．今それに当たる Provider はないので，文を勧める．

K-4（勧める）：UC-6（05:241）は，遅れた変更を「遅れて適用し，event を出す」と縛る．"or refuses it and emits that event" を足し，案 B を「断る」形でも作れるようにする．この class を使う key も test も今はない．

K-3 は，凍結の前に「文」か「記録する code」かを選ぶ．文にすると，予定の値の黙った丸めがそのまま残るので，凍結前の見直しで owner に諮る．

入れない変更：verb の引数を登録した検査に渡すこと（案 D の送信）．後で足すと，受け入れていた命令を新しく断りうる．送信の予定表は，予定した burst の列で代えられる．

## 9. 凍結の後に残すものと，凍結で閉じるもの

| 後に残すもの | 足すだけで済む理由（OV-12，OV-12a） |
|---|---|
| (f) の宣言の key，受信を止めたまま始める key，B の key | 語彙の key を足すだけ．key の一覧は，形が凍結される schema に入っていない．書かない Spec の意味は変わらない |
| RM-21 を緩める（§5 の 2，3）と，新しく断る（3，4，5） | 語彙の規則で，宣言した channel だけに効く．v4.0 に宣言する装置はないので，受け入れ済みの Run は変わらない |
| 取り消しの verb | 今の `Command` に変わる verb の形に載る（`lib.rs:296`） |
| `segments` の欄と，送信の値の行 | section の中身は Module のもので，Kernel は形を決めない（`manifest.rs:369-376`） |
| `tx.send`，例，KL | Python と文書だけ |
| 装置の時刻で tune する | Module の中だけ |
| 受信の予定表（D の受信） | `start_rx` の引数を足すだけ．受信の周波数は安全枠の対象ではない |

| 凍結で閉じるもの | 要る案 | 判断 |
|---|---|---|
| Session の `SetParameter` に時刻の欄を足す（`log_entry`，`manifest`，`server/request_frame`，`server/reply_frame` の形が変わる） | C の Session，channel や stream ごとの B の Session | **今足す（K-0，owner の問い）** |
| verb の引数や burst の metadata を検査に渡す（受け入れていた命令を新しく断るので major） | D の送信 | 足さない |
| class を装置ごとに変える | E | 足さない |
| 一つの verb で，複数の値や番号つきの key を書く（`vocabulary_descriptor` の形が変わる） | C の Session．B は番号のない key なので要らない | 足さない |
| list の値を持つ Provider の値（`admission.rs:242-244` の拒否） | D の変形 | 足さない |
| 遅れた `hardware_timed` の変更を断る（UC-6） | B を断る形で作るとき | 文で許す（K-4） |

## 10. 使う人から見て（三つの問い）

1. **規則の番号を知らない人が，エラーの文だけで次にすることが分かるか．** 分かる文にする．案：
   - `radio rx/s0: changing 440 MHz to 460 MHz needs 0.30 ms after the previous segment, and only 0.10 ms is left. Start later, or stay on one side of 450 MHz (RM-xx)`
   - `radio rx/s0 cannot start: action 17's value for radio.rx.c1.frequency_hz was refused. Send that value again, then start (RM-xx)`
   - 宣言のない装置に Spec が短いすき間を求めたときは，今の Kernel の文（"the declared capability does not satisfy it and the key is not coercible"）になり，分かりにくい．文は凍結の後でも直せる．
2. **Python で何行か，動く例はあるか．** 受信は今と同じ 1 hop 1 行，送信は `send` の 1 行．例は機能と一緒に `python/examples/` に足し，Mock で動かす．§5 の「今日でも通るはずの形」の例は，今でも足せる．
3. **新しい KL は，使う人に当たる限界か．** 当たる．案（文と番号は着地で）：

```markdown
### KL-xx A frequency hop happens between receive segments and between bursts
- **Symptom:** a radio's frequency and gain change only at the start of a receive segment or a burst, never inside one, so a hopping receive has a gap at every hop: about 15 ms on an X3xx, the declared `retune_gap_ns` on a radio that has one. A hop that does not fit its gap is refused, not moved.
- **When:** every radio. A radio nobody has measured declares no short gap.
- **Workaround:** for hops inside the captured band, capture the band and shift it in software when the link carries the whole band; keep more than 1 000 hops' rows with `record_rows_per_kind`.
```

## 11. owner の問い

凍結の前に要る問いは一つ．**答え：足す（owner 2026-12-24）．**

**問い．Python から「この値を，この時刻に」と書ける欄を，今足しておくか．** 凍結の後は足せない．

- 推奨：はい．時刻指定の retune を channel ごとに Python から書く道が残る．欄は省けるので，今の書き方は変わらない．
- 悪い所：v4.0 では，radio の値はこの欄を付けると断られる．使えるのは自作の信号処理の値だけで，配っている server にはそれがない．つまり，当面はほとんどの利用者に使い道のない欄になる．
- 前提：radio の値を予約の段で断っているのは語彙の規則だけで，凍結の後に緩められる（code で確かめた．動かしてはいない）．

凍結の後，作る段で聞く：周波数を変えるのは区間と burst の間だけにするか（案 A），流れている受信でも変えるか（案 B），またはその両方か．手元の X310 で DDC だけの hop を測ってから決められる．

orchestrator が決めたこと（owner は変えられる）：時刻どおりにできない変更は断る（「黙って変えない」という今の方針のとおり）．手元にない装置は，持っている人が測るまで短いすき間を宣言しない．

## 12. K-0 の中身（凍結の前に作る分）

1. `SessionAction::SetParameter { target, key, value, at: Option<TimePoint> }`．`at` は省ける（serde の default）．省いたときの動き，丸めの記録，log の内容は今と同じ（log の文書に `at: null` が増える）．
2. `compile` は `at` をそのまま `PendingUpdate.at` に渡す．時刻のない命令を「今＋lead」に置き換えることはしない（それは `Vocabulary` の命令だけ：RS-19）．`untimed` の印も付けない．
3. admission，`coerce`，検査，構成，引き渡しは変えない．時刻つきの `UpdateParameter` は，予定（Spec）と verb から今も通る道をそのまま使う．過去の時刻，root と無関係な時計の時刻は，受け手の今の規則で扱う（component は NX-11，radio は RM-21 で断る，Sink は HD-10）．Kernel は新しい検査を足さない．
4. 構成（KC-27）は，今の時刻つき更新と同じく引き渡しのときに新しい値になる．
5. Python：`Session.set(target, key, value, at=None)`．`aligned()` の中でも，書かれた `at` だけを使う（自動で付けると，radio の値がそこで断られるようになる）．
6. schema：`log_entry`，`manifest`，`server/request_frame`，`server/reply_frame` を作り直す．版は上げない（凍結前）．
7. spec の文：RS-13a，RS-14，RS-19（「`SetParameter` は時刻を持たない」の 3 か所と図），EA-16 の表，K-1，K-2，K-4．
8. 試験：(i) `at` つきの `compile` が時刻を保ち，丸めを記録しない．(ii) Session から component の `block_boundary` の値を未来の時刻で書き，その sample から効く．(iii) radio の値に付けると RM-21 で断られ，次の開始の値は変わらない．(iv) `at` のない古い形の JSON を読める．(v) Python の `set(at=…)`．変異は「`compile` が `at` を捨てる」の 1 行．

## 13. 設計レビューの採否と，そこで直したこと（v3．上の節より優先する）

三者とも「K-0 があれば案 A も，channel ごとの key の案 B も，凍結の後に Kernel を変えずに足せる」を認めた．

| 指摘 | 採否 |
|---|---|
| Fable M1，Neon 1：別の時計や登録のない時計の `at` を component に送ると，step が失敗して Run ごと終わる | **採る．** Session で受け付ける所で断る（KC-28 の手順 3，`ezsdr.time`）．§12 の 3 の「Kernel は新しい検査を足さない」は取り消す．過去の時刻は断らない（NX-11，HD-10，RM-21 が扱う） |
| K-1：止まっている stream でも断る場合と，後の値による置き換えを含まない（三者） | 採る．UC-3 の文を広げ，RS-49a も「class の決めるとおり効く」にした |
| K-4：late-command event は適用した時刻を要るので，断る知らせに使えない（Astra 3，Neon 4） | 採る．「Vocabulary の refusal event」にした |
| K-2：NX-13 のように Kernel の規則が求める Module の拒否まで外せるように読める（Astra 4） | 採る．Vocabulary や Module が自分の契約だけで決めた拒否に限った |
| 時刻がないと書いた所の漏れ：`event.rs` 2 か所，`action` と `dispatched` の説明（三者） | 採る |
| `at` がないときは書き出さない（Astra 7） | 採る．既存の log の文書は変わらない |
| Sink の録る値は，今も時刻つきで受ける（Neon 5，Fable m5）．§8・§11 の「使えるのは component の値だけ」は誤り | 採る．録る命令は `capture(at=)` が前からあるので，利用者に新しくできることは増えない |
| KC-27：未来の値が，その時刻の前から構成に見える（Fable m3，Neon） | 採る．KC-27 に書いた |
| Astra 1：案 A でも一部だけの変更は起きる（c1 だけ Kernel が断ると，Provider は知らない） | **採る．§4 (a) と §7 の「起きない」は誤り．** 作る段で，組で hop する channel は，開始や burst の予約のときに値がそろっていることを確かめる方法を決める．できなければ，不可分を約束しない |
| Astra 2：装置の丸めと読み戻しの差で，枠の端を越えて送信しうる | 採る．作る段の条件：装置の丸めと整定の行き過ぎを含む余裕を取るか，断る |
| Astra：DDC の時刻つき命令は，sample が流れていないと進まない見込み | 採る．すき間での DDC の hop は，測るまで断る（INFERRED） |
| Neon：DDC だけの hop は sample を失わないので，block に印を付ける場所がない（`OMITTED` は飛びが要る） | 記録．案 B では 1 sample 以上を捨てて印を付けるか，Provider の行だけに残す．専用の印は凍結の後は足せないが，前者で足りると見る |
| Neon：rate の違う stream を持つ radio の時計では，Sink や component の予定が `ambiguous` で断られる | 記録．拒否なので，必要なら凍結レビューで OV-12a に加えるか決める |
| Fable：Session の `Stop` にも時刻がない | 記録．時刻つきの verb で代えられる |
| Neon 6：`SetParameter` に使わない `earliest` を計算する | 採らない．今ある動きで，溢れるほど大きい lead の Provider はない |

### 13.1 code レビューの採否（Opus PASS，Neon PASS，Astra FAIL）

実装の誤りは見つかっていない．

| 指摘 | 採否 |
|---|---|
| Astra major 1：録る値の `at` は「効く時刻」ではない（HD-10 は届いた順に録る） | 採る．EA-16，docstring，UC-2 を直した |
| Astra major 2：未来の時刻の `block_boundary` を試していない | 採る．時刻をまたぐ block を `rs_19_a_session_set_parameter_with_a_time_…` に足した |
| Astra minor：断られた radio の値が次の開始で使われないこと | `mr_18_a_staged_value_with_an_instant_…` が示している．試験の comment で指した |
| Astra minor：Python の試験の時計の形，`aligned()` の中 | 採る |
| Astra minor：KC-27 は「受け付けたとき」ではなく「dispatch のとき」 | 採る |
| Opus 4：component に向けた verb でも，別の時計の `at` で Run が終わる（前からある） | 採る．同じ検査を component 向けの verb に広げた（凍結の後は足せない） |
| Opus 1・2・3・5，Neon 1・2：KC-28 の表，UC-1，KL-35，対象の範囲，docstring | 採る |
| Neon 4：時計を 2 回引く | 採る．1 回にした |

直しの再確認（Neon）は FAIL：code・試験・変異は問題なし，major 2 件は仕様の文だけ（UC-1 に component 向けの verb がない；KC-28 の「ほかは受け手が判断する」は `TxBurst` では KC-24 の手順 7）．どちらも指摘の文のとおり直した．

## 付録 A 調べ方と，確かめていないこと

読んだもの：表の行で引いた spec と code，33 の再照合と Astra の報告，note 47，`33-radio-generality.md` の判断 1，KL-7・21・23・24・35・46，UHD v4.10.0.0 の source．何も build せず，何も動かしていない．

- **`hardware_timed` の key を，予定や verb で Provider まで通す test はない．** 予定の道は `cold` の key（`kc_17_scheduled_updates_are_admitted_cumulatively`），verb の道は `block_boundary` の key（`kc_28_an_untimed_update_verb_to_a_resource_waits_for_the_provider_lead`）で試されている．Kernel は class で分かれないので，結論は変わらないと見る．案 A はこの class を使わない．
- **装置の振る舞い（I）．** 開始の命令と tune を先に積む形，取りこぼしが起きたときに残りの命令がどうなるか，落ち着くまでの時間，位相．N3xx・X4xx の実機がない．
- **長い予定．** 受信の予約は，1 件ごとに全部を引き直す（`timeline.rs:217-227`）．予定の命令は Run の始めの 5 秒以内に受け取り終えないと Run が失敗する（KC-21a，`crates/ezsdr-kernel/src/coordinator/mod.rs:448`）．1 万区間ほどで近づくと見積もった（測っていない）．引き直しは語彙の code なので，後で速くできる．
- §5 の Python は動かしていない．Manifest の大きさは見積り．

## 付録 B 途中で見つけたこと（この設計とは別．orchestrator へ）

1. **予定の値の丸めが Manifest に載らない．** SB-46（03:334）は，`warn` と `accept` の丸めが Manifest に載ると約束する．Session の命令では log に載る（`pipeline.rs:1104-1113, 1132`）が，予定の命令では，admission が返した丸めと警告を誰も読まない（`pipeline.rs:892-912`，`admission.rs:308-323`．V）．今の radio は予定の値を断るので，まだ表に出ない．直し方は K-3．
2. **`rx.stop()` の説明が，区間を並べたときに合わない．** EA-16（16:144）と docstring（`python/ezsdr/session.py:619-622`）は「`start()` まで止まったまま」と書く．先に並べた区間があると，`stop()` の後もその区間は始まる（§4 の (c)）．説明か KL に一言要る．
3. **Spec では host の radio の受信を止めて始め直せない**（§2.2）．KL-35 は，予定した値が断られることは書くが，予定した `start_rx` のことは書いていない．
