# 受信側の Replay（8c の次の段）— step 0 の design brief（AGENTS §9 step 0）

あなたは設計の起草者（Opus，effort max）．リポジトリ `~/local_work/Ez-SDRv4`（`main`，`447e56ec` 以降）は **読むだけ**．
出力は `~/.cache/ezsdr-fixes/2026-12-18-rxreplay/design.md` だけ（日本語，`plan/phase8c/01-replay.md` と同じ書き方）．build・test・tree の編集・mutation の道具は使わない．
UHD 4.10 の source は container image `ezsdr-v4-dev:uhd4.10`（`docker run --rm ezsdr-v4-dev:uhd4.10 ...` で読む）か web で読み，file:line か URL を書く．実機と UHD についての主張にはすべて VERIFIED（読んだ・測った，出典つき）か INFERRED を付ける．

## 目的
8c（送信側の Replay，Gate X 受理 2026-12-17）の次の段として，X3xx の RFNoC Replay block の **record**（radio → DDC → Replay の DRAM → 後で host へ取り出す）を利用者に出す．owner の決定 D9＝A′（2026-12-05）：受信側も望むので，必要を待たずに次の段とする（`plan/phase8c/01-replay.md` §11）．
動機の候補（確かめて，数字で書く）：host への link が運べない rate の受信（10 GbE で 2 ch × 200 MS/s，1 GbE の U），host の取りこぼし（KL-5 の受信側にあたるもの，capture の区間での落ち：`bench/2026-12-08-n141`），送信の Replay と組んだ「送って受ける」を device の中だけで．どれが本物の需要かを分け，需要のない形は作らない．

## 決まっていること（蒸し返さない）
- AGENTS.md §3 の全部．RFNoC graph と Replay の DRAM の管理は Kernel に入れない（Vision §6）．Kernel は凍結前；Kernel を変える必要が本当にあるならそう書いて理由を示す（無いのが期待）．
- 8c の決定（`plan/phase8c/01-replay.md` §1，§4）：D1 Replay を選ぶ場所，D2 Replay radio が受けるもの，D3 upload と始まりの時刻，M5 の DRAM の分け前（受信を最初から数え，Replay の port は送受で 2 つまで），B1 lease，D5 repeat の終わり方，RM-32．受信側でこれらとぶつかるなら，どれとどうぶつかるかを書く（勝手に変えない）．
- §11 の事実：`record(offset,size,port)`，`record_restart`，`get_record_fullness`，`get_record_async_metadata`；record には時刻がなく，始まりは radio の時刻つきの命令；満杯は back-pressure と `ERR_RX_OVERRUN`；UHD の自動の再開は host の rx streamer の中だけ．
- **B10 の測り直し（2026-12-18，`bench/2026-12-18-b10/README.md`）**：同じ session で slot ごとに Replay の record と host の capture の marker の位置が重なる（200 MS/s，両 slot）．Replay の record は頼んだ tick の sample から始まる前提で設計してよい（VERIFIED はこの条件まで）．
- Mock は hardware の envelope を守る（§13，§34，§59）．FakeDevice の Replay の model（`plan/phase8c/01-replay.md` §10.4）を受信へ広げるなら，その形も．
- 受信の segment は 1 つごとに SampleClock を 1 つ Kernel に登録し，Run の間残る（KL-7 *Also*，note 55 §12 の決めた Ceiling）．受信側の Replay がこれを増やすなら書く．
- 研究用：釣り合いを保つ．「やらない」「後で」も答え．v3 は証拠としてだけ（`v3/` に record の使い方があるか探し，`v3/<path>` で引く）．

## まず読む
- `plan/phase8c/01-replay.md` 全部（特に §1，§3，§4.1〜4.4，§6，§8〜§11），`plan/phase8c/01-replay-decisions.md`．
- `design/07-radio-model.md`（受信の規則，capabilities，RM-32），`design/18-uhd-radio.md`（UR-* の受信と Replay），`design/09-mock-radio.md`，`design/02-stream-contract.md`（gap，validity，MemoryDomain），`design/16-easy-api.md`（Python の capture），capture sink の spec（`design/` から探す）．
- `KNOWN_LIMITATIONS.md` の受信の KL（KL-5，KL-7，KL-8，KL-32，KL-47，KL-58，KL-60）と Replay の KL．
- code：`crates/ezsdr-radio-uhd/`（Replay の C++ 層と provider），`crates/ezsdr-radio/`（分け前の関数，profile），`crates/ezsdr-sink-capture/`，`python/ezsdr` の capture．
- bench：`bench/2026-12-07-8c-probe`，`bench/2026-12-08-8c-b`，`bench/2026-12-18-b10`，`plan/phase8/bench-results.md` の n141 と 8c の節．
- `plan/maintenance/33-radio-generality.md`（この後の汎用性の点検：HackRF，bladeRF，X4xx，N3xx を詰ませない）．

## draft が出すもの（workflow-ops §3 step 0）
1. **利用者に見える契約**：Spec・Session・Python で何が書けて何が返るか（最小の Python 例を行数つきで），capabilities，拒否とその文（UX の 3 問：規則 ID を知らない人が次にすることを分かるか，Python で何行か・`python/examples/` に例を足すか，新しい KL は本当に利用者の限界か）．
2. **2 つ以上の案と退ける理由**，その上で推す 1 案（選択肢を並べるだけにしない）．少なくとも：Replay radio の受信 channel として出す案と，capture の置き場（MemoryDomain / sink）として出す案を比べる．
3. **時刻・gap・満杯**：record の始まりの TimePoint，sample の時刻の付け方，満杯・overrun・取り出しの失敗が Stream Contract の flag と gap としてどう見えるか（埋めない）．取り出しの間の受信，record_restart，連続の録り直しを扱うか．
4. **資源と同時**：送信の Replay と同じ装置で（port 2 つまで，M5），2 ch の record，DRAM の分け前と upload 中の record．
5. **lifecycle と FFI**：C++ 層に足すもの，所有と解放，装置の喪失（KL-60，Q10 の `end` 行の受信版が要るか），Stop．
6. **Mock・FakeDevice の model** と parity の確かめ方．
7. **既存の約束との照合**（EA，RM，UR，KL，§65 の不変条件）：ぶつかる規則を ID で．
8. **実機の証拠**：VERIFIED と INFERRED の表．まだ測っていないもの（step 0 の後の bench で決めるもの）と，その測り方．
9. **後からできなくなること**．**Kernel への影響**（無いなら無いと根拠つきで）．
10. **段の分け方**（risky かどうか，1 段 ~1,500 行の目安）と，owner に聞くべき判断を 1 つずつ（推す答えつき）．

長さの目安：01-replay.md の半分以下．事実には出典，判断には理由．
