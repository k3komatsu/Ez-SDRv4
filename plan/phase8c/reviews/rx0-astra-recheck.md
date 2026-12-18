# 受信側 RFNoC Replay — step 0 v2 狭義再審査

**Model: GPT-6（Codex）**  
対象：`design.md` v2、`dispositions.md`、初回 Fable・Astra・Neon review。読み取りのみ。  
**判定：FAIL — Blocking 2 件、Major 4 件。** 案 A と Q1〜Q6 の選択を戻す必要はない。残る問題は、主に観測できない装置状態を確定したものとして扱う箇所にある。

## 1. v2 を読む前に立てた failure scenarios

1. A の早期 Stop 後に B が始まり、A の自然終了が B を切る。
2. FIFO の掃除後、片方の port にだけ前回の残りが到着する。両方とも fullness は満杯だが sample がずれる。
3. RX の読み直しが TX Replay の制御を待たせ、lease 更新期限を越える。
4. 2 ch の片側だけ読み直した直後に Run が終了し、未公開区間が二重計上される。
5. Mock が読み出し時に送信履歴を引き直し、record 時に存在した信号を失う。

1、5 は設計上解消。3 は lock 分割で直接の競合を解消したが R4 は必要。2、4 は以下の条件が残る。

## 2. 未解消の Blocking

### B1. 正常な遅い受信を missed start／sequence loss と判定できる

**VERIFIED（設計と関数の不一致）、INFERRED（実機での発現）**  
v2 §6.1、§6.4、§8.2。Fable M1-2、Astra B4/B5、Neon B3/M3。

`x3xx::rx_wait_ticks` は `min(block_len, packet_samples)` を使う（`crates/ezsdr-radio/src/x3xx.rs:430–435`、RM-17）。UHD は `block_len=1` を受理する（`crates/ezsdr-radio-uhd/src/provider/mod.rs:313–315`）。

D＝2040、200 MHz、spp＝1996、block_len＝1 なら、w は約 3.01 ms。最初の packet の生成には約 20.36 ms かかる。`O+2w` と追加の w の時点でも正常な record の fullness が 0 であり得る。§6.4 は全 port を止めて全区間を sequence loss とする。

Replay は host の block_len で packet を途中まで取り出せない。掃除の窓についても同じ前提が崩れる。`axis_replay.v:577–592,674–705,747–757` からも fullness は入力到着の通知ではない。

**必要な修正**：Replay の開始確認・静まりには実際の上流 packet と DDC、DRAM commit を含む待ちを定義する。R1/R5/R6 に最小 block_len、最低 rate、短い有限命令を加える。現行の w をそのまま根拠にしない。

### B2. port のない報告を独立した stream が消費する

**VERIFIED（情報の欠落と競合）、INFERRED（発生順）**  
v2 §6.1(4)、§6.3、§6.4、§8.2。Astra B5、Fable M6、Neon M3。

UHD `replay_block_control.cpp:329–333,778–787` は block 共通の `_record_msg_queue` に error code だけを入れ、取得時に pop する。port と時刻は保存しない。

例：s0 が late、s1 が次の record の掃除を開始。s1 の §6.1(4) が s0 の `LATE` を吸う。s0 は §6.4 で sequence loss になる。逆に s1 の報告を s0 の再発行に使うこともできる。mutex で pop を直列化しても帰属は復元されない。

また §6.2 の Stop は「overrun の報告がなければ」と条件を置く一方、§6.3 は報告を数えるだけとしている。別 stream の overrun で Stop の cut が変わり得る。

**必要な修正**：報告の所有を Replay block 単位に固定し、開始確認が重なる場合の帰属不能を明文化する。帰属できない報告だけで再発行や cut 変更をしない。独立した 2 stream の交差列を R6 と FakeDevice に加える。

## 3. 未解消または v2 で生じた Major

### M1. 再発行の T1 と記録開始 index が一致しない

**VERIFIED** — v2 §6.4、S9。Astra B5、Fable M6。

T1 が origin から奇数 sample の位置なら、align＝2 で `i1` は一つ後になる。radio を T1 に開始して DRAM の `i1` に書くと、正常な側の `i1` と一 sample ずれる。RM-25、SC-13、UR-17（`design/18-uhd-radio.md:382`）に反する。

`i1` を決めた後、実際の命令時刻と `applied` を `O + i1·p/q` に揃え、上限との比較も揃えた後に行う。片側だけ late、丸め前が奇数の列が必要。

### M2. arm の restart が分け前の範囲を保証しない

**VERIFIED** — v2 §7.1(3)、§8.4、S21/S22。Astra M7、Neon M2。

UHD `replay_block_control.cpp:181–190,545–550` は全 input port の初期 record 範囲を **offset 0、size 全メモリ** に設定する。`record_restart` はその設定を使う（同 `:223–239`、`axis_replay.v:679–690`）。既存 wrapper も単なる restart（`cpp/replay.cpp:137,568–572`）。

従って open 直後に全 port を restart しても「残りは各分け前の先頭に入る」という §8.4 の根拠はない。未使用 port には分け前自体がない。役変更後の reclaim でも同じ確認が要る。

掃除用の書込み範囲と port 順を明示し、各 restart の前にその範囲を設定する。零領域の書込み前に掃除する順序自体は妥当。

### M3. `recv(timeout=w)` は一呼出しの w 上限にならない

**VERIFIED** — v2 §8.1、§8.3。Astra M4/M6、Fable M3、Neon B4。

UHD `rx_streamer_impl.hpp:154–182` は `one_packet=false` なら packet ごとに同じ timeout で `_recv_one_packet` を繰り返す。UR-17（`design/18-uhd-radio.md:372–373`）も明記している。

複数 packet の chunk を一回で受け、各 packet が timeout 未満で遅れて来れば、呼出し全体は w を越える。loss 観測と `JOIN_BOUND` 1 s の根拠が成立しない。Q5′ で終了時の新規 readout を消しても、進行中の呼出しは残る。

FFI を 1 port・`one_packet=true` に固定し、Rust 側で chunk を組み立てる。排出にも絶対期限を設け、packet 間で End/loss を確認する。R3a と S16b に遅延多数 packet の列を加える。

### M4. 有効区間・未読区間・tail の境界が一致しない

**VERIFIED（設計内の矛盾）** — v2 §6.2–6.5、§8.3、§9.1。Astra M2/M8、Fable M1-3/M1-5、Neon M3。

- §6.3 は短い record の最後の word を外すが、`b_p=a_p+2F_p` のまま `min b` と tail を計算している。例えば 101 sample で停止、F＝51 なら、最後の word を外した保証範囲は 100。§6.5 の「奇数の cut もそのまま届く」と両立しない。
- 片側の開始 `a1=100`、他方の終了 `b0=80` なら共通部分は空。`[max a,min b)` の読み出しと `[min b,cut)` の tail だけでは、先頭の欠落を記録できない。
- §8.3 の「最初の未配達」が 0 で、実際の共通開始が 100 のまま終了すると、未録音の先頭を `RX_UNREAD` に含め得る。さらに `Block` が chunk の途中で Full を返した場合、公開済み prefix は chunk 境界にない。

**必要な修正**：物理 word 数、保証された共通区間、論理 cut、publish 済み cursor を別々に定義する。空集合、未読、末尾損失を重複なく分割し、Mock の fault でも同じ保証範囲を使う。RM-16/17/25、SC-13/20a が基準。

## 4. その他の初回 Blocking／Major の処分照合

同じ指摘をまとめた。以下の VERIFIED は設計上の処置と根拠の照合であり、未実施の bench 成功を意味しない。

| 初回 | 判定 | v2 と根拠 |
|---|---|---|
| Fable B1/B2、Astra B1/B2、Neon B1 | 解消 VERIFIED | §5 J、§8.3。`module_api.rs:1168–1206`、`stream/link.rs:119–136`、HD-6/10/11、RS-6 step 3、KC-46b。stop 中の読出し・publish を廃止 |
| Astra B3、Neon B2、Fable M4/M5 | 解消 VERIFIED | §4.2、§6.2、§14.1。`timeline.rs:253–264`、RM-21/25、`server/src/lib.rs:372–377`。segment 所有の上限、cold、T0、両 Provider の host 経路を区別 |
| Astra B6 | 解消 VERIFIED | §8.1。RM-28、`x3xx_radio_base.yml:38–59`。slot と fe を配線・命令の両方に使用 |
| Astra B4、Neon B3、Fable M1 | 一部解消 | §6.1 の restart と内容照合は妥当。FIFO 非 clear は `axis_replay.v:581`。残りは B1/B2/M4。DDC の途中 packet は R1 で INFERRED |
| Astra M1、Fable M7 | 解消、実測待ち | §11.1–2。B10 を D＝1 の onset 範囲に限定。C API、D、R4、R10 の実測を分離 |
| Astra M3、Fable M3 | 一部解消 | §6.5。`axis_replay.v:1067–1070`、`rx_streamer_impl.hpp:171–195`。全 port の確認後に公開、chunk 全体の再試行は妥当。旧 packet 排除は R3a、終了上限は M3 |
| Astra M5/M6、Neon B4/M4 | 一部解消 | §8.1–2。`uhd.rs:837–849`。stream owner と recv lock の分離は妥当。報告は B2、呼出し時間は M3、TX 同時動作は R4 |
| Astra M7、Neon M2 | 一部解消 | §8.1/8.4。`cpp/replay.cpp:97–125,505–511`、UHD `graph.cpp:286–298`、`arm.rs:195–235`。一度の commit と TX のみの零再生は妥当。掃除は M2 |
| Fable M2、Astra M8/M10、Neon M1 | 一部解消 | §4.4、§6.5、§7.3。SC-20a、RM-32/38、HD-5。radio 全体の直列化と R3b は妥当。tail は M4 |
| Astra M9 | 解消 VERIFIED | §9.1、MR-35、`ezsdr-mock-radio/src/lib.rs:801–834`。record 時に sc16 を固定 |
| Astra M11/M12、Neon M4 | 解消 VERIFIED | §4.2–3、§14.2。`spec.rs:80–91`、`protocol.rs:238–266`、HD-10。`provider/mod.rs:403–404` で通常 construction 時に envelope を格納済み |
| Astra M13、Neon M4 | 解消（将来の実装は INFERRED） | §12.7。`radio/src/replay.rs:60–76` は word 幅を引数に取る。block ごとの計算と X3xx 固有の port 選択を分離 |

## 5. 退けた指摘と owner 決定

- **Fable M2 の DropNewest 再送を退ける処置は正しい（VERIFIED）。** HD-5、SC-20b で拒否した block は carry に計上済み。同一 sample の再送は観測と食い違う。
- **Neon M4 の RM-35 逆転説を退ける処置は正しい（VERIFIED）。** v1 §4.1 の物理的な下限・上限と、RM-35 の `UpperBound: p≤m`、`LowerBound: p≥m` は整合。v2 の改称で十分。
- **Neon M4 の RX 専用時の零予約削除を退ける処置は妥当（VERIFIED）。** `replay.rs:68–76`、`x3xx.rs:480`。予約費用は 32 KiB。M2 は予約の存否とは独立。
- **owner の決定自体を覆す根拠はない。** ただし v2-4 の「publish した chunk は届く」は HD-5 の drop-class 損失を免除できない。§4.4(e) と整合するよう、Provider の公開済み範囲と capture の実受領範囲を区別すること。`RX_UNREAD` に link drop を含めない。

**FAIL**