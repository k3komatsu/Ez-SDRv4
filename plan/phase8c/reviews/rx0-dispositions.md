# 受信側の Replay step 0 — review の指摘の処分（v2）

対象は `design.v1-owner.md` への Fable（`fable.md`），Astra（`astra.md`），Neon（`neon.md`）の review．書き直しは `design.md`（v2）．印：**採る**（v2 のどの節で），**退ける**（理由と証拠），**後へ**（bench の R，test plan，段の brief）．同じ中身は「＝」でまとめた．指摘は鵜呑みにせず source，spec，code で照らした（行は v2 §2 にも）．Ez-SDR は `main` `447e56ec`，`NN:<line>` は `design/NN-*.md`，`UHD/` は v4.10.0.0．

## owner に戻すもの

**なし．** Q1〜Q4，Q5′，Q6 の前提を照らし，偽と分かったものはない．

- 注（Q4）：決定は「client が読み出しの速さを知る道は RX-4 で確かめる」．今その道はない：`connected` は capability も envelope も持たず（`crates/ezsdr-server/src/protocol.rs:238-266`），RunHandle にも読む道がない（`crates/ezsdr-kernel/src/coordinator/mod.rs:659-763`）．決定は道を後で確かめるとしていたので前提は偽ではないが，道を作るには protocol を足す判断が要る（下の 5）．断られたら Q4 は作れない．
- 注（Q5′）：「読み出しも済んだ区切りだけ」は，chunk ごとに publish するので「Run の終わりの前に publish した分は届く」と読んだ（下の 4）．

## owner に聞くこと（一つずつ．推す答えつき）

1. **wire の鍵**：`start_rx` の param を `radio.rx.samples` にするか．**推す：はい**．裸の `samples` は `Key` にならない（`crates/ezsdr-kernel/src/spec.rs:80-91`）．capability の `radio.rx.record_max_samples` と並ぶ．代案 `radio.samples`（`radio.repeat_operation` に倣う）は向きが読めない．Python の名は `samples=` のまま（Q3，Q6）．
2. **有限の segment の間の start**：有限の segment の間は streaming でないとして `start` を受け，その後ろに並べ（効く時刻 `max(at, now, 予定の上限)` は予約のときに決まり，後の Stop で前へ動かない），cold の値は後に予約した start に効くとするか．**推す：はい**．v1 の「Stop なしで次の start」（v1 §10 の RM-21 の行）の細部で，Astra B3 の「上限が別の segment を切る」を防ぐ．代案（有限の segment の間は refuse）は snapshot の列に毎回の待ちを強いる．host radio の T0 の segment は上限がないので今どおり refuse．
3. **Run の終わりの tail の形**：新しい kind `radio.RX_UNREAD { lost }`（録れて読めていない sample の数．時刻は最初のその sample，RM-17 の形）にするか．**推す：はい**．読めていないのは装置や link の落ちではない．代案の `RX_OVERFLOW` の cause `unread` は既存の受け手に見えるが，RM-17 の優先で overrun と一つにまとまり，hot の形（RM-24，cause は 0 か 1）も変わる．
4. **Q5′ の読み方**：Run の終わりの前に publish した chunk は届き，残りが tail になる，でよいか．**推す：はい**．segment を全部読むまで出さない形は遅れとメモリを増やすだけ．
5. **Q4 の道**：`connected` に radio ごとの envelope（Manifest と同じもの．`replay` object に受信の四つの項）を足すか．**推す：はい**．server は assemble で ProviderInstance の `sections` を読める（`crates/ezsdr-kernel/src/module_api.rs:496-523`）ので Kernel も RunHandle も変わらない（UHD の envelope が construction で決まることは INFERRED，RX-5 の brief で確かめる）．断るなら Q4 は作れず，「受信 Replay radio では `timeout` を渡す」と EA と KL-61 に書く形に戻る．
6. **refuse の文**：v2 §4.3 の表（`samples` がない，Int でない，上限超え，align 違い，知らない param，止まらない port，port の数）でよいか．**推す：はい**．
7. **KL-61**：v2 §4.4 の (a)〜(f)（届くのは読み出しの後，1 segment は分け前まで，`samples` つきの start だけ録る，Run の終わりは読み出さない，drop-class の link で落ちうる，Reactor に使えない）を一つの KL にするか．**推す：はい**．
8. **Manifest**：`stats` に `rx_record_samples`，`rx_readout_retries`，`rx_unread_samples`，envelope の `replay` object に受信の四つの項を足すか．**推す：はい**．

値（`U_r`，`C_r`，読み直しの数 R，chunk の大きさ，掃除の繰り返しの上限）は今は問わず，R3a，R3b，R5 の後に owner が採る（8c §12 と同じ）．

## Fable（`fable.md`）

- **B1**（Q5「頼んだ分だけ」は radio に実装できない）：**採る**．前提は偽（HD-6/10/11，`module_api.rs:1168-1206`，`crates/ezsdr-kernel/src/stream/link.rs:119-136`）．owner が Q5′ で決め直した．v2 §1 の 6，§8.3，§5 の J．
- **B2**（stop の中の block が consumer に届かない：Simulation，KC-46b）：**採る**．VERIFIED（`06:464-465`，`04:138`，`crates/ezsdr-server/src/catalogue.rs:306`）．Q5′ で stop の中は何も publish しない．v1 §2.1 の KC-46 の行は消した．v2 §8.3，§13．
- **M1-1**（前の残りと overrun の組）：**採る**．record の前に窓と restart の繰り返しと命令の直前の fullness 0．v2 §6.1．**後へ** R5，R9（次の record の中身）．
- **M1-2**（静まりの判定が rate に合わない）：**採る**．窓 `w`＝`x3xx::rx_wait_ticks`（packet＋3 ms，100 ms まで．RM-17 の共有の関数）．v2 §6.1．**後へ** R5．
- **M1-3**（末尾の半分の word，`tkeep` を使わない）：**採る**．VERIFIED `rfnoc_block_replay.v:242`．上限どおりでない record は最後の word を外す．v2 §6.3，§6.5．
- **M1-4**（途中の packet の偶奇，DDC と atomic item）：**採る**．VERIFIED（`UHD/host/lib/rfnoc/ddc_block_control.cpp` に `atomic` は 0 件，`radio_control_impl.cpp:236-251`）．Module が spp を word の倍数に決め，R1 で中身を見る．v2 §6.1．**後へ** R1，RX-3 の brief（spp を決める API）．
- **M1-5**（Stop で m ＜ cut − origin）：**採る**．overrun の報告がなければ Stop の cut は録れた終わりを越えない．v2 §6.2 の表，§6.3．
- **M2**（読み出しが drop-class の link を通る）：
  - 「無欠」と DropCarry の矛盾：**採る**．v2 §3 の必要 2 を直し，KL-61 (e)．
  - `Block` は待つ：**採る**．SC-20a（`02:237`）．RM-38 に一文．v2 §6.5．
  - `DropNewest` は出し直す：**退ける**．HD-5（`10:31`）は refuse された block を次の carry に落ちたと数えるので，後で同じ sample を届けると carry と食い違う．v2 §5 の L．
  - `DropOldest` は実物の Sink で `U_r` を測る：**採る**．**後へ** R3b（RX-5，値は owner）．
  - 読み出しの和は radio 全体：**採る**．RM-32（`07:362`）．読み出しは radio 全体で一度に一つ．v2 §7.3．
  - KL-61 に host の落ち：**採る**．v2 §4.4 (e)．
- **M3**（chunk の枠，4 s と 5 s，abandon の後）：古い packet は**採る**（再生命令の時刻の印，数，EOB で受け，丸ごと読み直す．v2 §6.5．**後へ** R3a）．4 s と 5 s は Q5′ で Run の終わりの読み出しがなくなり消えた．stop の中の呼び出しは `w` で切れ，止まれば今の detach と UR-3b．v2 §8.3．
- **M4**（T0 の segment が Session を壊す，connect は T0 の後）：**採る**．owner が Q6 で決めた．connect が T0 の後に返るのは VERIFIED（`crates/ezsdr-server/src/lib.rs:372-377`）で，v1 §4.2 の「T0 の前の stop」を直した．v2 §4.2．
- **M5**（UHD の host radio の `samples` の段がない）：**採る**．RX-1 を両 Provider の host の道にし，UR-17 から自分の上限を除く．v2 §6.2，§14.1．**後へ** RX-1 の test plan（参照 model と乱数の列）．
- **M6**（片側だけ late／overrun）：**採る**．port ごとの区間と共通部分，上限と別の確認の時刻．v2 §6.3，§6.4．**後へ** R6．
- **M7**（証拠が足りない所）：
  - R1 を C API の道で：**採る**．v2 §8.1，§11.2．
  - VERIFIED は D＝1，開いた直後，C++ だけ：**採る**．v2 §11.1 を狭めた．
  - R4 を RX-0 へ：**採る**．v2 §11.2，§14.1．
  - 書きと読みの同時は未測：**採る**．R10．v2 §6.6，§7.2．
  - Q4 の道：**採る**（owner へ）．聞くこと 5．
- **Minor：FFI の一覧**（open の変更，commit が二回）：**採る**．v2 §8.1．
- **Minor：KL-60**（落ちるのは open 自体）：**採る**．KL-60 は変えず，掃除は次の record の中身を守るだけ．v2 §8.4．**後へ** R7．
- **Minor：`num_samps` の幅**：**採る**．VERIFIED 48 bit（`rfnoc_block_radio_regs.vh:105`）．X300 の最大 268 427 264 × 200 ≈ 5.4 × 10^10 ＜ 2^48．他の装置は共有の関数で検査．v2 §2.2．
- **Minor：tail の時刻の順**：**退ける**．segment の終わりに過去の tick で出す tail は RM-17 が定めている（`07:211-213`，`ur_18_an_orderly_stop_in_the_gap_emits_the_tail_to_its_cut` など）．event の時刻の順を求める規則は spec 04・06 に見つからない．
- **Minor：汎用性**（channel ごとの選択，X440）：**採る**．v2 §12 の 7（binding の鍵なので後で型を広げられる）．
- **Minor：word と spc**：**採る**．align は register から，spc > 1 の揃え（`radio_rx_core.v:498-514`）は共有の関数の引数．v2 §12 の 7．**後へ** X3xx 以外の段．
- **§6 の owner の問い 1〜5**：1・2 は Q5′，3 は Q6 で決まった．4 は上の M2（`DropNewest` は退ける）．5 は聞くこと 5．
- **§7 R1〜R10**：**採る**．v2 §11.2（R3 は R3a と R3b に分け，R7，R8 は RX-5）．

## Astra（`astra.md`）

- **B1**＝Fable B1：**採る**（Q5′）．推奨の「4 s の連続 prefix」は owner が退けた（v2 §5 の J）．
- **B2**＝Fable B2：**採る**（Q5′）．S1 と S16 を終わり方ごとに書き直した（v2 §14.2 の S1〜S1c，S16〜S16c）．
- **B3**（上限の予約が別の segment を切る，`streaming` と cold）：**採る**．VERIFIED（`crates/ezsdr-radio/src/timeline.rs:253-264`）．上限は segment に属し，`streaming` は「最後が上限のない segment」，後ろの start の e は予約で決まる．T0 の特例は Q6 で消えた．v2 §6.2，S5〜S5d．聞くこと 2．
- **B4**（fullness は有効な sample 数でない）：**採る**．VERIFIED（`axis_replay.v:577-592,679-690,749-757`）．v2 §6.1 の手順，§6.3．**後へ** R5，R9（中身で判定）．
- **B5**（2 ch の片側 late で時刻の違う sample をそろえる）：**採る**＝Fable M6．v2 §6.4．報告の数が足りない 0 は遅れと呼ばない．**後へ** R6．
- **B6**（`Radio#slot:0` 固定は front end 1 を誤る）：**採る**．VERIFIED（RM-28 `07:325-328`，`UHD/fpga/usrp3/top/x300/yaml_include/x3xx_radio_base.yml:38-59`）．`Radio#slot:fe → DDC#slot:fe → Replay:p`，命令も同じ対応．v2 §8.1．
- **M1**＝Fable M7 の 2 点目：**採る**．±3 sample と一 sample を分け，時刻の式 `O + i·p/q` を書いた．v2 §6.1，§11.1．
- **M2**（奇数の cut と半分の word）：**採る**．VERIFIED（`axis_replay.v:83-92`，`replay_block_control.cpp:698-708`）．論理の区間と転送の区間を分ける．v2 §6.5．
- **M3**（読み直しの排出と publish の単位）：**採る**．全 port の chunk を受けてから一度 publish，chunk は丸ごと読み直す，上限 R は自分で決める．v2 §6.5．
- **M4**（1 s の join と 4 s）：Q5′ で 4 s はなくなった．stop の中は `w` で切れる短い呼び出しだけで `JOIN_BOUND` に収まり，detach の後の持ち主は UR-3b のまま．v2 §8.3．
- **M5**（装置に一つの owner では回らない）：**採る**．今の stream ごとの thread と，core に置く radio 全体の読み出しの列．v2 §8.2，§5 の M．
- **M6**（一つの native 呼び出し．「device の lock」は誤り）：**採る**．VERIFIED（`crates/ezsdr-radio-uhd/src/uhd.rs:837-849`）．`recv` を port ごとの lock に分け，loss は `ReplayCall` で呼び出しの間に見る．v2 §8.1，§5 の N．**後へ** R4．
- **M7**（open の順，零，役の変更後の回収，commit）：**採る**．VERIFIED（`cpp/replay.cpp:97-125,505-511`，`provider/replay/arm.rs:182-235`，`uhd.rs:930-945`，`UHD/host/lib/rfnoc/graph.cpp:286-298`）．役の表の open と一度の commit，arm の掃除の順，reclaim に radio の受信の stop．「commit は flush」は取り下げ．v2 §8.1，§8.4．**後へ** R4，R7．
- **M8**（loss，tail，validity，link の損失を一つにしない）：
  - 原因を混ぜない，意図した打ち切りは専用の event：**採る**．聞くこと 3，`stats.rx_unread_samples`（聞くこと 8）．
  - tail の時刻：**採る**．RM-17 の形．v2 §6.3，§8.3．
  - 2 ch の共通の部分で両方を切る：**採る**．v2 §6.3．
  - `Block` の Full の例外：**採る**＝Fable M2．v2 §6.5．
- **M9**（Mock は record のときに中身を決める）：**採る**．VERIFIED（`crates/ezsdr-mock-radio/src/lib.rs:801-834`，MR-35）．v2 §9.1．
- **M10**（RM-32 の除外と `U_r`）：規則名（`UpperBound`/`LowerBound`）は**採る**（v2 §4.1）．R4 を値の前に，同時の読み出しは radio 全体で一つずつ：**採る**（v2 §7.3，§11.2）．#130 は触らない．
- **M11**（`samples` の wire の綴りと host の有限長）：**採る**．VERIFIED（`spec.rs:80-91`）．鍵は聞くこと 1．host は論理の cut で奇数と 1 も可，parser は共有．v2 §4.3，§6.2．
- **M12**（Q4 の情報，S2，S11）：Q4 の情報は**採る**（owner へ．聞くこと 5）．S2 の「T0 の前に stop」はできない：**採る**（v2 §4.2）．S11 と KL-61 の `CaptureGap` 固定は誤り：**採る**．HD-10（`10:44`）で capture は clock をまたいで数える．v2 §14.2 の S11．
- **M13**（将来の Replay：block が複数，word 幅，経路）：**採る**．VERIFIED（`x410_X4_400_rfnoc_image_core.yml:71-82`，`x420_X4_1000_rfnoc_image_core.yml:73-84`，`n310_rfnoc_image_core.yml:83-88`）．v2 §2.2，§12 の 7．**後へ** 33 の G17 と装置ごとの段．
- **Minor 1**（1 GbE「約 0.5 s」）：**採る**．v2 §3．
- **Minor 2**（2 ch の受信と送信 Replay の marker は 3 port）：**採る**．例の marker は host の送信．v2 §4.4．
- **Minor 3**（新しい関数は三つ，open の ABI がない）：**採る**．v2 §8.1．
- **Minor 4**（helper の「10 回」）：**採る**．VERIFIED `UHD/host/lib/rfnoc/dram/dram_helper.cpp:288-291`（increment の前に `> 10`）．v2 は helper の数に頼らず R を決める．
- **Minor 5**（follow mode は契約を壊さない，は強すぎる）：**採る**．v2 §5 の C，§12 の 5．
- **Minor 6**（受信の最低 rate で約 2 738 s）：**採る**．VERIFIED `crates/ezsdr-radio/src/x3xx.rs:54-59`．v2 §8.4．
- **§6 の共有の規則 1〜5**：**採る**．1 は RX-2（channels），2 は RX-1（timeline），3 は v2 §7.1 の (3) と §7.4（replay），4 は §6.3〜§6.5，5 は §9.2 と §14.3．
- **§7 R1〜R10**：R1〜R9 は**採る**（v2 §11.2：R1 の D の値，R2 の中身，R3 の sweep，R5 の別の波形，R6，R7 の向き，R9）．Astra の R10（Module の Run の終わり，容量 1 の link，4 s の内訳）は Q5′ で 4 s がなくなったので，Run の終わりの tail と 1 s の中を **後へ** RX-4 の test plan（S16〜S16c）．v2 の R10 は Fable の「書きと読みの同時」．
- **§8 の owner の問い 1〜4**：1 は Q5′．2 は聞くこと 3・8 と v2 §6.3．3 は聞くこと 2．4 は聞くこと 1・5・6 と R の後の値．

## Neon（`neon.md`）

- **B1**＝Fable B1，B2：**採る**（Q5′）．(i)「先頭から 3.5 s」は owner が退けた．Mock を step 3 の wake で配る案は，Q5′ で Run の終わりに読み出さないので要らない（Mock は stop で wake を消す．v2 §9.1）．
- **B2**（`samples` と `streaming` の矛盾，connect は T0 の後）：**採る**．v2 §6.2（聞くこと 2）．T0 は Q6．
- **B3**（FIFO の残りが次の segment の先頭に入る）：**採る**＝Astra B4．v3 の繰り返し（`v3/cpp/uhd_usrp/looptx_rfnoc_replay_block.cpp:578-593`）を v2 §6.1 と §8.4 に入れた．**後へ** R5，R9．
- **B4**（a：`JOIN_BOUND` と 4 s．b：一つの lock で送信が餓える）：a は＝Astra M4 で Q5′ により消えた（v2 §8.3）．b は**採る**＝Astra M6（v2 §8.1）．**後へ** R4．
- **M1**（読み出しの速さと DropOldest）：**採る**．host で刻む速さ，`U_r` は実物の Sink で（R3b），KL-61 (e)．UHD の `throttle` には頼らない（実装を読んでいない）．v2 §6.5．
- **M2**（open の配線と commit，D > 1 の数，C API の rate）：**採る**．配線は＝Astra M7（v2 §8.1）．数と rate は R1（v2 §6.1，§8.1）．48 bit は VERIFIED で X300 は足りる．
- **M3**（port のない報告，2 ch の原子性，missed start と capture）：**採る**．報告は数えるだけで分類は fullness と Stop の有無（v2 §6.3）．全 port の chunk がそろってから publish（v2 §6.5）．`samples` は clock の区間 `[origin, origin + samples)` の幅で，遅れても上限は動かない（v2 §1 の 2，§6.4，S11，S17b）．
- **M4**（RM-35，`Connected`，owner の単位，汎用性）：
  - RM-35 の向きが逆で Mock が緩くなる：中身は**退ける**，名前は**採る**．v1 §4.1 の「下限」「上限」は物理の向き（宣言の速さ ≤ 実際，宣言の固定費 ≥ 実際）で，RM-35 の `UpperBound`（p ≤ m），`LowerBound`（p ≥ m）と同じ向き（`07:370-387`）．Mock は緩くならない．名前は RM-35 で書いた（v2 §4.1）＝Astra M10．
  - `Connected` に capability がない：**採る**（owner へ）．VERIFIED（`protocol.rs:238-266`）．聞くこと 5．RX-5 は AGENTS の危険の定義（queue，deadline，identity，lifecycle，FFI の持ち主，fake と実機の境）に当たらないので「危険でない」のまま．protocol は owner が決める．
  - owner の単位：**採る**＝Astra M5．v2 §8.2．
  - 汎用性：word 幅は**採る**（v2 §12 の 7）．「送信がなければ零の領域を取らない」は**退ける**：32 KiB で，守りの (2) を一つの形に保つ方が安い．
- **m1**（UR-13d の「全 port」は code と違う）：**採る**．code は接続した送信 port だけ（`arm.rs:219,233`）．spec の文を code に合わせる．v2 §2.1，§8.4．
- **m2**（1 GbE の upload の出典）：**採る**．VERIFIED `bench/2026-12-08-8c-1gbe/README.md:25`（106.4〜106.7 MB/s）．v2 §2.4．
- **m3**（改名の波及）：独立の commit と `rules.py` は**採る**（v2 §14.1 の「RX-1 の頭」）．「schema に波及」は**退ける**：`schemas/radio/envelope.v1.json:172` の `replay` は envelope の object で Q2 は変えず，selector の鍵を持つ schema はない．bench の記録も変えない．
- **§3 R1〜R9**：**採る**．v2 §11.2（R1 の数の一致と C API，R3 の CaptureSink（R3b），R5 の残り，R9 の片側の異常）．
- **§4 の owner の問い 1〜4**：1 は Q5′．2 は Q6 と聞くこと 2．3 は R3b の後に owner が値を採る．4 は聞くこと 5．

## review になく v2 で足したもの

- 受信 Replay の stream も prepare で SampleClock を宣言し続ける．schedule の時刻は宣言した clock の rate で数えるので（`crates/ezsdr-kernel/src/coordinator/pipeline.rs:795-825`），宣言しないと Spec の `start_rx` が arm で `KC-16: ... has no stream clock` になる．v2 §4.2，§10 の RM-3．
- validate も arm も `start_rx` の param を見られない根拠（SB-2，SB-16，SB-30 は鍵と値だけ，KC-17）．v2 §4.2，§13．
- MockRadio は今 param のある `start_rx` を `MR-29` で refuse する（`crates/ezsdr-mock-radio/src/lib.rs:2008-2013`）ので，共有の parser と文が要る．v2 §4.3．
- 分け前の範囲の確かめ（今の `check_record`，`arm.rs:24-34` は零の領域しか見ない）．v2 §7.1．
- Python の `next_at` は受信 Replay の読み出しの前は `Error`（`python/ezsdr/session.py:668-694`）．v2 §4.2．
- 段の順：RX-1 で両 Provider の host の道に `samples` を入れ，Mock だけが `samples` を受ける間を作らない．v2 §14.1．

## 再確認（v3）

対象は v2（写しは `design.v2.md`）への再確認：Astra（GPT-6／Codex，`recheck-astra.md`．FAIL，Blocking 2，Major 4）と Neon（Gemini 4 Neon，`recheck-neon.md`．FAIL，Major 3，Minor 3）．書き直しは `design.md`（v3．以下の §は v3）．owner の再確認-A（台ごとの制限はしない．判定は port ごとの fullness だけで，record の報告は数えて async 行に残すだけ）と再確認-B（`replay: { tx, rx }`）を入れた．指摘は UHD 4.10 の source と `447e56ec` の code と spec で照らした．再確認の review はもう回さないので，**後へ** には失敗を先に示す段の test plan（と bench の R）を書く．

### owner に戻すもの・聞くこと

**なし．** 二人とも前提が偽の決定を示さなかった（Astra §5，Neon §3）．Neon は v2-5 の前提（envelope は construction で決まる）を真と示した（`crates/ezsdr-radio-uhd/src/provider/mod.rs:351,403-404`，`crates/ezsdr-mock-radio/src/lib.rs:534`）ので §13 を VERIFIED にした．v3 の直しは決まった形と今の規則（UR-17 の missed start と保留の cut，RM-17 の tail，RM-25 の ready，UR-28a の drain）の中に収まる（§15）．

### Astra（`recheck-astra.md`）

- **§1 の failure scenarios 2，4**：2（掃除の後に片側だけ残りが着く）は下の B1，M2 で，4（片側の読み直しの直後の Run の終わりの二重計上）は M4 で処分した．1，5 は Astra の見たとおり解消，3 は R4 のまま．
- **B1**（`w` が block_len を使い，遅い正常な受信を missed start や sequence と誤る）：**採る**．§6.1 の `w_r`＝Replay の道の spp の packet 一つ＋3 ms で，block_len を渡さない（`x3xx::rx_wait_ticks(spp, spp, …)`．DDC の出力の packet は入力と同じ長さ：`UHD/fpga/usrp3/lib/rfnoc/axi_rate_change.v:24-25`）．D＝2040 で 23.36 ms（今の `w` は block_len＝1 で 3.01 ms：`crates/ezsdr-radio/src/x3xx.rs:433-436`，`provider/mod.rs:313-315`）．§2.1，§10 の RM-17 に一文．「R1/R5 に最小の block_len」は**退ける**：`w_r` は block_len を見ないので，それを示す R6 に block_len＝1 を入れれば足りる（一番低い rate と `samples` < spp は R5，R6 に入れた）．**後へ**：RX-2 の test plan（`w_r` の値．D＝2040，block_len＝1 で 23.36 ms，200 MS/s で 3.01 ms），RX-4 の test plan（Fake の fullness は spp の packet ごとに増える〈§9.2〉ので，D＝2040，block_len＝1 の正常な start が missed start にならない．S24），R6．
- **B2**（port のない報告を独立した stream が吸う．Stop が報告に頼る）：**採る**（再確認-A）．§6.3：判定は port ごとの fullness と自分の Stop だけ．報告は UR-28a の drain（device に一つ）が async 行に一度書くだけで，出し直し，cut，分類に使わない（§4.5，§8.1 の `record_poll`，§8.2）．Stop は「その時の fullness で `g_p` が cut に届いたら，届かなければ cut＋`w_r` で」止める（§6.2．UR-17 の保留の cut の形）．報告で分ける案は §5 の O で退けた．**後へ**：RX-4 の test plan の S23（同じ装置の 2 stream：s0 の確認の間に s1 が報告を吸う，s1 の overrun の間に s0 を Stop）と S9b（報告と fullness が食い違う），R6（同じ装置の 2 stream，報告の数）．
- **M1**（出し直しの T1 と開始の index がずれる）：**採る**．§6.4：`i1` を align に上げ，命令の時刻も `T1 = O + i1·比` に揃え，上限との比較も揃えた後（`T1` ≥ 上限なら命令を出さない）．**後へ**：RX-2 の参照 model（揃えた `i1`），RX-4 の test plan の S9（丸める前が奇数になる時刻で，DRAM の `i1` が sample `i1`），R6．
- **M2**（arm の restart が分け前の範囲を保証しない）：**採る**＝Neon N-1(1)．§6.1 の掃除と §8.4 の (4)：使う port ごとに `record(base_p, 分け前_p)` を置いてから restart（UHD の既定は offset 0・全メモリ：`replay_block_control.cpp:184-190,549-550`）．使わない port は restart しない．reclaim は radio の stop だけで，掃除は次の arm が自分の範囲でする．**後へ**：RX-3 の test plan（Fake は既定の範囲を持ち，範囲を置かない restart が他の分け前や零に書けば失敗．S21，S22），R7．
- **M3**（`recv(timeout=w)` は一回の呼び出しの上限にならない）：**採る**．§8.1：FFI は一つの port の一 packet（`one_packet=true`．`false` は packet ごとに timeout を繰り返す：`rx_streamer_impl.hpp:161-195`），chunk は Rust がつなぎ，絶対の期限（命令＋`readout_ns(len_k)`＋`w_r`），呼び出しの timeout は `min(w_r, 期限 − now)`，packet の間で Run の終わり，abort，loss を見る（§6.5）．吸い出しにも絶対の期限（§6.5，§8.3）．**後へ**：RX-3 の test plan（ABI：一 packet，失敗の種類），RX-4 の S16b（遅れて多数着く packet の Fake で，呼び出しが `w_r` で返り stop が 1 s の中），R3a．
- **M4**（届く区間，未読，tail の境界が合わない）：**採る**．§6.3：物理（`s_p`，`W_p`），port の保証の終わり `g_p`（上限どおりでなければ最後の word を外す），論理の cut c，共通区間 `[A, B)`，publish 済みの位置 P（block ごと．`Full` で待つ block は入れない）を別に定め，`[0, c)` を先頭の欠け，publish 済み，未読，録れなかった末尾に重ならず分ける（101 sample・F＝51 は Stop なら B＝101，overrun なら B＝100 と tail．空の共通区間は §6.3 の例）．`RX_UNREAD` は `[P, B)` で P は初め A（§8.3），読み直しが尽きた tail は `[P, c)`（§6.5），Mock の fault も同じ関数（§9.1）．**後へ**：RX-2 の test plan（区間の分け方の参照 model：`s_p`，`W_p`，c，P の乱数の列で，四つが重ならず和が c），RX-4 の test plan（S16b，S16d，S20 と Mock との parity）．
- **§4 の「一部解消」の行**（Astra B4・Neon B3・Fable M1，Astra M3・Fable M3，Astra M5/M6・Neon B4/M4，Astra M7・Neon M2，Fable M2・Astra M8/M10・Neon M1）：残りは上の B1，B2，M2，M3，M4 と R1（DDC の途中の packet），R3a，R4 で処分した．「解消」の行は v3 で変えていない．
- **§5**（退けた指摘の確かめ）：Fable M2，Neon M4 の二つは退けたまま．v2-4 と link の落ち：**採る**．§6.3 の `[A, P)` は drop-class の link の落ちを link が数え（`link_dropped`，HD-5），`RX_UNREAD` にも tail にも入れない．§8.3，KL-61 (e)．**後へ**：RX-2 の test plan（Mock で drop-class の link が落とす列：`link_dropped` に入り，`rx_unread_samples` に入らない），R3b．

### Neon（`recheck-neon.md`）

- **§0 の失敗シナリオ 2，3** は下の N-1，N-2，N-4a で処分した．§1 の「解決」の行は v3 で変えていない．§1 の退けた 1〜5 は退けたまま（5 の schema は N-3）．
- **N-1(1)**（小さい `samples` で残りを吐き出せない）：**採る**＝Astra M2．§6.1：掃除は分け前全体を範囲にして restart し，静まってから `record(base_p + 4·s_p, 4·(samples − s_p))`．8 B の範囲では 1 packet（7 984 B）の残りに約千回の restart が要ることも書いた．**後へ**：RX-3 の test plan（Fake で 1 packet の残りと `samples`＝2：掃除が通り port は使えるまま，record に古い word がない），R5（`samples`＝2 の B）．
- **N-1(2)**（最初の segment と低い rate で `START_LEAD_SHORT`／`LATE_COMMAND`）：**採る**．掃除を record の前から arm（§8.4）と各 segment の読み出しの後（§7.4 の ready に入れる）へ移し，record の始めは窓を待たない（§6.1．control の数回の呼び出しで，untimed の lead 10 ms が命令の lead 5 ms を割らない．`x3xx.rs:439-440`）．最初の segment の ready は arm の終わり（§7.4）．record の直前の掃除は §5 の P で退けた．**後へ**：RX-2 の test plan（Mock の S24：D＝2040 の最初の untimed の segment に `START_LEAD_SHORT` も `LATE_COMMAND` もない），RX-4 の test plan（Fake の S24），R6（record の始めの時間．1 ms 以下は INFERRED）．
- **N-1(3)**（`rx_wait_ticks` の block_len）：**採る**＝Astra B1．§6.1 の `w_r`．block_len＝64 で 3.65 ms になる罠も消える．後へは B1 と同じ．
- **N-2(1)**（同じ装置の 2 stream が報告を奪い合う）：**採る**＝Astra B2（再確認-A）．報告は device に一つの UR-28a の drain だけが吸い，判定に使わない（§4.5，§6.3，§8.1，§8.2）．「未消費の LATE のカウンタ」は**退ける**：queue に port も時刻もない（`replay_block_control.cpp:778-787`）ので数えても帰属できず，fullness だけの判定には要らない．**後へ**：RX-4 の test plan の S23，R6．
- **N-2(2)**（片側の遅れで T1 ≥ 上限，空の共通区間，二度目の遅れを overrun と誤る）：**採る**．§6.4：`T1` ≥ 上限なら命令を出さず `s_p`＝c，共通区間が空と決まったら残りの port もその時に止める，`LATE_COMMAND` は出し直しごとに一つ．§6.3：先頭の欠け `[0, A)` を数え，二度目の遅れや `i1` の前の Stop は先頭の欠けで overrun と呼ばない．S9c．**後へ**：RX-2 の参照 model（空の共通区間の列），RX-4 の test plan の S9c（Fake：T1 ≥ 上限，二度目の遅れ，`i1` の前の Stop）．
- **N-3**（`envelope.v1.json` の変更漏れ）：**採る**（再確認-B）．§4.1，§4.5：`replay: { tx?, rx? }`（その向きを使うときだけ），RM-20 と `ReplayTerms` を改め，版は上げない．§10 の RM-20 の行，§12 の 2，§14.1 の RX-1 の頭（`replay` を `{ tx }` に移す．約 250 行）と RX-2（`replay.rx`）．**後へ**：RX-1 の頭の test plan（`rm_20_schema_freeze`〈`crates/ezsdr-radio/tests/radio_model.rs:492`〉が新しい形で先に落ち，schema を作り直して通る．送信だけの envelope は `{ tx }` だけ），RX-2 の test plan（受信だけの Replay の envelope が `{ rx }` だけで schema を通る）．
- **N-4a**（R4 から host の送信の reopen が落ちた）：**採る**．§11.2 の R4 に，record と読み出しの間の host の送信の reopen（`get_tx_stream` が commit する：`multi_usrp_rfnoc.cpp:493-495`，`uhd.rs:1438-1450`，`provider/tx.rs:1056`）．§2.1 の arm の行．**後へ**：R4（RX-0）．
- **N-4b**（`JOIN_BOUND` と列で待つ segment）：**採る**．§8.3：Run の終わりは読み出さず掃除もせず（途中の掃除も restart の間でやめる），呼び出しは一 packet で `w_r` 以下，待ちはどれも絶対の期限つきで，D＝2040 でも約 4·`w_r`（94 ms）．列で待つ segment と録り中の segment は P＝A で `RX_UNREAD { lost: B − A }`．S16d．**後へ**：RX-4 の test plan（S16b，S16d．静まらない port と遅れる packet の Fake でも stop が `JOIN_BOUND` の中）．
- **N-4c**（受信だけの Replay の `check_rates(Dir::Rx)`）：**採る**．§8.4：rate の確認は向きごと（受信 port があれば `check_rates(Dir::Rx)`．今は送信だけ：`arm.rs:218`）．§10 の UR の行．**後へ**：RX-3 の test plan（受信だけの Replay の arm の後に `rates_checked.rx` が true）．
- **§3 (1)**（決定の表の v2-2 の書き方）：**採る**．行を「効く時刻は予約のときに `max(at, now, 前の上限)`，origin は RM-25 の `max(効く時刻, 前の cut＋lead, ready＋lead)` で，読み出しの待ちは ready に入る〈未来の `at` には足さない〉」に直し，「orchestrator が書き方を直した」と注した．決定の中身（§6.2，§7.4）は変えない．
- **§3 (2)**（v2-5，v2-8 の schema の波及）：＝N-3．
- **§3 v2-5 の前提**：**採る**．§13 を VERIFIED にした（上の「owner に戻すもの」）．

### review になく v3 で足したもの

- Stop は扱うときに読んだ装置の時刻の cut と，port ごとの fullness で止める（§6.2．報告を見ない．UR-17 の保留の cut の形）．
- record の始めは窓を待たない形に分け，掃除を arm と読み出しの後へ（§6.1，§7.4）．§5 に退けた案 O（報告で分ける），P（record の直前の掃除）．
- reclaim の settle は radio の受信の stop だけ（§8.4）．Mock の overrun の fault の `W` を §6.3 の関数に通す（§9.1）．
- §2.2 に radio の止まり方（止まった radio への stop は何も流さない，遅れた命令は流さない：`radio_rx_core.v:183,486-489,530-538`）と DDC の packet の長さ．付録の「読んでいないもの」に DDC が Stop の端数を次の record に残さないか（R5）．
- S6（D＝1 と D＝2040 の Stop で偽の tail がない），S9c，S16d，S23，S24 と §14.3 の各段の test plan．§15 は決まった状態だけに縮め，§4 の「§15 Nx」は決定の v2-x を指すようにした．
