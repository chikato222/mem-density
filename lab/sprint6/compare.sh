#!/usr/bin/env bash
# compare.sh — 「LimitedSwap だけ」と「LimitedSwap + memd」を同じ条件で交互に測って比べる（スプリント6〜7）。
# ※ 必ず VM の中で実行する。memd は実際に memory.reclaim へ書く。
# 使い方:  bash compare.sh                                  # 既定：Pod 17 20 23、各3回、SETTLE 120秒、FILL zero
#          PODS="20" REPEATS=1 FILL=text bash compare.sh      # 一部だけ
#          MEMD_ARGS="--step-ratio 0.05" bash compare.sh      # memd のつまみを変える
#          MODES=memd bash compare.sh                         # memd ありだけ（base の結果がもうあるとき）
# 結果:    ../sprint3/results/bench.jsonl（ラベル <RUN_ID>-base / <RUN_ID>-memd）と results/memd-*.jsonl
set -eu
HERE=$(cd "$(dirname "$0")" && pwd); S4="$HERE/../sprint4"; BENCH="$HERE/../sprint3/bench.sh"
PODS=${PODS:-"17 20 23"}; REPEATS=${REPEATS:-3}; MODES=${MODES:-"base memd"}
export SETTLE=${SETTLE:-120} FILL=${FILL:-zero} P_COLD=${P_COLD:-0.02} REQUEST=${REQUEST:-128Mi} HOT_RATIO=${HOT_RATIO:-0}
MEMD=${MEMD:-$HERE/../../agent/target/release/memd}; MEMD_ARGS=${MEMD_ARGS:-}
RUN_ID=${RUN_ID:-cmp-$(date +%Y%m%d-%H%M)}
OUT="$HERE/results"; mkdir -p "$OUT"
[ -x "$MEMD" ] || { echo "memd がありません: $MEMD（agent で cargo build --release）"; exit 1; }
MEMD_PID=; BENCH_PID=
# 終わり方にかかわらず（失敗・Ctrl+C・kill でも）memd を止め、ベンチの Pod を 0 に戻す。
# 残したまま VM の電源を切ると、次の起動で k3s が全部を起こし直してノードが詰まる（スプリント13の教訓）
cleanup() {
  rc=$?
  [ -z "$BENCH_PID" ] || kill "$BENCH_PID" 2>/dev/null || true
  [ -z "$MEMD_PID" ] || kill "$MEMD_PID" 2>/dev/null || true
  [ "$rc" -eq 0 ] || bash "$S4/reset-node.sh" || true
}
trap cleanup EXIT
trap 'exit 130' INT TERM   # 前面で待たず、bench.sh は裏で動かして wait する（kill の trap がすぐ動くように）
echo "RUN_ID=$RUN_ID  MODES=$MODES  SETTLE=$SETTLE  FILL=$FILL  P_COLD=$P_COLD  REQUEST=$REQUEST  HOT_RATIO=$HOT_RATIO  MEMD_ARGS=$MEMD_ARGS"

bash "$S4/set-swap-behavior.sh" LimitedSwap
for n in $PODS; do
  for r in $(seq 1 "$REPEATS"); do
    # 順番の影響を減らすため、回ごとに base と memd の順を入れ替える
    if [ $((r % 2)) -eq 1 ]; then order="base memd"; else order="memd base"; fi
    for mode in $order; do
      case " $MODES " in *" $mode "*) ;; *) continue ;; esac
      echo "######## $mode / $n Pod / $r 回目 ########"
      bash "$S4/reset-node.sh"
      if [ "$mode" = memd ]; then
        # Pod を作る前から memd を動かしておく（本番でも常駐しているので）
        KUBECTL="${KUBECTL:-kubectl}" "$MEMD" run $MEMD_ARGS > "$OUT/memd-$RUN_ID-$n-$r.jsonl" 2> "$OUT/memd-$RUN_ID-$n-$r.err" &
        MEMD_PID=$!
      fi
      bash "$BENCH" "$n" 60 20 "$RUN_ID-$mode" & BENCH_PID=$!
      wait "$BENCH_PID" || echo "  （この回は失敗。続けます）"
      BENCH_PID=
      if [ -n "$MEMD_PID" ]; then
        # memd が測定の途中で止まっていたら、その回は「memd あり」と言えないので無効にする
        if ! kill -0 "$MEMD_PID" 2>/dev/null; then
          rc=0; wait "$MEMD_PID" 2>/dev/null || rc=$?
          echo "  memd が途中で止まっていました（終了コード $rc）。この回は無効です"
          # その回の結果（最後の1行）に failed を付けて、summarize.py が中央値から外し「失敗」と数えるようにする
          python3 - "$HERE/../sprint3/results/bench.jsonl" "$RUN_ID-$mode" "$n" "$rc" <<'PY2'
import json, sys
path, label, n, rc = sys.argv[1], sys.argv[2], int(sys.argv[3]), sys.argv[4]
lines = open(path).read().splitlines()
for i in range(len(lines) - 1, -1, -1):
    r = json.loads(lines[i])
    if r.get("label") == label and r.get("pods_wanted") == n:
        r["failed"] = r.get("failed") or f"memd exited (rc={rc})"
        lines[i] = json.dumps(r, ensure_ascii=False)
        break
open(path, "w").write("\n".join(lines) + "\n")
PY2
        else
          kill "$MEMD_PID" 2>/dev/null || true; wait "$MEMD_PID" 2>/dev/null || true
        fi
        MEMD_PID=
      fi
    done
  done
done
bash "$S4/reset-node.sh"
for mode in base memd; do
  echo "==== $mode ===="
  python3 "$S4/summarize.py" "$HERE/../sprint3/results/bench.jsonl" "$RUN_ID-$mode"
done
python3 "$HERE/memd-stats.py" "$OUT"/memd-"$RUN_ID"-*.jsonl
