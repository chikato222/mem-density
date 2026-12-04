# スプリント6〜7：memd に安全装置を付けて、実際に追い出す

## 何が変わったか
| 追加 | ひとことで | なぜ |
|---|---|---|
| 名前空間の除外 | kube-system など、クラスタを動かす Pod には触らない | 壊すとクラスタ全体が困る |
| 注釈 `mem-density.io/reclaim: "off"` | 利用者が「この Pod は触らないで」と言える | 遅れが絶対に困る Pod を守る |
| 分からない Pod は触らない | kubectl で名前が取れない Pod は対象外 | 安全側に倒す |
| `memd run` | 実際に `memory.reclaim` に書く | 製品の本体 |
| 休憩（バックオフ） | 「もう減らせない」と言われた Pod は30秒休ませる | swap の上限に届いた Pod を叩き続けない |
| 1回の合計上限 | 全 Pod 合計で1回 256MB まで | 一度に動かしすぎてノードを苦しめない |

設計：[ADR-0008](../../docs/adr/0008-safety-and-actuation.md)

## 手順（VM の中で）
```bash
cd ~/mem-density/agent && cargo test && cargo build --release
# まず読むだけで確認（名前空間と Pod 名が出る）
sudo KUBECTL=kubectl ./target/release/memd plan
# 1回だけ実際に追い出す（sandbox を数個動かした状態で）
sudo ./target/release/memd run --once
# 比べる（約1時間半：17/20/23 Pod × 3回 × 2モード）
cd ~/mem-density/lab/sprint6 && bash compare.sh 2>&1 | tee ~/compare.log
```

## 自分で試せる小さな実験：注釈で「触らないで」
```bash
kubectl -n bench scale deployment sandbox --replicas=3
POD=$(kubectl -n bench get pods -o name | head -1)
kubectl -n bench annotate $POD mem-density.io/reclaim=off
sudo ./target/release/memd plan     # その Pod だけ「触らない（OptedOut）」になる
kubectl -n bench annotate $POD mem-density.io/reclaim-   # 注釈を外す
```
**見どころ**：memd は Pod の中身を知らなくても、注釈1つで「守る Pod」と「詰める Pod」を分けられる。
これが LimitedSwap（全部同じ扱い）にはない、製品の価値の一つです。
