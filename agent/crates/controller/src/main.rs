//! density-controller — クラスタ全体の memd の報告を集めて、節約額を出す（段階3 MVP、ADR-0015）。
//!
//! 使い方:
//!   density-controller crd                       CRD（NodeMemoryReport）を JSON で出す（kubectl apply -f - に渡す）
//!   density-controller simulate FILE [--node-price-month 6] [--currency EUR] [--now 秒] [--full NODE,NODE]
//!                                                報告の JSON から節約額と空き枠・満員の判定を計算して表示（クラスタなしで試せる）
//!   density-controller run [--listen 0.0.0.0:8080] [--interval 30] [--stale-after 120]
//!                          [--psi-full-limit 5] [--node-price-month 6] [--currency EUR]
//!                                                報告を見張り、interval ごとにまとめを JSON の1行で出す。
//!                                                HTTP で / （表）、/summary（JSON）、/metrics（Prometheus）を返す。
//!
//! 満員の判定（ADR-0016）の設定：[--mem-reserve-pct 5] [--swap-reserve-pct 5] [--pod-footprint-mb N] [--max-full-fraction 0.5]
//!
//! 既定では読むだけで、ノードにも Pod にも何も書かない（dry-run、ADR-0015）。
//! `--apply-taints` を付けたときだけ、満員ノードに `mem-density.io/memory-full:NoSchedule` を付け外しする（ADR-0016 第二歩）。
//! `clear-taints` で、すべてのノードからこの Taint を外せる。

mod taint;

use futures::StreamExt;
use k8s_openapi::api::core::v1::Node;
use kube::runtime::{reflector, watcher, WatchStreamExt};
use kube::{Api, CustomResourceExt};
use report::admit::{plan, plan_to_prometheus, AdmitConfig, Plan, FULL_TAINT_KEY};
use report::{summarize, to_prometheus, NodeMemoryReport, NodeMemoryReportSpec, SavingsConfig, Summary};
use std::collections::BTreeSet;
use std::future::Future;
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use taint::{clear_all_taints, load_full_nodes, sync_node_taint, SyncOutcome};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const USAGE: &str = "使い方:
  density-controller crd                     CRD を JSON で出す（kubectl apply -f - に渡す）
  density-controller simulate FILE [--node-price-month 6] [--currency EUR] [--now 秒] [--full NODE,NODE]
                                             報告の JSON から節約額と、空き枠・満員の判定を計算（クラスタなしで試せる）
                                             --full は「前回満員だったノード」（行ったり来たりしない仕組みを試す）
  density-controller run [--listen 0.0.0.0:8080] [--interval 30] [--stale-after 120]
                         [--psi-full-limit 5] [--node-price-month 6] [--currency EUR]
                         [--apply-taints]
                                             報告を見張り、まとめを出す。HTTP で / /summary /metrics /admit
  density-controller clear-taints            すべてのノードから満員 Taint（mem-density.io/memory-full）を外す
満員の判定の設定: [--mem-reserve-pct 5] [--swap-reserve-pct 5] [--pod-footprint-mb N] [--max-full-fraction 0.5]
詳しくは agent/README.md と docs/adr/0015-cluster-controller.md、0016-scheduler-feedback.md";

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
    cfg: SavingsConfig,
    admit: AdmitConfig,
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
    Ok(Args {
        cmd: a.get(1).cloned().unwrap_or_else(|| "help".into()),
        // simulate のファイル名：コマンドの次の、-- で始まらない引数
        file: a.get(2).filter(|s| !s.starts_with("--")).cloned(),
        listen: val("--listen").unwrap_or_else(|| "0.0.0.0:8080".into()),
        interval: Duration::from_secs(num("--interval")?.map_or(30, |v| v as u64).max(1)),
        now: num("--now")?.map(|v| v as u64),
        prev_full: val("--full").map(|v| v.split(',').filter(|x| !x.is_empty()).map(String::from).collect()).unwrap_or_default(),
        apply_taints: a.iter().any(|x| x == "--apply-taints"),
        cfg,
        admit,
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
fn admit_table(p: &Plan, apply_taints: bool) -> String {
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
    o.push_str(&format!("{:<24} {:<6} {:<10} {:>6} {:>10} {:>8}\n", "ノード", "満員", "理由", "空き枠", "1Pod MB", "PSIfull"));
    for d in &p.nodes {
        let opt = |v: Option<String>| v.unwrap_or_else(|| "-".into());
        o.push_str(&format!(
            "{:<24} {:<6} {:<10} {:>6} {:>10} {:>8.2}{}\n",
            d.node,
            if d.full { "はい" } else { "-" },
            d.reason,
            opt(d.slots.map(|x| x.to_string())),
            opt(d.footprint_bytes.map(|x| format!("{:.0}", x as f64 / MB))),
            d.psi_full,
            if d.changed { "  ← 変わる" } else { "" }
        ));
    }
    o
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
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
    print!("{}", table(&summarize(&args.cfg, &reps, now)));
    print!("{}", admit_table(&plan(&args.admit, &reps, &args.prev_full, now), false));
    Ok(())
}

async fn run_clear_taints() -> Result<(), String> {
    let client = kube::Client::try_default().await.map_err(|e| format!("Kubernetes に接続できません（KUBECONFIG を確認）: {e}"))?;
    let nodes: Api<Node> = Api::all(client);
    let cleared = clear_all_taints(&nodes).await?;
    println!("{}", serde_json::json!({ "taints_cleared": cleared }));
    Ok(())
}

fn taint_prometheus(apply_taints: bool, sync_errors: usize) -> String {
    format!(
        "# HELP memdensity_taint_apply_enabled Whether controller is applying full taints (1=active, 0=dry-run)\n\
         # TYPE memdensity_taint_apply_enabled gauge\n\
         memdensity_taint_apply_enabled {}\n\
         # HELP memdensity_taint_sync_errors Taint sync errors in the latest tick\n\
         # TYPE memdensity_taint_sync_errors gauge\n\
         memdensity_taint_sync_errors {}\n",
        usize::from(apply_taints),
        sync_errors
    )
}

async fn run(args: &Args) -> Result<(), String> {
    let client = kube::Client::try_default().await.map_err(|e| format!("Kubernetes に接続できません（KUBECONFIG を確認）: {e}"))?;
    let nodes_api: Api<Node> = Api::all(client.clone());
    // --apply-taints 時は起動時に現在のノード Taint を読んでおく（RBAC 不足もここで即検知する）
    let mut prev_full = if args.apply_taints { load_full_nodes(&nodes_api).await? } else { BTreeSet::new() };
    let api: Api<NodeMemoryReport> = Api::all(client);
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

    let listener = tokio::net::TcpListener::bind(&args.listen).await.map_err(|e| format!("{}: {e}", args.listen))?;
    let reports = {
        let reader = reader.clone();
        move || reader.state().iter().map(|r| r.spec.clone()).collect::<Vec<_>>()
    };
    let snap = {
        let reports = reports.clone();
        let cfg = args.cfg.clone();
        move || summarize(&cfg, &reports(), now_s())
    };
    // 満員の判定は interval ごとに 1 回だけ作り、HTTP はその最新を返す（前回の結果を使って行ったり来たりを防ぐため）
    let last_plan: Arc<Mutex<Plan>> = Arc::new(Mutex::new(plan(&args.admit, &[], &prev_full, now_s())));
    let taint_sync_errors = Arc::new(AtomicUsize::new(0));
    let apply_taints = args.apply_taints;
    let serve = {
        let snap = snap.clone();
        let last_plan = last_plan.clone();
        let taint_sync_errors = taint_sync_errors.clone();
        async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { continue };
                let s = snap();
                let p = last_plan.lock().map(|p| p.clone()).unwrap_or_else(|e| e.into_inner().clone());
                let errs = taint_sync_errors.load(Ordering::Relaxed);
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req.split_whitespace().nth(1).unwrap_or("/");
                    let (ctype, body) = match path {
                        "/metrics" => ("text/plain; version=0.0.4", to_prometheus(&s) + &plan_to_prometheus(&p) + &taint_prometheus(apply_taints, errs)),
                        "/summary" => ("application/json", serde_json::to_string(&s).unwrap_or_default()),
                        "/admit" => ("application/json", serde_json::to_string(&p).unwrap_or_default()),
                        _ => (
                            "text/html; charset=utf-8",
                            format!(
                                "<!DOCTYPE html><meta charset=utf-8><meta http-equiv=refresh content=10><title>mem-density</title><pre>{}</pre>",
                                html_escape(&(table(&s) + &admit_table(&p, apply_taints)))
                            ),
                        ),
                    };
                    let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        }
    };
    tokio::spawn(serve);
    eprintln!("{}", serde_json::json!({ "listening": args.listen, "apply_taints": args.apply_taints }));
    let mut dirty_nodes = BTreeSet::new();
    loop {
        println!("{}", serde_json::to_string(&snap()).unwrap_or_default());
        let p = plan(&args.admit, &reports(), &prev_full, now_s());
        if args.apply_taints {
            let mut next_full = prev_full.clone();
            let mut errs = 0usize;
            for d in &p.nodes {
                if d.changed || dirty_nodes.contains(&d.node) {
                    match sync_node_taint(&nodes_api, &d.node, d.full).await {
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
            if p.capped > 0 {
                println!("{}", serde_json::json!({ "admit_capped": { "capped": p.capped, "full": p.full, "slotsOpen": p.slots_open } }));
            }
            taint_sync_errors.store(errs, Ordering::Relaxed);
            prev_full = next_full;
        } else {
            // 変わったときだけ出す（dry-run：ノードには何も書かない）
            let changed: Vec<_> = p.nodes.iter().filter(|d| d.changed).collect();
            if !changed.is_empty() || p.capped > 0 {
                println!(
                    "{}",
                    serde_json::json!({ "admit_dry_run": { "full": p.full, "changed": changed, "capped": p.capped, "slotsOpen": p.slots_open } })
                );
            }
            prev_full = p.full.iter().cloned().collect();
        }
        *last_plan.lock().unwrap_or_else(|e| e.into_inner()) = p;
        tokio::time::sleep(args.interval).await;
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
    }

    #[test]
    fn taint_prometheus_outputs_mode_and_errors() {
        let p = taint_prometheus(true, 2);
        assert!(p.contains("memdensity_taint_apply_enabled 1\n"));
        assert!(p.contains("memdensity_taint_sync_errors 2\n"));
        assert!(taint_prometheus(false, 0).contains("memdensity_taint_apply_enabled 0\n"));
    }

    #[test]
    fn html_is_escaped() {
        assert_eq!(html_escape("<a&b>"), "&lt;a&amp;b&gt;");
    }
}
