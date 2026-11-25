# Design

## Context

The editor hosts a user-enabled Streamable HTTP MCP server on loopback. It currently binds an ephemeral port and issues a random bearer token whenever the user enables the server. The loopback binding already limits access to the local machine, and HTTP Origin validation rejects browser-origin requests.

## Goals / Non-Goals

Keep the endpoint stable enough to configure once in a local MCP client. Keep the existing loopback-only and Origin protections. Do not expose the endpoint on non-loopback interfaces.

## Decisions

### Remove the bearer token

Delete token generation, the authorization middleware, and the copy-token control. Requests to the enabled endpoint no longer need an `Authorization` header. Keep the loopback bind and `enforce_origin_validation` with allowed hosts derived from the bound address.

### Persist the MCP port

Store `mcp_port` in a JSON settings file in the user configuration directory: `%APPDATA%\PorscheTrackEditor\settings.json` on Windows, and `$XDG_CONFIG_HOME` or `~/.config` elsewhere. The setting stays outside the repository.

When no port is saved, bind port 0, read the assigned port, and save it. When a port is saved, bind that exact port. If the port is unavailable, fail the start request and keep the saved value; the user can change it in the MCP menu.

The MCP menu shows a port field while the server is disabled. A valid port is saved when the field loses focus and used by the next start. Leaving the field empty clears the saved port and selects a new free port on the next start. The field is read-only while the server is running; a changed port applies the next time the server starts.

## Risks / Trade-offs

- Another process can occupy the remembered port. The editor reports the conflict instead of moving to a different port, which keeps the client configuration valid and makes the failure visible.
- Loopback clients on the same machine can call the endpoint without a credential. The endpoint remains unavailable to other hosts and to browser origins.
- The settings file is best-effort: a write failure is reported in the status bar but does not stop the running server.
