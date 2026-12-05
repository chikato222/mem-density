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
}
