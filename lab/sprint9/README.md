# スプリント9：swap を貸して、Pod 密度が上がるかを見る

※ 必ず VM（memlab）の中で実行する。memd は memory.swap.max と memory.reclaim に書く。
設計は [ADR-0011](../../docs/adr/0011-swap-lending.md)。

## 0. ビルド
```bash
cd ~/mem-density && git fetch origin && git checkout claude/s9-swap-budget && git pull
cd agent && cargo test -q && cargo build --release
```

## 1. 小さな実験：上限は書き換えられるか、書き戻されないか（約10分）
sandbox を1つ立てて、コンテナの swap 上限を手で広げ、kubelet・containerd・systemd に戻されないかを見る。
```bash
# sandbox を1つ（lab/sprint3 の bench.sh と同じ Pod を使う。REQUEST=96Mi）
POD=$(ls -d /sys/fs/cgroup/kubepods.slice/kubepods-burstable.slice/kubepods-burstable-pod*.slice | head -1)
C=$(ls -d $POD/cri-containerd-*.scope | while read d; do [ "$(cat $d/memory.swap.max)" != max ] && echo $d; done | head -1)
cat $C/memory.swap.max                 # 約102MB（kubelet が付けた値）
echo $((200*1024*1024)) > $C/memory.swap.max
cat $C/memory.swap.max                 # 209715200 になる
sleep 120; cat $C/memory.swap.max      # 2分後も 209715200 のままか（kubelet が戻さないか）
systemctl daemon-reload; cat $C/memory.swap.max   # systemd が戻さないか
```
**結果（2026-12-07）**：kubelet・containerd は2分間戻さなかったが、`systemctl daemon-reload` で systemd が約103MB に戻した。
→ memd は systemd があるとき `systemctl set-property --runtime <scope> MemorySwapMax=…` で書くようにした。
また、戻されていたら次の回に書き直す（JSON の `swap_reverted`）。

### 1b. systemd 経由なら daemon-reload でも戻らないか（約5分）
```bash
UNIT=$(basename $C)
systemctl set-property --runtime $UNIT MemorySwapMax=$((200*1024*1024))
cat $C/memory.swap.max                 # 209715200
systemctl daemon-reload; cat $C/memory.swap.max   # 209715200 のままなら OK
systemctl set-property --runtime $UNIT MemorySwapMax=$(cat /root/orig-swapmax 2>/dev/null || echo 107937792)  # 戻す
```
戻されたら、そこで止めて報告する。

## 2. memd の貸し出しを1回だけ見る
```bash
cd ~/mem-density/agent
KUBECTL=kubectl ./target/release/memd run --lend-swap --state /root/swap-base.tsv --once
# JSON の swap_lent_mb / swap_raised を見る。貸したあと daemon-reload しても値が残るかも見る
systemctl daemon-reload; KUBECTL=kubectl ./target/release/memd run --lend-swap --state /root/swap-base.tsv --once
# 2回目の JSON で swap_reverted が 0 なら、systemd 経由の書き込みが効いている。終わったら戻す
./target/release/memd restore --state /root/swap-base.tsv
```

## 3. 密度の比較（約2.5時間）
base は前回（スプリント8、96Mi）と同じで、最大 26 Pod。memd は貸し出しあり。
```bash
cd ~/mem-density/lab/sprint6
REQUEST=96Mi P_COLD=0.005 PODS="26 29 32 35" REPEATS=3 \
  MEMD_ARGS="--lend-swap --state /root/swap-base.tsv" \
  nohup bash compare.sh > /root/compare-s9.log 2>&1 &
```
見るもの：memd ありで 29 Pod 以上が合格するか（p99 100ms 以下・失敗 0）、PSI full、`swap_lent_mb` の推移。
