# Proposal

## Why

The GLB import dialog, its draft, and its temporary OpenGL previews are spread across `src/app.rs`, alongside the editor shell and the main scene viewport. Giving the dialog a private module makes its controls and preview lifecycle easier to follow.

## What Changes

- Move the GLB file picker, dialog, draft, pending picker request, and temporary preview cleanup into a private `app::glb_import` submodule.
- Keep the object-list entry point, frame order, document calls, and main viewport refresh behavior as they are today.
- Verify preview and material binding, cancellation, stale-document handling, placement, undo and redo, and preview cleanup across frames, track switches, and editor shutdown.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

None. The existing `track-scene-editing` and `editor-mcp` requirements apply as written.

## Impact

The implementation is scoped to `src/app.rs` and a new `src/app/glb_import.rs`. It keeps the existing GLB importer, document history, MCP tools, staging and export code, and dependencies in place.
