# mem-density

Kubernetes ノードのメモリ使用を最小化し、同じハードでより多くの Pod を動かすためのコントローラー（Rust）。

標準の NodeSwap（LimitedSwap）ではできない「どの Pod のどのメモリを、いつ、どこまで退避し、性能をどう守るか」を賢く制御することを目指します。

## ロードマップ
0. VM 上の k3s 検証環境とベンチマーク ← 完了（ベースライン：NoSwap 14 Pod / LimitedSwap 17 Pod、[結果](lab/sprint4/results-2026-12-04.md)）
1. ノードエージェント MVP（cgroup v2 のファイル操作のみ） ← 完了（メモリ 8〜13% 減・p99 ほぼ同じ・DaemonSet で常駐。密度は 96Mi で 26 Pod のまま、[完了レポート](docs/stage1-report.md)）
2. eBPF（Aya）観測と学習型ポリシー ← 成果まとめ：swap 貸し出しで 96Mi の最大 Pod 数 26 → 30（+15%）。冷えた量は eBPF でなく MGLRU で観測（[段階2 レポート](docs/stage2-report.md)）
3. クラスタコントローラーと節約額ダッシュボード ← 進行中：`NodeMemoryReport`・`density-controller`・満員ノードへの Taint 制御（`--apply-taints`）の VM E2E 検証完了（[ADR-0015](docs/adr/0015-cluster-controller.md)、[ADR-0016](docs/adr/0016-scheduler-feedback.md)、[Taint 結果](lab/stage3/results-2026-12-17-taint.md)）。次はスケジューラ Score（Extender）設計・権限絞り込みへ

## フォルダ
- `lab/cloud/` … 実験用クラウドVM「memlab」の作り方（まずここから）
- `lab/` … スプリントごとの手順書と実験スクリプト（実験は必ずクラウドVM の中で）
- `agent/` … ノードエージェント memd（Rust）
- `docs/adr/` … 設計判断の記録（ADR）

## 成果の指標
メモリ削減率 / Pod 密度 / p99 レイテンシ / 節約額
