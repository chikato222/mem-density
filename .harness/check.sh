#!/usr/bin/env bash
# リポジトリ固有の決定論的検証ハーネス（~/scripts/check.sh から自動委譲される）。
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
cd "$ROOT_DIR"

echo "==> [1/7] cargo clippy (workspace)"
(cd agent && cargo clippy --workspace --all-targets -- -D warnings)

echo "==> [2/7] cargo test (workspace)"
(cd agent && cargo test --workspace)

echo "==> [3/7] density-controller simulate smoke checks"
(cd agent && cargo run -q -p density-controller -- simulate ../lab/stage3/sample-reports.json --node-price-month 6 >/dev/null)
MODEL_OUT="$(cd agent && cargo run -q -p density-controller -- simulate ../lab/stage3/bench-model-reports.json)"
grep -qE '^bench-26pods[[:space:]]+-[[:space:]]+open[[:space:]]+3[[:space:]]+.*3/10' <<<"$MODEL_OUT"
grep -qE '^bench-29pods[[:space:]]+[^[:space:]]+[[:space:]]+no-slots[[:space:]]+0[[:space:]]+.*0/10' <<<"$MODEL_OUT"

echo "==> [4/7] JSON syntax validation"
while IFS= read -r jf; do
  python3 -m json.tool "$jf" >/dev/null
done < <(git ls-files --cached --others --exclude-standard 'deploy/*.json' 'deploy/**/*.json' 'lab/stage3/*.json')

echo "==> [5/7] Shell syntax & script shellcheck"
while IFS= read -r sf; do
  bash -n "$sf"
done < <(git ls-files --cached --others --exclude-standard '*.sh')
if command -v shellcheck >/dev/null 2>&1; then
  shellcheck .harness/check.sh deploy/monitoring/check-promrules.sh
fi

echo "==> [6/7] Helm chart lint & template matrix"
if command -v helm >/dev/null 2>&1; then
  helm lint charts/mem-density
  helm lint charts/mem-density \
    --set controller.applyTaints=true \
    --set vap.enabled=true \
    --set monitoring.serviceMonitor.enabled=true \
    --set monitoring.prometheusRule.enabled=true \
    --set networkPolicy.enabled=true \
    --set 'networkPolicy.controlPlaneCidrs[0]=10.0.0.10/32'

  HELM_DEFAULT="$(helm template mem-density charts/mem-density --include-crds)"
  if grep -qE 'resources: \["nodes"\]|- "nodes"|clear-taints|ValidatingAdmissionPolicy' <<<"$HELM_DEFAULT"; then
    echo "ERROR: Default dry-run Helm render must not include nodes RBAC, clear-taints hook, or VAP." >&2
    exit 1
  fi

  HELM_FULL="$(helm template mem-density charts/mem-density --include-crds \
    --namespace custom-ns \
    --set controller.applyTaints=true \
    --set controller.nodePriceMonth=6 \
    --set vap.enabled=true \
    --set monitoring.serviceMonitor.enabled=true \
    --set monitoring.prometheusRule.enabled=true \
    --set networkPolicy.enabled=true \
    --set 'networkPolicy.controlPlaneCidrs[0]=10.0.0.10/32')"
  grep -q 'nodememoryreports\.mem-density\.io' <<<"$HELM_FULL"
  grep -q '"--apply-taints"' <<<"$HELM_FULL"
  grep -q '"helm.sh/hook": post-delete' <<<"$HELM_FULL"
  grep -q 'system:serviceaccount:custom-ns:' <<<"$HELM_FULL"
  grep -q 'memdensity_slots_open == 0 and on() count(memdensity_node_slots) > 0' <<<"$HELM_FULL"
  grep -q 'kind: NetworkPolicy' <<<"$HELM_FULL"
else
  echo "WARN: helm not found; skipping Helm chart checks." >&2
fi

echo "==> [7/7] Repo file secret-pattern scan"
SECRET_PATTERN='BEGIN [A-Z ]*PRIVATE KEY|AKIA[0-9A-Z]{16}|gh[pousr]_[A-Za-z0-9]{20,}'
DENY_FILE="${MEM_DENSITY_DENY_PATTERNS_FILE:-$HOME/.config/mem-density/deny-patterns}"
if [[ -f "$DENY_FILE" ]]; then
  while IFS= read -r pat; do
    [[ -z "$pat" || "$pat" == \#* ]] && continue
    SECRET_PATTERN="${SECRET_PATTERN}|${pat}"
  done < "$DENY_FILE"
fi
TRACKED_NO_SELF=()
while IFS= read -r f; do
  [[ "$f" == ".harness/check.sh" ]] && continue
  [[ -f "$f" ]] && TRACKED_NO_SELF+=("$f")
done < <(git ls-files --cached --others --exclude-standard)
if grep -InE "$SECRET_PATTERN" "${TRACKED_NO_SELF[@]}"; then
  echo "ERROR: Potential secret or sensitive pattern matched in repository files." >&2
  exit 1
fi

echo "PASS: all mem-density harness checks succeeded."
