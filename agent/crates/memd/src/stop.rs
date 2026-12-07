//! SIGTERM・SIGINT を受けたら、ループを抜けて後片付け（貸した swap を戻す）をしてから終わる。
//! DaemonSet を消したときや、ベンチで memd を止めたときに、広げた上限を残さないため。

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    // シグナルハンドラの中では、印を付けるだけにする
    STOP.store(true, Ordering::SeqCst);
}

pub fn install() {
    let h = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
    // SAFETY: ハンドラは AtomicBool に書くだけで、シグナルの中で使ってよい操作しかしない
    unsafe {
        libc::signal(libc::SIGTERM, h);
        libc::signal(libc::SIGINT, h);
    }
}

pub fn requested() -> bool {
    STOP.load(Ordering::SeqCst)
}

/// d だけ待つ。止めるよう言われたら、すぐに戻る。
pub fn nap(d: Duration) {
    let end = Instant::now() + d;
    while !requested() {
        let now = Instant::now();
        if now >= end {
            break;
        }
        std::thread::sleep((end - now).min(Duration::from_millis(100)));
    }
}
