# Tasks

## 1. Share the editor selection

- [x] 1.1 Store the selected placement ID as transient document state. Wire the object list, viewport, inspector, and automatic selection after UI creation or import to that state. Track Objects mode under the active document lock and retain the selection across tab changes. Verify that selection and tab changes preserve the revision, dirty state, and undo and redo history.

## 2. Expose the selection through MCP

- [x] 2.1 Register `get_selected_object` and return the active document context and selected placement from one locked read. Extend the Streamable HTTP tests to verify tool discovery, empty arguments, exact parity with the matching `list_objects` entry, selection changes between two placements sharing a mesh, and a fresh transform after a committed edit.
- [x] 2.2 Cover the nullable response through the endpoint for no open document, no selection, a removed placement, Cameras and Edges modes, and a newly opened track that reuses the previous numeric object ID. Verify that returning to Objects restores a retained valid selection and that the read preserves editor state.
- [x] 2.3 Document the response, null cases, and how to pass `document_id`, `revision`, and `selected_object.id` to the existing tools in the README. Check that the documented fields match the tested response.

## 3. Verify the integrated editor

- [x] 3.1 With a track open and the local MCP server enabled, select one object from the list and another from the viewport, including an SCN placement and a CRP article. Compare each reply with the inspector and verify the committed transform before, during, and after a gizmo drag. Confirm that clicking empty viewport space clears the MCP result.
- [x] 3.2 Run `cargo test --locked`, `cargo build --release --locked`, and `openspec validate get-selected-object --strict`. Verify that all three commands succeed before completing the change.
