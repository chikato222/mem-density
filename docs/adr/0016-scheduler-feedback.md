# ADR-0016：スケジューラへの反映（第一歩：満員のノードに Pod を送らせない）

- 状態：採用（2026-12-17）。第一歩のキャリブレーション（RAM 予備 `mem_reserve_pct` 既定 5% の導入）と第二歩（`--apply-taints` による Taint 付け外し・`clear-taints`）を実装し、VM 上の E2E 検証まで完了
- 段階：3（後半）
- 関連：[ADR-0015](0015-cluster-controller.md)（報告と節約額。この ADR は、その「未確定 5」を決める）、[ADR-0011](0011-swap-lending.md)（swap 貸し出し）、[段階2 レポート](../stage2-report.md)

## 背景：スケジューラは「request」しか見ていない
Kubernetes のスケジューラは、Pod をどのノードに置くかを **Pod の memory request の合計** と **ノードの allocatable**（置ける量）だけで決める。
実際に使っている RAM も、memd が貸した swap の残りも見ていない。

段階2のベンチに当てはめると、ずれがはっきり出る。

| | 値 | 出典 |
|---|---|---|
| Pod 1 個の request | 96Mi（約 101MB） | [段階2 レポート](../stage2-report.md) |
| Pod 1 個が実際に使う量 | 約 235MB（request の約 2.4 倍） | [段階2 レポート](../stage2-report.md) |
| スケジューラが「入る」と考える数 | **37 個**（`Allocatable 3911540Ki ≈ 3820Mi` から常駐 Pod request 合計 `172Mi` を引き `÷ 96Mi ≈ 37.99`。`kube-system` のみでも 38 個） | 2026-12-17 VM の `kubectl describe node memlab` で実測 |
| 実際に入った数（memd あり） | **30 個**。31 個目で swap を使い切って不合格 | 段階2 レポート |

つまり、スケジューラは 31 個目以降も平気でこのノードに送る。そのとき memd にできるのは「貸した swap を返してもらう」ことだけで、ノードは詰まる。
逆に、空いているノードがあっても、スケジューラはそれを理由に選ぶわけではない。

kubelet にも「メモリが足りない」ときに付く Taint（`node.kubernetes.io/memory-pressure`）はあるが、出るのは追い出し（eviction）の直前で、遅い。swap があると、そこまで行く前に PSI が上がって遅くなる。

## 決定
2 段階で進める。今回はその **第一歩の、計算と判定まで**。

### 第一歩（今回）：「空き枠」を数えて、満員のノードを決める（dry-run）
1. **memd の報告に `memAvailableBytes` を足す**（/proc/meminfo の MemAvailable）。古い memd は送らないので、無くても読める（`Option`）。
2. **空き枠（slots）＝ そのノードに、あと何個 Pod が入るか** を、報告から計算する（`report::admit::capacity`）。
   ```
   使っている量   = (RAM − MemAvailable) + (swap 全体 − swap 空き)
   Pod 1 個の大きさ = 使っている量 ÷ Pod 数        （--pod-footprint-mb で固定もできる）
   まだ置ける量   = MemAvailable + swap 空き −（RAM 全体 × 予備 5% ＋ swap 全体 × 予備 5%）
   空き枠        = まだ置ける量 ÷ Pod 1 個の大きさ（切り捨て）
   ```
   「Pod 1 個の大きさ」には k3s などシステムの分も割り込むので、少し大きめ（＝空き枠は少なめ、安全側）に出る。
3. **満員の判定**（`report::admit::plan`）：
   | 状態 | 判定 |
   |---|---|
   | PSI full ≥ 5% | 満員（pressure）。空き枠が分からなくても |
   | 空き枠 < 1 | 満員（no-slots） |
   | 前に満員で、空き枠 < 2 か PSI full ≥ 2.5% | 満員のまま（holding）。行ったり来たりしないため |
   | 報告が 120 秒より古い | 満員にしない（stale）。memd が止まったら、ふつうの Kubernetes に戻す |
   | MemAvailable が無い・Pod 0 個 | 満員にしない（unknown） |
   | 満員が全ノードの半分を超える | 苦しいノード → 前から満員 → 空き枠が少ない順に半分まで。残りは見送り（capped）。最低 1 台は満員にできる |
4. **density-controller は判定をログと `/admit`・`/metrics` に出すだけ**（dry-run）。ノードには何も書かない。RBAC も変えない。
   `capped` が 0 でないときは「クラスタ全体で足りない。ノードを足す合図」になる。

### 第二歩（実装・E2E 検証済み）：満員のノードに Taint を付ける
- 満員のノードに `mem-density.io/memory-full:NoSchedule` を付け、満員でなくなったら外す。
- 既定のスケジューラのまま効く。Pod の書き換えも要らない。外せば元どおりになる。
- 実装仕様（`crates/controller/src/taint.rs`・`deploy/controller.yaml`）：
  - オプトイン方式（`--apply-taints` 指定時のみ書き込み、既定は dry-run のまま）。
  - RBAC に `nodes` の最小権限（`get`, `list`, `patch`）を追加。`memd` は既存の `operator: Exists`、`density-controller` は `mem-density.io/memory-full:NoSchedule` の Toleration を付与。
  - 既存の他 Taint を壊さないよう、`get` で最新の Node を読み、`resourceVersion` 付きの Merge Patch（空になったときは `taints: null`）で更新し、409 Conflict 時は最大 3 回リトライする。
  - コントローラー起動時は Node 上の現在 Taint から `prev_full` を復元し、緊急時には `density-controller clear-taints` で一括解除できるようにした。

### その先（別の ADR）：空いているノードを選ばせる
Taint は「送らない」しか言えない。「空き枠が多いノードを選ぶ」には Score が要る。候補は **スケジューラ extender**（HTTP で点数を返す。Rust で書ける）。

## 選択肢（比べたもの）
| 案 | 中身 | 良い点 | 悪い点 | 判断 |
|---|---|---|---|---|
| **満員の Taint** | 空き枠 0 のノードに NoSchedule | 既定のスケジューラのまま。Pod を変えない。外せば戻る | オン・オフだけで、選ぶ力はない。報告の遅れ（最大 30 秒＋30 秒）の間に Pod がまとめて来ると入りすぎる | **第一歩に採用** |
| スケジューラ extender（Score・Filter） | スケジューラが HTTP で外のプログラムに点数を聞く | Rust で書ける。空いているノードを選ばせられる | Pod を置くたびに HTTP を待つ。k3s ではスケジューラの設定ファイルが要る。古い仕組みで、新しく作るなら Scheduling Framework が勧められている | 次の候補 |
| Scheduling Framework のプラグイン | スケジューラに組み込む | 速い。正式な拡張方法 | Go で書き、スケジューラを作り直す。k3s では入れ替えが手間。「全部 Rust」に合わない | 見送り |
| 拡張リソース（`mem-density.io/sandbox-slot`） | ノードに「枠の数」を載せ、Pod が 1 つ要求する | スケジューラが数を正しく守る | Pod を書き換える（Webhook）必要がある。枠の数が変わり続けると扱いにくい | AI sandbox 専用の Pod に絞るなら後で検討 |
| allocatable を見かけ上増やす | kubelet の設定で置ける量を増やす | 何も足さずに Pod が増える | 逆向き（今は「入りすぎ」が問題）。戻すのが難しく危ない | 不採用 |
| 何もしない | 人が節約額を見る | 安全 | 31 個目が送られてくる | 今の状態 |

参考：実際の使用量を見て点数を付ける考え方は、Kubernetes の scheduler-plugins（Trimaran など）にもある。今回は CPU ではなくメモリと swap の空きで、memd の報告を使う点が違う。

## 数字で確かめる（模型、クラスタなし）
段階2の均一ベンチを数字の模型にした（`lab/stage3/bench-model-reports.json`、テスト `bench_model_stops_at_thirty_pods`）。
RAM 3.8GB・swap 4GB、Pod 1 個 235MB、システム約 500MB、RAM の残りが 150MB になったら swap にあふれる、とした。

| Pod 数 | 26 | 27 | 28 | 29 | 30 | 31 |
|---|---|---|---|---|---|---|
| 空き枠 | 4 | 3 | 2 | 1 | **0（満員）** | 0（満員） |
| Pod 1 個の大きさ（推定） | 254MB | 254MB | 253MB | 252MB | 252MB | 251MB |
| 実測（段階2） | 合格 | 合格 | 合格 | 合格 | 合格 | **不合格** |

30 個で満員になり、31 個目を送らない。実測の天井（30）と合う。
**ただし**、システム 500MB は「31 × 235MB ＋ システム ≈ RAM＋swap」になるように置いた値なので、この一致は式が素直に動くことを示すだけで、式が正しい証拠ではない。
本当の確かめは VM で行う（下の「未確定 1」）。

## 理由
- 段階2で見えた本当の壁は「スケジューラが入りすぎを止めない」こと。まず止めるのがいちばん効く。選ばせる（Score）のはその後でよい。
- Taint は Kubernetes の標準の仕組みで、外せば元に戻る。「とりあえずやってみる」に合う。
- 計算と判定を `report` クレートの純粋な関数にしたので、クラスタなしでテストと simulate ができる。まず dry-run で、判定が実測と合うかを見てから書き込みに進む。

## トレードオフ・リスク
- **遅れ**：memd の報告は 30 秒ごと、判定も 30 秒ごと。その間に Pod がまとめて来ると、満員を超える。空き枠 1 未満で満員にしているのは、この遅れの分の余裕でもある。
- **toleration を持つ Pod**（`operator: Exists` で全部許す Pod など）は Taint を無視する。DaemonSet の Pod も、許していなければ満員のノードに新しく入れなくなる。
- **Pod の大きさの推定**は平均なので、大きさがばらばらの Pod が混ざると外れる。大きい Pod が来れば空き枠より少なくしか入らない。
- **zswap**：swap に出たページは圧縮されて RAM に残る。その分は「使っている RAM」に入るので、推定は安全側に振れるはず。VM で確かめる。
- **満員が多すぎるとき**、半分までしか満員にしない。残りのノードは詰まる可能性があるが、クラスタ全体が止まるよりはよい、と判断した。

## 未確定・後で見直す点
1. **VM で判定を実測と比べる**：均一ベンチで Pod を 26 → 31 に増やしながら `/admit` を見て、空き枠 0 になる Pod 数が、実際に不合格になる Pod 数の手前かを確かめる → 解決（2026-12-17、`mem_reserve_pct=5%` を導入して N=30 で `no-slots` 到達を確認、下の「確かめたこと 2」参照）。
2. 閾値（満員：空き枠 < 1、解除：空き枠 ≥ 2、PSI 5% / 2.5%、予備 5%、上限 半分）。
3. Taint を実際に付ける実装（第二歩）。RBAC、書き方、memd の toleration → 解決（2026-12-17、`--apply-taints` / `clear-taints` を実装・E2E 検証済み、下の「確かめたこと 3」参照）。
4. Score（extender）に進むか。進むなら、k3s でのスケジューラの設定方法と、応答時間の上限を決める → 解決（2026-12-17、[ADR-0017](0017-scheduler-extender-score.md) で設計・`POST /extender/prioritize` を実装。複数ノード E2E は今後の課題）。
5. AI sandbox の Pod の大きさがばらばらなときの扱い（Pod の種類ごとに大きさを持つ、など） → `HOT_RATIO=0.4` 混合検証は完了（下の「確かめたこと 3」参照）、実ワークロード評価は今後の課題。

## 確かめたこと
### 1. 手元の環境で（2026-12-10）
- `cargo test`：全 67 件合格（新しく足した admit 6 件を含む。report は 12 件、controller は 3 件、memd の meminfo のテストを MemAvailable に合わせて変更）。`cargo clippy` の警告 0。
- `density-controller simulate lab/stage3/bench-model-reports.json`：30 Pod と 31 Pod が満員、空いているノードにあと 10 Pod。
- `simulate lab/stage3/sample-reports.json`（MemAvailable の無い古い形）：空き枠は「分からない」、PSI full 7.5% の node-c だけ満員（pressure）。

### 2. クラウド VM（`memlab`）での実測キャリブレーション（2026-12-17、詳細：[lab/stage3/results-2026-12-17.md](../../lab/stage3/results-2026-12-17.md)）
- 均一ベンチ（`96Mi`）で N=26→31 をスイープした結果、N=26〜30 は全合格（p99 29.4〜44.1ms）、N=31 で API 不応答・不合格となり、30 Pod 天井を再確認した。
- **未確定 1（空き枠 `slots` の一致度）**：N=26→30 の定常 `slots` は `5 → 3〜4 → 3 → 2 → 1` となり、**30 Pod 定常時でも `slots = 1`（`raw ≈ 1.77`）が残って `no-slots` にならなかった**（一斉起動の PSI スパイクによる `holding` で偶然 `full=true` を保ったが、緩やかな増設では 31 個目を通す恐れがある）。
  - 原因：① `nmr.pods` にシステム Pod 7 個が含まれ 1Pod 推定が `~199MB` に希釈されること、② `headroom` が `MemAvailable = 0` まで使える前提のため、カーネルが維持する最低余裕（~150–200MB）分が楽観側に出ること。
- **未確定 2（閾値調整の検証）**：実測スナップショットに対する `simulate` 感度分析から、RAM 全体の 5%（`mem_reserve_pct = 5.0`、約 200MB）を `swap_reserve_pct = 5.0` に加えて差し引くように見直したところ、N=26〜30 の `slots` が `4 → 3 → 2 → 1 → 0` となり、30 Pod で確実に `no-slots`（満員）になることを確認した（テスト `real_vm_sweep_stops_at_thirty_pods`）。

### 3. 第二歩（`--apply-taints`）の実装と E2E 検証（2026-12-17、詳細：[lab/stage3/results-2026-12-17-taint.md](../../lab/stage3/results-2026-12-17-taint.md)）
- ローカル・VM で `cargo clippy --all-targets -- -D warnings` 警告 0、`cargo test` 全 73 件合格。
- VM 上の段階増設（N=28→29→30）では `slots` が `2 → 1 → 0` と推移し、N=30 到達時に `reason: "no-slots"` で `mem-density.io/memory-full:NoSchedule` が自動付与された（p99 `49.95ms`, errors `0`）。
- N=32 へ超過投入しても新規 2 Pod は `Pending`（`had untolerated taint`）で止まり、既存 30 Pod は `p99 30.50ms`・`errors 0`・`OOM 0` で保護された。
- スケールダウン時は N=29（`slots=1`, `holding`）で Taint を維持し、N=28（`slots=2`, `open`）で自動解除、続く N=29 再増設も即完了。`clear-taints` サブコマンドによる一括解除も確認済み。
- **未確定 5（混合ワークロード：2026-12-17、[結果](../../lab/stage3/results-2026-12-17-mixed-taint.md)）**：`sandbox`（~200MB）と `sandbox-hot`（~115MB）を `HOT_RATIO=0.4` で混在させると、推定 1Pod 大きさが自動で `~170MB` に適応し、`N=30`（`slots=6`）・`N=34`（`slots=3`）を通過して **`N=36`（`SwapFree=346MB`, `p99=101.3ms`）で `slots=0`・Taint 付与**が発火した。`+2 cold`（`N=38`）は `Pending` でブロックされ既存 36 Pod（`p99=82.6ms`, OOM 0）が守られた。一方、サイズ差が極端な Pod が混ざる場合は平均値推定の誤差や、`HOT` 走査による CPU/帯域負荷（メモリに余裕があっても p99 が上がる）に注意が要る。
