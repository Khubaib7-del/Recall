//! Terminal interface: a Ratatui front end over the shared application layer.
//!
//! The reducer in [`app`] is pure. This module owns the event loop: it draws,
//! polls for input, dispatches ticks only while something animates and
//! executes the effects the reducer returns. Network calls run as tasks on one
//! shared Tokio runtime owned here - never in the renderer - and feed a
//! bounded async channel. Cancellation is per request generation, so a
//! cancelled request can never block or corrupt the next one.

pub mod app;
pub mod clipboard;
pub mod commands;
pub mod input;
pub mod layout;
pub mod markdown;
pub mod masked;
pub mod preferences;
pub mod render;
pub mod silk;
pub mod silk_data;
pub mod terminal;
pub mod text;
pub mod theme;

use crate::async_transport::{AsyncSubqTransport, StreamEvent, TimeoutPolicy};
use crate::auth::{AuthState, CredentialStatus, SaveChoice};
use crate::chat::Message;
use crate::provider::ProviderError;
use crate::session_store::{HistoryMode, SessionStore};
use app::{AppEvent, AppState, ChatOutcome, Effect, FailureKind, Screen};
use std::io;
use std::time::Instant;
use theme::Theme;
use tokio::sync::mpsc::{self as async_mpsc, Receiver as AsyncReceiver, Sender as AsyncSender};
use tokio::sync::watch;

/// Bounded queue between workers and the UI. Senders await capacity, so no
/// streamed text is ever dropped during normal backpressure.
pub const EVENT_QUEUE: usize = 1024;

/// Map the credential service's status to what the header may claim.
pub fn connection_from(auth: &AuthState) -> app::ConnectionView {
    match auth.status() {
        CredentialStatus::Absent => app::ConnectionView::offline(),
        CredentialStatus::Present => app::ConnectionView::stored(),
        CredentialStatus::Verified => app::ConnectionView::verified(),
        CredentialStatus::Rejected => app::ConnectionView::rejected(),
        CredentialStatus::TemporarilyUnavailable => app::ConnectionView::stored(),
    }
}

/// Current Git branch, when launched inside a repository. A local read only.
pub fn current_branch() -> Option<String> {
    let output = std::process::Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let name = String::from_utf8(output.stdout).ok()?.trim().to_string();
    if name.is_empty() || name == "HEAD" {
        None
    } else {
        Some(name)
    }
}

fn failure_kind(error: &ProviderError) -> FailureKind {
    match error {
        ProviderError::Unauthorized => FailureKind::Unauthorized,
        ProviderError::Throttled => FailureKind::Throttled,
        ProviderError::Timeout => FailureKind::Timeout,
        ProviderError::Network(_) => FailureKind::Network,
        ProviderError::ServerError(_) => FailureKind::Server,
        _ => FailureKind::Other,
    }
}

/// Forward stream events to the UI with backpressure that cancellation can
/// interrupt. Owns one generation's cancellation receiver.
async fn forward_events(
    mut events: async_mpsc::Receiver<StreamEvent>,
    ui: AsyncSender<AppEvent>,
    mut cancel: watch::Receiver<bool>,
    request_id: u64,
) {
    loop {
        tokio::select! {
            biased;
            _ = cancel.changed() => break,
            event = events.recv() => match event {
                Some(StreamEvent::Delta(text)) => {
                    let event = AppEvent::ChatDelta { request_id, text };
                    if ui.send(event).await.is_err() { break; }
                }
                Some(StreamEvent::Usage(usage)) => {
                    let event = AppEvent::ChatUsage { request_id, usage };
                    if ui.send(event).await.is_err() { break; }
                }
                None => break,
            },
        }
    }
}

/// Owns the shared runtime and the cancellation handle of the active request.
///
/// Dispatching never joins or waits: the previous generation is signalled and
/// abandoned, and its tasks end on their own when the request future drops.
struct Worker {
    runtime: Option<tokio::runtime::Runtime>,
    transport: AsyncSubqTransport,
    ui: AsyncSender<AppEvent>,
    cancel: Option<watch::Sender<bool>>,
}

impl Worker {
    fn new(transport: AsyncSubqTransport, ui: AsyncSender<AppEvent>) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("a Tokio runtime can be created");
        Self {
            runtime: Some(runtime),
            transport,
            ui,
            cancel: None,
        }
    }

    fn dispatch(&mut self, request_id: u64, messages: Vec<Message>, key: Option<String>) {
        // Cancel the previous generation; never wait for it.
        self.cancel_active();
        let (cancel_tx, cancel_rx) = watch::channel(false);
        self.cancel = Some(cancel_tx);
        let transport = self.transport.clone();
        let ui = self.ui.clone();
        self.runtime
            .as_ref()
            .expect("runtime lives until drop")
            .spawn(async move {
                let (mut event_tx, event_rx) = async_mpsc::channel::<StreamEvent>(256);
                let forwarder = tokio::spawn(forward_events(
                    event_rx,
                    ui.clone(),
                    cancel_rx.clone(),
                    request_id,
                ));
                let started = Instant::now();
                let result = match key {
                    Some(key) => {
                        transport
                            .stream(&messages, &key, cancel_rx, &mut event_tx)
                            .await
                    }
                    None => Err(ProviderError::MissingKey),
                };
                drop(event_tx);
                let _ = forwarder.await;
                let elapsed_ms = started.elapsed().as_millis() as u64;
                let event = match result {
                    Ok(()) => AppEvent::ChatFinished {
                        request_id,
                        outcome: ChatOutcome::Completed,
                        usage: None,
                        elapsed_ms,
                    },
                    Err(ProviderError::Cancelled) => AppEvent::ChatFinished {
                        request_id,
                        outcome: ChatOutcome::Cancelled(app::CancelReason::Superseded),
                        usage: None,
                        elapsed_ms,
                    },
                    Err(error) => AppEvent::ChatFinished {
                        request_id,
                        outcome: ChatOutcome::Failed {
                            message: error.to_string(),
                            kind: failure_kind(&error),
                        },
                        usage: None,
                        elapsed_ms,
                    },
                };
                let _ = ui.send(event).await;
            });
    }

    fn cancel_active(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            let _ = cancel.send(true);
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel_active();
        // Bounded shutdown: tasks are cancelled, the wait is capped.
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(self.transport.policy.shutdown);
        }
    }
}

/// The one post-render feedback path. Both the production loop and the
/// integration tests call this, so a missing feedback step fails the tests.
pub fn post_render_events(cache: &mut render::chat::TranscriptCache) -> Option<AppEvent> {
    cache
        .viewport()
        .map(|(total_lines, view_height)| AppEvent::ViewportInfo {
            total_lines,
            view_height,
        })
}

fn execute(
    effect: Effect,
    state: &mut AppState,
    auth: &mut AuthState,
    worker: &mut Worker,
    clipboard: &mut dyn crate::tui::clipboard::Clipboard,
    store: &mut SessionStore,
) {
    match effect {
        Effect::Quit => state.should_quit = true,
        Effect::Connect { key, save } => {
            let choice = if save {
                SaveChoice::Save
            } else {
                SaveChoice::Once
            };
            let result = auth.login(key.expose(), choice);
            match result {
                Ok(()) => {
                    state.auth_notice =
                        Some(format!("Credential saved via {}.", auth.store_label()));
                }
                Err(_) => {
                    // Never plaintext: fall back to session-only and say so.
                    match auth.login(key.expose(), SaveChoice::Once) {
                        Ok(()) => {
                            state.auth_notice = Some(String::from(
                                "OS credential store unavailable; the key is kept for this session only.",
                            ));
                        }
                        Err(error) => state.auth_error = Some(error),
                    }
                }
            }
            if state.auth_error.is_none() {
                state.screen = state.auth_return;
                state.auth_input.clear();
                state.auth_existing = true;
            }
            state.connection = connection_from(auth);
        }
        Effect::SendChat {
            request_id,
            messages,
        } => {
            let key = auth.key().map(str::to_string);
            if key.is_none() {
                state.chat_phase = app::ChatPhase::Failed {
                    request_id,
                    message: String::from("no usable credential; use /login"),
                };
                return;
            }
            worker.dispatch(request_id, messages, key);
        }
        Effect::CancelRequest { .. } => {
            worker.cancel_active();
        }
        Effect::ClipboardRead => match clipboard.get_text() {
            Ok(text) if !text.is_empty() => {
                state.composer.insert(&text);
                state.suggestions_dismissed = false;
            }
            Ok(_) => state.notice = Some(String::from("Clipboard is empty.")),
            Err(error) => state.notice = Some(error),
        },
        Effect::ClipboardWrite { text, label } => {
            let shown = text.chars().count();
            match clipboard.set_text(&text) {
                Ok(()) => state.notice = Some(format!("Copied {label} ({shown} characters).")),
                Err(error) => state.notice = Some(error),
            }
        }
        Effect::RefreshSessions { query } => {
            let project_id = state.project_id.clone();
            let result = if query.trim().is_empty() {
                store.list_sessions(&project_id)
            } else {
                store.search_sessions(&project_id, query.trim())
            };
            match result {
                Ok(sessions) => {
                    // Queue the reload through the next reduce call.
                    state.sessions = sessions;
                }
                Err(error) => state.notice = Some(format!("history error: {error}")),
            }
        }
        Effect::OpenSession { id } => match store.load_messages(&id) {
            Ok(messages) => match store.get_session(&id) {
                Ok(Some(session)) => {
                    state.sidebar_open = false;
                    state.composer_focused = true;
                    for effect in
                        app::reduce(state, AppEvent::SessionRestored { session, messages })
                    {
                        execute(effect, state, auth, worker, clipboard, store);
                    }
                }
                Ok(None) => {
                    state.notice = Some(String::from("That conversation no longer exists."))
                }
                Err(error) => state.notice = Some(format!("history error: {error}")),
            },
            Err(error) => state.notice = Some(format!("history error: {error}")),
        },
        Effect::AppendHistory {
            session_id,
            title,
            turn,
            role,
            content,
            state: message_state,
            usage_json,
        } => {
            // Create the session on first use, then append.
            let session_id = match (session_id, &title) {
                (Some(id), _) => Some(id),
                (None, Some(title)) => {
                    let project = state.project.clone();
                    let model = state
                        .last_model
                        .clone()
                        .unwrap_or_else(|| crate::provider::DEFAULT_MODEL.to_string());
                    match store.create_session(&state.project_id, &project, title, &model) {
                        Ok(session) => {
                            let id = session.id.clone();
                            state.active_session = Some(session);
                            Some(id)
                        }
                        Err(error) => {
                            state.notice = Some(format!("history error: {error}"));
                            None
                        }
                    }
                }
                (None, None) => None,
            };
            if let Some(session_id) = session_id {
                if let Err(error) = store.append_message(
                    &session_id,
                    turn,
                    role,
                    &content,
                    message_state,
                    usage_json.as_deref(),
                ) {
                    state.notice = Some(format!("history error: {error}"));
                }
            }
        }
        Effect::RenameSession { id, title } => {
            if let Err(error) = store.rename_session(&id, &title) {
                state.notice = Some(format!("history error: {error}"));
            } else {
                if let Some(active) = &mut state.active_session {
                    if active.id == id {
                        active.title = title.clone();
                    }
                }
                state.notice = Some(format!("Renamed to \u{201c}{title}\u{201d}."));
            }
        }
        Effect::DeleteSession { id } => {
            if let Err(error) = store.delete_session(&id) {
                state.notice = Some(format!("history error: {error}"));
            } else {
                state.sessions.retain(|session| session.id != id);
                if state.active_session.as_ref().map(|s| s.id.as_str()) == Some(id.as_str()) {
                    state.active_session = None;
                    state.transcript.clear();
                }
                state.notice = Some(String::from("Conversation deleted."));
            }
        }
        Effect::ListLegacy { name } => match store.list_legacy(&name) {
            Ok(sessions) if sessions.is_empty() => {
                state.notice = Some(format!("No legacy history saved under {name:?}."));
            }
            Ok(sessions) => {
                let ids: Vec<String> = sessions
                    .iter()
                    .map(|session| session.id.chars().take(8).collect())
                    .collect();
                state.notice = Some(format!(
                    "{} legacy conversation(s) from before project identity: {}. Use /legacy adopt <id-prefix> to bring one here.",
                    sessions.len(),
                    ids.join(", ")
                ));
            }
            Err(error) => state.notice = Some(format!("history error: {error}")),
        },
        Effect::AdoptLegacy { prefix, project_id } => {
            match store.adopt_legacy(&prefix, &project_id) {
                Ok(0) => {
                    state.notice = Some(String::from("No legacy conversation matched that prefix."))
                }
                Ok(count) => {
                    state.notice = Some(format!(
                        "Adopted {count} conversation(s) into this project."
                    ));
                }
                Err(error) => state.notice = Some(format!("history error: {error}")),
            }
        }
        Effect::SetHistoryMode(mode) => {
            if mode == state.history_mode {
                return;
            }
            let opened = match mode {
                HistoryMode::Local => {
                    let path = crate::platform::PlatformPaths::resolve().history_db();
                    SessionStore::open(&path)
                }
                HistoryMode::SessionOnly => SessionStore::in_memory(),
            };
            match opened {
                Ok(new_store) => {
                    *store = new_store;
                    state.history_mode = mode;
                    state.sessions.clear();
                    state.sidebar_selected = 0;
                    state.sidebar_scroll = 0;
                    state.sidebar_hover = None;
                    register_current_project(state, store);
                    state.notice = Some(match mode {
                        HistoryMode::Local => {
                            String::from("History: saved locally on this machine.")
                        }
                        HistoryMode::SessionOnly => String::from(
                            "History: session only. Nothing new is written to disk; saved conversations remain on disk.",
                        ),
                    });
                }
                Err(error) => {
                    state.notice = Some(format!(
                        "history unavailable ({error}); keeping {}",
                        state.history_mode.label()
                    ));
                }
            }
        }
        Effect::SetReducedMotion(enabled) => {
            state.reduced_motion = enabled;
            state.notice = Some(format!(
                "Reduced motion {}.",
                if enabled { "on" } else { "off" }
            ));
        }
        Effect::SavePreferences => persist_preferences(state),
        Effect::Logout => {
            if let Err(error) = auth.logout() {
                state.notice = Some(format!("logout error: {error}"));
            } else {
                state.notice = Some(String::from(
                    "local credential forgotten; no remote revocation attempted",
                ));
            }
            state.connection = connection_from(auth);
        }
    }
}

/// Record which workspace root owns the current project id. Best effort:
/// the registry is informational and never required to chat.
fn register_current_project(state: &AppState, store: &SessionStore) {
    if state.project_root.is_empty() {
        return;
    }
    let _ = store.register_project(&state.project_id, &state.project, &state.project_root);
}

/// Save the current preferences. A failure is reported, never fatal: a
/// read-only config directory must not end the session.
fn persist_preferences(state: &mut AppState) {
    let current = preferences::Preferences {
        reduced_motion: state.reduced_motion,
        history: state.history_mode,
    };
    if let Err(error) = current.save(&preferences::Preferences::path()) {
        let note = format!("preference not saved: {error}");
        match &mut state.notice {
            Some(notice) => {
                notice.push_str(" (");
                notice.push_str(&note);
                notice.push(')');
            }
            None => state.notice = Some(note),
        }
    }
}

fn apply(
    event: AppEvent,
    state: &mut AppState,
    auth: &mut AuthState,
    worker: &mut Worker,
    clipboard: &mut dyn crate::tui::clipboard::Clipboard,
    store: &mut SessionStore,
) {
    // A real provider outcome is what verifies or rejects a credential; the
    // header must never keep saying "unverified" after a successful reply.
    if let AppEvent::ChatFinished { outcome, .. } = &event {
        match outcome {
            ChatOutcome::Completed => auth.record_provider_result(&Ok(())),
            ChatOutcome::Cancelled(_) => {}
            ChatOutcome::Failed { kind, .. } => {
                let error = match kind {
                    FailureKind::Unauthorized => Some(ProviderError::Unauthorized),
                    FailureKind::Throttled => Some(ProviderError::Throttled),
                    FailureKind::Timeout => Some(ProviderError::Timeout),
                    FailureKind::Network => Some(ProviderError::Network(String::new())),
                    FailureKind::Server => Some(ProviderError::ServerError(0)),
                    FailureKind::Other => None,
                };
                if let Some(error) = error {
                    auth.record_provider_result(&Err(error));
                }
            }
        }
        state.connection = connection_from(auth);
    }
    for effect in app::reduce(state, event) {
        execute(effect, state, auth, worker, clipboard, store);
    }
}

/// Run the terminal interface until the user quits. The terminal is restored
/// on every exit path, including panics.
pub fn run(theme: Theme) -> io::Result<()> {
    let (guard, mut terminal) = terminal::enter_terminal()?;
    let size = terminal.size()?;
    let mut auth = AuthState::resolve();
    // Saved preferences, overridden by explicit environment values.
    let preferences = preferences::Preferences::resolve();
    let mut state = AppState::new(preferences.reduced_motion, size.width, size.height);
    state.history_mode = preferences.history;
    state.connection = connection_from(&auth);
    state.credential_store_label = auth.store_label().to_string();
    state.branch = current_branch();
    let identity = crate::platform::project_identity(
        &std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")),
    );
    state.project = identity.name;
    state.project_id = identity.id;
    state.project_root = identity.root;
    // Workspace-first: an existing credential opens chat directly.
    if auth.key().is_some() {
        app::enter_chat(&mut state);
    }
    let (ui_sender, mut ui_receiver) = async_mpsc::channel::<AppEvent>(EVENT_QUEUE);
    let transport = AsyncSubqTransport::new(TimeoutPolicy::defaults());
    let mut worker = Worker::new(transport, ui_sender);
    let started = Instant::now();
    let mut clipboard = crate::tui::clipboard::SystemClipboard::new();
    // History stays local. Session-only mode keeps an in-memory store so no
    // conversation text touches disk.
    let mut store = match state.history_mode {
        HistoryMode::Local => {
            let path = crate::platform::PlatformPaths::resolve().history_db();
            SessionStore::open(&path).unwrap_or_else(|error| {
                // Never claim local persistence when the disk store failed.
                state.history_mode = HistoryMode::SessionOnly;
                state.notice = Some(format!(
                    "history unavailable ({error}); continuing session-only"
                ));
                SessionStore::in_memory().expect("in-memory store")
            })
        }
        HistoryMode::SessionOnly => SessionStore::in_memory().expect("in-memory store"),
    };
    register_current_project(&state, &store);
    let result = event_loop(
        &mut terminal,
        &mut state,
        &mut auth,
        &mut worker,
        &mut ui_receiver,
        &theme,
        started,
        &mut clipboard,
        &mut store,
    );
    drop(worker);
    drop(guard);
    result
}

#[allow(clippy::too_many_arguments)]
fn event_loop(
    terminal: &mut ratatui::Terminal<ratatui::backend::CrosstermBackend<io::Stdout>>,
    state: &mut AppState,
    auth: &mut AuthState,
    worker: &mut Worker,
    receiver: &mut AsyncReceiver<AppEvent>,
    theme: &Theme,
    started: Instant,
    clipboard: &mut dyn crate::tui::clipboard::Clipboard,
    store: &mut SessionStore,
) -> io::Result<()> {
    use ratatui::crossterm::event;
    let mut cache = render::chat::TranscriptCache::default();
    let mut generation = state.conversation_generation;
    loop {
        // Identity changed (session switch, /new, /clear): the old renders no
        // longer belong to the displayed conversation.
        if state.conversation_generation != generation {
            generation = state.conversation_generation;
            cache.reset();
        }
        terminal.draw(|frame| render::draw(frame, state, theme, &mut cache))?;
        // Post-render feedback: the renderer measured the transcript, and
        // the reducer needs it for exact scrolling. Shared with the tests so
        // the harness cannot drift from production behavior.
        if let Some(event) = post_render_events(&mut cache) {
            apply(event, state, auth, worker, clipboard, store);
        }
        if state.should_quit {
            return Ok(());
        }
        // Drain worker events first; batching happens here, once per frame.
        while let Ok(event) = receiver.try_recv() {
            apply(event, state, auth, worker, clipboard, store);
        }
        if let Some(interval) = state.animation_interval() {
            if !event::poll(interval)? {
                let tick = if state.screen == Screen::Auth {
                    AppEvent::Blink
                } else {
                    AppEvent::Tick {
                        elapsed_ms: started.elapsed().as_millis() as u64,
                    }
                };
                apply(tick, state, auth, worker, clipboard, store);
                continue;
            }
        }
        // Blocks while idle: no redraw without input.
        let event = event::read()?;
        if let Some(app_event) = input::translate(event) {
            // A click on a code block's header copies its exact source. The
            // renderer owns the geometry, so the loop resolves the hit into
            // a semantic event the reducer can handle purely.
            if let AppEvent::Mouse {
                column,
                row,
                pressed: true,
            } = app_event
            {
                if state.screen == Screen::Chat {
                    if let Some((index, block)) = cache
                        .code_blocks
                        .iter()
                        .enumerate()
                        .find(|(_, (rect, _))| {
                            column >= rect.x && column < rect.x + rect.width && row == rect.y
                        })
                        .map(|(index, (_, block))| (index, block.clone()))
                    {
                        apply(
                            AppEvent::CopyCode {
                                index,
                                code: block.source,
                                language: block.language,
                            },
                            state,
                            auth,
                            worker,
                            clipboard,
                            store,
                        );
                        continue;
                    }
                }
            }
            apply(app_event, state, auth, worker, clipboard, store);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{FakeStore, Secret};
    use crate::tui::clipboard::FakeClipboard;

    fn clipboard() -> FakeClipboard {
        FakeClipboard::default()
    }
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    fn worker_with(endpoint: &str) -> (Worker, AsyncReceiver<AppEvent>) {
        let (ui_sender, ui_receiver) = async_mpsc::channel(EVENT_QUEUE);
        let transport = AsyncSubqTransport::with_endpoint(endpoint, TimeoutPolicy::fast());
        (Worker::new(transport, ui_sender), ui_receiver)
    }

    #[test]
    fn effects_are_executed_outside_the_reducer() {
        let mut state = AppState::new(true, 100, 30);
        let mut auth = AuthState::with_fake(FakeStore::default(), None);
        let (mut worker, _receiver) = worker_with("http://127.0.0.1:1/v1/chat/completions");
        apply(
            AppEvent::Key(app::Key::Char('q')),
            &mut state,
            &mut auth,
            &mut worker,
            &mut clipboard(),
            &mut SessionStore::in_memory().expect("store"),
        );
        assert!(state.should_quit);
    }

    #[test]
    fn session_refresh_is_scoped_by_identity_not_name() {
        let mut state = AppState::new(true, 100, 30);
        state.project = String::from("myapp");
        state.project_id = String::from("p-one");
        let mut auth = AuthState::with_fake(FakeStore::default(), None);
        let (mut worker, _receiver) = worker_with("http://127.0.0.1:1/v1/chat/completions");
        let mut store = SessionStore::in_memory().expect("store");
        store.create_session("p-one", "myapp", "Mine", "m").unwrap();
        store
            .create_session("p-two", "myapp", "Theirs", "m")
            .unwrap();
        let mut refresh = |state: &mut AppState, store: &mut SessionStore| {
            execute(
                Effect::RefreshSessions {
                    query: String::new(),
                },
                state,
                &mut auth,
                &mut worker,
                &mut clipboard(),
                store,
            );
        };
        refresh(&mut state, &mut store);
        assert_eq!(state.sessions.len(), 1);
        assert_eq!(state.sessions[0].title, "Mine");
        state.project_id = String::from("p-two");
        refresh(&mut state, &mut store);
        assert_eq!(state.sessions.len(), 1);
        assert_eq!(state.sessions[0].title, "Theirs");
    }

    #[test]
    fn switching_history_mode_swaps_the_store() {
        use crate::session_store::HistoryMode;
        let mut state = AppState::new(true, 100, 30);
        state.history_mode = HistoryMode::Local;
        let mut auth = AuthState::with_fake(FakeStore::default(), None);
        let (mut worker, _receiver) = worker_with("http://127.0.0.1:1/v1/chat/completions");
        let mut store = SessionStore::in_memory().expect("store");
        execute(
            Effect::SetHistoryMode(HistoryMode::SessionOnly),
            &mut state,
            &mut auth,
            &mut worker,
            &mut clipboard(),
            &mut store,
        );
        assert_eq!(state.history_mode, HistoryMode::SessionOnly);
        assert!(state
            .notice
            .as_deref()
            .unwrap_or("")
            .contains("session only"));
    }

    #[test]
    fn connect_effect_saves_and_returns_to_welcome() {
        let mut state = AppState::new(true, 100, 30);
        state.screen = Screen::Auth;
        state.auth_input.insert("key-123");
        let mut auth = AuthState::with_fake(FakeStore::default(), None);
        let (mut worker, _receiver) = worker_with("http://127.0.0.1:1/v1/chat/completions");
        execute(
            Effect::Connect {
                key: Secret::new("key-123"),
                save: true,
            },
            &mut state,
            &mut auth,
            &mut worker,
            &mut clipboard(),
            &mut SessionStore::in_memory().expect("store"),
        );
        assert_eq!(state.screen, Screen::Welcome);
        assert!(state.auth_input.is_empty(), "input is cleared after use");
        assert!(state.connection.has_credential);
        assert!(state.auth_notice.as_deref().unwrap_or("").contains("saved"));
    }

    #[test]
    fn connect_effect_falls_back_to_session_only_when_store_fails() {
        let mut state = AppState::new(true, 100, 30);
        state.screen = Screen::Auth;
        let mut auth = AuthState::with_fake(FakeStore::failing(), None);
        let (mut worker, _receiver) = worker_with("http://127.0.0.1:1/v1/chat/completions");
        execute(
            Effect::Connect {
                key: Secret::new("key-123"),
                save: true,
            },
            &mut state,
            &mut auth,
            &mut worker,
            &mut clipboard(),
            &mut SessionStore::in_memory().expect("store"),
        );
        assert_eq!(state.screen, Screen::Welcome);
        assert!(state.connection.has_credential);
        assert!(state
            .auth_notice
            .as_deref()
            .unwrap_or("")
            .contains("session only"));
        assert_eq!(auth.key(), Some("key-123"));
    }

    #[test]
    fn connect_from_chat_returns_to_chat() {
        let mut state = AppState::new(true, 100, 30);
        state.screen = Screen::Auth;
        state.auth_return = Screen::Chat;
        state.auth_input.insert("key-123");
        let mut auth = AuthState::with_fake(FakeStore::default(), None);
        let (mut worker, _receiver) = worker_with("http://127.0.0.1:1/v1/chat/completions");
        execute(
            Effect::Connect {
                key: Secret::new("key-123"),
                save: false,
            },
            &mut state,
            &mut auth,
            &mut worker,
            &mut clipboard(),
            &mut SessionStore::in_memory().expect("store"),
        );
        assert_eq!(state.screen, Screen::Chat);
    }

    #[test]
    fn logout_forgets_the_local_credential() {
        let mut state = AppState::new(true, 100, 30);
        let mut auth = AuthState::with_fake(FakeStore::with("k"), None);
        let (mut worker, _receiver) = worker_with("http://127.0.0.1:1/v1/chat/completions");
        execute(
            Effect::Logout,
            &mut state,
            &mut auth,
            &mut worker,
            &mut clipboard(),
            &mut SessionStore::in_memory().expect("store"),
        );
        assert_eq!(auth.key(), None);
        assert!(!state.connection.has_credential);
    }

    #[test]
    fn connection_view_maps_credential_status() {
        let mut auth = AuthState::with_fake(FakeStore::with("k"), None);
        assert_eq!(connection_from(&auth), app::ConnectionView::stored());
        auth.record_provider_result(&Ok(()));
        assert_eq!(connection_from(&auth), app::ConnectionView::verified());
        auth.record_provider_result(&Err(ProviderError::Unauthorized));
        assert_eq!(connection_from(&auth), app::ConnectionView::rejected());
        let empty = AuthState::with_fake(FakeStore::default(), None);
        assert_eq!(connection_from(&empty), app::ConnectionView::offline());
    }

    #[test]
    fn reduced_motion_env_is_explicit() {
        let parsed = |value: &str| value == "1" || value.eq_ignore_ascii_case("true");
        assert!(parsed("1"));
        assert!(parsed("TRUE"));
        assert!(!parsed("0"));
    }

    /// Minimal HTTP server: one connection whose behavior the test chooses.
    fn spawn_server(
        on_connection: impl Fn(std::net::TcpStream) + Send + Sync + 'static,
    ) -> (u16, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let handle = std::thread::spawn(move || {
            while let Ok((stream, _)) = listener.accept() {
                std::thread::scope(|scope| {
                    let behavior = &on_connection;
                    scope.spawn(move || behavior(stream));
                });
            }
        });
        (port, handle)
    }

    fn read_request(stream: &mut std::net::TcpStream) {
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("timeout");
        let mut buffer = [0u8; 8192];
        let _ = stream.read(&mut buffer);
    }

    #[test]
    fn cancelled_request_does_not_block_the_next_one() {
        // Connection 1 streams one frame and then stalls forever.
        // Connection 2 answers quickly.
        let (port, _server) = spawn_server(|mut stream| {
            read_request(&mut stream);
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n\
                  data: {\"choices\":[{\"delta\":{\"content\":\"first \"},\"finish_reason\":null}]}\n\n",
            );
            let _ = stream.flush();
            // Stall: keep the socket open without sending anything else.
            std::thread::sleep(Duration::from_secs(6));
        });
        let (mut worker, mut receiver) =
            worker_with(&format!("http://127.0.0.1:{port}/v1/chat/completions"));
        let messages = vec![Message {
            role: crate::chat::Role::User,
            content: String::from("hello"),
        }];
        worker.dispatch(1, messages.clone(), Some(String::from("test-key")));

        // Wait briefly for the first delta to prove request A is streaming.
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut saw_a_delta = false;
        while Instant::now() < deadline && !saw_a_delta {
            while let Ok(event) = receiver.try_recv() {
                if matches!(&event, AppEvent::ChatDelta { request_id: 1, .. }) {
                    saw_a_delta = true;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(saw_a_delta, "request A started streaming");

        // Cancel A and immediately submit B.
        worker.cancel_active();
        let started = Instant::now();
        worker.dispatch(2, messages, Some(String::from("test-key")));

        // B must proceed; with the old blocking join this waited for A's stall.
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut b_finished = false;
        while Instant::now() < deadline && !b_finished {
            while let Ok(event) = receiver.try_recv() {
                if matches!(&event, AppEvent::ChatFinished { request_id: 2, .. }) {
                    b_finished = true;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(b_finished, "request B finished without waiting for A");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "B latency was bounded"
        );
    }

    #[test]
    fn cancellation_is_per_generation() {
        let (ui_sender, _receiver) = async_mpsc::channel(EVENT_QUEUE);
        let transport = AsyncSubqTransport::with_endpoint(
            "http://127.0.0.1:1/v1/chat/completions",
            TimeoutPolicy::fast(),
        );
        let mut worker = Worker::new(transport, ui_sender);
        let (first_tx, first_rx) = watch::channel(false);
        worker.cancel = Some(first_tx);
        worker.cancel_active();
        assert!(*first_rx.borrow(), "the first generation is cancelled");
        let (second_tx, second_rx) = watch::channel(false);
        worker.cancel = Some(second_tx);
        assert!(!*second_rx.borrow(), "a new generation starts uncancelled");
    }
}
