//! cgroup v2 のファイルを読み書きする小さなライブラリ。
//!
//! Linux は「プロセスのグループ（cgroup）」ごとに、メモリの使用量や上限を
//! `/sys/fs/cgroup/...` の下の**ただのテキストファイル**として見せている。
//! Kubernetes も結局はここに数字を書いているだけなので、私たちも同じファイルを読む。
//!
//! 依存クレートなし（標準ライブラリだけ）。テストでは本物の `/sys/fs/cgroup` の代わりに
//! 一時ディレクトリに同じ形のファイルを置いて試す。

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// `memory.pressure` / `/proc/pressure/memory` の1行分（some か full）。
/// avg10 は「直近10秒のうち、メモリ待ちで止まっていた時間の割合（%）」。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PressureLine {
    pub avg10: f64,
    pub avg60: f64,
    pub avg300: f64,
    /// 起動してからの合計の待ち時間（マイクロ秒）
    pub total_us: u64,
}

/// PSI（Pressure Stall Information）。
/// some = 1つ以上のプロセスが待たされていた / full = 全員が待たされていた。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Pressure {
    pub some: PressureLine,
    pub full: PressureLine,
}

/// `some avg10=0.00 avg60=0.00 avg300=0.00 total=0` 形式を読む。
pub fn parse_pressure(text: &str) -> Pressure {
    let mut p = Pressure::default();
    for line in text.lines() {
        let mut it = line.split_whitespace();
        let kind = it.next().unwrap_or("");
        let mut l = PressureLine::default();
        for kv in it {
            if let Some((k, v)) = kv.split_once('=') {
                match k {
                    "avg10" => l.avg10 = v.parse().unwrap_or(0.0),
                    "avg60" => l.avg60 = v.parse().unwrap_or(0.0),
                    "avg300" => l.avg300 = v.parse().unwrap_or(0.0),
                    "total" => l.total_us = v.parse().unwrap_or(0),
                    _ => {}
                }
            }
        }
        match kind {
            "some" => p.some = l,
            "full" => p.full = l,
            _ => {}
        }
    }
    p
}

/// `memory.stat` の `名前 数字` の行を読み、名前→数字の表にする。
pub fn parse_kv(text: &str) -> HashMap<String, u64> {
    text.lines()
        .filter_map(|l| {
            let (k, v) = l.split_once(' ')?;
            Some((k.to_string(), v.trim().parse().ok()?))
        })
        .collect()
}

/// `memory.max` などの値。`max` は「上限なし」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    Max,
    Bytes(u64),
}

pub fn parse_limit(text: &str) -> Option<Limit> {
    let t = text.trim();
    if t == "max" {
        Some(Limit::Max)
    } else {
        t.parse().ok().map(Limit::Bytes)
    }
}

/// Pod の QoS クラス（cgroup のフォルダ名から分かる）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Qos {
    Guaranteed,
    Burstable,
    BestEffort,
}

/// 1つの Pod の cgroup。
#[derive(Debug, Clone, PartialEq)]
pub struct PodCgroup {
    /// Pod の UID（ハイフン区切りに戻したもの）
    pub uid: String,
    pub qos: Qos,
    pub path: PathBuf,
}

/// フォルダ名から Pod の UID と QoS を読み取る。
/// systemd 方式: `kubepods-burstable-pod1234_5678.slice` / `kubepods-pod1234_5678.slice`（Guaranteed）
/// cgroupfs 方式: `pod1234-5678`（親フォルダが burstable / besteffort）
fn pod_from_dir_name(name: &str, parent: &str) -> Option<(String, Qos)> {
    if let Some(rest) = name.strip_suffix(".slice") {
        let (qos, uid) = if let Some(u) = rest.strip_prefix("kubepods-burstable-pod") {
            (Qos::Burstable, u)
        } else if let Some(u) = rest.strip_prefix("kubepods-besteffort-pod") {
            (Qos::BestEffort, u)
        } else {
            (Qos::Guaranteed, rest.strip_prefix("kubepods-pod")?)
        };
        return Some((uid.replace('_', "-"), qos));
    }
    let uid = name.strip_prefix("pod")?;
    let qos = match parent {
        "burstable" => Qos::Burstable,
        "besteffort" => Qos::BestEffort,
        _ => Qos::Guaranteed,
    };
    Some((uid.to_string(), qos))
}

/// cgroup のルート（ふつうは `/sys/fs/cgroup`）。テストでは一時ディレクトリを渡す。
#[derive(Debug, Clone)]
pub struct CgroupRoot {
    pub root: PathBuf,
}

impl CgroupRoot {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// kubepods の下を探して、すべての Pod の cgroup を返す。
    pub fn pods(&self) -> io::Result<Vec<PodCgroup>> {
        let mut out = Vec::new();
        for top in ["kubepods.slice", "kubepods"] {
            let p = self.root.join(top);
            if p.is_dir() {
                walk(&p, 0, &mut out)?;
            }
        }
        out.sort_by(|a, b| a.uid.cmp(&b.uid));
        Ok(out)
    }

    /// ノード全体の PSI（`/proc/pressure/memory` に相当する、ルート cgroup の memory.pressure）。
    pub fn node_pressure(&self) -> io::Result<Pressure> {
        Ok(parse_pressure(&fs::read_to_string(self.root.join("memory.pressure"))?))
    }
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<PodCgroup>) -> io::Result<()> {
    if depth > 3 {
        return Ok(());
    }
    let parent = dir.file_name().and_then(|s| s.to_str()).unwrap_or("");
    for e in fs::read_dir(dir)? {
        let e = e?;
        if !e.file_type()?.is_dir() {
            continue;
        }
        let name = e.file_name().to_string_lossy().to_string();
        if let Some((uid, qos)) = pod_from_dir_name(&name, parent) {
            out.push(PodCgroup { uid, qos, path: e.path() });
        } else {
            walk(&e.path(), depth + 1, out)?;
        }
    }
    Ok(())
}

/// ある時点での、1つの cgroup のメモリの様子。
#[derive(Debug, Clone, Default)]
pub struct MemorySnapshot {
    /// 今 RAM で使っている量（memory.current）
    pub current: u64,
    /// swap に出ている量（memory.swap.current）。zswap の中の分も含む
    pub swap_current: u64,
    /// これまでで一番多く RAM を使ったときの量（memory.peak、カーネル 5.19 以降。無ければ 0）
    pub peak: u64,
    pub max: Option<Limit>,
    pub swap_max: Option<Limit>,
    /// memory.stat の中身（anon, inactive_anon, zswap, zswapped, workingset_refault_anon など）
    pub stat: HashMap<String, u64>,
    pub pressure: Pressure,
}

impl MemorySnapshot {
    pub fn stat(&self, key: &str) -> u64 {
        self.stat.get(key).copied().unwrap_or(0)
    }
}

fn read_u64(p: &Path) -> u64 {
    fs::read_to_string(p).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0)
}

/// cgroup のフォルダから、メモリ関係のファイルをまとめて読む。
pub fn snapshot(cg: &Path) -> io::Result<MemorySnapshot> {
    Ok(MemorySnapshot {
        current: read_u64(&cg.join("memory.current")),
        swap_current: read_u64(&cg.join("memory.swap.current")),
        peak: read_u64(&cg.join("memory.peak")),
        max: fs::read_to_string(cg.join("memory.max")).ok().and_then(|s| parse_limit(&s)),
        swap_max: fs::read_to_string(cg.join("memory.swap.max")).ok().and_then(|s| parse_limit(&s)),
        stat: parse_kv(&fs::read_to_string(cg.join("memory.stat"))?),
        pressure: parse_pressure(&fs::read_to_string(cg.join("memory.pressure")).unwrap_or_default()),
    })
}

/// この cgroup と、その直下の子（コンテナ）の中で、swap にまだ出せる量。
/// LimitedSwap は swap の上限を Pod ではなく**コンテナの cgroup** に付けるので、子も見る。
/// 上限が付いている所だけ「上限 − 使用量」を足す（pause コンテナなど上限なしは数えない）。
/// どこにも上限が無ければ None（＝swap の上限なし）。
pub fn swap_room(cg: &Path) -> Option<u64> {
    let room = |d: &Path| match fs::read_to_string(d.join("memory.swap.max")).ok().and_then(|s| parse_limit(&s)) {
        Some(Limit::Bytes(m)) => Some(m.saturating_sub(read_u64(&d.join("memory.swap.current")))),
        _ => None,
    };
    if let Some(r) = room(cg) {
        return Some(r);
    }
    let mut total: Option<u64> = None;
    for e in fs::read_dir(cg).ok()?.flatten() {
        if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            if let Some(r) = room(&e.path()) {
                total = Some(total.unwrap_or(0) + r);
            }
        }
    }
    total
}


/// swap の上限が数字で付いている、直下の子（コンテナ）の cgroup。
#[derive(Debug, Clone, PartialEq)]
pub struct SwapLimited {
    pub path: PathBuf,
    /// memory.swap.max
    pub max: u64,
    /// memory.swap.current
    pub current: u64,
}

/// Pod の cgroup の直下で、swap の上限が数字で付いているコンテナを集める。
/// pause コンテナなど上限なし（max）のものは入れない。
pub fn swap_limited_children(pod: &Path) -> Vec<SwapLimited> {
    let mut v = Vec::new();
    let Ok(rd) = fs::read_dir(pod) else { return v };
    for e in rd.flatten() {
        if !e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let d = e.path();
        if let Some(Limit::Bytes(max)) = fs::read_to_string(d.join("memory.swap.max")).ok().and_then(|s| parse_limit(&s)) {
            v.push(SwapLimited { current: read_u64(&d.join("memory.swap.current")), path: d, max });
        }
    }
    v.sort_by(|a, b| a.path.cmp(&b.path));
    v
}

/// コンテナの swap の上限を書き換える（memory.swap.max）。
pub fn set_swap_max(cg: &Path, bytes: u64) -> io::Result<()> {
    fs::write(cg.join("memory.swap.max"), format!("{bytes}"))
}

/// /proc/meminfo から、ノード全体の swap の量と空き（バイト）を読む。
pub fn node_swap(meminfo: &Path) -> io::Result<(u64, u64)> {
    let t = fs::read_to_string(meminfo)?;
    let kb = |k: &str| {
        t.lines()
            .find_map(|l| l.strip_prefix(k)?.trim().strip_suffix("kB")?.trim().parse::<u64>().ok())
            .map(|v| v * 1024)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, format!("{k} がありません")))
    };
    Ok((kb("SwapTotal:")?, kb("SwapFree:")?))
}

/// MGLRU（`/sys/kernel/debug/lru_gen`）の、1つの世代の行。
#[derive(Debug, Clone, PartialEq)]
pub struct LruGenLine {
    /// 世代番号
    pub seq: u64,
    /// その世代ができてからの経過時間（ミリ秒）
    pub age_ms: u64,
    pub anon: u64,
    pub file: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LruNode {
    pub node: u32,
    /// 古い世代から新しい世代の順
    pub gens: Vec<LruGenLine>,
}

/// 1つの cgroup（memcg）の MGLRU の様子。
#[derive(Debug, Clone, PartialEq)]
pub struct LruGen {
    pub memcg: u64,
    /// cgroup のルートからの相対パス（例：`/kubepods.slice/.../cri-containerd-xxx.scope`）
    pub path: String,
    pub nodes: Vec<LruNode>,
}

impl LruGen {
    /// `min_age_ms` 以上触られていない世代にある無名メモリの量（バイト）。
    /// 世代の経過時間は「その世代が作られてから」なので、老化を促した間隔で「何秒触られていないか」が決まる。
    pub fn cold_anon_bytes(&self, min_age_ms: u64) -> u64 {
        let pages: u64 = self.nodes.iter().flat_map(|n| &n.gens).filter(|g| g.age_ms >= min_age_ms).map(|g| g.anon).sum();
        pages * 4096
    }

    /// いちばん古い世代の経過時間（ミリ秒）。この cgroup について、どれだけ前から様子が分かっているか。
    /// これが `cold_age` に届いていないと、「冷えた量が 0」は「まだ分からない」であって「ぜんぶ hot」ではない
    pub fn observed_ms(&self) -> u64 {
        self.nodes.iter().flat_map(|n| &n.gens).map(|g| g.age_ms).max().unwrap_or(0)
    }

    /// 老化を促すコマンド（ノードごと）。一番新しい世代の番号を指す。
    /// `+ <memcg ID> <node> <最新の世代番号> 1`（最後の 1 は、無名メモリも対象にする）
    pub fn age_commands(&self) -> Vec<String> {
        self.nodes
            .iter()
            .filter_map(|n| Some(format!("+ {} {} {} 1", self.memcg, n.node, n.gens.last()?.seq)))
            .collect()
    }
}

/// `lru_gen` の中身を読み解く。形式：
/// ```text
/// memcg  <ID> <パス>
///  node  <番号>
///        <世代> <経過ms> <anon ページ数> <file ページ数>
/// ```
pub fn parse_lru_gen(text: &str) -> Vec<LruGen> {
    let mut out: Vec<LruGen> = Vec::new();
    for l in text.lines() {
        let t: Vec<&str> = l.split_whitespace().collect();
        match t.as_slice() {
            ["memcg", id, path @ ..] => {
                if let Ok(memcg) = id.parse() {
                    out.push(LruGen { memcg, path: path.join(" "), nodes: Vec::new() });
                }
            }
            ["node", n] => {
                if let (Some(g), Ok(node)) = (out.last_mut(), n.parse()) {
                    g.nodes.push(LruNode { node, gens: Vec::new() });
                }
            }
            [seq, age, anon, file, ..] => {
                let nums: Option<Vec<u64>> = [seq, age, anon, file].iter().map(|x| x.parse().ok()).collect();
                if let (Some(v), Some(node)) = (nums, out.last_mut().and_then(|g| g.nodes.last_mut())) {
                    node.gens.push(LruGenLine { seq: v[0], age_ms: v[1], anon: v[2], file: v[3] });
                }
            }
            _ => {}
        }
    }
    out
}

pub fn read_lru_gen(path: &Path) -> io::Result<Vec<LruGen>> {
    Ok(parse_lru_gen(&fs::read_to_string(path)?))
}

/// 老化を促すコマンドを書く。1行ずつ書き、1つでも失敗したら最初のエラーを返す（残りも試す）。
pub fn lru_gen_age(path: &Path, cmds: &[String]) -> io::Result<()> {
    let mut first = None;
    for c in cmds {
        if let Err(e) = fs::write(path, c) {
            first.get_or_insert(e);
        }
    }
    first.map_or(Ok(()), Err)
}

/// `memory.reclaim` に書いて、この cgroup から `bytes` バイト分の冷えたメモリを追い出すようカーネルに頼む。
/// 追い出された無名メモリは zswap → swap へ行く。カーネル 5.19 以降。
/// （段階1ではまず dry-run で使い、実際に書くのはベンチマークで安全を確かめてから）
pub fn reclaim(cg: &Path, bytes: u64) -> io::Result<()> {
    fs::write(cg.join("memory.reclaim"), format!("{bytes}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("cgroupfs-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn pressure_is_parsed() {
        let p = parse_pressure(
            "some avg10=4.82 avg60=1.00 avg300=0.20 total=8811\nfull avg10=2.50 avg60=0.50 avg300=0.10 total=3779\n",
        );
        assert_eq!(p.some.avg10, 4.82);
        assert_eq!(p.full.total_us, 3779);
    }

    #[test]
    fn swap_room_reads_container_children() {
        let r = tmpdir("swaproom");
        let pod = r.join("pod");
        let app = pod.join("cri-containerd-app.scope");
        let pause = pod.join("cri-containerd-pause.scope");
        fs::create_dir_all(&app).unwrap();
        fs::create_dir_all(&pause).unwrap();
        fs::write(pod.join("memory.swap.max"), "max\n").unwrap();
        fs::write(app.join("memory.swap.max"), "104857600\n").unwrap();
        fs::write(app.join("memory.swap.current"), "94371840\n").unwrap();
        fs::write(pause.join("memory.swap.max"), "max\n").unwrap();
        assert_eq!(swap_room(&pod), Some(10 << 20));
        fs::write(app.join("memory.swap.max"), "max\n").unwrap();
        assert_eq!(swap_room(&pod), None);
    }

    #[test]
    fn limit_max_and_bytes() {
        assert_eq!(parse_limit("max\n"), Some(Limit::Max));
        assert_eq!(parse_limit("575668224\n"), Some(Limit::Bytes(575_668_224)));
    }

    #[test]
    fn finds_pods_systemd_layout() {
        let r = tmpdir("systemd");
        let b = r.join("kubepods.slice/kubepods-burstable.slice/kubepods-burstable-podaa_bb.slice");
        let g = r.join("kubepods.slice/kubepods-podcc_dd.slice");
        fs::create_dir_all(&b).unwrap();
        fs::create_dir_all(&g).unwrap();
        let pods = CgroupRoot::new(&r).pods().unwrap();
        assert_eq!(pods.len(), 2);
        assert_eq!(pods[0].uid, "aa-bb");
        assert_eq!(pods[0].qos, Qos::Burstable);
        assert_eq!(pods[1].qos, Qos::Guaranteed);
    }

    #[test]
    fn finds_pods_cgroupfs_layout() {
        let r = tmpdir("cgroupfs");
        fs::create_dir_all(r.join("kubepods/besteffort/pod1234")).unwrap();
        let pods = CgroupRoot::new(&r).pods().unwrap();
        assert_eq!(pods[0].uid, "1234");
        assert_eq!(pods[0].qos, Qos::BestEffort);
    }

    #[test]
    fn snapshot_reads_files() {
        let d = tmpdir("snap");
        fs::write(d.join("memory.current"), "1048576\n").unwrap();
        fs::write(d.join("memory.swap.current"), "0\n").unwrap();
        fs::write(d.join("memory.max"), "max\n").unwrap();
        fs::write(d.join("memory.stat"), "anon 900000\ninactive_anon 600000\nzswapped 0\n").unwrap();
        fs::write(d.join("memory.pressure"), "some avg10=0.10 avg60=0 avg300=0 total=1\nfull avg10=0 avg60=0 avg300=0 total=0\n").unwrap();
        let s = snapshot(&d).unwrap();
        assert_eq!(s.current, 1_048_576);
        assert_eq!(s.max, Some(Limit::Max));
        assert_eq!(s.stat("inactive_anon"), 600_000);
        assert_eq!(s.pressure.some.avg10, 0.10);
    }

    #[test]
    fn swap_children_and_meminfo() {
        let r = tmpdir("swapkids");
        let app = r.join("cri-containerd-app.scope");
        let pause = r.join("cri-containerd-pause.scope");
        fs::create_dir_all(&app).unwrap();
        fs::create_dir_all(&pause).unwrap();
        fs::write(app.join("memory.swap.max"), "104857600\n").unwrap();
        fs::write(app.join("memory.swap.current"), "1048576\n").unwrap();
        fs::write(pause.join("memory.swap.max"), "max\n").unwrap();
        let v = swap_limited_children(&r);
        assert_eq!(v.len(), 1);
        assert_eq!((v[0].max, v[0].current), (100 << 20, 1 << 20));
        set_swap_max(&app, 200 << 20).unwrap();
        assert_eq!(swap_limited_children(&r)[0].max, 200 << 20);
        let m = r.join("meminfo");
        fs::write(&m, "MemTotal:        3900000 kB\nSwapTotal:       4194300 kB\nSwapFree:        1048576 kB\n").unwrap();
        assert_eq!(node_swap(&m).unwrap(), (4194300 * 1024, 1 << 30));
    }

    #[test]
    fn lru_gen_is_parsed_and_cold_is_summed() {
        let t = "memcg     1 /\\n node     0\\n          0       100        10         5\\nmemcg    42 /kubepods.slice/x/cri-containerd-a.scope\\n node     0\\n          3    440000      37443         0\\n          4    120000         10         0\\n          5     60000       9733         0\\n          6         0          0         0\\n".replace("\\n", "\n");
        let v = parse_lru_gen(&t);
        assert_eq!(v.len(), 2);
        let c = &v[1];
        assert_eq!((c.memcg, c.path.as_str()), (42, "/kubepods.slice/x/cri-containerd-a.scope"));
        // 120秒以上：世代3と4
        assert_eq!(c.cold_anon_bytes(120_000), (37443 + 10) * 4096);
        assert_eq!(c.cold_anon_bytes(500_000), 0);
        assert_eq!(c.age_commands(), vec!["+ 42 0 6 1".to_string()]);
        assert_eq!(c.observed_ms(), 440_000);
    }
}
