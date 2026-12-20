# 段 K plan review の処分（brief v2，test plan v2）

review：`plan-review-astra.md`（Astra medium，FAIL：B1，M1〜M7，m1〜m2），`plan-review-neon.md`（Neon，FAIL：B1，M1〜M3，m1〜m2）．行番号は `main` の `f90f7f81`．serde 1.0.229，serde_derive 1.0.229，serde_json 1.0.151，schemars 1.2.2（`Cargo.lock`）．
略号は brief と同じ（`K/`，`KT/`，`A/`，`NN:L`）．B＝brief v2，T＝test plan v2．書いた人：Opus（読むだけ），2026-12-20．

**数**：二人が同じことを言う所を一行にまとめて 18 行．**採る 14，一部採る 4，退ける 0**．一部採るの中で退けた部分は四つ：schema の `maximum`，sample の区間印，test の語彙の `send`，手元の review target．

| # | 指摘 | 出所 | 処分 | 理由（file:line，VERIFIED は読んだもの） | 直した所 |
|---|---|---|---|---|---|
| 1 | `ClockEstimate` を derive の Deserialize にすると，`[]`，`[5]`，`[5,20]`，`[null,null]` を受けて schema（object）と食い違う．object だけを受け，知らない欄と重複を断る．T10 を両 owner で回す | Astra B1，Neon B1 | 採る | VERIFIED：serde_derive は名前のある struct に `visit_seq` も作る（`de/struct_.rs:70-92`）．`default` の欄は，足りない要素を既定値で埋める（`de.rs:808-833`）．untagged の中でも `Content::Seq` は struct に渡る（serde `private/de.rs:2349-2362`）．repo にも同じ注記がある（`crates/ezsdr-sim/src/channel.rs:69`）．`deserialize_map` だけを呼ぶ手書きの impl にすれば，配列は二つの道で断られる．一つは serde_json の `Value` と文字列で，object でなければ `invalid_type`．もう一つは untagged の `ContentRefDeserializer::deserialize_map` で，`Content::Map` でなければ `invalid_type`．重複は文字列の道でだけ書ける（`Value` の map では後の鍵が勝つ） | B §1 の 1：手書きの `Deserialize`．`Serialize` と `JsonSchema` は derive のままにし，serde の属性も schema のために残す．B §4．T T10：両 owner，配列四つ，重複，`ClockEstimate` を直に decode．T §4 の K1-6，K1-6b，K1-6c |
| 2 | T10 は schema の u64 の上限を確かめていない．`format` は評価されず，`maximum` もない．2^64 を断るのは値の表し方のせい．`minimum` は i128 で比べる | Astra M1，Neon m1 | 一部採る | VERIFIED：評価器は `integer` を `is_i64() \|\| is_u64()` で見る．`format` は keyword として通すだけ（`KT/time_model.rs:786-800`）．repo の u64 はどれも `format: uint64` と `minimum: 0` だけで，`maximum` を持たない（`schemas/sample_clock_record.v1.json` の `Rational`，`:108-116`）．**退けた部分**：二つの欄にだけ `maximum` を足すこと．そうするとほかの u64 とそろわず，schemars もそれを出さない．上限の書き方は repo 全体で決めることで，段 K の外にある．**採った部分**：T10 で，二つの欄について次の形を構造で assert する．`type`，`format: "uint64"`，`minimum: 0` があり，`maximum` と `default` がない．上限を保証するのは `format` の注釈だと書く．2^64 は decoder の側の証拠として別に扱い，文字列の literal でも試す．`minimum` は整数どうしを i128 で比べる | B §4，§10 の 4．T §0（`schema_accepts`），T10 |
| 3 | KC-24 の Test 行は 06:339（1 490 字）で，T3 の名を足すと 1 500 字を超える．06:307 は step 12 の行である．「最長は RS-19 の約 1 300 字」も誤り | Neon M1 | 採る | VERIFIED（Python の `len` で数えた）：06:339 は 1 490 字．06:307 は step 12 の violation の行で，422 字．06:340 は step 7 の続きの行で，387 字．名を足した後の見積もりでは，最長が 14:120 の約 1 447 字，次が 04:186 の約 1 349 字 | B §2 #13：T3 は 06:340 に引く．長さを数え直した．1 500 字を超えそうな行は続きの行に分ける |
| 4 | 偽の Provider で，Stop と再開の判断が競る（`stopping` を読んだ後でも登録できる）．普通の Stop のとき区間を end しない．門の位置が決まっていない | Astra M2，Neon M2(2) | 採る | INFERRED（v1 の手順を読んだ）：v1 では `stopping` の確かめと登録が同じ lock の中にない．門は確かめの前にしかなく，Stop で終わるときの end も書いていない（T v1 §0）．設計 §4.5 (1)(3)：Stop は再開に勝つ．一つも publish しなかった区間は origin で終える | T §0：判断と登録を一つの `Mutex` で直列にする．勝ち負けは lock を取った時に決まる．join は lock の外で行う．Stop で終わるときも区間を end する．門は二つで，判断の前と登録の後．T の (p) と (r)，K2-23，K2-24．B §3 S15・S17，§5 |
| 5 | 偽の latch が `bool` だけなので，RM-38 の普通の discard（再開の印を出した後の `Full`）を失う | Astra M3 | 採る | VERIFIED：RM-38（07:405）は，普通の discard でも跳び全体を `lost` に書くことを求め，discard で `RESTARTED` は足さない．v1 の `gap_pending: bool` では，`G` だけの印と捨てた数を作れない | T §0 の `Span`（`accepted_until` と `restart`），T12(a) (v)，K2-15〜K2-18．B §3 S16，§5 の 1 |
| 6 | T13 の負荷と観測．抱える量に backlog を数えている．端数の block で (s) が落ちる．publish する前に上限を見ている．pub の行に outcome，domain，`now` がない．Sink の link は drop-class で `Full` は起きない．再開の回数だけを待つと，区間に block が一つもなくても通る．区間ごとの end と publish の数を見ていない．sample に区間印を入れて持ち越しを見る．20 回の繰り返しは補助にする | Astra M4，Neon M2(1)(3) | 一部採る | VERIFIED：SC-21（02:241）で Sink の link は drop-class であり，SC-20 で drop-class は `Full` を返さない．`output_docs` は `drop_oldest`（`KT/support/paced.rs:834-850`）．**退けた部分**：区間印．偽は sample を持たず，block を区間の origin からの index で作る．そのため持ち越しは index の続き方と `lost` に出る（各区間の最初の `first` は 0，次の `first` は前の `first＋len`）．**採った部分**：抱える量は max(0, n − k) とする．n は装置が渡した数，k は root の上で時の来た数で，backlog を含まない．遅い水晶では n ≤ k なので，抱える量は 0．量るのは publish した後．pub の行に domain，first，len，flags，lost，outcome と判断の `now` を書く．終わりは test が record から自分で計算する．flag は Provider の pub の行で見る（`Full` は T12(a) だけ）．区間 1 と 2 にそれぞれ pub が一つ以上あるまで待つ．すべての区間の `ended_at` と pub の列を見る．20 回の繰り返しは補助にする | T §0，T13 (u)(f)(i)(s)，K2-19〜K2-22，§6．B §3 S8・S9 |
| 7 | T14 から capture の admission が抜けた | Astra M5 | 採る | VERIFIED：Output の target は `now` を返す（`K/coordinator/pipeline.rs:1259-1264`）．untimed の Vocabulary は coercion の `at` を付けて，時刻つきの update にする（`K/session.rs:368-384`）．Session で capture する rig は `KT/coordinator.rs:4203-4240` にある．Kernel の dev-dependency は要らない | T T14：窓の中で `capture`（`at` なし）を出し，`Admitted`，coercion＝now，`rec` に届くことを見る．T15 にも同じ数の `at` を与える．K2-4，K2-5．B §3 S4・S13 |
| 8 | T2 と T3 の観測が足りない．50 000 は deadline で，dispatch の時ではない．(d)(e) を「(b) と違う」で見ると空振りしうる．lead の境，`burst_requested`，`burst_untimed`，非 repeat の send も見る | Astra M6 | 一部採る | VERIFIED：時刻つきの schedule は start のときに admission と dispatch を済ませ（`pipeline.rs:353-392`，`:835-872`），その瞬間が deadline になる．Session の時刻つきの burst は，now＋lead より前でも断られない．`K/coordinator/admission.rs:135-152` が断るのは Module の `RejectAtPlan` だけで，`LatePolicy::decide` を使うのは Provider（`K/stream/burst.rs:118-120`）．負の index も断らない（`burst.rs:32-45`）．admission は `repeat` を読まない（`admission.rs:135-152`）．**退けた部分**：test の語彙に非 repeat の `send` を足すこと（`KT/support/doubles.rs:138-142`）．時刻つきの非 repeat は T2(a) の schedule が通す（`tx_template` は `"repeat": false`：`KT/coordinator.rs:165-173`）．`at` なしは T3(a) と同じ道を通るので，新しい枝はない | T T2：届いた行と瞬間を分け，domain，index，root への逆変換を見る．T T3：絶対値をすべて固定する（(a) 0，(b) 10，(c) 11，(d) −1，(e) −46 875，lead ちょうど −46 875，その直後 −46 874）．`burst_requested` と `burst_untimed` も見る．`SteppedProvider` に `burst_domain:` の行を足す．K2-2，K2-3．B §3 S2・S3 |
| 9 | 先に落とすための mutant の二つが効かない．T07（優先の入れ替え）は，T7(a) の `G\|R` では差が出ない．PD2-32 は跳び 0 の場合しか消さないが，T12(b)(iii) は跳び 5 | Astra M7，Neon M3 | 採る | VERIFIED：T07 は `SEQ_DISCONTINUITY` と `RESTARTED` の順を入れ替えるだけ（mutations.json の T07．`K/stream/continuity.rs:139-153`）．PD2-32 が効くのは `first && self.loss` の枝（跳び 0）だけ（`A/src/stream_clock.rs:144-159`）．(i) は跳び 0 なので PD2-32 で落ちる．(ii) の decimator は出力の grid で跳び 3 で，PD2-16 にすると 12 になる．(iii) は domain の替わり目で残すべき pending の印で，PD2-28 の `emitted()` で消える．どの mutant も一つの case しか変えないことを，読んで確かめた | T §4：K2-8（`RESTARTED` の腕を `Unknown` に），K2-9（`(None, None) => Some(0)`），K2-12〜K2-14（PD2-32，PD2-16，PD2-28 と同じ mutant を T12(b) の filter で） |
| 10 | T11 の topology：`Shape` は src → prod → tap で，producer は一つしかない | Astra m1，Neon m2 | 採る | VERIFIED：`A/tests/stream_clock.rs:70-120`．source の clock も port clock なので（`declare_port_clock`：`A/src/stream_clock.rs:472-475`），一段で port から port へ写す道を通る．NX-5 の id の順（`prod` < `src`）により，prod が A の block を読むとき最後の record は B になっている | T T11：同じ script を gate と decimator の二つの Run で走らせる．二段は作らない |
| 11 | scripted source では `op["estimate"]` でなく `op.get("estimate")` を使う | Neon m2 | 採る | VERIFIED：serde_json の `Index` は，無い鍵に `Null` を返す．`null` を推定とみなさないため | B §1 の 2 |
| 12 | K2-2 の filter は一本に絞る | Neon m2 | 採る | mutate.py の行は filter に一つの test 名を書く．殺した test を一つに決めるため | T §4：K2-2 は T3．同じ mutant を T4 の filter で K2-2b にした |
| 13 | PB31b の説明が誤り．`is_lt → is_le` ではなく，`&& at.try_cmp(*end)…` を消す mutant | Neon m2 | 採る | VERIFIED：PB31b の `new` は空文字列（mutations.json） | T §4：T5 の行 K2-6 は，境を `is_lt()` → `is_le()` にする行として新しく足した．PB31b の説明は直した |
| 14 | 行ごとの `/tmp/k-target-<row>` は毎回全部を build し直すので重い．review target を使い回し，表の行は `remote_mutate.py` で回す | Neon m2 | 一部採る | revise task と S1a の処分 #22（`plan/maintenance/reviews/s1a-dispositions.md:31`）：mutant は checkout にも写しにも当てず，`remote_mutate.py` で回す．**退けた部分**：手元の review target を使い回すこと．手元では mutant を回さないので要らない | B §5 の 4，§8．T §5 |
| 15 | T8 の観測：`take_values` には `reads` の設定が要る．`CLASSES` は Simulation と HardwareInLoop の二つ | Astra m2 | 採る | VERIFIED：`crates/ezsdr-exec-native/tests/common/mod.rs:101-103`（`reads`），`:131-133`（`take_values`．読みの誤りは panic になる），`:402`（`CLASSES`）．device-paced の既存の test は HardwareInLoop と Hardware を回している（`tests/timers.rs:42-54`） | T T8：各 step の前に `reads("c", [("a", until)])` を設定し，値の列を固定する．device-paced は HardwareInLoop と Hardware で回す．K2-11 |
| 16 | K1 の wire の mutant に，port の decode で `estimate` を落とす行も足す | Astra §3 | 採る | VERIFIED：wire から record へ写す port の腕は，stream の腕と別の行にある（`K/time/domain.rs:225-247`） | T §4 の K1-9b |
| 17 | 各 sub-step で，新しい test と freeze の test を変数なしで回すことを書く | Astra §3 | 採る | — | B §8 |
| 18 | owner への問い（record の欄の名と単位）．二人とも (A) を支持する．Astra は，Q-C で決まっているので問いにしなくてよいと言う | Astra §4，Neon §4 | 採る | VERIFIED：設計 37 の owner の決定に Q-C がある．§13 は「owner に残る問い：なし」で，着地で見せるものに §7.2 の表がある（`plan/maintenance/37-untimed-devices.md:404-408`） | B §12．T v1 の §8 を消した |

**その他**：Neon は「手書きの Deserialize にすると，schemars が想定と違う keyword を出さないか」と書いた．`JsonSchema` は derive のままで serde の属性を読むので，出す schema は変わらない（INFERRED）．B §10 の 4 と T10 の構造の assert で確かめる．

## 規模（言い直し．INFERRED）

- K1：production 約 140 行（手書きの Deserialize 約 40 行を含む），test 約 350 行，spec 約 10 か所，schema 3 本，mutation 14 行（ほかに PD2-10 の anchor を直す）．
- K2：偽と道具が約 450 行（lock と門，`Span` の latch，`samples_by`），test 約 1 200 行，spec 約 15 か所，mutation 25 行．
- 合わせて test と偽で約 2 000 行，mutation は 39 行になる．設計 §9 の見積もり（test 1 000〜1 500 行，mutation 5 行ほど）を超える．増えたのは，S1a と同じく assert ごとに落ちる証拠を付けたため．production の code の量は変わらない．

## lane 1（plan 36 S1b）との重なり

B §11 に表で書いた．file で重なるのは `plan/maintenance/tools/mutations.json` だけで，両方が末尾に行を足す．anchor を直す行は別々（K は PD2-10，S1b は P156 と N74S5-RXQ-PRE）．schema の file は別で，再生成ではどちらも名を指した freeze test にだけ変数を付ける．MockRadio と `A/tests/stream_clock.rs` の rig への影響はないと見ている（INFERRED）．

## 残る不確かさ

1. 偽の lock の原子性（判断と登録が一つの lock の中にあること）は，決定的に割り込ませる手がないので，読む review で確かめる（K2 の Opus＋Neon）．
2. 次の期待は読んで出したもので，走らせていない（INFERRED）：T2 の届いた `until`（≤ 50 000），T3 の絶対値，T14 で Session の手動の時計を試験の thread から進めること，T15 の期待．最初に走らせて合わなければ，止めて報告する．
3. record の中の derive の struct も配列を受ける（INFERRED．読んだが走らせていない）：`TimePoint`（`K/time/point.rs:21-23`），`PortRef`，`Rational` の `Parts`（`K/time/rational.rs:25-33`）．段 K の前からあり，K の差の外にある．別の issue の候補．
4. T13 は壁時計の Run である．回数と flag は `now` から計算するので決まるが，host が重く待ちの上限（10 s）を超えれば落ちる．

## K1 の sub-step review（Opus PASS with minors，Neon PASS with minors）
- Opus m1 = Neon m1（`domain.rs:148` の日本語の comment）：採る．orchestrator が英語に直した．
- Opus m2（TM-13d が K2 で入る TM-13b の文を先に引く）：brief §9 で受けた．K2 で足す．
- Neon m2（K1-7 は T9 の (3) でなく (2) で落ちる）：採る（記録だけ）．(2) も (3) も assert で落とすので行は有効．test plan §4 の K1-7 の欄は「(2)，(3) も」と読む．

## K2 の sub-step review（Opus PASS with minors，Neon PASS with minors）
- Opus m2（test plan が tree にない）：ここに記録する．K2-11 と K2-23 は，plan の書く assert より一つ手前で落ちる（どちらも mutate した値そのもので）．K2-11 は T8 の `fired` が早鳴りの値になる所，K2-23 は `fake:restart_skipped` が出ない所．
- Opus m1（A5 が偽の `end_of` と循環）：採る．`untimed.rs` の A5 で期待の終端を i128 でその場で計算（A1 と同じ式）．
- Opus m3（`end` が失敗しても `fake:end:` を記録）：採る．成功のときだけ記録する．失敗を期待する test はない．
- Neon 1（KC-29 の Test 行の「none named」）：採る．「none named for an inexact related-domain `advance_to` and for …」に狭めた．
- Neon 2（spec 02 §8 の表に file 名がない）：採る．`(`stream_clock.rs`)` を足した．
- Neon 3（K2-23 の `old`/`new` の字下げ）：採る．16 空白に直した．

## 段 K の step-end code review（Astra high FAIL：Major 2，Minor 4．Neon PASS with minors：Minor 3）
- Astra Major 1（外側の record〈`StreamWire`/`PortWire`〉は derive のままで JSON 配列を受け，K で 8 要素の配列が新しく通る．schema は object だけ）：採る．外側も object だけを受ける（`deserialize_map` に限り，既存の wire に委譲して未知鍵・重複鍵の拒否を保つ）．両 owner の 7・8 要素の配列を断る test と mutation row．`TimePoint` など内側の derive の配列は K の前からあるので別 issue（凍結前の点検に回す）．
- Astra Major 2（drift の幅の経過時間 `d` が名目か実際か決まらず，−5% の偽は名目で測ると幅を超える）：採る．orchestrator の判断：`d` は **clock の上の経過**（その sample の clock の上の瞬間 − 開始の sample の clock の上の瞬間，root tick）．reader が record だけで計算できる側．上限は `uncertainty_ticks + ⌈d·ppb/10^9⌉`．TM-13d の文に入れ，設計 37 §7.2 の行も合わせる．偽の −5% は `52_631_579` ppb 以上にし，正負の rate 誤差を純粋な算術 test で固定する．Q-C（書くなら保証）の意味を正確にするだけで owner の決定は変えない．
- Astra Minor 1（T10 の表が schema の上限検査を過大に言う）：採る．表の文を直す．`maximum` は足さない（dispositions #2）．
- Astra Minor 2（K2-21 が worker の起床時刻に依存）：採る．保持量の計算を純関数に切り出し決定的な test に K2-21 を付ける．
- Astra Minor 3（T13 が link への publish を保証しない）：採る．rig の出力 link が一本であることを確かめ，待ち条件に `rec:block:` を一件以上．
- Astra Minor 4（TX の双子が `{}` を試していない）：採る．TX の双子は `ClockEstimate::default()`，record が `Some(default)` を assert．
- Neon Minor 1（T13 (i) が `registered` を待たず，A4 の `discarded > 0` が抜け）：採る．
- Neon Minor 2（T10 に `null` の後の重複鍵が無い）：採る．
- Neon Minor 3（spec の Test 引用の位置と §8 表の file 名）：採る．

## 直しの再確認（Opus FAIL：Major 1，Minor 1．Neon PASS with minors：Minor 1）
- Opus Major 1 = Neon Minor 1（あいまいな「root time since the start's sample」が `ClockEstimate` の doc〈`domain.rs:143`〉，そこから作る schema 3 本の description，design/01 §4，37 の §7.1 の形の行に残る）：採る．文だけの直し．doc を「the distance on the clock」に直し，schema 3 本を名を指した freeze test で作り直す（版は上げない）．re-check は Neon 単独．
- Opus Minor 1（上限を二つの欄の和で書くと drift だけの record の意味が決まらない）：採る．TM-13d と 37 の行を「後の sample の差は開始の sample の差より ⌈d·ppb/10^9⌉ までしか大きくない」という伸びの形にする．
- Opus の注（元の K2-21 の誤り〈call site の `held(n, span.next)`〉は再び T13 だけで捕まる）：受ける．call site は一行で `held` の引数の取り違えだけ，T13 で捕まる．記録だけ．
- Neon の text re-check（PASS with minors）Minor 1（37:74 の §4.3 が和の形のまま）：orchestrator が伸びの形に揃えた．
