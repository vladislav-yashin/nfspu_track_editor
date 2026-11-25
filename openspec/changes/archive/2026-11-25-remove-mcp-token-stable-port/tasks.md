# Tasks

## 1. Remove the token

- [x] 1.1 Remove token generation, the authorization middleware, the token field, and the copy-token control from the MCP server and menu.
- [x] 1.2 Keep loopback binding and Origin and Host validation, and update the endpoint tests to verify accepted local requests without credentials and rejected browser and untrusted-host requests.

## 2. Remember the port

- [x] 2.1 Add a local settings file for the MCP port outside the repository, with defaults when the file is missing or invalid.
- [x] 2.2 Bind the remembered port on start, save the first automatically assigned port, and report an unavailable remembered port without selecting a different one.
- [x] 2.3 Add the MCP menu port field, persist valid manual changes while the server is disabled, and clear the setting for automatic selection.

## 3. Documentation and verification

- [x] 3.1 Update the MCP connection guide with the credential-free configuration and stable port behavior.
- [x] 3.2 Add an editor MCP spec delta for the credential removal, port reuse, manual change, and port-conflict behavior.
- [x] 3.3 Run `cargo test --locked` and `openspec validate 2026-11-25-remove-mcp-token-stable-port --strict`.
