# ADR-0008：memd の安全装置（名前空間の除外・注釈によるオプトアウト）と、実際の追い出し（run）

- 状態：採用（2026-12-04）
- 段階：1（S6〜S7）

## 背景
S5 で memd が Pod ごとの数字を正しく読めることを確かめた（[結果](../../lab/sprint5/results-2026-12-04.md)）。
ただし kube-system の Pod が対象外になったのは「小さすぎる」という偶然の理由だけだった。
実際に `memory.reclaim` に書く前に、「触ってはいけない Pod」をはっきり外す仕組みが要る。

## 決定
1. **Pod の情報は `kubectl get pods -A -o json` で取る**（30秒ごと）。S8 で kube-rs に置き換える。
   cgroup のフォルダ名には UID しか無いので、名前空間・名前・注釈は Kubernetes に聞くしかない。
2. **触らない Pod**（ポリシーで判断。理由は Skip の Reason に出る）
   - `Excluded`：名前空間が kube-system / kube-public / kube-node-lease（`--exclude-ns` で追加可）、または**情報が取れない Pod**
   - `OptedOut`：注釈 `mem-density.io/reclaim: "off"`
   - `QosProtected` / `TooSmall` / `NodeUnderPressure` / `PodPressure`：ADR-0007 のまま
   - `BackingOff`：前回 `memory.reclaim` が失敗した Pod（swap の上限に届いた等）を6回（既定30秒）休ませる
3. **`memd run`**：5秒ごとに「読む → 決める → 書く」。1回の合計は 256MB まで。1回ごとに JSON を1行出す（ベンチで集計する）。
4. **比べ方**：`lab/sprint6/compare.sh` で「LimitedSwap だけ」と「LimitedSwap + memd」を**同じ条件で交互に**測る。
   memd は Pod が起動する前から動かす。負荷前の待ち時間（SETTLE）は両方 120 秒にそろえる。

## 理由（初心者向け）
- **分からないものには触らない（fail-safe）**。kubectl が一時的に失敗しても、知らない Pod を追い出すことはない。
- **注釈は Kubernetes の普通のやり方**。利用者は YAML に1行足すだけで、memd の設定ファイルを触らずに守る Pod を選べる。
- **kubectl を呼ぶのは仮の手段**。依存が少なく今日すぐ動く。重さ（30秒に1回の呼び出し）は MVP では問題にならない。

## トレードオフ・リスク
- kubectl を呼ぶたびに数十ミリ秒と少しのメモリを使う。S8 で kube-rs の watch に変えると無くなる。
- 30秒の間に作られた新しい Pod は「分からない」扱いで触らない（安全側）。
- ベースラインの SETTLE は 30 秒だったので、比較用のベースラインは 120 秒で取り直す（compare.sh が両方測る）。

## 追記（2026-12-04、レビューから）
- `run` は、ノードの PSI か Pod の一覧が読めない回を**何もせずに飛ばす**（以前は PSI を 0 と見なしていたので、ブレーキが効かない恐れがあった）。
- まだ無いもの：Pod ごとの「累計でどこまで追い出してよいか」の上限。今は LimitedSwap の swap 上限で止まる。compare.sh の結果を見て必要なら足す。

## 見直す条件
- compare.sh で memd の方が p99 や PSI が悪いとき → 量（--step-ratio）と目標値を調整、または ADR-0007 を見直す
