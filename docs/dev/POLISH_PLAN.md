# Polish plan (design draft)

Status: planned, nothing built. Research from 2026-12-04: [docs/research/polish](../research/polish/README.md). Product order lives in the vault's `feat and bugs.md`.

## Problem

Compi feels rubbery: soft, loud and inconsistent next to Tern, Rex, Zed and OpenCode Desktop. The goal is for it to look, act and feel professional.

The islands stay. Tern and Rex both have them (Rex's default density is "Comfortable", with "Compact" as the tighter option). The number of themes is not the problem either: Tern ships 102, Rex 41, OpenCode about 46 families, Zed hundreds, and none of them looks like a toy.

What differs is that those apps keep one **fixed chrome system** and let a theme recolor only a controlled ladder of neutral steps. Compi lets every theme paint the chrome directly, and it has no single rule for radius, height, focus, hover or opacity.

## Findings

### Look

How Tern's islands differ from Compi's. Tern's values come from strings in `tern.exe` and are not measured on screen.

| | Tern | Compi |
|---|---|---|
| Island edge | Text color at 14% opacity; no theme can change it | Theme `border` mixed toward the background; the Outline focus mode paints it accent |
| Radius | Matched to the window: 16 outer − 8 inset = 8, never below 4 | `PANE_RADIUS` 8, tied to nothing (`gui/workspace.rs`) |
| Gutter | 4 px | `PANE_GUTTER` 6 px; it blends into the background, so the 8 px corners don't read |
| Shadow | 1×2 px at 6% at rest; deeper only while dragging | None |
| Focus | 1 px line on the top edge, grows in over 260 ms, only when there is a split | Accent pill plus outline, 800 ms linear flash |
| Corner radii | chip 6, control 8, card 12, panel 16 | 12+ values: 3, 4, 5, 6, 7, 8, 10, 14, `rounded_md`, `rounded_lg`, … |

**Themes.** Compi maps a Zed theme onto 12 app colors and stops; hover, selection and the focus color come straight from the theme file (`theme_file.rs`). Zed has 200+ roles. OpenCode builds 13 OKLCH steps from a few seed colors, caps gray saturation, and tests every bundled theme for WCAG contrast (its PR #66521 took 70 variants to zero contrast failures). What slips through in Compi today:

- Synthwave paints a `#495495` chrome border.
- Honeycomb's muted text is the same color as its body text.
- Matrix uses the terminal green `#62ff94` as body text.

**Inconsistency** (details and file references in [compi-audit.md](../research/polish/compi-audit.md)):

- Control heights: 14 values, 20 to 48.
- Font sizes: the 12/13/14 ramp plus 10, 11, 18, 20, 22 and 26. 13 against 14 is too close for metadata to recede.
- About 21 opacity values; the focus dim is hardcoded black (`focus.rs`).
- On one chat screen:
  - the selected thread card has a 60% accent outline;
  - the blue Send square is the loudest thing on screen;
  - folder, Windows and branch show in both the chat header and the composer footer;
  - "Working · 21s" doesn't match "0.0s ✓";
  - three gray cards with different radii are stacked in one pane;
  - the composer hint is clipped.

### Act

- **Rex:** closing can be undone for about a minute with the programs still running; rename happens in the palette; a connection failure dims the pane, names the reason and offers Retry; Find and copy mode follow the platform; Activity is a filter with four states.
- **OpenCode and T3:** reversible actions get an Undo toast (5 s, repeats merged); destructive ones get a confirm. Rename selects all, Enter commits, Esc cancels, an empty or unchanged name does nothing. Tooltips wait about 600 ms and show the shortcut.
- **Compi:** 19 overlay kinds; one text-entry dialog serves 10 purposes; empty, loading and error states have no shared pattern; six different ways of showing focus.

### Feel

- Motion is a setting with a hard off: Rex has Snappy, Natural and Off, and Reduce Motion forces Off.
- Pressing a control darkens it (OpenCode: 4% to 8% overlay). Shrinking on press, as T3 does at 0.97, reads as rubbery.
- Elevation is a hairline plus a short shadow, in at most three steps, never a glow.
- Hover is an instant color change; entrances take 150–220 ms, ease-out, no bounce.
- Compi is already close (150 ms landing, 500 ms tooltips), except the 800 ms focus flash, which ignores Reduce Motion.

## Plan

In leverage order. Steps 1, 2 and 4 are mostly constants and paint code and give the quickest visible change; do them together as one "chrome craft" pass. Step 3 is the structural fix for themes.

1. **Island craft like Tern's.**
   - Edge from the text color at about 14% instead of the theme's border.
   - 4 px gutter.
   - Radii matched to the window.
   - A short shadow at rest, a deeper one while dragging.
   - Replace the focus outline with a 1 px top-edge line, shown only when there is a split.
2. **Take accent off selection and focus.** Selected is a neutral fill. Accent is only for the keyboard focus line, the primary button, links and one status dot. This removes the sidebar's 60% accent stroke and the loud Send square.
3. **Generate the theme ladder.**
   - Compute surfaces, borders, hover, selected and the text tiers from each theme's background, text and accent.
   - Cap gray saturation and check contrast.
   - The terminal's ANSI colors stay exactly as the theme sets them, so loud themes stay loud in the terminal and calm in the chrome.
   - The file format stays Zed JSON, and import keeps working.
4. **Tokens.**
   - Radius: 4 for controls, 8 for cards and islands, full for dots and pills. Composer, draft, user bubble, sidebar cards, settings cards and dialogs all use 8.
   - Heights: 24 controls, 28 rows, 32 toolbars.
   - Type: 12 metadata, 14 UI, 16 headings.
   - Opacity: about 3 levels instead of 21; no hardcoded black.
5. **One location line, one status style, one empty/error pattern.**
   - Keep the location in one place, either the header or the composer footer, not both.
   - Match the running and finished status.
   - Use one muted empty/error style that says "Could not".
   - Fix the clipped composer hint.
6. **Fewer dialogs:** rename in place, undo close instead of confirming first, Undo toasts. This overlaps item 4 of "From Rex 1.0" in [Next steps](NEXT_STEPS.md).
7. **Motion policy:** focus flash about 200 ms with ease-out; a Snappy / Off setting that follows Reduce Motion.

## Open decisions

- **Type ramp:** this plan says 12/14/16, Zed's 2 px steps. The Compi audit suggested keeping 12/13/14 and only dropping the off-ramp sizes. Pick one before step 4.
- **Location line:** keep it in the header or in the composer footer.
- **The T3 borrows:** the sidebar's rounded thread cards and the model picker stay (decided 2026-11-18 and 2026-11-19). Check them against the 8 px card radius and the neutral selected fill, and keep T3's behaviour even where the look changes.

## Not taken

- Dropping the islands or making Compact the default.
- Cutting the theme catalog. Themes are fine once they can't touch the chrome directly.
- Glass or blur as a product identity. Transparency stays an advanced setting.
- Shrink-on-press, glows, or multi-stop shadows.
