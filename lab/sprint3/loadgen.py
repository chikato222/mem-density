"""loadgen.py — サンドボックス Pod 群に一定のペースでリクエストを送り、応答時間を測る。

使い方: python3 loadgen.py <秒数> <1秒あたりの合計リクエスト数> <PodIP> [<PodIP> ...]
出力 : 1行の JSON（p50/p95/p99 ミリ秒、エラー数など）

ポイント: 「前の応答を待ってから次を送る」方式だと、遅い応答があると送る数自体が減り、
遅さが数字に出にくくなる（coordinated omission）。ここでは決まった時刻に送り出し、
送り出す予定だった時刻から応答までを測る。
"""
import json, sys, time, threading, urllib.request
from concurrent.futures import ThreadPoolExecutor

dur, rate, ips = float(sys.argv[1]), float(sys.argv[2]), sys.argv[3:]
lat, errs, cold_hits = [], 0, 0
lock = threading.Lock()
TIMEOUT_S = 10

def one(ip, scheduled):
    global errs, cold_hits
    try:
        with urllib.request.urlopen(f"http://{ip}:8080/", timeout=TIMEOUT_S) as r:
            body = json.loads(r.read())
        ms = (time.perf_counter() - scheduled) * 1000
        with lock:
            lat.append(ms)
            cold_hits += body.get("cold", False)
    except Exception:
        # 失敗・タイムアウトも「10秒待たされた」として p99 に含める（外すと p99 が良く見えてしまう）
        with lock:
            errs += 1
            lat.append(TIMEOUT_S * 1000)

start = time.perf_counter()
n = int(dur * rate)
with ThreadPoolExecutor(max_workers=64) as ex:
    for i in range(n):
        t = start + i / rate
        while (d := t - time.perf_counter()) > 0:
            time.sleep(min(d, 0.01))
        ex.submit(one, ips[i % len(ips)], t)

lat.sort()
pct = lambda p: round(lat[min(len(lat) - 1, int(len(lat) * p))], 2) if lat else None
print(json.dumps({"requests": n, "ok": len(lat) - errs, "errors": errs, "cold_hits": cold_hits,
                  "p50_ms": pct(0.50), "p90_ms": pct(0.90), "p95_ms": pct(0.95), "p99_ms": pct(0.99),
                  "p999_ms": pct(0.999),
                  "max_ms": round(lat[-1], 2) if lat else None}))
