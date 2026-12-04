# スプリント4：基準（ベースライン）の数字を取る

## ゴール
製品が超えるべき2つの基準を、同じ測り方（[ADR-0005](../../docs/adr/0005-benchmark-design.md)）で数字にします。

| 条件 | 意味 |
|---|---|
| **NoSwap** | Pod は swap を使えない。swap 導入前のふつうの Kubernetes |
| **LimitedSwap** | Kubernetes 標準の swap（request に比例した上限） |

Pod 数 8 / 11 / 14 / 17 × 各3回 × 2条件 = 24回（約70分）。各条件の**中央値**で比べ、
「全 Pod が動き、失敗なし、p99 ≤ 100ms」を満たす最大の Pod 数を **最大密度** とします。

## 手順（VM の中で）
```bash
cd mem-density/lab/sprint4
bash set-zswap.sh        # ADR-0006 の zswap 設定にする（1回だけ）
bash sweep.sh            # 約70分。途中でSSHが切れても止まらないよう、tmux か nohup で動かすと安心
```
一部だけ試すとき：`BEHAVIORS="LimitedSwap" PODS="11" REPEATS=1 bash sweep.sh`

## 部品
| ファイル | 役割 |
|---|---|
| `set-zswap.sh` | zswap を zsmalloc / zstd / 書き戻しあり にする（ADR-0006） |
| `set-swap-behavior.sh` | kubelet の NoSwap / LimitedSwap を切り替えて k3s を再起動 |
| `reset-node.sh` | 測定の間に Pod を止め、キャッシュと swap を空にする（前の回の影響を消す） |
| `sweep.sh` | 全条件をまとめて測る |
| `summarize.py` | 中央値の表と最大密度を出す |

## 新しい概念：中央値と繰り返し
共有 vCPU のクラウドVMは、隣の利用者の影響で同じ条件でも数字がぶれます。
3回測って**真ん中の値**（中央値）を使うと、1回だけの外れ値に引っ張られにくくなります。
