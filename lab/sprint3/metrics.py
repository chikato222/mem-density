"""metrics.py — ノードのメモリ状況を1回だけ測って、1行の JSON で出す。

used_mb     : 実際に使われているメモリ（MemTotal - MemAvailable）
swap_mb     : swap に退避されている量（zswap 内の分も含む）
zswap_mb    : zswap が圧縮して RAM に置いている量（圧縮後）
zswapped_mb : zswap に入っている元の量（圧縮前）
psi_some / psi_full : 直近10秒で「メモリ待ち」をしていた時間の割合（%）
"""
import json, time

m = {}
for line in open("/proc/meminfo"):
    k, v = line.split(":")
    m[k] = int(v.split()[0]) // 1024  # kB → MiB
psi = {}
for line in open("/proc/pressure/memory"):
    kind, *kv = line.split()
    psi[kind] = float(dict(x.split("=") for x in kv)["avg10"])
print(json.dumps({
    "t": round(time.time(), 1),
    "used_mb": m["MemTotal"] - m["MemAvailable"],
    "total_mb": m["MemTotal"],
    "swap_mb": m["SwapTotal"] - m["SwapFree"],
    "zswap_mb": m.get("Zswap", 0),
    "zswapped_mb": m.get("Zswapped", 0),
    "psi_some": psi.get("some", 0.0),
    "psi_full": psi.get("full", 0.0),
}))
