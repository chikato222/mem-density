#!/usr/bin/env bash
# set-zswap.sh — ADR-0006 で決めた zswap の設定を、今すぐ＋再起動後も有効にする。
# 使い方:  bash set-zswap.sh
set -eu
P=/sys/module/zswap/parameters
echo "== 変更前 =="; grep -H . $P/* 2>/dev/null | sed "s|$P/||"
# zpool を変えるには一度 zswap を止める（入っている分はそのまま残る）
echo 0 > $P/enabled
echo zsmalloc > $P/zpool          # 圧縮後のデータを詰めて置く方式。zbud（最大2倍）より高い圧縮率を活かせる
echo zstd     > $P/compressor     # 圧縮方式
echo 20       > $P/max_pool_percent  # zswap が使えるのは RAM の最大20%（既定値のまま明示）
[ -e $P/shrinker_enabled ] && echo Y > $P/shrinker_enabled   # 冷えた圧縮データはディスクの swap へ書き戻す
echo 1 > $P/enabled
# 再起動後も同じになるようにカーネル起動オプションへ
cat > /etc/default/grub.d/99-memlab.cfg <<'CFG'
GRUB_CMDLINE_LINUX_DEFAULT="$GRUB_CMDLINE_LINUX_DEFAULT zswap.enabled=1 zswap.compressor=zstd zswap.zpool=zsmalloc"
CFG
update-grub >/dev/null 2>&1 || true
echo "== 変更後 =="; grep -H . $P/* | sed "s|$P/||"
