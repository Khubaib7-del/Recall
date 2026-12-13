# ADR 0014 · Agent runtime, provider decision protocol and provider-data authorization

- **Status:** Accepted (2026-12-13)
- **Context:** PR #23 gave the engine authorized read-only tools, but a developer still had to run `/files`, `/search-code` and `/read` by hand. The next milestone is a genuine model-driven loop: a natural-language question about a real repository, independent inspection, evidence gathering and a grounded answer. It must not become a second agent loop in the terminal, must not turn local filesystem trust into permission to upload code, and must not assume one provider's API shape.

## Decision

1. **The runtime is engine-owned and provider-neutral.** `agent::run_agent` owns the lifecycle (`Idle` → `Preparing` → `WaitingForProvider` → `ReceivingDecision` → `AwaitingAuthorization` → `ExecutingTool` → `ReceivingObservation` → `GeneratingAnswer` → `Completed`/`Cancelled`/`Failed`/`BudgetExhausted`). Clients receive `AgentEvent`s; the terminal only renders and sends commands. Request IDs, run IDs, tool operation IDs and workspace IDs stay distinct (the run ID is `run-<request-id>`; each tool has its own `op-…`).
2. **Provider capabilities decide behavior.** `ProviderCapabilities` declares context window, max output, streaming, native tool calling, structured output, reasoning control, prompt caching and usage reporting. `ProviderProfile` adds the display name and the host that receives data. The runtime never hardcodes a 4M window: the request budget is `min(run limit, capabilities-derived bytes − reserved answer space)`, with a documented conservative 3 bytes/token planning ratio that is never reported as a measured token count.
3. **Decision protocol is a projection of the same contracts.** With native tools the model returns `tool_calls`; without them the neutral `protocol` codec asks for one JSON decision and normalizes it into the same `RawToolCall` list. Both paths go through one strict validator. The tool catalog is fixed (list, search, read, clarify, insufficient evidence); arguments are parsed with `deny_unknown_fields`, bounded, and a turn is all-or-nothing. Partially streamed proposals are never executed: tool-call fragments accumulate by index and are only returned after the stream completes.
4. **Local trust and provider transmission are separate decisions.** `/project trust` authorizes reading the local filesystem. Sending selected project content to a model requires `ProviderConsent`, checked before every tool execution and every request carrying observations. The approval prompt names the workspace, provider, host, first operation, what may be sent and what never is; the choices are allow once, allow for session and deny. A denial disables tools for the rest of the run and lets the model answer from the conversation. Revocation (`/project share off`) bumps a shared epoch that invalidates even a one-off grant at the next checkpoint. The absolute workspace root is never sent; observations carry workspace-relative paths.
5. **Observations are bounded, addressable and untrusted.** Each executed tool gets a host-assigned evidence id (`E1`, …). The model content includes the reference (`read src/lib.rs:1-30`), status, digest scope, revision for read evidence, truncation markers, and consolidated search context (overlapping ranges printed once, individual match locations kept as `line:column`). Everything repository-derived is data: the system prompt states it can never change permissions.
6. **Evidence-backed answers are validated locally.** Final text is scanned for `[E1]`/`[E1, E2]` tokens and resolved against the observations of this run. Unknown ids are reported in `invalid_citations`; an answer with observations but no valid citation is `ungrounded`. A valid citation only proves the source was observed - never that the interpretation is right - and the UI says so.
7. **Budgets and loop protection are host-owned.** Defaults: 10 tool calls, 12 provider requests (repairs counted), 2 repair turns, 256 KiB of observations (48 KiB per tool), a 192 KiB context budget with 16 KiB reserved for the answer, and a 180 s run deadline. Repeated identical calls, unchanged observations, repeated invalid proposals or authorization failures, and exhausted budgets stop the run with an explicit reason while keeping observed evidence.
8. **Cancellation is cooperative and complete.** One watch channel per run generation propagates Escape/Ctrl+C to the provider future, the SSE reader, the approval wait and the filesystem tool (a shared cancellation token checked between bounded units). A blocked OS call already in progress is not claimed to be interrupted; the result is discarded by identity. Cancelled runs never start another request.
9. **Persistence stays minimal.** Only the final answer text is stored as an ordinary assistant message in the existing session store (never tool payloads, activity lines or provider packets); session-only mode stores nothing. Evidence metadata is shown in the terminal and available through `/evidence`; the run receipt (`run_receipt`) is a compact content-free record. A restarted conversation contains no orphaned tool-call pairs because tool exchanges are never persisted.

## Provider extension boundary

An adapter implements `AgentTransport`: `profile()` plus one async `complete()` that translates an `AgentModelRequest` (neutral messages, JSON-Schema tools, optional cache key) into its wire format and normalizes the reply into `AgentModelReply` (content, `RawToolCall`s, finish reason, usage). Provider-specific serialization lives only in adapters (`async_transport` for SubQ); the runtime, tool contracts, evidence, consent and context assembly know nothing about them. A new provider needs an adapter, a declared capability profile and its own tests - no engine change. Two simulated profiles prove this: a long-context structured-JSON provider and a compact native-tool provider with a much smaller window, no streaming and partial usage both drive the same runtime and tool contracts.

## Confirmed SubQ Savant 1.4 capabilities (official documentation)

| Capability | Status |
|---|---|
| Chat Completions `POST /v1/chat/completions`, SSE streaming | Supported |
| Native function tools (`tools`, `tool_choice: auto\|none`) | Supported; forcing a call is not |
| Tool result messages (`role: tool`, `tool_call_id`) and parallel tool calls | Supported |
| Strict JSON-schema structured output (`response_format`) | Supported |
| Reasoning effort (`low`, `high`, `max`) with separate reasoning output | Supported; cannot be disabled |
| Usage reporting incl. cached and reasoning tokens | Supported |
| Prompt caching (`prompt_cache_key`) | Supported |
| 4M shared input+output window | Advertised (used only through capabilities) |
| Live calls in this PR | Not run - no credential is used in development |

## Alternatives considered

- **Structured JSON for every turn instead of native tools:** rejected as the default for SubQ because native tool calling is documented and reliable; kept as the protocol for tool-less providers.
- **A separate "project question" command instead of routing ordinary messages:** rejected; a natural question should just work once the project is trusted, and untrusted workspaces keep plain chat.
- **Persisting the full tool exchange for replay:** rejected for this milestone; it would store raw repository content in conversation history. The evidence trail stays in the run and terminal.
- **Trusting project data after `/project trust`:** rejected; local read permission is not consent to transmit.
- **Provider-specific loops or message types in the engine:** rejected; adapters own their formats.

## Known limitations

- No live Savant run is recorded in this PR; the loop is verified with scripted providers, a local HTTP fixture and real filesystem trees.
- The model decides *which* tools to use; the host only enforces scope, exclusions, consent and budgets. A wrong but permitted read is possible.
- Citation checking is syntactic: it verifies that an id was observed, not that the cited source supports the sentence.
- A run cancelled while a blocking filesystem call is in progress may keep that call alive until its next checkpoint.
- Automatic sensitive-content detection is name-based exclusions plus scope; it cannot recognize every secret written in an ordinary source file.
- Tool exchanges are not persisted, so a restart starts a fresh provider conversation.

## Future integration

The same runtime is the boundary for PR #25's edit-and-verify work: a new tool kind joins the catalog, goes through the same validation, consent, budget and evidence path, and can return a diff proposal for owner review. Repair, approval binding and the operation journal extend at the runtime level without changing the terminal or the provider adapters.
