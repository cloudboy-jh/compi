Zed at `f6b2faf8` (2026-12-04) keeps chrome hard and themes soft. Compi’s rubber is the reverse: islands stay, but selection, type, and a 12-token collapse let every skin restyle the product.

## LOOK

Zed’s geometry is square panes and a 4 px control radius. Radii in `crates/gpui_macros/src/styles.rs` (`corner_suffixes`): xs 2, **sm 4**, md 6, **lg 8**, xl 12, 2xl 16, 3xl 24, full 9999 (all at 16 px/rem). Buttons use `rounded_*_sm` (`button_like.rs:812`). Floating chrome (`elevation_2` in `styled_ext.rs`) is `rounded_lg` (8) + 1 px `border_variant` + shadow, not a fatter card. Client-side window corners are a separate 10 px (`theme.rs` `CLIENT_SIDE_DECORATION_ROUNDING`).

Panes are not islands. Workspace `gap_0`; dividers are a fill of `pane_group_border` (`pane_group.rs:1473`). Default active-pane border is **0 px** and inactive opacity **1.0** (`assets/settings/default.json`). When a border is set, it is an inset rule in `border_selected`, painted 1 px in from the seam. Tabs are square, 32 px tall (`DynamicSpacing::Base32`), content 31 px (`tab.rs`). Active tab: `text` + `tab_active_background` (One Dark: editor, L 18%). Inactive: `text_muted` + `tab_inactive_background` (app bg, L 15%) + 1 px bottom rule. Focus is background continuity, not a ring.

One Dark surfaces are a 3-step neutral ladder, chroma about 12%: background L 15%, elevated L 17%, editor L 18%, border L 12% (darker than the fill), text L 86%, muted L 46% (`fallback_themes.rs`). Accent is `text_accent` / `border_focused`, not a fill.

Compi, from the baseline screenshot and `gui/`: pane radius 8 and gutter 6 (`workspace.rs:646-649`); controls 4 (`controls.rs:78`); composer 10 / draft 14 (`composer.rs:18-20`); sidebar cards, project headers, and group headers all 8 (`sidebar.rs:2049`, `2184`, `2361`); footer buttons 32 px at radius 6 (`sidebar.rs:1787`). Selected card is a 9% foreground blend; keyboard highlight adds a 1 px accent border at 60% opacity; tab-pick is accent at 12% plus a solid accent border. The screenshot’s blue-ringed thread is that accent treatment. Settings cards use `rounded_lg` (8 px on this scale).

| | Zed | Compi |
|---|---|---|
| Control radius | 4 (`rounded_sm`) | 4 |
| Pane radius / gutter | 0 / 0 (1 px seam) | 8 / 6 |
| Floating chrome | 8 + 1 px border + shadow | composer 10/14; cards 8 |
| Window CSD | 10 | native title bar in the shot |
| Control height | 18 / **22** / 28 / 32 (`ButtonSize`) | row **20**, header **24**, footer **32** |
| UI type | 10 / 12 / **14** / 16 (`typography.rs`) | small **13**, body **14** (`gui.rs:100-101`) |
| Theme roles | 200+ tokens, 16 UI categories ([theme builder](https://zed.dev/blog/theme-builder)) | **12** (`theme_file.rs` `resolve`) |
| Active-pane mark | default border 0 | float focus border 1.5 (`workspace.rs:652`) |

## ACT

Spacing is density-aware, not a vibe scale. `DynamicSpacing` at default density: 0, 1, 2, 3, 4, 6, 8, 12, 16, 20, then 24/32/40/48. Compact/comfortable is n−4 / n / n+4 for the large steps; the small steps are explicit tuples (`spacing.rs`, `dynamic_spacing.rs`). `UiDensity` ratios 0.75 / 1 / 1.25 exist but are not the spacing API.

State tokens are separate ladders. Filled controls: `element_background` / `hover` / `active` / `selected` / `disabled`. Ghost (the default button, `ButtonStyle::Subtle`): transparent until `ghost_element_hover` / `active` / `selected`. List rows use the ghost set; keyboard focus is 1 px `border_focused`, dock side 2 px (`list_item.rs`). Indent step 12 px. Disclosure is a 14 px muted chevron, not a pill.

Icons: 10 / 12 / 14 / **16** / 48, plus 2 px padding a side at default density (`icon.rs`). Title bar: **32 px on Windows**, elsewhere `max(1.75 × rem, 34)` (`constants.rs`). Menus: min width **200 px** (`context_menu.rs:25`); items are dense list rows, 14 px text, 14 px icons. Tooltips: **500 ms** show, 500 ms hide if hoverable (`div.rs:51-52`); `elevation_2`, 14 px type, padding 4×8, max width 288 px (`max_w_72`), offset so they miss the cursor.

Hover and active are instant color swaps. The only shared motion helper is opt-in `animate_in`: **150 ms `ease_out_quint`**, 40 px travel, opacity 0.4→1 (`animation.rs`). It is not pane chrome. Editor hover popovers default to 300 ms (`default.json`); that is not the UI tooltip.

Compi already matches the tooltip delay (“half a second”, `controls.rs:1259`). It does not match focus: Kit `focus_ring` is on and `theme.ring` is `colors.accent` (`controls.rs:325-326`). Pane landing is 150 ms cubic ease-out (`motion.rs`, `1-(1-t)^3`) — the same duration as Zed’s opt-in slide, applied to layout.

## FEEL

Hundreds of themes stay adult because they recolor a fixed ladder. They do not author geometry.

- Missing status backgrounds become 25% of the foreground (`apply_status_color_defaults`). Opaque player selection is forced to alpha 0.25.
- Status is 14 roles × fg/bg/border (42). Players are 8×3, crisscrossed on the wheel, and are not chrome (`players.rs`, `status.rs`).
- Ghost vs filled, hover vs active vs selected vs disabled, icon vs text, tab vs editor vs panel are different fields. A loud syntax theme cannot paint the tab bar unless it sets those fields on purpose.
- Default chrome is low-chroma, square, hairline, accent-scarce. Elevation is a border plus a short shadow (elevated: offset 2 px, blur 3 px, 12% black, plus a 1 px contact shadow; modal adds blur 6 and 12). Surface and editor shadows are empty (`elevation.rs`).

Compi validates the Zed schema, then collapses it (`theme_file.rs:431-490`): `element.hover` and `ghost_element.hover` become one `surface_hover`; `text.accent`, `icon.accent`, and `border.focused` become one `accent`; `element.selected` is the only selection. Fashion themes therefore sticker every hover, every focus ring, and every picked card with the same hex. The screenshot reads as product UI wearing a skin: blue ring, soft gray composer slab, rounded thread cards, 6 px gutters.

## Take for Compi

Islands stay (8 px, 6 px gutter). The professional move is to stop the rest of the chrome from matching them.

1. **Take accent off selection and focus.** Zed’s selected row is `ghost_element_selected`, a neutral. Keyboard focus is `border_focused`. Active pane border defaults to 0. Compi’s highlight is a 60% accent stroke, tab-pick is accent fill plus accent border, and every Kit control rings in accent (`sidebar.rs` card, `controls.rs:325`). That blue ring in the screenshot is the toy. Derive a neutral selected fill; keep accent for text and one keyboard rule.

2. **Rebuild the ladder from the 12 tokens instead of using them raw.** Zed’s professionalism is the unused fields. From `background` / `surface` / `foreground`, derive hover, active, selected, disabled, muted border, and a 25% status wash. Do not let `surface_hover` or `accent` be the hover, the selected card, and the focus ring. `resolve()` already documents the collapse that causes the sticker look.

3. **One radius language besides the island.** Controls are already 4, matching Zed `rounded_sm`. Sidebar cards, headers, and the composer (10/14) add a second, softer family. Cap those at 8, or at 4 for rows. Zed floating chrome is 8 plus a 1 px `border_variant` and a 2–3 px shadow, not a filled slab. Give the composer that hairline and shadow; drop the extra 4–6 px of radius.

4. **Type steps of 2 px, not 1.** Zed is 10 / 12 / 14 / 16. Compi small is 13 against body 14, so meta never recedes. Use 12 for meta and timestamps, 14 for UI, 16 only for headlines (`HeadlineSize::Small` is 16). Weight: regular body, semibold only on section labels — Compi already does that on headers; the size step is what fails.

5. **Mark the active surface the way tabs do, not with a ring.** Active = full text + surface that continues the pane. Inactive = muted text + 1 px bottom rule. Square tab corners. Float focus at 1.5 px accent is louder than Zed’s default of no pane border.

6. **Leave motion where it is, and don’t add hover fades.** 150 ms cubic on pane landing matches Zed’s only motion duration and is layout-only, which is fine. Tooltips at 500 ms already match. Hover and press should stay instant color swaps. No extra easing on cards, menus, or the composer.

7. **Tighten the chunky controls.** Zed’s default button is 22 px; compact is 18; icons 14–16. Compi row controls at 20 are close. The 32 px footer buttons at radius 6 read as a mobile tab bar. Drop those to 24 px and radius 4 so the bottom of the sidebar matches the title-bar density (Zed Windows title bar is 32 px for the whole bar, not each button).