#!/usr/bin/env bash
# End-to-end verification of mem-density Helm chart, density-controller,
# multi-node Scheduler Extender scoring, automatic full-node Taint protection,
# Kubernetes v1.32+ ValidatingAdmissionPolicy self-node isolation, and
# post-upgrade / post-delete Taint cleanup hooks on a 3-worker kind cluster.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)"
cd "$ROOT_DIR"

NAMESPACE="${NAMESPACE:-mem-density}"
RELEASE="${RELEASE:-mem-density}"
CONTROLLER_IMAGE_REPO="${CONTROLLER_IMAGE_REPO:-mem-density-controller}"
CONTROLLER_IMAGE_TAG="${CONTROLLER_IMAGE_TAG:-e2e}"
LOCAL_PORT="${LOCAL_PORT:-18080}"

PF_PID=""
CA_FILE=""
cleanup() {
  if [[ -n "$PF_PID" ]] && kill -0 "$PF_PID" 2>/dev/null; then
    kill "$PF_PID" 2>/dev/null || true
    wait "$PF_PID" 2>/dev/null || true
  fi
  if [[ -n "$CA_FILE" && -f "$CA_FILE" ]]; then
    rm -f "$CA_FILE"
  fi
}
trap cleanup EXIT

start_port_forward() {
  cleanup
  kubectl -n "$NAMESPACE" port-forward "svc/${RELEASE}-controller" "${LOCAL_PORT}:8080" >/tmp/mem-density-pf.log 2>&1 &
  PF_PID=$!
  for _ in $(seq 1 30); do
    if curl -sf "http://127.0.0.1:${LOCAL_PORT}/healthz" >/dev/null 2>&1; then
      return 0
    fi
    sleep 1
  done
  echo "ERROR: port-forward to svc/${RELEASE}-controller failed to become ready" >&2
  cat /tmp/mem-density-pf.log >&2 || true
  return 1
}

wait_for_taint_state() {
  local node="$1"
  local expected="$2" # "present" or "absent"
  local attempt has_taint
  for attempt in $(seq 1 30); do
    has_taint="$(kubectl get node "$node" -o json | python3 -c '
import json, sys
d = json.load(sys.stdin)
taints = d.get("spec", {}).get("taints") or []
found = any(t.get("key") == "mem-density.io/memory-full" and t.get("effect") == "NoSchedule" for t in taints)
print("present" if found else "absent")
')"
    if [[ "$has_taint" == "$expected" ]]; then
      echo "  -> node ${node} taint is ${expected} (attempt ${attempt})"
      return 0
    fi
    sleep 1
  done
  echo "ERROR: Timed out waiting for node ${node} taint to become ${expected}" >&2
  kubectl get node "$node" -o yaml >&2
  return 1
}

relieve_worker_pressure() {
  local node="$1"
  kubectl patch nodememoryreport "$node" --type=merge -p "{\"spec\":{\"observedAt\":$(date +%s),\"memAvailableBytes\":2000000000,\"swapFreeBytes\":3000000000,\"nodePsiSome\":0.1,\"nodePsiFull\":0.0,\"pods\":10}}" >/dev/null
}

apply_three_node_reports() {
  local now
  now="$(date +%s)"
  cat <<EOF | kubectl apply -f -
apiVersion: mem-density.io/v1alpha1
kind: NodeMemoryReport
metadata:
  name: ${W1}
spec:
  nodeName: ${W1}
  observedAt: ${now}
  memdVersion: "0.1.0-e2e"
  memTotalBytes: 4089446400
  memAvailableBytes: 2000000000
  swapTotalBytes: 4294967296
  swapFreeBytes: 3000000000
  lendSwap: true
  swapLentBytes: 838860800
  swapLentUsedBytes: 524288000
  nodePsiSome: 0.2
  nodePsiFull: 0.0
  pods: 10
---
apiVersion: mem-density.io/v1alpha1
kind: NodeMemoryReport
metadata:
  name: ${W2}
spec:
  nodeName: ${W2}
  observedAt: ${now}
  memdVersion: "0.1.0-e2e"
  memTotalBytes: 4089446400
  memAvailableBytes: 400000000
  swapTotalBytes: 4294967296
  swapFreeBytes: 800000000
  lendSwap: true
  swapLentBytes: 629145600
  swapLentUsedBytes: 314572800
  nodePsiSome: 0.8
  nodePsiFull: 0.1
  pods: 25
---
apiVersion: mem-density.io/v1alpha1
kind: NodeMemoryReport
metadata:
  name: ${W3}
spec:
  nodeName: ${W3}
  observedAt: ${now}
  memdVersion: "0.1.0-e2e"
  memTotalBytes: 4089446400
  memAvailableBytes: 100000000
  swapTotalBytes: 4294967296
  swapFreeBytes: 50000000
  lendSwap: true
  swapLentBytes: 943718400
  swapLentUsedBytes: 901775360
  nodePsiSome: 20.0
  nodePsiFull: 8.0
  pods: 31
EOF
}

echo "==> [E2E 0/7] Discovering 3 worker nodes"
mapfile -t WORKERS < <(kubectl get nodes -l '!node-role.kubernetes.io/control-plane' -o jsonpath='{range .items[*]}{.metadata.name}{"\n"}{end}' | sort)
if (( ${#WORKERS[@]} < 3 )); then
  echo "ERROR: Expected at least 3 worker nodes, found ${#WORKERS[@]}" >&2
  kubectl get nodes >&2
  exit 1
fi
W1="${WORKERS[0]}"
W2="${WORKERS[1]}"
W3="${WORKERS[2]}"
echo "Workers: W1=${W1} (roomy), W2=${W2} (tight), W3=${W3} (full/pressure)"

echo "==> [E2E 1/7] Helm install (default dry-run controller + VAP enabled, memd skipped on kind)"
helm install "$RELEASE" ./charts/mem-density \
  --namespace "$NAMESPACE" --create-namespace \
  --wait --timeout 180s \
  --set "controller.image.repository=${CONTROLLER_IMAGE_REPO}" \
  --set "controller.image.tag=${CONTROLLER_IMAGE_TAG}" \
  --set controller.image.pullPolicy=Never \
  --set controller.intervalSeconds=2 \
  --set controller.nodePriceMonth=6 \
  --set controller.currency=EUR \
  --set-string memd.nodeSelector.mem-density-e2e-skip=true \
  --set vap.enabled=true

kubectl -n "$NAMESPACE" rollout status "deployment/${RELEASE}-controller" --timeout=120s

# Verify dry-run ClusterRole does NOT grant nodes access
if kubectl get clusterrole "${RELEASE}-controller" -o json | grep -q '"nodes"'; then
  echo "ERROR: Default dry-run ClusterRole must not include nodes RBAC" >&2
  exit 1
fi

start_port_forward
ROOT_HEADERS="$(curl -sSI "http://127.0.0.1:${LOCAL_PORT}/")"
grep -qi '^content-security-policy:' <<<"$ROOT_HEADERS"
grep -qi '^x-content-type-options:.*nosniff' <<<"$ROOT_HEADERS"
curl -sf "http://127.0.0.1:${LOCAL_PORT}/" | grep -q 'id="initial-state"'
curl -sf "http://127.0.0.1:${LOCAL_PORT}/metrics" | grep -q '^memdensity_taint_apply_enabled 0$'
echo "  -> Default dry-run install, security headers, dashboard HTML & metrics verified."

echo "==> [E2E 2/7] Multi-node NodeMemoryReport aggregation & Scheduler Extender scoring"
apply_three_node_reports

STATE_OK=0
for _ in $(seq 1 20); do
  STATE_JSON="$(curl -sf "http://127.0.0.1:${LOCAL_PORT}/api/state")"
  if python3 - "$STATE_JSON" <<'PY'
import json, sys
s = json.loads(sys.argv[1])
assert s["summary"]["nodesReporting"] == 3, s["summary"]
assert s["summary"]["nodesCounted"] == 2, s["summary"]
assert s["summary"]["nodesSaved"] > 0.15, s["summary"]
assert s["summary"]["savingMonth"] > 0.9, s["summary"]
assert len(s["plan"]["nodes"]) == 3, s["plan"]
PY
  then
    STATE_OK=1
    break
  fi
  sleep 1
done
if (( STATE_OK != 1 )); then
  echo "ERROR: Timed out waiting for /api/state to report 3 nodes / 2 counted" >&2
  curl -sf "http://127.0.0.1:${LOCAL_PORT}/api/state" >&2 || true
  exit 1
fi

EXT_RESP="$(curl -sf -X POST "http://127.0.0.1:${LOCAL_PORT}/extender/prioritize" \
  -H 'Content-Type: application/json' \
  -d "{\"NodeNames\":[\"${W1}\",\"${W2}\",\"${W3}\"]}")"
echo "  -> Extender response: ${EXT_RESP}"

python3 - "$EXT_RESP" "$W1" "$W2" "$W3" <<'PY'
import json, sys
resp = json.loads(sys.argv[1])
w1, w2, w3 = sys.argv[2:5]
scores = {item["host"]: item["score"] for item in resp}
assert scores[w1] > scores[w2] > 0, f"Expected score({w1}) > score({w2}) > 0, got {scores}"
assert scores[w3] == 0, f"Expected score({w3}) == 0, got {scores}"
print(f"  -> Verified multi-node Extender scores: {w1}={scores[w1]}, {w2}={scores[w2]}, {w3}={scores[w3]}")
PY

curl -sf "http://127.0.0.1:${LOCAL_PORT}/metrics" | grep -qE '^memdensity_extender_requests_total [1-9]'
curl -sf "http://127.0.0.1:${LOCAL_PORT}/metrics" | grep -q '^memdensity_extender_errors_total 0$'
wait_for_taint_state "$W3" "absent"
echo "  -> Confirmed dry-run does NOT taint ${W3}."

echo "==> [E2E 3/7] Active Taint mode (helm upgrade --set controller.applyTaints=true) & Pod scheduling block"
helm upgrade "$RELEASE" ./charts/mem-density \
  --namespace "$NAMESPACE" \
  --reuse-values \
  --wait --timeout 180s \
  --set controller.applyTaints=true

kubectl -n "$NAMESPACE" rollout status "deployment/${RELEASE}-controller" --timeout=120s
apply_three_node_reports
wait_for_taint_state "$W3" "present"
wait_for_taint_state "$W1" "absent"
wait_for_taint_state "$W2" "absent"

start_port_forward
curl -sf "http://127.0.0.1:${LOCAL_PORT}/metrics" | grep -q '^memdensity_taint_apply_enabled 1$'
curl -sf "http://127.0.0.1:${LOCAL_PORT}/metrics" | grep -q '^memdensity_taint_sync_errors 0$'

# Verify real kube-scheduler holds a Pod targeting tainted W3 in Pending
PAUSE_IMG="registry.k8s.io/pause:3.10"
cat <<EOF | kubectl -n "$NAMESPACE" apply -f -
apiVersion: v1
kind: Pod
metadata:
  name: blocked-on-full-node
spec:
  nodeSelector:
    kubernetes.io/hostname: ${W3}
  containers:
    - name: pause
      image: ${PAUSE_IMG}
EOF

# Scheduler message text varies by Kubernetes version. Check the scheduling
# condition, then prove the same Pod can run on W3 once pressure subsides.
kubectl -n "$NAMESPACE" wait pod/blocked-on-full-node --timeout=30s \
  --for='jsonpath={.status.conditions[?(@.type=="PodScheduled")].reason}=Unschedulable'
POD_PHASE="$(kubectl -n "$NAMESPACE" get pod blocked-on-full-node -o jsonpath='{.status.phase}')"
if [[ "$POD_PHASE" != "Pending" ]]; then
  kubectl -n "$NAMESPACE" describe pod blocked-on-full-node >&2
  exit 1
fi
wait_for_taint_state "$W3" "present"
relieve_worker_pressure "$W3"
wait_for_taint_state "$W3" "absent"
kubectl -n "$NAMESPACE" wait pod/blocked-on-full-node --for=condition=PodScheduled --timeout=60s
test "$(kubectl -n "$NAMESPACE" get pod blocked-on-full-node -o jsonpath='{.spec.nodeName}')" = "$W3"
kubectl -n "$NAMESPACE" delete pod blocked-on-full-node --wait=false
apply_three_node_reports
wait_for_taint_state "$W3" "present"
echo "  -> Verified kube-scheduler held the Pod until the taint was removed from ${W3}."

echo "==> [E2E 4/7] ValidatingAdmissionPolicy self-node isolation (Kubernetes v1.32+ node-name token claim)"
kubectl get validatingadmissionpolicy "${RELEASE}-nmr-self-node-only" >/dev/null
cat <<EOF | kubectl -n "$NAMESPACE" apply -f -
apiVersion: v1
kind: Pod
metadata:
  name: vap-probe-w1
spec:
  serviceAccountName: ${RELEASE}-memd
  nodeName: ${W1}
  containers:
    - name: pause
      image: ${PAUSE_IMG}
EOF
kubectl -n "$NAMESPACE" wait --for=condition=Ready pod/vap-probe-w1 --timeout=60s
PROBE_UID="$(kubectl -n "$NAMESPACE" get pod vap-probe-w1 -o jsonpath='{.metadata.uid}')"

TOKEN_JSON="$(kubectl create --raw "/api/v1/namespaces/${NAMESPACE}/serviceaccounts/${RELEASE}-memd/token" -f - <<EOF
{
  "apiVersion": "authentication.k8s.io/v1",
  "kind": "TokenRequest",
  "spec": {
    "expirationSeconds": 600,
    "boundObjectRef": {
      "apiVersion": "v1",
      "kind": "Pod",
      "name": "vap-probe-w1",
      "uid": "${PROBE_UID}"
    }
  }
}
EOF
)"
MEMD_TOKEN="$(python3 -c 'import json,sys; print(json.load(sys.stdin)["status"]["token"])' <<<"$TOKEN_JSON")"
API_SERVER="$(kubectl config view --minify -o jsonpath='{.clusters[0].cluster.server}')"
CA_FILE="$(mktemp)"
kubectl config view --raw --minify -o jsonpath='{.clusters[0].cluster.certificate-authority-data}' | base64 -d > "$CA_FILE"

# Authenticate exclusively via Pod-bound SA bearer token (no kubeconfig client-cert precedence)
HTTP_SELF="$(curl -sS --cacert "$CA_FILE" -o /tmp/vap-self.out -w '%{http_code}' \
  -X PATCH \
  -H "Authorization: Bearer ${MEMD_TOKEN}" \
  -H "Content-Type: application/merge-patch+json" \
  -d "{\"spec\":{\"observedAt\":$(date +%s)}}" \
  "${API_SERVER}/apis/mem-density.io/v1alpha1/nodememoryreports/${W1}")"
if [[ "$HTTP_SELF" != "200" ]]; then
  echo "ERROR: VAP unexpectedly rejected self-node update for ${W1} (HTTP ${HTTP_SELF}):" >&2
  cat /tmp/vap-self.out >&2
  exit 1
fi
echo "  -> VAP allowed self-node NodeMemoryReport update for ${W1} (HTTP 200)."

HTTP_SPOOF="$(curl -sS --cacert "$CA_FILE" -o /tmp/vap-spoof.out -w '%{http_code}' \
  -X PATCH \
  -H "Authorization: Bearer ${MEMD_TOKEN}" \
  -H "Content-Type: application/merge-patch+json" \
  -d "{\"spec\":{\"observedAt\":$(date +%s)}}" \
  "${API_SERVER}/apis/mem-density.io/v1alpha1/nodememoryreports/${W2}")"
if [[ "$HTTP_SPOOF" != "422" ]]; then
  echo "ERROR: Expected VAP HTTP 422 for cross-node spoof (${W1} -> ${W2}), got HTTP ${HTTP_SPOOF}:" >&2
  cat /tmp/vap-spoof.out >&2
  exit 1
fi
echo "  -> VAP denied cross-node spoof (${W1} -> ${W2}) with HTTP 422."
kubectl -n "$NAMESPACE" delete pod vap-probe-w1 --wait=false

echo "==> [E2E 5/7] post-upgrade clear-taints hook (helm upgrade --set controller.applyTaints=false)"
cleanup
helm upgrade "$RELEASE" ./charts/mem-density \
  --namespace "$NAMESPACE" \
  --reuse-values \
  --wait --timeout 180s \
  --set controller.applyTaints=false

wait_for_taint_state "$W3" "absent"
sleep 4
wait_for_taint_state "$W3" "absent"
if kubectl get clusterrole "${RELEASE}-clear-taints" >/dev/null 2>&1; then
  echo "ERROR: Temporary hook ClusterRole ${RELEASE}-clear-taints was not cleaned up after post-upgrade" >&2
  exit 1
fi
echo "  -> Verified post-upgrade hook cleared taint on ${W3} and removed temporary hook RBAC."

echo "==> [E2E 6/7] HA Leader Election (replicas=2, Lease failover & active taint reconciliation)"
helm upgrade "$RELEASE" ./charts/mem-density \
  --namespace "$NAMESPACE" \
  --reuse-values \
  --wait --timeout 180s \
  --set controller.applyTaints=true \
  --set controller.replicas=2 \
  --set controller.leaderElection.enabled=true \
  --set controller.leaderElection.leaseDurationSeconds=6

kubectl -n "$NAMESPACE" rollout status "deployment/${RELEASE}-controller" --timeout=120s

LEADER_1=""
for _ in $(seq 1 25); do
  LEADER_1="$(kubectl -n "$NAMESPACE" get lease "${RELEASE}-controller-leader" -o jsonpath='{.spec.holderIdentity}' 2>/dev/null || true)"
  if [[ -n "$LEADER_1" ]]; then
    break
  fi
  sleep 1
done
if [[ -z "$LEADER_1" ]]; then
  echo "ERROR: Timed out waiting for initial leader lease acquisition" >&2
  kubectl -n "$NAMESPACE" get lease,pods >&2 || true
  exit 1
fi
echo "  -> Initial leader acquired Lease: ${LEADER_1}"

apply_three_node_reports
wait_for_taint_state "$W3" "present"

# Replay from just before deletion so a brief holderless Lease cannot be missed by polling.
LEASE_RV="$(kubectl -n "$NAMESPACE" get lease "${RELEASE}-controller-leader" -o jsonpath='{.metadata.resourceVersion}')"
test -n "$LEASE_RV"
kubectl -n "$NAMESPACE" delete pod "$LEADER_1" --wait=false
LEADER_2=""
TRANSITIONS="0"
for _ in $(seq 1 30); do
  HOLDER="$(kubectl -n "$NAMESPACE" get lease "${RELEASE}-controller-leader" -o jsonpath='{.spec.holderIdentity}' 2>/dev/null || true)"
  TRANSITIONS="$(kubectl -n "$NAMESPACE" get lease "${RELEASE}-controller-leader" -o jsonpath='{.spec.leaseTransitions}' 2>/dev/null || echo 0)"
  if [[ -n "$HOLDER" && "$HOLDER" != "$LEADER_1" && "${TRANSITIONS:-0}" -ge 1 ]]; then
    LEADER_2="$HOLDER"
    break
  fi
  sleep 1
done
if [[ -z "$LEADER_2" ]]; then
  echo "ERROR: Timed out waiting for standby failover from ${LEADER_1}" >&2
  kubectl -n "$NAMESPACE" get lease "${RELEASE}-controller-leader" -o yaml >&2 || true
  kubectl -n "$NAMESPACE" get pods >&2 || true
  exit 1
fi
# Expiry alone also causes failover. Require an explicit release before the new holder.
kubectl get --raw "/apis/coordination.k8s.io/v1/namespaces/${NAMESPACE}/leases?watch=true&resourceVersion=${LEASE_RV}&fieldSelector=metadata.name%3D${RELEASE}-controller-leader&timeoutSeconds=3" |
  python3 -c '
import json, sys
old, new = sys.argv[1:]
released = False
for line in sys.stdin.readlines():
    event = json.loads(line)
    if event["type"] != "MODIFIED":
        continue
    holder = event["object"]["spec"].get("holderIdentity")
    if holder and holder != old:
        if holder != new or not released:
            sys.exit("ERROR: Lease changed hands without an observed release")
        break
    released = not holder
else:
    sys.exit("ERROR: New holder missing from Lease watch")
' "$LEADER_1" "$LEADER_2"
echo "  -> Failover succeeded: ${LEADER_1} -> ${LEADER_2} (leaseTransitions=${TRANSITIONS})"

# Prove new leader actively reconciles taints in both directions (remove -> re-add)
relieve_worker_pressure "$W3"
wait_for_taint_state "$W3" "absent"
apply_three_node_reports
wait_for_taint_state "$W3" "present"
echo "  -> Verified new leader ${LEADER_2} actively cleared and re-applied taint on ${W3}."

echo "==> [E2E 7/7] post-delete clear-taints hook (helm uninstall) & CRD preservation"
helm uninstall "$RELEASE" --namespace "$NAMESPACE" --wait --timeout 180s
wait_for_taint_state "$W3" "absent"
if kubectl get clusterrole "${RELEASE}-clear-taints" >/dev/null 2>&1; then
  echo "ERROR: Temporary hook ClusterRole ${RELEASE}-clear-taints was not cleaned up after post-delete" >&2
  exit 1
fi
kubectl get crd nodememoryreports.mem-density.io >/dev/null
echo "  -> Verified post-delete hook cleared taint on ${W3}, removed temporary RBAC, and preserved CRD."

echo "PASS: All 7 mem-density 3-node kind E2E phases succeeded!"
