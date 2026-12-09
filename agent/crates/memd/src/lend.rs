//! 段階2：余っている swap をコンテナに貸し出す（ADR-0011）。
//!
//! kubelet が最初に付けた上限（もとの値）を覚えておくため、状態ファイルに書き残す。
//! memd が再起動しても、貸した分を「もとの値」と取り違えないようにするため。
//! 形式は1行に「もとの値（バイト）<TAB>コンテナの cgroup のパス」。
//!
//! ## systemd に戻されないために（2026-12-07、VM で確認）
//! k3s はコンテナの箱を systemd の scope として作り、swap の上限も systemd の設定として登録する。
//! cgroup のファイルに直接書いても、`systemctl daemon-reload`（パッケージ更新などでも走る）で
//! systemd が登録値に書き戻す。そこで次の2つで守る。
//! 1. systemd があるときは `systemctl set-property --runtime <scope> MemorySwapMax=…` で書く（登録値ごと変わる）
//! 2. 毎回「memd が書いたはずの値」と見比べ、戻されていたら書き直す（systemd を使えない DaemonSet 向けの保険）

use cgroupfs::{set_swap_max, swap_limited_children, PodCgroup};
use policy::{swap_plan, NodeSwap, SwapBox, SwapConfig};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// 1回分の結果（ログ用）。
#[derive(Debug, Default)]
pub struct LendTick {
    /// 貸している合計（上限 − もとの値 の合計、バイト）
    pub lent: u64,
    /// 貸した分のうち、実際に使われている量（コンテナごとの「swap 使用量 − もとの値」の正の部分の合計）。
    /// 段階3の節約額の元になる（ADR-0015）
    pub lent_used: u64,
    pub raised: u32,
    pub lowered: u32,
    pub failed: u32,
    /// memd が書いた値から、誰かに戻されていて、書き直したコンテナの数
    pub reverted: u32,
    /// 状態ファイルを書けなかったとき、その理由。書けない回は上限を広げない（返すだけ）
    pub state_error: Option<String>,
}

pub struct Lender {
    pub cfg: SwapConfig,
    meminfo: PathBuf,
    state: PathBuf,
    base: HashMap<PathBuf, u64>,
    /// memd が最後に書いた上限（もとの値より大きいものだけ）
    intended: HashMap<PathBuf, u64>,
    systemd: bool,
}

/// コンテナの swap の上限を書く。systemd を使うときは、systemd の登録値ごと変える。
/// systemd で書けなかったときは、cgroup のファイルに直接書く（戻される可能性はあるが、次の回に書き直す）。
pub fn write_max(path: &Path, bytes: u64, systemd: bool) -> std::io::Result<()> {
    if systemd {
        if let Some(unit) = path.file_name().and_then(|n| n.to_str()).filter(|n| n.ends_with(".scope")) {
            let ok = Command::new("systemctl")
                .args(["set-property", "--runtime", unit, &format!("MemorySwapMax={bytes}")])
                .output()
                .is_ok_and(|o| o.status.success());
            // systemd が書いた値が cgroup に入っていれば完了
            if ok && fs::read_to_string(path.join("memory.swap.max")).is_ok_and(|v| v.trim() == bytes.to_string()) {
                return Ok(());
            }
        }
    }
    set_swap_max(path, bytes)
}

impl Lender {
    pub fn load(cfg: SwapConfig, meminfo: PathBuf, state: PathBuf, systemd: bool) -> Self {
        let base = read_state(&state);
        Self { cfg, meminfo, state, base, intended: HashMap::new(), systemd }
    }

    /// pods：(Pod, その Pod の PSI some, 貸し出しの対象か)
    /// cold：コンテナの cgroup のパス → しばらく触られていない無名メモリ（バイト）。MGLRU を読めないときは空。
    pub fn tick(
        &mut self,
        node_psi_full: f64,
        pods: &[(&PodCgroup, f64, bool)],
        cold: &HashMap<PathBuf, u64>,
    ) -> Result<LendTick, String> {
        let (total, free) = cgroupfs::node_swap(&self.meminfo).map_err(|e| format!("meminfo: {e}"))?;
        let mut paths = Vec::new();
        let mut boxes = Vec::new();
        let mut t = LendTick::default();
        for (p, psi, eligible) in pods {
            for c in swap_limited_children(&p.path) {
                // 初めて見たコンテナは、今の上限を「もとの値」として覚える
                let base = *self.base.entry(c.path.clone()).or_insert(c.max);
                let mut max = c.max;
                // memd が書いた値から戻されていたら（systemd の daemon-reload など）、書き直す
                if let Some(&w) = self.intended.get(&c.path) {
                    if w != max && write_max(&c.path, w, self.systemd).is_ok() {
                        t.reverted += 1;
                        max = w;
                    }
                }
                boxes.push(SwapBox { base, max, current: c.current, psi_some: *psi, eligible: *eligible, cold: cold.get(&c.path).copied() });
                paths.push(c.path);
            }
        }
        // もう無いコンテナだけを忘れる。この回に読めなかった Pod のコンテナは、
        // cgroup が残っている限り覚えておく（忘れると、貸した後の上限を「もとの値」と取り違える）
        self.base.retain(|k, _| paths.contains(k) || k.exists());
        self.intended.retain(|k, _| paths.contains(k) || k.exists());
        let mut next = swap_plan(&self.cfg, node_psi_full, NodeSwap { total, free }, &boxes);
        // 上限を広げる前に、もとの値を書き残す。書けない回は広げない（途中で落ちても取り違えないため）
        if let Err(e) = write_state(&self.state, &self.base) {
            t.state_error = Some(format!("{}: {e}", self.state.display()));
            for (m, b) in next.iter_mut().zip(&boxes) {
                *m = (*m).min(b.max);
            }
        }
        let systemd = self.systemd;
        let now = apply(&paths, &boxes, &next, &mut t, |p, v| write_max(p, v, systemd));
        for ((path, b), n) in paths.iter().zip(&boxes).zip(now) {
            if n > b.base {
                self.intended.insert(path.clone(), n);
            } else {
                self.intended.remove(path);
            }
        }
        Ok(t)
    }
}

/// 決めた上限を書く。先に縮める分を書き、1つでも失敗したら、その回は広げない。
/// 広げる分は「縮めて浮いた余地」を当てにして決めているので、縮められなかったまま広げると予備を割り込むため。
fn apply(
    paths: &[PathBuf],
    boxes: &[SwapBox],
    next: &[u64],
    t: &mut LendTick,
    mut write: impl FnMut(&Path, u64) -> std::io::Result<()>,
) -> Vec<u64> {
    let mut now: Vec<u64> = boxes.iter().map(|b| b.max).collect();
    for grow in [false, true] {
        if grow && t.failed > 0 {
            break;
        }
        for (i, (path, b)) in paths.iter().zip(boxes).enumerate() {
            let m = next[i];
            if m == b.max || (m > b.max) != grow {
                continue;
            }
            match write(path, m) {
                Ok(()) => {
                    if grow { t.raised += 1 } else { t.lowered += 1 }
                    now[i] = m;
                }
                Err(_) => t.failed += 1,
            }
        }
    }
    t.lent = boxes.iter().zip(&now).map(|(b, n)| n.saturating_sub(b.base)).sum();
    t.lent_used = lent_used(boxes);
    now
}

/// もとの上限を超えて使っている swap の合計。LimitedSwap だけなら、この分は RAM に置くしかなかった。
fn lent_used(boxes: &[SwapBox]) -> u64 {
    boxes.iter().map(|b| b.current.saturating_sub(b.base)).sum()
}

/// 貸した上限をすべて、もとの値に戻す（`memd restore`、memd の終了時、貸し出し off での起動時）。
/// 1つ失敗しても残りは戻す。戻せなかったものだけを状態ファイルに残し、全部戻せたら状態ファイルを消す。
/// 書くのは root（cgroup の根）の下のコンテナだけ。それ以外の行は書かずに捨てて、エラーで知らせる。
/// 戻した数を返す。戻せなかったものがあれば、その一覧をエラーで返す。
pub fn restore(state: &Path, root: &Path, systemd: bool) -> Result<u32, String> {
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
        match write_max(&path, b, systemd) {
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

        let mut l = Lender::load(SwapConfig::default(), mi.clone(), state.clone(), false);
        let t = l.tick(0.0, &[(&p, 0.0, true)], &HashMap::new()).unwrap();
        assert_eq!((t.raised, t.lent), (1, 16 << 20));
        assert_eq!(fs::read_to_string(app.join("memory.swap.max")).unwrap(), format!("{}", 116u64 << 20));

        // 再起動しても、もとの値は 100MB のまま
        let mut l = Lender::load(SwapConfig::default(), mi, state.clone(), false);
        let t = l.tick(0.0, &[(&p, 0.0, true)], &HashMap::new()).unwrap();
        assert_eq!(t.lent, 32 << 20); // 使用 99・上限 116 は余地 17MB で満杯扱い → もう 16MB 貸す
        assert_eq!(restore(&state, &r, false).unwrap(), 1);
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
        let mut l = Lender::load(SwapConfig::default(), r.join("meminfo"), state.clone(), false);
        l.tick(0.0, &[(&p, 0.0, true)], &HashMap::new()).unwrap();
        assert_eq!(max_of(&app), 116 << 20);
        // この回は Pod を読めなかった（一覧に入らなかった）。それでも、もとの値は忘れない
        l.tick(0.0, &[], &HashMap::new()).unwrap();
        assert_eq!(read_state(&state).get(&app), Some(&(100u64 << 20)));
        let t = l.tick(0.0, &[(&p, 0.0, true)], &HashMap::new()).unwrap();
        assert_eq!(t.lent, 32 << 20);
        // コンテナが消えたら忘れる
        fs::remove_dir_all(r.join("pod")).unwrap();
        l.tick(0.0, &[], &HashMap::new()).unwrap();
        assert!(read_state(&state).is_empty());
    }

    #[test]
    fn does_not_raise_when_state_cannot_be_written() {
        let (r, pod, app) = setup("nostate", 100, 99);
        let p = PodCgroup { uid: "u".into(), qos: Qos::Burstable, path: pod };
        fs::write(r.join("not-a-dir"), "").unwrap();
        let state = r.join("not-a-dir/base.tsv");
        let mut l = Lender::load(SwapConfig::default(), r.join("meminfo"), state, false);
        let t = l.tick(0.0, &[(&p, 0.0, true)], &HashMap::new()).unwrap();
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
        let e = restore(&state, &r, false).unwrap_err();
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
        assert_eq!(restore(&state, &r, false).unwrap(), 1);
        assert!(!state.exists());
        assert_eq!(restore(&state, &r, false).unwrap(), 0); // 状態ファイルがなくても失敗しない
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
        let e = restore(&state, &r, false).unwrap_err();
        assert!(e.contains("1 個は戻しました"), "{e}");
        assert_eq!(max_of(&app), 100 << 20);
        assert_eq!(fs::read_to_string(outside.join("memory.swap.max")).unwrap(), "1");
        assert!(!state.exists()); // 根の外の行は捨てるので、残すものはない
    }

    fn b(base: u64, max: u64, current: u64) -> SwapBox {
        SwapBox { base: base << 20, max: max << 20, current: current << 20, psi_some: 0.0, eligible: true, cold: None }
    }

    #[test]
    fn failed_shrink_blocks_growth_in_the_same_tick() {
        let paths = vec![PathBuf::from("/a"), PathBuf::from("/b")];
        let boxes = [b(100, 300, 120), b(100, 100, 99)];
        let next = [152u64 << 20, 116 << 20];
        let mut t = LendTick::default();
        let mut wrote = Vec::new();
        apply(&paths, &boxes, &next, &mut t, |p, v| {
            wrote.push((p.to_path_buf(), v));
            if p == Path::new("/a") { Err(std::io::Error::other("書けない")) } else { Ok(()) }
        });
        assert_eq!((t.lowered, t.raised, t.failed), (0, 0, 1));
        assert_eq!(wrote, vec![(PathBuf::from("/a"), 152 << 20)]); // /b は広げない
        assert_eq!(t.lent, 200 << 20); // /a は 300 のまま
        // 使用中は「もとの値を超えた分」だけ：/a は 120 − 100 = 20、/b はもとの値以内なので 0
        assert_eq!(t.lent_used, 20 << 20);
    }

    #[test]
    fn lent_used_counts_only_usage_above_base() {
        assert_eq!(lent_used(&[b(100, 200, 150), b(100, 100, 100), b(100, 200, 40)]), 50 << 20);
    }

    #[test]
    fn shrinks_before_growing() {
        let paths = vec![PathBuf::from("/grow"), PathBuf::from("/shrink")];
        let boxes = [b(100, 100, 99), b(100, 300, 120)];
        let next = [116u64 << 20, 152 << 20];
        let mut t = LendTick::default();
        let mut order = Vec::new();
        apply(&paths, &boxes, &next, &mut t, |p, _| {
            order.push(p.to_path_buf());
            Ok(())
        });
        assert_eq!(order, vec![PathBuf::from("/shrink"), PathBuf::from("/grow")]);
        assert_eq!((t.lowered, t.raised, t.lent), (1, 1, (16 + 52) << 20));
    }

    #[test]
    fn unreadable_pod_still_counts_its_promised_room() {
        // 空き 900MB、残す 819MB → 81MB。読めなかった Pod の 70MB の余地を数えると、残りは 11MB で貸せない
        let (r, pod, app) = setup("unread", 100, 99);
        let other = r.join("pod2/cri-containerd-x.scope");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("memory.swap.max"), format!("{}", 100u64 << 20)).unwrap();
        fs::write(other.join("memory.swap.current"), format!("{}", 30u64 << 20)).unwrap();
        fs::write(r.join("meminfo"), "SwapTotal: 4194304 kB\nSwapFree: 921600 kB\n").unwrap();
        let p = PodCgroup { uid: "u".into(), qos: Qos::Burstable, path: pod };
        let p2 = PodCgroup { uid: "v".into(), qos: Qos::Burstable, path: r.join("pod2") };
        let mut l = Lender::load(SwapConfig::default(), r.join("meminfo"), r.join("base.tsv"), false);
        // main は、読めなかった Pod を PSI ∞（貸さない）で渡す
        let t = l.tick(0.0, &[(&p, 0.0, true), (&p2, f64::INFINITY, true)], &HashMap::new()).unwrap();
        assert_eq!((t.raised, t.lent), (0, 0));
        assert_eq!(max_of(&app), 100 << 20);
    }

    #[test]
    fn rewrites_a_limit_that_someone_put_back() {
        // systemd の daemon-reload が、memd の広げた上限をもとの値に戻した場合
        let (r, pod, app) = setup("revert", 100, 99);
        let p = PodCgroup { uid: "u".into(), qos: Qos::Burstable, path: pod };
        let mut l = Lender::load(SwapConfig::default(), r.join("meminfo"), r.join("base.tsv"), false);
        l.tick(0.0, &[(&p, 0.0, true)], &HashMap::new()).unwrap();
        assert_eq!(max_of(&app), 116 << 20);
        fs::write(app.join("memory.swap.max"), format!("{}", 100u64 << 20)).unwrap();
        let t = l.tick(0.0, &[(&p, 0.0, true)], &HashMap::new()).unwrap();
        assert_eq!(t.reverted, 1);
        // 書き直した 116 から、さらに 16 貸す
        assert_eq!((max_of(&app), t.lent), (132 << 20, 32 << 20));
    }
}
