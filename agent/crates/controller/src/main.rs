//! density-controller — クラスタ全体の memd の報告を集めて、節約額を出す（段階3 MVP、ADR-0015）。
//!
//! 使い方:
//!   density-controller crd                       CRD（NodeMemoryReport）を JSON で出す（kubectl apply -f - に渡す）
//!   density-controller simulate FILE [--node-price-month 6] [--currency EUR] [--now 秒]
//!                                                報告の JSON から節約額を計算して表示（クラスタなしで試せる）
//!   density-controller run [--listen 0.0.0.0:8080] [--interval 30] [--stale-after 120]
//!                          [--psi-full-limit 5] [--node-price-month 6] [--currency EUR]
//!                                                報告を見張り、interval ごとにまとめを JSON の1行で出す。
//!                                                HTTP で / （表）、/summary（JSON）、/metrics（Prometheus）を返す。
//!
//! このコントローラーは読むだけで、ノードにも Pod にも何も書かない（MVP の範囲、ADR-0015）。

use futures::StreamExt;
use kube::runtime::{reflector, watcher, WatchStreamExt};
use kube::{Api, CustomResourceExt};
use report::{summarize, to_prometheus, NodeMemoryReport, NodeMemoryReportSpec, SavingsConfig, Summary};
use std::process::ExitCode;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const USAGE: &str = "使い方:
  density-controller crd                     CRD を JSON で出す（kubectl apply -f - に渡す）
  density-controller simulate FILE [--node-price-month 6] [--currency EUR] [--now 秒]
                                             報告の JSON から節約額を計算（クラスタなしで試せる）
  density-controller run [--listen 0.0.0.0:8080] [--interval 30] [--stale-after 120]
                         [--psi-full-limit 5] [--node-price-month 6] [--currency EUR]
                                             報告を見張り、まとめを出す。HTTP で / /summary /metrics
詳しくは agent/README.md と docs/adr/0015-cluster-controller.md";

struct Args {
    cmd: String,
    file: Option<String>,
    listen: String,
    interval: Duration,
    now: Option<u64>,
    cfg: SavingsConfig,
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
    Ok(Args {
        cmd: a.get(1).cloned().unwrap_or_else(|| "help".into()),
        // simulate のファイル名：コマンドの次の、-- で始まらない引数
        file: a.get(2).filter(|s| !s.starts_with("--")).cloned(),
        listen: val("--listen").unwrap_or_else(|| "0.0.0.0:8080".into()),
        interval: Duration::from_secs(num("--interval")?.map_or(30, |v| v as u64).max(1)),
        now: num("--now")?.map(|v| v as u64),
        cfg,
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

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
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
        "run" => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("tokio を起動できません: {e}"))
            .and_then(|rt| rt.block_on(run(&args))),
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
    Ok(())
}

async fn run(args: &Args) -> Result<(), String> {
    let client = kube::Client::try_default().await.map_err(|e| format!("Kubernetes に接続できません（KUBECONFIG を確認）: {e}"))?;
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
    let snap = {
        let reader = reader.clone();
        let cfg = args.cfg.clone();
        move || {
            let reps: Vec<_> = reader.state().iter().map(|r| r.spec.clone()).collect();
            summarize(&cfg, &reps, now_s())
        }
    };
    let serve = {
        let snap = snap.clone();
        async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { continue };
                let s = snap();
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req.split_whitespace().nth(1).unwrap_or("/");
                    let (ctype, body) = match path {
                        "/metrics" => ("text/plain; version=0.0.4", to_prometheus(&s)),
                        "/summary" => ("application/json", serde_json::to_string(&s).unwrap_or_default()),
                        _ => (
                            "text/html; charset=utf-8",
                            format!(
                                "<!DOCTYPE html><meta charset=utf-8><meta http-equiv=refresh content=10><title>mem-density</title><pre>{}</pre>",
                                html_escape(&table(&s))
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
    eprintln!("{}", serde_json::json!({ "listening": args.listen }));
    loop {
        println!("{}", serde_json::to_string(&snap()).unwrap_or_default());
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
    }

    #[test]
    fn html_is_escaped() {
        assert_eq!(html_escape("<a&b>"), "&lt;a&amp;b&gt;");
    }
}
