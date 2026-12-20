# Agent safety guardrails (planned)

Status: design targets, not implemented. NVIDIA's [Open Computer Agent (NOCA)](https://research.nvidia.com/ai-security/five-controls-help-keep-computer-use-agents-within-scope) study of computer-use agents argues that models propose actions while deterministic harness code outside the model decides what runs. Compi already sits in that boundary for native chat: the daemon owns the workspace, launches each harness, renders `ChatState`, and forwards your answers on `ChatPermission` and `ChatQuestion`. Settings → Agents → Approvals chooses how strictly the harness asks before tools run; Compi does not auto-answer those prompts on your behalf ([agent fidelity notes](../research/t3-code/agent-fidelity.md)).

These three controls tighten that boundary for tool dispatch, terminal commands, and workspace side effects. They mirror NOCA's native task runtime (exact-call approvals, observation-bound execution, reconciliation with evidence-gated completion). They complement, and reuse ideas from, durable [workspace mutation receipts](Spec.md#durable-workspace-mutations) and non-durable lifecycle observations in `Spec.md`.

## 1. Exact-call, state-bound single-use approvals

**Problem.** A queued approval must mean one specific side effect. If the chat, repository, terminal, or permission row changes before you click **Approve**, the harness must not run a different command or edit than the one you saw.

**Target behavior.**

- When the harness surfaces `ChatPermission`, the daemon records an **approval ticket** bound to:
  - the canonical tool call (kind, arguments, and any host path the daemon will use);
  - the harness message and permission `id` shown in the transcript;
  - an **observation stamp**: a compact version or hash of everything the ticket assumes true (examples: chat session generation, workspace `expected_revision` for the pane folder, `CheckContentFile` version for each path the edit touches, terminal `(ServerId, ServerGeneration, SurfaceId, ProcessLifetimeId)` when the tool runs a command in a pane).
- One ticket, one use. **Allow once** (and equivalent per-agent options passed through unchanged) consumes the ticket and replies to the harness exactly once. A duplicate client submit with the same ticket id returns the prior outcome; it does not dispatch again.
- **Drift invalidates.** If any stamped field no longer matches live state before you answer, Compi clears or marks the permission stale, shows what changed, and requires the harness to re-ask after a fresh observation. Resuming a chat, switching branch, saving a file under edit, or replacing a terminal lifetime all qualify.
- **Allow always** (session or global) may widen scope only through an explicit, separately recorded policy record; it does not silently reuse a stale ticket.

**Compi terms.** Tickets live in daemon-owned chat state, not in the client. The client displays `ChatState.permission` and sends answers on the existing permission API; enforcement happens before the driver tells the harness it was allowed.

## 2. Observation-bound execution (optimistic concurrency)

**Problem.** Time between reading state and acting on it (time-of-check to time-of-use) lets a tool land on the wrong file version, branch, or terminal process.

**Target behavior.**

- Every dispatchable action carries the observation stamp from the ticket (§1) or from an explicit re-observe step.
- Immediately before execution, the daemon **preflights**: re-read each stamped input (file version, git HEAD, terminal lifetime, harness generation). If any value differs, reject execution with a structured drift result; do not call the harness or spawn work. The chat shows the refusal; the agent must observe again and propose a new call.
- Workspace mutations already compare `expected_revision` at execution time (`Spec.md`). Chat tool dispatch should follow the same rule for repository and file observations tied to the pane folder.
- Terminal tools target a specific `ProcessLifetimeId`. A preflight failure after respawn or pane restart is explicit, not a write into a new shell that happens to share a pane id in the UI.

**Compi terms.** Controllers are the daemon's chat drivers plus the existing process and content adapters (PTY write, `ReadContentRange`, Git reads). Clients never execute tools; they only subscribe to outcomes.

## 3. Reconciliation instead of replay, with evidence-gated completion

**Problem.** Crashes, daemon restarts, cancelled turns, and ambiguous harness replies leave tool outcomes unknown. Blind retries double-apply patches or commands. Model text that claims "done" is not proof work finished.

**Target behavior.**

- **Persist intent before dispatch.** When a tool call is approved and passes preflight, write a durable **action ledger** entry (chat id, turn or tool id, observation stamp, dispatch timestamp, harness correlation id) before the driver sends allow to the harness or before Compi itself runs a host command. The entry status is `in_flight` until resolved.
- **Reconcile, do not replay.** On timeout, disconnect, daemon restart, or `OutcomeUnknown`, mark the entry `uncertain`. Recovery:
  - prefer fresh observation (file on disk, command exit status in the pane transcript, git status);
  - if observation cannot settle the effect, surface a single user decision (retry once with a new ticket, or abandon with reason);
  - never automatically re-dispatch the same ledger row with a new mutation id or approval.
  This parallels workspace rule: never automatically retry uncertain work with a new ID or updated base revision (`Spec.md`).
- **Evidence-gated completion.** A turn or tool row may move to **completed** only when linked **evidence** exists in daemon-retained records, for example: harness tool output already stored in the transcript, a captured exit code and relevant stdout/stderr span for a host command, a `ChatDiff` or post-edit `CheckContentFile` match, or a successful workspace mutation receipt when the tool asked Compi to change layout or spawn a surface. Completion without evidence stays `uncertain` or `failed`, and the UI does not imply success.
- **Sub-agents and steering.** Child approvals inherit parent chat id and ledger namespacing so parent and child rows reconcile independently. Steered prompts that preempt a turn must cancel or reconcile in-flight ledger rows for that turn before the next dispatch.

**Compi terms.** Ledger storage belongs with other daemon chat persistence (session resume, transcript). Evidence references transcript offsets or content-store versions clients can open (**Open in diff**, terminal scrollback, Changes), not free-form model prose alone.

## Scope and limits

- These controls apply where Compi is the harness: native chat drivers and any future Compi-issued CLI dispatch. They do not replace each agent's own permission modes when Settings → Agents → Approvals is **Same as the agent**; they add deterministic checks around Compi's answers and host execution.
- They do not bound credential scope (NOCA's separation of authority) or sandbox network policy; those stay product and platform decisions.
- Computer-use beyond the terminal (Browser panes, desktop automation) would need the same stamp and preflight pattern on whatever observation the controller owns.

## Reference

- NVIDIA, "Five Controls That Help Keep Computer-Use Agents Within Scope" (Dec 18, 2026): [research blog](https://research.nvidia.com/ai-security/five-controls-help-keep-computer-use-agents-within-scope).
- Compi baseline: [Spec.md](Spec.md) (workspace revisions, mutation receipts, lifecycle observations).
- Current approval UX and agent mapping: [CONFIGURATION.md](../user/CONFIGURATION.md#chat), [USAGE.md](../user/USAGE.md).