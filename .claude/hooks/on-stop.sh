#!/bin/bash
# .claude/hooks/on-stop.sh
# Cloud-only Stop hook: runs scripts/check.sh before Claude can stop.
# Exits 0 on pass (or after 3 consecutive failures); exits 2 with stderr on failure.

# Only run in a cloud session (hooks execute outside the local OS sandbox).
[ "${CLAUDE_CODE_REMOTE:-}" = "true" ] || exit 0
cd "${CLAUDE_PROJECT_DIR:-.}" || exit 2

# Checks pass: clear retry counter and allow Claude to stop.
if bash scripts/check.sh > /tmp/check.log 2>&1 < /dev/null; then
  rm -f /tmp/check.tries
  exit 0
fi

# Give up after 3 failed stop attempts so unfixable failures do not loop forever.
echo try >> /tmp/check.tries
if [ "$(wc -l < /tmp/check.tries)" -gt 3 ]; then
  rm -f /tmp/check.tries
  echo '{"systemMessage": "scripts/check.sh is still failing after three tries"}'
  exit 0
fi

# Show Claude the tail of the failure log on stderr and send it back to fix.
echo "scripts/check.sh failed:" >&2
tail -n 80 /tmp/check.log | tail -c 8000 >&2
echo "If a check is wrong or you can't reach something, don't work around it. Say what's blocking you." >&2
echo "Checks failed"
exit 2
