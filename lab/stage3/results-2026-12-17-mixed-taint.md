# 段階3 実測結果：混合ワークロード（不均一サイズ）での `--apply-taints` 検証（2026-12-17）

- 対象：ADR-0016 未確定 5（大きさが異なる Pod が混在するときの平均 `footprint` 推定と満員 Taint 制御）
- 環境：Hetzner CX23 `memlab`、`memd` DaemonSet（`--lend-swap --swap-reserve 0.05 --report`）+ `density-controller`（`--apply-taints`）
- ワークロード：`HOT_RATIO=0.4`、`REQUEST=96Mi`、`P_COLD=0.005`（`sandbox`）、`FILL=zero`
  - `sandbox`（冷えた Pod）：HOT 20MB / COLD 150MB（実効増分 ~200MB）
  - `sandbox-hot`（熱い Pod）：HOT 60MB / COLD 30MB、`P_COLD=0.05`（実効増分 ~110–120MB）

---

## 1. 段階増設と超過投入の結果

| Step | 構成 (`cold + hot`) | Ready / Total | 推定 1Pod (`footprint`) | `slots` | `/admit` 判定 (`full`) | Node Taint | `MemAvail` / `SwapFree` | 負荷試験 `p99`（err / OOM） |
|---|---|---:|---:|---:|---|---|---|---:|
| 1 | `N=24` (`14 + 10`) | 24 / 24 | 174 MB (`182.7M B`) | 12 | `open` (`false`) | `[]` | 628 MB / 1885 MB | — |
| 2 | `N=28` (`17 + 11`) | 28 / 28 | 175 MB (`183.1M B`) | 8 | `open` (`false`) | `[]` | 357 MB / 1462 MB | — |
| 3 | `N=30` (`18 + 12`) | 30 / 30 | 174 MB (`182.5M B`) | 6 | `open` (`false`) | `[]` | 360 MB / 1122 MB | `116.21ms` (`0` / `0`, cold_hits `29`) |
| 4a | `N=32` (`19 + 13`) | 32 / 32 | 172 MB (`180.3M B`) | 4 | `open` (`false`) | `[]` | 285 MB / 935 MB | — |
| 4b | `N=34` (`20 + 14`) | 34 / 34 | 170 MB (`178.5M B`) | 3 | `open` (`false`) | `[]` | 259 MB / 727 MB | — |
| 4c | **`N=36` (`22 + 14`)** | **36 / 36** | **171 MB (`179.8M B`)** | **0** | **`no-slots` (`true`)** | **付与（`NoSchedule`）** | 229 MB / 346 MB | **`101.31ms`** (`0` / `0`, cold_hits `33`) |
| 4d | **`N=38` (`+2 cold`: `24 + 14`)** | **`36 Running / 2 Pending`** | 172 MB (`180.5M B`) | 0 | `pressure` (`true`) | 維持 | 187 MB / 331 MB | **`82.56ms`** (`0` / `0`, cold_hits `29`) |

※ 表中の MB 換算は `1 MiB = 1048576 B` 基準。`Pending` Pod のイベントは `0/1 nodes are available: 1 node(s) had untolerated taint(s)` を確認。`controller.log` 上の Taint 付与イベントは起動直後スパイクを含め `{"action":"add","psiFull":11.57,"reason":"pressure","slots":0}`（定常時も `slots=0` で `no-slots` を維持）。

---

## 2. 分かったこと（ADR-0016 未確定 5 への回答）

1. **軽い Pod の混在に合わせて満員ラインが自動で後ろに伸びる**：
   - 均一ベンチでは `footprint ~200MB` で `N=30` が満員だったが、混合（`HOT_RATIO=0.4`）では `footprint` が自動で `~170–175MB` に下がり、`N=30`（`slots=6`）・`N=34`（`slots=3`）を通過して **`N=36`（`SwapFree=346MB`、定常 PSI full `3.47〜4.09%`、p99 `101ms`）でちょうど `slots=0` の Taint が発火**した。
2. **超過スケジュール防止が機能**：
   - `N=38`（`+2 cold`）では Taint により新規 2 Pod が `Pending` でブロックされ、既存 36 Pod の負荷試験も `p99 = 82.56ms`・エラー `0`・OOM `0` で維持された。
3. **不均一ワークロード特有の限界・注意点**：
   - **レイテンシ要因**：`sandbox-hot` は合計メモリが小さい一方、`P_COLD=0.05`・HOT `60MB` のため `N=30` でも `cold_hits=29`・`p99=116.21ms` と計算/読み戻しによるレイテンシ増が起きる（メモリ容量残量だけでは決まらない）。
   - **平均値の弱点**：今回は cold/hot のサイズ差が約 1.8 倍（~200MB vs ~110MB）かつ `mem_reserve_pct=5%` の余裕があったため平均値で間に合ったが、もっと大きい Pod（例：512MB）が 1 つ混ざる構成では「空き枠 1 以上に見えても入らない」誤差が出るため、本番では `--pod-footprint-mb` を最大寄りにするか Pod クラス別の見積もりが必要になる。
