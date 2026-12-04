#!/usr/bin/env bash
# set-swap-behavior.sh — kubelet の swap の扱いを切り替え、k3s を再起動して確認する。
# 使い方:  bash set-swap-behavior.sh NoSwap        # Pod は swap を使えない（swap 導入前の普通の k8s）
#          bash set-swap-behavior.sh LimitedSwap   # Kubernetes 標準の swap
set -eu
B=${1:?NoSwap か LimitedSwap を指定}
[ "$B" = NoSwap ] || [ "$B" = LimitedSwap ] || { echo "NoSwap か LimitedSwap"; exit 1; }
F=/var/lib/rancher/k3s/agent/etc/kubelet.conf.d/10-swap.conf
cat > "$F" <<CONF
apiVersion: kubelet.config.k8s.io/v1beta1
kind: KubeletConfiguration
failSwapOn: false
memorySwap:
  swapBehavior: $B
CONF
systemctl restart k3s
# 再起動直後は古い Ready 表示や 502 が返ることがあるので、設定値が読めるまで最大3分くり返し確かめる
for i in $(seq 1 36); do
  sleep 5
  got=$(kubectl get --raw "/api/v1/nodes/$(hostname)/proxy/configz" 2>/dev/null \
    | python3 -c 'import json,sys; print(json.load(sys.stdin)["kubeletconfig"].get("memorySwap",{}).get("swapBehavior") or "NoSwap")' 2>/dev/null) || got=""
  if [ "$got" = "$B" ] && kubectl get nodes 2>/dev/null | grep -q " Ready"; then
    echo "swapBehavior: $got"; exit 0
  fi
done
echo "切り替えを確認できませんでした（最後の値: ${got:-なし}）"; exit 1
