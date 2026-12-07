# スプリント11：冷えた量を使って swap を貸す先を選ぶ

設計は [ADR-0012](../../docs/adr/0012-cold-memory-observation.md)。※ 必ず VM の中で（memd は memory.swap.max と、`--cold-aware` のとき `/sys/kernel/debug/lru_gen` に書く）。

## 0. ビルド
```bash
cd ~/mem-density && git fetch origin && git checkout claude/s11-cold-observe && git pull
cd agent && cargo test -q && cargo build --release
```

## 1. 1回だけ動かして、冷えた量が読めるか見る（sandbox 23個、約5分）
```bash
cd ~/mem-density/agent
./target/release/memd run --lend-swap --cold-aware --swap-reserve 0.05 --state /root/swap-base.tsv --once
```
JSON の `cold_known`（冷えた量が分かったコンテナ数）と `cold_mb`（その合計）、`cold_error` を見る。`cold_error` が出たら、その理由を報告して止める。
終わったら `./target/release/memd restore --state /root/swap-base.tsv`。

## 2. 比べる（約2時間。1回目は 2/5 で、原因を直したあとの再測定）
1回目（25cd7d1）は起動直後の「冷えた量 0」を hot と取り違えて貸さず、2/5・OOM 12 だった。直した版で測り直す。
3本つなぐ：(a) cold-aware 29 Pod ×5、(b) 冷えた量なし 30 Pod ×3、(c) cold-aware 30 Pod ×3。
```bash
cd ~/mem-density/lab/sprint6
A="--lend-swap --swap-reserve 0.05 --state /root/swap-base.tsv"
nohup bash -c "
  REQUEST=96Mi P_COLD=0.005 PODS=29 REPEATS=5 MODES=memd MEMD_ARGS='$A --cold-aware' RUN_ID=s11b-c29 bash compare.sh > /root/s11b-c29.log 2>&1
  REQUEST=96Mi P_COLD=0.005 PODS=30 REPEATS=3 MODES=memd MEMD_ARGS='$A' RUN_ID=s11b-p30 bash compare.sh > /root/s11b-p30.log 2>&1
  REQUEST=96Mi P_COLD=0.005 PODS=30 REPEATS=3 MODES=memd MEMD_ARGS='$A --cold-aware' RUN_ID=s11b-c30 bash compare.sh > /root/s11b-c30.log 2>&1
" > /root/s11b-all.log 2>&1 &
```
（下は 1回目の手順。参考）

## 2（1回目）. 比べる（29 Pod・約2時間）
```bash
cd ~/mem-density/lab/sprint6
nohup bash -c '
  REQUEST=96Mi P_COLD=0.005 PODS=29 REPEATS=5 MODES=memd MEMD_ARGS="--lend-swap --cold-aware --swap-reserve 0.05 --state /root/swap-base.tsv" RUN_ID=s11-cold bash compare.sh > /root/s11-cold.log 2>&1
  REQUEST=96Mi P_COLD=0.005 PODS=31 REPEATS=3 MODES=memd MEMD_ARGS="--lend-swap --cold-aware --swap-reserve 0.05 --state /root/swap-base.tsv" RUN_ID=s11-cold31 bash compare.sh > /root/s11-cold31.log 2>&1
' > /root/s11-all.log 2>&1 &
```
前の測定が終わってから次へ進む（1本につないである）。比べる相手は、スプリント10の「冷えた量なし・予備 5%」（29 Pod が 5/5 合格）。
見るもの：29 Pod の p99・PSI full・swap の残り最小が、冷えた量なしと比べてどうか、31 Pod が合格するか、`cold_mb` の推移。
