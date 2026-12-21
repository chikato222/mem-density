# Changelog

All notable changes to `mem-density` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Fixed

- `density-controller` の Leader Election が、Lease API の遅延・無応答時に旧リーダーのまま Taint を書き続け得る問題を修正。取得・更新の試行に期限を課し、成功時刻を試行開始で数え、最後に成功した試行の開始から有効期間の 2/3 で降格する（失敗後は周期の半分で再試行し、すぐ返る失敗が 1 回なら降格しない。無応答は除く）。終了時は、中断した試行の書き込みが反映済みでも Lease を解放する。ただし降格から有効期間の 1/3 が過ぎるまでは解放せず、期限切れで引き継ぐ。
- `density-controller` が終了時に Lease の有効期間を 0 秒にして Kubernetes API に拒否される問題を修正。保持者を空にし、次の取得試行で引き継げるようにした。kind E2E でも明示解放と期限切れを区別する。
- Helm でリーダー選出を有効にした場合、旧版（`0.1.0`）など `--leader-elect` 対応を確認できない controller の起動を止め、複数 Pod による Taint 更新を防止。

### Added

- `density-controller` の **Leader Election（`coordination.k8s.io/v1` Lease）による HA 構成対応**（`--leader-elect`・SIGTERM 即時解放・`memdensity_controller_is_leader`・Helm `controller.leaderElection.enabled`＆Namespace 限定 RBAC・3 ノード `kind` E2E でのライブフェイルオーバー検証）
- 3 ノード `kind` クラスタ（Kubernetes v1.32.2）での **Helm ライフサイクル・複数ノード Scheduler Extender・Taint 抑止・VAP 自ノード制限・`post-upgrade`/`post-delete` フック自動 E2E CI**（`.github/workflows/e2e-kind.yml`・`tests/e2e/kind-e2e.sh`）
- `site/` ランディングページ＆節約額シミュレーターの **JA / EN バイリンガル対応**（`?lang=en` / ブラウザ言語自動判定 / `JA | EN` 切替・全 i18n キー整合＆`innerHTML` 禁止テスト追加）
- `charts/mem-density/Chart.yaml` への Artifact Hub メタデータ（`artifacthub.io/*`）追加
- `docs/ROADMAP.md`（`v0.1.1`〜`v0.3.0` 開発ロードマップ）追加

### Changed

- `.github/workflows/release.yml` を QEMU エミュレーションから **ネイティブ `ubuntu-24.04` + `ubuntu-24.04-arm` 並列ビルド＆OCI マニフェスト統合** へ高速化
- GitHub Actions（`actions/checkout` v7・`azure/setup-helm` v5・`docker/*` v4/v7）を Node 24 対応版へ更新し、Rust 依存クレート（`kube` 5.3.0・`tokio` 1.54.2・`serde` 1.0.230・`serde_json` 1.0.157）を更新

## [0.1.0] - 2026-12-17

### Added

- **ノードエージェント (`memd`)**:
  - Linux cgroup v2（`memory.reclaim`・`memory.swap.max`・PSI 監視）に基づく Pod 単位のメモリ退避と余剰 swap 貸し出し（`--lend-swap`、既定安全側 `--swap-reserve 0.2`）
  - SIGTERM / SIGINT 時の `memory.swap.max` 自動復元（`memd restore` 対応）
  - Kubernetes CRD `NodeMemoryReport`（`mem-density.io/v1alpha1`）への定期報告（`--report`）
- **クラスタコントローラー (`density-controller`)**:
  - クラスタ全体の節約ノード換算・月額節約額・ノード別空き枠（`slots`）算出および `simulate` CLI（テキスト / `--html`）
  - 満員ノード保護のための自動 Taint 制御（`--apply-taints`、`mem-density.io/memory-full:NoSchedule`、ヒステリシス・最大満員比率ガード・`stale` 自動解除・`clear-taints` サブコマンド）
  - `kube-scheduler` Extender `POST /extender/prioritize`（0〜10 スコア、`ignorable: true` フェイルオープン設計）
  - 内蔵読み取り専用 Web ダッシュボード（`/`）および JSON スナップショット API（`/api/state`・`/summary`・`/admit`・`/metrics`・`/healthz`）
- **配布・セキュリティ・監視・CI/CD・ドキュメント**:
  - 本番導入用 Helm Chart（`charts/mem-density`）：既定 dry-run（`controller.applyTaints=false`）、`post-delete` / `post-upgrade` Taint 解除フック、Kubernetes v1.32+ 向け自ノード限定 `ValidatingAdmissionPolicy`、`NetworkPolicy`、`ServiceMonitor`、`PrometheusRule`
  - Prometheus ルール単体テスト（`promtool test rules`）および Grafana ダッシュボード定義
  - マルチアーキ（`linux/amd64`・`linux/arm64`）Docker ビルドおよび GHCR OCI（イメージ＆Helm Chart）リリースワークフロー
  - 静的ランディングページ＆ブラウザ完結型節約額シミュレーター（`site/`、Rust `report` クレートとの 1:1 パリティテスト・GitHub Pages ワークフロー付き）
  - 日英 README（`README.md` / `README.en.md`）・`SECURITY.md`・`CONTRIBUTING.md`・`CHANGELOG.md`・Dependabot・Issue/PR テンプレート・設計判断記録（ADR 0001〜0017）・クラウド VM ベンチマーク完了レポート（段階 1〜3）
