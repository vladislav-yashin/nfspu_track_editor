# Design

## Context

`src/app.rs` builds an egui frame with a fixed 247-point left panel. Each scene list is capped at roughly 170 points and shares the panel's scroll area with numeric fields and MCP controls. The viewport derives its projection, mesh picking, and gizmo hit tests from its allocated rectangle. The editor starts at 1250 × 800 logical points and supports a minimum of 750 × 480.

## Goals / Non-Goals

- Give the viewport first claim on workspace area and make find, focus, and precise edit a continuous workflow.
- Reuse the current track-opening, editing and history operations, transform validation, staged export entry points, and MCP lifecycle.
- Keep the scope at the desktop workspace described in the proposal and delta. Layout state stays in the current UI session.

## Decisions

### Allocate space by editing task

The header shows the loaded track and exposes the existing track picker, Undo and Redo, and Stage export. Keep the picker candidate distinct from the active track. Use the left panel's remaining height for the active scene list and keep the object list virtualized. Give each row a stable ID, a prominent name, and subordinate source and ID text. Show full names for truncated rows on demand.

Use a right-side inspector in the wide workspace. In compact widths, open a non-modal right-side inspector over part of the viewport. Keep the left scene list and usable space for the viewport controls visible. Start with a breakpoint near 1000 logical points and tune it against the header and inspector at Windows scaling. A permanently docked third column costs too much viewport width at 750 points, and stacking properties under the scene list brings back the original scrolling conflict.

### Keep selection and edit state shared across layouts

Route list and viewport selection through the existing camera and object selection paths. Render the active selection from the same state in each surface. Scrolling to an item picked in the viewport is useful when its row is outside the visible list area and passes the filter. Use stable widget IDs and a shared inspector implementation so a resize does not reset the active selection or a pending coordinate draft.

Place Focus and the object mode switch in a small strip immediately above the viewport. Keep the actual viewport rectangle as the source for projection and pointer mapping. Compact controls layered over the viewport must take priority in hit testing and must block navigation input beneath the covered region. Cancel a pending gizmo drag if a layout change alters its viewport coordinates. Keep text entry, modal confirmation, and existing drag cancellation behavior intact.

### Give status and integrations a consistent location

Use the footer for the current operation result, actionable unresolved texture warnings, and a compact MCP state control. Open warning details and MCP actions from there. Preserve the existing opt-in and copy actions. Use a popup or panel so expanding details does not push the scene list or numeric fields out of their intended layout.

### Extend the existing visual style

Centralize the existing graphite surfaces, teal selection accent, muted metadata, spacing, and text roles in the egui style and shared UI settings where practical. Use the current proportional font for labels and monospace for coordinates and IDs. Mark focus and selection with a visible shape or background as well as color. Preserve the established XYZ gizmo colors and distinguish warnings with a label. Give the textured track the largest continuous surface at the default width.

## Risks / Trade-offs

- A compact inspector covers part of the scene while open. Keep its width bounded, fields scrollable, and dismissal easy.
- Layered controls can interact with 3D picking or WASD if input is routed by raw pointer position. Use widget ownership and viewport bounds, and verify clicks and keyboard focus against both layouts.
- An MCP edit or an undo can invalidate a pending inspector draft. Preserve the current revision checks and refresh behavior across the layout change.

## Migration Plan

This is a desktop UI update with no data migration. Update the README for the new locations of scene tools, texture diagnostics, staged export, and MCP controls.
