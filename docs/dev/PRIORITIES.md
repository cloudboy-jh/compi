# Work priorities

Maintainer-chosen build order after reading two 2026 posts against Compi's current state. Open bugs and release follow-through stay in [Next steps](NEXT_STEPS.md). Vault order remains in `feat and bugs.md`; this note records why these four themes move ahead of the Rex backlog for agent-era review.

## Sources

- [Zach Lloyd (Warp)](https://x.com/zachlloydtweets/status/2132158625691078896) — big problems developers will need to solve in 2027: agents proving work (screenshots, video, checks) for human review; long-horizon tasks with sign-off checkpoints; locked-down sandboxes; basic rules and checkpoints with room for agents.
- [Thomas Gauvin](https://x.com/thomasgauvin/status/2132467018280665542), on [Savannah Feder's Dream launch](https://x.com/SavannahFeder/status/2132331189365268659) — chat does not scale past roughly six threads; a ranked **decisions inbox** where background agents surface only when they need you, with Needs you / In progress / Closed.

## Order

1. **Finish the Review pane**, including screenshot capture. Build task cards (**Goal · Result · Checks**) per [Review view](REVIEW_PANE.md) and add an evidence slot so agents can attach a Browser-pane screenshot, a window screenshot, or a test log (for example a CLI verb like `compi review attach`). That needs Browser-pane capture and `compi screenshot` on macOS (today Windows-only; `pane capture` is text-only). Line comments on diffs, sent back to the writing thread via `compi chat send`, belong here too.

2. **Activity view, then a Needs-you inbox.** Start with the planned Activity view ([Next steps](NEXT_STEPS.md), "From Rex 1.0" item 5): filter tabs by needs you / working / done. Grow it into one list across workspaces, sorted blocked → failed → done, with approve or reply from each row. [Rex polish notes](../research/polish/rex.md) leaned toward "Activity is a filter… no inbox dashboard"; this is a deliberate step beyond that. [Tern polish notes](../research/polish/tern.md) ("Feedback is an inbox") supports it. Sign-off checkpoints on long-running threads should raise items here.

3. **PR pane** ([PR view](PR_PANE.md)). After the inbox has a home, build the work-order board: head-agent "human, review this" escalations need somewhere to land.

4. **Per-project rules** — slot in whenever bandwidth allows: per-project approval defaults and optional worktree-only agent runs. Keeps Compi out of orchestration ([README](../../README.md): "Compi does not choose your agent or orchestrate its work").

## Not a fit

Team sharing or Slack sync, agents auto-merging, formal verification, business-value metrics, self-improving agents, agents deciding what to build. Compi is a personal, local-first workspace; at most it supplies evidence and checks.