# Fable の adversarial review — 時刻を持たない装置と時刻のつながりを失う装置（draft v2：P+）

- reviewer：Fable 5.2（`claude-fable-5-2`）．対象：`design.md`（v2），`main` `aa923cc9`．読むだけ（build・実行なし）．
- 印：VERIFIED＝spec・code を今回読んだ（行つき）．INFERRED＝推論（確かめ方を書く）．外の source（HackRF・bladeRF）は読み直していない．
- 結論：**FAIL（狭い）**．P+ の向きと「coordinator の code を変えない」は保つ．Blocking は無い．Major 4 件はどれも凍結前の文 2〜3 か所と test の追加で閉じ，owner に戻すのは M1 の数字一つ．直した v3 は narrow re-check で足りる．

## 0. draft を読む前に書いた failure scenario

| # | 筋 | 結果 |
|---|---|---|
| F1 | 欠落のたびに clock を替えると，coordinator が「走っている clock」を古いまま握る | 起きない．`running_clock` は毎回 registry を読む（`coordinator/state.rs:505-507`．使う所は `admission.rs:143` と `pipeline.rs:1272` だけ：grep VERIFIED） |
| F2 | 区間 N を `end` してから区間 N+1 を register するまでの窓 | Kernel は壊れない（RS-19 は origin の項を飛ばすだけ：`pipeline.rs:1272`）．test が無い → M4 |
| F3 | 装置の水晶と host の時計の rate の差で，sample の時刻が root の now からずれ続ける | **M1** |
| F4 | block の時刻が Authority の now より先になる | **M1**（MA-20） |
| F5 | schedule の `offset_ticks` が sample の index とずれる（origin≠T0） | 規則違反ではない（SB-16 は `T0 + offset·ratio`：03:189）．見え方と test → m3 |
| F6 | `at` つき capture が `ended_at` と次の origin の間に落ちる | 通る．新しい clock の sample 0 から，幅 0 の gap（`lost` なし）を保つ（`ezsdr-sink-capture/src/lib.rs:693-702, 749-760`）．test が無い → M4 |
| F7 | TX の `at` の遅れの判定 | host の root の上で比べる（SC-27）．H は host の時計で burst を始めるので正しい．問題なし |
| F8 | deadline budget が sample の時刻から測られ，drift で誤報 | 起きない．`host_now` の差だけ（`ezsdr-exec-native/src/lib.rs:213-214, 332-341`） |
| F9 | SigMF に絶対時刻が正確な顔で出る | 起きない．`sigmf.rs` は index と rate だけ（`:47-106`） |
| F10 | B の TX clock の作り直しが凍結後に Kernel の文で塞がる | **M2** |
| F11 | Mock の `untimed` profile が混ぜた Run を通す（§59） | m5 |

## 1. 問い 1：「coordinator の code を変えない」は本当か

**本当（VERIFIED，読んだ限り）．** §5.1 の 8 行を読み直した．どれも「同じ root か」と算術だけ．
- KC-15：`pipeline.rs:757-768`．KC-16：`:782-829`（`declared_sample_clocks` は arm の時点のもの）．RS-19：`:1253-1279`．KC-24 手順 7：`admission.rs:139-152` → `stream/burst.rs:32-44`．RS-30：`ending.rs:483-506`．KC-29：`stepping.rs:546-549, 627-636`．agenda は Authority の瞬間だけで切る（`stepping.rs:506-510`）．
- **block の終わりを予定の瞬間と比べる所は coordinator に無い**（grep：`ended_at` を読むのは `state.rs:506` だけ）．stream の Stop の cut，late start，`START_LEAD_SHORT` は Vocabulary（RM-16，RM-25，07:123）で，H の節の仕事．
- KC-29 の終わりと TX の `at` の遅れは host の root の瞬間だけを見る．H では host の時計が実際の基準なので正しい．
- NX-11：`instant.rs:13-32` は同じ root の算術．timer は `until`（pass の瞬間）で切る（`lib.rs:334`）ので，device-paced では host の時計で鳴る．

ただし「正確さを暗に仮定する所」が code ではなく**規則の文**に一つある → M1．

## 2. Findings

### Major

**M1．sample の時刻が now より先へ（または後ろへ）際限なくずれる．draft はこれを調べていない．owner に伝えた「ms 程度」は長い区間で成り立たない．**
- 場面：H が 20 MS/s で 1 時間，欠落なしに受信する．水晶が host の時計より 20 ppm 速い．区間の中の時刻は origin＋index×ratio（公称）なので，1 時間後の block の時刻は真の瞬間より 72 ms 先（40 000 ppb の例なら 144 ms）．USB の遅れ（ms）を約 1 分で超え，以後の block は **Authority の now より未来の時刻**を持つ．遅い水晶なら逆に遅れ続ける．
- 何が起きるか：
  1. **MA-20**（05．VERIFIED）：「`step(until)` must emit nothing after `until`」「In a device-paced class `until` is the instant the data thread's pass took」．未来の時刻の block を通す component は文の上で MA-20 に反する．守ろうとして `until` より先の入力を link に残す component は，装置が速い限り溜まり続け（20 MS/s・20 ppm で 400 sample/s），link が満ちて欠落する．今の参照 component は `until` を見ない（`ezsdr-acceptance/src/stream_clock.rs:385, 640`）ので code は動く．code に強制は見つからなかった（grep．INFERRED：網羅ではない）．X3xx では受信 block は必ず now より過去なので，この仮定は今まで試されていない．
  2. `at` つき capture と `next_at`：ずれが `ahead`（既定 0.05 s：`session.py:669`）を超えると，`at` の sample は既に過ぎており，capture は黙って遅い sample から始まる（`lib.rs:377`）．20〜40 ppm で 21〜42 分後から常に．
  3. 受信の時刻から送信の `at` を作る component（Reactor）：装置が遅いと `at` が now＋lead を割り，SC-27 で late．数分で起きる（H の半二重 G10 は範囲外だが，B の rate 変更後は `drift_uncertainty_ppb` 0 なので B には無い）．
- owner の記録（末尾の表 Q0）は「不確かさの幅（ms 程度）」「区間をまたぐ時刻差は ms 程度」．KL-新1 も「milliseconds rather than nanoseconds」．§4.3 の見積もりは 100 s のもの．**前提の数字が違う**ので owner に戻す（AGENTS §9）．
- 直し方（Kernel は文だけ）：
  - (a) 凍結前：TM-13b の一文か MA-20 に一節．「`estimate` つきの clock の block は，その幅の分だけ now より先の時刻を持ちうる．MA-20 の『`until` より後に出さない』はその幅を引いて読む」．これが無いと，凍結後の H の component は MA-20 に反するか溜め込むかの二択になる．
  - (b) owner へ：「欠落なしに続いた受信は 1 時間で約 0.07〜0.15 s ずれる．受け入れて KL に数字を書くか，Module が区間の長さに上限を置いて欠落なしに clock を替えるか（capture は二つの map になる）」．どちらも Module と KL で，Kernel は変わらない．推すのは前者（owner の方針「動けばよい」）と KL-新1 の文の直し（「per hour of unbroken receive」の数字）．
  - (c) test：M4 の T13．

**M2．TM-13e の最後の節が B の TX clock の作り直しを凍結後に塞ぐ恐れ．draft は INFERRED のまま凍結を越える．**
- VERIFIED：01:164「no radio cold key ends or restarts a transmit stream's clock (RM-21, RM-27), and RM-25 places no origin for a re-created radio transmit clock」．spec 01 は Kernel で凍結される．B2（rate の変更，判断3）はこれを偽にする．draft §4.6 は「記述なので直せる見込み（INFERRED）」「coordinator が通すかは確かめていない」．
- 場面：凍結後の B2 で review が「spec 01 の文の変更は Kernel の変更」と判定し，owner に約束した「Run の中の rate の変更を許す」が major version 待ちになる．
- 直し方（段 K に入れる．安い）：(1) TM-13e からその節を外し，「the new origin its Vocabulary places」で止める．radio の事実は RM-27 に既にある．(2) 偽の Provider の test を一つ：止まった TX stream の clock を `end` し，新しい clock を `estimate` つきで register し，次の `TxBurst` が新しい clock に admit される．code は通るはず（`running_clock` が registry を読む：`state.rs:505-507`．VERIFIED，実行は未）．

**M3．SC-12 の文が H の再開と食い違ったまま凍結する．**
- VERIFIED：02 SC-12「A block whose domain differs from its predecessor's is a rate change (TM-13c) or a SampleClock replaced at the same rate (TM-13f), **not a gap**」．H の再開の最初の block は，Provider が同じ rate で替えた clock の block で，しかも gap（`GAP_BEFORE｜RESTARTED`）．SC-13 に一節を足しても SC-12 がそれを否定する．draft §10 は「SC-12 なし」．
- Q-A で owner が退けた案 B（読み替えで凍結）と同じ形の穴．直し方：SC-13 の一節と同じ edit で SC-12 に一節（「or a clock a Provider began after a loss (SC-13), whose first block says so」）．code は変わらない（`continuity.rs` の `DomainChanged` はそのまま）．

**M4．test plan（T1〜T12）は私の見つけた失敗を捕まえない．**
T1〜T12 は「同じ root なら通る」を確かめるだけで，推定であることの帰結を一つも試さない．足すもの：

| # | test | 捕まえるもの |
|---|---|---|
| T13 | 偽の Provider が公称より速い rate で block を出し，block の時刻が `WallAuthority` の now より先になる．component，capture（`at` つき），`SetTimer` を通す | M1．coordinator・Executor・Sink のどれも断らない，溜めないことを pin する |
| T14 | 区間 0 を `end` し，区間 1 を register する前に，`at` なしの action と capture の request を入れる | F2．`running_clock` が None の窓 |
| T15 | `at` が `ended_at` と次の origin の間の capture | F6．新しい clock の sample 0 から，幅 0 の gap を保つ |
| T16 | TX clock の作り直し（M2 の (2)） | M2 |
| T2 を広げる | origin＝T0＋δ のとき，dispatch の瞬間が区間 0 の何 sample 目かを assert | F5（m3） |
| T11 を広げる | 再開の後の二つ目の入力 clock でも，出力の record が新しい `estimate` を写す | TM-13d の写しが最初の clock だけの実装 |

段 K は「非 risky の見込み」とあるが，偽の Provider の lifecycle（end → register → publish の順）を test が握るので，T の表は brief に固定して plan review（Neon 一人で足りる）に出すのを推す．

### Minor

- **m1．port clock の写しを producer の記憶に頼る．** `register_sample_clock(&handle, origin)` は今のまま通る（`time/domain.rs:473`）ので，写し忘れた component の record は正確と読める．製品の component は今は無い（port clock を作るのは `ezsdr-acceptance/src/stream_clock.rs:232-233, 474-475` だけ：grep VERIFIED）．凍結後に書かれる component のために，入力の domain を取って写す登録の関数を一つ（`register_estimated_sample_clock` の代わりに使える形）にするか，TM-13f に一節．新しい関数を二つにしない．
- **m2．`next_at` の文と docstring．** 再開の後の `Error` は「stopped, or its rate changed since」（`session.py:689`）と言うが，H では止めても変えてもいない．docstring は「exact at any rate」（`:673`）．Python は凍結後も直せる．H1 で文に「or it restarted after a loss」．
- **m3．schedule の offset は H では sample の index でない．** SB-16 の文には反しない．KL-新1 に一句．§11 の「origin を T0 そのものに」は index を保つ唯一の案なので，H1 で比べるときの判断材料に書く．
- **m4．X3xx の script が `radio.RX_OVERFLOW` を数えて欠落を調べると，H では 0 のまま．** 新しい kind の選択は凍結後の道を閉じないので良いが，「event が無い＝欠落が無い」の罠を Python の側（`stats`，文書）で塞ぐことを H1 に書く．owner（event の見え方）．
- **m5．Mock の `untimed` profile と混ぜた Run．** 断りの仕組み（epoch の `set_by`）は実機の Authority に固有で，Mock は root を確かめない（`ezsdr-mock-radio/src/lib.rs:2843`）．§59 のため，server の確かめは binding の種類でなく capability `radio.hardware_time: false` で引く（Mock の profile も同じに断る）．H1．
- **m6．H 二台，H と simulator．** UR-6 の形（binding の epoch：`provider/mod.rs:651-659`．VERIFIED）なら二台目の H も Simulation の Authority も `prepare` で断られる．成り立つ．ただし §4.2 は「binding を名指す」，§6 は「自分の Module の root」で揺れている．binding に決めて，KL-新3 と断りの文が「別の HackRF も」を含むと明記する．P+ では二台の H は記録の上で正直に書けるので，これは v4.0 の範囲の線で，物理の限界ではない（KL の Status は Ceiling で正しい）．
- **m7．B の rate の変更で，走っている他の stream の clock．** record は register の後に `estimate` を足せない（`end` 以外は不変：`domain.rs:405-420`）．カウンタが乱れる stream はすべて止まっている（clock を終えている）ことを B2 の規則に書く．RM-21 は当の stream しか止めない．
- **m8．rate の key に `cold` を与えると，X3xx の利用者に見える断りの形が変わる**（Kernel の受け入れの拒否 `ezsdr.update_class` → Provider の `radio.COMMAND_REJECTED`）．「X3xx の約束は変えない」に触れる見え方の変更なので，B2 で owner に見せる項目として §9 に書く．
- **m9．SC-25 の一文は underflow だけ．** B の「遅れて着いた最初の buffer が印なしに出る」（33 の G3）は late start で，RM-14（Vocabulary）の側．凍結後に直せるので Kernel は足りているが，KL-新4 は二つを一つの文に混ぜているので分ける．
- **m10．H の送信の 0 埋め（H8）と SC-25「the Provider fabricates no samples」．** 埋めるのは libhackrf で burst の終わりの後なので反しないと読めるが（INFERRED），最小 burst に満たない burst を 0 で伸ばすのは反する．H1 は「断る」に決めておく．

## 3. 問いごとの答え

1. **coordinator の code を変えない**：成り立つ（§1）．仮定は code でなく MA-20 の文にある（M1）．
2. **凍結前の Kernel の変更**：入っているものは最小で，待てるものは無い（`drift_uncertainty_ppb` も要る．無いと長い区間の record が偽る）．**足りないのは文 3 か所**：MA-20／TM-13b の一節（M1），TM-13e の節の削除（M2），SC-12 の一節（M3）．型と schema は足りている．
3. **Module だけで断る**：成り立つ（m6）．穴は Mock の profile（m5）だけで，server の確かめの引き方で塞がる．
4. **利用者に見えるもの**：X3xx の script は H で動くが，(i) `next_at` は最初の欠落の後ずっと `Error`（文が誤った原因を言う：m2），(ii) 時刻合わせは時間とともにずれる（M1），(iii) overflow の数は 0 のまま（m4）．断りの文は何が・なぜ・次に何をするかを言えている．EA-16 の表を変えないという主張は成り立つ．
5. **bladeRF**：owner への約束（Run の中の rate の変更）は B2 まで果たされず，その道に凍結される文が一つ立っている（M2）．SC-25 の一文は良い．
6. **test plan**：M4．

## 4. 判定

**FAIL（狭い）．** 直すもの：M1（文一節＋owner に数字），M2（TM-13e の節＋T16），M3（SC-12 の一節），M4（T13〜T16 と二つの拡張）．Minor は H1・B1・B2 の brief へ．模型 P+，`ClockEstimate` の形，SC-25，SC-13 の一節，混ぜた Run の断り方は変えなくてよい．

確かめていないこと：HackRF・bladeRF の source（v1 と pre-owner check に依る），水晶の許容差の値（INFERRED），event の collector が未来の時刻の event を断らないこと（grep で見つからなかっただけ），`tests/support/paced.rs` の `WallAuthority` の中身．
