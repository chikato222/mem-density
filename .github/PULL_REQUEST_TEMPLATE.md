## 概要

<!-- 変更の目的と主な変更点を簡潔に記載してください -->

## 関連 Issue / ADR / PLAN

- 

## 変更種別

- [ ] バグ修正 (`fix`)
- [ ] 新機能 (`feat`)
- [ ] ドキュメント・設計 (`docs`)
- [ ] CI / Helm / インフラ (`ci` / `infra`)
- [ ] リファクタリング・雑務 (`refactor` / `chore`)

## チェックリスト

- [ ] `./.harness/check.sh` がローカルで PASS した
- [ ] `cd agent && cargo build --release --locked --bin memd --bin density-controller` が PASS した（Rust 変更時）
- [ ] CRD を変更した場合、`deploy/crd-nodememoryreport.json` と `charts/mem-density/crds/nodememoryreport-crd.yaml` を同期した
- [ ] `report` の計算ロジックを変更した場合、`site/engine.js` と `site/engine.test.js` の 1:1 パリティを維持した
- [ ] Helm 既定値（`applyTaints=false`・`swapReserve=0.2`）や安全境界への影響を確認した
- [ ] 秘密情報・実サーバー IP・ローカル絶対パスが含まれていないことを確認した
