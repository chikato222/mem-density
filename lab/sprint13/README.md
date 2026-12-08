# スプリント13：熱い Pod と冷えた Pod を混ぜたベンチ

設計は [ADR-0014](../../docs/adr/0014-mixed-bench.md)。※ 必ず VM の中で（memd は cgroup に書く）。

## 何が変わったか
| 変更 | ひとことで | なぜ |
|---|---|---|
| `bench.sh` が失敗・中断でも Pod を 0 に戻す | 失敗や Ctrl+C のとき、sandbox を片付けて終わる | 12/8 に、失敗した回の Pod が残ったまま電源を切り、次の起動でノードが詰まった |
| `compare.sh` も同様 | 終わり方にかかわらず memd を止め、reset-node.sh を呼ぶ | 同上 |
| `sandbox-hot.yaml`（新規）と `HOT_RATIO` | 冷えたメモリが少なく、ほぼ全部を触る「熱い Pod」を混ぜる | 今までのベンチは全 Pod が同じ形で、`--cold-aware` の出番がなかった |

## 熱い Pod とは
| | 冷えた Pod（今まで） | 熱い Pod（新） |
|---|---|---|
| 作業用メモリ（HOT） | 20MB | 60MB |
| めったに触らないメモリ（COLD） | 150MB | 30MB |
| COLD を触る確率 | P_COLD（0.005） | 0.05 |
| swap に出して困らない量 | 多い | ほとんどない |

`HOT_RATIO=0.4` なら、29 Pod のうち 12 個が熱い Pod、17 個が冷えた Pod。負荷は全部に同じペースで送る。

## 予想（測る前に書く）
- 熱い Pod は swap に出せる量が少ないので、swap を貸しても助からない。貸し先の順番が PSI だけだと、熱い Pod（PSI が高い）に swap が先に流れ、冷えた Pod に回らない。
- `--cold-aware` なら、冷えた量が少ない熱い Pod を後回しにするので、同じ swap でより多くの Pod が合格するはず。
- 外れたら（差がない・逆）、それも結果として書く。

## 0. 構文の確認（VM でなくてもよい）
```bash
cd ~/mem-density/lab && bash -n sprint3/bench.sh sprint6/compare.sh sprint4/reset-node.sh
```

## 1. 動作確認（5 Pod・約 5 分）
```bash
cd ~/mem-density/lab/sprint3
HOT_RATIO=0.4 REQUEST=96Mi P_COLD=0.005 SETTLE=30 bash bench.sh 5 30 20 s13-check
kubectl -n bench get pods -o wide     # sandbox 3 個 + sandbox-hot 2 個
tail -1 results/bench.jsonl           # "hot_pods": 2 が入っている
```
確認が終わったら `bash ../sprint4/reset-node.sh`。

## 2. 失敗しても片付くか（約 3 分）
```bash
cd ~/mem-density/lab/sprint3
( HOT_RATIO=0.4 REQUEST=96Mi SETTLE=60 bash bench.sh 5 30 20 s13-abort & sleep 40; kill $! )
sleep 20; kubectl -n bench get pods    # Pod が 0（残っていない）
```

## 3. 比べる（3 本、約 3〜4 時間）
`HOT_RATIO=0.4`、96Mi、`P_COLD=0.005`。Pod 数は 26・28・30 を各 3 回。
```bash
cd ~/mem-density/lab/sprint6
A="--lend-swap --swap-reserve 0.05 --state /root/swap-base.tsv"
nohup bash -c "
  HOT_RATIO=0.4 REQUEST=96Mi P_COLD=0.005 PODS='26 28 30' REPEATS=3 MODES='base memd' MEMD_ARGS='$A' RUN_ID=s13-mix bash compare.sh > /root/s13-mix.log 2>&1
  HOT_RATIO=0.4 REQUEST=96Mi P_COLD=0.005 PODS='26 28 30' REPEATS=3 MODES=memd MEMD_ARGS='$A --cold-aware' RUN_ID=s13-mixc bash compare.sh > /root/s13-mixc.log 2>&1
" > /root/s13-all.log 2>&1 &
```
- `s13-mix-base`：LimitedSwap だけ。`s13-mix-memd`：swap 貸し出し（PSI 順）。`s13-mixc-memd`：貸し出し＋冷えた量。
- 判定は今までと同じ（全 Pod Ready・エラー 0・OOM 0・再起動 0・p99 ≤ 100ms の中央値）。
- 終わったら必ず `kubectl -n bench get pods` で Pod が 0 か確かめてから、電源を切る。
- 結果の集計：`python3 ../sprint4/summarize.py ../sprint3/results/bench.jsonl s13-mix-memd`（ラベルごと）。
