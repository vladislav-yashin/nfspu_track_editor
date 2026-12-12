# Spec Delta

## ADDED Requirements

### Requirement: Change EDG membership through MCP

`create_collision_edges` and `delete_collision_edges` SHALL require `document_id`, `expected_revision` and a nonempty bounded array of ordered endpoint pairs with material or unique existing IDs respectively. Each success SHALL return affected IDs, resulting count and revision and produce one shared undo entry.

#### Scenario: Append walls

- **WHEN** two valid edges are submitted together
- **THEN** the tool appends them in order, returns their new IDs and exposes both to listing, overlay and contact probes

#### Scenario: Delete nonadjacent records

- **WHEN** a client deletes two records by current IDs
- **THEN** the tool returns deleted IDs in the previous numbering, compacts survivors in order and clears or remaps the selection without retargeting it

#### Scenario: Reject an unsafe edit

- **WHEN** the context is stale, EDG absent, an ID duplicate or missing, an endpoint invalid or collapsed, material unsupported, a limit exceeded or no usable wall would remain
- **THEN** the tool identifies the failure and leaves all edges, revision, selection and history unchanged
