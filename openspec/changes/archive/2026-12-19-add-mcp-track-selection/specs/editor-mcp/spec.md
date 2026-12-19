# Spec Delta

## ADDED Requirements

### Requirement: List the selected installation through MCP

`list_tracks` SHALL return sorted editable IDs, stock or Track Loader origin, active ID if any and a catalogue token without opening a track, changing history or accepting a filesystem path.

#### Scenario: Mixed catalogue

- **WHEN** a stock track, a valid package without cameras and malformed or conflicting packages coexist
- **THEN** the result matches desktop discovery and includes the valid package only once alongside the stock track

#### Scenario: No installation selected

- **WHEN** the editor has no selected installation
- **THEN** the call reports `no_installation` and does not search the machine

### Requirement: Switch the active track through MCP

`open_track` SHALL require a listed ID, current catalogue token and matching active document identity and revision or explicit absence. It SHALL open a fresh document and viewport only for a clean, idle editor, without writing to disk or joining a batch.

#### Scenario: Successful switch

- **WHEN** the client opens a discovered package with no cameras from a clean session
- **THEN** the editor uses manifest filenames, replaces the viewport, resets selection and history, returns a fresh UUID and revision, and rejects edits addressed to the previous UUID

#### Scenario: Switch with an untouched selection

- **WHEN** the current document is clean and the selected item's inspector fields are unchanged
- **THEN** opening another track clears selection and displays the new camera and object counts
- **AND** unapplied field edits still block switching

#### Scenario: Refuse replacement

- **WHEN** the catalogue or document changed, an edit or dialog is pending, the document is dirty or the ID is unknown
- **THEN** the call reports the reason without showing a confirmation dialog or changing the active session

#### Scenario: Read-only failure

- **WHEN** a recovery journal requires action, a resource fails to load or preview construction fails
- **THEN** the previous document, history, viewport and installation files remain intact and the client receives an actionable error
