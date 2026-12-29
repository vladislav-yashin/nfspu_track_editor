## Approach

Egui's fixed-size panel clips overflowing content but uses the content's expanded rectangle to reserve space in the parent layout. Use a 344-point normal width (the three actions measured 333.3125 points before the fix). Keep the 190-point compact width and allow horizontal controls to wrap if needed; constrain list rows to available width. Preserve existing actions, selection, filtering, and scrolling.

## Verification

Run the production Scene panel in a headless egui context with normal and compact widths, both palettes, unloaded and loaded documents, long object labels, and all Scene tabs. Measure the actual allocated panel and adjacent content boundary. Reproduce the failing case before correcting it. Run the existing test suite, formatting, Clippy, and locked release build.
