# Design

## Context

The editor keeps the selected placement ID in `src/app.rs`. The main scene resolves the live drag transform for each instance, including model-group members, then submits only its mesh key and model matrix to `Preview::paint`. The same renderer serves isolated asset previews. It already draws material batches with depth testing and discards transparent cutout pixels.

## Goals / Non-Goals

Compute the cue from the current selection on each scene draw. Keep selection styling outside document history, mesh caches and material resources. Picking, group transform rules and gizmo interaction are outside the scope of this change.

## Decisions

- Add a selection flag to each submitted instance, computed from Objects mode and placement ID alongside the existing model matrix. A flag cached by mesh key would tint every placement sharing that key. Asset preview callers always submit unselected instances.
- Supply the current palette accent to the scene shader and blend it into the final shaded RGB for selected instances. Set selection state for every instance so it cannot carry over to the next draw. Use the existing draw pass to preserve the depth test, cutout discard and transform preview. A separate silhouette pass would require extra rendering work and would only mark the boundary.

## Risks / Trade-offs

- A heavy tint can hide material detail. Check the blend strength against a textured prop and an untextured surface in each theme.
- A model group can move as a unit. Compare the selected ID independently of group membership so the tint continues to identify the inspector's placement.
