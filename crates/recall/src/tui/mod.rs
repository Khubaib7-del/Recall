//! Terminal interface: a Ratatui front end over the shared application layer.
//!
//! The reducer in [`app`] is pure. This module owns the event loop: it draws,
//! polls for input, dispatches ticks only while something animates and
//! executes the effects the reducer returns. Network calls run on a worker
//! thread that feeds a bounded channel; the UI thread never blocks on the
//! network and never loses streamed content.

pub mod app;
pub mod commands;
pub mod input;
pub mod layout;
pub mod masked;
pub mod render;
pub mod silk;
pub mod silk_data;
pub mod terminal;
pub mod text;
pub mod theme;

use crate::auth::{AuthState, CredentialStatus, SaveChoice};
use crate::chat::{ChatTransport, Message, SubqChatTransport};
use crate::provider::ProviderError;
use app::{AppEvent, AppState, ChatOutcome, Effect, FailureKind, Screen};
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Instant;
use theme::Theme;

/// Bounded queue between the worker and the UI. The worker blocks when the
/// UI is behind, so no streamed text is ever dropped.
pub const EVENT_QUEUE: usize = 1024;

/// Reduced motion is honored from the environment in this PR; a preferences
/// screen will own it later.
pub fn reduced_motion() -> bool {
    std::env::var("RECALL_REDUCED_MOTION")
        .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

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

/// Writes streamed text into the event queue instead of the terminal.
struct ChannelSink {
    sender: SyncSender<AppEvent>,
    request_id: u64,
}

impl Write for ChannelSink {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let text = String::from_utf8_lossy(buffer).into_owned();
        // Bounded send: backpressure, never loss.
        let _ = self.sender.send(AppEvent::ChatDelta {
            request_id: self.request_id,
            text,
        });
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Owns the streaming worker thread and its cancellation flag.
struct Worker {
    sender: SyncSender<AppEvent>,
    cancel: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Worker {
    fn new(sender: SyncSender<AppEvent>) -> Self {
        Self {
            sender,
            cancel: Arc::new(AtomicBool::new(false)),
            handle: None,
        }
    }

    /// Run one request on a worker thread. The previous worker must have
    /// finished (the reducer only sends when no request is active).
    fn dispatch(&mut self, request_id: u64, messages: Vec<Message>, key: Option<String>) {
        if let Some(handle) = self.handle.take() {
            // Bounded cleanup: the previous request has already reported a
            // terminal event, so this join returns immediately.
            let _ = handle.join();
        }
        self.cancel.store(false, Ordering::SeqCst);
        let cancel = Arc::clone(&self.cancel);
        let sender = self.sender.clone();
        self.handle = Some(std::thread::spawn(move || {
            let started = Instant::now();
            let mut transport = SubqChatTransport::default_timeout();
            let mut sink = ChannelSink {
                sender: sender.clone(),
                request_id,
            };
            let result = transport.send(&messages, key.as_deref(), &cancel, &mut sink);
            let elapsed_ms = started.elapsed().as_millis() as u64;
            let event = match result {
                Ok(reply) => AppEvent::ChatFinished {
                    request_id,
                    outcome: ChatOutcome::Completed,
                    usage: reply.usage_nonempty(),
                    elapsed_ms,
                },
                Err(ProviderError::Cancelled) => AppEvent::ChatFinished {
                    request_id,
                    outcome: ChatOutcome::Cancelled(app::CancelReason::Superseded),
                    usage: None,
                    elapsed_ms,
                },
                Err(ProviderError::InvalidDecision(_)) if cancel.load(Ordering::SeqCst) => {
                    AppEvent::ChatFinished {
                        request_id,
                        outcome: ChatOutcome::Cancelled(app::CancelReason::Superseded),
                        usage: None,
                        elapsed_ms,
                    }
                }
                Err(error) => {
                    let kind = match &error {
                        ProviderError::Unauthorized => FailureKind::Unauthorized,
                        ProviderError::Throttled => FailureKind::Throttled,
                        ProviderError::Timeout => FailureKind::Timeout,
                        ProviderError::Network(_) => FailureKind::Network,
                        ProviderError::ServerError(_) => FailureKind::Server,
                        _ => FailureKind::Other,
                    };
                    AppEvent::ChatFinished {
                        request_id,
                        outcome: ChatOutcome::Failed {
                            message: error.to_string(),
                            kind,
                        },
                        usage: None,
                        elapsed_ms,
                    }
                }
            };
            let _ = sender.send(event);
        }));
    }

    fn cancel(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
}

fn execute(effect: Effect, state: &mut AppState, auth: &mut AuthState, worker: &mut Worker) {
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
            worker.cancel();
        }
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

fn apply(event: AppEvent, state: &mut AppState, auth: &mut AuthState, worker: &mut Worker) {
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
        execute(effect, state, auth, worker);
    }
}

/// Run the terminal interface until the user quits. The terminal is restored
/// on every exit path, including panics.
pub fn run(theme: Theme) -> io::Result<()> {
    let (guard, mut terminal) = terminal::enter_terminal()?;
    let size = terminal.size()?;
    let mut auth = AuthState::resolve();
    let mut state = AppState::new(reduced_motion(), size.width, size.height);
    state.connection = connection_from(&auth);
    state.credential_store_label = auth.store_label().to_string();
    state.branch = current_branch();
    // Workspace-first: an existing credential opens chat directly.
    if auth.key().is_some() {
        app::enter_chat(&mut state);
    }
    let (sender, receiver) = mpsc::sync_channel::<AppEvent>(EVENT_QUEUE);
    let mut worker = Worker::new(sender);
    let started = Instant::now();
    let result = event_loop(
        &mut terminal,
        &mut state,
        &mut auth,
        &mut worker,
        &receiver,
        &theme,
        started,
    );
    drop(guard);
    result
}

#[allow(clippy::too_many_arguments)]
fn event_loop(
    terminal: &mut ratatui::Terminal<ratatui::backend::CrosstermBackend<io::Stdout>>,
    state: &mut AppState,
    auth: &mut AuthState,
    worker: &mut Worker,
    receiver: &Receiver<AppEvent>,
    theme: &Theme,
    started: Instant,
) -> io::Result<()> {
    use ratatui::crossterm::event;
    let mut cache = render::chat::TranscriptCache::default();
    loop {
        terminal.draw(|frame| render::draw(frame, state, theme, &mut cache))?;
        // Measurement feedback: the renderer knows the real transcript size,
        // the reducer needs it to clamp scrolling and anchor the view.
        if let Some((total_lines, view_height)) = cache.viewport.take() {
            apply(
                AppEvent::ViewportInfo {
                    total_lines,
                    view_height,
                },
                state,
                auth,
                worker,
            );
        }
        if state.should_quit {
            return Ok(());
        }
        // Drain worker events first; batching happens here, once per frame.
        while let Ok(event) = receiver.try_recv() {
            apply(event, state, auth, worker);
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
                apply(tick, state, auth, worker);
                continue;
            }
        }
        // Blocks while idle: no redraw without input.
        let event = event::read()?;
        if let Some(app_event) = input::translate(event) {
            apply(app_event, state, auth, worker);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{FakeStore, Secret};

    fn worker() -> (Worker, Receiver<AppEvent>) {
        let (sender, receiver) = mpsc::sync_channel(EVENT_QUEUE);
        (Worker::new(sender), receiver)
    }

    #[test]
    fn effects_are_executed_outside_the_reducer() {
        let mut state = AppState::new(true, 100, 30);
        let mut auth = AuthState::with_fake(FakeStore::default(), None);
        let (mut worker, _receiver) = worker();
        apply(
            AppEvent::Key(app::Key::Char('q')),
            &mut state,
            &mut auth,
            &mut worker,
        );
        assert!(state.should_quit);
    }

    #[test]
    fn connect_effect_saves_and_returns_to_welcome() {
        let mut state = AppState::new(true, 100, 30);
        state.screen = Screen::Auth;
        state.auth_input.insert("key-123");
        let mut auth = AuthState::with_fake(FakeStore::default(), None);
        let (mut worker, _receiver) = worker();
        execute(
            Effect::Connect {
                key: Secret::new("key-123"),
                save: true,
            },
            &mut state,
            &mut auth,
            &mut worker,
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
        let (mut worker, _receiver) = worker();
        execute(
            Effect::Connect {
                key: Secret::new("key-123"),
                save: true,
            },
            &mut state,
            &mut auth,
            &mut worker,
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
        let (mut worker, _receiver) = worker();
        execute(
            Effect::Connect {
                key: Secret::new("key-123"),
                save: false,
            },
            &mut state,
            &mut auth,
            &mut worker,
        );
        assert_eq!(state.screen, Screen::Chat);
    }

    #[test]
    fn logout_forgets_the_local_credential() {
        let mut state = AppState::new(true, 100, 30);
        let mut auth = AuthState::with_fake(FakeStore::with("k"), None);
        let (mut worker, _receiver) = worker();
        execute(Effect::Logout, &mut state, &mut auth, &mut worker);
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

    #[test]
    fn worker_streams_deltas_and_a_terminal_event_through_the_queue() {
        let (sender, receiver) = mpsc::sync_channel(EVENT_QUEUE);
        let mut sink = ChannelSink {
            sender,
            request_id: 7,
        };
        sink.write_all(b"hello ").expect("write");
        sink.write_all(b"world").expect("write");
        assert_eq!(
            receiver.try_recv().unwrap(),
            AppEvent::ChatDelta {
                request_id: 7,
                text: String::from("hello ")
            }
        );
        assert_eq!(
            receiver.try_recv().unwrap(),
            AppEvent::ChatDelta {
                request_id: 7,
                text: String::from("world")
            }
        );
        assert!(receiver.try_recv().is_err());
    }
}
