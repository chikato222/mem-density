# PLAN: mem-density ローンチ基盤（P0：配布・CI・安全性整備）

- **対象リポジトリ**: `mem-density`
- **ブランチ**: `feat/launch-p0-packaging`
- **技術スタック**: `Rust / Kubernetes / Helm / GitHub Actions / Prometheus`
- **作成日**: `2026-12-17`
- **ステータス**: `Done`

---

## 1. ゴール（Goal）

段階 0〜3 で検証済みの `memd` および `density-controller` を、外部ユーザー・実クラスタへ安全に配布し 5 分で試用できる **P0 ローンチ基盤** を整える。

- [x] `Apache-2.0` ライセンス全文（[LICENSE](../LICENSE)）・ポート 8080 制限 `NetworkPolicy`・`PrometheusRule` の `promtool test rules` 単体テストが揃っていること
- [x] 本番導入用 Helm Chart（[charts/mem-density](../charts/mem-density/Chart.yaml)）が `helm lint`・テンプレート境界チェックを通過し、既定が安全側（Taint dry-run、`memd.swapReserve=0.2`）であること
- [x] `--set controller.applyTaints=true` からの削除（`post-delete`）および無効化アップグレード（`post-upgrade`）の双方で満員 Taint 残存を防ぐ導線と失敗時 RBAC 自動削除があること
- [x] GitHub Actions（[ci.yml](../.github/workflows/ci.yml)・[release.yml](../.github/workflows/release.yml)）の全 Action が commit SHA で固定され、マルチアーキ GHCR 公開・Helm OCI push・既存版上書き拒否を備えていること
- [x] `./.harness/check.sh`（7 項目）および `cargo build --release --locked` がすべて PASS し、Opus 5.5 の `APPROVE` を得ること

---

## 2. スコープ外（Out of Scope）

今回のブランチでは **意図的に扱わないこと**（後続 P1 / ローンチフェーズへ分離）：

- 実クラスタ（kind / k3s / クラウド VM）への `helm install` / `upgrade` / `uninstall` および 2 ノード Scheduler Extender E2E 検証（P1 として本ブランチ完了後に実施）
- 実ワークロード（AI エージェント実体等）での再評価（P1）
- `density-controller` の本格 Web UI 刷新、無料シミュレーター Web アプリ公開、マルチクラスタ SaaS 構築
- GitHub リポジトリの `PRIVATE` → `PUBLIC` 切替および正式タグ `v0.1.0` の発行

---

## 3. 設計方針・前提（Design Notes）

- **採用方針**:
  1. **安全な既定値と「dry-run」の正確な定義（[ADR-0011](adr/0011-swap-lending.md)・[ADR-0016](adr/0016-scheduler-feedback.md) 準拠）**：
     - Helm Chart の既定 `memd.swapReserve` は ADR-0011 §予備の割合 と `memd` 本体の既定に合わせて安全側の **`0.2`（20%）** とする（段階 3 VM 実測済みの `0.05` は測定済み高密度ノード向けのオプトイン設定として案内）。
     - 「dry-run」は **`density-controller` の Node Taint 書き込み（`controller.applyTaints=false`）のみ** を指し、`memd` 自体は既定で `memory.reclaim` および `--lend-swap`（SIGTERM で元の `memory.swap.max` へ復元）を実動作させることを README・NOTES・`values.yaml` に明記する。
  2. **アンインストール・無効化アップグレード時の安全な Taint 後片付け**：
     - `helm uninstall` 時は `post-delete` hook（Deployment 終了後のため controller との競合なし）で `density-controller clear-taints` を実行する。
     - `helm upgrade` で `controller.applyTaints=false` または `controller.enabled=false` へ変更した際も Taint が取り残されないよう、`lookup` で旧 `ClusterRole` の `nodes` 権限を自動検知（または GitOps 環境向けに `controller.clearTaintsOnUpgrade=true` を明示指定）し、`post-upgrade` hook で `clear-taints` を実行する。併せて `kubectl taint nodes --all mem-density.io/memory-full:NoSchedule-` の手動手順も明記する。
     - Hook の一時 RBAC（SA・ClusterRole・ClusterRoleBinding）には `before-hook-creation,hook-succeeded,hook-failed` を設定し、Job 失敗時でも `nodes: patch` 権限をクラスタへ残さない（Job 本体はログ確認のため `hook-failed` を外す）。
     - Leader election 未実装のため、`controller.applyTaints=true` かつ `controller.replicas > 1` は Helm `fail` で拒否する。
  3. **不変・安全なリリース自動化**：
     - `workflow_dispatch` からの `push_artifacts=true` は `refs/heads/main` かつプレリリース semver（`-rc.N` 等）のみに制限し、正式版は `v*` タグプッシュ限定とする。
     - Push 前に `docker buildx imagetools inspect` および `helm show chart oci://...` で既存タグ・版の有無を検査し、既存成果物の上書きを拒否する。
     - ワークフロー内の全サードパーティ GitHub Actions は commit SHA でピン留めし、入力値はすべて `env:` 経由で受け取る。PyYAML は PEP 668 を踏まないよう `python3-yaml`（apt）で確保する。
- **制約・前提**:
  - Kubernetes `LimitedSwap` 対応環境および cgroup v2 カーネルが必要。`ValidatingAdmissionPolicy`（`vap.enabled=true`）は Kubernetes v1.32+ が必要。
  - `crds/` 以下の CRD は Helm の仕様上 `helm upgrade` では自動更新されないため、手動適用手順を案内し、`ci.yml` と `release.yml` の双方で `deploy/crd-nodememoryreport.json` との意味的一致を検証する。

---

## 4. 変更ファイル一覧（Planned File Changes）

| ファイルパス | 種別 | 変更内容の要約 |
| --- | --- | --- |
| `docs/PLAN.md` | 新規 | 本設計計画書（`PLAN_TEMPLATE.md` 準拠・Review Log 含む） |
| `LICENSE` | 新規 | `Apache-2.0` 全文（`Cargo.toml` 宣言との整合） |
| `deploy/networkpolicy.yaml` | 新規 | `density-controller:8080` Ingress 制限用 NetworkPolicy 例 |
| `deploy/monitoring/prometheus-rules.test.yaml` | 新規 | 全 4 アラート対象の `promtool test rules` 単体テスト |
| `deploy/monitoring/check-promrules.sh` | 新規 | `PrometheusRule` 抽出・`promtool check/test` 実行スクリプト |
| `charts/mem-density/` | 新規 | 本番用 Helm Chart（CRD・既定 dry-run・`post-delete`/`post-upgrade` Taint 解除・動的 VAP・監視・NetworkPolicy） |
| `agent/Dockerfile` | 変更 | GHCR 連携向け OCI ラベル付与 |
| `.github/workflows/ci.yml` | 新規 | SHA 固定の Rust ハーネス・Helm/CRD 一致・Docker promtool・Docker ビルド検証 |
| `.github/workflows/release.yml` | 新規 | 事前検証・main/prerelease/既存タグ上書きガード付きマルチアーキ GHCR & Helm OCI リリース |
| `.harness/check.sh` | 変更 | `[6/7]` Helm lint/権限/ガード検証を追加 |
| `README.md` | 変更 | 5 分導入 Helm クイックスタート・安全設計原則・アンインストール／アップグレード注意点の整備 |

---

## 5. マイルストーン（Milestones）

### M1: 法務・NetworkPolicy・PromQL 単体テスト
- **想定コミット**: `chore(M1): add Apache-2.0 LICENSE, NetworkPolicy, and PromQL rule tests`
- **完了条件**:
  - [x] `LICENSE`・`deploy/networkpolicy.yaml`・`prometheus-rules.test.yaml`・`check-promrules.sh` が作成されていること
  - [x] `./.harness/check.sh` と `USE_DOCKER_PROMTOOL=1 ./deploy/monitoring/check-promrules.sh` が PASS すること（Opus 5.5 レビュー環境で検証済み）

### M2: 本番用 Helm Chart
- **想定コミット**: `feat(M2): add production-ready mem-density Helm chart`
- **完了条件**:
  - [x] `helm lint`・テンプレート境界検証が通過すること
  - [x] レビュー指摘修正：`swapReserve: 0.2` 復帰、`post-upgrade` clear-taints hook、RBAC `hook-failed`、`replicas <= 1` ガード、`NetworkPolicy` 整形、`NOTES.txt` 正確化

### M3: GitHub Actions CI & GHCR/OCI リリースワークフロー
- **想定コミット**: `ci(M3): add GitHub Actions CI, GHCR multi-arch image & Helm OCI release workflows`
- **完了条件**:
  - [x] Dockerfile OCI ラベルと `ci.yml` / `release.yml` が構成されていること
  - [x] レビュー指摘修正：全 Action の commit SHA 固定、`python3-yaml`（apt）化、`release.yml` への上書き拒否・main/prerelease 制限・CRD 一致検証追加、`check-promrules.sh` の `WORK_DIR`・`yq eval-all` 修正

### M4: 検証ハーネス拡張と Quickstart README 刷新
- **想定コミット**: `docs(M4): refresh README for launch quickstart and expand verification harness`
- **完了条件**:
  - [x] `.harness/check.sh` に Helm 検証が統合され全項目 PASS すること
  - [x] レビュー指摘修正：README の dry-run 範囲明確化、`swapReserve=0.2` 記載、OCI/ローカル別 upgrade 手順・CRD 手動更新・`applyTaints=false` 切替時注意の反映、`.harness/check.sh` での新ガード検証

### M5: レビュー指摘修正＆最終確認
- **想定コミット**: `fix(P0-review): address Opus 5.5 Major 1-3 and security/usability Minors`
- **完了条件**:
  - [x] 全 Major・セキュリティ/正確性 Minor が解消されていること
  - [x] `./.harness/check.sh`（7 項目）および `cargo build --release --locked` が PASS すること
  - [x] Opus 5.5 の再レビューで `APPROVE` を得ること

---

## 6. 検証計画（Verification）

- **自動検証（決定論的）**:
  - `./.harness/check.sh`（`clippy -D warnings`・83 単体テスト・`simulate`・JSON・`shellcheck`・`helm lint`/テンプレート境界チェック・秘密情報スキャン）
  - `cd agent && cargo build --release --locked --bin memd --bin density-controller`
  - CI（GitHub Actions）：`USE_DOCKER_PROMTOOL=1 ./deploy/monitoring/check-promrules.sh`（単体ルール＋Helm 描画ルール）、PyYAML による Helm 描画構文＆CRD 一致検証、Docker Buildx ビルド
- **手動確認 / P1 実クラスタ E2E（本 PR マージ後または事前 VM 検証で実施）**:
  - kind または k3s にて `install` → `applyTaints=true` → `upgrade (applyTaints=false)` → `uninstall` の一気通貫動作と `clear-taints` hook 発火確認
  - 2 ノード以上での Scheduler Extender（`Prioritize`）実配置・マルチアーキ GHCR push 確認

---

## 7. リスクと対策（Risks & Mitigations）

| リスク | 影響度 | 予防策・切り戻し手順 |
| --- | --- | --- |
| 未測定ノードでの過度な swap 貸し出し | 高 | Helm 既定を保守的な `memd.swapReserve=0.2` とし、`applyTaints=false` で開始。`--set memd.lendSwap=false` または `helm uninstall`（SIGTERM で元上限へ自動復元） |
| Taint 無効化・削除時の `memory-full` Taint 残存 | 高 | `post-delete` および `post-upgrade` `clear-taints` hook を用意し、GitOps 用 `clearTaintsOnUpgrade` フラグと手動 `kubectl taint` コマンドを案内 |
| 任意ブランチや誤操作によるリリース済み OCI 上書き | 高 | `workflow_dispatch` push を `main` + プレリリース版に限定し、`imagetools inspect` / `helm show chart` で既存版の上書きを拒否 |
| サードパーティ Action タグ改ざん（サプライチェーン） | 中 | 全 Action を commit SHA で固定 |
| Helm hook 失敗時の `nodes: patch` 権限残存 | 中 | 一時 SA/ClusterRole/ClusterRoleBinding に `hook-failed` を付与し失敗時も即削除 |

---

## 8. レビュー履歴（Review Log）

| 日時 | 対象 | 判定 | 主な指摘・対応メモ |
| --- | --- | --- | --- |
| 2026-12-17 | M1〜M4 (`feat/launch-p0-packaging`) | `CHANGES_REQUESTED` | 自動検証（`./.harness/check.sh`・CRD 一致・Docker `promtool`）は全合格。Major 4 件：① `swapReserve` を `0.2` へ戻し dry-run 表現を controller 限定へ修正、② `helm upgrade --set controller.applyTaints=false` 時の Taint 解除追加（`post-upgrade` hook）、③ `release.yml` のブランチ/プレリリース/既存タグ上書き防止、④ `docs/PLAN.md` 作成、および Minor 群（SHA 固定・apt `python3-yaml`・`WORK_DIR`/`yq eval-all`・RBAC `hook-failed`・`replicas<=1` ガード・`release.yml` CRD 検証・NetworkPolicy 整形・README 補足）を修正中。 |
| 2026-12-17 | M5 (`fc82e25`・全 `origin/main..fc82e25`) | `APPROVE` | 前回 Major 4 件・Minor 群の解消を確認（Blocker 0 / Major 0、`./.harness/check.sh` 7 項目・Helm 6 パターン・Docker `promtool` via yq・CRD 一致すべて PASS）。残 Minor 3 件（`release.yml` 存在検査のフェイルクローズ化・`helm rollback` 手動 Taint 解除追記・本 `PLAN.md` 完了更新）を反映して `Done`。 |
