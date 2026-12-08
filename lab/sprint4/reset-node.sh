#!/usr/bin/env bash
# reset-node.sh — 測定の間にノードを「まっさら」に近づける。
# サンドボックス Pod を全部止め、ページキャッシュを捨て、（安全なときだけ）swap に残った分を RAM に戻す。
set -u
kubectl -n bench scale deployment sandbox sandbox-hot --replicas=0 >/dev/null 2>&1 || true
# 1) Pod が消えるのを最大3分待つ。残っていたら強制削除
if ! kubectl -n bench wait --for=delete pod -l 'app in (sandbox,sandbox-hot)' --timeout=180s >/dev/null 2>&1; then
  echo "  Pod が消えないので強制削除します"
  kubectl -n bench delete pod -l 'app in (sandbox,sandbox-hot)' --grace-period=0 --force >/dev/null 2>&1 || true
fi
# 2) プロセスが本当に消えたか確認（メモリ不足で詰まると Pod 表示が消えてもプロセスが残ることがある）
for _ in $(seq 1 30); do pgrep -f sandbox_server.py >/dev/null || break; sleep 2; done
if pgrep -f sandbox_server.py >/dev/null; then
  echo "  残ったサンドボックスのプロセスを止めます"; pkill -9 -f sandbox_server.py || true; sleep 3
fi
sync; echo 3 > /proc/sys/vm/drop_caches
# 3) swap を空にするのは、空きメモリが「swap 使用量 + 500MB」以上あるときだけ（足りないと swapoff 自体が OOM になる）
avail=$(awk '/MemAvailable/{print int($2/1024)}' /proc/meminfo)
used=$(awk '/SwapTotal/{t=$2}/SwapFree/{f=$2}END{print int((t-f)/1024)}' /proc/meminfo)
if [ "$avail" -gt $((used + 500)) ]; then
  swapoff -a && swapon -a
else
  echo "  空きメモリ ${avail}MB が足りないので swap は空にしません（swap 使用 ${used}MB）"
fi
sleep 5
