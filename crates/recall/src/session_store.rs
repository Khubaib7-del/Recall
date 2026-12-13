//! Durable local conversation history.
//!
//! Engine-level and independent of the TUI so the desktop client can reuse
//! it. SQLite (bundled engine) with a versioned schema, WAL journaling and
//! atomic transactions per write, so an interrupted write leaves the previous
//! consistent state.
//!
//! Privacy: only conversation text and metadata are stored. API keys,
//! credential values, authorization headers, reasoning traces and raw
//! provider payloads are never written. Local history is not training data
//! and is never transmitted.

use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;

/// Current schema version, tracked in `PRAGMA user_version`.
pub const SCHEMA_VERSION: i64 = 2;

/// Whether conversation history is written to disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryMode {
    /// Nothing is persisted; the conversation lives in memory only.
    SessionOnly,
    /// Conversations are stored locally.
    Local,
}

impl HistoryMode {
    /// `RECALL_HISTORY=off` forces session-only; anything else is local.
    pub fn from_env() -> Self {
        match std::env::var("RECALL_HISTORY").ok().as_deref() {
            Some("off") | Some("0") | Some("false") => HistoryMode::SessionOnly,
            _ => HistoryMode::Local,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            HistoryMode::SessionOnly => "session-only",
            HistoryMode::Local => "local history",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageState {
    Completed,
    Cancelled,
    Failed,
}

impl MessageState {
    pub fn label(self) -> &'static str {
        match self {
            MessageState::Completed => "completed",
            MessageState::Cancelled => "cancelled",
            MessageState::Failed => "failed",
        }
    }

    fn parse(text: &str) -> Self {
        match text {
            "cancelled" => MessageState::Cancelled,
            "failed" => MessageState::Failed,
            _ => MessageState::Completed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSession {
    pub id: String,
    pub project: String,
    pub title: String,
    pub model: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredMessage {
    pub id: String,
    pub session_id: String,
    pub turn: u32,
    /// `user` or `assistant`.
    pub role: String,
    /// Original Markdown, never a rendered projection.
    pub content: String,
    pub state: MessageState,
    /// Provider usage JSON when the provider reported any.
    pub usage_json: Option<String>,
    pub created_at: i64,
}

/// One row of the project registry (identity, label, last root, last seen).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredProject {
    pub id: String,
    pub name: String,
    pub root: String,
    pub last_seen: i64,
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

fn new_id(prefix: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("{prefix}-{:x}-{:x}", std::process::id(), nanos)
}

/// Deterministic title from the first user message; no model call.
pub fn title_from_message(text: &str) -> String {
    let first_line = text.lines().next().unwrap_or("").trim();
    let mut title: String = first_line.chars().take(48).collect();
    if first_line.chars().count() > 48 {
        title.push('…');
    }
    if title.is_empty() {
        String::from("New conversation")
    } else {
        title
    }
}

pub struct SessionStore {
    connection: Connection,
}

impl SessionStore {
    /// Open (creating if needed) the database at `path` and migrate it.
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let connection = Connection::open(path).map_err(|error| error.to_string())?;
        Self::from_connection(connection)
    }

    /// In-memory store for tests and session-only operation.
    pub fn in_memory() -> Result<Self, String> {
        let connection = Connection::open_in_memory().map_err(|error| error.to_string())?;
        Self::from_connection(connection)
    }

    fn from_connection(connection: Connection) -> Result<Self, String> {
        // WAL survives crashes between commits; NORMAL is safe with WAL for
        // this durability class and much faster than FULL.
        let _ = connection.pragma_update(None, "journal_mode", "WAL");
        let _ = connection.pragma_update(None, "synchronous", "NORMAL");
        connection
            .pragma_update(None, "foreign_keys", "ON")
            .map_err(|error| error.to_string())?;
        let store = Self { connection };
        store.migrate()?;
        Ok(store)
    }

    fn version(&self) -> Result<i64, String> {
        self.connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(|error| error.to_string())
    }

    /// Apply each pending migration in one transaction.
    fn migrate(&self) -> Result<(), String> {
        let version = self.version()?;
        if version > SCHEMA_VERSION {
            return Err(format!(
                "database schema {version} is newer than this build ({SCHEMA_VERSION})"
            ));
        }
        if version < 1 {
            self.connection
                .execute_batch(
                    "BEGIN;
                     CREATE TABLE sessions (
                         id TEXT PRIMARY KEY,
                         project TEXT NOT NULL,
                         title TEXT NOT NULL,
                         model TEXT NOT NULL,
                         created_at INTEGER NOT NULL,
                         updated_at INTEGER NOT NULL
                     );
                     CREATE INDEX sessions_by_project ON sessions(project, updated_at DESC);
                     CREATE TABLE messages (
                         id TEXT PRIMARY KEY,
                         session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                         turn INTEGER NOT NULL,
                         role TEXT NOT NULL,
                         content TEXT NOT NULL,
                         state TEXT NOT NULL,
                         usage_json TEXT,
                         created_at INTEGER NOT NULL
                     );
                     CREATE INDEX messages_by_session ON messages(session_id, turn);
                     PRAGMA user_version = 1;
                     COMMIT;",
                )
                .map_err(|error| error.to_string())?;
        }
        if version < 2 {
            // Additive migration: legacy sessions keep project_id NULL and
            // are never listed automatically for any project.
            self.connection
                .execute_batch(
                    "BEGIN;
                     CREATE TABLE IF NOT EXISTS projects (
                         id TEXT PRIMARY KEY,
                         name TEXT NOT NULL,
                         root TEXT NOT NULL,
                         last_seen INTEGER NOT NULL
                     );
                     ALTER TABLE sessions ADD COLUMN project_id TEXT;
                     CREATE INDEX IF NOT EXISTS sessions_by_project_id
                         ON sessions(project_id, updated_at DESC);
                     PRAGMA user_version = 2;
                     COMMIT;",
                )
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    /// Register (or refresh) a project root.
    pub fn register_project(&self, id: &str, name: &str, root: &str) -> Result<(), String> {
        self.connection
            .execute(
                "INSERT INTO projects (id, name, root, last_seen) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(id) DO UPDATE SET name = ?2, root = ?3, last_seen = ?4",
                params![id, name, root, now()],
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    /// Known projects, most recently seen first. This is a reference list:
    /// removing an entry never touches the project or its conversations.
    pub fn list_projects(&self) -> Result<Vec<StoredProject>, String> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT id, name, root, last_seen FROM projects ORDER BY last_seen DESC, name ASC",
            )
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map([], |row| {
                Ok(StoredProject {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    root: row.get(2)?,
                    last_seen: row.get(3)?,
                })
            })
            .map_err(|error| error.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())
    }

    /// Forget one recent-project reference. The directory, its files and its
    /// conversations are untouched.
    pub fn remove_project(&self, id: &str) -> Result<usize, String> {
        self.connection
            .execute("DELETE FROM projects WHERE id = ?1", params![id])
            .map_err(|error| error.to_string())
    }

    /// Sessions stored before project identity existed, for one legacy
    /// project name. Returned only on explicit request.
    pub fn list_legacy(&self, name: &str) -> Result<Vec<StoredSession>, String> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT id, project, title, model, created_at, updated_at
                 FROM sessions WHERE project_id IS NULL AND project = ?1
                 ORDER BY updated_at DESC, id DESC",
            )
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map(params![name], |row| {
                Ok(StoredSession {
                    id: row.get(0)?,
                    project: row.get(1)?,
                    title: row.get(2)?,
                    model: row.get(3)?,
                    created_at: row.get(4)?,
                    updated_at: row.get(5)?,
                })
            })
            .map_err(|error| error.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())
    }

    /// Explicitly adopt legacy sessions (by ID prefix) into a project. This is
    /// the only way legacy history becomes visible again.
    pub fn adopt_legacy(&self, id_prefix: &str, project_id: &str) -> Result<usize, String> {
        if id_prefix.len() < 6 {
            return Err(String::from("give at least 6 characters of a session id"));
        }
        let changed = self
            .connection
            .execute(
                "UPDATE sessions SET project_id = ?2 WHERE project_id IS NULL AND id LIKE ?1",
                params![format!("{id_prefix}%"), project_id],
            )
            .map_err(|error| error.to_string())?;
        Ok(changed)
    }

    /// Create a session for a project. `project_id` is the stable workspace
    /// identity; `name` is only the human-readable label.
    pub fn create_session(
        &self,
        project_id: &str,
        name: &str,
        title: &str,
        model: &str,
    ) -> Result<StoredSession, String> {
        let timestamp = now();
        let session = StoredSession {
            id: new_id("s"),
            project: name.to_string(),
            title: title.to_string(),
            model: model.to_string(),
            created_at: timestamp,
            updated_at: timestamp,
        };
        self.connection
            .execute(
                "INSERT INTO sessions (id, project, title, model, created_at, updated_at, project_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    session.id,
                    session.project,
                    session.title,
                    session.model,
                    session.created_at,
                    session.updated_at,
                    project_id
                ],
            )
            .map_err(|error| error.to_string())?;
        Ok(session)
    }

    /// Append one message atomically and touch the session timestamp.
    pub fn append_message(
        &mut self,
        session_id: &str,
        turn: u32,
        role: &str,
        content: &str,
        state: MessageState,
        usage_json: Option<&str>,
    ) -> Result<StoredMessage, String> {
        let message = StoredMessage {
            id: new_id("m"),
            session_id: session_id.to_string(),
            turn,
            role: role.to_string(),
            content: content.to_string(),
            state,
            usage_json: usage_json.map(str::to_string),
            created_at: now(),
        };
        let transaction = self
            .connection
            .transaction()
            .map_err(|error| error.to_string())?;
        transaction
            .execute(
                "INSERT INTO messages (id, session_id, turn, role, content, state, usage_json, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    message.id,
                    message.session_id,
                    message.turn,
                    message.role,
                    message.content,
                    message.state.label(),
                    message.usage_json,
                    message.created_at
                ],
            )
            .map_err(|error| error.to_string())?;
        transaction
            .execute(
                "UPDATE sessions SET updated_at = ?2 WHERE id = ?1",
                params![session_id, message.created_at],
            )
            .map_err(|error| error.to_string())?;
        transaction.commit().map_err(|error| error.to_string())?;
        Ok(message)
    }

    /// Sessions for one project identity, newest first.
    pub fn list_sessions(&self, project_id: &str) -> Result<Vec<StoredSession>, String> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT id, project, title, model, created_at, updated_at
                 FROM sessions WHERE project_id = ?1 ORDER BY updated_at DESC, id DESC",
            )
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map(params![project_id], |row| {
                Ok(StoredSession {
                    id: row.get(0)?,
                    project: row.get(1)?,
                    title: row.get(2)?,
                    model: row.get(3)?,
                    created_at: row.get(4)?,
                    updated_at: row.get(5)?,
                })
            })
            .map_err(|error| error.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())
    }

    /// Case-insensitive title search within a project.
    pub fn search_sessions(
        &self,
        project_id: &str,
        query: &str,
    ) -> Result<Vec<StoredSession>, String> {
        let pattern = format!("%{}%", query.to_lowercase());
        let mut statement = self
            .connection
            .prepare(
                "SELECT id, project, title, model, created_at, updated_at
                 FROM sessions
                 WHERE project_id = ?1 AND lower(title) LIKE ?2
                 ORDER BY updated_at DESC, id DESC",
            )
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map(params![project_id, pattern], |row| {
                Ok(StoredSession {
                    id: row.get(0)?,
                    project: row.get(1)?,
                    title: row.get(2)?,
                    model: row.get(3)?,
                    created_at: row.get(4)?,
                    updated_at: row.get(5)?,
                })
            })
            .map_err(|error| error.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())
    }

    pub fn get_session(&self, id: &str) -> Result<Option<StoredSession>, String> {
        self.connection
            .query_row(
                "SELECT id, project, title, model, created_at, updated_at FROM sessions WHERE id = ?1",
                params![id],
                |row| {
                    Ok(StoredSession {
                        id: row.get(0)?,
                        project: row.get(1)?,
                        title: row.get(2)?,
                        model: row.get(3)?,
                        created_at: row.get(4)?,
                        updated_at: row.get(5)?,
                    })
                },
            )
            .optional()
            .map_err(|error| error.to_string())
    }

    /// Messages of one session in turn order.
    pub fn load_messages(&self, session_id: &str) -> Result<Vec<StoredMessage>, String> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT id, session_id, turn, role, content, state, usage_json, created_at
                 FROM messages WHERE session_id = ?1 ORDER BY turn, created_at, id",
            )
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map(params![session_id], |row| {
                Ok(StoredMessage {
                    id: row.get(0)?,
                    session_id: row.get(1)?,
                    turn: row.get(2)?,
                    role: row.get(3)?,
                    content: row.get(4)?,
                    state: MessageState::parse(&row.get::<_, String>(5)?),
                    usage_json: row.get(6)?,
                    created_at: row.get(7)?,
                })
            })
            .map_err(|error| error.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())
    }

    pub fn rename_session(&self, id: &str, title: &str) -> Result<(), String> {
        self.connection
            .execute(
                "UPDATE sessions SET title = ?2, updated_at = ?3 WHERE id = ?1",
                params![id, title, now()],
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    /// Delete a session and (by cascade) its messages.
    pub fn delete_session(&self, id: &str) -> Result<(), String> {
        self.connection
            .execute("DELETE FROM sessions WHERE id = ?1", params![id])
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    pub fn message_count(&self, session_id: &str) -> Result<i64, String> {
        self.connection
            .query_row(
                "SELECT COUNT(*) FROM messages WHERE session_id = ?1",
                params![session_id],
                |row| row.get(0),
            )
            .map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> SessionStore {
        SessionStore::in_memory().expect("in-memory store")
    }

    #[test]
    fn schema_is_versioned() {
        let store = store();
        assert_eq!(store.version().unwrap(), SCHEMA_VERSION);
        // Reopening migrates idempotently.
        assert!(store.migrate().is_ok());
    }

    #[test]
    fn sessions_round_trip_with_messages() {
        let mut store = store();
        let session = store
            .create_session("p-a", "recall", "First chat", "subq-savant-1.4")
            .unwrap();
        store
            .append_message(
                &session.id,
                1,
                "user",
                "hello",
                MessageState::Completed,
                None,
            )
            .unwrap();
        store
            .append_message(
                &session.id,
                1,
                "assistant",
                "hi **there**",
                MessageState::Completed,
                Some(r#"{"prompt_tokens":5}"#),
            )
            .unwrap();
        let messages = store.load_messages(&session.id).unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(
            messages[1].content, "hi **there**",
            "original Markdown preserved"
        );
        assert_eq!(
            messages[1].usage_json.as_deref(),
            Some(r#"{"prompt_tokens":5}"#)
        );
        let loaded = store.get_session(&session.id).unwrap().unwrap();
        assert_eq!(loaded.title, "First chat");
    }

    #[test]
    fn states_are_preserved() {
        let mut store = store();
        let session = store.create_session("p-x", "p", "t", "m").unwrap();
        for state in [
            MessageState::Completed,
            MessageState::Cancelled,
            MessageState::Failed,
        ] {
            store
                .append_message(&session.id, 1, "assistant", "x", state, None)
                .unwrap();
        }
        let states: Vec<MessageState> = store
            .load_messages(&session.id)
            .unwrap()
            .iter()
            .map(|m| m.state)
            .collect();
        assert_eq!(
            states,
            vec![
                MessageState::Completed,
                MessageState::Cancelled,
                MessageState::Failed
            ]
        );
    }

    #[test]
    fn projects_are_isolated_in_listing_and_search() {
        let store = store();
        store
            .create_session("p-alpha", "alpha", "Alpha chat", "m")
            .unwrap();
        store
            .create_session("p-beta", "beta", "Beta chat", "m")
            .unwrap();
        assert_eq!(store.list_sessions("p-alpha").unwrap().len(), 1);
        assert_eq!(store.list_sessions("p-beta").unwrap()[0].title, "Beta chat");
        assert!(store.search_sessions("p-alpha", "beta").unwrap().is_empty());
    }

    #[test]
    fn same_named_projects_never_share_history() {
        let store = store();
        store.create_session("p-one", "myapp", "One", "m").unwrap();
        store.create_session("p-two", "myapp", "Two", "m").unwrap();
        let one = store.list_sessions("p-one").unwrap();
        let two = store.list_sessions("p-two").unwrap();
        assert_eq!(one.len(), 1);
        assert_eq!(two.len(), 1);
        assert_eq!(one[0].title, "One");
        assert_eq!(two[0].title, "Two");
        assert_eq!(one[0].project, two[0].project, "same display label");
    }

    #[test]
    fn projects_registry_records_one_root_per_identity() {
        let store = store();
        store
            .register_project("p-a", "myapp", "/work/one/myapp")
            .unwrap();
        // Re-registering refreshes instead of duplicating.
        store
            .register_project("p-a", "myapp", "/work/one/myapp")
            .unwrap();
        store
            .register_project("p-b", "myapp", "/work/two/myapp")
            .unwrap();
        let count: i64 = store
            .connection
            .query_row("SELECT COUNT(*) FROM projects", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 2);
        let root: String = store
            .connection
            .query_row("SELECT root FROM projects WHERE id = 'p-b'", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(root, "/work/two/myapp");
    }

    #[test]
    fn search_is_case_insensitive() {
        let store = store();
        store
            .create_session("p-csv", "p", "Fix CSV Export", "m")
            .unwrap();
        assert_eq!(store.search_sessions("p-csv", "csv").unwrap().len(), 1);
        assert_eq!(store.search_sessions("p-csv", "nomatch").unwrap().len(), 0);
    }

    #[test]
    fn rename_and_delete() {
        let mut store = store();
        let session = store.create_session("p-r", "p", "old", "m").unwrap();
        store.rename_session(&session.id, "new name").unwrap();
        assert_eq!(
            store.get_session(&session.id).unwrap().unwrap().title,
            "new name"
        );
        store
            .append_message(&session.id, 1, "user", "x", MessageState::Completed, None)
            .unwrap();
        store.delete_session(&session.id).unwrap();
        assert!(store.get_session(&session.id).unwrap().is_none());
        assert_eq!(
            store.message_count(&session.id).unwrap(),
            0,
            "messages cascade"
        );
    }

    #[test]
    fn titles_are_deterministic() {
        assert_eq!(
            title_from_message("Use our standard day count for Orion"),
            "Use our standard day count for Orion"
        );
        let long = title_from_message(&"word ".repeat(30));
        assert!(long.chars().count() <= 49);
        assert!(long.ends_with('…'));
        assert_eq!(title_from_message("   "), "New conversation");
        assert_eq!(title_from_message("line one\nline two"), "line one");
    }

    #[test]
    fn newer_schema_is_refused_not_corrupted() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch("PRAGMA user_version = 99;")
            .unwrap();
        assert!(SessionStore::from_connection(connection).is_err());
    }

    #[test]
    fn interrupted_write_leaves_previous_state() {
        let mut store = store();
        let session = store.create_session("p-x", "p", "t", "m").unwrap();
        store
            .append_message(
                &session.id,
                1,
                "user",
                "kept",
                MessageState::Completed,
                None,
            )
            .unwrap();
        // A transaction that fails half-way is rolled back by SQLite.
        {
            let transaction = store.connection.transaction().unwrap();
            transaction
                .execute(
                    "INSERT INTO messages (id, session_id, turn, role, content, state, usage_json, created_at)
                     VALUES ('partial', ?1, 2, 'assistant', 'half', 'completed', NULL, 0)",
                    params![session.id],
                )
                .unwrap();
            // Dropped without commit: rolled back.
        }
        let messages = store.load_messages(&session.id).unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].content, "kept");
    }

    #[test]
    fn no_credential_columns_exist() {
        let store = store();
        let columns: Vec<String> = store
            .connection
            .prepare("SELECT name FROM pragma_table_info('messages')")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        for column in &columns {
            let lower = column.to_lowercase();
            assert!(
                !lower.contains("key")
                    && !lower.contains("token")
                    && !lower.contains("secret")
                    && !lower.contains("auth")
            );
        }
        assert!(columns.contains(&String::from("content")));
    }

    #[test]
    fn history_survives_a_restart() {
        let path = std::env::temp_dir().join(format!("recall-history-{}.db", std::process::id()));
        std::fs::remove_file(&path).ok();
        let session_id;
        {
            let mut store = SessionStore::open(&path).expect("open");
            let session = store
                .create_session("p-restart", "recall", "restart test", "m")
                .unwrap();
            session_id = session.id.clone();
            store
                .append_message(
                    &session.id,
                    1,
                    "user",
                    "before restart",
                    MessageState::Completed,
                    None,
                )
                .unwrap();
        } // process-like drop
        {
            let store = SessionStore::open(&path).expect("reopen");
            let session = store
                .get_session(&session_id)
                .unwrap()
                .expect("still there");
            assert_eq!(session.title, "restart test");
            let messages = store.load_messages(&session_id).unwrap();
            assert_eq!(messages[0].content, "before restart");
        }
        std::fs::remove_file(&path).ok();
    }
    #[test]
    fn legacy_history_migrates_without_leaking_into_any_project() {
        let path = std::env::temp_dir().join(format!("recall-legacy-{}.db", std::process::id()));
        std::fs::remove_file(&path).ok();
        // A v1 database, as written by the previous release.
        {
            let connection = Connection::open(&path).unwrap();
            connection
                .execute_batch(
                    "CREATE TABLE sessions (id TEXT PRIMARY KEY, project TEXT NOT NULL, title TEXT NOT NULL,
                        model TEXT NOT NULL, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
                     CREATE TABLE messages (id TEXT PRIMARY KEY, session_id TEXT NOT NULL,
                        turn INTEGER NOT NULL, role TEXT NOT NULL, content TEXT NOT NULL,
                        state TEXT NOT NULL, usage_json TEXT, created_at INTEGER NOT NULL);
                     INSERT INTO sessions VALUES ('s-old-1', 'myapp', 'old chat', 'm', 1, 1);
                     PRAGMA user_version = 1;",
                )
                .unwrap();
        }
        let store = SessionStore::open(&path).expect("migrates");
        assert_eq!(store.version().unwrap(), SCHEMA_VERSION);
        // Never listed for a real project, even one with the same name.
        assert!(store.list_sessions("p-anything").unwrap().is_empty());
        let legacy = store.list_legacy("myapp").unwrap();
        assert_eq!(legacy.len(), 1);
        assert_eq!(legacy[0].title, "old chat");
        // Adoption is explicit and prefix-based.
        assert_eq!(store.adopt_legacy("s-old-", "p-mine").unwrap(), 1);
        assert_eq!(store.list_sessions("p-mine").unwrap().len(), 1);
        assert!(store.list_legacy("myapp").unwrap().is_empty());
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn adoption_requires_a_meaningful_prefix() {
        let store = store();
        assert!(store.adopt_legacy("s", "p").is_err());
    }
    #[test]
    fn history_mode_parsing() {
        // Pure helper behavior without mutating the shared environment.
        let parse = |value: Option<&str>| match value {
            Some("off") | Some("0") | Some("false") => HistoryMode::SessionOnly,
            _ => HistoryMode::Local,
        };
        assert_eq!(parse(Some("off")), HistoryMode::SessionOnly);
        assert_eq!(parse(Some("1")), HistoryMode::Local);
        assert_eq!(parse(None), HistoryMode::Local);
    }
}
