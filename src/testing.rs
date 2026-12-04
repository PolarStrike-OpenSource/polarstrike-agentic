//! Test-only HTTP scaffolding: a real server on a real socket.
//!
//! The provider adapters are transports, and a transport tested only through its pure
//! parse helpers is tested at exactly the layer where nothing goes wrong. The interesting
//! failures live in the parts a unit test usually skips: which header carried the key,
//! whether a 429's `Retry-After` was read before the body was consumed, what a mid-stream
//! disconnect does to a streaming reply, whether a scrubbed error body still reaches the
//! caller.
//!
//! So this module stands up an actual HTTP/1.1 server on `127.0.0.1:0` and lets the real
//! `reqwest` client talk to it. It is `#[cfg(test)]` and never ships.
//!
//! Deliberately hand-rolled rather than pulled from a mock-HTTP crate: the crate's whole
//! premise is a small, auditable dependency surface, and a test-only dependency is still a
//! dependency that a supply-chain audit has to reason about.

#![allow(dead_code)] // Individual test modules use different subsets of this scaffolding.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

/// One canned HTTP response.
#[derive(Debug, Clone)]
pub struct MockResponse {
    /// The status line code.
    pub status: u16,
    /// Extra headers, beyond `Content-Length` and `Connection: close`.
    pub headers: Vec<(String, String)>,
    /// The response body, sent verbatim.
    pub body: Vec<u8>,
    /// Close the socket after this many body bytes instead of sending all of it, the way
    /// a real streaming endpoint dies mid-reply.
    pub truncate_after: Option<usize>,
}

impl MockResponse {
    /// A `200 OK` carrying `body` as JSON.
    pub fn json(body: impl Into<String>) -> Self {
        Self {
            status: 200,
            headers: vec![("content-type".into(), "application/json".into())],
            body: body.into().into_bytes(),
            truncate_after: None,
        }
    }

    /// A `200 OK` carrying `body` as an SSE stream.
    pub fn sse(body: impl Into<String>) -> Self {
        Self {
            status: 200,
            headers: vec![("content-type".into(), "text/event-stream".into())],
            body: body.into().into_bytes(),
            truncate_after: None,
        }
    }

    /// A non-success status carrying `body`.
    pub fn status(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: body.into().into_bytes(),
            truncate_after: None,
        }
    }

    /// A response carrying raw bytes, the wire shape no `String` can hold, e.g. an
    /// endpoint that answers JSON headers with bytes that are not UTF-8.
    pub fn octets(status: u16, body: Vec<u8>) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body,
            truncate_after: None,
        }
    }

    /// Add a response header.
    #[must_use]
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// Announce a body longer than what is actually sent, then drop the connection, the
    /// mid-stream disconnect a "thinking" model's long silent phase produces in practice.
    #[must_use]
    pub fn truncated_after(mut self, bytes: usize) -> Self {
        self.truncate_after = Some(bytes);
        self
    }
}

/// One request the server received.
#[derive(Debug, Clone)]
pub struct RecordedRequest {
    /// The HTTP method.
    pub method: String,
    /// The request target, including the query string.
    pub path: String,
    /// Lower-cased header names paired with their values.
    pub headers: Vec<(String, String)>,
    /// The request body, if any.
    pub body: String,
}

impl RecordedRequest {
    /// The first value of `name` (case-insensitive).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// The body parsed as JSON.
    ///
    /// # Panics
    ///
    /// If the body is not valid JSON, in a test that is a failed expectation, not a
    /// condition to handle.
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body).expect("request body was not JSON")
    }
}

/// A local HTTP server that replays canned responses in order.
///
/// Every response closes its connection, so each request lands on a fresh socket and the
/// ordering is deterministic regardless of client-side connection pooling.
pub struct MockServer {
    addr: SocketAddr,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    handle: JoinHandle<()>,
}

/// Bind a loopback listener on an ephemeral port, retrying briefly before giving up.
///
/// The one call in this harness that can fail for a reason having nothing to do with the code
/// under test. The suite opens **115** of these, 99 of them in the library target alone, and a
/// run launched immediately after another still has the previous run's sockets in `TIME_WAIT`.
/// A single `expect` there turns a transient shortage into a panic, and a panic inside a test
/// is a failed test: the suite reported two unrelated tests failing together, in a target that
/// passed on every run before and after, with nothing in the output naming a cause.
///
/// A suite that fails once in thirty runs is worse than one that fails always, because the
/// failure teaches nobody anything and the green runs are what get believed. Retrying is not a
/// workaround for a defect in the crate. There is no defect in the crate here; it is the
/// harness declining to report the machine's bookkeeping as this crate's verdict.
///
/// If it still cannot bind, it says why, with the operating system's own error. The next
/// occurrence names itself instead of arriving as two anonymous failures.
async fn bind_ephemeral() -> TcpListener {
    const ATTEMPTS: u32 = 8;
    let mut last: Option<std::io::Error> = None;
    for attempt in 0..ATTEMPTS {
        match TcpListener::bind("127.0.0.1:0").await {
            Ok(listener) => return listener,
            Err(error) => {
                last = Some(error);
                // Backs off, because the condition it waits out is a kernel table draining,
                // not a lock being released. No paused clocks anywhere in this suite, so a
                // real sleep is a real sleep here.
                tokio::time::sleep(std::time::Duration::from_millis(5 * u64::from(attempt + 1)))
                    .await;
            }
        }
    }
    panic!(
        "the mock server could not bind a loopback port in {ATTEMPTS} attempts: \
         {last:?}. This suite opens 115 short-lived listeners, and this is the machine \
         running out of them rather than a failure of the code under test -- said out \
         loud here instead of surfacing as an unexplained test failure."
    );
}

impl MockServer {
    /// Bind an ephemeral port and serve `responses` in order. Once they are exhausted the
    /// server answers `500` so an unexpected extra request fails loudly instead of hanging.
    pub async fn start(responses: Vec<MockResponse>) -> Self {
        let listener = bind_ephemeral().await;
        let addr = listener.local_addr().expect("local addr");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&requests);
        let queue = Arc::new(Mutex::new(responses.into_iter().collect::<Vec<_>>()));

        let handle = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let sink = Arc::clone(&sink);
                let queue = Arc::clone(&queue);
                tokio::spawn(async move {
                    let _ = serve_one(stream, sink, queue).await;
                });
            }
        });

        Self {
            addr,
            requests,
            handle,
        }
    }

    /// A single-response server, the common case.
    pub async fn with(response: MockResponse) -> Self {
        Self::start(vec![response]).await
    }

    /// The base URL to hand an adapter, e.g. `http://127.0.0.1:53411`.
    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Every request received so far, in order.
    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.requests
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    /// The first request received.
    ///
    /// # Panics
    ///
    /// If no request has arrived.
    pub fn first_request(&self) -> RecordedRequest {
        self.requests()
            .into_iter()
            .next()
            .expect("no request reached the mock server")
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

/// Read one request, record it, and write the next canned response.
async fn serve_one(
    mut stream: TcpStream,
    sink: Arc<Mutex<Vec<RecordedRequest>>>,
    queue: Arc<Mutex<Vec<MockResponse>>>,
) -> std::io::Result<()> {
    // Read headers up to the blank line, then exactly `Content-Length` body bytes.
    let mut buffer = Vec::new();
    let head_end = loop {
        if let Some(index) = find_subslice(&buffer, b"\r\n\r\n") {
            break index + 4;
        }
        let mut chunk = [0u8; 4096];
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            return Ok(()); // client hung up before sending a complete head
        }
        buffer.extend_from_slice(&chunk[..read]);
    };

    let head = String::from_utf8_lossy(&buffer[..head_end]).to_string();
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let path = parts.next().unwrap_or_default().to_string();

    let mut headers = Vec::new();
    let mut content_length = 0usize;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim().to_ascii_lowercase();
        let value = value.trim().to_string();
        if name == "content-length" {
            content_length = value.parse().unwrap_or(0);
        }
        headers.push((name, value));
    }

    let mut body = buffer[head_end..].to_vec();
    while body.len() < content_length {
        let mut chunk = [0u8; 4096];
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }

    sink.lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .push(RecordedRequest {
            method,
            path,
            headers,
            body: String::from_utf8_lossy(&body).to_string(),
        });

    let response = {
        let mut queue = queue.lock().unwrap_or_else(|poison| poison.into_inner());
        if queue.is_empty() {
            MockResponse::status(500, "mock server: no response queued for this request")
        } else {
            queue.remove(0)
        }
    };

    let mut head = format!(
        "HTTP/1.1 {} {}\r\n",
        response.status,
        reason(response.status)
    );
    for (name, value) in &response.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    // Always advertise the FULL length: a truncated response is one whose body stops
    // short of what it promised, which is exactly the failure being simulated.
    head.push_str(&format!("content-length: {}\r\n", response.body.len()));
    head.push_str("connection: close\r\n\r\n");

    stream.write_all(head.as_bytes()).await?;
    let body = match response.truncate_after {
        Some(cut) => &response.body[..cut.min(response.body.len())],
        None => &response.body[..],
    };
    stream.write_all(body).await?;
    stream.flush().await?;
    // A graceful shutdown makes the client see a clean EOF for a complete body, and a
    // short read for a truncated one.
    let _ = stream.shutdown().await;
    Ok(())
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        408 => "Request Timeout",
        409 => "Conflict",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Status",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_mock_server_records_requests_and_replays_responses_in_order() {
        let server = MockServer::start(vec![
            MockResponse::json(r#"{"n":1}"#),
            MockResponse::status(429, "slow down").header("retry-after", "7"),
        ])
        .await;
        let client = reqwest::Client::new();

        let first = client
            .post(format!("{}/v1/chat", server.base_url()))
            .header("authorization", "Bearer sk-test")
            .json(&serde_json::json!({"hello": "world"}))
            .send()
            .await
            .unwrap();
        assert_eq!(first.status(), 200);
        assert_eq!(first.text().await.unwrap(), r#"{"n":1}"#);

        let second = client
            .get(format!("{}/v1/models", server.base_url()))
            .send()
            .await
            .unwrap();
        assert_eq!(second.status(), 429);
        assert_eq!(second.headers()["retry-after"], "7");

        // A third request past the queue is an explicit failure, not a hang.
        let third = client
            .get(format!("{}/v1/models", server.base_url()))
            .send()
            .await
            .unwrap();
        assert_eq!(third.status(), 500);

        let requests = server.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].path, "/v1/chat");
        assert_eq!(requests[0].header("Authorization"), Some("Bearer sk-test"));
        assert_eq!(requests[0].json()["hello"], serde_json::json!("world"));
        assert_eq!(requests[1].method, "GET");
        assert_eq!(server.first_request().path, "/v1/chat");
        assert!(requests[1].header("nonexistent").is_none());
    }

    #[tokio::test]
    async fn a_truncated_response_surfaces_as_a_transport_error() {
        let server = MockServer::with(
            MockResponse::sse("data: {\"a\":1}\n\ndata: {\"b\":2}\n\n").truncated_after(10),
        )
        .await;
        let response = reqwest::Client::new()
            .get(server.base_url())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        // The body promised more than arrived, so reading it fails at the transport layer.
        assert!(response.text().await.is_err());
    }

    #[tokio::test]
    async fn a_request_body_larger_than_one_read_is_reassembled_whole() {
        // The socket is read in 4 KiB chunks, so any body past the first chunk arrives
        // across several reads. Recording only what the first read happened to carry would
        // silently truncate every large request an adapter sends, and then every
        // "what went on the wire" assertion in the provider tests would be asserting a
        // prefix while believing it asserted the whole call.
        let server = MockServer::with(MockResponse::json("{}")).await;
        let payload = "x".repeat(64 * 1024);
        let response = reqwest::Client::new()
            .post(server.base_url())
            .json(&serde_json::json!({ "prompt": payload }))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);

        let recorded = server.first_request();
        assert_eq!(
            recorded.json()["prompt"],
            serde_json::json!(payload),
            "the recorded body must be the whole payload, not the first read of it"
        );
        // The recorded body is exactly as long as the client said it would be.
        let declared: usize = recorded
            .header("content-length")
            .expect("reqwest sends content-length for a sized body")
            .parse()
            .expect("content-length is a number");
        assert_eq!(recorded.body.len(), declared);
    }

    #[tokio::test]
    async fn a_client_that_hangs_up_mid_body_records_what_arrived_instead_of_hanging() {
        // A body that stops short of its declared `Content-Length` is what a killed client
        // or a dropped connection looks like. The server must record the partial call and
        // answer, not block forever waiting for the bytes that will never come, a hang
        // here would stall the whole test suite rather than fail one test.
        let server = MockServer::with(MockResponse::json(r#"{"ok":true}"#)).await;
        let mut socket = TcpStream::connect(server.addr).await.unwrap();
        socket
            .write_all(b"POST /v1/chat HTTP/1.1\r\ncontent-length: 100\r\n\r\npartial")
            .await
            .unwrap();
        socket.shutdown().await.unwrap(); // half-close: no more body is coming

        let mut response = String::new();
        socket.read_to_string(&mut response).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "response: {response}");
        let recorded = server.first_request();
        assert_eq!(recorded.method, "POST");
        assert_eq!(
            recorded.body, "partial",
            "only the bytes that actually arrived are recorded"
        );
    }

    #[tokio::test]
    async fn a_head_that_never_completes_is_not_recorded_as_a_request() {
        // A connection that dies mid-head never made a request. Recording one anyway would
        // put a phantom entry in front of `first_request()`, so an adapter test asserting
        // "the key went in this header" would read a call the adapter never sent.
        let server = MockServer::with(MockResponse::json("{}")).await;
        let mut socket = TcpStream::connect(server.addr).await.unwrap();
        socket
            .write_all(b"POST /v1/chat HTTP/1.1\r\ncontent-len")
            .await
            .unwrap();
        socket.shutdown().await.unwrap();

        let mut response = String::new();
        socket.read_to_string(&mut response).await.unwrap();
        assert!(
            response.is_empty(),
            "an incomplete head must not be answered: {response}"
        );
        assert!(
            server.requests().is_empty(),
            "an incomplete head must not appear as a recorded request"
        );
    }

    #[tokio::test]
    async fn response_builders_carry_their_status_and_headers() {
        assert_eq!(MockResponse::json("{}").status, 200);
        assert_eq!(MockResponse::sse("data: x").status, 200);
        let response = MockResponse::status(503, "down").header("x-test", "1");
        assert_eq!(response.status, 503);
        assert_eq!(response.headers.last().unwrap().1, "1");
        assert_eq!(
            MockResponse::json("{}").truncated_after(1).truncate_after,
            Some(1)
        );
        // Raw octets survive the builder byte-for-byte, the constructor exists precisely
        // for bodies no `String` can carry.
        let raw = MockResponse::octets(200, vec![0xff, 0x00, 0x9f]);
        assert_eq!(raw.status, 200);
        assert_eq!(raw.body, vec![0xff, 0x00, 0x9f]);
        // The PAIRS, not merely non-emptiness. `reason` ends in a `_ => "Status"` catch-all,
        // so `!reason(x).is_empty()` holds for all 65 536 `u16` values. It would survive
        // deleting the entire lookup table, while reading like coverage of it. Adapter tests
        // parse this status line (`assert!(response.starts_with("HTTP/1.1 200"))`), so a
        // wrong phrase is a real scaffolding defect that predicate could never catch.
        for (status, phrase) in [
            (200, "OK"),
            (400, "Bad Request"),
            (401, "Unauthorized"),
            (404, "Not Found"),
            (408, "Request Timeout"),
            (409, "Conflict"),
            (429, "Too Many Requests"),
            (500, "Internal Server Error"),
            (502, "Bad Gateway"),
            (503, "Service Unavailable"),
        ] {
            assert_eq!(reason(status), phrase, "reason phrase for {status}");
        }
        // And the fallback is reachable and distinct, so an unmapped status is visibly
        // unmapped rather than silently wrong.
        assert_eq!(reason(599), "Status");
        assert!(find_subslice(b"abcdef", b"cd").is_some());
        assert!(find_subslice(b"abc", b"zz").is_none());
    }
}
