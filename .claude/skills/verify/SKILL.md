---
name: verify
description: Verify mem-density changes from a fresh clone in headless mode using scripts/check.sh, simulator CLI/site checks, and Helm render guards without needing a live cluster. Use before committing or opening a PR. 実動作・シミュレータ・Helm 検証。
---

# mem-density の実動作検証（verify）

クラウドセッション（Ubuntu・画面なし・fresh clone・クラスタ不要・テストデータのみ）でも再現できる手順で検証する。

## 1. 決定論的チェック一式（必須）

```bash
bash scripts/check.sh
```

成功基準: `exit 0`（`cargo clippy --workspace --all-targets -- -D warnings`・`cargo test --workspace`・`density-controller simulate` スモーク・JSON 構文・shellcheck・Helm lint / template マトリクス・`site/engine.test.js` すべて通過）。

## 2. 変更箇所の導線確認と異常系チェック（毎回 1 件以上）

1. **シミュレータ CLI の正常系確認**:
   ```bash
   (cd agent && cargo run -q -p density-controller -- simulate ../lab/stage3/bench-model-reports.json)
   ```
   出力に `bench-26pods ... open` と `bench-29pods ... no-slots` が含まれることを確認する。
2. **失敗するべき異常系（最低 1 件）**:
   - Helm チャートを変更した場合: `helm template mem-density charts/mem-density --set controller.applyTaints=true --set controller.replicas=2` がテンプレート検証エラーで非ゼロ終了することを確認する。
   - Rust / シミュレータを変更した場合: 存在しない入力ファイルや不正 JSON を渡した際に非ゼロ終了しパニックせずエラーメッセージを返すことを確認する。
3. **Web シミュレータ（`site/`）を変更した場合**:
   ```bash
   node --check site/engine.js && node --check site/app.js && node site/engine.test.js
   ```
4. 実行したコマンドと出力を報告・PR 本文へ記録する。

## 3. 既知の制約（CI 側で検証する重い項目）

- `kind` クラスタを用いた実 E2E（`tests/e2e/kind-e2e.sh`）および Docker ビルド・`promtool` チェックは GitHub Actions（`.github/workflows/ci.yml`・`e2e-kind.yml`）が自動検証する。
