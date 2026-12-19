# Spec Delta

## ADDED Requirements

### Requirement: Install a Track Loader archive into managed staging via MCP

`install_track` SHALL publish one validated schema 1 ZIP from the configured inbox into a separate configured staging root only. It SHALL check the expected digest, refuse overwrite, preserve declared filenames and return a durable receipt, ID, relative location and warnings. No game files, plugins or document state SHALL change. It SHALL require a supported Track Loader target profile and report the checked profile, compatibility findings and runtime prerequisites.

#### Scenario: Stage a valid export

- **WHEN** the archive has custom resource names and a complete optional sky group
- **THEN** the staged package is discoverable by the loader package reader with the original bytes and a receipt valid across editor restarts

#### Scenario: Reject unsafe input

- **WHEN** the target overlaps a game directory, a name aliases another entry, a path escapes, a link intervenes, a limit is exceeded or the digest differs
- **THEN** the operation reports the cause and publishes nothing

#### Scenario: Reject validation or destination conflicts

- **WHEN** the manifest or resources fail validation or the ID or directory already exists
- **THEN** the result identifies the failure and leaves all existing packages unchanged

#### Scenario: Incompatible loader

- **WHEN** the requested profile cannot read the manifest metadata or texture sizes
- **THEN** the tool identifies the unsupported feature and publishes nothing without silently changing the archive

### Requirement: Remove only intact managed packages via MCP

`uninstall_track` SHALL accept a matching receipt and track ID only, verify the entire installation against the recorded inventory and remove only that managed package. Both tools SHALL reject batch execution and recover interruptions without exposing incomplete packages.

#### Scenario: Remove the managed copy

- **WHEN** a matching, unchanged installation is removed
- **THEN** the package disappears from staging, its receipt is retired and the archive, siblings and game remain unchanged

#### Scenario: Refuse ambiguous ownership

- **WHEN** the receipt is unknown or reused, the root or ID differs, or any file was added, removed, replaced by a link or modified
- **THEN** the tool reports a conflict and removes nothing

#### Scenario: Recover a failed transaction

- **WHEN** the process stops during publication or removal
- **THEN** recovery reconciles the recorded operation to an intact managed package or its absence without touching unmanaged data
