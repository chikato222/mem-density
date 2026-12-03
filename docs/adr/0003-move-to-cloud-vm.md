# ADR-0003：実験環境を Hetzner Cloud の CX33（Ubuntu 24.04）に移す

- 状態：採用（2026-12-03）
- 段階：0
- 置き換え対象：ADR-0001

## 背景
ADR-0001 で選んだ WSL2 の memlab をチェックした結果：
- **zswap が使えない**（Microsoft 製の WSL カーネルに入っていない。zram も無し）。
  zswap は本番ノードで「退避を速く安くする」中心的な部品で、これ無しでは比較の前提が崩れる。
- **隔離にならない**：WSL2 は全ディストリビューションが1つのVM・1つのカーネルを共有する。
  実験用 Ubuntu でカーネル設定を変えたりメモリを使い切ったりすると、普段使いの Ubuntu も巻き込まれる。
- Windows 11 Home のため Hyper-V で独立VMを作れない。
ユーザーは、料金が低ければクラウドVMを使ってよいとしている。

## 決定
- **Hetzner Cloud の CX33**（x86 4vCPU / 8GB / 80GB、Ubuntu 24.04）を使う。
- 初期設定は **cloud-init**（`lab/cloud/cloud-init.yaml`）で自動化し、swap 4GB と zswap(zstd) を有効にする。
- **使うときだけ作り、終わったら削除する**。ファイアウォールで SSH(22) 以外を閉じる。

## 比較した候補（2026年12月時点で調べた価格。税・IPv4 別）
| 候補 | スペック | 料金 | 評価 |
|---|---|---|---|
| **Hetzner CX33** | x86 4vCPU / 8GB | €0.0136/時（上限 €8.49/月） | **採用**。安く、時間課金、本番に多い x86 |
| Hetzner CAX21 | ARM 4vCPU / 8GB | €0.0168/時（上限 €10.49/月） | CX が在庫切れのときの代替 |
| Oracle Cloud Always Free（A1） | ARM 2 OCPU / 12GB | 無料 | 2026年6月に半分に縮小。在庫不足・上限超過で削除されるリスク。手続きが初心者に難しい |
| DigitalOcean 8GB | 4vCPU / 8GB | $0.07143/時（上限 $48/月） | 高い。東京リージョン無し |
| 国内 VPS（ConoHa 等） | — | 未調査 | 日本から近いが、月額中心で作り直しに向かない。必要になったら再調査 |

週10時間（月40時間）使うと CX33 で約 €0.55/月。

## 理由（初心者向け）
- **本物の独立したLinux**なので、カーネル設定（zswap など）を自由に変えられ、壊しても PC に影響しない。
- **cloud-init で毎回同じ環境**を作れる。「作る→実験→削除」を気軽に回せるのは、アジャイルに合う。
- 8GB あれば k3s（約1GB）を引いても、Pod の密度を測るのに十分な余地がある。
- x86 は多くの本番 k8s ノードと同じなので、数字を比べやすい。

## トレードオフ・リスク
- **データセンターがヨーロッパ**なので、日本からの SSH は少し遅れる（実験結果には影響しない）。
- **電源オフでも課金が続く**。削除し忘れると最大 €8.49/月かかる。
- CX シリーズが在庫切れのことがある（2026年秋に報告あり）。その場合は場所を変えるか CAX21。
- 共有 vCPU なので、他の利用者の影響で p99 レイテンシがぶれることがある。
  → 同じ測定を複数回行い、ばらつきも記録する。最終的な数字は専用 vCPU（CCX 系）で取り直すことを検討。

## 参考
- Hetzner 価格改定（2026年6月）：https://docs.hetzner.com/general/infrastructure-and-availability/price-adjustment/
- Oracle Always Free の縮小：https://infoq.com/news/2026/07/oracle-cloud-free-tier-limits/
- DigitalOcean 価格：https://digitalocean.com/pricing/droplets
