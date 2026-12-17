# Security Policy

## Supported Versions

| Version | Supported |
| --- | --- |
| `0.1.x` (latest `main`) | Yes (best-effort) |

## Reporting a Vulnerability

**脆弱性を公開 Issue や Pull Request に投稿しないでください。**

セキュリティ上の問題を発見した場合は、GitHub リポジトリの **Private Vulnerability Reporting（Security Advisories）** から非公開でご報告ください。

- 報告先: <https://github.com/chikato222/mem-density/security/advisories/new>

報告時に以下の情報を含めていただけると迅速な調査に役立ちます：

- 影響を受けるコンポーネント（`memd` / `density-controller` / Helm Chart / `site/` 等）とバージョン（タグ・コミット SHA）
- 再現手順または PoC（可能な範囲で最小構成）
- 想定される影響範囲（権限昇格・他ノード報告の改ざん・DoS・XSS 等）

確認後、可能な限り速やかに受領連絡および修正方針の共有を行います。

## Security Model & Hardening Notes

`mem-density` を運用する際は、以下の権限境界と推奨ハードニングを前提としてください。

1. **`memd`（ノードエージェント DaemonSet）**
   - `/host/cgroup` の `memory.reclaim` および `memory.swap.max` への書き込みを行うため、`privileged: true` で動作します（ルートファイルシステムは読み取り専用）。
   - ノード侵害時に他ノードの `NodeMemoryReport` を偽装されるリスクを抑えるため、Kubernetes v1.32+ 環境では `--set vap.enabled=true`（`ValidatingAdmissionPolicy` による SA トークン `node-name` クレーム検証）の有効化を推奨します。
2. **`density-controller`（クラスタコントローラー / HTTP・Extender）**
   - 非 root（UID `65534`）、読み取り専用ルート FS、全 Linux Capability 削除、64Mi メモリ上限、同時接続数制限、リクエストサイズ／タイムアウト上限付きで動作します。
   - 既定インストールでは `controller.applyTaints=false`（dry-run）であり、`nodes` リソースへの RBAC 権限（`get/list/patch`）は付与されません。
   - 内蔵 Web UI（`/`）は厳格な読み取り専用であり、Taint 変更や設定変更 API を持ちません。CSP・`X-Content-Type-Options: nosniff`・`Referrer-Policy: no-referrer` を付与しています。
   - ポート `8080` へのアクセスを Prometheus や制御プレーン（Scheduler Extender）のみに絞るため、`--set networkPolicy.enabled=true` の有効化を推奨します。
3. **静的ランディングページ＆シミュレーター（`site/`）**
   - 外部サーバーへデータを送信せず、すべての計算がブラウザ内で完結します。
