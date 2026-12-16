//! Neutral decision contracts: tool specifications, validated tool calls and
//! typed final answers.
//!
//! The model output is an untrusted proposal. Every call is parsed strictly,
//! checked against the fixed tool catalog and the host's limits, and only then
//! becomes a typed [`AgentToolCall`]. Nothing here knows a provider's wire
//! format - adapters translate to and from these types.

use crate::source_graph::AtlasQuery;
use crate::tools::{edit::EditArgs, AtlasArgs, ListArgs, ReadArgs, SearchArgs};
use serde::Deserialize;

/// Tool names exposed to models. Fixed by the engine, never by the model.
pub const LIST_TOOL: &str = "list_project_files";
pub const SEARCH_TOOL: &str = "search_project_source";
pub const READ_TOOL: &str = "read_project_file";
pub const PROPOSE_EDIT_TOOL: &str = "propose_file_edits";
pub const FIND_SYMBOLS_TOOL: &str = "find_symbols";
pub const INSPECT_SYMBOL_TOOL: &str = "inspect_symbol";
pub const FIND_REUSABLE_TOOL: &str = "find_reusable_implementations";
pub const CLARIFY_TOOL: &str = "ask_clarification";
pub const INSUFFICIENT_TOOL: &str = "report_insufficient_evidence";

/// Most calls accepted from one model turn.
pub const MAX_CALLS_PER_TURN: usize = 3;
/// Longest accepted path argument.
pub const MAX_PATH_CHARS: usize = 1024;
/// Longest accepted free-text argument.
pub const MAX_TEXT_CHARS: usize = 8_000;
/// Longest accepted proposed file content, in characters.
pub const MAX_EDIT_CHARS: usize = 60_000;
/// Most graph results one Atlas call may ask for.
pub const MAX_ATLAS_LIMIT: usize = 20;
/// Default graph results per Atlas call.
pub const DEFAULT_ATLAS_LIMIT: usize = 10;

/// One tool definition in provider-neutral JSON Schema form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    pub parameters: serde_json::Value,
}

/// The fixed catalog for this milestone: three read-only project tools and two
/// control tools that end a run honestly.
pub fn tool_catalog() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: LIST_TOOL,
            description: "List files and directories of the authorized project. Paths are workspace-relative and respect ignore files and exclusions.",
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "path": { "type": ["string", "null"], "description": "Workspace-relative directory, or null for the project root." },
                    "depth": { "type": ["integer", "null"], "description": "Recursion depth, or null for the default." }
                },
                "required": ["path", "depth"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: SEARCH_TOOL,
            description: "Search project source text. Returns workspace-relative paths with 1-based line and character columns.",
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Text to find." },
                    "regex": { "type": "boolean", "description": "Treat the query as a regular expression." },
                    "case_insensitive": { "type": "boolean", "description": "Ignore case." },
                    "path": { "type": ["string", "null"], "description": "Workspace-relative directory or file to limit the search, or null." },
                    "globs": { "type": "array", "items": { "type": "string" }, "description": "Optional glob filters such as *.rs." },
                    "context_lines": { "type": "integer", "description": "Lines of context around each match (0-5)." }
                },
                "required": ["query", "regex", "case_insensitive", "path", "globs", "context_lines"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: READ_TOOL,
            description: "Read a project file, whole or a bounded line range. Returns numbered lines and a content digest.",
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Workspace-relative file path." },
                    "start_line": { "type": ["integer", "null"], "description": "First line (1-based), or null." },
                    "end_line": { "type": ["integer", "null"], "description": "Last line (1-based inclusive), or null." }
                },
                "required": ["path", "start_line", "end_line"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: PROPOSE_EDIT_TOOL,
            description: "Propose creating or editing project files. Nothing is written until the user reviews the exact diff and approves each patch. Content is the complete new file text. For an existing file, give either expected_observation (the evidence id of an earlier whole-file read, e.g. \"E2\") or expected_sha256 (the complete 64-character whole-file digest the read observation printed); for a new file both are null.",
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "patches": {
                        "type": "array",
                        "description": "One to three file patches.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "path": { "type": "string", "description": "Workspace-relative file path." },
                                "content": { "type": "string", "description": "Complete new file content." },
                                "expected_sha256": { "type": ["string", "null"], "description": "Complete 64-character whole-file SHA-256 from a prior read observation, or null for a new file." },
                                "expected_observation": { "type": ["string", "null"], "description": "Evidence id (e.g. \"E2\") of an earlier whole-file read of this path; the host resolves it to the recorded digest. Use instead of expected_sha256." }
                            },
                            "required": ["path", "content", "expected_sha256"],
                            "additionalProperties": false
                        }
                    },
                    "verification": {
                        "type": "array",
                        "description": "Optional verification capabilities to run on the proposed changes after the user reviews them. The host chooses the programs and arguments; nothing here is a command.",
                        "items": { "type": "string", "enum": ["check", "build", "test", "format", "lint"] }
                    }
                },
                "required": ["patches", "verification"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: FIND_SYMBOLS_TOOL,
            description: "Find symbol definitions in the project's source graph by name or path fragment. Use it to learn what already exists before proposing new code. Results are classified: exact, resolved, ambiguous (several definitions - none chosen) or heuristic (substring match).",
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Symbol name, qualified path fragment or file path fragment." },
                    "limit": { "type": ["integer", "null"], "description": "Maximum results (1-20), or null for the default." }
                },
                "required": ["query", "limit"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: INSPECT_SYMBOL_TOOL,
            description: "Inspect one symbol in the source graph: its definition, callers, references, dependencies, the tests that call it and the files a change can affect - each with a file and line span. Prefer a qualified path when a short name is ambiguous. Relationships are syntactic evidence, not compiler proof.",
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "symbol": { "type": "string", "description": "Symbol name, qualified path (crate::module::name) or workspace-relative file path." },
                    "limit": { "type": ["integer", "null"], "description": "Maximum relationships per section (1-20), or null for the default." }
                },
                "required": ["symbol", "limit"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: FIND_REUSABLE_TOOL,
            description: "Look for existing implementations that may already do what new code would: non-test functions whose name or path matches the intent, plus measured duplicate candidates. Read the cited implementations before introducing new code; similarity is lexical evidence, not equivalence.",
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "intent": { "type": "string", "description": "What the new code should do, in a few words (e.g. \"csv escaping\")." },
                    "limit": { "type": ["integer", "null"], "description": "Maximum results (1-20), or null for the default." }
                },
                "required": ["intent", "limit"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: CLARIFY_TOOL,
            description: "Ask the user one precise question instead of guessing. Ends the current run.",
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "question": { "type": "string", "description": "The single question that unblocks the work." }
                },
                "required": ["question"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: INSUFFICIENT_TOOL,
            description: "Report that the authorized evidence is insufficient to continue. Ends the current run.",
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "summary": { "type": "string", "description": "What is missing and what was checked." }
                },
                "required": ["summary"],
                "additionalProperties": false
            }),
        },
    ]
}

/// Native tool names only (the control tools are also functions, so this is
/// the whole catalog minus nothing; kept for clarity at call sites).
pub fn project_tool_names() -> [&'static str; 7] {
    [
        LIST_TOOL,
        SEARCH_TOOL,
        READ_TOOL,
        PROPOSE_EDIT_TOOL,
        FIND_SYMBOLS_TOOL,
        INSPECT_SYMBOL_TOOL,
        FIND_REUSABLE_TOOL,
    ]
}

/// One raw tool call exactly as the model produced it. The arguments string
/// is kept verbatim so the provider conversation stays valid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

/// A call after strict parsing and host validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentToolCall {
    List(ListArgs),
    Search(SearchArgs),
    Read(ReadArgs),
    ProposeEdits {
        args: EditArgs,
        /// Verification capabilities the model asked the host to run after
        /// review. Names only: the host owns the programs and arguments.
        verification: Vec<crate::verification::VerificationCapability>,
    },
    /// Find symbol definitions by name or path fragment.
    FindSymbols {
        query: String,
        limit: usize,
    },
    /// One symbol with its relationships and impact.
    InspectSymbol {
        symbol: String,
        limit: usize,
    },
    /// Existing implementations that may already serve an intent.
    FindReusable {
        intent: String,
        limit: usize,
    },
    Clarify {
        question: String,
    },
    Insufficient {
        summary: String,
    },
}

impl AgentToolCall {
    pub fn name(&self) -> &'static str {
        match self {
            AgentToolCall::List(_) => LIST_TOOL,
            AgentToolCall::Search(_) => SEARCH_TOOL,
            AgentToolCall::Read(_) => READ_TOOL,
            AgentToolCall::ProposeEdits { .. } => PROPOSE_EDIT_TOOL,
            AgentToolCall::FindSymbols { .. } => FIND_SYMBOLS_TOOL,
            AgentToolCall::InspectSymbol { .. } => INSPECT_SYMBOL_TOOL,
            AgentToolCall::FindReusable { .. } => FIND_REUSABLE_TOOL,
            AgentToolCall::Clarify { .. } => CLARIFY_TOOL,
            AgentToolCall::Insufficient { .. } => INSUFFICIENT_TOOL,
        }
    }

    /// Whether this call ends the run without touching the filesystem.
    pub fn is_control(&self) -> bool {
        matches!(
            self,
            AgentToolCall::Clarify { .. } | AgentToolCall::Insufficient { .. }
        )
    }

    /// Compact human label for the activity view. Never claims more than the
    /// proposed call.
    pub fn label(&self) -> String {
        match self {
            AgentToolCall::List(args) => format!("listing {}", args.path.as_deref().unwrap_or(".")),
            AgentToolCall::Search(args) => format!("searching for {:?}", args.query),
            AgentToolCall::Read(args) => match (args.start_line, args.end_line) {
                (Some(start), Some(end)) => format!("reading {}:{start}-{end}", args.path),
                _ => format!("reading {}", args.path),
            },
            AgentToolCall::ProposeEdits { args, verification } => {
                let mut label = args.summary();
                if !verification.is_empty() {
                    label.push_str(&format!(
                        " (verify: {})",
                        verification
                            .iter()
                            .map(|capability| capability.name())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
                label
            }
            AgentToolCall::FindSymbols { query, .. } => {
                format!("searching the graph for {query:?}")
            }
            AgentToolCall::InspectSymbol { symbol, .. } => {
                format!("inspecting existing implementation {symbol}")
            }
            AgentToolCall::FindReusable { intent, .. } => {
                format!("looking for reusable code for {intent:?}")
            }
            AgentToolCall::Clarify { .. } => String::from("asking a clarifying question"),
            AgentToolCall::Insufficient { .. } => String::from("reporting insufficient evidence"),
        }
    }

    /// Identity for repeated-call detection: same tool, same canonical
    /// arguments.
    pub fn canonical_key(&self) -> String {
        match self {
            AgentToolCall::List(args) => format!(
                "list|{}|{}",
                args.path.as_deref().unwrap_or(""),
                args.depth.map(|d| d.to_string()).unwrap_or_default()
            ),
            AgentToolCall::Search(args) => format!(
                "search|{}|{}|{}|{}|{}|{}",
                args.query,
                args.regex,
                args.case_insensitive,
                args.path.as_deref().unwrap_or(""),
                args.globs.join(","),
                args.context_lines
            ),
            AgentToolCall::Read(args) => format!(
                "read|{}|{}|{}",
                args.path,
                args.start_line.map(|v| v.to_string()).unwrap_or_default(),
                args.end_line.map(|v| v.to_string()).unwrap_or_default()
            ),
            AgentToolCall::ProposeEdits { args, verification } => {
                let mut key = String::from("edit");
                for patch in &args.patches {
                    key.push_str(&format!(
                        "|{}|{}|{}",
                        patch.path,
                        patch.expected_sha256.as_deref().unwrap_or(""),
                        crate::sha256::sha256_hex(patch.content.as_bytes())
                    ));
                }
                for capability in verification {
                    key.push_str(&format!("|verify:{}", capability.name()));
                }
                key
            }
            AgentToolCall::FindSymbols { query, limit } => {
                format!("atlas-symbols|{query}|{limit}")
            }
            AgentToolCall::InspectSymbol { symbol, limit } => {
                format!("atlas-inspect|{symbol}|{limit}")
            }
            AgentToolCall::FindReusable { intent, limit } => {
                format!("atlas-reuse|{intent}|{limit}")
            }
            AgentToolCall::Clarify { question } => format!("clarify|{question}"),
            AgentToolCall::Insufficient { summary } => format!("insufficient|{summary}"),
        }
    }

    /// The filesystem tool kind, if this is a project tool call.
    pub fn tool_kind(&self) -> Option<crate::tools::ToolKind> {
        match self {
            AgentToolCall::List(_) => Some(crate::tools::ToolKind::List),
            AgentToolCall::Search(_) => Some(crate::tools::ToolKind::Search),
            AgentToolCall::Read(_) => Some(crate::tools::ToolKind::Read),
            AgentToolCall::ProposeEdits { .. } => Some(crate::tools::ToolKind::Edit),
            AgentToolCall::FindSymbols { .. }
            | AgentToolCall::InspectSymbol { .. }
            | AgentToolCall::FindReusable { .. } => Some(crate::tools::ToolKind::Atlas),
            AgentToolCall::Clarify { .. } | AgentToolCall::Insufficient { .. } => None,
        }
    }

    /// The engine-owned tool request for a filesystem call.
    pub fn to_request(&self, operation_id: String) -> Option<crate::tools::ToolRequest> {
        use crate::tools::ToolLimits;
        match self {
            AgentToolCall::List(args) => Some(crate::tools::ToolRequest::list(
                operation_id,
                args.clone(),
                ToolLimits::listing(),
            )),
            AgentToolCall::Search(args) => Some(crate::tools::ToolRequest::search(
                operation_id,
                args.clone(),
                ToolLimits::search(),
            )),
            AgentToolCall::Read(args) => Some(crate::tools::ToolRequest::read(
                operation_id,
                args.clone(),
                ToolLimits::reading(),
            )),
            AgentToolCall::ProposeEdits { args, .. } => Some(crate::tools::ToolRequest::edit(
                operation_id,
                args.clone(),
                ToolLimits::editing(),
                crate::tools::edit::EditLimits::defaults(),
            )),
            AgentToolCall::FindSymbols { query, limit } => Some(crate::tools::ToolRequest::atlas(
                operation_id,
                AtlasArgs {
                    query: AtlasQuery::Symbols {
                        text: query.clone(),
                        limit: *limit,
                    },
                },
                ToolLimits::atlas(),
            )),
            AgentToolCall::InspectSymbol { symbol, limit } => {
                Some(crate::tools::ToolRequest::atlas(
                    operation_id,
                    AtlasArgs {
                        query: AtlasQuery::Inspect {
                            target: symbol.clone(),
                            limit: *limit,
                        },
                    },
                    ToolLimits::atlas(),
                ))
            }
            AgentToolCall::FindReusable { intent, limit } => {
                Some(crate::tools::ToolRequest::atlas(
                    operation_id,
                    AtlasArgs {
                        query: AtlasQuery::Reuse {
                            hint: intent.clone(),
                            limit: *limit,
                        },
                    },
                    ToolLimits::atlas(),
                ))
            }
            _ => None,
        }
    }
}

/// Why a raw proposal was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecisionError {
    UnknownTool(String),
    InvalidArguments { tool: String, message: String },
    TooManyCalls(usize),
    ControlCallMustBeAlone,
    EmptyId,
    DuplicateId(String),
}

impl std::fmt::Display for DecisionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DecisionError::UnknownTool(name) => write!(
                f,
                "unknown tool {name:?}; available tools are list_project_files, \
                 search_project_source, read_project_file, propose_file_edits, \
                 find_symbols, inspect_symbol, find_reusable_implementations, \
                 ask_clarification, report_insufficient_evidence"
            ),
            DecisionError::InvalidArguments { tool, message } => {
                write!(f, "invalid arguments for {tool}: {message}")
            }
            DecisionError::TooManyCalls(count) => write!(
                f,
                "{count} tool calls in one turn; at most {MAX_CALLS_PER_TURN} are accepted"
            ),
            DecisionError::ControlCallMustBeAlone => write!(
                f,
                "ask_clarification and report_insufficient_evidence must be the only call in a turn"
            ),
            DecisionError::EmptyId => write!(f, "a tool call had an empty id"),
            DecisionError::DuplicateId(id) => write!(f, "duplicate tool call id {id:?}"),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ListCall {
    path: Option<String>,
    depth: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchCall {
    query: String,
    #[serde(default)]
    regex: bool,
    #[serde(default)]
    case_insensitive: bool,
    path: Option<String>,
    #[serde(default)]
    globs: Vec<String>,
    #[serde(default = "default_context")]
    context_lines: usize,
}

fn default_context() -> usize {
    2
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadCall {
    path: String,
    start_line: Option<usize>,
    end_line: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EditCall {
    patches: Vec<EditPatchCall>,
    /// Optional host-registered verification capabilities to run after the
    /// owner reviews the proposal. Names only - never commands.
    #[serde(default)]
    verification: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EditPatchCall {
    path: String,
    content: String,
    expected_sha256: Option<String>,
    /// Reference to an earlier whole-file read observation (`E2`), resolved by
    /// the engine to the complete digest it already recorded.
    #[serde(default)]
    expected_observation: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FindSymbolsCall {
    query: String,
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct InspectSymbolCall {
    symbol: String,
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FindReusableCall {
    intent: String,
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ClarifyCall {
    question: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct InsufficientCall {
    summary: String,
}

/// Validate a whole turn's raw calls. All-or-nothing: a turn with one invalid
/// call executes none of them.
pub fn validate_calls(raw: &[RawToolCall]) -> Result<Vec<AgentToolCall>, DecisionError> {
    if raw.len() > MAX_CALLS_PER_TURN {
        return Err(DecisionError::TooManyCalls(raw.len()));
    }
    let mut seen_ids = std::collections::BTreeSet::new();
    let mut calls = Vec::with_capacity(raw.len());
    for call in raw {
        if call.id.trim().is_empty() {
            return Err(DecisionError::EmptyId);
        }
        if !seen_ids.insert(call.id.clone()) {
            return Err(DecisionError::DuplicateId(call.id.clone()));
        }
        calls.push(validate_one(call)?);
    }
    if calls.len() > 1 && calls.iter().any(AgentToolCall::is_control) {
        return Err(DecisionError::ControlCallMustBeAlone);
    }
    Ok(calls)
}

fn validate_one(call: &RawToolCall) -> Result<AgentToolCall, DecisionError> {
    let name = call.name.as_str();
    let arguments = call.arguments.trim();
    let parse = |arguments: &str| -> Result<serde_json::Value, DecisionError> {
        if arguments.is_empty() {
            return Ok(serde_json::json!({}));
        }
        serde_json::from_str(arguments).map_err(|error| DecisionError::InvalidArguments {
            tool: name.to_string(),
            message: format!("arguments are not valid JSON: {error}"),
        })
    };
    let value = parse(arguments)?;
    fn typed<T: serde::de::DeserializeOwned>(
        value: serde_json::Value,
    ) -> Result<T, serde_json::Error> {
        serde_json::from_value(value)
    }
    match name {
        LIST_TOOL => {
            let parsed: ListCall =
                typed(value).map_err(|error| DecisionError::InvalidArguments {
                    tool: name.to_string(),
                    message: error.to_string(),
                })?;
            check_path(parsed.path.as_deref())?;
            Ok(AgentToolCall::List(ListArgs {
                path: parsed.path,
                depth: parsed.depth,
            }))
        }
        SEARCH_TOOL => {
            let parsed: SearchCall =
                typed(value).map_err(|error| DecisionError::InvalidArguments {
                    tool: name.to_string(),
                    message: error.to_string(),
                })?;
            if parsed.query.trim().is_empty() {
                return Err(DecisionError::InvalidArguments {
                    tool: name.to_string(),
                    message: String::from("query must not be empty"),
                });
            }
            if parsed.query.chars().count() > MAX_TEXT_CHARS {
                return Err(DecisionError::InvalidArguments {
                    tool: name.to_string(),
                    message: format!("query is longer than {MAX_TEXT_CHARS} characters"),
                });
            }
            check_path(parsed.path.as_deref())?;
            if parsed.globs.len() > 8 {
                return Err(DecisionError::InvalidArguments {
                    tool: name.to_string(),
                    message: String::from("at most 8 glob filters"),
                });
            }
            Ok(AgentToolCall::Search(SearchArgs {
                query: parsed.query,
                regex: parsed.regex,
                case_insensitive: parsed.case_insensitive,
                path: parsed.path,
                globs: parsed.globs,
                context_lines: parsed.context_lines.min(5),
            }))
        }
        READ_TOOL => {
            let parsed: ReadCall =
                typed(value).map_err(|error| DecisionError::InvalidArguments {
                    tool: name.to_string(),
                    message: error.to_string(),
                })?;
            check_path(Some(&parsed.path))?;
            Ok(AgentToolCall::Read(ReadArgs {
                path: parsed.path,
                start_line: parsed.start_line,
                end_line: parsed.end_line,
            }))
        }
        PROPOSE_EDIT_TOOL => {
            let parsed: EditCall =
                typed(value).map_err(|error| DecisionError::InvalidArguments {
                    tool: name.to_string(),
                    message: error.to_string(),
                })?;
            if parsed.patches.is_empty() {
                return Err(DecisionError::InvalidArguments {
                    tool: name.to_string(),
                    message: String::from("at least one patch is required"),
                });
            }
            if parsed.patches.len() > crate::tools::edit::MAX_PATCHES_PER_PROPOSAL {
                return Err(DecisionError::InvalidArguments {
                    tool: name.to_string(),
                    message: format!(
                        "{} patches; at most {} are accepted",
                        parsed.patches.len(),
                        crate::tools::edit::MAX_PATCHES_PER_PROPOSAL
                    ),
                });
            }
            let mut patches = Vec::with_capacity(parsed.patches.len());
            for patch in parsed.patches {
                check_path(Some(&patch.path))?;
                if patch.content.chars().count() > MAX_EDIT_CHARS {
                    return Err(DecisionError::InvalidArguments {
                        tool: name.to_string(),
                        message: format!(
                            "content for {:?} is longer than {MAX_EDIT_CHARS} characters",
                            patch.path
                        ),
                    });
                }
                if let Some(digest) = &patch.expected_sha256 {
                    let valid = digest.len() == 64
                        && digest
                            .chars()
                            .all(|character| character.is_ascii_hexdigit());
                    if !valid {
                        return Err(DecisionError::InvalidArguments {
                            tool: name.to_string(),
                            message: format!(
                                "expected_sha256 for {:?} is not a 64-character hexadecimal SHA-256",
                                patch.path
                            ),
                        });
                    }
                }
                if let Some(reference) = &patch.expected_observation {
                    let valid = reference.len() >= 2
                        && reference.starts_with('E')
                        && reference[1..]
                            .chars()
                            .all(|character| character.is_ascii_digit());
                    if !valid {
                        return Err(DecisionError::InvalidArguments {
                            tool: name.to_string(),
                            message: format!(
                                "expected_observation for {:?} is not an evidence id like \"E2\"",
                                patch.path
                            ),
                        });
                    }
                }
                patches.push(crate::tools::edit::PatchArgs {
                    path: patch.path,
                    content: patch.content,
                    expected_sha256: patch.expected_sha256,
                    expected_observation: patch.expected_observation,
                });
            }
            let mut verification = Vec::new();
            for capability_name in &parsed.verification {
                match crate::verification::VerificationCapability::parse(capability_name) {
                    Some(capability) => {
                        if !verification.contains(&capability) {
                            verification.push(capability);
                        }
                    }
                    None => {
                        return Err(DecisionError::InvalidArguments {
                            tool: name.to_string(),
                            message: format!(
                            "unknown verification capability {capability_name:?}; registered: {}",
                            crate::verification::VerificationCapability::ALL
                                .iter()
                                .map(|capability| capability.name())
                                .collect::<Vec<_>>()
                                .join(", ")
                        ),
                        })
                    }
                }
            }
            Ok(AgentToolCall::ProposeEdits {
                args: EditArgs { patches },
                verification,
            })
        }
        FIND_SYMBOLS_TOOL => {
            let parsed: FindSymbolsCall =
                typed(value).map_err(|error| DecisionError::InvalidArguments {
                    tool: name.to_string(),
                    message: error.to_string(),
                })?;
            bounded_argument(name, "query", &parsed.query, MAX_TEXT_CHARS)?;
            Ok(AgentToolCall::FindSymbols {
                query: parsed.query,
                limit: atlas_limit(parsed.limit),
            })
        }
        INSPECT_SYMBOL_TOOL => {
            let parsed: InspectSymbolCall =
                typed(value).map_err(|error| DecisionError::InvalidArguments {
                    tool: name.to_string(),
                    message: error.to_string(),
                })?;
            bounded_argument(name, "symbol", &parsed.symbol, MAX_PATH_CHARS)?;
            Ok(AgentToolCall::InspectSymbol {
                symbol: parsed.symbol,
                limit: atlas_limit(parsed.limit),
            })
        }
        FIND_REUSABLE_TOOL => {
            let parsed: FindReusableCall =
                typed(value).map_err(|error| DecisionError::InvalidArguments {
                    tool: name.to_string(),
                    message: error.to_string(),
                })?;
            bounded_argument(name, "intent", &parsed.intent, MAX_TEXT_CHARS)?;
            Ok(AgentToolCall::FindReusable {
                intent: parsed.intent,
                limit: atlas_limit(parsed.limit),
            })
        }
        CLARIFY_TOOL => {
            let parsed: ClarifyCall =
                typed(value).map_err(|error| DecisionError::InvalidArguments {
                    tool: name.to_string(),
                    message: error.to_string(),
                })?;
            if parsed.question.trim().is_empty() {
                return Err(DecisionError::InvalidArguments {
                    tool: name.to_string(),
                    message: String::from("question must not be empty"),
                });
            }
            Ok(AgentToolCall::Clarify {
                question: parsed.question,
            })
        }
        INSUFFICIENT_TOOL => {
            let parsed: InsufficientCall =
                typed(value).map_err(|error| DecisionError::InvalidArguments {
                    tool: name.to_string(),
                    message: error.to_string(),
                })?;
            if parsed.summary.trim().is_empty() {
                return Err(DecisionError::InvalidArguments {
                    tool: name.to_string(),
                    message: String::from("summary must not be empty"),
                });
            }
            Ok(AgentToolCall::Insufficient {
                summary: parsed.summary,
            })
        }
        other => Err(DecisionError::UnknownTool(other.to_string())),
    }
}

fn check_path(path: Option<&str>) -> Result<(), DecisionError> {
    if let Some(path) = path {
        if path.chars().count() > MAX_PATH_CHARS {
            return Err(DecisionError::InvalidArguments {
                tool: String::from("path"),
                message: format!("path is longer than {MAX_PATH_CHARS} characters"),
            });
        }
    }
    Ok(())
}

/// A required free-text argument: non-empty after trimming and within its cap.
fn bounded_argument(tool: &str, field: &str, value: &str, max: usize) -> Result<(), DecisionError> {
    if value.trim().is_empty() {
        return Err(DecisionError::InvalidArguments {
            tool: tool.to_string(),
            message: format!("{field} must not be empty"),
        });
    }
    if value.chars().count() > max {
        return Err(DecisionError::InvalidArguments {
            tool: tool.to_string(),
            message: format!("{field} is longer than {max} characters"),
        });
    }
    Ok(())
}

/// Clamp a requested result count into the engine's bound.
fn atlas_limit(limit: Option<usize>) -> usize {
    limit
        .unwrap_or(DEFAULT_ATLAS_LIMIT)
        .clamp(1, MAX_ATLAS_LIMIT)
}

/// What kind of closing turn this is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnswerKind {
    Answer,
    Clarification {
        question: String,
    },
    InsufficientEvidence {
        summary: String,
    },
    /// A host-bounded run ended on a budget: the text is what could be
    /// established from the collected evidence, never a completed task.
    Exhausted {
        reason: String,
    },
}

impl AnswerKind {
    pub fn label(&self) -> &'static str {
        match self {
            AnswerKind::Answer => "answer",
            AnswerKind::Clarification { .. } => "clarification",
            AnswerKind::InsufficientEvidence { .. } => "insufficient evidence",
            AnswerKind::Exhausted { .. } => "partial answer (budget exhausted)",
        }
    }
}

/// A citation resolved against evidence actually observed in this run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Citation {
    /// Engine-assigned evidence id, e.g. `E2`.
    pub evidence_id: String,
    /// Human reference, e.g. `read crates/recall/src/lib.rs:1-30`.
    pub reference: String,
}

/// The model's closing turn, with citations validated locally.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentAnswer {
    pub kind: AnswerKind,
    pub text: String,
    pub citations: Vec<Citation>,
    /// Cited ids that were never observed in this run.
    pub invalid_citations: Vec<String>,
    /// True when project evidence exists but the answer cites none of it.
    pub ungrounded: bool,
}

impl AgentAnswer {
    /// Whether the answer text cites at least one observed source.
    pub fn is_grounded(&self) -> bool {
        !self.citations.is_empty() && self.invalid_citations.is_empty()
    }

    pub fn summary(&self) -> String {
        match &self.kind {
            AnswerKind::Answer => {
                if self.ungrounded {
                    String::from("answer (no project citations)")
                } else {
                    format!("answer with {} citation(s)", self.citations.len())
                }
            }
            AnswerKind::Clarification { .. } => String::from("clarification requested"),
            AnswerKind::InsufficientEvidence { .. } => {
                String::from("insufficient evidence reported")
            }
            AnswerKind::Exhausted { .. } => String::from("partial answer (budget exhausted)"),
        }
    }
}

/// A known evidence source available for citation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownEvidence {
    pub evidence_id: String,
    pub reference: String,
}

/// Parse `[E1]` / `[E1, E2]` citation tokens and resolve them against the
/// evidence observed in this run. Unknown ids are reported, never silently
/// dropped.
pub fn resolve_answer(kind: AnswerKind, text: String, known: &[KnownEvidence]) -> AgentAnswer {
    let mut citations: Vec<Citation> = Vec::new();
    let mut invalid: Vec<String> = Vec::new();
    let mut rest = text.as_str();
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        let Some(close) = after.find(']') else {
            break;
        };
        let inner = &after[..close];
        let tokens: Vec<&str> = inner.split(',').map(str::trim).collect();
        let parsed: Option<Vec<&str>> = tokens
            .iter()
            .map(|token| {
                token
                    .strip_prefix('E')
                    .filter(|digits| {
                        !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())
                    })
                    .map(|_| *token)
            })
            .collect();
        if let Some(tokens) = parsed {
            for token in tokens {
                match known.iter().find(|item| item.evidence_id == token) {
                    Some(evidence) => {
                        if !citations
                            .iter()
                            .any(|citation| citation.evidence_id == token)
                        {
                            citations.push(Citation {
                                evidence_id: token.to_string(),
                                reference: evidence.reference.clone(),
                            });
                        }
                    }
                    None => {
                        if !invalid.iter().any(|item| item == token) {
                            invalid.push(token.to_string());
                        }
                    }
                }
            }
        }
        rest = &after[close + 1..];
    }
    let ungrounded = kind == AnswerKind::Answer && citations.is_empty() && !known.is_empty();
    AgentAnswer {
        kind,
        text,
        citations,
        invalid_citations: invalid,
        ungrounded,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(name: &str, arguments: &str) -> RawToolCall {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        RawToolCall {
            id: format!("call_{id}"),
            name: name.to_string(),
            arguments: arguments.to_string(),
        }
    }

    #[test]
    fn catalog_names_are_unique_and_schemas_are_strict() {
        let catalog = tool_catalog();
        let mut names: Vec<&str> = catalog.iter().map(|tool| tool.name).collect();
        let count = names.len();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), count);
        for tool in &catalog {
            let schema = &tool.parameters;
            assert_eq!(schema["type"], "object");
            assert_eq!(schema["additionalProperties"], false, "{}", tool.name);
            let properties = schema["properties"].as_object().unwrap();
            let required = schema["required"].as_array().unwrap();
            assert_eq!(properties.len(), required.len(), "{}", tool.name);
        }
    }

    #[test]
    fn valid_calls_become_typed() {
        let calls = validate_calls(&[
            raw(LIST_TOOL, r#"{"path":"src","depth":2}"#),
            raw(
                SEARCH_TOOL,
                r#"{"query":"SessionStore","regex":false,"case_insensitive":false,"path":null,"globs":["*.rs"],"context_lines":1}"#,
            ),
        ])
        .unwrap();
        assert!(matches!(&calls[0], AgentToolCall::List(args) if args.depth == Some(2)));
        assert!(matches!(&calls[1], AgentToolCall::Search(args) if args.globs == vec!["*.rs"]));
    }

    #[test]
    fn unknown_tools_and_malformed_arguments_are_rejected() {
        assert_eq!(
            validate_calls(&[raw("run_shell", r#"{"command":"rm -rf"}"#)]).unwrap_err(),
            DecisionError::UnknownTool(String::from("run_shell"))
        );
        assert!(matches!(
            validate_calls(&[raw(READ_TOOL, "{not json")]).unwrap_err(),
            DecisionError::InvalidArguments { .. }
        ));
        assert!(matches!(
            validate_calls(&[raw(
                READ_TOOL,
                r#"{"path":"a.rs","start_line":1,"end_line":2,"extra":true}"#
            )])
            .unwrap_err(),
            DecisionError::InvalidArguments { .. }
        ));
    }

    #[test]
    fn a_turn_is_all_or_nothing_and_control_calls_stand_alone() {
        assert!(validate_calls(&[
            raw(
                READ_TOOL,
                r#"{"path":"a.rs","start_line":null,"end_line":null}"#
            ),
            raw("made_up", "{}"),
        ])
        .is_err());
        assert_eq!(
            validate_calls(&[
                raw(CLARIFY_TOOL, r#"{"question":"Which cohort?"}"#),
                raw(LIST_TOOL, r#"{"path":null,"depth":null}"#),
            ])
            .unwrap_err(),
            DecisionError::ControlCallMustBeAlone
        );
        let calls =
            validate_calls(&[raw(CLARIFY_TOOL, r#"{"question":"Which cohort?"}"#)]).unwrap();
        assert!(
            matches!(&calls[0], AgentToolCall::Clarify { question } if question.contains("cohort"))
        );
    }

    #[test]
    fn call_count_is_bounded() {
        let calls: Vec<RawToolCall> = (0..=MAX_CALLS_PER_TURN)
            .map(|index| RawToolCall {
                id: format!("call_{index}"),
                name: LIST_TOOL.to_string(),
                arguments: String::from(r#"{"path":null,"depth":null}"#),
            })
            .collect();
        assert!(matches!(
            validate_calls(&calls),
            Err(DecisionError::TooManyCalls(_))
        ));
    }

    #[test]
    fn duplicate_ids_are_rejected() {
        let mut first = raw(LIST_TOOL, r#"{"path":null,"depth":null}"#);
        let mut second = raw(LIST_TOOL, r#"{"path":null,"depth":null}"#);
        first.id = String::from("same");
        second.id = String::from("same");
        assert!(matches!(
            validate_calls(&[first, second]),
            Err(DecisionError::DuplicateId(_))
        ));
    }

    #[test]
    fn atlas_calls_are_validated_bounded_and_typed() {
        let calls =
            validate_calls(&[raw(FIND_SYMBOLS_TOOL, r#"{"query":"save","limit":500}"#)]).unwrap();
        assert!(
            matches!(&calls[0], AgentToolCall::FindSymbols { limit, .. } if *limit == MAX_ATLAS_LIMIT),
            "a requested limit is clamped to the engine bound"
        );
        assert_eq!(calls[0].tool_kind(), Some(crate::tools::ToolKind::Atlas));
        let request = calls[0].to_request(String::from("op-1")).unwrap();
        match request.arguments() {
            crate::tools::ToolArguments::Atlas(args) => assert_eq!(
                args.query,
                crate::source_graph::AtlasQuery::Symbols {
                    text: String::from("save"),
                    limit: MAX_ATLAS_LIMIT,
                }
            ),
            other => panic!("unexpected arguments: {other:?}"),
        }
        // Empty text is rejected; a zero limit becomes one.
        assert!(
            validate_calls(&[raw(FIND_SYMBOLS_TOOL, r#"{"query":"   ","limit":null}"#)]).is_err()
        );
        let zero = validate_calls(&[raw(
            INSPECT_SYMBOL_TOOL,
            r#"{"symbol":"crate::a::b","limit":0}"#,
        )])
        .unwrap();
        assert!(matches!(&zero[0], AgentToolCall::InspectSymbol { limit, .. } if *limit == 1));
        let reuse = validate_calls(&[raw(
            FIND_REUSABLE_TOOL,
            r#"{"intent":"csv escaping","limit":null}"#,
        )])
        .unwrap();
        assert!(matches!(
            &reuse[0],
            AgentToolCall::FindReusable { limit, .. } if *limit == DEFAULT_ATLAS_LIMIT
        ));
    }

    #[test]
    fn canonical_keys_distinguish_arguments() {
        let first = validate_calls(&[raw(LIST_TOOL, r#"{"path":"a","depth":1}"#)]).unwrap();
        let second = validate_calls(&[raw(LIST_TOOL, r#"{"path":"a","depth":1}"#)]).unwrap();
        let third = validate_calls(&[raw(LIST_TOOL, r#"{"path":"b","depth":1}"#)]).unwrap();
        assert_eq!(first[0].canonical_key(), second[0].canonical_key());
        assert_ne!(first[0].canonical_key(), third[0].canonical_key());
    }

    #[test]
    fn citations_resolve_against_observed_evidence_only() {
        let known = vec![
            KnownEvidence {
                evidence_id: String::from("E1"),
                reference: String::from("list ."),
            },
            KnownEvidence {
                evidence_id: String::from("E2"),
                reference: String::from("read src/lib.rs:1-30"),
            },
        ];
        let answer = resolve_answer(
            AnswerKind::Answer,
            String::from("History lives in session_store.rs [E2] and the tree [E1, E9]."),
            &known,
        );
        assert_eq!(answer.citations.len(), 2);
        assert_eq!(answer.invalid_citations, vec![String::from("E9")]);
        assert!(!answer.ungrounded);

        let ungrounded = resolve_answer(
            AnswerKind::Answer,
            String::from("I believe it is in the database."),
            &known,
        );
        assert!(ungrounded.ungrounded);
        assert!(ungrounded.citations.is_empty());

        let no_evidence = resolve_answer(AnswerKind::Answer, String::from("Hello."), &[]);
        assert!(!no_evidence.ungrounded, "nothing was observed to cite");

        let clarify = resolve_answer(
            AnswerKind::Clarification {
                question: String::from("Which cohort?"),
            },
            String::from("Which cohort?"),
            &known,
        );
        assert!(!clarify.ungrounded, "a question is not a grounded claim");
    }

    #[test]
    fn ordinary_brackets_are_not_citations() {
        let known = vec![KnownEvidence {
            evidence_id: String::from("E1"),
            reference: String::from("list ."),
        }];
        let answer = resolve_answer(
            AnswerKind::Answer,
            String::from("Use vec[i] and [not a citation] here [E1]."),
            &known,
        );
        assert_eq!(answer.citations.len(), 1);
        assert!(answer.invalid_citations.is_empty());
    }
}
