#!/usr/bin/env bash
# bench.sh — サンドボックス Pod を N 個動かし、負荷をかけながらノードの状態を測る。
# 使い方:  bash bench.sh <Pod数> [測定秒数=60] [合計リクエスト/秒=20] [ラベル=なし]
# 混ぜる:  HOT_RATIO=0.4 bash bench.sh 29 ...   # Pod の 4 割を「熱い Pod」（sandbox-hot.yaml）にする（スプリント13）
# 例:      bash bench.sh 10            # 10 Pod で60秒測る
#          bash bench.sh 20 60 20 limitedswap
# 結果は results/bench.jsonl に1行ずつ追記されます（あとで表にします）。
set -eu
N=${1:?Pod数を指定してください}; DUR=${2:-60}; RATE=${3:-20}; LABEL=${4:-}
# SETTLE: 負荷をかける前に待つ秒数。FILL: 圧縮しやすいデータの中身（zero / text、sandbox_server.py 参照）
SETTLE=${SETTLE:-30}; FILL=${FILL:-zero}
# P_COLD: 1リクエストが冷えたメモリ（COLD）に触る確率（sandbox_server.py 参照）
P_COLD=${P_COLD:-0.02}
# REQUEST: 1 Pod の memory request（予約量）。小さくすると、スケジューラが多くの Pod を置ける
REQUEST=${REQUEST:-128Mi}
# HOT_RATIO: 全 Pod のうち「熱い Pod（冷えたメモリが少なく、ほぼ全部を触る）」の割合。0 なら従来どおり全部が冷えた量の多い Pod
HOT_RATIO=${HOT_RATIO:-0}
N_HOT=$(python3 -c 'import sys; print(round(int(sys.argv[1]) * float(sys.argv[2])))' "$N" "$HOT_RATIO"); N_COLD=$((N - N_HOT))
SEL='app in (sandbox,sandbox-hot)'
HERE=$(cd "$(dirname "$0")" && pwd); OUT="$HERE/results"; mkdir -p "$OUT"
TMP=$(mktemp -d); SAMPLER=
# 後片付け。ここで失敗しても ERR（＝失敗の記録）が起きないよう、先に ERR を外して、どの命令も必ず成功させる。
# 失敗や中断（Ctrl+C・kill）で終わるときは、Pod も 0 に戻す（残したまま電源を切ると、次の起動で全部が起き上がってノードが詰まる。スプリント13の教訓）。
# 成功したときは Pod を残す（従来どおり。次の reset-node.sh が片付ける）。
CHILD=
# 長く待つ命令（sleep・rollout status・負荷生成）は、裏で動かして wait で待つ。
# 前面で待っていると、kill（SIGTERM）の trap がその命令の終わりまで遅れ、Pod を残したまま最大5分待つことになる
run() { "$@" & CHILD=$!; local rc=0; wait "$CHILD" || rc=$?; CHILD=; return "$rc"; }
cleanup() {
  rc=$?; trap - ERR
  [ -z "$SAMPLER" ] || kill "$SAMPLER" 2>/dev/null || true
  if [ "$rc" -ne 0 ]; then
    kubectl -n bench scale deployment sandbox sandbox-hot --replicas=0 --request-timeout=30s >/dev/null 2>&1 || true
  fi
  rm -rf "$TMP"
}
trap cleanup EXIT
trap '[ -z "$CHILD" ] || kill "$CHILD" 2>/dev/null; exit 130' INT TERM

SWAP_BEHAVIOR=$(kubectl get --raw "/api/v1/nodes/$(hostname)/proxy/configz" \
  | python3 -c 'import json,sys; print(json.load(sys.stdin)["kubeletconfig"].get("memorySwap",{}).get("swapBehavior","NoSwap") or "NoSwap")')
# 失敗したときも「失敗した」という1行を結果に残す（判定で NG にするため）
fail() {
  python3 -c 'import json,sys,time; print(json.dumps({"time":time.strftime("%Y-%m-%dT%H:%M:%S"),"label":sys.argv[1],"swap_behavior":sys.argv[2],"pods_wanted":int(sys.argv[3]),"pods_ready":0,"restarts":0,"oom_killed":0,"errors":0,"failed":sys.argv[4]},ensure_ascii=False))' \
    "$LABEL" "${SWAP_BEHAVIOR:-unknown}" "$N" "$1" | tee -a "$OUT/bench.jsonl"
  exit 1
}
# fail() を通らずに途中で落ちたときも、失敗の1行を残す（落ちた回が記録から消えないように）
trap 'trap - ERR; fail "予期しないエラー（bench.sh の $LINENO 行目）"' ERR
# 開始前のノードの状態（前の実験で残った swap などを、あとで差し引くため）
python3 "$HERE/metrics.py" > "$TMP/before.json"

echo "== 1. サンドボックス Pod を $N 個にする =="
# 注：sandbox.yaml は replicas: 0 なので、毎回 Pod を全部作り直してから測る（前回の影響を残さない）
kubectl create namespace bench --dry-run=client -o yaml | kubectl apply -f - >/dev/null
kubectl -n bench create configmap sandbox-code --from-file="$HERE/sandbox_server.py" \
  --dry-run=client -o yaml | kubectl apply -f - >/dev/null
kubectl apply -f "$HERE/sandbox.yaml" >/dev/null
kubectl apply -f "$HERE/sandbox-hot.yaml" >/dev/null
kubectl -n bench set env deployment/sandbox FILL="$FILL" P_COLD="$P_COLD" >/dev/null
kubectl -n bench set env deployment/sandbox-hot FILL="$FILL" >/dev/null
kubectl -n bench set resources deployment/sandbox --requests=memory="$REQUEST" >/dev/null
kubectl -n bench set resources deployment/sandbox-hot --requests=memory="$REQUEST" >/dev/null
kubectl -n bench scale deployment sandbox --replicas="$N_COLD" >/dev/null
kubectl -n bench scale deployment sandbox-hot --replicas="$N_HOT" >/dev/null
# 全部が準備完了になるまで最大5分待つ（メモリ不足で起動できない Pod があっても先へ進む）
run kubectl -n bench rollout status deployment sandbox --timeout=300s || echo "  （一部の Pod が準備完了になりませんでした）"
[ "$N_HOT" -eq 0 ] || run kubectl -n bench rollout status deployment sandbox-hot --timeout=300s || echo "  （一部の熱い Pod が準備完了になりませんでした）"
kubectl get nodes 2>/dev/null | grep -q " Ready" || fail "node not ready"

echo "== 2. 落ち着くまで${SETTLE}秒待つ =="
run sleep "$SETTLE"

echo "== 3. ${DUR}秒間 測定（${RATE} req/s） =="
( while true; do python3 "$HERE/metrics.py"; sleep 5; done ) > "$TMP/metrics.jsonl" &
SAMPLER=$!
IPS=$(kubectl -n bench get pods --request-timeout=30s -l "$SEL" -o json | python3 -c '
import json,sys
for p in json.load(sys.stdin)["items"]:
    ok = any(c["type"]=="Ready" and c["status"]=="True" for c in p["status"].get("conditions",[]))
    if ok and p["status"].get("podIP"): print(p["status"]["podIP"])')
[ -n "$IPS" ] || fail "no ready pods"
run python3 "$HERE/loadgen.py" "$DUR" "$RATE" $IPS > "$TMP/load.json"
kill $SAMPLER 2>/dev/null || true; SAMPLER=

echo "== 4. まとめ =="
kubectl -n bench get pods -l "$SEL" -o json > "$TMP/pods.json"
python3 - "$TMP" "$N" "$LABEL" "$SWAP_BEHAVIOR" "$SETTLE" "$FILL" "$P_COLD" "$REQUEST" "$N_HOT" <<'PY' | tee -a "$OUT/bench.jsonl"
import json, sys, time
tmp, n, label, behavior = sys.argv[1], int(sys.argv[2]), sys.argv[3], sys.argv[4]
settle, fill, p_cold, request, n_hot = int(sys.argv[5]), sys.argv[6], float(sys.argv[7]), sys.argv[8], int(sys.argv[9])
ms = [json.loads(l) for l in open(f"{tmp}/metrics.jsonl") if l.strip()]
before = json.load(open(f"{tmp}/before.json"))
load = json.load(open(f"{tmp}/load.json"))
pods = json.load(open(f"{tmp}/pods.json"))["items"]
ready = sum(any(c["type"]=="Ready" and c["status"]=="True" for c in p["status"].get("conditions",[])) for p in pods)
restarts = sum(c.get("restartCount",0) for p in pods for c in p["status"].get("containerStatuses",[]))
oom = sum(1 for p in pods for c in p["status"].get("containerStatuses",[])
          for st in (c.get("lastState",{}), c.get("state",{}))
          if st.get("terminated",{}).get("reason")=="OOMKilled")
mx = lambda k: max((m[k] for m in ms), default=None)
print(json.dumps({"time": time.strftime("%Y-%m-%dT%H:%M:%S"), "label": label, "swap_behavior": behavior, "settle_s": settle, "fill": fill, "p_cold": p_cold, "request": request, "hot_pods": n_hot,
  "pods_wanted": n, "pods_ready": ready, "restarts": restarts, "oom_killed": oom,
  "used_mb_max": mx("used_mb"), "total_mb": ms[0]["total_mb"] if ms else None,
  "swap_mb_max": mx("swap_mb"), "swap_mb_before": before["swap_mb"],
  "swap_mb_added": (mx("swap_mb") or 0) - before["swap_mb"], "used_mb_before": before["used_mb"], "zswap_mb_max": mx("zswap_mb"), "zswapped_mb_max": mx("zswapped_mb"),
  "psi_some_max": mx("psi_some"), "psi_full_max": mx("psi_full"), **load}, ensure_ascii=False))
PY
