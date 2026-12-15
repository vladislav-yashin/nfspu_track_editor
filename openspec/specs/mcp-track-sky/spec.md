# mcp-track-sky Specification

## Purpose

Allow MCP clients to inspect, replace, reset, and create a track sky in the active editor document, with undoable edits and export of a complete sky group without modifying the source installation.

## Requirements

### Requirement: Inspect effective sky state

The editor SHALL expose the active document's sky state and bounded metadata through MCP without publishing, leaking file paths, or changing history.

#### Scenario: An existing group is inspected
- **WHEN** a caller inspects an active document with a complete inherited sky
- **THEN** the result identifies the document and revision, reports inherited state, and describes the three resources

#### Scenario: No sky is present
- **WHEN** a document has no source sky or has explicitly omitted it
- **THEN** inspection distinguishes absence from explicit clearing

### Requirement: Edit a complete sky atomically

MCP SHALL accept a complete supported local sky triple or a discovered donor track as one revision-checked, undoable document edit, and SHALL support clear and reset without modifying any input.

#### Scenario: A valid triple is supplied
- **WHEN** all three resources pass type, size and structural checks for the same document ID and revision
- **THEN** the document retains their exact bytes even if the donor later changes, and undo and redo restore the respective selections

#### Scenario: A request fails
- **WHEN** the document changed or a required resource is missing, malformed, incompatible or over budget
- **THEN** the request fails without a partial mutation, revision change or history entry

### Requirement: Publish sky edits only in snapshots

The editor SHALL apply a pending selection before validation and publication of staged output and enhanced ZIPs, with all three resource keys present together or absent together.

#### Scenario: Explicit edits and reset
- **WHEN** a replacement is exported, then cleared, then reset
- **THEN** the respective outputs contain the replacement triple, no triple, and the original source policy, with source files untouched

### Requirement: Generate a new sky in the active document

The editor SHALL expose `create_sky` through the same revision and single-edit contract as importing a complete external triple. It SHALL NOT require a donor, rewrite the gameplay environment or persist the caller's image path.

#### Scenario: Procedural sky
- **WHEN** the current target is supplied with optional RGB8 zenith and horizon colours and no atlas
- **THEN** the editor builds and validates a new dry static native sky with procedural haze, a gradient cap and identical weather regions

#### Scenario: Custom horizon atlas
- **WHEN** the caller supplies an absolute local path to a supported 256×256 8-bit RGB or RGBA PNG of at most 1 MiB
- **THEN** the horizon uses the native repeating four-by-two tile layout, and export and reopen preserve the entire generated triple

#### Scenario: Invalid creation
- **WHEN** input RGB values or supplied image data are invalid, oversized or unavailable
- **THEN** the command fails without falling back to procedural generation or altering the document or history
