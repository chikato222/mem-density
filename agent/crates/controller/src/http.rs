//! density-controller の HTTP/1.1 サーバー（ダッシュボード・`/summary`・`/admit`・`/metrics`・`/healthz`・`/extender/prioritize`）。
//!
//! kube-scheduler が POST する `/extender/prioritize` のリクエストボディを受け取るため、
//! ヘッダ＋ボディ（`Content-Length` および `Transfer-Encoding: chunked`）を最大 1 MiB・2 秒タイムアウトで境界付き読み取りする。

use report::admit::{plan_to_prometheus, Plan};
use report::score::{prioritize, ExtenderArgs, ScoreConfig};
use report::{to_prometheus, Summary};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const MAX_REQUEST_BYTES: usize = 1_048_576;
const READ_TIMEOUT: Duration = Duration::from_secs(2);

/// HTTP ハンドラーが必要とするコントローラーの現在状態と整形フック。
pub trait ControllerView: Send + Sync {
    fn snapshot(&self) -> (Summary, Plan);
    fn apply_taints(&self) -> bool;
    fn taint_sync_errors(&self) -> usize;
    fn score_config(&self) -> &ScoreConfig;
    fn render_html(&self, s: &Summary, p: &Plan) -> String;
}

/// HTTP サーバーの共有状態（接続ごとに `Arc` で共有）。
pub struct HttpServer<V: ControllerView> {
    pub view: Arc<V>,
    pub extender_requests: AtomicU64,
    pub extender_errors: AtomicU64,
}

impl<V: ControllerView> HttpServer<V> {
    pub fn new(view: Arc<V>) -> Self {
        Self { view, extender_requests: AtomicU64::new(0), extender_errors: AtomicU64::new(0) }
    }

    pub fn extender_stats(&self) -> (u64, u64) {
        (self.extender_requests.load(Ordering::Relaxed), self.extender_errors.load(Ordering::Relaxed))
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

/// HTTP リスナーを受け付け続けるメインループ。
pub async fn serve_loop<V: ControllerView + 'static>(listener: TcpListener, state: Arc<HttpServer<V>>) {
    loop {
        let Ok((sock, _)) = listener.accept().await else { continue };
        let state = state.clone();
        tokio::spawn(async move {
            handle_connection(sock, &state).await;
        });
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
    let wire = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        resp.status,
        resp.ctype,
        resp.body.len()
    );
    let _ = sock.write_all(wire.as_bytes()).await;
    let _ = sock.write_all(resp.body.as_bytes()).await;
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
        "/" | "/index.html" => {
            let (s, p) = state.view.snapshot();
            HttpResp::ok("text/html; charset=utf-8", state.view.render_html(&s, &p))
        }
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
            content_length = Some(len);
        } else if name.eq_ignore_ascii_case("transfer-encoding") && val.to_ascii_lowercase().contains("chunked") {
            chunked = true;
        }
    }

    let rest = head_end + 4;
    if let Some(len) = content_length {
        if rest + len > MAX_REQUEST_BYTES || len > MAX_REQUEST_BYTES {
            return Err(ReadError::TooLarge);
        }
        while buf.len() < rest + len {
            read_more(sock, &mut buf).await?;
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
        read_more(sock, buf).await?;
    }
}

async fn read_more(sock: &mut TcpStream, buf: &mut Vec<u8>) -> Result<(), ReadError> {
    let mut tmp = [0u8; 4096];
    let n = sock.read(&mut tmp).await.map_err(|e| ReadError::BadRequest(format!("ソケット読取エラー: {e}")))?;
    if n == 0 {
        return Err(ReadError::Closed);
    }
    if buf.len() + n > MAX_REQUEST_BYTES {
        return Err(ReadError::TooLarge);
    }
    buf.extend_from_slice(&tmp[..n]);
    Ok(())
}

async fn read_chunked_body(sock: &mut TcpStream, buf: &mut Vec<u8>, mut pos: usize) -> Result<Vec<u8>, ReadError> {
    let mut body = Vec::new();
    loop {
        let line_end = loop {
            if let Some(rel) = find_crlf(&buf[pos..]) {
                break pos + rel;
            }
            read_more(sock, buf).await?;
        };
        let size_line = std::str::from_utf8(&buf[pos..line_end])
            .map_err(|_| ReadError::BadRequest("chunk サイズが不正です".into()))?
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let size = usize::from_str_radix(size_line, 16).map_err(|_| ReadError::BadRequest("chunk サイズが 16 進数ではありません".into()))?;
        pos = line_end + 2;
        if size == 0 {
            while buf.len() < pos + 2 {
                read_more(sock, buf).await?;
            }
            return Ok(body);
        }
        if body.len().saturating_add(size) > MAX_REQUEST_BYTES {
            return Err(ReadError::TooLarge);
        }
        while buf.len() < pos + size + 2 {
            read_more(sock, buf).await?;
        }
        body.extend_from_slice(&buf[pos..pos + size]);
        if &buf[pos + size..pos + size + 2] != b"\r\n" {
            return Err(ReadError::BadRequest("chunk 末尾に CRLF がありません".into()));
        }
        pos += size + 2;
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
        fn render_html(&self, _s: &Summary, _p: &Plan) -> String {
            "<html>ok</html>".into()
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
        for (file, content) in [("grafana-dashboard.json", dash_raw), ("prometheus-rules.yaml", rules_raw)] {
            let refs = extract_memdensity_identifiers(&content);
            assert!(!refs.is_empty(), "{file} に memdensity_ 指標がありません");
            for name in refs {
                assert!(exported.contains(&name), "{file} が参照する指標 {name} が /metrics 出力 ({exported:?}) にありません");
            }
        }
    }
}
