## LOOK

The baseline PNG (`compi-20261204-104059.png`, 1720×1392) is one dark Comfy island with three different gray cards stacked in it. Approximate original-pixel issues:

- Title pill “im kinda feeli…” (~x 70–230, y 6–30) cuts mid-word. Chip “pws… · 2 panes” (~x 250–400) repeats a count the sidebar thread also shows. Custom title buttons and the OS caption (~x 1400–1700) are two button languages.
- Sidebar search (~x 12–200, y 46–74) is a Kit filled field. The active thread (~x 14–260, y 168–228) is an 8 px card with a blue stroke and a blue “now” dot. The other thread (~y 430–480) is plain text plus a green dot. Project rows above are single-line; thread cards are two-line. Right edges do not line up.
- Chat header (34 px, hairline under it) repeats the prompt and `compi/197252`. The same folder, “Windows”, and branch sit again in the strip under the composer (~y 1330–1370). Sidebar footer (~x 8–260, y 1335–1375) is a third toolbar, 32 px cells, not aligned to that strip.
- User text (~x 320–1480, y 590–700) is a borderless gray blob. Tool chips above it are tighter. Composer (~y 1160–1310) is a larger gray card; the blue Send (~x 1625–1668) is a 24 px, 4 px-radius square on a 10 px card, the strongest color on screen. Hint clips at “after”. “105k / 200k · $0.38” sits on the row above Send, not on its baseline.
- “Working · 21s” (left, spinner) does not match “0.0s ✓” (right). Full-bleed rules, including the centered model-switch line (~y 550), fight the rounded islands. The 6 px gutter vanishes into the background, so the 8 px pane radius does not read. Rubber is the nested cards, not the pane.

**Radii.** Named: control 4 (`controls.rs:78`), pane 8 and float-compact 6 (`workspace.rs:649-651`), composer 10 / draft 14 (`composer.rs:18-20`), preview 8 (`settings_preview.rs:21`), word-diff 3 (`diff_view.rs:36`). Tokens: `rounded_sm` 32 sites / 16 files, `rounded_md` 30 / 14 files, `rounded_lg` 7 (settings cards `settings.rs:6943`, catalog, model picker), `rounded_full` 30 (dots and pills). Custom `rounded()` also uses 3, 4, 5, 6, 7, 8, 10, 14, `theme.radius`, and `size * 0.22`. Highlight ring is control+2 = 6 (`controls.rs:918`). Same screen: sidebar card 8 (`sidebar.rs:2361`), user bubble 6 (`rows.rs:1434`), composer 10 (`composer.rs:1390`), Send 4. `settings_preview.rs` alone draws 4, 5, 6, 7, 8, 10. Sidebar group headers use `px(8)` (`sidebar.rs:2049`); project headers use `ui_rems(8)` (`sidebar.rs:2184`).

**Type.** Ramp is 12 / 13 / 14 (`gui.rs:100-102`). Off-ramp: 10 and 11 in preview and catalog (`catalog.rs:1769`, `settings.rs:7005`), 18 empty and dialogs (`workspace.rs:6610`, `dialogs.rs:1035`), 20 browser and settings, 22 icon picker, 26 draft hero (`draft.rs:304`). Weights are Normal, Medium, and Semibold with no rule: sidebar names Semibold 13, chat header Medium 13 (`chat.rs:2507`), primary labels Medium (`controls.rs:653`).

**Spacing.** `gap_0p5`–`gap_4` and `px_1`–`px_6` plus raw `px(1|2|4|6|8|12|14|16)`. Named only `PANE_GUTTER` 6 and `TERMINAL_PADDING` 8. Sidebar group gap is 4 or 16; project gap is 4 or 14 (`sidebar.rs:2046`, `2181`).

**Color.** Thirteen theme roles (`theme.rs:217-230`). Outside them: focus dim is hardcoded black at 0.12 (`focus.rs:11`, `focus.rs:64`). Opacity steps in use include 0.04, 0.05, 0.06, 0.08, 0.09, 0.12, 0.14, 0.16, 0.18, 0.22, 0.3, 0.32, 0.38, 0.4, 0.5, 0.55, 0.6, 0.7, 0.75, 0.8, 0.94. Menu hover is `text.opacity(0.16)` (`menus.rs:1231`), not `surface_hover`. Scrim is 0.72 (`workspace.rs:516`). Borders are 1, 1.25, 1.5, and 2 px.

**Heights.** The control vocabulary claims 20 and 24 (`controls.rs:5-8`, `384-388`). Chrome also uses 22, 26, 28, 30, 32, 34, 36, 38, 44, 48. Chat header 34 (`chat.rs:63`), sidebar footer 32 and icon buttons 26 (`sidebar.rs:30`, `1784`), theme rows 38, file tabs 30, model rows 32.

**Icons.** Glyphs are XSmall, commented 12 px (`controls.rs:972`). Also 14 harness marks, 16 language and model, 18 model headers, 20 and 40 project marks, 24 browser, 36 empty brand, 48 thumbs, 64 browser-home mark. Status dots are 5, 6, 7, and 8 px.

## ACT

**Focus, six recipes.** Kit accent ring (`controls.rs:326-327`). Settings/dialog highlight is a 2 px accent ring, outset 2 px, radius 6 (`controls.rs:903-922`). Pane marker is a 28×3 pill plus an 800 ms `border_1` flash, linear fade, no easing (`focus.rs:7-10`, `35-50`). Unfocused dim is black, not a theme role. Composer focus recolors the card border (`composer.rs:1393`). Sidebar “highlighted” is accent at 0.6 opacity (`sidebar.rs:2358-2360`); that is the blue stroke in the PNG. Float focus is 1.5 px (`workspace.rs:653`). Tab pick is accent border plus accent fill at 0.18 (`workspace.rs:6055-6058`). Catalog selection is `border_2`.

**Hover / selected.** `surface_hover`, or `blend_rgb` at 0.04, 0.05, 0.06, 0.08, 0.09, 0.11, 0.12 (`sidebar.rs:2055`, `2348-2352`, `workspace.rs:6044`). Some rows only change text color (`changes.rs:3908`). Catalog and monitor hover the border. Selected sidebar fill is a 0.09 blend with no border; keyboard highlight adds the accent stroke. `command_button` skips `Control` and hand-rolls `rounded_sm` plus `surface_hover` (`workspace.rs:5845-5854`).

**Motion.** Landing 150 ms, cubic ease-out `1-(1-t)³` (`motion.rs:8`, `39`). Overlay open 180 ms `ease_out_quint`, close 120 ms linear (`dialogs.rs:8-9`). Pickup 120 ms `ease_out_quint` (`pane_drag.rs:35`). Focus flash 800 ms linear. Timers at 32, 100, 120, 150, 200, 250, 300, 400, 450, 500, 700, 800 ms. Reduced motion is honored for landing and overlay; the flash still holds for 800 ms (`focus.rs:47-50`).

**Modals vs inline.** `Overlay` has 19 variants (`workspace.rs:397`). Centered scrim: confirm, unsaved, discard, text, diagnostics, new-tab, add-project, plus session sheet (`sessions.rs:793`) and project-icon picker. Drop-downs, no dim: palette, workspaces, tabs, windows, tab groups, recover (`dialogs.rs:1076`). Text entry is one renderer and 10 purposes (`workspace.rs:365-375`), not 9. Inline edits: sidebar rename (`sidebar.rs:1787` area, Kit `Size::Small`) and queued-prompt edit in the composer. About 22 settings `Popup`s are separate menus (`workspace.rs:476`).

**Empty / loading / error.** No shared view. “No open tabs” is 18 px plus a 36 px mark (`workspace.rs:6610`). Elsewhere: “No changes”, “No matching folders”, “Loading…”, “Loading folders…”, “Loading image…”, “Stopped”, “Failed”, “Working ·”. Errors are red inline (`rows.rs` `render_error`, `composer.rs:1001`), a `global_error` string, or a confirm dialog.

## FEEL

Copy is precise when it explains a consequence (“Ends the processes in its panes”, “Remove anyway”) and soft when it markets: “Ask {} anything” (`composer.rs` hint), “Where to?” at 20 px (`browser_home.rs:531`), “Start a shell to get going.” (`workspace.rs:6614`). “Could not” and “Couldn't” both ship (`browser.rs:1286`, `settings.rs:5076`, `sign_in.rs:554`). “ · ” is the separator for tabs, hints, status, and tooltips, so hierarchy collapses into one punctuation. The composer hint is too long for the card, which is why the PNG clips it. Empty states swing from “No changes” to a paragraph. Selection reads as a focus ring. Send reads as a sticker. Three gray radii in one pane read as rubber, not craft.

## Take for Compi

1. **Three radii: 4, 8, full.** Drop 3, 5, 6, 7, 10, 14, and `rounded_md` / `rounded_lg` as a third card step. Composer and draft cards use 8; user bubble, queue rows, sidebar cards, settings cards, and dialogs match. Files: `controls.rs`, `workspace.rs`, `sidebar.rs`, `composer.rs`, `rows.rs`, `dialogs.rs`, `settings.rs`, `models.rs`, `draft.rs`, `sign_in.rs`, `settings_preview.rs`.
2. **Three heights: 24 controls, 28 list rows, 32 toolbars.** Retire 20, 22, 26, 30, 34, 36, 38, 44. Files: `controls.rs`, `chat.rs`, `sidebar.rs`, `catalog.rs`, `browser.rs`, `models.rs`, `sessions.rs`, `content.rs`, `composer.rs`.
3. **One focus: 1 px accent border, no outset ring, no 800 ms flash, no 0.6 sidebar stroke, no black dim.** Files: `controls.rs`, `focus.rs`, `sidebar.rs`, `composer.rs`, `workspace.rs`, `catalog.rs`.
4. **One hover and one selected.** Hover = `surface_hover`. Selected = that fill plus a 1 px `border`, not an accent outline. Files: `sidebar.rs`, `workspace.rs`, `menus.rs`, `rows.rs`, `catalog.rs`.
5. **Two elevations, no opacity ladder.** Surface, or surface plus `border`. Delete the blend ratios and `hsla` black. Files: `focus.rs`, `sidebar.rs`, `workspace.rs`, `composer.rs`, `menus.rs`, `models.rs`, `diff_view.rs`.
6. **Type: 12 meta, 13 UI, 14 body.** One dialog title at 16, not 18/20/22/26. Medium for names, Normal elsewhere. Files: `gui.rs`, `draft.rs`, `browser_home.rs`, `dialogs.rs`, `workspace.rs`, `settings.rs`, `project_icon_picker.rs`, `catalog.rs`.
7. **One location line.** Keep the header title. Drop the footer path / Windows / branch (`composer.rs:1548-1595`) or the header folder (`chat.rs:2543`), not both. Title bar should not repeat the prompt. Files: `composer.rs`, `chat.rs`, `workspace.rs`.
8. **Icons: 12 glyph, 16 mark, 6 dot.** Files: `controls.rs`, `sidebar.rs`, `composer.rs`, `program_status.rs`, `changes.rs`, `project_icon.rs`.
9. **One empty/error pattern.** 13 px muted, verb “Could not”, no 18 px empty hero. Files: `workspace.rs`, `catalog.rs`, `changes.rs`, `content.rs`, `composer.rs`, `rows.rs`, `browser.rs`, `settings.rs`.
10. **Motion: 150 ms `ease_out_quint` for overlay, landing, and pickup.** Cap or cut the focus flash. Files: `focus.rs`, `dialogs.rs`, `motion.rs`, `pane_drag.rs`.