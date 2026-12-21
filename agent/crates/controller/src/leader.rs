//! Kubernetes `coordination.k8s.io/v1` Lease による Leader Election（HA 構成向け）。
//!
//! 複数レプリカの `density-controller` を起動したとき、すべてのレプリカが読み取り専用 HTTP
//! （ダッシュボード・`/metrics`・`/extender/prioritize`）を提供しつつ、Node Taint の書き込み
//! （`--apply-taints`）は Lease を保持する 1 台のリーダーだけに限定する。

use k8s_openapi::api::coordination::v1::{Lease, LeaseSpec};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::{MicroTime, ObjectMeta};
use k8s_openapi::jiff::{SignedDuration, Timestamp};
use kube::api::{Api, PostParams};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::Instant;

/// Leader Election の設定。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeaderConfig {
    pub enabled: bool,
    pub lease_name: String,
    pub lease_namespace: String,
    pub identity: String,
    pub lease_duration_s: i32,
}

impl Default for LeaderConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            lease_name: "mem-density-controller-leader".into(),
            lease_namespace: default_namespace(),
            identity: default_identity(),
            lease_duration_s: 15,
        }
    }
}

fn default_namespace() -> String {
    if let Ok(ns) = std::env::var("POD_NAMESPACE") {
        let trimmed = ns.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if let Ok(ns) = std::fs::read_to_string("/var/run/secrets/kubernetes.io/serviceaccount/namespace") {
        let trimmed = ns.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    "mem-density".into()
}

fn default_identity() -> String {
    for key in ["POD_NAME", "HOSTNAME"] {
        if let Ok(v) = std::env::var(key) {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    format!("density-controller-{}", std::process::id())
}

/// 現在の Lease 状態に対して取るべき操作。
#[derive(Debug, PartialEq)]
pub enum LeaseAction {
    Create(Lease),
    Renew(Lease),
    Takeover(Lease),
    Standby { holder: String },
}

/// Lease が期限切れ（または所有者が空）かどうかを判定する。
pub fn is_lease_expired(spec: &LeaseSpec, now: Timestamp) -> bool {
    let holder_empty = spec.holder_identity.as_deref().map(str::trim).unwrap_or("").is_empty();
    if holder_empty {
        return true;
    }
    let duration_s = spec.lease_duration_seconds.unwrap_or(0);
    if duration_s <= 0 {
        return true;
    }
    let Some(renew_at) = spec.renew_time.as_ref().or(spec.acquire_time.as_ref()) else {
        return true;
    };
    match renew_at.0.checked_add(SignedDuration::from_secs(i64::from(duration_s))) {
        Ok(expiry) => now >= expiry,
        Err(_) => false,
    }
}

/// 既存 Lease（または不在）と現在時刻から、Create / Renew / Takeover / Standby を決定する純粋関数。
pub fn evaluate_lease(existing: Option<&Lease>, lease_name: &str, lease_namespace: &str, identity: &str, now: Timestamp, duration_s: i32) -> LeaseAction {
    let dur = duration_s.max(5);
    match existing {
        None => LeaseAction::Create(Lease {
            metadata: ObjectMeta {
                name: Some(lease_name.into()),
                namespace: Some(lease_namespace.into()),
                ..Default::default()
            },
            spec: Some(LeaseSpec {
                holder_identity: Some(identity.into()),
                lease_duration_seconds: Some(dur),
                acquire_time: Some(MicroTime(now)),
                renew_time: Some(MicroTime(now)),
                lease_transitions: Some(0),
                ..Default::default()
            }),
        }),
        Some(lease) => {
            let spec = lease.spec.as_ref().cloned().unwrap_or_default();
            let holder = spec.holder_identity.as_deref().unwrap_or("");
            if holder == identity {
                let mut next = lease.clone();
                let mut next_spec = spec;
                next_spec.holder_identity = Some(identity.into());
                next_spec.lease_duration_seconds = Some(dur);
                if next_spec.acquire_time.is_none() {
                    next_spec.acquire_time = Some(MicroTime(now));
                }
                next_spec.renew_time = Some(MicroTime(now));
                next.spec = Some(next_spec);
                LeaseAction::Renew(next)
            } else if is_lease_expired(&spec, now) {
                let mut next = lease.clone();
                let prev_transitions = spec.lease_transitions.unwrap_or(0);
                // 過去に別の所有者がいた場合（または既に遷移履歴がある場合）は遷移回数を進める
                let had_other_holder = !holder.trim().is_empty() || spec.acquire_time.is_some();
                let next_transitions = if had_other_holder { prev_transitions.saturating_add(1) } else { prev_transitions };
                next.spec = Some(LeaseSpec {
                    holder_identity: Some(identity.into()),
                    lease_duration_seconds: Some(dur),
                    acquire_time: Some(MicroTime(now)),
                    renew_time: Some(MicroTime(now)),
                    lease_transitions: Some(next_transitions),
                    ..Default::default()
                });
                LeaseAction::Takeover(next)
            } else {
                LeaseAction::Standby { holder: holder.to_string() }
            }
        }
    }
}

/// 終了時に自分がリーダーであれば即時解放するための Lease を組み立てる。
pub fn build_release_lease(existing: &Lease, identity: &str, now: Timestamp) -> Option<Lease> {
    let spec = existing.spec.as_ref()?;
    if spec.holder_identity.as_deref() != Some(identity) {
        return None;
    }
    let mut next = existing.clone();
    let mut next_spec = spec.clone();
    // API サーバーは期間 0 を拒否する。保持者を空にすれば期間を待たずに引き継げる。
    next_spec.holder_identity = None;
    next_spec.renew_time = Some(MicroTime(now));
    next.spec = Some(next_spec);
    Some(next)
}

/// 1 回の Lease 取得・更新試行の結果。
#[derive(Debug, PartialEq, Eq)]
enum StepOutcome {
    Acquired,
    Renewed,
    Standby,
    TransientError,
}

async fn try_acquire_or_renew(api: &Api<Lease>, cfg: &LeaderConfig) -> StepOutcome {
    let existing = match api.get_opt(&cfg.lease_name).await {
        Ok(x) => x,
        Err(e) => {
            eprintln!("{}", serde_json::json!({ "leader_error": { "op": "get", "lease": cfg.lease_name, "error": e.to_string() } }));
            return StepOutcome::TransientError;
        }
    };
    let now = Timestamp::now();
    match evaluate_lease(existing.as_ref(), &cfg.lease_name, &cfg.lease_namespace, &cfg.identity, now, cfg.lease_duration_s) {
        LeaseAction::Create(lease) => match api.create(&PostParams::default(), &lease).await {
            Ok(_) => StepOutcome::Acquired,
            Err(kube::Error::Api(ae)) if ae.code == 409 => StepOutcome::Standby,
            Err(e) => {
                eprintln!("{}", serde_json::json!({ "leader_error": { "op": "create", "lease": cfg.lease_name, "error": e.to_string() } }));
                StepOutcome::TransientError
            }
        },
        LeaseAction::Renew(lease) => match api.replace(&cfg.lease_name, &PostParams::default(), &lease).await {
            Ok(_) => StepOutcome::Renewed,
            Err(kube::Error::Api(ae)) if ae.code == 409 => StepOutcome::Standby,
            Err(e) => {
                eprintln!("{}", serde_json::json!({ "leader_error": { "op": "renew", "lease": cfg.lease_name, "error": e.to_string() } }));
                StepOutcome::TransientError
            }
        },
        LeaseAction::Takeover(lease) => match api.replace(&cfg.lease_name, &PostParams::default(), &lease).await {
            Ok(_) => StepOutcome::Acquired,
            Err(kube::Error::Api(ae)) if ae.code == 409 => StepOutcome::Standby,
            Err(e) => {
                eprintln!("{}", serde_json::json!({ "leader_error": { "op": "takeover", "lease": cfg.lease_name, "error": e.to_string() } }));
                StepOutcome::TransientError
            }
        },
        LeaseAction::Standby { .. } => StepOutcome::Standby,
    }
}

/// シャットダウン時に自分が保持している Lease をベストエフォートで解放する（フェイルオーバー短縮）。
///
/// 保持者が自分でなければ何もしない。直前に中断した更新が遅れて反映され 409 になったときは、
/// 読み直して 1 回だけやり直す。最大 8 秒かかり得るが、呼び出し側（main.rs）は 5 秒で待ちを
/// 打ち切る。その場合は期限切れで引き継がれる。
pub async fn release_lease(api: &Api<Lease>, cfg: &LeaderConfig) {
    for _ in 0..2 {
        let Ok(Ok(Some(existing))) = tokio::time::timeout(Duration::from_secs(2), api.get_opt(&cfg.lease_name)).await else {
            return;
        };
        let Some(released) = build_release_lease(&existing, &cfg.identity, Timestamp::now()) else {
            return;
        };
        match tokio::time::timeout(Duration::from_secs(2), api.replace(&cfg.lease_name, &PostParams::default(), &released)).await {
            Ok(Ok(_)) => {
                println!("{}", serde_json::json!({ "leader_released": { "lease": cfg.lease_name, "identity": cfg.identity } }));
                return;
            }
            Ok(Err(kube::Error::Api(ae))) if ae.code == 409 => continue,
            Ok(Err(e)) => {
                eprintln!("{}", serde_json::json!({ "leader_error": { "op": "release", "lease": cfg.lease_name, "error": e.to_string() } }));
                return;
            }
            Err(_) => {
                eprintln!("{}", serde_json::json!({ "leader_error": { "op": "release", "lease": cfg.lease_name, "error": "timeout" } }));
                return;
            }
        }
    }
}

/// リーダーが書き込みを止める期限（最後に成功した試行の開始からの時間）。有効期間の 2/3。
///
/// 他の Pod が引き継げるのは「サーバー記録の更新時刻 + 有効期間」以降で、更新時刻は試行開始より
/// 後に採られる。試行開始から有効期間より前に降格すれば、Lease 上の競合は起きない。残りの 1/3 は、
/// 降格の直前に送った書き込みリクエストが API サーバーへ届くまでの余裕にあてる。前提は、ノード間の
/// 時計が合っていること、送信済みの書き込みが余裕内に反映されること、プロセスが止まらないこと。
pub fn renew_deadline(lease_dur: Duration) -> Duration {
    lease_dur * 2 / 3
}

fn demote(cfg: &LeaderConfig, flag: &AtomicBool, tx: &watch::Sender<bool>, reason: &str) {
    flag.store(false, Ordering::SeqCst);
    let _ = tx.send(false);
    println!("{}", serde_json::json!({ "leader_lost": { "lease": cfg.lease_name, "identity": cfg.identity, "reason": reason } }));
}

/// バックグラウンドで Lease の取得・更新を続け、`is_leader` と watch チャネルを更新する。
///
/// 試行は開始時刻で数える。リーダーは、最後に成功した試行の開始から `renew_deadline` までに次の
/// 成功がなければ、API が遅くても無応答でも降格する（試行にも同じ期限を課す）。
pub async fn run_leader_loop(
    api: Api<Lease>,
    cfg: LeaderConfig,
    is_leader_flag: Arc<AtomicBool>,
    leader_tx: watch::Sender<bool>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let lease_dur = Duration::from_secs(u64::try_from(cfg.lease_duration_s.max(5)).unwrap_or(15));
    let deadline = renew_deadline(lease_dur);
    // client-go と同じく leaseDuration / 3（最小 1 秒）ごとに試行を始める（試行時間を含む）
    let retry_period = Duration::from_secs((lease_dur.as_secs() / 3).max(1));
    // 失敗した試行の次は周期の半分で再試行する。降格期限（2/3）までに少なくとも 1 回（既定の 15 秒
    // では 2 回）やり直せるようにして、すぐ返る失敗が 1 回あっても降格しないようにする
    let fail_retry = Duration::from_secs((retry_period.as_secs() / 2).max(1));
    // 最後に成功した試行の開始時刻。リーダーである間だけ持つ
    let mut last_ok_start: Option<Instant> = None;
    let mut currently_leader = false;
    // 降格した時刻。取り直すまで持つ（終了時に解放してよいかの判断に使う）
    let mut demoted_at: Option<Instant> = None;
    let mut next_attempt = Instant::now();

    'main: loop {
        if *shutdown_rx.borrow() {
            break;
        }
        if currently_leader && last_ok_start.is_none_or(|s| Instant::now() >= s + deadline) {
            currently_leader = false;
            last_ok_start = None;
            demoted_at = Some(Instant::now());
            demote(&cfg, &is_leader_flag, &leader_tx, "renew-expired");
        }

        if Instant::now() >= next_attempt {
            let attempt_start = Instant::now();
            next_attempt = attempt_start + retry_period;
            // リーダーは前回の成功から数えた期限まで、それ以外も 1 試行に期限を課す
            let limit = match last_ok_start {
                Some(s) if currently_leader => (s + deadline).saturating_duration_since(attempt_start),
                _ => deadline,
            };
            let outcome = tokio::select! {
                biased;
                res = shutdown_rx.changed() => {
                    if res.is_err() || *shutdown_rx.borrow() {
                        break 'main;
                    }
                    continue 'main;
                }
                res = tokio::time::timeout(limit, try_acquire_or_renew(&api, &cfg)) => match res {
                    Ok(o) => o,
                    Err(_) => {
                        eprintln!("{}", serde_json::json!({ "leader_error": { "op": "attempt", "lease": cfg.lease_name, "error": "timeout" } }));
                        StepOutcome::TransientError
                    }
                },
            };
            // 期限を過ぎてから届いた成功では、リーダーにならない（サーバー側の期限に余裕がない）
            let in_time = Instant::now() < attempt_start + deadline;
            match outcome {
                StepOutcome::Acquired | StepOutcome::Renewed if in_time => {
                    last_ok_start = Some(attempt_start);
                    demoted_at = None;
                    if !currently_leader {
                        currently_leader = true;
                        is_leader_flag.store(true, Ordering::SeqCst);
                        let _ = leader_tx.send(true);
                        println!(
                            "{}",
                            serde_json::json!({
                                "leader_acquired": {
                                    "lease": cfg.lease_name,
                                    "namespace": cfg.lease_namespace,
                                    "identity": cfg.identity,
                                    "leaseDurationSeconds": cfg.lease_duration_s,
                                }
                            })
                        );
                    }
                }
                StepOutcome::Standby => {
                    last_ok_start = None;
                    if currently_leader {
                        currently_leader = false;
                        demoted_at = Some(Instant::now());
                        demote(&cfg, &is_leader_flag, &leader_tx, "standby");
                    }
                }
                // 失敗・期限切れの成功。早めに再試行する。降格は次の周回の先頭で、期限に達していれば行う
                _ => next_attempt = attempt_start + fail_retry,
            }
            // 試行が周期より長引いたときは、待たずに次を始める
            next_attempt = next_attempt.max(Instant::now());
        }

        // 次の試行か、リーダーの降格期限の早いほうまで待つ
        let wake = match last_ok_start {
            Some(s) if currently_leader => next_attempt.min(s + deadline),
            _ => next_attempt,
        };
        tokio::select! {
            _ = tokio::time::sleep_until(wake) => {}
            res = shutdown_rx.changed() => {
                if res.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
        }
    }

    if currently_leader {
        is_leader_flag.store(false, Ordering::SeqCst);
        let _ = leader_tx.send(false);
    }
    // 降格の直後は解放しない。降格前に送った書き込みがまだ届き得るので、期限切れまで引き継がせない
    if demoted_at.is_some_and(|t| Instant::now() < t + (lease_dur - deadline)) {
        return;
    }
    // 実行中の試行を捨てたため、サーバーだけ自分が保持者になっていることがある。保持者が自分なら解放する
    release_lease(&api, &cfg).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(secs: i64) -> Timestamp {
        Timestamp::from_second(secs).unwrap()
    }

    #[test]
    fn creates_lease_when_missing() {
        let act = evaluate_lease(None, "l1", "mem-density", "pod-a", ts(1000), 15);
        let LeaseAction::Create(lease) = act else {
            panic!("expected Create, got {act:?}");
        };
        assert_eq!(lease.metadata.name.as_deref(), Some("l1"));
        assert_eq!(lease.metadata.namespace.as_deref(), Some("mem-density"));
        let spec = lease.spec.unwrap();
        assert_eq!(spec.holder_identity.as_deref(), Some("pod-a"));
        assert_eq!(spec.lease_duration_seconds, Some(15));
        assert_eq!(spec.lease_transitions, Some(0));
    }

    #[test]
    fn renews_own_lease_preserving_acquire_time_and_rv() {
        let existing = Lease {
            metadata: ObjectMeta {
                name: Some("l1".into()),
                namespace: Some("mem-density".into()),
                resource_version: Some("42".into()),
                ..Default::default()
            },
            spec: Some(LeaseSpec {
                holder_identity: Some("pod-a".into()),
                lease_duration_seconds: Some(15),
                acquire_time: Some(MicroTime(ts(1000))),
                renew_time: Some(MicroTime(ts(1005))),
                lease_transitions: Some(2),
                ..Default::default()
            }),
        };
        let LeaseAction::Renew(next) = evaluate_lease(Some(&existing), "l1", "mem-density", "pod-a", ts(1010), 15) else {
            panic!("expected Renew");
        };
        assert_eq!(next.metadata.resource_version.as_deref(), Some("42"));
        let spec = next.spec.unwrap();
        assert_eq!(spec.acquire_time.unwrap().0, ts(1000));
        assert_eq!(spec.renew_time.unwrap().0, ts(1010));
        assert_eq!(spec.lease_transitions, Some(2));
    }

    #[test]
    fn standby_while_other_holder_is_fresh_and_takeover_on_expiry() {
        let existing = Lease {
            metadata: ObjectMeta {
                name: Some("l1".into()),
                resource_version: Some("7".into()),
                ..Default::default()
            },
            spec: Some(LeaseSpec {
                holder_identity: Some("pod-a".into()),
                lease_duration_seconds: Some(15),
                acquire_time: Some(MicroTime(ts(1000))),
                renew_time: Some(MicroTime(ts(1000))),
                lease_transitions: Some(0),
                ..Default::default()
            }),
        };
        // 14 秒経過：まだ有効なので Standby
        assert_eq!(
            evaluate_lease(Some(&existing), "l1", "mem-density", "pod-b", ts(1014), 15),
            LeaseAction::Standby { holder: "pod-a".into() }
        );
        // 15 秒経過：期限切れなので Takeover（transitions 0 -> 1）
        let LeaseAction::Takeover(next) = evaluate_lease(Some(&existing), "l1", "mem-density", "pod-b", ts(1015), 15) else {
            panic!("expected Takeover");
        };
        assert_eq!(next.metadata.resource_version.as_deref(), Some("7"));
        let spec = next.spec.unwrap();
        assert_eq!(spec.holder_identity.as_deref(), Some("pod-b"));
        assert_eq!(spec.acquire_time.unwrap().0, ts(1015));
        assert_eq!(spec.lease_transitions, Some(1));
    }

    #[test]
    fn release_clears_holder_only_for_current_owner_and_allows_immediate_takeover() {
        let existing = Lease {
            metadata: ObjectMeta {
                name: Some("l1".into()),
                resource_version: Some("9".into()),
                ..Default::default()
            },
            spec: Some(LeaseSpec {
                holder_identity: Some("pod-a".into()),
                lease_duration_seconds: Some(15),
                acquire_time: Some(MicroTime(ts(1000))),
                renew_time: Some(MicroTime(ts(1005))),
                lease_transitions: Some(0),
                ..Default::default()
            }),
        };
        assert!(build_release_lease(&existing, "pod-b", ts(1006)).is_none());
        let released = build_release_lease(&existing, "pod-a", ts(1006)).unwrap();
        assert_eq!(released.metadata.resource_version.as_deref(), Some("9"));
        assert_eq!(released.spec.as_ref().unwrap().holder_identity, None);
        assert_eq!(released.spec.as_ref().unwrap().lease_duration_seconds, Some(15));

        // 解放直後に pod-b が即時 Takeover できること
        let LeaseAction::Takeover(taken) = evaluate_lease(Some(&released), "l1", "mem-density", "pod-b", ts(1006), 15) else {
            panic!("expected immediate Takeover after release");
        };
        assert_eq!(taken.spec.unwrap().lease_transitions, Some(1));
    }
}
