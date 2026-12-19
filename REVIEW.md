# Review instructions

このリポジトリ（`mem-density`）で致命的な失敗（常に Important / Blocker 扱い）は次の状態です:
- 既定の dry-run Helm 描画（`controller.applyTaints=false`）に `nodes` RBAC・`clear-taints` hook・`ValidatingAdmissionPolicy` が混入するなど、安全側デフォルトを破る変更
- ノードメモリ逼迫判定・taint 付与/解除・`--swap-reserve` の誤判定により、健全なノードを誤 taint する、または過負荷ノードを見逃すバグ
- `deploy/crd-nodememoryreport.json` と `charts/mem-density/crds/nodememoryreport-crd.yaml` の乖離
- `release.yml` 等での既存イメージタグ・Helm チャート版・GitHub Release の上書き、または権限過多・秘密情報の混入

## レビュー原則
- 挙動に関する指摘には、必ず根拠となるファイルパスと行番号（`path/to/file:line`）を添える。
- 指摘したバグが同種パターンの一部（例: `memd` と `density-controller`、または Rust ロジックと `site/engine.js` の整合）であれば、横展開すべき箇所を明記する。
- `charts/`・`deploy/` を変更したときは、既定 dry-run の最小権限と `applyTaints=true` + `replicas=2` の拒否条件が保たれているか確認する。
- `agent/Cargo.lock`、自動生成ファイル、および CI（`scripts/check.sh`・`ci.yml`）が既に機械検証する項目（clippy・フォーマット・単純な lint）はスキップする。
- スタイルや命名の提案は `Nit`（`Minor`）扱いとし、**1 回のレビューで最大 5 件まで**に抑える（Nit の修正往復ループを防ぐため）。
