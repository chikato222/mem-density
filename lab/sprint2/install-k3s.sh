#!/usr/bin/env bash
# install-k3s.sh — memlab に k3s を入れ、Pod が swap を使える設定（LimitedSwap）にする。
# 必ず memlab（実験用WSL）の中で実行してください。
# 使い方:  bash install-k3s.sh
set -euo pipefail

echo "== 0. 前提チェック =="
[ "$(stat -fc %T /sys/fs/cgroup)" = "cgroup2fs" ] || { echo "cgroup v2 ではありません。スプリント1の手順3を先に。"; exit 1; }
[ "$(swapon --show --noheadings | wc -l)" -gt 0 ] || { echo "swap がありません。スプリント1の手順3を先に。"; exit 1; }
[ "$(ps -p 1 -o comm=)" = "systemd" ] || { echo "systemd が動いていません。"; exit 1; }
echo "OK"

echo "== 1. kubelet の追加設定（drop-in）を置く =="
# k3s は kubelet.conf.d/ の中のファイルを名前順に読み、後のものが前の設定を上書きする。
# 00-k3s-defaults.conf（k3s標準）の後に読まれるよう、10- で始める。
DROPIN=/var/lib/rancher/k3s/agent/etc/kubelet.conf.d
sudo mkdir -p "$DROPIN"
sudo tee "$DROPIN/10-swap.conf" >/dev/null <<'CONF'
apiVersion: kubelet.config.k8s.io/v1beta1
kind: KubeletConfiguration
# swap があっても kubelet を起動する（標準では swap があると起動を拒否する）
failSwapOn: false
memorySwap:
  # Burstable の Pod だけが、メモリ request に比例した量の swap を使える
  swapBehavior: LimitedSwap
CONF
cat "$DROPIN/10-swap.conf"

echo "== 2. k3s をインストール =="
curl -sfL https://get.k3s.io | INSTALL_K3S_CHANNEL=stable sh -s - --write-kubeconfig-mode 644

echo "== 3. ノードの準備ができるまで待つ =="
until kubectl get nodes 2>/dev/null | grep -q " Ready"; do sleep 3; done
kubectl get nodes -o wide

echo "== 4. 確認 =="
minor=$(kubectl version -o json | python3 -c 'import json,sys; print(int(json.load(sys.stdin)["serverVersion"]["minor"].rstrip("+")))')
if [ "$minor" -ge 34 ]; then echo "  [OK] Kubernetes 1.$minor（NodeSwap が使える版）"; else echo "  [NG] Kubernetes 1.$minor は古い"; fi
kubectl get --raw "/api/v1/nodes/$(hostname)/proxy/configz" \
  | python3 -c 'import json,sys; c=json.load(sys.stdin)["kubeletconfig"]; print("  failSwapOn:", c.get("failSwapOn")); print("  swapBehavior:", c.get("memorySwap",{}).get("swapBehavior"))'
echo
echo "failSwapOn: False / swapBehavior: LimitedSwap と出れば成功です。"
