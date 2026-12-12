# Design

## Context

The installed track reader maps schema 1 resource filenames to the engine's native resource roles. The ZIP exporter already maps those roles to package filenames for generated circuits.

## Decisions

- Reuse the installed manifest and the resource mapping for the exported filenames. Recheck the manifest and resources at export time. Ask the author to reopen if the identity or resource mapping changed since opening.
- Prepare an isolated snapshot using native paths for resource validation. Copy unmodified resources and write pending edits to their declared roles. Keep the existing circuit staging path for editor-generated circuits that require baking or route-derived gameplay.
- Use the same ZIP writer, engine-facing identity, validation, and atomic publication for both sources. Optional cameras and sky resources follow the installed manifest. Preserve missing optional metadata in the desktop dialog through loader-default selections.

## Risks

- Resource names need not match the track ID. Resolve each path inside the installed package and retain its declared archive name.
- Large texture archives require copying and ZIP streaming. Keep unchanged assets on disk through both steps.
