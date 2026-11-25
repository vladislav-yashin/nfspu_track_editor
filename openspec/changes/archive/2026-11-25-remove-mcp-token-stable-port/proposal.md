# Remove the MCP token and keep a stable port

## Why

Local MCP clients must currently copy a new bearer token and endpoint every time the editor starts. That makes the client configuration churn even though the endpoint is already restricted to loopback. Track authors need a stable endpoint that they can configure once.

## What Changes

- Remove the bearer token and the Authorization requirement from the loopback MCP endpoint while keeping loopback-only binding and HTTP Origin validation.
- Remember the first automatically assigned MCP port in local settings, reuse it when the server is enabled again and after restarting the application, and let the user change the port while the server is disabled.
- Report an error when the remembered port is unavailable instead of silently choosing a different port.
- Update the MCP connection guide and the editor MCP specification.

## Capabilities

### New Capabilities

### Modified Capabilities

- `editor-mcp`: the endpoint no longer requires a session credential, and it reuses a remembered user-changeable port.

## Impact

The change removes token generation and authorization handling from the MCP server. It adds a small local settings file outside the repository. Existing client configurations lose the `Authorization` header and keep a stable URL.
