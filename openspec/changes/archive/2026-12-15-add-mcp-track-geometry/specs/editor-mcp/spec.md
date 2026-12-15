# Spec Delta

## ADDED Requirements

### Requirement: Read complete track geometry through MCP

`get_track_geometry` SHALL require `document_id`, `expected_revision`, a section (`slices`, `vertices`, `polygons` or `instances`), a zero-based offset and a positive bounded limit. It SHALL return document and track IDs, revision, section total, entries, nullable next offset and completeness diagnostics without changing selection, history, dirty state or revision.

#### Scenario: Read a banked road

- **WHEN** a client reads slices of a generated circuit with a displaced start
- **THEN** each record gives original and CRP indices, centerline XYZ, both edge XYZ coordinates, width and elevations in metres with Y up

#### Scenario: Reassemble the mesh

- **WHEN** the client follows all pages of a supported track
- **THEN** every committed instance (`object_id` and local-to-world transform), mesh vertex (`mesh_id`, `vertex_id`, local XYZ) and polygon (`mesh_id`, `polygon_id`) is addressable exactly once per source identity, with ordered vertex references, UV and material or texture bindings where present, and visual or collision role

#### Scenario: Read installed geometry

- **WHEN** an installed track lacks authored edges or contains unsupported primitives
- **THEN** the response distinguishes native, derived and unavailable data and identifies omissions without claiming complete coverage

#### Scenario: Prevent mixed snapshots

- **WHEN** a page request is stale, out of bounds, exceeds limits or has no active document
- **THEN** the tool returns a structured error without data from a different revision
