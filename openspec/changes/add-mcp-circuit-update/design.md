# Design

## Context

`Circuit::slices` already validates both input shapes. `document_gameplay::route_geometry` currently rotates existing slices and patches surfaces, which cannot rebuild a resized ribbon.

## Goals / Non-Goals

Replace a generated route and rebuild all dependent road and gameplay data as one undoable change. Installation writes and changes to existing MCP request shapes are out of scope.

## Decisions

Accept one complete centerline and width or paired road edges using the creation schema. Keep the existing ID, registration, textures and scene. Reuse the road builder and prepared gameplay data on a detached snapshot. Rebuild generated CRP road and simulation records, collision, EDG, directional starts, map and LSP output. Preserve unrelated article IDs or fail. Revalidate imported road coverage without moving imported visuals.

Preserve explicit gameplay settings where their references remain valid. Reject changed slice counts with indexed overrides unless corresponding replacements are supplied in the same request using existing gameplay fields. Reject direct edge or mesh overrides that would be overwritten. Later grid and checkpoint edits must participate in this preflight. Compare document and revision again after preparation. Keep generation separate from publication and require normal staging.

## Risks / Trade-offs

Generated markers may be absent from installed packages. A CRP alone cannot restore authorship. Guard on a valid marker and reject unsupported documents. Integrate after EDG topology if both are scheduled, and serialize changes to shared history and staging paths.
