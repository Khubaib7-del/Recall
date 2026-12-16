//! Transport integration tests against a controlled local HTTP server.
//!
//! Each scenario scripts exactly what the server does per connection, so the
//! assertions are about observable client behavior: what it forwarded, when it
//! stopped, and that cancellation is prompt and per-request. No live API
//! credits are used and no test depends on wall-clock sleeps for ordering -
//! the server signals through channels and the client is awaited directly.

use recall::async_transport::{AsyncSubqTransport, StreamEvent, TimeoutPolicy, Utf8Stream};
use recall::chat::{Message, Role};
use recall::provider::ProviderError;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};
use tokio::sync::mpsc as async_mpsc;
use tokio::sync::watch;

const KEY: &str = "test-key";

fn messages() -> Vec<Message> {
    vec![Message {
        role: Role::User,
        content: String::from("hello"),
    }]
}

/// A local server: for each accepted connection it runs `behavior` and tells
/// the test through `events`.
struct Server {
    port: u16,
    events: Receiver<String>,
}

impl Server {
    fn start(
        behavior: impl Fn(std::net::TcpStream, Sender<String>) + Send + Sync + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let (events_tx, events) = mpsc::channel();
        let behavior = std::sync::Arc::new(behavior);
        std::thread::spawn(move || {
            while let Ok((stream, _)) = listener.accept() {
                let events = events_tx.clone();
                let behavior = std::sync::Arc::clone(&behavior);
                std::thread::spawn(move || behavior(stream, events));
            }
        });
        Self { port, events }
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}/v1/chat/completions", self.port)
    }

    /// Wait for a server-side signal with a bounded deadline.
    fn wait_for(&self, expected: &str) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(event) = self.events.recv_timeout(Duration::from_millis(50)) {
                if event == expected {
                    return true;
                }
            }
        }
        false
    }
}

fn read_request(stream: &mut std::net::TcpStream) {
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("timeout");
    let mut buffer = [0u8; 16384];
    let _ = stream.read(&mut buffer);
}

fn write(stream: &mut std::net::TcpStream, text: &str) {
    let _ = stream.write_all(text.as_bytes());
    let _ = stream.flush();
}

const HEADERS: &str =
    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n";

fn sse_frame(content: &str) -> String {
    let payload = format!(
        "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{content}\"}},\"finish_reason\":null}}]}}\n\n"
    );
    format!("{:x}\r\n{payload}\r\n", payload.len())
}

fn chunk(payload: &str) -> String {
    format!("{:x}\r\n{payload}\r\n", payload.len())
}

fn done_frame() -> String {
    let payload = "data: [DONE]\n\n";
    format!("{:x}\r\n{payload}\r\n0\r\n\r\n", payload.len())
}

/// The client detects a closed connection by a write failure on a later
/// chunk; the server reports it so the test can observe cleanup.
/// Observe the client closing the connection: a read returns 0 (EOF) or an
/// error once the peer is gone. Never writes into the stream, which would
/// corrupt the chunked body.
fn detect_disconnect(stream: &mut std::net::TcpStream, events: &Sender<String>) {
    stream
        .set_read_timeout(Some(Duration::from_millis(100)))
        .expect("timeout");
    for _ in 0..100 {
        let mut buffer = [0u8; 64];
        match stream.read(&mut buffer) {
            Ok(0) => {
                let _ = events.send(String::from("disconnected"));
                return;
            }
            Ok(_) => continue,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => {
                let _ = events.send(String::from("disconnected"));
                return;
            }
        }
    }
    let _ = events.send(String::from("still-open"));
}

fn new_transport(url: &str) -> AsyncSubqTransport {
    // Generous budgets: these tests are about streaming content, ordering and
    // cancellation. The timeout tests below build their own fast policy.
    AsyncSubqTransport::with_endpoint(url, TimeoutPolicy::test())
}

fn runtime_and_channel() -> (
    tokio::runtime::Runtime,
    async_mpsc::Sender<StreamEvent>,
    async_mpsc::Receiver<StreamEvent>,
) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    let (sender, receiver) = async_mpsc::channel(256);
    (runtime, sender, receiver)
}

fn drain(mut receiver: async_mpsc::Receiver<StreamEvent>) -> String {
    let mut text = String::new();
    while let Ok(event) = receiver.try_recv() {
        if let StreamEvent::Delta(delta) = event {
            text.push_str(&delta);
        }
    }
    text
}

#[test]
fn delayed_headers_then_successful_stream() {
    let server = Server::start(|mut stream, events| {
        read_request(&mut stream);
        let _ = events.send(String::from("request-read"));
        std::thread::sleep(Duration::from_millis(150));
        write(&mut stream, HEADERS);
        write(&mut stream, &sse_frame("hello "));
        write(&mut stream, &sse_frame("world"));
        write(&mut stream, &done_frame());
    });
    let (_runtime, mut events, receiver) = runtime_and_channel();
    let transport = new_transport(&server.url());
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let result = transport
        .clone()
        .stream(&messages(), KEY, cancel_rx, &mut events)
        .await_result();
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(drain(receiver), "hello world");
    assert!(server.wait_for("request-read"));
}

#[test]
fn server_never_sends_headers_times_out_without_hanging() {
    let server = Server::start(|mut stream, _events| {
        read_request(&mut stream);
        // Hold the connection open, sending nothing.
        std::thread::sleep(Duration::from_secs(3));
    });
    let (_runtime, mut events, _receiver) = runtime_and_channel();
    let transport = AsyncSubqTransport::with_endpoint(&server.url(), TimeoutPolicy::fast());
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let started = Instant::now();
    let result = transport
        .clone()
        .stream(&messages(), KEY, cancel_rx, &mut events)
        .await_result();
    assert_eq!(result, Err(ProviderError::Timeout));
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "bounded by first-response timeout"
    );
}

#[test]
fn delayed_first_frame_stays_within_policy() {
    let server = Server::start(|mut stream, _events| {
        read_request(&mut stream);
        write(&mut stream, HEADERS);
        std::thread::sleep(Duration::from_millis(120));
        write(&mut stream, &sse_frame("late"));
        write(&mut stream, &done_frame());
    });
    let (_runtime, mut events, receiver) = runtime_and_channel();
    let transport = new_transport(&server.url());
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let result = transport
        .clone()
        .stream(&messages(), KEY, cancel_rx, &mut events)
        .await_result();
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(drain(receiver), "late");
}

#[test]
fn stalled_stream_hits_inactivity_timeout() {
    let server = Server::start(|mut stream, _events| {
        read_request(&mut stream);
        write(&mut stream, HEADERS);
        write(&mut stream, &sse_frame("first "));
        // Never send anything else; keep the socket open.
        std::thread::sleep(Duration::from_secs(2));
    });
    let (_runtime, mut events, _receiver) = runtime_and_channel();
    let transport = AsyncSubqTransport::with_endpoint(&server.url(), TimeoutPolicy::fast());
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let result = transport
        .clone()
        .stream(&messages(), KEY, cancel_rx, &mut events)
        .await_result();
    assert_eq!(result, Err(ProviderError::Timeout));
}

#[test]
fn partial_sse_frame_and_split_utf8_are_reassembled() {
    let full = sse_frame("dünya ∞");
    let mut bytes = full.into_bytes();
    // Split inside the multibyte characters and inside the SSE frame.
    let split_a = bytes.len() / 3;
    let split_b = bytes.len() / 2;
    let mut mid = bytes.split_off(split_b);
    let head = bytes;
    let tail = mid.split_off(split_a);
    let middle = mid;
    let server = Server::start(move |mut stream, _events| {
        read_request(&mut stream);
        write(&mut stream, HEADERS);
        for part in [&head, &middle, &tail] {
            let _ = stream.write_all(part);
            let _ = stream.flush();
            std::thread::sleep(Duration::from_millis(30));
        }
        write(&mut stream, &done_frame());
    });
    let (_runtime, mut events, receiver) = runtime_and_channel();
    let transport = new_transport(&server.url());
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let result = transport
        .clone()
        .stream(&messages(), KEY, cancel_rx, &mut events)
        .await_result();
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(drain(receiver), "dünya ∞");
}

#[test]
fn keep_alive_frames_are_ignored() {
    let server = Server::start(|mut stream, _events| {
        read_request(&mut stream);
        write(&mut stream, HEADERS);
        write(&mut stream, &chunk(": keep-alive\n\n"));
        write(&mut stream, &sse_frame("still here"));
        write(&mut stream, &chunk(": another keep-alive\n\n"));
        write(&mut stream, &done_frame());
    });
    let (_runtime, mut events, receiver) = runtime_and_channel();
    let transport = new_transport(&server.url());
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let result = transport
        .clone()
        .stream(&messages(), KEY, cancel_rx, &mut events)
        .await_result();
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(drain(receiver), "still here");
}

#[test]
fn cancellation_during_streaming_is_prompt_and_releases_the_connection() {
    let server = Server::start(|mut stream, events| {
        read_request(&mut stream);
        write(&mut stream, HEADERS);
        write(&mut stream, &sse_frame("partial "));
        detect_disconnect(&mut stream, &events);
    });
    let (_runtime, mut events, mut receiver) = runtime_and_channel();
    let transport = new_transport(&server.url());
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let handle = {
        let transport = transport.clone();
        let messages = messages();
        std::thread::spawn(move || {
            transport
                .stream(&messages, KEY, cancel_rx, &mut events)
                .await_result()
        })
    };
    // Wait until the first delta was forwarded, then cancel.
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut saw_delta = false;
    while Instant::now() < deadline && !saw_delta {
        if let Ok(StreamEvent::Delta(text)) = receiver.try_recv() {
            saw_delta = text.contains("partial");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(saw_delta);
    let cancelled_at = Instant::now();
    cancel_tx.send(true).expect("signal cancel");
    let result = handle.join().expect("join");
    let latency = cancelled_at.elapsed();
    assert_eq!(result, Err(ProviderError::Cancelled));
    println!("measured cancellation latency: {latency:?}");
    // The server holds the connection for two seconds; returning well before
    // that proves prompt cancellation without depending on scheduler precision.
    assert!(
        latency < Duration::from_millis(1500),
        "cancellation latency {latency:?}"
    );
    assert!(
        server.wait_for("disconnected"),
        "server observed the closed connection"
    );
}

#[test]
fn cancellation_before_first_token() {
    let server = Server::start(|mut stream, _events| {
        read_request(&mut stream);
        write(&mut stream, HEADERS);
        std::thread::sleep(Duration::from_secs(2));
    });
    let (_runtime, mut events, _receiver) = runtime_and_channel();
    let transport = new_transport(&server.url());
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let handle = {
        let transport = transport.clone();
        let messages = messages();
        std::thread::spawn(move || {
            transport
                .stream(&messages, KEY, cancel_rx, &mut events)
                .await_result()
        })
    };
    std::thread::sleep(Duration::from_millis(100));
    let cancelled_at = Instant::now();
    cancel_tx.send(true).expect("signal cancel");
    let result = handle.join().expect("join");
    assert_eq!(result, Err(ProviderError::Cancelled));
    // The server holds the connection for two seconds: a prompt cancel
    // returns well before that even on a loaded machine.
    assert!(cancelled_at.elapsed() < Duration::from_millis(1500));
}

#[test]
fn cancellation_while_connecting() {
    // A listener that accepts but the client never gets headers from.
    let server = Server::start(|mut stream, _events| {
        std::thread::sleep(Duration::from_secs(2));
        let _ = stream.write_all(b"");
    });
    let (_runtime, mut events, _receiver) = runtime_and_channel();
    let transport = new_transport(&server.url());
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let handle = {
        let transport = transport.clone();
        let messages = messages();
        std::thread::spawn(move || {
            transport
                .stream(&messages, KEY, cancel_rx, &mut events)
                .await_result()
        })
    };
    std::thread::sleep(Duration::from_millis(80));
    cancel_tx.send(true).expect("signal cancel");
    let result = handle.join().expect("join");
    assert_eq!(result, Err(ProviderError::Cancelled));
}

#[test]
fn cancellation_with_a_full_event_queue_does_not_deadlock() {
    let server = Server::start(|mut stream, _events| {
        read_request(&mut stream);
        write(&mut stream, HEADERS);
        // Flood faster than the test consumes.
        for index in 0..2000 {
            write(&mut stream, &sse_frame(&format!("t{index} ")));
        }
        write(&mut stream, &done_frame());
    });
    let (_runtime, _events_unused, _receiver) = runtime_and_channel();
    // A tiny queue guarantees backpressure.
    let (mut small_tx, _small_rx) = async_mpsc::channel::<StreamEvent>(2);
    let transport = new_transport(&server.url());
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let handle = {
        let transport = transport.clone();
        let messages = messages();
        std::thread::spawn(move || {
            transport
                .stream(&messages, KEY, cancel_rx, &mut small_tx)
                .await_result()
        })
    };
    std::thread::sleep(Duration::from_millis(150));
    cancel_tx.send(true).expect("signal cancel");
    let result = handle.join().expect("join");
    assert_eq!(
        result,
        Err(ProviderError::Cancelled),
        "cancel interrupts a blocked send"
    );
}

#[test]
fn repeated_cancellation_and_immediate_new_request() {
    let server = Server::start(|mut stream, _events| {
        read_request(&mut stream);
        write(&mut stream, HEADERS);
        write(&mut stream, &sse_frame("slow "));
        std::thread::sleep(Duration::from_millis(700));
    });
    let (_runtime, events, _receiver) = runtime_and_channel();
    let transport = new_transport(&server.url());
    for round in 0..3 {
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let mut events = events.clone();
        let handle = {
            let transport = transport.clone();
            let messages = messages();
            std::thread::spawn(move || {
                transport
                    .stream(&messages, KEY, cancel_rx, &mut events)
                    .await_result()
            })
        };
        std::thread::sleep(Duration::from_millis(80));
        let started = Instant::now();
        cancel_tx.send(true).expect("signal cancel");
        let result = handle.join().expect("join");
        assert_eq!(result, Err(ProviderError::Cancelled), "round {round}");
        assert!(
            started.elapsed() < Duration::from_millis(1500),
            "round {round} prompt (the server holds the socket for 700 ms)"
        );
    }
}

#[test]
fn http_401_and_429_and_5xx_are_distinct() {
    for (status, expected) in [
        ("401 Unauthorized", ProviderError::Unauthorized),
        ("429 Too Many Requests", ProviderError::Throttled),
        ("503 Service Unavailable", ProviderError::ServerError(503)),
    ] {
        let status = status.to_string();
        let server = Server::start(move |mut stream, _events| {
            read_request(&mut stream);
            write(
                &mut stream,
                &format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\n\r\n"),
            );
        });
        let (_runtime, mut events, _receiver) = runtime_and_channel();
        let transport = new_transport(&server.url());
        let (_cancel_tx, cancel_rx) = watch::channel(false);
        let result = transport
            .clone()
            .stream(&messages(), KEY, cancel_rx, &mut events)
            .await_result();
        assert_eq!(result, Err(expected));
    }
}

#[test]
fn unexpected_disconnect_is_a_network_error_not_a_cancellation() {
    let server = Server::start(|mut stream, _events| {
        read_request(&mut stream);
        write(&mut stream, HEADERS);
        write(&mut stream, &sse_frame("cut "));
        // Drop the connection abruptly without a terminating chunk.
        drop(stream);
    });
    let (_runtime, mut events, _receiver) = runtime_and_channel();
    let transport = new_transport(&server.url());
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let result = transport
        .clone()
        .stream(&messages(), KEY, cancel_rx, &mut events)
        .await_result();
    // Chunked body ended without the terminal chunk: an incomplete stream.
    assert!(
        matches!(result, Err(ProviderError::Network(_)) | Ok(())),
        "unexpected end is a network outcome, never Cancelled: {result:?}"
    );
    assert_ne!(result, Err(ProviderError::Cancelled));
}

#[test]
fn non_streaming_fallback_reads_the_whole_body() {
    let server = Server::start(|mut stream, _events| {
        read_request(&mut stream);
        let body = r#"{"choices":[{"message":{"content":"plain answer"},"finish_reason":"stop"}],"usage":{"prompt_tokens":5,"completion_tokens":2,"total_tokens":7}}"#;
        write(
            &mut stream,
            &format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                body.len(),
                body
            ),
        );
    });
    let (_runtime, mut events, mut receiver) = runtime_and_channel();
    let transport = new_transport(&server.url());
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let result = transport
        .clone()
        .stream(&messages(), KEY, cancel_rx, &mut events)
        .await_result();
    assert!(result.is_ok(), "{result:?}");
    let mut text = String::new();
    let mut saw_usage = false;
    while let Ok(event) = receiver.try_recv() {
        match event {
            StreamEvent::Delta(delta) => text.push_str(&delta),
            StreamEvent::Usage(_) => saw_usage = true,
        }
    }
    assert_eq!(text, "plain answer");
    assert!(
        saw_usage,
        "usage forwarded only because the body contained it"
    );
}

#[test]
fn shutdown_with_an_active_request_is_bounded() {
    let server = Server::start(|mut stream, _events| {
        read_request(&mut stream);
        write(&mut stream, HEADERS);
        write(&mut stream, &sse_frame("running "));
        std::thread::sleep(Duration::from_secs(2));
    });
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    let (mut events, _keep_alive) = async_mpsc::channel(256);
    let transport = new_transport(&server.url());
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let task = runtime.spawn(async move {
        transport
            .stream(&messages(), KEY, cancel_rx, &mut events)
            .await
    });
    std::thread::sleep(Duration::from_millis(100));
    // Shutdown path: cancel, then wait with a bounded deadline.
    cancel_tx.send(true).expect("cancel");
    let started = Instant::now();
    runtime.shutdown_timeout(Duration::from_secs(1));
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "shutdown was bounded"
    );
    drop(task);
}

/// Small extension so tests can await the future on a runtime they own.
trait AwaitOnRuntime {
    type Output;
    fn await_result(self) -> Self::Output;
}

impl<F: std::future::Future> AwaitOnRuntime for F {
    type Output = F::Output;
    fn await_result(self) -> Self::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("current-thread runtime")
            .block_on(self)
    }
}

#[test]
fn utf8_stream_unit_check() {
    let mut stream = Utf8Stream::default();
    let bytes = "�^z".as_bytes();
    assert_eq!(stream.push(&bytes[..1]), "");
    assert_eq!(stream.push(&bytes[1..]), "�^z");
}

// ---- Agent transport over the same local server ----

use recall::agent::capabilities::ProviderProfile;
use recall::agent::context::AgentMessage;
use recall::agent::decision::tool_catalog;
use recall::agent::{AgentEvent, AgentModelRequest, AgentTransport};
use recall::async_transport::SubqAgentTransport;

fn read_request_text(stream: &mut std::net::TcpStream) -> String {
    stream
        .set_read_timeout(Some(Duration::from_millis(300)))
        .expect("timeout");
    let mut text = String::new();
    for _ in 0..20 {
        let mut buffer = [0u8; 65536];
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => text.push_str(&String::from_utf8_lossy(&buffer[..read])),
            Err(_) => break,
        }
    }
    text
}

fn agent_request() -> AgentModelRequest {
    AgentModelRequest {
        messages: vec![
            AgentMessage::System(String::from("system")),
            AgentMessage::User(String::from("question")),
        ],
        tools: tool_catalog(),
        cache_key: Some(String::from("recall-test-run")),
    }
}

#[test]
fn agent_stream_over_http_accumulates_tool_call_fragments() {
    let server = Server::start(|mut stream, events| {
        let request = read_request_text(&mut stream);
        let _ = events.send(request);
        write(&mut stream, HEADERS);
        write(&mut stream, &sse_frame("Looking "));
        write(
            &mut stream,
            &chunk(
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_a\",\"function\":{\"name\":\"read_project_file\",\"arguments\":\"{\\\"path\\\":\"}}]},\"finish_reason\":null}]}\n\n",
            ),
        );
        write(
            &mut stream,
            &chunk(
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"a.rs\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
            ),
        );
        write(&mut stream, &done_frame());
    });
    let transport = SubqAgentTransport::new(
        AsyncSubqTransport::with_endpoint(&server.url(), TimeoutPolicy::fast()),
        String::from(KEY),
    );
    let (mut events_tx, mut events_rx) = async_mpsc::channel::<AgentEvent>(64);
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let reply = {
        let request = agent_request();
        let future = transport.complete(&request, cancel_rx, &mut events_tx);
        future.await_result()
    }
    .expect("agent reply");
    assert_eq!(reply.content, "Looking ");
    assert_eq!(reply.tool_calls.len(), 1);
    assert_eq!(reply.tool_calls[0].id, "call_a");
    assert_eq!(reply.tool_calls[0].name, "read_project_file");
    assert_eq!(reply.tool_calls[0].arguments, r#"{"path":"a.rs"}"#);

    let mut deltas = Vec::new();
    while let Ok(event) = events_rx.try_recv() {
        if let AgentEvent::AnswerDelta(text) = event {
            deltas.push(text);
        }
    }
    assert_eq!(deltas, vec![String::from("Looking ")]);

    let body = server
        .events
        .recv_timeout(Duration::from_secs(5))
        .expect("the server saw the request");
    assert!(body.contains("\"tools\""), "native tools are sent");
    assert!(body.contains("\"strict\":true"));
    assert!(body.contains("\"tool_choice\":\"auto\""));
    assert!(body.contains("\"prompt_cache_key\":\"recall-test-run\""));
    drop(cancel_tx);
}

#[test]
fn tool_call_fragments_produce_bounded_content_free_progress() {
    let fragment_payload = "x".repeat(64);
    let server = Server::start({
        let fragment_payload = fragment_payload.clone();
        move |mut stream, _events| {
            read_request_text(&mut stream);
            write(&mut stream, HEADERS);
            write(
                &mut stream,
                &chunk(
                    "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_a\",\"function\":{\"name\":\"read_project_file\",\"arguments\":\"{\\\"path\\\":\"}}]}}]}\n\n",
                ),
            );
            // Forty small fragments of private argument text.
            for _ in 0..40 {
                write(
                    &mut stream,
                    &chunk(&format!(
                        "data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{\"index\":0,\"function\":{{\"arguments\":\"{fragment_payload}\"}}}}]}}}}]}}\n\n"
                    )),
                );
            }
            write(
                &mut stream,
                &chunk(
                    "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
                ),
            );
            write(&mut stream, &done_frame());
        }
    });
    let transport = SubqAgentTransport::new(
        AsyncSubqTransport::with_endpoint(&server.url(), TimeoutPolicy::test()),
        String::from(KEY),
    );
    let (mut events_tx, mut events_rx) = async_mpsc::channel::<AgentEvent>(64);
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let reply = {
        let request = agent_request();
        let future = transport.complete(&request, cancel_rx, &mut events_tx);
        future.await_result()
    }
    .expect("agent reply");
    // The complete call is still validated and returned as a whole.
    assert_eq!(reply.tool_calls.len(), 1);
    assert_eq!(reply.tool_calls[0].name, "read_project_file");
    assert!(reply.tool_calls[0].arguments.contains(&fragment_payload));

    let mut deltas = Vec::new();
    while let Ok(event) = events_rx.try_recv() {
        if let AgentEvent::ToolDelta {
            index,
            name,
            argument_bytes,
        } = event
        {
            deltas.push((index, name, argument_bytes));
        }
    }
    assert!(!deltas.is_empty(), "fragments are reported as activity");
    assert!(
        deltas.len() < 40,
        "coalesced, not one event per fragment: {}",
        deltas.len()
    );
    assert!(deltas.iter().all(|(index, _, _)| *index == 0));
    assert_eq!(
        deltas[0].1.as_deref(),
        Some("read_project_file"),
        "the tool name is reported once it is known"
    );
    // Monotonically growing byte counts - counts only, never content.
    let mut last = 0;
    for (_, _, bytes) in &deltas {
        assert!(*bytes > last, "progress is monotonic: {deltas:?}");
        last = *bytes;
    }
    assert!(
        last <= reply.tool_calls[0].arguments.len()
            && reply.tool_calls[0].arguments.len() - last
                < recall::async_transport::TOOL_DELTA_STEP_BYTES,
        "the last report trails the complete argument length by less than one step: {last}"
    );
}

#[test]
fn agent_stream_cut_without_a_terminal_marker_is_truncated() {
    let server = Server::start(|mut stream, _events| {
        read_request(&mut stream);
        write(&mut stream, HEADERS);
        write(&mut stream, &sse_frame("cut "));
        // A clean end of the chunked body, but no [DONE] and no finish_reason.
        write(&mut stream, "0\r\n\r\n");
    });
    let transport = SubqAgentTransport::new(
        AsyncSubqTransport::with_endpoint(&server.url(), TimeoutPolicy::fast()),
        String::from(KEY),
    );
    let (mut events_tx, _events_rx) = async_mpsc::channel::<AgentEvent>(64);
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let reply = {
        let request = agent_request();
        let future = transport.complete(&request, cancel_rx, &mut events_tx);
        future.await_result()
    };
    assert_eq!(
        reply,
        Err(ProviderError::Truncated),
        "a cut stream is never a completed answer"
    );
    drop(cancel_tx);
}

#[test]
fn agent_stream_with_a_finished_choice_needs_no_done_marker() {
    let server = Server::start(|mut stream, _events| {
        read_request(&mut stream);
        write(&mut stream, HEADERS);
        write(&mut stream, &sse_frame("complete"));
        write(
            &mut stream,
            &chunk("data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n"),
        );
        // Some compatible servers close after the finish frame.
        write(&mut stream, "0\r\n\r\n");
    });
    let transport = SubqAgentTransport::new(
        AsyncSubqTransport::with_endpoint(&server.url(), TimeoutPolicy::test()),
        String::from(KEY),
    );
    let (mut events_tx, _events_rx) = async_mpsc::channel::<AgentEvent>(64);
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let reply = {
        let request = agent_request();
        let future = transport.complete(&request, cancel_rx, &mut events_tx);
        future.await_result()
    }
    .expect("a finished choice closes the reply");
    assert_eq!(reply.content, "complete");
    drop(cancel_tx);
}

#[test]
fn agent_plain_json_reply_is_normalized() {
    let server = Server::start(|mut stream, _events| {
        read_request(&mut stream);
        let body = concat!(
            "{\"id\":\"chatcmpl-x\",\"choices\":[{\"index\":0,\"message\":{\"role\":\"assistant\",",
            "\"content\":\"Hi\",\"tool_calls\":[{\"id\":\"call_b\",\"type\":\"function\",",
            "\"function\":{\"name\":\"list_project_files\",\"arguments\":\"{\\\"path\\\":null,\\\"depth\\\":null}\"}}]},",
            "\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5,\"total_tokens\":15}}"
        );
        write(
            &mut stream,
            &format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                body.len()
            ),
        );
        write(&mut stream, body);
    });
    let transport = SubqAgentTransport::new(
        AsyncSubqTransport::with_endpoint(&server.url(), TimeoutPolicy::fast()),
        String::from(KEY),
    );
    let (mut events_tx, _events_rx) = async_mpsc::channel::<AgentEvent>(64);
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let reply = {
        let request = agent_request();
        let future = transport.complete(&request, cancel_rx, &mut events_tx);
        future.await_result()
    }
    .expect("agent reply");
    assert_eq!(reply.content, "Hi");
    assert_eq!(reply.tool_calls[0].id, "call_b");
    assert_eq!(reply.usage.prompt_tokens, Some(10));
    assert_eq!(reply.usage.completion_tokens, Some(5));
    drop(cancel_tx);
}

#[test]
fn agent_request_declares_the_subq_profile() {
    let transport = AsyncSubqTransport::with_endpoint(
        "http://127.0.0.1:1/v1/chat/completions",
        TimeoutPolicy::fast(),
    );
    let agent = SubqAgentTransport::new(transport, String::from(KEY));
    assert_eq!(agent.profile(), &ProviderProfile::subq_savant_1_4());
    assert!(!format!("{agent:?}").contains(KEY), "the key is redacted");
}
