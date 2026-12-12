# Design

## Context

Gameplay preparation, grid validation and staging would need a verified slot representation.

## Goals / Non-Goals

Allow generated circuits to replace starting grid slots only after in-game evidence confirms runtime support. Installation writes and changes to existing MCP request shapes are out of scope.

## Decisions

**Implementation blocked pending user confirmation in game.** `src/validation.rs` models the engine grid including the 0.5 m lift. The pinned OpenUnleashed `race::grid_slot` derives positions from slices and grid rules. Adjusting the start alone cannot establish independently editable slots. Before writing any code, require user evidence from isolated resources for original PC v3.5 with Enhanced and OpenUnleashed. Compare a baseline with two independently changed slots at the same start, route and racer count. Record player and opponent positions and headings at spawn in both directions, including a banked start. Record builds, resource hashes, exact fields, units, limits and observed outcomes. If evidence is absent or negative, stop here and leave implementation open. Do not register a stub or count rejection as delivery.

After confirmation use a complete directional list of contiguous zero-based slot IDs with XYZ spawn positions and forward vectors for the requested racer count in game-space metres. Preserve the opposite direction. Keep authored data with the generated route and write only the verified runtime resource through staging. Reparse and compare it with the requested layout. Validate on start and geometry changes. Integrate after circuit update when scheduled together.

## Risks / Trade-offs

An editor-only sidecar may round-trip while the game ignores it. Require evidence for each claimed mode and reject unverified targets. Validate ground contact after accounting for the placement lift exactly once. Preserve the default computed grid when overrides are absent.
