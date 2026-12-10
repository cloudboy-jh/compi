# Motion in T3 Code Desktop

How T3 Code Desktop **0.1.15** (Windows, Electron) moves: read from the installed build's bundles and measured on screen against Compi 0.9.9 on 2026-12-09. Compi's side and the proposal: [Motion](../../dev/MOTION.md).

The renderer is not in `resources\app.asar` (main and preload only); it is in `resources\server.asar` under `apps/server/dist/client/`, minified, so code references below are bundle chunk names. Lines marked [INFERENCE] were not seen in code or on screen.

## Tokens

- Tailwind v4 defaults: `--default-transition-duration: .15s`, `--default-transition-timing-function: cubic-bezier(.4, 0, .2, 1)`, `--ease-out: cubic-bezier(0, 0, .2, 1)`. A drawer curve `cubic-bezier(.32, .72, 0, 1)` is used for a few pills and chips.
- Almost every transition is 100 to 200 ms (`duration-150` ×36, `duration-200` ×33, `duration-100` ×6 in markup). No springs, no motion library: popups use Base UI's `data-starting-style` / `data-ending-style`, so CSS transitions run on both enter and exit.
- Mostly `opacity`, `scale` and `translate`. Some layout properties animate too: `grid-template-rows`, `height` (tool rows), `width` (sidebar and side panel).
- Ambient indicators (live tool shimmer, status pulse) are stepped keyframes (`steps(30)` over 2.2 s) and pause off-screen, so they do not cost a frame every refresh.

## What moves

| Interaction | Code | Measured at 144 Hz |
|---|---|---|
| Mouse wheel, transcript | Custom rAF scroller: each notch eases over **150 ms, ease-out cubic**, retargets when another notch arrives, stops on pointer or key input (`ReadOnlyThreadTimeline` chunk). Trackpad (precise) deltas go straight to `scrollBy`. | One notch: 22 frames over 146 ms, largest step 18 px. Six notches 80 ms apart: 78 frames over 541 ms, largest step 28 px. |
| Fast flick (10 notches 12 ms apart) | Same, retargeted | 32 frames over 215 ms |
| Sidebar row hover, select | Background colour not in the transition list: snaps | 1 frame |
| Sidebar group expand / collapse | `grid-template-rows` under a "Panel animation duration" setting (0 to 400 ms, default 0) | 51 frames over 375 ms, then 19 frames over 166 ms on this install [INFERENCE: the setting is above 0 here] |
| Thread switch | Router swap, no motion on desktop | 1 frame, 34 to 41 ms after the click |
| New thread | Local draft; nothing goes to the server until the first send | Picker opened in 125 ms |
| Model picker, popovers | Popover: `scale(.98)` + opacity, 150 ms, same on exit. Menus and selects have no transition classes. | Open: 20 frames over 132 ms. Close: 20 frames over 160 ms. |
| Tooltip | `scale` + opacity 150 ms; instant (`data-instant`) when moving between grouped triggers | 1 frame |
| Settings | Route modal, opacity + `scale(.985)`, 150 ms ease-out | Open: 2 frames. Close: 24 frames over 201 ms. |
| Dialog, sheet | 200 ms ease-in-out, scale/opacity/translate, symmetric | not measured |
| Tool row fold | Base UI collapsible, `height` 200 ms | not measured |
| Toast | 500 ms `cubic-bezier(.22, 1, .36, 1)` slide | not measured |

## Sending and streaming

- **Send is optimistic.** The user message is appended locally and the transcript scrolls to the end before the server call returns; it is removed again if the send fails (`ThreadRouteView` chunk). Measured: 38 frames over 264 ms from Enter, continuous.
- **Following the end is animated** while a turn streams (LegendList `maintainScrollAtEnd` with `animated: true`), and jumps instead under reduced motion. Native scroll anchoring is off (`overflow-anchor: none`); LegendList keeps the visible content in place.
- **New streamed blocks fade in** over 600 ms ease-out (`@starting-style`, only under `prefers-reduced-motion: no-preference`).
- Measured over one streamed answer: 31 visible updates per second, median gap between updates 7 ms, the transcript moved 43 times by at most 24 px per frame.

## Reduced motion

Honoured everywhere: 9 `prefers-reduced-motion` blocks in CSS, `motion-reduce:transition-none` on 51 elements, and in script the wheel smoother, animated follow, panel animations and smooth `scrollBy` all switch off.

## Window

Electron defaults: GPU compositing, paced to the display. Background throttling is off while the window boots and on once it is shown (`main.cjs`). No frame-rate, vsync or GPU flags.

## What it does not do

Hover colours, thread switches, menus and selects snap. T3 Desktop feels smooth because of three things, not because everything animates: eased wheel scrolling, short fades on every popover and modal (enter and exit), and a send and stream path that never waits for the server and never jumps.
