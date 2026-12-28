# Helm で HA 非対応の controller による Taint 更新を防ぐ

mem-density / t3/advance-project-astra-neon / 2026-12-20

## M1 の方針と範囲

ローカルチャートの appVersion は 0.1.0。旧バイナリは未知のオプションを
無視するため、単に `run --leader-elect --apply-taints` を渡すと全 Pod が書き込める。
一方、kind E2E はソースからビルドした専用イメージを使う。

- HA の Deployment だけ、公式イメージに含まれる /bin/sh で起動前に同じ
  controller のヘルプを確認する。取得失敗・選出フラグ欠落時は run を呼ばずに
  非ゼロ終了する。成功時は引数をそのまま渡し、exec で PID 1 を引き継ぐ。
- タグを機能の証明に使わない。カスタムイメージにはシェルと対応 CLI が必要。
  非対応イメージでは Pod が起動できないことを日英 README と values.yaml に記す。
- 公開済み OCI 版、RBAC、通常起動、Lease 処理、検証ハーネスは変更しない。
  公開・デプロイ・既存クラスタの移行は対象外。切り戻し時は単一レプリカを維持する。

## 受け入れ条件

1. `/usr/bin/python3 tests/helm/test_controller_ha.py` で描画結果の起動コマンドを実行し、
   旧版相当とヘルプ失敗時の run 呼び出し 0 件、対応版の引数一致と PID 維持を検証する。
   既定と単一書き込みは直接起動、選出なしの複数書き込みは描画失敗を維持する。
2. `bash scripts/check.sh` 終了 0、verify の CLI 正常系と異常系、Helm 拒否条件を確認する。
3. 設計・差分を Opus 5.5 に読み取り専用で依頼する。実クラスタ E2E は CI で行う。

## 設計レビューの反映

- 旧 ReplicaSet が残る一括増台は新 Pod のチェックでは防げない。移行手順は
  旧書き込み停止、1 台での選出確認、増台に分け、1 台でのテストを追加する。
- ヘルプの表記を Rust テストで固定する。Helm の拒否側テストは既存 CI と
  scripts/check.sh に未接続のため、CONTRIBUTING.md に個別実行手順を記載する。
  保護対象の CI 設定と検証スクリプトは変更しない。
- CLI 全般の未知オプション拒否は別課題とする。

## M2 — 終了時の Lease 解放を実クラスタで検証する

2026-12-20、3 ワーカーの一時 kind 環境（Kubernetes v1.35.8）で M1 を検証した。
旧版拒否と段階移行は成功したが、6 秒の Lease で切り替えの観測まで約 7.3 秒かかった。
API サーバーは解放時の `leaseDurationSeconds: 0` を拒否した。従来の E2E は
期限切れ後の交代でも成功するため、解放の成否を区別できない。

- 終了時に保持者を空にし、既存の正の期間、resourceVersion、遷移履歴を維持する。
  他の保持者の Lease には触れず、クラッシュ時の期限切れ判定も変えない。
- 受け入れ条件は、リーダー削除直前の resourceVersion からの watch で、
  新リーダー取得前に空の保持者を観測し、その後の Taint 解除・再付与が成功すること。
  経過秒数を合否には使わない。旧実装の拒否と修正後の成功を同じ条件で比較する。
- 既存の Rust 単体テストの期間期待値を実 API に合わせ、`bash scripts/check.sh`、
  Helm 起動テストと一時クラスタの HA 検証を通す。CI 設定・RBAC・公開物は変更しない。

### M2 の実測とレビュー

- 修正前は新 E2E が `Lease changed hands without an observed release` で失敗し、
  終了する Pod のログにも HTTP 422 が残った。保持者を消して有効期間を維持した後は、
  同じ 6 秒設定で 3 回連続して明示解放、交代、Taint の解除・再付与が成功した。
- 設計レビューで指摘された停止順序を確認した。メインループは同期処理を
  完了または中断してから `leader_stop_tx` を送り、Lease の解放処理を待つ。
  Node 更新には resourceVersion を使う。通信断時のリクエスト期限は別課題とする。
- Kubernetes v1.35.8 はスケジューラーのメッセージに Taint 名を含めない場合がある。
  E2E では Pod の Unschedulable と対象 Taint を確認し、圧迫を解除すると同じ Pod が
  対象ノードに配置されることまで確認する。

### 検証範囲と制約

- Kubernetes v1.35.8、kind v0.33.0、Helm v4.3.3。コントロールプレーン 1 台と
  ワーカー 3 台で、`memd` を無効にし、合成の NodeMemoryReport を投入した。
  イメージには各ソースからオフラインビルドした controller を使用した。
  公開イメージやリリース用 Dockerfile、VAP、CI の全工程は今回の検証対象外。
- 3 回の連続試験に加え、Helm 更新後の E2E 第 5〜7 段階でも交代に成功。
  更新・削除時の Taint と一時 RBAC の解除、削除後の CRD 保持を確認した。
- 通常の Pod 削除とは異なり、アンインストール後は失効済みの Lease が旧保持者名付きで
  残った。最終更新から 44 秒後に確認した時点で有効期間は 6 秒、稼働中の Pod は 0 台。
  Lease オブジェクトの自動削除は今回の変更に含めていない。

## M3 — API 遅延・無応答時の Lease 競合を防ぐ

Opus の最終レビューで残った課題。Lease の取得・更新の API 呼び出しにタイムアウトがなく、
成功時刻を応答受信時で数え、降格が有効期間ちょうどで起きる。このため、API が遅い・応答しない
ときに旧リーダーが Taint を書ける間に、別 Pod が Lease を引き継げる。

- 安全の考え方: 他 Pod が引き継げるのは「サーバー記録の更新時刻 + 有効期間」以降。更新時刻は
  試行開始以降に採られるため、試行開始から有効期間より前に書き込みを止めれば競合しない。
  書き込み中のリクエストの余裕として、降格期限を有効期間の 2/3（既定 15 秒なら 10 秒）にする。
- 受け入れ条件（`leader_acceptance.rs`、仮想時計と偽 API サーバー、クラスタ不要）:
  - A: 無応答の API でも、最後に成功した試行開始から降格期限以内に降格し、通知する。
  - B: 成功時刻は試行開始で数える（9 秒かかった取得の後でも、降格は開始から 10 秒）。
  - C: 片道遅延 0〜8 秒・末尾が無応答／500 の組で、リーダー区間が降格期限を超えず、
    期限を過ぎた成功でリーダーにならない（性質テスト）。
  - D: 通常応答では更新を続け降格しない。409 での降格、終了時の解放、取得は変えない。
- 旧実装の降格判定は `std::time::Instant` を使い、仮想時計では進まない。新テストは A〜C が
  失敗する（旧実装は無応答で降格せず、遅延下の期限も守れない）。
- 範囲外: クラスタ上での遅延注入、Node の Taint 書き込み自体の期限（現状 5 秒）の変更、
  Node 間の時計のずれ。降格期限と Taint 書き込み期限の関係は実装後に PLAN へ記録する。

### M3 の実装と検証

- `run_leader_loop` は、試行の開始時刻で成功を数え、各試行に期限を課す（リーダーは前回成功
  から降格期限まで、それ以外は降格期限）。降格は期限の時刻に待機から起きて行う。試行は周期
  （有効期間の 1/3）を開始から数え、長引いたときは待たずに次を始める。期限後に届いた成功では
  リーダーにならない。終了の通知は実行中の試行も中断する。時刻は `tokio::time::Instant`。
- 修正前（`std::time::Instant` の旧実装）は、仮想時計では降格判定が進まず、A〜C が失敗した。
  実装を壊す変異（成功を応答受信で数える、期限を有効期間いっぱいにする、試行の期限をなくす）
  では A〜C のいずれかが失敗する。期限後の成功を除く判定だけは、試行の期限と重なるため、
  単独の変異では検出されない（境界の同時刻のみ）。
- 降格期限と書き込みの余裕: 既定 15 秒で降格期限 10 秒、余裕 5 秒。降格すると Taint の書き込みは
  中断されるので、5 秒は Node 書き込みの期限ではなく、降格の直前に送った PATCH が API サーバーへ
  届くまでの見込み。クライアントからその上限は保証できない。`--lease-duration` を短くすると余裕も
  縮む（5 秒で 1.67 秒、6 秒で 2 秒）。
- 「競合しない」の前提: ノード間の時計が合っている、送信済みの書き込みが余裕内に反映される、
  プロセスが一時停止しない。遅れた PATCH が新リーダーの Node 一覧取得より後に反映されると、
  resourceVersion が変わっていない限り反映され、新リーダーは前回状態との差分しか見ないため
  健全なノードの Taint が残り得る。以前からの弱点で、リーダーが実際の Taint を定期的に
  読み直す対策は別課題。終了時の解放も降格の余裕なしで行う。
- 既知の限界（遅延）: 片道約 2.5〜3.3 秒の遅延が続くと、書き込みは届くのに試行が降格期限に収まらず、
  リーダー不在になり得る（他 Pod も引き継げない）。片道 1.25 秒を超えて 2.5 秒未満では、更新が
  残り時間に収まらず昇格と降格を繰り返す（片道 2 秒なら 8 秒で昇格、10 秒で降格、18 秒で昇格、
  20 秒で降格）。リーダー区間が短く、Node 一覧の取得と Taint 更新が終わらないため、実質は
  リーダー不在。旧実装は保てていた遅延なので、遅延が大きい環境は `--lease-duration` を延ばす。
- 既知の限界（再試行）: kube クライアントの自動再試行（429・503・504 を試行の中で最大 15 回、指数待ち）
  は試行の内側で動くため、`fail_retry` が効かない。503 が続くと、復旧後も次の送信が降格期限を
  越えて降格することがある（降格する側に倒れるので安全）。偽クライアントにこの層はなく、テストでは
  見えない。Lease 用クライアントの自動再試行を切るのは別課題。
- 終了時の解放は最大 8 秒かかり得るが、`main.rs` は 5 秒で待ちを打ち切る（超えた分は期限切れで引き継ぐ）。

### M3 のレビュー反映（Opus、CHANGES_REQUESTED → 修正）

- [Major] 既定値では更新が 1 回失敗しただけで、再試行と降格期限（10 秒）が同時刻になり降格した。
  失敗した試行の次は周期の半分（既定 2 秒）で再試行する。成功時の周期は変えない。
  1 回の無応答は残り時間を使い切るため、これは吸収しない。
- 終了時は、リーダーでなくても保持者が自分なら解放する（中断した取得の書き込みが反映済みのため）。
  ただし降格から「有効期間 − 降格期限」が過ぎるまでは解放しない（降格前に送った Taint PATCH が、
  次のリーダーの Node 一覧取得より後に反映されるのを避ける。マージ後のレビューで追加）。
  解放の書き込みが 409 なら、読み直して 1 回やり直す。
- テストを追加: 一時的な失敗（1〜2 回）で降格しない、無応答の試行中の終了、反映済みの取得の直後の
  終了、解放の 409。偽サーバーは書き込まれた renewTime が試行開始以降であることを検査する。
  C は、取得は速く更新だけ遅い組も調べ、試行が収まる遅延では実際にリーダーになったことを確認する。
- 未検証: 実クラスタでの遅延・無応答、Node 間の時計のずれ、イメージのビルド。

## M4 — HA 起動チェックのテストを CI と検証ハーネスに接続する

M1 の `tests/helm/test_controller_ha.py`（4 件）は、手元でしか実行されていなかった。

- `.github/workflows/ci.yml` の Helm ジョブ（Helm と PyYAML を用意済み）に実行ステップを追加した。
  ここでは PyYAML がなければジョブが失敗する。
- `.harness/check.sh` の Helm 節の最後に追加した。PyYAML のある Python を `python3`、
  `/usr/bin/python3` の順に探し、なければ警告して飛ばす（CI が必ず実行する）。
- 完了条件: `bash scripts/check.sh` が exit 0 で、出力に `Ran 4 tests` と `OK` が出る。
  CI 上の実行は確認済み（`workflow_dispatch`、run 50725703504、2026-12-21）。5 ジョブすべて成功し、
  ステップ「Run Helm controller startup tests (HA image guard)」も通った。

## M5 — Autoscaler / Karpenter 連携の設計

[ADR-0018](docs/adr/0018-autoscaler-integration.md) に、メモリの余裕から縮退候補を見積もる方法と、
製品による増減・費用への影響を判定する試験をまとめる。M5 は設計まで。変更はこの節と ADR のみ。
実装・クラスタ操作・ロードマップの完了扱いは含めない。PLAN.md に同居する未コミットの M3・M4 は
差分を節ごとに分け、M3・M4 をそれぞれ先にコミットする。M5 のコミットにはこの節と ADR だけを含める。

### M5 の完了条件

リポジトリ直下の同じ Bash で、各段階の検査が exit 0 になること。主案は A〜D の 4 件、併用案は別表とする。

**編集前**に、既存の変更を含む基準を取る。HEAD、ADR と PLAN 以外の追跡差分（`agent/`・`CHANGELOG.md` を含む）、
ステージ済み差分、ADR 以外の未追跡名、既存の未追跡テストの内容、PLAN の M5 より前を照合する。
未追跡ファイルがほかにもある場合は、機密ファイルを除き、変更を保全する対象を `sha256sum` に追加する。

```bash
set -eo pipefail
adr=docs/adr/0018-autoscaler-integration.md
m5_scope() {
  {
    git rev-parse HEAD
    git diff --binary HEAD -- . ':(exclude)PLAN.md' ":(exclude)$adr"
    git diff --cached --binary
    git ls-files --others --exclude-standard -z -- . ":(exclude)$adr"
    if test -f agent/crates/controller/src/leader_acceptance.rs; then
      sha256sum agent/crates/controller/src/leader_acceptance.rs
    fi
    sed '/^## M5 /,$d' PLAN.md
  } | sha256sum
}
before=$(m5_scope)
printf '%s\n' "$before"
```

**編集後、ステージングやコミットの前**に、範囲外の状態が編集前と一致することを確認する。

```bash
test "$(m5_scope)" = "$before"
test -s "$adr" && test "$(find docs/adr -maxdepth 1 -name '0018-*.md' -type f | wc -l)" -eq 1
test "$(grep -cE '^\| [A-D]\. ' "$adr")" -eq 4
grep -Fxq '### 1. クラスタ不要' "$adr"
grep -Fxq '### 2. kind + kwok' "$adr"
grep -Fxq '### 3. 実クラウド' "$adr"
grep -Fq -- '--status-taint=mem-density.io/memory-full' "$adr"
git diff --exit-code -- docs/ROADMAP.md charts deploy
bash scripts/check.sh
```

**M5 のコミット後**に、変更パスがちょうど 2 件で、親コミットの PLAN に M5 だけを追記したことを確認する。
コミットできない場合、この段階は未完了と記録する。

```bash
test "$(git show --name-only --format= HEAD)" = "$(printf '%s\n' PLAN.md "$adr")"
git show HEAD:PLAN.md | grep -Fx '## M5 — Autoscaler / Karpenter 連携の設計'
test "$(git show HEAD^:PLAN.md)" = "$(git show HEAD:PLAN.md | sed '/^## M5 /,$d')"
```

### 後続の実装と試験（M5 では未実施）

各段階で受け入れテストを先に用意する。kwok は両製品とも起動・実動作は未検証。

1. `autoscaler.enabled`（`--autoscaler-integration`、既定 false）を新設する。既定 dry-run と既存の
   `controller.applyTaints=true` 単独は分母・判定・権限を維持し、注釈のない既存環境で更新時に Taint が外れるのを防ぐ。
   [既存 kind E2E](tests/e2e/kind-e2e.sh#L224) は既存 VAP 有効・Webhook なしで通し、VAP も無効な単独設定は Helm で検証する。
   未知のフラグを無視する旧版を止めるため、連携時は単一レプリカ・dry-run でも起動前検査を行う。
   `density-controller --help` が exit 0 で、唯一の `density-controller run` 行に `[--autoscaler-integration]`（選出併用時は `[--leader-elect]` も）が語単位で完全一致する場合だけ
   `exec density-controller "$@"` する。移行時は旧 Pod の書き込みを先に止める。`controller.extraArgs` での連携フラグ指定は描画時に拒否する。
   連携で Taint を適用するときだけ、実在する報告元と新鮮な NMR を照合して分母を決める。NMR 削除権限は追加しない。
   [Rust の `reports.len()`](agent/crates/report/src/admit.rs#L163) と [JS の `reports.length`](site/engine.js#L291) を
   同じ分母 `N` に変更し、0 台なら上限 0、それ以外は `max(1, floor(N × max_full_fraction))` とする。
   [ADR-0016 の上限](docs/adr/0016-scheduler-feedback.md#L46) も実装時に更新し、Node 情報のない概算と区別する。
   [site/engine.test.js の優先順試験](site/engine.test.js#L119-L132) を拡張し、Rust と共通の時系列 JSON に
   初期履歴・照合済み報告・受付時刻・再読時刻・前回満員集合・設定を含める。各段階の次の履歴・`N`・
   `full`・`capped`・各台の `reason` が同じ期待値に 1:1 で一致することを確認する。生存 2 台がともに 0 枠で
   削除済みの古い報告 2 件が残っても満員 1 台・`capped` 1 台となる試験と、下記の縮退後の kwok 試験を連携の前提とする。
   Node 一覧の取得失敗時は新規 Taint・併用時の新規保護 0 件、個別に確認できる解除の継続、`taint_sync_errors` への
   失敗計上、復旧初回の再列挙・上限再計算と同期成功後のエラー 0 件を偽 API で確認する。
2. 候補・保護は既定無効、dry-run の追加 RBAC は 0。実測サイズ固定の別 plan の `reason` を使い、
   移動後も各台に `open_at_slots`（既定 2）以上残せるかを判定する。満員・`capped` は 0 枠とする。
   運用者が増減・交代時に更新する一覧は候補・保護専用とし、Taint 対象を制限しない。保護時は毎周期 Node を照合し、削除済みなら残存台で再判定する。
   残存台の報告欠落・`stale`・`unknown` での解除と区別する。
   連携時の上限・候補・保護について次を実装・検証し、保護の書き込みは連携有効時に限る。

   - **導入と互換性**。Pod に紐づく投影 SA トークンの Node 情報が安定した Kubernetes v1.32 以上とし、
     既存 VAP の Node 名照合を必須とする。連携有効で版不足、`memd.enabled`・`vap.enabled`・`reportWebhook.enabled` の
     いずれかが無効なら `helm template` を非ゼロ終了させる。版条件は `>=1.32.0-0`。`--kube-version` で
     `v1.32.0`・`v1.32.3-eks-1234567`・`v1.32.4-gke.100` は成功、`v1.31.9-gke.100` は失敗を確認する。
     既定・候補観測のみで追加 RBAC・Webhook・保護用 Lease は各 0 件。
   - **対応イメージの検査**。[HA 試験](tests/helm/test_controller_ha.py#L51-L88) と同じく描画した `command + args` を偽バイナリで実行する。
     連携単独・選出併用で旧版・別タグの未対応版・必要フラグ不足・help 失敗は非ゼロ終了、標準エラーに該当フラグ名、
     `run` 到達 0 件。対応版は exit 0、PID・全引数が一致し、連携無効時は従来の起動方法を保つ。
   - **受付時刻の記録**。Rust の `report` と JS で最大の `observedAt`（H）とその初回受付時刻（R）の遷移を共通化する。
     Webhook が `oldObject` から更新した H/R を NMR 注釈に保存する。連携無効で候補のみ試算するときは
     watch 受信時にメモリで記録し、再起動直後は時刻の前進を待つ。
     120/121 秒前と 5/6 秒先の境界、60/3600 秒先の報告が再読・再送・再起動・HA 交代後も `unknown` のまま、
     20 秒進みで 30 秒ごとに稼働中も `no-slots` への復帰と Taint・保護の再付与が各 0 件になることを試す。
     Webhook と memd がともに 3600 秒先なら `R > now + 5` で除外し、材料不足と異なる理由のログと異常台数 1 を確認する。
     時計補正後、旧 H を超えた正常報告か、運用者による対象 NMR 削除後の正常な再報告で自動復帰することを確認する。
   - **報告元の自動照合**。Webhook は memd SA の `userInfo.extra` の `authentication.kubernetes.io/node-uid` を
     毎回 `mem-density.io/node-uid` 注釈に上書きする。Pod 紐づけ・UID が欠ける場合は旧値や入力値を残さず報告欠落とする。
     NMR の spec・memd・既存 VAP は変更しない。controller は spec と同じ版の注釈を取得し、Taint は既存の Node 一覧、
     保護は対象名の GET で実在 Node の名前・UID と毎周期照合する。台別承認・監査ログ・controller の交代履歴は不要。
     停止中の同名再作成や旧 UID の遅着でも旧報告の算入・旧満員履歴の継承は 0 件。同じ NMR の H/R は保持し、
     新 UID の有効な報告で自動算入する。注釈偽装・UID 欠落、PATCH 直前・競合後の UID 変更で誤付与 0 件、
     個別 GET の 403・タイムアウトで削除扱い・対象への PATCH 各 0 件を試す。第三者のラベル変更だけでも
     未検証の旧 UID 注釈は引き継がず、H/R は保持する。自前の Taint は次の有効な報告まで、保護は復帰後に
     新しい報告で枠不足の判定が 2 回連続するまで外れ得る。初回とその再読では保護 0 件、2 回目で 1 件を確認する。
   - **UID の限界と復旧**。UID はトークン発行時に Pod の `spec.nodeName` で引いた値。同名再利用の前に旧 VM を停止する。
     PodGC の猶予 40 秒以内に再作成され、残った旧 Pod のトークンが更新されると、旧 VM にも新 UID が付き得る例を試す。
     発行時の未登録・古い watch cache による欠落・不一致は、次回更新まで既定で最大約 48 分（3607 秒の 80%）続き得る。
     偽 API で全 2 台の UID 欠落時に理由別台数（欠落 2、不一致 0）と `N=0` を JSON ログ・指標で確認し、通知と新規付与 0 件を検査する。
     片方を旧 UID にすると各 1 台。現 Node の登録・キャッシュ反映後に対象 memd Pod を再作成し、正常報告後に両理由 0、`N=2` を確認する。
   - **監視の導入条件**。controller の指標だけでは次の通知は動かない。kube-state-metrics 等から
     `kube_deployment_spec_replicas`（希望数）、`kube_replicaset_owner`・`kube_pod_owner`（対象 Pod 一覧）を収集し、Webhook の TLS 指標と照合する。
     保護時は下記の定期 Job の系列も収集する。必要な系列がなければ該当の通知は動作しないため、導入前に通知先までの疎通を確認する。
   - **Webhook の運用**。運用者が組織の認証局で 90 日の証明書を発行し、既存 TLS Secret と `caBundle` を指定する。
     各レプリカが配信中の証明書の期限を UNIX 秒で `memdensity_report_webhook_tls_not_after_timestamp_seconds` に出す。
     時刻を固定し、1 台でも残り 30 日以下（境界を含む）なら Prometheus のアラートで運用者に通知し、
     Secret 更新後も全台の配信証明書が残り 30 日超に替わるまで解消しないことを試す。希望数・Pod 一覧と照合し、
     1 台だけ収集不能、期限系列欠落、最終読取成功時刻 `memdensity_report_webhook_tls_last_check_timestamp_seconds` の更新停止を別々に試す。
     既定の収集間隔 30 秒の 2 回分（60 秒）までは許容、61 秒で通知し、全台で新鮮な指標に戻れば解消する。期限の値だけ一定なら通知しない。
     運用者は残り 30 日で更新し、CA 交代時は新旧併記・順次入れ替え・旧 CA 除去の各段階で NMR 更新成功を確認する。
     Helm・deploy に 2 レプリカ以上・別 Node への優先分散（1 台でも配置可、同居時は同時停止のリスク）・PDB（`minAvailable: 1`）・満員 Taint の
     toleration を用意する。連携時の描画で Cluster の `mem-density.io/v1alpha1` の `nodememoryreports` 本体
     CREATE・UPDATE 限定、`failurePolicy: Fail`、`timeoutSeconds: 2`（memd の期限 3 秒未満）も検査する。
     実 Node 2 台に分散して 1 台退避中は送信成功、全停止時は更新成功 0 件、既定 120 秒超の失効後に全台の Taint・保護が解除され、
     節約額の算入は 0 台、Score は全台が中立値 5 になることを確認する。
     Helm 4.3.3 の `uninstall` の削除順は `upgrade` に保証されず、偽 API では無効化時に Service が先に消えた。
     無効化・アンインストール前に運用者が連携の書き込みと自動再作成を止め、
     対象の Webhook 設定だけを削除する。NMR 更新成功を確認するまで Service・Pod・TLS は撤去しない。
3. 隔離した kind + kwok で製品別に縮退を止めて開始する。CA は `providerID` の `kwok` 接頭辞と所属を確認し、
   フラグ変更ごとに初期環境を再作成する。現行キーの status taint 登録を必須とし、未登録の対照で増設見送りを記録する。
   持続負荷では増設 1 台以上かつ同じ Pod が Running、短期圧迫では Taint 確認から 1 秒以内に Pod を作り、
   圧迫を 30 秒以上維持して増設 0 台を求める。CA の `--new-pod-scale-up-delay` 調整後も 3 試験を繰り返す。
   `memd.nodeSelector` で増設先を含む対象の仮想 Node だけに DaemonSet を配置し、その Pod に紐づくトークンで合成報告を送る。
   縮退試験は負荷 Pod を Deployment 配下に置き、所有者なしの Pod は 0 件、空の B は DaemonSet のみとする。
   別試験で CA の 4 台増設により `N=4→8`、
   新 4 台だけが 0 枠なら Taint 4 件、Karpenter の 4 台順次交代中は常に `N>0`、交代後は `N=4` を手動登録なしで確認する。
4. 保護が必要な場合だけ専用 SA・Lease と解除処理を実装する。既定 dry-run は追加 RBAC・保護用 Lease・解除 Job・CronJob 各 0 件。
   保護検出より長い待ち時間で縮退を再開し、縮退可能な対照と注釈・PDB・budget 0 の各条件を比べる。
   4 台から 1 台縮退後、旧報告の失効をまたいで他台の保護が続き、満員上限が 2 台から 1 台に下がることを確認する。

   - **権限**。定期解除と一時フックの SA を分ける。保護有効化時に Helm が保護用 Lease を事前作成し、Policy・Binding とともに `keep` で保持する。
     保持者を上書きしないよう Helm の Lease 定義は `spec` なしとし、通常更新後も保持者と更新時刻が不変であることを試す。
     Helm 3 の `--force` と Helm 4 の `--force-replace` は置き換えで保持者が消え得るため、保護用 Lease の保持中は使わない。
     無効化失敗時に Helm 3 の `--atomic`・Helm 4 の `--rollback-on-failure` で保護有効のリビジョンに戻り得る。再試行前に旧書き手の停止を再確認する。
     保護用 Lease の有効期間は[既存の選出の既定値](charts/mem-density/values.yaml#L59)に合わせ 15 秒に固定し、取得者が更新する。
     解除 Job の期限はその 8 倍の 120 秒とし、最終更新直後に旧保持者を解放なしで停止する。15 秒待ってから取得し、正常な API 応答下で期限内に列挙・解除・再確認を終えることを試す。
     保護プロセスとフックの名前空間内 Role は `coordination.k8s.io/leases` の `get/update` だけを `resourceNames` で
     `<リリース名>-protection` に限定し、名前を限定できない `create` は付与しない。定期 SA の Lease 権限は 0 件。
     Helm の描画と kind で Taint 併用時の実効権限、競合・HA 交代、対象変更・無効化・`helm uninstall` 後の自前の残存 0 件を確認する。
   - **保護用 Lease の受け入れ条件（実装時）**。[既存の不在時の作成分岐](agent/crates/controller/src/leader.rs#L95-L113)を保護用には使わず、作成時の 403 を繰り返さない。
     偽 API で `protect`・両解除フック・手動復旧 Job ごとに、Lease 不在で作成要求 0 件・Node PATCH 0 件・非ゼロ終了を確認する。
     更新失敗・無応答時は M3 と同じく最後に成功した取得・更新の試行開始から 10 秒以内（15 秒の 2/3、更新失敗からも 10 秒以内）に
     降格して新規書き込みを停止し、期限後の成功で復帰しないことを試す。定期解除 Job は Lease を取らない。
   - **CLI と起動前検査**。[未知のサブコマンド](agent/crates/controller/src/main.rs#L267-L276) は exit 1 とし、非互換を実装時に
     [CHANGELOG.md](CHANGELOG.md) の `Unreleased / Changed` に記す。引数なし・`help`・`-h`・`--help`・`--version` は exit 0 を維持し、全例を CLI で試す。
     保護は `protect`、定期回収は `release-expired`、`post-upgrade`・`post-delete` と手動再実行は `clear-protection` を使う。
     各イメージの `density-controller --help` が exit 0 で、ADR の用法どおり先頭 2 語が `density-controller` と対象コマンドに一致する行が
     1 行だけあり、同じ行に必須フラグがすべて語単位で完全一致する場合だけ `exec density-controller "$@"` する。
     描画した各 `command + args` と手動再実行を [HA 試験](tests/helm/test_controller_ha.py#L51-L88) と同じ方法で試す。
     未知コマンドでも成功する旧版、連携のみ対応、必須フラグ不足、別行にだけ `--target`、`--target-name` や `clear-protection-old` だけの部分一致、
     正しい出力でも `--help` 失敗の各例は非ゼロ終了・標準エラーに該当名・本処理到達 0 件。対応版は exit 0、PID・全引数一致を確認する。
   - **定期解除**。毎分・`Forbid`・`failedJobsHistoryLimit: 3` の CronJob 1 件、Job の `activeDeadlineSeconds: 45`・`backoffLimit: 0`、
     Pod の `restartPolicy: Never`・`terminationGracePeriodSeconds: 5` を描画で確認する。次の周期まで終了・状態反映用に 15 秒を残す。
     検査失敗時の標準エラーと再起動 0 回、`ImagePullBackOff` 時の `DeadlineExceeded`、各失敗の通知とタグ修正後の後続 Job による回収を確認する。
     `kube_job_owner` で対象 CronJob に絞り、`kube_job_failed{condition="true"}` が 1 になった Job ごとに通知する。Kubernetes v1.31 以降の既定では
     Node 無応答で Pod 終了待ちのまま失敗が確定せず、`Forbid` で後続が止まり得る（公式仕様に基づく想定、実クラスタ未検証）。
     保護有効中は失敗未確定でも `kube_cronjob_status_last_successful_time`（初回成功前は `kube_cronjob_created`）から
     180 秒では通知なし、181 秒で停滞通知あり、次の成功で解消することを試す。解除対象がなくても正常な検査完了は成功とする。
     最終成功は Job の完了時刻で、猶予は実質連続失敗 2 回まで。毎分予定どおり起動すれば、次の成功までの間隔は
     `180 秒 + 今回の実行時間 − 前回成功時の実行時間`。1 秒長い例で 181 秒時点の完了反映前の一時通知と反映後の解消、個別の失敗通知 2 件を確認する。
     すぐ解消した単発の停滞通知は記録に留め、継続時は Job・Pod と実行 Node を調べる。
     Webhook 全レプリカ・memd・controller・保護プロセス（`protect`）・定期 Job・解除フック・手動復旧 Job の実行 Node を時計同期・監視の対象にする。
     解除フックと手動復旧 Job も [`is_lease_expired`](agent/crates/controller/src/leader.rs#L77-L93) で自 Node の時計と Lease の期限を比べる。
     保護期限 180 秒、正常時の更新周期 30 秒なら残りは最短 150 秒（180 − 30）。
     実行 Node の時計が保護プロセスより 150 秒を超えて進むと誤解除し得る。
     Lease を取らず期限・所有情報を再確認して `resourceVersion` 付きで削除し、競合後に期限が延びていれば解除しない。
     全停止時と保護 SA が Lease を更新しながら Node PATCH で 403 を受け続ける場合に、180 秒未満の解除 0 件と期限後の回収を試す。
   - **解除フックの描画**。旧 ClusterRole が消えても、リリース固有の Policy・Binding・保護用 Lease のいずれかがあれば利用歴ありとする。
     3 件の一部欠落、所有者・記録・指定した旧値の不一致、403・タイムアウトは各更新失敗。Lease だけ欠落、Lease だけ残存も試す。
     Lease だけ残る場合、テンプレートは解除済みか区別できず、常に更新を止める。解除と一時権限の回収を確認済みなら運用者が手で Lease を回収する。
     未確認なら旧書き手の停止と旧値を確認し、不足した制約・記録を復旧して解除をやり直す。
     保護有効時は `post-delete` のみ。無効化時と以後の更新では記録がそろう間または明示指定中、描画エラーがなければ
     `post-upgrade`・`post-delete` の両方に Job と一時 SA・RBAC を描画する。
   - **対象変更**。保護有効時も `lookup` で得た Policy と新しい values の対象名・導入 ID・製品を照合する。
     偽 API で 1 項目ずつ変更すると各描画が非ゼロ終了、旧記録の変更 0 件、一致時は更新成功を確認する。
     検索結果が空の GitOps では一括変更を検出できないため、「無効化 → 回収 → 新しい対象で有効化」の 2 段階を必須とする。
     回収完了まで新対象の更新 0 件、その後は新対象だけで新報告の枠不足 2 回連続で保護 1 件を試す。
   - **両解除の順序**。再レビューでの実測（Helm v4.3.3、偽 API）では同じイベントは重みの昇順、同じ重みなら名前順、同名なら既定の kind 順。
     最初の失敗で後続は停止し非ゼロ終了。保護解除 Job の失敗時も先に成功した一時権限は `hook-succeeded` で削除され、
     `hook-failed` のない失敗 Job は残り、`post-delete` 失敗時もリリース記録は消えた。
     Helm 3.x、実 API の RBAC 反映遅れと VAP、Argo CD・Flux、実際の Job コントローラーは未検証。
     [既存フック](charts/mem-density/templates/controller-clear-taints-hook.yaml#L31-L88)の一時 SA・RBAC は `helm.sh/hook-weight` が `-1`、`clear-taints` Job は `0`。
     保護側の一時 SA・RBAC は `1`、`clear-protection` Job は `2` とし、保護側の権限作成失敗でも Taint 解除を妨げない。
     `helm template` の出力順に依存せず、`helm.sh/hook`・`helm.sh/hook-weight`・`helm.sh/hook-delete-policy` の注釈を検査する。
     保護の両イベントで一時 SA・Role・ClusterRole と各 Binding は `before-hook-creation,hook-succeeded,hook-failed`、
     Job はログ保存用に `before-hook-creation,hook-succeeded` と完全一致することを確認する。再実行前に失敗 Job のログを保存する。
     実装時に実際の Helm で同時無効化とアンインストールを別々に試す。各試験で両解除フックの描画と Taint の初期残存 1 件以上を確認する。
     Taint 解除成功後に保護解除だけを失敗させ、Helm は非ゼロ終了、
     全 Node の `mem-density.io/memory-full` Taint は 0 件。保護解除の失敗 Job は残り、一時権限は 0 件。逆に Taint 解除失敗時は後続の保護 Job 起動 0 件を確認する。
     両イベントの保護解除 Job と手動復旧 Job は `activeDeadlineSeconds: 120`・`backoffLimit: 3`。期限は Pod 終了までを保証しない。
     Helm の `--timeout` はフックごとに効く。既定の 5 分を使い、変更時も 120 秒に起動・終了と状態反映の余裕を加えた時間を下回らせない。
     既存の `OnFailure` は同一 Pod 内で再起動するため、試行別に標準エラーを残せる `restartPolicy: Never` を採り、Job が別 Pod で再試行する。
   - **GitOps**。保護無効時に `protection.target`・`protection.installationId`・`protection.product` のいずれかに残る空でない値を旧保護設定とする。
     [Taint と同じ方式](charts/mem-density/templates/controller-clear-taints-hook.yaml#L16)で `protection.clearOnUpgrade`（既定 false）を設ける。
     名前は無効化の更新を指し、失敗後の削除にも備えて `post-delete` も描画する。運用者が両記録・Lease を照合し、自動削除から除外する。
     旧値を確認できなければ切り替えを止める。`lookup` がすべて空、保護無効、旧保護設定あり、`protection.clearOnUpgrade=false` なら
     解除の見落としを防ぐため描画エラーとし、解除を明示するか、解除済みと確認して旧値をすべて外すかを運用者が決める。
     同じ空の検索結果で旧値・明示指定ともになければ解除 Job・一時権限各 0 件。
     `helm template` で `--is-upgrade` の有無を問わず、`protection.enabled=false`・`protection.clearOnUpgrade=true`・旧値 3 項目で
     両フックと一時権限を描画し、明示時の旧値不足・保護有効との併用で非ゼロ終了することを試す。
   - **Argo CD の受け入れ条件（実装時、現時点で未検証）**。kind で `post-upgrade` と `PostSync` の対応、重みと同期順、`post-delete` の扱いを記録する。
     Taint 解除が先に成功し、逆に Taint 解除を失敗させると後続の保護 Job 起動 0 件を確認する。削除フックが動かない場合は手動復旧で残存 0 件を試す。
   - **無効化の再実行**。対応版のまま無効化し、再実行でも毎回 `--set protection.enabled=false` を明示する。
     保護 1 件から無効化と未対応版への変更を同時に行い、検査失敗後に `deployed` が保護有効の旧版に留まる例を作る。
     [README の移行例](README.md#L109)の `--reset-then-reuse-values` でイメージだけ直すと、更新成功でも保護が再び有効になる対照を置く。
     同じ失敗から対応版と無効化の値を併記すると、CronJob・一時権限がなくても `post-upgrade` が再実行され、
     全 Node の再列挙失敗時は非ゼロ終了、復旧後は保護無効のまま解除成功となることを試す。
     [既存フック](charts/mem-density/templates/controller-clear-taints-hook.yaml#L1-L18)は `controller.enabled` と `controller.applyTaints` の少なくとも一方が false で、
     `controller.clearTaintsOnUpgrade` または `$prevHadNodesRbac` が true なら `post-upgrade` を描画する。旧 ClusterRole を調べるのは
     Taint 適用が無効で `.Release.IsUpgrade` と `controller.clearTaintsOnUninstall` がともに true のときだけ。
     同時無効化で Taint 解除が失敗すると、旧 `nodes` 規則が既に消えて `$prevHadNodesRbac` が false になり得るため、
     `--set controller.applyTaints=false --set controller.clearTaintsOnUpgrade=true` も毎回指定する。旧規則 0 件で両解除 Job が順に成功し、
     全 Node の対象 Taint・自前の保護とも残存 0 件を試す。更新できなければ [README の手動解除](README.md#L95)で Taint を回収する。
   - **アンインストールと手動復旧**。無効化失敗後と保護有効時の両方で `helm uninstall` による `post-delete` の実行を確認する。
     `post-delete` 失敗時やフックが動かない環境で手動復旧する前に、GitOps の自動同期と Helm の再実行を止め、進行中の同期・Helm 操作と先行 Job の終了を待つ。
     Helm v4.3.3 の偽 API 試験では再実行で同名の SA と Job が削除された。Argo CD の `BeforeHookCreation` でも衝突し得る。
     旧書き手の停止、保持した Policy・Binding の有効性、
     所有者・両記録の一致と Lease の存在を確認する。運用者の認証情報で直接実行すると解除 SA 用の VAP が効かないため、
     旧名前空間でフックと同名にするのは一時 SA だけとし、Job と RBAC は別名にして各 Binding の参照先を合わせる。
     権限は全 Node の `list`、旧対象名だけの `get/patch`、指定 Lease だけの `get/update` に限定する。実装時に旧値と解除指定で
     `helm template --show-only` を使って解除フックを描画し、フック用注釈を外して手動復旧用マニフェストを作る手順を README に載せる。
     その SA の手動復旧 Job で同じ起動前検査を通し、`clear-protection` に旧対象名・導入 ID・製品・Lease 名・名前空間を渡す。
     Lease 取得・所有情報検査・全 Node の再列挙を行い、対象外の更新・他者分の削除・別フィールドの変更は拒否、自前分の解除は成功することを試す。
     成否ともログ保存後に Job・一時 SA・RBAC を回収し、失敗時は制約・記録と Lease を残して原因解消後に再実行する。
   - **回収の順序**。GitOps の自動同期と競合する Helm 操作を止めて進行中の処理を終える。リリースを削除するなら両制約と Lease の回収前に
     `helm uninstall` し、無効化済みでも残る `post-delete` の実行を確認する。失敗時は上記の手動復旧を行う。
     継続利用時も含め、自前の注釈・一時 SA・RBAC の残存各 0 件、他者分の変更 0 件を確認する。同期を止めたまま Git・values だけを修正し、まだ適用しない。
     運用者が旧 Binding → Policy → 保護用 Lease の順に回収する。各回収の間で中断しても自動同期を止めたまま解除済みと確認して同じ順で残りを回収する。
     途中の同期要求で解除 Job 起動 0 件を確認する。回収完了まで旧名前空間を削除しない。
   - **回収後の削除・継続利用**。先に回収した場合、旧 `post-delete` が制約なしで動かないよう、削除前に必ずリリースを更新する。
     `--reuse-values`・`--reset-then-reuse-values` でも `protection.enabled=false`・`protection.clearOnUpgrade=false` と
     `protection.target`・`protection.installationId`・`protection.product` の空文字を明示する。Taint も解除済みなら `controller.clearTaintsOnUpgrade=false` に戻す。
     更新成功と旧解除フック・一時権限各 0 件を確認してから削除し、保護解除用の一時権限・Job の作成各 0 件で成功することを試す。
     継続利用時は同じ確認後に自動同期を再開し、イメージや対象を替える。実装時に README にも置き換えと自動 rollback の注意点、名前空間の保持とこの更新・削除手順を追記する。
5. 実クラウドでは VM 増減・課金・性能を測る。縮退無効、製品のみ、製品 + memd、製品 + memd + Taint の
   4 群を課金単位より十分長く、順序を入れ替えて各 3 回以上測る。③と④は VAP・Webhook の条件を揃え、④では
   増設・交代後も有効な報告から自動で Taint 対象に入り、④−③ が Taint 追加の効果を測ることを確認する。主指標はノード稼働秒 × 固定単価とし、
   請求明細で照合する。requests の引き下げは担当・方法を決めて別試験にする。
