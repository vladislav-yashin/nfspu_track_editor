## Why

A self-contained track can fit the local GLB byte budget and the accelerated renderer while exceeding the old source vertex or decoded mip limit. Manually splitting files risks duplicate images, independent pivots, reordered cutouts and partial edits.

## What Changes

- Prepare one bounded local file, decode its unique images in small mip-aware windows and commit every group as one edit.
- Preserve full texture resolution, oriented geometry, alpha and source order for textured models. Keep per-asset limits and existing inline limits.
- Bound retained imported images and allow cancellation before mutation. Keep renderer and package validation separate.

## Impact

The file picker and path-based MCP tools use the same conversion. No installation, runtime loader, inline payload size, game resource or saved format changes.
