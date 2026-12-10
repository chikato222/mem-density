//! memd — メモリ密度ノードエージェント（段階1 MVP）。
//!
//! 使い方:
//!   memd observe [--root DIR]   Pod ごとのメモリと待ち時間を表で見る（読むだけ）
//!   memd plan    [--root DIR]   今の状態なら、どの Pod から何MB追い出すかを表示（dry-run、書かない）
//!   memd run     [--root DIR] [--interval 秒=5] [--once] [--max-total-mb 256] [--exclude-ns a,b]
//!                [--step-ratio 0.02] [--max-step-mb 32]   （--step-ratio などは plan にも効く）
//!                               実際に memory.reclaim へ書く。1回ごとに JSON を1行出す。
//!                               ※ メモリ実験は必ず VM の中で。自分の PC では動かさない。
//!                [--lend-swap] [--state FILE] [--meminfo FILE] [--no-systemd] [--swap-reserve 0.2]
//!                [--cold-aware] [--cold-age-s 120] [--age-interval 60] [--lru-gen FILE]
//!                               --lend-swap：余っている swap をコンテナに貸す（段階2、ADR-0011）
//!                [--report] [--report-interval 30]
//!                               --report：ノードの状態を NodeMemoryReport に書く（段階3、ADR-0015。NODE_NAME が要る）
//!   memd restore [--state FILE] [--root DIR]  貸した swap の上限をすべて、もとの値に戻す
//!                               （memd run も、止めたとき・--lend-swap なしで起動したときに同じことをする）
//!
//! Pod の名前空間・名前・注釈は `kubectl get pods -A -o json` で調べる（KUBECTL 環境変数で変更可）。
//! 分からない Pod、kube-system などの名前空間、注釈 `mem-density.io/reclaim: "off"` の Pod には触らない。

mod lend;
mod meta;
mod report;
mod stop;

/// println! の代わり。`memd plan | head` のように読み手が先に閉じても panic せず、静かに終わる。
macro_rules! out {
    ($($t:tt)*) => {{
        use std::io::Write;
        if writeln!(std::io::stdout(), $($t)*).is_err() {
            std::process::exit(0);
        }
    }};
}

use cgroupfs::{reclaim, snapshot, CgroupRoot, MemorySnapshot, PodCgroup, Qos as CQos};
use meta::{MetaMap, PodMeta};
use policy::{decide, Config, Decision, PodState, Qos, SwapConfig};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// 使い方（先頭のドキュメントコメントと同じ内容）
const USAGE: &str = "使い方:
  memd observe [--root DIR]   Pod ごとのメモリと待ち時間を表で見る（読むだけ）
  memd plan    [--root DIR]   どの Pod から何MB追い出すかを表示（dry-run、書かない）
  memd run     [--root DIR] [--interval 秒=5] [--once] [--max-total-mb 256] [--exclude-ns a,b]
               [--step-ratio 0.02] [--max-step-mb 32]
               [--lend-swap] [--state FILE] [--meminfo FILE] [--no-systemd] [--swap-reserve 0.2]
               [--cold-aware] [--cold-age-s 120] [--age-interval 60] [--lru-gen FILE]
               --cold-aware：MGLRU で冷えた量を読み、冷えた量が少ない（hot な）コンテナには swap を貸さない
               [--report] [--report-interval 30]
               --report：ノードの状態を NodeMemoryReport に書く（段階3。環境変数 NODE_NAME が要る）
               memory.reclaim（と --lend-swap なら memory.swap.max）に実際に書く
  memd restore [--state FILE] [--root DIR]  貸した swap の上限をすべて、もとの値に戻す
※ メモリ実験は必ず VM の中で。詳しくは agent/README.md";
const MB: f64 = 1024.0 * 1024.0;
/// memory.reclaim が失敗した Pod を休ませる回数
const BACKOFF_TICKS: u32 = 6;
/// Pod の名前などを取り直す間隔
const META_REFRESH: Duration = Duration::from_secs(30);

struct Args {
    cmd: String,
    root: PathBuf,
    interval: Duration,
    once: bool,
    max_total: u64,
    excluded_ns: Vec<String>,
    cfg: Config,
    /// swap 全体のうち、貸さずに残す割合（--swap-reserve、既定 0.2）
    swap_reserve: f64,
    lend_swap: bool,
    /// MGLRU で「冷えた量」を読み、貸す先の選び方に使う（--cold-aware、--lend-swap と一緒に）
    cold_aware: bool,
    /// 冷えたとみなす、触られていない時間（--cold-age-s、既定 120 秒）
    cold_age_ms: u64,
    /// 老化を促す間隔（--age-interval、既定 60 秒）
    age_every: Duration,
    lru_gen: PathBuf,
    state: PathBuf,
    meminfo: PathBuf,
    /// swap の上限を systemd 経由で書くか
    systemd: bool,
    /// ノードの状態を NodeMemoryReport に書く（--report、段階3）
    report: bool,
    report_every: Duration,
}

fn parse_args() -> Result<Args, String> {
    let a: Vec<String> = std::env::args().collect();
    let val = |k: &str| a.windows(2).find(|w| w[0] == k).map(|w| w[1].clone());
    let num = |k: &str, d: u64| -> Result<u64, String> {
        val(k).map_or(Ok(d), |v| v.parse().map_err(|_| format!("{k} は数字で指定してください: {v}")))
    };
    let mut excluded_ns: Vec<String> = meta::DEFAULT_EXCLUDED_NS.iter().map(|s| s.to_string()).collect();
    if let Some(v) = val("--exclude-ns") {
        excluded_ns.extend(v.split(',').filter(|s| !s.is_empty()).map(String::from));
    }
    let mut cfg = Config::default();
    if let Some(v) = val("--step-ratio") {
        cfg.step_ratio = v.parse().map_err(|_| format!("--step-ratio は 0.02 のような数で: {v}"))?;
    }
    cfg.max_step = num("--max-step-mb", cfg.max_step >> 20)? << 20;
    let swap_reserve = match val("--swap-reserve") {
        Some(v) => v.parse::<f64>().ok().filter(|r| (0.0..1.0).contains(r)).ok_or(format!("--swap-reserve は 0〜1 の数で: {v}"))?,
        None => SwapConfig::default().reserve_ratio,
    };
    Ok(Args {
        cmd: a.get(1).cloned().unwrap_or_else(|| "observe".into()),
        root: PathBuf::from(val("--root").unwrap_or_else(|| "/sys/fs/cgroup".into())),
        interval: Duration::from_secs(num("--interval", 5)?.max(1)),
        once: a.iter().any(|x| x == "--once"),
        max_total: num("--max-total-mb", 256)? << 20,
        excluded_ns,
        cfg,
        swap_reserve,
        lend_swap: a.iter().any(|x| x == "--lend-swap"),
        cold_aware: a.iter().any(|x| x == "--cold-aware"),
        cold_age_ms: num("--cold-age-s", 120)? * 1000,
        age_every: Duration::from_secs(num("--age-interval", 60)?.max(1)),
        lru_gen: PathBuf::from(val("--lru-gen").unwrap_or_else(|| "/sys/kernel/debug/lru_gen".into())),
        state: PathBuf::from(val("--state").unwrap_or_else(|| "/run/mem-density/swap-base.tsv".into())),
        meminfo: PathBuf::from(val("--meminfo").unwrap_or_else(|| "/proc/meminfo".into())),
        // ノードの上で直接動かしていて（--root が既定）、systemd が動いているときは systemd 経由で書く。
        // DaemonSet（--root /host/cgroup）では systemctl が無いので、直接書いて、戻されたら書き直す
        systemd: !a.iter().any(|x| x == "--no-systemd")
            && val("--root").is_none()
            && std::path::Path::new("/run/systemd/system").exists(),
        report: a.iter().any(|x| x == "--report"),
        report_every: Duration::from_secs(num("--report-interval", 30)?.max(5)),
    })
}

fn qos(q: CQos) -> Qos {
    match q {
        CQos::Guaranteed => Qos::Guaranteed,
        CQos::Burstable => Qos::Burstable,
        CQos::BestEffort => Qos::BestEffort,
    }
}

fn label(p: &PodCgroup, m: Option<&PodMeta>) -> String {
    match m {
        Some(m) => format!("{}/{}", m.namespace, m.name),
        None => format!("?/{}", &p.uid[..p.uid.len().min(8)]),
    }
}

fn state(p: &PodCgroup, s: &MemorySnapshot, metas: &MetaMap, args: &Args, backing_off: bool) -> PodState {
    let m = metas.get(&p.uid);
    PodState {
        qos: qos(p.qos),
        current: s.current,
        peak: s.peak,
        swap_room: cgroupfs::swap_room(&p.path),
        psi_some: s.pressure.some.avg10,
        opted_out: m.is_some_and(|m| m.opted_out),
        excluded: meta::is_excluded(m, &args.excluded_ns),
        backing_off,
    }
}

/// swap を貸してよいコンテナか：Burstable で、注釈 off・除外する名前空間・分からない Pod ではない。
fn lend_eligible(q: CQos, m: Option<&PodMeta>, excluded_ns: &[String]) -> bool {
    q == CQos::Burstable && !m.is_some_and(|m| m.opted_out) && !meta::is_excluded(m, excluded_ns)
}

/// 貸し出しに使う Pod の PSI some。読めなかった Pod は ∞ にする：その回は貸さないが、
/// 約束済みの余地は貸せる量の勘定に入れる（入力から外すと、その分を数えずに貸しすぎる）。
fn lend_psi(s: Option<&MemorySnapshot>) -> f64 {
    s.map_or(f64::INFINITY, |s| s.pressure.some.avg10)
}

/// 貸した上限をもとの値に戻して、その結果を JSON の1行にする。
/// MGLRU を読んで、コンテナの cgroup のパス → 冷えた無名メモリ（バイト）の表を作る。
/// `age` が true なら、先に（対象のコンテナだけ）老化を促す。読めない・書けないときは、その理由を返す
/// （老化に失敗しても、読んだ分は使う。読めないときは空の表になり、貸し方は PSI だけで決まる）。
/// 返すもの：(パス → 冷えた量, 老化を促したか, 老化の失敗の理由)
type ColdRead = (HashMap<PathBuf, u64>, bool, Option<String>);

fn read_cold(args: &Args, list: &[PodCgroup], age: bool) -> Result<ColdRead, String> {
    let all = cgroupfs::read_lru_gen(&args.lru_gen).map_err(|e| format!("{}: {e}", args.lru_gen.display()))?;
    // 対象のコンテナ（Pod の直下で swap の上限が付いているもの）の、ルートからの相対パス → 絶対パス
    let mut want: HashMap<String, PathBuf> = HashMap::new();
    for p in list {
        for c in cgroupfs::swap_limited_children(&p.path) {
            if let Ok(rel) = c.path.strip_prefix(&args.root) {
                want.insert(format!("/{}", rel.display()), c.path);
            }
        }
    }
    let mut err = None;
    let mut all = all;
    if age {
        let cmds: Vec<String> = all.iter().filter(|g| want.contains_key(&g.path)).flat_map(|g| g.age_commands()).collect();
        if let Err(e) = cgroupfs::lru_gen_age(&args.lru_gen, &cmds) {
            err = Some(format!("老化: {e}"));
        }
        // 老化のあと、もう一度読む
        all = cgroupfs::read_lru_gen(&args.lru_gen).map_err(|e| format!("{}: {e}", args.lru_gen.display()))?;
    }
    let m = all
        .iter()
        // まだ cold_age 分の様子が分かっていないコンテナは入れない（None のまま。冷えた量 0 を「hot」と取り違えない。
        // 起動直後は、冷えた量を使わない救援と同じ貸し方になる）
        .filter(|g| g.observed_ms() >= args.cold_age_ms)
        .filter_map(|g| want.get(&g.path).map(|p| (p.clone(), g.cold_anon_bytes(args.cold_age_ms))))
        .collect();
    Ok((m, age, err))
}

fn restore_line(state: &std::path::Path, root: &std::path::Path, systemd: bool) -> serde_json::Value {
    match lend::restore(state, root, systemd) {
        Ok(n) => serde_json::json!({ "swap_restored": n }),
        Err(e) => serde_json::json!({ "swap_restore_error": e }),
    }
}

fn load_meta() -> MetaMap {
    meta::fetch().unwrap_or_else(|e| {
        eprintln!("注意: Pod の情報を取れませんでした。全 Pod を「分からない」として触りません（{e}）");
        MetaMap::new()
    })
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    // --help は、どのコマンドにつけても使い方を出して終わる（memd run --help で常駐が始まらないように）
    if std::env::args().any(|x| x == "--help" || x == "-h") || args.cmd == "help" {
        out!("{}", USAGE);
        return ExitCode::SUCCESS;
    }
    let cg = CgroupRoot::new(&args.root);
    let result = match args.cmd.as_str() {
        "observe" | "plan" => show(&cg, &args),
        "run" => run(&cg, &args),
        "restore" => lend::restore(&args.state, &args.root, args.systemd).map(|n| out!("{n} 個のコンテナの swap 上限を、もとの値に戻しました")),
        _ => Err("使い方: memd observe|plan|run|restore [--root DIR] （詳しくは agent/README.md）".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn pods(cg: &CgroupRoot, args: &Args) -> Result<Vec<PodCgroup>, String> {
    cg.pods().map_err(|e| format!("cgroup を読めません（{}）: {e}", args.root.display()))
}

/// observe と plan（どちらも読むだけ）
fn show(cg: &CgroupRoot, args: &Args) -> Result<(), String> {
    let node = cg.node_pressure().unwrap_or_default();
    let pods = pods(cg, args)?;
    let metas = load_meta();
    out!("ノード PSI: some {:.2}% / full {:.2}%   Pod 数: {}", node.some.avg10, node.full.avg10, pods.len());
    let plan = args.cmd == "plan";
    if plan {
        out!("{:<36} {:<10} {:>8} {:>7}  判断", "Pod", "QoS", "RAM MB", "PSI%");
    } else {
        out!(
            "{:<36} {:<10} {:>8} {:>8} {:>8} {:>9} {:>8} {:>7}",
            "Pod", "QoS", "RAM MB", "anon", "冷anon", "swap MB", "zswapped", "PSI%"
        );
    }
    let cfg = args.cfg;
    let mut total = 0u64;
    for p in &pods {
        let Ok(s) = snapshot(&p.path) else { continue };
        let name = label(p, metas.get(&p.uid));
        let q = format!("{:?}", p.qos);
        if plan {
            let what = match decide(&cfg, node.full.avg10, &state(p, &s, &metas, args, false)) {
                Decision::Reclaim(b) => {
                    total += b;
                    format!("{:.1} MB 追い出す", b as f64 / MB)
                }
                Decision::Skip(r) => format!("触らない（{r:?}）"),
            };
            out!("{:<36} {:<10} {:>8.1} {:>7.2}  {what}", name, q, s.current as f64 / MB, s.pressure.some.avg10);
        } else {
            out!(
                "{:<36} {:<10} {:>8.1} {:>8.1} {:>8.1} {:>9.1} {:>8.1} {:>7.2}",
                name,
                q,
                s.current as f64 / MB,
                s.stat("anon") as f64 / MB,
                s.stat("inactive_anon") as f64 / MB,
                s.swap_current as f64 / MB,
                s.stat("zswapped") as f64 / MB,
                s.pressure.some.avg10
            );
        }
    }
    if plan {
        out!("合計 {:.1} MB（dry-run：何も書いていません）", total as f64 / MB);
    }
    Ok(())
}

/// 実際に追い出す。interval ごとに「読む → 決める → memory.reclaim に書く」をくり返す。
fn run(cg: &CgroupRoot, args: &Args) -> Result<(), String> {
    let cfg = args.cfg;
    let mut metas = load_meta();
    let mut meta_at = Instant::now();
    let mut backoff: HashMap<String, u32> = HashMap::new();
    stop::install();
    // 貸し出し off で起動したら、前に貸した分（状態ファイルに残っているもの）を戻しておく
    if !args.lend_swap && args.state.exists() {
        out!("{}", restore_line(&args.state, &args.root, args.systemd));
    }
    let mut lender = args.lend_swap.then(|| {
        let c = SwapConfig { pod_psi_target: cfg.pod_psi_target, node_full_stop: cfg.node_full_stop, reserve_ratio: args.swap_reserve, ..SwapConfig::default() };
        lend::Lender::load(c, args.meminfo.clone(), args.state.clone(), args.systemd)
    });
    let mut aged_at: Option<Instant> = None;
    // 段階3：ノードの状態を報告する。準備できない（NODE_NAME が無いなど）なら、始める前に止める
    let mut reporter = if args.report { Some(report::Reporter::new(args.report_every)?) } else { None };
    loop {
        if stop::requested() {
            // 止めるときは、貸した上限をもとの値に戻してから終わる
            if args.lend_swap {
                out!("{}", restore_line(&args.state, &args.root, args.systemd));
            }
            return Ok(());
        }
        let tick = Instant::now();
        if tick.duration_since(meta_at) >= META_REFRESH {
            // 取れなかったときは前の表を使い続ける（新しい Pod は「分からない」ので触らない）
            if let Ok(m) = meta::fetch() {
                metas = m;
            }
            meta_at = tick;
        }
        // ノードの PSI や Pod の一覧が読めない回は、何もしないで次の回へ（読めない＝安全か分からない）
        let (node, list) = match (cg.node_pressure(), pods(cg, args)) {
            (Ok(n), Ok(l)) => (n, l),
            (n, l) => {
                let why = n.err().map(|e| format!("node PSI: {e}")).or(l.err()).unwrap_or_default();
                out!("{}", serde_json::json!({ "skipped_tick": why }));
                if args.once {
                    return Err(why);
                }
                stop::nap(args.interval.saturating_sub(tick.elapsed()));
                continue;
            }
        };
        // MGLRU から、コンテナごとの冷えた量を読む（老化は age_every ごとに促す）
        let mut cold_note = None;
        let cold: HashMap<PathBuf, u64> = if lender.is_some() && args.cold_aware {
            match read_cold(args, &list, aged_at.is_none_or(|t| tick.duration_since(t) >= args.age_every)) {
                Ok((m, aged, err)) => {
                    if aged {
                        aged_at = Some(tick);
                    }
                    cold_note = err;
                    m
                }
                Err(e) => {
                    cold_note = Some(e);
                    HashMap::new()
                }
            }
        } else {
            HashMap::new()
        };
        // 先に swap を貸す（貸した分は、このあとの回収で使える余地になる）
        let lent = lender.as_mut().map(|l| {
            let input: Vec<_> = list
                .iter()
                .map(|p| (p, lend_psi(snapshot(&p.path).ok().as_ref()), lend_eligible(p.qos, metas.get(&p.uid), &args.excluded_ns)))
                .collect();
            l.tick(node.full.avg10, &input, &cold)
        });
        let pod_count = list.len() as u32;
        let (mut asked, mut done, mut acted, mut failed) = (0u64, 0u64, 0u32, 0u32);
        let mut skips: HashMap<String, u32> = HashMap::new();
        for p in list {
            let Ok(s) = snapshot(&p.path) else { continue };
            let left = backoff.get(&p.uid).copied().unwrap_or(0);
            if left > 0 {
                backoff.insert(p.uid.clone(), left - 1);
            }
            match decide(&cfg, node.full.avg10, &state(&p, &s, &metas, args, left > 0)) {
                Decision::Reclaim(b) => {
                    // 1回の合計にも上限をかける（たくさんの Pod を一度に追い出してノードを苦しめない）
                    let b = b.min(args.max_total.saturating_sub(asked));
                    if b == 0 {
                        *skips.entry("TickBudget".into()).or_default() += 1;
                        continue;
                    }
                    asked += b;
                    acted += 1;
                    match reclaim(&p.path, b) {
                        Ok(()) => done += b,
                        // EAGAIN など：減らしきれなかった（swap の上限に届いた等）。しばらく休ませる
                        Err(_) => {
                            failed += 1;
                            backoff.insert(p.uid.clone(), BACKOFF_TICKS);
                        }
                    }
                }
                Decision::Skip(r) => *skips.entry(format!("{r:?}")).or_default() += 1,
            }
        }
        let t = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
        let mut line = serde_json::json!({
            "t": (t * 10.0).round() / 10.0,
            "node_psi_some": node.some.avg10, "node_psi_full": node.full.avg10,
            "pods_acted": acted, "pods_failed": failed,
            "asked_mb": (asked as f64 / MB * 10.0).round() / 10.0,
            "reclaimed_mb": (done as f64 / MB * 10.0).round() / 10.0,
            "skips": skips,
            "took_ms": tick.elapsed().as_millis() as u64,
        });
        let (lent_b, lent_used_b) = match &lent {
            Some(Ok(l)) => (l.lent, l.lent_used),
            _ => (0, 0),
        };
        match lent {
            Some(Ok(l)) => {
                line["swap_lent_mb"] = ((l.lent as f64 / MB * 10.0).round() / 10.0).into();
                line["swap_lent_used_mb"] = ((l.lent_used as f64 / MB * 10.0).round() / 10.0).into();
                line["swap_raised"] = l.raised.into();
                line["swap_lowered"] = l.lowered.into();
                line["swap_failed"] = l.failed.into();
                line["swap_reverted"] = l.reverted.into();
                if let Some(e) = l.state_error {
                    line["swap_state_error"] = e.into();
                }
            }
            Some(Err(e)) => line["swap_lend_error"] = e.into(),
            None => {}
        }
        if args.cold_aware && lender.is_some() {
            line["cold_known"] = cold.len().into();
            line["cold_mb"] = ((cold.values().sum::<u64>() as f64 / MB * 10.0).round() / 10.0).into();
            if let Some(e) = cold_note {
                line["cold_error"] = e.into();
            }
        }
        if let Some(r) = reporter.as_mut().filter(|r| args.once || r.due(tick)) {
            let res = cgroupfs::node_swap(&args.meminfo)
                .and_then(|(st, sf)| Ok((report::mem_total_available(&args.meminfo)?, st, sf)))
                .map_err(|e| format!("meminfo: {e}"))
                .and_then(|((mt, ma), st, sf)| {
                    let i = report::Inputs {
                        mem_total: mt,
                        mem_available: ma,
                        swap_total: st,
                        swap_free: sf,
                        lend_swap: args.lend_swap,
                        lent: lent_b,
                        lent_used: lent_used_b,
                        psi_some: node.some.avg10,
                        psi_full: node.full.avg10,
                        pods: pod_count,
                        now: t as u64,
                    };
                    r.send(report::build_spec(&r.node, &i))
                });
            match res {
                Ok(()) => line["reported"] = true.into(),
                Err(e) => line["report_error"] = e.into(),
            }
        }
        out!("{line}");
        if args.once {
            return Ok(());
        }
        stop::nap(args.interval.saturating_sub(tick.elapsed()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pm(ns: &str, opted_out: bool) -> PodMeta {
        PodMeta { namespace: ns.into(), name: "p".into(), opted_out }
    }

    #[test]
    fn lends_only_to_known_burstable_pods_not_opted_out_or_excluded() {
        let ex = vec!["kube-system".to_string()];
        assert!(lend_eligible(CQos::Burstable, Some(&pm("bench", false)), &ex));
        assert!(!lend_eligible(CQos::Burstable, Some(&pm("bench", true)), &ex)); // 注釈 off
        assert!(!lend_eligible(CQos::Burstable, Some(&pm("kube-system", false)), &ex)); // 除外
        assert!(!lend_eligible(CQos::Burstable, None, &ex)); // 分からない Pod
        assert!(!lend_eligible(CQos::Guaranteed, Some(&pm("bench", false)), &ex));
    }

    #[test]
    fn unreadable_pod_is_never_lent_to() {
        assert_eq!(lend_psi(None), f64::INFINITY);
        assert!(lend_psi(None) >= SwapConfig::default().pod_psi_target);
    }
}
