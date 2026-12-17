//! 段階3（ADR-0015）：ノードの memd と、クラスタのコントローラーが共有するもの。
//!
//! 1. `NodeMemoryReport`：memd が「自分のノードの今」を書く入れ物（カスタムリソース、CRD）。
//!    1 ノードに 1 つ。名前はノード名と同じ。クラスタ全体で 1 つの名前空間に属さない（cluster-scoped）。
//! 2. `summarize`：報告を集めて、節約額（何台分のノードが要らなくなったか）を計算する。
//!    ファイルにも API にも触らない、純粋な計算だけなので、テストしやすい。
//!
//! 3. `admit`：あと何個 Pod が入るか（空き枠）と、満員の判定（段階3 後半、ADR-0016）。
//! 4. `score`：Scheduler Extender `Prioritize` 用のノード採点（ADR-0017）。
//!
//! 試し方（クラスタなしでできる）：`density-controller simulate レポート.json` （agent/README.md）

pub mod admit;
pub mod score;

use kube::CustomResource;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// CRD のグループ名。注釈 `mem-density.io/reclaim` と同じ名前を使う。
pub const GROUP: &str = "mem-density.io";

/// memd が書く、1 ノード分の状態。
///
/// 値は「memd がそのとき見たもの」で、命令ではない。だから `status` ではなく `spec` に置く
/// （書き手は memd だけ。Node Feature Discovery の NodeFeature と同じやり方）。
#[derive(CustomResource, Serialize, Deserialize, Clone, Debug, Default, PartialEq, JsonSchema)]
#[kube(
    group = "mem-density.io",
    version = "v1alpha1",
    kind = "NodeMemoryReport",
    plural = "nodememoryreports",
    shortname = "nmr",
    printcolumn = r#"{"name":"LentUsedBytes","type":"integer","jsonPath":".spec.swapLentUsedBytes","description":"貸した swap のうち使われている量（バイト）"}"#,
    printcolumn = r#"{"name":"PSIFull","type":"number","jsonPath":".spec.nodePsiFull"}"#,
    printcolumn = r#"{"name":"Pods","type":"integer","jsonPath":".spec.pods"}"#
)]
#[serde(rename_all = "camelCase")]
pub struct NodeMemoryReportSpec {
    /// 報告したノードの名前（リソース名と同じ）
    pub node_name: String,
    /// 報告した時刻（UNIX 秒）。古い報告は節約額に数えない
    pub observed_at: u64,
    /// memd の版
    pub memd_version: String,
    /// ノードの RAM（/proc/meminfo の MemTotal、バイト）
    pub mem_total_bytes: u64,
    /// ノードの MemAvailable（/proc/meminfo、バイト）。空き枠の計算に使う（ADR-0016）。
    /// 古い memd は送らないので、無くても読めるようにしておく（無ければ空き枠は「分からない」）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mem_available_bytes: Option<u64>,
    /// ノードの swap 全体と空き（バイト）
    pub swap_total_bytes: u64,
    pub swap_free_bytes: u64,
    /// swap 貸し出し（--lend-swap）が動いているか
    pub lend_swap: bool,
    /// 貸している合計：上限 − もとの値（LimitedSwap が決めた値）の合計（バイト）
    pub swap_lent_bytes: u64,
    /// 貸した分のうち、実際に使われている量（バイト）。
    /// コンテナごとに「swap 使用量 − もとの上限」の正の部分を足したもの。
    /// LimitedSwap だけなら RAM に置くしかなかった（か、OOM になった）メモリ ＝ 節約額の元になる量
    pub swap_lent_used_bytes: u64,
    /// ノード全体のメモリの PSI（avg10、%）
    pub node_psi_some: f64,
    pub node_psi_full: f64,
    /// memd が見ている Pod の数
    pub pods: u32,
}

/// 節約額の計算の設定。
#[derive(Clone, Debug, PartialEq)]
pub struct SavingsConfig {
    /// この秒数より古い報告は数えない（memd が止まったノードを数え続けないため）
    pub stale_after_s: u64,
    /// ノードの PSI full がこれ（%）以上なら、そのノードの節約は数えない。
    /// 性能を守れていない詰め込みは「節約」ではないため（memd の停止の閾値 5% と同じ）
    pub psi_full_limit: f64,
    /// ノード 1 台の月額（通貨は currency）。None なら「何台分」だけを出す
    pub node_price_month: Option<f64>,
    pub currency: String,
}

impl Default for SavingsConfig {
    fn default() -> Self {
        Self { stale_after_s: 120, psi_full_limit: 5.0, node_price_month: None, currency: "EUR".into() }
    }
}

/// ノードごとの判定。
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeLine {
    pub node: String,
    /// counted / stale（報告が古い） / pressured（苦しい） / no-ram（RAM が 0 の変な報告）
    pub verdict: &'static str,
    pub lent_used_bytes: u64,
    /// このノードで浮いた RAM を、このノードの RAM で割ったもの（何台分か）
    pub node_equivalents: f64,
    pub psi_full: f64,
    pub pods: u32,
    pub age_s: u64,
}

/// クラスタ全体のまとめ。
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub nodes_reporting: usize,
    pub nodes_counted: usize,
    pub pods: u32,
    pub mem_total_bytes: u64,
    pub swap_lent_bytes: u64,
    pub swap_lent_used_bytes: u64,
    /// 要らなくなったノードの台数（推定）。数えたノードの node_equivalents の合計
    pub nodes_saved: f64,
    /// 月の節約額（推定）。単価が無いときは None
    pub saving_month: Option<f64>,
    pub currency: String,
    pub nodes: Vec<NodeLine>,
}

/// 報告を集めて、節約額を計算する。`now` は UNIX 秒。
///
/// 考え方（ADR-0015）：memd が貸した swap に入っているメモリは、LimitedSwap だけなら RAM に置くしかなかった。
/// その量をノードの RAM で割れば「ノード何台分の RAM が浮いたか」になる。ただし、
/// 報告が古いノードと、苦しい（PSI full が高い）ノードは数えない（保守的に、少なめに出す）。
pub fn summarize(cfg: &SavingsConfig, reports: &[NodeMemoryReportSpec], now: u64) -> Summary {
    let mut s = Summary {
        nodes_reporting: reports.len(),
        nodes_counted: 0,
        pods: 0,
        mem_total_bytes: 0,
        swap_lent_bytes: 0,
        swap_lent_used_bytes: 0,
        nodes_saved: 0.0,
        saving_month: None,
        currency: cfg.currency.clone(),
        nodes: Vec::new(),
    };
    for r in reports {
        let age_s = now.saturating_sub(r.observed_at);
        let verdict = if age_s > cfg.stale_after_s {
            "stale"
        } else if r.mem_total_bytes == 0 {
            "no-ram"
        } else if r.node_psi_full >= cfg.psi_full_limit {
            "pressured"
        } else {
            "counted"
        };
        let eq = if verdict == "counted" { r.swap_lent_used_bytes as f64 / r.mem_total_bytes as f64 } else { 0.0 };
        if verdict == "counted" {
            s.nodes_counted += 1;
            s.nodes_saved += eq;
            s.swap_lent_used_bytes += r.swap_lent_used_bytes;
        }
        if verdict != "stale" {
            s.pods += r.pods;
            s.mem_total_bytes += r.mem_total_bytes;
            s.swap_lent_bytes += r.swap_lent_bytes;
        }
        s.nodes.push(NodeLine {
            node: r.node_name.clone(),
            verdict,
            lent_used_bytes: r.swap_lent_used_bytes,
            node_equivalents: eq,
            psi_full: r.node_psi_full,
            pods: r.pods,
            age_s,
        });
    }
    s.nodes.sort_by(|a, b| a.node.cmp(&b.node));
    s.saving_month = cfg.node_price_month.map(|p| s.nodes_saved * p);
    s
}

/// Prometheus のテキスト形式にする（ダッシュボードは、まずこれを Grafana などで読む）。
pub fn to_prometheus(s: &Summary) -> String {
    let mut o = String::new();
    let mut g = |name: &str, help: &str, v: f64| {
        o.push_str(&format!("# HELP {name} {help}\n# TYPE {name} gauge\n{name} {v}\n"));
    };
    g("memdensity_nodes_reporting", "Nodes with a NodeMemoryReport", s.nodes_reporting as f64);
    g("memdensity_nodes_counted", "Nodes counted for savings (fresh and not pressured)", s.nodes_counted as f64);
    g("memdensity_pods", "Pods seen by memd on fresh nodes", s.pods as f64);
    g("memdensity_swap_lent_bytes", "Swap limit lent above LimitedSwap", s.swap_lent_bytes as f64);
    g("memdensity_swap_lent_used_bytes", "Lent swap actually in use on counted nodes", s.swap_lent_used_bytes as f64);
    g("memdensity_nodes_saved", "Estimated nodes no longer needed", s.nodes_saved);
    if let Some(m) = s.saving_month {
        g("memdensity_saving_month", "Estimated monthly saving in the configured currency", m);
    }
    o.push_str("# HELP memdensity_node_lent_used_bytes Lent swap in use per node\n# TYPE memdensity_node_lent_used_bytes gauge\n");
    for n in &s.nodes {
        o.push_str(&format!(
            "memdensity_node_lent_used_bytes{{node=\"{}\",verdict=\"{}\"}} {}\n",
            n.node.replace('\\', "\\\\").replace('"', "\\\""),
            n.verdict,
            n.lent_used_bytes
        ));
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    use kube::CustomResourceExt;

    const GB: u64 = 1 << 30;

    fn r(name: &str, lent_used: u64, psi_full: f64, at: u64) -> NodeMemoryReportSpec {
        NodeMemoryReportSpec {
            node_name: name.into(),
            observed_at: at,
            mem_total_bytes: 4 * GB,
            swap_total_bytes: 4 * GB,
            swap_free_bytes: GB,
            lend_swap: true,
            swap_lent_bytes: lent_used + GB / 4,
            swap_lent_used_bytes: lent_used,
            node_psi_full: psi_full,
            pods: 30,
            ..Default::default()
        }
    }

    #[test]
    fn lent_used_divided_by_ram_is_node_equivalents() {
        // 4 台がそれぞれ RAM 4GB のうち 1GB 分を貸した swap で受けている → 1 台分
        let reps: Vec<_> = (0..4).map(|i| r(&format!("n{i}"), GB, 0.5, 1000)).collect();
        let cfg = SavingsConfig { node_price_month: Some(6.0), ..Default::default() };
        let s = summarize(&cfg, &reps, 1010);
        assert_eq!(s.nodes_counted, 4);
        assert!((s.nodes_saved - 1.0).abs() < 1e-9);
        assert_eq!(s.saving_month, Some(6.0));
        assert_eq!(s.swap_lent_used_bytes, 4 * GB);
    }

    #[test]
    fn stale_and_pressured_nodes_are_not_counted() {
        let reps = vec![r("old", GB, 0.0, 100), r("hot", GB, 8.0, 1000), r("ok", GB, 4.9, 1000)];
        let s = summarize(&SavingsConfig::default(), &reps, 1010);
        let v: Vec<_> = s.nodes.iter().map(|n| (n.node.as_str(), n.verdict)).collect();
        assert_eq!(v, vec![("hot", "pressured"), ("ok", "counted"), ("old", "stale")]);
        assert_eq!(s.nodes_counted, 1);
        assert!((s.nodes_saved - 0.25).abs() < 1e-9);
        // 単価が無いときは、金額は出さない
        assert_eq!(s.saving_month, None);
        // 古い報告の Pod は数えない。苦しいノードの Pod は数える（そこに居るのは確かなので）
        assert_eq!(s.pods, 60);
    }

    #[test]
    fn zero_ram_report_does_not_divide_by_zero() {
        let mut x = r("broken", GB, 0.0, 1000);
        x.mem_total_bytes = 0;
        let s = summarize(&SavingsConfig::default(), &[x], 1000);
        assert_eq!(s.nodes[0].verdict, "no-ram");
        assert_eq!(s.nodes_saved, 0.0);
    }

    #[test]
    fn report_from_the_future_is_fresh() {
        // ノードの時計が少し進んでいても、古い扱いにしない
        let s = summarize(&SavingsConfig::default(), &[r("n", GB, 0.0, 2000)], 1000);
        assert_eq!(s.nodes[0].verdict, "counted");
    }

    #[test]
    fn prometheus_has_totals_and_per_node_lines() {
        let s = summarize(&SavingsConfig { node_price_month: Some(6.0), ..Default::default() }, &[r("n\"1", GB, 0.0, 1000)], 1000);
        let p = to_prometheus(&s);
        assert!(p.contains("memdensity_nodes_saved 0.25\n"));
        assert!(p.contains("memdensity_saving_month 1.5\n"));
        assert!(p.contains(r#"memdensity_node_lent_used_bytes{node="n\"1",verdict="counted"} 1073741824"#));
    }

    #[test]
    fn crd_is_cluster_scoped_and_spec_uses_camel_case() {
        let crd = NodeMemoryReport::crd();
        assert_eq!(crd.spec.group, GROUP);
        assert_eq!(crd.spec.scope, "Cluster");
        let v = serde_json::to_value(NodeMemoryReport::new("n1", r("n1", 1, 0.0, 1))).unwrap();
        assert_eq!(v["apiVersion"], "mem-density.io/v1alpha1");
        assert_eq!(v["spec"]["swapLentUsedBytes"], 1);
    }
}
