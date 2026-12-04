# memd（ノードエージェント、段階1）

Pod ごとのメモリを見て、冷えた部分を**先に**zswap / swap へ追い出すプログラムです。
設計は [ADR-0007](../docs/adr/0007-node-agent-mvp.md)。

## 中身
| フォルダ | 役割 |
|---|---|
| `crates/cgroupfs` | `/sys/fs/cgroup` のファイルを読む・書く（Pod 探し、PSI の読み取り、memory.reclaim） |
| `crates/policy` | 「どの Pod から何MB追い出すか」の計算だけ。ファイルに触らないのでテストしやすい |
| `crates/memd` | コマンド本体 |

外部ライブラリは今は使っていません（標準ライブラリだけ）。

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
```

## 自分で試せる小さな実験
1. `lab/sprint3/bench.sh` などで sandbox Pod を 14 個動かす。
2. 別のターミナルで `watch -n2 sudo ./target/release/memd plan` を実行。
3. **見どころ**：PSI が低い Pod ほど「追い出してよい量」が多く、PSI が 0.1% に近い Pod は 0 になる。
   ノード全体の PSI full が 5% を超えると、全部「停止」になる。これが「性能を守りながら詰め込む」仕組みの核心です。
