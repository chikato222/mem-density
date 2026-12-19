//! density-controller 組み込み Web ダッシュボード UI と `/api/state` 状態シリアライズ。

use report::admit::Plan;
use report::score::{score_nodes, HostPriority, ScoreConfig};
use report::Summary;

const DASHBOARD_TEMPLATE: &str = include_str!("../assets/dashboard.html");
const MARKER_PLAIN: &str = "__PLAIN_FALLBACK__";
const MARKER_JSON: &str = "__INITIAL_STATE_JSON__";

/// Web ダッシュボードと `/api/state` に返すコントローラー全体のスナップショット。
pub struct DashboardState {
    pub summary: Summary,
    pub plan: Plan,
    pub scores: Vec<HostPriority>,
    pub apply_taints: bool,
    pub leader_elect: bool,
    pub is_leader: bool,
    pub taint_sync_errors: usize,
    pub extender_requests: u64,
    pub extender_errors: u64,
    pub score_full_slots: u64,
}

/// 現在の `Summary` / `Plan` / Extender 設定から `DashboardState` を構築する。
pub fn build_state(
    summary: Summary,
    plan: Plan,
    score_cfg: &ScoreConfig,
    apply_taints: bool,
    taint_sync_errors: usize,
    extender_requests: u64,
    extender_errors: u64,
) -> DashboardState {
    build_state_with_leader(summary, plan, score_cfg, apply_taints, false, true, taint_sync_errors, extender_requests, extender_errors)
}

#[allow(clippy::too_many_arguments)]
pub fn build_state_with_leader(
    summary: Summary,
    plan: Plan,
    score_cfg: &ScoreConfig,
    apply_taints: bool,
    leader_elect: bool,
    is_leader: bool,
    taint_sync_errors: usize,
    extender_requests: u64,
    extender_errors: u64,
) -> DashboardState {
    let names: Vec<String> = plan.nodes.iter().map(|d| d.node.clone()).collect();
    let scores = score_nodes(score_cfg, &plan, &names);
    DashboardState {
        summary,
        plan,
        scores,
        apply_taints,
        leader_elect,
        is_leader,
        taint_sync_errors,
        extender_requests,
        extender_errors,
        score_full_slots: score_cfg.full_score_slots,
    }
}

/// `DashboardState` を `/api/state` および初期埋め込み用の JSON 文字列にする。
pub fn state_to_json(state: &DashboardState) -> String {
    serde_json::json!({
        "summary": &state.summary,
        "plan": &state.plan,
        "scores": &state.scores,
        "controller": {
            "applyTaints": state.apply_taints,
            "leaderElect": state.leader_elect,
            "isLeader": state.is_leader,
            "taintSyncErrors": state.taint_sync_errors,
            "extenderRequests": state.extender_requests,
            "extenderErrors": state.extender_errors,
            "scoreFullSlots": state.score_full_slots,
        }
    })
    .to_string()
}

/// HTML テキスト／属性向けの 5 文字エスケープ。
pub fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// `<script type="application/json">` 内での `</script>` 脱出や行区切り文字を防ぐエスケープ。
pub fn escape_json_for_script(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    for ch in json.chars() {
        match ch {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            _ => out.push(ch),
        }
    }
    out
}

/// テンプレート内のプレースホルダを単一パスで置換し、置換値同士の再走査（テンプレート注入）を防ぐ。
fn render_two_markers(tmpl: &str, m1: &str, v1: &str, m2: &str, v2: &str) -> String {
    let (a, mid_and_tail) = tmpl.split_once(m1).expect("missing first template marker");
    let (mid, tail) = mid_and_tail.split_once(m2).expect("missing second template marker");
    let mut out = String::with_capacity(a.len() + v1.len() + mid.len() + v2.len() + tail.len());
    out.push_str(a);
    out.push_str(v1);
    out.push_str(mid);
    out.push_str(v2);
    out.push_str(tail);
    out
}

/// 組み込み Web ダッシュボード HTML（初期状態 JSON ＋ `<noscript>` テキスト表）を描画する。
pub fn render_dashboard(state: &DashboardState, plain_fallback: &str) -> String {
    let json_safe = escape_json_for_script(&state_to_json(state));
    let plain_safe = html_escape(plain_fallback);
    render_two_markers(DASHBOARD_TEMPLATE, MARKER_PLAIN, &plain_safe, MARKER_JSON, &json_safe)
}

#[cfg(test)]
mod tests {
    use super::*;
    use report::admit::Decision;
    use report::NodeLine;

    fn xss_state() -> DashboardState {
        let evil = "</script><img src=x onerror=alert(1)>'\"&__PLAIN_FALLBACK__";
        let summary = Summary {
            nodes_reporting: 1,
            nodes_counted: 1,
            pods: 10,
            mem_total_bytes: 4 << 30,
            swap_lent_bytes: 512 << 20,
            swap_lent_used_bytes: 256 << 20,
            nodes_saved: 0.0625,
            saving_month: Some(0.5),
            currency: "EUR".into(),
            nodes: vec![NodeLine {
                node: evil.into(),
                verdict: "counted",
                lent_used_bytes: 256 << 20,
                node_equivalents: 0.0625,
                psi_full: 0.1,
                pods: 10,
                age_s: 3,
            }],
        };
        let plan = Plan {
            nodes: vec![Decision {
                node: evil.into(),
                full: false,
                changed: false,
                reason: "open",
                slots: Some(4),
                footprint_bytes: Some(200 << 20),
                psi_full: 0.1,
            }],
            full: vec![],
            capped: 0,
            slots_open: 4,
        };
        build_state(summary, plan, &ScoreConfig::default(), false, 0, 2, 1)
    }

    #[test]
    fn html_escape_handles_all_five_chars() {
        assert_eq!(html_escape(r#"<a & b "c" 'd'>"#), "&lt;a &amp; b &quot;c&quot; &#39;d&#39;&gt;");
    }

    #[test]
    fn escape_json_for_script_blocks_script_breakout() {
        let raw = "{\"n\":\"</script><img onerror='x' &>\u{2028}\u{2029}\"}";
        let escaped = escape_json_for_script(raw);
        assert!(!escaped.contains("</script>"));
        assert!(!escaped.contains('<'));
        assert!(!escaped.contains('>'));
        assert!(!escaped.contains('&'));
        assert!(!escaped.contains('\u{2028}'));
        assert!(!escaped.contains('\u{2029}'));

        let st = xss_state();
        let html = render_dashboard(&st, "plain <fallback>");
        // `<script id="initial-state" ...>` を閉じる正当な `</script>` 以外に生の `</script>` が現れないこと
        let after_initial = html.split("<script id=\"initial-state\"").nth(1).unwrap();
        let json_slice = after_initial.split("</script>").next().unwrap();
        assert!(!json_slice.contains('<'));
        assert!(!json_slice.contains("<img"));
        assert!(json_slice.contains("__PLAIN_FALLBACK__"));
    }

    #[test]
    fn render_dashboard_embeds_state_and_noscript_fallback() {
        let st = xss_state();
        let html = render_dashboard(&st, "node-a\tcounted <test>");
        assert!(html.contains("<!DOCTYPE html>"));
        assert!(html.contains("<noscript>"));
        assert!(html.contains("node-a\tcounted &lt;test&gt;"));
        let v: serde_json::Value = serde_json::from_str(&state_to_json(&st)).unwrap();
        assert_eq!(v["controller"]["applyTaints"], false);
        assert_eq!(v["controller"]["extenderRequests"], 2);
        assert_eq!(v["controller"]["extenderErrors"], 1);
        assert_eq!(v["scores"][0]["score"], 4);
    }
}
