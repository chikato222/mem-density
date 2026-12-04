#!/usr/bin/env bash
# reset-node.sh — 測定の間にノードを「まっさら」に近づける。
# サンドボックス Pod を全部止め、ページキャッシュを捨て、swap に残った分を RAM に戻す。
set -eu
kubectl -n bench scale deployment sandbox --replicas=0 >/dev/null 2>&1 || true
kubectl -n bench wait --for=delete pod -l app=sandbox --timeout=120s >/dev/null 2>&1 || true
sync; echo 3 > /proc/sys/vm/drop_caches
swapoff -a && swapon -a        # swap に残っていた分を RAM に読み戻す（空きが十分あるときだけ安全）
sleep 5
