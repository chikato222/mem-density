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

---

# 段階3 後半：スケジューラへの反映（第一歩、ADR-0016）

設計：[ADR-0016](../../docs/adr/0016-scheduler-feedback.md)

## 何が増えたか
| 変更 | ひとことで | なぜ |
|---|---|---|
| 報告に `memAvailableBytes` | memd が /proc/meminfo の MemAvailable も送る | 「あと何個入るか」を数えるため |
| `report::admit` | 空き枠（あと何個 Pod が入るか）と、満員の判定 | スケジューラは request しか見ず、31 個目も送ってくるため |
| `density-controller` の `/admit`・`--apply-taints`・`clear-taints` | 満員判定の表示（既定 dry-run）と、`--apply-taints` 時の Taint 付け外し | 実機検証でキャリブレーション後（`--mem-reserve-pct 5`）、満員ノードへの新規配置を防ぐため |

## 新しく出てきた概念
### Taint と Toleration（汚れと、それを許す印）
ノードに Taint（例 `mem-density.io/memory-full:NoSchedule`）を付けると、スケジューラは新しい Pod をそのノードに置かなくなる。
ただし、Pod に同じキーの Toleration（許す印）があれば置ける。すでに動いている Pod は追い出されない（`NoSchedule` の場合）。
Taint を外せば元どおり。今回は「満員なら付ける」予定で、まだ付けていない（判定だけ）。

### MemAvailable
/proc/meminfo の 1 行。「swap に出さずに、新しく使える RAM の見積もり」で、カーネルが計算する。
空き（MemFree）より大きいのがふつう。すぐ捨てられるファイルのキャッシュも数に入るから。

### ヒステリシス（行ったり来たりしない仕組み）
「空き枠 < 1 で満員、空き枠 ≥ 2 で解除」のように、入る線と出る線をずらす。
同じ線だと、Pod が 1 個増減するたびに満員・解除がくり返され、Taint の付け外しが止まらなくなる。エアコンの温度調節と同じ考え方。

## 小さな実験 3（自分の PC で、読むだけ）
```bash
grep -E 'MemTotal|MemFree|MemAvailable|SwapTotal|SwapFree' /proc/meminfo
```
MemAvailable が MemFree より大きいことを確かめる。ブラウザのタブを何枚か開いて、もう一度見ると減っている。
（ファイルを読むだけ。メモリを回収したりはしないので、自分の PC でも安全）

## 小さな実験 4（クラスタなし）：段階2のベンチの模型で、どこで満員になるか
```bash
cd agent
cargo run -q -p density-controller -- simulate ../lab/stage3/bench-model-reports.json
```
`bench-26pods` 〜 `bench-31pods` は、段階2の均一ベンチを Pod 数ごとに数字にしたもの（作り方は ADR-0016）。
30 Pod と 31 Pod が「満員」になり、31 個目を送らない（実測の天井 30 と同じ）。

**やってみる 1（ヒステリシス）**：前回 29 Pod と 28 Pod のノードが満員だったことにする。
```bash
cargo run -q -p density-controller -- simulate ../lab/stage3/bench-model-reports.json --full bench-29pods,bench-28pods
```
29 Pod（空き枠 1）は `holding`（満員のまま）、28 Pod（空き枠 2）は解除（`← 変わる`）になる。

**やってみる 2（Pod の大きさを固定）**：`--pod-footprint-mb 400` を付ける。Pod 1 個が大きいと、空き枠が減り、満員が増える。

**やってみる 3（古い memd）**：`simulate ../lab/stage3/sample-reports.json`。MemAvailable が無いので空き枠は `unknown`、PSI full が高い node-c だけは `pressure` で満員になる。

## VM で確かめたこと（2026-12-17）
1. 均一ベンチ（26〜31 Pod）で `nodesSaved`（N=30 で `0.128〜0.139`）と PSI 5% 境界を確認（[results-2026-12-17.md](results-2026-12-17.md)）。
2. 実測に基づき `mem_reserve_pct`（既定 `5%`）を追加して `--apply-taints` と `clear-taints` を実装し、段階増設（N=30 で自動 Taint・N=32 で Pending ブロック＆既存 30 Pod 保護）→ ヒステリシス維持 → 自動解除までの E2E を完了（[results-2026-12-17-taint.md](results-2026-12-17-taint.md)）。
3. [deploy/vap-nmr-self-node.yaml](../../deploy/vap-nmr-self-node.yaml) で自ノード限定書き込み VAP を検証（[results-2026-12-17-vap.md](results-2026-12-17-vap.md)）、混合ワークロード（`HOT_RATIO=0.4`）で `--apply-taints` 動作を確認（[results-2026-12-17-mixed-taint.md](results-2026-12-17-mixed-taint.md)）。まとめは [docs/stage3-report.md](../../docs/stage3-report.md)。

### 追加マニフェスト・監視・Extender（[ADR-0017](../../docs/adr/0017-scheduler-extender-score.md)）
- 自ノード限定 VAP：[deploy/vap-nmr-self-node.yaml](../../deploy/vap-nmr-self-node.yaml)
- Scheduler Extender 設定例：[deploy/scheduler-extender-config.yaml](../../deploy/scheduler-extender-config.yaml)（`POST /extender/prioritize`）
- コンテナイメージ版（`agent/Dockerfile`）：[deploy/image/memd.yaml](../../deploy/image/memd.yaml)・[deploy/image/controller.yaml](../../deploy/image/controller.yaml)
- Grafana / Prometheus 定義：[deploy/monitoring/grafana-dashboard.json](../../deploy/monitoring/grafana-dashboard.json)・[deploy/monitoring/prometheus-rules.yaml](../../deploy/monitoring/prometheus-rules.yaml)

### `--apply-taints` の試しかたと緊急解除
```bash
# controller を Taint 付与モードで動かす場合（deploy/controller.yaml の args に "--apply-taints" を足す）
# 必要に応じて --mem-reserve-pct 5 / --swap-reserve-pct 5 で予備を調整できる
# すべてのノードから満員 Taint を手で外すとき
/opt/memd/density-controller clear-taints
```
