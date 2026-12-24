# PR work in the Decision Inbox

Design only. Build after [Review detail](REVIEW_PANE.md) in the [Decision Inbox](DECISION_INBOX.md). See [Next steps](NEXT_STEPS.md#next) for order.

## Problem

One PR can involve several worktree threads. You need to see the plan, decide when to start, and inspect the combined result without following each thread separately.

## What it is

One Inbox item per PR. Open it for the proposed plan, child worktrees, checks and combined diff. The same item moves from **Needs you** (approve or revise the plan) to **Working**, back to **Needs you** for a blocker or requested sign-off, then **Done** when finished. Routine child progress stays inside it. An unrelated permission request must still be visible immediately.

The head agent coordinates the work. Compi displays its plan and routes your decisions; it does not pick agents or run a scheduler.

## The tree

**PR (intake) → head thread (its own worktree) → child worktree threads.**

- The **head thread** owns the intake. It decomposes the work, dispatches it, collects the results and lands them. It has its own worktree, the integration branch.
- **Children** branch off the head's worktree, one `compi/<id>` worktree per work item.
- **Promote is per worktree:** a child hands its branch to the head; it does not touch the intake branch directly.
- The head agent is the only writer of the PR branch. It merges children into its own worktree, resolves conflicts, runs the checks, and pushes.
- **Isolation:** every instance an agent touches has its own worktree. Nothing shared is edited directly.

## Dispatch

- The head agent proposes the child list; you adjust it.
- You can also hand the head agent items directly. Both.

## Rollup

- The head agent merges children one at a time, rebasing the rest.
- Only the head agent writes to GitHub. Starting the plan is not permission to merge. Show the final diff and checks for the exact head commit and require explicit merge approval; a changed head needs a new decision.

## Escalation

- The head agent resolves conflicts itself.
- It retries the same failure up to a budget (3, like a flaky-retry limit): a check that will not go green, a conflict that reappears after it was resolved.
- Only then does it ask you to resolve that failure, with the failed check, attempts and affected child. Permissions, questions and sign-off requests never wait for retries.

## Review

Use the same Review cards, grouped by head thread → children within this item. Open a child's evidence, diff or thread, then return to the PR. Project history remains available separately from the decision queue.

## Look

The earlier mock-ups illustrate the contents of an expanded Inbox item, not a separate pane. Rendered from `mocks/pr-view.html` by `mocks/render.sh`:

- `pr-view-mock-dispatch.png`, before work starts: the PR line waiting for you; the head's plan; its proposed children, numbered in landing order, each with areas, agent picker and dependencies, one **added by you**; **Hand the head an item…**; **Ask head to revise** and **Start 4 worktrees**.
- `pr-view-mock-running.png`, while it runs: the PR line with worktree count, +/− and GitHub checks; the head with its last GitHub write, a merge-back bar and its next step; child rows giving the compact report (status, one-line result, last check, +/−, age); one child that needs you after 3 failed tries, with **Open thread**, **Diff** and **Drop from PR**.

## References

Prior work, both different scopes:

- **Porter** (Jan–Mar 2026; Svelte, Cloudflare Workers + Durable Objects): the intake half. `@porter` on an issue or a dashboard dispatch → a task DO runs `queued → reading → running → committing → pr_opened` → a PR, reviewed inside Porter with full before/after file contents and Pierre diffs. Flat: one task, one PR.
- **glib-code** (Apr–Jul 2026; Electron, Bun, Vue): the promote half. A session runs in an isolated GitTrix workspace, agent writes never touch the real repo, and you promote only the files you accept from a readiness rail with conflicts on baseline drift. One session at a time; multi-agent was out of scope.

Current products:

- Delta (Zed / DeltaDB): the unit is a thread, not a PR; reviews and merges are child threads; worktrees are replicated and nest as a sidebar tree.
- Factory Missions: goal → features → milestones → workers + validators, driven from a Mission Control board; you approve the plan first.
- opencode: flat fan-out, one issue or PR → one worktree + session; the review panel is local-first with a scope selector.

## Decided

- Promote is per worktree.
- A head agent wrangles everything, from PR intake to Review.
- The head thread has its own worktree; every agent instance is isolated.
- Split: the head agent proposes, and you can hand it items.
- GitHub write: all — push, comment, merge.
- Retry budget for a repeated failure: 3.
- PR detail and Review share the Inbox; no separate PR pane.

## Open

- How the head thread is created from a PR, and the CLI verb.
- What a child reports back to the head (a compact status, not a full transcript).
