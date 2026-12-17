# ADR-0015：段階3 クラスタコントローラーと節約額（MVP）

- 状態：採用（2026-12-09）。骨組みを作り、手元の `cargo test` と VM（`memlab`）での実測（2026-12-17）、および `ValidatingAdmissionPolicy` による自ノード限定書き込み（[vap-nmr-self-node.yaml](../../deploy/vap-nmr-self-node.yaml)）を確かめた
- 段階：3
- 関連：[ADR-0009](0009-daemonset.md)（DaemonSet）、[ADR-0011](0011-swap-lending.md)（swap 貸し出し）、[段階2 レポート](../stage2-report.md)

## 背景
段階2で、memd（ノードエージェント）は 1 台のノードの中で swap を配り直し、同じノードに載る Pod を 26 → 30 に増やした。
ただし、それはノードの中でしか見えていない。製品として示したいのは「クラスタ全体で、何台分のノード（いくら）が浮いたか」。
また、段階2レポートの注意どおり、**スケジューラは memd が貸した swap を知らない**。

段階3でやることは 2 つに分かれる。
1. **見える化**：各ノードの状態を集め、節約額を数字で出す（ダッシュボード）。
2. **配置への反映**：浮いた分を使って、実際にもっと Pod を置く（スケジューラへの伝え方）。

2 は Pod の置き方を変えるので、間違えるとノードを詰まらせる。まず 1 を作り、数字を見てから 2 に進む。

## 決定（MVP の範囲）
### 1. 作るもの（すべて Rust、`agent/` のワークスペース）
| クレート | 役割 |
|---|---|
| `crates/report` | 報告の入れ物（CRD `NodeMemoryReport`）と、節約額の計算（純粋な関数、テストしやすい） |
| `crates/memd` | `--report` を足す。30 秒ごとに自分のノードの `NodeMemoryReport` を書く |
| `crates/controller`（`density-controller`） | 全ノードの報告を見張り、まとめを出す。HTTP で `/`（表）・`/summary`（JSON）・`/metrics`（Prometheus） |

### 2. ノードエージェントとの連携：CRD `NodeMemoryReport`
- `mem-density.io/v1alpha1`、クラスタ全体で 1 種類（cluster-scoped）、**1 ノードに 1 つ、名前はノード名**。
- 中身：RAM、swap 全体・空き、貸している量、**貸した分のうち使われている量**、ノードの PSI（some/full）、Pod 数、報告時刻、memd の版。
- memd は server-side apply（書き手名 `memd`）で上書きする。書けなくても本業（回収・貸し出し）は止めない（ログに `report_error`）。
- 値は「見たもの」なので `spec` に置く（`status` ではない）。書き手が memd だけなので、spec/status を分ける意味がない。Node Feature Discovery の `NodeFeature` と同じやり方。

### 3. kube-rs の構成
- コントローラーは `kube::runtime::reflector` で報告の一覧を手元に写す（変わったときだけ API から届く。毎回一覧を取り直さない）。
- 30 秒ごとに、写しから `report::summarize` を呼び、JSON の 1 行をログに出す。HTTP は、その場で写しから計算して返す。
- **何も書かない**。ノードにも Pod にも触らない。だから `Controller`（調整ループ）ではなく、reflector だけで足りる。調整ループは「配置への反映」を作るときに使う。
- HTTP は tokio の TcpListener で手書き（Web フレームワークを入れない）。常駐物を軽く保つため。

### 4. 節約額の算出方法
```
浮いた RAM（ノードごと）= 貸した swap のうち、使われている量
                        ＝ コンテナごとの「swap 使用量 − LimitedSwap が決めたもとの上限」の正の部分の合計
台分（ノードごと）    = 浮いた RAM ÷ そのノードの RAM
要らなくなったノード   = 数えたノードの 台分 の合計
月の節約額            = 要らなくなったノード × ノード 1 台の月額（--node-price-month）
```
考え方：memd がいなければ（LimitedSwap だけなら）、もとの上限を超えた分は swap に出せず、RAM に置くしかなかった（入らなければ OOM）。
だからその量は「memd のおかげで RAM が要らなくなった量」とみなせる。

**数えないノード**（少なめに出すため）：
- 報告が 120 秒より古い（memd が止まっている）。
- ノードの PSI full が 5% 以上（性能を守れていない詰め込みは節約ではない。memd の停止の閾値と同じ）。

### 5. MVP に入れないもの
- スケジューラへの反映（下の「選択肢」）。
- 回収（memory.reclaim）で減った RAM の計上。回収したページは、多くは LimitedSwap の上限の中に収まる（memd なしでも、いずれカーネルが追い出せた）ので、貸し出しと分けて考える。
- Grafana などの本格的なダッシュボード。まず `/metrics` を出しておけば、あとで Prometheus と Grafana で読める。
- コンテナイメージ。段階1と同じく、ノードに置いた実行ファイルを借りる（`/opt/memd/`）。

## 選択肢（比べたもの）
### 報告の運び方
| 案 | 良い点 | 悪い点 |
|---|---|---|
| **CRD（採用）** | 型がある。`kubectl get nmr` で人も見られる。kube-rs で型付きに扱える | CRD を入れる手間 |
| Node の注釈に JSON | CRD が要らない | memd に「Node を書き換える」強い権限が要る。注釈は型がない |
| memd が `/metrics` を出し、Prometheus が集める | 監視の定番 | Prometheus が前提になる。コントローラーが判断に使うには遠回り |

### スケジューラへの伝え方（段階3の後半で決める）
| 案 | 中身 | 心配 |
|---|---|---|
| 拡張リソース | ノードに `mem-density.io/lendable-swap` のような量を載せ、Pod が要求する | Pod 側の書き換えが要る（Webhook で足すなど） |
| スケジューラのプラグイン（Score） | 貸せる swap が多いノードを高く点数付け | スケジューラの入れ替えが要る。k3s では手間 |
| ノードの allocatable を見かけ上増やす | 既存のスケジューラのまま Pod が増える | kubelet の設定に触る。戻すのが難しい。危ない |
| 何もしない（今の MVP） | 人が節約額を見て、ノード台数を減らす | 自動では増えない |

推奨：まず「何もしない」で数字を見る → 次に「スケジューラの Score プラグイン」か「拡張リソース」を ADR で決める。

## 理由
- 「成果は必ず数字で示す」が方針。配置を変える前に、何が浮いているかを測れる道具が要る。
- 読むだけのコントローラーなら、壊れても困るのはダッシュボードだけで、Pod の性能には影響しない。とりあえずやってみるフェーズに合う。
- 計算を `report` クレートの純粋な関数にしたので、クラスタなしで `density-controller simulate` やテストで確かめられる。

## トレードオフ・リスク
- 「浮いた RAM」は推定。swap に出たメモリが本当に冷えていたか（後で読み戻されて遅くならないか）は、PSI の閾値でしか守っていない。
- 0.23 台分のように端数が出る。実際にノードを 1 台減らせるのは、合計が 1 台分を超え、しかも Pod を寄せられるときだけ。
- memd の権限で、どのノードの報告も書けてしまう（RBAC では「自分のノードの分だけ」に絞れない） → 解決（2026-12-17、[vap-nmr-self-node.yaml](../../deploy/vap-nmr-self-node.yaml) で API サーバー側制限を追加）。
- 報告は 30 秒ごとなので、ダッシュボードの数字は最大 30 秒ほど遅れる。

## 未確定・後で見直す点
1. **節約額の式**：「貸した swap の使用量 ÷ RAM」は、段階2のベンチで実測した 26 → 30 Pod（約 13%）と合うかを、VM で `--report` を付けて比べる。合わなければ式を見直す（例：Pod 1 個あたりの使用量で割って「増えた Pod 数」も出す）。
2. **PSI full 5% の線**：ノードを数えない線として妥当か。p99 レイテンシと突き合わせて決める。
3. **権限の絞り込み**：ValidatingAdmissionPolicy で「サービスアカウントのトークンに入っているノード名と、報告の名前が一致するときだけ書ける」にする（新しい Kubernetes では、Pod に渡るトークンにノード名が入る。対応する版は使うときに確かめる） → 解決（2026-12-17、k3s `v1.37.3+k3s1` で検証済み、下の「確かめたこと」および [results-2026-12-17-vap.md](../../lab/stage3/results-2026-12-17-vap.md) 参照）。
4. **報告の間隔**（30 秒）と、古いとみなす時間（120 秒）。
5. **スケジューラへの反映**の方式（上の表） → 解決（[ADR-0016](0016-scheduler-feedback.md) の満員 Taint 実装・検証済み、Extender Score は [ADR-0017](0017-scheduler-extender-score.md) で設計・実装済み）。
6. **コンテナイメージ**を作るか（今はノードの実行ファイルを借りる）。複数ノードのクラスタでは必要になる → 解決（2026-12-17、[agent/Dockerfile](../../agent/Dockerfile) と [deploy/image/](../../deploy/image/) を作成。実イメージビルド・配布は未実施）。
7. 金額の単価は手で入れている。クラウドの価格 API から取るかは、後で考える。

## 確かめたこと
### 1. 手元の PC で（2026-12-09）
- `cargo test`：全 61 件合格（新しく足した report 6 件、controller 3 件、memd 3 件を含む）。`cargo clippy` の警告 0。
- `density-controller simulate lab/stage3/sample-reports.json --node-price-month 6`：4 ノードのうち、古い 1 台と苦しい 1 台を除いた 2 台が数えられ、0.23 台分・月 1.38 EUR と出た。
- memd の実行ファイルは 12.45MB → 12.76MB（+0.3MB）。

### 2. クラウド VM（`memlab`）で（2026-12-17、詳細：[lab/stage3/results-2026-12-17.md](../../lab/stage3/results-2026-12-17.md)）
- DaemonSet の `memd`（`--lend-swap --swap-reserve 0.05 --report`）と `density-controller` を実クラスタで 40 分間（N=26〜31 スイープ）稼働させ、再起動 0・OOM 0 で動作することを確認。
- **未確定 1（節約額の式）**：N=30 定常時の `nodesSaved` は `0.128〜0.139` 台分（N=26〜30 全体で `0.139〜0.172` 台分）となり、段階2の実測ノード削減比（26 → 30 Pod、1 − 26/30 ≈ `0.133` 台分）とよく一致した。
- **未確定 2（PSI full 5% ライン）**：合格回（p99 29.4〜44.1ms）の負荷中 PSI full 最大は `0.00〜3.90%` ですべて `counted`、破綻した N=31 は `29〜62%` に急騰し `pressured` で除外された。ただし一斉起動直後の 60〜90 秒は一時的に `pressured` になる。
- **安全装置**：N=31 で API が不応答になった際、memd の 3 秒書き込みタイムアウト保護（`report_error`）が実動作し、本業（回収・貸し出し）が API 待ちで停止しないことを確認。
- **未確定 3（権限絞り込み・VAP）**：`deploy/vap-nmr-self-node.yaml`（[検証結果](../../lab/stage3/results-2026-12-17-vap.md)）を k3s に適用し、Pod SA トークンの `authentication.kubernetes.io/node-name` クレームと `metadata.name` / `spec.nodeName` の一致強制を検証。`memd` の定期報告は正常に継続し、他ノード名 CREATE および `spec.nodeName` 偽装 PATCH はともに HTTP 422（VAP 拒否）でブロックされた。
- **未確定 6（コンテナイメージ化・C2）**：マルチステージ [agent/Dockerfile](../../agent/Dockerfile) と `/opt/memd/` の hostPath に依存しない自己完結マニフェスト（[deploy/image/memd.yaml](../../deploy/image/memd.yaml)・[deploy/image/controller.yaml](../../deploy/image/controller.yaml)）を追加し、複数ノード展開に向けた配布経路を用意した（ローカルでの `cargo build --release --locked` は確認済み、コンテナイメージのビルド・クラスタ配備は未実施）。
