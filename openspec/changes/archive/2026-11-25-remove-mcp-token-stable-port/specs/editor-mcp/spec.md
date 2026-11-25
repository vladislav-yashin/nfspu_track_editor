# Editor MCP

## MODIFIED Requirements

### Requirement: Connect to the running editor

The application SHALL provide a user-enabled local MCP endpoint for typed editor operations. The endpoint SHALL accept connections only on loopback and reject disallowed HTTP origins and Host headers without requiring a session credential.

#### Scenario: Connect an authorized client

- **WHEN** a local MCP client connects to the enabled endpoint without an `Authorization` header
- **THEN** the client can discover the tools for reading editor context and moving a camera

#### Scenario: Reject unauthorized calls

- **WHEN** a request carries a disallowed `Origin` header or a Host that does not match the bound loopback address
- **THEN** the endpoint rejects the request before reading or mutating the document

## ADDED Requirements

### Requirement: Reuse the MCP port

The editor SHALL remember the first automatically assigned loopback port in local settings and reuse it when the server is enabled again, including after restarting the application. The user SHALL be able to change the remembered port while the server is disabled.

#### Scenario: Reuse a remembered port

- **WHEN** the editor starts and the user enables the MCP server with a remembered port
- **THEN** the endpoint listens on that port

#### Scenario: Remember the first automatic port

- **WHEN** no port is remembered and the user enables the MCP server
- **THEN** the endpoint binds an available loopback port, reports it, and saves it for later starts

#### Scenario: Change the port manually

- **WHEN** the server is disabled and the user enters a valid port and leaves the field
- **THEN** the editor saves that port and uses it the next time the server is enabled

#### Scenario: Remembered port is unavailable

- **WHEN** the remembered port cannot be bound
- **THEN** the editor reports the error, keeps the remembered port, and does not select a different port
