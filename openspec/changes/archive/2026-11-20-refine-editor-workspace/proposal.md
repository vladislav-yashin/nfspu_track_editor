# Proposal

## Why

The 3D viewport already gives track authors a clear view of the scene, while a single fixed-width column crowds the scene list, exact transform fields, and MCP controls together. On Alps, which has 56 cameras and over 1,600 editable objects, the short list and truncated names make it harder to find an object and verify its properties while working in the viewport.

## What Changes

- Give scene navigation, the 3D viewport, and selected-item properties distinct areas. Keep the Cameras and Objects modes visible and let the scene list use the available height.
- Show object names before their source and ID, keep the existing name and ID filter, and connect the active scene row, viewport selection, and inspector.
- Place Focus and the applicable Move and Rotate controls by the viewport. Group exact position and rotation fields in the inspector with their coordinate conventions.
- Keep the viewport usable at the supported minimum window size with an inspector that opens on demand in the compact layout.
- Surface the active track, Undo, Redo, and staged export in the workspace header. Give diagnostics and MCP controls dedicated access points outside the inspector.
- Extend the editor's graphite and teal theme with consistent spacing, type hierarchy, and visible selection and focus states.

## Capabilities

### New Capabilities

### Modified Capabilities

- `track-scene-editing` gains a defined scene workspace, including compact layout behavior and access to scene selection, properties, tools, and diagnostics.

## Impact

The change affects the desktop egui shell, scene lists, viewport controls, and inspector in `src/app.rs`, plus the desktop workflow in the README. This scope uses the existing renderer, document model, history, staged export operations, and MCP endpoint. A change review panel, export previews and staging status tracking, and replay verification UI are separate capabilities.
