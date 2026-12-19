# Spec Delta

## ADDED Requirements

### Requirement: Patch existing environment records through MCP

`set_environment` SHALL accept a nonempty named patch with document ID and expected revision. The editor context SHALL identify verified controls, selectors, bounds, units and current values or explain why editing is unavailable. A verified fixture SHALL support sun lighting direction through sun offsets, sky colour endpoints, scene and sky fog, rain and snow.

#### Scenario: Edit several controls

- **WHEN** a current request changes sun offset, a sky colour, scene fog and rain at an existing weather key
- **THEN** the response reports resulting values and revision, the change forms one undoable edit and untouched keys, sky fog and snow remain unchanged

#### Scenario: Change the full weather curve

- **WHEN** a client applies snow to all existing weather keys
- **THEN** every selected key changes without inserting keys or altering key positions

#### Scenario: Reject an unsafe edit

- **WHEN** the revision is stale, the sky group is incomplete, a field or layout is unsupported, selectors overlap or one value is out of range
- **THEN** the response identifies the problem and leaves all resource bytes, history and revision unchanged

### Requirement: Preserve environment changes through staging and export

The editor SHALL stage edited sky bytes with their complete sky group, propagate them into eligible Track Loader exports under the expected resource names, preserve all unrelated data and leave the source installation unchanged.

#### Scenario: Round-trip a patch

- **WHEN** a patched document is staged and an eligible package is exported and reopened
- **THEN** decoded values match the patch, untouched binary spans and companion files are byte-identical and no environment texture archive changed

#### Scenario: Undo and redo before staging

- **WHEN** the environment patch is undone and then redone
- **THEN** snapshots after each operation respectively contain the original and the edited sky bytes

#### Scenario: Source drift

- **WHEN** a sky resource changes externally after editing
- **THEN** publication is refused with a resource diagnostic and the pending patch is retained
