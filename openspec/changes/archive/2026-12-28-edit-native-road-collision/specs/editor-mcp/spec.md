## ADDED Requirements

### Requirement: Native road collision refinement
The editor SHALL expose revision-scoped MCP inspection, preview and atomic refinement of supported collision-only Road triangle grids using world-space heights, without editing visible meshes or the input installation.

#### Scenario: An agent repairs a banked corner
- **WHEN** an agent submits a valid bounded grid batch at the current revision
- **THEN** preview changes no state, apply advances one undoable revision, and the staged CRP preserves primitive identity, winding, surface bindings and boundary continuity.

#### Scenario: An unsafe edit is refused
- **WHEN** a target is visible, unsupported, stale or its proposed shared edge would open a seam
- **THEN** no part of the batch is applied.

### Requirement: Explicit save to the installed track
The editor SHALL expose an explicit MCP operation that saves supported changes to the currently open game-installed CustomTracks package in place, using the existing recovery-aware desktop save transaction. This operation SHALL not accept an alternative destination. Dry-run and commit SHALL require matching document and revision, identify the installed target and resources, and SHALL NOT discard undo history.

#### Scenario: An agent intentionally saves the installed Road correction
- **WHEN** an agent previews save_installed_track, verifies the absolute package directory and explicitly confirms overwrite
- **THEN** the selected installed package's CRP and eligible markers are saved together, with actual paths, updated dirty state and revision returned.

#### Scenario: External changes or unsupported pending edits
- **WHEN** a resource or marker has changed externally, a journal awaits recovery, or a staged-only edit is pending
- **THEN** the editor refuses the in-place write, makes no partial save, and reports the reason.
