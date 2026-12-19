# 40: Pointing at small targets

Date: 2026-12-19. The whole screenshot tops out at 1440 px on its long side. A few pins on a board can share a pixel by then.

## Zoom is a smaller view

NVIDIA's NOCA crops a saved screenshot and gives the model a formula to map points back. Cube captures the source again, crops before scaling and gives the new `Frame` the global bounds of that part of the window or display. The model clicks in the picture it sees. OCR, accessibility controls, the check before a click and the judgement afterwards all use that frame.

For example, `zoom` from (120,300) to (420,520) gives a 1440×1056 picture. A click at (720,528) lands at (270,410) in the old picture. The model can zoom again or give `zoom` without coordinates to go back. Either ends the batch.

- The region travels with the window as fractions of its width and height. Each side must be at least 24 px in the current picture. Total enlargement tops out at 8× the ordinary screenshot.
- ScreenCaptureKit uses the backing scale for zoom. Linux and Windows crop the original capture. Windows counts the enlargement toward its usual 3× OCR pass. Myna already measures text height before trying a larger pass.
- Always-on compares whole thumbnails throughout. Before acting it checks both the thumbnail and the close-up for change. `idle` and `tell` leave zoom.

## Checks

Synthetic frames in `cargo test --workspace` cover backing pixels, crop bounds, nested zoom and where a click lands. No live captures or model runs yet. To check by eye, save the whole view and then try `cube shot --zoom 120,300,420,520 detail.jpg` on the same window.
