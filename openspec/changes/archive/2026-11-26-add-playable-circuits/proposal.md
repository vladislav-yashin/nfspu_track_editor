## Why

The editor can modify an installed track. A new circuit needs its own visible and drivable road, barriers and opponent routing.

## What Changes

- Generate a stand-alone circuit from a user-authored route manifest and stage it outside the source installation.
- Support imported GLB road visuals while retaining the generated collision and racing lines.
- Expose a shared circuit builder through the Track menu and MCP. Make the generated circuit available for subsequent scene edits.

## Capabilities

### New Capabilities

- `playable-circuit-creation` covers generation, staging and validation of circuits.

### Modified Capabilities

- `editor-mcp` adds circuit creation and staging tools.

## Impact

The editor adds a CRP generation path and writes a distinct track ID runnable in OpenUnleashed. Installed data serves as a read-only source of compatible environment and material resources.
