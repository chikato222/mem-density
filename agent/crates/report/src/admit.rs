//! 段階3 後半（ADR-0016）：スケジューラへの反映の第一歩。「このノードに、あと何個 Pod が入るか」と「満員か」。
//!
//! 考え方：
//! - Kubernetes のスケジューラは Pod の **request** の合計だけを見て置き場所を決める。
//!   実際に使っている RAM や、memd が貸した swap の残りは見ていない。
//!   段階2のベンチでは request 96Mi の Pod が実際は約 235MB 使っていたので、
//!   スケジューラから見ると「まだ入る」のに、実際は 31 個目で swap を使い切った。
//! - そこで、memd の報告から「あと何個入るか（空き枠、slots）」を数え、0 になったノードを「満員」とする。
//!   満員のノードには、あとで Taint（`mem-density.io/memory-full:NoSchedule`）を付けて、新しい Pod を送らせない。
//! - この段階では **計算と判定だけ**（dry-run）。ノードには何も書かない。
//!
//! ここも、ファイルにも API にも触らない純粋な計算だけなので、クラスタなしでテストできる。

use crate::NodeMemoryReportSpec;
use serde::Serialize;
use std::collections::BTreeSet;

/// 満員のノードに付ける Taint のキー（実際に付けるのは VM で確かめてから。ADR-0016）
pub const FULL_TAINT_KEY: &str = "mem-density.io/memory-full";

const MB: u64 = 1 << 20;

/// 満員の判定の設定。
#[derive(Clone, Debug, PartialEq)]
pub struct AdmitConfig {
    /// この秒数より古い報告のノードは「分からない」とし、満員にしない（memd が止まったら、ふつうの Kubernetes に戻す）
    pub stale_after_s: u64,
    /// RAM 全体のうち、カーネルが安定維持のために残す割合（%）。
    /// 実測（2026-12-17）では MemAvailable が 0 まで使えず約 150〜200MB 残る段階で破綻するため、既定 5% を予備として引く
    pub mem_reserve_pct: f64,
    /// swap 全体のうち、この割合（%）はいつも空けておく。memd の貸し出しの予備と同じ考え方
    pub swap_reserve_pct: f64,
    /// Pod 1 個が実際に使う量（バイト）。None なら報告から推定する（ノードで使っている量 ÷ Pod 数）
    pub pod_footprint_bytes: Option<u64>,
    /// 空き枠がこれ未満になったら満員にする
    pub full_below_slots: u64,
    /// 満員のノードは、空き枠がこれ以上になるまで満員のまま（行ったり来たりしないため。ヒステリシス）
    pub open_at_slots: u64,
    /// PSI full（%）がこれ以上なら、空き枠に関係なく満員にする
    pub psi_full_enter: f64,
    /// 満員を解くのは、PSI full がこれ未満のときだけ
    pub psi_full_exit: f64,
    /// 同時に満員にしてよいノードの割合の上限（バグでクラスタ全体を止めないため）。最低 1 台は満員にできる
    pub max_full_fraction: f64,
}

impl Default for AdmitConfig {
    fn default() -> Self {
        Self {
            stale_after_s: 120,
            mem_reserve_pct: 5.0,
            swap_reserve_pct: 5.0,
            pod_footprint_bytes: None,
            full_below_slots: 1,
            open_at_slots: 2,
            psi_full_enter: 5.0,
            psi_full_exit: 2.5,
            max_full_fraction: 0.5,
        }
    }
}

/// 1 ノードの「あと何個入るか」。
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Capacity {
    /// ノードで使っている量：(RAM − MemAvailable) + (swap 全体 − swap 空き)。k3s などの分も入る
    pub used_bytes: u64,
    /// Pod 1 個あたり（設定か、使っている量 ÷ Pod 数）。システムの分も割り込むので、多め（安全側）に出る
    pub footprint_bytes: u64,
    /// まだ置ける量：MemAvailable + swap 空き −（RAM 予備 + swap 予備）
    pub headroom_bytes: u64,
    /// 空き枠：headroom ÷ footprint（切り捨て）
    pub slots: u64,
}

/// 報告から空き枠を数える。材料が足りない（古い memd で MemAvailable が無い、Pod 0 で大きさが分からない）なら None。
pub fn capacity(cfg: &AdmitConfig, r: &NodeMemoryReportSpec) -> Option<Capacity> {
    let avail = r.mem_available_bytes?;
    let used = r.mem_total_bytes.saturating_sub(avail) + r.swap_total_bytes.saturating_sub(r.swap_free_bytes);
    let footprint = match cfg.pod_footprint_bytes {
        Some(f) => f,
        None if r.pods > 0 => used / r.pods as u64,
        None => return None,
    }
    .max(MB); // 0 で割らない。1MB より小さい Pod は考えない
    let mem_reserve = (r.mem_total_bytes as f64 * cfg.mem_reserve_pct / 100.0) as u64;
    let swap_reserve = (r.swap_total_bytes as f64 * cfg.swap_reserve_pct / 100.0) as u64;
    let reserve = mem_reserve.saturating_add(swap_reserve);
    let headroom = (avail + r.swap_free_bytes).saturating_sub(reserve);
    Some(Capacity { used_bytes: used, footprint_bytes: footprint, headroom_bytes: headroom, slots: headroom / footprint })
}

/// 1 ノードの判定。
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Decision {
    pub node: String,
    /// 満員にするか（＝ Taint を付けるべきか）
    pub full: bool,
    /// 前の判定から変わったか（変わったときだけ、ノードに書く・ログに出す）
    pub changed: bool,
    /// 理由：
    /// open（空きあり） / no-slots（空き枠なし） / pressure（PSI full が高い） / holding（満員を解く条件をまだ満たさない） /
    /// stale（報告が古い） / unknown（材料不足） / capped（上限のため満員にしなかった）
    pub reason: &'static str,
    pub slots: Option<u64>,
    pub footprint_bytes: Option<u64>,
    pub psi_full: f64,
}

/// クラスタ全体の判定。
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub nodes: Vec<Decision>,
    /// 満員にするノード（Taint を付けるべきノード）の名前
    pub full: Vec<String>,
    /// 満員にしたかったが、上限（max_full_fraction）のため見送ったノードの数。
    /// 0 でなければ「クラスタ全体が足りない。ノードを足す合図」
    pub capped: usize,
    /// 満員でないノードの空き枠の合計（クラスタに、あと何個入るか）
    pub slots_open: u64,
}

/// 報告と、前回満員だったノードの集合から、今回の判定を作る。`now` は UNIX 秒。
pub fn plan(cfg: &AdmitConfig, reports: &[NodeMemoryReportSpec], prev_full: &BTreeSet<String>, now: u64) -> Plan {
    let mut nodes: Vec<Decision> = reports
        .iter()
        .map(|r| {
            let was = prev_full.contains(&r.node_name);
            let stale = now.saturating_sub(r.observed_at) > cfg.stale_after_s;
            let cap = if stale { None } else { capacity(cfg, r) };
            let psi = r.node_psi_full;
            // PSI は古い memd でも送っているので、空き枠が分からなくても「苦しい」は判定する
            let (full, reason) = if stale {
                (false, "stale")
            } else if psi >= cfg.psi_full_enter {
                (true, "pressure")
            } else {
                match &cap {
                    Some(c) if c.slots < cfg.full_below_slots => (true, "no-slots"),
                    Some(c) if was && (c.slots < cfg.open_at_slots || psi >= cfg.psi_full_exit) => (true, "holding"),
                    None if was && psi >= cfg.psi_full_exit => (true, "holding"),
                    Some(_) => (false, "open"),
                    None => (false, "unknown"),
                }
            };
            Decision {
                node: r.node_name.clone(),
                full,
                changed: false,
                reason,
                slots: cap.as_ref().map(|c| c.slots),
                footprint_bytes: cap.as_ref().map(|c| c.footprint_bytes),
                psi_full: r.node_psi_full,
            }
        })
        .collect();

    // 上限：満員にしてよいのは全体の max_full_fraction まで（最低 1 台）。
    // 苦しい（PSI）ノード → 前から満員のノード → 空き枠が少ないノード の順に優先して満員にする。
    let limit = ((reports.len() as f64 * cfg.max_full_fraction).floor() as usize).max(1);
    let mut want: Vec<usize> = (0..nodes.len()).filter(|&i| nodes[i].full).collect();
    want.sort_by_key(|&i| {
        let d = &nodes[i];
        (d.reason != "pressure", !prev_full.contains(&d.node), d.slots.unwrap_or(0), d.node.clone())
    });
    let mut capped = 0;
    for &i in want.iter().skip(limit) {
        nodes[i].full = false;
        nodes[i].reason = "capped";
        capped += 1;
    }

    for d in &mut nodes {
        d.changed = d.full != prev_full.contains(&d.node);
    }
    nodes.sort_by(|a, b| a.node.cmp(&b.node));
    let full = nodes.iter().filter(|d| d.full).map(|d| d.node.clone()).collect();
    let slots_open = nodes.iter().filter(|d| !d.full).filter_map(|d| d.slots).sum();
    Plan { nodes, full, capped, slots_open }
}

/// Prometheus のテキスト形式（`/metrics` の後ろに足す）。
pub fn plan_to_prometheus(p: &Plan) -> String {
    let mut o = String::new();
    o.push_str(&format!("# HELP memdensity_nodes_full Nodes judged full (would get the {FULL_TAINT_KEY} taint)\n# TYPE memdensity_nodes_full gauge\nmemdensity_nodes_full {}\n", p.full.len()));
    o.push_str(&format!("# HELP memdensity_nodes_full_capped Nodes that should be full but were left open by max_full_fraction\n# TYPE memdensity_nodes_full_capped gauge\nmemdensity_nodes_full_capped {}\n", p.capped));
    o.push_str(&format!("# HELP memdensity_slots_open Estimated more pods the open nodes can take\n# TYPE memdensity_slots_open gauge\nmemdensity_slots_open {}\n", p.slots_open));
    o.push_str("# HELP memdensity_node_slots Estimated more pods this node can take\n# TYPE memdensity_node_slots gauge\n");
    for d in &p.nodes {
        if let Some(s) = d.slots {
            o.push_str(&format!(
                "memdensity_node_slots{{node=\"{}\",full=\"{}\"}} {}\n",
                d.node.replace('\\', "\\\\").replace('"', "\\\""),
                d.full,
                s
            ));
        }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 段階2の均一ベンチを、数字の模型にしたもの（ADR-0016「数字で確かめる」）。
    /// RAM 3.8GB（MemTotal）・swap 4GB、システム（k3s など）約 500MB、sandbox 1 個 約 235MB。
    /// 先に RAM を使い、RAM の残りが 150MB（カーネルが空けておく分の目安）になったら、あふれた分が swap に出る。
    fn bench_node(pods: u64) -> NodeMemoryReportSpec {
        let ram = 3800 * MB;
        let swap = 4096 * MB;
        let used = 500 * MB + pods * 235 * MB;
        let swapped = used.saturating_sub(ram - 150 * MB).min(swap);
        let avail = (ram + swapped).saturating_sub(used);
        NodeMemoryReportSpec {
            node_name: format!("bench-{pods}"),
            observed_at: 1000,
            mem_total_bytes: ram,
            mem_available_bytes: Some(avail),
            swap_total_bytes: swap,
            swap_free_bytes: swap - swapped,
            lend_swap: true,
            pods: pods as u32,
            ..Default::default()
        }
    }

    fn set(v: &[&str]) -> BTreeSet<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    /// 旧模型（bench_node が RAM 残り 150MB をすでに差し引いた前提）を使う既存テスト用の設定
    fn model_cfg() -> AdmitConfig {
        AdmitConfig { mem_reserve_pct: 0.0, ..Default::default() }
    }

    #[test]
    fn bench_model_stops_at_thirty_pods() {
        // 実測では 30 Pod まで合格、31 Pod で swap を使い切った。模型でも 30 Pod で空き枠 0（＝31 個目を送らない）になる
        let cfg = model_cfg();
        let slots: Vec<u64> = (26..=31).map(|n| capacity(&cfg, &bench_node(n)).unwrap().slots).collect();
        assert_eq!(slots, vec![4, 3, 2, 1, 0, 0]);
        // Pod 1 個あたりは 235MB ＋ システムの割り込み分なので、多め（約 252MB）に出る
        let f = capacity(&cfg, &bench_node(30)).unwrap().footprint_bytes;
        assert!((250 * MB..255 * MB).contains(&f), "{}", f / MB);
    }

    #[test]
    fn full_when_no_slots_or_pressure() {
        let mut hot = bench_node(20);
        hot.node_name = "hot".into();
        hot.node_psi_full = 6.0;
        let reps = vec![bench_node(26), bench_node(30), hot];
        let p = plan(&AdmitConfig { max_full_fraction: 1.0, ..model_cfg() }, &reps, &BTreeSet::new(), 1000);
        let v: Vec<_> = p.nodes.iter().map(|d| (d.node.as_str(), d.full, d.reason)).collect();
        assert_eq!(v, vec![("bench-26", false, "open"), ("bench-30", true, "no-slots"), ("hot", true, "pressure")]);
        assert_eq!(p.full, vec!["bench-30", "hot"]);
        assert!(p.nodes.iter().filter(|d| d.full).all(|d| d.changed));
        assert_eq!(p.slots_open, 4);
    }

    #[test]
    fn hysteresis_holds_full_until_two_slots() {
        let cfg = model_cfg();
        // 29 Pod は空き枠 1。前に満員なら満員のまま（holding）、前に空いていたら空きのまま
        let p = plan(&cfg, &[bench_node(29)], &set(&["bench-29"]), 1000);
        assert_eq!((p.nodes[0].full, p.nodes[0].reason, p.nodes[0].changed), (true, "holding", false));
        let p = plan(&cfg, &[bench_node(29)], &BTreeSet::new(), 1000);
        assert_eq!((p.nodes[0].full, p.nodes[0].reason), (false, "open"));
        // 28 Pod（空き枠 2）まで減れば解く
        let p = plan(&cfg, &[bench_node(28)], &set(&["bench-28"]), 1000);
        assert_eq!((p.nodes[0].full, p.nodes[0].reason, p.nodes[0].changed), (false, "open", true));
        // 空き枠があっても、PSI full が 2.5% 以上なら解かない
        let mut n = bench_node(28);
        n.node_psi_full = 3.0;
        assert_eq!(plan(&cfg, &[n], &set(&["bench-28"]), 1000).nodes[0].reason, "holding");
    }

    #[test]
    fn stale_or_unknown_nodes_are_released() {
        // memd が止まったら、ふつうの Kubernetes に戻す（満員を解く）
        let cfg = model_cfg();
        let p = plan(&cfg, &[bench_node(31)], &set(&["bench-31"]), 1000 + 121);
        assert_eq!((p.nodes[0].full, p.nodes[0].reason, p.nodes[0].changed), (false, "stale", true));
        // 古い memd（MemAvailable を送らない）と、Pod 0 個（大きさが分からない）は判定しない
        let mut old = bench_node(31);
        old.mem_available_bytes = None;
        let mut empty = bench_node(0);
        empty.node_name = "empty".into();
        let p = plan(&cfg, &[old.clone(), empty], &BTreeSet::new(), 1000);
        assert!(p.nodes.iter().all(|d| !d.full && d.reason == "unknown"));
        // 空き枠が分からなくても、PSI full が高ければ満員にする（PSI は古い memd も送っている）
        old.node_psi_full = 7.5;
        assert_eq!(plan(&cfg, &[old], &BTreeSet::new(), 1000).nodes[0].reason, "pressure");
        // ただし大きさを設定で与えれば、Pod 0 個でも数えられる
        let c = capacity(&AdmitConfig { pod_footprint_bytes: Some(256 * MB), ..model_cfg() }, &bench_node(0)).unwrap();
        // (RAM の空き 3300MB ＋ swap の空き 4096MB − 予備 205MB) ÷ 256MB = 28.09 → 28
        assert_eq!(c.slots, 28);
    }

    #[test]
    fn cap_keeps_at_least_half_the_cluster_open() {
        // 4 台とも空き枠 0 でも、既定（半分まで）なら満員にするのは 2 台。苦しいノードと、前から満員のノードを優先する
        let mut reps: Vec<_> = (0..4)
            .map(|i| {
                let mut n = bench_node(31);
                n.node_name = format!("n{i}");
                n
            })
            .collect();
        reps[3].node_psi_full = 9.0;
        let p = plan(&model_cfg(), &reps, &set(&["n2"]), 1000);
        assert_eq!(p.full, vec!["n2", "n3"]);
        assert_eq!(p.capped, 2);
        assert_eq!(p.nodes[0].reason, "capped");
        // 1 台だけのクラスタ（VM）でも、1 台は満員にできる
        assert_eq!(plan(&model_cfg(), &[bench_node(31)], &BTreeSet::new(), 1000).full, vec!["bench-31"]);
    }

    #[test]
    fn prometheus_lines() {
        let p = plan(&model_cfg(), &[bench_node(26), bench_node(30)], &BTreeSet::new(), 1000);
        let s = plan_to_prometheus(&p);
        assert!(s.contains("memdensity_nodes_full 1\n"));
        assert!(s.contains("memdensity_slots_open 4\n"));
        assert!(s.contains(r#"memdensity_node_slots{node="bench-30",full="true"} 0"#));
    }

    #[test]
    fn real_vm_sweep_stops_at_thirty_pods() {
        // 2026-12-17 の VM（memlab CX23）実測スナップショット（N=26〜30、システム Pod 7 個含む）
        let real = |name: &str, pods: u32, avail: u64, sw_free: u64, psi_full: f64| NodeMemoryReportSpec {
            node_name: name.into(),
            observed_at: 1797467400,
            mem_total_bytes: 4005416960,
            mem_available_bytes: Some(avail),
            swap_total_bytes: 4294963200,
            swap_free_bytes: sw_free,
            lend_swap: true,
            node_psi_full: psi_full,
            pods,
            ..Default::default()
        };
        let samples = [
            real("n26", 33, 500838400, 846225408, 0.0),
            real("n27", 34, 415850496, 659431424, 0.0),
            real("n28", 35, 452354048, 507535360, 0.0),
            real("n29", 36, 333795328, 456892416, 0.76),
            real("n30", 37, 216436736, 366743552, 1.03),
        ];
        let cfg = AdmitConfig::default();
        let slots: Vec<u64> = samples.iter().map(|r| capacity(&cfg, r).unwrap().slots).collect();
        assert_eq!(slots, vec![4, 3, 2, 1, 0]);

        // N=30 は no-slots で満員、N=29 は前回満員なら holding、N=28 は open で解除
        let p30 = plan(&cfg, &[samples[4].clone()], &BTreeSet::new(), 1797467400);
        assert_eq!((p30.nodes[0].full, p30.nodes[0].reason), (true, "no-slots"));
        let p29 = plan(&cfg, &[samples[3].clone()], &set(&["n29"]), 1797467400);
        assert_eq!((p29.nodes[0].full, p29.nodes[0].reason), (true, "holding"));
        let p28 = plan(&cfg, &[samples[2].clone()], &set(&["n28"]), 1797467400);
        assert_eq!((p28.nodes[0].full, p28.nodes[0].reason), (false, "open"));
    }

    #[test]
    fn mem_reserve_protects_noswap_node() {
        let r = NodeMemoryReportSpec {
            node_name: "noswap".into(),
            observed_at: 1000,
            mem_total_bytes: 4000 * MB,
            mem_available_bytes: Some(400 * MB),
            swap_total_bytes: 0,
            swap_free_bytes: 0,
            pods: 16,
            ..Default::default()
        };
        // 既定 mem_reserve_pct=5% → 予備 200MB → headroom 200MB、footprint = 3600/16 = 225MB → slots = 0
        let c = capacity(&AdmitConfig::default(), &r).unwrap();
        assert_eq!((c.headroom_bytes, c.slots), (200 * MB, 0));
    }
}
