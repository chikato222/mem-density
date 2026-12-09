//! 段階3：自分のノードの状態を、Kubernetes の NodeMemoryReport に書く（`--report`、ADR-0015）。
//!
//! クラスタのコントローラー（density-controller）は、これを集めて節約額を出す。
//! 書けなくても memd の本業（回収・貸し出し）は止めない。失敗はログの `report_error` に出るだけ。

use kube::api::{Api, Patch, PatchParams};
use report::{NodeMemoryReport, NodeMemoryReportSpec};
use std::path::Path;
use std::time::{Duration, Instant};

/// server-side apply で使う「書き手の名前」。同じ欄を別の書き手が書いていたら、memd の値で上書きする
const FIELD_MANAGER: &str = "memd";
/// 報告 1 回にかけてよい時間。API サーバーが止まっても、memd の本業（回収・貸し出し）を待たせない
const SEND_TIMEOUT: Duration = Duration::from_secs(3);

pub struct Reporter {
    rt: tokio::runtime::Runtime,
    client: Option<kube::Client>,
    pub node: String,
    every: Duration,
    last: Option<Instant>,
}

/// 1 回分の材料（memd の run ループで集めたもの）
pub struct Inputs {
    pub mem_total: u64,
    pub mem_available: u64,
    pub swap_total: u64,
    pub swap_free: u64,
    pub lend_swap: bool,
    pub lent: u64,
    pub lent_used: u64,
    pub psi_some: f64,
    pub psi_full: f64,
    pub pods: u32,
    pub now: u64,
}

/// 材料から、書く中身を作る（純粋な計算だけ）。
pub fn build_spec(node: &str, i: &Inputs) -> NodeMemoryReportSpec {
    NodeMemoryReportSpec {
        node_name: node.into(),
        observed_at: i.now,
        memd_version: env!("CARGO_PKG_VERSION").into(),
        mem_total_bytes: i.mem_total,
        mem_available_bytes: Some(i.mem_available),
        swap_total_bytes: i.swap_total,
        swap_free_bytes: i.swap_free,
        lend_swap: i.lend_swap,
        swap_lent_bytes: i.lent,
        swap_lent_used_bytes: i.lent_used,
        node_psi_some: i.psi_some,
        node_psi_full: i.psi_full,
        pods: i.pods,
    }
}

/// /proc/meminfo の MemTotal と MemAvailable（バイト）。
///
/// MemAvailable は「swap に出さずに、新しく使える RAM の見積もり」（カーネルが計算する）。
/// 空いている RAM（MemFree）に、すぐ捨てられるファイルのキャッシュなどを足したもの。
pub fn mem_total_available(meminfo: &Path) -> std::io::Result<(u64, u64)> {
    let t = std::fs::read_to_string(meminfo)?;
    let field = |k: &str| {
        t.lines()
            .find_map(|l| l.strip_prefix(k))
            .and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
            .map(|kb| kb * 1024)
            .ok_or_else(|| std::io::Error::other(format!("{k} がありません")))
    };
    Ok((field("MemTotal:")?, field("MemAvailable:")?))
}

impl Reporter {
    /// ノード名は環境変数 NODE_NAME から（DaemonSet では deploy/memd.yaml が入れる）。
    pub fn new(every: Duration) -> Result<Self, String> {
        let node = std::env::var("NODE_NAME").map_err(|_| "--report には環境変数 NODE_NAME（ノード名）が要ります".to_string())?;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("tokio を起動できません: {e}"))?;
        Ok(Self { rt, client: None, node, every, last: None })
    }

    /// 前に書いてから every 以上たったか
    pub fn due(&self, now: Instant) -> bool {
        self.last.is_none_or(|t| now.duration_since(t) >= self.every)
    }

    /// 書く。接続はいったん作ったら使い回す（失敗したら次の回に作り直す）。
    pub fn send(&mut self, spec: NodeMemoryReportSpec) -> Result<(), String> {
        self.last = Some(Instant::now());
        let node = self.node.clone();
        let client = self.client.take();
        let work = async move {
            let client = match client {
                Some(c) => c,
                None => match kube::Client::try_default().await {
                    Ok(c) => c,
                    Err(e) => return (None, Err(format!("Kubernetes に接続できません: {e}"))),
                },
            };
            let api: Api<NodeMemoryReport> = Api::all(client.clone());
            let obj = NodeMemoryReport::new(&node, spec);
            let r = api
                .patch(&node, &PatchParams::apply(FIELD_MANAGER).force(), &Patch::Apply(&obj))
                .await
                .map(|_| ())
                .map_err(|e| format!("NodeMemoryReport を書けません: {e}"));
            (Some(client), r)
        };
        // 時間切れなら、接続を捨てて次の回に作り直す
        let (client, r) = self
            .rt
            .block_on(async { tokio::time::timeout(SEND_TIMEOUT, work).await })
            .unwrap_or_else(|_| (None, Err(format!("NodeMemoryReport の書き込みが {} 秒で終わりませんでした", SEND_TIMEOUT.as_secs()))));
        // 失敗したら接続を捨てる（次の回に作り直す）
        self.client = if r.is_ok() { client } else { None };
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_carries_inputs() {
        let i = Inputs { mem_total: 4, mem_available: 3, swap_total: 8, swap_free: 2, lend_swap: true, lent: 3, lent_used: 1, psi_some: 0.5, psi_full: 0.1, pods: 30, now: 99 };
        let s = build_spec("n1", &i);
        assert_eq!((s.node_name.as_str(), s.observed_at, s.swap_lent_used_bytes, s.pods), ("n1", 99, 1, 30));
        assert_eq!(s.mem_available_bytes, Some(3));
        assert_eq!(s.memd_version, env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn reads_mem_total_and_available() {
        let d = std::env::temp_dir().join(format!("memd-report-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let m = d.join("meminfo");
        std::fs::write(&m, "MemTotal:        3900000 kB\nMemFree:          100000 kB\nMemAvailable:     150000 kB\nSwapTotal:       4194300 kB\n").unwrap();
        assert_eq!(mem_total_available(&m).unwrap(), (3900000 * 1024, 150000 * 1024));
        std::fs::write(&m, "MemTotal: 1 kB\nSwapTotal: 1 kB\n").unwrap();
        assert!(mem_total_available(&m).unwrap_err().to_string().contains("MemAvailable"));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
