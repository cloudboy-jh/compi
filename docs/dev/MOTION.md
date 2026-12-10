# Motion

Why Compi feels sticky next to T3 Code Desktop and Tern, measured on 2026-12-09, and what to change, in order. References: [T3 Code Desktop](../research/t3-code/motion.md), [Tern](../research/tern/motion.md).

## Method

- **Builds.** Installed Compi **0.9.9** (release), T3 Code Desktop **0.1.15**, Tern **0.9.41**. Not `cargo dev`: it builds the dev profile (`tools/compi-dev/src/cargo.rs:33`), so its frame times say nothing about the release.
- **Screen.** Primary display, 3840×2160 at 144 Hz, 150% scale. Each window was 2560×1600 physical px at the same place, focused (GPUI draws an unfocused window's animations at 30 fps).
- **Input.** Real mouse and keyboard events (`SendInput`), identical for each app: hovers, clicks, wheel notches, small trackpad-like deltas, typing, drags.
- **Capture.** Desktop Duplication at the display rate, lossless, one frame per desktop update. A 24 px marker in the window's corner flipped at each input, so input time and response share one clock. Per step: time to the first changed frame, how long the change kept moving, how many distinct frames it showed, the longest gap, and per-frame scroll distance.
- **Scope.** One run per app: diagnostics, not percentiles. Chat surfaces were compared with T3; terminal and workspace surfaces with Tern. Tools, step lists, videos and per-step frame strips: `%USERPROFILE%\Videos\compi-motion` (outside the repo).

## What was measured

**Compi is not slow to respond.** It answered every input in the same frame or the next one (0 to 20 ms). T3 took 0 to 125 ms. The stickiness is in what happens after the first frame.

### Chat: T3 Code Desktop vs Compi

| Interaction | T3 Code Desktop | Compi |
|---|---|---|
| One wheel notch | 22 frames over 146 ms, steps ≤ 18 px | **1 frame, one 232 px jump** |
| Six notches, 80 ms apart | 78 frames over 541 ms, steps ≤ 28 px | **6 frames**, one jump per notch |
| Flick, 10 notches 12 ms apart | 32 frames over 215 ms | 7 frames, jumps up to 466 px |
| Small trackpad-like deltas | 53 frames, steps ≤ 68 px | 38 frames, steps ≤ 60 px (fine) |
| Sidebar group expand / collapse | 51 and 19 frames, about 170 to 375 ms | 1 frame each |
| Model picker open / close | 20 frames over 132 ms / 160 ms | 1 frame each |
| Settings close | 24 frames over 201 ms | 1 frame |
| Send (Enter) | 38 frames over 264 ms, continuous | 11 frames over 285 ms with gaps up to 83 ms: the composer clears, then the transcript jumps to the new message |
| Streaming one answer | 31 updates/s, median gap 7 ms, moves ≤ 24 px | 12 updates/s, 90th-percentile gap 104 ms, 25 gaps over 50 ms, jumps up to 70 px |
| Hover, thread switch | snap | snap (same) |

### Workspace: Tern vs Compi

| Interaction | Tern | Compi |
|---|---|---|
| One wheel notch in a terminal | 23 frames over 173 ms, steps ≤ 40 px | **1 frame, 124 px** (whole rows) |
| Six notches, 80 ms apart | 63 to 85 frames | **6 frames** |
| Split right | 40 frames over 306 ms, the new pane slides in | Snaps; only the 1 px focus line animates |
| Close a pane | 40 frames over 313 ms | 4 frames, snaps |
| New tab, tab switch | 51 and 44 frames, about 300 to 420 ms | 5 and 2 frames |
| Palette open | 10 frames over 62 ms | 5 frames over 70 ms: the 150 ms fade is already half done on its first frame |
| Palette close | One Esc, 9 frames over 97 ms | **The first Esc did nothing** (2 of 2 runs); the second closed it |
| Settings open | 21 frames over 284 ms | 2 frames |
| Live window resize (600 ms drag) | 80 frames, about 135 fps, laid out every frame | **2 frames**: the content froze and was clipped until the drag ended |
| Split divider drag (500 ms) | not captured | 65 frames over 868 ms, about 74 fps, gaps up to 76 ms; terminal text reflowed about 300 ms after release |

## Why: the code

Four groups of causes. A: missing motion. B: frames too slow or too few. C: waiting on the daemon. D: content jumping.

1. **Wheel notches jump (A).** Windows' `WM_MOUSEWHEEL` becomes one `ScrollDelta::Lines` event with no smoothing (`vendor/gpui-pre-windows/src/events.rs:559-610`). The transcript's `ScrollableMask` applies each event straight to the offset (`gpui-base` `scrollable_mask.rs:457-501`); `div` scrollers in the sidebar and Settings do the same (GPUI `elements/div.rs`). The terminal scrolls in whole rows (`crates/compi-client/src/gui.rs:1612-1686`). Trackpad deltas already arrive per frame, so they are smooth.
2. **Almost nothing animates (A).** Only overlays (open and close), the focus line, the pane drag card and pane landing move, all with `motion::TRANSITION` = 150 ms (`gui/workspace/motion.rs:14`). Menus and popovers (Kit `Popover`, `gui/controls.rs:1500-1517`), sidebar folds (`sidebar.rs:1178-1189`), split, close, new tab, Settings, the Latest pill and streamed text all snap. Kit's stream fade exists but is never enabled (`gpui-base` `text/stream_fade.rs:34-41`).
3. **Streaming arrives in bursts (B, C, D).**
   - The chat watcher sleeps 50 ms whenever no event is waiting (`gui/workspace/monitor/watch.rs:18,236`).
   - The UI then batches events behind an 8.33 ms timer that Windows rounds to about 15.6 ms (`gui.rs:104-105`, `workspace.rs:1218-1238`).
   - Following the tail is an instant jump, not an eased scroll.
4. **Send waits for the daemon (C).** The composer clears only after the daemon accepts the prompt, and the user's message appears only when the watcher delivers it (`chat.rs:1376-1440`). T3 shows it at once and rolls back on failure.
5. **Every change redraws the whole window (B).** The window is one view with nothing cached (`gui.rs:2078-2081`; no `.cached(`), so a hover, wheel tick, token batch or animation frame rebuilds the sidebar, panes and transcript. This makes every future animation more expensive. Compi's own comment records the cost (`gui/controls.rs:1085-1087`).
6. **Live resize stalls (B).** Frames during a window drag come from a `WM_TIMER` in the modal size loop (`events.rs:294-330`), and the divider drag re-measures every message at each width (`gpui-base` `text/state.rs:219`). [INFERENCE] The window resize stall is in this path; confirm with `ZED_MEASUREMENTS=1` before changing it.
7. **Overlays lose half their fade (B).** A GPUI animation starts its clock at its first render (GPUI `elements/animation.rs:403,424-426`). The palette's first frame is slow, so it shows the second half of the 150 ms.

## Proposal, in order

Each item lists its check: the same take, re-run, reading the same numbers.

1. **Ease wheel scrolling** in the transcript, sidebar, Settings and terminals. Each notch moves its distance over 150 ms with ease-out cubic. A second notch retargets from where the scroll is, not from where it was headed. A pointer press or key stops it. Small (trackpad) deltas stay direct. With Motion Off or reduced motion, the scroll jumps as now. The terminal scrolls by pixels during the glide and settles on a row. *Check:* one notch shows ≥ 15 frames, no step over 40 px.
2. **Keep drawing during a window resize.** Find why the size-move loop draws only twice, then fix it. *Check:* ≥ 100 fps during the drag, content never clipped.
3. **Show sends at once.** Clear the composer and show the user's message on Enter, scroll to it smoothly, roll back with the error if the daemon refuses. *Check:* send is continuous, no gap over 20 ms.
4. **Smooth streaming.** Wake the watcher when an event arrives instead of polling every 50 ms. Ease the follow-tail scroll. Turn on the stream fade (about 300 ms, opacity only). *Check:* median gap between updates ≤ 17 ms, no jump over 30 px.
5. **Motion tokens instead of one 150 ms**, looked up from Settings → Appearance → Motion (`motion::tokens`): Smooth (default) or Subtle; Off and reduced motion snap everything. Subtle keeps the first timings below; Smooth is slower.
   - Overlays and popovers (menus, model picker, palette, tooltips): fade with a 2% scale, 120 ms in, 90 ms out (Smooth 180 / 140). GPUI cannot scale a subtree, so a popup instead moves its centre as that scale about its anchor corner would (up to 1% of its size toward the corner; `motion::grow_offset`).
   - Panels (Settings, dialogs, a Settings section switch, whose old page fades out under the new one): 180 ms in, 120 ms out (Smooth 240 / 180).
   - Layout (split, close, new tab, sidebar fold, a Settings disclosure's rows, Settings search results coming to match or ceasing to): 220 ms (Smooth 300), extending pane landing (`motion.rs`).
   - Hover and press tints of every interactive row, card, tab and button fade (100 ms Subtle, 150 ms Smooth; press 150 ms) through `controls::hover_fade` / `controls::hover_fill`, and what a hover reveals (a row's buttons, a pane's grip) fades with the hover; switches slide over the press time.
   - All ease-out quint or cubic; nothing bounces. Thread switches keep snapping, as in T3.
   - *Check:* each listed interaction shows ≥ 10 frames.
6. **Start an overlay's clock at its first presented frame**, so the palette shows its whole fade. *Check:* palette open ≥ 15 frames.
7. **One Esc closes the palette.** Likely cause, read from the code (not reproduced by hand): `handle_app_key` let Esc cancel stale drag state (a tab pressed without a drag kept `dragging_tab` set when its release took an early return) before the open overlay saw it. An open overlay now owns Esc, and every release ends a tab press.
8. **Cheaper drags.** During a split-divider drag, move the pane edges every frame and reflow text and terminals once, at the end or every 100 ms. *Check:* ≥ 120 fps during the drag.
9. **Cache the views that rarely change** (sidebar, other panes, settled transcript rows) before adding most of the motion above. Measure frame durations with `ZED_MEASUREMENTS=1` (stderr to a file) while scrolling and streaming, before and after.

Rules that stay: motion presents and never resizes a PTY for an effect; Motion Off and the Windows reduced-motion setting turn all of it off.

## Status

All nine items, plus steering and a visible queue, one status line, Inter and larger type, the terminal glide, the Motion setting (Smooth, Subtle, Off) and hover and press fades on every control, were built on 2026-12-09 ([Completed work](COMPLETED.md)). Measured in `cargo dev` at 144 Hz, first with everything unoptimized and then with dependencies optimized (`[profile.dev.package."*"] opt-level = 2`), which is close to a release build for the UI's own cost:

| Interaction | 0.9.9 release | Dev, unoptimized | Dev, optimized dependencies |
|---|---|---|---|
| Six wheel notches, chat | 6 frames, one 232 px jump each | 26 frames, steps ≤ 78 px | 84 frames at 144 fps, steps ≤ 24 px (T3: 78, ≤ 28 px) |
| Fast flick, 10 notches | 7 frames, jumps ≤ 466 px | 9 frames | 44 frames at 144 fps, steps ≤ 116 px |
| Six wheel notches, terminal | 6 frames, 124 px each | 24 frames, steps ≤ 68 px | not re-measured |
| Sidebar card hover | 1 frame | — | 17–19 frames at 144 fps |
| Show or hide the sidebar | 1 frame | — | 36 frames |
| Split right / close pane | 16 / 4 frames, snapping | 9 / 9 frames, gliding | not re-measured |
| Live resize, 600 ms drag | 2 frames, content clipped | 24 frames | 69 frames at about 90 fps, content follows |
| Palette close | first Esc ignored | one Esc | one Esc |

Frame cost with optimized dependencies over the same run (`ZED_MEASUREMENTS=1`): median 3.2 ms, 95th percentile 5.3 ms, longest 26.7 ms; the frames over 6.9 ms (one refresh at 144 Hz) fall in the window drag, where every message is laid out again at each width.

Open: [Next steps](NEXT_STEPS.md) → Motion on screen.
