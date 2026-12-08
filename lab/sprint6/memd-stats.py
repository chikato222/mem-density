"""memd-stats.py — memd run のログ（1回ごとの JSON 行）を集計する。
使い方: python3 memd-stats.py results/memd-*.jsonl
"""
import json, sys
from collections import Counter

for path in sys.argv[1:]:
    rows = [json.loads(l) for l in open(path) if l.startswith("{")]
    if not rows:
        print(f"{path}: 記録なし"); continue
    skips = Counter()
    for r in rows:
        skips.update(r.get("skips", {}))
    # 行の種類によって項目がない（貸し出しのイベント行など）。無い項目は 0 として数える
    total = sum(r.get("reclaimed_mb", 0) for r in rows)
    failed = sum(r.get("pods_failed", 0) for r in rows)
    paused = sum(1 for r in rows if r.get("skips", {}).get("NodeUnderPressure"))
    print(f"{path.split('/')[-1]}: {len(rows)}回, 追い出し合計 {total:.0f}MB, 失敗 {failed}, "
          f"ノードが苦しくて休んだ回 {paused}, 見送り理由 {dict(skips)}")
