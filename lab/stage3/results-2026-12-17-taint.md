# 段階3 実測結果：空き枠キャリブレーションと満員 Taint 付与・解除 E2E（2026-12-17）

- 対象変更：`mem_reserve_pct`（既定 5%）追加、`density-controller --apply-taints` / `clear-taints`（[taint.rs](../../agent/crates/controller/src/taint.rs)）、[deploy/controller.yaml](../../deploy/controller.yaml) の RBAC・Toleration 追加
- 環境：Hetzner CX23 `memlab`（RAM `3911540 KiB` / swap `4194300 KiB`、Kernel `6.8.0-155-generic`、k3s `v1.37.3+k3s1` `LimitedSwap`）
- 構成：`memd` DaemonSet（`--lend-swap --swap-reserve 0.05 --report`）+ `density-controller` Deployment（`--node-price-month 5.49 --apply-taints`、単体テスト全 73 件合格）
- ベンチ Pod 設定：`REQUEST=96Mi`, `P_COLD=0.005`, `FILL=zero`

---

## 1. 段階増設・超過投入・スケールダウンの E2E 遷移

| Phase | 操作 | Pod 状態 | `slots` | `/admit` 判定 (`full`) | Node `spec.taints` | 負荷試験 (`60s`, `20 req/s`) |
|---|---|---|---:|---|---|---|
| Phase 1（ベースライン） | `replicas=28` へ起動し 120s 待機 | `28/28 Running` | 2 | `open` (`false`) | `[]` | — |
| Phase 2（緩やか増設 +1） | `28 → 29` (+75s) | `29/29 Running` | 1 | `open` (`false`) | `[]` | — |
| Phase 3（満員到達 +1） | `29 → 30` (+75s) | `30/30 Running` | **0** | **`no-slots` (`true`)** | **`mem-density.io/memory-full:NoSchedule`** | **p99 `49.95ms`**, err `0`, OOM `0` |
| Phase 4（超過投入 +2） | `30 → 32` (+45s) | **`30 Running / 2 Pending`** | 0 | `no-slots` (`true`) | `mem-density.io/memory-full:NoSchedule` | **p99 `30.50ms`**, err `0`, OOM `0` |
| Phase 5（縮小：ヒステリシス） | `32 → 29` (+75s) | `29/29 Running` | **1** | **`holding` (`true`)** | **維持** | — |
| Phase 6（縮小：自動解除） | `29 → 28` (+75s) | `28/28 Running` | 2 | **`open` (`false`)** | **`[]`（自動解除）** | — |
| Phase 7（再増設） | `28 → 29` | `29/29 Running` | — | — | `[]` | — |

---

## 2. `density-controller` の実際のイベントログと Pod イベント

### コントローラーの `taint_applied` 出力（時系列）
1. Phase 1 一斉起動直後：`{"taint_applied":{"action":"add","node":"memlab","psiFull":27.58,"reason":"pressure","slots":14}}`
2. Phase 1 定常到達後：`{"taint_applied":{"action":"remove","node":"memlab","psiFull":0.6,"reason":"open","slots":2}}`
3. Phase 3（N=30 到達）：`{"taint_applied":{"action":"add","node":"memlab","psiFull":1.96,"reason":"no-slots","slots":0}}`
4. Phase 6（N=28 縮小）：`{"taint_applied":{"action":"remove","node":"memlab","psiFull":0.0,"reason":"open","slots":2}}`

### Phase 4 の Pending Pod イベント（`kubectl -n bench describe pod`）
```text
Warning  FailedScheduling  46s  default-scheduler  0/1 nodes are available: 1 node(s) had untolerated taint(s). preemption: 0/1 nodes are available: 1 Preemption is not helpful for scheduling.
```

---

## 3. 確認できたこと

1. **キャリブレーションの妥当性**：`mem_reserve_pct = 5.0` を加えたことで、緩やかな段階増設（28 → 29 → 30）において `slots` が `2 → 1 → 0` と推移し、PSI スパイクに頼らず `reason: "no-slots"` で 30 Pod 到達時に満員 Taint を付与できた。
2. **超過スケジュール防止と既存 Pod 保護**：N=32 へスケールしても新規 2 Pod は `Pending` に留まり、既存 30 Pod は `p99 30.50ms`・`errors 0`・`restarts 0`・`oom_killed 0` で完全に守られた。
3. **ヒステリシスと復帰**：N=29（`slots=1`）では `holding` で Taint を維持し、N=28（`slots=2`）で自動解除された後、N=29 への再増設が即座にスケジュール・完了することを確認した。
4. **緊急解除コマンド（`clear-taints`）と後片付け**：手動で `mem-density.io/memory-full:NoSchedule` を付与した後、`/opt/memd/density-controller clear-taints` が `{"taints_cleared":["memlab"]}` を返して Taint を削除することを確認。`reset-node.sh` 後はベンチ Pod 0・`SwapFree 4194300 kB`・`memd` 再起動 0 で復旧。
