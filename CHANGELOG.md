# Changelog

All notable changes to `mem-density` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- OSS 公開準備ファイル（`SECURITY.md`・`CONTRIBUTING.md`・`CHANGELOG.md`・`.github/dependabot.yml`・Issue/PR テンプレート・`docs/RELEASE-CHECKLIST.md`）
- `site/index.html` の OGP / Twitter Card メタタグ・canonical URL・インライン SVG ファビコン
- `agent/Cargo.toml` ワークスペース共通パッケージメタデータ（`repository`・`homepage`）

### Fixed

- リポジトリに誤って追跡されていた `lab/sprint3/__pycache__/*.pyc` を除外し、`.gitignore` を補強

## [0.1.0] - Unreleased (Initial Public Preview)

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
- **配布・セキュリティ・監視・CI/CD**:
  - 本番導入用 Helm Chart（`charts/mem-density`）：既定 dry-run（`controller.applyTaints=false`）、`post-delete` / `post-upgrade` Taint 解除フック、Kubernetes v1.32+ 向け自ノード限定 `ValidatingAdmissionPolicy`、`NetworkPolicy`、`ServiceMonitor`、`PrometheusRule`
  - Prometheus ルール単体テスト（`promtool test rules`）および Grafana ダッシュボード定義
  - マルチアーキ（`linux/amd64`・`linux/arm64`）Docker ビルドおよび GHCR OCI（イメージ＆Helm Chart）リリースワークフロー
  - 静的ランディングページ＆ブラウザ完結型節約額シミュレーター（`site/`、Rust `report` クレートとの 1:1 パリティテスト・GitHub Pages ワークフロー付き）
  - 設計判断記録（ADR 0001〜0017）およびクラウド VM ベンチマーク完了レポート（段階 1〜3）
