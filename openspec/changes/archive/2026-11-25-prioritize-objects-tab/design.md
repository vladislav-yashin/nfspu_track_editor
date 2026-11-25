# Design

## Context

The scene panel renders two selectable labels in a horizontal row backed by the `objects_tab` boolean, where `true` selects Objects. The boolean also gates object-only UI such as the filter, gizmo controls, and viewport picking, so the mode itself already has a single source of truth.

## Goals

- Make object editing reachable without an extra click for the common case.
- Keep the mode switch behavior unchanged apart from order and default.

## Decisions

- Keep the existing `objects_tab` boolean instead of introducing an enum: two modes exist, and every existing check already keys off the boolean. Swapping the label order and the initial value is the smallest change.
- Leave per-mode resets attached to each label, so switching away from Objects still clears drag and delete state and switching away from Cameras still clears the camera draft.
- Do not reset the mode when a different track opens; the user's current mode persists for the session, as before.

## Risks

- Existing documentation or muscle memory expects Cameras first. The mode names remain visible side by side, so the cost is a single relabel.
