# Spec Delta

## MODIFIED Requirements

### Requirement: Replace collision edges in a batch

The editor SHALL allow an author to replace the endpoints or wall material of multiple existing EDG records in one edit. The operation SHALL validate every record before applying any change, preserve the EDG header, record order, and bytes outside changed fields, and SHALL NOT add or remove records through replacement.

#### Scenario: Apply a valid batch

- **WHEN** an author submits valid replacements for several existing edge IDs
- **THEN** every replacement is applied as one undoable edit
- **AND** the staged EDG preserves all unaffected records and bytes
- **AND** Undo restores every previous edge in one step

#### Scenario: Reject a batch with one invalid record

- **WHEN** one replacement has non-finite coordinates, a degenerate XZ direction, an excessive extent, an unknown material, or a missing ID
- **THEN** the editor reports that record ID and leaves every edge unchanged
- **AND** the document revision and history are unchanged

#### Scenario: Reject adding or removing records

- **WHEN** a replacement request attempts to add or delete an EDG record
- **THEN** the editor reports that record addition and removal are unavailable through replacement
- **AND** the existing EDG remains unchanged

## ADDED Requirements

### Requirement: Change collision edge membership

The editor SHALL support separate append and delete operations on existing EDG data with shared history and staging-only persistence. It SHALL preserve the header, survivor order and untouched record bytes.

#### Scenario: Stage and revert a topology edit

- **WHEN** an author adds and removes edges, stages valid data and undoes both edits
- **THEN** the snapshot contains the edited sequence, the source is unchanged and restaging the reverted sequence recovers the original bytes
- **AND** Redo restores the same sequence and barrier validation still applies
