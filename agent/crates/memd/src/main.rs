//! memd — メモリ密度ノードエージェント（段階1 MVP）。
//!
//! 使い方:
//!   memd observe [--root /sys/fs/cgroup]   Pod ごとのメモリと待ち時間を表で見る（読むだけ）
//!   memd plan    [--root /sys/fs/cgroup]   今の状態なら、どの Pod から何MB追い出すかを表示（dry-run、書かない）
//!
//! 実際に memory.reclaim へ書く `run` は、次のスプリントでベンチマークと一緒に入れる。

use cgroupfs::{snapshot, CgroupRoot, Qos as CQos};
use policy::{decide, Config, Decision, PodState, Qos};
use std::path::PathBuf;
use std::process::ExitCode;

const MB: f64 = 1024.0 * 1024.0;

fn qos(q: CQos) -> Qos {
    match q {
        CQos::Guaranteed => Qos::Guaranteed,
        CQos::Burstable => Qos::Burstable,
        CQos::BestEffort => Qos::BestEffort,
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let cmd = args.get(1).map(String::as_str).unwrap_or("observe");
    let root = args
        .windows(2)
        .find(|w| w[0] == "--root")
        .map(|w| PathBuf::from(&w[1]))
        .unwrap_or_else(|| PathBuf::from("/sys/fs/cgroup"));
    let cg = CgroupRoot::new(&root);

    let node = cg.node_pressure().unwrap_or_default();
    let pods = match cg.pods() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("cgroup を読めません（{}）: {e}", root.display());
            return ExitCode::FAILURE;
        }
    };
    println!(
        "ノード PSI: some {:.2}% / full {:.2}%   Pod 数: {}",
        node.some.avg10,
        node.full.avg10,
        pods.len()
    );

    let cfg = Config::default();
    match cmd {
        "observe" => println!(
            "{:<10} {:<10} {:>8} {:>8} {:>8} {:>9} {:>8} {:>7}",
            "Pod", "QoS", "RAM MB", "anon", "冷anon", "swap MB", "zswapped", "PSI%"
        ),
        "plan" => println!("{:<10} {:<10} {:>8} {:>7}  判断", "Pod", "QoS", "RAM MB", "PSI%"),
        _ => {
            eprintln!("使い方: memd observe|plan [--root DIR]");
            return ExitCode::FAILURE;
        }
    }
    let mut total = 0u64;
    for p in &pods {
        let Ok(s) = snapshot(&p.path) else { continue };
        let short = &p.uid[..p.uid.len().min(8)];
        let q = format!("{:?}", p.qos);
        if cmd == "observe" {
            println!(
                "{:<10} {:<10} {:>8.1} {:>8.1} {:>8.1} {:>9.1} {:>8.1} {:>7.2}",
                short,
                q,
                s.current as f64 / MB,
                s.stat("anon") as f64 / MB,
                s.stat("inactive_anon") as f64 / MB,
                s.swap_current as f64 / MB,
                s.stat("zswapped") as f64 / MB,
                s.pressure.some.avg10
            );
        } else {
            let st = PodState { qos: qos(p.qos), current: s.current, psi_some: s.pressure.some.avg10, opted_out: false };
            let d = decide(&cfg, node.full.avg10, &st);
            let what = match d {
                Decision::Reclaim(b) => {
                    total += b;
                    format!("{:.1} MB 追い出す", b as f64 / MB)
                }
                Decision::Skip(r) => format!("触らない（{r:?}）"),
            };
            println!("{:<10} {:<10} {:>8.1} {:>7.2}  {what}", short, q, s.current as f64 / MB, s.pressure.some.avg10);
        }
    }
    if cmd == "plan" {
        println!("合計 {:.1} MB（dry-run：何も書いていません）", total as f64 / MB);
    }
    ExitCode::SUCCESS
}
