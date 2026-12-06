"""summarize.py — bench.jsonl から、条件ごとの中央値の表と「最大密度」を出す。

使い方: python3 summarize.py <bench.jsonl> <ラベル(RUN_ID)> [p99の上限ms=100]
最大密度（ADR-0005）: 全 Pod 準備完了・エラー0・OOMKilled 0・再起動0・p99 ≤ 上限 を満たす最大の Pod 数。
各条件は繰り返しの**中央値**で判定する（ただし失敗は1回でもあれば不合格）。
"""
import json, sys, statistics
from collections import defaultdict

path, label = sys.argv[1], sys.argv[2]
slo = float(sys.argv[3]) if len(sys.argv) > 3 else 100.0
rows = [json.loads(l) for l in open(path) if l.strip()]
rows = [r for r in rows if r.get("label") == label]
g = defaultdict(list)
for r in rows:
    g[(r["swap_behavior"], r["pods_wanted"])].append(r)

def med(rs, k):
    rs = [r for r in rs if not r.get("failed")]
    v = [r[k] for r in rs if r.get(k) is not None]
    return round(statistics.median(v), 1) if v else None

def row_fails(r):
    k = r.get("errors", 0) + r.get("oom_killed", 0) + r.get("restarts", 0) + (r["pods_wanted"] - r.get("pods_ready", 0))
    # failed が付いた回（bench の途中失敗や、compare.sh で memd が途中で止まった回）は、
    # 数値が正常に見えても最低1件の失敗として数える。中央値から外すだけだと、残りの回だけで OK になってしまうため
    return max(k, 1) if r.get("failed") else k

print(f"# ベースライン（{label}、各条件の中央値、p99 上限 {slo:.0f}ms）\n")
print("| swap | Pod | 回数 | Ready | 使用MB | swap増MB | zswap前MB | zswap後MB | PSI full | p50 ms | p90 ms | p99 ms | p99.9 ms | 失敗 | 判定 |")
print("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|")
best = {}
for (b, n), rs in sorted(g.items()):
    fails = sum(row_fails(r) for r in rs)
    p99 = med(rs, "p99_ms")
    ok = fails == 0 and p99 is not None and p99 <= slo
    if ok: best[b] = max(best.get(b, 0), n)
    print(f"| {b} | {n} | {len(rs)} | {med(rs,'pods_ready')} | {med(rs,'used_mb_max')} | {med(rs,'swap_mb_added')} | "
          f"{med(rs,'zswapped_mb_max')} | {med(rs,'zswap_mb_max')} | {med(rs,'psi_full_max')} | {med(rs,'p50_ms')} | {med(rs,'p90_ms')} | "
          f"{p99} | {med(rs,'p999_ms')} | {fails} | {'OK' if ok else 'NG'} |")
print("\n## 最大密度（合格した最大の Pod 数）\n")
for b in sorted({b for b, _ in g}):
    print(f"- {b}: {best.get(b, 0)} Pod")
