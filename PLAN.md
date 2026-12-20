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

## M2 — 終了時の Lease 解放を実クラスタで検証する

2026-12-20、3 ワーカーの一時 kind 環境（Kubernetes v1.35.8）で M1 を検証した。
旧版拒否と段階移行は成功したが、6 秒の Lease で切り替えの観測まで約 7.3 秒かかった。
API サーバーは解放時の `leaseDurationSeconds: 0` を拒否した。従来の E2E は
期限切れ後の交代でも成功するため、解放の成否を区別できない。

- 終了時に保持者を空にし、既存の正の期間、resourceVersion、遷移履歴を維持する。
  他の保持者の Lease には触れず、クラッシュ時の期限切れ判定も変えない。
- 受け入れ条件は、リーダー削除直前の resourceVersion からの watch で、
  新リーダー取得前に空の保持者を観測し、その後の Taint 解除・再付与が成功すること。
  経過秒数を合否には使わない。旧実装の拒否と修正後の成功を同じ条件で比較する。
- 既存の Rust 単体テストの期間期待値を実 API に合わせ、`bash scripts/check.sh`、
  Helm 起動テストと一時クラスタの HA 検証を通す。CI 設定・RBAC・公開物は変更しない。

### M2 の実測とレビュー

- 修正前は新 E2E が `Lease changed hands without an observed release` で失敗し、
  終了する Pod のログにも HTTP 422 が残った。保持者を消して有効期間を維持した後は、
  同じ 6 秒設定で 3 回連続して明示解放、交代、Taint の解除・再付与が成功した。
- 設計レビューで指摘された停止順序を確認した。メインループは同期処理を
  完了または中断してから `leader_stop_tx` を送り、Lease の解放処理を待つ。
  Node 更新には resourceVersion を使う。通信断時のリクエスト期限は別課題とする。
- Kubernetes v1.35.8 はスケジューラーのメッセージに Taint 名を含めない場合がある。
  E2E では Pod の Unschedulable と対象 Taint を確認し、圧迫を解除すると同じ Pod が
  対象ノードに配置されることまで確認する。
