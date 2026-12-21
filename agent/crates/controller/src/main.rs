//! density-controller — クラスタ全体の memd の報告を集めて、節約額を出す（段階3 MVP、ADR-0015）。
//!
//! 使い方:
//!   density-controller crd                       CRD（NodeMemoryReport）を JSON で出す（kubectl apply -f - に渡す）
//!   density-controller simulate FILE [--node-price-month 6] [--currency EUR] [--now 秒] [--full NODE,NODE] [--html]
//!                                                報告の JSON から節約額と空き枠・満員の判定を計算して表示（クラスタなしで試せる）
//!   density-controller run [--listen 0.0.0.0:8080] [--interval 30] [--stale-after 120]
//!                          [--psi-full-limit 5] [--node-price-month 6] [--currency EUR]
//!                                                報告を見張り、interval ごとにまとめを JSON の1行で出す。
//!                                                HTTP で / （ダッシュボード）、/api/state、/summary、/admit、/metrics、/healthz、POST /extender/prioritize を返す。
//!
//! 満員の判定（ADR-0016）・採点（ADR-0017）の設定：
//!   [--mem-reserve-pct 5] [--swap-reserve-pct 5] [--pod-footprint-mb N] [--max-full-fraction 0.5] [--score-full-slots 10]
//!
//! 既定では読むだけで、ノードにも Pod にも何も書かない（dry-run、ADR-0015）。
//! `--apply-taints` を付けたときだけ、満員ノードに `mem-density.io/memory-full:NoSchedule` を付け外しする（ADR-0016 第二歩）。
//! `clear-taints` で、すべてのノードからこの Taint を外せる。

mod http;
mod leader;
#[cfg(test)]
mod leader_acceptance;
mod taint;
mod ui;

use futures::StreamExt;
use http::{serve_loop, ControllerView, HttpServer};
use k8s_openapi::api::coordination::v1::Lease;
use k8s_openapi::api::core::v1::Node;
use kube::runtime::{reflector, watcher, WatchStreamExt};
use kube::{Api, CustomResourceExt};
use leader::{run_leader_loop, LeaderConfig};
use report::admit::{plan, AdmitConfig, Plan, FULL_TAINT_KEY};
use report::score::{score_nodes, ScoreConfig};
use report::{summarize, NodeMemoryReport, NodeMemoryReportSpec, SavingsConfig, Summary};
use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use taint::{clear_all_taints, load_full_nodes, orphaned_full_nodes, sync_node_taint, SyncOutcome};

const USAGE: &str = "使い方:
  density-controller crd                     CRD を JSON で出す（kubectl apply -f - に渡す）
  density-controller simulate FILE [--node-price-month 6] [--currency EUR] [--now 秒] [--full NODE,NODE] [--html]
                                             報告の JSON から節約額と、空き枠・満員の判定を計算（クラスタなしで試せる）
                                             --full は「前回満員だったノード」（行ったり来たりしない仕組みを試す）、--html で単一 HTML を出力
  density-controller run [--listen 0.0.0.0:8080] [--interval 30] [--stale-after 120]
                         [--psi-full-limit 5] [--node-price-month 6] [--currency EUR]
                         [--apply-taints] [--leader-elect] [--lease-name NAME] [--lease-namespace NS] [--lease-duration 15] [--lease-identity ID]
                                             報告を見張り、まとめを出す。HTTP で / /api/state /summary /metrics /admit /healthz /extender/prioritize
  density-controller clear-taints            すべてのノードから満員 Taint（mem-density.io/memory-full）を外す
満員の判定・採点の設定: [--mem-reserve-pct 5] [--swap-reserve-pct 5] [--pod-footprint-mb N] [--max-full-fraction 0.5] [--score-full-slots 10]
詳しくは agent/README.md と docs/adr/0015-cluster-controller.md、0016-scheduler-feedback.md、0017-scheduler-extender-score.md";

struct Args {
    cmd: String,
    file: Option<String>,
    listen: String,
    interval: Duration,
    now: Option<u64>,
    /// simulate で「前回満員だったノード」として扱う名前
    prev_full: BTreeSet<String>,
    /// 満員ノードに実際に Taint を付け外しするか（--apply-taints、既定 false = dry-run）
    apply_taints: bool,
    /// simulate で単一ファイル Web ダッシュボード HTML を出力するか（--html）
    html: bool,
    cfg: SavingsConfig,
    admit: AdmitConfig,
    score: ScoreConfig,
    leader: LeaderConfig,
}

fn parse_args(a: &[String]) -> Result<Args, String> {
    let val = |k: &str| a.windows(2).find(|w| w[0] == k).map(|w| w[1].clone());
    let num = |k: &str| -> Result<Option<f64>, String> {
        val(k).map(|v| v.parse::<f64>().map_err(|_| format!("{k} は数で指定してください: {v}"))).transpose()
    };
    let d = SavingsConfig::default();
    let cfg = SavingsConfig {
        stale_after_s: num("--stale-after")?.map_or(d.stale_after_s, |v| v as u64),
        psi_full_limit: num("--psi-full-limit")?.unwrap_or(d.psi_full_limit),
        node_price_month: num("--node-price-month")?,
        currency: val("--currency").unwrap_or(d.currency),
    };
    let ad = AdmitConfig::default();
    let admit = AdmitConfig {
        stale_after_s: cfg.stale_after_s,
        mem_reserve_pct: num("--mem-reserve-pct")?.unwrap_or(ad.mem_reserve_pct),
        swap_reserve_pct: num("--swap-reserve-pct")?.unwrap_or(ad.swap_reserve_pct),
        pod_footprint_bytes: num("--pod-footprint-mb")?.map(|v| (v * 1024.0 * 1024.0) as u64),
        max_full_fraction: num("--max-full-fraction")?.unwrap_or(ad.max_full_fraction),
        ..ad
    };
    let mut score = ScoreConfig::default();
    if let Some(raw) = val("--score-full-slots") {
        let slots: u64 = raw.parse().map_err(|_| format!("--score-full-slots は正の整数で指定してください: {raw}"))?;
        if slots == 0 {
            return Err("--score-full-slots は 1 以上で指定してください: 0".into());
        }
        score.full_score_slots = slots;
    }
    if !(0.0..=100.0).contains(&admit.mem_reserve_pct) {
        return Err(format!("--mem-reserve-pct は 0〜100 で指定してください: {}", admit.mem_reserve_pct));
    }
    if !(0.0..=100.0).contains(&admit.swap_reserve_pct) {
        return Err(format!("--swap-reserve-pct は 0〜100 で指定してください: {}", admit.swap_reserve_pct));
    }
    // 1 より大きいと上限が効かず、クラスタ全体を満員にできてしまう（安全装置が外れる）ので拒否する
    if !(0.0..=1.0).contains(&admit.max_full_fraction) {
        return Err(format!("--max-full-fraction は 0〜1 で指定してください: {}", admit.max_full_fraction));
    }
    let mut leader = LeaderConfig {
        enabled: a.iter().any(|x| x == "--leader-elect"),
        ..LeaderConfig::default()
    };
    if let Some(name) = val("--lease-name") {
        if name.trim().is_empty() {
            return Err("--lease-name は空にできません".into());
        }
        leader.lease_name = name;
    }
    if let Some(ns) = val("--lease-namespace") {
        if ns.trim().is_empty() {
            return Err("--lease-namespace は空にできません".into());
        }
        leader.lease_namespace = ns;
    }
    if let Some(id) = val("--lease-identity") {
        if id.trim().is_empty() {
            return Err("--lease-identity は空にできません".into());
        }
        leader.identity = id;
    }
    if let Some(raw) = val("--lease-duration") {
        let dur: i32 = raw.parse().map_err(|_| format!("--lease-duration は整数（秒）で指定してください: {raw}"))?;
        if dur < 5 {
            return Err(format!("--lease-duration は 5 秒以上で指定してください: {dur}"));
        }
        leader.lease_duration_s = dur;
    }
    Ok(Args {
        cmd: a.get(1).cloned().unwrap_or_else(|| "help".into()),
        // simulate のファイル名：コマンドの次の、-- で始まらない引数
        file: a.get(2).filter(|s| !s.starts_with("--")).cloned(),
        listen: val("--listen").unwrap_or_else(|| "0.0.0.0:8080".into()),
        interval: Duration::from_secs(num("--interval")?.map_or(30, |v| v as u64).max(1)),
        now: num("--now")?.map(|v| v as u64),
        prev_full: val("--full").map(|v| v.split(',').filter(|x| !x.is_empty()).map(String::from).collect()).unwrap_or_default(),
        apply_taints: a.iter().any(|x| x == "--apply-taints"),
        html: a.iter().any(|x| x == "--html"),
        cfg,
        admit,
        score,
        leader,
    })
}

fn now_s() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// 報告の JSON を読む。`kubectl get nmr -o json` の出力（items の中の spec）でも、spec の配列でもよい。
fn parse_reports(json: &str) -> Result<Vec<NodeMemoryReportSpec>, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("JSON を読めません: {e}"))?;
    let items: Vec<serde_json::Value> = match v {
        serde_json::Value::Object(ref o) if o.contains_key("items") => {
            o["items"].as_array().ok_or("items が配列ではありません")?.iter().map(|i| i["spec"].clone()).collect()
        }
        serde_json::Value::Array(a) => a,
        _ => return Err("items を持つ一覧か、spec の配列にしてください".into()),
    };
    items
        .into_iter()
        .enumerate()
        .map(|(i, x)| serde_json::from_value(x).map_err(|e| format!("{} 番目の報告を読めません: {e}", i + 1)))
        .collect()
}

/// まとめを人が読む表にする（simulate と / で使う）。
fn table(s: &Summary) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    let mut o = format!(
        "報告しているノード {}（数えた {}）、Pod {}、貸した swap {:.0} MB、うち使用中 {:.0} MB\n",
        s.nodes_reporting,
        s.nodes_counted,
        s.pods,
        s.swap_lent_bytes as f64 / MB,
        s.swap_lent_used_bytes as f64 / MB
    );
    o.push_str(&format!("要らなくなったノード（推定）: {:.2} 台", s.nodes_saved));
    match s.saving_month {
        Some(m) => o.push_str(&format!("、月 {:.2} {}\n", m, s.currency)),
        None => o.push_str("（--node-price-month を付けると金額も出ます）\n"),
    }
    o.push_str(&format!("{:<24} {:<10} {:>12} {:>8} {:>8} {:>6} {:>6}\n", "ノード", "判定", "使用中 MB", "台分", "PSIfull", "Pod", "経過s"));
    for n in &s.nodes {
        o.push_str(&format!(
            "{:<24} {:<10} {:>12.0} {:>8.3} {:>8.2} {:>6} {:>6}\n",
            n.node,
            n.verdict,
            n.lent_used_bytes as f64 / MB,
            n.node_equivalents,
            n.psi_full,
            n.pods,
            n.age_s
        ));
    }
    o
}

/// 満員の判定を人が読む表にする（simulate と / で使う）。
fn admit_table(p: &Plan, apply_taints: bool, score_cfg: &ScoreConfig) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    let mode = if apply_taints {
        format!("active。満員なら Taint {FULL_TAINT_KEY}:NoSchedule を付与中")
    } else {
        format!("dry-run。満員なら Taint {FULL_TAINT_KEY}:NoSchedule を付ける予定")
    };
    let mut o = format!(
        "\n満員の判定（{mode}）: 満員 {} 台、空いているノードにあと {} Pod\n",
        p.full.len(),
        p.slots_open
    );
    if p.capped > 0 {
        o.push_str(&format!("注意: {} 台は満員だが、上限（--max-full-fraction）のため空きのままにした。ノードを足す合図\n", p.capped));
    }
    let names: Vec<String> = p.nodes.iter().map(|d| d.node.clone()).collect();
    let scores: HashMap<String, i64> = score_nodes(score_cfg, p, &names).into_iter().map(|h| (h.host, h.score)).collect();
    o.push_str(&format!("{:<24} {:<6} {:<10} {:>6} {:>10} {:>8} {:>6}\n", "ノード", "満員", "理由", "空き枠", "1Pod MB", "PSIfull", "Score"));
    for d in &p.nodes {
        let opt = |v: Option<String>| v.unwrap_or_else(|| "-".into());
        let score = scores.get(&d.node).copied().unwrap_or(0);
        o.push_str(&format!(
            "{:<24} {:<6} {:<10} {:>6} {:>10} {:>8.2} {:>4}/10{}\n",
            d.node,
            if d.full { "はい" } else { "-" },
            d.reason,
            opt(d.slots.map(|x| x.to_string())),
            opt(d.footprint_bytes.map(|x| format!("{:.0}", x as f64 / MB))),
            d.psi_full,
            score,
            if d.changed { "  ← 変わる" } else { "" }
        ));
    }
    o
}

fn block_on<F: Future<Output = Result<(), String>>>(fut: F) -> Result<(), String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("tokio を起動できません: {e}"))?
        .block_on(fut)
}

fn main() -> ExitCode {
    let a: Vec<String> = std::env::args().collect();
    let args = match parse_args(&a) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let r = match args.cmd.as_str() {
        "crd" => serde_json::to_string_pretty(&NodeMemoryReport::crd()).map(|j| println!("{j}")).map_err(|e| e.to_string()),
        "simulate" => simulate(&args),
        "clear-taints" => block_on(run_clear_taints()),
        "run" => block_on(run(&args)),
        _ => {
            println!("{USAGE}");
            Ok(())
        }
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn simulate(args: &Args) -> Result<(), String> {
    let f = args.file.as_ref().ok_or("simulate には報告の JSON ファイルを渡してください")?;
    let json = std::fs::read_to_string(f).map_err(|e| format!("{f}: {e}"))?;
    let reps = parse_reports(&json)?;
    // 時刻を指定しなければ、いちばん新しい報告の時刻を「今」とする（サンプルが古い扱いにならないように）
    let now = args.now.unwrap_or_else(|| reps.iter().map(|r| r.observed_at).max().unwrap_or(0));
    let s = summarize(&args.cfg, &reps, now);
    let p = plan(&args.admit, &reps, &args.prev_full, now);
    let plain = table(&s) + &admit_table(&p, false, &args.score);
    if args.html {
        let st = ui::build_state(s, p, &args.score, false, 0, 0, 0);
        print!("{}", ui::render_dashboard(&st, &plain));
    } else {
        print!("{plain}");
    }
    Ok(())
}

async fn run_clear_taints() -> Result<(), String> {
    let client = kube::Client::try_default().await.map_err(|e| format!("Kubernetes に接続できません（KUBECONFIG を確認）: {e}"))?;
    let nodes: Api<Node> = Api::all(client);
    let cleared = clear_all_taints(&nodes).await?;
    println!("{}", serde_json::json!({ "taints_cleared": cleared }));
    Ok(())
}

struct LiveView {
    store: reflector::Store<NodeMemoryReport>,
    cfg: SavingsConfig,
    last_plan: Mutex<Plan>,
    apply_taints: bool,
    leader_elect: bool,
    is_leader: Arc<AtomicBool>,
    taint_sync_errors: AtomicUsize,
    score_cfg: ScoreConfig,
}

impl LiveView {
    fn reports(&self) -> Vec<NodeMemoryReportSpec> {
        self.store.state().iter().map(|r| r.spec.clone()).collect()
    }
}

impl ControllerView for LiveView {
    fn snapshot(&self) -> (Summary, Plan) {
        let s = summarize(&self.cfg, &self.reports(), now_s());
        let p = self.last_plan.lock().unwrap_or_else(|e| e.into_inner()).clone();
        (s, p)
    }

    fn apply_taints(&self) -> bool {
        self.apply_taints
    }

    fn leader_elect(&self) -> bool {
        self.leader_elect
    }

    fn is_leader(&self) -> bool {
        self.is_leader.load(Ordering::SeqCst)
    }

    fn taint_sync_errors(&self) -> usize {
        self.taint_sync_errors.load(Ordering::Relaxed)
    }

    fn score_config(&self) -> &ScoreConfig {
        &self.score_cfg
    }

    fn render_html(&self, state: &ui::DashboardState) -> String {
        let plain = table(&state.summary) + &admit_table(&state.plan, self.apply_taints, &self.score_cfg);
        ui::render_dashboard(state, &plain)
    }
}

async fn wait_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = signal(SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = async {
                if let Some(ref mut s) = term {
                    s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

async fn run(args: &Args) -> Result<(), String> {
    let client = kube::Client::try_default().await.map_err(|e| format!("Kubernetes に接続できません（KUBECONFIG を確認）: {e}"))?;
    let nodes_api: Api<Node> = Api::all(client.clone());
    // --apply-taints 時は起動時に現在のノード Taint を読んでおく（RBAC 不足もここで即検知する）
    let mut prev_full = if args.apply_taints { load_full_nodes(&nodes_api).await? } else { BTreeSet::new() };
    let api: Api<NodeMemoryReport> = Api::all(client.clone());
    // reflector：API サーバーの一覧を手元に写し、変わるたびに更新する（毎回一覧を取り直さない）
    let (reader, writer) = reflector::store();
    let stream = watcher(api, watcher::Config::default()).default_backoff().reflect(writer).applied_objects();
    tokio::spawn(async move {
        futures::pin_mut!(stream);
        while let Some(ev) = stream.next().await {
            if let Err(e) = ev {
                eprintln!("{}", serde_json::json!({ "watch_error": e.to_string() }));
            }
        }
    });
    reader.wait_until_ready().await.map_err(|e| format!("NodeMemoryReport を読めません（CRD は入っていますか？）: {e}"))?;

    let is_leader = Arc::new(AtomicBool::new(!args.leader.enabled));
    let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        wait_shutdown_signal().await;
        let _ = shutdown_tx.send(true);
    });

    // シャットダウン時は先に Taint 同期ループを停止してから Lease を解放する（スプリットブレイン防止）
    let (leader_stop_tx, leader_stop_rx) = tokio::sync::watch::channel(false);
    let (leader_tx, mut leader_rx) = tokio::sync::watch::channel(!args.leader.enabled);
    // --leader-elect 無効時も leader_rx.changed() が閉じないように送信端を保持する
    let (_leader_tx_keepalive, leader_handle) = if args.leader.enabled {
        let leases_api: Api<Lease> = Api::namespaced(client, &args.leader.lease_namespace);
        (
            None,
            Some(tokio::spawn(run_leader_loop(
                leases_api,
                args.leader.clone(),
                is_leader.clone(),
                leader_tx,
                leader_stop_rx,
            ))),
        )
    } else {
        (Some(leader_tx), None)
    };

    let listener = tokio::net::TcpListener::bind(&args.listen).await.map_err(|e| format!("{}: {e}", args.listen))?;
    // HTTP サーバー起動直後のリクエストでも live reports が見えるように初期 Plan を作成する
    let init_reps: Vec<NodeMemoryReportSpec> = reader.state().iter().map(|r| r.spec.clone()).collect();
    let view = Arc::new(LiveView {
        store: reader,
        cfg: args.cfg.clone(),
        last_plan: Mutex::new(plan(&args.admit, &init_reps, &prev_full, now_s())),
        apply_taints: args.apply_taints,
        leader_elect: args.leader.enabled,
        is_leader: is_leader.clone(),
        taint_sync_errors: AtomicUsize::new(0),
        score_cfg: args.score.clone(),
    });
    let server = Arc::new(HttpServer::new(view.clone()));
    tokio::spawn(serve_loop(listener, server));
    eprintln!(
        "{}",
        serde_json::json!({
            "listening": args.listen,
            "apply_taints": args.apply_taints,
            "leader_elect": args.leader.enabled,
            "lease_name": if args.leader.enabled { Some(&args.leader.lease_name) } else { None },
            "lease_namespace": if args.leader.enabled { Some(&args.leader.lease_namespace) } else { None },
            "lease_identity": if args.leader.enabled { Some(&args.leader.identity) } else { None },
        })
    );
    let mut dirty_nodes = BTreeSet::new();
    let mut was_leader = !args.leader.enabled;
    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        let currently_leader = is_leader.load(Ordering::SeqCst);
        let reps = view.reports();
        println!("{}", serde_json::to_string(&summarize(&args.cfg, &reps, now_s())).unwrap_or_default());

        // フェイルオーバー直後は最新のノード Taint 状態を読み直してから同期する
        let can_apply_taints = if args.apply_taints && currently_leader {
            if !was_leader {
                match run_while_leader(load_full_nodes(&nodes_api), &is_leader, &mut leader_rx, &mut shutdown_rx).await {
                    Some(Ok(fresh_full)) => {
                        prev_full = fresh_full;
                        dirty_nodes.clear();
                        was_leader = true;
                        true
                    }
                    Some(Err(e)) => {
                        eprintln!("{}", serde_json::json!({ "taint_error": { "op": "reload_full_nodes", "error": e } }));
                        view.taint_sync_errors.store(1, Ordering::Relaxed);
                        false
                    }
                    None => {
                        was_leader = false;
                        dirty_nodes.clear();
                        false
                    }
                }
            } else {
                true
            }
        } else {
            was_leader = false;
            dirty_nodes.clear();
            false
        };

        let p = plan(&args.admit, &reps, &prev_full, now_s());
        if can_apply_taints {
            let mut next_full = prev_full.clone();
            let mut errs = 0usize;
            let mut lost_leadership = false;
            for d in &p.nodes {
                if !is_leader.load(Ordering::SeqCst) || *shutdown_rx.borrow() {
                    lost_leadership = true;
                    break;
                }
                if d.changed || dirty_nodes.contains(&d.node) {
                    let Some(res) = run_while_leader(sync_node_taint(&nodes_api, &d.node, d.full), &is_leader, &mut leader_rx, &mut shutdown_rx).await
                    else {
                        lost_leadership = true;
                        break;
                    };
                    match res {
                        Ok(outcome) => {
                            dirty_nodes.remove(&d.node);
                            if d.full {
                                next_full.insert(d.node.clone());
                            } else {
                                next_full.remove(&d.node);
                            }
                            if matches!(outcome, SyncOutcome::Added | SyncOutcome::Removed) {
                                let action = if outcome == SyncOutcome::Added { "add" } else { "remove" };
                                println!(
                                    "{}",
                                    serde_json::json!({
                                        "taint_applied": {
                                            "node": d.node,
                                            "action": action,
                                            "reason": d.reason,
                                            "slots": d.slots,
                                            "psiFull": d.psi_full,
                                        }
                                    })
                                );
                            }
                        }
                        Err(e) => {
                            errs += 1;
                            dirty_nodes.insert(d.node.clone());
                            eprintln!("{}", serde_json::json!({ "taint_error": { "node": d.node, "wantFull": d.full, "error": e } }));
                        }
                    }
                }
            }
            if !lost_leadership {
                for node in orphaned_full_nodes(&prev_full, &p) {
                    if !is_leader.load(Ordering::SeqCst) || *shutdown_rx.borrow() {
                        lost_leadership = true;
                        break;
                    }
                    let Some(res) = run_while_leader(sync_node_taint(&nodes_api, &node, false), &is_leader, &mut leader_rx, &mut shutdown_rx).await
                    else {
                        lost_leadership = true;
                        break;
                    };
                    match res {
                        Ok(outcome) => {
                            dirty_nodes.remove(&node);
                            next_full.remove(&node);
                            if outcome == SyncOutcome::Removed {
                                println!(
                                    "{}",
                                    serde_json::json!({
                                        "taint_applied": {
                                            "node": node,
                                            "action": "remove",
                                            "reason": "missing-report",
                                            "slots": null,
                                            "psiFull": null,
                                        }
                                    })
                                );
                            }
                        }
                        Err(e) => {
                            errs += 1;
                            dirty_nodes.insert(node.clone());
                            eprintln!("{}", serde_json::json!({ "taint_error": { "node": node, "wantFull": false, "error": e } }));
                        }
                    }
                }
            }
            if lost_leadership {
                was_leader = false;
                dirty_nodes.clear();
            } else {
                dirty_nodes.retain(|n| p.nodes.iter().any(|d| d.node == *n) || next_full.contains(n));
                if p.capped > 0 {
                    println!("{}", serde_json::json!({ "admit_capped": { "capped": p.capped, "full": p.full, "slotsOpen": p.slots_open } }));
                }
                view.taint_sync_errors.store(errs, Ordering::Relaxed);
                prev_full = next_full;
            }
        } else if !args.apply_taints {
            // 変わったときだけ出す（dry-run：ノードには何も書かない）
            let changed: Vec<_> = p.nodes.iter().filter(|d| d.changed).collect();
            if !changed.is_empty() || p.capped > 0 {
                println!(
                    "{}",
                    serde_json::json!({ "admit_dry_run": { "full": p.full, "changed": changed, "capped": p.capped, "slotsOpen": p.slots_open } })
                );
            }
            prev_full = p.full.iter().cloned().collect();
        } else {
            // スタンバイ中は Taint に触らず最新プランだけ保持する
            prev_full = p.full.iter().cloned().collect();
        }
        *view.last_plan.lock().unwrap_or_else(|e| e.into_inner()) = p;

        tokio::select! {
            _ = tokio::time::sleep(args.interval) => {}
            res = leader_rx.changed(), if args.leader.enabled => {
                if res.is_err() {
                    break;
                }
            }
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
        }
    }

    // すべての Taint 同期処理が停止した後に Lease を解放する
    let _ = leader_stop_tx.send(true);
    if let Some(h) = leader_handle {
        let _ = tokio::time::timeout(Duration::from_secs(5), h).await;
    }
    Ok(())
}

/// リーダー保持中かつシャットダウン前のみ非同期処理を実行し、降格・終了シグナル時は即中断する。
async fn run_while_leader<F, T>(
    fut: F,
    is_leader: &AtomicBool,
    leader_rx: &mut tokio::sync::watch::Receiver<bool>,
    shutdown_rx: &mut tokio::sync::watch::Receiver<bool>,
) -> Option<T>
where
    F: Future<Output = T>,
{
    if !is_leader.load(Ordering::SeqCst) || *shutdown_rx.borrow() {
        return None;
    }
    tokio::pin!(fut);
    loop {
        tokio::select! {
            biased;
            res = shutdown_rx.changed() => {
                if res.is_err() || *shutdown_rx.borrow() {
                    return None;
                }
            }
            res = leader_rx.changed() => {
                if res.is_err() || !*leader_rx.borrow() || !is_leader.load(Ordering::SeqCst) {
                    return None;
                }
            }
            val = &mut fut => {
                return Some(val);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn reads_kubectl_list_and_plain_array() {
        let list = r#"{"items":[{"spec":{"nodeName":"a","observedAt":5,"memdVersion":"0.1.0","memTotalBytes":4,"swapTotalBytes":4,"swapFreeBytes":1,"lendSwap":true,"swapLentBytes":2,"swapLentUsedBytes":1,"nodePsiSome":0.0,"nodePsiFull":0.0,"pods":3}}]}"#;
        let r = parse_reports(list).unwrap();
        assert_eq!(r[0].node_name, "a");
        let arr = format!("[{}]", &list[18..list.len() - 3]);
        assert_eq!(parse_reports(&arr).unwrap(), r);
        assert!(parse_reports("{}").is_err());
        assert!(parse_reports(r#"[{"nodeName":"a"}]"#).unwrap_err().contains("1 番目"));
    }

    #[test]
    fn args_and_defaults() {
        let a = parse_args(&s(&["x", "simulate", "f.json", "--node-price-month", "6.5"])).unwrap();
        assert!(!a.html);
        let a_html = parse_args(&s(&["x", "simulate", "f.json", "--html"])).unwrap();
        assert!(a_html.html);
        assert_eq!(a.file.as_deref(), Some("f.json"));
        assert_eq!(a.cfg.node_price_month, Some(6.5));
        assert_eq!(a.cfg.stale_after_s, 120);
        assert_eq!(a.interval, Duration::from_secs(30));
        assert!(parse_args(&s(&["x", "run", "--interval", "abc"])).is_err());
        assert_eq!(parse_args(&s(&["x", "run", "--listen", "1.2.3.4:9"])).unwrap().file, None);
        // 満員の判定の設定
        let a = parse_args(&s(&["x", "simulate", "f", "--full", "a,b", "--pod-footprint-mb", "256", "--stale-after", "60"])).unwrap();
        assert_eq!(a.prev_full, ["a", "b"].iter().map(|x| x.to_string()).collect());
        assert_eq!(a.admit.pod_footprint_bytes, Some(256 << 20));
        assert_eq!(a.admit.stale_after_s, 60);
        assert_eq!(a.admit.max_full_fraction, 0.5);
        // 上限の割合は 0〜1 だけ（1 より大きいと安全装置が外れる）
        assert!(parse_args(&s(&["x", "run", "--max-full-fraction", "1.5"])).is_err());
        assert!(parse_args(&s(&["x", "run", "--max-full-fraction", "-0.1"])).is_err());
        assert!(parse_args(&s(&["x", "run", "--max-full-fraction", "NaN"])).is_err());
        assert_eq!(parse_args(&s(&["x", "run", "--max-full-fraction", "1"])).unwrap().admit.max_full_fraction, 1.0);
        // Taint 反映と予備割合の範囲
        assert!(!parse_args(&s(&["x", "run"])).unwrap().apply_taints);
        let a = parse_args(&s(&["x", "run", "--apply-taints", "--mem-reserve-pct", "7.5", "--swap-reserve-pct", "10"])).unwrap();
        assert!(a.apply_taints);
        assert_eq!(a.admit.mem_reserve_pct, 7.5);
        assert_eq!(a.admit.swap_reserve_pct, 10.0);
        assert!(parse_args(&s(&["x", "run", "--mem-reserve-pct", "-1"])).is_err());
        assert!(parse_args(&s(&["x", "run", "--mem-reserve-pct", "101"])).is_err());
        assert!(parse_args(&s(&["x", "run", "--mem-reserve-pct", "NaN"])).is_err());
        assert!(parse_args(&s(&["x", "run", "--swap-reserve-pct", "-0.5"])).is_err());
        assert!(parse_args(&s(&["x", "run", "--swap-reserve-pct", "105"])).is_err());
        assert!(parse_args(&s(&["x", "run", "--swap-reserve-pct", "NaN"])).is_err());
        assert_eq!(parse_args(&s(&["x", "run"])).unwrap().score.full_score_slots, 10);
        assert_eq!(parse_args(&s(&["x", "run", "--score-full-slots", "20"])).unwrap().score.full_score_slots, 20);
        assert!(parse_args(&s(&["x", "run", "--score-full-slots", "0"])).is_err());
        assert!(parse_args(&s(&["x", "run", "--score-full-slots", "abc"])).is_err());
        // Helm の HA 起動前チェックはこの表記で旧バイナリを識別する。
        assert!(USAGE.contains("[--leader-elect]"));
        // Leader election 設定
        assert!(!parse_args(&s(&["x", "run"])).unwrap().leader.enabled);
        let l = parse_args(&s(&[
            "x", "run", "--leader-elect", "--lease-name", "custom-lease", "--lease-namespace", "ops", "--lease-duration", "10", "--lease-identity", "pod-1",
        ]))
        .unwrap();
        assert!(l.leader.enabled);
        assert_eq!(l.leader.lease_name, "custom-lease");
        assert_eq!(l.leader.lease_namespace, "ops");
        assert_eq!(l.leader.lease_duration_s, 10);
        assert_eq!(l.leader.identity, "pod-1");
        assert!(parse_args(&s(&["x", "run", "--lease-duration", "4"])).is_err());
        assert!(parse_args(&s(&["x", "run", "--lease-name", ""])).is_err());
    }

    #[test]
    fn leader_prometheus_outputs_state() {
        assert!(http::leader_prometheus(true).contains("memdensity_controller_is_leader 1\n"));
        assert!(http::leader_prometheus(false).contains("memdensity_controller_is_leader 0\n"));
    }

    #[test]
    fn taint_prometheus_outputs_mode_and_errors() {
        let p = http::taint_prometheus(true, 2);
        assert!(p.contains("memdensity_taint_apply_enabled 1\n"));
        assert!(p.contains("memdensity_taint_sync_errors 2\n"));
        assert!(http::taint_prometheus(false, 0).contains("memdensity_taint_apply_enabled 0\n"));
    }

    #[test]
    fn html_is_escaped() {
        assert_eq!(ui::html_escape("<a&b>"), "&lt;a&amp;b&gt;");
    }

    #[tokio::test]
    async fn run_while_leader_aborts_on_demotion_and_shutdown() {
        let flag = Arc::new(AtomicBool::new(true));
        let (ltx, mut lrx) = tokio::sync::watch::channel(true);
        let (stx, mut srx) = tokio::sync::watch::channel(false);

        // リーダー保持中なら完了する
        let ok = run_while_leader(async { 42 }, &flag, &mut lrx, &mut srx).await;
        assert_eq!(ok, Some(42));

        // 処理中に降格したら即 None で中断される
        let flag2 = flag.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            flag2.store(false, Ordering::SeqCst);
            let _ = ltx.send(false);
        });
        let demoted = run_while_leader(std::future::pending::<i32>(), &flag, &mut lrx, &mut srx).await;
        assert_eq!(demoted, None);

        // 既にシャットダウン済みなら即 None
        flag.store(true, Ordering::SeqCst);
        let (_ltx2, mut lrx2) = tokio::sync::watch::channel(true);
        let _ = stx.send(true);
        let stopped = run_while_leader(async { 99 }, &flag, &mut lrx2, &mut srx).await;
        assert_eq!(stopped, None);
    }
}
