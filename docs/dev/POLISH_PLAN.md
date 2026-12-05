# Polish plan

Status: pass 1 (chrome craft) built 2026-12-04 on `main`, not released; checked in `cargo dev` on Windows (Warm Carbon, Synthwave '84, Honeycomb, Matrix, Compi Neutral Light; Comfy and Compact; Interface size 18). Research from 2026-12-04: [docs/research/polish](../research/polish/README.md). Product order lives in the vault's `feat and bugs.md`.

## Problem

Compi feels rubbery: soft, loud and inconsistent next to Tern, Rex, Zed and OpenCode Desktop. The goal is for it to look, act and feel professional.

The common cause: **Compi has no single design system for its chrome.** Every screen picks its own look.

- Themes paint the chrome directly, so the theme you pick decides how Compi looks, not just its colors.
- Each file sets its own corner radius, height, hover strength and highlight style, so nothing matches across screens.
- Accent marks selected items, focus and the main button, so it is everywhere and stops meaning anything.

Tern, Rex and Zed keep one fixed chrome system (a few sizes, a few color strengths, one focus style) and let a theme recolor it only within limits. The islands stay: Tern and Rex have them too.

## Root causes

1. **Theme import copies a theme's colors straight into the chrome** (`theme_file.rs`). The border comes straight from the theme (Synthwave's `#495495`). Hover falls back to the surface color, so on those themes hover is invisible. Muted text falls back to body text (Honeycomb). Accent can fall back to `border.focused`. Nothing checks contrast or saturation (Matrix's terminal green as body text).
2. **No shared color strengths.** About 104 `blend_rgb`, `opacity` and `hsla` sites in `gui/` use about 28 values from 0.03 to 0.94. Menus hover with text at 16% instead of the theme's hover; the focus dim is hardcoded black.
3. **Accent on selection.** Selected sidebar cards get an accent border at 60% plus an accent fill; the composer turns accent on focus; Send is a filled accent square.
4. **No size scale.** Radii 3, 4, 5, 6, 8, 10 and 14 plus GPUI's named radii; heights 14 to 44; font sizes 10, 11, 18, 20, 22 and 26 beside the 12/13/14 ramp.
5. **Island constants work against each other.** A 6 px gutter in the background color hides the 8 px corners; no shadow; the edge is the theme border; focus is an 800 ms linear accent flash that holds for 800 ms under Reduce Motion; floats use a 1.5 px border.

Details and file references: [compi-audit.md](../research/polish/compi-audit.md).

## Pass 1: chrome craft

Client only; no daemon or protocol change.

1. **Tokens** (`gui/tokens.rs`): radius 4 controls and menus, 8 cards and islands, full for dots and pills; heights 20 inline controls (inside rows), 24 controls, 26 menu rows (GPUI Kit's popup row), 28 rows, 32 toolbars; type 12 meta, 13 UI, 14 body, 16 dialog titles, 20 Monitor figures; weight regular, medium for names and titles, no semibold; icons 12 glyph, 16 mark, 6 dot; one disabled opacity; 1 px borders.
2. **Chrome roles** (`ThemeColors`): `surface_hover`, `selected`, `pressed` and the edge (`border`) are the text over the surface at 6, 10, 14 and 14 %. Every chrome blend and opacity site in `gui/` uses them; scrim and dim use the theme background, never black. Shared color math lives in `color_math.rs`.
3. **Theme import fix** (`theme_file.rs::derive_chrome`): the theme's hover and border are not read; text is desaturated and made readable (4.5:1), muted text kept only when readable (3:1) and fainter than text, the accent strengthened to 3:1. Terminal colors stay exactly as the theme sets them; the Zed JSON format and Import keep working. A test holds every bundled theme to these floors; all 58 pass, so none is cut.
4. **Islands like Tern's:** a 4 px gutter, the text-color edge, 8 px corners, a short shadow at rest and a deeper one while dragging, 1 px float borders, and dividers inset to the island's padding.
5. **Accent only for focus:** selected is the neutral `selected` fill. Focus is a 1 px accent line on the island's top edge, only with a split, growing in over 150 ms; the Focus indicator setting keeps its choices. Keyboard focus is a 1 px accent border with no outset ring. Send is neutral until the composer has text. Pressing darkens; nothing shrinks.
6. **No repeats:** folder and branch only in the chat header; the composer footer holds model, tokens and cost. Running and finished share one status format. One empty/error style (13 px muted, optional action, "Could not"). The composer hint fits.
7. **Motion:** one 150 ms ease-out curve for landing, overlays and pickup; a Snappy / Off setting that turns Off while the system asks for reduced motion.

Checks: `cargo fmt`, clippy and the `compi-client` tests, including the theme contrast test; then `cargo dev` screenshots of the chat, sidebar, Settings, a split and a float in One Dark, Synthwave, Honeycomb, Matrix and a light theme, at Interface size 14 and 18, in Comfy and Compact.

## Later

- **Fewer dialogs** (rename in place, undo close with programs running, Undo toasts, tooltips with shortcuts) moved to item 4 of From Rex 1.0 in [Next steps](NEXT_STEPS.md). Undo close needs daemon work.
- A stricter OKLCH ladder (saturation caps, perceptual steps) can replace the role computation without touching call sites.

## Not taken

- Dropping the islands or making Compact the default.
- Glass or blur as a product identity. Transparency stays an advanced setting.
- Shrink-on-press, glows, or multi-stop shadows.
