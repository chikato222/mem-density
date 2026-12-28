//! Lease 更新が遅い・応答しないときの Leader Election 受け入れテスト（M3、クラスタ不要）。
//!
//! 偽の API サーバー（`tower::service_fn`）と tokio の仮想時計で、実際の `run_leader_loop` を動かす。
//! 判定は経過秒数の「目安」ではなく、サーバー側に記録された更新の試行開始時刻との関係で行う。
//!
//! 安全の考え方: 他の Pod が引き継げるのは、サーバーに記録された更新時刻 + 有効期間（15 秒）以降。
//! 更新時刻は試行開始以降に採られるので、「試行開始 + 有効期間」より前に自分の書き込みを止めれば、
//! 競合は起きない。さらに書き込み中のリクエストの余裕として、有効期間の 2/3 を降格期限とする。
//!
//! A: 無応答の API でも降格期限までに降格する。
//! B: 成功時刻は試行開始で数える（遅い成功のあとでも、降格は開始から期限で起きる）。
//! C: 遅延を変えても、リーダー区間は降格期限より前に終わる（性質テスト）。
//! D: 通常の応答では従来どおり更新を続け、降格しない。409 での降格、終了時の解放も変えない。

use crate::leader::{run_leader_loop, LeaderConfig};
use http::{Method, Request, Response, StatusCode};
use k8s_openapi::api::coordination::v1::Lease;
use kube::client::Body;
use kube::{Api, Client};
use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::{sleep, Instant};

const LEASE_SECONDS: i32 = 15;
/// 有効期間の 2/3。書き込み中のリクエストに 5 秒の余裕を残す。
const RENEW_DEADLINE: Duration = Duration::from_secs(10);
const LEASE_DURATION: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug)]
enum Outcome {
    /// 通常に処理する。
    Ok,
    /// 書き込み（作成・更新）だけ 409 を返す。
    Conflict,
    /// 取得で 500 を返す。
    ServerError,
    /// 応答を返さない。
    Hang,
}

/// 1 回の取得・更新試行（GET から始まる一連のリクエスト）に対する偽サーバーの振る舞い。
/// `one_way` は、リクエストの到着までと、応答の到着までに、それぞれかかる時間。
/// 1 回の試行は GET と書き込みの 2 往復なので、所要時間は `one_way` の 4 倍になる。
#[derive(Clone, Copy, Debug)]
struct Step {
    one_way: Duration,
    outcome: Outcome,
}

fn step(one_way_ms: u64, outcome: Outcome) -> Step {
    Step {
        one_way: Duration::from_millis(one_way_ms),
        outcome,
    }
}

#[derive(Default)]
struct ServerState {
    lease: Option<Lease>,
    gets: usize,
    attempt_start: Option<Instant>,
    /// サーバーが書き込みを受理した記録（試行開始、受理時刻）。
    successes: Vec<(Instant, Instant)>,
    /// 試行開始（GET 受信）時の実時計（マイクロ秒）。
    attempt_wall_us: i64,
    /// 書き込まれた renewTime が試行開始より前だった回数。0 でなければ「更新時刻は試行開始以降」の前提が崩れている。
    stamps_before_attempt: usize,
}

fn status_body(code: u16, reason: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "kind": "Status", "apiVersion": "v1", "status": "Failure",
        "message": reason, "reason": reason, "code": code,
    }))
    .unwrap()
}

fn respond(code: StatusCode, body: Vec<u8>) -> Response<Body> {
    Response::builder()
        .status(code)
        .header("content-type", "application/json")
        .body(Body::from(body))
        .unwrap()
}

fn fake_client(state: Arc<Mutex<ServerState>>, script: Vec<Step>) -> Client {
    let svc = tower::service_fn(move |req: Request<Body>| {
        let state = state.clone();
        let script = script.clone();
        async move {
            let called_at = Instant::now();
            let (parts, body) = req.into_parts();
            let bytes = body.collect_bytes().await.unwrap_or_default();
            let is_get = parts.method == Method::GET;
            let step = {
                let mut s = state.lock().unwrap();
                if is_get {
                    s.gets += 1;
                    s.attempt_start = Some(called_at);
                    s.attempt_wall_us = k8s_openapi::jiff::Timestamp::now().as_microsecond();
                }
                script[s.gets.saturating_sub(1).min(script.len() - 1)]
            };
            sleep(step.one_way).await;
            if matches!(step.outcome, Outcome::Hang) {
                std::future::pending::<()>().await;
            }
            let resp = {
                let mut s = state.lock().unwrap();
                match parts.method {
                    Method::GET => match (&step.outcome, &s.lease) {
                        (Outcome::ServerError, _) => respond(StatusCode::INTERNAL_SERVER_ERROR, status_body(500, "InternalError")),
                        (_, Some(l)) => respond(StatusCode::OK, serde_json::to_vec(l).unwrap()),
                        (_, None) => respond(StatusCode::NOT_FOUND, status_body(404, "NotFound")),
                    },
                    Method::POST | Method::PUT => {
                        let conflict = matches!(step.outcome, Outcome::Conflict) || (parts.method == Method::POST && s.lease.is_some());
                        if conflict {
                            respond(StatusCode::CONFLICT, status_body(409, "Conflict"))
                        } else {
                            let lease: Lease = serde_json::from_slice(&bytes).expect("Lease JSON");
                            let stamp = lease.spec.as_ref().and_then(|sp| sp.renew_time.as_ref()).map(|t| t.0.as_microsecond());
                            if stamp.is_none_or(|us| us < s.attempt_wall_us) {
                                s.stamps_before_attempt += 1;
                            }
                            s.lease = Some(lease.clone());
                            let start = s.attempt_start.unwrap_or(called_at);
                            s.successes.push((start, Instant::now()));
                            let code = if parts.method == Method::POST { StatusCode::CREATED } else { StatusCode::OK };
                            respond(code, serde_json::to_vec(&lease).unwrap())
                        }
                    }
                    _ => respond(StatusCode::METHOD_NOT_ALLOWED, status_body(405, "MethodNotAllowed")),
                }
            };
            sleep(step.one_way).await;
            Ok::<_, Infallible>(resp)
        }
    });
    Client::new(svc, "mem-density")
}

struct Harness {
    t0: Instant,
    flag: Arc<AtomicBool>,
    events: Arc<Mutex<Vec<(Instant, bool)>>>,
    state: Arc<Mutex<ServerState>>,
    shutdown_tx: watch::Sender<bool>,
    handle: tokio::task::JoinHandle<()>,
}

impl Harness {
    fn start(script: Vec<Step>) -> Self {
        Self::start_with_lease(script, LEASE_SECONDS)
    }

    fn start_with_lease(script: Vec<Step>, lease_s: i32) -> Self {
        let state = Arc::new(Mutex::new(ServerState::default()));
        let api: Api<Lease> = Api::namespaced(fake_client(state.clone(), script), "mem-density");
        let cfg = LeaderConfig {
            enabled: true,
            lease_name: "mem-density-controller-leader".into(),
            lease_namespace: "mem-density".into(),
            identity: "pod-a".into(),
            lease_duration_s: lease_s,
        };
        let flag = Arc::new(AtomicBool::new(false));
        let (leader_tx, mut leader_rx) = watch::channel(false);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let events = Arc::new(Mutex::new(Vec::new()));
        let rec = events.clone();
        tokio::spawn(async move {
            while leader_rx.changed().await.is_ok() {
                let v = *leader_rx.borrow_and_update();
                rec.lock().unwrap().push((Instant::now(), v));
            }
        });
        let t0 = Instant::now();
        let handle = tokio::spawn(run_leader_loop(api, cfg, flag.clone(), leader_tx, shutdown_rx));
        Self {
            t0,
            flag,
            events,
            state,
            shutdown_tx,
            handle,
        }
    }

    fn events(&self) -> Vec<(Instant, bool)> {
        self.events.lock().unwrap().clone()
    }

    fn successes(&self) -> Vec<(Instant, Instant)> {
        self.state.lock().unwrap().successes.clone()
    }

    fn first_demotion(&self) -> Option<Instant> {
        self.events().into_iter().find(|(_, v)| !*v).map(|(t, _)| t)
    }

    fn finish(self) {
        self.handle.abort();
    }
}

/// サーバーが `at` までに受理した書き込みのうち、最も新しい試行開始。
fn latest_server_success_start(successes: &[(Instant, Instant)], at: Instant) -> Option<Instant> {
    successes.iter().filter(|(_, processed)| *processed <= at).map(|(start, _)| *start).max()
}

/// リーダー区間 [on, off) を取り出す。`horizon` までに降格しなければ off = horizon。
fn leader_windows(events: &[(Instant, bool)], horizon: Instant) -> Vec<(Instant, Instant)> {
    let mut out = Vec::new();
    let mut on: Option<Instant> = None;
    for (t, v) in events {
        match (*v, on) {
            (true, None) => on = Some(*t),
            (false, Some(start)) => {
                out.push((start, *t));
                on = None;
            }
            _ => {}
        }
    }
    if let Some(start) = on {
        out.push((start, horizon));
    }
    out
}

/// すべてのリーダー区間が、サーバーに記録された更新の試行開始 + 降格期限より前に終わること。
/// 区間の開始時点で既に期限を過ぎている（遅い成功を受け取って自分を昇格させた）場合も違反。
fn assert_windows_safe(h: &Harness, horizon: Instant, label: &str) {
    assert_eq!(
        h.state.lock().unwrap().stamps_before_attempt,
        0,
        "{label}: 書き込んだ renewTime が試行開始より前（「引き継げるのは試行開始 + 有効期間以降」の前提が崩れる）"
    );
    let successes = h.successes();
    for (on, off) in leader_windows(&h.events(), horizon) {
        let start_at_on = latest_server_success_start(&successes, on).unwrap_or_else(|| panic!("{label}: サーバーに更新の記録がないのにリーダーになった（{on:?}）"));
        assert!(
            on < start_at_on + RENEW_DEADLINE,
            "{label}: 期限を過ぎた成功でリーダーになった（成功の試行開始 {:?} 秒、昇格 {:?} 秒）",
            start_at_on - h.t0,
            on - h.t0
        );
        let start_at_off = latest_server_success_start(&successes, off).expect("success exists");
        assert!(
            off <= start_at_off + RENEW_DEADLINE,
            "{label}: リーダー区間が降格期限を超えた（最後の成功の試行開始 {:?}、降格 {:?}、期限 {:?}）",
            start_at_off - h.t0,
            off - h.t0,
            start_at_off + RENEW_DEADLINE - h.t0
        );
        assert!(
            off < start_at_off + LEASE_DURATION,
            "{label}: 他 Pod が引き継げる時刻（試行開始 + 有効期間）を超えてリーダーのまま"
        );
    }
}

/// A: 取得・更新の API が応答しなくなっても、降格期限までに降格して通知する。
#[tokio::test(start_paused = true)]
async fn a_hung_api_demotes_within_renew_deadline() {
    // 1 回目: 取得、2 回目: 更新（t=5 秒）、3 回目以降: 応答なし
    let h = Harness::start(vec![step(0, Outcome::Ok), step(0, Outcome::Ok), step(0, Outcome::Hang)]);
    sleep(Duration::from_secs(40)).await;

    let last_success = h.successes().last().expect("2 回は成功しているはず").0;
    let demoted = h.first_demotion().unwrap_or_else(|| panic!("40 秒たっても降格しない（is_leader={}）。旧リーダーが書き込みを続けられる", h.flag.load(Ordering::SeqCst)));
    assert!(demoted <= last_success + RENEW_DEADLINE, "降格が遅い: 最後の成功の試行開始から {:?}", demoted - last_success);
    assert!(!h.flag.load(Ordering::SeqCst), "通知だけでなく is_leader フラグも落ちていること");
    h.finish();
}

/// B: 9 秒かかって取得に成功しても、降格は試行開始から期限（10 秒）で起きる。
#[tokio::test(start_paused = true)]
async fn b_slow_success_counts_from_attempt_start() {
    // 1 回目: 片道 2.25 秒（GET と POST の往復で合計 9 秒）で成功、以後は 500
    let h = Harness::start(vec![step(2250, Outcome::Ok), step(0, Outcome::ServerError)]);
    sleep(Duration::from_secs(60)).await;

    let first_start = h.successes().first().expect("取得は成功するはず").0;
    assert_eq!(first_start, h.t0, "1 回目の試行は起動直後に始まる");
    let acquired = h.events().first().map(|(t, v)| (*t, *v)).expect("9 秒かけて取得し、いったんリーダーになる");
    assert!(acquired.1 && acquired.0 == h.t0 + Duration::from_secs(9), "取得の応答は 9 秒後に届く: {:?}", acquired.0 - h.t0);
    let demoted = h.first_demotion().unwrap_or_else(|| panic!("降格しない"));
    assert!(
        demoted <= first_start + RENEW_DEADLINE,
        "降格が応答受信から数えられている: 試行開始から {:?} 秒後（期限 {:?}）",
        demoted - first_start,
        RENEW_DEADLINE
    );
    h.finish();
}

/// C: 遅延を変えても、リーダー区間は降格期限より前（他 Pod が引き継げる時刻より前）に終わる。
/// 取得も更新も同じだけ遅い場合と、取得は速く更新だけ遅い場合の両方を調べる。
#[tokio::test(start_paused = true)]
async fn c_leader_window_ends_before_takeover_for_any_latency() {
    let latencies_ms = [0u64, 250, 500, 1000, 2000, 3000, 4000, 4500, 6000, 8000];
    for tail in [Outcome::Hang, Outcome::ServerError] {
        for slow_acquire in [true, false] {
            for ms in latencies_ms {
                let first = if slow_acquire { ms } else { 0 };
                let h = Harness::start(vec![step(first, Outcome::Ok), step(ms, Outcome::Ok), step(ms, Outcome::Ok), step(ms, tail)]);
                sleep(Duration::from_secs(120)).await;
                let horizon = Instant::now();
                let label = format!("片道 {ms}ms・取得も遅い={slow_acquire}・末尾 {tail:?}");
                assert!(!h.flag.load(Ordering::SeqCst), "{label}: 120 秒後もリーダーのまま");
                // 試行が降格期限（10 秒）に収まる遅延では、実際にリーダーになっていること（空の検査で通さない）
                let attempt_ms = 4 * first;
                if attempt_ms < 9000 {
                    assert!(!leader_windows(&h.events(), horizon).is_empty(), "{label}: 一度もリーダーになれていない");
                }
                assert_windows_safe(&h, horizon, &label);
                h.finish();
            }
        }
    }
}

/// D0: 更新が 1 回失敗しても（再試行で回復するなら）降格しない。連続して失敗しても降格期限内に回復すれば降格しない。
#[tokio::test(start_paused = true)]
async fn d_transient_failures_within_deadline_do_not_demote() {
    for script in [
        vec![step(0, Outcome::Ok), step(0, Outcome::ServerError), step(0, Outcome::Ok)],
        vec![step(0, Outcome::Ok), step(0, Outcome::ServerError), step(0, Outcome::ServerError), step(0, Outcome::Ok)],
    ] {
        let h = Harness::start(script.clone());
        sleep(Duration::from_secs(60)).await;
        let events = h.events();
        assert_eq!(events.len(), 1, "{script:?}: 失敗を挟んで降格・再取得した: {events:?}");
        assert!(h.flag.load(Ordering::SeqCst));
        assert_windows_safe(&h, Instant::now(), "一時的な失敗");
        h.finish();
    }
}

/// D0b: すぐ返る失敗が 1 回なら、有効期間が 5・6・9・12 秒でも降格しない（再試行間隔の丸めの退行を防ぐ）。
#[tokio::test(start_paused = true)]
async fn d_single_failure_is_absorbed_for_short_lease_durations() {
    for lease_s in [5, 6, 9, 12, 15] {
        let h = Harness::start_with_lease(vec![step(0, Outcome::Ok), step(0, Outcome::ServerError), step(0, Outcome::Ok)], lease_s);
        sleep(Duration::from_secs(60)).await;
        let events = h.events();
        assert_eq!(events.len(), 1, "有効期間 {lease_s} 秒: 失敗 1 回で降格・再取得した: {events:?}");
        assert!(h.flag.load(Ordering::SeqCst));
        h.finish();
    }
}

/// E1: 試行が応答しない最中に終了しても、止まって返ること。
#[tokio::test(start_paused = true)]
async fn e_shutdown_during_hung_attempt_returns() {
    let h = Harness::start(vec![step(0, Outcome::Ok), step(0, Outcome::Hang)]);
    sleep(Duration::from_secs(7)).await;
    assert!(h.flag.load(Ordering::SeqCst));
    h.shutdown_tx.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), h.handle).await.expect("無応答の試行中でも終了で止まること").unwrap();
}

/// E3: 解放の書き込みが 409（直前に中断した更新が遅れて反映された等）でも、読み直して 1 回やり直す。
#[tokio::test(start_paused = true)]
async fn e_release_retries_once_on_conflict() {
    // 1 回目: 取得。2 回目: 終了時の解放（書き込みが 409）。3 回目: 解放のやり直し
    let h = Harness::start(vec![step(0, Outcome::Ok), step(0, Outcome::Conflict), step(0, Outcome::Ok)]);
    sleep(Duration::from_secs(2)).await;
    assert!(h.flag.load(Ordering::SeqCst));
    h.shutdown_tx.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), h.handle).await.expect("終了で止まること").unwrap();
    let holder = h.state.lock().unwrap().lease.as_ref().and_then(|l| l.spec.as_ref()).and_then(|s| s.holder_identity.clone());
    assert_eq!(holder, None, "409 のあと読み直して解放できる");
}

/// E2: 取得の書き込みがサーバーに反映された直後（応答の前）に終了しても、保持者を空にして解放する。
#[tokio::test(start_paused = true)]
async fn e_shutdown_after_unacknowledged_acquire_releases_lease() {
    // 1 回目は片道 1 秒（POST の反映は 3 秒後、応答は 4 秒後）。解放の GET・PUT は速い
    let h = Harness::start(vec![step(1000, Outcome::Ok), step(0, Outcome::Ok)]);
    sleep(Duration::from_millis(3500)).await;
    assert_eq!(h.successes().len(), 1, "書き込みは反映済み");
    assert!(!h.flag.load(Ordering::SeqCst), "応答はまだ届いていない");
    h.shutdown_tx.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), h.handle).await.expect("終了で止まること").unwrap();
    let holder = h.state.lock().unwrap().lease.as_ref().and_then(|l| l.spec.as_ref()).and_then(|s| s.holder_identity.clone());
    assert_eq!(holder, None, "反映済みの Lease を終了時に解放する");
}

/// D1: 通常の応答では、取得してリーダーになり、更新を続け、降格しない。
#[tokio::test(start_paused = true)]
async fn d_normal_responses_keep_leadership() {
    for ms in [0u64, 200, 1000] {
        let h = Harness::start(vec![step(ms, Outcome::Ok)]);
        sleep(Duration::from_secs(90)).await;
        let events = h.events();
        assert_eq!(events.len(), 1, "片道 {ms}ms: 降格・再取得が起きた: {events:?}");
        assert!(events[0].1, "最初の通知は昇格");
        assert!(h.flag.load(Ordering::SeqCst), "片道 {ms}ms: is_leader が落ちている");
        assert!(h.successes().len() >= 10, "片道 {ms}ms: 更新が続いていない（{} 回）", h.successes().len());
        assert_windows_safe(&h, Instant::now(), &format!("片道 {ms}ms・通常"));
        h.finish();
    }
}

/// D2: 更新が 409 で拒否されたら、従来どおりその試行で降格する。
#[tokio::test(start_paused = true)]
async fn d_conflict_on_renewal_demotes_in_that_attempt() {
    let h = Harness::start(vec![step(0, Outcome::Ok), step(0, Outcome::Conflict)]);
    sleep(Duration::from_secs(20)).await;
    let demoted = h.first_demotion().expect("409 で降格するはず");
    assert!(demoted < h.t0 + Duration::from_secs(6), "2 回目の試行（5 秒後）で降格すること: {:?}", demoted - h.t0);
    assert!(!h.flag.load(Ordering::SeqCst));
    h.finish();
}

/// D3: 終了時は、リーダーなら保持者を空にして即時解放する。
#[tokio::test(start_paused = true)]
async fn d_shutdown_releases_lease() {
    let h = Harness::start(vec![step(0, Outcome::Ok)]);
    sleep(Duration::from_secs(7)).await;
    assert!(h.flag.load(Ordering::SeqCst));
    h.shutdown_tx.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), h.handle).await.expect("終了で止まること").unwrap();
    let holder = h
        .state
        .lock()
        .unwrap()
        .lease
        .as_ref()
        .and_then(|l| l.spec.as_ref())
        .and_then(|s| s.holder_identity.clone());
    assert_eq!(holder, None, "解放後の保持者は空");
    assert!(!h.flag.load(Ordering::SeqCst));
}

/// E4: 降格直後の終了では解放しない（降格前に送った書き込みが届くまで、他の Pod に引き継がせない）。
/// 余裕（有効期間 − 降格期限 = 5 秒）が過ぎたあとの終了では解放する。
#[tokio::test(start_paused = true)]
async fn e_shutdown_right_after_demotion_keeps_lease_until_margin_passes() {
    for (shutdown_at_s, expected) in [(16, Some("pod-a")), (21, None)] {
        // 2 回成功（t=0, 5）、3・4 回目は無応答（t=15 に降格）、5 回目は終了時の解放
        let h = Harness::start(vec![
            step(0, Outcome::Ok),
            step(0, Outcome::Ok),
            step(0, Outcome::Hang),
            step(0, Outcome::Hang),
            step(0, Outcome::Ok),
        ]);
        sleep(Duration::from_secs(shutdown_at_s)).await;
        assert_eq!(h.first_demotion(), Some(h.t0 + Duration::from_secs(15)), "前提: t=15 に降格");
        let state = h.state.clone();
        h.shutdown_tx.send(true).unwrap();
        let handle = h.handle;
        tokio::time::timeout(Duration::from_secs(5), handle).await.expect("終了で止まること").unwrap();
        let got = state.lock().unwrap().lease.as_ref().and_then(|l| l.spec.as_ref()).and_then(|s| s.holder_identity.clone());
        assert_eq!(got.as_deref(), expected, "t={shutdown_at_s} 秒で終了");
    }
}
