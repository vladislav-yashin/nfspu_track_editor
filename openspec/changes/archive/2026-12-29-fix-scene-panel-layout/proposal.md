## Why

Opening a track makes the Scene panel reserve space beyond its fixed painted width, clipping controls and leaving a blank strip beside the viewport.

## What Changes

- Keep the Scene panel within its configured normal and compact widths.
- Widen the normal panel so all three actions fit on one row; wrap control rows in compact layout when needed. Retain every action and keep long list labels bounded.
- Add a headless regression test that measures the real panel and neighboring viewport before and after loading a track.

## Capabilities

### Modified Capabilities
- editor-appearance: constrain Scene panel contents to the normal and compact layout.

## Impact

Desktop GUI only. No changes to track geometry, game files, MCP protocol, or release version.
