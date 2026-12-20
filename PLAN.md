# Helm で HA 非対応の controller による Taint 更新を防ぐ

mem-density / t3/advance-project-astra-neon / 2026-12-20

## M1 の方針と範囲

ローカルチャートの appVersion は 0.1.0。旧バイナリは未知のオプションを
無視するため、単に `run --leader-elect --apply-taints` を渡すと全 Pod が書き込める。
一方、kind E2E はソースからビルドした専用イメージを使う。

- HA の Deployment だけ、公式イメージに含まれる /bin/sh で起動前に同じ
  controller のヘルプを確認する。取得失敗・選出フラグ欠落時は run を呼ばずに
  非ゼロ終了する。成功時は引数をそのまま渡し、exec で PID 1 を引き継ぐ。
- タグを機能の証明に使わない。カスタムイメージにはシェルと対応 CLI が必要。
  非対応イメージでは Pod が起動できないことを日英 README と values.yaml に記す。
- 公開済み OCI 版、RBAC、通常起動、Lease 処理、検証ハーネスは変更しない。
  公開・デプロイ・既存クラスタの移行は対象外。切り戻し時は単一レプリカを維持する。

## 受け入れ条件

1. `/usr/bin/python3 tests/helm/test_controller_ha.py` で描画結果の起動コマンドを実行し、
   旧版相当とヘルプ失敗時の run 呼び出し 0 件、対応版の引数一致と PID 維持を検証する。
   既定と単一書き込みは直接起動、選出なしの複数書き込みは描画失敗を維持する。
2. `bash scripts/check.sh` 終了 0、verify の CLI 正常系と異常系、Helm 拒否条件を確認する。
3. 設計・差分を Opus 5.5 に読み取り専用で依頼する。実クラスタ E2E は CI で行う。

## 設計レビューの反映

- 旧 ReplicaSet が残る一括増台は新 Pod のチェックでは防げない。移行手順は
  旧書き込み停止、1 台での選出確認、増台に分け、1 台でのテストを追加する。
- ヘルプの表記を Rust テストで固定する。Helm の拒否側テストは既存 CI と
  scripts/check.sh に未接続のため、CONTRIBUTING.md に個別実行手順を記載する。
  保護対象の CI 設定と検証スクリプトは変更しない。
- CLI 全般の未知オプション拒否は別課題とする。
