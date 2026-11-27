# Proposal

## Why

Circuit packages are currently checked only by scattered generator checks, and failures surface as strings such as a slice index or a generic records error. An agent needs a pre-install report that identifies the coordinate, mesh, edge, or catalogue record to fix, and it needs the check to run before anything is published.

## What Changes

- Add a package validation operation that runs on a prepared scratch package before publication and returns structured diagnostics instead of failing on the first string error.
- Validate route and collision continuity: sample the route more densely than generation does, and report drivable-coverage gaps, height jumps, grade changes, folded sections, and barrier gaps.
- Validate the start grid: compute the generated grid slots for the requested racer count, and check that every slot is on a drivable patch, inside the barriers, and free of overlaps.
- Validate both racing lines: presence, closed loop, point count, road containment, barrier clearance, and abrupt direction or height changes.
- Validate visual coverage when imported GLB road sections are present: sample the route against the placed visual meshes and report missing triangles or height offsets. This is a static check, not an engine simulation.
- Validate registration: display-name uniqueness, track and catalogue IDs, locale entries, and `nfs5.trk` compatibility. Old profiles SHALL produce a report with record count, ID, and order differences instead of a generic failure, and validation SHALL NOT rewrite them.
- Validate resource limits for CRP, FSH, EDG, SCN, and texture budgets.
- Return each diagnostic with severity, code, message, location, resource, object or mesh name, record or edge ID when available, and a suggested fix.
- Block publication when an error diagnostic is present; warnings remain publishable.
- Keep AI verification static in this change. No OpenUnleashed process is launched.
- **BREAKING**: none; generation and staging keep their current success behavior when validation passes.

## Capabilities

### New Capabilities

- `track-package-validation`: preflight validation of a circuit package, structured diagnostics, start-grid and racing-line checks, and registration compatibility reporting.

### Modified Capabilities

- `playable-circuit-creation`: staging SHALL validate the prepared package and SHALL NOT publish it when validation reports an error.
- `editor-mcp`: the MCP endpoint SHALL expose package validation and registration-target validation.

## Impact

- New validation module or modules under `src/`, with reusable checks called by `circuit::generate`, `Document::stage_track_for`, and MCP.
- `src/circuit.rs`: dense route sampling and visual coverage hooks.
- `src/circuit_registration.rs`: non-mutating name and records preflight, structured record diagnostics.
- `src/mcp.rs`: validation tools and structured error payloads.
- `src/document.rs`: staged validation before publication.
- Tests for synthetic holes, height jumps, off-road grid slots, line violations, duplicate names, old-profile records, and publish blocking.
- Documentation in `README.md` for the validation report and its static limits.
