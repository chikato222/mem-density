#!/usr/bin/env bash
# sweep.sh — 「swap の扱い × Pod 数 × 繰り返し」をまとめて測る（スプリント4のベースライン）。
# 使い方:  bash sweep.sh                    # 既定：NoSwap と LimitedSwap、Pod 8/11/14/17、各3回（約70分）
#          BEHAVIORS="LimitedSwap" PODS="10 14" REPEATS=1 bash sweep.sh   # 一部だけ
# 結果:    ../sprint3/results/bench.jsonl に追記。最後に summarize.py で表にする。
set -eu
HERE=$(cd "$(dirname "$0")" && pwd); BENCH="$HERE/../sprint3/bench.sh"
BEHAVIORS=${BEHAVIORS:-"NoSwap LimitedSwap"}; PODS=${PODS:-"8 11 14 17"}; REPEATS=${REPEATS:-3}
RUN_ID=${RUN_ID:-baseline-$(date +%Y%m%d-%H%M)}
echo "RUN_ID=$RUN_ID"
for b in $BEHAVIORS; do
  bash "$HERE/set-swap-behavior.sh" "$b"
  for n in $PODS; do
    for r in $(seq 1 "$REPEATS"); do
      echo "######## $b / $n Pod / $r 回目 ########"
      bash "$HERE/reset-node.sh"
      bash "$BENCH" "$n" 60 20 "$RUN_ID" || echo "  （この回は失敗。続けます）"
    done
  done
done
bash "$HERE/reset-node.sh"
bash "$HERE/set-swap-behavior.sh" LimitedSwap   # 元に戻す
python3 "$HERE/summarize.py" "$HERE/../sprint3/results/bench.jsonl" "$RUN_ID"
