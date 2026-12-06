# 段階1 完了レポート：ノードエージェント MVP（2026-12-06）

## ひとことで
memd は「動く・安全・常駐できる」ところまで来た。メモリは 8〜13% 減らせたが、**載せられる Pod 数はまだ増やせていない**。
増えない理由は分かった（Pod ごとの swap 上限が壁）。これを段階2で崩す（[ADR-0010](adr/0010-stage1-close.md)）。

## 数字
| 指標 | 結果 | 出典 |
|---|---|---|
| メモリ削減 | 8〜13%（128Mi、17 Pod で −464MB、20 Pod で −297MB） | [スプリント7](../lab/sprint7/results-2026-12-04.md) |
| p99 | ほぼ同じ（17 Pod 28.8→28.8ms、20 Pod 23.2→33.5ms） | 同上 |
| ノードの苦しさ（PSI full） | ほぼ 0 に保つ（なしだと 0.9〜4.2） | [スプリント8](../lab/sprint8/results-2026-12-04.md) |
| Pod 密度 | 96Mi で なし 26 / あり 26（差なし） | [スプリント8（96Mi）](../lab/sprint8/results-2026-12-06.md) |
| memd 自身のコスト | メモリ約10MB、DaemonSet で再起動 0 | 同上 |

参考：段階0のベースラインは NoSwap 14 Pod / LimitedSwap 17 Pod。LimitedSwap と request の見直しで 26 Pod まで来ている。

## memd がしていること（初心者向け）
5秒ごとに次をくり返す。
1. **読む**：各 Pod の箱（cgroup）から、使用メモリ・最大使用量・swap の残り・待ち時間（PSI）を読む。
2. **決める**：「待たされていない Pod から、少しずつ」追い出す量を決める。次の Pod には触らない。
   - Guaranteed の Pod、kube-system など、注釈 `mem-density.io/reclaim: "off"` の Pod
   - 最大使用量の 30% を下回りそうな Pod
   - swap が満杯の Pod（SwapFull）
   - ノード全体が苦しいとき
3. **書く**：`memory.reclaim` に追い出す量を書く。失敗した Pod はしばらく休ませる。

## 段階1で分かった大事なこと
1. **LimitedSwap の swap 上限は、Pod の箱ではなくコンテナの箱に付く**。Pod の箱だけ見ると「上限なし」に見える。
2. **swap 満杯の Pod から追い出すと、ファイルキャッシュ（プログラム本体など）が捨てられて遅くなる**。触らないのが正解。
3. **LimitedSwap ではカーネルが Pod を swap 上限まで追い出しきる**。だから上限の中で回収を頑張っても密度は増えない。上限の配り方を変える必要がある。

## 自分で試せる小さな実験：swap 上限はどこにある？
VM の中で、sandbox Pod を1つ選んで次を実行する（読むだけ）。
```bash
POD=$(ls -d /sys/fs/cgroup/kubepods.slice/kubepods-burstable.slice/kubepods-burstable-pod*.slice | head -1)
cat $POD/memory.swap.max                     # Pod の箱：max（上限なし）と出る
cat $POD/cri-containerd-*.scope/memory.swap.max  # コンテナの箱：数字（約102MB）が出る
cat $POD/cri-containerd-*.scope/memory.swap.current  # 今使っている量。上限とほぼ同じなら満杯
```

## 段階2への持ち越し
- Pod ごとの swap 上限を、冷えたメモリの量に応じて配り直す（段階2の最初の課題）。
- eBPF（Aya）で「どのメモリが冷えているか」を観測する。
- 冷えたメモリが多い作業（待ち時間の長いエージェント sandbox）でも測る。
- 1回のリクエスト数を増やして p99.9 のぶれを小さくする。
- request 128Mi での FILL=text（ファイルキャッシュが多い場合）の比較。
