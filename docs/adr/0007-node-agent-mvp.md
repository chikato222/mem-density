# ADR-0007：段階1のノードエージェント「memd」は、PSIを見ながら memory.reclaim で少しずつ追い出す

- 状態：採用（2026-12-04）
- 段階：1（ノードエージェント MVP）

## 背景
段階0のベースライン（[結果](../../lab/sprint4/results-2026-12-04.md)）で分かったこと：
- swap なし（NoSwap）は 14 Pod が限界。17 Pod でノードごと止まる。
- LimitedSwap は 17 Pod でも p99 52ms で合格。ただし**メモリが足りなくなってから**慌てて退避するので、待ち時間（PSI）と p99 が急に悪くなる。
- 1 Pod あたり約190MBのうち、よく使う（HOT）のは 20MB だけ。残りの冷えた部分は**先に**zswap へ入れておけるはず。

## 決定
ノードごとに1つ動く常駐プログラム **memd**（Rust、カーネルのコードは書かない）を作る。

1. **観察**：各 Pod の cgroup から `memory.current` / `memory.stat` / `memory.pressure`（PSI）を読む。
2. **判断（ポリシー）**：Pod ごとに「どれだけ追い出してよいか」を決める。
   - 対象は **Burstable の Pod だけ**（LimitedSwap と同じ。Guaranteed と BestEffort は触らない）。
   - Pod の PSI some（avg10）が目標 **0.1%**（1秒あたり1ミリ秒だけ待たされる程度。Meta の Senpai と同じくらい慎重な値）より低いときだけ追い出す。目標に近いほど少なく。
   - 量は `memory.current × 2% × (1 − PSI/目標)`、1回最大 32MiB。小さすぎる Pod（64MiB未満）は対象外。
   - **ノード全体の PSI full が 5% 以上のときは全部止める**（ノードが苦しいときに追い打ちしない）。
   - 将来、Pod の注釈で「この Pod は触らないで」（opt-out）を指定できるようにする。
3. **実行**：Pod の cgroup の `memory.reclaim` に追い出すバイト数を書く。カーネルが冷えたページを zswap / swap へ移す。

これを数秒ごとに繰り返す（フィードバック制御）。Meta の Senpai / TMO と同じ考え方。

## 理由（初心者向け）
- **memory.reclaim は「今これだけ減らして」と頼むだけ**で、上限（memory.max）を変えない。Pod が急にメモリを必要としても OOM Kill されにくく、安全。
- **PSI を見ながら少しずつ**なので、追い出しすぎて遅くなったらすぐ止まる。p99 を守りながら密度を上げられる。
- **カーネルのコードを書かない**ので、本番ノードでも入れやすい。eBPF は段階2で足す。
- ポリシーを**純粋な計算（policy クレート）**に分けたので、本物の Linux なしで単体テストできる。

## 進め方（スプリント）
| スプリント | やること | 終わりの条件 |
|---|---|---|
| S5 | `memd observe`：読むだけ。VM で Pod ごとの数字が出る | ベンチ中の数字が metrics.py と一致 |
| S6 | `memd plan`：dry-run。何MB追い出すかを表示するだけ | 判断が妥当か目で確認 |
| S7 | `memd run`：実際に memory.reclaim に書く＋ベンチ | LimitedSwap と同じ Pod 数で p99・PSI が下がる／より多く載る |
| S8 | kube-rs で Pod の注釈を読む、DaemonSet にする | k3s 上で動く |

## トレードオフ・リスク
- 追い出したページをすぐ使うと、zswap から戻す待ちが出る（PSI に出る）。目標値と量は S7 のベンチで調整する。
- 2vCPU の小さい VM では zswap の圧縮そのものが CPU を食う。CPU 使用率も記録する。
- LimitedSwap の swap 上限（Pod ごと）は kubelet が決めるので、memd が追い出せるのもその範囲まで。足りなければ `memory.swap.max` を触ることを別の ADR で検討する。

## 追記（2026-12-04、S5 の結果から）
- S5 で VM 上の 14 Pod 負荷中に `memd observe` / `plan` を確認。ノード PSI は metrics.py と一致、Pod の UID も kubectl と一致。
- **S7 で実際に書く前にやること**：kube-system など**名前空間での除外**と opt-out 注釈（今は kube-system の Pod が「小さすぎる」という理由で偶然外れているだけ）。
- 1回の量（1 Pod 最大約4MB）は小さいので、間隔と step_ratio は S7 のベンチで調整する。
- observe に Pod 名を出す（kube-rs を入れる S8、または crictl で補う）。

## 見直す条件
- S7 のベンチで、LimitedSwap より良い数字が出ないとき
- PSI だけでは追い出しすぎを防げないと分かったとき（→ 段階2で eBPF によるページ単位の観察）
