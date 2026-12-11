## Context

The toolbar handles both the dedicated Track menu command and the separate Stage track button. The menu command collects explicit registration targets before opening the staging-folder picker.

## Goals / Non-Goals

Remove the dedicated menu command and its target pickers. Keep the existing package workflows and MCP interfaces.

## Decisions

Let **Stage track…** open the staging-folder picker and call `Document::stage_track` directly. Keep the shared staging and registration methods for MCP clients. Update the README to describe the MCP inputs for choosing additional installations.

## Risks / Trade-offs

Selecting additional installations requires the MCP interface.
