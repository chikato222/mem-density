# mem-density

Kubernetes ノードのメモリ使用を最小化し、同じハードでより多くの Pod を動かすためのコントローラー（Rust）。

標準の NodeSwap（LimitedSwap）ではできない「どの Pod のどのメモリを、いつ、どこまで退避し、性能をどう守るか」を賢く制御することを目指します。

## ロードマップ
0. VM 上の k3s 検証環境とベンチマーク ← 完了（ベースライン：NoSwap 14 Pod / LimitedSwap 17 Pod、[結果](lab/sprint4/results-2026-12-04.md)）
1. ノードエージェント MVP（cgroup v2 のファイル操作のみ） ← 完了（メモリ 8〜13% 減・p99 ほぼ同じ・DaemonSet で常駐。密度は 96Mi で 26 Pod のまま、[完了レポート](docs/stage1-report.md)）
2. eBPF（Aya）観測と学習型ポリシー ← 成果まとめ：swap 貸し出しで 96Mi の最大 Pod 数 26 → 30（+15%）。冷えた量は eBPF でなく MGLRU で観測（[段階2 レポート](docs/stage2-report.md)）
3. クラスタコントローラーと節約額ダッシュボード ← 完了：`NodeMemoryReport`・`density-controller`・Taint 制御・VAP・Scheduler Extender（`Prioritize`）・Dockerfile・監視定義まで整備（[段階3 レポート](docs/stage3-report.md)、[ADR-0015](docs/adr/0015-cluster-controller.md)、[ADR-0016](docs/adr/0016-scheduler-feedback.md)、[ADR-0017](docs/adr/0017-scheduler-extender-score.md)）

## フォルダ
- `lab/cloud/` … 実験用クラウドVM「memlab」の作り方（まずここから）
- `lab/` … スプリントごとの手順書と実験スクリプト（実験は必ずクラウドVM の中で）
- `agent/` … ノードエージェント memd と density-controller（Rust、マルチステージ `Dockerfile` あり）
- `deploy/` … CRD・VAP・Scheduler Extender 設定・`image/`（イメージ版マニフェスト）・`monitoring/`（Grafana / Prometheus）
- `docs/adr/` … 設計判断の記録（ADR）

## 成果の指標
メモリ削減率 / Pod 密度 / p99 レイテンシ / 節約額
