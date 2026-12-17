#!/usr/bin/env bash
# PrometheusRule マニフェストから spec.groups を抽出し、promtool check rules / test rules で検証する。
# 使い方:
#   ./deploy/monitoring/check-promrules.sh [PROMETHEUS_RULE_YAML] [TEST_YAML]
#   USE_DOCKER_PROMTOOL=1 ./deploy/monitoring/check-promrules.sh
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
RULES_CRD_FILE="${1:-$SCRIPT_DIR/prometheus-rules.yaml}"
TEST_FILE="${2:-$SCRIPT_DIR/prometheus-rules.test.yaml}"
PROMETHEUS_IMAGE="${PROMETHEUS_IMAGE:-prom/prometheus:v3.2.1}"

if [[ ! -f "$RULES_CRD_FILE" ]]; then
  echo "ERROR: PrometheusRule file not found: $RULES_CRD_FILE" >&2
  exit 1
fi
if [[ ! -f "$TEST_FILE" ]]; then
  echo "ERROR: promtool test file not found: $TEST_FILE" >&2
  exit 1
fi

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT
chmod 755 "$WORK_DIR"

EXTRACTED_RULES="$WORK_DIR/rules.yaml"
COPIED_TEST="$WORK_DIR/prometheus-rules.test.yaml"
cp "$TEST_FILE" "$COPIED_TEST"
chmod 644 "$COPIED_TEST"

extract_with_python() {
  python3 - "$RULES_CRD_FILE" "$EXTRACTED_RULES" <<'PY'
import sys
import yaml

src, dst = sys.argv[1], sys.argv[2]
with open(src, "r", encoding="utf-8") as f:
    docs = [d for d in yaml.safe_load_all(f) if isinstance(d, dict)]

groups = []
for d in docs:
    if d.get("kind") == "PrometheusRule":
        spec = d.get("spec") or {}
        groups.extend(spec.get("groups") or [])
    elif "groups" in d and "kind" not in d:
        groups.extend(d.get("groups") or [])

if not groups:
    print(f"ERROR: No PrometheusRule groups found in {src}", file=sys.stderr)
    sys.exit(1)

with open(dst, "w", encoding="utf-8") as out:
    yaml.safe_dump({"groups": groups}, out, sort_keys=False, allow_unicode=True)
PY
}

extract_with_yq() {
  local rule_count
  rule_count="$(yq eval-all 'select(.kind == "PrometheusRule") | .kind' "$RULES_CRD_FILE" | grep -c '^PrometheusRule$' || true)"
  if [[ "$rule_count" == "0" ]]; then
    echo "ERROR: No kind: PrometheusRule documents found in $RULES_CRD_FILE" >&2
    exit 1
  fi
  yq eval-all 'select(.kind == "PrometheusRule") | .spec | {"groups": .groups}' "$RULES_CRD_FILE" > "$EXTRACTED_RULES"
}

if python3 -c "import yaml" >/dev/null 2>&1; then
  extract_with_python
elif command -v yq >/dev/null 2>&1; then
  extract_with_yq
else
  echo "ERROR: python3 with PyYAML (python3 -c 'import yaml') or yq is required to extract PrometheusRule spec." >&2
  exit 1
fi
chmod 644 "$EXTRACTED_RULES"

if [[ "${USE_DOCKER_PROMTOOL:-0}" == "1" ]]; then
  if ! command -v docker >/dev/null 2>&1; then
    echo "ERROR: USE_DOCKER_PROMTOOL=1 is set, but docker was not found." >&2
    exit 1
  fi
  docker run --rm -v "$WORK_DIR:/work:ro" --entrypoint promtool "$PROMETHEUS_IMAGE" check rules /work/rules.yaml
  docker run --rm -v "$WORK_DIR:/work:ro" --entrypoint promtool "$PROMETHEUS_IMAGE" test rules /work/prometheus-rules.test.yaml
elif command -v promtool >/dev/null 2>&1; then
  promtool check rules "$EXTRACTED_RULES"
  promtool test rules "$COPIED_TEST"
else
  echo "ERROR: promtool is not installed. Install Prometheus promtool or rerun with USE_DOCKER_PROMTOOL=1." >&2
  exit 1
fi

echo "PASS: promtool check & test passed for $RULES_CRD_FILE"
