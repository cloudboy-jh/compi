# Voice mode requirements

**Status:** Requirements only — no implementation in this branch.

## Summary

Voice mode is a feature **inside Compi** (existing client, daemon, and CLI). On-device dictation via [Hex](https://anoma.ly/hex/) becomes another way to talk to Compi's **active agent**, without pasting into whichever application currently has keyboard focus.

**Dictation is the input base; the agent is the decision layer.** The user speaks; the transcript is delivered to the agent as a **voice command or intent** the agent interprets and acts on. The agent may run shell commands, open Compi views, and drive applications through the **Cua Driver** MCP server, using **background tools only**.

Default agent is **OMP** (oh-my-pi). Compi also supports **Claude Code**, **Codex**, **OpenCode**, and **Pi** as chat agents today; voice mode should work with whichever agent is active in the focused chat, subject to that agent's normal capabilities and approvals.

## Goals

1. **Intent, not focus hijacking.** A Hex-triggered dictation must **not** behave like typing into the focused text field in another app. The transcript goes to Compi's active agent session as voice input the agent treats as instructions to execute or plan against.
2. **Active agent targeting.** Voice commands reach the chat thread the user considers "active" (for example the chat pane they last focused in the active Compi window, with a clear fallback when several chats are open).
3. **Same agent surface as typing.** Voice-delivered prompts should participate in the same threading, steering, queueing, and approval flows as messages typed in the chat composer, without weakening safety or computer-use rules.
4. **Hex on Windows.** Jack uses Hex on Windows. Integration should prefer mechanisms Hex documents (CLI, hotkey behavior, `dictation stop --print` or equivalent that emits a transcript without pasting) over brittle clipboard or focus-based workarounds.
5. **No new products.** No separate voice binary, no Compi tray app, and no standalone voice service. Everything lives in the existing Compi client, daemon, and `compi` CLI.

## Non-goals (for this feature)

- Replacing Hex or bundling a speech model.
- A global system hotkey owned by Compi outside Hex's shortcut model (unless Hex or the OS can delegate to `compi` without stealing focus).
- Foreground computer use (real mouse, keyboard, or window focus) for voice-triggered actions.
- Voice-specific agent memory or credential stores beyond what chat already provides.

## Hard constraints

### Computer-use policy (unchanged)

Compi's existing computer-use policy **must remain intact**. Agents **must never** take the user's real mouse, keyboard, or window focus. All GUI automation goes **only** through Cua Driver's **background** tools. Voice mode must not loosen, bypass, or add exceptions to this policy. Any voice-intent prompting shown to the agent should **restate** this rule, not contradict it.

### Architecture

- **No new binary** and **no tray app.**
- Prefer protocol or CLI entry points that existing Compi components already use (`compi chat`, daemon messages, `--json`, and patterns described in `docs/dev/Spec.md` and agent integration docs).
- Where Hex cannot fully automate delivery (for example if only paste is available on some configuration), document setup clearly and choose the most robust approach that **does not steal focus**.

## User experience (requirements-level)

1. User focuses a chat with their chosen agent (OMP by default).
2. User triggers dictation through Hex (existing or dedicated shortcut).
3. When dictation ends, the transcript is sent to that agent as a voice command, **not** pasted into a non-Compi field.
4. The agent responds in the chat: commands, tool use, Cua Driver background actions, questions, or queued follow-ups as it would for a typed message with the same delivery semantics (steer vs queue while a turn runs — product decision during design).

## Hex integration (investigation inputs)

Design and implementation work should confirm, against current Hex docs and behavior on Windows:

- Dictation hotkey and **paste-last** behavior.
- Whether **`hex dictation stop --print`** (or macOS `--print` variants) reliably yields the processed transcript on **stdout** without pasting.
- Whether a **hold-to-talk** flow can end with print-to-stdout and pipe to `compi` without focus changes.
- Failure modes: no speech, timeout, Hex not running, multiple open Compi chats.

Requirements do **not** mandate a single integration shape; they require that the chosen approach avoids focus hijacking and is documented for users.

## Open questions

| # | Question |
|---|----------|
| 1 | **Active chat resolution:** When several chats are open, is "last focused chat in the active window" sufficient, or do we need a pinned "voice target" or explicit `--chat` on every send? |
| 2 | **Delivery while working:** Should voice default to **steer** (like Enter while working = steer), always **queue**, or follow the user's `enter_while_working` setting? |
| 3 | **Transcript wrapping:** Should the UI show voice messages differently from typed messages, or only the agent sees intent framing? |
| 4 | **Draft / unsent composer:** Must voice preserve or ignore text already in the composer? (Typed `chat send` does not replace unsent drafts; voice should likely match.) |
| 5 | **macOS / Linux:** Is Hex parity required at v1 or is Windows + Hex the first qualified platform? |
| 6 | **Permissions and approvals:** Do voice-delivered tool runs use the same approval UI and settings as typed prompts with no bypass? |
| 7 | **Offline / daemon:** What error should `compi voice` return when no daemon, no GUI target, or no resolvable chat? |

## Acceptance criteria (for a future implementation)

1. **End-to-end on Windows with Hex:** Documented shortcut or script (for example pipe from `hex dictation stop --print` to a `compi` subcommand) delivers a spoken phrase to the active agent; the phrase does **not** appear in a focused external text field.
2. **Agent acts in chat:** The transcript appears as a user turn (or equivalent) in the active chat and the agent can run at least one non-GUI action (for example a shell command) in response.
3. **Cua Driver background only:** Voice-triggered GUI automation uses Cua Driver background tools; no new code paths perform foreground input or focus stealing.
4. **Policy in prompts:** Voice intent handling includes an explicit restatement of the computer-use rule in what the agent sees (exact wording TBD in design).
5. **No new artifacts:** Shipped solution uses existing `compi` / daemon / client only; CI and protocol changes are allowed but there is no second executable or tray app.
6. **Documentation:** User-facing setup (Hex + Compi) and developer-facing notes in spec or `docs/dev` describe limitations and platform scope.
7. **Tests:** Where the repo already tests protocol, daemon chat, or CLI chat handoff, voice delivery has coverage for transcript acceptance, target resolution errors, and policy strings — scope TBD in design.

## References

- [Hex](https://anoma.ly/hex/) — on-device dictation; CLI and `dictation stop --print` documented in Hex's repository.
- Compi agents: OMP, Claude Code, Codex, OpenCode, Pi — see `docs/user/USAGE.md` and `docs/dev/Spec.md`.
- Cua Driver — background computer use; see existing chat system prompts and user docs for WSL/Windows policy.

## Branch note

The `voice-mode` branch that contains only this file is **requirements documentation**. Implementation belongs in a follow-up branch and PR after review.