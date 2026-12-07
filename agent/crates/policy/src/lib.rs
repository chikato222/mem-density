//! どの Pod のメモリを、どれだけ退避するかを決める「純粋な計算」だけのライブラリ。
//!
//! ファイルを読んだり書いたりはしない（それは cgroupfs の仕事）。
//! 入力（Pod の状態）→ 出力（判断）だけなので、テストで細かく確かめられる。
//!
//! ## 考え方（段階1 MVP）
//! 標準の LimitedSwap は、ノード全体が苦しくなってから**慌てて**退避する。
//! スプリント2〜4では、その瞬間にノード全体の待ち時間（PSI full）が跳ね上がった。
//!
//! このエージェントは逆に、**落ち着いているときに少しずつ**冷えたメモリを追い出す。
//! 1回に追い出す量は Pod の待ち時間（PSI some）を見て決める：
//! - 待ち時間がほぼ 0 → まだ冷えたメモリがある。少し多めに追い出す
//! - 目標値に近づく → 追い出す量を減らす
//! - 目標値を超えた → 追い出しすぎ。その Pod は休む
//!
//! これは Meta 社の Senpai / TMO（Transparent Memory Offloading）と同じ発想で、
//! 「待ち時間を目標値に保ちながら、できるだけ多く退避する」フィードバック制御。

/// 調整つまみ。
#[derive(Debug, Clone, Copy)]
pub struct Config {
    /// Pod の PSI some avg10 の目標値（%）。これを超えたら追い出さない
    pub pod_psi_target: f64,
    /// ノード全体の PSI full avg10 がこれを超えたら、全 Pod で追い出しを止める（%）
    pub node_full_stop: f64,
    /// 1回に追い出す量の上限（memory.current に対する割合）
    pub step_ratio: f64,
    /// 1回に追い出す量の上限（バイト）
    pub max_step: u64,
    /// これより小さい Pod は触らない（バイト）
    pub min_current: u64,
    /// Pod ごとの下限：一番多く使ったとき（peak）のこの割合までは RAM に残す。
    /// 追い出しすぎて、Pod が動くたびに読み戻すことになるのを防ぐ
    pub min_keep_ratio: f64,
    /// swap にこれだけ余地が無い Pod は触らない（バイト）
    pub min_swap_room: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            pod_psi_target: 0.10,
            node_full_stop: 5.0,
            step_ratio: 0.02,
            max_step: 32 << 20,
            min_current: 64 << 20,
            min_keep_ratio: 0.3,
            min_swap_room: 16 << 20,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Qos {
    Guaranteed,
    Burstable,
    BestEffort,
}

/// 判断に使う、1つの Pod の今の状態。
#[derive(Debug, Clone, Copy)]
pub struct PodState {
    pub qos: Qos,
    /// 今 RAM で使っている量（memory.current）
    pub current: u64,
    /// これまでで一番多く使った量（memory.peak）。分からなければ 0
    pub peak: u64,
    /// swap にまだ出せる量（memory.swap.max − memory.swap.current）。上限なしなら None
    pub swap_room: Option<u64>,
    /// その Pod の PSI some avg10（%）
    pub psi_some: f64,
    /// 利用者が「触らないで」と指定した Pod（注釈 `mem-density.io/reclaim: "off"`）
    pub opted_out: bool,
    /// どの Pod か分からない／除外する名前空間（kube-system など）。安全側に倒して触らない
    pub excluded: bool,
    /// 前回 memory.reclaim が「これ以上減らせない」と返した。しばらく休ませる
    pub backing_off: bool,
}

/// 判断の結果。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Decision {
    /// このバイト数だけ memory.reclaim に書く
    Reclaim(u64),
    Skip(Reason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// Guaranteed / BestEffort は LimitedSwap と同じく触らない
    QosProtected,
    OptedOut,
    /// 名前空間で除外、または Pod の情報が取れない
    Excluded,
    /// 前回追い出せなかったので休憩中（swap の上限に届いたなど）
    BackingOff,
    TooSmall,
    /// もう下限（peak × min_keep_ratio）まで減っている
    AtFloor,
    /// この Pod の swap が上限に近い。追い出すと、無名メモリの代わりにファイルキャッシュ
    /// （プログラム本体やライブラリ）が捨てられ、すぐ読み直しになって逆に遅くなる
    SwapFull,
    /// ノード全体が苦しい。追い出し自体が負担になるので休む
    NodeUnderPressure,
    /// この Pod が待たされ始めている。追い出しすぎ
    PodPressure,
}

const PAGE: u64 = 4096;

/// 1つの Pod について、今回どれだけ追い出すかを決める。
pub fn decide(cfg: &Config, node_psi_full: f64, pod: &PodState) -> Decision {
    if pod.qos != Qos::Burstable {
        return Decision::Skip(Reason::QosProtected);
    }
    if pod.excluded {
        return Decision::Skip(Reason::Excluded);
    }
    if pod.opted_out {
        return Decision::Skip(Reason::OptedOut);
    }
    if pod.backing_off {
        return Decision::Skip(Reason::BackingOff);
    }
    if pod.current < cfg.min_current {
        return Decision::Skip(Reason::TooSmall);
    }
    if node_psi_full >= cfg.node_full_stop {
        return Decision::Skip(Reason::NodeUnderPressure);
    }
    if pod.psi_some >= cfg.pod_psi_target {
        return Decision::Skip(Reason::PodPressure);
    }
    // 目標までの余裕（1.0 = 待ち時間ゼロ、0.0 = 目標ちょうど）に比例して追い出す
    let headroom = 1.0 - pod.psi_some / cfg.pod_psi_target;
    let bytes = (pod.current as f64 * cfg.step_ratio * headroom) as u64;
    // 下限より下には減らさない
    let floor = (pod.peak as f64 * cfg.min_keep_ratio) as u64;
    if pod.current <= floor {
        return Decision::Skip(Reason::AtFloor);
    }
    let mut bytes = bytes.min(cfg.max_step).min(pod.current - floor);
    // swap に出せる余地の半分まで（ぎりぎりまで詰めない）
    if let Some(room) = pod.swap_room {
        if room < cfg.min_swap_room {
            return Decision::Skip(Reason::SwapFull);
        }
        bytes = bytes.min(room / 2);
    }
    let bytes = bytes / PAGE * PAGE;
    if bytes < PAGE {
        Decision::Skip(Reason::PodPressure)
    } else {
        Decision::Reclaim(bytes)
    }
}

// ---------------------------------------------------------------------------
// 段階2：swap の上限を配り直す（ADR-0011）
//
// LimitedSwap は、コンテナごとの swap の上限を「request ÷ ノードの RAM × swap 全体」で
// 決める。96Mi の Pod 26 個なら合計 約2.6GB で、swap 4GB のうち 約1.4GB は誰も使えない。
// 段階1では、各 Pod が自分の上限まで出しきっていたので、memd が回収する余地がなかった。
//
// ここでは、余っている swap を「swap が満杯で、しかも待たされていない」コンテナに
// 少しずつ貸し出す。待たされ始めたら貸すのをやめ、使っていない分は返してもらう。
// ---------------------------------------------------------------------------

/// swap の配り直しの調整つまみ。
#[derive(Debug, Clone, Copy)]
pub struct SwapConfig {
    /// 1回に上限を広げる量（バイト）
    pub step: u64,
    /// ノードの swap 全体のうち、この割合は誰にも貸さずに残しておく
    pub reserve_ratio: f64,
    /// 上限までの余地がこれより小さいコンテナを「満杯」とみなす（バイト）
    pub low_room: u64,
    /// 上限はもとの値（kubelet が付けた値）のこの倍まで
    pub max_boost_ratio: f64,
    /// コンテナの Pod の PSI some がこれ以上なら、もう貸さない（%）
    pub pod_psi_target: f64,
    /// 冷えた無名メモリがこれより少ないコンテナには貸さない（バイト）。冷えた量が分からない（None）ときは無視する
    pub min_cold: u64,
    /// ノードの PSI full がこれ以上なら「救援」に切り替える（%）。
    /// 救援では、Pod の PSI に関係なく、swap が満杯のコンテナに貸す（2026-12-07、スプリント9）。
    /// LimitedSwap の上限で無名メモリを出せないと、カーネルはファイルキャッシュを捨てて苦しくなる。
    /// 苦しいときこそ上限を広げると、ファイルキャッシュの代わりに冷えた無名メモリを出せる
    pub node_full_stop: f64,
}

impl Default for SwapConfig {
    fn default() -> Self {
        Self {
            step: 16 << 20,
            reserve_ratio: 0.2,
            low_room: 32 << 20,
            max_boost_ratio: 4.0,
            min_cold: 16 << 20,
            pod_psi_target: 0.10,
            node_full_stop: 5.0,
        }
    }
}

/// ノード全体の swap（/proc/meminfo の SwapTotal / SwapFree）。
#[derive(Debug, Clone, Copy)]
pub struct NodeSwap {
    pub total: u64,
    pub free: u64,
}

/// 上限が付いている1つのコンテナの状態。
#[derive(Debug, Clone, Copy)]
pub struct SwapBox {
    /// kubelet がもともと付けた上限
    pub base: u64,
    /// 今の上限（memory.swap.max）
    pub max: u64,
    /// 今 swap に出ている量（memory.swap.current）
    pub current: u64,
    /// そのコンテナの Pod の PSI some avg10（%）
    pub psi_some: f64,
    /// 貸し出しの対象か（Burstable で、除外・opt-out・不明でない）
    pub eligible: bool,
    /// RAM にある、しばらく触られていない無名メモリの量（MGLRU から。分からなければ None）。
    /// これが少ない（＝ほぼ全部 hot）コンテナに swap を貸しても、出せるものが無く、ファイルキャッシュを削るだけになる
    pub cold: Option<u64>,
}

/// それぞれのコンテナの、次の上限を決める（入力と同じ順番で返す）。
pub fn swap_plan(cfg: &SwapConfig, node_psi_full: f64, node: NodeSwap, boxes: &[SwapBox]) -> Vec<u64> {
    let mut next: Vec<u64> = boxes.iter().map(|b| b.max).collect();
    // まず返してもらう：対象外になった、または使っていない分
    for (i, b) in boxes.iter().enumerate() {
        if b.max <= b.base {
            continue;
        }
        if !b.eligible {
            next[i] = b.base;
        } else if b.max.saturating_sub(b.current) > 2 * cfg.low_room + cfg.step {
            next[i] = b.base.max(b.current + cfg.low_room);
        }
    }
    // 貸せる量 ＝ 空いている swap − 残しておく分 − すでに約束した余地（上限 − 使用量）の合計
    let reserve = (node.total as f64 * cfg.reserve_ratio) as u64;
    let promised: u64 = boxes.iter().zip(&next).map(|(b, &m)| m.saturating_sub(b.current)).sum();
    let mut avail = node.free.saturating_sub(reserve).saturating_sub(promised);
    // ふだん：待たされていないコンテナから順に、step ずつ貸す。
    // 救援（ノードが苦しい）：Pod が待たされていても貸す。いちばん待たされているコンテナから、step の2倍ずつ
    let rescue = node_psi_full >= cfg.node_full_stop;
    let step = if rescue { 2 * cfg.step } else { cfg.step };
    let mut order: Vec<usize> = (0..boxes.len()).collect();
    // 待ち時間：ふだんは短い方から、救援では長い方（いちばん待たされている方）から。
    // 同じ待ち時間なら、どちらのときも冷えた量が多い方を先に
    order.sort_by(|&a, &b| {
        let psi = boxes[a].psi_some.total_cmp(&boxes[b].psi_some);
        let psi = if rescue { psi.reverse() } else { psi };
        psi.then(boxes[b].cold.unwrap_or(0).cmp(&boxes[a].cold.unwrap_or(0)))
    });
    for i in order {
        let b = &boxes[i];
        let cap = (b.base as f64 * cfg.max_boost_ratio) as u64;
        let room = next[i].saturating_sub(b.current);
        if !b.eligible || (!rescue && b.psi_some >= cfg.pod_psi_target) || room >= cfg.low_room {
            continue;
        }
        // 冷えた量が分かっていて少ないコンテナには貸さない（出せるものが無い）
        if b.cold.is_some_and(|c| c < cfg.min_cold) {
            continue;
        }
        let grow = step.min(cap.saturating_sub(next[i])) / PAGE * PAGE;
        if grow == 0 || avail < grow {
            continue;
        }
        next[i] += grow;
        avail -= grow;
    }
    next
}

#[cfg(test)]
mod tests {
    use super::*;
    const MB: u64 = 1 << 20;

    fn pod(current_mb: u64, psi: f64) -> PodState {
        PodState {
            qos: Qos::Burstable,
            current: current_mb * MB,
            peak: 0,
            swap_room: None,
            psi_some: psi,
            opted_out: false,
            excluded: false,
            backing_off: false,
        }
    }

    #[test]
    fn calm_pod_is_reclaimed_proportionally() {
        // 200MB の Pod、待ち時間 0 → 2% = 4MB
        let d = decide(&Config::default(), 0.0, &pod(200, 0.0));
        assert_eq!(d, Decision::Reclaim(4 * MB));
    }

    #[test]
    fn step_shrinks_as_pressure_approaches_target() {
        // 目標 0.10% に対して 0.05% → 半分の 2MB
        let d = decide(&Config::default(), 0.0, &pod(200, 0.05));
        assert_eq!(d, Decision::Reclaim(2 * MB));
    }

    #[test]
    fn stops_at_target() {
        assert_eq!(decide(&Config::default(), 0.0, &pod(200, 0.10)), Decision::Skip(Reason::PodPressure));
    }

    #[test]
    fn step_is_capped() {
        // 4GB の Pod でも1回 32MB まで
        assert_eq!(decide(&Config::default(), 0.0, &pod(4096, 0.0)), Decision::Reclaim(32 * MB));
    }

    #[test]
    fn node_pressure_pauses_everyone() {
        assert_eq!(decide(&Config::default(), 6.0, &pod(200, 0.0)), Decision::Skip(Reason::NodeUnderPressure));
    }

    #[test]
    fn guaranteed_and_besteffort_are_protected() {
        for qos in [Qos::Guaranteed, Qos::BestEffort] {
            let p = PodState { qos, ..pod(200, 0.0) };
            assert_eq!(decide(&Config::default(), 0.0, &p), Decision::Skip(Reason::QosProtected));
        }
    }

    #[test]
    fn small_and_opted_out_are_skipped() {
        assert_eq!(decide(&Config::default(), 0.0, &pod(32, 0.0)), Decision::Skip(Reason::TooSmall));
        let p = PodState { opted_out: true, ..pod(200, 0.0) };
        assert_eq!(decide(&Config::default(), 0.0, &p), Decision::Skip(Reason::OptedOut));
    }

    #[test]
    fn excluded_and_backing_off_are_skipped() {
        let p = PodState { excluded: true, ..pod(200, 0.0) };
        assert_eq!(decide(&Config::default(), 0.0, &p), Decision::Skip(Reason::Excluded));
        let p = PodState { backing_off: true, ..pod(200, 0.0) };
        assert_eq!(decide(&Config::default(), 0.0, &p), Decision::Skip(Reason::BackingOff));
    }

    #[test]
    fn never_goes_below_floor() {
        // peak 300MB × 0.3 = 90MB が下限。今 91MB → 2%（約1.8MB）ではなく、下限までの 1MB だけ
        let p = PodState { peak: 300 * MB, ..pod(91, 0.0) };
        assert_eq!(decide(&Config::default(), 0.0, &p), Decision::Reclaim(MB));
        let p = PodState { peak: 300 * MB, ..pod(90, 0.0) };
        assert_eq!(decide(&Config::default(), 0.0, &p), Decision::Skip(Reason::AtFloor));
    }

    #[test]
    fn swap_full_pod_is_left_alone() {
        // swap の余地が 10MB しかない → 触らない（ファイルキャッシュを捨てさせない）
        let p = PodState { swap_room: Some(10 * MB), ..pod(200, 0.0) };
        assert_eq!(decide(&Config::default(), 0.0, &p), Decision::Skip(Reason::SwapFull));
        // 余地 40MB → 4MB（2%）と 20MB（余地の半分）の小さい方 = 4MB
        let p = PodState { swap_room: Some(40 * MB), ..pod(200, 0.0) };
        assert_eq!(decide(&Config::default(), 0.0, &p), Decision::Reclaim(4 * MB));
        // 800MB の Pod（2% = 16MB）でも、余地 16MB なら半分の 8MB まで
        let p = PodState { swap_room: Some(16 * MB), ..pod(800, 0.0) };
        assert_eq!(decide(&Config::default(), 0.0, &p), Decision::Reclaim(8 * MB));
    }

    #[test]
    fn result_is_page_aligned() {
        if let Decision::Reclaim(b) = decide(&Config::default(), 0.0, &pod(201, 0.033)) {
            assert_eq!(b % 4096, 0);
        } else {
            panic!("should reclaim");
        }
    }

    // ---- swap_plan ----
    fn sbox(base: u64, max: u64, current: u64, psi: f64) -> SwapBox {
        SwapBox { base: base * MB, max: max * MB, current: current * MB, psi_some: psi, eligible: true, cold: None }
    }
    const NODE: NodeSwap = NodeSwap { total: 4096 * MB, free: 1400 * MB };

    #[test]
    fn full_calm_box_gets_more() {
        let c = SwapConfig::default();
        let r = swap_plan(&c, 0.0, NODE, &[sbox(100, 100, 98, 0.0)]);
        assert_eq!(r, vec![116 * MB]);
    }

    #[test]
    fn busy_or_roomy_or_ineligible_box_gets_nothing() {
        let c = SwapConfig::default();
        let mut off = sbox(100, 100, 98, 0.0);
        off.eligible = false;
        let r = swap_plan(&c, 0.0, NODE, &[sbox(100, 100, 98, 0.5), sbox(100, 100, 40, 0.0), off]);
        assert_eq!(r, vec![100 * MB, 100 * MB, 100 * MB]);
    }

    #[test]
    fn node_pressure_switches_to_rescue() {
        // ノードが苦しいときは、Pod が待たされていても満杯のコンテナに 32MB ずつ貸す。余地のあるものには貸さない
        let r = swap_plan(&SwapConfig::default(), 9.0, NODE, &[sbox(100, 100, 98, 3.0), sbox(100, 100, 40, 3.0)]);
        assert_eq!(r, vec![132 * MB, 100 * MB]);
    }

    #[test]
    fn rescue_serves_most_stalled_first_and_keeps_reserve() {
        // 貸せるのは 32MB ちょうど（空き 852、残す 819.2）→ いちばん待たされている2つ目へ
        let node = NodeSwap { total: 4096 * MB, free: 852 * MB };
        let r = swap_plan(&SwapConfig::default(), 9.0, node, &[sbox(100, 100, 100, 1.0), sbox(100, 100, 100, 4.0)]);
        assert_eq!(r, vec![100 * MB, 132 * MB]);
        // 予備には手を付けない
        let node = NodeSwap { total: 4096 * MB, free: 830 * MB };
        let r = swap_plan(&SwapConfig::default(), 9.0, node, &[sbox(100, 100, 100, 4.0)]);
        assert_eq!(r, vec![100 * MB]);
    }

    #[test]
    fn never_lends_into_the_reserve() {
        // 4096MB の 20% = 819MB は残す。空き 830MB なら貸せるのは 11MB だけ → 16MB は貸さない
        let node = NodeSwap { total: 4096 * MB, free: 830 * MB };
        let r = swap_plan(&SwapConfig::default(), 0.0, node, &[sbox(100, 100, 100, 0.0)]);
        assert_eq!(r, vec![100 * MB]);
    }

    #[test]
    fn promised_room_counts_against_budget() {
        // 空き 900MB、残す 819MB → 81MB。満杯でない2つ目が 70MB の余地を約束済み → 残り 11MB
        let node = NodeSwap { total: 4096 * MB, free: 900 * MB };
        let r = swap_plan(&SwapConfig::default(), 0.0, node, &[sbox(100, 100, 100, 0.0), sbox(100, 100, 30, 0.0)]);
        assert_eq!(r[0], 100 * MB);
    }

    #[test]
    fn boost_is_capped_at_ratio() {
        let r = swap_plan(&SwapConfig::default(), 0.0, NODE, &[sbox(100, 400, 399, 0.0)]);
        assert_eq!(r, vec![400 * MB]);
    }

    #[test]
    fn unused_or_ineligible_loan_is_returned() {
        let c = SwapConfig::default();
        let mut off = sbox(100, 200, 150, 0.0);
        off.eligible = false;
        // 上限 300、使用 120：余地 180 > 2×32+16 → 使用量＋32 = 152 まで縮める
        let r = swap_plan(&c, 0.0, NODE, &[sbox(100, 300, 120, 0.0), off]);
        assert_eq!(r, vec![152 * MB, 100 * MB]);
    }

    #[test]
    fn calmest_box_is_served_first() {
        // 貸せるのは 16MB ちょうど（空き 836、残す 819.2）
        let node = NodeSwap { total: 4096 * MB, free: 836 * MB };
        let r = swap_plan(&SwapConfig::default(), 0.0, node, &[sbox(100, 100, 100, 0.05), sbox(100, 100, 100, 0.0)]);
        assert_eq!(r, vec![100 * MB, 116 * MB]);
    }

    #[test]
    fn return_threshold_is_80mb_of_unused_room() {
        let c = SwapConfig::default();
        // 余地ちょうど 80MB は返してもらわない。81MB なら 使用量＋32 まで縮める
        let r = swap_plan(&c, 0.0, NODE, &[sbox(100, 200, 120, 0.0), sbox(100, 200, 119, 0.0)]);
        assert_eq!(r, vec![200 * MB, 151 * MB]);
    }

    #[test]
    fn usage_above_limit_does_not_panic() {
        // 上限を下げた直後など、使用量が上限を超えていることがある
        let r = swap_plan(&SwapConfig::default(), 0.0, NODE, &[sbox(100, 150, 160, 0.0)]);
        assert_eq!(r, vec![166 * MB]);
    }

    #[test]
    fn hot_container_is_not_lent_to_and_colder_goes_first() {
        let c = SwapConfig::default();
        let mut hot = sbox(100, 100, 98, 0.0);
        hot.cold = Some(4 * MB);
        let mut cold = sbox(100, 100, 98, 0.0);
        cold.cold = Some(120 * MB);
        // 貸せるのは 16MB 1つ分だけ（空き 840 − 残す 819.2 − 約束済みの余地 4 ＝ 16.8）。hot には貸さず、冷えた方へ
        let node = NodeSwap { total: 4096 * MB, free: 840 * MB };
        assert_eq!(swap_plan(&c, 0.0, node, &[hot, cold]), vec![100 * MB, 116 * MB]);
        // 救援のときも、出せるものが無い hot には貸さない
        assert_eq!(swap_plan(&c, 9.0, NODE, &[hot]), vec![100 * MB]);
        // 同じ待ち時間なら、冷えた量が多い方を先に（貸せるのが1つ分だけのとき）
        let mut a = sbox(100, 100, 98, 0.0);
        a.cold = Some(30 * MB);
        assert_eq!(swap_plan(&c, 0.0, node, &[a, cold]), vec![100 * MB, 116 * MB]);
    }

    #[test]
    fn rescue_keeps_colder_first_among_equal_psi() {
        // Codex の指摘：救援で order.reverse() すると、冷えた量の順まで逆になっていた
        let c = SwapConfig::default();
        let mut a = sbox(100, 100, 98, 3.0);
        a.cold = Some(30 * MB);
        let mut b = sbox(100, 100, 98, 3.0);
        b.cold = Some(120 * MB);
        // 貸せるのは 32MB（救援は 2 倍）1つ分だけ：空き 856 − 残す 819.2 − 約束済み 4 ＝ 32.8
        let node = NodeSwap { total: 4096 * MB, free: 856 * MB };
        assert_eq!(swap_plan(&c, 9.0, node, &[a, b]), vec![100 * MB, 132 * MB]);
    }
}
