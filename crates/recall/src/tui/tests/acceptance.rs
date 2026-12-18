//! Integrated acceptance through the production pipeline: real `Worker`,
//! real HTTP transport against a scripted local provider, real temporary
//! workspaces and disposable SQLite.
//!
//! This is simulation, not live evidence: the provider is scripted and no
//! model or personal credential is used. What is real is everything else -
//! the reducer, effect execution, worker threads, filesystem scope, tool
//! execution, rendering and storage.

use super::*;

fn stamp() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("{}-{nanos}", std::process::id())
}

/// A disposable workspace directory with the given files.
fn workspace(tag: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("recall-acceptance-{tag}-{}", stamp()));
    for (path, content) in files {
        let path = dir.join(path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, content).unwrap();
    }
    dir
}

/// One SSE frame carrying a native tool call.
fn tool_frame(id: &str, name: &str, arguments: &str) -> Vec<u8> {
    let payload = serde_json::json!({
        "choices": [{
            "delta": {"tool_calls": [{
                "index": 0,
                "id": id,
                "function": {"name": name, "arguments": arguments}
            }]},
            "finish_reason": "tool_calls"
        }]
    });
    format!("data: {payload}\n\ndata: [DONE]\n\n").into_bytes()
}

/// One SSE frame carrying a final answer.
fn answer_frame(text: &str) -> Vec<u8> {
    let payload = serde_json::json!({
        "choices": [{"delta": {"content": text}, "finish_reason": "stop"}]
    });
    format!("data: {payload}\n\ndata: [DONE]\n\n").into_bytes()
}

/// A scripted provider: for request `index`, write the frames `reply`
/// returns. Every connection is a real HTTP request/response.
fn scripted_provider(
    requests: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    reply: impl Fn(usize) -> Vec<u8> + Send + Sync + 'static,
) -> u16 {
    let (port, _server) = spawn_server(move |mut stream| {
        read_request(&mut stream);
        let index = requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n");
        let _ = stream.write_all(&reply(index));
        let _ = stream.flush();
    });
    port
}

fn pipeline_with_provider(port: u16) -> Pipeline {
    let mut pipeline = Pipeline::new(None);
    let (worker, receiver) = worker_with(&format!("http://127.0.0.1:{port}/v1/chat/completions"));
    pipeline.worker = worker;
    pipeline._receiver = receiver;
    pipeline
}

fn open_workspace(pipeline: &mut Pipeline, dir: &std::path::Path) {
    pipeline.state.project_dir = dir.to_path_buf();
    pipeline.state.project_kind = Some(crate::project::ProjectKind::Directory);
    pipeline.state.project_blocked = None;
    pipeline.state.project = dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| String::from("workspace"));
}

/// Pump worker events until the agent run reaches a terminal state.
fn pump_agent(pipeline: &mut Pipeline) -> bool {
    pump_until(
        pipeline,
        |event| matches!(event, AppEvent::Agent { event, .. } if matches!(event.as_ref(), AgentEvent::Finished(_))),
    )
}

fn answer_text(pipeline: &Pipeline) -> String {
    pipeline
        .state
        .transcript
        .iter()
        .rev()
        .find(|entry| entry.role == app::ChatRole::Assistant)
        .map(|entry| entry.text.clone())
        .unwrap_or_default()
}

#[test]
fn a_read_only_investigation_on_a_document_workspace_completes() {
    let dir = workspace(
        "docs",
        &[(
            "NOTES.md",
            "# Project notes\n\nProvider consent is required before sharing.\n",
        )],
    );
    let requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let port = scripted_provider(std::sync::Arc::clone(&requests), |index| {
        if index == 0 {
            tool_frame(
                "call_1",
                "read_project_file",
                r#"{"path":"NOTES.md","start_line":null,"end_line":null}"#,
            )
        } else {
            answer_frame("Consent is required before sharing [E1].")
        }
    });
    let mut pipeline = pipeline_with_provider(port);
    open_workspace(&mut pipeline, &dir);
    pipeline.send("/project trust");
    assert_eq!(
        pipeline.state.project_access,
        crate::project::ProjectAccess::Trusted
    );

    // Atlas over a workspace with no indexed source files says so, instead of
    // implying that a symbol was searched for and absent.
    pipeline.send("/atlas symbols ProviderConsent");
    let atlas_done = pump_until(&mut pipeline, |event| {
        matches!(event, AppEvent::ToolFinished { .. })
    });
    assert!(atlas_done, "the Atlas query answered");
    let panel = pipeline
        .state
        .tool_output
        .as_ref()
        .map(|panel| panel.lines.join("\n"))
        .unwrap_or_default();
    assert!(
        panel.contains("no source files are indexed"),
        "a document-only workspace is distinguished from a missing symbol: {panel}"
    );
    pipeline.feed(AppEvent::Key(app::Key::Esc));

    pipeline.state.provider_consent.grant_session();
    pipeline.send(
        "Investigate how provider consent is described. Use the project tools.\n\n\
         Do not modify any files.",
    );
    assert!(pump_agent(&mut pipeline), "the run finished");
    assert_eq!(requests.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert_eq!(
        pipeline.state.last_task_outcome,
        Some(crate::agent::TaskOutcome::Completed),
        "a read-only investigation is completed, not a failed edit"
    );
    assert!(
        !pipeline
            .state
            .notice_text()
            .unwrap_or("")
            .contains("no changes made"),
        "no false NoChanges warning"
    );
    assert!(
        pipeline.state.composer.is_empty(),
        "the answered prompt is not restored into the composer"
    );
    assert!(answer_text(&pipeline).contains("[E1]"));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_read_only_investigation_on_a_rust_workspace_finds_provider_consent() {
    let dir = workspace(
        "rust",
        &[(
            "src/lib.rs",
            "pub struct ProviderConsent {\n    granted: bool,\n}\n\n\
             impl ProviderConsent {\n    pub fn is_granted(&self) -> bool {\n        self.granted\n    }\n}\n",
        )],
    );
    let requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let port = scripted_provider(std::sync::Arc::clone(&requests), |index| {
        if index == 0 {
            tool_frame(
                "call_1",
                "read_project_file",
                r#"{"path":"src/lib.rs","start_line":null,"end_line":null}"#,
            )
        } else {
            answer_frame("ProviderConsent is defined in src/lib.rs [E1].")
        }
    });
    let mut pipeline = pipeline_with_provider(port);
    open_workspace(&mut pipeline, &dir);
    pipeline.send("/project trust");

    pipeline.send("/atlas symbols ProviderConsent");
    let atlas_done = pump_until(&mut pipeline, |event| {
        matches!(event, AppEvent::ToolFinished { .. })
    });
    assert!(atlas_done);
    let panel = pipeline
        .state
        .tool_output
        .as_ref()
        .map(|panel| panel.lines.join("\n"))
        .unwrap_or_default();
    assert!(
        panel.contains("ProviderConsent") && !panel.contains("no source files are indexed"),
        "{panel}"
    );
    pipeline.feed(AppEvent::Key(app::Key::Esc));

    pipeline.send("Investigate where ProviderConsent is defined. Do not modify any files.");
    // The sharing prompt is answered through the real reducer: navigate to
    // "Allow for session" and confirm. Nothing is pre-granted.
    let prompted = pump_until(&mut pipeline, |event| {
        matches!(event, AppEvent::Agent { event, .. }
            if matches!(event.as_ref(), AgentEvent::ApprovalNeeded { .. }))
    });
    assert!(prompted, "provider sharing was requested");
    assert!(pipeline.state.approval.is_some());
    pipeline.feed(AppEvent::Key(app::Key::Right));
    pipeline.feed(AppEvent::Key(app::Key::Enter));
    assert!(pump_agent(&mut pipeline), "the run finished");
    assert_eq!(requests.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert_eq!(
        pipeline.state.last_task_outcome,
        Some(crate::agent::TaskOutcome::Completed)
    );
    assert!(answer_text(&pipeline).contains("src/lib.rs [E1]"));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn slash_commands_through_the_worker_never_dispatch_a_provider_request() {
    let requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let port = scripted_provider(std::sync::Arc::clone(&requests), |_| {
        answer_frame("this should never be requested")
    });
    let mut pipeline = pipeline_with_provider(port);
    pipeline.send("/history");
    pipeline.send("/new");
    pipeline.send("/typo");
    // A slash command is one deliberate line and stays local.
    pipeline.send("/quit");
    assert!(pipeline.state.should_quit, "/quit asks the app to exit");
    // Give the worker time to dispatch anything it (wrongly) queued.
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        requests.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "no slash command reached the provider"
    );
}

#[test]
fn a_cancelled_run_leaves_nothing_in_the_next_conversation() {
    let requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (port, _server) = spawn_server({
        let requests = std::sync::Arc::clone(&requests);
        move |mut stream| {
            read_request(&mut stream);
            requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            // Hold the connection without answering: the run must be
            // cancellable while the provider is slow.
            std::thread::sleep(Duration::from_secs(10));
        }
    });
    let mut pipeline = pipeline_with_provider(port);
    let dir = workspace("cancel", &[("src/lib.rs", "pub fn main() {}\n")]);
    open_workspace(&mut pipeline, &dir);
    pipeline.send("/project trust");
    pipeline.send("A question that will be cancelled");
    let deadline = Instant::now() + Duration::from_secs(10);
    while requests.load(std::sync::atomic::Ordering::SeqCst) == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(requests.load(std::sync::atomic::Ordering::SeqCst), 1);
    // The request ID is this run's; a later conversation must not adopt it.
    let request_id = pipeline.state.agent_active.expect("an active run");
    pipeline.feed(AppEvent::Key(app::Key::Esc));
    assert!(matches!(
        pipeline.state.chat_phase,
        app::ChatPhase::Cancelled { .. }
    ));
    pipeline.send("/new");
    assert!(pipeline.state.transcript.is_empty());
    // A late worker event for the cancelled run is injected after the switch.
    pipeline.feed(AppEvent::Agent {
        request_id,
        event: Box::new(AgentEvent::Finished(Box::new(AgentOutcome::failed(
            "run-late",
            AgentStopReason::Cancelled,
        )))),
    });
    assert_eq!(
        pipeline.state.last_task_outcome, None,
        "nothing crossed over"
    );
    assert!(pipeline.state.transcript.is_empty());
    assert_eq!(pipeline.state.agent_active, None);
}

#[test]
fn the_workspace_renders_at_every_size_and_resizes_during_streaming() {
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    let mut pipeline = Pipeline::new(None);
    pipeline.send("Show me a long answer");
    pipeline.feed(AppEvent::ChatDelta {
        request_id: 1,
        text: String::from("streaming answer text that wraps across the width"),
    });
    for (width, height) in [(61, 19), (80, 24), (100, 30), (140, 40)] {
        pipeline.feed(AppEvent::Resize { width, height });
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        let mut cache = crate::tui::render::chat::TranscriptCache::default();
        terminal
            .draw(|frame| {
                crate::tui::render::draw(frame, &pipeline.state, &Theme::graphite(), &mut cache)
            })
            .expect("draw");
        let text: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(
            text.contains("streaming answer"),
            "{width}x{height}: {}",
            text
        );
        assert!(text.contains("Show me a long answer"), "{width}x{height}");
    }
}
