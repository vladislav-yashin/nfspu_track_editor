# Design

## Context

The Alps preview loads forward GEOM placements from the installed start scene. The asset library resolves the GEOM tag to its mesh. The document already manages camera edits and revisions independently of OpenGL.

## Goals / Non-Goals

Keep the placement's source bytes and stable document-local identity available for undo, export, and MCP. Loading alternative race scenarios is outside this change.

## Decisions

- Keep placements in document order and represent deletion as reversible state. An edit updates the shared revision and uses one history entry for either a camera move or an object change.
- Store absolute XYZ world-axis rotation offsets from the imported basis. Compose fixed-axis X, Y, then Z rotations with that basis. This preserves the imported matrix exactly at zero and avoids extracting Euler angles from authored matrices.
- Upload meshes once and draw each visible placement and CRP article with its current transform. Object edits require neither asset reload nor GPU buffer regeneration.
- Provide an Objects tab with list selection, focus, transform fields, and delete. MCP addresses placements directly by ID and uses the same mutation functions.
- Reuse staging and atomic publication for separate SCN and CRP exports. Apply source token replacements and whole-record deletions, then verify the file with the scene parser before publishing it.

## Risks / Trade-offs

CRP articles retain their table indices. For deleted articles, remove primitive entries from the article run and clear the Base LOD count. For transforms, update existing placement matrices or bake the transform into geometry, and update spatial bounds. Reparse the staged CRP before publishing.

GEOM records can be adjacent without blank separators. Locate each record by source line and preserve the surrounding separators. Test adjacent records and CRLF explicitly.
