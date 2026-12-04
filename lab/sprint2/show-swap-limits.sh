#!/usr/bin/env bash
# show-swap-limits.sh — swap-lab の各 Pod のアプリ用コンテナについて、cgroup に書かれた
# メモリ上限(memory.max) と swap 上限(memory.swap.max) を表示し、公式の計算値と比べる。
# 使い方:  bash show-swap-limits.sh [namespace]
#
# しくみ：各 Pod には「pause」（Pod の土台）とアプリの2つのコンテナがある。
# kubectl から アプリの containerID を取り、その ID を名前に含む cgroup フォルダを探して読む。
set -eu
NS=${1:-swap-lab}
kubectl get pods -n "$NS" -o json | python3 -c '
import json, sys, glob, os

def read(p):
    try: return open(p).read().strip()
    except OSError: return "?"

def mib(v):
    if v in ("max", "?"): return "無制限" if v == "max" else "?"
    return f"{int(v)//1048576}MiB"

def to_bytes(s):
    u = {"Ki":1024, "Mi":1024**2, "Gi":1024**3}
    return int(s[:-2])*u[s[-2:]] if s[-2:] in u else int(s or 0)

mem_total  = int(open("/proc/meminfo").read().split("MemTotal:")[1].split()[0]) * 1024
swap_total = int(open("/proc/meminfo").read().split("SwapTotal:")[1].split()[0]) * 1024
print(f"ノードのメモリ: {mem_total//1048576}MiB / swap: {swap_total//1048576}MiB")
print("公式: swap上限 = (メモリrequest ÷ ノードのメモリ) × Podが使えるswap\n")

for p in json.load(sys.stdin)["items"]:
    name = p["metadata"]["name"]; qos = p["status"].get("qosClass", "?")
    c = p["spec"]["containers"][0]
    req = c.get("resources", {}).get("requests", {}).get("memory", "0")
    st = (p["status"].get("containerStatuses") or [{}])[0]
    cid = st.get("containerID", "").split("://")[-1]
    dirs = [d for d in glob.glob("/sys/fs/cgroup/kubepods*/**/*" + cid + "*", recursive=True) if os.path.isdir(d)] if cid else []
    if not dirs:
        print(f"{name:<11} QoS={qos:<10} （cgroup が見つかりません。Pod が Running か確認してください）"); continue
    d = dirs[0]
    expect = int(to_bytes(req) / mem_total * swap_total) if qos == "Burstable" else 0
    mmax = mib(read(os.path.join(d, "memory.max")))
    smax = mib(read(os.path.join(d, "memory.swap.max")))
    scur = mib(read(os.path.join(d, "memory.swap.current")))
    print(f"{name:<11} QoS={qos:<10} request={req:<6} memory.max={mmax:<8} "
          f"memory.swap.max={smax:<8} (計算値 約{mib(str(expect))}) swap使用中={scur}")
print("\n※ 計算値とのずれは、システム用に予約された swap の分です。")
'
