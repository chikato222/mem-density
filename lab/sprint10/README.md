# スプリント10：29 Pod の結果は偶然ではないか（再現性の確認）

スプリント9で、96Mi・memd（`--lend-swap --swap-reserve 0.05`）なら 29 Pod が 3/3 合格した（memd なしは 0/3）。
ただし 1回目の p99 が 80ms と合格線 100ms に近く、swap の残りも最小 281MB だった。回数を増やして、結果が揺れないかを確かめる。

**この手順書は Gemini CLI がそのまま実行できるように書いている。**

## 守ること（Gemini も人も）
- 実験は必ず VM（`ssh memlab`）の中で。WSL2 の上で memd や bench を動かさない。
- VM に認証情報（GitHub トークン、API キー、Hetzner の情報）を置かない・表示しない。
- このファイルに書いていないコマンド（パッケージの追加、ファイアウォール・ssh 設定の変更、VM の電源操作、`rm -rf` など）は実行しない。必要に見えたら止めて人に聞く。
- ノードが5分以上 kubectl に応答しなくなったら、その回で中断して報告する。
- 終わったら `memd restore` と sandbox 0 を確認する。

## 0. 準備（VM の中、約5分）
```bash
cd ~/mem-density && git fetch origin && git checkout main && git pull
cd agent && cargo test -q && cargo build --release
```

## 1〜3 の進め方：必ず前の測定が終わってから次へ
下の3つの `nohup ... &` は、起動したらすぐ戻ってくる。続けて起動すると、同じ sandbox と同じ `/root/swap-base.tsv` を取り合って測定が壊れる。
**1本につなげて**起動するか、各測定のあと `pgrep -f compare.sh` が何も出さなくなってから次へ進む。
```bash
# 1本につなげる例（前が終わってから次へ。失敗しても次へ進む）
cd ~/mem-density/lab/sprint6
nohup bash -c '
  REQUEST=96Mi P_COLD=0.005 PODS=29 REPEATS=5 MODES=memd MEMD_ARGS="--lend-swap --swap-reserve 0.05 --state /root/swap-base.tsv" RUN_ID=s10-r05 bash compare.sh > /root/s10-r05.log 2>&1
  REQUEST=96Mi P_COLD=0.005 PODS=29 REPEATS=3 MODES=memd MEMD_ARGS="--lend-swap --swap-reserve 0.10 --state /root/swap-base.tsv" RUN_ID=s10-r10 bash compare.sh > /root/s10-r10.log 2>&1
  REQUEST=96Mi P_COLD=0.005 PODS=29 REPEATS=2 MODES=base RUN_ID=s10-base bash compare.sh > /root/s10-base.log 2>&1
' > /root/s10-all.log 2>&1 &
```
（今回の実測は、この形で1本につないで実行した。以下の1〜3は、各測定の中身の説明。）

## 1. memd あり・予備 5% を 29 Pod で5回（約60分）
```bash
cd ~/mem-density/lab/sprint6
REQUEST=96Mi P_COLD=0.005 PODS="29" REPEATS=5 MODES=memd \
  MEMD_ARGS="--lend-swap --swap-reserve 0.05 --state /root/swap-base.tsv" RUN_ID=s10-r05 \
  nohup bash compare.sh > /root/s10-r05.log 2>&1 &
```
5秒ごとに `/proc/meminfo` の SwapFree・MemAvailable と、`/proc/vmstat` の oom_kill を記録しておく（スプリント9と同じやり方）。

## 2. memd あり・予備 10% を 29 Pod で3回（約35分）
予備を少し増やしても合格するかを見る（余裕のある設定が使えるか）。
```bash
REQUEST=96Mi P_COLD=0.005 PODS="29" REPEATS=3 MODES=memd \
  MEMD_ARGS="--lend-swap --swap-reserve 0.10 --state /root/swap-base.tsv" RUN_ID=s10-r10 \
  nohup bash compare.sh > /root/s10-r10.log 2>&1 &
```

## 3. memd なしを 29 Pod で2回（約25分）
前回 0/3 だったことの再確認。
```bash
REQUEST=96Mi P_COLD=0.005 PODS="29" REPEATS=2 MODES=base RUN_ID=s10-base \
  nohup bash compare.sh > /root/s10-base.log 2>&1 &
```

## 4. まとめる
`python3 ../sprint4/summarize.py ../sprint3/results/bench.jsonl <ラベル>` で RUN_ID ごとの中央値を出せる
（ラベルは `s10-r05-memd` のように `<RUN_ID>-<base か memd>`）。これを使って、RUN_ID ごとに次の表を作り、`lab/sprint10/results-YYYY-MM-DD.md` に書く。
| RUN_ID | 回 | p99 | 失敗 | PSI full（測定中の最大） | 貸した最大 | SwapFree 最小 | OOM Kill | 判定 |

合格は「p99 100ms 以下・失敗 0」。判定のまとめ：
- 予備 5% が 5/5（または 4/5 以上）合格なら、26 → 29 Pod は再現したとみなす。
- 予備 10% の合否で、既定値を見直すかを決める材料にする。
