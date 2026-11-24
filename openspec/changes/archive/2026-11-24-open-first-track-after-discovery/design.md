# Design

## Context

See proposal.md - Why. Installation discovery and track opening are both owned by `Editor` in `src/app.rs`. `Installation::discover` already returns tracks sorted by ID, and `Editor::open_track` already handles loading, unsaved-edit confirmation, and error reporting while preserving the active document.

## Goals / Non-Goals

**Goals:**

- Reuse the existing discovery and open paths so auto-open behaves exactly like activating a list entry.
- Give the CLI's explicit track ID priority without loading a track twice.

**Non-Goals:**

- Remembering the last opened track or per-installation preferences.
- Falling back to later tracks when the first candidate cannot be loaded.
- Changing the inspection mode output.

## Decisions

- **Have discovery report the first track ID instead of opening it.** `Editor::discover` returns the first track ID as `Option<String>` only when discovery succeeds. Callers with an OpenGL context decide whether to open it. This keeps discovery usable at startup before the renderer exists and lets the CLI resolve explicit-ID priority before any load.
- **Open through `Editor::open_track(..., confirmed = false)`.** Reusing the existing path preserves the unsaved-edit confirmation, status reporting, and document preservation on failure. Alternative: duplicate a simplified loader, which would diverge from menu activation behavior.
- **Pick the first element of the sorted `Installation::tracks` list.** This matches what the Track menu shows first, so "first available" needs no extra ordering rule.
- **Do not retry other tracks on load failure.** All candidates pass full file discovery, so a load failure indicates a real problem; surfacing it lets the user choose another track deliberately.

## Risks / Trade-offs

- [Opening a large track after every folder selection increases discovery time] -> Loading already happens on explicit activation, and the status line and active-track header make the work visible; the user asked for immediate content.
- [Auto-open can replace unsaved edits] -> The existing replacement confirmation gates the switch, and cancelling keeps the current document.
