# Spec Delta

## MODIFIED Requirements

### Requirement: Discover the track textures used by an object

The local MCP endpoint SHALL expose a read-only operation to list an existing object's replaceable FSH texture names, current dimensions (`width` and `height`), original dimensions (`original_width` and `original_height`), and replacement state alongside the active document ID and revision.

#### Scenario: List textures for an object

- **WHEN** an authorized client requests textures for an object ID from the active document
- **THEN** it receives one entry per replaceable texture used by the object, regardless of the current selection
- **AND** an object without a replaceable texture returns an empty list with the active document context

#### Scenario: Reject unavailable object context

- **WHEN** the document ID no longer matches or the requested object does not exist
- **THEN** the tool returns a structured error and leaves the document intact

### Requirement: Replace a shared track texture through MCP

The MCP endpoint SHALL accept the active document ID, expected revision, FSH texture name, and Base64-encoded PNG data for a shared texture replacement. The operation SHALL accept PNGs at the original dimensions or larger with the same aspect ratio and use the same PNG validation and shared edit history as the editor.

#### Scenario: Commit a replacement

- **WHEN** the document and revision match, the texture is replaceable, and the PNG is valid and changes the current image
- **THEN** the tool returns the resulting revision and texture state, including the current and original dimensions
- **AND** the viewport refreshes every surface using the entry and the edit adds one Undo step

#### Scenario: Reject stale or invalid input

- **WHEN** the document or revision is stale, the texture is unavailable, or the PNG input fails validation
- **THEN** the tool returns a structured error and preserves the active image and history
- **AND** stale requests return a conflict, including a retry with the original expected revision after a successful change

#### Scenario: Repeat the current image

- **WHEN** the request uses the current revision and the PNG decodes to the currently displayed dimensions and pixels
- **THEN** the tool returns the current texture state and revision and records no edit
