# Spec Delta

## ADDED Requirements

### Requirement: Read a directional racing line through MCP

`get_racing_line` SHALL accept the current `document_id`, `expected_revision` and `direction` (`forward` or `backward`) and return document and track IDs, revision, direction, point count, ordered points in game-space metres, source and index convention. Reads SHALL preserve selection, revision, history and dirty state.

#### Scenario: Inspect a pending edit

- **WHEN** a generated circuit with a shifted start has an explicit backward line
- **THEN** the tool returns its current XYZ points in original slice order with CRP indices, suitable for the existing setter, and Undo restores the previous read result

#### Scenario: Inspect generated defaults

- **WHEN** the requested direction uses a generated default
- **THEN** the response labels it derived and its XZ values agree with the staged LSP after index mapping

#### Scenario: Inspect a native resource

- **WHEN** a stock or installed package has a valid requested LSP only
- **THEN** the tool returns that direction in native CRP order with XZ points and indicates unavailable heights

#### Scenario: Reject unreliable data

- **WHEN** the document is absent or stale, the direction invalid, or the requested resource missing, malformed, non-finite or mis-sized
- **THEN** a structured diagnostic distinguishes the cause without substituting a different line
