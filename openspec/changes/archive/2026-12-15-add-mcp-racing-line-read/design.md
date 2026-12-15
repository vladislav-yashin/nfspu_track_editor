# Design

## Context

`prepare_line` serializes XZ pairs in start-rotated order for both directions. `set_racing_line` accepts original route order. The installed package export work adds directional LSP resource roles.

## Goals / Non-Goals

Read the effective forward or backward line with explicit point order, source and dimensionality. Installation writes and changes to existing MCP request shapes are out of scope.

## Decisions

Read the effective generated gameplay snapshot through `prepare_gameplay` and undo its start rotation for the response. Retain authored XYZ where available and mark generated centerline defaults. Resolve installed LSP through the active track source, including loader roles. Parse bytes with `RacingLine::parse` and check header, finiteness and count separately. Preserve native XZ and CRP indices when original route order is unavailable. Never reverse the backward array merely because of its direction.

This read can land independently of geometry pagination. Share index conventions when both land.

## Risks / Trade-offs

The asset convenience reader collapses missing and malformed data to the same optional value. Read and classify failures separately. Fabricated Y values on a banked road would invalidate a read-edit cycle.
