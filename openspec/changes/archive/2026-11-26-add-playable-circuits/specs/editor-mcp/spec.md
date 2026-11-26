## ADDED Requirements

### Requirement: Create and stage a circuit through MCP

The MCP server SHALL expose tools that generate a circuit package from structured route data, open the generated track for editing, and stage the resulting edits.

#### Scenario: Author a circuit through MCP

- **WHEN** a client submits a valid route and staging path
- **THEN** the editor returns the staged path and track ID
- **AND** the client can use existing scene editing tools on the generated track and stage the result using the current document revision
