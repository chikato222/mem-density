# 段階3：クラスタ全体の節約額を見る（density-controller）

設計：[ADR-0015](../../docs/adr/0015-cluster-controller.md)

## 何が増えたか
| 変更 | ひとことで | なぜ |
|---|---|---|
| CRD `NodeMemoryReport` | ノードごとの「今」を入れる、Kubernetes の新しい種類のリソース | 各ノードの memd の状態を、クラスタの 1 か所で見るため |
| `memd run --report` | 30 秒ごとに自分のノードの報告を書く | 貸した swap のうち使われている量など、節約額の元を出す |
| `density-controller` | 報告を集めて「何台分のノードが浮いたか」「月いくら」を出す | 成果を数字で示すため。読むだけで何も書き換えない |

## 新しく出てきた概念
### CRD（カスタムリソース定義）
Kubernetes には Pod や Node のような「種類」が最初から入っている。CRD を入れると、自分で新しい種類を足せる。
足した種類は、Pod と同じように `kubectl get` で見られ、kube-rs で型付きで読み書きできる。
今回は `NodeMemoryReport`（短い名前 `nmr`）を足した。中身の形は Rust の構造体（`agent/crates/report/src/lib.rs`）から自動で作っている。

### reflector（写し）
コントローラーは、API サーバーに毎回「全部の一覧をちょうだい」と聞く代わりに、最初に一度だけ一覧をもらい、
あとは「変わったところ」だけを受け取って手元の写しを更新する（watch）。これが kube-rs の reflector。
ノードが何千台あっても、API サーバーへの負担が小さい。

### server-side apply
「この欄はこの値にしたい」と宣言して送ると、API サーバーが今の中身と合わせてくれる書き方。
memd は「なければ作る、あれば上書き」を 1 回の呼び出しでできる。書き手の名前（`memd`）が欄ごとに記録される。

## 小さな実験 1（クラスタなし、自分の PC で安全にできる）
```bash
cd agent
cargo run -q -p density-controller -- simulate ../lab/stage3/sample-reports.json --node-price-month 6
```
出力の「判定」を見る。
- `counted`：数えたノード。
- `pressured`：PSI full が 5% 以上で苦しいので数えない（node-c）。
- `stale`：報告が 120 秒より古い（memd が止まっている）ので数えない（node-d）。

**やってみる**：`sample-reports.json` の node-c の `nodePsiFull` を 7.5 → 2.0 に書き換えて、もう一度実行する。
node-c が `counted` に変わり、「要らなくなったノード」が増えるはず。`--psi-full-limit 10` を付けても同じことが起きる。
（計算の中身は `report::summarize`。テストは `cargo test -p report`）

## 小さな実験 2（CRD の中身を見る、読むだけ）
```bash
cargo run -q -p density-controller -- crd | less
```
`openAPIV3Schema` の下に、Rust の構造体の欄（`swapLentUsedBytes` など）がそのまま型付きで並んでいる。

## VM で動かす手順（まだ試していない。VM を起動するときに）
```bash
# VM の中で
cd ~/mem-density/agent && cargo test && cargo build --release
sudo install -m 755 target/release/memd target/release/density-controller /opt/memd/
export KUBECONFIG=/etc/rancher/k3s/k3s.yaml
# 1. CRD を入れる
kubectl apply -f ~/mem-density/deploy/crd-nodememoryreport.json
# 2. memd に --report（と --lend-swap）を足して入れ直す（deploy/memd.yaml の args を編集）
kubectl apply -f ~/mem-density/deploy/memd.yaml
kubectl get nmr                       # 30 秒ほどで、ノード名の行が出れば OK
# 3. コントローラーを入れる
kubectl apply -f ~/mem-density/deploy/controller.yaml
kubectl -n mem-density logs deploy/density-controller --tail=1
kubectl -n mem-density port-forward svc/density-controller 8080:8080 &
curl -s localhost:8080/            # 表
curl -s localhost:8080/metrics     # Prometheus 形式
# 4. 片付け
kubectl delete -f ~/mem-density/deploy/controller.yaml
```
確かめたいこと：均一ベンチ 29〜30 Pod のとき、`nodes_saved` が段階2の実測（26 → 30 Pod、約 0.13 台分）とどれくらい合うか（ADR-0015 の「未確定 1」）。
