# Design

## Context

`Circuit::slices` resolves authored road edges or a centerline with width. Installed tracks can expose CRP simulation data without a route marker. The pinned track decoder counts skipped primitives.

## Goals / Non-Goals

Read all track vertices, polygons and route slices in bounded pages with source and completeness diagnostics. Installation writes and changes to existing MCP request shapes are out of scope.

## Decisions

Build a read-only projection of committed geometry including pending gameplay changes. Use original route order and expose the mapping to start-rotated CRP indices. For installed data retain native slice order, branch links where available and independent side widths. Measure authored width as edge distance. Label derived edges and missing fields. Report game-space XYZ metres with Y up, and preserve local vertex coordinates and transforms for mesh edits.

Use stable source order and revision-scoped mesh, vertex and polygon IDs. Include placed geometry by referencing shared mesh data from instances. Keep collision and decorative visuals distinguishable. Use the same IDs in future mesh, terrain, UV and texture tools. This read can land independently.

## Risks / Trade-offs

Viewport culling, skipped primitives and triangulation can hide geometry or lose polygon identity. Prefer source records matched to the effective document over rendered buffers. Mark incomplete sections explicitly and bound both page size and serialized response bytes.
