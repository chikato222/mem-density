# mem-density

**Languages**: 日本語 | [English](README.en.md)

[![CI](https://github.com/chikato222/mem-density/actions/workflows/ci.yml/badge.svg)](https://github.com/chikato222/mem-density/actions/workflows/ci.yml)
[![E2E (3-Node kind)](https://github.com/chikato222/mem-density/actions/workflows/e2e-kind.yml/badge.svg)](https://github.com/chikato222/mem-density/actions/workflows/e2e-kind.yml)
[![License: Apache-2.0](https://img.shields.io/badge/License-Apache--2.0-blue.svg)](LICENSE)

Kubernetes ノードのメモリ密度を高め、同じハードウェア上でより多くの Pod を安全に動かすための Rust 製ノードエージェント（`memd`）＆クラスタコントローラー（`density-controller`）です。

> **現在のステータス（`v0.1.0` Preview / Experimental）**: 単一ノード k3s VM（Hetzner CX23）でのベンチマーク・Taint E2E・VAP 検証、および本番導入用 Helm Chart・CI・内蔵 Web UI・シミュレーターの整備が完了しています。実運用へ投入する前に下記の「現在の制限事項・既知の前提」もご確認ください。

標準の Kubernetes `NodeSwap`（`LimitedSwap`）だけでは難しかった **「どの Pod のどのメモリを、いつ・どこまで安全に swap へ貸し出すか」** と **「満員ノードへの新規配置抑止・ノード別空き枠スコア・月額節約額の可視化」** を組み合わせて提供します。

## 主な特徴と実測成果

- **Pod 密度 +15%（OOM 0・p99 維持）**：クラウド VM（RAM 4GB / swap 4GB / k3s `LimitedSwap`）の均一ベンチ（96Mi）で最大収容数を **26 → 30 Pod** に拡大（[段階2 レポート](docs/stage2-report.md)）。
- **クラスタ節約額の可視化**：実測 `0.128〜0.139` 台分の節約（`1 - 26/30 ≈ 0.133` と一致）をダッシュボードおよび `/metrics` で出力（[段階3 レポート](docs/stage3-report.md)）。
- **満員ノード保護（Taint 制御）**：空き枠 `0`（または `PSI full >= 5%`）で `mem-density.io/memory-full:NoSchedule` を自動付与し、超過投入を `Pending` で止めて既存 Pod（`p99=30.50ms`、OOM 0）を保護（[ADR-0016](docs/adr/0016-scheduler-feedback.md)）。
- **空き枠スコア（Scheduler Extender）**：`POST /extender/prioritize` で `0〜10` スコアを返し、より余力のあるノードへ優先配置（`ignorable: true` フェイルオープン設計、[ADR-0017](docs/adr/0017-scheduler-extender-score.md)）。

## 前提条件

- **Linux cgroup v2**（`memory.reclaim` およびコンテナ別 `memory.swap.max` が利用可能なカーネル）
- **Kubernetes NodeSwap（`LimitedSwap`）** を有効化した kubelet + 有効な swap デバイス / ファイル
- **`Helm v3+` / `kubectl`**
- **Kubernetes v1.32+（任意）**：`ValidatingAdmissionPolicy`（自ノード限定書き込み制限）を有効化する場合に必要

---

## クイックスタート（Helm で 5 分導入）

### 1. まずは Taint なし（controller dry-run）で導入する

既定インストールでは **`density-controller` によるノード Taint 付与のみ無効（dry-run）** となり、節約額と空き枠・満員判定の観測だけを動かします。  
なお、**`memd`（DaemonSet）自体は既定で全ノードの `memory.reclaim` と `--lend-swap`（ADR-0011 準拠の安全側 `swapReserve=0.2`＝20% 予備）を実際に実行** します。

```bash
# 公開 OCI チャートからインストール（リリース後）
helm install mem-density oci://ghcr.io/chikato222/charts/mem-density \
  --version 0.1.0 \
  --namespace mem-density --create-namespace \
  --set controller.nodePriceMonth=6 \
  --set controller.currency=EUR

# または、このリポジトリのローカルチャートから直接インストール
helm install mem-density ./charts/mem-density \
  --namespace mem-density --create-namespace \
  --set controller.nodePriceMonth=6 \
  --set controller.currency=EUR
```

- 段階 3 VM と同等の高密度設定（5% 予備）を試す場合は `--set memd.swapReserve=0.05` を指定してください（まず実測で余裕を確認してから下げることを推奨します）。
- swap 貸し出しを行わず回収のみにしたい場合は `--set memd.lendSwap=false` を指定してください。
- 非公開（Private）リポジトリから初回リリースした場合、GHCR の 3 パッケージ（`mem-density-memd` / `mem-density-controller` / `charts/mem-density`）は既定で **Private** になります。認証なしで公開 OCI インストールを許可するには、リリース担当者が GitHub Packages 設定で 3 パッケージを 1 回だけ **Public** へ切り替えてください。
- Private パッケージのまま取得する場合は、事前に `helm registry login ghcr.io` を実行し、さらにイメージ取得用の `imagePullSecret` を作成して `--set 'global.imagePullSecrets[0].name=ghcr-pull-secret'` を指定してください。

### 2. 節約額・空き枠・レポートを確認

```bash
# 各ノードの観測レポートを確認
kubectl get nmr

# コントローラーのダッシュボード / JSON API を手元へ転送
kubectl -n mem-density port-forward svc/mem-density-controller 8080:8080
curl -s http://localhost:8080/summary
```

ブラウザで `http://localhost:8080/` を開くと、内蔵 Web ダッシュボード（フィルタ・検索・単価試算・自動更新付き）でノード別の節約台数・空き枠（`slots`）・PSI・Extender スコアを確認できます。`/api/state` で同等の JSON スナップショットも取得でき、ローカルのレポート JSON から単一ファイル HTML を出力することも可能です：

```bash
cd agent && cargo run -p density-controller -- simulate ../lab/stage3/bench-model-reports.json --html > dashboard.html
```

> 導入前にブラウザだけで削減ノード数・月額節約額や手元の `kubectl get nmr -o json` を試算したい場合は、[節約額シミュレーター（GitHub Pages）](https://chikato222.github.io/mem-density/) またはローカルの [site/index.html](site/index.html)（外部送信なしの静的 Web アプリ）を開いて確認できます。

### 3. 本番・制御オプションの有効化

controller の dry-run 判定（空き枠・満員表示）がクラスタの実態と合っていることを確認したら、必要に応じて Taint 制御やセキュリティ・監視機能を有効化します（インストール元に合わせて OCI チャートまたは `./charts/mem-density` を指定してください）。

```bash
# 公開 OCI チャートで導入した場合の例（ローカルチャートの場合は第2引数を ./charts/mem-density に変更）
helm upgrade mem-density oci://ghcr.io/chikato222/charts/mem-density \
  --version 0.1.0 \
  --namespace mem-density \
  --reuse-values \
  --set controller.applyTaints=true \
  --set vap.enabled=true \
  --set monitoring.serviceMonitor.enabled=true \
  --set monitoring.prometheusRule.enabled=true \
  --set networkPolicy.enabled=true
```

- `controller.applyTaints=true` で満員ノードへの `mem-density.io/memory-full:NoSchedule` Taint 付与・解除と `nodes` RBAC を有効にします。公開版 `0.1.0` では controller を 1 レプリカで運用してください。
  - Taint 付与を後からオフへ戻す（`helm upgrade --set controller.applyTaints=false`）と、`post-upgrade` フックが残存 Taint を自動解除します。GitOps（ArgoCD / Flux 等で Helm `lookup` が無効）の場合は `--set controller.clearTaintsOnUpgrade=true` を一時指定するか、手動で `kubectl taint nodes --all mem-density.io/memory-full:NoSchedule-` を実行してください。なお `helm rollback` で戻した場合は `post-upgrade` フックが動かないため、rollback 後に手動で `kubectl taint nodes --all mem-density.io/memory-full:NoSchedule-` を実行してください。
- `vap.enabled=true`：Kubernetes v1.32+ の SA トークン `node-name` クレームを用い、`memd` が自ノード以外の `NodeMemoryReport` を更新できないよう強制（v1.32 未満では有効にしないでください）。
- `networkPolicy.enabled=true`：ポート `8080` への Ingress を許可元（Prometheus 名前空間等、k3s の場合は `networkPolicy.controlPlaneCidrs`）に制限。
- **CRD に関する注意**：Helm の仕様上 `charts/mem-density/crds/` は `helm upgrade` で自動更新されません。CRD が更新された版へ上げる際は事前に `kubectl apply -f deploy/crd-nodememoryreport.json` を実行してください。
- **Scheduler Extender 連携（任意）**：[deploy/scheduler-extender-config.yaml](deploy/scheduler-extender-config.yaml) と [ADR-0017](docs/adr/0017-scheduler-extender-score.md) を参照し、Service ClusterIP を指定してください。
- **監視アセット単体**：Prometheus Operator 向けに [grafana-dashboard.json](deploy/monitoring/grafana-dashboard.json) と [prometheus-rules.yaml](deploy/monitoring/prometheus-rules.yaml) を同梱しています。

#### 開発版でリーダー選出を試す場合

ローカルチャートの既定イメージ `0.1.0` はリーダー選出に対応していません。このソースからビルドした controller を `controller.image.repository` と `controller.image.tag` で指定してください。選出を有効にすると、Pod はイメージの ENTRYPOINT を使わず、`/bin/sh` から PATH 上の `density-controller --help` を実行します。コマンドが失敗するか `[--leader-elect]` が見つからない場合、Helm の描画は成功しても Pod は起動に失敗し、Taint を更新しません。

既存の構成では、イメージの変更と増台を同時に行うと旧版の Pod が増えるおそれがあります。起動チェックは新しい Pod にだけ適用されます。

1. 旧版で Taint 制御中、または非対応の `0.1.0` イメージで選出を有効にしている場合は、`controller.replicas=1`、`controller.applyTaints=false`、`controller.leaderElection.enabled=false` を同時に指定します。旧 Pod の終了と Taint の解除を確認してください。この間は満員ノードへの配置抑止が解除されます。
2. Helm 3.14 以降でローカルチャートへ更新します。`helm upgrade` で `--reset-then-reuse-values --wait` を使い、対応イメージ、`controller.replicas=1`、`controller.leaderElection.enabled=true` を指定します。上の同一バージョン用の `--reuse-values` では、旧版にない Lease 設定の既定値が引き継がれません。
3. 新 Pod が Lease を取得したことを確認し、必要なら 1 台のまま Taint 制御を再開します。更新の完了を待ち、最後に `controller.replicas=2` だけを変更します。

### 4. 安全なアンインストール

```bash
helm uninstall mem-density --namespace mem-density
```

- `controller.applyTaints=true`（かつ既定の `controller.clearTaintsOnUninstall=true`）で導入していた場合、`post-delete` フック Job がコントローラー停止後に全ノードの `mem-density.io/memory-full` Taint を自動解除してから終了します。
- 各ノードの `memd` は終了シグナルを受けると貸出中だった `memory.swap.max` を元の値（`LimitedSwap` 値）へ自動復元します。
- CRD（`nodememoryreports.mem-density.io`）は安全のため `helm uninstall` では削除されません。不要になった場合は手動で `kubectl delete crd nodememoryreports.mem-density.io` を実行してください。

---

## 安全設計の原則

- **段階的導入（controller dry-run 既定＋保守的 swapReserve）**：Taint 制御と RBAC `nodes` 権限は `--set controller.applyTaints=true` を明示しない限り無効です。`memd` の swap 貸し出し予備も ADR-0011 既定の安全側 `0.2`（20%）で開始し、停止時は全コンテナの上限を元へ戻します。
- **フェイルセーフと自動復旧**：`memd` 停止時や報告が 120 秒以上途絶えたノードは `stale` 扱いとなり Taint が外れ、通常の Kubernetes 挙動へ戻ります。Scheduler Extender も `ignorable: true`・2 秒タイムアウトでスケジュール停止を防ぎます。
- **最小権限とコンテナ隔離**：`density-controller` は非 root（UID `65534`）・読み取り専用ルート FS・Capability 全削除・同時接続上限付きで動作し、フック用一時 RBAC も成功・失敗を問わず削除されます。

## 現在の制限事項・既知の前提（v0.1.0）

- **実測検証の範囲**：ここまでの実機 E2E 検証は主に単一ノード k3s VM（Hetzner CX23: RAM 4GB / swap 4GB / `LimitedSwap`）と合成ベンチマーク（均一・混合負荷）で実施しています。複数ノードでの Scheduler Extender 実配置 E2E・Helm Chart の実クラスタ E2E・実ワークロード（AI エージェント実体等）での再評価は後続（P1）課題です。
- **HA 構成**は開発版の機能です。公開済みの OCI チャートと controller イメージ `0.1.0` はリーダー選出に対応していません。
- **`memd` の特権要件**：`/host/cgroup` の `memory.reclaim` / `memory.swap.max` を操作するため `privileged: true` が必要です。Kubernetes v1.32+ 環境では `--set vap.enabled=true` で自ノード以外の `NodeMemoryReport` 書き込みを拒否することを推奨します。
- **Kubernetes / カーネル前提**：Linux cgroup v2 および kubelet `NodeSwap`（`LimitedSwap`）と有効な swap が必須です。

## ロードマップ

0. VM 上の k3s 検証環境とベンチマーク ← 完了（NoSwap 14 Pod / LimitedSwap 17 Pod、[結果](lab/sprint4/results-2026-12-04.md)）
1. ノードエージェント MVP（cgroup v2 操作のみ） ← 完了（メモリ 8〜13% 減・26 Pod、[完了レポート](docs/stage1-report.md)）
2. 学習型ポリシー & swap 貸し出し ← 完了（96Mi 最大 Pod 数 `26 → 30` +15%、[段階2 レポート](docs/stage2-report.md)）
3. クラスタコントローラー・節約額・Taint・Extender Score ← 完了（[段階3 レポート](docs/stage3-report.md)、[ADR-0015](docs/adr/0015-cluster-controller.md)、[ADR-0016](docs/adr/0016-scheduler-feedback.md)、[ADR-0017](docs/adr/0017-scheduler-extender-score.md)）
4. ローンチ基盤（P0：CI / GHCR マルチアーキ公開 / Helm Chart / NetworkPolicy / Quickstart）＆Web ダッシュボード・シミュレーター（案 A・案 B） ← 完了（`v0.1.0` 公開済み）
5. `v0.1.1`〜`v0.3.0`（CI 高速化・LP 英語化・マルチノード Extender 実測・実ワークロード検証・Leader Election・Autoscaler 連携） ← 詳細は [docs/ROADMAP.md](docs/ROADMAP.md)

## フォルダ構成

- `charts/mem-density/` … 本番導入用 Helm Chart（[values.yaml](charts/mem-density/values.yaml)）
- `agent/` … Rust ワークスペース（`memd`・`density-controller`・`cgroupfs`・`policy`・`report`、マルチステージ [Dockerfile](agent/Dockerfile)）
- `site/` … 製品ランディングページ＆節約額シミュレーター（[index.html](site/index.html)・Rust 1:1 パリティ検証 [engine.test.js](site/engine.test.js)、GitHub Pages 対応）
- `deploy/` … 生 YAML / CRD / VAP / NetworkPolicy / Extender 設定 / Grafana・Prometheus 定義
- `docs/` … [実装計画 (PLAN)](docs/PLAN.md)・完了レポート・設計判断の記録（ADR 0001〜0017）
- `lab/` … クラウド VM 構築（`lab/cloud/`）と各スプリントの実験手順・実測結果
- `.harness/check.sh` … clippy・単体テスト・simulate・Helm・秘密情報スキャンを一括検証するローカルハーネス

## 開発・テスト・コントリビュート

```bash
./.harness/check.sh
```

- コントリビュート手順：[CONTRIBUTING.md](CONTRIBUTING.md)
- セキュリティポリシー・脆弱性報告：[SECURITY.md](SECURITY.md)
- 変更履歴：[CHANGELOG.md](CHANGELOG.md)
- 公開・リリース手順書：[docs/RELEASE-CHECKLIST.md](docs/RELEASE-CHECKLIST.md)

## ライセンス

[Apache License 2.0](LICENSE)
