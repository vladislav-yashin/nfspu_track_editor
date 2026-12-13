## ADDED Requirements

### Requirement: Bound and cancel path preparation through MCP

The editor SHALL prepare a self-contained high-resolution local model through a single path request without increasing the inline GLB limits. Preparation SHALL be cancellable before committing the edit and SHALL recheck the document revision.

#### Scenario: Accept one source file

- **WHEN** the local GLB exceeds one decode window but fits the path and active document budgets
- **THEN** inspection and import use the same plan and report the decoded mip workload
- **AND** one successful import adds one revision for all groups

#### Scenario: Cancel while preparing

- **WHEN** the worker observes cancellation before it publishes the edit
- **THEN** the editor discards the prepared data and retains the old revision, history and resources
