# Design

## Context

The export dialog and MCP build the same Enhanced ZIP through `enhanced_export::Metadata`. The manifest currently carries the display name, version and author. The companion loader reads schema 1 and registers the package as a sprint when it receives no track type.

## Goals / Non-Goals

Keep the desktop and MCP exports on the shared manifest path. Scope is the Enhanced ZIP export. Direct staging and course geometry have their own workflows.

## Decisions

- Give the export dialog Circuit and Sprint options and preselect Circuit for the generated circuit workflow. Serialize the selection as `circuit` or `sprint` in the top-level `track_type` field.
- Make the MCP input optional to preserve existing callers. Export the explicit value when supplied and omit the field when the input is absent. Share its enum and validation with the UI.
- Keep schema 1 as agreed with `load-custom-track-type`. The updated loader defaults omitted values to sprint. The generated README names the loader support needed for a ZIP carrying `track_type`.

## Risks / Trade-offs

Older loaders use strict unknown-field handling. Explicitly typed exports require a loader with `track_type` support. Verify both exported values and the omitted-input MCP case.
