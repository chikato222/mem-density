# スプリント2：k3s を入れて、Pod に swap を使わせる

## ゴール
クラウドVM「memlab」に k3s（軽量な Kubernetes）を入れ、Kubernetes 標準の swap 機能 **NodeSwap（LimitedSwap）** を有効にします。
そして「どの Pod が、どれだけ swap を使えるのか」を自分の目で確かめます。
これが、私たちの製品が**超えるべき相手（標準機能）**です。

前提：[lab/cloud/README.md](../cloud/README.md) で VM を作り、スプリント1の `check-env.sh` が全部 OK になっていること。

## 新しい概念

### QoS クラス（Pod の「優先度の種類」）
Kubernetes は、Pod の `requests`（最低限ほしい量）と `limits`（上限）の書き方で、Pod を3種類に分けます。

| QoS クラス | 条件 | LimitedSwap で swap を使えるか |
|---|---|---|
| Guaranteed | request = limit | 使えない（常にメモリ上にいるべきアプリ） |
| Burstable | request < limit | **使える** |
| BestEffort | request も limit もなし | 使えない（使う量が読めないため） |

優先度の高い Pod（システム用など）も swap を使えません。

### LimitedSwap の swap 上限の計算式
```
swap上限 = (コンテナのメモリrequest ÷ ノードのメモリ総量) × Pod が使える swap 総量
```
例：ノード 8GiB、swap 4GiB、request 512MiB → 512/8192 × 4096 ≈ **256MiB**

**ここが製品のチャンス**：この式は「request の大きさ」しか見ていません。
実際にどのメモリが使われていないか、遅くなっても平気な Pod か、は考慮していません。
段階1以降で、ここを賢くします。

### kubelet の drop-in 設定
kubelet（各ノードで Pod を動かす係）の設定を、元のファイルを書き換えずに**追加ファイル**で上書きする仕組みです。
k3s は `/var/lib/rancher/k3s/agent/etc/kubelet.conf.d/` の中を名前順に読みます。

## 手順（VM の中で）

```bash
git clone https://github.com/chikato222/mem-density.git   # 非公開なので GitHub へのログインが必要
cd mem-density/lab/sprint2
bash install-k3s.sh
```
最後に `failSwapOn: False` と `swapBehavior: LimitedSwap` が出れば成功です。

> スプリント1で clone 済みなら、`cd mem-density && git pull` で最新にしてください。

## 実験1：QoS ごとの swap 上限を見る（安全）

```bash
kubectl apply -f pods-qos.yaml
kubectl get pods -n swap-lab -o custom-columns=NAME:.metadata.name,QOS:.status.qosClass,STATUS:.status.phase
bash show-swap-limits.sh
```

**見どころ**
- `guaranteed` と `besteffort` は `memory.swap.max=0MiB`
- `burstable` だけ、計算式どおりの swap 上限が cgroup のファイルに書かれている
- k8s は結局、**cgroup のファイル（memory.swap.max）に数字を書いているだけ**。私たちのエージェントも同じファイルを操作します

試してみよう：`pods-qos.yaml` の burstable の request を `256Mi` に変えて作り直すと、swap 上限が半分になるはずです。

## 実験2：メモリ不足で swap に押し出される様子を見る（VM に負荷がかかります）

ターミナルA（観察）：
```bash
watch -n1 'free -m; echo; grep -E "^Zswap" /proc/meminfo; echo; cat /proc/pressure/memory; echo; bash ~/mem-density/lab/sprint2/show-swap-limits.sh 2>/dev/null | grep hog'
```
ターミナルB（実験）：
```bash
kubectl apply -f pressure-demo.yaml
kubectl logs -n swap-lab hog -f
```

**見どころ**
- `free` の swap `used` が増えていく → ノードのメモリが足りず、hog の一部が退避された
- PSI の `some` が上がる → 退避の間、プロセスが待たされた
- `Zswapped` が増える → 退避されたメモリは、まず zswap でメモリ内に圧縮されている
- swap 上限（CX23 なら約1GiB）を使い切っても足りなければ、hog は **OOM Kill** されます（`kubectl get pod -n swap-lab hog` が `OOMKilled`）。これも正しい結果で、「標準機能の限界」の1つです

試してみよう：`pressure-demo.yaml` の `RANDOM = True` を `False` にすると、中身が圧縮しやすいデータになります。`Zswapped ÷ Zswap`（圧縮率）がどう変わるか比べてみてください。

片付け：`kubectl delete namespace swap-lab`

## 結果をスレッドに貼ってください
- `install-k3s.sh` の最後の確認部分
- `show-swap-limits.sh` の出力
- 実験2で hog が最後まで動いたか、OOMKilled になったか
- 実験2の途中の `Zswap` / `Zswapped` の値

**最後に VM を削除するのを忘れずに**（電源オフでは課金が止まりません）。
