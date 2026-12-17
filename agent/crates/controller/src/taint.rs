//! 段階3 後半（ADR-0016 第二歩）：満員のノードへの Taint 付与・解除。
//!
//! Node の `spec.taints` は配列ごと置き換わるため、そのまま上書きすると他の Taint
//! （例：`node.kubernetes.io/unschedulable` など）を消してしまう。
//! 必ず最新の Node を読んで `resourceVersion` 付きの Merge Patch で更新し、
//! 他と衝突（409 Conflict）したら読み直してリトライする。

use k8s_openapi::api::core::v1::{Node, Taint};
use kube::api::{Api, ListParams, Patch, PatchParams};
use report::admit::{Plan, FULL_TAINT_KEY};
use std::collections::BTreeSet;
use std::time::Duration;

/// 満員ノードに付ける Taint の効果。新しい Pod だけ送らせず、既存 Pod は追い出さない
pub const FULL_TAINT_EFFECT: &str = "NoSchedule";

const SYNC_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CONFLICT_RETRIES: usize = 3;

/// Taint 更新の結果
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncOutcome {
    Unchanged,
    Added,
    Removed,
}

/// Node の Taint 一覧に満員 Taint（`mem-density.io/memory-full:NoSchedule`）が含まれるか
pub fn has_full_taint(taints: &[Taint]) -> bool {
    taints.iter().any(|t| t.key == FULL_TAINT_KEY && t.effect == FULL_TAINT_EFFECT)
}

/// 現在の Taint 一覧から、次の Taint 一覧を作る。変更が不要なら `None`（冪等）
pub fn next_taints(current: &[Taint], want_full: bool) -> Option<Vec<Taint>> {
    if has_full_taint(current) == want_full {
        return None;
    }
    if want_full {
        let mut next = current.to_vec();
        next.push(Taint { key: FULL_TAINT_KEY.into(), effect: FULL_TAINT_EFFECT.into(), value: None, time_added: None });
        Some(next)
    } else {
        Some(current.iter().filter(|t| !(t.key == FULL_TAINT_KEY && t.effect == FULL_TAINT_EFFECT)).cloned().collect())
    }
}

/// `resourceVersion` 付きの Merge Patch 本体を組み立てる。
/// `next` が空のときは `taints: null` にしてフィールドごと消す（RFC 7386）。
pub fn build_merge_patch(resource_version: &str, next: &[Taint]) -> serde_json::Value {
    let taints_val = if next.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::to_value(next).unwrap_or(serde_json::Value::Null)
    };
    serde_json::json!({
        "metadata": { "resourceVersion": resource_version },
        "spec": { "taints": taints_val },
    })
}

/// 報告（NodeMemoryReport）が消えたノードのうち、前回満員 Taint が付いていたノード名を返す（昇順）。
/// 報告が削除されても「memd が止まったら元に戻す」原則に従い Taint を解除するために使う。
pub fn orphaned_full_nodes(prev_full: &BTreeSet<String>, plan: &Plan) -> Vec<String> {
    let reported: BTreeSet<&str> = plan.nodes.iter().map(|d| d.node.as_str()).collect();
    prev_full.iter().filter(|n| !reported.contains(n.as_str())).cloned().collect()
}

/// 起動時の復元用：すでに満員 Taint が付いているノード名の集合を読む
pub async fn load_full_nodes(nodes: &Api<Node>) -> Result<BTreeSet<String>, String> {
    let list = tokio::time::timeout(SYNC_TIMEOUT, nodes.list(&ListParams::default()))
        .await
        .map_err(|_| format!("Node 一覧の取得が {} 秒で終わりませんでした", SYNC_TIMEOUT.as_secs()))?
        .map_err(|e| format!("Node 一覧を読めません（RBAC を確認）: {e}"))?;
    let full = list
        .items
        .into_iter()
        .filter(|n| n.spec.as_ref().and_then(|s| s.taints.as_deref()).is_some_and(has_full_taint))
        .filter_map(|n| n.metadata.name)
        .collect();
    Ok(full)
}

/// 指定ノードの満員 Taint を `want_full` と一致させる（409 Conflict は最大 3 回リトライ）
pub async fn sync_node_taint(nodes: &Api<Node>, node_name: &str, want_full: bool) -> Result<SyncOutcome, String> {
    tokio::time::timeout(SYNC_TIMEOUT, async {
        for attempt in 0..MAX_CONFLICT_RETRIES {
            let n = match nodes.get(node_name).await {
                Ok(n) => n,
                Err(kube::Error::Api(ref status)) if status.code == 404 && !want_full => return Ok(SyncOutcome::Unchanged),
                Err(e) => return Err(format!("Node {node_name} を読めません: {e}")),
            };
            let rv = n
                .metadata
                .resource_version
                .as_deref()
                .ok_or_else(|| format!("Node {node_name} に resourceVersion がありません"))?;
            let current = n.spec.as_ref().and_then(|s| s.taints.as_deref()).unwrap_or(&[]);
            let Some(next) = next_taints(current, want_full) else {
                return Ok(SyncOutcome::Unchanged);
            };
            let body = build_merge_patch(rv, &next);
            match nodes.patch(node_name, &PatchParams::default(), &Patch::Merge(&body)).await {
                Ok(_) => return Ok(if want_full { SyncOutcome::Added } else { SyncOutcome::Removed }),
                Err(kube::Error::Api(ref status)) if status.code == 409 && attempt + 1 < MAX_CONFLICT_RETRIES => continue,
                Err(e) => return Err(format!("Node {node_name} の Taint 更新に失敗: {e}")),
            }
        }
        Err(format!("Node {node_name} の Taint 更新が {MAX_CONFLICT_RETRIES} 回競合しました"))
    })
    .await
    .map_err(|_| format!("Node {node_name} の Taint 更新が {} 秒で終わりませんでした", SYNC_TIMEOUT.as_secs()))?
}

/// すべてのノードから満員 Taint を外す（`clear-taints` サブコマンド用）。
/// 1 ノードで失敗しても残りのノードを試し、解除したノード名一覧を返す（失敗があればエラーに詳細を載せる）。
pub async fn clear_all_taints(nodes: &Api<Node>) -> Result<Vec<String>, String> {
    let targets = load_full_nodes(nodes).await?;
    let mut cleared = Vec::new();
    let mut errors = Vec::new();
    for name in targets {
        match sync_node_taint(nodes, &name, false).await {
            Ok(SyncOutcome::Removed) => cleared.push(name),
            Ok(SyncOutcome::Unchanged | SyncOutcome::Added) => {}
            Err(e) => errors.push(e),
        }
    }
    if errors.is_empty() {
        Ok(cleared)
    } else {
        Err(format!("一部ノードの解除に失敗（解除済み: {cleared:?}）: {}", errors.join("; ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(key: &str, effect: &str) -> Taint {
        Taint { key: key.into(), effect: effect.into(), value: None, time_added: None }
    }

    #[test]
    fn detects_full_taint_by_key_and_effect() {
        assert!(!has_full_taint(&[]));
        assert!(!has_full_taint(&[t("node.kubernetes.io/unschedulable", "NoSchedule")]));
        assert!(!has_full_taint(&[t(FULL_TAINT_KEY, "PreferNoSchedule")]));
        assert!(has_full_taint(&[t(FULL_TAINT_KEY, FULL_TAINT_EFFECT)]));
    }

    #[test]
    fn next_taints_is_idempotent_and_preserves_other_taints() {
        let other = t("node.kubernetes.io/disk-pressure", "NoSchedule");
        // 追加（空 → 1 件）
        let added = next_taints(&[], true).unwrap();
        assert_eq!(added, vec![t(FULL_TAINT_KEY, FULL_TAINT_EFFECT)]);
        // すでに付いているなら None
        assert_eq!(next_taints(&added, true), None);

        // 他 Taint を保ったまま追加・削除できる
        let added_with_other = next_taints(std::slice::from_ref(&other), true).unwrap();
        assert_eq!(added_with_other, vec![other.clone(), t(FULL_TAINT_KEY, FULL_TAINT_EFFECT)]);
        let removed_keep_other = next_taints(&added_with_other, false).unwrap();
        assert_eq!(removed_keep_other, vec![other]);

        // 唯一の Taint を消すと空ベクタ
        let removed_empty = next_taints(&added, false).unwrap();
        assert!(removed_empty.is_empty());
        // もともと無ければ None
        assert_eq!(next_taints(&[], false), None);
    }

    #[test]
    fn merge_patch_carries_rv_and_uses_null_for_empty() {
        let p_empty = build_merge_patch("12345", &[]);
        assert_eq!(p_empty["metadata"]["resourceVersion"], "12345");
        assert!(p_empty["spec"]["taints"].is_null());

        let next = vec![t(FULL_TAINT_KEY, FULL_TAINT_EFFECT)];
        let p_full = build_merge_patch("999", &next);
        assert_eq!(p_full["metadata"]["resourceVersion"], "999");
        assert_eq!(p_full["spec"]["taints"][0]["key"], FULL_TAINT_KEY);
        assert_eq!(p_full["spec"]["taints"][0]["effect"], FULL_TAINT_EFFECT);
    }

    #[test]
    fn finds_orphaned_full_nodes_missing_from_plan() {
        use report::admit::Decision;

        let prev: BTreeSet<String> = ["gone", "stay"].iter().map(|s| s.to_string()).collect();
        let empty_plan = Plan { nodes: Vec::new(), full: Vec::new(), capped: 0, slots_open: 0 };
        assert_eq!(orphaned_full_nodes(&prev, &empty_plan), vec!["gone", "stay"]);

        let partial = Plan {
            nodes: vec![Decision { node: "stay".into(), full: true, changed: false, reason: "no-slots", slots: Some(0), footprint_bytes: None, psi_full: 0.0 }],
            full: vec!["stay".into()],
            capped: 0,
            slots_open: 0,
        };
        assert_eq!(orphaned_full_nodes(&prev, &partial), vec!["gone"]);
        assert!(orphaned_full_nodes(&BTreeSet::new(), &partial).is_empty());
    }
}
