# Design

## Context

`Editor` in `src/app.rs` owns the selected object ID and scene tab. The object list, inspector, and viewport use that ID. The MCP router in `src/mcp.rs` reads the active `Document` through `SharedDocument`, and `list_objects` serializes the surviving `Object` values. A gizmo drag keeps its preview transform in the editor until the edit is committed.

## Goals / Non-Goals

Give the UI and MCP one source for the selected placement while keeping drafts and render previews at the UI layer. The new read uses the existing object edit contract and document history.

## Decisions

- Store the selected placement ID as transient state on `Document`, following the existing camera selection. Read and write that ID through the active document guard for list selection, viewport selection and clearing, and automatic selection after UI creation or import. The list, inspector, and viewport continue to use that ID for the same placement. A new document starts with an empty selection.
- Keep the scene tab in the UI and update the document's Objects-mode visibility under the same guard when the tab changes or a track opens. Retain the selected ID on tab changes so returning to Objects can expose it again. Keep transient selection outside revision tracking, history, and persisted track data.
- Register the tool alongside `list_objects`. Acquire the shared document guard once and use `Document::context` for the identifiers and revision. Resolve the visible selection through `Document::object` and serialize the same `Object` used by `list_objects`. This keeps deletion and object data current, covers a selected placement within a model group, and reports the committed transform during a drag.
- Use a separate tool to keep the existing response shapes of `get_editor_context` and `list_objects` compatible with current clients. An empty selection uses the same successful snapshot shape with a null object.

## Risks / Trade-offs

- Object IDs are scoped to a document and can recur on track switches. Initialize the selection on the new document before publishing it. Resolve the selection against the active document on each call so an ID removed by deletion or undo cannot yield an object while it is absent.
- Changing the selection leaves the revision unchanged. The returned ID identifies the placement at the time of the read. An edit still addresses that explicit ID, so a client that requires the latest selection should query again before editing.
