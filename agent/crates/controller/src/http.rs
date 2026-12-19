//! density-controller の HTTP/1.1 サーバー（ダッシュボード・`/summary`・`/admit`・`/metrics`・`/healthz`・`/extender/prioritize`）。
//!
//! kube-scheduler が POST する `/extender/prioritize` のリクエストボディを受け取るため、
//! ヘッダ＋ボディ（`Content-Length` および `Transfer-Encoding: chunked`）を最大 1 MiB・2 秒タイムアウトで境界付き読み取りする。

use crate::ui::{build_state_with_leader, state_to_json, DashboardState};
use report::admit::{plan_to_prometheus, Plan};
use report::score::{prioritize, ExtenderArgs, ScoreConfig};
use report::{to_prometheus, Summary};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;

const MAX_REQUEST_BYTES: usize = 1_048_576;
const MAX_CONCURRENT_CONNECTIONS: usize = 16;
const MAX_BUSY_RESPONSES: usize = 16;
const READ_TIMEOUT: Duration = Duration::from_secs(2);
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const BUSY_WRITE_TIMEOUT: Duration = Duration::from_millis(500);
const ACCEPT_ERROR_BACKOFF: Duration = Duration::from_millis(100);
const MAX_DRAIN_CHUNKS: usize = 16; // 最大 64 KiB で打ち切り、単一スレッド実行環境の飢餓を防ぐ

/// HTTP ハンドラーが必要とするコントローラーの現在状態と整形フック。
pub trait ControllerView: Send + Sync {
    fn snapshot(&self) -> (Summary, Plan);
    fn apply_taints(&self) -> bool;
    fn leader_elect(&self) -> bool {
        false
    }
    fn is_leader(&self) -> bool {
        true
    }
    fn taint_sync_errors(&self) -> usize;
    fn score_config(&self) -> &ScoreConfig;
    fn render_html(&self, state: &DashboardState) -> String;
}

/// HTTP サーバーの共有状態（接続ごとに `Arc` で共有）。
pub struct HttpServer<V: ControllerView> {
    pub view: Arc<V>,
    pub extender_requests: AtomicU64,
    pub extender_errors: AtomicU64,
    conn_limit: Arc<Semaphore>,
    busy_limit: Arc<Semaphore>,
}

impl<V: ControllerView> HttpServer<V> {
    pub fn new(view: Arc<V>) -> Self {
        Self::with_max_connections(view, MAX_CONCURRENT_CONNECTIONS)
    }

    pub fn with_max_connections(view: Arc<V>, max_connections: usize) -> Self {
        let cap = max_connections.max(1);
        Self {
            view,
            extender_requests: AtomicU64::new(0),
            extender_errors: AtomicU64::new(0),
            conn_limit: Arc::new(Semaphore::new(cap)),
            busy_limit: Arc::new(Semaphore::new(MAX_BUSY_RESPONSES)),
        }
    }

    pub fn extender_stats(&self) -> (u64, u64) {
        (self.extender_requests.load(Ordering::Relaxed), self.extender_errors.load(Ordering::Relaxed))
    }

    pub fn dashboard_state(&self) -> DashboardState {
        let (s, p) = self.view.snapshot();
        let (reqs, errs) = self.extender_stats();
        build_state_with_leader(
            s,
            p,
            self.view.score_config(),
            self.view.apply_taints(),
            self.view.leader_elect(),
            self.view.is_leader(),
            self.view.taint_sync_errors(),
            reqs,
            errs,
        )
    }
}

/// Scheduler Extender のメトリクスを Prometheus 形式で返す。
pub fn extender_prometheus(requests: u64, errors: u64) -> String {
    format!(
        "# HELP memdensity_extender_requests_total Scheduler extender prioritize requests handled\n\
         # TYPE memdensity_extender_requests_total counter\n\
         memdensity_extender_requests_total {requests}\n\
         # HELP memdensity_extender_errors_total Scheduler extender prioritize requests that failed validation or decoding\n\
         # TYPE memdensity_extender_errors_total counter\n\
         memdensity_extender_errors_total {errors}\n"
    )
}

/// Taint 制御の状態・エラー数を Prometheus 形式で返す。
pub fn taint_prometheus(apply_taints: bool, sync_errors: usize) -> String {
    format!(
        "# HELP memdensity_taint_apply_enabled Whether controller is applying full taints (1=active, 0=dry-run)\n\
         # TYPE memdensity_taint_apply_enabled gauge\n\
         memdensity_taint_apply_enabled {}\n\
         # HELP memdensity_taint_sync_errors Taint sync errors in the latest tick\n\
         # TYPE memdensity_taint_sync_errors gauge\n\
         memdensity_taint_sync_errors {}\n",
        usize::from(apply_taints),
        sync_errors
    )
}

/// Leader Election のリーダー保持状態を Prometheus 形式で返す。
pub fn leader_prometheus(is_leader: bool) -> String {
    format!(
        "# HELP memdensity_controller_is_leader Whether this controller replica currently holds leadership (1=leader, 0=standby)\n\
         # TYPE memdensity_controller_is_leader gauge\n\
         memdensity_controller_is_leader {}\n",
        usize::from(is_leader)
    )
}

/// HTTP リスナーを受け付け続けるメインループ。
/// 同時接続数と 503 応答タスク数を制限し、64Mi メモリ上限のコンテナが接続フラッドで OOM しないようにする。
pub async fn serve_loop<V: ControllerView + 'static>(listener: TcpListener, state: Arc<HttpServer<V>>) {
    loop {
        let Ok((sock, _)) = listener.accept().await else {
            tokio::time::sleep(ACCEPT_ERROR_BACKOFF).await;
            continue;
        };
        if let Ok(permit) = state.conn_limit.clone().try_acquire_owned() {
            let state = state.clone();
            tokio::spawn(async move {
                let _permit = permit;
                handle_connection(sock, &state).await;
            });
        } else if let Ok(busy_permit) = state.busy_limit.clone().try_acquire_owned() {
            tokio::spawn(async move {
                let _permit = busy_permit;
                let resp = HttpResp::json_error("503 Service Unavailable", "同時接続数が上限に達しました");
                write_http_response(sock, &resp, BUSY_WRITE_TIMEOUT).await;
            });
        }
    }
}

async fn handle_connection<V: ControllerView>(mut sock: TcpStream, state: &HttpServer<V>) {
    let resp = match tokio::time::timeout(READ_TIMEOUT, read_http_request(&mut sock)).await {
        Ok(Ok(req)) => dispatch(&req, state),
        Ok(Err(ReadError::TooLarge)) => HttpResp::json_error("413 Payload Too Large", "リクエストが 1 MiB を超えました"),
        Ok(Err(ReadError::BadRequest(msg))) => HttpResp::json_error("400 Bad Request", &msg),
        Ok(Err(ReadError::Closed)) => return,
        Err(_) => HttpResp::json_error("408 Request Timeout", "HTTP リクエストの読み取りが時間切れになりました"),
    };
    write_http_response(sock, &resp, WRITE_TIMEOUT).await;
}

async fn write_http_response(mut sock: TcpStream, resp: &HttpResp, write_timeout: Duration) {
    let extra_headers = if resp.ctype.starts_with("text/html") {
        "Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src 'self'; img-src 'self' data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\nReferrer-Policy: no-referrer\r\n"
    } else {
        ""
    };
    let wire = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nX-Content-Type-Options: nosniff\r\n{}Connection: close\r\n\r\n",
        resp.status,
        resp.ctype,
        resp.body.len(),
        extra_headers
    );
    // 未読の受信データがカーネルに残ったまま close() すると TCP RST が飛ぶため、
    // 到着済みバイトを捨ててから書き込み + FIN 送信（shutdown）を行う
    let mut drain = [0u8; 4096];
    for _ in 0..MAX_DRAIN_CHUNKS {
        if !matches!(sock.try_read(&mut drain), Ok(n) if n > 0) {
            break;
        }
    }
    let ok = tokio::time::timeout(write_timeout, async {
        sock.write_all(wire.as_bytes()).await?;
        sock.write_all(resp.body.as_bytes()).await?;
        sock.flush().await?;
        sock.shutdown().await
    })
    .await
    .is_ok_and(|r| r.is_ok());
    if ok {
        // 応答完了直後にクライアント側の FIN 到達（または短い待機）まで受信して RST を抑える
        let _ = tokio::time::timeout(Duration::from_millis(20), async {
            for _ in 0..MAX_DRAIN_CHUNKS {
                match sock.read(&mut drain).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        })
        .await;
    }
}

struct ParsedRequest {
    method: String,
    path: String,
    body: Vec<u8>,
}

struct HttpResp {
    status: &'static str,
    ctype: &'static str,
    body: String,
}

impl HttpResp {
    fn ok(ctype: &'static str, body: String) -> Self {
        Self { status: "200 OK", ctype, body }
    }

    fn json_error(status: &'static str, msg: &str) -> Self {
        Self { status, ctype: "application/json", body: serde_json::json!({ "error": msg }).to_string() }
    }
}

fn dispatch<V: ControllerView>(req: &ParsedRequest, state: &HttpServer<V>) -> HttpResp {
    let path = req.path.split('?').next().unwrap_or("/");
    match path {
        "/extender/prioritize" => {
            if req.method != "POST" {
                return HttpResp::json_error("405 Method Not Allowed", "POST のみ受け付けます");
            }
            state.extender_requests.fetch_add(1, Ordering::Relaxed);
            match serde_json::from_slice::<ExtenderArgs>(&req.body) {
                Ok(args) => {
                    let (_, p) = state.view.snapshot();
                    let list = prioritize(state.view.score_config(), &p, &args);
                    HttpResp::ok("application/json", serde_json::to_string(&list).unwrap_or_default())
                }
                Err(e) => {
                    state.extender_errors.fetch_add(1, Ordering::Relaxed);
                    HttpResp::json_error("400 Bad Request", &format!("ExtenderArgs JSON を解釈できません: {e}"))
                }
            }
        }
        "/healthz" => HttpResp::ok("text/plain; charset=utf-8", "ok\n".into()),
        "/metrics" => {
            let (s, p) = state.view.snapshot();
            let (reqs, errs) = state.extender_stats();
            let body = to_prometheus(&s)
                + &plan_to_prometheus(&p)
                + &taint_prometheus(state.view.apply_taints(), state.view.taint_sync_errors())
                + &leader_prometheus(state.view.is_leader())
                + &extender_prometheus(reqs, errs);
            HttpResp::ok("text/plain; version=0.0.4", body)
        }
        "/summary" => {
            let (s, _) = state.view.snapshot();
            HttpResp::ok("application/json", serde_json::to_string(&s).unwrap_or_default())
        }
        "/admit" => {
            let (_, p) = state.view.snapshot();
            HttpResp::ok("application/json", serde_json::to_string(&p).unwrap_or_default())
        }
        "/api/state" => {
            if req.method != "GET" {
                return HttpResp::json_error("405 Method Not Allowed", "GET のみ受け付けます");
            }
            HttpResp::ok("application/json", state_to_json(&state.dashboard_state()))
        }
        "/" | "/index.html" => HttpResp::ok("text/html; charset=utf-8", state.view.render_html(&state.dashboard_state())),
        _ => HttpResp::json_error("404 Not Found", "不明なパスです"),
    }
}

enum ReadError {
    Closed,
    TooLarge,
    BadRequest(String),
}

async fn read_http_request(sock: &mut TcpStream) -> Result<ParsedRequest, ReadError> {
    let mut buf = Vec::with_capacity(2048);
    let head_end = read_until_headers(sock, &mut buf).await?;
    let head = std::str::from_utf8(&buf[..head_end]).map_err(|_| ReadError::BadRequest("ヘッダが UTF-8 ではありません".into()))?;
    let mut lines = head.split("\r\n");
    let req_line = lines.next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().ok_or_else(|| ReadError::BadRequest("HTTP メソッドがありません".into()))?.to_string();
    let path = parts.next().ok_or_else(|| ReadError::BadRequest("HTTP パスがありません".into()))?.to_string();

    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    for line in lines {
        let Some((name, val)) = line.split_once(':') else { continue };
        if name.eq_ignore_ascii_case("content-length") {
            let len: usize = val.trim().parse().map_err(|_| ReadError::BadRequest("Content-Length が不正です".into()))?;
            if let Some(prev) = content_length {
                if prev != len {
                    return Err(ReadError::BadRequest("Content-Length が重複し一致しません".into()));
                }
            }
            content_length = Some(len);
        } else if name.eq_ignore_ascii_case("transfer-encoding") && val.to_ascii_lowercase().contains("chunked") {
            chunked = true;
        }
    }

    if content_length.is_some() && chunked {
        return Err(ReadError::BadRequest("Content-Length と Transfer-Encoding: chunked は併用できません".into()));
    }

    let rest = head_end + 4;
    if let Some(len) = content_length {
        if len > MAX_REQUEST_BYTES || rest.saturating_add(len) > MAX_REQUEST_BYTES {
            return Err(ReadError::TooLarge);
        }
        while buf.len() < rest + len {
            read_more(sock, &mut buf, 0).await?;
        }
        return Ok(ParsedRequest { method, path, body: buf[rest..rest + len].to_vec() });
    }
    if chunked {
        let body = read_chunked_body(sock, &mut buf, rest).await?;
        return Ok(ParsedRequest { method, path, body });
    }
    Ok(ParsedRequest { method, path, body: Vec::new() })
}

async fn read_until_headers(sock: &mut TcpStream, buf: &mut Vec<u8>) -> Result<usize, ReadError> {
    loop {
        if let Some(pos) = find_double_crlf(buf) {
            return Ok(pos);
        }
        if buf.len() >= MAX_REQUEST_BYTES {
            return Err(ReadError::TooLarge);
        }
        read_more(sock, buf, 0).await?;
    }
}

async fn read_more(sock: &mut TcpStream, buf: &mut Vec<u8>, used_elsewhere: usize) -> Result<(), ReadError> {
    let mut tmp = [0u8; 4096];
    let n = sock.read(&mut tmp).await.map_err(|e| ReadError::BadRequest(format!("ソケット読取エラー: {e}")))?;
    if n == 0 {
        return Err(ReadError::Closed);
    }
    if buf.len().saturating_add(used_elsewhere).saturating_add(n) > MAX_REQUEST_BYTES {
        return Err(ReadError::TooLarge);
    }
    buf.extend_from_slice(&tmp[..n]);
    Ok(())
}

async fn read_chunked_body(sock: &mut TcpStream, buf: &mut Vec<u8>, rest: usize) -> Result<Vec<u8>, ReadError> {
    // ヘッダ部分を先に切り離し、buf + body の合算ヒープ使用量を MAX_REQUEST_BYTES 以内に保つ
    buf.drain(..rest);
    let mut body = Vec::new();
    loop {
        let line_end = loop {
            if let Some(rel) = find_crlf(buf) {
                break rel;
            }
            read_more(sock, buf, body.len()).await?;
        };
        let size_line = std::str::from_utf8(&buf[..line_end])
            .map_err(|_| ReadError::BadRequest("chunk サイズが不正です".into()))?
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let size = usize::from_str_radix(size_line, 16).map_err(|_| ReadError::BadRequest("chunk サイズが 16 進数ではありません".into()))?;
        buf.drain(..line_end + 2);
        if size == 0 {
            while buf.len() < 2 {
                read_more(sock, buf, body.len()).await?;
            }
            return Ok(body);
        }
        if size > MAX_REQUEST_BYTES || body.len().saturating_add(size) > MAX_REQUEST_BYTES {
            return Err(ReadError::TooLarge);
        }
        while buf.len() < size + 2 {
            read_more(sock, buf, body.len()).await?;
        }
        if &buf[size..size + 2] != b"\r\n" {
            return Err(ReadError::BadRequest("chunk 末尾に CRLF がありません".into()));
        }
        body.extend(buf.drain(..size));
        buf.drain(..2);
    }
}

fn find_double_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn find_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(2).position(|w| w == b"\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use report::admit::{Decision, Plan};
    use report::score::HostPriority;
    use report::{NodeLine, Summary};
    use tokio::net::TcpStream as ClientStream;

    struct MockView {
        summary: Summary,
        plan: Plan,
        score_cfg: ScoreConfig,
    }

    impl ControllerView for MockView {
        fn snapshot(&self) -> (Summary, Plan) {
            (self.summary.clone(), self.plan.clone())
        }
        fn apply_taints(&self) -> bool {
            true
        }
        fn taint_sync_errors(&self) -> usize {
            0
        }
        fn score_config(&self) -> &ScoreConfig {
            &self.score_cfg
        }
        fn render_html(&self, state: &DashboardState) -> String {
            crate::ui::render_dashboard(state, "mock fallback")
        }
    }

    fn sample_server() -> Arc<HttpServer<MockView>> {
        let summary = Summary {
            nodes_reporting: 2,
            nodes_counted: 2,
            pods: 20,
            mem_total_bytes: 8 << 30,
            swap_lent_bytes: 1 << 30,
            swap_lent_used_bytes: 512 << 20,
            nodes_saved: 0.125,
            saving_month: Some(0.75),
            currency: "EUR".into(),
            nodes: vec![
                NodeLine { node: "node-a".into(), verdict: "counted", lent_used_bytes: 256 << 20, node_equivalents: 0.06, psi_full: 0.2, pods: 10, age_s: 5 },
                NodeLine { node: "node-b".into(), verdict: "counted", lent_used_bytes: 256 << 20, node_equivalents: 0.06, psi_full: 0.1, pods: 10, age_s: 5 },
            ],
        };
        let plan = Plan {
            nodes: vec![
                Decision { node: "node-a".into(), full: false, changed: false, reason: "open", slots: Some(10), footprint_bytes: Some(200 << 20), psi_full: 0.2 },
                Decision { node: "node-b".into(), full: false, changed: false, reason: "open", slots: Some(2), footprint_bytes: Some(200 << 20), psi_full: 0.1 },
                Decision { node: "node-full".into(), full: true, changed: false, reason: "no-slots", slots: Some(0), footprint_bytes: Some(200 << 20), psi_full: 0.0 },
            ],
            full: vec!["node-full".into()],
            capped: 0,
            slots_open: 12,
        };
        Arc::new(HttpServer::new(Arc::new(MockView { summary, plan, score_cfg: ScoreConfig::default() })))
    }

    async fn spawn_test_server(server: Arc<HttpServer<MockView>>) -> std::net::SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(serve_loop(listener, server));
        addr
    }

    async fn send_raw(addr: std::net::SocketAddr, chunks: &[&[u8]]) -> (String, String) {
        let mut stream = ClientStream::connect(addr).await.unwrap();
        for c in chunks {
            stream.write_all(c).await.unwrap();
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let mut out = Vec::new();
        stream.read_to_end(&mut out).await.unwrap();
        let s = String::from_utf8(out).unwrap();
        let (head, body) = s.split_once("\r\n\r\n").unwrap();
        (head.to_string(), body.to_string())
    }

    #[tokio::test]
    async fn extender_prioritize_handles_split_writes_and_chunked_bodies() {
        let srv = sample_server();
        let addr = spawn_test_server(srv).await;

        // 1) NodeNames (PascalCase) でヘッダとボディを分割送信
        let payload = r#"{"Pod":{"metadata":{"name":"sbx"}},"NodeNames":["node-a","node-b","node-full"]}"#;
        let hdr = format!("POST /extender/prioritize HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n", payload.len());
        let (head, body) = send_raw(addr, &[hdr.as_bytes(), &payload.as_bytes()[..10], &payload.as_bytes()[10..]]).await;
        assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
        let got: Vec<HostPriority> = serde_json::from_str(&body).unwrap();
        assert_eq!(
            got,
            vec![
                HostPriority { host: "node-a".into(), score: 10 },
                HostPriority { host: "node-b".into(), score: 2 },
                HostPriority { host: "node-full".into(), score: 0 },
            ]
        );

        // 2) Nodes.items（nodeCacheCapable=false）+ Transfer-Encoding: chunked
        let cbody = r#"{"Pod":{},"Nodes":{"items":[{"metadata":{"name":"node-b"}},{"metadata":{"name":"missing"}}]}}"#;
        let chunked = format!(
            "POST /extender/prioritize HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{cbody}\r\n0\r\n\r\n",
            cbody.len()
        );
        let (head, body) = send_raw(addr, &[chunked.as_bytes()]).await;
        assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
        let got: Vec<HostPriority> = serde_json::from_str(&body).unwrap();
        assert_eq!(got, vec![HostPriority { host: "node-b".into(), score: 2 }, HostPriority { host: "missing".into(), score: 5 }]);

        // 3) 不正 JSON・不正メソッド・過大 Content-Length・healthz・metrics
        let (head, _) = send_raw(addr, &[b"POST /extender/prioritize HTTP/1.1\r\nContent-Length: 3\r\n\r\nnot"]).await;
        assert!(head.starts_with("HTTP/1.1 400 Bad Request"), "{head}");

        let (head, _) = send_raw(addr, &[b"GET /extender/prioritize HTTP/1.1\r\n\r\n"]).await;
        assert!(head.starts_with("HTTP/1.1 405 Method Not Allowed"), "{head}");

        let (head, _) = send_raw(addr, &[b"POST /extender/prioritize HTTP/1.1\r\nContent-Length: 9999999\r\n\r\n"]).await;
        assert!(head.starts_with("HTTP/1.1 413 Payload Too Large"), "{head}");

        let (head, body) = send_raw(addr, &[b"GET /healthz HTTP/1.1\r\n\r\n"]).await;
        assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
        assert_eq!(body, "ok\n");

        let (head, body) = send_raw(addr, &[b"GET /metrics HTTP/1.1\r\n\r\n"]).await;
        assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
        assert!(body.contains("memdensity_extender_requests_total 3\n"), "{body}");
        assert!(body.contains("memdensity_extender_errors_total 1\n"), "{body}");

        let (head, _) = send_raw(addr, &[b"GET /nope HTTP/1.1\r\n\r\n"]).await;
        assert!(head.starts_with("HTTP/1.1 404 Not Found"), "{head}");

        // 4) 境界・ヘッダ異常系：u64::MAX の Content-Length（panic せず 413）、CL+chunked 併用（400）、過大 chunked（413）
        let (head, _) = send_raw(addr, &[b"POST /extender/prioritize HTTP/1.1\r\nContent-Length: 18446744073709551615\r\n\r\n"]).await;
        assert!(head.starts_with("HTTP/1.1 413 Payload Too Large"), "{head}");

        let (head, _) = send_raw(addr, &[b"POST /extender/prioritize HTTP/1.1\r\nContent-Length: 2\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n"]).await;
        assert!(head.starts_with("HTTP/1.1 400 Bad Request"), "{head}");

        let huge_chunk_hdr = format!("POST /extender/prioritize HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n", MAX_REQUEST_BYTES + 1);
        let (head, _) = send_raw(addr, &[huge_chunk_hdr.as_bytes()]).await;
        assert!(head.starts_with("HTTP/1.1 413 Payload Too Large"), "{head}");
    }

    #[tokio::test]
    async fn concurrency_limit_returns_503_when_saturated_and_recovers() {
        let view = sample_server().view.clone();
        let srv = Arc::new(HttpServer::with_max_connections(view, 2));
        let addr = spawn_test_server(srv).await;

        // 2 本の未完了接続を張り、上限 2 枠を埋める
        let mut held1 = ClientStream::connect(addr).await.unwrap();
        held1.write_all(b"POST /extender/prioritize HTTP/1.1\r\nContent-Length: 10\r\n\r\n").await.unwrap();
        let mut held2 = ClientStream::connect(addr).await.unwrap();
        held2.write_all(b"POST /extender/prioritize HTTP/1.1\r\nContent-Length: 10\r\n\r\n").await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;

        // 3 本目は 503 Service Unavailable で即拒否される
        let (head, _) = send_raw(addr, &[b"GET /healthz HTTP/1.1\r\n\r\n"]).await;
        assert!(head.starts_with("HTTP/1.1 503 Service Unavailable"), "{head}");

        // 既存接続を閉じると枠が戻り、4 本目は 200 OK になる
        drop(held1);
        drop(held2);
        tokio::time::sleep(Duration::from_millis(50)).await;
        let (head, body) = send_raw(addr, &[b"GET /healthz HTTP/1.1\r\n\r\n"]).await;
        assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
        assert_eq!(body, "ok\n");
    }

    #[tokio::test]
    async fn api_state_and_root_html_return_expected_payload_and_security_headers() {
        let srv = sample_server();
        let addr = spawn_test_server(srv).await;

        let (head, body) = send_raw(addr, &[b"GET /api/state HTTP/1.1\r\n\r\n"]).await;
        assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
        assert!(head.contains("X-Content-Type-Options: nosniff"), "{head}");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["summary"]["nodesReporting"], 2);
        assert_eq!(v["plan"]["slotsOpen"], 12);
        assert_eq!(v["controller"]["applyTaints"], true);
        assert_eq!(v["scores"].as_array().unwrap().len(), 3);

        let (head, _) = send_raw(addr, &[b"POST /api/state HTTP/1.1\r\nContent-Length: 2\r\n\r\n{}"]).await;
        assert!(head.starts_with("HTTP/1.1 405 Method Not Allowed"), "{head}");

        let (head, html) = send_raw(addr, &[b"GET / HTTP/1.1\r\n\r\n"]).await;
        assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
        assert!(head.contains("X-Content-Type-Options: nosniff"), "{head}");
        assert!(head.contains("Content-Security-Policy:"), "{head}");
        assert!(head.contains("Referrer-Policy: no-referrer"), "{head}");
        assert!(html.contains("<!DOCTYPE html>"), "{html}");
        assert!(html.contains("id=\"initial-state\""), "{html}");
    }

    fn extract_memdensity_identifiers(text: &str) -> Vec<String> {
        let mut out = Vec::new();
        let bytes = text.as_bytes();
        let mut i = 0;
        while let Some(rel) = text[i..].find("memdensity_") {
            let start = i + rel;
            let mut end = start;
            while end < bytes.len() && (bytes[end].is_ascii_lowercase() || bytes[end].is_ascii_digit() || bytes[end] == b'_') {
                end += 1;
            }
            let ident = &text[start..end];
            if !out.iter().any(|x| x == ident) {
                out.push(ident.to_string());
            }
            i = end;
        }
        out
    }

    #[tokio::test]
    async fn monitoring_assets_match_exported_prometheus_metrics() {
        let srv = sample_server();
        let addr = spawn_test_server(srv).await;
        let (head, metrics_body) = send_raw(addr, &[b"GET /metrics HTTP/1.1\r\n\r\n"]).await;
        assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
        let exported = extract_memdensity_identifiers(&metrics_body);

        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../deploy/monitoring");
        let dash_raw = std::fs::read_to_string(root.join("grafana-dashboard.json")).unwrap();
        let dash: serde_json::Value = serde_json::from_str(&dash_raw).unwrap();
        assert_eq!(dash["schemaVersion"], 39);
        assert_eq!(dash["uid"], "mem-density-stage3");
        assert!(!dash["panels"].as_array().unwrap().is_empty());

        let rules_raw = std::fs::read_to_string(root.join("prometheus-rules.yaml")).unwrap();
        assert!(
            !rules_raw.contains(" and count("),
            "count() はラベルを落とすため binary set 演算には on() または by/without を指定してください"
        );
        assert!(
            rules_raw.contains("memdensity_slots_open == 0 and on() count(memdensity_node_slots) > 0"),
            "MemDensityNoOpenSlots の PromQL に on() 指定がありません"
        );
        for (file, content) in [("grafana-dashboard.json", dash_raw), ("prometheus-rules.yaml", rules_raw)] {
            let refs = extract_memdensity_identifiers(&content);
            assert!(!refs.is_empty(), "{file} に memdensity_ 指標がありません");
            for name in refs {
                assert!(exported.contains(&name), "{file} が参照する指標 {name} が /metrics 出力 ({exported:?}) にありません");
            }
        }
    }
}
