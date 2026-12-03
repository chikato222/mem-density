# ADR-0002：k3s（stable）と kubelet drop-in で LimitedSwap を有効にする

- 状態：採用（2026-12-03）
- 段階：0

## 背景
製品の比較対象（ベースライン）は Kubernetes 標準の NodeSwap / LimitedSwap。
これを memlab（クラウドVM、8GB。ADR-0003）で再現できる、軽い Kubernetes が必要。

## 決定
- Kubernetes ディストリビューションは **k3s** の stable チャンネル（1.34 以上）を使う。
- swap 設定は kubelet の **drop-in ファイル** `kubelet.conf.d/10-swap.conf` に
  `failSwapOn: false` と `memorySwap.swapBehavior: LimitedSwap` を書く。

## 理由
- **k3s は1プロセスで動き、メモリ使用が小さい（1GB前後）。** 8GB の memlab でも Pod に使える量が十分残る。
- 本番でよく使われる kubeadm 構成より速く作り直せる。kubelet は同じものなので、swap の挙動は変わらない。
- **drop-in なら k3s 標準設定を書き換えない。** 何を変えたかが1ファイルで分かり、消せば元に戻る。
  k3s の公式ドキュメントも、kubelet 設定の変更方法としてこれを推奨している（v1.32 以上）。

## LimitedSwap の性質（今後の比較の前提）
- swap を使えるのは Burstable QoS の Pod だけ。Guaranteed・BestEffort・高優先度 Pod は使えない。
- 上限 = (メモリrequest ÷ ノードのメモリ) × Pod が使える swap。
- 上限は **request の大きさだけ**で決まり、実際の使われ方（冷たいメモリの量、遅延への敏感さ）を見ない。
  → 私たちの製品が改善する対象。

## トレードオフ
- 共有 vCPU のクラウドVMは、本番ノード（専用 CPU、NVMe swap）と性能が違う。
  数字の絶対値ではなく、**同じ環境での前後比較**として扱う。

## 参考
- Kubernetes: Swap memory management（https://kubernetes.io/docs/concepts/cluster-administration/swap-memory-management/）
- k3s: Configuration Options / Kubelet Configuration Files（https://docs.k3s.io/installation/configuration）
