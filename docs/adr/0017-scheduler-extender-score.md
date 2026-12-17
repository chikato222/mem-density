# ADR-0017：スケジューラ Extender（Prioritize）による空き枠スコア付け

- 状態：採用・実装済み（2026-12-17）。計算ロジック（`report::score`）と HTTP エンドポイント（`density-controller POST /extender/prioritize`）・単体／ループバックテストまで実装済み。複数ノードクラスタでの実配置 E2E は今後の検証対象
- 段階：3（後半）
- 関連：[ADR-0015](0015-cluster-controller.md)（報告と節約額）、[ADR-0016](0016-scheduler-feedback.md)（満員ノードへの Taint、`B2` がこの次の段階）

## 背景
[ADR-0016](0016-scheduler-feedback.md) で導入した `mem-density.io/memory-full:NoSchedule` Taint は「満員（`slots == 0` または `PSI full >= 5%`）のノードに新規 Pod を置かない」効果があるが、**空いているノード同士の中から「一番余力のあるノード」を選ぶ力はない**（0 か 1 かの制御のみ）。

たとえばクラスタ内に `node-a`（空き枠 10）と `node-b`（空き枠 1）があるとき、既定の `kube-scheduler` は request しか見ていないため `node-b` に連続配置して即満員にしてしまう恐れがある。

## 決定
`density-controller` に Kubernetes Scheduler Extender v1 互換の `Prioritize`（Score）エンドポイントを追加し、空き枠（`slots`）に応じた **0〜10 の整数スコア**を返す。

### 1. スコア式と値域（`crates/report/src/score.rs`）
`k8s.io/kube-scheduler/extender/v1` の `MinExtenderPriority = 0` .. `MaxExtenderPriority = 10` に準拠する（0〜100 ではない）。

```text
denom = max(候補のうち open かつ !full なノードの最大 slots, --score-full-slots [既定 10])
```

| ノードの状態 | スコア | 理由 |
|---|---:|---|
| 報告なし / `stale` / `unknown` | **5**（中立） | 異常ノード・未報告ノードでスケジューリングを止めない（フェイルオープン） |
| `full` / `pressure` / `capped` / `slots == 0` | **0** | 満員ノードや上限 `max_full_fraction` で Taint を見送った `capped` ノードへの新規配置を避ける |
| `open`（`slots = s >= 1`） | **`clamp(round(s / denom * 10), 1, 10)`** | `open` ノードは満員ノード（0）と区別するため最低 1 点、`full_score_slots`（既定 10）を下限にして「残り 1 枠が 10 点に化ける」のを防ぐ |

### 2. HTTP エンドポイント（`crates/controller/src/http.rs`）
- パス：`POST /extender/prioritize`（既存の `density-controller` 8080 番ポートに同居させ、プロセスを増やさない）
- 入力：`ExtenderArgs`（公式 Go 構造体の `Pod` / `NodeNames` / `Nodes` および小文字 camelCase エイリアスの両方を解釈、`nodeCacheCapable: true` の `NodeNames` を推奨）。リクエスト上限 1 MiB・読み取りタイムアウト 2 秒（`Content-Length` / `Transfer-Encoding: chunked` 両対応）
- 出力：`[{"host":"<node>","score":<0..=10>}, ...]`（`HostPriorityList`）
- メモリ内で既に計算済みの最新 `Plan` のみを参照し、Kubernetes API を叩かずにサブミリ秒で応答する。
- メトリクス：`memdensity_extender_requests_total`・`memdensity_extender_errors_total` を `/metrics` に公開し、`/`・`density-controller simulate` の表にも `Score` 列を表示する。
- ヘルスチェック：`GET /healthz`（`200 OK` `"ok\n"`）を追加し、[deploy/controller.yaml](../../deploy/controller.yaml) の Liveness / Readiness Probe に設定。

### 3. `kube-scheduler` 側の安全設計と k3s 設定（[deploy/scheduler-extender-config.yaml](../../deploy/scheduler-extender-config.yaml)）
- **フェイルオープン必須**：`ignorable: true`・`httpTimeout: 2s` を設定する。`density-controller` が再起動中・停止中でも Pod のスケジュールが止まらないようにする。
- **Filter は当面持たない（`prioritizeVerb` のみ）**：ブロックは既存の Node Taint（`--apply-taints`）に任せ、Extender が障害時に Pod を Pending で詰まらせるリスクを避ける。
- **k3s でのネットワーク・認証注意点**：
  - k3s では `kube-scheduler` がコントロールプレーンノードの **ホストネットワーク上で動作する** ため、Pod 用 DNS 名（`*.svc.cluster.local`）は解決できない。k3s で使う場合は `urlPrefix` に Service の ClusterIP（例：`http://10.43.x.y:8080`、あるいは NodePort / localhost 転送）を指定し、`--kube-scheduler-arg=config=/var/lib/rancher/k3s/scheduler-extender-config.yaml` を渡す。
  - `--config` を渡すと k3s 既定の認証情報指定が上書きされるため、`clientConnection.kubeconfig` には cluster-admin の `/etc/rancher/k3s/k3s.yaml` ではなく、k3s の scheduler 専用認証情報 `/var/lib/rancher/k3s/server/cred/scheduler.kubeconfig` を指定する。

## 選択肢（比べたもの）
| 案 | 良い点 | 悪い点 | 判断 |
|---|---|---|---|
| **HTTP Extender (`Prioritize` のみ、Rust)** | 既存 `density-controller` に数十 KB 追加するだけ。Go ツールチェーン不要で全 Rust を維持できる | Pod 配置ごとに HTTP 往復が発生する（`nodeCacheCapable: true` と `httpTimeout: 2s` で軽量化） | **採用** |
| Scheduling Framework（Out-of-tree Go プラグイン） | スケジューラ内蔵で高速 | Go 実装 + カスタム `kube-scheduler` バイナリビルドが必要で k3s と相性が悪い | 見送り |
| 拡張リソース + Mutating Webhook | Extender 不要 | Pod 仕様書換が必要、変動する空き枠を静的数量に落としにくい | 見送り |

## トレードオフ・リスク
- **報告遅延によるバースト配置**：Taint と同様、レポート周期（既定 30 秒）の間に大量の Pod が同時に来るとスコアが古いまま偏ることがある（必要に応じて `weight` を控えめな `2` 前後から調整する）。
- **単一ノードでは効果が薄い**：1 ノードのみのテスト環境では比較対象がなくスコア差による振り分けが起きない。実効果の検証には 2 ノード以上のクラスタが必要。
- **同時接続上限と `/healthz` の関係**：メモリ上限（64Mi）での OOM を防ぐため HTTP サーバーの同時接続を 16 本に制限し、超過時は `503` を返す。低速接続で 16 枠が継続的に占有されると `/healthz`（livenessProbe）にも `503` が返り再起動が起き得るが、無制限接続による OOM 停止より安全側としてこの挙動を採用している（本番環境では 8080 番ポートへの接続元を `kube-scheduler`・kubelet・Prometheus に限定する NetworkPolicy を推奨）。

## 今後（実クラスタ検証手順）
1. 2 ノード以上の k3s クラスタ（一方に負荷、もう一方は空き）に `density-controller` と [deploy/scheduler-extender-config.yaml](../../deploy/scheduler-extender-config.yaml) を適用し、`urlPrefix` を `density-controller` Service ClusterIP に合わせる。
2. 新規 `sandbox` Pod が `slots` の多いノードへ優先配置され、`memdensity_extender_requests_total` が増えること、および `density-controller` 停止時も `ignorable: true` によりスケジュールが止まらないことを確認する。
