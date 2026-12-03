#!/usr/bin/env bash
# show-swap-limits.sh — swap-lab の各 Pod について、cgroup に書かれた
# メモリ上限(memory.max) と swap 上限(memory.swap.max) を表示し、公式の計算値と比べる。
# 使い方:  bash show-swap-limits.sh
set -euo pipefail
NS=${1:-swap-lab}
mem_total=$(awk '/MemTotal/{print $2*1024}' /proc/meminfo)
swap_total=$(awk '/SwapTotal/{print $2*1024}' /proc/meminfo)
mib() { [ "$1" = "max" ] && echo "無制限" || echo "$(( $1 / 1048576 ))MiB"; }
echo "ノードのメモリ: $(mib "$mem_total") / swap: $(mib "$swap_total")"
echo "公式: swap上限 = (メモリrequest ÷ ノードのメモリ) × Podが使えるswap"
echo
kubectl get pods -n "$NS" -o json | python3 -c '
import json,sys
for p in json.load(sys.stdin)["items"]:
    c=p["spec"]["containers"][0]
    req=c.get("resources",{}).get("requests",{}).get("memory","0")
    print(p["metadata"]["name"], p["metadata"]["uid"], p["status"].get("qosClass","?"), req)
' | while read -r name uid qos req; do
  dir=$(find /sys/fs/cgroup -maxdepth 4 -type d \( -name "*pod${uid//-/_}*" -o -name "*pod${uid}" \) 2>/dev/null | head -1)
  ctr=$(find "$dir" -mindepth 1 -maxdepth 1 -type d -name '*.scope' 2>/dev/null | while read -r d; do [ "$(cat "$d/memory.max")" != "max" ] || [ "$qos" = "BestEffort" ] && echo "$d"; done | tail -1)
  ctr=${ctr:-$(find "$dir" -mindepth 1 -maxdepth 1 -type d | tail -1)}
  req_b=$(python3 -c "import sys;u={'Ki':1024,'Mi':1024**2,'Gi':1024**3};s='$req';print(int(s[:-2])*u[s[-2:]] if s[-2:] in u else int(s))")
  expect=$(python3 -c "print(int($req_b/$mem_total*$swap_total))")
  [ "$qos" = "Burstable" ] || expect=0
  printf "%-11s QoS=%-10s request=%-6s memory.max=%-8s memory.swap.max=%-8s (計算値 約%s)\n" \
    "$name" "$qos" "$req" "$(mib "$(cat "$ctr/memory.max")")" "$(mib "$(cat "$ctr/memory.swap.max")")" "$(mib "$expect")"
done
echo
echo "※ 計算値とのずれは、システム用に予約された swap の分です。"
