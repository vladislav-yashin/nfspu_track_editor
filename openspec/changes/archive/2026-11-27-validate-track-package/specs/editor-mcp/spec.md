# Spec Delta

## ADDED Requirements

### Requirement: Validate a track package through MCP

The local MCP endpoint SHALL expose validation of a prepared circuit package or the active document's staged output, including the requested racer count and optional registration targets. The response SHALL include every diagnostic, the overall publishable state, and the prepared package location.

#### Scenario: Validate a valid package

- **WHEN** a client submits a valid package or document context
- **THEN** the tool returns a success result, the validation summary, and the prepared package location
- **AND** no source installation files are changed

#### Scenario: Return all package errors

- **WHEN** validation finds one or more errors
- **THEN** the tool returns a structured error containing every diagnostic with its code, severity, location, resource, and record or edge ID
- **AND** no package is published

#### Scenario: Reject stale or invalid context

- **WHEN** the document or revision is stale, the package path is unavailable, or a registration target cannot be read
- **THEN** the tool returns a structured error and preserves the current document and packages

### Requirement: Validate registration targets through MCP

The MCP endpoint SHALL expose a non-mutating registration preflight for each selected installation and optional save directory. It SHALL report track-ID, catalogue-ID, display-name, locale, and saved-record compatibility before any registration files are written.

#### Scenario: Report compatible targets

- **WHEN** a client submits readable installation and save paths for a valid circuit ID and name
- **THEN** the tool reports each target as compatible for registration
- **AND** no registration file is written

#### Scenario: Report an incompatible profile

- **WHEN** a target's saved records differ from its catalogue or the circuit name or IDs conflict
- **THEN** the tool returns a structured diagnostic with the target, record ID, and conflict
- **AND** the target files remain unchanged
