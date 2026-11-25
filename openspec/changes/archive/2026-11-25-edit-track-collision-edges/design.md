# Design

## Context

`TrackAssets::load` already parses an optional EDG. The editor drops it when building its track document. `Preview` draws and picks visual geometry, while `Document` tracks edits and publishes complete snapshots through **Stage track…**. The staging action currently depends on object-import eligibility.

## Goals / Non-Goals

Use the same edge interpretation as the pinned OpenUnleashed loader and keep an exact source snapshot for serialization. The viewport previews edge geometry and loader diagnostics. It does not simulate vehicle physics or infer links between edges and visible scenery.

## Decisions

### Keep record identity and raw bytes

Resolve the optional EDG through the case-preserving track discovery map. Load the raw bytes and parse that same buffer with `EdgeFile::parse` for the document. Identify edges by their original zero-based record index, including duplicate segments. Keep edits separate from the source buffer so the serializer can patch just the changed coordinate bytes and the low material byte at the original offsets. Format-wide re-encoding would give the serializer responsibility for opaque fields that the editor does not use.

Across the 15 inspected files, several shipped tracks carry nonzero upper material bytes, and 31 records meet the loader's XZ degeneracy threshold. Preserve those records and the opaque four-byte header. Reparse the staged bytes and verify the resulting records before publication.

### Display effective geometry and edit ordered source fields

Use `EdgeSegment::loaded` for the overlay and apply the same XZ degeneracy threshold as `WallSet::build`. Render effective segments in the viewport's world coordinates. In edge mode, pick a line within a screen-space tolerance, using depth and record index to break ties consistently. Expose diagnostics for filtered records so they remain inspectable even when there is no effective line to pick.

Use coordinate inputs for the first and second endpoints and an explicit Apply action, so one submission produces one history entry. Show the effective material for legacy values, including the rock fallback. Keep the raw material byte unless the user explicitly selects a new value. Validate finite endpoint coordinates, a nondegenerate XZ direction, and a maximum absolute delta of 100 on each of X and Z when coordinates change. Material-only edits can preserve legacy endpoint geometry. Keep endpoint ordering because the direction determines the collision normal.

### Extend snapshot preparation

Include the current EDG at its original game-relative path whenever the loaded track has one. Give **Stage track…** its own availability check so an EDG can be staged on a track without an editable forward scene. Prepare CRP, FSH, any available forward SCN, and EDG before publication, using the existing temporary-directory snapshot workflow.

Keep edge history in `Document` and use its existing revision counter for committed edits. Compare the current edge state with the loaded source when guarding track switches. Existing save eligibility remains driven by resources supported by **Save changes**, so staging-only edits never trigger an in-place EDG write.

## Risks / Trade-offs

- EDG walls interact with drivable CRP coverage. A segment drawn across a fully drivable road is a poor collision fixture because the vehicle's corner checks can skip it. First verify moved-wall response with a controlled drivable boundary. Then use an isolated replay that demonstrably contacts an existing edge and compare the baseline and staged candidate with the rest of the resources held fixed.
- The original cache rebuild algorithm is outside this scope. Authors retain control of the staged EDG by overlaying the snapshot on an isolated copy of their game data.
- Duplicate records and thousands of segments can make the overlay difficult to inspect. Keep selection stable and use distinct highlighting and diagnostics for the selected record.
