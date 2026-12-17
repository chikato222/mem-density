//! 段階3 後半（ADR-0017）：スケジューラ Extender（`Prioritize`）向けのノード採点。
//!
//! Taint（ADR-0016）は「満員のノードに送らない」制御（0 か 1）だけで、空きのあるノード同士から
//! 「どこがいちばん余裕があるか」を選べない。そこで Kubernetes の Scheduler Extender の
//! `Prioritize`（`POST /extender/prioritize`）として `0..=10` の整数スコアを返す。
//!
//! スコア値域は `k8s.io/kube-scheduler/extender/v1` の `MinExtenderPriority = 0` ..
//! `MaxExtenderPriority = 10` に準拠する（100 ではない）。ファイルや API に触れない純粋な計算のみ。

use crate::admit::{Decision, Plan};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Kubernetes Scheduler Extender 仕様の最小スコア（`MinExtenderPriority`）。
pub const MIN_EXTENDER_SCORE: i64 = 0;

/// Kubernetes Scheduler Extender 仕様の最大スコア（`MaxExtenderPriority`）。
pub const MAX_EXTENDER_SCORE: i64 = 10;

/// 状態不明（報告なし・`stale`・`unknown`）のノードに返す中立スコア（フェイルオープン）。
pub const NEUTRAL_EXTENDER_SCORE: i64 = 5;

/// `kube-scheduler` が `prioritizeVerb` に POST する JSON（`ExtenderArgs`）の必要部分。
///
/// 公式の Go 構造体は PascalCase（`Pod`, `Nodes`, `NodeNames`）で出力するが、
/// 手動テスト等で camelCase（`pod`, `nodes`, `nodeNames`）を送る場合も `alias` で受け付ける。
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct ExtenderArgs {
    #[serde(default, alias = "pod")]
    pub pod: Option<serde_json::Value>,
    #[serde(default, alias = "nodes")]
    pub nodes: Option<ExtenderNodeList>,
    #[serde(default, alias = "nodeNames")]
    pub node_names: Option<Vec<String>>,
}

/// `ExtenderArgs.Nodes`（`nodeCacheCapable: false` 時に送られる候補ノード一覧）。
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct ExtenderNodeList {
    #[serde(default)]
    pub items: Vec<ExtenderNodeItem>,
}

/// `ExtenderNodeList.items` の要素（必要なのは `metadata.name` のみ）。
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct ExtenderNodeItem {
    #[serde(default)]
    pub metadata: ExtenderNodeMeta,
}

/// ノードメタデータ（名前）。
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct ExtenderNodeMeta {
    #[serde(default)]
    pub name: String,
}

impl ExtenderArgs {
    /// 候補ノード名の配列を取り出す。`NodeNames`（軽量モード）があればそれを優先し、
    /// 無ければ `Nodes.items[*].metadata.name` を使う。
    pub fn candidate_nodes(&self) -> Vec<String> {
        if let Some(names) = &self.node_names {
            return names.iter().filter(|n| !n.is_empty()).cloned().collect();
        }
        if let Some(nodes) = &self.nodes {
            return nodes
                .items
                .iter()
                .map(|i| &i.metadata.name)
                .filter(|n| !n.is_empty())
                .cloned()
                .collect();
        }
        Vec::new()
    }
}

/// `kube-scheduler` へ返す `HostPriorityList` の各要素（JSON キーは小文字）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostPriority {
    pub host: String,
    pub score: i64,
}

/// スコアリング計算の設定。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScoreConfig {
    /// 満点（10）を割り当てる空き枠数の基準。
    /// クラスタ内の最大 `slots` がこれより小さいときでも、残り 1 枠のノードが 10 点にならないようにする。
    pub full_score_slots: u64,
    /// `stale` / `unknown` / 報告未到着ノードに返す中立スコア（0〜10）。
    pub neutral_score: i64,
}

impl Default for ScoreConfig {
    fn default() -> Self {
        Self { full_score_slots: 10, neutral_score: NEUTRAL_EXTENDER_SCORE }
    }
}

/// 候補ノードそれぞれに `0..=10` のスコアを付ける（候補順を保持する）。
pub fn score_nodes(cfg: &ScoreConfig, plan: &Plan, candidates: &[String]) -> Vec<HostPriority> {
    let by_node: HashMap<&str, &Decision> = plan.nodes.iter().map(|d| (d.node.as_str(), d)).collect();
    let max_open_slots = candidates
        .iter()
        .filter_map(|h| by_node.get(h.as_str()).copied())
        .filter(|d| !d.full && d.reason == "open")
        .filter_map(|d| d.slots)
        .max()
        .unwrap_or(0);
    let denom = max_open_slots.max(cfg.full_score_slots.max(1));
    let neutral = cfg.neutral_score.clamp(MIN_EXTENDER_SCORE, MAX_EXTENDER_SCORE);

    candidates
        .iter()
        .map(|host| HostPriority {
            host: host.clone(),
            score: score_decision(by_node.get(host.as_str()).copied(), denom, neutral),
        })
        .collect()
}

/// `ExtenderArgs` を受けて `HostPriorityList` を返すエントリポイント。
pub fn prioritize(cfg: &ScoreConfig, plan: &Plan, args: &ExtenderArgs) -> Vec<HostPriority> {
    score_nodes(cfg, plan, &args.candidate_nodes())
}

fn score_decision(decision: Option<&Decision>, denom: u64, neutral: i64) -> i64 {
    let Some(d) = decision else {
        return neutral;
    };
    if matches!(d.reason, "stale" | "unknown") {
        return neutral;
    }
    // `capped` は空き枠不足でも上限で Taint を見送ったノードなので、スコア 0 で新規配置を避ける
    if d.full || matches!(d.reason, "pressure" | "capped") {
        return MIN_EXTENDER_SCORE;
    }
    match d.slots {
        None => neutral,
        Some(0) => MIN_EXTENDER_SCORE,
        Some(s) => {
            let scaled = (s as f64 / denom as f64) * MAX_EXTENDER_SCORE as f64;
            scaled.round().clamp(1.0, MAX_EXTENDER_SCORE as f64) as i64
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dec(node: &str, full: bool, reason: &'static str, slots: Option<u64>) -> Decision {
        Decision { node: node.into(), full, changed: false, reason, slots, footprint_bytes: None, psi_full: 0.0 }
    }

    fn plan_of(nodes: Vec<Decision>) -> Plan {
        Plan { nodes, full: Vec::new(), capped: 0, slots_open: 0 }
    }

    #[test]
    fn parses_pascal_case_and_camel_case_extender_args() {
        let pascal = r#"{"Pod":{"metadata":{"name":"p1"}},"NodeNames":["node-a","node-b"]}"#;
        let a: ExtenderArgs = serde_json::from_str(pascal).unwrap();
        assert_eq!(a.candidate_nodes(), vec!["node-a", "node-b"]);

        let camel = r#"{"pod":{},"nodes":{"items":[{"metadata":{"name":"node-c"}},{"metadata":{"name":""}}]}}"#;
        let b: ExtenderArgs = serde_json::from_str(camel).unwrap();
        assert_eq!(b.candidate_nodes(), vec!["node-c"]);

        let both_prefer_names = r#"{"NodeNames":["fast"],"Nodes":{"items":[{"metadata":{"name":"slow"}}]}}"#;
        let c: ExtenderArgs = serde_json::from_str(both_prefer_names).unwrap();
        assert_eq!(c.candidate_nodes(), vec!["fast"]);
    }

    #[test]
    fn serializes_lowercase_host_priority_within_zero_to_ten() {
        let out = vec![HostPriority { host: "n1".into(), score: 8 }, HostPriority { host: "n2".into(), score: 0 }];
        let json = serde_json::to_string(&out).unwrap();
        assert_eq!(json, r#"[{"host":"n1","score":8},{"host":"n2","score":0}]"#);
    }

    #[test]
    fn full_pressure_holding_capped_score_zero_and_unknown_stale_score_neutral() {
        let p = plan_of(vec![
            dec("full-slots", true, "no-slots", Some(0)),
            dec("hot-psi", true, "pressure", Some(4)),
            dec("holding", true, "holding", Some(1)),
            dec("capped", false, "capped", Some(0)),
            dec("stale", false, "stale", Some(10)),
            dec("unknown", false, "unknown", None),
        ]);
        let args = ExtenderArgs {
            node_names: Some(vec![
                "full-slots".into(),
                "hot-psi".into(),
                "holding".into(),
                "capped".into(),
                "stale".into(),
                "unknown".into(),
                "missing".into(),
            ]),
            ..Default::default()
        };
        let got = prioritize(&ScoreConfig::default(), &p, &args);
        let pairs: Vec<_> = got.iter().map(|h| (h.host.as_str(), h.score)).collect();
        assert_eq!(
            pairs,
            vec![
                ("full-slots", 0),
                ("hot-psi", 0),
                ("holding", 0),
                ("capped", 0),
                ("stale", 5),
                ("unknown", 5),
                ("missing", 5),
            ]
        );
    }

    #[test]
    fn small_cluster_scales_against_full_score_slots_floor() {
        // 既定 full_score_slots=10 のため、残り 1 枠と 5 枠と 10 枠で 1 / 5 / 10 に分かれる
        let p = plan_of(vec![
            dec("s1", false, "open", Some(1)),
            dec("s5", false, "open", Some(5)),
            dec("s10", false, "open", Some(10)),
        ]);
        let cands = vec!["s1".into(), "s5".into(), "s10".into()];
        let got = score_nodes(&ScoreConfig::default(), &p, &cands);
        let scores: Vec<_> = got.into_iter().map(|h| (h.host, h.score)).collect();
        assert_eq!(scores, vec![("s1".into(), 1), ("s5".into(), 5), ("s10".into(), 10)]);
    }

    #[test]
    fn large_cluster_normalizes_against_max_open_slots() {
        let p = plan_of(vec![
            dec("big", false, "open", Some(40)),
            dec("mid", false, "open", Some(20)),
            dec("low", false, "open", Some(4)),
            dec("tiny", false, "open", Some(1)),
        ]);
        let cands = vec!["big".into(), "mid".into(), "low".into(), "tiny".into()];
        let got = score_nodes(&ScoreConfig::default(), &p, &cands);
        let pairs: Vec<_> = got.iter().map(|h| (h.host.as_str(), h.score)).collect();
        // 1/40*10=0.25 でもオープンノードなので最低 1 点（満員 0 点と区別する）
        assert_eq!(pairs, vec![("big", 10), ("mid", 5), ("low", 1), ("tiny", 1)]);
    }

    #[test]
    fn empty_candidates_returns_empty() {
        let p = plan_of(vec![dec("a", false, "open", Some(5))]);
        assert!(prioritize(&ScoreConfig::default(), &p, &ExtenderArgs::default()).is_empty());
    }
}
