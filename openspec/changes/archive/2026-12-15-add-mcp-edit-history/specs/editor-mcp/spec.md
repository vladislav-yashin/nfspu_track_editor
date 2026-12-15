## ADDED Requirements

### Requirement: Traverse one shared history entry through MCP

The endpoint SHALL expose `undo` and `redo` with required `document_id` and `expected_revision`. Each successful traversal SHALL use the toolbar history, increment revision once, invalidate transient editor drafts as the toolbar does and return `document_id`, `revision`, `changed`, `can_undo` and `can_redo`. Context SHALL include both availability flags, false without a document. Traversal SHALL leave disk contents unchanged.

#### Scenario: Reverse a manual change

- **WHEN** the client calls `undo` at the current revision after a toolbar edit
- **THEN** the viewport and document show the prior state and `changed` and `can_redo` are true

#### Scenario: Restore a compound entry

- **WHEN** the client calls `redo` after a split import was undone in the editor
- **THEN** all imported assets, textures and placements return together in one revision

#### Scenario: Reach a boundary

- **WHEN** the requested stack is empty at a matching revision
- **THEN** `changed` is false and revision, drafts and both stacks are preserved

#### Scenario: Reject a race

- **WHEN** the document is absent, replaced or edited before a queued traversal runs
- **THEN** a structured missing-context or conflict error leaves the current document and history intact

#### Scenario: Branch after undo

- **WHEN** a new edit commits after an undo
- **THEN** context reports `can_redo` false and redo cannot revive the discarded branch
