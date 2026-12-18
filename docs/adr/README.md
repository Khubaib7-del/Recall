# Architecture decision records

Significant technical choices, one small record each. A record states the
context, the decision, the alternatives considered and the consequences. It is
not rewritten later: a superseding decision gets a new number.

| ADR | Title | Status |
|---|---|---|
| [0001](0001-credential-storage-and-platform-paths.md) | Credential storage and platform paths | Accepted |
| [0002](0002-interactive-session-boundary.md) | Interactive session boundary | Accepted |
| [0003](0003-terminal-interface-foundation.md) | Terminal interface foundation | Accepted |
| [0004](0004-tui-auth-and-offline-screens.md) | TUI authentication screen and offline screen | Accepted |
| [0005](0005-auth-flow-refinement.md) | Auth flow refinement | Accepted |
| [0006](0006-chat-workspace-and-learning-boundaries.md) | Chat workspace, streaming lifecycle and learning-ready boundaries | Accepted |
| [0007](0007-silk-mark-and-workspace-home.md) | Silk mark rasterization and workspace home | Accepted |
| [0008](0008-cancellable-async-transport.md) | Cancellable asynchronous transport and worker lifecycle | Accepted |
| [0009](0009-markdown-popup-composer.md) | Markdown rendering, popup component and composer editing | Accepted |
| [0010](0010-session-persistence-and-sidebar.md) | Local session persistence and the conversation sidebar | Accepted |
| [0011](0011-workspace-identity-and-preferences.md) | Workspace identity, render-cache identity and preferences | Accepted |
| [0012](0012-conversation-lifecycle-and-notifications.md) | Conversation lifecycle, notifications and sidebar interaction | Accepted |
| [0013](0013-project-workspace-and-filesystem-authorization.md) | Project workspace, filesystem authorization and read-only tool contracts | Accepted |
| [0014](0014-agent-runtime-and-provider-data-authorization.md) | Agent runtime, provider decision protocol and provider-data authorization | Accepted |
| [0015](0015-workspace-home-and-navigation.md) | Workspace home, switching and navigation | Accepted |
| [0016](0016-agent-run-telemetry-and-consent.md) | Request-owned transcripts, run telemetry and consent presentation | Accepted |
| [0017](0017-bounded-edit-proposals-and-owner-approval.md) | Bounded edit proposals, exact diff review and owner-approved application | Accepted |
| [0018](0018-process-runtime-for-trusted-verification.md) | Process runtime for trusted verification programs | Accepted (containment and isolation amended by 0022) |
| [0019](0019-atlas-source-graph-and-project-memory-foundation.md) | Atlas source graph and project-memory foundation | Accepted |
| [0020](0020-verified-coding-loop-integration.md) | Verified coding loop: binding verification to a proposal | Accepted (implemented by PR #31) |
| [0021](0021-distribution-channels-and-native-packaging.md) | Distribution channels and native packaging | Proposed (release identity refined by 0031) |
| [0022](0022-execution-containment-and-permissions.md) | Execution containment, permissions and platform guarantees | Accepted |
| [0023](0023-bounded-repair-and-final-write-approval.md) | Bounded repair, final write approval and live read identity | Accepted |
| [0024](0024-accounted-budgets-and-approval-interface.md) | Accounted repair budgets, honest failure classes and one approval interface | Accepted |
| [0025](0025-safe-composition-and-recovery-checkpoints.md) | Safe composition, honest outcomes and recovery checkpoints | Accepted |
| [0026](0026-atlas-in-the-agent-runtime.md) | Atlas in the agent runtime and the terminal | Accepted |
| [0027](0027-budget-aware-completion-and-truthful-clocks.md) | Budget-aware completion, evidence reuse and truthful clocks | Accepted |
| [0028](0028-sensitive-data-policy.md) | One sensitive-data policy for outgoing and persisted text | Accepted |
| [0029](0029-session-storage-lifecycle-and-cli-truthfulness.md) | Session storage lifecycle, record replay and truthful CLI arguments | Accepted |
| [0030](0030-incremental-rendering-and-background-operations.md) | Incremental transcript rendering and background terminal operations | Accepted |
| [0031](0031-preview-distribution-version-msrv-and-manifests.md) | Preview distribution: one version, a truthful MSRV and manifest-bound artifacts | Proposed |
