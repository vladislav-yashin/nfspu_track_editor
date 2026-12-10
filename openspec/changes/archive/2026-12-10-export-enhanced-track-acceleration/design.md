## Context

The Enhanced export dialog and MCP both supply metadata to the shared ZIP exporter. The schema 1 loader contract adds an optional top-level `accelerate_rendering` Boolean with an enabled default.

## Goals / Non-Goals

- Allow an author to opt a package out of acceleration at export time.
- Keep the existing manifest shape for MCP callers that omit the option.
- Leave renderer compatibility and selection to the loader.

## Decisions

- Add an Accelerated rendering checkbox to the Enhanced export metadata and initialize it to checked for each new export draft.
- Use an optional Boolean in shared export metadata. The desktop supplies its explicit selection and MCP forwards the value when provided.
- Serialize the setting in the shared manifest builder. When present, name the compatible loader build in the packaged README.
- Use the existing resource preflight and ZIP staging flow for both checkbox states.

## Risks / Trade-offs

- Older loaders reject unknown manifest fields. The packaged README will identify the required loader when this field is present.
