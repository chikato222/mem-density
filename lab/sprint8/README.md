# スプリント8：memd を Kubernetes の上で常駐させる（DaemonSet）

## 何が変わったか
| 変更 | ひとことで | なぜ |
|---|---|---|
| kube-rs | Pod の名前・注釈を、kubectl を呼ばずに API から直接読む | 速く軽い。コンテナの中でも動く |
| NODE_NAME | 自分のノードの Pod だけを聞く | 大きなクラスタでも API サーバーに負担をかけない |
| 下限（memory.peak × 30%） | Pod ごとに「ここまでは RAM に残す」線を引く | 追い出しすぎて、Pod が動くたびに読み戻すのを防ぐ |
| DaemonSet | 各ノードに memd を1つずつ置く | 本番と同じ形で動かす |

設計：[ADR-0009](../../docs/adr/0009-daemonset.md)

## 手順（VM の中で）
```bash
cd ~/mem-density/agent && cargo test && cargo build --release
# 1. 実行ファイルをノードに置く（DaemonSet はここから借りる）
mkdir -p /opt/memd && install -m 755 target/release/memd /opt/memd/memd
# 2. ノードの上でまず確かめる（kube-rs は KUBECONFIG を読む）
export KUBECONFIG=/etc/rancher/k3s/k3s.yaml
/opt/memd/memd plan
# 3. DaemonSet にする
kubectl apply -f ~/mem-density/deploy/memd.yaml
kubectl -n mem-density get pods -o wide
kubectl -n mem-density logs ds/memd --tail=5      # 5秒ごとの JSON が出ていれば OK
# 4. 止めるとき
kubectl delete -f ~/mem-density/deploy/memd.yaml
```

## 自分で試せる小さな実験：memd は自分も守る
`kubectl -n mem-density logs ds/memd --tail=1` の `skips` を見ると、`Excluded` に kube-system の Pod と
memd 自身（mem-density 名前空間）が数えられています。memd が自分のメモリを追い出すと、
追い出す仕事そのものが遅くなるからです。「制御する側を守る」のは、こうした仕組みの基本です。
