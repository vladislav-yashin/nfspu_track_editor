## ADDED Requirements

### Requirement: Re-export an installed Track Loader package

The editor SHALL make Track Loader package export available for a loaded schema 1 package from `CustomTracks` without requiring editor route metadata. The archive SHALL preserve the manifest's track ID, resource names and optional resource declarations, and include current document edits to declared resources.

#### Scenario: Export a package with custom resource names

- **WHEN** an author exports an installed track without a circuit route file
- **THEN** the ZIP contains the resources declared by the source manifest under `CustomTracks/<track-id>/` using their declared filenames
- **AND** unchanged resources retain their bytes, and absent optional resources remain absent
- **AND** the source installation is unchanged

#### Scenario: Preserve legacy desktop metadata

- **WHEN** the installed manifest omits the track type or acceleration preference and the author accepts the export dialog defaults
- **THEN** the corresponding field remains absent in the exported manifest

#### Scenario: Export pending edits

- **WHEN** an author edits an installed track and exports it without saving
- **THEN** the archive contains the edited resources under their declared filenames
- **AND** the unchanged installed resources remain the source of the other archive entries

#### Scenario: A declared resource is unavailable

- **WHEN** a declared file is missing at export time or the installed manifest changes the resource mapping after opening
- **THEN** the editor reports the affected file or asks the author to reopen the package
- **AND** the export publishes no ZIP
