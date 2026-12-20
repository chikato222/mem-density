# mem-density

**Languages**: [日本語](README.md) | English

[![CI](https://github.com/chikato222/mem-density/actions/workflows/ci.yml/badge.svg)](https://github.com/chikato222/mem-density/actions/workflows/ci.yml)
[![E2E (3-Node kind)](https://github.com/chikato222/mem-density/actions/workflows/e2e-kind.yml/badge.svg)](https://github.com/chikato222/mem-density/actions/workflows/e2e-kind.yml)
[![License: Apache-2.0](https://img.shields.io/badge/License-Apache--2.0-blue.svg)](LICENSE)

A Rust-based Kubernetes node agent (`memd`) and cluster controller (`density-controller`) that safely increases Pod memory density on the same hardware.

> **Current Status (`v0.1.0` Preview / Experimental)**: Single-node k3s VM (Hetzner CX23) benchmarks, Taint E2E, ValidatingAdmissionPolicy verification, production Helm chart, CI/CD, built-in Web Dashboard, and static Savings Simulator are complete. Please review [Current Limitations & Prerequisites (v0.1.0)](#current-limitations--prerequisites-v010) before deploying to production clusters.

While standard Kubernetes `NodeSwap` (`LimitedSwap`) enables swap for Burstable Pods, `mem-density` adds what `LimitedSwap` alone does not provide: **deciding which Pod's cold memory to reclaim and how much idle node swap can be safely lent**, combined with **automatic full-node scheduling protection (Taints), node headroom scoring (Scheduler Extender), and cluster-wide monthly cost-savings visibility**.

## Key Features & Measured Results

- **+15% Pod Density (0 OOM, p99 maintained)**: On a cloud VM (4 GB RAM / 4 GB swap / k3s `LimitedSwap`), homogeneous 96Mi benchmark capacity increased from **26 → 30 Pods** ([Stage 2 Report (JA)](docs/stage2-report.md)).
- **Cluster Savings Visibility**: Measures **`0.128–0.139` node-equivalents saved** at N=30 (matching theoretical `1 - 26/30 ≈ 0.133`), exposed via the built-in Web Dashboard, JSON API, and `/metrics` ([Stage 3 Report (JA)](docs/stage3-report.md)).
- **Full-Node Protection (Automatic Tainting)**: Automatically applies `mem-density.io/memory-full:NoSchedule` when open slots hit `0` (or `PSI full >= 5%`), holding excess Pods in `Pending` and protecting existing Pods (`p99=30.50ms`, 0 OOM; [ADR-0016 (JA)](docs/adr/0016-scheduler-feedback.md)).
- **Headroom Scoring (Scheduler Extender)**: `POST /extender/prioritize` scores candidate nodes from `0–10` to steer new Pods toward nodes with more memory/swap headroom (`ignorable: true` fail-open design; [ADR-0017 (JA)](docs/adr/0017-scheduler-extender-score.md)).

## Prerequisites

- **Linux cgroup v2** (kernel supporting `memory.reclaim` and per-container `memory.swap.max`)
- **Kubernetes NodeSwap (`LimitedSwap`)** enabled in kubelet + active swap device or swapfile
- **`Helm v3+` / `kubectl`**
- **Kubernetes v1.32+ (optional)**: Required if enabling `ValidatingAdmissionPolicy` (`vap.enabled=true`) to enforce self-node-only `NodeMemoryReport` writes

---

## Quickstart (5-Minute Helm Install)

### 1. Start with controller dry-run (no Taints)

By default, **`density-controller` does NOT apply Node Taints (`controller.applyTaints=false`, dry-run)** and only computes savings, open slots, and full-node status.  
Note that **`memd` (DaemonSet) itself actively runs `memory.reclaim` and `--lend-swap` on all nodes with the conservative ADR-0011 default `swapReserve=0.2` (20% swap reserve)**.

```bash
# Install from the public GHCR OCI chart
helm install mem-density oci://ghcr.io/chikato222/charts/mem-density \
  --version 0.1.0 \
  --namespace mem-density --create-namespace \
  --set controller.nodePriceMonth=6 \
  --set controller.currency=EUR

# Or install directly from the local chart in this repository
helm install mem-density ./charts/mem-density \
  --namespace mem-density --create-namespace \
  --set controller.nodePriceMonth=6 \
  --set controller.currency=EUR
```

- To try the Stage 3 calibrated high-density reserve (5%), pass `--set memd.swapReserve=0.05` (recommended only after observing headroom on your own workload).
- To run reclaim only without swap lending, pass `--set memd.lendSwap=false`.

### 2. Inspect Savings, Open Slots & Dashboard

```bash
# Check per-node memory/swap reports
kubectl get nmr

# Port-forward the controller Web UI and JSON API
kubectl -n mem-density port-forward svc/mem-density-controller 8080:8080
curl -s http://localhost:8080/summary
```

Open `http://localhost:8080/` in your browser for the built-in read-only Web Dashboard (with filtering, search, pricing calculator, and auto-refresh). Equivalent JSON is served at `/api/state`, and you can render a standalone HTML dashboard offline from local JSON reports:

```bash
cd agent && cargo run -p density-controller -- simulate ../lab/stage3/bench-model-reports.json --html > dashboard.html
```

> Want to estimate cluster savings or inspect your `kubectl get nmr -o json` in the browser before installing? Open the **[Interactive Savings Simulator (GitHub Pages)](https://chikato222.github.io/mem-density/?lang=en)** or local [site/index.html](site/index.html) (100% client-side, zero data sent to external servers).

### 3. Enable Taint Protection, VAP, Monitoring & NetworkPolicy

Once dry-run slot/full predictions match your cluster's behavior, opt in to active controls:

```bash
helm upgrade mem-density oci://ghcr.io/chikato222/charts/mem-density \
  --version 0.1.0 \
  --namespace mem-density \
  --reuse-values \
  --set controller.applyTaints=true \
  --set vap.enabled=true \
  --set monitoring.serviceMonitor.enabled=true \
  --set monitoring.prometheusRule.enabled=true \
  --set networkPolicy.enabled=true
```

- `controller.applyTaints=true` enables the `mem-density.io/memory-full:NoSchedule` taint and `nodes` RBAC. Keep the controller at one replica on release `0.1.0`.
  - Disabling taints later (`helm upgrade --set controller.applyTaints=false`) triggers a `post-upgrade` hook to clear leftover taints automatically. In GitOps tools where Helm `lookup` is disabled (e.g. ArgoCD / Flux), temporarily set `--set controller.clearTaintsOnUpgrade=true` or run `kubectl taint nodes --all mem-density.io/memory-full:NoSchedule-`. Because `helm rollback` does not run `post-upgrade` hooks, clear taints manually after rolling back.
- `vap.enabled=true`: Uses the Kubernetes v1.32+ ServiceAccount token `node-name` claim to prevent a compromised `memd` Pod from modifying another node's `NodeMemoryReport` (do **not** enable on clusters older than v1.32).
- `networkPolicy.enabled=true`: Restricts Ingress on port `8080` to allowed sources (e.g. Prometheus namespace and `networkPolicy.controlPlaneCidrs`).
- **CRD upgrades**: Helm does not upgrade CRDs under `charts/mem-density/crds/`. When upgrading to a release with CRD changes, apply `kubectl apply -f deploy/crd-nodememoryreport.json` beforehand.
- **Scheduler Extender (optional)**: See [deploy/scheduler-extender-config.yaml](deploy/scheduler-extender-config.yaml) and [ADR-0017](docs/adr/0017-scheduler-extender-score.md).
- **Standalone Monitoring Assets**: [grafana-dashboard.json](deploy/monitoring/grafana-dashboard.json) and [prometheus-rules.yaml](deploy/monitoring/prometheus-rules.yaml).

#### Trying leader election with a development build

The local chart defaults to image `0.1.0`, which lacks leader election. Set `controller.image.repository` and `controller.image.tag` to a controller built from this source. With election enabled, each Pod bypasses the image ENTRYPOINT and uses `/bin/sh` to run `density-controller --help` from PATH. If the command fails or its output lacks `[--leader-elect]`, Helm can still render the chart, but the Pod fails to start before it can update any taints.

Changing the image and replica count together can scale up the old Pods. Only new Pods run the startup check.

1. If the old release writes taints or has election enabled with the incompatible `0.1.0` image, set `controller.replicas=1`, `controller.applyTaints=false`, and `controller.leaderElection.enabled=false` together. Confirm that the old Pods have terminated and their taints have been cleared. This temporarily removes the scheduling protection on full nodes.
2. Use Helm 3.14 or later to upgrade to the local chart with `helm upgrade --reset-then-reuse-values --wait`, the compatible image, `controller.replicas=1`, and `controller.leaderElection.enabled=true`. The same-version `--reuse-values` example above omits defaults for Lease settings missing from the old release.
3. Confirm that the new Pod holds the Lease. If needed, re-enable taint writes at one replica and wait for the rollout to finish. Then change only `controller.replicas` to `2`.

### 4. Safe Uninstall

```bash
helm uninstall mem-density --namespace mem-density
```

- When `controller.applyTaints=true` (with default `controller.clearTaintsOnUninstall=true`), a `post-delete` hook Job removes `mem-density.io/memory-full` taints from all nodes after the controller stops.
- On SIGTERM/SIGINT, `memd` restores every container's lent `memory.swap.max` back to its original `LimitedSwap` limit.
- The CRD (`nodememoryreports.mem-density.io`) is intentionally preserved on `helm uninstall`; remove it manually with `kubectl delete crd nodememoryreports.mem-density.io` if no longer needed.

---

## Safety Design Principles

- **Progressive Rollout**: Node tainting and `nodes` RBAC are disabled until `--set controller.applyTaints=true` is explicitly passed. `memd` defaults to a conservative 20% swap reserve (`swapReserve=0.2`) and restores original swap limits on exit.
- **Fail-Open & Auto-Recovery**: Nodes whose `memd` reports stop for >120s become `stale` and have their full taint removed. The Scheduler Extender uses `ignorable: true` with a 2-second timeout so scheduling never stalls.
- **Least Privilege & Isolation**: `density-controller` runs non-root (UID `65534`), read-only root filesystem, all Linux capabilities dropped, 64Mi RAM limit, and bounded concurrency. Temporary hook RBAC is deleted on both success and failure.

## Current Limitations & Prerequisites (v0.1.0)

- **Real-Cluster Validation Scope**: End-to-end VM benchmarks so far were executed primarily on a single-node k3s VM (Hetzner CX23: 4 GB RAM / 4 GB swap / `LimitedSwap`) using synthetic homogeneous and mixed workloads. Multi-node Scheduler Extender E2E, full Helm lifecycle E2E on a live cluster, and real-world AI agent sandbox benchmarks are planned next (P1).
- **HA is a development feature.** The published `0.1.0` OCI chart and controller image do not support leader election.
- **`memd` Privilege Requirement**: `memd` requires `privileged: true` to write `/host/cgroup` (`memory.reclaim` / `memory.swap.max`). Enable `--set vap.enabled=true` on Kubernetes v1.32+ to enforce self-node report isolation.
- **Kernel & Kubelet Requirements**: Requires Linux cgroup v2, kubelet `NodeSwap` (`LimitedSwap`), and active swap.

## Repository Layout

- `charts/mem-density/` — Production Helm chart ([values.yaml](charts/mem-density/values.yaml))
- `agent/` — Rust workspace (`memd`, `density-controller`, `cgroupfs`, `policy`, `report`, multi-stage [Dockerfile](agent/Dockerfile))
- `site/` — Product landing page & interactive savings simulator ([index.html](site/index.html), 1:1 Rust parity tests in [engine.test.js](site/engine.test.js))
- `deploy/` — Raw manifests, CRD, VAP, NetworkPolicy, Scheduler Extender config, Grafana & Prometheus rules
- `docs/` — Plans ([PLAN.md](docs/PLAN.md)), Stage 1–3 reports, ADRs 0001–0017, and [RELEASE-CHECKLIST.md](docs/RELEASE-CHECKLIST.md)
- `lab/` — Reproducible cloud VM setup (`lab/cloud/`) and sprint benchmark scripts/results
- `.harness/check.sh` — Deterministic verification harness (clippy, unit tests, `simulate`, JSON, shellcheck, Helm lint/matrix, JS parity tests, secret scan)

## Development, Testing & Contributing

```bash
./.harness/check.sh
```

- Contributing Guide: [CONTRIBUTING.md](CONTRIBUTING.md)
- Roadmap (`v0.1.1`–`v0.3.0`): [docs/ROADMAP.md](docs/ROADMAP.md)
- Security Policy & Private Reporting: [SECURITY.md](SECURITY.md)
- Changelog: [CHANGELOG.md](CHANGELOG.md)
- Release Checklist: [docs/RELEASE-CHECKLIST.md](docs/RELEASE-CHECKLIST.md)

## License

[Apache License 2.0](LICENSE)
