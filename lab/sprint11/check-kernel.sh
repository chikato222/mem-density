#!/usr/bin/env bash
# check-kernel.sh — 「冷えたメモリ」を測る道具が、このノードのカーネルで使えるかを調べる（読むだけ。何も書かない）。
# ※ VM（memlab）の中で実行する。使い方: bash check-kernel.sh | tee /root/kernel-check.txt
# 見るもの（ADR-0012）:
#   1) MGLRU    … カーネルが「新しい順」にメモリを世代分けしている。cgroup ごとの世代の大きさが読めれば、冷えた量が分かる
#   2) idle page … ページごとに「最近触られたか」を調べる印。root で /sys/kernel/mm/page_idle が必要
#   3) DAMON    … カーネルのデータアクセス監視。冷えた領域を自動で見つけて、memory.reclaim の代わりに追い出すこともできる
#   4) eBPF     … BTF と bpf() が使えるか。Aya で自作の観測を書けるか
#   5) cgroup   … memory.stat の inactive/active と、workingset の数字（段階1でも読めている）
set -u
say() { printf '\n== %s ==\n' "$1"; }
cfg() { zcat /proc/config.gz 2>/dev/null || cat "/boot/config-$(uname -r)" 2>/dev/null; }
C=$(cfg)
say "カーネル"; uname -r
say "1) MGLRU（CONFIG_LRU_GEN）"
echo "$C" | grep -E '^CONFIG_LRU_GEN(_ENABLED|_STATS|_WALKS_MMU)?=' || echo "（設定ファイルから読めない）"
echo -n "/sys/kernel/mm/lru_gen/enabled = "; cat /sys/kernel/mm/lru_gen/enabled 2>/dev/null || echo "なし"
echo -n "debugfs lru_gen: "; ls /sys/kernel/debug/lru_gen 2>/dev/null && echo "あり" || echo "なし（debugfs を mount していないか、CONFIG_LRU_GEN_STATS なし）"
say "2) idle page tracking（CONFIG_IDLE_PAGE_TRACKING）"
echo "$C" | grep -E '^CONFIG_IDLE_PAGE_TRACKING=' || echo "（設定なし）"
ls -l /sys/kernel/mm/page_idle/bitmap 2>/dev/null || echo "/sys/kernel/mm/page_idle/bitmap なし"
say "3) DAMON"
echo "$C" | grep -E '^CONFIG_DAMON' || echo "（設定なし）"
ls /sys/kernel/mm/damon/admin 2>/dev/null && echo "DAMON の sysfs あり" || echo "DAMON の sysfs なし"
ls /sys/module/damon_reclaim/parameters 2>/dev/null | head -5
say "4) eBPF"
echo "$C" | grep -E '^CONFIG_(BPF_SYSCALL|DEBUG_INFO_BTF|BPF_JIT|KPROBES|FPROBE)=' || echo "（設定なし）"
ls -l /sys/kernel/btf/vmlinux 2>/dev/null || echo "/sys/kernel/btf/vmlinux なし"
echo -n "kernel.unprivileged_bpf_disabled = "; sysctl -n kernel.unprivileged_bpf_disabled 2>/dev/null || echo "?"
command -v bpftool >/dev/null && bpftool version | head -1 || echo "bpftool なし（Aya では不要）"
say "5) cgroup（sandbox が1つ以上動いているときに意味がある）"
# bench の sandbox の Pod を選ぶ（システム Pod ではなく）。kubectl で UID を調べ、cgroup のフォルダ名に合わせる
UID_=$(kubectl get pods -A -o jsonpath='{range .items[*]}{.metadata.name}{" "}{.metadata.uid}{"\n"}{end}' 2>/dev/null | awk '/^sandbox/ {print $2; exit}' | tr - _)
P=""
[ -n "$UID_" ] && P=$(ls -d /sys/fs/cgroup/kubepods.slice/kubepods-burstable.slice/kubepods-burstable-pod${UID_}.slice 2>/dev/null | head -1)
[ -n "$P" ] || P=$(ls -d /sys/fs/cgroup/kubepods.slice/kubepods-burstable.slice/kubepods-burstable-pod*.slice 2>/dev/null | head -1)
if [ -n "$P" ]; then echo "$P"; grep -E '^(anon|file|inactive_anon|active_anon|inactive_file|active_file|workingset_refault_anon|workingset_activate_anon|zswapped) ' "$P/memory.stat"; else echo "Pod なし（sandbox を1つ立ててから見る）"; fi
say "メモ"
echo "RAM: $(grep MemTotal /proc/meminfo)   swap: $(grep SwapTotal /proc/meminfo)"
