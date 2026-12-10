# Appearance and configuration

Settings includes 58 bundled themes, including **Compi Neutral**, a restrained baseline for clear, blurred, or solid backgrounds. **Theme** selects application and terminal colors together. **Advanced → Terminal colors** defaults to **Follow theme** and allows an optional palette override; Appearance reports an active override. Existing Dark Glass selections, first-run defaults, and legacy split palettes are preserved.

**Transparent background** enables the opacity slider and **Blur background** toggle. Turning transparency off makes the window solid without forgetting opacity or blur preferences. Increase opacity on light or busy desktops, or turn transparency off for predictable contrast; very low opacity cannot guarantee readability against arbitrary wallpaper. Unsupported or reduced-transparency systems fall back to solid backgrounds automatically.

**Settings → Appearance** opens on the theme list. **System · Light · Dark** at the right of its **Theme** heading picks the appearance mode (icons only in a narrow pane): **Light** and **Dark** show each theme family's light or dark variant, and **System** follows the operating system's light or dark setting, switching as it changes. A family with one variant on each side (GitHub, Solarized, Tokyo Night) is one row named for the family, drawn in the variant for the side shown; a family with more variants on a side (Catppuccin, Rosé Pine, Compi, OMP Originals) lists each variant as its own row; a theme whose family has only one side (Dracula, Nord) is always its own row. **◐** at the right of a row marks a family with both a light and a dark side. Click a row (or move with the arrow keys) to preview it on your panes; **Apply** (or Enter) keeps it and **Cancel** (or Esc, or leaving Settings) restores the previous one. The list has search, **All**/**Favorites** filters and a favorite star on each row; **Yours** holds the applied theme (with a **Current** chip, even during search or preview) and your favorites, then the rest follow in two groups, the side shown first (**Dark** in Dark mode, **Light** in Light mode) and the other side after it, each with its ◐ families first and then by name. Changing the mode switches to the family's variant you last used on that side, else its first one; a theme with nothing on that side stays as it is. **Advanced → Terminal colors → Choose override ›** uses the same list, one row per theme, for terminal colors only. The list's **⋯ More** menu holds import, export, attribution and removal. **Import** loads a local Zed `.json` theme family without applying or publishing it; each variant becomes a list entry. **Export selected** writes standard Zed JSON with existing attribution, license notices, and unused fields preserved. **Remove local** removes only an unused imported variant and its favorite, keeping sibling variants and the external source file; themes referenced by defaults, open windows, or previews are protected.

Theme files use [Zed’s published JSON format](https://zed.dev/schema/themes/v0.2.0.json): a family has `name`, `author`, and `themes`; each variant has `name`, `appearance` (`dark` or `light`), and `style`. No Compi ID, custom wrapper, or special filename is required. Import an unmodified downloaded file, such as [Zed’s One Dark/One Light family](https://raw.githubusercontent.com/zed-industries/zed/main/assets/themes/one/one.json), or export a bundled theme as a starting point. RGB/RGBA hex colors and missing/null style values are supported; missing colors use consistent light/dark defaults. Unknown fields are retained for export, not executed. Files are bounded to 2 MiB and 256 variants; invalid families and conflicting variants are rejected without partial installation.

A theme colors Compi's chrome within limits. Compi takes the theme's background, surface, text and accent, and computes hover, selected and pressed fills and every edge from them; it ignores the theme's own hover and border colors. Text is kept readable (4.5:1) and only lightly tinted, muted text stays fainter than text and readable (3:1), and an accent too faint to see is strengthened. The terminal keeps the theme's colors exactly.

Import copies the family into `themes` under Compi’s data directory. Copying a `.json` file directly into that directory also installs it without applying it; on Windows the directory is `%LOCALAPPDATA%\Compi\themes`. Theme code, includes, assets, and network resources are never executed or fetched. Existing managed `.compi-theme.json` imports migrate once, preserving their saved IDs, selections, favorites, colors, and attribution; verified originals are retained under `.migrated`. Transparency, opacity, and blur remain separate preferences, including when a Zed theme specifies its own background appearance.

`compi theme install FILE.json` uses this same validator and library without opening a window or applying the family. Supported WSL shells resolve relative Linux paths against the invoking cwd and install into the Windows application's data directory; `--connect` is rejected because installation is local application state.

Compact rounded-rectangle tabs use a subtle active fill, transparent inactive tabs, and a faint hover fill. Hover reveals a close button in a reserved slot without moving the label. Tab geometry, keyboard cycling, overflow, reorder, and tear-off are shared across themes.

**Settings → General → Tab bar** chooses **Always** (the default), **On hover** (move the pointer to the top of the workspace to reveal it), or **Sidebar only** (no tab bar). Changes apply to every open window. Show the sidebar with Ctrl+Shift+B (Cmd+B on macOS).

```toml
[workspace]
tab_bar_visibility = "always" # always, on_hover, or sidebar_only
group_projects = true         # gather projects that name a group under its sidebar heading; true is the default
```

**Settings → Appearance → Project groups** gathers the projects that name a group under one foldable heading in the sidebar. A project joins a group by dragging its heading onto another project's, from its heading's menu (**Group ›**), or from **Settings → Projects → Group**. With **Project groups** off, the sidebar lists every project as before and the names are kept in the config for the next time it is on.

Five interface-font choices apply globally to Compi's chrome and controls. Four terminal-font choices apply independently to the fixed-width terminal grid.

Inter is the default interface font and the native system font the default terminal font. Interface selection uses a stable bundled ID (`system` for the native font), while terminal selection updates the existing `font.family` setting:

```toml
[appearance]
ui_font = "ibm-plex-sans"
density = "comfy" # comfy (rounded panes with gaps) or compact (edge to edge)
theme = "compi-neutral"
terminal_theme = "dark-glass" # remembered optional override
terminal_theme_override = false # Follow theme; true enables the override
favorites = ["catppuccin-mocha"] # theme IDs starred in the theme list
transparent_background = true
background_effect = "clear" # clear or blurred; legacy opaque still migrates
terminal_opacity = 0.7 # remembered background opacity, not text opacity
mode = "system" # system, light or dark; unset follows the theme's own side

[appearance.variants] # each family's variant last used per side, written by Compi
Catppuccin = { dark = "catppuccin-mocha", light = "catppuccin-latte" }

[font]
family = "JetBrains Mono"
size = 14 # 6 through 72
```

Terminal presets include the platform default, JetBrains Mono, IBM Plex Mono, and Atkinson Hyperlegible Mono. Custom installed families remain supported through `font.family`. Bundled font notices and SIL Open Font License 1.1 text are in [`crates/compi-client/fonts/ATTRIBUTION.txt`](../../crates/compi-client/fonts/ATTRIBUTION.txt).

**Settings → Appearance → Fonts → Terminal text size** sizes terminal text with −, + and **Reset**; with a terminal focused, Ctrl+= and Ctrl+- (Cmd on macOS) step it by one, and Ctrl/Cmd+0 resets it. The size is saved as `font.size` and every window follows it, including after editing the file by hand. Reset removes the key, returning to the default of 14.

**File text size** in the same group sizes file panes: the editor, diffs, the Markdown Read view, large text previews, and the Files and Changes lists. With one of them focused, Ctrl+=, Ctrl+- and Ctrl/Cmd+0 change this size instead of the terminal font. Until you set it, file panes follow the terminal font size. It is saved as `files.text_size` (8 through 32); Reset removes the key.

```toml
[files]
text_size = 15 # 8 through 32; unset follows font.size
```

**Settings → Appearance → Fonts → Interface size** and **Sidebar size** size the rest of the window with −, + and **Reset**, in every window. Sidebar size covers the sidebar's text, icons, cards and footer; its width stays where you drag it. Interface size covers Settings, the Files and diff tab strips and headers, dialogs, menus, the palette and notification cards. Pop-up lists follow the area they open from. Both are saved as `text_size` (11 through 20, default 15); Reset removes the key.

```toml
[sidebar]
text_size = 15 # 11 through 20

[interface]
text_size = 15 # 11 through 20
```

## Chat

**Settings → General** holds **New tabs** and **Default agent**, **Settings → Agents** each agent's card and how agents ask before running tools, and **Settings → Chat** how the conversation looks and behaves; the model, thinking level and mode are picked in each chat's model picker. A change made in Settings applies to every open window.

- **Settings → General → New tabs**: **Chat first** opens a new thread in the tab strip's + and Ctrl+T (Cmd+T); **Terminal first** opens a shell. Compi asks once, on first launch; right-click + for the other.
- **Settings → General → Default agent** picks the agent every new thread starts with (New chat, New thread, a new tab, `compi chat`): **OMP** (the default), **Claude Code**, **Codex**, **OpenCode** or **Pi**. Settings lists the agents installed where new chats open, in WSL or on Windows, and dims the others with **Not installed**. A split from a chat keeps that chat's agent, and `compi chat --agent omp|claude|codex|opencode|pi` overrides it for one chat.
- **Settings → Agents** shows a card for every agent: its mark and name, **Default** on the one new threads start with, and its program's version as `--version` reports it (**Installed 19.1.0**). On Windows the card names where it is installed, your WSL distribution (such as **Ubuntu**), **Windows** or both; an agent on both sides gets an **Ubuntu | Windows** switch that picks the one new chats use in every folder. Compi looks for the program a chat would run on each side, the Linux one in your default distribution. An agent installed nowhere says **Not installed** and the command that installs it, which **Copy command** copies. Compi looks again each time the page opens.
- **Settings → Agents → Approvals** chooses how the agent asks before it runs tools. **Same as the agent** (the default) uses the agent's own setting, the one it follows in a terminal (OMP's `tools.approvalMode`, which Compi reads when the chat starts and hands to OMP, whose chat mode would otherwise ignore it; Claude Code's permissions; Codex's `approval_policy` and `sandbox_mode`; OpenCode's `permission` rules). **Always ask** asks before anything but reading, **Allow edits** runs reads and edits and asks before commands, and **Allow everything** never asks. Each agent gets them in its own terms: OMP's `always-ask`, `write` and `yolo`; Claude Code's `default`, `acceptEdits` and `bypassPermissions`; Codex's approval policy and sandbox `untrusted` + `read-only`, `on-request` + `workspace-write` and `never` + `danger-full-access`; OpenCode's session permission rules, the last match winning: `ask` (`*` asks; reading, searching, its todo list and questions are allowed, `.env` files still ask), `allow-edits` (that, with edits and sub-agents allowed) and `allow-all` (`*` allowed). With **Same as the agent** an OpenCode session gets no rules of Compi's, and a resumed one loses those Compi gave it. Pi never asks before it runs a tool, so Approvals doesn't apply to it and its chats show no permissions. A change applies to new chats and to chats that start again (Restart in the ⋯ menu, or after the daemon restarts); a running chat keeps the mode it started with.
- **Settings → Agents → Sub-agents in the status line** (on) counts a chat's running sub-agents in the status line above the message box ("Working · 2m 10s · 2 sub-agents running"); click the line to list them. Off, the line leaves them out (`agents_bar = false`).
- **Settings → Appearance → Fonts → Chat text size** sizes agent chats with −, + and **Reset**. The messages and everything around them (header, tool cards, menus, the message box) grow together; the rest of the window keeps its size. With a chat focused, Ctrl+=, Ctrl+- and Ctrl+0 (Cmd on macOS) change the chat text size instead of the terminal font. Reset removes the key, returning to the default of 15.
- **Settings → Chat → Enter while the agent works**: **Steer** (the default) sends the message into the running turn and Ctrl+Enter (Cmd+Enter on macOS) queues it for after; **Queue** swaps the two.
- **Settings → Chat → Opening a chat**: **In place of the shell** (the default) shows the chat over the terminal it starts from; **Beside it** opens it in a new pane next to that terminal.
- **Settings → Chat → New threads in Git repos**: **Local** (the default) works in the repository's main checkout; **Worktree** creates a linked worktree under `~/.compi/worktrees` on the first send. A project's **New threads' checkout** overrides it, and a choice made in the draft overrides both.

The model picker remembers, per agent, the model and thinking level you last picked, which new sessions start on, your favorite models and your five latest picks, under `[chat.<program>]`: `[chat.omp]`, `[chat.claude]`, `[chat.codex]`, `[chat.opencode]` and `[chat.pi]`. Values are the agent's own names for its choices (Claude Code's and Codex's are bare, such as `opus` or `gpt-5.5`; OpenCode's and Pi's name their provider, such as `openai/gpt-5.5`; OpenCode's thinking levels are the model's variants, Pi's its levels from `off` to `max`); one it no longer lists is skipped. On Windows, `side` picks which of an agent's programs new chats use in every folder, `linux` (in WSL, the default) or `windows`, as the **Ubuntu | Windows** switch in **Settings → Agents** does; an agent with only one uses that one.

```toml
[chat]
agent = "omp" # omp (OMP), claude (Claude Code), codex (Codex), opencode (OpenCode) or pi (Pi)
text_size = 15 # 10 through 32
approval = "harness" # harness (Same as the agent), always_ask, write or yolo
enter_while_working = "steer" # steer or queue
open = "in_place" # in_place or beside
worktree = "local" # local or worktree
new_tab = "chat" # chat or terminal; unset, Compi asks on launch
agents_bar = true

[chat.omp]
model = "anthropic/claude-opus-5-5" # new sessions start on it; unset uses OMP's own
thinking = "high"
favorites = ["anthropic/claude-opus-5-5", "openai-codex/gpt-5.5"]
recent = ["anthropic/claude-opus-5-5"] # newest first, at most five
side = "linux" # Windows only: linux (WSL, the default) or windows

[chat.claude]
model = "opus" # unset uses Claude Code's own
favorites = ["opus", "sonnet"]

[chat.codex]
model = "gpt-5.5" # unset uses Codex's own (its config.toml's model)
thinking = "high" # Codex's reasoning effort

[chat.opencode]
model = "opencode/big-pickle" # unset uses OpenCode's own (its config's model, else the one last picked in it)
thinking = "high" # the model's variant; "default" is the model's own

[chat.pi]
model = "openai-codex/gpt-5.5" # unset uses Pi's own; a pick becomes Pi's default, as its /model does
thinking = "medium" # off, minimal, low, medium, high, xhigh or max, as the model takes them
```

### Shared OMP authentication on Windows and WSL

Compi runs the installed agent with that operating-system user's configuration. Its installed and development instances do not need separate OMP logins, but Windows and WSL have different home directories and, by default, different OMP credential stores. A login in one does not sign the other in.

Use OMP's native authentication broker rather than copying OAuth refresh tokens or sharing `agent.db` between operating systems. Choose the installation with the working accounts as the authority. For example, in Ubuntu:

```sh
omp auth-broker serve --bind=127.0.0.1:44937
```

Keep it running, preferably as a user service. OMP creates its broker token at `~/.omp/auth-broker.token`; keep it private to your OS user. Configure **both** OMP installations in their own `~/.omp/agent/config.yml`:

```yaml
auth:
  broker:
    url: http://127.0.0.1:44937
    token: "!cat ~/.omp/auth-broker.token"
```

That token command is for the WSL client. On Windows, read the same token through WSL, replacing the `token` line with the following and changing `Ubuntu` and `/home/you` to your distribution and Linux home:

```yaml
    token: "!wsl.exe -d Ubuntu --exec cat /home/you/.omp/auth-broker.token"
```

This example requires the broker and Windows-to-WSL localhost forwarding to be ready before OMP starts. An on-demand token helper must start the service and wait for its health endpoint **from the client's operating system** before returning the token; Linux readiness alone can precede Windows forwarding. Never put token values in project files, shell history or logs. Bind only to loopback; this grants local clients access to your provider accounts and is not a multi-user sharing setup.

Open or resume a chat after changing the configuration so a fresh OMP process reads it. Check `omp auth-broker status --json` and `omp usage --json` on each side, then make a model request; the unauthenticated health endpoint alone does not prove provider access. The broker owns refresh and shared login/logout changes; clients can keep OMP's encrypted access-token/API-key cache. Existing credentials missing from the broker require OMP's native migration; inspect `omp auth-broker migrate --from-local --include-oauth --dry-run --json` before importing anything.

This shares OMP provider authentication, not sessions, other agents' credential stores or deliberately isolated OMP profiles. Use **Threads** to reopen a Compi conversation in its original environment.

## Projects

A project is a saved folder in a particular environment. In a Git repository it is the repository root. **Settings → Projects** and the sidebar show the same saved projects, including projects with no open tabs. Use **Add project…** to open an existing folder or clone a Git URL. Existing project customizations are kept; folders only visited by a shell are not saved as projects. Choose a project row to edit its settings, or open **Project settings…** from its sidebar menu.

**Home** is always listed: your Starting folder (**Settings → Terminal → Starting folder**), else your home folder. Every tab outside a saved project sits under it. It has a name, icon, pin, and new-thread agent, model and checkout like any project, but it can't be archived or removed.

- **Name** is what tabs' tooltips, the sidebar's project headers and cards, the palette's project list and a new thread's draft call the project; typing it in the palette finds the project, as its folder does. Type it in the Name field: Enter saves (so does leaving the field), Escape puts back the saved name. **Reset** (or its folder's name, or nothing) goes back to the folder's.
- **Icon** shows the icon every place uses. **Change icon…** opens a dialog with five tabs: **Automatic** (the project's favicon or logo, else its first letter on a coloured tile), **Icons** (any Lucide icon, searched by name), **Emoji**, **Monogram** (one or two letters or numbers; icons and monograms take a colour of the terminal palette) and **Image file** (**Choose file…** takes a PNG, SVG or ICO, which Compi copies into its data folder, `project-icons/`). **Save icon** saves it; **Reset** goes back to Automatic.
- **Pin** puts the project first in the sidebar and the Settings list. **Home** starts pinned; unpin it like any other project.
- **Group** is the sidebar heading the project stands under: **Change group…** types its group's name (an existing name joins that group; a new one makes one), and **Reset** leaves its group. Its heading folds the whole group, and **Rename group…** under the heading renames it for every project in it.
- **New threads' agent** is the agent new threads in the project start with (New thread here, New thread, a new tab, New chat, `compi chat` without `--agent`): **Default** follows **Settings → General → Default agent**, or pick **OMP**, **Claude Code**, **Codex**, **OpenCode** or **Pi**. Changing it clears the model.
- **New threads' model** is a button with the model's mark and name; it opens the model picker chats use (providers on the left, a search, favourites and recent picks; Ctrl+D stars). No agent runs here, so it lists the models that agent listed last in any chat (Compi keeps them in its data folder, `listed-models.json`), plus your favourite and recent models of it; until a chat of that agent has listed them it says so ("Open a chat with OMP once to list its models"). **OMP's default** (and so on) goes back to what the agent starts on elsewhere. Picking a model while the agent is Default keeps the agent it belongs to as the project's.
- **New threads' checkout** is where new threads in a Git repository start: **Default** follows **Settings → Chat → New threads in Git repos**, or pick **Local** or **Worktree**.
- **Archive** hides the project from the sidebar and the main Settings list. Open tabs move under **Home**; threads, settings and files are kept. Use **Restore** under **Archived** to bring it back.
- **Remove from Compi…** forgets the project's settings and its place among recent projects and deletes its threads, after asking with how many ("Deletes 12 threads. Files on disk are untouched."). It is refused while a tab is open in the project, naming the tabs.

Projects are kept under `[projects]`, each under its key: `host:<folder>`, or `wsl:<distribution>:<folder>` for a project in WSL. `saved = true` keeps a project listed even with no custom settings, and `archived = true` is set by **Archive**. `order` is the project's place in the sidebar and the Settings list, saved when you drag a project's heading; projects without one come after the others of their group (pinned, then the rest), by key. `group` is the sidebar heading it stands under, together with the projects that name the same one; unset lists it ungrouped.

```toml
[projects."wsl:Ubuntu:/home/me/compi"]
name = "Compi"
icon = { kind = "lucide", name = "rocket", color = 4 } # color: terminal palette index, 0 through 15
pinned = true
order = 0 # set by dragging the project's heading in the sidebar
group = "Work" # the sidebar heading it stands under; unset lists it ungrouped
agent = "claude" # omp, claude, codex, opencode or pi; unset follows [chat] agent
model = "opus" # the agent's own name for the model; unset starts on the agent's default
worktree = "worktree" # local or worktree; unset follows [chat] worktree

[projects.'host:C:\Users\me\site']
saved = true
icon = { kind = "monogram", text = "S", color = 2 } # one or two letters or numbers
# icon = { kind = "emoji", emoji = "🚀" }
# icon = { kind = "file", path = "C:\\Users\\me\\AppData\\…\\project-icons\\….png" }
```

## Pane density

**Settings → Appearance → Pane density** chooses how terminal panes sit in every window, independent of themes, prompts and transparency:

- **Comfy** (default): each pane is a rounded island with an 8 px corner radius, separated from its neighbours and the window edge by 6 px gutters. The gutters use a slightly darker shade of the terminal background, or show the window material when the background is translucent. The header has no rule under it, and dragging a gutter resizes the split. The workspace sidebar is an island too; drag the gap beside it to resize it, or double-click the gap to restore its default width.
- **Compact**: panes touch, separated by one-pixel seams, and the sidebar sits flush against the window edge, for the most terminal space.

When more than one pane is visible, the focused pane is marked as set under **Focus indicator** below; terminal colours are unchanged. Floating panes keep their shadow and title strip and use the same corner radius. Switching density resizes terminals through the normal resize path, so running programs keep running and reflow once.

## Tab details

**Settings → Appearance → Tab details** writes independent global caption/hover preferences:

```toml
[metadata]
directory = true
process = false
git = false
dimensions = false
```

A manual tab label takes precedence over automatic names. Enabled fields follow the focused pane, with a first-layout-pane fallback; pane count and dirty/stale indicators remain separate from truncated text. The hover card lists every pane in layout order. Collection uses the shell's actual Unix/WSL/SSH environment, caches results for five seconds, and marks stale/unavailable data explicitly. Disabling every field stops GUI metadata queries; CLI inspection remains available on demand.

## Program status

**Settings → Notifications → Program status** chooses where Compi shows what programs report through OSC 7501. Each place can be turned off on its own; status is still followed, so turning one back on shows the current state at once.

```toml
[program_status]
tabs = true     # glyph on tab chips
panes = true    # dot on tiled panes, glyph and progress on floating title strips
sidebar = true  # dot on sidebar cards, state at the start of each status line in the terminal tab switcher
```

## Notifications

**Settings → Notifications** chooses when programs reporting through OSC 7501 notify you, where, and what each alert sounds like. Changes made in Settings apply to every open window; edits to the file apply when Compi next opens.

```toml
[notifications]
delivery = "automatic"  # "automatic" (in Compi while it is active, else from the system), "in_app", "os" or "both"
attention = true        # a program is blocked on you: a permission, a question or a sign-in
finished = false        # a program reports its work done
attention_sound = "off" # or "compi", "default", or a system sound
finished_sound = "off"  # same choices, set independently
focused_pane_after = 30 # seconds without a key press, click or scroll in Compi before the pane you're in notifies too; 0 never, at most 3600
```

In the **Needs attention** and **Finished** sound pickers, use **Play** beside a sound or press the Right Arrow key on its highlighted row to preview it. Click the sound name or press Enter to save it. **Off** silences that event without disabling its notification. An existing `sound` setting applies to both events unless an event has its own value.

**Import sound…** copies a WAV or MP3 of up to five seconds onto this device. An imported clip appears in both event pickers. Use the remove button beside it to delete Compi's copy; the original stays put. Any event using that clip switches to **Off**.

The bundled choices include **Urgent chime** (`attention_urgent`) for Needs attention and **Confirm**, **Soft chime**, and **Celebration** (`finished_confirm`, `finished_simple`, `finished_celebration`) for Finished. **Compi** keeps the original two rising notes for Needs attention and the lower, settling tone for Finished. See the [bundled sound credits](../../assets/sounds/NOTICE). Windows also offers `message`, `mail`, `reminder` and `text_message`; macOS offers `basso`, `blow`, `bottle`, `frog`, `funk`, `glass`, `hero`, `morse`, `ping`, `pop`, `purr`, `sosumi`, `submarine` and `tink`. A sound from the other platform plays the system default.

Bundled and imported cues stay silent if Windows cannot report Do Not Disturb (including Windows 10); use a system sound there. On macOS, **Automatic** lets Notification Center play the cue when Compi is in the background. **In-app only** stays silent in the background for custom cues rather than bypassing Focus.

## Closing tabs and panes

Closing a tab (its ×, **Close terminal tab**) or a pane (**Close pane**) ends its processes in one click. **Settings → General → Confirm before closing** asks first instead; Enter closes and Esc cancels. To keep a tab's processes running, hide it instead.

```toml
[workspace]
confirm_close = false
```

Removing a whole workspace and restarting the daemon always ask. The `compi` CLI keeps its own interactive confirmation.

## Focus indicator

**Settings → Appearance → Focus indicator** chooses how the focused pane stands out when more than one pane is visible:

- **Marker** (default): a thin accent line along the top edge of the focused pane, growing in as focus arrives.
- **Outline**: a permanent thin accent outline.
- **Dim others**: every other pane is veiled in the background color.
- **None**: only the cursor, which unfocused panes never draw.

```toml
[workspace]
focus_indicator = "marker" # marker, outline, dim, or none
```

Floating panes keep their **Keyboard** label with every option.

## Motion

**Settings → Appearance → Motion** chooses **Smooth** (default: unhurried ease-out fades and slides for controls, menus, dialogs, Settings, toasts and panes landing), **Subtle** (the same transitions, shorter) or **Off** (everything changes at once). The palette's Motion command steps through them. When the system asks for reduced motion (Windows Animation effects off, or macOS Reduce motion), motion is off whatever this says; that is read when Compi starts.

```toml
[workspace]
motion = "smooth" # smooth, subtle or off ("snappy", an earlier name, reads as subtle)
```

## Spinner

**Settings → Appearance → Spinner** chooses how running work shows in chats, tool calls and busy buttons: **Spokes** (default), **Arc**, **Grid** or **Braille**.

```toml
[workspace]
spinner = "spokes" # spokes, arc, grid, or braille
```

## Shell (Windows)

Compi picks the shell each new tab or split starts: WSL in a folder only Linux has, PowerShell anywhere else (PowerShell 7 when installed, else Windows PowerShell). **Settings → General → Shell** overrides it. Open tabs keep their shell. Configurations from before the choice existed stay on WSL. See [Usage](USAGE.md) for what each shell gets.

```toml
[shell]
windows = "automatic" # automatic, powershell, or wsl
working_directory = 'C:\Projects' # where a tab opened from no other pane starts; absent: your Windows home, /mnt/c/Users/<you> in WSL
other_shell_commands = true # Settings → Terminal → Commands from the other shell
```

## Dev servers

**Settings → Terminal → When a dev server starts** chooses what a terminal does once a local address it printed, such as `http://localhost:5173/`, answers: **Offer to open** (default) shows a card with the address at the pane's bottom right, **Open automatically** shows the page in place of the shell once for each start of the server, and **Do nothing** leaves the terminal as it is.

```toml
[workspace]
dev_server = "offer" # offer, open, or nothing
```

[Back to README](../../README.md)
