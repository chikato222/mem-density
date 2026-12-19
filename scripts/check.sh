#!/usr/bin/env bash
# scripts/check.sh — Canonical deterministic verification entrypoint for Stop hook, local runs, and CI.
# Wraps .harness/check.sh and validates the repo-level harness hook/settings files too.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
cd "$ROOT_DIR"

FAILED_STEPS=()

run_step() {
  local label="$1"
  shift
  if ! "$@"; then
    FAILED_STEPS+=("$label")
    return 1
  fi
}

rc=0
run_step ".harness/check.sh" bash .harness/check.sh || rc=1

if command -v shellcheck >/dev/null 2>&1; then
  run_step "shellcheck (scripts/check.sh, .claude/hooks/on-stop.sh)" \
    shellcheck scripts/check.sh .claude/hooks/on-stop.sh || rc=1
fi

if [[ -f .claude/settings.json ]]; then
  run_step "JSON syntax (.claude/settings.json)" \
    python3 -m json.tool .claude/settings.json >/dev/null || rc=1
fi

if [[ "$rc" -ne 0 ]]; then
  echo "[scripts/check.sh] Failed checks:" >&2
  for step in "${FAILED_STEPS[@]}"; do
    echo "  - $step" >&2
  done
  exit 1
fi
exit 0
