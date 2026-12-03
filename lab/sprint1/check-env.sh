#!/usr/bin/env bash
# check-env.sh — 実験用Ubuntu（memlab）が、メモリ実験に必要な機能を持っているか確かめる。
# 何も変更しない「読むだけ」のスクリプトです。何度実行しても安全です。
# 使い方:  bash check-env.sh

ok()   { printf "  [OK]   %s\n" "$1"; }
ng()   { printf "  [NG]   %s\n" "$1"; }
info() { printf "  [情報] %s\n" "$1"; }

echo "== 1. カーネル =="
info "カーネル: $(uname -r)"
if grep -qi microsoft /proc/version; then info "WSL2のカーネルで動いています"; fi

echo "== 2. cgroup v2（Podごとのメモリ上限・統計の土台） =="
fstype=$(stat -fc %T /sys/fs/cgroup 2>/dev/null)
if [ "$fstype" = "cgroup2fs" ]; then
  ok "cgroup v2 だけで動いています（unified）"
  info "使えるコントローラ: $(cat /sys/fs/cgroup/cgroup.controllers)"
  grep -qw memory /sys/fs/cgroup/cgroup.controllers && ok "memory コントローラあり" || ng "memory コントローラがありません"
else
  ng "cgroup v2 だけになっていません（種類: $fstype）→ README の手順2を参照"
fi

echo "== 3. PSI（メモリ不足で待たされた時間の計測） =="
if [ -r /proc/pressure/memory ]; then
  ok "PSI が使えます"; sed 's/^/         /' /proc/pressure/memory
else
  ng "PSI が使えません（/proc/pressure/memory がない）"
fi

echo "== 4. swap（メモリをディスクに退避する場所） =="
if [ "$(swapon --show --noheadings | wc -l)" -gt 0 ]; then
  ok "swap が有効です"; swapon --show | sed 's/^/         /'
else
  ng "swap がありません → README の手順3を参照"
fi
info "swappiness（swapの使いやすさ 0〜200）: $(cat /proc/sys/vm/swappiness)"

echo "== 5. zswap（退避する前にメモリ内で圧縮する仕組み） =="
if [ -d /sys/module/zswap ]; then
  ok "zswap がカーネルに入っています"
  info "有効か: $(cat /sys/module/zswap/parameters/enabled)  圧縮方式: $(cat /sys/module/zswap/parameters/compressor 2>/dev/null)"
else
  ng "zswap がカーネルに入っていません（WSL標準カーネルでは無いことがあります）"
fi
if grep -q zram /proc/modules 2>/dev/null || [ -e /sys/class/zram-control ]; then
  info "代わりに zram は使えそうです"
fi

echo "== 6. systemd（k3s を常駐させるのに必要） =="
if [ "$(ps -p 1 -o comm=)" = "systemd" ]; then ok "systemd が動いています"; else ng "systemd が動いていません → /etc/wsl.conf に [boot] systemd=true"; fi

echo "== 7. メモリの総量（.wslconfig の上限） =="
free -h | sed 's/^/         /'

echo
echo "結果をすべてコピーして、スレッドに貼ってください。"
