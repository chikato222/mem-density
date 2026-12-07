#!/usr/bin/env bash
# verify-env.sh — 作り直した VM が、今までの測定と同じ条件になっているか確かめる（読むだけ）。
# 使い方（VM の中で）:  bash verify-env.sh
# 期待する値は、2026-12-07 時点の memlab（Hetzner CX23）の実測。変えたら ADR-0013 も直す。
EXPECT_KERNEL_PREFIX="6.8.0-"
EXPECT_K3S="v1.37.3+k3s1"
export KUBECONFIG=${KUBECONFIG:-/etc/rancher/k3s/k3s.yaml}
export PATH="$HOME/.cargo/bin:$PATH"
fail=0
ok()   { printf "  [OK]   %s\n" "$1"; }
ng()   { printf "  [NG]   %s\n" "$1"; fail=1; }
info() { printf "  [情報] %s\n" "$1"; }

echo "== カーネル（版が違うと測定結果を比べられないことがある）=="
k=$(uname -r); info "uname -r: $k"
case "$k" in "$EXPECT_KERNEL_PREFIX"*) ok "期待した系列（$EXPECT_KERNEL_PREFIX*）";; *) ng "期待は $EXPECT_KERNEL_PREFIX* 。測定結果は比べ直す";; esac

echo "== メモリと swap =="
mem_kb=$(awk '/MemTotal/{print $2}' /proc/meminfo); sw_kb=$(awk '/SwapTotal/{print $2}' /proc/meminfo)
info "RAM ${mem_kb} kB / swap ${sw_kb} kB"
[ "$mem_kb" -gt 3500000 ] && [ "$mem_kb" -lt 4200000 ] && ok "RAM は約 4GB（CX23）" || ng "RAM が約 4GB ではない（タイプは CX23）"
[ "$sw_kb" -gt 3700000 ] && [ "$sw_kb" -lt 4300000 ] && ok "swap は約 4GB" || ng "swap が約 4GB ではない"

echo "== zswap =="
P=/sys/module/zswap/parameters
for kv in enabled=Y compressor=zstd zpool=zsmalloc max_pool_percent=20; do
  k=${kv%%=*}; want=${kv#*=}; got=$(cat $P/$k 2>/dev/null)
  [ "$got" = "$want" ] && ok "$k=$got" || ng "$k=$got（期待 $want）"
done

echo "== cgroup v2 / PSI / MGLRU =="
[ "$(stat -fc %T /sys/fs/cgroup)" = cgroup2fs ] && ok "cgroup v2" || ng "cgroup v2 ではない"
[ -r /proc/pressure/memory ] && ok "PSI" || ng "PSI なし"
info "lru_gen: $(cat /sys/kernel/mm/lru_gen/enabled 2>/dev/null || echo なし)"

echo "== k3s / kubelet =="
v=$(k3s --version 2>/dev/null | head -1); info "$v"
case "$v" in *"$EXPECT_K3S"*) ok "k3s $EXPECT_K3S";; *) ng "k3s の版が違う（期待 $EXPECT_K3S）";; esac
kubectl get nodes 2>/dev/null | grep -q " Ready" && ok "ノード Ready" || ng "ノードが Ready でない"
cfg=$(kubectl get --raw "/api/v1/nodes/$(hostname)/proxy/configz" 2>/dev/null \
  | python3 -c 'import json,sys; c=json.load(sys.stdin)["kubeletconfig"]; print("%s %s" % (c.get("failSwapOn"), c.get("memorySwap",{}).get("swapBehavior")))' 2>/dev/null)
info "failSwapOn / swapBehavior: ${cfg:-読めない}"
[ "$cfg" = "False LimitedSwap" ] && ok "failSwapOn=false, LimitedSwap" || ng "期待は failSwapOn=false と LimitedSwap"

echo "== ビルド道具 =="
command -v gcc >/dev/null && ok "gcc $(gcc -dumpversion)" || ng "gcc なし"
if command -v rustc >/dev/null; then ok "$(rustc --version)"; else ng "rustc なし"; fi

echo
[ $fail -eq 0 ] && echo "全部そろっています。" || echo "[NG] があります。上を確認してください。"
exit $fail
