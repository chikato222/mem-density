# PLAN: 案A（Web ダッシュボード刷新）＆ 案B（LP・節約額シミュレーター Web アプリ）

- **対象リポジトリ**: `mem-density`
- **ブランチ**: `feat/launch-a-b-ui-simulator`（`feat/launch-p0-packaging` からのスタック分岐）
- **技術スタック**: `Rust / HTML / CSS / Vanilla JS / GitHub Actions`
- **作成日**: `2026-12-17`
- **ステータス**: `Done`

---

## 1. ゴール（Goal）

P0（配布基盤）の上に、ローンチ直後に価値が一目で伝わり実クラスタでも使える **案 A（controller 内蔵 Web UI ダッシュボード）** と **案 B（公開向け LP ＋ 節約額シミュレーター Web アプリ）** を実装する。

- [x] **案 A**：`density-controller` に `GET /api/state` と刷新した単一ファイル HTML ダッシュボード UI（`include_str!`）を追加し、`simulate FILE --html` でも同一ダッシュボードを出力できること
- [x] **案 A 安全性**：`X-Content-Type-Options: nosniff`・`Content-Security-Policy`・`Referrer-Policy: no-referrer` を付与し、スクリプト埋め込み JSON エスケープ・HTML エスケープ・`textContent`/`createElement` ベース描画で XSS を防ぐこと（Cargo 依存・`Cargo.lock` 変更なし）
- [x] **案 B**：`site/` に依存なし静的 Web アプリ（LP ＋ クラスタ規模試算 ＋ `kubectl get nmr -o json` ブラウザ内シミュレーター）を構築し、Rust `report` クレートとの 1:1 計算一致を `node site/engine.test.js` で自動検証すること
- [x] **配布・CI 統合**：`.github/workflows/pages.yml`（GitHub Pages デプロイ、全 Action SHA 固定）と `.harness/check.sh` 統合および `README.md` 更新が完了し、全チェックが PASS すること

---

## 2. スコープ外（Out of Scope）

今回のブランチでは **意図的に扱わないこと**：

- 案 C（マルチクラスタ SaaS 用の認証・DB・課金バックエンド・テナント管理）
- ダッシュボード UI からの Taint 付与／解除や Helm 設定のライブ書換操作（安全境界と最小権限 RBAC を守るため、controller UI は厳格に読み取り専用とする）
- 外部 CDN ライブラリ・Web フォント・Node/npm ビルドツールチェインの追加

---

## 3. 設計方針・前提（Design Notes）

- **採用方針**:
  1. **依存ゼロ・軽量常駐（64Mi RAM 枠遵守）**：`Cargo.toml` / `Cargo.lock` を一切変更せず、`serde_json::json!` と `include_str!("../assets/dashboard.html")` のみで構築する。静的 UI も外部 CDN に依存しないため閉域クラスタ・厳格な CSP 環境で動作する。
  2. **多層 XSS 防御と後方互換**：
     - サーバー側は `<` / `>` / `&` / U+2028 / U+2029 を `\u003c` 等にエスケープした初期 JSON と `html_escape` 済み `<noscript><pre>...</pre></noscript>` を出力し、`curl` や非 JS 環境でも従来のテキスト表を閲覧可能にする。
     - クライアント JS（`dashboard.html` および `site/app.js`）はノード名や API/JSON 入力を絶対に `innerHTML` へ渡さず、`createElement` / `createElementNS` + `textContent` のみで DOM / SVG を構築する。
  3. **Rust ↔ JS 計算一致（1:1 Parity）**：`site/engine.js` は UMD 形式で `file://`・GitHub Pages・`node` テストのすべてで同一動作し、`agent/crates/report`（`lib.rs` / `admit.rs` / `score.rs`）の整数切り捨て（`Math.floor` / `Math.trunc`）・`round`・ソート順・ヒステリシス・`maxFullFraction` を厳密に再現する。
- **制約・前提**:
  - 生成する `helm install` コマンドは数値の範囲制限と通貨ホワイトリスト（`EUR` / `USD` / `JPY`）を通し、シェルインジェクション余地を排除する。
  - ローカルベンチ以外の数値を捏造せず、`docs/stage2-report.md` と `docs/stage3-report.md` に記録された実測値のみを証拠として掲載する。

---

## 4. 変更ファイル一覧（Planned File Changes）

| ファイルパス | 種別 | 変更内容の要約 |
| --- | --- | --- |
| `docs/PLAN-launch-ui-simulator.md` | 新規 | 本設計計画書（`PLAN_TEMPLATE.md` 準拠） |
| `agent/crates/controller/src/ui.rs` | 新規 | `DashboardState`・`state_to_json`・XSS エスケープ・HTML 描画・単体テスト |
| `agent/crates/controller/assets/dashboard.html` | 新規 | 自己完結・観測用 Web コンソール UI（フィルタ・検索・単価試算・自動更新） |
| `agent/crates/controller/src/http.rs` | 変更 | `/api/state` 追加、`ControllerView::render_html` 更新、CSP/セキュリティヘッダ付与、結合テスト追加 |
| `agent/crates/controller/src/main.rs` | 変更 | `mod ui;`、`simulate --html` 追加、`USAGE` 更新 |
| `site/engine.js` | 新規 | Rust `report` 1:1 互換計算・クラスタ試算・プリセット・安全コマンド生成（UMD） |
| `site/engine.test.js` | 新規 | `lab/stage3/*.json` 実ファイルを用いた Node 単体テスト |
| `site/index.html`, `site/styles.css`, `site/app.js` | 新規 | 製品 LP ＋ 2 モード節約額シミュレーター Web アプリ（DOM/SVG 安全描画） |
| `.github/workflows/pages.yml` | 新規 | SHA 固定＋`engine.test.js` ゲート付き GitHub Pages 公開ワークフロー |
| `.github/workflows/ci.yml`, `.harness/check.sh`, `README.md` | 変更 | `simulate --html`・`node site/engine.test.js` 検証統合、README 案内追記 |

---

## 5. マイルストーン（Milestones）

### M1: 案 A（`density-controller` Web UI ダッシュボード・`/api/state`）
- **想定コミット**: `feat(M1): upgrade density-controller Web UI dashboard and add /api/state`
- **完了条件**:
  - [x] `ui.rs`・`assets/dashboard.html`・`http.rs`・`main.rs` が実装され `Cargo.lock` が無変更であること
  - [x] `cargo test --workspace`（XSS / CSP / `/api/state` / `GET /` テスト含む）と `cargo build --release --locked`・`simulate --html` が PASS すること
  - [x] `./.harness/check.sh` が PASS すること

### M2: 案 B（製品 LP ＋ 節約額シミュレーター Web アプリ `site/`）
- **想定コミット**: `feat(M2): add product landing page and interactive savings simulator web app`
- **完了条件**:
  - [x] `site/engine.js` が `report` クレートと一致し、`node site/engine.test.js` が全合格すること
  - [x] クラスタ構成試算＋`kubectl get nmr -o json` 実測試算＋実測エビデンス＋5 分 Quickstart が揃い、`innerHTML` 非使用で XSS 安全であること
  - [x] `./.harness/check.sh` が PASS すること

### M3: GitHub Pages・CI/ハーネス統合・README 更新
- **想定コミット**: `infra(M3): add GitHub Pages workflow, simulator parity tests, and update docs`
- **完了条件**:
  - [x] `.github/workflows/pages.yml`（全 Action SHA 固定）と `.harness/check.sh` / `ci.yml` への統合が完了していること
  - [x] `README.md` がダッシュボード UI・`simulate --html`・`site/` シミュレーターを反映していること
  - [x] `./.harness/check.sh` 全項目・`node site/engine.test.js`・`cargo build --release --locked` が PASS すること

---

## 6. 検証計画（Verification）

- **自動検証（決定論的）**:
  - `./.harness/check.sh`（clippy・Cargo 単体テスト・`simulate` テキスト＆`--html` スモーク・JSON・shellcheck・Helm lint/境界チェック・`node site/engine.test.js`・秘密情報スキャン）
  - `cd agent && cargo build --release --locked --bin memd --bin density-controller`
- **レビュー後 / 実機確認**:
  - `density-controller simulate lab/stage3/bench-model-reports.json --html` をブラウザで視認確認、または `site/index.html` のローカル表示確認
  - CI（GitHub Actions）上でのワークフロー実行および GitHub Pages 公開確認（push / PR 後）

---

## 7. リスクと対策（Risks & Mitigations）

| リスク | 影響度 | 予防策・切り戻し手順 |
| --- | --- | --- |
| ノード名や `NodeMemoryReport` 入力を通じた XSS | 高 | HTML エスケープ、JSON 埋め込みエスケープ（`\u003c` 等）、厳格 CSP、DOM `textContent`/`createElement` 限定描画 |
| Rust と JS の数値計算ズレ（端数切り捨て・`memReservePct` 等） | 中 | `lab/stage3/*.json` を直接読む `node site/engine.test.js` で回帰防止し CI/ハーネスへ常時組み込み |
| HTTP ダッシュボード応答肥大による 64Mi メモリ超過 | 中 | `dashboard.html` を 20 KB 前後の単一静的アセットに抑え、既存 `Semaphore` 同時接続制限内で処理 |

---

## 8. レビュー履歴（Review Log）

| 日時 | 対象 | 判定 | 主な指摘・対応メモ |
| --- | --- | --- | --- |
| 2026-12-17 | M0〜M3 (`feat/launch-a-b-ui-simulator`) | `CHANGES_REQUESTED` | 自動検証（`./.harness/check.sh` 8項目・`engine.test.js`・`deepStrictEqual` 一致・XSS・CSP・Pages Actions SHA）はすべて PASS。Major 2件（① `site/index.html` の stage2 実測値表記の整合、② クラスタ試算タブの単一VMベンチ前提＋2026-12単価概算注記）および Minor（`engine.js` 整数/`u32`/空文字パリティ、`dashboard.html` 相対パス＋`AbortController`、Pages 静的ファイル限定・CSP メタ）を修正し再レビューへ。 |
| 2026-12-17 | M3-review (`925a7f3`・全 `feat/launch-p0-packaging..925a7f3`) | `APPROVE` | 前回 Major 2 件と関連 Minor すべての解消を確認（Blocker 0 / Major 0、`./.harness/check.sh` 8 項目・`node site/engine.test.js` 5 スイート PASS）。残 Minor（`engine.js` のブラウザ向け厳格検証注記）と本 `PLAN` 完了記録を反映して `Done`。 |
