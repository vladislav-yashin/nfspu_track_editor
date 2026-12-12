# Spec Delta

## ADDED Requirements

### Requirement: Set starting grid slots through MCP

After user-confirmed in-game verification of the runtime format, `set_spawn_positions` SHALL require `document_id`, `expected_revision`, direction and a complete list of contiguous zero-based slot IDs with XYZ spawn positions and forward vectors for the requested racer count for a generated circuit. It SHALL return the effective layout, changed flag and revision. Unsupported targets SHALL fail without mutation.

#### Scenario: Apply and stage a verified layout

- **WHEN** a supported circuit receives a changed valid layout
- **THEN** one undoable edit updates only that direction and staged resources reproduce the layout after reopening and in the confirmed race mode

#### Scenario: Preserve existing data

- **WHEN** the document or revision is stale, a limit is exceeded, coordinates are non-finite, or a slot is off-road, outside the height tolerance, facing away from travel, intersects a barrier or overlaps another car
- **THEN** the tool reports a structured diagnostic with the offending slot where applicable and preserves history, revision and both layouts

#### Scenario: Avoid duplicate history

- **WHEN** the same layout is sent again at the current revision
- **THEN** the tool reports unchanged and creates no undo entry
