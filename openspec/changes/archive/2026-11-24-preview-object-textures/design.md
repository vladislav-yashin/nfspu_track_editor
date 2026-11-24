## Context

The object inspector uses the document's catalog of unambiguous FSH entries referenced by the selected object's drawable surfaces. The catalog keeps the original RGBA pixels, and the document's shared history supplies the current replacement pixels.

## Goals / Non-Goals

Reuse the catalog and history for UI image access while preserving the existing metadata response, replacement action, and export workflow.

## Decisions

- Expose current base-level pixels to the UI through the document. The texture archive and replacement history already contain the pixels needed for display, and the inspector can borrow them when uploading a preview.
- Reuse one egui texture per listed entry for the thumbnail and enlarged view. Retain uploads for the current object and refresh an entry when its replacement changes. Use the editor's UI renderer to display RGBA over a checkerboard.
- Use a dismissible modal fitted to the available window. It keeps the preview legible in the compact layout and prevents preview clicks from reaching scene controls.

## Risks / Trade-offs

- Cached images can become stale after Undo, Redo, or a track change. Bind the cache to the current document and selection, and compare each cached entry against the active replacement.
- Very wide or tall textures can exceed the available preview area. Fit both views within their bounds while preserving the aspect ratio.
