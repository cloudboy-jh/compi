# Motion in Tern

How Tern **0.9.41** (`efce075`, Windows) moves, measured on screen against Compi 0.9.9 on 2026-12-09. Tern's application source is not public, so everything here is what the screen showed, not code. Borrow behaviour, not look. Compi's side and the proposal: [Motion](../../dev/MOTION.md).

Setup: both windows 2560×1600 physical px on a 144 Hz display at 150%, one PowerShell terminal across the window, the same 300 lines of output, the same real mouse and keyboard input. One run each: diagnostics, not percentiles.

| Interaction | Tern | What moves |
|---|---|---|
| Mouse wheel, one notch | 23 frames over 173 ms, largest step 40 px | Scrollback glides by pixels, eased, not by whole rows |
| Six notches 80 ms apart | 63 to 85 frames over about 610 ms, largest step 66 to 72 px | Continuous, notches merge into one movement |
| Fast flick (10 notches 12 ms apart) | 46 frames over 355 ms | Same |
| Trackpad-like small deltas | 65 frames over 465 ms | Same |
| Split right | 40 frames over 306 ms | The new pane's edge slides in from the right; the old pane narrows with it |
| Close a pane (`exit`) | 40 frames over 313 ms | The remaining pane widens back |
| New tab (Ctrl+Shift+T) | 51 frames over 417 ms | Tab appears in the strip and the strip settles |
| Tab switch (click) | 44 frames over 306 ms | Content swaps at once; the tab strip's selection slides |
| Command palette | Open: 10 frames over 62 ms. Close (one Esc): 9 frames over 97 ms | Short fade |
| Settings | Open: 21 frames over 284 ms. Close (Esc): 12 frames over 76 ms | Panel fades and settles |
| Live window resize (dragging the right edge) | 80 frames over 584 ms, about 135 fps | Content lays out again on every frame of the drag |
| Typing | One update per key, same as Compi | — |

Not captured: dragging the split divider (the drag missed Tern's divider).

## What to take from it

- Terminal scrolling is pixel smooth with the mouse wheel, so the terminal does not need to move in whole rows.
- Layout changes (split, close, new tab) move the neighbours over about 300 ms instead of snapping. Compi already has this for pane drops, Float and Dock ("landing", `motion.rs`).
- The window keeps drawing while it is resized.
- Overlays fade in and out quickly (60 to 100 ms), faster than layout motion.
