# Contributing to mem-density

`mem-density` へのバグ報告・改善提案・Pull Request を歓迎します。

## 開発環境の前提

- **Rust**（`agent/Dockerfile` / `.github/workflows/ci.yml` に合わせたツールチェイン、`clippy` 同梱）
- **Helm v3+**（Chart lint・テンプレート検証用）
- **Node.js**（`site/engine.test.js` の 1:1 パリティテスト用）
- **Python 3**（JSON 構文検証用、`PyYAML` があると CRD 一致検証も可能）
- **shellcheck**（任意：シェルスクリプト静的検査用）

## ローカル検証（PR 前に必須）

変更後はリポジトリルートで決定論的検証ハーネスを実行し、全項目が PASS することを確認してください。

```bash
./.harness/check.sh
```

controller の起動方法や Helm チャートを変更するときは、Helm と PyYAML が使える環境で次のテストも実行します。このテストは CI と `scripts/check.sh` でも実行されます（手元で PyYAML が見つからない場合、`check.sh` は警告を出して飛ばします）。描画した起動コマンドをテスト用のバイナリで実行し、リーダー選出に未対応の Pod が書き込み処理に入らないことを確認します。

```bash
python3 tests/helm/test_controller_ha.py
```

リリースバイナリの `--locked` ビルド確認（`Cargo.lock` 整合含む）：

```bash
cd agent && cargo build --release --locked --bin memd --bin density-controller
```

`PrometheusRule` の単体テスト（Docker が利用可能な環境）：

```bash
USE_DOCKER_PROMTOOL=1 ./deploy/monitoring/check-promrules.sh
```

## 変更時のルール

1. **安全側の既定値を維持する**
   - Helm Chart の既定値（`controller.applyTaints=false`、`memd.swapReserve=0.2`）やフェイルオープン挙動を緩和する変更は、理由とリスクを明記してください。
2. **CRD の同期**
   - `NodeMemoryReport` の仕様を変更する場合は、`deploy/crd-nodememoryreport.json` と `charts/mem-density/crds/nodememoryreport-crd.yaml` の双方を更新してください（CI が意味的一致を検証します）。
3. **Rust `report` と `site/engine.js` の 1:1 パリティ**
   - `agent/crates/report` の節約額・空き枠・スコア計算ロジックを変更する場合は、`site/engine.js` および `site/engine.test.js` も合わせて更新してください。
4. **設計判断・ベンチマークの記録**
   - 重要なアーキテクチャ変更は `docs/adr/` へ ADR を追加してください。
   - パフォーマンスや密度の数値主張を行う場合は、再現条件と実測ログを `lab/` または `docs/` に残してください。
5. **秘密情報の混入防止**
   - 実サーバーの IP アドレス、認証情報、SSH 鍵、ローカル環境固有の絶対パスなどをコミットしないでください（`./.harness/check.sh` にもパターン検査があります）。

## Pull Request の流れ

1. `main` から作業ブランチを作成する。
2. 変更を実装し、`./.harness/check.sh` が通ることを確認する。
3. PR テンプレートに沿って変更概要・検証結果・破壊的変更の有無を記入して提出する。
4. セキュリティ脆弱性については PR / 公開 Issue ではなく [SECURITY.md](SECURITY.md) の手順で非公開報告してください。
