# Proposal

## Why

The editor stages playable circuits for OpenUnleashed. Running the same textured circuit in the original Porsche Unleashed executable required manual changes to its package and menu registration.

## What Changes

- Export one set of track resources from the same authored circuit for the original PC game with NFS5 Enhanced and OpenUnleashed.
- Stage registration data for each target installation, preserving existing records and localized strings. Handle the NFS5 Enhanced locale override when active.
- Use the same compatibility validation and diagnostics for UI and MCP staging. Validate the output for loading, complete rendering, collision, start placement, and opponent laps in both engines.

## Capabilities

### New Capabilities

### Modified Capabilities

- `playable-circuit-creation` extends circuit export and registration to both engines.
- `editor-mcp` exposes the same cross-engine staging result and diagnostics to clients.

## Impact

Circuit generation, CRP and FSH export, document staging, installation discovery, and the existing UI and MCP workflows. Acceptance prioritizes the original PC v3.5 executable with NFS5 Enhanced, followed by the OpenUnleashed version supported by the editor.
