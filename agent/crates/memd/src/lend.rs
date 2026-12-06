//! 段階2：余っている swap をコンテナに貸し出す（ADR-0011）。
//!
//! kubelet が最初に付けた上限（もとの値）を覚えておくため、状態ファイルに書き残す。
//! memd が再起動しても、貸した分を「もとの値」と取り違えないようにするため。
//! 形式は1行に「もとの値（バイト）<TAB>コンテナの cgroup のパス」。

use cgroupfs::{set_swap_max, swap_limited_children, PodCgroup};
use policy::{swap_plan, NodeSwap, SwapBox, SwapConfig};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// 1回分の結果（ログ用）。
#[derive(Debug, Default)]
pub struct LendTick {
    /// 貸している合計（上限 − もとの値 の合計、バイト）
    pub lent: u64,
    pub raised: u32,
    pub lowered: u32,
    pub failed: u32,
}

pub struct Lender {
    pub cfg: SwapConfig,
    meminfo: PathBuf,
    state: PathBuf,
    base: HashMap<PathBuf, u64>,
}

impl Lender {
    pub fn load(cfg: SwapConfig, meminfo: PathBuf, state: PathBuf) -> Self {
        let base = read_state(&state);
        Self { cfg, meminfo, state, base }
    }

    /// pods：(Pod, その Pod の PSI some, 貸し出しの対象か)
    pub fn tick(&mut self, node_psi_full: f64, pods: &[(&PodCgroup, f64, bool)]) -> Result<LendTick, String> {
        let (total, free) = cgroupfs::node_swap(&self.meminfo).map_err(|e| format!("meminfo: {e}"))?;
        let mut paths = Vec::new();
        let mut boxes = Vec::new();
        for (p, psi, eligible) in pods {
            for c in swap_limited_children(&p.path) {
                // 初めて見たコンテナは、今の上限を「もとの値」として覚える
                let base = *self.base.entry(c.path.clone()).or_insert(c.max);
                boxes.push(SwapBox { base, max: c.max, current: c.current, psi_some: *psi, eligible: *eligible });
                paths.push(c.path);
            }
        }
        // もう無いコンテナは忘れる
        self.base.retain(|k, _| paths.contains(k));
        let next = swap_plan(&self.cfg, node_psi_full, NodeSwap { total, free }, &boxes);
        let mut t = LendTick::default();
        for ((path, b), &m) in paths.iter().zip(&boxes).zip(&next) {
            let mut now = b.max;
            if m != b.max {
                match set_swap_max(path, m) {
                    Ok(()) => {
                        if m > b.max { t.raised += 1 } else { t.lowered += 1 }
                        now = m;
                    }
                    Err(_) => t.failed += 1,
                }
            }
            t.lent += now.saturating_sub(b.base);
        }
        write_state(&self.state, &self.base);
        Ok(t)
    }
}

/// 貸した上限をすべて、もとの値に戻す（`memd restore`）。戻した数を返す。
pub fn restore(state: &Path) -> Result<u32, String> {
    let base = read_state(state);
    let mut n = 0;
    for (path, b) in &base {
        if path.exists() {
            set_swap_max(path, *b).map_err(|e| format!("{}: {e}", path.display()))?;
            n += 1;
        }
    }
    Ok(n)
}

fn read_state(p: &Path) -> HashMap<PathBuf, u64> {
    fs::read_to_string(p)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let (b, path) = l.split_once('\t')?;
            Some((PathBuf::from(path), b.parse().ok()?))
        })
        .collect()
}

fn write_state(p: &Path, m: &HashMap<PathBuf, u64>) {
    if let Some(d) = p.parent() {
        let _ = fs::create_dir_all(d);
    }
    let body: String = m.iter().map(|(k, v)| format!("{v}\t{}\n", k.display())).collect();
    // 書きかけで壊れないよう、別名で書いてから置き換える
    let tmp = p.with_extension("tmp");
    if fs::write(&tmp, body).is_ok() {
        let _ = fs::rename(&tmp, p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgroupfs::Qos;

    #[test]
    fn lends_remembers_base_and_restores() {
        let r = std::env::temp_dir().join(format!("memd-lend-{}", std::process::id()));
        let _ = fs::remove_dir_all(&r);
        let pod = r.join("pod");
        let app = pod.join("cri-containerd-app.scope");
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("memory.swap.max"), format!("{}", 100u64 << 20)).unwrap();
        fs::write(app.join("memory.swap.current"), format!("{}", 99u64 << 20)).unwrap();
        let mi = r.join("meminfo");
        fs::write(&mi, "SwapTotal: 4194304 kB\nSwapFree: 1433600 kB\n").unwrap();
        let state = r.join("state/base.tsv");
        let p = PodCgroup { uid: "u".into(), qos: Qos::Burstable, path: pod.clone() };

        let mut l = Lender::load(SwapConfig::default(), mi.clone(), state.clone());
        let t = l.tick(0.0, &[(&p, 0.0, true)]).unwrap();
        assert_eq!((t.raised, t.lent), (1, 16 << 20));
        assert_eq!(fs::read_to_string(app.join("memory.swap.max")).unwrap(), format!("{}", 116u64 << 20));

        // 再起動しても、もとの値は 100MB のまま
        let mut l = Lender::load(SwapConfig::default(), mi, state.clone());
        let t = l.tick(0.0, &[(&p, 0.0, true)]).unwrap();
        assert_eq!(t.lent, 32 << 20); // 使用 99・上限 116 は余地 17MB で満杯扱い → もう 16MB 貸す
        assert_eq!(restore(&state).unwrap(), 1);
        assert_eq!(fs::read_to_string(app.join("memory.swap.max")).unwrap(), format!("{}", 100u64 << 20));
    }
}
