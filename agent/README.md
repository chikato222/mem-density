# memd（ノードエージェント、段階1）

Pod ごとのメモリを見て、冷えた部分を**先に**zswap / swap へ追い出すプログラムです。
設計は [ADR-0007](../docs/adr/0007-node-agent-mvp.md)（考え方）、[ADR-0008](../docs/adr/0008-safety-and-actuation.md)（安全装置と run）、[ADR-0009](../docs/adr/0009-daemonset.md)（常駐化）。
Kubernetes の上で常駐させる手順は [lab/sprint8](../lab/sprint8/README.md)。

## 中身
| フォルダ | 役割 |
|---|---|
| `crates/cgroupfs` | `/sys/fs/cgroup` のファイルを読む・書く（Pod 探し、PSI の読み取り、memory.reclaim） |
| `crates/policy` | 「どの Pod から何MB追い出すか」の計算だけ。ファイルに触らないのでテストしやすい |
| `crates/memd` | コマンド本体（`meta.rs` は Pod の名前・名前空間・注釈を調べる部分、`report.rs` は段階3の報告） |
| `crates/report` | 段階3：報告の入れ物（CRD `NodeMemoryReport`）と節約額計算、空き枠判定（`admit.rs`、ADR-0016）、Extender スコア計算（`score.rs`、ADR-0017） |
| `crates/controller` | 段階3：`density-controller`。報告集計・Taint 制御（`--apply-taints`）・HTTP/Prometheus/`/extender/prioritize`（`http.rs`） |

外部ライブラリは kube-rs（Kubernetes の API）、tokio、serde_json です。

## 使い方（必ず VM の中で）
```bash
# VM に Rust を入れる（初回だけ）
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
. ~/.cargo/env

cd ~/mem-density/agent
cargo test                 # 単体テスト
cargo build --release
sudo ./target/release/memd observe   # Pod ごとの RAM・swap・zswap・PSI を表示（読むだけ）
sudo ./target/release/memd plan      # 追い出す量の見積もり（dry-run、何も書かない）
sudo ./target/release/memd run --once  # 1回だけ実際に追い出す（書く！VM の中だけで）
sudo ./target/release/memd run         # 5秒ごとにくり返す（Ctrl+C で止める）
```

**触らない Pod**：kube-system などの名前空間、注釈 `mem-density.io/reclaim: "off"` の Pod、名前が分からない Pod。
Pod の名前は kube-rs で Kubernetes の API から読みます（ノードの上では `export KUBECONFIG=/etc/rancher/k3s/k3s.yaml`）。
`KUBECTL=kubectl` を設定すると、従来どおり kubectl を呼ぶ方式になります。
Pod ごとに、一番多く使ったとき（memory.peak）の 30% までは RAM に残します。

## 段階2：余っている swap を貸す（`--lend-swap`、実験中）
設計は [ADR-0011](../docs/adr/0011-swap-lending.md)、VM での試し方は [lab/sprint9](../lab/sprint9/README.md)。
```bash
sudo ./target/release/memd run --lend-swap --state /root/swap-base.tsv   # 貸しながら追い出す
sudo ./target/release/memd restore --state /root/swap-base.tsv           # 貸した上限を、もとの値に戻す
```
- 貸す前の上限（もとの値）は `--state` のファイル（既定 `/run/mem-density/swap-base.tsv`）に残す。
- `memd run` を止める（Ctrl+C・SIGTERM）と、貸した上限をもとの値に戻してから終わる。`--lend-swap` なしで起動したときも戻す。
- `memd restore` は、`memd run --lend-swap` が動いている間に実行しても、5秒後に貸し直される。先に memd を止める。
- `memd restore` が書くのは `--root`（既定 `/sys/fs/cgroup`）の下だけ。DaemonSet の中では `--root /host/cgroup` を付ける。

## 自分で試せる小さな実験
1. `lab/sprint3/bench.sh` などで sandbox Pod を 14 個動かす。
2. 別のターミナルで `watch -n2 sudo ./target/release/memd plan` を実行。
3. **見どころ**：PSI が低い Pod ほど「追い出してよい量」が多く、PSI が 0.1% に近い Pod は 0 になる。
   ノード全体の PSI full が 5% を超えると、全部「停止」になる。これが「性能を守りながら詰め込む」仕組みの核心です。

## 段階3：節約額・Taint・Extender Score（`--report` と `density-controller`）
設計は [ADR-0015](../docs/adr/0015-cluster-controller.md)・[ADR-0016](../docs/adr/0016-scheduler-feedback.md)・[ADR-0017](../docs/adr/0017-scheduler-extender-score.md)、試し方は [lab/stage3](../lab/stage3/README.md)、コンテナイメージビルドは [Dockerfile](Dockerfile)。
```bash
# クラスタなしで、計算・検証だけ試す（自分の PC でも安全）
./.harness/check.sh            # リポジトリルートから clippy / test / simulate / JSON・スクリプト検証
cargo run -q -p density-controller -- simulate ../lab/stage3/sample-reports.json --node-price-month 6
# VM の中で：memd に自分のノードの状態を報告させる（NODE_NAME が要る。DaemonSet では自動で入る）
NODE_NAME=$(hostname) sudo -E ./target/release/memd run --lend-swap --report
```
