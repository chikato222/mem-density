#!/usr/bin/env bash
# リポジトリ固有の決定論的検証ハーネス（~/scripts/check.sh から自動委譲される）。
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
cd "$ROOT_DIR"

echo "==> [1/6] cargo clippy (workspace)"
(cd agent && cargo clippy --workspace --all-targets -- -D warnings)

echo "==> [2/6] cargo test (workspace)"
(cd agent && cargo test --workspace)

echo "==> [3/6] density-controller simulate smoke checks"
(cd agent && cargo run -q -p density-controller -- simulate ../lab/stage3/sample-reports.json --node-price-month 6 >/dev/null)
MODEL_OUT="$(cd agent && cargo run -q -p density-controller -- simulate ../lab/stage3/bench-model-reports.json)"
grep -qE '^bench-26pods[[:space:]]+-[[:space:]]+open[[:space:]]+3[[:space:]]+.*3/10' <<<"$MODEL_OUT"
grep -qE '^bench-29pods[[:space:]]+[^[:space:]]+[[:space:]]+no-slots[[:space:]]+0[[:space:]]+.*0/10' <<<"$MODEL_OUT"

echo "==> [4/6] JSON syntax validation"
while IFS= read -r jf; do
  python3 -m json.tool "$jf" >/dev/null
done < <(git ls-files --cached --others --exclude-standard 'deploy/*.json' 'deploy/**/*.json' 'lab/stage3/*.json')

echo "==> [5/6] Shell syntax & harness shellcheck"
while IFS= read -r sf; do
  bash -n "$sf"
done < <(git ls-files --cached --others --exclude-standard '*.sh')
if command -v shellcheck >/dev/null 2>&1; then
  shellcheck .harness/check.sh
fi

echo "==> [6/6] Repo file secret-pattern scan"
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
