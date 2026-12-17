# 段階3 完了レポート：クラスタ全体の節約額・Taint 制御・Extender 設計（2026-12-17）

## ひとことで
**「何台分のノードが浮いたか（月いくら）」の可視化と、満員ノードへ新規 Pod を送らせない Taint 制御を VM 実クラスタで検証し、さらにスケジューラ Extender（Score）・コンテナイメージ化・監視定義・自ノード限定ポリシーまで揃えた。**

---

## 実測・検証の結果（VM `memlab`: CX23 RAM 4GB / swap 4GB / k3s `LimitedSwap`）

| 項目 | 条件・対象 | 実測結果 | 出典 |
|---|---|---|---|
| **A1–A3：節約額・空き枠キャリブレーション** | 均一ベンチ（96Mi、`N=26〜31`） | N=26〜30 全合格（p99 `29.44〜44.05ms`、`PSI full` `0.00〜3.90%`）、N=31 不合格（`PSI full` `29〜62%`）。N=30 の `nodesSaved` は **`0.128〜0.139` 台分**（実測削減比 `1 - 26/30 ≈ 0.133` と一致）。`mem_reserve_pct=5%` 導入で N=26〜30 の `slots` が `4→3→2→1→0` に調整された | [results-2026-12-17.md](../lab/stage3/results-2026-12-17.md) |
| **B1：満員 Taint 付与・解除 E2E** | `--apply-taints` / `clear-taints` | 段階増設 `28→29→30` で `slots 2→1→0`（`no-slots`）となり自動 Taint 付与（`p99=49.95ms`, OOM 0）。`30→32` の超過投入で新規 2 Pod を `Pending` で止め、既存 30 Pod を **`p99=30.50ms`・エラー 0・OOM 0** で保護。N=29（`holding`）→ N=28（`open` 自動解除）→ N=29 再配置も正常 | [results-2026-12-17-taint.md](../lab/stage3/results-2026-12-17-taint.md) |
| **C1：自ノード限定書き込み（VAP）** | [deploy/vap-nmr-self-node.yaml](../deploy/vap-nmr-self-node.yaml) | Webhook 不要の標準 `ValidatingAdmissionPolicy` で `memd` SA トークンの `node-name` クレームと `metadata.name` / `spec.nodeName` の一致を強制。通常報告は継続、他ノード CREATE・`spec.nodeName` PATCH 偽装はいずれも HTTP `422` で拒否 | [results-2026-12-17-vap.md](../lab/stage3/results-2026-12-17-vap.md) |
| **D2：混合ワークロードでの Taint** | `HOT_RATIO=0.4`（cold+hot 混在） | 推定 1Pod 大きさが自動で `~170–175MB` に適応し、`N=30`（`slots=6`）・`N=34`（`slots=3`）を通過して `N=36` で `slots=0`・Taint 発火（`SwapFree=346MB`, `p99=101.31ms`, OOM 0）。`N=38` で新規 2 Pod 抑止、既存 36 Pod を `p99=82.56ms` で保護 | [results-2026-12-17-mixed-taint.md](../lab/stage3/results-2026-12-17-mixed-taint.md) |
| **D1：`--cold-aware` 決着追試** | `HOT_RATIO=0.4` 境界 `N=32`（交互 5 ラウンド計 10 回） | **`psi` 順：3/5 合格（p99 中央値 `89.95ms`、PSI full `7.97%`）** vs **`--cold-aware`：0/5 合格（p99 中央値 `129.07ms`、PSI full `11.78%`）**。`--cold-age-s 120` による観測遅延と MGLRU 負荷が逆効果となり、**既定は PSI 順を維持**と確定 | [results-2026-12-17-cold-aware.md](../lab/sprint13/results-2026-12-17-cold-aware.md) |

---

## 段階3 で増えた仕組みとローカル成果物

1. **可視化と満員 Taint 制御（[ADR-0015](adr/0015-cluster-controller.md)・[ADR-0016](adr/0016-scheduler-feedback.md)）**
   - CRD `NodeMemoryReport`（[deploy/crd-nodememoryreport.json](../deploy/crd-nodememoryreport.json)）、`memd --report`（3 秒タイムアウト保護付き）、`density-controller`（`/`・`/summary`・`/admit`・`/metrics`・`/healthz`、`--apply-taints`・`clear-taints`）。
   - 自ノード限定 `ValidatingAdmissionPolicy`（[deploy/vap-nmr-self-node.yaml](../deploy/vap-nmr-self-node.yaml)）。
2. **スケジューラ Extender Score（B2、[ADR-0017](adr/0017-scheduler-extender-score.md)）**
   - `report::score`（0〜10 スケール、満員/`capped` は 0、`stale`/`unknown` は中立 5）と `POST /extender/prioritize`（最大 1 MiB・2 秒タイムアウト、`Content-Length` / `chunked` 対応）。
   - `kube-scheduler` 設定例（[deploy/scheduler-extender-config.yaml](../deploy/scheduler-extender-config.yaml)）、`memdensity_extender_requests_total` / `memdensity_extender_errors_total` 出力。
3. **コンテナイメージ化・監視・検証ハーネス（C2・C3・E2）**
   - マルチステージ [agent/Dockerfile](../agent/Dockerfile) とイメージ版マニフェスト（[deploy/image/memd.yaml](../deploy/image/memd.yaml)・[deploy/image/controller.yaml](../deploy/image/controller.yaml)）。
   - Grafana ダッシュボード（[deploy/monitoring/grafana-dashboard.json](../deploy/monitoring/grafana-dashboard.json)）と `ServiceMonitor` / `PrometheusRule`（[deploy/monitoring/prometheus-rules.yaml](../deploy/monitoring/prometheus-rules.yaml)）。参照メトリクス名が `/metrics` 出力と一致することを単体テストで検証済み。
   - リポジトリ共通の検証スクリプト（[.harness/check.sh](../.harness/check.sh)）。

---

## まだ残っている実クラスタ未検証項目・注意点
- **複数ノードでの Extender（`Prioritize`）実配置 E2E**：今回は単体／ループバックテストと `simulate` 表示まで完了。効果検証には 2 ノード以上のクラスタが必要。
- **コンテナイメージのビルドとレジストリ配備**：開発マシン上に稼働中の Docker デーモン／rootless Podman が無いため `docker build` 自体は未実行（同一コマンド `cargo build --release --locked --bin memd --bin density-controller` のビルド成功まで確認済み）。
- **Grafana / Prometheus 実環境取り込み**：JSON 構文とエクスポート指標との一致はテスト済み。Prometheus Operator 環境での実データ表示は未実施。
- **実際の AI エージェント sandbox**：ベンチマーク Pod（`sandbox` / `sandbox-hot`）を実際の workload に置き換えた評価は今後の課題。
