#!/usr/bin/env bash
# リポジトリ固有の決定論的検証ハーネス（~/scripts/check.sh から自動委譲される）。
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
cd "$ROOT_DIR"

echo "==> [1/8] cargo clippy (workspace)"
(cd agent && cargo clippy --workspace --all-targets -- -D warnings)

echo "==> [2/8] cargo test (workspace)"
(cd agent && cargo test --workspace)

echo "==> [3/8] density-controller simulate smoke checks"
(cd agent && cargo run -q -p density-controller -- simulate ../lab/stage3/sample-reports.json --node-price-month 6 >/dev/null)
MODEL_OUT="$(cd agent && cargo run -q -p density-controller -- simulate ../lab/stage3/bench-model-reports.json)"
grep -qE '^bench-26pods[[:space:]]+-[[:space:]]+open[[:space:]]+3[[:space:]]+.*3/10' <<<"$MODEL_OUT"
grep -qE '^bench-29pods[[:space:]]+[^[:space:]]+[[:space:]]+no-slots[[:space:]]+0[[:space:]]+.*0/10' <<<"$MODEL_OUT"
SIM_HTML="$(cd agent && cargo run -q -p density-controller -- simulate ../lab/stage3/bench-model-reports.json --html)"
grep -q '<!DOCTYPE html>' <<<"$SIM_HTML"
grep -q 'id="initial-state"' <<<"$SIM_HTML"

echo "==> [4/8] JSON syntax validation"
while IFS= read -r jf; do
  python3 -m json.tool "$jf" >/dev/null
done < <(git ls-files --cached --others --exclude-standard 'deploy/*.json' 'deploy/**/*.json' 'lab/stage3/*.json')

echo "==> [5/8] Shell syntax & script shellcheck"
while IFS= read -r sf; do
  bash -n "$sf"
done < <(git ls-files --cached --others --exclude-standard '*.sh')
if command -v shellcheck >/dev/null 2>&1; then
  shellcheck .harness/check.sh deploy/monitoring/check-promrules.sh tests/e2e/kind-e2e.sh
fi

echo "==> [6/8] Helm chart lint & template matrix"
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
  grep -qE '"--swap-reserve"[[:space:]]*$' <<<"$HELM_DEFAULT" && grep -q '"0.2"' <<<"$HELM_DEFAULT"

  if helm template mem-density charts/mem-density --set controller.applyTaints=true --set controller.replicas=2 >/dev/null 2>&1; then
    echo "ERROR: controller.applyTaints=true with replicas=2 without leaderElection must fail template validation." >&2
    exit 1
  fi

  HELM_HA="$(helm template mem-density charts/mem-density \
    --set controller.applyTaints=true \
    --set controller.replicas=2 \
    --set controller.leaderElection.enabled=true)"
  grep -q '"--leader-elect"' <<<"$HELM_HA"
  grep -q 'kind: Role' <<<"$HELM_HA"
  grep -q 'coordination.k8s.io' <<<"$HELM_HA"
  grep -q 'mem-density-controller-leader' <<<"$HELM_HA"

  HELM_UPGRADE_HOOK="$(helm template mem-density charts/mem-density --set controller.applyTaints=false --set controller.clearTaintsOnUpgrade=true -s templates/controller-clear-taints-hook.yaml)"
  grep -q '"helm.sh/hook": post-upgrade' <<<"$HELM_UPGRADE_HOOK"
  grep -q '"helm.sh/hook-delete-policy": before-hook-creation,hook-succeeded,hook-failed' <<<"$HELM_UPGRADE_HOOK"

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
  grep -q '"helm.sh/hook-delete-policy": before-hook-creation,hook-succeeded,hook-failed' <<<"$HELM_FULL"
  grep -q 'system:serviceaccount:custom-ns:' <<<"$HELM_FULL"
  grep -q 'memdensity_slots_open == 0 and on() count(memdensity_node_slots) > 0' <<<"$HELM_FULL"
  grep -q 'kind: NetworkPolicy' <<<"$HELM_FULL"

  # HA 起動チェック（リーダー選出に未対応のイメージで複数レプリカを起動させない）。PyYAML が要る
  PY_YAML=""
  for py in python3 /usr/bin/python3; do
    if command -v "$py" >/dev/null 2>&1 && "$py" -c "import yaml" >/dev/null 2>&1; then
      PY_YAML="$py"
      break
    fi
  done
  if [[ -n "$PY_YAML" ]]; then
    "$PY_YAML" tests/helm/test_controller_ha.py
  else
    echo "WARN: PyYAML not found; skipping tests/helm/test_controller_ha.py (CI runs it)." >&2
  fi
else
  echo "WARN: helm not found; skipping Helm chart checks." >&2
fi

echo "==> [7/8] Simulator engine 1:1 parity tests"
if command -v node >/dev/null 2>&1; then
  node --check site/engine.js
  node --check site/app.js
  node site/engine.test.js
else
  echo "WARN: node not found; skipping simulator parity tests." >&2
fi

echo "==> [8/8] Repo file secret-pattern scan"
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
