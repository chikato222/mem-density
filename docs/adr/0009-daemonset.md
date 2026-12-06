# ADR-0009：memd を DaemonSet で常駐させ、Pod 情報は kube-rs で読み、Pod ごとに下限を設ける

- 状態：採用（2026-12-04）
- 段階：1（S8）

## 背景
S6〜S7 で memd が安全にメモリを減らせることは確かめた（[S7 結果](../../lab/sprint7/results-2026-12-04.md)）。
段階1を終えるには、本番と同じ形（各ノードに常駐）で動かす必要がある。残っていた課題：
- Pod 情報を `kubectl` を呼んで取っていた（コンテナの中に kubectl が無い、30秒ごとに重い）
- Pod ごとに「どこまで追い出してよいか」の下限が無かった（レビューの指摘）

## 決定
1. **Pod 情報は kube-rs** で API サーバーから直接読む。`NODE_NAME` があれば自分のノードの Pod だけ。
   `KUBECTL` 環境変数を設定したときだけ、従来の kubectl 方式（テストや切り分け用）。
2. **Pod ごとの下限**：`memory.peak`（その Pod が一番多く使ったときの量）の **30%** までは RAM に残す（理由 `AtFloor`）。
3. **DaemonSet**（`deploy/memd.yaml`）：
   - 権限は Pod の get/list だけ（ClusterRole）。
   - `/sys/fs/cgroup` を hostPath でマウントし、`privileged` で `memory.reclaim` に書く。
   - 自分の名前空間（mem-density）も除外する。
   - **段階1ではイメージを作らず、ノードに置いた実行ファイル（/opt/memd/memd）を借りる**。イメージ化は段階3。

## 理由（初心者向け）
- **DaemonSet は「各ノードに1つずつ」置く Kubernetes の標準の形**。ノードが増えても自動で増える。
- **privileged は強い権限**。ただし memd の仕事（cgroup のファイルに書く）はノードそのものを触る仕事なので避けられない。
  そのかわり Kubernetes への権限は「Pod を読む」だけに絞った。
- **イメージを作らない**のは、VM に docker もレジストリも無いため。動作確認を先にして、配布の形は後で整える。

## トレードオフ・リスク
- ノードの OS と同じ glibc のベースイメージ（ubuntu:24.04）が必要。ノードの OS が変わると動かない → 段階3で静的リンクのイメージにする。
- 下限 30% は仮の値。HOT の大きい Pod では足りない可能性がある（PSI のブレーキが先に効く想定）。

## 見直す条件
- DaemonSet の memd が、ノードの上で直接動かしたときと違う数字を出すとき

## 追記（2026-12-05）：swap の余地が無い Pod は触らない（SwapFull）
request を 96Mi に下げると、LimitedSwap の Pod ごとの swap 上限が約103MB に下がり、Pod はすでに上限近くまで swap を使っていた。
その状態で memory.reclaim に書くと、カーネルは無名メモリを swap に出せず、代わりに**ファイルキャッシュ（Python やライブラリのコード）を捨てる**（推定）。
すぐ読み直しになり、ノード全体の PSI full が 30〜40% になって p99 が 120〜350ms に悪化した。
→ `memory.swap.max − memory.swap.current` が 16MB 未満の Pod は触らない。1回の量も、その余地の半分までにする。

追記（2026-12-06）：VM で確かめると、LimitedSwap の swap 上限は Pod の cgroup ではなく**コンテナの cgroup（cri-containerd-*.scope）**に付いていた
（Pod の cgroup は max）。そのため最初の SwapFull は効いていなかった。Pod 直下のコンテナのうち上限があるものの「上限 − 使用量」を合計して判断するよう直した。

### 追記（2026-12-06）：起動直後の panic
kube-rs を `default-features = false` で入れたため、rustls が使う暗号方式（ring か aws-lc-rs）が1つも選ばれず、API サーバーにつなぐ前に panic していた。kube の `ring` 機能を足して直した。単体テストは通信しないので見逃していた。そのため、HTTPS クライアントを作るだけのテスト（`https_client_builds`）を足した。
