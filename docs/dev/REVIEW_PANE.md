# Review in the Decision Inbox

**Direction:** [Decision Inbox](DECISION_INBOX.md) is where you decide what needs attention. Review is the detail you open to inspect a result, whether or not anyone asked for sign-off. Build it there rather than finishing a separate Review destination first. See [Next steps](NEXT_STEPS.md#next) for order.

Status: step 1 shipped in 0.9.8 (2026-12-03; protocol 47, workspace format 12): the commit list per project with merge, tag and revert icons, chat and trailer credit, Mark reviewed, the **All projects** switch, palette and Ctrl+Shift+Alt+R (Cmd+Alt+R), the project heading's menu, `compi review` and `compi review list`, and Review in a new thread's Open here list. Still to build: terminal credit and **you**, task cards (Goal · Result · Checks), the project line's one diff across commits, reflog events (branch created or switched, rewritten history), and the range picker. The rest of this note is the design. Product order lives in the vault's `feat and bugs.md`.

## Problem

Agents commit to `main` often. Their work ends up spread across many commits, so reviewing it means either checking every diff before it is committed or reading commit after commit afterwards. Nothing shows, at a glance, what happened in each project since you last looked and which agent did it.

## What Review is

Opening a task shows **Goal · Result · Checks**, the author, screenshots or logs when attached, and one diff across the task's commits. A line comment goes back to the writing thread. For a PR, show the head thread and its children, using the same cards. **Changes** stays as it is.

Keep project history available even when **Needs you** is empty. A commit alone is not a request for review. Group history by project; fold a project with nothing new to one line.

- **Project line:** project icon and name, branch, commits not yet pushed (↑), commits since review, +/−, the marks of the agents that worked there, **Mark reviewed**.
- **Rows**, newest first:
  - **Uncommitted:** file count; opens in Changes.
  - **Commits:** icon, agent mark, message, short id, age, +/−. Click opens the commit's diff, as `compi diff COMMIT` does.
  - **Pushed:** a divider row ("pushed to origin"); rows above it are local only.
- **Project line click:** every commit since review plus uncommitted work as one diff.

### Row icons

A plain commit's icon says what it changed: the language icon (the ones Files and Changes already use) of the file type with the most changed lines. Hover lists the other types. No generic commit dot.

Git events keep their own icons: merge, branch created or switched (from the reflog), tag or release, revert (linked to the commit it undid), rewritten history (amend, rebase).

The agent mark sits beside the icon: the icon says what happened, the mark says who.

## Opening it

- Today: keep the [existing Review commands](../user/USAGE.md), project menu, shortcut, **Open here** and saved layouts working while Inbox is built.
- Once Inbox has project history, these entry points open that detail directly, preserving their project scope and **All projects**. `compi review list` remains a non-interactive commit query.
- From an Inbox item, open its task rather than the whole project. Back restores the same filter and position. **Mark reviewed** records what you inspected; it never approves a tool, signs off a plan or merges a PR.

## Which agent made a commit

Three sources, most certain first:

1. **Chat:** the native chat whose tool call ran `git commit`.
2. **Terminal:** Compi watches each project's history; when a commit appears, the terminal in that repository that had an agent running at that moment (`claude`, `codex`, …) gets the credit. Two agents in one repository at once is rare; if it happens, a chat tool call or the trailer decides, else no mark.
3. **`Co-Authored-By` trailer:** for commits made outside Compi.

A commit from a Compi terminal with no agent running shows **you**. Anything else unmatched shows no mark; the view never guesses. Per-turn file snapshots are not needed for this list.

`compi review list` (JSON when piped or with `--json`) gives agents the same list with credit, so an agent in a terminal can ask what is unreviewed or summarize its own work. `compi review` opens the pane, like `compi monitor`.

## Diff view additions

- A diff can cover a range: several commits plus uncommitted work.
- Line comments: show the target thread and selected lines before sending. When the author is unknown, do not guess a recipient.

## References

- T3 Code: per-turn checkpoints as hidden refs; diff scopes (turn, thread, commit, branch, uncommitted); comments as composer chips. See `docs/research/t3-code/`.
- Delta (Zed): Changes comparisons (Last Turn, Last Commit, upstream); per-file Seen with progress; comments pending until the next message; review threads with a verdict.
- Codex app: review pane scopes including Last turn; **+** on a line to comment.
- Warp: Code Review panel (uncommitted, vs main); batched comments sent to any CLI agent.
- Factory: session diff with line comments; `/review` presets.
- Herdr: basic Changes panel only; strong all-agents status list.

### Visual references

- Warp, comments batched and sent to the agent: <https://docs.warp.dev/_astro/interactive-code-review-batch-comments.CDOsIJLb_Z1mgtz5.webp>; panel docs: <https://docs.warp.dev/code/code-review/>
- Cursor Agents Window, the agent's summary with its checks (✅/⚠️ per command) beside the file: <https://cursor.com/docs-static/images/agent/file-agents-window-final.png>; docs: <https://cursor.com/docs/agent/agents-window>
- Agent session dashboard, cards grouped by machine (repo, first prompt, branch, status, time): <https://blog.marcnuri.com/assets/dashboard-overview.CPrlzN7Y_1DimYf.png>; post: <https://blog.marcnuri.com/ai-coding-agent-dashboard>
- Murmur dashboard, turns folded to one line with an artifacts card (commits, PRs, files): <https://docs.murmur.dev/guides/dashboard>
- Delta, Changes comparisons, Seen progress and review verdicts: <https://delta.dev/docs/agents/review-and-sync>; comments: <https://delta.dev/docs/agents/comments>
- Codex app review pane: <https://developers.openai.com/codex/app/review>

## Decided

- No docs-only or tests-only badge: the language icon already shows it.
- Ranges: since review (default), or from a chosen commit or tag.

## Settled details

- Look: mock-ups beside this note (Compi's own icons; colours approximate): `review-view-mock.png` (first: commit rows with +/−), `review-view-mock-tasks.png` (tasks with Asked / Did, areas, flags, commits folded under), `review-view-mock-commits.png` (commits with Asked / Did underneath).
- Rows are **tasks** (chosen 2026-11-25, `review-view-mock-tasks.png`): one card per thread's work since review, with **Goal · Result · Checks** (wording from Warp's Goal / Validation and Cursor's Summary / Testing; chosen 2026-11-25), areas, flags and its commits folded under it. Your own commits show their commit body as the Result.
- Flags are general: new files, deleted files, dependencies, CI, tests added, version.
- Checks: the last run of each test, build or lint command in those turns, passed or failed.
- Goal: the agent's own restatement at the start of the turn ("I'll …"); falls back to your message cut to one line (chosen 2026-11-27).
- Clicks (chosen 2026-11-27): the card opens one diff of all its commits in the existing diff view; its title jumps to the thread (chat or terminal) at the turn that committed; a check opens that command's output; an area chip filters the diff to that folder; a commit row opens that commit alone; **Mark reviewed** on a card clears that card, on the project line the whole project.
- Working threads show as soon as their first commit lands, marked **Working**; Result fills in when the turn ends, and **Mark reviewed** stays off until the thread is Done (decided 2026-11-27).
- The "reviewed up to" point is kept per machine, in the daemon's state, like other workspace data. No cloud.
- The mock-ups describe card contents, not separate navigation. For evidence, include Browser and window capture (including macOS) and test logs. Show missing evidence as missing, not a passed check.
