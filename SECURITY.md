# Security policy

## Supported versions

Recall has two published previews (`v0.1.0-alpha.1`, `v0.2.0-alpha.1`) and no
stable release yet. Security fixes are applied to `main` and to the latest
preview. A packaged preview (`0.3.0-beta.1`) is prepared but not published;
this table changes only when it actually is.

| Version | Supported |
|---|---|
| `main` (pre-release) | Yes, best effort |
| `v0.2.0-alpha.1` | Yes, until a newer preview supersedes it |
| `v0.1.0-alpha.1` | Superseded |

## Reporting a vulnerability

Please do **not** open a public issue for a security problem.

1. **Preferred:** use GitHub's private vulnerability reporting on this
   repository: [Report a vulnerability](https://github.com/Khubaib7-del/Recall/security/advisories/new).
2. **Fallback:** email `khubaibnazeer8@gmail.com` with the subject line
   `Recall security report`.

A useful report includes:

- the affected file, command or component and its version or commit;
- what an attacker could do and the conditions required;
- minimal steps or a proof of concept that does not contain real secrets;
- whether the issue involves credentials, untrusted input, worker isolation,
  provider data handling or the permission model.

We will confirm receipt, investigate and coordinate a fix and disclosure
window with you. No response-time SLA is promised yet; we would rather be
honest than publish a number we cannot meet.

## Scope

The engine's threat model treats repository content, documents, tool output
and model responses as untrusted data. In scope: permission bypasses,
credential exposure, sandbox or worker escapes, unsafe operation retries,
prompt-injection paths that grant capabilities, and data sent to the wrong
provider. Out of scope for now: vulnerabilities in third-party models or
providers themselves (report those to the provider), and issues that require
an already-compromised machine account.

### Project tools

The read-only project tools (`/files`, `/search-code`, `/read`, `recall
project`) access files only after explicit trust of the workspace for the
session, and broad locations (home directory, drive roots, system
directories) cannot be trusted. Access goes through a capability-scoped
directory handle, so paths that escape the workspace - including through
symlinks, junctions or Windows device paths - are refused. Credential stores,
environment files, private keys, Recall runtime data and internal research
material are excluded even when requested by name. This scoping is a
filesystem boundary, not a process sandbox: it does not execute code and makes
no containment claim for code execution, which remains a later milestone.

Workspace trust authorizes local inspection only. Four authorizations stay
separate and none implies another: local project inspection (`/project
trust`), provider content sharing (a per-run or per-session approval),
individual file modification (a per-patch decision in the edit review) and
process execution (a per-program approval of the engine's verification run).

### Verification of proposed changes

After the owner reviews a proposal, Recall may compile and test the selected
patches in a disposable copy of the project (ADR 0020). The model may only ask
for a registered capability by name; it never supplies a program, argument,
environment variable or working directory. The host builds the exact `cargo`
invocation, freezes the child environment before approval, and shows the
program, arguments, limits and isolation facts. Each stage is a separate
authorized execution, and only a result that passed every requested stage with
complete output, no error diagnostics, valid receipts and acceptable cleanup is
labeled verified. A failed, cancelled, timed-out, denied or incomplete
verification never authorizes a write.

The snapshot copies the current working tree (including uncommitted changes),
respects the same exclusion policy as the read tools, never follows links, and
is bounded in files, bytes and time. Its deterministic manifest is re-checked
before execution and before a result is attached; a changed input invalidates
the result. The checkout is byte-identical until the owner separately approves
the final application.

The owner makes two distinct decisions: which patches are verified, and -
after verification - whether the exact verified bytes may be written. The
final approval shows the complete diff, the actual stage results, bounded
diagnostics, the repair history and policy warnings, and is bound to the
proposal digests and the evidence; an answer bound to anything else is
refused. Before writing, the engine recomputes the live inputs (workspace,
patches, snapshot manifest, toolchain, plan and policy) and stops if anything
changed.

An actionable compiler or test failure may be returned to the model for a
bounded revision (ADR 0023, refined by ADR 0024). The repair budget is separate
from protocol retries and caps revisions, wall time, requests, tokens when
reported, diagnostic bytes, tool calls, program launches and edits. It is
repair-only: the original candidate is bounded by the run limits, every repair
bound is charged exactly once before the operation it bounds (a program launch
is reserved before dispatch), and a successful revision is charged like a
failed one. A refusal, an unavailable toolchain, unsupported isolation,
incomplete evidence, a timeout, a stale state or a cancellation never triggers
repair. Revisions may not widen the file scope, add dependencies or weaken
tests silently: the first two are refused, and reduced test evidence is shown
before the final approval. The model receives only sanitized,
workspace-relative structured findings.

An invalid host invocation - cargo or the lint driver rejecting the exact
command line Recall built - is classified as infrastructure, blocks the write
and is never offered to the model as a source problem to repair. Cargo's own
options always precede the `--` separator.

Reviewing a diff is not agent work: every owner prompt has its own bounded
allowance, the measured wait is added back to the run deadline, and an explicit
rejection is preserved in the task outcome even if a later model turn times
out. Approvals use one interface of labelled actions; Enter never implies a
rejection, Escape is the explicit decline, and a new approval starts unarmed so
a pasted key stream cannot decide it.

Read observations give the model the complete whole-file SHA-256 (or state that
the digest is partial). An edit may name an earlier whole-file observation
instead of a digest; the engine resolves it, rejects unknown, partial,
cross-workspace or stale references and re-reads the file before staging.

Compiler and test output is untrusted data: terminal control sequences are
removed, paths outside the snapshot are withheld, findings are bounded, and
nothing is echoed raw. Project build scripts, procedural macros and tests are
executable code - a compiler run is not a sandbox - so verify only projects
you trust unless the host enforces the isolation you require.

Report any way to make an unverified result appear verified, to change the
approved program or snapshot after approval, to write without the final
approval or with an approval for different bytes, to run project code outside
the disposable copy, or to apply a patch whose verification no longer matches
it.

### Process execution and containment

The engine can run a host-selected program - never a model-selected one - in a
disposable directory (ADR 0018, ADR 0022). Before anything starts, the request
is checked against a typed execution approval that binds the workspace,
snapshot, executable, arguments, working directory, environment policy,
limits, isolation policy and operation; missing, stale, revoked or mismatched
approvals are refused. On Windows the child is created suspended and only
resumed after it is verified inside a Job Object; on Unix it is spawned as its
own process group. The whole tree is terminated on cancellation, on deadline
and after a normal exit. The approval also binds standard input (presence,
length and digest) and the effective child environment by digest, so neither
can change between approval and execution.

Isolation is enforced only where the host can: Linux uses Landlock and a
network namespace, macOS uses `sandbox-exec` write confinement and network
denial, and Windows currently refuses a policy that requires filesystem or
network isolation instead of running unisolated. Agent-generated code is
confined by default. Where confinement is unavailable the run is refused, and
the owner may make one separate, informed decision to run unconfined for that
run; that decision is never project trust, never an edit or stage approval and
never a retry after a failed confined run. What a host cannot enforce is
reported in the receipt. Report any way to escape the containment (a surviving
descendant), to run without an approval, to reuse an approval for a different
command, workspace or snapshot, or to make an unenforced policy run anyway.

Report any way to read outside the trusted workspace, to reach an excluded
file, or to make a tool result enter the model context or conversation
history.

### Agent runs and provider content

A trusted project is not consent to send its content to a model. Selected
project excerpts reach a provider only after an explicit approval (once or for
the session) that shows the workspace name, the local folder root (display only
- it is never transmitted), the provider and the receiving host. Approval
can be revoked at any time and a running agent stops before its next transfer.
Answers carry host-assigned evidence ids (`[E1]`); a valid citation means the
source was observed in this run, not that the model's interpretation is
correct. Activity lines and tool payloads are never persisted into
conversation history.

Exclusions and scope are defense in depth, not secret detection: a secret
written inside an ordinary allowed source file can still be returned by a read
the owner approved. Treat a workspace as data you are willing to share before
approving, and report any case where excluded content, credentials or content
from outside the workspace reaches an outgoing request.

### File edits

The agent can propose creating or replacing files, but it cannot write them.
An explicit no-write instruction from the owner is a host constraint, not a
hint: when the request says not to modify files (including a negated form such
as "do not modify any files"), a proposed edit is refused before it is staged,
even if the model proposes one. A scoped prohibition ("fix A but do not modify
B") is not read as a global one, and a request that both asks for a change and
forbids writing is clarified before anything runs.
A proposal is prepared read-only and staged in a disposable copy; the exact
diff is reviewed in the terminal and each patch is approved or rejected
individually. Long lines wrap so the complete proposed text can be inspected;
a patch whose preview is truncated is refused approval. Before writing an
approved patch, the engine re-checks the
workspace identity, the canonical path, the exclusion policy, symlink aliases,
overwrite rules and the base SHA-256 bound at review time, and it verifies the
written digest afterwards. A failure rolls back the patches already written by
the same proposal, and a rollback never overwrites a concurrent change. Edits
are limited to UTF-8 text files whose parent directory already exists. The
edit capability itself never executes anything; compiling and testing a
selected subset is a separate verification step with its own execution
approvals.

Report any way to write a file without an explicit approval, to write bytes
that differ from the approved digest, to reach an excluded path, to escape the
workspace, to bypass the overwrite rule, or to make rollback destroy someone
else's change.

### Workspace references and navigation

Recent projects keep only the workspace identity, display name, root and last-seen time in the local
history database - never credentials or authorization grants. Removing a
reference deletes nothing on disk. The folder picker browses the local
filesystem for the user; it grants no project trust or provider consent, and
its listings never enter model context. Switching workspaces resets local trust
and provider sharing, so content from one project cannot reach a run in
another.

### Atlas source graph

Atlas (`source_graph`) indexes a trusted workspace read-only for structural
questions. It walks through the same exclusion-filtered, ignore-aware walker as
the project tools and opens every file through the capability scope, so it
cannot see more than an authorized read can. It sends nothing to a provider by
itself, writes nothing to the inspected project and keeps its index in memory.
Skipped entries are counted with content-free reasons. Duplicate-code
candidates are evidence only: they never authorize, reject or change code.

The agent can call the bounded graph tools (`find_symbols`, `inspect_symbol`,
`find_reusable_implementations`) and the terminal offers `/atlas`; both read
through the same scope and require the same local trust. An Atlas answer sent
to a provider is project content like any other tool result: it needs the
separate provider-sharing approval, and it is classified (exact, resolved,
ambiguous, heuristic) rather than presented as compiler fact. The graph
session is keyed to one workspace identity and replaced, never reused, after a
workspace switch. Report any case where Atlas indexes excluded content,
escapes the workspace, answers a query from another workspace's index, or
includes file content in a diagnostic or statistic.

### Long-context demonstration

`recall longcontext` reads the project through the same scope and assembles a
bounded, explicitly accounted packet. Nothing is sent unless `--live` is
passed, and the live arm uses `SUBQ_API_KEY` from the environment only - it
never reads the owner's stored credential. The saved record contains measured
sizes, file names, the checks and the answer; it never contains the packet
itself. The command never claims the whole repository was sent unless the
included and indexed file counts agree.

### Release artifacts and installation channels

No package channel is published yet; the first packaged preview
(`0.3.0-beta.1`) is prepared for owner review. When it is published, the same
`recall` executable will be delivered through GitHub Releases (Windows
PowerShell installer), npm (launcher plus per-platform binary packages for
Windows x64, Linux x64 glibc and macOS ARM64/x64) and crates.io (source build,
Rust 1.90+). The PowerShell installer accepts HTTPS sources only, verifies
SHA-256 against the release's `SHA256SUMS`, and checks that the executable
reports exactly the requested version before changing the destination, the
previous installation or PATH. It records ownership in a manifest
(`recall-install.json`), never overwrites files it does not own, and an
uninstall removes only files whose bytes still match that manifest. npm
binaries arrive inside registry tarballs with no postinstall download. Each
archive is bound to its version, source commit, target and SHA-256 by a release
manifest. Binaries are currently unsigned, so Windows SmartScreen and macOS
Gatekeeper will warn about them; a matching checksum proves integrity, not
publisher identity. Report a checksum mismatch, a non-HTTPS download, an
artifact with unexpected files, a manifest that disagrees with its archive, a
launcher that runs a different executable than the one installed, or an
install or uninstall that touches a file it does not own.

## Handling secrets

Never include API keys, tokens or personal data in an issue, pull request,
commit or prompt. Recall reads provider credentials at runtime and never
stores them in the repository.

### Credential handling in Recall

- The SubQ key is read with a hidden prompt and stored through one small
  interface: the OS credential store (Windows Credential Manager, macOS
  Keychain, Linux keyring) or, where that is unavailable or locked, for the
  session only. There is no plaintext fallback.
- `SUBQ_API_KEY` remains supported for automation. It is inherited by child
  processes, so prefer the credential store for interactive use.
- A rejected key (401/403) is not reused. Rate limits and timeouts do not
  invalidate a saved key.
- Logout forgets local credentials; it does not revoke them on the provider.
- Keys never appear in logs, receipts, run records, error messages or
  session output. If you find one that does, report it as a vulnerability.

### Sensitive-data policy for conversation content

One engine-owned policy (`privacy`) checks text at every boundary that can
transmit or persist it: the blocking decision transport, the asynchronous
chat and agent transports (including provider-bound tool observations), the
plain REPL, the terminal composer, the session store and run records. A
credential-like value is refused before the request is dispatched or the row
is written; the warning and the stored error name only the category (API key,
private key, bearer token, credential value), never the value. `Debug`
output for request and conversation records is redacted, and checkpoints
already refuse secret-like payloads.

The detector recognizes well-known shapes (provider key prefixes, PEM
private-key blocks with an encoded body, bearer tokens, assigned credential
values) and deliberately accepts short examples, placeholders and ordinary
source text. It is pattern-based, not proof:

- a passphrase, an arbitrary opaque secret or a credential split across
  messages may not be recognized;
- a credential with an unusual shape can still be sent or saved;
- content that is already stored (for example an old conversation) is not
  retroactively removed.

Report a bypass you can reproduce with a realistic credential shape, or any
case where a refused value appears in a notice, log or record.

### Local history and deletion

Conversation history is stored per workspace identity in a local SQLite
database (WAL). Every session access is scoped to the owning workspace at
the storage boundary. Deleting a conversation removes its rows, overwrites
freed pages (`secure_delete`), checkpoints and truncates the write-ahead log
and vacuums the database. This reduces what remains on disk; it is not
forensic erasure: backups, filesystem snapshots, OS caches, SSD wear leveling
and copies you made yourself are outside Recall's control. Sessions saved in
session-only mode stay in memory and are never written without explicit
permission (`/history save`).
