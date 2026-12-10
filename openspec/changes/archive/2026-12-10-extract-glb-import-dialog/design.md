# Design

## Context

The Objects panel queues the file picker, and `Editor::ui` runs the import modal late in the frame. The modal owns a draft keyed to the document ID and revision. Today `Editor` also holds the picker flag, the draft, and a retired preview waiting for OpenGL cleanup. The main viewport has a separate preview that refreshes when `Document::import_generation()` changes, including after an MCP import or undo and redo.

## Goals / Non-Goals

**Goals**

- Give the picker request, draft, modal, and temporary preview cleanup one private owner.
- Preserve the ordering of dialog rendering, document edits, and OpenGL preview replacement and destruction.

**Non-Goals**

- A general-purpose dialog framework, a renderer redesign, or a new import API.

## Decisions

### Keep the dialog as an editor submodule

Define the dialog state in `src/app/glb_import.rs` and give `Editor` one field for that state. Keep the draft and preview fields private to the submodule. Use a child-module `impl Editor` for the modal so it can reuse the existing document lock, render context, selection, and status helpers. Expose only the picker request, frame, and cleanup operations that `app.rs` calls. Keep shared coordinate helpers, `RenderTrack`, and main viewport state in `app.rs`. This uses Rust module privacy and avoids a dialog framework or a new set of editor callbacks.

### Preserve the existing frame and cleanup hooks

- Keep the object-list enablement check, file filter, modal call order, widget IDs, and input defaults. Preserve the existing lock scopes, revision checks, `Document::import_object_groups` call, selection updates, and repaint requests.
- Destroy a superseded draft preview at the existing rebuild point. A closed modal retires its preview for destruction at the start of the next OpenGL frame, before the main viewport refresh. On a successful track switch, destroy the active draft preview at the existing reset point. On exit, destroy any remaining active or retired dialog previews when a GL context is available.
- Keep the document import-generation check with the main viewport. Its refresh continues to replace the main preview and clear the main texture-preview cache after a successful rebuild. It still runs when the GLB dialog is closed.

## Risks / Trade-offs

- A changed cleanup point could leave a queued paint callback with a released preview or leave a temporary preview allocated. Keep the existing frame order and exercise cancel, reopen, track switch, and shutdown.
- A change to document access or preview refresh could accept a stale draft or leave the scene out of sync. Retain the document ID and revision checks and verify that a committed import, undo, and redo update the scene.

## Migration Plan

This source-only extraction uses the existing build and release process. It requires no data migration. Reverting the extraction restores the previous layout.
