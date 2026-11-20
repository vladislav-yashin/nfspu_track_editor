# Design

## Context

Both inspector tabs share the same viewport. The view matrix drives rendering, hit testing, and gizmo projection.

## Decisions

- Store the eye position and yaw and pitch. Build the view matrix from the eye and its forward direction. Track opening and the Focus action position the eye to frame the same target at their existing distances.
- Derive forward motion from yaw and pitch so looking up or down gives access to elevation changes. Derive strafing from the horizontal right vector. Normalize combined inputs and scale travel by frame time for consistent speed.
- Use the viewport's pointer interaction for right-button look. Check held keys while the pointer is over the view or a right-button drag is active. Suspend motion for text entry, modal dialogs, focus loss, and active gizmo drags so the inspector and gizmo keep control during edits.

## Risks / Trade-offs

- A frame can resume after a pause. Use the UI's stable frame delta with an upper bound to limit sudden jumps.
