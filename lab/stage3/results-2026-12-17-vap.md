# 段階3 実測結果：`ValidatingAdmissionPolicy` による自ノード限定書き込み（2026-12-17）

- 対象マニフェスト：[deploy/vap-nmr-self-node.yaml](../../deploy/vap-nmr-self-node.yaml)
- 環境：Hetzner CX23 `memlab`（k3s `v1.37.3+k3s1`、`admissionregistration.k8s.io/v1` 有効）
- 対象ポリシー：`ValidatingAdmissionPolicy/memd-nmr-self-node-only`・`ValidatingAdmissionPolicyBinding/memd-nmr-self-node-only`（`validationActions: ["Deny"]`、`failurePolicy: Fail`）

---

## 1. 事前確認：Pod ServiceAccount トークンのノードクレーム

`memd` Pod 内の `/var/run/secrets/kubernetes.io/serviceaccount/token` のクレームに、Kubernetes 標準のノード情報が含まれることを確認した：

```json
{
  "kubernetes.io": {
    "namespace": "mem-density",
    "node": { "name": "memlab" },
    "pod": { "name": "memd-nhh2h" },
    "serviceaccount": { "name": "memd" }
  },
  "sub": "system:serviceaccount:mem-density:memd"
}
```

---

## 2. 検証結果

| テスト項目 | リクエスト内容 | 結果 | API 応答 / 挙動 |
|---|---|---|---|
| **正常系（`memd` 実動作）** | 自ノード `memlab` の `NodeMemoryReport` を 30 秒ごとに server-side apply | **合格** | `observedAt` が `1797475343` → `1797475378` へ更新。`memd` ログ `reported: true`、エラー 0 |
| **異常系 A（他ノード CREATE 偽装）** | `memd` SA トークンで `metadata.name="fake-other-node"`, `spec.nodeName="fake-other-node"` を POST | **拒否（期待どおり）** | HTTP `422`（`... is forbidden: ValidatingAdmissionPolicy 'memd-nmr-self-node-only' ... denied request: memd は自ノード名と一致する NodeMemoryReport のみ更新できます (token node=memlab, metadata.name=fake-other-node, spec.nodeName=fake-other-node)`） |
| **異常系 B（`spec.nodeName` 偽装 PATCH）** | `metadata.name="memlab"` のまま `spec.nodeName="fake-other-node"` を server-side apply PATCH | **拒否（期待どおり）** | HTTP `422`（同 VAP により拒否：`token node=memlab, metadata.name=memlab, spec.nodeName=fake-other-node`） |
| **事後一覧確認** | `kubectl get nmr -o wide` | **合格** | `memlab` のみ存在（`spec.nodeName=memlab`） |

---

## 3. まとめ

- RBAC では実現できない「どのノードの `memd` Pod も、自分のノード名に一致する `NodeMemoryReport`（`metadata.name` と `spec.nodeName` の両方）しか作成・更新できない」制限を、追加の Webhook サーバーなしで Kubernetes 標準の `ValidatingAdmissionPolicy` のみで強制できた。
- `matchConditions` で `system:serviceaccount:mem-density:memd` に限定しているため、管理者による削除・手動操作には干渉しない。
