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
    /// 状態ファイルを書けなかったとき、その理由。書けない回は上限を広げない（返すだけ）
    pub state_error: Option<String>,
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
        // もう無いコンテナだけを忘れる。この回に読めなかった Pod のコンテナは、
        // cgroup が残っている限り覚えておく（忘れると、貸した後の上限を「もとの値」と取り違える）
        self.base.retain(|k, _| paths.contains(k) || k.exists());
        let mut next = swap_plan(&self.cfg, node_psi_full, NodeSwap { total, free }, &boxes);
        let mut t = LendTick::default();
        // 上限を広げる前に、もとの値を書き残す。書けない回は広げない（途中で落ちても取り違えないため）
        if let Err(e) = write_state(&self.state, &self.base) {
            t.state_error = Some(format!("{}: {e}", self.state.display()));
            for (m, b) in next.iter_mut().zip(&boxes) {
                *m = (*m).min(b.max);
            }
        }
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
        Ok(t)
    }
}

/// 貸した上限をすべて、もとの値に戻す（`memd restore`、memd の終了時、貸し出し off での起動時）。
/// 1つ失敗しても残りは戻す。戻せなかったものだけを状態ファイルに残し、全部戻せたら状態ファイルを消す。
/// 書くのは root（cgroup の根）の下のコンテナだけ。それ以外の行は書かずに捨てて、エラーで知らせる。
/// 戻した数を返す。戻せなかったものがあれば、その一覧をエラーで返す。
pub fn restore(state: &Path, root: &Path) -> Result<u32, String> {
    let base = read_state(state);
    let mut n = 0;
    let mut left = HashMap::new();
    let mut errs = Vec::new();
    for (path, b) in base {
        if !under(&path, root) {
            errs.push(format!("{}: {} の下ではないので書きません", path.display(), root.display()));
            continue;
        }
        if !path.exists() {
            continue; // もう無いコンテナ
        }
        match set_swap_max(&path, b) {
            Ok(()) => n += 1,
            Err(e) => {
                errs.push(format!("{}: {e}", path.display()));
                left.insert(path, b);
            }
        }
    }
    let kept = if left.is_empty() {
        match fs::remove_file(state) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    } else {
        write_state(state, &left)
    };
    if let Err(e) = kept {
        errs.push(format!("状態ファイル {}: {e}", state.display()));
    }
    if errs.is_empty() {
        Ok(n)
    } else {
        Err(format!("{n} 個は戻しましたが、戻せなかったものがあります: {}", errs.join("; ")))
    }
}

/// path が root の下にあるか（`..` を含むものは下とみなさない）。
fn under(path: &Path, root: &Path) -> bool {
    path.starts_with(root) && path != root && !path.components().any(|c| c == std::path::Component::ParentDir)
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

fn write_state(p: &Path, m: &HashMap<PathBuf, u64>) -> std::io::Result<()> {
    if let Some(d) = p.parent() {
        fs::create_dir_all(d)?;
    }
    let body: String = m.iter().map(|(k, v)| format!("{v}\t{}\n", k.display())).collect();
    // 書きかけで壊れないよう、別名で書いてから置き換える
    let tmp = p.with_extension("tmp");
    fs::write(&tmp, body)?;
    fs::rename(&tmp, p)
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
        assert_eq!(restore(&state, &r).unwrap(), 1);
        assert_eq!(fs::read_to_string(app.join("memory.swap.max")).unwrap(), format!("{}", 100u64 << 20));
    }

    fn setup(name: &str, max_mb: u64, cur_mb: u64) -> (PathBuf, PathBuf, PathBuf) {
        let r = std::env::temp_dir().join(format!("memd-lend-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&r);
        let app = r.join("pod/cri-containerd-app.scope");
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("memory.swap.max"), format!("{}", max_mb << 20)).unwrap();
        fs::write(app.join("memory.swap.current"), format!("{}", cur_mb << 20)).unwrap();
        fs::write(r.join("meminfo"), "SwapTotal: 4194304 kB\nSwapFree: 1433600 kB\n").unwrap();
        (r.clone(), r.join("pod"), app)
    }

    fn max_of(c: &Path) -> u64 {
        fs::read_to_string(c.join("memory.swap.max")).unwrap().trim().parse().unwrap()
    }

    #[test]
    fn keeps_base_for_pods_skipped_in_a_tick() {
        let (r, pod, app) = setup("skip", 100, 99);
        let p = PodCgroup { uid: "u".into(), qos: Qos::Burstable, path: pod };
        let state = r.join("base.tsv");
        let mut l = Lender::load(SwapConfig::default(), r.join("meminfo"), state.clone());
        l.tick(0.0, &[(&p, 0.0, true)]).unwrap();
        assert_eq!(max_of(&app), 116 << 20);
        // この回は Pod を読めなかった（一覧に入らなかった）。それでも、もとの値は忘れない
        l.tick(0.0, &[]).unwrap();
        assert_eq!(read_state(&state).get(&app), Some(&(100u64 << 20)));
        let t = l.tick(0.0, &[(&p, 0.0, true)]).unwrap();
        assert_eq!(t.lent, 32 << 20);
        // コンテナが消えたら忘れる
        fs::remove_dir_all(r.join("pod")).unwrap();
        l.tick(0.0, &[]).unwrap();
        assert!(read_state(&state).is_empty());
    }

    #[test]
    fn does_not_raise_when_state_cannot_be_written() {
        let (r, pod, app) = setup("nostate", 100, 99);
        let p = PodCgroup { uid: "u".into(), qos: Qos::Burstable, path: pod };
        fs::write(r.join("not-a-dir"), "").unwrap();
        let state = r.join("not-a-dir/base.tsv");
        let mut l = Lender::load(SwapConfig::default(), r.join("meminfo"), state);
        let t = l.tick(0.0, &[(&p, 0.0, true)]).unwrap();
        assert!(t.state_error.is_some());
        assert_eq!((t.raised, t.lent), (0, 0));
        assert_eq!(max_of(&app), 100 << 20);
    }

    #[test]
    fn restore_keeps_going_after_a_failure() {
        let (r, _pod, app) = setup("partial", 116, 99);
        // memory.swap.max がディレクトリなので書けないコンテナ
        let bad = r.join("pod/cri-containerd-bad.scope");
        fs::create_dir_all(bad.join("memory.swap.max")).unwrap();
        let state = r.join("base.tsv");
        let m: HashMap<PathBuf, u64> = [(bad.clone(), 100u64 << 20), (app.clone(), 100u64 << 20)].into();
        write_state(&state, &m).unwrap();
        let e = restore(&state, &r).unwrap_err();
        assert!(e.contains("1 個は戻しました"), "{e}");
        assert_eq!(max_of(&app), 100 << 20);
        // 戻せなかったものだけが状態ファイルに残る
        assert_eq!(read_state(&state).into_keys().collect::<Vec<_>>(), vec![bad]);
    }

    #[test]
    fn restore_removes_state_when_all_done() {
        let (r, _pod, app) = setup("alldone", 116, 99);
        let state = r.join("base.tsv");
        write_state(&state, &[(app.clone(), 100u64 << 20)].into()).unwrap();
        assert_eq!(restore(&state, &r).unwrap(), 1);
        assert!(!state.exists());
        assert_eq!(restore(&state, &r).unwrap(), 0); // 状態ファイルがなくても失敗しない
    }

    #[test]
    fn restore_writes_only_under_root() {
        let (r, _pod, app) = setup("root", 116, 99);
        let outside = std::env::temp_dir().join(format!("memd-lend-outside-{}", std::process::id()));
        let _ = fs::remove_dir_all(&outside);
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("memory.swap.max"), "1").unwrap();
        let sneaky = r.join("pod/../../").join(outside.file_name().unwrap());
        let state = r.join("base.tsv");
        let m: HashMap<PathBuf, u64> = [(app.clone(), 100u64 << 20), (outside.clone(), 5), (sneaky, 5)].into();
        write_state(&state, &m).unwrap();
        let e = restore(&state, &r).unwrap_err();
        assert!(e.contains("1 個は戻しました"), "{e}");
        assert_eq!(max_of(&app), 100 << 20);
        assert_eq!(fs::read_to_string(outside.join("memory.swap.max")).unwrap(), "1");
        assert!(!state.exists()); // 根の外の行は捨てるので、残すものはない
    }
}
