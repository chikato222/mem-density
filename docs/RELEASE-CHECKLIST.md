# Public Release Checklist (`v0.1.0`)

非公開（Private）リポジトリから **Public 公開＋初回リリース（`v0.1.0`）＋GitHub Pages 公開** を行う際の実行順チェックリストです。

---

## 1. 公開前チェック（リポジトリ内・設定確認）

- [x] `./.harness/check.sh`（8 項目）と `cargo build --release --locked` がすべて PASS
- [x] GitHub Actions `CI`（Rust / Helm & CRD parity / promtool / Docker Buildx smoke）が `main` で全 PASS
- [x] `LICENSE`（Apache-2.0）・`SECURITY.md`・`CONTRIBUTING.md`・`CHANGELOG.md`・`.github/dependabot.yml`・Issue/PR テンプレートが揃っている
- [x] 追跡ファイル・Git 履歴に秘密鍵・API トークン・実サーバー IP・ローカルパスが混入していない（過去の個人メールおよび一時混入 IP を履歴書換で除去済み）
- [x] 不要なリモート作業ブランチ（`origin/claude/*`）を削除し、リポジトリローカルの `user.email` を GitHub noreply へ設定済み
- [ ] **（重要）GitHub の過去 PR キャッシュ（`refs/pull/*/head`）対策**：既存リポジトリのクローズ済み PR には履歴書換前のコミット参照が残るため、個人メール・旧 IP を完全に公開面から消したい場合は、Public 化前に **リポジトリを新規作成（または削除→再作成）して書換済み `main` のみを push** する（または GitHub Support へ PR キャッシュ削除を依頼する）
- [ ] **端末グローバル Git 設定と GitHub メール保護**：`~/.gitconfig`・Nix home-manager 設定の `user.email` を noreply へ変更し、GitHub Settings → Emails で *Keep my email addresses private* と *Block command line pushes that expose my email* を有効化する
- [ ] 本チェックリストを含む公開準備ブランチを `main` へマージし、`main` の CI が緑であることを確認する

---

## 2. GitHub リポジトリ公開＆設定（Web UI または `gh`）

1. **リポジトリを Public へ切替**
   - GitHub Settings → General → Danger Zone → *Change repository visibility* → **Public**
2. **リポジトリメタデータ設定**
   - Description: `Kubernetes memory density controller and swap-lending node agent (Rust)`
   - Website: `https://chikato222.github.io/mem-density/`
   - Topics: `kubernetes`, `rust`, `cgroup-v2`, `swap`, `zswap`, `helm`, `memory-optimization`
3. **セキュリティ＆ブランチ保護設定**
   - Settings → Code security → *Private vulnerability reporting* / *Dependabot alerts* / *Dependabot security updates* を有効化
   - Settings → Branches / Rulesets → `main` に PR 必須＋`CI` ステータスチェック必須を設定
4. **GitHub Pages 有効化＆デプロイ**
   - Settings → Pages → Build and deployment → Source を **GitHub Actions** に設定
   - Actions → *Deploy Landing Page & Simulator* → **Run workflow**（`main`）を実行し、`https://chikato222.github.io/mem-density/` が表示されることを確認

---

## 3. 事前リリース検証（任意・強く推奨）

正式タグ `v0.1.0` を切る前に、プレリリース版でマルチアーキ GHCR 公開と実クラスタ Helm 導入を 1 度通しておくと安全です。

1. Actions → *Release Images & Helm Chart* → **Run workflow**
   - Branch: `main`
   - `version`: `0.1.0-rc.1`
   - `push_artifacts`: `true`
2. 完了後、GitHub Packages で以下の 3 パッケージの可視性が **Public** になっていることを確認（Private の場合は各パッケージの Package Settings から Public へ切替）：
   - `ghcr.io/chikato222/mem-density-memd`
   - `ghcr.io/chikato222/mem-density-controller`
   - `ghcr.io/chikato222/charts/mem-density`
3. テストクラスタ（k3s VM 等）で認証なしインストール〜アップグレード〜アンインストールを検証：
   ```bash
   helm install mem-density oci://ghcr.io/chikato222/charts/mem-density \
     --version 0.1.0-rc.1 -n mem-density --create-namespace
   helm upgrade mem-density oci://ghcr.io/chikato222/charts/mem-density \
     --version 0.1.0-rc.1 -n mem-density --reuse-values --set controller.applyTaints=true
   helm upgrade mem-density oci://ghcr.io/chikato222/charts/mem-density \
     --version 0.1.0-rc.1 -n mem-density --reuse-values --set controller.applyTaints=false
   helm uninstall mem-density -n mem-density
   ```

---

## 4. 正式タグ `v0.1.0` 発行

1. `CHANGELOG.md` の `[0.1.0]` リリース日付を更新し `main` へマージ
2. `main` の最新コミットにタグを打って push：
   ```bash
   git checkout main && git pull --ff-only
   git tag -a v0.1.0 -m "v0.1.0: initial public preview"
   git push origin v0.1.0
   ```
3. Actions → *Release Images & Helm Chart* の成功を確認：
   - マルチアーキイメージ（`linux/amd64`, `linux/arm64`）が `0.1.0` および `latest` で GHCR に公開されていること
   - Helm OCI チャート `oci://ghcr.io/chikato222/charts/mem-density:0.1.0` が認証なしで `helm show chart` できること
   - GitHub Release `v0.1.0` が `.tgz` 添付付きで作成されていること
