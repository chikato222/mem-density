# mem-density Roadmap

本ドキュメントは `v0.1.0` 公開後の開発・実証・発信ロードマップです。  
**基本方針**：実測エビデンスと安全境界（既定 dry-run・フェイルオープン・自動復元）を維持したまま、OSS としての使いやすさ・信頼性実証・実運用対応を段階的に広げます。

---

## Phase 1: `v0.1.1` — 足元メンテ＆グローバル導線（直近）

目的：公開直後の保守コストを下げ、国内外のユーザーが迷わず試してフィードバックできる状態を整える。

- [x] **CI / 依存関係の最新化**
  - Dependabot PR 群（`kube` 5.3.0・`tokio` 1.54.2・`serde` 1.0.230・`serde_json` 1.0.157・GitHub Actions 等）のマージ完了
  - GitHub Actions の Node 24 対応（`checkout` v7・`setup-helm` v5・`docker/*` v4/v7、`Node 20` 非推奨警告解消）
- [x] **リリースビルドの高速化**
  - `release.yml` の `linux/arm64` ビルドを QEMU エミュレーション（約 34 分）からネイティブ ARM ランナー（`ubuntu-24.04-arm`）＋ `docker buildx imagetools create` マニフェスト統合へ移行
- [x] **LP・節約額シミュレーター（`site/`）の英語対応（JA / EN 切替）**
  - `README.en.md` からの `?lang=en` 直接起動・ブラウザ言語自動判定・`JA | EN` トグル＋全 i18n キー検証テストを追加
- [ ] **発信・配布チャネル拡充**
  - 技術記事の公開（日本語：Zenn 等、英語：Dev.to / `r/kubernetes` / Hacker News 等 — 実測データと `--cold-aware` 比較追試の知見を含む）
  - Artifact Hub への Helm Chart 登録（`Chart.yaml` の `artifacthub.io/*` メタデータは付与済み）

---

## Phase 2: `v0.2.0` — マルチノード＆実ワークロード実証（P1）

目的：単一 VM 合成ベンチの枠を超え、複数ノード・実ワークロード・Helm 運用ライフサイクルでの再現性を裏付ける。

- [x] **Helm ライフサイクル＆複数ノード Extender / VAP 自動 E2E CI（3 ノード `kind`・Kubernetes v1.32）**
  - `.github/workflows/e2e-kind.yml` および `tests/e2e/kind-e2e.sh` で `install`（dry-run）→ 3 ノード `NodeMemoryReport` 集計＋`POST /extender/prioritize` スコア（`10 / 2 / 0`）→ `upgrade(applyTaints=true)` 満員 Taint ＆ `kube-scheduler` Pod 抑止 → VAP 自ノード許可（HTTP 200）／他ノード偽装拒否（HTTP 422）→ `upgrade(applyTaints=false)` `post-upgrade` フック → `uninstall` `post-delete` フック＆CRD 保持まで全自動検証済み
- [ ] **複数ノード VM での実 `kube-scheduler` Extender 実配置ベンチ**
  - 実クラウド VM 2〜3 台クラスタで `kube-scheduler` へ Extender を接続し、実 Pod 配置偏り回避とレイテンシを実測してレポートを公開
- [ ] **実ワークロードでの再ベンチマーク**
  - 合成負荷（`sandbox` / `sandbox-hot`）に加え、AI エージェント Sandbox や Python / Node Web アプリ等の実ワークロードで冷メモリ比率・密度向上幅・p99 レイテンシ・OOM 0 を評価

---

## Phase 3: `v0.3.0` — 本番 HA ＆自動コスト削減

目的：可視化と過密保護の先の「高可用運用」および「実クラウド課金の自動削減」へ繋げる。

- [x] **`density-controller` の Leader Election（HA 化）**
  - Kubernetes `coordination.k8s.io/v1` `Lease` による Leader Election（`--leader-elect`・`memdensity_controller_is_leader`・SIGTERM 即時 Lease 解放・Namespace 限定最小権限 RBAC）を実装し、`replicas >= 2` でのフェイルオーバーを 3 ノード `kind` E2E で自動検証済み
- [ ] **Cluster Autoscaler / Karpenter 連携設計（ADR 策定＆検証）**
  - 節約ノード換算の「可視化」から、安全なノード集約・縮退（デフラグ／ドレイン連携）による実課金削減への接続方式を設計・実装
- [ ] **コミュニティフィードバック反映**
  - Issue / PR から挙がった対応ディストリビューション・メトリクス・Helm カスタマイズ要望の取り込み

---

## フィードバック・提案

ロードマップへの要望や優先度の提案は [GitHub Issues](https://github.com/chikato222/mem-density/issues) からお気軽に投稿してください。
