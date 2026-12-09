# ADR-0016：スケジューラへの反映（第一歩：満員のノードに Pod を送らせない）

- 状態：提案（2026-12-10）。計算と判定（dry-run）を作り、手元の `cargo test` で確かめた。ノードには何も書かない。クラスタ（VM）ではまだ動かしていない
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
| スケジューラが「入る」と考える数 | 約 35 個（allocatable 約 3.7GB ÷ 101MB ≈ 36、から kube-system の Pod の request を引く） | 計算（VM の `kubectl describe node` で未確認） |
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
   まだ置ける量   = MemAvailable + swap 空き − swap 全体 × 予備 5%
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

### 第二歩（VM で第一歩を確かめてから）：満員のノードに Taint を付ける
- 満員のノードに `mem-density.io/memory-full:NoSchedule` を付け、満員でなくなったら外す。
- 既定のスケジューラのまま効く。Pod の書き換えも要らない。外せば元どおりになる。
- そのとき決めること：RBAC（nodes の get/patch）、Taint の書き方（Node の `spec.taints` は配列ごと置き換わるので、読んでから resourceVersion 付きで書く）、memd の DaemonSet にこの Taint を許す toleration を足すこと。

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
1. **VM で判定を実測と比べる**：均一ベンチで Pod を 26 → 31 に増やしながら `/admit` を見て、空き枠 0 になる Pod 数が、実際に不合格になる Pod 数の手前かを確かめる。
2. 閾値（満員：空き枠 < 1、解除：空き枠 ≥ 2、PSI 5% / 2.5%、予備 5%、上限 半分）。
3. Taint を実際に付ける実装（第二歩）。RBAC、書き方、memd の toleration。
4. Score（extender）に進むか。進むなら、k3s でのスケジューラの設定方法と、応答時間の上限を決める。
5. AI sandbox の Pod の大きさがばらばらなときの扱い（Pod の種類ごとに大きさを持つ、など）。

## 確かめたこと（2026-12-10、クラウドの作業環境で。VM は止めたまま）
- `cargo test`：全 67 件合格（新しく足した admit 6 件を含む。report は 12 件、controller は 3 件、memd の meminfo のテストを MemAvailable に合わせて変更）。`cargo clippy` の警告 0。
- `density-controller simulate lab/stage3/bench-model-reports.json`：30 Pod と 31 Pod が満員、空いているノードにあと 10 Pod。
- `simulate lab/stage3/sample-reports.json`（MemAvailable の無い古い形）：空き枠は「分からない」、PSI full 7.5% の node-c だけ満員（pressure）。
- クラスタでは未確認（VM は電源オフ）。
