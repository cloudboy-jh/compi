Islands stay professional in Tern because the card is a machined inset, not a themed sticker. Geometry is fixed. Color only recolors a ladder.

## LOOK

Islands are a density, not a theme. Compact is “panes flush, hairline dividers.” Islands is “every pane a padded card with a gutter.” Materials (glass / clear / solid) and layouts (rail, float, tiles, studio) are separate. Source: `tern.exe` strings plus `style` in the [navigation script](https://docs.stencil.so/tern/scripts/navigation.html).

Measured from `tern.exe` CSS (not the marketing mock):

| Token | Value |
|---|---|
| `--tn-island-gap` | `4px × zoom` |
| `--tn-tile-gap` | `3px × zoom` |
| `--win-r` | `16px` |
| `--tn-card-r` | `max(4px, win-r − inset)` |
| Islands inset | `2 × 4px = 8px` → card radius **8px** |
| Tiles + islands inset | `3 + 8 = 11px` → card radius **5px** |
| Card edge | `0 0 0 1px` of `--l3` in dark (ink at 14%), plus `0 1px 2px rgb(0 0 0/6%)` |
| Lift (only while `.flying`) | `0.5px` edge, `0 1px 2px` at 6%, `0 6px 16px -4px` at 10% |
| PIP radius | `12px` (`11px` in one islands case), heavier modal shadow |

The 8px radius is concentric: outer 16 minus the 8px inset. Corners nest. They do not balloon. Floor is 4px, so a tight layout cannot go square or pill.

Hairlines are ink alphas, not theme borders: `--l1` 6%, `--l2` 9%, `--l3` 14%, `--l4` 22% (`tern.exe` `html.tn-themed`, same contract as [CSS variables](https://docs.stencil.so/tern/styles/variables.html)). A fashion theme cannot paint a saturated rubber outline around a pane.

Radius scale is fixed: chip 6, control 8, card 12, panel 16. UI face is Geist / SF Pro, 13px/18px on surfaces. Pane titles are weight 500. CWD is 12px, size readout 11px tabular. Terminal face is Ioskeley Mono. Caption tools are 28×28, radius 8, gap 2px. Bar height is `max(28px, 38–44px × zoom)` by layout.

Real `tern shot` frames (1600×900, [Bitdoze](https://www.bitdoze.com/tern-terminal/)): splits, workspace, agent, git, editor, board, sqlite, hosts, prefs. Gutters are a dark page showing through, about a few pixels. No drop shadow at rest. Focused split pane gets a 1px cyan line on the top edge only. Unfocused cards are the same fill, not dimmed blobs. Files island defaults to `256px − 4px`. Settings is a right sheet, not a modal. Theme tiles are small “Aa” + 8 dots (amethyst, anthracite, basalt, dark-*). Palette and “Add remote host” are one centered card with a 0.5px edge and a real shadow. That shadow is reserved for overlays (`--pop-shadow` / `--modal-shadow`), not panes.

Anthracite, the pick in `%APPDATA%\Tern\settings.json` (`theme_light`), is a dark coal theme in the embedded catalog: coal `#121419`, ember `#e8734a`, ash `#d4d8e4`, steel `#3d4555`. It does not change radii. Catalog in this build: 102 omp themes, alabaster through titanium. Default if unset is titanium dark / light light ([themes guide](https://docs.stencil.so/tern/guides/themes.html)). `stencil.so/og/tern.jpg` and the site hero are designed mocks, not product pixels. The Bitdoze cover is an illustration.

## ACT

Focus on a split pane with no header is a 1px `var(--grad)` line on `.tn-body::before`, full width, `z-index: 7`. It `scaleX`s in over 260ms with `--out` (`cubic-bezier(0.16, 1, 0.3, 1)`) and out the same way. Not a full accent frame. Single-pane windows do not draw it (editor, markdown, sqlite shots have no top line).

Resting splitters are transparent. Hover or drag paints a 1px accent at 55%, and the hover transition snaps to 0s. Drag lift swaps in `--lift-shadow` for 260ms. Tab hover color is 150ms `--ease` (`cubic-bezier(0.2, 0.7, 0.2, 1)`); press is 0s color and 100ms transform. `prefers-reduced-motion` zeros every duration.

Script settle times: 450ms for style, move, drag-complete; 900ms for tab orientation, including travel ([navigation](https://docs.stencil.so/tern/scripts/navigation.html)). Pane headers: never / when split / always. Cross-session click: switch or stay.

Keyboard is one palette with scopes All, Commands, Files, Branches, Commits, Sessions, Hosts (hosts shot). Footer always shows the chords (`↑↓` navigate, `↩` run, `esc` close). Theme chord is ⌃⌘T on macOS, Ctrl+Shift+M elsewhere. Change theme is hover-to-preview, click-to-keep, Esc restores ([navigation](https://docs.stencil.so/tern/scripts/navigation.html) `picker esc`).

Feedback is an inbox, not toast spam. “Needs attention” collects bell, finished build, agent waiting, and deep-links (inbox shot). Toasts are success / info / error with an optional second line (`cx:toast`). Plugin failures toast once per change, with the hook name and the error’s first line ([debugging](https://docs.stencil.so/tern/guides/debugging.html)). Toast dwell time was not in the CSS slices or docs. [UNVERIFIED]

Speed claim, site and Bitdoze: 151ms cold to a live prompt, 153ms to reopen six tabs. Site badge: “interactive in ~150ms.” Not remeasured here.

## FEEL

The terminal is the surface. Chrome is a 28px caption: session, one tab, plus, six tools. Blocks (git, sqlite, board, procs) use the same hairline tables and 1px focus rings, not a second visual language. Errors say the consequence (“A machine you can ssh into, which Tern sets up…”, “No Tern hosts on your tailnet”). Contrast is enforced, not hoped: terminal text ≥4.5:1, ANSI and accent ≥3:1, secondary UI text ≥4.5:1; dim colors are lifted in hue, not replaced ([themes](https://docs.stencil.so/tern/guides/themes.html)).

## Take for Compi

Compi Comfy today: gutter 6px, radius 8px flat, 1px border of theme `border` blended 60% toward the terminal background, focus Outline paints that whole border in accent (`workspace.rs:646-656`, `:3325-3330`, `:6669-6713`). Tern’s 8px matches the number and misses the craft.

1. **Stop theming the edge.** Island ring = ink at 14% (`--l3`), plus `0 1px 2px` black at 6%. Never `colors.border` or accent. This is why 58 themes made Compi rubbery and left Tern’s 102 themes sharp. Evidence: `--tn-card-edge` in `tern.exe`; Compi `seam_color` / `border_1`.
2. **Concentric 8, gutter 4.** Outer radius 16, inset `2 × 4px`, inner `max(4, 16−8) = 8`. Drop gutter 6→4. Tiles-tight can go to 5. Compi’s 8px on a non-matching outer reads as a sticker radius.
3. **Focus is a 1px top gradient, 260ms `scaleX`, `--out`.** Only when another pane exists. Resting gutter stays empty. Hover/drag draws a 1px accent at 55%, 0s on press. Kill the full accent outline.
4. **Shadow only while dragging or on overlays.** Resting card gets the 6% 1×2px. Lift is `0 6px 16px -4px` at 10%, not a SaaS stack. Popovers keep the layered 0.5px + 8px + 21px shadow.
5. **Themes recolor a ladder, not geometry.** Page behind, panel = terminal bg, hairlines from ink. Enforce 4.5:1 text / 3:1 accent the way Tern does, so anthracite-style coals stay legible without painting chrome.
6. **Caption and type.** 28px tools, 2px gaps, titles at 500, meta 11–12px tabular. Pane headers off unless split. Settings as a side sheet with live hover, chords in the footer. Motion budget: 150ms color, 260ms entrance, 0s on drag.