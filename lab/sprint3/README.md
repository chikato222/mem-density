# スプリント3：測る仕組みを作る

## ゴール
「同じノードに、性能を守ったまま、サンドボックス Pod を何個載せられるか」を数字で出せるようにします。
製品の成果（メモリ削減率・Pod 密度・p99 レイテンシ）は、すべてこの仕組みで測ります。測り方の決めごとは [ADR-0005](../../docs/adr/0005-benchmark-design.md)。

## 部品
| ファイル | 役割 |
|---|---|
| `sandbox_server.py` | AIエージェントのサンドボックスを模したサーバー。よく触る HOT（20MB）と、めったに触らない COLD（150MB）を持つ |
| `sandbox.yaml` | そのサーバーを Pod として動かす Deployment（request 128Mi / limit 512Mi = Burstable） |
| `loadgen.py` | 全 Pod に一定ペースでリクエストを送り、p50/p95/p99 を測る |
| `metrics.py` | ノードの使用メモリ・swap・zswap・PSI を1回測る |
| `bench.sh` | 上の全部をまとめて実行し、`results/bench.jsonl` に1行追記する |

## 新しい概念

### p99 レイテンシ
100回のリクエストを速い順に並べたとき、99番目の応答時間です。「ほとんどの人が体験する最悪の遅さ」。
平均だと、たまに起きる大きな遅れ（COLD を触ったときの swap 読み戻しなど）が埋もれてしまうので、p99 で見ます。

### coordinated omission（測り方の落とし穴）
「前の応答を待ってから次を送る」測り方だと、サーバーが詰まった間はリクエスト自体が送られず、遅さが記録されません。
`loadgen.py` は時刻表どおりに送り出し、**送る予定だった時刻から**応答までを測ることで、これを避けています。

### HOT と COLD
サンドボックスは起動時に大きなメモリ（ライブラリ、履歴など）を確保しますが、普段触るのは一部だけです。
COLD は退避しても普段は困らない「製品が狙うべきメモリ」です。ただし `P_COLD`（2%）の確率で触られ、そのとき遅れが出ます。

## 手順（VM の中で）
```bash
cd mem-density/lab/sprint3
bash bench.sh 5          # まず 5 Pod で動作確認（約2分）
bash bench.sh 10
cat results/bench.jsonl
```

## 自分で試せる小さな実験
`sandbox.yaml` の `COMPRESSIBLE` を `0.5` → `0.9` に変えて `bash bench.sh 15` を2回比べると、
zswap がよく縮められる場合に swap の量（`swap_mb_max`）と p99 がどう変わるかが見られます。

## 片付け
```bash
kubectl delete namespace bench
```
