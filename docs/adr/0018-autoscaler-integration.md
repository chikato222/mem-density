# ADR-0018：Cluster Autoscaler / Karpenter と協調してノードを減らす

- 状態：提案（2026-12-20）。M5 は設計のみ。連携の実装・実機検証は未実施
- 段階：[ロードマップ](../ROADMAP.md) Phase 3
- 関連：[ADR-0015](0015-cluster-controller.md)（節約額）、[ADR-0016](0016-scheduler-feedback.md)（満員 Taint）、[ADR-0017](0017-scheduler-extender-score.md)（空き枠スコア）

## 背景と効果の仮説

[節約ノード換算](../../agent/crates/report/src/lib.rs) は、貸した swap の使用量を各ノードの RAM で割り、合計した推定値。
空きが分散していたり、Pod の配置制約があったりすると、合計が 1 台分でも 1 台も減らせない。
逆に requests が小さすぎると、移動先が実際にはメモリ不足でも計算上は入る。

Kubernetes の [Node Autoscaling](https://kubernetes.io/docs/concepts/cluster-administration/node-autoscaling/) によれば、
増設・集約で資源の需要を見積もる基準は Pod の requests。実使用量は直接参照しない。
requests と配置条件が同じなら、memd が実使用量を減らしても、それだけで集約判断は変わらない。
候補表示も製品の入力にはならない。費用に影響し得る経路を次のように分ける。

| 経路 | 仮説と切り分け方 |
|---|---|
| 満員 Taint | memd によって満員になる時刻が遅れれば、配置不能になる時刻も遅れ、増設した VM の稼働秒を減らせる可能性がある。逆に Taint 自体が増設を早め得る。付与・配置不能・増設の時刻を記録する |
| requests の適正化 | 過大な requests を運用者が負荷試験に基づいて引き下げれば、製品が再配置可能と判断し、VM を減らせる可能性がある。変更前後は別試験とし、過小な requests はさらに下げない |
| 保護注釈 | 危険な縮退と直後の再増設を防げる一方、保護中の課金が延びる。安全性と費用を別々に判定する |

## 選択肢

**縮退候補はメモリ面の見積もりに限る。移動・削除・置き換えは対象群を管理する 1 製品に任せる。**

| 主案 | できること | 判断 |
|---|---|---|
| A. 観測だけ | Prometheus の `memdensity_nodes_saved` で総量を見て、`memdensity_node_slots` と NodeMemoryReport（NMR）をノード名で照合する | 最初に採用。製品が NMR や独自指標を直接読む前提は置かない |
| B. Cluster Autoscaler（CA） | requests による利用率や再配置可否を調べ、PodDisruptionBudget（PDB）を尊重して退避する。Node の `cluster-autoscaler.kubernetes.io/scale-down-disabled: "true"` で縮退から除外できる | 既存グループで試す。注釈で縮退候補の優先指定はできない |
| C. Karpenter | NodePool の `spec.disruption` で集約方針、待ち時間、同時中断台数（`budgets`）を調整する。PDB と Pod / Node の `karpenter.sh/do-not-disrupt: "true"` が集約を制限する | CA と別環境で試す。保護に使うのは Node の注釈だけ |
| D. controller が cordon・drain | 候補を直接選べる | 不採用。配置を自動復元できず、縮退処理も競合する。強い権限が必要で VM の課金停止も保証できない |

| 併用案 | 採否と理由 |
|---|---|
| CA の `--status-taint` | 現行キーでの Taint 連携に採用。既存ノードの満員状態を増設用の雛形から除ける。未準備扱いになる startup taint は一時的なメモリ不足に使わない |
| Vertical Pod Autoscaler（VPA） | requests の見直しに推奨値を参照する案を残す。自動変更は負荷試験の条件が変わるため初回は見送る |
| Descheduler | ポリシーで Pod を退避し集約を促せる。製品の退避と競合し得るうえ、単独では VM を削除しないため初回は見送る |

Karpenter は空とみなすノードに限る `WhenEmpty` から試す。対応版では節約と中断コストを比べる
`Balanced`、低利用ノードの削除・置き換えも試みる `WhenEmptyOrUnderutilized` の順に検討する。
Pod の `karpenter.sh/disruption-cost` は優先度調整に使え、禁止を保証しない。
Node の保護は Drift による更新も妨げ得る。期限切れ・割り込み・Node Auto Repair・手動削除は防げない。

## 導入条件

### 増設を妨げないための設定

`mem-density.io/memory-full:NoSchedule` を許容しない Pod に他の配置先がなければ、
`Pending`（`PodScheduled=False`、`Unschedulable`）になる。これだけでは増設は決まらない。

| 製品 | 確認した挙動 | 導入時の判断 |
|---|---|---|
| CA | 既存の実ノードからグループの雛形を作る経路がある。独自の満員 Taint は未登録なら雛形に残る | 満員ノードが選ばれると、新ノードにも入らないと判断して増設を見送り得る。**Taint 有効化前に `--status-taint=mem-density.io/memory-full` を必須とする** |
| Karpenter | 新ノードの Taint は NodePool の `spec.template.spec.taints` を基に評価する | CA の雛形の問題は生じない。満員キーを NodePool の恒常的な Taint に含めない |

登録は CA のシミュレーションに効き、実ノードの Taint はそのまま残る。
一律の toleration は付けず、ADR-0016 の解除条件を保つ。付与上限については次節の対策を有効化の前提とする。
短い圧迫でも増設が起こり得る。持続的な過負荷で必要な増設ができることと、短時間なら増設を避けられることを別々に試す。

マネージド CA で現行キーを登録できない、または設定の反映を確認できない場合、Taint 連携は見送る。
`status-taint.cluster-autoscaler.kubernetes.io/` 接頭辞は上流 CA 1.35.0 も標準で認識し、GKE 1.28 以降の資料にもある。
GKE の公開手順と AKS のプロファイル一覧では、任意の `--status-taint` の指定方法を確認できなかった。
AKS は同一プール内の Taint の統一も推奨している。サービスごとの対応可否は未確定。
接頭辞への移行は既存の toleration・解除処理・旧キーの回収も含めて別途決める。

### ノードの増減に追従する付与上限

現行の上限は [Rust](../../agent/crates/report/src/admit.rs#L163) で `((reports.len() as f64 * cfg.max_full_fraction).floor() as usize).max(1)`、
[JS](../../site/engine.js#L291) で `Math.max(1, Math.floor(reports.length * cfg.maxFullFraction))`。ともに古い報告も算入する。
[memd](../../agent/crates/memd/src/report.rs#L104) は NMR に `ownerReferences` を設定せず、
[memd の RBAC](../../charts/mem-density/templates/memd-rbac.yaml) に NMR の `delete` はない。controller も NMR を回収しない。
生存 2 台がともに 0 枠で削除済み 2 台の報告が残ると、既定の上限は 1 台から 2 台へ増え、`capped` が消える。

**連携時だけ分母を実在する報告元の台数に変更する。** 下記の単体・kwok 試験が通るまで、試験環境以外での Taint 連携は見送る。

新設する `autoscaler.enabled`（controller の `--autoscaler-integration`）は既定 `false`。
既定の dry-run と既存の `controller.applyTaints=true` 単独は判定・分母・権限を維持する。
更新だけで注釈のない全台が欠落扱いになり、[現行の kind E2E](../../tests/e2e/kind-e2e.sh#L224) や既存環境で満員 Taint が外れるのを防ぐ。
連携を有効にしても Taint・保護の書き込みはそれぞれ明示して許可する。保護の書き込みには連携を必須とする。

#### 連携の導入条件と互換性

- [チャート全体](../../charts/mem-density/Chart.yaml) の下限は引き続き 1.28。連携は [既存 VAP の前提](../../charts/mem-density/values.yaml#L110-L114) と
  [Pod トークンの Node 情報の安定版](https://kubernetes.io/docs/reference/access-authn-authz/service-accounts-admin/#additional-metadata-in-pod-bound-tokens) に合わせ **Kubernetes v1.32 以上**とする。
  連携の版判定には `semverCompare ">=1.32.0-0" .Capabilities.KubeVersion.Version` を使う。
  `-0` を付け、プレリリース扱いになる EKS・GKE の接尾辞付きの版も判定対象にする。
  `autoscaler.enabled=true` で版不足、`memd.enabled`・`vap.enabled`・新設の `reportWebhook.enabled`（既定 false）のいずれかが無効なら
  `helm template` を非ゼロ終了させる。版だけで判断せず、VAP と Binding、Webhook が機能し、新しい報告に両注釈が付くことも確認する。
- [現行の引数解析](../../agent/crates/controller/src/main.rs#L75-L116) は未知のフラグを無視する。旧イメージが従来の分母で Taint を書くのを防ぐため、
  連携時は単一レプリカ・dry-run でも起動前検査を必須とする。[現行 HA の検査](../../charts/mem-density/templates/controller-deployment.yaml#L52-L65)と同じく
  イメージタグによらず `/bin/sh` で `density-controller --help` を実行する。後述の書式で exit 0 かつ `run` 行に
  `[--autoscaler-integration]`（選出併用時は `[--leader-elect]` も）が完全一致する場合だけ `exec density-controller "$@"` する。
  失敗時は検査できなかったフラグ名を標準エラーに出し、`run` の前に非ゼロ終了する。`controller.extraArgs` からの連携フラグ指定は描画時に拒否する。
  起動済みの旧 Pod には検査が効かないため、移行時は旧 Pod の書き込みを止め、対応版の起動と報告の照合を確認してから書き込みを許可する。
- memd の SA には `BoundServiceAccountTokenVolume` による **Pod に紐づく投影トークン**を使う。
  `ServiceAccountTokenPodNodeInfo` による `node-uid` は、[トークン発行時](https://github.com/kubernetes/kubernetes/blob/v1.32.0/pkg/registry/core/serviceaccount/storage/token.go#L158-L178) に
  Pod の `spec.nodeName` で取得した Node の UID であり、送信元 VM を証明しない。Node に直接紐づけるトークンは使わない。
  [認証時の Pod 検証](https://github.com/kubernetes/kubernetes/blob/v1.32.0/pkg/serviceaccount/claims.go#L232-L240) では
  Node の現存や UID を再検証しないため、controller が実在 Node と照合する。
  Node 情報を取得できない環境では連携を導入しない。稼働中の UID 欠落はその台の報告欠落とし、名前だけでの代替は設けない。

連携で使う分母の選択肢は次のとおり。

| 案 | 判断 |
|---|---|
| 新鮮な報告だけ数える | 権限追加はないが、削除直後の報告を失効まで数え得る。Node を読めない dry-run・simulate の概算に限る |
| 実在する Node と照合する | 採用。Taint 適用時は既存の Node `list` を各判定の直前に使える。削除直後の報告も除外し、報告対象外の Node も分母に入れずに済む |
| NMR を回収する | 回収完了まで上限が緩み、所有参照の後付けには既存データの移行も要る。削除権限を配らず、残存データの整理は別課題とする |

#### 報告を受け付けた時点で未来時刻を判定する

[Rust の経過秒](../../agent/crates/report/src/admit.rs#L132) は `now.saturating_sub(r.observed_at)`、
[JS](../../site/engine.js#L251) は `Math.max(0, now - r.observedAt)` で、未来でも一律 0 秒になる。
判定周期ごとに現在時刻と比べると、停止した memd の報告も時間がたつだけで有効に戻る。
そこで連携時の上限・候補・保護では、**同じ観測時刻の最初の受付時刻を固定する**。小さな時計のずれを許すため、
許容幅は既定の報告周期 30 秒の 1/6（固定 **5 秒**）とする。

連携時は NMR の CREATE・UPDATE に限定した
[Mutating Admission Webhook](https://kubernetes.io/docs/reference/access-authn-authz/extensible-admission-controllers/#response)
を必須とする。判定周期や watch の遅れに左右されず、HA の全プロセスで同じ結果を読めるためである。
Webhook は NMR ごとに最大の `observedAt` を `H`、その初回受付時刻（Webhook の UNIX 秒）を `R` として、
`mem-density.io/report-time` 注釈に報告と一緒に保存する。入力の注釈は信用せず、`oldObject` と今回の `t = observedAt` から毎回上書きする。

1. CREATE または `t > H` なら `(H, R) = (t, 受付時刻)`。同値・後退なら既存の組を保持する。
   導入前の NMR は旧 `observedAt` を初期の `H`、`R` を不明とし、時刻が進むまで採用しない。
2. `t ≠ H`、`R` 不明、または `H > R + 5` なら PSI・空き枠・失効判定より先に `unknown` とし、枠を返さず分母から除く。
   未来判定は再読・同秒の再送・時計の修正だけでは解除しない。`t > 旧 H` かつ新しい受付時刻の 5 秒先以内の報告で初めて通常判定に戻る。
3. Webhook 全レプリカ・memd・controller・保護プロセス（`protect`）・定期解除 Job（CronJob）・解除フック・手動復旧 Job の実行 Node の時計同期を前提とする。
   解除フックと手動復旧 Job も [`is_lease_expired`](../../agent/crates/controller/src/leader.rs#L77-L93) で自 Node の時計と Lease の期限を比べるためである。
   controller は毎回、失効判定の前に
   `R > now + 5` も検査し、該当すれば `unknown`、枠なし、分母算入なしとする。
   JSON ログに Node 名・H・R・now と `unknown_reason`（`receipt_clock_skew`、`observation_clock_skew`、材料不足の `insufficient_data`）を出す。
   受付時計の異常台数を `memdensity_report_receipt_clock_skew_nodes` に出し、1 台以上で通知する。
4. 通常判定では従来どおり経過秒が `stale_after_s`（既定 120 秒）を超えれば `stale`。
   受付と判定の時計が同期していれば、有効な報告は既定で `now ≤ R + 125` を満たす。
   観測から受付までの遅延、実際の停止からの時間、次の同期で解除するまでの時間にこの上限は適用できない。

memd と同居する Webhook がともに 3600 秒進むと H と R の差だけでは検出できない。
上記の検査も判定時計が追いつけば通るため、全台共通のずれやレプリカ差による判定の揺れを完全には防げない。
各ホストの時刻同期も独立に監視し、異常な Webhook レプリカを配信先から外す。復帰は次の順で行う。

- 各時計を補正し、全レプリカの同期を確認する。同じ NMR UID の H/R は失効・Node 交代でも保持する。
- 旧 H を超える正常な報告を待てない場合は、運用者が該当 NMR だけを削除する。削除中は報告欠落となり、自前の Taint・保護は解除対象になる。
- memd の再報告を待ち、新しい H/R が許容内で Node UID が一致すれば自動復帰する。再承認は不要。

#### 通知に必要なクラスタの指標

連携の導入前に、Prometheus で kube-state-metrics 等から次の状態を収集し、通知先までの疎通を確認する。
controller の指標だけでは、消えた Webhook Pod や定期解除 Job の失敗・停滞を通知できない。
必要な系列を提供しない構成では該当の通知は動作しない。定期解除の系列は保護を有効にする場合に必要となる。

| 検出対象 | 取得元と使い方 |
|---|---|
| Webhook の台数不足・収集漏れ | `kube_deployment_spec_replicas` の希望数と、`kube_replicaset_owner`・`kube_pod_owner` で対象 Deployment に紐づけた Pod 一覧を、下記の Pod 別 TLS 指標と照合する |
| 定期解除の失敗 | `kube_job_owner` で対象 CronJob の Job に絞り、`kube_job_failed{condition="true"}` が 1 になった Job ごとに通知する |
| 定期解除の停滞 | `kube_cronjob_status_last_successful_time` からの経過秒を監視する。成功歴がない間は `kube_cronjob_created` を起点とする |

#### Webhook の可用性と停止時の影響

- 対象はクラスタスコープの `mem-density.io/v1alpha1` の `nodememoryreports` 本体の CREATE・UPDATE のみ。
  `failurePolicy: Fail`、[`timeoutSeconds`](https://kubernetes.io/docs/reference/access-authn-authz/extensible-admission-controllers/#timeouts) は API 既定の 10 秒から **2 秒**に短縮し、
  [memd の送信期限 3 秒](../../agent/crates/memd/src/report.rs#L14) のうち約 1 秒を通信と他の API 処理に残す。処理全体の成功は保証しない。
- 運用者が組織の認証局で Service の DNS 名（`<service>.<namespace>.svc`）を SAN に含む有効期間 90 日の証明書を発行し、
  既存の TLS Secret と認証局の公開証明書（`caBundle`）を指定する。秘密鍵は Helm values に入れない。cert-manager による自動化は任意。
  各レプリカが配信中の証明書の期限を UNIX 秒で `memdensity_report_webhook_tls_not_after_timestamp_seconds` に出す。
  更新失敗時の再試行に 30 日を確保するため、1 台でも残り 30 日以下なら Prometheus のアラートで運用者に通知する。
  期限を読み取るたびに最終成功時刻も `memdensity_report_webhook_tls_last_check_timestamp_seconds` に記録する。
  [既定の収集間隔](../../charts/mem-density/values.yaml#L119)の 2 回分（60 秒）を許容し、期待する各 Pod でいずれかの指標を
  60 秒超取得できないか、最終成功から 60 秒を超えた場合も通知する。Deployment の希望数・Pod 一覧と照合し、配信先から消えた台も検出する。
  有効期限の値が変わらないだけでは異常にしない。全台の指標が新鮮で残り 30 日超になるまで正常扱いにしない。
  運用者は再発行・Secret 更新後に 1 レプリカずつ入れ替える。認証局も替えるときは
  先に新旧 CA を併記し、全レプリカの新証明書と API サーバー経由の NMR 更新成功を確認してから旧 CA を外す。
- Webhook は 2 レプリカ以上とし、`kubernetes.io/hostname` による Pod anti-affinity は
  `preferredDuringSchedulingIgnoredDuringExecution` とする。1 台の環境や退避中も再配置できる一方、同居時は 1 台の障害で全停止する。
  分散を確保できない小規模環境では連携・Webhook を無効のまま観測できる。縮退に伴う同時退避を抑える PDB（`minAvailable: 1`）と、満員時にも再配置できる
  `mem-density.io/memory-full` の toleration（`Exists`、`NoSchedule`）を付ける。Webhook は API を呼ばず、追加 RBAC は不要。controller に NMR の書き込み権限は与えない。
- 全レプリカ停止・TLS 障害は全台共通の故障点となる。NMR の作成・更新が止まり、既定で最終観測から約 120 秒を超えると、
  次の同期で全台の自前の Taint と保護が一斉に外れ得る。同じ NMR を使う[節約額の集計](../../agent/crates/report/src/lib.rs#L141-L156)は算入 0 台、
  [Score](../../agent/crates/report/src/score.rs#L20-L21) は全台が中立値（既定 5）になる。

**無効化・アンインストール前の手動手順**。[README の移行手順](../../README.md#L109) は Helm 3.14 以降を案内している。
公式リポジトリ [helm/helm](https://github.com/helm/helm) の `kind_sorter.go` にある `UninstallOrder` では、
4.3.3 の `helm uninstall` は `MutatingWebhookConfiguration` を Service より先に削除するが、3.19.0 の順序表にこの設定は載っていない。
無効化の `helm upgrade` ではこの順序は保証されず、偽 API では 4.3.3 でも Service が先に消えた。両操作とも以下の手動手順で順序を守る。
[既存の解除フック](../../charts/mem-density/templates/controller-clear-taints-hook.yaml)
は `post-upgrade` / `post-delete` で遅く、`pre-delete` だけでは無効化を扱えず、クラスタ全体に効く設定の削除権限も必要になる。
そこで、次の手順を運用者が実施する。

1. GitOps 等による再作成を止め、Taint・保護の書き込みを停止する。memd と Webhook は稼働させておく。
2. 対象リリースの `MutatingWebhookConfiguration` だけを削除し、設定の消失と memd による新しい NMR 更新の成功を確認する。
   失敗時は撤去を中断し、Service・Pod・TLS を維持する。
3. 確認後に無効化の `helm upgrade` または `helm uninstall` で Service・Pod を撤去する。専用の TLS Secret は運用者が最後に回収する。
   保護解除用の admission は後述の手順どおり残す。

`managedFields[].time` を R に使えば Webhook サーバーと TLS を省ける可能性はあるが、
[memd の patch 権限](../../charts/mem-density/templates/memd-rbac.yaml)で [Merge Patch により履歴を消せる](https://kubernetes.io/docs/reference/using-api/server-side-apply/#clearing-managedfields)。認証済み Node UID も記録できないため採用しない。

連携無効のまま候補だけを試す dry-run では Webhook を設置せず、候補用に NMR 名・UID ごとに watch 受信時の組をメモリに保持する。
初回一覧・履歴を失った再起動時は現値を `H`、`R` を不明として次の前進を待つ。受信が遅れれば時計の進みを見逃し得る。
simulate・Web で連携を試算するときは同じ時系列を入力できるようにし、単発の spec 配列だけなら指定の `now` を初回受付時刻とした概算とする。

#### 報告元の自動照合と同名 Node の再作成

[NMR の spec](../../agent/crates/report/src/lib.rs#L39-L43) と [memd の送信処理](../../agent/crates/memd/src/report.rs#L104) は変更しない。
[既存の VAP](../../charts/mem-density/templates/vap.yaml) は memd SA に対してトークンの Node 名と NMR 名・`spec.nodeName` の一致を要求する。
同じ認証情報から Webhook が UID を記録できるため、台ごとの手動承認も API 監査ログの照合も導入条件にしない。

1. Webhook は毎回、対象 memd SA の AdmissionRequest の `userInfo.extra` から
   [`authentication.kubernetes.io/node-uid`](https://github.com/kubernetes/kubernetes/blob/v1.32.0/staging/src/k8s.io/apiserver/pkg/authentication/serviceaccount/util.go#L48-L50)
   を取得し、`mem-density.io/node-uid` 注釈を H/R と同時に上書きする。観測時刻が同値・後退でも UID は今回の書き手の値にする。
   対象 SA 以外の要求、または Pod への紐づけを示す `authentication.kubernetes.io/pod-uid` か Node UID が空・欠落・複数の要求では
   UID 注釈を除去し、入力や旧注釈を引き継がない。導入前の注釈の由来を保証できないため、第三者がラベルだけを変えても同じ扱いとする。
   自前の Taint は次の有効な報告まで、保護は復帰後に新しい報告で枠不足の判定が 2 回連続するまで外れ得る。
   Node 名も欠ける memd の書き込みは VAP が拒否し、既存報告は通常どおり失効する。
2. [controller の読み出し](../../agent/crates/controller/src/main.rs#L325) は spec と同じ版の NMR 名・UID・注釈を保持する。
   Taint は既存の Node `list`、保護は対象名の `get` で、各周期と起動・昇格時に削除中でない実在 Node の名前・
   `metadata.uid` と NMR の両名・UID 注釈を照合する。NMR 自身の UID は H/R の履歴の識別にだけ使う。
   UID 注釈の欠落・不一致は報告欠落、照合後の H/R の欠落・破損は `unknown`。controller に過去の UID の記録は要らない。
3. 初回・CA の増設・Karpenter の入れ替えとも、UID が一致し時刻も有効な新報告から自動で分母と Taint 対象に入れる。
   同名再作成後に旧 VM から交代前のトークンで届く報告は旧 UID のため、遅着しても算入しない。新 UID の有効な再報告で再び対象になる。
   旧 Node の満員履歴・連続回数・保護を引き継がず、PATCH 直前と競合後の GET で UID が変われば書かずに再照合する。
   403・タイムアウトは削除や報告欠落と区別し、下記の列挙失敗・個別取得失敗の規則に従う。

**同名で再利用する前に旧 VM を停止する。** PodGC の猶予 40 秒以内に同名 Node が再作成されると、旧 Pod が残り得る。
稼働中の旧 kubelet がその Pod のトークンを更新すると旧 VM の報告にも新 UID が付き、照合では区別できない。
停止を確認できない間は同名で再利用しない。

**報告欠落の検出と復旧**。発行時に Node が未登録なら UID が欠け、watch cache が古ければ旧 UID が入ることがある。
kubelet の次の更新まで、既定の投影トークンでは最大約 48 分（3607 秒 × 80%）が空白の目安となる。
更新失敗やキャッシュの遅れが続く場合の上限ではない。この間は報告欠落として新規 Taint を付けず、自前の Taint と保護も解除対象になる。

- 照合に成功した周期ごとに、Node 名と `missing_reason`（`node_uid_missing` / `node_uid_mismatch`）を JSON ログに出す。
  `unknown_reason` とは分け、理由別の重複を除いた台数と `N` も集計ログに出す。Prometheus には
  `memdensity_report_uid_errors_nodes{reason="node_uid_missing"}`・同 `node_uid_mismatch` と、Taint の分母 `memdensity_report_eligible_nodes` を出す。
  台数は照合範囲ごとに集計し、保護専用の GET から全体の分母は推定しない。API 取得失敗を UID 欠落や `N=0` として記録しない。
- いずれかの理由が 1 台以上なら通知する。運用者は旧 VM の停止、現 Node の登録と UID、キャッシュの反映を確認する。
  更新を待てない場合は該当 Node の memd Pod だけを再作成し、DaemonSet が作った新 Pod の再報告で UID 一致・時刻有効、
  エラー台数の減少と分母への復帰を確認する。保護は通常の連続判定を経て再付与する。

照合済みで時刻が有効な報告元の重複を除いた台数を `N` とする。
`N = 0` なら付与 0 台、それ以外は `max(1, floor(N × max_full_fraction))`（既定 0.5）まで。
同じ照合済み入力で Rust と JS の判定を 1:1 で一致させる。Node 情報のない Web 版も simulate と同じ概算とする。
実装時に [ADR-0016 の「全ノードの半分」](0016-scheduler-feedback.md#L46) も分母・0 台の例外・概算の区別に合わせて更新する。

満員の優先順は維持する。古い報告は分母から外しても解除判定に残し、欠落時も自前の Taint を外す。
実際の付与数も照合し、上限を超える分や不要分を先に解除する。解除に失敗した周期は新規付与しない。
Node の `list` 失敗時は空集合とみなさず、`taint_sync_errors` に列挙失敗 1 件を加える。新規 Taint は付けず、
既知の対象を個別に GET し、上限によらず解除が確定した自前分（回復・失効・欠落など）の解除は続ける。
次周期も列挙を試み、復旧時は実際の UID・Taint と最新の NMR から上限・解除対象を再計算してから付与を再開する。
削除済み Node への PATCH は不要。削除から再照合成功までの瞬間的な超過は防げない。

### 縮退を止めてから観測する

| 製品 | 既定 | 隔離した試験環境での初期設定 | 再開の前提 |
|---|---|---|---|
| CA | `--scale-down-enabled=true` | 起動時に `--scale-down-enabled=false`。このフラグは確認した 1.37 系で非推奨 | `--scale-down-unneeded-time` を保護検出の遅れより長く設定してから有効化 |
| Karpenter | `WhenEmptyOrUnderutilized`、`consolidateAfter: 0s` | NodePool 作成時に `spec.disruption.consolidateAfter: Never`。他の自発的中断も止める試験では `budgets` に `nodes: "0"` を指定 | `consolidateAfter` を保護検出の遅れより長くし、対象の budget を開く |

[既定](../../charts/mem-density/values.yaml) は報告・判定が各 30 秒。新しい報告で 2 回判定するため、
試験では保守的に `2 × (報告周期 + 判定周期) = 120 秒` に API 反映・選出の余裕を加え、実測した遅れも超える待ち時間を取る。
これは障害時の上限ではない。製品のタイマーは圧迫の開始に同期せず、既に始まった退避も止められない。
再開前に初回の判定・必要な保護の反映、requests・配置制約・PDB・複製数を確認する。
停止や待ち時間を設定できない環境では観測に留める。既存の本番設定や最小台数は変更しない。

## 候補と保護の判定

既定は無効。有効化は `--apply-taints` とは独立させる。初回は同一グループの 2 台以上と、同じ大きさの Pod に限る。
運用者が開始前と増設・縮退・入れ替えのたびに製品の所属情報と Node を照合し、対象名・UID の一覧と、保護時の Node 読み取り許可を更新する。
この一覧は候補・保護の対象範囲に限り、Taint の分母・付与対象を制限しない。新規・同名の別 UID を保護するには自動照合済みの有効な報告を確認する。
移動先一覧だけの変更では保護を解除せず、保護対象の変更には後述の解除手順を使う。

- dry-run は既存の NMR の `get/list/watch` のみで追加 RBAC は 0。運用者の一覧を使った推定であり、
  NMR の欠落だけで削除を推定しない。列挙が古い間は削除と報告停止を区別できない。
- 保護時は各周期、列挙した名前ごとに Node を GET する。404・削除中・UID 交代なら旧 Node とその報告を直ちに除き、
  一覧の更新を待たず残存台だけで再判定する。残存集合が変わった周期だけ連続回数をリセットし、枠不足なら既存の保護を維持する。
  残り 1 台で報告が有効なら移動先がなく `insufficient`、0 台なら候補も保護も 0 件。消えた移動元の保護は別 UID に引き継がない。
  403・タイムアウトは削除とみなさず、新規付与・更新を止めて再試行し、期限切れは独立した CronJob に任せる。
- Taint 併用時の新規保護には、その周期の Taint 側の Node 列挙成功も確認する。失敗・結果不明なら新規保護を見送り、
  既存保護の維持・解除は個別 GET による判定を続ける。復旧時は対象を再照合する。保護側に `list` 権限は追加しない。

候補・保護専用に [`admit::plan`](../../agent/crates/report/src/admit.rs) を別に呼ぶ。
`pod_footprint_bytes = Some(実測バイト数)` と専用の前回満員集合を使い、この plan の `reason` と `slots` を参照する。
既定の推定では Pod 数 0 の台が `unknown` になり得る。Taint・Score の設定と履歴は変えず、
`full=false` や `slots_open` だけでは区別できない `capped` も次の表で扱う。

| ノードの状態 | 計算上の残り枠 | 候補・保護への反映 |
|---|---|---|
| `open` | 実測の大きさで計算した slots | 下の式で判定 |
| `no-slots`・`pressure`・`holding`・`capped` | 0（PSI で満員と分かれば slots 不明でも 0） | 枠不足として扱う。保護を維持し、新規付与の連続判定にも数える |
| 残存 Node の `stale`（既定 120 秒超）・`unknown`・報告欠落 | 判定不能。受付時に 5 秒を超えた未来報告は時刻が前進して許容内に戻るまで `unknown`。報告元の UID が欠落・不一致なら報告欠落 | 全候補を取り下げ、連続回数をリセット。自前の保護を解除する |

移動元を 1 台ずつ仮に除く。残る各ノードの枠を `sᵢ`、移動元 NMR の pods を `p`、
満員解除に必要な `open_at_slots` を `r`（既定 2）とする。常駐 Pod も数え得る概算である。

- **全残存ノードで `sᵢ ≥ r`、かつ `Σ(sᵢ − r) ≥ p`** なら、各台に移動後も `r` 枠以上残せる配分が存在する。
  実際の配置先や配分は保証しない。移動元自身も満員・`capped` なら、安全側に倒して縮退を見送る。
- 3 Pod なら `4 + 3` 枠へ `2 + 1` 個移すと `2 + 2` 枠残る。`3 + 3` では 2 個しか移せず、
  `6 + 1` は片方が既に予備を欠く。`2 + 2` に 3 個移すと `0 + 1` になるので、いずれも見送る。

| 判定 | 候補の表示 | 明示した移動元 1 台の保護（別途 opt-in） |
|---|---|---|
| 余裕あり（`fits`） | 条件を満たすうち pods 最少、同数は名前昇順。同じ 1 台が 2 回連続なら 1 件 | その移動元が条件を満たせば自前の保護を解除。製品が縮退を再判定する |
| 枠不足（`insufficient`） | その台を直ちに除外 | 2 回連続で付与。保護中なら他ノードが満員・`capped` でも維持 |
| 判定不能（`incomplete`） | 0 件 | 上表の異常入力だけを判定不能による解除理由とする |

残存全台の観測時刻が進んだ組だけを新しい 1 回とする。再読で回数を増やさず、失効・条件喪失は毎周期反映する。
Prometheus に候補数（0 または 1）、JSON ログに移動元・必要枠・各台の残り枠・理由を出す。HA レプリカの値は合算しない。

## 保護注釈の書き込みと自動復元

観測で危険な縮退が見つかった場合だけ、製品と対象名を明示し、NMR の書き手を自ノードに制限して試す。
[現行の RBAC](../../charts/mem-density/templates/controller-rbac.yaml) は `applyTaints=true` で全 Node の `get/list/patch` を許す。
RBAC は加算されるため、同じ ServiceAccount（SA）に別の Role を足しても対象を限定できない。

| 主体 | 権限と制約 |
|---|---|
| 保護専用のプロセス | Taint 用と別の SA・ClusterRole で NMR 読み取り、列挙名に限る Node の `get`、保護対象 1 台に限る `patch`。全 Node の `list` は持たない。専用 Role で保護用 Lease 1 件の `get/update` |
| 定期解除用 CronJob | 保護有効時だけ常設する専用 SA・ClusterRole。保護対象名に限る Node の `get/patch`。全 Node の `list`・Lease 権限は持たない |
| 解除専用フック | 定期用と別の一時 SA・ClusterRole に全 Node の `list`、旧対象名に限る `get/patch`。一時 Role で同じ保護用 Lease 1 件の `get/update`。旧対象名・導入 ID・製品は各リビジョンの解除フック定義に保存する |
| 手動復旧 Job | 旧名前空間でフックと同名にするのは一時 SA だけ。Job と限定 RBAC は別名で作り、権限はフックと同一にする。保持した Policy・Binding による解除 SA の制約を適用し、運用者の認証情報は渡さない |
| admission | 保護 SA の変更は指定した製品キー・所有者キーだけ、定期・フック両 SA は対象名で所有情報が一致する自前の 2 キーの削除だけを許す。Taint 用 SA からの保護注釈変更も拒否する |

### コマンドと起動前検査

[現行の controller](../../agent/crates/controller/src/main.rs#L267-L276) は未知のサブコマンドでも使い方を表示して exit 0 になる。
解除の誤成功を防ぐため、未知のサブコマンドは標準エラーに名前を出して **exit 1** に変更する。引数なし・`help`・`-h`・`--help`・`--version` は
照会用として exit 0 を維持する。旧挙動に依存する呼び出しへの非互換は実装時に [CHANGELOG.md](../../CHANGELOG.md) の `Unreleased / Changed` に記す。

連携用の `density-controller --help` は、標準出力に各用法を **1 コマンド 1 行**、空白区切りで出す。
先頭 2 語を `density-controller` とサブコマンド名に固定し、必須フラグは独立した語、任意の真偽フラグは角括弧込みの語とする。
説明は別行とする。保護関連の用法と検査対象を次に示す。

```text
density-controller protect --target NODE --installation-id ID --product PRODUCT --lease-name NAME --lease-namespace NS --autoscaler-integration --leader-elect
density-controller release-expired --target NODE --installation-id ID --product PRODUCT
density-controller clear-protection --target NODE --installation-id ID --product PRODUCT --lease-name NAME --lease-namespace NS
```

保護プロセスは `protect`、定期 Job は `release-expired`、両解除フックと手動再実行は `clear-protection` を使う。
各イメージの `/bin/sh` で `density-controller --help` の exit 0 を確認し、先頭 2 語が完全一致する行がちょうど 1 行あり、
その行に対象の必須フラグがすべて語単位で完全一致する場合だけ `exec density-controller "$@"` する。
別行のフラグや名前の部分一致は不可。失敗時は該当コマンド名・不足フラグ名を標準エラーに出し、本処理の前に非ゼロ終了する。

### 保護用 Lease と定期解除

単一レプリカでも保護プロセス・解除専用フック・手動復旧 Job は名前空間内の保護用 Lease を取得してから書き込む。
[RBAC の `resourceNames`](https://kubernetes.io/docs/reference/access-authn-authz/rbac/#referring-to-resources) で Node の個別操作と
各 Role の `coordination.k8s.io/leases` を対象名に限定する。`create` は名前で制限できないため両 SA に与えず、
保護有効化時に Helm がリリースの名前空間に `<リリース名>-protection` を 1 件作り、`keep` で解除完了まで残す。
通常更新で保持者や更新時刻を上書きしないよう、Helm の Lease 定義には `spec` を書かない。
Helm 3 の `--force` と Helm 4 の `--force-replace` は置き換えで保持者が消え得るため、保護用 Lease の保持中は使わない。
無効化に失敗すると Helm 3 の `--atomic`・Helm 4 の `--rollback-on-failure` で保護有効のリビジョンに戻り得る。再試行前に旧書き手の停止を再確認する。
保護用 Lease の有効期間は[既存の選出の既定値](../../charts/mem-density/values.yaml#L59)に合わせ **15 秒**に固定し、取得者が更新する。
解除 Job の期限 120 秒はその 8 倍で、旧保持者の更新停止後に 15 秒待っても通常は列挙・解除・再確認の時間を取れる。
取得・更新・解放は GET と `resourceVersion` 付き PUT で行う。Lease がなければ書き込まず非ゼロ終了し、運用者が復旧してから再試行する。
[既存の不在時の作成分岐](../../agent/crates/controller/src/leader.rs#L95-L113)は保護用には使わない。作成を試みて 403 を繰り返すのを防ぐ。
`protect`・両解除フック・手動復旧 Job は M3 と同じく、最後に成功した Lease 取得・更新の試行開始から **10 秒**（15 秒の 2/3）以内に、
次の更新が成功しなければ降格して新規の書き込みを止める。応答の遅れで期限を延ばさない。
既定の dry-run には追加 RBAC も保護用 Lease も作らない。

保護期限は最終付与・更新から **180 秒**（試験値）。正常時は枠不足を確認して 30 秒ごとに更新する。
期限は既定の失効閾値 120 秒に 2 判定周期の余裕を持たせた。実際の解除には次の起動・API 処理の時間もかかる。
正常な更新直前の残りは最短 **150 秒**（180 − 30）。定期 Job の実行 Node の時計が保護プロセスより 150 秒を超えて進むと、有効な保護を外し得る。

保護プロセスが Node 操作で 403 を受け続けても Lease の更新だけは成功し得るため、**定期解除は Lease を取得しない**。
CronJob は毎分（`* * * * *`）、[`concurrencyPolicy: Forbid`](https://kubernetes.io/docs/concepts/workloads/controllers/cron-jobs/#concurrency-policy) とする。
`jobTemplate.spec` に [`activeDeadlineSeconds: 45` と `backoffLimit: 0`](https://kubernetes.io/docs/concepts/workloads/controllers/job/#job-termination-and-cleanup) を設定し、
Pod は `restartPolicy: Never`、`terminationGracePeriodSeconds: 5` とする。60 秒のうち 15 秒を終了・状態反映に残す。
`ImagePullBackOff` のままでも Job 開始から 45 秒で打ち切り対象となる。終了処理や制御系の遅延で次の回を逃す可能性は残る。
同じ Job 内では再起動せず、検査の標準エラーを調べられるよう `failedJobsHistoryLimit: 3` で直近 3 件を残す。
検査失敗・期限超過を含む各 Job の失敗を運用者に通知し、次に起動可能な回で再試行する。

Kubernetes v1.31 以降の[既定の Job 終了処理](https://kubernetes.io/docs/concepts/workloads/controllers/job/#terminal-job-conditions)では、
全 Pod の終了を待って失敗が確定する。実行 Node が無応答だと失敗通知が出ず、`Forbid` で後続も止まり得る（公式仕様に基づく想定。実クラスタ未検証）。
失敗の確定を待たず、保護有効中に最終成功（初回成功前は CronJob 作成）から **180 秒超**で停滞も通知する。
最終成功は Job の完了時刻で、解除対象がなくても正常に検査を終えた回は成功に数える。
毎分の起動が予定どおりなら、停滞通知までの猶予は実質 **連続失敗 2 回まで**。その後の成功までの間隔は
`180 秒 + 今回の実行時間 − 前回成功時の実行時間` となる。1 秒長いだけでも一時的に通知し得る。
次の成功で解消した単発の通知は記録に留め、継続時は Job・Pod と実行 Node を調べる。個別の失敗通知は抑制しない。

対象名を GET し、自前の所有情報・値が一致し、かつ `now ≥ 期限` の場合だけ、その `resourceVersion` を指定して
2 キーを同時に削除する。競合時は再取得して期限・所有情報・値を再確認し、更新済みの保護は外さない。

### 保護の無効化と解除失敗からの復旧

[Helm の post-delete](https://helm.sh/docs/topics/charts_hooks/) は通常リソースの削除後に動く。
保護用の ValidatingAdmissionPolicy と Binding の両方に
[`helm.sh/resource-policy: keep`](https://helm.sh/docs/howto/charts_tips_and_tricks/#tell-helm-not-to-uninstall-a-resource) を付け、
旧解除 SA への制約を残す。両方の名前は名前空間とリリース名から一意に決め、両方の注釈に導入 ID・対象名・製品を記録する。
[既存の Taint 解除フック](../../charts/mem-density/templates/controller-clear-taints-hook.yaml#L5-L16) が参照する旧 ClusterRole は
無効化後に消え得るため、保護の利用履歴には使わない。

#### 利用歴の判定とフックの描画

- 保護無効時に `protection.target`・`protection.installationId`・`protection.product` のいずれかに残る空でない値を「旧保護設定」と呼ぶ。
  通常の更新では [`lookup`](https://helm.sh/docs/chart_template_guide/functions_and_pipelines/#using-the-lookup-function) で
  当該リリースの Policy・Binding・保護用 Lease を調べる。いずれか 1 件でもあれば利用歴ありとする。
  **Lease だけ残る場合も常に更新を止める。** テンプレートは解除済みか判別できない。運用者が解除と一時権限の回収を確認済みなら
  残った Lease を手で回収する。未確認なら制約・記録を復旧して解除をやり直す。
- 取得時の 403・タイムアウト、3 リソースの一部欠落、所有者・記録・指定した旧値の不一致では更新を止める。
  運用者が旧書き手の停止と旧対象名・導入 ID・製品を確認して不足分を復旧する。
  3 件とも検索結果が空で、旧保護設定も明示指定もない場合だけ、保護無効時の解除フックと一時権限を省く。
- `helm template` や Argo CD 等では `lookup` がエラーを出さず空を返し、未使用と区別できない。
  [Taint の明示指定](../../README.md#L95)と[同じ方式](../../charts/mem-density/templates/controller-clear-taints-hook.yaml#L16)で
  `protection.clearOnUpgrade`（既定 `false`）を新設する。名前は無効化の更新を指し、その更新が失敗した後の削除にも備えて `post-delete` も描画する。
  **保護無効・検索結果がすべて空・旧保護設定あり・`protection.clearOnUpgrade=false` なら描画エラー**とする。
  解除を黙って省かず、運用者が実環境を照合し、解除を明示するか、解除済みと確認して旧値をすべて外すかを決めるためである。
- GitOps での無効化前に、運用者は保持中の両記録と Lease を照合し、自動削除から除外する。旧値を確認できなければ切り替えを止める。
  `protection.enabled=false`・`protection.clearOnUpgrade=true` と旧値 3 項目を指定する。明示時は `.Release.IsUpgrade` や空の検索結果に依存せず、
  旧値不足や保護有効との併用は描画エラーとする。
- **保護有効時も** `lookup` で取得した Policy の対象名・導入 ID・製品を新しい values と照合し、1 項目でも異なれば描画エラーとする。
  有効のまま記録を上書きすると旧対象の保護を外せなくなる。検索結果が空の GitOps ではこの変更を検出できない。
  対象変更は必ず「無効化 → 回収 → 新しい対象で有効化」の 2 段階に分け、旧対象の解除と回収を確認するまで次の有効化を適用しない。
- 保護有効時は `post-delete` のみ。無効化時と以後の更新では記録がそろう間または明示指定中、上記のエラーがなければ
  **`post-upgrade` と `post-delete` の両方**に解除 Job と一時 SA・RBAC を描画する。

#### Taint と保護を解除する順序

再レビューでの実測（Helm v4.3.3、偽 API）では、同じイベントのフックは重みの昇順、同じ重みなら名前順、同名なら既定の kind 順で実行された。
最初の失敗で後続は止まり、Helm は非ゼロ終了した。保護解除 Job の失敗時も先に成功した一時権限は `hook-succeeded` で削除され、
`hook-failed` のない失敗 Job は残った。`post-delete` 失敗時もリリース記録は消えた。
Helm 3.x、実 API の RBAC 反映遅れと VAP、Argo CD・Flux、実際の Job コントローラーは未検証である。

[既存の Taint 解除](../../charts/mem-density/templates/controller-clear-taints-hook.yaml#L31-L88)は一時 SA・RBAC の
`helm.sh/hook-weight` が `-1`、`clear-taints` Job が `0`。保護側の一時 SA・RBAC は `1`、`clear-protection` Job は `2` とし、
保護側の権限作成や解除に失敗しても Taint の解除を妨げない。先に Taint 解除が失敗した場合は保護解除も未完了として両方の残存を確認する。

両イベントで保護側の `helm.sh/hook-delete-policy` は[既存の設定](../../charts/mem-density/templates/controller-clear-taints-hook.yaml#L20-L21)に合わせる。
一時 SA・Role・ClusterRole と各 Binding は `before-hook-creation,hook-succeeded,hook-failed`、
Job は失敗時にログを残せるよう `before-hook-creation,hook-succeeded` とする。再実行前に失敗 Job のログを保存する。

両イベントの保護解除 Job と手動復旧 Job は既存の Taint 解除と同じ `activeDeadlineSeconds: 120`・`backoffLimit: 3` とする。
Helm の `--timeout` はフックごとに効く。既定の 5 分を使い、変更時も 120 秒に起動・終了と状態反映の余裕を加えた時間を下回らせない。
Job の期限は Pod 終了までの上限ではない。既存の `OnFailure` では同じ Pod 内で再起動するため、各試行の標準エラーを別々の Pod で確認できる
`restartPolicy: Never` を採用する。再試行は Job が新しい Pod で行う。

#### 無効化・再実行・手動復旧の順序

1. **対応イメージのまま無効化する。** 対象変更時も同じ手順を踏む。旧プロセス・定期 Job の停止を確認し、
   `post-upgrade` で解除する。検査・列挙の失敗や残存があれば非ゼロ終了とし、一時 SA・RBAC は成否とも回収する。
2. **再実行のたびに `--set protection.enabled=false` を明示する。** 無効化に失敗すると `deployed` は保護有効な旧リビジョンのまま残り得る。
   [README の移行例](../../README.md#L109)と同じ `--reset-then-reuse-values` でイメージだけ直すと、更新に成功しても保護が再び有効になる。
   対応イメージと無効化の値（GitOps では上記の明示指定一式）を同時に渡し、旧 ClusterRole・CronJob が消えていても解除をやり直す。
   Taint 解除にも失敗した更新では `--set controller.applyTaints=false --set controller.clearTaintsOnUpgrade=true` も毎回指定する。
   [既存フック](../../charts/mem-density/templates/controller-clear-taints-hook.yaml#L1-L18)は、`controller.enabled` と `controller.applyTaints` の少なくとも一方が false で、
   `controller.clearTaintsOnUpgrade` または `$prevHadNodesRbac` が true なら `post-upgrade` を描画する。
   旧 ClusterRole の `nodes` 規則を調べるのは、Taint 適用が無効で `.Release.IsUpgrade` と `controller.clearTaintsOnUninstall` がともに true のときだけ。
   失敗した更新でも通常リソースの変更で規則が既に消え、`$prevHadNodesRbac` が false になり得る。
   更新を再実行できない場合は [README の手動解除](../../README.md#L95)を行い、全 Node の対象 Taint が 0 件と確認する。
3. **フック失敗時は同じ制約で復旧する。** `post-delete` 失敗時にはリリース記録が消えて `helm uninstall` を再実行できない場合がある。
   手動復旧前に GitOps の自動同期と Helm の再実行を止め、進行中の同期・Helm 操作と先行 Job の終了を待つ。
   Helm v4.3.3 の偽 API 試験では再実行で同名の SA と Job が削除された。Argo CD の `BeforeHookCreation` でも衝突し得る。
   フック失敗時や GitOps・rollback 等でフックが走らない場合も、旧書き手の停止、保持した Policy・Binding の有効性、
   所有者・両記録の一致、Lease の存在を確認する。運用者の認証情報で直接実行すると解除 SA 用の VAP が効かない。
   運用者は旧名前空間でフックと同名の一時 SA を再作成し、Job と RBAC は別名にする。各 Binding の参照先も合わせ、権限表の制約を保つ。
   実装時に、旧値と解除指定で `helm template --show-only` を使って解除フックを描画し、フック用注釈を外して手動復旧用マニフェストを作る手順を README に載せる。
   対応版の同じ起動前検査を通し、両記録の旧対象名・導入 ID・製品と旧リリースの Lease 名・名前空間を次の引数に渡す。

   ```text
   density-controller clear-protection --target NODE --installation-id ID --product PRODUCT --lease-name <リリース名>-protection --lease-namespace NS
   ```

   同じ Lease 取得・所有情報検査・全 Node の再列挙を行う。成否ともログを保存して Job・一時 SA・RBAC を回収し、失敗時は制約・記録と Lease を残して原因解消後に再実行する。
4. **削除する場合は回収前にアンインストールする。** GitOps の自動同期と競合する Helm 操作を止め、進行中の処理を終える。
   リリースを削除するなら、両制約と Lease を保持したまま `helm uninstall` する。無効化済みのリビジョンにも `post-delete` が残る。
   成功時はその解除結果を、失敗時は手順 3 の復旧結果を確認する。継続利用時も含め、自前の注釈・一時 SA・RBAC が各 0 件になるまで回収しない。
   以後は同期を止めたまま Git・values だけを修正し、まだ適用しない。保護と解除指定を無効にし、旧値 3 項目を空にする。
5. **旧 Binding → Policy → 保護用 Lease の順に運用者が回収する。** どこで中断しても自動同期を止めたまま、解除済みと確認し、同じ順で残りを回収する。
   回収完了まで旧名前空間を削除しない。現用の制約は残し、解除 SA に管理権限を与えない。
6. **先に回収した場合は削除前にリリースを更新する。** 制約を失った状態で旧 `post-delete` が全 Node の `list` 権限と Job を作ることを防ぐ。
   リリースが残る場合は `protection.enabled=false`・`protection.clearOnUpgrade=false` と
   `protection.target`・`protection.installationId`・`protection.product` の空文字を明示して更新する。
   `--reuse-values`・`--reset-then-reuse-values` では省略すると旧値が戻り得る。Taint も解除済みなら `controller.clearTaintsOnUpgrade=false` に戻す。
   更新成功と旧解除フック・一時権限各 0 件を確認してから、削除するなら `helm uninstall`、継続するなら自動同期の再開や新対象の有効化に進む。
   実装時に README にも置き換えと自動 rollback の注意点、名前空間の保持とこの更新・削除手順を追記する。

Pod・PDB・NodePool・NodeClaim の更新、Eviction、Node 削除、クラウド権限は与えない。

| 場面 | 動作 |
|---|---|
| 昇格・各周期 | Node を再取得。降格・終了時は新規送信を止め、送信済み PATCH の遅着は次の保持者も再照合する |
| 付与 | 製品キー・所有者キーのいずれかが既存なら上書きしない。保護値と所有者情報（導入 ID・Node UID・製品キー・期限）を同じ PATCH で記録 |
| 更新・解除 | `resourceVersion` を指定し、競合時は再取得。導入 ID・UID・キー・値が一致する自前分だけを操作する。同値の再設定は区別できないため、専有できなければ書かない |
| 余裕回復・判定不能・期限切れ | 自前の 2 キーを外す。注釈自体には失効機能がないため、保護プロセスの稼働・Lease 保持にかかわらず定期 Job が期限切れ分を回収する |
| 対象変更・無効化・アンインストール | 旧プロセスと定期 Job を停止し、`post-upgrade` / `post-delete` で両方の解除が必要なら `clear-taints`、`clear-protection` の順に実行。対象変更時は旧対象の解除・回収後に新規付与を許可する |
| 解除確認 | 解除専用フックで全 Node を列挙し、解除対象を処理してから再列挙。旧対象名以外にも自前分が残る場合や所有情報が矛盾する場合は勝手に権限を広げず非ゼロ終了。残存 0 件を成功条件とする |
| API 障害・フック失敗 | 新規保護を止め、有限回の再試行後に通知。一時権限は成否とも回収。復旧後は再照合し、フックが走らない強制 rollback 等では同じ解除 SA の手動復旧 Job で再確認する |

## 検証計画（実装後）

### 1. クラスタ不要

| 試験 | 合格条件 |
|---|---|
| `agent/` で `cargo test -p report -p density-controller` | exit 0。他に候補のない 3 Pod の例で 2 回目の候補は `4 + 3` で 1 件、`3 + 3`・`6 + 1`・`2 + 2` で各 0 件 |
| 上限の共通試験 | [JS の優先順試験](../../site/engine.test.js#L119-L132) を拡張し、`node site/engine.test.js` と Rust の `report` テストで同じ時系列 JSON（照合済み報告・初期の H/R・受付と再読の時刻・前回満員集合・設定・期待値）を読む。既存の 4 台で満員 2 台の優先順を保ち、各段階で次の H/R・`N`・`full`・`capped`・各台の `reason` が期待値と 1:1 で一致 |
| 分母の境界 | 既定・前回満員なし・同じ低 PSI・0 枠の a, b と 121 秒前の c, d で `N=2`、`full=["a"]`、b は `capped`、`capped=1`、c, d は `stale`。削除直後の新鮮な c, d を Node 照合で除いた場合も a, b は同じ。生存 0 台なら上限・付与とも 0 |
| 受付時刻の境界・停止 | 独立した例で 120 秒前・5 秒先は有効、121 秒前は `stale`、6 秒先は高 PSI でも `unknown`。受付時に 60 秒先なら 55・60・180・181 秒後、3600 秒先なら 3595・3600・3720・3721 秒後も再読・同値再送で `unknown`、算入 0 台。後退でも復帰せず、旧 H を 1 秒超えた許容内の新報告で復帰 |
| 時計が 20 秒進んだまま稼働 | UID 一致で低 PSI・0 枠の台が 30 秒ごとに 4 回報告し、受付時に毎回 20 秒先とする。直後と 15・29 秒後に再判定し、全 12 回 `unknown`、`no-slots` 0 回。初回に自前の Taint・保護を解除した後、再付与・再解除は各 0 件 |
| Webhook と memd の時計ずれ | 同居ホストだけを 3600 秒進め、`H=R=now+3600` の直後に送信停止。直後と 121 秒後は `unknown`、算入・付与 0、`receipt_clock_skew` のログと異常台数 1。別例で `R=now+5` は許容、6 秒先は除外。材料不足では `insufficient_data`、異常台数 0。時計補正・対象 NMR 再作成後の正常報告で復帰 |
| 履歴の復元（偽 API） | 未来報告のまま時計が追いついてから controller・Webhook の再起動と HA 交代を挟んでも同じ H/R で `unknown`。H/R の欠落・破損、観測専用の候補の再起動直後も有効化 0 件。新しい許容内の報告で復帰 |
| 同名再作成（偽 API） | controller 停止中に同名 Node を作り直す。再起動後も旧 UID の報告・新報告後の旧 UID の遅着は算入・新規付与・旧満員履歴と保護の継承が各 0 件。同一 NMR の H/R は保持し、新 UID の時刻有効な 0 枠報告で都度自動復帰、単独なら `N=1`、Taint 1 件。PATCH 直前・競合後の UID 変更では別 UID への書き込み 0 件 |
| 認証情報の欠落（AdmissionReview） | Node 名が正しくても node-uid なし・空・複数、Pod 紐づけなし、別 SA の各例で、入力・旧注釈に現 UID を置いても保存後の UID 注釈 0 件。報告欠落として算入・新規付与 0 件。正しいトークンでの再報告で復帰 |
| 第三者のラベル変更（AdmissionReview） | spec 不変・別 SA の UPDATE でも UID 注釈 0 件。H/R は不変。次の同期で自前の Taint・保護を解除し、正規の再報告まで算入 0 台。復帰後は Taint の対象に戻り、新しい報告で枠不足が続く場合、保護は初回とその再読で 0 件、2 回目で 1 件 |
| UID 欠落・不一致の可視化（偽 API） | 実在 2 台の全報告で UID 欠落なら集計ログ・指標とも欠落 2、不一致 0、`N=0`、新規付与 0 件、通知あり。片方が旧 UID なら各 1 台、`N=0`。各台の理由をログで確認し、正常な再報告後は両理由 0、`N=2`。403・タイムアウトで欠落への振り替え 0 件 |
| 旧 VM が停止していない場合の限界（偽 API） | 旧 Pod の更新後のトークンに新 UID が入る入力では、時刻も有効なら算入されることを再現し、旧 UID の遅着と区別する |
| 個別 GET の失敗（偽 API） | 403・タイムアウトで対象を削除済みにせず、その台への PATCH 0 件。保護の新規付与・更新を止め、期限切れは定期 Job に任せる。復旧後に UID を再照合 |
| Node 一覧の取得失敗（偽 API） | `list` の 403・タイムアウトで新規 Taint・併用時の新規保護は各 0 件。個別 GET 成功時に失効した報告では解除し、別ケースで満員・`capped` による保護を維持。`memdensity_taint_sync_errors` は他の失敗がなければ 1。障害中に台数を変え、復旧初回に再列挙して求めた上限で解除後に付与し、同期成功で 0 |
| 候補専用の判定 | Pod 数 0・MemAvailable あり・低 PSI・十分な余力の台は、既定推定で `unknown`、固定サイズで `open`。この差だけで枠不足の他台の保護が外れない |
| 状態遷移 | 初回の再読では候補 0 件。他ノードを満員の各理由・`capped` にして各 2 回で保護 1 件、その後も維持。枠不足で 5 秒先なら維持、回復・残存台の 121 秒経過・6 秒先・欠落・`unknown` では各解除。404 なら残存台で再判定し、残り 1 台の保護を維持 |
| 偽 API | 競合・UID 変更・他者所有・降格後の新規誤更新 0 件。遅着後の再照合で自前の不要な注釈 0 件。定期 Job の GET と PATCH の間に期限を延長し、競合後の再取得で解除 0 件 |
| `helm template` の互換性 | 既定・候補観測のみで追加 RBAC・Webhook・保護用 Lease・保護解除用 Job・CronJob は各 0 件。`controller.applyTaints=true` 単独は VAP・Webhook なしで成功し、既存の Node 権限のみ。連携有効で v1.31.0、memd 無効、VAP 無効、Webhook 無効の各例と `controller.extraArgs` での連携フラグ指定は非ゼロ終了 |
| `helm template --kube-version` | 他の導入条件を満たし、`v1.32.0`・`v1.32.3-eks-1234567`・`v1.32.4-gke.100` は各 exit 0、`v1.31.9-gke.100` は版不足で非ゼロ終了 |
| 連携の起動前検査 | [既存 HA 試験](../../tests/helm/test_controller_ha.py#L51-L88) と同じく、描画した `command + args` を PATH 上の偽バイナリで実行する。既定タグ・別タグの未対応版、選出併用で片方だけ対応、正しい出力でも `--help` 失敗の各例は非ゼロ終了、標準エラーに該当フラグ名、`run` の記録 0 件。連携単独・選出併用とも対応版は exit 0、記録した PID と全引数（`EUR $(echo test)` を含む）が起動時と完全一致。連携・選出とも無効なら `command` なし、選出のみなら従来の検査を維持 |
| `helm template` の連携 | v1.32 で連携・memd・VAP・Webhook 有効時は VAP と Binding、MutatingWebhookConfiguration 各 1 件。`Fail`・2 秒、対象は Cluster の `mem-density.io/v1alpha1/nodememoryreports` 本体 CREATE・UPDATE だけ。2 レプリカ以上・hostname 単位の優先分散・PDB 最小 1・満員 toleration・既存 Secret 参照と `caBundle` を確認 |
| `helm template` の保護 | 保護時は Policy・Binding・保護用 Lease 各 1 件に `keep`。Lease の `spec` はなく、解除は `post-delete` のみ。連携なし・選出なしの保護は各非ゼロ終了。Taint・保護・定期・フックの SA と Binding を分離し、Node 権限は権限表どおり。保護・フックの Role は指定 Lease の `get/update` のみ、定期 SA は Lease 権限 0 件 |
| `helm template` の定期解除 | 毎分・`Forbid`・`failedJobsHistoryLimit: 3` の CronJob 1 件。Job に `activeDeadlineSeconds: 45`・`backoffLimit: 0`、Pod に `restartPolicy: Never`・`terminationGracePeriodSeconds: 5` |
| CLI の終了コード | 未知のサブコマンドは exit 1、標準エラーにその名前。引数なし・`help`・`-h`・`--help`・`--version` は各 exit 0 |
| 保護・解除の起動前検査 | `helm template` で保護プロセス・CronJob・両解除フックの各コンテナに検査用の `command` と処理別の `args` がある。各 `command + args` と手動再実行を上記 HA 試験と同じ方法で実行し、未知コマンドでも成功する旧版、連携だけに対応した版、必須フラグ不足、正しい出力でも `--help` が失敗する版では非ゼロ終了、標準エラーに該当名、本処理到達 0 件。対応する偽バイナリは exit 0、PID・全引数が一致 |
| ヘルプの誤一致 | `release-expired` 行に `--target` がなく `protect` 行だけにある例、`--target-name` しかない例、`clear-protection-old` しかない例を別々に試す。各検査は非ゼロ終了、標準エラーに該当名、本処理到達 0 件 |
| 保護用 Lease の不在・更新失敗（実装時の偽 API 試験） | `protect`・両解除フック・手動復旧 Job ごとに、Lease 不在で作成要求 0 件・Node PATCH 0 件・非ゼロ終了。更新失敗・無応答時は最後に成功した試行開始から 10 秒以内（更新失敗からも 10 秒以内）に新規書き込みを停止。期限後の成功で復帰しない |
| 保護有効のままの変更（偽 API） | Policy の対象名・導入 ID・製品を values と 1 項目ずつ違わせ、各描画は非ゼロ終了、旧記録の変更 0 件。一致する更新は成功 |
| 解除判断（偽 API） | 未使用ならフック・一時権限各 0 件。利用歴があるのに Policy・Binding の片方または両方が欠落、Lease だけ欠落、Lease だけ残存（解除確認の有無を問わない）、所有者・記録の不一致、403・タイムアウトは各更新失敗。保護中の更新で Lease 保持者・更新時刻は不変。無効化後も 3 リソースが残れば旧 ClusterRole なしで両イベントのフック・一時権限を再作成 |
| GitOps の解除指定 | `lookup` が空の `helm template` を通常と `--is-upgrade` で試す。保護無効・`protection.clearOnUpgrade=true`・旧値 3 項目指定で両イベントに解除 Job・一時権限あり。明示時の旧値不足・保護有効との併用、保護無効で `protection.clearOnUpgrade=false` かつ旧値が 1 項目以上残る例は各非ゼロ終了。旧値も明示指定もなければ解除 Job・一時権限各 0 件 |
| 解除フックの注釈 | `helm template` の出力順に依存せず、各リソースの `helm.sh/hook`・`helm.sh/hook-weight`・`helm.sh/hook-delete-policy` を検査。保護の両イベントで一時権限は `before-hook-creation,hook-succeeded,hook-failed`、Job は `before-hook-creation,hook-succeeded` に完全一致 |
| 解除 Job の描画 | 両イベントで Taint の一時権限・Job、保護の一時権限・Job の重みは順に `-1`・`0`・`1`・`2`。両保護解除 Job と手動復旧 Job は期限 120 秒・再試行上限 3・`Never`。保護用 Lease の有効期間は取得時に 15 秒 |
| 定期 Job の停滞（時刻固定） | 失敗未確定のまま最終成功から 180 秒で通知なし、181 秒で通知あり。初回成功なしでも作成から同じ境界で通知。2 回連続失敗後の成功が前回成功より 1 秒長い例で、181 秒時点で完了の反映前なら一時通知、反映後に解消。個別失敗の通知は 2 件 |
| Webhook の証明書期限（時刻固定） | 2 台とも残り 30 日超なら通知なし。片方だけ残り 30 日ちょうど、または 30 日未満なら運用者への通知あり。Secret 更新だけでは通知を維持し、両方の配信証明書が残り 30 日超に替わると解消 |
| 証明書指標の欠落（時刻固定） | 残り 30 日超の 2 台中 1 台で収集不能、期限系列だけ欠落、最終成功時刻の更新停止を個別に試す。60 秒ちょうどでは通知なし、61 秒で通知あり。全台の新鮮な指標が戻ると解消。期限の値だけ一定なら通知なし |

### 2. kind + kwok

[既存の kind E2E](../../tests/e2e/kind-e2e.sh#L258-L269) は Taint で配置不能になった Pod が解除後に指定ノードへ配置されることを確認する。
この E2E は[既存 VAP 有効](../../tests/e2e/kind-e2e.sh#L159)・連携無効・Webhook なしのまま通す。追加試験は CA（`--cloud-provider=kwok`）と Karpenter（KWOKNodeClass）を別々の一時 kind で動かす。
**両プロバイダとも資料・ソースの調査段階で、起動・試験は未検証**。仮想ノード上の Running は状態の模擬で、実負荷の証拠にはしない。

製品・kwok の版、配置待ち上限、増設・縮退の判定期限を試験前に固定する。
増設先には対象群共通のラベルを使い、ホスト名を固定しない。kwok 固有の Taint だけを必要に応じて許容する。
新規ノードの作成設定に満員キーを含めず、既存の対象ノードだけに合成 NMR で満員 Taint を付ける。
初期・増設・交代先の仮想 Node だけに共通の試験ラベルを付け、[memd DaemonSet](../../charts/mem-density/templates/memd-daemonset.yaml)
の `memd.nodeSelector` でこのラベルを指定する。各対象に割り当て済みの DaemonSet 所有 Pod の名前・UID を
TokenRequest の `boundObjectRef` に指定し、発行した memd SA のトークンで合成 NMR を送り、VAP と Webhook を通す。
同値再送で注釈を改変しても H/R は変わらず、UID は認証値になることを確認する。Webhook は実 Node に置く。
縮退試験の負荷 Pod は Deployment 配下に置く。所有者のない Pod は CA の縮退を妨げ得るため置かない。
空の B には DaemonSet の Pod だけを残し、製品が B を空と判定することを試験開始前に確認する。
CA は kwok の静的な作成設定と、CA が既存ノードから作る判定用の雛形を区別する。
持続負荷・負の対照・短時間の圧迫では対象グループの既存ノードを Ready が安定した満員の 1 台だけにし、他グループへの配置を防ぐ。上限には 1 台以上の余裕を残す。
縮退試験では非空ノードも集約対象にするため、Karpenter は `WhenEmptyOrUnderutilized` を使う。

**CA の対照の初期化**

1.35.0 の kwok は `spec.providerID` が `kwok` で始まり、設定から決まるグループ名が一致する Node を扱う。
SIGTERM で既定の `ExitCleanUp` が走ると、kwok はグループ内の全 Node の削除を試みる。
フラグを切り替えるたびに前の実行のイベントを退避し、独立した一時 kind に同じグループ・初期 Node・合成 NMR を作り直す。
CA が対象を 1 台と認識し、Ready・満員 Taint・増設余地を確認できてから同じ仕様の Pod を投入する。
1.37 系は移転先の README を使う。終了時の同様の削除は未確認のため、同じ初期化を行う。

**短時間の圧迫**

満員 Taint の付与を確認した時刻を `t=0` とし、直後（1 秒以内）に Pod を作る。
圧迫を丸 1 判定周期（30 秒）以上維持し、`t=30 秒` と次の満員判定の両方を経て直ちに回復 NMR を送る。
作成が遅れた回や配置不能を確認できない回は無効。解除・配置・増設時刻を記録し、判定期限まで監視する。
CA 1.35.0 の既定は走査間隔 10 秒、`--new-pod-scale-up-delay=0s`。Karpenter の
`BATCH_MAX_DURATION` の既定 10 秒はバッチの上限で、最低待ち時間ではない。どちらも解除前に増設し得る。
既定値での結果を残し、CA は `--new-pod-scale-up-delay` を解除・再配置の実測時間より長くした別条件も試す。
調整後も同じ設定で持続負荷と負の対照を再試験し、必要な増設が待ち上限を超える設定は採用しない。

| 試験 | 判定期限までの合格条件 |
|---|---|
| 持続的な過負荷（CA は status 登録あり、Karpenter は通常設定） | 既存ノードに入れず新ノードには入る Pod が `Unschedulable` になった後、**増設 1 台以上かつ同じ UID が新ノードで Running** |
| CA の増設と分母（別試験） | 既存 4 台は NMR 上は空きあり、requests 上は満員とする。新ノードに 1 Pod ずつ入る負荷で CA が 4 台増設し、新 4 台だけが 0 枠を報告。設定更新なしで `N=4→8`、既定上限 2→4、新 4 台の満員 Taint 4 件 |
| Karpenter の順次入れ替え | 有効な報告元 4 台を 1 台ずつ全台交代し、新台の有効な報告を待って次へ進む。全同期で `N>0`、最後は新 4 台で `N=4`、旧 UID の算入 0 台。両試験とも初期投入後の手動登録 0 件 |
| UID の復旧 | 対象の memd Pod を再作成し、新 Pod に紐づくトークンで正常報告後、該当台の UID エラー 0 件、分母への復帰を確認 |
| Webhook の証明書更新 | 新旧 CA の併記から全レプリカの証明書切り替え、旧 CA 除去まで各段階で NMR 更新成功。TLS 検証エラー 0 件 |
| Webhook の縮退・停止・撤去 | 実 Node 2 台に分散した状態で 1 台退避中も報告成功。全停止中の NMR 作成・更新成功 0 件。全報告が 120 秒超の同期成功後に自前の Taint・保護各 0 件、節約額の算入 0 台、Score は全台 5。無効化・アンインストールの両方で、連携停止後に運用者が Webhook 設定を削除し、NMR 更新成功後にだけサーバーを撤去。memd を残す無効化では撤去後も報告成功 |
| CA の負の対照 | 持続的な過負荷の条件から `--status-taint` だけを外す。増設 0 台・Pending 継続と `NotTriggerScaleUp` イベントの理由・時刻を記録。満員 Taint との因果を確認できなければ未検証扱いとし、導入を保留 |
| 短時間の圧迫 | 一時的に配置不能にし、圧迫解除後に既存ノードで同じ Pod が待ち上限内に Running。観測窓全体で**増設 0 台**。直後の縮退で増設を相殺しない |
| 縮退の対照 | 保護なしで Deployment の負荷 Pod がある指定ノードが削除され、台数が 1 台以上減ることを確認。同じ条件で保護注釈・PDB 拒否・Karpenter の対象 budget 0 を個別に適用し、対象の自発的縮退は各 0 件 |
| 縮退後の再判定 | A・C・D が 0 枠、A を保護中の 4 台から製品が DaemonSet のみの B を空とみなして B だけを縮退。B の NMR を残し、他 3 台は更新する。一覧更新前でも削除後の初回同期成功時から B の報告が 120 秒を超えた後まで、A の保護は途切れず、満員 Taint は 2 台から 1 台へ減り `capped` は 2 台 |
| 権限 | dry-run の Node PATCH 0 件。保護 SA の対象外 PATCH、Taint 用 SA の保護キー変更、両解除 SA の追加・他者分の削除・他フィールド変更を拒否。フック中も拒否を確認。正当な対象更新と Taint 操作は成功 |
| 期限切れ | 保護 1 件から全停止する場合と、保護 SA の Node PATCH だけが 403 で Lease 更新は続く場合を別々に試す。定期 SA に Lease 権限なしで最終更新から 180 秒未満の解除 0 件、180 秒以降で最初に Node 操作に成功した Job が自前の 2 キーだけを解除 |
| 定期 Job の失敗 | 未対応版で検査失敗・Pod 再起動 0 回・標準エラーを確認。別例で誤ったタグの `ImagePullBackOff` が `DeadlineExceeded` で失敗。各例で通知があり、タグ修正後は旧 Job を手動削除せずに後続 Job が期限切れの自前分を回収 |
| 実行 Node の無応答 | 定期 Job の Pod 終了が遅れ、失敗未確定かつ `Forbid` で後続 0 件の状態を作る。失敗通知がなくても最終成功から 180 秒超で停滞通知が届き、復旧後の成功で解消 |
| 両解除の順序（実 Helm） | Taint と保護を併用し、両方の同時無効化とアンインストールを別々に試す。各試験で両解除フックの描画と Taint の初期残存 1 件以上を確認する。各イベントで `clear-taints` 成功後に `clear-protection` だけを失敗させ、Helm は非ゼロ終了、全 Node の `mem-density.io/memory-full` Taint は 0 件。保護解除の失敗 Job は残り、一時権限は 0 件。逆に Taint 解除失敗時は後続の保護 Job 起動 0 件 |
| Taint 解除の再試行 | 同時無効化で Taint 解除に失敗させ、旧 ClusterRole の `nodes` 規則 0 件を確認。保護と Taint を無効にし `controller.clearTaintsOnUpgrade=true` で再実行すると、両解除 Job が順に成功し、対象 Taint・自前の保護とも残存 0 件 |
| Argo CD（実装時、現時点で未検証） | kind で `post-upgrade` と `PostSync` の対応、重みと同期順、`post-delete` の扱いを記録する。Taint 解除が先に成功し、逆に失敗させると後続の保護 Job 起動 0 件を確認する。削除フックが動かない場合は手動復旧で残存 0 件を確認する |
| 旧保持者の停止 | 保護用 Lease の最終更新直後に旧保持者を解放なしで停止する。解除 Job が 15 秒の有効期間を待ってから取得し、正常な API 応答下で 120 秒の期限内に列挙・解除・再確認を完了 |
| 手動復旧の権限 | 自動同期と Helm 再実行を止め、同名 SA・別名 Job と限定 RBAC を確認。保持した制約の下で Job が対象外の Node 更新・他者分の削除・別フィールドの変更を拒否され、正当な自前分の解除は成功。失敗・成功ともログ保存後に Job・一時 SA・RBAC 各 0 件 |
| GitOps の回収 | 残存 0 件を確認して自動同期を停止し、進行中の処理を終えて解除指定と旧値を外す。Git・values の変更は未適用のまま各回収の間で中断し、同期要求があっても解除 Job 起動 0 件、再開時は残りだけを順に回収。回収後の同期は成功し旧フック・一時権限各 0 件 |
| GitOps の対象変更 | 空の `lookup` では一括変更を検出できないことを記録。無効化・回収完了まで新対象の更新 0 件、その後に新対象だけで有効化し、新報告の枠不足 2 回連続で保護 1 件 |
| 回収と削除の順序 | 無効化後に削除する場合は両制約・Lease の存在下で `post-delete` が成功し、残存 0 件を確認して回収。先に回収した場合は値の再利用時も解除指定を無効化し旧値を明示的に空にして更新。旧解除フック 0 件のリビジョンから削除すると、保護解除用の一時権限・Job の作成各 0 件で成功 |
| 復元 | 保護 1 件から HA 交代後も維持。対象変更・無効化・`helm uninstall` 後に解除対象の自前分と一時 RBAC は各 0 件。フック失敗時にも admission は有効。他者の注釈変更 0 件 |
| 無効化の再実行 | 保護 1 件で未対応版への変更と無効化を同時に行い、`post-upgrade` 検査で失敗。旧 ClusterRole・CronJob・一時 RBAC 各 0 件、両記録・Lease・保護は残る。対照では `--reset-then-reuse-values` でイメージだけ直し、更新成功でも `protection.enabled=true` に戻ることを再現。同じ失敗から毎回 `--set protection.enabled=false` を併記すると解除が再実行され、再列挙失敗時は非ゼロ終了。復旧後は保護無効・自前の注釈と一時 RBAC 各 0 件・他者分の変更 0 件で成功 |
| アンインストールでの解除 | 無効化失敗直後と保護有効時の両方から `helm uninstall` し、`post-delete` の解除 Job 実行を確認。失敗させてリリース記録が消えても、保持した両記録と Lease を使う手動復旧 Job で解除し、自前の注釈・一時権限各 0 件、他者分の変更 0 件。回収途中に Lease だけ残しても制約の再作成 0 件で回収完了 |

増設不能と不要な増設のどちらも導入を止める理由とする。製品の既定設定で短時間の圧迫を吸収できる保証はない。

### 3. 実クラウド

実 VM の増減、課金、性能だけを測る。製品ごとに次の 4 群を比較し、候補表示は操作に使わない。

| 群 | 固定する構成 | 差の読み方 |
|---|---|---|
| ① 縮退無効 | 増設のみ、memd なし | 基準 |
| ② 製品のみ | 縮退有効、memd なし | ②−① が製品による縮退の効果 |
| ③ 製品 + memd | ② に memd を追加、Taint なし | ③−② で memd 単独の差を確認 |
| ④ 製品 + memd + Taint | ③ に満員 Taint を追加 | ④−③ が Taint の追加効果、④−② が連携全体の差 |

| 項目 | 測り方・判定 |
|---|---|
| 統制 | 版・リージョン・VM 型・初期配置と台数・台数上下限・requests・負荷系列を固定。Spot を除外し、保護注釈は全群で無効にする |
| 反復 | 毎回初期状態へ戻し、同じ時間帯の組で 4 群の順序を入れ替えて各群 3 回以上。観測窓は最小課金時間・課金単位・縮退待ち時間より十分長くし、各群同じ長さにする |
| 主指標 | 置き換え・再増設・新旧 VM の重複を含む **Σ（ノード稼働秒 × 固定秒単価）**。各組の差と中央値・範囲を報告し、全反復で差が負の場合だけその比較で削減とする |
| 請求照合 | 明細の反映を待ち、最低課金・端数処理・割引を照合。ディスク・通信費は別掲し、差の説明がつくまで実請求の削減は主張しない |
| 性能 | 全反復で OOMKilled 0 件、p99 と配置待ち時間が合意上限以下。未達なら費用が下がっても導入しない |

Webhook の Pod・PDB が縮退条件を変えないよう、全群共通の固定管理ノードに置く。
③と④で VAP・Webhook と報告条件を揃え、③では Node への書き込みを無効にする。
④では増設・入れ替え後の初回有効報告から分母と Taint 対象に自動反映されたことを記録し、手動登録や計測中断を挟まない。
照合漏れがあった回は連携の検証失敗とし、費用削減の根拠にしない。

④−③ だけでは memd による Taint の遅れを分離できない。この仮説を検証する場合は、同じ観測・判定系で
memd の回収・貸し出しだけを止めた Taint ありの追加対照を用意する。requests 変更や保護の効果も各要因のみ変えて別に測る。

## 参考（2026-12-20 確認）

- Kubernetes [Node Autoscaling](https://kubernetes.io/docs/concepts/cluster-administration/node-autoscaling/)（requests、VPA、Descheduler）、[Taints and Tolerations](https://kubernetes.io/docs/concepts/scheduling-eviction/taint-and-toleration/)
- CA [FAQ 1.35.0](https://github.com/kubernetes/autoscaler/blob/cluster-autoscaler-1.35.0/cluster-autoscaler/FAQ.md)・[master](https://raw.githubusercontent.com/kubernetes/autoscaler/master/cluster-autoscaler/FAQ.md)（Status taints、走査間隔、増設遅延、縮退の既定、PDB、イベント）
- CA 1.35.0 の[雛形選択](https://github.com/kubernetes/autoscaler/blob/cluster-autoscaler-1.35.0/cluster-autoscaler/processors/nodeinfosprovider/mixed_nodeinfos_processor.go#L98-L150)・[Taint 除外](https://github.com/kubernetes/autoscaler/blob/cluster-autoscaler-1.35.0/cluster-autoscaler/utils/taints/taints.go#L442-L468)、1.36.2 の[雛形選択](https://github.com/kubernetes/autoscaler/blob/cluster-autoscaler-1.36.2/cluster-autoscaler/processors/nodeinfosprovider/mixed_nodeinfos_processor.go#L98-L149)・[Taint 除外](https://github.com/kubernetes/autoscaler/blob/cluster-autoscaler-1.36.2/cluster-autoscaler/utils/taints/taints.go#L449-L475)
- CA [1.37.0](https://github.com/kubernetes/autoscaler/blob/cluster-autoscaler-1.37.0/cluster-autoscaler/go.mod#L64) と[確認時の master](https://github.com/kubernetes/autoscaler/blob/88067799c67221b1289ad82a12d2890f23d454bc/cluster-autoscaler/go.mod#L65) は別モジュール `sigs.k8s.io/cluster-autoscaler v0.0.0-k8s.v1.37.1` を参照。同じ[雛形選択](https://github.com/kubernetes-sigs/cluster-autoscaler/blob/v0.0.0-k8s.v1.37.1/pkg/processors/nodeinfosprovider/mixed_nodeinfos_processor.go#L95-L151)・[除外条件](https://github.com/kubernetes-sigs/cluster-autoscaler/blob/v0.0.0-k8s.v1.37.1/pkg/utils/taints/taints.go#L460-L488)と[フラグ定義](https://github.com/kubernetes-sigs/cluster-autoscaler/blob/v0.0.0-k8s.v1.37.1/pkg/config/flags/flags.go#L222-L240)をソースで確認
- [GKE の Status taints](https://docs.cloud.google.com/kubernetes-engine/docs/how-to/cluster-autoscaler)、[AKS の設定一覧](https://learn.microsoft.com/en-us/azure/aks/cluster-autoscaler)・[運用上の注意](https://learn.microsoft.com/en-us/azure/aks/cluster-autoscaler-overview)
- Karpenter [Disruption](https://karpenter.sh/docs/concepts/disruption/)・[NodePools](https://karpenter.sh/docs/concepts/nodepools/)（既定、方針、注釈、例外、Taint）
- Karpenter [Settings](https://karpenter.sh/docs/reference/settings/)（増設時のバッチ処理）
- CA 1.35.0 の [SIGTERM 処理](https://github.com/kubernetes/autoscaler/blob/cluster-autoscaler-1.35.0/cluster-autoscaler/main.go)・[ExitCleanUp](https://github.com/kubernetes/autoscaler/blob/cluster-autoscaler-1.35.0/cluster-autoscaler/core/static_autoscaler.go#L1016-L1030)・[kwok の NodeGroupForNode と Cleanup](https://github.com/kubernetes/autoscaler/blob/cluster-autoscaler-1.35.0/cluster-autoscaler/cloudprovider/kwok/kwok_provider.go)
- kwok の手順：[CA 1.35.0](https://github.com/kubernetes/autoscaler/blob/cluster-autoscaler-1.35.0/cluster-autoscaler/cloudprovider/kwok/README.md)、[CA 1.37 系の移転先](https://github.com/kubernetes-sigs/cluster-autoscaler/blob/v0.0.0-k8s.v1.37.1/pkg/cloudprovider/kwok/README.md)、[Karpenter main](https://github.com/kubernetes-sigs/karpenter/blob/main/kwok/README.md)

## 未決事項

1. 先に試す製品・版・クラウド・対象群、最大台数と試験費用。マネージド CA のフラグ変更可否と Taint キー移行の採否。
2. kwok の起動確認後、両製品の試験を CI に採用するか。判定期限・反復時間・性能上限をいくつにするか。
3. requests を見直す担当、実測・VPA 推奨値の使い方、段階的な引き下げと切り戻しの条件。
4. 観測に留めるか。保護を許す場合は連続回数・待ち時間の余裕・注釈の専有と本番の期限・再付与間隔・緊急解除の担当をどう決めるか。
