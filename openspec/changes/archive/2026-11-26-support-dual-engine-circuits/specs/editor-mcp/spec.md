# Spec Delta

## MODIFIED Requirements

### Requirement: Create and stage a circuit through MCP

The MCP server SHALL expose tools that generate a circuit package from structured route data, open the generated track for editing, and stage the resulting edits. It SHALL use the same cross-engine resource validation and target-specific registration preparation as the UI.

#### Scenario: Author a circuit through MCP

- **WHEN** a client submits a valid route and staging path
- **THEN** the editor returns the staged path and track ID
- **AND** the client can use existing scene editing tools on the generated track and stage the result using the current document revision

#### Scenario: Stage a circuit for both engines through MCP

- **WHEN** a client stages a valid generated circuit for selected installations of the original PC v3.5 game with NFS5 Enhanced and OpenUnleashed
- **THEN** the result identifies the shared track resources and the registration prepared for each installation

#### Scenario: Report a compatibility failure through MCP

- **WHEN** the shared compatibility checks reject a resource or an installation cannot be registered safely
- **THEN** the tool returns a structured diagnostic identifying the problem and preserves the current document revision
